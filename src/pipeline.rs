//! Pipeline documents: how an output was made from its original, so the
//! original can be found again and the pipeline restored or re-run.
//!
//! One document, three homes:
//! - embedded in a Matroska output as the global tag `ABNER_PIPELINE`
//!   (`embed`), written once the export has finished;
//! - a standalone `.abner-pipeline` file (`save`), which needs no render: it
//!   can be shipped on its own to wherever the original might be and matched
//!   against files there by hash (`abner pipeline find`);
//! - the interrupted-encode recipe (`encode_recovery::Recipe`) already holds
//!   the same `Operation`, so a document is that recipe plus identity.
//!
//! The source is identified by name, size and two BLAKE3 hashes: `quick`
//! (the size and the first and last MiB, cheap enough to test every file of
//! the right size in a folder) and `blake3` (the whole file, the proof).
//!
//! When the source was itself an Abner output, its own document rides along as
//! `parent`, so the lineage reaches back to the camera original. `flatten`
//! folds a lineage into one step on the original where the steps compose.
use crate::encode_recovery::{Export, Operation, Recipe};
use crate::export_page::Container;
use anyhow::{Context, Result, bail, ensure};
use frontload::mkv::edit as fastmkv;
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub(crate) const FORMAT: &str = "abner-pipeline";
pub(crate) const VERSION: u32 = 1;
pub(crate) const EXTENSION: &str = "abner-pipeline";
/// The Matroska global tag holding the document as compact JSON.
pub(crate) const TAG: &str = "ABNER_PIPELINE";
/// Readable beside it in any tag viewer (`ffprobe`, `mkvinfo`).
pub(crate) const TAG_SOURCE: &str = "ABNER_SOURCE";
pub(crate) const TAG_SOURCE_HASH: &str = "ABNER_SOURCE_BLAKE3";
/// A tag this module writes: never carried from a source to an output.
pub(crate) fn is_pipeline_tag(name: &str) -> bool {
    matches!(name, TAG | TAG_SOURCE | TAG_SOURCE_HASH)
}
const QUICK_SPAN: u64 = 1 << 20;
const EPS: f64 = 1e-6;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Source {
    /// The file name, the first thing to search for.
    pub name: String,
    /// Where it was when the pipeline ran.
    pub path: PathBuf,
    pub size: u64,
    /// BLAKE3 of the size and the first and last MiB.
    pub quick: String,
    /// BLAKE3 of the whole file. Absent only where it was not computed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub codec: String,
}

/// A processor the pipeline used, as the registry described it then.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Processor {
    pub id: String,
    pub name: String,
    /// BLAKE3 (16 hex digits) of its settings schema: a different value means
    /// the processor's settings changed since, and so may its output.
    pub schema: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Document {
    pub format: String,
    pub version: u32,
    /// The build that wrote it (`0.1.0 · 4fd1bdf · 2026-12-13 11:20`).
    pub abner: String,
    /// Unix seconds.
    pub created: u64,
    pub source: Source,
    /// The output's file name when it was written, for the lineage's sake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub operation: Operation,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub processors: Vec<Processor>,
    /// The source's own document, when the source is an Abner output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Box<Document>>,
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Document").field("source", &self.source.name).field("output", &self.output)
            .field("depth", &self.depth()).finish_non_exhaustive()
    }
}

pub(crate) fn build_label() -> String {
    env!("ABNER_BUILD").to_owned()
}

fn hex(hash: blake3::Hash, digits: usize) -> String {
    hash.to_hex()[..digits].to_owned()
}

/// BLAKE3 of the size and the first and last `QUICK_SPAN` bytes.
pub(crate) fn quick_hash(path: &Path) -> Result<(u64, String)> {
    let mut f = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let size = f.metadata()?.len();
    let mut h = blake3::Hasher::new();
    h.update(&size.to_le_bytes());
    let mut buf = vec![0; QUICK_SPAN.min(size) as usize];
    f.read_exact(&mut buf)?;
    h.update(&buf);
    if size > QUICK_SPAN {
        let tail = QUICK_SPAN.min(size - QUICK_SPAN);
        f.seek(SeekFrom::Start(size - tail))?;
        buf.resize(tail as usize, 0);
        f.read_exact(&mut buf)?;
        h.update(&buf);
    }
    Ok((size, hex(h.finalize(), 32)))
}

/// BLAKE3 of the whole file, streamed.
pub(crate) fn full_hash(path: &Path) -> Result<String> {
    let mut h = blake3::Hasher::new();
    h.update_reader(std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?)?;
    Ok(h.finalize().to_hex().to_string())
}

impl Source {
    /// Identify `path`; `full` also reads the whole file for `blake3`.
    pub(crate) fn identify(path: &Path, info: Option<&crate::probe::VideoInfo>, full: bool) -> Result<Self> {
        let path = std::path::absolute(path)?;
        let (size, quick) = quick_hash(&path)?;
        Ok(Self {
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            blake3: if full { Some(full_hash(&path)?) } else { None },
            size,
            quick,
            duration: info.map_or(0., |i| i.duration),
            width: info.map_or(0, |i| i.width),
            height: info.map_or(0, |i| i.height),
            codec: info.map(|i| i.codec.clone()).unwrap_or_default(),
            path,
        })
    }

    /// Size and quick hash agree: the file is this source unless its middle
    /// was edited in place. `verify` settles that with the full hash.
    pub(crate) fn matches(&self, path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == self.size)
            && quick_hash(path).is_ok_and(|(_, q)| q == self.quick)
    }

    /// The full hash agrees (or there is none to compare, and `matches` does).
    pub(crate) fn verify(&self, path: &Path) -> Result<bool> {
        if !self.matches(path) { return Ok(false); }
        Ok(match &self.blake3 { Some(h) => full_hash(path)? == *h, None => true })
    }

    /// Where the source is now: its recorded path, a same-named file in one
    /// of `near`, or any file of its size and quick hash directly in `near`.
    pub(crate) fn locate(&self, near: &[&Path]) -> Option<PathBuf> {
        if self.matches(&self.path) { return Some(self.path.clone()); }
        let mut dirs: Vec<&Path> = near.to_vec();
        if let Some(p) = self.path.parent() { dirs.push(p); }
        for dir in &dirs {
            let named = dir.join(&self.name);
            if self.matches(&named) { return Some(named); }
        }
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            for e in entries.flatten() {
                let p = e.path();
                if e.metadata().is_ok_and(|m| m.is_file() && m.len() == self.size) && self.matches(&p) {
                    return Some(p);
                }
            }
        }
        None
    }

    /// Every file under `roots` (recursively) that is this source by size and
    /// quick hash: the file-server search.
    pub(crate) fn find(&self, roots: &[PathBuf]) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut stack: Vec<PathBuf> = roots.to_vec();
        while let Some(dir) = stack.pop() {
            if dir.is_file() {
                if self.matches(&dir) { found.push(dir); }
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for e in entries.flatten() {
                let Ok(kind) = e.file_type() else { continue };
                if kind.is_dir() {
                    stack.push(e.path());
                } else if kind.is_file() && e.metadata().is_ok_and(|m| m.len() == self.size) && self.matches(&e.path()) {
                    found.push(e.path());
                }
            }
        }
        found.sort();
        found
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The registry's description of each processor `op` runs.
pub(crate) fn processors_of(op: &Operation, registry: &abner_processor_api::Registry) -> Vec<Processor> {
    let Operation::Export(e) = op else { return Vec::new() };
    let mut ids: Vec<&str> = e.chain.iter().map(|(id, _)| id.as_str()).collect();
    ids.extend(e.inputs.pipelines.iter().flat_map(|p| p.stages.iter().map(|(id, _)| id.as_str())));
    let descriptors = registry.descriptors();
    let mut out: Vec<Processor> = Vec::new();
    for id in ids {
        if out.iter().any(|p| p.id == id) { continue; }
        let Some(d) = descriptors.iter().find(|d| d.id == id) else {
            out.push(Processor { id: id.to_owned(), name: String::new(), schema: String::new() });
            continue;
        };
        out.push(Processor { id: d.id.clone(), name: d.name.clone(), schema: schema_hash(&d.settings_schema) });
    }
    out
}

fn schema_hash(schema: &serde_json::Value) -> String {
    hex(blake3::hash(&serde_json::to_vec(schema).unwrap_or_default()), 16)
}

impl Document {
    /// The document for `recipe`, read off the source as it is now. Reads the
    /// whole source for its hash, so run it on a worker. The source's own
    /// embedded document, if it has one, becomes `parent`.
    pub(crate) fn for_recipe(recipe: &Recipe, info: Option<&crate::probe::VideoInfo>,
        registry: Option<&abner_processor_api::Registry>) -> Result<Self> {
        let source = Source::identify(&recipe.source, info, true)?;
        let parent = match read_embedded(&recipe.source) {
            Ok(p) => p.map(Box::new),
            Err(e) => { log::warn!("{}: pipeline tag not read: {e:#}", recipe.source.display()); None }
        };
        Ok(Self {
            format: FORMAT.into(),
            version: VERSION,
            abner: build_label(),
            created: now(),
            source,
            output: recipe.dest.file_name().map(|n| n.to_string_lossy().into_owned()),
            processors: registry.map(|r| processors_of(&recipe.operation, r)).unwrap_or_default(),
            operation: recipe.operation.clone(),
            parent,
        })
    }

    pub(crate) fn from_json(bytes: &[u8]) -> Result<Self> {
        let doc: Self = serde_json::from_slice(bytes).context("not an Abner pipeline")?;
        ensure!(doc.format == FORMAT, "not an Abner pipeline (format {:?})", doc.format);
        ensure!(doc.version <= VERSION, "pipeline version {} is newer than this Abner reads ({VERSION})", doc.version);
        Ok(doc)
    }

    pub(crate) fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a pipeline serializes")
    }

    pub(crate) fn load(path: &Path) -> Result<Self> {
        Self::from_json(&std::fs::read(path).with_context(|| format!("read {}", path.display()))?)
    }

    /// Write a `.abner-pipeline` file: temp file, then rename.
    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension(format!("{EXTENSION}.tmp.{}", std::process::id()));
        let result = (|| {
            std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
            std::fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() { let _ = std::fs::remove_file(&tmp); }
        result
    }

    /// How many steps reach back to the first original.
    pub(crate) fn depth(&self) -> usize {
        1 + self.parent.as_ref().map_or(0, |p| p.depth())
    }

    /// The original at the far end of the lineage.
    pub(crate) fn origin(&self) -> &Source {
        self.parent.as_ref().map_or(&self.source, |p| p.origin())
    }

    /// What would differ if this ran here now: processors missing from
    /// `registry` or whose settings schema changed, and a different build.
    /// Empty means nothing is known to differ.
    pub(crate) fn mismatches(&self, registry: &abner_processor_api::Registry) -> Vec<String> {
        let mut out = Vec::new();
        let now = processors_of(&self.operation, registry);
        for p in &self.processors {
            let label = if p.name.is_empty() { p.id.clone() } else { format!("{} ({})", p.name, p.id) };
            match now.iter().find(|n| n.id == p.id) {
                Some(n) if n.schema.is_empty() => out.push(format!("Missing processor: {label}")),
                Some(n) if !p.schema.is_empty() && n.schema != p.schema =>
                    out.push(format!("{label} has changed its settings since this pipeline ran; its output may differ")),
                None => out.push(format!("Missing processor: {label}")),
                _ => {}
            }
        }
        // A stage the document ran but did not list (an older writer).
        for n in now.iter().filter(|n| n.schema.is_empty() && !self.processors.iter().any(|p| p.id == n.id)) {
            out.push(format!("Missing processor: {}", n.id));
        }
        let build = build_label();
        let version = |b: &str| b.split(" · ").take(2).collect::<Vec<_>>().join(" · ");
        if version(&self.abner) != version(&build) {
            out.push(format!("Written by Abner {}; this is {}", self.abner, build));
        }
        out
    }

    /// One step on the first original, where the lineage composes; the
    /// reason it does not, otherwise.
    pub(crate) fn flatten(&self) -> std::result::Result<Self, String> {
        let Some(parent) = &self.parent else { return Ok(self.clone()) };
        let parent = parent.flatten()?;
        let child = as_export(&self.operation, self.source.duration, self.output.as_deref())
            .ok_or("this step cannot be expressed as an export")?;
        let first = as_export(&parent.operation, parent.source.duration, parent.output.as_deref())
            .ok_or("the earlier step cannot be expressed as an export")?;
        let operation = Operation::Export(compose(&first, &child)?);
        let mut processors = parent.processors.clone();
        for p in &self.processors {
            if !processors.iter().any(|q| q.id == p.id) { processors.push(p.clone()); }
        }
        Ok(Self {
            format: FORMAT.into(),
            version: VERSION,
            abner: self.abner.clone(),
            created: self.created,
            source: parent.source,
            output: self.output.clone(),
            operation,
            processors,
            parent: None,
        })
    }

    /// The flattened document, or the latest step alone with the reason it
    /// could not be flattened.
    pub(crate) fn flatten_or_last(&self) -> (Self, Option<String>) {
        match self.flatten() {
            Ok(doc) => (doc, None),
            Err(reason) => (Self { parent: None, ..self.clone() }, Some(reason)),
        }
    }

    /// The step as an Export, the form the app restores.
    pub(crate) fn export(&self) -> Option<Export> {
        as_export(&self.operation, self.source.duration, self.output.as_deref())
    }
}

fn container_for(output: Option<&str>) -> Container {
    match output.and_then(|o| Path::new(o).extension()).map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref() {
        Some("mov") => Container::Mov,
        Some("mp4" | "m4v") => Container::Mp4,
        Some("webp") => Container::Webp,
        _ => Container::Mkv,
    }
}

/// Any operation as the Export that does the same to the picture and the
/// timeline. A GOP repair only re-encodes around cut points, so as a step it
/// is the whole file, copied.
pub(crate) fn as_export(op: &Operation, duration: f64, output: Option<&str>) -> Option<Export> {
    let container = container_for(output);
    let whole = || vec![(0., duration)];
    let base = |keeps: Vec<(f64, f64)>, chapters, lossless| Export {
        keeps, chapters, inputs: Default::default(), chain: vec![], container,
        prores: false, lossless, bitrate_mbps: 40, crop: None,
    };
    Some(match op {
        Operation::Export(e) => e.clone(),
        Operation::Cut { keeps, snap, chapters, .. } =>
            base(keeps.clone(), chapters.clone(), *snap == crate::cut::Snap::Keyframe),
        Operation::Timeline { keeps, chapters, .. } => base(keeps.clone(), chapters.clone(), true),
        Operation::Repair { .. } => base(whole(), None, true),
        Operation::Crop { rect } => Export { crop: Some(*rect), prores: true, ..base(whole(), None, false) },
    })
}

/// Output time ranges `child` of the timeline `parent` keeps, as source time.
pub(crate) fn map_keeps(parent: &[(f64, f64)], child: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for &(a, b) in child {
        let mut at = 0.;
        for &(s, e) in parent {
            let len = e - s;
            let (lo, hi) = (a.max(at), b.min(at + len));
            if hi - lo > EPS {
                let range = (s + lo - at, s + hi - at);
                match out.last_mut() {
                    Some(last) if (last.1 - range.0).abs() <= EPS => last.1 = range.1,
                    _ => out.push(range),
                }
            }
            at += len;
        }
    }
    out
}

/// A time on the output of `keeps`, as source time.
fn map_time(keeps: &[(f64, f64)], t: f64) -> f64 {
    let mut at = 0.;
    for &(s, e) in keeps {
        if t <= at + (e - s) + EPS { return s + (t - at).max(0.); }
        at += e - s;
    }
    keeps.last().map_or(t, |k| k.1)
}

/// `second` run on the output of `first`, as one export of `first`'s source.
pub(crate) fn compose(first: &Export, second: &Export) -> std::result::Result<Export, String> {
    let processed = !first.chain.is_empty() || !first.inputs.pipelines.is_empty();
    if second.crop.is_some() && processed {
        return Err("the later crop was drawn on processed frames".into());
    }
    if !second.inputs.bindings.is_empty() && (processed || first.crop.is_some()) {
        return Err("the later masks were drawn on the earlier step's frames".into());
    }
    if !second.inputs.crops.is_empty() && (processed || first.crop.is_some() || !first.inputs.crops.is_empty()) {
        return Err("the later clip crops apply to the earlier step's frames".into());
    }
    if !second.inputs.pipelines.is_empty() && (processed || !first.inputs.crops.is_empty()) {
        return Err("the later segment pipelines follow the earlier processing".into());
    }
    if !first.inputs.crops.is_empty() && (second.crop.is_some() || !second.chain.is_empty()) {
        return Err("the earlier clip crops letterbox the frames the later step sees".into());
    }
    let ids = |e: &Export| e.chain.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
    if ids(first).iter().any(|id| ids(second).contains(id))
        && (!first.inputs.bindings.is_empty() || !second.inputs.bindings.is_empty()) {
        return Err("the same processor runs in both steps with its own masks".into());
    }
    let keeps = map_keeps(&first.keeps, &second.keeps);
    if keeps.is_empty() { return Err("the later step keeps none of the earlier output".into()); }
    let crop = match (first.crop, second.crop) {
        (Some((x, y, _, _)), Some((cx, cy, cw, ch))) => Some((x + cx, y + cy, cw, ch)),
        (a, b) => b.or(a),
    };
    let chapters = match &second.chapters {
        Some(list) => Some(list.iter().map(|c| {
            let mut c = c.clone();
            c.start = map_time(&first.keeps, c.start);
            c
        }).collect()),
        None => first.chapters.clone(),
    };
    let mut inputs = first.inputs.clone();
    inputs.bindings.extend(second.inputs.bindings.clone());
    inputs.crops.extend(second.inputs.crops.iter().map(|c| {
        let mut c = c.clone();
        c.start = map_time(&first.keeps, c.start);
        c.end = map_time(&first.keeps, c.end);
        c
    }));
    inputs.pipelines.extend(second.inputs.pipelines.iter().map(|p| {
        let mut p = p.clone();
        p.start = map_time(&first.keeps, p.start);
        p.end = map_time(&first.keeps, p.end);
        p
    }));
    let mut chain = first.chain.clone();
    chain.extend(second.chain.iter().cloned());
    let lossless = second.lossless && chain.is_empty() && crop.is_none() && inputs.crops.is_empty() && inputs.pipelines.is_empty();
    Ok(Export { keeps, chapters, inputs, chain, crop, lossless, ..second.clone() })
}

/// The document a media file carries, if any. Matroska only for now.
pub(crate) fn read_embedded(path: &Path) -> Result<Option<Document>> {
    if !is_matroska(path) { return Ok(None); }
    let meta = fastmkv::read(path)?;
    meta.get(TAG).map(|json| Document::from_json(json.as_bytes())).transpose()
}

/// A `.abner-pipeline` file or the document a media file carries.
pub(crate) fn read_any(path: &Path) -> Result<Option<Document>> {
    if is_pipeline_file(path) { Document::load(path).map(Some) }
    else if crate::package::is_package_file(path) { crate::package::read_document(path).map(Some) }
    else { read_embedded(path) }
}

pub(crate) fn is_pipeline_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
}

fn is_matroska(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mkv") || e.eq_ignore_ascii_case("webm"))
}

/// Write `doc` into the finished output at `dest`. Matroska gets the tag; for
/// any other container nothing is written and `false` comes back.
pub(crate) fn embed(dest: &Path, doc: &Document) -> Result<bool> {
    if !is_matroska(dest) { return Ok(false); }
    let mut file = fastmkv::open(dest)?;
    file.set(TAG, &doc.to_json())?;
    file.set(TAG_SOURCE, &doc.origin().name)?;
    if let Some(hash) = &doc.origin().blake3 { file.set(TAG_SOURCE_HASH, hash)?; }
    match file.plan() {
        Ok(plan) => plan.apply()?,
        Err(e) if e.kind() == Some(fastmkv::Kind::NeedsReseat) => {
            let tmp = dest.with_extension(format!("pipeline-tmp.{}", std::process::id()));
            let result = file.reseat(&tmp, fastmkv::Padding::default()).map_err(anyhow::Error::from)
                .and_then(|_| std::fs::rename(&tmp, dest).map_err(anyhow::Error::from));
            if result.is_err() { let _ = std::fs::remove_file(&tmp); }
            result?;
        }
        Err(e) => bail!(e),
    }
    Ok(true)
}

/// After a job wrote `dest` from `recipe`: build the document and embed it.
/// Never fails the job; what went wrong comes back as a warning line.
pub(crate) fn stamp(recipe: &Recipe, dest: &Path, info: Option<&crate::probe::VideoInfo>,
    registry: Option<&abner_processor_api::Registry>) -> Option<String> {
    if !is_matroska(dest) { return None; }
    let mut recipe = recipe.clone();
    recipe.dest = dest.to_owned();
    let result = Document::for_recipe(&recipe, info, registry).and_then(|doc| embed(dest, &doc));
    result.err().map(|e| format!("Pipeline not recorded in {}: {e:#}", dest.display()))
}

pub(crate) const CLI_USAGE: &str = "\
abner pipeline show FILE [--flat]     print the pipeline a media file or .abner-pipeline holds
abner pipeline save MEDIA [OUT]       write a media file's pipeline to OUT (default MEDIA.abner-pipeline)
abner pipeline find FILE DIR... [--verify]
                                      list files under DIRs that are FILE's original (size + quick
                                      hash; --verify also compares the whole-file BLAKE3)
abner pipeline check FILE             what would differ running it here (processors, build)
abner pipeline package FILE [OUT]     FILE's pipeline, its original and mask PNGs as one .abner-package
abner pipeline unpack PKG [DIR]       unpack a package's original (default: Abner's cache); print its path
";

/// `abner pipeline …`: true when the arguments were this subcommand.
pub(crate) fn cli(registry: &abner_processor_api::Registry) -> Result<bool> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("pipeline") { return Ok(false); }
    let flag = |f: &str| args.iter().any(|a| a == f);
    let plain: Vec<&String> = args[1..].iter().filter(|a| !a.starts_with("--")).collect();
    let doc = |path: &String| -> Result<Document> {
        read_any(Path::new(path))?.with_context(|| format!("{path} carries no Abner pipeline"))
    };
    match plain.first().map(|s| s.as_str()) {
        Some("show") if plain.len() == 2 => {
            let mut d = doc(plain[1])?;
            if flag("--flat") { d = d.flatten().map_err(|e| anyhow::anyhow!("cannot flatten: {e}"))?; }
            println!("{}", serde_json::to_string_pretty(&d)?);
        }
        Some("save") if (2..=3).contains(&plain.len()) => {
            let d = doc(plain[1])?;
            let out = plain.get(2).map(PathBuf::from).unwrap_or_else(|| {
                let mut name = Path::new(plain[1]).as_os_str().to_os_string();
                name.push(format!(".{EXTENSION}"));
                PathBuf::from(name)
            });
            d.save(&out)?;
            println!("{}", out.display());
        }
        Some("find") if plain.len() >= 3 => {
            let d = doc(plain[1])?;
            let roots: Vec<PathBuf> = plain[2..].iter().map(PathBuf::from).collect();
            let mut any = false;
            for p in d.origin().find(&roots) {
                if flag("--verify") && !d.origin().verify(&p)? { continue; }
                println!("{}", p.display());
                any = true;
            }
            if !any { bail!("{} not found", d.origin().name); }
        }
        Some("package") if (2..=3).contains(&plain.len()) => {
            let d = doc(plain[1])?;
            let out = plain.get(2).map(PathBuf::from).unwrap_or_else(|| crate::package::default_out(Path::new(plain[1])));
            for note in crate::package::write(&out, &d)? { eprintln!("{note}"); }
            println!("{}", out.display());
        }
        Some("unpack") if (2..=3).contains(&plain.len()) => {
            let d = crate::package::open(Path::new(plain[1]), plain.get(2).map(Path::new))?;
            println!("{}", d.source.path.display());
        }
        Some("check") if plain.len() == 2 => {
            let (d, reason) = doc(plain[1])?.flatten_or_last();
            if let Some(r) = reason { println!("Only the last step restores: {r}"); }
            let m = d.mismatches(registry);
            if m.is_empty() { println!("Nothing known to differ."); }
            for line in m { println!("{line}"); }
        }
        _ => { eprint!("{CLI_USAGE}"); bail!("usage"); }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn export(keeps: Vec<(f64, f64)>) -> Export {
        Export { keeps, chapters: None, inputs: Default::default(), chain: vec![], container: Container::Mkv,
            prores: false, lossless: true, bitrate_mbps: 40, crop: None }
    }

    #[test]
    fn keeps_of_keeps_map_back_to_the_original() {
        // The first step keeps 10–20 and 30–40: twenty seconds of output.
        let parent = [(10., 20.), (30., 40.)];
        // The second keeps 5–15 of that, across the first step's join.
        assert_eq!(map_keeps(&parent, &[(5., 15.)]), vec![(15., 20.), (30., 35.)]);
        assert_eq!(map_keeps(&parent, &[(0., 20.)]), vec![(10., 20.), (30., 40.)]);
        assert_eq!(map_keeps(&[(0., 100.)], &[(1., 2.), (2., 3.)]), vec![(1., 3.)]);
        assert!(map_keeps(&parent, &[(25., 30.)]).is_empty());
    }

    #[test]
    fn chains_concatenate_and_crops_offset() {
        let mut a = export(vec![(0., 60.)]);
        a.chain = vec![("denoise".into(), serde_json::json!({"strength": 2}))];
        a.lossless = false;
        let mut b = export(vec![(10., 20.)]);
        b.chain = vec![("upscale".into(), serde_json::json!({"scale": "2x"}))];
        let c = compose(&a, &b).unwrap();
        assert_eq!(c.chain.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["denoise", "upscale"]);
        assert_eq!(c.keeps, vec![(10., 20.)]);
        assert!(!c.lossless);

        let mut a = export(vec![(0., 60.)]);
        a.crop = Some((100, 50, 800, 600));
        let mut b = export(vec![(0., 60.)]);
        b.crop = Some((10, 20, 300, 200));
        assert_eq!(compose(&a, &b).unwrap().crop, Some((110, 70, 300, 200)));
    }

    #[test]
    fn a_crop_after_processing_refuses_to_flatten() {
        let mut a = export(vec![(0., 60.)]);
        a.chain = vec![("upscale".into(), serde_json::json!({}))];
        let mut b = export(vec![(0., 60.)]);
        b.crop = Some((0, 0, 10, 10));
        assert!(compose(&a, &b).err().unwrap().contains("processed frames"));
    }

    fn doc(source: &str, op: Operation, output: &str, parent: Option<Document>) -> Document {
        Document {
            format: FORMAT.into(), version: VERSION, abner: build_label(), created: 0,
            source: Source { name: source.into(), path: PathBuf::from("/m").join(source), size: 1, quick: "q".into(),
                blake3: None, duration: 60., width: 1920, height: 1080, codec: "h264".into() },
            output: Some(output.into()), operation: op, processors: vec![], parent: parent.map(Box::new),
        }
    }

    #[test]
    fn a_lineage_flattens_onto_the_first_original() {
        let cut = doc("camera.mov", Operation::Cut { video_only: false, keeps: vec![(10., 50.)], snap: crate::cut::Snap::Keyframe, chapters: Some(vec![]) },
            "camera.cut.mkv", None);
        let mut e = export(vec![(5., 15.)]);
        e.chain = vec![("denoise".into(), serde_json::json!({}))];
        e.lossless = false;
        let second = doc("camera.cut.mkv", Operation::Export(e), "final.mkv", Some(cut));
        assert_eq!(second.depth(), 2);
        assert_eq!(second.origin().name, "camera.mov");
        let flat = second.flatten().unwrap();
        assert!(flat.parent.is_none());
        assert_eq!(flat.source.name, "camera.mov");
        let Operation::Export(e) = &flat.operation else { panic!() };
        assert_eq!(e.keeps, vec![(15., 25.)]);
        assert_eq!(e.chain.len(), 1);
        // And it survives the round trip through JSON.
        let again = Document::from_json(second.to_json().as_bytes()).unwrap();
        assert_eq!(again.parent.as_ref().unwrap().source.name, "camera.mov");
    }

    #[test]
    fn sources_are_found_by_hash_not_name() {
        let dir = std::env::temp_dir().join(format!("abner-pipeline-find-{}", std::process::id()));
        let sub = dir.join("deep/er");
        std::fs::create_dir_all(&sub).unwrap();
        let original = dir.join("original.bin");
        let bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(&original, &bytes).unwrap();
        let source = Source::identify(&original, None, true).unwrap();
        // Renamed and moved: found by size and quick hash, verified whole.
        let moved = sub.join("renamed.bin");
        std::fs::rename(&original, &moved).unwrap();
        // Same size, different middle: the quick hash misses the change,
        // the full hash catches it.
        let mut edited = bytes.clone();
        edited[1_500_000] ^= 1;
        std::fs::write(dir.join("edited.bin"), &edited).unwrap();
        let mut other = bytes.clone();
        other[0] ^= 1;
        std::fs::write(dir.join("other.bin"), &other).unwrap();
        let found = source.find(&[dir.clone()]);
        assert_eq!(found, vec![dir.join("deep/er/renamed.bin"), dir.join("edited.bin")]);
        assert!(source.verify(&moved).unwrap());
        assert!(!source.verify(&dir.join("edited.bin")).unwrap());
        assert_eq!(source.locate(&[&sub]), Some(moved));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mismatches_name_missing_and_changed_processors() {
        let mut e = export(vec![(0., 1.)]);
        e.chain = vec![("gone".into(), serde_json::json!({}))];
        let mut d = doc("a.mov", Operation::Export(e), "a.mkv", None);
        d.processors = vec![Processor { id: "gone".into(), name: "Gone".into(), schema: "x".into() }];
        let m = d.mismatches(&abner_processor_api::Registry::default());
        assert_eq!(m, vec!["Missing processor: Gone (gone)".to_owned()]);
    }

    /// Export through the queue twice, the second from the first's output:
    /// each output carries its document, the second with the first as its
    /// parent, and the lineage flattens onto the original.
    #[test]
    fn exports_record_their_pipeline_and_lineage() {
        use std::sync::{Arc, Mutex};
        let dir = std::env::temp_dir().join(format!("abner-pipeline-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = std::path::absolute("assets/banner/background-02-loop.mp4").unwrap();
        let registry = Arc::new(Mutex::new(abner_processor_api::Registry::default()));
        let run = |from: &Path, name: &str, keeps: Vec<(f64, f64)>| {
            let info = crate::probe::probe(from).unwrap();
            let dest = dir.join(name);
            let recipe = Recipe::new(from, &dest, Operation::Export(Export { keeps, ..export(vec![]) })).unwrap();
            let mut page = crate::export_page::Page::default();
            page.enqueue(info, recipe, registry.clone(), None).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while page.has_jobs() {
                assert!(std::time::Instant::now() < deadline);
                page.poll(&mut Vec::new(), 0);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(dest.is_file(), "{}", page.status);
            dest
        };
        let whole = crate::probe::probe(&source).unwrap().duration;
        let first = run(&source, "first.mkv", vec![(0., whole)]);
        let doc = read_embedded(&first).unwrap().expect("the first output carries its pipeline");
        assert_eq!(doc.source.name, "background-02-loop.mp4");
        assert_eq!(doc.source.blake3.as_deref(), Some(full_hash(&source).unwrap().as_str()));
        assert!(doc.source.matches(&source));
        assert_eq!(doc.output.as_deref(), Some("first.mkv"));
        assert!(doc.parent.is_none());
        assert_eq!(fastmkv::read(&first).unwrap().get(TAG_SOURCE), Some("background-02-loop.mp4"));

        let second = run(&first, "second.mkv", vec![(1., 3.)]);
        let doc = read_embedded(&second).unwrap().expect("the second output carries its pipeline");
        assert_eq!(doc.depth(), 2);
        assert_eq!(doc.source.name, "first.mkv");
        assert_eq!(doc.origin().name, "background-02-loop.mp4");
        assert_eq!(fastmkv::read(&second).unwrap().get(TAG_SOURCE), Some("background-02-loop.mp4"));
        let flat = doc.flatten().unwrap();
        assert_eq!(flat.source.name, "background-02-loop.mp4");
        let Operation::Export(e) = &flat.operation else { panic!() };
        assert_eq!(e.keeps.len(), 1);
        assert!((e.keeps[0].0 - 1.).abs() < 1e-6 && (e.keeps[0].1 - 3.).abs() < 1e-6, "{:?}", e.keeps);
        assert_eq!(flat.source.locate(&[]), Some(source.clone()));

        // A standalone file says the same without the media.
        let file = dir.join("second.abner-pipeline");
        doc.save(&file).unwrap();
        assert_eq!(read_any(&file).unwrap().unwrap().to_json(), doc.to_json());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
