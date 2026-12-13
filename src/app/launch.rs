use super::*;

/// The launch window's state (R23): the measured mark and plate, the
/// backdrop video, the recent row and the drag-over highlight.
pub(super) struct LaunchState {
    /// A file drag is hovering the window — brightens the launch
    /// window's drop targets. winit reports no drop POSITION, so the
    /// whole window is one target and both zones light together.
    pub(super) drag_hover: bool,
    /// Width / height of the wordmark texture, handed over by the
    /// renderer once it has decoded the image (`Gpu::logo_aspect`). The
    /// placeholder only ever shows in tests, which draw no pixels.
    logo_aspect: f32,
    /// The launch plate's pixel size and the v of its measured horizon,
    /// handed over by the renderer the same way (`Gpu::plate_horizon`).
    plate_size: (f32, f32),
    plate_horizon: f32,
    /// False for launches with arguments: the empty window shows only the logo.
    pub(super) video_splash: bool,
    /// The launch backdrop video (none when the asset is missing or failed
    /// to decode: the still plate stays), and its decoder while
    /// the launch window is up.
    pub(super) backdrop_src: Option<VideoInfo>,
    pub(super) backdrop: Option<Backdrop>,
    /// The launch window's recent row (`recent.rs`).
    pub(super) recent: RecentRow,
}

impl LaunchState {
    /// The values `App::new` gave these fields.
    pub(super) fn new() -> Self {
        Self {
            drag_hover: false,
            logo_aspect: 3.0,
            plate_size: (1448.0, 1086.0),
            plate_horizon: 0.616,
            video_splash: true,
            backdrop_src: None,
            backdrop: None,
            recent: RecentRow::default(),
        }
    }
}

/// One recent file on its way to (or on) the launch window.
pub(super) struct RecentTile {
    /// The group's clips in slot order; `clips[i]` is `paths[i]`'s.
    pub(super) paths: recent::Group,
    pub(super) clips: Vec<RecentClip>,
}

/// One clip of a recent group, as its thumbnail worker reports it.
pub(super) struct RecentClip {
    /// Filled in by the thumbnail worker, with the frame.
    pub(super) info: Option<VideoInfo>,
    pub(super) rgba: Option<Vec<u8>>,
    /// The worker gave up (moved, deleted, unreadable): the clip drops
    /// out of the stack, and the tile once every clip has.
    pub(super) failed: bool,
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
pub(super) struct RecentRow {
    /// The list as last read (`set_recent`); `stale` until the launch
    /// window picks it up.
    pub(super) groups: Vec<recent::Group>,
    pub(super) stale: bool,
    pub(super) tiles: Vec<RecentTile>,
    pub(super) workers: Vec<Job<recent::ThumbResult>>,
    /// Which clip's frame each atlas cell holds (tile `slot` owns cells
    /// `slot * STACK..`), so a cell is uploaded only when what it shows
    /// changes.
    pub(super) atlas: Vec<Option<std::path::PathBuf>>,
    /// Tile rects from the last launch frame, for hit testing — indexed
    /// like `shown()`.
    pub(super) hits: Vec<RectPx>,
    pub(super) hover: Option<usize>,
    /// Each slot's hover lift, 0..1, eased toward `hover` over
    /// `TILE_LIFT_S` by `tick`: the tile scales up about its centre as
    /// it rises. Indexed like `shown()`.
    pub(super) lift: Vec<f32>,
}

impl RecentRow {
    /// Advance every slot's lift toward its target. True while any is
    /// still moving, so the launch loop keeps redrawing.
    pub(super) fn animate(&mut self, dt: f32) -> bool {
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

    /// Pick up a new list: keep tiles already probed, spawn workers for
    /// the rest.
    pub(super) fn refresh(&mut self, wake: &crate::player::Notify) {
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
            self.workers.extend(recent::spawn_thumbs(&fresh, wake));
        }
        self.hover = None;
    }

    /// Take whatever the workers finished.
    pub(super) fn drain(&mut self) {
        let mut done = Vec::new();
        self.workers.retain_mut(|job| match job.poll() {
            job::Poll::Ready(r) => { done.push(r); false }
            job::Poll::Pending => true,
            job::Poll::Gone => false,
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
    pub(super) fn uploads(&mut self) -> Vec<ThumbUpload> {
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

    pub(super) fn hit(&self, x: f32, y: f32) -> Option<usize> {
        self.hits.iter().position(|r| contains(*r, x, y))
    }
}

pub(super) struct Backdrop {
    player: Player,
    t: f64,
}

impl App {
    pub fn set_logo_aspect(&mut self, aspect: f32) {
        self.launch.logo_aspect = aspect;
    }

    /// The plate's proportions and horizon, measured by the renderer.
    pub fn set_plate(&mut self, size: (f32, f32), horizon: f32) {
        self.launch.plate_size = size;
        self.launch.plate_horizon = horizon;
    }

    /// The recent list (`recent::load`), most recent first. The launch
    /// window re-reads it the next time it draws.
    pub fn set_recent(&mut self, groups: Vec<recent::Group>) {
        self.launch.recent.groups = groups;
        self.launch.recent.stale = true;
    }

    /// The files behind the launch window's nth recent tile, in slot
    /// order, less any that have gone missing.
    pub fn recent_group(&self, n: usize) -> Option<Vec<std::path::PathBuf>> {
        let i = *self.launch.recent.shown().get(n)?;
        Some(self.launch.recent.tiles[i].live_paths())
    }

    pub(super) fn open_recent(&mut self, n: usize) {
        if n < self.launch.recent.shown().len() {
            self.cmds.push(Cmd::OpenRecent(n));
        }
    }

    /// The video the launch window plays as its floor (probed by main).
    pub fn set_backdrop(&mut self, info: VideoInfo) {
        self.launch.backdrop_src = Some(info);
    }

    /// Whether the launch window animates its plate. Off (any command-line
    /// argument) leaves the bare centered mark and no backdrop decoder.
    pub fn set_video_splash(&mut self, enabled: bool) {
        self.launch.video_splash = enabled;
        if !enabled {
            self.launch.backdrop = None;
            self.launch.backdrop_src = None;
        }
    }

    /// A backdrop frame goes back to its decoder's pool.
    /// Advance the backdrop's clock and take the frame now due, spawning
    /// the decoder on the launch window's first frame.
    pub(super) fn tick_backdrop(&mut self, dt: f32) -> Option<Upload> {
        let src = self.launch.backdrop_src.as_ref()?;
        // Nobody can see the floor: hold the clock and take nothing. The
        // full queue stalls the reader, so a hidden launch window costs no
        // decode, and it resumes where it left off.
        if self.hidden {
            return None;
        }
        if self.launch.backdrop.is_none() {
            let player = Player::spawn(
                &src.path,
                src.width,
                src.height,
                crate::probe::vt_accel(&src.codec),
                src.rotation,
                crate::player::SMALL_CACHE,
            )?;
            self.launch.backdrop = Some(Backdrop { player, t: 0.0 });
        }
        let b = self.launch.backdrop.as_mut()?;
        if b.player.failed() {
            log::warn!("launch backdrop failed to decode; keeping the still plate");
            self.launch.backdrop = None;
            self.launch.backdrop_src = None;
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

    /// The launch window: the brand's grid-floor plate, the mark
    /// standing on its horizon with its reflection running out across
    /// the floor, and one line asking for a clip. This is the design
    /// system's `Splash` surface (Abner > Components > Splash); the
    /// geometry notes there and the code here are the same numbers.
    /// (2b's A/B drop targets, terminal hint and keycap legend are gone
    /// for now — one clip already plays, so there is no half-filled pair
    /// to explain.) No video items, so it renders with zero streams
    /// loaded.
    pub(super) fn launch_frame(&mut self, vp: (f32, f32)) -> FrameDesc {
        let (w, h) = vp;
        let mut items: Vec<Item> = Vec::new();

        if !self.launch.video_splash {
            let lw = (w * 0.34).clamp(240.0, 460.0).min((w - 96.0).max(1.0));
            let lh = lw / self.launch.logo_aspect;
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
        let lh = lw / self.launch.logo_aspect;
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
            let (pw, ph) = self.launch.plate_size;
            let k = (w / pw).max(h / ph);
            let (dw, dh) = (pw * k, ph * k);
            let y = (h * HORIZON_Y - dh * self.launch.plate_horizon).clamp(h - dh, 0.0);
            horizon = y + dh * self.launch.plate_horizon;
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
        let (msg, col) = if self.launch.drag_hover {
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
        self.launch.recent.hits.clear();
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
    pub(super) fn push_recent_row(&mut self, items: &mut Vec<Item>, w: f32, top: f32, bottom: f32) {
        let shown = self.launch.recent.shown();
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
            let t = &self.launch.recent.tiles[i];
            let stack = t.stack();
            let rest = RectPx { x: x0 + slot as f32 * (TILE_W + TILE_GAP), y: ty, w: TILE_W, h: TILE_H };
            // The hovered tile grows about its centre by `TILE_LIFT`,
            // eased in and out; the stack and chips follow because they
            // are laid out from `r`. The hit rect stays the resting one,
            // so the edge can't flicker as the tile crosses it.
            let lift = self.launch.recent.lift.get(slot).copied().unwrap_or(0.0);
            let eased = lift * lift * (3.0 - 2.0 * lift);
            let k = 1.0 + TILE_LIFT * eased;
            let r = RectPx {
                x: rest.x - rest.w * (k - 1.0) / 2.0,
                y: rest.y - rest.h * (k - 1.0) / 2.0,
                w: rest.w * k,
                h: rest.h * k,
            };
            let hot = self.launch.recent.hover == Some(slot);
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
            self.launch.recent.hits.push(rest);
        }
    }
}
