use super::*;

/// The crop editor's state (R22): the marquee drag, the double-click
/// timer, the aspect preset and the ProRes crop export. `crop` stays on
/// `App`: the other pages and drawing read it.
pub(super) struct CropState {
    /// The ProRes crop export (`E`), a Filmcraft render on a worker. Separate
    /// from `mask_page.save` because it runs for as long as the clip takes to
    /// encode, and a PNG save shouldn't queue behind it.
    pub(super) export: Option<Job<Result<String, String>>>,
    /// What the pointer grabbed, and where inside it (image px), so the
    /// marquee doesn't jump to the cursor on the first move.
    pub(super) drag: Option<(CropGrab, (f32, f32))>,
    /// When and where the last marquee press landed, for double-click.
    pub(super) last_click: Option<(std::time::Instant, (f32, f32))>,
    /// Index into `ASPECTS` (`A` cycles): the marquee's locked ratio, 0 for
    /// free. A tool setting, so it outlives hiding the marquee.
    pub(super) aspect: usize,
}

impl CropState {
    /// The values `App::new` gave these fields.
    pub(super) fn new() -> Self {
        Self {
            export: None,
            drag: None,
            last_click: None,
            aspect: 0,
        }
    }
}

/// What a press on the crop marquee took hold of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CropGrab {
    /// Anywhere inside: slide the whole rect, size unchanged.
    Move,
    /// One of the white squares: drag it, opposite corner anchored.
    Corner(Corner),
    /// One of the side squares: drag it along its axis, opposite side anchored.
    Edge(Edge),
}

impl App {
    /// Show the marquee at the full frame, or hide it again. Hiding drops
    /// the rect: `S` goes back to exporting the whole mask.
    pub(super) fn toggle_crop(&mut self) {
        self.crop_page.drag = None;
        self.mask_page.painting = false;
        self.mask_page.stroke_last = None;
        self.mask_page.status.clear();
        self.crop = match self.crop {
            Some(_) => None,
            None => Some(self.full_crop()),
        };
    }

    /// Open mask mode with the marquee up (`--crop`), optionally at an
    /// explicit image-pixel rect. The CLI route into the state, so a
    /// visual check never needs injected keystrokes.
    pub fn start_crop(&mut self, rect: Option<[f32; 4]>) {
        if !self.ready() {
            return;
        }
        if !self.mask_mode {
            self.key(Key::Char('m'));
        }
        if self.crop.is_none() {
            self.toggle_crop();
        }
        if let Some([x, y, w, h]) = rect {
            let mask = self.masks[self.active].as_ref().unwrap();
            self.crop = Some(Crop { x, y, w, h }.clamped(mask.width, mask.height));
        }
    }

    /// Step the ratio preset and reshape the marquee to it (free leaves the
    /// rect where it is, just unlocked).
    pub(super) fn cycle_aspect(&mut self, step: isize) {
        let n = ASPECTS.len() as isize;
        self.set_aspect((self.crop_page.aspect as isize + step).rem_euclid(n) as usize);
    }

    /// Lock the marquee to preset `index` and snap it to that ratio's
    /// largest fit about its centre: `A`, and the canvas's ratio buttons.
    pub(super) fn set_aspect(&mut self, index: usize) {
        self.crop_page.aspect = index;
        let mask = self.masks[self.active].as_ref().unwrap();
        if let (Some(c), Some(r)) = (self.crop, ASPECTS[self.crop_page.aspect].1) {
            self.crop = Some(c.with_aspect(r, mask.width, mask.height));
        }
        self.crop_page.drag = None;
        self.mask_page.status.clear();
    }

    /// The ratio presets as buttons floating on the canvas's bottom edge
    /// while the crop marquee is up — under the fitted picture's margin, so
    /// at fit they cover no handle. One row, centred; presets that don't fit
    /// the canvas are dropped from the end (`A` still reaches them). The
    /// same rectangles are drawn and hit.
    pub(super) fn aspect_buttons(&self) -> Vec<Button<usize>> {
        if !self.ready() || !self.show_ui || !self.mask_mode || self.crop.is_none() || self.export_page.open {
            return Vec::new();
        }
        let cv = self.canvas();
        let mut widths: Vec<f32> = ASPECTS.iter().map(|(name, _)| 20.0 + 7.0 * aspect_label(name).len() as f32).collect();
        let total = |w: &[f32]| w.iter().sum::<f32>() + ASPECT_GAP * w.len().saturating_sub(1) as f32;
        while widths.len() > 1 && total(&widths) > cv.w - 16.0 { widths.pop(); }
        let mut x = (cv.x + (cv.w - total(&widths)) / 2.0).round();
        let y = cv.y + cv.h - ASPECT_BUTTON_H - 1.0;
        widths.iter().enumerate().map(|(i, &w)| {
            let r = RectPx { x, y, w, h: ASPECT_BUTTON_H };
            x += w + ASPECT_GAP;
            Button::new(r, aspect_label(ASPECTS[i].0), i == self.crop_page.aspect, i)
        }).collect()
    }

    pub(super) fn set_marquee(&mut self, c: Crop) {
        if self.crop.is_some() { self.crop=Some(c); }
        else {
            self.detect.area=Some(c);
            self.detect.watermark_task=None;
        }
        self.mask_page.status.clear();
    }

    /// The marquee on screen, through the same transform the video uses.
    pub(super) fn crop_rect(&self, c: Crop) -> RectPx {
        let r = self.content_rect(self.active);
        let mask = self.masks[self.active].as_ref().unwrap();
        let (sx, sy) = (r.w / mask.width as f32, r.h / mask.height as f32);
        RectPx { x: r.x + c.x * sx, y: r.y + c.y * sy, w: c.w * sx, h: c.h * sy }
    }

    /// What is under the pointer on the marquee: a white square (corners
    /// win over side squares), otherwise the body, else nothing (the dimmed
    /// area isn't part of the export).
    pub(super) fn crop_hit(&self, x: f32, y: f32) -> Option<CropGrab> {
        let c = self.active_marquee()?;
        let s = self.crop_rect(c);
        for corner in [Corner::Nw, Corner::Ne, Corner::Sw, Corner::Se] {
            let (hx, hy) = corner.of(c);
            let (sx, sy) = self.crop_screen(s, c, hx, hy);
            if (x - sx).abs() <= CROP_GRAB && (y - sy).abs() <= CROP_GRAB {
                return Some(CropGrab::Corner(corner));
            }
        }
        for edge in [Edge::N, Edge::E, Edge::S, Edge::W] {
            let (hx, hy) = edge.of(c);
            let (sx, sy) = self.crop_screen(s, c, hx, hy);
            if (x - sx).abs() <= CROP_GRAB && (y - sy).abs() <= CROP_GRAB {
                return Some(CropGrab::Edge(edge));
            }
        }
        let point = self.image_point(x, y);
        c.contains(point.0, point.1).then_some(CropGrab::Move)
    }

    /// An image-pixel point on the marquee, in screen px.
    fn crop_screen(&self, s: RectPx, c: Crop, hx: f32, hy: f32) -> (f32, f32) {
        (s.x + (hx - c.x) / c.w * s.w, s.y + (hy - c.y) / c.h * s.h)
    }

    /// Take hold of whatever `crop_hit` finds under the press.
    pub(super) fn crop_grab(&mut self, x: f32, y: f32) {
        let (Some(c), Some(hit)) = (self.active_marquee(), self.crop_hit(x, y)) else { return };
        let point = self.image_point(x, y);
        let (hx, hy) = match hit {
            CropGrab::Move => (c.x, c.y),
            CropGrab::Corner(corner) => corner.of(c),
            CropGrab::Edge(edge) => edge.of(c),
        };
        self.crop_page.drag = Some((hit, (point.0 - hx, point.1 - hy)));
    }

    pub fn crop_cursor(&self) -> Option<CropCursor> {
        if self.dropdown_open() { return None; }
        let (x, y) = self.cursor;
        if self.cursor_inside && (self.fullscreen_panel_hit(x) || self.processors.modal_open()) && !self.show_ui {
            return (self.export_page.open && self.export_page.text_field_at(self.page_viewport(), x, y)
                || self.processors.open && self.processors.text_field_at(self.vp, x, y)).then_some(CropCursor::Text);
        }
        if self.show_ui && self.cursor_inside && self.mask_page.leave_prompt.is_none() {
            if let Some(d) = &self.segment_dialog { return d.panel.text_field_at(self.vp,x,y).then_some(CropCursor::Text); }
            if self.processors.modal_open() {
                return self.processors.text_field_at(self.vp, x, y).then_some(CropCursor::Text);
            }
            if self.export_page.open && self.export_page.text_field_at(self.page_viewport(), x, y)
                || self.processors.open && !self.inplace_mask() && self.processors.text_field_at(self.vp, x, y)
            {
                return Some(CropCursor::Text);
            }
        }
        if self.source_resize.is_some() || (self.cursor_inside && self.source_resize_hit(self.cursor.0, self.cursor.1)) {
            return Some(CropCursor::EwResize);
        }
        if !self.ready() {
            return (self.cursor_inside && self.launch.recent.hover.is_some()).then_some(CropCursor::Pointer);
        }
        if self.inspector_path_hit(self.cursor.0, self.cursor.1) {
            return Some(CropCursor::Pointer);
        }
        if self.show_ui && self.cursor_inside && contains(self.workspace().grip, self.cursor.0, self.cursor.1) {
            return Some(CropCursor::Pointer);
        }
        if self.cut_mode && self.show_ui && self.cursor_inside {
            if self.split_tool && self.cut_clip_at(self.cursor.0, self.cursor.1).is_some() { return Some(CropCursor::Pointer); }
            let held = matches!(self.cut_drag, Some(CutDrag::Edge(_)));
            return (held || self.cut_drag.is_none() && self.cut_edge_at(self.cursor.0, self.cursor.1).is_some())
                .then_some(CropCursor::EwResize);
        }
        if !self.mask_mode || self.active_marquee().is_none() || !self.cursor_inside || !self.ready() {
            return None;
        }
        let grab = match self.crop_page.drag {
            Some((grab, _)) => Some(grab),
            None => {
                let (x, y) = self.cursor;
                if !contains(self.canvas(), x, y) { return None; }
                if self.aspect_buttons().iter().any(|b| b.contains(x, y)) { return Some(CropCursor::Pointer); }
                self.crop_hit(x, y)
            }
        };
        Some(match grab {
            None => CropCursor::Crosshair,
            Some(CropGrab::Move) if self.crop_page.drag.is_some() => CropCursor::Grabbing,
            Some(CropGrab::Move) => CropCursor::Grab,
            Some(CropGrab::Corner(Corner::Nw | Corner::Se)) => CropCursor::NwseResize,
            Some(CropGrab::Corner(Corner::Ne | Corner::Sw)) => CropCursor::NeswResize,
            Some(CropGrab::Edge(Edge::N | Edge::S)) => CropCursor::NsResize,
            Some(CropGrab::Edge(Edge::E | Edge::W)) => CropCursor::EwResize,
        })
    }

    pub(super) fn crop_drag_to(&mut self, x: f32, y: f32) {
        let (Some(c), Some((grab, (ox, oy)))) = (self.active_marquee(), self.crop_page.drag) else { return };
        let mask = self.masks[self.active].as_ref().unwrap();
        let (w, h) = (mask.width, mask.height);
        let (px, py) = self.image_point(x, y);
        let aspect=if self.crop.is_some(){ASPECTS[self.crop_page.aspect].1}else{None};
        let next = match grab {
            CropGrab::Move => c.moved_to(px - ox, py - oy, w, h),
            CropGrab::Corner(corner) => match aspect {
                Some(r) => c.with_corner_locked(corner, px - ox, py - oy, r, w, h),
                None => c.with_corner(corner, px - ox, py - oy, w, h),
            },
            CropGrab::Edge(edge) => match aspect {
                Some(r) => c.with_edge_locked(edge, px - ox, py - oy, r, w, h),
                None => c.with_edge(edge, px - ox, py - oy, w, h),
            },
        };
        self.set_marquee(next);
        self.mask_page.status.clear();
    }

    /// Re-encode the active clip, whole, cut to the marquee, as ProRes 422
    /// Proxy beside the source (`clip.crop.mov`). The frame-accurate twin
    /// of `S`'s still: same rectangle, every frame.
    pub(super) fn export_crop(&mut self) {
        let Some(c) = self.crop else { return };
        if self.crop_page.export.is_some() { return; }
        let mask = self.masks[self.active].as_ref().unwrap();
        let rect = c.pixels(mask.width, mask.height);
        let (_, _, w, h) = mask::even_rect(rect);
        let source = self.videos[self.active].info.path.clone();
        let dest = mask::crop_video_path(&source);
        let job = match Recipe::new(&source, &dest, Operation::Crop { rect }).and_then(Recipe::prepare) {
            Ok(job) => job,
            Err(error) => { self.mask_page.status = format!("Could not save encode: {error:#}"); return; }
        };
        let warnings = self.movie_warnings.0.clone();
        self.mask_page.status = format!("Exporting {} ({w}×{h})…", name_of(&dest));
        self.crop_page.export = Some(Job::spawn(&self.wake, move |_cancel| {
            job.run(&Default::default(), &warnings)
                .map(|_| format!("{} ({w}×{h} ProRes Proxy)", name_of(&dest)))
                .map_err(|e| e.to_string())
        }));
    }

    /// The marquee's readouts (the Figma Crop marquee): its size and ratio
    /// in the middle, and the image-pixel coordinates of its top-left and
    /// bottom-right corners pinned inside those corners, each on a flat
    /// chip. The renderer measures every run and sizes its chip, so the
    /// corner labels anchor on the corner itself. A marquee too small to
    /// hold them drops the corners first, then the middle, rather than
    /// letting the labels pile up over the handles.
    pub(super) fn build_crop_labels(&self, items: &mut Vec<Item>, c: Crop, r: RectPx) {
        let mask = self.masks[self.active].as_ref().unwrap();
        let (x, y, w, h) = c.pixels(mask.width, mask.height);
        let chip = |tx: f32, ty: f32, align: Align, valign: VAlign, text: String| {
            Item::Text(TextItem {
                align,
                valign,
                bg: Some(TextBg { pad_x: CROP_CHIP_PAD.0, pad_y: CROP_CHIP_PAD.1, ..TextBg::new(CROP_CHIP) }),
                ..TextItem::new(tx, ty, 10.0, WORKSPACE_TEXT, text)
            })
        };
        let (px, py) = CROP_CHIP_PAD;
        if r.w >= CROP_LABELS_MIN.0 && r.h >= CROP_LABELS_MIN.1 {
            items.push(chip(r.x + px, r.y + py, Align::Left, VAlign::Top, format!("{x}, {y}")));
            items.push(chip(r.x + r.w - px, r.y + r.h - py, Align::Right, VAlign::Bottom,
                format!("{}, {}", x + w, y + h)));
        }
        if r.w >= CROP_LABEL_MIN.0 && r.h >= CROP_LABEL_MIN.1 {
            let (name, locked) = ASPECTS[self.crop_page.aspect];
            let ratio = ratio_label(w, h, locked.filter(|_|self.crop.is_some()).map(|_| name));
            items.push(chip(r.x + r.w / 2.0, r.y + r.h / 2.0, Align::Center, VAlign::Middle,
                format!("{w}x{h} - {ratio}")));
        }
    }
}
