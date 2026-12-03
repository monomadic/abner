//! Active source card at the top of the Process sidebar (Figma 962:10030).
use super::*;
use crate::render::{SOURCE_NAME_FONT, decode_png, toolbar_icon_image};
use figleaf::{
    Image, ImagePaint, ImageScaleMode, Paint, Rect, Shape, StrokeAlign, Text, Transform,
};
use std::sync::LazyLock;

static STRIP: LazyLock<Image> = LazyLock::new(|| {
    let (rgba, w, h) = decode_png(
        include_bytes!("../../assets/process-icons/source-strip.png"),
        "source strip",
    );
    Image::new([w, h], rgba)
});
static TRIM: LazyLock<Image> = LazyLock::new(|| {
    toolbar_icon_image(include_bytes!("../../assets/process-icons/source-trim.svg"))
});
static TRIM_LEFT: LazyLock<Image> = LazyLock::new(|| {
    toolbar_icon_image(include_bytes!(
        "../../assets/process-icons/source-trim-left.svg"
    ))
});
static TRIM_RIGHT: LazyLock<Image> = LazyLock::new(|| {
    toolbar_icon_image(include_bytes!(
        "../../assets/process-icons/source-trim-right.svg"
    ))
});

impl Panel {
    pub(super) fn draw_source_indicator(&self, items: &mut Vec<Item>, card: RectPx) {
        draw_source_card(items, card, self.source, self.source_dims, &self.filename, self.fps, &self.source_codec);
    }
}
/// The clip card: stripe ground, cover-fitted live thumbnail, name and the
/// format tags. The Process and Export sidebars both lead with it.
pub(crate) fn draw_source_card(items: &mut Vec<Item>, card: RectPx, slot: usize, dims: [u32; 2],
    filename: &str, fps: f64, codec: &str) {
    {
        // Keep the stripe pitch constant as the sidebar resizes. Figma crops
        // the upper-left 19.0667% × 80% of its texture at the 260pt design width.
        let crop = Transform::new([[0.19066667 * card.w / 260., 0., 0.], [0., 0.8, 0.]]);
        let ground = ImagePaint::new(STRIP.clone())
            .scale_mode(ImageScaleMode::Crop(crop))
            .opacity(0.84);
        // Abner blends in linear light. Match Figma’s white strokes over the dark strip.
        items.push(Item::Shape(
            Shape::rect(Rect::new(card.x, card.y, card.w, card.h))
                .radius(7.)
                .paint(Paint::Image(ground))
                .stroke(1., [1., 1., 1., 0.10], StrokeAlign::Inside),
        ));

        for (x, y, image) in [
            (4., 8., &*TRIM),
            (6., 8., &*TRIM_LEFT),
            (card.w - 6., 7., &*TRIM),
            (card.w - 4., 7., &*TRIM_RIGHT),
        ] {
            let trim = ImagePaint::new(image.clone()).rotation(-90.).opacity(0.11);
            items.push(Item::Shape(
                Shape::rect(Rect::new(card.x + x, card.y + y, 1., 27.)).paint(Paint::Image(trim)),
            ));
        }

        let thumb = RectPx {
            x: card.x + 13.,
            y: card.y + 8.,
            w: 47.,
            h: 27.,
        };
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

        let width = (card.w - 73. - 9.).max(0.);
        let name = Rect::new(card.x + 73., card.y + 7., width, 17.);
        items.push(Item::Label(
            Text::new(filename, name)
                .font(SOURCE_NAME_FONT)
                .size(10., 12.)
                .text_truncation(figleaf::text::TextTruncation::Ending)
                .clip(name)
                .color([1.; 4]),
        ));
        let extension = std::path::Path::new(filename)
            .extension()
            .unwrap_or_default()
            .to_string_lossy();
        items.push(Item::SourceFormatTags {
            bounds: Rect::new(name.x, card.y + 24., width, 11.),
            labels: [
                format!("{}P", dims[1]),
                format!("{}FPS", fps_label(fps)),
                codec.to_uppercase(),
                extension.to_uppercase(),
            ],
        });
    }
}
