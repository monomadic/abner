//! Completed previews are immutable snapshots. A worker streams RGBA bytes to
//! a private file, followed by its thumbnail, JSON index and index length.
//! Only the UI that still owns the job may publish it by renaming the file.
use super::*;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const THUMB_BYTES: usize = (crate::recent::THUMB_W * crate::recent::THUMB_H * 4) as usize;
const MAX_INDEX: usize = 32 << 20;
static SERIAL: AtomicU64 = AtomicU64::new(0);

pub(super) fn directory() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        home()?.join("Library/Caches")
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| home().map(|p| p.join(".cache")))?
    };
    Some(base.join("abner/processor-previews/v1"))
}

pub(super) fn warn<T>(result: Result<T>) -> Option<T> {
    result
        .map_err(|e| log::warn!("Processor preview cache: {e:#}"))
        .ok()
}

#[derive(Default)]
pub(super) struct Cache {
    pub(super) root: Option<PathBuf>,
    source: Option<(usize, PathBuf)>,
    folder: Option<PathBuf>,
}

impl Cache {
    fn folder(root: &Path, path: &Path) -> Result<PathBuf> {
        let path = path.canonicalize()?;
        let meta = path.metadata()?;
        let mut hash = Sha256::new();
        hash.update(path.as_os_str().as_encoded_bytes());
        hash.update(meta.len().to_le_bytes());
        hash.update(
            meta.modified()?
                .duration_since(UNIX_EPOCH)?
                .as_nanos()
                .to_le_bytes(),
        );
        let key: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Ok(root.join(key))
    }

    pub(super) fn new_path(&self) -> Option<PathBuf> {
        let folder = self.folder.as_ref()?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos();
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        Some(folder.join(format!(
            "{nanos:032x}-{:08x}-{serial:016x}.preview",
            std::process::id()
        )))
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Index {
    render: Render,
    frames: Vec<Preview>,
}

pub(super) struct Writer {
    file: File,
    temp: PathBuf,
    index: Index,
    thumb: Vec<u8>,
    started: Instant,
}

impl Writer {
    pub(super) fn new(render: Render) -> Result<Self> {
        let path = render.archive.as_ref().context("missing archive path")?;
        fs::create_dir_all(path.parent().context("missing cache directory")?)?;
        let attempt = SERIAL.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_extension(format!("{attempt:016x}.part"));
        let file = File::create_new(&temp)?;
        Ok(Self {
            file,
            temp,
            index: Index {
                render,
                frames: vec![],
            },
            thumb: vec![],
            started: Instant::now(),
        })
    }
    pub(super) fn frame(&mut self, f: &Preview) -> Result<()> {
        if self.index.frames.is_empty() {
            self.thumb = thumbnail(&f.after, f.output);
            self.index.render.time = f.pts;
        }
        self.file.write_all(&f.after)?;
        self.index.frames.push(Preview {
            after: Default::default(),
            ..f.clone()
        });
        Ok(())
    }
    pub(super) fn finish(&mut self) -> Result<()> {
        ensure!(!self.index.frames.is_empty(), "empty preview");
        self.index.render.elapsed = Some(self.started.elapsed());
        let index = serde_json::to_vec(&self.index)?;
        ensure!(index.len() <= MAX_INDEX, "preview index too large");
        self.file.write_all(&self.thumb)?;
        self.file.write_all(&index)?;
        self.file.write_all(&(index.len() as u64).to_le_bytes())?;
        self.file.sync_data()?;
        Ok(())
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temp);
    }
}

fn pixels(f: &Preview) -> Result<usize> {
    let [w, h] = f.output;
    ensure!(
        (1..=8192).contains(&w) && (1..=8192).contains(&h),
        "invalid preview dimensions"
    );
    Ok(w as usize * h as usize * 4)
}

fn read_index(file: &mut File) -> Result<(Index, usize)> {
    let end = file.seek(SeekFrom::End(-8))?;
    let mut len = [0; 8];
    file.read_exact(&mut len)?;
    let len = usize::try_from(u64::from_le_bytes(len))?;
    ensure!(
        len <= MAX_INDEX && end >= (len + THUMB_BYTES) as u64,
        "invalid preview index size"
    );
    let index_at = end - len as u64;
    file.seek(SeekFrom::Start(index_at))?;
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes)?;
    let index: Index = serde_json::from_slice(&bytes)?;
    ensure!(
        !index.frames.is_empty() && index.render.rate > 0.,
        "invalid preview metadata"
    );
    let mut size = 0usize;
    for f in &index.frames {
        size = size
            .checked_add(pixels(f)?)
            .context("invalid preview length")?;
    }
    ensure!(
        size as u64 == index_at - THUMB_BYTES as u64,
        "incomplete preview"
    );
    Ok((index, size))
}

fn archives(folder: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        other => other?,
    };
    let mut paths: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "preview"))
        .collect();
    paths.sort_unstable();
    Ok(paths)
}

impl Panel {
    pub(super) fn publish_render(&mut self, writer: Writer) {
        let Some(r) = self.renders.iter_mut().find(|r| r.id == self.rendering) else {
            return;
        };
        let Some(path) = &r.archive else { return };
        if warn(fs::rename(&writer.temp, path).context("publishing preview")).is_none() {
            return;
        }
        r.archived_frames = writer.index.frames.len();
        // Bound saved payloads per source, as well as the pane's thumbnail count.
        let Some(paths) = path.parent().and_then(|dir| warn(archives(dir))) else {
            return;
        };
        let mut bytes = 0u64;
        for (n, path) in paths.into_iter().rev().enumerate() {
            let Ok(meta) = path.metadata() else { continue };
            bytes = bytes.saturating_add(meta.len());
            // One render may use the entire budget before its index and thumb.
            if n > 0
                && (n >= RENDER_THUMBS || bytes > self.budget as u64)
                && fs::remove_file(&path).is_ok()
            {
                for r in &mut self.renders {
                    if r.archive.as_ref() == Some(&path) {
                        r.archived_frames = 0;
                    }
                }
            }
        }
    }

    pub(super) fn restore_render_history(&mut self, path: &Path) {
        let Some(root) = &self.disk.root else { return };
        if self
            .disk
            .source
            .as_ref()
            .is_some_and(|(owner, p)| *owner == self.input_owner && p == path)
        {
            return;
        }
        self.disk.source = Some((self.input_owner, path.to_owned()));
        self.disk.folder = warn(Cache::folder(root, path));
        let Some(paths) = self
            .disk
            .folder
            .as_ref()
            .and_then(|dir| warn(archives(dir)))
        else {
            return;
        };
        let skip = paths.len().saturating_sub(RENDER_THUMBS);
        for path in paths.into_iter().skip(skip) {
            if self
                .visible_renders()
                .any(|r| r.archive.as_ref() == Some(&path))
            {
                continue;
            }
            let result = (|| -> Result<_> {
                let mut file = File::open(&path)?;
                let (index, size) = read_index(&mut file)?;
                file.seek(SeekFrom::Start(size as u64))?;
                let mut thumb = vec![0; THUMB_BYTES];
                file.read_exact(&mut thumb)?;
                Ok((index, thumb))
            })();
            let Some((index, thumb)) = warn(result) else {
                continue;
            };
            if self.renders.len() >= RENDER_THUMBS {
                let Some(pos) = self.renders.iter().position(|r| {
                    r.owner != self.input_owner
                        && !(self.busy && r.id == self.rendering)
                        && !self.queue.iter().any(|j| j.id == r.id)
                }) else {
                    continue;
                };
                let id = self.renders.remove(pos).id;
                self.drop_frames(id);
            }
            let mut r = index.render;
            r.id = self.next_render;
            self.next_render += 1;
            r.owner = self.input_owner;
            r.slot = (0..RENDER_THUMBS)
                .find(|slot| self.renders.iter().all(|r| r.slot != *slot))
                .unwrap();
            r.thumbed = true;
            r.archived_frames = index.frames.len();
            r.frames = r.archived_frames;
            r.archive = Some(path);
            self.thumb_uploads.push(ThumbUpload {
                slot: RENDER_THUMB_SLOT + r.slot,
                buf: thumb,
            });
            self.renders.push(r);
        }
    }

    pub(super) fn load_saved_frames(&mut self, id: u64) -> bool {
        let Some(r) = self.visible_renders().find(|r| r.id == id) else {
            return false;
        };
        if r.archived_frames == 0 {
            return true;
        }
        let resident = self
            .frames
            .iter()
            .chain(self.stash.iter().flat_map(|(_, f)| f))
            .filter(|f| f.render == id)
            .count();
        if resident == r.archived_frames {
            return true;
        }
        let archive = r.archive.clone();
        let result = (|| -> Result<_> {
            let mut file = File::open(archive.context("missing preview path")?)?;
            let (mut index, size) = read_index(&mut file)?;
            ensure!(
                size <= self.budget,
                "render exceeds the current preview cache budget"
            );
            self.drop_frames(id);
            let live = Self::frame_bytes(&self.frames);
            let mut excess = (live + size).saturating_sub(self.budget);
            let mut evict = 0;
            while excess > 0 {
                excess = excess.saturating_sub(self.frames[evict].after.len());
                evict += 1;
            }
            self.frames.drain(..evict);
            Self::trim_stash(
                &mut self.stash,
                Self::frame_bytes(&self.frames) + size,
                self.budget,
            );
            file.seek(SeekFrom::Start(0))?;
            for f in &mut index.frames {
                let mut data = vec![0; pixels(f)?];
                file.read_exact(&mut data)?;
                f.after = Arc::new(data);
                f.render = id;
            }
            index.frames.sort_by(|a, b| a.pts.total_cmp(&b.pts));
            Ok(index.frames)
        })();
        match result {
            Ok(frames) => {
                // Historical pixels can depend on masks, crops or plugins that
                // have since changed. Only an explicit history selection shows them.
                self.stash.push((format!("archived-render-{id}"), frames));
                true
            }
            Err(error) => {
                self.status = format!("Could not open saved preview: {error}");
                false
            }
        }
    }
}
