//! Named, immutable image-space inputs. White mask pixels select the affected region.
use crate::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpatialInputKind {
    Image,
    MaskedImage,
    Mask,
    Region,
}
#[derive(Clone, Debug)]
pub struct SpatialInputDescriptor {
    pub key: String,
    pub title: String,
    pub kind: SpatialInputKind,
    pub required: bool,
}
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct SpatialBinding {
    /// Display-oriented dimensions in which the editor authored these values.
    pub dimensions: [usize; 2],
    pub crop: Option<[usize; 4]>,
    /// Full image-space 8-bit coverage; underlying image samples are never erased.
    /// Serialized run-length encoded (`mask_codec`); a plain byte array still reads.
    #[serde(with = "mask_codec", default)]
    pub mask: Option<Arc<Vec<u8>>>,
    pub revision: u64,
}
pub type SpatialBindings = BTreeMap<String, SpatialBinding>;
pub type ChainBindings = BTreeMap<String, SpatialBindings>;
pub struct SpatialInput {
    pub key: String,
    pub kind: SpatialInputKind,
    pub image: Option<Frame>,
    pub mask: Option<Vec<u8>>,
    pub region: [usize; 4],
    pub revision: u64,
}
impl SpatialBinding {
    pub fn resolve(
        &self,
        descriptor: &SpatialInputDescriptor,
        frame: &Frame,
    ) -> Result<SpatialInput> {
        frame.validate()?;
        if self.dimensions != [frame.width, frame.height] {
            return Err(format!(
                "{}: input geometry changed; edit the input again",
                descriptor.title
            ));
        }
        let [x, y, w, h] = self.crop.unwrap_or([0, 0, frame.width, frame.height]);
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|v| v > frame.width)
            || y.checked_add(h).is_none_or(|v| v > frame.height)
        {
            return Err("Invalid spatial input crop".into());
        }
        let needs_mask = matches!(
            descriptor.kind,
            SpatialInputKind::Mask | SpatialInputKind::MaskedImage
        );
        let mask = if needs_mask {
            let m = self.mask.as_ref().ok_or("Paint the required mask first")?;
            if m.len() != frame.width * frame.height {
                return Err("Invalid mask dimensions".into());
            }
            Some(
                (y..y + h)
                    .flat_map(|row| {
                        m[row * frame.width + x..row * frame.width + x + w]
                            .iter()
                            .copied()
                    })
                    .collect(),
            )
        } else {
            None
        };
        let image = matches!(
            descriptor.kind,
            SpatialInputKind::Image | SpatialInputKind::MaskedImage
        )
        .then(|| Frame {
            width: w,
            height: h,
            pixels: (y..y + h)
                .flat_map(|row| {
                    frame.pixels[(row * frame.width + x) * 3..(row * frame.width + x + w) * 3]
                        .iter()
                        .copied()
                })
                .collect(),
            pts: frame.pts,
            duration: frame.duration,
            time_base: frame.time_base,
        });
        Ok(SpatialInput {
            key: descriptor.key.clone(),
            kind: descriptor.kind,
            image,
            mask,
            region: [x, y, w, h],
            revision: self.revision,
        })
    }
}
/// Wraps every process call, including temporal flushes downstream, with named inputs.
/// Bindings are snapshotted at job creation; edits cannot mutate an in-flight job.
pub fn create_bound(
    factory: &dyn Factory,
    width: usize,
    height: usize,
    settings: &serde_json::Value,
    bindings: SpatialBindings,
) -> Result<Box<dyn Session>> {
    let declarations = factory.spatial_inputs();
    for d in &declarations {
        if d.required && !bindings.contains_key(&d.key) {
            return Err(format!("Configure {} first", d.title));
        }
    }
    bind(factory, factory.create(width, height, settings)?, bindings)
}
/// [`create_bound`] for a session the host already has (one kept from an
/// earlier job and reset): wrap it with this job's spatial inputs.
pub fn bind(
    factory: &dyn Factory,
    session: Box<dyn Session>,
    bindings: SpatialBindings,
) -> Result<Box<dyn Session>> {
    let declarations = factory.spatial_inputs();
    for d in &declarations {
        if d.required && !bindings.contains_key(&d.key) {
            return Err(format!("Configure {} first", d.title));
        }
    }
    if bindings.is_empty() {
        return Ok(session);
    }
    Ok(Box::new(BoundSession {
        inner: session,
        declarations,
        bindings,
    }))
}
struct BoundSession {
    inner: Box<dyn Session>,
    declarations: Vec<SpatialInputDescriptor>,
    bindings: SpatialBindings,
}
impl Session for BoundSession {
    fn set_source_lookup(&mut self, lookup: crate::SourceLookup) -> bool { self.inner.set_source_lookup(lookup) }
    fn configure_input_rate(&mut self, rate: crate::Rate) -> Result<()> { self.inner.configure_input_rate(rate) }
    fn configure_format(&mut self, pair: crate::FormatPair) -> Result<()> {
        if pair != crate::FormatPair::RGB16 || !self.inner.format_pairs().contains(&pair) {
            return Err("spatial inputs require an RGB16-capable session".into());
        }
        self.inner.configure_format(pair)
    }

    fn process(&mut self, frame: Frame) -> Result<Vec<Frame>> {
        let inputs = self
            .declarations
            .iter()
            .filter_map(|d| self.bindings.get(&d.key).map(|b| b.resolve(d, &frame)))
            .collect::<Result<Vec<_>>>()?;
        self.inner.process_with_inputs(frame, inputs)
    }
    fn finish(&mut self) -> Result<Vec<Frame>> {
        self.inner.finish()
    }
    fn drain(&mut self) -> Result<Vec<Frame>> {
        self.inner.drain()
    }
    fn reset(&mut self) -> bool {
        self.inner.reset()
    }
    fn output_dimensions(&self) -> [usize; 2] {
        self.inner.output_dimensions()
    }
    fn cancellation(&self) -> Cancellation {
        self.inner.cancellation()
    }
    fn progress(&self) -> Progress {
        self.inner.progress()
    }
    fn set_preview_target(&mut self, p: i64, t: [u32; 2]) {
        self.inner.set_preview_target(p, t)
    }
    fn set_progress_reporter(&mut self, r: ProgressReporter) {
        self.inner.set_progress_reporter(r)
    }
    fn set_frame_progress_reporter(&mut self, r: FrameProgressReporter) {
        self.inner.set_frame_progress_reporter(r)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cropped_mask_preserves_image_and_timing() {
        let f = Frame {
            width: 3,
            height: 2,
            pixels: (0..18).collect(),
            pts: 7,
            duration: 1,
            time_base: [1, 24],
        };
        let b = SpatialBinding {
            dimensions: [3, 2],
            crop: Some([1, 0, 2, 2]),
            mask: Some(Arc::new(vec![0, 255, 0, 0, 0, 255])),
            revision: 2,
        };
        let d = SpatialInputDescriptor {
            key: "repair".into(),
            title: "Repair".into(),
            kind: SpatialInputKind::MaskedImage,
            required: true,
        };
        let v = b.resolve(&d, &f).unwrap();
        let image = v.image.unwrap();
        assert_eq!(image.pixels, vec![3, 4, 5, 6, 7, 8, 12, 13, 14, 15, 16, 17]);
        assert_eq!(v.mask.unwrap(), vec![255, 0, 0, 255]);
        assert_eq!(image.pts, 7);
        assert_eq!(f.pixels.len(), 18);
        let mut bad = b.clone();
        bad.dimensions = [2, 3];
        assert!(bad.resolve(&d, &f).is_err());
        bad = b;
        bad.crop = Some([usize::MAX, 0, 1, 1]);
        assert!(bad.resolve(&d, &f).is_err());
    }
}

/// A mask as text: `"rle1:"` and base64 of (value, run as LEB128) pairs. Masks
/// are mostly long runs of 0 and 255, so a 4K mask that is 8 MB as a JSON
/// array of numbers is usually a few kilobytes here. That is what lets a whole
/// pipeline, masks included, ride in a container tag. Reads the old array form.
pub mod mask_codec {
    use base64::Engine as _;
    use serde::{Deserialize, Deserializer, Serializer};
    use std::sync::Arc;
    const PREFIX: &str = "rle1:";

    pub fn encode(mask: &[u8]) -> String {
        let mut out = Vec::new();
        let mut i = 0;
        while i < mask.len() {
            let v = mask[i];
            let mut run = 1u64;
            while i + (run as usize) < mask.len() && mask[i + run as usize] == v { run += 1; }
            i += run as usize;
            out.push(v);
            loop {
                let byte = (run & 0x7f) as u8;
                run >>= 7;
                if run == 0 { out.push(byte); break; }
                out.push(byte | 0x80);
            }
        }
        format!("{PREFIX}{}", base64::engine::general_purpose::STANDARD_NO_PAD.encode(out))
    }

    pub fn decode(text: &str) -> Result<Vec<u8>, String> {
        let body = text.strip_prefix(PREFIX).ok_or("mask: unknown encoding")?;
        let bytes = base64::engine::general_purpose::STANDARD_NO_PAD.decode(body).map_err(|e| format!("mask: {e}"))?;
        let mut out = Vec::new();
        let mut it = bytes.into_iter();
        while let Some(v) = it.next() {
            let (mut run, mut shift) = (0u64, 0);
            loop {
                let b = it.next().ok_or("mask: truncated run")?;
                if shift > 56 { return Err("mask: run too long".into()); }
                run |= u64::from(b & 0x7f) << shift;
                shift += 7;
                if b & 0x80 == 0 { break; }
            }
            if out.len() as u64 + run > 1 << 32 { return Err("mask: larger than 4 GiB".into()); }
            out.resize(out.len() + run as usize, v);
        }
        Ok(out)
    }

    pub fn serialize<S: Serializer>(mask: &Option<Arc<Vec<u8>>>, s: S) -> Result<S::Ok, S::Error> {
        match mask {
            Some(m) => s.serialize_some(&encode(m)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Arc<Vec<u8>>>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Form { Text(String), Bytes(Vec<u8>) }
        Ok(match Option::<Form>::deserialize(d)? {
            None => None,
            Some(Form::Bytes(b)) => Some(Arc::new(b)),
            Some(Form::Text(t)) => Some(Arc::new(decode(&t).map_err(serde::de::Error::custom)?)),
        })
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn masks_round_trip_compactly_and_the_array_form_still_reads() {
            let mut mask = vec![0u8; 3840 * 2160];
            for row in 500..900 { mask[row * 3840 + 1000..row * 3840 + 1800].fill(255); }
            mask[7] = 127;
            let text = super::encode(&mask);
            assert!(text.len() < 4096, "{}", text.len());
            assert_eq!(super::decode(&text).unwrap(), mask);
            assert_eq!(super::decode(&super::encode(&[])).unwrap(), Vec::<u8>::new());
            let b: crate::SpatialBinding = serde_json::from_str(r#"{"dimensions":[2,1],"crop":null,"mask":[0,255],"revision":1}"#).unwrap();
            assert_eq!(b.mask.as_deref().unwrap().as_slice(), [0, 255]);
            let again: crate::SpatialBinding = serde_json::from_str(&serde_json::to_string(&b).unwrap()).unwrap();
            assert_eq!(again.mask.as_deref().unwrap().as_slice(), [0, 255]);
            assert!(super::decode("rle1:AA").is_err());
        }
    }
}
