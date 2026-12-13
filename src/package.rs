//! `.abner-package`: a pipeline with everything it needs to render, in one
//! file. A stored (uncompressed: video does not compress further) zip:
//!
//! ```text
//! pipeline.abner-pipeline     the document, flattened onto its original;
//!                             `source.path` is the member below
//! media/<original name>       the original, byte for byte
//! masks/<stage>/<input>.png   each mask as an 8-bit grey PNG, to look at or
//!                             edit; on open a PNG replaces the document's copy
//! ```
//!
//! Opening one unpacks the media once into the cache (`unpack_dir`), keyed by
//! the original's quick hash, and restores the pipeline onto it there.
use crate::pipeline::{Document, EXTENSION as PIPELINE_EXTENSION};
use anyhow::{Context, Result, ensure};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub(crate) const EXTENSION: &str = "abner-package";
const DOCUMENT: &str = "pipeline.abner-pipeline";

pub(crate) fn is_package_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
}

/// A member name for any text: separators, `%` and a leading dot escaped,
/// so no name can climb out of its folder; nothing collapses.
fn member(text: &str) -> String {
    text.bytes().enumerate().map(|(i, b)| {
        let plain = b.is_ascii_alphanumeric() || b"-_ ".contains(&b) || (b == b'.' && i > 0);
        if plain { (b as char).to_string() } else { format!("%{b:02X}") }
    }).collect()
}

fn unmember(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| name.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => { out.push(v); i += 3; }
            None => { out.push(bytes[i]); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn grey_png(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(out)
}

/// A grey PNG's samples at `width`×`height`, coverage kept (no threshold).
fn read_grey(bytes: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size().context("PNG too large")?];
    let info = reader.next_frame(&mut buf)?;
    ensure!((info.width, info.height) == (width, height),
        "mask PNG is {}×{}, the mask is {width}×{height}", info.width, info.height);
    let n = info.color_type.samples();
    Ok(buf[..info.buffer_size()].chunks_exact(n).map(|p| if n >= 3 {
        ((p[0] as u32 * 54 + p[1] as u32 * 183 + p[2] as u32 * 19) >> 8) as u8
    } else { p[0] }).collect())
}

/// Write `doc` (flattened where it composes) and its original to `out`.
/// The original must be findable (`Source::locate`). Returns what the caller
/// should hear: the reason a lineage did not flatten, if it did not.
pub(crate) fn write(out: &Path, doc: &Document) -> Result<Vec<String>> {
    let (mut doc, reason) = doc.flatten_or_last();
    let mut notes: Vec<String> = reason.into_iter()
        .map(|r| format!("Packaged the last step only, with {} as its source: {r}", doc.source.name)).collect();
    let original = doc.source.locate(&[]).with_context(|| format!("the original {} was not found", doc.source.name))?;
    let name = format!("media/{}", member(&doc.source.name));
    doc.source.path = PathBuf::from(&name);
    let masks: Vec<(String, u32, u32, Vec<u8>)> = match &doc.operation {
        crate::encode_recovery::Operation::Export(e) => e.inputs.bindings.iter().flat_map(|(stage, inputs)| {
            inputs.iter().filter_map(move |(key, b)| {
                let m = b.mask.as_ref()?;
                let [w, h] = b.dimensions;
                (m.len() == w * h).then(|| (format!("masks/{}/{}.png", member(stage), member(key)), w as u32, h as u32, m.to_vec()))
            })
        }).collect(),
        _ => vec![],
    };
    let tmp = out.with_extension(format!("{EXTENSION}.tmp.{}", std::process::id()));
    let result = (|| -> Result<()> {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&tmp)?);
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored).large_file(true);
        zip.start_file(DOCUMENT, stored)?;
        zip.write_all(&serde_json::to_vec_pretty(&doc)?)?;
        for (path, w, h, pixels) in &masks {
            zip.start_file(path.as_str(), stored)?;
            zip.write_all(&grey_png(*w, *h, pixels)?)?;
        }
        zip.start_file(name.as_str(), stored)?;
        let copied = std::io::copy(&mut std::fs::File::open(&original)?, &mut zip)?;
        ensure!(copied == doc.source.size, "{} changed while it was packaged", original.display());
        zip.finish()?.sync_all()?;
        std::fs::rename(&tmp, out)?;
        Ok(())
    })();
    if result.is_err() { let _ = std::fs::remove_file(&tmp); }
    result?;
    if doc.source.blake3.is_none() { notes.push("The original's whole-file hash was not recorded".into()); }
    Ok(notes)
}

/// The document inside a package, its masks replaced by the package's PNGs,
/// with `source.path` still naming the member.
pub(crate) fn read_document(path: &Path) -> Result<Document> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?)?;
    let mut bytes = Vec::new();
    zip.by_name(DOCUMENT).context("not an Abner package (no pipeline)")?.read_to_end(&mut bytes)?;
    let mut doc = Document::from_json(&bytes)?;
    if let crate::encode_recovery::Operation::Export(e) = &mut doc.operation {
        for (stage, inputs) in e.inputs.bindings.iter_mut() {
            for (key, b) in inputs.iter_mut() {
                let name = format!("masks/{}/{}.png", member(stage), member(key));
                let Ok(mut f) = zip.by_name(&name) else { continue };
                let mut png = Vec::new();
                f.read_to_end(&mut png)?;
                let [w, h] = b.dimensions;
                b.mask = Some(std::sync::Arc::new(read_grey(&png, w as u32, h as u32).with_context(|| name.clone())?));
                b.revision += 1;
            }
        }
    }
    Ok(doc)
}

/// Where a package's media unpacks: the cache, by the original's quick hash.
pub(crate) fn unpack_dir(doc: &Document) -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let base = if cfg!(target_os = "macos") { home()?.join("Library/Caches") } else {
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| home().map(|h| h.join(".cache")))?
    };
    Some(base.join("abner/packages").join(&doc.source.quick))
}

/// Open a package: its document with `source.path` on the unpacked original
/// in `dir` (unpacked now unless a matching copy is already there).
pub(crate) fn open(path: &Path, dir: Option<&Path>) -> Result<Document> {
    let mut doc = read_document(path)?;
    let dir = match dir { Some(d) => d.to_owned(), None => unpack_dir(&doc).context("no cache directory")? };
    let member_name = doc.source.path.to_string_lossy().into_owned();
    ensure!(member_name.starts_with("media/") && !member_name.contains(".."), "bad media member {member_name}");
    let dest = dir.join(unmember(&member_name["media/".len()..]));
    if !doc.source.matches(&dest) {
        std::fs::create_dir_all(&dir)?;
        let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)?;
        let mut media = zip.by_name(&member_name).with_context(|| format!("{member_name} missing from the package"))?;
        let tmp = dest.with_extension("unpack.tmp");
        let result = (|| -> Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            std::io::copy(&mut media, &mut f)?;
            f.sync_all()?;
            std::fs::rename(&tmp, &dest)?;
            Ok(())
        })();
        if result.is_err() { let _ = std::fs::remove_file(&tmp); }
        result?;
        ensure!(doc.source.matches(&dest), "the packaged original does not match its recorded hash");
    }
    doc.source.path = dest;
    Ok(doc)
}

/// Where `abner pipeline package` writes by default: beside `from`.
pub(crate) fn default_out(from: &Path) -> PathBuf {
    let stem = from.file_name().unwrap_or_default().to_string_lossy();
    let stem = stem.strip_suffix(&format!(".{PIPELINE_EXTENSION}")).unwrap_or(&stem).to_owned();
    from.with_file_name(format!("{stem}.{EXTENSION}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode_recovery::{Export, Operation, Recipe};

    #[test]
    fn a_package_carries_its_original_and_editable_masks() {
        let dir = std::env::temp_dir().join(format!("abner-package-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("camera clip.mp4");
        std::fs::copy("assets/banner/background-02-loop.mp4", &source).unwrap();
        let mut inputs = crate::spatial::JobInputs::default();
        inputs.bindings.entry("stage/one".into()).or_default().insert("mask".into(), abner_processor_api::SpatialBinding {
            dimensions: [4, 2], crop: None, mask: Some(std::sync::Arc::new(vec![0, 64, 128, 255, 255, 255, 0, 0])), revision: 1,
        });
        let export = Export { keeps: vec![(0.5, 2.)], chapters: None, inputs, chain: vec![("stage/one".into(), serde_json::json!({}))],
            container: crate::export_page::Container::Mkv, prores: false, lossless: false, bitrate_mbps: 40, crop: None };
        let recipe = Recipe::new(&source, &dir.join("out.mkv"), Operation::Export(export)).unwrap();
        let doc = Document::for_recipe(&recipe, None, None).unwrap();
        let pkg = dir.join("job.abner-package");
        assert!(write(&pkg, &doc).unwrap().is_empty());

        // Edit a mask in the package, as someone with an image editor would.
        let edited = dir.join("edited.abner-package");
        {
            let mut src = zip::ZipArchive::new(std::fs::File::open(&pkg).unwrap()).unwrap();
            let mut out = zip::ZipWriter::new(std::fs::File::create(&edited).unwrap());
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
            for i in 0..src.len() {
                let mut f = src.by_index(i).unwrap();
                let name = f.name().unwrap().into_owned();
                out.start_file(name.as_str(), opts).unwrap();
                if name == "masks/stage%2Fone/mask.png" {
                    out.write_all(&grey_png(4, 2, &[255; 8]).unwrap()).unwrap();
                } else {
                    std::io::copy(&mut f, &mut out).unwrap();
                }
            }
            out.finish().unwrap();
        }
        let unpacked = dir.join("unpacked");
        let opened = open(&edited, Some(&unpacked)).unwrap();
        assert_eq!(opened.source.path, unpacked.join("camera clip.mp4"));
        assert!(opened.source.verify(&opened.source.path).unwrap());
        let Operation::Export(e) = &opened.operation else { panic!() };
        assert_eq!(e.inputs.bindings["stage/one"]["mask"].mask.as_deref().unwrap().as_slice(), [255; 8]);
        assert_eq!(e.keeps, vec![(0.5, 2.)]);
        // The untouched package keeps the document's mask, coverage and all.
        let Operation::Export(e) = &read_document(&pkg).unwrap().operation else { panic!() };
        assert_eq!(e.inputs.bindings["stage/one"]["mask"].mask.as_deref().unwrap().as_slice(), [0, 64, 128, 255, 255, 255, 0, 0]);
        // A second open reuses the unpacked copy.
        let before = std::fs::metadata(unpacked.join("camera clip.mp4")).unwrap().modified().unwrap();
        open(&edited, Some(&unpacked)).unwrap();
        assert_eq!(std::fs::metadata(unpacked.join("camera clip.mp4")).unwrap().modified().unwrap(), before);
        assert_eq!(unmember(&member("a/b%c.mp4")), "a/b%c.mp4");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
