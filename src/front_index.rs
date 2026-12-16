//! Index and metadata at the front of every file Abner writes (CLAUDE.md, "Container layout").
//!
//! The muxers reserve room ahead of the media: MP4/MOV a `free` box after `ftyp`
//! (`WriterOptions::reserve_moov`), Matroska a Void after `Tracks` (`MuxOptions::reserve_bytes`).
//! Here: how much to reserve, seating the `moov` in that room once the post-passes that rebuild
//! it are done, and placing Matroska elements in the room left after the Cues.

use anyhow::{Context, Result, ensure};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Fixed room for tags, chapters and edits made later, on top of the index itself.
const EDIT_ROOM: u64 = 64 * 1024;

/// Bytes to reserve for an MP4/MOV `moov`: [`EDIT_ROOM`] plus 16 bytes a sample, for
/// `seconds` of tracks with these sample rates (samples per second). A 10-minute H.264/AAC
/// export measured 3.9 bytes a sample (2026-12-16); B-frames (`ctts`) and finer chunking add
/// to that, so 16 leaves room. Too little costs a rewrite at the end (`seat_moov`).
pub(crate) fn moov_reserve(seconds: f64, sample_rates: &[f64]) -> u64 {
    let samples: f64 = sample_rates.iter().filter(|r| r.is_finite() && **r > 0.).map(|r| r * seconds.max(0.)).sum();
    moov_reserve_samples(samples.ceil() as u64)
}
/// [`moov_reserve`] for a known sample count.
pub(crate) fn moov_reserve_samples(samples: u64) -> u64 {
    EDIT_ROOM + samples.saturating_mul(16)
}

/// Bytes to reserve after a Matroska file's `Tracks`: [`EDIT_ROOM`] plus 24 bytes a cue point
/// (one per video keyframe: every frame for all-intra video, else one per half second).
pub(crate) fn mkv_reserve(seconds: f64, fps: f64, intra: bool) -> u64 {
    let seconds = seconds.max(0.);
    let points = if intra && fps.is_finite() && fps > 0. { seconds * fps } else { seconds * 2. };
    mkv_reserve_points(points.ceil() as u64)
}
/// [`mkv_reserve`] for a known number of cue points.
pub(crate) fn mkv_reserve_points(points: u64) -> u64 {
    EDIT_ROOM + (points + 1).saturating_mul(24)
}

/// Top-level boxes of an MP4/MOV file: (type, offset, size).
fn top_boxes(file: &mut std::fs::File) -> Result<Vec<([u8; 4], u64, u64)>> {
    let len = file.seek(SeekFrom::End(0))?;
    let mut at = 0;
    let mut out = Vec::new();
    while at + 8 <= len {
        let mut head = [0u8; 16];
        file.seek(SeekFrom::Start(at))?;
        let n = (len - at).min(16) as usize;
        file.read_exact(&mut head[..n])?;
        let mut size = u32::from_be_bytes(head[..4].try_into()?) as u64;
        if size == 1 {
            ensure!(n == 16, "truncated MP4 box");
            size = u64::from_be_bytes(head[8..16].try_into()?);
        } else if size == 0 {
            size = len - at;
        }
        ensure!(size >= 8 && at + size <= len, "malformed MP4 box at {at}");
        out.push((head[4..8].try_into()?, at, size));
        at += size;
    }
    Ok(out)
}

/// A `free` box of exactly `size` bytes (at least 8).
fn free_box(size: u64) -> Result<Vec<u8>> {
    ensure!((8..=u32::MAX as u64).contains(&size), "free box size {size}");
    let mut b = (size as u32).to_be_bytes().to_vec();
    b.extend(b"free");
    b.resize(size as usize, 0);
    Ok(b)
}

/// Make sure the `moov` of a finished MP4/MOV sits before its media, with padding after it.
///
/// A `moov` already ahead of the first `mdat` stays. One after the media moves into the
/// padding boxes (`free`/`skip`/`wide`) that follow `ftyp` when it fits there, which moves no
/// media and changes no offset. Otherwise the media is shifted forward to make room (the
/// fallback the reserve exists to avoid), its chunk offsets patched, and [`EDIT_ROOM`] of
/// padding left after the `moov`.
pub(crate) fn seat_moov(path: &Path) -> Result<()> {
    let mut file = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let boxes = top_boxes(&mut file)?;
    let moov = boxes.iter().position(|b| &b.0 == b"moov").context("no moov")?;
    let mdat = boxes.iter().position(|b| &b.0 == b"mdat").context("no mdat")?;
    if moov < mdat {
        return Ok(());
    }
    ensure!(moov == boxes.len() - 1, "the moov is neither before the media nor last in the file");
    let (_, moov_at, moov_len) = boxes[moov];
    let mut body = vec![0; usize::try_from(moov_len)?];
    file.seek(SeekFrom::Start(moov_at))?;
    file.read_exact(&mut body)?;
    // The padding run after `ftyp` (or at the start of a MOV without one).
    let first = usize::from(boxes.first().is_some_and(|b| &b.0 == b"ftyp"));
    let start = boxes.get(first).map_or(0, |b| b.1);
    let pad = boxes[first..].iter().take_while(|b| matches!(&b.0, b"free" | b"skip" | b"wide")).map(|b| b.2).sum::<u64>();
    if moov_len == pad || moov_len + 8 <= pad {
        let mut out = body;
        if pad > moov_len {
            out.extend(free_box(pad - moov_len)?);
        }
        file.seek(SeekFrom::Start(start))?;
        file.write_all(&out)?;
        file.set_len(moov_at)?;
        return Ok(());
    }
    log::warn!("{}: the moov ({moov_len} bytes) outgrew its reserve ({pad}); moving the media to seat it", path.display());
    // Shift everything from the end of the padding to the moov forward by `delta`.
    let mut force_co64 = false;
    let (moved, delta) = loop {
        let guess = shift_chunk_offsets(&body, 0, force_co64)?.len() as u64 + EDIT_ROOM;
        let delta = guess.saturating_sub(pad);
        let moved = shift_chunk_offsets(&body, delta, force_co64)?;
        if moved.len() as u64 + EDIT_ROOM == guess {
            break (moved, delta);
        }
        force_co64 = true;
    };
    let (from, to) = (start + pad, moov_at);
    let mut buf = vec![0u8; 1 << 20];
    let mut cur = to;
    while cur > from {
        let n = (cur - from).min(buf.len() as u64) as usize;
        cur -= n as u64;
        file.seek(SeekFrom::Start(cur))?;
        file.read_exact(&mut buf[..n])?;
        file.seek(SeekFrom::Start(cur + delta))?;
        file.write_all(&buf[..n])?;
    }
    let mut out = moved;
    out.extend(free_box(EDIT_ROOM)?);
    ensure!(out.len() as u64 == pad + delta, "moov seat size mismatch");
    file.seek(SeekFrom::Start(start))?;
    file.write_all(&out)?;
    file.set_len(to + delta)?;
    Ok(())
}

/// `moov` (a whole box) with every `stco`/`co64` offset moved by `delta`. An `stco` whose
/// offsets would pass 32 bits, or every one with `force_co64`, becomes a `co64`.
fn shift_chunk_offsets(moov: &[u8], delta: u64, force_co64: bool) -> Result<Vec<u8>> {
    fn walk(data: &[u8], delta: u64, force: bool) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(data.len());
        let mut at = 0;
        while at < data.len() {
            ensure!(data.len() - at >= 8, "truncated MP4 box");
            let size = u32::from_be_bytes(data[at..at + 4].try_into()?) as usize;
            ensure!(size >= 8 && at + size <= data.len(), "unsupported MP4 box size in moov");
            let kind: [u8; 4] = data[at + 4..at + 8].try_into()?;
            let body = &data[at + 8..at + size];
            match &kind {
                b"trak" | b"mdia" | b"minf" | b"stbl" => {
                    out.extend(super_box(&kind, &walk(body, delta, force)?)?);
                }
                b"stco" | b"co64" => {
                    let wide = &kind == b"co64";
                    ensure!(body.len() >= 8, "truncated {}", String::from_utf8_lossy(&kind));
                    let n = u32::from_be_bytes(body[4..8].try_into()?) as usize;
                    let w = if wide { 8 } else { 4 };
                    ensure!(body.len() >= 8 + n * w, "truncated chunk offsets");
                    let offsets: Vec<u64> = (0..n)
                        .map(|i| {
                            let e = &body[8 + i * w..8 + (i + 1) * w];
                            let v = if wide { u64::from_be_bytes(e.try_into().unwrap_or_default()) } else { u32::from_be_bytes(e.try_into().unwrap_or_default()) as u64 };
                            v + delta
                        })
                        .collect();
                    let co64 = wide || force || offsets.iter().any(|&o| o > u32::MAX as u64);
                    let mut b = body[..4].to_vec();
                    b.extend((n as u32).to_be_bytes());
                    for o in offsets {
                        if co64 { b.extend(o.to_be_bytes()) } else { b.extend((o as u32).to_be_bytes()) }
                    }
                    out.extend(super_box(if co64 { b"co64" } else { b"stco" }, &b)?);
                }
                _ => out.extend(&data[at..at + size]),
            }
            at += size;
        }
        Ok(out)
    }
    fn super_box(kind: &[u8; 4], body: &[u8]) -> Result<Vec<u8>> {
        ensure!(body.len() + 8 <= u32::MAX as usize, "moov box too large");
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend(kind);
        b.extend(body);
        Ok(b)
    }
    ensure!(moov.len() >= 8 && &moov[4..8] == b"moov", "not a moov");
    super_box(b"moov", &walk(&moov[8..], delta, force_co64)?)
}

/// Write the Matroska element `bytes` (whole: ID, size, data) into the largest Void between
/// `Tracks` and the first Cluster, if it fits (exactly, or with room for a Void after it).
/// `data_start` is the Segment's data offset. Returns where it went.
pub(crate) fn mkv_place_front(file: &mut std::fs::File, data_start: u64, bytes: &[u8]) -> Result<Option<u64>> {
    use filmcraft_matroska::{ebml, element_ids as id};
    let len = file.seek(SeekFrom::End(0))?;
    let mut at = data_start;
    let mut best: Option<(u64, u64)> = None;
    let mut after_tracks = false;
    while at + 2 <= len {
        let mut head = [0u8; 12];
        let n = (len - at).min(12) as usize;
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut head[..n])?;
        let Some((eid, il)) = ebml::read_id(&head[..n]) else { break };
        let Some((size, sl)) = ebml::read_size(&head[il..n]) else { break };
        let Some(size) = size.known() else { break };
        if eid == id::CLUSTER {
            break;
        }
        let total = (il + sl) as u64 + size;
        if eid == id::TRACKS {
            after_tracks = true;
        } else if eid == id::VOID && after_tracks && best.is_none_or(|b| total > b.1) {
            best = Some((at, total));
        }
        at += total;
    }
    let Some((void_at, room)) = best else { return Ok(None) };
    let need = bytes.len() as u64;
    if !(need == room || need + 2 <= room) {
        return Ok(None);
    }
    let mut out = bytes.to_vec();
    let rest = room - need;
    if rest > 0 {
        out.extend(void_of(rest)?);
    }
    file.seek(SeekFrom::Start(void_at))?;
    file.write_all(&out)?;
    Ok(Some(void_at))
}

/// A Matroska Void element exactly `total` bytes long (at least 2).
fn void_of(total: u64) -> Result<Vec<u8>> {
    let sw = (1..=8u64)
        .find(|&sw| total > sw && total - 1 - sw < (1u64 << (7 * sw)) - 1)
        .context("Void size")?;
    let mut b = vec![0xEC];
    filmcraft_matroska::ebml::write_size(&mut b, total - 1 - sw, sw as usize);
    b.resize(usize::try_from(total)?, 0);
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_scale_with_the_media() {
        // An hour of 60 fps video with AAC beside it: a few MB, against a file of tens of GB.
        let hour = moov_reserve(3600., &[60., 48000. / 1024.]);
        assert!((3_000_000..8_000_000).contains(&hour), "{hour}");
        assert_eq!(moov_reserve(0., &[30.]), EDIT_ROOM);
        assert!(mkv_reserve(3600., 30., false) < 300_000);
        assert!(mkv_reserve(3600., 30., true) > 2_500_000);
    }

    /// A movie of `n` 50-byte samples whose writer reserved `reserve` bytes for its `moov`.
    fn movie(path: &Path, reserve: u64, n: usize) {
        use filmcraft_isobmff::{self as mp4, SampleEntry};
        let mut opts = mp4::WriterOptions::new(mp4::Brand::Mov);
        opts.reserve_moov = reserve;
        let mut w = mp4::Mp4Writer::new(std::fs::File::create(path).unwrap(), opts).unwrap();
        let entry = SampleEntry::avc(mp4::AvcConfig::new(vec![vec![0x67, 0x42, 0, 0x1E]], vec![vec![0x68, 0xCE]], 4), 64, 48);
        let v = w.add_track(mp4::TrackConfig::new(entry, 12800)).unwrap();
        for i in 0..n {
            w.write_sample(v, mp4::WriteSample { data: &[i as u8; 50], duration: 512, composition_offset: 0, is_sync: i % 5 == 0 }).unwrap();
        }
        w.finish().unwrap();
    }

    fn kinds(path: &Path) -> Vec<String> {
        let mut file = std::fs::File::open(path).unwrap();
        top_boxes(&mut file).unwrap().iter().map(|b| String::from_utf8_lossy(&b.0).into_owned()).collect()
    }

    fn samples_intact(path: &Path, n: usize) {
        let bytes = std::fs::read(path).unwrap();
        let f = filmcraft_isobmff::open(bytes.as_slice()).unwrap();
        assert_eq!(f.tracks[0].samples.len(), n);
        for i in 0..n {
            assert_eq!(f.read_sample(bytes.as_slice(), 0, i).unwrap(), vec![i as u8; 50]);
        }
        moover::verify::validate_output(path).unwrap();
    }

    #[test]
    fn a_moov_after_the_media_moves_into_the_reserve() {
        let dir = std::env::temp_dir().join(format!("abner-seat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fits.mov");
        movie(&path, 4096, 40);
        // As a post-pass leaves it: the moov rebuilt after the media.
        std::fs::write(&path, {
            let bytes = std::fs::read(&path).unwrap();
            let mut file = std::fs::File::open(&path).unwrap();
            let boxes = top_boxes(&mut file).unwrap();
            let (_, at, len) = boxes[1];
            assert_eq!(&boxes[1].0, b"moov");
            let mut out = bytes[..at as usize].to_vec();
            out.extend(free_box(len).unwrap());
            out.extend(&bytes[(at + len) as usize..]);
            out.extend(&bytes[at as usize..(at + len) as usize]);
            out
        }).unwrap();
        assert_eq!(kinds(&path).last().unwrap(), "moov");
        let size = std::fs::metadata(&path).unwrap().len();
        seat_moov(&path).unwrap();
        assert_eq!(&kinds(&path)[..3], ["ftyp", "moov", "free"]);
        assert!(std::fs::metadata(&path).unwrap().len() < size, "the old moov is gone from the end");
        samples_intact(&path, 40);
        // Already in front: left alone.
        let before = std::fs::read(&path).unwrap();
        seat_moov(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_moov_too_big_for_the_reserve_moves_the_media() {
        let dir = std::env::temp_dir().join(format!("abner-seat-big-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.mov");
        movie(&path, 64, 300);
        assert_eq!(kinds(&path).last().unwrap(), "moov");
        seat_moov(&path).unwrap();
        let k = kinds(&path);
        assert_eq!(&k[..3], ["ftyp", "moov", "free"], "{k:?}");
        samples_intact(&path, 300);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn voids_are_exact() {
        for total in [2u64, 3, 127, 128, 129, 200, 70_000, 5_000_000] {
            let v = void_of(total).unwrap();
            assert_eq!(v.len() as u64, total);
            let (size, sl) = filmcraft_matroska::ebml::read_size(&v[1..]).unwrap();
            assert_eq!(1 + sl as u64 + size.known().unwrap(), total);
        }
    }
}
