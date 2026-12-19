# Plugin libraries

Processors are loaded from dynamic libraries (`.dylib` on macOS). Abner links
no plugin in: `cargo build-plugins` builds each crate in `plugins/` as a library
and the plain binary finds it at runtime. (An embedder calling `abner::run` with
its own registry still can register processors; a library whose processor ID
matches one of those replaces it while the library is loaded.)

## The builds

Abner compiles on its own and finds plugin libraries at runtime, so plugins
and Abner are built separately. Cargo builds all of it (aliases in
`.cargo/config.toml`):

| Command | Result |
| --- | --- |
| `cargo build --release` | The plain binary, `target/release/abner`. Loads plugin libraries at launch. |
| `cargo build-plugins [--release]` | Every `plugins/` entry as a library in `target/<profile>/plugins`, beside the binary (`--dylib <name>` for some). |
| `cargo process-cli [--release]` | `abner-process`, the headless processing CLI, beside the binary. Loads the same libraries. |
| `cargo app [--install] [--open]` | `Abner.app`, through `packaging/build-app.sh` (any of its flags). |
| `cargo app-with-plugins [--install]` | `Abner.app` with the plugin libraries it would load (`~/.config/abner/plugins`, or `ABNER_PLUGIN_PATH`) copied into `Contents/PlugIns`, so it runs on a machine without them. |
| `cargo install-plugins` | Every `plugins/` entry built as a release library into `~/.config/abner/plugins`, replacing what was there (stale libraries are removed). |

A plugin library must be rebuilt when Abner's processor API or the Rust
toolchain changes: Abner refuses it at launch with the reason, and the
processor is missing until `cargo install-plugins` runs again.

## Quick start

```sh
# Every plugin in plugins/ as a library, then Abner:
cargo build-plugins
cargo run                                  # loads target/debug/plugins/*.dylib

# Edit a plugin, then rebuild only its library. A running debug Abner
# picks it up within about two seconds; the next render uses the new code.
cargo build-plugins --dylib my-plugin

# Install libraries for every Abner build and the installed app:
cargo build-plugins --install --dylib my-plugin --release
cargo install-plugins                      # all of plugins/, pruning the rest
```

`--install` writes to `~/.config/abner/plugins` (or the first folder of
`ABNER_PLUGIN_PATH`). A run of every plugin (no `--dylib`, or `--dylib all`)
also removes the libraries there it no longer builds.

On macOS a plugin whose `abner-bundle.sh` stages native libraries for the app
(its `stage` phase, which copies into `Contents/Frameworks` and `Resources`)
gets them in a `<library>.runtime` folder beside its library instead: the
helper runs the hook against a scratch bundle, copies what it staged, and adds
two rpaths to the library, `@loader_path/<library>.runtime` and that folder's
absolute path (for the shadow copy a reloading Abner loads). Abner scans plugin
folders flat, so those libraries are never loaded as plugins.

`--dylib` takes a plugin's package name, its crate name or its entry's name in
`plugins/`, and repeats. `ABNER_DYLIBS="a b"` names them the same way from the
environment, which is how a script keeps its set. A run of every plugin removes
libraries it no longer builds from the default `plugins/` folder, so one taken
out of `plugins/` stops loading. No change to the plugin is needed: the helper
writes a `cdylib` shim under `plugins/.build/dylibs/<name>` that exports the
crate's `factories()`. The shims are one generated workspace with its own
lockfile, seeded from the root `Cargo.lock` the first time, so the crates they
share with the host resolve to the host's versions.

## Where Abner looks

| Setting | Effect |
| --- | --- |
| `ABNER_PLUGIN_PATH` | Folders to search, separated like `PATH`. First folder wins on an ID clash. When unset, Abner searches `plugins/` beside its executable, which is where `--dylib` builds go, then `~/.config/abner/plugins` (beside `abner.toml`), the place to drop a library for every build and the installed app. `cargo build-plugins` copies into the first folder of this variable when it is set. |
| `~/.config/abner/plugins` | Where a plugin's own installer puts its library (rife-metal-rs's `install.sh` does), so a plain `abner` or `Abner.app` finds it with no variable set. A library here must still match the host's ABI fingerprint: rebuild it after updating Abner or the toolchain. |
| `Contents/PlugIns` | Searched last when Abner runs from an app bundle, so a library in `~/.config/abner/plugins` overrides a bundled one with the same ID. |
| `ABNER_PLUGIN_RELOAD` | `1` reloads changed libraries while Abner runs, `0` never does. Default: on in debug builds, off in release builds and inside a bundle. |

Every library loaded, reloaded, refused or overriding a registered processor is
reported on stderr with an `abner:` prefix. `abner --list-processors` shows the
result.

## Reloading

- A poll thread stats the search folders once a second, which costs nothing
  measurable. A changed file loads once it looks the same on two polls, so a
  build still writing it is never opened.
- Each version is opened from a private copy under `$TMPDIR/abner-plugins/<pid>`.
  The dynamic loader returns the image it already has for a path, so loading the
  same path again would give the old code back.
- Libraries are never unloaded. A session already running keeps the code it was
  made with; the Process page releases its kept sessions and drops cached
  previews, so the next render creates new ones from the new library. New
  processors join the end of the catalog; a removed one stays listed and fails
  when it runs.
- Leaking each old version is the price: fine for a development session, and the
  reason release builds do not reload.
- A plugin that registers Objective-C classes logs "Class X is implemented in
  both" on reload. Its classes keep resolving to the first version.

## The boundary, and why it is safe

The library and Abner exchange ordinary Rust trait objects (`Box<dyn Factory>`,
`Box<dyn Session>`, frames, `serde_json::Value`). A call costs one indirect jump,
exactly as in a linked build: no copies, no serialisation, no C wrapper types. The
only costs over static linking are a few milliseconds of `dlopen` per library at
launch and no inlining or LTO across the boundary, which does not matter for a
frame-per-call API.

Rust has no stable ABI, so that is only sound between builds that lay the types
out the same way. `abner_processor_api::dylib` makes it checkable:

- **Fingerprint.** Each library exports `abner_plugin_abi`: compiler version,
  target, a hash of the processor API's source, and the size and alignment of the
  types that cross. Abner compares it with its own before calling anything else,
  and refuses a mismatch with the field that differs ("compiler differs: host
  rustc 1.97.0, library rustc 1.96.0"). Rebuild the library to fix it.
- **Panics stay inside the library.** The library has its own copy of `std`, so a
  panic unwinding into Abner would abort the process. `export_plugin!` wraps every
  factory and session in `dylib::Guarded`, which runs each call in
  `catch_unwind`: a panic becomes an `Err`, and a session that panicked refuses
  every later call.
- **One allocator.** Memory crosses both ways (a host frame dropped in the plugin,
  a plugin's `Vec` dropped by the host). Both sides use the system allocator,
  Rust's default; a plugin library must not set `#[global_allocator]`.

`cargo build-plugins` shims share one workspace whose lockfile starts from the
host's, so they resolve the processor API's dependencies as the host does. A
library built some other way matches as long as it uses the same toolchain and
the same `abner-processor-api` source.

This is a same-toolchain contract, right for plugins built from source next to
Abner. Distributing prebuilt plugins to other people's Abner builds would need a
stable C ABI (`#[repr(C)]` types, or `stabby`/`abi_stable`) instead; the
fingerprint check is the point where that would plug in.

## App bundles

`packaging/build-app.sh --with-plugins` builds every `plugins/` entry (or those
`ABNER_DYLIBS` names) as a library into a scratch folder and bundles just those:

```sh
./packaging/build-app.sh --with-plugins --install
ABNER_DYLIBS=my-plugin ./packaging/build-app.sh --with-plugins
```

`packaging/build-app.sh --with-plugin-libraries` (`cargo app-with-plugins`)
copies every `.dylib` from `ABNER_PLUGIN_PATH` (or `target/<profile>/plugins`,
then `~/.config/abner/plugins`) into `Contents/PlugIns` before signing, with its
`.runtime` folder, and signs each one with the app. The first folder wins on a
file name, as at load time. Build the libraries with the same toolchain first.
Each copy's install name is reset to `@rpath/<file>`, and the rpath to the
source folder's runtime is removed, so the bundle stands alone.

For distribution beyond your own machine, the usual macOS rules apply: sign each
library with the app's Developer ID and hardened runtime, and note that library
validation refuses a library signed by another team unless the app carries
`com.apple.security.cs.disable-library-validation`.

## Writing a library by hand

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
abner-processor-api = { path = "../abner/crates/processor-api" }
my-plugin = { path = "../my-plugin" }
```

```rust
abner_processor_api::export_plugin!(my_plugin::factories);
```
