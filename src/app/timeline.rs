use super::*;

/// The `App` fields only timeline code reads (R21): the frame-detail and
/// GOP views, the chapter list's scroll, the posters, an edge drag's grab
/// and the clips' hover lift.
pub(super) struct TimelineState {
    pub(super) frames: bool,
    pub(super) gop: bool,
    pub(super) thumbs: bool,
    /// The chapter list's first visible entry. The wheel moves it; playback
    /// moves it only when the current chapter changes and is off the page,
    /// so a scrolled list stays put under the pointer.
    pub(super) chapter_first: usize,
    /// The current chapter `chapter_first` was last kept visible for.
    chapter_seen: Option<usize>,
    /// Wheel travel not yet worth a whole row.
    chapter_wheel: f32,
    posters: bool,
    /// Where an edge drag began: the pointer x and the edge's source time.
    edge_grab: (f32, f64),
    /// Hover lift per kept clip, keyed by (start ms, sound lane): 0..1, eased
    /// up while the pointer is over it and back down after it leaves.
    pub(super) hot: Vec<(i64, bool, f32)>,
}

impl TimelineState {
    /// The values `App::new` gave these fields.
    pub(super) fn new() -> Self {
        Self {
            frames: false,
            gop: false,
            thumbs: false,
            chapter_first: 0,
            chapter_seen: None,
            chapter_wheel: 0.0,
            posters: true,
            edge_grab: (0.0, 0.0),
            hot: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum CutDrag {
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

/// One poster in the recent atlas, keyed by its clip's start in ms.
pub(super) struct ThumbCell {
    key: i64,
    pub(super) rgba: Vec<u8>,
}

type ThumbMsg = (std::path::PathBuf, i64, Result<Vec<u8>, String>);

/// A separate native-resolution decoder: split inspection never moves the clock.
pub(super) struct SplitPreview {
    path: std::path::PathBuf,
    pub(super) idx: usize,
    pub(super) player: Player,
    target: f64,
    pub(super) waiting: bool,
    pub(super) shown: bool,
    pub(super) shown_pts: f64,
}

/// Cut mode's clip thumbnails. The recent row's atlas is free once a clip is
/// loaded, so its cells hold the posters; hovering one plays it in place and
/// leaving restores the poster.
pub(super) struct CutThumbs {
    pub(super) cells: Vec<ThumbCell>,
    path: Option<std::path::PathBuf>,
    pub(super) pending: Vec<i64>,
    failed: Vec<i64>,
    /// One `cut-thumb` worker per poster being decoded.
    jobs: Vec<Job<ThumbMsg>>,
    pub(super) play: Option<ThumbPlay>,
    pub(super) hover: Option<i64>,
    pub(super) uploads: Vec<ThumbUpload>,
}

impl CutThumbs {
    pub(super) fn new() -> Self {
        Self { cells: Vec::new(), path: None, pending: Vec::new(), failed: Vec::new(), jobs: Vec::new(), play: None, hover: None, uploads: Vec::new() }
    }

    pub(super) fn slot_of(&self, key: i64) -> Option<usize> {
        self.cells.iter().position(|c| c.key == key)
    }

    fn reset(&mut self) {
        self.jobs.clear();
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

/// Cut mode's lane rectangles, shared by drawing and hit testing. Every
/// lane has the same x and width: one time axis.
#[derive(Clone, Copy)]
pub(super) struct CutLanes {
    pub(super) ruler: RectPx,
    pub(super) chapters: Option<RectPx>,
    pub(super) video: RectPx,
    pub(super) audio: Option<RectPx>,
    pub(super) subs: RectPx,
    pub(super) keys: RectPx,
}

/// Cut mode: the timeline edit of one clip (`cut.rs` is the model). This is
/// the "Cut" board of the Abner Timeline Edit design — same shell as
/// Input, with the source rail traded for an inspector on the right and
/// the lanes panel under the transport.
impl App {
    /// Mask and cut both show the focused clip alone, whatever the view.
    pub(super) fn single(&self) -> bool {
        (self.videos.iter().any(|v|v.input_crop.is_some()) && self.mode!=Mode::SideBySide) || self.mask_mode || self.cut_mode
    }

    /// `--cut [in,out[,in,out…]]`: open on the timeline, for targeted
    /// captures. Every pair but the last is cut; the last is left as the
    /// selection. Held until the keyframe scan lands (`tick`), so the
    /// ranges snap exactly as they would by hand.
    pub fn start_cut(&mut self, ranges: Vec<f64>) {
        self.set_cut_mode(true);
        if self.cut_mode { self.pending.cut_boot = ranges; }
    }

    pub(super) fn boot_cut(&mut self) {
        let Some(cut) = self.cut.as_mut().filter(|c| !c.scanning()) else { return };
        let ranges = std::mem::take(&mut self.pending.cut_boot);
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

    pub(super) fn set_cut_mode(&mut self, on: bool) {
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
                self.cut = Some(Cut::open(&info.path, info.duration, self.wake.clone()));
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
    pub(super) fn cut_key(&mut self, k: Key) -> bool {
        let t = self.t;
        let action = match k {
            Key::Char('d' | 'D') => CutAction::FrameChanges(!self.frame_changes),
            Key::Char('`') => CutAction::TimeDisplay(!self.timeline.frames),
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
            let kept = segments.iter().any(|s| !s.cut && if self.timeline.gop {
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

    pub(super) fn cut_action(&mut self, action: CutAction) {
        if action == CutAction::SaveProject { self.save_metadata_changes(); return; }
        if action == CutAction::Export && self.cut.as_ref().is_some_and(|c| !c.crops().is_empty() || c.has_segment_pipelines()) {
            if self.export_timeline_metadata_clips() { return; }
            self.export();
            return;
        }
        if action == CutAction::TogglePosters { self.timeline.posters = !self.timeline.posters; return; }
        if let CutAction::FrameChanges(changes) = action { self.frame_changes = changes; return; }
        if let CutAction::TimeDisplay(frames) = action { self.timeline.frames = frames; return; }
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
            self.timeline.gop = false;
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

    pub(super) fn cut_lanes(&self) -> CutLanes {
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
    pub(super) fn cut_controls(&self, out: &mut Vec<Control>) {
        let Some(cut) = &self.cut else { return };
        let bar = self.workspace().transport;
        let mut push = |r: RectPx, label: &str, selected: bool, action: CutAction, hint: &'static str| {
            out.push(Control { hint, ..Control::new(r, label, selected, Action::Cut(action)) });
        };
        let video = self.cut_lanes().video;
        push(RectPx { x: self.workspace().timeline.x + 19.0, y: video.y + video.h / 2.0 - 12.0, w: 24.0, h: 24.0 },
            if self.timeline.posters { "Hide clip previews" } else { "Show clip previews" }, self.timeline.posters, CutAction::TogglePosters, "");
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
                label, self.timeline.frames == frames, CutAction::TimeDisplay(frames), "`");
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
    pub(super) fn cut_tools_x(&self) -> f32 {
        self.cut_clock_x() + 179.0
    }

    /// "Snap to Keyframes" and its switch end the toolbar; the label goes
    /// when it would run into the split tool.
    pub(super) fn cut_snap_rect(&self) -> RectPx {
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
    pub(super) fn cut_footer_join(&self) -> RectPx { self.cut_footer_at(1) }
    fn cut_footer_save(&self) -> RectPx { self.cut_footer_at(2) }
    pub(super) fn cut_footer_delete(&self) -> RectPx { self.cut_footer_at(3) }
    pub(super) fn cut_footer_render(&self) -> RectPx { self.cut_footer_at(4) }

    /// The clock follows the step controls.
    pub(super) fn cut_clock_x(&self) -> f32 {
        self.workspace().transport.x + 278.0
    }

    /// The zoom slider's track, before the snap switch at the toolbar's right.
    fn cut_zoom_bar(&self) -> RectPx {
        let bar = self.workspace().transport;
        let width = if self.vp.0 < 900.0 { 60.0 } else { 110.0 };
        RectPx { x: self.cut_snap_rect().x - 59.0 - width, y: bar.y + bar.h / 2.0 - 1.5, w: width, h: 3.0 }
    }

    pub(super) fn encode_button(r: RectPx) -> RectPx {
        RectPx { x: r.x + (r.w - 48.0) / 2.0, y: r.y + (r.h - 22.0_f32.min(r.h)) / 2.0, w: 48.0, h: 22.0_f32.min(r.h) }
    }

    /// Shared paint/hit geometry, clipped to kept material and the viewport.
    pub(super) fn cut_encode_regions(&self) -> Vec<(f64, RectPx)> {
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
    pub(super) fn cut_time_at(&self, x: f32) -> f64 {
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

    pub(super) fn cut_hover_playhead(&self) -> Option<f64> {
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
    pub(super) fn cut_edge_at(&self, x: f32, y: f32) -> Option<f64> {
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
    pub(super) fn cut_razor(&self) -> Option<f64> {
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

    pub(super) fn update_split_preview(&mut self) {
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

    /// Where each removed range closed up: a marker on the ruler per cut, by
    /// index into `Cut::cuts`. The lanes take no width for a cut, so these
    /// are the only place it shows; a click restores it (`Cut::restore_cut`).
    pub(super) fn cut_seams(&self) -> Vec<(usize, RectPx)> {
        let Some(cut) = self.cut.as_ref() else { return Vec::new() };
        let lanes = self.cut_lanes();
        let (v, r) = (lanes.video, lanes.ruler);
        cut.cuts().iter().enumerate().filter_map(|(i, c)| {
            let x = v.x + ((cut.pos(c.0) - cut.t0) * cut.pps) as f32;
            (x >= v.x - 1. && x <= v.x + v.w + 1.).then_some((i, RectPx { x: x - 6., y: r.y, w: 12., h: r.h + 4. }))
        }).collect()
    }

    /// A press below the header in cut mode. True = it was the scrub
    /// panel's or the inspector's, whatever it hit there.
    pub(super) fn cut_press(&mut self, x: f32, y: f32) -> bool {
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
                if let Some(cut) = &mut self.cut { cut.begin_trim(); cut.hold_layout(); }
                self.playing = false;
                self.cut_drag = Some(CutDrag::Edge(edge));
                self.timeline.edge_grab = (x, edge);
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
                let anchor = self.cut_picks.last().copied().filter(|_| self.press_shift && !gop && !self.timeline.gop);
                if let Some(anchor) = anchor {
                    let (lo, hi) = (anchor.0.min(a), anchor.1.max(b));
                    let run: Vec<(f64, f64, bool)> = self.cut.as_ref().unwrap().segments().into_iter()
                        .filter(|s| !s.cut && s.start >= lo - 1e-6 && s.end <= hi + 1e-6)
                        .map(|s| (s.start, s.end, audio)).collect();
                    for p in run {
                        if !self.cut_picks.iter().any(|q| Self::same_pick(*q, p)) { self.cut_picks.push(p); }
                    }
                } else if self.press_cmd && gop == self.timeline.gop {
                    if let Some(i) = self.cut_picks.iter().position(|p| Self::same_pick(*p, pick)) {
                        self.cut_picks.remove(i);
                    } else {
                        self.cut_picks.push(pick);
                    }
                } else {
                    self.timeline.gop = gop;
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
                self.timeline.thumbs = false;
            } else if self.cut_tab == 0 && contains(side.grid_btn, x, y) {
                self.timeline.thumbs = true;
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
    pub(super) fn cut_over_panel(&self) -> bool {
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
        let selected: &[(f64, f64, bool)] = if self.timeline.gop { &self.cut_picks } else { &[] };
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
    pub(super) fn cut_thumb_rects(&self) -> Vec<(i64, crate::cut::Segment, RectPx)> {
        let Some(cut) = self.cut.as_ref().filter(|_| self.cut_mode) else { return Vec::new() };
        if !self.timeline.posters || self.frame_markers_visible() || self.frame_detail() { return Vec::new(); }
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
    pub(super) fn tick_cut_thumbs(&mut self, dt: f32) {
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
        if self.timeline.thumbs {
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
        let mut done = Vec::new();
        self.cut_thumb.jobs.retain_mut(|job| match job.poll() {
            job::Poll::Ready(msg) => { done.push(msg); false }
            job::Poll::Pending => true,
            job::Poll::Gone => false,
        });
        for (path, key, result) in done {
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
            let path = info.path.clone();
            let previous = if key < 0 && (-1-key) % 2 == 1 {
                let i = ((-1-key) / 2) as usize;
                i.checked_sub(1).and_then(|p| self.cut.as_ref().unwrap().frames.get(p).copied())
            } else { None };
            let spawn = Job::spawn_named("cut-thumb", &self.wake, move |_cancel| {
                let result = if key < 0 { recent::timeline_frame(&path, at, previous) } else { recent::frame(&path, at) }
                    .map_err(|e| format!("{e:#}"));
                (path, key, result)
            });
            match spawn {
                Ok(job) => self.cut_thumb.jobs.push(job),
                Err(_) => { self.cut_thumb.pending.retain(|k| *k != key); self.cut_thumb.failed.push(key); }
            }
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
    pub(super) fn tick_cut_hot(&mut self, dt: f32) {
        const RISE: f32 = 0.06;
        const FALL: f32 = 0.14;
        let target = if self.cut_mode && self.show_ui && self.cursor_inside && matches!(self.cut_drag, None | Some(CutDrag::Scrub)) {
            self.cut_clip_at(self.cursor.0, self.cursor.1).map(|(g, snd)| ((g.start * 1000.0).round() as i64, snd))
        } else {
            None
        };
        if let Some((key, snd)) = target && !self.timeline.hot.iter().any(|h| h.0 == key && h.1 == snd) {
            self.timeline.hot.push((key, snd, 0.0));
        }
        for h in &mut self.timeline.hot {
            let on = target == Some((h.0, h.1));
            h.2 = if on { (h.2 + dt / RISE).min(1.0) } else { (h.2 - dt / FALL).max(0.0) };
        }
        self.timeline.hot.retain(|h| h.2 > 0.0 || target == Some((h.0, h.1)));
    }

    pub(super) fn cut_hot_animating(&self) -> bool {
        let target = if self.cut_mode && self.show_ui && self.cursor_inside && matches!(self.cut_drag, None | Some(CutDrag::Scrub)) {
            self.cut_clip_at(self.cursor.0, self.cursor.1).map(|(g, snd)| ((g.start * 1000.0).round() as i64, snd))
        } else {
            None
        };
        self.timeline.hot.iter().any(|h| if target == Some((h.0, h.1)) { h.2 < 1.0 } else { h.2 > 0.0 })
    }

    /// The eased hover lift (0..1) of a kept clip.
    pub(super) fn cut_hot_level(&self, start: f64, snd: bool) -> f32 {
        let key = (start * 1000.0).round() as i64;
        self.timeline.hot.iter().find(|h| h.0 == key && h.1 == snd).map_or(0.0, |h| h.2)
    }

    pub(super) fn cut_clip_at(&self, x: f32, y: f32) -> Option<(crate::cut::Segment, bool)> {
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
    pub(super) fn join_picks(&self) -> Option<Vec<(f64, f64)>> {
        if self.timeline.gop { return None; }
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
    pub(super) fn cut_band_rows(&self) -> Option<RectPx> {
        let lanes = self.cut_lanes();
        self.cut.as_ref().filter(|c| c.pps > 0.0)?;
        let top = lanes.chapters.map_or(lanes.video.y, |c| c.y);
        let bottom = lanes.keys.y + lanes.keys.h;
        Some(RectPx { x: lanes.video.x, y: top, w: lanes.video.w, h: bottom - top })
    }

    /// The band's rectangle while one is being dragged, clamped to the rows
    /// it sweeps; None once it is still too small to count as a drag.
    pub(super) fn cut_band_rect(&self) -> Option<RectPx> {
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
        let mut picks = if add && gop == self.timeline.gop { self.cut_band_base.clone() } else { Vec::new() };
        for h in hits {
            if !picks.iter().any(|p| Self::same_pick(*p, h)) { picks.push(h); }
        }
        self.timeline.gop = gop;
        self.cut_picks = picks;
    }

    pub(super) fn cut_drag_to(&mut self, x: f32) {
        let lane = self.cut_lanes().video;
        let zoom = self.cut_zoom_bar();
        let scrub_target = self.cut_scrub_target(x);
        let playhead = self.t;
        let grab = self.timeline.edge_grab;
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
    pub(super) fn cut_side(&self) -> CutSide {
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
    pub(super) fn chapter_page(&self) -> (usize, usize) {
        let body = self.cut_side().body;
        if self.timeline.thumbs {
            let rows = ((body.h + 8.0) / (CHAPTER_CARD_H + 8.0)).floor().max(0.0) as usize;
            (rows * 2, 2)
        } else {
            (((body.h + 6.0) / CHAPTER_ROW_PITCH).floor().max(0.0) as usize, 1)
        }
    }

    /// The first entry on the page: `timeline.chapter_first`, clamped so the page
    /// is full and starts on a row.
    fn chapter_first_shown(&self) -> usize {
        let n = self.cut.as_ref().map_or(0, |c| c.chapters.len());
        let (fit, step) = self.chapter_page();
        let last = n.saturating_sub(fit).div_ceil(step) * step;
        (self.timeline.chapter_first.min(last) / step) * step
    }

    /// The chapter the playhead is in.
    pub(super) fn chapter_current(&self) -> Option<usize> {
        self.cut.as_ref()?.chapters.iter().rposition(|c| c.start <= self.t + 1e-6)
    }

    /// When the current chapter changes and is off the page, bring it to
    /// the middle. Otherwise the page stays where the wheel left it.
    pub(super) fn keep_chapter_visible(&mut self) {
        if !self.cut_mode { return; }
        let current = self.chapter_current();
        if current == self.timeline.chapter_seen { return; }
        self.timeline.chapter_seen = current;
        let Some(cur) = current else { return };
        let (fit, _) = self.chapter_page();
        let first = self.chapter_first_shown();
        if fit > 0 && (cur < first || cur >= first + fit) {
            self.timeline.chapter_first = cur.saturating_sub(fit / 2);
        }
    }

    /// The wheel over the chapter list: a row per 26px of travel (trackpads
    /// send many small deltas, a mouse wheel few large ones).
    pub(super) fn scroll_chapters(&mut self, dy: f32) {
        self.timeline.chapter_wheel -= dy;
        let (_, step) = self.chapter_page();
        let first = self.chapter_first_shown();
        let rows = (self.timeline.chapter_wheel / CHAPTER_WHEEL_PX).trunc();
        if rows == 0.0 { return; }
        self.timeline.chapter_wheel -= rows * CHAPTER_WHEEL_PX;
        let moved = (rows.abs() as usize) * step;
        self.timeline.chapter_first = if rows > 0.0 { first + moved } else { first.saturating_sub(moved) };
        self.timeline.chapter_first = self.chapter_first_shown();
    }

    /// Where `+` puts a chapter: the frame on screen (paused, that is the
    /// playhead; playing, the clock can be a part-frame ahead of it).
    fn chapter_here(&self) -> f64 {
        let v = &self.videos[self.active];
        if v.delivered && (v.shown_pts - self.t).abs() < 1.0 { v.shown_pts } else { self.quantize(self.t) }
    }

    /// The chapter rows (or thumbnail cards) on screen, with their chapter
    /// index: the page `chapter_first_shown` names.
    pub(super) fn cut_chapter_rows(&self) -> Vec<(RectPx, usize)> {
        let Some(cut) = &self.cut else { return Vec::new() };
        let side = self.cut_side();
        if self.workspace().side.w <= 0.0 || self.cut_tab != 0 || cut.chapters.is_empty() { return Vec::new(); }
        let body = side.body;
        let n = cut.chapters.len();
        let (fit, _) = self.chapter_page();
        let first = self.chapter_first_shown();
        // The scroll bar takes a strip on the right when there is one.
        let w = body.w - if n > fit { CHAPTER_BAR_GUTTER } else { 0.0 };
        if self.timeline.thumbs {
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
    pub(super) fn chapter_scrollbar(&self) -> Option<(RectPx, RectPx)> {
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
    pub(super) fn cut_detail_rows(&self) -> Vec<(RectPx, f64, f64, String)> {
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
    pub(super) fn build_cut_chips(&self, items: &mut Vec<Item>, canvas: Canvas) {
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

    pub(super) fn header_tabs(&self) -> RectPx { self.mode_selector().rect }

    pub(super) fn build_header(&self, items: &mut Vec<Item>) {
        use figleaf::{Rect, Shape};
        let style = HeaderStyle::get(self.header_theme);
        // HEADER_H is the export's height too (`header_matches_figma_77_778`).
        let h = self.header_layout().height;
        items.push(Item::Shape(Shape::rect(Rect::new(0., 0., self.vp.0, h)).fill(hex_color(style.panel))));
        items.push(Item::Shape(Shape::rect(Rect::new(0., h - 1., self.vp.0, 1.)).fill(mix(style.panel, 0, 0.2))));
        let can_hover = self.cursor_inside && !self.dropdown_open();
        self.mode_selector().draw(items, self.cursor, can_hover, self.processors.preview_progress(), style);
        for (r, image) in [(self.sidebar_toggle(), &style.sidebar), (self.theme_toggle(), &style.theme), (self.inspector_toggle(), &style.inspector)] {
            let button = Shape::rect(header_key_art(r));
            items.push(Item::Shape(button.paint(figleaf::Paint::Image(figleaf::ImagePaint::new(image.clone())))));
        }
    }

    pub(super) fn build_cut_hud(&self, items: &mut Vec<Item>, vp: (f32, f32)) -> std::ops::Range<usize> {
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
        if self.timeline.frames {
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
    pub(super) fn draw_cut_control(&self, items: &mut Vec<Item>, control: &Control) {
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
                    if hovered { 0xd1d1d1 } else if self.timeline.posters { 0x626262 } else { 0x383838 }));
            }
            CutAction::FrameChanges(changes) => {
                items.push(Item::Rect(RectItem { radius: 5.0, ..RectItem::new(r,
                    hex_color(if self.frame_changes == changes { 0x343838 } else { 0x1b1f22 })) }));
                ui_label(items, cx, cy, 14.0, if self.frame_changes == changes || hovered { hex_color(CUT_INK) } else { soft },
                    &control.label, Align::Center, r.w);
            }
            CutAction::TimeDisplay(frames) => {
                ui_label(items, r.x, cy, 10.0, if self.timeline.frames == frames { hex_color(CUT_INK) } else { mix(CUT_BAR, 0xffffff, 0.3) },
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

    pub(super) fn info_scroll_max(&self) -> f32 {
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
            for (r, icon, on) in [(g.list_btn, Icon::List, !self.timeline.thumbs), (g.grid_btn, Icon::Grid, self.timeline.thumbs)] {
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
                if self.timeline.thumbs {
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
    pub(super) fn build_cut_timeline(&self, items: &mut Vec<Item>) {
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
                    if !self.timeline.gop && self.cut_picks.iter().any(|(a, b, snd)| !snd && (a - g.start).abs() < 1e-3 && (b - g.end).abs() < 1e-3) {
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

impl App {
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
        self.notify(format!("Exporting {} kept clips without re-encoding…", spans.len()));
        self.source_copy = Some(Job::spawn(&self.wake, move |_cancel| {
            let mut paths = Vec::with_capacity(spans.len());
            for (i, edit) in spans.into_iter().enumerate() {
                let dest = crate::media_io::next_render_path(&path.with_file_name(format!("{stem}-{:02}.{ext}", i + 1)))
                    .map_err(|error| format!("{error:#}"));
                let dest = match dest { Ok(path) => path, Err(error) => { return Err(error); } };
                if let Err(error) = crate::media_io::export_metadata_copy(&path, &dest, edit) {
                    return Err(format!("{error:#}"));
                }
                paths.push(dest);
            }
            Ok(Cmd::OpenExportsAsSources(paths))
        }));
        true
    }

    fn cut_frame_cells(&self) -> bool {
        self.cut.as_ref().is_some_and(|c| c.pps / self.fps.max(1.0) >= 32.0)
    }

    pub(super) fn cut_encode_rail(&self) -> bool {
        self.cut_frame_cells() &&
            self.cut.as_ref().is_some_and(|c| !c.pending_gops().is_empty())
    }
}
