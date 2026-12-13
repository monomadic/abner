//! App state and per-frame logic: the master clock, view modes, input,
//! and the UI overlay.
//!
//! Sync model: one master time `t` advances by wall-clock dt while
//! playing; every player queues `(pts, rgba)` frames and each frame the
//! app pops everything `pts <= t` (newest wins). All streams answer to
//! the same clock, so switching the displayed video (Tab) can never
//! jump in time — the other stream was already decoding the same moment.

use std::time::Instant;
use crate::canvas::{BarPosition, CanvasVideo, Button, Canvas, ButtonBar, BarAction, TimelineAttachment};

use crate::cut::{Cut, Snap};
use crate::player::Player;
use crate::mask::{self, Corner, Crop, Edge, Mask};
use crate::probe::VideoInfo;
use crate::encode_recovery::{Operation, Recipe};
use crate::recent;
use crate::render::{
    Align, FrameDesc, Item, RectItem, RectPx, TextBg, TextItem, ThumbUpload, Upload, VAlign,
    VideoMode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Videos stacked on top of each other; Tab flips which one shows.
    Overlay,
    SideBySide,
    /// Amplified |A−B| difference.
    Delta,
    /// Vertical wipe, divider follows the pointer.
    Split,
    Checker,
    /// 50/50 (adjustable) mix.
    Blend,
}

impl Mode {
    const ALL: [Mode; 6] =
        [Mode::Overlay, Mode::SideBySide, Mode::Delta, Mode::Split, Mode::Checker, Mode::Blend];
    /// Next (or previous) view in `V`'s cycle.
    fn cycle(self, dir: i32) -> Mode {
        let i = Self::ALL.iter().position(|m| *m == self).unwrap() as i32;
        Self::ALL[(i + dir).rem_euclid(Self::ALL.len() as i32) as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Left,
    Right,
    Up,
    Down,
    Enter,
    Space,
    Escape,
    Tab,
    Backspace,
    /// ⌘W: close the focused clip.
    Close,
    DuplicateSources,
    OpenPipeline,
    OpenFiles,
    /// ⇧ plus a digit: pin that clip as the compare views' B.
    SetB(char),
    /// ⌘ plus a digit: on the launch window, open that recent file; with
    /// clips up it is the bare digit (pick that clip), as it always was.
    CmdDigit(char),
    /// ⌘Z: cut mode's undo.
    Undo,
    Redo,
    /// ⌘R invokes the current workspace’s Render action.
    Render,
    /// ⌘S: save timeline edits beside the source clip.
    SaveProject,
    /// ⇧← / ⇧→: cut mode's previous / next keyframe. Plain arrows elsewhere.
    PreviousKeyframe,
    NextKeyframe,
    /// The timeline's clip moves: ⌘← or ⌃B / ⌘→ or ⌃E to the start / end of
    /// the clip under the playhead, ⌃W to the start of the next clip, ⌘A
    /// picks every clip. lib.rs produces them on the timeline only.
    ClipStart,
    ClipEnd,
    NextClip,
    SelectAll,
    /// ⌥← / ⌥→: the focused clip's previous / next keyframe, on every page
    /// but Export.
    KeyframeBack,
    KeyframeForward,
    /// ⌃⇧[ / ⌃⇧]: the previous / next header tab, in the header's order
    /// (Sources · Timeline · Process · Crop · Mask), stopping at the ends.
    PrevMode,
    NextMode,
    /// ⌘0: show the focused video at its original size (one video pixel
    /// per screen pixel).
    ActualSize,
    /// ⌘ plus a character with no fixed meaning. lib.rs produces it only
    /// for a chord a `[keys]` binding names (`quit = "cmd+q"`); every other
    /// ⌘-chord still falls through as its bare key.
    Cmd(char),
}

#[derive(Debug, Clone)]
pub enum Cmd {
    Quit,
    CloseWindow,
    ToggleFullscreen,
    /// The clip list changed shape outside a drop (⌘W): the runner
    /// re-syncs the GPU's per-slot textures and the window title.
    VideosChanged,
    /// Open the launch window's nth recent tile (a click or ⌘1–4). The
    /// runner loads it through the drop path, so it is recorded again.
    OpenRecent(usize),
    SaveResume(recent::Group, recent::Resume),
    OpenFiles,
    OpenCopiedSource(std::path::PathBuf),
    OpenExportAsSource(std::path::PathBuf),
    OpenExportsAsSources(Vec<std::path::PathBuf>),
    RefreshSource { slot: usize, path: std::path::PathBuf, timeline: bool, start: f64 },
    OpenDirectory(std::path::PathBuf),
    /// File > Reveal in Finder: select this clip in a Finder window.
    Reveal(std::path::PathBuf),
    CopyFile(std::path::PathBuf),
    CopyPathname(std::path::PathBuf),
    /// Mask > Import…: ask for a PNG (starting in this directory), then
    /// `App::import_mask`.
    ImportMask(Option<std::path::PathBuf>),
    /// File > Save In Place…: ask before overwriting this source.
    ConfirmSaveInPlace(std::path::PathBuf),
    /// Mask > Export…: ask where (this path is the suggestion), then
    /// `App::export_mask_to`.
    ExportMask(std::path::PathBuf),
}

/// What a press on the crop marquee took hold of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CropGrab {
    /// Anywhere inside: slide the whole rect, size unchanged.
    Move,
    /// One of the white squares: drag it, opposite corner anchored.
    Corner(Corner),
    /// One of the side squares: drag it along its axis, opposite side anchored.
    Edge(Edge),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CutDrag {
    /// On the lanes: the playhead follows the pointer.
    Scrub,
    /// On a clip's grip: that boundary (its source time) follows the pointer.
    Edge(f64),
    /// On the zoom slider.
    Zoom,
    /// A rubber band from a press on a vacant part of the lanes: every kept
    /// clip (or GOP) it touches is picked. `add` = ⌘ held, so the picks it
    /// started with (`cut_band_base`) stay in.
    Band { x0: f32, y0: f32, add: bool },
}

/// The pointer shape the crop marquee wants under the cursor; main.rs maps it
/// to the window's cursor icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropCursor {
    /// The dimmed area outside the marquee.
    Crosshair,
    Grab,
    Grabbing,
    /// ↖↘ (top-left / bottom-right corners).
    NwseResize,
    /// ↗↙ (top-right / bottom-left corners).
    NeswResize,
    NsResize,
    EwResize,
    /// Over a recent tile on the launch window: it opens on click.
    Pointer,
    Text,
}

/// How long a seek may stay "in flight" before the app stops waiting on
/// it (see `Video::seek_sent`).
/// A timeline press that wobbles less than this (px) is still a click: it
/// keeps the press's target instead of queueing a second cold seek behind it.
const CUT_SCRUB_SLOP: f32 = 3.0;
/// How long the pointer rests on the timeline before its frame is prefetched.
const PREFETCH_DWELL: std::time::Duration = std::time::Duration::from_millis(60);
// A held pointer should settle on its latest frame without requiring release.
const PROCESSOR_SCRUB_DWELL: std::time::Duration = std::time::Duration::from_millis(40);
const SEEK_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

/// One clip's keyframe times, read on a worker the first time ⌥← / ⌥→ is
/// pressed for it outside the timeline.
struct KeyIndex {
    path: std::path::PathBuf,
    keys: Vec<f64>,
    rx: Option<std::sync::mpsc::Receiver<Result<Vec<f64>, String>>>,
    /// Net steps pressed while the read was running.
    queued: i32,
}

pub struct Video {
    pub input_crop: Option<Crop>,
    pub spatial_id: usize,
    /// An independent item referring to existing media; never a filesystem copy.
    pub linked_copy: bool,
    pub info: VideoInfo,
    pub player: Player,
    pub shown_pts: f64,
    pub delivered: bool,
    /// Waiting to adopt the first frame after an exact seek while paused.
    pub pending: bool,
    /// A seek was sent and nothing has landed from it yet. While any
    /// player is in this state `seek_all` holds the newest target back
    /// (`App::queued_seek`) instead of restarting the reader — otherwise a
    /// scrub sends a seek per pointer event, each one abandoning the
    /// previous GOP decode, and nothing ever reaches the screen.
    pub seeking: bool,
    /// Off screen while the timeline shows another clip: seeks skip it and
    /// nothing drains it, so a timeline click decodes one stream, not every
    /// loaded one. `tick` re-seeks it to the clock once it is shown again.
    pub stale: bool,
    /// When the seek in flight was sent. A seek past a stream's last frame
    /// never delivers (the reader discards to EOF and parks), so in-flight
    /// expires after `SEEK_SETTLE` rather than wedging every later seek.
    pub seek_sent: std::time::Instant,
    /// The frame on screen, kept only while mask mode is on: a crop export
    /// writes these pixels, and the GPU's copy can't be read back. Mask
    /// mode is paused, so this costs one copy per seek, not per frame.
    pub last_frame: Option<std::sync::Arc<Vec<u8>>>,
}

type FramePngResult = Result<(Vec<u8>, u32, u32), String>;

/// Closed clips kept for ⌘Z. Each holds its media description and edits,
/// not its decoder: reopening spawns a fresh player.
const CLOSED_KEEP: usize = 16;

/// A clip closed with ⌘W: everything `reopen_closed` needs to put it back.
struct ClosedClip {
    index: usize,
    info: VideoInfo,
    input_crop: Option<Crop>,
    spatial_id: usize,
    linked_copy: bool,
    mask: Option<Mask>,
    /// The timeline edit, when the closed clip was the one it belongs to.
    cut: Option<Cut>,
}

struct SegmentDialog {
    panel: crate::processor_gui::Panel,
    start: f64,
    end: f64,
    owner: usize,
}

pub struct App {
    editor: Option<crate::spatial::Editor>,
    detection_range:Option<crate::watermark::Range>,
    detection_drag:Option<bool>,
    detection_panel:bool,
    detection_samples:usize,
    detection_samples_drag:bool,
    detection_sensitivity_drag: bool,
    detection_area:Option<Crop>,
    detection_area_visible:bool,
    processors: crate::processor_gui::Panel,
    segment_dialog: Option<Box<SegmentDialog>>,
    export_page: crate::export_page::Page,
    movie_warnings: (crate::encode_recovery::WarningSender, std::sync::mpsc::Receiver<crate::encode_recovery::PublishedMovie>),
    source_copy: Option<std::sync::mpsc::Receiver<Result<Cmd, String>>>,
    pub videos: Vec<Video>,
    active: usize,
    source_scroll: f32,
    source_width: Option<f32>,
    /// An edge drag: the pointer's offset from the panel's edge, and the
    /// width it started at (restored if the drag ends collapsed).
    source_resize: Option<(f32, f32)>,
    source_copy_drag: Option<(usize, f32, f32, bool)>,
    source_status: String,
    masks: Vec<Option<Mask>>,
    mask_mode: bool,
    brush_diameter: f32,
    /// The in-place mask editor: the brush erases; 0 overlay / 1 mask only /
    /// 2 hidden; the size slider is held; (mask id, revision, painted share).
    mask_erase: bool,
    mask_view: u8,
    brush_slider_drag: bool,
    mask_coverage: (u64, u64, f32),
    /// `--processor-mask`: open the focused stage's mask once it has fields.
    pending_processor_mask: bool,
    /// `--processor-mask-ask`: paint one dab there and raise the question.
    pending_mask_ask: bool,
    /// `--processor-autodetect[-run]`: 1 opens the setup, 2 also runs it.
    pending_autodetect: u8,
    /// The mask as the in-place editor opened it, to tell an edit from none.
    editor_baseline: Option<std::sync::Arc<Vec<u8>>>,
    /// Leaving the in-place editor with unapplied changes: the tool bar asks
    /// first, and this is where the user was going.
    leave_prompt: Option<Leave>,
    /// What the last in-place detection returned, held for review.
    detection_result: Option<Detection>,
    painting: bool,
    stroke_last: Option<(f32, f32)>,
    cursor_inside: bool,
    mask_status: String,
    watermark_task: Option<crate::watermark::Task>,
    // One explicit undo restores the draft before the most recent detection.
    /// Mask edits (strokes, detections) of the mask `mask_history_id`, oldest first.
    mask_undo: Vec<std::sync::Arc<Vec<u8>>>,
    mask_redo: Vec<std::sync::Arc<Vec<u8>>>,
    mask_history_id: u64,
    /// The mask (id, revision, pixels) as the stroke in progress found it.
    stroke_before: Option<(u64, u64, std::sync::Arc<Vec<u8>>)>,
    mask_save: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// The ProRes crop export (`E`), a Filmcraft render on a worker. Separate
    /// from `mask_save` because it runs for as long as the clip takes to
    /// encode, and a PNG save shouldn't queue behind it.
    crop_export: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// Frame > Copy Frame as PNG: the encode runs on a worker; the runner
    /// takes the bytes (`take_frame_png`) and puts them on the pasteboard,
    /// which only it can reach.
    frame_copy: Option<std::sync::mpsc::Receiver<FramePngResult>>,
    /// A transient line for the status bar (`notify`), shown for `NOTICE_S`.
    notice: Option<(String, Instant)>,
    /// An error or a refused action (`alert`): a toast over the bottom of
    /// the canvas on every page, as well as the usual status line.
    alert: Option<(String, Instant)>,
    /// The crop marquee (`C`), in the ACTIVE video's image pixels. While
    /// it is up the pointer moves/resizes it instead of painting, and `S`
    /// exports what it holds instead of the whole frame.
    crop: Option<Crop>,
    /// What the pointer grabbed, and where inside it (image px), so the
    /// marquee doesn't jump to the cursor on the first move.
    crop_drag: Option<(CropGrab, (f32, f32))>,
    /// When and where the last marquee press landed, for double-click.
    last_click: Option<(std::time::Instant, (f32, f32))>,
    /// The same for a press on the player, where a double-click is fullscreen.
    canvas_click: Option<(std::time::Instant, (f32, f32))>,
    /// Index into `ASPECTS` (`A` cycles): the marquee's locked ratio, 0 for
    /// free. A tool setting, so it outlives hiding the marquee.
    aspect: usize,
    /// Cut mode (`T`): the timeline edit of ONE clip. The model outlives
    /// leaving the mode, so a detour through Input doesn't lose the edit,
    /// and it follows its clip (`cut_video`) when other clips are added,
    /// duplicated or closed. Closing its own clip moves it into `closed`.
    cut: Option<Cut>,
    cut_video: usize,
    /// Clips closed with ⌘W, newest last, for ⌘Z to reopen with their mask,
    /// crop and timeline edit (`reopen_closed`). Bounded by `CLOSED_KEEP`.
    closed: Vec<ClosedClip>,
    /// The focused clip's keyframes for ⌥← / ⌥→ off the timeline.
    key_index: Option<KeyIndex>,
    cut_mode: bool,
    /// `?`: the keyboard shortcuts for the page on top of everything
    /// (`draw_shortcut_sheet`). Any key or click closes it.
    shortcut_sheet: bool,
    /// The compare views' B, by `Video::spatial_id` so it survives clips
    /// moving slots; `None` (or B gone, or B = A) is the clip after A.
    pair_b: Option<usize>,
    /// A lone clip opens on the timeline (main.rs turns this on; tests leave
    /// it off so Sources stays the layout they exercise).
    cut_default: bool,
    /// The inspector's tab (0 chapters, 1 info — the default — 2 subtitles,
    /// 3 segments) and its chapter view.
    cut_tab: usize,
    /// Only discrete seeks/framesteps adopt a decoded timestamp; pointer seeks stay pinned.
    adopt_seek: bool,
    /// The newest seek is a key's step (a frame, a keyframe): while presses
    /// outrun the decoder, each seek that lands is shown on the way to the
    /// newest target, as an edge drag's are. Without it a held key moves the
    /// playhead and leaves the picture where it was until the key is let go.
    step_seek: bool,
    /// Where a timeline scrub was pressed, while the pointer is still within
    /// `CUT_SCRUB_SLOP` of it (`NEG_INFINITY` once it has left). None = the
    /// next `cut_drag_to` is the press itself.
    cut_scrub_press: Option<f32>,
    /// The timeline hover target and since when it has stayed put.
    cut_hover_at: Option<(f64, std::time::Instant)>,
    /// The frame the shown clip's decoder was last warmed for (`prefetch_hover`).
    cut_prefetch: Option<f64>,
    /// The seek that arrived while one was in flight: `(target, exact)`,
    /// newest wins, dispatched by `tick` once every player has landed.
    queued_seek: Option<(f64, bool)>,
    processor_scrub_changed: Instant,
    info_scroll: f32,
    cut_frames: bool,
    frame_changes: bool,
    cut_gop: bool,
    frame_detail_boot: bool,
    cut_thumbs: bool,
    /// The chapter list's first visible entry. The wheel moves it; playback
    /// moves it only when the current chapter changes and is off the page,
    /// so a scrolled list stays put under the pointer.
    chapter_first: usize,
    /// The current chapter `chapter_first` was last kept visible for.
    chapter_seen: Option<usize>,
    /// Wheel travel not yet worth a whole row.
    chapter_wheel: f32,
    cut_posters: bool,
    /// The start-of-clip thumbnails on the picture lane (posters, and the one under the pointer playing).
    cut_thumb: CutThumbs,
    split_preview: Option<SplitPreview>,
    /// The picture clip last clicked, by its (start, end): drawn outlined.
    /// The picked clips (or GOPs, `cut_gop`): (start, end, sound row). A
    /// plain click replaces the set, ⌘-click toggles one, a rubber band
    /// sweeps many; the last entry is the most recent pick.
    cut_picks: Vec<(f64, f64, bool)>,
    /// The picks a ⌘-band started from.
    cut_band_base: Vec<(f64, f64, bool)>,
    /// ⌘ was down at the press that `mouse_down` is handling.
    press_cmd: bool,
    press_shift: bool,
    /// Where an edge drag began: the pointer x and the edge's source time.
    cut_edge_grab: (f32, f64),
    split_tool: bool,
    /// Hover lift per kept clip, keyed by (start ms, sound lane): 0..1, eased
    /// up while the pointer is over it and back down after it leaves.
    cut_hot: Vec<(i64, bool, f32)>,
    /// What a press on the timeline took hold of.
    cut_drag: Option<CutDrag>,
    /// The clock at the last tick, so the view pages after the playhead
    /// only when it moved (and not back from wherever the user scrolled).
    cut_last_t: f64,
    /// `--cut`'s ranges, waiting for the keyframe scan.
    cut_boot: Vec<f64>,
    /// Master clock, seconds of content time.
    t: f64,
    playing: bool,
    /// Clock held at 0 until every stream delivered its first frame, so
    /// all streams anchor on the same instant.
    started: bool,
    mode: Mode,
    /// Photo-style zoom: 1.0 = fit; pinch scales around the pointer.
    zoom: f32,
    /// The window's backing scale factor, from the last `tick`: original
    /// size is one video pixel per PHYSICAL pixel.
    scale: f32,
    /// Content point (0..1 of the video) held at the view's center. All
    /// videos share it, so pan/zoom stays position-synced across streams.
    center: (f32, f32),
    /// Playback rate multiplier (`[`/`]`, `\` resets).
    speed: f64,
    /// Seconds per ↑ / ↓ (config `playback.seek_step`).
    seek_step: f64,
    /// Per-clip decoded-frame cache budget (`playback.frame_cache_mb`).
    cache_bytes: usize,
    /// Processor preview memory budget (`processors.preview_cache_mb`).
    preview_bytes: usize,
    /// Rebindable keys (config `keys`).
    keys: crate::config::Keys,
    /// Loaded clips open paused on their first frame (config
    /// `playback.start_paused`) — at startup AND on every later drop/open.
    start_paused: bool,
    header_theme: crate::config::HeaderTheme,
    show_ui: bool,
    /// The Sources sidebar (Figma Abner / Toolbar / Sidebar toggle): the
    /// Finder-style button in the header hides the rail in every mode that
    /// has one. Remembered across mode switches; opening a clip never
    /// forces a hidden rail open.
    sidebar_visible: bool,
    /// How far the rail is in, 0..1: the design's 200 ms slide
    /// (`RAIL_SLIDE_S`) toward `sidebar_visible`. The panel's width in the
    /// layout follows it; the panel's CONTENT keeps its full width and
    /// slides left, so nothing squashes.
    rail_slide: f32,
    /// Temporary hover overlay, independent of the workspace sidebar preference.
    fullscreen_rail_open: bool,
    fullscreen_inspector_open: bool,
    fullscreen_rail_slide: f32,
    /// The timeline's inspector (the right toggle of the same component):
    /// independent of the rail, same 200 ms slide, this time off the
    /// right edge.
    show_inspector: bool,
    side_slide: f32,
    /// The rail's focused inspector (the detail panel under the cards):
    /// the grip strip along its top edge folds it down behind the action
    /// row and back, over `DETAIL_SLIDE_S`. The grip stays, so it can be
    /// reopened.
    show_detail: bool,
    detail_slide: f32,
    compare: crate::config::Compare,
    fullscreen: bool,
    cursor: (f32, f32),
    /// Last pointer position while a drag-pan is held.
    drag: Option<(f32, f32)>,
    /// Dragging the seek bar (pins the transport open).
    scrubbing: bool,
    /// Playback was running when a timeline scrub took hold; it resumes on release.
    scrub_resume: bool,
    vp: (f32, f32),
    fps: f64,
    /// Loop point: shortest stream duration (∞ when unknown).
    wrap: f64,
    /// A file drag is hovering the window — brightens the launch
    /// window's drop targets. winit reports no drop POSITION, so the
    /// whole window is one target and both zones light together.
    drag_hover: bool,
    /// Width / height of the wordmark texture, handed over by the
    /// renderer once it has decoded the image (`Gpu::logo_aspect`). The
    /// placeholder only ever shows in tests, which draw no pixels.
    logo_aspect: f32,
    /// The launch plate's pixel size and the v of its measured horizon,
    /// handed over by the renderer the same way (`Gpu::plate_horizon`).
    plate_size: (f32, f32),
    plate_horizon: f32,
    /// False for launches with arguments: the empty window shows only the logo.
    video_splash: bool,
    /// The launch backdrop video (none when the asset is missing or failed
    /// to decode: the still plate stays), and its decoder while
    /// the launch window is up.
    backdrop_src: Option<VideoInfo>,
    backdrop: Option<Backdrop>,
    /// The window is occluded: the backdrop's clock stops, so nothing
    /// drains its queue and backpressure parks the decoder.
    hidden: bool,
    /// The launch window's recent row (`recent.rs`).
    recent: RecentRow,
    cmds: Vec<Cmd>,
}

/// One recent file on its way to (or on) the launch window.
struct RecentTile {
    /// The group's clips in slot order; `clips[i]` is `paths[i]`'s.
    paths: recent::Group,
    clips: Vec<RecentClip>,
}

/// One clip of a recent group, as its thumbnail worker reports it.
struct RecentClip {
    /// Filled in by the thumbnail worker, with the frame.
    info: Option<VideoInfo>,
    rgba: Option<Vec<u8>>,
    /// The worker gave up (moved, deleted, unreadable): the clip drops
    /// out of the stack, and the tile once every clip has.
    failed: bool,
}

impl RecentTile {
    fn failed(&self) -> bool {
        self.clips.iter().all(|c| c.failed)
    }

    /// The clips the tile stacks — the first `STACK` that are still
    /// there, front first — as indices into `clips`.
    fn stack(&self) -> Vec<usize> {
        self.clips.iter().enumerate().filter(|(_, c)| !c.failed).map(|(i, _)| i).take(recent::STACK).collect()
    }

    /// The paths that still open: a file that has gone missing is
    /// skipped rather than failing the group.
    fn live_paths(&self) -> Vec<std::path::PathBuf> {
        self.paths.iter().zip(&self.clips).filter(|(_, c)| !c.failed).map(|(p, _)| p.clone()).collect()
    }

    /// How many of the group's clips are still there.
    fn live(&self) -> usize {
        self.clips.iter().filter(|c| !c.failed).count()
    }
}

/// The recent row: candidates in recency order, the thumbnail workers
/// still out, and what the GPU's atlas cells currently hold. More
/// candidates than tiles are probed, so a file that has gone away is
/// replaced by the next one instead of leaving a hole.
#[derive(Default)]
struct RecentRow {
    /// The list as last read (`set_recent`); `stale` until the launch
    /// window picks it up.
    groups: Vec<recent::Group>,
    stale: bool,
    tiles: Vec<RecentTile>,
    workers: Vec<std::sync::mpsc::Receiver<recent::ThumbResult>>,
    /// Which clip's frame each atlas cell holds (tile `slot` owns cells
    /// `slot * STACK..`), so a cell is uploaded only when what it shows
    /// changes.
    atlas: Vec<Option<std::path::PathBuf>>,
    /// Tile rects from the last launch frame, for hit testing — indexed
    /// like `shown()`.
    hits: Vec<RectPx>,
    hover: Option<usize>,
    /// Each slot's hover lift, 0..1, eased toward `hover` over
    /// `TILE_LIFT_S` by `tick`: the tile scales up about its centre as
    /// it rises. Indexed like `shown()`.
    lift: Vec<f32>,
}

impl RecentRow {
    /// Advance every slot's lift toward its target. True while any is
    /// still moving, so the launch loop keeps redrawing.
    fn animate(&mut self, dt: f32) -> bool {
        self.lift.resize(recent::SHOWN, 0.0);
        let step = dt / TILE_LIFT_S;
        let mut moving = false;
        for (slot, l) in self.lift.iter_mut().enumerate() {
            let target = if self.hover == Some(slot) { 1.0 } else { 0.0 };
            let next = if *l < target { (*l + step).min(target) } else { (*l - step).max(target) };
            moving |= next != *l;
            *l = next;
        }
        moving
    }

    /// How many candidates get probed for the four tiles.
    const PROBED: usize = recent::SHOWN * 2;

    /// Indices into `tiles` of what the row shows: the first `SHOWN` that
    /// haven't failed. A pending one keeps its place (as an empty well),
    /// so tiles don't reshuffle as workers finish in their own order.
    fn shown(&self) -> Vec<usize> {
        self.tiles.iter().enumerate().filter(|(_, t)| !t.failed()).map(|(i, _)| i).take(recent::SHOWN).collect()
    }

    fn pending(&self) -> bool {
        !self.workers.is_empty()
    }

    /// Pick up a new list: keep tiles already probed, spawn workers for
    /// the rest.
    fn refresh(&mut self) {
        self.stale = false;
        let mut old = std::mem::take(&mut self.tiles);
        // Probed once per FILE: a clip in two groups shares the job, and
        // the result lands in every tile that lists it.
        let mut fresh: Vec<std::path::PathBuf> = Vec::new();
        for g in self.groups.iter().take(Self::PROBED) {
            match old.iter().position(|t| &t.paths == g) {
                Some(i) => self.tiles.push(old.swap_remove(i)),
                None => {
                    let clips = g.iter().map(|p| {
                        // A clip already probed for another tile keeps
                        // its frame instead of going out again.
                        match old.iter().chain(&self.tiles).find_map(|t| {
                            t.paths.iter().position(|q| q == p).map(|i| &t.clips[i])
                        }) {
                            Some(c) if c.failed || c.rgba.is_some() => RecentClip {
                                info: c.info.clone(), rgba: c.rgba.clone(), failed: c.failed,
                            },
                            _ => {
                                if !fresh.contains(p) { fresh.push(p.clone()); }
                                RecentClip { info: None, rgba: None, failed: false }
                            }
                        }
                    }).collect();
                    self.tiles.push(RecentTile { paths: g.clone(), clips });
                }
            }
        }
        if !fresh.is_empty() {
            self.workers.push(recent::spawn_thumbs(&fresh));
        }
        self.hover = None;
    }

    /// Take whatever the workers finished.
    fn drain(&mut self) {
        let mut done = Vec::new();
        self.workers.retain(|rx| loop {
            match rx.try_recv() {
                Ok(r) => done.push(r),
                Err(std::sync::mpsc::TryRecvError::Empty) => break true,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break false,
            }
        });
        for (path, result) in done {
            let result = result.map_err(|e| {
                log::info!("recent {}: {e}", path.display());
            });
            for t in &mut self.tiles {
                let Some(i) = t.paths.iter().position(|p| *p == path) else { continue };
                match &result {
                    Ok(th) => {
                        t.clips[i].info = Some(th.info.clone());
                        t.clips[i].rgba = Some(th.rgba.clone());
                    }
                    Err(()) => t.clips[i].failed = true,
                }
            }
        }
    }

    /// Uploads for every atlas cell whose tile changed since it was last
    /// filled.
    fn uploads(&mut self) -> Vec<ThumbUpload> {
        let mut out = Vec::new();
        self.atlas.resize(recent::SHOWN * recent::STACK, None);
        for (slot, i) in self.shown().into_iter().enumerate() {
            let t = &self.tiles[i];
            for (depth, c) in t.stack().into_iter().enumerate() {
                let Some(rgba) = &t.clips[c].rgba else { continue };
                let cell = slot * recent::STACK + depth;
                if self.atlas[cell].as_ref() != Some(&t.paths[c]) {
                    out.push(ThumbUpload { slot: cell, buf: rgba.clone() });
                    self.atlas[cell] = Some(t.paths[c].clone());
                }
            }
        }
        out
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        self.hits.iter().position(|r| contains(*r, x, y))
    }
}

/// The launch window's moving floor: a decoder of its own and a clock of
/// its own that wraps at the clip's length. The clip is authored as a
/// seamless loop (`assets/banner/background-02-loop.mp4`), so the wrap is
/// just an exact seek to 0. It only runs while there are no clips — a
/// loaded clip drops it, so it never competes with the streams.
/// The board's chapter flag, shared by the timeline and the inspector list: square
/// on the left (where the pole is), a pill on the right — a D — with the number
/// centred in it, black on amber when lit. Returns its width.
fn chapter_flag(items: &mut Vec<Item>, x: f32, y: f32, h: f32, number: String, lit: bool, past: bool) -> f32 {
    let w = (number.chars().count() as f32 * 10.5 * MONO_ADV + 12.0).max(20.0).round();
    let (bg, fg) = if lit { (hex_color(CUT_AMBER), hex_color(0x000000)) }
        else if past { (hex_color(CUT_FLAG_PAST), hex_color(CUT_INK)) }
        else { (mix(CUT_TL, 0xffffff, 0.16), hex_color(CUT_INK)) };
    let flag = RectPx { x, y, w, h };
    items.push(Item::Rect(RectItem { radius: h / 2.0, ..RectItem::new(flag, bg) }));
    items.push(Item::Rect(RectItem { radius: 3.0, ..RectItem::new(RectPx { w: 12.0, ..flag }, bg) }));
    // The board sets the number in Bold; the renderer has one weight, so the
    // run is drawn twice half a pixel apart — a thin black stroke alone
    // anti-aliases into the amber and reads brown.
    for dx in [-0.3, 0.3] {
        ui_label(items, x + w / 2.0 + dx, y + h / 2.0, 10.5, fg, number.clone(), Align::Center, w);
    }
    w
}

/// One poster in the recent atlas, keyed by its clip's start in ms.
struct ThumbCell {
    key: i64,
    rgba: Vec<u8>,
}

/// The thumbnail under the pointer, playing its clip's range on its own
/// decoder and clock — independent of the master clock.
struct ThumbPlay {
    key: i64,
    slot: usize,
    player: Player,
    start: f64,
    end: f64,
    fps: f64,
    t: f64,
}

type ThumbMsg = (std::path::PathBuf, i64, Result<Vec<u8>, String>);

/// A separate native-resolution decoder: split inspection never moves the clock.
struct SplitPreview {
    path: std::path::PathBuf,
    idx: usize,
    player: Player,
    target: f64,
    waiting: bool,
    shown: bool,
    shown_pts: f64,
}

/// Cut mode's clip thumbnails. The recent row's atlas is free once a clip is
/// loaded, so its cells hold the posters; hovering one plays it in place and
/// leaving restores the poster.
struct CutThumbs {
    cells: Vec<ThumbCell>,
    path: Option<std::path::PathBuf>,
    pending: Vec<i64>,
    failed: Vec<i64>,
    tx: std::sync::mpsc::Sender<ThumbMsg>,
    rx: std::sync::mpsc::Receiver<ThumbMsg>,
    play: Option<ThumbPlay>,
    hover: Option<i64>,
    uploads: Vec<ThumbUpload>,
}

impl CutThumbs {
    fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self { cells: Vec::new(), path: None, pending: Vec::new(), failed: Vec::new(), tx, rx, play: None, hover: None, uploads: Vec::new() }
    }

    fn slot_of(&self, key: i64) -> Option<usize> {
        self.cells.iter().position(|c| c.key == key)
    }

    fn reset(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel(); self.tx = tx; self.rx = rx;
        self.uploads.clear();
        self.cells.clear();
        self.pending.clear();
        self.failed.clear();
        self.play = None;
        self.hover = None;
    }

    /// Put a slot's poster back after its playback ended.
    fn restore(&mut self, slot: usize) {
        if let Some(c) = self.cells.get(slot) {
            self.uploads.push(ThumbUpload { slot, buf: c.rgba.clone() });
        }
    }
}

/// A decoded `w × h` frame as one atlas cell: centre-cropped when taller than
/// 16:9, padded black when shorter.
fn fit_cell(buf: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (cw, ch) = (recent::THUMB_W as usize, recent::THUMB_H as usize);
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0u8; cw * ch * 4];
    for px in out.as_chunks_mut::<4>().0.iter_mut() { px[3] = 255; }
    if w != cw || buf.len() < w * h * 4 { return out; }
    let shift = (h as isize - ch as isize) / 2;
    for y in 0..ch {
        let sy = y as isize + shift;
        if sy < 0 || sy >= h as isize { continue; }
        let sy = sy as usize;
        out[y * cw * 4..(y + 1) * cw * 4].copy_from_slice(&buf[sy * w * 4..(sy * w + cw) * 4]);
    }
    out
}

struct Backdrop {
    player: Player,
    t: f64,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "1" | "overlay" => Mode::Overlay,
            "2" | "sbs" | "side-by-side" => Mode::SideBySide,
            "3" | "delta" => Mode::Delta,
            "4" | "split" => Mode::Split,
            "5" | "checker" => Mode::Checker,
            "6" | "blend" => Mode::Blend,
            _ => return None,
        })
    }
}

impl App {
    pub fn new(videos: Vec<Video>, cfg: &crate::config::Config) -> Self {
        let fps = Self::fps_of(&videos);
        let wrap = Self::wrap_of(&videos);
        Self {
            editor: None,
            detection_range:None, detection_drag:None,
            detection_panel:false,detection_samples:3,detection_samples_drag:false,detection_sensitivity_drag:false,
            detection_area:None, detection_area_visible:false,
            processors: crate::processor_gui::Panel::default(),
            segment_dialog: None,
            export_page: crate::export_page::Page::default(),
            movie_warnings: std::sync::mpsc::channel(),
            source_copy: None,
            masks: (0..videos.len()).map(|_| None).collect(),
            mask_mode: false,
            brush_diameter: cfg.mask.brush_size,
            mask_erase: false, mask_view: 0, brush_slider_drag: false, mask_coverage: (0, 0, 0.), pending_processor_mask: false, pending_mask_ask: false, pending_autodetect: 0, editor_baseline: None, leave_prompt: None, detection_result: None,
            painting: false,
            stroke_last: None,
            cursor_inside: false,
            mask_status: String::new(),
            watermark_task: None,
            mask_undo: Vec::new(), mask_redo: Vec::new(), mask_history_id: 0, stroke_before: None,
            mask_save: None,
            crop_export: None,
            frame_copy: None,
            notice: None,
            alert: None,
            crop: None,
            crop_drag: None,
            last_click: None,
            canvas_click: None,
            aspect: 0,
            cut: None,
            cut_video: 0,
            closed: Vec::new(),
            key_index: None,
            cut_mode: false,
            shortcut_sheet: false,
            pair_b: None,
            cut_default: false,
            cut_drag: None,
            cut_tab: 1,
            adopt_seek: false,
            step_seek: false,
            cut_scrub_press: None,
            cut_hover_at: None,
            cut_prefetch: None,
            queued_seek: None,
            processor_scrub_changed: Instant::now(),
            info_scroll: 0.0,
            cut_frames: false,
            frame_changes: false, cut_gop: false, frame_detail_boot: false,
            cut_thumbs: false,
            chapter_first: 0,
            chapter_seen: None,
            chapter_wheel: 0.0,
            cut_posters: true,
            cut_thumb: CutThumbs::new(),
            split_preview: None,
            cut_picks: Vec::new(),
            cut_band_base: Vec::new(),
            press_cmd: false, press_shift: false,
            cut_edge_grab: (0.0, 0.0),
            split_tool: false,
            cut_hot: Vec::new(),
            cut_last_t: f64::NAN,
            cut_boot: Vec::new(),
            videos,
            active: 0,
            source_scroll: 0.0,
            source_width: None,
            source_resize: None,
            source_copy_drag: None,
            source_status: String::new(),
            t: 0.0,
            playing: !cfg.playback.start_paused,
            started: false,
            mode: cfg.playback.view,
            zoom: 1.0,
            scale: 1.0,
            center: (0.5, 0.5),
            speed: 1.0,
            seek_step: cfg.playback.seek_step,
            cache_bytes: cfg.frame_cache_bytes(),
            preview_bytes: cfg.preview_cache_bytes(),
            keys: cfg.keys.clone(),
            start_paused: cfg.playback.start_paused,
            header_theme: cfg.window.header_theme,
            show_ui: true,
            sidebar_visible: true,
            rail_slide: 1.0,
            fullscreen_rail_open: false,
            fullscreen_inspector_open: false,
            fullscreen_rail_slide: 0.,
            show_inspector: true,
            side_slide: 1.0,
            show_detail: true,
            detail_slide: 1.0,
            compare: cfg.compare.clone(),
            fullscreen: false,
            cursor: (0.0, 0.0),
            drag: None,
            scrubbing: false,
            scrub_resume: false,
            vp: (1280.0, 800.0),
            fps,
            wrap,
            drag_hover: false,
            logo_aspect: 3.0,
            plate_size: (1448.0, 1086.0),
            plate_horizon: 0.616,
            video_splash: true,
            backdrop_src: None,
            backdrop: None,
            hidden: false,
            recent: RecentRow::default(),
            cmds: Vec::new(),
        }
    }

    fn target_segment(&self) -> Option<crate::cut::Segment> {
        self.cut.as_ref()?.segments().into_iter().find(|s| !s.cut && match self.cut_picks.as_slice() {
            [(start, end, _)] => (s.start - start).abs() < 1e-6 && (s.end - end).abs() < 1e-6,
            [] => self.t >= s.start && self.t < s.end,
            _ => false,
        })
    }

    fn open_segment_pipeline(&mut self) {
        let Some(segment) = self.target_segment() else {
            self.notify("Select one kept segment for its pipeline".into());
            return;
        };
        self.open_pipeline_for_range(segment.start, segment.end);
    }

    fn open_pipeline_for_range(&mut self, start: f64, end: f64) {
        let pipeline = self.cut.as_ref().unwrap().clip_pipeline_at((start + end) / 2.);
        match self.processors.segment_picker(pipeline) {
            Ok(panel) => {
                self.playing = false;
                self.segment_dialog = Some(Box::new(SegmentDialog { panel, start, end,
                    owner: self.videos[self.active].spatial_id }));
            }
            Err(message) => self.notify(message),
        }
    }

    fn finish_segment_dialog(&mut self) {
        if self.segment_dialog.as_ref().is_some_and(|d| !d.panel.modal_open()) {
            let d = self.segment_dialog.take().unwrap();
            if d.panel.picker_applied && self.cut_mode && self.videos.get(self.active).is_some_and(|v| v.spatial_id == d.owner)
                && let Some(cut) = self.cut.as_mut() {
                cut.set_pipeline(d.panel.segment_pipeline(d.start, d.end));
            }
        }
    }

    fn begin_editor(&mut self, crop:bool, plugin:Option<(String,String)>) {
        if !self.ready() {return}
        if self.editor.is_some() { self.finish_editor(false); }
        self.processors.input_owner(self.videos[self.active].spatial_id);
        let return_mode=self.workspace_mode();
        let owner=if let Some((id,key))=plugin { crate::spatial::Owner::Plugin{id,key} }
            else if self.cut_mode && crop {
                let segment = self.target_segment();
                let Some(s)=segment else {self.notify("Select one kept clip to crop".into());return};
                crate::spatial::Owner::Timeline{start:s.start,end:s.end}
            } else {crate::spatial::Owner::Source};
        let original_mask=self.masks[self.active].clone();
        let mut saved_crop=self.videos[self.active].input_crop;
        match &owner {
            crate::spatial::Owner::Timeline{start,end}=> {saved_crop=self.cut.as_ref().and_then(|c|c.crop_at((start+end)/2.));}
            crate::spatial::Owner::Plugin{id,key}=> {
                let b=self.processors.binding(id,key);
                saved_crop=b.as_ref().and_then(|b|b.crop).map(|[x,y,w,h]|Crop{x:x as f32,y:y as f32,w:w as f32,h:h as f32});
                let v=&self.videos[self.active];let mut m=Mask::new(v.info.width,v.info.height);
                if let Some(pixels)=b.and_then(|b|b.mask) {m.pixels=pixels;}
                self.masks[self.active]=Some(m);
            }
            _=>{}
        }
        self.editor=Some(crate::spatial::Editor{owner,source:self.active,return_mode,original_mask});
        if return_mode != WorkspacePage::Process { self.processors.close(); }
        self.export_page.open=false;self.cut_mode=false;
        self.detection_area=None;self.detection_area_visible=false;
        self.detection_panel=false;
        self.detection_range=(!crop).then(||crate::watermark::Range{start:0.,end:self.videos[self.active].info.duration});
        self.mask_mode=true;self.playing=false;self.show_ui=true;self.ensure_mask();
        self.crop=if crop {Some(saved_crop.unwrap_or_else(||self.full_crop()))}else{None};
        self.mask_erase=false;self.mask_view=0;self.leave_prompt=None;
        self.editor_baseline=if crop {None} else {self.masks[self.active].as_ref().map(|m|m.pixels.clone())};
        // A mask painted on the Process page keeps the view it was opened from.
        if return_mode != WorkspacePage::Process || crop {self.zoom=1.;self.center=(0.5,0.5);}
        self.seek_all(self.t,true);
    }
    fn finish_editor(&mut self, apply:bool) {
        self.leave_prompt=None;self.editor_baseline=None;self.detection_result=None;
        self.watermark_task = None;
        self.clear_mask_history();
        self.detection_range=None;self.detection_drag=None;
        self.detection_panel=false;self.detection_samples_drag=false;self.detection_sensitivity_drag=false;
        self.detection_area=None;self.detection_area_visible=false;
        let Some(e)=self.editor.take() else{return};
        let draft=self.masks[e.source].take();
        self.masks[e.source]=e.original_mask;
        if apply {match e.owner {
            crate::spatial::Owner::Source=>{
                if let Some(c)=self.crop {self.videos[e.source].input_crop=if c==Crop::full(self.videos[e.source].info.width,self.videos[e.source].info.height){None}else{Some(c)};if !matches!(self.mode,Mode::Overlay|Mode::SideBySide){self.mode=Mode::Overlay;}
                    // An open timeline with no crop of its own takes the source's.
                    if self.cut_video==e.source {let c=self.videos[e.source].input_crop;if let Some(t)=self.cut.as_mut(){t.inherit_crop(c);}}}
                else {self.masks[e.source]=draft;}
            }
            crate::spatial::Owner::Timeline{start,end}=>{if let (Some(c),Some(t))=(self.crop,self.cut.as_mut()){t.set_crop(start,end,c);}}
            crate::spatial::Owner::Plugin{id,key}=>{
                let v=&self.videos[e.source];
                let mut b=self.processors.binding(&id,&key).unwrap_or_default();
                b.dimensions=[v.info.width as usize,v.info.height as usize];b.revision+=1;
                if let Some(c)=self.crop {let (x,y,w,h)=c.pixels(v.info.width,v.info.height);b.crop=Some([x as usize,y as usize,w as usize,h as usize]);}
                else {b.mask=draft.map(|m|m.pixels);}
                self.processors.set_binding(id,key,b);
            }
        }}
        self.mask_mode=false;self.leave_mask_mode();self.active=e.source;
        self.seek_all(self.t,true);
        self.activate(Action::Tool(e.return_mode));
    }
    fn applied_crop(&self,idx:usize)->Option<Crop> {
        if self.mask_mode || self.processors.open {return None}
        if self.cut_mode && idx==self.cut_video {self.cut.as_ref().and_then(|c|c.crop_at(self.t))}
        else {self.videos[idx].input_crop}
    }
    fn image_uv(&self,idx:usize)->[f32;4] {
        let v=&self.videos[idx];self.applied_crop(idx).map_or([0.,0.,1.,1.],|c|[c.x/v.info.width as f32,c.y/v.info.height as f32,(c.x+c.w)/v.info.width as f32,(c.y+c.h)/v.info.height as f32])
    }
    fn image_dims(&self,idx:usize)->(u32,u32) {
        self.applied_crop(idx).map_or((self.videos[idx].info.width,self.videos[idx].info.height),|c|(c.w.round() as u32,c.h.round() as u32))
    }
    fn crop_schedule(&self)->Vec<crate::spatial::ClipCrop> {
        if let Some(c)=self.cut.as_ref().filter(|_|self.cut_video==self.active) {c.crops().to_vec()}
        else {self.videos[self.active].input_crop.map(|crop|crate::spatial::ClipCrop{start:0.,end:self.videos[self.active].info.duration,crop}).into_iter().collect()}
    }

    fn ensure_mask(&mut self) {
        if self.masks[self.active].is_none() {
            let player = &self.videos[self.active].player;
            self.masks[self.active] = Some(Mask::new(player.w, player.h));
        }
    }

    fn resize_brush(&mut self, factor: f32) {
        self.brush_diameter = (self.brush_diameter * factor).clamp(1.0, 4096.0);
        self.stroke_last = None;
    }

    pub fn cursor_left(&mut self) {
        self.cursor_inside = false;
        self.fullscreen_rail_open = false;
        self.fullscreen_inspector_open = false;
        self.processors.pointer_left();
        self.mouse_up();
    }

    /// Show the marquee at the full frame, or hide it again. Hiding drops
    /// the rect: `S` goes back to exporting the whole mask.
    fn toggle_crop(&mut self) {
        self.crop_drag = None;
        self.painting = false;
        self.stroke_last = None;
        self.mask_status.clear();
        self.crop = match self.crop {
            Some(_) => None,
            None => Some(self.full_crop()),
        };
    }

    /// Open mask mode with the marquee up (`--crop`), optionally at an
    /// explicit image-pixel rect. The CLI route into the state, so a
    /// visual check never needs injected keystrokes.
    pub fn start_crop(&mut self, rect: Option<[f32; 4]>) {
        if !self.ready() {
            return;
        }
        if !self.mask_mode {
            self.key(Key::Char('m'));
        }
        if self.crop.is_none() {
            self.toggle_crop();
        }
        if let Some([x, y, w, h]) = rect {
            let mask = self.masks[self.active].as_ref().unwrap();
            self.crop = Some(Crop { x, y, w, h }.clamped(mask.width, mask.height));
        }
    }

    /// The whole frame, or the largest rect of the locked ratio in it.
    fn full_crop(&self) -> Crop {
        let mask = self.masks[self.active].as_ref().unwrap();
        let full = Crop::full(mask.width, mask.height);
        match ASPECTS[self.aspect].1 {
            Some(r) => full.with_aspect(r, mask.width, mask.height),
            None => full,
        }
    }

    /// Step the ratio preset and reshape the marquee to it (free leaves the
    /// rect where it is, just unlocked).
    fn cycle_aspect(&mut self, step: isize) {
        let n = ASPECTS.len() as isize;
        self.set_aspect((self.aspect as isize + step).rem_euclid(n) as usize);
    }

    /// Lock the marquee to preset `index` and snap it to that ratio's
    /// largest fit about its centre: `A`, and the canvas's ratio buttons.
    fn set_aspect(&mut self, index: usize) {
        self.aspect = index;
        let mask = self.masks[self.active].as_ref().unwrap();
        if let (Some(c), Some(r)) = (self.crop, ASPECTS[self.aspect].1) {
            self.crop = Some(c.with_aspect(r, mask.width, mask.height));
        }
        self.crop_drag = None;
        self.mask_status.clear();
    }

    /// The ratio presets as buttons floating on the canvas's bottom edge
    /// while the crop marquee is up — under the fitted picture's margin, so
    /// at fit they cover no handle. One row, centred; presets that don't fit
    /// the canvas are dropped from the end (`A` still reaches them). The
    /// same rectangles are drawn and hit.
    fn aspect_buttons(&self) -> Vec<Button<usize>> {
        if !self.ready() || !self.show_ui || !self.mask_mode || self.crop.is_none() || self.export_page.open {
            return Vec::new();
        }
        let cv = self.canvas();
        let mut widths: Vec<f32> = ASPECTS.iter().map(|(name, _)| 20.0 + 7.0 * aspect_label(name).len() as f32).collect();
        let total = |w: &[f32]| w.iter().sum::<f32>() + ASPECT_GAP * w.len().saturating_sub(1) as f32;
        while widths.len() > 1 && total(&widths) > cv.w - 16.0 { widths.pop(); }
        let mut x = (cv.x + (cv.w - total(&widths)) / 2.0).round();
        let y = cv.y + cv.h - ASPECT_BUTTON_H - 1.0;
        widths.iter().enumerate().map(|(i, &w)| {
            let r = RectPx { x, y, w, h: ASPECT_BUTTON_H };
            x += w + ASPECT_GAP;
            Button::new(r, aspect_label(ASPECTS[i].0), i == self.aspect, i)
        }).collect()
    }

    fn draw_aspect_buttons(&self, items: &mut Vec<Item>) {
        for b in self.aspect_buttons() {
            b.draw(items, self.cursor_inside && b.contains(self.cursor.0, self.cursor.1), false);
        }
    }

    /// Pointer position in the active video's image pixels — the mask's
    /// grid, and the crop's. The one zoom transform, never a second one.
    fn image_point(&self, x: f32, y: f32) -> (f32, f32) {
        let r = self.content_rect(self.active);
        let mask = self.masks[self.active].as_ref().unwrap();
        ((x - r.x) / r.w * mask.width as f32, (y - r.y) / r.h * mask.height as f32)
    }

    /// Search handles share crop geometry, but never alter the source crop or mask.
    fn active_marquee(&self) -> Option<Crop> {
        self.crop.or_else(|| self.detection_area.filter(|_| self.detection_area_visible))
    }
    fn set_marquee(&mut self, c: Crop) {
        if self.crop.is_some() { self.crop=Some(c); }
        else {
            self.detection_area=Some(c);
            self.watermark_task=None;
        }
        self.mask_status.clear();
    }
    fn toggle_detection_area(&mut self) {
        if !self.mask_mode || self.crop.is_some() {return;}
        if self.detection_area.is_none() {
            let c=self.editor_processing_region().map(|[x,y,w,h]|Crop{x:x as f32,y:y as f32,w:w as f32,h:h as f32}).unwrap_or_else(||self.full_crop());
            self.detection_area=Some(c);
        }
        self.detection_area_visible= !self.detection_area_visible;
        self.painting=false;self.stroke_last=None;self.crop_drag=None;
    }
    fn detection_search_region(&self) -> Option<[usize;4]> {
        let Some(c)=self.detection_area else{return self.editor_processing_region();};
        let [bx,by,bw,bh]=self.editor_processing_region().unwrap_or([0,0,self.videos[self.active].info.width as usize,self.videos[self.active].info.height as usize]);
        let x=(c.x.floor() as usize).max(bx);
        let y=(c.y.floor() as usize).max(by);
        let right=((c.x+c.w).ceil() as usize).min(bx+bw);
        let bottom=((c.y+c.h).ceil() as usize).min(by+bh);
        Some([x,y,right.saturating_sub(x),bottom.saturating_sub(y)])
    }

    /// The marquee on screen, through the same transform the video uses.
    fn crop_rect(&self, c: Crop) -> RectPx {
        let r = self.content_rect(self.active);
        let mask = self.masks[self.active].as_ref().unwrap();
        let (sx, sy) = (r.w / mask.width as f32, r.h / mask.height as f32);
        RectPx { x: r.x + c.x * sx, y: r.y + c.y * sy, w: c.w * sx, h: c.h * sy }
    }

    /// What is under the pointer on the marquee: a white square (corners
    /// win over side squares), otherwise the body, else nothing (the dimmed
    /// area isn't part of the export).
    fn crop_hit(&self, x: f32, y: f32) -> Option<CropGrab> {
        let c = self.active_marquee()?;
        let s = self.crop_rect(c);
        for corner in [Corner::Nw, Corner::Ne, Corner::Sw, Corner::Se] {
            let (hx, hy) = corner.of(c);
            let (sx, sy) = self.crop_screen(s, c, hx, hy);
            if (x - sx).abs() <= CROP_GRAB && (y - sy).abs() <= CROP_GRAB {
                return Some(CropGrab::Corner(corner));
            }
        }
        for edge in [Edge::N, Edge::E, Edge::S, Edge::W] {
            let (hx, hy) = edge.of(c);
            let (sx, sy) = self.crop_screen(s, c, hx, hy);
            if (x - sx).abs() <= CROP_GRAB && (y - sy).abs() <= CROP_GRAB {
                return Some(CropGrab::Edge(edge));
            }
        }
        let point = self.image_point(x, y);
        c.contains(point.0, point.1).then_some(CropGrab::Move)
    }

    /// An image-pixel point on the marquee, in screen px.
    fn crop_screen(&self, s: RectPx, c: Crop, hx: f32, hy: f32) -> (f32, f32) {
        (s.x + (hx - c.x) / c.w * s.w, s.y + (hy - c.y) / c.h * s.h)
    }

    /// Take hold of whatever `crop_hit` finds under the press.
    fn crop_grab(&mut self, x: f32, y: f32) {
        let (Some(c), Some(hit)) = (self.active_marquee(), self.crop_hit(x, y)) else { return };
        let point = self.image_point(x, y);
        let (hx, hy) = match hit {
            CropGrab::Move => (c.x, c.y),
            CropGrab::Corner(corner) => corner.of(c),
            CropGrab::Edge(edge) => edge.of(c),
        };
        self.crop_drag = Some((hit, (point.0 - hx, point.1 - hy)));
    }

    /// Shared edge hit area for starting a resize and showing its cursor.
    fn source_resize_hit(&self, x: f32, y: f32) -> bool {
        let l = self.workspace();
        self.ready() && self.show_ui && !self.processors.open && !self.export_page.open
            && self.sidebar_visible && self.rail_slide >= 0.999 && !l.mini
            && (x - l.rail).abs() <= 5.0 && y >= HEADER_H && y < l.transport.y
    }

    fn dropdown_open(&self) -> bool {
        self.export_page.dropdown_open() || self.processors.dropdown_open()
            || self.segment_dialog.as_ref().is_some_and(|d| d.panel.dropdown_open())
    }

    pub fn crop_cursor(&self) -> Option<CropCursor> {
        if self.dropdown_open() { return None; }
        let (x, y) = self.cursor;
        if self.cursor_inside && (self.fullscreen_panel_hit(x) || self.processors.modal_open()) && !self.show_ui {
            return (self.export_page.open && self.export_page.text_field_at(self.page_viewport(), x, y)
                || self.processors.open && self.processors.text_field_at(self.vp, x, y)).then_some(CropCursor::Text);
        }
        if self.show_ui && self.cursor_inside && self.leave_prompt.is_none() {
            if let Some(d) = &self.segment_dialog { return d.panel.text_field_at(self.vp,x,y).then_some(CropCursor::Text); }
            if self.processors.modal_open() {
                return self.processors.text_field_at(self.vp, x, y).then_some(CropCursor::Text);
            }
            if self.export_page.open && self.export_page.text_field_at(self.page_viewport(), x, y)
                || self.processors.open && !self.inplace_mask() && self.processors.text_field_at(self.vp, x, y)
            {
                return Some(CropCursor::Text);
            }
        }
        if self.source_resize.is_some() || (self.cursor_inside && self.source_resize_hit(self.cursor.0, self.cursor.1)) {
            return Some(CropCursor::EwResize);
        }
        if !self.ready() {
            return (self.cursor_inside && self.recent.hover.is_some()).then_some(CropCursor::Pointer);
        }
        if self.inspector_path_hit(self.cursor.0, self.cursor.1) {
            return Some(CropCursor::Pointer);
        }
        if self.show_ui && self.cursor_inside && contains(self.workspace().grip, self.cursor.0, self.cursor.1) {
            return Some(CropCursor::Pointer);
        }
        if self.cut_mode && self.show_ui && self.cursor_inside {
            if self.split_tool && self.cut_clip_at(self.cursor.0, self.cursor.1).is_some() { return Some(CropCursor::Pointer); }
            let held = matches!(self.cut_drag, Some(CutDrag::Edge(_)));
            return (held || self.cut_drag.is_none() && self.cut_edge_at(self.cursor.0, self.cursor.1).is_some())
                .then_some(CropCursor::EwResize);
        }
        if !self.mask_mode || self.active_marquee().is_none() || !self.cursor_inside || !self.ready() {
            return None;
        }
        let grab = match self.crop_drag {
            Some((grab, _)) => Some(grab),
            None => {
                let (x, y) = self.cursor;
                if !contains(self.canvas(), x, y) { return None; }
                if self.aspect_buttons().iter().any(|b| b.contains(x, y)) { return Some(CropCursor::Pointer); }
                self.crop_hit(x, y)
            }
        };
        Some(match grab {
            None => CropCursor::Crosshair,
            Some(CropGrab::Move) if self.crop_drag.is_some() => CropCursor::Grabbing,
            Some(CropGrab::Move) => CropCursor::Grab,
            Some(CropGrab::Corner(Corner::Nw | Corner::Se)) => CropCursor::NwseResize,
            Some(CropGrab::Corner(Corner::Ne | Corner::Sw)) => CropCursor::NeswResize,
            Some(CropGrab::Edge(Edge::N | Edge::S)) => CropCursor::NsResize,
            Some(CropGrab::Edge(Edge::E | Edge::W)) => CropCursor::EwResize,
        })
    }

    fn crop_drag_to(&mut self, x: f32, y: f32) {
        let (Some(c), Some((grab, (ox, oy)))) = (self.active_marquee(), self.crop_drag) else { return };
        let mask = self.masks[self.active].as_ref().unwrap();
        let (w, h) = (mask.width, mask.height);
        let (px, py) = self.image_point(x, y);
        let aspect=if self.crop.is_some(){ASPECTS[self.aspect].1}else{None};
        let next = match grab {
            CropGrab::Move => c.moved_to(px - ox, py - oy, w, h),
            CropGrab::Corner(corner) => match aspect {
                Some(r) => c.with_corner_locked(corner, px - ox, py - oy, r, w, h),
                None => c.with_corner(corner, px - ox, py - oy, w, h),
            },
            CropGrab::Edge(edge) => match aspect {
                Some(r) => c.with_edge_locked(edge, px - ox, py - oy, r, w, h),
                None => c.with_edge(edge, px - ox, py - oy, w, h),
            },
        };
        self.set_marquee(next);
        self.mask_status.clear();
    }

    /// The mask uses exactly the canvas video transform. The workspace shell,
    /// the traffic-light strip and the letterbox are not paint targets; leaving
    /// them breaks stroke continuity.
    pub fn brush_cursor_visible(&self) -> bool {
        // The marquee owns the pointer while it is up — the brush would be
        // painting into a region the crop is about to throw away.
        if !self.mask_mode || !self.cursor_inside || !self.ready() || self.fullscreen_panel_hit(self.cursor.0) || self.active_marquee().is_some() || self.leave_prompt.is_some() {
            return false;
        }
        // Autodetect's setup owns the picture: a drag there is the search area's.
        if self.autodetect_setup() {return false;}
        if self.detection_panel && contains(self.detection_panel_rect(),self.cursor.0,self.cursor.1) {return false;}
        let r = self.content_rect(self.active);
        let (x, y) = self.cursor;
        x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
            && contains(self.canvas(), x, y)
    }

    fn paint_at_cursor(&mut self) {
        if !self.brush_cursor_visible() { self.stroke_last = None; return; }
        let r = self.content_rect(self.active);
        let mask = self.masks[self.active].as_mut().unwrap();
        let point = ((self.cursor.0 - r.x) / r.w * mask.width as f32,
                     (self.cursor.1 - r.y) / r.h * mask.height as f32);
        mask.stroke(self.stroke_last.unwrap_or(point), point, self.brush_diameter * 0.5, if self.mask_erase { 0 } else { 255 });
        self.stroke_last = Some(point);
        self.mask_status.clear();
    }

    fn detection_panel_rect(&self)->RectPx {
        let c=self.canvas();RectPx{x:c.x+10.,y:c.y+8.,w:c.w-20.,h:116.}
    }
    fn detection_track(&self)->RectPx {
        if self.inplace_mask() { let t=self.processors.timeline(self.page_viewport()); return RectPx{y:t.y+12.,h:4.,..t}; }
        let p=self.detection_panel_rect();RectPx{x:p.x+16.,y:p.y+45.,w:p.w-32.,h:12.}
    }
    fn detection_whole(&self)->RectPx {
        let p=self.detection_panel_rect();RectPx{x:p.x+p.w-184.,y:p.y+8.,w:88.,h:26.}
    }
    fn detection_run(&self)->RectPx {
        let p=self.detection_panel_rect();RectPx{x:p.x+p.w-88.,y:p.y+8.,w:76.,h:26.}
    }
    fn detection_area_button(&self)->RectPx {
        let p=self.detection_panel_rect();RectPx{x:p.x+p.w-132.,y:p.y+76.,w:120.,h:28.}
    }
    fn detection_samples_track(&self)->RectPx {
        if self.inplace_mask() { let s=self.processors.side_rect(self.vp); return RectPx{x:s.x+16.,y:s.y+338.,w:(s.w-32.).max(1.),h:12.}; }
        let p=self.detection_panel_rect();RectPx{x:p.x+100.,y:p.y+84.,w:(p.w-254.).max(50.),h:12.}
    }
    fn detection_sample_count(&self)->Option<usize> {
        [Some(8),Some(16),Some(32),Some(64),Some(128),Some(256),Some(512),None][self.detection_samples]
    }
    fn set_detection_samples(&mut self,x:f32) {
        let r=self.detection_samples_track();
        let index=(((x-r.x)/r.w).clamp(0.,1.)*7.).round() as usize;
        if index!=self.detection_samples {self.watermark_task=None;self.mask_status.clear();self.detection_samples=index;}
    }
    fn toggle_detection_panel(&mut self) {
        self.detection_panel= !self.detection_panel;self.detection_result=None;self.detection_sensitivity_drag=false;
        if !self.detection_panel {self.detection_area_visible=false;self.crop_drag=None;}
    }
    fn detection_press(&mut self,x:f32,y:f32)->bool {
        if !self.show_ui||!self.mask_mode||self.crop.is_some()||!self.detection_panel{return false;}
        let Some(range)=self.detection_range else{return false;};
        if self.inplace_mask() {
            // Only the frame slider and the two handles: the rest of the
            // transport still scrubs, and a run or a review locks the setup.
            if self.watermark_task.is_some()||self.detection_result.is_some()||self.leave_prompt.is_some() {return false;}
            let count=self.detection_samples_track();
            if contains(RectPx{x:count.x-6.,y:count.y-8.,w:count.w+12.,h:28.},x,y) {
                self.detection_samples_drag=true;self.set_detection_samples(x);return true;
            }
            let t=self.detection_track();let duration=self.videos[self.active].info.duration.max(0.001);
            let start=t.x+t.w*(range.start/duration) as f32;let end=t.x+t.w*(range.end/duration) as f32;
            let (near_start,near_end)=((x-start).abs()<=8.,(x-end).abs()<=8.);
            if y>=t.y-10.&&y<=t.y+t.h+12.&&(near_start||near_end) {
                self.mask_status.clear();self.detection_drag=Some(near_end&&(!near_start||(x-end).abs()<(x-start).abs()));self.playing=false;return true;
            }
            return false;
        }
        let duration=self.videos[self.active].info.duration;
        if contains(self.detection_whole(),x,y) {
            self.watermark_task=None;self.mask_status.clear();self.detection_range=Some(crate::watermark::Range{start:0.,end:duration});return true;
        }
        if contains(self.detection_run(),x,y) {self.detect_watermark();return true;}
        if contains(self.detection_area_button(),x,y) {self.activate(Action::DetectionArea);return true;}
        let count=self.detection_samples_track();
        if contains(RectPx{x:count.x-6.,y:count.y-8.,w:count.w+12.,h:28.},x,y) {
            self.detection_samples_drag=true;self.set_detection_samples(x);return true;
        }
        let t=self.detection_track();
        let start=t.x+t.w*(range.start/duration) as f32;let end=t.x+t.w*(range.end/duration) as f32;
        if y>=t.y-8.&&y<=t.y+t.h+8. && x>=t.x-9.&&x<=t.x+t.w+9. {
            self.watermark_task=None;self.mask_status.clear();self.detection_drag=Some((x-end).abs()<(x-start).abs());self.playing=false;return true;
        }
        contains(self.detection_panel_rect(),x,y)
    }
    fn draw_detection_range(&self,items:&mut Vec<Item>) {
        if !self.mask_mode||self.crop.is_some()||!self.detection_panel||self.inplace_mask(){return;}
        let Some(range)=self.detection_range else{return;};
        let duration=self.videos[self.active].info.duration.max(0.001);let track=self.detection_track();let panel=self.detection_panel_rect();
        let x=|t:f64|track.x+track.w*(t/duration) as f32;
        let color=hex_color(0xff8800);
        items.push(Item::Clip(None));
        items.push(Item::Rect(RectItem{radius:8.,border_w:1.,border_color:WORKSPACE_RULE,..RectItem::new(panel,WORKSPACE_PANEL)}));
        items.push(Item::Rect(RectItem{radius:2.,..RectItem::new(track,hex_color(0x1a1a1a))}));
        items.push(Item::Rect(RectItem::new(RectPx{x:x(range.start),w:(x(range.end)-x(range.start)).max(1.),..track},hex_color(0x68421e))));
        // Markers are a visual summary; decoding uses the exact selected count.
        if let Ok(samples)=range.samples_count(duration,self.videos[self.active].info.fps,Some(self.detection_sample_count().unwrap_or(128).min(128))) {
            for t in samples.iter().step_by(samples.len().div_ceil(128).max(1)) {items.push(Item::Rect(RectItem::new(RectPx{x:x(*t)-0.5,y:track.y+4.,w:1.,h:4.},color)));}
        }
        for t in [range.start,range.end] {items.push(Item::Rect(RectItem{radius:2.,..RectItem::new(RectPx{x:x(t)-3.,y:track.y-2.,w:6.,h:16.},color)}));}
        let label=format!("{}–{}",fmt_time(range.start),fmt_time(range.end));
        ui_label(items,panel.x+16.,panel.y+21.,10.,WORKSPACE_TEXT,label,Align::Left,panel.w-212.);
        for (r,label,selected) in [(self.detection_whole(),"Whole clip",false),(self.detection_run(),if self.watermark_task.is_some(){"Stop"}else{"Detect"},false),(self.detection_area_button(),"Detection area",self.detection_area_visible)] {
            items.push(Item::Rect(RectItem{radius:4.,border_w:1.,border_color:if selected{color}else{WORKSPACE_RULE},..RectItem::new(r,hex_color(0x171717))}));
            ui_label(items,r.x+r.w/2.,r.y+r.h/2.,10.,if selected{color}else{WORKSPACE_TEXT},label,Align::Center,r.w-8.);
        }
        let label=self.detection_sample_count().map_or("Frames · ∞".into(),|n|format!("Frames · {n}"));
        ui_label(items,panel.x+16.,panel.y+90.,10.,WORKSPACE_TEXT,label,Align::Left,82.);
        let t=self.detection_samples_track();
        items.push(Item::Rect(RectItem{radius:2.,..RectItem::new(t,hex_color(0x383838))}));
        for i in 0..8 {items.push(Item::Rect(RectItem::new(RectPx{x:t.x+t.w*i as f32/7.,y:t.y+3.,w:1.,h:6.},WORKSPACE_MUTED)));}
        items.push(Item::Rect(RectItem{radius:5.,..RectItem::new(RectPx{x:t.x+t.w*self.detection_samples as f32/7.-5.,y:t.y-3.,w:10.,h:18.},color)}));
    }

    fn editor_processing_region(&self) -> Option<[usize;4]> {
        match &self.editor.as_ref()?.owner {
            crate::spatial::Owner::Plugin {id,..} => self.processors.processing_region(id),
            _ => None,
        }
    }
    fn detect_watermark(&mut self) {
        self.detection_result=None;
        if self.watermark_task.take().is_some() {
            self.mask_status="Watermark detection stopped".into();return;
        }
        if !self.ready() || !self.mask_mode || self.crop.is_some() {return;}
        self.playing=false;self.mouse_up();self.ensure_mask();self.detection_area_visible=false;
        let v=&self.videos[self.active];let mask=self.masks[self.active].as_ref().unwrap();
        match crate::watermark::Task::spawn(v.info.clone(),v.spatial_id,mask.id,mask.revision,self.detection_search_region(),self.detection_range.unwrap_or(crate::watermark::Range{start:0.,end:v.info.duration}),self.detection_area.is_some(),self.detection_sample_count(),self.inplace_mask()) {
            Ok(task)=>{self.mask_status=task.status();self.watermark_task=Some(task);}
            Err(e)=>self.mask_status=e,
        }
    }
    fn watermark_matches(&self, source:usize, id:u64, revision:u64)->bool {
        self.mask_mode && self.crop.is_none() && self.videos.get(self.active).is_some_and(|v|v.spatial_id==source)
            && self.masks.get(self.active).and_then(|m|m.as_ref()).is_some_and(|m|m.id==id&&m.revision==revision)
    }
    fn poll_watermark(&mut self) {
        let Some(task)=self.watermark_task.as_ref() else{return;};
        if !self.watermark_matches(task.source,task.mask_id,task.revision) {
            self.watermark_task=None;self.mask_status="Detection discarded because the mask changed".into();return;
        }
        match task.receiver.try_recv() {
            Ok(result)=>{
                let region = task.region;
                self.watermark_task=None;
                match result {
                    Ok(proposal)=>self.apply_watermark(proposal, region),
                    Err(e)=>self.mask_status=format!("Detection failed: {e}"),
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) if task.expired() => {
                self.watermark_task = None;
                self.mask_status = "Autodetect stalled. Try a shorter range.".into();
            }
            Err(std::sync::mpsc::TryRecvError::Empty)=>self.mask_status=task.status(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                self.watermark_task=None;self.mask_status="Detection failed: worker stopped".into();
            }
        }
    }
    fn apply_watermark(
        &mut self,
        proposal: crate::watermark::Proposal,
        region: Option<[usize; 4]>,
    ) {
        // In place the result is held for review; elsewhere it lands at once.
        let review=self.inplace_mask();
        let mask=self.masks[self.active].as_ref().unwrap();
        if proposal.pixels.len()!=mask.pixels.len() {self.mask_status="Detection returned the wrong mask size".into();return;}
        let found = proposal.pixels.contains(&255);
        let size = [mask.width as usize, mask.height as usize];
        let weak = review && !found && proposal.evidence.as_ref().is_some_and(|evidence| {
            !evidence.is_empty() && evidence.select(size, crate::watermark::MAX_SENSITIVITY).contains(&255)
        });
        if !found && !weak {
            let message = if proposal.barely_changes {
                "The picture barely changes in this range.".into()
            } else {
                format!("Nothing static found in {} frames.", proposal.samples)
            };
            if review {
                self.mask_status.clear();
                self.detection_result = Some(Detection::Nothing(message));
            } else if proposal.barely_changes {
                self.mask_status = message;
            } else {
                self.mask_status = "No confident watermark found; try another point in the clip".into();
            }
            return;
        }
        if review {
            let region = region.unwrap_or([0, 0, mask.width as usize, mask.height as usize]);
            let mut review = DetectionReview {
                preview: mask.clone(),
                original: proposal.pixels,
                region,
                offset: 1,
                evidence: proposal.evidence,
                sensitivity: crate::watermark::DEFAULT_SENSITIVITY,
                weak,
                added: 0,
                samples: proposal.samples,
                barely_changes: proposal.barely_changes,
            };
            review.refresh(mask);
            self.mask_status = if weak { "Weak candidates · raise sensitivity".into() } else { String::new() };
            self.detection_result = Some(Detection::Proposal(review));
            return;
        }
        let added = proposal.pixels.iter().zip(mask.pixels.iter())
            .filter(|(p, old)| **p != 0 && **old == 0).count();
        if added == 0 {
            self.mask_status = "Detected watermark is already masked".into();
            return;
        }
        self.merge_detection(proposal.pixels,added,proposal.samples);
    }
    fn clear_mask_history(&mut self) {
        self.mask_undo.clear();self.mask_redo.clear();self.stroke_before=None;
    }
    /// `previous` is the active mask before the edit that just landed.
    fn record_mask(&mut self,previous:std::sync::Arc<Vec<u8>>) {
        let Some(id)=self.masks.get(self.active).and_then(|m|m.as_ref()).map(|m|m.id) else{return;};
        if self.mask_history_id!=id {self.mask_undo.clear();self.mask_history_id=id;}
        self.mask_redo.clear();
        self.mask_undo.push(previous);
        if self.mask_undo.len()>MASK_HISTORY {self.mask_undo.remove(0);}
    }
    fn mask_history_live(&self)->bool {
        self.mask_mode && self.crop.is_none()
            && self.masks.get(self.active).and_then(|m|m.as_ref()).is_some_and(|m|m.id==self.mask_history_id)
    }
    fn can_undo_mask(&self)->bool {self.mask_history_live()&&!self.mask_undo.is_empty()}
    fn can_redo_mask(&self)->bool {self.mask_history_live()&&!self.mask_redo.is_empty()}
    fn step_mask_history(&mut self,redo:bool) {
        self.commit_stroke();
        if !(if redo {self.can_redo_mask()}else{self.can_undo_mask()}) {return;}
        self.watermark_task=None;self.painting=false;self.stroke_last=None;
        let pixels=if redo {self.mask_redo.pop()}else{self.mask_undo.pop()}.unwrap();
        let mask=self.masks[self.active].as_mut().unwrap();
        let current=std::mem::replace(&mut mask.pixels,pixels);mask.revision+=1;
        if redo {self.mask_undo.push(current);}else{self.mask_redo.push(current);}
        self.refresh_detection_review();
        self.mask_status=if redo {"Mask edit redone"}else{"Mask edit undone"}.into();
    }
    fn refresh_detection_review(&mut self) {
        if let Some(Detection::Proposal(review)) = &mut self.detection_result {
            review.refresh(self.masks[self.active].as_ref().unwrap());
        }
    }
    /// A finished stroke becomes one undo step, if it painted anything.
    fn control_dead(&self,action:&Action)->bool {
        match action {
            Action::CopySource => self.source_copy.is_some(),
            Action::SaveChanges => self.source_copy.is_some() || self.metadata_edit_for_active().is_none(),
            Action::Cut(CutAction::SaveProject) => self.source_copy.is_some() || self.metadata_edit_for_active().is_none(),
            Action::UndoMask => !self.can_undo_mask(),
            Action::RedoMask => !self.can_redo_mask(),
            Action::DetectAccept => !matches!(&self.detection_result, Some(Detection::Proposal(review)) if review.added > 0),
            Action::DetectOffset(delta) => !matches!(&self.detection_result, Some(Detection::Proposal(review))
                if (DETECT_OFFSET_MIN..=DETECT_OFFSET_MAX).contains(&(review.offset + delta))),
            _ => false,
        }
    }
    fn commit_stroke(&mut self) {
        let Some((id,revision,previous))=self.stroke_before.take() else{return;};
        if self.masks.get(self.active).and_then(|m|m.as_ref()).is_some_and(|m|m.id==id&&m.revision!=revision) {
            self.record_mask(previous);
        }
    }

    /// Export the mask — and, with the marquee up, the crop of it plus the
    /// video pixels underneath, cut to the very same rectangle so the two
    /// files line up pixel for pixel.
    fn save_mask(&mut self) {
        self.save_mask_to(mask::output_path(&self.videos[self.active].info.path));
    }
    fn save_mask_to(&mut self, path: std::path::PathBuf) {
        if self.mask_save.is_some() { return; }
        let mask = self.masks[self.active].as_ref().unwrap();
        let video = &self.videos[self.active];
        let (width, height, pixels, frame) = match self.crop {
            None => (mask.width, mask.height, mask.pixels.clone(), None),
            Some(c) => {
                let rect = c.pixels(mask.width, mask.height);
                // The frame is whatever mask mode last put on screen; it is
                // missing only if no frame has arrived yet, and then the
                // mask alone still saves.
                let frame = video.last_frame.as_ref().map(|f| {
                    (
                        mask::crop_output_path(&video.info.path),
                        mask::crop_pixels(f, mask.width, 4, rect),
                    )
                });
                (rect.2, rect.3, std::sync::Arc::new(
                    mask::crop_pixels(&mask.pixels, mask.width, 1, rect),
                ), frame)
            }
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        self.mask_save = Some(receiver);
        self.mask_status = "Saving…".into();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<String> {
                mask::save(&path, width, height, &pixels)?;
                let mut saved = name_of(&path);
                if let Some((crop_path, crop_pixels)) = frame {
                    mask::save_rgba(&crop_path, width, height, &crop_pixels)?;
                    saved = format!("{saved} + {}", name_of(&crop_path));
                }
                Ok(format!("{saved} ({width}×{height})"))
            })()
            .map_err(|e| e.to_string());
            let _ = sender.send(result);
        });
    }

    /// Re-encode the active clip, whole, cut to the marquee, as ProRes 422
    /// Proxy beside the source (`clip.crop.mov`). The frame-accurate twin
    /// of `S`'s still: same rectangle, every frame.
    fn export_crop(&mut self) {
        let Some(c) = self.crop else { return };
        if self.crop_export.is_some() { return; }
        let mask = self.masks[self.active].as_ref().unwrap();
        let rect = c.pixels(mask.width, mask.height);
        let (_, _, w, h) = mask::even_rect(rect);
        let source = self.videos[self.active].info.path.clone();
        let dest = mask::crop_video_path(&source);
        let job = match Recipe::new(&source, &dest, Operation::Crop { rect }).and_then(Recipe::prepare) {
            Ok(job) => job,
            Err(error) => { self.mask_status = format!("Could not save encode: {error:#}"); return; }
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        self.crop_export = Some(receiver);
        let warnings = self.movie_warnings.0.clone();
        self.mask_status = format!("Exporting {} ({w}×{h})…", name_of(&dest));
        std::thread::spawn(move || {
            let result = job.run(&Default::default(), &warnings)
                .map(|_| format!("{} ({w}×{h} ProRes Proxy)", name_of(&dest)))
                .map_err(|e| e.to_string());
            let _ = sender.send(result);
        });
    }

    fn build_mask_layer(&self, items: &mut Vec<Item>) {
        let mask = self.masks[self.active].as_ref().unwrap();
        let r = self.content_rect(self.active);
        // Crop mode shows the footage itself: no red/blue mask tint, just
        // the dimming outside the marquee. The mask is still there (and
        // still exported with `S`), only not drawn.
        // While detection runs over a drawn search area the area stays at
        // full strength inside a dashed outline and the rest is dimmed: what
        // is being analysed is the only thing lit.
        let analysing = self.detection_area.filter(|_| self.watermark_task.is_some() && self.crop.is_none());
        if let Some(c) = analysing {
            if let Some(style) = self.mask_style() { items.push(Item::Mask { r, id: mask.id, revision: mask.revision,
                width: mask.width, height: mask.height, pixels: mask.pixels.clone(), style }); }
            self.build_marquee(items, c, SEARCH_DIM, false);
        } else if let Some(c) = self.active_marquee() {
            self.build_crop_layer(items, c);
            self.draw_aspect_buttons(items);
        } else if let Some(Detection::Proposal(DetectionReview { preview, .. })) = &self.detection_result {
            items.push(Item::Mask { r, id: preview.id, revision: preview.revision,
                width: preview.width, height: preview.height, pixels: preview.pixels.clone(), style: 3. });
        } else {
            if let Some(style) = self.mask_style() { items.push(Item::Mask { r, id: mask.id, revision: mask.revision,
                width: mask.width, height: mask.height, pixels: mask.pixels.clone(), style }); }
        }
        if self.brush_cursor_visible() {
            let diameter = self.brush_diameter * r.w / mask.width as f32;
            // Two contrasting outlines keep the actual brush footprint visible
            // over both overlay colours and bright or dark footage.
            for (extra, width, color) in [(2.0, 3.0, [0.0, 0.0, 0.0, 0.9]), (0.0, 1.0, [1.0; 4])] {
                let d = diameter + extra;
                items.push(Item::Rect(RectItem {
                    r: RectPx { x: self.cursor.0 - d * 0.5, y: self.cursor.1 - d * 0.5, w: d, h: d },
                    radius: d * 0.5, border_w: width, border_color: color,
                    color: [0.0; 4], ..Default::default()
                }));
            }
        }
    }

    /// The marquee: everything outside it dimmed away, a dashed border and
    /// a white square on each corner. The dashes are little rects — the
    /// renderer has no line primitive — and every piece is drawn twice,
    /// dark underlay then white, so the box holds against bright footage
    /// the way the brush cursor does.
    fn build_crop_layer(&self, items: &mut Vec<Item>, c: Crop) {
        self.build_marquee(items, c, CROP_DIM, true);
    }

    /// `edit` adds what a draggable marquee needs: guides, readouts, handles.
    fn build_marquee(&self, items: &mut Vec<Item>, c: Crop, dim_color: [f32; 4], edit: bool) {
        let r = self.crop_rect(c);
        let (vw, vh) = self.vp;
        // Whole pixels, so the four dim rects butt exactly: fractional edges
        // are anti-aliased and the footage shows through the seam as a line.
        let (x1, y1) = ((r.x + r.w).round().clamp(0.0, vw), (r.y + r.h).round().clamp(0.0, vh));
        let (x0, y0) = (r.x.round().clamp(0.0, vw), r.y.round().clamp(0.0, vh));
        for dim in [
            RectPx { x: 0.0, y: 0.0, w: vw, h: y0 },
            RectPx { x: 0.0, y: y1, w: vw, h: vh - y1 },
            RectPx { x: 0.0, y: y0, w: x0, h: y1 - y0 },
            RectPx { x: x1, y: y0, w: vw - x1, h: y1 - y0 },
        ] {
            if dim.w > 0.0 && dim.h > 0.0 {
                items.push(Item::Rect(RectItem::new(dim, dim_color)));
            }
        }
        // Guides: each side's line carries on across the canvas.
        let cv = self.canvas();
        for y in [r.y, r.y + r.h] {
            if edit && y >= cv.y && y <= cv.y + cv.h {
                items.push(Item::Rect(RectItem::new(
                    RectPx { x: cv.x, y: y - 0.5, w: cv.w, h: 1.0 }, CROP_GUIDE)));
            }
        }
        for x in [r.x, r.x + r.w] {
            if edit && x >= cv.x && x <= cv.x + cv.w {
                items.push(Item::Rect(RectItem::new(
                    RectPx { x: x - 0.5, y: cv.y, w: 1.0, h: cv.h }, CROP_GUIDE)));
            }
        }
        let mut edge = |x: f32, y: f32, run: f32, horizontal: bool| {
            let mut at = 0.0;
            while at < run {
                let len = CROP_DASH.min(run - at);
                let seg = if horizontal {
                    RectPx { x: x + at, y, w: len, h: CROP_LINE_W }
                } else {
                    RectPx { x, y: y + at, w: CROP_LINE_W, h: len }
                };
                for (grow, color) in [(1.0, CROP_INK), (0.0, CROP_LINE)] {
                    items.push(Item::Rect(RectItem::new(
                        RectPx {
                            x: seg.x - grow,
                            y: seg.y - grow,
                            w: seg.w + grow * 2.0,
                            h: seg.h + grow * 2.0,
                        },
                        color,
                    )));
                }
                at += CROP_DASH + CROP_GAP;
            }
        };
        let half = CROP_LINE_W * 0.5;
        edge(r.x, r.y - half, r.w, true);
        edge(r.x, r.y + r.h - half, r.w, true);
        edge(r.x - half, r.y, r.h, false);
        edge(r.x + r.w - half, r.y, r.h, false);
        if !edit { return; }
        self.build_crop_labels(items, c, r);
        let (mx, my) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
        for (hx, hy) in [
            (r.x, r.y), (r.x + r.w, r.y), (r.x, r.y + r.h), (r.x + r.w, r.y + r.h),
            (mx, r.y), (r.x + r.w, my), (mx, r.y + r.h), (r.x, my),
        ] {
            for (size, color) in [(CROP_HANDLE + 2.0, CROP_INK), (CROP_HANDLE, CROP_LINE)] {
                items.push(Item::Rect(RectItem::new(
                    RectPx { x: hx - size * 0.5, y: hy - size * 0.5, w: size, h: size },
                    color,
                )));
            }
        }
    }

    /// The marquee's readouts (the Figma Crop marquee): its size and ratio
    /// in the middle, and the image-pixel coordinates of its top-left and
    /// bottom-right corners pinned inside those corners, each on a flat
    /// chip. The renderer measures every run and sizes its chip, so the
    /// corner labels anchor on the corner itself. A marquee too small to
    /// hold them drops the corners first, then the middle, rather than
    /// letting the labels pile up over the handles.
    fn build_crop_labels(&self, items: &mut Vec<Item>, c: Crop, r: RectPx) {
        let mask = self.masks[self.active].as_ref().unwrap();
        let (x, y, w, h) = c.pixels(mask.width, mask.height);
        let chip = |tx: f32, ty: f32, align: Align, valign: VAlign, text: String| {
            Item::Text(TextItem {
                align,
                valign,
                bg: Some(TextBg { pad_x: CROP_CHIP_PAD.0, pad_y: CROP_CHIP_PAD.1, ..TextBg::new(CROP_CHIP) }),
                ..TextItem::new(tx, ty, 10.0, WORKSPACE_TEXT, text)
            })
        };
        let (px, py) = CROP_CHIP_PAD;
        if r.w >= CROP_LABELS_MIN.0 && r.h >= CROP_LABELS_MIN.1 {
            items.push(chip(r.x + px, r.y + py, Align::Left, VAlign::Top, format!("{x}, {y}")));
            items.push(chip(r.x + r.w - px, r.y + r.h - py, Align::Right, VAlign::Bottom,
                format!("{}, {}", x + w, y + h)));
        }
        if r.w >= CROP_LABEL_MIN.0 && r.h >= CROP_LABEL_MIN.1 {
            let (name, locked) = ASPECTS[self.aspect];
            let ratio = ratio_label(w, h, locked.filter(|_|self.crop.is_some()).map(|_| name));
            items.push(chip(r.x + r.w / 2.0, r.y + r.h / 2.0, Align::Center, VAlign::Middle,
                format!("{w}x{h} - {ratio}")));
        }
    }

    pub fn set_logo_aspect(&mut self, aspect: f32) {
        self.logo_aspect = aspect;
    }

    /// The plate's proportions and horizon, measured by the renderer.
    pub fn set_plate(&mut self, size: (f32, f32), horizon: f32) {
        self.plate_size = size;
        self.plate_horizon = horizon;
    }

    /// The recent list (`recent::load`), most recent first. The launch
    /// window re-reads it the next time it draws.
    pub fn set_recent(&mut self, groups: Vec<recent::Group>) {
        self.recent.groups = groups;
        self.recent.stale = true;
    }

    /// The files behind the launch window's nth recent tile, in slot
    /// order, less any that have gone missing.
    pub fn recent_group(&self, n: usize) -> Option<Vec<std::path::PathBuf>> {
        let i = *self.recent.shown().get(n)?;
        Some(self.recent.tiles[i].live_paths())
    }

    pub(crate) fn resume_snapshot(&self) -> Option<(recent::Group, recent::Resume)> {
        let active = self.videos.get(self.active)?;
        let group = self.videos.iter().map(|v| std::path::absolute(&v.info.path))
            .collect::<std::io::Result<Vec<_>>>().ok()?;
        let state = recent::Resume {
            source: group[self.active].clone(),
            position: if active.delivered { active.shown_pts } else { self.t },
            page: self.workspace_mode(),
        };
        Some((group, state))
    }

    pub(crate) fn restore_resume(&mut self, state: recent::Resume) {
        let Some(index) = self.videos.iter().position(|v|
            std::path::absolute(&v.info.path).is_ok_and(|p| p == state.source)) else { return };
        self.select(index);
        self.select_workspace_mode(state.page);
        self.playing = false;
        let info = &self.videos[index].info;
        let target = if info.duration > 0. && state.position >= info.duration {
            (info.duration - 1. / info.fps.max(1.)).max(0.)
        } else {
            state.position.max(0.)
        };
        self.seek_all(target, true);
    }

    fn open_recent(&mut self, n: usize) {
        if n < self.recent.shown().len() {
            self.cmds.push(Cmd::OpenRecent(n));
        }
    }

    /// The video the launch window plays as its floor (probed by main).
    pub fn set_backdrop(&mut self, info: VideoInfo) {
        self.backdrop_src = Some(info);
    }

    /// Occluded windows don't decode the backdrop (see `hidden`).
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
    }

    /// Whether the launch window animates its plate. Off (any command-line
    /// argument) leaves the bare centered mark and no backdrop decoder.
    pub fn set_video_splash(&mut self, enabled: bool) {
        self.video_splash = enabled;
        if !enabled {
            self.backdrop = None;
            self.backdrop_src = None;
        }
    }


    /// A backdrop frame goes back to its decoder's pool.
    /// Advance the backdrop's clock and take the frame now due, spawning
    /// the decoder on the launch window's first frame.
    fn tick_backdrop(&mut self, dt: f32) -> Option<Upload> {
        let src = self.backdrop_src.as_ref()?;
        // Nobody can see the floor: hold the clock and take nothing. The
        // full queue stalls the reader, so a hidden launch window costs no
        // decode, and it resumes where it left off.
        if self.hidden {
            return None;
        }
        if self.backdrop.is_none() {
            let player = Player::spawn(
                &src.path,
                src.width,
                src.height,
                crate::probe::vt_accel(&src.codec),
                src.rotation,
                crate::player::SMALL_CACHE,
            )?;
            self.backdrop = Some(Backdrop { player, t: 0.0 });
        }
        let b = self.backdrop.as_mut()?;
        if b.player.failed() {
            log::warn!("launch backdrop failed to decode; keeping the still plate");
            self.backdrop = None;
            self.backdrop_src = None;
            return None;
        }
        b.t += dt as f64;
        // Wrap half a frame early so the last frame isn't held while the
        // seek lands.
        if src.duration > 0.0 && b.t >= src.duration - 0.5 / src.fps.max(1.0) {
            b.player.seek(0.0, true);
            b.t = 0.0;
        }
        let (_, buf) = b.player.take_upto(b.t + 1e-6)?;
        Some(Upload { idx: 0, w: b.player.w, h: b.player.h, buf })
    }

    /// Something to show. One clip (a single drop, or `abner one.mp4`)
    /// is enough: it lands in slot A and plays; the compare modes just
    /// have nothing to compare against until a second one arrives.
    /// Open a lone clip on the timeline — at launch, and for each drop that
    /// leaves exactly one clip loaded. Two or more clips stay in Sources.
    pub fn set_cut_default(&mut self, on: bool) {
        self.cut_default = on;
        self.settle_cut_default();
    }

    fn settle_cut_default(&mut self) {
        if self.cut_default && self.videos.len() == 1 && !self.cut_mode {
            self.set_cut_mode(true);
        }
    }

    pub fn ready(&self) -> bool {
        !self.videos.is_empty()
    }

    /// The mode actually drawn. A lone clip has nothing to compare
    /// against (b == a: the delta would be a black frame), so every mode
    /// shows it plain; `self.mode` is kept for when a second one arrives.
    fn shown_mode(&self) -> Mode {
        if self.videos.len() < 2 { Mode::Overlay } else { self.mode }
    }

    fn fps_of(videos: &[Video]) -> f64 {
        videos.first().map(|v| v.info.fps).filter(|f| *f > 1.0).unwrap_or(30.0)
    }

    fn wrap_of(videos: &[Video]) -> f64 {
        videos
            .iter()
            .filter(|v| v.info.duration > 0.1 || (v.info.duration > 0. && v.info.codec == "webp"))
            .map(|v| v.info.duration)
            .fold(f64::INFINITY, f64::min)
    }

    /// Take on newly loaded clips — from a drop, or (later) an Open With.
    /// Retain existing sources, append arrivals in drop order, and focus
    /// the first incoming clip. The legacy replace flag no longer discards sources.
    ///
    /// Every stream rewinds to 0: the arrivals decode from the top, and a
    /// clip already running at t=42 that kept its position would be
    /// unsynced against them — the one thing this product must never
    /// show. Frame-lock is re-established by construction, as at startup.
    pub fn add_videos(&mut self, mut videos: Vec<Video>, _replace: bool) {
        self.finish_editor(false);
        self.source_copy_drag = None;
        if videos.is_empty() {
            return;
        }
        self.export_page.new_source();
        let incoming = self.videos.len();
        self.segment_dialog = None;
        // Arrivals are appended, so the timeline edit keeps its clip's slot.
        self.cut_mode = false;
        self.source_status.clear();
        self.source_scroll = 0.0;
        for v in &mut self.videos {
            v.player.seek(0.0, true);
            v.pending = false;
            v.delivered = false;
        }
        self.masks.extend((0..videos.len()).map(|_| None));
        self.mask_mode = false;
        self.painting = false;
        self.stroke_last = None;
        self.mask_status.clear();
        self.videos.append(&mut videos);
        self.fps = Self::fps_of(&self.videos);
        self.wrap = Self::wrap_of(&self.videos);
        self.t = 0.0;
        self.started = false;
        self.playing = !self.start_paused;
        self.active = incoming;
        self.speed = 1.0;
        self.zoom = 1.0;
        self.center = (0.5, 0.5);
        self.drag = None;
        self.scrubbing = false;
        self.drag_hover = false;
        self.settle_cut_default();
        self.reveal_source();
    }

    /// Duplicate the viewed item with independent playback and mask state.
    pub fn duplicate_sources(&mut self) {
        if !self.ready() || self.cut_mode || self.mask_mode { return; }
        self.duplicate_source(self.active, self.active + 1);
    }

    fn duplicate_source(&mut self, source: usize, destination: usize) {
        self.finish_editor(false);
        let info = self.videos[source].info.clone();
        let Some(player) = Player::spawn(&info.path, info.width, info.height,
            crate::probe::vt_accel(&info.codec), info.rotation, self.cache_bytes) else {
            self.source_status = "Could not duplicate source: decoder unavailable".into();
            return;
        };
        let mask = self.masks[source].clone();
        let copy = Video { spatial_id: crate::spatial::next_source_id(), input_crop: self.videos[source].input_crop,
            linked_copy: true, info, player, shown_pts: 0.0, delivered: false, pending: false,
            seeking: false, stale: false, seek_sent: std::time::Instant::now(), last_frame: None };
        self.videos.insert(destination, copy);
        self.masks.insert(destination, mask);
        self.segment_dialog = None;
        // The timeline edit stays with its clip, which may have moved up.
        if self.cut.is_some() && self.cut_video >= destination { self.cut_video += 1; }
        self.cut_mode = false;
        // Insertion changes texture slots, including for paused survivors.
        for v in &mut self.videos { v.delivered = false; }
        self.seek_all(self.t, true);
        self.select(destination);
        self.source_status.clear();
        self.cmds.push(Cmd::VideosChanged);
    }

    fn source_file_count(&self) -> usize {
        self.videos.iter().map(|v| &v.info.path).collect::<std::collections::HashSet<_>>().len()
    }

    /// Drop the focused clip (⌘W). The survivors shift down a slot, and
    /// the GPU's textures are indexed by slot, so every survivor is
    /// exact-seeked to the current `t`: each re-delivers the frame for
    /// this moment into its new slot (a paused one too, via `pending`)
    /// rather than showing its neighbour's last frame. Closing the last
    /// clip returns to the launch window.
    fn close_active(&mut self) {
        if let Some((group, state)) = self.resume_snapshot() {
            self.cmds.push(Cmd::SaveResume(group, state));
        }
        self.finish_editor(false);
        if self.videos.is_empty() {
            return;
        }
        let idx = self.active.min(self.videos.len() - 1);
        let video = self.videos.remove(idx);
        let mask = self.masks.remove(idx);
        // Only the closed clip's own timeline edit goes with it; another
        // clip's edit follows that clip down a slot.
        let cut = if self.cut_video == idx { self.cut.take() } else {
            if self.cut.is_some() && self.cut_video > idx { self.cut_video -= 1; }
            None
        };
        if self.closed.len() == CLOSED_KEEP { self.closed.remove(0); }
        self.closed.push(ClosedClip { index: idx, info: video.info, input_crop: video.input_crop,
            spatial_id: video.spatial_id, linked_copy: video.linked_copy, mask, cut });
        self.segment_dialog = None;
        self.cut_mode = false;
        self.cmds.push(Cmd::VideosChanged);
        self.mouse_up();
        self.stroke_last = None;
        if self.videos.is_empty() {
            self.mask_mode = false;
            self.mask_status.clear();
            self.active = 0;
            self.t = 0.0;
            self.zoom = 1.0;
            self.center = (0.5, 0.5);
            return;
        }
        self.active = idx.min(self.videos.len() - 1);
        self.reveal_source();
        self.fps = Self::fps_of(&self.videos);
        self.wrap = Self::wrap_of(&self.videos);
        let max = if self.wrap.is_finite() { (self.wrap - 0.05).max(0.0) } else { f64::MAX };
        // `started` stays as it is: an exact seek lands on the first frame
        // AT OR AFTER `t`, so gating the clock on delivery would wait
        // forever for a pts it never advances to (as with `seek_by`).
        self.seek_all(self.t.clamp(0.0, max), true);
        if self.mask_mode {
            self.ensure_mask();
            self.mask_status.clear();
        }
    }

    /// ⌘Z after ⌘W: put the most recently closed clip back in its slot,
    /// with its mask, crop and timeline edit. False when nothing is closed.
    fn reopen_closed(&mut self) -> bool {
        let Some(c) = self.closed.pop() else { return false };
        let Some(player) = Player::spawn(&c.info.path, c.info.width, c.info.height,
            crate::probe::vt_accel(&c.info.codec), c.info.rotation, self.cache_bytes) else {
            self.alert(format!("Could not reopen {}: decoder unavailable", name_of(&c.info.path)));
            return true;
        };
        let video = Video { spatial_id: c.spatial_id, input_crop: c.input_crop, linked_copy: c.linked_copy,
            info: c.info, player, shown_pts: 0.0, delivered: false, pending: false,
            seeking: false, stale: false, seek_sent: Instant::now(), last_frame: None };
        let idx = c.index.min(self.videos.len());
        if self.videos.is_empty() {
            self.add_videos(vec![video], false);
        } else {
            self.finish_editor(false);
            self.videos.insert(idx, video);
            self.masks.insert(idx, None);
            self.segment_dialog = None;
            self.cut_mode = false;
            if self.cut.is_some() && self.cut_video >= idx { self.cut_video += 1; }
            self.fps = Self::fps_of(&self.videos);
            self.wrap = Self::wrap_of(&self.videos);
            // Insertion changes texture slots, as a duplicate does.
            for v in &mut self.videos { v.delivered = false; }
            self.seek_all(self.t, true);
            self.select(idx);
            self.cmds.push(Cmd::VideosChanged);
        }
        self.masks[idx] = c.mask;
        if let Some(cut) = c.cut {
            if self.cut.is_none() {
                self.cut = Some(cut);
                self.cut_video = idx;
            } else {
                self.notify("Reopened without its timeline edit: another clip's edit is open".into());
            }
        }
        true
    }

    /// A file drag entered or left the window (winit's `HoveredFile` /
    /// `HoveredFileCancelled`).
    pub fn set_drag_hover(&mut self, on: bool) {
        self.drag_hover = on;
    }

    /// The point (logical px) lies on the sources rail, where a file drop
    /// adds a source instead of replacing the open set.
    pub fn over_sources(&self, x: f32, y: f32) -> bool {
        if !self.ready() || !self.show_ui {
            return false;
        }
        let ws = self.workspace();
        let bottom = if self.cut_mode { ws.transport.y } else { self.vp.1 - STATUS_H };
        ws.rail > 0.0 && x >= 0.0 && x < ws.rail && y >= HEADER_H && y < bottom
    }

    pub fn edit_history(&self) -> crate::open::EditHistory {
        use crate::open::EditHistory;
        if self.leave_prompt.is_some() || self.segment_dialog.is_some() || self.processors.modal_open() || self.export_page.open {
            return EditHistory::default();
        }
        if self.mask_mode {
            EditHistory { undo: self.can_undo_mask(), redo: self.can_redo_mask() }
        } else {
            let reopen = !self.cut_mode && self.editor.is_none() && !self.closed.is_empty();
            EditHistory { undo: reopen || self.cut_mode && self.cut.as_ref().is_some_and(Cut::can_undo), redo: false }
        }
    }

    /// A pick from the native menus (`open::MenuAction`).
    pub fn menu(&mut self, action: crate::open::MenuAction) {
        use crate::open::MenuAction as M;
        match action {
            M::Open => self.cmds.push(Cmd::OpenFiles),
            M::Close => self.key(Key::Close),
            M::SaveInPlace => if self.can_save_in_place() {
                self.cmds.push(Cmd::ConfirmSaveInPlace(self.videos[self.active].info.path.clone()));
            },
            M::Reveal => if self.ready() {
                self.cmds.push(Cmd::Reveal(self.videos[self.active].info.path.clone()));
            },
            // ⌘C in a focused text field copies its selection, not the file.
            M::CopyFile if self.editing_text() => { self.edit_text(crate::text_edit::Edit::Copy); }
            M::CopyFile | M::CopyPathname => {
                if let Some(video) = self.videos.get(self.active) {
                    let path = video.info.path.clone();
                    self.cmds.push(if action == M::CopyFile { Cmd::CopyFile(path) } else { Cmd::CopyPathname(path) });
                }
            }
            M::Undo => if self.edit_history().undo { self.key(Key::Undo); },
            M::Redo => if self.edit_history().redo { self.key(Key::Redo); },
            M::Export => self.export(),
            M::CopyFrame => self.copy_frame(),
            M::MaskImport | M::MaskExport | M::MaskClear | M::MaskAutodetect => {
                // The menu is dead in these states too; a pick can still be
                // queued from the turn before.
                if !self.mask_menu().is_some_and(|m| m.enabled) { return; }
                let source = self.videos[self.active].info.path.clone();
                match action {
                    M::MaskImport => self.cmds.push(Cmd::ImportMask(source.parent().map(Into::into))),
                    M::MaskExport => self.cmds.push(Cmd::ExportMask(mask::output_path(&source))),
                    M::MaskClear => self.activate(Action::ClearMask),
                    _ => self.toggle_detection_panel(),
                }
            }
        }
    }

    /// The native Mask menu: `None` (hidden) unless a mask is being painted.
    pub fn mask_menu(&self) -> Option<crate::open::MaskMenu> {
        (self.ready() && self.mask_mode && self.crop.is_none()
            && self.masks.get(self.active).is_some_and(|m| m.is_some()))
            .then(|| crate::open::MaskMenu { autodetect: self.detection_panel, enabled: self.leave_prompt.is_none() })
    }

    /// Mask > Import: the PNG replaces the mask being painted, as one undo
    /// step. It must be the picture's size.
    pub fn import_mask(&mut self, path: &std::path::Path) {
        if !self.mask_menu().is_some_and(|m| m.enabled) { return; }
        let (width, height) = { let m = self.masks[self.active].as_ref().unwrap(); (m.width, m.height) };
        match mask::load(path, width, height) {
            Ok(pixels) => {
                let pixels = std::sync::Arc::new(pixels);
                self.set_mask_pixels(&format!("Imported {}", name_of(path)), move |_| pixels);
                // An import that changes nothing still deserves an answer.
                if !self.mask_status.starts_with("Imported") { self.mask_status = format!("{} matches the mask", name_of(path)); }
            }
            Err(error) => {
                log::error!("mask import failed: {error:#}");
                self.mask_status = format!("Import failed: {error}");
            }
        }
    }

    /// Mask > Export: the whole mask as a PNG at `path`.
    pub fn export_mask_to(&mut self, mut path: std::path::PathBuf) {
        if !self.mask_menu().is_some_and(|m| m.enabled) { return; }
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
            path.as_mut_os_string().push(".png");
        }
        self.commit_stroke();
        self.save_mask_to(path);
    }

    /// Any loaded source can be written through the Export workspace.
    pub fn can_export(&self) -> bool {
        self.ready()
    }

    /// File > Export opens the workspace; on that page it starts the job.
    fn export(&mut self) {
        if self.export_page.open { self.start_pipeline_export(); }
        else {
            if self.metadata_edit_for_active().is_some() {
                let container = if self.videos[self.active].info.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mov")) {
                    crate::export_page::Container::Mov
                } else { crate::export_page::Container::Mp4 };
                self.export_page.prefer_lossless_copy(container);
            }
            self.select_workspace_mode(WorkspacePage::Export);
        }
    }

    fn export_timeline_metadata_clips(&mut self) -> bool {
        let Some(cut) = self.cut.as_ref().filter(|c| self.cut_video == self.active && !c.has_segment_pipelines()) else { return false; };
        let path = self.videos[self.active].info.path.clone();
        let Some(ext) = path.extension() else { return false; };
        if !["mp4", "mov", "m4v"].iter().any(|e| ext.eq_ignore_ascii_case(e)) { return false; }
        let mut spans = Vec::new();
        for (a, b) in cut.keeps() {
            let mut edges = vec![a, b];
            for crop in cut.crops() {
                if crop.start > a && crop.start < b { edges.push(crop.start); }
                if crop.end > a && crop.end < b { edges.push(crop.end); }
            }
            edges.sort_by(f64::total_cmp);
            edges.dedup_by(|x, y| (*x - *y).abs() < 1e-3);
            for pair in edges.windows(2) {
                let (start, end) = (pair[0], pair[1]);
                if end - start > 1e-3 {
                    spans.push(crate::media_io::MetadataEdit { range: (start, end), crop: cut.crop_at((start + end) * 0.5) });
                }
            }
        }
        if spans.len() <= 1 { return false; }
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let ext = ext.to_string_lossy().into_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        self.source_copy = Some(rx);
        self.notify(format!("Exporting {} kept clips without re-encoding…", spans.len()));
        std::thread::spawn(move || {
            let mut paths = Vec::with_capacity(spans.len());
            for (i, edit) in spans.into_iter().enumerate() {
                let dest = crate::media_io::next_render_path(&path.with_file_name(format!("{stem}-{:02}.{ext}", i + 1)))
                    .map_err(|error| format!("{error:#}"));
                let dest = match dest { Ok(path) => path, Err(error) => { let _ = tx.send(Err(error)); return; } };
                if let Err(error) = crate::media_io::export_metadata_copy(&path, &dest, edit) {
                    let _ = tx.send(Err(format!("{error:#}")));
                    return;
                }
                paths.push(dest);
            }
            let _ = tx.send(Ok(Cmd::OpenExportsAsSources(paths)));
        });
        true
    }

    /// Whether the edited source can still be exported by copying packets,
    /// independent of the user's choice to encode an otherwise copyable file.
    fn source_copy_blocker(&self, slot: usize) -> Option<&'static str> {
        let video = &self.videos[slot];
        let cut = self.cut.as_ref().filter(|_| self.cut_video == slot);
        if video.info.codec == "webp" {
            Some("WebP requires encoding")
        } else if self.processors.modifies_video() || cut.is_some_and(Cut::has_segment_pipelines) {
            Some("Enabled processors require rendering")
        } else if ((slot == self.active && self.export_page.crop.is_some())
            || cut.map_or(video.input_crop.is_some(), |c| !c.crops().is_empty()))
            && !(slot == self.active && self.metadata_edit_for_active().is_some()) {
            Some("Crop edits require rendering")
        } else if let Some(c) = cut.filter(|c| (!c.cuts().is_empty() || !c.splits().is_empty()) && !c.copy_ready()) {
            Some(if c.scanning() { "Checking whether cut boundaries are keyframes." } else { "A cut falls between keyframes, so the surrounding frames need re-encoding." })
        } else { None }
    }

    fn source_clip_status(&self, slot: usize) -> crate::processor_gui::ClipStatus {
        use crate::processor_gui::ClipStatus;
        if let Some(reason) = self.source_copy_blocker(slot) {
            ClipStatus::Encode(reason)
        } else if (slot == self.active && self.metadata_edit_for_active().is_some()) || self.cut.as_ref().is_some_and(|cut| self.cut_video == slot
            && (cut.chapters_edited || !cut.cuts().is_empty() || !cut.splits().is_empty())) {
            ClipStatus::Copy
        } else {
            ClipStatus::Unmodified
        }
    }

    fn update_export_copy_availability(&mut self) {
        let status = self.source_clip_status(self.active);
        self.export_page.set_source_status(status);
    }

    fn copy_source(&mut self) {
        if self.source_copy.is_some() { return; }
        let Some(video) = self.videos.get(self.active) else { return; };
        let path = video.info.path.clone();
        let timeline = self.cut.as_ref().filter(|_| self.cut_mode && self.cut_video == self.active);
        if let Some(cut) = timeline && cut.has_segment_pipelines() {
            let keeps: Vec<_> = cut.segments().into_iter().filter(|s| !s.cut).map(|s| (s.start,s.end)).collect();
            let export = crate::encode_recovery::Export {
                chapters: (cut.chapters_edited || !cut.scanning()).then(|| cut.chapters.clone()),
                inputs: crate::spatial::JobInputs { pipelines: cut.pipelines().iter().filter(|p| keeps.iter().any(|&(start,end)| start >= p.start && end <= p.end)).cloned().collect(), crops: cut.crops().to_vec(), ..Default::default() },
                keeps, container: crate::export_page::Container::Mov, prores: true, lossless: false, bitrate_mbps: 40, crop: None, chain: Vec::new(),
            };
            let info = video.info.clone();
            let registry = self.processors.export_setup().0;
            let (tx, rx) = std::sync::mpsc::channel();
            self.source_copy = Some(rx);
            self.notify("Saving cut through its segment pipelines…".into());
            let warnings = self.movie_warnings.0.clone();
            std::thread::spawn(move || {
                let result = crate::media_io::next_render_path(&info.path.with_extension("mov"))
                    .and_then(|dest| export.render_segments(&info, &dest, &registry, &warnings))
                    .map(Cmd::OpenExportAsSource).map_err(|e| format!("{e:#}"));
                let _ = tx.send(result);
            });
            return;
        }
        if timeline.is_some_and(|cut| !cut.crops().is_empty()) {
            self.export();
            return;
        }
        if timeline.is_none() && let Some(crop) = video.input_crop {
            let rect = crop.pixels(video.info.width, video.info.height);
            let recipe = crate::media_io::next_render_path(&path.with_extension("mov"))
                .and_then(|dest| Recipe::new(&path, &dest, Operation::Crop { rect }).and_then(Recipe::prepare));
            let job = match recipe {
                Ok(job) => job,
                Err(error) => { self.alert(format!("Could not save crop render: {error:#}")); return; }
            };
            let (tx, rx) = std::sync::mpsc::channel();
            self.source_copy = Some(rx);
            self.notify("Saving cropped copy…".into());
            let warnings = self.movie_warnings.0.clone();
            std::thread::spawn(move || {
                let result = job.run(&Default::default(), &warnings).map(Cmd::OpenExportAsSource)
                    .map_err(|error| format!("{error:#}"));
                let _ = tx.send(result);
            });
            return;
        }
        let render = if let Some(cut) = timeline {
            let keeps = cut.segments().into_iter().filter(|s| !s.cut).map(|s| (s.start, s.end)).collect();
            let chapters = cut.chapters_edited.then(|| cut.chapters.clone());
            let op = Operation::Timeline { keeps, chapters, trimmed: !cut.cuts().is_empty() };
            let job = crate::media_io::next_render_path(&path)
                .and_then(|dest| Recipe::new(&path, &dest, op)).and_then(Recipe::prepare);
            match job {
                Ok(job) => Some(job),
                Err(error) => { self.alert(format!("Could not save encode: {error:#}")); return; }
            }
        } else { None };
        let (tx, rx) = std::sync::mpsc::channel();
        self.source_copy = Some(rx);
        let warnings = self.movie_warnings.0.clone();
        self.notify(if render.is_some() { "Saving cut…" } else { "Saving copy…" }.into());
        std::thread::spawn(move || {
            let result = match render {
                Some(job) => job.run(&Default::default(), &warnings).map(Cmd::OpenExportAsSource),
                None => crate::media_io::copy_source_file(&path).map(Cmd::OpenCopiedSource),
            }.map_err(|error| format!("{error:#}"));
            let _ = tx.send(result);
        });
    }

    /// Lossless container metadata edit currently supported for one kept
    /// interval with a single crop. Multi-segment crop schedules need one
    /// output per kept clip and are routed through Export.
    fn metadata_edit_for_active(&self) -> Option<(crate::media_io::MetadataEdit, bool)> {
        let video = self.videos.get(self.active)?;
        let ext = video.info.path.extension()?;
        let matroska = ext.eq_ignore_ascii_case("mkv");
        if (!matroska && !["mp4", "mov", "m4v"].iter().any(|e| ext.eq_ignore_ascii_case(e)))
            || !matches!(video.info.codec.as_str(), "h264" | "hevc" | "vp9" | "av1" | "prores" | "dnxhd" | "mpeg-2" | "mjpeg")
            || self.processors.modifies_video() { return None; }
        if matroska && !self.cut_mode { return None; }
        if self.cut_mode && self.cut_video == self.active {
            let cut = self.cut.as_ref()?;
            if cut.has_segment_pipelines() { return None; }
            let keeps = cut.keeps();
            if keeps.len() != 1 { return None; }
            let (a, b) = keeps[0];
            let mid = (a + b) * 0.5;
            let crop = cut.crop_at(mid);
            if matroska && crop.is_some() { return None; }
            if cut.crops().iter().any(|c| c.end > a && c.start < b && Some(c.crop) != crop) { return None; }
            if (a <= 1e-3 && b >= video.info.duration - 1e-3 && crop.is_none())
                || (crop.is_some() && video.info.rotation.unwrap_or(0.).rem_euclid(360.) != 0.) { return None; }
            return Some((crate::media_io::MetadataEdit { range: (a, b), crop }, true));
        }
        let crop = video.input_crop;
        crop.filter(|_| video.info.rotation.unwrap_or(0.).rem_euclid(360.) == 0.)
            .map(|crop| (crate::media_io::MetadataEdit { range: (0., video.info.duration), crop: Some(crop) }, false))
    }

    fn metadata_save_blocker(&self) -> Option<String> {
        let video = self.videos.get(self.active)?;
        let path = &video.info.path;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("file");
        let matroska = ext.eq_ignore_ascii_case("mkv");
        if !matroska && !["mp4", "mov", "m4v"].iter().any(|e| ext.eq_ignore_ascii_case(e)) {
            return Some(format!("Metadata Save does not support .{ext} yet. Use Export to write this edit to a new file."));
        }
        if !matches!(video.info.codec.as_str(), "h264" | "hevc" | "vp9" | "av1" | "prores" | "dnxhd" | "mpeg-2" | "mjpeg") {
            return Some("This video codec cannot be copied losslessly into the metadata-edited file. Use Export.".into());
        }
        if self.processors.modifies_video() {
            return Some("Enabled processors change video pixels, so this edit needs Export rendering.".into());
        }
        if self.metadata_edit_for_active().is_some() { return None; }
        if matroska {
            if self.cut_mode && self.cut_video == self.active && let Some(cut) = &self.cut {
                if cut.keeps().len() > 1 {
                    return Some("This trim creates multiple clips. Export writes them as separate files.".into());
                }
                if cut.crops().iter().any(|c| c.crop != crate::mask::Crop::full(video.info.width, video.info.height)) {
                    return Some("Matroska trim metadata is supported, but Matroska crop metadata is not available yet. Use Export for this crop.".into());
                }
                if cut.cuts().is_empty() {
                    return Some("There are no trim changes to save.".into());
                }
            }
            if !self.cut_mode && video.input_crop.is_some() {
                return Some("Matroska trim metadata is supported, but Matroska crop metadata is not available yet. Use Export for this crop.".into());
            }
            return Some("Matroska metadata Save currently supports a single trim without a crop. Use Export for this edit.".into());
        }
        if self.cut_mode && self.cut_video == self.active {
            if let Some(cut) = &self.cut {
                if cut.has_segment_pipelines() {
                    return Some("Timeline pipeline edits need Export rendering.".into());
                }
                if cut.keeps().len() > 1 {
                    return Some("This trim creates multiple clips. Export writes them as separate files.".into());
                }
                if cut.crops().iter().any(|c| c.end > 0. && c.start < video.info.duration
                    && cut.crop_at((c.start.max(0.) + c.end.min(video.info.duration)) * 0.5) != cut.crop_at(video.info.duration * 0.5)) {
                    return Some("This timeline uses more than one crop. Export the clips as separate files.".into());
                }
                if cut.crops().iter().any(|c| c.crop != crate::mask::Crop::full(video.info.width, video.info.height))
                    && video.info.rotation.unwrap_or(0.).rem_euclid(360.) != 0. {
                    return Some("A crop on rotated footage cannot be written as container metadata. Use Export.".into());
                }
                if cut.cuts().is_empty() && cut.crops().is_empty() {
                    return Some("There are no trim or crop changes to save.".into());
                }
            }
        } else if video.input_crop.is_none() {
            return Some("There is no source crop to save.".into());
        } else if video.info.rotation.unwrap_or(0.).rem_euclid(360.) != 0. {
            return Some("A crop on rotated footage cannot be written as container metadata. Use Export.".into());
        }
        Some("This edit cannot be represented by the current container metadata writer. Use Export.".into())
    }

    fn draw_disabled_save_tooltip(&self, items: &mut Vec<Item>, control: &Control, below: bool) {
        if !self.cursor_inside || !contains(control.r, self.cursor.0, self.cursor.1) { return; }
        let Some(reason) = self.metadata_save_blocker() else { return; };
        let right = control.r.x + control.r.w / 2. > self.vp.0 - 220.;
        let x = if right { control.r.x + control.r.w - 8. } else { control.r.x + 8. };
        items.push(Item::Text(TextItem {
            tooltip: true,
            align: if right { Align::Right } else { Align::Left },
            valign: VAlign::Middle,
            bg: Some(TextBg { radius: 5., pad_x: 8., pad_y: 5., ..TextBg::new(hex_color(0x26282b)) }),
            max_width: Some((self.vp.0 - 32.).max(160.)),
            ..TextItem::new(x, if below { control.r.y + control.r.h + 12. } else { control.r.y - 18. }, 10.5, hex_color(CUT_INK), reason)
        }));
    }

    /// File > Save In Place… is offered: the focused clip's edit is a
    /// metadata / container change only, and nothing is being written.
    pub(crate) fn can_save_in_place(&self) -> bool {
        self.ready() && self.source_copy.is_none() && self.metadata_edit_for_active().is_some()
    }

    /// Save In Place, after the runner's confirmation (`Cmd::ConfirmSaveInPlace`).
    pub(crate) fn save_in_place_confirmed(&mut self) {
        if self.can_save_in_place() { self.write_metadata_edit(true); }
    }

    /// ⌘S / Save Changes: the metadata edit, written to a NEW numbered file
    /// beside the source (`name.save.ext`), which opens as a source. The
    /// original is only ever replaced by File > Save In Place….
    fn save_metadata_changes(&mut self) {
        self.write_metadata_edit(false);
    }

    fn write_metadata_edit(&mut self, in_place: bool) {
        if self.source_copy.is_some() { return; }
        let Some((edit, timeline)) = self.metadata_edit_for_active() else {
            self.alert("Save is unavailable for this file or edit. Use Export instead.".into());
            return;
        };
        let slot = self.active;
        let path = self.videos[slot].info.path.clone();
        // Keep Abner's recovery state independent of the container edit.
        if timeline && let Some(cut) = self.cut.as_mut() {
            if let Err(error) = cut.save_project() {
                cut.status = format!("Recovery state save failed: {error}");
                let status = cut.status.clone();
                self.notice = Some((status, Instant::now()));
                return;
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.source_copy = Some(rx);
        self.notify(if in_place { "Writing container metadata into the source…" } else { "Saving a copy with the new metadata…" }.into());
        std::thread::spawn(move || {
            let result = if in_place {
                crate::media_io::save_metadata_edit_in_place(&path, edit)
                    .map(|()| Cmd::RefreshSource { slot, path: path.clone(), timeline, start: edit.range.0 })
            } else {
                crate::media_io::save_metadata_copy(&path, edit).map(Cmd::OpenExportAsSource)
            };
            let _ = tx.send(result.map_err(|error| format!("{error:#}")));
        });
    }

    pub(crate) fn refresh_source_after_metadata_write(&mut self, slot: usize, video: Video, timeline: bool, start: f64) {
        if slot >= self.videos.len() { return; }
        let duration = video.info.duration;
        let old_crop = self.videos[slot].input_crop;
        self.videos[slot] = video;
        if slot == self.active { self.active = slot; }
        if self.cut_video == slot {
            if timeline {
                let matroska = self.videos[slot].info.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mkv"));
                self.t = (if matroska { self.t } else { self.t - start }).clamp(0., (duration - 0.001).max(0.));
                let mut cut = self.cut.take().unwrap_or_else(|| Cut::new(&self.videos[slot].info.path, duration));
                if matroska {
                    // The Matroska source keeps its full packet timeline; the
                    // Ordered Edition supplies the presentation trim. Keep the
                    // Abner project edit aligned with that full source clock.
                    cut.status = "Ordered Matroska trim written to source".into();
                } else {
                    cut.reset_after_metadata_write(duration);
                }
                if let Err(error) = cut.save_project() {
                    cut.status = format!("Media saved; recovery state update failed: {error}");
                    self.notify(cut.status.clone());
                }
                self.cut = Some(Cut::open(&self.videos[slot].info.path, duration));
                self.cut_mode = true;
            } else if old_crop.is_some() {
                if let Some(cut) = self.cut.as_mut() {
                    cut.remove_inherited_crop(old_crop.unwrap());
                    if let Err(error) = cut.save_project() { self.notify(format!("Media saved; recovery state update failed: {error}")); }
                }
            }
        }
        self.fps = Self::fps_of(&self.videos);
        self.wrap = Self::wrap_of(&self.videos);
        self.seek_all(self.t.min((self.wrap - 0.001).max(0.)), true);
        self.adopt_seek = false;
        self.cmds.push(Cmd::VideosChanged);
        self.notify("Saved crop and trim metadata without re-encoding".into());
    }

    fn poll_source_copy(&mut self) {
        let Some(rx) = &self.source_copy else { return; };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("worker stopped".into()),
        };
        self.source_copy = None;
        match result {
            Ok(command) => self.cmds.push(command),
            Err(error) => self.alert(format!("Could not save: {error}")),
        }
    }

    /// `--export-run OUT`: where the Export press writes, without a panel.
    pub fn set_export_destination(&mut self, path: std::path::PathBuf) -> Result<(), String> {
        self.export_page.set_destination(path)
    }
    /// The Export page's Export press; `--export-run` makes it on open.
    pub fn start_pipeline_export(&mut self) {
        if !self.ready() { return; }
        if let Some(cut) = self.cut.as_ref().filter(|_| self.cut_video == self.active)
            && cut.has_segment_pipelines() {
            self.export_page.status = "Save Cut on Timeline (it applies the segment pipelines), then export the saved file.".into();
            return;
        }
        self.update_export_copy_availability();
        let info = self.videos[self.active].info.clone();
        self.export_page.inputs = self.processors.job_inputs();
        self.export_page.inputs.crops = self.crop_schedule();
        let keeps = self.cut.as_ref().filter(|_| self.active == self.cut_video)
            .map(|c| c.segments().into_iter().filter(|s|!s.cut).map(|s| (s.start,s.end)).collect())
            .unwrap_or_else(|| vec![(0.,info.duration)]);
        // The timeline's chapters once it has them (edited, or the scan
        // landed); otherwise the worker reads the source's own.
        self.export_page.chapters = self.cut.as_ref().filter(|_| self.active == self.cut_video)
            .filter(|c| c.chapters_edited || !c.scanning())
            .map(|c| c.chapters.clone());
        let (registry, chain) = self.processors.export_setup();
        // The preview's kept sessions would hold a second copy of each model.
        self.processors.release_sessions();
        self.export_page.start(info, keeps, registry, chain);
    }

    pub(crate) fn recover_encode(&mut self, info: VideoInfo, recipe: crate::encode_recovery::Recipe,
        previous: &crate::encode_recovery::Record) -> anyhow::Result<()> {
        let (registry, _) = self.processors.export_setup();
        self.export_page.enqueue(info, recipe, registry, Some(previous))
    }

    fn export_action(&mut self, action: crate::export_page::Action) {
        if action == crate::export_page::Action::Export { self.start_pipeline_export(); }
        else if let Some(path) = self.export_page.apply(action) {
            self.cmds.push(match action {
                crate::export_page::Action::OpenAsSource => Cmd::OpenExportAsSource(path),
                _ => Cmd::Reveal(path),
            });
        }
    }

    /// Frame > Copy Frame as PNG: the focused clip's frame on screen, at
    /// native resolution, encoded on a worker. The GPU's copy can't be read
    /// back, but the player's cache still holds the delivered frame
    /// (`frame_at`); mask mode's `last_frame` is the fallback.
    fn copy_frame(&mut self) {
        if !self.ready() || self.frame_copy.is_some() { return; }
        let v = &self.videos[self.active];
        let frame = if v.delivered { v.player.frame_at(v.shown_pts) } else { None }
            .or_else(|| v.last_frame.clone());
        let Some(frame) = frame else {
            self.notify("No frame to copy yet".into());
            return;
        };
        let (w, h) = (v.player.w, v.player.h);
        let (sender, receiver) = std::sync::mpsc::channel();
        self.frame_copy = Some(receiver);
        std::thread::spawn(move || {
            let result = encode_png_rgb(&frame, w, h).map(|png| (png, w, h)).map_err(|e| e.to_string());
            let _ = sender.send(result);
        });
    }

    /// The finished PNG from `copy_frame`, once; the runner owns the pasteboard.
    pub fn take_frame_png(&mut self) -> Option<FramePngResult> {
        let receiver = self.frame_copy.as_ref()?;
        let result = match receiver.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("worker stopped".into()),
        };
        self.frame_copy = None;
        Some(result)
    }

    /// A line in the status bar for a few seconds (the timeline's own
    /// status line when that is what's up).
    pub fn notify(&mut self, message: String) {
        if self.cut_mode && let Some(cut) = &mut self.cut { cut.status = message.clone(); }
        self.notice = Some((message, Instant::now()));
    }

    /// An error or a refusal: the status line, and a toast near the canvas
    /// for `ALERT_S` that the eye cannot miss (`draw_alert`).
    pub fn alert(&mut self, message: String) {
        self.notify(message.clone());
        self.alert = Some((message, Instant::now()));
    }

    /// The toast: centred over the bottom of the canvas (or the window when
    /// the page has none), red-ringed, fading in its last half second.
    fn draw_alert(&self, items: &mut Vec<Item>, vp: (f32, f32)) {
        let Some((text, at)) = &self.alert else { return };
        let age = at.elapsed().as_secs_f32();
        if age >= ALERT_S { return; }
        let fade = ((ALERT_S - age) / 0.5).min(1.);
        let canvas = if self.ready() && !self.processors.open && !self.export_page.open { self.canvas() }
            else { RectPx { x: 0., y: HEADER_H, w: vp.0, h: vp.1 - HEADER_H - STATUS_H } };
        items.push(Item::Clip(None));
        items.push(Item::Text(TextItem { interface: true, align: Align::Center, valign: VAlign::Middle,
            max_width: Some((canvas.w - 64.).max(120.)),
            bg: Some(TextBg { radius: 8., pad_x: 14., pad_y: 9., ..TextBg::new([0.16, 0.06, 0.07, 0.96 * fade]) }),
            ..TextItem::new(canvas.x + canvas.w / 2., canvas.y + canvas.h - 40., 12., [1., 0.82, 0.82, fade], text.clone()) }));
    }

    fn fresh_notice(&self) -> Option<&str> {
        let (text, at) = self.notice.as_ref()?;
        (at.elapsed().as_secs_f32() < NOTICE_S).then_some(text.as_str())
    }

    pub fn take_cmds(&mut self) -> Vec<Cmd> {
        std::mem::take(&mut self.cmds)
    }

    /// The per-clip decoded-frame cache budget, for players spawned
    /// outside `App` (main's drop/open loaders).
    pub fn cache_bytes(&self) -> usize {
        self.cache_bytes
    }

    /// Seek every stream. The clock moves at once; the players are told
    /// now, or — when one is still landing an earlier seek — once it has,
    /// so a burst of targets costs one restart, not one per target.
    fn seek_all(&mut self, target: f64, exact: bool) {
        self.adopt_seek = true;
        self.step_seek = false;
        self.t = target;
        if self.seek_in_flight() {
            self.queued_seek = Some((target, exact));
        } else {
            self.dispatch_seek(target, exact);
        }
    }

    /// The timeline's hover is where the next click goes: once the pointer
    /// rests there (`PREFETCH_DWELL`) with the playhead paused, the shown
    /// clip's decoder walks to that frame ahead of the click, so a cold
    /// seek finds its GOP already decoded. Playback or leaving the
    /// timeline lets the decoder read ahead again.
    fn prefetch_hover(&mut self) {
        let idle = !self.playing && self.queued_seek.is_none() && !self.seek_in_flight();
        let Some(h) = self.cut_hover_playhead().filter(|_| idle) else {
            self.cut_hover_at = None;
            if (self.playing || !self.cut_mode) && self.cut_prefetch.take().is_some() {
                for v in &self.videos {
                    v.player.end_prefetch();
                }
            }
            return;
        };
        let now = std::time::Instant::now();
        match self.cut_hover_at {
            Some((at, since)) if at == h => {
                let elsewhere = (h - self.t).abs() > 0.5 / self.fps.max(1.0);
                if now - since >= PREFETCH_DWELL && self.cut_prefetch != Some(h) && elsewhere {
                    if let Some(v) = self.videos.get(self.active) {
                        v.player.prefetch(h);
                    }
                    self.cut_prefetch = Some(h);
                }
            }
            _ => self.cut_hover_at = Some((h, now)),
        }
    }

    /// Tell each player where playback seeks away on its own — the loop wrap,
    /// and in the timeline the removed ranges `tick` jumps over — so its reader
    /// stops decoding at the jump and warms the landing (`Player::set_jumps`).
    /// The numbers are `tick`'s own: a wrap at `wrap - 0.05`, a skip from a
    /// cut's start (less `Cut::skip`'s epsilon) to its end, or to 0 past `end`.
    /// The timeline edit the page on screen plays the RESULT of: the Timeline
    /// itself, and Process and Export, which take its output as their input.
    fn result_cut(&self) -> Option<&Cut> {
        self.cut.as_ref().filter(|_| self.active == self.cut_video
            && (self.cut_mode || self.processors.open || self.export_page.open))
    }

    fn sync_jumps(&self) {
        let end = if self.wrap.is_finite() { self.wrap - 0.05 } else { f64::MAX };
        let wrap: Vec<(f64, f64)> = if self.wrap.is_finite() { vec![(end, 0.0)] } else { Vec::new() };
        let preview_loop = self.processors.loop_range()
            .map(|(from, to)| (to.min(end), self.processors.source_seek(from)));
        for (i, v) in self.videos.iter().enumerate() {
            let mut jumps = wrap.clone();
            jumps.extend(preview_loop);
            if i == self.active && let Some(cut) = self.result_cut() {
                jumps.extend(cut.cuts().iter().map(|&(a, b)| (a - 1e-3, if b >= end { 0.0 } else { b })));
            }
            v.player.set_jumps(jumps);
        }
    }

    fn seek_in_flight(&self) -> bool {
        self.videos.iter().any(|v| v.seeking && !v.stale && !v.player.failed() && v.seek_sent.elapsed() < SEEK_SETTLE)
    }

    /// Timeline and processor views draw only the active source.
    fn on_screen(&self, i: usize) -> bool {
        (!self.cut_mode && !self.processors.open) || i == self.active
    }

    fn dispatch_seek(&mut self, target: f64, exact: bool) {
        self.queued_seek = None;
        let paused = !self.playing;
        let now = std::time::Instant::now();
        let shown: Vec<bool> = (0..self.videos.len()).map(|i| self.on_screen(i)).collect();
        for (v, shown) in self.videos.iter_mut().zip(shown) {
            if !shown {
                v.stale = true;
                v.seeking = false;
                v.pending = false;
                continue;
            }
            v.stale = false;
            v.player.seek(target, exact);
            v.seeking = true;
            v.seek_sent = now;
            if paused {
                v.pending = true;
            }
        }
    }

    /// Snap a pointer time to the frame grid, so a pixel's worth of jitter
    /// that names the same frame doesn't become a fresh seek.
    fn quantize(&self, t: f64) -> f64 {
        if let Some(time) = self.videos.get(self.active).and_then(|v| v.player.animation_frame_time(t, 0)) {
            return time;
        }
        let d = 1.0 / self.fps.max(1.0);
        (t / d).round() * d
    }

    /// Step one frame. Targets sit half a frame period past/before the
    /// current frame so pts rounding can't land on the same frame; the
    /// delivered frame's true pts is then adopted as the clock.
    fn step(&mut self, dir: i32) {
        let d = 1.0 / self.fps;
        self.playing = false;
        // Step from the frame on screen when the clock rests within a frame
        // of it (a keyframe step leaves the clock on the key's own time).
        let from = self.videos.get(self.active)
            .filter(|v| v.delivered && !v.pending && self.queued_seek.is_none() && (v.shown_pts - self.t).abs() < d)
            .map_or(self.t, |v| v.shown_pts);
        let target = self.videos.get(self.active).and_then(|v| v.player.animation_frame_time(self.t, dir))
            .unwrap_or_else(|| if dir > 0 { from + 0.5 * d } else { (from - 1.5 * d).max(0.0) });
        self.seek_all(target, true);
        self.step_seek = true;
    }

    /// ⌥← / ⌥→: move to the focused clip's keyframe before / after the
    /// clock. The timeline steps through its own model; the other pages use
    /// the same numbers, from the kept `Cut` when it is this clip's and
    /// else from `key_index`, read once per clip on a worker (a press made
    /// while it is still reading is applied when it lands).
    fn keyframe_step(&mut self, dir: i32) {
        if self.cut_mode {
            self.cut_key(if dir > 0 { Key::NextKeyframe } else { Key::PreviousKeyframe });
            return;
        }
        let path = self.videos[self.active].info.path.clone();
        if let Some(cut) = self.cut.as_ref().filter(|c| c.path == path && !c.keys.is_empty()) {
            let to = cut.key_step(self.t, dir);
            self.keyframe_seek(to);
            return;
        }
        if self.key_index.as_ref().is_none_or(|i| i.path != path) {
            let (tx, rx) = std::sync::mpsc::channel();
            let p = path.clone();
            std::thread::spawn(move || { let _ = tx.send(crate::cut::keyframes(&p)); });
            self.key_index = Some(KeyIndex { path, keys: Vec::new(), rx: Some(rx), queued: 0 });
        }
        let index = self.key_index.as_mut().unwrap();
        if index.rx.is_some() {
            index.queued += dir;
            self.poll_key_index();
        } else if index.keys.is_empty() {
            self.notify("No keyframe index for this clip".into());
        } else {
            let to = crate::cut::key_step(&index.keys, self.t, dir);
            self.keyframe_seek(to);
        }
    }

    /// Take the keyframe read if it has finished, and make the steps that
    /// were pressed while it ran.
    fn poll_key_index(&mut self) {
        let Some(index) = &mut self.key_index else { return };
        let Some(rx) = &index.rx else { return };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("the reader stopped".into()),
        };
        index.rx = None;
        let queued = std::mem::take(&mut index.queued);
        match result {
            Ok(keys) => index.keys = keys,
            Err(e) => {
                log::warn!("keyframes: {}: {e}", index.path.display());
                if queued != 0 { self.notify("No keyframe index for this clip".into()); }
                return;
            }
        }
        let current = self.videos.get(self.active).is_some_and(|v| v.info.path == index.path);
        if queued == 0 || index.keys.is_empty() || !current || self.export_page.open || self.cut_mode {
            if queued != 0 && index.keys.is_empty() { self.notify("No keyframe index for this clip".into()); }
            return;
        }
        let mut to = self.t;
        for _ in 0..queued.abs() { to = crate::cut::key_step(&index.keys, to, queued.signum()); }
        self.keyframe_seek(to);
    }

    fn keyframe_seek(&mut self, to: f64) {
        let end = if self.wrap.is_finite() { (self.wrap - 0.05).max(0.0) } else { f64::MAX };
        let to = to.min(end);
        if (to - self.t).abs() < 1e-9 { return; }
        if self.processors.open {
            // The Process page owns its transport: the panel's seek keeps
            // the output-time clock and the players' source seek together.
            self.processors.seek = Some(to);
            self.apply_processor_transport();
        } else {
            self.playing = false;
            self.seek_all(to, true);
            self.step_seek = true;
            // The clock stays on the keyframe's own time (see `cut_key`).
            self.adopt_seek = false;
        }
    }

    fn seek_by(&mut self, delta: f64) {
        let max = if self.wrap.is_finite() { self.wrap - 0.05 } else { f64::MAX };
        let target = (self.t + delta).clamp(0.0, max.max(0.0));
        self.seek_all(target, true);
    }

    fn adjust_param(&mut self, up: bool) {
        match self.mode {
            Mode::Blend => {
                self.compare.blend = (self.compare.blend + if up { 0.1 } else { -0.1 }).clamp(0.0, 1.0);
            }
            Mode::Checker => {
                self.compare.checker_size =
                    (self.compare.checker_size * if up { 1.5 } else { 1.0 / 1.5 }).clamp(4.0, 512.0);
            }
            _ => {
                self.compare.delta_gain = (self.compare.delta_gain * if up { 1.5 } else { 1.0 / 1.5 }).clamp(1.0, 64.0);
            }
        }
    }

    pub fn start_processor(&mut self, id: &str, settings: serde_json::Value) -> Result<(), String> {
        self.activate(Action::Tool(WorkspacePage::Process));
        self.processors.start(id, settings)?;
        self.playing = false;
        Ok(())
    }
    pub(crate) fn open_processor_picker(&mut self) { self.select_workspace_mode(WorkspacePage::Process); self.processors.open_picker(); }
    /// `--processor-render`: what the panel's Render button does, for captures.
    /// `--processor-mask`, for captures: the tick that finds the stage's
    /// mask input opens its editor.
    pub fn open_processor_mask(&mut self, ask: bool, autodetect: u8) { self.pending_processor_mask = true; self.pending_mask_ask = ask; self.pending_autodetect = autodetect; }
    pub fn render_processor_frame(&mut self) {
        self.processors.render_frame();
    }
    fn apply_processor_transport(&mut self) {
        if let Some(crate::spatial::Owner::Plugin { id, .. }) = self.editor.as_ref().map(|e| e.owner.clone())
            && self.processors.focused_id() != Some(id.as_str()) {
            // Another card was picked. With strokes pending the edited stage
            // keeps the focus until the bar's question is answered.
            let target = self.processors.focused_id().map(str::to_owned);
            if let Some(target) = target.filter(|_| self.mask_dirty() || self.leave_prompt.is_some()) {
                self.processors.focus_id(&id);
                self.guard_leave(Leave::Focus(target));
            } else {
                self.finish_editor(false);
            }
        }
        if let Some((id, key, crop)) = self.processors.editor_request.take() {
            let autodetect = std::mem::take(&mut self.processors.editor_autodetect) && !crop;
            let same_component = self.editor.as_ref().is_some_and(|editor| {
                matches!(&editor.owner, crate::spatial::Owner::Plugin { id: active_id, key: active_key }
                    if *active_id == id && *active_key == key && self.crop.is_some() == crop)
            });
            if same_component && autodetect {
                // Autodetect on the mask already being edited is its panel.
                self.toggle_detection_panel();
            } else if same_component {
                self.finish_editor(false);
            } else {
                self.begin_editor(crop, Some((id, key)));
                if autodetect && self.editor.is_some() { self.detection_panel = true; }
            }
            return;
        }
        if std::mem::take(&mut self.processors.toggle_play) {
            self.playing = !self.playing;
        }
        if let Some(t) = self.processors.take_seek() {
            self.playing = false;
            let t = t.min((self.videos[self.active].info.duration - 1.0 / self.fps.max(1.0)).max(0.0));
            // Pointer events within the same output frame need no new decode.
            if (t - self.t).abs() < 1e-9 { return; }
            // The panel's time is on the chain's OUTPUT grid, which a retimed
            // chain puts between source frames: the players land on the latest
            // original at or before it while the clock stays on the output time.
            self.processor_scrub_changed = Instant::now();
            let source = self.processors.source_seek(t);
            if self.processors.scrubbing() && self.videos[self.active].player.seek_cached(source) {
                // A warm target has no decoder work to throttle or wait for.
                self.dispatch_seek(source, true);
            } else {
                self.seek_all(source, true);
            }
            self.t = t;
            self.adopt_seek = false;
        }
    }
    pub(crate) fn editing_text(&self) -> bool {
        if let Some(d) = &self.segment_dialog { return d.panel.editing_text(); }
        if self.export_page.open { self.export_page.editing_filename() } else { self.processors.editing_text() }
    }
    /// The Render Pipeline dialog's description, when its wrapped height is
    /// not known at this width yet: the runner has the renderer measure it
    /// before the frame is laid out.
    pub(crate) fn description_query(&self, vp: (f32, f32)) -> Option<(String, f32)> {
        match &self.segment_dialog { Some(d) => d.panel.description_query(vp), None => self.processors.description_query(vp) }
    }
    pub(crate) fn set_description_height(&mut self, width: f32, height: f32) {
        match &mut self.segment_dialog { Some(d) => d.panel.set_description_height(width, height), None => self.processors.set_description_height(width, height) }
    }
    /// Hand the focused field's layout from the frame just drawn to its
    /// cursor. True when that placed a waiting click: draw again.
    pub(crate) fn text_layout(&mut self, layout: crate::text_edit::FieldLayout) -> bool {
        if let Some(d) = &mut self.segment_dialog { return d.panel.text_layout(layout); }
        if self.export_page.open { self.export_page.text_layout(layout) } else { self.processors.text_layout(layout) }
    }
    fn next_blink(&self) -> Option<Instant> {
        if let Some(d) = &self.segment_dialog { return d.panel.editing_text().then(||d.panel.next_blink()); }
        self.editing_text().then(|| if self.export_page.open { self.export_page.next_blink() } else { self.processors.next_blink() })
    }
    pub(crate) fn edit_text(&mut self, edit: crate::text_edit::Edit) -> bool {
        if let Some(d) = &mut self.segment_dialog { return d.panel.edit_text(edit); }
        if self.export_page.open { self.export_page.edit_text(edit) } else { self.processors.edit_text(edit) }
    }
    fn pipeline_key_panel(&mut self) -> &mut crate::processor_gui::Panel {
        self.segment_dialog.as_mut().map_or(&mut self.processors, |d| &mut d.panel)
    }
    pub(crate) fn pipeline_checkbox_space(&mut self, repeat: bool) -> bool {
        if self.mask_mode && self.segment_dialog.is_none() && !self.processors.modal_open() { return false; }
        self.pipeline_key_panel().pipeline_space(repeat)
    }
    pub(crate) fn pipeline_list_shortcut(&mut self, letter: &str) -> bool {
        let viewport = self.page_viewport();
        if self.editor.is_some() && self.segment_dialog.is_none() && !self.processors.modal_open() { return false; }
        self.pipeline_key_panel().pipeline_list_shortcut(letter, viewport)
    }
    pub fn processor_text(&mut self, text: &str) -> bool {
        if let Some(d) = &mut self.segment_dialog { return d.panel.text_input(text); }
        if self.export_page.open { self.export_page.text_input(text) } else { self.processors.text_input(text) }
    }
    #[cfg(test)]
    pub fn set_processors(&mut self, registry: abner_processor_api::Registry) {
        self.set_shared_processors(std::sync::Arc::new(std::sync::Mutex::new(registry)));
    }

    pub fn set_shared_processors(&mut self, registry: std::sync::Arc<std::sync::Mutex<abner_processor_api::Registry>>) {
        self.processors = crate::processor_gui::Panel::with_shared_registry(registry);
        self.processors.set_budget(self.preview_bytes);
    }

    /// The timeline is up and takes its clip chords (⌘←, ⌃E, ⌘A, …).
    pub fn timeline_keys(&self) -> bool {
        self.cut_mode && self.ready() && self.editor.is_none() && self.segment_dialog.is_none()
    }

    /// The bindable ⌘-chord for `c`, if a `[keys]` binding names one.
    pub fn bound_cmd(&self, c: char) -> Option<Key> {
        let k = Key::Cmd(c.to_ascii_lowercase());
        (k == self.keys.quit).then_some(k)
    }

    pub fn key(&mut self, mut k: Key) {
        if k == self.keys.quit { self.cmds.push(Cmd::Quit); return; }
        if let Some(d) = &mut self.segment_dialog { d.panel.key(k); self.finish_segment_dialog(); return; }
        if self.fullscreen && !self.show_ui && k == self.keys.fullscreen_video
            && !self.processors.modal_open() && !self.processors.editing_text() && !self.export_page.editing_filename() && !self.dropdown_open() {
            self.toggle_video_fullscreen();
            return;
        }
        if self.processors.modal_open() { self.processors.key(k); return; }
        // `?` shows the page's shortcuts; the next key closes them (and acts,
        // unless it is `?` or Esc).
        if std::mem::take(&mut self.shortcut_sheet) {
            if matches!(k, Key::Escape | Key::Char('?')) { return; }
        } else if k == Key::Char('?') && !self.editing_text() {
            self.shortcut_sheet = true;
            return;
        }
        if (self.export_page.dropdown_open() || self.export_page.editing_filename()) && self.export_page.key(k) { return; }
        if self.editor.is_some() {
            if self.leave_prompt.is_some() {
                // The question is up: Enter applies and goes, Esc keeps editing.
                match k { Key::Enter=>self.answer_leave(Some(true)), Key::Escape=>self.answer_leave(None), _=>{} }
                return
            }
            if self.autodetect_setup() {
                // Inside Autodetect, Esc is back to the brush and Enter is
                // the bar's primary: Detect, or Add to mask on a proposal.
                match k {
                    Key::Escape=>{self.toggle_detection_panel();return}
                    Key::Enter=>{
                        if matches!(self.detection_result,Some(Detection::Proposal(_))) {self.activate(Action::DetectAccept)}
                        else if self.watermark_task.is_none()&&self.detection_result.is_none() {self.activate(Action::DetectRun)}
                        return}
                    _=>{}
                }
            }
            if matches!(k,Key::Escape|Key::Char('m'|'M')) && self.guard_leave(Leave::Close) {return}
            if k==Key::Escape {self.finish_editor(false);return}
            if k==Key::Enter {self.activate(Action::ApplyEdit);return}
            if matches!(k,Key::Char('c'|'C')) && self.editor.as_ref().is_some_and(|e|!matches!(e.owner,crate::spatial::Owner::Source)) {return}
        }
        // On the Process page M and D belong to the focused stage's mask:
        // paint it, or open it with Autodetect up.
        if self.ready() && self.editor.is_none() && matches!(k,Key::Char('m'|'M'|'d'|'D'))
            && self.processors.request_mask(matches!(k,Key::Char('d'|'D'))) {
            self.apply_processor_transport();return
        }
        if self.ready() && matches!(k,Key::Char('m'|'M')) {if self.editor.is_some(){self.finish_editor(false)}else{self.begin_editor(false,None)}return}
        if self.ready() && !self.mask_mode && matches!(k,Key::Char('c'|'C')) {self.begin_editor(true,None);return}
        if matches!(k, Key::PrevMode | Key::NextMode) {
            self.cycle_workspace_mode(if k == Key::NextMode { 1 } else { -1 });
            return;
        }
        if k == Key::ActualSize {
            self.actual_size();
            return;
        }
        if matches!(k, Key::KeyframeBack | Key::KeyframeForward) {
            if self.ready() && !self.export_page.open {
                self.keyframe_step(if k == Key::KeyframeForward { 1 } else { -1 });
            }
            return;
        }
        if self.export_page.open && self.ready() && self.export_page.key(k) { return; }
        if k == Key::Render && self.ready() && self.editor.is_none() {
            match self.workspace_mode() {
                WorkspacePage::Process => { self.processors.key(k); self.apply_processor_transport(); }
                WorkspacePage::Export => self.start_pipeline_export(),
                _ => self.copy_source(),
            }
            return;
        }
        if !self.mask_mode && self.processors.key(k) {
            self.apply_processor_transport();
            return;
        }
        // The Process page's own keys: + duplicates (the arrows step a frame
        // inside the panel; [ ] are playback speed, as on every page).
        if self.processors.open && self.ready() && !self.mask_mode && matches!(k, Key::Char('+' | '=')) {
            self.duplicate_sources();
            return;
        }
        if k == Key::OpenFiles {
            self.cmds.push(Cmd::OpenFiles);
            return;
        }
        if k == Key::DuplicateSources {
            self.duplicate_sources();
            return;
        }
        if let Key::CmdDigit(c) = k {
            if self.ready() {
                k = Key::Char(c);
            } else {
                if let Some(d) = c.to_digit(10).filter(|d| *d >= 1) {
                    self.open_recent(d as usize - 1);
                }
                return;
            }
        }
        // Launch state (no clips): only global keys are live.
        if !self.ready() {
            match k {
                // Nothing left to close: ⌘W on the empty window closes
                // it, which for a one-window app is quitting.
                Key::Close => self.cmds.push(Cmd::CloseWindow),
                Key::Undo => { self.reopen_closed(); }
                Key::Escape => {
                    if self.fullscreen {
                        self.fullscreen = false;
                        self.cmds.push(Cmd::ToggleFullscreen);
                    }
                }
                Key::Char(c) => match c.to_ascii_lowercase() {
                    'f' => {
                        self.fullscreen = !self.fullscreen;
                        self.cmds.push(Cmd::ToggleFullscreen);
                    }
                    _ => {}
                },
                _ => {}
            }
            return;
        }
        if k == Key::Close {
            self.close_active();
            return;
        }
        // Off the timeline and the mask editor (which keep their own undo),
        // ⌘Z reopens the clip ⌘W closed last.
        if k == Key::Undo && !self.cut_mode && !self.mask_mode && self.editor.is_none() && self.reopen_closed() {
            return;
        }
        if k == self.keys.fullscreen_video {
            self.toggle_video_fullscreen();
            return;
        }
        if k == self.keys.next_source {
            // Cut mode holds one clip: nothing to flip to.
            if !self.cut_mode { self.select((self.active + 1) % self.videos.len()); }
            return;
        }
        if k == Key::OpenPipeline && !self.mask_mode && !self.processors.open && !self.export_page.open {
            self.activate(Action::OpenPipeline);
            return;
        }
        // ⇧← / ⇧→ step a keyframe here as on Timeline and Export (⌥ too).
        if !self.cut_mode && matches!(k, Key::PreviousKeyframe | Key::NextKeyframe) {
            self.keyframe_step(if k == Key::NextKeyframe { 1 } else { -1 });
            return;
        }
        if !self.mask_mode && matches!(k, Key::Char('t' | 'T')) {
            self.set_cut_mode(!self.cut_mode);
            return;
        }
        if k == Key::Char('m') || k == Key::Char('M') {
            self.set_cut_mode(false);
            self.mask_mode = !self.mask_mode;
            self.mouse_up();
            if self.mask_mode {
                self.playing = false;
                self.ensure_mask();
                // Re-deliver the frame on screen so a crop export has the
                // pixels: the ones already shown went back to the decoder.
                self.seek_all(self.t, true);
            } else {
                self.leave_mask_mode();
            }
            return;
        }
        if !self.mask_mode && matches!(k, Key::Char('c' | 'C')) {
            self.activate(Action::Tool(WorkspacePage::Crop));
            return;
        }
        if self.cut_mode && self.cut_key(k) {
            return;
        }
        if self.mask_mode {
            match k {
                Key::Char('+' | '=') => { self.resize_brush(1.25); return; }
                Key::Char('-' | '_') => { self.resize_brush(0.8); return; }
                Key::Char('c' | 'C') => { self.toggle_crop(); return; }
                Key::Char('s' | 'S') => { self.save_mask(); return; }
                Key::Char('d' | 'D') if self.crop.is_none() => { self.toggle_detection_panel(); return; }
                Key::Char('e' | 'E') if self.inplace_mask() => { self.mask_erase = true; return; }
                Key::Char('b' | 'B') if self.inplace_mask() => { self.mask_erase = false; return; }
                Key::Undo if self.crop.is_none() => { self.step_mask_history(false); return; }
                Key::Redo if self.crop.is_none() => { self.step_mask_history(true); return; }
                Key::Char('e' | 'E') if self.crop.is_some() => { self.export_crop(); return; }
                Key::Char('a') if self.crop.is_some() => { self.cycle_aspect(1); return; }
                Key::Char('A') if self.crop.is_some() => { self.cycle_aspect(-1); return; }
                Key::Escape => { self.mask_mode = false; self.leave_mask_mode(); return; }
                _ => {}
            }
            self.stroke_last = None;
        }
        match k {
            Key::Space => self.playing = !self.playing,
            Key::Enter | Key::Tab => {} // bindable, handled above
            // The arrows step a frame on every page; ↑ / ↓ jump
            // `playback.seek_step` seconds (forward / back, as mpv does).
            Key::Left => self.step(-1),
            Key::Right => self.step(1),
            Key::Up => self.seek_by(self.seek_step),
            Key::Down => self.seek_by(-self.seek_step),
            Key::Escape => {
                if self.fullscreen {
                    self.fullscreen = false;
                    self.show_ui = true;
                    self.cmds.push(Cmd::ToggleFullscreen);
                }
            }
            // ⌫ deletes the picked item where there is one (Timeline, the
            // Process chain) and does nothing here: it never closes a clip.
            Key::Backspace => {}
            Key::OpenPipeline | Key::Close | Key::ActualSize | Key::CmdDigit(_) | Key::Undo | Key::Redo | Key::Render | Key::PreviousKeyframe | Key::NextKeyframe | Key::KeyframeBack | Key::KeyframeForward | Key::ClipStart | Key::ClipEnd | Key::NextClip | Key::SelectAll | Key::DuplicateSources | Key::OpenFiles | Key::PrevMode | Key::NextMode | Key::Cmd(_) => {} // handled above
            // ⌘S on Sources: the crop as metadata, in a new file (as Timeline's ⌘S).
            Key::SaveProject => if self.metadata_edit_for_active().is_some() { self.save_metadata_changes(); },
            Key::Char('V') => self.mode = self.mode.cycle(-1),
            Key::Char(c @ '1'..='9') => {
                let idx = c as usize - '1' as usize;
                if idx < self.videos.len() {
                    self.select(idx);
                }
            }
            Key::SetB(c) => {
                if let Some(idx) = c.to_digit(10).filter(|d| *d >= 1) { self.set_b(idx as usize - 1); }
            }
            Key::Char(c) => match c.to_ascii_lowercase() {
                'f' => {
                    self.fullscreen = !self.fullscreen;
                    self.cmds.push(Cmd::ToggleFullscreen);
                }
                'z' => {
                    self.zoom = 1.0;
                    self.center = (0.5, 0.5);
                }
                '\\' => self.speed = 1.0,
                '[' => self.speed = (self.speed / 1.25).max(0.25),
                ']' => self.speed = (self.speed * 1.25).min(4.0),
                ',' | '<' => self.step(-1),
                '.' | '>' => self.step(1),
                '-' => self.adjust_param(false),
                '=' | '+' => self.adjust_param(true),
                'v' => self.mode = self.mode.cycle(1),
                // The delta view's style: abs → heat → signed.
                'h' => {
                    if self.mode == Mode::Delta { self.compare.delta_style = self.compare.delta_style.next(); }
                    self.mode = Mode::Delta;
                    self.notify(format!("Delta: {}", self.compare.delta_style.label()));
                }
                _ => {}
            },
        }
    }

    /// The current video alone: shell hidden and the window fullscreen, or
    /// back to the workspace if that's where we already are.
    fn toggle_video_fullscreen(&mut self) {
        self.mouse_up();
        let on = !(self.fullscreen && !self.show_ui);
        self.fullscreen_rail_open = false;
        self.fullscreen_rail_slide = 0.;
        self.fullscreen_inspector_open = false;
        self.processors.fullscreen_inspector = (on && self.processors.open).then_some(0.);
        self.show_ui = !on;
        if self.fullscreen != on {
            self.fullscreen = on;
            self.cmds.push(Cmd::ToggleFullscreen);
        }
    }

    /// Show clip `idx` (`keys.next_source`'s flip, or its number key directly).
    fn select(&mut self, idx: usize) {
        if self.editor.is_some() {return}
        if self.active != idx {
            self.detection_area=None;self.detection_area_visible=false;
            self.watermark_task=None;
        }
        let reopen_cut = self.cut_mode && self.active != idx;
        self.active = idx;
        if reopen_cut { self.cut_mode = false; self.set_cut_mode(true); }
        self.reveal_source();
        self.mouse_up();
        if self.mask_mode {
            self.ensure_mask();
            self.mask_status.clear();
            // The new video has its own dimensions; a marquee carried over
            // from the old one would mean nothing.
            if self.crop.is_some() {
                self.crop = Some(self.full_crop());
            }
        }
    }

    fn reveal_source(&mut self) {
        let rail = self.source_rail();
        let Some(row) = rail.rows.get(self.active) else { return };
        let bottom = row.offset + row.pitch;
        self.source_scroll = if row.offset < rail.scroll { row.offset }
            else if bottom > rail.scroll + rail.list.h { bottom - rail.list.h }
            else { rail.scroll }.clamp(0., rail.max_scroll);
    }

    pub fn cursor_moved(&mut self, x: f32, y: f32) {
        let viewport = self.page_viewport();
        if self.fullscreen_rail_available() {
            let captured = self.processors.card_pressed() || self.processors.inspector_interacting() || self.processors.modal_open() || self.dropdown_open();
            let canvas_drag = self.drag.is_some() || self.painting || self.crop_drag.is_some();
            if x <= FULLSCREEN_RAIL_EDGE && !captured && !canvas_drag {
                self.fullscreen_rail_open = true;
            }
            if self.processors.open {
                if !captured && !canvas_drag && x >= self.vp.0 - FULLSCREEN_RAIL_EDGE && self.processors.side_rect(self.vp).w > 0. {
                    self.fullscreen_inspector_open = true;
                }
                self.processors.pointer(x, y, viewport);
                if captured || (!canvas_drag && self.fullscreen_panel_hit(x)) {
                    self.cursor = (x, y);
                    self.cursor_inside = true;
                    return;
                }
            }
        }
        if let Some(d) = &mut self.segment_dialog { self.cursor = (x,y); self.cursor_inside = true; d.panel.pointer(x,y,viewport); return; }
        if self.export_page.dropdown_open() {
            self.cursor = (x, y);
            self.cursor_inside = true;
            self.export_page.dropdown_hover(viewport, x, y);
            return;
        }
        if self.processors.dropdown_open() {
            self.cursor = (x, y);
            self.cursor_inside = true;
            self.processors.pointer(x, y, viewport);
            return;
        }
        if self.detection_sensitivity_drag {
            self.set_detection_sensitivity(x);
            self.cursor = (x, y);
            return;
        }
        if self.detection_samples_drag {self.set_detection_samples(x);self.cursor=(x,y);return;}
        if self.brush_slider_drag {self.set_brush_from_slider(x);self.cursor=(x,y);return;}
        if let Some(end)=self.detection_drag {
            let track=self.detection_track();let info=&self.videos[self.active].info;let duration=info.duration;
            if let Some(range)=&mut self.detection_range {range.set_edge(end,((x-track.x)/track.w).clamp(0.,1.) as f64*duration,duration,info.fps);}
            self.cursor=(x,y);self.cursor_inside=true;return;
        }

        if let Some((offset, _)) = self.source_resize {
            // Past the narrowest panel, halfway to the mini strip, the rail
            // collapses into it; dragging back out in the same gesture
            // reopens it.
            let want = x + offset;
            self.sidebar_visible = want >= (RAIL_MIN_W + RAIL_MINI_W) / 2.0;
            self.source_width = Some(want.clamp(RAIL_MIN_W, (self.vp.0 * 0.45).clamp(180.0, 480.0)));
            self.cursor = (x, y);
            self.cursor_inside = true;
            return;
        }
        if self.export_page.open { self.cursor=(x,y);self.cursor_inside=true;self.export_page.drag_text(x);return; }
        if self.show_ui && !(self.mask_mode && (self.painting || self.crop_drag.is_some() || contains(self.canvas(), x, y))) && self.processors.pointer(x, y, self.page_viewport()) {
            self.cursor = (x, y);
            self.apply_processor_transport();
            return;
        }
        self.cursor_inside = true;
        if let Some((_, sx, sy, moved)) = &mut self.source_copy_drag {
            *moved |= (x - *sx).hypot(y - *sy) >= 5.0;
            self.cursor = (x, y);
            return;
        }
        if !self.ready() {
            self.cursor = (x, y);
            self.recent.hover = self.recent.hit(x, y);
            return;
        }
        if self.scrubbing {
            self.scrub_to(x);
            self.cursor = (x, y);
            return;
        }
        if self.cut_drag.is_some() {
            // The band reads the pointer's y from `cursor`.
            self.cursor = (x, y);
            self.cut_drag_to(x);
            return;
        }
        if self.mask_mode {
            self.cursor = (x, y);
            if self.crop_drag.is_some() {
                self.crop_drag_to(x, y);
            } else if self.painting {
                self.paint_at_cursor();
            }
            return;
        }
        if let Some((lx, ly)) = self.drag
            && self.zoom > 1.001
        {
            let base = self.gesture_base(x, y);
            self.center.0 -= (x - lx) / (base.w * self.zoom);
            self.center.1 -= (y - ly) / (base.h * self.zoom);
            self.clamp_center();
            self.drag = Some((x, y));
        }
        self.cursor = (x, y);
    }

    #[cfg(test)]
    pub fn mouse_down_with_alt(&mut self, x: f32, y: f32, alt: bool) {
        self.mouse_down_with_mods(x, y, alt, false, false);
    }

    /// `cmd` = ⌘ held: on the timeline it adds a clip to the picks instead
    /// of replacing them, and keeps a rubber band's starting picks. `shift`
    /// = ⇧ held: a clip click picks every clip from the newest pick through
    /// the clicked one.
    pub fn mouse_down_with_mods(&mut self, x: f32, y: f32, alt: bool, cmd: bool, shift: bool) {
        // A click anywhere puts the shortcut sheet away and does nothing else.
        if std::mem::take(&mut self.shortcut_sheet) { return; }
        self.press_cmd = cmd;
        self.press_shift = shift;
        if self.segment_dialog.is_none() && alt && self.show_ui && matches!(self.workspace_mode(), WorkspacePage::Sources | WorkspacePage::Timeline) && !self.workspace().mini && contains(self.workspace().source_list_clip(), x, y) {
            let rail = self.source_rail();
            if let Some(idx) = rail.visible.clone().find(|&i| contains(rail.card(i).row, x, y)) {
                self.mouse_up();
                self.cursor = (x, y);
                self.cursor_inside = true;
                self.source_copy_drag = Some((idx, x, y, false));
                return;
            }
        }
        self.mouse_down(x, y);
        self.press_cmd = false;
        self.press_shift = false;
    }

    pub fn mouse_released(&mut self) {
        let copy = self.source_copy_drag.take();
        self.mouse_up();
        if let Some((idx, _, _, true)) = copy
            && self.cursor_inside && self.show_ui && matches!(self.workspace_mode(), WorkspacePage::Sources | WorkspacePage::Timeline)
                && contains(self.workspace().source_list_clip(), self.cursor.0, self.cursor.1) && idx < self.videos.len() {
                let at = self.source_drop_index(self.cursor.1);
                self.duplicate_source(idx, at);
            }
    }

    pub fn mouse_down(&mut self, x: f32, y: f32) {
        let viewport = self.page_viewport();
        if let Some(d) = &mut self.segment_dialog { d.panel.click(x, y, viewport); self.finish_segment_dialog(); return; }
        if self.processors.modal_open() { self.processors.click(x, y, self.page_viewport()); return; }
        if self.export_page.dropdown_open() {
            self.export_page.dropdown_click(viewport, x, y);
            return;
        }
        if self.fullscreen_inspector_hit(x) || (self.fullscreen_rail_available() && self.processors.dropdown_open()) {
            self.canvas_click = None;
            if self.processors.dropdown_open() {
                self.processors.click(x, y, viewport);
            } else if contains(self.processors.side_rect(self.vp), x, y) {
                self.processors.click(x, y, viewport);
                self.apply_processor_transport();
            }
            return;
        }
        let over_rail = self.fullscreen_rail_hit(x);
        if over_rail {
            self.canvas_click = None;
            if self.processors.open {
                if contains(self.processors.rail_rect(viewport), x, y) {
                    self.processors.click(x, y, viewport);
                    self.apply_processor_transport();
                }
                return;
            }
        }
        if self.detection_press(x,y) {return;}
        let selector_hit = self.ready() && self.show_ui && !self.mask_mode && !self.export_page.open
            && !self.cut_mode && Canvas::new(self.canvas()).view_buttons(self.mode).iter().any(|b| b.contains(x, y));
        if selector_hit { self.canvas_click = None; }
        if !over_rail && !selector_hit && self.canvas_double_click(x, y) {
            self.toggle_video_fullscreen();
            return;
        }

        if self.ready() && self.show_ui && y < HEADER_H {
            if self.export_page.open && !self.export_page.finish_filename() { return; }
            if let Some(control) = self.header_controls().into_iter().find(|c| c.contains(x, y)) {
                self.activate(control.action);
            }
            return;
        }
        if self.show_ui && (self.processors.open || self.export_page.open) {
            let viewport = self.page_viewport();
            if !viewport.panel_visible() && contains(viewport.compact_button(), x, y) {
                self.sidebar_visible = true;
                return;
            }
        }
        if self.source_resize_hit(x, y) {
            let panel = self.workspace().panel;
            self.source_resize = Some((panel - x, panel));
            return;
        }
        if self.show_ui && self.ready() && contains(self.footer_fullscreen(), x, y) {
            if !self.export_page.open || self.export_page.finish_filename() {
                self.activate(Action::Fullscreen);
            }
            return;
        }
        if self.export_page.open && self.ready() {
            self.cursor = (x,y);
            if !self.show_ui && (!over_rail || !(HEADER_H..self.vp.1 - STATUS_H).contains(&y)) {return;}
            let action = self.export_page.click(self.page_viewport(), x, y);
            if action != Some(crate::export_page::Action::EditFilename) && !self.export_page.finish_filename() { return; }
            if let Some(action) = action {
                self.export_action(action);
                if action == crate::export_page::Action::EditFilename { self.export_page.press_text(x); }
            }
            return;
        }
        if self.show_ui && self.ready() && self.processors.open && !self.mask_mode
            && !self.processors.dropdown_open() && contains(self.processors.export_button(viewport), x, y) {
            self.export();
            return;
        }
        if let Some(b) = self.aspect_buttons().into_iter().find(|b| b.contains(x, y)) {
            self.cursor = (x, y); self.cursor_inside = true;
            self.mouse_up();
            self.set_aspect(b.action);
            return;
        }
        if self.mask_mode && self.processors.open {
            self.cursor = (x,y); self.cursor_inside = true;
            if self.inplace_mask() && !self.detection_panel {
                let track = self.brush_slider();
                if contains(RectPx { x: track.x - 8., y: track.y - 10., w: track.w + 16., h: 24. }, x, y) {
                    self.brush_slider_drag = true; self.set_brush_from_slider(x); return;
                }
            }
            let controls = self.embedded_editor_controls();
            if let Some(track) = self.autodetect_sensitivity_track(&controls)
                && contains(RectPx { x: track.x - 5., y: track.y - 17., w: track.w + 10., h: 28. }, x, y)
            {
                self.detection_sensitivity_drag = true;
                self.set_detection_sensitivity(x);
                return;
            }
            if let Some(c) = controls.into_iter().find(|c| c.contains(x,y)) {
                self.activate(c.action); return;
            }
            // The tool bar and the inspector cover the page's own controls.
            if self.inplace_mask() && (contains(self.processors.tool_bar(self.page_viewport()).r, x, y) || contains(self.processors.side_rect(self.vp), x, y)) { return; }
        }
        if self.show_ui && self.ready() && !(self.mask_mode && contains(self.canvas(),x,y)) && self.processors.click(x, y, self.page_viewport()) {
            self.apply_processor_transport();
            return;
        }
        if !self.ready() {
            // The launch window: a recent tile opens its file; anywhere
            // else is just the drop target.
            if let Some(n) = self.recent.hit(x, y) {
                self.open_recent(n);
            }
            return;
        }
        self.cursor = (x, y);
        self.cursor_inside = true;
        if self.inspector_path_hit(x, y) {
            if let Some(dir) = self.videos[self.active].info.path.parent() {
                self.cmds.push(Cmd::OpenDirectory(dir.to_path_buf()));
            }
            return;
        }
        if self.show_ui && !(self.mask_mode && self.processors.open) {
            if let Some(control) = self.controls().into_iter().find(|c| c.contains(x,y)) {
                self.activate(control.action);
                return;
            }
            if contains(self.workspace().source_list_clip(), x, y) {
                let rail = self.source_rail();
                for idx in rail.visible.clone() {
                    let card = rail.card(idx);
                    if contains(card.bounds, x, y) {
                        if !rail.mini && contains(card.remove_button(), x, y) {
                            self.select(idx);
                            self.close_active();
                            return;
                        }
                        if rail.mini && idx == self.active {
                            // The mini strip's focused keycap reopens the rail.
                            self.sidebar_visible = true;
                        } else { self.select(idx); }
                        break;
                    }
                }
                return;
            }
            if !self.cut_mode {
                if contains(self.btn_prev(), x, y) { self.step(-1); return; }
                if contains(self.btn_play(), x, y) { self.playing = !self.playing; return; }
                if contains(self.btn_next(), x, y) { self.step(1); return; }
            }
            if self.cut_mode
                && self.cut_press(x, y) { return; }
            let s = self.seek_rect(self.vp);
            if !self.cut_mode && contains(RectPx { x: s.x - 6.0, y: s.y - SEEK_GRAB, w: s.w + 12.0, h: s.h + 2.0 * SEEK_GRAB }, x, y) {
                self.scrubbing = true;
                self.scrub_to(x);
                return;
            }
        }
        if !contains(self.canvas(), x, y) { return; }
        if self.mask_mode {
            self.stroke_last = None;
            if self.active_marquee().is_some() {
                // Double-click inside the marquee: back out to the whole frame.
                let now = std::time::Instant::now();
                let double = self.last_click.is_some_and(|(t, (lx, ly))| {
                    now - t < DOUBLE_CLICK && (x - lx).abs() < 4.0 && (y - ly).abs() < 4.0
                });
                self.last_click = Some((now, (x, y)));
                if double && matches!(self.crop_hit(x, y), Some(CropGrab::Move)) {
                    self.set_marquee(self.full_crop());
                    self.crop_drag = None;
                    self.last_click = None;
                    self.mask_status.clear();
                    return;
                }
                self.crop_grab(x, y);
                return;
            }
            self.painting = self.brush_cursor_visible();
            if self.painting {
                self.commit_stroke();
                self.stroke_before = self.masks[self.active].as_ref().map(|m| (m.id, m.revision, m.pixels.clone()));
                self.paint_at_cursor();
            }
        } else {
            // Side by side, the press itself focuses the clip under it
            // (`select` ends any gesture, so the pan starts after it).
            if let Some(idx) = self.side_by_side_cell(x).filter(|idx| *idx != self.active) {
                self.select(idx);
            }
            self.drag = Some((x, y));
        }
    }

    /// Whether this press is the second of a double-click on the player: the
    /// canvas with a clip in it, while nothing there takes presses of its own
    /// (a mask or crop being edited, a brush). Enter's fullscreen, by pointer.
    fn canvas_double_click(&mut self, x: f32, y: f32) -> bool {
        let on_player = self.ready() && self.editor.is_none() && !self.mask_mode && self.crop.is_none()
            && !self.brush_cursor_visible() && (!self.show_ui || y >= HEADER_H) && contains(self.canvas(), x, y);
        if !on_player {
            self.canvas_click = None;
            return false;
        }
        let now = std::time::Instant::now();
        let double = self.canvas_click.is_some_and(|(t, (lx, ly))| {
            now - t < DOUBLE_CLICK && (x - lx).abs() < 4.0 && (y - ly).abs() < 4.0
        });
        self.canvas_click = (!double).then_some((now, (x, y)));
        double
    }

    /// A press on the timeline takes the playhead and holds it: the clock
    /// stops while the button is down, and `mouse_up` lets it run again.
    fn begin_cut_scrub(&mut self) {
        self.scrub_resume = self.playing;
        self.playing = false;
        self.cut_drag = Some(CutDrag::Scrub);
        self.cut_scrub_press = None;
    }

    pub fn mouse_up(&mut self) {
        if let Some(d) = &mut self.segment_dialog { d.panel.release(); return; }
        self.export_page.release_text();
        self.detection_drag=None;self.detection_samples_drag=false;self.detection_sensitivity_drag=false;self.brush_slider_drag=false;
        // Dragged shut: the toggle reopens the rail at the width it had.
        if let Some((_, from)) = self.source_resize.take()
            && !self.sidebar_visible { self.source_width = Some(from); }
        if self.processors.release() {
            // While dragging, coalesce to let useful decodes finish. On release,
            // the final target owns the decoder immediately: do not wait for
            // an obsolete cold seek (or its two-second settle timeout).
            if let Some((target, exact)) = self.queued_seek {
                self.dispatch_seek(target, exact);
            }
            return;
        }
        self.source_copy_drag = None;
        if let Some(CutDrag::Band { x0, add, .. }) = self.cut_drag {
            if self.cut_band_rect().is_none() && !add {
                // A plain click on the vacant lanes: the playhead goes there.
                self.cut_drag = Some(CutDrag::Scrub);
                self.cut_scrub_press = None;
                self.cut_drag_to(x0);
            }
            self.cut_band_base.clear();
        }
        if matches!(self.cut_drag, Some(CutDrag::Scrub | CutDrag::Band { .. })) && self.scrub_resume {
            self.playing = true;
        }
        self.scrub_resume = false;
        self.commit_stroke();
        self.painting = false;
        self.stroke_last = None;
        self.drag = None;
        self.scrubbing = false;
        self.crop_drag = None;
        self.cut_drag = None;
    }

    /// Leaving mask mode drops the marquee and the frames it was holding
    /// for export — a full RGBA copy per video.
    fn leave_mask_mode(&mut self) {
        self.detection_range=None;self.detection_drag=None;
        self.detection_panel=false;self.detection_samples_drag=false;self.detection_sensitivity_drag=false;
        self.detection_area=None;self.detection_area_visible=false;
        self.watermark_task = None;
        self.clear_mask_history();
        self.mouse_up();
        self.crop = None;
        for v in &mut self.videos {
            v.last_frame = None;
        }
    }

    /// Seek to the position the pointer names on the seek bar.
    fn scrub_to(&mut self, x: f32) {
        if !self.wrap.is_finite() || self.wrap <= 0.0 {
            return;
        }
        let s = self.seek_rect(self.vp);
        let f = ((x - s.x) / s.w.max(1.0)).clamp(0.0, 1.0) as f64;
        let animated = self.videos.get(self.active).is_some_and(|v| crate::animated_webp::is_webp(&v.info.path));
        let end = if animated { self.wrap } else { (self.wrap - 0.05).max(0.0) };
        let target = self.quantize(f * end).min(end);
        if (target - self.t).abs() < 1e-9 { return; }
        // Exact, always: this is a frame-precise tool. The player's frame
        // cache makes a seek inside the resident span instant, and the
        // reader keeps the GOP on screen and the next one warm.
        self.seek_all(target, true);
        self.adopt_seek = false;
    }

    pub fn scroll(&mut self, dx: f32, dy: f32) {
        let viewport = self.page_viewport();
        if let Some(d) = &mut self.segment_dialog { d.panel.scroll(dy, self.cursor, viewport); return; }
        if self.fullscreen_panel_hit(self.cursor.0) || (self.fullscreen_rail_available() && (self.processors.modal_open() || self.dropdown_open())) {
            if self.processors.open { self.processors.scroll(dy, self.cursor, viewport); }
            else { self.export_page.scroll(dy, self.cursor, viewport); }
            return;
        }
        if self.export_page.open && !self.show_ui && self.ready()
            && self.export_page.scroll_fullscreen(dy, self.cursor, self.vp, &self.videos[self.active].info) { return; }
        if self.export_page.open { if self.show_ui && self.export_page.scroll(dy,self.cursor,self.page_viewport()) { return; }
            if self.ready() { self.pan_canvas(dx,dy); } return; }
        if self.show_ui && self.processors.scroll(dy, self.cursor, self.page_viewport()) { return; }
        if !self.show_ui && self.processors.scroll_fullscreen(dy, self.cursor, self.vp) { return; }
        self.stroke_last = None;
        if !self.ready() { return; }
        if self.processors.open { return self.pan_canvas(dx, dy); }
        if self.cut_mode && self.show_ui && self.cut_tab == 1 && contains(self.cut_side().body, self.cursor.0, self.cursor.1) {
            self.info_scroll = (self.info_scroll.min(self.info_scroll_max()) - dy).clamp(0.0, self.info_scroll_max());
            return;
        }
        if self.cut_mode && self.show_ui && self.cut_tab == 0 && contains(self.cut_side().body, self.cursor.0, self.cursor.1) {
            self.scroll_chapters(dy);
            return;
        }
        if self.cut_mode && self.show_ui && self.cut_over_panel() {
            let lane = self.cut_lanes().video;
            if dy.abs() > dx.abs() {
                // Two fingers up and down zoom about the pointer: swiping DOWN
                // dives in (the content under the pointer stays put), up backs out.
                let anchor = (self.cursor.0 - lane.x).clamp(0.0, lane.w);
                if let Some(cut) = &mut self.cut { cut.zoom((dy as f64 * 0.012).exp(), anchor, lane.w); }
            } else {
                // Sideways: fingers move the content along the track.
                if let Some(cut) = &mut self.cut { cut.pan(-(dx as f64) / cut.pps.max(1e-6), lane.w); }
            }
            return;
        }
        if self.show_ui && contains(self.workspace().source_list_clip(), self.cursor.0, self.cursor.1) {
            let rail = self.source_rail();
            self.source_scroll = (rail.scroll - dy).clamp(0., rail.max_scroll);
            return;
        }
        self.pan_canvas(dx, dy);
    }

    /// Two-finger scroll over the canvas pans a zoomed picture.
    fn pan_canvas(&mut self, dx: f32, dy: f32) {
        if !contains(self.canvas(), self.cursor.0, self.cursor.1) { return; }
        if self.zoom > 1.001 {
            let base = self.gesture_base(self.cursor.0, self.cursor.1);
            self.center.0 -= dx / (base.w * self.zoom);
            self.center.1 -= dy / (base.h * self.zoom);
            self.clamp_center();
        }
    }

    /// Trackpad pinch, photo-style: scale around the pointer so whatever
    /// sits under it stays put, and every stream shares the resulting
    /// center. Positive delta = fingers spreading = zoom in.
    pub fn pinch(&mut self, delta: f32) {
        if self.fullscreen_panel_hit(self.cursor.0) || self.segment_dialog.is_some() || self.processors.modal_open() || self.export_page.dropdown_open() { return; }
        self.stroke_last = None;
        if self.ready() && !self.export_page.open && !self.processors.open && self.cut_mode && self.show_ui && self.cut_over_panel() {
            let lane = self.cut_lanes().video;
            let anchor = (self.cursor.0 - lane.x).clamp(0.0, lane.w);
            // Spreading zooms in, closing zooms out, anchored under the pointer.
            if let Some(cut) = &mut self.cut { cut.zoom(((delta as f64) * 1.8).exp(), anchor, lane.w); }
            return;
        }
        if !self.ready() || !contains(self.canvas(), self.cursor.0, self.cursor.1) { return; }
        let (cx, cy) = self.cursor;
        let base = self.gesture_base(cx, cy);
        let old = self.zoom;
        // Below fit only if ⌘0 already put it there (a small window), or by
        // CROP_ZOOM_OUT with the marquee up, so a handle at the picture's edge
        // can always be pulled clear of whatever sits next to it.
        let floor = if self.crop.is_some() { CROP_ZOOM_OUT } else { 1.0 };
        let new = (old * (1.0 + delta)).clamp(old.min(floor), 32.0);
        if (new - old).abs() < 1e-5 {
            return;
        }
        // Content point currently under the pointer…
        let r = Self::zoomed(base, old, self.center);
        let u = ((cx - r.x) / r.w).clamp(0.0, 1.0);
        let v = ((cy - r.y) / r.h).clamp(0.0, 1.0);
        // …stays under it at the new scale.
        let bcx = base.x + base.w / 2.0;
        let bcy = base.y + base.h / 2.0;
        self.zoom = new;
        self.center.0 = u + (bcx - cx) / (base.w * new);
        self.center.1 = v + (bcy - cy) / (base.h * new);
        self.clamp_center();
    }

    /// The zoom at which the focused video shows at its original size:
    /// its native width over its fit width in physical pixels.
    fn actual_zoom(&self) -> Option<f32> {
        if self.export_page.open {
            let info=&self.videos.get(self.active)?.info;
            let width=self.export_page.display_dims(info).0;
            let base=self.base_rect(self.active);
            return (base.w>0.).then(||width as f32/(base.w*self.scale.max(0.1)));
        }
        if self.processors.open {
            return self.processors.actual_zoom(self.page_viewport(), self.show_ui, self.scale);
        }
        let v = self.videos.get(self.active)?;
        let base = self.base_rect(self.active);
        (base.w > 0.0 && v.info.width > 0).then(|| v.info.width as f32 / (base.w * self.scale.max(0.1)))
    }

    /// ⌘0: original size in every view that shows a video. The view stays
    /// centred where it was; a video bigger than the canvas is cropped,
    /// a smaller one sits letterboxed at its own size.
    pub fn actual_size(&mut self) {
        if !self.ready() { return; }
        let Some(zoom) = self.actual_zoom() else { return };
        self.zoom = zoom.clamp(1.0 / 32.0, 32.0);
        self.clamp_center();
    }

    fn clamp_center(&mut self) {
        // Keep the view inside the content; at zoom 1 this pins (0.5, 0.5).
        let half = 0.5 / self.zoom.max(1.0);
        self.center.0 = self.center.0.clamp(half, 1.0 - half);
        self.center.1 = self.center.1.clamp(half, 1.0 - half);
    }

    pub(crate) fn fit_rect(dims: (u32, u32), c: RectPx) -> RectPx {
        crate::canvas::fit_rect(dims, c)
    }

    /// The fit rect scaled by `zoom` with content point `center` at the
    /// base rect's middle — the one transform every video shares.
    pub(crate) fn zoomed(base: RectPx, zoom: f32, center: (f32, f32)) -> RectPx {
        crate::canvas::zoomed(base, zoom, center)
    }

    /// The base fit rect a pointer gesture at (x, y) is anchored to: the
    /// hovered cell in side-by-side, the active video's canvas fit
    /// otherwise.
    fn video_cell(&self, idx: usize) -> RectPx {
        let mut cell = self.canvas();
        if self.shown_mode() == Mode::SideBySide && !self.single() {
            cell.w /= self.videos.len().max(1) as f32;
            cell.x += idx as f32 * cell.w;
        }
        cell
    }

    /// The side-by-side cell under `x`; `None` when one picture is shown.
    fn side_by_side_cell(&self, x: f32) -> Option<usize> {
        if self.processors.open || self.export_page.open || self.shown_mode() != Mode::SideBySide || self.single() { return None; }
        let c = self.workspace().canvas;
        Some((((x - c.x).max(0.0) / (c.w / self.videos.len() as f32).max(1.0)) as usize).min(self.videos.len() - 1))
    }

    fn gesture_base(&self, x: f32, _y: f32) -> RectPx {
        if self.processors.open && !self.mask_mode {
            return self.processors.preview_base(self.page_viewport(), self.show_ui, Some(x)).1;
        }
        self.base_rect(self.side_by_side_cell(x).unwrap_or(self.active))
    }

    fn base_rect(&self, idx: usize) -> RectPx {
        if self.export_page.open { return self.export_page.base_rect(self.page_viewport(),self.show_ui,&self.videos[self.active].info); }
        let dims = (self.videos[idx].info.width,self.videos[idx].info.height);
        let mut cell = self.video_cell(idx);
        if self.mask_mode && self.crop.is_none() && self.detection_panel && self.show_ui {
            let reserved=132f32.min((cell.h-80.).max(0.));cell.y+=reserved;cell.h-=reserved;
        }
        // The Process viewer meets the header and the embedded editor's bar
        // covers its top strip; the panel owns where the picture fits.
        if self.processors.open && self.show_ui { cell=self.processors.picture_area(self.page_viewport()); }
        let frame=if (self.processors.open || self.cut_mode) && self.show_ui {Canvas::new(cell).fit(dims)}
            else {Self::fit_rect(dims, inset_rect(cell, if !self.show_ui { 0. } else if self.workspace_mode() == WorkspacePage::Sources { 43.5 } else { 24. }))};
        if self.applied_crop(idx).is_some(){Self::fit_rect(self.image_dims(idx),frame)}else{frame}
    }

    /// The picture surface pointer gestures act on: the processors
    /// viewer while that mode is up (the same `Canvas` as the timeline's),
    /// the workspace canvas otherwise.
    fn canvas(&self) -> RectPx {
        if self.export_page.open { return self.export_page.canvas(self.page_viewport(),self.show_ui).r; }
        if self.processors.open && self.show_ui { return self.processors.viewer(self.page_viewport()); }
        // Fullscreen while a render runs: the log has part of the window.
        if self.processors.open && let Some((area, _)) = self.processors.fullscreen_split(self.vp) { return area; }
        self.workspace().canvas
    }

    /// Zoom and pan as the processors viewer draws them.
    pub(crate) fn view(&self) -> (f32, (f32, f32)) {
        (self.zoom, self.center)
    }

    fn content_rect(&self, idx: usize) -> RectPx {
        Self::zoomed(self.base_rect(idx), self.zoom, self.center)
    }

    pub fn tick(&mut self, dt: f32, vp: (f32, f32), scale: f32) -> FrameDesc {
        self.scale = scale;
        if self.videos.is_empty(){self.processors.abandon();self.export_page.open=false;}
        if self.vp != vp {
            self.stroke_last = None;
            self.vp = vp;
            self.reveal_source();
        }
        if let Some(cut) = &mut self.cut {
            cut.poll();
            let exported = std::mem::take(&mut cut.exported);
            if !exported.is_empty() { self.cmds.push(Cmd::OpenExportsAsSources(exported)); }
        }
        self.poll_key_index();
        if let Some(path) = self.cut.as_mut().and_then(|c| c.reload.take()) {
            let v = &mut self.videos[self.cut_video];
            if let Some(player) = Player::spawn(&path, v.info.width, v.info.height, crate::probe::vt_accel(&v.info.codec), v.info.rotation, self.cache_bytes) {
                v.player = player;
                v.info.path = path;
                v.linked_copy = false;
                v.delivered = false;
                self.seek_all(self.t, true);
                self.adopt_seek = false;
            } else if let Some(cut) = &mut self.cut { cut.status = "Encoded file saved, but its preview decoder could not open".into(); }
        }
        if self.frame_detail_boot && self.cut.as_ref().is_some_and(|c| !c.scanning()) {
            let width = self.cut_lanes().video.w;
            if let Some(c) = &mut self.cut {
                c.set_zoom_fraction(1.0, 0.0, width);
                log::debug!("frame detail: {} frames, {} px/s", c.frames.len(), c.pps);
            }
            self.frame_detail_boot = false;
        }
        for (path, warnings) in self.movie_warnings.1.try_iter() {
            self.export_page.log_editor_export(path, warnings);
        }
        self.poll_source_copy();
        self.poll_watermark();
        self.keep_chapter_visible();
        self.tick_cut_thumbs(dt);
        self.update_split_preview();
        if !self.cut_boot.is_empty() { self.boot_cut(); }
        for (slot, what, done) in [
            (&mut self.mask_save, "Save", "Saved"),
            (&mut self.crop_export, "Export", "Exported"),
        ] {
            let Some(receiver) = slot else { continue };
            match receiver.try_recv() {
                Ok(result) => {
                    self.mask_status = match result {
                        Ok(saved) => format!("{done} {saved}"),
                        Err(error) => { log::error!("{what} failed: {error}"); format!("{what} failed: {error}") }
                    };
                    *slot = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.mask_status = format!("{what} failed: worker stopped");
                    *slot = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        // Nothing loaded — paint the launch window and stop.
        if !self.ready() {
            self.export_page.poll(&mut Vec::new(), 0);
            let plate = self.tick_backdrop(dt);
            // The logo-only window (any command-line argument) draws no
            // recent row, so it spawns no thumbnail workers either.
            if self.video_splash {
                if self.recent.stale {
                    self.recent.refresh();
                }
                self.recent.drain();
            }
            let lifting = self.recent.animate(dt);
            let mut desc = self.launch_frame(vp);
            if self.header_theme == crate::config::HeaderTheme::Light
                && !desc.items.iter().any(|item| matches!(item, Item::Plate { .. }))
            {
                desc.clear = hex_color(crate::workspace_theme::PAPER);
                crate::workspace_theme::light(&mut desc.items);
            }
            desc.thumbs = self.recent.uploads();
            // The floor moves at the clip's own rate: wake for its next
            // frame instead of running the loop hot at the display's.
            if let Some(b) = &self.backdrop_src {
                desc.redraw_at =
                    Some(Instant::now() + std::time::Duration::from_secs_f64(1.0 / b.fps.max(1.0)));
            }
            // Thumbnail workers still out: look again soon even without a
            // moving floor to pace the loop.
            if self.recent.pending() || self.export_page.has_jobs() || self.source_copy.is_some() {
                let soon = Instant::now() + std::time::Duration::from_millis(100);
                desc.redraw_at = Some(desc.redraw_at.map_or(soon, |t| t.min(soon)));
            }
            // A tile mid-lift: run at the display's pace until it settles.
            if lifting {
                let soon = Instant::now() + std::time::Duration::from_millis(8);
                desc.redraw_at = Some(desc.redraw_at.map_or(soon, |t| t.min(soon)));
            }
            desc.plate = plate;
            return desc;
        }
        // Clips are up: the backdrop's decoder has nothing left to do.
        self.backdrop = None;
        let n = self.videos.len();

        // A multi-frame render that just finished (or was reopened while
        // playing) with Loop on: go to its first frame and play.
        if let Some(at) = self.processors.take_autoplay() {
            let source = self.processors.source_seek(at);
            self.seek_all(source, true);
            self.t = at;
            self.adopt_seek = false;
            self.playing = true;
        }
        if self.playing && self.started {
            let before = self.t;
            self.t += dt as f64 * self.speed;
            // The Process page loops the render on screen: crossing its end
            // returns to its first frame (`sync_jumps` warns the players).
            if let Some((from, to)) = self.processors.loop_range() {
                let to = if self.wrap.is_finite() { to.min(self.wrap - 0.05) } else { to };
                if before < to && self.t >= to {
                    let source = self.processors.source_seek(from);
                    self.seek_all(source, true);
                    self.t = from;
                    self.adopt_seek = false;
                }
            }
            if self.wrap.is_finite() && self.t >= self.wrap - 0.05 {
                self.seek_all(0.0, true);
            }
            // Cut mode plays the RESULT: removed material is jumped over.
            if let Some(to) = self.result_cut().and_then(|c| c.skip(self.t)) {
                let end = if self.wrap.is_finite() { self.wrap - 0.05 } else { f64::MAX };
                self.seek_all(if to >= end { 0.0 } else { to }, true);
            }
        }
        // Process and Export never rest on removed material either: arriving
        // from a ghost on the Timeline moves to the next kept frame.
        if !self.playing && !self.cut_mode && self.started
            && let Some(to) = self.result_cut().and_then(|c| c.skip(self.t)) {
            let end = if self.wrap.is_finite() { self.wrap - 0.05 } else { f64::MAX };
            let to = if to >= end { self.result_cut().and_then(|c| c.keeps().first().map(|k| k.0)).unwrap_or(0.0) } else { to };
            if (to - self.t).abs() > 1e-6 { self.seek_all(to, true); self.adopt_seek = false; }
        }

        // Drain frames against the master clock.
        let mut uploads = Vec::new();
        let t = self.t;
        let active = self.active;
        let capture = self.mask_mode;
        let editor_crops=if self.editor.as_ref().is_some_and(|e|matches!(e.owner,crate::spatial::Owner::Plugin{..})) {self.crop_schedule()}else{Vec::new()};
        let live_scrub = self.processors.scrubbing();
        // A trim is made by eye, so an edge drag shows each frame that lands
        // on the way, like a processor scrub, instead of waiting for the
        // pointer to rest: a right edge's seeks are cold (nothing decodes
        // ahead into removed material), so they queue behind one another.
        // A key's steps are discrete too: held on footage whose seeks land
        // slower than the key repeats, every landing would be superseded.
        let edge_drag = matches!(self.cut_drag, Some(CutDrag::Edge(_))) || self.step_seek;
        let superseded_seek = self.queued_seek.is_some();
        let mut adopt = None;
        let shown: Vec<bool> = (0..self.videos.len()).map(|i| self.on_screen(i)).collect();
        for (i, v) in self.videos.iter_mut().enumerate() {
            if !shown[i] {
                v.stale = true;
                continue;
            }
            if v.stale {
                // Back on screen: catch up with the clock it sat out.
                v.stale = false;
                v.player.seek(t, true);
                v.seeking = true;
                v.seek_sent = std::time::Instant::now();
                v.pending = !self.playing;
                continue;
            }
            let was_pending = v.pending;
            // During a processor drag, show completed exact frames as they
            // arrive while the decoder follows the newest target. The pointer
            // still owns the clock; other seek paths suppress old landings.
            let got = if superseded_seek && !live_scrub && !edge_drag {
                None
            } else if v.pending {
                let g = v.player.take_next();
                if g.is_some() {
                    v.pending = false;
                }
                g
            } else if superseded_seek {
                // Only the pending landing belongs to this intermediate seek;
                // do not drain its decode-ahead against the newer clock.
                None
            } else {
                v.player.take_upto(t + 1e-6)
            };
            if got.is_some() || v.player.failed() || v.player.buffered() > 0 {
                v.seeking = false;
            }
            if let Some((pts, mut buf)) = got {
                if i==active && !editor_crops.is_empty() {buf=crate::spatial::crop_rgba(&buf,v.player.w,v.player.h,pts,&editor_crops);}
                if was_pending && self.adopt_seek && i == active && !self.playing && !superseded_seek {
                    adopt = Some(pts);
                }
                v.shown_pts = pts;
                v.delivered = true;
                // The GPU's copy can't be read back, so a crop export needs
                // its own. Mask mode is paused: this runs on entry and on
                // seeks, not once a frame.
                if capture {
                    v.last_frame = Some(buf.clone());
                }
                if !self.split_preview.as_ref().is_some_and(|p| p.idx == i && p.shown) {
                    uploads.push(Upload { idx: i, w: v.player.w, h: v.player.h, buf });
                }
            }
        }
        if let Some(p) = &mut self.split_preview
            && p.waiting && let Some((pts, buf)) = p.player.take_next() {
                p.waiting = false;
                p.shown = true;
                p.shown_pts = pts;
                uploads.push(Upload { idx: p.idx, w: p.player.w, h: p.player.h, buf });
            }
        // Adopt once for a discrete seek/framestep. Pointer seeks retain
        // the requested clock even when decoding lands on a nearby frame.
        if !self.playing && let Some(pts) = adopt {
            self.t = pts;
        }
        // Follow the newest target after a landing, or once a held processor
        // pointer dwells. Continuous motion gets completed frames without
        // restarting the decoder per event; a pause does not wait on old work.
        if let Some((target, exact)) = self.queued_seek
            && (!self.seek_in_flight() || (live_scrub
                && self.processor_scrub_changed.elapsed() >= PROCESSOR_SCRUB_DWELL)) {
            self.dispatch_seek(target, exact);
        }
        self.prefetch_hover();
        self.sync_jumps();
        if !self.started {
            self.started = self.videos.iter().enumerate()
                .all(|(i, v)| !self.on_screen(i) || v.delivered || v.player.failed());
        }
        let step = dt / RAIL_SLIDE_S;
        let toward = |cur: f32, shown: bool| {
            let target = if shown { 1.0 } else { 0.0 };
            if cur < target { (cur + step).min(target) } else { (cur - step).max(target) }
        };
        if self.fullscreen_rail_available() {
            if self.cursor.0 > self.page_viewport().panel_width + FULLSCREEN_RAIL_GRACE
                && !self.processors.card_pressed() && !self.processors.modal_open() && !self.dropdown_open() {
                self.fullscreen_rail_open = false;
            }
            self.fullscreen_rail_slide = toward(self.fullscreen_rail_slide, self.fullscreen_rail_open);
        } else {
            self.fullscreen_rail_open = false;
            self.fullscreen_rail_slide = 0.;
        }
        if self.fullscreen_rail_available() && self.processors.open {
            let pane = self.processors.side_rect(self.vp);
            if pane.w == 0. || (self.cursor.0 < self.vp.0 - pane.w - FULLSCREEN_RAIL_GRACE
                && !self.processors.inspector_interacting()) {
                self.fullscreen_inspector_open = false;
            }
            self.processors.fullscreen_inspector = Some(toward(
                self.processors.fullscreen_inspector.unwrap_or(0.), self.fullscreen_inspector_open));
        } else {
            self.fullscreen_inspector_open = false;
            self.processors.fullscreen_inspector = None;
        }
        self.rail_slide = toward(self.rail_slide, self.sidebar_visible);
        self.side_slide = toward(self.side_slide, self.show_inspector);
        let step = dt / DETAIL_SLIDE_S;
        let target = if self.show_detail { 1.0 } else { 0.0 };
        self.detail_slide = if self.detail_slide < target { (self.detail_slide + step).min(target) } else { (self.detail_slide - step).max(target) };
        if self.source_scroll > 0. { self.source_scroll = self.source_rail().scroll; }
        self.tick_cut_hot(dt);

        // ---- draw list ----
        let light = self.show_ui && self.header_theme == crate::config::HeaderTheme::Light;
        let mut items = Vec::new();
        if self.cut_mode {
            let width = self.cut_lanes().video.w;
            let (t, moved, held) = (self.t, self.t != self.cut_last_t, self.cut_drag.is_some());
            if let Some(cut) = &mut self.cut {
                cut.fit_view(width);
                if moved && !held { cut.reveal(t, width); }
            }
            self.cut_last_t = self.t;
        }
        let timeline = if !self.processors.open && !self.export_page.open {
            self.draw_source_workspace(&mut items, vp)
        } else { 0..0 };

        let segment = self
            .cut
            .as_ref()
            .filter(|_| self.active == self.cut_video)
            .and_then(|c| {
                c.segments()
                    .into_iter()
                    .find(|s| self.t >= s.start && self.t < s.end)
            });
        self.processors.segment_start = segment.as_ref().map_or(0.0, |s| s.start);
        self.processors.timeline_revision = self
            .cut
            .as_ref()
            .filter(|_| self.active == self.cut_video)
            .map_or(0, |c| {
                c.segments().iter().fold(0u64, |h, s| {
                    h.wrapping_mul(31) ^ s.start.to_bits() ^ s.end.to_bits().rotate_left(19)
                })
            });
        let preview_end = segment.map(|s| s.end);
        let keeps = self.cut.as_ref().filter(|c| self.active == self.cut_video && !c.cuts().is_empty())
            .map(|c| c.keeps()).unwrap_or_default();
        if self.export_page.keeps != keeps { self.export_page.keeps = keeps.clone(); }
        if self.processors.keeps != keeps { self.processors.keeps = keeps; }
        self.processors.input_owner(self.videos[self.active].spatial_id);
        self.processors.set_crops(self.crop_schedule());
        if self.pending_processor_mask && self.editor.is_none() && self.processors.request_mask(false) {
            self.pending_processor_mask = false;
            self.apply_processor_transport();
            if std::mem::take(&mut self.pending_mask_ask) && let Some(m) = self.masks[self.active].as_mut() {
                let at = (m.width as f32 * 0.75, m.height as f32 * 0.75);
                m.stroke(at, at, m.height as f32 * 0.08, 255);
                self.guard_leave(Leave::Tool(WorkspacePage::Sources));
            }
            match std::mem::take(&mut self.pending_autodetect) {
                0 => {}
                run => { self.detection_panel = self.editor.is_some(); if run == 2 && self.detection_panel { self.detect_watermark(); } }
            }
        }
        self.processors.editor_bar = self.mask_mode && !self.inplace_mask();
        if self.inplace_mask() && !self.painting
            && let Some(m) = self.masks[self.active].as_ref() && (m.id, m.revision) != (self.mask_coverage.0, self.mask_coverage.1) {
            let painted = m.pixels.iter().filter(|&&p| p != 0).count();
            self.mask_coverage = (m.id, m.revision, painted as f32 / m.pixels.len().max(1) as f32);
        }
        if self.processors.open {
            self.processors.source_status = self.source_clip_status(self.active);
        }
        self.processors.source(
            self.active,
            [
                self.videos[self.active].player.w,
                self.videos[self.active].player.h,
            ],
            self.playing,
        );
        self.processors.tick(
            &self.videos[self.active].info,
            self.t,
            preview_end,
            &mut uploads,
            n,
        );
        // The mask editor borrows the settings column, so it stays while one is up.
        self.processors.settings_hidden = !self.show_inspector && !self.inplace_mask() && self.vp.0 >= CUT_COLUMNS_MIN_W;
        self.processors.active_editor = self.editor.as_ref().and_then(|editor| match &editor.owner {
            crate::spatial::Owner::Plugin {id,key} => Some((id.clone(),key.clone(),self.crop.is_some())),
            _ => None,
        });
        self.processors.draw(&mut items, self.page_viewport(), n, self.view(), self.show_ui, &self.compare, |items, preview| {
            if self.mask_mode { self.draw_processor_editor_video(items); }
            else { preview.draw(items, true); }
        });
        if self.processors.open && self.mask_mode && self.show_ui {
            let canvas = self.canvas();
            let inplace = self.inplace_mask();
            let bar = if inplace { self.processors.tool_bar(self.page_viewport()) } else { ButtonBar::at(canvas.x,HEADER_H,canvas.w) };
            items.push(Item::Clip(Some(bar.r)));
            bar.draw(&mut items);
            let controls = self.embedded_editor_controls();
            for c in &controls {
                if !contains(bar.r, c.r.x, c.r.y) { continue; }
                let hovered = self.cursor_inside && contains(c.r, self.cursor.0, self.cursor.1);
                let disabled = self.control_dead(&c.action);
                let primary = inplace && (matches!(c.action, Action::ApplyEdit | Action::LeaveApply | Action::DetectAccept)
                    || matches!(c.action, Action::DetectRun) && c.label == "Detect");
                let compact_review = matches!(&self.detection_result, Some(Detection::Proposal(_)))
                    && self.autodetect_compact(bar.content().w)
                    && matches!(c.action, Action::DetectAccept | Action::DetectRun | Action::DetectDiscard);
                if compact_review || matches!(c.action, Action::DetectOffset(_)) {
                    ButtonBar::compact(&mut items, c.r, &c.label, hovered, disabled, primary);
                }
                else if primary { ButtonBar::primary(&mut items, c.r, &c.label, hovered, disabled); }
                else { c.draw(&mut items, hovered, disabled); }
            }
            if let Some(Detection::Proposal(review)) = &self.detection_result
                && let Some(shrink) = controls.iter().find(|c| matches!(c.action, Action::DetectOffset(-1)))
                && let Some(grow) = controls.iter().find(|c| matches!(c.action, Action::DetectOffset(1)))
            {
                let left = shrink.r.x + shrink.r.w + ButtonBar::GAP;
                let right = grow.r.x - ButtonBar::GAP;
                let offset = match review.offset {
                    0 => "0 px".into(),
                    n if n < 0 => format!("−{} px", -n),
                    n => format!("+{n} px"),
                };
                let label = if right - left >= 72. { format!("Edge {offset}") } else { offset };
                ui_label(&mut items, (left + right) / 2., grow.r.y + grow.r.h / 2., 12.,
                    WORKSPACE_TEXT, label, Align::Center, right - left);
            }
            if inplace && self.leave_prompt.is_some() {
                let c = bar.content();
                let end = controls.first().map_or(c.x + c.w, |d| d.r.x);
                items.push(Item::Rect(RectItem { radius: 4., ..RectItem::new(RectPx { x: c.x + 2., y: c.y + c.h / 2. - 4., w: 8., h: 8. }, WARNING) }));
                ui_label(&mut items, c.x + 18., c.y + c.h / 2., 12., WARNING, "Unapplied mask changes. Apply before leaving?", Align::Left, (end - c.x - 28.).max(1.));
            }
            let sensitivity = self.autodetect_sensitivity_track(&controls);
            if let Some(track) = sensitivity
                && let Some(Detection::Proposal(review)) = &self.detection_result
            {
                let t = f32::from(review.sensitivity) / f32::from(crate::watermark::MAX_SENSITIVITY);
                let label = format!("Sensitivity {}%", review.sensitivity * 10);
                ui_label(&mut items, track.x, track.y - 8., 10., WORKSPACE_TEXT, label, Align::Left, track.w + 8.);
                items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(track, hex_color(0x222222)) }));
                items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(RectPx { w: track.w * t, ..track }, DETECT_ORANGE) }));
                items.push(Item::Rect(RectItem { radius: 4., ..RectItem::new(RectPx {
                    x: track.x + track.w * t - 4., y: track.y - 2., w: 8., h: 8.,
                }, WORKSPACE_TEXT) }));
            }
            if inplace && self.leave_prompt.is_none() && self.detection_panel {
                let c = bar.content();
                let end = controls.iter().filter(|d| contains(bar.r, d.r.x, d.r.y)).map(|d| d.r.x).fold(c.x + c.w, f32::min);
                let start = sensitivity.map_or(c.x + 2., |track| track.x + track.w + 16.);
                let room = (end - start - 12.).max(0.);
                let (text, color, progress) = self.autodetect_bar_text(room);
                let text_w = if progress.is_some() { room.min(250.) } else { room };
                if text_w >= 40. {
                    ui_label(&mut items, start, c.y + c.h / 2., 12., color, text, Align::Left, text_w);
                }
                if let Some(f) = progress.filter(|_| room > 320.) {
                    let track = RectPx { x: c.x + 262., y: c.y + c.h / 2. - 2., w: room - 262., h: 4. };
                    items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(track, hex_color(0x1a1a1a)) }));
                    items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(RectPx { w: track.w * f.clamp(0., 1.), ..track }, DETECT_ORANGE) }));
                }
            }
            items.push(Item::Clip(None));
            if inplace { if self.detection_panel { self.draw_autodetect_setup(&mut items); } else { self.draw_mask_inspector(&mut items); } }
        }
        if self.show_ui {self.draw_detection_range(&mut items);}


        if self.ready() { self.export_page.reset_source(&self.videos[self.active].info); }
        self.export_page.poll(&mut uploads, n + 1);
        if let Some(path) = self.export_page.take_as_source() {
            self.cmds.push(Cmd::OpenExportAsSource(path));
        }
        // Only the original view (Tab) draws the source, so only it seeks there:
        // following a running export would otherwise exact-seek every clip once
        // per rendered frame, decoding the source a second time beside the job.
        // The newest target waits in `seek` until Tab asks for it.
        if self.export_page.open && self.export_page.original
            && let Some(t) = self.export_page.seek.take() { self.seek_all(t,true);self.adopt_seek=false; }
        if self.export_page.open {
            self.update_export_copy_availability();
            self.export_page.draw(&mut items,self.page_viewport(),self.active,n+1,&self.videos[self.active].info,self.cursor,self.videos[self.active].shown_pts,self.show_ui,self.view());
        }
        if self.show_ui {
            items.push(Item::Clip(None));
            if self.processors.open || self.export_page.open {
                let viewport = self.page_viewport();
                if !viewport.panel_visible() {
                    items.push(Item::Rect(RectItem::new(RectPx { x: 0., y: HEADER_H, w: viewport.sidebar_width,
                        h: vp.1 - HEADER_H - STATUS_H }, WORKSPACE_PANEL)));
                    let button = viewport.compact_button();
                    draw_sidebar_toggle(&mut items, button, false, false,
                        self.cursor_inside && !self.dropdown_open() && contains(button, self.cursor.0, self.cursor.1));
                }
            }
            if light {
                crate::workspace_theme::light(&mut items[..timeline.start]);
                crate::workspace_theme::light(&mut items[timeline.end..]);
            }
            self.build_header(&mut items);
            self.draw_tab_tooltip(&mut items);
            let after_header = items.len();
            if !self.export_page.open && !self.processors.open { self.build_status_line(&mut items, vp); }
            if self.ready() {
                if self.footer_fullscreen().x + 116. <= vp.0 - 16.0 - status_build_width() {
                    status_build_label(&mut items, vp, vp.1 - STATUS_H / 2.0);
                }
                let r = self.footer_fullscreen();
                let hint = if self.keys.fullscreen_video == Key::Enter && self.editor.is_none()
                    && !self.export_page.editing_filename() { "↵" } else { "" };
                draw_cut_footer_button(&mut items, r, "Fullscreen", hint, false,
                    self.cursor_inside && !self.dropdown_open() && contains(r, self.cursor.0, self.cursor.1), false);
            }
            if let Some(d) = &self.segment_dialog {
                d.panel.draw_picker_with_caption(&mut items, self.page_viewport(),
                    &format!("{} – {} · Applied when you render this segment on Timeline.", fmt_hms(d.start), fmt_hms(d.end)));
            }
            if self.processors.open { self.processors.draw_picker(&mut items, self.page_viewport()); }
            if light { crate::workspace_theme::light(&mut items[after_header..]); }
        }
        if self.fullscreen_rail_available() {
            let overlay_start = items.len();
            let viewport = self.page_viewport();
            if viewport.panel_visible() {
                items.push(Item::Clip(None));
                items.push(Item::Rect(RectItem::new(RectPx { x: viewport.panel_x, y: 0., w: viewport.panel_width, h: vp.1 }, hex_color(0x050505))));
                if self.processors.open { self.processors.draw_rail_overlay(&mut items, viewport); }
                else { self.export_page.draw_rail_overlay(&mut items, viewport, self.active, &self.videos[self.active].info, self.cursor); }
            }
            if self.processors.open {
                let pane = self.processors.side_rect(vp);
                if pane.x < vp.0 && !self.processors.modal_open() {
                    items.push(Item::Clip(None));
                    items.push(Item::Rect(RectItem::new(RectPx { y: 0., h: vp.1, ..pane }, hex_color(0x050505))));
                    self.processors.draw_settings(&mut items, viewport);
                }
                self.processors.draw_picker(&mut items, viewport);
            }
            if self.header_theme == crate::config::HeaderTheme::Light {
                crate::workspace_theme::light(&mut items[overlay_start..]);
            }
        }
        if self.show_ui { self.draw_alert(&mut items, vp); }
        if self.shortcut_sheet { self.draw_shortcut_sheet(&mut items, vp); }
        let animating = self.source_copy.is_some() || self.export_page.has_jobs() || self.export_page.playing() || self.processors.animating()
            || (self.export_page.open && self.export_page.queue_fold.animating())
            || self.playing
            || !self.started
            || self.cut_thumb.play.is_some()
            || self.cut_hot_animating()
            || self.alert.as_ref().is_some_and(|(_, at)| at.elapsed().as_secs_f32() < ALERT_S)
            || self.rail_sliding();
        FrameDesc {
            badge_pointer: (self.cursor_inside && !self.dropdown_open() && !self.processors.modal_open()
                && self.segment_dialog.is_none() && self.leave_prompt.is_none()).then_some(self.cursor),
            // Timeline's page is black, so the canvas's rounded corners cut into black.
            clear: if light { hex_color(crate::workspace_theme::PAPER) } else if self.cut_mode && self.show_ui { [0.0, 0.0, 0.0, 1.0] } else { FRAME_BG },
            uploads,
            plate: None,
            thumbs: {
                let mut thumbs = std::mem::take(&mut self.cut_thumb.uploads);
                thumbs.append(&mut self.processors.thumb_uploads);
                thumbs
            },
            items,
            animating,
            redraw_at: if animating {
                None
            } else if live_scrub && self.queued_seek.is_some() {
                Some(self.processor_scrub_changed + PROCESSOR_SCRUB_DWELL)
            } else {
                let idle = Instant::now() + std::time::Duration::from_millis(
                    if self.split_preview.as_ref().is_some_and(|p| p.waiting) { 16 } else { 100 });
                // A focused field's caret changes on the half second.
                Some(self.next_blink().map_or(idle, |blink| blink.min(idle)))
            },
        }
    }

    /// Shared layout for drawing and hit testing; the image transform is always
    /// relative to this canvas, including in mask/crop and side-by-side modes.
    fn page_viewport(&self) -> PageViewport {
        let default_width = if self.processors.open || self.export_page.open {
            (self.vp.0 - 840.).clamp(SOURCES_DEFAULT_W, 280.)
        } else { SOURCES_DEFAULT_W };
        let mut viewport = PageViewport::sliding(self.vp, self.source_width.unwrap_or(default_width).max(SOURCES_DEFAULT_W), self.rail_slide);
        if self.fullscreen_rail_available() {
            viewport.sidebar_width = (viewport.panel_width * slide_ease(self.fullscreen_rail_slide)).round();
            viewport.panel_x = viewport.sidebar_width - viewport.panel_width;
        }
        viewport
    }

    fn fullscreen_rail_available(&self) -> bool {
        self.fullscreen && !self.show_ui && (self.processors.open || (self.export_page.open && self.export_page.has_render()))
    }

    fn fullscreen_inspector_hit(&self, x: f32) -> bool {
        self.fullscreen_rail_available() && self.processors.open
            && self.processors.fullscreen_inspector.is_some_and(|slide| slide > 0.)
            && x >= self.processors.side_rect(self.vp).x && x < self.vp.0
    }

    fn fullscreen_panel_hit(&self, x: f32) -> bool {
        self.fullscreen_rail_hit(x) || self.fullscreen_inspector_hit(x)
    }

    fn fullscreen_rail_hit(&self, x: f32) -> bool {
        self.fullscreen_rail_available() && x >= 0. && x < self.page_viewport().sidebar_width
    }

    fn workspace(&self) -> Workspace {
        // Frame detail and the encode rail grow the lanes upward; the
        // transport, the canvas AND the rail are laid out against that.
        let lift = if self.show_ui && self.cut_mode {
            self.frame_detail_extra() + if self.cut_encode_rail() { 26.0 } else { 0.0 }
        } else { 0.0 };
        Workspace::new(self.vp, self.show_ui, self.cut_mode, self.workspace_mode() == WorkspacePage::Sources, lift, self.rail_slide, self.side_slide, self.detail_slide, self.source_width)
    }

    fn cut_frame_cells(&self) -> bool {
        self.cut.as_ref().is_some_and(|c| c.pps / self.fps.max(1.0) >= 32.0)
    }

    /// Use the same visible-frame density as the marker renderer, including VFR.
    fn frame_markers_visible(&self) -> bool {
        let Some(c) = &self.cut else { return false };
        if c.frames.is_empty() { return false; }
        let width = self.cut_lanes().video.w;
        let (from, to) = (c.source(c.t0), c.source(c.t0 + c.span(width)));
        let lo = c.frames.partition_point(|t| *t < from).saturating_sub(1);
        let hi = c.frames.partition_point(|t| *t <= to);
        hi - lo <= (width / 10.0) as usize + 1 && (lo..hi).any(|i|
            (c.frames.get(i+1).copied().unwrap_or(c.duration)-c.frames[i])*c.pps >= 10.0)
    }

    fn frame_detail(&self) -> bool {
        self.cut.as_ref().is_some_and(|c| !c.frames.is_empty() && c.pps * c.duration / c.frames.len().max(1) as f64 >= 80.0 - 1e-6)
    }

    fn frame_video_height(&self) -> f32 {
        if !self.frame_detail() { return 56.0; }
        let info = &self.videos[self.active].info;
        // Keep portrait pictures inside a bounded thumbnail, too.
        (154.0 * info.height as f32 / info.width.max(1) as f32).min(120.0) + 50.0
    }

    fn frame_detail_extra(&self) -> f32 {
        if self.frame_detail() { self.frame_video_height() - 56.0 + 36.0 + 44.0 } else { 0.0 }
    }

    pub fn start_frame_detail(&mut self, changes: bool) {
        self.set_cut_mode(true);
        self.frame_changes = changes;
        self.frame_detail_boot = true;
    }

    fn frame_mode_rects(&self) -> [RectPx; 2] {
        let tl = self.workspace().timeline;
        [0.0, 80.0].map(|dx| RectPx { x: tl.x + CUT_GUTTER + dx, y: tl.y + 4.0, w: 76.0, h: 28.0 })
    }

    /// Visible, kept frames in display order. These rects drive requests and paint.
    fn frame_tiles(&self) -> Vec<(usize, f64, char, bool, RectPx)> {
        if !self.frame_detail() { return Vec::new(); }
        let c = self.cut.as_ref().unwrap();
        let v = self.cut_lanes().video;
        let (from, end) = (c.source(c.t0), c.source(c.t0 + c.span(v.w)));
        let lo = c.frames.partition_point(|t| *t < from).saturating_sub(1);
        let hi = c.frames.partition_point(|t| *t < end);
        let segs = c.segments();
        let info=&self.videos[self.active].info;
        let aspect=info.width.max(1) as f32 / info.height.max(1) as f32;
        (lo..hi).take(256).filter_map(|i| {
            let t = c.frames[i];
            let seg = segs.iter().find(|s| !s.cut && t >= s.start && t < s.end)?;
            let to = c.frames.get(i+1).copied().unwrap_or(c.duration).min(seg.end);
            let fi = c.frame_info.partition_point(|f| f.pts < t - 1e-6);
            let info = c.frame_info.get(fi).filter(|f| (f.pts-t).abs() < 1e-6);
            let key = info.map_or_else(|| c.keys.binary_search_by(|k| k.total_cmp(&t)).is_ok(), |f| f.key);
            let width=(((to-t)*c.pps) as f32-4.0).clamp(7.0,160.0).min(120.0*aspect+6.0);
            Some((i, t, info.map_or('?', |f| f.kind), key, RectPx {
                x: v.x + ((c.pos(t)-c.t0)*c.pps) as f32 + 2.0, y: v.y + 24.0,
                w: width, h: (width-6.0)/aspect+26.0 }))
        }).collect()
    }

    fn frame_thumb_key(&self, index: usize, key: bool) -> i64 {
        -1 - index as i64 * 2 - i64::from(self.frame_changes && !key)
    }

    fn cut_encode_rail(&self) -> bool {
        self.cut_frame_cells() &&
            self.cut.as_ref().is_some_and(|c| !c.pending_gops().is_empty())
    }

    fn source_rail(&self) -> SourceRailLayout {
        SourceRailLayout::new(self.workspace(), &self.videos, self.source_scroll)
    }

    fn source_drop_index(&self, y: f32) -> usize {
        let rail = self.source_rail();
        (rail.visible.start..rail.rows.len()).find(|&i| {
            let row = rail.card(i).row;
            y < row.y + row.h / 2.
        }).unwrap_or(rail.rows.len())
    }

    /// The Process page's mask editor works in place: the picture, zoom and
    /// playhead stay put, the bar under the picture carries the tools and the
    /// settings column becomes the mask inspector.
    /// The in-place editor holds strokes its owner has not been given.
    fn mask_dirty(&self) -> bool {
        self.inplace_mask() && self.editor_baseline.as_ref().zip(self.masks[self.active].as_ref())
            .is_some_and(|(was, m)| !std::sync::Arc::ptr_eq(was, &m.pixels) && **was != *m.pixels)
    }
    /// Asks before `to` drops unapplied strokes; true when it asked (or is
    /// already asking), so the caller holds the move until the answer.
    fn guard_leave(&mut self, to: Leave) -> bool {
        if self.leave_prompt.is_some() { return true; }
        if !self.mask_dirty() { return false; }
        self.commit_stroke();
        self.painting = false; self.stroke_last = None;
        self.leave_prompt = Some(to);
        true
    }
    fn answer_leave(&mut self, apply: Option<bool>) {
        let Some(to) = self.leave_prompt.take() else { return; };
        let Some(apply) = apply else { return; };
        // Applying on the way out to Close is Done: it renders the frame.
        if apply && matches!(to, Leave::Close) { self.activate(Action::ApplyEdit); return; }
        self.finish_editor(apply);
        match to {
            Leave::Close => {}
            Leave::Tool(t) => self.activate(Action::Tool(t)),
            Leave::Focus(id) => self.processors.focus_id(&id),
        }
    }

    /// Autodetect inside the in-place mask editor: the setup takes the
    /// inspector column, the range sits on the transport and the bar under
    /// the picture runs it. The picture is never covered.
    fn autodetect_setup(&self) -> bool { self.inplace_mask() && self.detection_panel }
    fn detection_range_whole(&self) -> bool {
        let d = self.videos[self.active].info.duration;
        self.detection_range.is_none_or(|r| r.start <= 1e-6 && r.end >= d - 1e-6)
    }
    fn detection_summary(&self) -> String {
        let frames = self.detection_sample_count().map_or("all frames".into(), |n| format!("{n} frames"));
        let range = if self.detection_range_whole() { "whole clip".into() }
            else { let r = self.detection_range.unwrap(); format!("{}–{}", fmt_time(r.start), fmt_time(r.end)) };
        let area = match self.detection_area.and(self.detection_search_region()) { Some([_, _, w, h]) => format!("{w}×{h} area"), None => "whole frame".into() };
        format!("{frames} · {range} · {area}")
    }
    /// What the bar says beside its buttons, in which colour, and how far a
    /// running detection has read.
    fn autodetect_bar_text(&self, room: f32) -> (String, [f32; 4], Option<f32>) {
        if let Some(task) = &self.watermark_task {
            let (n, total) = task.progress_counts();
            return (task.status(), WORKSPACE_TEXT, Some(n as f32 / total.max(1) as f32));
        }
        match &self.detection_result {
            Some(Detection::Proposal(review)) => {
                let text = if review.added == 0 {
                    "No new pixels".into()
                } else if room >= 150. {
                    let percent = review.added as f32 * 100. / review.preview.pixels.len() as f32;
                    format!("{} px to add · {percent:.2}%", review.added)
                } else {
                    format!("{} px to add", review.added)
                };
                let text = if review.barely_changes && room >= 280. {
                    format!("{text} · Little motion")
                } else {
                    text
                };
                (text, hex_color(0xff9d3a), None)
            }
            Some(Detection::Nothing(why)) => (why.clone(), WARNING, None),
            None if !self.mask_status.is_empty() => (self.mask_status.clone(), WORKSPACE_TEXT, None),
            None => (format!("Autodetect · {}", self.detection_summary()), WORKSPACE_TEXT, None),
        }
    }
    fn has_detection_sensitivity(&self) -> bool {
        matches!(&self.detection_result, Some(Detection::Proposal(review))
            if review.evidence.as_ref().is_some_and(|evidence| !evidence.is_empty()))
    }

    fn autodetect_compact(&self, width: f32) -> bool {
        width < if self.has_detection_sensitivity() { 560. } else { DETECT_REVIEW_WIDE_W }
    }

    fn autodetect_sensitivity_track(&self, controls: &[Control]) -> Option<RectPx> {
        if !self.has_detection_sensitivity() {
            return None;
        }
        let shrink = controls.iter().find(|c| matches!(c.action, Action::DetectOffset(-1)))?;
        let bar = self.processors.tool_bar(self.page_viewport()).content();
        let x = bar.x + 6.;
        Some(RectPx { x, y: bar.y + 18., w: (shrink.r.x - x - 12.).clamp(1., 172.), h: 4. })
    }

    fn set_detection_sensitivity(&mut self, x: f32) {
        let Some(track) = self.autodetect_sensitivity_track(&self.embedded_editor_controls()) else { return; };
        let level = (((x - track.x) / track.w).clamp(0., 1.) * f32::from(crate::watermark::MAX_SENSITIVITY)).round() as u8;
        if let Some(Detection::Proposal(review)) = &mut self.detection_result
            && level != review.sensitivity
            && let Some(evidence) = &review.evidence
        {
            let mask = self.masks[self.active].as_ref().unwrap();
            review.sensitivity = level;
            review.original = evidence.select([mask.width as usize, mask.height as usize], level);
            review.refresh(mask);
            self.mask_status = if review.weak && review.added == 0 && level < crate::watermark::MAX_SENSITIVITY {
                "Weak candidates · raise sensitivity".into()
            } else {
                String::new()
            };
        }
    }

    fn autodetect_controls(&self) -> Vec<Control> {
        let bar = self.processors.tool_bar(self.page_viewport());
        let mut out = Vec::new();
        // The bar: one decision per state, primary at the right end.
        let content = bar.content();
        let side = self.processors.side_rect(self.vp);
        let compact_actions = self.has_detection_sensitivity() && content.w < 390. && side.w > 0.;
        let mut x = content.x + content.w;
        let trailing = |out: &mut Vec<Control>, x: &mut f32, label: &str, w: f32, action: Action| {
            *x -= w; out.push(Control::new(bar.control(*x, w), label, false, action)); *x -= ButtonBar::GAP;
        };
        if self.watermark_task.is_some() { trailing(&mut out, &mut x, "Stop", 64., Action::DetectRun); }
        else { match &self.detection_result {
            Some(Detection::Proposal(_)) => {
                let compact = self.autodetect_compact(content.w);
                let (add, retry, discard, step, value) = if compact {
                    (86., 42., 50., 24., 40.)
                } else {
                    (108., 88., 72., 28., 72.)
                };
                trailing(&mut out, &mut x, "Add to mask", add, Action::DetectAccept);
                if !compact_actions {
                    trailing(&mut out, &mut x, if compact { "Retry" } else { "Run again" }, retry, Action::DetectRun);
                    trailing(&mut out, &mut x, "Discard", discard, Action::DetectDiscard);
                }
                trailing(&mut out, &mut x, "+", step, Action::DetectOffset(1));
                x -= value + ButtonBar::GAP;
                trailing(&mut out, &mut x, "−", step, Action::DetectOffset(-1));
            }
            Some(Detection::Nothing(_)) => {
                // Each one widens the search by a single setting and runs.
                trailing(&mut out, &mut x, "Back", 56., Action::DetectDiscard);
                if self.detection_area.is_some() { trailing(&mut out, &mut x, "Whole frame", 100., Action::DetectRetry(2)); }
                if !self.detection_range_whole() { trailing(&mut out, &mut x, "Whole clip", 92., Action::DetectRetry(1)); }
                if self.detection_samples < 7 { trailing(&mut out, &mut x, "More frames", 100., Action::DetectRetry(0)); }
            }
            None => trailing(&mut out, &mut x, "Detect", 84., Action::DetectRun),
        } }
        // The column: back to the brush, then where and which part.
        let s = side;
        let (cx, w) = (s.x + 16., (s.w - 32.).max(1.));
        let half = |y: f32, i: usize| RectPx { x: cx + i as f32 * ((w - 4.) / 2. + 4.), y: s.y + y, w: (w - 4.) / 2., h: 26. };
        out.push(Control::new(RectPx { x: cx, y: s.y + 12., w: 72., h: 26. }, "‹ Brush", false, Action::Autodetect));
        if compact_actions {
            out.push(Control::new(half(130., 0), "Discard", false, Action::DetectDiscard));
            out.push(Control::new(half(130., 1), "Run again", false, Action::DetectRun));
        }
        let idle = self.watermark_task.is_none() && self.detection_result.is_none();
        if idle {
            out.push(Control::new(half(130., 0), "Whole frame", self.detection_area.is_none(), Action::DetectWhere(false)));
            out.push(Control::new(half(130., 1), "Draw area", self.detection_area.is_some(), Action::DetectWhere(true)));
            let v = &self.videos[self.active].info;
            let near = crate::watermark::Range::near(self.t, v.duration);
            let is_near = self.detection_range.is_some_and(|r| (r.start - near.start).abs() < 1e-6 && (r.end - near.end).abs() < 1e-6);
            out.push(Control::new(half(224., 0), "Near playhead", is_near && !self.detection_range_whole(), Action::DetectRange(0)));
            out.push(Control::new(half(224., 1), "Whole clip", self.detection_range_whole(), Action::DetectRange(1)));
        }
        out
    }
    fn draw_autodetect_setup(&self, items: &mut Vec<Item>) {
        let s = self.processors.side_rect(self.vp);
        if s.w > 0. {
            items.push(Item::Clip(None));
            items.push(Item::Rect(RectItem::new(s, WORKSPACE_PANEL)));
            items.push(Item::Clip(Some(s)));
            let (x, w) = (s.x + 16., (s.w - 32.).max(1.));
            let idle = self.watermark_task.is_none() && self.detection_result.is_none();
            let ink = if idle { WORKSPACE_TEXT } else { WORKSPACE_MUTED };
            let line = |items: &mut Vec<Item>, y: f32, px: f32, color: [f32; 4], t: &str| ui_label(items, x, s.y + y, px, color, t, Align::Left, w);
            line(items, 62., 13., WORKSPACE_TEXT, "Autodetect");
            line(items, 81., 10., WORKSPACE_MUTED, "Finds pixels that stay still while");
            line(items, 95., 10., WORKSPACE_MUTED, "the picture changes.");
            let compact_review = self.has_detection_sensitivity() && self.processors.tool_bar(self.page_viewport()).content().w < 390.;
            line(items, 118., 10., WORKSPACE_MUTED, if compact_review { "REVIEW" } else { "1 · WHERE TO LOOK" });
            if !compact_review {
                match self.detection_area.and(self.detection_search_region()) {
                    Some([_, _, aw, ah]) => { line(items, 172., 10., WORKSPACE_MUTED, &format!("{aw} × {ah} px. Drag the box on the")); line(items, 186., 10., WORKSPACE_MUTED, "picture to adjust."); }
                    None => { line(items, 172., 10., WORKSPACE_MUTED, "Slowest, and a few stray pixels are"); line(items, 186., 10., WORKSPACE_MUTED, "possible. Draw an area to limit it."); }
                }
            }
            line(items, 212., 10., WORKSPACE_MUTED, "2 · WHICH PART OF THE CLIP");
            let d = self.videos[self.active].info.duration;
            let r = self.detection_range.unwrap_or(crate::watermark::Range { start: 0., end: d });
            line(items, 266., 10., ink, &format!("{} – {}", fmt_time(r.start), fmt_time(r.end)));
            line(items, 280., 10., WORKSPACE_MUTED, "Drag the orange handles on the transport.");
            line(items, 306., 10., WORKSPACE_MUTED, "3 · HOW MANY FRAMES");
            line(items, 324., 11., ink, "Frames");
            ui_label(items, x + w, s.y + 324., 11., ink, self.detection_sample_count().map_or("All".into(), |n| n.to_string()), Align::Right, 60.);
            let t = self.detection_samples_track();
            items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(RectPx { y: t.y + 4., h: 4., ..t }, hex_color(0x383838)) }));
            for (i, label) in ["8", "16", "32", "64", "128", "256", "512", "All"].into_iter().enumerate() {
                let tx = t.x + t.w * i as f32 / 7.;
                items.push(Item::Rect(RectItem::new(RectPx { x: tx - 0.5, y: t.y + 1., w: 1., h: 10. }, WORKSPACE_MUTED)));
                let align = if i == 0 { Align::Left } else if i == 7 { Align::Right } else { Align::Center };
                ui_label(items, tx, t.y + 24., 9., if i == self.detection_samples { WORKSPACE_TEXT } else { WORKSPACE_MUTED }, label, align, 30.);
            }
            items.push(Item::Rect(RectItem { radius: 5., ..RectItem::new(RectPx { x: t.x + t.w * self.detection_samples as f32 / 7. - 5., y: t.y - 3., w: 10., h: 18. },
                if idle { DETECT_ORANGE } else { WORKSPACE_MUTED }) }));
            line(items, 384., 10., WORKSPACE_MUTED, "More frames find fainter marks and");
            line(items, 398., 10., WORKSPACE_MUTED, "take longer. All reads every frame.");
            let plate = RectPx { x, y: s.y + 420., w, h: 46. };
            items.push(Item::Rect(RectItem { radius: 6., ..RectItem::new(plate, hex_color(0x0b1926)) }));
            ui_label(items, plate.x + 10., plate.y + 15., 10., hex_color(0xb9d9f5), "Will read", Align::Left, w - 20.);
            ui_label(items, plate.x + 10., plate.y + 31., 11., WORKSPACE_TEXT, self.detection_summary(), Align::Left, w - 20.);
            for c in self.autodetect_controls() {
                if !contains(s, c.r.x, c.r.y) { continue; }
                c.draw(items, self.cursor_inside && contains(c.r, self.cursor.0, self.cursor.1), false);
            }
            items.push(Item::Clip(None));
        }
        // The range lives on the real transport: a band, the frames that will
        // be read as ticks, and a handle at each end.
        if let Some(range) = self.detection_range {
            let v = &self.videos[self.active].info;
            let track = self.detection_track();
            let at = |t: f64| track.x + track.w * (t / v.duration.max(0.001)) as f32;
            items.push(Item::Rect(RectItem { radius: 1.5, ..RectItem::new(RectPx { x: at(range.start), y: track.y + 7., w: (at(range.end) - at(range.start)).max(1.), h: 3. }, hex_color(0x68421e)) }));
            if let Ok(samples) = range.samples_count(v.duration, v.fps, Some(self.detection_sample_count().unwrap_or(128).min(128))) {
                for t in samples.iter().step_by(samples.len().div_ceil(128).max(1)) {
                    items.push(Item::Rect(RectItem::new(RectPx { x: at(*t) - 0.5, y: track.y + 11., w: 1., h: 4. }, DETECT_ORANGE)));
                }
            }
            for t in [range.start, range.end] {
                items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(RectPx { x: at(t) - 3., y: track.y - 6., w: 6., h: 16. }, DETECT_ORANGE) }));
            }
        }
        items.push(Item::Rect(RectItem::new(self.processors.rail_rect(self.page_viewport()), [0., 0., 0., 0.78])));
    }
    /// A reviewed detection joins the mask as one undo step.
    fn merge_detection(&mut self, pixels: impl IntoIterator<Item = u8>, added: usize, samples: usize) {
        let mask = self.masks[self.active].as_mut().unwrap();
        let previous = mask.pixels.clone();
        let dst = std::sync::Arc::make_mut(&mut mask.pixels);
        for (dst, src) in dst.iter_mut().zip(pixels) { if src != 0 { *dst = 255; } }
        mask.revision += 1;
        self.record_mask(previous);
        self.mask_status = format!("Added {added} pixels from {samples} nearby frames · inspect mask, ⌘Z to undo");
    }
    fn inplace_mask(&self) -> bool {
        self.processors.open && self.mask_mode && self.crop.is_none() && self.show_ui && self.editor.is_some()
    }
    /// How the mask layer is drawn, `None` for hidden (`Item::Mask::style`).
    fn mask_style(&self) -> Option<f32> {
        if !self.inplace_mask() { return Some(0.); }
        match self.mask_view { 0 => Some(1.), 1 => Some(2.), _ => None }
    }
    fn mask_owner_name(&self) -> String {
        match self.editor.as_ref().map(|e| &e.owner) {
            Some(crate::spatial::Owner::Plugin { id, .. }) => self.processors.name_of(id).unwrap_or(id).to_owned(),
            _ => "Source".into(),
        }
    }
    /// The brush slider's track; 4 to 512 image pixels on a log scale.
    fn brush_slider(&self) -> RectPx {
        let s = self.processors.side_rect(self.vp);
        RectPx { x: s.x + 16., y: s.y + 104., w: (s.w - 32.).max(1.), h: 4. }
    }
    fn set_brush_from_slider(&mut self, x: f32) {
        let r = self.brush_slider();
        let t = ((x - r.x) / r.w).clamp(0., 1.);
        self.brush_diameter = 2f32.powf(2. + 7. * t).round();
    }
    fn mask_inspector_controls(&self) -> Vec<Control> {
        let s = self.processors.side_rect(self.vp);
        let (x, w) = (s.x + 16., (s.w - 32.).max(1.));
        let row = |y: f32, n: usize, i: usize| { let bw = (w - 4. * (n - 1) as f32) / n as f32; RectPx { x: x + i as f32 * (bw + 4.), y: s.y + y, w: bw, h: 26. } };
        let mut out = Vec::new();
        for (i, px) in [16u16, 32, 64, 128].into_iter().enumerate() {
            out.push(Control::new(row(120., 4, i), &px.to_string(), (self.brush_diameter - px as f32).abs() < 0.5, Action::BrushPreset(px)));
        }
        for (i, label) in ["Overlay", "Mask", "Hidden"].into_iter().enumerate() {
            out.push(Control::new(row(186., 3, i), label, self.mask_view == i as u8, Action::MaskView(i as u8)));
        }
        for (i, (label, action)) in [("Invert", Action::InvertMask), ("Clear", Action::ClearMask), ("Export", Action::Save)].into_iter().enumerate() {
            out.push(Control::new(row(356., 3, i), label, false, action));
        }
        out
    }
    fn draw_mask_inspector(&self, items: &mut Vec<Item>) {
        let s = self.processors.side_rect(self.vp);
        if s.w > 0. {
            items.push(Item::Clip(None));
            items.push(Item::Rect(RectItem::new(s, WORKSPACE_PANEL)));
            items.push(Item::Clip(Some(s)));
            let (x, w) = (s.x + 16., (s.w - 32.).max(1.));
            let head = |items: &mut Vec<Item>, y: f32, t: &str| ui_label(items, x, s.y + y, 10., WORKSPACE_MUTED, t, Align::Left, w);
            ui_label(items, x, s.y + 24., 13., WORKSPACE_TEXT, "Mask", Align::Left, w);
            ui_label(items, x, s.y + 43., 10., WORKSPACE_MUTED, self.mask_owner_name(), Align::Left, w);
            head(items, 72., "BRUSH");
            ui_label(items, x, s.y + 90., 11., WORKSPACE_TEXT, if self.mask_erase { "Eraser size" } else { "Size" }, Align::Left, w - 70.);
            ui_label(items, x + w, s.y + 90., 11., WORKSPACE_TEXT, format!("{:.0} px", self.brush_diameter), Align::Right, 70.);
            let track = self.brush_slider();
            let t = ((self.brush_diameter.max(1.).log2() - 2.) / 7.).clamp(0., 1.);
            items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(track, hex_color(0x2a2a2a)) }));
            items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(RectPx { w: track.w * t, ..track }, ACCENT) }));
            items.push(Item::Rect(RectItem { radius: 6., ..RectItem::new(RectPx { x: track.x + track.w * t - 6., y: track.y - 4., w: 12., h: 12. }, WORKSPACE_TEXT) }));
            head(items, 168., "VIEW");
            head(items, 234., "COVERAGE");
            let (id, w_px, h_px) = self.masks[self.active].as_ref().map_or((0, 0, 0), |m| (m.id, m.width, m.height));
            let share = if self.mask_coverage.0 == id { self.mask_coverage.2 * 100. } else { 0. };
            ui_label(items, x, s.y + 254., 12., WORKSPACE_TEXT, if share > 0. { format!("{share:.1}% of frame") } else { "Nothing painted yet".into() }, Align::Left, w);
            ui_label(items, x, s.y + 271., 10., WORKSPACE_MUTED, format!("{w_px}×{h_px} · same mask on every frame"), Align::Left, w);
            ui_label(items, x, s.y + 288., 10., WORKSPACE_MUTED, "Scrub the transport to check it holds.", Align::Left, w);
            head(items, 338., "MASK FILE");
            for c in self.mask_inspector_controls() {
                let hovered = self.cursor_inside && contains(c.r, self.cursor.0, self.cursor.1);
                c.draw(items, hovered, false);
            }
            head(items, 408., "SHORTCUTS");
            for (i, (k, a)) in [("drag", "paint"), ("B  E", "brush, eraser"), ("+  -", "brush size"), ("⌘Z", "undo"), ("D", "autodetect"), ("Enter", "done, render frame"), ("esc", "cancel")].into_iter().enumerate() {
                let y = s.y + 428. + i as f32 * 17.;
                ui_label(items, x, y, 10., WORKSPACE_TEXT, k, Align::Left, 60.);
                ui_label(items, x + 64., y, 10., WORKSPACE_MUTED, a, Align::Left, (w - 64.).max(1.));
            }
            items.push(Item::Clip(None));
        }
        // The chain and the renders stay visible, set back while editing.
        items.push(Item::Rect(RectItem::new(self.processors.rail_rect(self.page_viewport()), [0., 0., 0., 0.78])));
    }
    /// One undo step that rewrites every mask pixel (invert, clear).
    fn edit_mask(&mut self, status: &str, f: impl Fn(u8) -> u8) {
        self.set_mask_pixels(status, |previous| std::sync::Arc::new(previous.iter().map(|&p| f(p)).collect()));
    }
    /// Replace the active mask's pixels as one undo step; nothing happens
    /// (and no status) when the result equals what is there.
    fn set_mask_pixels(&mut self, status: &str, f: impl FnOnce(&[u8]) -> std::sync::Arc<Vec<u8>>) {
        self.commit_stroke();
        self.watermark_task = None;
        let Some(mask) = self.masks.get_mut(self.active).and_then(|m| m.as_mut()) else { return; };
        let previous = mask.pixels.clone();
        let next = f(&previous);
        if previous.len() != next.len() || *previous == *next { return; }
        mask.pixels = next;
        mask.revision += 1;
        self.record_mask(previous);
        self.refresh_detection_review();
        self.mask_status = status.into();
    }

    fn embedded_editor_controls(&self) -> Vec<Control> {
        if self.inplace_mask() {
            // Leading tools while they fit, the two decisions always: a
            // narrow bar drops a tool before it drops Cancel or Done.
            let bar = self.processors.tool_bar(self.page_viewport());
            if let Some(to) = &self.leave_prompt {
                // One question in the tools' place; nothing else is offered.
                let apply = bar.trailing(if matches!(to, Leave::Close) { 76. } else { 124. });
                let keep = RectPx { x: apply.x - ButtonBar::GAP - 104., w: 104., ..apply };
                let discard = RectPx { x: keep.x - ButtonBar::GAP - 76., w: 76., ..apply };
                return vec![
                    Control::new(discard, "Discard", false, Action::LeaveDiscard),
                    Control::new(keep, "Keep editing", false, Action::LeaveKeep),
                    Control::new(apply, if matches!(to, Leave::Close) { "Apply" } else { "Apply & switch" }, false, Action::LeaveApply),
                ];
            }
            if self.detection_panel { return self.autodetect_controls(); }
            let c = bar.content();
            let done = bar.trailing(84.);
            let cancel = RectPx { x: done.x - ButtonBar::GAP - 72., w: 72., ..done };
            let mut out = Vec::new();
            let mut x = c.x;
            for (label, w, action, selected, gap) in [
                ("Paint", 60., Action::Erase(false), !self.mask_erase, ButtonBar::GAP),
                ("Erase", 60., Action::Erase(true), self.mask_erase, ButtonBar::GROUP_GAP),
                ("Undo", 52., Action::UndoMask, false, ButtonBar::GAP),
                ("Redo", 52., Action::RedoMask, false, ButtonBar::GROUP_GAP),
                ("Autodetect", 96., Action::Autodetect, self.detection_panel, 0.),
            ] {
                if x + w > cancel.x - ButtonBar::GROUP_GAP { break; }
                out.push(Control::new(RectPx { x, w, ..c }, label, selected, action));
                x += w + gap;
            }
            out.push(Control::new(cancel, "Cancel", false, Action::CancelEdit));
            out.push(Control::new(done, "Done", false, Action::ApplyEdit));
            out.extend(self.mask_inspector_controls());
            return out;
        }
        let v = self.canvas();
        let mut buttons = if self.crop.is_some() { vec![("Save still",Action::Save)] } else {
            vec![("Autodetect",Action::Autodetect),("−",Action::Brush(false)),("+",Action::Brush(true)),("Save mask",Action::Save)]
        };
        if self.crop.is_none() { buttons.extend([("Undo",Action::UndoMask),("Redo",Action::RedoMask)]); }
        buttons.extend([("Reset",Action::ResetEdit),("Cancel",Action::CancelEdit),("Apply",Action::ApplyEdit)]);
        let bar=ButtonBar::at(v.x,HEADER_H,v.w);
        let rects=bar.row(buttons.len(),116.);
        buttons.into_iter().zip(rects).map(|((label,action),r)| Control::new(r,label,matches!(action,Action::Autodetect)&&self.detection_panel,action)).collect()

    }

    fn view_buttons(&self, canvas: Canvas) -> impl Iterator<Item = Control> {
        canvas.view_buttons(self.mode).into_iter().map(|b| Control::new(b.r, &b.label, b.selected, Action::View(b.action)))
    }

    fn header_controls(&self) -> Vec<Control> {
        let mut controls = self.mode_selector().controls();
        controls.push(Control::new(self.sidebar_toggle(), "", self.sidebar_visible, Action::ToggleSources));
        controls.push(Control::new(self.theme_toggle(), "Switch workspace theme", false, Action::ToggleTheme));
        if self.has_inspector_toggle() {
            controls.push(Control::new(self.inspector_toggle(), "", self.show_inspector, Action::ToggleInspector));
        }
        controls
    }

    fn controls(&self) -> Vec<Control> {
        let l = self.workspace();
        // Use the canvas attachment for both painting and input.
        let bar = l.surface.button_bar.unwrap_or(ButtonBar::at(l.canvas.x, HEADER_H, l.canvas.w));
        let mut out = self.header_controls();
        out.push(Control::new(self.footer_fullscreen(), "Fullscreen", false, Action::Fullscreen));
        if self.processors.open || self.export_page.open { return out; }
        if self.cut_mode || !self.mask_mode {
            let content = bar.content();
            let compact = content.w < 450.;
            let export = bar.trailing_shortcut(if compact { 58. } else { 94. });
            let width = if self.cut_mode { 88. } else if compact { 72. } else { 114. };
            let render = bar.shortcut(export.x - ButtonBar::GAP - width, width);
            out.push(Control::new(render, if self.cut_mode { "Save Cut" } else { "Save Copy" }, false, Action::CopySource));
            out.push(Control::new(export, "Export", false, Action::Export));
        }
        if l.grip.h > 0.0 {
            out.push(Control::new(
                l.grip,
                "",
                self.show_detail,
                Action::ToggleDetail,
            ));
        }
        if self.cut_mode {
            let (crop, pipeline) = if bar.content().w >= 412. { (92., 120.) } else { (42., 58.) };
            let x = bar.content().x;
            out.push(Control::new(bar.shortcut(x, crop), "Crop", false, Action::LaunchEditor(true)));
            out.push(Control::new(bar.shortcut(x + crop + ButtonBar::GAP, pipeline), "Pipeline", false, Action::OpenPipeline));
            self.cut_controls(&mut out);
            return out;
        }
        if !self.mask_mode {
            let content = bar.content();
            let params = matches!(self.mode, Mode::Delta | Mode::Checker | Mode::Blend);
            let compact = content.w < 528. + if params { 56. } else { 0. };
            let mut x = content.x;
            for (label, width, compact_width, action) in [
                ("Mask", 92., 42., Action::LaunchEditor(false)),
                ("Crop", 92., 42., Action::LaunchEditor(true)),
                ("Save", 104., 88., Action::SaveChanges),
                ("Pipeline", 120., 58., Action::OpenPipeline),
            ] {
                let w = if compact { compact_width } else { width };
                if matches!(action, Action::SaveChanges) && self.videos.get(self.active).is_none_or(|v| v.input_crop.is_none()) { continue; }
                out.push(Control::new(bar.shortcut(x, w), label, false, action));
                x += w + ButtonBar::GAP;
            }
            if params {
                for (label, up) in [("−", false), ("+", true)] {
                    out.push(Control::new(bar.control(x, 24.), label, false, Action::Param(up)));
                    x += 24. + ButtonBar::GAP;
                }
            }
            out.extend(self.view_buttons(l.surface));
            return out;
        }
        let apply=bar.trailing(76.);
        let cancel=bar.control(apply.x-ButtonBar::GROUP_GAP-76.,76.);
        let reset=bar.control(cancel.x-ButtonBar::GROUP_GAP-68.,68.);
        let content_end=if self.editor.is_some() {reset.x-ButtonBar::GROUP_GAP}else{bar.content().x+bar.content().w};
        let mut x = bar.content().x;
        if self.crop.is_some() {
            x += 142.0;
            for (label, w, action) in [
                ("Save still + mask", 138.0, Action::Save),
                ("Export ProRes", 122.0, Action::Export),
            ] {
                if x+w>content_end {break}
                out.push(Control::new(
                    bar.control(x,w),
                    label,
                    false,
                    action,
                ));
                x += w + ButtonBar::GROUP_GAP;
            }
        } else {
            if self.vp.0-l.rail>740. {x += 118.0;}
            let detecting=self.watermark_task.is_some();
            for (label, w, action) in [
                (if detecting {"Autodetect…"}else{"Autodetect"}, 110.0, Action::Autodetect),
                ("Undo", 48.0, Action::UndoMask),
                ("Redo", 48.0, Action::RedoMask),
                ("−", 28.0, Action::Brush(false)),
                ("+", 28.0, Action::Brush(true)),
                ("Save mask", 100.0, Action::Save),
            ] {
                if x+w>content_end {break}
                out.push(Control::new(
                    bar.control(x,w),
                    label,
                    matches!(action,Action::Autodetect) && self.detection_panel,
                    action,
                ));
                x += w + ButtonBar::GROUP_GAP;
            }
        }
        if self.editor.is_some() {
            out.push(Control::new(reset,"Reset",false,Action::ResetEdit));
            out.push(Control::new(cancel,"Cancel",false,Action::CancelEdit));
            out.push(Control::new(apply,"Apply",false,Action::ApplyEdit));
        }
        out
    }

    fn activate(&mut self, action: Action) {
        // Disabled Save Changes controls must be inert as well as dimmed.
        // The timeline footer is built as an Action::Cut and does not pass
        // through the generic disabled-action path used by some inspectors.
        if matches!(action, Action::SaveChanges | Action::Cut(CutAction::SaveProject))
            && self.control_dead(&action)
        {
            return;
        }
        self.mouse_up();
        if let Action::Tool(t) = action && self.editor.is_some() && self.guard_leave(Leave::Tool(t)) { return; }
        if matches!(action, Action::Tool(mode) if mode != self.workspace_mode()) {
            self.zoom = 1.0;
            self.center = (0.5, 0.5);
        }
        match action {
            Action::LaunchEditor(crop)=>{self.begin_editor(crop,None);return}
            Action::ResetEdit=>{self.watermark_task=None;self.clear_mask_history();if self.crop.is_some(){self.crop=Some(self.full_crop())}else{let v=&self.videos[self.active];self.masks[self.active]=Some(Mask::new(v.info.width,v.info.height));}return}
            Action::ApplyEdit=>{
                // Done on a processor's mask shows what the mask does.
                let render=self.inplace_mask()&&self.editor.as_ref().is_some_and(|e|matches!(e.owner,crate::spatial::Owner::Plugin{..}));
                self.finish_editor(true);
                if render {self.processors.render_frame();}
                return}
            Action::DetectRun=>{self.detect_watermark();return}
            Action::DetectDiscard=>{self.detection_result=None;self.mask_status.clear();return}
            Action::DetectOffset(delta) => {
                if let Some(Detection::Proposal(review)) = &mut self.detection_result {
                    let offset = (review.offset + delta).clamp(DETECT_OFFSET_MIN, DETECT_OFFSET_MAX);
                    if review.offset != offset {
                        review.offset = offset;
                        review.refresh(self.masks[self.active].as_ref().unwrap());
                    }
                }
                return;
            }
            Action::DetectAccept => {
                if self.control_dead(&action) { return; }
                if let Some(Detection::Proposal(review)) = self.detection_result.take() {
                    let pixels = review.preview.pixels.iter().map(|&p| u8::from(p == DETECT_PREVIEW_PIXEL));
                    self.merge_detection(pixels, review.added, review.samples);
                    self.detection_panel = false;
                    self.detection_area_visible = false;
                    self.crop_drag = None;
                }
                return;
            }
            Action::DetectWhere(area)=>{
                self.watermark_task=None;self.mask_status.clear();
                if !area {self.detection_area=None;self.detection_area_visible=false;self.crop_drag=None;}
                else if !self.detection_area_visible {self.toggle_detection_area();}
                return}
            Action::DetectRange(which)=>{
                let (t,d)=(self.t,self.videos[self.active].info.duration);
                self.watermark_task=None;self.mask_status.clear();
                self.detection_range=Some(if which==0 {crate::watermark::Range::near(t,d)} else {crate::watermark::Range{start:0.,end:d}});
                return}
            Action::DetectRetry(what)=>{
                match what {
                    0=>self.detection_samples=(self.detection_samples+1).min(7),
                    1=>self.detection_range=Some(crate::watermark::Range{start:0.,end:self.videos[self.active].info.duration}),
                    _=>{self.detection_area=None;self.detection_area_visible=false;}
                }
                self.detect_watermark();
                return}
            Action::LeaveDiscard=>{self.answer_leave(Some(false));return}
            Action::LeaveKeep=>{self.answer_leave(None);return}
            Action::LeaveApply=>{self.answer_leave(Some(true));return}
            Action::Erase(on)=>{self.mask_erase=on;return}
            Action::MaskView(v)=>{self.mask_view=v;return}
            Action::BrushPreset(px)=>{self.brush_diameter=px as f32;return}
            Action::InvertMask=>{self.edit_mask("Mask inverted",|p|255-p);return}
            Action::ClearMask=>{self.edit_mask("Mask cleared",|_|0);return}
            Action::CancelEdit=>{self.finish_editor(false);return}
            Action::Tool(page @ (WorkspacePage::Mask | WorkspacePage::Crop)) => {
                if self.workspace_mode() != page { self.begin_editor(page == WorkspacePage::Crop, None); }
                return;
            }
            _=>{}
        }
        if self.editor.is_some() && matches!(action,Action::Tool(_)) {self.finish_editor(false);}
        if matches!(action, Action::Tool(t) if t != WorkspacePage::Export) { self.export_page.open=false; }
        if matches!(action, Action::Tool(t) if t != WorkspacePage::Process) {
            self.processors.close();
        }
        match action {
            Action::Tool(WorkspacePage::Sources) => {
                self.set_cut_mode(false);
                if self.mask_mode {
                    self.mask_mode = false;
                    self.leave_mask_mode();
                }
            }
            Action::Tool(WorkspacePage::Export) => {
                self.export_page.crop = None;
                self.set_cut_mode(false);
                if self.mask_mode { self.mask_mode=false;self.leave_mask_mode(); }
                self.playing=false;self.show_ui=true;
                self.export_page.reset_source(&self.videos[self.active].info);
                self.export_page.enter();
            }
            Action::Tool(WorkspacePage::Timeline) => self.set_cut_mode(true),
            Action::Tool(WorkspacePage::Process) => {
                self.set_cut_mode(false);
                if self.mask_mode {
                    self.mask_mode = false;
                    self.leave_mask_mode();
                }
                self.processors.enter();
                self.playing = false;
                self.show_ui = true;
            }
            Action::Cut(action) => self.cut_action(action),
            Action::Tool(WorkspacePage::Mask | WorkspacePage::Crop) |
            Action::LaunchEditor(_) | Action::ResetEdit | Action::ApplyEdit | Action::CancelEdit
            | Action::LeaveDiscard | Action::LeaveKeep | Action::LeaveApply
            | Action::DetectRun | Action::DetectDiscard | Action::DetectAccept | Action::DetectOffset(_) | Action::DetectWhere(_) | Action::DetectRange(_) | Action::DetectRetry(_)
            | Action::Erase(_) | Action::MaskView(_) | Action::BrushPreset(_) | Action::InvertMask | Action::ClearMask => unreachable!(),
            Action::Fullscreen => self.toggle_video_fullscreen(),
            Action::CopySource => self.copy_source(),
            Action::SaveChanges => self.save_metadata_changes(),
            Action::ToggleSources => {
                self.sidebar_visible = !self.sidebar_visible;
            }
            Action::ToggleTheme => {
                use crate::config::HeaderTheme;
                self.header_theme = match self.header_theme {
                    HeaderTheme::Dark => HeaderTheme::Light,
                    HeaderTheme::Light => HeaderTheme::Dark,
                };
            }
            Action::ToggleInspector => self.show_inspector = !self.show_inspector,
            Action::ToggleDetail => self.show_detail = !self.show_detail,
            Action::View(_) if self.videos.len() < 2 => {},
            Action::View(mode) => {
                if self.videos.iter().any(|v|v.input_crop.is_some()) && !matches!(mode,Mode::Overlay|Mode::SideBySide) {self.notify("Use Single or Side by side for cropped sources".into());}
                else {self.mode=mode;}
            },
            Action::Autodetect => self.toggle_detection_panel(),
            Action::DetectionArea => self.toggle_detection_area(),
            Action::UndoMask => self.step_mask_history(false),
            Action::RedoMask => self.step_mask_history(true),
            Action::Brush(up) => self.resize_brush(if up { 1.25 } else { 0.8 }),
            Action::Save => self.save_mask(),
            Action::Export => self.export(),
            Action::OpenPipeline if self.cut_mode => self.open_segment_pipeline(),
            Action::OpenPipeline => self.select_workspace_mode(WorkspacePage::Process),
            Action::Param(up) => self.adjust_param(up),
        }
    }

    /// Persistent transport; these rectangles also own mouse hit testing.
    fn btn_prev(&self) -> RectPx {
        let r = self.workspace().transport;
        RectPx {
            x: r.x + 18.0,
            y: r.y + 14.0,
            w: 26.0,
            h: 32.0,
        }
    }
    fn btn_play(&self) -> RectPx {
        let r = self.btn_prev();
        RectPx {
            x: r.x + 34.0,
            w: 32.0,
            ..r
        }
    }
    fn btn_next(&self) -> RectPx {
        let r = self.btn_play();
        RectPx {
            x: r.x + 40.0,
            w: 26.0,
            ..r
        }
    }
    fn seek_rect(&self, _vp: (f32, f32)) -> RectPx {
        let r = self.workspace().transport;
        let x = self.btn_next().x + 40.0;
        let reserve = if r.w >= 720.0 { 300.0 } else { 186.0 };
        RectPx {
            x,
            y: r.y + 28.0,
            w: (r.w - (x - r.x) - reserve).max(32.0),
            h: 4.0,
        }
    }

    /// Shared by the painted header and the native View menu.
    pub fn workspace_mode(&self) -> WorkspacePage {
        if self.export_page.open { WorkspacePage::Export }
        else if self.processors.open { WorkspacePage::Process }
        else if self.cut_mode { WorkspacePage::Timeline }
        else if !self.mask_mode { WorkspacePage::Sources }
        else if self.crop.is_none() { WorkspacePage::Mask }
        else { WorkspacePage::Crop }
    }

    /// `--no-sources`: the rail hidden, as the header toggle leaves it.
    pub fn set_sources_visible(&mut self, shown: bool) {
        self.sidebar_visible = shown;
        self.rail_slide = if shown { 1.0 } else { 0.0 };
    }

    /// `--sources-width`: the rail's panel as a drag of its edge leaves it
    /// (`Workspace::new` clamps it).
    pub fn set_sources_width(&mut self, w: f32) {
        self.source_width = Some(w);
    }

    /// `--no-inspector`: the timeline's inspector hidden, as its toggle leaves it.
    pub fn set_inspector_visible(&mut self, shown: bool) {
        self.show_inspector = shown;
        self.side_slide = if shown { 1.0 } else { 0.0 };
    }

    /// `--no-detail`: the rail's focused inspector folded, as its grip leaves it.
    pub fn set_detail_visible(&mut self, shown: bool) {
        self.show_detail = shown;
        self.detail_slide = if shown { 1.0 } else { 0.0 };
    }

    fn rail_sliding(&self) -> bool {
        self.processors.fullscreen_inspector.is_some_and(|slide| slide != if self.fullscreen_inspector_open { 1. } else { 0. })
            || self.fullscreen_rail_slide != if self.fullscreen_rail_open { 1. } else { 0. }
            || self.rail_slide != if self.sidebar_visible { 1.0 } else { 0.0 }
            || self.side_slide != if self.show_inspector { 1.0 } else { 0.0 }
            || self.detail_slide != if self.show_detail { 1.0 } else { 0.0 }
    }

    pub fn select_workspace_mode(&mut self, mode: WorkspacePage) {
        if self.ready() && mode != self.workspace_mode() {
            self.activate(Action::Tool(mode));
        }
    }

    /// One tab left or right along the header (⌃⇧[ / ⌃⇧]), in the order
    /// the header draws them; the ends don't wrap.
    pub fn cycle_workspace_mode(&mut self, dir: i32) {
        let order: Vec<_> = self.workspace_mode().visible_tabs().collect();
        let Some(at) = order.iter().position(|m| *m == self.workspace_mode()) else { return };
        let next = (at as i32 + dir).clamp(0, order.len() as i32 - 1) as usize;
        self.select_workspace_mode(order[next]);
    }

    /// The native traffic-light slot and its four-point gap disappear in fullscreen.
    fn header_left(&self) -> f32 {
        if self.fullscreen { 8.0 } else { 74.0 }
    }

    fn sidebar_toggle(&self) -> RectPx {
        RectPx { x: self.header_left(), y: 5.5, w: 28., h: 28. }
    }

    /// The pages with a right column to fold: the Timeline's inspector and
    /// the Process page's processor settings. One choice, kept across tabs.
    fn has_inspector_toggle(&self) -> bool {
        (self.cut_mode || self.processors.open) && self.vp.0 >= CUT_COLUMNS_MIN_W
    }
    fn inspector_toggle(&self) -> RectPx {
        RectPx {
            x: self.vp.0 - 34.,
            y: 7.,
            w: 26.,
            h: 25.,
        }
    }

    fn theme_toggle(&self) -> RectPx {
        let inspector = self.inspector_toggle();
        RectPx { x: inspector.x - TAB_GAP - 26., ..inspector }
    }

    /// The four Signal keys and any temporary editor share the available width.
    fn mode_selector(&self) -> ModeSelector {
        let active = self.workspace_mode();
        let count = active.visible_tabs().count() as f32;
        let toggle = self.sidebar_toggle();
        let left = toggle.x + toggle.w + 10.;
        // The theme and inspector keys follow the right flexible space.
        let center = self.vp.0 / 2. - (self.inspector_toggle().w + self.theme_toggle().w + 2. * TAB_GAP) / 2.;
        let available = (2. * (center - left)).max(0.);
        let width = (count * TAB_W + (count - 1.) * TAB_GAP).min(available);
        ModeSelector {
            rect: RectPx {
                x: center - width / 2.,
                y: (HEADER_H - 1. - TAB_H) / 2.,
                w: width,
                h: TAB_H,
            },
            active,
        }
    }

    /// The encode requirement of the focused video's current edits: the
    /// rail's clip card and the timeline inspector show it.
    fn encode_status(&self) -> (&'static str, u32) {
        // Pixel processing takes precedence over temporal edits, even while
        // viewing another page. Bypassed processors do not affect the result.
        if self.crop.is_some() || self.processors.modifies_video()
            || self.export_page.crop.is_some() || self.export_page.prores
            || (self.export_page.open && !self.export_page.lossless)
            // A saved crop the container can carry as metadata encodes nothing:
            // the same exemption `source_copy_blocker` makes.
            || (self.ready() && !self.crop_schedule().is_empty() && self.metadata_edit_for_active().is_none()) {
            return ("FULL RE-ENCODE", 0xf08566);
        }
        if let Some(cut) = self.cut.as_ref().filter(|_| self.active == self.cut_video) {
            if cut.has_segment_pipelines() { return ("FULL RE-ENCODE", 0xf08566); }
            if cut.scanning() { return ("CHECKING GOPs…", CUT_INK); }
            if !cut.copy_ready() { return ("PARTIAL RE-ENCODE", 0xb68aff); }
        }
        ("STREAM COPY", CUT_LAMP)
    }

    fn draw_processor_editor_video(&self, items: &mut Vec<Item>) {
        let canvas = self.canvas();
        let picture = self.content_rect(self.active);
        CanvasVideo::source(self.active, picture).draw(items, true);
        self.build_mask_layer(items);
        if self.crop.is_none()
            && let Some(region) = self.editor_processing_region() {
                let v = &self.videos[self.active];
                crate::processor_gui::draw_region_preview(items,picture,[v.info.width as usize,v.info.height as usize],region);
            }
        if self.inplace_mask() {
            // A ring and a line name what is being edited, where the
            // picture is: nothing else about the page has changed.
            items.push(Item::Rect(RectItem { radius: Canvas::RADIUS, border_w: 2., border_color: ACCENT, ..RectItem::new(canvas, [0.; 4]) }));
            items.push(Item::Rect(RectItem { radius: 3., ..RectItem::new(RectPx { x: canvas.x + 14., y: canvas.y + 15., w: 6., h: 6. }, ACCENT) }));
            ui_label(items, canvas.x + 28., canvas.y + 18., 10., hex_color(0x9fd0ff),
                format!("EDITING MASK · {}", self.mask_owner_name().to_uppercase()), Align::Left, canvas.w - 40.);
        } else {
            let mode_label = if self.crop.is_some() { "Processing region mode" } else { "Mask mode" };
            let label_y = (picture.y - 18.).max(canvas.y + 18.).min(canvas.y + canvas.h - 18.);
            ui_label(items,canvas.x+canvas.w/2.,label_y,13.,WORKSPACE_TEXT,mode_label,Align::Center,canvas.w-24.);
        }
        if !self.mask_status.is_empty() {
            ui_label(items,canvas.x+canvas.w/2.,canvas.y+canvas.h-if self.detection_range.is_some()||self.crop.is_some(){42.}else{16.},10.,WORKSPACE_TEXT,&self.mask_status,Align::Center,canvas.w-24.);
        }
    }

    fn draw_source_workspace(&self, items: &mut Vec<Item>, vp: (f32, f32)) -> std::ops::Range<usize> {
        let board = self.workspace().surface;
        board.draw(items, self.show_ui, |items| self.draw_workspace_video(items, board));
        if self.show_ui {
            if self.cut_mode { return self.build_cut_hud(items, vp); }
            else { self.build_hud(items, vp); }
        }
        0..0
    }

    /// The compare views' B slot: the pinned clip (⇧1–9) when it is still
    /// open and isn't A, else the clip after A.
    fn b_index(&self) -> usize {
        let n = self.videos.len().max(1);
        self.pair_b.and_then(|id| self.videos.iter().position(|v| v.spatial_id == id))
            .filter(|&b| b != self.active).unwrap_or((self.active + 1) % n)
    }

    /// ⇧ + digit: pin clip `idx` as B; pinning A (or B again) lets B follow A.
    fn set_b(&mut self, idx: usize) {
        let Some(v) = self.videos.get(idx) else { return };
        let id = v.spatial_id;
        if idx == self.active || self.pair_b == Some(id) {
            self.pair_b = None;
            self.notify(format!("B follows A (clip {})", (self.active + 1) % self.videos.len() + 1));
        } else {
            self.pair_b = Some(id);
            self.notify(format!("B is clip {}", idx + 1));
        }
    }

    fn draw_workspace_video(&self, items: &mut Vec<Item>, board: Canvas) {
        let n = self.videos.len();
        let a = self.active;
        let b = self.b_index();
        let mode = if self.single() || n == 1 { Mode::Overlay } else { self.shown_mode() };
        match mode {
            Mode::Overlay => CanvasVideo { uv: self.image_uv(a), ..CanvasVideo::source(a, self.content_rect(a)) }
                .draw(items, self.show_ui),
            Mode::SideBySide => {
                for i in 0..n {
                    let cell = self.video_cell(i);
                    items.push(Item::Clip(Some(cell)));
                    CanvasVideo { uv: self.image_uv(i), ..CanvasVideo::source(i, self.content_rect(i)) }
                        .draw(items, self.show_ui);
                }
                // The focused clip wears the rail's ring, on the part of
                // its picture the cell shows. Shell hidden = picture only.
                if self.show_ui && n > 1 && self.active < n {
                    let seen = intersect(self.content_rect(self.active), self.video_cell(self.active));
                    items.push(Item::Clip(Some(seen)));
                    items.push(Item::Rect(RectItem {
                        border_w: FOCUS_RING_W, border_color: hex_color(SOURCE_RING),
                        ..RectItem::new(seen, [0.0; 4])
                    }));
                }
            }
            Mode::Delta | Mode::Split | Mode::Checker | Mode::Blend => {
                let r = self.content_rect(a);
                CanvasVideo::comparison(a, b, r, mode, self.cursor.0, &self.compare).draw(items, self.show_ui);
                if mode == Mode::Delta && self.compare.delta_style != crate::config::DeltaStyle::Abs {
                    self.draw_delta_legend(items, intersect(r, board.r));
                }
                if self.show_ui {
                    // Which two clips are compared: the rail's numbers, A then B.
                    let pinned = if self.pair_b.is_some_and(|id| self.videos[b].spatial_id == id) { "" } else { " (next)" };
                    board.ribbon(items, r, 0, format!("A {} · {}    B {}{} · {}", a + 1, name_of(&self.videos[a].info.path),
                        b + 1, pinned, name_of(&self.videos[b].info.path)), hex_color(0x1c1c1e), WORKSPACE_TEXT);
                }
            }
        }

        board.clip(items);
        if !self.show_ui {
            let mut source_tags = |slot: usize, cell, picture, row| {
                let info = &self.videos[slot].info;
                let bounds = crate::processor_gui::fullscreen_badge_bounds(cell, picture, row);
                items.push(crate::processor_gui::format_badges(bounds, "SOURCE".into(), self.source_copy_blocker(slot),
                    [info.width, info.height], info.fps, Some((&info.path, &info.codec))));
            };
            if mode == Mode::SideBySide {
                for slot in 0..n { source_tags(slot, self.video_cell(slot), self.content_rect(slot), 0); }
            } else {
                let picture = self.content_rect(a);
                source_tags(a, board.r, picture, 0);
                if mode != Mode::Overlay { source_tags(b, board.r, picture, 1); }
            }
        }
        if self.mask_mode {
            self.build_mask_layer(items);
        }
        if self.cut_mode && self.show_ui {
            self.build_cut_chips(items, board);
        } else if self.show_ui && !self.mask_mode {
            board.draw_selector(items, self.mode, self.videos.len() > 1, self.cursor_inside.then_some(self.cursor));
        }
    }

    /// The delta view's scale, in the picture's bottom-right corner: what a
    /// colour means, and the difference at which it saturates.
    fn draw_delta_legend(&self, items: &mut Vec<Item>, picture: RectPx) {
        use crate::config::DeltaStyle;
        const W: f32 = 180.;
        if picture.w < W + 48. || picture.h < 80. { return; }
        let x = picture.x + picture.w - W - 16.;
        let y = picture.y + picture.h - 44.;
        items.push(Item::Rect(RectItem { radius: 6., ..RectItem::new(RectPx { x: x - 10., y: y - 8., w: W + 20., h: 36. }, hex_color(0x111111)) }));
        const STEPS: usize = 36;
        let signed = self.compare.delta_style == DeltaStyle::Signed;
        for i in 0..STEPS {
            let t = (i as f32 + 0.5) / STEPS as f32;
            let c = if signed { signed_map(t * 2. - 1.) } else { turbo(t) };
            items.push(Item::Rect(RectItem::new(RectPx { x: x + i as f32 * W / STEPS as f32, y, w: W / STEPS as f32 + 0.5, h: 8. },
                [c[0], c[1], c[2], 1.])));
        }
        // The full-scale difference at this gain, in percent of linear range.
        let span = format!("{:.1}%", 100. / self.compare.delta_gain);
        let (left, right) = if signed { (format!("B +{span}"), format!("A +{span}")) } else { ("0".into(), format!("≥ {span}")) };
        ui_label(items, x, y + 19., 9.5, WORKSPACE_DIM, left, Align::Left, W / 2.);
        ui_label(items, x + W, y + 19., 9.5, WORKSPACE_DIM, right, Align::Right, W / 2.);
        if signed { ui_label(items, x + W / 2., y + 19., 9.5, WORKSPACE_DIM, "=", Align::Center, 20.); }
    }

    /// The hovered header tab names the key that opens its page.
    fn draw_tab_tooltip(&self, items: &mut Vec<Item>) {
        if !self.cursor_inside || self.dropdown_open() { return; }
        let Some((r, page)) = self.mode_selector().controls().into_iter().find_map(|c| match c.action {
            Action::Tool(page) if contains(c.r, self.cursor.0, self.cursor.1) => Some((c.r, page)),
            _ => None,
        }) else { return };
        let Some(key) = crate::shortcuts::tab_key(page) else { return };
        items.push(Item::Text(TextItem { tooltip: true, align: Align::Center, valign: VAlign::Middle,
            bg: Some(TextBg { radius: 5., pad_x: 8., pad_y: 5., ..TextBg::new(hex_color(0x26282b)) }),
            ..TextItem::new(r.x + r.w / 2., r.y + r.h + 16., 10.5, hex_color(CUT_INK),
                format!("{} · {key}   ? all shortcuts", page.label())) }));
    }

    /// `?`: the shared keys beside the page's own, on a panel over the
    /// whole window. Rows come from `crate::shortcuts`.
    fn draw_shortcut_sheet(&self, items: &mut Vec<Item>, vp: (f32, f32)) {
        use crate::shortcuts;
        let page = self.workspace_mode();
        let columns = [("EVERY PAGE", shortcuts::GLOBAL), (page.label(), shortcuts::page(page))];
        const ROW: f32 = 21.;
        const KEYS_W: f32 = 92.;
        let col_w = ((vp.0 - 120.) / 2.).clamp(160., 340.);
        let rows = columns.iter().map(|(_, r)| r.len()).max().unwrap_or(0) as f32;
        let (w, h) = (2. * col_w + 72., (84. + rows * ROW).min(vp.1 - 32.));
        let (x0, y0) = (((vp.0 - w) / 2.).max(16.), ((vp.1 - h) / 2.).max(16.));
        items.push(Item::Clip(None));
        items.push(Item::Rect(RectItem::new(RectPx { x: 0., y: 0., w: vp.0, h: vp.1 }, [0., 0., 0., 0.72])));
        let panel = RectPx { x: x0, y: y0, w, h };
        items.push(Item::Rect(RectItem { radius: 12., border_w: 1., border_color: hex_color(0x3a3a3a),
            ..RectItem::new(panel, hex_color(0x161616)) }));
        ui_label(items, x0 + 24., y0 + 26., 13., WORKSPACE_TEXT, "Keyboard shortcuts", Align::Left, w / 2.);
        ui_label(items, x0 + w - 24., y0 + 26., 10., WORKSPACE_MUTED, "any key or click closes", Align::Right, w / 2. - 24.);
        items.push(Item::Clip(Some(panel)));
        for (i, (title, rows)) in columns.into_iter().enumerate() {
            let x = x0 + 24. + i as f32 * (col_w + 24.);
            ui_label(items, x, y0 + 56., 10., WORKSPACE_MUTED, title.to_uppercase(), Align::Left, col_w);
            for (j, (keys, what)) in rows.iter().enumerate() {
                let y = y0 + 78. + j as f32 * ROW;
                ui_label(items, x, y, 11., WORKSPACE_TEXT, *keys, Align::Left, KEYS_W - 8.);
                ui_label(items, x + KEYS_W, y, 11., WORKSPACE_DIM, *what, Align::Left, col_w - KEYS_W);
            }
        }
        items.push(Item::Clip(None));
    }

    fn build_hud(&self, items: &mut Vec<Item>, vp: (f32, f32)) {
        let l = self.workspace();
        let panel = WORKSPACE_PANEL;
        // Opaque shell surfaces keep zoomed footage out of the interface.
        for r in [RectPx { x: 0.0, y: HEADER_H, w: l.rail, h: vp.1 - HEADER_H - STATUS_H },
            l.transport] {
            items.push(Item::Rect(RectItem::new(r, panel)));
        }
        let sources = self.workspace_mode() == WorkspacePage::Sources;
        for control in self.controls() {
            let hovered = contains(control.r, self.cursor.0, self.cursor.1) && self.cursor_inside;
            if matches!(control.action, Action::Tool(_) | Action::ToggleSources | Action::ToggleTheme | Action::ToggleInspector | Action::ToggleDetail)
                || control.r.y >= vp.1 - STATUS_H {
                continue;
            }
            let disabled = self.control_dead(&control.action)
                || matches!(control.action, Action::Save) && self.mask_save.is_some()
                || matches!(control.action, Action::Export) && self.crop_export.is_some();
            if sources {
                let r = control.r;
                if contains(l.canvas, r.x, r.y) { continue; } // Painted with the picture.
                let action = match control.action {
                    Action::LaunchEditor(true) => Some(BarAction::Crop),
                    Action::LaunchEditor(false) => Some(BarAction::Mask),
                    Action::CopySource => Some(BarAction::Render),
                    Action::Export => Some(BarAction::Export),
                    Action::OpenPipeline => Some(BarAction::Pipeline),
                    _ => None,
                };
                if let Some(action) = action {
                    ButtonBar::action(items, r, action, &control.label, hovered, disabled);
                    continue;
                }
                if matches!(control.action, Action::Param(_)) { control.draw(items,hovered,disabled); continue; }
            }
            if (HEADER_H..HEADER_H + ButtonBar::HEIGHT).contains(&control.r.y) {
                control.draw(items, hovered, disabled);
                continue;
            }
            if control.selected || hovered {
                items.push(Item::Rect(RectItem { radius: if control.selected { 7.0 } else { 6.0 },
                    ..RectItem::new(control.r, CONTROL_BG) }));
            }
            let color = if disabled { WORKSPACE_MUTED } else if control.selected || hovered { WORKSPACE_TEXT } else { WORKSPACE_DIM };
            ui_label(items, control.r.x + control.r.w / 2.0, control.r.y + control.r.h / 2.0,
                11.0, color, &control.label, Align::Center, control.r.w - 8.0);
        }
        if sources && let Some(control) = self.controls().into_iter().find(|c| matches!(c.action, Action::SaveChanges)) {
            self.draw_disabled_save_tooltip(items, &control, true);
        }
        if self.mask_mode {
            let context=self.editor.as_ref().map(|e|match &e.owner {crate::spatial::Owner::Source=>"Source",crate::spatial::Owner::Timeline{..}=>"Clip",crate::spatial::Owner::Plugin{..}=>"Input"}).unwrap_or("Source");
            let label = if let Some(c) = self.crop {
                let m = self.masks[self.active].as_ref().unwrap();
                let (_, _, w, h) = c.pixels(m.width, m.height);
                format!("{context} · {w} × {h}")
            } else { format!("{context} · {:.0} px", self.brush_diameter) };
            if self.crop.is_some() || self.vp.0-l.rail>740. {
                ui_label(items, l.rail + 20.0, HEADER_H + ButtonBar::HEIGHT / 2.0, 11.0, WORKSPACE_TEXT, label, Align::Left, 126.0);
            }
        } else if vp.0 - l.rail > 760.0 {
            let parameter = match self.mode {
                Mode::Delta => format!("{} · gain {:.1}×", self.compare.delta_style.label(), self.compare.delta_gain),
                Mode::Blend => format!("{:.0}%", self.compare.blend * 100.0),
                Mode::Checker => format!("{:.0} px", self.compare.checker_size),
                _ => String::new(),
            };
            if !parameter.is_empty() {
                let bar = l.surface.button_bar.unwrap();
                ui_label(items, bar.content().x + 376., bar.r.y + bar.r.h / 2., 11., WORKSPACE_DIM, parameter, Align::Left, 90.);
            }
        }

        self.build_sources(items);
        self.build_inspector(items);
        self.build_transport(items);
    }

    /// Focused inspector (278:609): on its own #0f0f0f ground under the
    /// rule, the clip's keycap and name as a title row, the five property
    /// rows between two dashed hairlines, and the directory in accent blue.
    fn build_inspector(&self, items: &mut Vec<Item>) {
        let l = self.workspace();
        let sources = !self.mask_mode;
        if l.inspector.h > 0.0 {
            let v = &self.videos[self.active];
            let (y, x0, x1) = (l.inspector.y, l.inspector.x + 16.0, l.inspector.x + l.panel - 16.0);
            // The content keeps its full layout, anchored at the top, and
            // the visible rect clips it while the panel folds.
            items.push(Item::Clip(Some(RectPx { x: 0.0, y: l.inspector.y, w: l.rail, h: l.inspector.h })));
            if sources {
                items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle, max_width: Some(x1-x0),
                    ..TextItem::new(x0,y+20.5,13.,hex_color(0xededeb),name_of(&v.info.path)) }));
                items.push(Item::Rect(RectItem::new(RectPx {x:x0,y:y+29.,w:x1-x0,h:1.},hex_color(0x343434))));
            } else {
                items.push(Item::Rect(RectItem::new(RectPx { h: RAIL_INSPECTOR_H, ..l.inspector }, hex_color(INSPECTOR_BG))));
                draw_keycap(items, RectPx { x: x0, y: y + 16.0, w: 24.0, h: 24.0 }, self.active + 1, mix(INSPECTOR_BG, 0xffffff, 0.5));
                items.push(Item::Text(TextItem { header: true, valign: VAlign::Middle, max_width: Some(l.panel - 80.0),
                    ..TextItem::new(x0 + 32.0, y + 28.0, 13.0, hex_color(SOURCE_INK), name_of(&v.info.path)) }));
                // Dashed hairlines: rects, there is no line primitive.
                for ry in [y + 49.0, y + 178.0] {
                    draw_dashed_hairline(items, x0, x1, ry);
                }
            }
            for (i, (key, value)) in [
                ("Format", format!("{} {}", v.info.codec, v.info.pix_fmt)),
                ("Resolution", format!("{}×{}", v.info.width, v.info.height)),
                ("Framerate", format!("{:.3} fps", v.info.fps)),
                ("Bitrate", v.info.bit_rate.map(|b| format!("{:.2} Mb/s", b as f64 / 1e6)).unwrap_or_else(|| "—".into())),
                ("Size", fmt_size(v.info.file_size)),
            ].into_iter().enumerate() {
                let ry = y + if sources { 46. + i as f32 * 21. } else { 68.5 + i as f32 * 23. };
                items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle, max_width: Some(78.0),
                    ..TextItem::new(x0, ry, 11.0, WORKSPACE_DIM, key) }));
                items.push(Item::Text(TextItem { regular: true, align: Align::Right, valign: VAlign::Middle, max_width: Some(l.panel - 110.0),
                    ..TextItem::new(x1, ry, 11.0, WORKSPACE_TEXT, value) }));
            }
            if !sources {
                let dir = v.info.path.parent().unwrap_or_else(|| std::path::Path::new(""));
                let color = hex_color(INSPECTOR_PATH);
                // Folder outline, drawn as geometry so it works with the mono font.
                let folder = RectPx { x: x0, y: y + 189.0, w: 13.0, h: 10.0 };
                items.push(Item::Rect(RectItem { radius: 1.0, border_w: 1.3, border_color: color,
                    ..RectItem::new(folder, [0.0; 4]) }));
                items.push(Item::Rect(RectItem { radius: 0.5, ..RectItem::new(
                    RectPx { x: x0, y: y + 186.5, w: 5.0, h: 2.5 }, color) }));
                items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle, max_width: Some(l.panel - 55.0),
                    ..TextItem::new(x0 + 19.0, y + 195.0, 10.0, color, dir.to_string_lossy()) }));
            }
            items.push(Item::Clip(None));
        }
        if l.grip.h > 0.0 {
            let hover = self.cursor_inside && contains(l.grip, self.cursor.0, self.cursor.1);
            draw_rail_grip(items, l.grip, l.panel, hover);
        }
    }

    fn inspector_path_hit(&self, x: f32, y: f32) -> bool {
        if !self.ready() || !self.show_ui || !self.cursor_inside || !self.mask_mode { return false; }
        let l = self.workspace();
        let row = RectPx { x: l.inspector.x + 16.0, y: l.inspector.y + 183.0,
            w: (l.panel - 32.0).max(0.0), h: 24.0 };
        l.inspector.h > 0.0 && x < l.rail && contains(row, x, y) && y < l.inspector.y + l.inspector.h
            && self.videos[self.active].info.path.parent().is_some()
    }

    fn build_sources(&self, items: &mut Vec<Item>) {
        if self.processors.open || self.export_page.open { return; }
        let l = self.workspace();
        if l.rail <= 0.0 { return; }
        let ink = hex_color(SOURCE_INK);
        let secondary = hex_color(SOURCE_SECONDARY);
        let rail = SourceRailLayout::new(l, &self.videos, self.source_scroll);
        let first = rail.visible.start;
        let heading_y = l.list.y - SOURCE_LIST_TOP_PAD - RAIL_HEAD_H;
        items.push(Item::Clip(Some(RectPx { x: 0., y: HEADER_H, w: l.rail, h: heading_y + RAIL_HEAD_H - HEADER_H })));
        if self.cut_mode && l.panel > 0. {
            let info = &self.videos[self.active].info;
            let name = info.path.file_name().unwrap_or_default().to_string_lossy();
            crate::processor_gui::draw_source_summary(items, RectPx { x: l.list.x, y: HEADER_H, w: l.panel,
                h: crate::processor_gui::SOURCE_SUMMARY_H }, self.active, [info.width, info.height], &name, info.fps, &info.codec, self.source_clip_status(self.active));
        }
        if l.panel >= SOURCE_COMPACT_W {
            sidebar_heading(items, l.list.x + 12., heading_y + RAIL_HEAD_H / 2., l.panel - 24., "Sources", Some(self.videos.len()));
        }
        items.push(Item::Clip(None));
        // The mini strip: one keycap per clip, ringed on the focused one.
        // It fades in as the panel slides out (the cards keep drawing
        // underneath until they are gone), so the two cross over.
        if l.mini || self.rail_slide < 1.0 {
            let alpha = if l.mini { 1.0 } else { 1.0 - self.rail_slide };
            let fade = |c: [f32; 4]| [c[0], c[1], c[2], c[3] * alpha];
            let column = RectPx { w: RAIL_MINI_W, ..l.source_list_clip() };
            items.push(Item::Clip(Some(column)));
            let capacity = (column.h / RAIL_MINI_PITCH).ceil().max(1.0) as usize + 1;
            for i in first..(first + capacity).min(self.videos.len()) {
                let r = rail.mini_row(i);
                let active = i == self.active;
                let hover = l.mini && self.cursor_inside && contains(r, self.cursor.0, self.cursor.1);
                if active || hover {
                    items.push(Item::Rect(RectItem { radius: 16.0, border_w: 2.0,
                        border_color: fade(hex_color(if active { SOURCE_RING } else { SOURCE_EDGE_HOVER })),
                        ..RectItem::new(r, [0.0; 4]) }));
                }
                let cap = inset_rect(r, 4.0);
                items.push(Item::Rect(RectItem { radius: 12.0, ..RectItem::new(cap, fade(mix(INSPECTOR_BG, 0xffffff, 0.5))) }));
                items.push(Item::Text(TextItem { header: true, align: Align::Center, valign: VAlign::Middle, max_width: Some(22.0),
                    ..TextItem::new(cap.x + 12.0, cap.y + 12.0, 15.0, fade(hex_color(0x000000)), (i + 1).to_string()) }));
            }
            items.push(Item::Clip(None));
        }
        if l.panel <= 0.0 { return; }
        // The list never shrinks below one card, so on a rail too short
        // for even that it reaches past what is under it (cut mode's
        // transport, Input's status line): clip to the rail's real end
        // and drop the footer line when there is no room for it.
        let end = if self.cut_mode { l.transport.y }
            else { self.vp.1 - STATUS_H };
        let visible = l.source_list_clip();
        items.push(Item::Clip(Some(visible)));
        for i in rail.visible.clone() {
            let v = &self.videos[i];
            let card = rail.card(i);
            let r = card.bounds;
            let active = i == self.active;
            let hover = self.cursor_inside && contains(intersect(r, visible), self.cursor.0, self.cursor.1);
            items.push(Item::Rect(RectItem { radius: 10.0, border_w: 2.0,
                border_color: hex_color(if active { SOURCE_RING } else if hover { SOURCE_EDGE_HOVER } else { SOURCE_EDGE }),
                ..RectItem::new(r, if active { WORKSPACE_PANEL } else { hex_color(0x000000) }) }));
            // The preview sits inside the ring AND the card's 2px padding —
            // the deliberate dark rim between ring and picture — with only
            // rounded corners. Sources overlay cards use a centered image fill.
            let thumb = card.thumb;
            let stage = rail.stage;
            let overlay = stage == SourceStage::Overlay;
            let compact = stage >= SourceStage::Thumb;
            let quad = card.preview;
            items.push(Item::Clip(Some(intersect(quad, visible))));
            items.push(Item::Rect(RectItem { radius: 6.0, ..RectItem::new(quad, WORKSPACE_PANEL) }));
            if v.delivered {
                let (w, h) = (v.info.width.max(1) as f32, v.info.height.max(1) as f32);
                let mut uv = v.input_crop.map_or([0.0, 0.0, 1.0, 1.0], |c| [c.x / w, c.y / h, (c.x + c.w) / w, (c.y + c.h) / h]);
                // The card is at least as wide as the aspect-fit thumbnail.
                // Scale the picture to its width and crop the excess height.
                if quad.w > thumb.w {
                    let trim = (uv[3] - uv[1]) * (1. - thumb.w / quad.w) * 0.5;
                    uv[1] += trim;
                    uv[3] -= trim;
                }
                items.push(Item::Video { a: i, b: i, r: quad, uv, mode: VideoMode::Tex, p0: 6.0, p1: 0.0 });
            }
            // Overlaid, a dark strip across the preview's foot carries the
            // label: clipped flat on top, the preview's rounding below.
            if let Some(strip) = card.strip {
                items.push(Item::Clip(Some(intersect(strip, visible))));
                items.push(Item::Rect(RectItem { radius: 6.0,
                    ..RectItem::new(RectPx { y: strip.y - 6.0, h: strip.h + 6.0, ..strip }, [0.0, 0.0, 0.0, 0.8]) }));
            }
            // At the narrowest the focused preview is washed out under its
            // slot number, which is all the card has room to say.
            if active && stage == SourceStage::Keycap {
                items.push(Item::Rect(RectItem { radius: 6.0, ..RectItem::new(quad, [1.0, 1.0, 1.0, 0.55]) }));
                items.push(Item::Text(TextItem { header: true, align: Align::Center, valign: VAlign::Middle, max_width: Some(thumb.w),
                    ..TextItem::new(thumb.x + thumb.w / 2.0, thumb.y + thumb.h / 2.0, 30.0, hex_color(0x000000), (i + 1).to_string()) }));
            }
            items.push(Item::Clip(Some(visible)));
            if compact && !active {
                // Collapsed, the other clips carry a big centred keycap.
                let cap = RectPx { x: thumb.x + (thumb.w - 40.0) / 2.0, y: thumb.y + (thumb.h - 30.0) / 2.0, w: 40.0, h: 30.0 };
                items.push(Item::Shadow { r: cap, inner: false, blur: 8.0, alpha: 0.35 });
                items.push(Item::Rect(RectItem { radius: 7.0, ..RectItem::new(cap, hex_color(0xffffff)) }));
                items.push(Item::Text(TextItem { header: true, align: Align::Center, valign: VAlign::Middle, max_width: Some(cap.w - 4.0),
                    ..TextItem::new(cap.x + cap.w / 2.0, cap.y + cap.h / 2.0, 16.0, hex_color(0xb4b4b4), (i + 1).to_string()) }));
            } else if !(active && stage == SourceStage::Keycap) && compact {
                let badge = RectPx { x: thumb.x + 7.0, y: thumb.y + 7.0, w: 24.0, h: 24.0 };
                items.push(Item::Rect(RectItem { radius: 12.0, ..RectItem::new(badge, SOURCE_KEYCAP) }));
                items.push(Item::Text(TextItem { header: true, align: Align::Center, valign: VAlign::Middle, max_width: Some(22.0),
                    ..TextItem::new(badge.x + 12.0, badge.y + 12.0, 15.0, hex_color(0x000000), (i + 1).to_string()) }));
            }
            let shared = self.videos.iter().filter(|other| other.info.path == v.info.path).count();
            if !compact && (shared > 1 || v.linked_copy) {
                let foot = card.strip.map_or(0., |s| s.h);
                let chip = RectPx { x: thumb.x + 7.0, y: thumb.y + (thumb.h - foot - 30.0).max(7.0), w: (thumb.w - 48.0).min(142.0), h: 23.0 };
                items.push(Item::Rect(RectItem { radius: 5.0, ..RectItem::new(chip, hex_color(0x080d14)) }));
                ui_label(items, chip.x + 6.0, chip.y + 11.5, 10.0, secondary,
                    if shared > 1 { format!("Shared · {shared} items") } else { "Linked copy".into() }, Align::Left, chip.w - 12.0);
            }
            if v.player.failed() {
                ui_label(items, thumb.x + 8.0, thumb.y + 52.0, 11.0, ERR, "DECODE FAILED", Align::Left, thumb.w - 16.0);
            }
            if !l.mini && hover {
                let button = card.remove_button();
                let over = contains(button, self.cursor.0, self.cursor.1);
                let badge = inset_rect(button, 3.);
                items.push(Item::Rect(RectItem { radius: badge.h / 2.,
                    ..RectItem::new(badge, [0., 0., 0., if over { 0.88 } else { 0.78 }]) }));
                let cx = badge.x + badge.w / 2.;
                let cy = badge.y + badge.h / 2.;
                let cos = std::f32::consts::FRAC_1_SQRT_2;
                for sin in [cos, -cos] {
                    let stroke = figleaf::Shape::rect(figleaf::Rect::new(-5., -0.75, 10., 1.5))
                        .radius(0.75).fill(hex_color(0xffffff))
                        .transform(figleaf::Transform::new([[cos, -sin, cx], [sin, cos, cy]]));
                    items.push(Item::Shape(stroke));
                }
                if over {
                    items.push(Item::Text(TextItem { tooltip:true, align:Align::Right, valign:VAlign::Middle,
                        bg:Some(TextBg { radius:5.,pad_x:8.,pad_y:5.,..TextBg::new(hex_color(0x26282b)) }),
                        ..TextItem::new(button.x+button.w,button.y+button.h+15.,10.5,ink,"Remove source") }));
                }
            }
            if compact { continue; }
            // Text block: 7px side padding inside the ring, 6px below the
            // preview; the name and the metadata are 18px lines.
            // Overlaid, the same two lines sit inside the strip at 9px in.
            let (tx, tw) = if overlay { (r.x + 13.0, r.w - 26.0) } else { (r.x + 11.0, r.w - 22.0) };
            let base = card.strip.map_or(thumb.y + thumb.h, |strip| strip.y);
            let name = format!("{}{}", name_of(&v.info.path), if v.linked_copy { " · copy" } else { "" });
            items.push(Item::Text(TextItem { interface: true, valign: VAlign::Middle, max_width: Some(tw),
                ..TextItem::new(tx, base + 11., 11., ink, name) }));
            let short_edge = v.info.width.min(v.info.height);
            let resolution = match short_edge {
                4320.. => "8K".into(),
                2160.. => "4K".into(),
                1440.. => "2K".into(),
                _ => {
                    let tier = [1080, 720, 576, 480, 360, 240]
                        .into_iter().find(|&tier| short_edge >= tier).unwrap_or(short_edge);
                    format!("{tier}P")
                }
            };
            let fps = format!("{:.2}", v.info.fps);
            let rate = format!("{}FPS", fps.trim_end_matches('0').trim_end_matches('.'));
            let codec = match v.info.codec.as_str() {
                "hevc" | "h265" => "H265".into(),
                "h264" | "avc" | "avc1" => "H264".into(),
                "av1" => "AV01".into(),
                codec => codec.to_ascii_uppercase(),
            };
            let meta_y = base + 28.;
            let mut labels = vec![resolution, rate, codec];
            if let Some(ext) = v.info.path.extension().and_then(|ext| ext.to_str()) {
                labels.push(ext.to_ascii_uppercase());
            }
            let duration_width = if !overlay && tw >= 200.0 { 36.0 } else { 0.0 };
            items.push(Item::TagRow {
                x: tx, y: meta_y, width: tw - duration_width, labels, compact: true,
            });
            if duration_width > 0.0 {
                let seconds = v.info.duration.max(0.0) as u64;
                ui_label(items, tx + tw, meta_y, 10.0, secondary,
                    format!("{}:{:02}", seconds / 60, seconds % 60), Align::Right, duration_width - 4.0);
            }
        }
        items.push(Item::Clip(None));
        let footer = if !self.source_status.is_empty() { self.source_status.clone() }
            else if self.videos.len() > rail.visible.len() { format!("{}–{} / {} · scroll", first+1, rail.visible.end, self.videos.len()) }
            else if self.source_file_count() < self.videos.len() { format!("{} files", self.source_file_count()) }
            else { String::new() };
        if !footer.is_empty() && l.list.y + l.list.h + RAIL_FOOTER_H <= end {
            ui_label(items, l.list.x + 12.0, l.list.y + l.list.h + 16.0, 11.0, hex_color(SOURCE_SUBTLE),
                footer, Align::Left, l.panel - 24.0);
        }
    }

    /// Step back, play / pause, step on: shared by Input's transport and
    /// cut mode's.
    fn build_transport_buttons(&self, items: &mut Vec<Item>) {
        let prev = self.btn_prev();
        let play = self.btn_play();
        let next = self.btn_next();
        for (r, left) in [(prev, true), (next, false)] {
            let cx = r.x + r.w / 2.0;
            items.push(Item::Triangle { r: RectPx { x: cx - 4.0, y: r.y + 11.0, w: 8.0, h: 10.0 }, color: WORKSPACE_DIM, left, radius: 0.5 });
            items.push(Item::Rect(RectItem::new(RectPx { x: cx + if left { -7.0 } else { 6.0 }, y: r.y + 11.0, w: 1.0, h: 10.0 }, WORKSPACE_DIM)));
        }
        items.push(Item::Rect(RectItem { radius: 16.0, ..RectItem::new(play, ACCENT) }));
        if self.playing {
            for x in [play.x + 11.0, play.x + 18.0] {
                items.push(Item::Rect(RectItem::new(RectPx { x, y: play.y + 10.0, w: 3.0, h: 12.0 }, FRAME_INK)));
            }
        } else {
            items.push(Item::Triangle { r: RectPx { x: play.x + 12.0, y: play.y + 10.0, w: 10.0, h: 12.0 }, color: FRAME_INK, left: false, radius: 1.0 });
        }
    }

    fn build_transport(&self, items: &mut Vec<Item>) {
        let l = self.workspace();
        self.build_transport_buttons(items);
        let seek = self.seek_rect(self.vp);
        items.push(Item::Rect(RectItem { radius: 2.0, ..RectItem::new(seek, TRACK) }));
        let fraction = if self.wrap.is_finite() && self.wrap > 0.0 { (self.t / self.wrap).clamp(0.0, 1.0) as f32 } else { 0.0 };
        items.push(Item::Rect(RectItem { radius: 2.0, ..RectItem::new(RectPx { w: seek.w * fraction, ..seek }, ACCENT) }));
        items.push(Item::Rect(RectItem { radius: 6.0, ..RectItem::new(RectPx { x: seek.x + seek.w * fraction - 6.0, y: seek.y - 4.0, w: 12.0, h: 12.0 }, ACCENT) }));
        let cy = l.transport.y + 30.0;
        ui_label(items, seek.x + seek.w + 18.0, cy, 11.0, WORKSPACE_TEXT,
            format!("{} / {}", fmt_time(self.t), if self.wrap.is_finite() { fmt_time(self.wrap) } else { "?".into() }), Align::Left, 166.0);
        if l.transport.w >= 720.0 {
            ui_label(items, self.vp.0 - 18.0, cy, 10.0, WORKSPACE_DIM,
                format!("frame {} · {:.2}×", (self.t * self.fps).round() as i64, self.speed), Align::Right, 120.0);
        }
    }

    fn build_status_line(&self, items: &mut Vec<Item>, vp: (f32, f32)) {
        let y = vp.1 - STATUS_H;
        footer_bar(items, vp);
        if self.cut_mode {
            for control in self.controls().iter().filter(|c| matches!(c.action, Action::Cut(_)) && c.r.y >= y) {
                self.draw_cut_control(items, control);
            }
        } else if let Some(notice) = self.fresh_notice() {
            let canvas = self.workspace().canvas;
            ui_label(items, canvas.x + 12., canvas.y + canvas.h - 12., 11., WORKSPACE_TEXT, notice, Align::Left, canvas.w - 24.);
        }
    }

    fn footer_fullscreen(&self) -> RectPx {
        let previous = (self.workspace_mode() == WorkspacePage::Timeline).then(|| self.cut_footer_render());
        footer_button(self.vp, previous, FOOTER_BUTTON_W)
    }

    /// The launch window: the brand's grid-floor plate, the mark
    /// standing on its horizon with its reflection running out across
    /// the floor, and one line asking for a clip. This is the design
    /// system's `Splash` surface (Abner > Components > Splash); the
    /// geometry notes there and the code here are the same numbers.
    /// (2b's A/B drop targets, terminal hint and keycap legend are gone
    /// for now — one clip already plays, so there is no half-filled pair
    /// to explain.) No video items, so it renders with zero streams
    /// loaded.
    fn launch_frame(&mut self, vp: (f32, f32)) -> FrameDesc {
        let (w, h) = vp;
        let mut items: Vec<Item> = Vec::new();

        if !self.video_splash {
            let lw = (w * 0.34).clamp(240.0, 460.0).min((w - 96.0).max(1.0));
            let lh = lw / self.logo_aspect;
            return FrameDesc {
                clear: LAUNCH_BG,
                badge_pointer: None,
                uploads: Vec::new(),
                thumbs: Vec::new(),
                plate: None,
                items: vec![Item::Logo {
                    r: RectPx { x: (w - lw) / 2.0, y: (h - lh) / 2.0, w: lw, h: lh },
                    alpha: 1.0,
                }, build_label(w, h)],
                animating: false,
                redraw_at: None,
            };
        }

        // Below this the plate's vanishing point falls outside the frame
        // and the horizon stops reading, so the window drops back to the
        // bare mark on the flat ground — the Splash card's own rule.
        let splash = w >= SPLASH_MIN_W && h >= SPLASH_MIN_H;

        // The logo image, not type: it already carries the "VIDEO QUALITY
        // TESTING TOOLKIT" line. The renderer owns the aspect, the way it
        // owns glyph metrics; the width is capped against the window so a
        // narrow one doesn't run it edge to edge.
        let lw = if splash {
            (w * LOCKUP_W).clamp(320.0, 980.0).min(w - LOCKUP_CLEAR * 2.0)
        } else {
            (w * 0.34).clamp(240.0, 460.0).min(w - 96.0)
        };
        let lh = lw / self.logo_aspect;
        // The card is drawn on a 640px frame with a 391px lockup; its
        // shadow offsets are in that lockup's px and scale with the mark.
        let card = lw / 391.0;
        let gap = 36.0;

        // The plate is cover-fitted, then slid until its lit line sits at
        // HORIZON_Y — clamped so the fit can never open a gap, and the
        // LAYOUT follows wherever that leaves the line rather than
        // assuming it landed where it was asked to.
        let mut horizon = h * HORIZON_Y;
        let mut floor_h = 0.0;
        if splash {
            let (pw, ph) = self.plate_size;
            let k = (w / pw).max(h / ph);
            let (dw, dh) = (pw * k, ph * k);
            let y = (h * HORIZON_Y - dh * self.plate_horizon).clamp(h - dh, 0.0);
            horizon = y + dh * self.plate_horizon;
            items.push(Item::Plate {
                r: RectPx { x: (w - dw) / 2.0, y, w: dw, h: dh },
                alpha: LAUNCH_BG[3],
            });
            // The reflection lies flat on the floor BEYOND the horizon,
            // hinged where the mark meets it. Its quad is the projected
            // footprint: the plane widens by `k` at the far end, which is
            // also how the shader recovers the mark's own width.
            let persp = lw * FLOOR_PERSP;
            let spread = persp / (persp - lh * FLOOR_TILT.sin());
            let (fw, fh) = (lw * spread, lh * FLOOR_TILT.cos() * spread);
            floor_h = fh;
            items.push(Item::LogoFloor {
                r: RectPx { x: (w - fw) / 2.0, y: horizon + lh * FLOOR_DROP, w: fw, h: fh },
                alpha: FLOOR_ALPHA,
                persp,
                tilt: FLOOR_TILT,
                src_h: lh,
            });
            // Pulls the haze in from the corners, so the colour stays
            // round the mark instead of running to the window's edge.
            items.push(Item::Vignette { r: RectPx { x: 0.0, y: 0.0, w, h }, color: VOID });
            // Two grounds: the traffic lights float over the haze at the
            // top, the message sits on the grid at the bottom, and type
            // over either drops below 4.5:1 without them.
            items.push(Item::Rect(RectItem {
                fade_down: true,
                ..RectItem::new(RectPx { x: 0.0, y: 0.0, w, h: h * 0.255 }, SPLASH_SCRIM)
            }));
            items.push(Item::Rect(RectItem {
                fade_up: true,
                ..RectItem::new(RectPx { x: 0.0, y: h * 0.72, w, h: h * 0.28 }, SPLASH_SCRIM)
            }));

        }

        // Standing on the line, not floating over it.
        let top = if splash {
            horizon - lh * LOCKUP_LIFT - lh
        } else {
            (h - (lh + gap + FOOT_H)) / 2.0
        };
        let mark = RectPx { x: (w - lw) / 2.0, y: top, w: lw, h: lh };
        if splash {
            for (dy, blur, alpha) in SHADOW_PASSES {
                items.push(Item::LogoShadow { mark, dy: dy * card, blur: blur * card, alpha });
            }
        }
        items.push(Item::Logo { r: mark, alpha: 1.0 });
        if splash {
            // Over the art, under the chrome and the type.
            items.push(Item::Scanlines { r: RectPx { x: 0.0, y: 0.0, w, h }, color: SCANLINE });
        }

        // The lamp and word at the top right, level with the traffic
        // lights.
        let sy = if self.fullscreen { 14.0 } else { TITLEBAR_H / 2.0 };
        let label = TextItem {
            align: Align::Right,
            valign: VAlign::Middle,
            tracking: 10.0 * 0.09,
            ..TextItem::new(w - 16.0, sy, 10.0, INK_MUTED, "READY")
        };
        let lamp_x = w - 16.0 - MONO_ADV * 10.0 * 1.09 * 5.0 - 8.0 - 7.0;
        items.push(Item::Rect(RectItem {
            radius: 6.5,
            ..RectItem::new(RectPx { x: lamp_x - 3.0, y: sy - 6.5, w: 13.0, h: 13.0 }, LAMP_GLOW)
        }));
        items.push(Item::Rect(RectItem {
            radius: 3.5,
            ..RectItem::new(RectPx { x: lamp_x, y: sy - 3.5, w: 7.0, h: 7.0 }, LAMP)
        }));
        items.push(Item::Text(label));
        items.push(build_label(w, h));

        // The foot: a hairline, the one instruction, and the accepted
        // formats between a blue and a red tick. A drag over the window
        // lights the instruction — the whole window is the target (winit
        // gives no drop position anyway).
        let (msg, col) = if self.drag_hover {
            ("release to open", ACCENT)
        } else {
            ("drop a video file to begin", INSTRUCTION)
        };
        let (rule_h, fmt_px, msg_px, step) = (1.0, 11.0, 13.0, 13.0);
        // On the plate the foot sits on the near floor, past the
        // reflection, where the ground is closest to black.
        let foot = if splash {
            let bottom = h - h * FOOT_BOTTOM;
            (bottom - (rule_h + msg_px + fmt_px + step * 2.0)).max(horizon + lh * FLOOR_DROP + floor_h * 0.5)
        } else {
            top + lh + gap
        };
        // The recent row lies on the floor between the mark and the
        // foot; only the plate has the room for it.
        self.recent.hits.clear();
        if splash {
            self.push_recent_row(&mut items, w, horizon + RECENT_CLEAR, foot - RECENT_CLEAR);
        }
        items.push(Item::Rect(RectItem {
            fade_x: true,
            ..RectItem::new(RectPx { x: w / 2.0 - 150.0, y: foot, w: 300.0, h: rule_h }, RULE)
        }));
        let msg_y = foot + rule_h + step;
        items.push(Item::Text(TextItem {
            align: Align::Center,
            tracking: msg_px * 0.16,
            ..TextItem::new(w / 2.0, msg_y, msg_px, col, msg)
        }));
        let fmt_y = msg_y + msg_px + step + fmt_px / 2.0;
        let fmt_track = fmt_px * 0.09;
        let fmt_w = FORMATS.chars().count() as f32 * (MONO_ADV * fmt_px + fmt_track);
        items.push(Item::Text(TextItem {
            align: Align::Center,
            valign: VAlign::Middle,
            tracking: fmt_track,
            ..TextItem::new(w / 2.0, fmt_y, fmt_px, INK_MUTED, FORMATS)
        }));
        for (x, c) in [(w / 2.0 - fmt_w / 2.0 - 10.0 - 26.0, BRAND_BLUE), (w / 2.0 + fmt_w / 2.0 + 10.0, BRAND_RED)] {
            items.push(Item::Rect(RectItem::new(RectPx { x, y: fmt_y - 1.0, w: 26.0, h: 2.0 }, c)));
        }

        FrameDesc {
            clear: LAUNCH_BG,
            badge_pointer: None,
            uploads: Vec::new(),
            plate: None,
            thumbs: Vec::new(),
            items,
            animating: false,
            redraw_at: None,
        }
    }
}

impl App {
    /// The launch window's recent entries: a header (`RECENT`, `⌘1–n`)
    /// and one tile per group — a rounded, bevelled thumbnail with the
    /// container (or the clip count) at its top-left and the running
    /// time at its bottom-right, and the frame size and rate underneath.
    /// A group of several clips is a STACK: the first clip's frame in
    /// front, the next ones peeking out above it as narrower, dimmer
    /// cards, so a comparison reads as one thing to reopen. Centred in
    /// the band `top..bottom`; left out when the band is too short or
    /// there is nothing to show. Records each tile's rect for hit testing.
    fn push_recent_row(&mut self, items: &mut Vec<Item>, w: f32, top: f32, bottom: f32) {
        let shown = self.recent.shown();
        let n = shown.len();
        let row_h = RECENT_HEAD + RECENT_STEP + STACK_RISE + TILE_H + RECENT_STEP + RECENT_META;
        if n == 0 || bottom - top < row_h {
            return;
        }
        let row_w = n as f32 * TILE_W + (n as f32 - 1.0) * TILE_GAP;
        if row_w > w - LOCKUP_CLEAR * 2.0 {
            return;
        }
        let x0 = (w - row_w) / 2.0;
        let y0 = top + ((bottom - top) - row_h) / 2.0;

        let light = self.header_theme == crate::config::HeaderTheme::Light;
        let caption = if light { hex_color(0x50534e) } else { INK_MUTED };
        if light {
            items.push(Item::Rect(RectItem { radius: 10., ..RectItem::new(
                RectPx { x: x0 - 10., y: y0 - 6., w: row_w + 20., h: row_h + 12. },
                hex_color(crate::workspace_theme::PAPER)) }));
        }
        let head = TextItem {
            valign: VAlign::Middle,
            tracking: 10.0 * 0.09,
            ..TextItem::new(x0, y0 + RECENT_HEAD / 2.0, 10.0, caption, "RECENT")
        };
        items.push(Item::Text(head));
        let keys = if n == 1 { "⌘1".to_string() } else { format!("⌘1–{n}") };
        items.push(Item::Text(TextItem {
            align: Align::Right,
            valign: VAlign::Middle,
            ..TextItem::new(x0 + row_w, y0 + RECENT_HEAD / 2.0, 10.0, if light { caption } else { INK_FAINT }, keys)
        }));

        let ty = y0 + RECENT_HEAD + RECENT_STEP + STACK_RISE;
        let chip = TextBg { radius: 4.0, pad_x: 4.0, pad_y: 1.0, ..TextBg::new(CHIP_BG) };
        for (slot, &i) in shown.iter().enumerate() {
            let t = &self.recent.tiles[i];
            let stack = t.stack();
            let rest = RectPx { x: x0 + slot as f32 * (TILE_W + TILE_GAP), y: ty, w: TILE_W, h: TILE_H };
            // The hovered tile grows about its centre by `TILE_LIFT`,
            // eased in and out; the stack and chips follow because they
            // are laid out from `r`. The hit rect stays the resting one,
            // so the edge can't flicker as the tile crosses it.
            let lift = self.recent.lift.get(slot).copied().unwrap_or(0.0);
            let eased = lift * lift * (3.0 - 2.0 * lift);
            let k = 1.0 + TILE_LIFT * eased;
            let r = RectPx {
                x: rest.x - rest.w * (k - 1.0) / 2.0,
                y: rest.y - rest.h * (k - 1.0) / 2.0,
                w: rest.w * k,
                h: rest.h * k,
            };
            let hot = self.recent.hover == Some(slot);
            // The cards behind, furthest first: each one step up and a
            // step narrower than the one in front of it, dimmer the
            // further back, so the stack reads from the front card's
            // top edge.
            for depth in (1..stack.len()).rev() {
                let d = depth as f32;
                let card = RectPx {
                    x: r.x + d * STACK_INSET,
                    y: r.y - d * STACK_STEP,
                    w: r.w - 2.0 * d * STACK_INSET,
                    h: r.h,
                };
                let dim = 1.0 - 0.3 * d;
                items.push(Item::Rect(RectItem { radius: TILE_R, ..RectItem::new(card, WELL) }));
                if t.clips[stack[depth]].rgba.is_some() {
                    let inner = RectPx { x: card.x + 1.0, y: card.y + 1.0, w: card.w - 2.0, h: card.h - 2.0 };
                    items.push(Item::Thumb {
                        r: inner,
                        slot: slot * recent::STACK + depth,
                        radius: TILE_R - 1.0,
                        alpha: dim,
                        cover: true,
                        clip_poster: false,
                    });
                }
                items.push(Item::Rect(RectItem {
                    radius: TILE_R,
                    border_w: 1.0,
                    border_color: BEVEL,
                    ..RectItem::new(card, [0.0; 4])
                }));
            }
            // The recessed well first; the frame sits in it one px in, so
            // the bevel's hairline runs round the picture, not over it.
            items.push(Item::Rect(RectItem { radius: TILE_R, ..RectItem::new(r, WELL) }));
            let front = stack.first().copied();
            if front.is_some_and(|c| t.clips[c].rgba.is_some()) {
                let inner = RectPx { x: r.x + 1.0, y: r.y + 1.0, w: r.w - 2.0, h: r.h - 2.0 };
                items.push(Item::Thumb {
                    r: inner,
                    slot: slot * recent::STACK,
                    radius: TILE_R - 1.0,
                    alpha: 1.0,
                    cover: true,
                    clip_poster: false,
                });
            }
            // The bevel: a faint white outline all round, and a brighter
            // one that is strongest along the top edge and gone by the
            // bottom — lit from above, as the moulded controls are.
            items.push(Item::Rect(RectItem {
                radius: TILE_R,
                border_w: 1.0,
                border_color: if hot { BRAND_BLUE } else { BEVEL },
                ..RectItem::new(r, [0.0; 4])
            }));
            items.push(Item::Rect(RectItem {
                radius: TILE_R,
                border_w: 1.0,
                border_color: BEVEL_LIT,
                fade_down: true,
                ..RectItem::new(r, [0.0; 4])
            }));
            if let Some(info) = front.and_then(|c| t.clips[c].info.as_ref()) {
                let live = t.live();
                let label = if live > 1 { format!("{live} CLIPS") } else { recent::container(&t.paths[front.unwrap()]) };
                items.push(Item::Text(TextItem {
                    bg: Some(chip),
                    ..TextItem::new(r.x + 9.0, r.y + 6.0, 10.0, CHIP_INK, label)
                }));
                if info.duration > 0.0 {
                    items.push(Item::Text(TextItem {
                        align: Align::Right,
                        valign: VAlign::Bottom,
                        bg: Some(chip),
                        ..TextItem::new(r.x + r.w - 9.0, r.y + r.h - 6.0, 10.0, CHIP_INK, recent::fmt_duration(info.duration))
                    }));
                }
                // The meta line describes the group: a figure the clips
                // share, or "mixed" where they differ — that difference
                // is often what the comparison is about.
                let probed: Vec<&VideoInfo> = t.clips.iter().filter(|c| !c.failed).filter_map(|c| c.info.as_ref()).collect();
                let same = |f: &dyn Fn(&VideoInfo) -> String| probed.iter().all(|i| f(i) == f(info));
                let size = if same(&|i| format!("{}×{}", i.width, i.height)) {
                    format!("{}×{}", info.width, info.height)
                } else {
                    "mixed".to_string()
                };
                let fps = if same(&|i| recent::fmt_fps(i.fps)) {
                    format!("{} fps", recent::fmt_fps(info.fps))
                } else {
                    "mixed fps".to_string()
                };
                let my = r.y + r.h + RECENT_STEP + RECENT_META / 2.0;
                items.push(Item::Text(TextItem {
                    valign: VAlign::Middle,
                    max_width: Some(TILE_W / 2.0),
                    ..TextItem::new(r.x, my, 11.0, caption, size)
                }));
                items.push(Item::Text(TextItem {
                    align: Align::Right,
                    valign: VAlign::Middle,
                    max_width: Some(TILE_W / 2.0),
                    ..TextItem::new(r.x + r.w, my, 11.0, caption, fps)
                }));
            }
            self.recent.hits.push(rest);
        }
    }
}

/// Cut mode's lane rectangles, shared by drawing and hit testing. Every
/// lane has the same x and width: one time axis.
#[derive(Clone, Copy)]
struct CutLanes {
    ruler: RectPx,
    chapters: Option<RectPx>,
    video: RectPx,
    audio: Option<RectPx>,
    subs: RectPx,
    keys: RectPx,
}

/// Discriminants match the native View menu tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(usize)]
pub(crate) enum WorkspacePage { Sources = 0, Mask = 1, Crop = 2, Timeline = 3, Process = 4, Export = 5 }

impl WorkspacePage {
    const ORDER: [Self; 6] = [Self::Sources, Self::Timeline, Self::Process, Self::Export, Self::Crop, Self::Mask];

    pub(crate) fn from_menu_tag(tag: usize) -> Option<Self> {
        Self::ORDER.into_iter().find(|p| *p as usize == tag)
    }

    fn visible_tabs(self) -> impl Iterator<Item = Self> {
        Self::ORDER.into_iter().filter(move |p| !matches!(p, Self::Crop | Self::Mask) || *p == self)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Sources => "Sources", Self::Timeline => "Timeline", Self::Process => "Process",
            Self::Export => "Export", Self::Crop => "Crop", Self::Mask => "Mask",
        }
    }
}

struct HeaderStyle {
    panel: u32,
    ink: u32,
    selected: u32,
    hover: u32,
    sources: figleaf::Image,
    edit: figleaf::Image,
    render: figleaf::Image,
    export: figleaf::Image,
    sidebar: figleaf::Image,
    inspector: figleaf::Image,
    theme: figleaf::Image,
}

impl HeaderStyle {
    fn get(theme: crate::config::HeaderTheme) -> &'static Self {
        use crate::config::HeaderTheme;
        use crate::render::toolbar_icon_image;
        use std::sync::LazyLock;
        macro_rules! artwork {
            ($dir:literal, $panel:expr, $ink:expr, $selected:expr, $hover:expr) => {
                HeaderStyle {
                    panel: $panel, ink: $ink, selected: $selected, hover: $hover,
                    sources: toolbar_icon_image(include_bytes!(concat!("../assets/header-icons/", $dir, "sources.svg"))),
                    edit: toolbar_icon_image(include_bytes!(concat!("../assets/header-icons/", $dir, "edit.svg"))),
                    render: toolbar_icon_image(include_bytes!(concat!("../assets/header-icons/", $dir, "render.svg"))),
                    export: toolbar_icon_image(include_bytes!(concat!("../assets/header-icons/", $dir, "export.svg"))),
                    sidebar: toolbar_icon_image(include_bytes!(concat!("../assets/header-icons/", $dir, "sidebar.svg"))),
                    theme: toolbar_icon_image(include_bytes!(concat!("../assets/header-icons/", $dir, "theme.svg"))),
                    inspector: toolbar_icon_image(include_bytes!(concat!("../assets/header-icons/", $dir, "inspector.svg"))),
                }
            };
        }
        static DARK: LazyLock<HeaderStyle> = LazyLock::new(|| artwork!("dark/", 0x000000, 0xf4f3ed, 0x373736, 0x181818));
        static LIGHT: LazyLock<HeaderStyle> = LazyLock::new(|| artwork!("", 0xf4f3ed, 0x222422, 0xcdccc7, 0xe8e7e1));
        match theme { HeaderTheme::Dark => &DARK, HeaderTheme::Light => &LIGHT }
    }
}

struct ModeSelector {
    rect: RectPx,
    active: WorkspacePage,
}

impl ModeSelector {
    fn controls(&self) -> Vec<Control> {
        let tabs = self.active.visible_tabs();
        let count = self.active.visible_tabs().count() as f32;
        let w = (self.rect.w - (count - 1.) * TAB_GAP) / count;
        tabs.enumerate().map(|(index, mode)| {
            Control::new(
                RectPx {
                    x: self.rect.x + index as f32 * (w + TAB_GAP),
                    y: self.rect.y,
                    w,
                    h: self.rect.h,
                },
                mode.label(),
                self.active == mode,
                Action::Tool(mode),
            )
        })
        .collect()
    }

    fn draw(&self, items: &mut Vec<Item>, cursor: (f32, f32), inside: bool, preview: Option<(f32, f32)>, style: &HeaderStyle) {
        use figleaf::{ImagePaint, Paint, Rect, Shape, StrokeAlign, Text, paint::Align};

        for control in self.controls() {
            let Action::Tool(mode) = control.action else { continue };
            let r = control.r;
            let hovered = inside && contains(r, cursor.0, cursor.1);
            let bounds = Rect::new(r.x, r.y, r.w, r.h);
            let selected = control.selected;
            let ink = hex_color(style.ink);
            let inset = if selected { 2. } else if mode == WorkspacePage::Timeline { 1. } else { 0. };
            let button = Shape::rect(Rect::new(r.x, r.y + inset, r.w, r.h - 2. * inset)).radius(6.);
            items.push(Item::Shape(if selected {
                button.fill(hex_color(style.selected)).stroke(2., hex_color(0xff8800), StrokeAlign::Outside)
                    .shadow(figleaf::Shadow::inner([0., 0., 0., 0.51], [3., 3.], 2.))
            } else {
                button.fill(hex_color(if hovered { style.hover } else { style.panel }))
                    .stroke(1., mix(style.panel, 0x5f5957, 0.23), StrokeAlign::Inside)
            }));
            // All four icons precede the same 51-point label slot.
            let content = match mode {
                WorkspacePage::Sources => Some(&style.sources),
                WorkspacePage::Timeline => Some(&style.edit),
                WorkspacePage::Process => Some(&style.render),
                WorkspacePage::Export => Some(&style.export),
                WorkspacePage::Crop | WorkspacePage::Mask => None,
            };
            let (label, align) = if let Some(image) = content {
                let group_width = 20. + 3. + 51.;
                let x = r.x + ((r.w - 4. - group_width) / 2.).max(0.);
                let slot = Rect::new(x, r.y + (r.h - 20.) / 2., 20., 20.);
                items.push(Item::Shape(Shape::rect(slot).paint(Paint::Image(ImagePaint::new(image.clone())))));
                let left = x + 23.;
                (Rect::new(left, r.y, (r.x + r.w - left).max(0.), r.h), Align::Start)
            } else {
                (bounds, Align::Center)
            };
            items.push(Item::Label(Text::new(control.label, label).font(6).size(13., 16.)
                .letter_spacing(0.5).align(align, Align::Center).color(ink).clip(label)));
            if mode == WorkspacePage::Process && let Some((offset, width)) = preview {
                let track = r.w - 12.;
                items.push(Item::Shape(Shape::rect(Rect::new(r.x + 6. + track * offset,
                    r.y + r.h - 4., (track * width).max(1.), 2.)).fill(ink)));
            }
        }
    }
}

struct CutSide {
    tabs: RectPx,
    tab: [RectPx; 4],
    count_y: f32,
    toggle: RectPx,
    add_btn: RectPx,
    list_btn: RectPx,
    grid_btn: RectPx,
    footer_y: f32,
    warning: Vec<String>,
    warning_y: f32,
    warning_h: f32,
    body: RectPx,
}

/// Cut mode: the timeline edit of one clip (`cut.rs` is the model). This is
/// the "Cut" board of the Abner Timeline Edit design — same shell as
/// Input, with the source rail traded for an inspector on the right and
/// the lanes panel under the transport.
impl App {
    /// Mask and cut both show the focused clip alone, whatever the view.
    fn single(&self) -> bool {
        (self.videos.iter().any(|v|v.input_crop.is_some()) && self.mode!=Mode::SideBySide) || self.mask_mode || self.cut_mode
    }

    /// `--cut [in,out[,in,out…]]`: open on the timeline, for targeted
    /// captures. Every pair but the last is cut; the last is left as the
    /// selection. Held until the keyframe scan lands (`tick`), so the
    /// ranges snap exactly as they would by hand.
    pub fn start_cut(&mut self, ranges: Vec<f64>) {
        self.set_cut_mode(true);
        if self.cut_mode { self.cut_boot = ranges; }
    }

    fn boot_cut(&mut self) {
        let Some(cut) = self.cut.as_mut().filter(|c| !c.scanning()) else { return };
        let ranges = std::mem::take(&mut self.cut_boot);
        let pairs = ranges.len() / 2;
        for (i, pair) in ranges.as_chunks::<2>().0.iter().enumerate() {
            cut.set_in(pair[0]);
            cut.set_out(pair[1]);
            if i + 1 < pairs { cut.cut_selection(); }
        }
        if let Some(at) = cut.in_req {
            self.playing = false;
            self.seek_all(at, true);
        }
    }

    fn set_cut_mode(&mut self, on: bool) {
        if self.editor.is_some() {self.finish_editor(false);}
        if on == self.cut_mode || !self.ready() {
            return;
        }
        self.mouse_up();
        if on {
            let info = &self.videos[self.active].info;
            if info.duration <= 0.1 {
                log::error!("cut: {} reports no duration", info.path.display());
                return;
            }
            if self.mask_mode {
                self.mask_mode = false;
                self.leave_mask_mode();
            }
            let info = &self.videos[self.active].info;
            if self.cut_video != self.active || self.cut.as_ref().is_none_or(|c| c.path != info.path) {
                self.cut_video = self.active;
                self.cut = Some(Cut::open(&info.path, info.duration));
                self.cut.as_mut().unwrap().inherit_crop(self.videos[self.active].input_crop);
            }
            self.zoom = 1.0;
            self.center = (0.5, 0.5);
            self.cut_last_t = f64::NAN;
        }
        self.split_tool = false;
        self.cut_mode = on;
    }

    /// Cut mode's own keys. False = not one of them, fall through.
    fn cut_key(&mut self, k: Key) -> bool {
        let t = self.t;
        let action = match k {
            Key::Char('d' | 'D') => CutAction::FrameChanges(!self.frame_changes),
            Key::Char('`') => CutAction::TimeDisplay(!self.cut_frames),
            Key::Char('{') => CutAction::Chapter(-1),
            Key::Char('}') => CutAction::Chapter(1),
            // I / O (set in / out) are disabled until their role is settled;
            // CutAction::In/Out and Cut::set_in/set_out stay for that.
            Key::Char('s' | 'S') => CutAction::Split,
            Key::Char('j' | 'J') => CutAction::Join,
            Key::Backspace => {
                let removed = if self.cut_picks.is_empty() {
                    self.cut.as_mut().and_then(|cut| {
                        let clip = cut.delete_clip_at(t)?;
                        cut.status = format!("Cut {:.2} s", clip.end - clip.start);
                        Some(clip.start)
                    })
                } else {
                    self.delete_picked()
                };
                if let Some(last) = removed {
                    self.playing = false;
                    if let Some(next) = self.cut.as_ref().and_then(|cut| cut.next_clip(last)) {
                        self.seek_all(next, true);
                        self.adopt_seek = false;
                    }
                }
                return true;
            }
            Key::Char('x' | 'X') => CutAction::Apply,
            // B / E: the playhead becomes the clip's beginning / end. Export
            // is ⌘E (File > Export) and the footer's button.
            Key::Char('b' | 'B') => CutAction::Trim(true),
            Key::Char('e' | 'E') => CutAction::Trim(false),
            Key::ClipStart => CutAction::ClipEdge(-1),
            Key::ClipEnd => CutAction::ClipEdge(1),
            Key::NextClip => CutAction::NextClip,
            Key::SelectAll => CutAction::SelectAll,
            Key::SaveProject => CutAction::SaveProject,
            Key::Undo | Key::Char('u' | 'U') => CutAction::Undo,
            Key::Char('k' | 'K') => {
                let snap = self.cut.as_ref().map(|c| c.snap);
                CutAction::Snap(if snap == Some(Snap::Keyframe) { Snap::Frame } else { Snap::Keyframe })
            }
            // The design's arrows: a frame, and with shift a keyframe.
            Key::Left => { self.step(-1); return true; }
            Key::Right => { self.step(1); return true; }
            Key::PreviousKeyframe | Key::NextKeyframe => {
                let dir = if k == Key::NextKeyframe { 1 } else { -1 };
                let to = self.cut.as_ref().map(|c| c.key_step(t, dir)).unwrap_or(t);
                let end = if self.wrap.is_finite() { (self.wrap - 0.05).max(0.0) } else { f64::MAX };
                self.playing = false;
                self.seek_all(to.min(end), true);
                self.step_seek = true;
                // The clock stays on the keyframe's own time, the timeline's
                // number. The player names the frame that holds it on its
                // fixed-rate grid, which a container's timestamps can sit most
                // of a frame off; adopting that put the playhead just past the
                // key, where the next ⌥← found the same key again.
                self.adopt_seek = false;
                return true;
            }
            Key::Escape => {
                if self.split_tool { self.split_tool = false; return true; }
                if !self.cut_picks.is_empty() { self.cut_picks.clear(); return true; }
                let cut = self.cut.as_mut().unwrap();
                if cut.in_req.is_some() || cut.out_req.is_some() {
                    cut.clear_selection();
                } else {
                    self.set_cut_mode(false);
                }
                return true;
            }
            // One clip: nothing to flip to, no compare view to change.
            Key::Char('1'..='9' | 'v' | 'V' | '-' | '=' | '+') => return true,
            _ => return false,
        };
        self.cut_action(action);
        true
    }

    /// Delete the picked clips or GOPs in one undo step. Return the start of
    /// the last removed range in timeline order, independent of click order.
    fn delete_picked(&mut self) -> Option<f64> {
        let cut = self.cut.as_mut()?;
        let segments = cut.segments();
        let mut ranges = Vec::new();
        for (a, b, _) in std::mem::take(&mut self.cut_picks) {
            let kept = segments.iter().any(|s| !s.cut && if self.cut_gop {
                s.start < b && a < s.end
            } else {
                (s.start - a).abs() < 1e-6 && (s.end - b).abs() < 1e-6
            });
            if kept && !ranges.contains(&(a, b)) { ranges.push((a, b)); }
        }
        ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
        let last = ranges.last()?.0;
        let snap = cut.snap;
        cut.snap = Snap::Frame;
        let mut total = 0.0;
        for (i, &(a, b)) in ranges.iter().enumerate() {
            cut.in_req = Some(a);
            cut.out_req = Some(b);
            cut.cut_selection();
            if i > 0 { cut.merge_last_undo(); }
            total += b - a;
        }
        cut.snap = snap;
        cut.status = if ranges.len() == 1 { format!("Cut {total:.2} s") } else { format!("Cut {} clips, {total:.2} s", ranges.len()) };
        Some(last)
    }

    fn cut_action(&mut self, action: CutAction) {
        if action == CutAction::SaveProject { self.save_metadata_changes(); return; }
        if action == CutAction::Export && self.cut.as_ref().is_some_and(|c| !c.crops().is_empty() || c.has_segment_pipelines()) {
            if self.export_timeline_metadata_clips() { return; }
            self.export();
            return;
        }
        if matches!(action, CutAction::In | CutAction::Out | CutAction::Undo | CutAction::ToggleSplit) {
        }
        if action == CutAction::TogglePosters { self.cut_posters = !self.cut_posters; return; }
        if let CutAction::FrameChanges(changes) = action { self.frame_changes = changes; return; }
        if let CutAction::TimeDisplay(frames) = action { self.cut_frames = frames; return; }
        if action == CutAction::ToggleSplit {
            self.split_tool = !self.split_tool;
            self.cut_picks.clear();
            return;
        }
        let t = self.t;
        // S cuts where the razor shows, when it shows.
        let split_at = self.cut_razor().unwrap_or_else(|| self.split_target(t));
        let lane = self.cut_lanes().video;
        if action == CutAction::Play {
            self.playing = !self.playing;
            return;
        }
        // The skip buttons move the playhead; they pause, as the arrow keys do.
        if let CutAction::Step(dir) = action {
            self.step(dir);
            return;
        }
        if action == CutAction::SelectAll {
            let Some(cut) = self.cut.as_ref() else { return };
            // Both rows, as a band over everything would pick them.
            let sound = self.cut_lanes().audio.is_some_and(|_| !(cut.wave.is_empty() && !cut.reading_wave()));
            let segs = cut.segments();
            let mut picks = Vec::new();
            for audio in [false, true] {
                if audio && !sound { continue; }
                picks.extend(segs.iter().filter(|g| !g.cut).map(|g| (g.start, g.end, audio)));
            }
            self.split_tool = false;
            self.cut_gop = false;
            self.cut_picks = picks;
            return;
        }
        if matches!(action, CutAction::Keyframe(_) | CutAction::Chapter(_) | CutAction::ClipEdge(_) | CutAction::NextClip) {
            let Some(cut) = self.cut.as_ref() else { return };
            let to = match action {
                CutAction::ClipEdge(dir) if dir < 0 => Some(cut.clip_start(t)),
                CutAction::ClipEdge(_) => Some(cut.clip_end(t, 1.0 / self.fps.max(1.0))),
                CutAction::NextClip => cut.next_clip(t),
                // All-intra: the buttons are dead (a keyframe step is a frame step).
                CutAction::Keyframe(_) if cut.all_intra() => None,
                CutAction::Keyframe(dir) => Some(cut.key_step(t, dir)),
                CutAction::Chapter(dir) => cut.chapter_step(t, dir),
                _ => None,
            };
            if let Some(to) = to {
                let end = if self.wrap.is_finite() { (self.wrap - 0.05).max(0.0) } else { f64::MAX };
                self.playing = false;
                if matches!(action, CutAction::ClipEdge(_) | CutAction::NextClip) {
                    self.seek_all(to, true);
                    self.adopt_seek = false;
                } else {
                    self.seek_all(to.min(end), true);
                }
            }
            return;
        }
        let join = if action == CutAction::Join { self.join_picks() } else { None };
        let Some(cut) = self.cut.as_mut() else { return };
        cut.status.clear();
        match action {
            CutAction::Join => {
                match join.and_then(|ranges| cut.join(&ranges)) {
                    Some((a, b)) => self.cut_picks = vec![(a, b, false)],
                    None => cut.status = if self.cut_picks.len() < 2 { "Join needs two or more clips picked".into() }
                        else { "Join needs adjacent clips: something lies between the picked ones".into() },
                }
            }
            CutAction::Step(_) | CutAction::Keyframe(_) | CutAction::Chapter(_) | CutAction::ClipEdge(_) | CutAction::NextClip | CutAction::SelectAll => {}
            CutAction::Trim(head) => {
                match cut.trim_clip(t, head) {
                    Some((a, b)) => {
                        self.cut_picks.clear();
                        cut.status = format!("Trimmed {:.2} s off the clip's {}", b - a, if head { "start" } else { "end" });
                        // A start that snapped past the playhead left it in
                        // removed material: put it on the clip's new first frame.
                        if head && t < b - 1e-6 {
                            let end = if self.wrap.is_finite() { (self.wrap - 0.05).max(0.0) } else { f64::MAX };
                            self.playing = false;
                            self.seek_all(b.min(end), true);
                        }
                    }
                    None => {
                        let side = if head { "start" } else { "end" };
                        cut.status = if cut.snap == Snap::Keyframe {
                            format!("Nothing to trim: no keyframe between the clip's {side} and the playhead · K snaps to frames")
                        } else {
                            format!("Nothing to trim: the playhead is at the clip's {side}, or in a cut")
                        };
                    }
                }
            }
            CutAction::Play | CutAction::TimeDisplay(_) | CutAction::FrameChanges(_) | CutAction::ToggleSplit | CutAction::TogglePosters => {}
            CutAction::Zoom(zoom_in) => {
                let px = ((cut.pos(t) - cut.t0) * cut.pps) as f32;
                cut.zoom(if zoom_in { 1.5 } else { 1.0 / 1.5 }, if px >= 0.0 && px <= lane.w { px } else { lane.w / 2.0 }, lane.w);
            }
            CutAction::In => cut.set_in(t),
            CutAction::Out => cut.set_out(t),
            CutAction::Split => {
                if !cut.split(split_at) { cut.status = "No split here: already a boundary, or inside a cut".into(); }
            }
            CutAction::DeletePicked => { self.delete_picked(); }
            CutAction::Apply => {
                let restoring = cut.selection_is_cut();
                match cut.selection() {
                    Some((a, b)) => {
                        cut.cut_selection();
                        cut.status = format!("{} {:.2} s", if restoring { "Restored" } else { "Cut" }, b - a);
                    }
                    None => cut.status = "Nothing selected to cut".into(),
                }
            }
            CutAction::Undo => {
                if !cut.undo() { cut.status = "Nothing to undo".into(); }
            }
            CutAction::Export => cut.start_export(self.movie_warnings.0.clone()),
            CutAction::SaveProject => {}
            CutAction::EncodeAll => cut.start_encode(None, self.movie_warnings.0.clone()),
            CutAction::Encode(t) => cut.start_encode(Some(t), self.movie_warnings.0.clone()),
            CutAction::Snap(snap) => cut.snap = snap,
        }
        // A refused edit also pops up where the eye is, not only in the footer.
        if let Some(cut) = &self.cut && is_refusal(&cut.status) {
            self.alert = Some((cut.status.clone(), Instant::now()));
        }
    }

    fn cut_lanes(&self) -> CutLanes {
        let tl = self.workspace().timeline;
        let x = tl.x + CUT_GUTTER;
        let w = (tl.w - CUT_GUTTER - CUT_PAD).max(1.0);
        let lane = |top: f32, h: f32| RectPx { x, y: tl.y + top, w, h };
        // The board's own offsets; the compact panel closes up the rows
        // it drops.
        let top = if self.frame_detail() { 36.0 } else { 0.0 };
        let vh = self.frame_video_height();
        let extra = top + vh - 56.0 + if self.cut_encode_rail() { 26.0 } else { 0.0 };
        if self.vp.1 >= CUT_FULL_MIN_H {
            CutLanes { ruler: lane(2.0 + top, 14.0), chapters: Some(lane(20.0 + top, 24.0)), video: lane(48.0 + top, vh),
                audio: Some(lane(108.0 + extra, 39.0)), subs: lane(156.0 + extra, 17.0), keys: lane(180.0 + extra, 18.0) }
        } else {
            CutLanes { ruler: lane(2.0 + top, 14.0), chapters: None, video: lane(20.0 + top, vh),
                audio: None, subs: lane(84.0 + extra, 17.0), keys: lane(108.0 + extra, 18.0) }
        }
    }

    /// The scrub toolbar's icon buttons and the footer's Split / Join / Save / Render.
    /// `label` is what the button says when hovered; `hint` its key.
    fn cut_controls(&self, out: &mut Vec<Control>) {
        let Some(cut) = &self.cut else { return };
        let bar = self.workspace().transport;
        let mut push = |r: RectPx, label: &str, selected: bool, action: CutAction, hint: &'static str| {
            out.push(Control { hint, ..Control::new(r, label, selected, Action::Cut(action)) });
        };
        let video = self.cut_lanes().video;
        push(RectPx { x: self.workspace().timeline.x + 19.0, y: video.y + video.h / 2.0 - 12.0, w: 24.0, h: 24.0 },
            if self.cut_posters { "Hide clip previews" } else { "Show clip previews" }, self.cut_posters, CutAction::TogglePosters, "");
        if self.frame_detail() {
            for (r, changes, label) in [(self.frame_mode_rects()[0], false, "Decoded"), (self.frame_mode_rects()[1], true, "Changes")] {
                push(r, label, self.frame_changes == changes, CutAction::FrameChanges(changes), "D");
            }
        }
        let cy = bar.y + bar.h / 2.0;
        // The Figma transport has five controls. Chapters remain in the inspector.
        for (x, label, action, hint) in [
            (43.5, "Previous keyframe", CutAction::Keyframe(-1), "⇧←"),
            (74.5, "Back one frame", CutAction::Step(-1), "←"),
            (146.5, "Forward one frame", CutAction::Step(1), "→"),
            (177.5, "Next keyframe", CutAction::Keyframe(1), "⇧→"),
        ] {
            let (label, hint) = if matches!(action, CutAction::Keyframe(_)) && cut.all_intra() {
                ("Every frame is a keyframe", "")
            } else { (label, hint) };
            push(RectPx { x: bar.x + x, y: cy - 12.0, w: 24.0, h: 24.0 }, label, false, action, hint);
        }
        push(RectPx { x: bar.x + 105.5, y: cy - 17.0, w: 34.0, h: 34.0 }, if self.playing { "Pause" } else { "Play" }, false, CutAction::Play, "space");
        for (frames, offset, width, label) in [(false, 0.0, 30.0, "TIME"), (true, 30.0, 48.0, "FRAMES")] {
            push(RectPx { x: self.cut_clock_x() + offset, y: bar.y + 5.0, w: width, h: 16.0 },
                label, self.cut_frames == frames, CutAction::TimeDisplay(frames), "`");
        }
        let keyframe = cut.snap == Snap::Keyframe;
        push(RectPx { x: self.cut_tools_x(), y: cy - 16.0, w: 32.0, h: 32.0 }, "Split tool", false, CutAction::ToggleSplit, "Esc to leave · S split");
        push(self.cut_snap_rect(), if keyframe { "Snap to keyframes: on" } else { "Snap to keyframes: off" }, keyframe,
            CutAction::Snap(if keyframe { Snap::Frame } else { Snap::Keyframe }), "K");
        push(self.cut_footer_split(), "Split", false, CutAction::Split, "S");
        push(self.cut_footer_join(), "Join", false, CutAction::Join, "J");
        push(self.cut_footer_save(), "Save", false, CutAction::SaveProject, "⌘S");
        push(self.cut_footer_delete(), "Delete", false, CutAction::DeletePicked, "");
        push(self.cut_footer_render(), "Repair GOPs", false, CutAction::EncodeAll, "");
        if bar.w >= 900.0 {
            let zoom = self.cut_zoom_bar();
            push(RectPx { x: zoom.x - 28.0, y: cy - 12.0, w: 24.0, h: 24.0 }, "Zoom out", false, CutAction::Zoom(false), "");
            push(RectPx { x: zoom.x + zoom.w + 4.0, y: cy - 12.0, w: 24.0, h: 24.0 }, "Zoom in", false, CutAction::Zoom(true), "");
        }
    }

    /// The split tool follows the clock.
    fn cut_tools_x(&self) -> f32 {
        self.cut_clock_x() + 179.0
    }

    /// "Snap to Keyframes" and its switch end the toolbar; the label goes
    /// when it would run into the split tool.
    fn cut_snap_rect(&self) -> RectPx {
        let bar = self.workspace().transport;
        let end = bar.x + bar.w - 16.0;
        let w = if end - CUT_SNAP_LABEL_W >= self.cut_tools_x() + 48.0 { CUT_SNAP_LABEL_W } else { CUT_SNAP_W };
        RectPx { x: end - w, y: bar.y + bar.h / 2.0 - 16.0, w, h: 32.0 }
    }

    // The four Figma action widths, then the app's additional repair action.
    // At minimum width they share the space left by Fullscreen.
    fn cut_footer_at(&self, index: usize) -> RectPx {
        let mut widths = [90., 80.5, 100., 100., 124.];
        let available = self.vp.0 - 32. - 5. * FOOTER_GAP - FOOTER_BUTTON_W - 8.;
        let scale = ((available - widths[0]) / widths[1..].iter().sum::<f32>()).clamp(0., 1.);
        for width in &mut widths[1..] { *width *= scale; }
        let mut r = footer_button(self.vp, None, widths[index]);
        r.x += widths[..index].iter().sum::<f32>() + index as f32 * FOOTER_GAP;
        r
    }

    fn cut_footer_split(&self) -> RectPx { self.cut_footer_at(0) }
    fn cut_footer_join(&self) -> RectPx { self.cut_footer_at(1) }
    fn cut_footer_save(&self) -> RectPx { self.cut_footer_at(2) }
    fn cut_footer_delete(&self) -> RectPx { self.cut_footer_at(3) }
    fn cut_footer_render(&self) -> RectPx { self.cut_footer_at(4) }

    /// The clock follows the step controls.
    fn cut_clock_x(&self) -> f32 {
        self.workspace().transport.x + 278.0
    }

    /// The zoom slider's track, before the snap switch at the toolbar's right.
    fn cut_zoom_bar(&self) -> RectPx {
        let bar = self.workspace().transport;
        let width = if self.vp.0 < 900.0 { 60.0 } else { 110.0 };
        RectPx { x: self.cut_snap_rect().x - 59.0 - width, y: bar.y + bar.h / 2.0 - 1.5, w: width, h: 3.0 }
    }

    fn encode_button(r: RectPx) -> RectPx {
        RectPx { x: r.x + (r.w - 48.0) / 2.0, y: r.y + (r.h - 22.0_f32.min(r.h)) / 2.0, w: 48.0, h: 22.0_f32.min(r.h) }
    }

    /// Shared paint/hit geometry, clipped to kept material and the viewport.
    fn cut_encode_regions(&self) -> Vec<(f64, RectPx)> {
        let Some(cut) = &self.cut else { return Vec::new() };
        let video = self.cut_lanes().video;
        let row = if self.cut_encode_rail() {
            RectPx { y: video.y + video.h + 3.0, h: 22.0, ..video }
        } else { video };
        let rail = self.cut_encode_rail();
        let mut out = Vec::new();
        for g in cut.pending_gops() {
            for s in cut.segments().iter().filter(|s| !s.cut) {
                let inset = if rail { 2.0 } else { 0.0 };
                let left = (row.x + ((cut.pos(g.encode_start.max(s.start)) - cut.t0) * cut.pps) as f32 + inset).max(row.x);
                let right = (row.x + ((cut.pos(g.end.min(s.end)) - cut.t0) * cut.pps) as f32 - inset).min(row.x + row.w);
                if right > left { out.push((g.start, RectPx { x: left, y: row.y + inset, w: right-left, h: row.h-2.0*inset })); }
            }
        }
        out
    }

    /// The source time under a pointer x on the lanes. The lanes are closed
    /// up over the cuts (`Cut::pos`), so no x is inside removed material.
    fn cut_time_at(&self, x: f32) -> f64 {
        let lane = self.cut_lanes().video;
        self.cut.as_ref().map_or(0.0, |c| c.source(c.t0 + ((x - lane.x) as f64) / c.pps.max(1e-6)))
    }

    /// Shared by the hover playhead and actual scrubbing, including frame cards.
    fn cut_scrub_target(&self, x: f32) -> f64 {
        let at = self.cut_time_at(x);
        let Some(cut) = &self.cut else { return at };
        if self.frame_detail() {
            let i = cut.frames.partition_point(|t| *t <= at).saturating_sub(1);
            cut.frames.get(i).copied().unwrap_or(at).min((self.wrap - 1e-6).max(0.0))
        } else {
            at.clamp(0.0, (cut.duration.min(self.wrap) - 0.05).max(0.0))
        }
    }

    fn cut_hover_playhead(&self) -> Option<f64> {
        if !self.cut_mode || !self.show_ui || !self.cursor_inside || self.split_tool || self.cut_drag.is_some() { return None; }
        let (x, y) = self.cursor;
        let v = self.cut_lanes().video;
        if !contains(self.workspace().timeline, x, y) || x < v.x || x >= v.x + v.w { return None; }
        // Only promise a seek where a click really scrubs, not trims, splits,
        // selects a removed range, or activates a timeline control.
        if self.cut_edge_at(x, y).is_some()
            || self.controls().iter().any(|c| c.contains(x,y))
            || self.cut_encode_regions().iter().any(|(_, r)| r.w >= 54.0 && contains(Self::encode_button(*r), x, y)) {
            return None;
        }
        Some(self.cut_scrub_target(x))
    }

    /// The clip edge under the pointer, if it is on one's grip: the video
    /// and audio rows, within a few px of a boundary that is on screen.
    fn cut_edge_at(&self, x: f32, y: f32) -> Option<f64> {
        let lanes = self.cut_lanes();
        let cut = self.cut.as_ref()?;
        let v = lanes.video;
        if self.frame_detail() && contains(v, x, y) { return None; }
        let bottom = lanes.audio.map_or(v.y + v.h, |a| a.y + a.h);
        if y < v.y || y >= bottom || x < v.x - CUT_GRIP || x > v.x + v.w + CUT_GRIP { return None; }
        // The ends of the kept clips. Where a cut was closed up, the clip
        // before it ends and the one after it starts at the same x: the
        // pointer's side of the seam says which of the two it takes.
        let at = |t: f64| v.x + ((cut.pos(t) - cut.t0) * cut.pps) as f32;
        cut.segments().into_iter().filter(|s| !s.cut)
            .flat_map(|s| [(s.start, false), (s.end, true)])
            .map(|(t, end)| (t, (at(t) - x).abs(), end != (x < at(t))))
            .filter(|(_, d, _)| *d <= CUT_GRIP)
            .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.cmp(&b.2)))
            .map(|(t, ..)| t)
    }

    fn split_target(&self, t: f64) -> f64 {
        let Some(cut) = &self.cut else { return t };
        if cut.snap == Snap::Keyframe { cut.split_point(t) }
        else if !cut.frames.is_empty() { cut.next_frame(t) }
        else { ((t * self.fps.max(1.0) - 1e-7).ceil() / self.fps.max(1.0)).min(cut.duration) }
    }

    /// The split tool's preview and click share exactly the same target.
    fn cut_razor(&self) -> Option<f64> {
        if !self.cut_mode || !self.split_tool || !self.show_ui || !self.cursor_inside || self.cut_drag.is_some() { return None; }
        let (x, y) = self.cursor;
        let (segment, _) = self.cut_clip_at(x, y)?;
        let cut = self.cut.as_ref()?;
        if cut.snap == Snap::Keyframe && cut.keys.is_empty() { return None; }
        let at = self.split_target(self.cut_time_at(x));
        (at > segment.start + 1e-6 && at < segment.end - 1e-6).then_some(at)
    }

    fn restore_split_preview(&mut self, idx: usize, path: &std::path::Path) {
        if let Some(v) = self.videos.get_mut(idx).filter(|v| v.info.path == path) {
            v.player.seek(self.t, true);
            v.pending = true;
            self.adopt_seek = false;
        }
    }

    fn update_split_preview(&mut self) {
        let target = if self.hidden { None } else { self.cut_razor() };
        let same_source = self.split_preview.as_ref().is_some_and(|p|
            p.idx == self.active && self.videos.get(p.idx).is_some_and(|v| v.info.path == p.path));
        if (target.is_none() || !same_source) && let Some(p) = self.split_preview.take()
            && p.shown { self.restore_split_preview(p.idx, &p.path); }
        let Some(target) = target else { return };
        if self.split_preview.is_none() {
            let info = &self.videos[self.active].info;
            if let Some(player) = Player::spawn(&info.path, info.width, info.height,
                crate::probe::vt_accel(&info.codec), info.rotation, crate::player::SMALL_CACHE) {
                player.seek(target, true);
                self.split_preview = Some(SplitPreview { path: info.path.clone(), idx: self.active,
                    player, target, waiting: true, shown: false, shown_pts: 0.0 });
            }
        }
        let mut restore = None;
        if let Some(p) = &mut self.split_preview {
            if p.player.failed() {
                p.waiting = false;
                if p.shown { restore = Some((p.idx, p.path.clone())); p.shown = false; }
            } else if (p.target - target).abs() > 1e-9 {
                p.player.seek(target, true);
                p.target = target;
                p.waiting = true;
            }
        }
        if let Some((idx, path)) = restore { self.restore_split_preview(idx, &path); }
    }

    /// A press below the header in cut mode. True = it was the scrub
    /// panel's or the inspector's, whatever it hit there.
    /// Where each removed range closed up: a marker on the ruler per cut, by
    /// index into `Cut::cuts`. The lanes take no width for a cut, so these
    /// are the only place it shows; a click restores it (`Cut::restore_cut`).
    fn cut_seams(&self) -> Vec<(usize, RectPx)> {
        let Some(cut) = self.cut.as_ref() else { return Vec::new() };
        let lanes = self.cut_lanes();
        let (v, r) = (lanes.video, lanes.ruler);
        cut.cuts().iter().enumerate().filter_map(|(i, c)| {
            let x = v.x + ((cut.pos(c.0) - cut.t0) * cut.pps) as f32;
            (x >= v.x - 1. && x <= v.x + v.w + 1.).then_some((i, RectPx { x: x - 6., y: r.y, w: 12., h: r.h + 4. }))
        }).collect()
    }

    fn cut_press(&mut self, x: f32, y: f32) -> bool {
        let l = self.workspace();
        if let Some(i) = self.cut_seams().into_iter().find(|(_, r)| contains(*r, x, y)).map(|(i, _)| i) {
            self.cut_picks.clear();
            if let Some((a, _)) = self.cut.as_mut().and_then(|c| c.restore_cut(i)) {
                self.playing = false;
                self.seek_all(a, true);
                self.adopt_seek = false;
            }
            return true;
        }
        if contains(l.transport, x, y) {
            let zoom = self.cut_zoom_bar();
            if l.transport.w >= 900.0 && contains(RectPx { x: zoom.x - 4.0, y: zoom.y - 10.0, w: zoom.w + 8.0, h: zoom.h + 20.0 }, x, y) {
                self.cut_drag = Some(CutDrag::Zoom);
                self.cut_drag_to(x);
            }
            return true;
        }
        if contains(l.timeline, x, y) {
            if let Some((at, r)) = self.cut_encode_regions().into_iter().find(|(_, r)| r.w >= 54.0 && contains(Self::encode_button(*r), x, y)) {
                let _ = r;
                self.cut_action(CutAction::Encode(at));
                return true;
            }
            if self.split_tool && self.cut_clip_at(x, y).is_some() {
                if let Some(at) = self.cut_razor() { self.cut.as_mut().unwrap().split(at); }
                return true;
            }
            if let Some(edge) = self.cut_edge_at(x, y) {
                if let Some(cut) = &mut self.cut { cut.begin_trim(); }
                self.playing = false;
                self.cut_drag = Some(CutDrag::Edge(edge));
                self.cut_edge_grab = (x, edge);
            } else if let Some((seg, audio)) = self.cut_clip_at(x, y) {
                // A picture or sound clip: pick it (outlined), and still take the
                // playhead there. ⌘ toggles it in the set and leaves the playhead;
                // ⇧ picks the run of clips from the newest pick through this one,
                // whatever lies between, and leaves the playhead too.
                let gop = self.frame_detail() && !audio;
                let range = if gop { self.cut.as_ref().unwrap().gop_at(self.cut_time_at(x)) } else { None };
                let gop = range.is_some();
                let (a, b) = range.unwrap_or((seg.start, seg.end));
                let pick = (a, b, audio);
                let anchor = self.cut_picks.last().copied().filter(|_| self.press_shift && !gop && !self.cut_gop);
                if let Some(anchor) = anchor {
                    let (lo, hi) = (anchor.0.min(a), anchor.1.max(b));
                    let run: Vec<(f64, f64, bool)> = self.cut.as_ref().unwrap().segments().into_iter()
                        .filter(|s| !s.cut && s.start >= lo - 1e-6 && s.end <= hi + 1e-6)
                        .map(|s| (s.start, s.end, audio)).collect();
                    for p in run {
                        if !self.cut_picks.iter().any(|q| Self::same_pick(*q, p)) { self.cut_picks.push(p); }
                    }
                } else if self.press_cmd && gop == self.cut_gop {
                    if let Some(i) = self.cut_picks.iter().position(|p| Self::same_pick(*p, pick)) {
                        self.cut_picks.remove(i);
                    } else {
                        self.cut_picks.push(pick);
                    }
                } else {
                    self.cut_gop = gop;
                    self.cut_picks = vec![pick];
                    self.begin_cut_scrub();
                    self.cut_drag_to(x);
                }
            } else if let Some(idx) = self.cut_flag_at(x, y).filter(|_| !self.cut_near_playhead(x, y)) {
                // A chapter flag is a place, as its inspector row is: go to
                // its start, not to the pixel under the pointer.
                self.cut_picks.clear();
                let start = self.cut.as_ref().unwrap().chapters[idx].start;
                let end = if self.wrap.is_finite() { (self.wrap - 0.05).max(0.0) } else { f64::MAX };
                self.seek_all(start.min(end), true);
            } else if self.cut_near_playhead(x, y) {
                // Grab the playhead through vacant lanes instead of starting a band.
                self.begin_cut_scrub();
                self.cut_drag_to(x);
            } else if self.cut_band_rows().is_some_and(|r| contains(r, x, y)) {
                // A vacant part of the lanes: a rubber band. ⌘ adds to the
                // picks; otherwise a plain click here lets go of them and
                // takes the playhead (`mouse_up`, when the band never grew).
                let add = self.press_cmd;
                if !add { self.cut_picks.clear(); }
                self.cut_band_base = self.cut_picks.clone();
                self.scrub_resume = self.playing;
                self.playing = false;
                self.cut_drag = Some(CutDrag::Band { x0: x, y0: y, add });
            } else if x >= self.cut_lanes().video.x - 4.0 {
                // Anywhere else on the timeline lets go of the pick.
                self.cut_picks.clear();
                self.begin_cut_scrub();
                self.cut_drag_to(x);
            }
            return true;
        }
        if contains(l.side, x, y) {
            let side = self.cut_side();
            if let Some(i) = side.tab.iter().position(|r| contains(*r, x, y)) {
                self.cut_tab = [0, 2, 3, 1][i];
            } else if self.cut_tab == 0 && contains(side.add_btn, x, y) {
                // A chapter starts here: on the frame on screen, so it sits on
                // the frame grid and a seek back to it lands on it.
                let t = self.chapter_here();
                if let Some(cut) = self.cut.as_mut() {
                    cut.status = match cut.add_chapter(t) {
                        Some(n) => format!("Chapter {n} added at {}", fmt_hms(t)),
                        None => "A chapter already starts here".into(),
                    };
                }
            } else if self.cut_tab == 0 && contains(side.list_btn, x, y) {
                self.cut_thumbs = false;
            } else if self.cut_tab == 0 && contains(side.grid_btn, x, y) {
                self.cut_thumbs = true;
            } else if let Some((_, idx)) = self.cut_chapter_rows().into_iter().find(|(r, _)| contains(*r, x, y)) {
                // A chapter is a place: go there.
                let start = self.cut.as_ref().unwrap().chapters[idx].start;
                let end = if self.wrap.is_finite() { (self.wrap - 0.05).max(0.0) } else { f64::MAX };
                self.seek_all(start.min(end), true);
            } else if let Some((row, start, segment_end, _)) = self.cut_detail_rows().into_iter().find(|(r, ..)| contains(*r, x, y)) {
                let (crop, pipeline) = self.segment_edit_buttons(row, start, segment_end);
                if pipeline.is_some_and(|r| contains(r, x, y)) {
                    self.open_pipeline_for_range(start, segment_end);
                    return true;
                }
                if self.cut_tab == 3 {
                    self.cut_picks.clear();
                    if self.cut.as_ref().unwrap().segments().iter().any(|s| s.start == start && !s.cut) {
                        self.cut_picks.push((start, segment_end, false));
                        if crop.is_some_and(|button| contains(button, x, y)) {
                            // The editor seeks this frame when it opens.
                            if self.t < start || self.t >= segment_end { self.t = start; }
                            self.begin_editor(true, None);
                            return true;
                        }
                    }
                }
                let end = if self.wrap.is_finite() { (self.wrap - 0.05).max(0.0) } else { f64::MAX };
                self.seek_all(start.min(end), true);
            }
            return true;
        }
        false
    }

    /// The pointer is anywhere on the scrub panel — toolbar, ruler, gutter,
    /// lanes, the gaps between them — not just over a clip. Wheel and pinch
    /// zoom the track from all of it.
    fn cut_over_panel(&self) -> bool {
        let l = self.workspace();
        self.cursor_inside && (contains(l.timeline, self.cursor.0, self.cursor.1) || contains(l.transport, self.cursor.0, self.cursor.1))
    }

    /// The start-of-clip thumbnails: (key = start in ms, segment, rect). The
    /// poster fills the leading shaded area, underneath the trim grips, or
    /// sticks to the visible left edge while the start is scrolled away.
    fn build_frame_detail(&self, items: &mut Vec<Item>, column: RectPx) {
        let cut = self.cut.as_ref().unwrap();
        let v = self.cut_lanes().video;
        let x_of = |t: f64| v.x + ((cut.pos(t) - cut.t0) * cut.pps) as f32;
        items.push(Item::Rect(RectItem::new(v, hex_color(0x0d0f10))));
        let selected: &[(f64, f64, bool)] = if self.cut_gop { &self.cut_picks } else { &[] };
        let (from, to) = (cut.source(cut.t0), cut.source(cut.t0 + cut.span(v.w)));
        let lo = cut.keys.partition_point(|t| *t < from).saturating_sub(1);
        let hi = cut.keys.partition_point(|t| *t < to);
        for i in lo..hi {
            let a = cut.keys[i];
            let b = cut.keys.get(i+1).copied().unwrap_or(cut.duration);
            let left = x_of(a).max(v.x);
            let right = x_of(b).min(v.x+v.w);
            if right <= left { continue; }
            let on = selected.iter().any(|(s,e,_)| (s-a).abs()<1e-6 && (e-b).abs()<1e-6);
            let r = RectPx { x: left, y:v.y, w:right-left, h:v.h };
            items.push(Item::Rect(RectItem { radius:8.0, ..RectItem::new(r, hex_color(if on {0x202326} else {0x111313})) }));
            ui_label(items, left+8.0, v.y+11.0, 11.0, hex_color(if on {0xeeeeee} else {0x969da5}),
                format!("GOP {:02}{}", i+1, if on {"  ·  SELECTED"} else {""}), Align::Left, (r.w-16.0).max(0.0));
        }
        let info = &self.videos[self.active].info;
        let aspect = info.width.max(1) as f32 / info.height.max(1) as f32;
        for (index, _, kind, key, r) in self.frame_tiles() {
            let color = frame_color(kind,key);
            items.push(Item::Rect(RectItem { radius:8.0, border_w:3.0, border_color:color, ..RectItem::new(r,color) }));
            let ink = hex_color(0x1b1f22);
            let small = r.w < 120.0;
            let icon = if key { 0 } else { match kind { 'I'=>1, 'P'=>2, 'B'=>3, _=>0 } };
            // Match the Figma identity row: its icon box, label gap and inset.
            let (icon_x, icon_y, label_x) = match icon {
                0 => (3.0, 3.0, 25.0), 1 => (3.0, 1.5, 27.0),
                2 => (7.5, 2.0, 29.5), _ => (7.5, 3.0, 36.5),
            };
            if key || matches!(kind, 'I'|'P'|'B') {
                items.push(Item::FrameIcon { x:r.x+icon_x, y:r.y+icon_y, index:icon });
            }
            items.push(Item::Text(TextItem { header:true, valign:VAlign::Middle, tracking:1.4, max_width:Some((r.w-label_x-8.0).max(0.0)),
                ..TextItem::new(r.x+label_x,r.y+13.0,15.0,ink,if key {"KEY".into()} else {kind.to_string()}) }));
            if !small {
                items.push(Item::Text(TextItem { header:true, align:Align::Right,valign:VAlign::Middle,tracking:1.4,max_width:Some(r.w*0.45),
                    ..TextItem::new(r.x+r.w-7.0,r.y+13.0,15.0,ink,format!("{index:03}")) }));
            }
            let box_r = RectPx {x:r.x+3.0,y:r.y+23.0,w:(r.w-6.0).max(1.0),h:r.h-26.0};
            items.push(Item::Rect(RectItem {radius:7.0,..RectItem::new(box_r,hex_color(0x1b1f22))}));
            let w = box_r.w.min(box_r.h*aspect);
            let h = w/aspect;
            let image_r=RectPx{x:box_r.x+(box_r.w-w)/2.0,y:box_r.y+(box_r.h-h)/2.0,w,h};
            let tk = self.frame_thumb_key(index,key);
            if let Some(slot)=self.cut_thumb.slot_of(tk) {
                items.push(Item::Thumb {r:image_r,slot,radius:7.0,alpha:1.0,cover:false,clip_poster:false});
            } else {
                ui_label(items,box_r.x+box_r.w/2.0,box_r.y+box_r.h/2.0,10.0,hex_color(0x969da5),
                    if self.cut_thumb.failed.contains(&tk) {"Unavailable"} else {"…"},Align::Center,box_r.w);
            }
        }
        for (a,b,_) in selected.iter().copied() {
            let left=x_of(a).max(v.x);let right=x_of(b).min(v.x+v.w);
            if right>left {items.push(Item::Rect(RectItem{radius:8.0,border_w:2.0,border_color:hex_color(0xeeeeee),
                ..RectItem::new(RectPx{x:left,y:v.y,w:right-left,h:v.h},[0.0;4])}));}
        }
        if let Some(b)=self.cut_band_rect() {
            items.push(Item::Rect(RectItem::new(b,[ACCENT[0],ACCENT[1],ACCENT[2],0.18])));
            items.push(Item::Rect(RectItem{border_w:1.0,border_color:ACCENT,..RectItem::new(b,[0.0;4])}));
        }
        items.push(Item::Clip(Some(column)));
        let keys=self.cut_lanes().keys;
        let r=RectPx{x:v.x,y:keys.y+keys.h+3.0,w:v.w,h:36.0};
        items.push(Item::Rect(RectItem{radius:6.0,..RectItem::new(r,hex_color(0x1b1f22))}));
        let label=if selected.len()>1 {
            let total:f64=selected.iter().map(|(a,b,_)| b-a).sum();
            format!("{} GOPs selected  ·  {:.2} s  ·  Use Delete to remove them", selected.len(), total)
        } else if let Some((a,b,_))=selected.last().copied() {
            let n=cut.keys.partition_point(|t| *t<=a);
            let lo=cut.frame_info.partition_point(|f| f.pts<a);
            let hi=cut.frame_info.partition_point(|f| f.pts<b);
            let frames=&cut.frame_info[lo..hi];
            format!("GOP {n:02}  ·  {} frames  ·  {} I / {} P / {} B  ·  {} – {}", frames.len(),
                frames.iter().filter(|f| f.kind=='I').count(),frames.iter().filter(|f| f.kind=='P').count(),frames.iter().filter(|f| f.kind=='B').count(),fmt_tc(a,self.fps),fmt_tc(b,self.fps))
        } else {"Select a frame to select its GOP · Scroll horizontally to pan".into()};
        ui_label(items,r.x+10.0,r.y+18.0,11.0,hex_color(0xeeeeee),label,Align::Left,r.w-20.0);
        let modes=self.frame_mode_rects();
        // Outside the time-column scissor, but still within the timeline panel.
        items.push(Item::Clip(Some(self.workspace().timeline)));
        ui_label(items,modes[1].x+modes[1].w+16.0,modes[0].y+14.0,11.0,hex_color(0x969da5),
            if self.frame_changes {"Changes vs previous decoded frame · white = unchanged"} else {"Complete decoded frames"},Align::Left,(v.w-300.0).max(0.0));
        if cut.zoom_fraction(v.w)>0.999 {ui_label(items,v.x+v.w-6.0,modes[0].y+14.0,10.0,hex_color(0x969da5),"MAX DETAIL",Align::Right,90.0);}
        items.push(Item::Clip(Some(column)));
    }

    /// The start-of-clip thumbnails: (key = start in ms, segment, rect).
    /// The poster fills the leading shaded area, underneath the trim grips, or
    /// sticks to the visible left edge while the start is scrolled away.
    fn cut_thumb_rects(&self) -> Vec<(i64, crate::cut::Segment, RectPx)> {
        let Some(cut) = self.cut.as_ref().filter(|_| self.cut_mode) else { return Vec::new() };
        if !self.cut_posters || self.frame_markers_visible() || self.frame_detail() { return Vec::new(); }
        let v = self.cut_lanes().video;
        let (t0, pps) = (cut.t0, cut.pps.max(1e-6));
        let x_of = |t: f64| v.x + ((cut.pos(t) - t0) * pps) as f32;
        let h = v.h - 2.0;
        let w = (h * 16.0 / 9.0).round();
        cut.segments().into_iter().filter(|g| !g.cut).filter_map(|g| {
            let (l, r) = (x_of(g.start) + 1.0, x_of(g.end) - 1.0);
            let x = (l + 1.0).max(v.x);
            let w = w.min(r - 1.0 - x);
            if x >= v.x + v.w || w < 1.0 { return None; }
            Some(((g.start * 1000.0).round() as i64, g, RectPx { x, y: v.y + 1.0, w, h }))
        }).collect()
    }

    fn cut_thumb_hover(&self, rects: &[(i64, crate::cut::Segment, RectPx)]) -> Option<i64> {
        if !self.cursor_inside || !self.show_ui || !matches!(self.cut_drag, None | Some(CutDrag::Scrub)) { return None; }
        rects.iter().find(|(_, _, r)| contains(*r, self.cursor.0, self.cursor.1)).map(|(k, ..)| *k)
    }

    /// Fetch posters (clips on the picture lane, chapter cards), and play
    /// the hovered clip's.
    fn tick_cut_thumbs(&mut self, dt: f32) {
        if !self.cut_mode || self.cut.is_none() || self.videos.is_empty() {
            self.cut_thumb.play = None;
            self.cut_thumb.hover = None;
            return;
        }
        let info = self.videos[self.active].info.clone();
        if self.cut_thumb.path.as_ref() != Some(&info.path) {
            self.cut_thumb.reset();
            self.cut_thumb.path = Some(info.path.clone());
        }
        let rects = self.cut_thumb_rects();
        // Posters wanted on screen, as (key, at): the clips on the picture
        // lane, then the chapter cards while the inspector shows them.
        let mut wants: Vec<(i64, f64)> = rects.iter().map(|(k, g, _)| (*k, g.start)).collect();
        if self.cut_thumbs {
            let cut = self.cut.as_ref().unwrap();
            for (_, idx) in self.cut_chapter_rows() {
                let at = cut.chapters[idx].start;
                let key = (at * 1000.0).round() as i64;
                if !wants.iter().any(|w| w.0 == key) { wants.push((key, at)); }
            }
        }
        let tiles = self.frame_tiles();
        for &(index, at, _, key, _) in &tiles { wants.push((self.frame_thumb_key(index, key), at)); }
        let wanted = |key: i64| wants.iter().any(|w| w.0 == key);
        while let Ok((path, key, result)) = self.cut_thumb.rx.try_recv() {
            self.cut_thumb.pending.retain(|k| *k != key);
            if Some(&path) != self.cut_thumb.path.as_ref() { continue; }
            let rgba = match result {
                Ok(rgba) => rgba,
                Err(e) => { log::info!("cut thumbnail {key}ms: {e}"); self.cut_thumb.failed.push(key); continue; }
            };
            let slot = if self.cut_thumb.cells.len() < recent::ATLAS {
                self.cut_thumb.cells.push(ThumbCell { key, rgba: rgba.clone() });
                self.cut_thumb.cells.len() - 1
            } else if let Some(i) = self.cut_thumb.cells.iter().position(|c| !wanted(c.key)) {
                if self.cut_thumb.play.as_ref().is_some_and(|p| p.slot == i) { self.cut_thumb.play = None; }
                self.cut_thumb.cells[i] = ThumbCell { key, rgba: rgba.clone() };
                i
            } else { continue };
            self.cut_thumb.uploads.push(ThumbUpload { slot, buf: rgba });
        }
        // Attention owns the decoder (switchblade's preview-lane rule): a thumbnail decode
        // started while the shown clip is landing a seek competes with it for VideoToolbox
        // and memory bandwidth, so new jobs wait until the seek has landed.
        let seeking = self.queued_seek.is_some() || self.seek_in_flight();
        for &(key, at) in &wants {
            let cb = &self.cut_thumb;
            if seeking || cb.pending.len() >= 2 { break; }
            let room = cb.cells.len() + cb.pending.len() < recent::ATLAS || cb.cells.iter().any(|c| !wanted(c.key));
            if cb.slot_of(key).is_some() || cb.pending.contains(&key) || cb.failed.contains(&key) || !room { continue; }
            self.cut_thumb.pending.push(key);
            let (tx, path) = (self.cut_thumb.tx.clone(), info.path.clone());
            let previous = if key < 0 && (-1-key) % 2 == 1 {
                let i = ((-1-key) / 2) as usize;
                i.checked_sub(1).and_then(|p| self.cut.as_ref().unwrap().frames.get(p).copied())
            } else { None };
            let spawn = std::thread::Builder::new().name("cut-thumb".into()).spawn(move || {
                let result = if key < 0 { recent::timeline_frame(&path, at, previous) } else { recent::frame(&path, at) }
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send((path, key, result));
            });
            if spawn.is_err() { self.cut_thumb.pending.retain(|k| *k != key); self.cut_thumb.failed.push(key); }
        }
        let hover = self.cut_thumb_hover(&rects);
        self.cut_thumb.hover = hover;
        let want = hover.filter(|k| self.cut_thumb.slot_of(*k).is_some());
        if self.cut_thumb.play.as_ref().map(|p| p.key) != want {
            if let Some(p) = self.cut_thumb.play.take() { self.cut_thumb.restore(p.slot); }
            if let (Some(key), true) = (want, !self.hidden) {
                let g = rects.iter().find(|r| r.0 == key).map(|r| r.1.clone());
                let slot = self.cut_thumb.slot_of(key);
                if let (Some(g), Some(slot)) = (g, slot) {
                    let h = ((recent::THUMB_W as f64 * info.height as f64 / info.width.max(1) as f64).round() as u32).max(2);
                    if let Some(player) = Player::spawn(&info.path, recent::THUMB_W, h, crate::probe::vt_accel(&info.codec), info.rotation, crate::player::SMALL_CACHE) {
                        player.seek(g.start, true);
                        self.cut_thumb.play = Some(ThumbPlay { key, slot, player, start: g.start, end: g.end, fps: info.fps.max(1.0), t: g.start });
                    }
                }
            }
        }
        let mut stopped = None;
        if let Some(p) = &mut self.cut_thumb.play {
            if p.player.failed() {
                stopped = Some(p.slot);
            } else {
                p.t += dt as f64;
                if p.t >= p.end - 0.5 / p.fps {
                    p.player.seek(p.start, true);
                    p.t = p.start;
                }
                if let Some((_, buf)) = p.player.take_upto(p.t + 1e-6) {
                    let cell = fit_cell(&buf, p.player.w, p.player.h);
                    self.cut_thumb.uploads.push(ThumbUpload { slot: p.slot, buf: cell });
                }
            }
        }
        if let Some(slot) = stopped {
            self.cut_thumb.play = None;
            self.cut_thumb.restore(slot);
        }
    }

    /// The kept picture clip under the pointer.
    /// Ease each clip's hover lift toward its target: a quick rise under the
    /// pointer, a slower fall after it leaves. Settled zeros are dropped.
    fn tick_cut_hot(&mut self, dt: f32) {
        const RISE: f32 = 0.06;
        const FALL: f32 = 0.14;
        let target = if self.cut_mode && self.show_ui && self.cursor_inside && matches!(self.cut_drag, None | Some(CutDrag::Scrub)) {
            self.cut_clip_at(self.cursor.0, self.cursor.1).map(|(g, snd)| ((g.start * 1000.0).round() as i64, snd))
        } else {
            None
        };
        if let Some((key, snd)) = target && !self.cut_hot.iter().any(|h| h.0 == key && h.1 == snd) {
            self.cut_hot.push((key, snd, 0.0));
        }
        for h in &mut self.cut_hot {
            let on = target == Some((h.0, h.1));
            h.2 = if on { (h.2 + dt / RISE).min(1.0) } else { (h.2 - dt / FALL).max(0.0) };
        }
        self.cut_hot.retain(|h| h.2 > 0.0 || target == Some((h.0, h.1)));
    }

    fn cut_hot_animating(&self) -> bool {
        let target = if self.cut_mode && self.show_ui && self.cursor_inside && matches!(self.cut_drag, None | Some(CutDrag::Scrub)) {
            self.cut_clip_at(self.cursor.0, self.cursor.1).map(|(g, snd)| ((g.start * 1000.0).round() as i64, snd))
        } else {
            None
        };
        self.cut_hot.iter().any(|h| if target == Some((h.0, h.1)) { h.2 < 1.0 } else { h.2 > 0.0 })
    }

    /// The eased hover lift (0..1) of a kept clip.
    fn cut_hot_level(&self, start: f64, snd: bool) -> f32 {
        let key = (start * 1000.0).round() as i64;
        self.cut_hot.iter().find(|h| h.0 == key && h.1 == snd).map_or(0.0, |h| h.2)
    }

    fn cut_clip_at(&self, x: f32, y: f32) -> Option<(crate::cut::Segment, bool)> {
        let lanes = self.cut_lanes();
        let cut = self.cut.as_ref()?;
        // No sound lane is drawn once the audio read found nothing.
        let sound = lanes.audio.filter(|_| !(cut.wave.is_empty() && !cut.reading_wave()));
        let audio = match (y, sound) {
            (y, _) if y >= lanes.video.y && y < lanes.video.y + lanes.video.h => false,
            (y, Some(a)) if y >= a.y && y < a.y + a.h => true,
            _ => return None,
        };
        if x < lanes.video.x || x >= lanes.video.x + lanes.video.w { return None; }
        let at = self.cut_time_at(x);
        cut.segments().into_iter().find(|g| !g.cut && at >= g.start && at < g.end).map(|g| (g, audio))
    }

    /// The picked clips as the ranges `Cut::join` takes, when they can be
    /// joined: two or more kept pieces (the same range picked on the picture
    /// and the sound row is one piece) running back to back. GOP picks are
    /// not clips. None = Join is dead.
    fn join_picks(&self) -> Option<Vec<(f64, f64)>> {
        if self.cut_gop { return None; }
        let mut ranges: Vec<(f64, f64)> = Vec::new();
        for (a, b, _) in &self.cut_picks {
            if !ranges.iter().any(|r| (r.0 - a).abs() < 1e-6 && (r.1 - b).abs() < 1e-6) { ranges.push((*a, *b)); }
        }
        self.cut.as_ref()?.joinable(&ranges).map(|_| ranges)
    }

    fn same_pick(a: (f64, f64, bool), b: (f64, f64, bool)) -> bool {
        a.2 == b.2 && (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3
    }

    /// The chapter whose flag is under the pointer on the chapter row: the
    /// flag hangs right of its start, and a later flag (drawn on top) wins.
    fn cut_flag_at(&self, x: f32, y: f32) -> Option<usize> {
        let lanes = self.cut_lanes();
        let row = lanes.chapters?;
        let v = lanes.video;
        let cut = self.cut.as_ref()?;
        if x < v.x || x >= v.x + v.w || y < row.y || y >= row.y + row.h { return None; }
        cut.chapters.iter().rposition(|c| {
            let fx = v.x + ((cut.pos(c.start) - cut.t0) * cut.pps) as f32;
            cut.skip(c.start).is_none() && x >= fx - 2.0 && x < fx + 26.0
        })
    }

    fn cut_near_playhead(&self, x: f32, y: f32) -> bool {
        let Some(rows) = self.cut_band_rows() else { return false };
        let Some(cut) = &self.cut else { return false };
        let px = rows.x + ((cut.pos(self.t) - cut.t0) * cut.pps) as f32;
        contains(rows, x, y) && px >= rows.x && px <= rows.x + rows.w
            && (x - px).abs() <= PLAYHEAD_GRAB
    }

    /// The block a rubber band can start on and sweep: the chapter row
    /// (when there is one) down to the foot of the keyframe row, across the
    /// lanes' width — a fitted clip fills its own row, so the chapter, sound,
    /// caption and keyframe rows are where a band usually begins. The ruler
    /// above stays a scrub. None without a timeline, or before the first
    /// draw fitted it (no scale = no time under the pointer).
    fn cut_band_rows(&self) -> Option<RectPx> {
        let lanes = self.cut_lanes();
        self.cut.as_ref().filter(|c| c.pps > 0.0)?;
        let top = lanes.chapters.map_or(lanes.video.y, |c| c.y);
        let bottom = lanes.keys.y + lanes.keys.h;
        Some(RectPx { x: lanes.video.x, y: top, w: lanes.video.w, h: bottom - top })
    }

    /// The band's rectangle while one is being dragged, clamped to the rows
    /// it sweeps; None once it is still too small to count as a drag.
    fn cut_band_rect(&self) -> Option<RectPx> {
        let Some(CutDrag::Band { x0, y0, .. }) = self.cut_drag else { return None };
        let rows = self.cut_band_rows()?;
        let (x1, y1) = self.cursor;
        if (x1 - x0).abs() < BAND_MIN && (y1 - y0).abs() < BAND_MIN { return None; }
        let (l, r) = (x0.min(x1).max(rows.x), x0.max(x1).min(rows.x + rows.w));
        let (t, b) = (y0.min(y1).max(rows.y), y0.max(y1).min(rows.y + rows.h));
        Some(RectPx { x: l, y: t, w: (r - l).max(0.0), h: (b - t).max(0.0) })
    }

    /// Re-pick from the band: every kept clip (or GOP, in frame detail)
    /// whose rect the band touches, on each row it crosses.
    fn cut_band_pick(&mut self) {
        let Some(CutDrag::Band { add, .. }) = self.cut_drag else { return };
        let Some(band) = self.cut_band_rect() else {
            self.cut_picks = self.cut_band_base.clone();
            return;
        };
        let lanes = self.cut_lanes();
        let Some(cut) = self.cut.as_ref() else { return };
        let sound = lanes.audio.filter(|_| !(cut.wave.is_empty() && !cut.reading_wave()));
        let (t0, t1) = (self.cut_time_at(band.x), self.cut_time_at(band.x + band.w));
        let crosses = |row: RectPx| band.y < row.y + row.h && band.y + band.h > row.y;
        let gop = self.frame_detail();
        let segs = cut.segments();
        let mut hits: Vec<(f64, f64, bool)> = Vec::new();
        for (row, audio) in [(Some(lanes.video), false), (sound, true)] {
            let Some(row) = row else { continue };
            if !crosses(row) { continue; }
            if gop && !audio {
                let lo = cut.keys.partition_point(|k| *k <= t0).saturating_sub(1);
                for i in lo..cut.keys.len() {
                    let a = cut.keys[i];
                    let b = cut.keys.get(i + 1).copied().unwrap_or(cut.duration);
                    if a >= t1 { break; }
                    if b > t0 && a < t1 && !segs.iter().any(|s| s.cut && s.start <= a + 1e-6 && s.end >= b - 1e-6) {
                        hits.push((a, b, false));
                    }
                }
            } else {
                for g in segs.iter().filter(|g| !g.cut && g.end > t0 && g.start < t1) {
                    hits.push((g.start, g.end, audio));
                }
            }
        }
        let mut picks = if add && gop == self.cut_gop { self.cut_band_base.clone() } else { Vec::new() };
        for h in hits {
            if !picks.iter().any(|p| Self::same_pick(*p, h)) { picks.push(h); }
        }
        self.cut_gop = gop;
        self.cut_picks = picks;
    }

    fn cut_drag_to(&mut self, x: f32) {
        let lane = self.cut_lanes().video;
        let zoom = self.cut_zoom_bar();
        let scrub_target = self.cut_scrub_target(x);
        let playhead = self.t;
        let grab = self.cut_edge_grab;
        let Some(cut) = self.cut.as_mut() else { return };
        // An edge is dragged by distance, not to the time under the pointer:
        // the lanes close up as the trim is made, so that time moves with it.
        let at = grab.1 + ((x - grab.0) as f64) / cut.pps.max(1e-6);
        let end = (cut.duration.min(self.wrap) - 0.05).max(0.0);
        match self.cut_drag {
            Some(CutDrag::Scrub) => {
                match self.cut_scrub_press {
                    Some(x0) if (x - x0).abs() < CUT_SCRUB_SLOP => return,
                    Some(_) => self.cut_scrub_press = Some(f32::NEG_INFINITY),
                    None => self.cut_scrub_press = Some(x),
                }
                let target = scrub_target;
                if (target - self.t).abs() > 1e-9 { self.seek_all(target, true); }
                self.adopt_seek = false;
            },
            Some(CutDrag::Edge(edge)) => {
                // The canvas follows the edge, so the trim is made by eye: a
                // clip's left edge shows its first frame, and a right edge
                // (removed material or the clip's end follows) its LAST one,
                // the frame before the boundary, whose pts the clock adopts.
                let now = cut.move_edge(edge, at);
                self.cut_drag = Some(CutDrag::Edge(now));
                let right = now > 1e-6 && (cut.skip(now).is_some() || now >= cut.duration - 1e-6);
                if right {
                    let last = (now - 1.0 / self.fps.max(1.0) - 1e-4).max(0.0);
                    self.seek_all(last.min(end), true);
                } else {
                    self.seek_all(now.min(end), true);
                    self.adopt_seek = false;
                }
            }
            Some(CutDrag::Zoom) => {
                // About the playhead when it is on screen, the middle if not.
                let px = ((cut.pos(playhead) - cut.t0) * cut.pps) as f32;
                let anchor = if px >= 0.0 && px <= lane.w { px } else { lane.w / 2.0 };
                cut.set_zoom_fraction(((x - zoom.x) / zoom.w).clamp(0.0, 1.0) as f64, anchor, lane.w);
            }
            Some(CutDrag::Band { .. }) => self.cut_band_pick(),
            None => {}
        }
    }

    /// The inspector's geometry, shared by drawing and hit testing: icon
    /// tabs, the chip strip, the count row with the list / thumbnails
    /// toggle, the body, and a footer holding the result.
    fn cut_side(&self) -> CutSide {
        let s = self.workspace().side;
        let (x0, w) = (s.x + 16.0, s.w - 32.0);
        // No clip header here: the Sources rail already shows the clip in
        // timeline mode, so the icon tabs start at the top.
        let tabs = RectPx { x: x0, y: s.y + 16.0, w, h: 30.0 };
        let half = (w - 4.0) / 4.0;
        let tab = [0, 1, 2, 3].map(|i| RectPx { x: x0 + 2.0 + i as f32 * half, y: tabs.y + 2.0, w: half, h: tabs.h - 4.0 });
        let count_y = tabs.y + tabs.h + 18.0;
        let toggle = RectPx { x: x0 + w - 58.0, y: count_y, w: 58.0, h: 26.0 };
        let add_btn = RectPx { x: toggle.x - 36.0, y: toggle.y + 1.0, w: 26.0, h: 24.0 };
        let list_btn = RectPx { x: toggle.x + 2.0, y: toggle.y + 2.0, w: 26.0, h: 22.0 };
        let grid_btn = RectPx { x: toggle.x + 30.0, ..list_btn };
        let footer_y = s.y + s.h - 56.0;
        let warning = self.cut.as_ref().and_then(|c| c.warning()).map(|w| wrap_text(&w, 38)).unwrap_or_default();
        let warning_h = if warning.is_empty() { 0.0 } else { 16.0 + warning.len() as f32 * 15.0 };
        let warning_y = footer_y - 10.0 - warning_h;
        let body_top = if self.cut_tab == 0 { count_y + 24.0 + 10.0 } else { tabs.y + tabs.h + 16.0 };
        let body_bottom = if warning.is_empty() { footer_y - 10.0 } else { warning_y - 8.0 };
        CutSide { tabs, tab, count_y, toggle, add_btn, list_btn, grid_btn, footer_y, warning, warning_y, warning_h,
            body: RectPx { x: x0, y: body_top, w, h: (body_bottom - body_top).max(0.0) } }
    }

    /// The chapter list's paging: `(fit, step)` — how many entries the body
    /// holds and how many one wheel row moves (a row of two cards, or one).
    fn chapter_page(&self) -> (usize, usize) {
        let body = self.cut_side().body;
        if self.cut_thumbs {
            let rows = ((body.h + 8.0) / (CHAPTER_CARD_H + 8.0)).floor().max(0.0) as usize;
            (rows * 2, 2)
        } else {
            (((body.h + 6.0) / CHAPTER_ROW_PITCH).floor().max(0.0) as usize, 1)
        }
    }

    /// The first entry on the page: `chapter_first`, clamped so the page
    /// is full and starts on a row.
    fn chapter_first_shown(&self) -> usize {
        let n = self.cut.as_ref().map_or(0, |c| c.chapters.len());
        let (fit, step) = self.chapter_page();
        let last = n.saturating_sub(fit).div_ceil(step) * step;
        (self.chapter_first.min(last) / step) * step
    }

    /// The chapter the playhead is in.
    fn chapter_current(&self) -> Option<usize> {
        self.cut.as_ref()?.chapters.iter().rposition(|c| c.start <= self.t + 1e-6)
    }

    /// When the current chapter changes and is off the page, bring it to
    /// the middle. Otherwise the page stays where the wheel left it.
    fn keep_chapter_visible(&mut self) {
        if !self.cut_mode { return; }
        let current = self.chapter_current();
        if current == self.chapter_seen { return; }
        self.chapter_seen = current;
        let Some(cur) = current else { return };
        let (fit, _) = self.chapter_page();
        let first = self.chapter_first_shown();
        if fit > 0 && (cur < first || cur >= first + fit) {
            self.chapter_first = cur.saturating_sub(fit / 2);
        }
    }

    /// The wheel over the chapter list: a row per 26px of travel (trackpads
    /// send many small deltas, a mouse wheel few large ones).
    fn scroll_chapters(&mut self, dy: f32) {
        self.chapter_wheel -= dy;
        let (_, step) = self.chapter_page();
        let first = self.chapter_first_shown();
        let rows = (self.chapter_wheel / CHAPTER_WHEEL_PX).trunc();
        if rows == 0.0 { return; }
        self.chapter_wheel -= rows * CHAPTER_WHEEL_PX;
        let moved = (rows.abs() as usize) * step;
        self.chapter_first = if rows > 0.0 { first + moved } else { first.saturating_sub(moved) };
        self.chapter_first = self.chapter_first_shown();
    }

    /// Where `+` puts a chapter: the frame on screen (paused, that is the
    /// playhead; playing, the clock can be a part-frame ahead of it).
    fn chapter_here(&self) -> f64 {
        let v = &self.videos[self.active];
        if v.delivered && (v.shown_pts - self.t).abs() < 1.0 { v.shown_pts } else { self.quantize(self.t) }
    }

    /// The chapter rows (or thumbnail cards) on screen, with their chapter
    /// index: the page `chapter_first_shown` names.
    fn cut_chapter_rows(&self) -> Vec<(RectPx, usize)> {
        let Some(cut) = &self.cut else { return Vec::new() };
        let side = self.cut_side();
        if self.workspace().side.w <= 0.0 || self.cut_tab != 0 || cut.chapters.is_empty() { return Vec::new(); }
        let body = side.body;
        let n = cut.chapters.len();
        let (fit, _) = self.chapter_page();
        let first = self.chapter_first_shown();
        // The scroll bar takes a strip on the right when there is one.
        let w = body.w - if n > fit { CHAPTER_BAR_GUTTER } else { 0.0 };
        if self.cut_thumbs {
            let cw = (w - 8.0) / 2.0;
            (first..n.min(first + fit)).enumerate()
                .map(|(i, idx)| (RectPx { x: body.x + (i % 2) as f32 * (cw + 8.0), y: body.y + (i / 2) as f32 * (CHAPTER_CARD_H + 8.0), w: cw, h: CHAPTER_CARD_H }, idx))
                .collect()
        } else {
            (first..n.min(first + fit)).enumerate()
                .map(|(i, idx)| (RectPx { x: body.x, y: body.y + i as f32 * CHAPTER_ROW_PITCH, w, h: 46.0 }, idx))
                .collect()
        }
    }

    /// The chapter list's scroll bar, when it has more than a page:
    /// `(track, thumb)`.
    fn chapter_scrollbar(&self) -> Option<(RectPx, RectPx)> {
        let n = self.cut.as_ref()?.chapters.len();
        let (fit, _) = self.chapter_page();
        if self.cut_tab != 0 || fit == 0 || n <= fit || self.workspace().side.w <= 0.0 { return None; }
        let body = self.cut_side().body;
        let track = RectPx { x: body.x + body.w - 3.0, y: body.y, w: 3.0, h: body.h };
        let h = (track.h * fit as f32 / n as f32).max(16.0);
        let first = self.chapter_first_shown();
        let span = n.saturating_sub(fit).max(1) as f32;
        let y = track.y + (track.h - h) * (first.min(n - fit) as f32 / span);
        Some((track, RectPx { y, h, ..track }))
    }

    fn segment_edit_buttons(&self, row: RectPx, start: f64, end: f64) -> (Option<RectPx>, Option<RectPx>) {
        let Some(cut) = self.cut.as_ref().filter(|_| self.cut_tab == 3) else { return (None, None); };
        let mid = (start + end) / 2.;
        if cut.cuts().iter().any(|&(a, b)| mid >= a && mid < b) { return (None, None); }
        let right = RectPx { x: row.x + row.w - 34., y: row.y + (row.h - 28.) / 2., w: 28., h: 28. };
        let pipeline = (!cut.pipeline_at(mid).is_empty()).then_some(right);
        let crop_x = pipeline.map_or(row.x + row.w - 31., |button| button.x - 30.);
        let crop = cut.crop_at(mid).map(|_| RectPx { x: crop_x, ..right });
        (crop, pipeline)
    }

    /// Subtitle and segment lists share their drawing and seek targets.
    fn cut_detail_rows(&self) -> Vec<(RectPx, f64, f64, String)> {
        let Some(cut) = &self.cut else { return Vec::new() };
        let entries: Vec<_> = match self.cut_tab {
            2 => cut.cues.iter().map(|c| (c.start, c.end, c.text.replace('\n', " "))).collect(),
            3 => cut.segments().iter().map(|g| (g.start, g.end, format!("{} {}", if g.cut { "Cut" } else { "Keep" }, g.number))).collect(),
            _ => return Vec::new(),
        };
        let body = self.cut_side().body;
        let fit = ((body.h - 28.0).max(0.0) / 52.0).floor() as usize;
        let current = entries.iter().rposition(|(start, ..)| *start <= self.t).unwrap_or(0);
        let first = current.saturating_sub(fit / 2).min(entries.len().saturating_sub(fit));
        entries.into_iter().skip(first).take(fit).enumerate().map(|(i, (start, end, title))| {
            (RectPx { x: body.x, y: body.y + 28.0 + i as f32 * 52.0, w: body.w, h: 46.0 }, start, end, title)
        }).collect()
    }

    /// What the frame under the playhead is, on the footage: keyframe or
    /// not, its number, and the keyframes either side.
    fn build_cut_chips(&self, items: &mut Vec<Item>, canvas: Canvas) {
        let Some(cut) = &self.cut else { return };
        let shown_time = self.split_preview.as_ref().filter(|p| p.shown).map_or(self.t, |p| p.shown_pts);
        let image = self.content_rect(self.active);
        if !cut.keys.is_empty() {
            let on = cut.on_key(shown_time, 1.0 / self.fps);
            canvas.ribbon(items, image, 0, if on { "I · KEY" } else { "between keys" },
                hex_color(if on { FRAME_KEY } else { CUT_BG }), hex_color(if on { CUT_AMBER_INK } else { CUT_INK }));
        }
        if let Some((i, chapter)) = cut.chapters.iter().enumerate().rfind(|(_, c)| c.start <= shown_time + 1e-6) {
            canvas.ribbon(items, image, 1, format!("{:02} {}", i+1, chapter.title), hex_color(CUT_CHAPTER_TAG), hex_color(0xffffff));
        }
    }

    /// Only unoccupied header background behaves like a native titlebar.
    /// Keep the entire tab housing (including gaps) and action buttons interactive.
    pub fn titlebar_background(&self, x: f32, y: f32) -> bool {
        if self.dropdown_open() || self.fullscreen || !self.show_ui || !(78.0..self.vp.0).contains(&x)
            || !(0.0..HEADER_H).contains(&y) { return false; }
        !self.ready() || (!contains(self.header_tabs(), x, y)
            && !self.header_controls().iter().any(|c| c.contains(x,y)))
    }

    pub fn native_header_controls(&self) -> Vec<RectPx> {
        if !self.show_ui || !self.ready() { return Vec::new(); }
        let mut rects = vec![self.header_tabs()];
        rects.extend(self.header_controls().into_iter().map(|c| c.r));
        rects
    }

    fn header_tabs(&self) -> RectPx { self.mode_selector().rect }

    fn build_header(&self, items: &mut Vec<Item>) {
        use figleaf::{Rect, Shape};
        let style = HeaderStyle::get(self.header_theme);
        items.push(Item::Shape(Shape::rect(Rect::new(0., 0., self.vp.0, HEADER_H)).fill(hex_color(style.panel))));
        items.push(Item::Shape(Shape::rect(Rect::new(0., HEADER_H - 1., self.vp.0, 1.)).fill(mix(style.panel, 0, 0.2))));
        let can_hover = self.cursor_inside && !self.dropdown_open();
        self.mode_selector().draw(items, self.cursor, can_hover, self.processors.preview_progress(), style);
        for (r, image) in [(self.sidebar_toggle(), &style.sidebar), (self.theme_toggle(), &style.theme), (self.inspector_toggle(), &style.inspector)] {
            let button = Shape::rect(Rect::new(r.x, r.y, r.w, r.h));
            items.push(Item::Shape(button.paint(figleaf::Paint::Image(figleaf::ImagePaint::new(image.clone())))));
        }
    }

    fn build_cut_hud(&self, items: &mut Vec<Item>, vp: (f32, f32)) -> std::ops::Range<usize> {
        let l = self.workspace();
        let cut = self.cut.as_ref().unwrap();
        let rule = mix(0x050506, 0xffffff, 0.06);
        // Opaque shell surfaces, as in Input.
        // Figma 612:5851: the header, the rail and the inspector are one
        // black ground with no hairlines between them or under the header.
        let black = hex_color(0x000000);
        items.push(Item::Rect(RectItem::new(l.side, black)));
        items.push(Item::Rect(RectItem::new(RectPx { x: 0.0, y: CUT_HEADER_H, w: l.rail, h: l.transport.y - CUT_HEADER_H }, black)));
        self.build_sources(items);
        self.build_inspector(items);
        // The transport and the lanes are opaque grounds painted AFTER
        // the rail, so nothing the rail overran shows through them.
        items.push(Item::Rect(RectItem::new(l.transport, hex_color(CUT_BAR))));

        // ---- Figma timeline header ----
        let controls = self.controls();
        for control in controls.iter().filter(|c|matches!(c.action,Action::LaunchEditor(_) | Action::OpenPipeline | Action::CopySource | Action::SaveChanges | Action::Export)) {
            let style = match control.action { Action::Export => BarAction::Export, Action::CopySource | Action::SaveChanges => BarAction::Render, Action::OpenPipeline => BarAction::Pipeline, _ => BarAction::Crop };
            ButtonBar::action(items, control.r, style, &control.label,
                self.cursor_inside && contains(control.r,self.cursor.0,self.cursor.1), self.control_dead(&control.action));
        }

        // ---- scrub toolbar: play, the clock, the edit tools, the zoom ----
        let bar = l.transport;
        let cy = bar.y + bar.h / 2.0;
        let x = self.cut_clock_x();
        items.push(Item::Rect(RectItem { radius: 6.0, ..RectItem::new(
            RectPx { x: x - 9.0, y: bar.y + 4.0, w: 148.0, h: 35.0 }, hex_color(0x020202)) }));
        let clock_y = bar.y + 30.5;
        let clock_px = 20.0;
        if self.cut_frames {
            ui_label(items, x, clock_y, clock_px, hex_color(CUT_INK),
                format!("{}", (self.t * self.fps).round() as u64), Align::Left, 123.0);
        } else {
            let tc = fmt_tc(self.t, self.fps);
            let (clock, frames) = tc.split_at(8);
            items.push(Item::Text(TextItem { valign: VAlign::Middle, tracking: -0.2,
                ..TextItem::new(x, clock_y, clock_px, hex_color(CUT_INK), clock) }));
            // Same mono run origin: let the renderer measure the eight advances.
            items.push(Item::Text(TextItem { valign: VAlign::Middle, tracking: -0.2,
                ..TextItem::new(x, clock_y, clock_px, mix(CUT_BAR, 0xffffff, 0.3), format!("        {frames}")) }));
        }
        for (offset, alpha) in [(13.0, 0.2), (238.0, 0.25), (x - bar.x + 157.0, 0.25), (self.cut_snap_rect().x - bar.x - 19.0, 0.25)] {
            items.push(Item::Rect(RectItem::new(RectPx { x: bar.x + offset, y: cy - 10.0, w: 1.0, h: 20.0 }, mix(CUT_BAR, 0xffffff, alpha))));
        }
        if bar.w >= 900.0 {
            let zoom = self.cut_zoom_bar();
            items.push(Item::Rect(RectItem { radius: 1.5, ..RectItem::new(zoom, mix(CUT_BAR, 0xffffff, 0.14)) }));
            let knob = zoom.x + zoom.w * cut.zoom_fraction(self.cut_lanes().video.w) as f32;
            items.push(Item::Rect(RectItem { radius: 5.5, ..RectItem::new(RectPx { x: knob - 5.5, y: cy - 5.5, w: 11.0, h: 11.0 }, hex_color(CUT_INK)) }));
        }

        self.build_cut_inspector(items);
        let start = items.len();
        let ground = if self.header_theme == crate::config::HeaderTheme::Light { 0x3c3a3a } else { CUT_TL };
        items.push(Item::Rect(RectItem::new(l.timeline, hex_color(ground))));
        items.push(Item::Rect(RectItem::new(RectPx { h: 1.0, ..l.timeline }, rule)));
        self.build_cut_timeline(items);
        let timeline = start..items.len();
        for control in &controls {
            if control.r.y < vp.1 - CUT_STATUS_H {
                self.draw_cut_control(items, control);
            }
        }
        if let Some(control) = controls.iter().find(|c| matches!(c.action, Action::Cut(CutAction::SaveProject))) {
            self.draw_disabled_save_tooltip(items, control, false);
        }
        // Icon buttons carry no words, so the hovered one names itself.
        if let Some(c) = controls.iter().find(|c| matches!(c.action, Action::Cut(a) if !matches!(a, CutAction::Undo | CutAction::Export | CutAction::Split | CutAction::Join | CutAction::DeletePicked | CutAction::SaveProject))
            && contains(c.r, self.cursor.0, self.cursor.1) && self.cursor_inside) {
            let text = if c.hint.is_empty() { c.label.clone() } else { format!("{}  ·  {}", c.label, c.hint) };
            let right = c.r.x + c.r.w / 2.0 > vp.0 - 140.0;
            items.push(Item::Text(TextItem { tooltip:true, align: if right { Align::Right } else { Align::Left }, valign: VAlign::Middle,
                bg: Some(TextBg { radius: 5.0, pad_x: 8.0, pad_y: 5.0, ..TextBg::new(hex_color(0x26282b)) }),
                ..TextItem::new(if right { c.r.x + c.r.w - 8.0 } else { c.r.x + 8.0 }, c.r.y - 16.0, 10.5, hex_color(CUT_INK), text) }));
        }
        timeline
    }

    /// One header tab, header button or toolbar icon.
    fn draw_cut_control(&self, items: &mut Vec<Item>, control: &Control) {
        let cut = self.cut.as_ref().unwrap();
        let hovered = contains(control.r, self.cursor.0, self.cursor.1) && self.cursor_inside;
        let r = control.r;
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let Action::Cut(action) = control.action else {
            return;
        };
        let soft = mix(0x050506, 0xffffff, 0.72);
        match action {
            CutAction::TogglePosters => {
                draw_icon(items, Icon::TrackFilm, cx, cy, hex_color(
                    if hovered { 0xd1d1d1 } else if self.cut_posters { 0x626262 } else { 0x383838 }));
            }
            CutAction::FrameChanges(changes) => {
                items.push(Item::Rect(RectItem { radius: 5.0, ..RectItem::new(r,
                    hex_color(if self.frame_changes == changes { 0x343838 } else { 0x1b1f22 })) }));
                ui_label(items, cx, cy, 14.0, if self.frame_changes == changes || hovered { hex_color(CUT_INK) } else { soft },
                    &control.label, Align::Center, r.w);
            }
            CutAction::TimeDisplay(frames) => {
                ui_label(items, r.x, cy, 10.0, if self.cut_frames == frames { hex_color(CUT_INK) } else { mix(CUT_BAR, 0xffffff, 0.3) },
                    &control.label, Align::Left, r.w);
            }
            CutAction::Snap(_) => {
                // Figma 617:8899: the label, then a 32x16 switch at the
                // toolbar's end. On: the selection orange under a white edge,
                // knob right; off: a grey track, knob left.
                let on = cut.snap == Snap::Keyframe;
                let ink = hex_color(if on || hovered { 0xf4f3ed } else { 0xc8c8c8 });
                if r.w > CUT_SNAP_W {
                    ui_label(items, r.x, cy, 12.0, ink, "Snap to Keyframes", Align::Left, r.w - CUT_SWITCH_W - 8.0);
                }
                let track = RectPx { x: r.x + r.w - CUT_SWITCH_W, y: cy - CUT_SWITCH_H / 2.0, w: CUT_SWITCH_W, h: CUT_SWITCH_H };
                items.push(Item::Rect(RectItem { radius: CUT_SWITCH_H / 2.0, border_w: 1.0,
                    border_color: hex_color(if on { 0xffffff } else { 0xdcdcdc }),
                    ..RectItem::new(track, hex_color(if on { SOURCE_RING } else { 0x3a3a3c })) }));
                let d = CUT_SWITCH_H - 4.0;
                let kx = if on { track.x + track.w - 2.0 - d } else { track.x + 2.0 };
                items.push(Item::Rect(RectItem { radius: d / 2.0,
                    ..RectItem::new(RectPx { x: kx, y: track.y + 2.0, w: d, h: d }, hex_color(0xf4f3ed)) }));
            }
            // Only the footer carries Split now.
            CutAction::Split => draw_cut_footer_button(items, r, &control.label, control.hint, true, hovered, false),
            CutAction::SaveProject => {
                let dead = self.control_dead(&control.action);
                draw_cut_footer_button(items, r, &control.label, control.hint, false, hovered && !dead, dead);
            }
            CutAction::DeletePicked => {
                let dead = self.cut_picks.is_empty();
                draw_cut_footer_button(items, r, &control.label, control.hint, false, hovered && !dead, dead);
            }
            CutAction::Join => {
                let dead = self.join_picks().is_none();
                draw_cut_footer_button(items, r, &control.label, control.hint, false, hovered && !dead, dead);
            }
            CutAction::EncodeAll => {
                let disabled = cut.encoding() || cut.scanning() || cut.exporting() || cut.pending_gops().is_empty();
                draw_cut_footer_button(items, r, &control.label, control.hint, false, hovered && !disabled, disabled);
            }
            CutAction::Encode(_) => {
                let disabled = cut.encoding() || cut.scanning() || cut.exporting() || cut.pending_gops().is_empty();
                items.push(Item::Rect(RectItem { radius: 6.0, ..RectItem::new(r,
                    hex_color(if disabled { 0x302839 } else if hovered { 0xd2b4ff } else { 0xb68aff })) }));
                ui_label(items, cx, cy, 10.5, hex_color(if disabled { 0x8c7e9c } else { 0x28133f }), &control.label, Align::Center, r.w - 6.0);
            }
            CutAction::Export => unreachable!("Export is the footer's `Action::Export`"),
            CutAction::Undo => {
                let dead = !cut.can_undo();
                items.push(Item::Rect(RectItem { radius: 7.0, border_w: 1.0,
                    border_color: mix(0x050506, 0xffffff, if hovered && !dead { 0.3 } else { 0.14 }),
                    ..RectItem::new(r, if hovered && !dead { mix(0x050506, 0xffffff, 0.05) } else { [0.0; 4] }) }));
                let color = if dead { mix(0x050506, 0xffffff, 0.3) } else { soft };
                let cap: f32 = 22.0;
                ui_label(items, r.x + 13.0, cy, 11.5, color, &control.label, Align::Left, 32.0);
                let key = RectPx { x: r.x + r.w - 13.0 - cap.max(20.0), y: cy - 10.0, w: cap.max(20.0), h: 20.0 };
                items.push(Item::Rect(RectItem { radius: 5.0, ..RectItem::new(key, mix(0x050506, 0xffffff, 0.09)) }));
                ui_label(items, key.x + key.w / 2.0, cy, 10.0, color, control.hint, Align::Center, key.w);
            }
            CutAction::Play => {
                // Hovered: a lighter blue with a hairline ring.
                let (fill, ring) = if hovered { (mix(0x1580de, 0xffffff, 0.16), 1.0) } else { (ACCENT, 0.0) };
                items.push(Item::Rect(RectItem { radius: 17.0, border_w: ring, border_color: mix(0x1580de, 0xffffff, 0.45), ..RectItem::new(r, fill) }));
                let black = hex_color(0x000000);
                if self.playing {
                    for x in [cx - 5.0, cx + 2.0] {
                        items.push(Item::Rect(RectItem::new(RectPx { x, y: cy - 6.0, w: 3.0, h: 12.0 }, black)));
                    }
                } else {
                    items.push(Item::Triangle { r: RectPx { x: cx - 3.5, y: cy - 6.0, w: 10.0, h: 12.0 }, color: black, left: false, radius: 1.0 });
                }
            }
            CutAction::Zoom(zoom_in) => {
                // The board's magnifier: a 10px ring with a − / + inside and a
                // handle running off to the lower right, white at 50%.
                let color = if hovered { hex_color(CUT_INK) } else { mix(CUT_BAR, 0xffffff, 0.5) };
                draw_icon(items, if zoom_in { Icon::ZoomIn } else { Icon::ZoomOut }, cx, cy, color);
            }
            _ => {
                let dead = (action == CutAction::Apply && cut.selection().is_none() && self.cut_picks.is_empty())
                    || (matches!(action, CutAction::Keyframe(_)) && cut.all_intra());
                let selected = action == CutAction::ToggleSplit && self.split_tool;
                let fill = if selected { hex_color(CUT_TOOL_ON) } else if hovered && !dead { mix(CUT_BAR, 0xffffff, 0.07) } else { [0.0; 4] };
                if selected || (hovered && !dead) {
                    items.push(Item::Rect(RectItem { radius: 7.0, ..RectItem::new(r, fill) }));
                }
                // Every toolbar icon is plain white; only a dead one dims.
                let white = hex_color(0xffffff);
                let (icon, color) = match action {
                    CutAction::Step(d) => (if d < 0 { Icon::StepBack } else { Icon::StepFwd }, white),
                    CutAction::Keyframe(d) => (if d < 0 { Icon::KeyBack } else { Icon::KeyFwd }, white),
                    CutAction::In => (Icon::In, white),
                    CutAction::Out => (Icon::Out, white),
                    CutAction::Split => (Icon::Split, white),
                    CutAction::ToggleSplit => (Icon::Split, if self.split_tool { ACCENT } else { white }),
                    CutAction::Apply | CutAction::DeletePicked => (Icon::Trash, white),
                    _ => (Icon::SnapKeyframe, white),
                };
                draw_icon(items, icon, cx, cy, if dead { mix(CUT_BG, 0xffffff, 0.25) } else { color });
            }
        }
    }

    fn info_scroll_max(&self) -> f32 {
        let Some(cut) = &self.cut else { return 0.0 };
        let section = |rows: usize| 38.0 + rows as f32 * 22.3;
        let mut height = section(if cut.facts.video.is_empty() { 2 } else { cut.facts.video.len() });
        if !cut.facts.audio_title.is_empty() { height += section(cut.facts.audio.len()); }
        if !cut.facts.subs_title.is_empty() || !cut.cues.is_empty() { height += section(1); }
        height += section(if cut.gop_stats().is_some() { 3 } else { 1 });
        if cut.gops.iter().any(|g| g.start <= self.t + 1e-6) { height += section(4) + 16.0; }
        (height - self.cut_side().body.h).max(0.0)
    }

    fn build_cut_inspector(&self, items: &mut Vec<Item>) {
        let s = self.workspace().side;
        if s.w <= 0.0 { return; }
        let cut = self.cut.as_ref().unwrap();
        let g = self.cut_side();
        let (x0, x1) = (g.body.x, g.body.x + g.body.w);
        let dim = mix(CUT_BG, 0xffffff, 0.5);
        let faint = mix(CUT_BG, 0xffffff, 0.42);
        let ink = hex_color(CUT_INK);
        let chip_bg = mix(CUT_BG, 0xffffff, 0.07);
        items.push(Item::Clip(Some(s)));

        // ---- the icon tabs: chapters, streams ----
        // A segmented control: a hairlined housing, the lit segment a
        // solid accent block with a white glyph, the rest at half ink.
        items.push(Item::Rect(RectItem { radius: 8.0, border_w: 1.0, border_color: hex_color(CUT_SEG_EDGE),
            ..RectItem::new(g.tabs, hex_color(CUT_SEG_BG)) }));
        for (i, (r, icon)) in g.tab.iter().zip([Icon::Flag, Icon::Subtitle, Icon::Segments, Icon::Info]).enumerate() {
            let on = self.cut_tab == [0, 2, 3, 1][i];
            let hovered = self.cursor_inside && contains(*r, self.cursor.0, self.cursor.1);
            if on { items.push(Item::Rect(RectItem { radius: 6.0, ..RectItem::new(*r, ACCENT) })); }
            draw_icon(items, icon, r.x + r.w / 2.0, r.y + r.h / 2.0, if on { hex_color(0xffffff) } else if hovered { ink } else { mix(CUT_BG, 0xffffff, 0.62) });
        }

        // "Chapters 10": the name in mono ink, the count after it at half.
        let heading = |items: &mut Vec<Item>, y: f32, name: &str, count: usize| {
            items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle,
                ..TextItem::new(x0, y, 13.0, ink, name) }));
            items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle,
                ..TextItem::new(x0 + (name.chars().count() + 1) as f32 * 13.0 * MONO_ADV, y, 13.0, mix(CUT_BG, 0xffffff, 0.48), count.to_string()) }));
        };

        let kv = |items: &mut Vec<Item>, y: f32, key: &str, value: String, color: [f32; 4]| {
            inspector_label(items, x0, y, 11.5, dim, key, Align::Left, 110.0);
            items.push(Item::Text(TextItem { header: true, align: Align::Right, valign: VAlign::Middle, max_width: Some(g.body.w - 80.0),
                ..TextItem::new(x1, y, 11.5, color, value) }));
        };

        if self.cut_tab == 0 {
            // ---- chapters ----
            let cy = g.count_y + 13.0;
            heading(items, cy, "Chapters", cut.chapters.len());
            let plus_hot = self.cursor_inside && contains(g.add_btn, self.cursor.0, self.cursor.1);
            items.push(Item::Rect(RectItem { radius: 6.0, ..RectItem::new(g.add_btn, mix(CUT_BG, 0xffffff, if plus_hot { 0.14 } else { 0.09 })) }));
            let (px, py) = (g.add_btn.x + g.add_btn.w / 2.0, g.add_btn.y + g.add_btn.h / 2.0);
            let plus = if plus_hot { ink } else { mix(CUT_BG, 0xffffff, 0.8) };
            items.push(Item::Rect(RectItem::new(RectPx { x: px - 4.5, y: py - 0.75, w: 9.0, h: 1.5 }, plus)));
            items.push(Item::Rect(RectItem::new(RectPx { x: px - 0.75, y: py - 4.5, w: 1.5, h: 9.0 }, plus)));
            items.push(Item::Rect(RectItem { radius: 7.0, border_w: 1.0, border_color: hex_color(CUT_SEG_EDGE),
                ..RectItem::new(g.toggle, hex_color(CUT_SEG_BG)) }));
            for (r, icon, on) in [(g.list_btn, Icon::List, !self.cut_thumbs), (g.grid_btn, Icon::Grid, self.cut_thumbs)] {
                if on { items.push(Item::Rect(RectItem { radius: 5.0, border_w: 1.0, border_color: mix(CUT_TOOL_ON, 0x1580de, 0.55), ..RectItem::new(r, hex_color(CUT_TOOL_ON)) })); }
                draw_icon(items, icon, r.x + r.w / 2.0, r.y + r.h / 2.0, if on { ACCENT } else { mix(CUT_BG, 0xffffff, 0.62) });
            }
            let current = cut.chapters.iter().rposition(|c| c.start <= self.t + 1e-6);
            if cut.chapters.is_empty() {
                let msg = if cut.scanning() { "reading chapters …" } else { "no chapters in this file" };
                inspector_label(items, x0 + g.body.w / 2.0, g.body.y + 20.0, 11.0, faint, msg, Align::Center, g.body.w);
            }
            for (r, idx) in self.cut_chapter_rows() {
                let c = &cut.chapters[idx];
                let end = cut.chapters.get(idx + 1).map_or(cut.duration, |n| n.start);
                let on = current == Some(idx);
                let hovered = self.cursor_inside && contains(r, self.cursor.0, self.cursor.1);
                let snap_dot = if cut.on_key(c.start, 1.0 / self.fps.max(1.0)) { hex_color(CUT_GREEN) } else { hex_color(CUT_CORAL) };
                let number = (idx + 1).to_string();
                                let ground = if on { mix(CUT_BG, CUT_AMBER, 0.12) } else if hovered { mix(CUT_BG, 0xffffff, 0.07) } else { hex_color(CUT_LANE) };
                if self.cut_thumbs {
                    items.push(Item::Rect(RectItem { radius: 9.0, border_w: if on { 2.0 } else { 0.0 }, border_color: hex_color(CUT_AMBER), ..RectItem::new(r, ground) }));
                    // The chapter's first frame; until it arrives, the film
                    // ground the picture clip uses.
                    let pic = RectPx { x: r.x + 5.0, y: r.y + 5.0, w: r.w - 10.0, h: 62.0 };
                    match self.cut_thumb.slot_of((c.start * 1000.0).round() as i64) {
                        Some(slot) => items.push(Item::Thumb { r: pic, slot, radius: 5.0, alpha: 1.0, cover: true, clip_poster: false }),
                        None => items.push(Item::Rect(RectItem { radius: 5.0, ..RectItem::new(pic, hex_color(CUT_FILM)) })),
                    }
                    chapter_flag(items, pic.x + 4.0, pic.y + 4.0, 18.0, number, on, false);
                    items.push(Item::Rect(RectItem { radius: 3.5, ..RectItem::new(RectPx { x: pic.x + pic.w - 12.0, y: pic.y + 5.0, w: 7.0, h: 7.0 }, snap_dot) }));
                    inspector_label(items, r.x + 8.0, r.y + 80.0, 12.0, mix(CUT_BG, 0xffffff, 0.88), c.title.as_str(), Align::Left, r.w - 16.0);
                    inspector_label(items, r.x + 8.0, r.y + 95.0, 10.0, faint, format!("{} · {}", fmt_hms(c.start), fmt_span(end - c.start)), Align::Left, r.w - 16.0);
                } else {
                    items.push(Item::Rect(RectItem { radius: 8.0, border_w: if on { 2.0 } else { 0.0 }, border_color: hex_color(CUT_AMBER), ..RectItem::new(r, ground) }));
                    let num = RectPx { x: r.x + 10.0, y: r.y + (r.h - 18.0) / 2.0, w: 20.0, h: 18.0 };
                    chapter_flag(items, num.x, num.y, 18.0, number, on, false);
                    inspector_label(items, r.x + 42.0, r.y + 16.0, 12.0, mix(CUT_BG, 0xffffff, 0.88), c.title.as_str(), Align::Left, r.w - 42.0 - 28.0);
                    inspector_label(items, r.x + 42.0, r.y + 32.0, 10.0, faint, format!("{} · {}", fmt_hms(c.start), fmt_span(end - c.start)), Align::Left, r.w - 42.0 - 28.0);
                    items.push(Item::Rect(RectItem { radius: 3.5, ..RectItem::new(RectPx { x: r.x + r.w - 17.0, y: r.y + r.h / 2.0 - 3.5, w: 7.0, h: 7.0 }, snap_dot) }));
                }
            }
            if let Some((track, thumb)) = self.chapter_scrollbar() {
                items.push(Item::Rect(RectItem { radius: 1.5, ..RectItem::new(track, mix(CUT_BG, 0xffffff, 0.05)) }));
                items.push(Item::Rect(RectItem { radius: 1.5, ..RectItem::new(thumb, mix(CUT_BG, 0xffffff, 0.32)) }));
            }
        } else if self.cut_tab >= 2 {
            let (title, count) = if self.cut_tab == 2 { ("Subtitles", cut.cues.len()) } else { ("Segments", cut.segments().len()) };
            heading(items, g.body.y + 10.0, title, count);
            if count == 0 {
                inspector_label(items, x0, g.body.y + 42.0, 11.0, faint,
                    if cut.scanning() { "reading subtitles …" } else { "no text subtitles in this file" }, Align::Left, g.body.w);
            }
            for (r, start, end, title) in self.cut_detail_rows() {
                let on = self.t >= start && self.t < end;
                let hovered = self.cursor_inside && contains(r, self.cursor.0, self.cursor.1);
                items.push(Item::Rect(RectItem { radius: 8.0, border_w: if on { 1.0 } else { 0.0 }, border_color: ACCENT,
                    ..RectItem::new(r, if on { hex_color(CUT_TOOL_ON) } else if hovered { mix(CUT_BG, 0xffffff, 0.07) } else { hex_color(CUT_LANE) }) }));
                let (crop, pipeline) = self.segment_edit_buttons(r, start, end);
                let mut text_width = r.w - 20.;
                for button in [crop, pipeline].into_iter().flatten() {
                    if self.cursor_inside && contains(button, self.cursor.0, self.cursor.1) {
                        items.push(Item::Rect(RectItem { radius: 5., ..RectItem::new(button, hex_color(0x454545)) }));
                    }
                }
                if let Some(button) = pipeline {
                    items.push(Item::FrameIcon { x: button.x + 5.5, y: button.y + 5.5, index: crate::render::PROCESSOR_GLYPH });
                    text_width -= 30.;
                }
                if let Some(button) = crop {
                    ButtonBar::crop_icon(items, button.x + 7., button.y + 7.5);
                    text_width -= 26.;
                }
                inspector_label(items, r.x + 10.0, r.y + 16.0, 12.0, ink, title, Align::Left, text_width);
                inspector_label(items, r.x + 10.0, r.y + 32.0, 10.0, faint, format!("{} · {}", fmt_hms(start), fmt_span(end - start)), Align::Left, text_width);
            }
        } else {
            // ---- streams ----
            let section = |items: &mut Vec<Item>, y: &mut f32, icon: Icon, title: &str, rows: Vec<(String, String, [f32; 4])>| {
                draw_icon(items, icon, x0 + 8.0, *y + 8.0, dim);
                caps_label(items, x0 + 24.0, *y + 8.0, title);
                *y += 22.0;
                for (k, v, color) in rows {
                    kv(items, *y + 11.0, &k, v, color);
                    *y += 22.3;
                }
                *y += 16.0;
            };
            items.push(Item::Clip(Some(g.body)));
            let body_start = items.len();
            let mut y = g.body.y;
            let facts = &cut.facts;
            let rows = |r: &Vec<(&'static str, String)>| r.iter().map(|(k, v)| (k.to_string(), v.clone(), ink)).collect::<Vec<_>>();
            let v = &self.videos[self.active].info;
            let video_title = if facts.video_title.is_empty() { v.codec.to_uppercase() } else { facts.video_title.to_uppercase() };
            let video_rows = if facts.video.is_empty() {
                vec![("Size".into(), format!("{} × {}", v.width, v.height), ink), ("Rate".into(), format!("{:.3} fps", v.fps), ink)]
            } else { rows(&facts.video) };
            section(items, &mut y, Icon::Film, &video_title, video_rows);
            if !facts.audio_title.is_empty() {
                section(items, &mut y, Icon::Speaker, &facts.audio_title.to_uppercase(), rows(&facts.audio));
            }
            if !facts.subs_title.is_empty() || !cut.cues.is_empty() {
                let title = if facts.subs_title.is_empty() { "SUBTITLES".to_string() } else { facts.subs_title.to_uppercase() };
                section(items, &mut y, Icon::Caption, &title, vec![("Cues".into(), cut.cues.len().to_string(), ink)]);
            }
            let mut key_rows = vec![("Keyframes".into(), if cut.scanning() { "reading …".into() } else { cut.keys.len().to_string() }, ink)];
            if let Some((_, median, longest)) = cut.gop_stats() {
                key_rows.push(("Median GOP".into(), format!("{median:.2} s"), ink));
                key_rows.push(("Longest GOP".into(), format!("{longest:.2} s"), ink));
            }
            section(items, &mut y, Icon::Keyframe, "KEYFRAMES", key_rows);
            if let Some((idx, gop)) = cut.gops.iter().enumerate().rev().find(|(_, g)| g.start <= self.t + 1e-6) {
                section(items, &mut y, Icon::Keyframe, "CURRENT GOP", vec![
                    ("GOP".into(), format!("{} / {}", idx + 1, cut.gops.len()), ink),
                    ("Frames¹".into(), gop.packets.to_string(), ink),
                    ("Duration".into(), format!("{:.3} s", (gop.end - gop.start).max(0.0)), ink),
                    ("Video size".into(), if gop.bytes < 1024 { format!("{} B", gop.bytes) } else if gop.bytes < 1024 * 1024 { format!("{:.1} KiB", gop.bytes as f64 / 1024.0) } else { fmt_size(gop.bytes) }, ink),
                ]);
                inspector_label(items, x0, y, 10.0, faint, "¹ Encoded packets; video payload only", Align::Left, g.body.w);
                y += 16.0;
            }
            let offset = self.info_scroll.min((y - g.body.y - g.body.h).max(0.0));
            for item in &mut items[body_start..] {
                match item {
                    Item::Text(t) => t.y -= offset,
                    Item::Rect(r) => r.r.y -= offset,
                    Item::Triangle { r, .. } | Item::TriangleDown { r, .. } => r.y -= offset,
                    _ => {}
                }
            }
            items.push(Item::Clip(Some(s)));
            let total = y - g.body.y;
            if total > g.body.h && g.body.h > 0.0 {
                let h = (g.body.h * g.body.h / total).max(18.0).min(g.body.h);
                let top = g.body.y + (g.body.h - h) * offset / (total - g.body.h);
                items.push(Item::Rect(RectItem { radius: 1.5,
                    ..RectItem::new(RectPx { x: s.x + s.w - 7.0, y: top, w: 3.0, h }, mix(CUT_BG, 0xffffff, 0.22)) }));
            }
        }

        // ---- the snapping warning, when there is one ----
        if !g.warning.is_empty() {
            let r = RectPx { x: x0, y: g.warning_y, w: x1 - x0, h: g.warning_h };
            items.push(Item::Rect(RectItem { radius: 8.0, border_w: 1.0, border_color: mix(CUT_BG, CUT_CORAL, 0.28),
                ..RectItem::new(r, mix(CUT_BG, CUT_CORAL, 0.10)) }));
            for (i, line) in g.warning.iter().enumerate() {
                inspector_label(items, r.x + 12.0, r.y + 15.0 + i as f32 * 15.0, 10.0, hex_color(CUT_CORAL_INK), line.as_str(), Align::Left, r.w - 24.0);
            }
        }

        // ---- footer: what the export will be ----
        items.push(Item::Rect(RectItem::new(RectPx { x: x0, y: g.footer_y, w: x1 - x0, h: 1.0 }, mix(CUT_BG, 0xffffff, 0.07))));
        let cy = g.footer_y + 28.0;
        let kept = cut.kept();
        let removed = cut.duration - kept;
        let right_chip = |items: &mut Vec<Item>, right: f32, text: &str, bg: [f32; 4], fg: [f32; 4]| -> f32 {
            let w = text.chars().count() as f32 * 10.0 * MONO_ADV + 14.0;
            items.push(Item::Text(TextItem { header: true, align: Align::Right, valign: VAlign::Middle,
                bg: Some(TextBg { radius: 5.0, pad_x: 7.0, pad_y: 5.0, ..TextBg::new(bg) }),
                ..TextItem::new(right - 7.0, cy, 10.0, fg, text) }));
            right - w - 6.0
        };
        if self.cut_tab != 1 {
            inspector_label(items, x0, cy, 15.0, ink, fmt_hms(kept), Align::Left, 110.0);
            let (re_text, lamp) = self.encode_status();
            let r = right_chip(items, x1, re_text, mix(CUT_BG, lamp, 0.14), hex_color(lamp));
            if removed > 1e-3 {
                right_chip(items, r, &format!("−{}", fmt_span(removed)), chip_bg, mix(CUT_BG, 0xffffff, 0.75));
            }
        } else {
            inspector_label(items, x0, cy, 15.0, ink, fmt_hms(cut.duration), Align::Left, 110.0);
            let ext = cut.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
            let r = right_chip(items, x1, &ext, chip_bg, mix(CUT_BG, 0xffffff, 0.75));
            right_chip(items, r, &fmt_size(self.videos[self.active].info.file_size), chip_bg, mix(CUT_BG, 0xffffff, 0.75));
        }
        items.push(Item::Clip(None));
    }

    /// The scrub panel under the toolbar — the design's variation A,
    /// "clips on tracks": every kept piece is a clip with a grip at each
    /// end, on one time axis with the ruler, chapter flags, subtitle cues
    /// and keyframe ticks. Removed material takes no room: the axis is
    /// `Cut::pos`, so each clip sits against the one before it.
    fn build_cut_timeline(&self, items: &mut Vec<Item>) {
        let tl = self.workspace().timeline;
        let lanes = self.cut_lanes();
        let cut = self.cut.as_ref().unwrap();
        let v = lanes.video;
        let (t0, pps) = (cut.t0, cut.pps.max(1e-6));
        // The lanes show timeline time: source time with the cuts closed up.
        let (ua, ub) = (t0, t0 + cut.span(v.w));
        let (a, b) = (cut.source(ua), cut.source(ub));
        let x_of = |t: f64| v.x + ((cut.pos(t) - t0) * pps) as f32;
        let faint = mix(CUT_TL, 0xffffff, 0.25);
        let ruler_ink = if self.header_theme == crate::config::HeaderTheme::Light {
            hex_color(0xdeddd7)
        } else { mix(CUT_TL, 0xffffff, 0.4) };
        let line = |items: &mut Vec<Item>, x: f32, y: f32, h: f32, w: f32, color: [f32; 4]| {
            items.push(Item::Rect(RectItem::new(RectPx { x, y, w, h }, color)));
        };
        let column = RectPx { x: v.x, y: tl.y + 1.0, w: v.w, h: tl.h - 1.0 };

        // Once the audio read has finished with nothing to show there is no
        // audio: no sound lane, no icon, no empty blue bar — the ground shows.
        let no_audio = cut.wave.is_empty() && !cut.reading_wave();
        // The Figma track controls occupy a darker 49px strip, with an
        // 8px inset before the media. Keep it separate from the content clip.
        items.push(Item::Rect(RectItem::new(RectPx { x: tl.x, y: tl.y, w: 49.0, h: tl.h }, hex_color(0x0d0d0d))));
        line(items, tl.x + 48.0, tl.y, tl.h, 1.0, hex_color(0x242424));
        let gutter = hex_color(0x626262);
        for (lane, icon) in [(lanes.chapters, Icon::Bookmark),
            (lanes.audio, Icon::TrackSpeaker), (Some(lanes.subs), Icon::Subtitle)] {
            if let Some(r) = lane { draw_icon(items, icon, tl.x + 31.0, r.y + r.h / 2.0, gutter); }
        }

        // ---- ruler: a label at every round step that leaves it room ----
        items.push(Item::Clip(Some(column)));
        let step = [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0]
            .into_iter().find(|s| s * pps >= 96.0).unwrap_or(7200.0);
        let mut t = (ua / step).ceil() * step;
        while t < ub {
            let x = v.x + ((t - t0) * pps) as f32;
            line(items, x, lanes.ruler.y, 14.0, 1.0, mix(CUT_TL, 0xffffff, 0.2));
            let s = t.round() as u64;
            let label = if cut.duration >= 3600.0 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) };
            ui_label(items, x + 5.0, lanes.ruler.y + 7.0, 9.5, ruler_ink, label, Align::Left, 80.0);
            t += step;
        }

        // ---- chapters: a numbered flag each, the current one lit ----
        if let Some(r) = lanes.chapters {
            let current = cut.chapters.iter().rposition(|c| c.start <= self.t + 1e-6);
            // A flag stands on the frame it was set on and moves with it as the
            // lanes close up; one set on a removed frame has nowhere to stand
            // (and `output_chapters` drops it from an export).
            for (i, c) in cut.chapters.iter().enumerate().filter(|(_, c)| c.start >= a - 40.0 / pps && c.start <= b && cut.skip(c.start).is_none()) {
                let x = x_of(c.start);
                let lit = current == Some(i);
                // The board's flag: 18px tall, square on the left where the stem
                // is, a pill on the right — a 3px / 9px corner pair, which is a
                // pill with its left end squared off by a second, narrow rect.
                // Every unselected chapter has the same solid flag and full pole.
                let flag = RectPx { x, y: r.y, w: 0.0, h: 18.0 };
                if lit {
                    line(items, x, flag.y + 15.0, 12.0, 2.0, hex_color(CUT_AMBER));
                } else {
                    line(items, x, flag.y + 10.0, (v.y - flag.y - 10.0).max(10.0), 3.0, hex_color(CUT_FLAG_PAST));
                }
                chapter_flag(items, x, flag.y, 18.0, (i + 1).to_string(), lit, !lit);
            }
        }

        // ---- video and audio: one clip per piece ----
        let segments = cut.segments();
        let thumbs = self.cut_thumb_rects();
        let encode_regions = self.cut_encode_regions();
        // The kept clip under the pointer, picture or sound: a slight lift,
        // eased in and out by `tick_cut_hot`.
        let ease = |l: f32| l * l * (3.0 - 2.0 * l);
        // Draw the picked clips' outlines last, inside the timeline column so
        // a scrolled clip cannot paint over the track-label gutter.
        let mut picked: Vec<RectPx> = Vec::new();
        // A removed clip's (or a missing track's) dashed outline: straight dashes
        // between the corners, and each corner an arc cut from a rounded border by
        // a quadrant scissor — there is no line or arc primitive.
        let dashes = |items: &mut Vec<Item>, r: RectPx, color: [f32; 4]| {
            const RAD: f32 = 7.0;
            let mut x = r.x + RAD;
            while x < r.x + r.w - RAD {
                let w = 4.0_f32.min(r.x + r.w - RAD - x);
                line(items, x, r.y, 1.0, w, color);
                line(items, x, r.y + r.h - 1.0, 1.0, w, color);
                x += 8.0;
            }
            let mut y = r.y + RAD;
            while y < r.y + r.h - RAD {
                let h = 4.0_f32.min(r.y + r.h - RAD - y);
                line(items, r.x, y, h, 1.0, color);
                line(items, r.x + r.w - 1.0, y, h, 1.0, color);
                y += 8.0;
            }
            for (cx, cy) in [(r.x, r.y), (r.x + r.w - RAD, r.y), (r.x, r.y + r.h - RAD), (r.x + r.w - RAD, r.y + r.h - RAD)] {
                items.push(Item::Clip(Some(RectPx { x: cx, y: cy, w: RAD, h: RAD })));
                items.push(Item::Rect(RectItem { radius: RAD, border_w: 1.0, border_color: color, ..RectItem::new(r, [0.0; 4]) }));
            }
            items.push(Item::Clip(Some(column)));
        };
        // Trim highlights must follow the same rounded silhouette as the clip.
        // Scissor slices of a rounded quad, never square strips over its corners.
        let grips = |items: &mut Vec<Item>, r: RectPx, inset: f32| {
            if r.w < 28.0 { return; }
            for i in 0..8 {
                let alpha = 0.035 * (1.0 - i as f32 / 8.0);
                for x in [r.x + i as f32, r.x + r.w - i as f32 - 1.0] {
                    let left = x.max(column.x);
                    let right = (x + 1.0).min(column.x + column.w);
                    if right <= left { continue; }
                    items.push(Item::Clip(Some(RectPx { x: left, y: r.y, w: right - left, h: r.h })));
                    items.push(Item::Rect(RectItem { radius: 7.0,
                        ..RectItem::new(r, [1.0, 1.0, 1.0, alpha]) }));
                }
            }
            items.push(Item::Clip(Some(column)));
            for x in [r.x + 2.55, r.x + 4.89, r.x + r.w - 5.45, r.x + r.w - 3.11] {
                if x > v.x && x < v.x + v.w {
                    line(items, x, r.y + inset, r.h - 2.0 * inset, 0.78, [1.0, 1.0, 1.0, 0.22]);
                }
            }
        };
        for (lane, audio) in [(Some(v), false), (lanes.audio, true)] {
            let Some(row) = lane else { continue };
            for (i, g) in segments.iter().enumerate().filter(|(_, g)| !g.cut && g.end > a && g.start < b) {
                let r = RectPx { x: x_of(g.start) + 1.0, y: row.y, w: (x_of(g.end) - x_of(g.start) - 2.0).max(1.0), h: row.h };
                // No audio: the sound lane stays, as dashes where the clips would be.
                if audio && no_audio {
                    // The missing track: a faint blue ground inside the dashes, like a sound clip's.
                    items.push(Item::Rect(RectItem { radius: 7.0, ..RectItem::new(r, mix(CUT_TL, 0x1580de, 0.07)) }));
                    dashes(items, r, mix(CUT_TL, 0x1580de, 0.2));
                } else if audio {
                    let hot = ease(self.cut_hot_level(g.start, true));
                    let ground = hex_color(if i % 2 == 1 { CUT_SOUND_ALT } else { CUT_SOUND });
                    items.push(Item::Rect(RectItem { radius: 7.0, ..RectItem::new(r, lerp4(ground, mix(CUT_SOUND, 0x1580de, 0.09), hot)) }));
                    // #112a42 at the top running out to the ground at the foot.
                    items.push(Item::Rect(RectItem { radius: 7.0, fade_down: true, ..RectItem::new(r, hex_color(CUT_SOUND_TOP)) }));
                    items.push(Item::Rect(RectItem { radius: 7.0, border_w: 1.0, border_color: mix(CUT_TL, 0x1580de, 0.6 + 0.15 * hot),
                        ..RectItem::new(r, [0.0; 4]) }));
                    if self.cut_picks.iter().any(|(a, b, snd)| *snd && (a - g.start).abs() < 1e-3 && (b - g.end).abs() < 1e-3) {
                        picked.push(r);
                    }
                } else {
                    // The film ground: the board's 135° stripes (#2a2d30 / #202326, 14px).
                    if !self.frame_markers_visible() && !self.frame_detail() {
                        items.push(Item::Hatch { r, a: hex_color(0x2a2d30), b: hex_color(0x202326), radius: 7.0, period: 14.0 });
                    }
                    if !self.cut_encode_rail() {
                        for (_, region) in &encode_regions {
                            let left = region.x.max(r.x);
                            let right = (region.x + region.w).min(r.x + r.w);
                            if right <= left { continue; }
                            // Tint a slice of the original clip silhouette. Interior
                            // GOP boundaries stay square; only clip ends are rounded.
                            items.push(Item::Clip(Some(RectPx { x: left, y: r.y, w: right-left, h: r.h })));
                            items.push(Item::Hatch { r, a: hex_color(0x59348c), b: hex_color(0x704a9d), radius: 7.0, period: 14.0 });
                            let border = hex_color(0xb68aff);
                            items.push(Item::Rect(RectItem { radius: 7.0, border_w: 2.0, border_color: border, ..RectItem::new(r, [0.0; 4]) }));
                            for edge in [region.x, region.x + region.w - 2.0] {
                                if edge > r.x + 7.0 && edge < r.x + r.w - 7.0
                                    && edge > v.x && edge < v.x + v.w - 2.0 {
                                    line(items, edge, r.y, r.h, 2.0, border);
                                }
                            }
                            items.push(Item::Clip(Some(column)));
                        }
                    }
                    let hot = ease(self.cut_hot_level(g.start, false));
                    items.push(Item::Rect(RectItem { radius: 7.0, border_w: 1.0, border_color: mix(CUT_TL, 0xffffff, 0.2 + 0.06 * hot),
                        ..RectItem::new(r, [1.0, 1.0, 1.0, 0.01 * hot]) }));
                    // The picked clip gets an inset outline after all clip contents.
                    if !self.cut_gop && self.cut_picks.iter().any(|(a, b, snd)| !snd && (a - g.start).abs() < 1e-3 && (b - g.end).abs() < 1e-3) {
                        picked.push(r);
                    }
                    // Keyframes: a hairline through the picture, a short bright
                    // foot at the bottom edge, and the two the selection snapped
                    // to drawn tall. Thinned when closer than 6px — never smeared.
                    let snapped = [cut.in_snapped(), cut.out_snapped()];
                    let mut last = f32::MIN;
                    for key in cut.keys_in(g.start, g.end) {
                        let x = x_of(*key);
                        if x < r.x + 3.0 || x > r.x + r.w - 3.0 || x < v.x || x > v.x + v.w { continue; }
                        let tall = cut.snap == Snap::Keyframe && snapped.iter().flatten().any(|t| (t - key).abs() < 1e-3);
                        if x - last < 6.0 && !tall { continue; }
                        last = x;
                        if tall {
                            line(items, x - 0.5, r.y + 1.0, r.h - 2.0, 1.5, mix(CUT_FILM, CUT_HEAD, 0.85));
                        } else {
                            line(items, x, r.y + 1.0, r.h - 2.0, 1.0, mix(CUT_FILM, 0xffffff, 0.12));
                            line(items, x, r.y + r.h - 7.0, 6.0, 1.0, mix(CUT_FILM, 0xffffff, 0.5));
                        }
                    }
                }
                if !audio {
                    let key = (g.start * 1000.0).round() as i64;
                    if let (Some((_, _, tr)), Some(slot)) = (thumbs.iter().find(|t| t.0 == key), self.cut_thumb.slot_of(key)) {
                        items.push(Item::Thumb { r: *tr, slot, radius: 6.0, alpha: 1.0, cover: true, clip_poster: true });
                        if let Some(p) = self.cut_thumb.play.as_ref().filter(|p| p.key == key) {
                            let frac = (((p.t - p.start) / (p.end - p.start).max(1e-6)) as f32).clamp(0.0, 1.0);
                            let bar = RectPx { x: tr.x + 1.0, y: tr.y + tr.h - 4.0, w: tr.w - 2.0, h: 3.0 };
                            items.push(Item::Rect(RectItem::new(bar, [0.0, 0.0, 0.0, 0.55])));
                            items.push(Item::Rect(RectItem::new(RectPx { w: (bar.w * frac).max(1.0), ..bar }, hex_color(CUT_IN))));
                        }
                    }
                }
                if audio && !cut.wave.is_empty() {
                    let (from, to) = ((r.x + 12.0).max(v.x), (r.x + r.w - 12.0).min(v.x + v.w));
                    let mut x = from;
                    while x < to {
                        let ta = g.start + ((x - x_of(g.start)) as f64) / pps;
                        let Some(e) = cut.peak(ta, (ta + 3.0 / pps).min(g.end)) else { break };
                        let h = (e.sqrt() * (r.h - 10.0)).max(6.0).min(r.h - 10.0).round();
                        items.push(Item::Rect(RectItem { radius: 1.0, ..RectItem::new(
                            RectPx { x, y: r.y + ((r.h - h) / 2.0).round(), w: 2.0, h },
                            mix(CUT_SOUND, CUT_WAVE, 0.95)) }));
                        x += 3.0;
                    }
                }
                if !(audio && no_audio) { grips(items, r, if audio { 6.0 } else { 9.0 }); }
            }
            if audio && cut.wave.is_empty() && cut.reading_wave() {
                ui_label(items, row.x + 16.0, row.y + row.h / 2.0, 10.0, mix(CUT_SOUND, 0xffffff, 0.4), "reading audio…", Align::Left, row.w);
            }
        }

        // Actual presentation timestamps, not nominal FPS: VFR clips get the
        // correct markers too. Binary search bounds the work to visible frames.
        let lo = cut.frames.partition_point(|t| *t < a).saturating_sub(1);
        let hi = cut.frames.partition_point(|t| *t <= b);
        let visible = &cut.frames[lo..hi];
        if !self.frame_detail() && self.frame_markers_visible() {
            for (i, t) in visible.iter().enumerate() {
                let index = lo+i;
                let Some(segment) = segments.iter().find(|s| !s.cut && *t >= s.start && *t < s.end) else { continue };
                let end = cut.frames.get(index+1).copied().unwrap_or(cut.duration).min(segment.end);
                let spacing = ((end - *t)*pps) as f32;
                if spacing < 10.0 { continue; }
                let fi = cut.frame_info.partition_point(|f| f.pts < *t - 1e-6);
                let info = cut.frame_info.get(fi).filter(|f| (f.pts-*t).abs() < 1e-6);
                let key = info.map_or_else(|| cut.keys.binary_search_by(|k| k.total_cmp(t)).is_ok(), |f| f.key);
                let left = x_of(segment.start).max(v.x);
                let right = x_of(segment.end).min(v.x + v.w);
                items.push(Item::Clip(Some(RectPx { x: left, y: v.y, w: (right-left).max(0.0), h: v.h })));
                draw_frame_marker(items, RectPx { x: x_of(*t), y: v.y, w: spacing, h: v.h },
                    info.map_or('?', |f| f.kind), key, index);
                items.push(Item::Clip(Some(column)));
            }
        }

        if self.frame_detail() { self.build_frame_detail(items, column); }

        for (_, r) in encode_regions {
            if self.cut_encode_rail() {
                items.push(Item::Rect(RectItem { radius: 3.0, ..RectItem::new(r, hex_color(0x59348c)) }));
                items.push(Item::Rect(RectItem { radius: 5.0, border_w: 1.0, border_color: hex_color(0xb68aff), ..RectItem::new(r, [0.0; 4]) }));
            }
            if r.w >= 54.0 {
                let button = Self::encode_button(r);
                items.push(Item::Rect(RectItem { radius: 4.0, ..RectItem::new(button, hex_color(ENCODE_BADGE_FILL)) }));
                ui_label(items, button.x + button.w / 2.0, button.y + button.h / 2.0, 10.0, hex_color(0x28133f),
                    if cut.encoding() { "…" } else { "Encode" }, Align::Center, button.w);
            }
        }
        // ---- subtitles: a bar per cue ----
        let s = lanes.subs;
        for c in cut.cues.iter().filter(|c| c.end > a && c.start < b) {
            // A cue wholly inside a cut has no place on the closed-up lanes.
            let w = x_of(c.end) - x_of(c.start);
            if w <= 0.0 { continue; }
            items.push(Item::Rect(RectItem { radius: 2.0,
                ..RectItem::new(RectPx { x: x_of(c.start), y: s.y + 4.0, w: w.max(3.0), h: 4.0 }, hex_color(CUT_CUE)) }));
        }

        // ---- keyframes: a tick each; the two the selection snapped to stand tall ----
        let k = lanes.keys;
        let snapped = [cut.in_snapped(), cut.out_snapped()];
        let mut last = f32::MIN;
        for key in cut.keys_in(a, b).iter().filter(|k| cut.skip(**k).is_none()) {
            let x = x_of(*key);
            let tall = cut.snap == Snap::Keyframe && snapped.iter().flatten().any(|t| (t - key).abs() < 1e-3);
            // Denser than the lane can show: thin them, never smear.
            if x - last < 2.0 && !tall { continue; }
            last = x;
            if tall { line(items, x, k.y, k.h, 1.0, hex_color(CUT_HEAD)); }
            else { line(items, x, k.y + k.h - 10.0, 10.0, 1.0, mix(CUT_TL, 0xffffff, 0.34)); }
        }
        if cut.keys.is_empty() {
            ui_label(items, k.x + 2.0, k.y + k.h / 2.0, 10.0, faint,
                if cut.scanning() { "scanning keyframes…" } else { "no keyframes found" }, Align::Left, k.w);
        }

        // ---- removed ranges: a marker where each closed up ----
        for (i, r) in self.cut_seams() {
            let x = r.x + r.w / 2.;
            let hover = self.cursor_inside && contains(r, self.cursor.0, self.cursor.1);
            let ink = hex_color(if hover { 0xffffff } else { CUT_OUT });
            items.push(Item::TriangleDown { r: RectPx { x: x - 5., y: r.y + r.h - 7., w: 10., h: 6. }, color: ink, radius: 0.3 });
            line(items, x - 0.5, v.y, v.h, 1., ink);
            if hover {
                let (a, b) = cut.cuts()[i];
                let right = x > tl.x + tl.w - 200.;
                items.push(Item::Text(TextItem { tooltip: true, align: if right { Align::Right } else { Align::Left }, valign: VAlign::Middle,
                    bg: Some(TextBg { radius: 5., pad_x: 8., pad_y: 5., ..TextBg::new(hex_color(0x26282b)) }),
                    ..TextItem::new(if right { x - 8. } else { x + 8. }, r.y + r.h + 14., 10.5, hex_color(CUT_INK),
                        format!("{:.2} s removed ({} – {}) · click to restore", b - a, fmt_hms(a), fmt_hms(b))) }));
            }
        }

        // ---- over the rows: in / out, the razor, then the playhead ----
        let (top, bottom) = (v.y - 6.0, s.y);
        let dashed = |items: &mut Vec<Item>, x: f32, y0: f32, y1: f32, w: f32, color: [f32; 4]| {
            let mut y = y0;
            while y < y1 {
                line(items, x, y, 4.0_f32.min(y1 - y), w, color);
                y += 8.0;
            }
        };
        for (asked, at, color, left) in [(cut.in_req, cut.in_snapped(), CUT_IN, true), (cut.out_req, cut.out_snapped(), CUT_OUT, false)] {
            let (Some(asked), Some(at)) = (asked, at) else { continue };
            if (asked - at).abs() > 1e-3 { dashed(items, x_of(asked), top, bottom, 1.0, mix(CUT_TL, 0xffffff, 0.45)); }
            let x = x_of(at);
            if left {
                // In: a 5px bar with a 9×6 foot off its left at the top and the bottom.
                items.push(Item::Rect(RectItem { radius: 2.0, ..RectItem::new(RectPx { x: x - 2.5, y: top, w: 5.0, h: bottom - top }, hex_color(color)) }));
                for y in [top, bottom - 6.0] {
                    items.push(Item::Rect(RectItem { radius: 3.0, ..RectItem::new(RectPx { x: x - 2.5 - 7.8, y, w: 9.0, h: 6.0 }, hex_color(color)) }));
                    items.push(Item::Rect(RectItem::new(RectPx { x: x - 2.5 - 3.0, y, w: 3.0, h: 6.0 }, hex_color(color))));
                }
            } else {
                // Out: a 3px bar with an 11×16 tab off its right at the top.
                items.push(Item::Rect(RectItem { radius: 1.5, ..RectItem::new(RectPx { x: x - 1.5, y: top, w: 3.0, h: bottom - top }, hex_color(color)) }));
                items.push(Item::Rect(RectItem { radius: 4.0, ..RectItem::new(RectPx { x: x - 1.5, y: top, w: 11.0, h: 16.0 }, hex_color(color)) }));
                items.push(Item::Rect(RectItem::new(RectPx { x: x - 1.5, y: top, w: 4.0, h: 16.0 }, hex_color(color))));
            }
        }
        if let Some(at) = self.cut_razor() {
            let x = x_of(at);
            let razor_bottom = lanes.audio.map_or(v.y + v.h, |r| r.y + r.h);
            dashed(items, x - 0.75, v.y - 8.0, razor_bottom, 1.5, hex_color(CUT_INK));
            items.push(Item::Rect(RectItem { radius: 14.0, ..RectItem::new(RectPx { x: x - 14.0, y: v.y - 34.0, w: 28.0, h: 28.0 }, hex_color(CUT_INK)) }));
            draw_icon(items, Icon::Split, x, v.y - 20.0, hex_color(CUT_BG));
        }
        // The flags carry numbers and the cues no words, so the one under
        // the pointer says what it is.
        let (mx, my) = self.cursor;
        let over = |r: RectPx| self.cursor_inside && self.cut_drag.is_none() && mx >= v.x && mx < v.x + v.w && my >= r.y && my < r.y + r.h;
        let at = self.cut_time_at(mx);
        let told = if lanes.chapters.is_some_and(over) {
            self.cut_flag_at(mx, my).map(|i| format!("{} · {}", i + 1, cut.chapters[i].title))
        } else if over(RectPx { y: s.y - 2.0, h: s.h + 4.0, ..s }) {
            cut.cues.iter().find(|c| at >= c.start && at < c.end).map(|c| c.text.clone())
        } else { None };
        if let Some(text) = told {
            let right = mx > v.x + v.w * 0.6;
            items.push(Item::Text(TextItem { tooltip:true, align: if right { Align::Right } else { Align::Left }, valign: VAlign::Middle,
                bg: Some(TextBg { radius: 5.0, pad_x: 8.0, pad_y: 5.0, ..TextBg::new(hex_color(0x26282b)) }),
                max_width: Some(v.w * 0.5),
                ..TextItem::new(if right { mx - 10.0 } else { mx + 10.0 }, my - 20.0, 10.5, hex_color(CUT_INK), text) }));
        }
        if let Some(at) = self.cut_hover_playhead() {
            let x = x_of(at);
            let mut ghost = hex_color(CUT_HEAD);
            ghost[3] = 0.22;
            line(items, x - 0.5, tl.y + 1.0, tl.h - 1.0, 1.0, ghost);
            items.push(Item::Rect(RectItem { radius: 1.2, ..RectItem::new(
                RectPx { x: x - 5.5, y: tl.y - 2.0, w: 11.0, h: 7.5 }, ghost) }));
            items.push(Item::TriangleDown { r: RectPx { x: x - 5.5, y: tl.y + 5.3, w: 11.0, h: 5.7 }, color: ghost, radius: 0.3 });
            for (gx, h) in [(x - 2.15, 4.1), (x - 0.4, 5.25), (x + 1.35, 4.1)] {
                line(items, gx, tl.y + 1.0, h, 0.8, [0.0, 0.0, 0.0, 0.22]);
            }
        }
        let px = x_of(self.t);
        let head = hex_color(CUT_HEAD);
        // One white pixel, with a pixel of translucent black either side so it
        // holds against pale and dark footage alike.
        line(items, px - 1.5, tl.y + 1.0, tl.h - 1.0, 1.0, [0.0, 0.0, 0.0, 0.3]);
        line(items, px + 0.5, tl.y + 1.0, tl.h - 1.0, 1.0, [0.0, 0.0, 0.0, 0.3]);
        line(items, px - 0.5, tl.y + 1.0, tl.h - 1.0, 1.0, head);
        // The pin: the board's 11px tab, square for 7px then a point to 13px,
        // three dark grooves to take hold of.
        items.push(Item::Rect(RectItem { radius: 1.2, ..RectItem::new(RectPx { x: px - 5.5, y: tl.y - 2.0, w: 11.0, h: 7.5 }, head) }));
        items.push(Item::TriangleDown { r: RectPx { x: px - 5.5, y: tl.y + 5.3, w: 11.0, h: 5.7 }, color: head, radius: 0.3 });
        for (x, h) in [(px - 2.15, 4.1), (px - 0.4, 5.25), (px + 1.35, 4.1)] {
            line(items, x, tl.y + 1.0, h, 0.8, mix(CUT_HEAD, 0x0b0c0d, 0.55));
        }
        // The timecode rides the ruler row, centred under the line: white, black type.
        let tc = fmt_tc(self.t, self.fps);
        let chip = if cut.duration >= 3600.0 { tc.as_str() } else { &tc[3..] };
        let half = chip.chars().count() as f32 * 10.5 * MONO_ADV / 2.0 + 7.0;
        let cx = px.clamp(v.x + half, v.x + v.w - half);
        items.push(Item::Text(TextItem { align: Align::Center, valign: VAlign::Middle,
            bg: Some(TextBg { radius: 5.0, pad_x: 7.0, pad_y: 1.5, ..TextBg::new(hex_color(0xffffff)) }),
            ..TextItem::new(cx, lanes.keys.y + 5.5, 10.5, hex_color(0x000000), chip) }));
        for r in picked {
            // The renderer places the band inside this shape. Keeping the clip's
            // own bounds prevents the gutter and neighbouring clips cutting it off.
            items.push(Item::Rect(RectItem { radius: 7.0, border_w: 2.0, border_color: hex_color(0xffffff), ..RectItem::new(r, [0.0; 4]) }));
        }
        // The rubber band: a faint accent wash with a 1px accent edge.
        if let Some(b) = self.cut_band_rect() {
            items.push(Item::Rect(RectItem::new(b, [ACCENT[0], ACCENT[1], ACCENT[2], 0.18])));
            items.push(Item::Rect(RectItem { border_w: 1.0, border_color: ACCENT, ..RectItem::new(b, [0.0; 4]) }));
        }
        items.push(Item::Clip(None));
    }
}

/// The scrub panel's pictograms. The renderer draws rects and triangles,
/// not paths, so each is built from those on a 16px box about its centre.
#[derive(Clone, Copy)]
pub(crate) enum Icon { Info, Keyframe, Bookmark, TrackFilm, TrackSpeaker, Subtitle, Segments, In, Out, Split, Trash, SnapKeyframe, Flag, Film, Speaker, Caption, List, Grid, StepBack, StepFwd, KeyBack, KeyFwd, ZoomOut, ZoomIn }

/// Figma frame/type palette. Key status is independent of picture type.
const FRAME_KEY: u32 = 0x00ff26;
const FRAME_I: u32 = 0xf6ff00;
const FRAME_P: u32 = 0xff00d5;
const FRAME_B: u32 = 0x00d0ff;

fn frame_color(kind: char, key: bool) -> [f32; 4] {
    hex_color(if key {FRAME_KEY} else {match kind {'I'=>FRAME_I,'P'=>FRAME_P,'B'=>FRAME_B,_=>0x969da5}})
}

/// Cells appear at close zoom; medium zoom uses bottom-aligned frame-type ticks.
fn draw_frame_marker(items: &mut Vec<Item>, r: RectPx, kind: char, key: bool, index: usize) {
    if r.w < 10.0 { return; }
    let color = hex_color(if key { FRAME_KEY } else {
        match kind { 'I' => FRAME_I, 'P' => FRAME_P, 'B' => FRAME_B, _ => 0x969da5 }
    });
    if r.w < 32.0 {
        // Match the design's short B / medium P / tall keyframe rhythm.
        // Leave a little air below the shared baseline and above the tallest tick.
        let h: f32 = if key { 32.0 } else { match kind { 'I' => 26.0, 'P' => 20.0, _ => 12.0 } };
        let h = h.min((r.h - 10.0).max(0.0));
        items.push(Item::Rect(RectItem::new(
            RectPx { x: r.x + 1.0, y: r.y + r.h - 5.0 - h, w: 2.0, h }, color)));
        return;
    }
    let cell = RectPx { x: r.x + 1.0, y: r.y + 1.0, w: (r.w - 2.0).max(1.0), h: r.h - 2.0 };
    if r.w >= 32.0 {
        items.push(Item::Rect(RectItem { radius: 4.0, border_w: 1.0, border_color: color,
            ..RectItem::new(cell, hex_color(0x1b1f22)) }));
    }
    items.push(Item::Rect(RectItem { radius: 2.0, ..RectItem::new(
        RectPx { w: if r.w >= 32.0 { 5.0 } else { 2.0 }, ..cell }, color) }));
    if r.w >= 32.0 {
        // Geometric diamond rather than a font glyph: fonts need not contain it.
        if key {
            for (dy, width) in [(0.0, 1.0), (1.0, 3.0), (2.0, 5.0), (3.0, 3.0), (4.0, 1.0)] {
                for x in [cell.x + 9.0 - width / 2.0, cell.x + 9.0 + width / 2.0 - 1.0] {
                    items.push(Item::Rect(RectItem::new(RectPx { x, y: cell.y + 8.0 + dy, w: 1.0, h: 1.0 }, color)));
                }
            }
        }
        items.push(Item::Text(TextItem { max_width: Some(r.w - 16.0),
            ..TextItem::new(cell.x + if key { 16.0 } else { 8.0 }, cell.y + 6.0, 8.0, color, kind.to_string()) }));
    }
    if r.w >= 80.0 {
        items.push(Item::Text(TextItem { align: Align::Right, max_width: Some(r.w - 34.0),
            ..TextItem::new(cell.x + cell.w - 8.0, cell.y + 6.0, 8.0, hex_color(0x969da5), format!("{index:03}")) }));
    }
}

fn draw_split_icon(items: &mut Vec<Item>, cx: f32, cy: f32, color: [f32; 4], scale: f32) {
    for y in [-8.0, -2.0, 4.0] {
        items.push(Item::Rect(RectItem { radius: 0.75 * scale,
            ..RectItem::new(RectPx { x: cx - 0.75 * scale, y: cy + y * scale,
                w: 1.5 * scale, h: 4.0 * scale }, color) }));
    }
    for (x, left) in [(-8.0, true), (3.0, false)] {
        items.push(Item::Triangle { r: RectPx { x: cx + x * scale, y: cy - 4.0 * scale,
            w: 5.0 * scale, h: 8.0 * scale }, color, left, radius: 0.0 });
    }
}

pub(crate) fn draw_icon(items: &mut Vec<Item>, icon: Icon, cx: f32, cy: f32, color: [f32; 4]) {
    let bar = |items: &mut Vec<Item>, x: f32, y: f32, w: f32, h: f32| {
        items.push(Item::Rect(RectItem { radius: 0.75, ..RectItem::new(RectPx { x: cx + x, y: cy + y, w, h }, color) }));
    };
    let stroke = |items: &mut Vec<Item>, a: (f32, f32), b: (f32, f32)| {
        let steps = ((b.0 - a.0).abs().max((b.1 - a.1).abs()) * 3.0).ceil() as usize;
        for i in 0..=steps {
            let t = i as f32 / steps.max(1) as f32;
            bar(items, a.0 + (b.0 - a.0) * t - 0.65, a.1 + (b.1 - a.1) * t - 0.65, 1.3, 1.3);
        }
    };
    match icon {
        Icon::Bookmark => {
            items.push(Item::Rect(RectItem { radius: 1.6, border_w: 1.0, border_color: color,
                ..RectItem::new(RectPx { x: cx - 6.0, y: cy - 6.0, w: 12.0, h: 12.0 }, [0.0; 4]) }));
            for (a, b) in [((-3.3, -6.0), (-3.3, 3.3)), ((-3.3, 3.3), (0.0, 1.6)),
                ((0.0, 1.6), (3.3, 3.3)), ((3.3, 3.3), (3.3, -6.0))] { stroke(items, a, b); }
        }
        Icon::TrackFilm => {
            items.push(Item::Rect(RectItem { radius: 0.75, border_w: 1.0, border_color: color,
                ..RectItem::new(RectPx { x: cx - 6.0, y: cy - 5.0, w: 12.0, h: 10.0 }, [0.0; 4]) }));
            for x in [-3.7, 2.7] { bar(items, x, -5.0, 1.0, 10.0); }
            for y in [-2.5, 0.0, 2.5] {
                bar(items, -6.0, y - 0.5, 2.8, 1.0);
                bar(items, 3.2, y - 0.5, 2.8, 1.0);
            }
        }
        Icon::TrackSpeaker => {
            for (a, b) in [((-5.5, -2.3), (-3.5, -2.3)), ((-3.5, -2.3), (-0.5, -5.5)),
                ((-0.5, -5.5), (-0.5, 5.5)), ((-0.5, 5.5), (-3.5, 2.3)),
                ((-3.5, 2.3), (-5.5, 2.3)), ((-5.5, 2.3), (-5.5, -2.3))] { stroke(items, a, b); }
            for (x, radius) in [(1.5, 2.5), (3.2, 4.3)] {
                for i in 0..12 {
                    let a = -0.8 + i as f32 * 1.6 / 12.0;
                    let b = -0.8 + (i + 1) as f32 * 1.6 / 12.0;
                    stroke(items, (x + radius * (a.cos() - 0.7), radius * a.sin()),
                        (x + radius * (b.cos() - 0.7), radius * b.sin()));
                }
            }
        }
        Icon::Subtitle => {
            items.push(Item::Rect(RectItem { radius: 1.0, border_w: 1.0, border_color: color,
                ..RectItem::new(RectPx { x: cx - 6.0, y: cy - 5.5, w: 12.0, h: 11.0 }, [0.0; 4]) }));
            stroke(items, (-2.5, 2.5), (0.0, -2.5));
            stroke(items, (0.0, -2.5), (2.5, 2.5));
            bar(items, -1.7, 0.4, 3.4, 1.0);
        }
        // An arrow running into a bracket: the range starts / ends here.
        Icon::In | Icon::Out => {
            let m = if matches!(icon, Icon::In) { 1.0 } else { -1.0 };
            let at = |x: f32, w: f32| if m > 0.0 { x } else { -x - w };
            bar(items, at(0.0, 1.5), -8.0, 1.5, 16.0);
            bar(items, at(0.0, 6.0), -8.0, 6.0, 1.5);
            bar(items, at(0.0, 6.0), 6.5, 6.0, 1.5);
            bar(items, at(-8.0, 6.0), -0.75, 6.0, 1.5);
            stroke(items, (-5.0 * m, -3.5), (-1.5 * m, 0.0));
            stroke(items, (-1.5 * m, 0.0), (-5.0 * m, 3.5));
        }
        // Two outward arrows around a dashed playhead, matching the supplied icon.
        Icon::Split => draw_split_icon(items, cx, cy, color, 1.0),
        Icon::Trash => {
            stroke(items, (-5.5, -5.5), (5.5, 5.5));
            stroke(items, (5.5, -5.5), (-5.5, 5.5));
        }
        // A keyframe diamond locked to a vertical snap line.
        Icon::SnapKeyframe => {
            bar(items, -0.75, -8.0, 1.5, 16.0);
            for (size, ink) in [(5.7, color), (4.3, hex_color(CUT_BAR))] {
                for (x, left) in [(-size, true), (0.0, false)] {
                    items.push(Item::Triangle { r: RectPx { x: cx + x, y: cy - size, w: size, h: size * 2.0 }, color: ink, left, radius: 0.0 });
                }
            }
        }
        Icon::Segments => {
            for (x, w) in [(-7.0, 5.0), (0.0, 7.0)] {
                items.push(Item::Rect(RectItem { radius: 1.5, border_w: 1.0, border_color: color,
                    ..RectItem::new(RectPx { x: cx + x, y: cy - 5.0, w, h: 10.0 }, [0.0; 4]) }));
            }
        }
        Icon::Flag => {
            bar(items, -4.0, -6.5, 1.0, 13.0);
            bar(items, -3.0, -5.5, 7.0, 1.0);
            bar(items, -3.0, 0.0, 7.0, 1.0);
            stroke(items, (3.5, -5.0), (1.5, -2.5));
            stroke(items, (1.5, -2.5), (3.5, 0.5));
        }
        Icon::Film => {
            items.push(Item::Rect(RectItem { radius: 1.0, border_w: 1.0, border_color: color,
                ..RectItem::new(RectPx { x: cx - 7.0, y: cy - 5.5, w: 14.0, h: 11.0 }, [0.0; 4]) }));
            bar(items, -4.0, -5.5, 1.0, 11.0);
            bar(items, 3.0, -5.5, 1.0, 11.0);
            bar(items, -7.0, -0.5, 14.0, 1.0);
            for y in [-3.0, 2.0] {
                bar(items, -7.0, y, 3.0, 1.0);
                bar(items, 4.0, y, 3.0, 1.0);
            }
        }
        Icon::Speaker => {
            bar(items, -8.0, -3.0, 4.0, 6.0);
            items.push(Item::Triangle { r: RectPx { x: cx - 7.0, y: cy - 7.0, w: 8.0, h: 14.0 }, color, left: true, radius: 0.5 });
            bar(items, 3.5, -3.0, 1.5, 6.0);
            bar(items, 6.5, -5.5, 1.5, 11.0);
        }
        Icon::Caption => {
            items.push(Item::Rect(RectItem { radius: 1.5, border_w: 1.5, border_color: color,
                ..RectItem::new(RectPx { x: cx - 8.0, y: cy - 6.0, w: 16.0, h: 12.0 }, [0.0; 4]) }));
            bar(items, -5.0, -1.75, 3.5, 1.5);
            bar(items, 0.5, -1.75, 4.0, 1.5);
            bar(items, -5.0, 1.5, 6.0, 1.5);
        }
        Icon::Info => {
            items.push(Item::Rect(RectItem { radius: 7.5, border_w: 1.3, border_color: color,
                ..RectItem::new(RectPx { x: cx - 7.5, y: cy - 7.5, w: 15.0, h: 15.0 }, [0.0; 4]) }));
            bar(items, -0.75, -4.0, 1.5, 1.5);
            bar(items, -0.75, -0.5, 1.5, 4.5);
        }
        Icon::Keyframe => {
            let points = [(0.0, -7.0), (5.0, 0.0), (0.0, 7.0), (-5.0, 0.0), (0.0, -7.0)];
            for edge in points.windows(2) { stroke(items, edge[0], edge[1]); }
        }
        // A frame: one point against a bar. A keyframe: two points. A chapter: a flag.
        Icon::StepBack | Icon::StepFwd => {
            let m = if matches!(icon, Icon::StepBack) { -1.0 } else { 1.0 };
            let at = |x: f32, w: f32| if m > 0.0 { x } else { -x - w };
            bar(items, at(4.5, 1.5), -5.5, 1.5, 11.0);
            items.push(Item::Triangle { r: RectPx { x: cx + at(-4.5, 8.0), y: cy - 5.5, w: 8.0, h: 11.0 }, color, left: m < 0.0, radius: 0.5 });
        }
        Icon::KeyBack | Icon::KeyFwd => {
            let m = if matches!(icon, Icon::KeyBack) { -1.0 } else { 1.0 };
            let center = -3.5 * m;
            let points = [(center, -6.0), (center + 4.0, 0.0), (center, 6.0), (center - 4.0, 0.0), (center, -6.0)];
            for edge in points.windows(2) { stroke(items, edge[0], edge[1]); }
            stroke(items, (3.0 * m, -5.0), (7.0 * m, 0.0));
            stroke(items, (7.0 * m, 0.0), (3.0 * m, 5.0));
        }
        Icon::List => {
            for y in [-3.5, -0.5, 2.5] { bar(items, -5.0, y, 10.0, 1.0); }
        }
        // A magnifier: a 10px ring about (−1, −1) with a − or + inside, and a
        // handle running to the lower right — a stair of 1.5px squares, the
        // nearest thing to a diagonal the rect primitive allows.
        Icon::ZoomOut | Icon::ZoomIn => {
            items.push(Item::Rect(RectItem { radius: 5.0, border_w: 1.1, border_color: color,
                ..RectItem::new(RectPx { x: cx - 6.0, y: cy - 6.0, w: 10.0, h: 10.0 }, [0.0; 4]) }));
            bar(items, -3.0, -1.55, 4.0, 1.1);
            if matches!(icon, Icon::ZoomIn) { bar(items, -1.55, -3.0, 1.1, 4.0); }
            for i in 0..3 {
                let d = 2.6 + i as f32 * 1.2;
                bar(items, d - 0.7, d - 0.7, 1.4, 1.4);
            }
        }
        Icon::Grid => {
            for (x, y) in [(-6.5, -6.5), (0.5, -6.5), (-6.5, 0.5), (0.5, 0.5)] {
                items.push(Item::Rect(RectItem { radius: 1.5, border_w: 1.0, border_color: color, ..RectItem::new(RectPx { x: cx + x, y: cy + y, w: 5.5, h: 5.5 }, [0.0; 4]) }));
            }
        }
    }
}

/// The design's small-caps section label.
// Keep the explicit geometry/pipeline inputs at this boundary.
#[allow(clippy::too_many_arguments)]
fn inspector_label(items: &mut Vec<Item>, x: f32, y: f32, px: f32, color: [f32; 4], text: impl Into<String>, align: Align, width: f32) {
    let mono = px == 10.0 || px == 15.0;
    items.push(Item::Text(TextItem { inspector: if mono { 0 } else if px == 12.0 { 2 } else { 1 }, header: mono,
        tracking: if mono { 0.0 } else { 0.0337 }, valign: VAlign::Middle, align, max_width: Some(width),
        ..TextItem::new(x, y, px, color, text) }));
}

fn caps_label(items: &mut Vec<Item>, x: f32, y: f32, text: &str) {
    items.push(Item::Text(TextItem { inspector: 3, valign: VAlign::Middle, tracking: 0.9323,
        ..TextItem::new(x, y, 10.5, mix(CUT_BG, 0xffffff, 0.42), text) }));
}

/// `fg` at `alpha` over `bg`, composited in sRGB — the design's numbers.
/// The renderer blends in linear light, where the same alpha reads far
/// brighter, so translucent design tokens over a KNOWN ground are baked
/// to the opaque colour they were meant to produce.
/// Linear blend of two premixed colours by `t` (0 = `a`, 1 = `b`).
fn lerp4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

pub(crate) fn mix(bg: u32, fg: u32, alpha: f32) -> [f32; 4] {
    let (b, f) = (hex_color(bg), hex_color(fg));
    [b[0] + (f[0] - b[0]) * alpha, b[1] + (f[1] - b[1]) * alpha, b[2] + (f[2] - b[2]) * alpha, 1.0]
}

/// Greedy word wrap by character count, for the one place the UI sets a
/// paragraph (the renderer has no wrapping; `max_width` still guards it).
fn wrap_text(text: &str, columns: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= columns => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

const CUT_TOOLBAR_H: f32 = 50.0;
/// Minimum width for Timeline's right inspector.
const CUT_COLUMNS_MIN_W: f32 = 1000.0;
const CUT_TIMELINE_H: f32 = 198.0;
/// Short windows drop the chapter and audio rows.
const CUT_TIMELINE_COMPACT_H: f32 = 126.0;
const CUT_FULL_MIN_H: f32 = 640.0;
const CUT_SIDE_W: f32 = 300.0;
/// The inspector's chapter list: row pitch, card height, the strip the
/// scroll bar takes, and the wheel travel worth one row.
const CHAPTER_ROW_PITCH: f32 = 52.0;
const CHAPTER_CARD_H: f32 = 104.0;
const CHAPTER_BAR_GUTTER: f32 = 9.0;
const CHAPTER_WHEEL_PX: f32 = 26.0;
/// The icon gutter left of the rows, and the pad right of them.
const CUT_GUTTER: f32 = 56.0;
const CUT_PAD: f32 = 16.0;
/// How far from a clip's edge a press still takes hold of it: the drawn
/// grip sits 3–7px inside the edge, so this covers it with room to spare.
const CUT_GRIP: f32 = 12.0;
// The Timeline Edit design's tokens, sRGB hex (its oklch values converted).
const CUT_BG: u32 = 0x0e0f10;
/// Stacked current-chapter tag and transport readout (35:24 / 73:126).
const CUT_CHAPTER_TAG: u32 = 0xd00070;
/// The selected Figma transport/toolbar uses a black ground.
const CUT_BAR: u32 = 0x000000;
/// The lit tab / toggle ground: the app's TOOL_BG.
const CUT_TOOL_ON: u32 = 0x0b1926;
/// The inspector's segmented controls: a hairlined housing on a near-black ground.
const CUT_SEG_BG: u32 = 0x131313;
const CUT_SEG_EDGE: u32 = 0x2d2d2d;
const CUT_TL: u32 = 0x161515;
/// The inspector's segment rows.
const CUT_LANE: u32 = 0x151719;
/// A kept piece of picture, and of sound (alternating, so neighbours part).
const CUT_FILM: u32 = 0x25282b;
const CUT_SOUND: u32 = 0x0c1d2f;
const CUT_SOUND_ALT: u32 = 0x0f2438;
/// The top of a sound clip's vertical gradient (#112a42 → `CUT_SOUND`).
const CUT_SOUND_TOP: u32 = 0x112a42;
const CUT_WAVE: u32 = 0x5db0f5;
/// In is blue, out is red; the cut button a lighter red.
const CUT_IN: u32 = 0x4aa3ee;
const CUT_OUT: u32 = 0xff6a72;
/// The playhead and the keyframes the selection snapped to.
const CUT_HEAD: u32 = 0xf2f3f4;
const CUT_INK: u32 = 0xededec;
/// Chapters and the keyframe chip.
const CUT_AMBER: u32 = 0xe9ac00;
const CUT_AMBER_INK: u32 = 0x1a1408;
/// Lossless / snapped.
const CUT_GREEN: u32 = 0x35c15f;
/// Warnings only: long GOPs, what snapping costs, the cut button.
const CUT_CORAL: u32 = 0xf08566;
const CUT_CORAL_INK: u32 = 0xf5b3a0;
const CUT_CUE: u32 = 0xc1a9ee;
/// A chapter flag already passed; the snap lamp.
const CUT_FLAG_PAST: u32 = 0x393a3a;
pub(crate) const ENCODE_BADGE_FILL: u32 = 0xe4d3ff;
const CUT_LAMP: u32 = 0x20c45f;
/// Mode and session header (Figma 77:778).
const TAB_W: f32 = 113.;
const TAB_H: f32 = 30.;
const TAB_GAP: f32 = 4.;

#[derive(Clone, Copy)]
struct Workspace {
    /// The width the source panel occupies this frame (0 while hidden,
    /// in between while it slides).
    rail: f32,
    /// The panel's own width; `list` and `inspector` are this wide and
    /// start at `rail - panel`.
    panel: f32,
    /// The rail is the collapsed strip (`RAIL_MINI_W`): `list` is then the
    /// keycap column and `source_row` a keycap, not a card.
    mini: bool,
    canvas: RectPx,
    surface: Canvas,
    list: RectPx,
    /// The visible part of the focused inspector (its content is
    /// `RAIL_INSPECTOR_H` tall, anchored at the top, clipped to this).
    inspector: RectPx,
    /// The grip strip along the inspector's top edge; zero-sized when
    /// the rail has no inspector at all.
    grip: RectPx,
    transport: RectPx,
    /// Cut mode only (zero-sized otherwise): the lanes panel under the
    /// transport and the inspector column right of the canvas.
    timeline: RectPx,
    side: RectPx,
}
impl Workspace {
    fn source_list_clip(&self) -> RectPx {
        let end = if self.timeline.h > 0. { self.transport.y } else { self.transport.y + self.transport.h };
        RectPx { x: 0., y: self.list.y, w: self.rail, h: self.list.h.min(end - self.list.y).max(0.) }
    }


    /// `lift` is how far cut mode's lanes grow upward past their base
    /// height (frame detail, the encode rail); everything above moves with it.
    // Keep the explicit geometry/pipeline inputs at this boundary.
    #[allow(clippy::too_many_arguments)]
    fn new(vp: (f32, f32), visible: bool, cut: bool, sources: bool, lift: f32, slide: f32, side_slide: f32, detail_slide: f32, source_width: Option<f32>) -> Self {
        let (w, h) = vp;
        let none = RectPx { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
        // `rail` is what the layout gives the panel this frame; `panel` is
        // the panel's own width, and its rects start at `rail - panel` so
        // a half-open rail is the right-hand part of a whole one.
        let full = source_width.unwrap_or(SOURCES_DEFAULT_W).clamp(RAIL_MIN_W, (w * 0.45).clamp(180.0, 480.0));
        let panel = if !visible || slide <= 0.0 { 0.0 } else { full };
        // Hidden, the rail is still the mini strip: the toggle and one
        // keycap per clip, so the sources stay one click away.
        let rail = if !visible { 0.0 } else { sliding_rail_width(full, slide) };
        let mini = visible && panel <= 0.0;
        let ox = rail - panel;
        let summary_h = if cut && panel > 0. { crate::processor_gui::SOURCE_SUMMARY_H } else { 0. };
        let list_y = HEADER_H + summary_h + RAIL_HEAD_H + SOURCE_LIST_TOP_PAD;
        let list_of = |bottom: f32, grip_y: f32| if mini {
            RectPx { x: 0.0, y: list_y, w: RAIL_MINI_W, h: (bottom - list_y).max(RAIL_MINI_PITCH) }
        } else {
            RectPx { x: ox, y: list_y, w: panel, h: (grip_y - RAIL_FOOTER_H - list_y).max(SOURCE_H) }
        };
        if visible && cut {
            // Timeline Edit (12:2): the source rail, the canvas and the
            // inspector share the top; the transport and the lanes run the
            // full width underneath (compact lanes on short windows).
            let lanes = if h >= CUT_FULL_MIN_H { CUT_TIMELINE_H } else { CUT_TIMELINE_COMPACT_H } + lift;
            // The inspector keeps its width and slides past the right edge;
            // `side_in` is the part still inside, which the canvas reclaims.
            let side_w = if w >= CUT_COLUMNS_MIN_W { CUT_SIDE_W } else { 0.0 };
            let side_in = (side_w * slide_ease(side_slide)).round();
            let side = if side_in > 0.0 { side_w } else { 0.0 };
            let surface = Canvas::layout(RectPx { x:rail, y:HEADER_H, w:Canvas::column_width(w, rail, side_in), h:(h-CUT_STATUS_H-HEADER_H).max(0.) },
                Some(BarPosition::Below), Some(TimelineAttachment { x:0.,width:w,transport_height:CUT_TOOLBAR_H,lanes_height:lanes }));
            let attached = surface.timeline.unwrap();
            let transport_y = attached.transport.y;
            let top = (transport_y - CUT_HEADER_H).max(1.0);
            let (grip, inspector) = Self::detail(ox, panel, h, list_y, transport_y, detail_slide, true);
            return Self {
                rail, panel, mini, inspector, grip,
                list: list_of(transport_y, grip.y),
                canvas: surface.r, surface,
                side: RectPx { x: w - side_in, y: CUT_HEADER_H, w: side, h: top },
                transport: attached.transport,
                timeline: attached.lanes,
            };
        }
        let width = if visible && sources { Canvas::column_width(w, rail, 0.) } else { (w - rail).max(1.) };
        let bounds = RectPx { x: rail, y: if visible { HEADER_H } else { 0. }, w: width,
            h: if visible { (h - HEADER_H - STATUS_H).max(0.) } else { h } };
        let surface = Canvas::layout(bounds, visible.then_some(if sources { BarPosition::Below } else { BarPosition::Above }),
            visible.then_some(TimelineAttachment { x:rail,width:w-rail,transport_height:TRANSPORT_H,lanes_height:0. }));
        let canvas = surface.r;
        // The shorter Sources inspector extends down to the workspace footer.
        let (grip, inspector) = Self::detail(ox, panel, h, list_y, h - STATUS_H - if sources { 0. } else { RAIL_ACTIONS_H }, detail_slide, sources);
        Self {
            rail, panel, mini, canvas, surface, inspector, grip, timeline: none, side: none,
            list: list_of(h - STATUS_H, grip.y),
            transport: surface.timeline.map_or(none, |t| t.transport),
        }
    }

    /// The grip strip and the visible part of the focused inspector above
    /// `bottom`: the inspector folds down behind what is under it as
    /// `detail_slide` goes to 0, the grip riding on its top edge. There is
    /// no inspector at all unless the rail between `list_y` and `bottom`
    /// holds one source card, the footer, the grip and the panel: the
    /// list never shrinks below a card, so on a shorter rail (cut mode's
    /// ends at the transport) the panel would ride over what is under it.
    fn detail(ox: f32, panel: f32, h: f32, list_y: f32, bottom: f32, detail_slide: f32, sources: bool) -> (RectPx, RectPx) {
        let none = RectPx { x: ox, y: bottom, w: panel, h: 0.0 };
        let (height, grip_height) = if sources { (146., 10.) } else { (RAIL_INSPECTOR_H, RAIL_GRIP_H) };
        let needed = SOURCE_H + RAIL_FOOTER_H + grip_height + height;
        if panel < SOURCE_COMPACT_W || h < 800.0 || bottom - list_y < needed { return (none, none); }
        let shown = (height * slide_ease(detail_slide)).round();
        let inspector = RectPx { x: ox, y: bottom - shown, w: panel, h: shown };
        let grip = RectPx { x: ox, y: inspector.y - grip_height, w: panel, h: grip_height };
        (grip, inspector)
    }
}

/// Where the user was going when the in-place mask editor asked about
/// unapplied strokes.
#[derive(Clone, Debug, PartialEq)]
enum Leave { Close, Tool(WorkspacePage), Focus(String) }
/// An in-place detection's outcome, waiting on the user.
enum Detection {
    Proposal(DetectionReview),
    Nothing(String),
}

const DETECT_OFFSET_MIN: i8 = -2;
const DETECT_OFFSET_MAX: i8 = 8;
const DETECT_PREVIEW_PIXEL: u8 = 100;
const DETECT_REVIEW_WIDE_W: f32 = 460.;

struct DetectionReview {
    preview: Mask,
    original: Vec<u8>,
    region: [usize; 4],
    offset: i8,
    evidence: Option<crate::watermark::Evidence>,
    sensitivity: u8,
    weak: bool,
    added: usize,
    samples: usize,
    barely_changes: bool,
}

impl DetectionReview {
    fn refresh(&mut self, mask: &Mask) {
        let [x, y, w, h] = self.region;
        let stride = mask.width as usize;
        let adjusted = mask::offset_proposal(&self.original, stride, self.region, self.offset);
        // Reserve the intermediate value for new pixels, including when the
        // existing processor mask carries fractional coverage.
        let mut preview: Vec<_> = mask.pixels.iter().map(|&p| if p == 0 { 0 } else { 255 }).collect();
        self.added = 0;
        for (row, adjusted) in preview.chunks_exact_mut(stride).skip(y).take(h)
            .zip(adjusted.chunks_exact(w))
        {
            for (pixel, &mark) in row[x..x + w].iter_mut().zip(adjusted) {
                if mark != 0 && *pixel == 0 {
                    *pixel = DETECT_PREVIEW_PIXEL;
                    self.added += 1;
                }
            }
        }
        self.preview.pixels = std::sync::Arc::new(preview);
        self.preview.revision += 1;
    }
}
#[derive(Clone, Copy)]
enum Action { OpenPipeline, LaunchEditor(bool), ResetEdit, ApplyEdit, CancelEdit, DetectRun, DetectDiscard, DetectAccept, DetectOffset(i8), DetectWhere(bool), DetectRange(u8), DetectRetry(u8), LeaveDiscard, LeaveKeep, LeaveApply, Erase(bool), MaskView(u8), BrushPreset(u16), InvertMask, ClearMask, Fullscreen, CopySource, SaveChanges, ToggleSources, ToggleTheme, ToggleInspector, ToggleDetail, Tool(WorkspacePage), View(Mode), Autodetect, DetectionArea, UndoMask, RedoMask, Brush(bool), Save, Export, Param(bool), Cut(CutAction) }
#[derive(Clone, Copy, PartialEq)]
enum CutAction { TogglePosters, FrameChanges(bool), TimeDisplay(bool),
    // Set in / out: no key or button reaches these while the feature is disabled.
    #[allow(dead_code)] In, #[allow(dead_code)] Out,
    /// `B` (true) / `E`: trim the clip under the playhead to start / end there.
    Trim(bool),
    /// The start (-1) / end (1) of the clip under the playhead.
    ClipEdge(i32), NextClip, SelectAll,
    Split, ToggleSplit, Join, Apply, DeletePicked, Undo, Export, SaveProject, EncodeAll, Encode(f64), Snap(Snap), Play, Zoom(bool), Step(i32), Keyframe(i32), Chapter(i32) }
/// `hint` is the key cap a cut-mode button carries ("" for none).
type Control = crate::canvas::Button<Action>;
pub(crate) fn contains(r: RectPx, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}
fn inset_rect(r: RectPx, pad: f32) -> RectPx {
    let pad = pad.min((r.w - 1.0).max(0.0) / 2.0).min((r.h - 1.0).max(0.0) / 2.0);
    RectPx { x: r.x + pad, y: r.y + pad, w: r.w - pad * 2.0, h: r.h - pad * 2.0 }
}
// Keep the explicit geometry/pipeline inputs at this boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ui_label(items: &mut Vec<Item>, x: f32, y: f32, px: f32, color: [f32; 4], text: impl Into<String>, align: Align, width: f32) {
    items.push(Item::Text(TextItem { interface: true, align, valign: VAlign::Middle, max_width: Some(width.max(0.0)),
        ..TextItem::new(x, y, px, color, text) }));
}
const FOOTER_GAP: f32 = 5.;
pub(crate) const FOOTER_BUTTON_W: f32 = 108.;
pub(crate) fn footer_button(vp: (f32, f32), previous: Option<RectPx>, w: f32) -> RectPx {
    let x = previous.map_or(32., |r| r.x + r.w + FOOTER_GAP);
    RectPx { x, y: vp.1 - CUT_STATUS_H + (CUT_STATUS_H - 28.) / 2., w, h: 28. }
}

pub(crate) fn draw_panel_button(items: &mut Vec<Item>, r: RectPx, label: &str, key_label: &str, icon: bool, hovered: bool, disabled: bool) {
    let border = if disabled { 0x252525 } else if hovered { 0x555555 } else { 0x303030 };
    let ink = hex_color(if disabled { 0x686868 } else if hovered { 0xffffff } else { 0xc8c8c8 });
    let cy = r.y + r.h / 2.0;
    items.push(Item::Rect(RectItem { radius: 7.0, border_w: 1.0, border_color: hex_color(border),
        ..RectItem::new(r, hex_color(0x050506)) }));
    if icon { draw_split_icon(items, r.x + 13.0, cy, ink, 0.6); }
    let key_label = if r.w < 90. { "" } else { key_label };
    let key_w = if key_label.is_empty() { 0.0 } else if key_label.chars().count() > 1 { 29.0 } else { 23.0 };
    ui_label(items, r.x + if icon { 28.0 } else { 10.0 }, cy, 12.0, ink, label, Align::Left,
        r.w - if icon { 37.0 + key_w } else { 20.0 + key_w });
    if key_label.is_empty() { return; }
    let key = RectPx { x: r.x + r.w - key_w - 6.0, y: cy - 9.0, w: key_w, h: 18.0 };
    items.push(Item::Rect(RectItem { radius: 5.0, ..RectItem::new(key, hex_color(if disabled { 0x151515 } else { 0x1b1b1b })) }));
    ui_label(items, key.x + key.w / 2.0, cy, 10.0, ink, key_label, Align::Center, key.w);
}
pub(crate) fn draw_cut_footer_button(items: &mut Vec<Item>, r: RectPx, label: &str, key: &str, split: bool, hovered: bool, disabled: bool) {
    use figleaf::{ImagePaint, Paint, Rect, Shape, StrokeAlign, Text, paint::Align};
    use std::sync::LazyLock;
    if split {
        if hovered {
            items.push(Item::Shape(Shape::rect(Rect::new(r.x, r.y, r.w, r.h)).radius(9.).fill(hex_color(0x242424))));
        }
        items.push(Item::FooterSplit(r));
        return;
    }
    static JOIN: LazyLock<figleaf::Image> = LazyLock::new(|| crate::render::toolbar_icon_image(include_bytes!("../assets/frame-icons/footer-join.svg")));
    let destructive = label == "Delete";
    let accent = if disabled { 0x66686b } else if destructive { 0x854ae4 } else { 0xffffff };
    let ink = hex_color(if disabled { 0x85878a } else if destructive { accent } else { 0xf4f3ed });
    let opacity = if disabled { 0.48 } else { 1. };
    let bounds = figleaf::Rect::new(r.x, r.y, r.w, r.h);
    items.push(Item::Shape(Shape::rect(bounds).radius(9.)
        .fill(hex_color(if hovered && !disabled { 0x242424 } else { 0 }))
        .stroke(1., hex_color(accent), StrokeAlign::Inside).opacity(opacity)));
    let cy = r.y + r.h / 2.;
    let mut x = r.x + 8.;
    if label == "Join" {
        let width = 13.5;
        items.push(Item::Shape(Shape::rect(Rect::new(x, cy - 6.5, width, 13.))
            .paint(Paint::Image(ImagePaint::new(JOIN.clone()))).opacity(opacity)));
        x += width + 5.;
    } else if label == "Save" || destructive {
        // Actual SF Pro glyphs in the Figma instance: externaldrive and sparkles.
        let (glyph, width) = if destructive { ("􀆿", 13.) } else { ("􀤂", 17.) };
        let slot = Rect::new(x, r.y, width, r.h);
        items.push(Item::Label(Text::new(glyph, slot).font(1).size(11.5, 12.)
            .align(Align::Start, Align::Center).color([ink[0], ink[1], ink[2], opacity])));
        x += width + 3.;
    }
    let cap = if destructive { 24. } else if key.chars().count() > 1 { 30. } else { 22. };
    let cap_x = r.x + r.w - cap - 3.;
    let end = if key.is_empty() { r.x + r.w - 3. } else { cap_x - 2. };
    let bounds = Rect::new(x, r.y, (end - x).max(1.), r.h);
    items.push(Item::Label(Text::new(label, bounds).font(1).size(11.5, 11.5).letter_spacing(0.0337)
        .align(Align::Start, Align::Center).color([ink[0], ink[1], ink[2], opacity]).clip(bounds)));
    if !key.is_empty() {
        use crate::canvas::CapStyle;
        let style = if destructive { CapStyle::Delete } else if label == "Join" { CapStyle::Join } else { CapStyle::Footer };
        let mut key_ink = hex_color(0xf3f3f1);
        key_ink[3] = opacity;
        ButtonBar::shortcut_cap(items, cap_x, cy - 11., cap, key, style, key_ink);
    }
}

pub(crate) fn footer_bar(items: &mut Vec<Item>, vp: (f32, f32)) {
    let r = RectPx { x: 0., y: vp.1 - STATUS_H, w: vp.0, h: STATUS_H };
    items.push(Item::Rect(RectItem::new(r, hex_color(0x000000))));
    items.push(Item::Rect(RectItem::new(RectPx { h: 1., ..r }, WORKSPACE_RULE)));
    items.push(Item::Rect(RectItem::new(RectPx { x: 22., y: r.y + (r.h - 20.) / 2., w: 1., h: 20. }, hex_color(0x605f5e))));
}

pub(crate) const SECTION_HEAD_H: f32 = 32.;

pub(crate) fn draw_sidebar_panel(items: &mut Vec<Item>, bounds: RectPx) {
    items.push(Item::Rect(RectItem { radius: 10., ..RectItem::new(bounds, hex_color(0x0f0f0f)) }));
}

pub(crate) fn sidebar_section_body(section: RectPx) -> RectPx {
    RectPx { y: section.y + SECTION_HEAD_H, h: (section.h - SECTION_HEAD_H).max(0.), ..section }
}

pub(crate) fn sidebar_heading(items: &mut Vec<Item>, x: f32, cy: f32, width: f32, title: &str, count: Option<usize>) {
    sidebar_heading_reserving(items, x, cy, width, title, count, 0.);
}

/// A section heading whose title stops `reserve` short of the count pill,
/// for a control that sits between them.
pub(crate) fn sidebar_heading_reserving(items: &mut Vec<Item>, x: f32, cy: f32, width: f32, title: &str, count: Option<usize>, reserve: f32) {
    let mut title_width = width - reserve;
    if let Some(count) = count {
        let count = count.to_string();
        let w = sidebar_count_w(count.len());
        let pill = RectPx { x: x + width - w, y: cy - 8., w, h: 16. };
        items.push(Item::Rect(RectItem { radius: 8., ..RectItem::new(pill, hex_color(0x222222)) }));
        inspector_label(items, pill.x + w / 2., cy, 12., hex_color(0xd1d1d1), count, Align::Center, w);
        title_width -= w + 6.;
    }
    items.push(Item::Text(TextItem { header: true, valign: VAlign::Middle, max_width: Some(title_width.max(0.)),
        ..TextItem::new(x, cy, 13., hex_color(SOURCE_INK), title) }));
}

fn sidebar_count_w(digits: usize) -> f32 { 29_f32.max(14. + digits as f32 * 8.) }

/// What a heading gives up for its Clear button: the button and its gap.
pub(crate) const SIDEBAR_CLEAR_RESERVE: f32 = 44.;

/// The Clear button of a list heading, left of the count pill: one
/// rectangle for drawing and hit testing. Same arguments as the heading.
pub(crate) fn sidebar_clear(x: f32, cy: f32, width: f32, count: usize) -> RectPx {
    let w = SIDEBAR_CLEAR_RESERVE - 6.;
    RectPx { x: x + width - sidebar_count_w(count.to_string().len()) - 6. - w, y: cy - 8., w, h: 16. }
}

pub(crate) fn draw_sidebar_clear(items: &mut Vec<Item>, r: RectPx, label: &str, hovered: bool, enabled: bool) {
    let live = hovered && enabled;
    inspector_label(items, r.x + r.w / 2., r.y + r.h / 2., 11., hex_color(if !enabled { 0x5a5a5a } else if live { 0xe6e6e6 } else { 0x9a9a9a }),
        label, Align::Center, r.w);
}

/// Layout input shared by the Process and Export pages.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PageViewport {
    pub size: (f32, f32),
    /// Canvas inset, including the compact strip exposed during the slide.
    pub sidebar_width: f32,
    pub panel_width: f32,
    pub panel_x: f32,
}

impl PageViewport {
    #[cfg(test)]
    pub fn new(size: (f32, f32), sidebar_visible: bool) -> Self {
        Self::sliding(size, SOURCES_DEFAULT_W, if sidebar_visible { 1. } else { 0. })
    }

    fn sliding(size: (f32, f32), width: f32, slide: f32) -> Self {
        let panel_width = width.min((size.0 * 0.45).clamp(SOURCES_DEFAULT_W, 480.));
        let sidebar_width = sliding_rail_width(panel_width, slide);
        Self {
            size, panel_width, sidebar_width,
            panel_x: if slide > 0. { sidebar_width - panel_width } else { -panel_width },
        }
    }

    pub fn panel_visible(self) -> bool { self.panel_x + self.panel_width > 0. }

    fn compact_button(self) -> RectPx {
        RectPx { x: 7., y: HEADER_H + 7., w: 30., h: 30. }
    }
}

fn sliding_rail_width(panel: f32, slide: f32) -> f32 {
    (RAIL_MINI_W + (panel - RAIL_MINI_W) * slide_ease(slide)).round()
}

pub(crate) fn slide_ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// The rail's white keycap: a 24px disc with the slot number in black.
pub(crate) fn draw_keycap(items: &mut Vec<Item>, cap: RectPx, n: usize, fill: [f32; 4]) {
    items.push(Item::Rect(RectItem { radius: cap.h / 2.0, ..RectItem::new(cap, fill) }));
    items.push(Item::Text(TextItem { header: true, align: Align::Center, valign: VAlign::Middle, max_width: Some(cap.w - 2.0),
        ..TextItem::new(cap.x + cap.w / 2.0, cap.y + cap.h / 2.0, 15.0, [0.0, 0.0, 0.0, fill[3]], n.to_string()) }));
}
/// The inspector's dashed hairline: rects, there is no line primitive.
pub(crate) fn draw_dashed_hairline(items: &mut Vec<Item>, x0: f32, x1: f32, y: f32) {
    let mut x = x0;
    while x < x1 {
        items.push(Item::Rect(RectItem::new(RectPx { x, y, w: 3.0_f32.min(x1 - x), h: 1.0 }, hex_color(INSPECTOR_DASH))));
        x += 6.0;
    }
}
/// A sidebar pane that can reverse direction while its grip is sliding.
pub(crate) struct SidebarFold {
    open: bool,
    started: Option<Instant>,
}

impl Default for SidebarFold {
    fn default() -> Self { Self { open: true, started: None } }
}

impl SidebarFold {
    pub(crate) fn fraction(&self) -> f32 {
        let progress = self.started.map_or(1., |at| (at.elapsed().as_secs_f32() / DETAIL_SLIDE_S).min(1.));
        if self.open { progress } else { 1. - progress }
    }

    pub(crate) fn toggle(&mut self) {
        let fraction = self.fraction();
        self.open = !self.open;
        let done = if self.open { fraction } else { 1. - fraction };
        self.started = Some(Instant::now() - std::time::Duration::from_secs_f32(done * DETAIL_SLIDE_S));
    }

    pub(crate) fn animating(&self) -> bool {
        self.started.is_some_and(|at| at.elapsed().as_secs_f32() < DETAIL_SLIDE_S)
    }
}

/// The grip, as the Figma draws it: an 8px #151515 strip along the
/// inspector's top edge under a 1px near-black line, with three 5×4 discs
/// (a #2a2a2a fill in a hairline #020202 outline) on a 6px pitch centred in
/// it. The strip sits at the bottom of the 14px hit area; the rest is the
/// rail's ground. Under the pointer the discs lighten.
pub(crate) fn draw_rail_grip(items: &mut Vec<Item>, grip: RectPx, panel: f32, hover: bool) {
    let strip = RectPx { x: grip.x, y: grip.y + grip.h - RAIL_GRIP_STRIP_H, w: panel, h: RAIL_GRIP_STRIP_H };
    items.push(Item::Rect(RectItem::new(RectPx { y: strip.y - 1.0, h: 1.0, ..strip }, hex_color(RAIL_GRIP_LINE))));
    items.push(Item::Rect(RectItem::new(strip, hex_color(RAIL_GRIP_BG))));
    let fill = hex_color(if hover { SOURCE_SUBTLE } else { RAIL_GRIP_DOT_FILL });
    let cx = grip.x + panel / 2.0;
    for k in -1..=1 {
        let (dw, dh) = RAIL_GRIP_DOT;
        let dot = RectPx { x: cx - dw / 2.0 + k as f32 * RAIL_GRIP_PITCH, y: strip.y + strip.h / 2.0 - dh / 2.0, w: dw, h: dh };
        items.push(Item::Rect(RectItem { radius: dh / 2.0, border_w: 0.75, border_color: hex_color(RAIL_GRIP_LINE),
            ..RectItem::new(dot, fill) }));
    }
}
pub(crate) fn hex_color(rgb: u32) -> [f32; 4] {
    [((rgb >> 16) & 255) as f32 / 255.0, ((rgb >> 8) & 255) as f32 / 255.0, (rgb & 255) as f32 / 255.0, 1.0]
}
fn intersect(a: RectPx, b: RectPx) -> RectPx {
    let (x0, y0) = (a.x.max(b.x), a.y.max(b.y));
    let (x1, y1) = ((a.x + a.w).min(b.x + b.w), (a.y + a.h).min(b.y + b.h));
    RectPx { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) }
}
/// Abner / Toolbar / Sidebar toggle (278:573): Finder's sidebar glyph — a
/// rounded frame with a narrow leading pane of three dots — on a neutral
/// #292929 plate while the panel is shown, bare while it is hidden. Rects
/// only: the renderer has no path primitive.
fn draw_sidebar_toggle(items: &mut Vec<Item>, r: RectPx, right: bool, shown: bool, hovered: bool) {
    if shown || hovered {
        items.push(Item::Rect(RectItem { radius: 5.0, ..RectItem::new(r, hex_color(if shown { 0x292929 } else { 0x1c1c1c })) }));
    }
    let ink = hex_color(if shown { 0xededec } else { 0x8f8f8f });
    let f = RectPx { x: r.x + 6.0, y: r.y + 6.0, w: 20.0, h: 16.0 };
    items.push(Item::Rect(RectItem { radius: 3.5, border_w: 1.5, border_color: ink, ..RectItem::new(f, [0.0; 4]) }));
    // The pane sits on the side the panel lives on (Side=Right mirrors it).
    let (bar, dots) = if right { (f.x + f.w - 8.0, f.x + f.w - 4.75) } else { (f.x + 6.5, f.x + 3.25) };
    items.push(Item::Rect(RectItem::new(RectPx { x: bar, y: f.y + 1.0, w: 1.5, h: f.h - 2.0 }, ink)));
    for k in 0..3 {
        items.push(Item::Rect(RectItem::new(RectPx { x: dots, y: f.y + 4.0 + k as f32 * 3.0, w: 1.5, h: 1.5 }, ink)));
    }
}
/// Shared workspace header, including its one-point bottom border.
const CUT_HEADER_H: f32 = 40.0;
pub(crate) const CUT_HEADER_BLUE: u32 = 0x0074e1;
pub(crate) const HEADER_H: f32 = CUT_HEADER_H;
/// Sources sidebar (278:584): 157px cards on a 12px gap, a 100px preview.
const SOURCE_H: f32 = 169.0;
/// A portrait preview's height stops at this fraction of the card's width
/// (a 4:3 landscape card's height).
const PORTRAIT_THUMB_MAX: f32 = 0.75;
/// Below this panel width the source cards put their label on the preview.
const SOURCE_OVERLAY_W: f32 = 260.0;
/// Below this the cards drop the label: preview and keycap only, the
/// heading drops its title, and the inspector and Duplicate go.
const SOURCE_COMPACT_W: f32 = 180.0;
/// The Sources rail's width until the user drags its edge: the narrowest that
/// still keeps the cards' name strip, the heading and the inspector.
const SOURCES_DEFAULT_W: f32 = SOURCE_COMPACT_W;
/// Below this the focused preview washes out under a big slot number.
const SOURCE_KEYCAP_W: f32 = 140.0;
/// The narrowest the rail's panel can be dragged.
const RAIL_MIN_W: f32 = 110.0;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SourceStage { Label, Overlay, Thumb, Keycap }

struct SourceRowMetrics {
    offset: f32,
    pitch: f32,
    thumb_width: f32,
    thumb_height: f32,
}

struct SourceRailLayout {
    list: RectPx,
    stage: SourceStage,
    mini: bool,
    rows: Vec<SourceRowMetrics>,
    scroll: f32,
    max_scroll: f32,
    visible: std::ops::Range<usize>,
}

impl SourceRailLayout {
    fn new(workspace: Workspace, videos: &[Video], requested_scroll: f32) -> Self {
        let list = workspace.list;
        let panel = workspace.panel;
        let stage = if panel >= SOURCE_OVERLAY_W { SourceStage::Label }
            else if panel >= SOURCE_COMPACT_W { SourceStage::Overlay }
            else if panel >= SOURCE_KEYCAP_W { SourceStage::Thumb }
            else { SourceStage::Keycap };
        let chrome = if stage == SourceStage::Label { 69. } else { 20. };
        let width = (panel - 32.).max(1.);
        let mut total = 0.;
        let rows: Vec<_> = videos.iter().map(|v| {
            let (iw, ih) = v.input_crop.map_or((v.info.width.max(1) as f32, v.info.height.max(1) as f32),
                |crop| (crop.w.max(1.), crop.h.max(1.)));
            let fit = width * ih / iw;
            // Overlay cards fit the source aspect including their four-point rim.
            let height = if stage == SourceStage::Overlay { ((width + 8.) * ih / iw).floor() - 8. } else { fit };
            let thumb_height = height.max(1.).min(fit).min(width * PORTRAIT_THUMB_MAX).min((list.h - chrome).max(1.));
            let pitch = if workspace.mini { RAIL_MINI_PITCH } else { thumb_height + chrome };
            let row = SourceRowMetrics { offset: total, pitch, thumb_height, thumb_width: thumb_height * iw / ih };
            total += pitch;
            row
        }).collect();
        let max_scroll = (total - list.h).max(0.);
        let scroll = requested_scroll.clamp(0., max_scroll);
        let first = rows.partition_point(|r| r.offset + r.pitch <= scroll);
        let end = rows.partition_point(|r| r.offset < scroll + list.h);
        Self { list, stage, mini: workspace.mini, rows, scroll, max_scroll, visible: first..end }
    }

    /// Keep the first keycap aligned with the partially scrolled row during the slide.
    fn mini_row(&self, index: usize) -> RectPx {
        let k = index as f32 - self.visible.start as f32;
        let offset = self.rows.get(self.visible.start).map_or(0., |row| row.offset);
        RectPx { x: (RAIL_MINI_W - 32.) / 2., y: self.list.y + k * RAIL_MINI_PITCH - (self.scroll - offset), w: 32., h: 32. }
    }

    fn card(&self, index: usize) -> SourceCardLayout {
        let m = &self.rows[index];
        let y = self.list.y + m.offset - self.scroll;
        if self.mini {
            let row = self.mini_row(index);
            return SourceCardLayout { row, bounds: row, thumb: row, preview: row, strip: None };
        }
        let row = RectPx { x: self.list.x + 12., y, w: self.list.w - 24., h: m.pitch - 12. };
        let centered = |width| row.x + (row.w - width) / 2.;
        let thumb = RectPx { x: centered(m.thumb_width), y: y + 4., w: m.thumb_width, h: m.thumb_height };
        let min_width = if self.stage < SourceStage::Thumb { row.w.min(156.) } else { 0. };
        let w = (thumb.w + 8.).max(min_width);
        let bounds = RectPx { x: centered(w), w, ..row };
        let overlay = self.stage == SourceStage::Overlay;
        let preview = if overlay { RectPx { x: bounds.x + 4., w: bounds.w - 8., ..thumb } } else { thumb };
        let strip = overlay.then(|| RectPx { y: preview.y + preview.h - 38., h: 38., ..preview });
        SourceCardLayout { row, bounds, thumb, preview, strip }
    }
}

struct SourceCardLayout {
    row: RectPx,
    bounds: RectPx,
    thumb: RectPx,
    preview: RectPx,
    strip: Option<RectPx>,
}

impl SourceCardLayout {
    fn remove_button(&self) -> RectPx {
        RectPx { x: self.bounds.x + self.bounds.w - 28., y: self.bounds.y + 4., w: 24., h: 24. }
    }
}

/// The app's rows the design leaves out: the footer line above the
/// inspector and the Duplicate / Add files buttons under it.
pub(crate) const RAIL_FOOTER_H: f32 = 36.0;
/// The sidebar's slide, seconds (the design's "panels slide outward over 200 ms").
const RAIL_SLIDE_S: f32 = 0.2;
const FULLSCREEN_RAIL_EDGE: f32 = 4.;
const FULLSCREEN_RAIL_GRACE: f32 = 32.;
/// The rail's heading strip under the header: "Sources N" and the sidebar
/// toggle, which lives in the rail rather than the header.
const SOURCE_LIST_TOP_PAD: f32 = 9.;
pub(crate) const RAIL_HEAD_H: f32 = 36.0;
/// Collapsed, the rail is this strip: the toggle over one keycap per clip.
const RAIL_MINI_W: f32 = 44.0;
const RAIL_MINI_PITCH: f32 = 40.0;
pub(crate) const RAIL_ACTIONS_H: f32 = 40.0;
/// The focused inspector (278:609) is 216px; the grip strip along its top
/// edge folds it away over `DETAIL_SLIDE_S` — quicker than the rail, it
/// moves less.
pub(crate) const RAIL_INSPECTOR_H: f32 = 216.0;
pub(crate) const RAIL_GRIP_H: f32 = 14.0;
pub(crate) const DETAIL_SLIDE_S: f32 = 0.15;
/// The grip as measured off the Figma: an 8px #151515 strip under a 1px
/// #060606 line, three 5×4 #2a2a2a discs outlined in near-black on a 6px
/// pitch.
const RAIL_GRIP_STRIP_H: f32 = 8.0;
const RAIL_GRIP_BG: u32 = 0x151515;
const RAIL_GRIP_LINE: u32 = 0x060606;
const RAIL_GRIP_DOT: (f32, f32) = (5.0, 4.0);
const RAIL_GRIP_PITCH: f32 = 6.0;
const RAIL_GRIP_DOT_FILL: u32 = 0x2a2a2a;
/// The focused card's ring, the idle card's grey edge (as the design's
/// card renders, #444444), and the keycap plate (white @ 0.5 in Figma;
/// linear blending wants less).
pub(crate) const SOURCE_RING: u32 = 0xff9d00;
/// Side by side's ring on the focused picture, drawn inside its edge.
const FOCUS_RING_W: f32 = 2.0;
/// Cut mode's snap control: the switch alone.
const CUT_SNAP_W: f32 = 32.0;
/// The same with its "Snap to Keyframes" label, when the toolbar has room.
const CUT_SNAP_LABEL_W: f32 = 154.0;
const CUT_SWITCH_W: f32 = 32.0;
const CUT_SWITCH_H: f32 = 16.0;
pub(crate) const SOURCE_EDGE: u32 = 0x444444;
pub(crate) const SOURCE_EDGE_HOVER: u32 = 0x5c5c5c;
const SOURCE_KEYCAP: [f32; 4] = [1.0, 1.0, 1.0, 0.3];
/// Focused inspector (278:609): its ground, the dashed hairlines, the path.
pub(crate) const INSPECTOR_BG: u32 = 0x0f0f0f;
const INSPECTOR_DASH: u32 = 0x252525;
pub(crate) const INSPECTOR_PATH: u32 = 0x3694eb;
/// Sources card variables: surface, border, ink, secondary, subtle.
// Surface and border are Figma variables with no user left in code; kept as
// the token record.
#[allow(dead_code)]
pub(crate) const SOURCE_SURFACE: u32 = 0x11151b;
#[allow(dead_code)]
pub(crate) const SOURCE_BORDER: u32 = 0x323b47;
pub(crate) const SOURCE_INK: u32 = 0xf0f3f7;
pub(crate) const SOURCE_SECONDARY: u32 = 0xb3bdc9;
pub(crate) const SOURCE_SUBTLE: u32 = 0x8d9aab;
pub(crate) const WORKSPACE_PANEL: [f32; 4] = [0.0196, 0.0196, 0.0235, 1.0];
pub(crate) const WORKSPACE_TEXT: [f32; 4] = [209.0 / 255.0, 209.0 / 255.0, 209.0 / 255.0, 1.0];
pub(crate) const WORKSPACE_DIM: [f32; 4] = [0.57, 0.57, 0.57, 1.0];
pub(crate) const WORKSPACE_MUTED: [f32; 4] = [0.43, 0.43, 0.43, 1.0];
pub(crate) const WORKSPACE_RULE: [f32; 4] = [0.09, 0.09, 0.09, 1.0];
const CONTROL_BG: [f32; 4] = [26.0 / 255.0, 26.0 / 255.0, 26.0 / 255.0, 1.0];


// ---- 2a "Instrument HUD, remixed" palette ----
/// Signal accent — the one hot colour in the design, and where the whole
/// palette comes from: 2a's lime read as a different product next to the
/// logo. This is the mark's upper bar (`assets/logo.png`, #006dcf) lifted
/// to #1580de, the one deliberate departure from the file: the bar itself
/// clears only ~4:1 against the HUD's black, which is under the bar for
/// 10–11px mono. Side by side with the mark it still reads as the same
/// blue; illegible status text would not.
/// The crop marquee's ratio presets, `A` to step through: (the keycap's
/// label, w/h). Image pixels are taken as square, like everywhere else.
/// The same list, in the same order, is the canvas's row of ratio buttons
/// (`aspect_buttons`): landscape to portrait through square, scope last.
const ASPECTS: [(&str, Option<f32>); 9] = [
    ("ratio custom", None),
    ("ratio 16:9", Some(16.0 / 9.0)),
    ("ratio 3:2", Some(3.0 / 2.0)),
    ("ratio 4:3", Some(4.0 / 3.0)),
    ("ratio 1:1", Some(1.0)),
    ("ratio 3:4", Some(3.0 / 4.0)),
    ("ratio 2:3", Some(2.0 / 3.0)),
    ("ratio 9:16", Some(9.0 / 16.0)),
    ("ratio 2.39:1", Some(2.39)),
];
/// The canvas ratio buttons: slimmer than a bar button so the row sits in
/// the fitted picture's 24px margin.
const ASPECT_BUTTON_H: f32 = 22.0;
const ASPECT_GAP: f32 = 4.0;
/// A preset's button label: its ratio, or "Custom" for the unlocked one.
fn aspect_label(name: &'static str) -> &'static str {
    match name.trim_start_matches("ratio ") { "custom" => "Custom", ratio => ratio }
}

pub(crate) const ACCENT: [f32; 4] = [0.082, 0.502, 0.871, 1.0];
/// A rubber band smaller than this on both axes is still a click.
const BAND_MIN: f32 = 4.0;
/// Logical pixels on each side of the playhead that start scrubbing in vacant lanes.
const PLAYHEAD_GRAB: f32 = 8.0;
/// Frame background / ink on the accent (#050506). Opaque: the window
/// no longer lets the desktop through.
const FRAME_BG: [f32; 4] = [0.0196, 0.0196, 0.0235, 1.0];
pub(crate) const FRAME_INK: [f32; 4] = [0.0196, 0.0196, 0.0235, 1.0];
const ERR: [f32; 4] = [1.0, 0.35, 0.3, 1.0];
pub(crate) const TRACK: [f32; 4] = [1.0, 1.0, 1.0, 0.14];

// Launch window — the design system's `Splash` surface.
const LAUNCH_BG: [f32; 4] = [0.027, 0.027, 0.035, 1.0];
/// Smallest window that still gets the plate. Under it the vanishing
/// point leaves the frame and the horizon stops reading, so the launch
/// window falls back to the mark centred on the flat ground.
const SPLASH_MIN_W: f32 = 900.0;
const SPLASH_MIN_H: f32 = 520.0;
/// Where the plate's horizon is driven to, down the window.
const HORIZON_Y: f32 = 0.578;
/// Clear space each side of the mark at the plate's size.
const LOCKUP_CLEAR: f32 = 80.0;
/// The lockup's width, as a fraction of the frame (the card's 61%).
const LOCKUP_W: f32 = 0.61;
/// The mark stands ON the line: its baseline sits this fraction of its
/// own height above it — the card's 5px under a 130px lockup.
const LOCKUP_LIFT: f32 = 0.04;
/// Three stacked shadows, (dy, blur, alpha) in the card lockup's px: a
/// tight contact shadow, a wider fall, and an ambient halo that
/// separates the metal from the lit horizon. Tighter than the card's
/// (6/9, 14/20, 0/16): at the card's drops the tagline's shadow parts
/// from the tagline and reads as a second, blurred line of type. Alphas
/// run above the card's for the linear-blending reason the scrims do.
const SHADOW_PASSES: [(f32, f32, f32); 3] = [(2.0, 4.0, 0.80), (5.0, 10.0, 0.55), (0.0, 9.0, 0.65)];
/// The floor projection: pinhole distance as a multiple of the mark's
/// width, the floor's tilt from the screen plane, and how much light
/// the floor gives back.
const FLOOR_PERSP: f32 = 1.36;
const FLOOR_TILT: f32 = std::f32::consts::FRAC_PI_3; // 60° — shallower than the card's 72°, so it runs further toward the viewer
const FLOOR_ALPHA: f32 = 0.15;
/// How far below the horizon the reflection starts, as a fraction of the
/// mark's height — a gap of floor between the tagline and its mirror,
/// so the two never read as one doubled line.
const FLOOR_DROP: f32 = 0.10;
/// The brand's `void` (#06070a): the ground every Splash layer darkens to.
const VOID: [f32; 4] = [0.024, 0.027, 0.039, 1.0];
/// Ground under the traffic lights and under the message.
const SPLASH_SCRIM: [f32; 4] = [0.024, 0.027, 0.039, 0.80];
/// The brand's `scanline` token is white at 0.07, composited in sRGB;
/// blended in linear space that would glow, so it runs far lower here.
const SCANLINE: [f32; 4] = [1.0, 1.0, 1.0, 0.012];
/// How far the foot's last line sits off the bottom edge, as a fraction
/// of the frame (the card's 41px of 400).
const FOOT_BOTTOM: f32 = 0.10;
/// The foot's height (rule, instruction, formats and the two steps
/// between them) — what centres the lockup in the bare fallback.
const FOOT_H: f32 = 51.0;
/// The instruction (#c3ccd6), the design system's `ink-muted` for the
/// labels, and the hairline above them (#616b7b at half).
const INSTRUCTION: [f32; 4] = [0.765, 0.800, 0.839, 1.0];
const INK_MUTED: [f32; 4] = [0.604, 0.651, 0.706, 1.0];
const RULE: [f32; 4] = [0.380, 0.420, 0.482, 0.5];
/// The logo's own blue and red (the brand's `blue` #00adfa and `red`
/// #fc0a1c), for the ticks either side of the formats.
const BRAND_BLUE: [f32; 4] = [0.0, 0.678, 0.980, 1.0];
const BRAND_RED: [f32; 4] = [0.988, 0.039, 0.110, 1.0];
/// The status lamp (`green` #16d97e) and its glow.
const LAMP: [f32; 4] = [0.086, 0.851, 0.494, 1.0];
const LAMP_GLOW: [f32; 4] = [0.086, 0.851, 0.494, 0.07];
/// What the launch window says it opens.
const FORMATS: &str = "MP4 · MOV · MKV · Y4M";
/// The recent row (the Splash design's recent files): 16:9 tiles on the
/// 4px grid, spaced well apart, `radius-8`.
const TILE_W: f32 = 132.0;
const TILE_H: f32 = 74.0;
const TILE_GAP: f32 = 64.0;
const TILE_R: f32 = 8.0;
/// A group's stack: each card behind the front one sits `STACK_STEP` px
/// higher and `STACK_INSET` px narrower a side. The row reserves the
/// full rise above every tile, so the header never moves as groups
/// come and go.
/// The hovered tile's lift: how much it grows, and how long the ease takes.
const TILE_LIFT: f32 = 0.08;
const TILE_LIFT_S: f32 = 0.15;
const STACK_STEP: f32 = 5.0;
const STACK_INSET: f32 = 6.0;
const STACK_RISE: f32 = STACK_STEP * (recent::STACK as f32 - 1.0);
/// Header line, the step between the row's lines, the metadata line.
const RECENT_HEAD: f32 = 14.0;
const RECENT_STEP: f32 = 8.0;
const RECENT_META: f32 = 16.0;
/// Floor kept clear above the row (under the horizon) and below it
/// (over the foot).
const RECENT_CLEAR: f32 = 16.0;
/// The tile's recessed ground (the brand's `well`, #04050a).
const WELL: [f32; 4] = [0.016, 0.020, 0.039, 1.0];
/// The bevel: white hairlines. The design's sRGB alphas (0.16 all round,
/// 0.34 on top) are run lower here because blending is linear-space.
const BEVEL: [f32; 4] = [1.0, 1.0, 1.0, 0.09];
const BEVEL_LIT: [f32; 4] = [1.0, 1.0, 1.0, 0.20];
/// The corner chips: `void` at 0.85 under `ink` (#e8edf2).
const CHIP_BG: [f32; 4] = [0.016, 0.020, 0.039, 0.85];
const CHIP_INK: [f32; 4] = [0.910, 0.929, 0.949, 1.0];
/// The brand's `ink-faint` (#7a8694): the key hint beside the header.
/// Version, git hash (`+dirty` with uncommitted edits) and build time, stamped by
/// build.rs. The launch window prints it so a screenshot says which build it is.
const BUILD: &str = env!("ABNER_BUILD");

fn build_label(w: f32, h: f32) -> Item {
    Item::Text(TextItem {
        align: Align::Right,
        valign: VAlign::Middle,
        tracking: 0.4,
        ..TextItem::new(w - 16.0, h - 14.0, 9.5, INK_FAINT, format!("build {BUILD}"))
    })
}

const INK_FAINT: [f32; 4] = [0.478, 0.525, 0.580, 1.0];

/// The same stamp at the right end of the workspace status line. Its own
/// placement is measured by the renderer (one right-aligned run);
/// `status_build_width` is the `MONO_ADV` estimate of the room it takes,
/// plus its gap, so the hint beside it steps left.
pub(crate) fn status_build_label(items: &mut Vec<Item>, vp: (f32, f32), cy: f32) {
    items.push(Item::Text(TextItem { interface: true, align: Align::Right, valign: VAlign::Middle, tracking: 0.4,
        ..TextItem::new(vp.0 - 16.0, cy, 9.5, INK_FAINT, format!("build {BUILD}")) }));
}
pub(crate) fn status_build_width() -> f32 {
    (6 + BUILD.chars().count()) as f32 * 9.5 * MONO_ADV + 16.0
}

// Crop marquee. The dimmer runs high for the reason the HUD's panels do
// (see shader.wgsl): linear-space blending means a modest alpha barely
// touches bright footage, and this one has to read as "not exported".
const CROP_DIM: [f32; 4] = [0.0, 0.0, 0.0, 0.95];
/// Outside the search area while detection runs: dimmed, still readable
/// (blending is linear, so this alpha leaves roughly a third of the picture).
const SEARCH_DIM: [f32; 4] = [0.0, 0.0, 0.0, 0.88];
const MASK_HISTORY: usize = 24;
/// Autodetect's own colour: its range, its frames, its proposal.
const DETECT_ORANGE: [f32; 4] = [1.0, 136.0 / 255.0, 0.0, 1.0];
/// The amber of a pending decision (the unapplied-mask question).
const WARNING: [f32; 4] = [240.0 / 255.0, 190.0 / 255.0, 110.0 / 255.0, 1.0];
const CROP_LINE: [f32; 4] = [1.0, 1.0, 1.0, 0.95];
const CROP_INK: [f32; 4] = [0.0, 0.0, 0.0, 0.75];
const CROP_LINE_W: f32 = 1.5;
const CROP_DASH: f32 = 7.0;
const CROP_GAP: f32 = 5.0;
const CROP_HANDLE: f32 = 9.0;
/// How far below fit a pinch may go while the crop marquee is up.
const CROP_ZOOM_OUT: f32 = 0.8;
/// Half-size of a corner's grab square — a little wider than it is drawn.
const CROP_GRAB: f32 = 11.0;
/// The marquee's label chips (Figma: white @0.12, flat, 10px #d1d1d1). The
/// alpha is the linear-space equivalent of the design's sRGB 0.12 — at 0.12
/// here a white wash reads several times brighter than in the mock.
const CROP_CHIP: [f32; 4] = [0.0, 0.0, 0.0, 0.8];
/// The guide lines running out of each marquee side across the canvas.
const CROP_GUIDE: [f32; 4] = [1.0, 1.0, 1.0, 0.22];
const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(350);
const CROP_CHIP_PAD: (f32, f32) = (10.0, 3.0);
/// Screen size the marquee needs before the corner coordinates show, and
/// before the size/ratio label in the middle does.
const CROP_LABELS_MIN: (f32, f32) = (180.0, 72.0);
const CROP_LABEL_MIN: (f32, f32) = (130.0, 24.0);


/// Transport strip: 13px pad + 32px controls + 11px gap + the status line.
const TRANSPORT_H: f32 = 60.0;
/// Persistent footer for tool, selection, zoom, export results and shortcut hints.
/// Every page's footer bar is the Timeline's height, so its buttons fit.
const STATUS_H: f32 = CUT_STATUS_H;
/// Timeline footer: 6px around its compact action buttons.
pub(crate) const CUT_STATUS_H: f32 = 38.0;
/// Extra grab margin above/below the 5px seek track.
const SEEK_GRAB: f32 = 9.0;
/// Advance width of the monospace UI font, in em — used only to step
/// between right-aligned status segments and keycap chips, never to
/// place a glyph (the renderer measures those exactly).
pub(crate) const MONO_ADV: f32 = 0.60;

/// Logical height of a standard macOS titlebar. The window has no visible
/// bar (`set_titlebar_glass` makes it transparent and runs the content
/// under it), but the traffic-light buttons still float in that strip, so
/// launch content clears them. The loaded workspace uses HEADER_H instead.
const TITLEBAR_H: f32 = 28.0;

/// The ratio a crop is shown with: a locked preset by its own name, a free
/// rect as its reduced ratio while that stays readable (640×360 → 16:9),
/// otherwise as `n.nn:1`.
fn ratio_label(w: u32, h: u32, preset: Option<&str>) -> String {
    if let Some(name) = preset {
        return name.trim_start_matches("ratio ").to_string();
    }
    let gcd = |mut a: u32, mut b: u32| { while b != 0 { (a, b) = (b, a % b); } a.max(1) };
    let g = gcd(w, h);
    let (rw, rh) = (w / g, h / g);
    if rw <= 32 && rh <= 32 { format!("{rw}:{rh}") } else { format!("{:.2}:1", w as f32 / h.max(1) as f32) }
}

/// How long a `notify` line stays in the status bar.
const NOTICE_S: f32 = 3.0;

/// RGBA frame → RGB PNG bytes. A decoded video frame's alpha is always
/// opaque, so the channel is dropped: a quarter smaller and no consumer
/// gets to treat the picture as translucent.
fn encode_png_rgb(rgba: &[u8], w: u32, h: u32) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(rgba.len() >= (w as usize) * (h as usize) * 4, "frame buffer is short");
    let rgb: Vec<u8> = rgba.as_chunks::<4>().0.iter().take((w * h) as usize).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w, h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&rgb)?;
    writer.finish()?;
    Ok(out)
}

/// How long an `alert` toast stays up, seconds.
const ALERT_S: f32 = 6.;

/// A cut-mode status line that says an edit was refused, for the toast.
fn is_refusal(status: &str) -> bool {
    ["Nothing ", "No split", "Join needs", "Could not", "Cannot "].iter().any(|p| status.starts_with(p))
}

/// The shader's `turbo` (Google's Turbo colormap, polynomial fit), sRGB.
#[allow(clippy::excessive_precision)] // the published coefficients, as in shader.wgsl
fn turbo(x: f32) -> [f32; 3] {
    let p = |c: [f32; 6]| (c[0] + x * (c[1] + x * (c[2] + x * (c[3] + x * (c[4] + x * c[5]))))).clamp(0., 1.);
    [p([0.13572138, 4.61539260, -42.66032258, 132.13108234, -152.94239396, 59.28637943]),
     p([0.09140261, 2.19418839, 4.84296658, -14.18503333, 4.27729857, 2.82956604]),
     p([0.10667330, 12.64194608, -60.58204836, 110.36276771, -89.90310912, 27.34824973])]
}

/// The shader's `signed_map`: mid grey at 0, warm for A brighter, cool for B.
fn signed_map(s: f32) -> [f32; 3] {
    let end = if s > 0. { [1.0, 0.55, 0.1] } else { [0.15, 0.55, 1.0] };
    std::array::from_fn(|i| 0.5 + (end[i] - 0.5) * s.abs().min(1.))
}

fn name_of(path: &std::path::Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

pub(crate) fn fmt_time(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0) as u64;
    format!("{m:02}:{:06.3}", t - m as f64 * 60.0)
}

/// `HH:MM:SS:FF`, non-drop: the frame count over the rounded rate.
fn fmt_tc(t: f64, fps: f64) -> String {
    let base = fps.round().max(1.0) as u64;
    let frames = (t.max(0.0) * fps).round() as u64;
    let (s, f) = (frames / base, frames % base);
    format!("{:02}:{:02}:{:02}:{f:02}", s / 3600, s / 60 % 60, s % 60)
}

fn fmt_hms(t: f64) -> String {
    let s = t.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// A length, as short as it reads: `0:20`, `37:38`, `1:02:10`.
fn fmt_span(t: f64) -> String {
    let s = t.max(0.0).round() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn fmt_size(b: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    let b = b as f64;
    if b >= 1024.0 * MIB {
        format!("{:.2} GiB", b / (1024.0 * MIB))
    } else {
        format!("{:.1} MiB", b / MIB)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn autodetect_panel_controls_counts_without_seeking_or_painting() {
        let clip=test_clip().expect("video fixture");let mut app=mk_app(&clip,1);
        app.begin_editor(false,None);let before=app.t;
        assert!(!app.detection_panel);assert_eq!(app.detection_sample_count(),Some(64));
        app.activate(Action::Autodetect);
        for width in [720.,900.,1280.] {
            app.vp=(width,800.);
            let p=app.detection_panel_rect();let count=app.detection_samples_track();
            assert!(count.x+count.w<app.detection_area_button().x);
            assert!(app.content_rect(0).y>=p.y+p.h);
            app.mouse_down(count.x+count.w,count.y+4.);app.mouse_up();
            assert_eq!(app.detection_sample_count(),None);
            assert!(!app.detection_samples_drag);
        }
        assert_eq!(app.t,before);assert!(!app.painting);
        app.activate(Action::Autodetect);assert!(!app.detection_panel);
    }

    #[test]
    fn mask_detection_defaults_to_entire_source_independently_of_playhead() {
        let clip=test_clip().expect("video test fixture");let mut app=mk_app(&clip,1);
        app.videos[0].info.duration=134.;app.t=70.;
        app.begin_editor(false,None);
        let range=app.detection_range.unwrap();
        assert_eq!(range,crate::watermark::Range{start:0.,end:134.});
        let times=range.samples(134.,60.).unwrap();
        assert_eq!(times[0],0.);
        assert!(*times.last().unwrap()>133.9);
    }

    #[test]
    fn mask_detection_range_drag_does_not_seek_and_whole_clip_resets_it() {
        let clip=test_clip().expect("video test fixture");let mut app=mk_app(&clip,1);
        app.activate(Action::Tool(WorkspacePage::Process));app.begin_editor(false,None);
        app.activate(Action::Autodetect);
        let duration=app.videos[0].info.duration;let playhead=app.t;let track=app.detection_track();
        assert!(app.detection_press(track.x,track.y+6.));
        app.cursor_moved(track.x+track.w*0.25,track.y+6.);app.mouse_up();
        let range=app.detection_range.unwrap();assert!(range.start>0.&&range.end<=duration);
        assert_eq!(app.t,playhead,"selection edits must not move the playhead");
        // On the Process page Whole clip is the setup column's button.
        let whole=app.embedded_editor_controls().into_iter().find(|c|matches!(c.action,Action::DetectRange(1))).unwrap();
        app.activate(whole.action);
        assert_eq!(app.detection_range,Some(crate::watermark::Range{start:0.,end:duration}));
        app.finish_editor(false);assert!(app.detection_range.is_none()&&app.detection_drag.is_none());
    }

    #[test]
    fn processor_mask_editor_keeps_shell_and_limits_paint_to_canvas() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        app.activate(Action::Tool(WorkspacePage::Process));
        let tabs_before = app.mode_selector().rect;
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        let tabs_during = app.mode_selector().rect;
        assert_eq!((tabs_before.x,tabs_before.w),(tabs_during.x,tabs_during.w));
        assert!(app.processors.open && app.mask_mode);
        assert_eq!(app.workspace_mode(), WorkspacePage::Process);
        let canvas = app.canvas();
        app.cursor = (canvas.x + canvas.w + 10., canvas.y + 30.);
        app.cursor_inside = true;
        assert!(!app.brush_cursor_visible());
        let picture = app.content_rect(0);
        app.mouse_down(picture.x + picture.w/2., picture.y + picture.h/2.);
        assert!(app.painting);
        app.mouse_up();
        let apply = app.embedded_editor_controls().into_iter().find(|c| matches!(c.action,Action::ApplyEdit)).unwrap();
        app.mouse_down(apply.r.x + apply.r.w/2.,apply.r.y + apply.r.h/2.);
        assert!(app.processors.open && !app.mask_mode);
        assert!(app.processors.binding("test.processor","mask").unwrap().mask.is_some());
    }

    #[test]
    fn process_mask_editor_works_in_place() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        app.activate(Action::Tool(WorkspacePage::Process));
        app.tick(0., (1280., 800.), 1.);
        app.zoom = 2.;
        let before = app.content_rect(0);
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        app.tick(0., (1280., 800.), 1.);
        assert!(app.inplace_mask());
        let during = app.content_rect(0);
        assert_eq!((before.x, before.y, before.w, before.h), (during.x, during.y, during.w, during.h), "the picture and its zoom stay put");
        // The tools sit on the bar under the picture, never over it.
        let (bar, canvas) = (app.processors.tool_bar(app.page_viewport()).r, app.canvas());
        assert!(bar.y >= canvas.y + canvas.h - 0.5);
        let controls = app.embedded_editor_controls();
        let on_bar = |want: fn(&Action) -> bool| {
            let c = controls.iter().find(|c| want(&c.action)).unwrap();
            contains(bar, c.r.x, c.r.y) && c.r.x + c.r.w <= bar.x + bar.w
        };
        assert!(on_bar(|a| matches!(a, Action::Erase(true))) && on_bar(|a| matches!(a, Action::UndoMask))
            && on_bar(|a| matches!(a, Action::Autodetect)) && on_bar(|a| matches!(a, Action::CancelEdit))
            && on_bar(|a| matches!(a, Action::ApplyEdit)));
        let count = |app: &App| app.masks[0].as_ref().unwrap().pixels.iter().filter(|&&p| p != 0).count();
        let (cx, cy) = (canvas.x + canvas.w / 2., canvas.y + canvas.h / 2.);
        app.mouse_down(cx, cy); app.mouse_up();
        let painted = count(&app);
        assert!(painted > 0);
        app.key(Key::Char('e'));
        app.mouse_down(cx, cy); app.mouse_up();
        assert_eq!(count(&app), 0, "the eraser takes the same footprint back");
        app.activate(Action::UndoMask);
        assert_eq!(count(&app), painted);
        app.key(Key::Char('b'));
        let total = app.masks[0].as_ref().unwrap().pixels.len();
        app.activate(Action::InvertMask);
        assert_eq!(count(&app), total - painted);
        app.activate(Action::UndoMask);
        assert_eq!(count(&app), painted, "invert is one undo step");
        // Overlay shows only the painted pixels; Hidden draws no mask at all.
        let styles = |app: &mut App| app.tick(0., (1280., 800.), 1.).items.iter().filter_map(|i| match i { Item::Mask { style, .. } => Some(*style), _ => None }).collect::<Vec<_>>();
        let all = |v: Vec<f32>, want: f32| !v.is_empty() && v.iter().all(|s| *s == want);
        assert!(all(styles(&mut app), 1.));
        app.activate(Action::MaskView(1));
        assert!(all(styles(&mut app), 2.));
        app.activate(Action::MaskView(2));
        assert!(styles(&mut app).is_empty());
        app.activate(Action::BrushPreset(32));
        assert_eq!(app.brush_diameter, 32.);
        // Leaving with strokes pending asks first, in the tools' place.
        assert!(app.mask_dirty());
        app.key(Key::Escape);
        assert_eq!(app.leave_prompt, Some(Leave::Close));
        assert!(app.editor.is_some() && app.embedded_editor_controls().len() == 3);
        app.mouse_down(cx, cy); app.mouse_up();
        assert_eq!(count(&app), painted, "nothing paints while the question is up");
        app.key(Key::Escape);
        assert!(app.leave_prompt.is_none() && app.editor.is_some(), "Esc keeps editing");
        app.activate(Action::Tool(WorkspacePage::Sources));
        assert_eq!(app.leave_prompt, Some(Leave::Tool(WorkspacePage::Sources)));
        assert!(app.processors.open && app.editor.is_some(), "the tab waits for the answer");
        app.activate(Action::LeaveKeep);
        assert!(app.leave_prompt.is_none() && app.editor.is_some());
        app.activate(Action::UndoMask);
        assert!(!app.mask_dirty(), "back at the opened mask there is nothing to ask about");
        app.activate(Action::RedoMask);
        let done = app.embedded_editor_controls().into_iter().find(|c| matches!(c.action, Action::ApplyEdit)).unwrap();
        app.mouse_down(done.r.x + 5., done.r.y + 5.);
        assert!(app.processors.open && !app.mask_mode);
        assert_eq!(app.processors.binding("test.processor", "mask").unwrap().mask.unwrap().iter().filter(|&&p| p != 0).count(), painted);
        let after = app.content_rect(0);
        assert_eq!((before.x, before.y, before.w, before.h), (after.x, after.y, after.w, after.h), "and Done leaves the view where it was");
    }

    #[test]
    fn leaving_a_painted_mask_applies_or_discards_on_the_answer() {
        let clip = test_clip().expect("video test fixture");
        for apply in [true, false] {
            let mut app = mk_app(&clip, 1);
            app.activate(Action::Tool(WorkspacePage::Process));
            app.tick(0., (1280., 800.), 1.);
            app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
            app.tick(0., (1280., 800.), 1.);
            // An untouched mask leaves without a question.
            assert!(!app.guard_leave(Leave::Close));
            let canvas = app.canvas();
            app.mouse_down(canvas.x + canvas.w / 2., canvas.y + canvas.h / 2.); app.mouse_up();
            app.activate(Action::Tool(WorkspacePage::Sources));
            assert_eq!(app.leave_prompt, Some(Leave::Tool(WorkspacePage::Sources)));
            app.activate(if apply { Action::LeaveApply } else { Action::LeaveDiscard });
            assert!(app.editor.is_none() && !app.processors.open, "the held tab switch goes through");
            assert_eq!(app.processors.binding("test.processor", "mask").is_some_and(|b| b.mask.is_some()), apply);
        }
    }

    #[test]
    fn autodetect_in_place_sets_up_reviews_and_adds() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        app.activate(Action::Tool(WorkspacePage::Process));
        app.tick(0., (1280., 800.), 1.);
        let picture = app.content_rect(0);
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        app.activate(Action::Autodetect);
        app.tick(0., (1280., 800.), 1.);
        assert!(app.autodetect_setup());
        let during = app.content_rect(0);
        assert_eq!((picture.y, picture.h), (during.y, during.h), "the setup never moves or covers the picture");
        // The range is on the real transport, the run on the bar under the picture.
        let (track, timeline, bar) = (app.detection_track(), app.processors.timeline(app.page_viewport()), app.processors.tool_bar(app.page_viewport()).r);
        assert_eq!((track.x, track.w), (timeline.x, timeline.w));
        let detect = app.embedded_editor_controls().into_iter().find(|c| matches!(c.action, Action::DetectRun)).unwrap();
        assert!(detect.label == "Detect" && contains(bar, detect.r.x, detect.r.y));
        // A press away from the handles still scrubs; on one it drags the range.
        assert!(!app.detection_press(track.x + track.w / 2., track.y));
        assert!(app.detection_press(track.x + track.w, track.y));
        app.cursor_moved(track.x + track.w / 2., track.y);
        app.mouse_up();
        assert!(!app.detection_range_whole());
        app.activate(Action::DetectRange(1));
        assert!(app.detection_range_whole());
        app.activate(Action::DetectWhere(true));
        assert!(app.detection_area.is_some() && app.detection_area_visible);
        app.activate(Action::DetectWhere(false));
        assert!(app.detection_area.is_none());
        // No brush while the setup is up.
        let canvas = app.canvas();
        app.mouse_down(canvas.x + canvas.w / 2., canvas.y + canvas.h / 2.); app.mouse_up();
        let count = |app: &App| app.masks[0].as_ref().unwrap().pixels.iter().filter(|&&p| p != 0).count();
        assert_eq!(count(&app), 0);
        // A miss offers the next move and leaves the mask alone.
        let len = app.masks[0].as_ref().unwrap().pixels.len();
        let duration = app.videos[0].info.duration;
        app.detection_range = Some(crate::watermark::Range { start: 0., end: duration * 0.5 });
        app.apply_watermark(crate::watermark::Proposal { pixels: vec![0; len], samples: 1, evidence: None, barely_changes: true }, None);
        assert!(matches!(&app.detection_result, Some(Detection::Nothing(why)) if why.contains("barely changes")));
        assert!(app.embedded_editor_controls().iter().any(|c| matches!(c.action, Action::DetectRetry(0))));
        assert!(app.embedded_editor_controls().iter().any(|c| matches!(c.action, Action::DetectRetry(1)) && c.label == "Whole clip"));
        app.activate(Action::DetectDiscard);
        assert!(app.detection_result.is_none());
        // A hit is held as a proposal until it is added.
        let mut found = vec![0; len]; found[..500].fill(255);
        app.apply_watermark(crate::watermark::Proposal { pixels: found, samples: 64, evidence: None, barely_changes: false }, None);
        app.activate(Action::DetectOffset(-1));
        assert!(matches!(app.detection_result, Some(Detection::Proposal(DetectionReview { added: 500, .. }))));
        assert_eq!(count(&app), 0, "nothing joins the mask before Add to mask");
        let frame = app.tick(0., (1280., 800.), 1.);
        assert!(frame.items.iter().any(|i| matches!(i, Item::Mask { style, .. } if *style == 3.)));
        app.key(Key::Enter);
        assert_eq!(count(&app), 500);
        assert!(app.editor.is_some() && !app.detection_panel, "back at the brush, still editing");
        app.activate(Action::UndoMask);
        assert_eq!(count(&app), 0, "one undo removes the detection");
        // Esc inside the setup is back to the brush, not out of the editor.
        app.activate(Action::Autodetect);
        app.key(Key::Escape);
        assert!(app.editor.is_some() && !app.detection_panel);
    }

    struct TestProcessor;
    impl abner_processor_api::Factory for TestProcessor {
        fn descriptor(&self) -> abner_processor_api::Descriptor {
            abner_processor_api::Descriptor {
                id: "test.processor".into(),
                name: "Test processor".into(),
                settings_schema: serde_json::json!({}),
                presets: vec![],
            }
        }
        fn spatial_inputs(&self) -> Vec<abner_processor_api::SpatialInputDescriptor> {
            vec![abner_processor_api::SpatialInputDescriptor {
                key: "input".into(), title: "Mask".into(),
                kind: abner_processor_api::SpatialInputKind::Mask, required: true,
            }]
        }
        fn create(&self, _: usize, _: usize, _: &serde_json::Value) -> Result<Box<dyn abner_processor_api::Session>, String> {
            unreachable!("editing a spatial input does not render")
        }
    }

    #[test]
    fn segments_pane_marks_only_the_applied_crop() {
        let clip = test_clip().unwrap();
        let mut app = mk_app(&clip, 1);
        app.set_cut_mode(true);
        app.cut_tab = 3;
        app.cut.as_mut().unwrap().split(2.);
        let rows = app.cut_detail_rows();
        assert_eq!(rows.len(), 2);
        let row = rows[1].0;
        app.mouse_down(row.x + 4., row.y + 4.);
        app.begin_editor(true, None);
        app.crop = Some(Crop { x: 0., y: 0., w: 120., h: 80. });
        app.finish_editor(true);
        let mut items = Vec::new();
        app.build_cut_hud(&mut items, app.vp);
        for (index, (r, ..)) in rows.iter().enumerate() {
            let icon = figleaf::Rect::new(r.x + r.w - 24., r.y + (r.h - 13.) / 2., 14., 13.);
            assert_eq!(items.iter().any(|i| matches!(i, Item::Shape(s) if s.rect == icon)), index == 1);
        }
        let saved = app.cut.as_ref().unwrap().crop_at(rows[1].1).unwrap();
        for with_pipeline in [false, true] {
            if with_pipeline {
                app.cut.as_mut().unwrap().set_pipeline(crate::spatial::ClipPipeline { start: rows[1].1, end: rows[1].2,
                    stages: vec![("test.processor".into(), serde_json::json!({}))], presets: Default::default() });
            }
            app.mouse_down(rows[0].0.x + 4., rows[0].0.y + 4.);
            let mut items = Vec::new();
            app.build_cut_hud(&mut items, app.vp);
            let icon = items.iter().find_map(|i| match i {
                Item::Shape(s) if s.rect.w == 14. && s.rect.h == 13. && contains(row, s.rect.x, s.rect.y) => Some(s.rect),
                _ => None,
            }).unwrap();
            app.mouse_down(icon.x + 7., icon.y + 6.);
            assert_eq!(app.crop, Some(saved));
            assert_eq!(app.t, rows[1].1);
            let edited = Crop { x: 12., ..saved };
            app.crop = Some(edited);
            app.finish_editor(with_pipeline);
            let cut = app.cut.as_ref().unwrap();
            assert_eq!(cut.crop_at(rows[1].1), Some(if with_pipeline { edited } else { saved }));
            assert!(cut.crop_at(rows[0].1).is_none());
        }
    }

    #[test]
    fn timeline_pipeline_dialog_edits_only_the_selected_segment() {
        let clip = test_clip().unwrap();
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.set_cut_mode(true);
        app.cut.as_mut().unwrap().split(2.);
        let segment = app.cut.as_ref().unwrap().segments().pop().unwrap();
        app.cut_picks = vec![(segment.start, segment.end, false)];
        let button = app.controls().into_iter().find(|c| matches!(c.action, Action::OpenPipeline)).unwrap().r;
        app.mouse_down(button.x + 5., button.y + 5.);
        assert!(app.segment_dialog.is_some() && app.cut_mode && !app.processors.open);
        app.key(Key::Space);
        app.key(Key::Enter);
        assert!(app.segment_dialog.is_none());
        let cut = app.cut.as_ref().unwrap();
        assert!(cut.pipeline_at(0.).is_empty());
        assert_eq!(cut.pipeline_at(segment.start)[0].0, "test.processor");
        assert!(app.processors.export_setup().1.is_empty());
        app.cut_tab = 3;
        app.cut_picks = vec![(0., segment.start, false)];
        let rows = app.cut_detail_rows();
        let mut items = Vec::new();
        app.build_cut_hud(&mut items, app.vp);
        let icons: Vec<_> = items.iter().filter_map(|item| match item {
            Item::FrameIcon { x, y, index: crate::render::PROCESSOR_GLYPH } => Some((*x, *y)),
            _ => None,
        }).collect();
        assert_eq!(icons.len(), 1);
        let (x, y) = icons[0];
        assert!(contains(rows[1].0, x, y));
        let before = app.t;
        app.mouse_down(x + 8., y + 8.);
        let dialog = app.segment_dialog.as_ref().unwrap();
        assert_eq!((dialog.start, dialog.end), (segment.start, segment.end));
        assert_eq!(app.t, before);
        app.key(Key::Space);
        app.key(Key::Escape);
        assert_eq!(app.cut.as_ref().unwrap().pipeline_at(segment.start).len(), 1);
        app.cut.as_mut().unwrap().undo();
        assert!(!app.cut.as_ref().unwrap().has_segment_pipelines());
    }

    #[test]
    fn autodetect_sensitivity_reveals_weak_candidates_and_applies_the_live_preview() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.processors.start("test.processor", serde_json::json!({})).unwrap();
        app.begin_editor(false, Some(("test.processor".into(), "input".into())));
        app.activate(Action::Autodetect);

        let mask = app.masks[0].as_ref().unwrap();
        let stride = mask.width as usize;
        let at = |x, y| y * stride + x;
        let region = [10, 10, 16, 16];
        let mut opacity = vec![0.; 16 * 16];
        let mut confidence = vec![0.; 16 * 16];
        for y in 2..8 {
            opacity[y * 16 + 2..y * 16 + 8].fill(0.70);
            confidence[y * 16 + 2..y * 16 + 8].fill(0.20);
        }
        opacity[15] = 1.;
        confidence[15] = 1.;
        let evidence = crate::watermark::Evidence::from_scores(region, opacity, confidence);
        let (mut task, send, _) = crate::watermark::Task::test_pending(
            app.videos[0].spatial_id, mask.id, mask.revision,
        );
        task.region = Some(region);
        app.watermark_task = Some(task);
        send.send(Ok(crate::watermark::Proposal {
            pixels: vec![0; mask.pixels.len()], samples: 64, evidence: Some(evidence), barely_changes: false,
        })).unwrap();
        app.poll_watermark();
        assert!(app.mask_status.contains("Weak candidates"));
        assert!(app.control_dead(&Action::DetectAccept));
        // The review must remain usable with the source file unavailable.
        app.videos[0].info.path = PathBuf::from("unavailable-during-autodetect-review");

        let vp = (720., 480.);
        let preview = |app: &mut App| {
            app.tick(0., vp, 1.).items.into_iter().find_map(|item| match item {
                Item::Mask { id, revision, pixels, style: 3., .. } => Some((id, revision, pixels)),
                _ => None,
            }).unwrap()
        };
        let (id, revision, initial) = preview(&mut app);
        assert!(initial.iter().all(|&pixel| pixel == 0));
        let controls = app.embedded_editor_controls();
        let track = app.autodetect_sensitivity_track(&controls).unwrap();
        let bar = app.processors.tool_bar(PageViewport::new(vp, true)).content();
        let shrink = controls.iter().find(|c| matches!(c.action, Action::DetectOffset(-1))).unwrap();
        assert!(track.x >= bar.x && track.x + track.w < shrink.r.x);

        app.mouse_down(track.x + track.w * 0.5, track.y + 2.);
        assert!(app.detection_sensitivity_drag);
        app.cursor_moved(track.x + track.w + 10., track.y + 2.);
        let (new_id, new_revision, adjusted) = preview(&mut app);
        assert_eq!(new_id, id);
        assert_ne!(new_revision, revision);
        assert_eq!(adjusted.iter().filter(|&&p| p == DETECT_PREVIEW_PIXEL).count(), 64);
        assert_eq!(adjusted[at(11, 11)], DETECT_PREVIEW_PIXEL, "offset applies after thresholding");
        assert_eq!(adjusted[at(25, 10)], 0, "the tiny island is filtered before grow");
        assert!(app.watermark_task.is_none());
        assert!(app.masks[0].as_ref().unwrap().pixels.iter().all(|&p| p == 0));

        app.cursor_moved(track.x, track.y + 2.);
        assert!(preview(&mut app).2.iter().all(|&p| p == 0));
        app.cursor_moved(track.x + track.w, track.y + 2.);
        app.mouse_up();
        assert!(!app.detection_sensitivity_drag);
        assert_eq!(*preview(&mut app).2, *adjusted);

        let add = app.embedded_editor_controls().into_iter()
            .find(|c| matches!(c.action, Action::DetectAccept)).unwrap().r;
        app.mouse_down(add.x + add.w / 2., add.y + add.h / 2.);
        let committed = &app.masks[0].as_ref().unwrap().pixels;
        assert!(committed.iter().zip(adjusted.iter()).all(|(&p, &shown)| {
            p == if shown == DETECT_PREVIEW_PIXEL { 255 } else { 0 }
        }));
        assert!(app.watermark_task.is_none());
        assert_eq!(app.mask_undo.len(), 1);
    }

    #[test]
    fn autodetect_review_offsets_the_preview_and_applies_only_its_orange_pixels() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.processors.start("test.processor", serde_json::json!({})).unwrap();
        app.begin_editor(false, Some(("test.processor".into(), "input".into())));
        app.activate(Action::Autodetect);

        let mask = app.masks[0].as_mut().unwrap();
        let stride = mask.width as usize;
        let at = |x, y| y * stride + x;
        std::sync::Arc::make_mut(&mut mask.pixels)[at(10, 11)] = 255;
        std::sync::Arc::make_mut(&mut mask.pixels)[at(20, 20)] = DETECT_PREVIEW_PIXEL;
        let before = mask.pixels.clone();
        let mut original = vec![0; before.len()];
        for y in 11..14 {
            original[at(10, y)..at(13, y)].fill(255);
        }
        let (mut task, send, _) = crate::watermark::Task::test_pending(
            app.videos[0].spatial_id, mask.id, mask.revision,
        );
        task.region = Some([10, 10, 8, 8]);
        app.watermark_task = Some(task);
        send.send(Ok(crate::watermark::Proposal { pixels: original, samples: 64, evidence: None, barely_changes: false })).unwrap();
        app.poll_watermark();

        let vp = (720., 480.);
        let click = |app: &mut App, predicate: fn(Action) -> bool| {
            let r = app.embedded_editor_controls().iter().find(|c| predicate(c.action)).unwrap().r;
            let bar = app.processors.tool_bar(app.page_viewport()).content();
            assert!(r.x >= bar.x && r.x + r.w <= bar.x + bar.w);
            app.mouse_down(r.x + r.w / 2., r.y + r.h / 2.);
            app.mouse_up();
        };
        let preview = |app: &mut App| {
            app.tick(0., vp, 1.).items.into_iter().find_map(|item| match item {
                Item::Mask { id, revision, pixels, style: 3., .. } => Some((id, revision, pixels)),
                _ => None,
            }).unwrap()
        };
        let (id, revision, pixels) = preview(&mut app);
        assert_eq!(pixels[at(13, 10)], DETECT_PREVIEW_PIXEL, "the default grows one pixel");
        assert_eq!(pixels[at(9, 12)], 0, "growth stays inside the worker's search area");
        assert_eq!(pixels[at(10, 11)], 255, "existing paint stays blue");

        click(&mut app, |action| matches!(action, Action::DetectOffset(1)));
        let (grown_id, grown_revision, grown) = preview(&mut app);
        assert_eq!(grown_id, id);
        assert_ne!(grown_revision, revision, "the renderer must upload the changed preview");
        assert_eq!(grown[at(14, 12)], DETECT_PREVIEW_PIXEL);
        assert_eq!(grown[at(9, 12)], 0);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels, *before);

        for _ in 0..6 {
            click(&mut app, |action| matches!(action, Action::DetectOffset(1)));
        }
        assert!(app.control_dead(&Action::DetectOffset(1)));
        for _ in 0..10 {
            click(&mut app, |action| matches!(action, Action::DetectOffset(-1)));
        }
        let (_, _, empty) = preview(&mut app);
        assert!(empty.iter().zip(before.iter()).all(|(&shown, &old)| shown == if old == 0 { 0 } else { 255 }));
        assert!(app.control_dead(&Action::DetectOffset(-1)));
        assert!(app.control_dead(&Action::DetectAccept));
        app.key(Key::Enter);
        assert!(app.detection_result.is_some());
        assert!(!app.can_undo_mask());

        click(&mut app, |action| matches!(action, Action::DetectOffset(1)));
        let (_, _, shrunk) = preview(&mut app);
        assert_eq!(shrunk[at(11, 12)], DETECT_PREVIEW_PIXEL);
        assert_eq!(shrunk[at(12, 12)], 0);
        click(&mut app, |action| matches!(action, Action::DetectAccept));
        let committed = app.masks[0].as_ref().unwrap().pixels.clone();
        for (&actual, (&old, &shown)) in committed.iter().zip(before.iter().zip(shrunk.iter())) {
            assert_eq!(actual, if shown == DETECT_PREVIEW_PIXEL { 255 } else { old });
        }
        assert_eq!(app.mask_undo.len(), 1);
        app.key(Key::Undo);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels, *before);
    }

    #[test]
    fn repeated_processor_component_click_closes_its_editor() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.activate(Action::Tool(WorkspacePage::Process));
        app.open_processor_picker();
        app.key(Key::Space); // check the processor
        app.key(Key::Enter);
        let frame = app.tick(0., (1280.,800.), 1.);
        let warnings: Vec<_> = frame.items.iter().filter_map(|item| match item {
            Item::FrameIcon{x,y,index:14} => Some((*x+8.,*y+8.)), _ => None,
        }).collect();
        assert_eq!(warnings.len(),2,"chain and required mask both warn");
        app.mouse_down(warnings[1].0,warnings[1].1);
        assert!(app.mask_mode,"clicking the required mask opens its editor");
        app.key(Key::Escape);
        app.mouse_down(warnings[0].0,warnings[0].1);
        assert!(app.mask_mode,"clicking the chain warning opens its editor");
        app.key(Key::Enter);
        let frame = app.tick(0., (1280.,800.), 1.);
        assert!(!frame.items.iter().any(|item|matches!(item,Item::FrameIcon{index:14,..})),"applying a mask clears both warnings");
        assert_eq!(frame.items.iter().filter(|item|matches!(item,Item::FrameIcon{index:15,..})).count(),2,"both places tick once the mask is applied");
        let id = app.processors.focused_id().unwrap().to_owned();
        for crop in [false, true] {
            for open in [true, false] {
                app.processors.editor_request = Some((id.clone(), "input".into(), crop));
                app.apply_processor_transport();
                assert_eq!(app.editor.is_some(), open);
                assert_eq!(app.mask_mode, open);
                assert_eq!(app.crop.is_some(), open && crop);
                assert!(app.processors.open);
            }
        }
        // The Process page's keys: M paints the focused stage's mask (not the
        // source's), D opens the same editor with Autodetect up.
        app.key(Key::Char('d'));
        assert!(app.editor.as_ref().is_some_and(|e|matches!(e.owner,crate::spatial::Owner::Plugin{..})) && app.detection_panel);
        app.key(Key::Escape);
        assert!(app.editor.is_some() && !app.detection_panel, "Esc inside Autodetect is back to the brush");
        app.key(Key::Escape);
        assert!(app.editor.is_none());
        app.key(Key::Char('m'));
        assert!(app.editor.as_ref().is_some_and(|e|matches!(e.owner,crate::spatial::Owner::Plugin{..})) && !app.detection_panel);
        app.key(Key::Escape);
        assert!(app.editor.is_none() && app.processors.open);
    }

    #[test]
    fn watermark_search_area_toggle_resize_and_detection_bounds() {
        let clip=test_clip().expect("video test fixture");let mut app=mk_app(&clip,1);
        app.begin_editor(false,None);
        assert!(app.detection_search_region().is_none());
        for width in [720.,900.,1280.] {
            app.vp=(width,800.);
            assert!(app.controls().iter().any(|c|matches!(c.action,Action::Autodetect)));
        }
        app.activate(Action::DetectionArea);
        let original=app.full_crop();let r=app.crop_rect(original);
        let before=app.masks[0].as_ref().unwrap().pixels.clone();
        app.crop_grab(r.x+r.w,r.y+r.h);
        app.crop_drag_to(r.x+r.w*0.5,r.y+r.h*0.5);
        app.mouse_up();
        let region=app.detection_search_region().unwrap();
        assert!(region[2]<original.w as usize && region[3]<original.h as usize);
        assert!(app.crop.is_none() && app.videos[0].input_crop.is_none());
        assert_eq!(*before,*app.masks[0].as_ref().unwrap().pixels);
        app.cursor_inside=true;app.cursor=(r.x+r.w*0.25,r.y+r.h*0.25);
        assert!(!app.brush_cursor_visible());
        app.activate(Action::DetectionArea);
        assert!(app.active_marquee().is_none());
        assert_eq!(app.detection_search_region(),Some(region));
        assert!(app.brush_cursor_visible());
        app.activate(Action::DetectionArea);
        assert_eq!(app.detection_search_region(),Some(region));
        app.finish_editor(false);
        assert!(app.detection_area.is_none() && !app.detection_area_visible);
    }

    #[test]
    fn watermark_from_timeline_applies_to_the_source_mask() {
        let clip=test_clip().expect("video test fixture");let mut app=mk_app(&clip,1);
        app.set_cut_mode(true);app.begin_editor(false,None);
        assert!(matches!(app.editor.as_ref().unwrap().owner,crate::spatial::Owner::Source));
        let mut pixels=vec![0;app.masks[0].as_ref().unwrap().pixels.len()];pixels[500]=255;
        app.apply_watermark(crate::watermark::Proposal{pixels,samples:16, evidence: None, barely_changes: false}, None);
        app.finish_editor(true);
        assert_eq!(app.masks[0].as_ref().unwrap().pixels[500],255);
        assert!(app.cut_mode,"returns to the timeline after applying the source mask");
    }

    #[test]
    fn watermark_controls_fit_small_windows_and_results_are_undoable() {
        let clip=test_clip().expect("video test fixture");
        let mut app=mk_app(&clip,1);
        app.begin_editor(false,None);
        for width in [720.,900.,1280.] {
            app.vp=(width,800.);
            let controls=app.controls();
            let detect=controls.iter().find(|c|matches!(c.action,Action::Autodetect)).unwrap();
            assert!(detect.r.x>=app.workspace().rail);
            let reset=controls.iter().find(|c|matches!(c.action,Action::ResetEdit)).unwrap();
            assert!(detect.r.x+detect.r.w<=reset.r.x);
        }
        let mask=app.masks[0].as_mut().unwrap();
        mask.paint((10.,10.),(10.,10.),3.);
        let before=mask.pixels.clone();
        let mut proposal=vec![0;before.len()];proposal[500]=255;
        app.apply_watermark(crate::watermark::Proposal{pixels:proposal.clone(),samples:16, evidence: None, barely_changes: false}, None);
        assert_eq!(app.masks[0].as_ref().unwrap().pixels[500],255);
        assert!(before.iter().zip(app.masks[0].as_ref().unwrap().pixels.iter()).all(|(&a,&b)|a==0||b==255));
        app.key(Key::Undo);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*before);
        app.apply_watermark(crate::watermark::Proposal{pixels:proposal,samples:16, evidence: None, barely_changes: false}, None);
        app.finish_editor(false);
        assert!(app.masks[0].is_none(),"cancel restores pre-editor state");
    }

    #[test]
    fn mask_strokes_and_detections_undo_and_redo_from_the_button_bar() {
        let clip=test_clip().expect("video test fixture");
        let mut app=mk_app(&clip,1);app.begin_editor(false,None);
        assert!(app.controls().iter().any(|c|matches!(c.action,Action::RedoMask)));
        assert!(!app.can_undo_mask()&&!app.can_redo_mask());
        let empty=app.masks[0].as_ref().unwrap().pixels.clone();
        let r=app.content_rect(0);
        app.cursor_inside=true;app.cursor_moved(r.x+r.w*0.5,r.y+r.h*0.5);
        app.mouse_down(r.x+r.w*0.5,r.y+r.h*0.5);app.cursor_moved(r.x+r.w*0.6,r.y+r.h*0.5);app.mouse_up();
        let stroke=app.masks[0].as_ref().unwrap().pixels.clone();
        assert_ne!(*stroke,*empty);assert_eq!(app.mask_undo.len(),1,"one step per stroke");
        let mut proposal=vec![0;stroke.len()];proposal[0]=255;
        app.apply_watermark(crate::watermark::Proposal{pixels:proposal,samples:16, evidence: None, barely_changes: false}, None);
        let detected=app.masks[0].as_ref().unwrap().pixels.clone();
        app.activate(Action::UndoMask);assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*stroke);
        assert!(app.edit_history().undo);
        app.menu(crate::open::MenuAction::Undo);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*empty);
        assert!(!app.can_undo_mask());
        assert!(!app.edit_history().undo && app.edit_history().redo);
        app.activate(Action::RedoMask);
        app.menu(crate::open::MenuAction::Redo);
        assert!(!app.edit_history().redo);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*detected);
        app.activate(Action::UndoMask);
        app.mouse_down(r.x+r.w*0.2,r.y+r.h*0.2);app.mouse_up();
        assert!(!app.can_redo_mask(),"a new edit drops the redo steps");
    }

    #[test]
    fn search_area_is_outlined_and_the_rest_dimmed_only_while_detecting() {
        let clip=test_clip().expect("video test fixture");
        let mut app=mk_app(&clip,1);app.begin_editor(false,None);
        app.activate(Action::DetectionArea);app.activate(Action::DetectionArea);
        let dims=|app:&App|{let mut items=Vec::new();app.build_mask_layer(&mut items);
            items.iter().filter(|i|matches!(i,Item::Rect(r) if r.color==SEARCH_DIM)).count()};
        assert_eq!(dims(&app),0);
        let mask=app.masks[0].as_ref().unwrap();
        let (task,_sender,_)=crate::watermark::Task::test_pending(app.videos[0].spatial_id,mask.id,mask.revision);
        app.watermark_task=Some(task);
        let mut items=Vec::new();app.build_mask_layer(&mut items);
        assert!(items.iter().any(|i|matches!(i,Item::Mask{..})),"the mask stays drawn");
        assert!(items.iter().any(|i|matches!(i,Item::Rect(r) if r.color==CROP_LINE)),"dashed outline");
        app.detection_area=None;assert_eq!(dims(&app),0,"no area, nothing to outline");
    }

    #[test]
    fn watermark_stale_results_cannot_overwrite_paint_reset_or_closed_sessions() {
        let clip=test_clip().expect("video test fixture");
        let mut app=mk_app(&clip,1);app.begin_editor(false,None);
        let source=app.videos[0].spatial_id;
        let mask=app.masks[0].as_ref().unwrap();
        let (task,sender,cancel)=crate::watermark::Task::test_pending(source,mask.id,mask.revision);
        app.watermark_task=Some(task);
        let mask=app.masks[0].as_mut().unwrap();mask.paint((10.,10.),(10.,10.),3.);
        let painted=mask.pixels.clone();
        sender.send(Ok(crate::watermark::Proposal{pixels:vec![255;painted.len()],samples:16, evidence: None, barely_changes: false})).unwrap();
        app.poll_watermark();assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*painted);
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        let mask=app.masks[0].as_ref().unwrap();
        let (task,_,cancel)=crate::watermark::Task::test_pending(source,mask.id,mask.revision);
        app.watermark_task=Some(task);app.activate(Action::ResetEdit);
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        let mask=app.masks[0].as_ref().unwrap();
        let (task,_,cancel)=crate::watermark::Task::test_pending(source,mask.id,mask.revision);
        app.watermark_task=Some(task);app.finish_editor(false);
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert!(app.watermark_task.is_none());
    }

    #[test]
    fn watermark_button_runs_native_decode_and_applies_an_editable_draft() {
        use std::io::Write;
        let dir=std::env::temp_dir().join(format!("abner-watermark-{}",std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip=dir.join("overlay.mp4");
        let mut encoder=Command::new("ffmpeg").args(["-v","error","-y","-f","rawvideo","-pix_fmt","rgb24","-s","160x96","-r","4","-i","pipe:0","-c:v","libx264","-crf","10","-pix_fmt","yuv420p"])
            .arg(&clip).stdin(std::process::Stdio::piped()).spawn().unwrap();
        let mut state=17u32;let mut input=encoder.stdin.take().unwrap();
        for _ in 0..80 {let mut frame=Vec::new();for y in 0..96 {for x in 0..160 {
            for _ in 0..3 {state=state.wrapping_mul(1664525).wrapping_add(1013904223);
                frame.push(if (110..140).contains(&x)&&(64..80).contains(&y){240}else{(state>>24) as u8});}
        }}input.write_all(&frame).unwrap();}
        drop(input);assert!(encoder.wait().unwrap().success());
        let mut app=mk_app(&clip,1);app.begin_editor(false,None);
        assert!(tick_until(&mut app,Duration::from_secs(10),|a|a.videos[0].delivered&&!a.videos[0].seeking));
        let before=app.t;
        let r=app.controls().into_iter().find(|c|matches!(c.action,Action::Autodetect)).unwrap().r;
        app.mouse_down(r.x+r.w/2.,r.y+r.h/2.);app.mouse_up();
        assert!(app.detection_panel);
        let r=app.detection_run();app.mouse_down(r.x+r.w/2.,r.y+r.h/2.);app.mouse_up();
        assert!(app.watermark_task.is_some());
        assert!(tick_until(&mut app,Duration::from_secs(30),|a|a.watermark_task.is_none()),"detection did not finish");
        assert!(app.can_undo_mask(),"{}",app.mask_status);
        assert_eq!(app.t,before,"background sampling must not move the playhead");
        let mask=app.masks[0].as_ref().unwrap();
        assert_eq!(mask.pixels[70*160+120],255);
        app.detection_samples=7;app.detect_watermark();
        assert!(tick_until(&mut app,Duration::from_secs(30),|a|a.watermark_task.is_none()));
        assert!(!app.mask_status.contains("failed"),"{}",app.mask_status);
        app.finish_editor(true);assert_eq!(app.masks[0].as_ref().unwrap().pixels[70*160+120],255);
        assert!(!app.mask_mode);
    }

    #[test]
    fn source_edge_drag_resizes_cards_without_selecting_or_seeking() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.set_sources_width(280.0);
        app.tick(0.0, (1280.0, 1200.0), 2.0);
        let before = app.source_rail().card(0).row;
        let t = app.t;
        app.mouse_down(280.0, HEADER_H + 20.0);
        app.cursor_moved(200.0, HEADER_H + 20.0);
        app.mouse_up();
        assert_eq!(app.workspace().rail, 200.0);
        let after = app.source_rail().card(0).row;
        assert!(after.w < before.w && after.h < before.h);
        assert_eq!((app.active, app.t), (0, t));
        for (w, h) in [(1920, 1080), (1080, 1920), (1920, 800)] {
            app.videos[0].info.width = w;
            app.videos[0].info.height = h;
            let thumb = app.source_rail().card(0).thumb;
            assert!((thumb.w / thumb.h - w as f32 / h as f32).abs() < 1e-5);
            assert!(thumb.h <= (app.workspace().panel - 32.0) * PORTRAIT_THUMB_MAX + 0.001, "a portrait preview stops at 4:3");
            let card = app.source_rail().card(0).bounds;
            assert!(card.x <= thumb.x - 4.0 && card.x + card.w >= thumb.x + thumb.w + 4.0, "the card contains the preview rim");
            assert!((card.x + card.w / 2.0 - thumb.x - thumb.w / 2.0).abs() < 0.001, "portrait previews stay centered in label-width cards");
            assert!(thumb.h + 69.0 <= app.workspace().list.h + 0.001);
        }
        app.mouse_down(200.0, HEADER_H + 20.0);
        app.cursor_moved(90.0, HEADER_H + 20.0);
        app.mouse_up();
        assert_eq!(app.workspace().rail, RAIL_MIN_W);
    }

    #[test]
    fn dragging_past_the_narrowest_rail_collapses_it_and_the_focused_keycap_reopens_it() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        let vp = (1280.0, 1200.0);
        app.tick(0.0, vp, 2.0);
        app.mouse_down(SOURCES_DEFAULT_W, HEADER_H + 20.0);
        app.cursor_moved(40.0, HEADER_H + 20.0);
        assert!(!app.sidebar_visible, "past the snap point the rail folds");
        app.cursor_moved(150.0, HEADER_H + 20.0);
        assert!(app.sidebar_visible, "dragging back out reopens it");
        app.cursor_moved(-50.0, HEADER_H + 20.0);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S * 2.0, vp, 2.0);
        assert!(app.workspace().mini);
        // A different keycap just selects; the focused one reopens the rail
        // at the width the drag started from.
        let other = app.source_rail().mini_row(1);
        app.mouse_down(other.x + 4.0, other.y + 4.0);
        app.mouse_up();
        assert_eq!((app.active, app.sidebar_visible), (1, false));
        let focused = app.source_rail().mini_row(1);
        app.mouse_down(focused.x + 4.0, focused.y + 4.0);
        app.mouse_up();
        assert!(app.sidebar_visible);
        app.tick(RAIL_SLIDE_S * 2.0, vp, 2.0);
        assert_eq!(app.workspace().rail, SOURCES_DEFAULT_W);
    }

    #[test]
    fn recent_tile_lift_eases_toward_the_hovered_slot_and_settles() {
        let mut row = super::RecentRow { hover: Some(1), ..Default::default() };
        assert!(row.animate(super::TILE_LIFT_S / 2.0));
        assert!((row.lift[1] - 0.5).abs() < 1e-4);
        assert_eq!(row.lift[0], 0.0);
        assert!(row.animate(super::TILE_LIFT_S));
        assert_eq!(row.lift[1], 1.0);
        // Settled: nothing moves, so the launch loop may go idle.
        assert!(!row.animate(super::TILE_LIFT_S));
        row.hover = None;
        assert!(row.animate(super::TILE_LIFT_S / 2.0));
        assert!((row.lift[1] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn lifted_recent_tile_grows_about_its_centre_and_keeps_its_hit_rect() {
        let mut app = App::new(Vec::new(), &crate::config::Config::default());
        let clip = || super::RecentClip { info: None, rgba: Some(vec![0; 16]), failed: false };
        app.recent.tiles = vec![super::RecentTile {
            paths: vec![PathBuf::from("/a.mp4"), PathBuf::from("/b.mp4")],
            clips: vec![clip(), clip()],
        }];
        let thumbs = |app: &mut App| {
            let mut items = Vec::new();
            app.recent.hits.clear();
            app.push_recent_row(&mut items, 1280.0, 500.0, 900.0);
            items.into_iter().filter_map(|i| match i { Item::Thumb { r, slot, .. } => Some((slot, r)), _ => None }).collect::<Vec<_>>()
        };
        let rest = thumbs(&mut app);
        let hit = app.recent.hits[0];
        app.recent.hover = Some(0);
        app.recent.lift = vec![1.0];
        let lifted = thumbs(&mut app);
        // Front frame (slot 0) and the card behind it (slot 1), both up.
        assert_eq!(rest.len(), 2);
        assert_eq!(lifted.len(), 2);
        let (r0, r1) = (rest[0].1, lifted[0].1);
        assert!(r1.w > r0.w && r1.h > r0.h);
        assert!(((r1.x + r1.w / 2.0) - (r0.x + r0.w / 2.0)).abs() < 0.01);
        assert!(((r1.y + r1.h / 2.0) - (r0.y + r0.h / 2.0)).abs() < 0.01);
        assert!((r1.w / r0.w - (1.0 + super::TILE_LIFT)).abs() < 0.02);
        let h = app.recent.hits[0];
        assert_eq!((h.x, h.y, h.w, h.h), (hit.x, hit.y, hit.w, hit.h));
    }

    #[test]
    fn frame_detail_loads_real_images_and_selects_only_a_gop() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.playing = false;
        app.start_frame_detail(false);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.frame_detail() && !a.frame_detail_boot));
        let cut = app.cut.as_ref().unwrap();
        assert!((cut.pps * cut.duration / cut.frames.len() as f64 - 160.0).abs() < 1e-4);
        let before = cut.pps;
        app.cut_action(CutAction::Zoom(true));
        assert_eq!(app.cut.as_ref().unwrap().pps, before, "maximum detail is a hard ceiling");
        assert!(tick_until(&mut app, Duration::from_secs(20), |a| a.frame_tiles().iter().all(|(i,_,_,k,_)| a.cut_thumb.slot_of(a.frame_thumb_key(*i,*k)).is_some())));
        assert!(app.cut_thumb.pending.len() <= 2);
        let tile = app.frame_tiles()[2].4;
        let expected = app.cut.as_ref().unwrap().gop_at(app.cut_time_at(tile.x+tile.w/2.0)).unwrap();
        app.mouse_down(tile.x+tile.w/2.0,tile.y+tile.h/2.0);app.mouse_up();
        assert!(app.cut_gop);
        assert!((app.t-app.cut.as_ref().unwrap().frames[2]).abs()<1e-6,"clicking a card seeks that frame, not the next one");
        assert_eq!(app.cut_picks, vec![(expected.0,expected.1,false)]);
        assert!(expected.1 < app.cut.as_ref().unwrap().duration);
        app.key(Key::Backspace);
        assert!(app.cut.as_ref().unwrap().segments().iter().any(|s| s.cut && s.start==expected.0 && s.end==expected.1));
        app.cut_action(CutAction::Undo);
        // Deleting took the playhead, and the view, to the next kept clip:
        // come back to the frames whose decoded thumbnails are loaded.
        app.seek_all(0.0, true);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.frame_tiles().iter().any(|t| t.0 == 1)));
        let r=app.frame_mode_rects()[1];app.mouse_down(r.x+10.0,r.y+10.0);app.mouse_up();
        assert!(app.frame_changes);
        assert!(tick_until(&mut app, Duration::from_secs(20), |a| a.frame_tiles().iter().all(|(i,_,_,k,_)| a.cut_thumb.slot_of(a.frame_thumb_key(*i,*k)).is_some())));
        let decoded=app.cut_thumb.slot_of(-3).unwrap();
        let changes=app.cut_thumb.slot_of(-4).unwrap();
        assert_ne!(app.cut_thumb.cells[decoded].rgba,app.cut_thumb.cells[changes].rgba);
        for size in [(720.0,480.0),(1280.0,800.0)] {
            app.vp=size;
            let w=app.workspace();let lanes=app.cut_lanes();
            assert!(w.canvas.h>0.0 && w.transport.y>w.canvas.y);
            assert!((w.side.y+w.side.h-w.transport.y).abs()<0.01);
            assert!(lanes.keys.y+lanes.keys.h+39.0 <= w.timeline.y+w.timeline.h+0.01);
            let controls=app.controls();
            assert_eq!(controls.iter().filter(|c| matches!(c.action,Action::Cut(CutAction::FrameChanges(_)))).count(),2);
        }
    }


    #[test]
    fn encoding_regions_remain_visible_and_toolbar_fits() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.set_cut_default(true);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.cut.as_ref().unwrap().scanning()));
        {
            let cut = app.cut.as_mut().unwrap();
            cut.snap = Snap::Frame; cut.split(cut.frames[10]); cut.pps = 1200.0;
        }
        let pending = app.cut.as_ref().unwrap().pending_gops().len();
        assert!(pending > 0);
        let video = app.cut_lanes().video;
        assert!(app.cut_encode_regions().iter().all(|(_,r)| r.y >= video.y + video.h));
        assert!(app.cut_thumb_rects().is_empty(), "frame cells replace the poster at close zoom");
        assert_eq!(app.cut.as_ref().unwrap().pending_gops().len(), pending);
        for width in [720.0, 900.0, 1280.0] {
            app.vp = (width, 800.0);
            let controls = app.controls();
            let all = controls.iter().find(|c| matches!(c.action, Action::Cut(CutAction::EncodeAll))).unwrap();
            assert!(all.r.x >= 0.0 && all.r.x + all.r.w <= width);
            let footer = app.cut_footer_render();
            assert!((all.r.x, all.r.y, all.r.w, all.r.h) == (footer.x, footer.y, footer.w, footer.h), "Render is a footer button");
            let export = controls.iter().find(|c| matches!(c.action, Action::Export)).unwrap().r;
            assert!(app.footer_fullscreen().x + app.footer_fullscreen().w <= width);
            assert!(export.y < all.r.y && export.x + export.w <= width);
            assert!(!app.cut_encode_regions().is_empty());
        }
    }

    #[test]
    fn frame_marker_detail_follows_zoom_and_key_flag() {
        let mut items = Vec::new();
        let r = RectPx { x: 0.0, y: 0.0, w: 9.0, h: 56.0 };
        draw_frame_marker(&mut items, r, 'B', false, 35);
        assert!(items.is_empty());
        for (width, labels) in [(10.0, 0), (31.0, 0), (32.0, 1), (79.0, 1), (80.0, 2)] {
            items.clear();
            draw_frame_marker(&mut items, RectPx { w: width, ..r }, 'B', false, 35);
            assert_eq!(items.iter().filter(|i| matches!(i, Item::Text(_))).count(), labels);
        }
        items.clear();
        draw_frame_marker(&mut items, RectPx { w: 112.0, ..r }, 'I', false, 0);
        let Item::Rect(i) = &items[0] else { panic!() };
        assert_eq!(i.border_color, hex_color(FRAME_I));
        items.clear();
        draw_frame_marker(&mut items, RectPx { w: 112.0, ..r }, 'I', true, 0);
        let Item::Rect(i) = &items[0] else { panic!() };
        assert_eq!(i.border_color, hex_color(FRAME_KEY));
    }

    use super::*;
    use crate::probe;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, Instant};

    fn pointer_down(app: &mut App, x: f32, y: f32) {
        let r = app.content_rect(app.active);
        let v = &app.videos[app.active];
        app.mouse_down(r.x + x * r.w / v.info.width as f32, r.y + y * r.h / v.info.height as f32);
    }
    fn pointer_move(app: &mut App, x: f32, y: f32) {
        let r = app.content_rect(app.active);
        let v = &app.videos[app.active];
        app.cursor_moved(r.x + x * r.w / v.info.width as f32, r.y + y * r.h / v.info.height as f32);
    }

    #[test]
    fn inspector_directory_has_pointer_and_opens_the_focused_path() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.vp = (1280.0, 800.0);
        app.key(Key::Char('m'));
        let inspector = app.workspace().inspector;
        let (x, y) = (inspector.x + 24.0, inspector.y + 195.0);
        app.cursor_moved(x, y);
        assert!(matches!(app.crop_cursor(), Some(CropCursor::Pointer)));
        app.mouse_down(x, y);
        assert!(app.take_cmds().iter().any(|cmd| matches!(cmd,
            Cmd::OpenDirectory(path) if Some(path.as_path()) == clip.parent())));
        app.set_sources_visible(false);
        app.cursor_moved(x, y);
        assert!(!matches!(app.crop_cursor(), Some(CropCursor::Pointer)));
    }

    #[test]
    fn native_workspace_selection_matches_header_for_every_transition() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        for from in WorkspacePage::ORDER {
            for to in WorkspacePage::ORDER {
                app.select_workspace_mode(WorkspacePage::Sources);
                app.select_workspace_mode(from);
                app.select_workspace_mode(to);
                let expected = if from == WorkspacePage::Process && matches!(to, WorkspacePage::Mask | WorkspacePage::Crop) { from } else { to };
                assert_eq!(app.workspace_mode(), expected, "{from:?} -> {to:?}");
                let selected: Vec<_> = app.mode_selector().controls().into_iter()
                    .filter(|c| c.selected).collect();
                assert_eq!(selected.len(), 1);
                assert!(matches!(selected[0].action, Action::Tool(mode) if mode == expected));
            }
        }
        app.select_workspace_mode(WorkspacePage::Sources);
        app.key(Key::Char('m'));
        assert_eq!(app.workspace_mode(), WorkspacePage::Mask);
        app.key(Key::Escape);
        assert_eq!(app.workspace_mode(), WorkspacePage::Sources);
        assert_eq!(WorkspacePage::from_menu_tag(99), None);
        assert_eq!(app.workspace_mode(), WorkspacePage::Sources);
    }

    #[test]
    fn export_to_process_draws_one_preview_and_reclaims_hidden_sidebar_space() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280., 800.);
        app.tick(0., vp, 1.);
        for page in [WorkspacePage::Export, WorkspacePage::Process] {
            let tab = app.mode_selector().controls().into_iter()
                .find(|c| matches!(c.action, Action::Tool(n) if n == page)).unwrap();
            app.mouse_down(tab.r.x + 10., tab.r.y + 10.);
            app.mouse_up();
            assert_eq!(app.workspace_mode(), page);
            let open = app.canvas();
            let width = if matches!(page, WorkspacePage::Process | WorkspacePage::Export) { 280. } else { SOURCES_DEFAULT_W };
            assert_eq!(app.page_viewport().sidebar_width, width);
            for shown in [false, true] {
                let toggle = if shown { app.page_viewport().compact_button() } else { app.sidebar_toggle() };
                app.mouse_down(toggle.x + 8., toggle.y + 8.);
                app.mouse_up();
                app.tick(RAIL_SLIDE_S / 2., vp, 1.);
                let moving = app.page_viewport();
                assert!(moving.sidebar_width > RAIL_MINI_W && moving.sidebar_width < width);
                assert!(moving.panel_x < 0. && moving.panel_visible());
                assert_eq!(moving.panel_width, width);
                let frame = app.tick(0.25, vp, 1.);
                assert_eq!(app.page_viewport().sidebar_width, if shown { width } else { RAIL_MINI_W });
                let canvas = app.canvas();
                assert_eq!(canvas.w > open.w, !shown);
                if page == WorkspacePage::Export { continue; } // Export also draws a source thumbnail.
                let mut clip = None;
                let mut previews = 0;
                let mut thumbnails = 0;
                for item in frame.items {
                    match item {
                        Item::Clip(r) => clip = r,
                        Item::Video { a, r, .. } if r.w == 52. && r.h == 27. => {
                            assert_eq!(a, app.active);
                            thumbnails += 1;
                        }
                        Item::Video { a, .. } => {
                            assert_eq!(a, app.active);
                            let r = clip.expect("preview clipped to this page's canvas");
                            assert_eq!((r.x, r.w), (canvas.x, canvas.w));
                            assert!(r.y >= canvas.y && r.y + r.h < canvas.y + canvas.h, "room below the image for its format");
                            previews += 1;
                        }
                        _ => {}
                    }
                }
                assert_eq!(previews, 1);
                assert_eq!(thumbnails, usize::from(shown));
            }
        }
    }

    #[test]
    fn ctrl_shift_brackets_walk_the_header_tabs_without_wrapping() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.key(Key::PrevMode);
        assert_eq!(app.workspace_mode(), WorkspacePage::Sources, "Sources is the first tab");
        app.key(Key::NextMode);
        assert_eq!(app.workspace_mode(), WorkspacePage::Timeline, "Timeline follows Sources");
        app.key(Key::NextMode);
        assert_eq!(app.workspace_mode(), WorkspacePage::Process, "Process follows Timeline");
        app.key(Key::PrevMode);
        assert_eq!(app.workspace_mode(), WorkspacePage::Timeline);
        for _ in 0..6 { app.key(Key::NextMode); }
        assert_eq!(app.workspace_mode(), WorkspacePage::Export, "Export is the last tab");
    }

    #[test]
    fn process_crop_editor_fits_below_its_bar_and_can_zoom_out() {
        let Some(clip)=test_clip() else{return};let mut app=mk_app(&clip,1);
        app.select_workspace_mode(WorkspacePage::Process);
        // A window whose height limits the fit, as a portrait clip does.
        app.tick(0.,(1600.,700.),1.);
        app.start_crop(None);app.tick(0.,(1600.,700.),1.);
        assert!(app.processors.open&&app.crop.is_some());
        let top=app.content_rect(app.active).y;
        assert!(top>=HEADER_H+ButtonBar::HEIGHT,"the top handles clear the editor bar ({top})");
        app.cursor=(800.,400.);app.pinch(-0.5);
        assert!((app.zoom-CROP_ZOOM_OUT).abs()<1e-5,"the marquee may zoom out past fit");
        app.crop=None;app.zoom=1.;app.pinch(-0.5);
        assert_eq!(app.zoom,1.,"without it a pinch stops at fit");
    }

    #[test]
    fn temporary_editor_apply_cancel_and_ownership() {
        let Some(clip)=test_clip() else{return};let mut app=mk_app(&clip,2);
        assert_eq!(app.mode_selector().controls().len(),4);
        app.begin_editor(true,None);let crop=Crop{x:20.,y:10.,w:100.,h:100.};app.crop=Some(crop);
        app.finish_editor(false);assert!(app.videos[0].input_crop.is_none());
        app.begin_editor(true,None);app.crop=Some(crop);app.finish_editor(true);
        assert_eq!(app.videos[0].input_crop,Some(crop));assert!(app.videos[1].input_crop.is_none());
        // An upright MP4 carries the crop as metadata; a rotated one renders.
        assert_eq!(app.encode_status().0,"STREAM COPY");
        app.videos[0].info.rotation=Some(90.);assert_eq!(app.encode_status().0,"FULL RE-ENCODE");app.videos[0].info.rotation=None;
        app.set_cut_mode(true);assert_eq!(app.cut.as_ref().unwrap().crop_at(0.),Some(crop));
        app.activate(Action::Tool(WorkspacePage::Sources));app.begin_editor(true,None);app.crop=Some(Crop::full(320,180));app.finish_editor(true);
        assert!(app.videos[0].input_crop.is_none());assert_eq!(app.cut.as_ref().unwrap().crop_at(0.),Some(crop));
        app.begin_editor(false,None);app.masks[0].as_mut().unwrap().paint((10.,10.),(10.,10.),3.);app.finish_editor(true);
        let saved=app.masks[0].as_ref().unwrap().pixels.clone();
        app.begin_editor(false,None);app.masks[0].as_mut().unwrap().paint((80.,80.),(80.,80.),3.);
        app.select(1);assert_eq!(app.active,0);app.finish_editor(false);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*saved);
        assert_eq!(app.mode_selector().controls().len(),4);
    }

    #[test]
    fn workspace_controls_select_tools_and_never_paint_the_shell() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.vp = (1280.0, 1200.0);
        let click = |app: &mut App, action: fn(Action) -> bool| {
            let r = app.controls().into_iter().find(|c| action(c.action)).unwrap().r;
            app.mouse_down(r.x + r.w / 2.0, r.y + r.h / 2.0);
            app.mouse_up();
        };
        click(&mut app, |a| matches!(a, Action::View(Mode::Blend)));
        assert_eq!(app.mode, Mode::Blend);
        click(&mut app, |a| matches!(a, Action::LaunchEditor(true)));
        assert!(app.mask_mode && app.crop.is_some() && !app.playing);
        let crop = app.crop;
        // A zoomed crop can extend underneath the shell, but the shell owns input.
        app.zoom = 4.0;
        app.mouse_down(120.0, app.workspace().inspector.y + 30.0);
        app.cursor_moved(130.0, app.workspace().inspector.y + 40.0);
        app.mouse_up();
        assert_eq!(app.crop, crop);
        click(&mut app, |a| matches!(a, Action::CancelEdit));
        click(&mut app, |a| matches!(a, Action::LaunchEditor(false)));
        assert!(app.mask_mode && app.crop.is_none());
        let r = app.source_rail().card(1).row;
        app.mouse_down(r.x + 60.0, r.y + 25.0);
        app.mouse_up();
        assert_eq!(app.active, 0, "an editor keeps its owning source");
        assert!(app.masks[1].is_none());
        app.mouse_down(300.0, HEADER_H + 20.0);
        app.cursor_moved(350.0, HEADER_H + 20.0);
        app.mouse_up();
        assert_eq!(app.masks[0].as_ref().unwrap().revision, 0);
        let brush = app.brush_diameter;
        click(&mut app, |a| matches!(a, Action::Brush(true)));
        assert!(app.brush_diameter > brush);
        click(&mut app, |a| matches!(a, Action::Tool(WorkspacePage::Sources)));
        assert!(!app.mask_mode);
        assert!(app.videos.iter().all(|v| v.last_frame.is_none()));
        assert_eq!(app.mode, Mode::Blend);
    }

    #[test]
    fn duplicate_sources_preserve_time_and_media() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(tick_until(&mut app, Duration::from_secs(3), |a| a.started && a.t > 0.1));
        app.playing = false;
        let t = app.t;
        let size = std::fs::metadata(&clip).unwrap().len();
        app.key(Key::DuplicateSources);
        assert_eq!(app.t, t);
        assert!(!app.playing);
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.active, 1);
        assert_eq!(app.source_file_count(), 1);
        assert_eq!(app.videos.iter().map(|v| v.linked_copy).collect::<Vec<_>>(), [false, true, false]);
        assert!(app.videos.iter().all(|v| v.info.path == clip));
        assert_eq!(std::fs::metadata(&clip).unwrap().len(), size);
        assert!(app.take_cmds().iter().any(|c| matches!(c, Cmd::VideosChanged)));
        assert!(tick_until(&mut app, Duration::from_secs(3), |a| a.videos.iter().all(|v| v.delivered && !v.pending)));
        for v in &app.videos { assert!((v.shown_pts - app.videos[0].shown_pts).abs() < 1.0 / app.fps); }
        app.key(Key::Close);
        assert_eq!(app.videos.len(), 2);
        assert!(clip.exists());
        app.add_videos(vec![mk_video(&clip)], true);
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.active, 2);
        assert!(!app.videos[2].linked_copy);
    }

    #[test]
    fn process_and_export_do_not_emit_hidden_source_tooltips() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.tick(0.0, (1280.0, 800.0), 1.0);
        let button = app.source_rail().card(0).remove_button();
        app.cursor = (button.x + 12.0, button.y + 12.0);
        app.cursor_inside = true;
        let mut source_items = Vec::new();
        app.build_sources(&mut source_items);
        assert!(source_items.iter().any(|i| matches!(i, Item::Text(t) if t.tooltip && t.text == "Remove source")));
        for mode in [WorkspacePage::Process, WorkspacePage::Export] {
            app.zoom = 2.0;
            app.center = (0.7, 0.6);
            app.activate(Action::Tool(mode));
            assert_eq!(app.zoom, 1.0);
            assert_eq!(app.center, (0.5, 0.5));
            let mut items = Vec::new();
            app.build_sources(&mut items);
            assert!(items.is_empty());
        }
    }
    #[test]
    fn source_hover_button_removes_the_target_card() {
        let Some(clip) = test_clip() else { return; };
        let mut app = mk_app(&clip, 2); app.vp = (1280.,800.);
        app.videos[1].info.width = 720;
        app.videos[1].info.height = 1280;
        let card = app.source_rail().card(1);
        assert!(card.preview.w > card.thumb.w);
        let remove = card.remove_button();
        assert_eq!(remove.x + remove.w, card.preview.x + card.preview.w);
        app.mouse_down(remove.x+12.,remove.y+12.); app.mouse_up();
        assert_eq!(app.videos.len(),1); assert!(clip.exists());
    }

    #[test]
    fn source_toolbar_crop_reshapes_its_thumb() {
        let Some(clip) = test_clip() else { return; };
        let mut app = mk_app(&clip, 2); app.vp = (1280.,1100.);
        let before = app.source_rail().card(1).thumb;
        app.select(1);
        app.activate(Action::LaunchEditor(true));
        let (w,h) = (app.videos[1].info.width as f32, app.videos[1].info.height as f32);
        app.crop = Some(Crop { x: 0., y: 0., w: h/2., h: h/2. });
        app.finish_editor(true);
        assert!(app.videos[1].input_crop.is_some() && app.videos[0].input_crop.is_none());
        let after = app.source_rail().card(1).thumb;
        assert!((after.w/after.h-1.).abs()<1e-3, "the card takes the crop's shape");
        assert!((before.w/before.h-w/h).abs()<1e-3);

    }

    #[test]
    fn duplicate_viewed_source_while_playing_stays_frame_locked() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(3), |a| a.started && a.t > 0.1));
        let t = app.t;
        app.duplicate_sources();
        assert!(app.playing);
        assert_eq!(app.t, t);
        assert_eq!(app.videos.len(), 2);
        assert!(tick_until(&mut app, Duration::from_secs(3), |a| a.videos.iter().all(|v| v.delivered)));
        assert!((app.videos[0].shown_pts - app.videos[1].shown_pts).abs() <= 1.0 / app.fps + 1e-6);
    }

    #[test]
    fn header_theme_key_switches_both_ways() {
        use crate::config::HeaderTheme;
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (1440., 800.);
        let key = app.theme_toggle();
        assert_eq!(key.x + key.w + TAB_GAP, app.inspector_toggle().x);
        let (x, y) = (key.x + key.w / 2., key.y + key.h / 2.);
        assert!(!app.titlebar_background(x, y));
        assert_eq!(app.header_theme, HeaderTheme::Dark);
        for theme in [HeaderTheme::Light, HeaderTheme::Dark] {
            app.mouse_down(x, y);
            app.mouse_up();
            assert_eq!(app.header_theme, theme);
            let frame = app.tick(0., app.vp, 1.);
            assert_eq!(frame.clear, if theme == HeaderTheme::Light { hex_color(crate::workspace_theme::PAPER) } else { FRAME_BG });
            assert!(app.sidebar_visible);
        }
    }

    #[test]
    fn native_titlebar_excludes_controls_content_and_fullscreen() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (1280.0, 800.0);
        // Four permanent tabs; temporary editor tabs share the same header area.
        let tabs = app.header_tabs();
        assert_eq!((tabs.x, tabs.w, tabs.h), (378., 464., TAB_H));
        assert!(app.titlebar_background(950.0, 20.0));
        assert!(!app.titlebar_background(50.0, 20.0));
        assert!(!app.titlebar_background(100.0, 20.0));
        assert!(app.titlebar_background(350.0, 20.0), "no permanent editor tab");
        assert!(!app.titlebar_background(700.0, HEADER_H));
        for mode in [WorkspacePage::Timeline, WorkspacePage::Process, WorkspacePage::Crop, WorkspacePage::Mask, WorkspacePage::Sources] {
            app.select_workspace_mode(WorkspacePage::Sources);
            app.activate(Action::Tool(mode));
            let controls = app.mode_selector().controls();
            assert_eq!(controls.len(), if matches!(mode, WorkspacePage::Crop | WorkspacePage::Mask){5}else{4});
            assert_eq!(controls.iter().filter(|c| c.selected).count(), 1);
            let during = app.header_tabs();
            assert_eq!((during.x + during.w / 2., during.y, during.h), (app.vp.0 / 2. - 30., tabs.y, tabs.h));
            assert_eq!(during.w, controls.len() as f32 * TAB_W + (controls.len() - 1) as f32 * TAB_GAP);
            for control in &controls {
                assert!(!app.titlebar_background(control.r.x + control.r.w/2.,control.r.y + control.r.h/2.));
                assert_eq!(control.selected,matches!(control.action,Action::Tool(i) if i == mode));
            }
        }
        app.set_cut_mode(true);
        for c in app.controls().iter().filter(|c| c.r.y < HEADER_H) {
            assert!(!app.titlebar_background(c.r.x + c.r.w / 2.0, c.r.y + c.r.h / 2.0));
        }
        app.fullscreen = true;
        assert!(!app.titlebar_background(600.0, 20.0));
        app.fullscreen = false;
        app.show_ui = false;
        assert!(!app.titlebar_background(600.0, 20.0));
    }

    /// The grip along the top edge of the rail's focused inspector
    /// folds the panel down behind the action row over DETAIL_SLIDE_S and
    /// back; the list takes the room, the grip stays reachable, and the
    /// directory row stops answering while the panel is away.
    #[test]
    fn inspector_grip_folds_the_detail_panel_and_the_list_takes_the_room() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (1280.0, 900.0);
        let open = app.workspace();
        assert_eq!((open.inspector.h, open.grip.h), (146., 10.));
        assert_eq!(open.grip.y + open.grip.h, open.inspector.y);
        assert!(open.list.y + open.list.h + RAIL_FOOTER_H <= open.grip.y);
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleDetail) && c.selected));
        app.cursor_moved(open.grip.x + 140.0, open.grip.y + 7.0);
        assert!(matches!(app.crop_cursor(), Some(CropCursor::Pointer)));
        app.mouse_down(open.grip.x + 140.0, open.grip.y + 7.0);
        app.mouse_up();
        assert!(!app.show_detail);
        let desc = app.tick(DETAIL_SLIDE_S / 2.0, (1280.0, 900.0), 2.0);
        assert!(desc.animating);
        let mid = app.workspace();
        assert!(mid.inspector.h > 0.0 && mid.inspector.h < 146., "{}", mid.inspector.h);
        assert!(mid.inspector.y > open.inspector.y && mid.list.h > open.list.h);
        assert!(!app.inspector_path_hit(mid.inspector.x + 24.0, mid.inspector.y + 195.0));
        app.tick(DETAIL_SLIDE_S, (1280.0, 900.0), 2.0);
        let shut = app.workspace();
        assert_eq!(shut.inspector.h, 0.0);
        assert_eq!(shut.grip.y + shut.grip.h, open.inspector.y + 146.);
        assert_eq!(shut.list.h, open.list.h + 146.);
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleDetail) && !c.selected));
        // The grip rode down with the edge; a click there brings it back.
        app.mouse_down(shut.grip.x + 140.0, shut.grip.y + 7.0);
        app.mouse_up();
        app.tick(DETAIL_SLIDE_S, (1280.0, 900.0), 2.0);
        let back = app.workspace();
        assert_eq!((back.inspector.y, back.inspector.h, back.list.h), (open.inspector.y, 146., open.list.h));
        // Hiding the rail takes the grip with it.
        app.set_sources_visible(false);
        assert_eq!(app.workspace().grip.h, 0.0);
    }

    /// A rail too short for a source card plus the focused inspector has
    /// no inspector at all (cut mode's rail ends at the transport, so a
    /// window that fits Input's inspector need not fit cut mode's), and
    /// the list, however short, never reaches past the transport.
    #[test]
    fn short_rail_drops_the_inspector_instead_of_overlapping_the_transport() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.vp = (1280.0, 800.0);
        let input = app.workspace();
        assert_eq!(input.inspector.h, 146.);
        app.set_cut_default(true);
        assert_eq!(app.workspace().inspector.h, input.inspector.h);
        app.vp.1 = 720.;
        let cut = app.workspace();
        assert_eq!((cut.inspector.h, cut.grip.h), (0.0, 0.0));
        assert!(cut.list.y + cut.list.h + RAIL_FOOTER_H <= cut.transport.y);
        app.vp = (1280.0, 1000.0);
        assert_eq!(app.workspace().inspector.h, input.inspector.h);
    }

    #[test]
    fn narrow_timeline_keeps_the_source_sidebar_toggle_available() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.set_cut_default(true);
        app.vp = (1280.0, 800.0);
        let wide = app.workspace();
        assert!(wide.panel > 0.0 && wide.side.w > 0.0 && !wide.mini);
        app.vp = (960.0, 800.0);
        let narrow = app.workspace();
        assert_eq!((narrow.rail, narrow.side.w), (wide.rail, 0.));
        let toggle = app.sidebar_toggle();
        app.mouse_down(toggle.x + 8., toggle.y + 8.);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S, app.vp, 1.);
        assert!(app.workspace().mini);
        app.mouse_down(toggle.x + 8., toggle.y + 8.);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S, app.vp, 1.);
        assert_eq!(app.workspace().rail, wide.rail);
        app.vp = (1280.0, 800.0);
        assert!(app.workspace().panel > 0.0);
    }

    /// The header's sidebar toggle (Figma 278:573) hides the Sources rail:
    /// the canvas takes the width, the rail's own controls go with it, the
    /// shared selector stays put, and the state survives a mode switch.
    #[test]
    fn sidebar_toggle_hides_the_source_rail_and_survives_mode_switches() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (1280.0, 800.0);
        let tabs = app.header_tabs();
        assert_eq!(app.workspace().rail, SOURCES_DEFAULT_W);
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleSources) && c.selected));
        let r = app.sidebar_toggle();
        assert_eq!((r.x, r.y, r.w, r.h), (74., 5.5, 28., 28.));
        assert!(tabs.x >= r.x + r.w + TAB_GAP);
        app.mouse_down(r.x + 16.0, r.y + 14.0);
        app.mouse_up();
        assert!(!app.sidebar_visible);
        // The panel slides out over RAIL_SLIDE_S: half-way the layout has
        // given the canvas part of the width while the cards keep theirs
        // and sit partly off-screen; settled, the rail is gone.
        app.tick(RAIL_SLIDE_S / 2.0, (1280.0, 800.0), 2.0);
        let mid = app.workspace();
        assert!(mid.rail > 0.0 && mid.rail < SOURCES_DEFAULT_W, "{}", mid.rail);
        assert_eq!((mid.panel, mid.canvas.x, mid.list.w), (SOURCES_DEFAULT_W, mid.rail, SOURCES_DEFAULT_W));
        assert_eq!(app.source_rail().card(0).row.w, SOURCES_DEFAULT_W - 24.0);
        assert!(app.source_rail().card(0).row.x < 12.0);
        let desc = app.tick(RAIL_SLIDE_S, (1280.0, 800.0), 2.0);
        assert!(!desc.animating || app.playing);
        let l = app.workspace();
        // Settled, the rail is the mini strip: the toggle at its top and a
        // keycap per clip, the cards and their controls gone.
        assert!(l.mini);
        assert_eq!((l.rail, l.canvas.x, l.canvas.w, l.panel, l.inspector.h), (RAIL_MINI_W, RAIL_MINI_W, 1280.0 - RAIL_MINI_W - 10., 0.0, 0.0));
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleSources) && !c.selected));
        let t = app.header_tabs();
        assert_eq!((t.x, t.y, t.w, t.h), (tabs.x, tabs.y, tabs.w, tabs.h));
        let mini = app.sidebar_toggle();
        assert_eq!((mini.x, mini.y), (r.x, r.y));
        // Clicking where a card used to be reaches the canvas, not a clip;
        // a keycap in the strip still picks its clip.
        app.mouse_down(60.0, HEADER_H + 80.0);
        app.mouse_up();
        assert_eq!(app.active, 0);
        let cap = app.source_rail().card(1).row;
        assert!(cap.x >= 0.0 && cap.x + cap.w <= RAIL_MINI_W && cap.y == app.source_rail().card(0).row.y + RAIL_MINI_PITCH);
        app.mouse_down(cap.x + 16.0, cap.y + 16.0);
        app.mouse_up();
        assert_eq!(app.active, 1);
        app.key(Key::Char('1'));
        app.key(Key::Char('m'));
        assert!(app.mask_mode);
        assert_eq!(app.workspace().rail, RAIL_MINI_W);
        let mini = app.sidebar_toggle();
        app.mouse_down(mini.x + 16.0, mini.y + 14.0);
        app.mouse_up();
        assert!(app.sidebar_visible && app.mask_mode);
        app.tick(RAIL_SLIDE_S, (1280.0, 800.0), 2.0);
        assert_eq!(app.workspace().rail, SOURCES_DEFAULT_W);
        // Timeline mode keeps the rail beside the video and a click there
        // re-cuts the chosen clip; the toggle hides it there too.
        app.key(Key::Char('m'));
        app.vp = (1280.0, 1100.0);
        app.set_cut_mode(true);
        assert!(app.cut_mode);
        let l = app.workspace();
        assert_eq!((l.rail, l.canvas.x, l.transport.x, l.timeline.x), (SOURCES_DEFAULT_W, SOURCES_DEFAULT_W, 0.0, 0.0));
        assert!(l.canvas.x + l.canvas.w <= l.side.x);
        let second = app.source_rail().card(1).row;
        assert!(second.y + second.h <= l.list.y + l.list.h, "two cards fit at this height");
        app.mouse_down(second.x + 60.0, second.y + 25.0);
        app.mouse_up();
        assert_eq!(app.active, 1);
        assert!(app.cut_mode && app.cut_video == 1);
        let r = app.sidebar_toggle();
        app.mouse_down(r.x + 16.0, r.y + 14.0);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S, (1280.0, 1100.0), 2.0);
        let l = app.workspace();
        assert!(!app.sidebar_visible && app.cut_mode);
        assert_eq!((l.rail, l.canvas.x), (RAIL_MINI_W, RAIL_MINI_W));
        app.mouse_down(mini.x + 16.0, mini.y + 14.0);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S, (1280.0, 1100.0), 2.0);
        // The right toggle slides the timeline's inspector off the right
        // edge, independently of the rail, and the canvas takes the width.
        let t = app.inspector_toggle();
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleInspector) && c.selected));
        assert!(app.controls().iter().all(|c| !matches!(c.action, Action::Cut(CutAction::Export)) || c.r.x + c.r.w <= t.x));
        let before = app.workspace();
        assert_eq!((before.side.x, before.side.w), (1280.0 - CUT_SIDE_W, CUT_SIDE_W));
        app.mouse_down(t.x + 16.0, t.y + 14.0);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S / 2.0, (1280.0, 1100.0), 2.0);
        let mid = app.workspace();
        assert!(mid.side.x > before.side.x && mid.side.x < 1280.0 && mid.side.w == CUT_SIDE_W);
        assert_eq!(mid.canvas.x + mid.canvas.w, mid.side.x);
        app.tick(RAIL_SLIDE_S, (1280.0, 1100.0), 2.0);
        let l = app.workspace();
        assert!(!app.show_inspector && app.sidebar_visible);
        assert_eq!((l.side.w, l.canvas.x + l.canvas.w, l.rail), (0.0, 1270.0, SOURCES_DEFAULT_W));
        app.mouse_down(t.x + 16.0, t.y + 14.0);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S, (1280.0, 1100.0), 2.0);
        assert_eq!(app.workspace().side.x, before.side.x);
        app.set_cut_mode(false);
        let card = app.source_rail().card(0).row;
        assert_eq!((card.y, card.h), (HEADER_H + RAIL_HEAD_H + SOURCE_LIST_TOP_PAD, app.source_rail().rows[0].pitch - 12.0));
        let thumb = app.source_rail().card(0).thumb;
        let info = &app.videos[0].info;
        assert!((thumb.w / thumb.h - info.width as f32 / info.height as f32).abs() < 1e-5);
        assert_eq!(app.source_rail().card(1).row.y - card.y, app.source_rail().rows[0].pitch);
    }

    #[test]
    fn sources_scroll_by_pixels_and_hit_partially_visible_rows() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 12);
        app.vp = (720.0, 480.0);
        for expanded in [true, false] {
            app.set_sources_visible(expanded);
            app.source_scroll = 0.0;
            let list = app.workspace().list;
            app.cursor_moved(20.0, list.y + 12.0);
            let before = app.source_rail().card(0).row.y;
            app.scroll(0.0, -7.5);
            assert_eq!(app.source_rail().visible.start, 0);
            assert!((app.source_rail().card(0).row.y - (before - 7.5)).abs() < 0.001);
            app.scroll(0.0, -2.25);
            assert!((app.source_rail().scroll - 9.75).abs() < 0.001);

            // The last visible row is included even when only its top fits.
            let last = app.source_rail().visible.end - 1;
            let row = app.source_rail().card(last).bounds;
            assert!(row.y < list.y + list.h);
            app.mouse_down(row.x + row.w / 2.0, row.y + 1.0);
            app.mouse_up();
            assert_eq!(app.active, last);

            app.cursor_moved(20.0, list.y + 12.0);
            app.scroll(0.0, -100000.0);
            assert_eq!(app.source_rail().scroll, app.source_rail().max_scroll);
            let end = app.source_rail().card(11).row;
            assert!(end.y + end.h <= list.y + list.h + 0.001);
            app.scroll(0.0, 100000.0);
            assert_eq!(app.source_rail().scroll, 0.0);
        }
    }

    #[test]
    fn workspace_geometry_and_scroll_keep_every_clip_reachable() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 9);
        for vp in [(720.0, 480.0), (900.0, 520.0), (1280.0, 800.0)] {
            app.vp = vp;
            let l = app.workspace();
            assert_eq!(l.canvas.x, l.rail);
            let bar = l.surface.button_bar.unwrap().r;
            assert_eq!((l.canvas.y + l.canvas.h, bar.y + bar.h), (bar.y, l.transport.y));
            for c in app.controls() {
                assert!(c.r.x + c.r.w <= vp.0, "control overflow at {vp:?}: {}", c.label);
            }
            app.key(Key::Char('9'));
            assert_eq!(app.active, 8);
            assert!(app.source_rail().visible.contains(&8));
            let r = app.source_rail().card(8).row;
            assert!(r.y + r.h <= l.list.y + l.list.h);
            app.cursor_moved(20.0, l.list.y + 12.0);
            app.scroll(0.0, 40.0);
            assert!(app.source_rail().visible.start < 8);
        }
        app.key(Key::Enter);
        let c = app.workspace().canvas;
        assert_eq!((c.x, c.y, c.w, c.h), (0.0, 0.0, 1280.0, 800.0));
    }

    #[test]
    fn side_by_side_press_focuses_the_clip_under_it_before_release() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.mode = Mode::SideBySide;
        assert_eq!(app.active, 0);
        let r = app.content_rect(2);
        app.mouse_down(r.x + r.w / 2., r.y + r.h / 2.);
        assert_eq!(app.active, 2, "focus moves on the press, not the release");
        // The ring follows: one orange border, on the focused picture.
        let rings = |app: &mut App| app.tick(0., (1280., 800.), 1.).items.iter().filter_map(|i| match i {
            Item::Rect(r) if r.border_w == FOCUS_RING_W && r.border_color == hex_color(SOURCE_RING) && r.color[3] == 0. => Some(r.r),
            _ => None,
        }).collect::<Vec<_>>();
        let ring = rings(&mut app);
        assert_eq!(ring.len(), 1);
        let cell = app.video_cell(2);
        assert!(ring[0].x >= cell.x - 0.5 && ring[0].x + ring[0].w <= cell.x + cell.w + 0.5);
        assert!(app.drag.is_some(), "the same press can still pan");
        app.mouse_up();
        assert_eq!(app.active, 2);
        // One picture on screen: a press on the canvas changes nothing.
        app.mode = Mode::Overlay;
        let r = app.content_rect(2);
        app.mouse_down(r.x + 4., r.y + 4.);
        app.mouse_up();
        assert_eq!(app.active, 2);
        assert!(rings(&mut app).is_empty(), "one picture needs no ring");
    }

    #[test]
    fn side_by_side_zoom_anchors_inside_the_correct_workspace_cell() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.mode = Mode::SideBySide;
        let r = app.content_rect(1);
        let pointer = (r.x + r.w * 0.6, r.y + r.h * 0.4);
        app.cursor_moved(pointer.0, pointer.1);
        app.pinch(0.5);
        let zoomed = app.content_rect(1);
        assert!(((pointer.0 - zoomed.x) / zoomed.w - 0.6).abs() < 0.001);
        assert!(((pointer.1 - zoomed.y) / zoomed.h - 0.4).abs() < 0.001);
        let old = app.zoom;
        app.cursor_moved(80.0, HEADER_H + 80.0);
        app.pinch(0.5);
        assert_eq!(app.zoom, old, "pinching the source list must not zoom the image");
    }

    #[test]
    fn canvas_bar_metrics_match_across_all_pages() {
        for vp in [(720.,480.),(1280.,800.),(1920.,1080.)] {
        let viewport = PageViewport::new(vp, true);
            let sources = Workspace::new(vp, true, false, true, 0., 1., 1., 1., None);
            let timeline = Workspace::new(vp, true, true, false, 0., 1., 1., 1., None);
            let export = crate::export_page::Layout::new(viewport);
            let process = crate::processor_gui::Panel::default();
            for (picture, bar) in [
                (sources.canvas, sources.surface.button_bar.unwrap()),
                (timeline.canvas, timeline.surface.button_bar.unwrap()),
                (export.video, export.canvas.button_bar.unwrap()),
            ] {
                assert_eq!(picture.y, HEADER_H);
                assert_eq!((bar.r.x, bar.r.y, bar.r.w, bar.r.h),
                    (picture.x, picture.y + picture.h, picture.w, 40.));
                let button = bar.trailing(60.);
                assert_eq!((button.y, button.h), (bar.r.y + 8., 24.));
            }
            let picture = process.viewer(viewport);
            let bar = process.tool_bar(viewport);
            assert_eq!(bar.r.y, picture.y + picture.h);
            assert_eq!(bar.r.h, if picture.w < 440. { 70. } else { 40. });
        }
    }

    #[test]
    fn export_canvas_shares_zoom_and_excludes_attached_controls() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.select_workspace_mode(WorkspacePage::Export);
        app.vp=(1280.,800.);
        app.playing=false;
        let base=app.base_rect(app.active);
        let pointer=(base.x+base.w*0.6,base.y+base.h*0.4);
        app.cursor_moved(pointer.0,pointer.1);
        app.pinch(0.5);
        let picture=app.content_rect(app.active);
        assert!(((pointer.0-picture.x)/picture.w-0.6).abs()<0.001);
        assert!(((pointer.1-picture.y)/picture.h-0.4).abs()<0.001);
        let zoom=app.zoom;
        let layout=crate::export_page::Layout::new(PageViewport::new(app.vp, true));
        for r in [layout.transport,layout.sidebar] {
            app.cursor_moved(r.x+10.,r.y+10.);
            app.pinch(0.5);
            assert_eq!(app.zoom,zoom);
        }
        app.cursor_moved(pointer.0,pointer.1);
        let before=app.center;
        app.scroll(10.,10.);
        assert_ne!(app.center,before);
        let mut items=Vec::new();
        app.export_page.draw(&mut items,app.page_viewport(),app.active,3,&app.videos[app.active].info,app.cursor,0.,true,app.view());
        let shown=items.iter().find_map(|i|if let Item::Video{r,..}=i{Some(*r)}else{None}).unwrap();
        let expected=app.content_rect(app.active);
        assert_eq!((shown.x,shown.y,shown.w,shown.h),(expected.x,expected.y,expected.w,expected.h));
        app.actual_size();
        assert!((app.content_rect(app.active).w*app.scale-app.videos[app.active].info.width as f32).abs()<0.01);
    }

    #[test]
    fn number_keys_pick_clips_and_v_cycles_views() {
        let Some(clip) = test_clip() else { return; };
        let mut app = mk_app(&clip, 2);
        app.key(Key::Char('2'));
        assert_eq!(app.active, 1);
        app.key(Key::Char('3')); // no third clip: ignored
        assert_eq!(app.active, 1);
        app.key(Key::Char('1'));
        assert_eq!(app.active, 0);
        assert_eq!(app.mode, Mode::Overlay, "number keys no longer pick views");
        app.key(Key::Char('v'));
        assert_eq!(app.mode, Mode::SideBySide);
        app.key(Key::Char('V'));
        app.key(Key::Char('V'));
        assert_eq!(app.mode, Mode::Blend, "Shift-V wraps backwards");
    }

    #[test]
    fn mask_menu_imports_exports_clears_and_toggles_autodetect() {
        use crate::open::MenuAction as M;
        let Some(clip) = test_clip() else { return; };
        let mut app = mk_app(&clip, 1);
        assert!(app.mask_menu().is_none(), "no Mask menu outside mask mode");
        app.menu(M::MaskClear);
        app.menu(M::MaskImport);
        assert!(app.take_cmds().is_empty() && !app.mask_mode);
        app.key(Key::Char('m'));
        assert_eq!(app.mask_menu(), Some(crate::open::MaskMenu { autodetect: false, enabled: true }));
        app.brush_diameter = 8.0;
        pointer_down(&mut app, 160.0, 90.0);
        app.mouse_up();
        let painted = app.masks[0].as_ref().unwrap().pixels.clone();
        assert!(painted.contains(&255));
        // Export asks the runner for a destination, then writes there.
        app.menu(M::MaskExport);
        assert!(matches!(app.take_cmds().as_slice(), [Cmd::ExportMask(p)] if p.extension().is_some_and(|e| e == "png")));
        let out = std::env::temp_dir().join(format!("abner-menu-mask-{}", std::process::id()));
        app.export_mask_to(out.clone());
        assert!(tick_until(&mut app, Duration::from_secs(2), |a| a.mask_save.is_none()));
        let out = out.with_extension("png");
        assert!(out.exists(), "{}", app.mask_status);
        // Clear empties the mask as one undo step.
        app.menu(M::MaskClear);
        assert!(app.masks[0].as_ref().unwrap().pixels.iter().all(|p| *p == 0));
        // Import brings the exported pixels back; undo returns to clear.
        app.menu(M::MaskImport);
        assert!(matches!(app.take_cmds().as_slice(), [Cmd::ImportMask(_)]));
        app.import_mask(&out);
        assert!(app.mask_status.starts_with("Imported"), "{}", app.mask_status);
        assert_eq!(app.masks[0].as_ref().unwrap().pixels, painted);
        app.activate(Action::UndoMask);
        assert!(app.masks[0].as_ref().unwrap().pixels.iter().all(|p| *p == 0));
        app.activate(Action::UndoMask);
        assert_eq!(app.masks[0].as_ref().unwrap().pixels, painted);
        std::fs::remove_file(&out).unwrap();
        // A file that is not a mask for this picture changes nothing.
        app.import_mask(std::path::Path::new("/nonexistent/mask.png"));
        assert!(app.mask_status.starts_with("Import failed"), "{}", app.mask_status);
        assert_eq!(app.masks[0].as_ref().unwrap().pixels, painted);
        // Autodetect is a tick that follows the panel, whoever toggled it.
        app.menu(M::MaskAutodetect);
        assert!(app.mask_menu().unwrap().autodetect);
        app.key(Key::Char('d'));
        assert!(!app.mask_menu().unwrap().autodetect);
        // The crop marquee is not mask painting.
        app.key(Key::Char('c'));
        assert!(app.mask_menu().is_none());
    }

    #[test]
    fn mask_painting_tracks_zoom_focus_and_export() {
        let Some(clip) = test_clip() else { return; };
        let mut app = mk_app(&clip, 2);
        app.mode = Mode::SideBySide;
        app.key(Key::Char('m'));
        assert!(!app.playing);
        assert!(app.mask_mode);
        app.brush_diameter = 8.0;
        app.mouse_down(640.0, 790.0); // bottom letterbox
        app.mouse_up();
        assert_eq!(app.masks[0].as_ref().unwrap().revision, 0);
        // Map image pixels through the workspace canvas.
        pointer_down(&mut app, 160.0, 90.0);
        pointer_move(&mut app, 200.0, 90.0);
        app.mouse_up();
        let mask = app.masks[0].as_ref().unwrap();
        assert_eq!(mask.pixels[90 * 320 + 160], 255);
        assert_eq!(mask.pixels[90 * 320 + 180], 255);
        assert_eq!(mask.pixels[90 * 320 + 200], 255);
        assert_eq!(mask.pixels[70 * 320 + 180], 0);
        // Pinch in mask mode must use the full-window fit, not the SBS cell.
        pointer_move(&mut app, 160.0, 90.0);
        app.pinch(1.0);
        assert_eq!(app.center, (0.5, 0.5));
        pointer_down(&mut app, 160.0, 110.0);
        app.mouse_up();
        assert_eq!(app.masks[0].as_ref().unwrap().pixels[110 * 320 + 160], 255);
        // The status line is not a paint target (zoomed, video covers it).
        let revision = app.masks[0].as_ref().unwrap().revision;
        app.mouse_down(300.0, 790.0);
        app.mouse_up();
        assert_eq!(app.masks[0].as_ref().unwrap().revision, revision);
        app.key(Key::Char('+'));
        assert!(app.brush_diameter > 8.0);
        app.key(Key::Char('-'));
        assert!((app.brush_diameter - 8.0).abs() < 0.01);
        app.key(Key::Enter);
        app.select(1);
        app.key(Key::Char('m'));
        assert!(app.masks[1].as_ref().unwrap().pixels.iter().all(|p| *p == 0));
        pointer_down(&mut app, 160.0, 90.0);
        app.cursor_left();
        assert!(!app.painting);
        assert!(!app.brush_cursor_visible());
        let output_video = std::env::temp_dir().join(format!("abner-focused-{}.mp4", std::process::id()));
        app.videos[1].info.path = output_video.clone();
        app.key(Key::Char('s'));
        assert!(tick_until(&mut app, Duration::from_secs(2), |a| a.mask_save.is_none()));
        assert!(app.mask_status.starts_with("Saved"), "{}", app.mask_status);
        let output = mask::output_path(&output_video);
        assert!(output.exists());
        std::fs::remove_file(output).unwrap();
        app.key(Key::Enter);
        assert_eq!(app.mode, Mode::SideBySide);
        app.select(0);
        app.key(Key::Char('m'));
        assert_eq!(app.masks[0].as_ref().unwrap().revision, revision);
        app.add_videos(vec![mk_video(&clip)], false);
        assert!(app.masks[0].is_some());
        assert!(!app.mask_mode);
        app.add_videos(vec![mk_video(&clip), mk_video(&clip)], true);
        assert!(app.masks[0].is_some(), "opening a new file preserves existing masks");
        assert!(app.masks[app.active..].iter().all(Option::is_none));
    }

    #[test]
    fn fullscreen_process_rail_overlays_the_picture_and_preserves_the_workspace_preference() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280., 800.);
        app.select_workspace_mode(WorkspacePage::Process);
        app.set_sources_visible(false);
        app.tick(0., vp, 1.);
        app.key(Key::Enter);
        let picture = app.gesture_base(640., 400.);
        app.cursor_moved(10., 400.);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert!(!app.page_viewport().panel_visible());
        app.cursor_moved(1., 400.);
        app.tick(RAIL_SLIDE_S / 2., vp, 1.);
        let moving = app.page_viewport();
        assert!(moving.sidebar_width > 0. && moving.sidebar_width < moving.panel_width);
        app.cursor_moved(moving.panel_width + 16., 400.);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert_eq!(app.page_viewport().panel_x, 0.);
        let open_picture = app.gesture_base(640., 400.);
        assert_eq!((picture.x, picture.y, picture.w, picture.h),
            (open_picture.x, open_picture.y, open_picture.w, open_picture.h));
        let edit = app.processors.pipeline_button(app.page_viewport());
        app.mouse_down(edit.x + 2., edit.y + 2.);
        assert!(app.processors.modal_open());
        app.cursor_moved(800., 400.);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert_eq!(app.page_viewport().panel_x, 0.);
        app.key(Key::Escape);
        assert!(!app.processors.modal_open());
        for _ in 0..2 { app.mouse_down(20., 1.); app.mouse_released(); }
        assert!(app.fullscreen);
        app.cursor_moved(moving.panel_width + 40., 400.);
        app.tick(RAIL_SLIDE_S / 2., vp, 1.);
        assert!(app.page_viewport().panel_x < 0.);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert!(!app.page_viewport().panel_visible());
        app.key(Key::Enter);
        assert!(!app.sidebar_visible && !app.page_viewport().panel_visible());
    }

    #[test]
    fn fullscreen_process_inspector_slides_over_the_picture_and_accepts_input() {
        let clip = test_clip().unwrap();
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.processors.start("test.processor", serde_json::json!({})).unwrap();
        let vp = (1280., 800.);
        app.set_inspector_visible(false);
        app.tick(0., vp, 1.);
        app.key(Key::Enter);
        app.cursor_moved(vp.0 - 10., 400.);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert_eq!(app.processors.side_rect(vp).x, vp.0);
        let picture = app.gesture_base(640., 400.);
        app.cursor_moved(vp.0 - 1., 400.);
        app.tick(RAIL_SLIDE_S / 2., vp, 1.);
        let pane = app.processors.side_rect(vp);
        assert!(pane.x < vp.0 && pane.x > vp.0 - pane.w);
        assert!(!app.page_viewport().panel_visible());
        app.cursor_moved(vp.0 - pane.w - 16., 400.);
        let frame = app.tick(RAIL_SLIDE_S, vp, 1.);
        assert_eq!(app.processors.side_rect(vp).x, vp.0 - pane.w);
        assert!(frame.items.iter().any(|i| matches!(i, Item::Text(t) if t.text == "PROCESSOR SETTINGS")));
        let after = app.gesture_base(640., 400.);
        assert_eq!((picture.x, picture.y, picture.w, picture.h), (after.x, after.y, after.w, after.h));
        // Use the inspector's on/off switch while the video stays fullscreen.
        app.mouse_down(vp.0 - 50., HEADER_H + 15.);
        assert!(app.processors.export_setup().1.is_empty());
        assert!(app.fullscreen);
        app.cursor_moved(vp.0 - pane.w - 40., 400.);
        app.tick(RAIL_SLIDE_S / 2., vp, 1.);
        assert_eq!(app.processors.side_rect(vp).x, pane.x);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert_eq!(app.processors.side_rect(vp).x, vp.0);
        app.key(Key::Enter);
        app.tick(0., vp, 1.);
        assert!(!app.show_inspector && app.processors.side_rect(vp).w == 0.);
    }

    #[test]
    fn footer_fullscreen_and_enter_share_the_video_view_across_pages() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        for page in [WorkspacePage::Sources, WorkspacePage::Timeline, WorkspacePage::Process, WorkspacePage::Export] {
            app.select_workspace_mode(page);
            app.tick(0., (720., 480.), 1.);
            let button = app.footer_fullscreen();
            assert!(button.x >= 0. && button.x + button.w <= app.vp.0, "{page:?}");
            app.mouse_down(button.x + button.w / 2., button.y + button.h / 2.);
            assert!(app.fullscreen && !app.show_ui, "{page:?}");
            app.key(Key::Enter);
            assert!(!app.fullscreen && app.show_ui, "{page:?}");
            assert_eq!(app.workspace_mode(), page);
            // A double-click on the player does the same, and undoes it.
            let c = app.canvas();
            let (x, y) = (c.x + c.w / 2., c.y + c.h / 2.);
            app.mouse_down(x, y);
            app.mouse_up();
            assert!(!app.fullscreen && app.show_ui, "one click is not fullscreen ({page:?})");
            app.mouse_down(x + 40., y);
            app.mouse_up();
            assert!(!app.fullscreen, "a second click elsewhere is not a double-click ({page:?})");
            app.mouse_down(x + 40., y);
            assert!(app.fullscreen && !app.show_ui, "{page:?}");
            app.mouse_up();
            app.mouse_down(x, y);
            app.mouse_up();
            assert!(app.fullscreen, "{page:?}");
            app.mouse_down(x, y);
            assert!(!app.fullscreen && app.show_ui, "{page:?}");
            app.mouse_up();
            assert_eq!(app.workspace_mode(), page);
        }
    }

    #[test]
    fn source_copy_is_in_the_canvas_toolbar() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        for cut_mode in [false, true] {
            app.set_cut_mode(cut_mode);
            for (vp, rail_slide) in [((720., 480.), 1.), ((1280., 800.), 1.), ((1280., 800.), 0.)] {
                app.vp = vp;
                app.rail_slide = rail_slide;
                let controls = app.controls();
                let copy = controls.iter().find(|c| matches!(c.action, Action::CopySource)).unwrap();
                let bar = app.workspace().surface.button_bar.unwrap();
                let content = bar.content();
                assert_eq!(copy.label, if cut_mode { "Save Cut" } else { "Save Copy" });
                assert!(copy.r.x >= content.x && copy.r.x + copy.r.w <= content.x + content.w);
                let export = controls.iter().find(|c| matches!(c.action, Action::Export)).unwrap();
                assert_eq!(copy.r.x + copy.r.w + ButtonBar::GAP, export.r.x);
                assert_eq!(export.r.x + export.r.w, content.x + content.w);
                assert!(controls.iter().filter(|c| c.r.y >= bar.r.y && c.r.y < bar.r.y + bar.r.h).all(|c|
                    matches!(c.action, Action::CopySource | Action::Export) || c.r.x + c.r.w <= copy.r.x));
                let mut items = Vec::new();
                if cut_mode { app.build_cut_hud(&mut items, vp); }
                else { app.build_hud(&mut items, vp); }
                assert!(items.iter().any(|i| matches!(i, Item::Label(t) if t.string == copy.label)));
                if !cut_mode {
                    for label in ["Mask", "M", "Crop", "C", "Pipeline", "⌘P"] {
                        if !["M", "C", "⌘P"].contains(&label) || bar.content().w >= 528. {
                            assert!(items.iter().any(|i| matches!(i, Item::Label(t) if t.string == label)));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn canvas_selector_hits_each_visible_segment_at_wide_and_narrow_sizes() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        for width in [1280., 720.] {
            app.vp = (width, 800.);
            app.set_sources_width(324.);
            let canvas = app.workspace().surface;
            let buttons: Vec<_> = app.view_buttons(canvas).collect();
            assert_eq!(buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(),
                ["Single", "Wipe", "Blend", "Checker", "Difference", "Side by side"]);
            for b in buttons {
                assert!(b.r.x >= canvas.r.x && b.r.x + b.r.w <= canvas.r.x + canvas.r.w);
                app.mouse_down(b.r.x + b.r.w / 2., b.r.y + b.r.h / 2.);
                app.mouse_up();
                match b.action {
                    Action::LaunchEditor(crop) => {
                        assert!(app.editor.is_some());
                        assert_eq!(app.crop.is_some(), crop);
                        app.finish_editor(false);
                    }
                    Action::View(mode) => assert_eq!(app.mode, mode),
                    _ => unreachable!(),
                }
            }
        }
    }

    #[test]
    fn compact_source_bar_keeps_all_actions_reachable() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (720., 480.);
        app.set_sources_width(324.);
        app.mode = Mode::Blend;
        let bar = app.workspace().surface.button_bar.unwrap();
        let controls = app.controls();
        let mut buttons: Vec<_> = controls.iter().filter(|c| c.r.y >= bar.r.y && c.r.y < bar.r.y + bar.r.h).collect();
        buttons.sort_by(|a, b| a.r.x.total_cmp(&b.r.x));
        assert_eq!(buttons.len(), 7);
        assert!(buttons.windows(2).all(|pair| pair[0].r.x + pair[0].r.w <= pair[1].r.x));
        app.key(Key::OpenPipeline);
        assert_eq!(app.workspace_mode(), WorkspacePage::Process);
    }

    #[test]
    fn source_copy_uses_the_focused_file_and_retains_both_sources() {
        let Some(clip) = test_clip() else { return };
        let first = crate::media_io::copy_source_file(&clip).unwrap();
        let mut app = mk_app(&clip, 1);
        app.add_videos(vec![mk_video(&first)], false);
        app.set_cut_mode(true);
        let cut = app.cut.as_mut().unwrap();
        cut.snap = Snap::Frame;
        cut.set_in(0.);
        cut.set_out(1.);
        assert!(cut.cut_selection());
        let button = app.controls().into_iter().find(|c| matches!(c.action, Action::CopySource)).unwrap();
        app.key(Key::Render);
        assert!(app.control_dead(&Action::CopySource));
        app.mouse_down(button.r.x + button.r.w / 2., button.r.y + button.r.h / 2.);
        assert!(tick_until(&mut app, Duration::from_secs(15), |a| a.source_copy.is_none()));
        let cmds = app.take_cmds();
        let [Cmd::OpenExportAsSource(dest)] = cmds.as_slice() else { panic!("expected one copy"); };
        assert_eq!(dest.parent(), first.parent());
        assert!(dest.file_stem().unwrap().to_string_lossy().starts_with(&format!("{}.render", first.file_stem().unwrap().to_string_lossy())));
        let rendered = probe::probe(dest).unwrap();
        assert!((rendered.duration - 3.).abs() < 0.05);
        let second = crate::media_io::copy_source_file(&first).unwrap();
        assert_eq!(std::fs::read(&second).unwrap(), std::fs::read(&first).unwrap());
        // Use the runner's loader and additive source path.
        app.add_videos(vec![crate::load_video(dest, app.cache_bytes()).unwrap()], false);
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.videos[0].info.path, clip);
        assert_eq!(app.videos[1].info.path, first);
        assert_eq!(app.videos[app.active].info.path, *dest);
        drop(app);
        for path in [&first, dest, &second] {
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn source_copy_failure_does_not_add_a_source() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let (tx, rx) = std::sync::mpsc::channel();
        app.source_copy = Some(rx);
        tx.send(Err("disk full".into())).unwrap();
        app.poll_source_copy();
        assert!(app.source_copy.is_none());
        assert!(app.fresh_notice().unwrap().contains("disk full"));
        assert!(!app.take_cmds().iter().any(|c| matches!(c, Cmd::OpenCopiedSource(_))));
        assert_eq!(app.videos.len(), 1);
    }

    #[test]
    fn lossless_export_is_disabled_for_applied_crops() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.update_export_copy_availability();
        assert!(app.export_page.source_status.reason().is_none());
        app.export_page.apply(crate::export_page::Action::Lossless);
        assert!(app.export_page.lossless);
        // An upright MP4's crop is written as container metadata, so the
        // copy stays; a crop the container cannot carry needs rendering.
        app.videos[0].input_crop = Some(Crop { x: 0., y: 0., w: 64., h: 64. });
        app.update_export_copy_availability();
        assert!(app.export_page.source_status.reason().is_none());
        assert!(app.export_page.lossless);
        app.videos[0].info.rotation = Some(90.);
        app.update_export_copy_availability();
        assert_eq!(app.export_page.source_status.reason(), Some("Crop edits require rendering"));
        assert!(!app.export_page.lossless);
        app.videos[0].info.rotation = None;
        app.videos[0].input_crop = None;
        app.update_export_copy_availability();
        assert!(app.export_page.source_status.reason().is_none());
    }

    #[test]
    fn edit_copy_commands_target_the_focused_source() {
        use crate::open::MenuAction;

        let mut empty = App::new(Vec::new(), &crate::config::Config::default());
        empty.menu(MenuAction::CopyFile);
        empty.menu(MenuAction::CopyPathname);
        assert!(empty.take_cmds().is_empty());

        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let focused = clip.with_file_name("second clip.mp4");
        app.videos[1].info.path = focused.clone();
        app.select(1);
        app.take_cmds();
        app.menu(MenuAction::CopyFile);
        assert!(matches!(app.take_cmds().as_slice(), [Cmd::CopyFile(path)] if path == &focused));
        app.menu(MenuAction::CopyPathname);
        assert!(matches!(
            app.take_cmds().as_slice(),
            [Cmd::CopyPathname(path)] if path == &focused
        ));
    }

    #[test]
    fn copy_frame_encodes_the_shown_frame_as_rgb_png() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.videos[0].delivered), "no frame delivered");
        assert!(app.videos[0].last_frame.is_none(), "plain playback keeps no app-side copy");
        app.menu(crate::open::MenuAction::CopyFrame);
        assert!(app.frame_copy.is_some(), "the shown frame was not in the cache");
        let deadline = Instant::now() + Duration::from_secs(5);
        let got = loop {
            if let Some(got) = app.take_frame_png() { break got; }
            assert!(Instant::now() < deadline, "encode never finished");
            std::thread::sleep(Duration::from_millis(10));
        };
        let (png, w, h) = got.expect("encode failed");
        assert_eq!((w, h), (320, 180));
        let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height, info.color_type), (320, 180, png::ColorType::Rgb));
        assert!(buf.iter().any(|&b| b != 0), "a black frame: the pixels did not come through");

        let mut empty = App::new(Vec::new(), &crate::config::Config::default());
        assert!(!empty.can_export());
        empty.menu(crate::open::MenuAction::CopyFrame);
        assert!(empty.frame_copy.is_none());
        empty.menu(crate::open::MenuAction::Reveal);
        assert!(empty.take_cmds().is_empty());
    }

    /// The crop marquee: it starts on the whole frame, the corners resize
    /// and the body moves (both staying inside the image), it takes the
    /// pointer away from the brush while it is up, and S writes the mask
    /// and the video pixels cut to the SAME rectangle — that pairing is
    /// the whole point of the feature.
    #[test]
    fn crop_marquee_drags_and_exports_mask_and_video_at_one_size() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.set_sources_width(280.0);
        app.key(Key::Char('m'));
        // The export needs real pixels, so wait for a decoded frame.
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.videos[0].last_frame.is_some()),
            "mask mode never captured a frame to crop"
        );
        // The crop and video share the workspace image transform.
        app.key(Key::Char('c'));
        assert_eq!(app.crop, Some(Crop { x: 0.0, y: 0.0, w: 320.0, h: 180.0 }));
        assert!(!app.brush_cursor_visible(), "the marquee owns the pointer");

        // Drag the SE handle in to a quarter frame.
        pointer_down(&mut app, 320.0, 180.0);
        pointer_move(&mut app, 160.0, 90.0);
        app.mouse_up();
        assert_eq!(app.crop, Some(Crop { x: 0.0, y: 0.0, w: 160.0, h: 90.0 }));

        // Drag the body far past the corner: it keeps its size and stops
        // at the edge rather than leaving the image.
        pointer_down(&mut app, 80.0, 45.0);
        app.cursor_moved(4000.0, 4000.0);
        app.mouse_up();
        assert_eq!(app.crop, Some(Crop { x: 160.0, y: 90.0, w: 160.0, h: 90.0 }));

        // A press inside paints nothing while the marquee is up.
        pointer_down(&mut app, 250.0, 140.0);
        pointer_move(&mut app, 275.0, 145.0);
        app.mouse_up();
        assert_eq!(app.masks[0].as_ref().unwrap().revision, 0);

        let video = std::env::temp_dir().join(format!("abner-crop-{}.mp4", std::process::id()));
        app.videos[0].info.path = video.clone();
        app.key(Key::Char('s'));
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.mask_save.is_none()));
        assert!(app.mask_status.starts_with("Saved"), "{}", app.mask_status);
        let (mask_png, crop_png) = (mask::output_path(&video), mask::crop_output_path(&video));
        let read = |path: &PathBuf| {
            let mut reader = png::Decoder::new(std::io::BufReader::new(
                std::fs::File::open(path).unwrap(),
            ))
            .read_info()
            .unwrap();
            let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut pixels).unwrap();
            (info.width, info.height, info.color_type)
        };
        let cut = read(&mask_png);
        assert_eq!(cut, (160, 90, png::ColorType::Grayscale));
        assert_eq!(read(&crop_png), (160, 90, png::ColorType::Rgba));
        std::fs::remove_file(mask_png).unwrap();
        std::fs::remove_file(crop_png).unwrap();

        // Hiding the marquee gives the brush back — and the mask its
        // full size, since the crop is gone with it.
        app.key(Key::Char('c'));
        assert_eq!(app.crop, None);
        pointer_down(&mut app, 160.0, 90.0);
        app.mouse_up();
        assert!(app.masks[0].as_ref().unwrap().revision > 0);
        // + and - size the brush; [ and ] stay playback speed.
        let brush = app.brush_diameter;
        app.key(Key::Char('+'));
        assert!(app.brush_diameter > brush);
        app.key(Key::Char('-'));
        assert!((app.brush_diameter - brush).abs() < 0.01);
        app.key(Key::Char(']'));
        assert!((app.brush_diameter - brush).abs() < 0.01);
        assert!(app.speed > 1.0);
        app.key(Key::Char('\\'));
        // Leaving mask mode lets the retained frames go.
        app.key(Key::Char('m'));
        assert!(app.videos.iter().all(|v| v.last_frame.is_none()));
    }

    /// The marquee's middle label: a locked preset by name, a free rect by
    /// its reduced ratio while readable, else as n.nn:1.
    #[test]
    fn crop_ratio_label_names_presets_and_reduces_free_rects() {
        assert_eq!(ratio_label(640, 360, None), "16:9");
        assert_eq!(ratio_label(1080, 1080, None), "1:1");
        assert_eq!(ratio_label(3148, 2160, None), "1.46:1");
        assert_eq!(ratio_label(1918, 1080, Some("ratio 16:9")), "16:9");
    }

    /// `A` steps the ratio presets: the marquee reshapes about its centre,
    /// a corner drag keeps the ratio, and Shift-A walks back to free.
    #[test]
    fn crop_aspect_presets_reshape_and_lock_the_marquee() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.start_crop(None);
        // 320x180 → 1:1 lands on the largest centred square.
        for _ in 0..4 { app.key(Key::Char('a')); }
        assert_eq!(ASPECTS[app.aspect].0, "ratio 1:1");
        assert_eq!(app.crop, Some(Crop { x: 70.0, y: 0.0, w: 180.0, h: 180.0 }));
        // Drag the SE handle (screen 4·250, 40 + 4·180) in: stays square.
        pointer_down(&mut app, 250.0, 180.0);
        pointer_move(&mut app, 175.0, 115.0);
        app.mouse_up();
        let c = app.crop.unwrap();
        assert!((c.w - c.h).abs() < 1e-3 && c.w < 180.0, "{c:?}");
        // Every preset snaps to its largest fit — no ratchet from the drag.
        for _ in 0..4 { app.key(Key::Char('a')); }
        assert_eq!(ASPECTS[app.aspect].0, "ratio 2.39:1");
        let wide = app.crop.unwrap();
        assert!((wide.w - 320.0).abs() < 1e-3 && (wide.w / wide.h - 2.39).abs() < 1e-3, "{wide:?}");
        // On to free: the rect stays, the lock goes; Shift-A walks back.
        app.key(Key::Char('a'));
        assert_eq!(app.aspect, 0);
        assert_eq!(app.crop, Some(wide));
        app.key(Key::Char('A'));
        assert_eq!(ASPECTS[app.aspect].0, "ratio 2.39:1");
    }

    /// The canvas's ratio buttons: one per preset on the canvas's bottom
    /// edge, a click snaps the marquee and locks it, Custom unlocks.
    #[test]
    fn crop_ratio_buttons_snap_and_lock_the_marquee() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(app.aspect_buttons().is_empty(), "no marquee, no buttons");
        app.start_crop(None);
        let buttons = app.aspect_buttons();
        let labels: Vec<_> = buttons.iter().map(|b| b.label.clone()).collect();
        assert_eq!(labels, ["Custom", "16:9", "3:2", "4:3", "1:1", "3:4", "2:3", "9:16", "2.39:1"]);
        let cv = app.canvas();
        assert!(buttons.iter().all(|b| b.r.x >= cv.x && b.r.x + b.r.w <= cv.x + cv.w
            && b.r.y + b.r.h <= cv.y + cv.h), "inside the canvas");
        assert!(buttons[0].selected);
        let press = |app: &mut App, label: &str| {
            let b = app.aspect_buttons().into_iter().find(|b| b.label == label).unwrap();
            app.mouse_down(b.r.x + b.r.w / 2.0, b.r.y + b.r.h / 2.0);
            app.mouse_up();
        };
        press(&mut app, "2:3");
        assert_eq!(app.crop, Some(Crop { x: 100.0, y: 0.0, w: 120.0, h: 180.0 }));
        assert!(app.crop_drag.is_none(), "a button press never grabs the marquee");
        assert!(app.aspect_buttons().iter().any(|b| b.label == "2:3" && b.selected));
        press(&mut app, "Custom");
        assert_eq!(app.aspect, 0);
        assert_eq!(app.crop, Some(Crop { x: 100.0, y: 0.0, w: 120.0, h: 180.0 }));
        app.key(Key::Char('c'));
        assert!(app.aspect_buttons().is_empty());
    }

    /// `E` with the marquee up re-encodes the whole clip, cut to it, as
    /// ProRes 422 Proxy beside the source — odd sides floored to even.
    #[test]
    fn crop_export_writes_a_prores_proxy_at_the_marquee_size() {
        let Some(clip) = test_clip() else { return };
        let dir = std::env::temp_dir().join(format!("abner-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("clip.mp4");
        std::fs::copy(&clip, &source).unwrap();
        let mut app = mk_app(&source, 1);
        app.start_crop(Some([10.0, 20.0, 101.0, 61.0]));
        assert!(app.crop.is_some());
        app.key(Key::Char('e'));
        assert!(app.crop_export.is_some());
        assert!(tick_until(&mut app, Duration::from_secs(30), |a| a.crop_export.is_none()));
        assert!(app.mask_status.starts_with("Exported"), "{}", app.mask_status);
        let out = mask::crop_video_path(&source);
        assert_eq!(out, dir.join("clip.crop.mov"));
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries",
                   "stream=codec_name,profile,width,height", "-of", "csv=p=0"])
            .arg(&out)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "prores,Proxy,100,60");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn test_clip() -> Option<PathBuf> {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("skipping: ffmpeg not on PATH");
            return None;
        }
        let dir = std::env::temp_dir().join("abner_app_test");
        let _ = std::fs::create_dir_all(&dir);
        let clip = dir.join("step.mp4");
        if !clip.exists() {
            let ok = Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
                .arg("testsrc2=duration=4:size=320x180:rate=30")
                .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "30"])
                .arg(&clip)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(ok, "failed to generate test clip");
        }
        Some(clip)
    }

    fn mk_video(clip: &std::path::Path) -> Video {
        let info = probe::probe(clip).expect("probe");
        let player = crate::player::Player::spawn(
            clip,
            info.width,
            info.height,
            probe::vt_accel(&info.codec),
            info.rotation,
            crate::config::Config::default().frame_cache_bytes(),
        )
        .expect("spawn");
        Video { spatial_id: crate::spatial::next_source_id(), input_crop: None, linked_copy: false, info, player, shown_pts: 0.0, delivered: false, pending: false, seeking: false, stale: false, seek_sent: std::time::Instant::now(), last_frame: None }
    }

    /// A playing app: most tests drive the clock, so they opt out of the
    /// paused-on-open default (`opened_clips_sit_paused_on_their_first_frame`
    /// covers that).
    fn mk_app(clip: &std::path::Path, n: usize) -> App {
        let mut cfg = crate::config::Config::default();
        cfg.playback.start_paused = false;
        App::new((0..n).map(|_| mk_video(clip)).collect(), &cfg)
    }

    #[test]
    fn recent_resume_restores_the_displayed_frame_source_and_page() {
        let Some(clip) = test_clip() else { return };
        let mut first = mk_app(&clip, 2);
        // Distinguish the two source slots while using the same synthetic media.
        first.videos[0].info.path = clip.with_file_name("other.mp4");
        first.select(1);
        first.select_workspace_mode(WorkspacePage::Timeline);
        first.playing = false;
        first.seek_all(46. / 30., true);
        assert!(tick_until(&mut first, Duration::from_secs(5), |a| a.videos[1].delivered));
        let shown = first.videos[1].shown_pts;
        assert!((shown - 46. / 30.).abs() < 1e-6);
        first.t += 0.012;
        first.close_active();
        let state = first.take_cmds().into_iter().find_map(|cmd| match cmd {
            Cmd::SaveResume(_, state) => Some(state),
            _ => None,
        }).unwrap();
        assert_eq!(state.position, shown);
        assert_eq!(state.page, WorkspacePage::Timeline);

        for page in WorkspacePage::ORDER {
            let mut reopened = mk_app(&clip, 2);
            reopened.videos[0].info.path = first.videos[0].info.path.clone();
            reopened.restore_resume(recent::Resume { page, ..state.clone() });
            assert_eq!(reopened.active, 1);
            assert_eq!(reopened.workspace_mode(), page);
            assert!(!reopened.playing);
            assert!(tick_until(&mut reopened, Duration::from_secs(5), |a| a.videos[1].shown_pts == shown),
                "failed to land on the saved frame on {page:?}");
        }
    }

    /// Opening files never starts playback: the clip shows its first frame
    /// and the clock holds at 0 until Space — at startup and on a drop.
    #[test]
    fn opened_clips_sit_paused_on_their_first_frame() {
        let Some(clip) = test_clip() else { return };
        let cfg = crate::config::Config::default();
        let mut app = App::new(vec![mk_video(&clip)], &cfg);
        assert!(!app.playing, "startup clips must open paused");
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.videos[0].delivered));
        for _ in 0..30 {
            app.tick(0.016, (1280.0, 800.0), 2.0);
        }
        assert_eq!(app.t, 0.0, "the clock advanced while paused");

        app.playing = true;
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t > 0.1));
        app.add_videos(vec![mk_video(&clip)], false);
        assert!(!app.playing, "a dropped clip must not resume playback");
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        assert_eq!(app.t, 0.0);
    }

    /// A chapter added BEFORE an existing one (+ at 2.3 s, scrub back to
    /// 1 s, + again) is numbered and titled by position, and both its
    /// inspector row and its timeline flag take the playhead to its start.
    /// Many chapters scroll: the wheel moves the page, a click inside it
    /// does not move it, and playback brings an off-page chapter back.
    #[test]
    fn chapters_added_out_of_order_click_through_and_the_list_scrolls() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t > 2.3));
        app.key(Key::Space);
        app.cut_tab = 0;
        for _ in 0..3 { app.tick(0.0, (1280.0, 800.0), 2.0); }
        let side = app.cut_side();
        let add = |app: &mut App| { app.mouse_down(side.add_btn.x + 4.0, side.add_btn.y + 4.0); app.mouse_up(); };
        let page_of = |rows: &[(RectPx, usize)]| rows.iter().map(|(r, i)| (r.y, *i)).collect::<Vec<_>>();
        let page = |app: &App| page_of(&app.cut_chapter_rows());
        add(&mut app);
        let late = app.cut.as_ref().unwrap().chapters[0].start;
        let grid = late * 30.0;
        assert!((grid - grid.round()).abs() < 1e-3, "a chapter starts on a frame, not between two: {late}");

        // Scrub back before it and add another.
        let lane = app.cut_lanes().video;
        let x = { let c = app.cut.as_ref().unwrap(); lane.x + ((1.0 - c.t0) * c.pps) as f32 };
        app.begin_cut_scrub(); app.cut_drag_to(x); app.mouse_up();
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight()));
        add(&mut app);
        let cut = app.cut.as_ref().unwrap();
        assert_eq!(cut.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Chapter 1", "Chapter 2"]);
        assert_eq!(cut.status, format!("Chapter 1 added at {}", fmt_hms(1.0)));

        // Each row goes to its own chapter and stays lit and in place.
        for _ in 0..2 {
            for want in [0, 1, 0] {
                let rows = app.cut_chapter_rows();
                let (r, idx) = rows.iter().copied().find(|(_, i)| *i == want).unwrap();
                app.mouse_down(r.x + 20.0, r.y + 10.0); app.mouse_up();
                assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight() && a.videos.iter().all(|v| !v.pending)));
                let start = app.cut.as_ref().unwrap().chapters[idx].start;
                assert!((app.t - start).abs() < 1e-3, "row {idx}: t = {} for a chapter at {start}", app.t);
                assert_eq!(app.chapter_current(), Some(idx));
                assert_eq!(page(&app), page_of(&rows), "the list must not move under the pointer");
            }
        }
        // The timeline's flags are click targets too.
        let flags = app.cut_lanes().chapters.expect("a chapter row");
        for idx in [1, 0] {
            let start = app.cut.as_ref().unwrap().chapters[idx].start;
            let fx = { let c = app.cut.as_ref().unwrap(); lane.x + ((start - c.t0) * c.pps) as f32 };
            app.mouse_down(fx + 12.0, flags.y + flags.h / 2.0); app.mouse_up();
            assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight() && a.videos.iter().all(|v| !v.pending)));
            assert!((app.t - start).abs() < 1e-3, "flag {idx}: t = {} for a chapter at {start}", app.t);
        }

        // Thirty chapters: more than a page.
        let cut = app.cut.as_mut().unwrap();
        cut.chapters.clear();
        // Closer than `+` allows, to fit a short clip: set them directly.
        cut.chapters = (0..30).map(|i| crate::cut::Chapter { start: i as f64 * 4.0 / 30.0, title: format!("Chapter {}", i + 1), uid: None }).collect();
        let n = app.cut.as_ref().unwrap().chapters.len();
        assert_eq!(n, 30);
        app.seek_all(0.0, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight()));
        for thumbs in [false, true] {
            app.cut_thumbs = thumbs;
            app.chapter_first = 0;
            let (fit, step) = app.chapter_page();
            assert!(fit > 0 && fit < n, "the test window shows part of the list ({fit} of {n})");
            assert!(app.chapter_scrollbar().is_some());
            let body = app.cut_side().body;
            app.cursor = (body.x + 20.0, body.y + 20.0);
            let scale = app.cut.as_ref().unwrap().pps;
            app.scroll(0.0, -CHAPTER_WHEEL_PX * 2.0);
            assert_eq!(app.cut_chapter_rows()[0].1, 2 * step, "two rows down");
            assert_eq!(app.cut.as_ref().unwrap().pps, scale, "the wheel scrolls the list, not the timeline");
            app.scroll(0.0, -100000.0);
            let rows = app.cut_chapter_rows();
            assert_eq!(rows.last().unwrap().1, n - 1, "scrolled to the end");
            assert!(rows.iter().all(|(r, _)| r.y + r.h <= body.y + body.h + 0.5), "rows stay inside the body");
            app.scroll(0.0, 100000.0);
            assert_eq!(app.cut_chapter_rows()[0].1, 0, "and back to the top");
        }
        app.cut_thumbs = false;
        // Scrolled away, a click on a row keeps the page; playback reaching
        // a chapter off the page brings it back.
        app.scroll(0.0, -100000.0);
        let rows = app.cut_chapter_rows();
        let (r, idx) = rows[1];
        app.mouse_down(r.x + 20.0, r.y + 10.0); app.mouse_up();
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight() && a.videos.iter().all(|v| !v.pending)));
        assert_eq!(app.chapter_current(), Some(idx));
        assert_eq!(page(&app), page_of(&rows));
        app.seek_all(0.0, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight() && a.videos.iter().all(|v| !v.pending)));
        assert!(app.cut_chapter_rows().iter().any(|(_, i)| *i == 0), "the current chapter came back into view");
    }

    /// Tick until a condition holds (real decode runs behind this).
    fn tick_until(app: &mut App, within: Duration, cond: impl Fn(&App) -> bool) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            let _ = app.tick(0.010, (1280.0, 800.0), 2.0);
            if cond(app) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }


    /// Dropped clips fill slots in order: one file lands in A and plays
    /// on its own, a second makes the pair (both back at 0), and a
    /// further drop appends C. Whatever the
    /// route in, every stream must come back to the same instant — a
    /// stream that kept its old position would be silently unsynced.
    #[test]
    fn dropped_clips_fill_slots_in_order_and_stay_synced() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 0);
        assert!(!app.ready(), "no clips is the launch window");

        // The launch window draws with nothing loaded (no uploads).
        assert!(app.tick(0.016, (1280.0, 800.0), 2.0).uploads.is_empty());

        // One clip: slot A holds it and it plays — in any view mode, since
        // a lone clip has nothing to be compared against.
        app.add_videos(vec![mk_video(&clip)], false);
        assert_eq!(app.videos.len(), 1);
        assert!(app.ready(), "one clip is enough to play");
        app.mode = Mode::Delta;
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.3),
            "a lone clip never started playing"
        );
        app.mode = Mode::Overlay;

        // A second clip makes the pair, and the clock rewinds for it.
        app.add_videos(vec![mk_video(&clip)], false);
        assert_eq!(app.videos.len(), 2);
        assert_eq!(app.t, 0.0);
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.3),
            "playback never started after the pair completed"
        );

        // A third dropped onto the running pair appends, and the clock
        // goes back to 0 so the newcomer is locked to the other two.
        app.add_videos(vec![mk_video(&clip)], false);
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.t, 0.0, "an added stream must rewind everyone");
        assert!(!app.started);
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.3),
            "playback never resumed after the append"
        );
        let pts: Vec<f64> = app.videos.iter().map(|v| v.shown_pts).collect();
        let spread = pts.iter().cloned().fold(f64::MIN, f64::max)
            - pts.iter().cloned().fold(f64::MAX, f64::min);
        assert!(spread < 1.5 / app.fps, "streams drifted after an append: {pts:?}");

        // Opening new files retains the existing sources and focuses the arrivals.
        app.add_videos(vec![mk_video(&clip), mk_video(&clip)], true);
        assert_eq!(app.videos.len(), 5, "existing sources remain loaded");
        assert_eq!(app.active, 3);
        assert_eq!(app.t, 0.0);
    }

    /// ⌘W closes the focused clip: survivors keep playing in sync from
    /// the same moment, and closing the last returns to the launch window.
    /// Cut mode end to end on a real clip: T opens the timeline on the
    /// focused clip, I/O snap to the scanned keyframes, X removes the
    /// range, playback jumps over it, ⌘Z restores it, and the shell's
    /// rectangles never overlap the canvas.
    /// The inspector: icon tabs, the list / thumbnail toggle, chapter rows
    /// that seek, and a removed clip that selects itself for X to restore.
    #[test]
    fn keyframe_buttons_are_dead_on_all_intra_clips() {
        // ProRes: every frame is a keyframe, so a keyframe step would be a
        // frame step. The buttons dim, say why, and don't move the playhead.
        let Some(_) = test_clip() else { return };
        let clip = std::env::temp_dir().join("abner_app_test").join("intra.mov");
        if !clip.exists() {
            let ok = Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=duration=2:size=320x180:rate=30"])
                .args(["-c:v", "prores_ks", "-profile:v", "0"]).arg(&clip)
                .status().map(|s| s.success()).unwrap_or(false);
            assert!(ok, "failed to generate the ProRes clip");
        }
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.playing = false;
        assert!(app.cut.as_ref().unwrap().all_intra());
        app.seek_all(1.0, true);
        tick_until(&mut app, Duration::from_secs(3), |a| !a.seek_in_flight() && a.queued_seek.is_none());
        for dir in [1, -1] {
            let c = app.controls().into_iter().find(|c| matches!(c.action, Action::Cut(CutAction::Keyframe(d)) if d == dir)).expect("button");
            assert_eq!(c.label, "Every frame is a keyframe");
            let before = app.t;
            app.mouse_down(c.r.x + c.r.w / 2.0, c.r.y + c.r.h / 2.0);
            app.mouse_up();
            assert_eq!(app.t, before, "a dead keyframe button moved the playhead");
        }
    }

    #[test]
    fn cut_inspector_tabs_toggle_chapters_seek_and_ghosts_select() {
        let Some(base) = test_clip() else { return };
        let dir = std::env::temp_dir().join("abner_app_test");
        let clip = dir.join("chapters.mp4");
        if !clip.exists() {
            let meta = dir.join("chapters.ffmeta");
            std::fs::write(&meta, ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1500\ntitle=One\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=1500\nEND=4000\ntitle=Two\n").unwrap();
            let ok = Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-i"]).arg(&base).arg("-i").arg(&meta)
                .args(["-map_metadata", "1", "-c", "copy"]).arg(&clip).status().map(|s| s.success()).unwrap_or(false);
            assert!(ok, "failed to generate the chaptered clip");
        }
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.key(Key::Space);
        assert_eq!(app.cut.as_ref().unwrap().chapters.len(), 2);
        assert!(!app.cut.as_ref().unwrap().facts.chips.is_empty(), "the stream chips never arrived");

        // The inspector opens on Info; the chapters tab is the first icon.
        assert_eq!(app.cut_tab, 1);
        let side = app.cut_side();
        app.mouse_down(side.tab[0].x + 4.0, side.tab[0].y + 4.0);
        app.mouse_up();
        // Chapter rows seek to their chapter.
        assert_eq!(app.cut_tab, 0);
        let rows = app.cut_chapter_rows();
        assert_eq!(rows.len(), 2);
        let r = rows[1].0;
        app.mouse_down(r.x + 20.0, r.y + 10.0);
        app.mouse_up();
        assert!((app.t - 1.5).abs() < 0.1, "chapter two starts at 1.5 s, t = {}", app.t);

        // Chapters remain in the inspector; the transport has five controls.
        assert_eq!(app.controls().iter().filter(|c| matches!(c.action,
            Action::Cut(CutAction::Play | CutAction::Step(_) | CutAction::Keyframe(_)))).count(), 5);
        let original_vp = app.vp;
        for width in [720.0, 900.0, 1440.0] {
            app.vp = (width, 800.0);
            let controls: Vec<_> = app.controls().into_iter().filter(|c| matches!(c.action,
                Action::Cut(a) if a != CutAction::Export)).collect();
            for (i, c) in controls.iter().enumerate() {
                assert!(c.r.x >= 0.0 && c.r.x + c.r.w <= width, "toolbar overflow: {}", c.label);
                for other in &controls[i + 1..] {
                    assert!(c.r.x + c.r.w <= other.r.x || other.r.x + other.r.w <= c.r.x
                        || c.r.y + c.r.h <= other.r.y || other.r.y + other.r.h <= c.r.y,
                        "overlapping toolbar controls: {} / {}", c.label, other.label);
                }
            }
            // Steps, clock, split tool, then zoom and the snap switch at the end.
            assert!(app.cut_clock_x() < app.cut_tools_x());
            assert!(app.cut_tools_x() + 32.0 <= app.cut_snap_rect().x);
        }
        app.vp = original_vp;
        let press = |app: &mut App, want: CutAction| {
            let r = app.controls().into_iter().find(|c| matches!(c.action, Action::Cut(a) if a == want)).expect("button").r;
            app.mouse_down(r.x + r.w / 2.0, r.y + r.h / 2.0);
            app.mouse_up();
        };
        app.seek_all(0.2, true);
        app.key(Key::Char('}'));
        assert!((app.t - 1.5).abs() < 0.05, "next chapter, t = {}", app.t);
        app.seek_all(1.6, true);
        app.key(Key::Char('{'));
        assert!(app.t < 0.05, "just inside chapter two, back goes to chapter one, t = {}", app.t);
        press(&mut app, CutAction::Keyframe(1));
        assert!((app.t - 1.0).abs() < 0.05, "next keyframe, t = {}", app.t);
        press(&mut app, CutAction::Keyframe(-1));
        assert!(app.t < 0.05, "previous keyframe, t = {}", app.t);
        assert!(!app.playing);

        assert_eq!(app.controls().iter().filter(|c| matches!(c.action,
            Action::Cut(CutAction::Split | CutAction::ToggleSplit))).count(), 2,
            "the footer's one-shot Split complements the persistent split tool");
        // The toolbar arms the tool; clicking uses its preview and shares undo.
        app.seek_all(1.0, true);
        press(&mut app, CutAction::ToggleSplit);
        assert!(app.split_tool);
        assert!(app.cut.as_ref().unwrap().splits().is_empty());
        let lane = app.cut_lanes().video;
        let x = lane.x + ((1.0 - app.cut.as_ref().unwrap().t0) * app.cut.as_ref().unwrap().pps) as f32;
        app.mouse_down(x, lane.y + lane.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[1.0]);
        press(&mut app, CutAction::ToggleSplit);
        assert!(!app.split_tool);
        assert!(app.edit_history().undo && !app.edit_history().redo);
        app.menu(crate::open::MenuAction::Undo);
        assert!(app.cut.as_ref().unwrap().splits().is_empty());
        let splits: Vec<_> = app.controls().into_iter().filter(|c| matches!(c.action, Action::Cut(CutAction::Split))).collect();
        assert_eq!(splits.len(), 1, "only the footer carries a one-shot Split");
        let footer = splits.iter().find(|c| c.r.y >= app.vp.1 - CUT_STATUS_H).unwrap();
        assert_eq!(footer.label, "Split");
        assert_eq!(footer.hint, "S");
        assert_eq!(footer.r.h, 28.0);
        assert_eq!(footer.r.x, 32.0);
        assert_eq!(footer.r.y - (app.vp.1 - CUT_STATUS_H), 5.0);
        assert_eq!(app.vp.1 - footer.r.y - footer.r.h, 5.0);
        let join = app.cut_footer_join();
        assert_eq!(join.x - footer.r.x - footer.r.w, FOOTER_GAP);
        let frame = app.tick(0.0, app.vp, 2.0);
        let footer_y = app.vp.1 - CUT_STATUS_H;
        let background = frame.items.iter().rposition(|item| matches!(item, Item::Rect(r)
            if r.r.y == footer_y && r.r.h == CUT_STATUS_H)).unwrap();
        let split_button = frame.items.iter().rposition(|item| matches!(item, Item::FooterSplit(r) if r.y == footer.r.y && r.x == footer.r.x)).unwrap();
        assert!(split_button > background, "the footer must be painted before its button");
        let footer_text: Vec<_> = frame.items.iter().filter_map(|item| match item {
            Item::Text(t) if t.y >= footer_y => Some(t.text.as_str()),
            Item::Label(t) if t.rect.y >= footer_y && !matches!(t.string.as_str(), "􀤂" | "􀆿") => Some(t.string.as_str()), _ => None,
        }).collect();
        assert_eq!(footer_text[..6], ["Join", "J", "Save", "⌘S", "Delete", "Repair GOPs"]);
        assert!(!footer_text.contains(&"Export"));
        assert!(footer_text.contains(&"Fullscreen"));
        app.mouse_down(join.x + join.w / 2.0, join.y + join.h / 2.0);
        app.mouse_up();
        app.key(Key::Char('j'));
        assert!(app.cut.as_ref().unwrap().splits().is_empty(), "Join is disabled");
        app.mouse_down(footer.r.x + footer.r.w / 2.0, footer.r.y + footer.r.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[1.0]);
        app.cut_action(CutAction::Undo);

        // The time display changes representation without seeking or playing.
        let time = app.t;
        press(&mut app, CutAction::TimeDisplay(true));
        assert!(app.cut_frames);
        assert_eq!(app.t, time);
        assert!(!app.playing);
        app.key(Key::Char('`'));
        assert!(!app.cut_frames);

        // `+` starts a chapter at the playhead; a second press there is refused.
        app.seek_all(3.0, true);
        let side = app.cut_side();
        app.mouse_down(side.add_btn.x + 4.0, side.add_btn.y + 4.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().chapters.len(), 3);
        assert_eq!(app.cut.as_ref().unwrap().chapters[2].start, 3.0);
        app.mouse_down(side.add_btn.x + 4.0, side.add_btn.y + 4.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().chapters.len(), 3, "no second chapter on the same spot");

        // The toggle swaps the list for thumbnail cards (two columns).
        let side = app.cut_side();
        app.mouse_down(side.grid_btn.x + 4.0, side.grid_btn.y + 4.0);
        app.mouse_up();
        assert!(app.cut_thumbs);
        let cards = app.cut_chapter_rows();
        assert_eq!(cards.len(), 3);
        assert!(cards[0].0.y == cards[1].0.y && cards[1].0.x > cards[0].0.x, "cards sit side by side");
        // Each card fetches its chapter's first frame into the poster atlas.
        let keys: Vec<i64> = app.cut.as_ref().unwrap().chapters.iter().map(|c| (c.start * 1000.0).round() as i64).collect();
        assert!(tick_until(&mut app, Duration::from_secs(15), |a| keys.iter().all(|k| a.cut_thumb.slot_of(*k).is_some())),
            "every chapter card gets its frame");
        app.mouse_down(side.list_btn.x + 4.0, side.list_btn.y + 4.0);
        app.mouse_up();
        assert!(!app.cut_thumbs);

        // The streams tab replaces the chapter rows.
        let side = app.cut_side();
        app.mouse_down(side.tab[3].x + 4.0, side.tab[3].y + 4.0);
        app.mouse_up();
        assert_eq!(app.cut_tab, 1);
        assert!(app.cut_chapter_rows().is_empty());
        app.cursor = (side.body.x + 20.0, side.body.y + 20.0);
        let timeline_scale = app.cut.as_ref().unwrap().pps;
        app.scroll(0.0, -10000.0);
        assert_eq!(app.info_scroll, app.info_scroll_max());
        assert_eq!(app.cut.as_ref().unwrap().pps, timeline_scale);
        app.scroll(0.0, 10000.0);
        assert_eq!(app.info_scroll, 0.0);
        for tab in [2, 3] {
            app.mouse_down(side.tab[tab - 1].x + 4.0, side.tab[tab - 1].y + 4.0);
            app.mouse_up();
            assert_eq!(app.cut_tab, tab);
            assert!(app.cut_chapter_rows().is_empty());
        }
        assert!(!app.cut_detail_rows().is_empty(), "segments tab contains the kept range");
        let side = app.cut_side();
        app.mouse_down(side.tab[0].x + 4.0, side.tab[0].y + 4.0);
        app.mouse_up();
        assert_eq!(app.cut_tab, 0);

        // A click on a picture clip picks it (the outline); elsewhere lets go; Esc clears.
        let v = app.cut_lanes().video;
        app.mouse_down(v.x + v.w * 0.1, v.y + 10.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 4.0, false)]);
        let r = app.cut_lanes().ruler;
        app.mouse_down(v.x + v.w * 0.1, r.y + 4.0);
        app.mouse_up();
        assert!(app.cut_picks.is_empty());
        app.mouse_down(v.x + v.w * 0.1, v.y + 10.0);
        app.mouse_up();
        assert!(!app.cut_picks.is_empty());
        app.key(Key::Escape);
        assert!(app.cut_picks.is_empty() && app.cut_mode, "Esc lets go of the pick before it leaves Cut mode");

        // Backspace removes the clip under the playhead, clears the pick, and is undoable.
        app.mouse_down(v.x + v.w * 0.1, v.y + 10.0);
        app.mouse_up();
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(0.0, 4.0)]);
        assert!(app.cut_picks.is_empty());
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(0.0, 4.0)], "repeat must not restore a deleted piece");
        app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty());
        // The footer's Delete acts on the picks.
        let delete = app.cut_footer_delete();
        app.mouse_down(delete.x + delete.w / 2.0, delete.y + delete.h / 2.0);
        app.mouse_up();
        assert!(app.cut.as_ref().unwrap().cuts().is_empty(), "Delete with nothing picked");
        app.mouse_down(v.x + v.w * 0.1, v.y + 10.0);
        app.mouse_up();
        app.mouse_down(delete.x + delete.w / 2.0, delete.y + delete.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(0.0, 4.0)]);
        assert!(app.cut_picks.is_empty());
        app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty());
        assert!(!app.controls().iter().any(|c| matches!(c.action, Action::Cut(CutAction::Apply))),
            "the transport no longer carries Cut / Delete");

        // Removed material leaves nothing on the lanes to click: the clip
        // after a cut sits against the one before it.
        app.seek_all(1.4, true);
        app.cut_action(CutAction::In);
        app.seek_all(1.7, true);
        app.cut_action(CutAction::Out);
        app.key(Key::Char('x'));
        let v = app.cut_lanes().video;
        app.mouse_down(v.x + v.w * 0.375, v.y + 10.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(2.0, 4.0, false)], "the clip after the cut is where the cut was");
        assert!((app.t - 2.5).abs() < 0.1, "{}", app.t);
    }

    #[test]
    fn processor_scrub_release_supersedes_old_decode_and_skips_hidden_sources() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let vp = (1280.0, 800.0);
        let viewport = PageViewport::new(vp, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.activate(Action::Tool(WorkspacePage::Process));
        app.playing = false;
        app.tick(0.0, vp, 1.0);
        // Use the seekbar's drawn track so the gesture exercises real hit testing.
        let frame = app.tick(0.0, vp, 1.0);
        let track = frame.items.iter().rev().find_map(|item| match item {
            Item::Rect(r) if r.r.h == 4.0 && r.r.w > 100.0
                && r.r.x > crate::processor_gui::Panel::default().viewer(viewport).x
                && r.r.y > crate::processor_gui::Panel::default().viewer(viewport).y
                    + crate::processor_gui::Panel::default().viewer(viewport).h => Some(r.r),
            _ => None,
        }).expect("processor seek track");
        app.mouse_down(track.x + track.w * 0.3, track.y);
        assert!(app.videos[app.active].seeking);
        let sent = app.videos[app.active].seek_sent;
        app.cursor_moved(track.x + track.w * 0.3, track.y);
        assert_eq!(app.videos[app.active].seek_sent, sent);
        assert!(app.queued_seek.is_none(), "same-frame pointer motion adds no work");
        assert!(app.videos.iter().enumerate().all(|(i, v)| i == app.active || v.stale));
        for fraction in [0.8, 0.2, 0.9, 0.6] {
            app.cursor_moved(track.x + track.w * fraction, track.y);
        }
        assert!(app.queued_seek.is_some());
        let target = app.t;
        app.mouse_up();
        assert!(app.queued_seek.is_none(), "release sends the final target without waiting for old decode");
        assert_eq!(app.t, target);
        assert!(!app.adopt_seek);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.videos[a.active].pending));
        assert!((app.videos[app.active].shown_pts - target).abs() < 1.0 / app.fps);
        assert_eq!(app.t, target, "the final pointer position owns the clock");
    }

    #[test]
    fn processor_drag_shows_landings_and_settles_without_release() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280.0, 800.0);
        // Six resident frames make distant targets cold even for this small fixture.
        let info = &app.videos[0].info;
        app.videos[0].player = Player::spawn(&clip, info.width, info.height,
            probe::vt_accel(&info.codec), info.rotation, 0).unwrap();
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.activate(Action::Tool(WorkspacePage::Process));
        app.playing = false;
        let frame = app.tick(0.0, vp, 1.0);
        let canvas = crate::processor_gui::Panel::default().viewer(PageViewport::new(vp, true));
        let track = frame.items.iter().rev().find_map(|item| match item {
            Item::Rect(r) if r.r.h == 4.0 && r.r.w > 100.0
                && r.r.x > canvas.x && r.r.y > canvas.y + canvas.h => Some(r.r),
            _ => None,
        }).unwrap();
        app.mouse_down(track.x + track.w * 0.3, track.y);
        // Let this exact landing finish, but do not tick/drain it yet.
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.videos[0].player.buffered() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(app.videos[0].player.buffered() > 0);
        app.cursor_moved(track.x + track.w * 0.8, track.y);
        assert!(app.queued_seek.is_some());
        let target = app.t;
        let frame = app.tick(0.0, vp, 1.0);
        assert!(frame.uploads.iter().any(|u| u.idx == 0), "completed frames remain visible during a drag");
        assert_eq!(app.t, target, "an intermediate landing cannot move the playhead");
        assert!(app.queued_seek.is_none(), "decoder follows the newest target after a landing");

        // Simulate a slow obsolete seek that cannot land. Holding the pointer
        // still must cancel it without a mouse-up or a decoder completion.
        app.dispatch_seek(10.0, true);
        app.cursor_moved(track.x + track.w * 0.6, track.y);
        assert!(app.queued_seek.is_some());
        let target = app.t;
        let frame = app.tick(0.0, vp, 1.0);
        assert!(app.queued_seek.is_some());
        assert!(frame.redraw_at.is_some_and(|at| at <= app.processor_scrub_changed + PROCESSOR_SCRUB_DWELL));
        app.processor_scrub_changed = Instant::now() - PROCESSOR_SCRUB_DWELL;
        app.tick(0.0, vp, 1.0);
        assert!(app.queued_seek.is_none(), "dwell dispatches without waiting for the old decoder");
        assert!(app.processors.scrubbing(), "mouse button is still held");
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.videos[0].pending));
        assert!((app.videos[0].shown_pts - target).abs() < 1.0 / app.fps);
        assert_eq!(app.t, target);
        // Return to the same cached source frame from a different playhead:
        // a warm target must bypass the cold seek's coalescing delay.
        app.dispatch_seek(10.0, true);
        app.t = 0.0;
        app.cursor_moved(track.x + track.w * 0.6, track.y);
        assert!(app.queued_seek.is_none(), "resident target bypasses the obsolete seek immediately");
        app.mouse_up();
    }

    /// U undoes like ⌘Z, and a two-finger swipe over the timeline zooms about the pointer
    /// (up in, down out) while a sideways swipe pans.
    /// Seeks sent while one is still landing are held back and coalesced:
    /// the clock takes the newest target at once, the players hear about
    /// it once the earlier seek has delivered, and a scrub release lands
    /// the exact frame.
    #[test]
    fn seeks_coalesce_while_one_is_in_flight() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.seek_all(1.0, true);
        assert!(app.videos.iter().all(|v| v.seeking));
        app.seek_all(1.4, true);
        app.seek_all(1.8, true);
        assert_eq!(app.queued_seek, Some((1.8, true)), "newest target waits");
        assert_eq!(app.t, 1.8, "the clock moves at once");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.queued_seek.is_some() && std::time::Instant::now() < deadline {
            let frame = app.tick(0.016, vp, 1.0);
            assert!(frame.uploads.is_empty(), "superseded seek must not flash an intermediate frame");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.queued_seek.is_none(), "the queued seek dispatches once the first lands");
        while app.seek_in_flight() && std::time::Instant::now() < deadline {
            app.tick(0.016, vp, 1.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for v in &app.videos {
            assert!((v.shown_pts - 1.8).abs() < 0.05, "stream shows {:.3}, wanted 1.8", v.shown_pts);
        }

        // A seek-bar press is an exact seek on the frame grid; the clock
        // stays where the pointer put it, and every stream lands on it.
        app.show_ui = true;
        app.tick(0.016, vp, 1.0);
        let s = app.seek_rect(vp);
        app.mouse_down(s.x + s.w * 0.5, s.y + s.h / 2.0);
        assert!(app.scrubbing);
        let want = app.quantize(0.5 * (app.wrap - 0.05));
        assert!((app.t - want).abs() < 1e-9, "scrub target is on the frame grid: {} vs {want}", app.t);
        assert!(app.queued_seek.is_none() && app.videos.iter().all(|v| v.seeking), "press: one seek, sent at once");
        app.mouse_up();
        assert!(app.queued_seek.is_none(), "release sends nothing new");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while (app.queued_seek.is_some() || app.seek_in_flight()) && std::time::Instant::now() < deadline {
            app.tick(0.016, vp, 1.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!((app.t - want).abs() < 1e-9, "the decoder never moves a pointer-owned clock");
        for v in &app.videos {
            assert!((v.shown_pts - want).abs() < 1.0 / 30.0, "every stream shows the requested frame: {} vs {want}", v.shown_pts);
        }
    }

    /// The timeline shows one clip, so a timeline seek decodes one stream;
    /// the others catch up with the clock when they are shown again.
    #[test]
    fn timeline_seeks_only_the_shown_clip() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.set_cut_mode(true);
        assert!(app.cut_mode);
        app.tick(0.016, vp, 1.0);
        app.seek_all(2.0, true);
        assert!(app.videos[0].seeking, "the shown clip seeks");
        assert!(app.videos[1].stale && !app.videos[1].seeking, "the hidden clip does not");
        let settle = |app: &mut App| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while (app.queued_seek.is_some() || app.seek_in_flight()
                || app.videos.iter().enumerate().any(|(i, v)| app.on_screen(i) && v.stale))
                && std::time::Instant::now() < deadline
            {
                app.tick(0.016, vp, 1.0);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        settle(&mut app);
        assert!((app.videos[0].shown_pts - 2.0).abs() < 1.0 / 30.0);
        app.set_cut_mode(false);
        settle(&mut app);
        app.tick(0.016, vp, 1.0);
        for v in &app.videos {
            assert!(!v.stale);
            assert!((v.shown_pts - app.t).abs() < 1.0 / 30.0, "stream shows {:.3}, clock {:.3}", v.shown_pts, app.t);
        }
    }

    /// A timeline click that wobbles a pixel is one seek, not a second
    /// cold seek queued behind the first; a real drag still scrubs.
    #[test]
    fn timeline_click_jitter_sends_one_seek() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.set_cut_mode(true);
        app.tick(0.016, vp, 1.0);
        let lane = app.cut_lanes().video;
        let x = lane.x + lane.w * 0.6;
        app.begin_cut_scrub();
        app.cut_drag_to(x);
        let pressed = app.t;
        assert!(app.videos[0].seeking, "the press seeks at once");
        app.cut_drag_to(x + 2.0);
        app.cut_drag_to(x - 1.5);
        assert_eq!(app.t, pressed, "jitter keeps the press's target");
        assert!(app.queued_seek.is_none(), "jitter queues nothing");
        app.cut_drag_to(x + 40.0);
        assert!(app.t > pressed, "a drag past the slop scrubs");
        let dragged = app.t;
        app.cut_drag_to(x + 41.0);
        assert!(app.t > dragged, "and keeps scrubbing without a dead zone");
        app.mouse_up();
    }

    /// Trimming a clip's right edge shows that clip's last frame as the edge
    /// moves — while the pointer is still moving, not once it rests — and
    /// leaves the playhead on it; a left edge shows the clip's first frame.
    #[test]
    fn right_edge_drag_previews_the_last_kept_frame() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.set_cut_mode(true);
        let settle = |app: &mut App| for _ in 0..40 {
            app.tick(0.016, vp, 1.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        settle(&mut app);
        let lane = app.cut_lanes().video;
        let (dur, pps, t0) = { let c = app.cut.as_mut().unwrap(); c.snap = Snap::Frame; (c.duration, c.pps, c.t0) };
        let frame = 1.0 / app.fps;
        let x_of = |t: f64| lane.x + ((t - t0) * pps) as f32;
        let y = lane.y + lane.h / 2.0;
        let drag = |app: &mut App, from: f64, to: f64| {
            app.cursor_moved(x_of(from) - 3.0, y);
            app.mouse_down(x_of(from) - 3.0, y);
            assert!(matches!(app.cut_drag, Some(CutDrag::Edge(_))));
            for k in 1..=30 {
                app.cursor_moved(x_of(from + (to - from) * k as f64 / 30.0), y);
                app.tick(0.016, vp, 1.0);
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        };
        // The clip's own end, pulled in to 60% of the clip.
        let to = dur * 0.6;
        drag(&mut app, dur, to);
        let shown = app.videos[0].shown_pts;
        assert!(shown > 0.5 && shown < dur - 0.2, "the picture follows the moving edge, shown {shown:.3}");
        app.mouse_released();
        settle(&mut app);
        let end = app.cut.as_ref().unwrap().keeps()[0].1;
        assert!((end - to).abs() < frame, "the edge is where it was dropped");
        assert!((app.t - (end - frame)).abs() < 1e-3, "the playhead is on the last kept frame: {:.4} vs edge {end:.4}", app.t);
        assert!((app.videos[0].shown_pts - app.t).abs() < 1e-3);
        // The clip's start: the first kept frame, at the edge itself.
        drag(&mut app, 0.0, dur * 0.2);
        app.mouse_released();
        settle(&mut app);
        let start = app.cut.as_ref().unwrap().keeps()[0].0;
        assert!(start > 0.0 && (app.t - start).abs() < 1e-3);
        assert!((app.videos[0].shown_pts - start).abs() < 1e-3);
        // Neither trim left a gap: the clip starts the lanes, and nothing
        // lies past its end.
        let (seg, _) = app.cut_clip_at(lane.x + 2.0, y).expect("the trimmed clip sits at the lanes' start");
        assert!((seg.start - start).abs() < 1e-6 && (seg.end - end).abs() < 1e-6);
        let last = lane.x + ((end - start) * pps) as f32;
        assert!(app.cut_clip_at(last - 4.0, y).is_some());
        assert!(app.cut_clip_at(last + 4.0, y).is_none());
    }

    /// Process and Export take the timeline's OUTPUT: neither rests on
    /// removed material, playback there jumps it, and both transports are
    /// handed the kept ranges.
    #[test]
    fn process_and_export_take_the_timelines_output() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.show_ui = true;
        app.set_cut_mode(true);
        let settle = |app: &mut App| for _ in 0..40 {
            app.tick(0.016, vp, 1.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        settle(&mut app);
        let (a, b) = {
            let c = app.cut.as_mut().unwrap();
            c.snap = Snap::Frame;
            c.set_in(c.duration * 0.25);
            c.set_out(c.duration * 0.5);
            assert!(c.cut_selection());
            c.cuts()[0]
        };
        let keeps = app.cut.as_ref().unwrap().keeps();
        for page in [WorkspacePage::Process, WorkspacePage::Export] {
            app.select_workspace_mode(WorkspacePage::Timeline);
            app.seek_all((a + b) / 2.0, true);
            settle(&mut app);
            assert!(app.t > a && app.t < b, "the Timeline may rest on a ghost");
            app.select_workspace_mode(page);
            settle(&mut app);
            assert!((app.t - b).abs() < 1.5 / app.fps, "{page:?} rested at {} inside the cut {a}..{b}", app.t);
            assert_eq!(app.processors.keeps, keeps);
            assert_eq!(app.export_page.keeps, keeps);
            // Playing into the cut comes out at its far side.
            app.seek_all((a - 3.0 / app.fps).max(0.0), true);
            settle(&mut app);
            app.playing = true;
            for _ in 0..30 {
                app.tick(0.016, vp, 1.0);
                std::thread::sleep(std::time::Duration::from_millis(5));
                assert!(app.t < a || app.t >= b - 1e-3, "{page:?} played removed material at {}", app.t);
            }
            app.playing = false;
        }
    }

    /// Resting on the timeline prefetches the frame a click there would
    /// seek to; playback lets the decoder go again.
    #[test]
    fn timeline_hover_prefetches_after_a_rest() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.show_ui = true;
        app.set_cut_mode(true);
        app.tick(0.016, vp, 1.0);
        let lane = app.cut_lanes().video;
        app.cursor_moved(lane.x + lane.w * 0.7, lane.y + lane.h / 2.0);
        let want = app.cut_hover_playhead().expect("the lane previews a seek");
        app.tick(0.016, vp, 1.0);
        assert!(app.cut_prefetch.is_none(), "no prefetch before the pointer rests");
        std::thread::sleep(PREFETCH_DWELL + std::time::Duration::from_millis(10));
        app.tick(0.016, vp, 1.0);
        assert_eq!(app.cut_prefetch, Some(want));
        app.playing = true;
        app.tick(0.016, vp, 1.0);
        assert!(app.cut_prefetch.is_none(), "playback ends the prefetch");
    }

    #[test]
    fn encode_indicator_tracks_edits_across_pages_and_focused_sources() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert_eq!(app.encode_status().0, "STREAM COPY");
        let mut cut = crate::cut::Cut::new(&clip, 4.0);
        cut.set_keys(vec![0.0, 1.0, 2.0, 3.0]);
        cut.snap = crate::cut::Snap::Frame;
        cut.set_in(0.5);
        cut.set_out(1.5);
        cut.cut_selection();
        app.cut = Some(cut);
        app.cut_video = app.active;
        assert_eq!(app.encode_status().0, "PARTIAL RE-ENCODE");
        assert!(app.source_copy_blocker(0).is_some());
        assert!(app.source_copy_blocker(1).is_none());
        app.crop = Some(Crop { x: 0.0, y: 0.0, w: 160.0, h: 90.0 });
        assert_eq!(app.encode_status().0, "FULL RE-ENCODE");
        app.crop = None;
        app.cut.as_mut().unwrap().undo();
        assert_eq!(app.encode_status().0, "STREAM COPY");
        app.cut.as_mut().unwrap().set_in(0.5);
        app.cut.as_mut().unwrap().set_out(1.5);
        app.cut.as_mut().unwrap().cut_selection();
        app.active = 1;
        assert_eq!(app.encode_status().0, "STREAM COPY", "another source has no timeline edits");
        app.videos[1].input_crop = Some(Crop { x: 0., y: 0., w: 160., h: 90. });
        assert_eq!(app.encode_status().0, "STREAM COPY", "an upright MP4's saved crop is container metadata");
        assert!(app.source_copy_blocker(1).is_none());
        app.videos[1].info.rotation = Some(90.);
        assert_eq!(app.encode_status().0, "FULL RE-ENCODE", "a rotated picture's saved crop survives leaving its editor and needs rendering");
        assert!(app.source_copy_blocker(1).is_some());
        app.videos[1].info.rotation = None;
        app.videos[1].input_crop = None;
        app.export_page.prores = true;
        assert_eq!(app.encode_status().0, "FULL RE-ENCODE", "explicit codec conversion encodes pixels");
        assert!(app.source_copy_blocker(1).is_none(), "choosing an encoder does not change source eligibility");
        app.export_page.prores = false;
        app.export_page.open = true;
        assert_eq!(app.encode_status().0, "FULL RE-ENCODE");
        app.export_page.lossless = true;
        let frame = app.tick(0.0, (1280.0, 800.0), 1.0);
        assert_eq!(app.encode_status().0, "STREAM COPY");
        assert!(!frame.items.iter().any(|item| matches!(item, Item::Text(t) if t.text == "STREAM COPY")),
            "the footer carries no status lamp: the rail's clip card shows it");
        assert!(!frame.items.iter().any(|item| matches!(item, Item::Text(t) if t.text == "READY")));
        app.export_page.open = false;
        for width in [720.0, 900.0, 1280.0] {
            app.vp.0 = width;
            for cut_mode in [false, true] {
                app.cut_mode = cut_mode;
                let tabs = app.mode_selector().rect;
                assert!(tabs.x + tabs.w <= if app.has_inspector_toggle() { app.inspector_toggle().x } else { width });
            }
        }
    }

    /// A lone clip opens on the timeline; a second one drops back to Sources.
    #[test]
    fn a_lone_clip_opens_in_timeline_mode() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(!app.cut_mode, "tests start in Sources");
        app.set_cut_default(true);
        assert!(app.cut_mode, "one file should open on the timeline");
        app.add_videos(vec![mk_video(&clip)], false);
        assert!(!app.cut_mode, "two files compare in Sources");
        // Opening another file keeps the previous sources available.
        app.add_videos(vec![mk_video(&clip)], true);
        assert!(!app.cut_mode);
        assert_eq!(app.active, 2);
        // --mask style: the mask tool takes it back.
        app.key(Key::Char('m'));
        assert!(app.mask_mode && !app.cut_mode);
    }

    /// A sound clip is picked (and outlined) like a picture clip, in its own row.
    #[test]
    fn a_sound_clip_can_be_picked_too() {
        let Some(_) = test_clip() else { return };
        let dir = std::env::temp_dir().join("abner_app_test");
        let clip = dir.join("with_audio.mp4");
        if !clip.exists() {
            let ok = Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=duration=4:size=320x180:rate=30"])
                .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=4"])
                .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "30", "-c:a", "aac"])
                .arg(&clip).status().map(|s| s.success()).unwrap_or(false);
            assert!(ok, "failed to generate the clip with audio");
        }
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning() && !c.reading_wave() && !c.wave.is_empty())));
        app.key(Key::Space);
        let l = app.cut_lanes();
        let (v, a) = (l.video, l.audio.expect("a sound lane"));
        app.mouse_down(v.x + v.w * 0.4, a.y + a.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 4.0, true)], "the sound clip is picked");
        app.mouse_down(v.x + v.w * 0.4, v.y + v.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 4.0, false)], "and the picture clip replaces it");
        // A selected piece scrolled under the gutter keeps its outline clipped.
        app.cut.as_mut().unwrap().t0 = 1.0;
        for audio in [false, true] {
            app.cut_picks = vec![(0.0, 4.0, audio)];
            let mut items = Vec::new();
            app.build_cut_timeline(&mut items);
            let mut clip = None;
            let mut saw_outline = false;
            for item in &items {
                match item {
                    Item::Clip(r) => clip = *r,
                    Item::Rect(r) if r.border_w == 2.0 && r.border_color == hex_color(0xffffff) => {
                        let bounds = clip.expect("selection must remain clipped");
                        assert_eq!(bounds.x, v.x);
                        assert_eq!(bounds.w, v.w);
                        let lane = if audio { app.cut_lanes().audio.unwrap() } else { v };
                        assert_eq!(r.r.y, lane.y, "selection stays inside the clip");
                        assert_eq!(r.r.h, lane.h);
                        assert_eq!(r.radius, 7.0);
                        saw_outline = true;
                    }
                    _ => {}
                }
            }
            assert!(saw_outline);
            assert!(matches!(items.last(), Some(Item::Clip(None))));
        }
    }

    #[test]
    fn cut_thumbnail_posters_load_and_the_hovered_one_plays() {
        let Some(source) = test_clip() else { return };
        // A longer clip stays below individual-frame detail at fit-to-window.
        let clip = source.with_file_name("poster-hover.mp4");
        assert!(Command::new("ffmpeg").args(["-v","error","-y","-stream_loop","1","-i"]).arg(&source)
            .args(["-c","copy"]).arg(&clip).status().unwrap().success());
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        let rects = app.cut_thumb_rects();
        assert_eq!(rects.len(), 1, "one kept clip, one thumbnail");
        let (key, _, r) = rects[0].clone();
        let v = app.cut_lanes().video;
        assert!(r.x >= v.x && (r.w / r.h - 16.0 / 9.0).abs() < 0.05);
        assert_eq!(r.y, v.y + 1.0);
        assert_eq!(r.h, v.h - 2.0, "poster fills the clip height inside its border");
        let old_pps = app.cut.as_ref().unwrap().pps;
        app.cut.as_mut().unwrap().pps = 8.0;
        let narrow = app.cut_thumb_rects();
        assert_eq!(narrow.len(), 1, "short clips retain a cropped poster");
        assert!(narrow[0].2.w < r.w);
        app.cut.as_mut().unwrap().pps = old_pps;
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut_thumb.slot_of(key).is_some()), "the poster arrives");
        assert!(app.cut_thumb.play.is_none(), "nothing plays until the pointer is on it");

        app.cursor_moved(r.x + r.w / 2.0, r.y + r.h / 2.0);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut_thumb.play.is_some()));
        assert_eq!(app.cut_thumb.hover, Some(key));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut_thumb.play.as_ref().is_some_and(|p| p.t > p.start + 0.2)), "its own clock advances");

        let hover_time = app.cut_thumb.play.as_ref().unwrap().t;
        app.mouse_down(app.cursor.0, app.cursor.1);
        app.tick(0.010, (1280.0, 800.0), 2.0);
        assert!(app.cut_thumb.play.as_ref().is_some_and(|p| p.t >= hover_time), "pressing preserves the hover decoder");
        app.mouse_up();
        app.cursor_moved(r.x + r.w / 2.0, app.cut_lanes().ruler.y + 4.0);
        app.tick(0.010, (1280.0, 800.0), 2.0);
        assert!(app.cut_thumb.play.is_none() && app.cut_thumb.hover.is_none(), "leaving stops it");
    }

    #[test]
    fn fit_cell_crops_and_pads_to_the_atlas_cell() {
        let (cw, ch) = (recent::THUMB_W, recent::THUMB_H);
        let tall = vec![200u8; (cw * (ch + 40) * 4) as usize];
        let cell = fit_cell(&tall, cw, ch + 40);
        assert_eq!(cell.len(), (cw * ch * 4) as usize);
        assert_eq!(cell[0], 200);
        let short = vec![200u8; (cw * (ch - 40) * 4) as usize];
        let cell = fit_cell(&short, cw, ch - 40);
        assert_eq!((cell[0], cell[3]), (0, 255), "padding is opaque black");
        assert_eq!(cell[(21 * cw * 4) as usize], 200, "the picture sits in the middle");
    }

    #[test]
    fn split_guide_previews_pixels_without_moving_clock_and_restores_on_leave() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.set_cut_default(true);
        app.playing = false;
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.cut.as_ref().unwrap().scanning()));
        let pixels = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let desc = app.tick(0.0, (1280.0, 800.0), 2.0);
                if let Some(upload) = desc.uploads.into_iter().last() { break upload.buf; }
                assert!(Instant::now() < deadline, "frame was not delivered");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        app.seek_all(1.0, true);
        let expected = pixels(&mut app);
        app.seek_all(0.0, true);
        let original = pixels(&mut app);
        assert_ne!(expected, original);
        let lane = app.cut_lanes().video;
        let x = lane.x + ((1.0 - app.cut.as_ref().unwrap().t0) * app.cut.as_ref().unwrap().pps) as f32;
        app.split_tool = true;
        app.cursor_moved(x, lane.y + lane.h / 2.0);
        assert_eq!(app.cut_razor(), Some(1.0));
        assert_eq!(pixels(&mut app), expected, "canvas receives the split frame");
        assert_eq!(app.t, 0.0, "preview leaves the playhead alone");
        assert!(!app.playing);
        // Change target twice before delivery: only the newest seek may appear.
        app.cut.as_mut().unwrap().snap = Snap::Frame;
        app.cursor_moved(x + 10.0, lane.y + 20.0);
        app.update_split_preview();
        app.cursor_moved(x, lane.y + 20.0);
        app.update_split_preview();
        assert_eq!(pixels(&mut app), expected);
        app.cursor_left();
        assert_eq!(pixels(&mut app), original, "leaving restores the playhead frame");
        assert!(app.split_preview.is_none());
        assert_eq!(app.t, 0.0);
        app.cursor_moved(x, lane.y + 20.0);
        assert_eq!(pixels(&mut app), expected);
        app.split_tool = false;
        assert_eq!(pixels(&mut app), original, "turning the tool off restores playback");
        assert!(app.split_preview.is_none());
    }

    #[test]
    fn movie_icon_toggles_clip_posters_without_seeking() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        const WIN: (f32, f32) = (1100.0, 800.0);
        app.set_cut_default(true);
        app.playing = false;
        app.tick(0.0, WIN, 2.0);
        // The zoom never goes below the whole clip, so the window sets it: at
        // 1280 px this 4 s, 30 fps clip fits at >10 px a frame, where frame
        // markers replace the posters. The keyframe scan refits the zoom when
        // it lands, so let it land first.
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.cut.as_ref().unwrap().scanning() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            app.tick(0.0, WIN, 2.0);
        }
        assert!(!app.cut.as_ref().unwrap().scanning(), "keyframe scan never finished");
        assert!(!app.frame_markers_visible(), "the fitted zoom should be below frame markers");
        assert!(!app.cut_thumb_rects().is_empty());
        let control = app.controls().into_iter().find(|c| matches!(c.action, Action::Cut(CutAction::TogglePosters))).unwrap();
        let t = app.t;
        app.mouse_down(control.r.x + 12.0, control.r.y + 12.0);
        app.mouse_up();
        app.tick(0.0, WIN, 2.0);
        assert!(app.cut_thumb_rects().is_empty());
        assert!(app.cut_thumb.play.is_none());
        assert_eq!(app.t, t);
        assert!(app.cut_drag.is_none());
        app.mouse_down(control.r.x + 12.0, control.r.y + 12.0);
        app.mouse_up();
        assert!(!app.cut_thumb_rects().is_empty());
        assert_eq!(app.t, t);
    }

    #[test]
    fn hover_playhead_matches_click_and_hides_for_other_actions() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.set_cut_default(true);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.cut.as_ref().unwrap().scanning()));
        app.playing = false;
        for detail in [false, true] {
            if detail { app.cut.as_mut().unwrap().pps = app.fps * 100.0; }
            let lane = app.cut_lanes().ruler;
            let x = lane.x + 143.0;
            let y = lane.y + 4.0;
            app.cursor_moved(x, y);
            let before = app.t;
            let target = app.cut_hover_playhead().expect("ruler previews a seek");
            assert_eq!(app.t, before, "hover does not seek");
            app.mouse_down(x, y);
            assert!((app.t - target).abs() < 1e-9);
            assert!(app.cut_hover_playhead().is_none(), "hidden while dragging");
            app.mouse_up();
        }
        let lane = app.cut_lanes().video;
        app.split_tool = true;
        app.cursor_moved(lane.x + 143.0, lane.y + 20.0);
        assert!(app.cut_hover_playhead().is_none(), "split tool does not seek");
        let ruler = app.cut_lanes().ruler;
        app.cursor_moved(ruler.x + 143.0, ruler.y + 4.0);
        assert!(app.cut_hover_playhead().is_none(), "split tool hides preview outside clips too");
        app.split_tool = false;
        assert!(app.cut_hover_playhead().is_some(), "turning split off restores the preview");
        app.cursor_moved(lane.x - 20.0, lane.y);
        assert!(app.cut_hover_playhead().is_none(), "gutter does not seek");
        app.cursor_inside = false;
        assert!(app.cut_hover_playhead().is_none());
    }

    #[test]
    fn split_tool_preview_and_click_use_nearest_key_or_next_frame() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.key(Key::Char('t'));
        app.tick(0.01, (1280.0, 800.0), 2.0);
        app.playing = false;
        app.cut.as_mut().unwrap().set_keys(vec![0.0, 1.0, 2.0, 3.0]);
        let lane = app.cut_lanes().video;
        let at = |app: &App, t: f64| lane.x + ((t - app.cut.as_ref().unwrap().t0) * app.cut.as_ref().unwrap().pps) as f32;
        app.cursor_moved(at(&app, 1.7), lane.y + lane.h / 2.0);
        assert!(app.cut_razor().is_none(), "no preview with the tool off");
        app.cut_action(CutAction::ToggleSplit);
        assert_eq!(app.cut_razor(), Some(2.0), "nearest key, not the previous key");
        let time = app.t;
        app.mouse_down(app.cursor.0, app.cursor.1);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[2.0]);
        assert_eq!(app.t, time, "splitting does not scrub");
        assert!(app.split_tool, "tool remains armed for repeated cuts");
        app.cut_action(CutAction::Snap(Snap::Frame));
        app.cursor_moved(at(&app, 1.213), lane.y + lane.h / 2.0);
        let expected = (1.213 * app.fps).ceil() / app.fps;
        assert!((app.cut_razor().unwrap() - expected).abs() < 1e-6);
        app.mouse_down(app.cursor.0, app.cursor.1);
        assert!(app.cut.as_ref().unwrap().splits().iter().any(|t| (*t - expected).abs() < 1e-6));
        app.key(Key::Escape);
        assert!(!app.split_tool && app.cut_mode);
        assert!(app.cut_razor().is_none());
    }

    #[test]
    fn encode_buttons_render_gops_and_replace_the_working_source() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.key(Key::Char('t')); app.playing = false;
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| {
            let c = a.cut.as_ref().unwrap();
            !c.scanning() && !c.frames.is_empty() && c.frame_info.len() == c.frames.len()
        }));
        let at = app.cut.as_ref().unwrap().frames[10];
        let cut = app.cut.as_mut().unwrap(); cut.snap = Snap::Frame; cut.split(at);
        assert_eq!(cut.pending_gops()[0].encode_start, at);
        let regions = app.cut_encode_regions();
        assert_eq!(regions.len(), 1, "I/P prefix has no purple encoding region");
        let (_, region) = regions.into_iter().find(|(_, r)| r.w >= 54.0).unwrap();
        let lane = app.cut_lanes().video;
        let c = app.cut.as_ref().unwrap();
        assert!(region.x >= lane.x + ((at-c.t0)*c.pps) as f32);
        let button = App::encode_button(region);
        app.mouse_down(button.x+button.w/2.0, button.y+button.h/2.0); app.mouse_up();
        assert!(app.cut.as_ref().unwrap().encoding());
        assert!(tick_until(&mut app, Duration::from_secs(15), |a| {
            let c = a.cut.as_ref().unwrap(); !c.encoding() && !c.scanning()
        }));
        let cut = app.cut.as_ref().unwrap();
        assert!(cut.pending_gops().is_empty(), "{}", cut.status);
        assert_ne!(app.videos[0].info.path, clip);
        assert!(cut.keys.iter().any(|k| (*k-at).abs() < 1e-4));
        let working = app.videos[0].info.path.clone();
        let controls = app.controls();
        let all = controls.iter().find(|c| matches!(c.action, Action::Cut(CutAction::EncodeAll))).unwrap();
        assert_eq!(all.label, "Repair GOPs");
        assert!(all.hint.is_empty());
        assert!(all.r.y >= app.vp.1 - CUT_STATUS_H, "Render lives in the footer");
        // Empty batch is a no-op, not another generation of the source.
        app.cut_action(CutAction::EncodeAll);
        assert!(!app.cut.as_ref().unwrap().encoding());
        drop(app); std::fs::remove_file(working).unwrap();
    }

    #[test]
    fn completed_encode_belongs_to_its_source_after_switching_modes() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.key(Key::Char('t'));
        app.set_cut_mode(false); app.select(1);
        let owned = app.cut_video;
        app.cut.as_mut().unwrap().reload = Some(clip.clone());
        app.videos[owned].linked_copy = true;
        app.videos[1].linked_copy = true;
        app.tick(0.01, (1280.0, 800.0), 2.0);
        assert!(!app.videos[owned].linked_copy);
        assert!(app.videos[1].linked_copy, "completion must not replace the newly focused source");
        app.set_cut_mode(true);
        assert_eq!(app.cut_video, 1, "even identical linked paths have independent edits");
    }

    /// ⌘-click adds a clip to the picks (and takes one out again) without
    /// moving the playhead; a drag from a vacant row sweeps a rubber band
    /// over every clip it touches; the Delete button cuts the whole set as one undo
    /// step; a plain click on a vacant row lets go and seeks.
    #[test]
    fn cmd_click_and_rubber_band_pick_several_clips() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning() && c.pps > 0.0)));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| !a.cut.as_ref().unwrap().reading_wave()));
        // Give the band a deterministic audio lane, independent of worker timing.
        app.cut.as_mut().unwrap().wave = vec![128; 100];
        app.playing = false;
        for t in [1.0, 2.0, 3.0] { assert!(app.cut.as_mut().unwrap().split(t)); }
        assert_eq!(app.cut.as_ref().unwrap().segments().len(), 4);
        let lanes = app.cut_lanes();
        let v = lanes.video;
        let x_of = |app: &App, t: f64| { let c = app.cut.as_ref().unwrap(); v.x + ((t - c.t0) * c.pps) as f32 };

        app.mouse_down(x_of(&app, 0.5), v.y + v.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false)]);
        let held = app.t;
        app.mouse_down_with_mods(x_of(&app, 2.5), v.y + v.h / 2.0, false, true, false);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false), (2.0, 3.0, false)], "⌘-click adds");
        assert_eq!(app.t, held, "⌘-click leaves the playhead");
        app.mouse_down_with_mods(x_of(&app, 2.5), v.y + v.h / 2.0, false, true, false);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false)], "⌘-click again takes it out");

        // ⇧-click picks the run from the newest pick through the clicked clip.
        app.mouse_down_with_mods(x_of(&app, 3.5), v.y + v.h / 2.0, false, false, true);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false), (1.0, 2.0, false), (2.0, 3.0, false), (3.0, 4.0, false)], "⇧-click picks what lies between");
        assert_eq!(app.t, held, "⇧-click leaves the playhead");
        assert!(app.join_picks().is_some(), "and the run is joinable");
        app.cut_picks = vec![(2.0, 3.0, false)];
        app.mouse_down_with_mods(x_of(&app, 0.5), v.y + v.h / 2.0, false, false, true);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(2.0, 3.0, false), (0.0, 1.0, false), (1.0, 2.0, false)], "⇧-click runs leftward too");
        app.cut_picks.clear();
        app.mouse_down_with_mods(x_of(&app, 2.5), v.y + v.h / 2.0, false, false, true);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(2.0, 3.0, false)], "with nothing picked ⇧-click is a click");
        app.mouse_down(x_of(&app, 0.5), v.y + v.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false)]);

        // The band: from the caption row up across the picture row.
        let band_rows = app.cut_band_rows().unwrap();
        assert!(contains(band_rows, x_of(&app, 0.5), lanes.subs.y + 2.0));
        app.mouse_down(x_of(&app, 1.5), lanes.subs.y + 2.0);
        assert!(matches!(app.cut_drag, Some(CutDrag::Band { add: false, .. })));
        assert!(app.cut_picks.is_empty(), "a plain band starts from nothing");
        app.cursor_moved(x_of(&app, 3.5), v.y + v.h / 2.0);
        assert_eq!(app.cut_picks, vec![(1.0, 2.0, false), (2.0, 3.0, false), (3.0, 4.0, false), (1.0, 2.0, true), (2.0, 3.0, true), (3.0, 4.0, true)]);
        let mut items = Vec::new();
        app.build_cut_timeline(&mut items);
        assert!(items.iter().any(|i| matches!(i, Item::Rect(r) if r.border_w == 1.0 && r.border_color == ACCENT)), "the band is drawn");
        app.cursor_moved(x_of(&app, 2.5), v.y + v.h / 2.0);
        assert_eq!(app.cut_picks, vec![(1.0, 2.0, false), (2.0, 3.0, false), (1.0, 2.0, true), (2.0, 3.0, true)], "shrinking the band drops clips again");
        app.mouse_up();
        assert_eq!(app.cut_picks.len(), 4, "the picks outlive the band");
        assert_eq!(app.t, held, "a band does not move the playhead");

        // The band also starts from the chapter row above the picture.
        let chapters = lanes.chapters.expect("the test window is tall enough for a chapter row");
        app.cut_picks.clear();
        app.mouse_down(x_of(&app, 0.75), chapters.y + chapters.h / 2.0);
        assert!(matches!(app.cut_drag, Some(CutDrag::Band { .. })), "a drag from the chapter row is a band");
        app.cursor_moved(x_of(&app, 2.5), v.y + v.h / 2.0);
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false), (1.0, 2.0, false), (2.0, 3.0, false)]);
        app.mouse_up();
        assert_eq!(app.t, held, "a band from the top does not move the playhead either");
        app.mouse_down(x_of(&app, 0.5), lanes.ruler.y + 4.0);
        assert!(!matches!(app.cut_drag, Some(CutDrag::Band { .. })), "the ruler is still a scrub");
        app.mouse_up();
        app.seek_all(held, true);

        // ⌘-band keeps what was picked.
        app.cut_picks = vec![(0.0, 1.0, false)];
        app.mouse_down_with_mods(x_of(&app, 2.5), lanes.subs.y + 2.0, false, true, false);
        app.cursor_moved(x_of(&app, 3.5), v.y + v.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false), (2.0, 3.0, false), (3.0, 4.0, false), (2.0, 3.0, true), (3.0, 4.0, true)]);

        // J joins adjacent picks into one clip; with an unpicked clip between
        // them it is dead — on the key and on the footer button alike.
        let join = app.controls().into_iter().find(|c| matches!(c.action, Action::Cut(CutAction::Join))).expect("Join is a control");
        assert_eq!((join.label.as_str(), join.hint), ("Join", "J"));
        assert!(app.join_picks().is_none(), "0–1 and 2–3 have 1–2 between them");
        app.key(Key::Char('j'));
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[1.0, 2.0, 3.0], "a dead Join changes nothing");
        assert!(app.cut.as_ref().unwrap().status.contains("adjacent"));
        assert_eq!(app.cut_picks.len(), 5, "and keeps the picks");
        app.cut_picks = vec![(2.0, 3.0, false), (3.0, 4.0, false), (3.0, 4.0, true)];
        assert_eq!(app.join_picks(), Some(vec![(2.0, 3.0), (3.0, 4.0)]), "sound and picture rows are one clip");
        app.mouse_down(join.r.x + join.r.w / 2.0, join.r.y + join.r.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[1.0, 2.0]);
        assert_eq!(app.cut_picks, vec![(2.0, 4.0, false)], "the joined clip stays picked");
        app.key(Key::Char('j'));
        assert!(app.cut.as_ref().unwrap().status.contains("two or more"));
        app.key(Key::Undo);
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[1.0, 2.0, 3.0]);
        app.cut_picks = vec![(0.0, 1.0, false), (2.0, 3.0, false), (3.0, 4.0, false), (2.0, 3.0, true), (3.0, 4.0, true)];

        // Delete selected clips in reverse click order, with the playhead elsewhere.
        let picks = app.cut_picks.clone();
        app.cut_picks = vec![(2.0, 3.0, true), (0.0, 1.0, false), (2.0, 3.0, false)];
        app.t = 1.5;
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(0.0, 1.0), (2.0, 3.0)]);
        assert_eq!(app.t, 3.0);
        app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty());

        // With no picks, delete the current clip and land on the next kept clip.
        app.t = 2.5;
        assert!(app.cut_picks.is_empty());
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(2.0, 3.0)]);
        assert_eq!(app.t, 3.0);
        app.t = 1.0;
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(1.0, 3.0)]);
        assert_eq!(app.t, 3.0);
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(1.0, 4.0)]);
        assert_eq!(app.t, 3.0, "no later clip");
        for _ in 0..3 { app.key(Key::Undo); }

        // The Delete button cuts the picked set as one undo step.
        app.cut_picks = picks;
        let delete = app.cut_footer_delete();
        app.mouse_down(delete.x + delete.w / 2.0, delete.y + delete.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(0.0, 1.0), (2.0, 4.0)]);
        assert!(app.cut_picks.is_empty());
        app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty(), "the set undoes as one step");

        // Click a vacant row away from the playhead grip.
        app.t = 0.5;
        app.cut_picks = vec![(0.0, 1.0, false)];
        app.mouse_down(x_of(&app, 2.5), lanes.subs.y + 2.0);
        app.mouse_up();
        assert!(app.cut_picks.is_empty());
        assert!((app.t - 2.5).abs() < 0.1, "clicked at 2.5, playhead at {}", app.t);
        assert!(app.cut_drag.is_none());
    }

    #[test]
    fn pointer_seek_stays_exact_as_decoded_frames_arrive() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        app.playing = false;
        let lane = app.cut_lanes().video;
        for fraction in [0.7137, 0.2237, 0.6137] {
            app.mouse_down(lane.x + lane.w * fraction, lane.y + lane.h / 2.0);
            let target = app.t;
            let start = Instant::now();
            while app.videos[0].pending && start.elapsed() < Duration::from_secs(5) {
                app.tick(0.01, (1280.0, 800.0), 2.0);
                assert_eq!(app.t, target, "decoder must not move a pointer-owned playhead");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!app.videos[0].pending, "seek completed");
            assert!((app.videos[0].shown_pts - target).abs() < 1.0 / 30.0, "the exact frame: {} vs {target}", app.videos[0].shown_pts);
            app.mouse_up();
            for _ in 0..5 { app.tick(0.01, (1280.0, 800.0), 2.0); assert_eq!(app.t, target); }
        }
    }

    #[test]
    fn dragging_near_playhead_scrubs_instead_of_selecting() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning() && c.pps > 0.0)));
        let lanes = app.cut_lanes();
        let y = lanes.subs.y + 2.0;
        for offset in [-PLAYHEAD_GRAB, 0.0, PLAYHEAD_GRAB] {
            app.t = 2.0;
            app.playing = true;
            let cut = app.cut.as_ref().unwrap();
            let x = lanes.video.x + ((app.t - cut.t0) * cut.pps) as f32;
            app.mouse_down(x + offset, y);
            assert!(matches!(app.cut_drag, Some(CutDrag::Scrub)));
            assert!(!app.playing);
            let before = app.t;
            app.cursor_moved(x + 30.0, y);
            assert!(app.t > before);
            assert!(app.cut_band_rect().is_none());
            app.mouse_up();
            assert!(app.playing);
        }
        app.t = 2.0;
        let cut = app.cut.as_ref().unwrap();
        let x = lanes.video.x + ((app.t - cut.t0) * cut.pps) as f32;
        app.mouse_down(x + PLAYHEAD_GRAB + 2.0, y);
        assert!(matches!(app.cut_drag, Some(CutDrag::Band { .. })));
        app.mouse_up();
    }

    #[test]
    fn holding_the_timeline_pauses_playback_until_release() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.playing = true;
        let l = app.cut_lanes();
        app.mouse_down(l.video.x + l.video.w * 0.5, l.ruler.y + 4.0);
        assert!(!app.playing, "the press holds the playhead");
        let held = app.t;
        app.cursor_moved(l.video.x + l.video.w * 0.25, l.ruler.y + 4.0);
        assert!(app.t < held && !app.playing, "the playhead follows the pointer");
        let there = app.t;
        for _ in 0..10 { app.tick(0.05, (1280.0, 800.0), 2.0); }
        assert!((app.t - there).abs() < 1e-6, "the clock stays put while the button is down");
        app.mouse_up();
        assert!(app.playing, "release lets playback continue");

        app.playing = false;
        app.mouse_down(l.video.x + 40.0, l.ruler.y + 4.0);
        app.mouse_up();
        assert!(!app.playing, "a paused clip stays paused");
    }

    #[test]
    fn cut_mode_u_undoes_and_the_wheel_zooms_the_track() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.key(Key::Space);
        app.seek_all(1.4, true);
        app.cut_action(CutAction::In);
        app.seek_all(1.7, true);
        app.cut_action(CutAction::Out);
        app.key(Key::Char('x'));
        assert_eq!(app.cut.as_ref().unwrap().cuts().len(), 1);
        app.key(Key::Char('u'));
        assert!(app.cut.as_ref().unwrap().cuts().is_empty(), "U should undo the cut");

        let v = app.cut_lanes().video;
        app.cursor_moved(v.x + v.w * 0.5, v.y + 10.0);
        let before = app.cut.as_ref().unwrap().pps;
        app.scroll(0.0, 20.0);
        let zoomed = app.cut.as_ref().unwrap().pps;
        assert!(zoomed > before, "swiping down should zoom in: {before} -> {zoomed}");
        app.scroll(0.0, -20.0);
        assert!(app.cut.as_ref().unwrap().pps < zoomed, "swiping up should zoom back out");
        // Anywhere on the panel counts: the ruler, the gutter, the toolbar.
        let l = app.cut_lanes();
        for (x, y) in [(l.ruler.x + 40.0, l.ruler.y + 4.0), (l.video.x - 30.0, l.video.y + 10.0), (app.workspace().transport.x + 300.0, app.workspace().transport.y + 25.0)] {
            app.cursor_moved(x, y);
            let before = app.cut.as_ref().unwrap().pps;
            app.scroll(0.0, 20.0);
            assert!(app.cut.as_ref().unwrap().pps > before, "no zoom at ({x}, {y})");
        }
        // Pinch: spreading zooms in, closing zooms out.
        let before = app.cut.as_ref().unwrap().pps;
        let anchor_before = app.cut_time_at(app.cursor.0);
        app.pinch(0.2);
        assert!(app.cut.as_ref().unwrap().pps > before, "spreading should zoom in");
        assert!((app.cut_time_at(app.cursor.0) - anchor_before).abs() < 1e-6, "pinch preserves the time under the pointer");
        app.pinch(-0.2);
        assert!((app.cut.as_ref().unwrap().pps - before).abs() < 1e-6, "pinching inward should zoom back out");
    }

    /// ⌥← / ⌥→ land on the neighbouring keyframe, exactly, off the timeline
    /// too: the first press reads the clip's keyframes and is made when they
    /// arrive. Export is the one page that ignores it.
    #[test]
    fn alt_arrows_step_keyframes_on_every_page_but_export() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Space);
        assert!(!app.playing && !app.cut_mode);
        let landed = |a: &App| !a.videos.iter().any(|v| v.seeking || v.pending);
        app.seek_all(0.4, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::KeyframeForward);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.t == 1.0 && landed(a)), "t = {}", app.t);
        app.key(Key::KeyframeForward);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 2.0 && landed(a)), "t = {}", app.t);
        // From between keyframes, back is the one before the clock.
        app.seek_all(2.5, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::KeyframeBack);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 2.0 && landed(a)), "t = {}", app.t);
        app.key(Key::KeyframeBack);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 1.0 && landed(a)), "t = {}", app.t);
        // Both streams are on that frame.
        for v in &app.videos { assert!((v.shown_pts - 1.0).abs() < 1e-3, "shown {}", v.shown_pts); }

        // Process: the panel's transport makes the same move.
        app.activate(Action::Tool(WorkspacePage::Process));
        assert!(app.processors.open);
        app.key(Key::KeyframeForward);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 2.0), "t = {}", app.t);

        // Export: nothing moves.
        app.activate(Action::Tool(WorkspacePage::Export));
        assert!(app.export_page.open);
        app.key(Key::KeyframeForward);
        app.key(Key::KeyframeBack);
        for _ in 0..5 { app.tick(0.01, (1280.0, 800.0), 2.0); }
        assert_eq!(app.t, 2.0);

        // The timeline steps through its own model.
        app.activate(Action::Tool(WorkspacePage::Timeline));
        assert!(app.cut_mode);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.key(Key::KeyframeForward);
        assert_eq!(app.t, 3.0);
    }

    /// A container's keyframe times can sit off the player's frame grid (this
    /// is a Matroska file whose real rate drifts from its header's). The step
    /// shows the frame that holds the key and keeps the clock on the key's own
    /// time, so the next ⌥← leaves it instead of finding the same key again.
    #[test]
    fn keyframe_steps_follow_keys_that_sit_off_the_frame_grid() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Space);
        app.activate(Action::Tool(WorkspacePage::Timeline));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        let landed = |a: &App| a.queued_seek.is_none() && !a.videos.iter().any(|v| v.seeking || v.pending);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        // Keys up to a third of a frame before their frames, as that file has them.
        app.cut.as_mut().unwrap().keys = vec![0.0, 0.988, 1.9986, 2.991];
        let shows = |a: &App, t: f64, frame: f64| landed(a) && a.t == t && (a.videos[0].shown_pts - frame).abs() < 1e-3;
        for (key, want, frame) in [(Key::KeyframeForward, 0.988, 1.0), (Key::KeyframeForward, 1.9986, 2.0),
            (Key::KeyframeForward, 2.991, 3.0), (Key::KeyframeBack, 1.9986, 2.0), (Key::KeyframeBack, 0.988, 1.0)] {
            app.key(key);
            assert!(tick_until(&mut app, Duration::from_secs(5), |a| shows(a, want, frame)),
                "want {want} on frame {frame}: t = {}, shown {}", app.t, app.videos[0].shown_pts);
        }
        // A frame step leaves from the frame on screen, not from the key's time.
        app.key(Key::Right);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| landed(a) && (a.videos[0].shown_pts - 31.0 / 30.0).abs() < 1e-3),
            "shown {}", app.videos[0].shown_pts);
        app.key(Key::Left);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| landed(a) && (a.videos[0].shown_pts - 1.0).abs() < 1e-3),
            "shown {}", app.videos[0].shown_pts);
    }

    /// On the timeline the picture follows ⌥← / ⌥→, not only the playhead.
    #[test]
    fn timeline_keyframe_steps_show_the_keyframe() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Space);
        app.activate(Action::Tool(WorkspacePage::Timeline));
        assert!(app.cut_mode && !app.playing);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        let landed = |a: &App| a.queued_seek.is_none() && !a.videos.iter().any(|v| v.seeking || v.pending);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        let shows = |a: &App, t: f64| landed(a) && a.t == t && (a.videos[0].shown_pts - t).abs() < 1e-3;
        for (key, want) in [(Key::KeyframeForward, 1.0), (Key::KeyframeForward, 2.0), (Key::KeyframeForward, 3.0),
            (Key::KeyframeBack, 2.0), (Key::KeyframeBack, 1.0), (Key::KeyframeBack, 0.0)] {
            app.key(key);
            assert!(tick_until(&mut app, Duration::from_secs(5), |a| shows(a, want)),
                "want {want}: t = {}, shown {}", app.t, app.videos[0].shown_pts);
        }
        // With the pointer resting on the lanes (the hover prefetch running).
        let v = app.cut_lanes().video;
        app.cursor_moved(v.x + v.w * 0.6, v.y - 10.0);
        for _ in 0..40 { app.tick(0.01, (1280.0, 800.0), 2.0); std::thread::sleep(Duration::from_millis(10)); }
        for (key, want) in [(Key::KeyframeForward, 1.0), (Key::KeyframeForward, 2.0), (Key::KeyframeBack, 1.0)] {
            app.key(key);
            assert!(tick_until(&mut app, Duration::from_secs(5), |a| shows(a, want)),
                "hover, want {want}: t = {}, shown {}", app.t, app.videos[0].shown_pts);
        }
        // Held down: presses arrive faster than seeks land.
        for _ in 0..2 { app.key(Key::KeyframeForward); app.tick(0.01, (1280.0, 800.0), 2.0); }
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| shows(a, 3.0)),
            "burst: t = {}, shown {}", app.t, app.videos[0].shown_pts);
    }

    /// A held ⌥→ shows the keyframes it passes: a seek that lands while a
    /// newer press waits is drawn, not dropped, so footage whose landings are
    /// slower than the key repeat doesn't sit on one picture until release.
    #[test]
    fn superseded_key_steps_still_show_their_landings() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Space);
        app.activate(Action::Tool(WorkspacePage::Timeline));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        let landed = |a: &App| a.queued_seek.is_none() && !a.videos.iter().any(|v| v.seeking || v.pending);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        // Two presses with no frame drawn between: the second waits on the first.
        app.key(Key::KeyframeForward);
        app.key(Key::KeyframeForward);
        assert_eq!(app.queued_seek, Some((2.0, true)));
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.videos[0].shown_pts > 0.0));
        assert!((app.videos[0].shown_pts - 1.0).abs() < 1e-3, "the first landing is shown, got {}", app.videos[0].shown_pts);
        assert_eq!(app.t, 2.0, "the clock stays on the newest target");
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| landed(a) && (a.videos[0].shown_pts - 2.0).abs() < 1e-3));
        assert_eq!(app.t, 2.0);
        // A pointer seek still drops what it supersedes.
        app.seek_all(3.0, true);
        assert!(!app.step_seek);
    }

    /// The timeline's clip keys: B / E trim the clip under the playhead to
    /// start / end there, the clip chords move to its ends and to the next
    /// clip, and ⌘A picks every clip.
    #[test]
    fn timeline_clip_keys_trim_move_and_select() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        assert!(!app.timeline_keys());
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        assert!(app.timeline_keys());
        app.key(Key::Space);
        assert!(!app.playing);
        let landed = |a: &App| !a.videos.iter().any(|v| v.seeking || v.pending);
        // Keyframes every second over 4 s. B a little before 1 s: the clip
        // starts on that keyframe, and the playhead moves onto it.
        app.seek_all(0.9, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::Char('b'));
        assert_eq!(app.cut.as_ref().unwrap().cuts(), [(0.0, 1.0)]);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 1.0 && landed(a)), "t = {}", app.t);
        // E a little past 3 s: the clip ends there.
        app.seek_all(3.1, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::Char('e'));
        assert_eq!(app.cut.as_ref().unwrap().cuts(), [(0.0, 1.0), (3.0, 4.0)]);
        assert!(!app.cut.as_ref().unwrap().exporting(), "E no longer exports");
        // A split at 2 s makes two clips, 1–2 and 2–3.
        app.seek_all(2.0, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::Char('s'));
        app.seek_all(1.5, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::ClipEnd);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        assert!(app.t < 2.0 && app.t > 2.0 - 1.5 / 30.0, "the clip's last frame: {}", app.t);
        app.key(Key::ClipStart);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 1.0 && landed(a)), "t = {}", app.t);
        app.key(Key::NextClip);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 2.0 && landed(a)), "t = {}", app.t);
        app.key(Key::NextClip);
        for _ in 0..5 { app.tick(0.01, (1280.0, 800.0), 2.0); }
        assert_eq!(app.t, 2.0, "no clip after the last: nothing moves");
        app.key(Key::SelectAll);
        let picture: Vec<_> = app.cut_picks.iter().filter(|p| !p.2).map(|p| (p.0, p.1)).collect();
        assert_eq!(picture, [(1.0, 2.0), (2.0, 3.0)]);
        // One undo per edit: the split, E, B.
        app.key(Key::Undo); app.key(Key::Undo); app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty());
    }

    /// The hover lift on a clip eases up over a few frames and back down after
    /// the pointer leaves; the loop stays hot only while it moves.
    #[test]
    fn cut_clip_hover_lift_tweens_in_and_out() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.key(Key::Space);
        let v = app.cut_lanes().video;
        app.cursor_moved(v.x + v.w * 0.5, v.y + v.h * 0.5);
        let (g, snd) = app.cut_clip_at(app.cursor.0, app.cursor.1).expect("a clip under the pointer");
        assert!(!snd);
        let d1 = app.tick(0.03, (1280.0, 800.0), 2.0);
        let l1 = app.cut_hot_level(g.start, false);
        assert!(l1 > 0.0 && l1 < 1.0, "rising: {l1}");
        assert!(d1.animating, "the loop stays hot while the lift rises");
        for _ in 0..10 { app.tick(0.03, (1280.0, 800.0), 2.0); }
        assert_eq!(app.cut_hot_level(g.start, false), 1.0);
        assert!(!app.cut_hot_animating(), "settled: no redraws needed");
        app.mouse_down(app.cursor.0, app.cursor.1);
        for _ in 0..10 { app.tick(0.03, (1280.0, 800.0), 2.0); }
        assert_eq!(app.cut_hot_level(g.start, false), 1.0, "pressing must not fade the hovered clip");
        app.mouse_up();
        app.tick(0.03, (1280.0, 800.0), 2.0);
        assert_eq!(app.cut_hot_level(g.start, false), 1.0);
        app.cursor_moved(v.x + v.w * 0.5, v.y - 200.0);
        app.tick(0.03, (1280.0, 800.0), 2.0);
        let l2 = app.cut_hot_level(g.start, false);
        assert!(l2 > 0.0 && l2 < 1.0, "falling: {l2}");
        for _ in 0..20 { app.tick(0.03, (1280.0, 800.0), 2.0); }
        assert_eq!(app.cut_hot_level(g.start, false), 0.0);
        assert!(app.cut_hot.is_empty(), "settled zeros are dropped");
    }

    #[test]
    fn cut_mode_snaps_cuts_skips_and_undoes() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(app.cut_mode);
        // The 4 s clip has a keyframe every second (-g 30 at 30 fps).
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        assert_eq!(app.cut.as_ref().unwrap().keys.len(), 4);
        let l = app.workspace();
        // The canvas, its bar underneath, then the transport.
        let under = l.surface.button_bar.unwrap().r;
        assert_eq!(l.canvas.y + l.canvas.h, under.y);
        assert_eq!(under.y + under.h, l.transport.y);
        assert_eq!(l.transport.y + l.transport.h, l.timeline.y);
        assert_eq!(l.canvas.x + l.canvas.w, l.side.x);
        let lanes = app.cut_lanes();
        assert!(lanes.keys.y + lanes.keys.h <= l.timeline.y + l.timeline.h);

        app.key(Key::Space);
        assert!(!app.playing);
        app.seek_all(1.4, true);
        app.cut_action(CutAction::In);
        app.seek_all(1.7, true);
        app.cut_action(CutAction::Out);
        assert_eq!(app.cut.as_ref().unwrap().selection(), Some((1.0, 2.0)));
        app.key(Key::Char('x'));
        assert_eq!(app.cut.as_ref().unwrap().cuts(), [(1.0, 2.0)]);
        assert_eq!(app.cut.as_ref().unwrap().segments().len(), 3);

        // ⇧→ lands on the next keyframe, exactly.
        app.seek_all(2.2, true);
        app.key(Key::NextKeyframe);
        assert_eq!(app.t, 3.0);

        // Playing into the cut resumes at its end.
        app.seek_all(0.9, true);
        app.playing = true;
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t >= 2.0));
        assert!(app.t < 2.5, "jumped the cut rather than playing through it: {}", app.t);

        // A press on the lanes scrubs; the header's Undo button undoes.
        let v = app.cut_lanes().video;
        // The lanes are closed up over the cut, so half way along the 4 s
        // scale is 2 s of kept material: 3 s of the source.
        app.mouse_down(v.x + v.w * 0.5, v.y + 10.0);
        app.mouse_up();
        assert!((app.t - 3.0).abs() < 0.1, "{}", app.t);
        app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty());

        // Leaving and coming back keeps the model; closing the clip drops it.
        app.key(Key::Char('x'));
        // The click on the lanes picked a clip: the first Esc lets go of it.
        app.key(Key::Escape);
        assert!(app.cut_mode && app.cut_picks.is_empty());
        app.key(Key::Escape);
        assert!(!app.cut_mode && app.cut.is_some());
        app.key(Key::Close);
        assert!(app.cut.is_none());
    }

    #[test]
    fn cmd_w_closes_the_focused_clip() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.5));
        app.key(Key::Char('3'));
        app.key(Key::Close);
        assert_eq!(app.videos.len(), 2);
        assert_eq!(app.active, 1, "focus clamps to the new last slot");
        assert!(app.take_cmds().iter().any(|c| matches!(c, Cmd::VideosChanged)));
        let t0 = app.t;
        assert!(t0 > 0.4, "closing a clip must not rewind the survivors");
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > t0 + 0.3));
        let (p0, p1) = (app.videos[0].shown_pts, app.videos[1].shown_pts);
        assert!((p0 - p1).abs() < 1.5 / app.fps, "survivors drifted: {p0} vs {p1}");

        app.key(Key::Close);
        app.key(Key::Close);
        assert!(!app.ready(), "closing the last clip is the launch window");
        app.take_cmds();
        app.key(Key::Close);
        assert!(app.take_cmds().iter().any(|c| matches!(c, Cmd::CloseWindow)), "⌘W on empty closes the window");
    }

    #[test]
    fn option_drag_inserts_at_drop_boundary_including_blank_space() {
        let Some(clip) = test_clip() else { return };
        for destination in [0, 1, 3] {
            let mut app = mk_app(&clip, 3);
            app.playing = false;
            app.tick(0.0, (1280.0, 1400.0), 2.0);
            let from = app.source_rail().card(1).row;
            let x = from.x + from.w / 2.0;
            let y = if destination == 3 {
                app.source_rail().card(2).row.y + app.source_rail().rows[2].pitch + 10.0
            } else { app.source_rail().card(destination).row.y + 10.0 };
            assert!(contains(app.workspace().list, x, y));
            app.mouse_down_with_alt(x, from.y + 40.0, true);
            app.cursor_moved(x, y);
            app.mouse_released();
            assert_eq!(app.videos.len(), 4);
            assert_eq!(app.active, destination);
            assert!(app.videos[destination].linked_copy);
            assert_eq!(app.videos.iter().filter(|v| v.linked_copy).count(), 1);
        }
    }

    #[test]
    fn option_drag_duplicates_only_the_dragged_source_on_release() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.set_sources_width(280.0);
        app.playing = false;
        app.tick(0.0, (1280.0, 800.0), 2.0);
        let row = app.source_rail().card(0).row;
        let (x, y) = (row.x + row.w / 2.0, row.y + 40.0);
        app.mouse_down_with_alt(x, y, true);
        app.mouse_released();
        assert_eq!(app.videos.len(), 2, "Option-click is not a drag");
        let t = app.t;
        app.mouse_down_with_alt(x, y, true);
        app.cursor_moved(x + 10.0, y + 15.0);
        assert_eq!(app.videos.len(), 2, "no duplicate until release");
        app.mouse_released();
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.active, 0);
        assert!(app.videos[app.active].linked_copy);
        assert_eq!(app.t, t);
        assert!(!app.playing);
        app.mouse_released();
        assert_eq!(app.videos.len(), 3, "one copy per gesture");
        app.mouse_down_with_alt(x, y, true);
        app.cursor_moved(x + 10.0, y + 15.0);
        app.cursor_left();
        app.mouse_released();
        assert_eq!(app.videos.len(), 3, "leaving cancels the gesture");
    }

    #[test]
    fn close_shuts_the_focused_source_and_leaves_empty_window_open() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.key(Key::Char('2'));
        app.key(Key::Backspace);
        assert_eq!(app.videos.len(), 3, "a bare ⌫ never closes a clip");
        app.key(Key::Close);
        assert_eq!(app.videos.len(), 2);
        assert_eq!(app.active, 1);
        assert!(app.take_cmds().iter().any(|c| matches!(c, Cmd::VideosChanged)));
        app.key(Key::Close);
        app.key(Key::Close);
        assert!(!app.ready());
        app.take_cmds();
        app.key(Key::Backspace);
        assert!(!app.take_cmds().iter().any(|c| matches!(c, Cmd::Quit)));
    }

    /// The 2a transport is a real control surface, not a picture of one:
    /// its buttons act and its seek bar scrubs, from the same rects the
    /// draw uses.
    #[test]
    fn transport_buttons_and_seek_bar_are_live() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.2),
            "playback never started"
        );
        let vp = app.vp;

        // Play/pause disc toggles.
        let play = app.btn_play();
        assert!(app.playing);
        app.mouse_down(play.x + play.w / 2.0, play.y + play.h / 2.0);
        app.mouse_up();
        assert!(!app.playing, "clicking the disc should pause");

        // Next steps one frame forward and stays paused.
        let before = app.t;
        let next = app.btn_next();
        app.mouse_down(next.x + next.w / 2.0, next.y + next.h / 2.0);
        app.mouse_up();
        assert!(
            tick_until(&mut app, Duration::from_secs(5), |a| !a.videos.iter().any(|v| v.pending)),
            "step frame never arrived"
        );
        assert!(app.t > before, "next should advance: {before:.4} -> {:.4}", app.t);

        // A press on the seek track scrubs to that fraction, and never
        // starts a pan drag.
        let s = app.seek_rect(vp);
        app.mouse_down(s.x + s.w * 0.75, s.y + s.h / 2.0);
        assert!(app.scrubbing);
        assert!(app.drag.is_none(), "a seek press must not also pan");
        let want = 0.75 * (app.wrap - 0.05);
        assert!(
            (app.t - want).abs() < 0.2,
            "seek should land at ~75%: wanted {want:.3}, got {:.3}",
            app.t
        );
        app.mouse_up();
        assert!(!app.scrubbing);

        // A press on open frame still pans.
        app.mouse_down(vp.0 / 2.0, vp.1 / 2.0);
        assert!(app.drag.is_some());
    }

    /// Photo-style pinch: the content point under the pointer must stay
    /// under it across zooms, every video shares the transform, and Z
    /// resets.
    #[test]
    fn pinch_zooms_around_the_pointer_and_z_resets() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let _ = app.tick(0.0, (1280.0, 800.0), 2.0);
        app.cursor_moved(900.0, 300.0);
        let r0 = app.content_rect(0);
        let u0 = ((900.0 - r0.x) / r0.w, (300.0 - r0.y) / r0.h);
        app.pinch(0.5);
        app.pinch(0.5);
        assert!(app.zoom > 1.5, "zoom {}", app.zoom);
        let r1 = app.content_rect(0);
        let u1 = ((900.0 - r1.x) / r1.w, (300.0 - r1.y) / r1.h);
        assert!(
            (u0.0 - u1.0).abs() < 0.01 && (u0.1 - u1.1).abs() < 0.01,
            "content moved under the pointer: {u0:?} -> {u1:?}"
        );
        // Same-dims videos land on identical rects — position stays synced.
        let (ra, rb) = (app.content_rect(0), app.content_rect(1));
        assert!((ra.x - rb.x).abs() < 1e-3 && (ra.y - rb.y).abs() < 1e-3);
        app.key(Key::Char('z'));
        assert!((app.zoom - 1.0).abs() < 1e-6);
        assert_eq!(app.center, (0.5, 0.5));
    }

    /// ⌘0 shows the focused video one video pixel per physical pixel, in
    /// the plain view, the timeline and the Process page alike.
    #[test]
    fn cmd_zero_shows_original_size_in_every_video_view() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let native = app.videos[0].info.width as f32;
        let scale = 2.0;
        let check = |app: &mut App, what: &str| {
            let _ = app.tick(0.0, (1280.0, 800.0), scale);
            app.key(Key::ActualSize);
            let _ = app.tick(0.0, (1280.0, 800.0), scale);
            let w = app.content_rect(app.active).w * scale;
            assert!((w - native).abs() < 0.5, "{what}: {w} physical px for a {native}px video");
            app.key(Key::Char('z'));
        };
        check(&mut app, "sources");
        app.key(Key::Char('t'));
        assert!(app.cut_mode);
        check(&mut app, "timeline");
    }

    /// `[`/`]` scale how fast the master clock runs; Backspace resets.
    #[test]
    fn speed_scales_the_master_clock() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.2),
            "playback never started"
        );
        app.key(Key::Char(']'));
        app.key(Key::Char(']'));
        assert!((app.speed - 1.5625).abs() < 1e-9);
        let t0 = app.t;
        for _ in 0..10 {
            let _ = app.tick(0.010, (1280.0, 800.0), 2.0);
        }
        let advanced = app.t - t0;
        assert!(
            (advanced - 0.10 * 1.5625).abs() < 1e-6,
            "clock should run at 1.5625×: advanced {advanced:.5}"
        );
        app.key(Key::Char('m'));
        app.key(Key::Char('\\'));
        assert!((app.speed - 1.0).abs() < 1e-9);
        assert_eq!(app.videos.len(), 2, "mask mode retains speed reset");
    }

    /// The `GLOBAL` rows of `crate::shortcuts`, checked against what the
    /// keys do on Sources, Timeline and Process.
    #[test]
    fn shared_keys_mean_the_same_on_every_page() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.started), "playback never started");
        for page in [WorkspacePage::Sources, WorkspacePage::Timeline, WorkspacePage::Process] {
            app.select_workspace_mode(page);
            let _ = app.tick(0.0, (1280.0, 800.0), 2.0);
            assert_eq!(app.workspace_mode(), page);
            let playing = app.playing;
            app.key(Key::Space);
            assert_eq!(app.playing, !playing, "Space plays / pauses on {page:?}");
            app.key(Key::Space);
            app.key(Key::Char(']'));
            assert!(app.speed > 1.0, "] is faster on {page:?}");
            app.key(Key::Char('\\'));
            assert!((app.speed - 1.0).abs() < 1e-9, "\\ resets speed on {page:?}");
            app.key(Key::Backspace);
            assert_eq!(app.videos.len(), 2, "⌫ closes nothing on {page:?}");
            app.key(Key::Char('?'));
            assert!(app.shortcut_sheet, "? shows the sheet on {page:?}");
            let mut items = Vec::new();
            app.draw_shortcut_sheet(&mut items, (1280.0, 800.0));
            assert!(items.iter().any(|i| matches!(i, Item::Text(t) if t.text == "Play / pause")));
            app.key(Key::Escape);
            assert!(!app.shortcut_sheet);
            assert_eq!(app.workspace_mode(), page, "the Esc that closes the sheet does nothing else");
        }
        // The arrows step a frame on Sources too (they used to seek a second).
        app.select_workspace_mode(WorkspacePage::Sources);
        app.playing = false;
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.videos.iter().all(|v| v.delivered)));
        let t = app.t;
        app.key(Key::Right);
        assert!(app.t > t && app.t - t < 1.5 / app.fps, "→ steps one frame: {t} → {}", app.t);
    }

    #[test]
    fn b_follows_a_until_pinned_and_the_pin_survives_a_focus_change() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.key(Key::Char('1'));
        assert_eq!(app.b_index(), 1, "B is the clip after A by default");
        app.key(Key::SetB('3'));
        assert_eq!(app.b_index(), 2);
        app.key(Key::Char('2'));
        assert_eq!(app.b_index(), 2, "the pin holds while A moves");
        app.key(Key::SetB('3'));
        assert_eq!(app.b_index(), 2, "unpinned: B follows A again (2 → 3)");
        app.key(Key::Char('3'));
        assert_eq!(app.b_index(), 0, "and wraps");
    }

    #[test]
    fn closing_a_clip_keeps_other_edits_and_undo_reopens_it() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        // A timeline edit on clip 3.
        app.key(Key::Char('3'));
        app.set_cut_mode(true);
        assert_eq!(app.cut_video, 2);
        app.set_cut_mode(false);
        let path = app.cut.as_ref().unwrap().path.clone();
        // Closing clip 1 keeps clip 3's edit, now in slot 2.
        app.key(Key::Char('1'));
        app.key(Key::Close);
        assert_eq!(app.videos.len(), 2);
        assert_eq!(app.cut_video, 1);
        assert_eq!(app.cut.as_ref().unwrap().path, path);
        assert!(app.edit_history().undo, "Edit > Undo offers the reopen");
        // ⌘Z reopens it in its slot; the edit follows clip 3 back up.
        let spatial = app.closed.last().unwrap().spatial_id;
        app.key(Key::Undo);
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.active, 0);
        assert_eq!(app.videos[0].spatial_id, spatial);
        assert_eq!(app.cut_video, 2);
        // Closing clip 3 takes its edit along, and undo brings both back.
        app.key(Key::Char('3'));
        app.key(Key::Close);
        assert!(app.cut.is_none());
        app.key(Key::Undo);
        assert_eq!(app.cut_video, 2);
        assert!(app.cut.is_some());
        // Undo also works from the empty window.
        for _ in 0..3 { app.key(Key::Close); }
        assert!(!app.ready());
        app.key(Key::Undo);
        assert!(app.ready());
        assert!(!app.edit_history().undo || !app.closed.is_empty());
    }

    /// Pause, framestep forward twice and back once: the master clock must
    /// land one frame period over from where it started, adopted from the
    /// decoder's true pts (not accumulated float targets).
    #[test]
    fn framestep_moves_one_frame_and_adopts_true_pts() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.2),
            "playback never started"
        );
        app.key(Key::Space); // pause
        assert!(!app.playing);
        assert!(
            tick_until(&mut app, Duration::from_secs(5), |a| !a.videos.iter().any(|v| v.pending)),
            "streams never settled after pause"
        );
        let t0 = app.t;
        let d = 1.0 / 30.0;
        for _ in 0..2 {
            app.key(Key::Char('.'));
            assert!(
                tick_until(&mut app, Duration::from_secs(5), |a| !a
                    .videos
                    .iter()
                    .any(|v| v.pending)),
                "step frame never arrived"
            );
        }
        assert!(
            (app.t - (t0 + 2.0 * d)).abs() < d * 0.6,
            "two steps should advance ~2 frames: t0 {t0:.4} → {:.4}",
            app.t
        );
        app.key(Key::Char(','));
        assert!(
            tick_until(&mut app, Duration::from_secs(5), |a| !a.videos.iter().any(|v| v.pending)),
            "back-step frame never arrived"
        );
        assert!(
            (app.t - (t0 + d)).abs() < d * 0.6,
            "back-step should return to ~1 frame past t0: t0 {t0:.4} → {:.4}",
            app.t
        );
        // Both streams show the same frame after stepping.
        let (a, b) = (app.videos[0].shown_pts, app.videos[1].shown_pts);
        assert!((a - b).abs() < d * 0.5, "steps desynced the streams: {a:.4} vs {b:.4}");
    }

}
