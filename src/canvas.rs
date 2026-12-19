//! Shared video surface and its optional top and bottom attachments.
//! Pages own media/actions; this module owns geometry and figleaf painting.
use crate::app::Mode;
use crate::render::{Item, RectPx, TextBg, TextItem, VAlign, VideoMode};
use figleaf::{Rect, Shadow, Shape, hex as hex_color};

#[derive(Clone, Copy)]
pub(crate) struct ButtonBar {
    position: BarPosition,
    pub r: RectPx,
}

pub(crate) enum BarAction { Crop, Mask, Pipeline, Preview, Cancel, Render, Export, StartExport, AddProcessor }

pub(crate) enum CapStyle { Canvas, Footer, Join, Delete }

enum ButtonStyle {
    Standard,
    Primary,
    Compact { primary: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewButton { Previous, StepBack, PlayPause, StepForward, Next }

impl PreviewButton {
    const ORDER: [Self; 5] = [Self::Previous, Self::StepBack, Self::PlayPause, Self::StepForward, Self::Next];
}

/// Five preview controls, laid out from the top-left corner of the row.
pub(crate) struct PreviewTransport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
}

impl PreviewTransport {
    pub const WIDTH: f32 = 152.;

    pub fn buttons(&self) -> impl Iterator<Item = (PreviewButton, RectPx)> {
        // The hit areas include the gaps surrounding the five Figma glyphs.
        let cells = [(0., 24.), (27., 28.), (62., 32.), (101., 28.), (136., 16.)];
        let scale = self.width / Self::WIDTH;
        PreviewButton::ORDER.into_iter().zip(cells).map(move |(button, (left, width))| {
            (button, RectPx { x: self.x + left * scale, y: self.y,
                w: width * scale, h: 32. })
        })
    }
}

/// A bottom attachment may span beyond the video's columns (Timeline does).
#[derive(Clone, Copy)]
pub(crate) struct TimelineAttachment {
    pub x: f32,
    pub width: f32,
    pub transport_height: f32,
    pub lanes_height: f32,
}
#[derive(Clone, Copy)]
pub(crate) struct TimelineLayout {
    pub transport: RectPx,
    pub lanes: RectPx,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum BarPosition { Above, Below }

/// A video quad on the canvas, including its comparison shader inputs.
pub(crate) struct CanvasVideo {
    pub r: RectPx,
    pub a: usize,
    pub b: usize,
    pub uv: [f32; 4],
    pub mode: VideoMode,
    pub p0: f32,
    pub p1: f32,
}

impl CanvasVideo {
    pub fn source(slot: usize, r: RectPx) -> Self {
        Self { r, a: slot, b: slot, uv: [0., 0., 1., 1.], mode: VideoMode::Tex, p0: 0., p1: 0. }
    }

    pub fn comparison(a: usize, b: usize, r: RectPx, mode: Mode, cursor_x: f32, settings: &crate::config::Compare) -> Self {
        let (mode, p0) = match mode {
            Mode::Split => (VideoMode::Split, ((cursor_x - r.x) / r.w.max(1.)).clamp(0., 1.)),
            Mode::Blend => (VideoMode::Blend, settings.blend),
            Mode::Checker => (VideoMode::Checker, settings.checker_size),
            Mode::Delta => (VideoMode::Delta, settings.delta_style.code()),
            _ => return Self::source(a, r),
        };
        Self { a, b, r, uv: [0., 0., 1., 1.], mode, p0, p1: settings.delta_gain }
    }

    pub fn draw(self, items: &mut Vec<Item>, shadow: bool) {
        let Self { r, a, b, uv, mode, p0, p1 } = self;
        if shadow {
            items.push(Item::Shape(Shape::rect(rect(r))
                .shadow(Shadow::drop([0., 0., 0., 0.42], [0., 0.], 18.))));
        }
        items.push(Item::Video { r, a, b, uv, mode, p0, p1 });
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Canvas {
    pub r: RectPx,
    pub button_bar: Option<ButtonBar>,
    pub timeline: Option<TimelineLayout>,
    /// The picture's top edge: the view buttons rest a gap above it, and
    /// dock at the canvas's top on a ground when it rises past them.
    pub picture_top: Option<f32>,
}
impl Canvas {
    /// Between the view buttons and the picture they sit on.
    const SELECTOR_GAP: f32 = 8.;
    const SELECTOR_TOP: f32 = 12.;
    pub const RADIUS: f32 = 10.;
    const TOP_CORNERS: [f32; 4] = [Self::RADIUS, Self::RADIUS, 0., 0.];

    const BOTTOM_CORNERS: [f32; 4] = [0., 0., Self::RADIUS, Self::RADIUS];

    /// Keep an exposed window edge inset. A right inspector occupies that space
    /// itself, including while it slides into view.
    pub fn column_width(window: f32, left: f32, right_sidebar: f32) -> f32 {
        (window - left - right_sidebar.max(10.)).max(1.)
    }

    pub fn new(r: RectPx) -> Self {
        Self {
            r,
            button_bar: None,
            timeline: None,
            picture_top: None,
        }
    }
    /// Solve once; drawing and pointer handlers consume these same rectangles.
    pub fn layout(bounds: RectPx, bar: Option<BarPosition>, bottom: Option<TimelineAttachment>) -> Self {
        let bar_h = if bar.is_some() {
            ButtonBar::HEIGHT.min(bounds.h.max(0.))
        } else {
            0.
        };
        let remaining = (bounds.h - bar_h).max(0.);
        let timeline = bottom.map(|b| {
            let lanes_h = b.lanes_height.clamp(0., remaining);
            let transport_h = b.transport_height.clamp(0., remaining - lanes_h);
            let y = bounds.y + bounds.h - lanes_h - transport_h;
            TimelineLayout {
                transport: RectPx {
                    x: b.x,
                    y,
                    w: b.width.max(0.),
                    h: transport_h,
                },
                lanes: RectPx {
                    x: b.x,
                    y: y + transport_h,
                    w: b.width.max(0.),
                    h: lanes_h,
                },
            }
        });
        let end = timeline.map_or(bounds.y + bounds.h, |t| t.transport.y);
        let above = bar == Some(BarPosition::Above);
        let r = RectPx {
            y: if above { bounds.y + bar_h } else { bounds.y },
            h: (end - bounds.y - bar_h).max(0.),
            ..bounds
        };
        Self {
            r,
            button_bar: bar.map(|position| ButtonBar { position, r: RectPx {
                y: if above { bounds.y } else { r.y + r.h }, h: bar_h, ..bounds
            } }),
            timeline,
            picture_top: None,
        }
    }

    /// The view buttons follow `picture` (the topmost shown one): they sit
    /// on its top edge, as the format tags hang under its foot.
    pub fn with_picture(mut self, picture: RectPx) -> Self {
        self.picture_top = Some(picture.y);
        self
    }

    /// Fit to the available canvas with a small, viewport-independent margin.
    pub fn fit(&self, dims: (u32, u32)) -> RectPx {
        self.fit_inset(dims, 24.0)
    }
    pub fn fit_inset(&self, dims: (u32, u32), inset: f32) -> RectPx {
        let c = self.r;
        let pad = inset.min(c.w.max(0.) / 2.).min(c.h.max(0.) / 2.);
        fit_rect(
            dims,
            RectPx {
                x: c.x + pad,
                y: c.y + pad,
                w: c.w - 2. * pad,
                h: c.h - 2. * pad,
            },
        )
    }
    /// The page supplies video and overlays in paint order. The canvas owns
    /// the surrounding surface, clip, inset shadow and attached bar.
    pub fn draw(&self, items: &mut Vec<Item>, decorated: bool, content: impl FnOnce(&mut Vec<Item>)) {
        let corners = match self.button_bar {
            Some(bar) if bar.position == BarPosition::Above => Self::BOTTOM_CORNERS,
            Some(_) => Self::TOP_CORNERS,
            None => [Self::RADIUS; 4],
        };
        let frame = Shape::rect(rect(self.r)).radii(corners);
        if decorated {
            items.push(Item::Shape(frame.clone().fill(hex_color(0x1d1b1b))));
            items.push(Item::RoundedClip(Some((self.r, corners))));
        }
        self.clip(items);
        content(items);
        if decorated {
            items.push(Item::RoundedClip(None));
            self.clip(items);
            items.push(Item::Shape(frame.shadow(Shadow::inner([0., 0., 0., 0.28], [0., 0.], 16.))));
        }
        items.push(Item::Clip(None));
        if decorated && let Some(bar) = self.button_bar {
            bar.draw(items);
        }
    }

    pub fn clip(&self, items: &mut Vec<Item>) {
        items.push(Item::Clip(Some(self.r)));
    }

    fn selector_columns(&self) -> usize {
        if self.r.w < 310. { 3 } else { 6 }
    }

    pub fn view_buttons(&self, selected: Mode) -> Vec<Button<Mode>> {
        self.selector_buttons(&[
            ("Single", 55., Mode::Overlay), ("Wipe", 49., Mode::Split),
            ("Blend", 53., Mode::Blend), ("Checker", 67., Mode::Checker),
            ("Difference", 78., Mode::Delta), ("Side by side", 87., Mode::SideBySide),
        ], selected)
    }

    /// Any viewport selector (label, width, action), laid out as the view
    /// selector is: centred above the picture, docked when it runs under.
    pub fn selector_buttons<A: Copy + PartialEq>(&self, segments: &[(&str, f32, A)], selected: A) -> Vec<Button<A>> {
        let mut buttons = Vec::with_capacity(segments.len());
        for (line, row) in segments.chunks(self.selector_columns()).enumerate() {
            let full = row.iter().map(|(_, w, _)| w - 1.).sum::<f32>() + 1.;
            let width = full.min((self.r.w - 12.).max(0.));
            let trim = (full - width) / row.len() as f32;
            let mut x = self.r.x + (self.r.w - width) / 2.;
            for &(label, w, mode) in row {
                let r = RectPx { x, y: self.selector_y() + line as f32 * 21., w: w - trim, h: 19. };
                x += r.w - 1.;
                buttons.push(Button::new(r, label, mode == selected, mode));
            }
        }
        buttons
    }

    pub fn selector_height(&self) -> f32 {
        if self.selector_columns() == 3 { 52. } else { 31. }
    }

    /// The buttons' own rows, without the margin above them.
    fn selector_rows_h(&self) -> f32 {
        self.selector_height() - Self::SELECTOR_TOP
    }

    /// The first row's top: a gap above the picture, never above the
    /// canvas's own margin.
    fn selector_y(&self) -> f32 {
        let rest = self.r.y + Self::SELECTOR_TOP;
        self.picture_top.map_or(rest, |top| (top - Self::SELECTOR_GAP - self.selector_rows_h()).max(rest))
    }

    /// The picture runs under the buttons (zoomed in, or a tall fit): they
    /// stay at the canvas top on a ground of their own.
    pub fn selector_docked(&self) -> bool {
        self.picture_top.is_some_and(|top| top < self.selector_y() + self.selector_rows_h())
    }

    pub fn draw_selector(&self, items: &mut Vec<Item>, mode: Mode, enabled: bool, cursor: Option<(f32, f32)>) {
        let mode = if enabled { mode } else { Mode::Overlay };
        self.draw_selector_buttons(items, &self.view_buttons(mode), enabled, cursor);
    }

    /// Draws `selector_buttons`: joined segments, on a ground when docked.
    pub fn draw_selector_buttons<A>(&self, items: &mut Vec<Item>, buttons: &[Button<A>], enabled: bool, cursor: Option<(f32, f32)>) {
        if self.selector_docked()
            && let Some(bounds) = buttons.iter().map(|b| b.r).reduce(|a, b| {
                let (x, y) = (a.x.min(b.x), a.y.min(b.y));
                RectPx { x, y, w: (a.x + a.w).max(b.x + b.w) - x, h: (a.y + a.h).max(b.y + b.h) - y }
            }) {
            let pad = 5.;
            let ground = Rect::new(bounds.x - pad, bounds.y - pad, bounds.w + 2. * pad, bounds.h + 2. * pad);
            items.push(Item::Shape(Shape::rect(ground).radius(8.).fill(hex_color(0x1d1b1b))
                .shadow(Shadow::drop([0., 0., 0., 0.5], [0., 2.], 8.))));
        }
        for controls in buttons.chunks(self.selector_columns()) {
            let segments: Vec<_> = controls.iter().map(|c| (c.r, c.label.as_str(), c.selected,
                enabled && cursor.is_some_and(|(x, y)| c.contains(x, y)))).collect();
            segmented(items, &segments, enabled);
        }
    }

    /// Anchor frame and chapter ribbons to the part of the picture the viewer can see.
    pub fn ribbon(&self, items: &mut Vec<Item>, picture: RectPx, row: usize, label: impl Into<String>, fill: [f32; 4], ink: [f32; 4]) {
        if picture.h < 100. { return; }
        let x = (picture.x - 9.).max(self.r.x + 8.) + 11.;
        let y = picture.y.max(self.r.y) + 44. + row as f32 * 30.;
        items.push(Item::Text(TextItem { valign: VAlign::Middle, max_width: Some((picture.w - 30.).max(0.)),
            bg: Some(TextBg { radius: 4., pad_x: 11., pad_y: 3., ..TextBg::new(fill) }),
            ..TextItem::new(x, y, 10.5, ink, label) }));
    }


}
/// One joined row of choices (rectangle, label, selected, hovered), each
/// sharing a 1px edge with its neighbour: the view selector's shape.
pub(crate) fn segmented(items: &mut Vec<Item>, controls: &[(RectPx, &str, bool, bool)], enabled: bool) {
    use figleaf::{StrokeAlign, Text, paint::Align as Place};
    let (Some(first), Some(last)) = (controls.first().map(|c| c.0), controls.last().map(|c| c.0)) else { return };
    let frame = Rect::new(first.x, first.y, last.x + last.w - first.x, first.h);
    items.push(Item::Shape(Shape::rect(frame).radius(5.).fill(hex_color(0x201e1d))
        .shadow(Shadow::drop([0., 0., 0., 0.86], [0., 1.], 1.4))));
    // Paint the selection last so both of its shared edges stay blue.
    for &(r, label, selected, hovered) in controls.iter().filter(|c| !c.2).chain(controls.iter().filter(|c| c.2)) {
        let left = if r.x == first.x { 5. } else { 0. };
        let right = if r.x == last.x { 5. } else { 0. };
        let bounds = Rect::new(r.x, r.y, r.w, r.h);
        let fill = if !enabled { 0x302e2d } else if selected { 0x0059ff } else if hovered { 0x484644 } else { 0x32302f };
        let border = if enabled && selected { fill } else { 0x605f5e };
        items.push(Item::Shape(Shape::rect(bounds).radii([left, right, right, left])
            .fill(hex_color(fill)).stroke(1., hex_color(border), StrokeAlign::Inside)));
        items.push(Item::Label(Text::new(label, bounds).font(1).size(11., 16.)
            .color(hex_color(if !enabled { 0x817e7d } else if selected || hovered { 0xf4f3ed } else { 0xb3b2b2 }))
            .align(Place::Center, Place::Center).clip(bounds)));
    }
}

fn rect(r: RectPx) -> Rect {
    Rect::new(r.x, r.y, r.w, r.h)
}
pub(crate) fn fit_rect(dims: (u32, u32), c: RectPx) -> RectPx {
    let (w, h) = (dims.0.max(1) as f32, dims.1.max(1) as f32);
    let scale = (c.w / w).min(c.h / h).max(0.);
    let (w, h) = (w * scale, h * scale);
    RectPx {
        x: c.x + (c.w - w) / 2.,
        y: c.y + (c.h - h) / 2.,
        w,
        h,
    }
}
pub(crate) fn zoomed(base: RectPx, zoom: f32, center: (f32, f32)) -> RectPx {
    let (w, h) = (base.w * zoom, base.h * zoom);
    RectPx {
        x: base.x + base.w / 2. - center.0 * w,
        y: base.y + base.h / 2. - center.1 * h,
        w,
        h,
    }
}
impl ButtonBar {
    pub const HEIGHT: f32 = 40.0;
    pub const PADDING_X: f32 = 12.0;
    pub const PADDING_Y: f32 = 8.0;
    pub const GAP: f32 = 4.0;
    pub const GROUP_GAP: f32 = 8.0;

    pub fn at(x: f32, y: f32, width: f32) -> Self {
        Self {
            position: BarPosition::Above,
            r: RectPx {
                x,
                y,
                w: width,
                h: Self::HEIGHT,
            },
        }
    }
    pub fn content(&self) -> RectPx {
        let px = Self::PADDING_X.min(self.r.w.max(0.) / 2.);
        let py = Self::PADDING_Y.min(self.r.h.max(0.) / 2.);
        RectPx {
            x: self.r.x + px,
            y: self.r.y + py,
            w: (self.r.w - 2. * px).max(0.),
            h: (self.r.h - 2. * py).max(0.),
        }
    }
    /// `x` and width express page content; vertical metrics belong to the bar.
    pub fn control(&self, x: f32, width: f32) -> RectPx {
        RectPx {
            x,
            w: width,
            ..self.content()
        }
    }
    pub fn trailing(&self, width: f32) -> RectPx {
        let content = self.content();
        self.control(content.x + content.w - width, width)
    }
    pub fn trailing_shortcut(&self, width: f32) -> RectPx {
        let r = self.trailing(width.min(self.content().w));
        self.shortcut(r.x, r.w)
    }
    pub fn draw(&self, items: &mut Vec<Item>) {
        let radii = match self.position {
            BarPosition::Above => Canvas::TOP_CORNERS,
            BarPosition::Below => Canvas::BOTTOM_CORNERS,
        };
        items.push(Item::Shape(Shape::rect(rect(self.r)).radii(radii).fill(hex_color(0x3c3837))));
    }

    pub fn button(
        items: &mut Vec<Item>,
        r: RectPx,
        label: &str,
        selected: bool,
        hovered: bool,
        disabled: bool,
    ) {
        Self::paint_button(items, r, label, selected, hovered, disabled, ButtonStyle::Standard);
    }
    /// Prominent action in the same bar, using the same figleaf text/shape path.
    pub fn primary(items: &mut Vec<Item>, r: RectPx, label: &str, hovered: bool, disabled: bool) {
        Self::paint_button(items, r, label, false, hovered, disabled, ButtonStyle::Primary);
    }
    fn crop_image() -> &'static figleaf::Image {
        static CROP: std::sync::LazyLock<figleaf::Image> = std::sync::LazyLock::new(||
            crate::render::toolbar_icon_image(include_bytes!("../assets/sources-icons/crop.svg")));
        &CROP
    }

    pub(crate) fn crop_icon(items: &mut Vec<Item>, x: f32, y: f32) {
        items.push(Item::Shape(Shape::rect(Rect::new(x, y, 14., 13.))
            .paint(figleaf::Paint::Image(figleaf::ImagePaint::new(Self::crop_image().clone())))));
    }

    /// Shortcut buttons are taller than the neighboring plain actions.
    pub fn shortcut(&self, x: f32, width: f32) -> RectPx {
        RectPx { x, y: self.r.y + (self.r.h - 30.) / 2., w: width, h: 30. }
    }

    pub fn action(items: &mut Vec<Item>, r: RectPx, action: BarAction, label: &str,
                  hovered: bool, disabled: bool) {
        use figleaf::{ImagePaint, Paint, StrokeAlign, Text, paint::Align};
        use std::sync::LazyLock;
        use crate::render::toolbar_icon_image;

        let (key, cap_width, has_icon) = match action {
            BarAction::Preview | BarAction::Cancel => ("P", 22., false),
            BarAction::Render => ("⌘R", 28., false),
            BarAction::Crop => ("C", 22., true),
            BarAction::Mask => ("M", 22., true),
            BarAction::Pipeline => ("⌘P", 28., true),
            BarAction::Export | BarAction::StartExport => ("⌘E", 28., false),
            BarAction::AddProcessor => ("A", 22., false),
        };
        let primary = matches!(action, BarAction::Preview | BarAction::StartExport | BarAction::AddProcessor) && !disabled;
        let ink = hex_color(if disabled { 0x888482 } else { 0xf4f3ed });
        let fill = if primary {
            if hovered { 0x2874ff } else { 0x0059ff }
        } else if hovered && !disabled { 0x504b49 } else { 0x3c3837 };
        let button = Shape::rect(rect(r)).radius(8.).fill(hex_color(fill))
            .stroke(1., hex_color(if primary { fill } else { 0x6e6c69 }), StrokeAlign::Inside)
            .shadow(Shadow::drop([0., 0., 0., 0.39], [0., 1.], 1.5));
        items.push(Item::Shape(button));
        let compact = !has_icon && r.w < 84. || has_icon && r.w < if matches!(action, BarAction::Pipeline) { 112. } else { 88. };
        let inset = if compact { 0. } else if has_icon { 29. } else { 6. };
        let bounds = Rect::new(r.x + inset, r.y, if compact { r.w } else { r.w - inset - 4. - cap_width }, r.h);
        items.push(Item::Label(Text::new(label, bounds).font(1).size(11.5, 14.)
            .color(ink).align(if compact || !has_icon { Align::Center } else { Align::Start }, Align::Center).clip(bounds)));
        if compact || key.is_empty() { return; }

        static MASK: LazyLock<figleaf::Image> = LazyLock::new(|| toolbar_icon_image(include_bytes!("../assets/sources-icons/toolbar-mask.svg")));
        static PIPE: LazyLock<[figleaf::Image; 3]> = LazyLock::new(|| [
            toolbar_icon_image(include_bytes!("../assets/sources-icons/pipeline-outline.svg")),
            toolbar_icon_image(include_bytes!("../assets/sources-icons/pipeline-right.svg")),
            toolbar_icon_image(include_bytes!("../assets/sources-icons/pipeline-left.svg")),
        ]);
        let mut icon = |image: &figleaf::Image, dx, dy, w, h| {
            let glyph = Rect::new(r.x + 17.5 + dx - w / 2., r.y + r.h / 2. + dy - h / 2., w, h);
            items.push(Item::Shape(Shape::rect(glyph).paint(Paint::Image(ImagePaint::new(image.clone())))));
        };
        if matches!(action, BarAction::Pipeline) {
            icon(&PIPE[0], -0.2, -0.22, 17.405, 13.531);
            icon(&PIPE[1], 4.99, -0.21, 6.507, 7.627);
            icon(&PIPE[2], -4.39, -0.21, 9.026, 13.522);
        } else if has_icon {
            icon(&MASK, 0., 0., 11., 11.);
        }
        let x = r.x + r.w - 4. - cap_width;
        let y = r.y + (r.h - 22.) / 2.;
        Self::shortcut_cap(items, x, y, cap_width, key, CapStyle::Canvas, ink);
    }

    pub(crate) fn shortcut_cap(items: &mut Vec<Item>, x: f32, y: f32, width: f32, key: &str, style: CapStyle, ink: [f32; 4]) {
        use figleaf::{LinearGradient, Shadow, StrokeAlign, Text, paint::Align};
        let footer = !matches!(style, CapStyle::Canvas);
        let delete = matches!(style, CapStyle::Delete);
        let opacity = ink[3];
        let gradient = |top, bottom, start, end| LinearGradient::between([0., 0.], [0.6, 1.])
            .stop(start, hex_color(top)).stop(end, hex_color(bottom));
        let (rim, radius) = match style {
            CapStyle::Delete => (0x854ae4, 5.),
            CapStyle::Join => (0xffffff, 6.),
            _ if footer && width >= 30. => (0xa8a8a8, 7.),
            _ => (0xa8a8a8, 6.),
        };
        let outer = Shape::rect(Rect::new(x, y, width, 22.)).radius(radius)
            .gradient(if delete { gradient(0x4c4c4c, 0x1c1c1c, 0.167, 1.) }
                else { gradient(0x343638, 0x111213, 0.062, 0.938) })
            .stroke(1., hex_color(rim), StrokeAlign::Inside)
            .shadow(Shadow::drop([0., 0., 0., 0.8], [0., 1.], 1.))
            .shadow(Shadow::drop([0., 0., 0., 0.5], [0., 1.], 2.));
        items.push(Item::Shape(outer.opacity(opacity)));
        let face = Rect::new(x + 2., y + 1., width - 4., 17.);
        items.push(Item::Shape(Shape::rect(face).radius(if radius == 7. || delete { 4. } else { 3. })
            .gradient(gradient(if delete { 0x232323 } else { 0x2c2b2b }, 0x46494b, 0.183, 0.961))
            .stroke(0.7, hex_color(0x666665), StrokeAlign::Inside)
            .shadow(Shadow::inner([1., 1., 1., 0.16], [0., 1.], 0.))
            .shadow(Shadow::inner([0., 0., 0., 0.32], [0., -1.], 2.)).opacity(opacity)));
        // Return uses the ↵ outline so the cap also works in faces lacking U+21B5.
        if key == "↵" {
            static RETURN: std::sync::LazyLock<figleaf::Image> = std::sync::LazyLock::new(||
                crate::render::toolbar_icon_image(include_bytes!("../assets/frame-icons/footer-return.svg")));
            let glyph = Rect::new(x + (width - 13.) / 2., y + 3.5, 13., 12.);
            items.push(Item::Shape(Shape::rect(glyph).paint(figleaf::Paint::Image(figleaf::ImagePaint::new(RETURN.clone())))));
            return;
        }
        items.push(Item::Label(Text::new(key, face).font(if delete { 0 } else if footer { 6 } else { 1 })
            .size(if delete { 10. } else { 12. }, 13.).color(ink)
            .align(Align::Center, Align::Center)));
    }

    /// Center labels in controls that share a narrow bar.
    pub fn compact(items: &mut Vec<Item>, r: RectPx, label: &str, hovered: bool, disabled: bool, primary: bool) {
        Self::paint_button(items, r, label, false, hovered, disabled, ButtonStyle::Compact { primary });
    }
    fn paint_button(
        items: &mut Vec<Item>,
        r: RectPx,
        label: &str,
        selected: bool,
        hovered: bool,
        disabled: bool,
        style: ButtonStyle,
    ) {
        use figleaf::{Rect, Shadow, Shape, StrokeAlign, Text, paint::Align as Place};
        let primary = matches!(style, ButtonStyle::Primary | ButtonStyle::Compact { primary: true });
        let compact = matches!(style, ButtonStyle::Compact { .. });
        let selected = selected && !disabled;
        let hovered = hovered && !disabled;
        // The attached Figma bar: filled grey buttons with dark outlines; the
        // selected control is a darker, recessed surface. Values are sRGB.
        let fill = hex_color(if primary && !disabled {
            if hovered { 0x2874ff } else { 0x0059ff }
        } else if selected {
            0x302d2b
        } else if hovered {
            0x5b5959
        } else {
            0x4c4847
        });
        // Follow figleaf's abner_button_bar example through the host's ordered
        // figleaf canvas, including CoreText labels (not the legacy quad atlas).
        let button = Shape::rect(Rect::new(r.x, r.y, r.w, r.h))
            .radius(if primary { 8.0 } else { 6.0 })
            .fill(fill)
            .stroke(
                if primary { 0.0 } else { 1.0 },
                hex_color(if selected { 0x211f1e } else { 0x605f5e }),
                StrokeAlign::Inside,
            );
        items.push(Item::Shape(if selected {
            button.shadow(Shadow::inner([0.0, 0.0, 0.0, 0.22], [0.0, 2.0], 2.2))
        } else {
            button
        }));
        let ink = if disabled {
            0x858587
        } else if primary {
            0xffffff
        } else if selected || hovered {
            0xf1efed
        } else {
            0xbab8b8
        };
        let (inset, padding) = if compact { (4., 8.) } else { (10., 18.) };
        let label_rect = Rect::new(r.x + inset, r.y, (r.w - padding).max(1.0), r.h);
        items.push(Item::Label(
            Text::new(label, label_rect)
                .font(1)
                .size(12.0, 16.0)
                .color(hex_color(ink))
                .align(
                    if primary || compact { Place::Center } else { Place::Start },
                    Place::Center,
                )
                .clip(label_rect),
        ));
    }
}

/// Typed host action plus its single drawing/hit-test rectangle.
pub(crate) struct Button<A> {
    pub r: RectPx,
    pub label: String,
    pub selected: bool,
    pub action: A,
    pub hint: &'static str,
}
impl<A> Button<A> {
    pub fn new(r: RectPx, label: &str, selected: bool, action: A) -> Self {
        Self {
            r,
            label: label.into(),
            selected,
            action,
            hint: "",
        }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.r.x && y >= self.r.y && x < self.r.x + self.r.w && y < self.r.y + self.r.h
    }
    pub fn draw(&self, items: &mut Vec<Item>, hovered: bool, disabled: bool) {
        ButtonBar::button(items, self.r, &self.label, self.selected, hovered, disabled);
    }
}
impl ButtonBar {
    /// Equal-width controls with a cap, solved by figleaf auto layout.
    /// The returned rectangles are also the controls' hit targets.
    pub fn row(&self, count: usize, max_width: f32) -> Vec<RectPx> {
        use figleaf::layout::{Node, Tree};
        if count == 0 {
            return Vec::new();
        }
        let gap = Self::GAP;
        let pad = Self::PADDING_X.min(self.r.w.max(0.) / 2.);
        let width =
            ((self.r.w - 2. * pad - gap * (count - 1) as f32) / count as f32).clamp(0., max_width);
        let height = self.content().h;
        let mut tree = Tree::new(
            Node::row()
                .size([self.r.w, self.r.h])
                .paddings([
                    pad,
                    self.content().y - self.r.y,
                    pad,
                    self.content().y - self.r.y,
                ])
                .gap(gap),
        );
        let root = tree.root();
        let ids: Vec<_> = (0..count)
            .map(|_| tree.add(root, Node::fixed([width, height])))
            .collect();
        let solved = tree
            .solve([self.r.w, self.r.h])
            .expect("finite canvas button row");
        ids.into_iter()
            .map(|id| {
                let r = solved[id];
                RectPx {
                    x: self.r.x + r.x,
                    y: self.r.y + r.y,
                    w: r.w,
                    h: r.h,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn view_buttons_rest_on_the_picture_and_dock_at_the_top_when_it_rises_past() {
        let c = Canvas::new(RectPx { x: 0., y: 40., w: 900., h: 600. });
        let top = |c: Canvas| c.view_buttons(Mode::Overlay)[0].r.y;
        assert_eq!(top(c), 52., "no picture: the canvas margin");
        // A letterboxed picture: the row sits a gap above its top edge.
        let low = c.with_picture(RectPx { x: 0., y: 200., w: 900., h: 300. });
        assert_eq!(top(low), 200. - 8. - 19.);
        assert!(!low.selector_docked());
        // Zoomed in, the picture runs under the canvas top: docked on a ground.
        let zoomed = c.with_picture(RectPx { x: -200., y: -100., w: 1400., h: 900. });
        assert_eq!(top(zoomed), 52.);
        assert!(zoomed.selector_docked());
        let mut items = Vec::new();
        zoomed.draw_selector(&mut items, Mode::Overlay, true, None);
        let mut undocked = Vec::new();
        low.draw_selector(&mut undocked, Mode::Overlay, true, None);
        assert_eq!(items.len(), undocked.len() + 1, "the ground is one more shape");
    }
    #[test]
    fn default_fit_reaches_a_canvas_edge_with_a_small_margin() {
        let c = Canvas::new(RectPx { x: 280.0, y: 44.0, w: 900.0, h: 600.0 });
        for dims in [(1920, 1080), (1080, 1920), (640, 480), (4000, 600)] {
            let r = c.fit(dims);
            let dx = r.x - c.r.x;
            let dy = r.y - c.r.y;
            assert!((dx.min(dy) - 24.0).abs() < 0.01);
            assert!((r.w / r.h - dims.0 as f32 / dims.1 as f32).abs() < 0.001);
        }
    }
    #[test]
    fn attachments_reserve_space_and_timeline_can_span_columns() {
        let bounds = RectPx {
            x: 280.,
            y: 44.,
            w: 700.,
            h: 700.,
        };
        let canvas = Canvas::layout(
            bounds,
            Some(BarPosition::Above),
            Some(TimelineAttachment {
                x: 0.,
                width: 1280.,
                transport_height: 50.,
                lanes_height: 198.,
            }),
        );
        let bar = canvas.button_bar.unwrap().r;
        let bottom = canvas.timeline.unwrap();
        assert_eq!(bar.y + bar.h, canvas.r.y);
        assert_eq!(canvas.r.y + canvas.r.h, bottom.transport.y);
        assert_eq!(bottom.transport.y + bottom.transport.h, bottom.lanes.y);
        assert_eq!(bottom.lanes.y + bottom.lanes.h, bounds.y + bounds.h);
        assert_eq!(bottom.lanes.w, 1280.);
        let fullscreen = Canvas::layout(bounds, None, None);
        assert_eq!(fullscreen.r.h, bounds.h);
        assert!(fullscreen.button_bar.is_none() && fullscreen.timeline.is_none());
    }
    #[test]
    fn tiny_layouts_never_produce_negative_viewports() {
        for height in [0., 20., 100., 480.] {
            let c = Canvas::layout(
                RectPx {
                    x: 0.,
                    y: 0.,
                    w: 720.,
                    h: height,
                },
                Some(BarPosition::Above),
                Some(TimelineAttachment {
                    x: 0.,
                    width: 720.,
                    transport_height: 50.,
                    lanes_height: 198.,
                }),
            );
            assert!(c.r.h >= 0.);
            assert!(c.r.y + c.r.h <= height);
            let fit = c.fit_inset((1920, 1080), 24.);
            assert!(fit.w >= 0. && fit.h >= 0.);
        }
    }
    #[test]
    fn button_row_draw_and_hit_share_figleaf_geometry() {
        let bar = ButtonBar {
            position: BarPosition::Below,
            r: RectPx {
                x: 280.,
                y: 44.,
                w: 500.,
                h: 40.,
            },
        };
        let rects = bar.row(5, 116.);
        for (i, r) in rects.iter().enumerate() {
            let button = Button::new(*r, "Button", i == 0, i);
            assert!(button.contains(r.x + r.w / 2., r.y + r.h / 2.));
            assert!(!button.contains(r.x + r.w, r.y));
            assert!(r.x + r.w <= bar.r.x + bar.r.w);
            let mut items = Vec::new();
            button.draw(&mut items, false, false);
            assert!(matches!(items[0], Item::Shape(_)));
            assert!(matches!(items[1], Item::Label(_)));
        }
    }
}
