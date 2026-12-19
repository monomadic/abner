//! abner — video comparison and editing workspace.
//!
//! Plays two or more videos in frame-locked sync and flips/blends/diffs
//! between them. The window loop carries switchblade's learnings: idle
//! throttling with a min-frame floor, the occlusion guard (an occluded
//! surface never presents, so a Poll loop would peg a core), worker wakes
//! coalesced into single redraws, and the fake-fullscreen +
//! window-shadow trick for macOS Tahoe's contour line.

mod processor_cli;
mod processor_gui;
mod processing_source;
mod resample;
mod processor_presets;
mod dropdown;
mod export_page;
mod encode_recovery;
mod pipeline;
mod package;
mod text_edit;
mod app;
mod canvas;
mod config;
mod cut;
mod smart;
mod mask;
mod watermark;
mod spatial;
mod open;
mod fc;
mod grid;
mod job;
mod player;
#[cfg(test)]
mod native_decode_tests;
mod probe;
mod media_metadata;
mod media_packets;
mod front_index;
mod media_io;
mod animated_webp;
mod recent;
mod workspace_theme;
mod render;
mod render_log;
mod schedule;
mod shortcuts;
mod text;
mod waker;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as WinitKey, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::{CursorIcon, Window, WindowId};

use app::{App, Cmd, Key, Video};
use player::Player;
use render::Gpu;
use text::TextCtx;

const USAGE: &str = "\
abner — video comparison and editing workspace

usage: abner [--config <file.toml>] [--no-video-splash] [--duplicate] [--no-sources] [--sources-width <px>] [--no-inspector] [--no-detail] [--mask] [--crop [x,y,w,h]] [--cut [in,out]] [--view <overlay|sbs|delta|split|checker|blend>] [<video-a> [<video-b> [more...]]]

Run with no arguments (or launched from the .app bundle) to open the
launch window, then drag clips onto it: one drop fills slot 1 and plays
on its own, two fill 1 and 2, more add 3, 4… Dropping or opening files
from Finder keeps existing sources loaded and switches to the first new clip.
A single path on the command line loads slot 1 the same way.
Any arguments skip the animated splash; video paths play directly.
Use --no-video-splash alone for just the centered logo and drag clips onto it.

config: abner.default.toml (built in) overlaid by the first of
  --config <file>, ./abner.toml, ~/.config/abner/abner.toml,
  ~/.config/abner.toml — set only the keys you change. A config error
  stops startup.

processor previews:
  --processor ID                    open the runtime settings and preview panel
  --processor-settings JSON         optional initial settings object
  --processor-render                render the current frame on open (captures)
  --processor-mask                  open the processor's mask editor (captures)
  --processor-autodetect            the mask editor on its Autodetect setup;
  --processor-autodetect-run        the same, with Detect pressed (captures)
  --processor-mask-ask              the same, with a stroke painted and the
                                    unapplied-changes question up (captures)
  --export-review                   open the write method dialog without writing
  --export                          open the minimal Export workspace
  --export-run OUT                  open it and export to OUT (.mp4/.mov/.mkv/.webp,
                                    must not exist) at once, with the
                                    --processor chain and default settings
  --process                         open the Process workspace
  --add-processor                   open the Add Processor dialog
  --restore-pipeline                restore the first clip's recorded pipeline onto its original,
                                    as File > Restore Original Pipeline… does
  --reuse-window                    receive subsequent Finder opens in this window
  --new-window                      open subsequent Finder selections in separate windows

composition probes (no window):
  --list-processors                  list registered descriptors and settings
  --check-processor ID SETTINGS_JSON  process four synthetic frames

pipelines (no window; MKV exports record theirs, see docs/PIPELINES.md):
  pipeline show FILE [--flat]        print what a media file or .abner-pipeline holds
  pipeline save MEDIA [OUT]          write it out as a standalone .abner-pipeline
  pipeline find FILE DIR... [--verify]  find the original under DIRs by hash
  pipeline check FILE                what would differ running it here
  pipeline package FILE [OUT]        pipeline + original + mask PNGs as one .abner-package
  pipeline unpack PKG [DIR]          unpack a package's original and print its path

capture flags:
  --crop [x,y,w,h]                  open the crop marquee (image pixels)
  --cut [in,out]                    open the focused clip on the timeline
  --frame-detail / --frame-changes  open at maximum frame detail
  --timeline-frames                 Timeline shows frame numbers

Keys follow, page by page (`?` in the app shows the same table).
";

/// Start the host with `registry` (empty in the shipped binary) plus the
/// processors in the plugin libraries it finds.
pub fn run(mut registry: abner_processor_api::Registry) -> anyhow::Result<()> {
    // Plugin libraries join the registry (docs/DYLIB-PLUGINS.md).
    // Debug builds reload them when they change; ABNER_PLUGIN_RELOAD overrides.
    let mut plugin_libraries = abner_dylib_plugins::Loader::from_env(cfg!(debug_assertions));
    plugin_libraries.load(&mut registry);
    if processor_cli::handle(&registry)? { return Ok(()); }
    if pipeline::cli(&registry)? { return Ok(()); }
    env_logger::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let video_splash = args.is_empty();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        print!("{}", shortcuts::help_text());
        return Ok(());
    }
    let mut mode: Option<app::Mode> = None;
    let mut config_path: Option<PathBuf> = None;
    let mut reuse_window = None;
    let mut mask_mode = false;
    let mut processor = None;
    let mut process_workspace = false;
    let mut export_review = false;
    let mut export_workspace = false;
    let mut export_run: Option<PathBuf> = None;
    let mut processor_settings = serde_json::json!({});
    let mut processor_render = false;
    let mut processor_mask = false;
    let mut processor_mask_ask = false;
    let mut processor_autodetect = 0u8;
    let mut add_processor = false;
    // The Sources sidebar hidden, as the header toggle leaves it: for captures.
    let mut no_sources = false;
    let mut sources_width: Option<f32> = None;
    let mut no_inspector = false;
    let mut no_detail = false;
    let mut cut: Option<Vec<f64>> = None;
    let mut crop: Option<Option<[f32; 4]>> = None;
    let mut duplicate = false;
    let mut timeline_frames = false;
    let mut frame_detail = None;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut restore_pipeline = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--reuse-window" { reuse_window = Some(true); }
        else if a == "--restore-pipeline" { restore_pipeline = true; }
        else if a == "--new-window" { reuse_window = Some(false); }
        else if a == "--export-review" { export_review=true; }
        else if a == "--export" { export_workspace=true; }
        else if a == "--export-run" {
            let out = it.next().ok_or_else(|| anyhow::anyhow!("--export-run needs an output path"))?;
            export_run = Some(std::path::absolute(out)?);
        }
        else if a == "--add-processor" { add_processor = true; process_workspace = true; }
        else if a == "--process" {
            process_workspace = true;
        } else if a == "--processor" {
            processor = Some(
                it.next()
                    .ok_or_else(|| anyhow::anyhow!("--processor needs a registered ID"))?
                    .clone(),
            );
        } else if a == "--processor-render" {
            processor_render = true;
        } else if a == "--processor-mask" || a == "--processor-mask-ask" {
            processor_mask = true;
            processor_mask_ask = a == "--processor-mask-ask";
        } else if a == "--processor-autodetect" || a == "--processor-autodetect-run" {
            processor_mask = true;
            processor_autodetect = if a == "--processor-autodetect" { 1 } else { 2 };
        } else if a == "--processor-settings" {
            processor_settings = serde_json::from_str(
                it.next()
                    .ok_or_else(|| anyhow::anyhow!("--processor-settings needs JSON"))?,
            )?;
        } else if a == "--view" {
            let v = it.next().and_then(|v| app::Mode::parse(v));
            match v {
                Some(m) => mode = Some(m),
                None => {
                    eprintln!("--view needs one of: overlay sbs delta split checker blend");
                    std::process::exit(2);
                }
            }
        } else if a == "--config" || a.starts_with("--config=") {
            let v = match a.strip_prefix("--config=") {
                Some(v) => Some(v.to_string()),
                None => it.next().cloned(),
            };
            match v.filter(|v| !v.is_empty()) {
                Some(v) => config_path = Some(PathBuf::from(v)),
                None => {
                    eprintln!("--config needs a path to a .toml file");
                    std::process::exit(2);
                }
            }
        } else if a == "--no-video-splash" {
            // Any arguments already disable the splash, including this flag alone.
        } else if a == "--frame-detail" || a == "--frame-changes" {
            frame_detail = Some(a == "--frame-changes");
        } else if a == "--timeline-frames" {
            timeline_frames = true;
        } else if a == "--duplicate" {
            duplicate = true;
        } else if a == "--sources-width" {
            sources_width = Some(it.next().ok_or_else(|| anyhow::anyhow!("--sources-width needs a width"))?.parse()?);
        } else if a == "--no-sources" {
            no_sources = true;
        } else if a == "--no-inspector" {
            no_inspector = true;
        } else if a == "--no-detail" {
            no_detail = true;
        } else if a == "--mask" {
            mask_mode = true;
        } else if a == "--cut" {
            // The timeline, optionally with ranges in seconds: every
            // in,out pair but the last is cut, the last is the selection.
            cut = Some(it.clone().next().and_then(|v| parse_times(v)).inspect(|_| {
                it.next();
            }).unwrap_or_default());
        } else if a == "--crop" {
            // The marquee, optionally at an explicit image-pixel rect.
            // Bare `--crop` starts on the whole frame, as C does.
            crop = Some(it.clone().next().and_then(|v| parse_rect(v)).inspect(|_| {
                it.next();
            }));
        } else if !a.starts_with('-') {
            paths.push(PathBuf::from(a));
        }
    }
    // Before anything else touches the disk or opens a window: a broken
    // config refuses to start, naming the file and the key.
    let mut config = match config::Config::load(config_path.as_deref()) {
        Ok((c, used)) => {
            if let Some(p) = used { log::info!("config {}", p.display()); }
            c
        }
        Err(e) => {
            eprintln!("abner: {e:#}");
            std::process::exit(2);
        }
    };
    if let Some(m) = mode { config.playback.view = m; }
    if let Some(reuse) = reuse_window { config.window.reuse_window = reuse; }
    // Zero paths (bundle double-click / bare `abner`) opens the launch
    // window; one path fills slot A and plays alone — the same state a
    // single dropped file produces.
    let mut videos = Vec::new();
    let cache_bytes = config.frame_cache_bytes();
    // `.abner-pipeline` files restore once the window's runner exists.
    let (documents, paths): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter()
        .partition(|p| pipeline::is_pipeline_file(p) || package::is_package_file(p));
    for p in &unique_paths(paths) {
        videos.push(load_video(p, cache_bytes)?);
    }

    let event_loop = EventLoop::<Option<WindowId>>::with_user_event().build()?;
    // NSApp exists once the event loop is built; give it our icon before
    // the window (and therefore the Dock tile) appears.
    set_app_icon();
    event_loop.set_control_flow(ControlFlow::Poll);
    // Open With / Finder double-click: LaunchServices delivers those as an
    // Apple Event to the application delegate, never argv. Grafted onto
    // winit's delegate now, before the run loop starts, because AppKit
    // checks for the handler at finishLaunching (see open.rs).
    let proxy = event_loop.create_proxy();
    let open_proxy = proxy.clone();
    open::install(Arc::new(move || { let _ = open_proxy.send_event(None); }));

    // Clips named on the command line count as opened, like a drop: the
    // set is one recent entry.
    recent::record(videos.iter().map(|v| v.info.path.as_path()));

    let mut app = App::new(videos, &config);
    if duplicate {
        app.duplicate_sources();
    }
    let registry = Arc::new(std::sync::Mutex::new(registry));
    plugin_libraries.watch(registry.clone(), std::time::Duration::from_secs(1));
    app.set_shared_processors(registry.clone());
    if process_workspace {
        app.select_workspace_mode(app::WorkspacePage::Process);
    }
    if let Some(id) = processor {
        app.start_processor(&id, processor_settings)
            .map_err(anyhow::Error::msg)?;
        if processor_render { app.render_processor_frame(); }
        if processor_mask { app.open_processor_mask(processor_mask_ask, processor_autodetect); }
    }
    if add_processor { app.open_processor_picker(); }
    if export_workspace || export_run.is_some() { app.select_workspace_mode(app::WorkspacePage::Export); }
    // The same press as the page's Export button, to a file named up front:
    // the processor chain set up above, the whole clip, the page's default
    // codec settings, the container from OUT's extension.
    if export_review && export_run.is_none() { app.menu(open::MenuAction::Export); }
    if let Some(out) = export_run {
        app.set_export_destination(out).map_err(anyhow::Error::msg)?;
        app.start_pipeline_export();
    }
    app.set_recent(recent::load());
    app.set_video_splash(video_splash);
    if let Some(path) = video_splash.then(backdrop_path).flatten() {
        match probe::probe(&path) {
            Ok(info) => app.set_backdrop(info),
            Err(e) => log::warn!("launch backdrop {}: {e}", path.display()),
        }
    }

    let mut runner = Runner::new(1, app, &config);
    // One file opens on the timeline; --mask / --crop below take it back to
    // their own tool, and two or more files stay in Sources.
    runner.app.set_cut_default(true);
    if no_sources { runner.app.set_sources_visible(false); }
    if let Some(w) = sources_width { runner.app.set_sources_width(w); }
    if no_inspector { runner.app.set_inspector_visible(false); }
    if no_detail { runner.app.set_detail_visible(false); }
    if mask_mode { runner.app.key(Key::Char('m')); }
    if let Some(ranges) = cut { runner.app.start_cut(ranges); }
    if timeline_frames { runner.app.key(Key::Char('`')); }
    if let Some(changes) = frame_detail { runner.app.start_frame_detail(changes); }
    if let Some(rect) = crop { runner.app.start_crop(rect); }
    if !documents.is_empty() { runner.files_dropped(documents, false); }
    // The first clip's recorded pipeline, as File > Restore Original Pipeline… would.
    if restore_pipeline {
        let first = runner.app.videos.first().map(|v| v.info.path.clone());
        match first.as_deref().map(pipeline::read_embedded) {
            Some(Ok(Some(doc))) => runner.restore_pipeline(doc, first),
            Some(Err(e)) => anyhow::bail!("--restore-pipeline: {e:#}"),
            _ => anyhow::bail!("--restore-pipeline: the first clip carries no Abner pipeline"),
        }
    }
    let mut desktop = Desktop { windows: vec![runner], active: 1, next_owner: 2, config, registry, proxy };
    event_loop.run_app(&mut desktop)?;
    Ok(())
}

/// Probe one path and start its decoder. The probe is a synchronous
/// Filmcraft metadata read under a deadline, which is what
/// makes it safe to call straight from the event loop on a drop: a file
/// on a dead mount fails in bounded time instead of hanging the window.
/// `in,out[,in,out…]` in seconds, for `--cut`.
fn parse_times(s: &str) -> Option<Vec<f64>> {
    let v: Vec<f64> = s.split(',').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    (v.len() >= 2 && v.len().is_multiple_of(2) && v.iter().all(|t| t.is_finite() && *t >= 0.0)).then_some(v)
}

/// `x,y,w,h` in image pixels, for `--crop`.
fn parse_rect(s: &str) -> Option<[f32; 4]> {
    let mut it = s.split(',').map(|v| v.trim().parse::<f32>());
    let rect = [it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?];
    it.next().is_none().then_some(rect)
}

fn load_video(path: &Path, cache_bytes: usize) -> anyhow::Result<Video> {
    let info = probe::probe(path)?;
    log::info!(
        "{}: {}x{} {} {:.3}fps",
        path.display(),
        info.width,
        info.height,
        info.codec,
        info.fps
    );
    let player = Player::spawn(
        path,
        info.width,
        info.height,
        probe::vt_accel(&info.codec),
        info.rotation,
        cache_bytes,
    )
    .ok_or_else(|| anyhow::anyhow!("failed to start decoder for {}", path.display()))?;
    Ok(Video { spatial_id:crate::spatial::next_source_id(), input_crop: None, linked_copy: false, info, player, shown_pts: 0.0, delivered: false, pending: false, seeking: false, stale: false, seek_sent: std::time::Instant::now(), last_frame: None })
}

/// The launch window's floor video: `Contents/Resources/background.mp4`
/// in the bundle (build-app.sh copies it there), else the asset in the
/// source tree for a bare `cargo run`. None leaves the still plate.
fn backdrop_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundled = exe.parent()?.parent()?.join("Resources/background.mp4");
    if bundled.is_file() {
        return Some(bundled);
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/banner/background-02-loop.mp4");
    dev.is_file().then_some(dev)
}

fn title_for(videos: &[Video]) -> String {
    if videos.is_empty() {
        return "abner".to_string();
    }
    let names: Vec<String> = videos
        .iter()
        .map(|v| {
            v.info.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()
        })
        .collect();
    format!("abner — {}", names.join(" vs "))
}

/// winit queues input, so NSApp.currentEvent is not reliably the mouse event
/// by the time it reaches Runner. Track the gesture using the system interval.
#[derive(Default)]
struct HeaderClick(Option<(Instant, (f32, f32))>);
impl HeaderClick {
    fn press(&mut self, now: Instant, point: (f32, f32), interval: std::time::Duration) -> bool {
        let double = self.0.is_some_and(|(last, p)| now.duration_since(last) <= interval
            && (point.0 - p.0).abs() <= 4.0 && (point.1 - p.1).abs() <= 4.0);
        self.0 = if double { None } else { Some((now, point)) };
        double
    }
    fn moved(&mut self, point: (f32, f32)) {
        if self.0.is_some_and(|(_, p)| (point.0 - p.0).abs() > 4.0 || (point.1 - p.1).abs() > 4.0) {
            self.0 = None;
        }
    }
}

#[cfg(target_os = "macos")]
fn titlebar_double_click(w: &Window) {
    use winit::platform::macos::WindowExtMacOS;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if w.simple_fullscreen() || w.fullscreen().is_some() { return; }
    let Ok(handle) = w.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    unsafe extern "C" { fn ab_titlebar_double_click(view: *mut std::ffi::c_void); }
    unsafe { ab_titlebar_double_click(h.ns_view.as_ptr()); }
}
#[cfg(not(target_os = "macos"))]
fn titlebar_double_click(w: &Window) { w.set_maximized(!w.is_maximized()); }

/// The native transparent titlebar sits above our GPU-drawn buttons. Give
/// those exact regions a native input view so AppKit cannot consume them as
/// titlebar gestures before winit receives the click.
fn update_native_header_controls(w: &Window, app: &App) {
    #[cfg(target_os = "macos")]
    {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(handle) = w.window_handle() else { return };
        let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
        let rects: Vec<[f64; 4]> = app.native_header_controls().iter()
            .map(|r| [r.x as f64, r.y as f64, r.w as f64, r.h as f64]).collect();
        unsafe extern "C" { fn ab_set_header_controls(view: *mut std::ffi::c_void, rects: *const f64, count: usize); }
        unsafe { ab_set_header_controls(h.ns_view.as_ptr(), rects.as_ptr().cast(), rects.len()); }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (w, app);
}

fn titlebar_click_interval() -> std::time::Duration {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" { fn ab_double_click_interval() -> f64; }
        std::time::Duration::from_secs_f64(unsafe { ab_double_click_interval() })
    }
    #[cfg(not(target_os = "macos"))]
    { std::time::Duration::from_millis(500) }
}

fn timeline_chord(key: &WinitKey, mods: ModifiersState) -> Option<Key> {
    let command = mods == ModifiersState::SUPER;
    let control = mods == ModifiersState::CONTROL;
    match key {
        WinitKey::Named(NamedKey::ArrowLeft) if command => Some(Key::ClipStart),
        WinitKey::Named(NamedKey::ArrowRight) if command => Some(Key::ClipEnd),
        WinitKey::Character(s) if command && s.eq_ignore_ascii_case("a") => Some(Key::SelectAll),
        WinitKey::Character(s) if control => match s.to_ascii_lowercase().as_str() {
            "a" | "b" => Some(Key::ClipStart),
            "e" => Some(Key::ClipEnd),
            "w" => Some(Key::NextClip),
            _ => None,
        },
        _ => None,
    }
}

struct Runner {
    owner: u64,
    closing: bool,
    header_click: HeaderClick,
    app: App,
    title: String,
    /// Initial window size in logical points (config `window`).
    window_size: (f64, f64),
    /// Handed to every player, including ones spawned by a drop, so a
    /// frame arriving while the loop idles still wakes it.
    notify: player::Notify,
    waker: waker::Waker,
    /// Files dropped this loop turn. winit reports one `DroppedFile` per
    /// file with NO end-of-batch event, so they collect here and flush as
    /// one gesture in `about_to_wait` — switchblade's `FilesDropped`
    /// path. Without the batch, dropping two clips at once would land as
    /// two separate one-file loads.
    dropped: Vec<PathBuf>,
    pending_recent: Option<Vec<PathBuf>>,
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
    last_frame: Instant,
    cursor: (f32, f32),
    mods: ModifiersState,
    animating: bool,
    redraw_at: Option<Instant>,
    occluded: bool,
    /// The window is the key window. Backgrounded, the clock is held and the
    /// loop idles like a paused one: a Poll loop that is presenting 4K
    /// frames answers the OS slowly when it is cmd-tabbed back to.
    focused: bool,
    /// What the last settled frame put on screen, so an idle beat that
    /// rebuilds the same picture skips the GPU entirely (`PresentGate`).
    present_gate: schedule::PresentGate<Look>,
}

/// Everything in a frame that decides the picture, apart from texture
/// uploads (which present on their own account). Two equal `Look`s draw
/// the same pixels, so the second needn't be presented.
#[derive(PartialEq)]
struct Look {
    items: Vec<render::Item>,
    clear: [f32; 4],
    badge_pointer: Option<(f32, f32)>,
    viewport: (f32, f32),
    scale: f32,
}

impl Look {
    fn of(desc: &render::FrameDesc, viewport: (f32, f32), scale: f32) -> Self {
        Self { items: desc.items.clone(), clear: desc.clear, badge_pointer: desc.badge_pointer, viewport, scale }
    }
}

impl Runner {
    fn new(owner: u64, mut app: App, config: &config::Config) -> Self {
        let waker = waker::Waker::new();
        let worker_waker = waker.clone();
        let notify: player::Notify = Arc::new(move || worker_waker.wake());
        for video in &app.videos { video.player.set_notify(notify.clone()); }
        app.set_wake(notify.clone());
        let title = title_for(&app.videos);
        Self {
            owner,
            closing: false,
            app,
            title,
            window_size: (config.window.width, config.window.height),
            notify,
            waker,
            dropped: Vec::new(),
            pending_recent: None,
            window: None,
            gpu: None,
            last_frame: Instant::now(),
            cursor: (0.0, 0.0),
            mods: ModifiersState::empty(),
            animating: true,
            redraw_at: None,
            occluded: false,
            focused: true,
            present_gate: schedule::PresentGate::default(),
            header_click: HeaderClick::default(),
        }
    }

    fn scale(&self) -> f64 {
        self.window.as_ref().map_or(1.0, |w| w.scale_factor())
    }

    /// One drop gesture, flushed whole from `about_to_wait`.
    ///
    /// Each path is probed and spawned right here — a bad file (a folder,
    /// a PDF, a clip on a vanished mount) is logged and skipped rather
    /// than taken as a reason to fail the app, because a drop is a guess
    /// by definition. Survivors fill the next free slots, retaining existing
    /// sources and selecting the first arrival.
    /// The GPU's per-video textures are indexed by video slot, so they
    /// follow the app's list; unchanged slots keep their texture (see
    /// `set_video_dims`), so an append never blanks what is on screen.
    fn sync_videos(&mut self) {
        for v in &self.app.videos { v.player.set_notify(self.notify.clone()); }
        let dims: Vec<(u32, u32)> =
            self.app.videos.iter().map(|v| (v.player.w, v.player.h)).collect();
        if let Some(gpu) = &mut self.gpu {
            gpu.set_video_dims(&dims);
        }
        self.title = title_for(&self.app.videos);
        if let Some(w) = &self.window {
            w.set_title(&self.title);
        }
    }

    /// Where the pointer is in the window, in logical px from the top left,
    /// read from AppKit: winit reports no cursor position during a file drag
    /// from another app.
    fn drop_point(&self) -> Option<(f32, f32)> {
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSView;
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let w = self.window.as_ref()?;
            let handle = w.window_handle().ok()?;
            let RawWindowHandle::AppKit(h) = handle.as_raw() else { return None };
            let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
            let window = view.window()?;
            let p = view.convertPoint_fromView(unsafe { window.mouseLocationOutsideOfEventStream() }, None);
            let y = if view.isFlipped() { p.y } else { view.bounds().size.height - p.y };
            Some((p.x as f32, y as f32))
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn recover_encodes(&mut self) -> anyhow::Result<()> {
        'jobs: for (record, mut recipe) in encode_recovery::pending()? {
            let mut choose_output = match open::recover_encode(&recipe.source, &recipe.dest, record.finished_movie(&recipe.source).is_some()) {
                open::RecoveryChoice::Later => continue,
                open::RecoveryChoice::Discard => { record.remove(); continue; }
                open::RecoveryChoice::ChooseOutput => true,
                open::RecoveryChoice::Restart => false,
            };
            let info = loop {
                if recipe.source.is_file() {
                    match probe::probe(&recipe.source) {
                        Ok(info) => break info,
                        Err(e) => log::warn!("Could not open recovery source {}: {e}", recipe.source.display()),
                    }
                }
                let Some(path) = open::locate_encode_source(&recipe.source) else { continue 'jobs };
                recipe.source = path;
            };
            while choose_output || recipe.dest.exists() || !recipe.dest.parent().is_some_and(|p| p.is_dir()) {
                let name = recipe.dest.file_name().unwrap_or_default().to_string_lossy();
                let Some(mut path) = open::recovery_destination(&name, recipe.source.parent()) else { continue 'jobs };
                if let Some(ext) = recipe.dest.extension() { path.set_extension(ext); }
                recipe.dest = path;
                choose_output = false;
            }
            if self.app.videos.is_empty() { self.files_dropped(vec![recipe.source.clone()], false); }
            if !self.app.videos.is_empty() { self.app.select_workspace_mode(app::WorkspacePage::Export); }
            if let Err(e) = self.app.recover_encode(info, recipe, &record) {
                self.app.alert(format!("Could not restart encode: {e:#}"));
            }
        }
        Ok(())
    }

    /// Put a recorded pipeline back on its original: flatten the lineage
    /// where it composes, find the original (by name and hash beside `from`
    /// and where it was; else ask), open it, restore, and list what differs.
    fn restore_pipeline(&mut self, doc: pipeline::Document, from: Option<PathBuf>) {
        let (doc, reason) = doc.flatten_or_last();
        let mut notes = Vec::new();
        if let Some(reason) = reason {
            notes.push(format!("Only the last step was restored, onto {}: {reason}", doc.source.name));
        }
        let near: Vec<&Path> = from.as_deref().and_then(Path::parent).into_iter().collect();
        let path = match doc.source.locate(&near) {
            Some(path) => path,
            None => {
                let Some(path) = open::locate_encode_source(&doc.source.path) else {
                    self.app.notify(format!("Restore cancelled: {} not found", doc.source.name));
                    return;
                };
                if !doc.source.matches(&path) {
                    notes.push(format!("{} is not the original {} (size or hash differ); the pipeline was restored onto it anyway",
                        path.file_name().unwrap_or_default().to_string_lossy(), doc.source.name));
                }
                path
            }
        };
        if self.app.slot_of(&path).is_none() { self.files_dropped(vec![path.clone()], false); }
        let Some(slot) = self.app.slot_of(&path) else {
            self.app.alert(format!("Could not open {}", path.display()));
            return;
        };
        notes.extend(self.app.apply_pipeline(slot, &doc));
        self.sync_videos();
        if !notes.is_empty() { open::show_warnings("The pipeline was restored with differences", &notes); }
        self.animating = true;
        if let Some(w) = &self.window { w.request_redraw(); }
    }

    fn files_dropped(&mut self, paths: Vec<PathBuf>, replace: bool) {
        // A pipeline file restores its pipeline instead of opening as a clip.
        let (documents, paths): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter()
            .partition(|p| pipeline::is_pipeline_file(p) || package::is_package_file(p));
        for p in documents {
            // A package unpacks its original into the cache and restores onto it.
            let doc = if package::is_package_file(&p) { package::open(&p, None) } else { pipeline::Document::load(&p) };
            match doc {
                Ok(doc) => {
                    let from = if package::is_package_file(&p) { Some(doc.source.path.clone()) } else { Some(p) };
                    self.restore_pipeline(doc, from);
                }
                Err(e) => self.app.alert(format!("{}: {e:#}", p.display())),
            }
        }
        if paths.is_empty() { return; }
        self.app.set_drag_hover(false);
        let mut videos = Vec::new();
        let cache_bytes = self.app.cache_bytes();
        for p in &paths {
            match load_video(p, cache_bytes) {
                Ok(v) => {
                    v.player.set_notify(self.notify.clone());
                    videos.push(v);
                }
                Err(e) => log::warn!("ignoring dropped {}: {e}", p.display()),
            }
        }
        if videos.is_empty() {
            return;
        }
        log::info!(
            "{} clip(s) dropped on the window ({})",
            videos.len(),
            if replace { "open and retain sources" } else { "add and select" }
        );
        self.save_resume();
        self.app.add_videos(videos, replace);
        // The recent entry is what is open NOW — the pair, not the one
        // clip just added to it — so the launch window brings the
        // comparison back whole.
        recent::record(self.app.videos.iter().map(|v| v.info.path.as_path()));
        self.app.set_recent(recent::load());
        self.sync_videos();
    }

    fn save_resume(&self) {
        if let Some((group, state)) = self.app.resume_snapshot() {
            recent::save_resume(&group, &state);
        }
    }

    fn apply_cmds(&mut self, event_loop: &ActiveEventLoop) {
        for cmd in self.app.take_cmds() {
            match cmd {
                Cmd::OpenFiles => open::choose_files(self.owner),
                // The panels are AppKit's and modal, so they run here.
                Cmd::RestorePipeline(doc, from) => self.restore_pipeline(*doc, from),
                Cmd::SavePackage(suggested) => {
                    let name = suggested.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    if let Some(path) = open::export_destination(&name, suggested.parent()) { self.app.save_package_to(path); }
                }
                Cmd::SavePipeline(suggested) => {
                    let name = suggested.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    if let Some(path) = open::export_destination(&name, suggested.parent()) { self.app.save_pipeline_to(path); }
                }
                Cmd::ConfirmSaveInPlace(path, options) => {
                    if open::confirm_save_in_place(&path, options.remove) { self.app.save_in_place_confirmed(&path, options); }
                }
                Cmd::ImportMask(directory) => {
                    if let Some(path) = open::choose_mask_png(directory.as_deref()) { self.app.import_mask(&path); }
                }
                Cmd::ExportMask(suggested) => {
                    let name = suggested.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "mask.png".into());
                    if let Some(path) = open::export_destination(&name, suggested.parent()) { self.app.export_mask_to(path); }
                }
                Cmd::OpenDirectory(path) => {
                    #[cfg(target_os = "macos")]
                    let opener = "open";
                    #[cfg(target_os = "linux")]
                    let opener = "xdg-open";
                    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                    let opener = "explorer";
                    if let Err(err) = std::process::Command::new(opener).arg(&path).spawn() {
                        log::warn!("could not open {}: {err}", path.display());
                    }
                }
                Cmd::OpenCopiedSource(path) => {
                    let count = self.app.videos.len();
                    self.files_dropped(vec![path.clone()], false);
                    if self.app.videos.len() == count {
                        self.app.notify(format!("Copied {}, but could not open it as a source", path.display()));
                    } else {
                        self.app.notify(format!("Copied {}", path.display()));
                    }
                    self.animating = true;
                    if let Some(w) = &self.window { w.request_redraw(); }
                }
                Cmd::OpenExportAsSource(path) => {
                    let count = self.app.videos.len();
                    self.files_dropped(vec![path.clone()], false);
                    if self.app.videos.len() == count {
                        self.app.alert(format!("Saved {}, but could not open it as a source", path.display()));
                    } else {
                        self.app.select_workspace_mode(app::WorkspacePage::Sources);
                        self.app.notify(format!("Saved {}", path.display()));
                    }
                    self.animating = true;
                    if let Some(w) = &self.window { w.request_redraw(); }
                }
                Cmd::OpenExportsAsSources(paths) => {
                    let count = self.app.videos.len();
                    self.files_dropped(paths.clone(), false);
                    if self.app.videos.len() == count {
                        self.app.notify("Exported clips, but none could be opened as sources".into());
                    } else {
                        self.app.select_workspace_mode(app::WorkspacePage::Sources);
                    }
                    self.animating = true;
                    if let Some(w) = &self.window { w.request_redraw(); }
                }
                Cmd::RefreshSource { slot, path, timeline, remove, start } => {
                    match load_video(&path, self.app.cache_bytes()) {
                        Ok(video) => {
                            video.player.set_notify(self.notify.clone());
                            self.app.refresh_source_after_metadata_write(slot, video, timeline, remove, start);
                            self.sync_videos();
                        }
                        Err(error) => self.app.alert(format!("Metadata was written, but the source could not be reopened: {error}")),
                    }
                    self.animating = true;
                    if let Some(w) = &self.window { w.request_redraw(); }
                }
                Cmd::Reveal(path) => open::reveal(&path),
                Cmd::CopyFile(path) => open::copy_file(&path),
                Cmd::CopyPathname(path) => open::copy_pathname(&path),
                Cmd::SaveResume(group, state) => recent::save_resume(&group, &state),
                Cmd::Quit => event_loop.exit(),
                Cmd::CloseWindow => self.closing = true,
                Cmd::ToggleFullscreen => {
                    if let Some(w) = &self.window {
                        toggle_fast_fullscreen(w);
                    }
                }
                Cmd::OpenRecent(n) => {
                    if let Some(paths) = self.app.recent_group(n) {
                        self.pending_recent = Some(paths);
                    }
                }
                Cmd::VideosChanged => {
                    self.sync_videos();
                    self.animating = true;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
        }
    }
}

/// mpv-style "fake" fullscreen: a borderless desktop-sized window on the
/// same Space (instant, no macOS fullscreen animation). macOS Tahoe (26)
/// draws a ~1px translucent contour around every non-native-fullscreen
/// window; AppKit ties that edge to the window shadow, so
/// `setHasShadow(false)` suppresses it — a desktop-filling window has no
/// visible shadow to lose. (Straight from switchblade.)
fn toggle_fast_fullscreen(w: &Window) {
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::WindowExtMacOS;
        let entering = !w.simple_fullscreen();
        w.set_simple_fullscreen(entering);
        // The shadow stays off on the way back out too — see `resumed`.
        set_window_shadow(w, false);
    }
    #[cfg(not(target_os = "macos"))]
    {
        use winit::window::Fullscreen;
        let next = if w.fullscreen().is_some() { None } else { Some(Fullscreen::Borderless(None)) };
        w.set_fullscreen(next);
    }
}

/// The app icon, baked into the executable.
///
/// A bare Mach-O has nowhere to hang an icon — `CFBundleIconFile` only
/// resolves inside an .app — so the PNG rides along in `.rodata` and we hand
/// it to AppKit at startup. That covers the common case here (`abner a.mp4
/// b.mp4` from a shell), where there is no bundle at all.
///
/// `assets/app-icon.png` is the icon SLOT: `packaging/build-app.sh` renders
/// the bundle's AppIcon.icns from the same file, so the two can't drift.
#[cfg(target_os = "macos")]
const ICON_PNG: &[u8] = include_bytes!("../assets/app-icon.png");

/// Sets the Dock / app-switcher icon for the BARE binary. AppKit decodes the
/// PNG itself, so no image crate is pulled in for this. (No-op elsewhere:
/// X11/Windows want an already-decoded RGBA buffer via
/// `Window::with_window_icon`, which would mean a PNG decoder — not worth it
/// until abner runs there.)
///
/// **Inside a bundle this does nothing, and that is the whole subtlety**
/// (switchblade, 2026-08-30): `setApplicationIconImage` OVERRIDES
/// `AppIcon.icns` the moment the app launches, so a bundle whose Resources
/// hold the current icon still showed the baked-in image in the Dock and
/// cmd-tab. It read exactly like a stale icon cache — rebuilding,
/// reinstalling, re-registering with LaunchServices and killing the Dock all
/// changed nothing, because the running app was repainting its own tile
/// every launch. A bundle already declares its icon in Info.plist; the
/// runtime call is for the case that can't.
#[cfg(target_os = "macos")]
fn set_app_icon() {
    use objc2::ClassType;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData};
    let Some(mtm) = MainThreadMarker::new() else { return };
    // Bundled? Then Info.plist's CFBundleIconFile is the authority. The
    // executable sits at Abner.app/Contents/MacOS/<bin>, which is the
    // cheapest honest test and needs no NSBundle feature.
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|p| Some(p.parent()?.parent()?.file_name()? == "Contents"))
        .unwrap_or(false);
    if bundled {
        return;
    }
    let data = NSData::with_bytes(ICON_PNG);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        log::warn!("embedded app icon failed to decode");
        return;
    };
    unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
}

#[cfg(not(target_os = "macos"))]
fn set_app_icon() {}

/// Glass titlebar: hide the title text, drop the titlebar's own drawing,
/// and — crucially — extend the content view UNDER it
/// (`FullSizeContentView`) so the wgpu surface fills that strip too. A
/// transparent titlebar on its own shows the DEFAULT system window tint
/// (a grey), not the app's clear, so letting the same GPU clear paint it
/// is the only way the strip matches the frame exactly. The traffic-light
/// buttons float above the content and are untouched; the window title is
/// still set (and still correct for anything that reads it), just hidden.
/// The workspace toolbar starts after the traffic lights.
/// (switchblade, `set_titlebar_glass`.)
#[cfg(target_os = "macos")]
fn set_titlebar_glass(w: &Window, owner: u64) {
    use objc2_app_kit::{NSView, NSWindowStyleMask, NSWindowTitleVisibility};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = w.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
    if let Some(window) = view.window() {
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::NSWindowTitleHidden);
        // Additive, so winit's existing mask bits survive — and winit
        // saves/restores the whole mask around simple fullscreen, so this
        // bit comes back with it.
        window.setStyleMask(window.styleMask() | NSWindowStyleMask::FullSizeContentView);
        unsafe extern "C" {
            fn ab_register_document(view: *mut std::ffi::c_void, owner: u64);
            fn ab_install_header_input(view: *mut std::ffi::c_void);
            fn ab_pin_content_view(view: *mut std::ffi::c_void) -> i32;
        }
        unsafe { ab_register_document(h.ns_view.as_ptr(), owner); ab_install_header_input(h.ns_view.as_ptr()); }
        if unsafe { ab_pin_content_view(h.ns_view.as_ptr()) } != 1 {
            log::warn!("content view already answers mouseDownCanMoveWindow; header double-clicks may zoom the window");
        }
    }
}

#[cfg(target_os = "macos")]
fn set_window_shadow(w: &Window, on: bool) {
    use objc2_app_kit::NSView;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = w.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
    if let Some(window) = view.window() {
        window.setHasShadow(on);
    }
}

impl Runner {
    fn create_window(&mut self, event_loop: &ActiveEventLoop, proxy: EventLoopProxy<Option<WindowId>>) -> anyhow::Result<()> {
        let attrs = Window::default_attributes()
            .with_title(&self.title)
            // Opaque: the desktop showing faintly through the letterbox
            // and the launch window was tried and dropped (2026-09-23).
            .with_transparent(false)
            .with_inner_size(LogicalSize::new(self.window_size.0, self.window_size.1))
            .with_min_inner_size(LogicalSize::new(config::MIN_WINDOW.0, config::MIN_WINDOW.1));
        let window = Arc::new(event_loop.create_window(attrs)?);
        // Text-free glass titlebar with the video running underneath it
        // (traffic lights kept) — switchblade's treatment.
        #[cfg(target_os = "macos")]
        set_titlebar_glass(&window, self.owner);
        // Kill the macOS Tahoe (26) ~1px window contour for good, windowed
        // included: it's drawn with the window shadow, so `hasShadow(false)`
        // suppresses it, and it is never restored. (switchblade.)
        #[cfg(target_os = "macos")]
        set_window_shadow(&window, false);
        let dims: Vec<(u32, u32)> =
            self.app.videos.iter().map(|v| (v.player.w, v.player.h)).collect();
        let gpu = pollster::block_on(Gpu::new(window.clone(), &dims, TextCtx::load()))?;
        // The renderer decoded the wordmark, so it owns its proportions;
        // the launch window sizes its quad from them.
        self.app.set_logo_aspect(gpu.logo_aspect());
        // Same rule for the launch plate: the renderer decoded it, so it
        // measured where its horizon falls.
        self.app.set_plate(gpu.plate_size(), gpu.plate_horizon());
        let id = window.id();
        self.window = Some(window);
        self.gpu = Some(gpu);
        // Only arm once the window and GPU can service the event. A decoder
        // completion during initialization is retained and replayed by arm().
        self.waker.arm(move || { let _ = proxy.send_event(Some(id)); });
        self.last_frame = Instant::now();
        Ok(())
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, event: WindowEvent) {
        // Any interaction wakes the loop optimistically; the next frame's
        // `animating` verdict decides whether it stays awake.
        if matches!(
            event,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::PinchGesture { .. }
                | WindowEvent::CursorMoved { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::Resized(_)
                | WindowEvent::Focused(_)
        ) {
            self.animating = true;
        }
        match event {
            WindowEvent::CloseRequested => self.closing = true,
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::DroppedFile(path) => {
                // One event per file, no end-of-batch marker: collect and
                // flush the whole gesture in `about_to_wait`.
                self.dropped.push(path);
                self.animating = true;
            }
            WindowEvent::HoveredFile(_) => {
                self.app.set_drag_hover(true);
                self.animating = true;
            }
            WindowEvent::HoveredFileCancelled => {
                self.app.set_drag_hover(false);
                self.animating = true;
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                // Whatever the screen held across a hide, the first frame
                // back presents in full rather than trusting it.
                self.present_gate.invalidate();
                self.app.set_hidden(occluded);
                if !occluded {
                    self.animating = true;
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                use text_edit::Edit;
                let command = self.mods.super_key();
                let control = self.mods.control_key();
                if self.mods.is_empty()
                    && (matches!(&event.logical_key, WinitKey::Named(NamedKey::Space))
                        || event.logical_key.to_text() == Some(" "))
                    && self.app.pipeline_checkbox_space(event.repeat)
                {
                    if let Some(w) = &self.window { w.request_redraw(); }
                    return;
                }
                if control && !command && !self.mods.alt_key() && !self.mods.shift_key()
                    && let WinitKey::Character(letter) = event.key_without_modifiers()
                    && self.app.pipeline_list_shortcut(&letter)
                {
                    if let Some(w) = &self.window { w.request_redraw(); }
                    return;
                }
                // 0: a grapheme, 1: a word (⌥), 2: to the end of the field (⌘).
                let reach = if command { 2 } else if self.mods.alt_key() { 1 } else { 0 };
                let edit = match event.key_without_modifiers() {
                    // ⇧ with a move selects on the way.
                    WinitKey::Named(NamedKey::ArrowLeft) => Some(match (self.mods.shift_key(), reach) {
                        (false, 0) => Edit::Left, (false, 1) => Edit::WordLeft, (false, _) => Edit::Start,
                        (true, 0) => Edit::SelectLeft, (true, 1) => Edit::SelectWordLeft, (true, _) => Edit::SelectStart,
                    }),
                    WinitKey::Named(NamedKey::ArrowRight) => Some(match (self.mods.shift_key(), reach) {
                        (false, 0) => Edit::Right, (false, 1) => Edit::WordRight, (false, _) => Edit::End,
                        (true, 0) => Edit::SelectRight, (true, 1) => Edit::SelectWordRight, (true, _) => Edit::SelectEnd,
                    }),
                    WinitKey::Named(NamedKey::Backspace) => Some(match reach { 0 => Edit::Backspace, 1 => Edit::DeleteWord, _ => Edit::DeleteToStart }),
                    WinitKey::Named(NamedKey::Delete) => Some(Edit::Delete),
                    WinitKey::Character(s) if command => match s.to_ascii_lowercase().as_str() {
                        "a" => Some(Edit::SelectAll),
                        // ⌘C reaches a text field through Edit > Copy
                        // (`App::menu`); the menu takes the chord first.
                        "c" if !self.mods.shift_key() => Some(Edit::Copy),
                        "x" => Some(Edit::Cut),
                        "v" => Some(Edit::Paste),
                        _ => None,
                    },
                    WinitKey::Character(s) if control => match s.to_ascii_lowercase().as_str() {
                        "a" => Some(Edit::Start),
                        "e" => Some(Edit::End),
                        "b" => Some(Edit::Left),
                        "f" => Some(Edit::Right),
                        "u" => Some(Edit::Clear),
                        "d" => Some(Edit::Delete),
                        "v" => Some(Edit::Paste),
                        _ => None,
                    },
                    _ => None,
                };
                if edit.is_some_and(|edit| self.app.edit_text(edit)) {
                    if let Some(w) = &self.window { w.request_redraw(); }
                    return;
                }
                // ⌘⇧[ / ⌘⇧] (or ⌃⇧): back / forward a page through the header
                // tabs. Shift turns the bracket into a brace on most layouts,
                // so both spellings count.
                if (self.mods.super_key() || self.mods.control_key()) && self.mods.shift_key()
                    && let WinitKey::Character(s) = &event.logical_key
                    && let Some(key) = match s.as_str() { "[" | "{" => Some(Key::PrevMode), "]" | "}" => Some(Key::NextMode), _ => None } {
                    self.app.key(key);
                    self.apply_cmds(event_loop);
                    if let Some(w) = &self.window { w.request_redraw(); }
                    return;
                }
                if (command || control) && matches!(&event.logical_key, WinitKey::Character(_))
                    && self.app.editing_text() {
                    return;
                }
                if !self.mods.super_key() && !self.mods.control_key()
                    && let WinitKey::Character(s)=&event.logical_key
                    && self.app.processor_text(s) {
                    if let Some(w)=&self.window {w.request_redraw();}
                    return;
                }
                // The timeline's own chords: ⌘← / ⌘→ and ⌃A / ⌃E the clip's
                // start / end, ⌃W the next clip, ⌘A every clip. Off the
                // timeline they stay what they were.
                let bare = event.key_without_modifiers();
                if self.app.timeline_keys()
                    && let Some(key) = timeline_chord(&bare, self.mods)
                {
                    self.app.key(key);
                    self.apply_cmds(event_loop);
                    if let Some(w) = &self.window { w.request_redraw(); }
                    return;
                }
                // ⇧ + digit pins B for the compare views. Shift turns the digit
                // into a symbol that depends on the layout, so read the bare key.
                if self.mods == ModifiersState::SHIFT && !self.app.editing_text()
                    && let WinitKey::Character(s) = &bare
                    && let Some(c) = s.chars().next().filter(|c| ('1'..='9').contains(c)) {
                    self.app.key(Key::SetB(c));
                    self.apply_cmds(event_loop);
                    if let Some(w) = &self.window { w.request_redraw(); }
                    return;
                }
                let key = match &event.logical_key {
                    // A ⌘-chord a `[keys]` binding names (keys.quit = "cmd+q").
                    WinitKey::Character(s)
                        if self.mods.super_key() && s.chars().next().and_then(|c| self.app.bound_cmd(c)).is_some() =>
                    {
                        s.chars().next().and_then(|c| self.app.bound_cmd(c))
                    }
                    WinitKey::Character(s) if command && !control && !self.mods.alt_key() && !self.mods.shift_key()
                        && s.eq_ignore_ascii_case("p") => Some(Key::OpenPipeline),
                    WinitKey::Character(s) if self.mods.super_key() && s.eq_ignore_ascii_case("d") => Some(Key::DuplicateSources),
                    WinitKey::Character(s) if self.mods.super_key() && s.eq_ignore_ascii_case("o") => Some(Key::OpenFiles),
                    // ⌘W closes the focused clip, like a document window.
                    // Other ⌘-chords still fall through as their bare key.
                    WinitKey::Character(s)
                        if self.mods.super_key() && s.eq_ignore_ascii_case("w") =>
                    {
                        Some(Key::Close)
                    }
                    // ⌘⌫ does the same (Finder's "move to trash" chord), but
                    // only with clips up: on the empty window ⌘W quits, and
                    // a delete chord shouldn't.
                    WinitKey::Named(NamedKey::Backspace)
                        if self.mods.super_key() && self.app.ready() =>
                    {
                        Some(Key::Close)
                    }
                    // ⌘0: the focused video at original size (before the digit arm).
                    WinitKey::Character(s) if self.mods.super_key() && s == "0" => Some(Key::ActualSize),
                    // ⌘1–9: a recent file on the launch window, the bare
                    // digit (pick a clip) once clips are up.
                    WinitKey::Character(s)
                        if self.mods.super_key() && s.chars().next().is_some_and(|c| c.is_ascii_digit()) =>
                    {
                        s.chars().next().map(Key::CmdDigit)
                    }
                    // ⌘Z: cut mode's undo.
                    WinitKey::Character(s)
                        if self.mods.super_key() && s.eq_ignore_ascii_case("z") =>
                    {
                        Some(if self.mods.shift_key() { Key::Redo } else { Key::Undo })
                    }
                    WinitKey::Character(s)
                        if self.mods.super_key() && s.eq_ignore_ascii_case("r") =>
                    {
                        Some(Key::Render)
                    }
                    WinitKey::Character(s)
                        if self.mods.super_key() && s.eq_ignore_ascii_case("s") =>
                    {
                        Some(Key::SaveProject)
                    }
                    // ⌥ + arrow: a keyframe, on every page but Export. A focused
                    // text field took it above as a word move.
                    WinitKey::Named(NamedKey::ArrowLeft) if self.mods.alt_key() => Some(Key::KeyframeBack),
                    WinitKey::Named(NamedKey::ArrowRight) if self.mods.alt_key() => Some(Key::KeyframeForward),
                    // ⇧ + arrow: cut mode's keyframe step (a plain arrow elsewhere).
                    WinitKey::Named(NamedKey::ArrowLeft) if self.mods.shift_key() => Some(Key::PreviousKeyframe),
                    WinitKey::Named(NamedKey::ArrowRight) if self.mods.shift_key() => Some(Key::NextKeyframe),
                    WinitKey::Named(NamedKey::ArrowUp) => Some(Key::Up),
                    WinitKey::Named(NamedKey::ArrowDown) => Some(Key::Down),
                    WinitKey::Named(NamedKey::ArrowLeft) => Some(Key::Left),
                    WinitKey::Named(NamedKey::ArrowRight) => Some(Key::Right),
                    WinitKey::Named(NamedKey::Enter) => Some(Key::Enter),
                    WinitKey::Named(NamedKey::Space) => Some(Key::Space),
                    WinitKey::Named(NamedKey::Escape) => Some(Key::Escape),
                    WinitKey::Named(NamedKey::Tab) => Some(Key::Tab),
                    WinitKey::Named(NamedKey::Backspace) => Some(Key::Backspace),
                    WinitKey::Character(s) => s.chars().next().map(Key::Char),
                    _ => None,
                };
                if event.repeat && self.app.timeline_keys() && key == Some(Key::Backspace) { return; }
                if event.repeat && matches!(key, Some(Key::Char('m' | 'M' | 's' | 'S') | Key::SaveProject | Key::DuplicateSources | Key::OpenFiles)) {
                    return;
                }
                if let Some(key) = key {
                    self.app.key(key);
                    self.apply_cmds(event_loop);
                }
            }
            WindowEvent::PinchGesture { delta, .. } => {
                self.app.pinch(delta as f32);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::PixelDelta(p) => {
                        let s = self.scale() as f32;
                        (p.x as f32 / s, p.y as f32 / s)
                    }
                    MouseScrollDelta::LineDelta(x, y) => (x * 40.0, y * 40.0),
                };
                self.app.scroll(dx, dy);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(self.scale());
                self.header_click.moved((p.x, p.y));
                self.cursor = (p.x, p.y);
                self.app.cursor_moved(p.x, p.y);
            }
            WindowEvent::CursorLeft { .. } => {
                self.header_click.0 = None;
                self.app.cursor_left();
                self.animating = true;
            }
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if !focused { self.header_click.0 = None; }
                if focused {
                    // Back in front: one frame now, at full rate from here.
                    self.last_frame = Instant::now();
                    self.animating = true;
                    if let Some(w) = &self.window { w.request_redraw(); }
                } else {
                    self.app.cursor_left();
                }
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                let (x, y) = self.cursor;
                match state {
                    ElementState::Pressed => {
                        if self.app.titlebar_background(x, y) {
                            if self.header_click.press(Instant::now(), (x, y), titlebar_click_interval()) {
                                if let Some(w) = &self.window { titlebar_double_click(w); }
                            } else if let Some(w) = &self.window {
                                // The content view no longer moves the window
                                // on its own (ab_pin_content_view), so the bare
                                // header strip drags it from here.
                                let _ = w.drag_window();
                            }
                        } else {
                            self.header_click.0 = None;
                            self.app.mouse_down_with_mods(x, y, self.mods.alt_key(), self.mods.super_key(), self.mods.shift_key());
                        }
                    },
                    ElementState::Released => self.app.mouse_released(),
                }
            }
            WindowEvent::RedrawRequested => {
                // Clear before consuming frames: completions during this redraw
                // must be able to request the next one (including while paused).
                self.waker.take_pending();
                let now = Instant::now();
                let dt = if self.focused { (now - self.last_frame).as_secs_f32().min(0.05) } else { 0.0 };
                self.last_frame = now;
                let (Some(window), Some(gpu)) = (&self.window, &mut self.gpu) else {
                    return;
                };
                let scale = window.scale_factor() as f32;
                let size = window.inner_size();
                if size.width == 0 || size.height == 0 {
                    return;
                }
                gpu.resize(size.width, size.height);
                gpu.set_scale(scale);
                let vp = (size.width as f32 / scale, size.height as f32 / scale);
                if let Some((text, width)) = self.app.description_query(vp) {
                    use processor_gui::picker::{DESCRIPTION_FONT, DESCRIPTION_LINE, DESCRIPTION_SIZE};
                    // An unmeasurable text keeps its one line and is not asked again.
                    let height = gpu.wrapped_height(&text, DESCRIPTION_FONT, DESCRIPTION_SIZE, DESCRIPTION_LINE, width).unwrap_or(0.0);
                    self.app.set_description_height(width, height);
                }
                let desc = self.app.tick(dt, vp, scale);
                update_native_header_controls(window, &self.app);
                window.set_cursor_visible(!self.app.brush_cursor_visible());
                window.set_cursor(match self.app.crop_cursor() {
                    Some(app::CropCursor::Crosshair) => CursorIcon::Crosshair,
                    Some(app::CropCursor::Grab) => CursorIcon::Grab,
                    Some(app::CropCursor::Grabbing) => CursorIcon::Grabbing,
                    Some(app::CropCursor::NwseResize) => CursorIcon::NwseResize,
                    Some(app::CropCursor::NeswResize) => CursorIcon::NeswResize,
                    Some(app::CropCursor::NsResize) => CursorIcon::NsResize,
                    Some(app::CropCursor::EwResize) => CursorIcon::EwResize,
                    Some(app::CropCursor::Pointer) => CursorIcon::Pointer,
                    Some(app::CropCursor::Text) => CursorIcon::Text,
                    None => CursorIcon::Default,
                });
                // An idle beat that rebuilt the picture already on screen
                // stops here: no encode, no drawable, no present (TASKS.md
                // item 32). While animating nothing is compared or cloned;
                // the first frame at rest is remembered.
                let look = (!desc.animating).then(|| Look::of(&desc, vp, scale));
                if let Some(look) = &look
                    && !self.present_gate.must_present(look, desc.has_uploads(), gpu.settled())
                {
                    self.animating = false;
                    self.redraw_at = desc.redraw_at;
                    self.apply_cmds(event_loop);
                    return;
                }
                gpu.render(&desc, vp);
                self.present_gate.presented(look);
                self.animating = desc.animating;
                self.redraw_at = desc.redraw_at;
                // The frame laid the focused field out: a click that was
                // waiting for that has its caret now, one frame late.
                if self.app.text_layout(gpu.take_field()) {
                    self.animating = true;
                }
                if desc.plate.is_some() {
                    // The first backdrop frame resized the plate.
                    self.app.set_plate(gpu.plate_size(), gpu.plate_horizon());
                }
                self.apply_cmds(event_loop);
            }
            _ => {}
        }
    }

    fn service(&mut self) -> schedule::NextFrame {
        // A finished Copy Frame: the pasteboard is AppKit's, so it is set here.
        if let Some(result) = self.app.take_frame_png() {
            let message = match result {
                Ok((png, w, h)) => {
                    open::copy_png(&png);
                    format!("Copied frame as PNG ({w}×{h})")
                }
                Err(error) => {
                    log::error!("copy frame failed: {error}");
                    format!("Copy frame failed: {error}")
                }
            };
            self.app.notify(message);
            if let Some(w) = &self.window { w.request_redraw(); }
        }
        schedule::next_frame(
            self.animating,
            self.occluded || !self.focused,
            self.redraw_at,
            self.last_frame,
            Instant::now(),
        )
    }

    fn sync_menus(&self) {
        open::sync_menus(self.app.workspace_mode() as usize, self.app.ready(), self.app.can_export(), self.app.can_save_in_place(), self.app.can_restore_pipeline(), self.app.edit_history(), self.app.mask_menu());
    }

    fn redraw(&mut self) {
        self.animating = true;
        if let Some(w) = &self.window { w.request_redraw(); }
    }
}

struct Desktop {
    windows: Vec<Runner>,
    active: u64,
    next_owner: u64,
    config: config::Config,
    registry: Arc<std::sync::Mutex<abner_processor_api::Registry>>,
    proxy: EventLoopProxy<Option<WindowId>>,
}

fn same_source(a: &Path, b: &Path) -> bool {
    a == b || same_file::is_same_file(a, b).unwrap_or(false)
}

fn unique_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut unique: Vec<PathBuf> = Vec::new();
    for path in paths {
        if !unique.iter().any(|p| same_source(p, &path)) {
            unique.push(path);
        }
    }
    unique
}

#[derive(Clone, Copy)]
enum OpenFrom {
    Finder,
    Window(u64),
    Canvas(u64),
    Recent(u64),
}

/// An open batch can contain sources from several live projects and new files.
fn partition_open_paths(
    paths: Vec<PathBuf>,
    mut owner_of: impl FnMut(&Path) -> Option<u64>,
) -> (Option<u64>, Vec<PathBuf>) {
    let mut first_owner = None;
    let mut fresh = Vec::new();
    for path in paths {
        if let Some(owner) = owner_of(&path) {
            first_owner.get_or_insert(owner);
        } else {
            fresh.push(path);
        }
    }
    (first_owner, fresh)
}

impl Desktop {
    /// Prefer the requesting project when an intentional duplicate exists.
    fn existing_owner(&self, preferred: u64, path: &Path) -> Option<u64> {
        self.windows.iter()
            .filter(|r| !r.closing && r.app.videos.iter().any(|v| same_source(&v.info.path, path)))
            .min_by_key(|r| r.owner != preferred)
            .map(|r| r.owner)
    }

    fn open_paths(&mut self, event_loop: &ActiveEventLoop, from: OpenFrom, paths: Vec<PathBuf>) {
        let owner = match from {
            OpenFrom::Finder => None,
            OpenFrom::Window(owner) | OpenFrom::Canvas(owner) | OpenFrom::Recent(owner) => Some(owner),
        };
        let preferred = owner.unwrap_or(self.active);
        let (existing, mut fresh) = partition_open_paths(paths, |path| self.existing_owner(preferred, path));
        let recent = matches!(from, OpenFrom::Recent(_));
        // Saved comparisons may include intentionally duplicated sources.
        if !recent {
            fresh = unique_paths(fresh);
        }
        if let Some(target) = existing.or(owner) {
            let Some(runner) = self.windows.iter_mut().find(|r| r.owner == target) else { return };
            if !fresh.is_empty() {
                let resume = (recent && existing.is_none()).then(|| recent::load_resume(&fresh)).flatten();
                runner.files_dropped(fresh, matches!(from, OpenFrom::Canvas(_)));
                if let Some(state) = resume { runner.app.restore_resume(state); }
            }
            if existing.is_some() {
                self.active = target;
                if let Some(window) = &runner.window {
                    window.set_minimized(false);
                    window.focus_window();
                }
            }
            runner.redraw();
        } else if !fresh.is_empty() {
            self.open_finder(event_loop, fresh);
        }
    }

    fn open_finder(&mut self, event_loop: &ActiveEventLoop, paths: Vec<PathBuf>) {
        let Some(current) = self.windows.iter_mut().find(|w| w.owner == self.active) else {
            return;
        };
        if self.config.window.reuse_window || !current.app.ready() {
            current.files_dropped(paths, false);
            current.redraw();
            return;
        }
        let mut app = App::new(Vec::new(), &self.config);
        app.set_shared_processors(self.registry.clone());
        app.set_cut_default(true);
        let mut runner = Runner::new(self.next_owner, app, &self.config);
        self.next_owner += 1;
        runner.files_dropped(paths, false);
        if !runner.app.ready() {
            return;
        }
        match runner.create_window(event_loop, self.proxy.clone()) {
            Ok(()) => {
                self.active = runner.owner;
                self.windows.push(runner);
            }
            Err(error) => current
                .app
                .notify(format!("Could not open a new window: {error:#}")),
        }
    }

    fn close_windows(&mut self, event_loop: &ActiveEventLoop) {
        self.windows.retain(|runner| {
            if runner.closing {
                runner.save_resume();
            }
            !runner.closing
        });
        if self.windows.is_empty() {
            event_loop.exit();
        } else if !self.windows.iter().any(|w| w.owner == self.active) {
            self.active = self.windows.last().unwrap().owner;
        }
    }
}

impl ApplicationHandler<Option<WindowId>> for Desktop {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let first = &mut self.windows[0];
        if first.window.is_some() {
            return;
        }
        first.sync_menus();
        first
            .create_window(event_loop, self.proxy.clone())
            .expect("create first window");
        if let Err(error) = first.recover_encodes() {
            first
                .app
                .notify(format!("Could not read interrupted encodes: {error:#}"));
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        for runner in &self.windows {
            runner.save_resume();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some(runner) = self
            .windows
            .iter_mut()
            .find(|r| r.window.as_ref().is_some_and(|w| w.id() == id))
        {
            if matches!(event, WindowEvent::Focused(true)) {
                self.active = runner.owner;
            }
            runner.window_event(event_loop, event);
            if runner.closing {
                self.close_windows(event_loop);
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, id: Option<WindowId>) {
        if let Some(id) = id {
            for runner in &self.windows {
                if !runner.occluded
                    && let Some(w) = &runner.window
                    && w.id() == id
                {
                    w.request_redraw();
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        for request in open::drain() {
            let (owner, action) = match request {
                open::Request::Finder(paths) => {
                    self.open_paths(event_loop, OpenFrom::Finder, paths);
                    continue;
                }
                open::Request::Window(owner, action) => (owner, action),
            };
            let Some(runner) = self.windows.iter_mut().find(|w| w.owner == owner) else {
                continue;
            };
            match action {
                open::WindowAction::Add(paths) => {
                    self.open_paths(event_loop, OpenFrom::Window(owner), paths);
                    continue;
                }
                open::WindowAction::View(mode) => {
                    if let Some(page) = app::WorkspacePage::from_menu_tag(mode) {
                        runner.app.select_workspace_mode(page);
                    }
                }
                open::WindowAction::Menu(pick) => {
                    runner.app.menu(pick);
                    runner.apply_cmds(event_loop);
                }
            }
            runner.redraw();
            if runner.closing {
                self.close_windows(event_loop);
            }
        }

        for index in 0..self.windows.len() {
            let runner = &mut self.windows[index];
            let owner = runner.owner;
            let recent = runner.pending_recent.take();
            let dropped = std::mem::take(&mut runner.dropped);
            if !dropped.is_empty() {
                runner.app.set_drag_hover(false);
                let onto_sources = runner.drop_point().is_some_and(|(x, y)| runner.app.over_sources(x, y));
                let from = if onto_sources { OpenFrom::Window(owner) } else { OpenFrom::Canvas(owner) };
                self.open_paths(event_loop, from, dropped);
            }
            if let Some(paths) = recent {
                self.open_paths(event_loop, OpenFrom::Recent(owner), paths);
            }
        }

        let mut poll = false;
        let mut deadline = Instant::now() + schedule::IDLE_TICK;
        for runner in &mut self.windows {
            if runner.owner == self.active {
                runner.sync_menus();
            }
            match runner.service() {
                schedule::NextFrame::Now { poll: hot } => {
                    poll |= hot;
                    if let Some(w) = &runner.window {
                        w.request_redraw();
                    }
                }
                schedule::NextFrame::At(next) => deadline = deadline.min(next),
            }
        }
        event_loop.set_control_flow(if poll {
            ControlFlow::Poll
        } else {
            ControlFlow::WaitUntil(deadline)
        });
    }
}

#[cfg(test)]
mod titlebar_tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn timeline_clip_start_shortcuts() {
        assert_eq!(timeline_chord(&WinitKey::Named(NamedKey::ArrowLeft), ModifiersState::SUPER), Some(Key::ClipStart));
        assert_eq!(timeline_chord(&WinitKey::Character("a".into()), ModifiersState::CONTROL), Some(Key::ClipStart));
        assert_eq!(timeline_chord(&WinitKey::Character("a".into()), ModifiersState::SUPER), Some(Key::SelectAll));
    }

    #[test]
    fn double_click_requires_nearby_presses_without_a_drag() {
        let mut click = HeaderClick::default();
        let now = Instant::now();
        let interval = Duration::from_millis(500);
        assert!(!click.press(now, (600.0, 20.0), interval));
        assert!(click.press(now + Duration::from_millis(200), (601.0, 20.0), interval));
        assert!(!click.press(now + Duration::from_millis(300), (601.0, 20.0), interval));
        click.moved((620.0, 20.0));
        assert!(!click.press(now + Duration::from_millis(400), (601.0, 20.0), interval));
        assert!(!click.press(now + Duration::from_secs(2), (601.0, 20.0), interval));
    }
}

#[cfg(test)]
mod reopen_tests {
    use super::*;

    #[test]
    fn reopening_a_batch_skips_every_live_source_and_preserves_new_file_order() {
        let paths = ["b", "new-1", "a", "new-2", "b"].map(PathBuf::from);
        let (owner, fresh) = partition_open_paths(paths.into(), |path| match path.to_str()? {
            "a" => Some(1),
            "b" => Some(2),
            _ => None,
        });
        assert_eq!(owner, Some(2));
        assert_eq!(fresh, [PathBuf::from("new-1"), PathBuf::from("new-2")]);
    }

    #[test]
    fn alternate_paths_to_the_same_file_load_once() {
        let direct = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let alternate = direct.parent().unwrap().join("src/../Cargo.toml");
        assert_eq!(unique_paths(vec![direct.clone(), alternate]), [direct]);
    }
}
