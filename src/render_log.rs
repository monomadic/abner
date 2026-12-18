//! The Render Log pane: what a render or an export reported, as a header
//! (state lamp, title, where the job stands, close), the progress as the
//! header's rule, and the log rows in the mono face. The Process page, the
//! Export page and the fullscreen view during a job draw the same pane into
//! whatever rectangle they give it; one set of rectangles is drawn and hit.

use crate::app::{hex_color, ui_label, MONO_ADV};
use crate::render::{Align, Item, RectItem, RectPx, TextItem, VAlign};
use std::cell::Cell;

pub(crate) const PITCH: f32 = 15.0;
pub(crate) const HEADER_H: f32 = 30.0;
const PX: f32 = 10.0;
/// The time column ahead of each line.
const STAMP_W: f32 = 52.0;
const KEPT: usize = 400;
const RED: u32 = 0xff5a5f;
pub(crate) const BLUE: u32 = 0x1580de;
pub(crate) const AMBER: u32 = 0xe6ac69;
pub(crate) const GREEN: u32 = 0x3ecf6e;
pub(crate) const GREY: u32 = 0x6b6e73;
pub(crate) const IDLE: u32 = 0x3a3d42;

/// The pane's height for `rows` log rows.
pub(crate) fn height(rows: usize) -> f32 {
    HEADER_H + 8.0 + rows as f32 * PITCH + 7.0
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Kind { Start, Info, Warning, Error }

pub(crate) struct Line {
    /// Seconds into its job.
    pub at: f64,
    pub kind: Kind,
    pub text: String,
}

/// What the header says this frame, and the job's live line.
pub(crate) struct Head {
    /// The lamp's colour and the words beside the close button.
    pub lamp: u32,
    pub state: String,
    pub failed: bool,
    /// The total bar; `None` with a live line is activity without a share.
    pub fraction: Option<f32>,
    /// The working frame's own bar, under the total.
    pub step: Option<f32>,
    /// Time into the job and the line that follows it, while it runs.
    pub live: Option<(f64, String)>,
    pub closable: bool,
    /// Whether the header carries the Copy button (the owner handles its press).
    pub copyable: bool,
    /// Width at the header's right end the owner draws its own buttons in.
    pub tools: f32,
}

pub(crate) struct RenderLog {
    pub lines: Vec<Line>,
    /// Hidden until a job is asked for; closing keeps the lines.
    pub shown: bool,
    /// How far back from the newest line, in px.
    pub scroll: f32,
    /// Characters a row held when last drawn: what a line wraps to.
    cols: Cell<usize>,
    /// Copy was pressed and the pointer has not left the button since:
    /// it reads "Copied" until then.
    copied: Cell<bool>,
}

impl Default for RenderLog {
    fn default() -> Self {
        Self { lines: vec![], shown: false, scroll: 0.0, cols: Cell::new(120), copied: Cell::new(false) }
    }
}

/// A log line as rows of at most `cols` characters, broken at spaces; a
/// word longer than a row is cut. The log is set in the bundled mono face,
/// whose advance is the one number the app knows, and every row still
/// carries a measured `max_width`.
pub(crate) fn wrap_cols(text: &str, cols: usize) -> Vec<String> {
    let cols = cols.max(8);
    let mut rows: Vec<String> = vec![];
    for word in text.split(' ') {
        let mut word: Vec<char> = word.chars().collect();
        if let Some(row) = rows.last_mut() && row.chars().count() + 1 + word.len() <= cols {
            row.push(' ');
            row.extend(word);
            continue;
        }
        while word.len() > cols {
            rows.push(word.drain(..cols).collect());
        }
        rows.push(word.into_iter().collect());
    }
    rows
}

impl RenderLog {
    /// Add `text`, one line per line of it. While the reader has scrolled
    /// back, the rows on screen stay where they are.
    pub fn push(&mut self, kind: Kind, at: f64, text: &str) {
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let line = line.trim_end();
            if self.scroll > 0.0 {
                self.scroll += PITCH * wrap_cols(line, self.cols.get()).len() as f32;
            }
            self.lines.push(Line { at, kind, text: line.into() });
        }
        let extra = self.lines.len().saturating_sub(KEPT);
        self.lines.drain(..extra);
    }
    /// The log's rows inside `panel`.
    pub fn body(panel: RectPx) -> RectPx {
        if panel.h <= 0.0 { return panel; }
        RectPx { x: panel.x + 1.0, y: panel.y + HEADER_H + 8.0, w: (panel.w - 2.0).max(1.0),
            h: (panel.h - HEADER_H - 15.0).max(0.0) }
    }
    pub fn close_rect(panel: RectPx) -> RectPx {
        if panel.h <= 0.0 { return panel; }
        RectPx { x: panel.x + panel.w - 28.0, y: panel.y + 4.0, w: 22.0, h: 22.0 }
    }
    /// The header's Copy button: left of the close button when there is
    /// one, else at the header's right end.
    pub fn copy_rect(panel: RectPx, closable: bool) -> RectPx {
        if panel.h <= 0.0 { return panel; }
        let w = 52.0;
        let right = if closable { Self::close_rect(panel).x - 6.0 } else { panel.x + panel.w - 8.0 };
        RectPx { x: right - w, y: panel.y + 5.0, w, h: 20.0 }
    }
    /// The whole log as plain text, one line per line, each after its time
    /// into the job; a blank line before every job but the first.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for (n, l) in self.lines.iter().enumerate() {
            if n > 0 && l.kind == Kind::Start { out.push('\n'); }
            let tag = match l.kind { Kind::Error => "ERROR ", Kind::Warning if !l.text.starts_with("Warning") => "WARNING ", _ => "" };
            out.push_str(&format!("{:>7}  {tag}{}\n", stamp(l.at), l.text));
        }
        out
    }
    /// Put the whole log on the pasteboard. Main thread.
    pub fn copy(&self) {
        crate::open::copy_text(&self.text());
        self.copied.set(true);
    }
    fn rows(&self, live: bool) -> usize {
        let cols = self.cols.get();
        self.lines.iter().map(|l| wrap_cols(&l.text, cols).len()).sum::<usize>() + live as usize
    }
    pub fn overflow(&self, panel: RectPx, live: bool) -> f32 {
        (self.rows(live) as f32 * PITCH - Self::body(panel).h).max(0.0)
    }
    /// The wheel over the rows, to the pixel: up reads back.
    pub fn wheel(&mut self, dy: f32, panel: RectPx, live: bool) {
        self.scroll = (self.scroll + dy).clamp(0.0, self.overflow(panel, live));
    }

    /// Paint the pane into `panel`. `restore` is the clip in force around
    /// it, put back after the rows' own.
    pub fn draw(&self, items: &mut Vec<Item>, panel: RectPx, cursor: Option<(f32, f32)>, head: &Head, restore: Option<RectPx>) {
        let r = panel;
        if r.h <= 0.0 || r.w <= 0.0 { return; }
        let secondary = hex_color(0xa4a7ad);
        let accent = hex_color(BLUE);
        let red = hex_color(RED);
        items.push(Item::Rect(RectItem { radius: 9.0, border_w: 1.0,
            border_color: hex_color(if head.failed { 0x5a2326 } else { 0x26282b }),
            ..RectItem::new(r, hex_color(0x08080a)) }));
        let strip = RectPx { x: r.x + 1.0, y: r.y + 1.0, w: r.w - 2.0, h: HEADER_H - 1.0 };
        items.push(Item::Rect(RectItem { radius: 8.0, ..RectItem::new(strip, hex_color(0x111214)) }));
        // Square the header's lower corners off against the rule.
        items.push(Item::Rect(RectItem::new(RectPx { y: strip.y + 10.0, h: strip.h - 10.0, ..strip }, hex_color(0x111214))));
        let cy = r.y + HEADER_H / 2.0;
        items.push(Item::Rect(RectItem { radius: 3.5,
            ..RectItem::new(RectPx { x: r.x + 13.0, y: cy - 3.5, w: 7.0, h: 7.0 }, hex_color(head.lamp)) }));
        ui_label(items, r.x + 28.0, cy, 11.0, hex_color(0xededed), "Render Log", Align::Left, 90.0);
        let close = Self::close_rect(r);
        let mut right = r.x + r.w - 12.0;
        if head.closable {
            let over = cursor.is_some_and(|(x, y)| crate::app::contains(close, x, y));
            if over {
                items.push(Item::Rect(RectItem { radius: 5.0, ..RectItem::new(close, hex_color(0x26282b)) }));
            }
            ui_label(items, close.x + close.w / 2.0, close.y + close.h / 2.0 - 0.5, 15.0,
                hex_color(if over { 0xffffff } else { 0x8a8d92 }), "×", Align::Center, close.w);
            right = close.x - 10.0;
        }
        if head.copyable && !self.lines.is_empty() {
            let copy = Self::copy_rect(r, head.closable);
            let over = cursor.is_some_and(|(x, y)| crate::app::contains(copy, x, y));
            if !over { self.copied.set(false); }
            items.push(Item::Rect(RectItem { radius: 5.0, border_w: 1.0, border_color: hex_color(0x2c2e32),
                ..RectItem::new(copy, hex_color(if over { 0x26282b } else { 0x18191c })) }));
            let (label, ink) = if self.copied.get() { ("Copied", GREEN) } else { ("Copy", if over { 0xffffff } else { 0xb8bbc0 }) };
            ui_label(items, copy.x + copy.w / 2.0, copy.y + copy.h / 2.0, 10.0, hex_color(ink), label, Align::Center, copy.w - 4.0);
            right = copy.x - 10.0;
        }
        right -= head.tools;
        if !head.state.is_empty() {
            ui_label(items, right, cy, 10.0, if head.failed { red } else { secondary }, head.state.as_str(),
                Align::Right, (right - r.x - 120.0).max(1.0));
        }
        // The header's rule is the total bar; the frame bar rides under it.
        let track = RectPx { x: r.x + 1.0, y: r.y + HEADER_H, w: r.w - 2.0, h: 2.0 };
        items.push(Item::Rect(RectItem::new(track, hex_color(if head.failed { 0x5a2326 } else { 0x202225 }))));
        let fill = if let Some(fraction) = head.fraction {
            Some(RectPx { w: track.w * fraction.clamp(0.0, 1.0), ..track })
        } else if head.live.is_some() {
            // Unknown work must not look like repeatedly completing work.
            // Keep a steady activity mark until a measured fraction arrives.
            Some(RectPx { w: 6.0_f32.min(track.w), ..track })
        } else { None };
        if let Some(fill) = fill && fill.w > 0.0 {
            items.push(Item::Rect(RectItem::new(fill, accent)));
        }
        if let Some(step) = head.step && step > 0.0 {
            items.push(Item::Rect(RectItem::new(RectPx { y: track.y + track.h, w: track.w * step.min(1.0), ..track },
                [accent[0], accent[1], accent[2], 0.55])));
        }
        // The log: newest at the bottom, the live line last while the job
        // runs, scrolled to the pixel inside its own clip.
        let area = Self::body(r);
        let text_x = area.x + 11.0 + STAMP_W;
        let text_w = (area.x + area.w - 14.0 - text_x).max(1.0);
        let cols = ((text_w - 4.0) / (PX * MONO_ADV)).floor().max(8.0) as usize;
        self.cols.set(cols);
        // (time on a line's first row, kind, text); `None` is the live line.
        let mut rows: Vec<(Option<f64>, Option<Kind>, String)> = vec![];
        for l in &self.lines {
            for (n, row) in wrap_cols(&l.text, cols).into_iter().enumerate() {
                rows.push(((n == 0).then_some(l.at), Some(l.kind), row));
            }
        }
        if let Some((at, line)) = &head.live {
            rows.push((Some(*at), None, line.clone()));
        }
        let height = rows.len() as f32 * PITCH;
        let scroll = self.scroll.min((height - area.h).max(0.0));
        let top = if height > area.h { area.y + area.h - height + scroll } else { area.y };
        items.push(Item::Clip(Some(area)));
        for (n, (at, kind, text)) in rows.iter().enumerate() {
            let y = top + n as f32 * PITCH;
            if y + PITCH <= area.y || y >= area.y + area.h { continue; }
            let cy = y + PITCH / 2.0;
            let color = match kind {
                Some(Kind::Start) => hex_color(0xededed),
                Some(Kind::Info) => secondary,
                Some(Kind::Warning) => hex_color(AMBER),
                Some(Kind::Error) => hex_color(0xffb0b2),
                None => accent,
            };
            match kind {
                // An error is a red band with a bar down its edge.
                Some(Kind::Error) => {
                    items.push(Item::Rect(RectItem::new(RectPx { x: area.x, y, w: area.w, h: PITCH }, hex_color(0x3a1114))));
                    items.push(Item::Rect(RectItem::new(RectPx { x: area.x, y, w: 2.0, h: PITCH }, red)));
                }
                // Each job starts under a hairline.
                Some(Kind::Start) if n > 0 && at.is_some() => {
                    items.push(Item::Rect(RectItem::new(RectPx { x: area.x + 11.0, y, w: area.w - 22.0, h: 1.0 }, hex_color(0x1d1f22))));
                }
                _ => {}
            }
            if let Some(at) = at {
                items.push(Item::Text(TextItem { regular: true, align: Align::Right, valign: VAlign::Middle,
                    max_width: Some(STAMP_W),
                    ..TextItem::new(text_x - 12.0, cy, PX, hex_color(if *kind == Some(Kind::Error) { 0xc46a6d } else { 0x5c5f64 }),
                        stamp(*at)) }));
            }
            items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle, max_width: Some(text_w),
                ..TextItem::new(text_x, cy, PX, color, text.as_str()) }));
        }
        items.push(Item::Clip(restore));
        if height > area.h {
            let h = (area.h * area.h / height).max(10.0);
            let y = area.y + (area.h - h) * (1.0 - scroll / (height - area.h));
            items.push(Item::Rect(RectItem { radius: 1.5,
                ..RectItem::new(RectPx { x: area.x + area.w - 6.0, y, w: 3.0, h }, hex_color(0x3a3d42)) }));
        }
    }
}

/// Seconds into a job; a long export reads in minutes.
fn stamp(at: f64) -> String {
    if at < 600.0 { format!("{at:.1}s") } else { format!("{}:{:02}", at as u64 / 60, at as u64 % 60) }
}

/// Fullscreen while a job runs: the picture's area and the log's, in place
/// of the black bars. A picture wider than the window keeps its width and
/// the log takes the strip under it; a narrower one (portrait) sits on the
/// left with the log down the right.
pub(crate) fn fullscreen_split(vp: (f32, f32), dims: (u32, u32)) -> (RectPx, RectPx) {
    let full = RectPx { x: 0.0, y: 0.0, w: vp.0, h: vp.1 };
    let fit = crate::canvas::fit_rect(dims, full);
    let pad = 10.0;
    if vp.0 - fit.w <= vp.1 - fit.h {
        let h = (vp.1 - fit.h).max(height(5) + 2.0 * pad).min(vp.1 * 0.45);
        (RectPx { h: vp.1 - h, ..full },
         RectPx { x: pad, y: vp.1 - h + pad, w: (vp.0 - 2.0 * pad).max(1.0), h: (h - 2.0 * pad).max(1.0) })
    } else {
        let w = (vp.0 - fit.w).max(380.0).min(vp.0 * 0.5);
        (RectPx { w: vp.0 - w, ..full },
         RectPx { x: vp.0 - w + pad, y: pad, w: (w - 2.0 * pad).max(1.0), h: (vp.1 - 2.0 * pad).max(1.0) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_wrap_at_spaces_and_cut_only_what_cannot_fit() {
        assert_eq!(wrap_cols("one two three /a/very/long/path", 9), ["one two", "three", "/a/very/l", "ong/path"]);
        assert_eq!(wrap_cols("short", 40), ["short"]);
    }

    #[test]
    fn fullscreen_puts_the_log_under_a_wide_picture_and_beside_a_tall_one() {
        let vp = (1600.0, 1000.0);
        let (picture, log) = fullscreen_split(vp, (1920, 1080));
        assert_eq!((picture.x, picture.y, picture.w), (0.0, 0.0, vp.0));
        assert!(log.y >= picture.y + picture.h && log.y + log.h <= vp.1 && log.h >= height(5));
        let (picture, log) = fullscreen_split(vp, (1080, 1920));
        assert_eq!((picture.x, picture.y, picture.h), (0.0, 0.0, vp.1));
        assert!(log.x >= picture.x + picture.w && log.x + log.w <= vp.0 && log.h > 900.0);
        // The portrait picture keeps its full height: only black gave way.
        assert!((crate::canvas::fit_rect((1080, 1920), picture).h - vp.1).abs() < 0.01);
    }

    #[test]
    fn copy_takes_every_line_with_its_time_and_kind() {
        let mut log = RenderLog::default();
        log.push(Kind::Start, 0.0, "Render 1");
        log.push(Kind::Info, 1.25, "decoding\nconverting");
        log.push(Kind::Error, 2.0, "boom");
        log.push(Kind::Start, 0.0, "Render 2");
        assert_eq!(log.text(), "   0.0s  Render 1\n   1.2s  decoding\n   1.2s  converting\n   2.0s  ERROR boom\n\n   0.0s  Render 2\n");
        let panel = RectPx { x: 0.0, y: 0.0, w: 600.0, h: height(4) };
        let (copy, close) = (RenderLog::copy_rect(panel, true), RenderLog::close_rect(panel));
        assert!(copy.x + copy.w <= close.x && copy.y >= panel.y && copy.y + copy.h <= panel.y + HEADER_H);
        let alone = RenderLog::copy_rect(panel, false);
        assert!(alone.x > copy.x && alone.x + alone.w <= panel.w);
    }

    #[test]
    fn new_lines_leave_a_scrolled_view_where_it_is() {
        let mut log = RenderLog::default();
        let panel = RectPx { x: 0.0, y: 0.0, w: 900.0, h: height(4) };
        for n in 0..10 { log.push(Kind::Info, n as f64, &format!("line {n}")); }
        assert_eq!(log.overflow(panel, false), 6.0 * PITCH);
        log.wheel(2.5 * PITCH, panel, false);
        log.push(Kind::Error, 11.0, "first\nsecond");
        assert_eq!(log.scroll, 4.5 * PITCH);
        log.wheel(-1e4, panel, false);
        assert_eq!(log.scroll, 0.0);
        log.wheel(1e4, panel, true);
        assert_eq!(log.scroll, 9.0 * PITCH);
    }
}
