//! `cargo build-plugins [--dylib <name>]... [--install] [cargo build flags]`
//!
//! Builds the processor crates in `plugins/` as dynamic libraries that Abner
//! loads at runtime (docs/DYLIB-PLUGINS.md). Nothing is linked into Abner: the
//! plain `cargo build` binary is the only host binary there is.
//!
//! Cargo resolves dependencies from manifests before anything runs, so a
//! directory of crates cannot be discovered at build time. This helper does
//! the discovery instead: every `plugins/<crate>/Cargo.toml` gets a generated
//! `cdylib` shim under `plugins/.build/dylibs/<name>` that calls
//! `export_plugin!` on the crate's `factories`. The shims are the members of a
//! generated workspace (`plugins/.build`, its own lockfile, seeded from the
//! root `Cargo.lock` so the shared crates resolve as the host's do), built with
//! a real `cargo build`, with whatever flags followed the command, into the
//! repository's `target/` directory.
//!
//! Local plugin entries are gitignored, and the workspace is its own, so a run
//! leaves the committed tree, including the root `Cargo.lock`, untouched.
//! Nothing here knows any plugin by name; the convention a plugin crate meets
//! is one function:
//!
//! ```ignore
//! pub fn factories() -> Vec<Box<dyn abner_processor_api::Factory>>
//! ```
//!
//! A plugin folder may be a symbolic link to a crate kept in its own project;
//! the shim then depends on the link's target, so the crate's relative path
//! dependencies resolve where it really lives.
//!
//! A plugin folder may also hold an `abner-bundle.sh` hook. Its `build` phase
//! exports whatever a plugin's build scripts need (a native runtime's prefix,
//! say); this helper sources the hooks before `cargo build`. A variable already
//! set wins wherever the hook writes `${VAR:-default}`. On macOS its `stage`
//! phase supplies the native libraries that travel with the plugin library.
//!
//! `ABNER_PLUGINS` overrides the plugin directory.
//!
//! Every plugin is built unless `--dylib <name>` (repeatable; `all` for every
//! plugin) or `ABNER_DYLIBS` (names separated by spaces or commas) picks some.
//! A name is the package name, its crate name or the entry's own name in the
//! plugin directory. The libraries are copied to the first folder of
//! `ABNER_PLUGIN_PATH`, or to `plugins/` beside the binary
//! (`target/<profile>/plugins`), where a plain `cargo run` loads them at start
//! and, in a debug build, reloads one when it changes. A run of every plugin
//! removes libraries it no longer builds from that default folder.
//!
//! `--install` copies the libraries to the user's plugin folder instead,
//! `~/.config/abner/plugins` (still the first folder of `ABNER_PLUGIN_PATH` when
//! that is set), where every Abner build and the installed app find them. A run
//! of every plugin also removes the libraries there that it no longer builds.
//! `cargo install-plugins` is `--install --release`. On macOS a plugin whose
//! `abner-bundle.sh` stages native libraries for the app (its `stage` phase)
//! gets them in a `<library>.runtime` folder beside its library instead,
//! reached through the library's rpath.

use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};
use std::process::Command;

const SDK_GIT: &str = "https://github.com/monomadic/abner";

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .context("tools/build-plugins must sit two levels under the repository root")?
        .to_path_buf();
    let configured = std::env::var_os("ABNER_PLUGINS").map(PathBuf::from);
    let plugins = plugin_directory(&root, &std::env::current_dir()?, configured.as_deref());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Options { dylibs: mut wanted, install: to_user, cargo: args } = parse_options(args)?;
    wanted.extend(env_dylibs(std::env::var("ABNER_DYLIBS").ok().as_deref()));
    let every = wanted.is_empty() || wanted.iter().any(|w| w == "all");

    let crates = discover(&plugins, configured.is_none())?;
    // A plugin that names the processor API by a path other than this
    // checkout's is a second copy of the crate: cargo refuses the whole
    // workspace ("package collision"). Libraries build one by one, so such a
    // plugin is left out instead of stopping every other.
    let sdk = root.join("crates/processor-api").canonicalize().context("resolving crates/processor-api")?;
    let (foreign, crates): (Vec<Plugin>, Vec<Plugin>) = crates.into_iter().partition(|c| c.sdk_path.as_ref().is_some_and(|p| p != &sdk));
    for c in &foreign {
        eprintln!(
            "build-plugins: warning: skipping {} uses abner-processor-api from {}, not {}; depend on it by git ({SDK_GIT}) or by this checkout's path",
            c.name,
            c.sdk_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            sdk.display()
        );
    }
    let dylibs = select(crates.iter().collect(), &wanted)?;
    if crates.is_empty() {
        eprintln!("build-plugins: no plugin crates in {}", plugins.display());
        return Ok(());
    }
    eprintln!("build-plugins: {} of {} plugin crate(s) in {}", dylibs.len(), crates.len(), plugins.display());
    for c in &dylibs {
        eprintln!("  {} ({})", c.name, c.path.display());
    }

    let workspace = plugins.join(".build");
    write_workspace(&root, &workspace, &dylibs)?;

    let skipped: Vec<String> = foreign.iter().map(|c| c.entry.clone()).collect();
    let hook_env = build_hook_env(&plugins, &skipped)?;

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let target_dir = root.join("target");
    let build = |selection: &[&Plugin]| {
        Command::new(&cargo)
            .current_dir(&root) // so the repository's .cargo/config.toml applies
            .envs(hook_env.clone())
            .arg("build")
            .arg("--manifest-path")
            .arg(workspace.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target_dir)
            .args(package_selection(selection))
            .args(&args)
            .status()
            .context("failed to run cargo")
    };
    let mut failed: Vec<String> = Vec::new();
    let status = build(&dylibs)?;
    if !status.success() {
        // One plugin that does not compile must not keep the others from
        // installing: build each library alone and install what built.
        if dylibs.len() < 2 {
            std::process::exit(status.code().unwrap_or(1));
        }
        eprintln!("build-plugins: building the {} libraries one by one", dylibs.len());
        for plugin in &dylibs {
            if !build(&[*plugin])?.success() {
                failed.push(plugin.name.clone());
            }
        }
    }

    let out = output_dir(&target_dir, &args);
    let chosen = std::env::var_os("ABNER_PLUGIN_PATH")
        .and_then(|v| std::env::split_paths(&v).find(|p| !p.as_os_str().is_empty()));
    let dest = match (&chosen, to_user) {
        (Some(dir), _) => std::env::current_dir()?.join(dir),
        (None, true) => user_plugin_dir()?,
        (None, false) => out.join("plugins"),
    };
    // A run of every plugin decides the set: a library an earlier run left
    // behind would otherwise keep loading (and be bundled by build-app.sh). A
    // folder the user named is theirs, unless this is an install.
    if every && (chosen.is_none() || to_user) {
        let keep: Vec<String> = dylibs.iter().map(|p| dylib_file(p)).collect();
        prune_libraries(&dest, &keep)?;
    }
    std::fs::create_dir_all(&dest).with_context(|| format!("creating {}", dest.display()))?;
    for plugin in dylibs.iter().filter(|p| !failed.contains(&p.name)) {
        let file = dylib_file(plugin);
        let built = out.join(&file);
        ensure!(built.is_file(), "cargo succeeded but no library at {}", built.display());
        let hook = plugins.join(&plugin.entry).join("abner-bundle.sh");
        install(&built, &dest.join(&file), hook.is_file().then_some(hook.as_path()))?;
        eprintln!("build-plugins: {} -> {}", plugin.name, dest.join(&file).display());
    }
    if chosen.is_none() && !to_user {
        eprintln!("build-plugins: Abner finds these beside its binary; --install puts them in ~/.config/abner/plugins for every build");
    }
    if !failed.is_empty() {
        bail!("{} plugin(s) failed to build, their old libraries left as they were: {}", failed.len(), failed.join(", "));
    }
    Ok(())
}

struct Plugin {
    /// The package name as written in its manifest (may contain `-`).
    name: String,
    /// The entry's own name in the plugin directory (a link's name).
    entry: String,
    path: PathBuf,
    uses_git_sdk: bool,
    /// Where its `abner-processor-api` path dependency resolves, if it has one.
    sdk_path: Option<PathBuf>,
}

impl Plugin {
    fn ident(&self) -> String {
        self.name.replace('-', "_")
    }
}

/// Resolve overrides against the caller's directory before Cargo changes its
/// working directory or interprets generated manifest-relative dependency paths.
fn plugin_directory(root: &Path, cwd: &Path, configured: Option<&Path>) -> PathBuf {
    match configured {
        Some(path) => cwd.join(path),
        None => root.join("plugins"),
    }
}

/// Where a plugin link leads, spelled through the provider's own path.
///
/// Cargo joins a crate's relative path dependencies to the directory it is
/// given without resolving links, and two spellings of one crate collide in
/// the lockfile. A provider checkout that is itself a link (moved to another
/// volume and linked back into the source folder, say) must therefore be named
/// through that link: its `../abner` then reaches the same Abner the shim
/// uses. The link's target is joined to the link's real parent and `..` is
/// removed by name. Should a link inside the target make that spelling lead
/// somewhere else, the fully resolved path is used instead.
fn resolve_link(link: &Path) -> Result<PathBuf> {
    let resolved = std::fs::canonicalize(link)
        .with_context(|| format!("resolving plugin link {}", link.display()))?;
    let target = std::fs::read_link(link)
        .with_context(|| format!("reading plugin link {}", link.display()))?;
    let parent = link
        .parent()
        .context("plugin link has no parent")?
        .canonicalize()
        .with_context(|| format!("resolving the folder of {}", link.display()))?;
    let mut spelled = PathBuf::new();
    for part in parent.join(target).components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                spelled.pop();
            }
            other => spelled.push(other),
        }
    }
    let same = spelled.canonicalize().is_ok_and(|real| real == resolved);
    Ok(if same && !spelled.starts_with(&parent) { spelled } else { resolved })
}

/// Every immediate subdirectory of `dir` holding a `Cargo.toml`, sorted by
/// name. Hidden directories (the generated `.build`) are skipped.
fn discover(dir: &Path, allow_missing: bool) -> Result<Vec<Plugin>> {
    let mut found = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if allow_missing && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(found);
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("reading plugin directory {}", dir.display()));
        }
    };
    for entry in entries {
        let path = entry?.path();
        let hidden = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_none_or(|n| n.starts_with('.'));
        if hidden || !path.is_dir() {
            continue;
        }
        // A plugin kept in its own project is
        // linked here. The shim must name the real directory, or the
        // crate's own relative path dependencies resolve against the link.
        let entry_path = path.clone();
        let linked = path.symlink_metadata()?.file_type().is_symlink();
        let path = if linked {
            resolve_link(&path)?
        } else {
            path.canonicalize()
                .with_context(|| format!("resolving plugin directory {}", path.display()))?
        };
        let manifest = path.join("Cargo.toml");
        if !manifest.is_file() {
            // A link is a plugin someone meant to build. Its target losing the
            // crate (a branch switch in the provider's checkout, say) must not
            // drop it from the build without a word.
            if linked {
                eprintln!(
                    "build-plugins: warning: skipping {}: {} has no Cargo.toml",
                    entry_path.display(),
                    path.display()
                );
            }
            continue;
        }
        let text = std::fs::read_to_string(&manifest)
            .with_context(|| format!("reading {}", manifest.display()))?;
        let doc: toml::Table = text
            .parse()
            .with_context(|| format!("parsing {}", manifest.display()))?;
        let name = doc
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
            .with_context(|| format!("{} has no [package] name", manifest.display()))?
            .to_string();
        let valid = name
            .chars()
            .enumerate()
            .all(|(i, c)| c.is_ascii_alphanumeric() || c == '_' || (c == '-' && i > 0))
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && !name.is_empty();
        ensure!(
            valid,
            "{}: package name {name:?} is not a usable crate name",
            manifest.display()
        );
        ensure!(
            name != "abner" && name != "abner-processor-api",
            "{}: a plugin may not be named {name:?}",
            manifest.display()
        );
        let uses_git_sdk = doc
            .get("dependencies")
            .and_then(|deps| deps.get("abner-processor-api"))
            .and_then(|sdk| sdk.get("git"))
            .and_then(toml::Value::as_str)
            == Some(SDK_GIT);
        let sdk_path = doc
            .get("dependencies")
            .and_then(|deps| deps.get("abner-processor-api"))
            .and_then(|sdk| sdk.get("path"))
            .and_then(toml::Value::as_str)
            .and_then(|rel| path.join(rel).canonicalize().ok());
        let entry = entry_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        found.push(Plugin {
            name,
            entry,
            path,
            uses_git_sdk,
            sdk_path,
        });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    for pair in found.windows(2) {
        if pair[0].ident() == pair[1].ident() {
            bail!(
                "two plugins resolve to the same crate name: {} and {}",
                pair[0].path.display(),
                pair[1].path.display()
            );
        }
    }
    Ok(found)
}

/// The `abner-bundle.sh` hooks of `plugins/*`, in name order: the same set,
/// and the same order, as `packaging/build-app.sh` sources.
fn build_hooks(plugins: &Path, skip: &[String]) -> Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(plugins) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("reading plugin directory {}", plugins.display()));
        }
    };
    let mut hooks = Vec::new();
    for entry in entries {
        let dir = entry?.path();
        let hidden = dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_none_or(|n| n.starts_with('.'));
        let hook = dir.join("abner-bundle.sh");
        let skipped = dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| skip.iter().any(|s| s == n));
        if !hidden && !skipped && hook.is_file() {
            hooks.push(hook);
        }
    }
    hooks.sort();
    Ok(hooks)
}

/// Sources every hook's `build` phase in one bash, as `build-app.sh` does
/// (`source HOOK build PLUGIN_DIR ""`), and returns the variables that came
/// out different from this process's environment.
#[cfg(unix)]
fn build_hook_env(plugins: &Path, skip: &[String]) -> Result<Vec<(std::ffi::OsString, std::ffi::OsString)>> {
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::OsStrExt;

    let hooks = build_hooks(plugins, skip)?;
    if hooks.is_empty() {
        return Ok(Vec::new());
    }
    for hook in &hooks {
        eprintln!("build-plugins: sourcing {} build", hook.display());
    }
    let script = r#"set -e
for hook in "$@"; do source "$hook" build "${hook%/*}" ""; done
env -0"#;
    let output = Command::new("bash")
        .arg("-c")
        .arg(script)
        .arg("bash")
        .args(&hooks)
        .current_dir(plugins)
        .stderr(std::process::Stdio::inherit())
        .output()
        .context("failed to run bash for the plugin build hooks")?;
    ensure!(
        output.status.success(),
        "a plugin build hook failed ({})",
        output.status
    );
    let mut changed = Vec::new();
    for pair in output.stdout.split(|&b| b == 0) {
        let Some(eq) = pair.iter().position(|&b| b == b'=') else {
            continue;
        };
        let (name, value) = (
            OsStr::from_bytes(&pair[..eq]),
            OsStr::from_bytes(&pair[eq + 1..]),
        );
        // bash's own bookkeeping, not anything a hook exported.
        if matches!(name.as_bytes(), b"PWD" | b"OLDPWD" | b"SHLVL" | b"_") {
            continue;
        }
        if std::env::var_os(name).as_deref() != Some(value) {
            changed.push((OsString::from(name), OsString::from(value)));
        }
    }
    Ok(changed)
}

#[cfg(not(unix))]
fn build_hook_env(plugins: &Path, skip: &[String]) -> Result<Vec<(std::ffi::OsString, std::ffi::OsString)>> {
    ensure!(
        build_hooks(plugins, skip)?.is_empty(),
        "plugin build hooks (abner-bundle.sh) need a Unix shell"
    );
    Ok(Vec::new())
}

/// Writes the generated workspace: one `cdylib` shim per plugin, and a virtual
/// manifest naming them, each only when its text changes, so an unchanged
/// plugin set does not invalidate cargo's fingerprint. A workspace with no
/// lockfile yet starts from the root `Cargo.lock`, so the crates the host and
/// the plugins share (the processor API's own dependencies) resolve to the
/// versions the host was built with.
fn write_workspace(root: &Path, workspace: &Path, dylibs: &[&Plugin]) -> Result<()> {
    let version = std::fs::read_to_string(root.join("Cargo.toml"))?
        .parse::<toml::Table>()?
        .get("package")
        .and_then(|p| p.get("version"))
        .and_then(|v| v.as_str())
        .unwrap_or("0.0.0")
        .to_string();

    let path_dep = |p: &Path| {
        toml::Value::Table(toml::Table::from_iter([(
            "path".to_string(),
            toml::Value::String(p.to_string_lossy().into_owned()),
        )]))
    };
    let mut manifest = toml::Table::new();
    // Its own workspace: never a member of a parent, so its lockfile stays here.
    let members = dylibs.iter().map(|p| toml::Value::String(format!("dylibs/{}", p.name))).collect();
    manifest.insert(
        "workspace".into(),
        toml::Value::Table(toml::Table::from_iter([
            ("resolver".to_string(), toml::Value::String("3".into())),
            ("members".to_string(), toml::Value::Array(members)),
        ])),
    );
    if dylibs.iter().any(|plugin| plugin.uses_git_sdk) {
        let sdk = toml::Table::from_iter([(
            "abner-processor-api".into(),
            path_dep(&root.join("crates/processor-api")),
        )]);
        let patch = toml::Table::from_iter([(SDK_GIT.into(), toml::Value::Table(sdk))]);
        manifest.insert("patch".into(), toml::Value::Table(patch));
    }
    // Profiles come from the workspace root only, so abner's are repeated.
    let profiles: toml::Table = r#"
        [dev]
        opt-level = 1
        [dev.package."*"]
        opt-level = 2
    "#
    .parse()?;
    manifest.insert("profile".into(), toml::Value::Table(profiles));
    let manifest_text = format!(
        "# Generated by `cargo build-plugins`; edits are overwritten.\n{}",
        toml::to_string(&manifest)?
    );

    std::fs::create_dir_all(workspace)?;
    write_if_changed(&workspace.join("Cargo.toml"), &manifest_text)?;
    let lock = workspace.join("Cargo.lock");
    let host_lock = root.join("Cargo.lock");
    if !lock.exists() && host_lock.is_file() {
        std::fs::copy(&host_lock, &lock).with_context(|| format!("seeding {}", lock.display()))?;
    }
    for plugin in dylibs {
        write_dylib_shim(root, &workspace.join("dylibs").join(&plugin.name), plugin, &version)?;
    }
    Ok(())
}

/// The `cdylib` that exports one plugin's factories.
fn write_dylib_shim(root: &Path, dir: &Path, plugin: &Plugin, version: &str) -> Result<()> {
    let path_dep = |p: &Path| toml::Value::Table(toml::Table::from_iter([(
        "path".to_string(),
        toml::Value::String(p.to_string_lossy().into_owned()),
    )]));
    let manifest: toml::Table = toml::Table::from_iter([
        (
            "package".to_string(),
            toml::Value::Table(toml::Table::from_iter([
                ("name".to_string(), toml::Value::String(format!("abner-plugin-{}", plugin.name))),
                ("version".to_string(), toml::Value::String(version.into())),
                ("edition".to_string(), toml::Value::String("2024".into())),
                ("publish".to_string(), toml::Value::Boolean(false)),
            ])),
        ),
        (
            "lib".to_string(),
            toml::Value::Table(toml::Table::from_iter([(
                "crate-type".to_string(),
                toml::Value::Array(vec![toml::Value::String("cdylib".into())]),
            )])),
        ),
        (
            "dependencies".to_string(),
            toml::Value::Table(toml::Table::from_iter([
                ("abner-processor-api".to_string(), path_dep(&root.join("crates/processor-api"))),
                (plugin.name.clone(), path_dep(&plugin.path)),
            ])),
        ),
    ]);
    std::fs::create_dir_all(dir.join("src"))?;
    // Room in the load commands for the rpaths an install adds to a library
    // with native runtime libraries (`stage_runtime`); ld leaves too little.
    write_if_changed(
        &dir.join("build.rs"),
        "// Generated by `cargo build-plugins`; edits are overwritten.\n\
         fn main() {\n    \
         if std::env::var(\"CARGO_CFG_TARGET_OS\").as_deref() == Ok(\"macos\") {\n        \
         println!(\"cargo:rustc-cdylib-link-arg=-Wl,-headerpad_max_install_names\");\n    \
         }\n}\n",
    )?;
    write_if_changed(
        &dir.join("Cargo.toml"),
        &format!("# Generated by `cargo build-plugins`; edits are overwritten.\n{}", toml::to_string(&manifest)?),
    )?;
    write_if_changed(
        &dir.join("src/lib.rs"),
        &format!(
            "//! Generated by `cargo build-plugins`; edits are overwritten.\n\
             abner_processor_api::export_plugin!({}::factories);\n",
            plugin.ident()
        ),
    )
}

/// The file name cargo gives a plugin's shim library on this platform.
fn dylib_file(plugin: &Plugin) -> String {
    format!(
        "{}abner_plugin_{}.{}",
        std::env::consts::DLL_PREFIX,
        plugin.ident(),
        std::env::consts::DLL_EXTENSION
    )
}

/// The user's plugin folder, `~/.config/abner/plugins`: the one Abner searches
/// after `plugins/` beside its binary (crates/dylib-plugins `user_dir`).
fn user_plugin_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).context("--install needs HOME")?;
    Ok(PathBuf::from(home).join(".config").join("abner").join("plugins"))
}

/// The folder of native libraries that travels with a plugin library.
fn runtime_dir(library: &Path) -> PathBuf {
    let mut name = library.file_name().unwrap_or_default().to_os_string();
    name.push(".runtime");
    library.with_file_name(name)
}

/// Removes the plugin libraries this helper writes (`*abner_plugin_*`) from
/// `dir`, except `keep`, with their runtime folders.
fn prune_libraries(dir: &Path, keep: &[String]) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(()) };
    let suffix = format!(".{}", std::env::consts::DLL_EXTENSION);
    for entry in entries {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if name.contains("abner_plugin_") && name.ends_with(&suffix) && !keep.iter().any(|k| k == name) {
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
            let runtime = runtime_dir(&path);
            if runtime.is_dir() {
                std::fs::remove_dir_all(&runtime).with_context(|| format!("removing {}", runtime.display()))?;
            }
            eprintln!("build-plugins: removed {} (no longer built as a library)", path.display());
        }
    }
    Ok(())
}

fn env_dylibs(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or("")
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Copies through a temporary name and renames over `dest`: a running Abner
/// never sees a half-written library, and the file it may have mapped is left
/// alone instead of rewritten in place. `hook` is the plugin's
/// `abner-bundle.sh`, whose native libraries go beside the library.
fn install(built: &Path, dest: &Path, hook: Option<&Path>) -> Result<()> {
    let tmp = dest.with_extension("partial");
    std::fs::copy(built, &tmp).with_context(|| format!("copying {} to {}", built.display(), tmp.display()))?;
    if let Some(hook) = hook
        && let Err(error) = stage_runtime(hook, &tmp, &runtime_dir(dest))
    {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    std::fs::rename(&tmp, dest).with_context(|| format!("installing {}", dest.display()))
}

/// Runs the hook's `build` and `stage` phases against a scratch bundle, as
/// `packaging/build-app.sh` would against the app's `Contents`. What it puts in
/// `Frameworks` and `Resources` becomes `runtime`, and `library` (the copy about
/// to be installed) gets rpaths to it: `@loader_path/<name>.runtime`, and the
/// absolute path for the copy a reloading Abner loads from its shadow folder.
/// A hook that stages nothing leaves the library as it is.
#[cfg(target_os = "macos")]
fn stage_runtime(hook: &Path, library: &Path, runtime: &Path) -> Result<()> {
    let script = r#"set -euo pipefail
hook=$1 lib=$2 runtime=$3
contents=$(mktemp -d "${TMPDIR:-/tmp}/abner-runtime.XXXXXXXX")
trap 'rm -rf "$contents"' EXIT
mkdir -p "$contents/Frameworks" "$contents/Resources"
source "$hook" build "${hook%/*}" ""
source "$hook" stage "${hook%/*}" "$contents"
if [ -z "$(ls -A "$contents/Frameworks" "$contents/Resources")" ]; then
  rm -rf "$runtime"
  exit 0
fi
trap 'rm -rf "$contents" "$runtime.partial"' EXIT
rm -rf "$runtime.partial"
mkdir -p "$runtime.partial"
cp -RL "$contents/Resources/." "$contents/Frameworks/." "$runtime.partial/"
chmod -R u+w "$runtime.partial"
for dylib in "$runtime.partial"/*.dylib; do
  [ -e "$dylib" ] || continue
  install_name_tool -add_rpath "@loader_path/." "$dylib" 2>/dev/null || true
  codesign --force --sign - "$dylib"
done
install_name_tool -add_rpath "@loader_path/${runtime##*/}" -add_rpath "$runtime" "$lib"
codesign --force --sign - "$lib"
rm -rf "$runtime"
mv "$runtime.partial" "$runtime"
echo "build-plugins: native runtime -> $runtime" >&2
"#;
    let status = Command::new("bash")
        .arg("-c")
        .arg(script)
        .arg("bash")
        .args([hook, library, runtime])
        .status()
        .context("failed to run bash for a plugin's runtime libraries")?;
    ensure!(status.success(), "staging {}'s runtime libraries failed ({status})", hook.display());
    Ok(())
}

/// The hooks stage for a macOS app bundle; elsewhere a library takes its
/// native dependencies from the system.
#[cfg(not(target_os = "macos"))]
fn stage_runtime(_hook: &Path, _library: &Path, _runtime: &Path) -> Result<()> {
    Ok(())
}

struct Options {
    /// The plugins to build; empty means every one.
    dylibs: Vec<String>,
    /// Copy the libraries to the user's plugin folder.
    install: bool,
    /// Everything else, passed to `cargo build`.
    cargo: Vec<String>,
}

fn parse_options(args: Vec<String>) -> Result<Options> {
    let mut o = Options { dylibs: Vec::new(), install: false, cargo: Vec::new() };
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--install" => o.install = true,
            "--dylib" => o.dylibs.push(it.next().context("--dylib needs a plugin name, or all")?),
            // Every plugin is a library now; the flag from before is harmless.
            "--dylibs-only" => {}
            "--cli" => bail!("plugins are no longer linked into a launcher; build the CLI with `cargo process-cli` and it loads the libraries"),
            _ => match a.strip_prefix("--dylib=") {
                Some(name) => o.dylibs.push(name.to_owned()),
                None => o.cargo.push(a),
            },
        }
    }
    Ok(o)
}

/// The plugins to build (`wanted`, by package name, crate name or the entry's
/// name in the plugin directory; empty or `all` for every one).
fn select<'a>(crates: Vec<&'a Plugin>, wanted: &[String]) -> Result<Vec<&'a Plugin>> {
    let all = wanted.is_empty() || wanted.iter().any(|w| w == "all");
    for w in wanted.iter().filter(|w| *w != "all") {
        ensure!(
            crates.iter().any(|c| &c.name == w || &c.ident() == w || &c.entry == w),
            "--dylib {w}: no such plugin (have: {})",
            crates.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")
        );
    }
    Ok(crates.into_iter().filter(|c| all || wanted.iter().any(|w| w == &c.name || *w == c.ident() || w == &c.entry)).collect())
}

/// The shim packages `cargo build` builds.
fn package_selection(dylibs: &[&Plugin]) -> Vec<String> {
    dylibs.iter().flat_map(|p| ["-p".into(), format!("abner-plugin-{}", p.name)]).collect()
}

fn write_if_changed(path: &Path, text: &str) -> Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// Where `cargo build` puts the libraries, from the flags that pick the profile
/// and target directory layout.
fn output_dir(target_dir: &Path, args: &[String]) -> PathBuf {
    let mut profile = "debug".to_string();
    let mut triple = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--release" | "-r" => profile = "release".into(),
            "--profile" => {
                if let Some(p) = it.next() {
                    profile = if p == "dev" || p == "test" {
                        "debug".into()
                    } else if p == "bench" {
                        "release".into()
                    } else {
                        p.clone()
                    };
                }
            }
            "--target" => triple = it.next().cloned(),
            _ => {
                if let Some(p) = a.strip_prefix("--profile=") {
                    profile = if p == "dev" || p == "test" {
                        "debug".into()
                    } else if p == "bench" {
                        "release".into()
                    } else {
                        p.into()
                    };
                } else if let Some(t) = a.strip_prefix("--target=") {
                    triple = Some(t.into());
                }
            }
        }
    }
    let mut dir = target_dir.to_path_buf();
    if let Some(t) = triple {
        dir.push(t);
    }
    dir.join(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "abner-composition-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn build_hooks_export_like_the_packager() {
        let f = Fixture::new();
        let plugins = f.0.join("plugins");
        let provider = f.0.join("provider");
        std::fs::create_dir_all(&provider).unwrap();
        std::fs::create_dir(&plugins).unwrap();
        // The packager's calling convention: phase, the plugin entry, contents.
        std::fs::write(
            provider.join("abner-bundle.sh"),
            "case \"$1\" in build)\n  export HOOK_DIR=\"$(cd -P \"$2\" && pwd -P)\"\n  export HOOK_KEEP=\"${HOOK_KEEP:-default}\"\n  ;;\nesac\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&provider, plugins.join("linked")).unwrap();
        std::fs::create_dir(plugins.join(".build")).unwrap();
        std::fs::write(plugins.join(".build/abner-bundle.sh"), "exit 1\n").unwrap();

        let env = build_hook_env(&plugins, &[]).unwrap();
        let get = |k: &str| {
            env.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| PathBuf::from(v))
        };
        assert_eq!(get("HOOK_DIR"), Some(provider.canonicalize().unwrap()));
        assert_eq!(get("HOOK_KEEP"), Some(PathBuf::from("default")));
        assert!(get("PWD").is_none() && get("SHLVL").is_none());
    }
    #[test]
    fn every_plugin_gets_a_shim_and_nothing_is_linked() {
        let f = Fixture::new();
        let plugins = [
            Plugin { name: "other".into(), entry: "other".into(), path: f.0.join("a"), uses_git_sdk: false, sdk_path: None },
            Plugin { name: "as-lib".into(), entry: "lib-link".into(), path: f.0.join("b"), uses_git_sdk: true, sdk_path: None },
        ];
        assert_eq!(select(plugins.iter().collect(), &[]).unwrap().len(), 2, "no names = every plugin");
        assert_eq!(select(plugins.iter().collect(), &["all".into()]).unwrap().len(), 2);
        let dylibs = select(plugins.iter().collect(), &["as_lib".into()]).unwrap();
        assert_eq!(dylibs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["as-lib"]);
        assert!(select(plugins.iter().collect(), &["nope".into()]).is_err());
        let workspace = f.0.join(".build");
        std::fs::write(f.0.join("Cargo.toml"), "[package]\nversion = \"1.0.0\"\n").unwrap();
        std::fs::write(f.0.join("Cargo.lock"), "# host lock\n").unwrap();
        write_workspace(&f.0, &workspace, &dylibs).unwrap();
        assert!(!workspace.join("src").exists(), "no launcher");
        let manifest: toml::Table = std::fs::read_to_string(workspace.join("Cargo.toml")).unwrap().parse().unwrap();
        assert!(manifest.get("package").is_none() && manifest.get("dependencies").is_none(), "a virtual workspace");
        assert_eq!(manifest["workspace"]["members"].as_array().unwrap()[0].as_str(), Some("dylibs/as-lib"));
        assert!(manifest["patch"][SDK_GIT].get("abner-processor-api").is_some(), "the shim's plugin uses the git SDK");
        assert_eq!(std::fs::read_to_string(workspace.join("Cargo.lock")).unwrap(), "# host lock\n", "seeded from the host");
        std::fs::write(workspace.join("Cargo.lock"), "# own lock\n").unwrap();
        write_workspace(&f.0, &workspace, &dylibs).unwrap();
        assert_eq!(std::fs::read_to_string(workspace.join("Cargo.lock")).unwrap(), "# own lock\n", "never overwritten");
        let shim = std::fs::read_to_string(workspace.join("dylibs/as-lib/src/lib.rs")).unwrap();
        assert!(shim.contains("export_plugin!(as_lib::factories)"));
        let shim: toml::Table = std::fs::read_to_string(workspace.join("dylibs/as-lib/Cargo.toml")).unwrap().parse().unwrap();
        assert_eq!(shim["lib"]["crate-type"].as_array().unwrap()[0].as_str(), Some("cdylib"));
        assert_eq!(package_selection(&dylibs), ["-p", "abner-plugin-as-lib"]);
    }
    #[test]
    fn libraries_are_named_by_entry_too_and_stale_ones_pruned() {
        let f = Fixture::new();
        let plugins = [Plugin { name: "pkg-name".into(), entry: "short".into(), path: f.0.join("a"), uses_git_sdk: false, sdk_path: None }];
        let dylibs = select(plugins.iter().collect(), &["short".into()]).unwrap();
        assert_eq!(dylibs.len(), 1);
        assert_eq!(env_dylibs(Some(" short, other  x")), ["short", "other", "x"]);
        let ext = std::env::consts::DLL_EXTENSION;
        let keep = dylib_file(&plugins[0]);
        for name in [keep.clone(), format!("libabner_plugin_old.{ext}"), format!("libunrelated.{ext}")] {
            std::fs::write(f.0.join(name), b"").unwrap();
        }
        let old_runtime = runtime_dir(&f.0.join(format!("libabner_plugin_old.{ext}")));
        assert_eq!(old_runtime.file_name().unwrap().to_str().unwrap(), format!("libabner_plugin_old.{ext}.runtime"));
        std::fs::create_dir(&old_runtime).unwrap();
        std::fs::write(old_runtime.join(format!("libnative.{ext}")), b"").unwrap();
        prune_libraries(&f.0, std::slice::from_ref(&keep)).unwrap();
        assert!(f.0.join(&keep).exists() && f.0.join(format!("libunrelated.{ext}")).exists());
        assert!(!f.0.join(format!("libabner_plugin_old.{ext}")).exists() && !old_runtime.exists());
    }
    #[test]
    fn options_take_dylib_flags_and_pass_the_rest_to_cargo() {
        let o = parse_options(["--release", "--dylib", "x", "--dylib=y", "--dylibs-only"].map(String::from).to_vec()).unwrap();
        assert_eq!((o.dylibs, o.cargo), (vec!["x".to_string(), "y".into()], vec!["--release".to_string()]));
        assert!(parse_options(vec!["--cli".into()]).is_err(), "there is no launcher to build");
        let o = parse_options(["--install", "--dylib", "all"].map(String::from).to_vec()).unwrap();
        assert!(o.install && o.cargo.is_empty());
    }
    #[test]
    fn a_path_dependency_on_the_api_is_resolved() {
        let f = Fixture::new();
        let plugins = f.0.join("plugins");
        std::fs::create_dir_all(plugins.join("p/src")).unwrap();
        std::fs::create_dir_all(f.0.join("elsewhere/processor-api")).unwrap();
        std::fs::write(
            plugins.join("p/Cargo.toml"),
            "[package]\nname = \"p\"\nversion = \"0.1.0\"\n[dependencies]\nabner-processor-api = { path = \"../../elsewhere/processor-api\" }\n",
        )
        .unwrap();
        let found = discover(&plugins, false).unwrap();
        assert_eq!(found[0].sdk_path, Some(f.0.join("elsewhere/processor-api").canonicalize().unwrap()));
    }
    #[test]
    fn no_hooks_no_shell() {
        let f = Fixture::new();
        assert!(build_hook_env(&f.0.join("missing"), &[]).unwrap().is_empty());
    }
    #[test]
    fn a_link_without_a_crate_is_skipped() {
        let f = Fixture::new();
        let plugins = f.0.join("plugins");
        std::fs::create_dir_all(f.0.join("emptied")).unwrap();
        std::fs::create_dir(&plugins).unwrap();
        std::os::unix::fs::symlink(f.0.join("emptied"), plugins.join("gone")).unwrap();
        assert!(discover(&plugins, false).unwrap().is_empty());
    }
    #[test]
    fn relative_override_emits_absolute_dependency_and_workspace_paths() {
        let f = Fixture::new();
        let root = f.0.join("host");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"example-host\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let plugins = plugin_directory(&root, &f.0, Some(Path::new("local-plugins")));
        let crate_dir = plugins.join("example");
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"example-effect\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let crates = discover(&plugins, false).unwrap();
        let workspace = plugins.join(".build");
        write_workspace(&root, &workspace, &crates.iter().collect::<Vec<_>>()).unwrap();
        assert!(workspace.is_absolute());
        let shim = workspace.join("dylibs/example-effect");
        let manifest: toml::Table = std::fs::read_to_string(shim.join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
        let emitted = Path::new(
            manifest["dependencies"]["example-effect"]["path"]
                .as_str()
                .unwrap(),
        );
        assert!(emitted.is_absolute());
        assert_eq!(shim.join(emitted), crate_dir.canonicalize().unwrap());
        assert!(shim.join(emitted).join("Cargo.toml").is_file());
        let workspace: toml::Table = std::fs::read_to_string(workspace.join("Cargo.toml")).unwrap().parse().unwrap();
        assert!(!workspace.contains_key("patch"));
    }
    #[cfg(unix)]
    #[test]
    fn linked_provider_uses_its_own_directory_and_the_host_sdk() {
        let f = Fixture::new();
        let provider = f.0.join("provider");
        let plugins = f.0.join("plugins");
        std::fs::create_dir(&provider).unwrap();
        std::fs::create_dir(&plugins).unwrap();
        std::fs::write(f.0.join("Cargo.toml"), "[package]\nversion = \"0.1.0\"\n").unwrap();
        std::fs::write(
            provider.join("Cargo.toml"),
            format!(
                "[package]\nname = \"example-effect\"\n[dependencies]\n\
                 abner-processor-api = {{ git = \"{SDK_GIT}\", rev = \"example\" }}\n"
            ),
        )
        .unwrap();
        std::os::unix::fs::symlink(&provider, plugins.join("linked")).unwrap();

        let crates = discover(&plugins, false).unwrap();
        // An absolute link is kept as written: the provider named the way it was linked.
        assert_eq!(crates[0].path, provider);
        let workspace = plugins.join(".build");
        write_workspace(&f.0, &workspace, &crates.iter().collect::<Vec<_>>()).unwrap();
        let manifest: toml::Table = std::fs::read_to_string(workspace.join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
        let shim: toml::Table = std::fs::read_to_string(workspace.join("dylibs/example-effect/Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            manifest["patch"][SDK_GIT]["abner-processor-api"],
            shim["dependencies"]["abner-processor-api"]
        );
    }
    #[test]
    fn a_linked_plugin_is_emitted_at_its_real_directory() {
        let f = Fixture::new();
        let real = f.0.join("elsewhere").join("example");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(
            real.join("Cargo.toml"),
            "[package]\nname = \"example-effect\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let plugins = f.0.join("plugins");
        std::fs::create_dir(&plugins).unwrap();
        std::os::unix::fs::symlink(Path::new("../elsewhere/example"), plugins.join("example"))
            .unwrap();
        let crates = discover(&plugins, false).unwrap();
        assert_eq!(crates.len(), 1);
        assert_eq!(crates[0].path, std::fs::canonicalize(&real).unwrap());
        assert!(
            !crates[0].path.starts_with(&plugins),
            "the link itself must not be the dependency path"
        );
    }
    #[cfg(unix)]
    #[test]
    fn a_plugin_in_a_linked_checkout_is_named_through_the_link() {
        // ~/src/kit -> /Volumes/x/kit: the adapter's ../../host must stay in ~/src.
        let f = Fixture::new();
        let volume = f.0.join("volume").join("kit").join("probes").join("adapter");
        std::fs::create_dir_all(&volume).unwrap();
        std::fs::write(
            volume.join("Cargo.toml"),
            "[package]\nname = \"example-effect\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let src = f.0.join("src");
        let plugins = src.join("host").join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::os::unix::fs::symlink(f.0.join("volume").join("kit"), src.join("kit")).unwrap();
        std::os::unix::fs::symlink(
            Path::new("../../kit/probes/adapter"),
            plugins.join("adapter"),
        )
        .unwrap();
        let crates = discover(&plugins, false).unwrap();
        let src = src.canonicalize().unwrap();
        assert_eq!(crates[0].path, src.join("kit").join("probes").join("adapter"));
    }
    #[test]
    fn absolute_override_is_preserved() {
        let f = Fixture::new();
        assert_eq!(
            plugin_directory(Path::new("/unused"), Path::new("/different"), Some(&f.0)),
            f.0
        );
    }
    #[test]
    fn only_missing_default_directory_is_optional() {
        let f = Fixture::new();
        let dir = plugin_directory(&f.0, Path::new("/unused"), None);
        assert_eq!(dir, f.0.join("plugins"));
        assert!(discover(&dir, true).unwrap().is_empty());
        let error = discover(&dir, false)
            .err()
            .expect("explicit missing directory must fail");
        assert!(error.to_string().contains(&dir.display().to_string()));
    }
    #[test]
    fn invalid_directory_errors_are_never_treated_as_empty() {
        let f = Fixture::new();
        let file = f.0.join("not-a-directory");
        std::fs::write(&file, "fixture").unwrap();
        for allow_missing in [false, true] {
            let error = discover(&file, allow_missing)
                .err()
                .expect("file is not a plugin directory");
            assert!(error.to_string().contains(&file.display().to_string()));
        }
    }
    #[test]
    fn existing_empty_directory_is_valid() {
        let f = Fixture::new();
        assert!(discover(&f.0, false).unwrap().is_empty());
    }
}
