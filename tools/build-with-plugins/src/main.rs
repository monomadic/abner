//! `cargo build-with-plugins [--cli] [cargo build flags]`
//! `--cli` composes the shared headless processing frontend instead of the GUI.
//!
//! Cargo resolves dependencies from manifests before anything runs, so a
//! directory of crates cannot be discovered at build time. This helper does
//! the discovery instead: every `plugins/<crate>/Cargo.toml` becomes a path
//! dependency of a GENERATED launcher package under `plugins/.launcher`, whose
//! `main` registers each crate's `factories()` and calls `abner::run`. The
//! launcher is then built with a real `cargo build`, with whatever flags
//! followed the command, into the repository's `target/` directory, so the
//! abner library compiles once for both the plain and the composed build.
//!
//! Local plugin entries are gitignored, and the launcher is its own package (an empty
//! `[workspace]` table) with its own lockfile, so a run leaves the committed
//! tree, including the root `Cargo.lock`, untouched. Nothing here knows any
//! plugin by name; the convention a plugin crate meets is one function:
//!
//! ```ignore
//! pub fn factories() -> Vec<Box<dyn abner_processor_api::Factory>>
//! ```
//!
//! A plugin folder may be a symbolic link to a crate kept in its own project;
//! the launcher then depends on the link's target, so the crate's relative
//! path dependencies resolve where it really lives.
//!
//! A plugin folder may also hold an `abner-bundle.sh`, the hook that
//! `packaging/build-app.sh --with-plugins` sources. Its `build` phase exports
//! whatever a plugin's build scripts need (a native runtime's prefix, say);
//! this helper sources the same hooks before `cargo build`, so the bare
//! command and the packager build with the same environment. A variable
//! already set wins wherever the hook writes `${VAR:-default}`.
//!
//! `ABNER_PLUGINS` overrides the plugin directory.
//!
//! `--dylib <name>` (repeatable; `all` for every plugin) builds that plugin as a
//! dynamic library instead of linking it in: a generated `cdylib` shim under
//! `plugins/.launcher/dylibs/<name>` calls `export_plugin!` on the crate's
//! `factories`, in the launcher's own workspace, so it resolves the same
//! dependency versions and processor API as the launcher. The library is copied
//! to the first folder of `ABNER_PLUGIN_PATH`, or to `plugins/` beside the binary,
//! where Abner loads it at start and, in a debug build, reloads it when it
//! changes. `--dylibs-only` rebuilds just the libraries, for a running Abner to
//! pick up (docs/DYLIB-PLUGINS.md). `ABNER_DYLIBS` adds names the same way, and
//! names may also be the entry's own name in the plugin directory. A full run
//! removes libraries it no longer builds from the default folder.
//!
//! `--install` copies the libraries to the user's plugin folder instead,
//! `~/.config/abner/plugins` (still the first folder of `ABNER_PLUGIN_PATH` when
//! that is set), where every Abner build and the installed app find them. With
//! `--dylib all` it also removes the libraries there that the run no longer
//! builds. `cargo install-plugins` is `--install --dylib all --dylibs-only
//! --release`. On macOS a plugin whose `abner-bundle.sh` stages native
//! libraries for the app (its `stage` phase) gets them in a `<library>.runtime`
//! folder beside its library instead, reached through the library's rpath.

use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};
use std::process::Command;

const LAUNCHER_NAME: &str = "abner-with-plugins";
const SDK_GIT: &str = "https://github.com/monomadic/abner";

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .context("tools/build-with-plugins must sit two levels under the repository root")?
        .to_path_buf();
    let configured = std::env::var_os("ABNER_PLUGINS").map(PathBuf::from);
    let plugins = plugin_directory(&root, &std::env::current_dir()?, configured.as_deref());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Options { cli, dylibs: mut wanted, dylibs_only, install: to_user, cargo: args } = parse_options(args)?;
    // ABNER_DYLIBS: the same names as --dylib, separated by spaces or commas,
    // so a script (and build-app.sh) can keep its set without new flags.
    wanted.extend(env_dylibs(std::env::var("ABNER_DYLIBS").ok().as_deref()));

    let mut crates = discover(&plugins, configured.is_none())?;
    // A plugin that names the processor API by a path other than this
    // checkout's is a second copy of the crate: cargo refuses the whole
    // workspace ("package collision"). Libraries build one by one, so such a
    // plugin is left out of a library-only run instead of stopping every other.
    let sdk = root.join("crates/processor-api").canonicalize().context("resolving crates/processor-api")?;
    let (foreign, ok): (Vec<Plugin>, Vec<Plugin>) = crates.into_iter().partition(|c| c.sdk_path.as_ref().is_some_and(|p| p != &sdk));
    crates = ok;
    for c in &foreign {
        let message = format!(
            "{} uses abner-processor-api from {}, not {}; depend on it by git ({SDK_GIT}) or by this checkout's path",
            c.name,
            c.sdk_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            sdk.display()
        );
        ensure!(dylibs_only, "{message}");
        eprintln!("build-with-plugins: warning: skipping {message}");
    }
    let (dylibs, linked) = split_dylibs(crates.iter().collect(), &wanted)?;
    ensure!(!dylibs_only || !dylibs.is_empty(), "--dylibs-only needs at least one --dylib");
    ensure!(!to_user || !wanted.is_empty(), "--install copies plugin libraries; name them with --dylib (or all)");
    if crates.is_empty() {
        eprintln!(
            "build-with-plugins: no external plugin crates in {}",
            plugins.display()
        );
    } else {
        eprintln!(
            "build-with-plugins: {} plugin crate(s) in {}",
            crates.len(),
            plugins.display()
        );
        for c in &crates {
            eprintln!("  {} ({})", c.name, c.path.display());
        }
    }

    let launcher = plugins.join(if cli { ".cli-launcher" } else { ".launcher" });
    write_launcher_full(&root, &launcher, &linked, &dylibs, cli)?;

    let skipped: Vec<String> = foreign.iter().map(|c| c.entry.clone()).collect();
    let hook_env = build_hook_env(&plugins, &skipped)?;

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let target_dir = root.join("target");
    let status = Command::new(&cargo)
        .current_dir(&root) // so the repository's .cargo/config.toml (PKG_CONFIG_PATH) applies
        .envs(hook_env.clone())
        .arg("build")
        .arg("--manifest-path")
        .arg(launcher.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .args(package_selection(&dylibs, dylibs_only))
        .args(&args)
        .status()
        .context("failed to run cargo")?;
    let mut failed: Vec<String> = Vec::new();
    if !status.success() {
        // One plugin that does not compile must not keep the others from
        // installing: build each library alone and install what built.
        if !dylibs_only || dylibs.len() < 2 {
            std::process::exit(status.code().unwrap_or(1));
        }
        eprintln!("build-with-plugins: building the {} libraries one by one", dylibs.len());
        for plugin in &dylibs {
            let one = Command::new(&cargo)
                .current_dir(&root)
                .envs(hook_env.clone())
                .arg("build")
                .arg("--manifest-path")
                .arg(launcher.join("Cargo.toml"))
                .arg("--target-dir")
                .arg(&target_dir)
                .args(package_selection(&[*plugin], true))
                .args(&args)
                .status()
                .context("failed to run cargo")?;
            if !one.success() {
                failed.push(plugin.name.clone());
            }
        }
    }

    let bin = output_binary(&target_dir, &args);
    let chosen = std::env::var_os("ABNER_PLUGIN_PATH")
        .and_then(|v| std::env::split_paths(&v).find(|p| !p.as_os_str().is_empty()));
    let dest = match (&chosen, to_user) {
        (Some(dir), _) => std::env::current_dir()?.join(dir),
        (None, true) => user_plugin_dir()?,
        (None, false) => bin.with_file_name("plugins"),
    };
    // A whole composition decides the set: libraries an earlier run left in
    // the default folder would otherwise load (and override what is now
    // linked in) and be bundled by build-app.sh. A folder the user named is
    // theirs, and --dylibs-only touches only what it builds. An install of
    // every plugin decides the user folder's set the same way.
    let every = wanted.iter().any(|w| w == "all");
    if (!dylibs_only && chosen.is_none() && !to_user) || (to_user && every) {
        let keep: Vec<String> = dylibs.iter().map(|p| dylib_file(p)).collect();
        prune_libraries(&dest, &keep)?;
    }
    if !dylibs.is_empty() {
        std::fs::create_dir_all(&dest).with_context(|| format!("creating {}", dest.display()))?;
        for plugin in dylibs.iter().filter(|p| !failed.contains(&p.name)) {
            let file = dylib_file(plugin);
            let built = bin.with_file_name(&file);
            ensure!(built.is_file(), "cargo succeeded but no library at {}", built.display());
            let hook = plugins.join(&plugin.entry).join("abner-bundle.sh");
            install(&built, &dest.join(&file), hook.is_file().then_some(hook.as_path()))?;
            eprintln!("build-with-plugins: {} -> {}", plugin.name, dest.join(&file).display());
        }
        if chosen.is_none() && !to_user {
            eprintln!("build-with-plugins: Abner finds these beside its binary; --install puts them in ~/.config/abner/plugins for every build");
        }
    }
    if !failed.is_empty() {
        bail!("{} plugin(s) failed to build, their old libraries left as they were: {}", failed.len(), failed.join(", "));
    }
    if dylibs_only {
        return Ok(());
    }
    let bin = if cli {
        bin.with_file_name("abner-process")
    } else {
        bin
    };
    ensure!(
        bin.is_file(),
        "cargo succeeded but no binary at {}",
        bin.display()
    );
    eprintln!("build-with-plugins: built {}", bin.display());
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
/// through that link: its `../abner` then reaches the same Abner the launcher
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
/// name. Hidden directories (the generated `.launcher`) are skipped.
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
        // linked here. The launcher must name the real directory, or the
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
                    "build-with-plugins: warning: skipping {}: {} has no Cargo.toml",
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
        eprintln!("build-with-plugins: sourcing {} build", hook.display());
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

/// Writes the launcher's manifest and `main.rs`, only when their text changes,
/// so an unchanged plugin set does not invalidate cargo's fingerprint.
#[cfg(test)]
fn write_launcher(root: &Path, launcher: &Path, crates: &[Plugin]) -> Result<()> {
    write_launcher_mode(root, launcher, crates, false)
}
#[cfg(test)]
fn write_launcher_mode(root: &Path, launcher: &Path, crates: &[Plugin], cli: bool) -> Result<()> {
    write_launcher_full(root, launcher, &crates.iter().collect::<Vec<_>>(), &[], cli)
}
fn write_launcher_full(root: &Path, launcher: &Path, crates: &[&Plugin], dylibs: &[&Plugin], cli: bool) -> Result<()> {
    let version = std::fs::read_to_string(root.join("Cargo.toml"))?
        .parse::<toml::Table>()?
        .get("package")
        .and_then(|p| p.get("version"))
        .and_then(|v| v.as_str())
        .unwrap_or("0.0.0")
        .to_string();

    let path_dep = |p: &Path| {
        let mut t = toml::Table::new();
        t.insert(
            "path".into(),
            toml::Value::String(p.to_string_lossy().into_owned()),
        );
        toml::Value::Table(t)
    };
    let mut deps = toml::Table::new();
    if cli {
        deps.insert(
            "abner-processing".into(),
            path_dep(&root.join("crates/processing")),
        );
        deps.insert(
            "abner-dylib-plugins".into(),
            path_dep(&root.join("crates/dylib-plugins")),
        );
    } else {
        deps.insert("abner".into(), path_dep(root));
    }
    deps.insert(
        "abner-processor-api".into(),
        path_dep(&root.join("crates/processor-api")),
    );
    deps.insert("anyhow".into(), toml::Value::String("1".into()));
    for c in crates {
        deps.insert(c.name.clone(), path_dep(&c.path));
    }
    let mut package = toml::Table::new();
    package.insert(
        "name".into(),
        toml::Value::String(if cli { "abner-process" } else { LAUNCHER_NAME }.into()),
    );
    package.insert("version".into(), toml::Value::String(version.clone()));
    package.insert("edition".into(), toml::Value::String("2024".into()));
    package.insert("publish".into(), toml::Value::Boolean(false));
    let mut manifest = toml::Table::new();
    manifest.insert("package".into(), toml::Value::Table(package));
    // Its own workspace: never a member of a parent, so its lockfile stays here.
    // Dynamic-library shims are members, so they resolve exactly what the
    // launcher does: the fingerprint Abner checks at load then matches.
    let mut workspace = toml::Table::new();
    if !dylibs.is_empty() {
        let members = dylibs.iter().map(|p| toml::Value::String(format!("dylibs/{}", p.name))).collect();
        workspace.insert("members".into(), toml::Value::Array(members));
    }
    manifest.insert("workspace".into(), toml::Value::Table(workspace));
    manifest.insert("dependencies".into(), toml::Value::Table(deps));
    if crates.iter().chain(dylibs).any(|plugin| plugin.uses_git_sdk) {
        let sdk = toml::Table::from_iter([(
            "abner-processor-api".into(),
            path_dep(&root.join("crates/processor-api")),
        )]);
        let patch = toml::Table::from_iter([(SDK_GIT.into(), toml::Value::Table(sdk))]);
        manifest.insert("patch".into(), toml::Value::Table(patch));
    }
    // Profiles come from the root package only, so abner's are repeated:
    // wgpu + shader-heavy code is unusably slow at opt-level 0.
    let profiles: toml::Table = r#"
        [dev]
        opt-level = 1
        [dev.package."*"]
        opt-level = 2
    "#
    .parse()?;
    manifest.insert("profile".into(), toml::Value::Table(profiles));
    let manifest_text = format!(
        "# Generated by `cargo build-with-plugins`; edits are overwritten.\n{}",
        toml::to_string(&manifest)?
    );

    let binding = if crates.is_empty() {
        "registry"
    } else {
        "mut registry"
    };
    let mut main = format!(
        "//! Generated by `cargo build-with-plugins`; edits are overwritten.\n\
         fn main() -> anyhow::Result<()> {{\n    \
         let {binding} = abner_processor_api::Registry::default();\n",
    );
    for c in crates {
        main.push_str(&format!(
            "    for factory in {}::factories() {{\n        \
             registry.register(factory).map_err(anyhow::Error::msg)?;\n    }}\n",
            c.ident()
        ));
    }
    main.push_str(if cli {
        "    let mut registry = registry;\n    \
         abner_dylib_plugins::Loader::from_env(false).load(&mut registry);\n    \
         abner_processing::cli::run(&registry).map_err(anyhow::Error::msg)\n}\n"
    } else {
        "    abner::run(registry)\n}\n"
    });

    std::fs::create_dir_all(launcher.join("src"))?;
    write_if_changed(&launcher.join("Cargo.toml"), &manifest_text)?;
    write_if_changed(&launcher.join("src/main.rs"), &main)?;
    for plugin in dylibs {
        write_dylib_shim(root, &launcher.join("dylibs").join(&plugin.name), plugin, &version)?;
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
        "// Generated by `cargo build-with-plugins --dylib`; edits are overwritten.\n\
         fn main() {\n    \
         if std::env::var(\"CARGO_CFG_TARGET_OS\").as_deref() == Ok(\"macos\") {\n        \
         println!(\"cargo:rustc-cdylib-link-arg=-Wl,-headerpad_max_install_names\");\n    \
         }\n}\n",
    )?;
    write_if_changed(
        &dir.join("Cargo.toml"),
        &format!("# Generated by `cargo build-with-plugins --dylib`; edits are overwritten.\n{}", toml::to_string(&manifest)?),
    )?;
    write_if_changed(
        &dir.join("src/lib.rs"),
        &format!(
            "//! Generated by `cargo build-with-plugins --dylib`; edits are overwritten.\n\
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
            eprintln!("build-with-plugins: removed {} (no longer built as a library)", path.display());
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
echo "build-with-plugins: native runtime -> $runtime" >&2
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
    cli: bool,
    dylibs: Vec<String>,
    dylibs_only: bool,
    /// Copy the libraries to the user's plugin folder.
    install: bool,
    /// Everything else, passed to `cargo build`.
    cargo: Vec<String>,
}

fn parse_options(args: Vec<String>) -> Result<Options> {
    let mut o = Options { cli: false, dylibs: Vec::new(), dylibs_only: false, install: false, cargo: Vec::new() };
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--cli" => o.cli = true,
            "--dylibs-only" => o.dylibs_only = true,
            "--install" => o.install = true,
            "--dylib" => o.dylibs.push(it.next().context("--dylib needs a plugin name, or all")?),
            _ => match a.strip_prefix("--dylib=") {
                Some(name) => o.dylibs.push(name.to_owned()),
                None => o.cargo.push(a),
            },
        }
    }
    ensure!(!(o.cli && o.dylibs_only), "--dylibs-only builds no launcher; drop --cli");
    Ok(o)
}

/// Splits the plugins into those built as libraries (`wanted`, by package
/// name, crate name or the entry's name in the plugin directory, or `all`) and those linked into the launcher.
fn split_dylibs<'a>(crates: Vec<&'a Plugin>, wanted: &[String]) -> Result<(Vec<&'a Plugin>, Vec<&'a Plugin>)> {
    let all = wanted.iter().any(|w| w == "all");
    for w in wanted.iter().filter(|w| *w != "all") {
        ensure!(
            crates.iter().any(|c| &c.name == w || &c.ident() == w || &c.entry == w),
            "--dylib {w}: no such plugin (have: {})",
            crates.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")
        );
    }
    Ok(crates.into_iter().partition(|c| all || wanted.iter().any(|w| w == &c.name || *w == c.ident() || w == &c.entry)))
}

/// The packages `cargo build` builds: the launcher alone, or with the shims.
fn package_selection(dylibs: &[&Plugin], only: bool) -> Vec<String> {
    match (dylibs.is_empty(), only) {
        (true, _) => Vec::new(),
        (false, false) => vec!["--workspace".into()],
        (false, true) => dylibs.iter().flat_map(|p| ["-p".into(), format!("abner-plugin-{}", p.name)]).collect(),
    }
}

fn write_if_changed(path: &Path, text: &str) -> Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// Where `cargo build` put the launcher, from the flags that pick the profile
/// and target directory layout.
fn output_binary(target_dir: &Path, args: &[String]) -> PathBuf {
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
    dir.join(profile).join(LAUNCHER_NAME)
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
        std::fs::create_dir(plugins.join(".launcher")).unwrap();
        std::fs::write(plugins.join(".launcher/abner-bundle.sh"), "exit 1\n").unwrap();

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
    fn dylib_plugins_leave_the_launcher_for_a_shim() {
        let f = Fixture::new();
        let plugins = [
            Plugin { name: "keep-linked".into(), entry: "keep".into(), path: f.0.join("a"), uses_git_sdk: false, sdk_path: None },
            Plugin { name: "as-lib".into(), entry: "lib-link".into(), path: f.0.join("b"), uses_git_sdk: true, sdk_path: None },
        ];
        let (dylibs, linked) = split_dylibs(plugins.iter().collect(), &["as_lib".into()]).unwrap();
        assert_eq!(dylibs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["as-lib"]);
        assert!(split_dylibs(plugins.iter().collect(), &["nope".into()]).is_err());
        let launcher = f.0.join(".launcher");
        std::fs::write(f.0.join("Cargo.toml"), "[package]\nversion = \"1.0.0\"\n").unwrap();
        write_launcher_full(&f.0, &launcher, &linked, &dylibs, false).unwrap();
        let main = std::fs::read_to_string(launcher.join("src/main.rs")).unwrap();
        assert!(main.contains("keep_linked::factories") && !main.contains("as_lib"));
        let manifest: toml::Table = std::fs::read_to_string(launcher.join("Cargo.toml")).unwrap().parse().unwrap();
        assert_eq!(manifest["workspace"]["members"].as_array().unwrap()[0].as_str(), Some("dylibs/as-lib"));
        assert!(manifest["dependencies"].get("as-lib").is_none());
        assert!(manifest["patch"][SDK_GIT].get("abner-processor-api").is_some(), "the shim's plugin uses the git SDK");
        let shim = std::fs::read_to_string(launcher.join("dylibs/as-lib/src/lib.rs")).unwrap();
        assert!(shim.contains("export_plugin!(as_lib::factories)"));
        let shim: toml::Table = std::fs::read_to_string(launcher.join("dylibs/as-lib/Cargo.toml")).unwrap().parse().unwrap();
        assert_eq!(shim["lib"]["crate-type"].as_array().unwrap()[0].as_str(), Some("cdylib"));
        assert_eq!(package_selection(&dylibs, true), ["-p", "abner-plugin-as-lib"]);
        assert_eq!(package_selection(&dylibs, false), ["--workspace"]);
    }
    #[test]
    fn libraries_are_named_by_entry_too_and_stale_ones_pruned() {
        let f = Fixture::new();
        let plugins = [Plugin { name: "pkg-name".into(), entry: "short".into(), path: f.0.join("a"), uses_git_sdk: false, sdk_path: None }];
        let (dylibs, _) = split_dylibs(plugins.iter().collect(), &["short".into()]).unwrap();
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
        assert_eq!((o.dylibs, o.dylibs_only, o.cargo), (vec!["x".to_string(), "y".into()], true, vec!["--release".to_string()]));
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
    fn cli_launcher_has_no_gui_dependency() {
        let f = Fixture::new();
        std::fs::write(
            f.0.join("Cargo.toml"),
            "[package]\nname = \"host\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let launcher = f.0.join(".cli-launcher");
        write_launcher_mode(&f.0, &launcher, &[], true).unwrap();
        let manifest: toml::Table = std::fs::read_to_string(launcher.join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(manifest["dependencies"].get("abner").is_none());
        assert!(manifest["dependencies"].get("abner-processing").is_some());
        assert_eq!(manifest["package"]["name"].as_str(), Some("abner-process"));
        let source = std::fs::read_to_string(launcher.join("src/main.rs")).unwrap();
        assert!(source.contains("abner_processing::cli::run"));
    }
    #[test]
    fn relative_override_emits_absolute_dependency_and_launcher_paths() {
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
        let launcher = plugins.join(".launcher");
        write_launcher(&root, &launcher, &crates).unwrap();
        assert!(launcher.is_absolute());
        let manifest: toml::Table = std::fs::read_to_string(launcher.join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
        let emitted = Path::new(
            manifest["dependencies"]["example-effect"]["path"]
                .as_str()
                .unwrap(),
        );
        assert!(emitted.is_absolute());
        assert_eq!(launcher.join(emitted), crate_dir.canonicalize().unwrap());
        assert!(launcher.join(emitted).join("Cargo.toml").is_file());
        assert!(!manifest.contains_key("patch"));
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
        let launcher = plugins.join(".launcher");
        write_launcher(&f.0, &launcher, &crates).unwrap();
        let manifest: toml::Table = std::fs::read_to_string(launcher.join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            manifest["patch"][SDK_GIT]["abner-processor-api"],
            manifest["dependencies"]["abner-processor-api"]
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
