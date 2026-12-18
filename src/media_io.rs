//! Native indexed media I/O. Payloads stay on disk until needed; no media helper processes.
use crate::cut::{Cue, FrameInfo};
use abner_processing::movie_output::{self, MovieScratch};
use anyhow::{Context, Result, ensure};
use filmcraft_isobmff::{self as mp4, CodecConfig, SampleEntry};
use frontload::mkv::edit as fastmkv;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Video,
    Audio,
    Subtitle,
    Other,
}
#[derive(Clone)]
pub(crate) struct Sample {
    pub pts: f64,
    pub dts: f64,
    pub duration: f64,
    pub key: bool,
    pub size: u32,
}
pub(crate) struct Track {
    pub kind: Kind,
    pub entry: Option<SampleEntry>,
    pub samples: Vec<Sample>,
    pub language: String,
}

/// A presentation edit written into a copied MP4/MOV or Matroska file. The
/// samples are copied in full so a non-keyframe boundary stays decodable;
/// `elst` or an Ordered Edition hides the parts outside this range, and `clap`
/// describes an optional fixed crop for MP4/MOV.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct MetadataEdit {
    pub range: (f64, f64),
    pub crop: Option<crate::mask::Crop>,
}

pub(crate) fn metadata_edit_for_export(path: &Path, keeps: &[(f64, f64)], crops: &[crate::spatial::ClipCrop]) -> Option<MetadataEdit> {
    let ext = path.extension()?;
    let mkv = ext.eq_ignore_ascii_case("mkv");
    if !mkv && !["mp4", "mov", "m4v"].iter().any(|e| ext.eq_ignore_ascii_case(e)) { return None; }
    let mut ranges = Vec::<(f64, f64)>::new();
    for &(a, b) in keeps {
        if let Some(last) = ranges.last_mut() && (last.1 - a).abs() < 1e-3 { last.1 = b; }
        else { ranges.push((a, b)); }
    }
    if ranges.len() != 1 { return None; }
    let (a, b) = ranges[0];
    let crop = crops.iter().find(|c| (a + b) * 0.5 >= c.start && (a + b) * 0.5 < c.end).map(|c| c.crop);
    // The current Matroska muxer can represent trims as an Ordered Edition;
    // crop fields are not yet exposed by its TrackSpec.
    if mkv && crop.is_some() { return None; }
    if crops.iter().any(|c| c.end > a && c.start < b && Some(c.crop) != crop) { return None; }
    Some(MetadataEdit { range: (a, b), crop })
}
enum Container {
    Mp4(Box<mp4::Mp4File>),
    Mkv(Box<filmcraft_matroska::MkvFile>),
}
pub(crate) struct Input {
    source: crate::fc::FileReader,
    container: Container,
    pub tracks: Vec<Track>,
}
impl Input {
    pub fn open(path: &Path) -> Result<Self> {
        let source = crate::fc::reader(path).map_err(anyhow::Error::msg)?;
        let mut signature = [0; 8];
        filmcraft_media::ByteReader::read_at(&source, 0, &mut signature)?;

        let (container, tracks) = if signature[..4] == [0x1a, 0x45, 0xdf, 0xa3] {
            let f = filmcraft_matroska::open(&source)?;
            let mut tracks = Vec::new();
            for (ti, t) in f.tracks.iter().enumerate() {
                use filmcraft_matroska::TrackKind as K;
                let scale = t.timebase.0 as f64 / t.timebase.1.max(1) as f64;
                let fallback = t.default_duration_ns.unwrap_or(0) as f64 / 1e9;
                let mut decode_time = 0.;
                let samples = t
                    .samples
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let dts = decode_time;
                        let duration = if s.duration > 0 {
                            s.duration as f64 * scale
                        } else if fallback > 0. {
                            fallback
                        } else {
                            t.samples
                                .get(i + 1)
                                .map(|n| (n.pts - s.pts).max(0) as f64 * scale)
                                .unwrap_or(0.)
                        };
                        let duration = match &t.codec {
                            filmcraft_matroska::Codec::Aac { .. } => {
                                1024. / t.audio.as_ref().map_or(48000., |a| a.sampling_frequency)
                            }
                            filmcraft_matroska::Codec::Opus { .. } => {
                                let data = f.read_sample(&source, ti, i).unwrap_or_default();
                                opus_duration(&data).unwrap_or(duration)
                            }
                            _ => duration,
                        };
                        decode_time += duration;
                        Sample {
                            pts: s.pts as f64 * scale,
                            dts,
                            duration,
                            key: s.keyframe,
                            size: s.size,
                        }
                    })
                    .collect();
                tracks.push(Track {
                    kind: match t.kind {
                        K::Video => Kind::Video,
                        K::Audio => Kind::Audio,
                        K::Subtitle => Kind::Subtitle,
                        _ => Kind::Other,
                    },
                    entry: mkv_entry(t)?,
                    samples,
                    language: t.language.clone(),
                });
            }
            (Container::Mkv(Box::new(f)), tracks)
        } else if matches!(&signature[4..8], b"ftyp" | b"moov" | b"wide" | b"mdat") {
            let f = mp4::open(&source)?;
            let mut tracks = Vec::new();
            let chapter_ids: Vec<_> = f
                .tracks
                .iter()
                .flat_map(|t| &t.references)
                .filter(|(kind, _)| kind.0 == *b"chap")
                .flat_map(|(_, ids)| ids.iter().copied())
                .collect();
            for t in &f.tracks {
                ensure!(t.timescale > 0, "zero track timescale");
                ensure!(
                    t.entries.len() <= 1,
                    "multiple sample descriptions require native remux support"
                );
                let scale = t.timescale as f64;
                let samples = t
                    .samples
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let pts = t.presentation_pts(i).unwrap_or(s.pts) as f64 / scale;
                        Sample {
                            pts,
                            dts: pts - (s.pts - s.dts) as f64 / scale,
                            duration: s.duration as f64 / scale,
                            key: s.is_sync,
                            size: s.size,
                        }
                    })
                    .collect();
                tracks.push(Track {
                    kind: match t.kind {
                        mp4::TrackKind::Video => Kind::Video,
                        mp4::TrackKind::Audio => Kind::Audio,
                        mp4::TrackKind::Subtitle if !chapter_ids.contains(&t.id) => Kind::Subtitle,
                        _ => Kind::Other,
                    },
                    entry: t.entries.first().cloned(),
                    samples,
                    language: t.language.clone(),
                });
            }
            (Container::Mp4(Box::new(f)), tracks)
        } else {
            anyhow::bail!(
                "Native packet inspection/export currently supports MP4, MOV, MKV and WebM containers"
            )
        };
        Ok(Self {
            source,
            container,
            tracks,
        })
    }
    pub fn data(&self, t: usize, i: usize) -> Result<Vec<u8>> {
        ensure!(
            self.tracks[t].samples[i].size <= 256 * 1024 * 1024,
            "oversized media packet"
        );
        Ok(match &self.container {
            Container::Mp4(f) => f.read_sample(&self.source, t, i)?,
            Container::Mkv(f) => f.read_sample(&self.source, t, i)?,
        })
    }
    pub fn video(&self) -> Result<usize> {
        self.tracks
            .iter()
            .position(|t| t.kind == Kind::Video)
            .context("no video track")
    }
}
fn opus_duration(b: &[u8]) -> Option<f64> {
    let toc = *b.first()?;
    let config = toc >> 3;
    let frame = if config < 12 {
        [0.01, 0.02, 0.04, 0.06][(config & 3) as usize]
    } else if config < 16 {
        [0.01, 0.02][(config & 1) as usize]
    } else {
        [0.0025, 0.005, 0.01, 0.02][(config & 3) as usize]
    };
    let count = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => b.get(1)? & 63,
    };
    Some(frame * count as f64)
}
fn opus_head(head: &[u8]) -> Result<mp4::OpusConfig> {
    ensure!(
        head.len() >= 19 && head.starts_with(b"OpusHead"),
        "invalid OpusHead"
    );
    Ok(mp4::OpusConfig {
        output_channels: head[9],
        pre_skip: u16::from_le_bytes(head[10..12].try_into()?),
        input_sample_rate: u32::from_le_bytes(head[12..16].try_into()?),
        output_gain: i16::from_le_bytes(head[16..18].try_into()?),
        channel_mapping_family: head[18],
        channel_mapping: head[19..].to_vec(),
    })
}
fn mkv_entry(t: &filmcraft_matroska::Track) -> Result<Option<SampleEntry>> {
    use filmcraft_matroska::Codec as C;
    let (w, h) = t
        .video
        .as_ref()
        .map(|v| (v.pixel_width as u16, v.pixel_height as u16))
        .unwrap_or((0, 0));
    let audio = t.audio.as_ref();
    let e = match &t.codec {
        C::Avc { avcc } => SampleEntry::avc(mp4::AvcConfig::parse(avcc)?, w, h),
        C::Hevc { hvcc } => SampleEntry::hevc(mp4::HevcConfig::parse(hvcc)?, w, h),
        C::Vp9 { .. } => SampleEntry::video(
            mp4::FourCc(*b"vp09"),
            CodecConfig::Vp9(mp4::VpcConfig {
                profile: 0,
                level: 0,
                bit_depth: 8,
                chroma_subsampling: 1,
                full_range: false,
                colour_primaries: 2,
                transfer_characteristics: 2,
                matrix_coefficients: 2,
                codec_init: Vec::new(),
            }),
            w,
            h,
        ),
        C::Av1 { av1c } => SampleEntry::av1(mp4::Av1Config::parse(av1c)?, w, h),
        C::ProRes { fourcc } => SampleEntry::prores(mp4::FourCc(fourcc.unwrap_or(*b"apcn")), w, h),
        C::Mjpeg => SampleEntry::jpeg(w, h),
        C::Aac { asc } => {
            let a = audio.context("missing AAC parameters")?;
            SampleEntry::aac(asc.clone(), a.channels as u32, a.sampling_frequency as u32)
        }
        C::Opus { head } => {
            let a = audio.context("missing Opus parameters")?;
            SampleEntry::audio(
                mp4::FourCc(*b"Opus"),
                CodecConfig::Opus(opus_head(head)?),
                a.channels as u32,
                48000.,
                16,
            )
        }
        C::Pcm {
            float,
            big_endian,
            bits,
        } => {
            let a = audio.context("missing PCM parameters")?;
            SampleEntry::pcm(mp4::PcmConfig {
                channels: a.channels as u32,
                sample_rate: a.sampling_frequency,
                signed: true,
                bits: *bits,
                float: *float,
                big_endian: *big_endian,
            })
        }
        _ => return Ok(None),
    };
    Ok(Some(e))
}

/// Plain lane text, retaining commas and removing only the two supported markup syntaxes.
fn plain(text: &str, ass: bool) -> String {
    let mut out = String::new();
    let mut tag = false;
    let mut override_tag = false;
    for c in text.chars() {
        match c {
            '<' if !ass => tag = true,
            '>' if tag => tag = false,
            '{' if ass => override_tag = true,
            '}' if override_tag => override_tag = false,
            c if !tag && !override_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("\\N", " ")
        .replace("\\n", " ")
        .replace("\\h", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
/// Global tags as each container names them: MP4 `ilst` atom, QuickTime
/// `mdta` key, Matroska tag. Only these cross between containers; within one
/// container every tag passes as it was.
const TAG_MAP: &[(&str, &str, &str)] = &[
    ("©nam", "com.apple.quicktime.title", "TITLE"),
    ("©ART", "com.apple.quicktime.artist", "ARTIST"),
    ("©cmt", "com.apple.quicktime.comment", "COMMENT"),
    ("desc", "com.apple.quicktime.description", "DESCRIPTION"),
    ("©day", "com.apple.quicktime.creationdate", "DATE_RECORDED"),
    ("©alb", "com.apple.quicktime.album", "ALBUM"),
    ("©gen", "com.apple.quicktime.genre", "GENRE"),
    ("©wrt", "com.apple.quicktime.composer", "COMPOSER"),
    ("cprt", "com.apple.quicktime.copyright", "COPYRIGHT"),
    ("©xyz", "com.apple.quicktime.location.ISO6709", "RECORDING_LOCATION"),
];
/// One chapter of an export, on the OUTPUT's clock (seconds).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExportChapter {
    pub start: f64,
    pub end: f64,
    pub title: String,
    /// The source chapter's `ChapterUID`, when it came from a Matroska
    /// source: a Matroska export writes it back so the source's tags for
    /// that chapter still point at it.
    pub uid: Option<u64>,
}
impl ExportChapter {
    pub fn new(start: f64, end: f64, title: impl Into<String>) -> Self {
        Self { start, end, title: title.into(), uid: None }
    }
}
/// The source's global metadata, ready for either output container. The
/// encoder tag is not carried: this export is not the source's encoder.
#[derive(Default)]
pub(crate) struct SourceMeta {
    mp4: Vec<(String, String)>,
    mkv: Vec<(String, String)>,
    title: Option<String>,
    /// A Matroska source's track names, track-targeted tags and attached
    /// files, for a Matroska output; MP4/MOV have no place for them.
    tracks: Vec<TrackMeta>,
    tags: Vec<filmcraft_matroska::Tag>,
    attachments: Vec<filmcraft_matroska::Attachment>,
    /// Where the attachments' bytes are: copied at export, never held.
    path: Option<PathBuf>,
}
/// Which output track a source track becomes. Every export path keeps the
/// first video track and every audio track in source order, so the kind and
/// the place among its kind say it; subtitle tracks keep their source index
/// (`SubTrack::track`), since one with no kept cue is dropped.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Slot {
    Video,
    Audio(usize),
    Subtitle(usize),
}
struct TrackMeta {
    slot: Slot,
    uid: u64,
    name: Option<String>,
}
/// Per-track tags that describe the source's packets rather than its content
/// (what mkvmerge and ffmpeg compute on mux). A cut makes every one of them
/// wrong, and the encoder is no more this export's than the global one is.
fn derived_tag(name: &str, listed: &[String]) -> bool {
    matches!(name, "BPS" | "DURATION" | "NUMBER_OF_FRAMES" | "NUMBER_OF_BYTES" | "ENCODER")
        || name.starts_with("_STATISTICS_")
        || listed.iter().any(|l| l == name)
}
/// A Matroska source's track metadata: names, the tags aimed at a track, a
/// chapter or an attachment (global ones go through fastmkv), and the
/// attachments. Chapter tags are re-aimed at export by the chapter's source
/// UID (`ExportChapter::uid`). Tags aimed at an edition are not carried: the
/// export writes one edition of its own.
fn mkv_track_meta(f: &filmcraft_matroska::MkvFile, meta: &mut SourceMeta) {
    use filmcraft_matroska::TrackKind as K;
    let mut audio = 0;
    let mut video = false;
    for (ti, t) in f.tracks.iter().enumerate() {
        let slot = match t.kind {
            K::Video if !video => { video = true; Slot::Video }
            K::Audio => { audio += 1; Slot::Audio(audio - 1) }
            K::Subtitle => Slot::Subtitle(ti),
            _ => continue,
        };
        meta.tracks.push(TrackMeta { slot, uid: t.uid, name: Some(t.name.clone()).filter(|n| !n.is_empty()) });
    }
    for tag in &f.tags {
        let t = &tag.targets;
        if !t.edition_uids.is_empty() {
            log::warn!("Matroska tag aimed at an edition not carried");
            continue;
        }
        if t.track_uids.is_empty() && t.attachment_uids.is_empty() && t.chapter_uids.is_empty() {
            // Preserve languages, binary values, repeated keys and nested tags.
            // A map of global strings cannot represent these.
            let mut tag = tag.clone();
            // Nor is the source's pipeline this output's: `pipeline::stamp`
            // writes the output's own, with the source's as its parent.
            tag.simple.retain(|s| s.name != "ENCODER" && !crate::pipeline::is_pipeline_tag(&s.name));
            if !tag.simple.is_empty() { meta.tags.push(tag); }
            continue;
        }
        let listed: Vec<String> = tag.simple.iter()
            .filter(|s| s.name == "_STATISTICS_TAGS")
            .flat_map(|s| s.string.as_deref().unwrap_or("").split_whitespace().map(str::to_owned))
            .collect();
        // The statistics names are only derived on a track's own tag; a
        // chapter's BPS or DURATION is the author's.
        let stats = !t.track_uids.is_empty() && t.chapter_uids.is_empty();
        let simple: Vec<_> = tag.simple.iter().filter(|s| !stats || !derived_tag(&s.name, &listed)).cloned().collect();
        if !simple.is_empty() {
            meta.tags.push(filmcraft_matroska::Tag { targets: t.clone(), simple });
        }
    }
    meta.attachments = f.attachments.clone();
}
fn source_meta(input: &Input, path: &Path) -> SourceMeta {
    match &input.container {
        Container::Mp4(f) => {
            let mp4: Vec<_> = f.metadata.entries.iter().filter(|(k, _)| k != "©too").cloned().collect();
            let mut mkv: Vec<(String, String)> = Vec::new();
            for (k, v) in &mp4 {
                if let Some((_, _, name)) = TAG_MAP.iter().find(|(a, b, _)| a == k || b == k)
                    && !mkv.iter().any(|(n, _)| n == name) { mkv.push((name.to_string(), v.clone())); }
            }
            SourceMeta { title: f.metadata.title().map(str::to_owned), mp4, mkv, ..Default::default() }
        }
        Container::Mkv(f) => {
            // Track metadata comes from the demuxer, so a file fastmkv will
            // not edit still keeps it.
            let mut meta = SourceMeta { path: Some(path.to_owned()), ..Default::default() };
            mkv_track_meta(f, &mut meta);
            let file = match fastmkv::open(path) {
                Ok(f) => f,
                Err(e) => { log::warn!("{}: Matroska tags not read: {e}", path.display()); return meta }
            };
            let mkv: Vec<(String, String)> = file.global()
                .filter(|(n, _)| *n != "ENCODER" && !crate::pipeline::is_pipeline_tag(n))
                .map(|(n, v)| (n.to_owned(), v.to_owned())).collect();
            let title = file.title().or_else(|| mkv.iter().find(|(n, _)| n == "TITLE").map(|(_, v)| v.clone()));
            let mut mp4: Vec<(String, String)> = mkv.iter().filter_map(|(n, v)| {
                TAG_MAP.iter().find(|(_, _, m)| m == n).map(|(a, _, _)| (a.to_string(), v.clone()))
            }).collect();
            if let Some(t) = &title
                && !mp4.iter().any(|(k, _)| k == "©nam") { mp4.push(("©nam".into(), t.clone())); }
            SourceMeta { mp4, mkv, title, ..meta }
        }
    }
}
/// Tags and display rotation onto a finished Matroska file, through
/// fastmkv so the clusters stay as the muxer wrote them. A rotation that
/// cannot be written fails the export (the picture would show unrotated);
/// a tag that cannot is logged. Returns a replacement file when the
/// headers had to be re-seated to make room.
fn finish_mkv(path: &Path, dest: &Path, meta: &SourceMeta, rotation: Option<(u64, f64)>) -> Result<Option<Pending>> {
    // A Matroska source's complete tag trees have already been written.
    let global = if meta.path.is_some() { &[][..] } else { meta.mkv.as_slice() };
    if global.is_empty() && rotation.is_none() {
        return Ok(None);
    }
    let mut file = fastmkv::open(path)?;
    for (name, value) in global {
        if let Err(e) = file.set(name, value) {
            log::warn!("Matroska tag {name} not written: {e}");
        }
    }
    if let Some((track, degrees)) = rotation {
        file.set_rotation(track, Some(degrees))?;
    }
    match file.plan() {
        Ok(plan) => { plan.apply()?; Ok(None) }
        Err(e) if e.kind() == Some(fastmkv::Kind::NeedsReseat) => {
            let seated = pending(dest)?;
            std::fs::remove_file(&seated.0)?;
            file.reseat(&seated.0, fastmkv::Padding::default())?;
            Ok(Some(seated))
        }
        Err(e) => Err(e.into()),
    }
}
/// A subtitle packet's text and whether it is ASS markup; `None` for a
/// format with no text reading (bitmap subtitles, unknown entries).
fn cue_text(input: &Input, ti: usize, bytes: &[u8]) -> Result<Option<(String, bool)>> {
    Ok(Some(match &input.container {
        Container::Mkv(f) => {
            use filmcraft_matroska::Codec;
            match &f.tracks[ti].codec {
                Codec::SubRip => (String::from_utf8_lossy(bytes).into_owned(), false),
                Codec::WebVtt => {
                    let text = String::from_utf8_lossy(bytes);
                    (text.splitn(3, '\n').nth(2).unwrap_or(&text).to_owned(), false)
                }
                Codec::Ass { .. } => (
                    String::from_utf8_lossy(bytes).splitn(9, ',').nth(8).unwrap_or("").to_owned(),
                    true,
                ),
                _ => return Ok(None),
            }
        }
        Container::Mp4(_) => {
            let format = input.tracks[ti].entry.as_ref().map(|e| e.format.0).unwrap_or([0; 4]);
            match &format {
                b"tx3g" | b"text" => {
                    let Some(n) = bytes.get(..2) else { return Ok(Some((String::new(), false))) };
                    let n = u16::from_be_bytes([n[0], n[1]]) as usize;
                    let text = bytes.get(2..2 + n).context("truncated subtitle sample")?;
                    (decode_text(text), false)
                }
                b"wvtt" => (vtt_payload(bytes)?, false),
                _ => return Ok(None),
            }
        }
    }))
}
pub(crate) fn cues(path: &Path) -> Result<Vec<Cue>> {
    let input = Input::open(path)?;
    let Some(ti) = input.tracks.iter().position(|t| t.kind == Kind::Subtitle) else {
        return Ok(Vec::new());
    };
    let t = &input.tracks[ti];
    let mut out = Vec::new();
    for (i, s) in t.samples.iter().enumerate() {
        let bytes = input.data(ti, i)?;
        let Some((text, ass)) = cue_text(&input, ti, &bytes)? else { continue };
        let text = plain(&text, ass);
        if !text.is_empty() && s.duration > 0. {
            out.push(Cue {
                start: s.pts.max(0.),
                end: (s.pts + s.duration).max(0.),
                text,
            });
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(out)
}

/// Where a subtitle track came from, which decides what each output
/// container can take from it verbatim.
enum SubSource {
    /// An MP4/MOV track: its sample entry (`tx3g`, `text`, `wvtt`).
    Mp4(Box<SampleEntry>),
    /// A Matroska text track: codec id and private data (the ASS header).
    Mkv { codec_id: String, private: Vec<u8> },
}
/// One subtitle cue in OUTPUT time: the source packet and its plain text.
struct SubCue {
    start: f64,
    end: f64,
    data: Vec<u8>,
    text: String,
}
/// A source subtitle track cut to the kept ranges: the one model every
/// export path writes from, so subtitles are read once, from the original
/// file, whatever intermediate the video went through.
pub(crate) struct SubTrack {
    /// The source track it came from, which names its Matroska metadata.
    track: usize,
    language: String,
    source: SubSource,
    cues: Vec<SubCue>,
}
/// Every text subtitle track of `input`, clipped to `keeps` (source time)
/// and laid on the output timeline. A cue a cut crosses is shortened; one
/// spanning two kept ranges appears in both. Empty filler samples (MP4's
/// way of marking gaps) are dropped here and re-made by the MP4 writer.
fn subtitle_tracks(input: &Input, keeps: &[(f64, f64)], matroska: bool) -> Result<Vec<SubTrack>> {
    let mut out = Vec::new();
    for (ti, t) in input.tracks.iter().enumerate().filter(|(_, t)| t.kind == Kind::Subtitle) {
        let source = match &input.container {
            Container::Mp4(_) => match &t.entry {
                Some(e) if matches!(&e.format.0, b"tx3g" | b"text" | b"wvtt") => SubSource::Mp4(Box::new(e.clone())),
                _ => { log::warn!("subtitle track {ti}: no text mapping, not exported"); continue }
            },
            Container::Mkv(f) => {
                use filmcraft_matroska::Codec;
                let track = &f.tracks[ti];
                if !matroska && !matches!(track.codec, Codec::SubRip | Codec::WebVtt | Codec::Ass { .. }) {
                    log::warn!("subtitle track {ti} ({}): not a text format, not exported", track.codec_id);
                    continue;
                }
                SubSource::Mkv { codec_id: track.codec_id.clone(), private: track.codec_private.clone() }
            }
        };
        let mut cues = Vec::new();
        for (i, s) in t.samples.iter().enumerate() {
            let (start, end) = (s.pts, s.pts + s.duration);
            if end <= start || !keeps.iter().any(|&(a, b)| end > a && start < b) {
                continue;
            }
            let data = input.data(ti, i)?;
            let text = if matroska && matches!(source, SubSource::Mkv { .. }) {
                String::new() // Matroska writes the original packet, including bitmap subtitles.
            } else {
                let Some((text, ass)) = cue_text(input, ti, &data)? else { continue };
                let text = plain(&text, ass);
                if text.is_empty() { continue; }
                text
            };
            let mut before = 0.;
            for &(a, b) in keeps {
                let (from, to) = (start.max(a), end.min(b));
                if to - from > 0.001 {
                    cues.push(SubCue { start: before + from - a, end: before + to - a, data: data.clone(), text: text.clone() });
                }
                before += b - a;
            }
        }
        if cues.is_empty() && !(matroska && matches!(source, SubSource::Mkv { .. })) {
            continue;
        }
        cues.sort_by(|a, b| a.start.total_cmp(&b.start));
        out.push(SubTrack { track: ti, language: t.language.clone(), source, cues });
    }
    Ok(out)
}
/// A `tx3g` sample entry with the usual defaults (centred, bottom, white on
/// clear, one "Serif" font), for text that arrives from Matroska.
fn tx3g_entry() -> SampleEntry {
    let mut raw = vec![0, 0, 0, 0, 0, 0, 0, 1]; // reserved, data reference 1
    raw.extend([0, 0, 0, 0, 1, 0xff, 0, 0, 0, 0]); // flags, justification, background
    raw.extend([0; 8]); // default text box
    raw.extend([0, 0, 0, 0, 0, 1, 0, 0x12, 0xff, 0xff, 0xff, 0xff]); // style record
    raw.extend(box_bytes(b"ftab", &[0, 1, 0, 1, 5, b'S', b'e', b'r', b'i', b'f']));
    SampleEntry {
        format: mp4::FourCc(*b"tx3g"),
        data_reference_index: 1,
        codec: CodecConfig::Unknown { fourcc: mp4::FourCc(*b"tx3g"), raw },
        video: None,
        audio: None,
        bitrate: None,
    }
}
fn tx3g_sample(text: &str) -> Vec<u8> {
    let text = &text.as_bytes()[..text.len().min(65535)];
    let mut out = (text.len() as u16).to_be_bytes().to_vec();
    out.extend(text);
    out
}
/// Subtitle tracks into an MP4/MOV being muxed. MP4 text tracks have no
/// gaps, so silences become empty samples, and overlapping cues (ASS
/// allows them) are trimmed to start where the previous one ends.
fn write_subs_mp4(mux: &mut mp4::Mp4Writer<std::fs::File>, subs: &[SubTrack]) -> Result<()> {
    for sub in subs {
        let (entry, verbatim) = match &sub.source {
            SubSource::Mp4(e) => (e.as_ref().clone(), true),
            SubSource::Mkv { .. } => (tx3g_entry(), false),
        };
        let empty = if entry.format.0 == *b"wvtt" { box_bytes(b"vtte", &[]) } else { vec![0, 0] };
        let mut config = cfg(entry, &sub.language);
        config.timescale = 1000;
        let target = mux.add_track(config)?;
        let ms = |t: f64| (t.max(0.) * 1000.).round() as u64;
        let mut write = |data: &[u8], d: u64| -> Result<()> {
            mux.write_sample(target, mp4::WriteSample {
                data, duration: u32::try_from(d)?, composition_offset: 0, is_sync: true })?;
            Ok(())
        };
        let mut cursor = 0;
        for cue in &sub.cues {
            let (s, e) = (ms(cue.start).max(cursor), ms(cue.end));
            if e <= s {
                continue;
            }
            if s > cursor {
                write(&empty, s - cursor)?;
            }
            if verbatim { write(&cue.data, e - s)?; } else { write(&tx3g_sample(&cue.text), e - s)?; }
            cursor = e;
        }
    }
    Ok(())
}
/// The Matroska track spec and block payload for a subtitle track:
/// Matroska text passes through as it was; MP4 text becomes SubRip.
fn mkv_sub(sub: &SubTrack) -> filmcraft_matroska::TrackSpec {
    let (id, private) = match &sub.source {
        SubSource::Mkv { codec_id, private } => (codec_id.clone(), private.clone()),
        SubSource::Mp4(_) => ("S_TEXT/UTF8".into(), Vec::new()),
    };
    let mut spec = filmcraft_matroska::TrackSpec::new(filmcraft_matroska::TrackKind::Subtitle, id);
    spec.codec_private = private;
    spec.language = Some(sub.language.clone());
    spec
}
fn mkv_sub_data<'a>(sub: &SubTrack, cue: &'a SubCue) -> &'a [u8] {
    match sub.source {
        SubSource::Mkv { .. } => &cue.data,
        SubSource::Mp4(_) => cue.text.as_bytes(),
    }
}
fn decode_text(b: &[u8]) -> String {
    if b.starts_with(&[0xfe, 0xff]) || b.starts_with(&[0xff, 0xfe]) {
        let le = b[0] == 0xff;
        String::from_utf16_lossy(
            &b[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| {
                    if le {
                        u16::from_le_bytes([c[0], c[1]])
                    } else {
                        u16::from_be_bytes([c[0], c[1]])
                    }
                })
                .collect::<Vec<_>>(),
        )
    } else {
        String::from_utf8_lossy(b).into_owned()
    }
}
fn vtt_payload(b: &[u8]) -> Result<String> {
    vtt_boxes(b, 0)
}
fn vtt_boxes(b: &[u8], depth: usize) -> Result<String> {
    ensure!(depth <= 4, "WebVTT subtitle boxes nested too deeply");
    let mut out = String::new();
    let mut p = 0;
    while p + 8 <= b.len() {
        let n = u32::from_be_bytes(b[p..p + 4].try_into()?) as usize;
        ensure!(n >= 8 && p + n <= b.len(), "invalid WebVTT subtitle box");
        match &b[p + 4..p + 8] {
            b"vttc" => out.push_str(&vtt_boxes(&b[p + 8..p + n], depth + 1)?),
            b"payl" => out.push_str(&String::from_utf8_lossy(&b[p + 8..p + n])),
            _ => {}
        }
        p += n;
    }
    Ok(out)
}

/// Parse every slice, refusing to label mixed/unknown access units as safe I/P pictures.
fn picture_type(codec: &CodecConfig, data: &[u8]) -> Result<char> {
    if let CodecConfig::Avc(c) = codec {
        let mut kind = None;
        for nal in filmcraft_bitstream::length_prefixed_nals(data, c.length_size as usize)? {
            let Some(&h) = nal.first() else { continue };
            if !(1..=5).contains(&(h & 31)) {
                continue;
            }
            let rbsp = filmcraft_bitstream::unescape_rbsp(&nal[1..]);
            let mut bits = filmcraft_bitstream::BitReader::new(&rbsp);
            bits.read_ue()?;
            let k = match bits.read_ue()? % 5 {
                0 | 3 => 'P',
                1 => 'B',
                2 | 4 => 'I',
                _ => '?',
            };
            if kind.is_some_and(|old| old != k) {
                return Ok('?');
            }
            kind = Some(k);
        }
        return Ok(kind.unwrap_or('?'));
    }
    if let CodecConfig::Hevc(c) = codec {
        use filmcraft_hevc::{
            params::{Pps, Sps},
            slice::{NalHeader, SliceHeader, SliceType},
        };
        let nals = filmcraft_bitstream::length_prefixed_nals(data, c.length_size as usize)?;
        let mut spss = std::collections::HashMap::new();
        let mut ppss = std::collections::HashMap::new();
        for n in c.sps().into_iter().chain(
            nals.iter()
                .copied()
                .filter(|n| n.len() >= 2 && (n[0] >> 1) & 63 == 33),
        ) {
            let p = Sps::parse(&filmcraft_bitstream::unescape_rbsp(&n[2..]))?;
            spss.insert(p.id, Arc::new(p));
        }
        for n in c.pps().into_iter().chain(
            nals.iter()
                .copied()
                .filter(|n| n.len() >= 2 && (n[0] >> 1) & 63 == 34),
        ) {
            let p = Pps::parse(&filmcraft_bitstream::unescape_rbsp(&n[2..]))?;
            ppss.insert(p.id, Arc::new(p));
        }
        let mut previous = None;
        let mut kind = None;
        for n in nals {
            let h = NalHeader::parse(n)?;
            if !h.is_vcl() {
                continue;
            }
            let (header, _, _) = SliceHeader::parse(
                &filmcraft_bitstream::unescape_rbsp(&n[2..]),
                h,
                |id| {
                    let p = ppss.get(&id).ok_or_else(|| {
                        filmcraft_hevc::Error::MissingParameterSet(format!("PPS {id}"))
                    })?;
                    let s = spss.get(&p.sps_id).ok_or_else(|| {
                        filmcraft_hevc::Error::MissingParameterSet(format!("SPS {}", p.sps_id))
                    })?;
                    Ok((p.clone(), s.clone()))
                },
                previous.as_ref(),
            )?;
            let k = match header.slice_type {
                SliceType::I => 'I',
                SliceType::P => 'P',
                SliceType::B => 'B',
            };
            if kind.is_some_and(|old| old != k) {
                return Ok('?');
            }
            kind = Some(k);
            previous = Some(header);
        }
        return Ok(kind.unwrap_or('?'));
    }
    if let CodecConfig::Vp9(_) = codec {
        let mut bits = filmcraft_bitstream::BitReader::new(data);
        ensure!(bits.read_bits(2)? == 2, "invalid VP9 frame marker");
        let low = bits.read_bits(1)?;
        let high = bits.read_bits(1)?;
        if low + 2 * high == 3 {
            bits.read_bits(1)?;
        }
        if bits.read_flag()? {
            return Ok('?');
        }
        let inter = bits.read_flag()?;
        let show = bits.read_flag()?;
        bits.read_flag()?;
        return Ok(if !inter || (!show && bits.read_flag()?) {
            'I'
        } else {
            'P'
        });
    }
    Ok(match codec {
        CodecConfig::ProRes { .. } | CodecConfig::Jpeg { .. } | CodecConfig::Dnx { .. } => 'I',
        _ => '?',
    })
}
pub(crate) fn inspect(
    path: &Path,
    cancel: &AtomicBool,
    mut emit: impl FnMut(Vec<FrameInfo>) -> bool,
) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    crate::fc::register_hardware();
    let input = Input::open(path)?;
    let ti = input.video()?;
    let t = &input.tracks[ti];
    let entry = t.entry.as_ref().context("codec inspection unavailable")?;
    let mut decoder = filmcraft_codecs::make_video_decoder(entry)?;
    let scale = 1_000_000.;
    let mut metadata = std::collections::BTreeMap::new();
    let mut batch = Vec::new();
    {
        let mut accept = |frames: Vec<filmcraft_codecs::video::DecodedFrame>,
                          metadata: &mut std::collections::BTreeMap<i64, (char, bool)>|
         -> bool {
            for f in frames {
                let (kind, key) = metadata.remove(&f.pts).unwrap_or(('?', false));
                batch.push(FrameInfo {
                    pts: f.pts as f64 / scale,
                    kind,
                    key,
                });
                if batch.len() >= 64 && !emit(std::mem::take(&mut batch)) {
                    return false;
                }
            }
            true
        };
        for (i, s) in t.samples.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let data = input.data(ti, i)?;
            let pts = (s.pts * scale).round() as i64;
            metadata.insert(pts, (picture_type(&entry.codec, &data)?, s.key));
            if !accept(decoder.decode(&data, pts)?, &mut metadata) {
                return Ok(());
            }
        }
        if !accept(decoder.flush(), &mut metadata) {
            return Ok(());
        }
    }
    ensure!(
        metadata.is_empty(),
        "decoder did not deliver every indexed picture"
    );
    if !batch.is_empty() {
        emit(batch);
    }
    Ok(())
}

/// Disposable internal scratch work, never the only copy of an interrupted export.
struct Pending(std::path::PathBuf);
impl Drop for Pending {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn pending(dest: &Path) -> Result<Pending> {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let p = dest.with_extension(format!("{}.{}.tmp", std::process::id(), n));
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&p)?;
    Ok(Pending(p))
}
/// Legacy editor encoders may replace their output. Stage a recovered export
/// beside its chosen target and publish exclusively, including on network volumes.
pub(crate) fn write_new_export<T>(dest: &Path, write: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let staged = ExportOutput::new(dest)?;
    let result = write(&staged.0)?;
    staged.publish(dest, None)?;
    Ok(result)
}

/// Export bytes survive cancellation, errors, unwinding and process termination.
/// Only a successfully published export removes its working file.
struct ExportOutput(PathBuf);
impl ExportOutput {
    fn new(dest: &Path) -> Result<Self> {
        let (path, _) = movie_output::create_partial(dest)?;
        Ok(Self(path))
    }
    fn validate_movie(&self) -> Result<Vec<String>> {
        movie_output::validate_muxed_movie(&self.0).map_err(anyhow::Error::msg)
    }
    fn publish(self, dest: &Path, seated: Option<Pending>) -> Result<()> {
        let source = seated.as_ref().map_or(&self.0, |file| &file.0);
        if let Err(e) = std::fs::hard_link(source, dest) {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow::bail!("Could not publish {}: {e}. Export retained at {}", dest.display(), self.0.display());
            }
            publish_by_rename(source, dest).map_err(|e| anyhow::anyhow!(
                "Could not publish {}: {e}. Export retained at {}", dest.display(), self.0.display()
            ))?;
        }
        self.published();
        Ok(())
    }
    fn published(self) {
        // A rename may already have consumed the working path.
        if let Err(e) = std::fs::remove_file(&self.0)
            && e.kind() != std::io::ErrorKind::NotFound {
            log::warn!("Could not remove published export staging file {}: {e}", self.0.display());
        }
    }
}
// SMB and exFAT can reject hard links. Claim the destination before a
// same-directory rename so another export cannot take the same name.
fn publish_by_rename(source: &Path, dest: &Path) -> std::io::Result<()> {
    drop(std::fs::OpenOptions::new().write(true).create_new(true).open(dest)?);
    if let Err(e) = std::fs::rename(source, dest) {
        let _ = std::fs::remove_file(dest);
        return Err(e);
    }
    Ok(())
}

const SCALE: u32 = 1_000_000;
fn cancelled(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "Encoding cancelled");
    Ok(())
}
fn keep_time(keeps: &[(f64, f64)], time: f64) -> Option<f64> {
    let mut base = 0.;
    for &(a, b) in keeps {
        if time >= a - 0.000001 && time < b - 0.000001 {
            return Some(base + (time - a).max(0.));
        }
        base += b - a;
    }
    None
}
fn validate_ranges(keeps: &[(f64, f64)]) -> Result<()> {
    ensure!(!keeps.is_empty(), "no kept ranges");
    let mut last = 0.;
    for &(a, b) in keeps {
        ensure!(
            a.is_finite() && b.is_finite() && a >= last && b > a,
            "invalid export ranges"
        );
        last = b;
    }
    Ok(())
}
fn box_bytes(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = ((data.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(data);
    out
}
/// Top-level boxes of an in-memory box payload: (kind, header + body).
fn child_boxes(data: &[u8]) -> Result<Vec<([u8; 4], &[u8])>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        ensure!(data.len() - at >= 8, "truncated MP4 box");
        let mut size = u32::from_be_bytes(data[at..at + 4].try_into()?) as usize;
        if size == 1 {
            ensure!(data.len() - at >= 16, "truncated MP4 box");
            size = u64::from_be_bytes(data[at + 8..at + 16].try_into()?) as usize;
        } else if size == 0 {
            size = data.len() - at;
        }
        ensure!(size >= 8 && at + size <= data.len(), "malformed MP4 box");
        out.push((data[at + 4..at + 8].try_into()?, &data[at..at + size]));
        at += size;
    }
    Ok(out)
}
fn full_box(kind: &[u8; 4], version: u8, flags: u32, data: &[u8]) -> Vec<u8> {
    let mut body = ((version as u32) << 24 | flags).to_be_bytes().to_vec();
    body.extend(data);
    box_bytes(kind, &body)
}
/// The QuickTime chapter track Apple's players read (a disabled `text`
/// track the video and audio tracks name through `tref/chap`), one sample a
/// chapter, at movie timescale `movie_ts`. Samples live in their own `mdat`
/// at `offset`, which the caller writes. Returns (trak, mdat).
fn chapter_trak(chapters: &[ExportChapter], id: u32, movie_ts: u32, offset: u64) -> Result<(Vec<u8>, Vec<u8>)> {
    let ms = |t: f64| (t.max(0.) * 1000.).round() as u64;
    let mut samples = Vec::new();
    let mut sizes = Vec::new();
    let mut durations: Vec<u32> = Vec::new();
    for ExportChapter { start: a, end: b, title, .. } in chapters {
        ensure!(title.len() <= 65535, "chapter title too long");
        let d = ms(*b).saturating_sub(ms(*a));
        ensure!(d > 0, "zero-length chapter");
        let mut sample = (title.len() as u16).to_be_bytes().to_vec();
        sample.extend(title.as_bytes());
        // QuickTime text defaults to Mac Roman; `encd` 0x100 says UTF-8.
        sample.extend(box_bytes(b"encd", &0x100u32.to_be_bytes()));
        sizes.push(sample.len() as u32);
        durations.push(u32::try_from(d)?);
        samples.extend(sample);
    }
    let lead = ms(chapters[0].start);
    let media: u64 = durations.iter().map(|&d| d as u64).sum();
    let movie = |ms: u64| ms * movie_ts as u64 / 1000;
    let duration = movie(lead + media);
    let mut tkhd = vec![0; 8];
    tkhd.extend(id.to_be_bytes());
    tkhd.extend([0; 4]);
    tkhd.extend(u32::try_from(duration)?.to_be_bytes());
    tkhd.extend([0; 16]); // reserved, layer, group, volume, reserved
    for v in [0x10000u32, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
        tkhd.extend(v.to_be_bytes());
    }
    tkhd.extend([0; 8]); // width, height
    let mut trak = full_box(b"tkhd", 0, 2, &tkhd); // in movie, not enabled
    if lead > 0 {
        // An empty edit holds the first chapter at its own start.
        let mut elst = 2u32.to_be_bytes().to_vec();
        elst.extend(u32::try_from(movie(lead))?.to_be_bytes());
        elst.extend((-1i32).to_be_bytes());
        elst.extend(0x10000u32.to_be_bytes());
        elst.extend(u32::try_from(movie(media))?.to_be_bytes());
        elst.extend(0u32.to_be_bytes());
        elst.extend(0x10000u32.to_be_bytes());
        trak.extend(box_bytes(b"edts", &full_box(b"elst", 0, 0, &elst)));
    }
    let mut mdhd = vec![0; 8];
    mdhd.extend(1000u32.to_be_bytes());
    mdhd.extend(u32::try_from(media)?.to_be_bytes());
    mdhd.extend([0x55, 0xc4, 0, 0]); // und
    let mut hdlr = b"mhlrtext".to_vec();
    hdlr.extend([0; 12]);
    hdlr.extend(b"\x08Chapters");
    let mut gmin = 0x40u16.to_be_bytes().to_vec();
    gmin.extend([0x80, 0, 0x80, 0, 0x80, 0, 0, 0, 0, 0]);
    let mut text = Vec::new();
    for v in [0x10000u32, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
        text.extend(v.to_be_bytes());
    }
    let gmhd = box_bytes(b"gmhd", &[full_box(b"gmin", 0, 0, &gmin), box_bytes(b"text", &text)].concat());
    let dref = full_box(b"dref", 0, 0, &[1u32.to_be_bytes().to_vec(), full_box(b"url ", 0, 1, &[])].concat());
    // QuickTime TextSampleEntry: reserved, data ref 1, then display flags,
    // justification, colours, box, font: all zero/default.
    let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1];
    entry.extend([0; 43]);
    entry.push(0); // empty font name
    let stsd = full_box(b"stsd", 0, 0, &[1u32.to_be_bytes().to_vec(), box_bytes(b"text", &entry)].concat());
    let mut stts = (durations.len() as u32).to_be_bytes().to_vec();
    for d in &durations {
        stts.extend(1u32.to_be_bytes());
        stts.extend(d.to_be_bytes());
    }
    let stsc = [1u32, 1, durations.len() as u32, 1].iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<_>>();
    let mut stsz = [0u32, sizes.len() as u32].iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<_>>();
    stsz.extend(sizes.iter().flat_map(|v| v.to_be_bytes()));
    let data = offset + 8;
    let co = match u32::try_from(data) {
        Ok(o) => full_box(b"stco", 0, 0, &[1u32.to_be_bytes(), o.to_be_bytes()].concat()),
        Err(_) => full_box(b"co64", 0, 0, &[1u32.to_be_bytes().to_vec(), data.to_be_bytes().to_vec()].concat()),
    };
    let stbl = box_bytes(b"stbl", &[stsd, full_box(b"stts", 0, 0, &stts), full_box(b"stsc", 0, 0, &stsc),
        full_box(b"stsz", 0, 0, &stsz), co].concat());
    let minf = box_bytes(b"minf", &[gmhd, box_bytes(b"dinf", &dref), stbl].concat());
    let mdia = box_bytes(b"mdia", &[full_box(b"mdhd", 0, 0, &mdhd), full_box(b"hdlr", 0, 0, &hdlr), minf].concat());
    trak.extend(mdia);
    ensure!(samples.len() + 8 <= u32::MAX as usize, "chapter samples too large");
    Ok((box_bytes(b"trak", &trak), box_bytes(b"mdat", &samples)))
}
/// Chapters for an MP4/MOV the muxer just finished (`moov` last in the
/// file): a Nero `chpl` list, which VLC/mpv read, and, with `qt_track`, the
/// QuickTime chapter track Apple's players read. `moov` is rebuilt in place
/// with the chapter samples in an `mdat` ahead of it; nothing before it moves.
fn add_mp4_chapters(path: &Path, chapters: &[ExportChapter], qt_track: bool) -> Result<()> {
    finish_mp4(path, chapters, qt_track, &[], None)
}
/// iTunes-style `meta/ilst` for an MP4's tags: what Apple reads in an MP4
/// (the QuickTime-style `udta` atoms the muxer writes count only in a MOV).
/// QuickTime `mdta` keys are mapped to their atom; other keys are left out.
fn ilst(meta: &[(String, String)]) -> Vec<u8> {
    let mut items = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (k, v) in meta {
        let atom = TAG_MAP.iter().find(|(a, b, _)| a == k || b == k).map(|(a, _, _)| *a)
            .or_else(|| (k.chars().count() == 4).then_some(k.as_str()));
        let Some(atom) = atom else { continue };
        let code: Vec<u8> = atom.chars().map(|c| c as u32 as u8).collect();
        if code.len() != 4 || seen.iter().any(|s| s == atom) { continue }
        seen.push(atom.into());
        let mut data = vec![0, 0, 0, 1, 0, 0, 0, 0]; // UTF-8, default locale
        data.extend(v.as_bytes());
        items.extend(box_bytes(&code.try_into().unwrap(), &box_bytes(b"data", &data)));
    }
    if items.is_empty() { return Vec::new() }
    let mut hdlr = vec![0; 4];
    hdlr.extend(b"mdirappl");
    hdlr.extend([0; 9]);
    full_box(b"meta", 0, 0, &[full_box(b"hdlr", 0, 0, &hdlr), box_bytes(b"ilst", &items)].concat())
}
/// Keep native movie tags in their original atom hierarchy. This retains
/// typed mdta values, artwork and freeform ilst entries on same-format cuts.
#[derive(Default)]
struct MovieTags {
    movie: Vec<u8>,
    user: Vec<u8>,
}

fn movie_tags(input: &Input) -> Result<MovieTags> {
    use filmcraft_media::ByteReader;
    let src = &input.source;
    let atoms = |start, end| crate::media_metadata::atoms(src, start, end).map_err(anyhow::Error::msg);
    let mut tags = MovieTags::default();
    for (_, a, b) in atoms(0, src.len())?.into_iter().filter(|(k, _, _)| k == b"moov") {
        for (kind, start, end) in atoms(a, b)? {
            let user = kind == *b"udta";
            let children = if user { atoms(start, end)? } else { vec![(kind, start, end)] };
            for (kind, start, end) in children {
                if kind == *b"meta" {
                    // QuickTime and ISO variants differ by a full-box header.
                    // Only tag metadata is self-contained. An item-location
                    // table could point into the original media data.
                    let fields = [start, start + 4].into_iter().filter(|p| *p < end)
                        .filter_map(|p| atoms(p, end).ok())
                        .any(|kids| kids.iter().any(|(k, _, _)| k == b"ilst")
                            && kids.iter().all(|(k, _, _)| matches!(k, b"hdlr" | b"keys" | b"ilst" | b"free" | b"skip")));
                    if !fields { continue; }
                } else if !user || !(kind[0] == 0xa9 || matches!(&kind, b"loci" | b"XMP_" | b"cprt")) {
                    continue;
                }
                ensure!(end - start <= 256 * 1024 * 1024, "oversized movie tag");
                let mut data = vec![0; usize::try_from(end - start)?];
                src.read_at(start, &mut data)?;
                let target = if user { &mut tags.user } else { &mut tags.movie };
                target.extend(box_bytes(&kind, &data));
            }
        }
    }
    Ok(tags)
}

/// Chapters and iTunes tags for an MP4/MOV the muxer just finished.
fn finish_mp4(path: &Path, chapters: &[ExportChapter], qt_track: bool, tags: &[(String, String)], native: Option<MovieTags>) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let meta_box = ilst(tags);
    if chapters.is_empty() && meta_box.is_empty() && native.is_none() {
        return Ok(());
    }
    ensure!(
        chapters.len() <= 255,
        "MP4 supports at most 255 chapter titles"
    );
    let src = crate::fc::reader(path).map_err(anyhow::Error::msg)?;
    let f = mp4::open(&src)?;
    let mut payload = vec![1, 0, 0, 0, 0, 0, 0, 0, chapters.len() as u8];
    for ExportChapter { start: a, title, .. } in chapters {
        ensure!(title.len() <= 255, "chapter title exceeds 255 UTF-8 bytes");
        payload.extend(((*a * 1e7).round() as u64).to_be_bytes());
        payload.push(title.len() as u8);
        payload.extend(title.as_bytes());
    }
    let mut chpl = if chapters.is_empty() { Vec::new() } else { box_bytes(b"chpl", &payload) };
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    let end = file.seek(SeekFrom::End(0))?;
    let mut head = [0; 8];
    file.seek(SeekFrom::Start(f.moov_offset))?;
    file.read_exact(&mut head)?;
    let moov_len = u32::from_be_bytes(head[..4].try_into()?) as u64;
    ensure!(&head[4..] == b"moov" && moov_len >= 8 && f.moov_offset + moov_len <= end, "unsupported moov box");
    let mut moov = vec![0; usize::try_from(moov_len)?];
    file.seek(SeekFrom::Start(f.moov_offset))?;
    file.read_exact(&mut moov)?;
    // The rebuilt moov (and the chapter samples) go where the moov ends the file, or after
    // the media when it sits in front: its old place becomes padding, and `seat_moov` puts
    // it back in front once every pass is done.
    let rewrite_at = if f.moov_offset + moov_len == end {
        f.moov_offset
    } else {
        file.seek(SeekFrom::Start(f.moov_offset + 4))?;
        file.write_all(b"free")?;
        end
    };
    let boxes = child_boxes(&moov)?;
    ensure!(boxes.len() == 1 && &boxes[0].0 == b"moov", "malformed moov");
    let children = child_boxes(&boxes[0].1[8..])?;
    let mvhd = children.iter().find(|(k, _)| k == b"mvhd").context("missing mvhd")?.1;
    let movie_ts = u32::from_be_bytes(mvhd[if mvhd[8] == 1 { 28..32 } else { 20..24 }].try_into()?);
    let id = u32::from_be_bytes(mvhd[mvhd.len() - 4..].try_into()?).max(f.tracks.iter().map(|t| t.id + 1).max().unwrap_or(1));
    let referring: Vec<u32> = f.tracks.iter()
        .filter(|t| matches!(t.kind, mp4::TrackKind::Video | mp4::TrackKind::Audio))
        .map(|t| t.id).collect();
    let (trak, mdat) = if qt_track && !chapters.is_empty() {
        let (trak, mdat) = chapter_trak(chapters, id, movie_ts, rewrite_at)?;
        (Some(trak), mdat)
    } else { (None, Vec::new()) };
    let mut body = Vec::new();
    let mut udta = false;
    for (kind, b) in &children {
        match kind {
            b"mvhd" if trak.is_some() => {
                let mut b = b.to_vec();
                let n = b.len();
                b[n - 4..].copy_from_slice(&(id + 1).to_be_bytes());
                body.extend(b);
            }
            b"trak" if trak.is_some() => {
                let parts = child_boxes(&b[8..])?;
                let tkhd = parts.iter().find(|(k, _)| k == b"tkhd").context("missing tkhd")?.1;
                let p = if tkhd[8] == 1 { 28 } else { 20 };
                let tid = u32::from_be_bytes(tkhd[p..p + 4].try_into()?);
                if !referring.contains(&tid) {
                    body.extend(*b);
                    continue;
                }
                let chap = box_bytes(b"chap", &id.to_be_bytes());
                let mut inner = Vec::new();
                let mut has_tref = false;
                for (k, part) in &parts {
                    if k == b"tref" {
                        has_tref = true;
                        inner.extend(box_bytes(b"tref", &[&part[8..], &chap[..]].concat()));
                    } else {
                        inner.extend(*part);
                    }
                    if k == b"tkhd" && !parts.iter().any(|(k, _)| k == b"tref") {
                        inner.extend(box_bytes(b"tref", &chap));
                        has_tref = true;
                    }
                }
                ensure!(has_tref, "chapter reference not placed");
                body.extend(box_bytes(b"trak", &inner));
            }
            b"udta" | b"meta" if native.is_some() => continue,
            b"udta" if !udta => {
                udta = true;
                let kids = child_boxes(&b[8..])?;
                let has_meta = kids.iter().any(|(k, _)| k == b"meta");
                let mut kept = Vec::new();
                for (k, kid) in &kids {
                    // The `ilst` now holds these; a QuickTime-style twin
                    // would read as a second value.
                    let twin = !has_meta && !meta_box.is_empty()
                        && TAG_MAP.iter().any(|(a, _, _)| a.chars().map(|c| c as u32 as u8).eq(k.iter().copied()));
                    if !twin { kept.extend(*kid); }
                }
                if !has_meta { chpl.extend(&meta_box); }
                body.extend(box_bytes(b"udta", &[&kept[..], &chpl[..]].concat()));
            }
            _ => body.extend(*b),
        }
    }
    if let Some(trak) = trak { body.extend(trak); }
    if let Some(tags) = native {
        body.extend(tags.movie);
        chpl.extend(tags.user);
    } else if !udta { chpl.extend(&meta_box); }
    if !udta && !chpl.is_empty() { body.extend(box_bytes(b"udta", &chpl)); }
    ensure!(body.len() + 8 < u32::MAX as usize, "chapter metadata exceeds MP4 box size");
    file.seek(SeekFrom::Start(rewrite_at))?;
    file.write_all(&mdat)?;
    file.write_all(&box_bytes(b"moov", &body))?;
    let len = file.stream_position()?;
    file.set_len(len)?;
    Ok(())
}
fn write_packet<W: std::io::Write + std::io::Seek>(
    mux: &mut mp4::Mp4Writer<W>,
    track: usize,
    data: &[u8],
    duration: f64,
    offset: f64,
    key: bool,
) -> Result<()> {
    write_packet_scaled(mux, track, SCALE, data, duration, offset, key)
}
fn write_packet_scaled(
    mux: &mut impl PacketSink,
    track: usize,
    scale: u32,
    data: &[u8],
    duration: f64,
    offset: f64,
    key: bool,
) -> Result<()> {
    ensure!(
        duration > 0. && duration * scale as f64 <= u32::MAX as f64,
        "invalid packet duration"
    );
    mux.write_sample(
        track,
        mp4::WriteSample {
            data,
            duration: (duration * scale as f64).round().max(1.) as u32,
            composition_offset: i32::try_from((offset * scale as f64).round() as i64)?,
            is_sync: key,
        },
    )?;
    Ok(())
}
/// Filmcraft's muxer writes identity track matrices. Preserve the original display transform
/// for copied pictures; rendered pictures are already upright and keep the identity matrix.
fn carry_transform(input: &Input, path: &Path) -> Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    let Container::Mp4(original) = &input.container else {
        return Ok(());
    };
    let original = &original.tracks[input.video()?];
    let src = crate::fc::reader(path).map_err(anyhow::Error::msg)?;
    let output = mp4::open(&src)?;
    let target = &output.tracks[output
        .track_of_kind(mp4::TrackKind::Video)
        .context("missing output video")?];
    let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
    for (_, a, b) in crate::media_metadata::atoms(
        &src,
        output.moov_offset + 8,
        filmcraft_media::ByteReader::len(&src),
    )
    .map_err(anyhow::Error::msg)?
    .into_iter()
    .filter(|(k, _, _)| k == b"trak")
    {
        for (_, start, end) in crate::media_metadata::atoms(&src, a, b)
            .map_err(anyhow::Error::msg)?
            .into_iter()
            .filter(|(k, _, _)| k == b"tkhd")
        {
            let mut head = [0; 24];
            filmcraft_media::ByteReader::read_at(&src, start, &mut head)?;
            let version = head[0];
            let id_offset = if version == 1 { 20 } else { 12 };
            let id = u32::from_be_bytes(head[id_offset..id_offset + 4].try_into()?);
            if id != target.id {
                continue;
            }
            let matrix = start + if version == 1 { 52 } else { 40 };
            ensure!(matrix + 44 <= end, "truncated track header");
            file.seek(SeekFrom::Start(matrix))?;
            for v in original.matrix {
                file.write_all(&v.to_be_bytes())?;
            }
            file.write_all(&(original.width.saturating_mul(65536)).to_be_bytes())?;
            file.write_all(&(original.height.saturating_mul(65536)).to_be_bytes())?;
        }
    }
    Ok(())
}
fn text_handlers(path: &Path) -> Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    let src = crate::fc::reader(path).map_err(anyhow::Error::msg)?;
    let file = mp4::open(&src)?;
    let mut output = std::fs::OpenOptions::new().write(true).open(path)?;
    for (_, a, b) in crate::media_metadata::atoms(
        &src,
        file.moov_offset + 8,
        filmcraft_media::ByteReader::len(&src),
    )
    .map_err(anyhow::Error::msg)?
    .into_iter()
    .filter(|(kind, _, _)| kind == b"trak")
    {
        let atoms = crate::media_metadata::atoms(&src, a, b).map_err(anyhow::Error::msg)?;
        let Some((_, start, _)) = atoms.iter().find(|(kind, _, _)| kind == b"tkhd") else {
            continue;
        };
        let mut head = [0; 24];
        filmcraft_media::ByteReader::read_at(&src, *start, &mut head)?;
        let p = if head[0] == 1 { 20 } else { 12 };
        let id = u32::from_be_bytes(head[p..p + 4].try_into()?);
        if !file.tracks.iter().any(|t| {
            t.id == id
                && t.entries
                    .first()
                    .is_some_and(|e| matches!(&e.format.0, b"tx3g" | b"text" | b"wvtt"))
        }) {
            continue;
        }
        for (_, a, b) in atoms.into_iter().filter(|(kind, _, _)| kind == b"mdia") {
            for (_, a, b) in crate::media_metadata::atoms(&src, a, b)
                .map_err(anyhow::Error::msg)?
                .into_iter()
                .filter(|(kind, _, _)| kind == b"hdlr")
            {
                ensure!(b >= a + 12, "truncated subtitle handler");
                output.seek(SeekFrom::Start(a + 8))?;
                output.write_all(b"sbtl")?;
            }
        }
    }
    Ok(())
}
/// Room for the `moov` of a packet copy of `input`'s samples inside `keeps` (every sample
/// with `None`): the sample count is known, so the reserve is too.
fn copy_moov_reserve(input: &Input, keeps: Option<&[(f64, f64)]>) -> u64 {
    let samples = input.tracks.iter().flat_map(|t| &t.samples)
        .filter(|s| keeps.is_none_or(|k| k.iter().any(|&(a, b)| s.pts >= a - 1e-6 && s.pts < b + 1e-6)))
        .count();
    crate::front_index::moov_reserve_samples(samples as u64)
}
fn new_mux(meta: &SourceMeta, path: &Path, dest: &Path, reserve_moov: u64) -> Result<mp4::Mp4Writer<std::fs::File>> {
    let brand = if dest
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mov"))
    {
        mp4::Brand::Mov
    } else {
        mp4::Brand::Mp4
    };
    let mut options = mp4::WriterOptions::new(brand);
    options.metadata = meta.mp4.clone();
    options.reserve_moov = reserve_moov;
    Ok(mp4::Mp4Writer::new(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .truncate(true)
            .open(path)?,
        options,
    )?)
}
fn cfg(entry: SampleEntry, language: &str) -> mp4::TrackConfig {
    let mut c = mp4::TrackConfig::new(entry, SCALE);
    c.language = language.into();
    c
}

fn validate_copy_ranges(video: &Track, keeps: &[(f64, f64)]) -> Result<()> {
    for &(a, b) in keeps {
        ensure!(
            video
                .samples
                .iter()
                .any(|s| s.key && (s.pts - a).abs() < 0.0001),
            "Stream-copy start is not a keyframe"
        );
        let end = video
            .samples
            .iter()
            .map(|s| s.pts + s.duration)
            .fold(0., f64::max);
        ensure!(
            (b - end).abs() < 0.05
                || video
                    .samples
                    .iter()
                    .any(|s| s.key && (s.pts - b).abs() < 0.0001),
            "Stream-copy end is not a keyframe"
        );
    }
    Ok(())
}

/// Lossless packet selection: key boundaries are checked again at the I/O boundary.
fn copy_ranges(
    input: &Input,
    mux: &mut mp4::Mp4Writer<std::fs::File>,
    keeps: &[(f64, f64)],
    check: &impl Fn() -> Result<()>,
    video_only: bool,
    metadata_edit: Option<MetadataEdit>,
) -> Result<()> {
    let vi = input.video()?;
    let video = &input.tracks[vi];
    validate_copy_ranges(video, keeps)?;
    for (ti, t) in input.tracks.iter().enumerate().filter(|(ti, t)| {
        (!video_only && t.kind == Kind::Audio)
            || (t.kind == Kind::Video && *ti == vi)
    }) {
        let mut entry = t
            .entry
            .clone()
            .context("This track has no lossless native MP4 mapping")?;
        if t.kind == Kind::Video && let Some(crop) = metadata_edit.and_then(|edit| edit.crop) {
            let Some(video) = entry.video.as_mut() else { anyhow::bail!("video sample entry has no clean-aperture fields") };
            let (x, y, w, h) = crop.pixels(video.width.into(), video.height.into());
            ensure!(w > 0 && h > 0, "crop has no pixels");
            let hx = i64::from(x) * 2 + i64::from(w) - i64::from(video.width);
            let vy = i64::from(y) * 2 + i64::from(h) - i64::from(video.height);
            video.clean_aperture = Some(filmcraft_isobmff::CleanAperture {
                width: (w, 1), height: (h, 1),
                horiz_offset: (i32::try_from(hx).context("crop horizontal offset overflows")?, 2),
                vert_offset: (i32::try_from(vy).context("crop vertical offset overflows")?, 2),
            });
        }
        if let CodecConfig::Pcm(pcm) = &entry.codec {
            let rate = pcm.sample_rate.round() as u32;
            ensure!(rate > 0, "invalid PCM sample rate");
            let width = pcm.bytes_per_frame() as usize;
            let mut config = mp4::TrackConfig::new(entry.clone(), rate);
            if let Some(edit) = metadata_edit {
                config.edits = vec![mp4::Edit { segment_duration: ((edit.range.1 - edit.range.0) * 1000.).round() as u64,
                    media_time: (edit.range.0 * rate as f64).round() as i64, media_rate: 65536 }];
            }
            let target = mux.add_track(config)?;
            for &(a, b) in keeps {
                for (i, s) in t.samples.iter().enumerate() {
                    let end = s.pts + s.duration;
                    if end <= a || s.pts >= b {
                        continue;
                    }
                    check()?;
                    let data = input.data(ti, i)?;
                    let frames = data.len() / width;
                    let first = (((a - s.pts).max(0.) * rate as f64).round() as usize).min(frames);
                    let last = (((b - s.pts).max(0.) * rate as f64).round() as usize).min(frames);
                    if last <= first {
                        continue;
                    }
                    mux.write_sample(
                        target,
                        mp4::WriteSample {
                            data: &data[first * width..last * width],
                            duration: (last - first) as u32,
                            composition_offset: 0,
                            is_sync: true,
                        },
                    )?;
                }
            }
            continue;
        }
        let first_dts = video.samples.first().map(|s| s.dts).unwrap_or(0.);
        let first_pts = video.samples.first().map(|s| s.pts).unwrap_or(0.);
        let delay = if t.kind == Kind::Video {
            (first_pts - first_dts).max(0.)
        } else {
            (-t.samples.first().map(|s| s.pts).unwrap_or(0.)).max(0.)
        };
        let scale = match &input.container {
            Container::Mp4(f) => f.tracks[ti].timescale,
            _ => SCALE,
        };
        let mut config = cfg(entry, &t.language);
        config.timescale = scale;
        config.media_start = Some((delay * scale as f64).round() as i64);
        if let Some(edit) = metadata_edit {
            let track_delay = if t.kind == Kind::Video { delay } else { (-t.samples.first().map(|s| s.pts).unwrap_or(0.)).max(0.) };
            config.edits = vec![mp4::Edit { segment_duration: ((edit.range.1 - edit.range.0) * 1000.).round() as u64,
                media_time: ((edit.range.0 + track_delay) * scale as f64).round() as i64, media_rate: 65536 }];
        } else if t.kind == Kind::Audio {
            config.edits = vec![mp4::Edit {
                segment_duration: (keeps.iter().map(|(a, b)| b - a).sum::<f64>() * 1000.).round()
                    as u64,
                media_time: (delay * scale as f64).round() as i64,
                media_rate: 65536,
            }];
        }
        let target = mux.add_track(config)?;
        for &(a, b) in keeps {
            let selected: Vec<_> = t
                .samples
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    (s.pts >= a - 0.000001 || (t.kind == Kind::Audio && a == 0. && s.pts < 0.))
                        && s.pts < b - 0.000001
                })
                .collect();
            if selected.is_empty() {
                continue;
            }
            for (i, s) in selected {
                check()?;
                let data = input.data(ti, i)?;
                let offset = if t.kind == Kind::Video {
                    s.pts - s.dts
                } else {
                    0.
                };
                // Audio packets remain whole. The output may differ by one compressed audio packet at a cut.
                let duration = if t.kind == Kind::Video {
                    s.duration
                } else {
                    s.duration.max(0.000001)
                };
                write_packet_scaled(mux, target, scale, &data, duration, offset, s.key)?;
            }
        }
    }
    Ok(())
}
struct H264 {
    encoder: filmcraft_h264enc::Encoder,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    w: usize,
    h: usize,
}
impl H264 {
    fn new(w: u32, h: u32, fps: f64) -> Result<Self> {
        ensure!(
            w > 0
                && h > 0
                && w.is_multiple_of(2)
                && h.is_multiple_of(2)
                && w <= 65535
                && h <= 65535,
            "H.264 export requires even dimensions within 65535 pixels"
        );
        let mut cfg =
            filmcraft_h264enc::EncoderConfig::new(w, h, (fps * 1000.).round() as u32, 1000);
        cfg.rate = filmcraft_h264enc::RateControl::Crf(16.);
        cfg.bframes = 0;
        cfg.keyint = (fps * 2.).round().max(1.) as u32;
        cfg.format = filmcraft_h264enc::PacketFormat::LengthPrefixed;
        cfg.threads = 2;
        Ok(Self {
            encoder: filmcraft_h264enc::Encoder::new(cfg)?,
            y: Vec::new(),
            u: Vec::new(),
            v: Vec::new(),
            w: w as usize,
            h: h as usize,
        })
    }
    fn entry(&self) -> Result<SampleEntry> {
        Ok(SampleEntry::avc(
            mp4::AvcConfig::parse(&self.encoder.avcc())?,
            self.w as u16,
            self.h as u16,
        ))
    }
    fn encode(
        &mut self,
        frame: &filmcraft_frame::VideoFrame,
        index: i64,
    ) -> Result<Vec<filmcraft_h264enc::Packet>> {
        let rgba = frame.to_rgba8();
        filmcraft_export::rgba_to_yuv420_8(
            &rgba,
            self.w,
            self.h,
            &mut self.y,
            &mut self.u,
            &mut self.v,
        );
        Ok(self.encoder.encode(
            &filmcraft_h264enc::YuvFrame {
                y: &self.y,
                u: &self.u,
                v: &self.v,
                y_stride: self.w,
                uv_stride: self.w / 2,
            },
            index,
        )?)
    }
}
/// Where an encoding export's packets go: an MP4/MOV writer, or a Matroska
/// file written directly ([`MkvSink`]).
trait PacketSink {
    fn add_track(&mut self, config: mp4::TrackConfig) -> Result<usize>;
    fn write_sample(&mut self, track: usize, sample: mp4::WriteSample) -> Result<()>;
}
impl<W: std::io::Write + std::io::Seek> PacketSink for mp4::Mp4Writer<W> {
    fn add_track(&mut self, config: mp4::TrackConfig) -> Result<usize> {
        Ok(mp4::Mp4Writer::add_track(self, config)?)
    }
    fn write_sample(&mut self, track: usize, sample: mp4::WriteSample) -> Result<()> {
        Ok(mp4::Mp4Writer::write_sample(self, track, sample)?)
    }
}
/// What an audio thread hands the writer: a packet and its duration in the
/// track's timescale, `None` once the stream is complete, or why it stopped.
type AudioMsg = Result<Option<(Vec<u8>, u32)>>;
/// The source's audio, encoded beside the video instead of after it: one
/// thread per stream, each a few seconds ahead in a bounded queue. The writer
/// takes a packet once the video has reached its time ([`AudioFeed::pump`]),
/// so the file is interleaved and the audio costs nothing after the last
/// frame (8.7 s per 10 minutes of stereo AAC, measured 2026-11-22).
struct AudioFeed {
    streams: Vec<AudioOut>,
}
struct AudioOut {
    config: Option<mp4::TrackConfig>,
    track: usize,
    rate: f64,
    /// Encoder delay in samples: the first packet starts this far before 0.
    priming: i64,
    /// Samples written so far.
    written: i64,
    peek: Option<(Vec<u8>, u32)>,
    done: bool,
    rx: std::sync::mpsc::Receiver<AudioMsg>,
}
impl AudioFeed {
    /// Start one encoder thread per audio stream of `path`, kept ranges laid
    /// end to end. PCM (16-bit) when `pcm`, otherwise 192 kbit/s AAC.
    fn spawn<'scope, 'env>(
        scope: &'scope std::thread::Scope<'scope, 'env>,
        path: &'env Path,
        keeps: &'env [(f64, f64)],
        pcm: bool,
        check: &'env (dyn Fn() -> Result<()> + Sync),
    ) -> Result<Self> {
        let source = crate::fc::open(path).map_err(anyhow::Error::msg)?;
        let rate = 48000u32;
        let mut streams = Vec::new();
        for (stream, a) in source.info().audio_streams.iter().enumerate() {
            let channels = a.channels as usize;
            ensure!((1..=8).contains(&channels), "unsupported audio channel count");
            // Preserve Filmcraft's channel order; no implicit downmix.
            let encoder = filmcraft_aac::Encoder::new(filmcraft_aac::EncoderConfig::cbr(
                rate, channels, 192000,
            ))?;
            let entry = if pcm {
                SampleEntry::pcm(mp4::PcmConfig {
                    bits: 16,
                    float: false,
                    big_endian: false,
                    signed: true,
                    channels: channels as u32,
                    sample_rate: rate as f64,
                })
            } else {
                SampleEntry::aac(encoder.audio_specific_config(), channels as u32, rate)
            };
            let mut config = mp4::TrackConfig::new(entry, rate);
            let priming = if pcm { 0 } else { encoder.priming_samples() as i64 };
            if !pcm {
                config.media_start = Some(priming);
                config.edits = vec![mp4::Edit {
                    segment_duration: (keeps.iter().map(|(a, b)| b - a).sum::<f64>() * 1000.)
                        .round() as u64,
                    media_time: priming,
                    media_rate: 65536,
                }];
            }
            // About five seconds of AAC, one of PCM: enough to stay ahead.
            let (tx, rx) = std::sync::mpsc::sync_channel::<AudioMsg>(256);
            scope.spawn(move || {
                let result = encode_audio(path, stream, channels, rate, keeps, pcm, encoder, &tx, check);
                let _ = tx.send(result.map(|()| None));
            });
            streams.push(AudioOut {
                config: Some(config),
                track: 0,
                rate: rate as f64,
                priming,
                written: 0,
                peek: None,
                done: false,
                rx,
            });
        }
        Ok(Self { streams })
    }
    /// Add the audio tracks, after the video's so the video stays first.
    fn add_tracks(&mut self, sink: &mut impl PacketSink) -> Result<()> {
        for s in &mut self.streams {
            if let Some(config) = s.config.take() {
                s.track = sink.add_track(config)?;
            }
        }
        Ok(())
    }
    /// Write every packet that starts before `until` (seconds of output),
    /// waiting for the encoder thread when it has not got there yet.
    fn pump(&mut self, sink: &mut impl PacketSink, until: f64) -> Result<()> {
        self.add_tracks(sink)?;
        for s in &mut self.streams {
            loop {
                if s.peek.is_none() {
                    if s.done {
                        break;
                    }
                    match s.rx.recv() {
                        Ok(Ok(Some(p))) => s.peek = Some(p),
                        Ok(Ok(None)) => {
                            s.done = true;
                            break;
                        }
                        Ok(Err(e)) => return Err(e),
                        Err(_) => anyhow::bail!("Audio encoder stopped"),
                    }
                }
                if (s.written - s.priming) as f64 / s.rate >= until {
                    break;
                }
                let (data, duration) = s.peek.take().unwrap();
                sink.write_sample(
                    s.track,
                    mp4::WriteSample { data: &data, duration, composition_offset: 0, is_sync: true },
                )?;
                s.written += duration as i64;
            }
        }
        Ok(())
    }
    fn finish(&mut self, sink: &mut impl PacketSink) -> Result<()> {
        self.pump(sink, f64::INFINITY)
    }
}
#[allow(clippy::too_many_arguments)]
fn encode_audio(
    path: &Path,
    stream: usize,
    channels: usize,
    rate: u32,
    keeps: &[(f64, f64)],
    pcm: bool,
    mut encoder: filmcraft_aac::Encoder,
    tx: &std::sync::mpsc::SyncSender<AudioMsg>,
    check: &(dyn Fn() -> Result<()> + Sync),
) -> Result<()> {
    let send = |p: (Vec<u8>, u32)| tx.send(Ok(Some(p))).map_err(|_| anyhow::anyhow!("Export writer stopped"));
    let source = crate::fc::open(path).map_err(anyhow::Error::msg)?;
    for &(a, b) in keeps {
        let start = (a * rate as f64).round() as i64;
        let end = (b * rate as f64).round() as i64;
        for pos in (start..end).step_by(rate as usize) {
            check()?;
            let count = (end - pos).min(rate as i64) as usize;
            let audio = source.audio_stream(stream, pos, count, rate)?;
            if pcm {
                let mut bytes = Vec::with_capacity(count * channels * 2);
                for i in 0..count {
                    for c in 0..channels {
                        bytes.extend(
                            (((audio.channels[c][i] * 32768.).round().clamp(-32768., 32767.))
                                as i16)
                                .to_le_bytes(),
                        );
                    }
                }
                send((bytes, count as u32))?;
            } else {
                for data in
                    encoder.encode(&audio.channels.iter().map(Vec::as_slice).collect::<Vec<_>>())
                {
                    send((data, 1024))?;
                }
            }
        }
    }
    if !pcm {
        for data in encoder.flush() {
            send((data, 1024))?;
        }
    }
    Ok(())
}
fn encode_ranges(
    input: &Input,
    path: &Path,
    mux: &mut mp4::Mp4Writer<std::fs::File>,
    keeps: &[(f64, f64)],
    crop: Option<(u32, u32, u32, u32)>,
    cancel: &AtomicBool,
) -> Result<()> {
    let check = || cancelled(cancel);
    std::thread::scope(|scope| {
        // Dropped on an error before the scope joins, which stops its threads.
        let mut audio = AudioFeed::spawn(scope, path, keeps, crop.is_some(), &check)?;
        encode_video_ranges(input, path, mux, keeps, crop, cancel, &mut audio)?;
        audio.finish(mux)
    })
}
fn encode_video_ranges(
    input: &Input,
    path: &Path,
    mux: &mut mp4::Mp4Writer<std::fs::File>,
    keeps: &[(f64, f64)],
    crop: Option<(u32, u32, u32, u32)>,
    cancel: &AtomicBool,
    audio: &mut AudioFeed,
) -> Result<()> {
    crate::media_metadata::read(path)
        .map_err(anyhow::Error::msg)?
        .check_sdr()
        .map_err(anyhow::Error::msg)?;
    let source = crate::fc::open(path).map_err(anyhow::Error::msg)?;
    let info = source.info();
    let vi = input.video()?;
    let (w, h) = crop.map(|(_, _, w, h)| (w, h)).unwrap_or((
        info.video.as_ref().context("no video")?.width,
        info.video.as_ref().context("no video")?.height,
    ));
    let fps = info.frame_rate().as_f64();
    ensure!(fps.is_finite() && fps > 0., "invalid frame rate");
    let mut h264 = if crop.is_none() {
        Some(H264::new(w, h, fps)?)
    } else {
        None
    };
    let mut prores =
        crop.map(|_| filmcraft_prores::Encoder::new(filmcraft_prores::Profile::Proxy, w, h));
    let entry = match &h264 {
        Some(e) => e.entry()?,
        None => SampleEntry::prores(mp4::FourCc(*b"apco"), w as u16, h as u16),
    };
    let rate = info.frame_rate();
    let scale = if crop.is_none() {
        u32::try_from(rate.num)?
    } else {
        match &input.container {
            Container::Mp4(f) => f.tracks[vi].timescale,
            _ => SCALE,
        }
    };
    let mut config = cfg(entry, "und");
    config.timescale = scale;
    let track = mux.add_track(config)?;
    audio.add_tracks(mux)?;
    let mut index = 0i64;
    let mut out = 0.;
    for s in {
        let mut samples = input.tracks[vi].samples.clone();
        samples.sort_by(|a, b| a.pts.total_cmp(&b.pts));
        samples
    } {
        if keep_time(keeps, s.pts).is_none() {
            continue;
        }
        cancelled(cancel)?;
        let frame = source.video_frame(filmcraft_media::FrameRequest::full(
            filmcraft_time::Tick::from_seconds_f64(s.pts.max(0.)),
        ))?;
        let frame = if let Some((x, y, w, h)) = crop {
            ensure!(
                x.checked_add(w).is_some_and(|n| n <= frame.width)
                    && y.checked_add(h).is_some_and(|n| n <= frame.height),
                "crop outside decoded picture"
            );
            Arc::new(frame.cropped(filmcraft_frame::Region {
                x: x as usize,
                y: y as usize,
                w: w as usize,
                h: h as usize,
            }))
        } else {
            frame
        };
        audio.pump(mux, out)?;
        out += if h264.is_some() { rate.den as f64 / rate.num as f64 } else { s.duration };
        if let Some(enc) = h264.as_mut() {
            for p in enc.encode(&frame, index)? {
                write_packet_scaled(
                    mux,
                    track,
                    scale,
                    &p.data,
                    rate.den as f64 / rate.num as f64,
                    0.,
                    p.keyframe,
                )?;
            }
        }
        if let Some(enc) = prores.as_mut() {
            let mut p = filmcraft_prores::Frame::new(
                w,
                h,
                filmcraft_prores::ChromaFormat::Yuv422,
                10,
                false,
            );
            filmcraft_export::rgba_to_yuv422_10(
                &frame.to_rgba8(),
                w as usize,
                h as usize,
                &mut p.y,
                &mut p.cb,
                &mut p.cr,
            );
            write_packet_scaled(mux, track, scale, &enc.encode(&p)?, s.duration, 0., true)?;
        }
        index += 1;
    }
    if let Some(enc) = h264.as_mut() {
        for p in enc.encoder.flush() {
            write_packet_scaled(
                mux,
                track,
                scale,
                &p.data,
                rate.den as f64 / rate.num as f64,
                0.,
                p.keyframe,
            )?;
        }
    }
    Ok(())
}

/// Locate only the GOPs intersected by an exact trim boundary. Whole GOPs
/// remain coded packets, including when frame mode was selected unnecessarily.
fn trim_regions(input: &Input, keeps: &[(f64, f64)]) -> Result<Vec<crate::smart::Region>> {
    let video = &input.tracks[input.video()?];
    let duration = video.samples.iter().map(|s| s.pts + s.duration).fold(0., f64::max);
    let mut keys: Vec<_> = video.samples.iter().filter(|s| s.key).map(|s| s.pts).collect();
    keys.sort_by(f64::total_cmp);
    let mut regions = Vec::new();
    for (i, &start) in keys.iter().enumerate() {
        let end = keys.get(i + 1).copied().unwrap_or(duration);
        let mut boundaries: Vec<_> = keeps.iter().flat_map(|&(a, b)| [a, b])
            .filter(|t| *t > start + 0.0001 && *t < end - 0.0001).collect();
        boundaries.sort_by(f64::total_cmp);
        boundaries.dedup_by(|a, b| (*a - *b).abs() < 0.0001);
        if !boundaries.is_empty() {
            regions.push(crate::smart::Region { start, encode_start: start, end, boundaries });
        }
    }
    Ok(regions)
}

/// Copy the source file verbatim beside the original, keeping its extension.
#[cfg(test)]
pub(crate) fn copy_source_file(path: &Path) -> Result<PathBuf> {
    copy_sibling(path, "copy")
}

pub(crate) fn next_render_path(path: &Path) -> Result<PathBuf> {
    next_output_path(path, "render")
}

pub(crate) fn next_output_path(path: &Path, suffix: &str) -> Result<PathBuf> {
    for n in 1u64.. {
        let dest = sibling_path(path, suffix, n)?;
        if !dest.try_exists()? { return Ok(dest); }
    }
    unreachable!()
}

fn sibling_path(path: &Path, suffix: &str, n: u64) -> Result<PathBuf> {
    let mut name = path.file_stem().context("source has no filename")?.to_os_string();
    name.push(".");
    name.push(suffix);
    if n > 1 { name.push(format!("-{n}")); }
    if let Some(ext) = path.extension() {
        name.push(".");
        name.push(ext);
    }
    Ok(path.with_file_name(name))
}

fn copy_sibling(path: &Path, suffix: &str) -> Result<PathBuf> {
    ensure!(path.metadata()?.is_file(), "source is not a regular file");
    let mut input = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    for n in 1u64.. {
        let dest = sibling_path(path, suffix, n)?;
        let result = std::fs::OpenOptions::new().write(true).create_new(true).open(&dest);
        let mut output = match result {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).with_context(|| format!("creating {}", dest.display())),
        };
        let copied = std::io::copy(&mut input, &mut output).and_then(|_| output.sync_all());
        drop(output);
        if let Err(error) = copied {
            if let Err(cleanup) = std::fs::remove_file(&dest) {
                log::warn!("Could not remove incomplete source copy {}: {cleanup}", dest.display());
            }
            return Err(error).with_context(|| format!("writing {}", dest.display()));
        }
        return Ok(dest);
    }
    unreachable!()
}

/// Snapshot the focused timeline. A split at an existing keyframe has no
/// on-disk effect. Preserve the entire container whenever that is possible.
#[cfg(test)]
pub(crate) fn render_timeline_file(path: &Path, keeps: Vec<(f64, f64)>,
    chapters: Option<Vec<crate::cut::Chapter>>, trimmed: bool) -> Result<PathBuf> {
    render_timeline_to(path, keeps, chapters, trimmed, None, None).map(|(path, _)| path)
}

pub(crate) fn render_timeline_to(path: &Path, keeps: Vec<(f64, f64)>,
    chapters: Option<Vec<crate::cut::Chapter>>, trimmed: bool, target: Option<&Path>, record: Option<&crate::encode_recovery::Record>) -> Result<(PathBuf, Vec<String>)> {
    let copy = || -> Result<PathBuf> {
        let Some(dest) = target else { return copy_sibling(path, "render"); };
        write_new_export(dest, |stage| {
            std::fs::copy(path, stage)?;
            Ok(())
        })?;
        Ok(dest.to_owned())
    };
    validate_ranges(&keeps)?;
    let only_splits = !trimmed && chapters.is_none();
    if only_splits && keeps.len() == 1 {
        return copy().map(|path| (path, Vec::new()));
    }
    let input = Input::open(path)?;
    if only_splits && trim_regions(&input, &keeps)?.is_empty() {
        return copy().map(|path| (path, Vec::new()));
    }
    ensure!(input.tracks.iter().filter(|t| t.kind == Kind::Video).count() == 1,
        "Timeline Render cannot preserve additional video tracks in an edited file");
    match &input.container {
        Container::Mp4(f) => {
            let chapter_ids: Vec<_> = f.tracks.iter().flat_map(|t| &t.references)
                .filter(|(kind, _)| &kind.0 == b"chap").flat_map(|(_, ids)| ids.iter().copied()).collect();
            for (t, original) in input.tracks.iter().zip(&f.tracks) {
                ensure!(t.kind != Kind::Other || chapter_ids.contains(&original.id),
                    "Timeline Render cannot preserve auxiliary track {}", original.id);
                ensure!(t.kind != Kind::Subtitle || t.entry.as_ref()
                    .is_some_and(|e| matches!(&e.format.0, b"tx3g" | b"text" | b"wvtt")),
                    "Timeline Render cannot preserve subtitle track {}", original.id);
            }
        }
        Container::Mkv(_) => ensure!(input.tracks.iter().all(|t| t.kind != Kind::Other),
            "Timeline Render cannot preserve this auxiliary Matroska track"),
    }
    let chapters = match chapters {
        Some(list) => list,
        None => crate::media_metadata::timeline(path).map_err(anyhow::Error::msg)?
            .map(|timeline| timeline.chapters).unwrap_or_default(),
    };
    let chapters = crate::cut::output_chapters(&chapters, &keeps);
    let work = ExportOutput::new(target.unwrap_or(path))?;
    let staged = Pending(work.0);
    let warnings = export_input(false, input, path, &staged.0, &keeps, false, &chapters, None, None, None, &AtomicBool::new(false), &|| {}, record)?;
    if let Some(dest) = target {
        publish_by_rename(&staged.0, dest)?;
        return Ok((dest.to_owned(), warnings));
    }
    for n in 1u64.. {
        let dest = sibling_path(path, "render", n)?;
        match publish_by_rename(&staged.0, &dest) {
            Ok(()) => return Ok((dest, warnings)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    unreachable!()
}

pub(crate) fn export(
    path: &Path,
    dest: &Path,
    keeps: &[(f64, f64)],
    copy: bool,
    chapters: &[ExportChapter],
    crop: Option<(u32, u32, u32, u32)>,
) -> Result<Vec<String>> {
    export_with_cancel(path, dest, keeps, copy, chapters, crop, &AtomicBool::new(false))
}

pub(crate) fn export_with_cancel(
    path: &Path,
    dest: &Path,
    keeps: &[(f64, f64)],
    copy: bool,
    chapters: &[ExportChapter],
    crop: Option<(u32, u32, u32, u32)>,
    cancel: &AtomicBool,
) -> Result<Vec<String>> {
    export_with_checkpoint(path, dest, keeps, copy, chapters, crop, cancel, &|| {}, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn export_with_checkpoint(
    path: &Path,
    dest: &Path,
    keeps: &[(f64, f64)],
    copy: bool,
    chapters: &[ExportChapter],
    crop: Option<(u32, u32, u32, u32)>,
    cancel: &AtomicBool,
    checkpoint: &impl Fn(),
    record: Option<&crate::encode_recovery::Record>,
) -> Result<Vec<String>> {
    export_tracks(false, path, dest, keeps, copy, chapters, crop, cancel, checkpoint, record)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn export_tracks(
    video_only: bool,
    path: &Path,
    dest: &Path,
    keeps: &[(f64, f64)],
    copy: bool,
    chapters: &[ExportChapter],
    crop: Option<(u32, u32, u32, u32)>,
    cancel: &AtomicBool,
    checkpoint: &impl Fn(),
    record: Option<&crate::encode_recovery::Record>,
) -> Result<Vec<String>> {
    export_input(video_only, Input::open(path)?, path, dest, keeps, copy, chapters, crop, None, None, cancel, checkpoint, record)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Replacement {
    pub atomic: bool,
    pub remove: bool,
}

/// Stage and validate before touching the original, even in two-step mode.
pub(crate) fn replace_edit(path: &Path, edit: MetadataEdit, options: Replacement) -> Result<()> {
    let mkv = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mkv"));
    ensure!(mkv || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4") || e.eq_ignore_ascii_case("mov") || e.eq_ignore_ascii_case("m4v")),
        "Lossless metadata Save currently supports MP4, MOV and MKV sources");
    ensure!(!mkv || edit.crop.is_none(), "Matroska crop metadata is not supported by the current writer; use Export");
    ensure!(edit.range.0.is_finite() && edit.range.1.is_finite() && edit.range.0 >= 0. && edit.range.1 > edit.range.0,
        "invalid metadata edit range");
    let input = Input::open(path)?;
    let duration = input.tracks[input.video()?].samples.iter().map(|s| s.pts + s.duration).fold(0., f64::max);
    ensure!(edit.range.1 <= duration + 0.05, "metadata edit range exceeds source duration");
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().unwrap_or_default().to_string_lossy();
    let temp_name = format!("{stem}.metadata-{}.partial.{ext}", std::process::id());
    let temp = path.with_file_name(temp_name);
    ensure!(!temp.exists(), "metadata save staging file already exists: {}", temp.display());
    let full = [(0., duration)];
    let chapters = crate::media_metadata::timeline(path).map_err(anyhow::Error::msg)?
        .map(|t| crate::cut::output_chapters(&t.chapters, &[edit.range])).unwrap_or_default();
    let result = if options.remove {
        ensure!(edit.crop.is_none(), "Permanent trimming cannot discard a metadata crop");
        export_input(false, input, path, &temp, &[edit.range], true, &chapters, None, None, None,
            &AtomicBool::new(false), &|| {}, None)
    } else { export_input(false, input, path, &temp, &full, true, &chapters, None, if mkv { None } else { Some(edit) },
        if mkv { Some(edit.range) } else { None },
        &AtomicBool::new(false), &|| {}, None) };
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if options.atomic {
        std::fs::rename(&temp, path).with_context(|| format!("Could not replace source. Staged file retained at {}", temp.display()))?;
    } else {
        // Some volumes cannot rename over an existing file. Hold the original
        // in a private sibling directory until the second rename succeeds.
        let dir = temp.with_extension("rollback");
        std::fs::create_dir(&dir)?;
        let original = dir.join(path.file_name().context("missing source name")?);
        std::fs::rename(path, &original)?;
        if let Err(error) = std::fs::rename(&temp, path) {
            std::fs::rename(&original, path).with_context(|| format!("Could not install edit ({error}). Original retained at {}", original.display()))?;
            let _ = std::fs::remove_dir(&dir);
            anyhow::bail!("Original restored after {error}. Staged file retained at {}", temp.display());
        }
        if let Err(error) = std::fs::remove_file(&original).and_then(|_| std::fs::remove_dir(&dir)) {
            log::warn!("Saved, but could not clean up {}: {error}", dir.display());
        }
    }
    Ok(())
}

/// Default sibling for a metadata copy. Publication still uses exclusive creation.
pub(crate) fn next_save_path(path: &Path) -> Result<PathBuf> {
    next_output_path(path, "save")
}

pub(crate) fn save_metadata_copy(path: &Path, edit: MetadataEdit, dest: PathBuf) -> Result<PathBuf> {
    write_new_export(&dest, |partial| export_metadata_copy(path, partial, edit))?;
    Ok(dest)
}

pub(crate) fn export_metadata_copy(path: &Path, dest: &Path, edit: MetadataEdit) -> Result<Vec<String>> {
    let mkv = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mkv"));
    let mp4_family = |ext: &std::ffi::OsStr| ["mp4", "mov", "m4v"].iter().any(|e| ext.eq_ignore_ascii_case(e));
    ensure!((path.extension().is_some_and(mp4_family) && dest.extension().is_some_and(mp4_family))
        || (mkv && dest.extension().is_some_and(|e| e.eq_ignore_ascii_case("mkv"))),
        "metadata copy requires matching MP4/MOV or MKV containers");
    ensure!(!mkv || edit.crop.is_none(), "Matroska crop metadata is not supported by the current writer; use Export");
    let input = Input::open(path)?;
    let duration = input.tracks[input.video()?].samples.iter().map(|s| s.pts + s.duration).fold(0., f64::max);
    let chapters = crate::media_metadata::timeline(path).map_err(anyhow::Error::msg)?
        .map(|t| crate::cut::output_chapters(&t.chapters, &[edit.range])).unwrap_or_default();
    export_input(false, input, path, dest, &[(0., duration)], true, &chapters, None, if mkv { None } else { Some(edit) },
        if mkv { Some(edit.range) } else { None },
        &AtomicBool::new(false), &|| {}, None)
}

#[allow(clippy::too_many_arguments)]
fn export_input(video_only: bool, input: Input, path: &Path, dest: &Path, keeps: &[(f64, f64)], copy: bool,
    chapters: &[ExportChapter], crop: Option<(u32, u32, u32, u32)>, metadata_edit: Option<MetadataEdit>, ordered_range: Option<(f64, f64)>, cancel: &AtomicBool,
    checkpoint: &impl Fn(), record: Option<&crate::encode_recovery::Record>) -> Result<Vec<String>> {
    let check = || {
        checkpoint();
        cancelled(cancel)
    };
    validate_ranges(keeps)?;
    if metadata_edit.is_some() {
        ensure!(matches!(&input.container, Container::Mp4(_)), "Lossless metadata edits currently require MP4 or MOV");
        ensure!(crop.is_none(), "pixel rendering and metadata edits cannot be combined");
        let Container::Mp4(file) = &input.container else { unreachable!() };
        ensure!(input.tracks.iter().filter(|t| t.kind == Kind::Video).count() == 1,
            "Lossless metadata edits cannot preserve additional video tracks");
        let chapter_ids: Vec<_> = file.tracks.iter().flat_map(|t| &t.references)
            .filter(|(kind, _)| &kind.0 == b"chap").flat_map(|(_, ids)| ids.iter().copied()).collect();
        for (track, original) in input.tracks.iter().zip(&file.tracks) {
            ensure!(track.kind != Kind::Other || chapter_ids.contains(&original.id),
                "Lossless metadata edits cannot preserve auxiliary track {}", original.id);
            ensure!(track.kind != Kind::Subtitle || track.entry.as_ref()
                .is_some_and(|entry| matches!(&entry.format.0, b"tx3g" | b"text" | b"wvtt")),
                "Lossless metadata edits cannot preserve subtitle track {}", original.id);
        }
    }
    ensure!(
        path != dest && (!dest.exists() || path.canonicalize()? != dest.canonicalize()?),
        "source must never be overwritten"
    );
    ensure!(
        dest.extension()
            .is_some_and(|e| ["mp4", "m4v", "mov", "mkv", "webm"]
                .iter()
                .any(|v| e.eq_ignore_ascii_case(v))),
        "unsupported output container"
    );
    let mkv = dest
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mkv") || e.eq_ignore_ascii_case("webm"));
    // Subtitles and tags come from the ORIGINAL file, whatever the video
    // goes through on the way.
    let native = if !mkv && matches!(input.container, Container::Mp4(_)) &&
        path.extension().zip(dest.extension()).is_some_and(|(a,b)| a.eq_ignore_ascii_case(b)) {
        Some(movie_tags(&input)?).filter(|t| !t.user.is_empty() || !t.movie.is_empty())
    } else { None };
    let mut spans: Vec<(f64, f64)> = Vec::new();
    let subtitle_ranges = metadata_edit.map_or_else(|| keeps.to_vec(), |edit| vec![edit.range]);
    for (a, b) in subtitle_ranges {
        if let Some(last) = spans.last_mut() && last.1 == a { last.1 = b; }
        else { spans.push((a, b)); }
    }
    let subs = if video_only { Vec::new() } else { subtitle_tracks(&input, &spans, mkv)? };
        let source_rotation = if mkv && crop.is_none() && metadata_edit.is_none() && let Container::Mkv(f) = &input.container {
        f.tracks[input.video()?].video.as_ref().and_then(|v| v.projection.as_ref())
            .filter(|p| p.projection_type == 0 && p.yaw == 0. && p.pitch == 0.).map(|p| p.roll)
    } else { None };
    let meta = source_meta(&input, path);
    if mkv && let Some(movie) = record.and_then(|r| r.finished_movie(path)) {
        check()?;
        remux_mkv(&movie, dest, chapters, &meta, &subs, source_rotation, ordered_range)?;
        ExportOutput(movie).published();
        return Ok(Vec::new());
    }
    // Pixel edits always encode every kept frame. Exact trims without pixel
    // edits repair only intersected GOPs, then use the existing lossless muxer.
    // Unsupported smart-encoding formats fail explicitly; never silently fall
    // back to a full transcode.
    let repaired = if !copy && crop.is_none() {
        let regions = trim_regions(&input, keeps)?;
        if regions.is_empty() { None } else { Some(Pending(smart_work(path, &regions, cancel, false, None)?.0)) }
    } else { None };
    let input = if let Some(work) = &repaired { Input::open(&work.0)? } else { input };
    let copy = crop.is_none();
    let temp = ExportOutput::new(dest)?;
    // The Matroska path remuxes this movie and reserves its own room.
    let reserve = if mkv { 0 } else { copy_moov_reserve(&input, Some(&spans)) };
    let mut mux = new_mux(&meta, &temp.0, dest, reserve)?;
    if copy {
        copy_ranges(&input, &mut mux, keeps, &check, video_only, metadata_edit)?;
    } else {
        encode_ranges(&input, path, &mut mux, keeps, crop, cancel)?;
    }
    // The Matroska remux writes subtitles, Chapters and tags itself.
    if !mkv {
        write_subs_mp4(&mut mux, &subs)?;
    }
    ensure!(!cancel.load(std::sync::atomic::Ordering::Relaxed), "Export cancelled");
    mux.finish()?;
    if copy {
        carry_transform(&input, &temp.0)?;
    }
    if !mkv {
        text_handlers(&temp.0)?;
    }
    let tags: &[(String, String)] = if mp4_brand(dest) { &meta.mp4 } else { &[] };
    finish_mp4(&temp.0, chapters, !mkv, tags, native)?;
    if !mkv {
        crate::front_index::seat_moov(&temp.0)?;
    }
    if mkv && let Some(record) = record && let Err(error) = record.mark_movie(path, &temp.0) {
        log::warn!("Could not save remux checkpoint: {error:#}");
    }
    check()?;
    let warnings = if mkv {
        remux_mkv(&temp.0, dest, chapters, &meta, &subs, source_rotation, ordered_range)?;
        Vec::new()
    } else {
        let warnings = temp.validate_movie()?;
        std::fs::rename(&temp.0, dest)?;
        warnings
    };
    temp.published();
    Ok(warnings)
}
fn ebml(id: u32, data: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    filmcraft_matroska::ebml::write_id(&mut b, id);
    filmcraft_matroska::ebml::write_size(&mut b, data.len() as u64, 1);
    b.extend(data);
    b
}
fn uint(id: u32, v: u64) -> Vec<u8> {
    let n = (8 - v.leading_zeros() as usize / 8).max(1);
    ebml(id, &v.to_be_bytes()[8 - n..])
}
/// A Matroska track for an MP4 sample entry (no codec delay: the caller's).
fn mkv_track(
    video: bool,
    e: &SampleEntry,
    language: &str,
    name: Option<String>,
) -> Result<filmcraft_matroska::TrackSpec> {
    let (id, private) = match &e.codec {
        CodecConfig::Avc(c) => ("V_MPEG4/ISO/AVC", c.to_bytes()),
        CodecConfig::Hevc(c) => ("V_MPEGH/ISO/HEVC", c.to_bytes()),
        CodecConfig::Av1(c) => ("V_AV1", c.to_bytes()),
        CodecConfig::ProRes { fourcc } => ("V_PRORES", fourcc.0.to_vec()),
        CodecConfig::Vp9(_) => ("V_VP9", Vec::new()),
        CodecConfig::Opus(c) => {
            let mut head = b"OpusHead".to_vec();
            head.extend([1, c.output_channels]);
            head.extend(c.pre_skip.to_le_bytes());
            head.extend(c.input_sample_rate.to_le_bytes());
            head.extend(c.output_gain.to_le_bytes());
            head.push(c.channel_mapping_family);
            head.extend(&c.channel_mapping);
            ("A_OPUS", head)
        }
        CodecConfig::Aac(c) => ("A_AAC", c.asc.clone()),
        CodecConfig::Pcm(_) => ("A_PCM/INT/LIT", Vec::new()),
        _ => anyhow::bail!("codec has no native Matroska export mapping"),
    };
    let mut spec = filmcraft_matroska::TrackSpec::new(
        if video {
            filmcraft_matroska::TrackKind::Video
        } else {
            filmcraft_matroska::TrackKind::Audio
        },
        id,
    );
    spec.codec_private = private;
    spec.language = Some(language.to_owned());
    spec.name = name;
    if matches!(e.codec, CodecConfig::Opus(_)) {
        spec.seek_pre_roll_ns = 80_000_000;
    }
    spec.video_size = e.video.as_ref().map(|v| (v.width as u32, v.height as u32));
    spec.audio = e
        .audio
        .as_ref()
        .map(|a| (a.sample_rate, a.channels as u64, Some(a.sample_size as u64)));
    Ok(spec)
}
/// The part of an export in progress that is already a playable Matroska file: the file, the
/// bytes through the last whole cluster written, and the media time those clusters reach.
/// The Matroska writer leaves the segment size unknown and writes each cluster whole, so every
/// published length ends on a cluster boundary and the prefix reads as a complete file. It has
/// no Cues until the writer finishes; its `Info/Duration` is kept at the media written so far
/// (see [`LiveFile`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LiveExport {
    pub path: PathBuf,
    pub bytes: u64,
    pub end_s: f64,
}
pub(crate) type LiveSlot = Arc<Mutex<Option<LiveExport>>>;

/// The Matroska writer's file, publishing each whole element it writes to a [`LiveSlot`].
/// `next` is the pts (seconds, f64 bits) of the video frame being written: a cluster is
/// flushed when that frame starts the next one, so the flushed media ends there. Publishing
/// stops at the first real seek, which is the writer back-patching its header in `finish`.
///
/// The writer puts `Info/Duration = 0` in the header and back-patches it only in `finish`, so
/// an export that is still running, or that stopped, would claim to last no time at all
/// (RFC 9559 requires a Duration above zero, and players that believe it show one frame and
/// stall: Switchblade, 2026-12-16). After each element, the Duration is rewritten in place to
/// `end`, the end (ns) of every frame handed to the writer before the one being written: a
/// cluster is flushed when a frame starts the next one, so that is exactly what the file holds.
struct LiveFile {
    file: std::fs::File,
    pos: u64,
    path: PathBuf,
    live: Option<LiveSlot>,
    next: Arc<std::sync::atomic::AtomicU64>,
    end: Arc<std::sync::atomic::AtomicU64>,
    /// File offset of the header's 8-byte `Info/Duration` float.
    duration_at: Option<u64>,
    /// The last end written there.
    patched: u64,
    finishing: bool,
}
impl LiveFile {
    fn new(file: std::fs::File, path: PathBuf, live: Option<LiveSlot>) -> Self {
        Self {
            file,
            pos: 0,
            path,
            live,
            next: Arc::new(0f64.to_bits().into()),
            end: Arc::new(0.into()),
            duration_at: None,
            patched: 0,
            finishing: false,
        }
    }
    /// Keep `Info/Duration` at the media the file holds so far.
    fn patch_duration(&mut self) -> std::io::Result<()> {
        let end = self.end.load(Ordering::Relaxed);
        if let Some(at) = self.duration_at
            && end > self.patched
        {
            let ticks = end as f64 / MKV_TIMESTAMP_SCALE as f64;
            std::os::unix::fs::FileExt::write_all_at(&self.file, &ticks.to_be_bytes(), at)?;
            self.patched = end;
        }
        Ok(())
    }
}
/// Nanoseconds per Matroska tick in Abner's exports: microseconds, the timeline's own unit.
const MKV_TIMESTAMP_SCALE: u64 = 1000;

/// Offset of the 8-byte `Info/Duration` value in a Matroska header (EBML header, then the
/// Segment's first children up to `Info`), as `MkvWriter::new` writes it in one piece.
fn mkv_duration_offset(header: &[u8]) -> Option<usize> {
    use filmcraft_matroska::{ebml, element_ids as id};
    let element = |at: usize| -> Option<(u32, usize, Option<u64>)> {
        let (eid, il) = ebml::read_id(header.get(at..)?)?;
        let (size, sl) = ebml::read_size(header.get(at + il..)?)?;
        Some((eid, at + il + sl, size.known()))
    };
    let (eid, data, size) = element(0)?;
    if eid != id::EBML {
        return None;
    }
    let (eid, mut at, _) = element(data + size? as usize)?;
    if eid != id::SEGMENT {
        return None;
    }
    loop {
        let (eid, data, size) = element(at)?;
        let size = size? as usize;
        if eid == id::INFO {
            let mut child = data;
            while child < data + size {
                let (cid, cdata, csize) = element(child)?;
                let csize = csize? as usize;
                if cid == id::DURATION && csize == 8 {
                    return Some(cdata);
                }
                child = cdata + csize;
            }
            return None;
        }
        at = data + size;
    }
}
impl std::io::Write for LiveFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.file.write(buf)?;
        self.pos += n as u64;
        Ok(n)
    }
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        if self.pos == 0 {
            self.duration_at = mkv_duration_offset(buf).map(|at| at as u64);
        }
        self.file.write_all(buf)?;
        self.pos += buf.len() as u64;
        if !self.finishing {
            self.patch_duration()?;
        }
        if !self.finishing && let Some(live) = &self.live {
            let end_s = f64::from_bits(self.next.load(Ordering::Relaxed));
            *live.lock().unwrap() = Some(LiveExport { path: self.path.clone(), bytes: self.pos, end_s });
        }
        Ok(())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
impl std::io::Seek for LiveFile {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        if to != std::io::SeekFrom::Current(0) {
            self.finishing = true;
        }
        self.pos = self.file.seek(to)?;
        Ok(self.pos)
    }
}

/// Packets to the export's own muxer and, best effort, to a scratch Matroska file that
/// shows the export while it renders (an MP4/MOV target is unreadable until its `moov` is
/// written). The scratch file is a packet copy: nothing is encoded twice, and the export
/// itself stays a plain, unfragmented movie. A failure of the scratch file only ends it.
struct LiveTee<'a, S> {
    main: S,
    live: Option<MkvSink<'a>>,
    /// The scratch file's track for each of the main muxer's.
    tracks: Vec<Option<usize>>,
}
impl<S: PacketSink> PacketSink for LiveTee<'_, S> {
    fn add_track(&mut self, config: mp4::TrackConfig) -> Result<usize> {
        let live = self.live.as_mut().map(|l| l.add_track(config.clone()));
        let track = self.main.add_track(config)?;
        let live = match live {
            Some(Ok(t)) => Some(t),
            Some(Err(e)) => {
                log::warn!("live export view: {e:#}");
                self.live = None;
                None
            }
            None => None,
        };
        if self.tracks.len() <= track { self.tracks.resize(track + 1, None); }
        self.tracks[track] = live;
        Ok(track)
    }
    fn write_sample(&mut self, track: usize, sample: mp4::WriteSample) -> Result<()> {
        self.main.write_sample(track, sample)?;
        if let (Some(live), Some(Some(t))) = (self.live.as_mut(), self.tracks.get(track))
            && let Err(e) = live.write_sample(*t, sample)
        {
            log::warn!("live export view: {e:#}");
            self.live = None;
        }
        Ok(())
    }
}

/// The scratch file behind an MP4/MOV export's live view, removed with the export job. A
/// player still reading it keeps its open file.
struct LiveScratch(PathBuf);
impl Drop for LiveScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A Matroska export written directly, instead of muxed as MP4 and remuxed
/// (which wrote the file twice: 2.35 s for 1.5 GB, 2026-11-22). Tracks are
/// collected until the first packet, when the writer starts with the
/// subtitle tracks after them; cues are interleaved by time as packets come.
/// Timing is the MP4 writer's: per-track timescale ticks, `media_start` as
/// the codec delay (AAC priming), as [`remux_mkv`] reads the MP4 back.
struct MkvSink<'a> {
    file: Option<LiveFile>,
    /// `LiveFile::next` of the file: the pts of the video frame being written.
    next: Arc<std::sync::atomic::AtomicU64>,
    /// `LiveFile::end` of the file: the end (ns) of the frames written before this one.
    end: Arc<std::sync::atomic::AtomicU64>,
    /// The video track's frame duration (ns): its `DefaultDuration`, the frame rate a
    /// reader gets from the track header instead of from the blocks.
    frame_ns: Option<u64>,
    /// Bytes reserved after `Tracks` for the Cues and metadata (`MuxOptions::reserve_bytes`).
    reserve: u64,
    title: Option<String>,
    specs: Vec<filmcraft_matroska::TrackSpec>,
    /// Per track: timescale, next decode time and start, in ticks.
    timing: Vec<(u32, i64, i64)>,
    slots: Vec<Slot>,
    meta: &'a SourceMeta,
    subs: &'a [SubTrack],
    /// The next cue of each subtitle track.
    cue: Vec<usize>,
    writer: Option<filmcraft_matroska::MkvWriter<LiveFile>>,
}
impl<'a> MkvSink<'a> {
    fn new(file: LiveFile, meta: &'a SourceMeta, subs: &'a [SubTrack]) -> Self {
        Self {
            next: file.next.clone(),
            end: file.end.clone(),
            frame_ns: None,
            reserve: 0,
            file: Some(file),
            title: meta.title.clone(),
            specs: Vec::new(),
            timing: Vec::new(),
            slots: Vec::new(),
            meta,
            subs,
            cue: vec![0; subs.len()],
            writer: None,
        }
    }
    /// Reserve `bytes` after `Tracks` for the index and metadata.
    fn reserve(mut self, bytes: u64) -> Self {
        self.reserve = bytes;
        self
    }
    /// Give the video track a `DefaultDuration` of one frame at `fps`.
    fn frame_rate(mut self, fps: f64) -> Self {
        self.frame_ns = (fps.is_finite() && fps > 0.).then(|| (1e9 / fps).round() as u64);
        self
    }
    fn writer(&mut self) -> Result<&mut filmcraft_matroska::MkvWriter<LiveFile>> {
        if self.writer.is_none() {
            let mut specs = std::mem::take(&mut self.specs);
            for sub in self.subs {
                let mut spec = mkv_sub(sub);
                spec.name = self.name(Slot::Subtitle(sub.track));
                specs.push(spec);
                self.slots.push(Slot::Subtitle(sub.track));
            }
            self.writer = Some(filmcraft_matroska::MkvWriter::new(
                self.file.take().context("Matroska writer already finished")?,
                specs,
                filmcraft_matroska::MuxOptions {
                    timestamp_scale: MKV_TIMESTAMP_SCALE,
                    title: self.title.clone(),
                    reserve_bytes: self.reserve,
                    ..Default::default()
                },
            )?);
        }
        Ok(self.writer.as_mut().unwrap())
    }
    fn name(&self, slot: Slot) -> Option<String> {
        self.meta.tracks.iter().find(|t| t.slot == slot).and_then(|t| t.name.clone())
    }
    /// Write every cue that starts before `until_ns` (all of them for `None`).
    fn cues(&mut self, until_ns: Option<i64>) -> Result<()> {
        let n = self.timing.len();
        for si in 0..self.subs.len() {
            let sub = &self.subs[si];
            while let Some(c) = sub.cues.get(self.cue[si]) {
                let start = (c.start * 1e9).round() as i64;
                if until_ns.is_some_and(|t| start >= t) {
                    break;
                }
                self.cue[si] += 1;
                let data = mkv_sub_data(sub, c);
                let duration = ((c.end - c.start) * 1e9).round() as u64;
                self.writer
                    .as_mut()
                    .unwrap()
                    .write_frame(n + si, start, true, data, Some(duration))?;
            }
        }
        Ok(())
    }
    fn finish(mut self) -> Result<(std::fs::File, Vec<Slot>)> {
        self.writer()?;
        self.cues(None)?;
        let file = self.writer.take().unwrap().finish()?.file;
        Ok((file, self.slots))
    }
}
impl PacketSink for MkvSink<'_> {
    fn add_track(&mut self, config: mp4::TrackConfig) -> Result<usize> {
        ensure!(self.writer.is_none(), "Matroska tracks are fixed once writing starts");
        let video = config.entry.video.is_some();
        let slot = if video {
            Slot::Video
        } else {
            Slot::Audio(self.slots.iter().filter(|s| matches!(s, Slot::Audio(_))).count())
        };
        let mut spec = mkv_track(video, &config.entry, &config.language, self.name(slot))?;
        let start = config.media_start.unwrap_or(0);
        spec.codec_delay_ns = (start as f64 / config.timescale as f64 * 1e9).round() as u64;
        if video {
            spec.default_duration_ns = self.frame_ns;
        }
        self.specs.push(spec);
        self.timing.push((config.timescale, 0, start));
        self.slots.push(slot);
        Ok(self.timing.len() - 1)
    }
    fn write_sample(&mut self, track: usize, sample: mp4::WriteSample) -> Result<()> {
        let ns = |ticks: i64, scale: u32| (ticks as f64 / scale as f64 * 1e9).round() as i64;
        let (scale, dts, start) = self.timing[track];
        let pts = ns(dts + sample.composition_offset as i64 - start, scale);
        let duration = ns(sample.duration as i64, scale) as u64;
        self.timing[track].1 += sample.duration as i64;
        if self.slots[track] == Slot::Video {
            self.next.store((pts as f64 * 1e-9).to_bits(), Ordering::Relaxed);
        }
        self.writer()?;
        self.cues(Some(pts))?;
        self.writer
            .as_mut()
            .unwrap()
            .write_frame(track, pts, sample.is_sync, sample.data, Some(duration))?;
        let end = (pts.max(0) as u64).saturating_add(duration);
        self.end.fetch_max(end, Ordering::Relaxed);
        Ok(())
    }
}
fn remux_mkv(
    path: &Path,
    dest: &Path,
    chapters: &[ExportChapter],
    meta: &SourceMeta,
    subs: &[SubTrack],
    source_rotation: Option<f64>,
    ordered_range: Option<(f64, f64)>,
) -> Result<()> {
    let input = Input::open(path)?;
    // A quarter-turn display matrix becomes the video track's projection
    // roll; anything else (a flip, a shear) has no Matroska equivalent.
    let mut rotation = source_rotation.map(|degrees| (1, degrees));
    if let Container::Mp4(f) = &input.container {
        for (ti, t) in f.tracks.iter().enumerate().filter(|(_, t)| t.kind == mp4::TrackKind::Video) {
            match t.display_rotation() {
                Some(0) => {}
                Some(q) => rotation = Some((ti as u64 + 1, ROLL[q as usize])),
                None => anyhow::bail!("This display transform has no Matroska equivalent; choose MOV or MP4"),
            }
        }
    }
    let mut tracks = Vec::new();
    let mut delays = Vec::new();
    // Which source track each output track is, for its name and tags.
    let mut slots = Vec::new();
    let name = |slot: Slot| meta.tracks.iter().find(|t| t.slot == slot).and_then(|t| t.name.clone());
    for t in &input.tracks {
        let e = t.entry.as_ref().context("missing output sample entry")?;
        let audio = slots.iter().filter(|s| matches!(s, Slot::Audio(_))).count();
        slots.push(if t.kind == Kind::Video { Slot::Video } else { Slot::Audio(audio) });
        let mut spec = mkv_track(t.kind == Kind::Video, e, &t.language, name(*slots.last().unwrap()))?;
        let delay = (-t.samples.iter().map(|s| s.pts).fold(0., f64::min)).max(0.);
        spec.codec_delay_ns = (delay * 1e9).round() as u64;
        delays.push(delay);
        tracks.push(spec);
    }
    let webm = dest.extension().is_some_and(|e| e.eq_ignore_ascii_case("webm"));
    // WebM names its text tracks differently; Matroska takes them all.
    let subs: &[SubTrack] = if webm && subs.iter().any(|s| !matches!(&s.source, SubSource::Mkv { codec_id, .. } if codec_id.starts_with("D_WEBVTT/"))) {
        log::warn!("WebM output: {} subtitle track(s) not exported; choose MKV to keep them", subs.len());
        &[]
    } else { subs };
    for sub in subs {
        let mut spec = mkv_sub(sub);
        spec.name = name(Slot::Subtitle(sub.track));
        tracks.push(spec);
        slots.push(Slot::Subtitle(sub.track));
    }
    // WebM cannot carry H.264/AAC or ProRes; never publish a falsely labelled file.
    ensure!(
        !dest
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("webm"))
            || input
                .tracks
                .iter()
                .all(|t| t.entry.as_ref().is_some_and(|e| matches!(
                    e.codec,
                    CodecConfig::Vp9(_) | CodecConfig::Av1(_) | CodecConfig::Opus(_)
                ))),
        "Choose MKV or MP4 for H.264/AAC output; WebM requires VP8/VP9/AV1 and Opus/Vorbis"
    );
    let temp = pending(dest)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .truncate(true)
        .open(&temp.0)?;
    let mut mux = filmcraft_matroska::MkvWriter::new(
        file,
        tracks,
        filmcraft_matroska::MuxOptions {
            timestamp_scale: MKV_TIMESTAMP_SCALE,
            title: meta.title.clone(),
            // A cue point a video keyframe, plus room for chapters, tags and edits.
            reserve_bytes: crate::front_index::mkv_reserve_points(
                input.tracks.iter().filter(|t| t.kind == Kind::Video).flat_map(|t| &t.samples).filter(|s| s.key).count() as u64,
            ),
            ..Default::default()
        },
    )?;
    let n = input.tracks.len();
    let mut order = Vec::new();
    for (ti, t) in input.tracks.iter().enumerate() {
        for (i, s) in t.samples.iter().enumerate() {
            order.push((s.dts, ti, i));
        }
    }
    for (si, sub) in subs.iter().enumerate() {
        for (i, c) in sub.cues.iter().enumerate() {
            order.push((c.start, n + si, i));
        }
    }
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, ti, i) in order {
        if ti >= n {
            let sub = &subs[ti - n];
            let c = &sub.cues[i];
            mux.write_frame(ti, (c.start * 1e9).round() as i64, true, mkv_sub_data(sub, c),
                Some(((c.end - c.start) * 1e9).round() as u64))?;
            continue;
        }
        let s = &input.tracks[ti].samples[i];
        mux.write_frame(
            ti,
            ((s.pts + delays[ti]) * 1e9).round() as i64,
            s.key,
            &input.data(ti, i)?,
            Some((s.duration * 1e9).round() as u64),
        )?;
    }
    let file = mux.finish()?;
    mkv_append(file, &temp.0, chapters, meta, &slots, webm, ordered_range)?;
    match finish_mkv(&temp.0, dest, meta, rotation)? {
        Some(seated) => std::fs::rename(&seated.0, dest)?,
        None => std::fs::rename(&temp.0, dest)?,
    }
    Ok(())
}
/// Append what follows a Matroska export's clusters: Chapters, the source's
/// attachments and tags (re-aimed at the output's track UIDs, `slots` naming
/// which source track each output track is), indexed in the SeekHead.
fn mkv_append(
    mut file: std::fs::File,
    path: &Path,
    chapters: &[ExportChapter],
    meta: &SourceMeta,
    slots: &[Slot],
    webm: bool,
    ordered_range: Option<(f64, f64)>,
) -> Result<()> {
    use filmcraft_matroska::element_ids as id;
    let mut parts: Vec<(u32, Vec<u8>)> = Vec::new();
    if !chapters.is_empty() {
        let mut atoms = Vec::new();
        for (c, uid) in chapters.iter().zip(chapter_uids(chapters)) {
            let mut atom = uint(id::CHAPTER_UID, uid);
            atom.extend(uint(id::CHAPTER_TIME_START, (c.start * 1e9).round() as u64));
            atom.extend(uint(id::CHAPTER_TIME_END, (c.end * 1e9).round() as u64));
            atom.extend(ebml(id::CHAPTER_DISPLAY, &ebml(id::CHAP_STRING, c.title.as_bytes())));
            atoms.extend(ebml(id::CHAPTER_ATOM, &atom));
        }
        parts.push((id::CHAPTERS, ebml(id::EDITION_ENTRY, &atoms)));
    }
    if let Some((start, end)) = ordered_range {
        ensure!(start.is_finite() && end.is_finite() && start >= 0. && end > start,
            "invalid ordered Matroska chapter range");
        let mut chapter_uid = 1u64;
        let used_uids: std::collections::HashSet<u64> = chapters.iter().filter_map(|c| c.uid).collect();
        while used_uids.contains(&chapter_uid) { chapter_uid += 1; }
        let mut chapter = uint(id::CHAPTER_UID, chapter_uid);
        chapter.extend(uint(id::CHAPTER_TIME_START, (start * 1e9).round() as u64));
        chapter.extend(uint(id::CHAPTER_TIME_END, (end * 1e9).round() as u64));
        chapter.extend(uint(id::CHAPTER_FLAG_ENABLED, 1));
        let mut edition = uint(id::EDITION_FLAG_DEFAULT, 1);
        edition.extend(uint(id::EDITION_FLAG_ORDERED, 1));
        edition.extend(ebml(id::CHAPTER_ATOM, &chapter));
        let existing = parts.iter_mut().find(|(element, _)| *element == id::CHAPTERS);
        if let Some((_, body)) = existing {
            // Put the ordered edition first so players selecting the default
            // edition see the trim while the regular chapter edition remains.
            let mut ordered = ebml(id::EDITION_ENTRY, &edition);
            ordered.extend_from_slice(body);
            *body = ordered;
        } else {
            parts.push((id::CHAPTERS, ebml(id::EDITION_ENTRY, &edition)));
        }
    }
    let attach = !meta.attachments.is_empty() && meta.path.is_some();
    let attach = if attach && webm {
        log::warn!("WebM output: {} attachment(s) not exported; choose MKV to keep them", meta.attachments.len());
        false
    } else { attach };
    if !meta.tags.is_empty() {
        // The output's own track UIDs, which the source's tags are re-aimed at.
        let reader = crate::fc::reader(path).map_err(anyhow::Error::msg)?;
        let out = filmcraft_matroska::open_with(&reader, &filmcraft_matroska::OpenOptions { index: false, verify_crc: false })?;
        ensure!(out.tracks.len() == slots.len(), "Matroska output tracks do not match the export");
        let uid = |source: u64| {
            let slot = meta.tracks.iter().find(|t| t.uid == source)?.slot;
            slots.iter().position(|s| *s == slot).map(|i| out.tracks[i].uid)
        };
        // A chapter tag follows its chapter only where the chapter kept its
        // source UID; one whose chapter was cut away goes with it. WebM keeps
        // to tags aimed at tracks, as it does for attachments.
        let kept: Vec<u64> = if webm { Vec::new() } else { chapters.iter().filter_map(|c| c.uid).collect() };
        if webm && meta.tags.iter().any(|t| !t.targets.chapter_uids.is_empty()) {
            log::warn!("WebM output: chapter tags not exported; choose MKV to keep them");
        }
        let tags = mkv_tags(&meta.tags, uid, |c| kept.contains(&c), attach);
        if !tags.is_empty() {
            parts.push((id::TAGS, tags));
        }
    }
    if !parts.is_empty() || attach {
        use std::io::{Read, Seek, SeekFrom, Write};
        file.seek(SeekFrom::Start(0))?;
        let mut head = [0; 128];
        file.read_exact(&mut head)?;
        let p = head
            .windows(4)
            .position(|b| b == [0x18, 0x53, 0x80, 0x67])
            .context("missing Segment")?
            + 4;
        let data_start = (p + 8) as u64;
        let mut index = Vec::new();
        let mut appended = false;
        // Chapters and Tags go in the room the muxer left after the Cues (CLAUDE.md,
        // "Container layout"); only what does not fit follows the clusters.
        for (element, body) in &parts {
            let bytes = ebml(*element, body);
            if let Some(at) = crate::front_index::mkv_place_front(&mut file, data_start, &bytes)? {
                index.push((*element, at));
            } else {
                index.push((*element, file.seek(SeekFrom::End(0))?));
                file.write_all(&bytes)?;
                appended = true;
            }
        }
        if attach {
            index.push((id::ATTACHMENTS, file.seek(SeekFrom::End(0))?));
            write_attachments(&mut file, meta.path.as_deref().unwrap(), &meta.attachments)?;
            appended = true;
        }
        if appended {
            // The muxer's Segment size must include what was appended.
            let end = file.seek(SeekFrom::End(0))?;
            let mut size = Vec::new();
            filmcraft_matroska::ebml::write_size(&mut size, end - data_start, 8);
            file.seek(SeekFrom::Start(p as u64))?;
            file.write_all(&size)?;
        }
        index_appended(&mut file, data_start, &index)?;
    }
    Ok(())
}
/// The source's track- and attachment-aimed tags as a `Tags` body, aimed at
/// the output's UIDs (`uid` maps a source track UID). A target that did not
/// make it into the output is dropped from the tag, and a tag left aiming at
/// nothing is dropped whole: it must never widen into a global tag.
/// Each export chapter's `ChapterUID`: the source's own where it has one (so
/// the source's chapter tags still point at it), otherwise the lowest
/// positive value no other chapter uses.
fn chapter_uids(chapters: &[ExportChapter]) -> Vec<u64> {
    let mut used: std::collections::HashSet<u64> = chapters.iter().filter_map(|c| c.uid).collect();
    let mut next = 1;
    chapters.iter().map(|c| match c.uid {
        Some(u) => u,
        None => {
            while used.contains(&next) { next += 1; }
            used.insert(next);
            next
        }
    }).collect()
}
fn mkv_tags(
    tags: &[filmcraft_matroska::Tag],
    uid: impl Fn(u64) -> Option<u64>,
    chapter: impl Fn(u64) -> bool,
    attach: bool,
) -> Vec<u8> {
    use filmcraft_matroska::element_ids as id;
    fn simple(s: &filmcraft_matroska::SimpleTag) -> Vec<u8> {
        let mut b = ebml(id::TAG_NAME, s.name.as_bytes());
        b.extend(ebml(id::TAG_LANGUAGE, s.language.as_bytes()));
        if !s.default {
            b.extend(uint(id::TAG_DEFAULT, 0));
        }
        if let Some(v) = &s.string {
            b.extend(ebml(id::TAG_STRING, v.as_bytes()));
        } else if let Some(v) = &s.binary {
            b.extend(ebml(id::TAG_BINARY, v));
        }
        for c in &s.children {
            b.extend(simple(c));
        }
        ebml(id::SIMPLE_TAG, &b)
    }
    let mut out = Vec::new();
    for tag in tags {
        let t = &tag.targets;
        let tracks: Vec<u64> = t.track_uids.iter().filter_map(|&u| uid(u)).collect();
        let files: &[u64] = if attach { &t.attachment_uids } else { &[] };
        let chapters: Vec<u64> = t.chapter_uids.iter().copied().filter(|&u| chapter(u)).collect();
        if (!t.track_uids.is_empty() && tracks.is_empty())
            || (!t.chapter_uids.is_empty() && chapters.is_empty())
            || (!t.attachment_uids.is_empty() && files.is_empty())
        {
            continue;
        }
        let mut targets = uint(id::TARGET_TYPE_VALUE, t.type_value);
        if let Some(n) = &t.type_name {
            targets.extend(ebml(id::TARGET_TYPE, n.as_bytes()));
        }
        for &u in &tracks {
            targets.extend(uint(id::TAG_TRACK_UID, u));
        }
        for &u in &chapters {
            targets.extend(uint(id::TAG_CHAPTER_UID, u));
        }
        for &u in files {
            targets.extend(uint(id::TAG_ATTACHMENT_UID, u));
        }
        let mut body = ebml(id::TARGETS, &targets);
        for s in &tag.simple {
            body.extend(simple(s));
        }
        out.extend(ebml(id::TAG, &body));
    }
    out
}
/// An `Attachments` element at the file's position, each file's bytes copied
/// straight from the source (fonts run to megabytes; nothing is held).
fn write_attachments(file: &mut std::fs::File, source: &Path, list: &[filmcraft_matroska::Attachment]) -> Result<()> {
    use filmcraft_matroska::{ebml::{write_id, write_size}, element_ids as id};
    use std::io::{Read, Seek, SeekFrom, Write};
    let header = |element: u32, size: u64| {
        let mut b = Vec::new();
        write_id(&mut b, element);
        write_size(&mut b, size, 1);
        b
    };
    // Everything but the payload, which comes last so it can stream.
    let heads: Vec<Vec<u8>> = list
        .iter()
        .map(|a| {
            let mut h = ebml(id::FILE_NAME, a.name.as_bytes());
            h.extend(ebml(id::FILE_MEDIA_TYPE, a.media_type.as_bytes()));
            if let Some(d) = &a.description {
                h.extend(ebml(id::FILE_DESCRIPTION, d.as_bytes()));
            }
            h.extend(uint(id::FILE_UID, a.uid));
            h.extend(header(id::FILE_DATA, a.data_size));
            let mut b = header(id::ATTACHED_FILE, h.len() as u64 + a.data_size);
            b.extend(h);
            b
        })
        .collect();
    let total: u64 = heads.iter().zip(list).map(|(h, a)| h.len() as u64 + a.data_size).sum();
    file.write_all(&header(id::ATTACHMENTS, total))?;
    let mut src = std::fs::File::open(source)?;
    for (h, a) in heads.iter().zip(list) {
        file.write_all(h)?;
        src.seek(SeekFrom::Start(a.data_offset))?;
        let copied = std::io::copy(&mut (&mut src).take(a.data_size), file)?;
        ensure!(copied == a.data_size, "attachment {} is truncated in the source", a.name);
    }
    Ok(())
}
/// List appended level-1 elements in the muxer's SeekHead, growing it into
/// the padding the muxer leaves after it. A reader that meets the clusters
/// goes by the index from there (ffmpeg, players), so an element appended
/// after them that the index does not name is not in the file for them.
fn index_appended(file: &mut std::fs::File, data_start: u64, entries: &[(u32, u64)]) -> Result<()> {
    use filmcraft_matroska::{ebml::{write_id, write_size}, element_ids as id};
    use std::io::{Read, Seek, SeekFrom, Write};
    fn vint(b: &[u8]) -> Option<(usize, usize)> {
        let first = *b.first()?;
        let w = first.leading_zeros() as usize + 1;
        let bytes = b.get(..w.min(9))?;
        (w <= 8).then(|| (bytes[1..].iter().fold((first as usize) & (0xff >> w), |v, &x| v << 8 | x as usize), w))
    }
    let len = file.seek(SeekFrom::End(0))?;
    let mut head = vec![0; (len - data_start).min(4096) as usize];
    file.seek(SeekFrom::Start(data_start))?;
    file.read_exact(&mut head)?;
    ensure!(head.starts_with(&[0x11, 0x4d, 0x9b, 0x74]), "the Matroska SeekHead is not first in the Segment");
    let (size, w) = vint(&head[4..]).context("bad SeekHead size")?;
    let end = 4 + w + size;
    ensure!(head.get(end) == Some(&0xec), "no padding after the Matroska SeekHead");
    let (pad, pw) = vint(&head[end + 1..]).context("bad padding size")?;
    let region = end + 1 + pw + pad;
    let mut body = head[4 + w..end].to_vec();
    for &(element, at) in entries {
        let mut idb = Vec::new();
        write_id(&mut idb, element);
        let mut seek = ebml(id::SEEK_ID, &idb);
        seek.extend(uint(id::SEEK_POSITION, at - data_start));
        body.extend(ebml(id::SEEK, &seek));
    }
    // The grown index and a Void for the rest of the region, exactly.
    let out = (1..=8).find_map(|sw| {
        let mut e = Vec::new();
        write_id(&mut e, id::SEEK_HEAD);
        write_size(&mut e, body.len() as u64, sw);
        e.extend(&body);
        let rest = region.checked_sub(e.len())?;
        if rest == 0 {
            return Some(e);
        }
        let vw = (1..=8).find(|&vw| rest > vw && ((rest - 1 - vw) as u64) < (1u64 << (7 * vw)) - 1)?;
        e.push(0xec);
        write_size(&mut e, (rest - 1 - vw) as u64, vw);
        e.resize(region, 0);
        Some(e)
    });
    let out = out.context("no room in the Matroska SeekHead for the appended elements")?;
    file.seek(SeekFrom::Start(data_start))?;
    file.write_all(&out)?;
    Ok(())
}
/// An MP4 (not MOV, not Matroska) output: the one that needs `ilst`.
fn mp4_brand(dest: &Path) -> bool {
    dest.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4") || e.eq_ignore_ascii_case("m4v"))
}
/// Matroska projection roll for each MP4 quarter turn (`display_rotation`).
const ROLL: [f64; 4] = [0., -90., 180., 90.];

/// Copy untouched coded pictures; validate before publishing.
#[cfg(test)]
pub(crate) fn smart(
    path: &Path,
    regions: &[crate::smart::Region],
    cancel: &AtomicBool,
) -> Result<std::path::PathBuf> {
    smart_work(path, regions, cancel, true, None).map(|(path, _)| path)
}

pub(crate) fn repair_destination(path: &Path) -> Result<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let stem = stem
        .rsplit_once(".encoded-")
        .filter(|(_, n)| n.chars().all(|c| c.is_ascii_digit()))
        .map_or(stem.as_ref(), |(s, _)| s);
    Ok(path.with_file_name(format!("{stem}.encoded-{stamp}.mp4")))
}

#[cfg(target_os = "macos")]
mod hevc_repair;

fn repair_codec(
    entry: &SampleEntry,
    info: &crate::probe::VideoInfo,
    t: &Track,
    regions: &[crate::smart::Region],
) -> Result<()> {
    match &entry.codec {
        CodecConfig::Avc(_) if info.pix_fmt == "yuv420p" => Ok(()),
        #[cfg(target_os = "macos")]
        CodecConfig::Hevc(c) => hevc_repair::validate(c, t, regions),
        _ => anyhow::bail!("GOP repair requires SDR H.264 8-bit or HEVC Main / Main 10"),
    }
}

/// Run the writer's boundary checks on a worker before offering Indirect copy.
pub(crate) fn indirect_gops(path: &Path, keeps: &[(f64, f64)]) -> Result<usize> {
    let input = Input::open(path)?;
    let t = &input.tracks[input.video()?];
    let entry = t.entry.as_ref().context("missing video configuration")?;
    let info = crate::media_metadata::read(path).map_err(anyhow::Error::msg)?;

    info.check_sdr().map_err(anyhow::Error::msg)?;
    let regions = trim_regions(&input, keeps)?;
    validate_regions(t, &regions)?;
    repair_codec(entry, &info.info, t, &regions)?;
    #[cfg(target_os = "macos")]
    if let CodecConfig::Hevc(c) = &entry.codec {
        let v = entry.video.as_ref().context("missing HEVC dimensions")?;
        hevc_repair::Repair::new(&mut c.clone(), v.width.into(), v.height.into(), info.info.fps)?;
    }
    Ok(regions.len())
}

fn validate_regions(t: &Track, regions: &[crate::smart::Region]) -> Result<(Vec<f64>, f64)> {
    let mut pts: Vec<_> = t.samples.iter().map(|s| s.pts).collect();
    pts.sort_by(f64::total_cmp);
    ensure!(
        pts.len() > 1 && pts[0].abs() < 0.0001,
        "GOP encoding requires a zero-based video timeline"
    );
    let duration = t
        .samples
        .iter()
        .map(|s| s.pts + s.duration)
        .fold(0., f64::max);
    let boundary =
        |at: f64| pts.iter().any(|p| (p - at).abs() < 0.0001) || (duration - at).abs() < 0.0001;
    let mut previous = 0.;
    for r in regions {
        ensure!(
            r.start >= previous
                && r.encode_start >= r.start
                && r.end > r.encode_start
                && r.end <= duration + 0.0001,
            "invalid/overlapping GOP regions"
        );
        ensure!(
            std::iter::once(&r.start)
                .chain(std::iter::once(&r.encode_start))
                .chain(std::iter::once(&r.end))
                .chain(&r.boundaries)
                .all(|p| p.is_finite() && boundary(*p)),
            "An edit is between frames; move it to a frame boundary before encoding"
        );
        ensure!(
            t.samples
                .iter()
                .any(|s| s.key && (s.pts - r.start).abs() < 0.0001),
            "GOP must start on a keyframe"
        );
        previous = r.end;
    }
    Ok((pts, duration))
}

// Final exports read subtitles from the original container. The intermediate
// MP4 only needs video and audio, including when the source has ASS or PGS.
pub(crate) fn smart_work(path: &Path, regions: &[crate::smart::Region], cancel: &AtomicBool,
    final_movie: bool, target: Option<&Path>) -> Result<(PathBuf, Vec<String>)> {
    cancelled(cancel)?;
    ensure!(!regions.is_empty(), "No GOPs need encoding");
    let input = Input::open(path)?;
    let vi = input.video()?;
    let t = &input.tracks[vi];
    let entry = t.entry.as_ref().context("missing video configuration")?;
    let info = crate::media_metadata::read(path).map_err(anyhow::Error::msg)?;
    repair_codec(entry, &info.info, t, regions)?;
    info.check_sdr().map_err(anyhow::Error::msg)?;
    let (pts, duration) = validate_regions(t, regions)?;
    if regions.iter().any(|r| r.encode_start > r.start + 0.0001) {
        let mut types = Vec::new();
        inspect(path, cancel, |batch| {
            types.extend(batch);
            true
        })?;
        for r in regions.iter().filter(|r| r.encode_start > r.start + 0.0001) {
            let frames: Vec<_> = types
                .iter()
                .filter(|f| f.pts >= r.start - 0.0001 && f.pts < r.end - 0.0001)
                .collect();
            let count = pts
                .iter()
                .filter(|p| **p >= r.start - 0.0001 && **p < r.end - 0.0001)
                .count();
            ensure!(
                frames.len() == count && frames.iter().all(|f| matches!(f.kind, 'I' | 'P')),
                "Partial GOP copy requires complete I/P frame analysis; source unchanged"
            );
        }
    }
    let dest = match target { Some(path) => path.to_owned(), None => repair_destination(path)? };
    let (mut temp, _) = MovieScratch::new(&dest)?;
    let reserve = if final_movie { copy_moov_reserve(&input, None) } else { 0 };
    let mut mux = new_mux(&source_meta(&input, path), temp.path(), &dest, reserve)?;
    let scale = match &input.container {
        Container::Mp4(f) => f.tracks[vi].timescale,
        _ => SCALE,
    };
    let delay = (-t.samples[0].dts).max(0.);
    let v = entry.video.as_ref().context("no coded dimensions")?;
    let mut output_entry = entry.clone();
    #[cfg(target_os = "macos")]
    let hevc = if let CodecConfig::Hevc(c) = &mut output_entry.codec {
        Some(hevc_repair::Repair::new(
            c, v.width.into(), v.height.into(), info.info.fps,
        )?)
    } else {
        None
    };
    if let CodecConfig::Avc(c) = &mut output_entry.codec {
        output_entry.format = mp4::FourCc(*b"avc3");
        c.length_size = 4;
    }
    let mut config = cfg(output_entry, &t.language);
    config.timescale = scale;
    config.media_start = Some((delay * scale as f64).round() as i64);
    let vt = mux.add_track(config)?;
    let source = crate::fc::open(path).map_err(anyhow::Error::msg)?;
    let fps = source.info().frame_rate().as_f64();
    let decode = |pts: f64| -> Result<Arc<filmcraft_frame::VideoFrame>> {
        cancelled(cancel)?;
        let decoded = source.video_frame(filmcraft_media::FrameRequest::full(
            filmcraft_time::Tick::from_seconds_f64(pts),
        ))?;
        let inverse = info
            .info
            .rotation
            .map(|r| ((r / 90.).rem_euclid(4.)) as u8)
            .unwrap_or(0);
        let decoded = if inverse > 0 {
            Arc::new(decoded.rotated(inverse))
        } else {
            decoded
        };
        Ok(decoded)
    };
    let mut at = 0usize;
    let mut dts = 0.;
    #[cfg(target_os = "macos")]
    if let Some(encoder) = hevc {
        encoder.write(t, regions, decode, |i| input.data(vi, i), |i, data, key| {
            cancelled(cancel)?;
            let s = &t.samples[i];
            write_packet_scaled(&mut mux, vt, scale, data, s.duration, s.pts + delay - dts, key)?;
            dts += s.duration;
            Ok(())
        })?;
        at = t.samples.len();
    }
    while at < t.samples.len() {
        cancelled(cancel)?;
        let sample = &t.samples[at];
        let region = regions
            .iter()
            .find(|r| sample.pts >= r.encode_start - 0.0001 && sample.pts < r.end - 0.0001);
        if let Some(r) = region {
            let end = (at + 1..t.samples.len())
                .find(|&i| t.samples[i].key && t.samples[i].pts >= r.end - 0.0001)
                .unwrap_or(t.samples.len());
            let mut times: Vec<_> = t.samples[at..end]
                .iter()
                .map(|s| s.pts)
                .filter(|p| *p >= r.encode_start - 0.0001 && *p < r.end - 0.0001)
                .collect();
            times.sort_by(f64::total_cmp);
            ensure!(
                times.len() == end - at,
                "GOP packet span crosses unresolved dependencies"
            );
            let mut enc = H264::new(v.width as u32, v.height as u32, fps)?;
            let mut local = 0;
            let mut headers = enc.encoder.sps_pps();
            for (j, pts) in times.iter().enumerate() {
                cancelled(cancel)?;
                if j > 0 && r.boundaries.iter().any(|p| (p - pts).abs() < 0.0001) {
                    ensure!(enc.encoder.flush().is_empty(), "unexpected encoder delay");
                    enc = H264::new(v.width as u32, v.height as u32, fps)?;
                    headers = enc.encoder.sps_pps();
                    local = 0;
                }
                let decoded = decode(*pts)?;
                let packets = enc.encode(&decoded, local)?;
                ensure!(packets.len() == 1, "unexpected H.264 encoder buffering");
                let p = &packets[0];
                let mut data = Vec::new();
                if p.keyframe {
                    for n in [&headers.0, &headers.1] {
                        data.extend((n.len() as u32).to_be_bytes());
                        data.extend(n);
                    }
                }
                data.extend(&p.data);
                let slot = &t.samples[at + j];
                write_packet_scaled(
                    &mut mux,
                    vt,
                    scale,
                    &data,
                    slot.duration,
                    *pts + delay - dts,
                    p.keyframe,
                )?;
                dts += slot.duration;
                local += 1;
            }
            ensure!(enc.encoder.flush().is_empty(), "unexpected encoder delay");
            at = end;
        } else {
            let mut data = input.data(vi, at)?;
            if let CodecConfig::Avc(original) = &entry.codec {
                if sample.key {
                    let mut prefix = Vec::new();
                    for n in original.sps.iter().chain(&original.pps) {
                        prefix.extend((n.len() as u32).to_be_bytes());
                        prefix.extend(n);
                    }
                    if original.length_size != 4 {
                        let mut normalized = Vec::new();
                        for n in filmcraft_bitstream::length_prefixed_nals(
                            &data,
                            original.length_size as usize,
                        )? {
                            normalized.extend((n.len() as u32).to_be_bytes());
                            normalized.extend(n);
                        }
                        data = normalized;
                    }
                    prefix.extend(data);
                    data = prefix;
                } else if original.length_size != 4 {
                    let mut normalized = Vec::new();
                    for n in
                        filmcraft_bitstream::length_prefixed_nals(&data, original.length_size as usize)?
                    {
                        normalized.extend((n.len() as u32).to_be_bytes());
                        normalized.extend(n);
                    }
                    data = normalized;
                }
            }
            write_packet_scaled(
                &mut mux,
                vt,
                scale,
                &data,
                sample.duration,
                sample.pts + delay - dts,
                sample.key,
            )?;
            dts += sample.duration;
            at += 1;
        }
    }
    for (ti, t) in input
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.kind == Kind::Audio || (final_movie && t.kind == Kind::Subtitle))
    {
        if let Container::Mp4(f) = &input.container {
            let original = &f.tracks[ti];
            let mut config = mp4::TrackConfig::new(
                t.entry
                    .clone()
                    .context("auxiliary track has no native MP4 mapping")?,
                original.timescale,
            );
            config.language = t.language.clone();
            config.edits = original
                .edits
                .iter()
                .map(|edit| mp4::Edit {
                    segment_duration: (edit.segment_duration as f64 * 1000. / f.timescale as f64)
                        .round() as u64,
                    ..*edit
                })
                .collect();
            let target = mux.add_track(config)?;
            for (i, s) in original.samples.iter().enumerate() {
                cancelled(cancel)?;
                mux.write_sample(
                    target,
                    mp4::WriteSample {
                        data: &input.data(ti, i)?,
                        duration: s.duration,
                        composition_offset: i32::try_from(s.pts - s.dts)?,
                        is_sync: s.is_sync,
                    },
                )?;
            }
        } else {
            let target = mux.add_track(cfg(
                t.entry
                    .clone()
                    .context("auxiliary track has no native MP4 mapping")?,
                &t.language,
            ))?;
            for (i, s) in t.samples.iter().enumerate() {
                cancelled(cancel)?;
                write_packet(
                    &mut mux,
                    target,
                    &input.data(ti, i)?,
                    s.duration,
                    s.pts - s.dts,
                    s.key,
                )?;
            }
        }
    }
    mux.finish()?;
    text_handlers(temp.path())?;
    carry_transform(&input, temp.path())?;
    let chapters = crate::media_metadata::timeline(path)
        .map_err(anyhow::Error::msg)?
        .map(|t| t.chapters)
        .unwrap_or_default();
    let chapters: Vec<_> = chapters
        .iter()
        .enumerate()
        .map(|(i, c)| ExportChapter::new(c.start, chapters.get(i + 1).map_or(duration, |n| n.start), c.title.clone()))
        .collect();
    add_mp4_chapters(temp.path(), &chapters, false)?;
    if final_movie {
        crate::front_index::seat_moov(temp.path())?;
    }
    let warnings = if final_movie {
        // Internal GOP-repair movies feed another muxer; validate the final export.
        temp.validate().map_err(anyhow::Error::msg)?
    } else { Vec::new() };
    let result = Input::open(temp.path())?;
    let out = &result.tracks[result.video()?];
    let mut rendered: Vec<_> = out.samples.iter().map(|s| s.pts).collect();
    rendered.sort_by(f64::total_cmp);
    ensure!(
        rendered.len() == pts.len()
            && pts
                .iter()
                .zip(&rendered)
                .all(|(a, b)| (a - b).abs() < 0.0001),
        "Rendered video failed frame timing verification; source unchanged"
    );
    ensure!(
        regions.iter().flat_map(|r| &r.boundaries).all(|b| out
            .samples
            .iter()
            .any(|s| s.key && (s.pts - b).abs() < 0.0001)),
        "Rendered boundaries are not keyframes; source unchanged"
    );
    inspect(temp.path(), cancel, |_| true)?;
    cancelled(cancel)?;
    publish_by_rename(temp.path(), &dest)?;
    Ok((dest, warnings))
}

/// Export the enabled processor chain. Output is published only after mux finalization.
#[cfg(test)]
// Keep the explicit geometry/pipeline inputs at this boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pipeline_export(
    info:&crate::probe::VideoInfo,dest:&Path,keeps:&[(f64,f64)],registry:&impl crate::processing_source::RegistryAccess,
    chain:&[(String,serde_json::Value)],prores:bool,crop:Option<(u32,u32,u32,u32)>,
    cancel:&abner_processor_api::Cancellation,active:&Mutex<Vec<abner_processor_api::Cancellation>>,
    emit:impl FnMut(crate::export_page::Rendered)->Result<(),String>+Send,
)->Result<()> {pipeline_export_with_inputs(&Default::default(),info,dest,keeps,&[],registry,chain,prores,None,crop,cancel,active,None,None,None,None,emit).map(drop)}

// Keep the explicit geometry/pipeline inputs at this boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pipeline_export_with_inputs(
    inputs:&crate::spatial::JobInputs,
    info: &crate::probe::VideoInfo,
    dest: &Path,
    keeps: &[(f64, f64)],
    chapters: &[ExportChapter],
    // Locked only while a range's sessions and source are created.
    registry: &impl crate::processing_source::RegistryAccess,
    chain: &[(String, serde_json::Value)],
    prores: bool,
    bitrate_kbps: Option<u32>,
    crop: Option<(u32, u32, u32, u32)>,
    cancel: &abner_processor_api::Cancellation,
    active: &Mutex<Vec<abner_processor_api::Cancellation>>,
    // Each stage's own in-flight reports, by the stage's name: what the chain is
    // doing between the frames `emit` delivers.
    stage_report: Option<&crate::export_page::StageReport>,
    // Whether the next frame `emit` gets should carry its picture (RGBA8 at
    // the output size, a conversion per frame). `None`: every frame does.
    // The export page asks only when it has taken the last one.
    want_picture: Option<&(dyn Fn() -> bool + Sync)>,
    // The page can hold the writer at frame boundaries and before publication.
    checkpoint: Option<&(dyn Fn() + Sync)>,
    // Where the page reads the export while it renders (`LiveExport`).
    live: Option<&LiveSlot>,
    emit: impl FnMut(crate::export_page::Rendered) -> Result<(), String> + Send,
) -> Result<Vec<String>> {
    use abner_processor_api::{VideoFrame, InputRequirement, Role};
    use crate::processor_gui::{self, Downsized};

    const PROCESSOR_BATCH_BYTES: usize = 512 * 1024 * 1024;
    inputs.validate_geometry(info.width,info.height).map_err(anyhow::Error::msg)?;
    ensure!(crop.is_none() || inputs.crops.is_empty(), "Use either the timeline crop or an export crop");
    validate_ranges(keeps)?;
    ensure!(
        !dest.exists(),
        "Output already exists; choose another filename"
    );
    let extension = dest.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
    let extension = extension.to_ascii_lowercase();
    let webp = extension == "webp";
    ensure!(
        matches!(extension.as_str(), "mp4" | "mov" | "mkv" | "webp"),
        "Choose MP4, MOV, MKV or WebP for pipeline export"
    );
    ensure!(!prores || matches!(extension.as_str(), "mov" | "mkv"), "ProRes requires MOV or MKV");
    cancel.check().map_err(anyhow::Error::msg)?;
    let segment_jobs = !inputs.pipelines.is_empty();
    ensure!(!segment_jobs || (prores && chain.is_empty()), "Segment pipelines require a Timeline render");
    if !webp && bitrate_kbps.is_none() && chain.is_empty() && crop.is_none() && inputs.crops.is_empty() && !prores {
        // Keep the packet path available through the Export workspace. Repair
        // only boundary GOPs, and never pass untouched HDR through the SDR host.
        // Keep interrupted bytes beside the destination until publication succeeds.
        let work = ExportOutput::new(dest)?;
        let warnings = export(&info.path, &work.0, keeps, false, &[], None)?;
        cancel.check().map_err(anyhow::Error::msg)?;
        std::fs::rename(&work.0, dest)?;
        work.published();
        return Ok(warnings);
    }
    crate::media_metadata::read(&info.path)
        .map_err(anyhow::Error::msg)?
        .check_processable()
        .map_err(anyhow::Error::msg)?;
    // The rate the chain declares, known before a frame is decoded: the encoder,
    // the container's index reserve and the frame-length check all take it from
    // here, not from the first frame out (a wrong guess there surfaced only at the
    // end of a long render).
    let (out_rate, retimed) = registry.with(|r| -> Result<_, String> {
        let out_rate = crate::processor_gui::chain_rate(r, chain, info.fps)?;
        let mut retimed = crate::processor_gui::retimes(r, chain, info.fps)?;
        for p in &inputs.pipelines {
            retimed |= crate::processor_gui::retimes(r, &p.stages, info.fps)?;
        }
        Ok((out_rate, retimed))
    }).map_err(anyhow::Error::msg)?;
    let out_fps = out_rate[0] as f64 / out_rate[1] as f64;
    let frame_s = out_rate[1] as f64 / out_rate[0] as f64;
    if retimed {
        crate::media_metadata::require_constant_rate(&info.path).map_err(anyhow::Error::msg)?;
    }
    if webp && chain.is_empty()
        && let Some(animation) = crate::animated_webp::Animation::open(&info.path)?
    {
        return reencode_webp(&animation, info, dest, keeps, crop, &inputs.crops, cancel, checkpoint, want_picture, emit).map(|()| Vec::new());
    }
    // WebP has no audio, subtitles or chapters. Video outputs retain available metadata.
    let (subs, meta, audio_streams) = if webp {
        (Vec::new(), SourceMeta::default(), 0)
    } else {
        match Input::open(&info.path) {
            Ok(original) => (
                subtitle_tracks(&original, keeps, extension == "mkv")?,
                source_meta(&original, &info.path),
                original.tracks.iter().filter(|t| t.kind == Kind::Audio).count(),
            ),
            Err(e) => {
                log::warn!("{}: subtitles and tags not carried: {e}", info.path.display());
                (Vec::new(), SourceMeta::default(), 1)
            }
        }
    };
    // Room up front for the index (CLAUDE.md, "Container layout"): one sample per frame,
    // and an audio packet per 20 ms (AAC's 21.3, Opus's 20) per stream.
    let seconds: f64 = keeps.iter().map(|(a, b)| b - a).sum();
    let mut rates = vec![out_fps];
    rates.extend(std::iter::repeat_n(50., audio_streams));
    let temp = ExportOutput::new(dest)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .truncate(true)
        .open(&temp.0)?;
    let mut options = mp4::WriterOptions::new(if prores || extension == "mov" {
        mp4::Brand::Mov
    } else {
        mp4::Brand::Mp4
    });
    options.metadata = meta.mp4.clone();
    options.reserve_moov = crate::front_index::moov_reserve(seconds, &rates);
    let mkv = extension == "mkv";
    // An MP4/MOV target is unreadable until it is finished: its live view is a scratch
    // Matroska copy of the same packets, beside the working file.
    let no_meta = SourceMeta::default();
    let scratch = live.filter(|_| !mkv && !webp).and_then(|live| {
        let path = temp.0.with_extension("live.mkv");
        match std::fs::File::create(&path) {
            Ok(file) => Some((LiveScratch(path.clone()), MkvSink::new(LiveFile::new(file, path, Some(live.clone())), &no_meta, &[]).frame_rate(out_fps)
                .reserve(crate::front_index::mkv_reserve(seconds, out_fps, prores)))),
            Err(e) => { log::warn!("live export view: {e}"); None }
        }
    });
    let (_scratch, scratch_sink) = scratch.map_or((None, None), |(guard, sink)| (Some(guard), Some(sink)));
    let mut mp4_out = None;
    let mut mkv_out = None;
    let mut webp_out = None;
    if webp {
        webp_out = Some(file);
    } else if mkv {
        mkv_out = Some(MkvSink::new(LiveFile::new(file, temp.0.clone(), live.cloned()), &meta, &subs).frame_rate(out_fps)
            .reserve(crate::front_index::mkv_reserve(seconds, out_fps, prores)));
    } else {
        mp4_out = Some(mp4::Mp4Writer::new(file, options)?);
    }
    ensure!(
        info.fps.is_finite() && info.fps > 0. && info.fps <= 1000.,
        "Export requires a valid constant frame rate"
    );
    let (cx, cy, cw, ch) = crop.unwrap_or((0, 0, info.width, info.height));
    let min_dim = if webp { 1 } else { 2 };
    ensure!(
        cw >= min_dim && ch >= min_dim
            && cx.checked_add(cw).is_some_and(|x| x <= info.width)
            && cy.checked_add(ch).is_some_and(|y| y <= info.height),
        "Crop lies outside the source"
    );
    // Three threads, so the chain's processors never wait on the CPU work around
    // them: a reader decodes, crops and converts to the first stage's format
    // (when the host decoder is the source), this thread runs the chain, and a
    // writer converts for the encoder, encodes, muxes and reports. One frame
    // queues at each hand-off: enough to overlap, little enough that a 4K float
    // chain holds a few frames, not a backlog.
    // HEVC Main 10 when there is more than 8 bits to keep: a deeper source, or
    // a chain or timeline crop working at 16 bits or float (audit E5). An
    // untouched 8-bit source stays Main, the more widely decoded profile.
    let ten_bit = !prores && (deep_pixel_format(&info.pix_fmt) || !chain.is_empty() || !inputs.crops.is_empty());
    let sink_format = if webp { abner_processor_api::PixelFormat::Rgba8 }
        else { PipelineEncoder::input_format(prores, ten_bit) };
    let check = || cancel.check().map_err(anyhow::Error::msg);
    let wait = || {
        if let Some(checkpoint) = checkpoint { checkpoint(); }
        check()
    };
    let (mp4_out, mkv_out) = std::thread::scope(|scope| -> Result<_> {
        let audio = if webp { None } else { Some(AudioFeed::spawn(scope, &info.path, keeps, false, &check)?) };
        let (to_writer, from_chain) = std::sync::mpsc::sync_channel::<Output>(1);
        // The writer opens its encoder as soon as the chain knows the picture size,
        // before a frame is decoded, and says so: anything the encoder refuses stops
        // the export there, not after the render.
        let (open_tx, open_rx) = std::sync::mpsc::sync_channel::<[u32; 2]>(1);
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let opening = Opening { rate: out_rate, ten_bit, dims: open_rx, ready: ready_tx };
        let writer = scope.spawn(move || match (mp4_out, mkv_out, webp_out, audio) {
            (_, _, Some(file), _) => write_webp(from_chain, file, &wait, want_picture, emit)
                .map(|()| (None, None)),
            (Some(mux), _, _, Some(audio)) => write_frames(from_chain, opening, LiveTee { main: mux, live: scratch_sink, tracks: Vec::new() },
                audio, prores, bitrate_kbps, &wait, want_picture, emit)
                .map(|m| (Some(m.main), None)),
            (_, Some(mux), _, Some(audio)) => write_frames(from_chain, opening, mux, audio, prores, bitrate_kbps, &wait, want_picture, emit)
                .map(|m| (None, Some(m))),
            _ => unreachable!(),
        });
        let mut writer_gone = false;
        let mut open_tx = (!webp).then_some(open_tx);
        let chained = (|| -> Result<()> {
            // Every frame lasts one period of the chain's declared rate; only the
            // last of a kept range may be shorter (a retime ends where the source
            // ends). Segment pipelines and WebP keep each frame's own length.
            let expected_duration = (!segment_jobs && !webp).then_some(frame_s);
            // A stage that can reset is created once, not once per kept range.
            let mut pool = abner_processing::reuse::Pool::default();
            for &(start, end) in keeps {
                let chain = inputs.pipelines.iter().find(|p| start >= p.start && end <= p.end)
                    .map_or(chain, |p| p.stages.as_slice());
                cancel.check().map_err(anyhow::Error::msg)?;
                active.lock().unwrap().clear();
                pool.settle(true);
                let mut references = abner_processing::source_reference::SourceReferences::default();
                let (mut sessions, dims, mut source) = registry.with(|registry| -> Result<_> {
                let mut dims = [cw as usize, ch as usize];
                let mut stage_rate = processor_gui::rational(info.fps);
                let mut sessions = Vec::new();
                for (stage,(id, settings)) in chain.iter().enumerate() {
                    ensure!(stage==0 || inputs.bindings.get(id).is_none_or(|b|b.is_empty()), "Spatial inputs currently require the first enabled processor");
                    let f = registry.get(id).map_err(anyhow::Error::msg)?;
                    ensure!(matches!(f.capabilities().role, Role::Processor),
                        "{}: generator/post-processor execution is not supported by export", f.descriptor().name);
                    ensure!(!matches!(f.capabilities().input, InputRequirement::WholeClip),
                        "{}: whole-clip execution is not supported by export", f.descriptor().name);
                    let (settings, downsize) = processor_gui::stage_settings(f, settings).map_err(anyhow::Error::msg)?;
                    ensure!(downsize == 1 || inputs.bindings.get(id).is_none_or(|b| b.is_empty()),
                        "Downsize input cannot be combined with spatial inputs");
                    let [width, height] = Downsized::dimensions(dims, downsize);
                    let key = format!("{id}|{settings}|{width}x{height}");
                    let mut made = pool.take(key, || f.create(width, height, &settings)).map_err(anyhow::Error::msg)?;
                    made.configure_input_rate(stage_rate).map_err(anyhow::Error::msg)?;
                    references.attach(made.as_mut());
                    stage_rate = f.output_rate(&settings, stage_rate).map_err(anyhow::Error::msg)?;
                    let mut session = abner_processor_api::bind(f, made, inputs.bindings.get(id).cloned().unwrap_or_default())
                        .map_err(anyhow::Error::msg)?;
                    if let Some(report) = stage_report {
                        use crate::export_page::StageUpdate;
                        let (count, name) = (chain.len(), f.descriptor().name);
                        let phase = (report.clone(), name.clone());
                        session.set_progress_reporter(std::sync::Arc::new(move |p| (phase.0)(&phase.1, StageUpdate::Phase(p))));
                        let frame = (report.clone(), name.clone());
                        session.set_frame_progress_reporter(std::sync::Arc::new(move |p| {
                            (frame.0)(&frame.1, StageUpdate::Frame(stage, count, Some(p)))
                        }));
                        // The frame bar ends with the call it described.
                        let report = report.clone();
                        session = Box::new(abner_processing::progress::CallBoundary::new(session,
                            std::sync::Arc::new(move || report(&name, StageUpdate::Frame(stage, count, None)))));
                    }
                    let session = Downsized::wrap(session, downsize, PROCESSOR_BATCH_BYTES)
                        .map_err(anyhow::Error::msg)?;
                    active.lock().unwrap().push(session.cancellation());
                    dims = session.output_dimensions();
                    ensure!(
                        dims.iter().all(|&d| (2..=8192).contains(&d)),
                        "Unsupported processor output size"
                    );
                    sessions.push(session);
                }
                let source=crate::processing_source::Source::open(registry,chain.first().map(|s|s.0.as_str()),&info.path,info.width,info.height,info.fps).map_err(anyhow::Error::msg)?;
                Ok((sessions, dims, source))
                })?;
                if let Some(open) = open_tx.take() {
                    // Segment pipelines bring every range to the crop's size.
                    let out = if segment_jobs && keeps.len() > 1 { [cw, ch] } else { [dims[0] as u32, dims[1] as u32] };
                    if open.send(out).is_err() || ready_rx.recv().is_err() {
                        writer_gone = true;
                        anyhow::bail!("Export writer stopped");
                    }
                }
                let prep = Prep {
                    full: (info.width, info.height),
                    crop: (cx, cy, cw, ch),
                    crops: inputs.crops.clone(),
                    end,
                    pairs: sessions.iter().map(|s| s.format_pairs()).collect(),
                    sink: sink_format,
                    target: None,
                };
                source.seek(start).map_err(anyhow::Error::msg)?;
                let mut feed = match source.into_native() {
                    Ok(mut native) => {
                        let (tx, rx) = std::sync::mpsc::sync_channel(1);
                        let mut prep = prep;
                        scope.spawn(move || loop {
                            let next = prep.next(&mut |c| native.read(c), cancel);
                            let last = !matches!(next, Ok(Some(_)));
                            if tx.send(next).is_err() || last {
                                break;
                            }
                        });
                        Feed::Thread(rx)
                    }
                    Err(source) => Feed::Inline(source, prep),
                };
                let mut format_plan: Option<abner_processing::negotiation::FormatPlan> = None;
                let mut previous_end: Option<f64> = None;
                // Set by a frame shorter than the period: the range must end there.
                let mut short_end: Option<f64> = None;
                let mut send = |frames: Vec<VideoFrame>| -> Result<()> {
                    for f in frames {
                        cancel.check().map_err(anyhow::Error::msg)?;
                        // The format plan validated every frame it returned.
                        ensure!(
                            f.width == dims[0] && f.height == dims[1],
                            "Processor changed declared dimensions"
                        );
                        let unit = f.time_base[0] as f64 / f.time_base[1] as f64;
                        let source_pts = f.pts as f64 * unit;
                        if source_pts < start - 1e-6 || source_pts >= end - 1e-6 {
                            continue;
                        }
                        let duration = f.duration as f64 * unit;
                        ensure!(
                            duration > 0. && duration.is_finite(),
                            "Invalid processor output duration"
                        );
                        if let Some(previous) = previous_end {
                            ensure!(
                                (source_pts - previous).abs() < 0.002,
                                "Processor returned missing, reordered, or discontinuous output timestamps"
                            );
                        }
                        previous_end = Some(source_pts + duration);
                        if let Some(expected) = expected_duration {
                            if let Some(at) = short_end {
                                anyhow::bail!(
                                    "Export needs constant-rate output: the frame at {at:.3} s was shorter than {:.3} ms and more frames followed it (does a stage change the frame rate without declaring it?)",
                                    expected * 1e3
                                );
                            }
                            // 2 ms, as the contiguity check above: frames carry the
                            // container's own times (R54), and Matroska's 1 ms makes
                            // 30 fps frames 33 or 34 ms long.
                            ensure!(
                                duration < expected + 0.002,
                                "Export needs constant-rate output at the chain's {out_fps:.3} fps ({:.3} ms a frame), but the frame at {source_pts:.3} s lasts {:.3} ms",
                                expected * 1e3,
                                duration * 1e3
                            );
                            if duration <= expected - 0.002 {
                                short_end = Some(source_pts);
                            }
                        }
                        let f = if segment_jobs && keeps.len() > 1 && dims != [cw as usize, ch as usize] {
                            let mut rgb = abner_processing::color::convert_validated(f, abner_processor_api::PixelFormat::Rgb16)
                                .and_then(VideoFrame::into_rgb16).map_err(anyhow::Error::msg)?;
                            rgb.pixels = crate::resample::spline_resize_rgb16(&rgb.pixels, rgb.width, rgb.height, cw as usize, ch as usize);
                            rgb.width = cw as usize;
                            rgb.height = ch as usize;
                            abner_processing::color::convert_validated(rgb.into(), sink_format).map_err(anyhow::Error::msg)?
                        } else { f };
                        if to_writer.send(Output { frame: f, source_pts, duration }).is_err() {
                            writer_gone = true;
                            anyhow::bail!("Export writer stopped");
                        }
                    }
                    Ok(())
                };
                while let Some(f) = feed.next(cancel)? {
                    references.capture_video(&f, PROCESSOR_BATCH_BYTES).map_err(anyhow::Error::msg)?;
                    // Planned from the format the frame arrives in: the reader
                    // already converted to the plan it predicted, so the first
                    // stage normally takes it as is (and converts if not).
                    if format_plan.is_none() {
                        format_plan = Some(abner_processing::negotiation::FormatPlan::new(&mut sessions, f.format, sink_format)
                            .map_err(anyhow::Error::msg)?);
                    }
                    let plan = format_plan.as_ref().unwrap();
                    send(
                        plan.process_native(
                            &mut sessions,
                            0,
                            vec![f],
                            cancel,
                            PROCESSOR_BATCH_BYTES,
                        )
                        .map_err(anyhow::Error::msg)?,
                    )?;
                    plan.drain_native(&mut sessions, cancel, PROCESSOR_BATCH_BYTES, |frames| send(frames).map_err(Held::Send))
                        .map_err(Held::into_anyhow)?;
                }
                for i in 0..sessions.len() {
                    let Some(plan) = &format_plan else { break; };
                    send(
                        plan.finish_stage_native(
                            &mut sessions,
                            i,
                            cancel,
                            PROCESSOR_BATCH_BYTES,
                        )
                        .map_err(anyhow::Error::msg)?,
                    )?;
                    plan.drain_native(&mut sessions, cancel, PROCESSOR_BATCH_BYTES, |frames| send(frames).map_err(Held::Send))
                        .map_err(Held::into_anyhow)?;
                }
            }
            Ok(())
        })();
        drop(to_writer);
        // A chain that stopped before it knew its size never opened the writer.
        drop(open_tx);
        let written = writer.join().map_err(|_| anyhow::anyhow!("Export writer panicked"))?;
        match chained {
            // The writer stopping is what broke the chain: its error is the cause.
            Err(_) if writer_gone => written.and(Err(anyhow::anyhow!("Export writer stopped"))),
            Err(e) => Err(e),
            Ok(()) => written,
        }
    })?;
    wait()?;
    if webp {
        return temp.publish(dest, None).map(|()| Vec::new());
    }
    if let Some(mkv) = mkv_out {
        let (file, slots) = mkv.finish()?;
        mkv_append(file, &temp.0, chapters, &meta, &slots, false, None)?;
        let seated = finish_mkv(&temp.0, dest, &meta, None)?;
        wait()?;
        return temp.publish(dest, seated).map(|()| Vec::new());
    }
    let mut mux = mp4_out.context("no MP4 writer")?;
    write_subs_mp4(&mut mux, &subs)?;
    mux.finish()?;
    text_handlers(&temp.0)?;
    let tags: &[(String, String)] = if mp4_brand(dest) { &meta.mp4 } else { &[] };
    finish_mp4(&temp.0, chapters, true, tags, None)?;
    crate::front_index::seat_moov(&temp.0)?;
    wait()?;
    let warnings = temp.validate_movie()?;
    temp.publish(dest, None)?;
    Ok(warnings)
}

/// What stopped a drain of held-back frames: the chain, or sending them on.
enum Held {
    Chain(String),
    Send(anyhow::Error),
}
impl From<String> for Held {
    fn from(e: String) -> Self {
        Self::Chain(e)
    }
}
impl Held {
    fn into_anyhow(self) -> anyhow::Error {
        match self {
            Self::Chain(e) => anyhow::Error::msg(e),
            Self::Send(e) => e,
        }
    }
}

/// What the writer needs to open its encoder before the first frame: the chain's
/// declared rate, then the picture size once the chain knows it. `ready` answers
/// once the encoder is open (dropped unanswered when it could not be).
struct Opening {
    rate: abner_processor_api::Rate,
    /// HEVC Main 10 rather than Main.
    ten_bit: bool,
    dims: std::sync::mpsc::Receiver<[u32; 2]>,
    ready: std::sync::mpsc::SyncSender<()>,
}

/// A chain output on its way to the writer, timing already checked.
struct Output {
    frame: abner_processor_api::VideoFrame,
    source_pts: f64,
    duration: f64,
}

/// What happens to a decoded frame before the chain sees it: the export crop,
/// the timeline crops, and conversion to the first stage's input format (the
/// plan the chain thread will choose, since selection is deterministic).
pub(crate) struct Prep {
    full: (u32, u32),
    crop: (u32, u32, u32, u32),
    crops: Vec<crate::spatial::ClipCrop>,
    end: f64,
    pairs: Vec<Vec<abner_processor_api::FormatPair>>,
    sink: abner_processor_api::PixelFormat,
    target: Option<abner_processor_api::PixelFormat>,
}
impl Prep {
    /// No export crop: the timeline's crops and the conversion only (the
    /// preview's reader).
    pub(crate) fn uncropped(
        full: (u32, u32),
        crops: Vec<crate::spatial::ClipCrop>,
        end: f64,
        pairs: Vec<Vec<abner_processor_api::FormatPair>>,
        sink: abner_processor_api::PixelFormat,
    ) -> Self {
        Self { full, crop: (0, 0, full.0, full.1), crops, end, pairs, sink, target: None }
    }
    /// The next frame before `end`, in the first stage's input format.
    fn next(
        &mut self,
        read: &mut dyn FnMut(&abner_processor_api::Cancellation) -> abner_processor_api::Result<Option<abner_processor_api::VideoFrame>>,
        cancel: &abner_processor_api::Cancellation,
    ) -> std::result::Result<Option<abner_processor_api::VideoFrame>, String> {
        let Some(f) = read(cancel)? else { return Ok(None) };
        cancel.check()?;
        self.prepare(f)
    }
    /// A decoded frame cropped and converted for the chain; `None` past `end`.
    pub(crate) fn prepare(
        &mut self,
        mut f: abner_processor_api::VideoFrame,
    ) -> std::result::Result<Option<abner_processor_api::VideoFrame>, String> {
        use abner_processor_api::{PixelFormat, VideoFrame};
        let pts = f.pts as f64 * f.time_base[0] as f64 / f.time_base[1] as f64;
        if pts >= self.end - 1e-6 {
            return Ok(None);
        }
        let ((width, height), (cx, cy, cw, ch)) = (self.full, self.crop);
        if cx != 0 || cy != 0 || cw != width || ch != height {
            // On the chroma grid the planes are cut as they are (audit E8).
            f = match crop_planes(f, (cx, cy, cw, ch)) {
                Ok(cropped) => cropped,
                Err(f) => {
                    // Off the grid a cut would split a chroma sample. Crop in
                    // RGB16 rather than inventing chroma phase or reducing to
                    // display depth.
                    let mut rgb = abner_processing::color::convert(f, PixelFormat::Rgb16)
                        .and_then(VideoFrame::into_rgb16)?;
                    // Whole rows at a time: a per-sample iterator was 16 times
                    // slower at 4K and made the reader the slowest thread.
                    let (stride, row) = (width as usize * 3, cw as usize * 3);
                    let mut cropped = Vec::with_capacity(row * ch as usize);
                    for y in cy as usize..(cy + ch) as usize {
                        let start = y * stride + cx as usize * 3;
                        cropped.extend_from_slice(&rgb.pixels[start..start + row]);
                    }
                    rgb.pixels = cropped;
                    rgb.width = cw as usize;
                    rgb.height = ch as usize;
                    rgb.into()
                }
            };
        }
        // The timeline's crop scales the cut back to the frame: a resample,
        // so it stays in RGB16.
        if !self.crops.is_empty() {
            let mut rgb = abner_processing::color::convert(f, PixelFormat::Rgb16)
                .and_then(VideoFrame::into_rgb16)?;
            crate::spatial::apply_crop(&mut rgb, &self.crops);
            f = rgb.into();
        }
        let target = match self.target {
            Some(t) => t,
            None => {
                let t = abner_processing::negotiation::FormatPlan::select(f.format, self.sink, &self.pairs)?.input_format();
                *self.target.insert(t)
            }
        };
        Ok(Some(abner_processing::color::convert_validated(f, target)?))
    }
}

/// Cut a planar frame's planes to `(x, y, w, h)` when every edge lies on its
/// chroma grid, so no chroma sample is split: each pixel keeps its own chroma
/// sample and converts to what an RGB16 cut would hold, with no conversion here.
/// Anything else comes back unchanged for the RGB16 cut.
fn crop_planes(
    f: abner_processor_api::VideoFrame,
    (x, y, w, h): (u32, u32, u32, u32),
) -> std::result::Result<abner_processor_api::VideoFrame, abner_processor_api::VideoFrame> {
    use abner_processor_api::FramePixels;
    let Some((sx, sy)) = f.format.subsampling() else { return Err(f) };
    let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
    if [x, w].iter().any(|v| v % sx != 0) || [y, h].iter().any(|v| v % sy != 0)
        || x + w > f.width || y + h > f.height || w == 0 || h == 0
    {
        return Err(f);
    }
    fn cut<T: Copy>(plane: &[T], stride: usize, (x, y, w, h): (usize, usize, usize, usize)) -> Vec<T> {
        let mut out = Vec::with_capacity(w * h);
        for row in y..y + h {
            out.extend_from_slice(&plane[row * stride + x..row * stride + x + w]);
        }
        out
    }
    let rects = [
        (f.width, (x, y, w, h)),
        (f.width.div_ceil(sx), (x / sx, y / sy, w / sx, h / sy)),
    ];
    let pixels = match &f.pixels {
        FramePixels::Yuv8(p) => FramePixels::Yuv8(std::array::from_fn(|c| {
            let (stride, r) = rects[c.min(1)];
            Arc::new(cut(&p[c], stride, r))
        })),
        FramePixels::Yuv16(p) => FramePixels::Yuv16(std::array::from_fn(|c| {
            let (stride, r) = rects[c.min(1)];
            Arc::new(cut(&p[c], stride, r))
        })),
        _ => return Err(f),
    };
    Ok(abner_processor_api::VideoFrame { width: w, height: h, pixels, ..f })
}

/// Where the chain's input comes from: a reader thread, or (for a processor's
/// own `FrameSource`, which need not be `Send`) the chain's thread itself.
enum Feed {
    Thread(std::sync::mpsc::Receiver<std::result::Result<Option<abner_processor_api::VideoFrame>, String>>),
    Inline(crate::processing_source::Source, Prep),
}
impl Feed {
    fn next(&mut self, cancel: &abner_processor_api::Cancellation) -> Result<Option<abner_processor_api::VideoFrame>> {
        match self {
            Feed::Thread(rx) => match rx.recv() {
                Ok(next) => next.map_err(anyhow::Error::msg),
                Err(_) => anyhow::bail!("Export reader stopped"),
            },
            Feed::Inline(source, prep) => prep.next(&mut |c| source.read(c), cancel).map_err(anyhow::Error::msg),
        }
    }
}

/// The writer thread: display pixels, encode, mux and report each chain output
/// in order, then flush the encoder. Returns the muxer for audio and finishing.
#[allow(clippy::too_many_arguments)]
/// A WebP-to-WebP export with no processor or resampling can retain the original RGBA bytes.
fn reencode_webp(
    animation: &crate::animated_webp::Animation,
    info: &crate::probe::VideoInfo,
    dest: &Path,
    keeps: &[(f64, f64)],
    crop: Option<(u32, u32, u32, u32)>,
    crops: &[crate::spatial::ClipCrop],
    cancel: &abner_processor_api::Cancellation,
    checkpoint: Option<&(dyn Fn() + Sync)>,
    want_picture: Option<&(dyn Fn() -> bool + Sync)>,
    mut emit: impl FnMut(crate::export_page::Rendered) -> Result<(), String>,
) -> Result<()> {
    let (x, y, w, h) = crop.unwrap_or((0, 0, info.width, info.height));
    ensure!(w > 0 && h > 0 && x.checked_add(w).is_some_and(|right| right <= info.width)
        && y.checked_add(h).is_some_and(|bottom| bottom <= info.height), "Crop lies outside the source");
    let temp = ExportOutput::new(dest)?;
    let file = std::fs::File::create(&temp.0)?;
    let dims = [w, h];
    let mut writer = crate::animated_webp::Writer::new(std::io::BufWriter::new(file), dims)?;
    let wait = || {
        if let Some(checkpoint) = checkpoint { checkpoint(); }
        cancel.check().map_err(anyhow::Error::msg)
    };
    let mut count = 0;
    let mut output_time = 0.;
    let mut encoded_ms = 0;
    for &(start, end) in keeps {
        for (pts, duration) in animation.timings() {
            if pts >= end { break; }
            let overlap_start = pts.max(start);
            let duration = (pts + duration).min(end) - overlap_start;
            if duration <= 1e-9 { continue; }
            wait()?;
            let frame = animation.at(pts)?;
            let filmcraft_frame::PixelData::Rgba8(rgba) = &frame.data else { unreachable!() };
            let pixels = if let Some(edit) = crops.iter().rev().find(|edit| pts >= edit.start && pts < edit.end) {
                crate::spatial::fit_alpha_crop(rgba, dims, edit.crop)
            } else if dims == [info.width, info.height] {
                rgba.clone()
            } else {
                let stride = info.width as usize * 4;
                let x = x as usize * 4;
                Arc::new(rgba.chunks_exact(stride).skip(y as usize).take(h as usize)
                    .flat_map(|row| row[x..x + w as usize * 4].iter().copied()).collect())
            };
            output_time += duration;
            let end_ms = ((output_time * 1000.).round() as u64).max(encoded_ms + 1);
            writer.frame(&pixels, dims, end_ms - encoded_ms)?;
            encoded_ms = end_ms;
            count += 1;
            emit(crate::export_page::Rendered {
                pixels: if want_picture.is_none_or(|wanted| wanted()) { pixels } else { Arc::default() },
                dims, source_pts: pts, output_time, count, frame_duration: duration,
            }).map_err(anyhow::Error::msg)?;
        }
    }
    ensure!(count > 0, "Pipeline returned no output frames");
    writer.finish()?;
    wait()?;
    temp.publish(dest, None)
}

fn write_webp(
    frames: std::sync::mpsc::Receiver<Output>,
    file: std::fs::File,
    check: &impl Fn() -> Result<()>,
    want_picture: Option<&(dyn Fn() -> bool + Sync)>,
    mut emit: impl FnMut(crate::export_page::Rendered) -> Result<(), String>,
) -> Result<()> {
    let mut writer = None;
    let mut file = Some(file);
    let mut output_time = 0.;
    let mut encoded_ms = 0;
    for (index, Output { frame, source_pts, duration }) in (0u64..).zip(frames) {
        check()?;
        let dims = [frame.width as u32, frame.height as u32];
        let rgba = abner_processing::color::rgba8_validated(&frame).map_err(anyhow::Error::msg)?;
        if let Some(file) = file.take() {
            writer = Some(crate::animated_webp::Writer::new(std::io::BufWriter::new(file), dims)?);
        }
        output_time += duration;
        // Round cumulative boundaries so fractional milliseconds do not drift.
        let end_ms = ((output_time * 1000.).round() as u64).max(encoded_ms + 1);
        writer.as_mut().unwrap().frame(&rgba, dims, end_ms - encoded_ms)?;
        encoded_ms = end_ms;
        emit(crate::export_page::Rendered {
            pixels: if want_picture.is_none_or(|wanted| wanted()) { rgba } else { Arc::default() },
            dims, source_pts, output_time, count: index + 1, frame_duration: duration,
        }).map_err(anyhow::Error::msg)?;
    }
    check()?;
    writer.context("Pipeline returned no output frames")?.finish()
}

#[allow(clippy::too_many_arguments)]
fn write_frames<S: PacketSink>(
    frames: std::sync::mpsc::Receiver<Output>,
    opening: Opening,
    mut mux: S,
    mut audio: AudioFeed,
    prores: bool,
    bitrate_kbps: Option<u32>,
    check: &impl Fn() -> Result<()>,
    want_picture: Option<&(dyn Fn() -> bool + Sync)>,
    mut emit: impl FnMut(crate::export_page::Rendered) -> Result<(), String>,
) -> Result<S> {
    let Opening { rate, ten_bit, dims: opened, ready } = opening;
    // Opened before the chain decodes its first frame. A chain that stopped
    // before it knew its size sends nothing: its own error is the one shown.
    let mut encoder = match opened.recv() {
        Ok(dims) => {
            let e = PipelineEncoder::new(
                dims[0],
                dims[1],
                rate,
                prores,
                bitrate_kbps.unwrap_or(40_000),
                // The chain's plan ends in this format (`PipelineEncoder::input_format`).
                ten_bit,
            )?;
            let _ = ready.send(());
            Some(e)
        }
        Err(_) => None,
    };
    drop(ready);
    let period = rate[1] as f64 / rate[0] as f64;
    let mut track = None;
    let mut output_time = 0.;
    for (index, Output { frame: f, source_pts, duration }) in (0u64..).zip(frames) {
        check()?;
        let dims = [f.width as u32, f.height as u32];
        // Validated where it left the chain (or the reader, for an empty one).
        // The encoders take the chain's own format; RGBA8 is for the page
        // only, so a frame it would never see is not converted (audit E6).
        let rgba = if want_picture.is_none_or(|wanted| wanted()) {
            abner_processing::color::rgba8_validated(&f).map_err(anyhow::Error::msg)?
        } else {
            Arc::default()
        };
        let e = encoder.as_mut().context("Export encoder was not opened")?;
        ensure!(e.dims() == dims, "Output dimensions changed between segments");
        // A range's shortened last frame keeps its own length; every other
        // frame is one period (the chain checked both).
        let short = (duration <= period - 0.002).then_some(duration);
        let packets = e.encode(f, index, short)?;
        let ti = match track {
            Some(t) => t,
            None => {
                let mut config = cfg(e.entry(), "und");
                config.timescale = e.scale();
                *track.insert(mux.add_track(config)?)
            }
        };
        // The audio up to this frame's start goes first.
        audio.pump(&mut mux, output_time)?;
        for packet in packets {
            write_packet_scaled(
                &mut mux,
                ti,
                e.scale(),
                &packet.data,
                packet.duration as f64 / e.scale() as f64,
                packet.composition_offset as f64 / e.scale() as f64,
                packet.key,
            )?;
        }
        output_time += duration;
        emit(crate::export_page::Rendered {
            pixels: rgba,
            dims,
            source_pts,
            output_time,
            count: index + 1,
            frame_duration: duration,
        })
        .map_err(anyhow::Error::msg)?;
    }
    check()?;
    let e = encoder
        .as_mut()
        .context("Pipeline returned no output frames")?;
    for packet in e.flush()? {
        write_packet_scaled(
            &mut mux,
            track.unwrap(),
            e.scale(),
            &packet.data,
            packet.duration as f64 / e.scale() as f64,
            packet.composition_offset as f64 / e.scale() as f64,
            packet.key,
        )?;
    }
    audio.finish(&mut mux)?;
    Ok(mux)
}

enum PipelineEncoder {
    ProRes {
        encoder: filmcraft_prores::Encoder,
        dims: [u32; 2],
    },
    /// VideoToolbox fed the chain's BT.709 limited 4:2:0 planes directly:
    /// FilmCraft's `VideoEncoder` wrapper takes RGBA and converts it back on
    /// the CPU, which rounded pixels nothing touched (audit E4).
    #[cfg(target_os = "macos")]
    Hevc {
        vt: filmcraft_platform::videotoolbox_encode::VtEncoder,
        dims: [u32; 2],
        /// Compressed frames returned so far.
        returned: i64,
        /// Frames shorter than the period (a range's last), by index: their
        /// length in the session's timescale.
        short: std::collections::HashMap<i64, u32>,
    },
}
impl PipelineEncoder {
    fn new(w: u32, h: u32, rate: abner_processor_api::Rate, prores: bool, bitrate_kbps: u32, ten_bit: bool) -> Result<Self> {
        if prores {
            return Ok(Self::ProRes {
                encoder: filmcraft_prores::Encoder::new(filmcraft_prores::Profile::Standard, w, h),
                dims: [w, h],
            });
        }
        ensure!(
            w.is_multiple_of(2) && h.is_multiple_of(2),
            "HEVC export requires even output dimensions"
        );
        #[cfg(target_os = "macos")]
        {
            let settings = filmcraft_export::ExportSettings {
                format: filmcraft_export::Format::Hevc,
                bitrate_kbps,
                ..Default::default()
            };
            use filmcraft_platform::videotoolbox_encode::{VtConfig, VtEncoder, VtProfile};
            let config = filmcraft_platform::hardware_encode::config_for(
                w,
                h,
                filmcraft_time::FrameRate::new(i64::from(rate[0]), i64::from(rate[1])),
                &settings,
            )
            .map_err(|why| anyhow::anyhow!("HEVC encoder unavailable on this machine: {why}"))?;
            let main10 = ten_bit
                .then(|| VtEncoder::new(VtConfig { profile: VtProfile::HevcMain10, ..config.clone() }))
                .and_then(|made| {
                    // `encode` converts 10-bit planes down for a Main session.
                    made.map_err(|why| log::warn!("HEVC Main 10 unavailable, exporting 8-bit Main: {why}")).ok()
                });
            let vt = match main10 {
                Some(vt) => vt,
                None => VtEncoder::new(config)
                    .map_err(|why| anyhow::anyhow!("HEVC encoder unavailable on this machine: {why}"))?,
            };
            Ok(Self::Hevc { vt, dims: [w, h], returned: 0, short: Default::default() })
        }
        #[cfg(not(target_os = "macos"))]
        {
            anyhow::bail!("HEVC export requires macOS VideoToolbox")
        }
    }
    fn dims(&self) -> [u32; 2] {
        match self {
            Self::ProRes { dims, .. } => *dims,
            #[cfg(target_os = "macos")]
            Self::Hevc { dims, .. } => *dims,
        }
    }
    fn scale(&self) -> u32 {
        match self {
            Self::ProRes { .. } => SCALE,
            #[cfg(target_os = "macos")]
            Self::Hevc { vt, .. } => vt_scale(vt),
        }
    }
    /// The chain's output format this encoder takes.
    fn input_format(prores: bool, ten_bit: bool) -> abner_processor_api::PixelFormat {
        match (prores, ten_bit) {
            (true, _) => abner_processor_api::PixelFormat::Yuv422p10,
            (false, true) => abner_processor_api::PixelFormat::Yuv420p10,
            (false, false) => abner_processor_api::PixelFormat::Yuv420p8,
        }
    }
    fn entry(&self) -> SampleEntry {
        match self {
            Self::ProRes { dims, .. } => {
                SampleEntry::prores(mp4::FourCc(*b"apcn"), dims[0] as u16, dims[1] as u16)
            }
            #[cfg(target_os = "macos")]
            Self::Hevc { vt, dims, .. } => SampleEntry::hevc(
                vt.parameter_sets().and_then(|p| hevc_record(&p).ok()).unwrap_or_default(),
                dims[0] as u16,
                dims[1] as u16,
            ),
        }
    }
    /// Encode frame `index`. `short` is its length in seconds when it is shorter
    /// than the period; ProRes always writes each frame's own length.
    fn encode(&mut self, frame: abner_processor_api::VideoFrame, index: u64, short: Option<f64>) -> Result<Vec<filmcraft_export::EncodedPacket>> {
        match self {
            Self::ProRes {
                encoder,
                ..
            } => {
                let duration = (frame.duration as f64 * frame.time_base[0] as f64 * SCALE as f64 / frame.time_base[1] as f64).round() as u32;
                let p = abner_processing::color::into_prores(frame)
                    .map_err(anyhow::Error::msg)?;
                Ok(vec![filmcraft_export::EncodedPacket {
                    data: encoder.encode(&p)?,
                    duration,
                    composition_offset: 0,
                    key: true,
                }])
            }
            #[cfg(target_os = "macos")]
            Self::Hevc { vt, dims, returned, short: shortened } => {
                if let Some(seconds) = short {
                    let ticks = (seconds * f64::from(vt_scale(vt))).round().max(1.) as u32;
                    shortened.insert(index as i64, ticks.min(vt_period(vt)));
                }
                ensure!(
                    [frame.width, frame.height] == [dims[0] as usize, dims[1] as usize],
                    "picture size differs from the encoder's"
                );
                // The plan ends in the session's format (a Main session that
                // replaced an unavailable Main 10 one converts down here); host
                // planar frames are BT.709 limited range, as its VUI declares.
                let ten_bit = vt.config().profile.ten_bit();
                let f = abner_processing::color::convert_validated(
                    frame,
                    if ten_bit {
                        abner_processor_api::PixelFormat::Yuv420p10
                    } else {
                        abner_processor_api::PixelFormat::Yuv420p8
                    },
                )
                .map_err(anyhow::Error::msg)?;
                let packets = match &f.pixels {
                    abner_processor_api::FramePixels::Yuv8([y, u, v]) => vt.encode(index, y, u, v),
                    abner_processor_api::FramePixels::Yuv16([y, u, v]) => vt.encode_10(index, y, u, v),
                    _ => anyhow::bail!("HEVC input is not planar"),
                }
                .map_err(anyhow::Error::msg)?;
                if index == 0 {
                    // The muxer needs the parameter sets once the first frame is out.
                    let params = vt
                        .parameter_sets()
                        .context("VideoToolbox returned no parameter sets for the first frame")?;
                    hevc_record(&params)?;
                }
                vt_samples(vt, returned, shortened, packets)
            }
        }
    }
    fn flush(&mut self) -> Result<Vec<filmcraft_export::EncodedPacket>> {
        match self {
            Self::ProRes { .. } => Ok(vec![]),
            #[cfg(target_os = "macos")]
            Self::Hevc { vt, returned, short, .. } => {
                let packets = vt.flush().map_err(anyhow::Error::msg)?;
                vt_samples(vt, returned, short, packets)
            }
        }
    }
}
/// Whether a probed pixel format (ffprobe's names) has more than 8 bits per
/// sample: `yuv420p10le`, `p010le`, `yuv422p12le`, `gbrpf32le`, `rgb48le`…
fn deep_pixel_format(pix_fmt: &str) -> bool {
    ["p010", "p016", "p210", "p216", "p410", "p416", "rgb48", "rgba64", "bgr48", "bgra64", "y210", "y212", "v210", "x2rgb10", "x2bgr10"]
        .iter()
        .any(|p| pix_fmt.starts_with(p))
        || pix_fmt
            .trim_end_matches("le")
            .trim_end_matches("be")
            .rsplit(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|d| d.parse::<u32>().ok())
            .is_some_and(|bits| bits > 8 && pix_fmt.contains('p'))
}
/// The `hvcC` record VideoToolbox wrote for the stream, checked as FilmCraft's
/// own wrapper checks it.
#[cfg(target_os = "macos")]
fn hevc_record(
    p: &filmcraft_platform::videotoolbox_encode::ParamSets,
) -> Result<filmcraft_isobmff::HevcConfig> {
    let record = p.hvcc.as_deref().context("VideoToolbox wrote no hvcC record for the stream")?;
    let cfg = filmcraft_isobmff::HevcConfig::parse(record)
        .map_err(|e| anyhow::anyhow!("unreadable hvcC record: {e}"))?;
    ensure!(
        !cfg.vps().is_empty() && !cfg.sps().is_empty() && !cfg.pps().is_empty() && cfg.length_size == 4,
        "the hvcC record lacks a parameter set or does not use 4-byte NAL lengths"
    );
    Ok(cfg)
}
/// The written track's timescale: the session's (the rate's numerator, 30 for
/// 30 fps) times a whole factor that takes it to at least 90 kHz, so a frame
/// is still a whole number of ticks and a range's shortened last frame can be
/// written at its true length.
#[cfg(target_os = "macos")]
fn vt_scale(vt: &filmcraft_platform::videotoolbox_encode::VtEncoder) -> u32 {
    vt.config().timescale * vt_fine(vt)
}
/// One frame in [`vt_scale`] ticks.
#[cfg(target_os = "macos")]
fn vt_period(vt: &filmcraft_platform::videotoolbox_encode::VtEncoder) -> u32 {
    vt.config().frame_duration * vt_fine(vt)
}
#[cfg(target_os = "macos")]
fn vt_fine(vt: &filmcraft_platform::videotoolbox_encode::VtEncoder) -> u32 {
    90_000u32.div_ceil(vt.config().timescale.max(1)).max(1)
}
/// MP4 samples from VideoToolbox's frames. There is no reordering, so each
/// frame is presented at its decode time, `n × duration` after the first; one
/// that is not (dropped or reordered) is an error, never a file with wrong times.
/// A range's shortened last frame keeps its own length.
#[cfg(target_os = "macos")]
fn vt_samples(
    vt: &filmcraft_platform::videotoolbox_encode::VtEncoder,
    returned: &mut i64,
    short: &mut std::collections::HashMap<i64, u32>,
    packets: Vec<filmcraft_platform::videotoolbox_encode::VtPacket>,
) -> Result<Vec<filmcraft_export::EncodedPacket>> {
    let (vt_period_ticks, period) = (vt.config().frame_duration, vt_period(vt));
    packets
        .into_iter()
        .map(|p| {
            let n = *returned;
            *returned += 1;
            ensure!(
                n.checked_mul(i64::from(vt_period_ticks)) == Some(p.pts) && p.pts == p.dts,
                "VideoToolbox returned frame {n} at time {} (decode time {}), expected {}",
                p.pts,
                p.dts,
                n.saturating_mul(i64::from(vt_period_ticks))
            );
            let duration = short.remove(&n).unwrap_or(period);
            Ok(filmcraft_export::EncodedPacket { data: p.data, key: p.key, duration, composition_offset: 0 })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn validate_movie(path: &Path) {
        moover::verify::validate_output(path)
            .unwrap_or_else(|e| panic!("moover rejected {}: {e}", path.display()));
    }

    pub(super) struct Dir(pub(super) std::path::PathBuf);
    impl Dir {
        pub(super) fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "abner-native-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn animated_webp_import_seek_and_export_preserve_frames_and_delays() {
        use std::time::{Duration, Instant};
        let dir = Dir::new("animated-webp");
        let source = dir.0.join("source.webp");
        let dest = dir.0.join("out.webp");
        let colors = [[255, 0, 0, 255], [0, 255, 0, 128], [0, 0, 255, 255]];
        let delays = [40, 120, 25];
        let mut writer = crate::animated_webp::Writer::new(std::fs::File::create(&source).unwrap(), [3, 2]).unwrap();
        for (color, delay) in colors.into_iter().zip(delays) {
            writer.frame(&color.repeat(6), [3, 2], delay).unwrap();
        }
        writer.finish().unwrap();

        let info = crate::probe::probe(&source).unwrap();
        assert_eq!(info.duration, 0.185);
        let player = crate::player::Player::spawn(&source, 3, 2, false, None, 1024).unwrap();
        let next = || {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(frame) = player.take_next() { break frame; }
                assert!(!player.failed() && Instant::now() < deadline, "missing WebP frame");
                std::thread::yield_now();
            }
        };
        for (pts, color) in [0., 0.040, 0.160].into_iter().zip(colors) {
            let (actual, pixels) = next();
            assert!((actual - pts).abs() < 1e-9);
            assert_eq!(&pixels[..4], &color);
        }
        player.seek(0.085, true);
        let (pts, pixels) = next();
        assert!((pts - 0.040).abs() < 1e-9);
        assert_eq!(&pixels[..4], &colors[1]);

        pipeline_export_with_inputs(
            &Default::default(), &info, &dest, &[(0., info.duration)], &[],
            &abner_processor_api::Registry::default(), &[], false, None, Some((1, 0, 2, 2)),
            &Default::default(), &Mutex::default(), None, None, None, None, |_| Ok(()),
        ).unwrap();
        let mut decoder = image_webp::WebPDecoder::new(std::io::BufReader::new(std::fs::File::open(dest).unwrap())).unwrap();
        assert_eq!(decoder.dimensions(), (2, 2));
        assert_eq!(decoder.num_frames(), 3);
        assert_eq!(decoder.loop_count(), image_webp::LoopCount::Forever);
        let mut pixels = vec![0; decoder.output_buffer_size().unwrap()];
        for (color, delay) in colors.into_iter().zip(delays) {
            assert_eq!(u64::from(decoder.read_frame(&mut pixels).unwrap()), delay);
            assert_eq!(pixels, color.repeat(4));
        }

        let dest = dir.0.join("timeline-crop.webp");
        let inputs = crate::spatial::JobInputs {
            crops: vec![crate::spatial::ClipCrop {
                start: 0.04, end: 0.16,
                crop: crate::mask::Crop { x: 1., y: 0., w: 1., h: 2. },
            }],
            ..Default::default()
        };
        pipeline_export_with_inputs(
            &inputs, &info, &dest, &[(0., info.duration)], &[],
            &abner_processor_api::Registry::default(), &[], false, None, None,
            &Default::default(), &Mutex::default(), None, None, None, None, |_| Ok(()),
        ).unwrap();
        let animation = crate::animated_webp::Animation::open(&dest).unwrap().unwrap();
        assert_eq!(animation.at(0.).unwrap().to_rgba8(), colors[0].repeat(6));
        assert_eq!(&animation.at(0.04).unwrap().to_rgba8()[..12],
            &[0, 0, 0, 0, 0, 255, 0, 128, 0, 0, 0, 0]);
        assert_eq!(animation.at(0.16).unwrap().to_rgba8(), colors[2].repeat(6));

    }

    /// While an export renders, what it has written reads as a playable Matroska file up to
    /// its last whole cluster: the export itself for MKV, a packet-copy scratch file for an
    /// MP4/MOV target (removed when the export ends).
    #[test]
    fn a_running_export_is_playable_up_to_its_last_cluster() {
        let dir = Dir::new("live-export");
        let source = dir.0.join("source.mp4");
        fixture(&source);
        let info = crate::probe::probe(&source).unwrap();
        for ext in ["mkv", "mov"] {
            let dest = dir.0.join(format!("out.{ext}"));
            let live = LiveSlot::default();
            let mut seen = None;
            let mut frames = 0;
            pipeline_export_with_inputs(
                &Default::default(), &info, &dest, &[(0., 2.)], &[],
                &abner_processor_api::Registry::default(), &[], true, None, None,
                &Default::default(), &Mutex::default(), None, None, None, Some(&live),
                |_| {
                    frames += 1;
                    // Frame 20 of 24 at 12 fps: the first one-second cluster is long flushed.
                    if frames == 20 {
                        let extent = live.lock().unwrap().clone().expect("a cluster was published");
                        assert!(extent.end_s >= 1. - 1e-6 && extent.end_s < 20. / 12., "{extent:?}");
                        assert_eq!(extent.path.extension().unwrap(), "mkv");
                        // The unfinished file states how long it is, and the video's frame
                        // rate, in its header: a reader that trusts them plays it through.
                        let file = filmcraft_matroska::open(std::fs::File::open(&extent.path).unwrap()).unwrap();
                        let held = file.info.duration.unwrap() * file.info.timestamp_scale as f64 / 1e9;
                        // The clusters end where the next video frame starts; their last frames (video and
                        // the audio written beside it) last a little past that.
                        assert!(held >= extent.end_s - 1e-6 && held < extent.end_s + 0.25, "{held} for {extent:?}");
                        let video = file.tracks.iter().find(|t| t.kind == filmcraft_matroska::TrackKind::Video).unwrap();
                        assert!(video.default_duration_ns.is_some_and(|ns| ns.abs_diff(83_333_333) < 1000), "{:?}", video.default_duration_ns);
                        let player = crate::player::Player::spawn_prefix(&extent.path, 96, 64, 16 << 20, extent.bytes).unwrap();
                        player.seek(0.5, true);
                        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                        let mut got = None;
                        while got.is_none() && std::time::Instant::now() < deadline {
                            got = player.take_next();
                            std::thread::sleep(std::time::Duration::from_millis(2));
                        }
                        let (pts, _) = got.expect("the written part decodes");
                        assert!((pts - 0.5).abs() < 1e-3, "{pts}");
                        seen = Some(extent);
                    }
                    Ok(())
                },
            ).unwrap();
            let extent = seen.unwrap();
            if ext == "mkv" {
                assert_ne!(extent.path, dest, "the working file, not the destination");
            } else {
                assert!(!extent.path.exists(), "the scratch file goes with the export");
            }
            let out = crate::probe::probe(&dest).unwrap();
            assert!((out.duration - 2.).abs() < 0.1, "{ext}: {}", out.duration);
        }
    }

    #[test]
    fn video_pipeline_encodes_animated_webp_without_video_encoders() {
        let dir = Dir::new("video-to-webp");
        let source = dir.0.join("source.mp4");
        let dest = dir.0.join("out.webp");
        fixture(&source);
        let info = crate::probe::probe(&source).unwrap();
        let mut preview_count = 0;
        pipeline_export_with_inputs(
            &Default::default(), &info, &dest, &[(0., 0.5)], &[],
            &abner_processor_api::Registry::default(), &[], false, None, None,
            &Default::default(), &Mutex::default(), None, None, None, None,
            |_| { preview_count += 1; Ok(()) },
        ).unwrap();
        let animation = crate::animated_webp::Animation::open(&dest).unwrap().unwrap();
        assert!(preview_count > 1);
        assert_eq!(animation.starts_ms.len(), preview_count);
        assert_eq!(animation.duration_ms, 500);
        assert!(animation.at(0.4).is_ok());
    }

    #[test]
    fn cancelled_packet_export_keeps_its_partial_file() {
        let dir = Dir::new("partial-copy");
        let source = dir.0.join("source.mp4");
        fixture(&source);
        let dest = dir.0.join("copy.mp4");
        assert!(export_with_cancel(&source, &dest, &[(0., 0.5)], true, &[], None,
            &AtomicBool::new(true)).is_err());
        assert!(!dest.exists());
        let partials: Vec<_> = std::fs::read_dir(&dir.0).unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("copy.partial."))
            .collect();
        assert_eq!(partials.len(), 1);
        assert!(std::fs::metadata(&partials[0]).unwrap().len() > 0);
    }

    #[test]
    fn corrupt_mux_is_retained_and_byte_copies_bypass_validation() {
        use std::io::{Seek, SeekFrom, Write};

        for pipeline in [false, true] {
            let dir = Dir::new("validate-before-publish");
            let source = dir.0.join("source.mov");
            fixture(&source);
            let dest = dir.0.join("export.mov");
            // The final export checkpoint runs after moov and the chapter track
            // are complete. Corrupt one real chunk pointer in the staged movie.
            let corrupt = || {
                let Some(path) = std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().path())
                    .find(|p| p.file_name().unwrap().to_string_lossy().starts_with("export.partial.")) else { return };
                let reader = crate::fc::reader(&path).unwrap();
                let mut span = (0, filmcraft_media::ByteReader::len(&reader));
                for kind in [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"] {
                    let Some((_, start, end)) = crate::media_metadata::atoms(&reader, span.0, span.1)
                        .unwrap_or_default().into_iter().find(|b| b.0 == *kind) else { return };
                    span = (start, end);
                }
                let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
                file.seek(SeekFrom::Start(span.0 + 8)).unwrap();
                file.write_all(&0u32.to_be_bytes()).unwrap();
            };
            let chapters = [ExportChapter::new(0., 2., "Chapter")];
            let result = if pipeline {
                let info = crate::probe::probe(&source).unwrap();
                pipeline_export_with_inputs(&Default::default(), &info, &dest, &[(0., 2.)], &chapters,
                    &abner_processor_api::Registry::default(), &[], true, None, None, &Default::default(),
                    &Mutex::default(), None, None, Some(&corrupt), None, |_| Ok(()))
            } else {
                export_with_checkpoint(&source, &dest, &[(0., 2.)], true, &chapters, None,
                    &AtomicBool::new(false), &corrupt, None)
            };
            let error = result.unwrap_err().to_string();
            assert!(!dest.exists());
            let partial = std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().path())
                .find(|p| p.file_name().unwrap().to_string_lossy().starts_with("export.partial.")).unwrap();
            let reason = moover::verify::validate_output(&partial).unwrap_err().to_string();
            assert!(reason.contains("outside mdat"), "{reason}");
            assert!(error.contains(&reason) && error.contains(partial.to_string_lossy().as_ref()), "{error}");

            let copy = dir.0.join("unchanged.mov");
            render_timeline_to(&partial, vec![(0., 2.)], None, false, Some(&copy), None).unwrap();
            assert_eq!(std::fs::read(copy).unwrap(), std::fs::read(partial).unwrap());
        }
    }

    #[test]
    fn duration_warning_publishes_and_returns_the_actual_header_details() {
        use std::io::{Seek, SeekFrom, Write};
        use filmcraft_media::ByteReader;
        let dir = Dir::new("duration-warning");
        let source = dir.0.join("source.mov");
        fixture(&source);
        let dest = dir.0.join("export.mov");
        let change_duration = || {
            let Some(path) = std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().path())
                .find(|p| p.file_name().unwrap().to_string_lossy().starts_with("export.partial.")) else { return };
            let reader = crate::fc::reader(&path).unwrap();
            let mut span = (0, reader.len());
            for kind in [b"moov", b"trak", b"mdia", b"mdhd"] {
                let Some((_, start, end)) = crate::media_metadata::atoms(&reader, span.0, span.1)
                    .unwrap_or_default().into_iter().find(|b| b.0 == *kind) else { return };
                span = (start,end);
            }
            let mut version = [0];
            reader.read_at(span.0, &mut version).unwrap();
            let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            if version[0] == 1 {
                file.seek(SeekFrom::Start(span.0 + 24)).unwrap();
                file.write_all(&1u64.to_be_bytes()).unwrap();
            } else {
                file.seek(SeekFrom::Start(span.0 + 16)).unwrap();
                file.write_all(&1u32.to_be_bytes()).unwrap();
            }
        };
        let warnings = export_with_checkpoint(&source,&dest,&[(0.,2.)],true,&[],None,
            &AtomicBool::new(false),&change_duration,None).unwrap();
        assert!(dest.is_file());
        assert!(warnings.iter().any(|w| w.contains("track 1 mdhd declares 1 ticks") && w.contains("stts gives")), "{warnings:?}");
        assert_eq!(warnings, moover::verify::validate_output(&dest).unwrap().warnings);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 2);
    }

    #[test]
    fn partial_export_survives_unwinding_and_cleans_up_only_after_publication() {
        let dir = Dir::new("partial-export");
        let dest = dir.0.join("video.mp4");
        let work = ExportOutput::new(&dest).unwrap();
        let partial = work.0.clone();
        std::fs::write(&partial, b"encoded video bytes").unwrap();
        assert!(std::panic::catch_unwind(move || {
            let _work = work;
            panic!("interrupted export");
        }).is_err());
        assert_eq!(std::fs::read(&partial).unwrap(), b"encoded video bytes");
        let next = ExportOutput::new(&dest).unwrap();
        assert_ne!(next.0, partial);
        let next_path = next.0.clone();
        std::fs::write(&next.0, b"complete video").unwrap();
        next.publish(&dest, None).unwrap();
        assert!(!next_path.exists());
        assert!(partial.exists());
        assert_eq!(std::fs::read(dest).unwrap(), b"complete video");
    }

    #[test]
    fn rename_publication_preserves_collisions_and_releases_failed_reservations() {
        let dir = Dir::new("publish-rename");
        let dest = dir.0.join("video.mkv");
        let partial = dir.0.join("video.partial.mkv");
        assert!(publish_by_rename(&partial, &dest).is_err());
        assert!(!dest.exists());
        std::fs::write(&partial, b"encode").unwrap();
        std::fs::write(&dest, b"existing").unwrap();
        assert_eq!(publish_by_rename(&partial, &dest).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&dest).unwrap(), b"existing");
        std::fs::remove_file(&dest).unwrap();
        publish_by_rename(&partial, &dest).unwrap();
        assert_eq!(std::fs::read(dest).unwrap(), b"encode");
        assert!(!partial.exists());
    }

    fn fixture(path: &Path) {
        let mut mux = mp4::Mp4Writer::new(
            std::fs::File::create(path).unwrap(),
            mp4::WriterOptions::new(mp4::Brand::Mov),
        )
        .unwrap();
        let mut enc = H264::new(96, 64, 12.).unwrap();
        let video = mux.add_track(cfg(enc.entry().unwrap(), "und")).unwrap();
        for i in 0..24 {
            let mut pixels = vec![0; 96 * 64 * 4];
            for (j, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *p = [(j % 96 * 2) as u8, (i * 8) as u8, (j / 96 * 3) as u8, 255];
            }
            let f = filmcraft_frame::VideoFrame::rgba8(96, 64, pixels);
            for p in enc.encode(&f, i).unwrap() {
                write_packet(&mut mux, video, &p.data, 1. / 12., 0., p.keyframe).unwrap();
            }
        }
        for p in enc.encoder.flush() {
            write_packet(&mut mux, video, &p.data, 1. / 12., 0., p.keyframe).unwrap();
        }
        for channel in 0..2 {
            let audio = mux
                .add_track(mp4::TrackConfig::new(
                    SampleEntry::pcm(mp4::PcmConfig {
                        bits: 16,
                        float: false,
                        big_endian: false,
                        signed: true,
                        channels: 1,
                        sample_rate: 48000.,
                    }),
                    48000,
                ))
                .unwrap();
            let data: Vec<u8> = (0..96000)
                .flat_map(|i| {
                    let value = if i < 48000 {
                        if channel == 0 { 4096i16 } else { -8192i16 }
                    } else {
                        0
                    };
                    value.to_le_bytes()
                })
                .collect();
            mux.write_sample(
                audio,
                mp4::WriteSample {
                    data: &data,
                    duration: 96000,
                    composition_offset: 0,
                    is_sync: true,
                },
            )
            .unwrap();
        }
        mux.finish().unwrap();
    }
    #[test]
    fn subtitles_tags_and_rotation_cross_containers() {
        let dir = Dir::new("subs");
        let ffmpeg = |args: &[&str]| assert!(std::process::Command::new("ffmpeg").args(["-y", "-v", "error"]).args(args)
            .current_dir(&dir.0).status().unwrap().success());
        std::fs::write(dir.0.join("subs.srt"), "1\n00:00:00,500 --> 00:00:01,800\nFirst <i>line</i>\n\n\
            2\n00:00:02,200 --> 00:00:03,500\nAcross the cut\n\n3\n00:00:04,000 --> 00:00:05,000\nThird ✓\n").unwrap();
        ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=30", "-f", "lavfi", "-i", "sine", "-i", "subs.srt",
            "-t", "6", "-g", "30", "-map", "0", "-map", "1", "-map", "2", "-c:v", "libx264", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-c:s", "mov_text", "-metadata", "title=Source title", "-metadata", "artist=Someone",
            "-metadata:s:s:0", "language=fra", "-shortest", "src.mp4"]);
        ffmpeg(&["-i", "src.mp4", "-map", "0", "-c:v", "copy", "-c:a", "copy", "-c:s", "ass",
            "-metadata", "title=MKV title", "-metadata", "CUSTOM_KEY=kept", "src.mkv"]);
        ffmpeg(&["-display_rotation", "90", "-i", "src.mp4", "-map", "0:v", "-map", "0:a", "-c", "copy", "rot.mov"]);
        let keeps = [(0., 2.), (3., 5.)];
        let original = dir.0.join("src.mkv");
        let rendered = render_timeline_file(&original, vec![(0., 1.5), (2., 5.)], None, true).unwrap();
        assert_eq!(fastmkv::read(&rendered).unwrap().get("CUSTOM_KEY"), Some("kept"));
        assert_eq!(cues(&rendered).unwrap().len(), 3);
        ffmpeg(&["-i", "src.mp4", "-map", "0", "-c", "copy", "-movflags", "use_metadata_tags",
            "-metadata", "com.example.review=take 7", "tagged.mp4"]);
        let tagged = dir.0.join("tagged.mp4");
        let copied = render_timeline_file(&tagged, vec![(0., 1.), (1., 5.)], None, false).unwrap();
        assert_eq!(std::fs::read(&copied).unwrap(), std::fs::read(&tagged).unwrap());
        let rendered = render_timeline_file(&tagged, vec![(0., 2.), (3., 5.)], None, true).unwrap();
        validate_movie(&rendered);
        assert_ne!(copied, rendered);
        let tags = movie_tags(&Input::open(&tagged).unwrap()).unwrap();
        assert!(tags.user.windows(6).any(|v| v == b"take 7"));
        assert_eq!(movie_tags(&Input::open(&rendered).unwrap()).unwrap().user, tags.user);
        // The middle cue straddles the cut: only its kept half survives.
        let expected = [(0.5, 1.8, "First line"), (2.0, 2.5, "Across the cut"), (3.0, 4.0, "Third ✓")];
        for (src, out) in [("src.mp4", "a.mp4"), ("src.mp4", "a.mkv"), ("src.mkv", "b.mov"), ("src.mkv", "b.mkv")] {
            let out = dir.0.join(out);
            export(&dir.0.join(src), &out, &keeps, true, &[], None).unwrap();
            if matches!(out.extension().and_then(|s| s.to_str()), Some("mov" | "mp4")) { validate_movie(&out); }
            let got = cues(&out).unwrap();
            assert_eq!(got.len(), 3, "{}", out.display());
            for (c, (a, b, text)) in got.iter().zip(expected) {
                assert!((c.start - a).abs() < 0.01 && (c.end - b).abs() < 0.01, "{}: {c:?}", out.display());
                assert_eq!(c.text, text, "{}", out.display());
            }
            let input = Input::open(&out).unwrap();
            let sub = input.tracks.iter().find(|t| t.kind == Kind::Subtitle).unwrap();
            assert!(sub.language.starts_with("fr"), "{}", sub.language);
        }
        // MP4: iTunes `ilst` (what Apple reads), no duplicate QuickTime atom.
        let src = crate::fc::reader(&dir.0.join("a.mp4")).unwrap();
        let f = mp4::open(&src).unwrap();
        assert_eq!(f.metadata.title(), Some("Source title"));
        assert_eq!(f.metadata.entries.iter().filter(|(k, _)| k == "©ART").count(), 1);
        let len = filmcraft_media::ByteReader::len(&src);
        let moov = crate::media_metadata::atoms(&src, 0, len).unwrap().into_iter().find(|b| b.0 == *b"moov").unwrap();
        let udta = crate::media_metadata::atoms(&src, moov.1, moov.2).unwrap().into_iter().find(|b| b.0 == *b"udta").unwrap();
        assert!(crate::media_metadata::atoms(&src, udta.1, udta.2).unwrap().iter().any(|b| b.0 == *b"meta"));
        // MP4 → Matroska maps the tags; Matroska → Matroska keeps every tag and the ASS codec.
        let a = fastmkv::read(dir.0.join("a.mkv")).unwrap();
        assert_eq!((a.title.as_deref(), a.get("ARTIST")), (Some("Source title"), Some("Someone")));
        let b = fastmkv::read(dir.0.join("b.mkv")).unwrap();
        assert_eq!((b.title.as_deref(), b.get("CUSTOM_KEY")), (Some("MKV title"), Some("kept")));
        assert!(b.tracks.iter().any(|t| t.codec_id == "S_TEXT/ASS"));
        let src = crate::fc::reader(&dir.0.join("b.mov")).unwrap();
        assert_eq!(mp4::open(&src).unwrap().metadata.title(), Some("MKV title"));
        // A quarter-turn display matrix becomes the Matroska projection roll.
        let rotated = dir.0.join("r.mkv");
        export(&dir.0.join("rot.mov"), &rotated, &keeps, true, &[], None).unwrap();
        let r = fastmkv::read(&rotated).unwrap();
        assert_eq!(r.video().unwrap().video.unwrap().rotation, Some(90.));
    }
    /// An MP4/MOV export's `moov` comes before its media, with padding after it for edits,
    /// chapters and tags included (CLAUDE.md, "Container layout").
    #[test]
    fn mp4_exports_start_with_their_moov() {
        let dir = Dir::new("front-moov");
        let source = dir.0.join("source.mov");
        fixture(&source);
        for name in ["copy.mp4", "copy.mov"] {
            let dest = dir.0.join(name);
            export(&source, &dest, &[(0., 2.)], true, &[ExportChapter::new(0., 1., "A"), ExportChapter::new(1., 2., "B")], None).unwrap();
            let bytes = std::fs::read(&dest).unwrap();
            let mut kinds = Vec::new();
            let mut at = 0;
            while at + 8 <= bytes.len() {
                let size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
                kinds.push(String::from_utf8_lossy(&bytes[at + 4..at + 8]).into_owned());
                at += size.max(8);
            }
            assert_eq!(&kinds[..3], ["ftyp", "moov", "free"], "{name}: {kinds:?}");
            assert!(kinds.iter().rposition(|k| k == "moov") == Some(1), "{name}: {kinds:?}");
            moover::verify::validate_output(&dest).unwrap();
            let titles = crate::media_metadata::timeline(&dest).unwrap().unwrap().chapters;
            assert_eq!(titles.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["A", "B"]);
        }
    }

    #[test]
    fn matroska_track_tags_attachments_and_chapters_are_indexed() {
        let dir = Dir::new("mkvmeta");
        let ffmpeg = |args: &[&str]| assert!(std::process::Command::new("ffmpeg").args(["-y", "-v", "error"]).args(args)
            .current_dir(&dir.0).status().unwrap().success());
        let font: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(dir.0.join("font.ttf"), &font).unwrap();
        std::fs::write(dir.0.join("subs.srt"), "1\n00:00:00,500 --> 00:00:01,800\nHello\n").unwrap();
        ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=30", "-f", "lavfi", "-i", "sine",
            "-f", "lavfi", "-i", "sine=frequency=880", "-i", "subs.srt", "-t", "6", "-g", "30",
            "-map", "0", "-map", "1", "-map", "2", "-map", "3", "-c:v", "libx264", "-bf", "0",
            "-x264-params", "scenecut=0", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-c:s", "srt", "-attach", "font.ttf", "-metadata:s:t", "mimetype=application/x-truetype-font",
            "-metadata", "CUSTOM_KEY=kept",
            "-metadata:s:a:1", "title=Commentary", "-metadata:s:a:1", "MOOD=dry",
            "-metadata:s:s:0", "title=Signs", "-metadata:s:v:0", "CAMERA=B", "src.mkv"]);
        let out = dir.0.join("out.mkv");
        export(&dir.0.join("src.mkv"), &out, &[(0., 2.), (3., 5.)], true, &[ExportChapter::new(0., 2., "One"), ExportChapter::new(2., 4., "Two")], None).unwrap();
        // Read the way ffmpeg and players do: stop at the clusters, follow the SeekHead.
        let reader = crate::fc::reader(&out).unwrap();
        let f = filmcraft_matroska::open_with(&reader, &filmcraft_matroska::OpenOptions { index: false, verify_crc: false }).unwrap();
        assert_eq!(f.chapters.iter().flat_map(|e| &e.chapters).filter_map(|c| c.title()).collect::<Vec<_>>(), ["One", "Two"]);
        // The index and the metadata sit before the media (CLAUDE.md, "Container layout");
        // the attachment, streamed from the source, follows it.
        {
            use filmcraft_matroska::element_ids as id;
            let bytes = std::fs::read(&out).unwrap();
            let segment = bytes.windows(4).position(|w| w == [0x18, 0x53, 0x80, 0x67]).unwrap() + 12;
            let cluster = (bytes.windows(4).position(|w| w == [0x1F, 0x43, 0xB6, 0x75]).unwrap() - segment) as u64;
            let at = |element| f.seek_head.iter().find(|e| e.id == element).map(|e| e.position).unwrap();
            for element in [id::CUES, id::CHAPTERS, id::TAGS] {
                assert!(at(element) < cluster, "{element:x} at {} after the first cluster at {cluster}", at(element));
            }
            assert!(at(id::ATTACHMENTS) > cluster);
        }
        assert_eq!(f.attachments.len(), 1);
        let a = &f.attachments[0];
        assert_eq!((a.name.as_str(), a.media_type.as_str()), ("font.ttf", "application/x-truetype-font"));
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(&bytes[a.data_offset as usize..(a.data_offset + a.data_size) as usize], &font[..]);
        let names: Vec<_> = f.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["", "", "Commentary", "Signs"]);
        let tags_of = |ti: usize| -> Vec<(String, String)> {
            f.tags.iter().filter(|t| t.targets.track_uids.contains(&f.tracks[ti].uid))
                .flat_map(|t| &t.simple).map(|s| (s.name.clone(), s.string.clone().unwrap_or_default())).collect()
        };
        assert_eq!(tags_of(0), [("CAMERA".to_owned(), "B".to_owned())]);
        assert!(tags_of(1).is_empty());
        assert_eq!(tags_of(2), [("MOOD".to_owned(), "dry".to_owned())]);
        // The source's per-track DURATION is the uncut length: it must not come across.
        assert!(f.tags.iter().flat_map(|t| &t.simple).all(|s| s.name != "DURATION" && s.name != "ENCODER"));
        assert_eq!(fastmkv::read(&out).unwrap().get("CUSTOM_KEY"), Some("kept"));
        // And ffprobe agrees.
        let probe = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-show_chapters", "-show_entries", "stream=codec_type:stream_tags", "-of", "compact"])
            .arg(&out).output().unwrap();
        let text = String::from_utf8_lossy(&probe.stdout);
        assert_eq!(text.matches("chapter|").count(), 2, "{text}");
        assert!(text.contains("codec_type=attachment") && text.contains("tag:MOOD=dry") && text.contains("tag:title=Commentary"), "{text}");
    }
    #[test]
    fn matroska_chapter_tags_follow_their_chapters_through_a_cut() {
        let dir = Dir::new("chaptags");
        let ffmpeg = |args: &[&str]| assert!(std::process::Command::new("ffmpeg").args(["-y", "-v", "error"]).args(args)
            .current_dir(&dir.0).status().unwrap().success());
        // ffmpeg writes a chapter's non-title metadata as Tags aimed by TagChapterUID.
        std::fs::write(dir.0.join("chapters.txt"), ";FFMETADATA1\n\
            [CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=2000\ntitle=Open\nNOTE=first\n\
            [CHAPTER]\nTIMEBASE=1/1000\nSTART=2200\nEND=2800\ntitle=Gone\nNOTE=cut away\n\
            [CHAPTER]\nTIMEBASE=1/1000\nSTART=3500\nEND=6000\ntitle=Close\nNOTE=third ✓\nBPS=authored\n").unwrap();
        ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=30", "-i", "chapters.txt", "-t", "6", "-g", "15",
            "-map", "0", "-map_metadata", "1", "-map_chapters", "1", "-c:v", "libx264", "-pix_fmt", "yuv420p", "src.mkv"]);
        let src = dir.0.join("src.mkv");
        let mut chapters = crate::media_metadata::timeline(&src).unwrap().unwrap().chapters;
        assert!(chapters.iter().all(|c| c.uid.is_some()), "{chapters:?}");
        // One added here, with no source identity: it must not collide.
        chapters.push(crate::cut::Chapter { start: 4.5, title: "Mine".into(), uid: None });
        let keeps = [(0., 2.), (3., 5.)];
        let list = crate::cut::output_chapters(&chapters, &keeps);
        assert_eq!(list.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Open", "Close", "Mine"]);
        for ext in ["mkv", "webm"] {
            let out = dir.0.join(format!("out.{ext}"));
            if ext == "webm" {
                ffmpeg(&["-i", "src.mkv", "-map", "0", "-map_chapters", "0", "-c:v", "libvpx-vp9", "-b:v", "200k",
                    "-g", "15", "-deadline", "realtime", "src.webm"]);
                let chapters = crate::media_metadata::timeline(&dir.0.join("src.webm")).unwrap().unwrap().chapters;
                let list = crate::cut::output_chapters(&chapters, &keeps);
                export(&dir.0.join("src.webm"), &out, &keeps, true, &list, None).unwrap();
            } else {
                export(&src, &out, &keeps, true, &list, None).unwrap();
            }
            let reader = crate::fc::reader(&out).unwrap();
            let f = filmcraft_matroska::open_with(&reader, &filmcraft_matroska::OpenOptions { index: false, verify_crc: false }).unwrap();
            let atoms: Vec<_> = f.chapters.iter().flat_map(|e| &e.chapters).collect();
            let uids: std::collections::HashSet<u64> = atoms.iter().map(|c| c.uid).collect();
            assert_eq!(uids.len(), atoms.len(), "{ext}: chapter UIDs are unique");
            assert!(!uids.contains(&0));
            let note = |title: &str| -> Vec<(String, String)> {
                let uid = atoms.iter().find(|c| c.title() == Some(title)).unwrap().uid;
                f.tags.iter().filter(|t| t.targets.chapter_uids.contains(&uid))
                    .flat_map(|t| &t.simple).filter(|s| s.name != "TITLE")
                    .map(|s| (s.name.clone(), s.string.clone().unwrap_or_default())).collect()
            };
            if ext == "webm" {
                assert!(f.tags.iter().all(|t| t.targets.chapter_uids.is_empty()), "WebM output carries no chapter tags");
                continue;
            }
            assert_eq!(atoms.iter().map(|c| c.uid).collect::<Vec<_>>(), list.iter().take(2).map(|c| c.uid.unwrap()).chain(atoms.last().map(|c| c.uid)).collect::<Vec<_>>(),
                "source chapters keep their UIDs");
            assert_eq!(note("Open"), [("NOTE".to_owned(), "first".to_owned())]);
            // BPS on a chapter is the author's, not a track statistic.
            assert_eq!(note("Close"), [("NOTE".to_owned(), "third ✓".to_owned()), ("BPS".to_owned(), "authored".to_owned())]);
            assert!(note("Mine").is_empty());
            // The cut chapter's tag went with it, and nothing points at a chapter that isn't there.
            assert!(f.tags.iter().flat_map(|t| &t.simple).all(|s| s.string.as_deref() != Some("cut away")));
            assert!(f.tags.iter().flat_map(|t| &t.targets.chapter_uids).all(|u| uids.contains(u)));
            // ffprobe reads them back onto the chapters.
            let probe = std::process::Command::new("ffprobe")
                .args(["-v", "error", "-show_chapters", "-of", "compact"]).arg(&out).output().unwrap();
            let text = String::from_utf8_lossy(&probe.stdout);
            assert!(text.contains("tag:NOTE=first") && text.contains("tag:NOTE=third ✓"), "{text}");
            assert!(!text.contains("cut away"), "{text}");
        }
    }
    #[test]
    fn native_export_crop_inspection_and_failure_cleanup_need_no_helpers() {
        let dir = Dir::new("pipeline");
        let source = dir.0.join("source.mov");
        fixture(&source);
        let original = std::fs::read(&source).unwrap();
        let rendered = smart(
            &source,
            &[crate::smart::Region {
                start: 0.,
                encode_start: 0.,
                end: 2.,
                boundaries: vec![1.],
            }],
            &AtomicBool::new(false),
        )
        .unwrap();
        validate_movie(&rendered);
        let rendered = Input::open(&rendered).unwrap();
        assert_eq!(rendered.tracks[rendered.video().unwrap()].samples.len(), 24);
        assert_eq!(
            rendered
                .tracks
                .iter()
                .filter(|t| t.kind == Kind::Audio)
                .count(),
            2
        );
        let pcm_copy = dir.0.join("pcm-copy.mov");
        export(&source, &pcm_copy, &[(0., 2.)], true, &[], None).unwrap();
        validate_movie(&pcm_copy);
        let pcm = Input::open(&pcm_copy).unwrap();
        assert_eq!(
            pcm.tracks.iter().filter(|t| t.kind == Kind::Audio).count(),
            2
        );

        let encoded = dir.0.join("encoded.mp4");
        export(
            &source,
            &encoded,
            &[(0., 0.5), (1., 2.)],
            false,
            &[ExportChapter::new(0., 1.5, "Kept ✓")],
            None,
        )
        .unwrap();
        validate_movie(&encoded);
        let input = Input::open(&encoded).unwrap();
        assert_eq!(input.tracks[input.video().unwrap()].samples.len(), 18);
        assert_eq!(
            input
                .tracks
                .iter()
                .filter(|t| t.kind == Kind::Audio)
                .count(),
            2
        );
        let meta = crate::media_metadata::timeline(&encoded).unwrap().unwrap();
        assert_eq!(meta.chapters.iter().map(|c| (c.start, c.title.as_str())).collect::<Vec<_>>(), [(0., "Kept ✓")]);
        // Apple reads a `tref/chap` text track, not the Nero list.
        let src = crate::fc::reader(&encoded).unwrap();
        let f = mp4::open(&src).unwrap();
        let chap = f.tracks.iter().flat_map(|t| &t.references)
            .find(|(k, _)| k.0 == *b"chap").map(|(_, ids)| ids[0]).expect("chapter reference");
        let track = f.tracks.iter().find(|t| t.id == chap).unwrap();
        assert_eq!(track.entries[0].format.0, *b"text");
        assert_eq!(track.samples.len(), 1);
        let crop = dir.0.join("crop.mov");
        export(
            &source,
            &crop,
            &[(0., 2.)],
            true, // Pixel edits override a stream-copy request.
            &[],
            Some((16, 8, 64, 48)),
        )
        .unwrap();
        validate_movie(&crop);
        let input = Input::open(&crop).unwrap();
        let video = &input.tracks[input.video().unwrap()];
        assert_eq!(video.samples.len(), 24);
        let v = video.entry.as_ref().unwrap().video.as_ref().unwrap();
        assert_eq!((v.width, v.height), (64, 48));
        assert_eq!(
            input
                .tracks
                .iter()
                .filter(|t| t.kind == Kind::Audio)
                .count(),
            2
        );
        let mut frames = Vec::new();
        inspect(&crop, &AtomicBool::new(false), |batch| {
            frames.extend(batch);
            true
        })
        .unwrap();
        assert_eq!(frames.len(), 24);
        assert!(frames.iter().all(|f| f.kind == 'I' && f.key));
        let decoded = crate::fc::open(&crop)
            .unwrap()
            .video_frame(filmcraft_media::FrameRequest::full(
                filmcraft_time::Tick::from_seconds_f64(0.5),
            ))
            .unwrap();
        let reference = crate::fc::open(&source)
            .unwrap()
            .video_frame(filmcraft_media::FrameRequest::full(
                filmcraft_time::Tick::from_seconds_f64(0.5),
            ))
            .unwrap()
            .cropped(filmcraft_frame::Region {
                x: 16,
                y: 8,
                w: 64,
                h: 48,
            })
            .to_rgba8();
        let pixels = decoded.to_rgba8();
        let mse = reference
            .iter()
            .zip(&pixels)
            .map(|(a, b)| (*a as f64 - *b as f64).powi(2))
            .sum::<f64>()
            / pixels.len() as f64;
        assert!(mse < 100., "crop pixel MSE {mse}");
        let audio = crate::fc::open(&encoded).unwrap();
        let first = audio.audio_stream(0, 4800, 4800, 48000).unwrap();
        let second = audio.audio_stream(1, 4800, 4800, 48000).unwrap();
        assert!(first.channels[0].iter().copied().sum::<f32>() / 4800. > 0.05);
        assert!(second.channels[0].iter().copied().sum::<f32>() / 4800. < -0.1);
        let silence = audio.audio_stream(0, 36000, 4800, 48000).unwrap();
        assert!(silence.channels[0].iter().all(|s| s.abs() < 0.01));
        let copy = dir.0.join("copy.mp4");
        export(&encoded, &copy, &[(0., 1.5)], true, &[], None).unwrap();
        validate_movie(&copy);
        let copied = Input::open(&copy).unwrap();
        assert_eq!(copied.tracks[copied.video().unwrap()].samples.len(), 18);
        let mkv = dir.0.join("copy.mkv");
        export(
            &encoded,
            &mkv,
            &[(0., 1.5)],
            true,
            &[ExportChapter::new(0., 1.5, "Chapter")],
            None,
        )
        .unwrap();
        let meta = crate::media_metadata::timeline(&mkv).unwrap().unwrap();
        assert_eq!(meta.chapters.iter().map(|c| (c.start, c.title.as_str())).collect::<Vec<_>>(), [(0., "Chapter")]);
        assert_eq!(meta.packets.len(), 18);
        let failed = dir.0.join("failed.mp4");
        assert!(export(&encoded, &failed, &[(0.1, 1.5)], true, &[], None).is_err());
        assert!(!failed.exists());
        assert!(
            !std::fs::read_dir(&dir.0).unwrap().any(|e| e
                .unwrap()
                .path()
                .extension()
                .is_some_and(|e| e == "tmp"))
        );
        assert_eq!(std::fs::read(&source).unwrap(), original);
    }
    #[test]
    fn native_text_subtitle_variants_and_bounded_vtt_need_no_helpers() {
        let dir = Dir::new("subtitles");
        for (name, id, body) in [
            ("srt", "S_TEXT/UTF8", "<i>Hello</i>, 世界\nsecond line"),
            (
                "ass",
                "S_TEXT/ASS",
                "0,0,Default,,0,0,0,,{\\i1}Hello, 世界\\Nsecond line",
            ),
            (
                "vtt",
                "S_TEXT/WEBVTT",
                "cue-id\nalign:start\n<i>Hello</i>, 世界\nsecond line",
            ),
        ] {
            let path = dir.0.join(format!("{name}.mkv"));
            let spec =
                filmcraft_matroska::TrackSpec::new(filmcraft_matroska::TrackKind::Subtitle, id);
            let mut mux = filmcraft_matroska::MkvWriter::new(
                std::fs::File::create(&path).unwrap(),
                vec![spec],
                Default::default(),
            )
            .unwrap();
            mux.write_frame(0, 1_500_000_000, true, body.as_bytes(), Some(2_000_000_000))
                .unwrap();
            mux.finish().unwrap();
            let out = cues(&path).unwrap();
            assert_eq!(out.len(), 1);
            assert_eq!((out[0].start, out[0].end), (1.5, 3.5));
            assert_eq!(out[0].text, "Hello, 世界 second line");
        }
        let vtt = box_bytes(b"vttc", &box_bytes(b"payl", b"a,b"));
        assert_eq!(vtt_payload(&vtt).unwrap(), "a,b");
        assert!(vtt_payload(&[0, 0, 0, 100, b'v', b't', b't', b'c']).is_err());
        assert_eq!(decode_text(&[0xfe, 0xff, 0, 65]), "A");
        let mut nested = box_bytes(b"payl", b"text");
        for _ in 0..6 {
            nested = box_bytes(b"vttc", &nested);
        }
        assert!(vtt_payload(&nested).is_err());
    }
    #[test]
    fn reordered_frame_types_and_packet_copy_match_reference() {
        use std::process::Command;
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = Dir::new("reference");
        for codec in ["libx264", "libx265"] {
            let source = dir.0.join(format!("{codec}.mp4"));
            let mut cmd = Command::new("ffmpeg");
            cmd.args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=96x64:rate=30000/1001:duration=1.001",
                "-c:v",
                codec,
                "-threads",
                "1",
                "-g",
                "15",
                "-bf",
                "2",
            ]);
            if codec == "libx265" {
                cmd.args(["-x265-params", "pools=none:frame-threads=1:log-level=error"]);
            }
            assert!(cmd.arg(&source).status().unwrap().success());
            let reference = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-show_frames",
                    "-show_entries",
                    "frame=best_effort_timestamp_time,pict_type,key_frame",
                    "-of",
                    "json",
                ])
                .arg(&source)
                .output()
                .unwrap();
            let reference: serde_json::Value = serde_json::from_slice(&reference.stdout).unwrap();
            let reference = reference["frames"].as_array().unwrap();
            let mut frames = Vec::new();
            inspect(&source, &AtomicBool::new(false), |b| {
                frames.extend(b);
                true
            })
            .unwrap();
            assert_eq!(frames.len(), reference.len());
            for (actual, expected) in frames.iter().zip(reference) {
                assert!(
                    (actual.pts
                        - expected["best_effort_timestamp_time"]
                            .as_str()
                            .unwrap()
                            .parse::<f64>()
                            .unwrap())
                    .abs()
                        < 0.000002
                );
                assert_eq!(
                    actual.kind.to_string(),
                    expected["pict_type"].as_str().unwrap()
                );
                assert_eq!(actual.key, expected["key_frame"].as_i64() == Some(1));
            }
            let input = Input::open(&source).unwrap();
            let t = &input.tracks[input.video().unwrap()];
            let end = t
                .samples
                .iter()
                .map(|s| s.pts + s.duration)
                .fold(0., f64::max);
            let dest = dir.0.join(format!("{codec}-copy.mp4"));
            export(&source, &dest, &[(0., end)], true, &[], None).unwrap();
            validate_movie(&dest);
            let copied = Input::open(&dest).unwrap();
            let ct = &copied.tracks[copied.video().unwrap()];
            assert_eq!(ct.samples.len(), t.samples.len());
            for (i, (a, b)) in t.samples.iter().zip(&ct.samples).enumerate() {
                assert!((a.pts - b.pts).abs() < 0.00003);
                assert_eq!(
                    input.data(input.video().unwrap(), i).unwrap(),
                    copied.data(copied.video().unwrap(), i).unwrap()
                );
            }
        }
    }
    #[test]
    fn rotated_fractional_rate_copy_and_subtitles_survive_native_paths() {
        use std::process::Command;
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = Dir::new("rotation");
        let source = dir.0.join("base.mp4");
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-y",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=96x64:rate=30000/1001:duration=12.012",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-threads",
                    "1",
                    "-g",
                    "30",
                    "-bf",
                    "2",
                    "-metadata",
                    "title=Synthetic timing"
                ])
                .arg(&source)
                .status()
                .unwrap()
                .success()
        );
        let rotated = dir.0.join("rotated.mov");
        assert!(
            Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-display_rotation", "90", "-i"])
                .arg(&source)
                .args(["-c", "copy"])
                .arg(&rotated)
                .status()
                .unwrap()
                .success()
        );
        let input = Input::open(&rotated).unwrap();
        let t = &input.tracks[input.video().unwrap()];
        let end = t
            .samples
            .iter()
            .map(|s| s.pts + s.duration)
            .fold(0., f64::max);
        let copied = dir.0.join("copy.mov");
        export(&rotated, &copied, &[(0., end)], true, &[], None).unwrap();
        validate_movie(&copied);
        let output = Input::open(&copied).unwrap();
        if let (Container::Mp4(a), Container::Mp4(b)) = (&input.container, &output.container) {
            assert_eq!(a.tracks[0].matrix, b.tracks[0].matrix);
            assert_eq!(a.metadata.title(), b.metadata.title());
        }
        let copied_samples = &output.tracks[output.video().unwrap()].samples;
        assert_eq!(t.samples.len(), copied_samples.len());
        for (a, b) in t.samples.iter().zip(copied_samples) {
            assert!((a.pts - b.pts).abs() < 0.000001);
        }
        let mut pts: Vec<_> = t.samples.iter().map(|s| s.pts).collect();
        pts.sort_by(f64::total_cmp);
        let rendered = smart(
            &rotated,
            &[crate::smart::Region {
                start: pts[30],
                encode_start: pts[30],
                end: pts[60],
                boundaries: vec![pts[42]],
            }],
            &AtomicBool::new(false),
        )
        .unwrap();
        validate_movie(&rendered);
        let metadata = crate::media_metadata::read(&rendered).unwrap();
        assert_eq!((metadata.info.width, metadata.info.height), (64, 96));
        let srt = dir.0.join("sub.srt");
        std::fs::write(
            &srt,
            "1\n00:00:00,100 --> 00:00:00,900\n<i>Native</i>, 世界\n",
        )
        .unwrap();
        let subtitled = dir.0.join("subtitled.mp4");
        assert!(
            Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-i"])
                .arg(&source)
                .arg("-i")
                .arg(&srt)
                .args([
                    "-map", "0:v", "-map", "1:0", "-c:v", "copy", "-c:s", "mov_text"
                ])
                .arg(&subtitled)
                .status()
                .unwrap()
                .success()
        );
        let video_only = dir.0.join("video-only.mp4");
        export_tracks(true, &subtitled, &video_only, &[(0., end)], true, &[], None,
            &AtomicBool::new(false), &|| {}, None).unwrap();
        let stripped = Input::open(&video_only).unwrap();
        assert_eq!(stripped.tracks.len(), 1);
        assert_eq!(stripped.tracks[stripped.video().unwrap()].samples.len(), t.samples.len());
        let out = cues(&subtitled).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "Native, 世界");
        assert!((out[0].start - 0.1).abs() < 0.001);
        assert!((out[0].end - 0.9).abs() < 0.001);
        let rendered = smart(
            &subtitled,
            &[crate::smart::Region {
                start: pts[30],
                encode_start: pts[30],
                end: pts[60],
                boundaries: vec![pts[42]],
            }],
            &AtomicBool::new(false),
        )
        .unwrap();
        validate_movie(&rendered);
        let out = cues(&rendered).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "Native, 世界");
    }
    #[test]
    fn webm_packets_and_opus_remux_through_native_mkv_writer() {
        use std::process::Command;
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = Dir::new("webm");
        let source = dir.0.join("source.webm");
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-y",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=96x64:rate=12:duration=1",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1",
                    "-c:v",
                    "libvpx-vp9",
                    "-deadline",
                    "realtime",
                    "-threads",
                    "1",
                    "-c:a",
                    "libopus"
                ])
                .arg(&source)
                .status()
                .unwrap()
                .success()
        );
        let input = Input::open(&source).unwrap();
        let t = &input.tracks[input.video().unwrap()];
        let start = t.samples[0].pts;
        let end = t
            .samples
            .iter()
            .map(|s| s.pts + s.duration)
            .fold(0., f64::max);
        let dest = dir.0.join("copy.mkv");
        export(&source, &dest, &[(start, end)], true, &[], None).unwrap();
        let output = Input::open(&dest).unwrap();
        assert_eq!(
            output.tracks[output.video().unwrap()].samples.len(),
            t.samples.len()
        );
        for i in 0..t.samples.len() {
            assert_eq!(
                input.data(input.video().unwrap(), i).unwrap(),
                output.data(output.video().unwrap(), i).unwrap()
            );
        }
        let decoded = crate::fc::open(&dest).unwrap();
        assert_eq!(decoded.info().audio_streams.len(), 1);
        let audio = decoded.audio(4800, 4800, 48000).unwrap();
        assert!(audio.channels[0].iter().any(|s| s.abs() > 0.02));
        let mut frames = Vec::new();
        inspect(&dest, &AtomicBool::new(false), |b| {
            frames.extend(b);
            true
        })
        .unwrap();
        assert_eq!(frames.len(), 12);
    }

    /// A pipeline export to Matroska is written directly, not muxed as MP4
    /// and remuxed: it must carry what the remux carried (names, tags,
    /// attachments, chapters, subtitles) and the same packets at the same
    /// times as the MOV of the same job, the audio encoded beside the video.
    #[test]
    fn pipeline_matroska_is_written_directly_and_matches_mov() {
        let dir = Dir::new("directmkv");
        let ffmpeg = |args: &[&str]| assert!(std::process::Command::new("ffmpeg").args(["-y", "-v", "error"]).args(args)
            .current_dir(&dir.0).status().unwrap().success());
        let font: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(dir.0.join("font.ttf"), &font).unwrap();
        std::fs::write(dir.0.join("subs.srt"), "1\n00:00:00,500 --> 00:00:01,800\nHello\n\n2\n00:00:03,200 --> 00:00:04,000\nAgain\n").unwrap();
        ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=30", "-f", "lavfi", "-i", "sine",
            "-f", "lavfi", "-i", "sine=frequency=880", "-i", "subs.srt", "-t", "6", "-g", "30",
            "-map", "0", "-map", "1", "-map", "2", "-map", "3", "-c:v", "libx264", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-c:s", "srt", "-attach", "font.ttf", "-metadata:s:t", "mimetype=application/x-truetype-font",
            "-metadata", "CUSTOM_KEY=kept",
            "-metadata:s:a:1", "title=Commentary", "-metadata:s:a:1", "MOOD=dry",
            "-metadata:s:s:0", "title=Signs", "-metadata:s:v:0", "CAMERA=B", "src.mkv"]);
        let src = dir.0.join("src.mkv");
        let info = crate::probe::probe(&src).unwrap();
        let registry = abner_processor_api::Registry::default();
        let keeps = [(0., 2.), (3., 5.)];
        let chapters = [ExportChapter::new(0., 2., "One"), ExportChapter::new(2., 4., "Two")];
        let run = |name: &str| {
            let dest = dir.0.join(name);
            pipeline_export_with_inputs(&Default::default(), &info, &dest, &keeps, &chapters, &registry, &[],
                true, None, None, &Default::default(), &Mutex::default(), None, None, None, None, |_| Ok(())).unwrap();
            dest
        };
        let (mkv, mov) = (run("out.mkv"), run("out.mov"));
        validate_movie(&mov);
        let reader = crate::fc::reader(&mkv).unwrap();
        let f = filmcraft_matroska::open_with(&reader, &filmcraft_matroska::OpenOptions { index: false, verify_crc: false }).unwrap();
        assert_eq!(f.chapters.iter().flat_map(|e| &e.chapters).filter_map(|c| c.title()).collect::<Vec<_>>(), ["One", "Two"]);
        assert_eq!(f.attachments.len(), 1);
        let names: Vec<_> = f.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["", "", "Commentary", "Signs"]);
        let tags_of = |ti: usize| -> Vec<(String, String)> {
            f.tags.iter().filter(|t| t.targets.track_uids.contains(&f.tracks[ti].uid))
                .flat_map(|t| &t.simple).map(|s| (s.name.clone(), s.string.clone().unwrap_or_default())).collect()
        };
        assert_eq!(tags_of(0), [("CAMERA".to_owned(), "B".to_owned())]);
        assert_eq!(tags_of(2), [("MOOD".to_owned(), "dry".to_owned())]);
        assert_eq!(fastmkv::read(&mkv).unwrap().get("CUSTOM_KEY"), Some("kept"));
        // Same packets at the same times as the MOV.
        let (a, b) = (Input::open(&mkv).unwrap(), Input::open(&mov).unwrap());
        assert_eq!(a.tracks.len(), 4);
        for ti in 0..3 {
            let (x, y) = (&a.tracks[ti].samples, &b.tracks[ti].samples);
            assert_eq!(x.len(), y.len(), "track {ti}");
            for i in 0..x.len() {
                assert!((x[i].pts - y[i].pts).abs() < 2e-6, "track {ti} sample {i}: {} vs {}", x[i].pts, y[i].pts);
                assert_eq!(a.data(ti, i).unwrap(), b.data(ti, i).unwrap(), "track {ti} sample {i}");
            }
        }
        // The audio is interleaved with the video, not appended after it:
        // its first packet lies before the video's last.
        let bytes = std::fs::read(&mkv).unwrap();
        let at = |ti: usize, i: usize| {
            let d = a.data(ti, i).unwrap();
            // Matroska keeps ProRes frames without their `size` + `icpf` header.
            let d = if d.get(4..8) == Some(b"icpf") { &d[8..] } else { &d[..] };
            bytes.windows(d.len()).position(|w| w == d).unwrap()
        };
        assert!(at(1, 0) < at(0, a.tracks[0].samples.len() - 1));
        // The subtitles, cut to the kept ranges: ffprobe sees both cues.
        let probe = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "s", "-show_entries", "packet=pts_time", "-of", "csv=p=0"])
            .arg(&mkv).output().unwrap();
        let text = String::from_utf8_lossy(&probe.stdout);
        assert_eq!(text.lines().count(), 2, "{text}");
    }
    /// An untouched HEVC export hands the decoder's BT.709 planes to
    /// VideoToolbox (no RGBA round trip): the output decodes to the source's
    /// colours, and a job that wants no pictures still counts every frame.
    #[test]
    #[cfg(target_os = "macos")]
    fn hevc_export_takes_planes_and_pictures_are_optional() {
        let dir = Dir::new("hevcplanes");
        assert!(std::process::Command::new("ffmpeg").args(["-y", "-v", "error", "-f", "lavfi", "-i",
            "testsrc2=size=320x180:rate=24", "-t", "1", "-c:v", "libx264", "-crf", "12", "-pix_fmt", "yuv420p",
            "-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709", "src.mp4"])
            .current_dir(&dir.0).status().unwrap().success());
        let src = dir.0.join("src.mp4");
        let info = crate::probe::probe(&src).unwrap();
        let registry = abner_processor_api::Registry::default();
        let dest = dir.0.join("out.mp4");
        let (mut frames, mut pictures) = (0, 0);
        pipeline_export_with_inputs(&Default::default(), &info, &dest, &[(0., 1.)], &[], &registry, &[],
            false, Some(20_000), None, &Default::default(), &Mutex::default(), None,
            Some(&|| false), None, None, |f| {
                frames += 1;
                pictures += usize::from(f.has_picture());
                Ok(())
            }).unwrap();
        validate_movie(&dest);
        assert_eq!((frames, pictures), (24, 0));
        let planes = |path: &Path| {
            let frame = crate::fc::open(path).unwrap()
                .video_frame(filmcraft_media::FrameRequest::full(filmcraft_time::Tick::from_seconds_f64(0.5)))
                .unwrap();
            let filmcraft_frame::PixelData::Yuv8 { planes, .. } = &frame.data else { panic!("not 8-bit planar") };
            planes.clone()
        };
        let (a, b) = (planes(&src), planes(&dest));
        for (i, (a, b)) in a.iter().zip(&b).enumerate() {
            assert_eq!(a.len(), b.len());
            let mean = a.iter().zip(b.iter()).map(|(x, y)| (*x as f64 - *y as f64).abs()).sum::<f64>() / a.len() as f64;
            let bias = a.iter().zip(b.iter()).map(|(x, y)| *x as f64 - *y as f64).sum::<f64>() / a.len() as f64;
            // Coding loss only: no shift a wrong matrix or range would add.
            assert!(mean < 2.5 && bias.abs() < 0.5, "plane {i}: mean {mean:.2}, bias {bias:.2}");
        }
    }
    /// A crop on the chroma grid cuts the planes, and they convert to exactly
    /// the RGB16 cut of the whole frame; one off the grid is left for RGB16.
    #[test]
    fn aligned_crops_cut_planes_like_rgb16() {
        use abner_processor_api::{FramePixels, PixelFormat, VideoFrame};
        let (w, h) = (37usize, 22usize);
        let mut s = 0x2545f4914f6cdd1du64;
        let mut next = move || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s };
        for format in [PixelFormat::Yuv420p8, PixelFormat::Yuv420p10, PixelFormat::Yuv422p10] {
            let (sx, sy) = format.subsampling().unwrap();
            let (pw, ph) = (w.div_ceil(sx), h.div_ceil(sy));
            let plane = |n: usize, next: &mut dyn FnMut() -> u64| -> Vec<u16> {
                (0..n).map(|_| if format.depth() == 8 { 16 + next() as u16 % 220 } else { 64 + next() as u16 % 877 }).collect()
            };
            let p = [plane(w * h, &mut next), plane(pw * ph, &mut next), plane(pw * ph, &mut next)];
            let pixels = if format.depth() == 8 {
                FramePixels::Yuv8(p.map(|p| Arc::new(p.into_iter().map(|v| v as u8).collect())))
            } else {
                FramePixels::Yuv16(p.map(Arc::new))
            };
            let frame = VideoFrame { width: w, height: h, format, pixels, pts: 0, duration: 1, time_base: [1, 24] };
            let rgb = |f: VideoFrame| abner_processing::color::convert(f, PixelFormat::Rgb16).unwrap().into_rgb16().unwrap();
            let full = rgb(frame.clone());
            let (x, y, cw, ch) = (4, 2, 30, 18);
            let cut = crop_planes(frame.clone(), (x as u32, y as u32, cw as u32, ch as u32)).ok().unwrap();
            assert_eq!(cut.format, format);
            let expected: Vec<u16> = (y..y + ch).flat_map(|r| full.pixels[(r * w + x) * 3..(r * w + x + cw) * 3].to_vec()).collect();
            assert_eq!(rgb(cut).pixels, expected, "{format:?}");
            assert!(crop_planes(frame.clone(), (3, 2, 30, 18)).is_err());
            assert!(crop_planes(frame, (4, 2, 29, 18)).is_err());
        }
    }
    #[test]
    fn deep_pixel_formats_are_the_ones_past_eight_bits() {
        for deep in ["yuv420p10le", "yuv422p10le", "yuv444p12le", "p010le", "gbrpf32le", "yuva444p16le", "rgb48le"] {
            assert!(deep_pixel_format(deep), "{deep}");
        }
        for shallow in ["yuv420p", "yuvj420p", "nv12", "rgb24", "rgba", "pal8", "gbrp", "?", ""] {
            assert!(!deep_pixel_format(shallow), "{shallow}");
        }
    }
    /// A 10-bit source exports as HEVC Main 10 with its 10 bits (audit E5);
    /// an untouched 8-bit one stays Main.
    #[test]
    #[cfg(target_os = "macos")]
    fn ten_bit_sources_export_as_hevc_main10() {
        let dir = Dir::new("main10");
        let ffmpeg = |args: &[&str]| assert!(std::process::Command::new("ffmpeg").args(["-y", "-v", "error"]).args(args)
            .current_dir(&dir.0).status().unwrap().success());
        ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24", "-t", "1", "-c:v", "libx265", "-x265-params", "log-level=error:lossless=1",
            "-pix_fmt", "yuv420p10le", "-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709", "deep.mp4"]);
        ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24", "-t", "1", "-c:v", "libx264", "-pix_fmt", "yuv420p", "shallow.mp4"]);
        let registry = abner_processor_api::Registry::default();
        let export = |name: &str| {
            let src = dir.0.join(name);
            let info = crate::probe::probe(&src).unwrap();
            let dest = dir.0.join(format!("out-{name}"));
            pipeline_export_with_inputs(&Default::default(), &info, &dest, &[(0., 1.)], &[], &registry, &[],
                false, Some(40_000), None, &Default::default(), &Mutex::default(), None, None, None, None, |_| Ok(())).unwrap();
            validate_movie(&dest);
            (src, dest)
        };
        let profile = |path: &Path| {
            let out = std::process::Command::new("ffprobe").args(["-v", "error", "-select_streams", "v:0",
                "-show_entries", "stream=profile,pix_fmt", "-of", "csv=p=0"]).arg(path).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let (_, out) = export("shallow.mp4");
        assert_eq!(profile(&out), "Main,yuv420p");
        let (src, out) = export("deep.mp4");
        if !profile(&out).starts_with("Main 10") {
            eprintln!("SKIPPED: no hardware HEVC Main 10 encoder ({})", profile(&out));
            return;
        }
        assert_eq!(profile(&out), "Main 10,yuv420p10le");
        let luma = |path: &Path| {
            let frame = crate::fc::open(path).unwrap()
                .video_frame(filmcraft_media::FrameRequest::full(filmcraft_time::Tick::from_seconds_f64(0.5)))
                .unwrap();
            let filmcraft_frame::PixelData::Yuv16 { planes, bits: 10, .. } = &frame.data else { panic!("not 10-bit") };
            planes[0].clone()
        };
        let (a, b) = (luma(&src), luma(&out));
        let mean = a.iter().zip(b.iter()).map(|(x, y)| (*x as f64 - *y as f64).abs()).sum::<f64>() / a.len() as f64;
        let fine = b.iter().filter(|c| **c % 4 != 0).count() as f64 / b.len() as f64;
        assert!(mean < 6.0, "mean luma error {mean:.2} (10-bit codes)");
        assert!(fine > 0.5, "only {:.0}% of codes use the low two bits", fine * 100.);
    }
}
