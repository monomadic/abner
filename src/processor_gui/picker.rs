//! The catalog is a draft editor, not the processing chain. Browsing never
//! changes enabled stages, preview cache keys, exports, or a running job.
use super::*;
use figleaf::{Shadow, StrokeAlign, Text, paint::Align as Place, text::TextTruncation};

const CATALOG_PITCH: f32 = 30.0;
const SECTION_HEADER: f32 = 23.;
const SECTION_PAD: f32 = 5.;
const MONO_BOLD_FONT: usize = 7;

struct CatalogRows {
    visible: Vec<usize>,
    favorites: usize,
}

impl CatalogRows {
    fn sections(&self) -> impl Iterator<Item = (&'static str, usize, f32)> {
        let remaining = self.visible.len() - self.favorites;
        let second_top = if self.favorites == 0 { 0. } else {
            SECTION_HEADER + 2. * SECTION_PAD + self.favorites as f32 * CATALOG_PITCH
        };
        [("Favorites", self.favorites, 0.), ("All", remaining, second_top)]
            .into_iter().filter(|&(_, count, _)| count > 0)
    }

    fn row_top(&self, n: usize) -> f32 {
        let second = self.favorites > 0 && n >= self.favorites;
        SECTION_HEADER + SECTION_PAD + n as f32 * CATALOG_PITCH
            + if second { SECTION_HEADER + 2. * SECTION_PAD } else { 0. }
    }

    fn height(&self) -> f32 {
        self.sections().map(|(_, count, _)| SECTION_HEADER + 2. * SECTION_PAD
            + count as f32 * CATALOG_PITCH).sum()
    }

    fn row(&self, n: usize, area: RectPx) -> RectPx {
        RectPx { y: area.y + self.row_top(n), h: CATALOG_PITCH, ..area }
    }
}

const SEARCH_ICON: usize = 13;
const ROW_SELECTED: usize = 23;
const ROW_IDLE: usize = 24;
const CHECKED: usize = 25;
const CHECKED_IDLE: usize = 28;
const STAR: usize = 26;
const FAVORITE_STAR: usize = 29;
const STAR_FILL: usize = 27;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CatalogFilter {
    All,
    Starred,
    Category(Category),
}
use crate::render::PROCESSOR_GLYPH;
const PRESET_ICONS: [usize; 4] = [18, 19, 20, 21];
const HEADER_HEIGHT: f32 = 98.0;

pub(super) struct Picker {
    members: Vec<String>,
    pub(super) focus: usize,
    pub(super) presets: BTreeMap<String, String>,
    pub(super) scroll: f32,
    pub(super) drafts: BTreeMap<String, Value>,
    pub(super) search: String,
    pub(super) search_focus: bool,
    pub(super) list_scroll: f32,
    pub(super) message: String,
    /// The selected processor's description as the renderer wrapped it:
    /// (processor, width, height). Layout cannot measure text itself.
    pub(super) description: Option<(usize, f32, f32)>,
}

#[derive(Clone, Copy)]
pub(super) struct PickerLayout {
    pub(super) panel: RectPx,
    pub(super) body: RectPx,
    pub(super) browser: RectPx,
    pub(super) search: RectPx,
    pub(super) list: RectPx,
    detail: RectPx,
    pub(super) heading: RectPx,
    /// The description's box inside the heading, whole lines tall.
    description: RectPx,
    pub(super) settings: RectPx,
    pub(super) about: RectPx,
    pub(super) fields: RectPx,
    pub(super) add: RectPx,
    pub(super) cancel: RectPx,
    pub(super) close: RectPx,
}
impl PickerLayout {
    /// `description` is the wrapped description's measured height; the
    /// heading grows by what that needs past its one built-in line.
    pub(super) fn new(vp: (f32, f32), chip_bottom: f32, description: f32) -> Self {
        let w = (vp.0 - 32.0).clamp(320.0, 880.0);
        let h = (vp.1 - 32.0).clamp(300.0, 688.0);
        let panel = RectPx {
            x: (vp.0 - w) / 2.0,
            y: (vp.1 - h) / 2.0,
            w,
            h,
        };
        let body = RectPx {
            x: panel.x + 1.0,
            y: chip_bottom,
            w: w - 2.0,
            h: (panel.y + h - 70.0 - chip_bottom).max(1.0),
        };
        let bw = if w >= 820.0 { 308.0 } else { 220.0 };
        let browser = RectPx { w: bw, ..body };
        let search = RectPx {
            x: browser.x + 20.0,
            y: body.y + 20.0,
            w: bw - 40.0,
            h: 34.0,
        };
        let list = RectPx {
            x: browser.x + 20.0,
            y: search.y + 42.0,
            w: bw - 40.0,
            h: (body.h - 82.0).max(1.0),
        };
        let short = h < 500.0;
        let detail = RectPx {
            x: browser.x + bw,
            y: search.y,
            w: w - bw - 22.0,
            h: (body.h - 40.0).max(1.0),
        };
        let heading = RectPx {
            x: detail.x + 20.0,
            y: detail.y + if short { 8.0 } else { 20.0 },
            w: detail.w - 40.0,
            h: if short { 60.0 } else { 93.0 },
        };
        // Whole extra lines only, and never so many that the settings under
        // the heading lose their room; the label ends in an ellipsis then.
        let room = (detail.y + detail.h - heading.y - heading.h - SETTINGS_MIN_H).max(0.0);
        let extra = (description - DESCRIPTION_LINE).max(0.0).min(room);
        let extra = (extra / DESCRIPTION_LINE).floor() * DESCRIPTION_LINE;
        let description = RectPx {
            x: heading.x,
            y: heading.y + if short { 43.0 } else { 58.0 },
            w: heading.w,
            h: DESCRIPTION_LINE + extra,
        };
        let heading = RectPx { h: heading.h + extra, ..heading };
        let sw = if w >= 820.0 {
            258.0
        } else {
            (heading.w * 0.53).max(160.0)
        };
        let settings_y = heading.y + heading.h + if short { 6.0 } else { 10.0 };
        let settings = RectPx {
            x: heading.x,
            y: settings_y,
            w: sw,
            h: (detail.y + detail.h - settings_y - if short { 4.0 } else { 10.0 }).max(1.0),
        };
        let about = RectPx {
            x: settings.x + sw + 28.0,
            y: settings.y,
            w: (heading.w - sw - 28.0).max(1.0),
            h: settings.h,
        };
        let fields_top = if short { 50.0 } else { 71.0 };
        let fields = RectPx {
            x: settings.x,
            y: settings.y + fields_top,
            w: sw,
            h: (settings.h - fields_top).max(1.0),
        };
        let add = RectPx {
            x: panel.x + w - 109.0,
            y: panel.y + h - 61.0,
            w: 88.0,
            h: 40.0,
        };
        Self {
            panel,
            body,
            browser,
            search,
            list,
            detail,
            heading,
            description,
            settings,
            about,
            fields,
            add,
            cancel: RectPx {
                x: add.x - 86.0,
                w: 74.0,
                ..add
            },
            close: RectPx {
                x: panel.x + w - 55.0,
                y: panel.y + 39.0,
                w: 30.0,
                h: 30.0,
            },
        }
    }
    fn checkbox(row: RectPx) -> RectPx {
        RectPx { x: row.x + row.w - 21.0, y: row.y + 7.0, w: 16.0, h: 16.0 }
    }
    fn star(self) -> RectPx {
        RectPx { x: self.heading.x + self.heading.w - 24.0, y: self.heading.y, w: 24.0, h: 24.0 }
    }
    fn list_content(self) -> RectPx {
        RectPx {
            x: self.list.x + 2.0,
            y: self.list.y + 12.0,
            w: self.list.w - 4.0,
            h: (self.list.h - 24.0).max(1.0),
        }
    }
}

pub(super) fn preset_rects(x: f32, y: f32, w: f32) -> [RectPx; 5] {
    [
        RectPx { x: x + 25.0, y, w: w - 108.0, h: 23.0 },
        RectPx { x, y, w: 25.0, h: 23.0 },
        RectPx { x: x + w - 83.0, y, w: 25.0, h: 23.0 },
        RectPx { x: x + w - 54.0, y, w: 25.0, h: 23.0 },
        RectPx { x: x + w - 25.0, y, w: 25.0, h: 23.0 },
    ]
}

impl Panel {
    pub(super) fn draw_preset_controls(&self, items: &mut Vec<Item>, rects: [RectPx; 5]) {
        let preset = self.descriptors[self.selected].presets.get(self.preset);
        let name = self.preset_name.as_deref().unwrap_or_else(|| {
            preset.map_or("Default", |p| p.name.as_str())
        });
        let custom = preset.is_some_and(|p| self.user_presets.contains_key(&p.id));
        let [field, buttons @ ..] = rects;
        let inspector = self.picker.is_none();
        if inspector {
            items.push(Item::Shape(ui_shape(field, hex_color(0x0a0a0a)).radius(5.)
                .stroke(1., hex_color(0xffffff), figleaf::StrokeAlign::Inside)));
        } else {
            items.push(Item::Shape(ui_shape(field, hex_color(0x0a0a0a))));
            for y in [field.y, field.y + field.h - 1.] {
                items.push(Item::Shape(ui_shape(RectPx { y, h: 1., ..field }, hex_color(0x303234))));
            }
        }
        if self.preset_name.is_some() {
            items.push(Item::Text(TextItem {
                regular: true,
                align: Align::Center,
                valign: VAlign::Middle,
                max_width: Some(field.w - 8.0),
                ..TextItem::new(
                    field.x + field.w / 2.0,
                    field.y + field.h / 2.0,
                    10.0,
                    hex_color(0xc8c8c8),
                    name,
                )
            }));
            set_caret(items, &self.text_cursor);
        } else {
            let label = if inspector {
                items.push(Item::FrameIcon { x: field.x + field.w - 14., y: field.y + 9.5, index: 32 });
                RectPx { w: field.w - 14., ..field }
            } else { self.dropdown_trigger(items, field, DropdownTarget::Preset) };
            interface_center(items, label, name, if inspector { 11. } else { 10. }, if inspector { 0xffffff } else { 0xc8c8c8 });
        }
        let icons = if inspector { [0, 0, 30, 31] } else { PRESET_ICONS };
        for (button, index) in buttons.into_iter().zip(icons) {
            if button.w == 0. { continue; }
            items.push(Item::FrameIcon { x: button.x, y: button.y, index });
        }
        if !custom {
            items.push(Item::Shape(ui_shape(buttons[3], [0.0, 0.0, 0.0, 0.42]).radius(4.0)));
        }
    }

    pub(crate) fn modal_open(&self) -> bool {
        self.open && (self.picker.is_some() || self.dropdown.is_some())
    }
    pub(super) fn chain_focus(&self) -> usize {
        self.picker.as_ref().map_or(self.selected, |p| p.focus)
    }
    pub(super) fn search_focused(&self) -> bool {
        self.picker.as_ref().is_some_and(|p| p.search_focus)
    }
    pub(crate) fn open_picker(&mut self) {
        if self.picker.is_some() {
            return;
        }
        if let Some(root) = &self.preset_dir {
            self.starred = self.descriptors.iter()
                .filter(|d| crate::processor_presets::is_starred(root, &d.id))
                .map(|d| d.id.clone())
                .collect();
        }
        self.dropdown = None;
        self.picker_applied = false;
        self.card_drag = None;
        self.dragging = None;
        self.scrubbing = false;
        self.editing = None;
        self.preset_name = None;
        self.filter = CatalogFilter::All;
        self.picker = Some(Picker {
            members: self.visible().iter().map(|&i| self.descriptors[i].id.clone()).collect(),
            focus: self.selected,
            presets: self.selected_presets.clone(),
            scroll: self.scroll,
            drafts: BTreeMap::new(),
            search: String::new(),
            search_focus: false,
            list_scroll: 0.0,
            message: String::new(),
            description: None,
        });
        self.text_cursor = Default::default();
        self.open = true;
        let catalog = self.catalog_visible();
        if let Some(i) = catalog.iter().copied()
            .find(|i| !self.added[*i])
            .or_else(|| catalog.first().copied())
        {
            self.pick_candidate(i);
        }
    }
    pub(super) fn pick_candidate(&mut self, i: usize) {
        if self.picker.is_none() {
            return;
        }
        if let Some(d) = self.descriptors.get(self.selected) {
            self.picker
                .as_mut()
                .unwrap()
                .drafts
                .insert(d.id.clone(), self.settings.clone());
        }
        self.select(i);
        if let Some(draft) = self
            .picker
            .as_ref()
            .unwrap()
            .drafts
            .get(&self.descriptors[i].id)
        {
            self.settings = draft.clone();
        }
    }
    pub(super) fn cancel_picker(&mut self) {
        let Some(p) = self.picker.take() else {
            return;
        };
        self.filter = CatalogFilter::All;
        self.select(p.focus);
        self.scroll = p.scroll;
        self.editing = None;
        self.preset_name = None;
        self.dragging = None;
    }
    fn toggle_candidate(&mut self) {
        let id = &self.descriptors[self.selected].id;
        let members = &mut self.picker.as_mut().unwrap().members;
        if let Some(i) = members.iter().position(|member| member == id) {
            members.remove(i);
        } else {
            members.push(id.clone());
        }
    }

    fn keep_picker(&mut self, include_focus: bool) {
        if self.descriptors.is_empty() || !self.finish_field_edit() {
            return;
        }
        self.picker_applied = true;
        let mut draft = self.picker.take().unwrap();
        let focus = self.descriptors[self.selected].id.clone();
        if include_focus && !draft.members.contains(&focus) {
            draft.members.push(focus.clone());
        }
        draft.drafts.insert(focus.clone(), self.settings.clone());
        for (i, d) in self.descriptors.iter().enumerate() {
            let member = draft.members.contains(&d.id);
            self.enabled[i] = member && (!self.added[i] || self.enabled[i] || (include_focus && d.id == focus));
            self.added[i] = member;
            if member && let Some(settings) = draft.drafts.remove(&d.id) {
                self.saved[i] = settings;
                if let Some(preset) = draft.presets.remove(&d.id) {
                    self.selected_presets.insert(d.id.clone(), preset);
                } else {
                    self.selected_presets.remove(&d.id);
                }
            }
        }
        // Keep existing stages in order and append new ones in checkbox order.
        for (to, id) in draft.members.iter().enumerate() {
            let from = self.descriptors.iter().position(|d| &d.id == id).unwrap();
            if from != to {
                self.shift_processor(from, to);
            }
        }
        self.filter = CatalogFilter::All;
        let selected = draft.members.iter().position(|id| id == &focus)
            .unwrap_or(draft.members.len().saturating_sub(1));
        self.select(selected);
        self.list_scroll = 0.0;
    }
    pub(super) fn remove_selected(&mut self) {
        if !self.added.get(self.selected).copied().unwrap_or(false) {
            return;
        }
        self.added[self.selected] = false;
        self.enabled[self.selected] = false;
        if let Some(i) = self.visible().last().copied() {
            self.select(i);
        } else {
            self.changed();
        }
    }
    fn catalog_search_results(&self) -> impl Iterator<Item = usize> + '_ {
        let query = self
            .picker
            .as_ref()
            .map_or("", |p| p.search.as_str())
            .trim()
            .to_lowercase();
        (0..self.descriptors.len())
            .filter(move |&i| query.is_empty()
                || self.descriptors[i].name.to_lowercase().contains(&query)
                || self.descriptors[i].id.to_lowercase().contains(&query)
                || category_label(&self.categories[i]).to_lowercase().contains(&query))
    }
    fn matches_filter(&self, i: usize, filter: &CatalogFilter) -> bool {
        match filter {
            CatalogFilter::All => true,
            CatalogFilter::Starred => self.starred.contains(&self.descriptors[i].id),
            CatalogFilter::Category(c) => self.categories[i].contains(c),
        }
    }
    pub(super) fn catalog_visible(&self) -> Vec<usize> {
        let mut rows: Vec<_> = self.catalog_search_results()
            .filter(|&i| self.matches_filter(i, &self.filter))
            .collect();
        rows.sort_by_key(|&i| !self.starred.contains(&self.descriptors[i].id));
        rows
    }
    fn catalog_rows(&self) -> CatalogRows {
        let visible = self.catalog_visible();
        let favorites = visible.partition_point(|&i| self.starred.contains(&self.descriptors[i].id));
        CatalogRows { visible, favorites }
    }

    pub(super) fn search_changed(&mut self) {
        if let Some(p) = &mut self.picker {
            p.list_scroll = 0.0;
        }
        let results = self.catalog_visible();
        if let Some(&i) = results.first()
            && !results.contains(&self.selected)
        {
            self.pick_candidate(i);
        }
    }
    pub(super) fn picker_chips(&self, vp: (f32, f32)) -> Vec<(RectPx, CatalogFilter, String, String)> {
        if self.picker.is_none() {
            return vec![];
        }
        let panel = PickerLayout::new(vp, 0.0, 0.0).panel;
        use figleaf::layout::{Node, Tree};

        let width = panel.w - 39.0;
        let mut tree = Tree::new(Node::row().gap(2.0).wrap(6.0));
        let root = tree.root();
        let results: Vec<_> = self.catalog_search_results().collect();
        let chips: Vec<_> = [CatalogFilter::All, CatalogFilter::Starred].into_iter()
            .chain(self.chip_categories().into_iter().map(CatalogFilter::Category))
            .map(|category| {
                let label = match &category {
                    CatalogFilter::All => "ALL".into(),
                    CatalogFilter::Starred => "STARRED".into(),
                    CatalogFilter::Category(c) => c.label().to_uppercase(),
                };
                let padding = if category == CatalogFilter::Starred { 33.0 } else { 20.0 };
                let count = results.iter().filter(|&&i| self.matches_filter(i, &category)).count().to_string();
                let w = (label.chars().count() as f32 * 6.7 + padding + 6. + badge_width(&count)).clamp(53.0, width);
                (tree.add(root, Node::fixed([w, 18.0])), category, label, count)
            })
            .collect();
        let solved = tree
            .solve([width, 0.0])
            .expect("valid category chip layout");
        chips
            .into_iter()
            .map(|(id, category, label, count)| {
                let r = solved[id];
                (
                    RectPx {
                        x: panel.x + 23.0 + r.x,
                        y: panel.y + HEADER_HEIGHT + 5.0 + r.y,
                        w: r.w,
                        h: r.h,
                    },
                    category,
                    label,
                    count,
                )
            })
            .collect()
    }
    pub(super) fn picker_layout(&self, vp: (f32, f32)) -> PickerLayout {
        let bottom = self.picker_chips(vp).last().map_or(
            PickerLayout::new(vp, 0.0, 0.0).panel.y + HEADER_HEIGHT + 28.0,
            |(r, ..)| r.y + r.h + 5.0,
        );
        let description = self.picker.as_ref().and_then(|p| p.description)
            .filter(|(i, ..)| *i == self.selected && self.catalog_visible().contains(i))
            .map_or(0.0, |(.., h)| h);
        PickerLayout::new(vp, bottom, description)
    }
    /// The text and width the renderer should wrap for the layout, when the
    /// shown description has not been measured at this width yet.
    pub(crate) fn description_query(&self, vp: (f32, f32)) -> Option<(String, f32)> {
        let p = self.picker.as_ref().filter(|_| self.open)?;
        let text = self.picker_description()?;
        let width = self.picker_layout(vp).description.w;
        (!p.description.is_some_and(|(i, w, _)| i == self.selected && w == width))
            .then(|| (text.to_owned(), width))
    }
    pub(crate) fn set_description_height(&mut self, width: f32, height: f32) {
        let selected = self.selected;
        if let Some(p) = &mut self.picker { p.description = Some((selected, width, height)); }
    }
    pub(super) fn picker_description(&self) -> Option<&str> {
        let d = self.descriptors.get(self.selected)?;
        match d.id.as_str() {
            "bytedance.seedvr2-research" => Some(
                "ByteDance’s diffusion model for restoration and upscaling. Generally for a compressed source that lost texture like hair, fabric, foliage. Invents detail. Uses neighboring frames with adaptive attention windows to reconstruct fine texture in compressed footage. This is the public 3B model, distilled from the 7B version."
            ),
            "inpaint.static-overlay" => Some(
                "For fixed logos, timestamps, or overlays on a moving background. Uses nearby frames to find the actual picture that passed behind the mark. Works best with a small mask and modest motion. Optional inpainting fills areas that stay hidden throughout the shot."
            ),
            "resolve.standard-faster" => Some(
                "Resolve’s Standard Faster interpolation using classical TV-L1 optical flow. Tracks motion in both directions and warps source pixels to build each intermediate frame. Useful for comparing Resolve-style optical flow with neural interpolation such as RIFE. Watch for warped edges where objects cross or reveal the background."
            ),
            "rife.metal" => Some(
                "A Metal implementation of the RIFE 4.26 neural frame interpolation model. Generates intermediate frames from adjacent source frames for slow motion or frame-rate conversion. Choose it when you want control over motion-estimation resolution, or use its comparison mode to test a reconstruction against a real source frame."
            ),
            "topaz.adjust-lighting" => Some(
                "Topaz’s exposure correction for underexposed SDR footage. Use v3 for a strong shadow lift or v2 for a gentler correction on shots with mixed exposure. Each frame gets its own correction, so brightness can drift during a shot."
            ),
            "topaz.apollo" => Some(
                "Topaz’s frame interpolation model for an exact 2× conversion, such as 24 to 48 fps. Apollo v8 uses surrounding frames for motion context and generates one midpoint between each pair of originals. For a fixed target such as 24 to 60 fps, RIFE and VT offer that directly."
            ),
            "topaz.astra" => Some(
                "Topaz’s generative video restoration and upscaling model. For low-resolution footage where reconstructed detail needs to hold together in motion. Astra processes 8–16 frames together. Larger groups give it more context and use more memory. Color matching brings the result back toward the source."
            ),
            "topaz.astra-hq" => Some(
                "A separate Astra restoration model with overlapping six-frame windows. Each window advances three frames and blends into the previous result. Compare it with standard Astra on pans or moving subjects where changes in generated texture are easy to see."
            ),
            "topaz.nyx" => Some(
                "Topaz’s video denoising model. For shots where sensor noise is the main problem, particularly in low-light footage and shadows. Nyx v3 cleans at the original resolution or denoises and upscales 2×. Stronger noise reduction can also smooth out film grain and fine texture."
            ),
            "topaz.proteus" => Some(
                "Topaz’s general-purpose restoration and upscaling model. For footage with a mix of compression blocks, noise, soft edges, and sharpening halos. Tune each correction separately, let Proteus estimate the settings from the footage, or use its estimate as a starting point. Supports 1×, 2×, and 4×."
            ),
            "topaz.proteus-natural" => Some(
                "A fixed 2× upscaler from the Proteus family. Processes up to eight consecutive frames together and applies its own enhancement settings. Choose Natural for a straight 2× upscale, or standard Proteus when you want to tune noise, sharpening, and compression cleanup separately."
            ),
            "topaz.remove-v2-research" => Some(
                "Topaz’s object-removal model, based on Stable Diffusion 1.x inpainting. Generates replacement content inside each painted area. Each region is processed at 512 × 512, so a tight mask gives the model more resolution for detail than a broad selection. Runs locally."
            ),
            "topaz.spot-healing" => Some(
                "Uses the public Big LaMa inpainting model to fill a painted area from its surroundings in the same frame. Useful for blemishes, small objects, and repeated backgrounds where a neighboring frame has no clean view. Each frame gets a separate fill, so the repair can change in motion."
            ),
            "topaz.superfocus" => Some(
                "Topaz’s generative refocusing model for shots that missed focus. Uses a specialized adapter on the Wonder 3 base to rebuild detail in soft areas at the original resolution. It can invent texture. The strength control blends the reconstruction with the source."
            ),
            "topaz.wonder-precise26-research" => Some(
                "A research variant of Wonder 3 using an adapter recovered from Topaz Precise 2.6. For comparing how closely a generative restoration follows the source. In local tests, the default setting stayed closest to the input. Lowering the mask value gives the model more freedom to invent detail."
            ),
            "topaz.wonder3" => Some(
                "Topaz’s frame-by-frame diffusion model for rebuilding missing texture at the original resolution. Shares its 3B base with ByteDance’s SeedVR2 and adds a Topaz fine-tune. Each frame gets its own reconstruction, so fine detail can flicker. Optional motion-guided blending steadies it at the cost of some sharpness."
            ),
            "topaz.wonder35-research" => Some(
                "An experimental Wonder variant that runs the 3.5 adapter from Topaz’s Wonder All package on the Wonder 3 base. For comparing how the two versions reconstruct texture from the same frame. This implementation has yet to be checked against a reference render."
            ),
            "videotoolbox.interpolate" => Some(
                "Apple’s VideoToolbox frame interpolation, using the same engine as Abner’s companion retiming tool. For converting to a delivery rate such as 59.94 or 60 fps while preserving running time. Choose a target rate or a 2×, 3×, or 4× multiple."
            ),
            _ => self.info_description(),
        }
    }
    pub(super) fn picker_pitch(&self, i: usize) -> f32 {
        match self.fields[i].kind {
            Kind::Spatial { .. } => 104.0,
            Kind::Number { .. } => 38.0,
            _ => 28.0,
        }
    }
    pub(super) fn picker_row(&self, i: usize, vp: (f32, f32)) -> RectPx {
        self.picker_row_in(i, self.picker_layout(vp).fields)
    }
    pub(super) fn picker_row_in(&self, i: usize, r: RectPx) -> RectPx {
        RectPx {
            x: r.x,
            y: r.y + (0..i).map(|j| self.picker_pitch(j)).sum::<f32>() - self.scroll,
            w: r.w,
            h: self.picker_pitch(i) - 8.0,
        }
    }
    pub(super) fn fields_clip(&self, vp: (f32, f32)) -> RectPx {
        if self.picker.is_some() {
            return self.picker_layout(vp).fields;
        }
        let preset = self.preset_panel(vp);
        let y = preset.y + preset.h + 47.;
        RectPx {
            x: self.side_rect(vp).x,
            y,
            w: self.right(vp),
            h: (self.detail(vp).0.y - y - 18.).max(1.),
        }
    }
    pub(super) fn finish_field_edit(&mut self) -> bool {
        let Some((i, value)) = self.editing.clone() else {
            return true;
        };
        match text_value(
            &self.fields[i],
            &self.descriptors[self.selected].settings_schema,
            &value,
        ) {
            Ok(Some(v)) => self.settings[&self.fields[i].key] = v,
            Ok(None) => {
                self.settings
                    .as_object_mut()
                    .unwrap()
                    .remove(&self.fields[i].key);
            }
            Err(e) => {
                self.status = e.clone();
                if let Some(p) = &mut self.picker {
                    p.message = e;
                }
                return false;
            }
        }
        self.editing = None;
        self.changed();
        true
    }
    pub(crate) fn pipeline_space(&mut self, repeat: bool) -> bool {
        if !self.open || self.dropdown.is_some()
            || self.editing.is_some() || self.preset_name.is_some() {
            return false;
        }
        // Outside the Add Processor list Space is play / pause, as on every
        // page: B bypasses the focused stage instead (`bypass_focused`).
        if self.picker.is_none() { return false; }
        if repeat { return true; }
        if self.catalog_visible().contains(&self.selected) { self.toggle_candidate(); }
        true
    }
    /// B: switch the focused stage of the chain on or off.
    pub(crate) fn bypass_focused(&mut self) {
        if self.added.get(self.selected) == Some(&true) {
            self.toggle_enabled(self.selected);
        }
    }
    pub(crate) fn pipeline_list_shortcut(&mut self, letter: &str, viewport: PageViewport) -> bool {
        if !self.open || self.dropdown.is_some() || self.preset_name.is_some() {
            return false;
        }
        let key = match letter {
            "n" | "N" => Key::Down,
            "p" | "P" => Key::Up,
            _ => return false,
        };
        if self.picker.is_some() { return self.picker_key(key); }
        let rows = self.visible();
        if rows.is_empty() || !self.finish_field_edit() { return true; }
        let next = match rows.iter().position(|&i| i == self.selected) {
            None => 0,
            Some(at) if key == Key::Down => (at + 1).min(rows.len() - 1),
            Some(at) => at.saturating_sub(1),
        };
        if rows[next] != self.selected { self.select(rows[next]); }
        let top = next as f32 * CARD_PITCH;
        self.list_scroll = self.list_scroll.clamp((top + ROW_H - self.list(viewport).h).max(0.), top);
        true
    }
    pub(super) fn picker_key(&mut self, key: Key) -> bool {
        match key {
            Key::Escape => self.cancel_picker(),
            Key::Enter => self.keep_picker(self.catalog_visible().contains(&self.selected)),
            Key::Space | Key::Char(' ') => { self.pipeline_space(false); }
            Key::Up | Key::Down => {
                let catalog = self.catalog_rows();
                let rows = &catalog.visible;
                if !rows.is_empty() {
                    if !self.finish_field_edit() {
                        return true;
                    }
                    let at = rows.iter().position(|i| *i == self.selected).unwrap_or(0);
                    let at = if key == Key::Up {
                        at.saturating_sub(1)
                    } else {
                        (at + 1).min(rows.len() - 1)
                    };
                    self.picker.as_mut().unwrap().search_focus = false;
                    self.pick_candidate(rows[at]);
                    // Conservative visible range works at the minimum window height.
                    self.picker.as_mut().unwrap().list_scroll =
                        if at == 0 { 0. } else { catalog.row_top(at - 1) };
                }
            }
            Key::Tab => {
                self.picker.as_mut().unwrap().search_focus = !self.search_focused();
                self.text_cursor = Default::default();
            }
            Key::Char(c) => {
                if !self.search_focused() {
                    self.picker.as_mut().unwrap().search_focus = true;
                    self.text_cursor = Default::default();
                }
                self.text_input(&c.to_string());
            }
            _ => {}
        }
        true
    }
    pub(super) fn picker_scroll(&mut self, dy: f32, cursor: (f32, f32), vp: (f32, f32)) {
        let l = self.picker_layout(vp);
        if hit(l.browser, cursor.0, cursor.1) {
            let max =
                (self.catalog_rows().height() - l.list_content().h).max(0.0);
            let p = self.picker.as_mut().unwrap();
            p.list_scroll = (p.list_scroll - dy).clamp(0.0, max);
        } else if hit(l.fields, cursor.0, cursor.1) {
            let max = ((0..self.fields.len())
                .map(|i| self.picker_pitch(i))
                .sum::<f32>()
                - l.fields.h)
                .max(0.0);
            self.scroll = (self.scroll - dy).clamp(0.0, max);
        }
    }
    pub(super) fn picker_click(&mut self, x: f32, y: f32, vp: (f32, f32)) -> bool {
        let l = self.picker_layout(vp);
        if hit(l.cancel, x, y) || hit(l.close, x, y) {
            self.cancel_picker();
            return true;
        }
        if !hit(l.panel, x, y) {
            return true;
        }
        if hit(l.add, x, y) {
            self.keep_picker(false);
            return true;
        }
        if let Some((i, _)) = self.editing.as_ref()
            && hit(self.row(*i, vp), x, y)
        {
            return self.settings_click(x, y, vp);
        }
        if !self.finish_field_edit() {
            return true;
        }
        if hit(l.search, x, y) {
            self.preset_name = None;
            self.picker.as_mut().unwrap().search_focus = true;
            self.text_cursor.press(x);
            return true;
        }
        self.picker.as_mut().unwrap().search_focus = false;
        if let Some((_, c, ..)) = self
            .picker_chips(vp)
            .into_iter()
            .find(|(r, ..)| hit(*r, x, y))
        {
            self.set_filter(c);
            return true;
        }
        if hit(l.list_content(), x, y) {
            let catalog = self.catalog_rows();
            let area = self.catalog_area(l.list);
            for (n, &i) in catalog.visible.iter().enumerate() {
                let row = catalog.row(n, area);
                if hit(row, x, y) {
                    let was_focused = self.selected == i;
                    self.pick_candidate(i);
                    if was_focused || hit(PickerLayout::checkbox(row), x, y)
                        || !self.picker.as_ref().unwrap().members.contains(&self.descriptors[i].id)
                    {
                        self.toggle_candidate();
                    }
                    return true;
                }
            }
            return true;
        }
        if !self.catalog_visible().contains(&self.selected) {
            return true;
        }
        if hit(l.star(), x, y) {
            let id = &self.descriptors[self.selected].id;
            let starred = !self.starred.contains(id);
            if let Some(root) = &self.preset_dir
                && let Err(error) = crate::processor_presets::set_starred(root, id, starred)
            {
                self.picker.as_mut().unwrap().message = format!("Could not save favorite: {error}");
                return true;
            }
            if starred {
                self.starred.insert(id.clone());
            } else {
                self.starred.remove(id);
            }
            self.search_changed();
            return true;
        }
        self.settings_click(x, y, vp)
    }
    #[cfg(test)]
    pub(super) fn catalog_row(&self, n: usize, r: RectPx) -> RectPx {
        self.catalog_rows().row(n, self.catalog_area(r))
    }

    fn catalog_area(&self, r: RectPx) -> RectPx {
        RectPx {
            x: r.x + 12.0,
            y: r.y + 12.0
                - self.picker.as_ref().map_or(0.0, |p| p.list_scroll),
            w: r.w - 24.0,
            h: r.h,
        }
    }

    pub(crate) fn pipeline_button(&self, viewport: PageViewport) -> RectPx {
        let vp = viewport.size;
        let width = (viewport.panel_width - 44.).min(174.);
        let y = if self.added.iter().any(|v| *v) {
            let list = self.list(viewport);
            list.y + pipeline_rows_height(self.visible().len()).min(list.h) + GROUP_PAD
        } else {
            self.group_top(vp) + (Self::actions_top(vp) - 16. - self.group_top(vp)) * 0.328
        };
        RectPx {
            x: viewport.panel_x + (viewport.panel_width - width) / 2.,
            y,
            w: width,
            h: PIPELINE_BUTTON_H,
        }
    }
    pub(super) fn draw_pipeline_button(&self, items: &mut Vec<Item>, r: RectPx, label: &str) {
        items.push(Item::Rect(RectItem {
            radius: 7.0,
            border_w: 1.0,
            border_color: hex_color(0x686868),
            ..RectItem::new(
                r,
                hex_color(if self.hovered(r) {
                    0x242424
                } else {
                    0x0f0f0f
                }),
            )
        }));
        text_center(items, r, label, 11.0, 0xa3a3a3);
    }
    pub(super) fn draw_empty_chain(&self, items: &mut Vec<Item>, viewport: PageViewport) {
        let vp = viewport.size;
        let w = viewport.panel_width;
        items.push(Item::Rect(RectItem::new(
            RectPx {
                x: viewport.panel_x,
                y: HEADER_H,
                w,
                h: Self::bottom(vp) - HEADER_H,
            },
            hex_color(0x050505),
        )));
        self.draw_chain_heading(items, viewport);
        let top = self.group_top(vp);
        let box_r = rail_section(viewport, top, (Self::actions_top(vp) - 16.0 - top).max(1.0));
        crate::app::draw_sidebar_panel(items, box_r);
        let b = self.pipeline_button(viewport);
        // Nothing to preview yet, so this is the page's one blue action.
        crate::canvas::ButtonBar::action(items, b, crate::canvas::BarAction::AddProcessor,
            "+ Add Processor", self.hovered(b), false);
        if b.y + 100. <= box_r.y + box_r.h {
            for (i, line) in [
                "Choose a processor",
                "and adjust its settings",
                "to start the chain.",
            ]
            .iter()
            .enumerate()
            {
                interface_center(
                    items,
                    RectPx {
                        y: b.y + 49.0 + i as f32 * 17.0,
                        h: 17.0,
                        ..box_r
                    },
                    line,
                    12.0,
                    0xd6d6d6,
                );
            }
        }
    }
    pub(crate) fn draw_picker(&self, items: &mut Vec<Item>, viewport: PageViewport) {
        self.draw_picker_with_caption(items, viewport, "Choose a processor, configure it, then add it to your chain.");
    }

    pub(crate) fn draw_picker_with_caption(&self, items: &mut Vec<Item>, viewport: PageViewport, caption: &str) {
        let vp = viewport.size;
        let Some(p) = self.picker.as_ref().filter(|_| self.open) else {
            if self.open { self.draw_dropdown(items, vp); }
            return;
        };
        let l = self.picker_layout(vp);
        let r = l.panel;
        items.push(Item::Clip(None));
        items.push(Item::Shape(ui_shape(
            RectPx {
                x: 0.0,
                y: 0.0,
                w: vp.0,
                h: vp.1,
            },
            [0.0, 0.0, 0.0, 0.72],
        )));
        items.push(Item::Shape(
            ui_shape(r, hex_color(0x000000)).radius(14.0).stroke(
                1.0,
                hex_color(0x5c5c5c),
                StrokeAlign::Inside,
            ),
        ));
        picker_text(
            items,
            r.x + 25.0,
            r.y + 32.0,
            22.0,
            "Render Pipeline",
            hex_color(0xd6d6d6),
            r.w - 80.0,
        );
        interface_text(
            items,
            r.x + 25.0,
            r.y + 63.0,
            12.0,
            caption,
            0x999999,
            r.w - 80.0,
        );
        items.push(Item::Shape(ui_shape(l.close, [0.0; 4]).radius(7.0).stroke(
            1.0,
            hex_color(0x343434),
            StrokeAlign::Inside,
        )));
        picker_center(items, l.close, "×", 18.0, 0x999999, INTERFACE_FONT);
        let category_bar = RectPx {
            x: r.x + 1.0,
            y: r.y + HEADER_HEIGHT,
            w: r.w - 2.0,
            h: l.body.y - r.y - HEADER_HEIGHT,
        };

        for y in [category_bar.y, l.body.y - 1.0] {
            items.push(Item::Shape(ui_shape(
                RectPx {
                    y,
                    h: 1.0,
                    ..category_bar
                },
                hex_color(0x4d4d4d),
            )));
        }
        for (r, c, name, count) in self.picker_chips(vp) {
            let selected = c == self.filter;
            if selected {
                items.push(Item::Shape(ui_shape(r, [0.0; 4]).radius(9.0).stroke(
                    1.5,
                    hex_color(SOURCE_RING),
                    StrokeAlign::Inside,
                )));
            }
            let badge_w = badge_width(&count);
            let badge = RectPx { x: r.x + r.w - 10. - badge_w, y: r.y + 2.5, w: badge_w, h: 13. };
            items.push(Item::Shape(ui_shape(badge, hex_color(0xffffff)).radius(5.)));
            picker_center(items, badge, &count, 10.5, 0x000000, 1);
            let mut label_x = r.x + 10.;
            if c == CatalogFilter::Starred {
                items.push(Item::FrameIcon { x: label_x, y: r.y + 5., index: STAR_FILL });
                label_x += 13.;
            }
            let label_rect = RectPx { x: label_x, w: (badge.x - 6. - label_x).max(0.), ..r };
            let ink = hex_color(if selected { 0xf0f0f0 } else { 0xc8c8c8 });
            items.push(Item::Label(
                label(name, label_rect, 9.5, ink, MONO_FONT)
                    .letter_spacing(1.0)
                    .align(Place::Center, Place::Center),
            ));
        }

        items.push(Item::Shape(
            ui_shape(l.search, hex_color(0x9fa89f))
                .radius(7.0)
                .shadow(Shadow::inner([0.0, 0.0, 0.0, 1.0], [0.0, 3.0], 9.0).spread(-1.0))
                .stroke(2.0, [1.0, 1.0, 1.0, 0.62], StrokeAlign::Inside),
        ));
        items.push(Item::FrameIcon {
            x: l.search.x + 16.0,
            y: l.search.y + 11.25,
            index: SEARCH_ICON,
        });
        let search = RectPx {
            x: l.search.x + 33.0,
            w: l.search.w - 49.0,
            ..l.search
        };
        let ink = hex_color(0x3c3a3a);
        if p.search_focus {
            // The text editor positions the caret and selection from measured glyphs.
            items.push(Item::Text(TextItem {
                inspector: 2,
                valign: VAlign::Middle,
                max_width: Some(search.w),
                ..TextItem::new(search.x, search.y + search.h / 2.0, 13.0, ink, &p.search)
            }));
            set_caret(items, &self.text_cursor);
        }
        if p.search.is_empty() || !p.search_focus {
            let value = if p.search.is_empty() {
                "Search…"
            } else {
                &p.search
            };
            items.push(Item::Label(
                label(value, search, 13.0, ink, 1).align(Place::Start, Place::Center),
            ));
        }
        items.push(Item::Shape(
            ui_shape(l.list, hex_color(0x9fa89f)).radius(7.0).stroke(
                2.0,
                hex_color(0xdadeda),
                StrokeAlign::Inside,
            ),
        ));
        items.push(Item::Clip(Some(l.list_content())));
        let catalog = self.catalog_rows();
        let visible = &catalog.visible;
        let area = self.catalog_area(l.list);
        for (title, count, top) in catalog.sections() {
            let header = RectPx { y: area.y + top, h: SECTION_HEADER, ..area };
            items.push(Item::Label(label(title, header, 9., ink, MONO_BOLD_FONT)
                .align(Place::Start, Place::End)));
            items.push(Item::Label(label(count.to_string(), header, 9., ink, MONO_BOLD_FONT)
                .align(Place::End, Place::End)));
        }
        for (n, &i) in visible.iter().enumerate() {
            let row = catalog.row(n, area);
            if row.y + row.h < l.list.y || row.y > l.list.y + l.list.h {
                continue;
            }
            let focused = i == self.selected;
            if focused {
                items.push(Item::Shape(ui_shape(row, hex_color(0x8c938c)).radius(7.)
                    .stroke(1., ink, StrokeAlign::Inside)));
            }
            items.push(Item::FrameIcon { x: row.x + 5., y: row.y + 6.,
                index: if focused { ROW_SELECTED } else { ROW_IDLE } });
            let name = RectPx { x: row.x + 31., w: row.w - 60., ..row };
            items.push(Item::Label(label(&self.descriptors[i].name, name, 11., ink, MONO_FONT)
                .align(Place::Start, Place::Center)));
            let check = PickerLayout::checkbox(row);
            if p.members.contains(&self.descriptors[i].id) {
                items.push(Item::FrameIcon { x: check.x, y: check.y, index: if focused { CHECKED } else { CHECKED_IDLE } });
            } else {
                items.push(Item::Shape(ui_shape(check, hex_color(0x8c938c)).radius(4.)
                    .stroke(1., ink, StrokeAlign::Inside)));
            }
        }
        if visible.is_empty() {
            interface_text(
                items,
                l.list.x + 15.0,
                l.list.y + 20.0,
                12.0,
                if self.descriptors.is_empty() {
                    "No processors installed."
                } else {
                    "No matching processors."
                },
                0x3c3a3a,
                l.list.w - 30.0,
            );
        }
        items.push(Item::Clip(None));
        let enabled = !self.descriptors.is_empty();
        items.push(Item::Shape(ui_shape(l.detail, hex_color(0x121212)).radius(9.)
            .stroke(1., hex_color(0x505050), StrokeAlign::Inside)));
        if visible.contains(&self.selected) {
            let d = &self.descriptors[self.selected];
            let h = l.heading;
            items.push(Item::FrameIcon {
                x: h.x,
                y: h.y + 3.5,
                index: PROCESSOR_GLYPH,
            });
            picker_text(
                items,
                h.x + 23.0,
                h.y + 2.0,
                18.0,
                &d.name,
                hex_color(0xd6d6d6),
                h.w - 51.0,
            );
            let star = l.star();
            let index = if self.starred.contains(&d.id) { FAVORITE_STAR } else { STAR };
            items.push(Item::FrameIcon { x: star.x + 2., y: star.y + 2., index });
            let mut x = h.x;
            for category in &self.categories[self.selected] {
                let name = category.label().to_uppercase();
                let width = (name.chars().count() as f32 * 6. + 12.).min(h.x + h.w - x);
                if width < 16. { break; }
                let tag = RectPx { x, y: h.y + 27., w: width, h: 15. };
                items.push(Item::Shape(ui_shape(tag, hex_color(0x291900)).radius(2.)
                    .stroke(1., hex_color(0xff8800), StrokeAlign::Inside)));
                picker_center(items, tag, &name, 9.5, 0xff8800, MONO_FONT);
                x += width + 5.;
            }
            if let Some(description) = self.picker_description() {
                items.push(Item::Label(
                    label(description, l.description, DESCRIPTION_SIZE, hex_color(0xa0a0a0), INTERFACE_FONT)
                        .size(DESCRIPTION_SIZE, DESCRIPTION_LINE)
                        .wrap(),
                ));
            }
            items.push(Item::Shape(ui_shape(
                RectPx {
                    x: h.x,
                    y: h.y + h.h,
                    w: h.w,
                    h: 1.0,
                },
                hex_color(0x303234),
            )));
            picker_text(
                items,
                l.settings.x,
                l.settings.y,
                10.0,
                "SETTINGS",
                hex_color(0xd6d6d6),
                l.settings.w,
            );
            self.draw_preset_controls(items, self.preset_buttons(vp));
            items.push(Item::Clip(Some(l.about)));
            picker_text(
                items,
                l.about.x,
                l.about.y,
                10.0,
                "ABOUT",
                hex_color(0xd6d6d6),
                l.about.w,
            );
            for (n, (key, value)) in [
                ("Category", category_label(&self.categories[self.selected])),
                ("Role", role_label(self.capabilities[self.selected]).into()),
                (
                    "Preview",
                    if self.supported[self.selected] {
                        "Frame preview".into()
                    } else {
                        "Not supported".into()
                    },
                ),
                (
                    "Settings",
                    format!("{} fields · {} presets", self.fields.len(), d.presets.len()),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                picker_text(
                    items,
                    l.about.x,
                    l.about.y + 27.0 + n as f32 * 20.0,
                    10.0,
                    key,
                    hex_color(0x909090),
                    60.0,
                );
                items.push(Item::Label(
                    label(
                        value,
                        RectPx {
                            x: l.about.x + 65.0,
                            y: l.about.y + 27.0 + n as f32 * 20.0,
                            w: l.about.w - 65.0,
                            h: 13.0,
                        },
                        10.0,
                        hex_color(0xc8c8c8),
                        MONO_FONT,
                    )
                    .align(Place::End, Place::Start),
                ));
            }
            picker_text(
                items,
                l.about.x,
                l.about.y + 115.0,
                8.0,
                &d.id,
                hex_color(INSPECTOR_PATH),
                l.about.w,
            );
            let status = self.build_statuses.get(&d.id);
            if let Some(status) = status {
                interface_text(
                    items,
                    l.about.x,
                    l.about.y + 151.0,
                    10.0,
                    status,
                    0xff8d28,
                    l.about.w,
                );
            }
            let note = "Adds one step to your chain. You can change these settings after adding it.";
            let note_y = l.about.y + if status.is_some() { 170.0 } else { 151.0 };
            let note_box = RectPx {
                y: note_y,
                h: l.about.y + l.about.h - note_y,
                ..l.about
            };
            if note_box.h >= 15.0 {
                items.push(Item::Label(
                    label(note, note_box, 10.0, hex_color(0x999999), INTERFACE_FONT)
                        .size(10.0, 19.0)
                        .wrap(),
                ));
            }
            items.push(Item::Clip(None));
            self.draw_fields(items, viewport, l.fields);
        }
        let footer = RectPx {
            x: r.x + 1.0,
            y: r.y + r.h - 70.0,
            w: r.w - 2.0,
            h: 73.0,
        };
        items.push(Item::Shape(
            ui_shape(l.add, hex_color(if enabled { 0x0059ff } else { 0x303238 })).radius(7.0),
        ));
        interface_center(
            items,
            l.add,
            "Apply",
            13.0,
            if enabled { 0xffffff } else { 0x888888 },
        );
        interface_center(items, l.cancel, "Revert", 13.0, 0xd6d6d6);
        let message = if p.message.is_empty() {
            self.status.as_str()
        } else {
            &p.message
        };
        if self.editing.is_some() || self.preset_name.is_some() || !p.message.is_empty() {
            interface_text(
                items,
                footer.x + 24.0,
                footer.y + 26.0,
                11.0,
                message,
                0xff8d28,
                (l.cancel.x - footer.x - 40.0).max(1.0),
            );
        }
        self.draw_dropdown(items, vp);
    }
}
fn text_center(items: &mut Vec<Item>, r: RectPx, label: &str, size: f32, color: u32) {
    items.push(Item::Text(TextItem {
        regular: true,
        align: Align::Center,
        valign: VAlign::Middle,
        max_width: Some(r.w - 8.0),
        ..TextItem::new(
            r.x + r.w / 2.0,
            r.y + r.h / 2.0,
            size,
            hex_color(color),
            label,
        )
    }));
}
pub(super) const MONO_FONT: usize = 3;
/// The dialog's description: wrapped, and measured by the renderer in the
/// same face, size and line height it is drawn in.
pub(crate) const DESCRIPTION_FONT: usize = INTERFACE_FONT;
pub(crate) const DESCRIPTION_SIZE: f32 = 12.0;
pub(crate) const DESCRIPTION_LINE: f32 = 16.0;
/// What the settings and About columns keep however long a description is.
const SETTINGS_MIN_H: f32 = 200.0;
const INTERFACE_FONT: usize = 2;

fn figleaf_rect(r: RectPx) -> figleaf::Rect {
    figleaf::Rect::new(r.x, r.y, r.w.max(0.0), r.h.max(0.0))
}

pub(super) fn ui_shape(r: RectPx, fill: [f32; 4]) -> figleaf::Shape {
    figleaf::Shape::rect(figleaf_rect(r)).fill(fill)
}

pub(super) fn label(value: impl Into<String>, r: RectPx, size: f32, color: [f32; 4], font: usize) -> Text {
    Text::new(value, figleaf_rect(r))
        .font(font)
        .size(size, (size + 4.0).min(r.h.max(1.0)))
        .color(color)
        .text_truncation(TextTruncation::Ending)
}

pub(super) fn picker_text(
    items: &mut Vec<Item>,
    x: f32,
    y: f32,
    size: f32,
    value: &str,
    color: [f32; 4],
    w: f32,
) {
    items.push(Item::Label(label(
        value,
        RectPx {
            x,
            y,
            w,
            h: size + 4.0,
        },
        size,
        color,
        MONO_FONT,
    )));
}

pub(super) fn field_title(
    items: &mut Vec<Item>,
    row: RectPx,
    value: &str,
    ink: [f32; 4],
) {
    let r = RectPx {
        w: row.w - 48.0,
        h: 20.0,
        ..row
    };
    items.push(Item::Label(
        label(
            value,
            r,
            10.0,
            ink,
            MONO_FONT,
        )
        .align(Place::Start, Place::Center),
    ));
}

pub(super) fn field_label(
    items: &mut Vec<Item>,
    r: RectPx,
    value: &str,
    ink: [f32; 4],
) {
    items.push(Item::Label(
        label(
            value,
            r,
            10.0,
            ink,
            MONO_FONT,
        )
        .align(Place::Center, Place::Center),
    ));
}

fn interface_text(
    items: &mut Vec<Item>,
    x: f32,
    y: f32,
    size: f32,
    value: &str,
    color: u32,
    w: f32,
) {
    items.push(Item::Label(label(
        value,
        RectPx {
            x,
            y,
            w,
            h: size + 4.0,
        },
        size,
        hex_color(color),
        INTERFACE_FONT,
    )));
}

fn badge_width(count: &str) -> f32 {
    (count.len() as f32 * 6.5 + 9.).max(18.)
}

fn picker_center(
    items: &mut Vec<Item>,
    r: RectPx,
    value: &str,
    size: f32,
    color: u32,
    font: usize,
) {
    let r = RectPx {
        x: r.x + 4.0,
        w: r.w - 8.0,
        ..r
    };
    items.push(Item::Label(
        label(value, r, size, hex_color(color), font).align(Place::Center, Place::Center),
    ));
}

fn interface_center(items: &mut Vec<Item>, r: RectPx, value: &str, size: f32, color: u32) {
    picker_center(items, r, value, size, color, INTERFACE_FONT);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Example(&'static str);
    impl abner_processor_api::Factory for Example {
        fn build_status(&self) -> Option<&str> {
            match self.0 {
                "example.a" => Some("  Research build  "),
                "example.c" => Some("  "),
                _ => None,
            }
        }
        fn descriptor(&self) -> Descriptor {
            Descriptor {
                id: self.0.into(),
                name: self.0.into(),
                settings_schema: json!({"properties":{"amount":{"type":"number","minimum":0.0,"maximum":1.0,"default":0.5},"mode":{"type":"string","enum":["a","b"],"default":"a"}}}),
                presets: ["first", "second"].into_iter().map(|id| abner_processor_api::Preset {
                    id: id.into(), name: id.into(), description: String::new(),
                    settings: json!({"amount": 0.75}),
                }).collect(),
            }
        }
        fn create(&self, _: usize, _: usize, _: &Value) -> Result<Box<dyn Session>, String> {
            Err("UI fixture does not decode".into())
        }
    }
    fn catalog() -> Panel {
        let mut r = Registry::default();
        for id in ["example.a", "example.b", "example.c"] {
            r.register(Box::new(Example(id))).unwrap();
        }
        Panel::with_presets(r, None)
    }
    #[test]
    fn preset_dropdown_selects_scrolls_and_dismisses_in_both_selectors() {
        let vp = (1280.0, 800.0);
        let viewport = PageViewport::new(vp, true);
        for in_catalog in [false, true] {
            let mut panel = catalog();
            panel.enter();
            panel.added.fill(true);
            if in_catalog { panel.open_picker(); }
            panel.descriptors[panel.selected].presets = (1..=10).map(|n| abner_processor_api::Preset {
                id: n.to_string(), name: format!("Preset {n}"), description: String::new(),
                settings: json!({"amount": n as f64 / 10.0}),
            }).collect();
            let field = panel.preset_buttons(vp)[0];
            let open = |p: &mut Panel| assert!(p.click(field.x + 5.0, field.y + 5.0, viewport));
            open(&mut panel);
            let bounds = panel.dropdown_bounds(vp).unwrap();
            let mut items = Vec::new();
            panel.draw_picker(&mut items, viewport);
            assert!(items.iter().any(|i| matches!(i, Item::Text(t) if t.text == "Preset 1")));
            let cursor = (bounds.x + 15.0, bounds.y + bounds.h - 12.0);
            panel.pointer(cursor.0, cursor.1, viewport);
            assert_eq!(panel.dropdown.as_ref().unwrap().focus, 5);
            assert!(!panel.hovered(bounds));
            panel.scroll(-1000.0, cursor, viewport);
            panel.click(cursor.0, cursor.1, viewport);
            assert!(panel.hovered(bounds));
            assert_eq!(panel.settings["amount"], json!(1.0));
            open(&mut panel);
            panel.key(Key::Up);
            panel.key(Key::Enter);
            assert_eq!(panel.settings["amount"], json!(0.9));
            open(&mut panel);
            panel.key(Key::Up);
            panel.key(Key::Escape);
            open(&mut panel);
            panel.click(0.0, 0.0, viewport);
            assert!(panel.dropdown.is_none());
            assert_eq!(panel.settings["amount"], json!(0.9));
            assert_eq!(panel.modal_open(), in_catalog);
        }
    }
    #[test]
    fn apply_keeps_the_chosen_preset_when_a_pipeline_is_reopened() {
        let mut panel = catalog();
        let vp = (1280.0, 800.0);
        let viewport = PageViewport::new(vp, true);
        panel.open_picker();
        panel.pick_candidate(1);
        panel.toggle_candidate();
        let field = panel.preset_buttons(vp)[0];
        panel.click(field.x + 5., field.y + 5., viewport);
        panel.key(Key::Down);
        panel.key(Key::Down);
        panel.key(Key::Enter);
        assert_eq!(panel.preset, 1);
        panel.pick_candidate(0);
        panel.pick_candidate(1);
        assert_eq!(panel.preset, 1);
        let apply = panel.picker_layout(vp).add;
        panel.click(apply.x + 5., apply.y + 5., viewport);
        assert_eq!(panel.selected, 0);
        assert_eq!(panel.preset, 1);
        let pipeline = panel.segment_pipeline(2., 4.);
        assert_eq!(pipeline.stages, vec![("example.b".into(), json!({"amount":0.75,"mode":"a"}))]);
        let saved = serde_json::to_string(&pipeline).unwrap();
        let pipeline = serde_json::from_str(&saved).unwrap();
        let mut reopened = panel.segment_picker(Some(&pipeline)).unwrap();
        reopened.pick_candidate(0);
        assert_eq!(reopened.preset, 1);
        reopened.preset = usize::MAX;
        reopened.apply_preset();
        reopened.cancel_picker();
        assert_eq!(reopened.preset, 1);
        assert_eq!(reopened.settings["amount"], json!(0.75));
    }

    #[test]
    fn catalog_setting_dropdown_edits_only_the_draft() {
        let mut panel = catalog();
        panel.enter();
        panel.open_picker();
        let viewport = PageViewport::new((1280.0, 800.0), true);
        let i = panel.fields.iter().position(|f| f.key == "mode").unwrap();
        let field = panel.choice_box(panel.row(i, viewport.size));
        let open = |panel: &mut Panel| {
            assert!(panel.click(field.x + 8.0, field.y + 10.0, viewport));
            assert!(panel.dropdown.is_some());
        };
        open(&mut panel);
        panel.key(Key::Down);
        panel.key(Key::Escape);
        assert_eq!(panel.settings["mode"], json!("a"));
        open(&mut panel);
        panel.key(Key::Down);
        panel.key(Key::Enter);
        assert_eq!(panel.settings["mode"], json!("b"));
        assert_eq!(panel.saved[panel.selected]["mode"], json!("a"));
        assert!(panel.modal_open());
    }

    #[test]
    fn build_status_follows_the_selected_processor_and_hides_unspecified_values() {
        let mut p = catalog();
        p.enter();
        p.open_picker();
        let vp = (1280.0, 800.0);
        for (id, expected) in [
            ("example.a", true),
            ("example.b", false),
            ("example.c", false),
        ] {
            let i = p.descriptors.iter().position(|d| d.id == id).unwrap();
            p.pick_candidate(i);
            let mut items = Vec::new();
            p.draw_picker(&mut items, PageViewport::new(vp, true));
            assert_eq!(
                items
                    .iter()
                    .any(|item| matches!(item, Item::Label(t) if t.string == "Research build")),
                expected
            );
        }
        assert_eq!(p.build_statuses.len(), 1);
    }
    #[test]
    fn catalog_headers_count_matching_rows_and_do_not_take_clicks() {
        let mut panel = catalog();
        panel.open_picker();
        let vp = (1280., 800.);
        let viewport = PageViewport::new(vp, true);
        let headers = |p: &Panel| {
            let mut items = Vec::new();
            p.draw_picker(&mut items, viewport);
            items.into_iter().filter_map(|item| match item {
                Item::Label(t) if t.font == MONO_BOLD_FONT => Some(t.string),
                _ => None,
            }).collect::<Vec<_>>()
        };
        assert_eq!(headers(&panel), ["All", "3"]);
        panel.starred.insert(panel.descriptors[2].id.clone());
        assert_eq!(headers(&panel), ["Favorites", "1", "All", "2"]);
        let list = panel.picker_layout(vp).list;
        let first = panel.catalog_row(0, list);
        let second = panel.catalog_row(1, list);
        assert_eq!(first.y, list.y + 40.);
        assert_eq!(second.y - first.y, 63.);
        panel.picker_click(first.x + 8., first.y + 12., vp);
        assert_eq!(panel.selected, 2);
        panel.picker_click(second.x + 8., second.y - 10., vp);
        assert_eq!(panel.selected, 2);
        panel.picker_click(second.x + 8., second.y + 12., vp);
        assert_eq!(panel.selected, 0);
        panel.set_filter(CatalogFilter::Starred);
        assert_eq!(headers(&panel), ["Favorites", "1"]);
        panel.picker.as_mut().unwrap().search = "no match".into();
        assert!(headers(&panel).is_empty());
    }

    #[test]
    fn pipeline_heading_and_count_align_with_the_panel() {
        let mut p = catalog();
        p.enter();
        for populated in [false, true] {
            p.added[0] = populated;
            for panel_x in [0., -60.] {
                let viewport = PageViewport { panel_x, ..PageViewport::new((1280., 800.), true) };
                let mut items = Vec::new();
                p.draw_rail(&mut items, viewport);
                let group = items.iter().find_map(|item| match item {
                    Item::Rect(r) if r.r.y == p.group_top(viewport.size) => Some(r.r),
                    _ => None,
                }).unwrap();
                let title = items.iter().find_map(|item| match item {
                    Item::Text(t) if t.text == "Pipeline" => Some(t),
                    _ => None,
                }).unwrap();
                let badge = items.iter().find_map(|item| match item {
                    Item::Rect(r) if r.r.y + r.r.h / 2. == title.y && r.color == hex_color(0x222222) => Some(r.r),
                    _ => None,
                }).unwrap();
                assert_eq!(title.x, group.x);
                assert_eq!(badge.x + badge.w, group.x + group.w);
            }
        }
    }

    #[test]
    fn populated_rail_shows_edit_pipeline_below_the_rows() {
        let mut registry = Registry::default();
        for id in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"] {
            registry.register(Box::new(Example(id))).unwrap();
        }
        let mut p = Panel::with_presets(registry, None);
        p.enter();
        for count in [1, 2, 3, 12] {
            p.added.fill(false);
            p.added[..count].fill(true);
            for vp in [(720.0, 480.0), (1000.0, 530.0), (1280.0, 800.0)] {
                let viewport = PageViewport::new(vp, true);
                let mut items = Vec::new();
                p.draw_rail(&mut items, viewport);
                let group = items
                    .iter()
                    .find_map(|item| match item {
                        Item::Rect(r) if r.r.y == p.group_top(vp) => Some(r.r),
                        _ => None,
                    })
                    .unwrap();
                assert!(items.iter().any(|item| matches!(item, Item::Text(t) if t.text == "Edit Pipeline")));
                let button = p.pipeline_button(viewport);
                assert!(button.x >= group.x && button.x + button.w <= group.x + group.w);
                assert_eq!(button.y + button.h + GROUP_PAD, group.y + group.h);
                assert!(group.y + group.h <= Panel::actions_top(vp));
                assert!(p.click(button.x + 5., button.y + 5., viewport) && p.modal_open());
                p.cancel_picker();
                let list = p.list(viewport);
                let three_rows = 2. * CARD_PITCH + ROW_H;
                assert!(list.h >= three_rows);
                let row_space = button.y - GROUP_PAD - list.y;
                assert!(row_space >= three_rows);
                if count <= 3 { assert_eq!(row_space, three_rows); }
                for i in p.visible() {
                    let row = p.card(i, viewport);
                    assert!(row.y.max(list.y) >= group.y);
                    assert!((row.y + row.h).min(list.y + list.h) <= button.y - GROUP_PAD);
                }
            }
        }
    }
    #[test]
    fn empty_chain_is_not_the_installed_catalog() {
        let mut p = catalog();
        p.enter();
        assert!(p.visible().is_empty());
        assert!(p.chain().is_empty());
        assert!(!p.modifies_video());
        assert_eq!(p.viewer(PageViewport::new((1280.0, 800.0), true)).w, 810.0);
        let mut items = Vec::new();
        p.draw_rail(&mut items, PageViewport::new((1280., 800.), true));
        assert!(items.iter().any(|item| matches!(item, Item::Label(t) if t.string == "+ Add Processor")));
        let b = p.pipeline_button(PageViewport::new((1280.0, 800.0), true));
        assert!(p.click(b.x + 10.0, b.y + 10.0, PageViewport::new((1280.0, 800.0), true)));
        assert!(p.modal_open());
        assert_eq!(p.catalog_visible().len(), 3);
        let key = p.chain_key();
        p.pick_candidate(2);
        p.settings["amount"] = json!(0.8);
        p.changed();
        assert_eq!(p.chain_key(), key);
        assert!(p.export_setup().1.is_empty());
        p.cancel_picker();
        assert!(p.visible().is_empty());
        assert_eq!(p.saved[2]["amount"], json!(0.5));
    }
    #[test]
    fn drafts_add_in_chosen_order_and_cancel_preserves_the_live_chain() {
        let mut p = catalog();
        p.open_picker();
        p.pick_candidate(2);
        p.settings["amount"] = json!(0.8);
        p.changed();
        p.toggle_candidate();
        p.keep_picker(false);
        assert_eq!(
            p.chain()[0],
            ("example.c".into(), json!({"amount":0.8,"mode":"a"}))
        );
        let chain = p.chain();
        let key = p.chain_key();
        let saved = p.saved.clone();
        p.open_picker();
        p.pick_candidate(0);
        p.settings["amount"] = json!(0.1);
        p.changed();
        assert_eq!(p.export_setup().1, chain);
        assert_eq!(p.chain_key(), key);
        p.cancel_picker();
        assert_eq!(p.saved, saved);
        assert_eq!(p.chain(), chain);
        p.open_picker();
        let i = p
            .descriptors
            .iter()
            .position(|d| d.id == "example.a")
            .unwrap();
        p.pick_candidate(i);
        p.toggle_candidate();
        p.keep_picker(false);
        assert_eq!(
            p.chain().iter().map(|s| s.0.as_str()).collect::<Vec<_>>(),
            ["example.c", "example.a"]
        );
        // Removal is session-local; it neither removes the catalog entry nor the registry factory.
        p.remove_selected();
        assert_eq!(p.chain().len(), 1);
        assert_eq!(p.descriptors.len(), 3);
        p.remove_selected();
        assert!(p.chain().is_empty());
        assert!(p.visible().is_empty());
    }
    #[test]
    fn control_n_and_p_follow_filtered_processor_rows() {
        let mut p = catalog();
        let viewport = PageViewport::new((1280., 800.), true);
        assert!(!p.pipeline_list_shortcut("p", viewport));
        p.open_picker();
        for i in [0, 2] { p.starred.insert(p.descriptors[i].id.clone()); }
        p.set_filter(CatalogFilter::Starred);
        p.key(Key::Tab);
        p.text_input("example");
        for (letter, selected) in [("n", 2), ("n", 2), ("p", 0), ("p", 0)] {
            assert!(p.pipeline_list_shortcut(letter, viewport));
            assert_eq!(p.selected, selected);
        }
        assert_eq!(p.picker.as_ref().unwrap().search, "example");
        assert!(p.picker.as_ref().unwrap().members.is_empty());
    }
    #[test]
    fn space_toggles_filtered_checkmark_and_enter_includes_focus() {
        let mut p = catalog();
        p.open_picker();
        p.key(Key::Tab);
        p.text_input("example.c");
        let id = p.descriptors[p.selected].id.clone();
        assert!(p.pipeline_space(false));
        assert!(p.pipeline_space(true));
        assert_eq!(p.picker.as_ref().unwrap().members, std::slice::from_ref(&id));
        p.key(Key::Space);
        assert!(p.picker.as_ref().unwrap().members.is_empty());
        p.key(Key::Enter);
        assert_eq!(p.chain()[0].0, id);
        p.enabled[0] = false;
        p.open_picker();
        p.pick_candidate(0);
        p.key(Key::Enter);
        assert!(p.enabled[0]);
    }

    #[test]
    fn render_navigation_skips_processors_outside_pipeline() {
        let mut p = catalog();
        p.enter();
        p.added = vec![true, false, true];
        p.enabled.fill(false);
        let viewport = PageViewport::new((1280., 800.), true);
        for (key, expected) in [("n", 2), ("n", 2), ("p", 0), ("p", 0)] {
            assert!(p.pipeline_list_shortcut(key, viewport));
            assert_eq!(p.selected, expected);
        }
        assert_eq!(p.enabled, [false; 3]);
        assert!(p.key(Key::Char('b')));
        assert!(!p.pipeline_space(true), "Space outside the picker is play / pause");
        assert_eq!(p.enabled, [true, false, false]);
        p.pipeline_list_shortcut("n", viewport);
        assert!(p.key(Key::Char('B')));
        assert_eq!(p.enabled, [true, false, true]);
        p.pipeline_list_shortcut("p", viewport);
        assert!(p.key(Key::Char('b')));
        assert_eq!(p.enabled, [false, false, true]);
        assert!(!p.toggle_play);
        assert!(p.key(Key::Space));
        assert!(p.toggle_play, "Space plays on the Process page as everywhere");
        p.added.fill(false);
        assert!(p.key(Key::Char('b')));
        assert_eq!(p.added, [false; 3]);
    }

    #[test]
    fn search_no_results_and_modal_input_never_mutate_the_chain() {
        let mut p = catalog();
        p.open_picker();
        p.key(Key::Tab);
        p.text_input("example.b");
        assert_eq!(p.catalog_visible(), [1]);
        p.key(Key::Char('r'));
        assert!(p.pending_preview.is_none());
        assert!(p.catalog_visible().is_empty());
        assert!(p.chain().is_empty());
        p.edit_text(crate::text_edit::Edit::SelectAll);
        p.text_input("example");
        p.key(Key::Down);
        assert_eq!(p.selected, 2);
        p.click(20.0, 20.0, PageViewport::new((1280.0, 800.0), true));
        assert!(p.modal_open());
        p.key(Key::Escape);
        assert!(!p.modal_open());
        assert!(p.visible().is_empty());
    }
    #[test]
    fn add_commits_typed_values_but_invalid_input_keeps_the_dialog_open() {
        let mut p = catalog();
        p.open_picker();
        let i = p.fields.iter().position(|f| f.key == "amount").unwrap();
        p.editing = Some((i, "not a number".into()));
        p.toggle_candidate();
        p.keep_picker(false);
        assert!(p.modal_open());
        assert!(p.chain().is_empty());
        p.editing = Some((i, "0.25".into()));
        p.keep_picker(false);
        assert!(!p.modal_open());
        assert_eq!(p.chain()[0].1["amount"], json!(0.25));
    }
    #[test]
    fn restoring_a_render_restores_membership_as_well_as_bypass() {
        let mut p = catalog();
        p.open_picker();
        p.toggle_candidate();
        p.keep_picker(false);
        p.toggle_enabled(0);
        p.begin_render(0.0, "frame");
        let render = p.rendering;
        p.open_picker();
        p.pick_candidate(1);
        p.toggle_candidate();
        p.keep_picker(false);
        assert_eq!(p.visible().len(), 2);
        p.open_render(render);
        assert_eq!(p.visible().len(), 1);
        assert!(!p.enabled[0]);
        assert!(p.export_setup().1.is_empty());
    }
    #[test]
    fn measured_description_grows_the_heading_by_whole_lines_and_leaves_the_settings_room() {
        let mut p = catalog();
        p.open_picker();
        let vp = (1280.0, 800.0);
        let plain = p.picker_layout(vp);
        let selected = p.selected;
        p.descriptions.insert(p.descriptors[selected].id.clone(), "A description.".into());
        assert_eq!(p.description_query(vp).map(|q| q.1), Some(plain.description.w));
        p.set_description_height(plain.description.w, 5.0 * DESCRIPTION_LINE);
        assert!(p.description_query(vp).is_none(), "measured once per processor and width");
        let grown = p.picker_layout(vp);
        assert_eq!(grown.description.h, 5.0 * DESCRIPTION_LINE);
        assert_eq!(grown.heading.h, plain.heading.h + 4.0 * DESCRIPTION_LINE);
        assert_eq!(grown.settings.y, plain.settings.y + 4.0 * DESCRIPTION_LINE);
        // An absurd height stops where the settings would lose their room.
        p.set_description_height(plain.description.w, 4000.0);
        let capped = p.picker_layout(vp);
        assert!(capped.settings.h >= SETTINGS_MIN_H - 20.0 && capped.description.h % DESCRIPTION_LINE == 0.0);
        // Another processor's measurement is not this one's.
        p.picker.as_mut().unwrap().description = Some((selected + 1, plain.description.w, 80.0));
        assert_eq!(p.picker_layout(vp).heading.h, plain.heading.h);
    }
    #[test]
    fn modal_geometry_keeps_controls_inside_small_and_large_windows() {
        let mut p = catalog();
        p.open_picker();
        for vp in [(720.0, 480.0), (1280.0, 800.0), (1920.0, 1080.0)] {
        let viewport = PageViewport::new(vp, true);
            let l = p.picker_layout(vp);
            for r in [
                l.panel, l.search, l.list, l.fields, l.about, l.add, l.cancel, l.close,
            ] {
                assert!(
                    r.x >= 0.0 && r.y >= 0.0 && r.x + r.w <= vp.0 && r.y + r.h <= vp.1,
                    "{vp:?}: {r:?}"
                );
            }
            assert!(l.fields.y + l.fields.h < l.add.y);
            p.scroll(10000.0, (l.fields.x + 2.0, l.fields.y + 2.0), viewport);
            assert_eq!(p.scroll, 0.0);
            let mut items = vec![];
            p.draw_picker(&mut items, viewport);
            assert!(
                items
                    .iter()
                    .any(|i| matches!(i,Item::Label(t) if t.string=="Render Pipeline"))
            );
        }
    }
    #[test]
    fn wrapped_category_chip_filters_at_its_figleaf_position() {
        let mut p = catalog();
        p.open_picker();
        let categories = [
            Category::Other("Custom processor category with a wide first label".into()),
            Category::Other("Custom processor category with a wide second label".into()),
            Category::Other("Custom processor category with a wide third label".into()),
        ];
        for (entry, category) in p.categories.iter_mut().zip(&categories) {
            *entry = vec![category.clone()];
        }
        let vp = (720.0, 480.0);
        let chips = p.picker_chips(vp);
        let (r, category, ..) = chips.last().unwrap();
        assert!(r.y > chips[0].0.y, "the last chip wraps on a narrow popup");
        let layout = p.picker_layout(vp);
        assert!(r.y + r.h <= layout.body.y);
        assert!(layout.fields.y + layout.fields.h <= layout.body.y + layout.body.h);
        assert!(layout.fields.h >= 20.0);
        p.click(r.x + r.w / 2.0, r.y + r.h / 2.0, PageViewport::new(vp, true));
        assert_eq!(&p.filter, category);
        assert_eq!(p.catalog_visible().len(), 1);
    }

    #[test]
    fn favorite_order_is_shared_across_pickers_and_reopens() {
        let root = std::env::temp_dir().join(format!("abner-picker-favorites-{}", std::process::id()));
        let mut panel = catalog();
        panel.preset_dir = Some(root.clone());
        panel.open_picker();
        let vp = (1280., 800.);
        let star = panel.picker_layout(vp).star();
        panel.pick_candidate(2);
        panel.picker_click(star.x + 5., star.y + 5., vp);
        panel.cancel_picker();

        let mut fresh = catalog();
        fresh.preset_dir = Some(root.clone());
        fresh.open_picker();
        assert_eq!(fresh.catalog_visible(), [2, 0, 1]);
        assert_eq!(fresh.selected, 2);
        fresh.picker_click(star.x + 5., star.y + 5., vp);
        panel.open_picker();
        assert_eq!(panel.catalog_visible(), [0, 1, 2]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn row_clicks_check_on_focus_and_toggle_on_repeat() {
        let mut p = catalog();
        let vp = (1280., 800.);
        p.open_picker();
        let list = p.picker_layout(vp).list;
        let row_click = |p: &mut Panel, i| {
            let row = p.catalog_row(i, list);
            p.picker_click(row.x + 35., row.y + 12., vp);
            assert_eq!(p.selected, i);
        };
        row_click(&mut p, 0);
        row_click(&mut p, 1);
        row_click(&mut p, 0);
        assert_eq!(p.picker.as_ref().unwrap().members, ["example.a", "example.b"]);
        row_click(&mut p, 0);
        assert_eq!(p.picker.as_ref().unwrap().members, ["example.b"]);
        let check = PickerLayout::checkbox(p.catalog_row(1, list));
        p.picker_click(check.x + 5., check.y + 5., vp);
        assert!(p.picker.as_ref().unwrap().members.is_empty());
        p.picker_click(check.x + 5., check.y + 5., vp);
        assert_eq!(p.picker.as_ref().unwrap().members, ["example.b"]);
    }

    #[test]
    fn checked_rows_survive_filtering_and_commit_in_checkbox_order() {
        let mut p = catalog();
        let vp = (1280., 800.);
        p.open_picker();
        p.pick_candidate(2);
        let layout = p.picker_layout(vp);
        let star = layout.star();
        p.picker_click(star.x + 5., star.y + 5., vp);
        assert_eq!(p.catalog_visible(), [2, 0, 1]);
        p.cancel_picker();
        p.open_picker();
        p.set_filter(CatalogFilter::Starred);
        assert_eq!(p.catalog_visible(), [2]);
        assert!(p.chain().is_empty());
        p.picker_click(star.x + 5., star.y + 5., vp);
        assert!(p.catalog_visible().is_empty());
        p.set_filter(CatalogFilter::All);
        for i in [2, 0] {
            let checkbox = PickerLayout::checkbox(p.catalog_row(i, layout.list));
            p.picker_click(checkbox.x + 5., checkbox.y + 5., vp);
        }
        p.set_filter(CatalogFilter::Starred);
        assert!(p.chain().is_empty());
        p.picker_click(layout.add.x + 5., layout.add.y + 5., vp);
        assert_eq!(p.chain().iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["example.c", "example.a"]);
        p.open_picker();
        p.pick_candidate(0);
        p.toggle_candidate();
        p.cancel_picker();
        assert_eq!(p.chain().len(), 2);
        p.open_picker();
        p.pick_candidate(0);
        p.toggle_candidate();
        p.keep_picker(false);
        assert_eq!(p.chain()[0].0, "example.a");
        assert_eq!(p.chain().len(), 1);
    }

    #[test]
    fn empty_registry_dialog_stays_usable() {
        let mut p = Panel::default();
        p.open_picker();
        p.key(Key::Enter);
        p.key(Key::Down);
        assert!(p.modal_open());
        let mut items = vec![];
        p.draw_picker(&mut items, PageViewport::new((720.0, 480.0), true));
        assert!(
            items
                .iter()
                .any(|i| matches!(i,Item::Label(t) if t.string=="No processors installed."))
        );
        p.key(Key::Escape);
        assert!(!p.modal_open());
    }
}
