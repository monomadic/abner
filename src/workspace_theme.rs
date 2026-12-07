//! Abner Cream colors for the workspace drawing list. Video, masks, poster
//! textures and controls drawn directly over the picture keep their own colors.
use crate::app::hex_color;
use crate::render::{Item, RectPx};
use figleaf::{Paint, Rect};

pub(crate) const PAPER: u32 = 0xe8e7e2;
const PANEL: u32 = 0xf4f3ed;
const INK: u32 = 0x222422;
const MUTED: u32 = 0x666963;
const LINE: u32 = 0xc6c8c0;

type Color = [f32; 4];

fn rgb(c: Color) -> u32 {
    let byte = |v: f32| (v * 255.).round() as u32;
    byte(c[0]) << 16 | byte(c[1]) << 8 | byte(c[2])
}

fn neutral(c: Color) -> bool {
    let [r, g, b, _] = c;
    r.max(g).max(b) - r.min(g).min(b) <= 0.085
}

fn recolor(c: &mut Color, value: u32) {
    let alpha = c[3];
    *c = hex_color(value);
    c[3] = alpha;
}

fn surface(c: &mut Color) {
    if c[3] == 0. {
        return;
    }
    let value = match rgb(*c) {
        // Canvas, attached toolbar, buttons, controls and track colors.
        0x1d1b1b | 0x242322 => 0x5f5957,
        0x3c3837 => 0xa6a6a2,
        0x4c4847 => 0xc1beba,
        0x302d2b | 0x312d2b => 0xaaa7a2,
        0x303132 | 0x303234 => 0xcdcecf,
        0x1c1d1c | 0x191919 | 0x1a1a1a => 0xffffff,
        0x11151b => PAPER,
        0x25282b | 0x0c1d2f | 0x0f2438 | 0x112a42 => return, // film and audio lanes
        0x9fa89f | 0x8c938c | 0xdadeda => return,            // processor catalog LCD
        0x000000 if c[3] < 1. => return,                     // shadow or modal scrim
        _ if !neutral(*c) => return, // source IDs, actions and status accents
        _ => match (c[1] * 255.).round() as u8 {
            0..=8 => PANEL,
            9..=24 => PAPER,
            25..=47 => 0xdeddd7,
            48..=79 => LINE,
            80..=127 => 0xa6a6a2,
            128..=191 => MUTED,
            _ => INK,
        },
    };
    recolor(c, value);
}

fn ink(c: &mut Color) {
    // The LCD's own ink and accents intentionally match across both modes.
    if c[3] == 0. {
        return;
    }
    if matches!(rgb(*c), crate::app::SOURCE_SECONDARY | 0x7a8694 | 0x9aa6b4) {
        recolor(c, MUTED);
        return;
    }
    if !neutral(*c) || rgb(*c) == 0x3c3a3a {
        return;
    }
    let value = match (c[1] * 255.).round() as u8 {
        0..=36 => PANEL, // reversed type on a contrasting badge
        37..=150 => MUTED,
        151..=207 => 0x50534e,
        _ => INK,
    };
    recolor(c, value);
}

fn edge(c: &mut Color) {
    if c[3] > 0. && neutral(*c) && rgb(*c) != 0x3c3a3a {
        recolor(c, if c[1] < 0.3 { LINE } else { 0x888a82 });
    }
}

fn paint(p: &mut Paint, map: fn(&mut Color)) {
    match p {
        Paint::Solid(c) => map(c),
        Paint::Linear(g) | Paint::Gradient(g) => {
            for stop in &mut g.stops {
                map(&mut stop.color);
            }
        }
        Paint::Image(_) | Paint::Pattern(_) => {}
    }
}

fn bounds(r: RectPx) -> Rect {
    Rect::new(r.x, r.y, r.w, r.h)
}

/// Track the last dark button or textured card so its caption stays legible.
/// A stroke-only shape between a plate and its label doesn't replace the plate.
fn backdrop(last: &mut Option<Rect>, rect: Rect, color: Color) {
    if color[3] < 0.9 {
        return;
    }
    *last = (color[1] < 0.46 && rgb(color) != 0x222422).then_some(rect);
}

fn on_plate(plate: Option<Rect>, x: f32, y: f32) -> bool {
    plate.is_some_and(|r| x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h)
}

pub(crate) fn light(items: &mut [Item]) {
    let mut picture = false;
    let mut plate = None;
    for item in items {
        match item {
            Item::RoundedClip(region) => {
                picture = region.is_some();
                plate = None;
            }
            _ if picture => {}
            Item::Rect(r) => {
                surface(&mut r.color);
                edge(&mut r.border_color);
                backdrop(&mut plate, bounds(r.r), r.color);
            }
            Item::Shape(s) => {
                for fill in &mut s.fills {
                    paint(fill, surface);
                    match fill {
                        Paint::Solid(c) => backdrop(&mut plate, s.rect, *c),
                        Paint::Image(_) if s.rect.w > 100. && s.rect.h > 20. => {
                            plate = Some(s.rect)
                        }
                        _ => {}
                    }
                }
                if let Some(stroke) = &mut s.stroke {
                    edge(&mut stroke.color);
                }
                for p in &mut s.stroke_paints {
                    paint(p, edge);
                }
            }
            Item::Label(t) => {
                if !on_plate(plate, t.rect.x + t.rect.w / 2., t.rect.y + t.rect.h / 2.) {
                    ink(&mut t.color);
                    if let Some(paints) = &mut t.paints {
                        for p in paints {
                            paint(p, ink);
                        }
                    }
                    for run in &mut t.runs {
                        ink(&mut run.color);
                    }
                }
            }
            Item::Text(t) if !t.tooltip => {
                if let Some(bg) = &mut t.bg {
                    surface(&mut bg.color);
                }
                let on_dark =
                    t.bg.as_ref()
                        .map_or_else(|| on_plate(plate, t.x, t.y), |bg| bg.color[1] < 0.46);
                if !on_dark {
                    ink(&mut t.color);
                }
            }
            // Folder, monochrome transport keys, processor glyph and empty star.
            Item::FrameIcon {
                x,
                y,
                index: index @ (6..=8 | 10..=11 | 17 | 26),
            } => {
                *item = Item::PaintedFrameIcon {
                    x: *x,
                    y: *y,
                    index: *index,
                    tint: Some(hex_color(INK)),
                    opacity: 1.,
                };
            }
            Item::PaintedFrameIcon {
                index: 7..=8 | 10..=11,
                tint,
                ..
            } => *tint = Some(hex_color(INK)),
            Item::Triangle { color, .. } | Item::TriangleDown { color, .. } => ink(color),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::RectItem;

    #[test]
    fn theme_stops_at_picture_bounds_and_preserves_the_favorite_star() {
        let bounds = RectPx {
            x: 0.,
            y: 0.,
            w: 64.,
            h: 64.,
        };
        let white = hex_color(0xffffff);
        let rect = RectItem::new(bounds, white);
        let mut items = [
            Item::RoundedClip(Some((bounds, [4.; 4]))),
            Item::Rect(rect),
            Item::RoundedClip(None),
            Item::Rect(rect),
            Item::FrameIcon {
                x: 0.,
                y: 0.,
                index: 26,
            },
            Item::FrameIcon {
                x: 0.,
                y: 0.,
                index: 29,
            },
        ];
        light(&mut items);
        assert!(matches!(&items[1], Item::Rect(r) if r.color == white));
        assert!(matches!(&items[3], Item::Rect(r) if r.color == hex_color(INK)));
        assert!(matches!(
            &items[4],
            Item::PaintedFrameIcon { tint: Some(_), .. }
        ));
        assert!(matches!(&items[5], Item::FrameIcon { index: 29, .. }));
    }
}
