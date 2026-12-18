//! The Process page's seek bar in fullscreen: hidden until the pointer
//! moves, then the page's track at the foot of the picture, with a frame
//! preview over the bar while the pointer is on it (switchblade's quickview
//! seekbar: the bar fades a moment after the pointer rests, the preview
//! appears at once and is fed by its own decoder, so hovering never moves
//! the picture being reviewed).

use super::*;
use crate::player::Player;

/// Seconds the bar stays after the pointer stops moving, then its fade.
const HIDE_S: f32 = 1.5;
const FADE_S: f32 = 0.15;
/// The preview is fitted in this box at the picture's own aspect.
const THUMB_W: f32 = 280.;
const THUMB_H: f32 = 160.;
/// The decoder fits its frames to twice that, for a Retina backing.
const DECODE_W: u32 = 560;
const DECODE_H: u32 = 320;
/// How far the bar's hit band reaches above and below the bar.
const HIT_PAD: f32 = 10.;

#[derive(Default)]
pub(super) struct FullscreenBar {
    /// Last pointer motion over the fullscreen page.
    seen: Option<Instant>,
    /// The pointer is on the bar: its x and the time under it.
    hover: Option<(f32, f64)>,
    /// A press on the bar started the page's scrub.
    pub(super) scrubbing: bool,
    preview: Option<HoverDecoder>,
    /// What the preview texture holds: a decoded source frame at its pts,
    /// or a cached render's frame (its render id and pts).
    uploaded: Option<Shown>,
}

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Source(f64),
    Render(u64, f64),
}

struct HoverDecoder {
    player: Player,
    path: std::path::PathBuf,
    target: f64,
    waiting: bool,
}

impl Panel {
    /// The bar in the fullscreen picture's area: the windowed page's
    /// timeline shape (the track 10 px down), so its time mapping and marks
    /// are the same code.
    pub(super) fn fullscreen_bar_rect(&self, vp: (f32, f32)) -> RectPx {
        let area = self.fullscreen_area(vp);
        let pad = if area.w < 500. { 16. } else { 32. };
        RectPx { x: area.x + pad, y: area.y + area.h - 64., w: (area.w - 2. * pad).max(1.), h: 32. }
    }

    fn fullscreen_area(&self, vp: (f32, f32)) -> RectPx {
        self.fullscreen_split(vp).map_or(RectPx { x: 0., y: 0., w: vp.0, h: vp.1 }, |(r, _)| r)
    }

    fn bar_band(bar: RectPx) -> RectPx {
        RectPx { y: bar.y - HIT_PAD, h: bar.h + 2. * HIT_PAD, ..bar }
    }

    /// How much of the bar shows now: 1 while the pointer moves, rests on
    /// it or scrubs; fading out once the pointer has rested `HIDE_S`.
    pub(super) fn bar_alpha(&self) -> f32 {
        if self.bar.scrubbing || self.bar.hover.is_some() { return 1.; }
        let Some(seen) = self.bar.seen else { return 0. };
        let rest = seen.elapsed().as_secs_f32() - HIDE_S;
        (1. - rest.max(0.) / FADE_S).clamp(0., 1.)
    }

    /// The bar is on its way out, or its preview is decoding: keep frames coming.
    pub(super) fn bar_animating(&self) -> bool {
        let a = self.bar_alpha();
        (a > 0. && self.bar.hover.is_none() && !self.bar.scrubbing)
            || self.bar.preview.as_ref().is_some_and(|p| p.waiting)
    }

    /// Pointer motion in fullscreen. `covered` is true over the slid-in
    /// rail or inspector, which take the pointer from the bar.
    pub(crate) fn fullscreen_motion(&mut self, x: f32, y: f32, vp: (f32, f32), covered: bool) {
        if !self.open { return; }
        self.bar.seen = Some(Instant::now());
        let bar = self.fullscreen_bar_rect(vp);
        self.bar.hover = (!covered && (self.bar.scrubbing || hit(Self::bar_band(bar), x, y)))
            .then(|| (x.clamp(bar.x, bar.x + bar.w), self.timeline_time(x, bar)));
    }

    /// A press on the shown bar starts a scrub, as on the page's own.
    pub(crate) fn fullscreen_bar_press(&mut self, x: f32, y: f32, vp: (f32, f32)) -> bool {
        if !self.open || self.bar_alpha() <= 0. { return false; }
        let bar = self.fullscreen_bar_rect(vp);
        if !hit(Self::bar_band(bar), x, y) { return false; }
        self.scrubbing = true;
        self.bar.scrubbing = true;
        self.bar.seen = Some(Instant::now());
        self.seek = Some(self.timeline_time(x, bar));
        true
    }

    /// Fullscreen ended (or the page closed): the bar and its decoder go.
    pub(crate) fn end_fullscreen_bar(&mut self) {
        if self.bar.seen.is_some() || self.bar.preview.is_some() {
            self.bar = FullscreenBar::default();
        }
    }

    /// The pointer left the window.
    pub(super) fn bar_pointer_left(&mut self) {
        if !self.bar.scrubbing { self.bar.hover = None; }
    }

    /// Feed the preview: a cached render at the hovered time when the
    /// picture shows renders, else the source frame from the hover decoder.
    pub(super) fn tick_fullscreen_bar(&mut self, info: &VideoInfo, uploads: &mut Vec<Upload>, slot: usize) {
        let Some((_, target)) = self.bar.hover else { return };
        let lead = 0.1 / self.rate.max(1.);
        let render = self.show_rendered.then(|| self.viewing_frames().iter().rev()
            .find(|f| f.pts - lead <= target && target < f.pts + f.duration - lead && !f.after.is_empty()))
            .flatten();
        if let Some(f) = render {
            let shown = Shown::Render(f.render, f.pts);
            if self.bar.uploaded != Some(shown) {
                uploads.push(Upload { idx: slot, w: f.output[0], h: f.output[1], buf: f.after.clone() });
                self.bar.uploaded = Some(shown);
            }
            return;
        }
        if self.bar.preview.as_ref().is_some_and(|p| p.path != info.path || p.player.failed()) {
            self.bar.preview = None;
        }
        if self.bar.preview.is_none() {
            let (w, h) = fit_within(info.width, info.height, DECODE_W, DECODE_H);
            let Some(player) = Player::spawn(&info.path, w, h, crate::probe::vt_accel(&info.codec),
                info.rotation, crate::player::SMALL_CACHE) else { return };
            player.seek(target, true);
            self.bar.preview = Some(HoverDecoder { player, path: info.path.clone(), target, waiting: true });
        }
        let showing_render = matches!(self.bar.uploaded, Some(Shown::Render(..)));
        let p = self.bar.preview.as_mut().unwrap();
        // One frame apart is a new frame to show; a nearer move is the same
        // one, unless a render's frame has been shown in its place since.
        if (p.target - target).abs() > 0.5 / self.rate.max(1.) || (showing_render && !p.waiting) {
            p.player.seek(target, true);
            p.target = target;
            p.waiting = true;
        }
        if p.waiting && let Some((pts, buf)) = p.player.take_next() {
            p.waiting = false;
            uploads.push(Upload { idx: slot, w: p.player.w, h: p.player.h, buf });
            self.bar.uploaded = Some(Shown::Source(pts));
        }
    }

    /// The bar, its readout and the hovered frame, over the fullscreen picture.
    pub(super) fn draw_fullscreen_bar(&self, items: &mut Vec<Item>, vp: (f32, f32), slot: usize) {
        let alpha = self.bar_alpha();
        if alpha <= 0. { return; }
        let area = self.fullscreen_area(vp);
        let t = self.fullscreen_bar_rect(vp);
        // A fall of dark from the picture's foot, so the bar reads on any footage.
        let scrim = RectPx { x: area.x, y: t.y - 70., w: area.w, h: area.y + area.h - (t.y - 70.) };
        items.push(Item::Rect(RectItem { fade_up: true, ..RectItem::new(scrim, [0., 0., 0., 0.75 * alpha]) }));
        self.draw_seek_track(items, t, alpha);
        let ink = |c: [f32; 4]| [c[0], c[1], c[2], c[3] * alpha];
        let output = crate::cut::output_time(&self.keeps, self.time);
        let cy = t.y + 30.;
        ui_label(items, t.x, cy, 11., ink(hex_color(0xe6e6e6)),
            format!("{} / {}", fmt_time(output), fmt_time(self.out_duration())), Align::Left, t.w * 0.5);
        ui_label(items, t.x + t.w, cy, 10., ink(hex_color(0xa0a0a0)),
            format!("FRAME {} / {}", (output * self.rate).round() as i64,
                (self.out_duration() * self.rate).round() as i64), Align::Right, t.w * 0.45);
        let Some((x, target)) = self.bar.hover else { return };
        // The time under the pointer, on the track.
        items.push(Item::Rect(RectItem::new(RectPx { x: x - 0.5, y: t.y + 6., w: 1., h: 16. }, [1., 1., 1., 0.8])));
        let at = crate::cut::output_time(&self.keeps, target);
        let dims = match self.bar.uploaded {
            Some(Shown::Render(id, _)) => self.viewing_frames().iter().find(|f| f.render == id).map(|f| f.output),
            Some(Shown::Source(_)) => Some(self.source_dims),
            None => None,
        };
        let label_y;
        if let Some(dims) = dims.filter(|d| d[0] > 0 && d[1] > 0) {
            let box_w = THUMB_W.min(area.w * 0.5);
            let fit = crate::canvas::fit_rect((dims[0], dims[1]), RectPx { x: 0., y: 0., w: box_w, h: THUMB_H });
            let r = RectPx {
                x: (x - fit.w / 2.).clamp(area.x + 4., (area.x + area.w - fit.w - 4.).max(area.x + 4.)),
                y: t.y - 14. - fit.h, w: fit.w, h: fit.h,
            };
            items.push(Item::Rect(RectItem { radius: 4., ..RectItem::new(
                RectPx { x: r.x - 1., y: r.y - 1., w: r.w + 2., h: r.h + 2. }, [0.85, 0.85, 0.9, 0.7]) }));
            CanvasVideo::source(slot, r).draw(items, true);
            label_y = r.y + r.h - 12.;
        } else {
            label_y = t.y - 14.;
        }
        let mut label = TextItem::new(x.clamp(area.x + 40., area.x + area.w - 40.), label_y, 11.,
            hex_color(0xffffff), fmt_time(at));
        label.align = Align::Center;
        label.valign = VAlign::Middle;
        label.interface = true;
        label.bg = Some(TextBg { radius: 4., pad_x: 6., pad_y: 2., ..TextBg::new([0., 0., 0., 0.8]) });
        items.push(Item::Text(label));
    }
}

/// `w × h` scaled down (never up) to fit `max_w × max_h`, even-sided.
fn fit_within(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let (w, h) = (w.max(1) as f64, h.max(1) as f64);
    let s = (max_w as f64 / w).min(max_h as f64 / h).min(1.);
    let even = |v: f64| ((v * s / 2.).round() as u32 * 2).max(2);
    (even(w), even(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_decoder_fits_the_preview_box_and_never_upscales() {
        assert_eq!(fit_within(3840, 2160, DECODE_W, DECODE_H), (560, 316));
        assert_eq!(fit_within(1080, 1920, DECODE_W, DECODE_H), (180, 320));
        assert_eq!(fit_within(320, 180, DECODE_W, DECODE_H), (320, 180));
    }

    fn panel() -> Panel {
        let mut p = Panel::default();
        p.enter();
        p.source_dims = [320, 180];
        p.duration = 10.;
        p.fps = 30.;
        p.rate = 30.;
        p
    }

    #[test]
    fn motion_reveals_the_bar_and_a_press_on_it_scrubs() {
        let mut p = panel();
        let vp = (1280., 800.);
        let bar = p.fullscreen_bar_rect(vp);
        let (mid, y) = (bar.x + bar.w / 2., bar.y + 14.);
        assert_eq!(p.bar_alpha(), 0.);
        assert!(!p.fullscreen_bar_press(mid, y, vp), "a hidden bar takes no press");
        p.fullscreen_motion(640., 300., vp, false);
        assert_eq!(p.bar_alpha(), 1.);
        assert!(p.bar.hover.is_none() && p.bar_animating(), "shown, and counting down to its fade");
        p.fullscreen_motion(mid, y, vp, true);
        assert!(p.bar.hover.is_none(), "the slid-in rail covers the bar");
        p.fullscreen_motion(mid, y, vp, false);
        assert!(p.bar.hover.is_some_and(|(_, t)| (t - 5.).abs() < 0.1));
        assert!(p.fullscreen_bar_press(mid, y, vp));
        assert!((p.take_seek().unwrap() - 5.).abs() < 0.1);
        // A drag that leaves the band still scrubs the bar it started on.
        assert!(p.pointer(bar.x + bar.w / 4., bar.y - 200., PageViewport::new(vp, false)));
        assert!((p.take_seek().unwrap() - 2.5).abs() < 0.1);
        assert!(p.release() && !p.bar.scrubbing);
        p.end_fullscreen_bar();
        assert_eq!(p.bar_alpha(), 0.);
    }

    #[test]
    fn an_error_holds_the_fullscreen_log_until_it_is_closed() {
        let mut p = panel();
        let vp = (1280., 800.);
        assert!(p.fullscreen_split(vp).is_none(), "no render, no log");
        p.log_push(LogKind::Info, "fine");
        assert!(p.fullscreen_split(vp).is_none());
        p.log_push(LogKind::Error, "boom");
        let (_, log) = p.fullscreen_split(vp).expect("an error keeps the log up");
        let copy = RenderLog::copy_rect(log, true);
        assert!(p.fullscreen_log_click(copy.x + 5., copy.y + 5., vp));
        assert!(p.fullscreen_split(vp).is_some(), "Copy leaves the log up");
        let close = RenderLog::close_rect(log);
        assert!(p.fullscreen_log_click(close.x + 5., close.y + 5., vp));
        assert!(p.fullscreen_split(vp).is_none());
    }
}
