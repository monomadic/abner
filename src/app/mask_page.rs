use super::*;

/// The mask editor's state (R22): brush, view, strokes, undo history,
/// the status line, the save job and the leave prompt. `masks` and
/// `mask_mode` stay on `App`: the Process page and drawing read them.
pub(super) struct MaskState {
    pub(super) brush_diameter: f32,
    /// The in-place mask editor: the brush erases; 0 overlay / 1 mask only /
    /// 2 hidden; the size slider is held; (mask id, revision, painted share).
    pub(super) erase: bool,
    pub(super) view: u8,
    pub(super) brush_slider_drag: bool,
    pub(super) coverage: (u64, u64, f32),
    /// The mask as the in-place editor opened it, to tell an edit from none.
    pub(super) editor_baseline: Option<std::sync::Arc<Vec<u8>>>,
    /// Leaving the in-place editor with unapplied changes: the tool bar asks
    /// first, and this is where the user was going.
    pub(super) leave_prompt: Option<Leave>,
    pub(super) painting: bool,
    pub(super) stroke_last: Option<(f32, f32)>,
    pub(super) status: String,
    /// Mask edits (strokes, detections) of the mask `history_id`, oldest first.
    pub(super) undo: Vec<std::sync::Arc<Vec<u8>>>,
    pub(super) redo: Vec<std::sync::Arc<Vec<u8>>>,
    pub(super) history_id: u64,
    /// The mask (id, revision, pixels) as the stroke in progress found it.
    pub(super) stroke_before: Option<(u64, u64, std::sync::Arc<Vec<u8>>)>,
    pub(super) save: Option<Job<Result<String, String>>>,
}

impl MaskState {
    /// The values `App::new` gave these fields.
    pub(super) fn new(brush_diameter: f32) -> Self {
        Self {
            brush_diameter,
            erase: false,
            view: 0,
            brush_slider_drag: false,
            coverage: (0, 0, 0.),
            editor_baseline: None,
            leave_prompt: None,
            painting: false,
            stroke_last: None,
            status: String::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            history_id: 0,
            stroke_before: None,
            save: None,
        }
    }
}

/// Where the user was going when the in-place mask editor asked about
/// unapplied strokes.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Leave { Close, Tool(WorkspacePage), Focus(String) }

impl App {
    pub(super) fn resize_brush(&mut self, factor: f32) {
        self.mask_page.brush_diameter = (self.mask_page.brush_diameter * factor).clamp(1.0, 4096.0);
        self.mask_page.stroke_last = None;
    }

    /// The mask uses exactly the canvas video transform. The workspace shell,
    /// the traffic-light strip and the letterbox are not paint targets; leaving
    /// them breaks stroke continuity.
    pub fn brush_cursor_visible(&self) -> bool {
        // The marquee owns the pointer while it is up — the brush would be
        // painting into a region the crop is about to throw away.
        if !self.mask_mode || !self.cursor_inside || !self.ready() || self.fullscreen_panel_hit(self.cursor.0) || self.active_marquee().is_some() || self.mask_page.leave_prompt.is_some() {
            return false;
        }
        // Autodetect's setup owns the picture: a drag there is the search area's.
        if self.autodetect_setup() {return false;}
        if self.detection_panel && contains(self.detection_panel_rect(),self.cursor.0,self.cursor.1) {return false;}
        let r = self.content_rect(self.active);
        let (x, y) = self.cursor;
        x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
            && contains(self.canvas(), x, y)
    }

    pub(super) fn clear_mask_history(&mut self) {
        self.mask_page.undo.clear();self.mask_page.redo.clear();self.mask_page.stroke_before=None;
    }

    fn mask_history_live(&self)->bool {
        self.mask_mode && self.crop.is_none()
            && self.masks.get(self.active).and_then(|m|m.as_ref()).is_some_and(|m|m.id==self.mask_page.history_id)
    }

    pub(super) fn can_undo_mask(&self)->bool {self.mask_history_live()&&!self.mask_page.undo.is_empty()}

    pub(super) fn can_redo_mask(&self)->bool {self.mask_history_live()&&!self.mask_page.redo.is_empty()}

    pub(super) fn step_mask_history(&mut self,redo:bool) {
        self.commit_stroke();
        if !(if redo {self.can_redo_mask()}else{self.can_undo_mask()}) {return;}
        self.watermark_task=None;self.mask_page.painting=false;self.mask_page.stroke_last=None;
        let pixels=if redo {self.mask_page.redo.pop()}else{self.mask_page.undo.pop()}.unwrap();
        let mask=self.masks[self.active].as_mut().unwrap();
        let current=std::mem::replace(&mut mask.pixels,pixels);mask.revision+=1;
        if redo {self.mask_page.undo.push(current);}else{self.mask_page.redo.push(current);}
        self.refresh_detection_review();
        self.mask_page.status=if redo {"Mask edit redone"}else{"Mask edit undone"}.into();
    }

    pub(super) fn commit_stroke(&mut self) {
        let Some((id,revision,previous))=self.mask_page.stroke_before.take() else{return;};
        if self.masks.get(self.active).and_then(|m|m.as_ref()).is_some_and(|m|m.id==id&&m.revision!=revision) {
            self.record_mask(previous);
        }
    }

    /// Export the mask — and, with the marquee up, the crop of it plus the
    /// video pixels underneath, cut to the very same rectangle so the two
    /// files line up pixel for pixel.
    pub(super) fn save_mask(&mut self) {
        self.save_mask_to(mask::output_path(&self.videos[self.active].info.path));
    }

    fn save_mask_to(&mut self, path: std::path::PathBuf) {
        if self.mask_page.save.is_some() { return; }
        let mask = self.masks[self.active].as_ref().unwrap();
        let video = &self.videos[self.active];
        let (width, height, pixels, frame) = match self.crop {
            None => (mask.width, mask.height, mask.pixels.clone(), None),
            Some(c) => {
                let rect = c.pixels(mask.width, mask.height);
                // The frame is whatever mask mode last put on screen; it is
                // missing only if no frame has arrived yet, and then the
                // mask alone still saves.
                let frame = video.last_frame.as_ref().map(|f| {
                    (
                        mask::crop_output_path(&video.info.path),
                        mask::crop_pixels(f, mask.width, 4, rect),
                    )
                });
                (rect.2, rect.3, std::sync::Arc::new(
                    mask::crop_pixels(&mask.pixels, mask.width, 1, rect),
                ), frame)
            }
        };
        self.mask_page.status = "Saving…".into();
        self.mask_page.save = Some(Job::spawn(&self.wake, move |_cancel| {
            (|| -> anyhow::Result<String> {
                mask::save(&path, width, height, &pixels)?;
                let mut saved = name_of(&path);
                if let Some((crop_path, crop_pixels)) = frame {
                    mask::save_rgba(&crop_path, width, height, &crop_pixels)?;
                    saved = format!("{saved} + {}", name_of(&crop_path));
                }
                Ok(format!("{saved} ({width}×{height})"))
            })()
            .map_err(|e| e.to_string())
        }));
    }

    pub(super) fn build_mask_layer(&self, items: &mut Vec<Item>) {
        let mask = self.masks[self.active].as_ref().unwrap();
        let r = self.content_rect(self.active);
        // Crop mode shows the footage itself: no red/blue mask tint, just
        // the dimming outside the marquee. The mask is still there (and
        // still exported with `S`), only not drawn.
        // While detection runs over a drawn search area the area stays at
        // full strength inside a dashed outline and the rest is dimmed: what
        // is being analysed is the only thing lit.
        let analysing = self.detection_area.filter(|_| self.watermark_task.is_some() && self.crop.is_none());
        if let Some(c) = analysing {
            if let Some(style) = self.mask_style() { items.push(Item::Mask { r, id: mask.id, revision: mask.revision,
                width: mask.width, height: mask.height, pixels: mask.pixels.clone(), style }); }
            self.build_marquee(items, c, SEARCH_DIM, false);
        } else if let Some(c) = self.active_marquee() {
            self.build_crop_layer(items, c);
            self.draw_aspect_buttons(items);
        } else if let Some(Detection::Proposal(DetectionReview { preview, .. })) = &self.detection_result {
            items.push(Item::Mask { r, id: preview.id, revision: preview.revision,
                width: preview.width, height: preview.height, pixels: preview.pixels.clone(), style: 3. });
        } else {
            if let Some(style) = self.mask_style() { items.push(Item::Mask { r, id: mask.id, revision: mask.revision,
                width: mask.width, height: mask.height, pixels: mask.pixels.clone(), style }); }
        }
        if self.brush_cursor_visible() {
            let diameter = self.mask_page.brush_diameter * r.w / mask.width as f32;
            // Two contrasting outlines keep the actual brush footprint visible
            // over both overlay colours and bright or dark footage.
            for (extra, width, color) in [(2.0, 3.0, [0.0, 0.0, 0.0, 0.9]), (0.0, 1.0, [1.0; 4])] {
                let d = diameter + extra;
                items.push(Item::Rect(RectItem {
                    r: RectPx { x: self.cursor.0 - d * 0.5, y: self.cursor.1 - d * 0.5, w: d, h: d },
                    radius: d * 0.5, border_w: width, border_color: color,
                    color: [0.0; 4], ..Default::default()
                }));
            }
        }
    }

    /// The native Mask menu: `None` (hidden) unless a mask is being painted.
    pub fn mask_menu(&self) -> Option<crate::open::MaskMenu> {
        (self.ready() && self.mask_mode && self.crop.is_none()
            && self.masks.get(self.active).is_some_and(|m| m.is_some()))
            .then(|| crate::open::MaskMenu { autodetect: self.detection_panel, enabled: self.mask_page.leave_prompt.is_none() })
    }

    /// Mask > Import: the PNG replaces the mask being painted, as one undo
    /// step. It must be the picture's size.
    pub fn import_mask(&mut self, path: &std::path::Path) {
        if !self.mask_menu().is_some_and(|m| m.enabled) { return; }
        let (width, height) = { let m = self.masks[self.active].as_ref().unwrap(); (m.width, m.height) };
        match mask::load(path, width, height) {
            Ok(pixels) => {
                let pixels = std::sync::Arc::new(pixels);
                self.set_mask_pixels(&format!("Imported {}", name_of(path)), move |_| pixels);
                // An import that changes nothing still deserves an answer.
                if !self.mask_page.status.starts_with("Imported") { self.mask_page.status = format!("{} matches the mask", name_of(path)); }
            }
            Err(error) => {
                log::error!("mask import failed: {error:#}");
                self.mask_page.status = format!("Import failed: {error}");
            }
        }
    }

    /// Mask > Export: the whole mask as a PNG at `path`.
    pub fn export_mask_to(&mut self, mut path: std::path::PathBuf) {
        if !self.mask_menu().is_some_and(|m| m.enabled) { return; }
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
            path.as_mut_os_string().push(".png");
        }
        self.commit_stroke();
        self.save_mask_to(path);
    }

    /// Leaving mask mode drops the marquee and the frames it was holding
    /// for export — a full RGBA copy per video.
    pub(super) fn leave_mask_mode(&mut self) {
        self.detection_range=None;self.detection_drag=None;
        self.detection_panel=false;self.detection_samples_drag=false;self.detection_sensitivity_drag=false;
        self.detection_area=None;self.detection_area_visible=false;
        self.watermark_task = None;
        self.clear_mask_history();
        self.mouse_up();
        self.crop = None;
        for v in &mut self.videos {
            v.last_frame = None;
        }
    }

    /// The Process page's mask editor works in place: the picture, zoom and
    /// playhead stay put, the bar under the picture carries the tools and the
    /// settings column becomes the mask inspector.
    /// The in-place editor holds strokes its owner has not been given.
    pub(super) fn mask_dirty(&self) -> bool {
        self.inplace_mask() && self.mask_page.editor_baseline.as_ref().zip(self.masks[self.active].as_ref())
            .is_some_and(|(was, m)| !std::sync::Arc::ptr_eq(was, &m.pixels) && **was != *m.pixels)
    }

    /// Asks before `to` drops unapplied strokes; true when it asked (or is
    /// already asking), so the caller holds the move until the answer.
    pub(super) fn guard_leave(&mut self, to: Leave) -> bool {
        if self.mask_page.leave_prompt.is_some() { return true; }
        if !self.mask_dirty() { return false; }
        self.commit_stroke();
        self.mask_page.painting = false; self.mask_page.stroke_last = None;
        self.mask_page.leave_prompt = Some(to);
        true
    }

    pub(super) fn answer_leave(&mut self, apply: Option<bool>) {
        let Some(to) = self.mask_page.leave_prompt.take() else { return; };
        let Some(apply) = apply else { return; };
        // Applying on the way out to Close is Done: it renders the frame.
        if apply && matches!(to, Leave::Close) { self.activate(Action::ApplyEdit); return; }
        self.finish_editor(apply);
        match to {
            Leave::Close => {}
            Leave::Tool(t) => self.activate(Action::Tool(t)),
            Leave::Focus(id) => self.processors.focus_id(&id),
        }
    }

    /// How the mask layer is drawn, `None` for hidden (`Item::Mask::style`).
    fn mask_style(&self) -> Option<f32> {
        if !self.inplace_mask() { return Some(0.); }
        match self.mask_page.view { 0 => Some(1.), 1 => Some(2.), _ => None }
    }

    pub(super) fn mask_owner_name(&self) -> String {
        match self.editor.as_ref().map(|e| &e.owner) {
            Some(crate::spatial::Owner::Plugin { id, .. }) => self.processors.name_of(id).unwrap_or(id).to_owned(),
            _ => "Source".into(),
        }
    }

    /// The brush slider's track; 4 to 512 image pixels on a log scale.
    pub(super) fn brush_slider(&self) -> RectPx {
        let s = self.processors.side_rect(self.vp);
        RectPx { x: s.x + 16., y: s.y + 104., w: (s.w - 32.).max(1.), h: 4. }
    }

    pub(super) fn set_brush_from_slider(&mut self, x: f32) {
        let r = self.brush_slider();
        let t = ((x - r.x) / r.w).clamp(0., 1.);
        self.mask_page.brush_diameter = 2f32.powf(2. + 7. * t).round();
    }

    pub(super) fn mask_inspector_controls(&self) -> Vec<Control> {
        let s = self.processors.side_rect(self.vp);
        let (x, w) = (s.x + 16., (s.w - 32.).max(1.));
        let row = |y: f32, n: usize, i: usize| { let bw = (w - 4. * (n - 1) as f32) / n as f32; RectPx { x: x + i as f32 * (bw + 4.), y: s.y + y, w: bw, h: 26. } };
        let mut out = Vec::new();
        for (i, px) in [16u16, 32, 64, 128].into_iter().enumerate() {
            out.push(Control::new(row(120., 4, i), &px.to_string(), (self.mask_page.brush_diameter - px as f32).abs() < 0.5, Action::BrushPreset(px)));
        }
        for (i, label) in ["Overlay", "Mask", "Hidden"].into_iter().enumerate() {
            out.push(Control::new(row(186., 3, i), label, self.mask_page.view == i as u8, Action::MaskView(i as u8)));
        }
        for (i, (label, action)) in [("Invert", Action::InvertMask), ("Clear", Action::ClearMask), ("Export", Action::Save)].into_iter().enumerate() {
            out.push(Control::new(row(356., 3, i), label, false, action));
        }
        out
    }

    pub(super) fn draw_mask_inspector(&self, items: &mut Vec<Item>) {
        let s = self.processors.side_rect(self.vp);
        if s.w > 0. {
            items.push(Item::Clip(None));
            items.push(Item::Rect(RectItem::new(s, WORKSPACE_PANEL)));
            items.push(Item::Clip(Some(s)));
            let (x, w) = (s.x + 16., (s.w - 32.).max(1.));
            let head = |items: &mut Vec<Item>, y: f32, t: &str| ui_label(items, x, s.y + y, 10., WORKSPACE_MUTED, t, Align::Left, w);
            ui_label(items, x, s.y + 24., 13., WORKSPACE_TEXT, "Mask", Align::Left, w);
            ui_label(items, x, s.y + 43., 10., WORKSPACE_MUTED, self.mask_owner_name(), Align::Left, w);
            head(items, 72., "BRUSH");
            ui_label(items, x, s.y + 90., 11., WORKSPACE_TEXT, if self.mask_page.erase { "Eraser size" } else { "Size" }, Align::Left, w - 70.);
            ui_label(items, x + w, s.y + 90., 11., WORKSPACE_TEXT, format!("{:.0} px", self.mask_page.brush_diameter), Align::Right, 70.);
            let track = self.brush_slider();
            let t = ((self.mask_page.brush_diameter.max(1.).log2() - 2.) / 7.).clamp(0., 1.);
            items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(track, hex_color(0x2a2a2a)) }));
            items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(RectPx { w: track.w * t, ..track }, ACCENT) }));
            items.push(Item::Rect(RectItem { radius: 6., ..RectItem::new(RectPx { x: track.x + track.w * t - 6., y: track.y - 4., w: 12., h: 12. }, WORKSPACE_TEXT) }));
            head(items, 168., "VIEW");
            head(items, 234., "COVERAGE");
            let (id, w_px, h_px) = self.masks[self.active].as_ref().map_or((0, 0, 0), |m| (m.id, m.width, m.height));
            let share = if self.mask_page.coverage.0 == id { self.mask_page.coverage.2 * 100. } else { 0. };
            ui_label(items, x, s.y + 254., 12., WORKSPACE_TEXT, if share > 0. { format!("{share:.1}% of frame") } else { "Nothing painted yet".into() }, Align::Left, w);
            ui_label(items, x, s.y + 271., 10., WORKSPACE_MUTED, format!("{w_px}×{h_px} · same mask on every frame"), Align::Left, w);
            ui_label(items, x, s.y + 288., 10., WORKSPACE_MUTED, "Scrub the transport to check it holds.", Align::Left, w);
            head(items, 338., "MASK FILE");
            for c in self.mask_inspector_controls() {
                let hovered = self.cursor_inside && contains(c.r, self.cursor.0, self.cursor.1);
                c.draw(items, hovered, false);
            }
            head(items, 408., "SHORTCUTS");
            for (i, (k, a)) in [("drag", "paint"), ("B  E", "brush, eraser"), ("[  ]", "brush size"), ("⌘Z", "undo"), ("D", "autodetect"), ("Enter", "done, render frame"), ("esc", "cancel")].into_iter().enumerate() {
                let y = s.y + 428. + i as f32 * 17.;
                ui_label(items, x, y, 10., WORKSPACE_TEXT, k, Align::Left, 60.);
                ui_label(items, x + 64., y, 10., WORKSPACE_MUTED, a, Align::Left, (w - 64.).max(1.));
            }
            items.push(Item::Clip(None));
        }
        // The chain and the renders stay visible, set back while editing.
        items.push(Item::Rect(RectItem::new(self.processors.rail_rect(self.page_viewport()), [0., 0., 0., 0.78])));
    }

    /// One undo step that rewrites every mask pixel (invert, clear).
    pub(super) fn edit_mask(&mut self, status: &str, f: impl Fn(u8) -> u8) {
        self.set_mask_pixels(status, |previous| std::sync::Arc::new(previous.iter().map(|&p| f(p)).collect()));
    }

    /// Replace the active mask's pixels as one undo step; nothing happens
    /// (and no status) when the result equals what is there.
    fn set_mask_pixels(&mut self, status: &str, f: impl FnOnce(&[u8]) -> std::sync::Arc<Vec<u8>>) {
        self.commit_stroke();
        self.watermark_task = None;
        let Some(mask) = self.masks.get_mut(self.active).and_then(|m| m.as_mut()) else { return; };
        let previous = mask.pixels.clone();
        let next = f(&previous);
        if previous.len() != next.len() || *previous == *next { return; }
        mask.pixels = next;
        mask.revision += 1;
        self.record_mask(previous);
        self.refresh_detection_review();
        self.mask_page.status = status.into();
    }
}
