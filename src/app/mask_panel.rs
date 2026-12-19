//! The in-place mask editor's right panel (Figma "Abner v2", Processor
//! inspector 876:7536 Manual and 876:7770 Automatic): a title, an Automatic |
//! Manual picker (the app's joined `segmented` control; Automatic is where the
//! editor opens), then the brush or the autodetect setup. One layout serves
//! drawing and hit testing; the panel's buttons are ordinary `Control`s.
use super::*;
use figleaf::{paint::Align as Place, Shape, StrokeAlign, Text};

/// figleaf font slots (render.rs): SF Pro Medium, SF Pro, JetBrains Mono.
const MEDIUM: usize = 1;
const REGULAR: usize = 2;
const MONO: usize = 3;

const PAD_X: f32 = 16.;
const PAD_TOP: f32 = 20.;
/// Between sections, as the mock's 18px stack gap.
const GAP: f32 = 18.;
const OPTION_H: f32 = 23.;
const MODE_H: f32 = 29.;
const CTA_H: f32 = 37.;
const SHORTCUT_PITCH: f32 = 22.;

const SURFACE: u32 = 0x0a0a0a;
const SURFACE_HOVER: u32 = 0x1a1a1a;
const BORDER: u32 = 0x303234;
const INK: u32 = 0xc8c8c8;
const INK_STRONG: u32 = 0xf0f0f0;
const TITLE: u32 = 0xf4f3ed;
const CAPTION: u32 = 0xa0a0a0;
const HEAD: u32 = 0x8c8c8c;
const BRUSH_FILL: u32 = 0x007be5;
const CTA: u32 = 0x0059ff;
const CTA_HOVER: u32 = 0x2874ff;
const SWITCH_ON: u32 = 0xff9d00;
const DISABLED: u32 = 0x5a5a5a;

/// The shortcuts box: key, what it does. `[`/`]` size the brush here
/// (Rob, 2026-12-18), not playback speed.
pub(super) const MASK_SHORTCUTS: [(&str, &str); 7] = [
    ("drag", "paint"), ("B  E", "paint, erase"), ("[  ]", "brush size"), ("⌘Z", "undo"),
    ("D", "autodetect"), ("Enter", "save, render frame"), ("esc", "discard"),
];

/// What both modes share: the title block and the mode switch.
pub(super) struct PanelTop {
    pub(super) panel: RectPx,
    pub(super) x: f32,
    pub(super) w: f32,
    pub(super) modes: [RectPx; 2],
    pub(super) caption: RectPx,
    /// Where the mode's own sections start.
    pub(super) body: f32,
}

pub(super) struct ManualLayout {
    /// Paint | Erase, a joined picker.
    pub(super) tool_head: RectPx,
    pub(super) tools: [RectPx; 2],
    pub(super) size_row: RectPx,
    pub(super) size_value: RectPx,
    pub(super) brush_track: RectPx,
    pub(super) presets: [RectPx; 4],
    pub(super) mask_head: RectPx,
    pub(super) files: [RectPx; 4],
    pub(super) coverage: RectPx,
    pub(super) keys_head: RectPx,
    pub(super) keys: RectPx,
}

pub(super) struct AutoLayout {
    pub(super) constrain: RectPx,
    pub(super) switch: RectPx,
    pub(super) range_head: RectPx,
    /// Whole clip, around the playhead: the whole row is the hit target.
    pub(super) radios: [RectPx; 2],
    pub(super) range_note: RectPx,
    pub(super) frames_row: RectPx,
    pub(super) frames_value: RectPx,
    pub(super) frames_track: RectPx,
    pub(super) stops: RectPx,
    pub(super) frames_note: RectPx,
    /// Why the last run found nothing, above the call to action.
    pub(super) miss: Option<RectPx>,
    pub(super) cta: RectPx,
}

fn row(x: f32, y: f32, w: f32, n: usize, h: f32) -> impl Fn(usize) -> RectPx {
    let bw = (w - 4. * (n - 1) as f32) / n as f32;
    move |i| RectPx { x: x + i as f32 * (bw + 4.), y, w: bw, h }
}

fn fl(r: RectPx) -> figleaf::Rect { figleaf::Rect::new(r.x, r.y, r.w.max(0.), r.h.max(0.)) }

fn text(items: &mut Vec<Item>, r: RectPx, s: &str, font: usize, px: f32, line: f32, color: u32, align: Place) {
    items.push(Item::Label(Text::new(s, fl(r)).font(font).size(px, line).color(hex_color(color))
        .align(align, Place::Center).text_truncation(figleaf::text::TextTruncation::Ending).clip(fl(r))));
}

/// A caption that may run to two lines, top-aligned in `r`.
fn caption(items: &mut Vec<Item>, r: RectPx, s: &str, color: u32) {
    items.push(Item::Label(Text::new(s, fl(r)).font(REGULAR).size(10., 13.).color(hex_color(color)).wrap()
        .align(Place::Start, Place::Start).text_truncation(figleaf::text::TextTruncation::Ending).max_lines(2).clip(fl(r))));
}

fn head(items: &mut Vec<Item>, r: RectPx, s: &str) { text(items, r, s, MONO, 8., 10., HEAD, Place::Start); }

/// The mock's "Process / Option button": a dark key, a light ring when chosen.
fn option(items: &mut Vec<Item>, r: RectPx, label: &str, selected: bool, hovered: bool, enabled: bool) {
    let fill = if enabled && hovered { SURFACE_HOVER } else { SURFACE };
    let ring = if selected && enabled { INK } else { BORDER };
    items.push(Item::Shape(Shape::rect(fl(r)).radius(5.).fill(hex_color(fill)).stroke(1., hex_color(ring), StrokeAlign::Inside)));
    let ink = if !enabled { DISABLED } else if selected || hovered { INK_STRONG } else { INK };
    text(items, r, label, REGULAR, 10., 12., ink, Place::Center);
}

/// The value box beside a slider's label.
fn value_box(items: &mut Vec<Item>, r: RectPx, s: &str, enabled: bool) {
    items.push(Item::Shape(Shape::rect(fl(r)).radius(4.).fill(hex_color(SURFACE)).stroke(1., hex_color(BORDER), StrokeAlign::Inside)));
    text(items, r, s, MONO, 10., 12., if enabled { INK_STRONG } else { DISABLED }, Place::Center);
}

/// A 2px track in a 14px band, filled to `t`, with a 12px round thumb.
fn slider(items: &mut Vec<Item>, band: RectPx, t: f32, fill: u32, enabled: bool) {
    let cy = band.y + band.h / 2.;
    let line = RectPx { y: cy - 1., h: 2., ..band };
    items.push(Item::Shape(Shape::rect(fl(line)).radius(1.).fill(hex_color(BORDER))));
    let at = band.x + band.w * t.clamp(0., 1.);
    items.push(Item::Shape(Shape::rect(fl(RectPx { w: at - band.x, ..line })).radius(1.).fill(hex_color(if enabled { fill } else { DISABLED }))));
    items.push(Item::Shape(Shape::ellipse(fl(RectPx { x: at - 6., y: cy - 6., w: 12., h: 12. }))
        .fill(hex_color(if enabled { TITLE } else { DISABLED })).shadow(figleaf::Shadow::drop([0., 0., 0., 0.5], [0., 1.], 2.))));
}

impl App {
    pub(super) fn panel_top(&self) -> PanelTop {
        let s = self.processors.side_rect(self.vp);
        let (x, w) = (s.x + PAD_X, (s.w - 2. * PAD_X).max(1.));
        let y = s.y + PAD_TOP + 35. + GAP;
        // Two halves sharing one edge: a single picker, not two buttons.
        let half = |i: usize| RectPx { x: x + i as f32 * (w / 2. - 0.5), y, w: w / 2. + 0.5, h: MODE_H };
        // A narrow column wraps the caption onto a second line.
        let caption = RectPx { x, y: y + MODE_H + 4., w, h: 26. };
        PanelTop { panel: s, x, w, modes: [half(0), half(1)], caption, body: caption.y + caption.h + GAP - 6. }
    }

    pub(super) fn manual_layout(&self) -> ManualLayout {
        let top = self.panel_top();
        let (x, w, mut y) = (top.x, top.w, top.body);
        let tool_head = RectPx { x, y, w, h: 10. };
        let half = |i: usize| RectPx { x: x + i as f32 * (w / 2. - 0.5), y: y + 18., w: w / 2. + 0.5, h: MODE_H };
        let tools = [half(0), half(1)];
        y += 18. + MODE_H + GAP;
        let value_w = if self.mask_page.brush_diameter >= 1000. { 52. } else { 44. };
        let size_row = RectPx { x, y, w, h: 20. };
        let size_value = RectPx { x: x + w - value_w, y, w: value_w, h: 20. };
        let brush_track = RectPx { x: x + 6., y: y + 22., w: (w - 12.).max(1.), h: 14. };
        let p = row(x, y + 44., w, 4, OPTION_H);
        y += 44. + OPTION_H + GAP;
        let mask_head = RectPx { x, y, w, h: 10. };
        let f = row(x, y + 18., w, 4, OPTION_H);
        let coverage = RectPx { x, y: y + 18. + OPTION_H + 6., w, h: 13. };
        y = coverage.y + coverage.h + GAP;
        let keys_head = RectPx { x, y, w, h: 10. };
        let keys = RectPx { x, y: y + 12., w, h: 20. + (MASK_SHORTCUTS.len() - 1) as f32 * SHORTCUT_PITCH + 13. };
        ManualLayout { tool_head, tools, size_row, size_value, brush_track, presets: [p(0), p(1), p(2), p(3)], mask_head, files: [f(0), f(1), f(2), f(3)], coverage, keys_head, keys }
    }

    pub(super) fn auto_layout(&self) -> AutoLayout {
        let top = self.panel_top();
        let (x, w, mut y) = (top.x, top.w, top.body);
        let constrain = RectPx { x, y, w, h: 45. };
        let switch = RectPx { x, y, w: 34., h: 18. };
        y += constrain.h + GAP;
        let range_head = RectPx { x, y, w, h: 29. };
        let radio = |i: usize| RectPx { x, y: y + 37. + i as f32 * 29., w, h: 26. };
        let radios = [radio(0), radio(1)];
        let range_note = RectPx { x: x + 23., y: y + 37. + 58., w: (w - 23.).max(1.), h: 26. };
        y = range_note.y + range_note.h + GAP;
        let frames_row = RectPx { x, y, w, h: 20. };
        let frames_value = RectPx { x: x + w - 40., y, w: 40., h: 20. };
        let frames_track = RectPx { x: x + 6., y: y + 22., w: (w - 12.).max(1.), h: 14. };
        let stops = RectPx { x, y: y + 40., w, h: 10. };
        let frames_note = RectPx { x, y: y + 58., w, h: 26. };
        let mut y = frames_note.y + frames_note.h + GAP;
        let miss = self.detect.miss.as_ref().map(|_| { let r = RectPx { x, y, w, h: 39. }; y += r.h + 10.; r });
        let cta = RectPx { x, y, w, h: CTA_H };
        AutoLayout { constrain, switch, range_head, radios, range_note, frames_row, frames_value, frames_track, stops, frames_note, miss, cta }
    }

    /// The panel's controls, in the column; the bar's come first in
    /// `embedded_editor_controls`.
    pub(super) fn mask_panel_controls(&self) -> Vec<Control> {
        let top = self.panel_top();
        let mut out = vec![
            Control::new(top.modes[0], "Automatic", self.detect.panel, Action::MaskMode(true)),
            Control::new(top.modes[1], "Manual", !self.detect.panel, Action::MaskMode(false)),
        ];
        if self.detect.panel {
            let l = self.auto_layout();
            let idle = self.detect.watermark_task.is_none() && self.detect.result.is_none();
            if idle {
                out.push(Control::new(l.constrain, "Constrain search area", self.detect.area.is_some(), Action::DetectWhere(self.detect.area.is_none())));
                out.push(Control::new(l.radios[0], "Search the entire clip", self.detection_range_whole(), Action::DetectRange(1)));
                out.push(Control::new(l.radios[1], "Search around the playhead", self.detection_range_near(), Action::DetectRange(0)));
            }
            out.extend(self.detect_cta(&l));
        } else {
            let l = self.manual_layout();
            out.push(Control::new(l.tools[0], "Paint", !self.mask_page.erase, Action::Erase(false)));
            out.push(Control::new(l.tools[1], "Erase", self.mask_page.erase, Action::Erase(true)));
            for (r, px) in l.presets.into_iter().zip([16u16, 32, 64, 128]) {
                out.push(Control::new(r, &px.to_string(), (self.mask_page.brush_diameter - px as f32).abs() < 0.5, Action::BrushPreset(px)));
            }
            for (r, (label, action)) in l.files.into_iter().zip([("Invert", Action::InvertMask), ("Clear", Action::ClearMask),
                ("Export", Action::MaskFile(false)), ("Import", Action::MaskFile(true))]) {
                out.push(Control::new(r, label, false, action));
            }
        }
        out
    }

    /// The column's call to action: Detect, or Stop while it runs. A result
    /// is decided on the bar (Discard | Apply), so the column offers no
    /// second run: the same settings would find the same pixels.
    fn detect_cta(&self, l: &AutoLayout) -> Vec<Control> {
        if self.detect.watermark_task.is_some() { return vec![Control::new(l.cta, "Stop", false, Action::DetectRun)]; }
        match &self.detect.result {
            Some(Detection::Proposal(_)) => Vec::new(),
            None => vec![Control::new(l.cta, "Detect", false, Action::DetectRun)],
        }
    }

    /// Manual's view (Overlay · Mask · Hidden) changes the viewport, so it is
    /// the canvas's view selector, not a column setting (Rob, 2026-12-19).
    pub(super) fn mask_view_buttons(&self) -> Vec<Control> {
        if self.detect.panel || self.mask_page.leave_prompt.is_some() { return Vec::new(); }
        let board = self.selector_board(Canvas::new(self.canvas()));
        board.selector_buttons(&[("Overlay", 70., 0u8), ("Mask", 56., 1), ("Hidden", 64., 2)], self.mask_page.view)
            .into_iter().map(|b| Control::new(b.r, &b.label, b.selected, Action::MaskView(b.action))).collect()
    }

    pub(super) fn draw_mask_view_buttons(&self, items: &mut Vec<Item>) {
        let board = self.selector_board(Canvas::new(self.canvas()));
        let buttons: Vec<_> = self.mask_view_buttons().into_iter()
            .map(|c| crate::canvas::Button::new(c.r, &c.label, c.selected, c.action)).collect();
        board.draw_selector_buttons(items, &buttons, true, self.cursor_inside.then_some(self.cursor));
    }

    fn detection_range_near(&self) -> bool {
        let near = crate::watermark::Range::near(self.t, self.videos[self.active].info.duration);
        !self.detection_range_whole()
            && self.detect.range.is_some_and(|r| (r.start - near.start).abs() < 1e-6 && (r.end - near.end).abs() < 1e-6)
    }

    fn panel_hovered(&self, r: RectPx) -> bool { self.cursor_inside && contains(r, self.cursor.0, self.cursor.1) }

    /// The column itself; the chain behind it is set back while editing.
    pub(super) fn draw_mask_panel(&self, items: &mut Vec<Item>) {
        let top = self.panel_top();
        let s = top.panel;
        if s.w > 0. {
            items.push(Item::Clip(None));
            items.push(Item::Rect(RectItem::new(s, WORKSPACE_PANEL)));
            items.push(Item::Clip(Some(s)));
            let (x, w) = (top.x, top.w);
            text(items, RectPx { x, y: s.y + PAD_TOP, w, h: 19. }, "Edit Mask", MEDIUM, 16., 19., TITLE, Place::Start);
            text(items, RectPx { x, y: s.y + PAD_TOP + 23., w, h: 12. }, &self.mask_owner_name(), REGULAR, 10., 12., CAPTION, Place::Start);
            let controls = self.mask_panel_controls();
            // Automatic | Manual: the app's joined picker, the chosen half filled.
            let picker: Vec<_> = controls.iter().take(2).map(|c| (c.r, c.label.as_str(), c.selected, self.panel_hovered(c.r))).collect();
            crate::canvas::segmented(items, &picker, true);
            caption(items, top.caption, if self.detect.panel { "Detects unchanging pixels within moving video." }
                else { "Paint the pixels this processor should treat." }, CAPTION);
            if self.detect.panel { self.draw_auto(items, &controls[2..]); } else { self.draw_manual(items, &controls[2..]); }
            items.push(Item::Clip(None));
        }
        if self.detect.panel { self.draw_detection_transport(items); }
        items.push(Item::Rect(RectItem::new(self.processors.rail_rect(self.page_viewport()), [0., 0., 0., 0.78])));
    }

    fn draw_manual(&self, items: &mut Vec<Item>, controls: &[Control]) {
        let l = self.manual_layout();
        let label = if self.mask_page.erase { "Eraser Size" } else { "Brush Size" };
        text(items, l.size_row, label, MONO, 10., 12., 0xd1d1d1, Place::Start);
        value_box(items, l.size_value, &format!("{:.0} px", self.mask_page.brush_diameter), true);
        let t = (self.mask_page.brush_diameter.max(1.).log2() - 2.) / 7.;
        slider(items, l.brush_track, t, BRUSH_FILL, true);
        head(items, l.tool_head, "TOOL");
        head(items, l.mask_head, "MASK");
        let tools: Vec<_> = controls.iter().filter(|c| matches!(c.action, Action::Erase(_)))
            .map(|c| (c.r, c.label.as_str(), c.selected, self.panel_hovered(c.r))).collect();
        crate::canvas::segmented(items, &tools, true);
        for c in controls.iter().filter(|c| !matches!(c.action, Action::Erase(_))) {
            option(items, c.r, &c.label, c.selected, self.panel_hovered(c.r), true);
        }
        let (id, w_px, h_px) = self.masks[self.active].as_ref().map_or((0, 0, 0), |m| (m.id, m.width, m.height));
        let share = if self.mask_page.coverage.0 == id { self.mask_page.coverage.2 * 100. } else { 0. };
        let coverage = if share > 0. { format!("{share:.1}% of frame · {w_px}×{h_px}") } else { format!("Nothing painted yet · {w_px}×{h_px}") };
        text(items, l.coverage, &coverage, REGULAR, 10., 13., CAPTION, Place::Start);
        head(items, l.keys_head, "SHORTCUTS");
        items.push(Item::Shape(Shape::rect(fl(l.keys)).radius(5.).stroke(1., hex_color(0x4b4b4b), StrokeAlign::Inside)));
        for (i, (key, does)) in MASK_SHORTCUTS.into_iter().enumerate() {
            let r = RectPx { x: l.keys.x + 10., y: l.keys.y + 10. + i as f32 * SHORTCUT_PITCH, w: (l.keys.w - 20.).max(1.), h: 13. };
            text(items, RectPx { w: 48., ..r }, key, MONO, 11., 13., HEAD, Place::Start);
            text(items, RectPx { x: r.x + 52., w: (r.w - 52.).max(1.), ..r }, does, MONO, 11., 13., INK, Place::End);
        }
    }

    fn draw_auto(&self, items: &mut Vec<Item>, controls: &[Control]) {
        let l = self.auto_layout();
        let idle = self.detect.watermark_task.is_none() && self.detect.result.is_none();
        let (title, note) = if idle { (TITLE, CAPTION) } else { (DISABLED, DISABLED) };
        // Constrain search area: a switch and its two lines.
        let on = self.detect.area.is_some();
        // The app's standard pill switch, as on the processor cards.
        crate::processor_gui::draw_rail_switch(items, l.switch, if on { 1. } else { 0. });
        if !idle { items.push(Item::Shape(Shape::rect(fl(l.switch)).radius(9.).fill([0.02, 0.02, 0.024, 0.6]))); }
        let tx = l.switch.x + l.switch.w + 12.;
        let tw = (l.constrain.x + l.constrain.w - tx).max(1.);
        text(items, RectPx { x: tx, y: l.constrain.y, w: tw, h: 16. }, "Constrain Search Area", MEDIUM, 12., 16., title, Place::Start);
        let area = match self.detect.area.and(self.detection_search_region()) {
            Some([_, _, aw, ah]) => format!("{aw} × {ah} px. Drag the box on the picture to adjust."),
            None => "Search only a box you draw. Faster, less noise.".into(),
        };
        caption(items, RectPx { x: tx, y: l.constrain.y + 19., w: tw, h: 26. }, &area, note);
        // Search range: two choices, and what the transport handles hold.
        let r = l.range_head;
        text(items, RectPx { h: 16., ..r }, "Search Range", MEDIUM, 12., 16., title, Place::Start);
        text(items, RectPx { y: r.y + 16., h: 13., ..r }, "Which part of the clip to read.", REGULAR, 10., 13., note, Place::Start);
        let whole = self.detection_range_whole();
        for (i, (row, label)) in l.radios.iter().zip(["Search the entire clip", "Search around the playhead"]).enumerate() {
            let chosen = if i == 0 { whole } else { self.detection_range_near() };
            let hovered = idle && self.panel_hovered(*row);
            let dot = RectPx { x: row.x + 23., y: row.y + 5., w: 16., h: 16. };
            let ring = if !idle { 0x2a2a2a } else if chosen { SWITCH_ON } else if hovered { 0x6a6a6a } else { 0x4b4b4b };
            let fill = if chosen && idle { SWITCH_ON } else { 0x1a1a1a };
            items.push(Item::Shape(Shape::ellipse(fl(dot)).fill(hex_color(fill)).stroke(1.5, hex_color(ring), StrokeAlign::Inside)));
            if chosen {
                items.push(Item::Shape(Shape::ellipse(fl(RectPx { x: dot.x + 5., y: dot.y + 5., w: 6., h: 6. }))
                    .fill(hex_color(if idle { 0xffffff } else { DISABLED }))));
            }
            let lx = dot.x + dot.w + 8.;
            text(items, RectPx { x: lx, y: row.y + 5., w: (row.x + row.w - lx).max(1.), h: 16. }, label, REGULAR, 11., 16., title, Place::Start);
        }
        let d = self.videos[self.active].info.duration;
        let range = self.detect.range.unwrap_or(crate::watermark::Range { start: 0., end: d });
        caption(items, l.range_note, &format!("{} – {}. Drag the orange handles on the transport to adjust.",
            fmt_time(range.start), fmt_time(range.end)), note);
        // Frames: a stepped slider with its stops named underneath.
        text(items, l.frames_row, "Frames", MEDIUM, 12., 16., title, Place::Start);
        value_box(items, l.frames_value, &self.detection_sample_count().map_or("All".into(), |n| n.to_string()), idle);
        slider(items, l.frames_track, self.detect.samples as f32 / 7., 0xff8800, idle);
        for (i, label) in ["8", "16", "32", "64", "128", "256", "512", "All"].into_iter().enumerate() {
            let tx = l.frames_track.x + l.frames_track.w * i as f32 / 7.;
            let (rx, align) = match i { 0 => (l.stops.x, Place::Start), 7 => (tx - 24., Place::End), _ => (tx - 15., Place::Center) };
            let rw = match i { 0 => tx - l.stops.x + 15., 7 => l.stops.x + l.stops.w - rx, _ => 30. };
            let ink = if i == self.detect.samples && idle { TITLE } else { HEAD };
            text(items, RectPx { x: rx, w: rw.max(1.), ..l.stops }, label, MONO, 8., 10., ink, align);
        }
        caption(items, l.frames_note, "More frames find fainter marks and take longer. All reads every frame.", note);
        if let (Some(r), Some(miss)) = (l.miss, &self.detect.miss) {
            items.push(Item::Shape(Shape::rect(fl(r)).radius(6.).fill(hex_color(0x241b0c)).stroke(1., hex_color(0x5a4219), StrokeAlign::Inside)));
            caption(items, RectPx { x: r.x + 10., y: r.y + 6., w: (r.w - 20.).max(1.), h: 26. }, miss, 0xf0be6e);
        }
        // The call to action; on a result, Discard beside Add to mask.
        for c in controls.iter().filter(|c| matches!(c.action, Action::DetectRun | Action::DetectDiscard | Action::DetectAccept)) {
            let hovered = self.panel_hovered(c.r);
            if matches!(c.action, Action::DetectAccept) && self.control_dead(&c.action) {
                items.push(Item::Shape(Shape::rect(fl(c.r)).radius(6.).fill(hex_color(SURFACE)).stroke(1., hex_color(BORDER), StrokeAlign::Inside)));
                text(items, c.r, &c.label, MEDIUM, 12., 16., DISABLED, Place::Center);
            } else if matches!(c.action, Action::DetectRun | Action::DetectAccept) {
                items.push(Item::Shape(Shape::rect(fl(c.r)).radius(6.).fill(hex_color(if hovered { CTA_HOVER } else { CTA }))));
                text(items, c.r, &c.label, MEDIUM, 12., 16., 0xffffff, Place::Center);
            } else {
                items.push(Item::Shape(Shape::rect(fl(c.r)).radius(6.).fill(hex_color(if hovered { SURFACE_HOVER } else { SURFACE }))
                    .stroke(1., hex_color(BORDER), StrokeAlign::Inside)));
                text(items, c.r, &c.label, MEDIUM, 12., 16., if hovered { INK_STRONG } else { INK }, Place::Center);
            }
        }
    }
}
