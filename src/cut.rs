//! Cut mode's model: a keyframe index, a list of removed ranges over ONE
//! clip's source time, and the lossless export of what is left.
//!
//! The edit lives in source time — cuts are ranges taken out, nothing is
//! ever shifted — so the timeline, the player and the export all read the
//! same numbers. Snapping is to keyframes by default: a kept segment that
//! starts on one can be stream-copied, so the export re-encodes nothing.
//! The in point snaps BACK and the out point FORWARD (the removed range
//! grows to whole GOPs); `warning` says what that costs.
//!
//! Everything that reads the file (the packet scan, the waveform, the
//! subtitle track) runs on its own worker and lands through a receiver
//! drained by `poll`, so entering the mode never blocks the loop.

use std::path::{Path, PathBuf};
#[cfg(test)]
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::mpsc::channel;
use crate::job::{Job, Stream, take};
use crate::player::Notify;
use serde::{Deserialize, Serialize};

/// Waveform resolution: peaks per second of audio.
pub const WAVE_HZ: f64 = 20.0;
/// Sample rate the waveform worker asks Filmcraft for; a multiple of `WAVE_HZ`.
const WAVE_RATE: usize = 4000;
/// Two times closer than this are the same boundary.
const EPS: f64 = 1e-3;
/// How long the gaps an edge drag opened take to close after the release.
pub const SETTLE_S: f64 = 0.25;


#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Snap {
    /// In/out land on keyframes: the export is a stream copy.
    Keyframe,
    /// In/out stay where they were asked: the export re-encodes only intersected GOPs.
    Frame,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
struct Edit {
    /// Removed ranges, sorted, never touching or overlapping.
    cuts: Vec<(f64, f64)>,
    /// Extra boundaries inside kept material (`S`).
    splits: Vec<f64>,
    #[serde(default)]
    crops: Vec<crate::spatial::ClipCrop>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pipelines: Vec<crate::spatial::ClipPipeline>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub cut: bool,
    /// 1-based among its own kind: "Keep 2", "Cut 1".
    pub number: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chapter {
    pub start: f64,
    pub title: String,
    /// The source's `ChapterUID` (Matroska only), kept so an export can
    /// re-aim the source's tags for this chapter at it. None for a chapter
    /// added here or read from a file without UIDs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CutProject {
    version: u32,
    duration: f64,
    edit: Edit,
    snap: Snap,
    chapters: Vec<Chapter>,
    chapters_edited: bool,
}

fn validate_project(project: &CutProject, duration: f64) -> anyhow::Result<()> {
    anyhow::ensure!(project.version == 1, "unsupported timeline project version");
    anyhow::ensure!(duration.is_finite() && duration > 0.0 &&
        project.duration.is_finite() && (project.duration - duration).abs() <= 0.05,
        "source duration changed");
    let mut previous_end = 0.0;
    for &(start, end) in &project.edit.cuts {
        anyhow::ensure!(start.is_finite() && end.is_finite() && start >= previous_end &&
            end > start + EPS && end <= duration + EPS, "invalid saved cut range");
        previous_end = end;
    }
    for c in &project.edit.crops {
        anyhow::ensure!(c.start.is_finite() && c.end.is_finite() && c.start>=0. && c.end>c.start && c.end<=duration+EPS
            && [c.crop.x,c.crop.y,c.crop.w,c.crop.h].iter().all(|v|v.is_finite()) && c.crop.x>=0. && c.crop.y>=0. && c.crop.w>=1. && c.crop.h>=1., "invalid saved crop");
    }
    let mut previous = 0.;
    for p in &project.edit.pipelines {
        anyhow::ensure!(p.start >= previous && p.end > p.start && p.end <= duration + EPS
            && !p.stages.is_empty() && p.stages.iter().all(|(id, settings)| !id.is_empty() && settings.is_object()),
            "invalid saved segment pipeline");
        previous = p.end;
    }
    let mut previous_split = 0.0;
    for &at in &project.edit.splits {
        anyhow::ensure!(at.is_finite() && at > previous_split + EPS && at < duration - EPS &&
            !project.edit.cuts.iter().any(|&(start, end)| at > start - EPS && at < end + EPS),
            "invalid saved split");
        previous_split = at;
    }
    anyhow::ensure!(project.chapters.iter().all(|chapter| chapter.start.is_finite() &&
        chapter.start >= 0.0 && chapter.start <= duration + EPS), "invalid saved chapter");
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Encoded video packets between successive key packets, in decode order.
#[derive(Debug, Default)]
pub struct Gop {
    pub start: f64,
    pub end: f64,
    pub packets: usize,
    pub bytes: u64,
}

/// Decoder picture type and random-access flag are independent.
#[derive(Debug, Clone, Copy)]
pub struct FrameInfo {
    pub pts: f64,
    pub kind: char,
    pub key: bool,
}

#[cfg(test)]
fn parse_frame(line: &str) -> Option<FrameInfo> {
    let mut frame = FrameInfo { pts: f64::NAN, kind: '?', key: false };
    for field in line.split('|') {
        if let Some(t) = field.strip_prefix("best_effort_timestamp_time=") { frame.pts = t.parse().ok()?; }
        if let Some(k) = field.strip_prefix("pict_type=") { frame.kind = match k { "I" => 'I', "P" => 'P', "B" => 'B', _ => '?' }; }
        if let Some(k) = field.strip_prefix("key_frame=") { frame.key = k == "1"; }
    }
    frame.pts.is_finite().then_some(frame)
}

/// Decode and stream native metadata in small batches, checking cancellation between packets.
fn read_frames(path: &Path, cancel: &AtomicBool, send: &dyn Fn(Vec<FrameInfo>) -> bool) {
    if let Err(e) = crate::media_io::inspect(path, cancel, send) {
        log::warn!("frame inspection: {e}");
    }
}

struct Scan {
    gops: Vec<Gop>,
    frames: Vec<f64>,
    keys: Vec<f64>,
    chapters: Vec<Chapter>,
    facts: Facts,
}

/// What the file's streams say about themselves, for the inspector's
/// Streams tab and the chip strip over the chapter list. Rows are
/// `(key, value)` pairs already formatted the way the panel shows them.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// `H.264 · High 5.1`, or empty until the scan lands.
    pub video_title: String,
    pub video: Vec<(&'static str, String)>,
    /// `AAC LC`; empty when the file has no audio.
    pub audio_title: String,
    pub audio: Vec<(&'static str, String)>,
    /// `SRT`, `MOV text`; empty when the file has no subtitle stream.
    pub subs_title: String,
    /// The short strip: `H.264`, `2160p`, `23.976`, `AAC 2ch`, `SRT`.
    pub chips: Vec<String>,
}

pub struct Cut {
    pub path: PathBuf,
    pub duration: f64,
    /// Keyframe times of the first video stream, sorted. Empty until the
    /// scan lands (`scanning`), and snapping is the identity until then.
    pub keys: Vec<f64>,
    pub gops: Vec<Gop>,
    pub frames: Vec<f64>,
    pub frame_info: Vec<FrameInfo>,
    frame_rx: Option<Stream<Vec<FrameInfo>>>,
    frame_zoom_limit: f64,
    encode: Option<Job<Result<PathBuf, String>>>,
    pub reload: Option<PathBuf>,
    pub chapters: Vec<Chapter>,
    /// Chapters were added here, so an export has something to write even
    /// with nothing cut.
    pub chapters_edited: bool,
    pub facts: Facts,
    pub cues: Vec<Cue>,
    /// One peak (0–255) per `1 / WAVE_HZ` seconds of the first audio stream.
    pub wave: Vec<u8>,
    pub in_req: Option<f64>,
    pub out_req: Option<f64>,
    pub snap: Snap,
    /// Timeline view: the timeline time (`pos`, source time with the cuts
    /// closed up) at the lanes' left edge, and the scale in logical px per
    /// second. 0 px/s = not fitted yet.
    pub t0: f64,
    pub pps: f64,
    pub status: String,
    edit: Edit,
    undo: Vec<Edit>,
    /// The removed ranges as they stood when an edge was grabbed. While it
    /// is set, the lanes close up only over material that was ALREADY gone
    /// then: what the drag removes stays open as empty space until the
    /// gesture ends (`hold_layout` / `settle_layout`).
    held: Option<Vec<(f64, f64)>>,
    /// After the release: how far (0..1, `SETTLE_S`) the gaps the drag
    /// opened have closed, and the cuts it settles (another edit ends it).
    settle: Option<(f64, Vec<(f64, f64)>)>,
    scan: Option<Job<Result<Scan, String>>>,
    cue_rx: Option<Job<Vec<Cue>>>,
    wave_rx: Option<Stream<Vec<u8>>>,
    export: Option<Job<Result<Vec<PathBuf>, String>>>,
    pub exported: Vec<PathBuf>,
    /// Cancels Filmcraft waveform decoding when the mode is dropped.
    cancel: Arc<AtomicBool>,
    /// Called by every `Job` the model spawns when it finishes (`App::wake`).
    wake: Notify,
}

impl Drop for Cut {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Cut {
    /// The model alone, no workers: what the tests drive.
    pub fn new(path: &Path, duration: f64, wake: Notify) -> Self {
        Self {
            path: path.to_path_buf(),
            duration,
            keys: Vec::new(),
            gops: Vec::new(),
            frame_info: Vec::new(), frame_rx: None,
            frames: Vec::new(), frame_zoom_limit: 600.0, encode: None, reload: None,
            chapters: Vec::new(),
            chapters_edited: false,
            facts: Facts::default(),
            cues: Vec::new(),
            wave: Vec::new(),
            in_req: None,
            out_req: None,
            snap: Snap::Keyframe,
            t0: 0.0,
            pps: 0.0,
            status: String::new(),
            edit: Edit::default(),
            undo: Vec::new(),
            held: None,
            settle: None,
            scan: None,
            cue_rx: None,
            wave_rx: None,
            export: None, exported: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            wake,
        }
    }

    /// The model plus its three readers, each on a worker.
    pub fn open(path: &Path, duration: f64, wake: Notify) -> Self {
        let mut cut = Self::new(path, duration, wake);
        if let Err(error) = cut.load_project() {
            log::warn!("timeline project could not load: {error}");
            cut.status = format!("Timeline project could not load: {error}");
        }
        let p = path.to_path_buf();
        cut.scan = Some(Job::spawn(&cut.wake, move |_cancel| {
            scan(&p).map_err(|e| e.to_string())
        }));
        let p = path.to_path_buf();
        cut.cue_rx = Some(Job::spawn(&cut.wake, move |_cancel| {
            read_cues(&p)
        }));
        let p = path.to_path_buf();
        let cancel = cut.cancel.clone();
        cut.wave_rx = Some(Stream::spawn(&cut.wake, move |_stream_cancel, send| {
            read_wave(&p, &cancel, send);
        }));
        cut.start_frame_reader();
        cut
    }

    /// Sidecar for editable decisions. Export still writes the finished video.
    pub fn project_path(&self) -> PathBuf {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(".abner.json");
        self.path.with_file_name(name)
    }

    pub fn save_project(&mut self) -> anyhow::Result<PathBuf> {
        let project = CutProject { version: 1, duration: self.duration, edit: self.edit.clone(),
            snap: self.snap, chapters: self.chapters.clone(), chapters_edited: self.chapters_edited };
        validate_project(&project, self.duration)?;
        let path = self.project_path();
        let mut temp_name = path.as_os_str().to_os_string();
        temp_name.push(format!(".tmp.{}", std::process::id()));
        let temp = PathBuf::from(temp_name);
        let result = (|| -> anyhow::Result<()> {
            std::fs::write(&temp, serde_json::to_vec_pretty(&project)?)?;
            std::fs::rename(&temp, &path)?;
            Ok(())
        })();
        if result.is_err() { let _ = std::fs::remove_file(&temp); }
        result?;
        self.status = format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy());
        Ok(path)
    }

    /// The media now carries the single-interval trim/crop in its container.
    /// Clear those timeline operations before saving the recovery sidecar at
    /// the new presentation duration.
    pub(crate) fn reset_after_metadata_write(&mut self, duration: f64) {
        self.duration = duration;
        self.edit = Edit::default();
        self.undo.clear();
        self.in_req = None;
        self.out_req = None;
        self.chapters = crate::media_metadata::timeline(&self.path).ok().flatten()
            .map(|t| t.chapters).unwrap_or_default();
        self.chapters_edited = false;
        self.status = "Metadata edit written to source".into();
    }

    pub(crate) fn remove_inherited_crop(&mut self, crop: crate::mask::Crop) {
        self.edit.crops.retain(|c| !(c.start <= EPS && c.end >= self.duration - EPS && c.crop == crop));
        self.undo.clear();
    }

    fn load_project(&mut self) -> anyhow::Result<()> {
        let path = self.project_path();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let project: CutProject = serde_json::from_slice(&bytes)?;
        validate_project(&project, self.duration)?;
        self.edit = project.edit;
        self.snap = project.snap;
        self.chapters = project.chapters;
        self.chapters_edited = project.chapters_edited;
        self.status = format!("Loaded {}", path.file_name().unwrap_or_default().to_string_lossy());
        Ok(())
    }

    fn start_frame_reader(&mut self) {
        // Dropping the old reader's `Stream` raises its flag.
        self.frame_rx = None;
        self.frame_info.clear();
        let path = self.path.clone();
        self.frame_rx = Some(Stream::spawn(&self.wake, move |cancel, send| read_frames(&path, cancel.flag(), send)));
    }

    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    pub fn reading_wave(&self) -> bool {
        self.wave_rx.is_some()
    }

    pub fn exporting(&self) -> bool {
        self.export.is_some()
    }

    /// Take whatever the workers have finished.
    /// Use the loop's waker for jobs spawned from now on (`App::set_wake`).
    pub fn set_wake(&mut self, wake: Notify) {
        self.wake = wake;
    }

    pub fn poll(&mut self) {
        match take(&mut self.scan) {
            Some(Some(Ok(scan))) => {
                if !self.chapters_edited { self.chapters = scan.chapters; }
                self.facts = scan.facts;
                self.gops = scan.gops;
                self.frame_zoom_limit = 160.0 * scan.frames.len().max(1) as f64 / self.duration.max(0.001);
                self.frames = scan.frames;
                self.set_keys(scan.keys);
            }
            Some(Some(Err(e))) => {
                log::error!("keyframe scan failed: {e}");
                self.status = format!("Keyframe scan failed: {e}");
            }
            Some(None) => self.status = "Keyframe scan failed: worker stopped".into(),
            None => {}
        }
        if let Some(stream) = &mut self.frame_rx {
            let ended = stream.drain(|mut batch| {
                        batch.sort_by(|a,b| a.pts.total_cmp(&b.pts));
                        let reordered = self.frame_info.last().zip(batch.first()).is_some_and(|(a,b)| a.pts > b.pts);
                        self.frame_info.append(&mut batch);
                        if reordered { self.frame_info.sort_by(|a,b| a.pts.total_cmp(&b.pts)); }
            });
            if ended { self.frame_rx = None; }
        }
        if let Some(Some(cues)) = take(&mut self.cue_rx) {
            self.cues = cues;
        }
        // The waveform arrives in batches, so it fills in left to right while
        // a long file's audio is still being decoded. The lane says "reading"
        // only until the worker ends.
        if let Some(stream) = &mut self.wave_rx {
            let ended = stream.drain(|mut batch| self.wave.append(&mut batch));
            if ended { self.wave_rx = None; }
        }
        match take(&mut self.encode) {
            Some(Some(Ok(path))) => {
                self.path = path.clone();
                self.start_frame_reader();
                self.reload = Some(path.clone());
                self.status = "Encoded split GOPs; original source preserved".into();
                self.scan = Some(Job::spawn(&self.wake, move |_cancel| scan(&path).map_err(|e| e.to_string())));
            }
            Some(Some(Err(e))) => self.status = format!("Encode failed: {e}"),
            Some(None) => self.status = "Encode failed: worker stopped".into(),
            None => {}
        }
        match take(&mut self.export) {
            Some(Some(Ok(paths))) => {
                self.status = if paths.len() == 1 { format!("Exported {}", paths[0].file_name().unwrap_or_default().to_string_lossy()) }
                    else { format!("Exported {} clips", paths.len()) };
                self.exported = paths;
            }
            Some(Some(Err(e))) => {
                log::error!("cut export failed: {e}");
                self.status = format!("Export failed: {e}");
            }
            Some(None) => self.status = "Export failed: worker stopped".into(),
            None => {}
        }
    }

    pub fn set_keys(&mut self, mut keys: Vec<f64>) {
        keys.sort_by(f64::total_cmp);
        keys.dedup_by(|a, b| (*a - *b).abs() < EPS);
        self.keys = keys;
    }

    /// The keyframe at or before `t` (the start of its GOP).
    pub fn prev_key(&self, t: f64) -> f64 {
        let i = self.keys.partition_point(|k| *k <= t + EPS);
        if i == 0 { 0.0 } else { self.keys[i - 1] }
    }

    /// The keyframe at or after `t`; the end of the clip past the last one.
    pub fn next_key(&self, t: f64) -> f64 {
        let i = self.keys.partition_point(|k| *k < t - EPS);
        self.keys.get(i).copied().unwrap_or(self.duration)
    }

    /// The chapter to jump to from `t`: the next one's start going forward;
    /// going back, the current one's start, or the previous one when the
    /// playhead is already within a second of it (the usual double-press).
    pub fn chapter_step(&self, t: f64, dir: i32) -> Option<f64> {
        if dir > 0 {
            self.chapters.iter().map(|c| c.start).find(|s| *s > t + EPS)
        } else {
            let before: Vec<f64> = self.chapters.iter().map(|c| c.start).filter(|s| *s < t - EPS).collect();
            match before.as_slice() {
                [] => None,
                [.., prev, last] if t - last < 1.0 => Some(*prev),
                [.., last] => Some(*last),
            }
        }
    }

    /// The keyframe strictly before / after `t`, for ⇧← / ⇧→.
    /// Every frame is a keyframe (ProRes, DNxHD, MJPEG, all-intra H.264):
    /// a keyframe step is a frame step, so the transport's keyframe buttons
    /// are dead. False until the scan lands.
    pub fn all_intra(&self) -> bool {
        self.frames.len() > 1 && self.keys.len() >= self.frames.len()
    }

    pub fn key_step(&self, t: f64, dir: i32) -> f64 {
        key_step(&self.keys, t, dir)
    }

    /// Start a chapter at `t`. Refused within half a second of one that is
    /// already there. Returns its (1-based) number.
    ///
    /// The list, the lane flags and the export all number chapters by
    /// position, so a default title ("Chapter N") is renumbered to match:
    /// a chapter added before the others must not read "Chapter 2" beside
    /// flag 1. Titles that aren't the default pattern are left alone.
    pub fn add_chapter(&mut self, t: f64) -> Option<usize> {
        let t = t.clamp(0.0, self.duration);
        if self.chapters.iter().any(|c| (c.start - t).abs() < 0.5) {
            return None;
        }
        let at = self.chapters.partition_point(|c| c.start < t);
        self.chapters.insert(at, Chapter { start: t, title: "Chapter 0".into(), uid: None });
        for (i, c) in self.chapters.iter_mut().enumerate() {
            let default = c.title.strip_prefix("Chapter ").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if default { c.title = format!("Chapter {}", i + 1); }
        }
        self.chapters_edited = true;
        Some(at + 1)
    }

    pub fn on_key(&self, t: f64, frame: f64) -> bool {
        !self.keys.is_empty() && (t - self.prev_key(t + frame * 0.5)).abs() < frame * 0.5
    }

    pub fn next_frame(&self, t: f64) -> f64 {
        if self.frames.is_empty() { return t; }
        self.frames.get(self.frames.partition_point(|p| *p < t - 1e-6)).copied().unwrap_or(self.duration)
    }

    fn snap_in(&self, t: f64) -> f64 {
        if self.snap == Snap::Frame { self.next_frame(t) } else if self.keys.is_empty() { t } else { self.prev_key(t) }
    }

    fn snap_out(&self, t: f64) -> f64 {
        if self.snap == Snap::Frame { self.next_frame(t) } else if self.keys.is_empty() { t } else { self.next_key(t) }
    }

    /// Where a split asked for at `t` would land.
    pub fn split_point(&self, t: f64) -> f64 {
        if self.snap == Snap::Frame { return self.next_frame(t); }
        if self.keys.is_empty() { return t; }
        let i = self.keys.partition_point(|k| *k < t);
        match (i.checked_sub(1).map(|j| self.keys[j]), self.keys.get(i).copied()) {
            (Some(a), Some(b)) => if t - a <= b - t { a } else { b },
            (Some(a), None) => a,
            (None, Some(b)) => b,
            _ => t,
        }
    }

    pub fn in_snapped(&self) -> Option<f64> {
        self.in_req.map(|t| self.snap_in(t))
    }

    pub fn out_snapped(&self) -> Option<f64> {
        self.out_req.map(|t| self.snap_out(t))
    }

    /// The range `X` would remove: both points set, snapped, non-empty.
    pub fn selection(&self) -> Option<(f64, f64)> {
        let (a, b) = (self.in_snapped()?, self.out_snapped()?);
        (b - a > EPS).then_some((a, b))
    }

    pub fn set_in(&mut self, t: f64) {
        self.in_req = Some(t.clamp(0.0, self.duration));
        if self.out_req.is_some_and(|o| o <= t) {
            self.out_req = None;
        }
    }

    pub fn set_out(&mut self, t: f64) {
        self.out_req = Some(t.clamp(0.0, self.duration));
        if self.in_req.is_some_and(|i| i >= t) {
            self.in_req = None;
        }
    }

    pub fn clear_selection(&mut self) {
        self.in_req = None;
        self.out_req = None;
    }

    /// Drop the newest undo step so the edit it recorded rides the one
    /// before it: several cuts made as one gesture undo as one.
    pub fn merge_last_undo(&mut self) {
        if self.undo.len() >= 2 { self.undo.pop(); }
    }

    /// The selection is exactly a range already cut: `X` puts it back.
    pub fn selection_is_cut(&self) -> bool {
        self.selection().is_some_and(|(a, b)| {
            self.edit.cuts.iter().any(|c| (c.0 - a).abs() < EPS && (c.1 - b).abs() < EPS)
        })
    }

    /// Remove the selection — or restore it, when it names an existing cut.
    pub fn cut_selection(&mut self) -> bool {
        let Some((a, b)) = self.selection() else { return false };
        self.undo.push(self.edit.clone());
        if self.selection_is_cut() {
            self.edit.cuts.retain(|c| !((c.0 - a).abs() < EPS && (c.1 - b).abs() < EPS));
        } else {
            self.remove_range(a, b);
        }
        self.clear_selection();
        true
    }

    /// Put removed range `index` back, as its own clip: its ends become
    /// splits, so the material returns between the clips it was cut from.
    /// One undo step. Returns the restored range.
    pub fn restore_cut(&mut self, index: usize) -> Option<(f64, f64)> {
        let (a, b) = *self.edit.cuts.get(index)?;
        self.undo.push(self.edit.clone());
        self.edit.cuts.remove(index);
        for t in [a, b] {
            if t > EPS && t < self.duration - EPS && !self.edit.splits.iter().any(|s| (s - t).abs() < EPS) {
                self.edit.splits.push(t);
            }
        }
        self.edit.splits.sort_by(f64::total_cmp);
        self.status = format!("Restored {:.2} s", b - a);
        Some((a, b))
    }

    /// A boundary at `t` (snapped to the nearest keyframe). False when it would
    /// land on an existing boundary or inside removed material.
    pub fn split(&mut self, t: f64) -> bool {
        let t = self.split_point(t);
        if t < EPS || t > self.duration - EPS || self.boundaries().iter().any(|b| (b - t).abs() < EPS) {
            return false;
        }
        if self.edit.cuts.iter().any(|c| t > c.0 && t < c.1) {
            return false;
        }
        self.undo.push(self.edit.clone());
        self.edit.splits.push(t);
        self.edit.splits.sort_by(f64::total_cmp);
        true
    }

    /// `B` / `E`: make the playhead the start (`head`) or the end of the clip
    /// it is in, a split there (snapped as `S` snaps) with the part of the
    /// clip before / after it removed, as one undo step. Returns the removed
    /// range; None when the playhead is not inside a kept clip or the snapped
    /// point is that clip's own edge, so there is nothing to remove.
    pub fn trim_clip(&mut self, t: f64, head: bool) -> Option<(f64, f64)> {
        // At a boundary the clip that starts there already begins at the
        // playhead, and the one that ends there already ends at it.
        let seg = self.segments().into_iter().find(|s| !s.cut
            && if head { t >= s.start - EPS && t < s.end - EPS } else { t > s.start + EPS && t <= s.end + EPS })?;
        let p = self.split_point(t).clamp(seg.start, seg.end);
        let (a, b) = if head { (seg.start, p) } else { (p, seg.end) };
        if b - a <= EPS { return None; }
        self.undo.push(self.edit.clone());
        self.remove_range(a, b);
        Some(if head { (seg.start, p) } else { (p, seg.end) })
    }

    fn remove_range(&mut self, mut a: f64, mut b: f64) {
        self.edit.cuts.retain(|c| {
            let touches = c.0 <= b + EPS && c.1 >= a - EPS;
            if touches { a = a.min(c.0); b = b.max(c.1); }
            !touches
        });
        self.edit.cuts.push((a, b));
        self.edit.cuts.sort_by(|x, y| x.0.total_cmp(&y.0));
        self.edit.splits.retain(|s| *s <= a + EPS || *s >= b - EPS);
    }

    /// Delete exactly the existing clip boundaries, regardless of snap mode.
    pub fn delete_clip_at(&mut self, t: f64) -> Option<Segment> {
        if !(0.0..=self.duration).contains(&t) { return None; }
        let clip = self.piece_at(t).filter(|s| !s.cut)?;
        self.undo.push(self.edit.clone());
        self.remove_range(clip.start, clip.end);
        self.clear_selection();
        Some(clip)
    }

    /// The piece, kept or removed, the playhead is in.
    fn piece_at(&self, t: f64) -> Option<Segment> {
        let segs = self.segments();
        segs.iter().find(|s| t >= s.start - EPS && t < s.end - EPS).or(segs.last()).cloned()
    }

    /// Where the clip under `t` starts.
    pub fn clip_start(&self, t: f64) -> f64 {
        self.piece_at(t).map_or(0.0, |s| s.start)
    }

    /// The last frame of the clip under `t` (`frame` is one frame period,
    /// used until the scan has listed the frames).
    pub fn clip_end(&self, t: f64, frame: f64) -> f64 {
        let Some(seg) = self.piece_at(t) else { return t };
        let i = self.frames.partition_point(|p| *p < seg.end - EPS);
        match i.checked_sub(1).map(|i| self.frames[i]) {
            Some(last) if last >= seg.start - EPS => last,
            _ => (seg.end - frame).max(seg.start),
        }
    }

    /// The start of the first kept clip that begins after `t`.
    pub fn next_clip(&self, t: f64) -> Option<f64> {
        self.segments().into_iter().find(|s| !s.cut && s.start > t + EPS).map(|s| s.start)
    }

    /// The boundaries that joining `ranges` (kept pieces, as `segments`
    /// reports them) would remove: the splits where each piece ends and the
    /// next begins. None unless there are at least two pieces, every one is
    /// a kept piece as it stands, and they run back to back — a kept piece
    /// that was not picked, or a cut, between two of them makes the set not
    /// adjacent, and there is nothing to join.
    pub fn joinable(&self, ranges: &[(f64, f64)]) -> Option<Vec<f64>> {
        if ranges.len() < 2 { return None; }
        let configuration = |(a, b): (f64, f64)| {
            self.clip_pipeline_at((a + b) / 2.).map(|p| (&p.stages, &p.presets))
        };
        if ranges.iter().any(|&range| configuration(range) != configuration(ranges[0])) { return None; }
        let crop=self.crop_at((ranges[0].0+ranges[0].1)/2.);
        if ranges.iter().any(|(a,b)|self.crop_at((a+b)/2.)!=crop) {return None;}
        let keeps: Vec<Segment> = self.segments().into_iter().filter(|s| !s.cut).collect();
        let mut picked: Vec<usize> = ranges.iter().map(|(a, b)| {
            keeps.iter().position(|s| (s.start - a).abs() < EPS && (s.end - b).abs() < EPS)
        }).collect::<Option<Vec<_>>>()?;
        picked.sort_unstable();
        picked.dedup();
        if picked.len() < 2 || picked.windows(2).any(|w| w[1] != w[0] + 1) { return None; }
        // Neighbours in the kept list still leave room for a cut between:
        // a seam is where one piece ends exactly as the next begins.
        if picked.windows(2).any(|w| (keeps[w[0]].end - keeps[w[1]].start).abs() > EPS) { return None; }
        Some(picked.windows(2).map(|w| keeps[w[0]].end).collect())
    }

    /// Make the picked, adjacent kept pieces one clip: the splits between
    /// them go, as one undo step. Returns the joined range.
    pub fn join(&mut self, ranges: &[(f64, f64)]) -> Option<(f64, f64)> {
        let seams = self.joinable(ranges)?;
        self.undo.push(self.edit.clone());
        self.edit.splits.retain(|s| !seams.iter().any(|t| (s - t).abs() < EPS));
        let a = ranges.iter().map(|r| r.0).fold(f64::INFINITY, f64::min);
        let b = ranges.iter().map(|r| r.1).fold(f64::NEG_INFINITY, f64::max);
        Some((a, b))
    }

    /// Where a dragged edge lands: the nearest keyframe, or as asked.
    fn snap_near(&self, t: f64) -> f64 {
        if self.snap == Snap::Frame { return self.next_frame(t); }
        if self.keys.is_empty() { return t; }
        let (a, b) = (self.prev_key(t), self.next_key(t));
        if t - a <= b - t { a } else { b }
    }

    /// One undo step for a whole drag: call once when an edge is grabbed.
    pub fn begin_trim(&mut self) {
        self.undo.push(self.edit.clone());
    }

    /// Drag the boundary at `edge` to `to` (snapped to the nearest
    /// keyframe), and return where it now is. A cut's edge resizes the cut
    /// (down to nothing, which removes it); a split slides; the clip's own
    /// start or end trims a new cut in from that side. An edge never
    /// crosses its neighbours.
    pub fn move_edge(&mut self, edge: f64, to: f64) -> f64 {
        let bounds = self.boundaries();
        let Some(i) = bounds.iter().position(|b| (b - edge).abs() < EPS) else { return edge };
        let lo = if i == 0 { 0.0 } else { bounds[i - 1] };
        let hi = bounds.get(i + 1).copied().unwrap_or(self.duration);
        let to = self.snap_near(to.clamp(lo, hi)).clamp(lo, hi);
        for p in &mut self.edit.pipelines {
            if (p.start-edge).abs()<EPS && edge>EPS { p.start=to; }
            if (p.end-edge).abs()<EPS && edge<self.duration-EPS { p.end=to; }
        }
        self.edit.pipelines.retain(|p| p.end > p.start + EPS);
        for c in &mut self.edit.crops {
            if (c.start-edge).abs()<EPS && edge>EPS {c.start=to;}
            if (c.end-edge).abs()<EPS && edge<self.duration-EPS {c.end=to;}
        }
        self.edit.crops.retain(|c|c.end>c.start+EPS);
        if let Some(c) = self.edit.cuts.iter_mut().find(|c| (c.1 - edge).abs() < EPS) {
            // The far edge of the cut on the left: this one may also pull
            // back INTO the cut, down to its start.
            c.1 = to.max(c.0);
            let to = c.1;
            self.edit.cuts.retain(|c| c.1 - c.0 > EPS);
            return to;
        }
        if let Some(c) = self.edit.cuts.iter_mut().find(|c| (c.0 - edge).abs() < EPS) {
            c.0 = to.min(c.1);
            let to = c.0;
            self.edit.cuts.retain(|c| c.1 - c.0 > EPS);
            return to;
        }
        if let Some(i) = self.edit.splits.iter().position(|s| (*s - edge).abs() < EPS) {
            // A split dragged onto a neighbour is that neighbour: drop it —
            // and only it (by index: the neighbour may be a split too, and
            // the other splits are not in this drag).
            if to - lo <= EPS || hi - to <= EPS {
                self.edit.splits.remove(i);
            } else {
                self.edit.splits[i] = to;
                self.edit.splits.sort_by(f64::total_cmp);
            }
            return to;
        }
        if i == 0 && to > EPS {
            self.edit.cuts.insert(0, (0.0, to));
        } else if i + 1 == bounds.len() && self.duration - to > EPS {
            self.edit.cuts.push((to, self.duration));
        }
        // A trim that ran up against the next cut is one cut with it.
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for c in self.edit.cuts.drain(..) {
            match merged.last_mut() {
                Some(last) if c.0 - last.1 < EPS => last.1 = c.1,
                _ => merged.push(c),
            }
        }
        self.edit.cuts = merged;
        to
    }

    /// A restored pipeline's timeline (`App::apply_pipeline`): what the
    /// export kept becomes the kept clips, every other part a cut, and its
    /// clip crops, segment pipelines and chapters come back with it. One undo
    /// step returns the edit that was here.
    pub(crate) fn restore(&mut self, keeps: &[(f64, f64)], crops: &[crate::spatial::ClipCrop],
        pipelines: &[crate::spatial::ClipPipeline], chapters: Option<&[Chapter]>) {
        let mut cuts = Vec::new();
        let mut at = 0.0;
        for &(start, end) in keeps {
            let (start, end) = (start.clamp(0., self.duration), end.clamp(0., self.duration));
            if start - at > EPS { cuts.push((at, start)); }
            at = at.max(end);
        }
        if self.duration - at > EPS { cuts.push((at, self.duration)); }
        let mut splits: Vec<f64> = keeps.windows(2).filter(|w| (w[0].1 - w[1].0).abs() <= EPS).map(|w| w[0].1).collect();
        splits.dedup();
        self.undo.push(self.edit.clone());
        self.edit = Edit { cuts, splits, crops: crops.to_vec(), pipelines: pipelines.to_vec() };
        if let Some(list) = chapters {
            self.chapters = list.to_vec();
            self.chapters_edited = true;
        }
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(edit) => { self.edit = edit; true }
            None => false,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) fn has_segment_pipelines(&self) -> bool {
        !self.edit.pipelines.is_empty() && self.segments().iter()
            .any(|s| !s.cut && !self.pipeline_at((s.start + s.end) / 2.).is_empty())
    }

    pub(crate) fn pipelines(&self) -> &[crate::spatial::ClipPipeline] { &self.edit.pipelines }

    pub(crate) fn pipeline_at(&self, t: f64) -> &[(String, serde_json::Value)] {
        self.clip_pipeline_at(t).map_or(&[], |p| p.stages.as_slice())
    }

    pub(crate) fn clip_pipeline_at(&self, t: f64) -> Option<&crate::spatial::ClipPipeline> {
        self.edit.pipelines.iter().find(|p| t >= p.start && t < p.end)
    }

    pub(crate) fn set_pipeline(&mut self, pipeline: crate::spatial::ClipPipeline) {
        let (start, end) = (pipeline.start, pipeline.end);
        if self.clip_pipeline_at((start + end) / 2.).map_or(pipeline.stages.is_empty(),
            |p| p.stages == pipeline.stages && p.presets == pipeline.presets) { return; }
        self.undo.push(self.edit.clone());
        let mut ranges = Vec::new();
        for p in self.edit.pipelines.drain(..) {
            if p.end <= start || p.start >= end { ranges.push(p); continue; }
            if p.start < start { ranges.push(crate::spatial::ClipPipeline { end: start, ..p.clone() }); }
            if p.end > end { ranges.push(crate::spatial::ClipPipeline { start: end, ..p }); }
        }
        if !pipeline.stages.is_empty() { ranges.push(pipeline); }
        ranges.sort_by(|a,b| a.start.total_cmp(&b.start));
        for p in ranges {
            if let Some(last) = self.edit.pipelines.last_mut() && (last.end-p.start).abs()<EPS && last.stages==p.stages && last.presets==p.presets {
                last.end = p.end;
            } else { self.edit.pipelines.push(p); }
        }
    }

    pub(crate) fn crops(&self) -> &[crate::spatial::ClipCrop] { &self.edit.crops }
    pub(crate) fn crop_at(&self, t:f64) -> Option<crate::mask::Crop> {
        self.edit.crops.iter().rev().find(|c|t>=c.start&&t<c.end).map(|c|c.crop)
    }
    pub(crate) fn set_crop(&mut self,start:f64,end:f64,crop:crate::mask::Crop) {
        self.undo.push(self.edit.clone());
        let mut crops=Vec::new();
        for c in self.edit.crops.drain(..) {
            if c.end<=start || c.start>=end {crops.push(c);continue}
            if c.start<start {crops.push(crate::spatial::ClipCrop{end:start,..c.clone()});}
            if c.end>end {crops.push(crate::spatial::ClipCrop{start:end,..c});}
        }
        crops.push(crate::spatial::ClipCrop{start,end,crop});
        crops.sort_by(|a,b|a.start.total_cmp(&b.start));
        let mut merged:Vec<crate::spatial::ClipCrop>=Vec::new();
        for c in crops {
            if let Some(last)=merged.last_mut() && (last.end-c.start).abs()<EPS && last.crop==c.crop {last.end=c.end;}
            else {merged.push(c);}
        }
        self.edit.crops=merged;
    }
    pub(crate) fn inherit_crop(&mut self,crop:Option<crate::mask::Crop>) {
        if self.edit.crops.is_empty() && let Some(crop)=crop {
            self.edit.crops.push(crate::spatial::ClipCrop{start:0.,end:self.duration,crop});
        }
    }
    pub fn cuts(&self) -> &[(f64, f64)] {
        &self.edit.cuts
    }

    pub fn splits(&self) -> &[f64] {
        &self.edit.splits
    }

    fn boundaries(&self) -> Vec<f64> {
        let mut b = vec![0.0, self.duration];
        for c in &self.edit.cuts {
            b.push(c.0);
            b.push(c.1);
        }
        b.extend(&self.edit.splits);
        for p in &self.edit.pipelines { b.extend([p.start, p.end]); }
        for c in &self.edit.crops { b.extend([c.start,c.end]); }
        b.sort_by(f64::total_cmp);
        b.dedup_by(|a, b| (*a - *b).abs() < EPS);
        b
    }

    /// The clip, start to end, as alternating kept and removed pieces.
    pub fn segments(&self) -> Vec<Segment> {
        let (mut keeps, mut cuts) = (0, 0);
        self.boundaries()
            .windows(2)
            .map(|w| {
                let mid = (w[0] + w[1]) / 2.0;
                let cut = self.edit.cuts.iter().any(|c| mid > c.0 && mid < c.1);
                let n = if cut { &mut cuts } else { &mut keeps };
                *n += 1;
                Segment { start: w[0], end: w[1], cut, number: *n }
            })
            .collect()
    }

    /// The kept ranges with splits ignored: what the export writes.
    pub fn keeps(&self) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        let mut at = 0.0;
        for c in &self.edit.cuts {
            if c.0 - at > EPS {
                out.push((at, c.0));
            }
            at = c.1;
        }
        if self.duration - at > EPS {
            out.push((at, self.duration));
        }
        out
    }

    pub fn kept(&self) -> f64 {
        self.keeps().iter().map(|k| k.1 - k.0).sum()
    }

    /// While playing: `t` is inside removed material, resume here.
    pub fn skip(&self, t: f64) -> Option<f64> {
        self.edit.cuts.iter().find(|c| t >= c.0 - EPS && t < c.1 - EPS).map(|c| c.1)
    }

    /// What keyframe snapping does to the selection that the user did not
    /// ask for: the extra material it removes at each end.
    pub fn warning(&self) -> Option<String> {
        if self.snap == Snap::Frame || self.keys.is_empty() {
            return None;
        }
        let extra_out = self.out_req.map(|t| self.snap_out(t) - t).unwrap_or(0.0);
        let extra_in = self.in_req.map(|t| t - self.snap_in(t)).unwrap_or(0.0);
        if extra_out >= extra_in && extra_out > 0.5 {
            let t = self.out_req?;
            let gop = self.next_key(t) - self.prev_key(t);
            Some(format!("Out sits inside a {gop:.1} s GOP — snapping also cuts {extra_out:.2} s you meant to keep."))
        } else if extra_in > 0.5 {
            let t = self.in_req?;
            let gop = self.next_key(t + EPS * 2.0) - self.prev_key(t);
            Some(format!("In sits inside a {gop:.1} s GOP — snapping also cuts {extra_in:.2} s you meant to keep."))
        } else {
            None
        }
    }

    /// The keyframes inside `[a, b]`.
    /// Keyframe count, median and longest GOP in seconds, once the scan
    /// has landed.
    pub fn gop_stats(&self) -> Option<(usize, f64, f64)> {
        if self.keys.len() < 2 { return None; }
        let mut gaps: Vec<f64> = self.keys.windows(2).map(|w| w[1] - w[0]).collect();
        gaps.sort_by(f64::total_cmp);
        Some((self.keys.len(), gaps[gaps.len() / 2], gaps[gaps.len() - 1]))
    }

    pub fn keys_in(&self, a: f64, b: f64) -> &[f64] {
        let lo = self.keys.partition_point(|k| *k < a);
        let hi = self.keys.partition_point(|k| *k <= b);
        &self.keys[lo..hi]
    }

    /// The loudest waveform peak (0..1) between two times.
    pub fn peak(&self, a: f64, b: f64) -> Option<f32> {
        let lo = ((a * WAVE_HZ) as usize).min(self.wave.len());
        let hi = ((b * WAVE_HZ).ceil() as usize).clamp(lo, self.wave.len());
        self.wave[lo..hi.max((lo + 1).min(self.wave.len()))].iter().max().map(|p| *p as f32 / 255.0)
    }

    // ---- timeline view ----

    /// Source GOP containing this display time; the end is exclusive.
    pub fn gop_at(&self, at: f64) -> Option<(f64, f64)> {
        let i = self.keys.partition_point(|t| *t <= at).checked_sub(1)?;
        let a = self.keys[i];
        let b = self.keys.get(i + 1).copied().unwrap_or(self.duration);
        (at < b).then_some((a, b))
    }

    /// Grabbing an edge: from now until `settle_layout`, the lanes keep
    /// open whatever the drag removes, so nothing jumps under the pointer.
    pub fn hold_layout(&mut self) {
        self.held = Some(self.edit.cuts.clone());
        self.settle = None;
    }

    /// The gesture ended: the gaps it opened close over `SETTLE_S`
    /// (`advance_settle`), showing which clips move where.
    pub fn settle_layout(&mut self) {
        if self.held.is_some() { self.settle = Some((0.0, self.edit.cuts.clone())); }
    }

    /// Step the closing gaps by `dt` seconds; true while they are moving.
    pub fn advance_settle(&mut self, dt: f64) -> bool {
        let Some((p, cuts)) = &mut self.settle else { return false };
        *p += dt / SETTLE_S;
        if *p >= 1.0 || *cuts != self.edit.cuts {
            self.settle = None;
            self.held = None;
            return false;
        }
        true
    }

    /// The gaps are closing (the window needs frames until they have).
    pub fn settling(&self) -> bool {
        self.settle.is_some()
    }

    /// The removed ranges the axis closes up over, each with how far it is
    /// closed (1 = takes no width). `None` = every cut, fully closed.
    fn layout(&self) -> Option<Vec<(f64, f64, f64)>> {
        let held = self.held.as_ref()?;
        let closing = match &self.settle {
            Some((_, cuts)) if *cuts != self.edit.cuts => return None,
            Some((p, _)) => { let t = p.clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) }
            None => 0.0,
        };
        let mut out = Vec::new();
        for &(a, b) in &self.edit.cuts {
            // What of this cut was already gone at the grab stays closed;
            // the rest is the drag's, open (or closing).
            let mut at = a;
            let mut old: Vec<(f64, f64)> = held.iter().map(|h| (h.0.max(a), h.1.min(b))).filter(|h| h.1 - h.0 > 1e-9).collect();
            old.sort_by(|x, y| x.0.total_cmp(&y.0));
            for (ha, hb) in old {
                if ha - at > 1e-9 { out.push((at, ha, closing)); }
                out.push((ha, hb, 1.0));
                at = hb;
            }
            if b - at > 1e-9 { out.push((at, b, closing)); }
        }
        out.retain(|r| r.2 > 1e-9);
        Some(out)
    }

    /// Source time to timeline time. The lanes close up over removed
    /// material: a cut takes no width, so every kept clip sits against the
    /// one before it and a time inside a cut is the seam it left. While an
    /// edge is held, what the drag removed is still open (`layout`).
    pub fn pos(&self, t: f64) -> f64 {
        match self.layout() {
            None => t - self.edit.cuts.iter().map(|c| (t.min(c.1) - c.0).max(0.0)).sum::<f64>(),
            Some(l) => t - l.iter().map(|c| (t.min(c.1) - c.0).max(0.0) * c.2).sum::<f64>(),
        }
    }

    /// Timeline time back to source time. A seam is the start of the clip
    /// after it; past the last kept frame is that clip's end.
    pub fn source(&self, u: f64) -> f64 {
        let ranges = self.layout().unwrap_or_else(|| self.edit.cuts.iter().map(|c| (c.0, c.1, 1.0)).collect());
        let (mut at, mut left, mut last) = (0.0, u.max(0.0), 0.0);
        for &(a, b, closed) in &ranges {
            let keep = (a - at).max(0.0);
            if left < keep - EPS { return at + left; }
            if keep > EPS { last = a; }
            left = (left - keep).max(0.0);
            // A range still partly open takes its share of width.
            let open = (b - a) * (1.0 - closed);
            if open > EPS {
                if left < open { return a + left / (1.0 - closed); }
                left -= open;
                last = b;
            }
            at = b;
        }
        if self.duration - at > EPS { (at + left).min(self.duration) } else { last }
    }

    /// The timeline's length: what is kept.
    pub fn extent(&self) -> f64 {
        self.pos(self.duration)
    }

    /// Seconds the lanes show at the current scale.
    pub fn span(&self, width: f32) -> f64 {
        width as f64 / self.pps.max(1e-6)
    }

    /// Fit the first view (the design's 18 px/s, or the whole clip when
    /// that is shorter than the lanes) and keep `t0` inside the clip.
    pub fn fit_view(&mut self, width: f32) {
        let whole = (width as f64 / self.duration.max(0.1)).min(self.frame_zoom_limit);
        if self.pps <= 0.0 {
            self.pps = whole.max(18.0);
        }
        self.pps = self.pps.clamp(whole, whole.max(self.frame_zoom_limit));
        self.t0 = self.t0.clamp(0.0, (self.extent() - self.span(width)).max(0.0));
    }

    pub fn pan(&mut self, seconds: f64, width: f32) {
        self.t0 += seconds;
        self.fit_view(width);
    }

    /// Scale by `factor`, holding the time under `anchor` (px from the
    /// lanes' left edge) where it is.
    pub fn zoom(&mut self, factor: f64, anchor: f32, width: f32) {
        let t = self.t0 + anchor as f64 / self.pps.max(1e-6);
        self.pps *= factor;
        self.fit_view(width);
        self.t0 = t - anchor as f64 / self.pps;
        self.fit_view(width);
    }

    /// Where the scale sits between "the whole clip" (0) and the closest
    /// zoom (1), on a log scale — the zoom slider's position.
    pub fn zoom_fraction(&self, width: f32) -> f64 {
        let whole = (width as f64 / self.duration.max(0.1)).min(self.frame_zoom_limit);
        let range = (whole.max(self.frame_zoom_limit) / whole).ln();
        if range <= 0.0 { 1.0 } else { ((self.pps / whole).ln() / range).clamp(0.0, 1.0) }
    }

    pub fn set_zoom_fraction(&mut self, f: f64, anchor: f32, width: f32) {
        self.fit_view(width);
        let whole = (width as f64 / self.duration.max(0.1)).min(self.frame_zoom_limit);
        let target = whole * (whole.max(self.frame_zoom_limit) / whole).powf(f.clamp(0.0, 1.0));
        self.zoom(target / self.pps.max(1e-6), anchor, width);
    }

    /// Page the view so `t` is on screen.
    pub fn reveal(&mut self, t: f64, width: f32) {
        let span = self.span(width);
        let t = self.pos(t);
        if t < self.t0 || t > self.t0 + span {
            self.t0 = t - span * 0.1;
            self.fit_view(width);
        }
    }

    pub fn encoding(&self) -> bool { self.encode.is_some() }

    /// A GOP is pending when a kept segment ends or begins inside it. Switching
    /// snap modes cannot make an existing off-keyframe edit safe to copy.
    pub fn pending_gops(&self) -> Vec<crate::smart::Region> {
        let boundaries: Vec<_> = self.segments().into_iter().filter(|s| !s.cut)
            .flat_map(|s| [s.start, s.end]).collect();
        let mut affected = std::collections::BTreeMap::<usize, Vec<f64>>::new();
        for t in boundaries {
            let Some(i) = self.gops.partition_point(|g| g.start <= t).checked_sub(1) else { continue };
            let g = &self.gops[i];
            if t > g.start + EPS && t < g.end - EPS { affected.entry(i).or_default().push(t); }
        }
        affected.into_iter().map(|(i, mut inside)| {
            let g = &self.gops[i];
            inside.sort_by(f64::total_cmp); inside.dedup_by(|a,b| (*a-*b).abs() < EPS);
            let end = g.end.min(self.duration);
            let first = self.frames.partition_point(|t| *t < g.start - 1e-6);
            let last = self.frames.partition_point(|t| *t < end - 1e-6);
            let info_first = self.frame_info.partition_point(|f| f.pts < g.start - 1e-6);
            let info_last = self.frame_info.partition_point(|f| f.pts < end - 1e-6);
            let info = &self.frame_info[info_first..info_last];
            // Only shrink the job once every presentation timestamp in this GOP
            // has a known I/P type. Partial analysis stays conservative.
            let ip_only = last > first && info.len() == last-first &&
                info.iter().zip(&self.frames[first..last]).all(|(f,t)|
                    matches!(f.kind, 'I' | 'P') && (f.pts-t).abs() < 1e-6);
            let encode_start = if ip_only { inside[0] } else { g.start };
            crate::smart::Region { start: g.start, encode_start, end, boundaries: inside }
        }).collect()
    }

    pub fn copy_ready(&self) -> bool {
        !self.scanning() && !self.keys.is_empty() && self.segments().iter().filter(|s| !s.cut)
            .flat_map(|s| [s.start, s.end]).all(|t| {
                t < EPS || (t-self.duration).abs() < EPS || {
                    let i = self.keys.partition_point(|k| *k < t-EPS);
                    self.keys.get(i).is_some_and(|k| (*k-t).abs() < EPS)
                }
            })
    }

    pub fn start_encode(&mut self, at: Option<f64>, warnings: crate::encode_recovery::WarningSender) {
        if self.encoding() || self.exporting() || self.scanning() { return; }
        let regions: Vec<_> = self.pending_gops().into_iter().filter(|g| at.is_none_or(|t| t >= g.start && t < g.end)).collect();
        if regions.is_empty() { self.status = "No split GOPs need encoding".into(); return; }
        self.status = format!("Encoding {} GOPs…", regions.len());
        let path = self.path.clone(); let cancel = self.cancel.clone();
        let job = crate::media_io::repair_destination(&path)
            .and_then(|dest| crate::encode_recovery::Recipe::new(&path, &dest,
                crate::encode_recovery::Operation::Repair { regions }))
            .and_then(crate::encode_recovery::Recipe::prepare);
        let job = match job {
            Ok(job) => job,
            Err(error) => { self.status = format!("Could not save encode: {error:#}"); return; }
        };
        self.encode = Some(Job::spawn(&self.wake, move |_job_cancel| job.run(&cancel, &warnings).map_err(|e| e.to_string())));
    }

    // ---- export ----

    pub fn output_path(&self) -> PathBuf {
        let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
        let ext = match self.path.extension().map(|e| e.to_string_lossy().to_lowercase()) {
            Some(e) if matches!(e.as_str(), "mp4" | "mov" | "mkv" | "m4v") => e,
            _ => "mkv".into(),
        };
        self.path.with_file_name(format!("{stem}.cut.{ext}"))
    }

    pub fn output_path_for_clip(&self, index: usize, count: usize) -> PathBuf {
        let base = self.output_path();
        if count <= 1 { return base; }
        let stem = base.file_stem().unwrap_or_default().to_string_lossy();
        let ext = base.extension().unwrap_or_default().to_string_lossy();
        base.with_file_name(format!("{stem}-{:02}.{ext}", index + 1))
    }

    /// Write the kept ranges beside the source (`clip.cut.mp4`).
    pub fn start_export(&mut self, warnings: crate::encode_recovery::WarningSender) {
        if !self.edit.crops.is_empty() {self.status="Cropped clips require the Export workspace".into();return}
        if self.export.is_some() || self.encoding() || self.scanning() {
            return;
        }
        let keeps = self.keeps();
        if (self.edit.cuts.is_empty() && self.edit.splits.is_empty() && !self.chapters_edited) || keeps.is_empty() {
            self.status = "Nothing to export: cut something or add a chapter first".into();
            return;
        }
        let source = self.path.clone();
        let snap = if self.copy_ready() { Snap::Keyframe } else { Snap::Frame };
        let chapters = self.chapters.clone();
        let count = keeps.len();
        let destinations: Vec<_> = (0..count).map(|i| self.output_path_for_clip(i, count)).collect();
        let names: Vec<_> = destinations.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
        self.status = if count == 1 { format!("Exporting {}…", names[0]) } else { format!("Exporting {count} clips…") };
        let mut jobs = Vec::with_capacity(count);
        for (range, dest) in keeps.into_iter().zip(&destinations) {
            let op = crate::encode_recovery::Operation::Cut { video_only: false, keeps: vec![range], snap, chapters: Some(chapters.clone()) };
            match crate::encode_recovery::Recipe::new(&source, dest, op).and_then(crate::encode_recovery::Recipe::prepare) {
                Ok(job) => jobs.push(job),
                Err(error) => { self.status = format!("Could not save encode: {error:#}"); return; }
            }
        }
        self.export = Some(Job::spawn(&self.wake, move |_cancel| {
            jobs.into_iter().map(|job| job.run(&Default::default(), &warnings)).collect::<anyhow::Result<Vec<_>>>()
                .map_err(|e| format!("{e:#}"))
        }));
    }
}

/// Keyframes (the first video stream's packets flagged `K`) and chapters.
/// Reading packets is an index walk for MP4/MOV and a demux for the rest;
/// either way nothing is decoded.
#[cfg(test)]
fn parse_gops(data: &str) -> Vec<Gop> {
    let mut gops: Vec<Gop> = Vec::new();
    for line in data.lines() {
        let (mut pts, mut duration, mut size, mut key) = (None, 0.0_f64, None, false);
        for field in line.split('|') {
            if let Some((name, value)) = field.split_once('=') {
                match name {
                    "pts_time" => pts = value.parse::<f64>().ok().filter(|v| v.is_finite()),
                    "duration_time" => duration = value.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0),
                    "size" => size = value.parse::<u64>().ok(),
                    "flags" => key = value.contains('K'),
                    _ => {}
                }
            }
        }
        let Some(pts) = pts else { continue };
        if key {
            if let Some(previous) = gops.last_mut() { previous.end = pts; }
            gops.push(Gop { start: pts, end: pts, ..Gop::default() });
        }
        if let Some(gop) = gops.last_mut() {
            gop.packets += 1;
            gop.bytes += size.unwrap_or(0);
            gop.end = gop.end.max(pts + duration);
        }
    }
    gops
}

/// The keyframe strictly after (`dir > 0`) or before `t` in sorted `keys`:
/// `t` itself when none follows, 0 when none precedes.
pub fn key_step(keys: &[f64], t: f64, dir: i32) -> f64 {
    if dir > 0 {
        let i = keys.partition_point(|k| *k <= t + EPS);
        keys.get(i).copied().unwrap_or(t)
    } else {
        let i = keys.partition_point(|k| *k < t - EPS);
        if i == 0 { 0.0 } else { keys[i - 1] }
    }
}

/// A clip's keyframe times, the timeline's own numbers, for the pages that
/// have no `Cut` open. Blocks on the packet read: call it on a worker.
pub fn keyframes(path: &Path) -> Result<Vec<f64>, String> {
    scan(path).map(|s| s.keys).map_err(|e| e.to_string())
}

fn scan(path: &Path) -> anyhow::Result<Scan> {
    let owned = path.to_owned();
    let native = crate::fc::deadlined(
        "timeline metadata",
        std::time::Duration::from_secs(30),
        move || crate::media_metadata::timeline(&owned),
    )
    .map_err(anyhow::Error::msg)?
    .ok_or_else(|| anyhow::anyhow!("No Filmcraft packet metadata for this source"))?;
    let mut gops: Vec<Gop> = Vec::new();
    let mut frames = Vec::with_capacity(native.packets.len());
    for p in native.packets {
        frames.push(p.pts);
        if p.key {
            if let Some(g) = gops.last_mut() {
                g.end = p.pts;
            }
            gops.push(Gop {
                start: p.pts,
                end: p.pts,
                ..Default::default()
            });
        }
        if let Some(g) = gops.last_mut() {
            g.packets += 1;
            g.bytes += p.size;
            g.end = g.end.max(p.pts + p.duration);
        }
    }
    frames.sort_by(f64::total_cmp);
    frames.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
    let keys = gops.iter().map(|g| g.start).collect();
    let chapters = native.chapters;
    Ok(Scan {
        keys,
        chapters,
        gops,
        frames,
        facts: parse_facts(&native.facts),
    })
}

fn codec_name(raw: &str) -> String {
    match raw {
        "h264" => "H.264".into(),
        "hevc" => "H.265".into(),
        "prores" => "ProRes".into(),
        "av1" => "AV1".into(),
        "vp9" => "VP9".into(),
        "aac" => "AAC".into(),
        "mp3" => "MP3".into(),
        "opus" => "Opus".into(),
        "subrip" => "SRT".into(),
        "mov_text" => "MOV text".into(),
        "ass" => "ASS".into(),
        other => other.to_uppercase(),
    }
}

/// Normalized native stream/format metadata as the inspector's rows.
pub fn parse_facts(v: &serde_json::Value) -> Facts {
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let first = |kind: &str| streams.iter().find(|s| s["codec_type"].as_str() == Some(kind));
    let num = |s: &serde_json::Value, k: &str| s[k].as_str().and_then(|x| x.parse::<f64>().ok()).or_else(|| s[k].as_f64());
    let rate = |s: &serde_json::Value| {
        let r = s["avg_frame_rate"].as_str().unwrap_or("0/1");
        let (n, d) = r.split_once('/').unwrap_or((r, "1"));
        match (n.parse::<f64>(), d.parse::<f64>()) { (Ok(n), Ok(d)) if d > 0.0 && n > 0.0 => Some(n / d), _ => None }
    };
    let mbps = |b: f64| if b >= 1e6 { format!("{:.1} Mb/s", b / 1e6) } else { format!("{:.0} kb/s", b / 1e3) };
    let mut f = Facts::default();
    if let Some(s) = first("video") {
        let codec = codec_name(s["codec_name"].as_str().unwrap_or("?"));
        let level = s["level"].as_i64().filter(|l| *l > 0).map(|l| if l >= 10 && l % 10 != 0 || l >= 10 { format!("{}.{}", l / 10, l % 10) } else { l.to_string() });
        let profile = s["profile"].as_str().map(|p| p.to_string());
        f.video_title = [Some(codec.clone()), profile, level].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let (w, h) = (num(s, "width").unwrap_or(0.0) as u32, num(s, "height").unwrap_or(0.0) as u32);
        let fps = rate(s);
        let pix = s["pix_fmt"].as_str().unwrap_or("");
        let depth = if pix.contains("12") { 12 } else if pix.contains("10") { 10 } else { 8 };
        let chroma = if pix.contains("444") { "4:4:4" } else if pix.contains("422") { "4:2:2" } else { "4:2:0" };
        f.video.push(("Size", format!("{w} × {h}")));
        if let Some(fps) = fps { f.video.push(("Rate", format!("{fps:.3} fps"))); }
        f.video.push(("Depth", format!("{depth}-bit · {chroma}")));
        let matrix = s["color_space"].as_str().filter(|c| *c != "unknown").map(|c| c.to_uppercase());
        let range = s["color_range"].as_str().map(|r| r.to_string());
        if matrix.is_some() || range.is_some() {
            f.video.push(("Colour", [matrix, range].into_iter().flatten().collect::<Vec<_>>().join(" · ")));
        }
        if let Some(b) = num(s, "bit_rate").or_else(|| num(&v["format"], "bit_rate")) {
            f.video.push(("Bitrate", mbps(b)));
        }
        f.chips.push(codec);
        if h > 0 { f.chips.push(format!("{h}p")); }
        if let Some(fps) = fps { f.chips.push(trim_rate(fps)); }
    }
    if let Some(s) = first("audio") {
        let codec = codec_name(s["codec_name"].as_str().unwrap_or("?"));
        f.audio_title = [Some(codec.clone()), s["profile"].as_str().map(|p| p.to_string())].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let ch = num(s, "channels").unwrap_or(0.0) as u32;
        let layout = s["channel_layout"].as_str().unwrap_or("");
        f.audio.push(("Channels", if layout.is_empty() { ch.to_string() } else { format!("{ch} · {layout}") }));
        let hz = num(s, "sample_rate").unwrap_or(0.0);
        let mut rate_row = format!("{} kHz", (hz / 100.0).round() / 10.0);
        if let Some(b) = num(s, "bit_rate") { rate_row = format!("{rate_row} · {}", mbps(b)); }
        f.audio.push(("Rate", rate_row));
        f.chips.push(format!("{codec} {ch}ch"));
    }
    if let Some(s) = first("subtitle") {
        f.subs_title = codec_name(s["codec_name"].as_str().unwrap_or("?"));
        f.chips.push(f.subs_title.clone());
    }
    f
}

/// 23.976 stays 23.976; 25.000 is just 25.
fn trim_rate(fps: f64) -> String {
    let s = format!("{fps:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The first subtitle stream as cues. A clip with none (or with bitmap
/// subtitles, which have no text to show) yields nothing.
fn read_cues(path: &Path) -> Vec<Cue> {
    crate::media_io::cues(path).unwrap_or_else(|e| { log::warn!("subtitle extraction: {e}"); Vec::new() })
}

#[cfg(test)]
fn parse_srt(text: &str) -> Vec<Cue> {
    fn stamp(s: &str) -> Option<f64> {
        let (hms, ms) = s.trim().split_once([',', '.'])?;
        let mut parts = hms.split(':').map(|p| p.parse::<f64>().ok());
        let (h, m, s) = (parts.next()??, parts.next()??, parts.next()??);
        Some(h * 3600.0 + m * 60.0 + s + ms.parse::<f64>().ok()? / 1000.0)
    }
    let mut cues = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some((a, b)) = line.split_once("-->") else { continue };
        let (Some(start), Some(end)) = (stamp(a), stamp(b.split_whitespace().next().unwrap_or(""))) else { continue };
        let body: Vec<&str> = lines.by_ref().take_while(|l| !l.trim().is_empty()).collect();
        let mut text = String::new();
        let mut tag = false;
        // SRT carries <i>/<font> markup; the lane shows plain text.
        for ch in body.join(" ").chars() {
            match ch {
                '<' => tag = true,
                '>' if tag => tag = false,
                c if !tag => text.push(c),
                _ => {}
            }
        }
        cues.push(Cue { start, end, text: text.trim().to_string() });
    }
    cues
}

/// Filmcraft's first audio stream on the presentation clock, mixed to mono at 4 kHz.
/// Bounded requests retain streaming memory use; cancellation is checked between packets/blocks.
fn read_wave(path: &Path, cancel: &Arc<AtomicBool>, send: &dyn Fn(Vec<u8>) -> bool) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    filmcraft_media::cancel::with_cancel(cancel, || {
        let source = match crate::fc::open(path) {
            Ok(s) => s,
            Err(e) => {
                log::debug!("waveform open: {e}");
                return;
            }
        };
        if source.info().audio_streams.is_empty() {
            return;
        }
        let total = (source.info().duration.seconds().max(0.) * WAVE_RATE as f64).ceil() as usize;
        let mut peaks = Vec::new();
        let (mut peak, mut count) = (0f32, 0usize);
        let bucket = WAVE_RATE / (WAVE_HZ as usize);
        for start in (0..total).step_by(WAVE_RATE) {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let audio = match source.audio(
                start as i64,
                (total - start).min(WAVE_RATE),
                WAVE_RATE as u32,
            ) {
                Ok(a) => a,
                Err(e) => {
                    log::debug!("waveform decode: {e}");
                    return;
                }
            };
            let Some(first) = audio.channels.first() else {
                return;
            };
            for i in 0..first.len() {
                let sample = audio
                    .channels
                    .iter()
                    .map(|c| c.get(i).copied().unwrap_or(0.))
                    .sum::<f32>()
                    / audio.channels.len() as f32;
                if sample.is_finite() {
                    peak = peak.max(sample.abs());
                }
                count += 1;
                if count == bucket {
                    peaks.push((peak * 256.).floor().clamp(0., 255.) as u8);
                    peak = 0.;
                    count = 0;
                }
            }
            if peaks.len() >= WAVE_HZ as usize * 10 && !send(std::mem::take(&mut peaks))
            {
                return;
            }
        }
        if !cancel.load(Ordering::Relaxed) && !peaks.is_empty() {
            send(peaks);
        }
    });
}

/// Source time `t` on the OUTPUT's clock: what is kept before it. A time
/// inside a cut reads as the join it disappears into. No ranges = no edit.
pub fn output_time(keeps: &[(f64, f64)], t: f64) -> f64 {
    if keeps.is_empty() { return t; }
    keeps.iter().map(|&(a, b)| (t.min(b) - a).max(0.0)).sum()
}

/// The source time that plays at output time `out` (the inverse of
/// `output_time`; a join belongs to the range that starts there).
pub fn source_time(keeps: &[(f64, f64)], out: f64) -> f64 {
    let mut left = out.max(0.0);
    for (i, &(a, b)) in keeps.iter().enumerate() {
        if left < b - a - EPS || i + 1 == keeps.len() { return a + left.min(b - a); }
        left -= b - a;
    }
    out
}

/// The length of the output: the kept ranges' sum, or `duration` unedited.
pub fn output_duration(keeps: &[(f64, f64)], duration: f64) -> f64 {
    if keeps.is_empty() { duration } else { keeps.iter().map(|k| k.1 - k.0).sum() }
}

/// The chapters an export carries, on the OUTPUT's clock: a chapter that
/// starts inside a kept range moves up by what was cut before it; one that
/// starts inside a cut is dropped. Each runs to the next start (the last to
/// the end of the output). `(start, end, title)`.
pub fn output_chapters(chapters: &[Chapter], keeps: &[(f64, f64)]) -> Vec<crate::media_io::ExportChapter> {
    let mut before = 0.0;
    let mut starts: Vec<(f64, &Chapter)> = Vec::new();
    for &(a, b) in keeps {
        for c in chapters.iter().filter(|c| c.start >= a - EPS && c.start < b - EPS) {
            starts.push((before + (c.start - a), c));
        }
        before += b - a;
    }
    // A cut can swallow a chapter's start while its body survives: that
    // body becomes the start of its kept remainder, titled as it was.
    let total = before;
    starts.iter().enumerate()
        .map(|(i, (s, c))| crate::media_io::ExportChapter {
            start: *s,
            end: starts.get(i + 1).map_or(total, |n| n.0),
            title: c.title.clone(),
            uid: c.uid,
        })
        .collect()
}

#[cfg(test)]
fn ffmetadata(chapters: &[crate::media_io::ExportChapter]) -> String {
    let mut text = String::from(";FFMETADATA1\n");
    for crate::media_io::ExportChapter { start: a, end: b, title, .. } in chapters {
        let title = title.replace('\\', "\\\\").replace('=', "\\=").replace(';', "\\;").replace('#', "\\#").replace('\n', " ");
        text.push_str(&format!("[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle={title}\n", (a * 1000.0).round() as i64, (b * 1000.0).round() as i64));
    }
    text
}

/// Native Filmcraft export. Keyframe mode copies coded packets; frame mode repairs
/// boundary GOPs in the source codec and copies audio. Publish only a completed temporary.
#[cfg(test)]
pub fn export(source: &Path, dest: &Path, keeps: &[(f64, f64)], snap: Snap, chapters: &[Chapter]) -> anyhow::Result<()> {
    crate::media_io::export(source, dest, keeps, snap == Snap::Keyframe, &output_chapters(chapters, keeps), None).map(drop)
}

#[cfg(test)]
mod tests {
    #[test]
    fn timeline_project_round_trips_and_rejects_changed_source() {
        let dir = std::env::temp_dir().join(format!("abner_save_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("source.mp4");
        let mut cut = Cut::new(&clip, 10.0, std::sync::Arc::new(|| {}));
        cut.edit.cuts = vec![(2.0, 3.0)];
        cut.edit.splits = vec![1.0, 5.0];
        cut.snap = Snap::Frame;
        cut.chapters = vec![Chapter { start: 4.0, title: "Scene".into(), uid: Some(7) }];
        cut.chapters_edited = true;
        let sidecar = cut.save_project().unwrap();
        let mut reopened = Cut::new(&clip, 10.0, std::sync::Arc::new(|| {}));
        reopened.load_project().unwrap();
        assert_eq!(reopened.edit, cut.edit);
        assert_eq!(reopened.snap, Snap::Frame);
        assert_eq!(reopened.chapters[0].title, "Scene");
        assert_eq!(reopened.chapters[0].uid, Some(7), "the source chapter's identity survives a save");
        assert!(reopened.chapters_edited);
        assert!(Cut::new(&clip, 12.0, std::sync::Arc::new(|| {})).load_project().is_err());
        std::fs::remove_file(sidecar).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn gop_selection_and_zoom_ceiling_do_not_expand_to_the_clip() {
        let mut c=Cut::new(Path::new("test.mp4"),0.1, std::sync::Arc::new(|| {}));
        c.set_keys(vec![0.0,0.04,0.08]);
        assert_eq!(c.gop_at(0.04),Some((0.04,0.08)));
        assert_eq!(c.gop_at(0.099),Some((0.08,0.1)));
        assert_eq!(c.gop_at(0.1),None);
        c.frame_zoom_limit=4800.0;
        c.set_zoom_fraction(1.0,0.0,100.0);
        assert_eq!(c.pps,4800.0,"maximum detail also initializes an unfitted view");
        c.fit_view(1000.0);
        c.zoom(100.0,100.0,1000.0);
        assert_eq!(c.pps,4800.0,"even a shorter-than-view clip stops at thumbnail size");
    }

    #[test]
    fn decoded_frame_types_preserve_key_flags_and_presentation_order() {
        let dir = std::env::temp_dir().join("abner_frame_types_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bframes.mp4");
        assert!(Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i",
            "testsrc2=size=160x90:rate=1:duration=8", "-c:v", "libx264", "-g", "4", "-bf", "2",
            "-sc_threshold", "0"]).arg(&path).status().unwrap().success());
        let (tx, rx) = channel();
        read_frames(&path, &AtomicBool::new(false), &|b| tx.send(b).is_ok());
        drop(tx);
        let frames: Vec<_> = rx.into_iter().flatten().collect();
        assert_eq!(frames.len(), 8);
        assert!(frames.windows(2).all(|p| p[0].pts < p[1].pts));
        for kind in ['I', 'P', 'B'] { assert!(frames.iter().any(|f| f.kind == kind)); }
        assert!(frames[0].key);
        assert!(!parse_frame("key_frame=0|best_effort_timestamp_time=1.5|pict_type=I").unwrap().key);
        assert!(parse_frame("best_effort_timestamp_time=N/A|pict_type=B").is_none());
        let cancel = AtomicBool::new(true);
        let (tx, _rx) = channel();
        read_frames(&path, &cancel, &|b| tx.send(b).is_ok());
    }

    use super::*;

    /// 60 s with a keyframe every 2 s, and one 6 s GOP at 40–46.
    fn model() -> Cut {
        let mut cut = Cut::new(Path::new("/tmp/clip.mp4"), 60.0, std::sync::Arc::new(|| {}));
        cut.set_keys((0..30).map(|i| i as f64 * 2.0).filter(|k| !(*k > 40.0 && *k < 46.0)).collect());
        cut
    }

    #[test]
    fn pending_gops_follow_actual_edits_not_the_snap_toggle() {
        let mut cut = model();
        cut.gops = (0..30).map(|i| Gop { start: i as f64*2.0, end: (i+1) as f64*2.0, packets: 60, bytes: 100 }).collect();
        cut.snap = Snap::Frame;
        assert!(cut.split(1.0)); assert!(cut.split(1.5)); assert!(cut.split(3.0));
        assert_eq!(cut.pending_gops().len(), 2, "two splits in one GOP are one job");
        cut.snap = Snap::Keyframe;
        assert_eq!(cut.pending_gops().len(), 2);
        cut.undo(); assert_eq!(cut.pending_gops().len(), 1);
        cut.undo(); cut.undo(); assert!(cut.pending_gops().is_empty());
        cut.snap = Snap::Frame;
        cut.frames = vec![0.0, 0.03, 0.08, 0.12];
        assert_eq!(cut.next_frame(0.04), 0.08, "actual variable-rate frame boundary");
        assert_eq!(cut.next_frame(0.08), 0.08);
    }

    #[test]
    fn split_encoding_requires_complete_ip_only_gop() {
        let mut cut = Cut::new(Path::new("source.mp4"), 2.0, std::sync::Arc::new(|| {}));
        cut.keys = vec![0.0, 1.0];
        cut.gops = vec![Gop { start: 0.0, end: 1.0, packets: 4, bytes: 100 }];
        cut.frames = vec![0.0, 0.25, 0.5, 0.75];
        cut.snap = Snap::Frame;
        assert!(cut.split(0.5)); assert!(cut.split(0.75));
        assert_eq!(cut.pending_gops()[0].encode_start, 0.0);
        cut.frame_info = cut.frames.iter().map(|t| FrameInfo { pts: *t, kind: if *t == 0.0 { 'I' } else { 'P' }, key: *t == 0.0 }).collect();
        let planned = cut.pending_gops();
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].encode_start, 0.5);
        assert_eq!(planned[0].boundaries, vec![0.5, 0.75]);
        cut.frame_info[3].kind = 'B';
        assert_eq!(cut.pending_gops()[0].encode_start, 0.0, "B after the split requires the whole GOP");
        cut.frame_info.pop();
        assert_eq!(cut.pending_gops()[0].encode_start, 0.0, "partial metadata must not authorize copying");
        cut.frame_info.push(FrameInfo { pts: 0.75, kind: '?', key: false });
        assert_eq!(cut.pending_gops()[0].encode_start, 0.0);
    }

    #[test]
    fn in_snaps_back_out_snaps_forward_and_the_warning_names_the_cost() {
        let mut cut = model();
        cut.set_in(11.3);
        cut.set_out(41.5);
        assert_eq!(cut.selection(), Some((10.0, 46.0)));
        let warning = cut.warning().expect("out is deep inside the long GOP");
        assert!(warning.contains("6.0 s GOP") && warning.contains("4.50 s"), "{warning}");
        // On a keyframe already: nothing moves, nothing to warn about.
        cut.set_in(10.0);
        cut.set_out(20.0);
        assert_eq!(cut.selection(), Some((10.0, 20.0)));
        assert!(cut.warning().is_none());
        // Frame snap leaves the request alone.
        cut.snap = Snap::Frame;
        cut.set_in(11.3);
        cut.set_out(19.1);
        assert_eq!(cut.selection(), Some((11.3, 19.1)));
    }

    #[test]
    fn cuts_merge_segments_alternate_and_undo_walks_back() {
        let mut cut = model();
        assert!(!cut.cut_selection(), "no selection, nothing to cut");
        cut.set_in(10.0);
        cut.set_out(14.0);
        assert!(cut.cut_selection());
        assert!(cut.in_req.is_none() && cut.out_req.is_none());
        cut.set_in(30.0);
        cut.set_out(32.0);
        cut.cut_selection();
        let names: Vec<(bool, usize)> = cut.segments().iter().map(|s| (s.cut, s.number)).collect();
        assert_eq!(names, [(false, 1), (true, 1), (false, 2), (true, 2), (false, 3)]);
        assert_eq!(cut.keeps(), [(0.0, 10.0), (14.0, 30.0), (32.0, 60.0)]);
        assert!((cut.kept() - 54.0).abs() < 1e-9);
        assert_eq!(cut.skip(12.0), Some(14.0));
        assert_eq!(cut.skip(14.0), None);
        // A range bridging both swallows them into one.
        cut.set_in(12.0);
        cut.set_out(31.0);
        cut.cut_selection();
        assert_eq!(cut.cuts(), [(10.0, 32.0)]);
        // The exact range again restores it.
        cut.set_in(10.0);
        cut.set_out(32.0);
        assert!(cut.selection_is_cut());
        cut.cut_selection();
        assert!(cut.cuts().is_empty());
        assert!(cut.undo());
        assert_eq!(cut.cuts(), [(10.0, 32.0)]);
        assert!(cut.undo() && cut.undo() && cut.undo());
        assert!(cut.cuts().is_empty() && !cut.undo());
    }

    #[test]
    fn dragged_edges_resize_cuts_trim_the_ends_and_never_cross() {
        let mut cut = model();
        cut.set_in(10.0);
        cut.set_out(20.0);
        cut.cut_selection();
        // The kept piece after the cut, pulled later: the cut grows, snapped.
        cut.begin_trim();
        assert_eq!(cut.move_edge(20.0, 24.9), 24.0);
        assert_eq!(cut.cuts(), [(10.0, 24.0)]);
        // The piece before it, pulled earlier — and it cannot pass the start.
        assert_eq!(cut.move_edge(10.0, -3.0), 0.0);
        assert_eq!(cut.cuts(), [(0.0, 24.0)]);
        assert!(cut.undo());
        assert_eq!(cut.cuts(), [(10.0, 20.0)], "one undo step for the whole drag");
        // An edge pushed across its cut closes the cut.
        cut.begin_trim();
        assert_eq!(cut.move_edge(10.0, 30.0), 20.0);
        assert!(cut.cuts().is_empty());
        cut.undo();
        // The clip's own end trims a new cut in; dragging back removes it.
        cut.begin_trim();
        let at = cut.move_edge(60.0, 52.7);
        assert_eq!(cut.cuts(), [(10.0, 20.0), (52.0, 60.0)]);
        assert_eq!(cut.move_edge(at, 60.0), 60.0);
        assert_eq!(cut.cuts(), [(10.0, 20.0)]);
        // The start edge cannot cross the cut that is already there.
        assert_eq!(cut.move_edge(0.0, 15.0), 10.0);
        assert_eq!(cut.cuts(), [(0.0, 20.0)]);
    }

    #[test]
    fn splits_add_boundaries_only_in_kept_material() {
        let mut cut = model();
        assert!(cut.split(21.0), "snaps to the keyframe at 20");
        assert_eq!(cut.splits(), [20.0]);
        assert!(!cut.split(20.5), "same boundary");
        cut.set_in(30.0);
        cut.set_out(34.0);
        cut.cut_selection();
        assert!(!cut.split(32.0), "inside a cut");
        assert_eq!(cut.segments().len(), 4);
        assert_eq!(cut.keeps(), [(0.0, 30.0), (34.0, 60.0)], "a split does not break the export's ranges");
    }

    #[test]
    fn b_and_e_trim_the_clip_under_the_playhead_and_the_clip_keys_find_its_ends() {
        let mut cut = model();
        assert!(cut.split(20.0) && cut.split(40.0));
        // B at 25.2 in the clip 20–40: the nearest keyframe is 26.
        assert_eq!(cut.trim_clip(25.2, true), Some((20.0, 26.0)), "snaps like a split, removes the head");
        assert_eq!(cut.keeps(), [(0.0, 20.0), (26.0, 60.0)]);
        assert_eq!(cut.trim_clip(33.1, false), Some((34.0, 40.0)), "E removes the tail");
        assert_eq!(cut.keeps(), [(0.0, 20.0), (26.0, 34.0), (40.0, 60.0)]);
        assert_eq!(cut.trim_clip(26.0, true), None, "the clip already starts here");
        assert_eq!(cut.trim_clip(40.0, false), None, "E on a clip's first frame does not remove the clip");
        assert_eq!(cut.trim_clip(22.0, true), None, "inside a cut");
        assert_eq!(cut.trim_clip(26.4, true), None, "the nearest keyframe is the clip's own start");
        cut.snap = Snap::Frame;
        cut.frames = (0..1500).map(|i| i as f64 / 25.0).collect();
        assert_eq!(cut.trim_clip(26.4, true), Some((26.0, 26.4)), "frame snap trims where asked");
        assert!(cut.undo() && cut.undo() && cut.undo());
        assert_eq!(cut.keeps(), [(0.0, 60.0)], "each trim is one undo step");

        assert_eq!(cut.clip_start(30.0), 20.0);
        assert_eq!(cut.clip_end(30.0, 0.04), 39.96, "the clip's last frame");
        assert_eq!(cut.clip_start(20.0), 20.0, "a boundary belongs to the clip it starts");
        assert_eq!(cut.next_clip(30.0), Some(40.0));
        assert_eq!(cut.next_clip(45.0), None, "no clip after the last");
        cut.frames.clear();
        assert_eq!(cut.clip_end(30.0, 0.04), 39.96, "without a frame list, one period before the end");
        cut.set_in(40.0);
        cut.set_out(50.0);
        cut.snap = Snap::Keyframe;
        cut.cut_selection();
        assert_eq!(cut.next_clip(30.0), Some(50.0), "removed pieces are stepped over");
    }

    #[test]
    fn dragging_one_split_leaves_the_others_alone() {
        let mut cut = model();
        assert!(cut.split(10.0) && cut.split(20.0) && cut.split(30.0));
        cut.begin_trim();
        assert_eq!(cut.move_edge(20.0, 23.0), 22.0, "snaps to the nearest keyframe");
        assert_eq!(cut.splits(), [10.0, 22.0, 30.0], "the other splits survive the drag");
        assert_eq!(cut.move_edge(22.0, 31.0), 30.0, "clamped to its neighbour");
        assert_eq!(cut.splits(), [10.0, 30.0], "only the dragged split merges into its neighbour");
    }

    #[test]
    fn join_merges_adjacent_pieces_and_refuses_gaps() {
        let mut cut = model();
        assert!(cut.split(20.0) && cut.split(40.0) && cut.split(50.0));
        let keeps = |cut: &Cut| cut.segments().into_iter().filter(|s| !s.cut).map(|s| (s.start, s.end)).collect::<Vec<_>>();
        assert_eq!(keeps(&cut), [(0.0, 20.0), (20.0, 40.0), (40.0, 50.0), (50.0, 60.0)]);
        assert!(cut.joinable(&[(0.0, 20.0)]).is_none(), "one piece is nothing to join");
        assert!(cut.joinable(&[(0.0, 20.0), (40.0, 50.0)]).is_none(), "an unpicked clip lies between");
        assert!(cut.joinable(&[(0.0, 20.0), (21.0, 40.0)]).is_none(), "not a clip as it stands");
        assert_eq!(cut.joinable(&[(40.0, 50.0), (0.0, 20.0), (20.0, 40.0)]), Some(vec![20.0, 40.0]), "order does not matter");
        assert_eq!(cut.join(&[(20.0, 40.0), (40.0, 50.0)]), Some((20.0, 50.0)));
        assert_eq!(cut.splits(), [20.0, 50.0]);
        assert_eq!(keeps(&cut), [(0.0, 20.0), (20.0, 50.0), (50.0, 60.0)]);
        assert!(cut.undo());
        assert_eq!(cut.splits(), [20.0, 40.0, 50.0], "one undo step");
        cut.set_in(40.0);
        cut.set_out(50.0);
        cut.cut_selection();
        assert_eq!(keeps(&cut), [(0.0, 20.0), (20.0, 40.0), (50.0, 60.0)]);
        assert!(cut.joinable(&[(20.0, 40.0), (50.0, 60.0)]).is_none(), "a cut between them is a gap, not a seam");
        assert!(cut.join(&[(20.0, 40.0), (50.0, 60.0)]).is_none());
        assert_eq!(cut.keeps(), [(0.0, 40.0), (50.0, 60.0)], "a refused join changes nothing");
    }

    #[test]
    fn the_view_fits_zooms_about_the_anchor_and_pages_to_the_playhead() {
        let mut cut = model();
        cut.fit_view(600.0);
        assert_eq!(cut.pps, 18.0);
        cut.pan(-5.0, 600.0);
        assert_eq!(cut.t0, 0.0);
        cut.pan(10.0, 600.0);
        let under = cut.t0 + 300.0 / cut.pps;
        cut.zoom(2.0, 300.0, 600.0);
        assert!((cut.t0 + 300.0 / cut.pps - under).abs() < 1e-6);
        cut.zoom(0.001, 300.0, 600.0);
        assert!((cut.pps - 10.0).abs() < 1e-9, "never wider than the whole clip");
        cut.zoom(4.0, 0.0, 600.0);
        cut.reveal(50.0, 600.0);
        assert!(cut.t0 <= 50.0 && 50.0 <= cut.t0 + cut.span(600.0));
    }

    #[test]
    fn srt_cues_parse_and_shed_their_markup() {
        let cues = parse_srt("1\n00:00:01,500 --> 00:00:04,000\n<i>So the first</i>\nthing\n\n2\n00:01:00,000 --> 00:01:02,250\nrebuild\n");
        assert_eq!(cues.len(), 2);
        assert_eq!((cues[0].start, cues[0].end), (1.5, 4.0));
        assert_eq!(cues[0].text, "So the first thing");
        assert_eq!((cues[1].start, cues[1].end), (60.0, 62.25));
    }

    fn probe_duration(path: &Path) -> f64 {
        let out = Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
            .arg(path)
            .output()
            .expect("ffprobe");
        String::from_utf8_lossy(&out.stdout).trim().parse().expect("duration")
    }

    /// The real pipeline on a generated clip: the scan finds the keyframes
    /// the encoder was told to place, the stream copy removes exactly the
    /// snapped range, and what it wrote still starts on a keyframe.
    #[test]
    fn scan_finds_keyframes_and_the_export_drops_the_cut_range() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("skipping: ffmpeg not on PATH");
            return;
        }
        let dir = std::env::temp_dir().join("abner_cut_test");
        let _ = std::fs::create_dir_all(&dir);
        let clip = dir.join("gop.mp4");
        if !clip.exists() {
            let ok = Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=duration=6:size=320x180:rate=30"])
                .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=6"])
                .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"])
                .args(["-g", "30", "-keyint_min", "30", "-sc_threshold", "0", "-bf", "0", "-c:a", "aac"])
                .arg(&clip)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(ok, "failed to generate test clip");
        }
        let found = scan(&clip).expect("scan");
        assert_eq!(found.keys.len(), 6, "{:?}", found.keys);
        assert_eq!(found.gops.len(), 6);
        for gop in &found.gops {
            assert_eq!(gop.packets, 30);
            assert!(gop.bytes > 0);
            assert!((gop.end - gop.start - 1.0).abs() < 1e-5);
        }
        let mut cut = Cut::new(&clip, 6.0, std::sync::Arc::new(|| {}));
        cut.set_keys(found.keys);
        let (tx, rx) = channel();
        read_wave(&clip, &Arc::new(AtomicBool::new(false)), &|b| tx.send(b).is_ok());
        drop(tx);
        let wave: Vec<u8> = rx.iter().flatten().collect();
        assert!((wave.len() as f64 - 6.0 * WAVE_HZ).abs() <= 4.0, "{} peaks", wave.len());
        assert!(wave.iter().any(|p| *p > 8), "a sine is not silence");
        cut.set_in(2.4);
        cut.set_out(3.6);
        assert_eq!(cut.selection(), Some((2.0, 4.0)));
        cut.cut_selection();
        for (snap, name) in [(Snap::Keyframe, "copy.mp4"), (Snap::Frame, "encode.mp4")] {
            let dest = dir.join(name);
            let _ = std::fs::remove_file(&dest);
            export(&clip, &dest, &cut.keeps(), snap, &cut.chapters).expect("export");
            let d = probe_duration(&dest);
            assert!((d - 4.0).abs() < 0.15, "{name}: {d} s, wanted 4");
            let leftovers = std::fs::read_dir(&dir).unwrap().filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().contains(".tmp")).count();
            assert_eq!(leftovers, 0, "temporaries are cleaned up");
        }
    }

    #[test]
    fn stream_facts_read_from_ffprobe_json() {
        let v: serde_json::Value = serde_json::from_str(r#"{
          "streams": [
            {"codec_type":"video","codec_name":"h264","profile":"High","level":51,"width":3840,"height":2160,
             "avg_frame_rate":"24000/1001","pix_fmt":"yuv420p","color_space":"bt709","color_range":"tv","bit_rate":"48200000"},
            {"codec_type":"audio","codec_name":"aac","profile":"LC","channels":2,"channel_layout":"stereo","sample_rate":"48000","bit_rate":"320000"},
            {"codec_type":"subtitle","codec_name":"subrip"}
          ], "format": {"bit_rate":"50000000"}}"#).unwrap();
        let f = parse_facts(&v);
        assert_eq!(f.video_title, "H.264 · High · 5.1");
        assert_eq!(f.video[0], ("Size", "3840 × 2160".to_string()));
        assert_eq!(f.video[1], ("Rate", "23.976 fps".to_string()));
        assert_eq!(f.video[2], ("Depth", "8-bit · 4:2:0".to_string()));
        assert_eq!(f.video[3], ("Colour", "BT709 · tv".to_string()));
        assert_eq!(f.video[4], ("Bitrate", "48.2 Mb/s".to_string()));
        assert_eq!(f.audio_title, "AAC LC");
        assert_eq!(f.audio[1], ("Rate", "48 kHz · 320 kb/s".to_string()));
        assert_eq!(f.subs_title, "SRT");
        assert_eq!(f.chips, vec!["H.264", "2160p", "23.976", "AAC 2ch", "SRT"]);
        // A file with no audio or subtitles leaves those blank.
        let v: serde_json::Value = serde_json::from_str(r#"{"streams":[{"codec_type":"video","codec_name":"hevc","width":1920,"height":1080,"avg_frame_rate":"25/1","pix_fmt":"yuv420p10le"}]}"#).unwrap();
        let f = parse_facts(&v);
        assert_eq!(f.chips, vec!["H.265", "1080p", "25"]);
        assert!(f.audio_title.is_empty() && f.subs_title.is_empty());
        assert_eq!(f.video[2].1, "10-bit · 4:2:0");
    }

    #[test]
    fn gop_packets_follow_decode_order_and_include_the_final_group() {
        let gops = parse_gops("pts_time=0|duration_time=0.04|size=100|flags=K_\npts_time=0.08|duration_time=0.04|size=20|flags=__\npts_time=0.04|duration_time=0.04|size=30|flags=__\npts_time=N/A|size=99|flags=__\npts_time=0.12|duration_time=0.04|size=200|flags=K_\n");
        assert_eq!(gops.len(), 2);
        assert_eq!((gops[0].packets, gops[0].bytes), (3, 150));
        assert_eq!((gops[0].start, gops[0].end), (0.0, 0.12));
        assert_eq!((gops[1].packets, gops[1].bytes), (1, 200));
        assert_eq!((gops[1].start, gops[1].end), (0.12, 0.16));
        assert!(parse_gops("pts_time=0|flags=__").is_empty());
    }

    #[test]
    fn gop_stats_name_the_median_and_the_longest() {
        let mut c = Cut::new(Path::new("x.mp4"), 30.0, std::sync::Arc::new(|| {}));
        assert!(c.gop_stats().is_none());
        c.set_keys(vec![0.0, 2.0, 4.0, 10.0, 12.0]);
        assert_eq!(c.gop_stats(), Some((5, 2.0, 6.0)));
    }

    #[test]
    fn added_chapters_sort_refuse_near_duplicates_and_move_with_the_cuts() {
        let mut c = Cut::new(Path::new("x.mp4"), 60.0, std::sync::Arc::new(|| {}));
        assert_eq!(c.add_chapter(30.0), Some(1));
        assert_eq!(c.add_chapter(10.0), Some(1), "inserted in time order");
        assert_eq!(c.add_chapter(10.3), None, "within half a second of one that exists");
        assert!(c.chapters_edited);
        assert_eq!(c.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Chapter 1", "Chapter 2"],
            "default titles follow time order, matching the numbered flags");
        // A title of the file's own is kept; defaults around it renumber.
        c.chapters[1].title = "Intro".into();
        assert_eq!(c.add_chapter(5.0), Some(1));
        assert_eq!(c.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Chapter 1", "Chapter 2", "Intro"]);
        c.chapters.remove(0);
        // Cut 20–40: the chapter at 30 is inside it and goes; 10 stays put.
        let keeps = [(0.0, 20.0), (40.0, 60.0)];
        c.add_chapter(50.0);
        let out = output_chapters(&c.chapters, &keeps);
        assert_eq!(out.iter().map(|o| (o.start, o.end)).collect::<Vec<_>>(), [(10.0, 30.0), (30.0, 40.0)]);
        // 50 s in the source is 30 s out (20 s were cut before it).
        let meta = ffmetadata(&out);
        assert!(meta.starts_with(";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=10000\nEND=30000\ntitle=Chapter 1"));
    }

    #[test]
    fn restoring_a_cut_keeps_its_ends_as_splits_and_undoes_in_one_step() {
        let mut c = Cut::new(Path::new("x.mp4"), 60.0, std::sync::Arc::new(|| {}));
        c.edit.cuts = vec![(10.0, 20.0), (40.0, 50.0)];
        let before = c.edit.clone();
        assert_eq!(c.restore_cut(0), Some((10.0, 20.0)));
        assert_eq!(c.edit.cuts, [(40.0, 50.0)]);
        assert_eq!(c.edit.splits, [10.0, 20.0], "the restored range stays its own clip");
        assert!(c.restore_cut(5).is_none());
        assert!(c.undo());
        assert_eq!(c.edit.cuts, before.cuts);
        assert_eq!(c.edit.splits, before.splits);
    }
}
#[cfg(test)]
mod native_wave_tests {
    use super::*;
    #[test]
    fn pcm_stereo_mixing_peak_bins_and_pre_cancel_need_no_media_tools(){
        use filmcraft_isobmff::{Brand,Mp4Writer,PcmConfig,SampleEntry,TrackConfig,WriteSample,WriterOptions};
        let path=std::env::temp_dir().join(format!("abner-native-wave-{}.mov",std::process::id()));
        let file=std::fs::File::create(&path).unwrap();let mut mux=Mp4Writer::new(file,WriterOptions::new(Brand::Mov)).unwrap();
        let a=mux.add_track(TrackConfig::new(SampleEntry::pcm(PcmConfig{bits:16,float:false,big_endian:false,signed:true,channels:2,sample_rate:4000.}),4000)).unwrap();
        let mut data=Vec::new();for (left,right,count) in [(8192i16,8192i16,200),(16384,16384,200),(32767,-32767,200),(1000,1000,100)]{for _ in 0..count{data.extend_from_slice(&left.to_le_bytes());data.extend_from_slice(&right.to_le_bytes());}}
        mux.write_sample(a,WriteSample{data:&data,duration:700,composition_offset:0,is_sync:true}).unwrap();mux.finish().unwrap();
        let(tx,rx)=channel();read_wave(&path,&Arc::new(AtomicBool::new(false)),&|b|tx.send(b).is_ok());drop(tx);let peaks:Vec<_>=rx.iter().flatten().collect();assert_eq!(peaks,vec![64,128,0]);
        let(tx,rx)=channel();read_wave(Path::new("missing"),&Arc::new(AtomicBool::new(true)),&|b|tx.send(b).is_ok());drop(tx);assert!(rx.iter().next().is_none());std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)] mod spatial_tests {
    use super::*;
    /// A chapter and a subtitle cue stay on the frame they were set on: the
    /// lanes place them with `pos`, and that is the time an export gives them.
    #[test]
    fn chapters_and_cues_move_with_their_frames() {
        let mut cut = Cut::new(Path::new("test.mp4"), 12., std::sync::Arc::new(|| {}));
        cut.snap = Snap::Frame;
        cut.chapters = [0.5, 2.5, 4., 6.5, 11.].iter().enumerate()
            .map(|(i, t)| Chapter { start: *t, title: format!("Chapter {}", i + 1), uid: None }).collect();
        for (a, b) in [(0., 2.), (5., 7.), (10., 12.)] {
            cut.set_in(a);
            cut.set_out(b);
            assert!(cut.cut_selection());
        }
        let keeps = cut.keeps();
        assert_eq!(keeps, [(2., 5.), (7., 10.)]);
        let kept: Vec<&Chapter> = cut.chapters.iter().filter(|c| cut.skip(c.start).is_none()).collect();
        let out = output_chapters(&cut.chapters, &keeps);
        assert_eq!(kept.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Chapter 2", "Chapter 3"]);
        assert_eq!(out.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Chapter 2", "Chapter 3"]);
        for (c, o) in kept.iter().zip(&out) {
            assert!((cut.pos(c.start) - o.start).abs() < 1e-9, "{} is drawn where it is exported", c.title);
        }
        assert_eq!((cut.pos(2.5), cut.pos(4.)), (0.5, 2.));
        // A cue the cut crosses keeps the part on kept frames; each end is
        // where an export puts it (`before + from - a` over the kept ranges).
        let exported = |t: f64| {
            let mut before = 0.;
            for &(a, b) in &keeps {
                if t <= b { return before + (t.max(a) - a); }
                before += b - a;
            }
            before
        };
        for (start, end) in [(2.2, 3.), (4.5, 5.5), (6., 8.), (9.5, 11.), (5.2, 6.8)] {
            assert!((cut.pos(start) - exported(start)).abs() < 1e-9 && (cut.pos(end) - exported(end)).abs() < 1e-9);
        }
        assert_eq!(cut.pos(6.8) - cut.pos(5.2), 0., "a cue wholly inside a cut takes no room");
    }

    /// The lanes close up over removed material: a clip trimmed at its
    /// start sits where the trim began, and every clip after a trimmed end
    /// sits against it.
    #[test]
    fn the_timeline_closes_up_over_cuts() {
        let mut cut = Cut::new(Path::new("test.mp4"), 10., std::sync::Arc::new(|| {}));
        cut.snap = Snap::Frame;
        cut.split(4.);
        cut.split(7.);
        // The middle clip loses its first second, the first clip its last.
        assert_eq!(cut.trim_clip(5., true), Some((4., 5.)));
        assert_eq!(cut.trim_clip(3., false), Some((3., 4.)));
        assert_eq!(cut.cuts(), [(3., 5.)]);
        assert_eq!(cut.extent(), 8.);
        // The middle clip starts where the first now ends; the last follows it.
        assert_eq!((cut.pos(3.), cut.pos(5.), cut.pos(7.), cut.pos(10.)), (3., 3., 5., 8.));
        assert_eq!(cut.pos(4.2), 3., "removed material is the seam");
        assert_eq!((cut.source(2.), cut.source(3.), cut.source(4.), cut.source(8.)), (2., 5., 6., 10.));
        // Trimmed at the very start and the very end: nothing before, nothing after.
        cut.trim_clip(1., true);
        cut.trim_clip(9., false);
        assert_eq!((cut.pos(1.), cut.extent()), (0., 6.));
        assert_eq!((cut.source(0.), cut.source(6.), cut.source(60.)), (1., 9., 9.));
        // The view cannot scroll past what is kept.
        cut.pps = 100.;
        cut.t0 = 9.;
        cut.fit_view(200.);
        assert_eq!(cut.t0, 4.);
    }

    /// An edge drag leaves what it removes as open space until the release,
    /// then the gap closes over SETTLE_S; material already gone at the grab
    /// stays closed throughout, and regained material opens at once.
    #[test]
    fn an_edge_drag_holds_its_gap_open_until_the_release() {
        let mut cut = Cut::new(Path::new("test.mp4"), 10., std::sync::Arc::new(|| {}));
        cut.snap = Snap::Frame;
        cut.split(4.);
        cut.split(7.);
        assert_eq!(cut.trim_clip(3., false), Some((3., 4.)));
        // Grab the middle clip's start (4) and trim it to 5.
        cut.begin_trim();
        cut.hold_layout();
        assert_eq!(cut.move_edge(4., 5.), 5.);
        assert_eq!(cut.cuts(), [(3., 5.)]);
        // The old cut (3..4) is still closed; the drag's second (4..5) is open.
        assert_eq!((cut.pos(4.), cut.pos(5.), cut.pos(10.)), (3., 4., 9.));
        assert_eq!((cut.source(3.5), cut.source(4.)), (4.5, 5.));
        assert!(!cut.settling(), "nothing moves while the edge is held");
        // Released: half-way it is half closed (smoothstep), then gone.
        cut.settle_layout();
        assert!(cut.advance_settle(SETTLE_S / 2.));
        assert!((cut.pos(5.) - 3.5).abs() < 1e-9);
        assert!((cut.source(cut.pos(4.5)) - 4.5).abs() < 1e-9, "a partly open range inverts");
        assert!(!cut.advance_settle(SETTLE_S));
        assert_eq!((cut.pos(5.), cut.pos(10.)), (3., 8.));
        // Dragging back out regains material: it opens at once.
        cut.begin_trim();
        cut.hold_layout();
        assert_eq!(cut.move_edge(5., 4.5), 4.5);
        assert_eq!((cut.pos(4.5), cut.pos(5.)), (3., 3.5));
        // Another edit mid-settle ends the tween: the axis is the edit's.
        cut.settle_layout();
        assert!(cut.advance_settle(0.01));
        cut.split(8.);
        cut.trim_clip(9., true);
        assert!(!cut.advance_settle(0.01));
        assert_eq!(cut.pos(4.5), 3.);
    }

    #[test]
    fn pipeline_ranges_follow_split_trim_clear_and_undo() {
        let mut cut = Cut::new(Path::new("test.mp4"), 10., std::sync::Arc::new(|| {}));
        let stages = vec![("test.stage".into(), serde_json::json!({"mix": 0.75}))];
        cut.split(4.);
        cut.set_pipeline(crate::spatial::ClipPipeline { start: 4., end: 10., stages: stages.clone(), presets: Default::default() });
        cut.split(6.);
        cut.set_pipeline(crate::spatial::ClipPipeline { start: 6., end: 10., stages: Vec::new(), presets: Default::default() });
        assert_eq!(cut.pipeline_at(5.), stages);
        assert!(cut.pipeline_at(7.).is_empty());
        assert!(cut.joinable(&[(4., 6.), (6., 10.)]).is_none());
        cut.begin_trim();
        cut.move_edge(6., 7.);
        assert_eq!(cut.pipeline_at(6.5), stages);
        assert_eq!(serde_json::from_str::<Edit>(&serde_json::to_string(&cut.edit).unwrap()).unwrap(), cut.edit);
        assert!(cut.undo() && cut.pipeline_at(6.5).is_empty());
        assert!(cut.undo());
        assert_eq!(cut.pipeline_at(9.), stages);
    }

    #[test] fn crops_inherit_split_trim_undo_and_round_trip() {
        let mut cut=Cut::new(Path::new("test.mp4"),10., std::sync::Arc::new(|| {}));
        let full=crate::mask::Crop{x:0.,y:0.,w:320.,h:180.};
        let crop=crate::mask::Crop{x:40.,y:20.,w:120.,h:100.};
        cut.inherit_crop(Some(full));cut.split(5.);cut.set_crop(5.,10.,crop);
        assert_eq!(cut.crop_at(2.),Some(full));assert_eq!(cut.crop_at(7.),Some(crop));
        assert!(cut.joinable(&[(0.,5.),(5.,10.)]).is_none());
        let saved=serde_json::to_string(&cut.edit).unwrap();
        let edit:Edit=serde_json::from_str(&saved).unwrap();assert_eq!(edit,cut.edit);
        cut.begin_trim();cut.move_edge(5.,6.);
        assert_eq!(cut.crop_at(5.5),Some(full));assert_eq!(cut.crop_at(6.5),Some(crop));
        assert!(cut.undo());assert_eq!(cut.crop_at(5.5),Some(crop));
        assert!(cut.undo());assert_eq!(cut.crop_at(7.),Some(full));
        let legacy:Edit=serde_json::from_str(r#"{"cuts":[],"splits":[]}"#).unwrap();assert!(legacy.crops.is_empty());
    }
}
