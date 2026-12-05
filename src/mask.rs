//! Native-resolution binary masks. Screen coordinates belong to App; this module
//! only paints image pixels and writes the same pixels as an 8-bit grayscale PNG.
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub struct Mask {
    pub id: u64,
    pub revision: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
}

impl Clone for Mask {
    fn clone(&self)->Self {Self{id:NEXT_ID.fetch_add(1,Ordering::Relaxed),revision:self.revision,width:self.width,height:self.height,pixels:self.pixels.clone()}}
}

impl Mask {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            revision: 0,
            width,
            height,
            pixels: Arc::new(vec![0; width as usize * height as usize]),
        }
    }

    /// A swept circle (capsule), so sparse pointer events cannot leave gaps.
    #[cfg(test)]
    pub fn paint(&mut self, from: (f32, f32), to: (f32, f32), radius: f32) {
        self.stroke(from, to, radius, 255);
    }
    /// The same capsule writing `value`: 255 paints, 0 erases.
    pub fn stroke(&mut self, from: (f32, f32), to: (f32, f32), radius: f32, value: u8) {
        let x0 = (from.0.min(to.0) - radius).floor().max(0.0) as u32;
        let y0 = (from.1.min(to.1) - radius).floor().max(0.0) as u32;
        let x1 = ((from.0.max(to.0) + radius).ceil().max(0.0) as u32).min(self.width);
        let y1 = ((from.1.max(to.1) + radius).ceil().max(0.0) as u32).min(self.height);
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length2 = dx * dx + dy * dy;
        let pixels = Arc::make_mut(&mut self.pixels);
        let mut changed = false;
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5 - from.0, y as f32 + 0.5 - from.1);
                let t = if length2 > 0.0 {
                    ((px * dx + py * dy) / length2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if (px - t * dx).powi(2) + (py - t * dy).powi(2) <= radius * radius {
                    let p = &mut pixels[(y * self.width + x) as usize];
                    changed |= *p != value;
                    *p = value;
                }
            }
        }
        if changed {
            self.revision += 1;
        }
    }
}

/// Offset a binary proposal in image pixels. The result is local to the search
/// region, whose exterior is treated as clear in both passes.
pub(crate) fn offset_proposal(
    pixels: &[u8],
    stride: usize,
    [x, y, w, h]: [usize; 4],
    offset: i8,
) -> Vec<u8> {
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let rows = pixels.chunks_exact(stride).skip(y).take(h).map(|row| &row[x..x + w]);
    if offset == 0 {
        return rows.flatten().copied().collect();
    }
    let radius = usize::from(offset.unsigned_abs());
    let selected = |count| if offset > 0 { count > 0 } else { count == 2 * radius + 1 };
    // A running count gives the binary max or min along each axis.
    let mut horizontal = vec![0; w * h];
    for (src, dst) in rows.zip(horizontal.chunks_exact_mut(w)) {
        let mut count = src.iter().take(radius).filter(|&&p| p != 0).count();
        for (i, out) in dst.iter_mut().enumerate() {
            count += usize::from(src.get(i + radius).is_some_and(|&p| p != 0));
            *out = u8::from(selected(count));
            if i >= radius {
                count -= usize::from(src[i - radius] != 0);
            }
        }
    }
    let mut counts = vec![0; w];
    for row in horizontal.chunks_exact(w).take(radius) {
        for (count, &p) in counts.iter_mut().zip(row) {
            *count += usize::from(p);
        }
    }
    let mut adjusted = vec![0; w * h];
    for (j, dst) in adjusted.chunks_exact_mut(w).enumerate() {
        let entering = (j + radius) * w;
        if let Some(row) = horizontal.get(entering..entering + w) {
            for (count, &p) in counts.iter_mut().zip(row) {
                *count += usize::from(p);
            }
        }
        for (out, &count) in dst.iter_mut().zip(&counts) {
            *out = if selected(count) { 255 } else { 0 };
        }
        if j >= radius {
            let leaving = (j - radius) * w;
            for (count, &p) in counts.iter_mut().zip(&horizontal[leaving..leaving + w]) {
                *count -= usize::from(p);
            }
        }
    }
    adjusted
}

/// The crop marquee, in image pixels — the same grid the mask uses, so a
/// crop cuts the mask and the video frame to identical rectangles. App owns
/// the dragging (screen space); this owns the geometry and the pixels.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Crop {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Small enough to crop tightly, big enough that the handles stay grabbable
/// and the export is still an image.
const MIN_CROP: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    Nw,
    Ne,
    Sw,
    Se,
}

/// The four side handles, at the midpoints of the marquee's edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    N,
    E,
    S,
    W,
}

impl Edge {
    /// This edge's midpoint on `c` — where the handle is drawn and grabbed.
    pub fn of(self, c: Crop) -> (f32, f32) {
        let (x1, y1) = (c.x + c.w, c.y + c.h);
        let (mx, my) = (c.x + c.w * 0.5, c.y + c.h * 0.5);
        match self {
            Edge::N => (mx, c.y),
            Edge::E => (x1, my),
            Edge::S => (mx, y1),
            Edge::W => (c.x, my),
        }
    }
}

impl Corner {
    /// This corner's point on `c` — where the handle is drawn and grabbed.
    pub fn of(self, c: Crop) -> (f32, f32) {
        let (x1, y1) = (c.x + c.w, c.y + c.h);
        match self {
            Corner::Nw => (c.x, c.y),
            Corner::Ne => (x1, c.y),
            Corner::Sw => (c.x, y1),
            Corner::Se => (x1, y1),
        }
    }
}

impl Crop {
    /// The whole frame — where `C` starts, sitting directly on the video.
    pub fn full(width: u32, height: u32) -> Self {
        Self { x: 0.0, y: 0.0, w: width as f32, h: height as f32 }
    }

    /// Slide without resizing, staying inside the image.
    pub fn moved_to(self, x: f32, y: f32, width: u32, height: u32) -> Self {
        Self {
            x: x.clamp(0.0, (width as f32 - self.w).max(0.0)),
            y: y.clamp(0.0, (height as f32 - self.h).max(0.0)),
            ..self
        }
    }

    /// Drag one corner to (x, y); the opposite corner is the anchor. The
    /// pointer is clamped to the image first, so the rect can never be
    /// dragged outside it, and `MIN_CROP` stops it collapsing.
    pub fn with_corner(self, corner: Corner, x: f32, y: f32, width: u32, height: u32) -> Self {
        let (ax, ay) = match corner {
            Corner::Nw => (self.x + self.w, self.y + self.h),
            Corner::Ne => (self.x, self.y + self.h),
            Corner::Sw => (self.x + self.w, self.y),
            Corner::Se => (self.x, self.y),
        };
        let x = x.clamp(0.0, width as f32);
        let y = y.clamp(0.0, height as f32);
        let (x0, x1) = (ax.min(x), ax.max(x));
        let (y0, y1) = (ay.min(y), ay.max(y));
        Self {
            x: x0.min((width as f32 - MIN_CROP).max(0.0)),
            y: y0.min((height as f32 - MIN_CROP).max(0.0)),
            w: (x1 - x0).max(MIN_CROP).min(width as f32),
            h: (y1 - y0).max(MIN_CROP).min(height as f32),
        }
    }

    /// The largest rect of `ratio` (w/h) the image holds, centred where this
    /// one was (then slid back inside). Snapping to the largest fit rather
    /// than keeping the size means stepping presets never ratchets the
    /// marquee smaller — a tall preset clamped to the frame height would
    /// otherwise shrink every preset after it.
    pub fn with_aspect(self, ratio: f32, width: u32, height: u32) -> Self {
        let (fw, fh) = (width as f32, height as f32);
        let (w, h) = if fw / fh > ratio { (fh * ratio, fh) } else { (fw, fw / ratio) };
        let (cx, cy) = (self.x + self.w * 0.5, self.y + self.h * 0.5);
        Self { w, h, ..self }.moved_to(cx - w * 0.5, cy - h * 0.5, width, height)
    }

    /// Drag one side to (x, y), only the axis it owns; the opposite side is
    /// the anchor. Clamped to the image, `MIN_CROP` stops it collapsing.
    pub fn with_edge(self, edge: Edge, x: f32, y: f32, width: u32, height: u32) -> Self {
        let (fw, fh) = (width as f32, height as f32);
        let mut c = self;
        match edge {
            Edge::W | Edge::E => {
                let ax = if edge == Edge::W { self.x + self.w } else { self.x };
                let x = x.clamp(0.0, fw);
                let (x0, x1) = (ax.min(x), ax.max(x));
                c.x = x0.min((fw - MIN_CROP).max(0.0));
                c.w = (x1 - x0).max(MIN_CROP).min(fw);
            }
            Edge::N | Edge::S => {
                let ay = if edge == Edge::N { self.y + self.h } else { self.y };
                let y = y.clamp(0.0, fh);
                let (y0, y1) = (ay.min(y), ay.max(y));
                c.y = y0.min((fh - MIN_CROP).max(0.0));
                c.h = (y1 - y0).max(MIN_CROP).min(fh);
            }
        }
        c
    }

    /// `with_edge` with the ratio locked: the dragged side sets the size on
    /// its axis, the other axis follows the ratio about the marquee's
    /// centre, and both stop where the image runs out.
    pub fn with_edge_locked(
        self,
        edge: Edge,
        x: f32,
        y: f32,
        ratio: f32,
        width: u32,
        height: u32,
    ) -> Self {
        let (fw, fh) = (width as f32, height as f32);
        let (cx, cy) = (self.x + self.w * 0.5, self.y + self.h * 0.5);
        let horizontal = matches!(edge, Edge::W | Edge::E);
        let (w, h) = if horizontal {
            let ax = if edge == Edge::W { self.x + self.w } else { self.x };
            let room = if edge == Edge::W { ax } else { fw - ax };
            let w = (x.clamp(0.0, fw) - ax).abs().max(MIN_CROP * ratio.max(1.0)).min(room);
            let w = w.min(fh * ratio);
            (w, w / ratio)
        } else {
            let ay = if edge == Edge::N { self.y + self.h } else { self.y };
            let room = if edge == Edge::N { ay } else { fh - ay };
            let h = (y.clamp(0.0, fh) - ay).abs().max(MIN_CROP * ratio.max(1.0).recip()).min(room);
            let h = h.min(fw / ratio);
            (h * ratio, h)
        };
        // The dragged side stays where the pointer put it; the other axis
        // recentres on the old centre.
        let (nx, ny) = match edge {
            Edge::W => (self.x + self.w - w, cy - h * 0.5),
            Edge::E => (self.x, cy - h * 0.5),
            Edge::N => (cx - w * 0.5, self.y + self.h - h),
            Edge::S => (cx - w * 0.5, self.y),
        };
        Self { x: nx, y: ny, w, h }.moved_to(nx, ny, width, height)
    }

    /// `with_corner` with the ratio locked: the corner follows whichever
    /// axis the pointer has pulled further, the other axis follows the
    /// ratio, and both stop where the image runs out on the anchored side.
    pub fn with_corner_locked(
        self,
        corner: Corner,
        x: f32,
        y: f32,
        ratio: f32,
        width: u32,
        height: u32,
    ) -> Self {
        let (fw, fh) = (width as f32, height as f32);
        let (ax, ay, east, south) = match corner {
            Corner::Nw => (self.x + self.w, self.y + self.h, false, false),
            Corner::Ne => (self.x, self.y + self.h, true, false),
            Corner::Sw => (self.x + self.w, self.y, false, true),
            Corner::Se => (self.x, self.y, true, true),
        };
        let x = x.clamp(0.0, fw);
        let y = y.clamp(0.0, fh);
        // The side of the anchor the pointer is on; exactly on it keeps the
        // corner's own side, so the rect never flips on a zero.
        let east = if x == ax { east } else { x > ax };
        let south = if y == ay { south } else { y > ay };
        let room_w = if east { fw - ax } else { ax };
        let room_h = if south { fh - ay } else { ay };
        let w = (x - ax).abs().max((y - ay).abs() * ratio);
        let w = w.max(MIN_CROP * ratio.max(1.0)).min(room_w).min(room_h * ratio);
        let h = w / ratio;
        Self {
            x: if east { ax } else { ax - w },
            y: if south { ay } else { ay - h },
            w,
            h,
        }
    }

    /// A rect from outside (`--crop x,y,w,h`) pulled inside the image.
    pub fn clamped(self, width: u32, height: u32) -> Self {
        Self {
            w: self.w.clamp(MIN_CROP, width as f32),
            h: self.h.clamp(MIN_CROP, height as f32),
            ..self
        }
        .moved_to(self.x, self.y, width, height)
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }

    /// Rounded to whole pixels and clipped to the image, for export:
    /// (x, y, w, h), always at least one pixel each way.
    pub fn pixels(self, width: u32, height: u32) -> (u32, u32, u32, u32) {
        let x = (self.x.round().max(0.0) as u32).min(width.saturating_sub(1));
        let y = (self.y.round().max(0.0) as u32).min(height.saturating_sub(1));
        let w = (self.w.round().max(1.0) as u32).min(width - x);
        let h = (self.h.round().max(1.0) as u32).min(height - y);
        (x, y, w, h)
    }
}

/// Copy a sub-rectangle out of a tightly packed image (`channels` bytes per
/// pixel, `width * channels` per row) — the mask at 1, an RGBA frame at 4.
pub fn crop_pixels(
    pixels: &[u8],
    width: u32,
    channels: usize,
    (x, y, w, h): (u32, u32, u32, u32),
) -> Vec<u8> {
    let row = width as usize * channels;
    let (x, w) = (x as usize * channels, w as usize * channels);
    (y as usize..(y + h) as usize)
        .flat_map(|r| pixels[r * row + x..r * row + x + w].iter().copied())
        .collect()
}

pub fn output_path(video: &Path) -> PathBuf {
    video.with_extension("mask.png")
}

/// Where a crop's video pixels land, beside the mask they match.
pub fn crop_output_path(video: &Path) -> PathBuf {
    video.with_extension("crop.png")
}

/// Write beside the source, then atomically replace the destination only after
/// PNG encoding succeeds. A failed save leaves an existing mask intact.
pub fn save(path: &Path, width: u32, height: u32, pixels: &[u8]) -> anyhow::Result<()> {
    write_png(path, width, height, pixels, png::ColorType::Grayscale)
}

/// The same atomic write for a crop's colour pixels (the decoder hands the
/// app RGBA, so that is what lands on disk).
pub fn save_rgba(path: &Path, width: u32, height: u32, pixels: &[u8]) -> anyhow::Result<()> {
    write_png(path, width, height, pixels, png::ColorType::Rgba)
}

/// Read a PNG as a mask for a `width`×`height` picture. Any colour type is
/// taken by its brightness (alpha ignored) and thresholded at half, so a
/// mask exported here comes back pixel for pixel. A PNG of another size is
/// refused: masks are native resolution and nothing here resamples them.
pub fn load(path: &Path, width: u32, height: u32) -> anyhow::Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path)?));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let size = reader.output_buffer_size().ok_or_else(|| anyhow::anyhow!("the PNG is too large"))?;
    let mut decoded = vec![0; size];
    let info = reader.next_frame(&mut decoded)?;
    anyhow::ensure!(
        (info.width, info.height) == (width, height),
        "the PNG is {}×{}, the picture is {width}×{height}", info.width, info.height
    );
    let channels = info.color_type.samples();
    let luma = |p: &[u8]| -> u32 {
        if channels >= 3 { (p[0] as u32 * 54 + p[1] as u32 * 183 + p[2] as u32 * 19) >> 8 } else { p[0] as u32 }
    };
    Ok(decoded[..info.buffer_size()].chunks_exact(channels)
        .map(|p| if luma(p) >= 128 { 255 } else { 0 }).collect())
}

fn write_png(
    path: &Path,
    width: u32,
    height: u32,
    pixels: &[u8],
    color: png::ColorType,
) -> anyhow::Result<()> {
    use std::io::Write;
    let mut encoded = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut encoded, width, height);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(pixels)?;
        writer.finish()?;
    }
    let nonce = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_extension(format!("png.{}.{nonce}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| -> anyhow::Result<()> {
        file.write_all(&encoded)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

/// Where a crop's video lands: `clip.mp4` → `clip.crop.mov`. ProRes lives
/// in QuickTime, so the extension is `.mov` whatever the source's was.
pub fn crop_video_path(video: &Path) -> PathBuf {
    video.with_extension("crop.mov")
}

/// The ProRes 422 Proxy rectangle for an image-pixel crop: 4:2:2 halves the
/// chroma horizontally and the encoder wants whole macroblock pairs, so both
/// sides are floored to even (never below 2), shrinking from the far edge so
/// the origin still matches the mask's.
pub fn even_rect((x, y, w, h): (u32, u32, u32, u32)) -> (u32, u32, u32, u32) {
    (x, y, (w & !1).max(2), (h & !1).max(2))
}

/// Re-encode the whole of `source`, cut to `rect` (display pixels, rotation
/// applied by Filmcraft before cropping), as
/// ProRes 422 Proxy with the audio as PCM. Writes a temporary beside the
/// destination and renames only on success, like the PNGs. Blocks for as
/// long as the encode takes, so it runs on a worker.
pub fn export_prores(source: &Path, dest: &Path, rect: (u32, u32, u32, u32)) -> anyhow::Result<Vec<String>> {
    let metadata = crate::probe::probe(source)?;
    crate::media_io::export(source, dest, &[(0., metadata.duration)], false, &[], Some(even_rect(rect)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proposal_offset_matches_a_square_window_clipped_to_the_search_area() {
        let stride = 12;
        let pixels: Vec<_> = (0..stride * 10).map(|i| if i % 11 < 8 { 255 } else { 0 }).collect();
        for [x, y, w, h] in [[1, 2, 9, 7], [0, 0, 1, 5], [10, 9, 2, 1]] {
            for offset in -2i8..=8 {
                let radius = isize::from(offset.abs());
                let result = offset_proposal(&pixels, stride, [x, y, w, h], offset);
                for (index, &pixel) in result.iter().enumerate() {
                    let (cx, cy) = ((index % w) as isize, (index / w) as isize);
                    let mut window = (-radius..=radius).flat_map(|dy| (-radius..=radius).map(move |dx| (cx + dx, cy + dy))).map(|(px, py)| {
                        px >= 0 && py >= 0 && px < w as isize && py < h as isize
                            && pixels[(y + py as usize) * stride + x + px as usize] != 0
                    });
                    let mark = if offset >= 0 { window.any(|p| p) } else { window.all(|p| p) };
                    assert_eq!(pixel, if mark { 255 } else { 0 }, "offset {offset}, at ({cx},{cy})");
                }
            }
        }
    }

    #[test]
    fn swept_circle_is_connected_clipped_and_binary() {
        let mut mask = Mask::new(32, 16);
        mask.paint((-4.0, 8.0), (36.0, 8.0), 2.0);
        for x in 0..32 {
            assert_eq!(mask.pixels[8 * 32 + x], 255);
        }
        assert!(mask.pixels[..32].iter().all(|p| *p == 0));
        assert!(mask.pixels.iter().all(|p| *p == 0 || *p == 255));
        let revision = mask.revision;
        mask.paint((-4.0, 8.0), (36.0, 8.0), 2.0);
        assert_eq!(mask.revision, revision);
    }
    /// The crop is the contract between the two exported files: whatever
    /// rectangle it names must cut the mask and the RGBA frame to the same
    /// pixels, and it can never leave the image.
    /// A preset reshapes about the centre and stays inside; a locked drag
    /// keeps the ratio on whichever axis leads, and stops at the image edge.
    #[test]
    fn aspect_presets_hold_their_ratio() {
        let full = Crop::full(1920, 1080);
        let square = full.with_aspect(1.0, 1920, 1080);
        assert_eq!(square, Crop { x: 420.0, y: 0.0, w: 1080.0, h: 1080.0 });
        let tall = full.with_aspect(9.0 / 16.0, 1920, 1080);
        assert!((tall.w / tall.h - 9.0 / 16.0).abs() < 1e-4 && tall.h <= 1080.0);
        assert!((tall.x + tall.w * 0.5 - 960.0).abs() < 1e-3);

        let c = Crop { x: 100.0, y: 100.0, w: 160.0, h: 90.0 };
        let r = 16.0 / 9.0;
        // Pulled mostly down: height leads.
        let d = c.with_corner_locked(Corner::Se, 300.0, 460.0, r, 1920, 1080);
        assert!((d.h - 360.0).abs() < 1e-3 && (d.w / d.h - r).abs() < 1e-4);
        assert_eq!((d.x, d.y), (100.0, 100.0));
        // Far past the corner of the image: capped by the room below.
        let d = c.with_corner_locked(Corner::Se, 9999.0, 9999.0, r, 1920, 1080);
        assert!(d.y + d.h <= 1080.001 && d.x + d.w <= 1920.001);
        assert!((d.w / d.h - r).abs() < 1e-4);
        // NW drag grows up-left from the SE anchor (260, 190), capped by
        // the 190px above it.
        let d = c.with_corner_locked(Corner::Nw, 0.0, 0.0, 1.0, 1920, 1080);
        assert_eq!(d, Crop { x: 70.0, y: 0.0, w: 190.0, h: 190.0 });
    }

    #[test]
    fn crop_stays_inside_the_image_and_cuts_both_planes_alike() {
        let full = Crop::full(32, 16);
        assert_eq!(full.pixels(32, 16), (0, 0, 32, 16));
        // Dragged past the edges, a move keeps its size and stops at them.
        assert_eq!(full.moved_to(9.0, 9.0, 32, 16), full);
        let c = Crop { x: 8.0, y: 4.0, w: 8.0, h: 4.0 };
        assert_eq!(c.moved_to(100.0, -100.0, 32, 16), Crop { x: 24.0, y: 0.0, ..c });
        // A corner drag anchors the opposite corner, clamps to the image…
        let d = c.with_corner(Corner::Se, 100.0, 100.0, 32, 16);
        assert_eq!(d, Crop { x: 8.0, y: 4.0, w: 24.0, h: 12.0 });
        assert_eq!(Corner::Se.of(d), (32.0, 16.0));
        // …and refuses to collapse past MIN_CROP, even dragged inside out.
        let e = c.with_corner(Corner::Nw, 40.0, 40.0, 32, 16);
        assert!(e.w >= MIN_CROP && e.h >= MIN_CROP);
        assert!(e.x + e.w <= 32.0 && e.y + e.h <= 16.0);

        // Same rect, one channel and four: the crop's pixel (i, j) is the
        // image's (x + i, y + j) in both.
        let rect = (3, 2, 4, 3);
        let gray: Vec<u8> = (0..32u32 * 16).map(|i| i as u8).collect();
        let rgba: Vec<u8> = gray.iter().flat_map(|p| [*p, 0, 0, 255]).collect();
        let cut_gray = crop_pixels(&gray, 32, 1, rect);
        let cut_rgba = crop_pixels(&rgba, 32, 4, rect);
        assert_eq!(cut_gray.len(), 4 * 3);
        assert_eq!(cut_rgba.len(), 4 * 3 * 4);
        for j in 0..3usize {
            for i in 0..4usize {
                let source = gray[(2 + j) * 32 + 3 + i];
                assert_eq!(cut_gray[j * 4 + i], source);
                assert_eq!(cut_rgba[(j * 4 + i) * 4..][..4], [source, 0, 0, 255]);
            }
        }
    }

    #[test]
    fn saved_png_preserves_dimensions_polarity_and_pixels() {
        let video =
            std::env::temp_dir().join(format!("abner-mask-test-{}.mov", std::process::id()));
        let path = output_path(&video);
        assert_eq!(
            path.file_name().unwrap(),
            format!("abner-mask-test-{}.mask.png", std::process::id()).as_str()
        );
        let mut mask = Mask::new(17, 11);
        mask.paint((8.5, 5.5), (8.5, 5.5), 2.0);
        save(&path, mask.width, mask.height, &mask.pixels).unwrap();
        let mut reader =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap()))
                .read_info()
                .unwrap();
        let mut decoded = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut decoded).unwrap();
        assert_eq!((info.width, info.height), (17, 11));
        assert_eq!(info.color_type, png::ColorType::Grayscale);
        assert_eq!(info.bit_depth, png::BitDepth::Eight);
        assert_eq!(&decoded[..info.buffer_size()], mask.pixels.as_slice());
        assert_eq!(decoded[5 * 17 + 8], 255);
        assert_eq!(decoded[0], 0);
        // Import reads the same pixels back, and refuses another size.
        assert_eq!(load(&path, 17, 11).unwrap(), *mask.pixels);
        assert!(load(&path, 16, 11).is_err());
        let rgba: Vec<u8> = mask.pixels.iter().flat_map(|&p| [p, p, p, 7]).collect();
        let colour = path.with_extension("rgba.png");
        save_rgba(&colour, 17, 11, &rgba).unwrap();
        assert_eq!(load(&colour, 17, 11).unwrap(), *mask.pixels);
        std::fs::remove_file(&colour).unwrap();
        // A failed replacement must not destroy the successful export.
        assert!(save(&path, 17, 11, &[0]).is_err());
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn edges_resize_one_axis_and_locked_edges_follow_the_ratio() {
        let c = Crop { x: 8.0, y: 4.0, w: 16.0, h: 8.0 };
        assert_eq!(c.with_edge(Edge::E, 30.0, 999.0, 32, 16), Crop { w: 22.0, ..c });
        assert_eq!(c.with_edge(Edge::N, 999.0, 0.0, 32, 16), Crop { y: 0.0, h: 12.0, ..c });
        let l = c.with_edge_locked(Edge::E, 32.0, 0.0, 2.0, 32, 16);
        assert_eq!((l.x, l.w, l.h), (8.0, 24.0, 12.0));
        assert!(l.y >= 0.0 && l.y + l.h <= 16.0);
    }
}
