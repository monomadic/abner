use super::*;

pub(super) struct HeaderStyle {
    pub(super) panel: u32,
    ink: u32,
    selected: u32,
    hover: u32,
    sources: figleaf::Image,
    edit: figleaf::Image,
    render: figleaf::Image,
    export: figleaf::Image,
    pub(super) sidebar: figleaf::Image,
    pub(super) inspector: figleaf::Image,
    pub(super) theme: figleaf::Image,
}

impl HeaderStyle {
    pub(super) fn get(theme: crate::config::HeaderTheme) -> &'static Self {
        use crate::config::HeaderTheme;
        use crate::render::toolbar_icon_image;
        use std::sync::LazyLock;
        macro_rules! artwork {
            ($dir:literal, $panel:expr, $ink:expr, $selected:expr, $hover:expr) => {
                HeaderStyle {
                    panel: $panel, ink: $ink, selected: $selected, hover: $hover,
                    sources: toolbar_icon_image(include_bytes!(concat!("../../assets/header-icons/", $dir, "sources.svg"))),
                    edit: toolbar_icon_image(include_bytes!(concat!("../../assets/header-icons/", $dir, "edit.svg"))),
                    render: toolbar_icon_image(include_bytes!(concat!("../../assets/header-icons/", $dir, "render.svg"))),
                    export: toolbar_icon_image(include_bytes!(concat!("../../assets/header-icons/", $dir, "export.svg"))),
                    sidebar: toolbar_icon_image(include_bytes!(concat!("../../assets/header-icons/", $dir, "sidebar.svg"))),
                    theme: toolbar_icon_image(include_bytes!(concat!("../../assets/header-icons/", $dir, "theme.svg"))),
                    inspector: toolbar_icon_image(include_bytes!(concat!("../../assets/header-icons/", $dir, "inspector.svg"))),
                }
            };
        }
        // Dark `topbar/button-bg-selected` is #373736 at 31% over the black
        // panel: #111111 as Figma composites it.
        static DARK: LazyLock<HeaderStyle> = LazyLock::new(|| artwork!("dark/", 0x000000, 0xf4f3ed, 0x111111, 0x181818));
        static LIGHT: LazyLock<HeaderStyle> = LazyLock::new(|| artwork!("", 0xf4f3ed, 0x222422, 0xcdccc7, 0xe8e7e1));
        match theme { HeaderTheme::Dark => &DARK, HeaderTheme::Light => &LIGHT }
    }
}

pub(super) struct ModeSelector {
    pub(super) rect: RectPx,
    active: WorkspacePage,
}

impl ModeSelector {
    pub(super) fn controls(&self) -> Vec<Control> {
        let tabs = self.active.visible_tabs();
        let count = self.active.visible_tabs().count() as f32;
        let w = ((self.rect.w - (count - 1.) * TAB_GAP) / count).max(0.);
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

    pub(super) fn draw(&self, items: &mut Vec<Item>, cursor: (f32, f32), inside: bool, preview: Option<(f32, f32)>, style: &HeaderStyle) {
        use figleaf::{Rect, Shape, StrokeAlign, Text, paint::Align};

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
            // Figma 77:778: the icon, a 3-point gap and the hugging label are
            // one row centred in the button less its 4-point right padding.
            let content = match mode {
                WorkspacePage::Sources => Some(&style.sources),
                WorkspacePage::Timeline => Some(&style.edit),
                WorkspacePage::Process => Some(&style.render),
                WorkspacePage::Export => Some(&style.export),
                WorkspacePage::Crop | WorkspacePage::Mask => None,
            };
            let text = |rect: Rect, align| Text::new(control.label, rect).font(crate::render::HEADER_TAB_FONT).size(13., 16.)
                .letter_spacing(0.5).align(align, Align::Center).color(ink).clip(rect);
            if let Some(image) = content {
                let row = Rect::new(r.x, r.y, (r.w - 4.).max(0.), r.h);
                items.push(Item::IconLabel { icon: image.clone(), size: 20., gap: 3., text: text(row, Align::Start) });
            } else {
                items.push(Item::Label(text(bounds, Align::Center)));
            }
            if mode == WorkspacePage::Process && let Some((offset, width)) = preview {
                let track = r.w - 12.;
                items.push(Item::Shape(Shape::rect(Rect::new(r.x + 6. + track * offset,
                    r.y + r.h - 4., (track * width).max(1.), 2.)).fill(ink)));
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Workspace {
    /// The width the source panel occupies this frame (0 while hidden,
    /// in between while it slides).
    pub(super) rail: f32,
    /// The panel's own width; `list` and `inspector` are this wide and
    /// start at `rail - panel`.
    pub(super) panel: f32,
    /// The rail is the collapsed strip (`RAIL_MINI_W`): `list` is then the
    /// keycap column and `source_row` a keycap, not a card.
    pub(super) mini: bool,
    pub(super) canvas: RectPx,
    pub(super) surface: Canvas,
    pub(super) list: RectPx,
    /// The visible part of the focused inspector (its content is
    /// `RAIL_INSPECTOR_H` tall, anchored at the top, clipped to this).
    pub(super) inspector: RectPx,
    /// The grip strip along the inspector's top edge; zero-sized when
    /// the rail has no inspector at all.
    pub(super) grip: RectPx,
    pub(super) transport: RectPx,
    /// Cut mode only (zero-sized otherwise): the lanes panel under the
    /// transport and the inspector column right of the canvas.
    pub(super) timeline: RectPx,
    pub(super) side: RectPx,
}

impl Workspace {
    pub(super) fn source_list_clip(&self) -> RectPx {
        let end = if self.timeline.h > 0. { self.transport.y } else { self.transport.y + self.transport.h };
        RectPx { x: 0., y: self.list.y, w: self.rail, h: self.list.h.min(end - self.list.y).max(0.) }
    }


    /// `lift` is how far cut mode's lanes grow upward past their base
    /// height (frame detail, the encode rail); everything above moves with it.
    // Keep the explicit geometry/pipeline inputs at this boundary.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(vp: (f32, f32), visible: bool, cut: bool, sources: bool, lift: f32, slide: f32, side_slide: f32, detail_slide: f32, source_width: Option<f32>) -> Self {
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
    /// `rail.detail_slide` goes to 0, the grip riding on its top edge. There is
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

/// `hint` is the key cap a cut-mode button carries ("" for none).
pub(super) type Control = crate::canvas::Button<Action>;

pub(crate) fn footer_button(vp: (f32, f32), previous: Option<RectPx>, w: f32) -> RectPx {
    let x = previous.map_or(32., |r| r.x + r.w + FOOTER_GAP);
    RectPx { x, y: vp.1 - CUT_STATUS_H + (CUT_STATUS_H - 28.) / 2., w, h: 28. }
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
    static JOIN: LazyLock<figleaf::Image> = LazyLock::new(|| crate::render::toolbar_icon_image(include_bytes!("../../assets/frame-icons/footer-join.svg")));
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

/// Abner / Toolbar / Sidebar toggle (278:573): Finder's sidebar glyph — a
/// rounded frame with a narrow leading pane of three dots — on a neutral
/// #292929 plate while the panel is shown, bare while it is hidden. Rects
/// only: the renderer has no path primitive.
pub(super) fn draw_sidebar_toggle(items: &mut Vec<Item>, r: RectPx, right: bool, shown: bool, hovered: bool) {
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

/// Where a header key's art is drawn: the exported SVGs are 30×29, the
/// 28-point key one point in, so its drop shadow is not clipped.
pub(super) fn header_key_art(r: RectPx) -> figleaf::Rect {
    figleaf::Rect::new(r.x - 1., r.y, r.w + 2., r.h + 1.)
}

impl App {
    pub(super) fn header_controls(&self) -> Vec<Control> {
        let mut controls = self.mode_selector().controls();
        controls.push(Control::new(self.sidebar_toggle(), "", self.rail.visible, Action::ToggleSources));
        controls.push(Control::new(self.theme_toggle(), "Switch workspace theme", false, Action::ToggleTheme));
        if self.has_inspector_toggle() {
            controls.push(Control::new(self.inspector_toggle(), "", self.show_inspector, Action::ToggleInspector));
        }
        controls
    }

    pub(super) fn controls(&self) -> Vec<Control> {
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
                self.rail.show_detail,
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
            let detecting=self.detect.watermark_task.is_some();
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
                    matches!(action,Action::Autodetect) && self.detect.panel,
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

    /// The native traffic-light slot and its four-point gap disappear in fullscreen.
    fn header_left(&self) -> f32 {
        if self.fullscreen { HEADER_PAD } else { HEADER_PAD + TRAFFIC_LIGHTS_W + HEADER_GAP }
    }

    pub(super) fn sidebar_toggle(&self) -> RectPx {
        RectPx { x: self.header_left(), y: HEADER_KEY_Y, w: HEADER_KEY, h: HEADER_KEY }
    }

    /// The pages with a right column to fold: the Timeline's inspector and
    /// the Process page's processor settings. One choice, kept across tabs.
    pub(super) fn has_inspector_toggle(&self) -> bool {
        (self.cut_mode || self.processors.open) && self.vp.0 >= CUT_COLUMNS_MIN_W
    }

    /// Figma 77:778's last key, 8 points in from the right edge. The theme
    /// key keeps its place beside it whether or not this page shows it.
    pub(super) fn inspector_toggle(&self) -> RectPx {
        RectPx { x: self.vp.0 - HEADER_PAD - HEADER_KEY, ..self.sidebar_toggle() }
    }

    pub(super) fn theme_toggle(&self) -> RectPx {
        RectPx { x: self.inspector_toggle().x - HEADER_GAP - HEADER_KEY, ..self.inspector_toggle() }
    }

    /// Figma 77:778 is one auto-layout row: lights · sidebar key · flexible
    /// space · tabs · a blank traffic-light slot · flexible space · theme and
    /// inspector keys, 4 points apart. Both spaces fill, and the first carries
    /// 10-point side padding, so it is 20 points wider than the second: the
    /// tabs sit right of centre by half that plus the blank slot's balance.
    /// The blank slot goes with the lights in fullscreen. Tabs shrink only
    /// once both spaces are down to their minimum.
    pub(super) fn mode_selector(&self) -> ModeSelector {
        let active = self.workspace_mode();
        let count = active.visible_tabs().count() as f32;
        let toggle = self.sidebar_toggle();
        let left = toggle.x + toggle.w + HEADER_GAP;
        let blank = if self.fullscreen { 0. } else { TRAFFIC_LIGHTS_W + HEADER_GAP };
        // From the first space's start to the second's end, less the gaps
        // either side of the tabs and the blank slot.
        let room = (self.theme_toggle().x - HEADER_GAP - left - 2. * HEADER_GAP - blank).max(0.);
        let width = (count * TAB_W + (count - 1.) * TAB_GAP).min((room - 2. * FLEX_PAD).max(0.));
        let first = 2. * FLEX_PAD + (room - width - 2. * FLEX_PAD).max(0.) / 2.;
        ModeSelector {
            rect: RectPx {
                x: left + first + HEADER_GAP,
                y: (HEADER_H - 1. - TAB_H) / 2.,
                w: width,
                h: TAB_H,
            },
            active,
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

    pub(super) fn build_transport(&self, items: &mut Vec<Item>) {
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

    pub(super) fn build_status_line(&self, items: &mut Vec<Item>, vp: (f32, f32)) {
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

    pub(super) fn footer_fullscreen(&self) -> RectPx {
        let previous = (self.workspace_mode() == WorkspacePage::Timeline).then(|| self.cut_footer_render());
        footer_button(self.vp, previous, FOOTER_BUTTON_W)
    }
}
