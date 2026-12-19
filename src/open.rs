//! Files opened via the OS (macOS Open With / Finder double-click).
//!
//! LaunchServices hands an opened document to the app as an Apple Event
//! on the main thread — never as argv — so the paths arrive through the
//! `open_shim.m` application delegate mid-run-loop. They buffer here in delivery order and
//! `Desktop::about_to_wait` drains them, keeping each Finder selection together. The notify hook covers the running-app case: an open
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
    /// File > Close (⌘W): the focused clip; an empty window closes.
    Close,
    /// File > Save In Place…: write a metadata-only edit into the source
    /// itself, after a confirmation. No shortcut, so it is only ever chosen.
    SaveInPlace,
    /// File > Restore Original Pipeline…: shown only while the focused clip
    /// carries a pipeline (`App::can_restore_pipeline`).
    RestorePipeline,
    /// File > Save Pipeline…: the current pipeline as a `.abner-pipeline`.
    SavePipeline,
    /// File > Save Package…: pipeline, original and masks as a `.abner-package`.
    SavePackage,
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
            14 => Self::SaveInPlace,
            15 => Self::RestorePipeline,
            16 => Self::SavePipeline,
            17 => Self::SavePackage,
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
    use super::{MenuAction, Request, WindowAction};
    use crate::player::Notify;

    static REQUESTS: Mutex<Vec<Request>> = Mutex::new(Vec::new());
    static NOTIFY: OnceLock<Notify> = OnceLock::new();

    fn enqueue(request: Request) {
        REQUESTS.lock().unwrap().push(request);
        if let Some(notify) = NOTIFY.get() { notify(); }
    }

    unsafe extern "C" {
        fn ab_choose_files(owner: u64);
        fn ab_sync_menus(mode: i32, has_clips: bool, can_export: bool, can_save_in_place: bool, can_restore_pipeline: bool, can_undo: bool, can_redo: bool, mask: i32, view_cb: extern "C" fn(u64, i32), menu_cb: extern "C" fn(u64, i32));
        fn ab_copy_file(path: *const c_char);
        fn ab_copy_text(text: *const c_char);
        fn ab_copy_png(bytes: *const u8, len: usize);
        fn ab_reveal_in_finder(path: *const c_char);
        fn ab_install_open_handler(cb: extern "C" fn(u64, *const *const c_char, usize)) -> std::ffi::c_int;
    }

    extern "C" fn on_view(owner: u64, mode: i32) {
        if let Ok(mode) = usize::try_from(mode) { enqueue(Request::Window(owner, WindowAction::View(mode))); }
    }

    extern "C" fn on_menu(owner: u64, tag: i32) {
        if let Some(action) = MenuAction::from_tag(tag) { enqueue(Request::Window(owner, WindowAction::Menu(action))); }
    }

    /// Main-thread only. Derive checkmarks and enabled items from App,
    /// never from menu clicks.
    /// `mask` is `App::mask_menu`: `None` hides the Mask menu.
    pub fn sync_menus(mode: usize, has_clips: bool, can_export: bool, can_save_in_place: bool, can_restore_pipeline: bool, history: super::EditHistory, mask: Option<super::MaskMenu>) {
        let mask = mask.map_or(-1, |m| i32::from(m.autodetect) | i32::from(m.enabled) << 1);
        unsafe { ab_sync_menus(mode as i32, has_clips, can_export, can_save_in_place, can_restore_pipeline, history.undo, history.redo, mask, on_view, on_menu); }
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

    extern "C" fn on_open(owner: u64, paths: *const *const c_char, count: usize) {
        if count == 0 { return; }
        let paths = unsafe { std::slice::from_raw_parts(paths, count) }.iter().map(|&path| {
            PathBuf::from(OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()))
        }).collect();
        enqueue(if owner == 0 { Request::Finder(paths) } else { Request::Window(owner, WindowAction::Add(paths)) });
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
    pub fn choose_files(owner: u64) { unsafe { ab_choose_files(owner); } }

    /// Take every path opened since the last drain.
    pub fn drain() -> Vec<Request> {
        std::mem::take(&mut *REQUESTS.lock().unwrap())
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::path::PathBuf;

    pub fn paste_text()->Option<String>{None}
    pub fn choose_files(_: u64) {}
    pub fn sync_menus(_mode: usize, _has_clips: bool, _can_export: bool, _can_save_in_place: bool, _can_restore_pipeline: bool, _history: super::EditHistory, _mask: Option<super::MaskMenu>) {}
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

    pub fn drain() -> Vec<super::Request> {
        Vec::new()
    }
}

/// The owner token captures the document at the time of the native action.
pub enum Request {
    Finder(Vec<std::path::PathBuf>),
    Window(u64, WindowAction),
}

pub enum WindowAction {
    Add(Vec<std::path::PathBuf>),
    View(usize),
    Menu(MenuAction),
}

pub use imp::{paste_text, choose_files, copy_file, copy_pathname, copy_text, copy_png, drain, install, reveal, sync_menus};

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


pub(crate) enum RecoveryChoice { Restart, ChooseOutput, Later, Discard }

/// Ask before Save In Place overwrites `path`. False when declined (or not
/// on macOS, where there is no alert to ask with).
pub(crate) fn confirm_save_in_place(path: &std::path::Path, remove: bool) -> bool {
    #[cfg(target_os = "macos")]
    unsafe {
        unsafe extern "C" { fn ab_confirm_save_in_place(name: *const std::ffi::c_char, remove: bool) -> bool; }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Ok(name) = std::ffi::CString::new(name) { return ab_confirm_save_in_place(name.as_ptr(), remove); }
    }
    let _ = path;
    false
}

pub(crate) fn recover_encode(source: &std::path::Path, dest: &std::path::Path, resume: bool) -> RecoveryChoice {
    #[cfg(target_os = "macos")]
    unsafe {
        use std::ffi::{CStr, CString, c_char};
        type Thumbnail = unsafe extern "C" fn(*const c_char, *mut u8, usize) -> bool;
        unsafe extern "C" {
            fn ab_recover_encode(src: *const c_char, dst: *const c_char, resume: bool, thumb: Thumbnail) -> i32;
        }
        // Called on a utility queue with a live UTF-8 path and writable RGBA bitmap.
        unsafe extern "C" fn thumbnail(src: *const c_char, pixels: *mut u8, len: usize) -> bool {
            let Ok(path) = unsafe { CStr::from_ptr(src) }.to_str() else { return false };
            let Ok(frame) = crate::recent::frame(path.as_ref(), 0.1) else { return false };
            if frame.len() != len { return false; }
            unsafe { std::ptr::copy_nonoverlapping(frame.as_ptr(), pixels, len) };
            true
        }
        if let (Ok(src), Ok(dst)) = (CString::new(source.to_string_lossy().as_bytes()),
                                     CString::new(dest.to_string_lossy().as_bytes())) {
            return match ab_recover_encode(src.as_ptr(), dst.as_ptr(), resume, thumbnail) {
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

/// A modal list of warnings (macOS); logged elsewhere.
pub(crate) fn show_warnings(title: &str, lines: &[String]) {
    #[cfg(target_os = "macos")]
    unsafe {
        unsafe extern "C" { fn ab_show_warnings(title: *const std::ffi::c_char, detail: *const std::ffi::c_char); }
        let detail = lines.iter().map(|l| format!("• {l}")).collect::<Vec<_>>().join("\n");
        if let (Ok(t), Ok(d)) = (std::ffi::CString::new(title), std::ffi::CString::new(detail)) {
            ab_show_warnings(t.as_ptr(), d.as_ptr());
            return;
        }
    }
    for l in lines { log::warn!("{title}: {l}"); }
}
