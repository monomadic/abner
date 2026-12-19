#!/usr/bin/env bash
# Build a self-contained Abner.app macOS bundle. Same recipe as
# switchblade's packaging/build-app.sh, minus what abner doesn't have
# (document icons, random-pick asset folders).
#
# The release binary links no third-party dylibs any more (decoding is
# pure Rust since the FilmCraft player; it used to link Homebrew's ffmpeg
# with absolute paths, which is why the bundling step below exists and
# stays, generic and cheap). That was fine for
# `cargo run` on a dev machine, fatal for anything handed to someone else:
# Gatekeeper-quarantined apps don't inherit a shell PATH, homebrew may live
# at /usr/local instead of /opt/homebrew (Intel), or may not be installed
# at all. This script:
#
#   1. cargo builds the release binary
#   2. assembles the standard Contents/{MacOS,Resources,Frameworks} layout
#   3. copies assets/icon.icns to Resources/AppIcon.icns
#   4. writes Info.plist (version + git hash baked in)
#   5. copies every non-system dylib the binary — and each --with-cli-tools
#      CLI — transitively links against into Contents/Frameworks, rewriting
#      LC_LOAD_DYLIB entries to @rpath, so the bundle carries its own ffmpeg
#      instead of pointing at wherever it happened to be built
#   6. ad-hoc codesigns the whole bundle (required on Apple Silicon —
#      install_name_tool invalidates any prior signature)
#
# Media I/O runs in-process through Filmcraft. The optional --with-cli-tools
# flag remains for diagnostic bundles. The existing launcher PATH is retained
# for compatibility; ordinary media operations do not look up external helpers.
#
# Flags:
#   --debug           build the debug profile instead of release
#   --sign <identity>  codesign with a real identity instead of ad-hoc ("-")
#   --with-cli-tools  copy ffmpeg/ffprobe into the bundle too
#   --with-plugins    bundle the launcher `cargo build-with-plugins` composes
#                      with local plugins/ entries instead of the
#                      plain binary (same name inside the bundle)
#   --with-plugin-libraries
#                     copy the plugin libraries Abner would load (every
#                      .dylib in ABNER_PLUGIN_PATH, else target/<profile>/plugins
#                      from `cargo build-with-plugins --dylib`, then
#                      ~/.config/abner/plugins from `cargo install-plugins`)
#                      into Contents/PlugIns with their .runtime folders,
#                      signed with the app (`cargo app-with-plugins`). They must have
#                      been built by the same toolchain and processor API as
#                      this build, or Abner refuses them at launch
#                      (docs/DYLIB-PLUGINS.md). Implied by --with-plugins
#                      when ABNER_DYLIBS names plugins to build as libraries
#   --install         copy the built app to /Applications (replacing any
#                      existing Abner.app there)
#   --open            launch the app once it's built (or installed)
#
# Either way it re-registers the bundle with LaunchServices afterwards —
# an in-place replacement otherwise keeps the OLD icon in Finder and the
# Dock (see the note by the lsregister call).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

PROFILE=release
CARGO_PROFILE_FLAG=--release
APP_NAME="Abner"
BIN_NAME="abner"
BUNDLE_ID="com.abner.app"
SIGN_IDENTITY="-"   # "-" = ad-hoc; pass --sign "Developer ID Application: ..." for a real one
WITH_CLI_TOOLS=0
WITH_PLUGINS=0
WITH_PLUGIN_LIBRARIES=0
OPEN_AFTER=0
INSTALL_AFTER=0

while [ $# -gt 0 ]; do
  case "$1" in
    --debug) PROFILE=debug; CARGO_PROFILE_FLAG=;;
    --sign) SIGN_IDENTITY="$2"; shift ;;
    --with-cli-tools) WITH_CLI_TOOLS=1 ;;
    --with-plugins) WITH_PLUGINS=1 ;;
    --with-plugin-libraries) WITH_PLUGIN_LIBRARIES=1 ;;
    --open) OPEN_AFTER=1 ;;
    --install) INSTALL_AFTER=1 ;;
    -h|--help)
      sed -n '2,54p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *) echo "unknown arg: $1" >&2; exit 1 ;;
  esac
  shift
done

if [ "$(uname)" != "Darwin" ]; then
  echo "error: macOS app bundles can only be built on macOS" >&2
  exit 1
fi

VERSION="$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)"
GIT_HASH="$(git rev-parse --short HEAD 2>/dev/null || echo unknown)"
if ! git diff --quiet --ignore-submodules 2>/dev/null || ! git diff --quiet --cached --ignore-submodules 2>/dev/null; then
  GIT_HASH="${GIT_HASH}-dirty"
fi
# CFBundleVersion must be NUMERIC and monotonic: when two bundles share an id,
# LaunchServices hands `open -a Abner` to the higher version, and a git hash
# parses as ~0 — so a months-old leftover in target/ stamped 20260722.115043
# answered for the freshly installed /Applications copy. The hash rides in
# its own key (AbnerGitHash) instead.
BUILD="$(date -u +%Y%m%d.%H%M%S)"
# What Finder's Get Info and the About panel print as "Version": the same
# label the build line echoes, e.g. 0.1.0-509b831-dirty. Only
# CFBundleVersion (BUILD) has to stay numeric — LaunchServices compares that
# one, never the short string.
DISPLAY_VERSION="$VERSION-$GIT_HASH"

# Local plugin build hooks can export native runtime paths during the build
# phase and stage their libraries/resources before dependency rewriting.
plugin_bundle_hooks() {
  local phase="$1" hook
  [ "$WITH_PLUGINS" = 1 ] || return 0
  for hook in "$ROOT"/plugins/*/abner-bundle.sh; do
    [ -f "$hook" ] || continue
    source "$hook" "$phase" "${hook%/*}" "${CONTENTS:-}"
  done
}

plugin_bundle_hooks build
if [ "$WITH_PLUGINS" = 1 ]; then
  # The composed launcher (tools/build-with-plugins) registers whatever crates
  # sit in plugins/ and lands in the same target dir under its own name; the
  # bundle still calls it abner-bin, so nothing else below changes.
  echo "==> building $BIN_NAME with plugins ($PROFILE, v$DISPLAY_VERSION)"
  if [[ -n ${ABNER_DYLIBS:-} && -z ${ABNER_PLUGIN_PATH:-} ]]; then
    # Only bundle this build's libraries, even after changing the selection.
    plugin_stage=$(mktemp -d "${TMPDIR:-/tmp}/abner-plugins.XXXXXXXX")
    trap 'rm -rf "$plugin_stage"' EXIT
    export ABNER_PLUGIN_PATH="$plugin_stage"
  fi
  cargo build-with-plugins $CARGO_PROFILE_FLAG
  BIN="$ROOT/target/$PROFILE/$BIN_NAME-with-plugins"
else
  echo "==> building $BIN_NAME ($PROFILE, v$DISPLAY_VERSION)"
  cargo build $CARGO_PROFILE_FLAG
  BIN="$ROOT/target/$PROFILE/$BIN_NAME"
fi
[ -x "$BIN" ] || { echo "error: build produced no binary at $BIN" >&2; exit 1; }

OUT_DIR="$ROOT/target/$PROFILE/bundle"
APP="$OUT_DIR/$APP_NAME.app"
CONTENTS="$APP/Contents"
MACOS="$CONTENTS/MacOS"
RESOURCES="$CONTENTS/Resources"
FRAMEWORKS="$CONTENTS/Frameworks"

echo "==> assembling $APP"
rm -rf "$APP"
mkdir -p "$MACOS" "$RESOURCES" "$FRAMEWORKS"

# --- binary + launcher -------------------------------------------------
# CFBundleExecutable is a thin launcher, not the real binary: Finder gives
# a launched app almost no PATH. Preserve the existing environment for
# compatibility with explicitly bundled diagnostic tools.
cp "$BIN" "$MACOS/$BIN_NAME-bin"
chmod +w "$MACOS/$BIN_NAME-bin"

cat > "$MACOS/$BIN_NAME" <<'LAUNCHER'
#!/bin/bash
# Thin launcher: preserve the historical PATH for optional diagnostic tools.
# Filmcraft media I/O itself needs no helper executable.
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export PATH="$DIR:/opt/homebrew/bin:/usr/local/bin:$PATH"
exec "$DIR/abner-bin" "$@"
LAUNCHER
chmod +x "$MACOS/$BIN_NAME"

# Names of the CLIs actually copied in, newline-delimited (same bash 3.2
# reason as SEEN below): the dylib walk further down has to seed from
# these too, or they keep the absolute Homebrew load paths they were
# built with — useless on the Homebrew-less machine this flag exists for.
CLI_TOOLS=$'\n'
if [ "$WITH_CLI_TOOLS" = 1 ]; then
  echo "==> bundling ffmpeg/ffprobe CLIs"
  for tool in ffmpeg ffprobe; do
    src="$(command -v "$tool" || true)"
    if [ -z "$src" ]; then
      echo "    warning: $tool not found on PATH, skipping (--with-cli-tools)" >&2
      continue
    fi
    cp "$src" "$MACOS/$tool"
    chmod +w "$MACOS/$tool"
    CLI_TOOLS="${CLI_TOOLS}${tool}"$'\n'
  done
fi

# --- icon ------------------------------------------------------------------
echo "==> copying AppIcon.icns"
cp "$ROOT/assets/icon.icns" "$RESOURCES/AppIcon.icns"

# The launch window's moving floor (main.rs `backdrop_path`). Optional:
# without it the app draws the still plate baked into the binary.
BACKDROP_SRC="$ROOT/assets/banner/background-02-loop.mp4"
if [ -f "$BACKDROP_SRC" ]; then
  cp "$BACKDROP_SRC" "$RESOURCES/background.mp4"
fi

# --- Info.plist ------------------------------------------------------------
sed \
  -e "s/{{VERSION}}/$DISPLAY_VERSION/g" \
  -e "s/{{BUILD}}/$BUILD/g" \
  -e "s/{{GIT_HASH}}/$GIT_HASH/g" \
  -e "s/{{BUNDLE_ID}}/$BUNDLE_ID/g" \
  "$ROOT/packaging/Info.plist.in" > "$CONTENTS/Info.plist"

# --- bundle dylibs -----------------------------------------------------
# Walk the dependency graph (main binary, then every dylib we copy in) and
# rewrite non-system LC_LOAD_DYLIB entries to @rpath/<name>, copying each
# referenced dylib into Contents/Frameworks exactly once. This is a small
# hand-rolled dylibbundler so the build has no extra tool dependency.
#
# Tracks "already bundled" as a newline-delimited string rather than an
# associative array: macOS ships bash 3.2 (no `declare -A`, GPLv3 froze it
# there), and this script has to run on whatever bash /usr/bin/env finds,
# not whatever bash the developer happens to have from Homebrew.
echo "==> bundling linked dylibs into Contents/Frameworks"
SEEN=$'\n'
DYLIB_COUNT=0

is_system_dep() {
  case "$1" in
    /usr/lib/*|/System/*) return 0 ;;
    *) return 1 ;;
  esac
}

is_seen() {
  case "$SEEN" in
    *$'\n'"$1"$'\n'*) return 0 ;;
    *) return 1 ;;
  esac
}

bundle_deps_of() {
  local target="$1"
  local dep base dest
  while IFS= read -r dep; do
    [ -z "$dep" ] && continue
    is_system_dep "$dep" && continue
    base="$(basename "$dep")"
    dest="$FRAMEWORKS/$base"
    if ! is_seen "$base"; then
      SEEN="${SEEN}${base}"$'\n'
      DYLIB_COUNT=$((DYLIB_COUNT + 1))
      if [ ! -e "$dest" ]; then
        if [ ! -e "$dep" ]; then
          echo "    warning: $dep (needed by $(basename "$target")) not found, skipping" >&2
          continue
        fi
        cp "$dep" "$dest"
        chmod +w "$dest"
        install_name_tool -id "@rpath/$base" "$dest"
      fi
      # Recurse into what the newly-copied dylib itself depends on.
      bundle_deps_of "$dest"
    fi
    install_name_tool -change "$dep" "@rpath/$base" "$target"
  done < <(otool -L "$target" | tail -n +2 | awk '{print $1}')
}

plugin_bundle_hooks stage
bundle_deps_of "$MACOS/$BIN_NAME-bin"
install_name_tool -add_rpath "@executable_path/../Frameworks" "$MACOS/$BIN_NAME-bin"

# The --with-cli-tools copies need the identical treatment: they were
# taken off PATH with /opt/homebrew/... baked into their LC_LOAD_DYLIBs,
# and they live in Contents/MacOS beside the main binary, so the same
# @executable_path rpath reaches Frameworks. The app itself no longer links
# FFmpeg; these optional diagnostic tools still need their own dependencies.
while IFS= read -r tool; do
  [ -z "$tool" ] && continue
  bundle_deps_of "$MACOS/$tool"
  install_name_tool -add_rpath "@executable_path/../Frameworks" "$MACOS/$tool"
done <<< "$CLI_TOOLS"

for dylib in "$FRAMEWORKS"/*.dylib; do
  [ -e "$dylib" ] || continue
  install_name_tool -add_rpath "@loader_path/." "$dylib" 2>/dev/null || true
done
echo "    bundled $DYLIB_COUNT dylib(s)"

# --- plugin libraries ----------------------------------------------------
# Abner searches Contents/PlugIns after ABNER_PLUGIN_PATH (crates/dylib-plugins).
# They go in before the signing pass: changing anything in a signed bundle
# breaks its seal. A library's own non-system dependencies are not rewritten
# here; a plugin that needs one bundles it through its abner-bundle.sh hook.
PLUGIN_LIB_COUNT=0
# Plugins built as libraries by the composed build (ABNER_DYLIBS) come along
# without the separate flag: the app would otherwise lack them.
if [ "$WITH_PLUGINS" = 1 ] && [ -n "${ABNER_DYLIBS:-}" ]; then
  WITH_PLUGIN_LIBRARIES=1
fi
if [ "$WITH_PLUGIN_LIBRARIES" = 1 ]; then
  PLUGINS_DIR="$CONTENTS/PlugIns"
  rm -rf "$PLUGINS_DIR"
  mkdir -p "$PLUGINS_DIR"
  if [ -n "${ABNER_PLUGIN_PATH:-}" ]; then
    IFS=: read -r -a PLUGIN_SOURCES <<< "$ABNER_PLUGIN_PATH"
  else
    # The binary's own search order, minus the bundle (crates/dylib-plugins).
    PLUGIN_SOURCES=("$ROOT/target/$PROFILE/plugins")
    [ -n "${HOME:-}" ] && PLUGIN_SOURCES+=("$HOME/.config/abner/plugins")
  fi
  echo "==> bundling plugin libraries from ${PLUGIN_SOURCES[*]}"
  for dir in "${PLUGIN_SOURCES[@]}"; do
    [ -n "$dir" ] || continue
    for lib in "$dir"/*.dylib; do
      [ -e "$lib" ] || continue
      # First folder wins, as at load time.
      [ -e "$PLUGINS_DIR/${lib##*/}" ] && continue
      cp "$lib" "$PLUGINS_DIR/"
      # Its own name still points into target/; name it by the bundle instead.
      install_name_tool -id "@rpath/${lib##*/}" "$PLUGINS_DIR/${lib##*/}"
      # Native libraries it needs (cargo build-with-plugins stages them from the
      # plugin's abner-bundle.sh): @loader_path reaches the copy beside it, and
      # the absolute rpath into the source folder goes, so the app stands alone.
      if [ -d "$lib.runtime" ]; then
        cp -R "$lib.runtime" "$PLUGINS_DIR/"
        install_name_tool -delete_rpath "$lib.runtime" "$PLUGINS_DIR/${lib##*/}" 2>/dev/null || true
      fi
      echo "    ${lib##*/}"
      PLUGIN_LIB_COUNT=$((PLUGIN_LIB_COUNT + 1))
    done
  done
  [ "$PLUGIN_LIB_COUNT" -gt 0 ] || echo "    (none found)"
fi

# --- codesign ------------------------------------------------------------
# install_name_tool invalidates any existing signature; an unsigned (or
# stale-signed) arm64 binary refuses to launch at all, so this step isn't
# optional even for ad-hoc local builds.
echo "==> codesigning (identity: $SIGN_IDENTITY)"
for dylib in "$FRAMEWORKS"/*.dylib "$CONTENTS"/PlugIns/*.runtime/*.dylib "$CONTENTS"/PlugIns/*.dylib; do
  [ -e "$dylib" ] || continue
  codesign --force --sign "$SIGN_IDENTITY" "$dylib"
done
# Must come after the install_name_tool pass above, not with the copy —
# rewriting load commands invalidates the signature Homebrew shipped.
while IFS= read -r tool; do
  [ -z "$tool" ] && continue
  codesign --force --sign "$SIGN_IDENTITY" "$MACOS/$tool"
done <<< "$CLI_TOOLS"
codesign --force --sign "$SIGN_IDENTITY" "$MACOS/$BIN_NAME-bin"
codesign --force --sign "$SIGN_IDENTITY" "$MACOS/$BIN_NAME"
codesign --force --deep --sign "$SIGN_IDENTITY" "$APP"

echo "==> verifying"
codesign --verify --deep --strict "$APP"
otool -L "$MACOS/$BIN_NAME-bin" | sed 's/^/    /'
while IFS= read -r tool; do
  [ -z "$tool" ] && continue
  echo "  $tool:"
  otool -L "$MACOS/$tool" | sed 's/^/    /'
done <<< "$CLI_TOOLS"

echo
echo "built: $APP"

if [ "$INSTALL_AFTER" = 1 ]; then
  DEST="/Applications/$APP_NAME.app"
  echo "==> installing to $DEST"
  rm -rf "$DEST"
  ditto "$APP" "$DEST"
  APP="$DEST"
  echo "installed: $APP"
fi

# --- LaunchServices refresh -----------------------------------------------
# Replacing a bundle IN PLACE (rm -rf + ditto over the same path, which is
# what --install does) leaves Finder and the Dock showing the icon of the
# copy that used to be there: LaunchServices keys its record — icon
# included — by bundle path + id, and neither changes, so nothing tells it
# to re-read. A drag-install in Finder does this refresh for you; a script
# has to ask. `touch` moves the bundle's mtime so IconServices treats its
# cached image as stale, and `lsregister -f` re-reads the plist.
#
# Stale registrations for bundles that no longer exist — old target/ builds,
# a deleted worktree — can also answer for the id ahead of the real one, so
# a periodic `lsregister -kill -r -domain local -domain system -domain user`
# is the bigger hammer when an icon still won't budge. It is NOT run here:
# it rebuilds the whole database for every app on the machine.
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
echo "==> refreshing LaunchServices for $APP"
touch "$APP"
[ -x "$LSREGISTER" ] && "$LSREGISTER" -f "$APP" || true
# With --install the /Applications copy is the one that should answer for the
# id; the build-tree twin carries the same id AND version, so drop its record
# rather than leave the pick to LaunchServices.
if [ "$INSTALL_AFTER" = 1 ] && [ -x "$LSREGISTER" ]; then
  "$LSREGISTER" -u "$OUT_DIR/$APP_NAME.app" || true
fi

if [ "$OPEN_AFTER" = 1 ]; then
  open "$APP"
else
  echo "run with:  open \"$APP\""
  echo "or:        \"$APP/Contents/MacOS/$BIN_NAME\" a.mp4 b.mp4"
fi
