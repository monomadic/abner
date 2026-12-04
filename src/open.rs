//! Files opened via the OS (macOS Open With / Finder double-click).
//!
//! LaunchServices hands an opened document to the app as an Apple Event
//! on the main thread — never as argv — so the paths arrive through the
//! `open_shim.m` application delegate mid-run-loop. They buffer here and
//! `Runner::about_to_wait` drains them (`Opened`), flushing each batch
//! through the Finder process policy; the initial launch document and the
//! in-app "Add sources" picker load into the current process. The notify hook covers the running-app case: an open
//! landing while the loop sleeps on the idle tick still redraws promptly.
//!
//! The native File / Edit / View / Frame / Mask menus live here too (`open_shim.m` builds
//! them): a menu pick queues a `MenuAction` the same way, the runner applies
//! it in `about_to_wait`, and `sync_menus` re-derives every item's state
//! from `App` each turn — never from the click.

/// A pick from the native menus. Numbers match open_shim.m.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    /// File > Open… (⌘O): the add-sources picker.
    Open,
    /// File > Reveal in Finder (⇧⌘R): the focused clip, selected in Finder.
    Reveal,
    /// File > Export (⌘E): open Export, or start it when already on that page.
    Export,
    /// File > Close (⌘W): the focused clip; the empty window quits.
    Close,
    /// Frame > Copy Frame as PNG (⇧⌘C): the focused clip's frame on screen.
    CopyFrame,
    /// Edit > Copy Path: the focused clip’s absolute pathname.
    CopyPathname,
    CopyFile,
    Undo,
    Redo,
    /// Mask > Import…: a PNG becomes the mask being painted.
    MaskImport,
    /// Mask > Export…: the mask as a PNG, wherever the save panel says.
    MaskExport,
    /// Mask > Clear: nothing masked.
    MaskClear,
    /// Mask > Autodetect: open or close the autodetect setup.
    MaskAutodetect,
}

impl MenuAction {
    fn from_tag(tag: i32) -> Option<Self> {
        Some(match tag {
            1 => Self::Open,
            2 => Self::Reveal,
            3 => Self::Export,
            4 => Self::Close,
            5 => Self::CopyFrame,
            6 => Self::CopyPathname,
            7 => Self::MaskImport,
            8 => Self::MaskExport,
            9 => Self::MaskClear,
            10 => Self::MaskAutodetect,
            11 => Self::CopyFile,
            12 => Self::Undo,
            13 => Self::Redo,
            _ => return None,
        })
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{CStr, OsStr, c_char};
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};
    use std::sync::atomic::{AtomicI32, Ordering};

    use super::{MenuAction, Opened};
    use crate::player::Notify;

    static OPENED: Mutex<Opened> = Mutex::new(Opened { initial: Vec::new(), replace: Vec::new(), add: Vec::new() });
    static NOTIFY: OnceLock<Notify> = OnceLock::new();
    static VIEW_REQUEST: AtomicI32 = AtomicI32::new(-1);
    static MENU_REQUESTS: Mutex<Vec<MenuAction>> = Mutex::new(Vec::new());

    unsafe extern "C" {
        fn ab_choose_files();
        fn ab_sync_menus(mode: i32, has_clips: bool, can_export: bool, can_undo: bool, can_redo: bool, mask: i32, view_cb: extern "C" fn(i32), menu_cb: extern "C" fn(i32));
        fn ab_copy_file(path: *const c_char);
        fn ab_copy_text(text: *const c_char);
        fn ab_copy_png(bytes: *const u8, len: usize);
        fn ab_reveal_in_finder(path: *const c_char);
        fn ab_install_open_handler(cb: extern "C" fn(*const c_char, std::ffi::c_int)) -> std::ffi::c_int;
    }

    extern "C" fn on_view(mode: i32) {
        if !(0..4).contains(&mode) { return; }
        VIEW_REQUEST.store(mode, Ordering::Relaxed);
        if let Some(n) = NOTIFY.get() { n(); }
    }

    pub fn take_view_request() -> Option<usize> {
        let mode = VIEW_REQUEST.swap(-1, Ordering::Relaxed);
        (mode >= 0).then_some(mode as usize)
    }

    extern "C" fn on_menu(tag: i32) {
        let Some(action) = MenuAction::from_tag(tag) else { return };
        MENU_REQUESTS.lock().unwrap().push(action);
        if let Some(n) = NOTIFY.get() { n(); }
    }

    /// Every menu pick since the last drain, oldest first.
    pub fn take_menu_requests() -> Vec<MenuAction> {
        std::mem::take(&mut *MENU_REQUESTS.lock().unwrap())
    }

    /// Main-thread only. Derive checkmarks and enabled items from App,
    /// never from menu clicks.
    /// `mask` is `App::mask_menu`: `None` hides the Mask menu.
    pub fn sync_menus(mode: usize, has_clips: bool, can_export: bool, history: super::EditHistory, mask: Option<super::MaskMenu>) {
        let mask = mask.map_or(-1, |m| i32::from(m.autodetect) | i32::from(m.enabled) << 1);
        unsafe { ab_sync_menus(mode as i32, has_clips, can_export, history.undo, history.redo, mask, on_view, on_menu); }
    }

    /// Encoded PNG bytes onto the general pasteboard. Main thread.
    pub fn copy_png(bytes: &[u8]) {
        unsafe { ab_copy_png(bytes.as_ptr(), bytes.len()); }
    }

    pub fn copy_file(path: &std::path::Path) {
        let Ok(path) = std::path::absolute(path) else { return };
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return };
        unsafe { ab_copy_file(path.as_ptr()); }
    }

    /// Plain text onto the general pasteboard: a text field's Copy and Cut.
    /// Main thread.
    pub fn copy_text(text: &str) {
        let Ok(text) = std::ffi::CString::new(text) else { return };
        unsafe { ab_copy_text(text.as_ptr()); }
    }

    /// Copy the absolute pathname as plain text. Main thread.
    pub fn copy_pathname(path: &std::path::Path) {
        let Ok(path) = std::path::absolute(path) else { return };
        let Ok(text) = std::ffi::CString::new(path.to_string_lossy().as_bytes()) else { return };
        unsafe { ab_copy_text(text.as_ptr()); }
    }

    /// Select the file in a Finder window.
    pub fn reveal(path: &std::path::Path) {
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return };
        unsafe { ab_reveal_in_finder(c.as_ptr()); }
    }

    extern "C" fn on_open(path: *const c_char, from_os: std::ffi::c_int) {
        if path.is_null() {
            return;
        }
        let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
        let path = PathBuf::from(OsStr::from_bytes(bytes));
        log::debug!("open-with: {} ({})", path.display(), if from_os != 0 { "finder" } else { "picker" });
        let mut opened = OPENED.lock().unwrap();
        match from_os { 2 => opened.initial.push(path), 1 => opened.replace.push(path), _ => opened.add.push(path) }
        if let Some(n) = NOTIFY.get() {
            n();
        }
    }

    /// Graft the open-files handler onto winit's application delegate
    /// (never REPLACE it — winit 0.30 panics on a foreign delegate; see
    /// open_shim.m). Main thread, after winit's `EventLoop::new` and
    /// before the loop runs — the launch-time open event fires at startup.
    pub fn install(notify: Notify) {
        let _ = NOTIFY.set(notify);
        match unsafe { ab_install_open_handler(on_open) } {
            1 => {}
            0 => log::warn!("open-with: no application delegate to graft onto"),
            _ => log::warn!(
                "open-with: winit's delegate now implements application:openURLs: itself; \
                 opened files will not reach the window — rework open_shim.m"
            ),
        }
    }

    pub fn paste_text() -> Option<String> {
        unsafe extern "C" {fn ab_paste_text()->*mut c_char;fn ab_free_text(text:*mut c_char);}
        unsafe {let text=ab_paste_text();if text.is_null(){return None;}
            let value=CStr::from_ptr(text).to_string_lossy().into_owned();ab_free_text(text);Some(value)}
    }
    pub fn choose_files() { unsafe { ab_choose_files(); } }

    /// Take every path opened since the last drain.
    pub fn drain() -> Opened {
        std::mem::take(&mut *OPENED.lock().unwrap())
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::path::PathBuf;

    pub fn paste_text()->Option<String>{None}
    pub fn choose_files() {}
    pub fn take_view_request() -> Option<usize> { None }
    pub fn take_menu_requests() -> Vec<super::MenuAction> { Vec::new() }
    pub fn sync_menus(_mode: usize, _has_clips: bool, _can_export: bool, _history: super::EditHistory, _mask: Option<super::MaskMenu>) {}
    pub fn copy_png(_bytes: &[u8]) {}
    pub fn copy_file(_path: &std::path::Path) {}
    pub fn copy_pathname(_path: &std::path::Path) {}
    pub fn copy_text(_text: &str) {}
    pub fn reveal(path: &std::path::Path) {
        // No Finder: open the containing folder with the desktop's opener.
        let Some(dir) = path.parent() else { return };
        #[cfg(target_os = "linux")]
        let opener = "xdg-open";
        #[cfg(not(target_os = "linux"))]
        let opener = "explorer";
        if let Err(err) = std::process::Command::new(opener).arg(dir).spawn() {
            log::warn!("could not reveal {}: {err}", path.display());
        }
    }

    pub fn install(_notify: crate::player::Notify) {}

    pub fn drain() -> super::Opened {
        super::Opened::default()
    }
}

/// Paths opened since the last `drain`, by where they came from.
#[derive(Default)]
pub struct Opened {
    /// Documents delivered during the initial application launch.
    pub initial: Vec<std::path::PathBuf>,
    /// Subsequent Finder opens, routed according to the process policy.
    pub replace: Vec<std::path::PathBuf>,
    /// The in-app "Add sources" picker: these add.
    pub add: Vec<std::path::PathBuf>,
}

pub use imp::{paste_text, choose_files, copy_file, copy_pathname, copy_text, copy_png, drain, install, reveal, sync_menus, take_menu_requests, take_view_request};

pub(crate) fn export_destination(name: &str, directory: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    destination_panel(name, directory, false)
}

pub(crate) fn recovery_destination(name: &str, directory: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    destination_panel(name, directory, true)
}

fn destination_panel(name: &str, directory: Option<&std::path::Path>, recovery: bool) -> Option<std::path::PathBuf> {
    let directory = directory.filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    #[cfg(target_os="macos")]
    unsafe {
        unsafe extern "C" { fn ab_export_destination(name:*const std::ffi::c_char, directory:*const std::ffi::c_char, recovery:bool)->*mut std::ffi::c_char; fn ab_free_text(text:*mut std::ffi::c_char); }
        let name=std::ffi::CString::new(name).ok()?;
        let directory = std::ffi::CString::new(directory.as_os_str().as_encoded_bytes()).ok()?;
        let path=ab_export_destination(name.as_ptr(), directory.as_ptr(), recovery);
        if path.is_null(){return None;}
        let value=std::path::PathBuf::from(std::ffi::CStr::from_ptr(path).to_string_lossy().into_owned());
        ab_free_text(path);Some(value)
    }
    #[cfg(not(target_os="macos"))]
    { (!recovery).then(|| directory.join(name)) }
}

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct EditHistory {
    pub undo: bool,
    pub redo: bool,
}

/// What the Mask menu shows this turn (`App::mask_menu`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaskMenu {
    /// The autodetect setup is open: its item is ticked.
    pub autodetect: bool,
    /// False while the editor waits on an answer; the items are dead.
    pub enabled: bool,
}

/// Mask > Import's picker: one PNG, `None` when cancelled.
pub(crate) fn choose_mask_png(directory: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    #[cfg(target_os="macos")]
    unsafe {
        use std::os::unix::ffi::OsStrExt;
        unsafe extern "C" { fn ab_choose_png(directory:*const std::ffi::c_char)->*mut std::ffi::c_char; fn ab_free_text(text:*mut std::ffi::c_char); }
        let directory = std::ffi::CString::new(directory.map(|p| p.as_os_str().as_bytes().to_vec()).unwrap_or_default()).ok()?;
        let path = ab_choose_png(directory.as_ptr());
        if path.is_null() { return None; }
        let value = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(std::ffi::CStr::from_ptr(path).to_bytes()));
        ab_free_text(path);
        Some(value)
    }
    #[cfg(not(target_os="macos"))]
    { let _ = directory; None }
}

/// Open the Process preset menu on the main thread. Dismissal leaves the selection alone.
#[cfg(target_os = "macos")]
pub(crate) fn choose_preset<'a>(names: impl Iterator<Item = &'a str>, selected: usize,
                                x: f32, y: f32, width: f32) -> Option<usize> {
    use std::ffi::{CString, c_char};
    unsafe extern "C" {
        fn ab_choose_preset(names: *const *const c_char, count: usize, selected: usize,
                            x: f64, y: f64, width: f64) -> isize;
    }
    let labels: Vec<_> = names.map(|name| CString::new(name.replace('\0', "�")).unwrap()).collect();
    let pointers: Vec<_> = labels.iter().map(|name| name.as_ptr()).collect();
    let picked = unsafe { ab_choose_preset(pointers.as_ptr(), pointers.len(), selected,
                                           x.into(), y.into(), width.into()) };
    usize::try_from(picked).ok().filter(|&index| index < labels.len())
}

/// Choose a directory without changing the Export page's editable filename.
pub(crate) fn export_directory(current: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    #[cfg(target_os="macos")]
    unsafe {
        unsafe extern "C" { fn ab_export_directory(directory:*const std::ffi::c_char)->*mut std::ffi::c_char; fn ab_free_text(text:*mut std::ffi::c_char); }
        let current = std::ffi::CString::new(current.map(|p|p.to_string_lossy().into_owned()).unwrap_or_default()).ok()?;
        let path = ab_export_directory(current.as_ptr());
        if path.is_null() { return None; }
        let value = std::path::PathBuf::from(std::ffi::CStr::from_ptr(path).to_string_lossy().into_owned());
        ab_free_text(path);
        Some(value)
    }
    #[cfg(not(target_os="macos"))]
    { let _ = current; None }
}


/// Finder routing uses the same executable and config as this process. Spawning
/// and waiting happen off the UI thread; no shell and no inference are involved.
pub(crate) struct FinderLauncher {
    pub reuse_window: bool,
    executable: std::path::PathBuf,
    config: Option<std::path::PathBuf>,
}
static LAUNCH_ERRORS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
pub(crate) fn take_launch_errors() -> Vec<String> {
    std::mem::take(&mut *LAUNCH_ERRORS.lock().unwrap())
}
impl FinderLauncher {
    pub fn new(reuse_window: bool, config: Option<std::path::PathBuf>) -> std::io::Result<Self> {
        Ok(Self { reuse_window, executable: std::env::current_exe()?, config })
    }
    fn command(&self, paths: &[std::path::PathBuf]) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.executable);
        cmd.arg(if self.reuse_window { "--reuse-window" } else { "--new-window" });
        if let Some(config) = &self.config { cmd.arg("--config").arg(config); }
        cmd.args(paths);
        cmd
    }
    pub fn launch(&self, paths: Vec<std::path::PathBuf>, notify: crate::player::Notify) {
        let mut cmd = self.command(&paths);
        std::thread::spawn(move || {
            match cmd.spawn() {
                Ok(mut child) => { let _ = child.wait(); }
                Err(error) => {
                    let message = format!("Could not open a new Abner window: {error}");
                    log::error!("{message}");
                    LAUNCH_ERRORS.lock().unwrap().push(message);
                    notify();
                }
            }
        });
    }
}

#[cfg(test)]
mod finder_tests {
    use super::*;
    #[test]
    fn child_arguments_preserve_paths_config_and_explicit_policy_without_a_shell() {
        let paths = vec![std::path::PathBuf::from("/tmp/a clip $(literal).mov")];
        let mut launcher = FinderLauncher::new(false, Some("/tmp/my config.toml".into())).unwrap();
        let args: Vec<_> = launcher.command(&paths).get_args().map(|s| s.to_owned()).collect();
        assert_eq!(args, ["--new-window", "--config", "/tmp/my config.toml", "/tmp/a clip $(literal).mov"]);
        launcher.reuse_window = true;
        assert_eq!(launcher.command(&paths).get_args().next().unwrap(), "--reuse-window");
    }
}

pub(crate) enum RecoveryChoice { Restart, ChooseOutput, Later, Discard }

pub(crate) fn recover_encode(source: &std::path::Path, dest: &std::path::Path, resume: bool) -> RecoveryChoice {
    #[cfg(target_os = "macos")]
    unsafe {
        unsafe extern "C" { fn ab_recover_encode(detail: *const std::ffi::c_char, resume: bool) -> i32; }
        let action = if resume { "Finish writing the container using the completed intermediate movie." } else { "Restart from the beginning with the saved settings." };
        let detail = format!("Source: {}\nOutput: {}\n\n{action} Choose Later to keep this job for another launch.", source.display(), dest.display());
        if let Ok(detail) = std::ffi::CString::new(detail) {
            return match ab_recover_encode(detail.as_ptr(), resume) {
                0 => RecoveryChoice::Restart, 1 => RecoveryChoice::ChooseOutput,
                3 => RecoveryChoice::Discard, _ => RecoveryChoice::Later,
            };
        }
    }
    let _ = (source, dest, resume);
    RecoveryChoice::Later
}

pub(crate) fn locate_encode_source(missing: &std::path::Path) -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    unsafe {
        use std::os::unix::ffi::OsStrExt;
        unsafe extern "C" {
            fn ab_locate_encode_source(missing: *const std::ffi::c_char) -> *mut std::ffi::c_char;
            fn ab_free_text(text: *mut std::ffi::c_char);
        }
        let missing = std::ffi::CString::new(missing.to_string_lossy().as_bytes()).ok()?;
        let path = ab_locate_encode_source(missing.as_ptr());
        if path.is_null() { return None; }
        let value = std::ffi::OsStr::from_bytes(std::ffi::CStr::from_ptr(path).to_bytes()).into();
        ab_free_text(path);
        Some(value)
    }
    #[cfg(not(target_os = "macos"))]
    { let _ = missing; None }
}
