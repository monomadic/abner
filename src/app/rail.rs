use super::*;

/// The sources rail's state (R23): scroll, width and its resize drag, a
/// card's copy drag, the status line, whether the panel is shown and its
/// slide, the inspector fold and its slide, and the fullscreen overlay.
pub(super) struct RailState {
    pub(super) scroll: f32,
    pub(super) width: Option<f32>,
    /// An edge drag: the pointer's offset from the panel's edge, and the
    /// width it started at (restored if the drag ends collapsed).
    pub(super) resize: Option<(f32, f32)>,
    pub(super) copy_drag: Option<(usize, f32, f32, bool)>,
    pub(super) status: String,
    /// The Sources sidebar (Figma Abner / Toolbar / Sidebar toggle): the
    /// Finder-style button in the header hides the rail in every mode that
    /// has one. Remembered across mode switches; opening a clip never
    /// forces a hidden rail open.
    pub(super) visible: bool,
    /// How far the rail is in, 0..1: the design's 200 ms slide
    /// (`RAIL_SLIDE_S`) toward `visible`. The panel's width in the
    /// layout follows it; the panel's CONTENT keeps its full width and
    /// slides left, so nothing squashes.
    pub(super) slide: f32,
    /// Temporary hover overlay, independent of the workspace sidebar preference.
    pub(super) fullscreen_open: bool,
    pub(super) fullscreen_slide: f32,
    /// The rail's focused inspector (the detail panel under the cards):
    /// the grip strip along its top edge folds it down behind the action
    /// row and back, over `DETAIL_SLIDE_S`. The grip stays, so it can be
    /// reopened. Timeline keeps its own fold (`show_detail_cut`), closed
    /// by default: the clip card above the rail already names the clip.
    pub(super) show_detail: bool,
    pub(super) show_detail_cut: bool,
    /// The page `detail_slide` last followed: a page switch snaps the fold
    /// to the new page's instead of sliding it.
    pub(super) detail_cut: bool,
    pub(super) detail_slide: f32,
}

impl RailState {
    /// The values `App::new` gave these fields.
    pub(super) fn new() -> Self {
        Self {
            scroll: 0.0,
            width: None,
            resize: None,
            copy_drag: None,
            status: String::new(),
            visible: true,
            slide: 1.0,
            fullscreen_open: false,
            fullscreen_slide: 0.,
            show_detail: true,
            show_detail_cut: false,
            detail_cut: false,
            detail_slide: 1.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SourceStage { Label, Overlay, Thumb, Keycap }

pub(super) struct SourceRowMetrics {
    pub(super) offset: f32,
    pub(super) pitch: f32,
    thumb_width: f32,
    thumb_height: f32,
}

pub(super) struct SourceRailLayout {
    pub(super) list: RectPx,
    stage: SourceStage,
    pub(super) mini: bool,
    pub(super) rows: Vec<SourceRowMetrics>,
    pub(super) scroll: f32,
    pub(super) max_scroll: f32,
    pub(super) visible: std::ops::Range<usize>,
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
    pub(super) fn mini_row(&self, index: usize) -> RectPx {
        let k = index as f32 - self.visible.start as f32;
        let offset = self.rows.get(self.visible.start).map_or(0., |row| row.offset);
        RectPx { x: (RAIL_MINI_W - 32.) / 2., y: self.list.y + k * RAIL_MINI_PITCH - (self.scroll - offset), w: 32., h: 32. }
    }

    pub(super) fn card(&self, index: usize) -> SourceCardLayout {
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
        let strip = overlay.then_some(RectPx { y: preview.y + preview.h - 38., h: 38., ..preview });
        SourceCardLayout { row, bounds, thumb, preview, strip }
    }
}

pub(super) struct SourceCardLayout {
    pub(super) row: RectPx,
    pub(super) bounds: RectPx,
    pub(super) thumb: RectPx,
    pub(super) preview: RectPx,
    strip: Option<RectPx>,
}

impl SourceCardLayout {
    pub(super) fn remove_button(&self) -> RectPx {
        RectPx { x: self.bounds.x + self.bounds.w - 28., y: self.bounds.y + 4., w: 24., h: 24. }
    }
}

pub(super) fn sliding_rail_width(panel: f32, slide: f32) -> f32 {
    (RAIL_MINI_W + (panel - RAIL_MINI_W) * slide_ease(slide)).round()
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

impl App {
    /// Shared edge hit area for starting a resize and showing its cursor.
    pub(super) fn source_resize_hit(&self, x: f32, y: f32) -> bool {
        let l = self.workspace();
        self.ready() && self.show_ui && !self.processors.open && !self.export_page.open
            && self.rail.visible && self.rail.slide >= 0.999 && !l.mini
            && (x - l.rail).abs() <= 5.0 && y >= HEADER_H && y < l.transport.y
    }

    pub(super) fn source_rail(&self) -> SourceRailLayout {
        SourceRailLayout::new(self.workspace(), &self.videos, self.rail.scroll)
    }

    pub(super) fn source_drop_index(&self, y: f32) -> usize {
        let rail = self.source_rail();
        (rail.visible.start..rail.rows.len()).find(|&i| {
            let row = rail.card(i).row;
            y < row.y + row.h / 2.
        }).unwrap_or(rail.rows.len())
    }

    /// `--no-sources`: the rail hidden, as the header toggle leaves it.
    pub fn set_sources_visible(&mut self, shown: bool) {
        self.rail.visible = shown;
        self.rail.slide = if shown { 1.0 } else { 0.0 };
    }

    /// `--sources-width`: the rail's panel as a drag of its edge leaves it
    /// (`Workspace::new` clamps it).
    pub fn set_sources_width(&mut self, w: f32) {
        self.rail.width = Some(w);
    }

    /// `--no-detail`: the rail's focused inspector folded, as its grip leaves it.
    pub fn set_detail_visible(&mut self, shown: bool) {
        self.rail.show_detail = shown;
        self.rail.show_detail_cut &= shown;
        self.rail.detail_slide = if self.detail_shown() { 1.0 } else { 0.0 };
    }

    /// Whether this page's rail inspector is unfolded: Timeline's fold is
    /// its own and starts closed, the other pages share one that starts open.
    pub(super) fn detail_shown(&self) -> bool {
        if self.cut_mode { self.rail.show_detail_cut } else { self.rail.show_detail }
    }

    /// Focused inspector (278:609): on its own #0f0f0f ground under the
    /// rule, the clip's keycap and name as a title row, the five property
    /// rows between two dashed hairlines, and the directory in accent blue.
    pub(super) fn build_inspector(&self, items: &mut Vec<Item>) {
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

    pub(super) fn inspector_path_hit(&self, x: f32, y: f32) -> bool {
        if !self.ready() || !self.show_ui || !self.cursor_inside || !self.mask_mode { return false; }
        let l = self.workspace();
        let row = RectPx { x: l.inspector.x + 16.0, y: l.inspector.y + 183.0,
            w: (l.panel - 32.0).max(0.0), h: 24.0 };
        l.inspector.h > 0.0 && x < l.rail && contains(row, x, y) && y < l.inspector.y + l.inspector.h
            && self.videos[self.active].info.path.parent().is_some()
    }

    pub(super) fn build_sources(&self, items: &mut Vec<Item>) {
        if self.processors.open || self.export_page.open { return; }
        let l = self.workspace();
        if l.rail <= 0.0 { return; }
        let ink = hex_color(SOURCE_INK);
        let secondary = hex_color(SOURCE_SECONDARY);
        let rail = SourceRailLayout::new(l, &self.videos, self.rail.scroll);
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
        if l.mini || self.rail.slide < 1.0 {
            let alpha = if l.mini { 1.0 } else { 1.0 - self.rail.slide };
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
        let footer = if !self.rail.status.is_empty() { self.rail.status.clone() }
            else if self.videos.len() > rail.visible.len() { format!("{}–{} / {} · scroll", first+1, rail.visible.end, self.videos.len()) }
            else if self.source_file_count() < self.videos.len() { format!("{} files", self.source_file_count()) }
            else { String::new() };
        if !footer.is_empty() && l.list.y + l.list.h + RAIL_FOOTER_H <= end {
            ui_label(items, l.list.x + 12.0, l.list.y + l.list.h + 16.0, 11.0, hex_color(SOURCE_SUBTLE),
                footer, Align::Left, l.panel - 24.0);
        }
    }
}
