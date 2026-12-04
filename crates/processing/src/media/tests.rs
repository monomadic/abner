use super::*;
use abner_processor_api::Frame;
use std::io::Cursor;
use std::time::{SystemTime, UNIX_EPOCH};
struct Work(PathBuf);
impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ten_bit_decode_keeps_precision_below_eight_bit() {
    let f = VideoFrame {
        width: 2,
        height: 2,
        data: PixelData::Yuv16 {
            planes: [
                Arc::new(vec![500, 501, 502, 503]),
                Arc::new(vec![512; 2]),
                Arc::new(vec![512; 2]),
            ],
            chroma: filmcraft_frame::Chroma::C422,
            bits: 10,
            alpha: None,
        },
        color: filmcraft_color::ColorInfo::REC709,
        par: (1, 1),
        pts: Tick::ZERO,
    };
    let rgb = rgb16(&f).unwrap();
    assert!(
        rgb.as_chunks::<3>()
            .0
            .iter()
            .map(|p| p[0])
            .collect::<Vec<_>>()
            .windows(2)
            .all(|p| p[0] != p[1])
    );
    assert!(rgb.iter().any(|v| v % 257 != 0));
}
fn flat_10bit(code: [u16; 3], color: filmcraft_color::ColorInfo) -> VideoFrame {
    VideoFrame {
        width: 2,
        height: 2,
        data: PixelData::Yuv16 {
            planes: [
                Arc::new(vec![code[0]; 4]),
                Arc::new(vec![code[1]]),
                Arc::new(vec![code[2]]),
            ],
            chroma: filmcraft_frame::Chroma::C420,
            bits: 10,
            alpha: None,
        },
        color,
        par: (1, 1),
        pts: Tick::ZERO,
    }
}
#[test]
fn hlg_and_wide_gamut_sources_convert_to_sdr_rec709() {
    use filmcraft_color::{ColorInfo, Matrix, Primaries, Range, Transfer};
    let hlg = ColorInfo {
        matrix: Matrix::Bt2020Ncl,
        transfer: Transfer::Hlg,
        primaries: Primaries::Bt2020,
        range: Range::Limited,
    };
    assert!(processable(&hlg) && processable(&ColorInfo::REC709));
    // Neutral HLG stays neutral, rises monotonically, and peak white maps to SDR white.
    let grey = |y| rgb16(&flat_10bit([y, 512, 512], hlg)).unwrap();
    let (black, mid, white) = (grey(64), grey(502), grey(940));
    for px in [&black, &mid, &white] {
        assert!(px[0].abs_diff(px[1]) <= 2 && px[1].abs_diff(px[2]) <= 2, "{px:?}");
    }
    assert!(black[0] < 64 && white[0] > 65000, "{} {}", black[0], white[0]);
    // HLG 75% signal is HDR reference white (203 cd/m2): bright, but below the SDR peak so
    // highlights above it keep separation.
    let reference = grey(64 + (0.75f32 * 876.) as u16)[0];
    assert!(mid[0] < reference && reference < white[0]);
    assert!((45000..64000).contains(&reference), "{reference}");
    // BT.2020 SDR: neutrals are unchanged against the Rec.709 path apart from the matrix.
    let sdr2020 = ColorInfo {
        transfer: Transfer::Bt709,
        ..hlg
    };
    let a = rgb16(&flat_10bit([502, 512, 512], sdr2020)).unwrap();
    let b = rgb16(&flat_10bit([502, 512, 512], ColorInfo::REC709)).unwrap();
    assert!(a[0].abs_diff(b[0]) <= 16, "{} {}", a[0], b[0]);
    // A saturated BT.2020 colour lands inside Rec.709 without wrapping.
    let red = rgb16(&flat_10bit([300, 400, 900], sdr2020)).unwrap();
    assert!(red[0] > red[1] && red[0] > red[2]);
    // Spaces without a defined conversion still fail explicitly.
    let linear = ColorInfo {
        transfer: Transfer::Linear,
        ..ColorInfo::REC709
    };
    assert!(!processable(&linear) && rgb16(&flat_10bit([502, 512, 512], linear)).is_err());
    let planes = crate::color::from_decoded(&flat_10bit([502, 512, 512], hlg), 0, 1, [1, 30]).unwrap();
    assert_eq!(planes.format, abner_processor_api::PixelFormat::Rgb16);
}
#[test]
fn exact_timebase_conversion_rejects_rounding() {
    assert_eq!(exact_ticks(1001, [1, 30000], 60000).unwrap(), 2002);
    assert!(exact_ticks(1, [1, 3], 1000).is_err());
}
fn fixture(path: &Path) {
    let mut mux = Mp4Writer::new(Cursor::new(Vec::new()), WriterOptions::new(Brand::Mov)).unwrap();
    let mut entry = SampleEntry::prores(FourCc(*b"apch"), 64, 64);
    entry.video.as_mut().unwrap().color = Some(mp4::ColorInfo::Nclc {
        primaries: 1,
        transfer: 1,
        matrix: 1,
    });
    let video = mux.add_track(TrackConfig::new(entry, 30000)).unwrap();
    let audio = mux
        .add_track(TrackConfig::new(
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
    let mut encoder = filmcraft_prores::Encoder::new(filmcraft_prores::Profile::Hq, 64, 64);
    for value in [10000, 30000, 50000] {
        let data = encoder
            .encode(&prores_frame(&vec![value; 64 * 64 * 3], 64, 64).unwrap())
            .unwrap();
        mux.write_sample(
            video,
            WriteSample {
                data: &data,
                duration: 1001,
                composition_offset: 0,
                is_sync: true,
            },
        )
        .unwrap();
    }
    let audio_data: Vec<u8> = (0..4804i16)
        .flat_map(|n| n.wrapping_mul(17).to_le_bytes())
        .collect();
    mux.write_sample(
        audio,
        WriteSample {
            data: &audio_data,
            duration: 4804,
            composition_offset: 0,
            is_sync: true,
        },
    )
    .unwrap();
    fs::write(path, mux.finish().unwrap().into_inner()).unwrap();
}
#[test]
fn native_roundtrip_preserves_audio_timing_and_never_overwrites() {
    let path = std::env::temp_dir().join(format!(
        "processing-test-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&path).unwrap();
    let work = Work(path);
    let input = work.0.join("source.mov");
    fixture(&input);
    let job = Job {
        input,
        output: work.0.join("output.mov"),
        stages: vec![],
        copy_audio: true,
        mask: None,
        memory_bytes: 1024 * 1024,
    };
    let report = run(
        &job,
        &Registry::default(),
        &Cancellation::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    assert_eq!(report.frames, 3);
    assert_eq!(report.audio_tracks, 1);
    let out = mp4::open(Reader::open(&job.output).unwrap()).unwrap();
    assert_eq!(out.tracks[0].timescale, 30000);
    assert!(out.tracks[0].samples.iter().all(|s| s.duration == 1001));
    let bytes = fs::read(&job.output).unwrap();
    assert!(
        run(
            &job,
            &Registry::default(),
            &Cancellation::default(),
            Arc::new(|_| {})
        )
        .is_err()
    );
    assert_eq!(bytes, fs::read(&job.output).unwrap());
    let mut cancelled = job.clone();
    cancelled.output = work.0.join("cancelled.mov");
    let c = Cancellation::default();
    c.cancel();
    assert!(run(&cancelled, &Registry::default(), &c, Arc::new(|_| {})).is_err());
    assert!(!cancelled.output.exists());
}

struct RateFixture;
impl abner_processor_api::Factory for RateFixture {
    fn descriptor(&self) -> abner_processor_api::Descriptor {
        abner_processor_api::Descriptor {
            id: "rate-fixture".into(),
            name: "Rate fixture".into(),
            settings_schema: serde_json::json!({}),
            presets: vec![],
        }
    }
    fn output_rate(&self, _: &serde_json::Value, input: [u32; 2]) -> Result<[u32; 2]> {
        Ok([input[0] * 2, input[1]])
    }
    fn create(
        &self,
        w: usize,
        h: usize,
        settings: &serde_json::Value,
    ) -> Result<Box<dyn abner_processor_api::Session>> {
        Ok(Box::new(RateSession {
            dims: [w, h],
            fail: settings["fail"] == true,
            cancel: Cancellation::default(),
        }))
    }
}
struct RateSession {
    dims: [usize; 2],
    fail: bool,
    cancel: Cancellation,
}
impl abner_processor_api::Session for RateSession {
    fn process(&mut self, mut frame: Frame) -> Result<Vec<Frame>> {
        // Deliberately produce a discontinuity after an encoded frame on failure.
        frame.time_base[1] *= 2;
        frame.pts *= 2;
        let mut second = Frame {
            width: frame.width,
            height: frame.height,
            pixels: frame.pixels.clone(),
            pts: frame.pts,
            duration: frame.duration,
            time_base: frame.time_base,
        };
        second.pts += frame.duration + i64::from(self.fail);
        Ok(vec![frame, second])
    }
    fn finish(&mut self) -> Result<Vec<Frame>> {
        Ok(vec![])
    }
    fn output_dimensions(&self) -> [usize; 2] {
        self.dims
    }
    fn cancellation(&self) -> Cancellation {
        self.cancel.clone()
    }
    fn progress(&self) -> abner_processor_api::Progress {
        abner_processor_api::Progress {
            phase: "fixture".into(),
            completed: 0,
            total: None,
        }
    }
}
#[test]
fn retimed_output_keeps_duration_and_failed_jobs_publish_nothing() {
    let dir = std::env::temp_dir().join(format!(
        "processing-rate-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let work = Work(dir);
    let input = work.0.join("source.mov");
    fixture(&input);
    let mut registry = Registry::default();
    registry.register(Box::new(RateFixture)).unwrap();
    let mut job = Job {
        input,
        output: work.0.join("ok.mov"),
        stages: vec![Stage {
            processor: "rate-fixture".into(),
            settings: serde_json::json!({}),
        }],
        copy_audio: true,
        mask: None,
        memory_bytes: 1024 * 1024,
    };
    let report = run(&job, &registry, &Cancellation::default(), Arc::new(|_| {})).unwrap();
    assert_eq!(report.frames, 6);
    let output = mp4::open(Reader::open(&job.output).unwrap()).unwrap();
    assert_eq!(output.tracks[0].timescale, 60000);
    assert!(output.tracks[0].samples.iter().all(|s| s.duration == 1001));
    job.output = work.0.join("failed.mov");
    job.stages[0].settings = serde_json::json!({"fail": true});
    assert!(
        run(&job, &registry, &Cancellation::default(), Arc::new(|_| {}))
            .unwrap_err()
            .contains("discontinuous")
    );
    assert!(!job.output.exists());
    assert!(!fs::read_dir(&work.0).unwrap().any(|p| {
        p.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".processing-")
    }));
}

struct NativeIdentity([usize; 2]);
impl abner_processor_api::Session for NativeIdentity {
    fn format_pairs(&self) -> Vec<abner_processor_api::FormatPair> {
        vec![abner_processor_api::FormatPair::same(
            abner_processor_api::PixelFormat::Yuv422p10,
        )]
    }
    fn configure_format(&mut self, p: abner_processor_api::FormatPair) -> Result<()> {
        assert_eq!(p, self.format_pairs()[0]);
        Ok(())
    }
    fn process_video(
        &mut self,
        f: abner_processor_api::VideoFrame,
    ) -> Result<Vec<abner_processor_api::VideoFrame>> {
        assert_eq!(f.format, abner_processor_api::PixelFormat::Yuv422p10);
        Ok(vec![f])
    }
    fn finish_video(&mut self) -> Result<Vec<abner_processor_api::VideoFrame>> {
        Ok(vec![])
    }
    fn output_dimensions(&self) -> [usize; 2] {
        self.0
    }
    fn cancellation(&self) -> Cancellation {
        Cancellation::default()
    }
    fn progress(&self) -> abner_processor_api::Progress {
        abner_processor_api::Progress {
            phase: "native".into(),
            completed: 0,
            total: None,
        }
    }
}
struct NativeFactory;
impl abner_processor_api::Factory for NativeFactory {
    fn descriptor(&self) -> abner_processor_api::Descriptor {
        abner_processor_api::Descriptor {
            id: "native".into(),
            name: "Native".into(),
            settings_schema: serde_json::json!({}),
            presets: vec![],
        }
    }
    fn create(
        &self,
        w: usize,
        h: usize,
        _: &serde_json::Value,
    ) -> Result<Box<dyn abner_processor_api::Session>> {
        Ok(Box::new(NativeIdentity([w, h])))
    }
}
#[test]
fn native_yuv_plugin_matches_empty_chain_encoded_packets() {
    let dir = std::env::temp_dir().join(format!(
        "native-yuv-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let work = Work(dir);
    let input = work.0.join("in.mov");
    fixture(&input);
    let mut job = Job {
        input,
        output: work.0.join("identity.mov"),
        stages: vec![],
        copy_audio: true,
        mask: None,
        memory_bytes: 1024 * 1024,
    };
    let mut registry = Registry::default();
    registry.register(Box::new(NativeFactory)).unwrap();
    let c = Cancellation::default();
    run(&job, &registry, &c, Arc::new(|_| {})).unwrap();
    let reference = job.output.clone();
    job.output = work.0.join("native.mov");
    job.stages.push(Stage {
        processor: "native".into(),
        settings: serde_json::json!({}),
    });
    run(&job, &registry, &c, Arc::new(|_| {})).unwrap();
    let a = mp4::open(Reader::open(&reference).unwrap()).unwrap();
    let b = mp4::open(Reader::open(&job.output).unwrap()).unwrap();
    assert_eq!(
        packet_hash(&a, &Reader::open(&reference).unwrap(), 0, &c).unwrap(),
        packet_hash(&b, &Reader::open(&job.output).unwrap(), 0, &c).unwrap()
    );
}

/// Reports every call's four steps through the frame channel.
struct Stepping([usize; 2], Option<abner_processor_api::FrameProgressReporter>);
impl abner_processor_api::Session for Stepping {
    fn format_pairs(&self) -> Vec<abner_processor_api::FormatPair> {
        vec![abner_processor_api::FormatPair::same(
            abner_processor_api::PixelFormat::Yuv422p10,
        )]
    }
    fn configure_format(&mut self, _: abner_processor_api::FormatPair) -> Result<()> {
        Ok(())
    }
    fn set_frame_progress_reporter(&mut self, r: abner_processor_api::FrameProgressReporter) {
        self.1 = Some(r);
    }
    fn process_video(
        &mut self,
        f: abner_processor_api::VideoFrame,
    ) -> Result<Vec<abner_processor_api::VideoFrame>> {
        let report = self.1.as_ref().expect("host hands over the frame reporter");
        for step in 0..=4 {
            report(abner_processor_api::FrameProgress { phase: "step".into(), completed: step, total: 4, frames: 0 });
        }
        Ok(vec![f])
    }
    fn finish_video(&mut self) -> Result<Vec<abner_processor_api::VideoFrame>> {
        Ok(vec![])
    }
    fn output_dimensions(&self) -> [usize; 2] {
        self.0
    }
    fn cancellation(&self) -> Cancellation {
        Cancellation::default()
    }
    fn progress(&self) -> abner_processor_api::Progress {
        abner_processor_api::Progress::default()
    }
}
struct SteppingFactory;
impl abner_processor_api::Factory for SteppingFactory {
    fn descriptor(&self) -> abner_processor_api::Descriptor {
        abner_processor_api::Descriptor {
            id: "stepping".into(),
            name: "Stepping".into(),
            settings_schema: serde_json::json!({}),
            presets: vec![],
        }
    }
    fn create(&self, w: usize, h: usize, _: &serde_json::Value) -> Result<Box<dyn abner_processor_api::Session>> {
        Ok(Box::new(Stepping([w, h], None)))
    }
}
#[test]
fn job_progress_folds_frame_steps_into_the_total() {
    let dir = std::env::temp_dir().join(format!(
        "job-progress-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let work = Work(dir);
    let input = work.0.join("in.mov");
    fixture(&input);
    let job = Job {
        input,
        output: work.0.join("out.mov"),
        stages: vec![Stage { processor: "stepping".into(), settings: serde_json::json!({}) }],
        copy_audio: true,
        mask: None,
        memory_bytes: 1024 * 1024,
    };
    let mut registry = Registry::default();
    registry.register(Box::new(SteppingFactory)).unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let report = run(&job, &registry, &Cancellation::default(),
        Arc::new(move |p: &crate::progress::JobProgress| log.lock().unwrap().push(p.clone()))).unwrap();
    let seen = seen.lock().unwrap();
    let total = report.frames as u64;
    assert!(seen.iter().all(|p| p.frames_total == Some(total)));
    let fractions: Vec<f64> = seen.iter().map(|p| p.fraction.unwrap()).collect();
    assert!(fractions.windows(2).all(|w| w[1] >= w[0]), "total went backwards: {fractions:?}");
    assert_eq!(*fractions.last().unwrap(), 1.0);
    // Mid-frame: the frame bar is live and the total sits between whole frames.
    let mid = seen.iter().find(|p| p.frame.as_ref().is_some_and(|f| f.completed == 2)).unwrap();
    assert_eq!(mid.stage, Some(0));
    assert_eq!(mid.frame_fraction(), Some(0.5));
    assert_eq!(mid.fraction, Some((mid.frames_done as f64 + 0.5) / total as f64));
    // Each call's last step ends with the call: no stale 4/4 on the frame bar.
    assert!(seen.iter().filter(|p| p.frame.is_none()).count() >= total as usize);
    assert!(seen.last().unwrap().frame.is_none());
}

static MASKED_PIXELS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
struct MaskFixture;
struct MaskSession(Cancellation);
impl abner_processor_api::Session for MaskSession {
    fn process(&mut self, _: Frame) -> Result<Vec<Frame>> {
        Err("the mask did not reach the session".into())
    }
    fn process_with_inputs(
        &mut self,
        mut frame: Frame,
        inputs: Vec<abner_processor_api::SpatialInput>,
    ) -> Result<Vec<Frame>> {
        let mask = inputs[0].mask.as_ref().ok_or("no mask")?;
        assert_eq!(inputs[0].region, [0, 0, 64, 64]);
        for (pixel, _) in frame.pixels.as_chunks_mut::<3>().0.iter_mut().zip(mask).filter(|(_, m)| **m > 0) {
            *pixel = [65535; 3];
            MASKED_PIXELS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(vec![frame])
    }
    fn finish(&mut self) -> Result<Vec<Frame>> {
        Ok(vec![])
    }
    fn output_dimensions(&self) -> [usize; 2] {
        [64, 64]
    }
    fn cancellation(&self) -> Cancellation {
        self.0.clone()
    }
    fn progress(&self) -> abner_processor_api::Progress {
        abner_processor_api::Progress { phase: "mask".into(), completed: 0, total: None }
    }
}
impl abner_processor_api::Factory for MaskFixture {
    fn descriptor(&self) -> abner_processor_api::Descriptor {
        abner_processor_api::Descriptor {
            id: "mask-fixture".into(),
            name: "Mask fixture".into(),
            settings_schema: serde_json::json!({}),
            presets: vec![],
        }
    }
    fn spatial_inputs(&self) -> Vec<abner_processor_api::SpatialInputDescriptor> {
        vec![abner_processor_api::SpatialInputDescriptor {
            key: "area".into(),
            title: "Area".into(),
            kind: abner_processor_api::SpatialInputKind::Mask,
            required: true,
        }]
    }
    fn create(&self, _: usize, _: usize, _: &serde_json::Value) -> Result<Box<dyn abner_processor_api::Session>> {
        Ok(Box::new(MaskSession(Cancellation::default())))
    }
}
#[test]
fn a_mask_file_reaches_the_first_stage_on_every_frame() {
    let path = std::env::temp_dir().join(format!(
        "processing-mask-job-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir(&path).unwrap();
    let work = Work(path);
    let input = work.0.join("source.mov");
    fixture(&input);
    let mut selection = vec![0u8; 64 * 64];
    selection[..10].fill(255);
    let mask = work.0.join("mask.png");
    crate::mask::write(&mask, 64, 64, png::ColorType::Grayscale, &selection);
    let mut registry = Registry::default();
    registry.register(Box::new(MaskFixture)).unwrap();
    let mut job = Job {
        input,
        output: work.0.join("output.mov"),
        stages: vec![Stage { processor: "mask-fixture".into(), settings: serde_json::json!({}) }],
        copy_audio: true,
        mask: Some(mask.clone()),
        memory_bytes: 1024 * 1024,
    };
    let quiet = || Arc::new(|_: &crate::progress::JobProgress| {});
    let report = run(&job, &registry, &Cancellation::default(), quiet()).unwrap();
    assert_eq!(report.frames, 3);
    assert_eq!(MASKED_PIXELS.load(std::sync::atomic::Ordering::Relaxed), 3 * 10);
    // A required mask that was not given, or one of the wrong size, stops
    // the job before any output exists.
    job.output = work.0.join("unbound.mov");
    job.mask = None;
    let error = run(&job, &registry, &Cancellation::default(), quiet()).unwrap_err();
    assert_eq!(error, "Configure Area first");
    crate::mask::write(&mask, 2, 2, png::ColorType::Grayscale, &[255; 4]);
    job.mask = Some(mask);
    let error = run(&job, &registry, &Cancellation::default(), quiet()).unwrap_err();
    assert!(error.contains("is 2 × 2; the video is 64 × 64"), "{error}");
    assert!(!job.output.exists());
}
