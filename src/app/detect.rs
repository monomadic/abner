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
    /// The last run found nothing: said in the column and on the bar, while
    /// the setup stays open for another try.
    pub(super) miss: Option<String>,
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
            miss: None,
            watermark_task: None,
        }
    }
}

/// An in-place detection's outcome, waiting on the user.
pub(super) enum Detection {
    Proposal(DetectionReview),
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
        if self.inplace_mask() { return self.auto_layout().frames_track; }
        let p=self.detection_panel_rect();RectPx{x:p.x+100.,y:p.y+84.,w:(p.w-254.).max(50.),h:12.}
    }

    pub(super) fn detection_sample_count(&self)->Option<usize> {
        [Some(8),Some(16),Some(32),Some(64),Some(128),Some(256),Some(512),None][self.detect.samples]
    }

    pub(super) fn set_detection_samples(&mut self,x:f32) {
        let r=self.detection_samples_track();
        let index=(((x-r.x)/r.w).clamp(0.,1.)*7.).round() as usize;
        if index!=self.detect.samples {self.detect.watermark_task=None;self.mask_page.status.clear();self.detect.miss=None;self.detect.samples=index;}
    }

    pub(super) fn toggle_detection_panel(&mut self) {
        self.detect.panel= !self.detect.panel;self.detect.result=None;self.detect.miss=None;self.detect.sensitivity_drag=false;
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
                self.mask_page.status.clear();self.detect.miss=None;self.detect.drag=Some(near_end&&(!near_start||(x-end).abs()<(x-start).abs()));self.playing=false;return true;
            }
            return false;
        }
        let duration=self.videos[self.active].info.duration;
        if contains(self.detection_whole(),x,y) {
            self.detect.watermark_task=None;self.mask_page.status.clear();self.detect.miss=None;self.detect.range=Some(crate::watermark::Range{start:0.,end:duration});return true;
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
            self.detect.watermark_task=None;self.mask_page.status.clear();self.detect.miss=None;self.detect.drag=Some((x-end).abs()<(x-start).abs());self.playing=false;return true;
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

    /// What to change for another try, from the settings that can widen.
    pub(super) fn detection_hint(&self) -> String {
        let mut ways = Vec::new();
        if self.detect.samples < 7 { ways.push("more frames"); }
        if !self.detection_range_whole() { ways.push("the entire clip"); }
        if self.detect.area.is_some() { ways.push("a larger area"); }
        match ways.as_slice() {
            [] => "Try another clip range or paint it in Manual.".into(),
            [one] => format!("Try {one}."),
            [rest @ .., last] => format!("Try {} or {last}.", rest.join(", ")),
        }
    }

    pub(super) fn detect_watermark(&mut self) {
        self.detect.result=None;self.detect.miss=None;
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
            None if let Some(miss) = &self.detect.miss => (miss.clone(), WARNING, None),
            None if !self.mask_page.status.is_empty() => (self.mask_page.status.clone(), WORKSPACE_TEXT, None),
            None => (format!("Autodetect · {}", self.detection_summary()), WORKSPACE_TEXT, None),
        }
    }

    fn has_detection_sensitivity(&self) -> bool {
        matches!(&self.detect.result, Some(Detection::Proposal(review))
            if review.evidence.as_ref().is_some_and(|evidence| !evidence.is_empty()))
    }

    /// The review's room on the bar is narrow: shorter buttons and labels.
    pub(super) fn autodetect_compact(&self, room: f32) -> bool {
        room < if self.has_detection_sensitivity() { 400. } else { DETECT_REVIEW_WIDE_W }
    }

    pub(super) fn autodetect_sensitivity_track(&self, controls: &[Control]) -> Option<RectPx> {
        if !self.has_detection_sensitivity() {
            return None;
        }
        let shrink = controls.iter().find(|c| matches!(c.action, Action::DetectOffset(-1)))?;
        let bar = self.processors.tool_bar(self.page_viewport()).content();
        let x = self.autodetect_lead(controls) + 6.;
        // Too short to aim at: the edge offset alone stays.
        let w = (shrink.r.x - x - 12.).min(172.);
        (w >= 48.).then_some(RectPx { x, y: bar.y + 18., w, h: 4. })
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

    /// Where Automatic's part of the bar starts: after Undo, Redo and Reset.
    fn autodetect_lead(&self, controls: &[Control]) -> f32 {
        controls.iter().filter(|c| matches!(c.action, Action::UndoMask | Action::RedoMask | Action::ResetEdit))
            .map(|c| c.r.x + c.r.w + ButtonBar::GROUP_GAP).fold(0., f32::max)
    }

    /// The bar's room between the leading buttons and Discard.
    pub(super) fn autodetect_room(&self, controls: &[Control]) -> f32 {
        let start = self.autodetect_lead(controls);
        let end = controls.iter().find(|c| matches!(c.action, Action::CancelEdit)).map_or(start, |c| c.r.x - ButtonBar::GROUP_GAP);
        end - start
    }

    /// Automatic's part of the shared bar, between Reset (`start`) and
    /// Discard (`end`): a review's edge offset, right-aligned. Detect, Stop
    /// and the review's Discard / Add to mask are the column's; only when
    /// the column is slid away do Detect, Stop and Add to mask come here.
    pub(super) fn autodetect_controls(&self, start: f32, end: f32) -> Vec<Control> {
        let bar = self.processors.tool_bar(self.page_viewport());
        let mut out = Vec::new();
        let on_bar = !self.autodetect_in_column();
        let mut x = end;
        let trailing = |out: &mut Vec<Control>, x: &mut f32, label: &str, w: f32, action: Action| {
            *x -= w; out.push(Control::new(bar.control(*x, w), label, false, action)); *x -= ButtonBar::GAP;
        };
        if self.detect.watermark_task.is_some() {
            if on_bar { trailing(&mut out, &mut x, "Stop", 64., Action::DetectRun); }
        } else { match &self.detect.result {
            Some(Detection::Proposal(_)) => {
                let compact = self.autodetect_compact(end - start);
                let (add, step, value) = if compact { (86., 22., 36.) } else { (108., 28., 72.) };
                if on_bar {
                    trailing(&mut out, &mut x, "Add to mask", add, Action::DetectAccept);
                    x -= ButtonBar::GROUP_GAP - ButtonBar::GAP;
                }
                // The edge offset only where it fits whole.
                if x - (2. * step + value + 2. * ButtonBar::GAP) < start { return out; }
                trailing(&mut out, &mut x, "+", step, Action::DetectOffset(1));
                x -= value + ButtonBar::GAP;
                trailing(&mut out, &mut x, "−", step, Action::DetectOffset(-1));
            }
            None => if on_bar { trailing(&mut out, &mut x, "Detect", 84., Action::DetectRun); },
        } }
        out
    }

    /// Detect, Stop, Discard and Add to mask live in the settings column
    /// while it is on screen.
    pub(super) fn autodetect_in_column(&self) -> bool {
        let s = self.processors.side_rect(self.vp);
        s.w > 0. && s.x < self.vp.0 - 0.5
    }

    pub(super) fn draw_detection_transport(&self, items: &mut Vec<Item>) {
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
