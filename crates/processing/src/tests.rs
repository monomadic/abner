use super::*;
use abner_processor_api::{Descriptor, Factory, Progress};
struct Buffered {
    pending: Option<Frame>,
    cancel: Cancellation,
    delta: u16,
}
impl Session for Buffered {
    fn process(&mut self, mut f: Frame) -> Result<Vec<Frame>> {
        self.cancel.check()?;
        for p in &mut f.pixels {
            *p += self.delta;
        }
        Ok(self.pending.replace(f).into_iter().collect())
    }
    fn finish(&mut self) -> Result<Vec<Frame>> {
        Ok(self.pending.take().into_iter().collect())
    }
    fn output_dimensions(&self) -> [usize; 2] {
        [2, 2]
    }
    fn cancellation(&self) -> Cancellation {
        self.cancel.clone()
    }
    fn progress(&self) -> Progress {
        Progress {
            phase: "fixture".into(),
            completed: 0,
            total: None,
        }
    }
}
fn frame(pts: i64) -> Frame {
    Frame {
        width: 2,
        height: 2,
        pixels: vec![100; 12],
        pts,
        duration: 1,
        time_base: [1, 24],
    }
}
#[test]
fn buffered_chain_drains_in_order_and_preserves_low_bits() {
    let cancel = Cancellation::default();
    let mut sessions: Vec<Box<dyn Session>> = (1..=2)
        .map(|delta| {
            Box::new(Buffered {
                pending: None,
                cancel: cancel.clone(),
                delta,
            }) as Box<dyn Session>
        })
        .collect();
    let mut out = vec![];
    for i in 0..3 {
        out.extend(process_chain(&mut sessions, 0, vec![frame(i)], &cancel, 1024).unwrap());
    }
    for i in 0..sessions.len() {
        out.extend(finish_stage(&mut sessions, i, &cancel, 1024).unwrap());
    }
    assert_eq!(out.iter().map(|f| f.pts).collect::<Vec<_>>(), [0, 1, 2]);
    assert!(out.iter().all(|f| f.pixels == vec![103; 12]));
}
#[test]
fn cancelled_and_oversized_batches_are_rejected_even_for_empty_chains() {
    let c = Cancellation::default();
    assert!(process_chain(&mut [], 0, vec![frame(0)], &c, 23).is_err());
    assert!(process_chain(&mut [], 1, vec![], &c, 1024).is_err());
    c.cancel();
    assert!(process_chain(&mut [], 0, vec![frame(0)], &c, 1024).is_err());
}
struct Fixture;
impl Factory for Fixture {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: "fixture".into(),
            name: "fixture".into(),
            settings_schema: serde_json::json!({}),
            presets: vec![],
        }
    }
    fn create(&self, _: usize, _: usize, _: &serde_json::Value) -> Result<Box<dyn Session>> {
        Ok(Box::new(Buffered {
            pending: None,
            cancel: Cancellation::default(),
            delta: 1,
        }))
    }
}
#[test]
fn chain_is_terminal_after_finish_or_failure() {
    let mut registry = Registry::default();
    registry.register(Box::new(Fixture)).unwrap();
    let stages = [Stage {
        processor: "fixture".into(),
        settings: serde_json::json!({}),
    }];
    let mut c = Chain::new(&registry, &stages, 2, 2, 1024, Cancellation::default()).unwrap();
    c.process(frame(0)).unwrap();
    let mut out = vec![];
    c.finish(|f| {
        out.extend(f);
        Ok(())
    })
    .unwrap();
    assert_eq!(out.len(), 1);
    assert!(c.finish(|_| Ok(())).is_err());
    assert!(c.process(frame(1)).is_err());
    let mut c = Chain::new(&registry, &stages, 2, 2, 1024, Cancellation::default()).unwrap();
    let mut bad = frame(0);
    bad.pixels.pop();
    assert!(c.process(bad).is_err());
    assert!(c.process(frame(1)).is_err());
}

#[test]
fn job_cancel_reaches_a_session_inside_its_call() {
    // A stage whose call runs until its own token is raised, as a slow model that
    // checks between steps does: the job's cancel must reach it mid-call.
    struct Slow(Cancellation);
    impl Session for Slow {
        fn process(&mut self, _: Frame) -> Result<Vec<Frame>> {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                self.0.check()?;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err("never cancelled".into())
        }
        fn output_dimensions(&self) -> [usize; 2] { [2, 2] }
        fn cancellation(&self) -> Cancellation { self.0.clone() }
        fn progress(&self) -> Progress { Progress::default() }
    }
    struct SlowFactory;
    impl Factory for SlowFactory {
        fn descriptor(&self) -> Descriptor {
            Descriptor { id: "slow".into(), name: "slow".into(), settings_schema: serde_json::json!({}), presets: vec![] }
        }
        fn create(&self, _: usize, _: usize, _: &serde_json::Value) -> Result<Box<dyn Session>> {
            Ok(Box::new(Slow(Cancellation::default())))
        }
    }
    let mut registry = Registry::default();
    registry.register(Box::new(SlowFactory)).unwrap();
    let stages = [Stage { processor: "slow".into(), settings: serde_json::json!({}) }];
    let job = Cancellation::default();
    let mut c = Chain::new(&registry, &stages, 2, 2, 1024, job.clone()).unwrap();
    let raise = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        job.cancel();
    });
    let started = std::time::Instant::now();
    let err = c.process(frame(0)).err().unwrap();
    raise.join().unwrap();
    assert_eq!(err, "processor cancelled");
    assert!(started.elapsed() < std::time::Duration::from_secs(1), "{:?}", started.elapsed());
}

#[test]
fn references_follow_the_original_timeline_and_expire_with_the_job() {
    use abner_processor_api::SourceLookup;
    struct Reader(Option<SourceLookup>);
    impl Session for Reader {
        fn set_source_lookup(&mut self, lookup: SourceLookup) -> bool { self.0 = Some(lookup); true }
        fn output_dimensions(&self) -> [usize;2] { [2,2] }
        fn cancellation(&self) -> Cancellation { Cancellation::default() }
        fn progress(&self) -> Progress { Progress::default() }
    }
    let mut refs = source_reference::SourceReferences::default();
    let mut reader = Reader(None);
    refs.attach(&mut reader);
    let lookup = reader.0.unwrap();
    for n in 0..3 { let mut f = frame(n); f.pixels.fill(n as u16); refs.capture_rgb(&f,72).unwrap(); }
    assert!(refs.capture_rgb(&frame(3),72).is_err());
    assert_eq!(lookup(1,[1,48]).unwrap().pixels[0],0);
    assert_eq!(lookup(2,[1,48]).unwrap().pixels[0],1);
    refs.capture_rgb(&frame(3),72).unwrap();
    assert!(lookup(5,[1,24]).is_err());
    drop(refs);
    assert!(lookup(3,[1,24]).is_err());
}

#[test]
fn a_chain_drains_what_a_stage_held_back() {
    /// Returns one frame a call, whatever it has finished.
    struct Held(std::collections::VecDeque<Frame>, Vec<Frame>);
    impl Session for Held {
        fn process(&mut self, f: Frame) -> Result<Vec<Frame>> {
            self.1.push(f);
            if self.1.len() == 3 {
                self.0.extend(self.1.drain(..));
            }
            self.drain()
        }
        fn finish(&mut self) -> Result<Vec<Frame>> {
            self.0.extend(self.1.drain(..));
            self.drain()
        }
        fn drain(&mut self) -> Result<Vec<Frame>> {
            Ok(self.0.pop_front().into_iter().collect())
        }
        fn output_dimensions(&self) -> [usize; 2] { [2, 2] }
        fn cancellation(&self) -> Cancellation { Cancellation::default() }
        fn progress(&self) -> Progress { Progress::default() }
    }
    struct Make;
    impl Factory for Make {
        fn descriptor(&self) -> Descriptor {
            Descriptor { id: "held".into(), name: "held".into(), settings_schema: serde_json::json!({}), presets: vec![] }
        }
        fn create(&self, _: usize, _: usize, _: &serde_json::Value) -> Result<Box<dyn Session>> {
            Ok(Box::new(Held(Default::default(), vec![])))
        }
    }
    let mut registry = Registry::default();
    registry.register(Box::new(Make)).unwrap();
    let stages = [Stage { processor: "held".into(), settings: serde_json::json!({}) }];
    // One 2x2 RGB16 frame is 24 bytes: a three-frame chunk never fits at once.
    let mut c = Chain::new(&registry, &stages, 2, 2, 24, Cancellation::default()).unwrap();
    let mut out = vec![];
    let mut take = |f: Vec<Frame>| {
        out.extend(f.into_iter().map(|f| f.pts));
        Ok(())
    };
    for i in 0..5 {
        take(c.process(frame(i)).unwrap()).unwrap();
        c.drain(&mut take).unwrap();
    }
    c.finish(&mut take).unwrap();
    assert_eq!(out, [0, 1, 2, 3, 4]);
}
