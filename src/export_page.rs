//! Minimal export workspace. Workers publish a bounded latest-frame mailbox; no GUI waits for rendering.
use crate::app::PageViewport;
use crate::encode_recovery::{Recipe, Record, Export, Operation};
use crate::canvas::{BarAction, BarPosition, CanvasVideo, Canvas, ButtonBar, TimelineAttachment};
use crate::{
    app::{Key, hex_color},
    player::Rgba,
    probe::VideoInfo,
    render::{Align, Item, RectItem, RectPx, Upload, VideoMode},
};
use crate::text_edit::{Cursor, Edit};
use crate::render_log::{Kind as LogKind, RenderLog};
use abner_processor_api::{Cancellation, Registry};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, mpsc},
    time::Instant,
};

#[derive(Clone)]
pub(crate) struct Rendered {
    /// RGBA8 at `dims`, or empty for a frame the worker counted but did not
    /// convert (the page had not taken the previous picture yet).
    pub pixels: Rgba,
    pub dims: [u32; 2],
    pub source_pts: f64,
    pub output_time: f64,
    pub count: u64,
    pub frame_duration: f64,
}
impl Rendered {
    pub fn has_picture(&self) -> bool {
        !self.pixels.is_empty()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Container {
    Mp4,
    Mov,
    Mkv,
    Webp,
}

impl Container {
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::Mkv => "mkv",
            Self::Webp => "webp",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Action {
    Selector(Selector),
    Preset(bool),
    Lossless,
    Container(Container),
    Export,
    EditFilename,
    OpenExport(usize),
    /// Drop every job that is not running or waiting from the queue.
    ClearQueue,
    ToggleQueue,
    RevealDirectory,
    Pause,
    Resume,
    OpenAsSource,
    Follow,
    Play,
    Step(bool),
    Keyframe(bool),
    ChooseDirectory,
    Seek(f64),
    /// Stop the shown export: a waiting one leaves the queue, a running one
    /// stops at its next frame and keeps the partial file it wrote.
    Cancel,
    Reveal,
    CloseLog,
    /// The Render Log's Copy: the whole log onto the pasteboard.
    CopyLog,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Selector { Codec, Container }

impl Selector {
    fn choices(self) -> &'static [(&'static str, Action)] {
        match self {
            Self::Codec => &[("Copy", Action::Lossless), ("HEVC", Action::Preset(false)), ("ProRes", Action::Preset(true))],
            Self::Container => &[("MOV", Action::Container(Container::Mov)), ("MP4", Action::Container(Container::Mp4)),
                ("MKV", Action::Container(Container::Mkv)), ("WebP", Action::Container(Container::Webp))],
        }
    }

    fn field(self, layout: &SettingsLayout) -> RectPx {
        let y = match self { Self::Codec => layout.codec, Self::Container => layout.container };
        RectPx { x: layout.x, y, w: layout.width, h: 21. }
    }
}

struct ExportControl {
    rect: RectPx,
    label: &'static str,
    selected: bool,
    action: Action,
    enabled: bool,
}

/// A stage's in-flight report during an export, with the stage's name.
pub(crate) type StageReport = Arc<dyn Fn(&str, StageUpdate) + Send + Sync>;
pub(crate) enum StageUpdate {
    /// The stage's phase-local detail.
    Phase(abner_processor_api::Progress),
    /// Stage `.0` of `.1`'s current call (folded into total progress); `None` once the
    /// call returns.
    Frame(usize, usize, Option<abner_processor_api::FrameProgress>),
}
/// The working stage's frame report: name, index, stage count, steps.
type FrameReport = (String, usize, usize, abner_processor_api::FrameProgress);
/// The working frame's live report, and total progress's high-water mark: a frame
/// report cleared just before its frame lands never moves the bar back.
#[derive(Default)]
struct FrameState {
    report: Option<FrameReport>,
    floor: f64,
}
/// `90` → `1m 30s`; under a minute, whole seconds.
fn remaining(seconds: f64) -> String {
    let s = seconds.ceil().max(0.) as u64;
    if s >= 3600 { format!("{}h {:02}m", s / 3600, s / 60 % 60) }
    else if s >= 60 { format!("{}m {:02}s", s / 60, s % 60) }
    else { format!("{s}s") }
}
/// The footer line of a running render: the whole clip first (share done,
/// frames out of the total once a frame has given the output rate, pace, time
/// left at that pace), then what the working stage says it is doing. Before
/// the first frame only the stage has anything to report.
fn render_line(done: f64, count: u64, frame_duration: Option<f64>, duration: f64, elapsed: f64,
    stage: Option<&(String, abner_processor_api::Progress)>, frame: Option<&FrameReport>) -> String {
    let frames = match frame_duration.filter(|d| *d > 0.) {
        Some(d) => format!("{count} of {:.0} frames", (duration / d).round().max(count as f64)),
        None => format!("{count} frames"),
    };
    let pace = count as f64 / elapsed.max(0.001);
    // A model that takes minutes a frame reads as "0.0 fps".
    let pace = if count == 0 { String::new() }
        else if pace >= 1. { format!(" · {pace:.1} fps") }
        else { format!(" · {} per frame", remaining(1. / pace)) };
    let eta = if done > 0. && done < 1. { format!(" · ~{} left", remaining(elapsed * (1. - done) / done)) } else { String::new() };
    let stage = if let Some((name, _, _, f)) = frame {
        let phase = if f.phase.trim().is_empty() { "Processing" } else { &f.phase };
        format!(" · {name} · {phase} {}/{}", f.completed.min(f.total), f.total)
    } else { stage.map_or_else(String::new, |(name, p)| {
        let phase = if p.phase.trim().is_empty() { "Processing" } else { &p.phase };
        match p.total.filter(|t| *t > 0) {
            Some(t) => format!(" · {name} · {phase} {:.0}%", (p.completed.min(t) as f64 / t as f64 * 100.).floor()),
            None => format!(" · {name} · {phase}"),
        }
    }) };
    format!("{:.0}% · {frames}{pace}{eta}{stage}", (done * 100.).floor())
}
#[derive(Default)]
struct PauseGate {
    /// Native editor repairs can be held in the queue but have no live pause callback.
    queued_only: bool,
    paused_at: Mutex<Option<Instant>>,
    resumed: Condvar,
}

impl PauseGate {
    fn pause(&self) {
        self.paused_at.lock().unwrap().get_or_insert_with(Instant::now);
    }

    fn resume(&self) -> Option<Instant> {
        let paused_at = self.paused_at.lock().unwrap().take();
        self.resumed.notify_all();
        paused_at
    }

    fn paused_at(&self) -> Option<Instant> {
        *self.paused_at.lock().unwrap()
    }

    fn wait(&self) {
        let guard = self.paused_at.lock().unwrap();
        drop(self.resumed.wait_while(guard, |paused_at| paused_at.is_some()).unwrap());
    }
}

struct Job {
    pause: Arc<PauseGate>,
    launch: Option<Box<dyn FnOnce() + Send>>,
    latest: Arc<Mutex<Option<Rendered>>>,
    stage: Arc<Mutex<Option<(String, abner_processor_api::Progress)>>>,
    frame: Arc<Mutex<FrameState>>,
    done: mpsc::Receiver<Result<crate::encode_recovery::PublishedMovie, String>>,
    cancel: Cancellation,
    active: Arc<Mutex<Vec<Cancellation>>>,
    copy_cancel: Arc<std::sync::atomic::AtomicBool>,
    /// The part of the export already written as a playable file (`media_io::LiveExport`).
    live: crate::media_io::LiveSlot,
}
pub(crate) struct Page {
    pub(crate) inputs:crate::spatial::JobInputs,
    /// Chapters in SOURCE time for the next job: the cut's list when the
    /// timeline owns this clip, `None` to carry the source file's own.
    pub(crate) chapters: Option<Vec<crate::cut::Chapter>>,
    pub open: bool,
    pub crop: Option<(u32, u32, u32, u32)>,
    pub prores: bool,
    pub lossless: bool,
    pub(crate) source_status: crate::processor_gui::ClipStatus,
    pub(crate) container: Container,
    dropdown: Option<crate::dropdown::Dropdown<Selector>>,
    pub following: bool,
    pub original: bool,
    /// The timeline's kept ranges (empty = unedited): before a job runs the
    /// seek bar reads the source on the output's clock.
    pub keeps: Vec<(f64, f64)>,
    job: Option<Job>,
    frames: VecDeque<Rendered>,
    selected: usize,
    playback: Option<(Instant, f64)>,
    held: Option<Rendered>,
    started: Instant,
    elapsed: f64,
    pub status: String,
    destination: Option<PathBuf>,
    filename_edit: Option<String>,
    filename_cursor: Cursor,
    path: Option<PathBuf>,
    pub duration: f64,
    count: u64,
    rendered_time: f64,
    source: Option<PathBuf>,
    pub seek: Option<f64>,
    dirty: bool,
    history: Vec<Page>,
    record: Option<PathBuf>,
    preview_source: Option<PathBuf>,
    pub(crate) queue_fold: crate::app::SidebarFold,
    queue_scroll: usize,
    pub(crate) bitrate_mbps: u32,
    bitrate_edit: Option<String>,
    export_lossless: bool,
    export_encode_reason: Option<&'static str>,
    review: Option<crate::player::Player>,
    review_pending: bool,
    review_fps: f64,
    review_codec: String,
    /// An export finished on this page: open the file in the review player at the next
    /// `poll` while this page is the one shown. Until then the pane holds only the live
    /// preview frames, a short in-memory tail that cannot be scrubbed or replayed.
    review_ready: bool,
    /// The review player reads an export still rendering, up to this extent; `None` when it
    /// reads a finished file. A transport action past it reopens the player on what has been
    /// written since.
    review_live: Option<crate::media_io::LiveExport>,
    /// The Render Log pane for this job: what rendering and encoding
    /// reported. Hidden until an export starts; closing it keeps the lines.
    log: RenderLog,
    /// The status and the stage phase last logged, so each is logged once.
    logged: (String, String),
    failed: bool,
    take_as_source: Option<PathBuf>,
}
impl Default for Page {
    fn default() -> Self {
        Self {
            inputs:Default::default(),
            chapters: None,
            open: false,
            crop: None,
            prores: false,
            lossless: false,
            source_status: Default::default(),
            container: Container::Mkv,
            dropdown: None,
            following: true,
            original: false,
            keeps: Vec::new(),
            job: None,
            frames: VecDeque::new(),
            selected: 0,
            playback: None,
            held: None,
            started: Instant::now(),
            elapsed: 0.,
            status: "Choose a preset and export the enabled pipeline.".into(),
            destination: None,
            filename_edit: None,
            filename_cursor: Cursor::default(),
            path: None,
            duration: 0.,
            count: 0,
            rendered_time: 0.,
            source: None,
            seek: None,
            dirty: false,
            history: Vec::new(),
            record: None,
            preview_source: None,
            queue_fold: Default::default(),
            queue_scroll: 0,
            bitrate_mbps: 40,
            bitrate_edit: None,
            export_lossless: false,
            export_encode_reason: None,
            review: None,
            review_pending: false,
            review_fps: 30.,
            review_codec: String::new(),
            review_ready: false,
            review_live: None,
            log: RenderLog::default(),
            logged: Default::default(),
            failed: false,
            take_as_source: None,
        }
    }
}
impl Drop for Page {
    fn drop(&mut self) {
        self.cancel();
    }
}
/// The sidebar's inset from the pane's edges: the Process rail's.
const SIDEBAR_PAD: f32 = 10.;
/// A queue row and its pitch: the Process page's render rows.
const QUEUE_ROW: f32 = 44.;
const QUEUE_PITCH: f32 = 48.;
#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub sidebar: RectPx,
    pub video: RectPx,
    pub canvas: Canvas,
    pub transport: RectPx,
    pub footer: RectPx,
    pub seek: RectPx,
    /// The Render Log pane; zero-high until an export has started.
    pub log: RectPx,
}
impl Layout {
    #[cfg(test)]
    pub fn new(viewport: PageViewport) -> Self {
        Self::with_job(viewport, false, false)
    }
    /// With the Render Log pane under the job card: five rows, three in a
    /// short window. Its room comes out of the picture's, not the card's.
    fn with_job(viewport: PageViewport, job: bool, log: bool) -> Self {
        let vp = viewport.size;
        let log_h = if log { crate::render_log::height(if vp.1 >= 760. { 5 } else { 3 }) } else { 0. };
        let edge = viewport.sidebar_width;
        let footer = RectPx {
            x: 0., y: vp.1 - crate::app::CUT_STATUS_H,
            w: vp.0, h: crate::app::CUT_STATUS_H,
        };
        let sidebar = RectPx {
            x: viewport.panel_x + SIDEBAR_PAD, y: crate::app::HEADER_H,
            w: viewport.panel_width - 2. * SIDEBAR_PAD, h: footer.y - crate::app::HEADER_H,
        };
        // The canvas meets the sidebar's edge, as on the other pages.
        let bounds = RectPx {
            x: edge, y: sidebar.y,
            w: Canvas::column_width(vp.0, edge, 0.), h: sidebar.h,
        };
        let transport_h = if job { (vp.1 * 0.325).clamp(176., 263.) } else { 60. };
        let attachment_h = transport_h + if log { log_h + 10. } else { 0. };
        let canvas = Canvas::layout(bounds, Some(BarPosition::Below), Some(TimelineAttachment {
            x: bounds.x, width: bounds.w, transport_height: attachment_h, lanes_height: 0.,
        }));
        let transport = canvas.timeline.unwrap().transport;
        let follow_width = if transport.w < 570. { 46. } else { 170. };
        let readout_width = if transport.w < 570. { 134. } else { 164. };
        let seek = RectPx {
            x: transport.x + 138., y: transport.y + 28.,
            w: (transport.w - 138. - readout_width - follow_width - 24.).max(1.), h: 4.,
        };
        let log = RectPx { x: transport.x, y: transport.y + transport.h - log_h - if log { 10. } else { 0. },
            w: transport.w, h: log_h };
        Self { sidebar, video: canvas.r, canvas, transport, seek, footer, log }
    }

    fn job_card(&self) -> RectPx {
        RectPx {
            x: self.transport.x, y: self.transport.y + 60.,
            w: self.transport.w, h: self.transport.h - 70. - if self.log.h > 0. { self.log.h + 10. } else { 0. },
        }
    }

    fn job_progress(&self) -> RectPx {
        let card = self.job_card();
        let (bottom, height) = if card.h < 110. { (32., 6.) } else { (55., 16.) };
        RectPx { x: card.x + 22., y: card.y + card.h - bottom, w: card.w - 44., h: height }
    }

    fn follow(&self) -> RectPx {
        let w = if self.transport.w < 570. { 46. } else { 170. };
        RectPx { x: self.transport.x + self.transport.w - w - 12., y: self.transport.y + 13., w, h: 34. }
    }

}

struct SettingsLayout {
    grip: RectPx,
    panel: RectPx,
    queue: RectPx,
    x: f32,
    width: f32,
    codec: f32,
    container: f32,
    filename: RectPx,
    directory: RectPx,
    export: RectPx,
}

impl SettingsLayout {
    fn new(l: Layout, open: f32) -> Self {
        let top = l.sidebar.y + crate::processor_gui::SOURCE_SUMMARY_H + 44.;
        let available = l.footer.y - top;
        // Match the Renders pane at normal heights. Compact the form and its
        // margins together so one queue row remains reachable in a short window.
        let compact = ((available - 295.) / 160.).clamp(0., 1.);
        let bottom_pad = 6. + 14. * compact;
        let section_gap = 8. + 16. * compact;
        let min_form = 202. + 48. * compact;
        let queue_height = (l.footer.y + l.footer.h) * 0.335;
        let pane_space = available - bottom_pad;
        let queue_h = queue_height.clamp(110., 268.).min((pane_space - section_gap - min_form).max(0.)) * open;
        let queue_y = l.footer.y - bottom_pad - queue_h;
        let grip = RectPx { x: l.sidebar.x - SIDEBAR_PAD, y: queue_y - crate::app::RAIL_GRIP_H,
            w: l.sidebar.w + 2. * SIDEBAR_PAD, h: crate::app::RAIL_GRIP_H };
        let height = pane_space - queue_h - section_gap.max(grip.h);
        let panel = RectPx { x: l.sidebar.x + 5., y: top, w: l.sidebar.w - 10., h: height };
        let x = panel.x + 12.;
        let width = panel.w - 24.;
        let field_height = 24. + 6. * compact;
        let button_height = 26. + 6. * compact;
        let spacing = ((height - 4. * 14. - 2. * 21. - 2. * field_height - button_height) / 6.).min(16.);
        let codec = top + spacing + 14.;
        let container = codec + 21. + spacing + 14.;
        let directory = RectPx { x, y: container + 21. + spacing + 14., w: width, h: field_height };
        let filename = RectPx { y: directory.y + field_height + spacing + 14., ..directory };
        let button_width = width.min(174.);
        let export = RectPx { x: x + (width - button_width) / 2., y: top + height - spacing - button_height,
            w: button_width, h: button_height };
        let queue = RectPx { y: queue_y, h: queue_h, ..panel };
        Self { panel, grip, queue, x, width, codec, container, directory, filename, export }
    }
}

fn surface(items:&mut Vec<Item>,r:RectPx,color:u32,radius:f32) { surface_alpha(items,r,hex_color(color),radius); }
fn surface_alpha(items:&mut Vec<Item>,r:RectPx,color:[f32;4],radius:f32) {
    items.push(Item::Shape(figleaf::Shape::rect(figleaf::Rect::new(r.x,r.y,r.w.max(0.),r.h.max(0.))).radius(radius).fill(color)));
}
fn export_label(items:&mut Vec<Item>,r:RectPx,value:&str,size:f32,color:[f32;4],mono:bool,align:Align) {
    use figleaf::{Text,Rect,paint::Align as Place};
    let bounds=Rect::new(r.x,r.y,r.w.max(1.),r.h.max(1.));
    items.push(Item::Label(Text::new(value,bounds).font(if mono{3}else{2}).size(size,size*1.4).color(color)
        .align(match align {Align::Left=>Place::Start,Align::Center=>Place::Center,Align::Right=>Place::End},Place::Center).clip(bounds)));
}
fn duration_label(time:f64)->String { let s=time.max(0.) as u64;format!("{:02}:{:02}",s/60,s%60) }
/// `clip.export.mp4` → `clip.export-2.mp4`, `-2` → `-3`: the first name
/// `taken` refuses neither, so an export never overwrites.
fn next_free_name(path: &std::path::Path, taken: impl Fn(&std::path::Path) -> bool) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let (base, mut n) = match stem.rsplit_once('-') {
        Some((base, n)) if !base.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) =>
            (base.to_owned(), n.parse::<u64>().unwrap_or(1)),
        _ => (stem, 1),
    };
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    loop {
        n += 1;
        let candidate = path.with_file_name(format!("{base}-{n}{ext}"));
        if !taken(&candidate) { return candidate; }
    }
}
fn hit(r: RectPx, x: f32, y: f32) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h
}
impl Page {
    /// The total bar while a job runs: the share of the clip written, plus the
    /// working frame's share (its stage's steps through the current call,
    /// placed within the chain) of one frame's length. Never decreases.
    fn total_fraction(&self) -> f64 {
        use abner_processing::progress::{FRAME_CAP, frame_share};
        let duration = self.duration.max(0.001);
        let done = (self.rendered_time / duration).clamp(0., 1.);
        let Some(job) = &self.job else { return done };
        let Ok(mut state) = job.frame.lock() else { return done };
        let frame = self.frames.back().map_or(1. / self.review_fps.max(1.), |f| f.frame_duration);
        let share = state.report.as_ref()
            .and_then(|(_, i, n, f)| f.fraction().map(|x| frame_share(*i, *n, x, f.frame_count())))
            .unwrap_or(0.);
        // A batch call's share is several frames long; it never finishes the clip.
        let total = if done >= 1. { 1. } else { (done + share * frame / duration).min(1. - (1. - FRAME_CAP) * frame / duration) };
        state.floor = state.floor.max(total);
        state.floor
    }
    fn frame_report(&self) -> Option<FrameReport> {
        self.job.as_ref().and_then(|j| j.frame.lock().ok()?.report.clone())
    }
    fn swap_preview(&mut self, other: &mut Self) {
        std::mem::swap(&mut self.export_encode_reason, &mut other.export_encode_reason);
        std::mem::swap(&mut self.export_lossless, &mut other.export_lossless);
        std::mem::swap(&mut self.review, &mut other.review);
        std::mem::swap(&mut self.review_pending, &mut other.review_pending);
        std::mem::swap(&mut self.review_codec, &mut other.review_codec);
        std::mem::swap(&mut self.review_fps, &mut other.review_fps);
        std::mem::swap(&mut self.review_ready, &mut other.review_ready);
        std::mem::swap(&mut self.review_live, &mut other.review_live);
        std::mem::swap(&mut self.job, &mut other.job);
        std::mem::swap(&mut self.frames, &mut other.frames);
        std::mem::swap(&mut self.selected, &mut other.selected);
        std::mem::swap(&mut self.playback, &mut other.playback);
        std::mem::swap(&mut self.held, &mut other.held);
        std::mem::swap(&mut self.started, &mut other.started);
        std::mem::swap(&mut self.elapsed, &mut other.elapsed);
        std::mem::swap(&mut self.status, &mut other.status);
        std::mem::swap(&mut self.path, &mut other.path);
        std::mem::swap(&mut self.duration, &mut other.duration);
        std::mem::swap(&mut self.count, &mut other.count);
        std::mem::swap(&mut self.rendered_time, &mut other.rendered_time);
        std::mem::swap(&mut self.seek, &mut other.seek);
        std::mem::swap(&mut self.dirty, &mut other.dirty);
        std::mem::swap(&mut self.following, &mut other.following);
        std::mem::swap(&mut self.original, &mut other.original);
        std::mem::swap(&mut self.record, &mut other.record);
        std::mem::swap(&mut self.preview_source, &mut other.preview_source);
        std::mem::swap(&mut self.log, &mut other.log);
        std::mem::swap(&mut self.logged, &mut other.logged);
        std::mem::swap(&mut self.failed, &mut other.failed);
        std::mem::swap(&mut self.take_as_source, &mut other.take_as_source);
    }
    /// The layout as it stands: the Render Log has room once an export started.
    fn layout(&self, viewport: PageViewport) -> Layout {
        Layout::with_job(viewport, self.record.is_some(), self.log.shown)
    }
    fn log_push(&mut self, kind: LogKind, text: &str) {
        let at = if kind == LogKind::Start { 0. } else if self.busy() { self.active_elapsed() } else { self.elapsed };
        self.log.push(kind, at, text);
    }
    /// Log the status line when it says something new.
    fn log_status(&mut self, kind: LogKind) {
        if self.status != self.logged.0 {
            self.logged.0 = self.status.clone();
            let status = self.status.clone();
            self.log_push(kind, &status);
        }
    }
    /// What the Render Log's header says now, and the job's live line.
    fn log_head(&self, closable: bool) -> crate::render_log::Head {
        use crate::render_log::{AMBER, GREEN, GREY, IDLE};
        let queued = self.job.as_ref().is_some_and(|j| j.launch.is_some());
        let paused = self.paused_at().is_some();
        let running = self.busy() && !queued;
        let done = if self.busy() { self.total_fraction() } else { (self.rendered_time / self.duration.max(0.001)).clamp(0., 1.) };
        let elapsed = if self.busy() { self.active_elapsed() } else { self.elapsed };
        let (lamp, state) = if paused { (GREY, "Paused".to_owned()) }
            else if queued { (GREY, "Queued".to_owned()) }
            else if running { (AMBER, format!("{:.0}% · {}", (done * 100.).floor(), remaining(elapsed))) }
            else if self.path.is_some() && self.has_warnings() { (AMBER, format!("Complete with warnings · {}", remaining(elapsed))) }
            else if self.path.is_some() { (GREEN, format!("Complete · {}", remaining(elapsed))) }
            else if self.failed { (0xff5a5f, "Failed".to_owned()) }
            else if self.record.is_some() { (GREY, "Stopped".to_owned()) }
            else { (IDLE, String::new()) };
        let live = (running && !paused).then(|| (elapsed, render_line(done, self.count,
            self.frames.back().map(|f| f.frame_duration), self.duration, elapsed,
            self.job.as_ref().and_then(|j| j.stage.lock().ok().and_then(|s| s.clone())).as_ref(),
            self.frame_report().as_ref())));
        let started = self.count > 0 || done > 0.;
        crate::render_log::Head { lamp, state, failed: self.failed && !self.busy(),
            fraction: if self.path.is_some() { Some(1.) } else if running && !started { None } else if self.record.is_some() { Some(done as f32) } else { None },
            step: None, live, closable, copyable: true, tools: 0. }
    }
    /// Fullscreen while an export runs: the picture's area and the log's.
    fn fullscreen_split(&self, vp: (f32, f32), dims: (u32, u32)) -> Option<(RectPx, RectPx)> {
        (self.busy() && !self.job.as_ref().is_some_and(|j| j.launch.is_some()))
            .then(|| crate::render_log::fullscreen_split(vp, dims))
    }
    fn shown_dims(&self) -> Option<(u32, u32)> {
        self.current().filter(|_| !self.original).map(|f| (f.dims[0], f.dims[1]))
    }
    /// The wheel over the fullscreen log.
    pub(crate) fn scroll_fullscreen(&mut self, dy: f32, cursor: (f32, f32), vp: (f32, f32), info: &VideoInfo) -> bool {
        let Some((_, panel)) = self.fullscreen_split(vp, self.display_dims(info)) else { return false };
        if !hit(RenderLog::body(panel), cursor.0, cursor.1) { return false; }
        self.log.wheel(dy, panel, true);
        true
    }
    fn completed_export(&mut self, path: PathBuf, warnings: Vec<String>) {
        for detail in &warnings {
            self.log_push(LogKind::Warning, &format!("Warning: {detail}"));
        }
        self.status = if warnings.is_empty() { format!("Exported {}", path.display()) }
            else { format!("Exported with warnings: {}", path.display()) };
        self.path = Some(path);
        self.review_ready = true;
        self.take_as_source = self.path.clone();
        self.log_status(LogKind::Info);
    }

    pub(crate) fn take_as_source(&mut self) -> Option<PathBuf> {
        self.take_as_source.take()
    }

    fn has_warnings(&self) -> bool {
        self.log.lines.iter().any(|line| line.kind == LogKind::Warning)
    }

    pub(crate) fn log_editor_export(&mut self, path: PathBuf, warnings: Vec<String>) {
        let mut page = Self::default();
        page.record = Some(path.clone());
        page.log.shown = true;
        page.completed_export(path, warnings);
        if self.record.is_none() && !self.busy() { self.swap_preview(&mut page); }
        else { self.history.push(page); }
    }

    fn archive(&mut self) {
        if self.record.is_none() && self.job.is_none() { return; }
        let mut page = Self::default();
        self.swap_preview(&mut page);
        page.source = page.preview_source.clone();
        self.history.push(page);
        self.queue_scroll = 0;
    }
    /// Queue rows Clear would take: every job that is neither running nor waiting.
    fn clearable(&self) -> usize {
        self.history.iter().filter(|p| !p.busy()).count() + usize::from(self.record.is_some() && !self.busy())
    }
    /// Empty the queue of everything finished, failed or stopped. Running and
    /// waiting jobs stay (each has its own cancel), and no file is touched.
    fn clear_queue(&mut self) {
        let cleared = self.clearable();
        self.history.retain(Self::busy);
        if self.record.is_some() && !self.busy() {
            // The shown job goes like the rest: back to the source preview.
            self.swap_preview(&mut Self::default());
            self.original = false;
            self.dirty = true;
        }
        self.queue_scroll = 0;
        if cleared > 0 {
            self.status = format!("Cleared {cleared} export{} from the queue", if cleared == 1 { "" } else { "s" });
        }
    }
    pub(crate) fn has_render(&self) -> bool { self.record.is_some() || self.busy() }
    pub fn has_jobs(&self) -> bool { self.busy() || self.history.iter().any(Self::busy) }
    fn queue_rect(&self, l: Layout) -> RectPx {
        self.settings(l).queue
    }
    pub fn scroll(&mut self, dy: f32, cursor: (f32,f32), viewport: PageViewport) -> bool {
        if self.dropdown_open() { return true; }
        let log = self.layout(viewport).log;
        if log.h > 0. && hit(RenderLog::body(log), cursor.0, cursor.1) {
            let live = self.busy();
            self.log.wheel(dy, log, live);
            return true;
        }
        if !viewport.panel_visible() || !hit(crate::app::sidebar_section_body(self.queue_rect(self.layout(viewport))), cursor.0, cursor.1) { return false; }
        let total = self.history.len() + usize::from(self.record.is_some());
        if dy < 0. { self.queue_scroll = (self.queue_scroll+1).min(total.saturating_sub(1)); }
        else if dy > 0. { self.queue_scroll = self.queue_scroll.saturating_sub(1); }
        true
    }
    fn settings(&self, l: Layout) -> SettingsLayout {
        SettingsLayout::new(l, self.queue_fold.fraction())
    }
    pub fn editing_filename(&self) -> bool { self.open && (self.filename_edit.is_some() || self.bitrate_edit.is_some()) }
    pub fn finish_filename(&mut self) -> bool {
        if let Some(value) = &self.bitrate_edit {
            match value.parse::<u32>() {
                Ok(value @ 1..=1000) => { self.bitrate_mbps = value; self.bitrate_edit = None; }
                _ => { self.status = "Enter a target bitrate from 1 to 1000 Mbps.".into(); return false; }
            }
        }
        let Some(name) = self.filename_edit.as_ref() else { return true; };
        if name.trim().is_empty() || matches!(name.as_str(), "." | "..") || name.contains(['/', '\0', ':']) {
            self.status = "Enter a filename without path separators.".into();
            return false;
        }
        let Some(dir) = self.directory() else { return false; };
        let stem = name.rsplit_once('.')
            .filter(|(_, ext)| ["mp4", "mov", "mkv"].iter().any(|known| ext.eq_ignore_ascii_case(known)))
            .map_or(name.as_str(), |(stem, _)| stem);
        let ext = self.container.extension();
        self.destination = Some(dir.join(format!("{stem}.{ext}")));
        self.filename_edit = None;
        self.filename_cursor = Cursor::default();
        true
    }
    pub fn text_input(&mut self, text: &str) -> bool {
        if !self.editing_filename() { return false; }
        if let Some(value) = self.bitrate_edit.as_mut() {
            let filtered: String = text.chars().filter(char::is_ascii_digit).collect();
            self.filename_cursor.insert(value, &filtered, 4);
            return true;
        }
        let value = self.filename_edit.as_mut().unwrap();
        let filtered: String = text.chars().filter(|c| !c.is_control() && !matches!(c, '/' | ':')).collect();
        self.filename_cursor.insert(value, &filtered, usize::MAX);
        true
    }
    /// A press on the filename field: the caret goes under the pointer and
    /// a drag from here selects.
    pub(crate) fn press_text(&mut self, x: f32) {
        if self.filename_edit.is_some() { self.filename_cursor.press(x); }
    }
    pub(crate) fn drag_text(&mut self, x: f32) -> bool {
        self.editing_filename() && self.filename_cursor.drag(x)
    }
    pub(crate) fn release_text(&mut self) { self.filename_cursor.release(); }
    pub(crate) fn text_layout(&mut self, layout: crate::text_edit::FieldLayout) -> bool {
        self.filename_cursor.layout(layout) && self.editing_filename()
    }
    pub(crate) fn next_blink(&self) -> std::time::Instant { self.filename_cursor.next_blink() }
    pub(crate) fn edit_text(&mut self, edit: Edit) -> bool {
        if !self.editing_filename() { return false; }
        if matches!(edit, Edit::Paste) {
            if let Some(text) = crate::open::paste_text() { self.text_input(&text); }
        } else {
            let value = self.bitrate_edit.as_mut().or(self.filename_edit.as_mut()).unwrap();
            if let (Edit::Copy | Edit::Cut, Some(text)) = (edit, self.filename_cursor.selected(value)) { crate::open::copy_text(text); }
            self.filename_cursor.apply(value, edit);
        }
        true
    }
    fn directory(&self) -> Option<PathBuf> {
        self.destination.as_ref().or(self.source.as_ref())
            .and_then(|p| p.parent()).map(|p| p.to_path_buf())
    }
    pub(crate) fn review_path(&self, source: &std::path::Path) -> PathBuf {
        let path = self.directory().or_else(|| source.parent().map(PathBuf::from)).unwrap_or_default().join(self.destination_name());
        if path.exists() || self.exported(&path) {
            next_free_name(&path, |p| p.exists() || self.exported(p))
        } else { path }
    }
    fn destination_name(&self) -> String {
        let ext = self.container.extension();
        let mut path = self.destination.clone().unwrap_or_else(|| {
            let stem = self.source.as_ref().and_then(|p| p.file_stem()).unwrap_or_default().to_string_lossy();
            PathBuf::from(format!("{stem}.export.{ext}"))
        });
        path.set_extension(ext);
        path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
    /// A destination chosen up front (`--export-run OUT`): the container
    /// follows its extension and the Export press skips the save panel. The
    /// file must not exist yet — an export never overwrites.
    /// The Export this page would queue for these inputs, without queueing it
    /// (File > Save Pipeline…).
    pub(crate) fn export_for(&self, keeps: Vec<(f64, f64)>, chapters: Option<Vec<crate::cut::Chapter>>,
        inputs: crate::spatial::JobInputs, chain: Vec<(String, serde_json::Value)>) -> Export {
        Export { keeps, chapters, inputs, chain, container: self.container, prores: self.prores, lossless: self.lossless,
            bitrate_mbps: self.bitrate_mbps, crop: self.crop }
    }

    /// A restored pipeline's output settings (`App::apply_pipeline`).
    pub(crate) fn restore_output(&mut self, e: &crate::encode_recovery::Export) {
        self.container = e.container;
        self.prores = e.prores;
        self.lossless = e.lossless;
        self.bitrate_mbps = e.bitrate_mbps;
        self.bitrate_edit = None;
        self.crop = e.crop;
        self.dirty = true;
    }

    pub fn set_destination(&mut self, path: PathBuf) -> Result<(), String> {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        let container = match ext.as_str() {
            "mp4" => Container::Mp4,
            "mov" => Container::Mov,
            "mkv" => Container::Mkv,
            "webp" => Container::Webp,
            _ => return Err(format!("{}: export to .mp4, .mov, .mkv or .webp", path.display())),
        };
        if path.exists() {
            return Err(format!("{} already exists; exports never overwrite", path.display()));
        }
        self.container = container;
        self.destination = Some(path);
        Ok(())
    }
    /// A job on this page (shown or queued, whatever its state) writes `path`.
    fn exported(&self, path: &std::path::Path) -> bool {
        std::iter::once(self).chain(self.history.iter()).any(|p| p.record.as_deref() == Some(path))
    }
    pub fn set_source_status(&mut self, status: crate::processor_gui::ClipStatus) {
        self.source_status = status;
        if status.reason().is_some() { self.lossless = false; }
    }
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    fn paused_at(&self) -> Option<Instant> {
        self.job.as_ref()?.pause.paused_at()
    }

    fn active_elapsed(&self) -> f64 {
        self.paused_at().unwrap_or_else(Instant::now).saturating_duration_since(self.started).as_secs_f64()
    }

    pub fn cancel(&mut self) {
        if self.job.as_ref().is_some_and(|j|j.launch.is_some()) {
            self.job = None;
            self.status = "Export cancelled".into();
            self.log_status(LogKind::Info);
            return;
        }
        if let Some(j) = &self.job {
            j.cancel.cancel();
            j.copy_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            for c in j.active.lock().unwrap().iter() {
                c.cancel();
            }
            j.pause.resume();
            self.status = "Cancelling export…".into();
        }
    }
    pub fn new_source(&mut self) {
        self.archive();
        self.source = None;
    }
    pub fn reset_source(&mut self, info: &VideoInfo) {
        if self.source.as_ref() != Some(&info.path) {
            self.archive();
            self.crop = None;
            self.destination = None;
            self.filename_edit = None;
            self.source = Some(info.path.clone());
            self.duration = info.duration;
            self.seek = None;
            self.dirty = true;
        }
    }
    pub fn start(
        &mut self,
        info: VideoInfo,
        keeps: Vec<(f64, f64)>,
        registry: Arc<Mutex<Registry>>,
        chain: Vec<(String, serde_json::Value)>,
    ) {
        let metadata_copy = self.source_status.reason().is_none() && chain.is_empty() && self.inputs.pipelines.is_empty()
            && self.crop.is_none() && matches!(self.container, Container::Mp4 | Container::Mov | Container::Mkv)
            && crate::media_io::metadata_edit_for_export(&info.path, &keeps, &self.inputs.crops).is_some();
        if self.container != Container::Webp && self.lossless && (self.source_status.reason().is_some() || !chain.is_empty()
            || self.crop.is_some() || !self.inputs.crops.is_empty()) && !metadata_copy {
            self.status = "Lossless copy is unavailable: these edits require rendering.".into();
            return;
        }
        if !self.lossless && self.prores && self.container == Container::Mp4 {
            self.status = "ProRes requires MOV or MKV.".into();
            return;
        }
        if !self.finish_filename() { return; }
        let ext = self.container.extension();
        let Some(mut dest) = self.destination.clone().or_else(||
            crate::open::export_destination(&self.destination_name(), info.path.parent())) else { return; };
        dest.set_extension(ext);
        // Export pressed again after changing the chain: the name is the last
        // export's, so this one takes the next free name beside it instead
        // of being refused as a duplicate.
        if self.exported(&dest) {
            dest = next_free_name(&dest, |p| p.exists() || self.exported(p));
        }
        self.destination = Some(dest.clone());
        if dest.exists() {
            self.status = "Output already exists. Choose a new filename.".into();
            return;
        }
        if self.history.iter().any(|p| p.record.as_ref() == Some(&dest) && p.busy())
            || (self.busy() && self.record.as_ref() == Some(&dest)) {
            self.status = "An export is already writing this filename.".into();
            return;
        }
        let export = Export {
            keeps, chapters: self.chapters.clone(), inputs: self.inputs.clone(), chain,
            container: self.container, prores: self.prores, lossless: self.lossless,
            bitrate_mbps: self.bitrate_mbps, crop: self.crop,
        };
        let result = Recipe::new(&info.path, &dest, Operation::Export(export))
            .and_then(|recipe| self.enqueue(info, recipe, registry, None));
        if let Err(error) = result { self.status = format!("Could not queue export: {error:#}"); }
    }

    pub(crate) fn enqueue(&mut self, info: VideoInfo, recipe: Recipe,
        registry: Arc<Mutex<Registry>>, previous: Option<&Record>) -> anyhow::Result<()> {
        anyhow::ensure!(!self.history.iter().chain(std::iter::once(&*self))
            .any(|page| page.busy() && page.record.as_ref() == Some(&recipe.dest)), "Output is already queued");
        let record = Record::save(&recipe, previous)?;
        let recovered = previous.is_some();
        // What the finished output records about how it was made (`pipeline`).
        let snapshot = recipe.clone();
        let Recipe { dest, operation, .. } = recipe;
        self.archive();
        self.record = Some(dest.clone());
        self.failed = false;
        self.logged = Default::default();
        self.log.shown = true;
        self.log.scroll = 0.;
        let name = dest.file_name().map_or_else(|| dest.display().to_string(), |n| n.to_string_lossy().into_owned());
        self.log_push(LogKind::Start, &format!("Export {name}"));
        self.export_lossless = matches!(&operation, Operation::Cut { snap: crate::cut::Snap::Keyframe, .. }) || matches!(&operation, Operation::Export(e) if e.lossless && e.container != Container::Webp);
        self.export_encode_reason = if self.export_lossless { None } else { Some(match &operation {
            Operation::Export(e) if e.container == Container::Webp => "Animated WebP output requires encoding.",
            Operation::Export(e) if !e.chain.is_empty() || !e.inputs.pipelines.is_empty() => "The export applies a processing pipeline.",
            Operation::Export(e) if e.crop.is_some() || !e.inputs.crops.is_empty() => "The export applies a crop.",
            Operation::Export(_) => self.source_status.reason().unwrap_or("The export was set to encode the video."),
            Operation::Crop { .. } => "The export applies a crop.",
            _ => "This timeline render encodes the edited frames.",
        }) };
        self.preview_source = Some(info.path.clone());
        self.frames.clear();
        self.held = None;
        self.selected = 0;
        self.playback = None;
        self.count = 0;
        self.rendered_time = 0.;
        self.path = None;
        self.review = None;
        self.review_live = None;
        self.review_ready = false;
        self.following = true;
        self.original = false;
        self.duration = match &operation {
            Operation::Export(e) => e.keeps.iter().map(|(a,b)| b-a).sum(),
            _ => info.duration,
        };
        // The source's rate until the output's first frame says otherwise: the
        // total bar sizes an in-flight call's frames by it, and 30 fps read a
        // 24 fps clip's first batch a fifth short.
        if info.fps > 0. { self.review_fps = info.fps; }
        self.started = Instant::now();
        self.elapsed = 0.;
        self.status = if self.export_lossless { "Copying compressed media…" } else { "Preparing pipeline…" }.into();
        self.log_status(LogKind::Info);
        let cancel = Cancellation::default();
        let latest = Arc::new(Mutex::new(None));
        let live: crate::media_io::LiveSlot = Arc::default();
        let worker_live = live.clone();
        let (tx, done) = mpsc::sync_channel(1);
        let shared = latest.clone();
        let stage = Arc::new(Mutex::new(None));
        let frame = Arc::new(Mutex::new(FrameState::default()));
        let report: StageReport = {
            let (stage, frame) = (stage.clone(), frame.clone());
            Arc::new(move |name, update| match update {
                StageUpdate::Phase(p) => *stage.lock().unwrap() = Some((name.to_owned(), p)),
                StageUpdate::Frame(index, count, Some(f)) =>
                    frame.lock().unwrap().report = Some((name.to_owned(), index, count, f)),
                StageUpdate::Frame(index, _, None) => {
                    let mut frame = frame.lock().unwrap();
                    if frame.report.as_ref().is_some_and(|f| f.1 == index) { frame.report = None; }
                }
            })
        };
        let stop = cancel.clone();
        let lossless = self.export_lossless;
        let active = Arc::new(Mutex::new(Vec::new()));
        let worker_active = active.clone();
        let copy_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_copy_cancel = copy_cancel.clone();
        let pause = Arc::new(PauseGate { queued_only: !matches!(operation, Operation::Export(_)), ..Default::default() });
        let worker_pause = pause.clone();
        let launch: Box<dyn FnOnce() + Send> = Box::new(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                worker_pause.wait();
                stop.check().map_err(|e| e.to_string())?;
                let export = match operation {
                    Operation::Export(export) => export,
                    native => {
                        let warnings = match native {
                            Operation::Crop { .. } | Operation::Cut { .. } =>
                                crate::media_io::write_new_export(&dest, |stage| native.run_native(&info.path, stage, &worker_copy_cancel, record.as_ref())),
                            _ => native.run_native(&info.path, &dest, &worker_copy_cancel, record.as_ref()),
                        }
                            .map_err(|e| format!("{e:#}"))?;
                        return Ok((dest, warnings));
                    }
                };
                let Export { keeps, chapters, inputs, chain, container, prores, bitrate_mbps, crop, .. } = export;
                let prores = prores && container != Container::Webp;
                let bitrate_kbps = bitrate_mbps * 1000;
                let chapters = match chapters {
                    Some(list) => list,
                    None => crate::media_metadata::timeline(&info.path)?
                        .map(|t| t.chapters)
                        .unwrap_or_default(),
                };
                let chapters = crate::cut::output_chapters(&chapters, &keeps);
                if lossless {
                    stop.check().map_err(|e| e.to_string())?;
                    // An edit list and a crop box are MP4/MOV's to carry, and an
                    // untouched whole file has neither: that, and any other
                    // container, is the checkpointed packet copy below.
                    if let Some(edit) = crate::media_io::metadata_edit_for_export(&info.path, &keeps, &inputs.crops)
                            .filter(|e| e.crop.is_some() || e.range.0 > 1e-3 || e.range.1 < info.duration - 1e-3)
                        && matches!(container, Container::Mp4 | Container::Mov | Container::Mkv)
                        && inputs.pipelines.is_empty() && chain.is_empty() && crop.is_none() {
                        let warnings = crate::media_io::export_metadata_copy(&info.path, &dest, edit)
                            .map_err(|e| format!("{e:#}"))?;
                        return Ok((dest, warnings));
                    }
                    let warnings = crate::media_io::write_new_export(&dest, |stage| crate::media_io::export_with_checkpoint(&info.path, stage, &keeps, true, &chapters, None,
                        &worker_copy_cancel, &|| worker_pause.wait(), record.as_ref()))
                        .map_err(|e| e.to_string())?;
                    return Ok((dest, warnings));
                }
                let warnings = crate::media_io::pipeline_export_with_inputs(
                    &inputs,
                    &info,
                    &dest,
                    &keeps,
                    &chapters,
                    &*registry,
                    &chain,
                    prores,
                    Some(bitrate_kbps),
                    crop,
                    &stop,
                    &worker_active,
                    Some(&report),
                    // A picture only once the page has taken the last one.
                    Some(&|| shared.lock().unwrap().as_ref().is_none_or(|f: &Rendered| !f.has_picture())),
                    Some(&|| worker_pause.wait()),
                    Some(&worker_live),
                    |frame: Rendered| {
                        stop.check()?;
                        let mut slot = shared.lock().unwrap();
                        // A frame without a picture never displaces one the
                        // page has not taken; it only moves the counters.
                        if frame.has_picture() || slot.as_ref().is_none_or(|f| !f.has_picture()) {
                            *slot = Some(frame);
                        }
                        Ok(())
                    },
                )
                .map_err(|e| e.to_string())?;
                Ok((dest, warnings))
            }))
            .unwrap_or_else(|_| Err("Export worker panicked".into()));
            let result = result.map(|(dest, mut warnings)| {
                let registry = registry.lock().ok();
                if let Some(w) = crate::pipeline::stamp(&snapshot, &dest, Some(&info), registry.as_deref()) {
                    warnings.push(w);
                }
                (dest, warnings)
            });
            if (result.is_ok() || (!recovered && stop.check().is_ok())) && let Some(record) = record {
                record.remove();
            }
            let _ = tx.send(result);
        });
        self.job = Some(Job {
            pause,
            launch: Some(launch),
            latest,
            stage,
            frame,
            done,
            cancel,
            active,
            copy_cancel,
            live,
        });
        Ok(())
    }
    pub fn poll(&mut self, uploads: &mut Vec<Upload>, slot: usize) {
        let running = std::iter::once(&*self).chain(self.history.iter())
            .any(|p|p.job.as_ref().is_some_and(|j|j.launch.is_none()));
        if !running {
            let next = std::iter::once(&*self).chain(self.history.iter()).enumerate()
                .filter(|(_,p)|p.job.is_some() && p.paused_at().is_none()).min_by_key(|(_,p)|p.started).map(|(i,_)|i);
            if let Some(index) = next {
                let page = if index == 0 { &mut *self } else { &mut self.history[index-1] };
                page.started = Instant::now();
                if let Some(launch) = page.job.as_mut().and_then(|j|j.launch.take()) { std::thread::spawn(launch); }
            }
        }
        for page in &mut self.history { page.poll_current(&mut Vec::new(), slot); }
        self.poll_current(uploads, slot);
        if self.review_ready {
            // Reviewing the export as it rendered: carry on from the same frame in the file.
            let at = self.review_live.as_ref().and_then(|_| self.current()).map(Self::frame_time);
            self.open_output();
            if let Some(t) = at { self.review_seek(t); }
        }
        if self.review.is_some() || self.preview_source != self.source { self.seek = None; self.original = false; }
    }
    fn open_output(&mut self) {
        self.review_ready = false;
        self.review_live = None;
        let Some(path) = &self.path else { return; };
        match crate::probe::probe(path) {
            Ok(info) => {
                self.review = crate::player::Player::spawn(path, info.width, info.height,
                    crate::probe::vt_accel(&info.codec), info.rotation, 128 * 1024 * 1024);
                self.review_pending = self.review.is_some();
                self.review_codec = info.codec;
                self.review_fps = info.fps.max(1.);
                self.duration = info.duration;
                self.frames.clear(); self.held = None; self.selected = 0;
                self.following = true; self.original = false; self.playback = None;
            }
            Err(e) => self.status = format!("Cannot open export: {e}"),
        }
    }
    /// The extent written so far, when an export is running and has written a whole cluster.
    fn live_extent(&self) -> Option<crate::media_io::LiveExport> {
        let live = self.job.as_ref()?.live.lock().unwrap().clone()?;
        (live.end_s > 0.).then_some(live)
    }

    fn live_grew(&self) -> bool {
        self.live_extent().is_some_and(|l| self.review_live.as_ref().is_none_or(|r| l.bytes > r.bytes))
    }

    /// Review the export still rendering: a player over the part written so far, replacing
    /// the live preview's short in-memory tail. False while nothing is written yet.
    fn open_live(&mut self) -> bool {
        let Some(live) = self.live_extent() else { return false; };
        if self.review_live.as_ref().is_some_and(|r| r.bytes == live.bytes) { return true; }
        let info = crate::probe::probe(&live.path).ok();
        let dims = info.as_ref().map(|i| [i.width, i.height])
            .or_else(|| self.frames.back().map(|f| f.dims)).filter(|d| d[0] > 0 && d[1] > 0);
        let Some([w, h]) = dims else { return false; };
        let Some(player) = crate::player::Player::spawn_prefix(&live.path, w, h, 128 * 1024 * 1024, live.bytes)
            else { return false; };
        if let Some(info) = info {
            if info.fps > 0. { self.review_fps = info.fps; }
            self.review_codec = info.codec;
        }
        self.review = Some(player);
        self.review_pending = true;
        self.review_live = Some(live);
        self.following = false;
        true
    }

    /// Back from reviewing a running export to its live preview.
    fn close_live(&mut self) {
        if self.review_live.take().is_some() {
            self.review = None;
            self.review_pending = false;
            self.playback = None;
            self.frames.clear();
            self.held = None;
            self.selected = 0;
        }
    }

    /// Before a transport action while an export runs: review what is written, reaching
    /// past the open extent when more has been written since.
    fn prepare_live(&mut self) {
        if self.job.is_some() && self.path.is_none() && (self.review.is_none() || self.live_grew()) {
            let shown = self.current().map_or(0., Self::frame_time);
            // The new player starts where the picture is; the action then moves it.
            if self.open_live() { self.review_seek(shown); }
        }
    }

    fn review_seek(&mut self, time: f64) {
        if let Some(player) = &self.review {
            let end = self.review_live.as_ref().map_or(self.duration, |l| l.end_s);
            let target = if self.path.as_deref().is_some_and(crate::animated_webp::is_webp) {
                time.clamp(0., self.duration)
            } else {
                time.clamp(0., (end - 1./self.review_fps).max(0.))
            };
            player.seek(target, true);
            self.review_pending = true;
            self.playback = None;
        }
    }
    fn poll_current(&mut self, uploads: &mut Vec<Upload>, slot: usize) {
        if let Some(job) = &self.job
            && let Some(frame) = job
                .latest
                .lock()
                .unwrap()
                .take()

            {
                self.count = frame.count;
                self.rendered_time = frame.output_time;
                // A counted frame without a picture only moves the counters, and so does
                // every frame while the transport is reviewing what has been written.
                if frame.has_picture() && self.review_live.is_none() {
                    self.frames.push_back(frame);
                    let mut bytes: usize = self.frames.iter().map(|f| f.pixels.len()).sum();
                    while bytes > 128 * 1024 * 1024 && self.frames.len() > 1 {
                        bytes -= self.frames.pop_front().unwrap().pixels.len();
                        self.selected = self.selected.saturating_sub(1);
                    }
                    if self.following {
                        self.selected = self.frames.len() - 1;
                        self.held = Some(self.frames[self.selected].clone());
                        self.seek = Some(self.frames[self.selected].source_pts);
                        self.dirty = true;
                    }
                }
                self.status = if job.cancel.check().is_err() {
                    "Cancelling export…"
                } else if self.rendered_time >= self.duration - 0.001 {
                    "Finalizing audio and container…"
                } else {
                    "Rendering and encoding…"
                }
                .into();
            }
        if self.job.as_ref().is_some_and(|j| j.launch.is_none()) {
            self.log_status(LogKind::Info);
            // The working stage and its phase, once each.
            let stage = self.frame_report().map(|(name, _, _, f)| (name, f.phase))
                .or_else(|| self.job.as_ref().and_then(|j| j.stage.lock().ok().and_then(|s| s.clone()))
                    .map(|(name, p)| (name, p.phase)));
            if let Some((name, phase)) = stage {
                let phase = if phase.trim().is_empty() { "Processing" } else { phase.trim() };
                let line = format!("{name} · {phase}");
                if line != self.logged.1 {
                    self.logged.1 = line.clone();
                    self.log_push(LogKind::Info, &line);
                }
            }
        }
        let result = self.job.as_ref().and_then(|j| match j.done.try_recv() {
            Ok(r) => Some(r),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("Export worker stopped".into())),
            Err(mpsc::TryRecvError::Empty) => None,
        });
        if let Some(result) = result {
            self.elapsed = self.active_elapsed();
            self.job = None;
            match result {
                Ok((path, warnings)) => {
                    self.completed_export(path, warnings);
                }
                Err(e) => {
                    // A cancel is the user's own doing, not a failure.
                    let cancelled = self.logged.0.starts_with("Cancelling");
                    self.failed = !cancelled;
                    self.status = format!("Export stopped: {e}");
                    self.log_status(if cancelled { LogKind::Info } else { LogKind::Error });
                }
            }
        }
        if !self.open {
            self.playback = None;
        }
        if let Some(player) = &self.review {
            let time = self.playback.map(|(start, pos)| pos + start.elapsed().as_secs_f64());
            let frame = if self.review_pending { player.take_next() }
                else { time.and_then(|t|player.take_upto(t)) };
            if let Some((pts, pixels)) = frame {
                self.review_pending = false;
                self.frames.clear(); self.held = None; self.selected = 0;
                self.following = self.review_live.is_none();
                let duration = player.animation_duration_us((pts * 1e6).round() as i64)
                    .map_or(1. / self.review_fps, |us| us as f64 * 1e-6);
                self.frames.push_back(Rendered { pixels, dims:[player.w,player.h], source_pts:pts,
                    output_time:pts+duration, count:(pts*self.review_fps).round() as u64,
                    frame_duration:duration });
                self.dirty = true;
            }
            if time.is_some_and(|t| t >= self.duration) { self.playback = None; }
            // Playing into the edge of what was written: read on from the newer extent, or
            // wait at the edge when nothing more has been written.
            if let (Some(t), Some(edge)) = (time, self.review_live.as_ref().map(|l| l.end_s))
                && !self.review_pending && t >= edge - 0.5 / self.review_fps
            {
                if self.live_grew() { self.open_live(); self.review_seek(t); self.playback = Some((Instant::now(), t)); }
                else { self.playback = None; }
            }
        }
        if self.review.is_none() && let Some((started, position)) = self.playback {
            let time = position + started.elapsed().as_secs_f64();
            if let Some(last) = self.frames.back() {
                let finished = time >= last.output_time;
                let index = self.frame_at(time);
                if self.current().is_none_or(|f| f.count != self.frames[index].count) {
                    self.show_frame(index);
                }
                if finished { self.playback = None; }
            }
        }
        if self.dirty && self.open {
            if let Some(f) = self.current() {
                uploads.push(Upload {
                    idx: slot,
                    w: f.dims[0],
                    h: f.dims[1],
                    buf: f.pixels.clone(),
                });
            }
            self.dirty = false;
        }
    }
    fn current(&self) -> Option<&Rendered> {
        if self.following {
            self.frames.get(self.selected)
        } else {
            self.held
                .as_ref()
                .or_else(|| self.frames.get(self.selected))
        }
    }
    pub fn playing(&self) -> bool {
        self.open && self.playback.is_some()
    }

    fn frame_time(frame: &Rendered) -> f64 {
        (frame.output_time - frame.frame_duration).max(0.)
    }

    fn frame_at(&self, time: f64) -> usize {
        self.frames.partition_point(|frame| Self::frame_time(frame) <= time)
            .saturating_sub(1)
    }

    fn show_frame(&mut self, index: usize) {
        self.selected = index;
        if let Some(frame) = self.frames.get(index) {
            self.held = Some(frame.clone());
            self.seek = Some(frame.source_pts);
            self.dirty = true;
        }
    }

    fn toggle_playback(&mut self) {
        if self.playback.take().is_some() || self.frames.is_empty() { return; }
        let last = self.frames.back().unwrap();
        let index = match self.current() {
            Some(frame) if frame.count < last.count => self.frame_at(Self::frame_time(frame)),
            _ => 0,
        };
        self.following = false;
        self.show_frame(index);
        self.playback = Some((Instant::now(), Self::frame_time(&self.frames[index])));
    }

    fn step_preview(&mut self, forward: bool) {
        if self.review.is_some() {
            let time = self.current().map_or(0., Self::frame_time);
            let target = self.review.as_ref().and_then(|player| player.animation_frame_time(time, if forward { 1 } else { -1 }))
                .unwrap_or_else(|| time + if forward { 0.5 / self.review_fps } else { -1.5 / self.review_fps });
            self.review_seek(target);
            return;
        }
        let Some(frame) = self.current() else { return; };
        let index = self.frames.partition_point(|f| f.count < frame.count);
        let cached = self.frames.get(index).is_some_and(|f| f.count == frame.count);
        let index = if forward {
            (index + usize::from(cached)).min(self.frames.len() - 1)
        } else {
            index.saturating_sub(1)
        };
        self.following = false;
        self.playback = None;
        self.show_frame(index);
    }

    pub fn dropdown_open(&self) -> bool { self.open && self.dropdown.is_some() }

    fn dropdown_bounds(&self, viewport: PageViewport) -> Option<RectPx> {
        let menu = self.dropdown.as_ref()?;
        Some(menu.bounds(menu.target.field(&self.settings(self.layout(viewport))), viewport.size))
    }

    pub fn dropdown_hover(&mut self, viewport: PageViewport, x: f32, y: f32) {
        if let Some(bounds) = self.dropdown_bounds(viewport) {
            let menu = self.dropdown.as_mut().unwrap();
            if let Some(i) = menu.row_at(bounds, x, y) { menu.focus = i; }
        }
    }

    pub fn dropdown_click(&mut self, viewport: PageViewport, x: f32, y: f32) {
        let Some(bounds) = self.dropdown_bounds(viewport) else { return };
        let menu = self.dropdown.take().unwrap();
        if let Some(i) = menu.row_at(bounds, x, y) {
            self.choose(menu.target, i);
        }
    }

    fn choose(&mut self, target: Selector, index: usize) {
        let action = target.choices()[index].1;
        if self.enabled(action) { self.apply(action); }
    }

    fn selected_choice(&self, target: Selector) -> usize {
        let current = match target {
            Selector::Codec if self.lossless => Action::Lossless,
            Selector::Codec => Action::Preset(self.prores),
            Selector::Container => Action::Container(self.container),
        };
        target.choices().iter().position(|&(_, action)| action == current).unwrap()
    }

    pub fn enter(&mut self) {
        self.dropdown = None;
        self.open = true;
        self.dirty = true;
    }
    pub fn key(&mut self, k: Key) -> bool {
        if let Some(mut menu) = self.dropdown.take() {
            match k {
                Key::Enter | Key::Space => self.choose(menu.target, menu.focus),
                Key::Escape | Key::Tab => {}
                _ => {
                    if matches!(k, Key::Up | Key::Down) {
                        let previous = menu.focus;
                        loop {
                            let at = menu.focus;
                            menu.step(k == Key::Down);
                            if self.enabled(menu.target.choices()[menu.focus].1) { break; }
                            if menu.focus == at { menu.focus = previous; break; }
                        }
                    }
                    self.dropdown = Some(menu);
                }
            }
            return true;
        }
        if self.editing_filename() {
            match k {
                Key::Escape => { self.bitrate_edit = None; self.filename_edit = None; self.filename_cursor = Cursor::default(); }
                Key::Enter | Key::Tab => { self.finish_filename(); }
                Key::Backspace => { self.edit_text(Edit::Backspace); }
                Key::Left => { self.edit_text(Edit::Left); }
                Key::Right => { self.edit_text(Edit::Right); }
                Key::Char(c) => { self.text_input(&c.to_string()); }
                Key::Space => { self.text_input(" "); }
                _ => {}
            }
            return true;
        }
        match k {
            Key::Tab => {
                self.original = !self.original;
                true
            }
            Key::Space => { self.apply(Action::Play); true }
            Key::PreviousKeyframe | Key::NextKeyframe => { self.apply(Action::Keyframe(k == Key::NextKeyframe)); true }
            Key::Left | Key::Right => { self.apply(Action::Step(k == Key::Right)); true }
            _ => false,
        }
    }
    fn enabled(&self, action: Action) -> bool {
        match action {
            Action::Play | Action::Step(_) | Action::Keyframe(_) => !self.frames.is_empty(),
            Action::Lossless => self.source_status.reason().is_none(),
            Action::ClearQueue => self.clearable() > 0,
            Action::Container(Container::Mp4) => !self.prores || self.lossless,
            _ => true,
        }
    }

    fn control(&self, rect: RectPx, label: &'static str, selected: bool, action: Action) -> ExportControl {
        ExportControl { rect, label, selected, action, enabled: self.enabled(action) }
    }

    fn sidebar_actions(&self, l: Layout) -> Vec<ExportControl> {
        let settings = self.settings(l);
        let mut actions = Vec::new();
        for selector in [Selector::Codec, Selector::Container] {
            if selector == Selector::Codec && self.container == Container::Webp { continue; }
            let label = selector.choices()[self.selected_choice(selector)].0;
            actions.push(self.control(selector.field(&settings), label, false, Action::Selector(selector)));
        }
        actions.extend([
            self.control(settings.grip, "Toggle export queue", false, Action::ToggleQueue),
            self.control(settings.filename, "", self.filename_edit.is_some(), Action::EditFilename),
            self.control(RectPx { w: 38., ..settings.directory }, "Change directory", false, Action::ChooseDirectory),
            self.control(RectPx { x: settings.directory.x + 38., w: settings.directory.w - 38., ..settings.directory }, "", false, Action::RevealDirectory),
            self.control(settings.export, "Export", false, Action::Export),
        ]);
        let jobs = self.history.len() + usize::from(self.record.is_some());
        if jobs > 0 && settings.queue.h >= crate::app::SECTION_HEAD_H {
            let head = settings.queue;
            actions.push(self.control(crate::app::sidebar_clear(head.x, head.y + crate::app::SECTION_HEAD_H / 2., head.w, jobs),
                "Clear finished exports", false, Action::ClearQueue));
        }
        let queue = crate::app::sidebar_section_body(self.queue_rect(l));
        // A short window's queue still holds one row, at the compact height.
        let (height, pitch, pad) = if queue.h >= QUEUE_ROW + 12. { (QUEUE_ROW, QUEUE_PITCH, 6.) } else { (34., 38., 4.) };
        for (row, index) in (0..self.history.len() + usize::from(self.record.is_some())).rev().skip(self.queue_scroll).enumerate() {
            let rect = RectPx { x: queue.x + 6., y: queue.y + pad + row as f32 * pitch, w: queue.w - 12., h: height };
            if rect.y + rect.h > queue.y + queue.h { break; }
            actions.push(self.control(rect, "", index == self.history.len(), Action::OpenExport(index)));
        }
        actions
    }

    fn actions(&self, viewport: PageViewport) -> Vec<ExportControl> {
        let l = self.layout(viewport);
        let mut actions = if !viewport.panel_visible() { Vec::new() } else { self.sidebar_actions(l) };
        let bar = l.canvas.button_bar.unwrap();
        actions.push(self.control(bar.trailing_shortcut(148.), "Export", false, Action::Export));
        for (i, (label, action)) in [("Previous frame", Action::Step(false)),
            ("Play / pause", Action::Play), ("Next frame", Action::Step(true))].into_iter().enumerate() {
            let rect = RectPx { x: l.transport.x + 14. + i as f32 * 38., y: l.transport.y + 13., w: 34., h: 34. };
            actions.push(self.control(rect, label, false, action));
        }
        actions.push(self.control(l.follow(), "Follow latest frame", self.following, Action::Follow));
        if l.log.h > 0. {
            actions.push(self.control(RenderLog::close_rect(l.log), "Close log", false, Action::CloseLog));
            if !self.log.lines.is_empty() {
                actions.push(self.control(RenderLog::copy_rect(l.log, true), "Copy log", false, Action::CopyLog));
            }
        }
        if self.record.is_none() { return actions; }
        let card = l.job_card();
        let job_button = RectPx {
            x: card.x + card.w - 146.,
            y: card.y + if card.h < 110. { 4. } else { 20. },
            w: 130.,
            h: if card.h < 110. { 30. } else { 38. },
        };
        if let Some(job) = &self.job {
            // Pause where the job can wait, and Cancel beside it.
            let cancel = if job.launch.is_some() || !job.pause.queued_only {
                let (label, action) = if self.paused_at().is_some() {
                    ("Resume", Action::Resume)
                } else {
                    ("Pause", Action::Pause)
                };
                actions.push(self.control(job_button, label, false, action));
                RectPx { x: job_button.x - 138., ..job_button }
            } else { job_button };
            actions.push(self.control(cancel, "Cancel", false, Action::Cancel));
        } else if self.path.is_some() {
            actions.push(self.control(RectPx { x: job_button.x - 138., ..job_button },
                "Open as source", false, Action::OpenAsSource));
            actions.push(self.control(job_button, "Reveal output", false, Action::Reveal));
        }
        actions
    }

    pub(crate) fn text_field_at(&self, viewport: PageViewport, x: f32, y: f32) -> bool {
        !self.dropdown_open() && viewport.panel_visible() && hit(self.settings(self.layout(viewport)).filename, x, y)
    }

    pub fn click(&self, viewport: PageViewport, x: f32, y: f32) -> Option<Action> {
        let l = self.layout(viewport);
        if hit(
            RectPx {
                y: l.seek.y - 12.,
                h: 26.,
                ..l.seek
            },
            x,
            y,
        ) {
            return Some(Action::Seek(
                ((x - l.seek.x) / l.seek.w).clamp(0., 1.) as f64
            ));
        }
        self.actions(viewport)
            .into_iter()
            .find(|control| control.enabled && hit(control.rect, x, y))
            .map(|control| control.action)
    }
    pub fn apply(&mut self, a: Action) -> Option<PathBuf> {
        if !matches!(a, Action::EditFilename) && !self.finish_filename() { return None; }
        if matches!(a, Action::Play | Action::Step(_) | Action::Keyframe(_) | Action::Seek(_)) {
            self.prepare_live();
            // While an export runs the transport plays what it has written, never the live
            // preview's short in-memory tail; before the first cluster there is nothing yet.
            if self.job.is_some() && self.review.is_none() { return None; }
        }
        match a {
            Action::Selector(target) => {
                let labels = target.choices().iter().map(|&(name, _)| name.to_owned()).collect();
                self.dropdown = Some(crate::dropdown::Dropdown::new(target, labels, Some(self.selected_choice(target))));
            }
            Action::CloseLog => self.log.shown = false,
            Action::CopyLog => self.log.copy(),
            Action::ToggleQueue => self.queue_fold.toggle(),
            Action::ClearQueue => self.clear_queue(),
            Action::OpenExport(index) => {
                if index < self.history.len() {
                    let mut page = self.history.remove(index);
                    self.swap_preview(&mut page);
                    if page.record.is_some() || page.busy() { self.history.insert(index, page); }
                }
                self.original = false;
                self.dirty = true;
                self.open_output();
            }
            Action::EditFilename => {
                if self.filename_edit.is_none() {
                    self.filename_edit = Some(self.destination_name());
                    self.filename_cursor = Cursor::default();
                }
            }
            Action::Preset(p) => {
                self.lossless = false;
                self.prores = p;
                if p && self.container == Container::Mp4 {
                    self.container = Container::Mov;
                }
            }
            Action::Lossless if self.source_status.reason().is_none() => {
                self.lossless = true;
                self.prores = false;
            }
            Action::Container(container) => {
                if container == Container::Mp4 && self.prores && !self.lossless {
                    self.status = "ProRes requires MOV or MKV.".into();
                } else {
                    self.container = container;
                }
            }
            Action::ChooseDirectory => {
                if let Some(dir) = crate::open::export_directory(self.directory().as_deref()) {
                    self.destination = Some(dir.join(self.destination_name()));
                }
            }
            Action::Keyframe(forward) => {
                if let Some(player) = &self.review {
                    let time = self.current().map_or(0., Self::frame_time);
                    player.seek_biased((time + if forward { 0.5/self.review_fps } else { -0.5/self.review_fps }).max(0.),false,forward);
                    self.review_pending = true; self.playback = None;
                } else if !self.frames.is_empty() {
                    // Live previews are unencoded frames; their available boundaries are the navigation anchors.
                    self.following=false; self.playback=None;
                    self.show_frame(if forward { self.frames.len()-1 } else { 0 });
                }
            }
            Action::Pause => {
                if let Some(job) = &self.job { job.pause.pause(); }
            }
            Action::Cancel => self.cancel(),
            Action::Resume => {
                if let Some(job) = &self.job
                    && let Some(paused_at) = job.pause.resume()
                    && job.launch.is_none() {
                    self.started += paused_at.elapsed();
                }
            }
            Action::Play => self.toggle_playback(),
            Action::Step(forward) => self.step_preview(forward),
            Action::Follow if self.review_live.is_some() => {
                self.close_live();
                self.following = true;
            }
            Action::Follow => {
                self.playback = None;
                self.following = !self.following;
                self.show_frame(self.frames.len().saturating_sub(1));
            }
            Action::Seek(fraction) if self.review.is_some() => self.review_seek(fraction * self.duration),
            Action::Seek(fraction) if !self.frames.is_empty() => {
                self.following = false;
                self.playback = None;
                self.show_frame(self.frame_at(fraction * self.duration));
            }
            Action::RevealDirectory => return self.directory(),
            Action::Reveal | Action::OpenAsSource => return self.path.clone(),
            _ => {}
        }
        None
    }
    pub(crate) fn canvas(&self,viewport: PageViewport,show_ui:bool) -> Canvas {
        let vp = viewport.size;
        if show_ui { return self.layout(viewport).canvas; }
        // Fullscreen while an export runs: the log has part of the window.
        let full = RectPx{x:0.,y:0.,w:vp.0,h:vp.1};
        Canvas::new(self.shown_dims().and_then(|dims| self.fullscreen_split(vp, dims)).map_or(full, |(area, _)| area))
    }
    pub(crate) fn display_dims(&self, info:&VideoInfo)->(u32,u32) {
        self.current().filter(|_| !self.original).map_or((info.width,info.height),|f|(f.dims[0],f.dims[1]))
    }
    pub(crate) fn base_rect(&self,viewport: PageViewport,show_ui:bool,info:&VideoInfo)->RectPx {
        let vp = viewport.size;
        self.canvas(viewport,show_ui).fit_inset(self.display_dims(info),if !show_ui {0.}else if vp.0<900. {16.}else{24.})
    }
    fn draw_sidebar(&self, items: &mut Vec<Item>, l: Layout, source: usize, info: &VideoInfo) {
        let settings = self.settings(l);
        let dim = hex_color(0xc6c8c0);
        let ink = hex_color(0xf4f3ed);
        // The clip card and its rule, as the Process sidebar leads with them.
        let name = info.path.file_name().unwrap_or_default().to_string_lossy();
        crate::processor_gui::draw_source_summary(items, RectPx { x: l.sidebar.x - SIDEBAR_PAD,
            w: l.sidebar.w + 2. * SIDEBAR_PAD, ..l.sidebar }, source, [info.width, info.height], &name, info.fps, &info.codec, self.source_status);
        let panel = settings.panel;
        crate::app::sidebar_heading(items, panel.x, panel.y - 18., panel.w, "Export Settings", None);
        crate::app::draw_sidebar_panel(items, panel);
        for (title, y) in [("Codec", settings.codec), ("Container", settings.container),
            ("Directory", settings.directory.y), ("Filename", settings.filename.y)] {
            export_label(items, RectPx { x: settings.x, y: y - 14., w: settings.width, h: 12. },
                title, 10., dim, true, Align::Left);
        }
        if self.container == Container::Webp {
            export_label(items, RectPx { x: settings.x, y: settings.codec, w: settings.width, h: 21. },
                "Lossless · Loop forever", 10., ink, false, Align::Left);
        }
        for (r, focused) in [(settings.directory, false), (settings.filename, self.filename_edit.is_some())] {
            items.push(Item::Rect(RectItem { radius: 7., border_w: 1.,
                border_color: hex_color(if focused { crate::app::SOURCE_RING } else { 0x505050 }),
                ..RectItem::new(r, hex_color(0x191919)) }));
        }
        export_label(items,RectPx{x:settings.directory.x+50.,w:settings.directory.w-60.,..settings.directory},
            &self.directory().map(|p|p.display().to_string()).unwrap_or_default(),11.,ink,true,Align::Left);
        let queue = settings.queue;
        if queue.h <= 0. { return; }
        items.push(Item::Clip(Some(queue)));
        let jobs = self.history.len() + usize::from(self.record.is_some());
        let body = crate::app::sidebar_section_body(queue);
        crate::app::draw_sidebar_panel(items, body);
        if jobs == 0 && body.h > 0. {
            items.push(Item::Clip(Some(body)));
            items.push(Item::Text(crate::render::TextItem { regular: true, wrap: Some(body.w - 32.),
                ..crate::render::TextItem::new(body.x + 16., body.y + 20., 11., crate::app::WORKSPACE_DIM,
                    "Exports appear here when you start a job.") }));
            items.push(Item::Clip(None));
        }
        items.push(Item::Clip(Some(queue)));
        crate::app::sidebar_heading_reserving(items, queue.x, queue.y + crate::app::SECTION_HEAD_H / 2., queue.w, "Export Queue", Some(jobs),
            if jobs > 0 { crate::app::SIDEBAR_CLEAR_RESERVE } else { 0. });
        items.push(Item::Clip(None));
    }

    fn draw_job_card(&self, items: &mut Vec<Item>, l: Layout, done: f64, elapsed: f64) {
        let ink = hex_color(0xf4f3ed);
        let dim = hex_color(0xc6c8c0);
        let card=l.job_card();
        items.push(Item::Shape(figleaf::Shape::rect(figleaf::Rect::new(card.x,card.y,card.w,card.h)).radius(8.)
            .fill(hex_color(0x171717)).stroke(3.,hex_color(0x323232),figleaf::StrokeAlign::Inside)));
        let queued=self.job.as_ref().is_some_and(|j|j.launch.is_some());
        let paused = self.paused_at().is_some();
        let title=if paused { "Paused".into() } else if queued { "Queued".into() } else if self.busy() {
            if self.export_lossless { "Copying packets…".into() } else if self.count==0 && done<=0. { "Preparing export…".into() }
            else { format!("Rendering & encoding   {:.0}%",done*100.) }
        } else if self.path.is_some() && self.has_warnings() { "Exported with warnings".into() } else if self.path.is_some() { "Export complete".into() } else { self.status.clone() };
        let subtitle=if paused { "Resume to continue this export".into() } else if self.busy() && !queued && done>0. && done<1. {
            format!("About {} remaining",remaining(elapsed*(1.-done)/done))
        } else if queued { "Waiting for the previous export".into() }
        else if self.busy() { "Waiting for progress…".into() }
        else { self.record.as_ref().map(|p|p.display().to_string()).unwrap_or_default() };
        let text_w=card.w-if self.path.is_some() { 300. } else if self.busy() { 184. } else { 40. };
        export_label(items,RectPx{x:card.x+20.,y:card.y+if card.h<110.{4.}else{14.},w:text_w,h:26.},&title,if card.h<110.{14.}else{18.},ink,false,Align::Left);
        if card.h>=110. {
            export_label(items,RectPx{x:card.x+20.,y:card.y+42.,w:text_w,h:20.},&subtitle,13.,dim,false,Align::Left);
        }
        let progress = l.job_progress();
        let progress_radius = progress.h / 2.;
        surface(items, progress, 0x343434, progress_radius);
        let fill_width = progress.w * if self.path.is_some() { 1. } else { done as f32 };
        if fill_width > 0. {
            items.push(Item::Clip(Some(RectPx { w: fill_width, ..progress })));
            surface(items, progress, 0xff8800, progress_radius);
            items.push(Item::Clip(None));
        }
        // Frame steps contribute to `done` above; keep their local detail in
        // the footer instead of drawing a bar that restarts for every frame.
        let stats_y=card.y+card.h-24.;
        let third=(card.w-40.)/3.;
        for (i,text,align) in [(0,format!("{} of {} processed",duration_label(self.rendered_time),duration_label(self.duration)),Align::Left),
            (1,format!("{:.1} fps",self.count as f64/elapsed.max(0.001)),Align::Center),
            (2,format!("{} elapsed",remaining(elapsed)),Align::Right)] {
            export_label(items,RectPx{x:card.x+20.+i as f32*third,y:stats_y,w:third,h:20.},&text,if card.w<600.{9.}else{12.},dim,false,align);
        }
    }

    // Keep the explicit geometry/pipeline inputs at this boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        items: &mut Vec<Item>,
        viewport: PageViewport,
        source: usize,
        slot: usize,
        info: &VideoInfo,
        cursor: (f32, f32),
        shown_pts: f64,
        show_ui: bool,
        view: (f32,(f32,f32)),
    ) {
        let vp = viewport.size;
        let cursor = (!self.dropdown_open()).then_some(cursor);
        if !show_ui {
            let f = self.current();
            let dims = f
                .filter(|_| !self.original)
                .map_or((info.width, info.height), |f| (f.dims[0], f.dims[1]));
            let idx = if f.is_some() && !self.original {
                slot
            } else {
                source
            };
            let full = RectPx {
                x: 0.,
                y: 0.,
                w: vp.0,
                h: vp.1,
            };
            items.push(Item::Rect(RectItem::new(full, hex_color(0x0c0d0d))));
            // While the export runs its log takes the black bars' place.
            let split = self.fullscreen_split(vp, dims);
            let r = split.map_or(full, |(area, _)| area);
            if let Some((_, panel)) = split {
                // Fullscreen takes no presses here: no Copy button.
                self.log.draw(items, panel, cursor, &crate::render_log::Head { copyable: false, ..self.log_head(false) }, None);
                items.push(Item::Clip(Some(r)));
            }
            if !self.original
                || f.is_none_or(|f| (f.source_pts - shown_pts).abs() <= 0.51 / info.fps.max(1.))
            {
                let picture = crate::canvas::zoomed(crate::canvas::fit_rect(dims, r), view.0, view.1);
                items.push(Item::Video {
                    a: idx,
                    b: idx,
                    r: picture,
                    uv: [0., 0., 1., 1.],
                    mode: VideoMode::Tex,
                    p0: 0.,
                    p1: 0.,
                });
                let (role, encode_reason, fps, file) = if let Some(frame) = f.filter(|_| !self.original) {
                    if self.review.is_some() {
                        ("EXPORT", self.export_encode_reason, self.review_fps, self.path.as_deref().map(|path| (path, self.review_codec.as_str())))
                    } else {
                        ("PREVIEW", self.export_encode_reason, 1. / frame.frame_duration, None)
                    }
                } else { ("SOURCE", self.source_status.reason(), info.fps, Some((info.path.as_path(), info.codec.as_str()))) };
                items.push(crate::processor_gui::format_badges(
                    crate::processor_gui::fullscreen_badge_bounds(r, picture, 0),
                    None, role.into(), encode_reason, [dims.0, dims.1], fps, file));
            }
            if split.is_some() { items.push(Item::Clip(None)); }
            return;
        }
        let l = self.layout(viewport);
        let ink = hex_color(0xf4f3ed);
        let dim = hex_color(0xc6c8c0);
        surface(items,l.transport,0x000000,0.);
        let current = self.current();
        let idx = if current.is_some() && !self.original { slot } else { source };
        let picture = crate::canvas::zoomed(self.base_rect(viewport,show_ui,info),view.0,view.1);
        l.canvas.draw(items, true, |items| {
            if self.original && current.is_some_and(|f| (f.source_pts-shown_pts).abs()>0.51/info.fps.max(1.)) {
                export_label(items,l.video,"Seeking matching original…",12.,dim,false,Align::Center);
            } else {
                CanvasVideo::source(idx, picture).draw(items, true);
            }
        });
        if viewport.panel_visible() { self.draw_sidebar(items, l, source, info); }
        let done=if self.busy() {self.total_fraction()} else {(self.rendered_time/self.duration.max(0.001)).clamp(0.,1.)};
        let elapsed=if self.busy() {self.active_elapsed()}else{self.elapsed};
        if self.record.is_some() {
            self.draw_job_card(items, l, done, elapsed);
        }
        if l.log.h > 0. { self.log.draw(items, l.log, cursor, &self.log_head(true), None); }
        let time = current.map_or_else(|| crate::cut::output_time(&self.keeps, shown_pts), Self::frame_time);
        let duration = if self.record.is_some() { self.duration } else { crate::cut::output_duration(&self.keeps, info.duration) };
        let x = l.seek.x + l.seek.w + 14.;
        let readout = RectPx { x, y: l.transport.y + 14., w: l.follow().x - x, h: 16. };
        let clock = format!("{} / {}", crate::app::fmt_time(time), crate::app::fmt_time(duration));
        export_label(items, readout, &clock, 11.5, ink, false, Align::Left);
        let frame = (time * current.map_or(info.fps, |f| 1. / f.frame_duration)).round() as u64;
        export_label(items, RectPx { y: readout.y + 14., ..readout }, &format!("frame {frame} · 1.00×"), 10., dim, false, Align::Left);
        let fraction = (time / duration.max(0.001)).clamp(0., 1.) as f32;
        surface(items, l.seek, 0x646464, 2.);
        // While an export runs, the part already written (what the transport can play).
        if self.path.is_none() && let Some(live) = self.live_extent() {
            let written = (live.end_s / duration.max(0.001)).clamp(0., 1.) as f32;
            surface(items, RectPx { w: l.seek.w * written, ..l.seek }, 0x9a9a9a, 2.);
        }
        surface(items, RectPx { w: l.seek.w * fraction, ..l.seek }, 0x1580de, 2.);
        surface(items, RectPx { x: l.seek.x + l.seek.w * fraction - 6., y: l.seek.y - 4., w: 12., h: 12. }, 0x1580de, 6.);
        crate::app::footer_bar(items, vp);
        self.draw_controls(items, viewport, cursor, self.actions(viewport));
    }

    pub(crate) fn draw_rail_overlay(&self, items: &mut Vec<Item>, viewport: PageViewport, source: usize, info: &VideoInfo, cursor: (f32, f32)) {
        let l = self.layout(viewport);
        self.draw_sidebar(items, l, source, info);
        self.draw_controls(items, viewport, (!self.dropdown_open()).then_some(cursor), self.sidebar_actions(l));
    }

    fn draw_controls(&self, items: &mut Vec<Item>, viewport: PageViewport, cursor: Option<(f32, f32)>, controls: Vec<ExportControl>) {
        use crate::render::{TextItem, VAlign};
        let l = self.layout(viewport);
        let ink = hex_color(0xf4f3ed);
        for ExportControl { rect: r, label: t, selected, action: a, enabled } in controls {
            let hovered = enabled && cursor.is_some_and(|(x, y)| hit(r, x, y));
            let disabled = !enabled;
            match a {
                Action::Selector(target) => {
                    items.push(Item::Rect(RectItem { radius: 4., border_w: 1., border_color: hex_color(0x303234),
                        ..RectItem::new(r, hex_color(if hovered { 0x1a1a1a } else { 0x0a0a0a })) }));
                    let label = crate::dropdown::trigger(items, r, self.dropdown.as_ref().is_some_and(|m| m.target == target));
                    export_label(items, label, t, 11., ink, false, Align::Center);
                }
                Action::ChooseDirectory=>{
                    items.push(Item::Shape(figleaf::Shape::rect(figleaf::Rect::new(r.x,r.y,r.w,r.h)).radii([7.,0.,0.,7.]).fill(hex_color(if hovered{0x484948}else{0x343534}))));
                    items.push(Item::FrameIcon{x:r.x+(r.w-20.)/2.,y:r.y+(r.h-20.)/2.,index:6});
                }
                Action::RevealDirectory=>{},
                Action::Export if r.x < l.video.x => {
                    items.push(Item::Shape(figleaf::Shape::rect(figleaf::Rect::new(r.x, r.y, r.w, r.h))
                        .radius(7.).fill(hex_color(if hovered { 0x242424 } else { 0x050505 }))
                        .stroke(1., hex_color(0x656565), figleaf::StrokeAlign::Inside)));
                    export_label(items, r, t, 11., if hovered { ink } else { hex_color(0x919191) }, true, Align::Center);
                }
                Action::Export => ButtonBar::action(items, r, BarAction::StartExport, t, hovered, disabled),
                Action::Pause|Action::Resume|Action::Reveal|Action::OpenAsSource|Action::Cancel=>{
                    ButtonBar::primary(items,r,t,hovered,false);
                }
                // Drawn with its pane.
                Action::CloseLog|Action::CopyLog=>{},
                Action::Follow=>{
                    if r.w > 46. { export_label(items,RectPx{w:r.w-48.,..r},t,12.,ink,false,Align::Right); }
                    let switch=RectPx{x:r.x+r.w-32.,y:r.y+9.,w:32.,h:16.};
                    items.push(Item::Shape(figleaf::Shape::rect(figleaf::Rect::new(switch.x,switch.y,switch.w,switch.h)).radius(8.).fill(hex_color(if selected{0xff9d00}else{0x414141})).stroke(1.,ink,figleaf::StrokeAlign::Inside)));
                    surface(items,RectPx{x:switch.x+if selected{18.}else{2.},y:switch.y+2.,w:12.,h:12.},0xf4f3ed,6.);
                }
                Action::Play|Action::Step(_)|Action::Keyframe(_)=>{
                    let index=match a {Action::Keyframe(false)=>7,Action::Step(false)=>8,Action::Play=>9,Action::Step(true)=>10,_=>11};
                    if hovered&&!disabled {surface(items,r,0x303030,6.);}
                    items.push(Item::PaintedFrameIcon { x: r.x, y: r.y + if a == Action::Play { 0. } else { 5. },
                        index, tint: None, opacity: if disabled { 0.35 } else { 1. } });
                    if self.playing() && a==Action::Play {
                        surface(items,r,0x168be0,17.);
                        for x in [r.x+12.,r.x+20.] {surface(items,RectPx{x,y:r.y+10.,w:3.,h:14.},0xffffff,0.);}
                    }
                }
                Action::EditFilename=>{
                    let value=self.filename_edit.clone().unwrap_or_else(||self.destination_name());
                    items.push(Item::Text(TextItem{regular:true,valign:VAlign::Middle,max_width:Some(r.w-24.),
                        ..TextItem::new(r.x+12.,r.y+r.h/2.,11.,ink,value)}));
                    if self.filename_edit.is_some() && let Some(Item::Text(text)) = items.last_mut() { self.filename_cursor.show(text); }
                }
                Action::ToggleQueue => crate::app::draw_rail_grip(items, r, r.w, hovered),
                Action::ClearQueue => crate::app::draw_sidebar_clear(items, r, "Clear", hovered, enabled),
                Action::OpenExport(index)=>{
                    let page = self.history.get(index).unwrap_or(self);
                    let name = page.record.as_deref().and_then(|p| p.file_name())
                        .map_or_else(|| "Export".into(), |name| name.to_string_lossy());
                    // A render row, as the Process page draws them: near-black
                    // ground, orange ring on the one shown, a state bar down
                    // the left edge, the file then where the job stands.
                    let progress = page.total_fraction() as f32;
                    let queued = page.job.as_ref().is_some_and(|job| job.launch.is_some());
                    let running = page.busy() && !queued && page.paused_at().is_none();
                    let took = if page.busy() { page.active_elapsed() } else { page.elapsed };
                    let (state, accent) = if page.paused_at().is_some() {
                        (format!("Paused · {:.0}%", (progress * 100.).floor()), 0xa4a7ad)
                    } else if queued {
                        ("Queued".into(), 0x6b6e73)
                    } else if running {
                        let left = if progress > 0. && progress < 1. {
                            format!(" · ~{} left", remaining(took * (1. - progress as f64) / progress as f64))
                        } else { String::new() };
                        (format!("Rendering… {:.0}%{left}", (progress * 100.).floor()), crate::render_log::AMBER)
                    } else if page.path.is_some() && page.has_warnings() {
                        (format!("Completed with warnings · {}", remaining(took)), crate::render_log::AMBER)
                    } else if page.path.is_some() {
                        (format!("Completed · {}", remaining(took)), crate::render_log::GREEN)
                    } else if page.failed {
                        ("Failed".into(), 0xff5a5f)
                    } else {
                        ("Stopped".into(), 0x6b6e73)
                    };
                    items.push(Item::Rect(RectItem { radius: 8., border_w: if selected { 2. } else { 0. },
                        border_color: hex_color(crate::app::SOURCE_RING),
                        ..RectItem::new(r, hex_color(if hovered && !selected { 0x0c0c0c } else { 0x030303 })) }));
                    // The bar breathes while the job renders.
                    let pulse = if running { 0.55 + 0.45 * (self.started.elapsed().as_secs_f32() * 3.).sin().abs() } else { 1. };
                    let bar = hex_color(accent);
                    items.push(Item::Rect(RectItem { radius: 2.,
                        ..RectItem::new(RectPx { x: r.x + 7., y: r.y + 8., w: 4., h: r.h - 16. }, [bar[0], bar[1], bar[2], pulse]) }));
                    let tx = r.x + 19.;
                    let width = (r.w - 27.).max(1.);
                    items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle, max_width: Some(width),
                        ..TextItem::new(tx, r.y + r.h * 0.32, 11., hex_color(if selected || hovered { 0xe6e6e6 } else { 0xc0c0c0 }), name.as_ref()) }));
                    items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle, max_width: Some(width),
                        ..TextItem::new(tx, r.y + r.h * 0.68, 10., if running { bar } else { hex_color(0x8a8d92) }, state) }));
                    if page.busy() && !queued {
                        let track = RectPx { x: tx, y: r.y + r.h - 5., w: width, h: 3. };
                        items.push(Item::Rect(RectItem { radius: 1.5, ..RectItem::new(track, hex_color(0x303235)) }));
                        if progress > 0. {
                            items.push(Item::Rect(RectItem { radius: 1.5,
                                ..RectItem::new(RectPx { w: track.w * progress.min(1.), ..track }, bar) }));
                        }
                    }
                }
                _=>{
                    let border=hex_color(if selected{0xff8d28}else if disabled{0x393939}else{0x666666});
                    items.push(Item::Shape(figleaf::Shape::rect(figleaf::Rect::new(r.x,r.y,r.w,r.h)).radius(5.).fill(hex_color(if hovered&&!disabled{0x242424}else{0x050505})).stroke(if selected{2.}else{1.},border,figleaf::StrokeAlign::Inside)));
                    export_label(items,r,t,10.,if disabled{hex_color(0x686868)}else{ink},true,Align::Center);
                }
            }
        }

        if let (Some(menu), Some(bounds)) = (&self.dropdown, self.dropdown_bounds(viewport)) {
            menu.draw(items, bounds, |i| self.enabled(menu.target.choices()[i].1));
        }

    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abner_processor_api::{Descriptor, Factory, Frame, Progress, Session};
    struct Red;
    struct RedSession {
        next_time: Option<(i64, [u32; 2])>,
        double: bool,
        dims: [usize; 2],
        cancel: Cancellation,
        reporter: Option<abner_processor_api::ProgressReporter>,
    }
    impl Factory for Red {
        fn descriptor(&self) -> Descriptor {
            Descriptor {
                id: "test.red".into(),
                name: "Red".into(),
                settings_schema: serde_json::json!({}),
                presets: vec![],
            }
        }
        // A stage that changes the rate declares it; export takes the frame
        // length from the declaration, not from the first frame out.
        fn output_rate(&self, settings: &serde_json::Value, input: abner_processor_api::Rate)
            -> Result<abner_processor_api::Rate, String> {
            Ok(if settings["double"].as_bool().unwrap_or(false) { [input[0] * 2, input[1]] } else { input })
        }
        fn create(
            &self,
            w: usize,
            h: usize,
            settings: &serde_json::Value,
        ) -> Result<Box<dyn Session>, String> {
            Ok(Box::new(RedSession {
                next_time: None,
                double: settings["double"].as_bool().unwrap_or(false),
                dims: [w, h],
                cancel: Cancellation::default(),
                reporter: None,
            }))
        }
    }
    struct Unsupported(bool);
    impl Factory for Unsupported {
        fn descriptor(&self) -> Descriptor {
            let mut d = Red.descriptor();
            d.id = "test.unsupported".into();
            d
        }
        fn capabilities(&self) -> abner_processor_api::Capabilities {
            use abner_processor_api::{Capabilities, InputRequirement, Role};
            if self.0 { Capabilities { role: Role::Generator, input: InputRequirement::IndependentFrame } }
            else { Capabilities { role: Role::Processor, input: InputRequirement::WholeClip } }
        }
        fn create(&self, _: usize, _: usize, _: &serde_json::Value) -> Result<Box<dyn Session>, String> {
            panic!("unsupported export capability must be rejected before creating a session")
        }
    }
    impl Session for RedSession {
        fn set_progress_reporter(&mut self, reporter: abner_processor_api::ProgressReporter) {
            self.reporter = Some(reporter);
        }
        fn process(&mut self, mut f: Frame) -> Result<Vec<Frame>, String> {
            if let Some(report) = &self.reporter {
                report(Progress { phase: "painting".into(), completed: 1, total: Some(2) });
            }
            if self
                .next_time
                .is_some_and(|next| next != (f.pts, f.time_base))
            {
                return Err("non-contiguous timing; create a new session at cuts or seeks".into());
            }
            self.next_time = Some((f.pts + f.duration, f.time_base));
            for p in f.pixels.as_chunks_mut::<3>().0.iter_mut() {
                p.copy_from_slice(&[65535, 0, 0]);
            }
            if self.double {
                let half = f.duration / 2;
                let second = Frame {
                    width: f.width,
                    height: f.height,
                    pixels: f.pixels.clone(),
                    pts: f.pts + half,
                    duration: f.duration - half,
                    time_base: f.time_base,
                };
                f.duration = half;
                Ok(vec![f, second])
            } else {
                Ok(vec![f])
            }
        }
        fn finish(&mut self) -> Result<Vec<Frame>, String> {
            Ok(vec![])
        }
        fn output_dimensions(&self) -> [usize; 2] {
            self.dims
        }
        fn cancellation(&self) -> Cancellation {
            self.cancel.clone()
        }
        fn progress(&self) -> Progress {
            Progress {
                phase: "test".into(),
                completed: 0,
                total: None,
            }
        }
    }
    #[test]
    fn set_destination_picks_the_container_and_refuses_overwrites() {
        let dir = std::env::temp_dir().join(format!("abner-dest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut p = Page::default();
        p.set_destination(dir.join("out.MOV")).unwrap();
        assert!(p.container == Container::Mov);
        assert_eq!(p.destination.as_deref(), Some(dir.join("out.MOV").as_path()));
        assert!(p.set_destination(dir.join("out.avi")).is_err());
        std::fs::write(dir.join("taken.mkv"), b"").unwrap();
        assert!(p.set_destination(dir.join("taken.mkv")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn bitrate_input_defaults_validates_and_preserves_last_valid_value() {
        let mut p = Page::default(); p.open = true;
        assert_eq!(p.bitrate_mbps, 40);
        p.bitrate_edit = Some(p.bitrate_mbps.to_string()); p.filename_cursor.apply(p.bitrate_edit.as_mut().unwrap(), Edit::SelectAll); p.text_input("65");
        assert!(p.finish_filename()); assert_eq!(p.bitrate_mbps, 65);
        p.bitrate_edit = Some(p.bitrate_mbps.to_string()); p.filename_cursor.apply(p.bitrate_edit.as_mut().unwrap(), Edit::SelectAll); p.text_input("0");
        assert!(!p.finish_filename()); assert_eq!(p.bitrate_mbps, 65);
        p.key(Key::Escape); assert!(!p.editing_filename());
    }

    #[test]
    fn archived_export_keeps_worker_completion_and_selectable_preview() {
        let mut p = Page::default(); p.open = true;
        p.source = Some(PathBuf::from("old.mp4")); p.preview_source = p.source.clone();
        p.record = Some(PathBuf::from("output.mp4"));
        let cancel = Cancellation::default();
        let (tx, done) = mpsc::channel();
        p.job = Some(Job { live: Arc::default(), pause: Arc::default(), launch: None, latest: Arc::default(), stage: Arc::default(), frame: Arc::default(), done,
            cancel: cancel.clone(), active: Arc::default(), copy_cancel: Arc::default() });
        p.archive(); p.source = Some(PathBuf::from("new.mp4"));
        assert!(cancel.check().is_ok()); assert!(p.has_jobs());
        assert_eq!(p.history.len(), 1);
        let detail = "track 2 tkhd declares 250 ticks; elst gives 200 ticks (1000 ticks/s)";
        tx.send(Ok((PathBuf::from("output.mp4"), vec![detail.into()]))).unwrap();
        p.poll(&mut vec![], 3);
        assert!(!p.has_jobs());
        assert!(p.history[0].log.lines.iter().any(|line| line.kind == LogKind::Warning && line.text.contains(detail)));
        assert!(p.history[0].status.starts_with("Exported with warnings"));
        assert!(!p.history[0].failed);
        assert_eq!(p.history[0].path.as_deref(), Some(std::path::Path::new("output.mp4")));
        assert!(p.actions(PageViewport::new((720.,480.), true)).iter().any(|c| c.action == Action::OpenExport(0)));
        assert_eq!(p.source.as_deref(), Some(std::path::Path::new("new.mp4")));
        p.apply(Action::OpenExport(0));
        assert!(p.history.is_empty(), "selecting history must not create an empty queue row");
        assert_eq!(p.record.as_deref(), Some(std::path::Path::new("output.mp4")));
    }

    #[test]
    fn editor_export_keeps_warnings_with_its_own_movie() {
        let mut page = Page::default();
        page.record = Some(PathBuf::from("other.mov"));
        page.status = "Rendering".into();
        let path = PathBuf::from("editor.mov");
        page.log_editor_export(path.clone(), vec!["track 1 duration mismatch".into()]);
        assert_eq!(page.status, "Rendering");
        assert!(!page.has_warnings());
        let editor = &page.history[0];
        assert_eq!(editor.path.as_ref(), Some(&path));
        assert!(editor.has_warnings());
        assert!(editor.log_head(false).state.starts_with("Complete with warnings"));
    }

    #[test]
    fn total_bar_folds_the_working_frame_and_never_moves_back() {
        let mut p = Page::default();
        let (_tx, done) = mpsc::channel();
        let frame: Arc<Mutex<FrameState>> = Arc::default();
        p.job = Some(Job { live: Arc::default(), pause: Arc::default(), launch: None, latest: Arc::default(), stage: Arc::default(), frame: frame.clone(), done,
            cancel: Cancellation::default(), active: Arc::default(), copy_cancel: Arc::default() });
        p.duration = 4.;
        p.review_fps = 1.;
        p.rendered_time = 1.;
        assert_eq!(p.total_fraction(), 0.25);
        let steps = |completed| ("Wonder".to_string(), 0, 1,
            abner_processor_api::FrameProgress { phase: "transformer".into(), completed, total: 63, frames: 0 });
        frame.lock().unwrap().report = Some(steps(21));
        assert!((p.total_fraction() - (1. + 21. / 63.) / 4.).abs() < 1e-12);
        // The call returned: the report clears before the frame lands.
        frame.lock().unwrap().report = None;
        assert!((p.total_fraction() - (1. + 21. / 63.) / 4.).abs() < 1e-12);
        p.rendered_time = 2.;
        assert_eq!(p.total_fraction(), 0.5);
        p.rendered_time = 4.;
        frame.lock().unwrap().report = Some(steps(63));
        assert_eq!(p.total_fraction(), 1.);
    }

    #[test]
    fn export_queue_runs_one_worker_at_a_time_and_can_cancel_waiting_job() {
        let mut p = Page::default();
        let (tx, done) = mpsc::channel();
        p.job = Some(Job { live: Arc::default(), pause: Arc::default(), launch: None, latest: Arc::default(), stage: Arc::default(), frame: Arc::default(), done,
            cancel: Cancellation::default(), active: Arc::default(), copy_cancel: Arc::default() });
        p.archive();
        let (tx2, done) = mpsc::channel();
        let launched = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = launched.clone();
        p.job = Some(Job { live: Arc::default(), pause: Arc::default(), launch: Some(Box::new(move || { flag.store(true, std::sync::atomic::Ordering::SeqCst); let _ = tx2.send(Ok((PathBuf::from("second.mp4"), Vec::new()))); })),
            latest: Arc::default(), stage: Arc::default(), frame: Arc::default(), done, cancel: Cancellation::default(), active: Arc::default(), copy_cancel: Arc::default() });
        p.poll(&mut vec![], 3);
        assert!(!launched.load(std::sync::atomic::Ordering::SeqCst));
        p.cancel(); assert!(!p.busy());
        tx.send(Ok((PathBuf::from("first.mp4"), Vec::new()))).unwrap();
        p.poll(&mut vec![], 3);
        assert!(!p.has_jobs()); assert!(!launched.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn clear_empties_the_queue_of_finished_jobs_and_keeps_running_ones() {
        let vp = PageViewport::new((720., 480.), true);
        let clear = |p: &Page| p.actions(vp).into_iter().find(|c| c.action == Action::ClearQueue);
        let mut p = Page::default();
        assert!(clear(&p).is_none(), "an empty queue has nothing to clear");
        // One finished job, one still running, and a finished one on show.
        p.record = Some(PathBuf::from("done.mp4")); p.path = p.record.clone();
        p.archive();
        let (_tx, done) = mpsc::channel();
        let cancel = Cancellation::default();
        p.record = Some(PathBuf::from("running.mp4"));
        p.job = Some(Job { live: Arc::default(), pause: Arc::default(), launch: None, latest: Arc::default(), stage: Arc::default(), frame: Arc::default(), done,
            cancel: cancel.clone(), active: Arc::default(), copy_cancel: Arc::default() });
        p.archive();
        p.record = Some(PathBuf::from("shown.mp4")); p.path = p.record.clone();
        let button = clear(&p).unwrap();
        assert!(button.enabled);
        assert_eq!(p.click(vp, button.rect.x + 4., button.rect.y + 4.), Some(Action::ClearQueue));
        p.apply(Action::ClearQueue);
        assert_eq!(p.history.len(), 1);
        assert_eq!(p.history[0].record.as_deref(), Some(std::path::Path::new("running.mp4")));
        assert!(cancel.check().is_ok() && p.has_jobs(), "a running export is not cancelled");
        assert!(p.record.is_none() && p.path.is_none(), "the shown job leaves with the rest");
        assert!(!clear(&p).unwrap().enabled, "only a running job is left");
    }

    #[test]
    fn paused_worker_waits_for_resume() {
        let pause = Arc::new(PauseGate::default());
        pause.pause();
        let (entered, ready) = mpsc::channel();
        let (completed, done) = mpsc::channel();
        let worker = {
            let pause = pause.clone();
            std::thread::spawn(move || {
                entered.send(()).unwrap();
                pause.wait();
                completed.send(()).unwrap();
            })
        };
        let timeout = std::time::Duration::from_secs(2);
        ready.recv_timeout(timeout).unwrap();
        let blocked = done.recv_timeout(std::time::Duration::from_millis(20));
        pause.resume();
        assert_eq!(blocked, Err(mpsc::RecvTimeoutError::Timeout));
        done.recv_timeout(timeout).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn lossless_selection_tracks_edit_eligibility() {
        let mut page = Page::default();
        page.apply(Action::Lossless);
        assert!(page.lossless);
        page.set_source_status(crate::processor_gui::ClipStatus::Encode("Crop edits require rendering"));
        assert!(!page.lossless);
        page.apply(Action::Lossless);
        assert!(!page.lossless);
        page.set_source_status(crate::processor_gui::ClipStatus::Unmodified);
        page.apply(Action::Lossless);
        assert!(page.lossless);
        assert_eq!(page.container, Container::Mkv, "Matroska is the default container");
        page.apply(Action::Container(Container::Mp4));
        page.apply(Action::Preset(true));
        assert!(!page.lossless);
        assert!(page.prores);
        assert_eq!(page.container, Container::Mov);
        page.apply(Action::Container(Container::Mkv));
        page.apply(Action::Preset(true));
        assert_eq!(page.container, Container::Mkv);
        page.apply(Action::Lossless);
        page.apply(Action::Container(Container::Mp4));
        assert_eq!(page.container, Container::Mp4, "the render preset must not restrict stream copy");
    }

    #[test]
    fn manual_review_stays_put_while_latest_progress_advances() {
        let mut p = Page::default();
        p.open = true;
        p.duration = 10.;
        p.source = Some(PathBuf::from("source"));
        p.preview_source = p.source.clone();
        let frame = |n| Rendered {
            pixels: Arc::new(vec![0; 16]),
            dims: [2, 2],
            source_pts: n as f64,
            output_time: n as f64,
            count: n,
            frame_duration: 1.,
        };
        p.record = Some(PathBuf::from("export.mp4"));
        let latest = Arc::new(Mutex::new(Some(frame(1))));
        let (_tx, done) = mpsc::channel();
        p.job = Some(Job { live: Arc::default(), pause: Arc::default(),
            launch: None,
            latest: latest.clone(),
            stage: Arc::default(),
            frame: Arc::default(),
            done,
            cancel: Cancellation::default(),
            active: Arc::default(),
            copy_cancel: Arc::default(),
        });
        let actions = p.actions(PageViewport::new((720., 480.), true));
        let pause = actions.iter().find(|c| c.action == Action::Pause).unwrap();
        assert!(pause.rect.y < Layout::new(PageViewport::new((720., 480.), true)).footer.y);
        assert!(!actions.iter().any(|c| c.action == Action::Reveal));
        p.apply(Action::Pause);
        let paused = p.active_elapsed();
        let resume = p.actions(PageViewport::new((720., 480.), true)).into_iter().find(|c| c.action == Action::Resume).unwrap();
        assert_eq!([pause.rect.x, pause.rect.y], [resume.rect.x, resume.rect.y]);
        assert_eq!(p.active_elapsed(), paused);
        p.apply(Action::Resume);
        assert!(p.paused_at().is_none());
        let mut uploads = vec![];
        p.poll(&mut uploads, 3);
        assert_eq!(p.seek.take(), Some(1.));
        // Nothing written yet: the seek bar has no file to move through.
        p.apply(Action::Seek(0.));
        assert!(p.following);
        p.apply(Action::Follow);
        *latest.lock().unwrap() = Some(frame(2));
        p.poll(&mut uploads, 3);
        assert_eq!(p.current().unwrap().source_pts, 1.);
        assert_eq!(p.count, 2);
        assert!(!p.following);
        p.apply(Action::Follow);
        assert_eq!(p.seek, Some(2.));
        assert!(p.following);
        p.apply(Action::Follow);
        assert!(!p.following);
        assert_eq!(p.current().unwrap().count, 2);
        p.apply(Action::Play);
        assert!(!p.playing(), "the in-memory tail is not something to play");
        p.key(Key::Tab);
        assert!(p.original);
    }
    #[test]
    fn render_line_leads_with_the_whole_clip_then_the_working_stage() {
        let stage = |phase: &str, completed, total| {
            ("Example".to_string(), Progress { phase: phase.into(), completed, total })
        };
        // Before the first frame only the stage has anything to say.
        assert_eq!(render_line(0., 0, None, 20., 90., Some(&stage("Window 1 · encoding", 9, Some(18))), None),
            "0% · 0 frames · Example · Window 1 · encoding 50%");
        // 120 of 480 frames in ten minutes: five seconds a frame, thirty minutes to go.
        assert_eq!(render_line(0.25, 120, Some(1. / 24.), 20., 600., Some(&stage("Window 25 · restoring", 16, Some(32))), None),
            "25% · 120 of 480 frames · 5s per frame · ~30m 00s left · Example · Window 25 · restoring 50%");
        assert_eq!(render_line(0.5, 240, Some(1. / 24.), 20., 10., None, None),
            "50% · 240 of 480 frames · 24.0 fps · ~10s left");
        assert_eq!(render_line(0.5, 1, Some(0.5), 1., 4000., Some(&stage(" ", 3, None)), None),
            "50% · 1 of 2 frames · 1h 06m per frame · ~1h 06m left · Example · Processing");
        // A slow processor's steps replace its phase: the frame in hand.
        let frame = ("Wonder".to_string(), 0, 1, abner_processor_api::FrameProgress { phase: "transformer".into(), completed: 21, total: 63, frames: 0 });
        assert_eq!(render_line(0.5, 1, Some(0.5), 1., 60., Some(&stage("Tiles", 12, Some(12))), Some(&frame)),
            "50% · 1 of 2 frames · 1m 00s per frame · ~1m 00s left · Wonder · transformer 21/63");
        // A rounded total never reads below the frames already written.
        assert_eq!(render_line(1., 481, Some(1. / 24.), 20., 10., None, None), "100% · 481 of 481 frames · 48.1 fps");
    }
    #[test]
    fn disabled_export_controls_reject_clicks() {
        let mut page = Page::default();
        let viewport = PageViewport::new((1280., 800.), true);
        page.prores = true;
        page.lossless = false;
        page.set_source_status(crate::processor_gui::ClipStatus::Encode("Source requires re-encoding"));
        for action in [Action::Play, Action::Step(true), Action::Step(false)] {
            let control = page.actions(viewport).into_iter().find(|c| c.action == action).unwrap();
            assert!(!control.enabled);
            let r = control.rect;
            assert_eq!(page.click(viewport, r.x + r.w / 2., r.y + r.h / 2.), None);
        }
    }

    #[test]
    fn dropdown_hover_highlights_the_menu_and_leaves_the_covered_selector_idle() {
        let viewport = PageViewport::new((1280., 800.), true);
        let mut page = Page::default();
        page.enter();
        let info = VideoInfo {
            path: "source.mov".into(), width: 32, height: 24, fps: 24., duration: 1.,
            codec: "prores".into(), pix_fmt: String::new(), bit_rate: None, file_size: 0, rotation: None,
        };
        let settings = page.settings(page.layout(viewport));
        let covered = Selector::Container.field(&settings);
        let cursor = (covered.x + 12., covered.y + covered.h / 2.);
        let color = |page: &Page| {
            let mut items = Vec::new();
            page.draw(&mut items, viewport, 0, 1, &info, cursor, 0., true, (1., (0.5, 0.5)));
            items.into_iter().find_map(|item| match item {
                Item::Rect(r) if r.r.x == covered.x && r.r.y == covered.y && r.r.h == covered.h => Some(r.color),
                _ => None,
            }).unwrap()
        };
        assert_eq!(color(&page), hex_color(0x1a1a1a));
        page.apply(Action::Selector(Selector::Codec));
        let row = page.dropdown.as_ref().unwrap().row_at(page.dropdown_bounds(viewport).unwrap(), cursor.0, cursor.1).unwrap();
        page.dropdown_hover(viewport, cursor.0, cursor.1);
        assert_eq!(page.dropdown.as_ref().unwrap().focus, row);
        assert_eq!(color(&page), hex_color(0x0a0a0a));
        page.key(Key::Escape);
        assert_eq!(color(&page), hex_color(0x1a1a1a));
    }

    #[test]
    fn export_selectors_apply_choices_and_preserve_format_constraints() {
        let viewport = PageViewport::new((1280., 800.), true);
        let mut page = Page::default();
        page.enter();
        let open = |page: &mut Page, selector: Selector| {
            let rect = selector.field(&page.settings(page.layout(viewport)));
            let action = page.click(viewport, rect.x + 8., rect.y + 10.).unwrap();
            assert_eq!(action, Action::Selector(selector));
            page.apply(action);
            assert!(page.dropdown_open());
        };
        let click_row = |page: &mut Page, index: usize| {
            let r = page.dropdown_bounds(viewport).unwrap();
            page.dropdown_click(viewport, r.x + 12., r.y + 17. + 26. * index as f32);
        };
        page.set_source_status(crate::processor_gui::ClipStatus::Encode("Enabled processors require rendering"));
        open(&mut page, Selector::Codec);
        click_row(&mut page, 0);
        assert!(!page.lossless);
        open(&mut page, Selector::Container);
        click_row(&mut page, 1);
        assert_eq!(page.container, Container::Mp4);
        open(&mut page, Selector::Codec);
        click_row(&mut page, 2);
        assert!(page.prores);
        assert_eq!(page.container, Container::Mov);
        open(&mut page, Selector::Container);
        click_row(&mut page, 1);
        assert_eq!(page.container, Container::Mov);
        open(&mut page, Selector::Container);
        page.key(Key::Down);
        page.key(Key::Enter);
        assert_eq!(page.container, Container::Mkv);
        open(&mut page, Selector::Container);
        page.key(Key::Up);
        page.key(Key::Escape);
        assert_eq!(page.container, Container::Mkv);
        open(&mut page, Selector::Container);
        click_row(&mut page, 3);
        assert_eq!(page.container, Container::Webp);
        assert!(!page.actions(viewport).iter().any(|c| c.action == Action::Selector(Selector::Codec)));
    }

    #[test]
    fn clearing_the_last_export_returns_its_panel_space_to_the_preview() {
        let mut page = Page::default();
        let viewport = PageViewport::new((1280., 800.), true);
        let idle = page.layout(viewport);
        page.record = Some(PathBuf::from("export.mp4"));
        let started = page.layout(viewport);
        assert!(started.video.h < idle.video.h);
        assert!(started.job_card().h > 0.);
        page.clear_queue();
        assert_eq!(page.layout(viewport).video.h, idle.video.h);
    }

    #[test]
    fn queue_grip_reopens_the_folded_queue_with_its_job() {
        let mut page = Page::default();
        page.record = Some(PathBuf::from("queued.mov"));
        let viewport = PageViewport::new((720., 480.), true);
        let layout = page.layout(viewport);
        let expanded = page.settings(layout);
        let click_grip = |page: &mut Page| {
            let grip = page.settings(layout).grip;
            let action = page.click(viewport, grip.x + grip.w / 2., grip.y + grip.h / 2.);
            assert_eq!(action, Some(Action::ToggleQueue));
            page.apply(action.unwrap());
        };
        let settle = std::time::Duration::from_secs_f32(crate::app::DETAIL_SLIDE_S + 0.01);
        click_grip(&mut page);
        std::thread::sleep(settle);
        let folded = page.settings(layout);
        assert_eq!(folded.queue.h, 0.);
        assert!(folded.panel.h > expanded.panel.h);
        assert!(!page.sidebar_actions(layout).iter().any(|c| matches!(c.action, Action::ClearQueue | Action::OpenExport(_))));
        click_grip(&mut page);
        std::thread::sleep(settle);
        assert_eq!(page.settings(layout).grip.y, expanded.grip.y);
        assert!(page.sidebar_actions(layout).iter().any(|c| c.action == Action::OpenExport(0)));
    }

    #[test]
    fn export_controls_share_hit_bounds_at_supported_window_sizes() {
        let mut p = Page::default();
        p.record = Some(PathBuf::from("export.mp4"));
        for vp in [(720.,480.),(900.,600.),(1280.,800.),(1440.,900.)] {
        let viewport = PageViewport::new(vp, true);
            let l=p.layout(viewport);
            assert_eq!(l.video.y,crate::app::HEADER_H);
            let bar = l.canvas.button_bar.unwrap();
            assert_eq!(bar.r.y, l.video.y + l.video.h);
            assert_eq!(bar.r.y + bar.r.h, l.transport.y);
            assert_eq!(p.actions(viewport).iter().filter(|c| c.action ==Action::Export).count(),2);
            let actions=p.actions(viewport);
            assert!(actions.iter().any(|c| c.action == Action::OpenExport(0)));
            let play=actions.iter().find(|c| c.action ==Action::Play).unwrap().rect;
            let card=l.job_card();
            assert!(play.x + play.w < l.seek.x && play.y + play.h / 2. == l.seek.y + l.seek.h / 2. && play.y + play.h <= card.y, "transport, track, then card");
            assert!(card.y+card.h <= l.footer.y, "card inside the attachment at {vp:?}");
            for (i, control) in actions.iter().enumerate() {
                let (r, a) = (control.rect, control.action);
                assert!(r.x>=0. && r.x+r.w<=vp.0+0.1,"{a:?} at {vp:?}");
                assert!(r.y>=crate::app::HEADER_H && r.y+r.h<=vp.1,"{a:?} at {vp:?}");
                assert!(!hit(l.video,r.x,r.y));
                assert_eq!(p.click(viewport,r.x+r.w/2.,r.y+r.h/2.),control.enabled.then_some(a));
                for other in &actions[i+1..] {
                    let other = other.rect;
                    assert!(!(r.x<other.x+other.w && r.x+r.w>other.x && r.y<other.y+other.h && r.y+r.h>other.y),"overlapping control {a:?}");
                }
            }
            assert_eq!(p.click(viewport,l.seek.x+l.seek.w/2.,l.seek.y),Some(Action::Seek(0.5)));
        }
    }
    #[test]
    fn a_repeat_export_takes_the_next_free_name() {
        let taken = |names: &'static [&'static str]| move |p: &std::path::Path|
            names.iter().any(|n| p.file_name().is_some_and(|f| f == *n));
        let first = PathBuf::from("/clips/clip.export.mp4");
        assert_eq!(next_free_name(&first, taken(&[])), PathBuf::from("/clips/clip.export-2.mp4"));
        assert_eq!(next_free_name(&first, taken(&["clip.export-2.mp4", "clip.export-3.mp4"])),
            PathBuf::from("/clips/clip.export-4.mp4"));
        assert_eq!(next_free_name(&PathBuf::from("/clips/clip.export-2.mov"), taken(&[])),
            PathBuf::from("/clips/clip.export-3.mov"), "a numbered name counts on, never -2-2");
        assert_eq!(next_free_name(&PathBuf::from("/clips/take-.mkv"), taken(&[])), PathBuf::from("/clips/take--2.mkv"));
        let mut p = Page::default();
        let mut done = Page::default();
        done.record = Some(first.clone());
        p.history.push(done);
        assert!(p.exported(&first) && !p.exported(&PathBuf::from("/clips/other.mp4")));
    }
    #[test]
    fn running_and_waiting_exports_offer_cancel() {
        let mut p = Page::default();
        p.record = Some(PathBuf::from("/exports/out.mp4"));
        let cancel = Cancellation::default();
        let (_tx, done) = mpsc::channel();
        p.job = Some(Job { live: Arc::default(), pause: Arc::default(), launch: None, latest: Arc::default(), stage: Arc::default(), frame: Arc::default(), done,
            cancel: cancel.clone(), active: Arc::default(), copy_cancel: Arc::default() });
        for vp in [(720.,480.),(1280.,800.)] {
            let viewport = PageViewport::new(vp, true);
            let actions = p.actions(viewport);
            let card = p.layout(viewport).job_card();
            let button = actions.iter().find(|c| c.action == Action::Cancel).expect("a running export can be cancelled").rect;
            assert!(hit(card, button.x, button.y));
            assert_eq!(p.click(viewport, button.x + 1., button.y + 1.), Some(Action::Cancel));
            assert!(actions.iter().any(|c| c.action == Action::Pause));
        }
        p.apply(Action::Cancel);
        assert!(cancel.check().is_err(), "Cancel stops the running worker");
        // A job still waiting for the worker simply leaves.
        let (_tx, done) = mpsc::channel();
        p.job = Some(Job { live: Arc::default(), pause: Arc::default(), launch: Some(Box::new(|| {})), latest: Arc::default(), stage: Arc::default(),
            frame: Arc::default(), done, cancel: Cancellation::default(), active: Arc::default(), copy_cancel: Arc::default() });
        assert!(p.actions(PageViewport::new((1280.,800.), true)).iter().any(|c| c.action == Action::Cancel));
        p.apply(Action::Cancel);
        assert!(!p.busy());
    }
    #[test]
    fn reveal_is_in_job_card_and_export_remains_available() {
        let mut p=Page::default();p.source=Some(PathBuf::from("/clips/source.mp4"));
        assert_eq!(p.apply(Action::RevealDirectory),Some(PathBuf::from("/clips")));
        p.destination=Some(PathBuf::from("/exports/output.mp4"));p.path=p.destination.clone();p.record=p.path.clone();
        assert_eq!(p.apply(Action::RevealDirectory),Some(PathBuf::from("/exports")));
        for vp in [(720.,480.),(1280.,800.)] {
        let viewport = PageViewport::new(vp, true);
            let actions=p.actions(viewport);
            let play=actions.iter().find(|c| c.action ==Action::Play).unwrap().rect;
            let l=p.layout(viewport);
            assert!(play.y+play.h <= l.job_card().y, "card sits under the transport");
            let reveal=actions.iter().find(|c| c.action ==Action::Reveal).unwrap();
            assert!(hit(l.job_card(),reveal.rect.x,reveal.rect.y));
            let card=l.job_card();
            assert!(reveal.rect.y + reveal.rect.h <= l.job_progress().y);
            assert_eq!(p.click(viewport,reveal.rect.x+1.,reveal.rect.y+1.),Some(Action::Reveal));
            let open = actions.iter().find(|c| c.action == Action::OpenAsSource).unwrap().rect;
            assert!(hit(card, open.x, open.y));
            assert!(open.x + open.w <= reveal.rect.x);
            assert_eq!(p.click(viewport, open.x + 1., open.y + 1.), Some(Action::OpenAsSource));
            assert_eq!(actions.iter().filter(|c| c.action ==Action::Export).count(),2);
        }
        assert_eq!(p.apply(Action::Reveal),p.destination);
        assert_eq!(p.apply(Action::OpenAsSource),p.destination);
    }
    #[test]
    fn preview_navigation_uses_available_boundaries_without_a_decoder() {
        let mut p=Page::default();
        for i in 0..3 { p.frames.push_back(Rendered{pixels:Arc::new(vec![0;4]),dims:[1,1],source_pts:i as f64,output_time:i as f64+1.,count:i,frame_duration:1.}); }
        p.apply(Action::Keyframe(true));assert_eq!(p.current().unwrap().count,2);
        p.apply(Action::Keyframe(false));assert_eq!(p.current().unwrap().count,0);
        p.apply(Action::Step(true));assert_eq!(p.current().unwrap().count,1);
        assert!(!p.following);
    }
    #[test]
    fn filename_edits_commit_in_place_without_changing_directory() {
        let mut p = Page::default();
        p.open = true;
        p.source = Some(PathBuf::from("/clips/source.mp4"));
        p.apply(Action::EditFilename);
        p.text_input(" extra");
        assert_eq!(p.filename_edit.as_deref(), Some("source.export.mkv extra"));
        p.edit_text(Edit::SelectAll);
        p.text_input("My render.mp4");
        p.key(Key::Enter);
        assert_eq!(p.destination, Some(PathBuf::from("/clips/My render.mkv")));
        p.apply(Action::EditFilename);
        p.edit_text(Edit::SelectAll);
        p.text_input("discard");
        p.key(Key::Escape);
        assert_eq!(p.destination_name(), "My render.mkv");
        p.apply(Action::EditFilename);
        p.edit_text(Edit::SelectAll);
        p.key(Key::Backspace);
        assert!(!p.finish_filename());
        p.text_input("final");
        p.key(Key::Tab);
        assert_eq!(p.destination_name(), "final.mkv");
        let actions = p.actions(PageViewport::new((720., 480.), true));
        let field = actions.iter().find(|c| c.action == Action::EditFilename).unwrap().rect;
        let chooser = actions.iter().find(|c| c.action == Action::ChooseDirectory).unwrap().rect;
        assert!(chooser.y + chooser.h <= field.y);
        assert_eq!(chooser.x, field.x);
    }
    #[test]
    fn native_pipeline_writes_selected_codecs_containers_audio_and_processed_pixels() {
        check_native_pipeline(false);
    }

    #[test]
    fn native_pipeline_writes_prores_and_copies_packets() {
        check_native_pipeline(true);
    }

    fn check_native_pipeline(prores_only: bool) {
        let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
            .is_test(true)
            .try_init();
        let dir = std::env::temp_dir().join(format!("abner-pipeline-test-{}-{prores_only}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("input.mp4");
        let srt = dir.join("input.srt");
        std::fs::write(&srt, "1\n00:00:00,100 --> 00:00:00,500\nRendered cue\n").unwrap();
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=black:size=320x180:rate=24:duration=0.5",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=0.5",
                "-i",
            ])
            .arg(&srt)
            .args([
                "-map",
                "0",
                "-map",
                "1",
                "-map",
                "2",
                "-c:s",
                "mov_text",
                "-metadata",
                "title=Pipeline title",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                // No -shortest: it cuts the video packets but leaves frames missing
                // mid-stream (333 ms, then 458 ms), and a processed export refuses a
                // source with gaps (R54).
            ])
            .arg(&input)
            .status()
            .expect("ffmpeg test fixture");
        assert!(status.success());
        let info = crate::probe::probe(&input).unwrap();
        let mut registry = Registry::default();
        registry.register(Box::new(Red)).unwrap();
        for (prores, ext, codec) in [
            (false, "mp4", "hevc"),
            (false, "mkv", "hevc"),
            (false, "mov", "hevc"),
            (true, "mov", "prores"),
            (true, "mkv", "prores"),
        ].into_iter().filter(|(prores, _, _)| *prores == prores_only) {
            let dest = dir.join(format!("{}.{}", codec, ext));
            let _ = std::fs::remove_file(&dest);
            let mut previews = 0;
            let stages = Arc::new(Mutex::new(Vec::new()));
            let report: StageReport = {
                let stages = stages.clone();
                Arc::new(move |name, update| if let StageUpdate::Phase(p) = update {
                    stages.lock().unwrap().push((name.to_owned(), p.phase, p.total))
                })
            };
            // A crop can leave both axes odd. MOV/ProRes must preserve them.
            let crop = (prores && ext == "mov").then_some((1, 1, 61, 63));
            crate::media_io::pipeline_export_with_inputs(
                &Default::default(),
                &info,
                &dest,
                &[(0., 0.5)],
                &[crate::media_io::ExportChapter::new(0., 0.25, "One"), crate::media_io::ExportChapter::new(0.25, 0.5, "Two")],
                &registry,
                &[("test.red".into(), serde_json::json!({}))],
                prores,
                Some(40_000),
                crop,
                &Cancellation::default(),
                &Mutex::default(),
                Some(&report),
                None,
                None,
                None,
                |f| {
                    previews += 1;
                    assert_eq!(&f.pixels[..4], &[255, 0, 0, 255]);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(previews, 12);
            // The stage's own reports reach the page under the stage's name, one per input frame.
            let seen = stages.lock().unwrap();
            assert_eq!(seen.len(), 12);
            assert!(seen.iter().all(|(name, phase, total)| !name.is_empty() && phase == "painting" && *total == Some(2)));
            if ext == "mov" {
                let bytes = std::fs::read(&dest).unwrap();
                assert_eq!(&bytes[4..12], b"ftypqt  ");
            }
            // Rendered exports carry chapters like the copy path does.
            let chapters = crate::media_metadata::timeline(&dest).unwrap().unwrap().chapters;
            assert_eq!(chapters.iter().map(|c| (c.start, c.title.as_str())).collect::<Vec<_>>(), [(0., "One"), (0.25, "Two")], "{ext}");
            // ...and the source's subtitles and title.
            let cues = crate::media_io::cues(&dest).unwrap();
            assert_eq!(cues.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["Rendered cue"], "{ext}");
            let title = if ext == "mkv" { frontload::mkv::edit::read(&dest).unwrap().title } else {
                let src = crate::fc::reader(&dest).unwrap();
                filmcraft_isobmff::open(&src).unwrap().metadata.title().map(str::to_owned)
            };
            assert_eq!(title.as_deref(), Some("Pipeline title"), "{ext}");
            let output = crate::probe::probe(&dest).unwrap();
            if let Some((_, _, w, h)) = crop {
                assert_eq!((output.width, output.height), (w, h));
                assert!(std::process::Command::new("ffmpeg")
                    .args(["-v", "error", "-xerror", "-i"]).arg(&dest)
                    .args(["-map", "0:v:0", "-f", "null", "-"]).status().unwrap().success());
            }
            assert!(
                output.codec.to_lowercase().contains(codec),
                "{}",
                output.codec
            );
            assert!((output.duration - 0.5).abs() < 0.06);
            let indexed = crate::media_io::Input::open(&dest).unwrap();
            let vi = indexed.video().unwrap();
            assert_eq!(indexed.tracks[vi].samples.len(), 12);
            assert!(
                indexed
                    .tracks
                    .iter()
                    .any(|t| t.kind == crate::media_io::Kind::Audio)
            );
            let source = crate::fc::open(&dest).unwrap();
            let decoded = source
                .video_frame(filmcraft_media::FrameRequest::full(
                    filmcraft_time::Tick::from_seconds_f64(0.2),
                ))
                .unwrap()
                .to_rgba8();
            assert!(
                decoded[0] > 200 && decoded[1] < 40 && decoded[2] < 40,
                "decoded output must contain processed red pixels"
            );
            let _ = std::fs::remove_file(dest);
        }
        if prores_only {
            let dest = dir.join("segment-chain.mov");
            let inputs = crate::spatial::JobInputs {
                pipelines: vec![crate::spatial::ClipPipeline { start: 0.125, end: 0.375, presets: Default::default(),
                    stages: vec![("test.red".into(), serde_json::json!({}))] }], ..Default::default()
            };
            crate::media_io::pipeline_export_with_inputs(&inputs, &info, &dest,
                &[(0., 0.125), (0.125, 0.375), (0.375, 0.5)], &[], &registry, &[],
                true, None, None, &Default::default(), &Mutex::default(), None, None, None, None, |_| Ok(())).unwrap();
            let output = crate::fc::open(&dest).unwrap();
            for (pts, red) in [(0.05, false), (0.25, true), (0.45, false)] {
                let pixels = output.video_frame(filmcraft_media::FrameRequest::full(
                    filmcraft_time::Tick::from_seconds_f64(pts))).unwrap().to_rgba8();
                assert_eq!(pixels[0] > 200, red, "segment at {pts}");
                assert!(pixels[1] < 40 && pixels[2] < 40);
            }
            assert!(crate::media_io::Input::open(&dest).unwrap().tracks.iter().any(|t| t.kind == crate::media_io::Kind::Audio));
            std::fs::remove_file(dest).unwrap();
        }
        if !prores_only {
            let dest = dir.join("explicit-hevc.mp4");
            let _ = std::fs::remove_file(&dest);
            let mut count = 0;
            crate::media_io::pipeline_export_with_inputs(&Default::default(), &info, &dest,
                &[(0.,0.5)], &[], &registry, &[], false, Some(12_000), None,
                &Cancellation::default(), &Mutex::default(), None, None, None, None, |_| { count += 1; Ok(()) }).unwrap();
            assert_eq!(count, 12, "explicit HEVC must encode even with no processing stages");
            assert!(crate::probe::probe(&dest).unwrap().codec.to_lowercase().contains("hevc"));
            let mut page = Page::default(); page.path = Some(dest.clone()); page.open = true;
            page.open_output();
            let deadline = Instant::now() + std::time::Duration::from_secs(3);
            while page.current().is_none() && Instant::now() < deadline {
                page.poll(&mut vec![], 3); std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(page.current().is_some(), "completed export should decode in the viewing pane");
            page.apply(Action::Seek(0.6));
            while page.review_pending && Instant::now() < deadline {
                page.poll(&mut vec![], 3); std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(!page.review_pending);
            assert!(Page::frame_time(page.current().unwrap()) >= 0.29);
            drop(page);
            std::fs::remove_file(dest).unwrap();
        }
        // The default export preserves coded packets without processing,
        // including a container change, rather than silently encoding HEVC.
        let original = crate::media_io::Input::open(&input).unwrap();
        let vi = original.video().unwrap();
        for ext in ["mp4", "mov", "mkv"] {
            let dest = dir.join(format!("copied.{ext}"));
            crate::media_io::pipeline_export(
                &info, &dest, &[(0., 0.5)], &registry, &[], false, None,
                &Cancellation::default(), &Mutex::default(), |_| panic!("packet copy must not render pixels"),
            ).unwrap();
            let copied = crate::media_io::Input::open(&dest).unwrap();
            let cv = copied.video().unwrap();
            assert_eq!(copied.tracks[cv].samples.len(), original.tracks[vi].samples.len());
            for i in 0..original.tracks[vi].samples.len() {
                assert_eq!(original.data(vi, i).unwrap(), copied.data(cv, i).unwrap());
            }
            std::fs::remove_file(dest).unwrap();
        }
        for double in [false, true].into_iter().filter(|_| !prores_only) {
            let dest = dir.join(if double { "double.mp4" } else { "cropped.mkv" });
            let keeps = if double {
                vec![(0., 0.5)]
            } else {
                vec![(0., 0.125), (0.25, 0.5)]
            };
            crate::media_io::pipeline_export(
                &info,
                &dest,
                &keeps,
                &registry,
                &[("test.red".into(), serde_json::json!({"double":double}))],
                !double,
                if double { None } else { Some((0, 0, 64, 64)) },
                &Cancellation::default(),
                &Mutex::default(),
                |_| Ok(()),
            )
            .unwrap();
            let output = crate::probe::probe(&dest).unwrap();
            assert!((output.fps - if double { 48. } else { 24. }).abs() < 0.01);
            assert_eq!(
                (output.width, output.height),
                if double { (320, 180) } else { (64, 64) }
            );
            let indexed = crate::media_io::Input::open(&dest).unwrap();
            assert_eq!(
                indexed.tracks[indexed.video().unwrap()].samples.len(),
                if double { 24 } else { 9 }
            );
            std::fs::remove_file(dest).unwrap();
        }
        for (generator, message) in [(true, "generator"), (false, "whole-clip")] {
            let mut unsupported = Registry::default();
            unsupported.register(Box::new(Unsupported(generator))).unwrap();
            let dest = dir.join("unsupported.mp4");
            let error = crate::media_io::pipeline_export(
                &info, &dest, &[(0., 0.5)], &unsupported,
                &[("test.unsupported".into(), serde_json::json!({}))], false, None,
                &Cancellation::default(), &Mutex::default(), |_| Ok(()),
            ).unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
            assert!(!dest.exists());
        }
        let interrupted: &[(&str, bool)] = if prores_only {
            &[("mov", true), ("mkv", true)]
        } else {
            &[("mp4", false), ("mkv", false)]
        };
        for &(ext, prores) in interrupted {
            let dest = dir.join(format!("interrupted.{ext}"));
            let cancelled = Cancellation::default();
            let result = crate::media_io::pipeline_export(
                &info, &dest, &[(0., 0.5)], &registry,
                &[("test.red".into(), serde_json::json!({}))], prores, None,
                &cancelled, &Mutex::default(), |_| { cancelled.cancel(); Ok(()) },
            );
            assert!(result.is_err());
            assert!(!dest.exists());
            let partials: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path())
                .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("interrupted.partial.")
                    && p.extension().is_some_and(|e| e == ext)).collect();
            assert_eq!(partials.len(), 1, "{ext}: retain cancelled export");
            assert!(std::fs::metadata(&partials[0]).unwrap().len() > 0);
        }
        let cancelled = Cancellation::default();
        cancelled.cancel();
        let dest = dir.join("cancelled.mp4");
        assert!(
            crate::media_io::pipeline_export(
                &info,
                &dest,
                &[(0., 0.5)],
                &registry,
                &[],
                false,
                None,
                &cancelled,
                &Mutex::default(),
                |_| Ok(())
            )
            .is_err()
        );
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An interpolation-shaped stage: float RGB in and out, two output frames per
    /// input, and `ABNER_BENCH_WORK_MS` of simulated accelerator time per output.
    /// Holds the whole clip until `finish` and returns it a frame a call.
    struct Held;
    struct HeldSession { dims: [usize; 2], input: Vec<Frame>, done: std::collections::VecDeque<Frame> }
    impl Factory for Held {
        fn descriptor(&self) -> Descriptor {
            Descriptor { id: "test.held".into(), name: "Held".into(),
                settings_schema: serde_json::json!({}), presets: vec![] }
        }
        fn create(&self, w: usize, h: usize, _: &serde_json::Value) -> Result<Box<dyn Session>, String> {
            Ok(Box::new(HeldSession { dims: [w, h], input: vec![], done: Default::default() }))
        }
    }
    impl Session for HeldSession {
        fn process(&mut self, f: Frame) -> Result<Vec<Frame>, String> { self.input.push(f); Ok(vec![]) }
        fn finish(&mut self) -> Result<Vec<Frame>, String> {
            self.done.extend(self.input.drain(..));
            self.drain()
        }
        fn drain(&mut self) -> Result<Vec<Frame>, String> { Ok(self.done.pop_front().into_iter().collect()) }
        fn output_dimensions(&self) -> [usize; 2] { self.dims }
        fn cancellation(&self) -> Cancellation { Cancellation::default() }
        fn progress(&self) -> Progress { Progress { phase: "test".into(), completed: 0, total: None } }
    }
    #[test]
    fn an_export_drains_the_frames_a_stage_held_back() {
        let dir = std::env::temp_dir().join(format!("abner-held-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("input.mp4");
        assert!(std::process::Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=24:duration=0.5",
                "-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(&input).status().expect("ffmpeg test fixture").success());
        let info = crate::probe::probe(&input).unwrap();
        let mut registry = Registry::default();
        registry.register(Box::new(Held)).unwrap();
        let report: StageReport = Arc::new(|_, _| ());
        // With and without the page's progress wrappers around the session.
        for (name, report) in [("plain.mov", None), ("reported.mov", Some(&report))] {
            let dest = dir.join(name);
            let mut frames = 0;
            crate::media_io::pipeline_export_with_inputs(&Default::default(), &info, &dest,
                &[(0., 0.5)], &[], &registry, &[("test.held".into(), serde_json::json!({}))], true, None, None,
                &Cancellation::default(), &Mutex::default(), report, None, None, None,
                |_| { frames += 1; Ok(()) }).unwrap();
            assert_eq!(frames, 12, "{name}");
            assert!((crate::probe::probe(&dest).unwrap().duration - 0.5).abs() < 0.001, "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A 2x retime shaped like RIFE's: each input frame becomes two halves, and
    /// the last output is cut short (a retime ends where its source ends). With
    /// `liar`, it declares 2x but passes frames through at the source rate.
    struct Tail { liar: bool }
    struct TailSession { dims: [usize; 2], liar: bool, held: Option<Frame> }
    impl Factory for Tail {
        fn descriptor(&self) -> Descriptor {
            Descriptor { id: if self.liar { "test.liar" } else { "test.tail" }.into(), name: "Tail".into(),
                settings_schema: serde_json::json!({}), presets: vec![] }
        }
        fn output_rate(&self, _: &serde_json::Value, input: abner_processor_api::Rate)
            -> Result<abner_processor_api::Rate, String> { Ok([input[0] * 2, input[1]]) }
        fn create(&self, w: usize, h: usize, _: &serde_json::Value) -> Result<Box<dyn Session>, String> {
            Ok(Box::new(TailSession { dims: [w, h], liar: self.liar, held: None }))
        }
    }
    impl Session for TailSession {
        fn process(&mut self, f: Frame) -> Result<Vec<Frame>, String> {
            if self.liar { return Ok(vec![f]); }
            // Output on a grid twice as fine: the frame's two halves, the second
            // held until the next frame shows it is not the last.
            let f = Frame { pts: f.pts * 2, duration: f.duration, time_base: [f.time_base[0], f.time_base[1] * 2], ..f };
            let mut second = f.clone();
            second.pts += f.duration;
            Ok(self.held.replace(second).into_iter().chain([f]).collect())
        }
        fn finish(&mut self) -> Result<Vec<Frame>, String> {
            Ok(self.held.take().map(|mut last| { last.duration = (last.duration / 3).max(1); last }).into_iter().collect())
        }
        fn output_dimensions(&self) -> [usize; 2] { self.dims }
        fn cancellation(&self) -> Cancellation { Cancellation::default() }
        fn progress(&self) -> Progress { Progress { phase: "test".into(), completed: 0, total: None } }
    }
    /// The frame length comes from the chain's declared rate before anything
    /// renders: a stage that breaks it stops the export at its first frame, and a
    /// retime's shortened last frame is written, not refused after the render.
    #[test]
    fn export_checks_the_declared_rate_up_front_and_keeps_a_short_last_frame() {
        let dir = std::env::temp_dir().join(format!("abner-tail-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("input.mp4");
        assert!(std::process::Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=24:duration=0.5",
                "-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(&input).status().expect("ffmpeg test fixture").success());
        let info = crate::probe::probe(&input).unwrap();
        let mut registry = Registry::default();
        registry.register(Box::new(Tail { liar: false })).unwrap();
        registry.register(Box::new(Tail { liar: true })).unwrap();
        let export = |id: &str, dest: &std::path::Path, frames: &mut Vec<f64>| {
            crate::media_io::pipeline_export_with_inputs(&Default::default(), &info, dest,
                &[(0., 0.5)], &[], &registry, &[(id.into(), serde_json::json!({}))], true, None, None,
                &Cancellation::default(), &Mutex::default(), None, None, None, None,
                |r| { frames.push(r.frame_duration); Ok(()) })
        };
        let mut frames = vec![];
        let dest = dir.join("tail.mov");
        export("test.tail", &dest, &mut frames).unwrap();
        assert_eq!(frames.len(), 24);
        assert!(frames[..23].iter().all(|d| (d - 1. / 48.).abs() < 1e-6), "{frames:?}");
        assert!(frames[23] < 1. / 48. - 0.002, "{frames:?}");
        let length = crate::probe::probe(&dest).unwrap().duration;
        assert!((length - (23. / 48. + frames[23])).abs() < 0.002, "{length}");

        // HEVC writes the short frame at its length too (VideoToolbox's own
        // timescale is the rate's numerator, 48 here, too coarse for it).
        #[cfg(target_os = "macos")]
        {
            let dest = dir.join("tail.mp4");
            let mut hevc = vec![];
            crate::media_io::pipeline_export_with_inputs(&Default::default(), &info, &dest,
                &[(0., 0.5)], &[], &registry, &[("test.tail".into(), serde_json::json!({}))], false, None, None,
                &Cancellation::default(), &Mutex::default(), None, None, None, None,
                |r| { hevc.push(r.frame_duration); Ok(()) }).unwrap();
            assert_eq!(hevc, frames);
            let length = crate::probe::probe(&dest).unwrap().duration;
            assert!((length - (23. / 48. + frames[23])).abs() < 0.002, "{length}");
        }

        let mut frames = vec![];
        let e = export("test.liar", &dir.join("liar.mov"), &mut frames).unwrap_err().to_string();
        assert!(frames.is_empty(), "stopped before a frame was written: {frames:?}");
        assert!(e.contains("48.000 fps") && e.contains("0.000 s"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    struct Interp;
    struct InterpSession { dims: [usize; 2], work: std::time::Duration, cancel: Cancellation }
    impl Factory for Interp {
        fn descriptor(&self) -> Descriptor {
            Descriptor { id: "test.interp".into(), name: "Interp".into(),
                settings_schema: serde_json::json!({}), presets: vec![] }
        }
        fn output_rate(&self, _: &serde_json::Value, input: abner_processor_api::Rate)
            -> Result<abner_processor_api::Rate, String> { Ok([input[0] * 2, input[1]]) }
        fn create(&self, w: usize, h: usize, _: &serde_json::Value) -> Result<Box<dyn Session>, String> {
            let ms = std::env::var("ABNER_BENCH_WORK_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
            Ok(Box::new(InterpSession { dims: [w, h], work: std::time::Duration::from_millis(ms),
                cancel: Cancellation::default() }))
        }
    }
    impl Session for InterpSession {
        fn format_pairs(&self) -> Vec<abner_processor_api::FormatPair> {
            vec![abner_processor_api::FormatPair::same(abner_processor_api::PixelFormat::RgbF32)]
        }
        fn configure_format(&mut self, _: abner_processor_api::FormatPair) -> Result<(), String> { Ok(()) }
        fn process_video(&mut self, mut f: abner_processor_api::VideoFrame)
            -> Result<Vec<abner_processor_api::VideoFrame>, String> {
            std::thread::sleep(self.work * 2);
            let half = f.duration / 2;
            let mut second = f.clone();
            second.pts += half;
            second.duration -= half;
            f.duration = half;
            Ok(vec![f, second])
        }
        fn finish_video(&mut self) -> Result<Vec<abner_processor_api::VideoFrame>, String> { Ok(vec![]) }
        fn output_dimensions(&self) -> [usize; 2] { self.dims }
        fn cancellation(&self) -> Cancellation { self.cancel.clone() }
        fn progress(&self) -> Progress { Progress { phase: "test".into(), completed: 0, total: None } }
    }

    /// `cargo test --release export_throughput -- --ignored --nocapture`
    /// (`ABNER_BENCH_SIZE`, default 3840x2160; `ABNER_BENCH_WORK_MS`, default 0;
    /// `ABNER_BENCH_NO_PICTURE=1` converts no frame for the page, as when it
    /// polls slower than the export runs; `ABNER_BENCH_CROP=x,y,w,h` crops).
    #[test]
    #[ignore]
    fn export_throughput() {
        let size = std::env::var("ABNER_BENCH_SIZE").unwrap_or_else(|_| "3840x2160".into());
        let dir = std::env::temp_dir().join(format!("abner-bench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join(format!("bench-{size}.mp4"));
        assert!(std::process::Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size={size}:rate=24:duration=2"))
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "24"])
            .arg(&input).status().unwrap().success());
        let info = crate::probe::probe(&input).unwrap();
        let mut registry = Registry::default();
        registry.register(Box::new(Interp)).unwrap();
        for (label, chain) in [("hevc, no stages", vec![]),
            ("hevc, interp stage", vec![("test.interp".to_string(), serde_json::json!({}))])] {
            let dest = dir.join("out.mp4");
            let _ = std::fs::remove_file(&dest);
            let mut frames = 0;
            let start = Instant::now();
            crate::media_io::pipeline_export_with_inputs(&Default::default(), &info, &dest,
                &[(0., 2.)], &[], &registry, &chain, false, Some(40_000),
                std::env::var("ABNER_BENCH_CROP").ok().map(|c| {
                    let v: Vec<u32> = c.split(',').map(|n| n.parse().unwrap()).collect();
                    (v[0], v[1], v[2], v[3])
                }),
                &Cancellation::default(), &Mutex::default(), None,
                std::env::var_os("ABNER_BENCH_NO_PICTURE").map(|_| &(|| false) as &(dyn Fn() -> bool + Sync)), None, None,
                |_| { frames += 1; Ok(()) }).unwrap();
            let s = start.elapsed().as_secs_f64();
            eprintln!("{size} {label}: {frames} frames in {s:.2}s = {:.1} fps", frames as f64 / s);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;

    fn poll_for(page: &mut Page, ms: u64) -> Vec<f64> {
        let end = Instant::now() + std::time::Duration::from_millis(ms);
        let mut shown = vec![];
        while Instant::now() < end {
            page.poll(&mut vec![], 3);
            if let Some(t) = page.current().map(Page::frame_time) && shown.last() != Some(&t) { shown.push(t); }
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        shown
    }

    /// A finished export is reviewed from the file, not from the live preview's short
    /// in-memory tail: a seek bar click after the render, then Play, plays the encode on.
    #[test]
    fn finished_export_scrubs_and_replays_the_encoded_file() {
        let dir = std::env::temp_dir().join(format!("abner-review-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("export.mp4");
        assert!(std::process::Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=duration=4:size=320x180:rate=30",
                "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "30"])
            .arg(&clip).status().expect("ffmpeg test fixture").success());
        let mut page = Page::default();
        page.open = true;
        page.duration = 4.;
        // The live preview kept only the last two rendered frames.
        for count in [118, 119] {
            let t = count as f64 / 30.;
            page.frames.push_back(Rendered { pixels: Arc::new(vec![0; 4]), dims: [1, 1], source_pts: t,
                output_time: t + 1. / 30., count, frame_duration: 1. / 30. });
        }
        page.completed_export(clip.clone(), vec![]);
        page.poll(&mut vec![], 3);
        assert!(page.review.is_some(), "the finished file opens for review");
        page.apply(Action::Seek(0.25));
        poll_for(&mut page, 400);
        assert!(!page.review_pending, "the seek landed");
        let landed = Page::frame_time(page.current().unwrap());
        assert!((landed - 1.).abs() < 0.05, "{landed}");
        page.apply(Action::Play);
        let shown = poll_for(&mut page, 700);
        assert!(page.playing());
        assert!(shown.len() > 10 && *shown.last().unwrap() > landed + 0.4, "{shown:?}");
        drop(page);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// While an export renders, the transport reviews the part already written: a seek
    /// opens it, stops at its edge, and reads on once more has been written. Follow goes
    /// back to the live preview.
    #[test]
    fn transport_reviews_a_running_export_up_to_what_is_written() {
        let dir = std::env::temp_dir().join(format!("abner-live-review-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("export.partial.mkv");
        assert!(std::process::Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=duration=4:size=320x180:rate=30",
                "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "30", "-cluster_time_limit", "1000"])
            .arg(&clip).status().expect("ffmpeg test fixture").success());
        let len = std::fs::metadata(&clip).unwrap().len();
        let mut page = Page::default();
        page.open = true;
        page.duration = 4.;
        page.review_fps = 30.;
        let (_tx, done) = mpsc::channel();
        let live: crate::media_io::LiveSlot = Arc::default();
        page.job = Some(Job { live: live.clone(), pause: Arc::default(), launch: None, latest: Arc::default(),
            stage: Arc::default(), frame: Arc::default(), done, cancel: Cancellation::default(),
            active: Arc::default(), copy_cancel: Arc::default() });
        page.frames.push_back(Rendered { pixels: Arc::new(vec![0; 4]), dims: [1, 1], source_pts: 1.4,
            output_time: 1.4 + 1. / 30., count: 42, frame_duration: 1. / 30. });
        // Nothing written yet: the transport has nothing to play.
        page.apply(Action::Seek(0.25));
        assert!(page.review.is_none() && page.following);
        // The whole file stands in for "written so far", with a shorter declared edge.
        *live.lock().unwrap() = Some(crate::media_io::LiveExport { path: clip.clone(), bytes: len, end_s: 2. });
        page.apply(Action::Seek(0.25));
        assert!(page.review.is_some() && !page.following);
        poll_for(&mut page, 400);
        let landed = Page::frame_time(page.current().unwrap());
        assert!((landed - 1.).abs() < 0.05, "{landed}");
        // Past the edge lands on the last written frame.
        page.apply(Action::Seek(0.9));
        poll_for(&mut page, 400);
        let edge = Page::frame_time(page.current().unwrap());
        assert!(edge < 2. && edge > 1.9, "{edge}");
        // Playing into the edge waits there; more written, it plays on.
        page.apply(Action::Seek(0.45));
        poll_for(&mut page, 300);
        *live.lock().unwrap() = Some(crate::media_io::LiveExport { path: clip.clone(), bytes: len, end_s: 2. });
        page.apply(Action::Play);
        poll_for(&mut page, 400);
        assert!(!page.playing(), "stopped at the written edge");
        *live.lock().unwrap() = Some(crate::media_io::LiveExport { path: clip.clone(), bytes: len + 1, end_s: 4. });
        page.apply(Action::Play);
        let shown = poll_for(&mut page, 700);
        assert!(shown.iter().any(|&t| t > 2.2), "{shown:?}");
        // Follow returns to the live preview.
        page.apply(Action::Follow);
        assert!(page.review.is_none() && page.following);
        drop(page);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
