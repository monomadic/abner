//! Styled popup lists for workspace selectors.
use crate::app::{WORKSPACE_TEXT, contains as hit, hex_color, ui_label};
use crate::render::{Align, Item, RectPx};
use figleaf::StrokeAlign;

fn shape(r: RectPx, fill: [f32; 4]) -> figleaf::Shape {
    figleaf::Shape::rect(figleaf::Rect::new(r.x, r.y, r.w, r.h)).fill(fill)
}

const ROW: f32 = 26.0;
const PAD: f32 = 4.0;
const MAX_ROWS: usize = 6;

pub(crate) struct Dropdown<T> {
    pub(crate) target: T,
    labels: Vec<String>,
    selected: Option<usize>,
    pub(crate) focus: usize,
    offset: f32,
}

impl<T> Dropdown<T> {
    pub(crate) fn new(target: T, labels: Vec<String>, selected: Option<usize>) -> Self {
        let mut menu = Self {
            target,
            labels,
            selected,
            focus: selected.unwrap_or(0),
            offset: 0.0,
        };
        menu.reveal_focus();
        menu
    }

    fn max_offset(&self) -> f32 {
        self.labels.len().saturating_sub(MAX_ROWS) as f32 * ROW
    }

    fn reveal_focus(&mut self) {
        let top = self.focus as f32 * ROW;
        self.offset = self
            .offset
            .clamp((top - (MAX_ROWS - 1) as f32 * ROW).max(0.0), top);
    }

    pub(crate) fn step(&mut self, down: bool) {
        self.focus = if down {
            (self.focus + 1).min(self.labels.len() - 1)
        } else {
            self.focus.saturating_sub(1)
        };
        self.reveal_focus();
    }

    pub(crate) fn bounds(&self, field: RectPx, vp: (f32, f32)) -> RectPx {
        let h = self.labels.len().min(MAX_ROWS) as f32 * ROW + 2.0 * PAD;
        let w = field.w.max(180.0).min(vp.0);
        let below = field.y + field.h + 3.0;
        RectPx {
            x: field.x.min(vp.0 - w).max(0.0),
            y: if below + h <= vp.1 {
                below
            } else {
                (field.y - h - 3.0).max(0.0)
            },
            w,
            h,
        }
    }

    pub(crate) fn row_at(&self, bounds: RectPx, x: f32, y: f32) -> Option<usize> {
        if x < bounds.x + PAD
            || x >= bounds.x + bounds.w - PAD
            || y < bounds.y + PAD
            || y >= bounds.y + bounds.h - PAD
        {
            return None;
        }
        Some(((y - bounds.y - PAD + self.offset) / ROW) as usize)
    }

    pub(crate) fn scroll(&mut self, bounds: RectPx, dy: f32, cursor: (f32, f32)) {
        if hit(bounds, cursor.0, cursor.1) {
            self.offset = (self.offset - dy).clamp(0.0, self.max_offset());
            if let Some(row) = self.row_at(bounds, cursor.0, cursor.1) {
                self.focus = row;
            }
        }
    }
}

pub(crate) fn trigger(items: &mut Vec<Item>, field: RectPx, active: bool) -> RectPx {
    items.push(Item::TriangleDown {
        r: RectPx {
            x: field.x + field.w - 12.0,
            y: field.y + field.h / 2.0 - 2.0,
            w: 7.0,
            h: 4.0,
        },
        color: hex_color(if active { 0xff8d28 } else { 0xc8c8c8 }),
        radius: 0.5,
    });
    RectPx {
        w: field.w - 14.0,
        ..field
    }
}

impl<T> Dropdown<T> {
    pub(crate) fn draw(
        &self,
        items: &mut Vec<Item>,
        bounds: RectPx,
        enabled: impl Fn(usize) -> bool,
    ) {
        items.push(Item::Clip(None));
        items.push(Item::Shadow {
            r: bounds,
            inner: false,
            blur: 8.0,
            alpha: 0.4,
        });
        items.push(Item::Shape(
            shape(bounds, hex_color(0x191a1c)).radius(5.0).stroke(
                1.0,
                hex_color(0x43464a),
                StrokeAlign::Inside,
            ),
        ));
        let list = RectPx {
            x: bounds.x + PAD,
            y: bounds.y + PAD,
            w: bounds.w - 2.0 * PAD,
            h: bounds.h - 2.0 * PAD,
        };
        items.push(Item::Clip(Some(list)));
        let first = (self.offset / ROW) as usize;
        for index in first..(first + MAX_ROWS + 1).min(self.labels.len()) {
            let row = RectPx {
                y: list.y + index as f32 * ROW - self.offset,
                h: ROW,
                ..list
            };
            if index == self.focus {
                items.push(Item::Shape(shape(row, hex_color(0x36383b)).radius(3.0)));
            }
            let selected = self.selected == Some(index);
            if selected {
                let marker = RectPx {
                    x: row.x + 6.0,
                    y: row.y + 9.0,
                    w: 3.0,
                    h: 8.0,
                };
                items.push(Item::Shape(shape(marker, hex_color(0xff8d28)).radius(1.5)));
            }
            ui_label(
                items,
                row.x + 16.0,
                row.y + ROW / 2.0,
                11.0,
                if enabled(index) {
                    WORKSPACE_TEXT
                } else {
                    hex_color(0x777777)
                },
                &self.labels[index],
                Align::Left,
                row.w - 24.0,
            );
        }
        if self.max_offset() > 0.0 {
            let h = list.h * MAX_ROWS as f32 / self.labels.len() as f32;
            let thumb = RectPx {
                x: list.x + list.w - 3.0,
                y: list.y + (list.h - h) * self.offset / self.max_offset(),
                w: 2.0,
                h,
            };
            items.push(Item::Shape(shape(thumb, hex_color(0x686b70)).radius(1.0)));
        }
        items.push(Item::Clip(None));
    }
}
