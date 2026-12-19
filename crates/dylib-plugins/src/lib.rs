//! Processor plugins as dynamic libraries: find them, check they were built for
//! this host, register their factories and, optionally, reload them when the
//! files change.
//!
//! A plugin library is any `.dylib` / `.so` / `.dll` in the search path that
//! exports [`abner_processor_api::export_plugin!`]'s entry points. The search
//! path is `ABNER_PLUGIN_PATH` (separated like `PATH`); when that is unset it is
//! the `plugins` folder beside the executable, where `cargo build-with-plugins
//! --dylib` puts what it builds, then the user's `~/.config/abner/plugins`
//! (beside `abner.toml`). An executable inside an app bundle also searches the
//! bundle's `Contents/PlugIns`, after the rest, so a user's copy of a bundled
//! plugin wins.
//!
//! Libraries are never unloaded. A factory or session the host still holds keeps
//! running the code it was made with, threads a plugin started keep their code,
//! and a reload is a fresh copy beside the old one (see [`Loader::new`]).
use abner_processor_api::{Factory, Registry, dylib};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// The environment variable naming the plugin library folders.
pub const PATH_VAR: &str = "ABNER_PLUGIN_PATH";
/// `1` reloads changed libraries while the host runs, `0` never does.
pub const RELOAD_VAR: &str = "ABNER_PLUGIN_RELOAD";

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Counts changes to the registered set: a host that caches what the registry
/// held compares this with the value it last saw.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// The folders searched for plugin libraries, in priority order.
pub fn search_path() -> Vec<PathBuf> {
    let exe = std::env::current_exe().ok();
    let user = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| user_dir(Path::new(&h)));
    search_path_for(std::env::var_os(PATH_VAR), exe.as_deref(), user)
}

/// The user's plugin folder under `home`: `~/.config/abner/plugins`, beside the
/// config file.
pub fn user_dir(home: &Path) -> PathBuf {
    home.join(".config").join("abner").join("plugins")
}

fn search_path_for(var: Option<std::ffi::OsString>, exe: Option<&Path>, user: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = var
        .filter(|v| !v.is_empty())
        .map(|v| std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).collect())
        .unwrap_or_default();
    let exe_dir = exe.and_then(Path::parent);
    if dirs.is_empty() {
        dirs.extend(exe_dir.map(|dir| dir.join("plugins")));
        dirs.extend(user);
    }
    if let Some(dir) = exe_dir
        && dir.ends_with("Contents/MacOS")
    {
        dirs.push(dir.with_file_name("PlugIns"));
    }
    dirs
}

/// Whether to reload changed libraries: `ABNER_PLUGIN_RELOAD` when set, else
/// `default`. Never inside an app bundle unless asked for, since a signed bundle
/// does not change under a running app.
pub fn reload_enabled(default: bool) -> bool {
    match std::env::var(RELOAD_VAR).ok().as_deref() {
        Some("1" | "true" | "yes") => true,
        Some(_) => false,
        None => {
            default
                && !std::env::current_exe()
                    .is_ok_and(|e| e.parent().is_some_and(|d| d.ends_with("Contents/MacOS")))
        }
    }
}

/// Whether `path` names a dynamic library on this platform.
pub fn is_library(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == std::env::consts::DLL_EXTENSION)
}

type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    m.is_file().then(|| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()))
}

/// Opens a plugin library, checks its fingerprint and returns its factories.
/// The library stays loaded for the life of the process, whatever the outcome.
///
/// # Safety
/// Loading runs the library's initialisers. Only load libraries you trust.
pub unsafe fn open(path: &Path) -> Result<Vec<Box<dyn Factory>>, String> {
    let lib = unsafe { libloading::Library::new(path) }.map_err(|e| e.to_string())?;
    let result = (|| {
        let abi: libloading::Symbol<dylib::AbiFn> = unsafe { lib.get(dylib::ABI_SYMBOL) }
            .map_err(|_| "not an Abner plugin library (no abner_plugin_abi)".to_string())?;
        let theirs = unsafe { std::ffi::CStr::from_ptr(abi()) }.to_string_lossy().into_owned();
        let ours = dylib::abi_fingerprint();
        if let Some(diff) = dylib::fingerprint_difference(&ours, &theirs) {
            return Err(format!("built for another host ({diff}); rebuild it against this Abner"));
        }
        let entry: libloading::Symbol<dylib::EntryFn> = unsafe { lib.get(dylib::ENTRY_SYMBOL) }
            .map_err(|_| "no abner_plugin_entry".to_string())?;
        entry()
    })();
    // Never unloaded: a refused library may have started threads in its
    // initialisers, and an accepted one's code backs every factory it gave.
    std::mem::forget(lib);
    result
}

struct Loaded {
    stamp: Stamp,
    ids: Vec<String>,
}

/// Tracks the libraries in a search path and what each registered.
pub struct Loader {
    dirs: Vec<PathBuf>,
    /// Reloading: each load opens a private copy from here, so the file can be
    /// rebuilt in place and a new version is never the old image again.
    shadow: Option<PathBuf>,
    copies: u64,
    files: BTreeMap<PathBuf, Loaded>,
    /// Changed files waiting for a second identical look (a build still writing).
    pending: BTreeMap<PathBuf, Stamp>,
    /// Files that failed, by the version that failed: retried once they change.
    failed: BTreeMap<PathBuf, Stamp>,
    owner: BTreeMap<String, PathBuf>,
    /// Factories registered before a library took their ID, restored when the
    /// library goes. This is how a statically linked plugin and its library
    /// build run side by side: the library wins while it is there.
    displaced: BTreeMap<String, Box<dyn Factory>>,
}

impl Loader {
    /// `reload` makes [`poll`](Self::poll) pick up changed, added and removed
    /// libraries. Reloading opens each version from a private copy under the
    /// temporary directory: the dynamic loader hands back the image it already
    /// has for a path, and a library rebuilt in place under a running process
    /// can crash it.
    pub fn new(dirs: Vec<PathBuf>, reload: bool) -> Self {
        let shadow = reload.then(|| {
            let root = std::env::temp_dir().join("abner-plugins");
            sweep(&root);
            root.join(std::process::id().to_string())
        });
        Self {
            dirs,
            shadow,
            copies: 0,
            files: BTreeMap::new(),
            pending: BTreeMap::new(),
            failed: BTreeMap::new(),
            owner: BTreeMap::new(),
            displaced: BTreeMap::new(),
        }
    }

    /// The search path from the environment, reloading if `reload_default` and
    /// `ABNER_PLUGIN_RELOAD` allow.
    pub fn from_env(reload_default: bool) -> Self {
        Self::new(search_path(), reload_enabled(reload_default))
    }

    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }
    pub fn reloads(&self) -> bool {
        self.shadow.is_some()
    }

    fn scan(&self) -> BTreeMap<PathBuf, Stamp> {
        let mut found = BTreeMap::new();
        for dir in &self.dirs {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            let mut here: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| is_library(p)).collect();
            here.sort();
            for path in here {
                if let Some(s) = stamp(&path) {
                    found.entry(path).or_insert(s);
                }
            }
        }
        found
    }

    /// Loads every library in the search path into `registry`. Returns how many
    /// factories were registered.
    pub fn load(&mut self, registry: &mut Registry) -> usize {
        let before = self.owner.len();
        let current = self.scan();
        for (path, stamp) in current {
            self.load_file(&path, stamp, |apply| apply(registry));
        }
        self.owner.len() - before
    }

    /// Picks up libraries that changed, appeared or went since the last look.
    /// A changed file loads once it looks the same twice in a row, so a build
    /// still writing it is not opened half-written. Returns whether the registry
    /// changed. Does nothing unless the loader was made with `reload`.
    pub fn poll(&mut self, registry: &Mutex<Registry>) -> bool {
        if self.shadow.is_none() {
            return false;
        }
        let current = self.scan();
        let mut changed = false;
        let gone: Vec<PathBuf> = self.files.keys().filter(|p| !current.contains_key(*p)).cloned().collect();
        for path in gone {
            let loaded = self.files.remove(&path).expect("listed");
            let mut registry = registry.lock().unwrap_or_else(|p| p.into_inner());
            self.unregister(&path, &loaded.ids, &[], &mut registry);
            eprintln!("abner: plugin library removed: {}", path.display());
            changed = true;
        }
        self.pending.retain(|p, _| current.contains_key(p));
        self.failed.retain(|p, _| current.contains_key(p));
        for (path, stamp) in current {
            let known = self.files.get(&path).is_some_and(|l| l.stamp == stamp) || self.failed.get(&path) == Some(&stamp);
            if known {
                self.pending.remove(&path);
                continue;
            }
            if self.pending.insert(path.clone(), stamp) != Some(stamp) {
                continue; // first sight of this version: look again next poll
            }
            self.pending.remove(&path);
            changed |= self.load_file(&path, stamp, |apply| {
                let mut registry = registry.lock().unwrap_or_else(|p| p.into_inner());
                apply(&mut registry)
            });
        }
        if changed {
            GENERATION.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    /// Polls every `interval` on a thread of its own, for the life of the process.
    pub fn watch(mut self, registry: Arc<Mutex<Registry>>, interval: Duration) {
        if self.shadow.is_none() {
            return;
        }
        let spawned = std::thread::Builder::new().name("plugin-reload".into()).spawn(move || {
            loop {
                std::thread::sleep(interval);
                self.poll(&registry);
            }
        });
        if let Err(e) = spawned {
            eprintln!("abner: plugin reloading is off: {e}");
        }
    }

    /// Opens `path` (from a fresh copy when reloading) and hands `with` a
    /// closure that registers the result, so a caller can take its lock around
    /// registration only. Returns whether the registry changed.
    fn load_file(&mut self, path: &Path, stamp: Stamp, with: impl FnOnce(&mut dyn FnMut(&mut Registry) -> bool) -> bool) -> bool {
        let opened = match self.copy_for_load(path) {
            Ok(from) => unsafe { open(&from) },
            Err(e) => Err(e),
        };
        let mut factories = match opened {
            Ok(f) => f,
            Err(e) => {
                eprintln!("abner: plugin library {} not loaded: {e}", path.display());
                self.failed.insert(path.to_owned(), stamp);
                return false;
            }
        };
        let previous = self.files.remove(path).map(|l| l.ids).unwrap_or_default();
        let mut ids = Vec::new();
        let changed = with(&mut |registry: &mut Registry| {
            let new_ids: Vec<String> = factories.iter().map(|f| f.descriptor().id).collect();
            self.unregister(path, &previous, &new_ids, registry);
            for factory in factories.drain(..) {
                let id = factory.descriptor().id;
                if let Some(other) = self.owner.get(&id).filter(|o| o.as_path() != path) {
                    eprintln!("abner: plugin {id} in {} skipped: {} already provides it", path.display(), other.display());
                    continue;
                }
                match registry.replace(factory) {
                    Ok(Some(old)) if !self.owner.contains_key(&id) => {
                        eprintln!("abner: plugin {id} from {} replaces the built-in one while it is loaded", path.display());
                        self.displaced.insert(id.clone(), old);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("abner: plugin in {} skipped: {e}", path.display());
                        continue;
                    }
                }
                self.owner.insert(id.clone(), path.to_owned());
                ids.push(id);
            }
            true
        });
        eprintln!(
            "abner: {} plugin library {} ({})",
            if previous.is_empty() { "loaded" } else { "reloaded" },
            path.display(),
            ids.join(", ")
        );
        self.failed.remove(path);
        self.files.insert(path.to_owned(), Loaded { stamp, ids });
        changed
    }

    /// Takes `path`'s IDs that are not in `keep` out of the registry, putting
    /// back any factory they displaced.
    fn unregister(&mut self, path: &Path, ids: &[String], keep: &[String], registry: &mut Registry) {
        for id in ids.iter().filter(|id| !keep.contains(id)) {
            if self.owner.get(id).is_some_and(|o| o == path) {
                self.owner.remove(id);
                registry.remove(id);
                if let Some(old) = self.displaced.remove(id) {
                    let _ = registry.replace(old);
                }
            }
        }
    }

    fn copy_for_load(&mut self, path: &Path) -> Result<PathBuf, String> {
        let Some(dir) = &self.shadow else { return Ok(path.to_owned()) };
        std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
        self.copies += 1;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let copy = dir.join(format!("{}-{name}", self.copies));
        std::fs::copy(path, &copy).map_err(|e| format!("copying to {}: {e}", copy.display()))?;
        Ok(copy)
    }
}

/// Removes other processes' reload copies once they are a day old.
fn sweep(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let day = Duration::from_secs(24 * 3600);
    for entry in entries.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > day);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_path_prefers_the_variable_and_adds_the_bundle() {
        let exe = Path::new("/x/target/debug/abner");
        let user = || Some(user_dir(Path::new("/home/u")));
        assert_eq!(
            search_path_for(None, Some(exe), user()),
            [PathBuf::from("/x/target/debug/plugins"), PathBuf::from("/home/u/.config/abner/plugins")]
        );
        assert_eq!(search_path_for(None, Some(exe), None), [PathBuf::from("/x/target/debug/plugins")]);
        let var = std::env::join_paths(["/a", "/b"]).unwrap();
        assert_eq!(search_path_for(Some(var), Some(exe), user()), [PathBuf::from("/a"), PathBuf::from("/b")]);
        let app = Path::new("/Applications/Abner.app/Contents/MacOS/abner-bin");
        assert_eq!(
            search_path_for(Some("/a".into()), Some(app), user()),
            [PathBuf::from("/a"), PathBuf::from("/Applications/Abner.app/Contents/PlugIns")]
        );
        assert_eq!(
            search_path_for(None, Some(app), user()),
            [
                PathBuf::from("/Applications/Abner.app/Contents/MacOS/plugins"),
                PathBuf::from("/home/u/.config/abner/plugins"),
                PathBuf::from("/Applications/Abner.app/Contents/PlugIns"),
            ]
        );
    }
    #[test]
    fn a_file_that_is_not_a_plugin_is_refused_not_fatal() {
        let dir = std::env::temp_dir().join(format!("abner-dylib-junk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("junk.{}", std::env::consts::DLL_EXTENSION)), b"not a library").unwrap();
        let mut registry = Registry::default();
        assert_eq!(Loader::new(vec![dir.clone()], false).load(&mut registry), 0);
        assert!(registry.descriptors().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
