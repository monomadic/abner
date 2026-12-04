//! Choice list shared by the Process inspector and catalog dialog.
use super::*;
use figleaf::StrokeAlign;

const ROW: f32 = 26.0;
const PAD: f32 = 4.0;
const MAX_ROWS: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DropdownTarget {
    Preset,
    Setting(usize),
}

pub(super) struct Dropdown {
    target: DropdownTarget,
    labels: Vec<String>,
    selected: Option<usize>,
    pub(super) focus: usize,
    offset: f32,
}

impl Dropdown {
    pub(super) fn new(
        target: DropdownTarget,
        labels: Vec<String>,
        selected: Option<usize>,
    ) -> Self {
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

    pub(super) fn step(&mut self, down: bool) {
        self.focus = if down {
            (self.focus + 1).min(self.labels.len() - 1)
        } else {
            self.focus.saturating_sub(1)
        };
        self.reveal_focus();
    }

    fn bounds(&self, field: RectPx, vp: (f32, f32)) -> RectPx {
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
    pub(super) fn dropdown_trigger(
        &self,
        items: &mut Vec<Item>,
        field: RectPx,
        target: DropdownTarget,
    ) -> RectPx {
        let active = self
            .dropdown
            .as_ref()
            .is_some_and(|menu| menu.target == target);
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

    pub(super) fn dropdown_bounds(&self, vp: (f32, f32)) -> Option<RectPx> {
        self.dropdown.as_ref().map(|menu| {
            let field = match menu.target {
                DropdownTarget::Preset => self.preset_buttons(vp)[0],
                DropdownTarget::Setting(i) => self.choice_box(self.row(i, vp)),
            };
            menu.bounds(field, vp)
        })
    }

    pub(super) fn choose_dropdown_row(&mut self, row: usize) {
        let Some(menu) = self.dropdown.take() else {
            return;
        };
        match menu.target {
            DropdownTarget::Preset => {
                self.preset = row.checked_sub(1).unwrap_or(usize::MAX);
                self.apply_preset();
            }
            DropdownTarget::Setting(i) => {
                let field = &self.fields[i];
                if let Kind::Enum(choices) = &field.kind {
                    let value = &choices[row].value;
                    if self.settings.get(&field.key) != Some(value) {
                        self.settings[&field.key] = value.clone();
                        self.changed();
                    }
                }
            }
        }
    }

    pub(super) fn draw_dropdown(&self, items: &mut Vec<Item>, vp: (f32, f32)) {
        let Some(menu) = &self.dropdown else {
            return;
        };
        let bounds = self.dropdown_bounds(vp).unwrap();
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
        for index in first..(first + MAX_ROWS + 1).min(menu.labels.len()) {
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
            let selected = menu.selected == Some(index);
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
            ui_label(
                items,
                row.x + 16.0,
                row.y + ROW / 2.0,
                11.0,
                WORKSPACE_TEXT,
                &menu.labels[index],
                Align::Left,
                row.w - 24.0,
            );
        }
        if menu.max_offset() > 0.0 {
            let h = list.h * MAX_ROWS as f32 / menu.labels.len() as f32;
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
