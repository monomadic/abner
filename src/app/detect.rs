use super::*;

/// Autodetect's state (R22): the range and its drag, the setup panel,
/// its sample and sensitivity controls, the analysed area, the result
/// held for review and the running task.
pub(super) struct DetectState {
    pub(super) range: Option<crate::watermark::Range>,
    pub(super) drag: Option<bool>,
    pub(super) panel: bool,
    pub(super) samples: usize,
    pub(super) samples_drag: bool,
    pub(super) sensitivity_drag: bool,
    pub(super) area: Option<Crop>,
    pub(super) area_visible: bool,
    /// What the last in-place detection returned, held for review.
    pub(super) result: Option<Detection>,
    pub(super) watermark_task: Option<crate::watermark::Task>,
}

impl DetectState {
    /// The values `App::new` gave these fields.
    pub(super) fn new() -> Self {
        Self {
            range: None,
            drag: None,
            panel: false,
            samples: 3,
            samples_drag: false,
            sensitivity_drag: false,
            area: None,
            area_visible: false,
            result: None,
            watermark_task: None,
        }
    }
}

/// An in-place detection's outcome, waiting on the user.
pub(super) enum Detection {
    Proposal(DetectionReview),
    Nothing(String),
}

pub(super) struct DetectionReview {
    pub(super) preview: Mask,
    pub(super) original: Vec<u8>,
    pub(super) region: [usize; 4],
    pub(super) offset: i8,
    pub(super) evidence: Option<crate::watermark::Evidence>,
    pub(super) sensitivity: u8,
    pub(super) weak: bool,
    pub(super) added: usize,
    pub(super) samples: usize,
    pub(super) barely_changes: bool,
}

impl DetectionReview {
    pub(super) fn refresh(&mut self, mask: &Mask) {
        let [x, y, w, h] = self.region;
        let stride = mask.width as usize;
        let adjusted = mask::offset_proposal(&self.original, stride, self.region, self.offset);
        // Reserve the intermediate value for new pixels, including when the
        // existing processor mask carries fractional coverage.
        let mut preview: Vec<_> = mask.pixels.iter().map(|&p| if p == 0 { 0 } else { 255 }).collect();
        self.added = 0;
        for (row, adjusted) in preview.chunks_exact_mut(stride).skip(y).take(h)
            .zip(adjusted.chunks_exact(w))
        {
            for (pixel, &mark) in row[x..x + w].iter_mut().zip(adjusted) {
                if mark != 0 && *pixel == 0 {
                    *pixel = DETECT_PREVIEW_PIXEL;
                    self.added += 1;
                }
            }
        }
        self.preview.pixels = std::sync::Arc::new(preview);
        self.preview.revision += 1;
    }
}

impl App {
    pub(super) fn toggle_detection_area(&mut self) {
        if !self.mask_mode || self.crop.is_some() {return;}
        if self.detect.area.is_none() {
            let c=self.editor_processing_region().map(|[x,y,w,h]|Crop{x:x as f32,y:y as f32,w:w as f32,h:h as f32}).unwrap_or_else(||self.full_crop());
            self.detect.area=Some(c);
        }
        self.detect.area_visible= !self.detect.area_visible;
        self.mask_page.painting=false;self.mask_page.stroke_last=None;self.crop_page.drag=None;
    }

    pub(super) fn detection_search_region(&self) -> Option<[usize;4]> {
        let Some(c)=self.detect.area else{return self.editor_processing_region();};
        let [bx,by,bw,bh]=self.editor_processing_region().unwrap_or([0,0,self.videos[self.active].info.width as usize,self.videos[self.active].info.height as usize]);
        let x=(c.x.floor() as usize).max(bx);
        let y=(c.y.floor() as usize).max(by);
        let right=((c.x+c.w).ceil() as usize).min(bx+bw);
        let bottom=((c.y+c.h).ceil() as usize).min(by+bh);
        Some([x,y,right.saturating_sub(x),bottom.saturating_sub(y)])
    }

    pub(super) fn detection_track(&self)->RectPx {
        if self.inplace_mask() { let t=self.processors.timeline(self.page_viewport()); return RectPx{y:t.y+12.,h:4.,..t}; }
        let p=self.detection_panel_rect();RectPx{x:p.x+16.,y:p.y+45.,w:p.w-32.,h:12.}
    }

    fn detection_whole(&self)->RectPx {
        let p=self.detection_panel_rect();RectPx{x:p.x+p.w-184.,y:p.y+8.,w:88.,h:26.}
    }

    pub(super) fn detection_run(&self)->RectPx {
        let p=self.detection_panel_rect();RectPx{x:p.x+p.w-88.,y:p.y+8.,w:76.,h:26.}
    }

    pub(super) fn detection_area_button(&self)->RectPx {
        let p=self.detection_panel_rect();RectPx{x:p.x+p.w-132.,y:p.y+76.,w:120.,h:28.}
    }

    pub(super) fn detection_samples_track(&self)->RectPx {
        if self.inplace_mask() { let s=self.processors.side_rect(self.vp); return RectPx{x:s.x+16.,y:s.y+338.,w:(s.w-32.).max(1.),h:12.}; }
        let p=self.detection_panel_rect();RectPx{x:p.x+100.,y:p.y+84.,w:(p.w-254.).max(50.),h:12.}
    }

    pub(super) fn detection_sample_count(&self)->Option<usize> {
        [Some(8),Some(16),Some(32),Some(64),Some(128),Some(256),Some(512),None][self.detect.samples]
    }

    pub(super) fn set_detection_samples(&mut self,x:f32) {
        let r=self.detection_samples_track();
        let index=(((x-r.x)/r.w).clamp(0.,1.)*7.).round() as usize;
        if index!=self.detect.samples {self.detect.watermark_task=None;self.mask_page.status.clear();self.detect.samples=index;}
    }

    pub(super) fn toggle_detection_panel(&mut self) {
        self.detect.panel= !self.detect.panel;self.detect.result=None;self.detect.sensitivity_drag=false;
        if !self.detect.panel {self.detect.area_visible=false;self.crop_page.drag=None;}
    }

    pub(super) fn detection_press(&mut self,x:f32,y:f32)->bool {
        if !self.show_ui||!self.mask_mode||self.crop.is_some()||!self.detect.panel{return false;}
        let Some(range)=self.detect.range else{return false;};
        if self.inplace_mask() {
            // Only the frame slider and the two handles: the rest of the
            // transport still scrubs, and a run or a review locks the setup.
            if self.detect.watermark_task.is_some()||self.detect.result.is_some()||self.mask_page.leave_prompt.is_some() {return false;}
            let count=self.detection_samples_track();
            if contains(RectPx{x:count.x-6.,y:count.y-8.,w:count.w+12.,h:28.},x,y) {
                self.detect.samples_drag=true;self.set_detection_samples(x);return true;
            }
            let t=self.detection_track();let duration=self.videos[self.active].info.duration.max(0.001);
            let start=t.x+t.w*(range.start/duration) as f32;let end=t.x+t.w*(range.end/duration) as f32;
            let (near_start,near_end)=((x-start).abs()<=8.,(x-end).abs()<=8.);
            if y>=t.y-10.&&y<=t.y+t.h+12.&&(near_start||near_end) {
                self.mask_page.status.clear();self.detect.drag=Some(near_end&&(!near_start||(x-end).abs()<(x-start).abs()));self.playing=false;return true;
            }
            return false;
        }
        let duration=self.videos[self.active].info.duration;
        if contains(self.detection_whole(),x,y) {
            self.detect.watermark_task=None;self.mask_page.status.clear();self.detect.range=Some(crate::watermark::Range{start:0.,end:duration});return true;
        }
        if contains(self.detection_run(),x,y) {self.detect_watermark();return true;}
        if contains(self.detection_area_button(),x,y) {self.activate(Action::DetectionArea);return true;}
        let count=self.detection_samples_track();
        if contains(RectPx{x:count.x-6.,y:count.y-8.,w:count.w+12.,h:28.},x,y) {
            self.detect.samples_drag=true;self.set_detection_samples(x);return true;
        }
        let t=self.detection_track();
        let start=t.x+t.w*(range.start/duration) as f32;let end=t.x+t.w*(range.end/duration) as f32;
        if y>=t.y-8.&&y<=t.y+t.h+8. && x>=t.x-9.&&x<=t.x+t.w+9. {
            self.detect.watermark_task=None;self.mask_page.status.clear();self.detect.drag=Some((x-end).abs()<(x-start).abs());self.playing=false;return true;
        }
        contains(self.detection_panel_rect(),x,y)
    }

    pub(super) fn draw_detection_range(&self,items:&mut Vec<Item>) {
        if !self.mask_mode||self.crop.is_some()||!self.detect.panel||self.inplace_mask(){return;}
        let Some(range)=self.detect.range else{return;};
        let duration=self.videos[self.active].info.duration.max(0.001);let track=self.detection_track();let panel=self.detection_panel_rect();
        let x=|t:f64|track.x+track.w*(t/duration) as f32;
        let color=hex_color(0xff8800);
        items.push(Item::Clip(None));
        items.push(Item::Rect(RectItem{radius:8.,border_w:1.,border_color:WORKSPACE_RULE,..RectItem::new(panel,WORKSPACE_PANEL)}));
        items.push(Item::Rect(RectItem{radius:2.,..RectItem::new(track,hex_color(0x1a1a1a))}));
        items.push(Item::Rect(RectItem::new(RectPx{x:x(range.start),w:(x(range.end)-x(range.start)).max(1.),..track},hex_color(0x68421e))));
        // Markers are a visual summary; decoding uses the exact selected count.
        if let Ok(samples)=range.samples_count(duration,self.videos[self.active].info.fps,Some(self.detection_sample_count().unwrap_or(128).min(128))) {
            for t in samples.iter().step_by(samples.len().div_ceil(128).max(1)) {items.push(Item::Rect(RectItem::new(RectPx{x:x(*t)-0.5,y:track.y+4.,w:1.,h:4.},color)));}
        }
        for t in [range.start,range.end] {items.push(Item::Rect(RectItem{radius:2.,..RectItem::new(RectPx{x:x(t)-3.,y:track.y-2.,w:6.,h:16.},color)}));}
        let label=format!("{}–{}",fmt_time(range.start),fmt_time(range.end));
        ui_label(items,panel.x+16.,panel.y+21.,10.,WORKSPACE_TEXT,label,Align::Left,panel.w-212.);
        for (r,label,selected) in [(self.detection_whole(),"Whole clip",false),(self.detection_run(),if self.detect.watermark_task.is_some(){"Stop"}else{"Detect"},false),(self.detection_area_button(),"Detection area",self.detect.area_visible)] {
            items.push(Item::Rect(RectItem{radius:4.,border_w:1.,border_color:if selected{color}else{WORKSPACE_RULE},..RectItem::new(r,hex_color(0x171717))}));
            ui_label(items,r.x+r.w/2.,r.y+r.h/2.,10.,if selected{color}else{WORKSPACE_TEXT},label,Align::Center,r.w-8.);
        }
        let label=self.detection_sample_count().map_or("Frames · ∞".into(),|n|format!("Frames · {n}"));
        ui_label(items,panel.x+16.,panel.y+90.,10.,WORKSPACE_TEXT,label,Align::Left,82.);
        let t=self.detection_samples_track();
        items.push(Item::Rect(RectItem{radius:2.,..RectItem::new(t,hex_color(0x383838))}));
        for i in 0..8 {items.push(Item::Rect(RectItem::new(RectPx{x:t.x+t.w*i as f32/7.,y:t.y+3.,w:1.,h:6.},WORKSPACE_MUTED)));}
        items.push(Item::Rect(RectItem{radius:5.,..RectItem::new(RectPx{x:t.x+t.w*self.detect.samples as f32/7.-5.,y:t.y-3.,w:10.,h:18.},color)}));
    }

    pub(super) fn detect_watermark(&mut self) {
        self.detect.result=None;
        if self.detect.watermark_task.take().is_some() {
            self.mask_page.status="Watermark detection stopped".into();return;
        }
        if !self.ready() || !self.mask_mode || self.crop.is_some() {return;}
        self.playing=false;self.mouse_up();self.ensure_mask();self.detect.area_visible=false;
        let v=&self.videos[self.active];let mask=self.masks[self.active].as_ref().unwrap();
        match crate::watermark::Task::spawn(v.info.clone(),v.spatial_id,mask.id,mask.revision,self.detection_search_region(),self.detect.range.unwrap_or(crate::watermark::Range{start:0.,end:v.info.duration}),self.detect.area.is_some(),self.detection_sample_count(),self.inplace_mask()) {
            Ok(task)=>{self.mask_page.status=task.status();self.detect.watermark_task=Some(task);}
            Err(e)=>self.mask_page.status=e,
        }
    }

    pub(super) fn poll_watermark(&mut self) {
        let Some(task)=self.detect.watermark_task.as_ref() else{return;};
        if !self.watermark_matches(task.source,task.mask_id,task.revision) {
            self.detect.watermark_task=None;self.mask_page.status="Detection discarded because the mask changed".into();return;
        }
        match task.receiver.try_recv() {
            Ok(result)=>{
                let region = task.region;
                self.detect.watermark_task=None;
                match result {
                    Ok(proposal)=>self.apply_watermark(proposal, region),
                    Err(e)=>self.mask_page.status=format!("Detection failed: {e}"),
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) if task.expired() => {
                self.detect.watermark_task = None;
                self.mask_page.status = "Autodetect stalled. Try a shorter range.".into();
            }
            Err(std::sync::mpsc::TryRecvError::Empty)=>self.mask_page.status=task.status(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                self.detect.watermark_task=None;self.mask_page.status="Detection failed: worker stopped".into();
            }
        }
    }

    pub(super) fn detection_range_whole(&self) -> bool {
        let d = self.videos[self.active].info.duration;
        self.detect.range.is_none_or(|r| r.start <= 1e-6 && r.end >= d - 1e-6)
    }

    fn detection_summary(&self) -> String {
        let frames = self.detection_sample_count().map_or("all frames".into(), |n| format!("{n} frames"));
        let range = if self.detection_range_whole() { "whole clip".into() }
            else { let r = self.detect.range.unwrap(); format!("{}–{}", fmt_time(r.start), fmt_time(r.end)) };
        let area = match self.detect.area.and(self.detection_search_region()) { Some([_, _, w, h]) => format!("{w}×{h} area"), None => "whole frame".into() };
        format!("{frames} · {range} · {area}")
    }

    /// What the bar says beside its buttons, in which colour, and how far a
    /// running detection has read.
    pub(super) fn autodetect_bar_text(&self, room: f32) -> (String, [f32; 4], Option<f32>) {
        if let Some(task) = &self.detect.watermark_task {
            let (n, total) = task.progress_counts();
            return (task.status(), WORKSPACE_TEXT, Some(n as f32 / total.max(1) as f32));
        }
        match &self.detect.result {
            Some(Detection::Proposal(review)) => {
                let text = if review.added == 0 {
                    "No new pixels".into()
                } else if room >= 150. {
                    let percent = review.added as f32 * 100. / review.preview.pixels.len() as f32;
                    format!("{} px to add · {percent:.2}%", review.added)
                } else {
                    format!("{} px to add", review.added)
                };
                let text = if review.barely_changes && room >= 280. {
                    format!("{text} · Little motion")
                } else {
                    text
                };
                (text, hex_color(0xff9d3a), None)
            }
            Some(Detection::Nothing(why)) => (why.clone(), WARNING, None),
            None if !self.mask_page.status.is_empty() => (self.mask_page.status.clone(), WORKSPACE_TEXT, None),
            None => (format!("Autodetect · {}", self.detection_summary()), WORKSPACE_TEXT, None),
        }
    }

    fn has_detection_sensitivity(&self) -> bool {
        matches!(&self.detect.result, Some(Detection::Proposal(review))
            if review.evidence.as_ref().is_some_and(|evidence| !evidence.is_empty()))
    }

    pub(super) fn autodetect_compact(&self, width: f32) -> bool {
        width < if self.has_detection_sensitivity() { 560. } else { DETECT_REVIEW_WIDE_W }
    }

    pub(super) fn autodetect_sensitivity_track(&self, controls: &[Control]) -> Option<RectPx> {
        if !self.has_detection_sensitivity() {
            return None;
        }
        let shrink = controls.iter().find(|c| matches!(c.action, Action::DetectOffset(-1)))?;
        let bar = self.processors.tool_bar(self.page_viewport()).content();
        let x = bar.x + 6.;
        Some(RectPx { x, y: bar.y + 18., w: (shrink.r.x - x - 12.).clamp(1., 172.), h: 4. })
    }

    pub(super) fn set_detection_sensitivity(&mut self, x: f32) {
        let Some(track) = self.autodetect_sensitivity_track(&self.embedded_editor_controls()) else { return; };
        let level = (((x - track.x) / track.w).clamp(0., 1.) * f32::from(crate::watermark::MAX_SENSITIVITY)).round() as u8;
        if let Some(Detection::Proposal(review)) = &mut self.detect.result
            && level != review.sensitivity
            && let Some(evidence) = &review.evidence
        {
            let mask = self.masks[self.active].as_ref().unwrap();
            review.sensitivity = level;
            review.original = evidence.select([mask.width as usize, mask.height as usize], level);
            review.refresh(mask);
            self.mask_page.status = if review.weak && review.added == 0 && level < crate::watermark::MAX_SENSITIVITY {
                "Weak candidates · raise sensitivity".into()
            } else {
                String::new()
            };
        }
    }

    pub(super) fn autodetect_controls(&self) -> Vec<Control> {
        let bar = self.processors.tool_bar(self.page_viewport());
        let mut out = Vec::new();
        // The bar: one decision per state, primary at the right end.
        let content = bar.content();
        let side = self.processors.side_rect(self.vp);
        let compact_actions = self.has_detection_sensitivity() && content.w < 390. && side.w > 0.;
        let mut x = content.x + content.w;
        let trailing = |out: &mut Vec<Control>, x: &mut f32, label: &str, w: f32, action: Action| {
            *x -= w; out.push(Control::new(bar.control(*x, w), label, false, action)); *x -= ButtonBar::GAP;
        };
        if self.detect.watermark_task.is_some() { trailing(&mut out, &mut x, "Stop", 64., Action::DetectRun); }
        else { match &self.detect.result {
            Some(Detection::Proposal(_)) => {
                let compact = self.autodetect_compact(content.w);
                let (add, retry, discard, step, value) = if compact {
                    (86., 42., 50., 24., 40.)
                } else {
                    (108., 88., 72., 28., 72.)
                };
                trailing(&mut out, &mut x, "Add to mask", add, Action::DetectAccept);
                if !compact_actions {
                    trailing(&mut out, &mut x, if compact { "Retry" } else { "Run again" }, retry, Action::DetectRun);
                    trailing(&mut out, &mut x, "Discard", discard, Action::DetectDiscard);
                }
                trailing(&mut out, &mut x, "+", step, Action::DetectOffset(1));
                x -= value + ButtonBar::GAP;
                trailing(&mut out, &mut x, "−", step, Action::DetectOffset(-1));
            }
            Some(Detection::Nothing(_)) => {
                // Each one widens the search by a single setting and runs.
                trailing(&mut out, &mut x, "Back", 56., Action::DetectDiscard);
                if self.detect.area.is_some() { trailing(&mut out, &mut x, "Whole frame", 100., Action::DetectRetry(2)); }
                if !self.detection_range_whole() { trailing(&mut out, &mut x, "Whole clip", 92., Action::DetectRetry(1)); }
                if self.detect.samples < 7 { trailing(&mut out, &mut x, "More frames", 100., Action::DetectRetry(0)); }
            }
            None => trailing(&mut out, &mut x, "Detect", 84., Action::DetectRun),
        } }
        // The column: back to the brush, then where and which part.
        let s = side;
        let (cx, w) = (s.x + 16., (s.w - 32.).max(1.));
        let half = |y: f32, i: usize| RectPx { x: cx + i as f32 * ((w - 4.) / 2. + 4.), y: s.y + y, w: (w - 4.) / 2., h: 26. };
        out.push(Control::new(RectPx { x: cx, y: s.y + 12., w: 72., h: 26. }, "‹ Brush", false, Action::Autodetect));
        if compact_actions {
            out.push(Control::new(half(130., 0), "Discard", false, Action::DetectDiscard));
            out.push(Control::new(half(130., 1), "Run again", false, Action::DetectRun));
        }
        let idle = self.detect.watermark_task.is_none() && self.detect.result.is_none();
        if idle {
            out.push(Control::new(half(130., 0), "Whole frame", self.detect.area.is_none(), Action::DetectWhere(false)));
            out.push(Control::new(half(130., 1), "Draw area", self.detect.area.is_some(), Action::DetectWhere(true)));
            let v = &self.videos[self.active].info;
            let near = crate::watermark::Range::near(self.t, v.duration);
            let is_near = self.detect.range.is_some_and(|r| (r.start - near.start).abs() < 1e-6 && (r.end - near.end).abs() < 1e-6);
            out.push(Control::new(half(224., 0), "Near playhead", is_near && !self.detection_range_whole(), Action::DetectRange(0)));
            out.push(Control::new(half(224., 1), "Whole clip", self.detection_range_whole(), Action::DetectRange(1)));
        }
        out
    }

    pub(super) fn draw_autodetect_setup(&self, items: &mut Vec<Item>) {
        let s = self.processors.side_rect(self.vp);
        if s.w > 0. {
            items.push(Item::Clip(None));
            items.push(Item::Rect(RectItem::new(s, WORKSPACE_PANEL)));
            items.push(Item::Clip(Some(s)));
            let (x, w) = (s.x + 16., (s.w - 32.).max(1.));
            let idle = self.detect.watermark_task.is_none() && self.detect.result.is_none();
            let ink = if idle { WORKSPACE_TEXT } else { WORKSPACE_MUTED };
            let line = |items: &mut Vec<Item>, y: f32, px: f32, color: [f32; 4], t: &str| ui_label(items, x, s.y + y, px, color, t, Align::Left, w);
            line(items, 62., 13., WORKSPACE_TEXT, "Autodetect");
            line(items, 81., 10., WORKSPACE_MUTED, "Finds pixels that stay still while");
            line(items, 95., 10., WORKSPACE_MUTED, "the picture changes.");
            let compact_review = self.has_detection_sensitivity() && self.processors.tool_bar(self.page_viewport()).content().w < 390.;
            line(items, 118., 10., WORKSPACE_MUTED, if compact_review { "REVIEW" } else { "1 · WHERE TO LOOK" });
            if !compact_review {
                match self.detect.area.and(self.detection_search_region()) {
                    Some([_, _, aw, ah]) => { line(items, 172., 10., WORKSPACE_MUTED, &format!("{aw} × {ah} px. Drag the box on the")); line(items, 186., 10., WORKSPACE_MUTED, "picture to adjust."); }
                    None => { line(items, 172., 10., WORKSPACE_MUTED, "Slowest, and a few stray pixels are"); line(items, 186., 10., WORKSPACE_MUTED, "possible. Draw an area to limit it."); }
                }
            }
            line(items, 212., 10., WORKSPACE_MUTED, "2 · WHICH PART OF THE CLIP");
            let d = self.videos[self.active].info.duration;
            let r = self.detect.range.unwrap_or(crate::watermark::Range { start: 0., end: d });
            line(items, 266., 10., ink, &format!("{} – {}", fmt_time(r.start), fmt_time(r.end)));
            line(items, 280., 10., WORKSPACE_MUTED, "Drag the orange handles on the transport.");
            line(items, 306., 10., WORKSPACE_MUTED, "3 · HOW MANY FRAMES");
            line(items, 324., 11., ink, "Frames");
            ui_label(items, x + w, s.y + 324., 11., ink, self.detection_sample_count().map_or("All".into(), |n| n.to_string()), Align::Right, 60.);
            let t = self.detection_samples_track();
            items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(RectPx { y: t.y + 4., h: 4., ..t }, hex_color(0x383838)) }));
            for (i, label) in ["8", "16", "32", "64", "128", "256", "512", "All"].into_iter().enumerate() {
                let tx = t.x + t.w * i as f32 / 7.;
                items.push(Item::Rect(RectItem::new(RectPx { x: tx - 0.5, y: t.y + 1., w: 1., h: 10. }, WORKSPACE_MUTED)));
                let align = if i == 0 { Align::Left } else if i == 7 { Align::Right } else { Align::Center };
                ui_label(items, tx, t.y + 24., 9., if i == self.detect.samples { WORKSPACE_TEXT } else { WORKSPACE_MUTED }, label, align, 30.);
            }
            items.push(Item::Rect(RectItem { radius: 5., ..RectItem::new(RectPx { x: t.x + t.w * self.detect.samples as f32 / 7. - 5., y: t.y - 3., w: 10., h: 18. },
                if idle { DETECT_ORANGE } else { WORKSPACE_MUTED }) }));
            line(items, 384., 10., WORKSPACE_MUTED, "More frames find fainter marks and");
            line(items, 398., 10., WORKSPACE_MUTED, "take longer. All reads every frame.");
            let plate = RectPx { x, y: s.y + 420., w, h: 46. };
            items.push(Item::Rect(RectItem { radius: 6., ..RectItem::new(plate, hex_color(0x0b1926)) }));
            ui_label(items, plate.x + 10., plate.y + 15., 10., hex_color(0xb9d9f5), "Will read", Align::Left, w - 20.);
            ui_label(items, plate.x + 10., plate.y + 31., 11., WORKSPACE_TEXT, self.detection_summary(), Align::Left, w - 20.);
            for c in self.autodetect_controls() {
                if !contains(s, c.r.x, c.r.y) { continue; }
                c.draw(items, self.cursor_inside && contains(c.r, self.cursor.0, self.cursor.1), false);
            }
            items.push(Item::Clip(None));
        }
        // The range lives on the real transport: a band, the frames that will
        // be read as ticks, and a handle at each end.
        if let Some(range) = self.detect.range {
            let v = &self.videos[self.active].info;
            let track = self.detection_track();
            let at = |t: f64| track.x + track.w * (t / v.duration.max(0.001)) as f32;
            items.push(Item::Rect(RectItem { radius: 1.5, ..RectItem::new(RectPx { x: at(range.start), y: track.y + 7., w: (at(range.end) - at(range.start)).max(1.), h: 3. }, hex_color(0x68421e)) }));
            if let Ok(samples) = range.samples_count(v.duration, v.fps, Some(self.detection_sample_count().unwrap_or(128).min(128))) {
                for t in samples.iter().step_by(samples.len().div_ceil(128).max(1)) {
                    items.push(Item::Rect(RectItem::new(RectPx { x: at(*t) - 0.5, y: track.y + 11., w: 1., h: 4. }, DETECT_ORANGE)));
                }
            }
            for t in [range.start, range.end] {
                items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(RectPx { x: at(t) - 3., y: track.y - 6., w: 6., h: 16. }, DETECT_ORANGE) }));
            }
        }
        items.push(Item::Rect(RectItem::new(self.processors.rail_rect(self.page_viewport()), [0., 0., 0., 0.78])));
    }

    /// A reviewed detection joins the mask as one undo step.
    pub(super) fn merge_detection(&mut self, pixels: impl IntoIterator<Item = u8>, added: usize, samples: usize) {
        let mask = self.masks[self.active].as_mut().unwrap();
        let previous = mask.pixels.clone();
        let dst = std::sync::Arc::make_mut(&mut mask.pixels);
        for (dst, src) in dst.iter_mut().zip(pixels) { if src != 0 { *dst = 255; } }
        mask.revision += 1;
        self.record_mask(previous);
        self.mask_page.status = format!("Added {added} pixels from {samples} nearby frames · inspect mask, ⌘Z to undo");
    }
}
