//! A locked, atomically published recipe per outstanding encode. The lock follows
//! the worker so a second Abner process can only offer genuinely abandoned jobs.
use crate::{cut::Chapter, export_page::Container, spatial::JobInputs};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Recipe {
    pub source: PathBuf,
    pub dest: PathBuf,
    pub operation: Operation,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Operation {
    Export(Export),
    Crop {
        rect: (u32, u32, u32, u32),
    },
    Cut {
        #[serde(default)]
        video_only: bool,
        keeps: Vec<(f64, f64)>,
        snap: crate::cut::Snap,
        chapters: Option<Vec<Chapter>>,
    },
    Repair {
        regions: Vec<crate::smart::Region>,
    },
    Timeline {
        keeps: Vec<(f64, f64)>,
        chapters: Option<Vec<Chapter>>,
        trimmed: bool,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Export {
    pub keeps: Vec<(f64, f64)>,
    pub chapters: Option<Vec<Chapter>>,
    pub inputs: JobInputs,
    pub chain: Vec<(String, serde_json::Value)>,
    pub container: Container,
    pub prores: bool,
    pub lossless: bool,
    pub bitrate_mbps: u32,
    pub crop: Option<(u32, u32, u32, u32)>,
}

pub(crate) type PublishedMovie = (PathBuf, Vec<String>);
pub(crate) type WarningSender = std::sync::mpsc::Sender<PublishedMovie>;

// Native editor workers return the path to their own UI. Forward advisories
// to the Render Log only after their destination has been published.
fn notify_warnings((path, warnings): PublishedMovie, sender: &WarningSender) -> PathBuf {
    if !warnings.is_empty() {
        let _ = sender.send((path.clone(), warnings));
    }
    path
}

impl Export {
    pub(crate) fn container_extension(&self) -> &'static str { self.container.extension() }

    pub(crate) fn render_segments(self, info: &crate::probe::VideoInfo, dest: &Path,
        registry: &std::sync::Mutex<abner_processor_api::Registry>, sender: &WarningSender) -> Result<PathBuf> {
        let recipe = Recipe::new(&info.path, dest, Operation::Export(self))?;
        let record = Record::save(&recipe, None)?;
        let snapshot = recipe.clone();
        let Operation::Export(export) = recipe.operation else { unreachable!() };
        let result = (|| {
            let chapters = match export.chapters {
                Some(chapters) => chapters,
                None => crate::media_metadata::timeline(&info.path).map_err(anyhow::Error::msg)?
                    .map(|t| t.chapters).unwrap_or_default(),
            };
            let warnings = crate::media_io::pipeline_export_with_inputs(&export.inputs, info, dest, &export.keeps,
                &crate::cut::output_chapters(&chapters, &export.keeps), registry, &[], true, None, None,
                &Default::default(), &Default::default(), None, Some(&|| false), None, None, |_| Ok(()))?;
            let mut warnings = warnings;
            let registry = registry.lock().ok();
            warnings.extend(crate::pipeline::stamp(&snapshot, dest, Some(info), registry.as_deref()));
            Ok(notify_warnings((dest.to_owned(), warnings), sender))
        })();
        if let Some(record) = record { record.remove(); }
        result
    }
}

impl Recipe {
    pub fn new(source: &Path, dest: &Path, operation: Operation) -> Result<Self> {
        Ok(Self {
            source: std::path::absolute(source)?,
            dest: std::path::absolute(dest)?,
            operation,
        })
    }

    pub fn prepare(self) -> Result<NativeJob> {
        let record = Record::save(&self, None)?;
        Ok(NativeJob {
            recipe: self,
            record,
        })
    }
}

pub(crate) struct NativeJob {
    recipe: Recipe,
    record: Option<Record>,
}

impl NativeJob {
    pub fn run(self, cancel: &std::sync::atomic::AtomicBool, sender: &WarningSender) -> Result<PathBuf> {
        let snapshot = self.recipe.clone();
        let Recipe {
            source,
            dest,
            operation,
        } = self.recipe;
        let result = match operation {
            Operation::Timeline {
                keeps,
                chapters,
                trimmed,
            } => crate::media_io::render_timeline_to(
                &source,
                keeps,
                chapters,
                trimmed,
                None,
                self.record.as_ref(),
            ),
            cut @ Operation::Cut { .. } => crate::media_io::write_new_export(&dest, |stage|
                cut.run_native(&source, stage, cancel, self.record.as_ref())).map(|warnings| (dest, warnings)),
            other => other
                .run_native(&source, &dest, cancel, self.record.as_ref())
                .map(|warnings| (dest, warnings)),
        };
        if (result.is_ok() || !cancel.load(Ordering::Relaxed))
            && let Some(record) = self.record
        {
            record.remove();
        }
        result.map(|(dest, mut warnings)| {
            let info = crate::probe::probe(&snapshot.source).ok();
            warnings.extend(crate::pipeline::stamp(&snapshot, &dest, info.as_ref(), None));
            notify_warnings((dest, warnings), sender)
        })
    }
}

impl Operation {
    pub fn run_native(
        self,
        source: &Path,
        dest: &Path,
        cancel: &std::sync::atomic::AtomicBool,
        record: Option<&Record>,
    ) -> Result<Vec<String>> {
        match self {
            Self::Crop { rect } => crate::mask::export_prores(source, dest, rect),
            Self::Cut {
                video_only, keeps,
                snap,
                chapters,
            } => {
                let chapters = match chapters {
                    Some(chapters) => chapters,
                    None => crate::media_metadata::timeline(source).map_err(anyhow::Error::msg)?
                        .map(|t| t.chapters).unwrap_or_default(),
                };
                crate::media_io::export_tracks(
                    video_only,
                    source,
                    dest,
                    &keeps,
                    snap == crate::cut::Snap::Keyframe,
                    &crate::cut::output_chapters(&chapters, &keeps),
                    None,
                    cancel,
                    &|| {},
                    record,
                )
            }
            Self::Repair { regions } => {
                crate::media_io::smart_work(source, &regions, cancel, true, Some(dest)).map(|(_, warnings)| warnings)
            }
            Self::Timeline {
                keeps,
                chapters,
                trimmed,
            } => crate::media_io::render_timeline_to(
                source,
                keeps,
                chapters,
                trimmed,
                Some(dest),
                record,
            )
            .map(|(_, warnings)| warnings),
            Self::Export(_) => anyhow::bail!("Pipeline export requires a processor registry"),
        }
    }
}

fn directory() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("HOME").context("Missing home directory")?)
            .join(".config/abner/interrupted-encodes/v1"),
    )
}

pub(crate) struct Record {
    path: PathBuf,
    _lock: File,
}

// Reuse a finalized intermediate only while both files retain their identity.
#[derive(Serialize, Deserialize, PartialEq)]
struct Identity {
    length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    device: u64,
}
impl Identity {
    fn read(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(path)?;
        Ok(Self {
            length: m.len(),
            modified: m.modified()?,
            #[cfg(unix)]
            inode: m.ino(),
            #[cfg(unix)]
            device: m.dev(),
        })
    }
}
#[derive(Serialize, Deserialize)]
struct Remux {
    movie: PathBuf,
    source_identity: Identity,
    movie_identity: Identity,
}

impl Record {
    pub fn save(recipe: &Recipe, previous: Option<&Record>) -> Result<Option<Self>> {
        if let Some(record) = previous {
            return Self::write(
                record.path.parent().context("Missing recovery directory")?,
                recipe,
                previous,
            )
            .map(Some);
        }
        if cfg!(test) {
            return Ok(None);
        }
        Self::write(&directory()?, recipe, previous).map(Some)
    }

    fn write(dir: &Path, recipe: &Recipe, previous: Option<&Record>) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(dir)?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let name = format!(
            "{stamp}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let pending = dir.join(format!("{name}.tmp"));
        let path =
            previous.map_or_else(|| dir.join(format!("{name}.json")), |old| old.path.clone());
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&pending)?;
        let result = (|| -> Result<()> {
            file.lock()?;
            let mut out = BufWriter::new(&file);
            serde_json::to_writer(&mut out, recipe)?;
            out.flush()?;
            file.sync_all()?;
            fs::rename(&pending, &path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&pending);
        }
        result?;
        Ok(Self { path, _lock: file })
    }

    pub fn mark_movie(&self, source: &Path, movie: &Path) -> Result<()> {
        let phase = Remux {
            movie: movie.to_owned(),
            source_identity: Identity::read(source)?,
            movie_identity: Identity::read(movie)?,
        };
        let tmp = self.path.with_extension("phase-tmp");
        fs::write(&tmp, serde_json::to_vec(&phase)?)?;
        fs::rename(tmp, self.path.with_extension("phase"))?;
        Ok(())
    }

    pub fn finished_movie(&self, source: &Path) -> Option<PathBuf> {
        let phase: Remux =
            serde_json::from_slice(&fs::read(self.path.with_extension("phase")).ok()?).ok()?;
        (Identity::read(source).ok()? == phase.source_identity
            && Identity::read(&phase.movie).ok()? == phase.movie_identity)
            .then_some(phase.movie)
    }

    pub fn remove(&self) {
        let _ = fs::remove_file(self.path.with_extension("phase"));
        if let Err(e) = fs::remove_file(&self.path) {
            log::warn!("Removing {}: {e}", self.path.display());
        }
    }

    fn claim(path: PathBuf) -> Result<Option<(Self, Recipe)>> {
        let file = match File::open(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        match file.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            result => result?,
        }
        // A scanner may have opened an old inode just before relinking or removal.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if !fs::metadata(&path).is_ok_and(|m| m.ino() == file.metadata().map_or(0, |f| f.ino()))
            {
                return Ok(None);
            }
        }
        let recipe = serde_json::from_reader(BufReader::new(&file))?;
        Ok(Some((Self { path, _lock: file }, recipe)))
    }
}

pub(crate) fn pending() -> Result<Vec<(Record, Recipe)>> {
    let entries = match fs::read_dir(directory()?) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut paths = entries
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    let mut jobs = Vec::new();
    for path in paths
        .iter()
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
    {
        match Record::claim(path.clone()) {
            Ok(Some(job)) => jobs.push(job),
            Err(e) => log::warn!("Reading {}: {e}", path.display()),
            Ok(None) => {}
        }
    }
    Ok(jobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, atomic::AtomicBool};

    /// Claim a record whose lock this test has just let go of. The lock is
    /// on the open file, and a child process another test spawns at that
    /// moment holds a copy of the descriptor until it execs, so the lock can
    /// outlive the drop by an instant: wait for it rather than fail.
    fn claim_released(path: &Path) -> (Record, Recipe) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(claimed) = Record::claim(path.to_path_buf()).unwrap() { return claimed; }
            assert!(std::time::Instant::now() < deadline, "{} stayed locked", path.display());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn queued_jobs_survive_page_drop_and_a_missing_checkpoint_restarts() {
        let dir = std::env::temp_dir().join(format!("abner-queue-recovery-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = std::path::absolute("assets/banner/background-02-loop.mp4").unwrap();
        let info = crate::probe::probe(&source).unwrap();
        let registry = Arc::new(Mutex::new(abner_processor_api::Registry::default()));
        let mut page = crate::export_page::Page::default();
        let mut records = Vec::new();
        for name in ["one", "two"] {
            let dest = dir.join(format!("{name}.mkv"));
            let job = Recipe::new(
                &source,
                &dest,
                Operation::Export(Export {
                    keeps: vec![(0., info.duration)],
                    chapters: None,
                    inputs: Default::default(),
                    chain: vec![],
                    container: Container::Mkv,
                    prores: false,
                    lossless: true,
                    bitrate_mbps: 67,
                    crop: None,
                }),
            )
            .unwrap();
            let previous = Record::write(&dir, &job, None).unwrap();
            let missing = dir.join("missing.partial.mkv");
            fs::write(&missing, b"removed intermediate").unwrap();
            previous.mark_movie(&source, &missing).unwrap();
            fs::remove_file(&missing).unwrap();
            records.push((previous.path.clone(), dest));
            page.enqueue(info.clone(), job, registry.clone(), Some(&previous))
                .unwrap();
        }
        drop(page);
        let mut restored = crate::export_page::Page::default();
        for (path, _) in &records {
            let (record, job) = claim_released(path);
            assert!(record.finished_movie(&source).is_none());
            restored
                .enqueue(info.clone(), job, registry.clone(), Some(&record))
                .unwrap();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while restored.has_jobs() {
            assert!(std::time::Instant::now() < deadline);
            restored.poll(&mut Vec::new(), 0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for (path, dest) in records {
            assert!(!path.exists());
            assert_eq!(crate::probe::probe(&dest).unwrap().codec, info.codec);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn interrupted_remux_relinks_and_finishes_through_the_export_queue() {
        let dir = std::env::temp_dir().join(format!("abner-remux-recovery-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.mp4");
        fs::copy("assets/banner/background-02-loop.mp4", &source).unwrap();
        let dest = dir.join("first.mkv");
        let info = crate::probe::probe(&source).unwrap();
        let keeps = vec![(0., info.duration)];
        let mut inputs = JobInputs::default();
        inputs.bindings.entry("stage".into()).or_default().insert(
            "mask".into(),
            abner_processor_api::SpatialBinding {
                dimensions: [2, 2],
                crop: Some([0, 0, 2, 2]),
                mask: Some(Arc::new(vec![0, 127, 255, 255])),
                revision: 4,
            },
        );
        let job = Recipe::new(
            &source,
            &dest,
            Operation::Export(Export {
                keeps: keeps.clone(),
                chapters: Some(vec![]),
                inputs,
                chain: vec![],
                container: Container::Mkv,
                prores: false,
                lossless: true,
                bitrate_mbps: 40,
                crop: None,
            }),
        )
        .unwrap();
        let record = Record::write(&dir, &job, None).unwrap();
        let path = record.path.clone();
        assert!(Record::claim(path.clone()).unwrap().is_none());
        let stop = AtomicBool::new(false);
        let interrupted = crate::media_io::export_with_checkpoint(
            &source,
            &dest,
            &keeps,
            true,
            &[],
            None,
            &stop,
            &|| {
                if record.path.with_extension("phase").exists() {
                    stop.store(true, Ordering::Relaxed);
                }
            },
            Some(&record),
        );
        assert!(interrupted.is_err());
        assert!(!dest.exists());
        let movie = record.finished_movie(&source).unwrap();
        drop(record);

        let (record, mut job) = claim_released(&path);
        let relocated = dir.join("relocated.mp4");
        fs::rename(&source, &relocated).unwrap();
        job.source = relocated.clone();
        job.dest = dir.join("relocated.mkv");
        let Operation::Export(ref export) = job.operation else {
            panic!()
        };
        assert_eq!(
            export.inputs.bindings["stage"]["mask"]
                .mask
                .as_deref()
                .unwrap()
                .as_slice(),
            [0, 127, 255, 255]
        );
        assert_eq!(record.finished_movie(&relocated), Some(movie.clone()));
        let mut page = crate::export_page::Page::default();
        let dest = job.dest.clone();
        page.enqueue(
            crate::probe::probe(&relocated).unwrap(),
            job,
            Arc::new(Mutex::new(abner_processor_api::Registry::default())),
            Some(&record),
        )
        .unwrap();
        drop(record);
        assert!(Record::claim(path.clone()).unwrap().is_none());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while page.has_jobs() {
            assert!(std::time::Instant::now() < deadline);
            page.poll(&mut Vec::new(), 0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dest.is_file(), "{}", page.status);
        let exported = crate::probe::probe(&dest).unwrap();
        assert_eq!(exported.width, info.width);
        assert!((exported.duration - info.duration).abs() < 0.05);
        assert!(!movie.exists(), "the completed intermediate was consumed");
        assert!(!path.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
