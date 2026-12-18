//! Save and Export review (Abner v2 1337:1378). Choices stay local until confirmation.
use super::*;
use crate::{dropdown::Dropdown, export_page::Container};
use std::path::PathBuf;
#[derive(Clone, Copy, PartialEq, Debug)]
enum Method {
    Place,
    Direct,
    Indirect,
    Encode,
}
use Method::*;
const METHODS: [Method; 4] = [Place, Direct, Indirect, Encode];

#[derive(Clone, Copy, PartialEq)]
enum SnapTo {
    Nearest,
    Earlier,
    Later,
}
impl SnapTo {
    fn label(self) -> &'static str {
        match self {
            Self::Nearest => "Nearest keyframe",
            Self::Earlier => "Previous keyframe",
            Self::Later => "Next keyframe",
        }
    }
}

struct Alignment {
    mode: SnapTo,
    ranges: Vec<(f64, f64)>,
    shifts: usize,
    max: f64,
}
fn align(keeps: &[(f64, f64)], keys: &[f64], duration: f64, mode: SnapTo) -> Option<Alignment> {
    let mut result = Alignment {
        mode,
        ranges: vec![],
        shifts: 0,
        max: 0.,
    };
    let mut snap = |t: f64| {
        if t <= 0.001 || t >= duration - 0.001 {
            return t;
        }
        let i = keys.partition_point(|k| *k < t);
        let l = i.checked_sub(1).map_or(0., |j| keys[j]);
        let r = keys.get(i).copied().unwrap_or(duration);
        let v = if (t - r).abs() < 0.0001 {
            r
        } else if (t - l).abs() < 0.0001 {
            l
        } else {
            match mode {
                SnapTo::Earlier => l,
                SnapTo::Later => r,
                SnapTo::Nearest => {
                    if t - l <= r - t {
                        l
                    } else {
                        r
                    }
                }
            }
        };
        if (v - t).abs() > 0.0001 {
            result.shifts += 1;
            result.max = result.max.max((v - t).abs());
        }
        v
    };
    for &(a, b) in keeps {
        let (a, b) = (snap(a), snap(b));
        // Never silently discard a short kept interval or restore a removed one.
        if a >= b || result.ranges.last().is_some_and(|&(_, end)| end >= a) {
            return None;
        }
        result.ranges.push((a, b));
    }
    (!result.ranges.is_empty()).then_some(result)
}
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Intent {
    InPlace,
    Save,
    Copy,
    Export,
}

pub(super) struct Dialog {
    copy: bool,
    verbatim: bool,
    segments: bool,
    waiting: bool,
    intent: Intent,
    source: VideoInfo,
    save: bool,
    method: Method,
    available: [bool; 4],
    keeps: Vec<(f64, f64)>,
    aligned: Option<Alignment>,
    alternatives: Vec<Alignment>,
    gops: usize,
    check: Option<Job<usize>>,
    metadata: bool,
    atomic: bool,
    permanent: bool,
    can_remove: bool,
    pub(super) name: String,
    dir: PathBuf,
    pub(super) editing: bool,
    pub(super) cursor: crate::text_edit::Cursor,
    tracks: bool,
    container: Container,
    prores: bool,
    rate: u32,
    menu: Option<Dropdown<usize>>,
    error: String,
    pointer: Option<(f32, f32)>,
}
impl App {
    pub(super) fn review_write(&mut self, intent: Intent) {
        let save = intent != Intent::Export;
        let copy = intent == Intent::Copy;
        let place = intent == Intent::InPlace;
        if !self.ready() || self.write_dialog.is_some() || !self.export_page.finish_filename() {
            return;
        }
        let info = self.videos[self.active].info.clone();
        self.export_page.reset_source(&info);
        let cut = self.cut.as_ref().filter(|_| self.cut_video == self.active);
        let segments = cut.is_some_and(Cut::has_segment_pipelines);
        let waiting = cut.is_some_and(Cut::scanning);
        let keeps = cut
            .map(Cut::keeps)
            .unwrap_or_else(|| vec![(0., info.duration)]);
        if keeps.is_empty() {
            self.alert("There are no kept frames to write.".into());
            return;
        }
        let trimmed = cut.is_some_and(|c| !c.cuts().is_empty());
        let indexed = cut.is_some_and(|c| !c.scanning() && !c.keys.is_empty());
        let mut alternatives = Vec::new();
        if !trimmed || indexed {
            for mode in [SnapTo::Nearest, SnapTo::Earlier, SnapTo::Later] {
                if let Some(a) = align(
                    &keeps,
                    cut.map_or(&[][..], |c| &c.keys),
                    info.duration,
                    mode,
                ) && !alternatives
                    .iter()
                    .any(|other: &Alignment| other.ranges == a.ranges)
                {
                    alternatives.push(a);
                }
            }
        }
        let aligned = (!alternatives.is_empty()).then(|| alternatives.remove(0));
        let can_remove = trimmed
            && aligned.as_ref().is_some_and(|a| a.shifts == 0)
            && self.crop_schedule().is_empty();
        let metadata = self.can_save_in_place()
            && self.export_page.crop.is_none()
            && !cut.is_some_and(|c| c.chapters_edited);
        let meta_copy = metadata && (save && !copy || !self.crop_schedule().is_empty());
        let container = if segments {
            Container::Mov
        } else if meta_copy || copy {
            match info
                .path
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase()
                .as_str()
            {
                "mkv" => Container::Mkv,
                "mov" => Container::Mov,
                _ => Container::Mp4,
            }
        } else {
            self.export_page.container
        };
        let verbatim = copy
            && !trimmed
            && !segments
            && !cut.is_some_and(|c| c.chapters_edited)
            && self.crop_schedule().is_empty()
            && !self.processors.modifies_video()
            && self.export_page.crop.is_none();
        let path = if segments || copy && !meta_copy {
            let mut base = info.path.clone();
            if !verbatim {
                base.set_extension(container.extension());
            }
            match crate::media_io::next_output_path(&base, if verbatim { "copy" } else { "render" })
            {
                Ok(p) => p,
                Err(e) => {
                    self.alert(e.to_string());
                    return;
                }
            }
        } else if meta_copy {
            match crate::media_io::next_save_path(&info.path) {
                Ok(p) => p,
                Err(e) => {
                    self.alert(e.to_string());
                    return;
                }
            }
        } else {
            self.export_page.review_path(&info.path)
        };
        let packets = !segments
            && container != Container::Webp
            && info.codec != "webp"
            && !self.processors.modifies_video()
            && self.crop_schedule().is_empty()
            && self.export_page.crop.is_none();
        let check = if packets
            && trimmed
            && indexed
            && matches!(info.codec.as_str(), "h264" | "hevc")
            && !can_remove
        {
            let path = info.path.clone();
            let ranges = keeps.clone();
            Some(Job::spawn(&self.wake, move |_| {
                crate::media_io::indirect_gops(&path, &ranges).unwrap_or(0)
            }))
        } else {
            None
        };
        let direct = verbatim || meta_copy || packets && aligned.is_some();
        let method = if place && metadata {
            Place
        } else if direct && (save || !self.export_page.open || self.export_page.lossless) {
            Direct
        } else {
            Encode
        };
        self.mouse_up();
        self.playing = false;
        self.write_dialog = Some(Dialog {
            source: info,
            copy,
            verbatim,
            segments,
            waiting,
            intent,
            method,
            available: [metadata, direct, false, true],
            save,
            keeps,
            aligned,
            alternatives,
            gops: 0,
            check,
            metadata: meta_copy,
            can_remove,
            atomic: true,
            permanent: false,
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            dir: path.parent().map(PathBuf::from).unwrap_or_default(),
            editing: false,
            cursor: Default::default(),
            tracks: true,
            container,
            prores: segments || self.export_page.prores && container != Container::Mp4,
            rate: self.export_page.bitrate_mbps,
            menu: None,
            error: String::new(),
            pointer: None,
        });
    }
    pub(super) fn write_motion(&mut self, x: f32, y: f32) {
        let Some(d) = &mut self.write_dialog else {
            return;
        };
        let l = Layout::new(self.vp);
        d.pointer = Some((x, y));
        if let Some(menu) = &mut d.menu {
            if let Some(row) = menu.row_at(menu.bounds(l.field(menu.target), self.vp), x, y) {
                menu.focus = row;
            }
        } else if d.editing {
            d.cursor.drag(x - l.field(0).x - 9.);
        }
    }

    pub(super) fn poll_write_dialog(&mut self) {
        if self.write_dialog.as_ref().is_some_and(|d| d.waiting)
            && self.cut.as_ref().is_some_and(|c| !c.scanning())
        {
            let old = self.write_dialog.take().unwrap();
            self.review_write(old.intent);
            if let Some(d) = &mut self.write_dialog {
                if d.available[old.method as usize] {
                    d.method = old.method;
                }
                d.atomic = old.atomic;
                d.container = old.container;
                d.name = old.name;
                d.dir = old.dir;
                d.tracks = old.tracks;
                d.editing = old.editing;
                d.cursor = old.cursor;
                d.prores = old.prores;
                d.rate = old.rate;
            }
        }
        if let Some(d) = &mut self.write_dialog
            && let Some(ok) = job::take(&mut d.check)
        {
            d.gops = ok.unwrap_or(0);
            d.available[Indirect as usize] = d.gops > 0;
        }
    }
    fn submit_write(&mut self, mut d: Dialog) {
        if !self.ready() || self.videos[self.active].info.path != d.source.path {
            return;
        }
        if d.method == Place {
            if self.can_save_in_place() {
                self.cmds.push(Cmd::ConfirmSaveInPlace(
                    d.source.path,
                    crate::media_io::Replacement {
                        remove: d.permanent,
                        atomic: d.atomic,
                    },
                ));
            }
            return;
        }
        if d.name.trim().is_empty()
            || d.name.contains(['/', ':', '\0'])
            || matches!(d.name.as_str(), "." | "..")
        {
            d.error = "Enter a valid file name".into();
            self.write_dialog = Some(d);
            return;
        }
        let mut dest = d.dir.join(&d.name);
        let metadata = d.method == Direct && d.metadata;
        let verbatim = d.verbatim && d.tracks && d.method == Direct;
        let ext = if metadata || verbatim {
            d.source
                .path
                .extension()
                .unwrap_or_default()
                .to_str()
                .unwrap_or("")
        } else {
            d.container.extension()
        };
        if !dest
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            dest.set_extension(ext);
        }
        if dest.exists() {
            d.error = "File exists. Choose another name.".into();
            self.write_dialog = Some(d);
            return;
        }
        if self.source_copy.is_some() && (d.segments || metadata || d.copy && d.method != Encode) {
            d.error = "Another save is still running.".into();
            self.write_dialog = Some(d);
            return;
        }
        if d.segments {
            self.save_segments(dest);
            return;
        }
        if verbatim {
            self.notify("Saving copy…".into());
            self.source_copy = Some(Job::spawn(&self.wake, move |_| {
                crate::media_io::write_new_export(&dest, |stage| {
                    std::fs::copy(&d.source.path, stage)?;
                    Ok(())
                })
                .map(|_| Cmd::OpenCopiedSource(dest))
                .map_err(|e| format!("{e:#}"))
            }));
            return;
        }
        if metadata {
            self.write_metadata_edit(MetadataTarget::Copy(dest));
            return;
        }
        if (!d.copy || d.method == Encode)
            && let Err(e) = self.export_page.set_destination(dest.clone())
        {
            d.error = e;
            self.write_dialog = Some(d);
            return;
        }
        let cut = self.cut.as_ref().filter(|_| self.active == self.cut_video);
        let chapters = cut
            .filter(|c| c.chapters_edited || !c.scanning())
            .map(|c| c.chapters.clone());
        if d.method == Encode {
            self.select_workspace_mode(WorkspacePage::Export);
            self.export_page.lossless = false;
            self.export_page.prores = d.prores;
            self.export_page.bitrate_mbps = d.rate;
            self.start_pipeline_export();
            return;
        }
        let (keeps, snap) = if d.method == Direct {
            (d.aligned.unwrap().ranges, Snap::Keyframe)
        } else {
            (d.keeps, Snap::Frame)
        };
        let op = Operation::Cut {
            keeps,
            snap,
            chapters,
            video_only: !d.tracks,
        };
        if d.copy {
            match Recipe::new(&d.source.path, &dest, op).and_then(Recipe::prepare) {
                Ok(job) => {
                    let warnings = self.movie_warnings.0.clone();
                    self.notify("Saving cut…".into());
                    self.source_copy = Some(Job::spawn(&self.wake, move |cancel| {
                        job.run(cancel.flag(), &warnings)
                            .map(Cmd::OpenExportAsSource)
                            .map_err(|e| format!("{e:#}"))
                    }));
                }
                Err(e) => self.alert(format!("Cannot save cut: {e:#}")),
            }
            return;
        }
        self.select_workspace_mode(WorkspacePage::Export);
        let (registry, _) = self.processors.export_setup();
        if let Err(e) = Recipe::new(&d.source.path, &dest, op)
            .and_then(|r| self.export_page.enqueue(d.source, r, registry, None))
        {
            self.alert(format!("Cannot queue copy: {e:#}"));
        }
    }
    pub(super) fn write_key(&mut self, k: Key) {
        let Some(mut d) = self.write_dialog.take() else {
            return;
        };
        if let Some(mut menu) = d.menu.take() {
            match k {
                Key::Up | Key::Down => {
                    menu.step(k == Key::Down);
                    d.menu = Some(menu)
                }
                Key::Enter => d.choose(menu.target, menu.focus),
                Key::Escape => {}
                _ => d.menu = Some(menu),
            }
        } else if d.editing && matches!(k, Key::Enter | Key::Escape | Key::Tab) {
            d.editing = false
        } else {
            match k {
                Key::Escape => return,
                Key::Enter => {
                    self.submit_write(d);
                    return;
                }
                Key::Left | Key::Right if !d.editing => {
                    let dir = if k == Key::Left { -1 } else { 1 };
                    let mut i = d.method as i32 + dir;
                    while (0..4).contains(&i) {
                        if d.available[i as usize] {
                            d.method = METHODS[i as usize];
                            break;
                        }
                        i += dir
                    }
                }
                _ => {}
            }
        }
        self.write_dialog = Some(d);
    }
    pub(super) fn write_click(&mut self, x: f32, y: f32) {
        let Some(mut d) = self.write_dialog.take() else {
            return;
        };
        let l = Layout::new(self.vp);
        let hit = |r| contains(r, x, y);
        d.editing = false;
        d.error.clear();
        if let Some(menu) = d.menu.take() {
            if let Some(i) = menu.row_at(menu.bounds(l.field(menu.target), self.vp), x, y) {
                d.choose(menu.target, i)
            }
        } else if hit(l.cancel()) {
            return;
        } else if hit(l.ok()) {
            self.submit_write(d);
            return;
        } else if let Some(i) = (0..4).find(|&i| hit(l.segment(i))) {
            if d.available[i] {
                d.method = METHODS[i]
            }
        } else if d.method == Place {
            if hit(l.field(1)) {
                d.atomic = !d.atomic;
            }
            if d.can_remove && hit(l.field(2)) {
                d.permanent = !d.permanent
            }
        } else if hit(l.field(0)) {
            d.editing = true;
            d.cursor.press(x - l.field(0).x - 9.)
        } else if hit(l.field(1)) {
            if let Some(dir) = crate::open::export_directory(Some(&d.dir)) {
                d.dir = dir
            }
        } else if d.method != Encode && hit(l.field(3)) && !(d.method == Direct && d.metadata) {
            d.tracks = !d.tracks
        } else if d.method == Encode || d.method == Direct {
            for row in 2..4 {
                if hit(l.field(row)) {
                    let labels = d.options(row);
                    if labels.len() > 1 {
                        let selected = labels.iter().position(|v| *v == d.value(row));
                        d.menu = Some(Dropdown::new(row, labels, selected));
                    }
                }
            }
        }
        self.write_dialog = Some(d)
    }
}
struct Layout(f32, f32);
impl Layout {
    fn new(vp: (f32, f32)) -> Self {
        Self(((vp.0 - 520.) / 2.).round(), ((vp.1 - 420.) / 2.).round())
    }
    fn r(&self, x: f32, y: f32, w: f32, h: f32) -> RectPx {
        RectPx {
            x: self.0 + x,
            y: self.1 + y,
            w,
            h,
        }
    }
    fn field(&self, i: usize) -> RectPx {
        self.r(148., 192. + 38. * i as f32, 352., 26.)
    }
    fn segment(&self, i: usize) -> RectPx {
        self.r(22. + 119. * i as f32, 67., 118., 48.)
    }
    fn cancel(&self) -> RectPx {
        self.r(310., 371., 92., 32.)
    }
    fn ok(&self) -> RectPx {
        self.r(408., 371., 92., 32.)
    }
}
impl Dialog {
    fn options(&self, row: usize) -> Vec<String> {
        if self.method == Direct {
            if row != 2 || self.metadata {
                return vec![];
            }
            return self
                .aligned
                .iter()
                .chain(&self.alternatives)
                .map(|a| a.mode.label().into())
                .collect();
        }
        if self.segments || self.container == Container::Webp || row == 3 && self.prores {
            return vec![];
        }
        if row == 2 {
            return vec!["HEVC".into(), "ProRes 422".into()];
        }
        [10, 20, 40, 80, 120, 200]
            .map(|n| format!("{n} Mbps"))
            .to_vec()
    }
    fn choose(&mut self, row: usize, i: usize) {
        if self.method == Direct {
            if i > 0 {
                std::mem::swap(
                    self.aligned.as_mut().unwrap(),
                    &mut self.alternatives[i - 1],
                )
            }
            return;
        }
        if row == 2 {
            self.prores = i == 1;
            if self.prores && self.container == Container::Mp4 {
                self.container = Container::Mov;
                let mut p = PathBuf::from(&self.name);
                p.set_extension("mov");
                self.name = p.to_string_lossy().into_owned()
            }
        } else {
            self.rate = [10, 20, 40, 80, 120, 200][i]
        }
    }
    fn value(&self, row: usize) -> String {
        if self.method == Direct {
            return if self.metadata {
                "Container metadata"
            } else {
                self.aligned
                    .as_ref()
                    .map_or("Original file", |a| a.mode.label())
            }
            .into();
        }
        if self.container == Container::Webp {
            return if row == 2 { "Animated WebP" } else { "Preset" }.into();
        }
        if row == 2 {
            return if self.prores { "ProRes 422" } else { "HEVC" }.into();
        }
        if self.prores {
            "Fixed by codec".into()
        } else {
            format!("{} Mbps", self.rate)
        }
    }
}

fn surface(items: &mut Vec<Item>, r: RectPx, color: u32, radius: f32, stroke: u32) {
    items.push(Item::Rect(RectItem {
        radius,
        border_w: if stroke == 0 { 0. } else { 1. },
        border_color: hex_color(stroke),
        ..RectItem::new(r, hex_color(color))
    }));
}
fn image(items: &mut Vec<Item>, r: RectPx, img: &figleaf::Image) {
    items.push(Item::Shape(
        figleaf::Shape::rect(figleaf::Rect::new(r.x, r.y, r.w, r.h))
            .paint(figleaf::Paint::Image(figleaf::ImagePaint::new(img.clone()))),
    ));
}
impl Dialog {
    pub(super) fn draw(&self, items: &mut Vec<Item>, vp: (f32, f32)) {
        static CHECK: std::sync::LazyLock<figleaf::Image> = std::sync::LazyLock::new(|| {
            crate::render::toolbar_icon_image(include_bytes!("../../assets/write-checked.svg"))
        });
        static ACTION: std::sync::LazyLock<figleaf::Image> = std::sync::LazyLock::new(|| {
            crate::render::toolbar_icon_image(include_bytes!("../../assets/write-action.svg"))
        });
        let l = Layout::new(vp);
        let ink = 0xf4f3ed;
        let dim = 0xc6c8c0;
        let orange = 0xff9d00;
        let label = |items: &mut Vec<Item>,
                     x: f32,
                     y: f32,
                     w: f32,
                     size: f32,
                     c: u32,
                     text: &str,
                     bold: bool| {
            items.push(Item::Text(TextItem {
                inspector: if bold { 3 } else { 1 },
                valign: VAlign::Middle,
                max_width: Some(w),
                ..TextItem::new(l.0 + x, l.1 + y, size, hex_color(c), text)
            }));
        };
        items.push(Item::Clip(None));
        items.push(Item::Rect(RectItem::new(
            RectPx {
                x: 0.,
                y: 0.,
                w: vp.0,
                h: vp.1,
            },
            [0., 0., 0., 0.65],
        )));
        surface(items, l.r(0., 0., 520., 420.), 0x1c1d1c, 10., 0);
        for y in [49., 176., 356.] {
            surface(items, l.r(0., y, 520., 1.), 0x393939, 0., 0)
        }
        label(
            items,
            20.,
            25.,
            124.,
            17.,
            ink,
            if self.save { "Save" } else { "Export" },
            true,
        );
        let v = &self.source;
        let file = v.path.file_name().unwrap_or_default().to_string_lossy();
        label(
            items,
            156.,
            25.,
            344.,
            12.,
            dim,
            &format!(
                "{file}   ·   {}   ·   {} × {}",
                v.codec.to_uppercase(),
                v.width,
                v.height
            ),
            false,
        );
        surface(items, l.r(20., 65., 480., 52.), 0x111111, 7., 0);
        for (i, (title, sub)) in [
            ("Save in place", "Original file"),
            ("Direct copy", "Lossless"),
            ("Indirect copy", "Encode orphans"),
            ("Full Encode", "All frames"),
        ]
        .into_iter()
        .enumerate()
        {
            let r = l.segment(i);
            let active = METHODS[i] == self.method;
            let enabled = self.available[i];
            let hover = self.menu.is_none() && self.pointer.is_some_and(|(x, y)| contains(r, x, y));
            surface(
                items,
                r,
                if active {
                    0x302d2b
                } else if enabled && hover {
                    0x5b5959
                } else if enabled {
                    0x4c4847
                } else {
                    0x212121
                },
                if i == 0 || i == 3 { 4. } else { 0. },
                if active { orange } else { 0 },
            );
            label(
                items,
                r.x - l.0 + 11.,
                83.,
                98.,
                12.,
                if enabled { ink } else { 0x858585 },
                title,
                true,
            );
            label(
                items,
                r.x - l.0 + 11.,
                100.,
                98.,
                11.,
                if enabled { dim } else { 0x777777 },
                sub,
                false,
            );
        }
        let mkv = v
            .path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mkv"));
        let desc = match self.method {
            Place if self.permanent => {
                "Frames outside the trim will be permanently removed.".into()
            }
            Place if mkv => {
                "Cuts are saved as ordered chapters. All original frames remain.".into()
            }
            Place => "Only container metadata changes. All original frames remain.".into(),
            Direct if self.verbatim && self.tracks => {
                "The entire original file is copied byte for byte.".into()
            }
            Direct if self.metadata => {
                "The new file keeps all frames and applies the edit as metadata.".into()
            }
            Direct if self.aligned.as_ref().is_some_and(|a| a.shifts == 0) => {
                "Video is copied without encoding. No cut positions change.".into()
            }
            Direct => "Video is copied without encoding. Cuts snap to keyframes.".into(),
            Indirect if self.gops == 1 => {
                "Only the GOP split by the cut is encoded. Cuts stay frame-exact.".into()
            }
            Indirect => format!(
                "Only the {} GOPs split by cuts are encoded. Cuts stay frame-exact.",
                self.gops
            ),
            Encode if self.segments => "Each kept segment is encoded with its own pipeline.".into(),
            Encode => "Every kept frame is encoded with the current edits and processing.".into(),
        };
        let disabled = self
            .pointer
            .filter(|_| self.menu.is_none())
            .and_then(|(x, y)| {
                (0..4).find(|&i| !self.available[i] && contains(l.segment(i), x, y))
            });
        let help = match disabled.map(|i| METHODS[i]) {
            Some(Place) => "Save in place requires a supported metadata edit to the original.",
            Some(Direct | Indirect) if self.waiting => "Checking keyframes…",
            Some(Direct) => "These edits cannot be copied on keyframe boundaries.",
            Some(Indirect) if self.check.is_some() => "Checking the source and cut boundaries…",
            Some(Indirect) => "Requires off-keyframe cuts in supported SDR H.264 or HEVC video.",
            _ => &desc,
        };
        label(items, 20., 148., 480., 13., ink, help, false);
        let check = |items: &mut Vec<Item>, row: usize, title: &str, on: bool, enabled: bool| {
            let field = l.field(row);
            let r = RectPx {
                x: field.x,
                y: field.y + 5.,
                w: 16.,
                h: 16.,
            };
            if on {
                image(items, r, &CHECK)
            } else {
                surface(items, r, 0x0a0a0a, 3., 0x656565)
            }
            label(
                items,
                172.,
                field.y - l.1 + 13.,
                328.,
                12.,
                if enabled { ink } else { 0x868686 },
                title,
                false,
            );
        };
        for row in 0..4 {
            let r = l.field(row);
            let (title, value, menu) = match (self.method, row) {
                (Place, 0) => ("Original file", v.path.display().to_string(), false),
                (Place, 1) => {
                    check(items, row, "Atomic writes", self.atomic, true);
                    continue;
                }
                (Place, 2) => {
                    check(
                        items,
                        row,
                        "Permanently remove frames when trimming",
                        self.permanent,
                        self.can_remove,
                    );
                    continue;
                }
                (Place, _) => {
                    let message = if !self.atomic {
                        "Two-step replacement briefly moves the original out of the way."
                    } else if self.permanent {
                        "This cannot be undone."
                    } else if mkv {
                        "Players that ignore ordered chapters will play the entire recording."
                    } else {
                        "The original is replaced only after the new file is complete."
                    };
                    label(items, 20., 326., 480., 12., dim, message, false);
                    continue;
                }
                (_, 0) => ("File name", self.name.clone(), false),
                (_, 1) => ("Destination", self.dir.display().to_string(), true),
                (Encode, _) => (
                    if row == 2 { "Video codec" } else { "Quality" },
                    self.value(row),
                    self.options(row).len() > 1,
                ),
                (Direct, 2) => (
                    "Cut alignment",
                    self.value(row),
                    self.options(row).len() > 1,
                ),
                (Indirect, 2) => (
                    "Partial GOP encoder",
                    match (self.source.codec.as_str(), self.source.pix_fmt.as_str()) {
                        ("hevc", "yuv420p10le" | "p010le") => "Match source · HEVC Main 10",
                        ("hevc", _) => "Match source · HEVC Main",
                        _ => "Match source · H.264",
                    }
                    .into(),
                    false,
                ),
                _ => {
                    check(
                        items,
                        row,
                        "Copy audio and subtitle tracks",
                        self.tracks,
                        !(self.method == Direct && self.metadata),
                    );
                    continue;
                }
            };
            label(items, 20., r.y - l.1 + 13., 125., 12., dim, title, false);
            surface(
                items,
                r,
                0x0a0a0a,
                4.,
                if row == 0 && self.editing {
                    orange
                } else {
                    0x303234
                },
            );
            if row == 0 {
                label(items, 157., 205., 334., 11., ink, &value, false);
                if self.editing
                    && let Some(Item::Text(t)) = items.last_mut()
                {
                    self.cursor.show(t)
                }
            } else {
                let field = if menu {
                    crate::dropdown::trigger(
                        items,
                        r,
                        self.menu.as_ref().is_some_and(|m| m.target == row),
                    )
                } else {
                    r
                };
                ui_label(
                    items,
                    field.x + field.w / 2.,
                    field.y + 13.,
                    11.,
                    hex_color(ink),
                    value,
                    Align::Center,
                    field.w - 12.,
                )
            }
        }
        let (note, warn) = if !self.error.is_empty() {
            (self.error.clone(), true)
        } else if self.method == Place {
            ("Replaces the original file".into(), true)
        } else if self.method == Direct
            && !self.metadata
            && let Some(a) = &self.aligned
            && a.shifts > 0
        {
            (
                format!(
                    "{} cut edges shift by up to {} frames",
                    a.shifts,
                    (a.max * v.fps).round() as u64
                ),
                true,
            )
        } else {
            ("Original file unchanged".into(), false)
        };
        label(
            items,
            20.,
            387.,
            282.,
            12.,
            if warn { orange } else { dim },
            &note,
            false,
        );
        surface(items, l.cancel(), 0x1c1d1c, 7., 0x656565);
        ui_label(
            items,
            l.0 + 356.,
            l.1 + 387.,
            11.,
            hex_color(0xaaa9a6),
            "Cancel",
            Align::Center,
            86.,
        );
        surface(items, l.ok(), 0x0059ff, 8., 0);
        image(items, l.r(428., 381.5, 11., 11.), &ACTION);
        label(
            items,
            445.,
            387.,
            54.,
            12.,
            0xffffff,
            match self.method {
                Place => "Save",
                Encode => "Encode",
                _ => "Copy",
            },
            true,
        );
        if let Some(m) = &self.menu {
            m.draw(items, m.bounds(l.field(m.target), vp), |_| true)
        }
    }
}

#[test]
fn write_review_keyframe_alignment_preserves_every_interval() {
    let keys = [0., 1., 2., 3.];
    let plan = align(&[(0., 1.2), (2.7, 4.)], &keys, 4., SnapTo::Nearest).unwrap();
    assert_eq!(plan.ranges, [(0., 1.), (3., 4.)]);
    assert_eq!(plan.shifts, 2);
    assert!(align(&[(0., 1.9), (2.1, 4.)], &keys, 4., SnapTo::Nearest).is_none());
    assert!(align(&[(1.8, 2.1)], &keys, 4., SnapTo::Nearest).is_none());
}
