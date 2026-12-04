//! Preset list shared by the Process inspector and catalog dialog.
use super::*;
use figleaf::StrokeAlign;

const ROW: f32 = 26.0;
const PAD: f32 = 4.0;
const MAX_ROWS: usize = 6;

pub(super) struct PresetMenu {
    count: usize,
    pub(super) focus: usize,
    offset: f32,
}

impl PresetMenu {
    pub(super) fn new(count: usize, selected: usize) -> Self {
        let mut menu = Self {
            count,
            focus: selected,
            offset: 0.0,
        };
        menu.reveal_focus();
        menu
    }

    fn max_offset(&self) -> f32 {
        self.count.saturating_sub(MAX_ROWS) as f32 * ROW
    }

    fn reveal_focus(&mut self) {
        let top = self.focus as f32 * ROW;
        self.offset = self
            .offset
            .clamp((top - (MAX_ROWS - 1) as f32 * ROW).max(0.0), top);
    }

    pub(super) fn step(&mut self, down: bool) {
        self.focus = if down {
            (self.focus + 1).min(self.count - 1)
        } else {
            self.focus.saturating_sub(1)
        };
        self.reveal_focus();
    }

    fn bounds(&self, field: RectPx, vp: (f32, f32)) -> RectPx {
        let h = self.count.min(MAX_ROWS) as f32 * ROW + 2.0 * PAD;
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

    pub(super) fn row_at(&self, bounds: RectPx, x: f32, y: f32) -> Option<usize> {
        if x < bounds.x + PAD
            || x >= bounds.x + bounds.w - PAD
            || y < bounds.y + PAD
            || y >= bounds.y + bounds.h - PAD
        {
            return None;
        }
        Some(((y - bounds.y - PAD + self.offset) / ROW) as usize)
    }

    pub(super) fn scroll(&mut self, bounds: RectPx, dy: f32, cursor: (f32, f32)) {
        if hit(bounds, cursor.0, cursor.1) {
            self.offset = (self.offset - dy).clamp(0.0, self.max_offset());
            if let Some(row) = self.row_at(bounds, cursor.0, cursor.1) {
                self.focus = row;
            }
        }
    }
}

impl Panel {
    pub(super) fn preset_menu_bounds(&self, vp: (f32, f32)) -> Option<RectPx> {
        self.preset_menu
            .as_ref()
            .map(|menu| menu.bounds(self.preset_buttons(vp)[0], vp))
    }

    pub(super) fn choose_preset_row(&mut self, row: usize) {
        self.preset_menu = None;
        self.preset = row.checked_sub(1).unwrap_or(usize::MAX);
        self.apply_preset();
    }

    pub(super) fn draw_preset_menu(&self, items: &mut Vec<Item>, vp: (f32, f32)) {
        let Some(menu) = &self.preset_menu else {
            return;
        };
        let bounds = menu.bounds(self.preset_buttons(vp)[0], vp);
        items.push(Item::Clip(None));
        items.push(Item::Shadow {
            r: bounds,
            inner: false,
            blur: 8.0,
            alpha: 0.4,
        });
        items.push(Item::Shape(
            picker::ui_shape(bounds, hex_color(0x191a1c))
                .radius(5.0)
                .stroke(1.0, hex_color(0x43464a), StrokeAlign::Inside),
        ));
        let list = RectPx {
            x: bounds.x + PAD,
            y: bounds.y + PAD,
            w: bounds.w - 2.0 * PAD,
            h: bounds.h - 2.0 * PAD,
        };
        items.push(Item::Clip(Some(list)));
        let first = (menu.offset / ROW) as usize;
        let presets = &self.descriptors[self.selected].presets;
        for index in first..(first + MAX_ROWS + 1).min(menu.count) {
            let row = RectPx {
                y: list.y + index as f32 * ROW - menu.offset,
                h: ROW,
                ..list
            };
            if index == menu.focus {
                items.push(Item::Shape(
                    picker::ui_shape(row, hex_color(0x36383b)).radius(3.0),
                ));
            }
            let selected = self.preset.checked_add(1).unwrap_or(0) == index;
            if selected {
                let marker = RectPx {
                    x: row.x + 6.0,
                    y: row.y + 9.0,
                    w: 3.0,
                    h: 8.0,
                };
                items.push(Item::Shape(
                    picker::ui_shape(marker, hex_color(0xff8d28)).radius(1.5),
                ));
            }
            let name = index
                .checked_sub(1)
                .map_or("Default", |i| presets[i].name.as_str());
            ui_label(
                items,
                row.x + 16.0,
                row.y + ROW / 2.0,
                11.0,
                WORKSPACE_TEXT,
                name,
                Align::Left,
                row.w - 24.0,
            );
        }
        if menu.max_offset() > 0.0 {
            let h = list.h * MAX_ROWS as f32 / menu.count as f32;
            let thumb = RectPx {
                x: list.x + list.w - 3.0,
                y: list.y + (list.h - h) * menu.offset / menu.max_offset(),
                w: 2.0,
                h,
            };
            items.push(Item::Shape(
                picker::ui_shape(thumb, hex_color(0x686b70)).radius(1.0),
            ));
        }
        items.push(Item::Clip(None));
    }
}
