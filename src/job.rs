//! One type for background work: a worker thread that sends one result.
//!
//! `Job::spawn` runs a closure on its own thread, sends what it returns and then
//! calls the wake function. `poll` (or `take`, for an `Option<Job<T>>` slot)
//! reads the result without blocking. Dropping a `Job` raises its `Cancel`
//! flag; a worker that never reads the flag still runs to the end.
//! `Stream` is the same for a worker that sends many messages.
//! See docs/REWRITE-NOTES.md §5.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{Receiver, Sender, TryRecvError, channel},
};

use crate::player::Notify;

/// A raised flag a worker may poll. Raising it never forces anything:
/// a worker that does not read it runs to the end.
#[derive(Clone, Default)]
pub(crate) struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub(crate) fn raise(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    #[allow(dead_code)] // no worker reads its flag yet
    pub(crate) fn raised(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// For APIs that take `&AtomicBool`.
    #[allow(dead_code)] // no worker reads its flag yet
    pub(crate) fn flag(&self) -> &AtomicBool {
        &self.0
    }
}

pub(crate) enum Poll<T> {
    Pending,
    Ready(T),
    /// The worker ended without sending: it panicked or returned early.
    Gone,
}

pub(crate) struct Job<T> {
    rx: Receiver<T>,
    cancel: Cancel,
}

/// Owns the worker's sender. Dropped when the worker returns or unwinds, so the
/// sender is gone (a later `poll` sees `Gone` if nothing was sent) before the
/// one wake.
struct Done<T> {
    tx: Option<Sender<T>>,
    wake: Notify,
}

impl<T> Drop for Done<T> {
    fn drop(&mut self) {
        drop(self.tx.take());
        (self.wake)();
    }
}

impl<T: Send + 'static> Job<T> {
    /// Run `f` on a new thread. When it returns, send the value and call `wake`.
    pub(crate) fn spawn(wake: &Notify, f: impl FnOnce(&Cancel) -> T + Send + 'static) -> Job<T> {
        Self::build(std::thread::Builder::new(), wake, f).expect("failed to spawn thread")
    }

    /// `spawn` on a thread with this name (names show in profiles). Fails
    /// only if the thread cannot be started.
    pub(crate) fn spawn_named(name: &str, wake: &Notify, f: impl FnOnce(&Cancel) -> T + Send + 'static) -> std::io::Result<Job<T>> {
        Self::build(std::thread::Builder::new().name(name.into()), wake, f)
    }

    /// A job that has already finished with `value`: no thread, no wake.
    pub(crate) fn ready(value: T) -> Job<T> {
        let (tx, rx) = channel();
        let _ = tx.send(value);
        Job { rx, cancel: Cancel::default() }
    }

    fn build(thread: std::thread::Builder, wake: &Notify, f: impl FnOnce(&Cancel) -> T + Send + 'static) -> std::io::Result<Job<T>> {
        let (tx, rx) = channel();
        let cancel = Cancel::default();
        let worker = cancel.clone();
        let done = Done { tx: Some(tx), wake: wake.clone() };
        thread.spawn(move || {
            let value = f(&worker);
            if let Some(tx) = &done.tx {
                let _ = tx.send(value);
            }
            // `done` drops here (or during an unwind): sender gone, then one wake.
        })?;
        Ok(Job { rx, cancel })
    }
}

impl<T> Job<T> {
    pub(crate) fn poll(&mut self) -> Poll<T> {
        match self.rx.try_recv() {
            Ok(v) => Poll::Ready(v),
            Err(TryRecvError::Empty) => Poll::Pending,
            Err(TryRecvError::Disconnected) => Poll::Gone,
        }
    }

    #[allow(dead_code)] // no worker reads its flag yet
    pub(crate) fn cancel(&self) -> &Cancel {
        &self.cancel
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel.raise();
    }
}

/// A worker that sends many messages, then ends.
pub(crate) struct Stream<T> {
    rx: Receiver<T>,
    cancel: Cancel,
}

impl<T: Send + 'static> Stream<T> {
    /// `f` gets a sender; each `send` also calls `wake`. `send` returns false
    /// once the receiving side is gone, so the worker can stop. When `f`
    /// returns (or unwinds), `wake` is called once more so the end is seen.
    pub(crate) fn spawn(wake: &Notify, f: impl FnOnce(&Cancel, &dyn Fn(T) -> bool) + Send + 'static) -> Stream<T> {
        let (tx, rx) = channel();
        let cancel = Cancel::default();
        let worker = cancel.clone();
        let done = Done { tx: Some(tx), wake: wake.clone() };
        std::thread::spawn(move || {
            let send = |value: T| {
                let sent = done.tx.as_ref().is_some_and(|tx| tx.send(value).is_ok());
                if sent { (done.wake)(); }
                sent
            };
            f(&worker, &send);
            // `done` drops here (or during an unwind): sender gone, then one wake.
        });
        Stream { rx, cancel }
    }
}

impl<T> Stream<T> {
    /// Everything that has arrived, and whether the worker has ended.
    pub(crate) fn drain(&mut self, mut each: impl FnMut(T)) -> bool {
        loop {
            match self.rx.try_recv() {
                Ok(v) => each(v),
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => return true,
            }
        }
    }
}

impl<T> Drop for Stream<T> {
    fn drop(&mut self) {
        self.cancel.raise();
    }
}

/// For `Option<Job<T>>` slots: `None` = still pending or no job;
/// `Some(Some(v))` = finished; `Some(None)` = the worker ended without a value.
/// Clears the slot in the last two cases.
pub(crate) fn take<T>(slot: &mut Option<Job<T>>) -> Option<Option<T>> {
    match slot.as_mut()?.poll() {
        Poll::Ready(v) => { *slot = None; Some(Some(v)) }
        Poll::Gone => { *slot = None; Some(None) }
        Poll::Pending => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, atomic::AtomicUsize, mpsc};
    use std::time::{Duration, Instant};

    fn no_wake() -> Notify {
        Arc::new(|| {})
    }

    /// Poll until the job is no longer pending, or fail after two seconds.
    fn settle<T>(job: &mut Job<T>) -> Poll<T> {
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            match job.poll() {
                Poll::Pending if Instant::now() < end => std::thread::sleep(Duration::from_millis(1)),
                Poll::Pending => panic!("job still pending after 2 s"),
                p => return p,
            }
        }
    }

    #[test]
    fn returns_its_value_through_poll() {
        let mut job = Job::spawn(&no_wake(), |_| 42);
        assert!(matches!(settle(&mut job), Poll::Ready(42)));
    }

    #[test]
    fn wakes_once_after_the_value_is_sent() {
        let count = Arc::new(AtomicUsize::new(0));
        // The wake records whether the value was already readable when it ran.
        let (seen_tx, seen_rx) = mpsc::channel::<()>();
        let seen_tx = Mutex::new(seen_tx);
        let c = count.clone();
        let wake: Notify = Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
            let _ = seen_tx.lock().unwrap().send(());
        });
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let mut job = Job::spawn(&wake, move |_| {
            go_rx.recv().unwrap();
            7
        });
        assert!(matches!(job.poll(), Poll::Pending));
        assert_eq!(count.load(Ordering::SeqCst), 0);
        go_tx.send(()).unwrap();
        seen_rx.recv_timeout(Duration::from_secs(2)).expect("wake was not called");
        // The value was sent before the wake.
        assert!(matches!(job.poll(), Poll::Ready(7)));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_named_job_runs_on_its_named_thread() {
        let mut job = Job::spawn_named("job-test", &no_wake(), |_| std::thread::current().name().map(str::to_owned))
            .expect("spawn");
        assert!(matches!(settle(&mut job), Poll::Ready(Some(name)) if name == "job-test"));
    }

    #[test]
    fn a_ready_job_has_its_value_at_once() {
        let mut slot = Some(Job::ready(3));
        assert_eq!(take(&mut slot), Some(Some(3)));
        assert!(slot.is_none());
    }

    #[test]
    fn a_worker_that_panics_is_gone() {
        let mut job: Job<u32> = Job::spawn(&no_wake(), |_| panic!("worker failed on purpose"));
        assert!(matches!(settle(&mut job), Poll::Gone));
    }

    #[test]
    fn dropping_the_job_raises_the_workers_flag() {
        let (flag_tx, flag_rx) = mpsc::channel::<Cancel>();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let (out_tx, out_rx) = mpsc::channel::<bool>();
        let job = Job::spawn(&no_wake(), move |cancel| {
            flag_tx.send(cancel.clone()).unwrap();
            go_rx.recv().unwrap();
            out_tx.send(cancel.raised()).unwrap();
        });
        let flag = flag_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!flag.raised());
        assert!(!flag.flag().load(Ordering::Relaxed));
        drop(job);
        assert!(flag.raised());
        go_tx.send(()).unwrap();
        assert!(out_rx.recv_timeout(Duration::from_secs(2)).unwrap());
    }

    #[test]
    fn take_clears_the_slot_on_ready_and_gone_only() {
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let mut slot = Some(Job::spawn(&no_wake(), move |_| {
            go_rx.recv().unwrap();
            5
        }));
        assert!(take(&mut slot).is_none());
        assert!(slot.is_some());
        go_tx.send(()).unwrap();
        settle_slot(&mut slot, Some(5));
        assert!(slot.is_none());
        assert!(take(&mut slot).is_none());

        let mut slot: Option<Job<u32>> = Some(Job::spawn(&no_wake(), |_| panic!("worker failed on purpose")));
        settle_slot(&mut slot, None);
        assert!(slot.is_none());
    }

    /// Drain until the stream ends, or fail after two seconds.
    fn drain_all<T>(stream: &mut Stream<T>) -> Vec<T> {
        let end = Instant::now() + Duration::from_secs(2);
        let mut got = Vec::new();
        while !stream.drain(|v| got.push(v)) {
            assert!(Instant::now() < end, "stream still running after 2 s");
            std::thread::sleep(Duration::from_millis(1));
        }
        got
    }

    #[test]
    fn a_stream_delivers_in_order() {
        let mut stream = Stream::spawn(&no_wake(), |_, send| {
            for i in 0..100 { assert!(send(i)); }
        });
        assert_eq!(drain_all(&mut stream), (0..100).collect::<Vec<_>>());
    }

    #[test]
    fn a_stream_has_ended_only_once_the_worker_returns() {
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let (sent_tx, sent_rx) = mpsc::channel::<()>();
        let mut stream = Stream::spawn(&no_wake(), move |_, send| {
            send(1);
            sent_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            send(2);
        });
        sent_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut got = Vec::new();
        assert!(!stream.drain(|v| got.push(v)));
        assert_eq!(got, [1]);
        go_tx.send(()).unwrap();
        assert_eq!(drain_all(&mut stream), [2]);
    }

    #[test]
    fn each_send_and_the_end_wake() {
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let wake: Notify = Arc::new(move || { c.fetch_add(1, Ordering::SeqCst); });
        let mut stream = Stream::spawn(&wake, |_, send| { send(1); send(2); });
        drain_all(&mut stream);
        // The end wake follows the sender's drop, which `drain` may see first.
        let end = Instant::now() + Duration::from_secs(2);
        while count.load(Ordering::SeqCst) < 3 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(count.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn dropping_a_stream_raises_its_flag_and_fails_sends() {
        let (flag_tx, flag_rx) = mpsc::channel::<Cancel>();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let (out_tx, out_rx) = mpsc::channel::<(bool, bool)>();
        let stream = Stream::spawn(&no_wake(), move |cancel, send| {
            flag_tx.send(cancel.clone()).unwrap();
            go_rx.recv().unwrap();
            out_tx.send((cancel.raised(), send(1))).unwrap();
        });
        let flag = flag_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!flag.raised());
        drop(stream);
        assert!(flag.raised());
        go_tx.send(()).unwrap();
        assert_eq!(out_rx.recv_timeout(Duration::from_secs(2)).unwrap(), (true, false));
    }

    fn settle_slot<T: PartialEq + std::fmt::Debug>(slot: &mut Option<Job<T>>, want: Option<T>) {
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            match take(slot) {
                Some(got) => return assert_eq!(got, want),
                None if Instant::now() < end => std::thread::sleep(Duration::from_millis(1)),
                None => panic!("slot still pending after 2 s"),
            }
        }
    }
}
