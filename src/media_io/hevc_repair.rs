//! HEVC boundary pictures use their own parameter sets in hvcC. An untouched
//! sync sample must be independently decodable AND retain its original bytes.
use super::*;
use filmcraft_bitstream::{escape_rbsp, length_prefixed_nals, unescape_rbsp};
use filmcraft_frame::{Chroma, PixelData, VideoFrame};
use filmcraft_hevc::{
    params::{Pps, Sps},
    slice::NalHeader,
};
use filmcraft_platform::videotoolbox_encode::{VtConfig, VtEncoder, VtProfile, VtRate};
use mp4::HevcConfig;

// ue(0) is one bit, ue(15) nine. Adding exactly one byte keeps the slice
// byte_alignment() and the entire CABAC payload unchanged. Only VT-generated
// NALs are rewritten. Never assume an arbitrary source uses ID zero.
const ID: u32 = 15;
fn remap(nal: &[u8]) -> Result<Vec<u8>> {
    let h = NalHeader::parse(nal)?;
    let mut bytes = unescape_rbsp(&nal[2..]);
    ensure!(!bytes.is_empty(), "empty HEVC NAL");
    let kind = (nal[0] >> 1) & 63;
    if matches!(kind, 32 | 33) {
        ensure!(bytes[0] >> 4 == 0, "unexpected repair VPS identifier");
        bytes[0] |= (ID as u8) << 4;
    }
    let (at, count) = match kind {
        32 => (0, 0),
        33 => {
            // 8-bit SPS prefix, then general_profile_tier_level (96 bits).
            ensure!(bytes[0] & 14 == 0, "unexpected VT temporal sublayers");
            (104, 1)
        }
        34 => (0, 2),
        _ if h.is_vcl() => (1 + usize::from(h.is_irap()), 1),
        _ => anyhow::bail!("unexpected repair NAL type {kind}"),
    };
    for j in 0..count {
        let pos = at + 9 * j;
        let i = pos / 8;
        let bit = 0x80u8 >> (pos % 8);
        let b = *bytes.get(i).context("truncated HEVC repair header")?;
        ensure!(
            b & bit != 0,
            "unexpected nonzero VT parameter set identifier"
        );
        // Replace a single one with 000010000.
        let code = (u16::from(b & !(bit | (bit - 1))) << 8)
            | (u16::from(bit) << 4)
            | u16::from(b & (bit - 1));
        bytes.splice(i..=i, code.to_be_bytes());
    }
    let mut result = nal[..2].to_vec();
    result.extend(escape_rbsp(&bytes));
    Ok(result)
}

fn settings(c: &HevcConfig, w: u32, h: u32, fps: f64) -> Result<VtConfig> {
    ensure!(
        c.length_size == 4 && c.chroma_format_idc == 1,
        "requires four-byte length-prefixed 4:2:0 HEVC"
    );
    let profile = match (c.general_profile_idc, c.bit_depth_luma, c.bit_depth_chroma) {
        (1, 8, 8) => VtProfile::HevcMain,
        (2, 10, 10) => VtProfile::HevcMain10,
        _ => anyhow::bail!("requires HEVC Main or Main 10"),
    };
    ensure!(
        w > 0 && h > 0 && w % 2 == 0 && h % 2 == 0 && fps.is_finite() && fps > 0.,
        "unsupported HEVC dimensions or rate"
    );
    // Short repairs favour fidelity over output size. Give complex IDRs headroom
    // even on small clips, with a per-pixel budget independent of source bitrate.
    let target_kbps = (w as f64 * h as f64 * fps * 2.0 / 1000.).clamp(20000., 950000.) as u32;
    Ok(VtConfig {
        width: w,
        height: h,
        timescale: 1_000_000,
        frame_duration: (1e6 / fps).round() as u32,
        keyframe_interval: 600,
        profile,
        rate: VtRate::Vbr {
            target_kbps,
            max_kbps: target_kbps * 2,
        },
    })
}

pub(super) fn validate(c: &HevcConfig, t: &Track, regions: &[crate::smart::Region]) -> Result<()> {
    ensure!(
        !c.vps().is_empty() && !c.sps().is_empty() && !c.pps().is_empty(),
        "missing HEVC parameter sets"
    );
    for n in c.sps() {
        ensure!(n.len() > 2, "invalid SPS");
        let s = Sps::parse(&unescape_rbsp(&n[2..]))?;
        ensure!(
            s.chroma_format_idc == 1
                && s.bit_depth_luma == u32::from(c.bit_depth_luma)
                && s.bit_depth_chroma == s.bit_depth_luma,
            "unsupported HEVC SPS"
        );
        if let Some(v) = s.vui {
            ensure!(
                !v.full_range && !v.field_seq,
                "requires progressive limited-range video"
            )
        }
    }
    schedule(t, regions)?;
    Ok(())
}

// HEVC CRA pictures may be followed in decode order by leading pictures
// presented BEFORE the CRA. They depend on both sides of the splice. Isolate
// those pictures as a short closed sequence before the CRA whenever either
// reference changes. Other groups retain their original packet ordering.
struct Run {
    first: usize,
    end: usize,
    encode: bool,
}
fn schedule(t: &Track, regions: &[crate::smart::Region]) -> Result<Vec<Run>> {
    let samples = &t.samples;
    ensure!(
        samples.first().is_some_and(|s| s.key),
        "HEVC requires an initial sync sample"
    );
    let mut runs = vec![];
    let mut start = 0;
    let mut changed = false;
    while start < samples.len() {
        let end = (start + 1..samples.len())
            .find(|&i| samples[i].key)
            .unwrap_or(samples.len());
        let pts = samples[start].pts;
        let next = samples.get(end).map_or(f64::INFINITY, |s| s.pts);
        let region = regions
            .iter()
            .find(|r| r.start <= pts + 0.0001 && pts < r.end - 0.0001);
        let lead_end = (start + 1..end)
            .find(|&i| samples[i].pts >= pts)
            .unwrap_or(end);
        ensure!(
            samples[lead_end..end]
                .iter()
                .all(|s| s.pts >= pts && s.pts < next),
            "interleaved HEVC dependencies"
        );
        let leading = lead_end > start + 1 && (changed || region.is_some());
        if leading {
            runs.push(Run {
                first: start + 1,
                end: lead_end,
                encode: true,
            });
        }
        let first = if let Some(r) = region {
            (start..end)
                .find(|&i| samples[i].pts >= r.encode_start - 0.0001)
                .context("missing GOP repair picture")?
        } else {
            end
        };
        if start < first {
            if leading {
                runs.push(Run {
                    first: start,
                    end: start + 1,
                    encode: false,
                });
                if lead_end < first {
                    runs.push(Run {
                        first: lead_end,
                        end: first,
                        encode: false,
                    });
                }
            } else {
                runs.push(Run {
                    first: start,
                    end: first,
                    encode: false,
                });
            }
        }
        if first < end {
            runs.push(Run {
                first,
                end,
                encode: true,
            });
        }
        changed = region.is_some();
        start = end;
    }
    Ok(runs)
}

pub(super) struct Repair {
    config: VtConfig,
    sets: HevcConfig,
}
impl Repair {
    pub(super) fn new(c: &mut HevcConfig, w: u32, h: u32, fps: f64) -> Result<Self> {
        let config = settings(c, w, h, fps)?;
        // The muxer needs all parameter sets before the first (possibly copied)
        // packet. A one-picture session also checks actual Main 10 availability.
        let mut vt = VtEncoder::new(config.clone()).map_err(anyhow::Error::msg)?;
        let n = w as usize * h as usize;
        if config.profile.ten_bit() {
            let uv = vec![512; n / 4];
            vt.encode_10(0, &vec![64; n], &uv, &uv)
        } else {
            let uv = vec![128; n / 4];
            vt.encode(0, &vec![16; n], &uv, &uv)
        }
        .map_err(anyhow::Error::msg)?;
        let sets = hevc_record(&vt.parameter_sets().context("missing repair hvcC")?)?;
        ensure!(
            sets.bit_depth_luma == c.bit_depth_luma
                && sets.general_profile_idc == c.general_profile_idc,
            "HEVC repair profile mismatch"
        );
        for kind in [32, 33, 34] {
            let source = sets
                .arrays
                .iter()
                .find(|a| a.nal_type == kind)
                .context("missing repair parameter set")?;
            ensure!(source.nalus.len() == 1, "multiple VT parameter sets");
            let array = c
                .arrays
                .iter_mut()
                .find(|a| a.nal_type == kind)
                .context("missing source parameter set")?;
            // A second edit may reuse our previous sets. Never redefine an
            // identifier referenced by copied samples.
            let generated = remap(&source.nalus[0])?;
            let mut present = false;
            for n in &array.nalus {
                ensure!(n.len() > 2, "truncated HEVC parameter set");
                let id = match kind {
                    32 => u32::from(n[2] >> 4),
                    33 => Sps::parse(&unescape_rbsp(&n[2..]))?.id,
                    34 => Pps::parse(&unescape_rbsp(&n[2..]))?.id,
                    _ => unreachable!(),
                };
                if id == ID {
                    ensure!(n == &generated, "conflicting HEVC parameter set {kind}");
                    present = true;
                }
            }
            if !present {
                array.nalus.push(generated);
            }
        }
        c.general_level_idc = c.general_level_idc.max(sets.general_level_idc);
        c.general_tier_flag |= sets.general_tier_flag;
        Ok(Self { config, sets })
    }
    pub(super) fn write(
        &self,
        t: &Track,
        regions: &[crate::smart::Region],
        mut decode: impl FnMut(f64) -> Result<Arc<VideoFrame>>,
        mut copy: impl FnMut(usize) -> Result<Vec<u8>>,
        mut emit: impl FnMut(usize, &[u8], bool) -> Result<()>,
    ) -> Result<()> {
        for run in schedule(t, regions)? {
            if !run.encode {
                for i in run.first..run.end {
                    emit(i, &copy(i)?, t.samples[i].key)?;
                }
                continue;
            }
            let mut order: Vec<_> = (run.first..run.end)
                .filter(|&i| {
                    !t.samples[run.first].key || t.samples[i].pts >= t.samples[run.first].pts
                })
                .collect();
            order.sort_by(|&a, &b| t.samples[a].pts.total_cmp(&t.samples[b].pts));
            let mut first = 0;
            while first < order.len() {
                let stop = (first + 1..order.len())
                    .find(|&j| {
                        regions
                            .iter()
                            .flat_map(|r| &r.boundaries)
                            .any(|p| (p - t.samples[order[j]].pts).abs() < 0.0001)
                    })
                    .unwrap_or(order.len());
                self.encode(
                    stop - first,
                    |i| decode(t.samples[order[first + i]].pts),
                    |i, data, key| emit(order[first + i], data, key),
                )?;
                first = stop;
            }
        }
        Ok(())
    }

    fn encode(
        &self,
        count: usize,
        mut frame: impl FnMut(usize) -> Result<Arc<VideoFrame>>,
        mut emit: impl FnMut(usize, &[u8], bool) -> Result<()>,
    ) -> Result<()> {
        let mut vt = VtEncoder::new(self.config.clone()).map_err(anyhow::Error::msg)?;
        let mut returned = 0;
        for i in 0..=count {
            let packets = if i == count {
                vt.flush()
            } else {
                let f = frame(i)?;
                ensure!(
                    (f.width, f.height) == (self.config.width, self.config.height),
                    "HEVC repair dimensions changed"
                );
                match (&f.data, self.config.profile.ten_bit()) {
                    (
                        PixelData::Yuv8 {
                            planes: [y, u, v],
                            chroma: Chroma::C420,
                            ..
                        },
                        false,
                    ) => vt.encode(i as u64, y, u, v),
                    (
                        PixelData::Yuv16 {
                            planes: [y, u, v],
                            bits: 10,
                            chroma: Chroma::C420,
                            ..
                        },
                        true,
                    ) => vt.encode_10(i as u64, y, u, v),
                    _ => anyhow::bail!(
                        "decoded HEVC picture does not match source depth and subsampling"
                    ),
                }
            }
            .map_err(anyhow::Error::msg)?;
            if i == 0 {
                ensure!(
                    hevc_record(&vt.parameter_sets().context("missing VT parameter sets")?)?
                        == self.sets,
                    "VT parameter sets changed between repairs"
                )
            }
            let first = returned as usize;
            for (j, p) in vt_samples(&vt, &mut returned, &mut Default::default(), packets)?
                .into_iter()
                .enumerate()
            {
                let mut out = Vec::with_capacity(p.data.len() + 32);
                let mut idr = false;
                for n in length_prefixed_nals(&p.data, 4)? {
                    let h = NalHeader::parse(n)?;
                    if !h.is_vcl() {
                        continue;
                    }
                    idr |= h.is_idr();
                    let data = remap(n)?;
                    out.extend(u32::try_from(data.len())?.to_be_bytes());
                    out.extend(data);
                }
                ensure!(
                    first + j < count && !out.is_empty() && (first + j != 0 || idr),
                    "invalid HEVC repair access unit"
                );
                emit(first + j, &out, idr)?;
            }
        }
        ensure!(returned as usize == count, "missing HEVC repair pictures");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    fn raw(path: &Path, fmt: &str) -> Vec<u8> {
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-xerror", "-i"])
            .arg(path)
            .args([
                "-map",
                "0:v",
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                fmt,
                "-f",
                "rawvideo",
                "-",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }
    fn check(fmt: &str, depth: u32, open: bool) {
        let dir = super::super::tests::Dir::new(fmt);
        let src = dir.0.join("input.mp4");
        let dest = dir.0.join("cut.mp4");
        let (w, h) = if std::env::var_os("ABNER_HEVC_LARGE_TEST").is_some() {
            (1280, 720)
        } else {
            (320, 192)
        };
        let params = format!(
            "pools=2:frame-threads=1:keyint=24:min-keyint=24:scenecut=0:open-gop={}:bframes=3:log-level=error",
            open as u8
        );
        let ok = Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size={w}x{h}:rate=24:duration=5"))
            .args([
                "-pix_fmt",
                fmt,
                "-c:v",
                "libx265",
                "-preset",
                "fast",
                "-x265-params",
                &params,
            ])
            .args([
                "-tag:v",
                "hvc1",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
                "-colorspace",
                "bt709",
            ])
            .arg(&src)
            .status()
            .unwrap();
        assert!(ok.success());
        let keeps = [(0., 1.5), (1.75, 3.5), (3.75, 5.)];
        assert_eq!(indirect_gops(&src, &keeps).unwrap(), 2);
        export(&src, &dest, &keeps, false, &[], None).unwrap();
        let a = Input::open(&src).unwrap();
        let b = Input::open(&dest).unwrap();
        let va = a.video().unwrap();
        let vb = b.video().unwrap();
        let ot = &b.tracks[vb];
        assert_eq!(ot.samples.len(), 108);
        let info = crate::media_metadata::read(&dest).unwrap().info;
        assert_eq!(info.pix_fmt, fmt);
        let decoded = raw(&dest, fmt);
        let reference = raw(&src, fmt);
        let size = w * h * 3 / 2;
        let bytes = if depth == 10 { 2 } else { 1 };
        assert_eq!(decoded.len(), 108 * size * bytes);
        let native = crate::fc::open(&dest).unwrap();
        // Exercise both directions at every original/repair splice and cut.
        for j in [84, 83, 24, 23, 78, 77, 42, 41, 36, 35, 66, 65, 0, 107] {
            let f = native
                .video_frame(filmcraft_media::FrameRequest::full(
                    filmcraft_time::Tick::from_seconds_f64(j as f64 / 24.),
                ))
                .unwrap();
            let actual: Vec<u8> = match &f.data {
                PixelData::Yuv8 { planes, .. } => {
                    planes.iter().flat_map(|p| p.iter().copied()).collect()
                }
                PixelData::Yuv16 {
                    planes, bits: 10, ..
                } => planes
                    .iter()
                    .flat_map(|p| p.iter().flat_map(|x| x.to_le_bytes()))
                    .collect(),
                _ => panic!("unexpected decoded depth"),
            };
            let expected = &decoded[j * size * bytes..(j + 1) * size * bytes];
            assert!(
                actual == expected,
                "native seek at frame {j} differs from FFmpeg, sizes {} vs {}",
                actual.len(),
                expected.len()
            );
        }
        let mut scores = vec![];
        let mut exact = 0;
        let mut sorted = ot.samples.iter().map(|s| s.pts).collect::<Vec<_>>();
        sorted.sort_by(f64::total_cmp);
        for (j, i) in (0..36).chain(42..84).chain(90..120).enumerate() {
            assert!(
                (sorted[j] - j as f64 / 24.).abs() < 0.0001,
                "pts {j}: {}",
                sorted[j]
            );
            let orig = &reference[i * size * bytes..(i + 1) * size * bytes];
            let copied = &decoded[j * size * bytes..(j + 1) * size * bytes];
            let packet = |t: &Track, index: usize| {
                t.samples
                    .iter()
                    .position(|s| (s.pts - index as f64 / 24.).abs() < 0.0001)
                    .unwrap()
            };
            let pos = packet(&a.tracks[va], i);
            let leading = a.tracks[va].samples[..pos]
                .iter()
                .any(|s| s.key && s.pts > i as f64 / 24. + 0.0001);
            if matches!(i / 24, 0 | 2 | 4) && !leading {
                assert!(
                    a.data(va, pos).unwrap() == b.data(vb, packet(ot, j)).unwrap(),
                    "packet {i}"
                );
                assert!(orig == copied, "decoded frame {i}");
                exact += 1;
            } else {
                let value = |s: &[u8]| {
                    if bytes == 1 {
                        s[0] as f64
                    } else {
                        u16::from_le_bytes([s[0], s[1]]) as f64
                    }
                };
                let mse = orig
                    .chunks_exact(bytes)
                    .zip(copied.chunks_exact(bytes))
                    .map(|(x, y)| (value(x) - value(y)).powi(2))
                    .sum::<f64>()
                    / size as f64;
                let score = 10. * ((((1u32 << depth) - 1) as f64).powi(2) / mse).log10();
                assert!(score > 35., "frame {i} → {j}: {score} dB");
                scores.push(score);
            }
        }
        eprintln!(
            "{fmt} open={open}: {exact} identical packets and frames, {} repaired frames, min {:.2}, mean {:.2} dB",
            scores.len(),
            scores.iter().copied().fold(f64::INFINITY, f64::min),
            scores.iter().sum::<f64>() / scores.len() as f64
        );
        if open {
            assert!((60..72).contains(&exact))
        } else {
            assert_eq!(exact, 72)
        }
        let again = dir.0.join("second.mp4");
        let shorter = [(0., 1.25), (1.375, 4.5)];
        assert_eq!(indirect_gops(&dest, &shorter).unwrap(), 1);
        export(&dest, &again, &shorter, false, &[], None).unwrap();
        assert_eq!(raw(&again, fmt).len(), 105 * size * bytes);
        let mkv = dir.0.join("cut.mkv");
        export(&src, &mkv, &keeps, false, &[], None).unwrap();
        assert!(raw(&mkv, fmt) == decoded, "MKV roundtrip");
    }
    #[test]
    fn hevc_indirect_main() {
        check("yuv420p", 8, false)
    }
    #[test]
    fn hevc_indirect_open() {
        check("yuv420p10le", 10, true)
    }
    #[test]
    fn hevc_indirect_main10() {
        check("yuv420p10le", 10, false)
    }
}
