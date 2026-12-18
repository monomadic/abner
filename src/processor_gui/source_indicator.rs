//! Active source card shared by the workspace sidebars (Figma 1095:9065).
use super::*;
use crate::render::{decode_png, toolbar_icon_image};
use figleaf::{Image, ImagePaint, ImageScaleMode, Paint, Rect, Shape, StrokeAlign, Transform};
use std::sync::LazyLock;

// Composite Figma's translucent tints in sRGB once. Layering the same fills
// on the linear-light canvas makes the card much brighter and washes out the stripes.
static STRIPS: LazyLock<[Image; 3]> = LazyLock::new(|| {
    let (rgba, w, h) = decode_png(
        include_bytes!("../../assets/process-icons/source-strip.png"),
        "source strip",
    );
    [
        ([201., 219., 255.], 0.21),
        ([0., 255., 68.], 0.29),
        ([128., 0., 255.], 0.38),
    ]
    .map(|(tint, alpha)| {
        let mut pixels = rgba.clone();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let stripe = f32::from(pixel[3]) / 255. * 0.84;
            let opacity = alpha + stripe * (1. - alpha);
            for channel in 0..3 {
                pixel[channel] = ((tint[channel] * alpha
                    + f32::from(pixel[channel]) * stripe * (1. - alpha))
                    / opacity)
                    .round() as u8;
            }
            pixel[3] = (255. * opacity).round() as u8;
        }
        Image::new([w, h], pixels)
    })
});

#[derive(Clone, Copy, Default)]
pub(crate) enum ClipStatus {
    #[default]
    Unmodified,
    Copy,
    Encode(&'static str),
}

impl ClipStatus {
    pub(crate) fn reason(self) -> Option<&'static str> {
        if let Self::Encode(reason) = self {
            Some(reason)
        } else {
            None
        }
    }
}

static TRIMS: LazyLock<[[Image; 2]; 3]> = LazyLock::new(|| {
    [
        [
            toolbar_icon_image(include_bytes!(
                "../../assets/process-icons/clip-neutral-left.svg"
            )),
            toolbar_icon_image(include_bytes!(
                "../../assets/process-icons/clip-neutral-right.svg"
            )),
        ],
        [
            toolbar_icon_image(include_bytes!(
                "../../assets/process-icons/clip-copy-left.svg"
            )),
            toolbar_icon_image(include_bytes!(
                "../../assets/process-icons/clip-copy-right.svg"
            )),
        ],
        [
            toolbar_icon_image(include_bytes!(
                "../../assets/process-icons/clip-encode-left.svg"
            )),
            toolbar_icon_image(include_bytes!(
                "../../assets/process-icons/clip-encode-right.svg"
            )),
        ],
    ]
});

/// Below this card width the clip card drops its thumbnail, so the name
/// and the tags keep one line each.
pub(crate) const SOURCE_SUMMARY_THUMB_MIN_W: f32 = 215.;

/// Active clip summary shared by Timeline, Process and Export.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_source_summary(
    items: &mut Vec<Item>,
    sidebar: RectPx,
    slot: usize,
    dims: [u32; 2],
    filename: &str,
    fps: f64,
    codec: &str,
    status: ClipStatus,
) {
    let width = sidebar.w - 2. * RAIL_PAD_X;
    // One height at every width: the card never wraps its tags onto a
    // second row. Narrow, it gives up the thumbnail first; then the name
    // ellides and the tags that no longer fit are left out (render.rs).
    let height = 42.;
    let card = RectPx {
        x: sidebar.x + RAIL_PAD_X,
        y: sidebar.y + (SOURCE_SUMMARY_H - height) / 2.,
        w: width,
        h: height,
    };
    let (trim, border, border_alpha) = match status {
        ClipStatus::Unmodified => (0, 0xffffff, 0.16),
        ClipStatus::Copy => (1, 0x70ff38, 0.24),
        ClipStatus::Encode(_) => (2, 0x9f5aff, 0.40),
    };
    // Figma crops the same upper-left region of the stripe texture in every state.
    let crop = Transform::new([[0.19066667 * card.w / 260., 0., 0.], [0., 0.8, 0.]]);
    let ground = ImagePaint::new(STRIPS[trim].clone()).scale_mode(ImageScaleMode::Crop(crop));
    let mut stroke = hex_color(border);
    stroke[3] = border_alpha;
    items.push(Item::Shape(
        Shape::rect(Rect::new(card.x, card.y, card.w, card.h))
            .radius(7.)
            .paint(Paint::Image(ground))
            .stroke(1., stroke, StrokeAlign::Inside),
    ));
    for (index, x, y, w, h) in [(0, 0.5, 6.5, 6., 30.), (1, card.w - 7., 7., 4., 27.)] {
        items.push(Item::Shape(
            Shape::rect(Rect::new(card.x + x, card.y + y + (height - 42.) / 2., w, h))
                .paint(Paint::Image(ImagePaint::new(TRIMS[trim][index].clone()))),
        ));
    }
    let thumb = (width >= SOURCE_SUMMARY_THUMB_MIN_W).then(|| RectPx {
        x: card.x + 13.,
        y: card.y + (height - 27.) / 2.,
        w: (card.w - 180.).clamp(27., 52.),
        h: 27.,
    });
    if let Some(thumb) = thumb {
        let aspect = dims[0].max(1) as f32 / dims[1].max(1) as f32;
        let u = (thumb.w / thumb.h / aspect).min(1.);
        let v = (aspect * thumb.h / thumb.w).min(1.);
        items.push(Item::Video {
            a: slot,
            b: slot,
            r: thumb,
            uv: [(1. - u) / 2., (1. - v) / 2., (1. + u) / 2., (1. + v) / 2.],
            mode: VideoMode::Tex,
            p0: 3.,
            p1: 0.,
        });
        items.push(Item::Shape(
            Shape::rect(Rect::new(thumb.x, thumb.y, thumb.w, thumb.h))
                .radius(3.)
                .stroke(1., [1., 1., 1., 0.38], StrokeAlign::Inside),
        ));
    }

    let x = thumb.map_or(card.x + 13., |thumb| thumb.x + thumb.w + 8.);
    let bounds = Rect::new(x, card.y + 7., (card.x + card.w - 10. - x).max(0.), height - 14.);
    let [resolution, cadence] = resolution_tags(dims, fps);
    let container = std::path::Path::new(filename)
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_uppercase();
    let transfer = match status {
        ClipStatus::Unmodified => "",
        ClipStatus::Copy => "COPY",
        ClipStatus::Encode(_) => "ENCODE",
    };
    items.push(Item::SourceFormatTags {
        bounds,
        lead: (String::new(), 0),
        card_title: Some(filename.into()),
        title: None,
        encode_reason: status.reason(),
        labels: [
            transfer.into(),
            resolution,
            cadence,
            codec.to_uppercase(),
            container,
        ],
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(width: f32) -> Vec<Item> {
        let mut items = Vec::new();
        let sidebar = RectPx { x: 0., y: 0., w: width + 2. * RAIL_PAD_X, h: SOURCE_SUMMARY_H };
        draw_source_summary(&mut items, sidebar, 0, [1920, 1080], "clip.mkv", 29.97, "h264", ClipStatus::Copy);
        items
    }

    fn tags(items: &[Item]) -> Rect {
        items.iter().find_map(|item| match item {
            Item::SourceFormatTags { bounds, .. } => Some(*bounds),
            _ => None,
        }).unwrap()
    }

    /// The card is one height at every width and draws no rule under
    /// itself; narrow, it gives up its thumbnail before the text does.
    #[test]
    fn narrow_clip_card_drops_the_thumbnail_and_keeps_one_line() {
        let wide = card(260.);
        assert!(wide.iter().any(|item| matches!(item, Item::Video { .. })));
        assert!(!wide.iter().any(|item| matches!(item, Item::Rect(r) if r.r.h == 1.)));
        for width in [214., 160., 90.] {
            let narrow = card(width);
            assert!(!narrow.iter().any(|item| matches!(item, Item::Video { .. })), "{width}");
            let bounds = tags(&narrow);
            assert_eq!(bounds.h, 28.);
            assert!(bounds.x + bounds.w <= RAIL_PAD_X + width, "{width}");
        }
        // Losing the thumbnail gives the text its room back.
        assert_eq!(tags(&card(214.)).x, RAIL_PAD_X + 13.);
        assert!(tags(&wide).x > RAIL_PAD_X + 13. + 27.);
    }
}
