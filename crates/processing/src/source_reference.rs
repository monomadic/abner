//! Original RGB frames retained only for processors that request a reference.
use abner_processor_api::{Frame, PixelFormat, Result, Session, VideoFrame};
use std::{cell::RefCell, collections::VecDeque, rc::Rc, sync::Arc};

#[derive(Default)]
pub struct SourceReferences {
    readers: Vec<Rc<RefCell<VecDeque<Arc<Frame>>>>>,
}

impl SourceReferences {
    pub fn attach(&mut self, session: &mut dyn Session) {
        let queue = Rc::new(RefCell::new(VecDeque::<Arc<Frame>>::new()));
        let reader = Rc::downgrade(&queue);
        let lookup = Rc::new(move |pts: i64, base: [u32; 2]| {
            if base.contains(&0) {
                return Err("Invalid source reference time base".into());
            }
            let reader = reader.upgrade().ok_or("Source reference job has ended")?;
            let mut frames = reader.borrow_mut();
            let offset = |f: &Frame| {
                let source_unit = i128::from(f.time_base[0]) * i128::from(base[1]);
                let offset = i128::from(pts) * i128::from(base[0]) * i128::from(f.time_base[1])
                    - i128::from(f.pts) * source_unit;
                (offset, i128::from(f.duration) * source_unit)
            };
            while frames.get(1).is_some_and(|next| offset(next).0 >= 0) {
                frames.pop_front();
            }
            frames
                .front()
                .filter(|f| {
                    let (delta, duration) = offset(f);
                    (0..duration).contains(&delta)
                })
                .cloned()
                .ok_or_else(|| "No original frame covers the processor timestamp".into())
        });
        if session.set_source_lookup(lookup) {
            self.readers.push(queue);
        }
    }

    fn store(&self, frame: Frame, budget: usize) -> Result<()> {
        frame.validate()?;
        let frame = Arc::new(frame);
        // All queues share the same pixels and hold suffixes of the source sequence.
        for reader in &self.readers {
            let held: usize = reader.borrow().iter().map(|f| f.pixels.len() * 2).sum();
            if held.saturating_add(frame.pixels.len() * 2) > budget {
                return Err("Source reference frames exceed the processor memory budget".into());
            }
        }
        for reader in &self.readers {
            reader.borrow_mut().push_back(frame.clone());
        }
        Ok(())
    }

    pub fn capture_video(&self, frame: &VideoFrame, budget: usize) -> Result<()> {
        if self.readers.is_empty() {
            return Ok(());
        }
        self.store(
            crate::color::convert(frame.clone(), PixelFormat::Rgb16)?.into_rgb16()?,
            budget,
        )
    }
    pub fn capture_rgb(&self, frame: &Frame, budget: usize) -> Result<()> {
        if self.readers.is_empty() {
            return Ok(());
        }
        self.store(frame.clone(), budget)
    }
}
