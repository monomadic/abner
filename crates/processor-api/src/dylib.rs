//! Processors in a dynamic library, loaded by the host at run time.
//!
//! A plugin crate that already offers `pub fn factories() -> Vec<Box<dyn Factory>>`
//! becomes a loadable library with one line in a `cdylib` crate:
//!
//! ```ignore
//! abner_processor_api::export_plugin!(my_plugin::factories);
//! ```
//!
//! `cargo build-plugins` writes that crate for every plugin in `plugins/`, so a
//! plugin needs no change at all.
//!
//! # The boundary
//!
//! The library and the host exchange ordinary Rust trait objects (`Box<dyn Factory>`,
//! `Box<dyn Session>`, frames, `serde_json::Value`), so a call costs what a static
//! build's call costs: one indirect jump, no copies, no serialisation. Rust has no
//! stable ABI, so that is only sound between builds that lay these types out the same
//! way. [`abi_fingerprint`] names the compiler, the target, a hash of this crate's
//! source and the layout of the types that cross; the host refuses a library whose
//! fingerprint differs from its own before calling anything else in it.
//!
//! Two further rules make the boundary safe, and the macro enforces both:
//!
//! - **A panic never crosses it.** The library carries its own copy of `std`, so an
//!   unwind into the host's frames would abort the process. Every call is wrapped in
//!   `catch_unwind` on the library's side ([`Guarded`]); a panic becomes an `Err`,
//!   and a session that panicked refuses every later call.
//! - **One allocator.** Memory crosses in both directions (a host frame dropped by a
//!   plugin, a plugin's `Vec` dropped by the host). Both sides must use the system
//!   allocator, Rust's default: a plugin library must not set `#[global_allocator]`.
use crate::*;
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// `extern "C" fn() -> *const c_char`: the library's NUL-terminated fingerprint.
pub const ABI_SYMBOL: &[u8] = b"abner_plugin_abi\0";
/// [`EntryFn`]: the library's factories, each already [`Guarded`].
pub const ENTRY_SYMBOL: &[u8] = b"abner_plugin_entry\0";
/// The type of [`ABI_SYMBOL`].
pub type AbiFn = unsafe extern "C" fn() -> *const std::ffi::c_char;
/// The type of [`ENTRY_SYMBOL`]. Rust ABI: call it only after the fingerprints match.
pub type EntryFn = fn() -> Result<Vec<Box<dyn Factory>>>;

/// Everything that has to match between host and library, `|`-separated:
/// boundary version, compiler, target, this crate's source hash, then the size and
/// alignment of each type that crosses. Equal strings mean the two builds agree.
pub fn abi_fingerprint() -> String {
    fn layout<T>() -> String {
        format!("{}/{}", std::mem::size_of::<T>(), std::mem::align_of::<T>())
    }
    format!(
        "abner-dylib-1|{}|{}|{}|{}",
        env!("ABNER_API_RUSTC"),
        env!("ABNER_API_TARGET"),
        env!("ABNER_API_SOURCE"),
        [
            layout::<serde_json::Value>(),
            layout::<serde_json::Map<String, serde_json::Value>>(),
            layout::<Frame>(),
            layout::<VideoFrame>(),
            layout::<Descriptor>(),
            layout::<SpatialInput>(),
            layout::<Box<dyn Factory>>(),
            layout::<Box<dyn Session>>(),
            layout::<Result<Vec<Frame>>>(),
        ]
        .join(",")
    )
}

/// The first field two fingerprints disagree on, named for an error message.
pub fn fingerprint_difference(ours: &str, theirs: &str) -> Option<String> {
    const NAMES: [&str; 5] = ["boundary version", "compiler", "target", "processor API source", "type layouts"];
    let (a, b): (Vec<_>, Vec<_>) = (ours.split('|').collect(), theirs.split('|').collect());
    (0..a.len().max(b.len())).find(|&i| a.get(i) != b.get(i)).map(|i| {
        format!(
            "{} differs: host {:?}, library {:?}",
            NAMES.get(i).unwrap_or(&"fingerprint"),
            a.get(i).unwrap_or(&""),
            b.get(i).unwrap_or(&"")
        )
    })
}

#[doc(hidden)]
pub fn abi_cstr() -> *const std::ffi::c_char {
    static ABI: std::sync::OnceLock<std::ffi::CString> = std::sync::OnceLock::new();
    ABI.get_or_init(|| std::ffi::CString::new(abi_fingerprint()).expect("fingerprint has no NUL"))
        .as_ptr()
}

/// Calls `factories` inside `catch_unwind` and wraps every factory in [`Guarded`].
#[doc(hidden)]
pub fn guarded_factories(factories: impl FnOnce() -> Vec<Box<dyn Factory>>) -> Result<Vec<Box<dyn Factory>>> {
    catch_unwind(AssertUnwindSafe(|| {
        factories()
            .into_iter()
            .map(|f| Guarded::new(f).map(|g| Box::new(g) as Box<dyn Factory>))
            .collect::<Result<Vec<_>>>()
    }))
    .unwrap_or_else(|p| Err(panic_message("factories()", p)))
}

/// Exports a plugin library's entry points. Takes the path of a
/// `fn() -> Vec<Box<dyn Factory>>`. Put it in a `crate-type = ["cdylib"]` crate.
#[macro_export]
macro_rules! export_plugin {
    ($factories:path) => {
        #[doc(hidden)]
        #[unsafe(no_mangle)]
        pub extern "C" fn abner_plugin_abi() -> *const ::std::ffi::c_char {
            $crate::dylib::abi_cstr()
        }
        #[doc(hidden)]
        #[unsafe(no_mangle)]
        pub fn abner_plugin_entry() -> $crate::Result<::std::vec::Vec<::std::boxed::Box<dyn $crate::Factory>>> {
            $crate::dylib::guarded_factories($factories)
        }
    };
}

fn panic_message(call: &str, payload: Box<dyn std::any::Any + Send>) -> String {
    let what = payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string payload".into());
    format!("plugin panicked in {call}: {what}")
}

fn guard<T>(call: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|p| Err(panic_message(call, p)))
}

/// A factory whose every call runs inside `catch_unwind`, compiled into the plugin
/// library by [`export_plugin!`]. What a factory declares about itself (descriptor,
/// capabilities, categories, …) is read once here, where a panic can still fail the
/// load, and answered from that copy afterwards.
pub struct Guarded {
    inner: Box<dyn Factory>,
    descriptor: Descriptor,
    capabilities: Capabilities,
    categories: Vec<Category>,
    description: String,
    build_status: Option<String>,
    spatial_inputs: Vec<SpatialInputDescriptor>,
    scales: Vec<ScaleOption>,
    supports_preview: bool,
}
impl Guarded {
    pub fn new(inner: Box<dyn Factory>) -> Result<Self> {
        guard("factory declaration", || {
            Ok(Self {
                descriptor: inner.descriptor(),
                capabilities: inner.capabilities(),
                categories: inner.categories(),
                description: inner.description().to_owned(),
                build_status: inner.build_status().map(str::to_owned),
                spatial_inputs: inner.spatial_inputs(),
                scales: inner.scales(),
                supports_preview: inner.supports_preview(),
                inner,
            })
        })
    }
}
impl Factory for Guarded {
    fn open_source(&self, path: &std::path::Path, width: usize, height: usize) -> Result<Option<Box<dyn FrameSource>>> {
        guard("open_source", || self.inner.open_source(path, width, height))
            .map(|s| s.map(|inner| Box::new(GuardedSource { inner, poisoned: None }) as Box<dyn FrameSource>))
    }
    fn scales(&self) -> Vec<ScaleOption> {
        self.scales.clone()
    }
    fn spatial_inputs(&self) -> Vec<SpatialInputDescriptor> {
        self.spatial_inputs.clone()
    }
    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }
    fn supports_preview(&self) -> bool {
        self.supports_preview
    }
    fn categories(&self) -> Vec<Category> {
        self.categories.clone()
    }
    fn output_rate(&self, settings: &serde_json::Value, input: Rate) -> Result<Rate> {
        guard("output_rate", || self.inner.output_rate(settings, input))
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn build_status(&self) -> Option<&str> {
        self.build_status.as_deref()
    }
    fn descriptor(&self) -> Descriptor {
        self.descriptor.clone()
    }
    fn create(&self, width: usize, height: usize, settings: &serde_json::Value) -> Result<Box<dyn Session>> {
        let inner = guard("create", || self.inner.create(width, height, settings))?;
        let (dimensions, cancellation) = guard("create", || Ok((inner.output_dimensions(), inner.cancellation())))?;
        Ok(Box::new(GuardedSession {
            inner,
            dimensions: Cell::new(dimensions),
            cancellation: RefCell::new(cancellation),
            poisoned: RefCell::new(None),
        }))
    }
}

struct GuardedSource {
    inner: Box<dyn FrameSource>,
    poisoned: Option<String>,
}
impl GuardedSource {
    fn call<T>(&mut self, name: &str, f: impl FnOnce(&mut dyn FrameSource) -> Result<T>) -> Result<T> {
        if let Some(p) = &self.poisoned {
            return Err(p.clone());
        }
        let inner = &mut *self.inner;
        catch_unwind(AssertUnwindSafe(|| f(inner))).unwrap_or_else(|p| {
            let message = panic_message(name, p);
            self.poisoned = Some(message.clone());
            Err(message)
        })
    }
}
impl FrameSource for GuardedSource {
    fn seek(&mut self, seconds: f64) -> Result<()> {
        self.call("seek", |s| s.seek(seconds))
    }
    fn read(&mut self) -> Result<Option<VideoFrame>> {
        self.call("read", |s| s.read())
    }
}

/// A session behind `catch_unwind`. After a panic it is poisoned: every fallible
/// call returns the panic's message, and the getters answer from their last values.
struct GuardedSession {
    inner: Box<dyn Session>,
    dimensions: Cell<[usize; 2]>,
    cancellation: RefCell<Cancellation>,
    poisoned: RefCell<Option<String>>,
}
impl GuardedSession {
    fn poison(&self, name: &str, payload: Box<dyn std::any::Any + Send>) -> String {
        let message = panic_message(name, payload);
        *self.poisoned.borrow_mut() = Some(message.clone());
        message
    }
    fn call<T>(&mut self, name: &str, f: impl FnOnce(&mut dyn Session) -> Result<T>) -> Result<T> {
        if let Some(p) = &*self.poisoned.borrow() {
            return Err(p.clone());
        }
        let inner = &mut *self.inner;
        catch_unwind(AssertUnwindSafe(|| f(inner))).unwrap_or_else(|p| Err(self.poison(name, p)))
    }
    /// An infallible call: a panic poisons the session and returns `fallback`.
    fn quiet<T>(&mut self, name: &str, fallback: T, f: impl FnOnce(&mut dyn Session) -> T) -> T {
        if self.poisoned.borrow().is_some() {
            return fallback;
        }
        let inner = &mut *self.inner;
        catch_unwind(AssertUnwindSafe(|| f(inner))).unwrap_or_else(|p| {
            self.poison(name, p);
            fallback
        })
    }
    fn peek<T>(&self, name: &str, fallback: T, f: impl FnOnce(&dyn Session) -> T) -> T {
        if self.poisoned.borrow().is_some() {
            return fallback;
        }
        catch_unwind(AssertUnwindSafe(|| f(&*self.inner))).unwrap_or_else(|p| {
            self.poison(name, p);
            fallback
        })
    }
}
impl Session for GuardedSession {
    fn set_source_lookup(&mut self, lookup: SourceLookup) -> bool {
        self.quiet("set_source_lookup", false, |s| s.set_source_lookup(lookup))
    }
    fn configure_input_rate(&mut self, rate: Rate) -> Result<()> {
        self.call("configure_input_rate", |s| s.configure_input_rate(rate))
    }
    fn format_pairs(&self) -> Vec<FormatPair> {
        self.peek("format_pairs", vec![FormatPair::RGB16], |s| s.format_pairs())
    }
    fn configure_format(&mut self, pair: FormatPair) -> Result<()> {
        self.call("configure_format", |s| s.configure_format(pair))
    }
    fn process_video(&mut self, input: VideoFrame) -> Result<Vec<VideoFrame>> {
        self.call("process_video", |s| s.process_video(input))
    }
    fn finish_video(&mut self) -> Result<Vec<VideoFrame>> {
        self.call("finish_video", |s| s.finish_video())
    }
    fn set_preview_target(&mut self, pts: i64, time_base: [u32; 2]) {
        self.quiet("set_preview_target", (), |s| s.set_preview_target(pts, time_base))
    }
    fn set_progress_reporter(&mut self, reporter: ProgressReporter) {
        self.quiet("set_progress_reporter", (), |s| s.set_progress_reporter(reporter))
    }
    fn set_frame_progress_reporter(&mut self, reporter: FrameProgressReporter) {
        self.quiet("set_frame_progress_reporter", (), |s| s.set_frame_progress_reporter(reporter))
    }
    fn process(&mut self, input: Frame) -> Result<Vec<Frame>> {
        self.call("process", |s| s.process(input))
    }
    fn process_with_inputs(&mut self, input: Frame, inputs: Vec<SpatialInput>) -> Result<Vec<Frame>> {
        self.call("process_with_inputs", |s| s.process_with_inputs(input, inputs))
    }
    fn finish(&mut self) -> Result<Vec<Frame>> {
        self.call("finish", |s| s.finish())
    }
    fn drain(&mut self) -> Result<Vec<Frame>> {
        self.call("drain", |s| s.drain())
    }
    fn drain_video(&mut self) -> Result<Vec<VideoFrame>> {
        self.call("drain_video", |s| s.drain_video())
    }
    fn reset(&mut self) -> bool {
        let reset = self.quiet("reset", false, |s| s.reset());
        if reset {
            let fresh = self.peek("cancellation", None, |s| Some(s.cancellation()));
            match fresh {
                Some(c) => *self.cancellation.borrow_mut() = c,
                None => return false,
            }
        }
        reset
    }
    fn output_dimensions(&self) -> [usize; 2] {
        let d = self.peek("output_dimensions", self.dimensions.get(), |s| s.output_dimensions());
        self.dimensions.set(d);
        d
    }
    fn cancellation(&self) -> Cancellation {
        let fallback = self.cancellation.borrow().clone();
        let c = self.peek("cancellation", fallback, |s| s.cancellation());
        *self.cancellation.borrow_mut() = c.clone();
        c
    }
    fn progress(&self) -> Progress {
        self.peek("progress", Progress::default(), |s| s.progress())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Boom;
    struct BoomSession;
    impl Session for BoomSession {
        fn process(&mut self, input: Frame) -> Result<Vec<Frame>> {
            if input.pts == 13 {
                panic!("frame 13");
            }
            Ok(vec![input])
        }
        fn output_dimensions(&self) -> [usize; 2] {
            [2, 1]
        }
        fn cancellation(&self) -> Cancellation {
            Cancellation::default()
        }
        fn progress(&self) -> Progress {
            Progress::default()
        }
    }
    impl Factory for Boom {
        fn descriptor(&self) -> Descriptor {
            Descriptor { id: "test.boom".into(), name: "Boom".into(), settings_schema: serde_json::json!({}), presets: vec![] }
        }
        fn create(&self, _: usize, _: usize, settings: &serde_json::Value) -> Result<Box<dyn Session>> {
            if settings["panic"] == true {
                panic!("asked to");
            }
            Ok(Box::new(BoomSession))
        }
    }
    fn frame(pts: i64) -> Frame {
        Frame { width: 2, height: 1, pixels: vec![0; 6], pts, duration: 1, time_base: [1, 30] }
    }
    #[test]
    fn panics_become_errors_and_poison_the_session() {
        let f = guarded_factories(|| vec![Box::new(Boom)]).unwrap().remove(0);
        assert_eq!(f.descriptor().id, "test.boom");
        let err = f.create(2, 1, &serde_json::json!({"panic": true})).err().unwrap();
        assert!(err.contains("create") && err.contains("asked to"), "{err}");
        let mut s = f.create(2, 1, &serde_json::json!({})).unwrap();
        assert_eq!(s.process(frame(1)).unwrap().len(), 1);
        let err = s.process(frame(13)).err().unwrap();
        assert!(err.contains("frame 13"), "{err}");
        assert_eq!(s.process(frame(14)).err().unwrap(), err, "poisoned");
        assert_eq!(s.output_dimensions(), [2, 1]);
    }
    #[test]
    fn a_panicking_factories_fn_fails_the_load() {
        let err = guarded_factories(|| panic!("no models")).err().unwrap();
        assert!(err.contains("no models"), "{err}");
    }
    #[test]
    fn fingerprint_names_what_differs() {
        let ours = abi_fingerprint();
        assert_eq!(fingerprint_difference(&ours, &ours), None);
        let theirs = ours.replacen(env!("ABNER_API_RUSTC"), "rustc 0.0.0", 1);
        assert!(fingerprint_difference(&ours, &theirs).unwrap().starts_with("compiler differs"));
    }
}
