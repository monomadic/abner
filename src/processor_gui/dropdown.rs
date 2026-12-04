use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DropdownTarget {
    Preset,
    Setting(usize),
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
        crate::dropdown::trigger(items, field, active)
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
        menu.draw(items, bounds, |_| true);
    }
}
