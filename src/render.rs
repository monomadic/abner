//! Slim wgpu renderer, distilled from switchblade's: sRGB surface,
//! instanced quads in logical pixels, per-video textures with a small
//! blit-generated mip chain (shimmer-free minification of 4K sources —
//! the same reason switchblade mips its hires texture), plus a glyph
//! atlas for the new text stack.

mod footer_split;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use winit::window::Window;

use crate::text::{ATLAS, TextCtx};
use crate::text_edit::FieldLayout;
use crate::recent::{self, THUMB_H, THUMB_W};

const MIP_LEVELS: u32 = 4;

/// The wordmark, baked in like the Dock icon (`main.rs`) so the launch
/// window works from a bare binary with no resource directory.
const LOGO_PNG: &[u8] = include_bytes!("../assets/logo.png");

/// The grid-floor plate the launch window stands on, baked in for the
/// same reason as the wordmark. This is the brand's BARE plate
/// (Backgrounds > `background-02.png`); the composed hero from the same
/// group already carries a lockup and can't be used here.
const PLATE_PNG: &[u8] = include_bytes!("../assets/banner/background-02.png");

/// The decoded wordmark: pixels, size, and the sub-rect the ink actually
/// occupies.
struct Logo {
    rgba: Vec<u8>,
    w: u32,
    h: u32,
    /// UV box of the ink, transparent margin excluded.
    uv: [f32; 4],
    /// Aspect of that box — what the layout wants, never the file's.
    aspect: f32,
}

/// The decoded plate: pixels, size, and where its lit horizon sits.
struct Plate {
    rgba: Vec<u8>,
    w: u32,
    h: u32,
    /// v of the horizon — the brightest row in the image.
    horizon: f32,
}

/// Widen a baked-in PNG (palette, 16-bit, no alpha) to the RGBA8 a
/// texture wants.
pub(crate) fn decode_png(bytes: &'static [u8], what: &str) -> (Vec<u8>, u32, u32) {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = dec.read_info().unwrap_or_else(|_| panic!("{what} png header"));
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or_else(|| panic!("{what} png size"))];
    let info = reader.next_frame(&mut buf).unwrap_or_else(|_| panic!("{what} png pixels"));
    buf.truncate(info.buffer_size());
    (buf, info.width, info.height)
}

/// Decode the launch plate and find its horizon — the brightest row,
/// which is the lit line where the grid floor meets the haze. Measuring
/// it rather than hard-coding a fraction keeps the launch layout
/// independent of which render sits in the slot, the same rule the
/// wordmark's ink box and the glyph metrics follow.
fn decode_plate() -> Plate {
    let (rgba, w, h) = decode_png(PLATE_PNG, "plate");
    let (mut best, mut row) = (-1.0f32, 0u32);
    for y in 0..h {
        let line = &rgba[(y * w * 4) as usize..((y + 1) * w * 4) as usize];
        let mut sum = 0.0f32;
        for x in 0..w as usize {
            sum += line[x * 4] as f32 + line[x * 4 + 1] as f32 + line[x * 4 + 2] as f32;
        }
        if sum > best {
            best = sum;
            row = y;
        }
    }
    Plate { rgba, w, h, horizon: (row as f32 + 0.5) / h as f32 }
}

/// Decode the wordmark to straight-alpha RGBA8 and measure it. The Dock
/// icon goes through AppKit, but a texture needs the pixels in-process —
/// hence the one image-format dependency in the tree.
///
/// The measuring matters: an exported logo carries whatever margin the
/// exporter left (the alternates in assets/logo/ all carry uneven
/// transparent padding, so drawing one whole would sit the mark visibly
/// off-centre in its own box). Trimming to the ink here keeps the launch layout independent
/// of the file's framing — the same reason the renderer measures text
/// rather than letting callers estimate it.
fn decode_logo() -> Logo {
    let (buf, w, h) = decode_png(LOGO_PNG, "logo");

    // Alpha bounding box. The cutoff ignores the near-zero fringe a soft
    // export leaves outside the artwork.
    const INK: u8 = 8;
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0u32, 0u32);
    for y in 0..h {
        let row = &buf[(y * w * 4) as usize..((y + 1) * w * 4) as usize];
        for x in 0..w {
            if row[(x * 4 + 3) as usize] > INK {
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
        }
    }
    // A fully transparent image would leave the box inverted; fall back
    // to the whole texture rather than divide by a negative.
    let (x0, y0, x1, y1) = if x1 >= x0 && y1 >= y0 { (x0, y0, x1, y1) } else { (0, 0, w - 1, h - 1) };
    let (bw, bh) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
    Logo {
        rgba: buf,
        w,
        h,
        uv: [
            x0 as f32 / w as f32,
            y0 as f32 / h as f32,
            (x1 + 1) as f32 / w as f32,
            (y1 + 1) as f32 / h as f32,
        ],
        aspect: bw / bh,
    }
}

pub(crate) const PROCESSOR_GLYPH: usize = 17;

// Original Figma card-instance exports, including their intrinsic view boxes.
const FRAME_ICON_SVGS: [&[u8]; 38] = [
    include_bytes!("../assets/frame-icons/key.svg"), include_bytes!("../assets/frame-icons/i.svg"),
    include_bytes!("../assets/frame-icons/p.svg"), include_bytes!("../assets/frame-icons/b.svg"),
    include_bytes!("../assets/spatial-icons/mask.svg"), include_bytes!("../assets/spatial-icons/crop.svg"),
    include_bytes!("../assets/export-icons/folder.svg"),
    include_bytes!("../assets/export-icons/previous-keyframe.svg"),
    include_bytes!("../assets/export-icons/previous-frame.svg"),
    include_bytes!("../assets/export-icons/play.svg"),
    include_bytes!("../assets/export-icons/next-frame.svg"),
    include_bytes!("../assets/export-icons/next-keyframe.svg"),
    // The default processor icon (Process info pane), tile outline included.
    include_bytes!("../assets/process-icons/processor.svg"),
    include_bytes!("../assets/process-icons/search.svg"),
    // 14: a required mask is missing (alert triangle); 15: it is applied (tick).
    include_bytes!("../assets/process-icons/required-mask.svg"),
    include_bytes!("../assets/process-icons/mask-ready.svg"),
    include_bytes!("../assets/process-icons/catalog-processor.svg"),
    include_bytes!("../assets/process-icons/processor-glyph.svg"),
    include_bytes!("../assets/process-icons/preset-previous.svg"),
    include_bytes!("../assets/process-icons/preset-next.svg"),
    include_bytes!("../assets/process-icons/preset-save.svg"),
    include_bytes!("../assets/process-icons/preset-delete.svg"),
    include_bytes!("../assets/sources-icons/sidebar.svg"),
    include_bytes!("../assets/process-icons/picker-row.svg"),
    include_bytes!("../assets/process-icons/picker-row-idle.svg"),
    include_bytes!("../assets/process-icons/picker-checked.svg"),
    include_bytes!("../assets/process-icons/picker-star.svg"),
    include_bytes!("../assets/process-icons/picker-star-fill.svg"),
    include_bytes!("../assets/process-icons/picker-checked-idle.svg"),
    include_bytes!("../assets/process-icons/picker-favorite.svg"),
    include_bytes!("../assets/process-icons/inspector-save.svg"),
    include_bytes!("../assets/process-icons/inspector-delete.svg"),
    include_bytes!("../assets/process-icons/inspector-arrow.svg"),
    include_bytes!("../assets/process-icons/transport-previous-render.svg"),
    include_bytes!("../assets/process-icons/transport-previous-frame.svg"),
    include_bytes!("../assets/process-icons/transport-play.svg"),
    include_bytes!("../assets/process-icons/transport-next-frame.svg"),
    include_bytes!("../assets/process-icons/transport-next-render.svg"),
];
/// The Process page's render snapshots: `RENDER_THUMBS` atlas cells after the
/// frame icons, so the recent row and the timeline strip never share them.
pub const RENDER_THUMBS: usize = 24;
pub const RENDER_THUMB_SLOT: usize = recent::ATLAS + FRAME_ICON_SVGS.len();
const THUMB_ROWS: usize = (RENDER_THUMB_SLOT + RENDER_THUMBS).div_ceil(recent::ATLAS_COLS);
const ICON_SCALE: f32 = 4.0;

fn frame_icon_tree(index: usize) -> resvg::usvg::Tree {
    resvg::usvg::Tree::from_data(FRAME_ICON_SVGS[index], &resvg::usvg::Options::default())
        .expect("bundled Figma frame icon must parse")
}

fn frame_icon_pixels(index: usize) -> Vec<u8> {
    rasterize_icon(&frame_icon_tree(index), THUMB_W, THUMB_H)
}

/// The same original SVG pixels for Figleaf image paints and atlas-backed controls.
pub(crate) fn toolbar_icon_image(svg: &[u8]) -> figleaf::Image {
    let tree = resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default())
        .expect("bundled Sources toolbar icon must parse");
    let width = (tree.size().width() * ICON_SCALE).ceil() as u32;
    let height = (tree.size().height() * ICON_SCALE).ceil() as u32;
    figleaf::Image::new([width, height], rasterize_icon(&tree, width, height))
}

fn rasterize_icon(tree: &resvg::usvg::Tree, width: u32, height: u32) -> Vec<u8> {
    let mut pix = resvg::tiny_skia::Pixmap::new(width, height).unwrap();
    resvg::render(tree, resvg::tiny_skia::Transform::from_scale(ICON_SCALE, ICON_SCALE), &mut pix.as_mut());
    // resvg returns premultiplied sRGB; the texture pipeline expects straight alpha.
    let mut rgba = pix.data().to_vec();
    for p in rgba.as_chunks_mut::<4>().0.iter_mut() {
        if p[3] > 0 { for c in 0..3 { p[c] = ((p[c] as u32 * 255 + p[3] as u32 / 2) / p[3] as u32).min(255) as u8; } }
    }
    rgba
}

/// Batch key marking a figleaf shape's place in the paint order; the second
/// half of the key is the shape's index in the frame's canvas.
const FIGLEAF: usize = usize::MAX;

pub(crate) const SOURCE_NAME_FONT: usize = 4;
/// The narrowest the clip card's name is squeezed before its transfer badge
/// (COPY / ENCODE) gives way to it.
const SOURCE_NAME_MIN_W: f32 = 48.;
/// What a title ahead of the badges leaves them: a role and four tags.
const SOURCE_TITLE_BADGES_W: f32 = 200.;
/// SF Pro Rounded Medium (wght 510): the header tabs' labels.
pub(crate) const HEADER_TAB_FONT: usize = 8;
const SOURCE_TAG_FONT: usize = 5;

fn paint_order(items:&[Item])->impl Iterator<Item=&Item> {
    let tooltip=|item:&&Item|matches!(item,Item::Text(t) if t.tooltip);
    items.iter().filter(move |item|!tooltip(item)).chain(items.iter().filter(tooltip))
}

/// sRGB → linear for values headed to an `*UnormSrgb` render target that
/// re-encodes on write (the shader's `ui_color`, CPU side).
fn srgb_to_linear(c: f32) -> f64 {
    let c = c as f64;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Premultiply in linear light before the GPU filters video textures.
fn video_texture_pixels(rgba: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    use std::borrow::Cow;
    if rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255) {
        return Cow::Borrowed(rgba);
    }
    let linear = filmcraft_color::srgb_u8_to_linear_table();
    let mut pixels = rgba.to_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = f32::from(pixel[3]) / 255.;
        if pixel[3] != 255 {
            for channel in &mut pixel[..3] {
                *channel = filmcraft_color::linear_to_srgb_u8(linear[*channel as usize] * alpha);
            }
        }
    }
    Cow::Owned(pixels)
}

#[cfg(test)]
#[test]
fn video_texture_alpha_hides_rgb_before_filtering() {
    assert!(matches!(video_texture_pixels(&[1, 2, 3, 255]), std::borrow::Cow::Borrowed(_)));
    assert_eq!(&*video_texture_pixels(&[255, 0, 255, 0, 255, 255, 255, 128]),
        &[0, 0, 0, 0, 188, 188, 188, 128]);
}

/// Fullscreen-triangle blit used to fill each video mip from the previous.
const BLIT_WGSL: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    var out: VsOut;
    let xy = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    out.pos = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(xy.x, 1.0 - xy.y);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(src, samp, in.uv);
}
"#;

/// Compare-shader modes (keep in sync with shader.wgsl).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoMode {
    Tex = 1,
    Delta = 2,
    Split = 3,
    Checker = 4,
    Blend = 5,
}

/// A recent file's thumbnail for atlas cell `slot`: `recent::THUMB_W ×
/// recent::THUMB_H` RGBA, already cover-cropped to 16:9.
pub struct ThumbUpload {
    pub slot: usize,
    pub buf: Vec<u8>,
}

/// One decoded frame to upload into video texture `idx` this frame. The
/// buffer is the decoder's cached frame, shared, so the upload path just
/// drops it afterwards.
pub struct Upload {
    pub idx: usize,
    pub w: u32,
    pub h: u32,
    pub buf: crate::player::Rgba,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectPx {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// A filled rect: optionally rounded, optionally outlined, optionally
/// faded out toward its top edge (the transport scrim).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectItem {
    pub r: RectPx,
    pub color: [f32; 4],
    pub radius: f32,
    pub border_w: f32,
    pub border_color: [f32; 4],
    /// Alpha ramps to zero at the top edge — a bottom-anchored gradient.
    pub fade_up: bool,
    /// The mirror of `fade_up`: opaque at the top edge, gone at the
    /// bottom. The launch plate needs a ground under the traffic lights
    /// as well as one under the message.
    pub fade_down: bool,
    /// Alpha peaks at the horizontal centre and runs out to zero at both
    /// ends — a hairline rule that fades into the ground.
    pub fade_x: bool,
}

impl RectItem {
    pub fn new(r: RectPx, color: [f32; 4]) -> Self {
        Self { r, color, ..Default::default() }
    }
}

impl Default for RectItem {
    fn default() -> Self {
        Self {
            r: RectPx { x: 0.0, y: 0.0, w: 0.0, h: 0.0 },
            color: [0.0; 4],
            radius: 0.0,
            border_w: 0.0,
            border_color: [0.0; 4],
            fade_up: false,
            fade_down: false,
            fade_x: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VAlign {
    /// `y` is the top of the line box.
    Top,
    /// `y` is the line box's vertical centre.
    Middle,
    /// `y` is the bottom of the line box — what pins a label into a
    /// bottom corner without the app guessing the line height.
    Bottom,
}

/// Chip drawn behind a text run. Sized from the run's real measured
/// width, so keycaps and pills fit their label exactly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextBg {
    pub color: [f32; 4],
    pub radius: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    /// Solid offset shadow beneath the chip (keycap depth); alpha 0 = none.
    pub shadow: [f32; 4],
    pub shadow_dy: f32,
}

impl TextBg {
    pub fn new(color: [f32; 4]) -> Self {
        Self {
            color,
            radius: 0.0,
            pad_x: 6.0,
            pad_y: 3.0,
            shadow: [0.0; 4],
            shadow_dy: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextItem {
    /// Proportional SF Compact Rounded for interface labels.
    pub interface: bool,
    /// JetBrains Mono Medium for the shared mode selector.
    pub header: bool,
    /// JetBrains Mono Regular for the reference-video summary.
    pub regular: bool,
    /// SF Pro inspector weight: 0 default, 1 regular, 2 medium, 3 semibold.
    pub inspector: u8,
    /// Anchor point; `align` decides which edge of the run sits here.
    pub x: f32,
    pub y: f32,
    /// Logical px size.
    pub px: f32,
    pub color: [f32; 4],
    pub text: String,
    pub align: Align,
    pub valign: VAlign,
    /// Extra advance per glyph, logical px (CSS letter-spacing).
    pub tracking: f32,
    pub bg: Option<TextBg>,
    /// Floating help is painted last, without inheriting canvas/panel scissors.
    pub tooltip: bool,
    /// UTF-8 byte offset of the caret in a focused single-line field.
    pub caret: Option<usize>,
    pub caret_visible: bool,
    /// Selected UTF-8 byte range of that field, highlighted behind the text.
    pub selection: Option<(usize, usize)>,
    /// Maximum logical width, ellipsized using the renderer's font metrics.
    pub max_width: Option<f32>,
    /// Alternate label to use when the full text exceeds max_width.
    pub compact_text: Option<String>,
    /// Word-wrap into lines no wider than this (logical px), measured by the
    /// renderer; `\n` forces a break. The block is aligned as one box, its
    /// lines left-aligned inside it, and `bg` covers the whole block.
    pub wrap: Option<f32>,
}

impl TextItem {
    pub fn new(x: f32, y: f32, px: f32, color: [f32; 4], text: impl Into<String>) -> Self {
        Self {
            interface: false, header: false, regular: false, inspector: 0,
            x,
            y,
            px,
            color,
            text: text.into(),
            align: Align::Left,
            valign: VAlign::Top,
            tracking: 0.0,
            bg: None,
            tooltip:false,
            caret: None,
            caret_visible: false,
            selection: None,
            max_width: None,
            compact_text: None,
            wrap: None,
        }
    }
}

#[derive(Clone, PartialEq)]
pub enum Item {
    /// Scissor subsequent items to this logical rectangle; None restores the surface.
    Clip(Option<RectPx>),
    /// Outer canvas clip, independent of rectangular cell and overlay scissors.
    RoundedClip(Option<(RectPx, [f32; 4])>),
    Rect(RectItem),
    /// A shape drawn by figleaf with Figma's meaning for strokes, shadows
    /// and clips. Logical px like everything else, painted in list order.
    Shape(figleaf::Shape),
    /// One line of text drawn by figleaf, for labels that carry a Figma text
    /// effect the glyph atlas cannot draw (an inner shadow). Font 0 is the
    /// bundled header face. Everything else stays `Item::Text`.
    Label(figleaf::Text),
    /// A Figma auto-layout row of a `size`² icon, `gap` and a one-line label,
    /// centred as one group in the label's `rect`. The renderer measures the
    /// label, so the group sits where Figma's hugging row puts it.
    IconLabel { icon: figleaf::Image, size: f32, gap: f32, text: figleaf::Text },
    FooterSplit(RectPx),
    /// Filled role and transfer badges followed by outlined format badges.
    /// `title` is white text ahead of the lead pill, on the same row: what
    /// the picture is (a render's processor chain), then its badges.
    SourceFormatTags { bounds: figleaf::Rect, card_title: Option<String>, title: Option<String>, lead: (String, u32), encode_reason: Option<&'static str>, labels: [String; 5] },
    TagRow { x: f32, y: f32, width: f32, labels: Vec<String>, compact: bool },
    /// Soft rectangular shadow. Inner shades the canvas edge; outer sits
    /// behind a fitted video rectangle. Both use logical pixel widths.
    Shadow { r: RectPx, inner: bool, blur: f32, alpha: f32 },
    Video {
        a: usize,
        b: usize,
        r: RectPx,
        uv: [f32; 4],
        mode: VideoMode,
        p0: f32,
        p1: f32,
    },
    Text(TextItem),
    /// The wordmark, drawn from the renderer's own texture. `alpha` fades
    /// it; the rect must already carry the logo's aspect (`Gpu::logo_aspect`).
    Logo { r: RectPx, alpha: f32 },
    /// The launch plate, drawn from the renderer's own texture. `r` is
    /// the cover-fitted rect and may hang outside the window; `alpha`
    /// fades it over the clear.
    Plate { r: RectPx, alpha: f32 },
    /// The wordmark laid FLAT on the plate's floor — the same texture,
    /// hinged at the horizon and projected into the ground plane, so it
    /// recedes with the grid instead of mirroring straight down. `persp`
    /// is the pinhole distance and `tilt` the floor angle; `src_h` is
    /// the standing mark's drawn height, which is what the shader
    /// inverts the projection back to. `r` must be the projected
    /// footprint of that mark (`App::launch_frame` sizes it).
    LogoFloor { r: RectPx, alpha: f32, persp: f32, tilt: f32, src_h: f32 },
    /// The mark's own silhouette as a soft shadow: `mark` is where the
    /// mark itself is drawn, `dy` drops the shadow below it and `blur` is
    /// its softness in logical px (a CSS `drop-shadow`). The renderer
    /// grows the quad by the blur and picks the mip level that matches
    /// it, since only it knows the texture's resolution.
    LogoShadow { mark: RectPx, dy: f32, blur: f32, alpha: f32 },
    /// A radial vignette in `color` across `r`: clear through the middle,
    /// darkening toward the corners (the Splash card's `sp-vignette`).
    Vignette { r: RectPx, color: [f32; 4] },
    /// One-logical-px lines in `color` every 3px down `r` — the brand's
    /// `scanline` overlay.
    Scanlines { r: RectPx, color: [f32; 4] },
    /// A recent file's thumbnail from atlas cell `slot`, clipped to a
    /// rounded rect of `radius` — the launch window's recent row.
    FrameIcon { x: f32, y: f32, index: usize },
    PaintedFrameIcon { x: f32, y: f32, index: usize, tint: Option<[f32; 4]>, opacity: f32 },
    Thumb { r: RectPx, slot: usize, radius: f32, alpha: f32, cover: bool, clip_poster: bool },
    /// `style`: 0 the red / blue wash, 1 painted pixels only, 2 white on black,
    /// 3 a detection under review (proposed pixels at value 100, in orange).
    Mask { r: RectPx, id: u64, revision: u64, width: u32, height: u32, pixels: Arc<Vec<u8>>, style: f32 },
    /// A triangle filling `r`, pointing right (or left): transport glyphs
    /// drawn as geometry, so they centre on their shape — a font's ▶ sits
    /// wherever its metrics put it, which is never the middle of a disc.
    Triangle { r: RectPx, color: [f32; 4], left: bool, radius: f32 },
    /// The same triangle pointing down: flat edge along the top of `r`.
    TriangleDown { r: RectPx, color: [f32; 4], radius: f32 },
    /// A rounded rect filled with 135° diagonal stripes, `period` px of A
    /// then B per cycle (CSS `repeating-linear-gradient(135deg, A 0 p/2,
    /// B p/2 p)`): the film ground of a picture clip.
    Hatch { r: RectPx, a: [f32; 4], b: [f32; 4], radius: f32, period: f32 },
}

/// Everything the renderer needs for one frame.
pub struct FrameDesc {
    pub badge_pointer: Option<(f32, f32)>,
    pub clear: [f32; 4],
    pub uploads: Vec<Upload>,
    /// A new frame of the launch backdrop video, for the plate texture
    /// (`idx` unused). The plate is resized to fit the first one.
    pub plate: Option<Upload>,
    /// Recent-file thumbnails that finished since the last frame.
    pub thumbs: Vec<ThumbUpload>,
    pub items: Vec<Item>,
    pub animating: bool,
    pub redraw_at: Option<Instant>,
}

impl FrameDesc {
    /// Whether the frame carries texture data: it changes what the items
    /// sample, so such a frame presents even if the list is unchanged.
    pub fn has_uploads(&self) -> bool {
        !self.uploads.is_empty() || self.plate.is_some() || !self.thumbs.is_empty()
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    viewport: [f32; 2],
    _pad: [f32; 2],
    /// Where this frame's `Item::Plate` was drawn (x, y, w, h, logical
    /// px): mode 11 samples the plate under itself to hard-light the
    /// reflection onto it, which fixed-function blending can't do.
    plate: [f32; 4],
}

// Native batches index instances; Figleaf batches index canvas items.
type DrawBatch = ((usize, usize), Option<[u32; 4]>, std::ops::Range<u32>);

fn push_figleaf_batch(batches: &mut Vec<DrawBatch>, clip: Option<[u32; 4]>, index: usize) {
    let index = u32::try_from(index).expect("Figleaf item index fits in a draw range");
    match batches.last_mut() {
        Some(((FIGLEAF, _), previous_clip, range))
            if *previous_clip == clip && range.end == index =>
        {
            range.end += 1;
        }
        _ => batches.push(((FIGLEAF, 0), clip, index..index + 1)),
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    pos: [f32; 2],
    size: [f32; 2],
    uv: [f32; 4],
    color: [f32; 4],
    mode: f32,
    p0: f32,
    p1: f32,
    pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ClippedInstance {
    quad: Instance,
    bounds: [f32; 4],
    radii: [f32; 4],
}

struct VideoTex {
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    mips: u32,
    mip_views: Vec<wgpu::TextureView>,
    mip_bgs: Vec<wgpu::BindGroup>,
    dirty: bool,
}

/// The selection highlight behind a focused field's text, #0059ff (sRGB,
/// like every UI colour); the glyphs over it are drawn white.
const SELECTION: [f32; 4] = [0.0, 0.349, 1.0, 1.0];

pub struct Gpu {
    /// The last `render` put a complete picture on screen: it presented,
    /// and the glyph atlas refused nothing. Until it has, an unchanged
    /// item list is not a reason to skip a frame (`Gpu::settled`).
    settled: bool,
    /// The focused field as laid out by the last `render`; empty without one.
    field: FieldLayout,
    /// That field's anchor and horizontal scroll, kept between frames.
    field_scroll: Option<([f32; 2], f32)>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    instances: wgpu::Buffer,
    instance_capacity: usize,
    /// Draws `Item::Shape`s inside the main pass.
    figleaf: figleaf::render::Renderer,
    /// This frame's shapes, kept between frames for its allocation.
    shapes: figleaf::Canvas,
    /// Rasterizes figleaf labels: bundled header face (0), SF Pro Medium (1).
    labels: figleaf::text::coretext::CoreText,
    footer_split: Option<([f32; 2], figleaf::Canvas)>,
    sampler: wgpu::Sampler,
    bgl: wgpu::BindGroupLayout,
    /// Kept so `set_video_dims` can build mip bind groups for textures
    /// created after startup (a drop loads clips at runtime).
    blit_bgl: wgpu::BindGroupLayout,
    videos: Vec<VideoTex>,
    /// The launch wordmark: same texture shape as a video (mip chain and
    /// all — it is drawn at a fraction of its native size), uploaded once
    /// and bound in every group so mode 7 needs no batch key.
    logo: VideoTex,
    /// The launch plate: one texture for the life of the process, bound
    /// in every group like the wordmark, so mode 10 needs no batch key.
    plate: VideoTex,
    /// The thumbnail atlas, `recent::ATLAS` cells of `THUMB_W × THUMB_H` in
    /// rows of `ATLAS_COLS` — bound in every group like the plate, so mode 14
    /// needs no batch key.
    thumbs: VideoTex,
    frame_icon_sizes: [(f32, f32); FRAME_ICON_SVGS.len()],
    mask_tex: wgpu::Texture,
    mask_view: wgpu::TextureView,
    mask_version: Option<(u64, u64)>,
    logo_uv: [f32; 4],
    logo_aspect: f32,
    /// The logo texture's full width in texels, for picking a shadow's
    /// mip level.
    logo_w: f32,
    plate_size: (f32, f32),
    plate_horizon: f32,
    /// Bind groups per (a, b) texture pair, created lazily.
    pair_bgs: HashMap<(usize, usize), wgpu::BindGroup>,
    glyph_tex: wgpu::Texture,
    glyph_view: wgpu::TextureView,
    pub text: TextCtx,
    pub scale: f32,
}

impl Gpu {
    pub async fn new(
        window: Arc<Window>,
        video_dims: &[(u32, u32)],
        text: TextCtx,
    ) -> anyhow::Result<Self> {
        let size = window.inner_size();
        let scale = window.scale_factor() as f32;
        // Launch state has no videos, but the flat/glyph pipeline still
        // needs a valid (0,0) texture pair to bind. Stand up one tiny
        // never-sampled texture so `pair_bg(0, 0)` is well-formed.
        let dummy_dims: [(u32, u32); 1] = [(2, 2)];
        let video_dims: &[(u32, u32)] = if video_dims.is_empty() { &dummy_dims } else { video_dims };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance.create_surface(window)?;
        #[cfg(target_os = "macos")]
        // SAFETY: borrow the live surface's layer only to set its presentation gravity.
        if let Some(metal) = unsafe { surface.as_hal::<wgpu::hal::api::Metal>() } {
            use objc2_quartz_core::{kCAGravityBottomLeft, kCAGravityTopLeft};
            let layer = metal.render_layer().lock();
            // Pin the previous drawable at its original size until the resized
            // frame arrives. The default gravity stretches it to the new bounds.
            let top_left = unsafe {
                if layer.contentsAreFlipped() { kCAGravityBottomLeft } else { kCAGravityTopLeft }
            };
            layer.setContentsGravity(top_left);
        }
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await?;
        // 4K+ sources need texture room; ask for what the adapter has
        // (wgpu's default caps at 8192 — switchblade learning).
        let mut limits = wgpu::Limits::default();
        limits.max_texture_dimension_2d =
            adapter.limits().max_texture_dimension_2d.clamp(8192, 16384);
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_limits: limits,
                ..Default::default()
            })
            .await?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            // The window is opaque (see main.rs): whatever alpha the
            // blending leaves in the target, the compositor must ignore it.
            alpha_mode: [wgpu::CompositeAlphaMode::Opaque]
            .into_iter()
            .find(|m| caps.alpha_modes.contains(m))
            .unwrap_or(caps.alpha_modes[0]),
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("abner"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("abner"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    // Fragment too: mode 11 reads the plate's rect.
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
                tex_entry(3),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                tex_entry(5),
                tex_entry(6),
                tex_entry(7),
                tex_entry(8),
            ],
        });

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("abner"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<ClippedInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x2,
                1 => Float32x2,
                2 => Float32x4,
                3 => Float32x4,
                4 => Float32,
                5 => Float32,
                6 => Float32,
                7 => Float32,
                8 => Float32x4,
                9 => Float32x4,
            ],
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("abner"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(instance_layout)],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Mip-downsample blit (per video texture, after each frame upload).
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mip blit"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });
        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit"),
            entries: &[
                tex_entry(0),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit"),
            bind_group_layouts: &[Some(&blit_bgl)],
            immediate_size: 0,
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mip blit"),
            layout: Some(&blit_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let videos = video_dims
            .iter()
            .map(|&(w, h)| Self::make_video_tex(&device, &blit_bgl, &sampler, w, h))
            .collect();

        let logo_img = decode_logo();
        let (logo_w, logo_h) = (logo_img.w, logo_img.h);
        let logo = Self::make_video_tex(&device, &blit_bgl, &sampler, logo_w, logo_h);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &logo.tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &logo_img.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(logo_w * 4),
                rows_per_image: Some(logo_h),
            },
            wgpu::Extent3d { width: logo_w, height: logo_h, depth_or_array_layers: 1 },
        );

        let plate_img = decode_plate();
        let (plate_w, plate_h) = (plate_img.w, plate_img.h);
        let plate = Self::make_video_tex(&device, &blit_bgl, &sampler, plate_w, plate_h);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &plate.tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &plate_img.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(plate_w * 4),
                rows_per_image: Some(plate_h),
            },
            wgpu::Extent3d { width: plate_w, height: plate_h, depth_or_array_layers: 1 },
        );

        let thumbs = Self::make_video_tex(
            &device,
            &blit_bgl,
            &sampler,
            THUMB_W * recent::ATLAS_COLS as u32,
            THUMB_H * THUMB_ROWS as u32,
        );

        let glyph_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glyphs"),
            size: wgpu::Extent3d { width: ATLAS, height: ATLAS, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mask_tex = Self::make_mask_tex(&device, 1, 1);
        let mask_view = mask_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let glyph_view = glyph_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let instance_capacity = 1024;
        let instances = Self::make_instance_buffer(&device, instance_capacity);
        let figleaf = figleaf::render::Renderer::new(&device, config.format);
        // The button-bar example in figleaf uses SF Pro Medium at weight 510.
        // Keep the existing header face in slot 0 for processor switches.
        let interface_bytes = std::fs::read("/Library/Fonts/SF-Pro.ttf")
            .or_else(|_| std::fs::read("/System/Library/Fonts/SFNS.ttf"))
            .unwrap_or_else(|_| include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf").to_vec());
        let interface_axes = [figleaf::text::Axis { tag: *b"wght", value: 510. }];
        let compact = std::fs::read("/System/Library/Fonts/SFCompact.ttf").ok();
        let rounded = std::fs::read("/System/Library/Fonts/SFCompactRounded.ttf").ok();
        let pro_rounded = std::fs::read("/System/Library/Fonts/SFNSRounded.ttf").ok();
        let semibold = [figleaf::text::Axis { tag: *b"wght", value: 600. }];
        let labels = figleaf::text::coretext::CoreText::new(&[Some(figleaf::text::FontSource {
            bytes: include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
            axes: &[],
        }), Some(figleaf::text::FontSource { bytes: &interface_bytes, axes: &interface_axes }),
            Some(figleaf::text::FontSource { bytes: &interface_bytes, axes: &[] }),
            Some(figleaf::text::FontSource { bytes: include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"), axes: &[] }),
            Some(figleaf::text::FontSource { bytes: compact.as_deref().unwrap_or(&interface_bytes), axes: &interface_axes }),
            Some(figleaf::text::FontSource { bytes: rounded.as_deref().unwrap_or(&interface_bytes), axes: &semibold }),
            Some(figleaf::text::FontSource { bytes: pro_rounded.as_deref().unwrap_or(&interface_bytes), axes: &semibold }),
            Some(figleaf::text::FontSource { bytes: include_bytes!("../assets/fonts/JetBrainsMono-wght-2.211.ttf"),
                axes: &[figleaf::text::Axis { tag: *b"wght", value: 700. }] }),
            // HEADER_TAB_FONT: the header tabs' SF Pro Rounded Medium (Figma 77:778).
            Some(figleaf::text::FontSource { bytes: pro_rounded.as_deref().unwrap_or(&interface_bytes), axes: &interface_axes })])
        .expect("figleaf header and interface fonts must load");

        let mut gpu = Self {
            field: FieldLayout::default(),
            field_scroll: None,
            settled: false,
            surface,
            device,
            queue,
            config,
            pipeline,
            blit_pipeline,
            uniforms,
            instances,
            instance_capacity,
            figleaf,
            shapes: figleaf::Canvas::new(),
            labels,
            footer_split: None,
            sampler,
            bgl,
            blit_bgl,
            videos,
            // Mips are blitted on the first frame, like a video upload.
            logo: VideoTex { dirty: true, ..logo },
            plate: VideoTex { dirty: true, ..plate },
            thumbs,
            frame_icon_sizes: std::array::from_fn(|i| { let t=frame_icon_tree(i); (t.size().width(), t.size().height()) }),
            mask_tex,
            mask_view,
            mask_version: None,
            logo_uv: logo_img.uv,
            logo_aspect: logo_img.aspect,
            logo_w: logo_img.w as f32,
            plate_size: (plate_w as f32, plate_h as f32),
            plate_horizon: plate_img.horizon,
            pair_bgs: HashMap::new(),
            glyph_tex,
            glyph_view,
            text,
            scale,
        };
        // Keyless batches (text/rects before any video item) fall back to
        // the (0, 0) pair — make sure it exists.
        for i in 0..FRAME_ICON_SVGS.len() { gpu.upload_thumb(&ThumbUpload { slot: recent::ATLAS+i, buf: frame_icon_pixels(i) }); }
        gpu.pair_bg(0, 0);
        Ok(gpu)
    }

    /// One video's texture + its blit-filled mip chain. Called at startup
    /// and again whenever the video set changes (a drop loads clips at
    /// runtime), so it takes only borrowed device state.
    fn make_video_tex(
        device: &wgpu::Device,
        blit_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        w: u32,
        h: u32,
    ) -> VideoTex {
        let (w, h) = (w.max(2), h.max(2));
        let mips = (32 - w.max(h).leading_zeros()).min(MIP_LEVELS);
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("video"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mip_views: Vec<_> = (0..mips)
            .map(|i| {
                tex.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: i,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let mip_bgs: Vec<_> = (1..mips as usize)
            .map(|i| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("video mip"),
                    layout: blit_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&mip_views[i - 1]),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(sampler),
                        },
                    ],
                })
            })
            .collect();
        VideoTex { tex, view, mips, mip_views, mip_bgs, dirty: false }
    }

    /// Re-point the video textures at a new set of streams (a drop loaded
    /// clips at runtime). Slots whose dimensions are unchanged KEEP their
    /// texture — an append (A, B gain a C) must not blank the two streams
    /// already on screen, which would otherwise show black until their
    /// next frame lands. Every cached pair bind group holds views into
    /// these textures, so any real change drops the whole cache.
    pub fn set_video_dims(&mut self, dims: &[(u32, u32)]) {
        // Same reason as `new`: with no streams loaded the flat/glyph
        // pipeline still needs a well-formed (0, 0) pair to bind.
        let dummy: [(u32, u32); 1] = [(2, 2)];
        let dims: &[(u32, u32)] = if dims.is_empty() { &dummy } else { dims };
        let mut old = std::mem::take(&mut self.videos).into_iter();
        let mut changed = false;
        let mut videos = Vec::with_capacity(dims.len());
        for &(w, h) in dims {
            let (w, h) = (w.max(2), h.max(2));
            match old.next() {
                Some(v) if v.tex.size().width == w && v.tex.size().height == h => videos.push(v),
                _ => {
                    changed = true;
                    videos.push(Self::make_video_tex(
                        &self.device,
                        &self.blit_bgl,
                        &self.sampler,
                        w,
                        h,
                    ));
                }
            }
        }
        // Anything left over is a stream that went away.
        changed |= old.next().is_some();
        self.videos = videos;
        if changed {
            self.pair_bgs.clear();
            self.pair_bg(0, 0);
        }
    }

    fn make_mask_tex(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mask"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    }

    fn make_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances"),
            size: (std::mem::size_of::<ClippedInstance>() * capacity) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn pair_bg(&mut self, a: usize, b: usize) -> (usize, usize) {
        let key = (a.min(self.videos.len() - 1), b.min(self.videos.len() - 1));
        if !self.pair_bgs.contains_key(&key) {
            let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pair"),
                layout: &self.bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.uniforms.as_entire_binding() },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&self.videos[key.0].view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&self.videos[key.1].view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&self.glyph_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&self.logo.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::TextureView(&self.mask_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: wgpu::BindingResource::TextureView(&self.plate.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: wgpu::BindingResource::TextureView(&self.thumbs.view),
                    },
                ],
            });
            self.pair_bgs.insert(key, bg);
        }
        key
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 || (width, height) == (self.config.width, self.config.height) {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.settled = false;
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
    }

    /// Width / height of the wordmark's INK, margin excluded. The
    /// renderer owns the image, so it owns its proportions too — same
    /// rule as text.
    pub fn logo_aspect(&self) -> f32 {
        self.logo_aspect
    }

    /// The launch plate's pixel size, for the cover fit.
    pub fn plate_size(&self) -> (f32, f32) {
        self.plate_size
    }

    /// Where the plate's lit horizon sits, 0..1 down the image. The
    /// renderer measured it (`decode_plate`) — the launch layout stands
    /// the mark on that line rather than guessing at a fraction.
    pub fn plate_horizon(&self) -> f32 {
        self.plate_horizon
    }

    fn upload_video(&mut self, up: &Upload) {
        let Some(v) = self.videos.get_mut(up.idx) else { return };
        let sz = v.tex.size();
        if up.w != sz.width || up.h != sz.height || up.buf.len() != (up.w * up.h * 4) as usize {
            log::warn!("bad video upload: idx {} {}x{} {}B", up.idx, up.w, up.h, up.buf.len());
            return;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &v.tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &video_texture_pixels(&up.buf),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(up.w * 4),
                rows_per_image: Some(up.h),
            },
            wgpu::Extent3d { width: up.w, height: up.h, depth_or_array_layers: 1 },
        );
        v.dirty = true;
    }

    /// A frame of the launch backdrop video into the plate texture. The
    /// still baked in at startup is a different size, so the first frame
    /// rebuilds the texture (and every cached bind group that holds it);
    /// `plate_size` follows, and the app re-reads it after the frame. The
    /// horizon stays the still's measurement: the video is the same
    /// scene with the same lit line.
    fn upload_plate(&mut self, up: &Upload) {
        if up.buf.len() != (up.w * up.h * 4) as usize {
            log::warn!("bad plate upload: {}x{} {}B", up.w, up.h, up.buf.len());
            return;
        }
        let sz = self.plate.tex.size();
        if up.w != sz.width || up.h != sz.height {
            self.plate =
                Self::make_video_tex(&self.device, &self.blit_bgl, &self.sampler, up.w, up.h);
            self.plate_size = (up.w as f32, up.h as f32);
            self.pair_bgs.clear();
            self.pair_bg(0, 0);
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.plate.tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &up.buf,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(up.w * 4),
                rows_per_image: Some(up.h),
            },
            wgpu::Extent3d { width: up.w, height: up.h, depth_or_array_layers: 1 },
        );
        self.plate.dirty = true;
    }

    /// A finished thumbnail into its cell of the recent row's atlas.
    fn upload_thumb(&mut self, up: &ThumbUpload) {
        if up.slot >= RENDER_THUMB_SLOT + RENDER_THUMBS || up.buf.len() != (THUMB_W * THUMB_H * 4) as usize {
            log::warn!("bad thumbnail upload: slot {} {}B", up.slot, up.buf.len());
            return;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.thumbs.tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: (up.slot % recent::ATLAS_COLS) as u32 * THUMB_W, y: (up.slot / recent::ATLAS_COLS) as u32 * THUMB_H, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &up.buf,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(THUMB_W * 4),
                rows_per_image: Some(THUMB_H),
            },
            wgpu::Extent3d { width: THUMB_W, height: THUMB_H, depth_or_array_layers: 1 },
        );
        self.thumbs.dirty = true;
    }

    /// Upload one rect of the CPU glyph atlas. The source slice starts at
    /// the rect's first byte with the atlas width as its row pitch, so no
    /// copy-out is needed.
    fn upload_glyph_rect(&self, x: u32, y: u32, w: u32, h: u32) {
        let offset = (y * ATLAS + x) as usize;
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.glyph_tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &self.text.atlas[offset..],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ATLAS),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }

    /// The height `text` takes word-wrapped to `width` in a figleaf face, as
    /// an `Item::Label` with `wrap()` draws it. Layout that must make room
    /// for a paragraph asks here instead of estimating.
    pub fn wrapped_height(&mut self, text: &str, font: usize, size: f32, line_height: f32, width: f32) -> Option<f32> {
        use figleaf::text::{ParagraphStyle, TextRun, TextTruncation, layout_text};
        let run = [TextRun::new(text).font(font).size(size, line_height)];
        let lines = layout_text(&mut self.labels, &run, [width, 1e6], true, ParagraphStyle::default(), TextTruncation::Disabled, None).ok()?;
        Some(lines.iter().map(|l| l.height + l.spacing_after).sum())
    }

    /// Where the caret can sit in the field the last `render` drew focused.
    pub fn take_field(&mut self) -> FieldLayout {
        std::mem::take(&mut self.field)
    }

    /// Whether the screen already shows everything the last frame asked
    /// for, so drawing the same list again would change nothing. False
    /// after a frame that could not present (occluded, lost surface) or
    /// whose text the glyph atlas refused, and after a resize.
    pub fn settled(&self) -> bool {
        self.settled
    }

    pub fn render(&mut self, desc: &FrameDesc, viewport: (f32, f32)) {
        self.settled = false;
        self.field = FieldLayout::default();
        let kept_scroll = self.field_scroll.take();
        for up in &desc.uploads {
            // Preview slots follow source slots and can change dimensions.
            if up.idx >= self.videos.len() || self.videos[up.idx].tex.width() != up.w || self.videos[up.idx].tex.height() != up.h {
                let mut dims: Vec<_> = self.videos.iter().map(|v| (v.tex.width(), v.tex.height())).collect();
                dims.resize(dims.len().max(up.idx + 1), (2, 2));
                dims[up.idx] = (up.w, up.h);
                self.set_video_dims(&dims);
            }
            self.upload_video(up);
        }
        if let Some(up) = &desc.plate {
            self.upload_plate(up);
        }
        for up in &desc.thumbs {
            self.upload_thumb(up);
        }
        for item in &desc.items {
            if let Item::Mask { id, revision, width, height, pixels, .. } = item {
                if self.mask_version == Some((*id, *revision)) { continue; }
                if self.mask_tex.width() != *width || self.mask_tex.height() != *height {
                    self.mask_tex = Self::make_mask_tex(&self.device, *width, *height);
                    self.mask_view = self.mask_tex.create_view(&wgpu::TextureViewDescriptor::default());
                    self.pair_bgs.clear();
                    self.pair_bg(0, 0);
                }
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo { texture: &self.mask_tex, mip_level: 0,
                        origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    pixels,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(*width), rows_per_image: Some(*height) },
                    wgpu::Extent3d { width: *width, height: *height, depth_or_array_layers: 1 },
                );
                self.mask_version = Some((*id, *revision));
            }
        }
        // A deferred atlas reset lands here, before any layout in this
        // frame hands out a UV; the wiped texture goes up whole.
        if self.text.begin_frame() {
            self.upload_glyph_rect(0, 0, ATLAS, ATLAS);
        }

        // Build instances + draw batches (bind-group key per range).
        let mut data: Vec<ClippedInstance> = Vec::new();
        let mut batches: Vec<DrawBatch> = Vec::new();
        let scale = self.scale;
        // Mode 0 carries the border colour in the uv slot (see shader.wgsl).
        let rect_inst = |ri: &RectItem| Instance {
            pos: [ri.r.x, ri.r.y],
            size: [ri.r.w, ri.r.h],
            uv: ri.border_color,
            color: ri.color,
            mode: 0.0,
            p0: ri.radius,
            p1: ri.border_w,
            pad: if ri.fade_up {
                1.0
            } else if ri.fade_down {
                2.0
            } else if ri.fade_x {
                3.0
            } else {
                0.0
            },
        };
        let mut clip = None;
        let mut shapes = std::mem::take(&mut self.shapes);
        shapes.clear();
        let mut plate_rect = [0.0, 0.0, 1.0, 1.0];
        let mut rounded_clip: Option<(RectPx, [f32; 4])> = None;
        let mut badge_tooltip = None;
        let mut ordered = paint_order(&desc.items);
        loop {
            let tooltip;
            let item = if let Some(item) = ordered.next() {
                item
            } else if let Some(item) = badge_tooltip.take() {
                tooltip = item;
                rounded_clip = None;
                &tooltip
            } else { break };
            let pointer = desc.badge_pointer.filter(|&(x, y)| {
                clip.is_none_or(|[cx, cy, w, h]: [u32; 4]| {
                    x * scale >= cx as f32 && x * scale < (cx + w) as f32
                        && y * scale >= cy as f32 && y * scale < (cy + h) as f32
                })
            });
            let (bounds, radii) = rounded_clip.map_or(([0.; 4], [0.; 4]), |(r, radii)| ([r.x, r.y, r.w, r.h], radii));
            let push = |data: &mut Vec<ClippedInstance>,
                            batches: &mut Vec<DrawBatch>,
                            clip: Option<[u32; 4]>,
                            key: Option<(usize, usize)>,
                            inst: Instance| {
                let idx = data.len() as u32;
                data.push(ClippedInstance { quad: inst, bounds, radii });
                // A figleaf marker (see `FIGLEAF`) has no bind group to inherit.
                let key = key.unwrap_or_else(|| {
                    batches.iter().rev().find(|b| b.0.0 != FIGLEAF).map(|b| b.0).unwrap_or((0, 0))
                });
                match batches.last_mut() {
                    Some((k, c, range)) if *k == key && *c == clip => range.end = idx + 1,
                    _ => batches.push((key, clip, idx..idx + 1)),
                }
            };
            if let Item::Plate { r, .. } = item {
                plate_rect = [r.x, r.y, r.w, r.h];
            }
            match item {
                Item::RoundedClip(region) => rounded_clip = *region,
                Item::Clip(rect) => {
                    clip = rect.map(|r| scissor(r, scale, self.config.width, self.config.height));
                }
                Item::Rect(ri) => {
                    // An opaque panel painted over the tag also covers its hit area.
                    if badge_tooltip.is_some() && ri.color[3] == 1.
                        && pointer.is_some_and(|(x, y)| crate::app::contains(ri.r, x, y)) {
                        badge_tooltip = None;
                    }
                    push(&mut data, &mut batches, clip, None, rect_inst(ri));
                }
                // Combine adjacent Figleaf items without crossing native items or clips.
                Item::Shape(shape) => {
                    push_figleaf_batch(&mut batches, clip, shapes.items().len());
                    let mut value = shape.clone();
                    if let Some((r, radii)) = rounded_clip {
                        let rect = figleaf::Rect::new(r.x, r.y, r.w, r.h);
                        if value.clip.is_none() {
                            // Figleaf's frame outline clips even a full-window shadow analytically.
                            value.clip_transform = figleaf::Transform::IDENTITY;
                            value.clip = Some(figleaf::paint::Outline { rect, radii, radii_y: radii });
                        } else {
                            value.clips.push(figleaf::Clip::rounded_rect(rect, radii));
                        }
                    }
                    shapes.shape(value);
                }
                Item::Label(text) => {
                    push_figleaf_batch(&mut batches, clip, shapes.items().len());
                    let mut value = text.clone();
                    if let Some((r, radii)) = rounded_clip {
                        // Limit coverage work to the label's box.
                        value.clips.push(figleaf::Clip::rect(value.transform.bounds(value.rect)));
                        value.clips.push(figleaf::Clip::rounded_rect(figleaf::Rect::new(r.x, r.y, r.w, r.h), radii));
                    }
                    shapes.text(value);
                }
                Item::IconLabel { icon, size, gap, text } => {
                    use figleaf::text::{Backend, Style};
                    let style = Style { font: text.font, size: text.size, line_height: text.line_height, letter_spacing: text.letter_spacing };
                    let advance = self.labels.measure(&text.string, style).map_or(0., |m| m.advance as f32);
                    let r = text.rect;
                    let x = r.x + ((r.w - size - gap - advance) / 2.).max(0.);
                    let mut glyph = figleaf::Shape::rect(figleaf::Rect::new(x, r.y + (r.h - size) / 2., *size, *size))
                        .paint(figleaf::Paint::Image(figleaf::ImagePaint::new(icon.clone())));
                    let left = x + size + gap;
                    let mut label = text.clone();
                    label.rect = figleaf::Rect::new(left, r.y, (r.x + r.w - left).max(0.), r.h);
                    if let Some((c, radii)) = rounded_clip {
                        let c = figleaf::Rect::new(c.x, c.y, c.w, c.h);
                        glyph.clips.push(figleaf::Clip::rounded_rect(c, radii));
                        label.clips.push(figleaf::Clip::rounded_rect(c, radii));
                    }
                    // A batch range grows one item per call: one call per item.
                    push_figleaf_batch(&mut batches, clip, shapes.items().len());
                    shapes.shape(glyph);
                    push_figleaf_batch(&mut batches, clip, shapes.items().len());
                    shapes.text(label);
                }
                Item::Shadow { r, inner, blur, alpha } => {
                    let spread = if *inner { 0.0 } else { blur * 1.5 };
                    push(&mut data, &mut batches, clip, None, Instance {
                        pos: [r.x - spread, r.y - spread],
                        size: [r.w + 2.0 * spread, r.h + 2.0 * spread],
                        uv: [0.0; 4],
                        color: [0.0, 0.0, 0.0, *alpha],
                        mode: 16.0,
                        p0: spread,
                        p1: *blur,
                        pad: if *inner { 1.0 } else { 0.0 },
                    });
                }
                Item::Video { a, b, r, uv, mode, p0, p1 } => {
                    let key = self.pair_bg(*a, *b);
                    push(&mut data, &mut batches, clip, Some(key), Instance {
                        pos: [r.x, r.y],
                        size: [r.w, r.h],
                        uv: *uv,
                        color: [0.0; 4],
                        mode: *mode as u8 as f32,
                        p0: *p0,
                        p1: *p1,
                        pad: 0.0,
                    });
                }
                Item::Mask { r, style, .. } => push(&mut data, &mut batches, clip, None, Instance {
                    pos: [r.x, r.y], size: [r.w, r.h], uv: [0.0, 0.0, 1.0, 1.0],
                    color: [0.0; 4], mode: 8.0, p0: *style, p1: 0.0, pad: 0.0,
                }),
                Item::Triangle { r, color, left, radius } => push(&mut data, &mut batches, clip, None, Instance {
                    pos: [r.x, r.y],
                    size: [r.w, r.h],
                    uv: [0.0; 4],
                    color: *color,
                    mode: 9.0,
                    p0: *radius,
                    p1: if *left { 1.0 } else { 0.0 },
                    pad: 0.0,
                }),
                Item::Hatch { r, a, b, radius, period } => push(&mut data, &mut batches, clip, None, Instance {
                    pos: [r.x, r.y],
                    size: [r.w, r.h],
                    uv: *b,
                    color: *a,
                    mode: 15.0,
                    p0: *radius,
                    p1: *period,
                    pad: 0.0,
                }),
                Item::TriangleDown { r, color, radius } => push(&mut data, &mut batches, clip, None, Instance {
                    pos: [r.x, r.y],
                    size: [r.w, r.h],
                    uv: [0.0; 4],
                    color: *color,
                    mode: 9.0,
                    p0: *radius,
                    p1: 2.0,
                    pad: 0.0,
                }),
                Item::Logo { r, alpha } => push(&mut data, &mut batches, clip, None, Instance {
                    pos: [r.x, r.y],
                    size: [r.w, r.h],
                    uv: self.logo_uv,
                    color: [0.0, 0.0, 0.0, *alpha],
                    mode: 7.0,
                    p0: 0.0,
                    p1: 0.0,
                    pad: 0.0,
                }),
                Item::Plate { r, alpha } => push(&mut data, &mut batches, clip, None, Instance {
                    pos: [r.x, r.y],
                    size: [r.w, r.h],
                    uv: [0.0, 0.0, 1.0, 1.0],
                    color: [0.0, 0.0, 0.0, *alpha],
                    mode: 10.0,
                    p0: 0.0,
                    p1: 0.0,
                    pad: 0.0,
                }),
                // The logo's uv box rides the flat `border` slot (see
                // shader.wgsl): mode 11 computes its own varying uv, so
                // the interpolated one is of no use to it.
                Item::LogoFloor { r, alpha, persp, tilt, src_h } => {
                    push(&mut data, &mut batches, clip, None, Instance {
                        pos: [r.x, r.y],
                        size: [r.w, r.h],
                        uv: self.logo_uv,
                        color: [0.0, 0.0, 0.0, *alpha],
                        mode: 11.0,
                        p0: *persp,
                        p1: *tilt,
                        pad: *src_h,
                    })
                }
                Item::LogoShadow { mark, dy, blur, alpha } => {
                    // Grow the quad (and its uv box with it) so the blur
                    // has room to fall off instead of being cut at the
                    // ink's edge; outside the ink the texture's own
                    // transparent margin supplies the zeros.
                    let [u0, v0, u1, v1] = self.logo_uv;
                    let e = blur * 1.5;
                    let (du, dv) = (e / mark.w * (u1 - u0), e / mark.h * (v1 - v0));
                    // One mip level halves the resolution: pick the level
                    // whose texel is as wide as the blur.
                    let texel = mark.w / ((u1 - u0) * self.logo_w);
                    let level = (blur / texel).max(1.0).log2();
                    push(&mut data, &mut batches, clip, None, Instance {
                        pos: [mark.x - e, mark.y + dy - e],
                        size: [mark.w + e * 2.0, mark.h + e * 2.0],
                        uv: [u0 - du, v0 - dv, u1 + du, v1 + dv],
                        color: [0.0, 0.0, 0.0, *alpha],
                        mode: 12.0,
                        p0: level,
                        p1: 0.0,
                        pad: 0.0,
                    })
                }
                Item::Vignette { r, color } => push(&mut data, &mut batches, clip, None, Instance {
                    pos: [r.x, r.y],
                    size: [r.w, r.h],
                    uv: [0.0; 4],
                    color: *color,
                    mode: 13.0,
                    p0: 0.0,
                    p1: 0.0,
                    pad: 0.0,
                }),
                Item::Scanlines { r, color } => push(&mut data, &mut batches, clip, None, Instance {
                    pos: [r.x, r.y],
                    size: [r.w, r.h],
                    uv: [0.0; 4],
                    color: *color,
                    mode: 13.0,
                    p0: 1.0,
                    p1: 0.0,
                    pad: 0.0,
                }),
                Item::FrameIcon { x, y, index } | Item::PaintedFrameIcon { x, y, index, .. } => {
                    let (mode, color) = match item {
                        Item::PaintedFrameIcon { tint, opacity, .. } => {
                            let mut color = tint.unwrap_or([1.; 4]);
                            color[3] *= opacity;
                            (if tint.is_some() { 17. } else { 14. }, color)
                        }
                        _ => (14., [1.; 4]),
                    };
                    let (w, h) = self.frame_icon_sizes[*index];
                    let slot = recent::ATLAS + *index;
                    let tw = (THUMB_W * recent::ATLAS_COLS as u32) as f32;
                    let th = (THUMB_H * THUMB_ROWS as u32) as f32;
                    let u = (slot % recent::ATLAS_COLS) as f32 * THUMB_W as f32;
                    let v = (slot / recent::ATLAS_COLS) as f32 * THUMB_H as f32;
                    push(&mut data, &mut batches, clip, None, Instance {
                        pos: [*x, *y], size: [w, h],
                        uv: [u/tw, v/th, (u+w*ICON_SCALE)/tw, (v+h*ICON_SCALE)/th],
                        color, mode, p0:0.0,p1:0.0,pad:0.0,
                    });
                }
                Item::Thumb { r, slot, radius, alpha, cover, clip_poster } => {
                    // Half a texel in from the cell's edges, so the
                    // neighbouring cell never bleeds in through filtering.
                    let (nu, nv) = (recent::ATLAS_COLS as f32, THUMB_ROWS as f32);
                    let (hu, hv) = (0.5 / (THUMB_W as f32 * nu), 0.5 / (THUMB_H as f32 * nv));
                    let (u0, v0) = ((*slot % recent::ATLAS_COLS) as f32 / nu, (*slot / recent::ATLAS_COLS) as f32 / nv);
                    // Cover the rect: crop the 16:9 cell to its aspect, centred.
                    let (cell, want) = (THUMB_W as f32 / THUMB_H as f32, r.w / r.h.max(1e-3));
                    let (ku, kv) = if !cover { (1.0, 1.0) } else if want > cell { (1.0, cell / want) } else { (want / cell, 1.0) };
                    let (cu, cv) = ((1.0 - ku) / (2.0 * nu), (1.0 - kv) / (2.0 * nv));
                    push(&mut data, &mut batches, clip, None, Instance {
                        pos: [r.x, r.y],
                        size: [r.w, r.h],
                        uv: [u0 + cu + hu, v0 + cv + hv, u0 + 1.0 / nu - cu - hu, v0 + 1.0 / nv - cv - hv],
                        color: [0.0, 0.0, 0.0, *alpha],
                        mode: 14.0,
                        p0: *radius,
                        p1: if *clip_poster { 1.0 } else { 0.0 },
                        pad: 0.0,
                    })
                }
                Item::FooterSplit(r) => {
                    let size = [r.w, r.h];
                    if self.footer_split.as_ref().is_none_or(|(cached, _)| *cached != size) {
                        let mut component = figleaf::Canvas::new();
                        if let Err(error) = footer_split::draw_selection(&mut component,
                            size.map(Some), [1, 6], &mut self.labels) {
                            log::error!("Could not lay out the Split footer button: {error}");
                            continue;
                        }
                        self.footer_split = Some((size, component));
                    }
                    let component = &self.footer_split.as_ref().unwrap().1;
                    let first = shapes.items().len();
                    shapes.append_at(component.clone(), [r.x, r.y]);
                    for index in first..shapes.items().len() {
                        push_figleaf_batch(&mut batches, clip, index);
                    }
                }
                Item::SourceFormatTags { bounds, lead, labels, encode_reason, card_title, title } => {
                    use figleaf::text::{Backend, Style};
                    let style = Style { font: SOURCE_TAG_FONT, size: 10., line_height: 11., letter_spacing: 0.6 };
                    let mut x = bounds.x;
                    let mut y = bounds.y;
                    if let Some(title) = title.as_deref().filter(|t| !t.is_empty()) {
                        // The badges keep their room; the title gives way
                        // and is cut at its end rather than pushing them off.
                        let name = Style { font: SOURCE_NAME_FONT, size: 11., line_height: 11., letter_spacing: 0. };
                        let natural = self.labels.measure(title, name).map_or(0., |m| m.advance.ceil() as f32);
                        let room = (bounds.w - SOURCE_TITLE_BADGES_W).max(SOURCE_NAME_MIN_W);
                        let w = natural.min(room);
                        if w > 0. {
                            let r = figleaf::Rect::new(x, y - 1., w, 13.);
                            push_figleaf_batch(&mut batches, clip, shapes.items().len());
                            shapes.text(figleaf::Text::new(title, r).font(SOURCE_NAME_FONT)
                                .size(11., 13.).text_truncation(figleaf::text::TextTruncation::Ending)
                                .clip(r).color([1.; 4]));
                            x += w + 6.;
                        }
                    }
                    let tags = std::iter::once((&lead.0, Some(lead.1)))
                        .chain(labels.iter().map(|label| {
                            let fill = match label.as_str() {
                                "COPY" => Some(0x20c45f),
                                "ENCODE" => Some(crate::app::ENCODE_BADGE_FILL),
                                _ => None,
                            };
                            (label, fill)
                        }));
                    for (index, (label, mut fill)) in tags.enumerate() {
                        let title_row = card_title.is_some() && index == 1;
                        let style = if title_row { Style { size: 9., ..style } } else { style };
                        if title_row {
                            fill = match label.as_str() {
                                "COPY" => Some(0x00ffa6),
                                "ENCODE" => Some(0xca3aff),
                                _ => None,
                            };
                        }
                        if card_title.is_some() && index == 2 {
                            x = bounds.x;
                            y = bounds.y + 17.;
                        }
                        if label.is_empty() && !title_row { continue; }
                        let mut width = if label.is_empty() { 0. } else {
                            let Ok(metrics) = self.labels.measure(label, style) else { continue };
                            metrics.advance.ceil() as f32 + 6.
                        };
                        // A narrow card keeps the name: the badge beside it
                        // goes before the name is ellided to nothing.
                        if title_row && width + 5. + SOURCE_NAME_MIN_W > bounds.w { width = 0.; }
                        if title_row && let Some(title) = card_title {
                            let offset = if width > 0. { width + 5. } else { 0. };
                            let name = figleaf::Rect::new(x + offset, y, (bounds.w - offset).max(0.), 13.);
                            if name.w > 0. {
                                push_figleaf_batch(&mut batches, clip, shapes.items().len());
                                shapes.text(figleaf::Text::new(title, name).font(SOURCE_NAME_FONT)
                                    .size(10., 13.).text_truncation(figleaf::text::TextTruncation::Ending)
                                    .clip(name).color([1.; 4]));
                            }
                            if width == 0. { continue; }
                        }
                        if x + width > bounds.x + bounds.w {
                            if title_row || width > bounds.w || y + 25. > bounds.y + bounds.h { break; }
                            x = bounds.x;
                            y += 14.;
                        }
                        let badge = figleaf::Rect::new(x, y, width, 11.);
                        push_figleaf_batch(&mut batches, clip, shapes.items().len());
                        if label == "ENCODE" && let Some(reason) = encode_reason
                            && let Some((px, py)) = pointer
                            && px >= x && px < x + width && py >= y && py < y + badge.h {
                            let right = px > viewport.0 / 2.;
                            let above = y > viewport.1 - 60.;
                            badge_tooltip = Some(Item::Text(TextItem {
                                tooltip: true, interface: true,
                                align: if right { Align::Right } else { Align::Left },
                                valign: if above { VAlign::Bottom } else { VAlign::Top },
                                wrap: Some((viewport.0 / 2. - 20.).max(1.)),
                                bg: Some(TextBg { radius: 5., pad_x: 8., pad_y: 5.,
                                    ..TextBg::new(crate::app::hex_color(0x272727)) }),
                                ..TextItem::new(px.clamp(10., viewport.0.max(20.) - 10.),
                                    if above { y - 9. } else { y + badge.h + 9. }, 12., [1.; 4], *reason)
                            }));
                        }
                        let shape = figleaf::Shape::rect(badge).radius(3.);
                        shapes.shape(match fill {
                            Some(fill) => shape.fill(crate::app::hex_color(fill)),
                            None => shape.fill([0., 0., 0., 0.31])
                                .stroke(1., [1., 1., 1., 0.46], figleaf::StrokeAlign::Inside),
                        });
                        push_figleaf_batch(&mut batches, clip, shapes.items().len());
                        let text = figleaf::Text::new(label, badge).font(style.font)
                            .size(style.size, style.line_height).letter_spacing(style.letter_spacing)
                            .align(figleaf::paint::Align::Center, figleaf::paint::Align::Center)
                            .color(if fill.is_some() { crate::app::hex_color(0x101018) } else { [1.; 4] });
                        shapes.text(if title_row { text.text_decoration(figleaf::text::TextDecoration::Underline) } else { text });
                        x += width + 3.;
                    }
                }
                Item::TagRow { x, y, width, labels, compact } => {
                    self.text.set_interface(false);
                    self.text.set_header(true);
                    self.text.set_regular(false);
                    self.text.set_inspector(0);
                    let (size, gap, padding, height) = if *compact { (9., 3., 2., 14.) } else { (10., 4., 3., 16.) };
                    let chrome = 2.0 * padding * labels.len() as f32
                        + gap * labels.len().saturating_sub(1) as f32;
                    let natural: f32 = labels.iter()
                        .map(|label| self.text.layout(label, size * scale, 0.0).w / scale)
                        .sum();
                    let px = (size * (width - chrome) / natural.max(1.0)).clamp(8.0, size);
                    let mut left = *x;
                    for label in labels {
                        let available = x + width - left - 2.0 * padding;
                        if available <= 0.0 {
                            break;
                        }
                        let fitted = self.text.fit(label, px * scale, 0.0, available * scale);
                        if fitted.is_empty() {
                            break;
                        }
                        let line = self.text.layout(&fitted, px * scale, 0.0);
                        let w = line.w / scale + 2.0 * padding;
                        let rect = RectPx { x: left, y: y - height / 2., w, h: height };
                        push(&mut data, &mut batches, clip, None, rect_inst(&RectItem {
                            radius: if *compact { 2. } else { 3. },
                            border_w: 1.0,
                            border_color: crate::app::hex_color(if *compact { 0xb3bdc9 } else { 0xd8d8d8 }),
                            ..RectItem::new(rect, crate::app::hex_color(0x090909))
                        }));
                        let top = y - line.h / scale / 2.0;
                        for q in &line.quads {
                            push(&mut data, &mut batches, clip, None, Instance {
                                pos: [((left + padding) * scale + q.x).round() / scale,
                                      (top * scale + q.y).round() / scale],
                                size: [q.w / scale, q.h / scale],
                                uv: q.uv,
                                color: [1.0; 4],
                                mode: 6.0,
                                p0: 0.0,
                                p1: 0.0,
                                pad: 0.0,
                            });
                        }
                        left += w + gap;
                    }
                }
                Item::Text(t) => {
                    let clip=if t.tooltip {None}else{clip};
                    self.text.set_interface(t.interface);
                    self.text.set_header(t.header);
                    self.text.set_regular(t.regular);
                    self.text.set_inspector(t.inspector);
                    let lines: Vec<String> = match (t.caret, t.wrap) {
                        (Some(_), _) => vec![t.text.clone()],
                        (None, Some(w)) => self.text.wrap(&t.text, t.px * scale, t.tracking * scale, w * scale),
                        (None, None) => vec![t.max_width.map_or_else(
                            || t.text.clone(),
                            |w| self.text.fit_with_fallback(&t.text, t.compact_text.as_deref(), t.px * scale, t.tracking * scale, w * scale),
                        )],
                    };
                    let laid: Vec<_> = lines.iter().map(|l| self.text.layout(l, t.px * scale, t.tracking * scale)).collect();
                    // Lines advance by 1.3x the line box, a readable lead for
                    // tooltip paragraphs; a single line is exactly its box.
                    let line_h = laid.first().map_or(0.0, |l| l.h) / scale;
                    let lead = (line_h * 1.3).round();
                    let tw = laid.iter().map(|l| l.w).fold(0.0, f32::max) / scale;
                    let th = line_h + lead * laid.len().saturating_sub(1) as f32;
                    let mut x0 = match t.align {
                        Align::Left => t.x,
                        Align::Center => t.x - tw / 2.0,
                        Align::Right => t.x - tw,
                    };
                    let y0 = match t.valign {
                        VAlign::Top => t.y,
                        VAlign::Middle => t.y - th / 2.0,
                        VAlign::Bottom => t.y - th,
                    };
                    // A focused field: the pen position of every grapheme
                    // boundary places the caret and the selection, and goes
                    // back to the app for pointer picking.
                    let stops = t.caret.map(|_| self.text.stops(&t.text, t.px * scale, t.tracking * scale));
                    let stop = |at: usize| stops.iter().flatten().find(|s| s.0 >= at).map_or(tw, |s| s.1 / scale);
                    let caret_width = t.caret.map_or(tw, stop);
                    let mut span = (x0, x0 + tw);
                    let mut clip = clip;
                    if let Some(width) = t.max_width.filter(|_| t.caret.is_some()) {
                        let left = match t.align {
                            Align::Left => t.x,
                            Align::Center => t.x - width / 2.0,
                            Align::Right => t.x - width,
                        };
                        if tw + 2.0 > width {
                            // The text stays where it was scrolled to and only
                            // moves to keep the caret in view: a click must not
                            // slide the text out from under the pointer.
                            let kept = kept_scroll.filter(|(at, _)| *at == [t.x, t.y]).map_or(0.0, |(_, s)| s);
                            let scroll = kept.max(caret_width + 2.0 - width).min(caret_width)
                                .clamp(0.0, tw + 2.0 - width);
                            x0 = left - scroll;
                            self.field_scroll = Some(([t.x, t.y], scroll));
                        }
                        span = (left, left + width);
                        let [x, _, w, _] = scissor(RectPx { x: left, y: 0., w: width, h: 0. },
                            scale, self.config.width, self.config.height);
                        let [cx, cy, cw, ch] = clip.unwrap_or([0, 0, self.config.width, self.config.height]);
                        let start = x.max(cx);
                        clip = Some([start, cy, (x + w).min(cx + cw).saturating_sub(start), ch]);
                    }
                    if let Some(bg) = &t.bg {
                        let chip = RectPx {
                            x: x0 - bg.pad_x,
                            y: y0 - bg.pad_y,
                            w: tw + bg.pad_x * 2.0,
                            h: th + bg.pad_y * 2.0,
                        };
                        if t.tooltip {
                            let blur = 8.;
                            let spread = blur * 1.5;
                            push(&mut data,&mut batches,clip,None,Instance {
                                pos:[chip.x-spread,chip.y+3.-spread],size:[chip.w+2.*spread,chip.h+2.*spread],
                                uv:[0.;4],color:[0.,0.,0.,0.55],mode:16.,p0:spread,p1:blur,pad:-1. - bg.radius,
                            });
                        } else if bg.shadow[3] > 0.0 {
                            let mut sh = chip;
                            sh.y += bg.shadow_dy;
                            push(&mut data, &mut batches, clip, None, rect_inst(&RectItem {
                                r: sh,
                                color: bg.shadow,
                                radius: bg.radius,
                                ..Default::default()
                            }));
                        }
                        push(&mut data, &mut batches, clip, None, rect_inst(&RectItem {
                            r: chip,
                            color: bg.color,
                            radius: bg.radius,
                            ..Default::default()
                        }));
                    }
                    if let Some((from, to)) = t.selection.filter(|_| t.caret.is_some()) {
                        let (from, to) = (stop(from), stop(to));
                        push(&mut data, &mut batches, clip, None, rect_inst(&RectItem::new(
                            RectPx { x: x0 + from, y: y0 - 1.0, w: to - from + 1.0, h: th.max(t.px) + 2.0 },
                            SELECTION,
                        )));
                    }
                    if let Some(stops) = &stops {
                        self.field = FieldLayout {
                            text: t.text.clone(),
                            stops: stops.iter().map(|s| (s.0, x0 + s.1 / scale)).collect(),
                            left: span.0,
                            right: span.1,
                        };
                    }
                    if t.caret.is_some() && t.caret_visible {
                        push(&mut data, &mut batches, clip, None, rect_inst(&RectItem::new(
                            RectPx { x: ((x0 + caret_width + 1.0) * scale).round() / scale,
                                y: y0, w: 1.0 / scale, h: th.max(t.px) }, t.color,
                        )));
                    }
                    // Selected glyphs invert to white: a glyph is selected
                    // when its centre sits inside the highlight.
                    let lit = t.selection.filter(|_| t.caret.is_some())
                        .map(|(from, to)| (stop(from) * scale, stop(to) * scale));
                    for (n, line) in laid.iter().enumerate() {
                        let ly = y0 + lead * n as f32;
                        for q in &line.quads {
                            let mid = q.x + q.w / 2.0;
                            let color = if lit.is_some_and(|(from, to)| mid >= from && mid < to) { [1.0; 4] } else { t.color };
                            push(&mut data, &mut batches, clip, None, Instance {
                                pos: [((x0 * scale + q.x).round()) / scale, ((ly * scale + q.y).round()) / scale],
                                size: [q.w / scale, q.h / scale],
                                uv: q.uv,
                                color,
                                mode: 6.0,
                                p0: 0.0,
                                p1: 0.0,
                                pad: 0.0,
                            });
                        }
                    }
                }
            }
        }
        // Glyphs rasterized during layout go up as their own rects, not
        // as a whole-atlas re-upload (4 MiB per new glyph otherwise).
        let pending = std::mem::take(&mut self.text.pending);
        for u in &pending {
            self.upload_glyph_rect(u.x, u.y, u.w, u.h);
        }

        let target = [self.config.width, self.config.height];
        if let Err(e) = self.figleaf.prepare(&self.device, &self.queue, &shapes, target, scale, &mut self.labels) {
            log::warn!("figleaf: {e}");
        }
        for p in self.figleaf.problems() {
            log::warn!("figleaf left out item {}: {}", p.item, p.reason);
        }
        self.shapes = shapes;

        if data.len() > self.instance_capacity {
            self.instance_capacity = data.len().next_power_of_two();
            self.instances = Self::make_instance_buffer(&self.device, self.instance_capacity);
        }
        if !data.is_empty() {
            self.queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&data));
        }
        self.queue.write_buffer(
            &self.uniforms,
            0,
            bytemuck::bytes_of(&Uniforms {
                viewport: [viewport.0, viewport.1],
                _pad: [0.0; 2],
                plate: plate_rect,
            }),
        );

        let surface_tex = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            other => {
                match other {
                    wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                        self.surface.configure(&self.device, &self.config);
                    }
                    wgpu::CurrentSurfaceTexture::Occluded => {}
                    _ => log::warn!("no surface texture this frame"),
                }
                // The uploads above are only STAGED: wgpu holds every
                // write_texture/write_buffer until the next submit. With no
                // surface nothing else submits, so an occluded launch window
                // grew by one backdrop frame (~3.7MB) per idle tick without
                // bound. An empty submit flushes them; the dirty mip chains
                // wait for the next real frame.
                self.queue.submit(std::iter::empty());
                return;
            }
        };
        let view = surface_tex.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });

        // Refresh dirty video mip chains (queued writes land first).
        for v in self
            .videos
            .iter_mut()
            .chain(std::iter::once(&mut self.logo))
            .chain(std::iter::once(&mut self.plate))
            .chain(std::iter::once(&mut self.thumbs))
        {
            if !v.dirty {
                continue;
            }
            v.dirty = false;
            for i in 1..v.mips as usize {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("video mip"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &v.mip_views[i],
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.blit_pipeline);
                pass.set_bind_group(0, &v.mip_bgs[i - 1], &[]);
                pass.draw(0..3, 0..1);
            }
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // sRGB surface: the clear value is linear, but
                        // `clear` is authored as an sRGB colour like the
                        // rest of the palette (see ui_color in the shader).
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            // The window is transparent, and both the
                            // blend state and the surface's alpha mode
                            // are PREmultiplied, so the clear colour is
                            // scaled by its own alpha here.
                            r: srgb_to_linear(desc.clear[0]) * desc.clear[3] as f64,
                            g: srgb_to_linear(desc.clear[1]) * desc.clear[3] as f64,
                            b: srgb_to_linear(desc.clear[2]) * desc.clear[3] as f64,
                            a: desc.clear[3] as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_vertex_buffer(0, self.instances.slice(..));
            for (key, clip, range) in &batches {
                let [x, y, w, h] = clip.unwrap_or([0, 0, self.config.width, self.config.height]);
                if w == 0 || h == 0 { continue; }
                pass.set_scissor_rect(x, y, w, h);
                if key.0 == FIGLEAF {
                    self.figleaf.draw_items(&mut pass, range.start as usize..range.end as usize);
                    pass.set_pipeline(&self.pipeline);
                    pass.set_vertex_buffer(0, self.instances.slice(..));
                    continue;
                }
                pass.set_bind_group(0, &self.pair_bgs[key], &[]);
                pass.draw(0..6, range.clone());
            }
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(surface_tex);
        self.settled = !self.text.refused();
    }
}

/// Clamp scissors to the physical surface, including off-screen/empty logical rects.
fn scissor(r: RectPx, scale: f32, width: u32, height: u32) -> [u32; 4] {
    let x = (r.x * scale).floor().clamp(0.0, width as f32) as u32;
    let y = (r.y * scale).floor().clamp(0.0, height as f32) as u32;
    let right = ((r.x + r.w.max(0.0)) * scale).ceil().clamp(x as f32, width as f32) as u32;
    let bottom = ((r.y + r.h.max(0.0)) * scale).ceil().clamp(y as f32, height as f32) as u32;
    [x, y, right - x, bottom - y]
}

#[cfg(test)]
mod workspace_tests {
    use super::*;

    #[test]
    fn figleaf_batches_preserve_clip_and_native_draw_boundaries() {
        let clip = Some([0, 0, 40, 40]);
        let other_clip = Some([10, 10, 20, 20]);
        let mut batches = Vec::new();
        push_figleaf_batch(&mut batches, clip, 0);
        push_figleaf_batch(&mut batches, clip, 1);
        push_figleaf_batch(&mut batches, other_clip, 2);
        batches.push(((1, 1), other_clip, 0..3));
        push_figleaf_batch(&mut batches, other_clip, 3);
        push_figleaf_batch(&mut batches, None, 4);
        push_figleaf_batch(&mut batches, None, 5);
        assert_eq!(
            batches,
            [
                ((FIGLEAF, 0), clip, 0..2),
                ((FIGLEAF, 0), other_clip, 2..3),
                ((1, 1), other_clip, 0..3),
                ((FIGLEAF, 0), other_clip, 3..4),
                ((FIGLEAF, 0), None, 4..6),
            ]
        );
    }

    #[test]
    fn scissors_stay_inside_the_surface() {
        assert_eq!(scissor(RectPx { x: -5.0, y: 20.0, w: 50.0, h: 100.0 }, 2.0, 100, 100), [0, 40, 90, 60]);
        assert_eq!(scissor(RectPx { x: 80.0, y: 0.0, w: 50.0, h: 20.0 }, 2.0, 100, 100), [100, 0, 0, 40]);
    }
}

#[cfg(test)]
mod frame_icon_tests {
    use super::*;

    #[test]
    fn tooltip_paint_order_is_above_later_canvas_and_transport_items() {
        let mut tip=TextItem::new(0.,0.,10.,[1.;4],"help");tip.tooltip=true;
        let items=vec![Item::Text(tip),Item::Clip(Some(RectPx{x:0.,y:0.,w:1.,h:1.})),Item::Rect(RectItem::default()),Item::Text(TextItem::new(0.,0.,10.,[1.;4],"transport"))];
        let ordered:Vec<_>=paint_order(&items).collect();
        assert!(matches!(ordered.last(),Some(Item::Text(t)) if t.tooltip&&t.text=="help"));
        assert!(matches!(ordered[0],Item::Clip(_)));
        assert!(matches!(ordered[2],Item::Text(t) if t.text=="transport"));
    }
    #[test]
    fn spatial_icons_fit_the_atlas_and_preserve_the_figma_viewbox() {
        for i in [4,5] {
            let tree=frame_icon_tree(i);
            assert_eq!((tree.size().width(),tree.size().height()),(20.,20.));
            assert!(frame_icon_pixels(i).as_chunks::<4>().0.iter().any(|p|p[3]>200));
            assert!((recent::ATLAS+i)/recent::ATLAS_COLS<THUMB_ROWS);
        }
    }
    #[test]
    fn export_svg_controls_fit_the_atlas_at_their_figma_sizes() {
        for (i,size) in [(14,(16.,16.)),(15,(16.,16.)),(16,(26.,26.)),(17,(17.,17.)),(18,(25.,23.)),(19,(25.,23.)),(20,(25.,23.)),(21,(25.,23.)),(23,(18.,18.)),(24,(18.,18.)),(25,(16.,16.)),(26,(19.,19.)),(27,(9.,8.)),(6,(20.,20.)),(7,(34.,24.)),(8,(34.,24.)),(9,(34.,34.)),(10,(34.,24.)),(11,(34.,24.))] {
            let tree=frame_icon_tree(i);
            assert_eq!((tree.size().width(),tree.size().height()),size);
            assert!(size.0*ICON_SCALE<THUMB_W as f32 && size.1*ICON_SCALE<THUMB_H as f32);
            assert!(frame_icon_pixels(i).as_chunks::<4>().0.iter().any(|p|p[3]>0));
        }
    }
    #[test]
    fn figma_svg_icons_render_nonempty_distinct_pixels_at_intrinsic_size() {
        let mut images = Vec::new();
        for i in 0..4 {
            let tree = frame_icon_tree(i);
            assert!(tree.size().width()*ICON_SCALE < THUMB_W as f32);
            assert!(tree.size().height()*ICON_SCALE < THUMB_H as f32);
            let pixels = frame_icon_pixels(i);
            assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 200));
            assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0 && p[3] < 255));
            assert!(pixels.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).all(|p| p[..3] == [27,31,34]));
            assert!(!images.contains(&pixels));
            images.push(pixels);
        }
    }
}
