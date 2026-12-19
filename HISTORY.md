# abner — history

## 2026-12-19 — Plugins are libraries only

Rob: unlink the compile-time plugins in favour of dylibs, for now. Abner no longer
composes a launcher that links `plugins/` in: `cargo build-with-plugins` became
`cargo build-plugins` (`tools/build-plugins`), which builds every `plugins/` entry as a
library into `target/<profile>/plugins` beside the plain binary (`--dylib` picks some,
`--install` targets `~/.config/abner/plugins`). Its generated workspace (`plugins/.build`)
is virtual, shims only, and its lockfile starts from the root `Cargo.lock`. The headless
CLI is a committed binary now, `abner-process` in `crates/processing` (`cargo process-cli`),
loading the same libraries. `build-app.sh --with-plugins` bundles the plain binary plus
freshly built libraries; the per-plugin `abner-bundle.sh` stage into `Frameworks` went with
the launcher, since each library carries its native libraries in `<library>.runtime`.
`--cli` is refused with a pointer to `cargo process-cli`; `--dylibs-only` is accepted and
does nothing. `abner::run(registry)` keeps taking a registry for embedders.

## 2026-12-19 — Short previews for long temporal searches

The preview renderer honours an optional integer `x-preview-maximum` in a processor’s schema before looking up a reusable session. Watermark Removal can search up to 240 frames in either direction on export while keeping segment previews at 12. The saved pipeline and export settings retain the requested reach.

## 2026-12-19 — Mask sidecar binds on load

Rob: a stage that needs a mask should take the source's `<name>.mask.png` as soon as
the file and the stage are loaded, not only when Edit Mask opens. `App::seed_sidecar_masks`
(each tick, cheap once done) reads the sidecar once per source and binds it to every
mask input of a stage in the strip that has none, so the stage is ticked and renders
straight away. Each input is offered it once per source, so a mask the user clears
stays cleared.

## 2026-12-19 — Plugins installed at runtime; cargo builds the app

Rob: Abner should compile plain and find its plugins at runtime, with the plugin
build separate. `cargo build-with-plugins --install` copies plugin libraries to
`~/.config/abner/plugins`; `cargo install-plugins` builds every `plugins/` entry
there as a release library and removes the stale ones. A plugin whose
`abner-bundle.sh` stages native libraries for the app (Frameworks/Resources) gets
them in `<library>.runtime` beside the library, reached by rpath, since a library
outside a bundle has no Frameworks. Cargo now builds every variant: `cargo build`,
`cargo app` (build-app.sh, through the new `tools/app`) and `cargo app-with-plugins`,
which copies the libraries from the user folder (with their runtime folders) into
`Contents/PlugIns`.

## 2026-12-19 — Mask editor polish: no render on Save, canvas view selector

Rob's third pass. Save on a mask only stores it (it used to start a frame render). The
editing ring moved inside the picture-and-bar edge, where the page frame no longer clips
it. Manual's Overlay · Mask · Hidden left the column for the canvas view selector, the
same joined control as Single · Wipe · … (`Canvas::selector_buttons`), because it changes
the viewport. Autodetect's range band and frame ticks moved above the Process seek track,
off the timecode. The Process bar's Loop On Previews switch moved to the bar's left after
the lengths, its label right beside the switch.

## 2026-12-19 — Per-user plugin folder

With `ABNER_PLUGIN_PATH` unset, plugin libraries are now also loaded from
`~/.config/abner/plugins` (after `plugins/` beside the binary, before a bundle's
`Contents/PlugIns`, so a user's copy overrides a bundled one), so a plugin's own
installer can drop its library there and a plain `abner` or `Abner.app` picks it up.
rife-metal-rs's `install.sh` is the first. `dylib_plugins::user_dir` names it.

## 2026-12-19 — Mask editor: Cancel / Save, Apply on a result

Rob, after trying 2026-12-18's bar. The closing pair is Cancel / Save; Save is dead while
nothing is painted, an empty mask is never stored as a binding, and a stored empty mask no
longer earns the processor's tick (`has_mask`). With a detection under review the pair is
Discard / Apply on the bar, and Apply adds the result to the mask: before, Save there left
the editor with the result unmerged, so the processor got no mask. The canvas label reads
AUTOMATIC MASK RESULT while one is up, and the editing ring (now 2px, outside the edge)
goes round the picture and its bar as one surface.

## 2026-12-18 — Mask editor: one bar, sensitivity past 100%

Rob's pass over the Process page's mask editor. The bar is the same in both modes:
Undo and Redo always lead (never dropped on a narrow bar), then Reset, and Discard /
Save always close it, replacing Cancel / Done. Reset goes back to the mask the input
first opened with since the clip loaded (its binding, else the `<name>.mask.png`
sidecar) as one undo step. Paint | Erase moved off the bar into the Manual column as a
joined picker. `[ ]` size the brush while painting (they had fallen through to
playback speed). Autodetect's Run again / Retry / Detect again are gone: the button is
Detect, and a result offers only Discard | Add to mask in the column, since rerunning
the same settings finds the same pixels. Sensitivity now reaches 200%: above 100% each
step lowers the cutoff by a fifth over the evidence already kept, so it costs no extra
decoding (refinement still seeds at 100%). A narrow review bar drops Reset, then the
slider, then the edge offset, in that order.

## 2026-12-19 — 34. Frontload dependency baseline (F1)

Abner now reads and edits Matroska metadata through Frontload's fastmkv
re-export. The app tests and processing validator use the same revision's
moover package. Its validator source matches the prior standalone pin.
The [shared fixtures](https://github.com/monomadic/frontload/blob/main/benchmarks/migration-f1.md)
cover tags, pipeline lineage and container preservation. Detailed inspection
remains open under item 34. Playback still uses the same FilmCraft revision.

## 2026-12-19 — HEVC indirect copy

Indirect copy preserves intact HEVC packets and uses high-bitrate VideoToolbox
encoding at the source bit depth for Main and Main 10 SDR repairs. Separate
parameter sets let the decoder switch at edit boundaries without rewriting
copied keyframes. Regression tests compare packet bytes, decoded frames and
random seeks across closed and open GOPs.

## 2026-12-19 — Save and Export review

The four write methods in [Abner v2](https://www.figma.com/design/oDvZ81OLuzewiI2oLcqeVU/Abner-v2?node-id=1337-1378)
share a modal in `src/app/write_dialog.rs`. The review shows cut shifts, checks
partial GOP eligibility against the native writer and keeps source replacement
behind a separate confirmation. Copy jobs record the track choice for recovery.
`--export-review` opens the modal for captures.

## 2026-12-18 — Process: one place to render, and a real Cancel

Rob pressed the settings column's Render Clip thinking it was Render Frame: the
two outlined buttons under the settings (Preview Frame / Render Clip) are gone.
Rendering is the bar's job now: the length control with Preview (P), and ⇧P for
the segment. While a render runs, that Preview button draws as a grey Cancel
(`BarAction::Cancel`) instead of a blue button relabelled, so it can't be taken
for another Preview.

## 2026-12-17 — Plugin libraries beside build-time composition

Rob asked for dylibs as a near-zero-cost addition to the existing plugin
infrastructure, both systems running in parallel, starting with one plugin.

- **No plugin changes.** `cargo build-with-plugins --dylib <name>` generates a
  `cdylib` shim per plugin (`export_plugin!(crate::factories)`) as a member of the
  launcher's workspace, so it resolves exactly what the launcher does, and copies
  the library to `ABNER_PLUGIN_PATH` or `target/<profile>/plugins`.
  `--dylibs-only` skips the launcher.
- **Rust ABI, checked.** Trait objects cross as in a static build (one indirect
  call, no copies). `abi_fingerprint` (rustc, target, API source hash, layouts of
  the crossing types) must match or the library is refused with the differing
  field. Chosen over `abi_stable`/`stabby` or a C ABI because every plugin is built
  from source beside Abner; those stay the route to prebuilt third-party plugins.
- **Panics stay in the library** (`dylib::Guarded`, `catch_unwind` on the library
  side, sessions poisoned after a panic), since a second `std` cannot unwind into
  the host.
- **Reload** (debug builds, `ABNER_PLUGIN_RELOAD`): a 1 s stat poll, a change loads
  after two identical looks, from a private copy (dyld hands back the old image
  for a known path). Libraries are never unloaded. `Panel::sync_catalog` updates
  the Process catalog in place, releases kept sessions, and `chain_key` carries
  the generation so cached previews of the old code are not reused.
- **Bundles**: `build-app.sh --with-plugin-libraries` copies them into
  `Contents/PlugIns` before signing; Abner searches there last.

Tests: `crates/dylib-plugins/tests/load.rs` builds a real library and covers
load, a call across, a panic, reload under a new ID, and the built-in factory
restored; guard and fingerprint unit tests in the API; `sync_catalog`; the
helper's shim generation. Linux only so far: not yet run on the Mac.

## 2026-12-17 — Fullscreen Process: seek bar on motion, held log, render titles, docked view buttons

Rob's asks for the Process page, fullscreen first.

- **Seek bar on pointer motion** (`processor_gui/fullscreen_bar.rs`): in fullscreen the
  page's own track (`Panel::draw_seek_track`, now shared with the windowed page: notches,
  render marks, the rendering pulse, the playhead) shows at the foot of the picture over
  a scrim, with the time and frame readout, whenever the pointer moves; it fades
  `FADE_S` after `HIDE_S` (1.5 s) at rest, and stays while the pointer is on it or a
  scrub runs. A press on it scrubs exactly as the page's bar does (`timeline_time`,
  markers snap), and a drag that leaves it keeps scrubbing. The slid-in rail or
  inspector covers it.
- **Hover preview, switchblade's quickview seekbar**: hovering the bar shows the frame
  at that time over the pointer, fitted in 280×160, with its time. It is fed by its own
  `Player` (fitted at 560×320, exact seeks, one per frame moved) into texture slot
  `n + 2`, so hovering never moves the picture under review; where the picture shows
  renders and a cached render covers that time, its frame is shown instead. The decoder
  goes when fullscreen ends (`end_fullscreen_bar`).
- **The fullscreen log holds an error**: it showed only while a render ran. An `Error`
  line now holds it (`log_held`) until its close button (now drawn once the render is
  over) or the next render starts; the windowed close clears it too.
- **Captions**: a render's pill says RENDER, and its chain is a white title AHEAD of the
  pill (`SourceFormatTags::title`): `Topaz Wonder + Precise Adapter [RENDER] [ENCODE]
  [720P] [25FPS]`. A chain's names join with ` + ` (was ` → `). The title gives way to
  the badges and is cut at its end.
- **View buttons rest on the picture** (`Canvas::with_picture`): Single · Wipe · … sit
  8 px above the shown picture's top edge (the highest one side by side), the mirror of
  the tags under its foot; when the picture rises past the canvas margin (zoomed in) the
  row stays at the canvas top on a #1d1b1b ground (`selector_docked`). Sources and
  Process both; drawing and hit testing share the same rects, so the row moves when a
  view change moves the picture.

Tests: `fullscreen_bar::tests` (motion, press and scrub, cover, the held log),
`view_buttons_rest_on_the_picture_and_dock_at_the_top_when_it_rises_past`; the selector
tests find each button where it is now. Not checked here: the running window (the
cloud container cannot link the macOS binary).

## 2026-12-16 — 32. A paused window stops re-presenting the same frame

TASKS.md item 32: a paused `--mask` window on a 720p clip used 3 to 4% CPU, the
`sample` showing the rest of the main thread in full `Gpu::render`s, because the
`IDLE_TICK` beat (and `App::tick`'s own idle 100 ms `redraw_at`) ended in a redraw
that encoded and presented every time.

- **`schedule::PresentGate`** (ported with switchblade PR 4, so the two copies stay
  the same): the beat still runs `App::tick`, but `RedrawRequested` presents only
  when the frame carries uploads (`FrameDesc::has_uploads`: video, plate, thumbs),
  its `Look` (items, clear, badge pointer, viewport, scale) differs from the last
  frame at rest, or `Gpu::settled()` is false (the last frame didn't present, or
  the glyph atlas refused a glyph: `TextCtx::refused`). Animating frames are never
  compared or cloned; the first frame at rest always presents. Occlusion and a
  surface resize invalidate it. `Item`, `TextItem`, `RectItem`, `RectPx` and
  `TextBg` derive `PartialEq` for it; `Item::Mask`'s `Arc` compares by pointer
  first, so a mask is not compared byte by byte.
- **`App::tick`'s idle 100 ms deadline is gone**: it only duplicated `IDLE_TICK`.
  The 16 ms split-preview wait and the caret blink stay.
- **What still relied on the render**, per the item's list: the Export page's
  progress (`has_jobs`) animates, so it presents; R7's receivers, the processor
  preview worker and expiring `notify` lines are still polled by `tick` on the
  beat, and whatever they change on screen changes the items and presents.
- **A skipped frame does not call `text_layout`**: the field it would report is the
  one already reported.

Tests: six new in `schedule::tests`, including ten seconds of beats over a static
picture making one present. Not checked here: the CPU drop itself (abner does not
build off macOS: figleaf's CoreText backend). Check with `top -pid` and `sample`
on a paused window and on the launch window.

## 2026-12-16 — Index and metadata at the front of every export

Rob's rule (CLAUDE.md, "Container layout"): fast seeking on slow drives and in-place metadata
edits are worth a few KB to a few MB per file, whatever ffmpeg and mkvmerge do by default.

- **Matroska:** the muxer reserves a Void after `Tracks` (FilmCraft `MuxOptions::reserve_bytes`,
  sized by `front_index::mkv_reserve`); the Cues go there, then `mkv_append` puts Chapters and
  Tags in the room left (`mkv_place_front`). Attachments still follow the clusters.
- **MP4/MOV:** the muxer reserves a `free` box after `ftyp` (`reserve_moov`, 64 KiB + 16 bytes a
  sample); after the chapter/tag passes `front_index::seat_moov` puts the `moov` there with
  padding after it. A `moov` that outgrows the reserve is seated by shifting the media and
  patching the chunk offsets.
- Measured on a 10-minute 60 fps H.264/AAC copy export: `moov` 250 KB in front of a 1.8 MB
  `free`; the MKV's Cues in front with a 67 KB Void after them; ffmpeg seeks both.
- `index_appended` read an 8-byte Void size with a `u8` shift that overflowed; the larger
  SeekHead space made that path live.
- Tests: `mp4_exports_start_with_their_moov`, `front_index::tests`, and
  `matroska_track_tags_attachments_and_chapters_are_indexed` checks Cues, Chapters and Tags sit
  before the first cluster.

## 2026-12-16 — An unfinished MKV export states its length

A `*.export.partial.*.mkv` left by a stopped export showed a thumbnail in Switchblade, no
metadata, and stalled. The writer put `Info/Duration = 0` in the header and back-patched it
only in `finish` (RFC 9559 requires a Duration above zero). ffprobe and mpv treat 0 as
unknown and guess; FilmCraft and fastmkv believe it, so Switchblade computed a one-frame clip.

- **Duration in place.** `LiveFile` finds the header's Duration and rewrites it after every
  cluster to the end of the frames that cluster closes, so a running or abandoned export says
  how much it holds. `finish` still writes the final value.
- **Frame rate.** The video track carries `DefaultDuration` (one frame at the export rate), so
  a reader gets the rate from the header (fastmkv needs it for Switchblade's fast probe).
- Test: `a_running_export_is_playable_up_to_its_last_cluster` reads the unfinished file's
  Duration and DefaultDuration.

## 2026-12-14 — Edit Mask: opens on Automatic, sidecar masks, no dead end

Asked for after the first pass at the panel:

- **Automatic first.** The mask tile and Autodetect open the editor on Automatic;
  Paint mask (M) opens Manual. The title reads "Edit Mask".
- **One picker.** Automatic | Manual is the app's joined `segmented` control (one
  frame, shared edge, the chosen half blue); the constrain switch is the processor
  cards' pill (`draw_rail_switch`). Autodetect left the button bar (D still flips).
- **Nothing found** is a message in the column and on the bar, with what to widen;
  the setup stays live and Detect reads "Detect again". The retry buttons and the
  `Detection::Nothing` state are gone. In Automatic, Esc stops a run or drops a
  proposal, else leaves the editor as in Manual.
- **Sidecar.** A `<name>.mask.png` beside the video (what Export writes) is the
  editor's starting mask when the processor has none, and the plain mask editor's too.

## 2026-12-13 — Mask editor panel: Automatic | Manual

Asked for: a clearer mask selection panel, from Rob's Abner v2 mockups
(876:7536 Manual, 876:7770 Automatic, 874:7451, 888:8421).

- **One switch.** The column opens with Automatic | Manual in place of the
  Autodetect toggle's "‹ Brush" back button; D and the bar's Autodetect still flip it.
- **Manual.** Brush Size with a value box and a blue slider, 16/32/64/128, View, and
  Mask: Invert, Clear, Export…, Import… (the Mask menu's panels). Coverage is one line
  under them; shortcuts sit in a bordered box.
- **Automatic.** Constrain Search Area is a switch, the range is two radios (entire
  clip, around the playhead) with the handles' times under them, Frames is a stepped
  slider with its stops named, and a full-width Detect (Stop, Run again) runs it.
- **Keyframe scrubbing.** In the editor a scrub seeks to the nearest keyframe unless
  the frame is cached; the clock adopts it, so Done renders the frame on screen.
- **Not taken from the mocks.** The canvas's "Editing mask" label and blue frame, and a
  Feather slider (the review bar's Edge ± is the same idea).

## 2026-12-13 — Outputs record their pipeline; restore it on the original

Asked for: every file Abner writes should say how it was made and from what, so
the original can be found and the pipeline re-run.

- **Embedded.** MKV/WebM exports carry `ABNER_PIPELINE` (JSON), `ABNER_SOURCE` and
  `ABNER_SOURCE_BLAKE3`. The document is the recovery recipe's `Operation` plus the
  source's identity (name, size, BLAKE3 quick and full), processor schema
  fingerprints, the build, and the source's own document as `parent`, so a lineage
  reaches back to the camera original. Masks are run-length encoded so they fit.
- **Standalone.** `.abner-pipeline` files (File > Save Pipeline…, no render; or
  `abner pipeline save`) can travel without the media; `abner pipeline find`
  locates the original under folders by hash.
- **Restore.** File > Restore Original Pipeline… (shown only when the focused clip
  carries one; opening a `.abner-pipeline` does the same) flattens the lineage
  where the steps compose, finds or asks for the original, opens it, restores
  chain, masks, timeline and Export settings, and lists every mismatch in one alert.
- **Not yet.** MP4/MOV outputs carry nothing (no ilst writer for a custom key).
- **Packages** (same day). `.abner-package` is a stored zip of the flattened
  pipeline, the original and the masks as PNGs, ready to render elsewhere. File >
  Save Package… or `abner pipeline package`. Opening one unpacks the original into
  the cache and restores; edited mask PNGs win over the document's masks.

## 2026-12-13 — Export: play the encode, while it renders and after

The Export page's transport moved through the live preview's in-memory tail
(128 MB of rendered frames, about five at 4K), so the seek head snapped between
those few frames and Play stopped at their end; the encoded file opened only from
its queue entry.

- **Finished export.** It opens in the review player as soon as it is published,
  at the frame being reviewed.
- **Running export.** The Matroska writer leaves the segment size open and writes
  each cluster whole, starting one at a video keyframe after 1 s, so the written
  prefix reads as a complete file up to its last GOP. `LiveFile` publishes the bytes
  through each whole element and the media time they reach (`media_io::LiveExport`);
  the page's transport opens `Player::spawn_prefix` over that prefix, clamps seeks
  to it, draws it on the seek bar, and reopens on a longer prefix when a seek or
  playback reaches the edge (playback waits there otherwise). Follow returns to the
  live preview. Nothing written yet: the transport does nothing.
- **MP4/MOV targets** stay plain, unfragmented movies: a scratch Matroska packet
  copy (`LiveTee`, no second encode) beside the working file is the live view,
  deleted with the job.

## 2026-12-14 — Timeline saves only in place; a saved clip is clean again

- Timeline's footer Save and ⌘S are gone: the source changes only through File >
  Save In Place…, on purpose. ⌘R / ⌘E still write new files; Sources keeps ⌘S
  (a numbered copy with the crop as metadata).
- After an in-place write, `App::on_disk` holds the edit written. While the clip's
  edit still equals it (an ordered Matroska trim keeps its cuts on the timeline),
  nothing is unsaved: Save In Place and Save are disabled and the source card is
  back to Unmodified (grey, no COPY tag), as in Figma Abner v2 1095:9038. Before,
  a Matroska clip stayed COPY with Save In Place enabled after saving.

## 2026-12-13 — Pick B, read the delta, see the cuts, save without overwriting

From the same UI review (items 5–10).

- **The pair.** B was always "the clip after A". ⇧1–9 pins any clip as B (again
  unpins), and compare modes label the pair on the canvas.
- **Delta (TASKS 15, 16).** `compare.delta_style` / `H`: abs, heat (turbo ramp) and
  signed (warm = A brighter, cool = B brighter), each with a legend scaled by gain.
- **Cuts.** The lanes close up over removed ranges, so a cut was invisible. Each now
  has a marker on the ruler: hover shows what was removed, click restores it.
- **Errors.** Refusals and failures were a footer line that was easy to miss; they
  also toast over the canvas for 6 s.
- **Save.** ⌘S wrote the metadata edit over the source. It now writes a numbered
  copy beside it (temp file, then rename) and opens that; overwriting is File > Save
  In Place…, with no shortcut and a confirmation, and only for metadata/container
  edits. The Timeline footer's "Save Changes" (truncated to "Save Char") is "Save".
- **README** brought up to date with the tabs, keys and the above.

## 2026-12-13 — One meaning per verb and per key; ⌘Z reopens a closed clip

From a UI review (items 1–4). Each fixes a place where the same word or key did
different things depending on the page.

- **Words.** The tabs read Sources · Timeline · Process · Export (they read
  Sources · Edit · Render, from the Signal header design, while code and docs said
  Timeline / Process). "Render" meant four things: the Process tab, Timeline's
  file-writing button, Sources' "Render Copy", and Process's segment preview. Now
  file-writing buttons are **Save Copy** / **Save Cut** (⌘R) and **Export** (⌘E);
  Process's segment button is **Segment** (⇧P) and its rail heading **Previews**.
  ⌘R does nothing on Process, so it always writes a file. File names keep
  `.render.` so existing outputs and numbering still match.
- **Closing a clip.** `close_active` dropped the timeline edit whatever clip was
  closed, and a bare ⌫ on Sources closed the focused clip with no way back. The
  edit now follows its clip (close, duplicate and add all shift `cut_video`), ⌫
  no longer closes, and ⌘Z reopens the last ⌘W'd clip with its crop, mask and
  edit (`App::closed`, 16 deep, decoders not kept).
- **Keys.** Space toggled the focused stage on Process (2026-11, `9017afa`); it is
  play / pause there too, and B bypasses. `[`/`]` were brush size in the mask
  editor and source walking on Process; they are speed everywhere (brush is
  `+`/`-`). ⌫ reset speed off the timeline; `\` does now. ←/→ seeked a second on
  Sources and stepped a frame on Timeline and Process; they step a frame
  everywhere, ↑/↓ take the `seek_step` jump, and ⇧-arrows are keyframes on Sources
  as on Timeline and Export.
- **Discoverability.** `?` draws the page's shortcuts beside the shared ones
  (`src/shortcuts.rs`), and a header tab's tooltip names its key.

## 2026-12-13 — The four failing app tests

Four `app::tests` had failed since the Render page commits `f931ade` and
`44c08f0`. The page's behaviour is unchanged; the tests followed the redesign:
- `canvas_bar_metrics_match_across_all_pages`: the Render tool bar now wraps to
  two rows under 316px, not 440px (`44c08f0` changed it on purpose).
- `processor_scrub_release_supersedes_old_decode_and_skips_hidden_sources` and
  `processor_drag_shows_landings_and_settles_without_release` find the seek
  track in the drawn frame; it is 8px tall now, not 4px.
- `fullscreen_process_inspector_slides_over_the_picture_and_accepts_input`
  clicked the inspector's on/off switch, which `f931ade` removed. It now opens
  the preset menu from the fullscreen inspector and closes it with Escape,
  checking that Escape reaches the menu before it leaves fullscreen.

`processor_drag_shows_landings_and_settles_without_release` had also failed
about one run in three on its own (noted as pre-existing in earlier entries).
Its last step returns to a cached frame and expects no queued seek, but the
scrub asks `seek_cached` for half a frame before the frame (`source_seek`),
which is resident only once the landing's rewind window has converted, after
the landing itself; and the obsolete seek it parked was a real one, which sets
the reader decoding away and can evict that frame. The step now waits (with a
deadline and an assertion) for the span to be resident and only marks the
obsolete seek in flight. 50 runs alone and five full suites passed.

The app still treats a Process-page scrub back to a frame whose predecessor is
not resident as cold (queued behind an in-flight seek), though the exact seek
would land on the cached frame. That is unchanged here.

## 2026-12-13 — R23. Launch, rail and CLI-flag fields in state structs

Three commits, each a field grouping and a rename of every use, nothing else
(R22's method, which the owner chose to apply whatever reads the fields):
- `LaunchState` (`App::launch`, in `launch.rs`): `logo_aspect`, `plate_size`,
  `plate_horizon`, `video_splash`, `backdrop_src`, `backdrop`, `recent`,
  `drag_hover`, names unchanged.
- `RailState` (`App::rail`, in `rail.rs`): `scroll`, `width`, `resize`,
  `copy_drag`, `status`, `visible` (was `sidebar_visible`), `slide` (was
  `rail_slide`), `show_detail`, `detail_slide`, and the fullscreen rail's
  `fullscreen_open` / `fullscreen_slide`. `fullscreen_inspector_open` is the
  inspector's, not the rail's, and stays on `App`.
- `Pending` (`App::pending`, in `mod.rs` beside `App`, fields private since the
  page files are its child modules): `processor_mask`, `mask_ask`,
  `autodetect`, `frame_detail_boot`, `cut_boot`.

Fields keep their declaration order and doc comments; each struct's `new` sets
the constructor's values. `mod.rs` no longer imports `Backdrop` and `RecentRow`
(only the struct names them; the tests still import `RecentRow`). No behaviour
change: `--crop`, `--mask`, a 130px-rail `--crop`, `--no-detail`, `--cut` and
`--processor-mask-ask` captures match the build before each commit, apart from
pointer and timing noise the old build shows against itself; the launch window
matches by eye. The same four tests fail before and after, as in R22.

## 2026-12-13 — R22. Mask, Crop and autodetect fields in state structs

Three commits, each a field grouping and a rename of every use, nothing else:
- `MaskState` (`App::mask_page`, in `mask_page.rs`): 15 fields, `mask_` dropped —
  `erase`, `view`, `coverage`, `undo`, `redo`, `history_id`, `status`, `save`;
  `brush_diameter`, `brush_slider_drag`, `painting`, `stroke_last`,
  `stroke_before`, `editor_baseline`, `leave_prompt` keep their names.
  `MaskState::new` takes the configured brush size.
- `CropState` (`App::crop_page`, in `crop_page.rs`): `drag`, `last_click`,
  `aspect`, `export`.
- `DetectState` (`App::detect`, in `detect.rs`): `range`, `drag`, `panel`,
  `samples`, `samples_drag`, `sensitivity_drag`, `area`, `area_visible`,
  `result`, `watermark_task`.

Fields keep their declaration order and doc comments; `masks`, `mask_mode` and
`crop` stay on `App`. R22 asked for R21's method, whose rule moves a field only
if nothing outside its page reads it; every one of the 29 fails that (the
shared editor code R19 left in `mod.rs` — `begin_editor`, `finish_editor`,
`record_mask`, `paint_at_cursor`, `active_marquee`, `apply_watermark` — and
`tick`, `activate`, `mouse_down`, `cursor_moved` read them, and the pages read
each other's). The owner chose to group them anyway, so every field is
`pub(super)`; the later task that makes the state structs' fields private is
where those uses get settled.

No behaviour change: `--mask`, `--crop`, `--crop x,y,w,h` and
`--processor-mask-ask` captures match the build before each commit, and the 12
autodetect tests pass. Four tests fail on this branch before and after R22,
from the Render page commits `f931ade` and `44c08f0` made in the same checkout:
`canvas_bar_metrics_match_across_all_pages`,
`fullscreen_process_inspector_slides_over_the_picture_and_accepts_input`,
`processor_drag_shows_landings_and_settles_without_release` (also the old
flaky one) and `processor_scrub_release_supersedes_old_decode_and_skips_hidden_sources`.

## 2026-12-13 — R21. The timeline's own fields grouped into `TimelineState`

`src/app/timeline.rs` defines `TimelineState`, `App::timeline`, holding the nine
`App` fields that only timeline code (and the constructor and tests) used, with
the `cut_` prefix dropped: `frames`, `gop`, `thumbs`, `chapter_first`,
`chapter_seen`, `chapter_wheel`, `posters`, `edge_grab`, `hot`. `TimelineState::new`
gives the values `App::new` gave (`posters` starts true, so no derived
`Default`). Uses are renamed and nothing else changed; the five fields tests set
or read are `pub(super)`.

R21 listed 21 candidates; by its own rule (every use outside `timeline.rs` in the
constructor or a test) the other 12 stay on `App`, because code in `mod.rs` reads
them: `cut_tab` (scroll routing), `cut_scrub_press`, `cut_band_base` and
`cut_drag` (`mouse_up`; `cut_drag` also in `tick` and `crop_page.rs`),
`cut_hover_at` and `cut_prefetch` (`prefetch_hover`), `frame_changes`,
`cut_thumb` and `split_preview` (`tick`, frame-detail drawing), `cut_picks`
(the picked segment lookup), `cut_last_t` (`tick`) and `split_tool`
(`crop_page.rs`'s cursor). Moving those needs that code moved first.

No behaviour change: `--cut`, `--mask` and `--crop` captures match the R20
build's. The capture helper used until now took the first on-screen Abner window,
which can be another Abner the user has open; it now takes the window owned by
the process it started.

## 2026-12-13 — R20. Launch window, rail and shell in their own files

Three commits, everything moved byte for byte (each new file differs from the
old `mod.rs` only by `use super::*;` and `pub(super)`):
- `src/app/launch.rs`: `RecentTile`, `RecentClip`, `RecentRow`, `Backdrop`, the
  launch setters, `tick_backdrop`, `launch_frame` (which holds the plate and logo
  layout) and the `impl App` block holding `push_recent_row`.
- `src/app/rail.rs`: `SourceRailLayout`, `SourceStage`, `SourceRowMetrics`,
  `SourceCardLayout`, `build_sources`, `build_inspector`, the rail resize and the
  inspector fold, `draw_rail_grip`, `sliding_rail_width`.
- `src/app/shell.rs`: `Workspace`, `Control`, `HeaderStyle`, `ModeSelector`,
  `controls`, the header toggles, `build_transport`, `build_status_line`,
  `footer_fullscreen`, `footer_button`, `footer_bar`, `draw_cut_footer_button`.

Kept in `mod.rs`: `App::workspace` (the rail calls it too, R19's two-files rule);
`SidebarFold` (shared with the Process and Export pages); `rail_sliding` and
`over_sources` (they reach past the rail). `draw_rail_grip` and `footer_bar` are
re-exported `pub(crate)` from `mod.rs`, since the Process and Export pages call
them by their `crate::app::` paths; `RecentClip` and `RecentTile` are imported
under `#[cfg(test)]`, as only the tests build them. `mod.rs` is 5,080 lines
(from 6,654). No behaviour change: `--cut`, `--mask`, `--crop`, a 130px-rail
`--crop` and a `--no-inspector --cut` capture match the R19 build's (apart from
the brush ring under the pointer and the window-focus noise both builds show);
the launch window matches by eye, its backdrop being a playing video.

R20 expected `mod.rs` to hold only the struct, constructor, clock and seek,
`key`, the pointer entry points, `activate` and `build_hud` afterwards. It does
not: 177 methods and the shared drawing and formatting helpers remain, which the
moves R20 names do not reach. CLAUDE.md's status-line note named `footer_export`
and `draw_footer_end`, neither of which exists: the status line holds Fullscreen
and cut mode's buttons, and Export is the canvas toolbar's trailing button; the
note now says so.

## 2026-12-13 — R19. Mask, Crop and autodetect code in their own files

Three commits, one file each, every function moved byte for byte into an
`impl App` block with `use super::*;`:
- `src/app/mask_page.rs`: 26 functions (painting, strokes, the brush, mask undo
  and redo, save, import and export, the inspector, the leave prompt) and `Leave`.
- `src/app/crop_page.rs`: 14 functions (the marquee, `aspect_buttons`,
  `build_crop_labels`, `export_crop`) and `CropGrab`.
- `src/app/detect.rs`: 24 functions (the autodetect setup and review,
  `detect_watermark`, `poll_watermark`, the `detection_*` helpers),
  `Detection` and `DetectionReview` with its `impl`.

The task's rule that a function used by two of the files stays in `mod.rs` was
applied with a call graph of the candidates: `ensure_mask`, `record_mask`,
`inplace_mask`, `full_crop`, `active_marquee`, `draw_aspect_buttons`,
`build_crop_layer`, `build_marquee`, `detection_panel_rect`,
`refresh_detection_review` and `autodetect_setup` stay. Left as not these pages
(leave when unsure): `begin_editor`, the shared editor's entry; `applied_crop` and
`crop_schedule`, the input crop playback applies; `open_processor_mask`, the
Process page's; `set_logo_aspect`, the launch logo. The only edits are
`pub(super)` on what `mod.rs` and `tests.rs` reach, and a `mod` line and an import
per file. `mod.rs` is now 6,654 lines (from 7,642). No behaviour change: `--mask` and `--crop`
captures of each commit's build match the R18 build's. The autodetect page cannot
be reached from the command line without a processor that takes a mask (the
default build has none), so it rests on the existing autodetect tests.

## 2026-12-13 — R18. The timeline UI in `src/app/timeline.rs`

The cut-mode `impl App` block (2,187 lines, doc comment included) moved to
`src/app/timeline.rs` with `use super::*;`, together with the six types the task
names (`CutDrag`, `ThumbCell`, `ThumbMsg`, `SplitPreview`, `CutThumbs` with its
`impl`, `CutLanes`) and three functions from the first `impl App` block, in a
second `impl App` there: `cut_frame_cells` and `cut_encode_rail` (named `cut_`)
and `export_timeline_metadata_clips` (called only from the moved block).
`ThumbPlay` stays in `mod.rs`: the task does not list it, and the child module
can name its parent's private types. `mod.rs` is 7,642 lines (from 9,964).

Code moved byte for byte; the only edits are visibility. A parent module cannot
call a child's private items, so everything `mod.rs` or `tests.rs` reaches in the
moved code became `pub(super)`, as the compiler named them: five types
(`CutDrag`, `CutThumbs`, `SplitPreview`, `ThumbCell`, and `CutLanes`, which
`cut_lanes` returns; `ThumbMsg` stays private), 50 functions (including
`CutThumbs::new` and `slot_of`) and 17 fields. `mod.rs` imports `CutDrag`,
`CutThumbs` and `SplitPreview`. No behaviour change. A `--cut`
capture of the old and new builds is identical outside the build stamp (the
first after-capture differed only in the lane's hover highlight, which a second
capture of each build showed to be pointer timing, not the build).

## 2026-12-13 — R17. `App`'s tests in `src/app/tests.rs`

The `#[cfg(test)] mod tests { … }` block at the end of `src/app/mod.rs` (4,662
lines, from line 9963) moved to `src/app/tests.rs`, byte for byte: the body
keeps its four-space indentation, since the task forbids reformatting, and
`use super::*;` still resolves. `mod.rs` keeps `#[cfg(test)] mod tests;` and is
now 9,964 lines. No behaviour change.

## 2026-12-13 — R16. `app.rs` is now `src/app/mod.rs`

A `git mv`, the first step of splitting `App` by page (REWRITE-TASKS Phase 3).
The eight `include_bytes!` paths to `assets/` (the header icons and the footer's
Join icon) gained a `../`; there were no `include_str!` or `#[path]` uses. No
behaviour change. CLAUDE.md, FIGMA.md and REWRITE-TASKS' search commands name
the new path (the searches now `grep -rn … src/app/`, ready for the files R17 on
add); REWRITE-NOTES' size table keeps the old name, as a dated measurement.

## 2026-12-13 — R54. The frame grid: frames are the file's own (TASKS.md item 24)

The player named frame `i` as `i × period` from the header's rate and asked
FilmCraft for it by that time, so a file whose real rate differs got frame times
the container disagrees with, a short frame count, and frames a step never
showed. Now `src/grid.rs` holds each clip's real frame start times (`SourceTime`
µs, `FrameIndex`, `Grid`), built when the player opens from a new FilmCraft call,
`MediaSource::video_times` (fork branch `abner-video-times`, commit `ad7a1486`,
pushed; the pin moved in `Cargo.toml` and `crates/processing`). MP4 and fully
indexed Matroska give the whole table; a lazily opened Matroska file gives the
spans read so far, the piecewise grid the owner chose in R49: exact there,
rate-estimated between, extended as the reader moves without re-keying cached
frames. A source with no table keeps today's rate grid and requests exactly.
Cache keys and requests are the real starts, so `shown_pts` is the container's
time. Frame step goes to the next / previous start on the FOCUSED clip's grid
(it used the first clip's rate ± half periods), and the seek bar snaps to it.

Five commits (steps 1–5). Found and fixed on the way:
- A cold exact seek into an unread part of a lazy Matroska file was snapped on
  the rate's guess and landed a frame off (1.43 s → 1.48 s); `Player::seek` now
  snaps only where the frame is known (`exact_seeks_land_alike_cold_and_warm`).
- Real times showed two things the rate grid had papered over in exports: the
  shared export fixture's `-shortest` left a gap in its video (333 ms, then
  458 ms), where the grid invented two frames; the owner chose to fix the
  fixture, so a processed export refuses a source with gaps. And Matroska's 1 ms
  times make 30 fps frames 33 or 34 ms long, so the processed export's
  constant-rate check now allows 2 ms, as its contiguity check does.

New tests on R49's clips (`r54_clip`: 25 fps under a 24 fps header, 30-then-15
fps, timestamps from 1.5 s): stepping reaches every container frame once at its
own time, the frame count is the container's (for lazy Matroska once its end is
read), and two clips of different real rates stay within a frame. All earlier
sync and seek tests pass unchanged. Left on the header's rate, as TASKS.md item
33: the "frame before" subtractions, the frame-number labels, `fps_of`, the
Process page's source side, the watermark plan, and a check that the timeline
and exports (raw container times) agree with the player on a Matroska file that
starts at an offset.

## 2026-12-12 — R49. The frame grid: survey and design, approved

REWRITE-TASKS R49 classes every use of the header's rate (bug path, origin, or
not affected) and designs the fix for TASKS.md item 24, now R54's specification
in that section. Measured: FilmCraft resolves a request as the last sample at or
before the time, after rounding to the track timebase; its decoded frames carry
no time; and it rebases a Matroska track to 0 where the container's packet table
keeps the file's start offset, so the table has to come from FilmCraft (a new
`MediaSource::video_times`), not from container metadata. Building a Matroska
file's whole table at open was ruled out: it is the cluster walk fork commit
`11ebe47d` removed (3.7 s to the first picture on a cold 2 GB file). The owner
chose a piecewise grid instead, exact in the spans FilmCraft has indexed and
rate-based between them. Found on the way and left for its own check: the
timeline's frame and keyframe lists and the exports read raw container times,
which may sit off the player by a Matroska file's start offset.

## 2026-12-12 — R8. Jobs wake the loop; Phase 1 done

`App::set_wake` takes the runner's `notify` (the same waker the players use),
right after `Runner::new` builds it, and hands it to the open `Cut`
(`Cut::set_wake`); every `Job` and `Stream` spawned later calls it when it
ends. Until this change `App::wake` was a no-op, so a finished job was found by
the next tick. The loop no longer stays hot for a pending source copy, and the
launch window's 100 ms re-poll no longer runs for pending recent thumbnails or a
source copy: both jobs wake it themselves. Decisions on each job term:
`source_copy.is_some()` in `animating` removed (its only display is a static
status line); `recent.pending()` and `source_copy.is_some()` in the launch
window's re-poll removed (`RecentRow::pending` had no other caller and went with
it); `export_page.has_jobs()` kept in both, because the Export page's queue is
not a converted job and draws a moving progress bar. The mask save, crop export,
frame copy, and every `Cut` job were never terms there. New test:
`finished_jobs_call_the_installed_wake`.

Checks by hand: an idle paused window (`--mask` on a 720p clip) runs at about
3 to 4% CPU in `top`, the same as the build before this change, so the
"no CPU when idle" baseline is not zero for reasons outside R8 (not
investigated). The mask save's "Saved …" was not checked in the window: it
needs an `S` key press, and the brief forbids injected keystrokes. The new test
covers the same wake path with Copy Frame.

**What Phase 1 delivered.** One way to hand back a worker's result (`Job`,
`Stream`, `job::take`), to tell "still running" (`Pending`) from "ended without
a value" (`Gone`, including a panic), and now to wake the loop when a worker
ends. It did not make work stop when its owner goes: dropping a job raises a
flag that only the frame-info reader reads. It added no scheduling. R53's
answers: the background reads ignore the flag because `fc::deadlined` makes its
own (TASKS.md item 30); detached work piles up when a clip is closed and
reopened mid-scan, when keyframe steps cross clips, and when the timeline's clip
changes while posters decode; and user work runs on after its window closes,
which the owner chose to make the rule through a process-level job service
(TASKS.md items 26 to 29). REWRITE-NOTES.md §5 is corrected to match: no
progress handle, `Notify` not `Waker`, what `Stream` carries, and which worker
reads the flag.

## 2026-12-12 — R60. A job service for the process: approved, now TASKS.md 26 to 31

The owner's answer to R53 was first to cancel user work when its clip or window
closes. Weighing the risks (⌘W and Backspace close a clip with no confirmation,
so one stray key would discard a long render) led to a different structure,
which the owner approved: long-running user work belongs to a process-level job
service under `Desktop`, windows submit `Recipe`s, closing a clip or window never
stops a job, and only quitting does (the recipe is already on disk from submit,
so it is offered at the next launch). Answers to the design's questions: a
user-set limit on concurrent jobs (`[jobs] parallel`, default 1), quitting asks
only when a job is running, and every Export page shows the whole queue with its
own jobs marked. The owner also gave a longer-range reason: Abner is meant to
serve other Abner instances over the network one day, and a peer can only submit
work described by data, so the service's boundary stays data only.

The work is TASKS.md items 26 (the service and its limit), 27 (moving the
window-owned work onto it, with the publishing and partial-file cautions), 28
(quit and launch recovery at the process level), 29 (the Window-menu job list),
30 (background reads stop with their owner, R53's question 1) and 31 (resuming
an encode mid-way, later). TASKS.md item 25 now says R1 to R7 and R53 are done.

## 2026-12-12 — R53. Survey: what happens to a worker whose owner is gone

A survey task; no code changed. The table (one row per production spawn site)
and the three answers are in docs/REWRITE-TASKS.md under R53, as the task asks.
In short:

- No background read uses its Job flag except the frame reader. The scan, key
  index and both thumbnail workers go through `fc::deadlined`, which makes its own
  flag, so the follow-up is one change there (take the caller's `Cancel`), not a
  one-liner per site. The cue read takes no flag at all.
- Dropping the owner of user-requested work means different things today: the
  timeline's GOP repair and the Export page's job are cancelled, while the
  timeline export, crop export, `source_copy` work, mask save and metadata save
  run to the end. Flagged for an owner decision.
- Work piles up without a count bound when a clip is closed and reopened during
  a scan (about 3 threads per open for 30 s), when keyframes are stepped across
  clips, and when the timeline's active clip changes while posters decode
  (`CutThumbs::reset` clears the 2-job cap). Deadlines bound each thread, except a
  read stuck in the kernel.
- No ordering beyond the existing thumbnail guard is needed; no scheduler task.

## 2026-12-12 — R7. Survey: the receivers that stay

A survey task (docs/REWRITE-TASKS.md R7); no code changed. Every receiver that
is not a `Job` or `Stream` after R1 to R6, with what sends on it and whether one
of those types fits without a behaviour change:

- **`App::movie_warnings`** (`app.rs`). Sent by every export, encode and crop
  job: the `WarningSender` is cloned into `Recipe::run` and friends, which report
  a published movie's warnings (`encode_recovery::notify_warnings`). A
  long-lived, many-sender channel that outlives any one worker. **Leave it.**
- **Process panel `Worker::rx: Receiver<Event>`** (`processor_gui.rs`). Sent by
  the one preview worker that lives across renders (fed through a
  mutex-and-condvar `Mailbox`): `Frame`, `Progress` (`try_send`, dropped when the
  bounded `sync_channel(FRAMES + 2)` is full), `Archived`, `Done`, each tagged with
  a generation the UI filters on. Bounded, long-lived, own protocol; a `Stream`
  ends with its worker and is unbounded. **Leave it.**
- **Export page `Job::done`** (`export_page.rs`). One result, sent by the export
  closure, but the thread is not started when the job is made: `launch` holds
  the closure until the session queue runs it (one export at a time), and the
  job also carries a pause gate, `Cancellation`, the `active` list and
  `copy_cancel`. `Job::spawn` starts at once, so it would break the queue; tests
  also build export jobs around a raw `done` channel. **Leave it.**
- **`watermark::Task::receiver`** (`watermark.rs`). One result from the
  "watermark detection" thread, so close to a one-shot, but not a plain one:
  the task carries a frame-count `Progress` and a stall watchdog (`expired`)
  that `poll_watermark` reads while it waits, its cancel flag must be an
  `Arc<AtomicBool>` for Filmcraft's `with_cancel` (which `job::Cancel::flag`
  cannot give, the same limit R5 met for `read_wave`), the ignored
  `inspect_detection_clip` test waits on it with `recv_timeout`, which `Job` has
  no form of, and six tests inject results through `Task::test_pending`'s
  `Sender`. **Not converted.** Converting would mean adding a blocking wait and an
  `Arc` accessor to `job.rs` and reshaping those tests; that belongs with R53/R8
  if anyone wants it.
- **`media_io.rs`.** The task file says three receivers; there are three
  channels, met through four types. `AudioFeed::rx` (a `sync_channel(256)` per
  audio stream, sent by its encoder thread in a `thread::scope`), `Feed::Thread`
  (the chain's input, a `sync_channel(1)` from the reader thread), and the
  writer's `frames` (`sync_channel(1)` from the chain thread, taken by
  `write_frames` or `write_webp`). All are bounded for backpressure, read with a
  blocking `recv` and fed from scoped threads that borrow the export's data;
  `Job`/`Stream` are unbounded, non-blocking and detached. **Leave them.**

So R1 to R6 converted every receiver that was a plain UI worker; what is left
is protocols and pipeline stages, as expected.

## 2026-12-12 — R6. The thumbnail workers are `Job`s

`Job::spawn_named(name, wake, f)` keeps a worker's thread name (it returns the
`io::Error` if the thread cannot start; `Job::spawn` is now built on the same
code and still panics as `thread::spawn` did), and `Job::ready(value)` is a job
that has already finished, with no thread.

Recent row: `recent::spawn_thumbs` started one `recent-thumb` thread per file on
ONE shared channel, so each entry of `RecentRow::workers` carried several
results. It now returns one `Job` per file, `workers` is `Vec<Job<ThumbResult>>`,
and `drain` polls each. A thread that cannot start still yields
`(path, Err("could not start a worker"))`, now as a `Job::ready`.
`spawn_thumbs` and `RecentRow::refresh` take the wake (`App` passes `self.wake`).

Timeline posters: every `cut-thumb` worker sends exactly one message, so
`CutThumbs`'s shared `tx`/`rx` became `jobs: Vec<Job<ThumbMsg>>`. `reset` clears
the jobs where it made a new channel (both discard what the old workers send).
The loop body in `tick_cut_thumbs` is unchanged; only its header went from
`while let … try_recv()` to a `for` over the jobs that finished this tick, which
are taken in the order they were spawned rather than the order they finished.
A failed spawn still marks the key failed. The "attention owns the decoder"
check (no new job while a seek is landing) is untouched.

Kept as it was, for R7/R53 to judge: a `cut-thumb` worker that panics leaves its
key in `pending` (no message ever names it), as before.

Seen while checking, not caused here:
`app::tests::split_guide_previews_pixels_without_moving_clock_and_restores_on_leave`
failed once in twelve full-suite runs with this change (`app.rs` line 13408) and
passes alone; ten more full runs with the change all passed.

## 2026-12-12 — R5. `job::Stream`; the timeline's frame and wave readers use it

`job.rs` gains `Stream<T>`: `spawn(wake, f)` hands the worker a `send` that
returns false once the receiver is gone and calls `wake` after each message it
delivers; `drain(each)` takes what has arrived and says whether the worker has
ended; dropping it raises its `Cancel`. Like `Job`, it wakes once more when the
worker returns or panics, after its sender is dropped, so the end is seen (an
addition to the task's sketch). Four tests: order, ended only after return, one
wake per send plus the end, drop raises the flag and fails later sends.

`Cut::frame_rx` and `Cut::wave_rx` are `Option<Stream<…>>`. In `Cut::poll` the
batch handling (sorting `frame_info`, appending `wave`) moved into `drain`'s
closure unchanged. `frame_cancel` is gone: the frame reader polls its stream's
flag (`cancel.flag()`), and `start_frame_reader` drops the old `Stream` before
starting the next, which raises the old reader's flag as the explicit store did.

Differences from the task file: `read_frames` and `read_wave` took a `Sender`;
they now take `send: &dyn Fn(Vec<_>) -> bool`, and the five test calls that
passed a channel wrap it as `&|b| tx.send(b).is_ok()`. `read_wave` still reads
`Cut::cancel`, not its stream's flag: it hands the flag to Filmcraft's
`with_cancel`, which wants an `&Arc<AtomicBool>` that `Cancel::flag()` cannot give.
`Cut::cancel` stays anyway for the encode job, and is raised in `Drop` as before.

Pre-existing, not touched: `app::tests::processor_drag_shows_landings_and_settles_without_release`
fails when run on its own ("resident target bypasses the obsolete seek
immediately", `app.rs` line 12919), every time on `main` as well. It passes in
the full suite.

## 2026-12-12 — R4. `Cut`'s one-shot receivers are `Job`s

`scan`, `cue_rx`, `encode` and `export` in `Cut` are `Option<Job<…>>`, spawned
with `Job::spawn(&self.wake, …)` (the scan and cue reads in `Cut::open`, the
re-scan `Cut::poll` starts after an encode, `start_encode`, `start_export`).
`Cut::poll`'s local `take` is gone: `cut.rs` imports `crate::job::take`, which has
the same shape, so the four `match take(…)` blocks are unchanged, status lines
included. `Cut` has its own `wake: Notify`, passed to `Cut::new` and `Cut::open`;
`App` passes `self.wake.clone()` at its three call sites and the fifteen tests that
build a `Cut` pass a no-op. `Cut::cancel`, `frame_cancel` and `Drop` are untouched,
and the encode worker still runs with the `Cut`'s own `cancel` flag (its `Job`
flag goes unread). `frame_rx` and `wave_rx` stay channels until R5.

## 2026-12-12 — R3. `KeyIndex::rx` is a `Job`

The keyframe read that ⌥← / ⌥→ start outside the timeline
(`keyframe_step`, `crate::cut::keyframes`) is spawned with
`Job::spawn(&self.wake, …)`, and `poll_key_index` drains it with `job::take`. The
log line for a worker that ends without a value is still "the reader stopped".
Replacing the index for another clip drops the old job, which raises its cancel
flag; the read does not check the flag, so as before it runs to the end and its
result is discarded. The keyframe-step tests cover the queued-press path and
pass unchanged.

## 2026-12-12 — R2. `App`'s four one-shot receivers are `Job`s

`mask_save`, `crop_export`, `frame_copy` and `source_copy` are
`Option<Job<…>>` (docs/REWRITE-TASKS.md R2). Each spawn site calls
`Job::spawn(&self.wake, …)` and returns its result in place of sending it; each
drain uses `job::take`, keeping every status line, including
`"… failed: worker stopped"` and `"Could not save source: worker stopped"` for a
worker that ends without a value. `App::wake` is a no-op until R8 installs the
loop's waker. No worker reads its cancel flag, so a mask save or export still runs
to the end when its result is never read.

Wider than the task file said: `source_copy` has five spawn sites
(`export_timeline_metadata_clips`, three in `copy_source`,
`save_metadata_changes`) and drains in `poll_source_copy`; `frame_copy` drains in
`take_frame_png`, not in `tick`. All were converted. The metadata-clips worker
had early `tx.send(Err(…)); return;` exits; they are now `return Err(…)`.
`source_copy_failure_does_not_add_a_source` injected a raw channel; it now spawns
a `Job` returning the same error and polls until the slot clears, with the same
assertions. `job.rs`'s module-wide `allow(dead_code)` from R1 is gone; only
`Cancel::raised`, `Cancel::flag` and `Job::cancel`, which no worker uses yet,
keep an item-level allow.

## 2026-12-12 — R1. `src/job.rs`: one type for a one-shot worker

The first restructuring task (docs/REWRITE-TASKS.md, notes §5). `Job<T>` runs a
closure on its own thread, sends what it returns and then calls a wake function
(`crate::player::Notify`); `poll` answers `Pending` / `Ready` / `Gone` (`Gone` =
the worker ended without sending, what `TryRecvError::Disconnected` means today);
dropping a `Job` raises its `Cancel` flag, which a worker may read and need not.
`job::take` has the shape of the helper inside `Cut::poll`, so call sites keep
their `match`. Nothing is converted yet, so the module carries
`#![allow(dead_code)]` until R2 uses it. Five tests: value through `poll`, one
wake after the send, a panicking worker is `Gone`, drop raises the flag, `take`
clears the slot on `Ready` and `Gone` only.

The wake is sent from a guard that owns the sender, so it also fires when the
worker panics (after the sender is dropped): a `Gone` job wakes the loop like a
finished one.
## 2026-12-12 — Clippy 1.98 is clean again

`cargo clippy --all-targets -- -D warnings` failed on `main` with 27 errors, most
from lints new in clippy 1.98, which blocked the "both checks pass" rule of the
restructuring tasks (docs/REWRITE-TASKS.md). Fixed with no behaviour change:
`chunks_exact(N)` → `as_chunks::<N>()` for pixel loops (same chunks, remainder
dropped as before); `#[allow(clippy::too_many_arguments)]` on four functions, as
the repo already does elsewhere; `Event::Archived` boxes its `preview_disk::Writer`
(328 bytes against 72 for the next variant); collapsed `if let` chains, a match
guard for the fullscreen `F` key, `then_some` where the value is a plain
expression, `filter` + `map` for a `filter_map(… .then(…))`; an empty
`if matches!(…) {}` in `cut_action` removed; and `fit_alpha_crop` moved above
`spatial.rs`'s test module, unchanged.

## 2026-12-11 — Timeline edge drags close up on release, tweened

Since the lanes close up over removed material (2026-12-10), an edge drag
re-laid the timeline on every pointer move: a clip trimmed at its start stayed
pinned to the seam while the pointer walked away, and the clips after a trimmed
end slid under the pointer mid-gesture. Now the grab freezes the layout
(`Cut::hold_layout`): material already gone stays closed, material the drag
removes stays OPEN as empty space (the edge follows the pointer), and material it
regains opens at once. On mouse-up (`settle_layout`) the gaps the drag opened
close over `SETTLE_S` (250 ms, smoothstep), so the clips after it are seen moving
to where they land. `pos`/`source` take a weighted layout (each removed range
with how far it is closed), so drawing and hit testing follow the tween with no
second path. Any other edit to the cuts ends the tween at once.

## 2026-12-10 — Keyframe steps land on keys that sit off the frame grid

⌥← / ⌥→ on a 4K Matroska clip moved the playhead and left the picture alone, or
stuck on one keyframe. The player names frames on a fixed-rate grid from the
header's rate (`index * frame_s`); that file's real rate is 23.98 against a
header 23.976, so its keyframe timestamps sit up to most of a frame off the grid
(301 ms adrift by the end of 30 minutes). Two faults followed:

- An exact seek whose target fell more than the 1 ms tolerance BEFORE its
  keyframe's grid time matched no cached frame, ever: the reader decoded the right
  frame, but `Cache::pending` still held the caller's time. `Player::seek` now
  names its target as a grid frame (`grid_index`, the inverse of `fc::request`'s
  quarter-period offset; the reader publishes the grid in `Shared::grid` and maps
  times the same way), so a target is the frame that holds it: one that began up
  to a quarter period before it, else the next.
- The landed frame's grid time was adopted as the clock, just past the key's own
  time, so the next ⌥← found the same key. A keyframe step no longer adopts: the
  clock stays on the key's time, the timeline's number. The arrow frame step
  leaves from the frame on screen when the clock rests within a frame of it.

Not fixed: the grid itself. On such a file frame labels drift from the container's
timestamps and about one real frame in 6000 is never shown by a frame step. The
player needs per-frame timestamps (as animations already have in `starts`) for
that.

## 2026-12-10 — No encode lamp in the footer

The status line's STREAM COPY / PARTIAL RE-ENCODE / FULL RE-ENCODE chip beside
Fullscreen is gone: the rail's clip card carries that status now (and the timeline
inspector's foot still does). `encode_status` is unchanged and still feeds both.

## 2026-12-10 — Chapters and cues stay on their frames; lossless exports reach the packet copy again

On the closed-up lanes a chapter flag and a subtitle cue are placed with `Cut::pos`, the
time an export gives them (`output_chapters`, `subtitle_tracks`), so both move with the
frame they were set on; `chapters_and_cues_move_with_their_frames` holds the two
together. A chapter set on a removed frame no longer leaves a flag at the seam (the
export drops it too), and a cue wholly inside a cut takes no room.

The metadata-copy export (2026-12-10) claimed every lossless single-range export from an
MP4, including an untouched whole file and an MKV destination, which it then refused
("metadata copy requires MP4 or MOV…"), and it skipped the checkpoint. It now runs only
for an MP4/MOV destination with a trim or a crop to write; everything else is the
checkpointed packet copy. Three tests predated that feature or the delete-then-seek and
were brought up to date (an upright MP4's crop is metadata, a rotated one's needs rendering).

The status lamp follows the same rule: a saved crop that `metadata_edit_for_active` can
write reads STREAM COPY, as `source_copy_blocker` already allowed, instead of FULL
RE-ENCODE. A crop still being drawn (the marquee) reads FULL RE-ENCODE until it is applied.

## 2026-12-11 — Save single MKV trims as Ordered Editions

A single-range trim on an MKV can now be saved in place or exported in copy mode as a
Matroska Ordered Edition. Abner remuxes the original compressed packets without decoding
or encoding, stages the new file, then replaces the source. The enabled default edition
plays only the selected source-time interval in players that support Ordered Chapters;
Abner keeps its source-time trim in the project sidecar. Matroska crop metadata is still
unavailable in the pinned writer, so Save Changes stays disabled for MKV crops and the
hover explanation says why. Multiple kept ranges still export as separate files.

## 2026-12-10 — The timeline closes up over cuts

A trim or a delete used to leave a dashed ghost where the material had been, with the
clips either side staying at their source times. The lanes now draw timeline time
(`Cut::pos`, source time with the cuts taken out; `Cut::source` back): a clip trimmed
at its start sits where the trim began, and every clip after a trimmed end moves up
against it. Cuts are still source-time ranges in the model, the player and the export.
The ruler reads output time. The view's lowest zoom is still the whole source, so the
scale does not jump as material goes; the lanes are simply shorter. An edge drag moves
the edge by the distance dragged (`cut_edge_grab`) instead of to the time under the
pointer, which shifts as the lanes close; where a cut was closed, the pointer's side of
the seam picks the left clip's end or the right clip's start, and dragging it out puts
material back. Gone with the ghost: clicking a removed range and pressing X to restore
it (`cut_restore`) — undo and the edge drag do that.

## 2026-12-10 — A held keyframe step shows the keyframes it passes

⌥← / ⌥→ (and the arrow frame step) held or pressed faster than a seek lands moved
the playhead and left the picture where it was until the key was let go: each
landing was dropped because a newer press was already queued (`superseded_seek`
in `tick`), and on heavy footage every landing is superseded. A 4K HEVC clip
showed 1 of 10 keyframes. A key's step now sets `App::step_seek`, and `tick`
draws such a landing on the way to the newest target, as an edge drag's are; the
clock stays on the newest target and only the last landing is adopted. Pointer
seeks still drop what they supersede (`seek_all` clears the flag).

## 2026-12-10 — Lossless metadata Save Changes and copy exports

Sources crop edits and single-range Timeline trims/crops can now be written into
MP4/MOV container metadata without encoding compressed media packets. Save Changes
stages a complete remux, refuses unsupported auxiliary tracks, then replaces the
source in place only after the staged file is complete. Export can produce a new
copy-mode file with the same metadata edit; Timeline edits that produce multiple
kept crop spans produce one output per span and open those files in Sources.
MKV trims use an Ordered Edition; MKV crop metadata and edits the selected container
writer cannot represent must be rendered through Export.

## 2026-12-10 — Disable unavailable metadata saves

The Save Changes controls use a muted disabled treatment when the current edit
cannot be represented in place, show a hover explanation, and their click action
is inert in that state. The explanation now distinguishes MKV crop edits from
single trims, which can be saved as Ordered Editions.

## 2026-12-08 — Processors return long chunks in parts

A processor that finishes more frames in one call than the host's batch bound allows was refused after it had rendered them: a hundred 1280×720 frames are 553 MB against the export's 512 MiB. `Session::drain` lets it return the first frames from the call and the rest on request. Exports, previews, the CLI and the processor probe ask after every input and every finish until each stage is dry. Each batch is still bounded, and existing processors are unchanged.

## 2026-12-08 — Active clip card

Timeline, Process and Export share the 42-point Figma clip card. The thumbnail sits beside the filename and format tags. Untouched footage has a neutral striped background. Copyable edits turn it green, and edits requiring encoding turn it purple. Hovering ENCODE shows the reason.

## 2026-12-08 — File format badges

The upper-left file card and fullscreen viewer show a colored source badge followed by COPY or ENCODE, resolution, frame rate, codec and container. COPY means the current edits permit lossless packet transfer. Hovering over ENCODE shows the reason in both the workspace and fullscreen. Processor previews show their output resolution and rate.

## 2026-12-08 — Timeline Backspace

Backspace deletes the selection in one undo step, or the clip under the playhead when nothing is selected. It pauses and moves to the start of the first kept clip after the last deletion. With no later clip, the playhead stays in place. Command–Left, Control–A and Control–B go to the current clip’s exact start.

## 2026-12-08 — Reopen files in their existing project

Reopening a source from Finder, File > Open, a drop, or the recent-project list brings its project window forward. A selection containing new files adds them to the first matching project in selection order.

## 2026-12-07 — Multiple document windows on macOS

Finder opens each selection in its own Abner window when the active window already has sources. Selecting several files together opens one comparison. The native Window menu lists the clip names and switches between windows. File > Open continues to add sources to the window that opened the picker.

## 2026-12-07 — Resume recent projects

Selecting a recent project on the launch screen restores the focused source, its displayed frame and the workspace page. Playback opens paused.

## 2026-12-05 — Fullscreen pipeline sidebar

On Process and when viewing an export render, moving within four points of the fullscreen video's left edge slides the pipeline or export sidebar over the picture. It retreats when the pointer moves more than 32 points past the panel. The right edge uses the same gesture for the Process settings inspector when a pipeline contains a processor, including during preview renders. Both panels preserve the fullscreen video framing and their workspace visibility settings.

## 2026-12-05 — Figleaf footer buttons

The workspace footers use the Bottom Bar component’s outlined 28-point buttons, SF Pro labels and raised shortcut caps. Timeline uses the design’s Split and Join vectors, drive and sparkles glyphs, and purple destructive action. Timeline renders Split directly from the Figleaf export. It keeps its 90-point width at the minimum window size so the shortcut cap fits. The adjacent actions contract to share the remaining space.

## 2026-12-05 — Whole processor descriptions in the Render Pipeline dialog

The dialog's description wraps instead of ending in an ellipsis on one line, and the heading grows by the lines it needs, down to a floor that keeps the settings their room (a longer text ends in an ellipsis there). Layout cannot measure text, so the runner asks the renderer for the wrapped height before the frame is laid out (`Panel::description_query`, `Gpu::wrapped_height`), once per processor and width.

This was found as a slow tag: Interpolation selects a processor with a 391-character description, and figleaf's one-line truncation shaped every prefix of the paragraph on each frame (about 305 ms). figleaf's `ellipsize` now bisects for the cut (about 9 ms for the same text).

## 2026-12-05 — Figleaf workspace header

The workspace header follows the dark Signal instance in Abner Design System v2, with centered workspace buttons, 13-point semibold labels and a charcoal selected button with an orange outline. Each workspace button centers its 20-point icon slot and SF Pro Rounded label together with a one-point gap and four points of trailing padding. Edit opens the timeline and Render opens the processor workspace. Sidebar icons remain visible at both ends of the header. The footer shows the encode status when space permits.

## 2026-12-05 — Process preview tags and Renders list spacing

Render cards sit inside a padded scrolling area. Renders and Export Queue use a plain Clear label. The Process preview bar shows height and frame-rate tags for the displayed image.

## 2026-12-05 — Group workspace footer actions

Sources, Timeline, Process, and Export group their actions at the left of the bottom bar with raised shortcut keycaps. The build stamp stays at the right when it fits. Fullscreen shows the Return arrow for the default Enter binding.

## 2026-12-05 — Process preview comparisons

Sources and Process share the six-mode selector above the picture, starting with Single. On Process, Tab swaps the source and rendered frames in the current comparison. With no render at the playhead, the viewer shows the source and dims the selector.

## 2026-12-05 — Canvas view selector and shortcut caps

The Sources canvas uses a compact eight-segment selector with a blue active view. Crop and Mask open the focused source’s editors. Process shows the Tab shortcut on its Source and Rendered controls, and Export shows ⌘E on its canvas action.

## 2026-12-05 — Canvas button bars

Sources and Timeline show shortcut keycaps on the warm charcoal bar below the picture. Pipeline (⌘P) opens Process for the source or the segment pipeline on Timeline. Narrow bars use shorter controls to keep the actions reachable. Process and Export share the new bar dimensions and surface.

## 2026-12-05 — Export sidebar matches Process

Export Settings and Export Queue use the Process sidebar’s heading alignment, inset charcoal panels, and bottom spacing. The destination fields use light text on dark controls, and the empty queue explains when jobs appear. Clicking the three-dot divider folds or reopens the queue with the same slide as Process’s Renders pane.

## 2026-12-05 — Reopen a segment crop from the inspector

Clicking a kept segment’s crop icon opens its editor with the saved crop. The editor uses the current frame when it belongs to the segment and otherwise seeks to the segment’s start.

## 2026-12-05 — Reopen a segment pipeline from the inspector

Kept segments with a pipeline show the processor glyph in the Segments pane. Clicking it opens that segment’s Render Pipeline dialog in place, including when another segment is selected.

## 2026-12-04 — Segment crops and render pipelines

The Timeline Segments pane marks applied crops. Pipeline opens the Render Pipeline dialog for the selected kept segment, or the one under the playhead when nothing is selected. Timeline Save includes those stages and their settings. Timeline Render runs each segment’s stages with its crop and opens the resulting ProRes MOV as a source for further processing or export. Multi-segment renders use the source canvas size and retain each segment’s output frame timing.

## 2026-12-04 — Export status panel on demand

The Export preview uses the space below it until an export enters the queue. The selected job then shows its progress and result. Clearing the finished job returns that space to the preview.

## 2026-12-04 — Timeline clip summary

Timeline shows the active clip’s live thumbnail, filename and format tags above the Sources list, using the same card as Process and Export.

## 2026-12-04 — Preset descriptions

A processor preset has a `description` (`abner_processor_api::Preset`, empty = none), and hovering the preset's name on Process or in the Render Pipeline dialog shows it in the same tooltip a setting uses (`Panel::preset_tip`, `push_tip`); nothing shows while the name is being typed. The built-in interpolator's four presets describe themselves. A custom preset takes an optional `"description"` in its JSON file: there is no editor for it in the app, and saving over the preset keeps what the file had. The field is a source break for every processor that builds a `Preset` literal; `Preset` now derives `Default`, so a literal ending in `..Default::default()` survives the next one.

## 2026-12-04 — Timeline clip keys: B / E trim, clip moves, ⌘A

On the timeline `B` makes the playhead the beginning of the clip it is in and `E` its end: a split there, snapped as `S` snaps (the nearest keyframe, or the frame with frame snap), with the part of the clip before / after it removed, one undo step (`Cut::trim_clip`, `CutAction::Trim`). When the snapped start lands past the playhead, the playhead moves onto the clip's new first frame. A trim whose snapped point is the clip's own edge does nothing and the status line says why. `E` no longer exports; that is ⌘E and the footer's Export button.

⌘← or ⌃B goes to the start of the clip under the playhead, ⌘→ or ⌃E to its last frame, ⌃W to the start of the next kept clip (nothing when there is none), and ⌘A picks every clip on both rows. lib.rs produces these keys only while the timeline is up (`App::timeline_keys`), so the chords mean what they did on the other pages.

## 2026-12-04 — ⌥← / ⌥→ step a keyframe

On every page but Export, ⌥← and ⌥→ move the clock to the focused clip's previous or next keyframe, exactly, with every stream on that frame. The timeline steps through its own model (⇧← / ⇧→ still work there). The other pages use the kept `Cut`'s keyframes when it is this clip's, and otherwise read them once per clip on a worker (`App::key_index`, `cut::keyframes`); a press made during that read is applied when it lands. On Process the move goes through the panel's transport. A focused text field keeps ⌥-arrow as a word move.

## 2026-12-04 — Render Pipeline picker

The Add Processor dialog follows Figma frame 955:9385. Click a row to inspect its settings and use its checkbox to include or remove it. Click Apply to save the checked processors and their settings together. New stages append in the order checked. Revert, Escape and the close button discard the draft.

## 2026-12-04 — Clear the Renders and Export Queue lists

Both sidebar headings carry a Clear button left of the count pill (`app::sidebar_clear`, one rectangle drawn and hit). On Process it deletes every finished render of the focused source, saved previews included (`Panel::clear_renders`). On Export it drops every finished, failed or stopped job from the queue, the shown one too, and touches no file (`Page::clear_queue`). A running or queued job stays in both lists; it keeps its own cancel.

## 2026-12-04 — Recover interrupted encodes

Abner saves queued and running exports, crop encodes, timeline renders and GOP repairs before work starts. On launch, each interrupted job can be recovered, deferred or discarded. A missing source can be located again, and an unavailable or occupied output can be redirected. Matroska cut and packet-copy jobs can resume the final remux when the completed intermediate movie and source still match their checkpoint. Other jobs restart with their original settings.

## 2026-12-04 — Process source file indicator

The Process sidebar shows the focused source in the striped clip card from Figma 962:10030. Its live thumbnail, filename, resolution, frame rate, codec and container follow the selected clip. Narrow panels show the format tags that fit.

## 2026-12-03 — Persistent processor preview history

Reopening a source restores its completed frame and segment renders in the Process pane. Each snapshot keeps its thumbnail, timestamps, processed pixels, chain and settings. Deleting a render also removes the saved copy. On macOS the files live under `~/Library/Caches/abner/processor-previews/v1`; each source retains up to 24 renders within its preview cache budget.

## 2026-12-03 — Add processor dialog

The catalog uses compact selectable rows beside a card with the processor’s settings, category tags and metadata. Stars are saved per processor and the Starred chip filters the catalog. Both Add Processor buttons commit the current draft to the chain.

## 2026-12-03 — Process and Export take the timeline's output

A timeline edit used to reach Export only as the ranges its job wrote; the
Process and Export previews still played, scrubbed and counted the whole source.
Both pages now work on the RESULT (`App::result_cut`): playback jumps removed
material as the Timeline does, and neither page rests on a ghost (arriving from
one moves to the next kept frame). The Process transport is the output's length
(`Panel::keeps`, `cut::output_time` / `source_time`): a click maps through the
cuts, a step crosses them, each join is a notch on the track, and the readout is
output time and frame. Export's seek bar reads the same clock before a job runs.
Times inside the panel stay SOURCE time, so the preview cache and renders are
untouched. Sources still plays the whole file.

## 2026-12-02 — Timeline Render and fullscreen footer

Timeline Render writes a numbered sibling and focuses it in Sources. It keeps the
original container verbatim when possible and uses selective GOP repair for exact
cuts. Same-format MP4/MOV cuts retain native movie tag atoms. Matroska subtitle
packets come from the original even when a boundary GOP needs repair. All four
workspaces have a Fullscreen footer button. Crop lives in the toolbar and source
cards offer removal on hover.

## 2026-12-02 — Shared video canvas

Sources, Timeline, Process and Export use the same canvas for the inset
background, shadowed video, rounded clipping and optional attached button bar.
The bar uses the Sources dimensions (30 points high with 22-point controls).
Comparison buttons and keyframe or chapter ribbons draw inside the canvas.
The Process editor supplies its preview to the same drawing pass.

## 2026-12-02 — Canvas edges across workspaces

Export uses the shared canvas background and meets its button bar along a
straight edge. All four workspaces leave a 10-point right margin when the
canvas has no inspector beside it.

## 2026-12-02 — Shared workspace bars and source sidebar

The header toggle controls the active page's left column. Sources and Timeline
share their cards and compact inspector. Each page draws its own canvas, so
opening Process after Export produces one preview and one attached button bar.
The footer ground, page labels, sidebar headings and count pills use shared drawing code.

## 2026-12-01 — Headless CLI: a mask from a file

`run --mask FILE.png` binds an 8-bit greyscale PNG of the video's size to the
one mask input the first processor declares, for every frame (white selects;
grey values are coverage). RGB files with three equal channels are accepted;
colour, alpha, palettes, other bit depths and other sizes are refused. The
job carries the path (`Job::mask`) and `crates/processing/src/mask.rs` decodes
and binds it once the video's size is known. `Chain::with_inputs` creates every
stage through `create_bound`, so a processor whose required input is not
bound now stops the job before any frame is decoded ("Configure … first")
where it used to fail on the first frame. As in the application, spatial
inputs reach the first stage only. Tests cover decoding, binding and a
three-frame job in which the mask reaches the session on every frame.

## 2026-12-01 — Sources workspace

Sources now keeps its six comparison modes above the picture, with Crop, Mask
and Save Copy below it. The header holds the sidebar toggle, the rail has a
source count and compact metadata inspector, and Export sits beside the page
name in the footer. Save Copy uses the existing file-copy and import action.

## 2026-11-29 — Text fields: Option-Backspace deletes a word

⌥⌫ deletes back to the start of the word behind the caret, taking any spaces
or punctuation in between; with a selection it deletes the selection, as ⌫ does.

## 2026-11-29 — Text fields: Option-arrows move by word

⌥← goes to the start of the word behind the caret and ⌥→ to the end of the
one ahead, stepping over spaces and punctuation; with ⇧ they select. ⌥ with an
arrow used to go to the end of the field, which ⌘ with an arrow still does.

## 2026-11-29 — Text fields: shift-select, copy and cut

Shift with an arrow extends the selection from where the caret stood, a
grapheme at a time; with ⌘ or ⌥ as well it runs to that end of the field. ⌘X
cuts the selection and ⌘C copies it. While a text field has focus, Edit > Copy
(which owns ⌘C) copies the field's selection instead of the source file.

## 2026-11-29 — macOS Edit menu

Undo and Redo follow the active editor’s history. Timeline supports Undo, and
mask painting supports both. Copy (⌘C) puts the focused source file on the
pasteboard for Finder. Copy Path copies its absolute path as text. Frame >
Copy Frame as PNG moves to ⇧⌘C.

## 2026-11-27 — Finish processed exports on shares without hard links

When a volume rejects hard links, Abner reserves the output filename and moves
the completed encode into place. A filename collision keeps the partial export.

## 2026-11-27 — Side by side focuses on the press

A press on a clip's cell in Side by side focuses that clip at mouse down
(`side_by_side_cell`, the same cell maths as the zoom anchor); the same press
still pans a zoomed picture. Before this the canvas never changed focus.
The focused clip wears the rail's orange ring (`FOCUS_RING_W`, 2px inside
the visible part of its picture); the ring goes with the shell on Enter.

## 2026-11-26 — Mask menu

While a mask is being painted (the Mask page or the Process page's in-place
editor, not the crop marquee) the menu bar carries a Mask menu: Import… reads
a PNG as the mask, Export… writes it wherever the save panel says, Clear
empties it, and Autodetect is a ticked item that follows the autodetect
setup. Import and Clear are single undo steps. An imported PNG must be the
picture's size; any colour type is thresholded on brightness. The items are
dead while the editor asks about unapplied strokes.

## 2026-11-26 — Copy As New Source

The canvas toolbar in Sources and Timeline copies the focused file byte for
byte beside the original. The copy keeps its extension and gets a numbered
suffix when the name is already taken. Abner adds and selects the copy while
retaining the original in Sources.

## 2026-11-25 — Apply Downsize input during processor export

Export uses the preview's Downsize input settings and spline resampling. It
strips the host's setting before creating a processor, and when Downsize is
enabled it shrinks the input and selects the matching upscale model.

## 2026-11-23 — Animated WebP import and export

Animated WebP opens through the player with composited frames and source delays.
The Export page and `--export-run` write lossless looping WebP. Direct WebP trims
and crops preserve alpha, and exports can be reopened as sources.

## 2026-11-23 — Pause exports and open finished renders as sources

The export job card pauses at frame or packet boundaries and resumes the same
job. Paused time stays out of the encode rate and ETA. Completed exports can
be added to Sources directly, and the save panel starts beside the source.
ProRes retains odd crop dimensions, with round-trip coverage for a 61 × 63 MOV.

## 2026-11-23 — Check translucent autodetect proposals against their surroundings

Native-resolution autodetect now fits a component's RGB variation to the
surrounding motion when both halves of the band agree. The labeled clip retained
all 832 translucent logo pixels and dropped all 832 scenery pixels, including in
the drawn-box fallback. Existing reference cases kept their pre-Q5 masks.
[Fixtures and results](OPTIMISE.md#q5-reject-static-scenery-with-the-blend-model)
include the opaque and unreliable-background limits of the check.

## 2026-11-23 — Adjust autodetect sensitivity in review

The Process review bar thresholds saved opacity and confidence scores at 0% to
100% sensitivity, with 50% as the default. It removes small islands, applies the
current edge offset, and updates the orange preview without another decode or
detection run. Weak-only results can be reviewed by raising sensitivity. Add to
mask uses the current preview pixels. At narrow widths, Run again and Discard
move to the inspector so the slider and edge stepper fit in the bar.

## 2026-11-23 — Grow and shrink autodetect proposals before adding

The Process review bar steps from −2 to +8 image pixels and defaults to +1.
Each step filters the original proposal inside the worker's search region and
refreshes the orange preview. Add to mask applies those same pixels as one undo
step. The compact bar keeps both buttons and the signed pixel offset visible
with the inspector open at the minimum window size.

## 2026-11-23 — Every frame autodetect decodes once

The worker scans forward through the selected range with one source and keeps
up to 64 diverse native pictures. It pools those pictures for detection and
reuses them for any full-resolution refinement. A 36 s long-GOP box scan fell
from 26.38 s to 1.55 s and a 24 s 4K whole-frame scan fell from 135.83 s to
7.70 s. [Benchmarks and mask comparisons](OPTIMISE.md#one-pass-every-frame)
record decoder input, memory, and thin-stroke coverage.

## 2026-11-23 — Faster autodetect maps and bounded 4K whole-frame searches

Context and edge maps now run in parallel with reusable scratch. Long sample
sets use a histogram for temporal quantiles. The benchmark proposals matched
pixel-for-pixel for identical sampling. Whole-frame 4K scans that exceed the
detector memory budget now downsample to find candidates and refine those areas
at source resolution. [Benchmarks and thin-stroke checks](OPTIMISE.md#parallel-maps-and-4k-whole-frame-scans)
cover both codecs, Every frame and a 512-sample run.

## 2026-11-23 — Mask autodetect baseline and faster sampling and analysis

Sparse MP4/MOV sampling reads nearby indexed keyframes where available and fills
the remaining slots with exact requests. Both overlay detectors now reuse byte
scratch for temporal quantiles and compute rows in parallel. Whole-frame 1080p
analysis at 64 samples fell from about 2.8 s to 0.52 s on an M4 Pro. The analysis
change preserved all 13 proposal PNGs for identical sample plans. The real-media
diagnostic now covers Every frame and reports per-phase time and peak RSS.
[Measurements and reproduction](OPTIMISE.md#2026-11-23-benchmark-results) include
reference masks and the remaining 4K whole-frame memory limit.

## 2026-11-23 — Exact retiming and reusable streamed interpolation

Sessions now receive the same nominal rational input rate used to declare the
chain rate, including through reuse and generic wrappers. Preview, export and
headless processing configure it before binding/processing. Retiming no longer
derives multiplier rates from rounded frame durations. Fractional final cells
retain the exact source end and job frame totals include that partial cell.
The built-in interpolation adapter bounds output intervals before inference,
uses integer scheduling, resets without reloading its model, and batches phases
through cached Metal frame features. Hardware and decode-to-mux regressions cover
nominal rates, fractional tails, cancellation/reset and bounded failures.

## 2026-11-22 — Process preview keeps only the processed picture (audit P6, task 24 closed)

The preview stored every frame as a before/after pair of full RGBA8 pictures, 66 MB
at 4K, though the "before" was never drawn: the Source view is the display player's
own frame. It served only the "frames with changed pixels" count. `Preview` now
carries the "after" and a `changed` flag set on the worker, and the budget
(`processors.preview_cache_mb`), the segment's frame count and the stash price the
"after" alone, so a section holds twice as many frames (30 at 4K under the default
1024 MB). A stage that changes the size skips converting the original altogether.
E9's fixed-point remainder (2.4 ms at 4K, changes rounding) was closed as not worth a
new reference, which leaves nothing open in the
[pipeline audit](docs/PIPELINE-AUDIT.md). Task 24 (export and preview pipeline
efficiency) is done: E1–E9 and P1–P7 above.

## 2026-11-22 — HEVC Main 10 export (audit E5)

The HEVC export quantised everything to 8 bits at the encoder. FilmCraft's fork gains
`VtProfile::HevcMain10` and `VtEncoder::encode_10` (branch `abner-hevc-main10`, commit
c511b010; P010-style buffers, 10-bit codes in `u16`, the NVENC convention), and the pin
moves to it. The export chooses Main 10 when a source's pixel format is deeper than 8
bits (`deep_pixel_format`, ffprobe names), or when a processor or timeline crop runs,
since those work at 16 bits or float; an untouched 8-bit source stays Main. The sink
becomes `Yuv420p10` (`PipelineEncoder::input_format`), so the plane path from E4 carries
the 10 bits to `encode_10`. Should the session refuse Main 10, the export logs it and
falls back to Main, converting the planes down. Same 4K speed.
`ten_bit_sources_export_as_hevc_main10` checks the profiles ffprobe reports and that the
low two bits of the 10-bit output are in use.

## 2026-11-22 — Preview: decoder kept between renders, reader thread for segments (audit P1, P4)

The preview worker's `Kept` now holds its host decoder as well as its sessions:
`Source::open_kept` reuses it for the same file at the same size, so a Render press
seeks inside what the last one decoded instead of opening a decoder and cold-seeking
(six one-frame 4K renders stepping forward: 792 → 49 ms, `preview_throughput`). A
segment render decodes, builds the "before" picture and prepares the input on a reader
thread through the export's `media_io::Prep` (`Prep::uncropped`, `Prep::prepare`), so
the chain plans from the first stage's format as the export does; with a 20 ms stage a
4K 24-frame segment went 880 → 680 ms. One-frame renders stay on one thread.

Kept readers exposed a player bug: `take_next_native`, reading on from a delivered frame,
took the first cached frame past the position even when it belonged to an older span
beyond frames not decoded yet. It now takes only the next frame of the same span.
`kept_decoder_renders_what_a_fresh_one_does` (targeted and segment renders, forwards and
back, byte-equal to a fresh decoder's) fails without it.

## 2026-11-22 — Export crops on the chroma grid cut the planes (audit E8)

The export crop converted every frame to RGB16 before cutting it, so an odd origin
could not split a chroma sample. `crop_planes` cuts planar frames directly when the
crop's edges lie on the chroma grid (any 4:2:0 crop with even origin and size, which is
what the crop marquee's export makes): the planes convert to exactly the RGB16 cut
(`aligned_crops_cut_planes_like_rgb16`), and the chain or the encoder gets them in their
own format. Cropped 4K benchmark (no pictures): user CPU 10.1 → 6.2 s. The timeline crop
resamples, so it stays in RGB16. `export_throughput` takes `ABNER_BENCH_CROP=x,y,w,h`.

## 2026-11-22 — Planar → RGB in one pass, bit-identical (audit E9)

Planar → RGBA8 (every preview and export-page picture) built a whole RGB16 frame
through `media::rgb16`, reading each sample through a `&dyn Fn`, and then narrowed it.
`color::planar_rgb` converts planar → RGBA8 and → RGB16 in one pass over a generic
sample closure, with the normalised code values looked up from tables the same
`normalize_y` / `normalize_c` build; the rest of the arithmetic and both roundings are
the old ones, and `print_conversion_digests` is unchanged. 4K: 6.61 → 3.76 ms (8-bit to
RGBA8), 5.48 → 3.33 ms (10-bit), 4.44 → 2.95 ms (8-bit to RGB16). A fixed-point
conversion (1.39 ms) would change the rounding; not done.

## 2026-11-22 — HEVC export fed planes; page pictures only when taken (audit E4, E6)

The HEVC export went through FilmCraft's `VideoEncoder` wrapper, which takes RGBA8 and
converts it back to 4:2:0 on the CPU, so even an untouched frame went planes → RGB16 →
RGBA8 → planes. `PipelineEncoder::Hevc` now drives `VtEncoder` itself (FilmCraft's
`config_for` for the settings; the hvcC check and the no-reordering sample timing
repeated from its wrapper as `hevc_record` and `vt_samples`) and takes the chain's
`Yuv420p8`: host planar frames are BT.709 limited range by construction, as the
session's VUI declares. The sink format is `PipelineEncoder::input_format`.

The RGBA8 picture for the export page is no longer made per frame: the page's mailbox
says whether it has taken the last one (`want_picture`), and a frame without a picture
carries empty pixels (`Rendered::has_picture`) and only moves the counters; it never
displaces a picture the page has not taken. Callers without the check (tests, the
default `pipeline_export`) still get every picture.

4K benchmark: wall-clock unchanged (encoder-bound); user CPU for the run 12.3–13.5 s
before, 11.6 s with every picture, 6.6 s with none (`ABNER_BENCH_NO_PICTURE=1`, new).
`hevc_export_takes_planes_and_pictures_are_optional` checks the output decodes to the
source's planes within coding loss (no matrix or range shift) and that a job wanting
no pictures counts every frame. Main 10 (E5) needs FilmCraft's encoder first.

## 2026-11-22 — Processor sessions kept across kept ranges and Render presses (audit E2, P3)

An export created every stage's session again for each kept range, and the preview
created them again on every Render press; for a processor that loads a model on
creation that load was most of what a press cost. The processor API gains
`Session::reset`: discard buffered input and temporal state, keep what is expensive,
hand out a fresh cancellation token (a raised one is never lowered). It defaults to
`false`, so a processor that does not implement it behaves exactly as before. Wrappers
forward it (`BoundSession`, `CallBoundary`, `Rgb16Boundary`, which negotiates again,
`ReportingSession`, `Downsized`).

`abner_processing::reuse::Pool` keeps sessions by processor, settings and input size
and lends them to a job (`Lent`, an `Rc<RefCell<…>>` on the thread that runs them); a
kept one is reset when taken, and one that cannot reset, or whose token stays raised,
is replaced. The export holds one for its ranges. The preview worker holds one between
renders, settled after each (kept after success or cancellation, dropped after another
failure or a panic) and cleared through a mailbox flag when an export starts
(`Panel::release_sessions`, so a model is not held twice) or the clips go. The pool
keys the unbound session and `abner_processor_api::bind` (split out of `create_bound`)
adds the job's spatial inputs, so a mask edit keeps the model.

Validation: `kept_sessions_are_reset_and_reused_by_key` (the pool) and
`resettable_sessions_are_created_once_per_settings` (an export over two ranges creates
once and resets once through a processor that refuses discontinuous time; a targeted
render stopped with a frame buffered, then two full renders, all reuse one session and
deliver what a fresh session does; other settings create another).

## 2026-11-22 — Export: audio beside the video, Matroska written directly (audit E7)

Encoding exports used to encode the audio after the last video frame, and a processed
MKV export was muxed as MP4 and then remuxed whole. `AudioFeed` now runs one encoder
thread per audio stream from the start, a few seconds ahead in a bounded queue, and the
writer takes each packet once the video has reached its time, so the audio costs nothing
after the last frame and the file is interleaved. Both the processed export
(`write_frames`) and the crop export (`encode_ranges`) use it. A processed export to MKV
goes through `MkvSink`, a `PacketSink` beside the MP4 writer: it collects the tracks,
starts the Matroska writer with the subtitle tracks after them at the first packet,
interleaves the cues by time, and finishes through `mkv_append`, the remux's own tail
(chapters, attachments, re-aimed tags, SeekHead), now shared. `mkv_track` is the one
sample-entry → Matroska mapping.

10-minute 1080p export, HEVC 20 Mbps, no stages: MP4 75.97 → 67.32 s, MKV 77.90 →
67.28 s. `pipeline_matroska_is_written_directly_and_matches_mov` checks names, tags,
attachment, chapters, both subtitle cues, the packets and their times against the MOV
of the same ProRes job, and that the audio lies among the video. Packet-copy and crop
exports to MKV still remux.

## 2026-11-22 — Process: Autodetect as three questions, with a reviewed result

Inside the in-place mask editor Autodetect no longer opens a panel over the top of the
viewer (`draw_detection_range` is the other pages' only). `App::autodetect_setup` puts
the setup in the inspector column (`draw_autodetect_setup`, `autodetect_controls`) as
three questions with what each costs: where to look (Whole frame | Draw area, the
existing search-area marquee), which part of the clip (Near playhead | Whole clip, or
whatever the handles say) and how many frames (the same eight stops, now labelled).
The range is on the real transport: `detection_track` is the Process seek track, with a
band, the frames that will be read as ticks and an orange handle at each end; a press
anywhere else on the transport still scrubs. The brush is off while the setup is up.

The bar under the picture runs it: a summary and Detect; then the task's status, a
progress bar (`Task::progress_counts`) and Stop; then the outcome. A detection is no
longer merged on arrival here (`apply_watermark`): it is held as
`Detection::Proposal` and drawn in orange over the blue mask (`Item::Mask` style 3: one
texture, the mask at 255 and the proposed pixels at 100), with Discard, Run again and
Add to mask. Adding is the same single undo step as before (`merge_detection`) and
returns to the brush. A miss is `Detection::Nothing` and offers the moves that apply:
More frames, Whole clip, Whole frame, each changing one setting and running again.
Enter is the bar's primary and Esc is back to the brush. Outside the Process page the
panel and the immediate merge are unchanged.

Not built from the mockup: time estimates (there is nothing to base one on yet), and
dragging on the bare picture to start an area (Draw area puts the marquee up).

Validation: `autodetect_in_place_sets_up_reviews_and_adds` (picture unmoved, the range
on the transport, handles drag while the rest scrubs, no brush, a miss, a proposal held
then added and undone, Esc); two older tests follow the new behaviour (Whole clip is a
column button there; Esc inside Autodetect returns to the brush). The suite passes.
Run for real in the window with `--processor-autodetect-run` on a clip with a static
overlay: it found the overlay and the still interior of the test pattern, shown in
orange for review. The buttons were not clicked in the running app.

## 2026-11-22 — Process: leaving a painted mask asks first

The in-place mask editor dropped its strokes without a word when the user pressed Esc
or M, switched tabs, or picked another processor's card. With strokes pending
(`App::mask_dirty`: the mask differs from `editor_baseline`, the pixels it opened with,
so undoing back to them is not a change) those now raise one question in the tools'
place on the bar under the picture (`guard_leave`, `leave_prompt`): "Unapplied mask
changes. Apply before leaving?" with Discard, Keep editing and a primary Apply & switch
(Apply when the move was only closing the editor). `Leave` remembers where the user was
going (`Close`, `Tool(n)`, `Focus(id)`) and `answer_leave` completes it; a picked card
hands the focus back to the edited stage until then (`Panel::focus_id`). While it is up
nothing paints, Enter applies and Esc keeps editing. The Cancel button still discards
at once: it says what it does. `--processor-mask-ask` reaches the state for captures.

Validation: `process_mask_editor_works_in_place` (Esc asks, nothing paints, Esc keeps,
a tab waits, undo clears the dirty state), `leaving_a_painted_mask_applies_or_discards_on_the_answer`
(an untouched mask leaves freely; both answers complete the tab switch); the suite
passes. Captured in the window. The other-card path (`Leave::Focus`) has no test: the
fixture registers one processor.

## 2026-11-22 — Process: a processor's mask is painted in place

Opening a mask from the Process page used to put a row of nine equal buttons over the
top of the viewer, refit the picture under it and reset the zoom. It now edits in place
(`App::inplace_mask`): the picture, zoom and playhead stay where they were (`editor_bar`
is off, `begin_editor_for` keeps the view), a 2px `ACCENT` ring and an "EDITING MASK ·
<processor>" line mark the canvas, and the rail is set back under a dim.

The bar under the picture carries the tools in place of the format line and the
Source | Rendered switch (`Panel::tool_bar`, `embedded_editor_controls`): Paint | Erase,
Undo, Redo, Autodetect, then Cancel and a primary Done. A narrow bar drops tools from
the right before it drops Cancel or Done. The settings column becomes the mask
inspector (`draw_mask_inspector`, `mask_inspector_controls`): a log-scale size slider
(4 to 512 px) with 16 / 32 / 64 / 128 presets, the view (Overlay / Mask / Hidden), the
painted share of the frame, Invert / Clear / Export, and the shortcuts.

New behaviour behind those controls: an eraser (`Mask::stroke` writes 0, `E` / `B`
switch), Invert and Clear as single undo steps (`edit_mask`), and three looks for the
mask layer (`Item::Mask::style`, shader mode 8's `p0`): the old red / blue wash
everywhere else, painted pixels only over plain footage here, white on black for Mask.
Done on a processor's mask applies it and queues a frame render (`Panel::render_frame`).
The crop / region editor is unchanged and keeps its top bar. `--processor-mask` opens
the focused stage's mask editor for captures.

Not built from the mockup: the leave-with-unapplied-changes question (another
processor's card still cancels the edit), PNG import, overlay opacity, and the new
Autodetect setup. The Autodetect panel still draws over the top of the viewer, and with
the picture no longer pushed down it now covers the top of a picture that fills the
viewer.

Validation: `process_mask_editor_works_in_place` (view kept across open and Done, tools
on the bar, paint / erase / undo / invert, the three styles, the applied binding); the
suite passes. `inspector_grip_folds_the_detail_panel_and_the_list_takes_the_room`
failed in 2 of 7 runs, before and after this change's tests were added; it times the
Sources rail's slide against the wall clock. Captured in the window; painting, the
slider and Done were not driven in the running app.

## 2026-11-22 — Process: the mask input is a full-width tile with Paint mask / Autodetect

A processor's mask input was one 97×62 tile paired beside its crop tile, and the only
way into Autodetect was through the editor's bar. It now leads the settings at the
column's full width (`mask_tile`, 16:9, so 248×143 at 1280), over two of the footer's
label + keycap buttons (`mask_buttons`, `draw_cut_footer_button`): **Paint mask** (Edit
mask once one is applied) and **Autodetect**. An applied mask shows as its coverage on
the footage without the icon plate over it. Crop inputs keep the paired tiles, below.

On the Process page `M` and `D` now belong to the focused stage's mask
(`Panel::request_mask`): `M` opens its editor where it used to open the source's, `D`
opens it with the Autodetect panel up (`Panel::editor_autodetect`, read once by
`apply_processor_transport`). A stage with no mask input leaves both keys as they were.
The design is frame 1 of *Processor mask flow — v2* in the Screens Figma file; the rest
of that flow (editing in place, the autodetect setup) is not built.

Validation: `model_locations_are_hidden_and_masks_remain_manual` (tile, both buttons,
the request and its flag), `paired_spatial_controls_stay_separate_and_leave_room_for_settings`
(the new layout at 720 / 900 / 1280), the M / D assertions in the app's processor mask
test; the full suite passes. Captured in the window with a mask-requiring processor;
the buttons and keys were not pressed in the running app.

## 2026-11-22 — Pipeline audit: crop copy, registry lock, preview validation

An audit of the processed export and the Process preview is in
[PIPELINE-AUDIT.md](docs/PIPELINE-AUDIT.md), with measurements; what it left open is
task 24. With no plugin time the export already runs at the hardware encoder's ceiling
(4K HEVC: 49.7 fps against ffmpeg `hevc_videotoolbox`'s 56 on a longer run of the same
clip). Three of its findings landed with it.

The export crop copies whole rows instead of one sample at a time: 12.65 ms to 0.79 ms
for a 3600×2000 cut of a 4K frame, which had made the reader the slowest thread of a
cropped export.

An export or a preview render locks the shared processor registry only while it
creates sessions, opens the source and asks the chain's rate
(`processing_source::RegistryAccess`). Both used to hold it from start to finish, so a
Render press during an export waited until the export ended. They can now run their
sessions at the same time, where the lock used to make them take turns.

The preview no longer re-validates frames the format plan already checked:
`FormatPlan::to_sink` converts with `convert_validated` and keeps only the batch
budget, `emit` checks geometry, and `color::rgba8_validated` serves the "before" frame
and the export writer. Each dropped scan was up to 1.35 ms at 4K.

Validation: `jobs_release_the_registry_while_frames_are_processed` (preview and export);
the full suite and the processing crate's tests pass; `export_throughput` is unchanged
(49.4 and 55.7 fps), as expected for a run with no crop that the encoder bounds. A
cropped export was not timed end to end, and the app was not run.

## 2026-11-22 — Faster processed export

A processed export (`pipeline_export_with_inputs`) now runs on three threads with
one frame queued at each hand-off. A reader decodes, crops and converts each frame
to the first stage's input format. The chain thread runs only the processors. A
writer converts for the encoder, encodes, muxes and reports progress. A processor's
own `FrameSource` is not `Send`, so it still reads on the chain thread. The host
conversions (`color::convert`, `media::rgb16`, `media::prores_frame`) use every
core and produce bit-identical output (the ignored `print_conversion_digests` test
fingerprints all format pairs). `VideoFrame::validate` vectorizes its sample scans,
and the format plan scans each frame once, at the plugin's output, instead of about
ten times per frame. The processing decoder waits on the player's wake instead of
polling every 2 ms; the player now also wakes at end-of-stream and on failure. The
Export page no longer exact-seeks every loaded clip on each rendered frame: it seeks
only while Tab shows the original.

HEVC was already hardware-encoded (VideoToolbox, hardware required, no software
fallback). It remains 8-bit Main from RGBA8.

Measured with the ignored `export_throughput` test (4K testsrc2, 2 s at 24 fps, HEVC
40 Mbps, a float RGB stage that doubles the frame rate): with no stages, 2.06 s to
0.97 s; with the doubling stage, 5.39 s to 1.72 s; with 40 ms of simulated plugin
time per output frame (3.84 s in all), 9.54 s to 4.46 s. A real interpolation
plugin was not measured.

## 2026-11-22 — Keep plugin controls inside their allocated bounds

The shared pill switch now paints its outline inside its rectangle, keeping the
right edge intact in clipped plugin settings. Numeric sliders reserve their full
hover-ring radius at both endpoints; painting and pointer mapping share the same
span in both the picker and Process inspector. Settings keep their scroll clip.
Validation: all 51 processor UI tests pass, including paint-bound and slider
endpoint regression coverage. Native-window appearance was not checked.

## 2026-11-21 — Crop ratio buttons on the canvas

With the crop marquee up, the canvas carries a row of ratio buttons on its bottom
edge: Custom, 16:9, 3:2, 4:3, 1:1, 3:4, 2:3, 9:16 and 2.39:1. A click snaps the
marquee to that ratio's largest fit about its centre and locks corner drags to it;
Custom unlocks without moving the rect. The row is `ASPECTS` itself, so `A` /
Shift-A walk the same list (3:2, 3:4 and 2:3 are new, "free" is now "custom").
The buttons are 22px, in the fitted picture's 24px margin, so at fit they cover no
handle; presets that do not fit a narrow canvas drop from the end. The same row
appears in the Process page's embedded crop editor.

The Crop and Mask pages were re-exported to Figma (*Abner — Screens*, section
*Tools — Crop & Mask (2026-11-21)*) as editable layers from the app's draw list;
see FIGMA.md.

Validation: `crop_ratio_buttons_snap_and_lock_the_marquee` and the updated
`crop_aspect_presets_reshape_and_lock_the_marquee`; a window capture of `--crop`
compared against the Figma frame.

## 2026-11-20 — Task 11: strict lint and full-suite cleanup

Completed **11**, the Clippy housekeeping task, across all host targets. Removed
unused UI helpers and the unconnected bitrate action, simplified expressions and
iteration, named complex types, boxed the large subtitle-entry enum variant, and
moved test modules after production items. Existing geometry/pipeline boundaries
retain narrowly scoped argument-count allowances.

Updated UI regression assertions for embedded Process editors, temporary tabs
sharing the header, and label-width portrait cards. The rubber-band test now waits
for waveform completion and seeds a deterministic audio lane, then checks both
video and audio picks. The README, spatial-input contract and agent notes now
describe the current processor picker, required masks, source-scoped render history,
background review, native processing and export behavior.

Validation: **284 tests passed, 4 intentionally ignored** with native encoder access;
`cargo clippy --all-targets -- -D warnings` and doc-tests pass. See
[the validation record](docs/validation/tests-and-clippy.md).

## 2026-11-20 — Smooth Sources scrolling

The Sources rail now follows logical-pixel wheel and trackpad deltas instead of
jumping one card per event. Partially visible cards and collapsed keycaps share
the same scroll geometry for drawing and clicks. Keyboard selection reveals the
whole selected item, and scrolling clamps to the content after layout changes.

Validation covers fractional scrolling, partial-row clicks, both scroll limits,
and keyboard reachability at multiple window sizes. The source-filtered suite
passed 28 tests; the card-width assertion in `source_edge_drag_resizes_cards_without_selecting_or_seeking`
also fails identically with the unchanged `app.rs`.

## 2026-11-20 — Review previews during background renders

Selecting a retained render now resolves its pixels across the active and saved
preview caches, including when spatial inputs have since changed. Selection,
timeline marks and looping use the same frames. Render history also records the
output rate so review does not wait for the worker to release the registry.
Overlapping output from a new job preserves older renders within the shared cache
budget, and completion only starts playback when that job is still selected. The
running render itself can be selected to review output already received.

Regression coverage holds the registry lock while clicking saved and running
renders, delivers overlapping output with unchanged and changed spatial inputs,
checks uploaded pixels and verifies completion does not take over the selection.

## 2026-11-20 — Scope render history to the focused source

The Process page now lists only renders owned by its focused source. Counts,
scroll bounds, row clicks, deletion and keyboard cycling use that same filtered
list. Switching sources resets the history selection and scroll; retained previews
remain cached and reappear when their source is focused again. Foreign render IDs
cannot switch files through history. This avoids reopening an old source from a
stale global render row without its preview.

Validation: processor-panel tests cover interleaved source histories, cycling,
clicking and deleting filtered rows, empty sources and cached-preview restoration.

## 2026-11-20 — Required processor masks

Spatial inputs are edited after adding a processor, so Add Processor no longer
shows their inactive controls. Missing required masks show the requested warning
symbol beside the processor name and on the mask tile; either opens the editor,
and applying the mask clears both indicators. Editing is allowed for later stages
(the existing first-stage restriction still applies when rendering spatial inputs).
Adding without reordering also rebuilds the inspector to restore its spatial controls.

Validated with 47 processor-panel tests, the add/click/apply editor regression,
and SVG atlas checks.

## 2026-11-20 — Fit clips and open Finder files separately

New clips and workspace changes fit the image to the canvas with a 24-point
margin at the nearest edge. Hidden Sources controls no longer leak Remove or
Duplicate tooltips into the Process and Export workspaces.

Finder opens now start separate processes after the initial launch document.
Use `--reuse-window` or `[window] reuse_window = true` to append them to the
receiving window instead; `--new-window` overrides that preference. The in-app
file picker and file drops continue to add sources to their existing window.
Validation is recorded in `docs/validation/canvas-and-finder.md`.

## 2026-11-20 — Build a processor chain from an empty list

Process starts with an empty chain and an Add Processor button. The dialog
browses the installed catalog on the left, with editable settings, presets and
metadata on the right, including optional processor-supplied build status.
Search and category filters narrow the catalog; Add
appends the configured processor, while Cancel leaves the chain unchanged.
Render history restores chain membership as well as settings and bypass state.
The empty canvas expands into the space normally occupied by the inspector.

The updated Figma frames are `655:6349` and `655:6576`; implementation and
validation details are in `docs/validation/add-processor-dialog.md`.

## 2026-11-20 — Text fields take the pointer

A click in a focused field puts the caret under the pointer, a drag selects,
a double-click takes the word and a triple-click the whole field (a drag on
from either extends by the same unit). The selection is white type on
`#0059ff`, and the caret blinks on the half second in every field (the Export
filename's never did), with `redraw_at` waking the loop at the next change.

`text_edit::Cursor` owns all of it: the selection is an anchor beside the
caret, edits act on the range, and the blink restarts at each edit. The
renderer owns the font, so picking does not estimate glyph positions: each
frame the renderer hands back the focused field's `FieldLayout` (the window x
of every grapheme boundary) and the cursor resolves presses against it. A
click that focuses a field arrives before that field has been laid out, so the
press waits one frame, during which the field draws from its start, as it
stood unfocused under the pointer. The field's scroll is now kept between
frames and moves only to keep the caret in view; it used to pin the caret to
the right edge, which would slide the text out from under a click.

Unit-tested in `text_edit`. In a window capture only the single click and the
drag highlight were seen; the white selected type, the multi-clicks and the
blink were not captured (the test window was covered and occluded windows do
not redraw).

## 2026-11-17 — Export follows its re-edited Figma canvas

The Export frame's canvas side (`621:8921`) was redone in Figma. The page no
longer has a top bar or its second Export button (the sidebar's remains), the
picture meets the header on a rounded canvas, and the bottom panel is black
with the transport and review track above the job card instead of below it.
Verified in a targeted window capture; the Export layout tests assert the new
order and that the card stays inside the panel from 720×480 up.

The Filename and Directory fields then took the frame's light grey-green
fill with dark type; they had stayed dark since the first round trip.

## 2026-11-17 — Timeline follows its edited Figma frame

The Timeline frame (`612:5851`) was edited in Figma after its export and the
page now matches it. The picture meets the header on a 10px-radius canvas and
the button bar ("Crop clip") sits under it with the lower corners, as on
Process. The transport is reordered: step controls, the clock, the split tool,
then at the right the zoom slider and "Snap to Keyframes" with a plain 32×16
orange switch (the bordered box and keyframe glyph are gone). The lanes were
replaced in Figma by the library lanes component, which the app already
implements, so they are unchanged. Verified in a targeted window capture
against the frame; `canvas_bar_metrics_match_across_all_pages` and the toolbar
overlap test cover the new geometry.

A second edit the same day made the page black: the Timeline header, sources
rail and inspector share one black ground, the hairlines under the header and
beside the rail and inspector are gone, the canvas's rounded corners cut into
black, and the lanes ground is #161515. The black header with no line under
it then went to Sources, Process and Export as well; their rails and panes
keep their colours.

## 2026-11-17 — Show Sources Render on the default Timeline page

The first Sources Render action was omitted by the Timeline control builder's
early return, so opening a single file hid it. The Timeline Sources pane now
adds and paints Render above its transport, reserving space above the button
for cards and the inspector. Eligibility and copying use the same action as
the Sources page. Verified in a targeted native window capture; the build and
four Render tests pass, including the single-file startup, drawing and click path.

## 2026-11-17 — Sources Render stream copy

The Sources action area offers **Render** only after a background native packet
check confirms the selected source's kept ranges can be copied. Pixel edits,
enabled processing, pending timeline analysis and non-keyframe cuts hide it.
The button uses the existing native export path with the current cuts and
chapters, independent of the Export page's encoding preset. It writes beside
the original as `name.render.ext` (then `name.render-2.ext`, and so on), publishes
only a completed file without replacing existing files, and adds/selects the
result in the same window while retaining all original sources. A running copy
disables repeat clicks; failures appear in the status line without adding a source.
The extra action row reserves its own space, including at compact rail widths.

Validation: `cargo build --bin abner` and all three new source-render tests pass
(eligibility/compact layout, packet-identical trimmed copy/additive loading and
filename collisions, error handling). The broader library run passed 255 tests;
three documented UI failures remain (titlebar, workspace selection, source-edge
drag). The HEVC pipeline test passed when rerun with hardware-encoder access.
Native Sources-row visual verification was blocked by window-automation timeouts.


## 2026-11-17 — Process canvas: bar under a rounded picture, inset rail

The Process page follows the rest of the edited Figma frame (Signal 590:5862).
The canvas is a rounded document: the picture meets the header and the
ButtonBar (format summary, Source | Rendered) sits under it, carrying the
lower corners (`Canvas::bar_below`, `ButtonBar::draw_radii`). The frame's bar
is the shared component with placeholder labels, so no new actions came with
it. The rail's sections are inset by the frame's padding (`RAIL_PAD_X`,
`RAIL_PAD_Y`), Renders pane and Move up / down included. Sources, Timeline and
Export keep the bar on top; `canvas_bar_metrics_match_across_all_pages` now
says so.

## 2026-11-16 — Process info pane: default icon, categories, no chain badge

The Process page's info pane follows the edited Figma frame (Signal 594:6111).
The chain-position badge is replaced by a default processor icon, an SVG in
the icon atlas; the categories lead in orange under the name, above the
description when one is declared; the rows are indented past the icon and the
Input row is gone (the settings header already shows it). The pane has its own
heights (`INFO_H`, `INFO_DESCRIPTION_H`) instead of borrowing the Sources
inspector's.

Validation: native build, 1280×800 captures with and without a description.
`cargo test`: 253 pass; three `app::tests` (titlebar, header selection, source
edge drag) fail with and without this change.

## 2026-11-17 — Two-level processor progress (total + frame)

A Wonder frame (30–130 s) left the Process panel at "100% of stage" for
seconds: the only report was phase-local `Progress`, and a one-frame render
drew it as the bar. The API now separates the two levels. Plugins report the
whole current call with `FrameProgress { phase, completed, total }` through the
new `Session::set_frame_progress_reporter` (default no-op; `Progress` and its
JSON are unchanged, so API 0.2 plugins compile and run as before). The host
folds it into the job total: `abner_processing::progress` (`fold`,
`frame_share`, `ProgressTracker`, `JobProgress`, `CallBoundary` which ends a
frame report when its call returns). `media::run` now reports `JobProgress`
(`JOB_PHASE` is gone); the CLI line leads with frames, percent and time left,
then the frame steps or the phase. The Process panel draws the total bar
(phase fractions never drive it) plus a thin frame bar for stretches; the
Export card folds the frame into its total and adds the same thin bar.

Validation: progress tracker, CLI line, media job aggregation, Process panel
and Export card tests. Three `app::tests` layout tests fail on the base commit
too (titlebar/workspace selection/source edge drag), unrelated.

## 2026-11-16 — Edited Figma Export screen back in Abner

Applied Signal frame 548:5796 to the native Export page using figleaf and the
shared Canvas/ButtonBar. Added the compact preset rows, recessed filename,
directory-only chooser, blue actions, live progress card and original Figma SVG
playback controls. The existing queue and output review remain functional;
completed outputs support keyframe navigation and live previews use buffer
boundaries. The compact layout reserves enough height to keep the card and
playback controls separate. Shared primary-button styling owns the blue/radius.

Validation: 12 Export tests (including native HEVC/ProRes/packet-copy coverage),
3 Canvas tests and 4 icon/render tests passed. HEVC required host VideoToolbox
access outside the sandbox. Native build and 1280×800 / 720×480 captures checked.

## 2026-11-15 — Export queue, bitrate and retained sources

Export Settings leads with the target source thumbnail, filename, codec, dimensions,
frame rate and duration. HEVC has an editable approximate target bitrate (40 Mbps
by default); explicit HEVC selection now encodes even with no processing stages.
The lower Exports pane retains queued, running, completed and failed jobs across
source changes. Jobs execute in order with captured inputs/settings; selecting
a running entry reviews its preview, while completed entries open the full output
for playback and seeking. Queue entries last for the current app session.

Finder opens, external opens and drops retain existing sources and focus the first
arrival. Source cards expose Duplicate and Remove on hover, with Figleaf buttons,
a drawn duplicate icon and tooltips. Removing a source never deletes its file.

Validation: 247 library tests plus both native export regressions passed; four
tests remain ignored. The three previously documented UI failures remain (workspace
mode transitions, titlebar control count, portrait source ring geometry). Native
checks cover explicit HEVC without stages, bitrate input, and completed-output
seeking. Targeted UI checks covered export layout, queue selection/seeking, retained
sources, and both hover actions.

## 2026-11-14 — Uniform button bar metrics

Moved bar height and control spacing into `ButtonBar`. Sources, Timeline,
Process and Export all reserve the same 40px bar, with standard controls
28px high and vertically inset by 6px. Shared geometry helpers own horizontal
padding, gaps, trailing alignment and the primary-action height. Process no
longer uses a 36px bar or 24px comparison buttons. Page content still determines
labels, actions, ordering and widths; the shared figleaf painter owns styling.
Validated with 17 focused layout/input tests, a native build and targeted
window captures of all four pages.

## 2026-11-14 — Shared figleaf canvas and attached timeline

Extracted the canvas and button bar from `app.rs` into `src/canvas.rs`.
The shared layout owns an optional top button bar and an optional bottom
transport/timeline attachment, including Timeline's full-width lanes. All
workspace pages consume those rectangles for their video and controls.
Canvas grounds, shadows, and toolbar surfaces/text now use figleaf; editor
button rows use its layout solver. Page-owned media and editing actions stay
separate. Export gains the common pinch, scroll-pan and actual-size transform.

Validated 243 library tests plus the hardware export regression (outside the
sandbox); four tests remain ignored. Three unrelated UI tests also fail on the
unchanged parent: native workspace transitions, titlebar control count and
portrait source-card ring geometry. Captured Sources, Timeline, Process, Export,
Crop and Mask, including compact Timeline/Mask layouts. Figma styling refinement
remains separate from this structural consolidation.

## 2026-11-14 — Figma button bar styling

Shared canvas toolbar buttons now follow the attached Figma reference: opaque
grey fills, dark 1px outlines, warm light labels, and a darker recessed selected
state. Surfaces and text use the figleaf library through the existing host
renderer, following its `abner_button_bar` example. Labels use SF Pro Medium
through CoreText, with the bundled font as fallback. Hover and disabled states
remain distinct; labels, geometry and actions are unchanged. The native build,
existing toolbar interaction test and targeted window capture were checked.

## 2026-11-13 — Autodetect settings and frame sampling

Mask mode now opens a compact Autodetect panel with time-range and frame-count
sliders, Detection area handles, and Detect/Stop. The default is 64 frames from
the selected range; infinity examines every frame in bounded interleaved batches.
Samples retain only the detection area plus statistical context. Temporal masks
are no longer overwritten by the weaker static-scene fallback.

## 2026-11-13 — Animated processor dragging

Dragging lifts the processor card under the cursor, preserving the grab point and
painting it above the panels with a raised background and shadow. Neighboring
rows ease into their proposed positions over 160 ms, leaving a full row gap in
place of the insertion line. Reversing direction starts from each row’s current
position. Drop and Escape animate from the current screen positions into the
committed or original order; redraws stop when those transitions settle.

Tests cover cursor anchoring, drawing above panel clips, intermediate row
positions, reversal continuity, drop/cancel settling and idle redraw behavior,
alongside the existing reorder/settings/filter tests.

## 2026-11-13 — Float interpolation sources and reusable VT sessions

Added RGB f32 negotiation and optional processor-owned source decoding for preview
and export. The external VT adapter can preserve native ProRes decode values and
rational timestamps through processing; display and encoder conversion avoid an
intermediate RGB16 round trip. Source frames are validated before use. Legacy
processors retain their existing formats. Native VT session caching lives in the
independent interpolate-engine crate, with per-job temporal histories.

Validated float headroom, format negotiation, source selection and preview tests,
plus a real HD ProRes host export. Float reference comparisons and timing evidence
are recorded in interpolate-resolve/docs/float-plugin-parity.md; original frames
match exactly while sparse synthesized differences follow VT repeatability.

## 2026-11-13 — Drag processors into chain order

Processor cards can be dragged to a new position in the Process rail. A 4px
threshold preserves ordinary selection clicks; an orange insertion marker shows
where release will place the stage. Escape or dropping outside the list cancels.
The enable switches retain their click behavior, and the list can be scrolled
while dragging. Category filters use visible insertion positions while keeping
hidden processors in their relative order.

Drops use the same stage movement as Move up/down: settings, enable flags,
capabilities and scale choices travel together, selection follows the moved
processor, and preview/export consume the resulting chain order. Existing renders
keep their original snapshots. Interaction tests cover both directions, filtered
rows, cancellation, switch clicks, settings and export/preview order.

## 2026-11-12 — Whole-clip progress during a processed export

A render's footer now leads with the whole clip and then says what the working
stage is doing: `25% · 120 of 480 frames · 5s per frame · ~30m 00s left · <stage>
· <its phase> 50%`. The export never passed a progress reporter to its sessions,
so a stage that buffers frames before returning any (a batch model taking minutes
a window) left the footer frozen, and before the first frame there was nothing to
show at all. `pipeline_export_with_inputs` takes an optional `StageReport` and
hands each session a reporter tagged with the stage's name; the page keeps the
latest and `render_line` composes the line. The frame total is the output
duration over the first delivered frame's duration, so a retiming chain counts
its own frames. Pace under one frame a second reads as time per frame, and time
left is in minutes and hours rather than raw seconds.

The headless runner's job report (`media::JOB_PHASE`) now carries the expected
output frame count, and the CLI prints every report with a total as
`done/total`, adding the clip's percentage and time left to the job line only: a
stage's fraction is about its own phase, so it gets no clip estimate. Frames
that arrive in bursts make the estimate pessimistic at the start of each burst
and right at its end.

## 2026-11-12 — Processor ON/OFF switch drawn by figleaf

The settings panel's ON/OFF switch is drawn by figleaf from Figma's values for
Process Switch (103:2651), including the label's inner shadow (black 41%, Y 1,
blur 2.8), which the glyph atlas cannot draw and which is why the label reads
dimmer than plain EDEDED in Figma. `Item::Label` carries one line of figleaf
text; figleaf rasterizes it with CoreText from the bundled header face and it
is painted in list order like `Item::Shape`. Only labels that need a Figma
text effect use it; all other text stays on the glyph atlas. Figma sets this
label in Bold and the bundled face is Medium. The off thumb's hairline is
still the opaque grey that Figma's 20% white makes on the thumb.

## 2026-11-12 — Rail switch drawn by figleaf

The Process rail's pill switch is drawn by figleaf, a sister checkout at
`../figleaf`, from the values Figma reports for "Processor card · toggle"
Switch (143:5040): a 32x16 pill with a 1px white stroke outside and a 12px
white thumb whose drop shadow the pill clips. `Item::Shape` carries a figleaf
shape through the item list; the renderer draws it inside the main pass at its
place in the paint order, under the item's scissor, so tooltips and overlays
still cover it. Figma only draws the on state: off keeps the rail's grey track
and outline. Only this switch moved; every other control is drawn as before.
The surface is sRGB, so figleaf blends in linear light like the rest of the UI.

## 2026-11-11 — Mask detection search rectangle

Mask mode has a Search area toggle with the existing movable, resizable crop
handles. Hiding the handles restores painting and preserves the detection bounds.
The bounds affect only detection, remain inside any processor search region, and
never change the source crop or painted mask. Editing them cancels pending work.


## 2026-11-11 — Foreground tooltips with soft shadows

Tooltips have an explicit renderer overlay flag. They paint after all ordinary
UI, including mask-editor canvas overlays, detection ranges and transport, and
ignore underlying panel/canvas scissors. Their measured text backgrounds cast a
soft shadow using the existing shadow shader. Processor help and timeline tool
and chapter/caption tooltips use the shared overlay path.

## 2026-11-11 — Mask autodetection time selection

Mask mode adds a highlighted detection range above the seekbar, draggable in/out
handles, sixteen sample-frame markers, a source-time range/duration readout and a
Whole clip shortcut. The initial selection retains the former ±30-second window.
Seeking stays independent of the selection. Detection samples the explicit range
and the existing spatial Search Area; changing the range cancels in-flight work.
Handle edits stay on the frame grid and enforce a minimum six-frame span.

## 2026-11-11 — Active spatial editor border

The processor's Mask or Search Area thumbnail uses an orange border while its
matching canvas editor is open. The highlight follows the editor's exact input
and tool, and clears on Apply, Cancel or leaving the editor.

## 2026-11-11 — Compact choice controls and contrasting tooltips

Processor enum and text fields now use a 20px input below the label, sharing
the sliders’ 36px height and 44px row pitch. Booleans use an inline switch beside
the label. Descriptions remain available in tooltips. Processor tooltips use an
opaque warm-light background, dark text and a shadow to separate them from both
bright footage and the dark canvas.

## 2026-11-11 — Compact processor value sliders

Implemented the approved 278×36 Figma slider with a 44px row pitch. Labels and
editable numeric values share the top line; the 4px track and 12px thumb sit
immediately below. Hover/focus highlight the value chip and thumb; descriptions
and numeric bounds are available on hover instead of occupying permanent rows.
Settings scrolling and hit testing use the variable row heights; spatial inputs
and non-slider fields retain their layouts.

## 2026-11-11 — External processor ownership

Removed a duplicated built-in processor implementation and its root dependency.
The existing build-time composer now supplies the independently maintained
adapter through local provider discovery. The host API, saved settings format
and registry handling are unchanged; use a composed build for external providers.


## 2026-11-11 — Spatial-control hover feedback

Mask and Search Area thumbnail buttons lighten on hover, including their empty
placeholder and configured video preview. The Figma design-system review now
pairs Mask and Search Area for unset/configured inputs in rest/hover states,
with an Interaction variant axis and a scoped hover-surface token.

## 2026-11-11 — Paired spatial settings

Mask and Search Area share the first row of processor settings, ahead of regular
parameters. Drawing, click targets and scroll height share the paired geometry;
narrow panels wrap the control labels and reduce thumbnail width to fit.

## 2026-11-11 — Compact mask and search-area controls

Matched the revised Figma spatial controls: Removal (Mask) and Search Area
(Crop) use compact thumbnail buttons with centered icons on dark chips. Unset
inputs show a neutral placeholder; configured masks show coverage on video, and
configured search areas preview the selected region enlarged. The thumbnail
itself opens the manual editor. Exact Figma SVG icons share the existing icon
atlas, extended by two cells without changing the original timeline icons.

## 2026-11-11 — Visual verification of processor spatial controls

Ran the current build with the installed processors and bundled grid-floor clip.
Checked manual mask entry, the in-canvas Mask mode label, painting and applying
a mask, the saved mask thumbnail, resizing/applying a processing region, and its
thumbnail. Fixed an obsolete fifth-tab width allocation that expanded the main
navigation on editor entry; the Process shell now keeps the same tab geometry.

## 2026-11-11 — Manual mask editing with spatial previews

Removed automatic mask-editor entry on processor focus. Mask and processing-region
settings now show a video thumbnail with mask coverage or region bounds; clicking
opens the existing canvas editor. The canvas explicitly labels Mask mode or
Processing region mode above the image and displays detection feedback inside it.
For processor masks, a configured Region input is shown on the canvas and bounds
the logo-detection search. Detection returns a full-resolution mask with no new
selected pixels outside that region, retaining the existing Apply/Cancel flow.

## 2026-11-10 — Canvas mask editing and automatic model discovery UI

Process mask/crop editing keeps the processor rail, settings, transport and preview
status visible. Only the canvas and its header become the editor, with Apply,
Cancel, Reset, brush, detection and save controls. Painting and crop gestures use
the Process canvas bounds. Focusing a processor with an unset required mask opens
its editor; required mask inputs precede other settings, and saved masks suppress
automatic reopening. Changing processor focus discards the previous draft.

Schema file/directory location controls are hidden from the settings UI while
preserving defaults and preset/CLI values. Plugin discovery/load failures continue
to appear in the frame-preview status, now headed “Frame preview error”.

## 2026-11-10 — Built-in watermark detection in mask mode

Added Detect watermark / D to the mask toolbar. A cancellable native decoder
samples 16 nearby frames and proposes a static mask from persistent boundaries
and suppressed temporal variation, including enclosed solid emblem interiors.
The mask draft receives the proposal as an additive edit, with Undo detection,
normal Apply/Cancel ownership, and identity/revision checks that discard late
results after painting, reset, source changes or closing the editor. No processor
registry or external executable is involved. The detection button stays visible
at the minimum window width. Tests cover the detector, native frame sampling,
compact control layout, undo/cancel and stale-result rejection.

## 2026-11-10 — Live processor scrubbing

While dragging the processor seekbar, completed exact source frames now update
the picture even when a newer target is waiting; their timestamps never move
the pointer-owned playhead. Resident targets bypass the in-flight seek immediately.
Cold targets remain coalesced during continuous movement, then a 40 ms pointer
dwell dispatches the newest target without waiting for the previous decode or
mouse release. A scheduled redraw handles that dwell even without further input.
A real-decoder regression covers visible intermediate landings, held-pointer
settling, redraw timing, cached-target bypass and exact final positioning.
Library checks: 204 passed, three ignored; the known unavailable-HEVC export
test was excluded.


## 2026-11-10 — Prioritize the final processor scrub target

Processor scrub release immediately dispatches the latest queued target, cancelling
obsolete decoder work instead of waiting for its landing or the two-second seek
settle timeout. Movement within the same output frame adds no seek. The processor
view now seeks and drains only its visible source; hidden sources catch up when
shown again. Existing coalescing still bounds work during the drag.
A real-decoder gesture regression covers rapid pointer movement, duplicate targets,
hidden sources, immediate final dispatch and exact landing. Full library run:
203 passed, three ignored; the export codec test fails because this machine has
no HEVC encoder.


## 2026-11-10 — Processor transport beside the seekbar

Moved the processor transport and seekbar into one row immediately below the
video, with transport at the left and the seekbar at the right. The frame-preview
info/progress panel now sits beneath that row. Transport spacing contracts at
narrow window widths to preserve seekbar room; painting and hit testing share the
same geometry. Updated layout checks cover all three supported window sizes.


## 2026-11-10 — Frame-accurate processor seekbar

Processor seekbar clicks and drags now use the output frame grid instead of
snapping to container keyframes, which could hold the same unrelated shot across
several clicks and move the playhead seconds away. Clicking within four pixels
of a rendered marker selects its exact cached timestamp. The end of the track
clamps to the final output frame. Removed the processor panel's keyframe-table
lookup. All 29 processor tests pass, including a regression covering uncached
positions, exact marker selection, dragging away and the track endpoint.


## 2026-11-10 — Processor canvas format header

Replaced the canvas's frame-state title and filename with a black header showing
source → rendered resolution, including frame rates when the chain retimes.
Source / Rendered sits at the right, disabled until a preview is available;
the image and its pan/zoom area begin below the header. Until rendering establishes
the output dimensions, the summary shows an em dash for the output.


## 2026-11-09 — Matroska chapter tags survive an export

Tags aimed at a chapter (`TagChapterUID`) were dropped on every export because the
export renumbered chapters 1..n. A chapter now carries its source `ChapterUID`
(`cut::Chapter::uid`, kept in saved timeline projects) through `output_chapters`
into `ExportChapter`, the export writes that UID back, and `mkv_tags` re-aims the
source's chapter tags at the chapters that survived the cut. Chapters added in
Abner get the lowest UID no other chapter uses; a removed chapter's tags go with
it; the per-track statistics filter no longer touches chapter tags. Edition tags
are still dropped, and WebM output skips chapter tags with a log line.
`matroska_chapter_tags_follow_their_chapters_through_a_cut` covers it, read back
through ffprobe as well. Full library suite: 202 passed, three ignored.


## 2026-11-09 — Native decoder frames for processing

Processing preview/export now retain FilmCraft's native planes and color metadata
in the player's existing seek/cache machinery, then negotiate from the first
native frame. RGBA conversion is a display/encoder boundary, not processor input.
Legacy RGB16 plugins receive high-precision samples directly from decoded YUV.
Arbitrary export crops use RGB16 to avoid odd-origin chroma phase mistakes.
Native cache accounting uses plane bytes without increasing the cache floor;
regular playback and thumbnail conversion remain unchanged. Native geometry
mismatches fail explicitly instead of using a display fit.

Synthetic 10-bit gradient checks cover cache identity, exact forward/back seeks,
eviction accounting, reader shutdown, buffered native/RGB16 previews and
ProRes exports with an odd-origin crop. Processor inputs match direct decoded
reference planes/RGB16 exactly and retain low bits. Full library suite: 201
passed, three ignored. These are pipeline checks, not GPU/HDR support or a
live window visual validation.


## 2026-11-09 — Process renders survive a stage switched off and on

`Panel::changed` used to wipe every rendered frame on any chain change, so a
stage switched off and back on lost its preview. Rendered frames are now kept
per chain (`chain_key`: the previewed stages and their settings, spatial inputs,
crops, source and timeline revision): returning to a chain brings its frames
back, while new settings or edits never show old pixels. Stashed chains share
`processors.preview_cache_mb` with the live frames, oldest dropped first.


## 2026-11-09 — Shared CPU frame-format negotiation

Added backward-compatible native frame layouts and per-session input/output
pairs to the processor API. The shared runtime plans the full chain and sink,
keeps compatible buffers, converts only differing boundaries and validates
buffered tails against the selected contracts. RGB16 plugins need no changes.
Preview and export use the same planner; compatible RGBA preview frames keep
the original allocation. The native media runner retains supported YUV planes
and can feed ProRes directly. Crop/downsize and spatial contracts retain explicit
RGB16 boundaries. HDR, GPU surfaces and a native-plane GUI decoder remain out
of scope. See [the runtime contract](crates/processing/README.md).


## 2026-11-09 — Edit the export filename in place

Filename is an inline text field with a measured caret, direct typing,
Backspace, select-all and paste. Enter, Tab or clicking away commits; Escape
restores the previous name. Editing retains the output directory and selected
container extension. A separate floppy-disk Save As button opens the existing
destination picker. Empty names are rejected, and typing cannot trigger
workspace shortcuts or start an export.

## 2026-11-09 — Export settings and contextual actions

Renamed the left heading to Settings, restored the shared header separator,
and removed the source-preview label. Directory is plain monospace text with
a folder icon that reveals it in Finder; Filename retains the destination picker.
The footer starts with EXPORT and status. Cancel export appears in the left
panel only while running; Reveal output appears there after success.

## 2026-11-09 — Export matches Sources layout and typography

Moved Export settings to the shared-width left rail, using Sources’ monospace
heading and metadata fonts, fixed field spacing, and bottom inspector summary.
The viewer now has Sources’ separate 40px toolbar, inset charcoal canvas,
and single 60px transport row. Removed the idle progress dashboard; active
exports show one progress track with throughput and ETA in the status footer.
Footer buttons share the existing neutral style without empty shortcut badges.
Verified the rebuilt native page visually with the bundled sample clip.

## 2026-11-09 — Export follows the shared workspace design

Replaced Export’s inset cards with a flush charcoal canvas and a compact,
edge-aligned settings inspector. Neutral segmented controls, smaller headings,
quiet separators and a monochrome time display match the other workspaces.
Compare and follow controls overlay the preview; progress stays below it.
The shared-height footer has one blue Export action at the right, with Cancel
and Reveal at the left. Drawing and hit testing share the responsive bounds.

## 2026-11-09 — Process canvas meets the surrounding panels

Removed the Process viewer’s side gutters and top label strip so the canvas
meets both sidebars and the header, matching the other workspaces. Frame labels
now overlay the canvas; transport and render feedback retain their spacing below.
The shared viewer bounds also drive zoom and pointer handling.

## 2026-11-09 — Preserve existing text when editing

Focusing a processor field or naming a saved preset now places the caret at
the end without silently selecting the entire value. Typing appends and
Backspace removes the last character; explicit ⌘A still replaces the value.
Regression coverage checks preset names, reopening populated fields, and ⌘A.

## 2026-11-09 — Blinking caret in processor text fields

Editable settings and preset names retain their normal text color and use a
thin drawn caret, positioned from the renderer’s measured text width. The caret
blinks every half second and restarts on input, using the existing idle redraws.

## 2026-11-09 — Actual-size zoom follows the displayed Process image

⌘0 and the 1:1 zoom readout now use the displayed Process preview dimensions
and its actual canvas fit, including fullscreen. A 1920×1080 source upscaled
2× uses 3840×2160 for actual-size zoom. Switching to the source side of A/B
uses source dimensions, as does a position without a cached preview. Tests
measure the drawn image in physical pixels for both A/B sides, windowed and
fullscreen, at 1× and 2× display backing scales.

## 2026-11-09 — Keep completed isolated previews after a seek

Removed the history-replay timestamp filter from isolated frame previews. The
worker already feeds exactly one decoded source frame, so rejecting its returned
output by distance from the requested nominal timestamp can discard a successful
render when header and decoder timing differ. Timestamp-preserving previews now
attach to their requested playhead position while retaining the actual source PTS
for inspection. Failure feedback also clears the last running phase. Regression
coverage renders once, seeks, renders again with differing declared/decoded rates,
and verifies both cached results remain visible at their requested positions.

## 2026-11-08 — Real Proteus preview validation at 60%

Exercised the Process page's `render` function with the actual local
`proteus-v4.mlpackage` through `topaz-abner-processor` / Core ML (`compute=all`,
manual parameters, 1x). A temporary host copy added a forwarding session wrapper
that recorded every input PTS; inference was not mocked. A generated 10-second,
24 fps, 320×180 H.264 clip requested frame 144 at 6 seconds (60%). Tested GOPs of
48 frames (target is a keyframe) and 96 frames (target is between keyframes).
Both runs delivered exactly one model input at PTS 6,000,000 with microsecond
time base and one processed output at 6 seconds. Proteus completed one output
frame, with five internal warmup passes on the same input; two tiles per pass
accounted for the 12 reported tile operations. Changed RGBA bytes: 76,223 / 76,684;
whole preview elapsed: 1.294 / 1.268 seconds respectively, excluding test build.
This validates the small local test, not full-resolution throughput or other models.

The first real run exposed a preview seek offset just before a keyframe that
could stall landing. Preview decoding now requests the exact frame timestamp.
The existing fractional-rate regression fixture now has keyframes every two
frames so its later isolated-frame request covers this boundary.

Raw evidence: [keyframe run](docs/validation/proteus-preview-60pct-keyframe.txt),
[between-keyframes run](docs/validation/proteus-preview-60pct-nonkeyframe.txt).

## 2026-11-08 — Avoid rendering discarded preview history

Single-frame Process previews feed only the requested source frame, then flush
buffered output. Recurrent and batch implementations receive an isolated frame
and handle their own short-input padding; the result may differ from a full
segment render because no preceding history is replayed. Segment rendering keeps
its streaming behaviour. Previously previews processed from the segment start
and discarded earlier outputs. Process seek-bar clicks/drags now choose the nearest
indexed keyframe; frame nudges retain the output frame cadence. Containers without
a sync index retain exact frame-grid pointer seeks.

## 2026-11-07 — Shared headless processor runtime

Added `crates/processing`: common session-chain execution and flushing used by
preview and export, plus a native FilmCraft media runner and reusable CLI.
`build-with-plugins --cli` generates a GUI-free launcher. Host logic stays in
the shared library; plugin responsibilities and the RGB16 API are unchanged.
ProRes export now converts RGB16 directly to 10-bit YUV422 instead of reducing
the frame to RGBA8 first. Existing timeline orchestration stays in the GUI host.
The initial standalone transport supports SDR CFR MP4/MOV to ProRes HQ MOV,
with verified packet-copy audio and no-overwrite publication. See
[the runtime contract and limitations](crates/processing/README.md).


Completed work, newest first. Task numbers refer to [TASKS.md](TASKS.md) where a task
existed there before it landed; earlier entries predate the task list.

## 2026-11-06 — Downsize input: Focus Fix for any upscaling processor

Topaz's Focus Fix turned out to be no model at all: the v4.1.0 release note
(January 2024) describes it as shrinking the input to 50% (Standard) or 25%
(Strong) and running the chosen enhancement model's 2x or 4x network back to
size. Every upscaling model can do it, so the host does it generically.
`Factory::scales() -> Vec<ScaleOption>` (new in the processor API, empty by
default) declares a processor's integer upscales with the settings overlay that
selects each; for a processor declaring 2 or 4 the Process page leads its
settings with a "Downsize input" row (Off · 1/2 · 1/4, only the factors
declared), stored in the settings object under `$downsize` and stripped by
`split_downsize` before any plugin sees it. `render` creates the stage at
`dims / factor` with the overlay applied and wraps it in `Downsized`, a Session
adapter that shrinks each frame first. The shrink is `src/resample.rs`:
swscale's spline (`SWS_SPLINE`, p = −2.196152422706632, size factor 20, the
kernel stretched by the ratio when shrinking, swscale's sample-centre
convention and clamp-to-edge) as a float separable resampler on RGB16, with a
parity test against ffmpeg's own `scale=...:flags=spline` on a testsrc2 frame
(45 dB+, worst pixel ≤ 6). Finding the right reference took a detour: packed
RGB first came out 38 dB off horizontally while gray and the impulse response
matched exactly — swscale scales RGB as Y'CbCr planes and halves the chroma
horizontally on input unless `full_chroma_inp` is set. The before stays the
untouched source and the caption says "input downsized"; spatial inputs refuse
the combination. Tests: a scaling fixture asserts the row appears only for
declared scales, leads the list, cycles on click, rides the chain and never
reaches the plugin, and that a 1/2 + 2x render lands at the source size while
a plain 2x doubles it.

## 2026-11-06 — Honest processor preview feedback

Unknown processor progress now uses a steady activity mark instead of repeatedly
sweeping across the track. Preview completion reports when no pixels changed,
counts frames with changed pixels, and retains the processor's final diagnostics
rather than replacing them with a generic success message.

## 2026-11-06 — Matroska track tags, names and attachments; chapters indexed

A Matroska → Matroska export now carries track names, the tags aimed at a track
or an attachment, and the attachments themselves (copied from the source, never
held in memory). Track tags are re-aimed at the output's track UIDs; a tag whose
targets did not survive is dropped rather than widened into a global one. Packet
statistics (`DURATION`, `BPS`, `NUMBER_OF_*`, `_STATISTICS_TAGS`) and `ENCODER` are
not carried, because a cut makes them wrong. Found on the way: the Chapters
`remux_mkv` appended after the clusters were never listed in the SeekHead, so
ffprobe and players never saw them. Every appended element is now indexed
(`index_appended`), and the test reads the output the way ffmpeg does.

## 2026-11-05 — Export settings panel

Export now groups Codec, Container and Destination under an Export Settings title,
with section dividers, a single row of codec choices, output metadata and a full-width
blue Export button. Filename and directory open the native save chooser; the selected
destination is displayed and reused when exporting, with its extension following the
container. Settings compress vertically in small windows. Unavailable Copy stays dim
and explains the reason on hover. Container support remains MKV and MP4.

## 2026-11-03 — Finder opens replace, rail drops add

Opening a file from Finder (Open With / double-click) while Abner is running now
replaces every open clip with the opened one(s) instead of appending. The in-app
"Add sources" picker shares the open queue but stays an add, so the shim tags each
path with its origin. A file dropped onto the sources rail adds a source; dropped
anywhere else it replaces the set, like a Finder open (the old ⌘-to-replace
modifier is gone). winit reports no cursor position
during an inbound drag, so the drop point is read from AppKit.

## 2026-11-03 — Lossless export option

Export offers Lossless copy alongside HEVC and ProRes. It copies compressed media
without rendering and is disabled, with a reason, for enabled processors, crops,
and timeline boundaries that are not ready for keyframe copying. Eligibility is
refreshed when edits change and checked again before export; the media writer
also validates every copy boundary. Copy jobs support cancellation.

## 2026-11-03 — Process transport styling

Process uses the regular transport's rounded track, blue played portion, round
playhead, blue Play/Pause button, and formatted time readout. Rendered-frame marks
and the amber in-progress frame indicator remain on the seek bar; the output frame
number and rendered count appear below it. Existing navigation and scrubbing stay intact.

## 2026-11-03 — Reusable spatial input editors

Crop and Mask open as temporary tabs with Apply/Cancel and keep their caller's
ownership. Sources own preprocessing crops; Timeline snapshots them and saves
per-clip overrides with undo; declared processor inputs receive independent image,
masked-image, mask, and region values. Preview and export use immutable bindings
and the same crop transformation. See [SPATIAL-INPUTS.md](docs/SPATIAL-INPUTS.md)
for the API, generic example, validation, and current limits.

## 2026-11-02 — Resizable Sources sidebar

Drag the expanded Sources sidebar's right edge to resize it (180–480 logical
pixels, limited to 45% of the window). The cursor indicates the resize target.
Cards follow the width and each source's aspect ratio, showing the entire frame;
tall thumbnails also fit the available list height. Text stays at its normal size.
Scrolling, selection, checkboxes and Option-drag use the same card geometry.
The chosen width lasts for the session and survives collapsing the sidebar.

## 2026-11-02 — Playback jumps are warmed; background decodes yield to seeks

Two of switchblade's seek habits, adapted:

- **Warm where playback jumps.** Switchblade decodes frame 0 a few frames before a
  loop wrap. Abner's playback also jumps over every removed range in the timeline,
  and a frame-snapped resume point is mid-GOP: a cold seek in the middle of playback.
  `Player::set_jumps` (fed by `App::sync_jumps`) tells the reader where those seeks go:
  decode-ahead stops at the jump instead of converting frames inside the cut, and the
  reader warms the landing in FilmCraft's cache while playback uses up the frames
  before it. 4K, 250-frame GOP, a cut from 3.0 to 10.0 s played into in real time:
  the seek past it lands in ~6 ms instead of ~780.
- **`extend` only within a rewind window.** An exact seek forward in the same GOP used
  to decode-and-convert every frame on the way (the libav reader's rule); with FilmCraft,
  asking for the target continues the running decoder without converting anything. Same
  scenario without jumps known: ~780 → ~500 ms.
- **Thumbnails yield.** Timeline thumbnail jobs (two at a time, each its own source and
  VideoToolbox session) no longer start while a seek is landing.

Test: `decode_ahead_stops_at_jumps_and_lands_past_them`.

## 2026-11-02 — Faster cold seeks on the timeline

A cold exact seek costs one decode per frame from the previous keyframe to the target,
about 4 ms a frame at 4K on an M4 Pro: a 4K clip with a 10 s GOP, clicked 240 frames
past its keyframe, took ~1040 ms (1.4–1.5 s with three clips loaded). The 285–470 ms
figures in CLAUDE.md were 1080p with 3–4 s GOPs. Four changes, measured with
`benchmark_three_4k_players` parameterized for size, GOP, target and budget (release,
VideoToolbox, one player, default 1 GB cache):

- **Target first, rewind window after.** The reader asks FilmCraft for the target
  itself and converts the up-to-30-frame window before it only once the target is
  cached (the pictures are still in FilmCraft's GOP cache). 4K, 96-frame GOP:
  525 → 400 ms; 250-frame GOP: 1040 → 900 ms.
- **The timeline seeks only its own clip.** Other clips go `stale` (no seeks, no
  draining) and are re-seeked to the clock in `tick` once shown again. Saves the
  multi-stream penalty (~400–500 ms at 4K with three clips).
- **A click that wobbles under 3 px is one seek** (`CUT_SCRUB_SLOP`). Before, any
  move during the press queued a second cold seek behind the first and hid the
  first one's frame, doubling the wait.
- **Hover prefetch.** Resting on the timeline for 60 ms while paused calls
  `Player::prefetch`: FilmCraft decodes to the hovered frame (nothing converted or
  shown) and the reader holds still so decode-ahead can't evict those pictures. A
  click after the warm-up lands in ~15 ms instead of ~910; an earlier click picks
  up where the prefetch got to. Playback or leaving the timeline releases the hold
  (`end_prefetch`), as does any seek.

Tests: `timeline_seeks_only_the_shown_clip`, `timeline_click_jitter_sends_one_seek`,
`timeline_hover_prefetches_after_a_rest`,
`prefetch_then_seek_lands_exact_and_playback_resumes`.

## 2026-11-01 — Scrollable chapter list; chapters added out of order

The cut inspector's chapter list only ever showed the page around the playhead, so
chapters off that page were unreachable. It now scrolls: the wheel moves the page a
row per 26px of travel (a row of two cards in thumbnail view), a thin bar shows the
position, and playback only moves the page when the current chapter changes and is
off it. A click on a row therefore never moves the list under the pointer.

Adding a chapter before an existing one used to title it "Chapter 2" beside flag 1,
and the status said "Chapter 1 added". Default titles ("Chapter N") are now
renumbered by position on every add; titles from the file are left alone. `+` puts
the chapter on the frame on screen rather than the raw clock, so it sits on the frame
grid. Chapter flags on the timeline are now click targets that seek to the chapter's
start, like the inspector rows; before, a click there seeked to the pixel under the
pointer or started a rubber band. Test:
`chapters_added_out_of_order_click_through_and_the_list_scrolls`.

## 2026-11-01 — Saved processor presets

Added Save and Delete beside the Process inspector's preset arrows. Save names a
preset inline (Enter or a second Save confirms; Escape cancels); named custom
presets can be updated and deleted, while built-in presets remain protected.
Default remains selectable independently of named presets. Custom files are
pretty-printed, versioned JSON under ~/.config/abner/presets, grouped by processor.
Atomic writes preserve nested settings and explicit null values. Invalid files are
skipped individually and logged. Tests use temporary directories and cover
save/reload/update/delete, built-in protection, file isolation and compact geometry.

## 2026-11-01 — Contiguous processor timing during export

Fixed the export failure “non-contiguous timing; create a new session at cuts or
seeks.” Independently rounded microsecond PTS values at 24 fps do not join a
repeated 41,667 µs duration. Export now uses one-frame lookahead to derive each
input duration from the next rounded PTS, matching the Process preview; only the
last source frame uses a nominal duration. Cancellation and decoder deadlines
remain active while looking ahead, and each kept range still creates fresh sessions.

The native export regression processor now enforces exact timestamp continuity,
reproducing the reported error before the fix. HEVC/MP4, HEVC/MKV, ProRes/MKV,
cropped kept ranges and changed-frame-rate output all pass with this strict check.

## 2026-11-01 — Minimal Export workspace

Added the sixth header tab and native View menu entry, reachable with `--export`.
The dark Signal layout follows the approved minimal reference: a large output
preview, HEVC / ProRes presets, MP4 / MKV container choices, one Export button,
progress beneath the player, and an Export / Cancel / Reveal output footer.
File > Export opens this page and starts a job when already on it.

Exports run off the event loop through all enabled processors, retained Timeline
ranges and the crop carried into Export. Native HEVC / ProRes encoding, AAC audio,
atomic publication, cancellation and bounded preview delivery are covered by native
round-trip tests, including processed pixels, audio, cropped cuts and changed frame
rates. TAB comparison, manual review and follow-render behavior are tested separately.
ProRes selects MKV; MP4 is unavailable for that preset. Scope and precision limits
are documented in docs/NATIVE-MEDIA.md.

## 2026-11-01 — MP4 average rate follows sample timing

MP4/MOV metadata computes average FPS from the sample timing table rather than
the declared media duration, which can include padding beyond those samples.
Both the header-only probe and the decoder-backed metadata path share the rule.
The VFR/rotation comparison against FFprobe now passes; the full library suite
passes (163 tests, three existing ignores), and all targets compile.

## 2026-11-01 — Supported processor-preview fixtures

The fractional-rate and retiming preview regressions now encode ordinary H.264
at CRF 18 instead of lossless transform bypass, which Filmcraft's software decoder
explicitly rejects when VideoToolbox declines the stream. All 20 Process tests
pass, including buffered delivery, original/output pixel identity and retimed pairing.

## 2026-11-01 — Retiming previews; settings tooltips

Frame-rate changes are previewable. The API gains `Rate` and
`Factory::output_rate(settings, input)` (identity default, so existing processors
are untouched). The preview worker computes the chain's rate; when it differs from
the source's, output frames may carry new timestamps (any time base, converted to
µs) and each is paired with the latest original at or before it, pruning older
originals as ordered output arrives; the "did not return all frames" check applies
only to rate-preserving chains. A frame render asks for the source frame under the
playhead and returns every output frame it owns. The Process page reads the
chain's rate without blocking (`try_lock`; the worker holds the registry for a
render) and steps, scrubs and shows frames on the output grid; the app seeks the
players to `source_seek(t)` — half a source frame before the preceding original,
so the exact seek lands on it — and keeps the clock at `t`, which is "the original
holds its nearest previous frame". The viewer title reads `NEW FRAME` / `RENDERED
FRAME · 24 → 60 FPS` and the caption names the original being held.
`--check-processor` accepts a declared retime (count and timing may change,
timestamps must rise). Settings now explain themselves: `description` is a hover
tooltip, `oneOf` const/title/description choices show their title and explain
themselves, wrapped by a new measured `TextItem::wrap`. Tests: tooltip text,
rational rates, a doubling retimer through `render` and the page (pairing,
in-between frame on screen, output-grid steps, source seek), renderer wrap widths.
A window capture to check it by eye came out blank, and so did unmodified HEAD:
the capture setup, not the change.

## 2026-10-28 — Remove the final FFprobe packet-metadata fallback

Timeline packets and stream facts now use Filmcraft for AVI, MXF, MPEG TS/PS,
raw MPEG-1/2, Y4M, standalone APV and still images. MP4/MOV and Matroska retain
native packet/chapter readers. `cut::scan` has no subprocess fallback: an unsupported
adapter fails explicitly under the existing 30-second deadline and cooperative reads.

AVI respects timing slots, indexed flags and H.264 picture-order recovery. MXF uses
edit units and presentation order; MPEG picture headers repair incorrect index key
flags. AVC-in-MXF without composition offsets follows Filmcraft's bitstream POC
recovery rather than treating stored-order FFprobe packet timestamps as display time.
MPEG transport/program metadata is normalized to the first presented picture, with
Filmcraft interpolation for missing timestamps. Raw MPEG unit indexing adds no second
whole-file payload copy. Bounded Y4M/APV adapters retain real encoded packet sizes.

Synthetic reference cases cover MJPEG/H.264 AVI, MPEG-2/H.264 TS, HEVC M2TS,
MPEG-2 PS, MPEG-2/AVC MXF, raw MPEG and 10-bit Y4M. Packet payload sizes/key flags
and valid timestamp tables are compared to FFprobe; missing MXF composition offsets
are checked against decoded display order. Every reference fixture is also read in a
child process with external tools absent from PATH. The full suite passes (159 tests,
three existing ignores). Native-generated MXF/Y4M tests
cover packet tables and truncated Y4M rejection without a fixture helper. Production
media I/O now needs no FFmpeg/FFprobe executable; export/inspection coverage limits
remain documented in docs/NATIVE-MEDIA.md.

## 2026-10-28 — Native export, text subtitles and frame inspection

Filmcraft now handles indexed MP4/MOV/MKV/WebM export and inspection in-process.
Keyframe cuts copy coded packets (PCM can be sliced sample-exactly); frame cuts use
Filmcraft H.264 CRF 16 and AAC-LC. Crop export uses ProRes 422 Proxy with PCM, while
selective H.264 GOP rendering copies untouched slices and auxiliary streams and
verifies frame timing, requested random-access boundaries and a full native decode
before publishing. Original audio edit lists survive selective rendering. Temporary
outputs are removed on failure; sources are never overwritten.

Native text extraction handles MP4 timed text/WebVTT and Matroska SubRip, ASS/SSA
and WebVTT. Decoded frame inspection combines actual decoder delivery with parsed
H.264/HEVC/VP9 picture types and independent container key flags; unknown picture
types stay unknown and cannot authorize partial GOP copies. Native copies retain
MP4 display matrices, declared sample-entry color, text metadata and chapter titles.
The current muxer needs small Rust adapters for track matrices, subtitle handlers and chapter boxes.

Synthetic tests cover frame types and packet payloads against FFprobe, fractional
rates and rotation, text captions, multiple audio streams, decoded crop pixels,
chapters, cancellation and failure cleanup. The full suite passes (155 tests, three
existing ignores). The native pipeline and subtitle tests
also pass with external tools absent from PATH. See docs/NATIVE-MEDIA.md for scope:
this does not promise the FFmpeg codec/container long tail or byte-identical encoder
quality. Other-container packet/chapter/stream metadata retains FFprobe.

## 2026-10-28 — Playhead grab tolerance

Dragging within 8 logical pixels on either side of the visible Cut playhead in
vacant timeline lanes now scrubs instead of starting a rubber-band selection.
Clip selection, trim grips and other explicit targets retain priority. Scrubbing
pauses playback until release and preserves the existing clip selection.

## 2026-10-28 — Process inspector and animated switches

The right inspector follows the current Figma Process panel (97:2651): compact
preset controls, aligned schema fields, numeric slider and range readouts, and a
61×27 enable switch. Preset drawing and hit testing share their bounds.
Both the processor cards and inspector use the same 180ms ease-out sliding thumb;
reversing mid-slide continues from its current position. Enable/bypass takes effect
immediately, animation follows each processor when reordered, and settled or hidden
switches do not keep the redraw loop hot. The plugin-enabled build and 15 focused
Process tests pass; a targeted native-window capture verifies the panel and settled
switch appearance. Animation reversal and idle behavior are covered by tests.
The existing preview decoder regression still fails with
`Preview decoder failed` and is separate from these control changes.

## 2026-10-28 — Figma processor switches

Both Process panels share the OFF/ON segmented switch from Timeline Edit nodes
434:1036 and 434:1045: 104×30 housing, 48×24 segments, muted inactive labels,
cyan ON with dark ink, and a dark selected OFF segment. Click geometry follows
the new dimensions; existing enable/bypass behavior is preserved.

## 2026-10-28 — Simplified Process settings panel

The right panel follows the supplied settings reference: a quiet processor heading,
enable switch, named preset with previous/next controls, solid divider, and spaced
schema-driven controls. Numeric settings use a blue slider with a round thumb and
minimum/current/maximum labels; other values sit in outlined rounded controls.
Schema descriptions appear alongside their settings, and long forms remain scrollable.
The 14 non-decoder Process tests pass; the previously failing decoder test was excluded.

## 2026-10-28 — Process sidebar reference styling

Processor rows now sit on a black rail with an orange outline only on the focused
row, neutral name/category text, and simple blue ON / dark OFF sliding switches.
The heading reports the active count. The focused inspector uses solid separators
and neutral values. Shared switch geometry preserves enable hit testing; selection,
reordering, scrolling, and the folding inspector retain their existing behavior.

## 2026-10-28 — Continuous recurrent-preview progress

Sessions may receive the requested preview timestamp to aggregate warmup and
context work without changing output. The host now preserves detailed callbacks
instead of overwriting them with fallback per-frame progress. Legacy sessions
retain fallback feedback. Regression coverage verifies that detailed counts and
the measured output-frame count remain independent.

## 2026-10-28 — Process video fullscreen

Video-only fullscreen now hides the Process panels and footer as well as the
workspace header, and fits the selected source or cached rendered frame to the
whole window. Hidden processor controls no longer intercept pointer input.
Leaving fullscreen restores the processing workspace. A draw-list regression
checks that the fullscreen picture reaches the top and panel controls are absent.

## 2026-10-27 — Preview throughput and stage time estimates

The Process progress panel adds measured processor output FPS while rendering and
end-to-end preview FPS after completion. Only completed output frames count toward
FPS. Stage ETA extrapolates observed work against a reported total, waits for usable
samples, and resets on phase, total or batch-counter changes. Unknown totals show
unavailable rather than a fabricated remaining time. The estimate is explicitly for
the current stage, not the full chain. The metrics have a dedicated line above the
bar. Deterministic tests cover rates, phase resets and unmeasurable work.

## 2026-10-27 — Preview cancellation, panel action and source/render comparison

The progress panel's outlined Render button becomes Cancel while a frame preview
runs. Cancellation signals the request and active stages, removes queued work,
invalidates late callbacks/output and preserves completed previews. Device calls
remain cooperatively cancellable. Tab on Process toggles the current source and
cached render without seeking or changing sources; the viewer labels both states.

Targeted renders now stop as soon as the requested output reaches the end of the
chain, including when delivered during buffered completion. Previously they kept
feeding the context allowance and flushing later batches after already publishing
the target. A buffered-stage regression verifies that no later process/finish work
runs after delivery. Required pre-target context is still processed.

## 2026-10-27 — Filmcraft metadata, preview validation, thumbnails and waveforms

Startup metadata and processor-preview color validation now share a Filmcraft read
path with bounded caller latency and cooperative cancellation. MP4/MOV and ordinary
MKV/WebM metadata are header-only; missing container timing uses Filmcraft's reader.
Canonical codec/pixel labels, display rotation and MP4 average VFR rate are retained.
Raw color declarations remain distinct from inferred SD playback defaults: untagged
SDR remains accepted, while declared non-Rec.709/HDR/ICC metadata fails validation.

Recent posters and timeline frame/change thumbnails use Filmcraft decoding and the
player's pixel conversion, box reduction and bilinear fitting. Posters center-crop in
display aspect ratio before resizing, avoiding oversized intermediates. This replaces
FFmpeg's thumbnail scaler, so exact RGB equality with its bicubic/area filters is not
promised. B-frame selection and unchanged-pixel masking are tested independently.
Waveforms stream Filmcraft audio on the presentation clock at 4 kHz, average channels
into mono and emit 20 peak bins per second, retaining bounded buffers and cancellation.
The first stream is used; a shorter audio stream yields silence for its remaining
video timeline. MP4/MOV and MKV/WebM timeline packets, chapters and stream facts also
come from Filmcraft; clips without subtitle tracks skip subtitle extraction. Other
container packet analysis, decoded-frame inspection, subtitles and export retain
helper-based paths.

Synthetic tests cover raw metadata without a decodable payload, VFR/rotation, color
acceptance/rejection, reference thumbnail frame selection, poster cropping, PCM stereo
mixing, partial peak bins, cancellation, and fractional-rate MP4/MKV packet and chapter
comparison against FFprobe. The full library suite passes (144 tests,
3 existing ignores). No recent-file history or user configuration was changed by tests.

## 2026-10-27 — Visible frame-preview progress

The Process page reserves a panel below the viewer for the working processor,
its position in the enabled chain, phase and elapsed time. Measured plugin totals
drive a bar labelled as stage progress; phases without totals use a moving
indicator. Successful previews finish at 100%, while failures stay stopped.
Progress callbacks coalesce into one latest snapshot independently of the bounded
frame channel, so rapid tile updates cannot queue obsolete percentages. Old job
generations are ignored. Tests cover stale updates, coalescing, unknown totals,
failure and restart; a native frame preview verified the working/ready states.

## 2026-10-27 — Compact processor rows and OFF/ON switches

Removed numbered keycaps from the processor list and replaced enable checkboxes
with outlined, labelled OFF/ON switches. The active thumb sits left for OFF and
right in blue for ON. Rows shrink from 64px with 12px gaps to 48px with 8px gaps;
names and category lines keep their own space beside the switch. Drawing and hit
testing share its bounds, and toggling keeps the focused processor unchanged.

## 2026-10-27 — Recurrent and batched processor declarations

Extended generic input requirements to distinguish segment-history processors
with startup context from bounded-batch processors with padded tails. The Process
inspector displays both declarations. These are reporting capabilities: the host
retains its existing segment-boundary decoding and streaming execution rules.
External implementations adopt declarations and in-flight progress independently.

## 2026-10-27 — Footer: Render joins Split / Join / Save, Export on every page

Cut mode's Render button leaves the header for the footer, after Save, drawn like
its neighbours (`draw_cut_footer_button`, dead while nothing is pending). The
header's filled Export button is gone too: every page now ends its footer with an
Export button in the same style (`App::footer_export`, `Action::Export`), right-
aligned ahead of the build stamp and pushed left of it on narrow windows. It runs
what File > Export runs (`App::export`): the timeline's cut, or the crop marquee's
ProRes, and is dead elsewhere or while an export is running. The Process page
draws it over its own footer (`draw_footer_end` after `Panel::draw`). The status
line is the Timeline's 38px on every page (`STATUS_H = CUT_STATUS_H`) so the button
fits; cut mode's status chip now ends 12px short of the inspector toggle.

## 2026-10-27 — Task 20: seek profiling and reproduction (investigation remains open)

Added opt-in player stage timings, FilmCraft retained-byte/hardware counters, a
controlled planar-versus-RGBA benchmark, and a disposable dependency instrumentation
script covering callback copy, asynchronous wait, planar allocation/pool locking,
and GOP storage. [The report](docs/SEEK-PROFILING.md) records hardware-confirmed,
interleaved FilmCraft/libav runs and separates cache bytes from process RSS.
The latency crossover did not reproduce on the M4 Pro; planar retention and
callback-copy cost did. Exact seek/rewind/sync tests pass. No playback policy,
Rayon settings or memory budgets changed; task 20 is still open. The report also
records the full-suite processor preview failure rather than claiming a clean run.

## 2026-10-26 — Process page: footer bar, Render frame, icon transport, keys

The Process page gets the footer bar every other page has, at the Timeline's
height (`FOOTER_H` = `CUT_STATUS_H`): a PROCESS label, **Render frame** drawn
with `draw_cut_footer_button` exactly as the cut footer's Split (it was the
"Preview frame [R]" button atop the right column; the presets button and the
settings rows move up by its height), the status line, the key hints and the
build stamp. The rail and both columns end at the footer. The five full-width
text transport buttons are five 40px icon squares centred under the viewer —
`Icon::KeyBack`/`StepBack`/`StepFwd`/`KeyFwd` from the cut toolbar, a triangle
or two bars for play / pause — naming themselves under the row on hover. A
running render shows on the timeline: the frame asked for (`pending`) pulses
amber (`RENDERING`, 0xe6ac69), and the worker's context progress sweeps an amber
run from the segment start toward it; `animating()` is true while busy so the
loop stays hot. The rail's "1–5 / 6 · scroll" readout is gone (the line always
says the run order). Keys: ⌃⇧[ / ⌃⇧] (`Key::PrevMode`/`NextMode`, mapped in
lib.rs before any other chord, on the bracket or its shifted brace) move one
header tab in `ModeSelector::ORDER` — the tab order, now one constant shared
with the painted header — without wrapping; on the Process page `[`/`]` walk the
sources, `+`/`=` duplicates, and ←/→ step a source frame inside the panel
(`Panel::step`, shared with the buttons). Visibility of `Icon`, `draw_icon`,
`draw_cut_footer_button`, `status_build_*`, `ACCENT`, `WORKSPACE_MUTED` and
`CUT_STATUS_H` widened to the crate for it. A first cut had the viewer's height
ask the timeline, whose x asked the viewer: the timeline now computes its span
directly. Tests: the new header-cycling test; the suite is green.

## 2026-10-26 — Processor previews at native size, budget in the config

The processor preview used to hand every plugin a 640×360 proxy of the source
(`proxy_dimensions`, a two-tap bilinear shrink of the 8-bit display frame), so a
1080p clip reached Proteus at a third of its resolution and the "after" lost
detail to the "before" by construction — on most settings the comparison read as
a quality loss that was the host's, not the model's. `render` now opens its
decoder at the clip's display size (rotation applied, as the Sources decoder
does) and creates the session at that size. The fixed 96 MiB `PREVIEW_BYTES` is
gone: `processors.preview_cache_mb` (new `[processors]` table, 1024 MB default,
64–65536) rides each `Request` as `budget`, sizes the paired before/after frames
a section may keep (the frame count follows from it, still capped at 24), bounds
a stage's buffered batch, and is the panel's retention budget across the
timeline; `Panel::set_budget` applies it from `App::set_processors`. A pair that
does not fit at all is refused with the key named. Still 8-bit in and out and
SDR-only — the display decoder emits RGBA8 — which the footer now says instead
of "SDR proxy". The preview test asserts the delivered input is the fixture's
own size and that a starved budget refuses by name.

## 2026-10-26 — Header tabs as outlined buttons, READY chip

`ModeSelector` now draws the Figma `MainNav` (382:4686): five separate 110×30
tabs on a 5px gap, radius 4 — an idle tab is the panel with a 1px white/12%
border and #ededec SF Pro Medium 12px type, the selected one a 2px
`HEADER_RING` (#0088ff) ring over the same colour at 18%. The segmented
housing is gone. The tabs shrink together so the row ends 12px short of what
the header carries at its right. That is the new `draw_status_chip`: in Input
modes a 126×28 READY chip ending 11px from the edge (`status_chip`, mint
`HEADER_LAMP`); in cut mode the same chip sized to its mono text
(`cut_status_chip`) replaces the bare status line, left of Render, Export and
the inspector toggle. FIGMA.md records the design side.

## 2026-10-25 — Recent tiles only for files that still exist

`recent::load` now runs `prune` over the parsed list: a path that is not a file
right now drops out of its group, and a group with nothing left drops out,
before the launch window makes a tile of it. Until now a deleted clip or one on an
unmounted volume got a tile as an empty well that only vanished once its
thumbnail worker's ffprobe failed (up to the 20 s deadline). The list FILE is left
alone — `KEEP` is deeper than the row for exactly this — so a volume that mounts
again brings its entries back. The check stats each listed path, which a dead
network mount can block; that is the same exposure the thumbnail probe already
had.

## 2026-10-22 — Processor rail, categories, off by default, shared canvas

Processors start bypassed: `Panel::new` ticks nothing, and only `--processor ID`
(naming it on the command line) enables one. With nothing ticked, Preview says so
instead of running an empty chain.

`Factory::categories()` declares one or more `Category` values (Interpolation,
Enhancement, Upscaling, Denoising, Sharpening, Deinterlacing, Restoration,
Stabilization, Color, Analysis, Generation, `Other(String)`). It defaults to none so
older plugins still build; the host shows those as "Uncategorized".
`--list-processors` now prints categories and capabilities with each descriptor.

The Process mode's left column is the Sources rail: same width
(`rail_full_width`), heading strip, 64px cards on the 12px gap with the orange
`SOURCE_RING` on the focused one, keycap, name, categories, and the enable box
where Sources keeps its batch checkbox. Under the cards is the folding focused
inspector (Category / Role / Input / Preview / Settings, the ID in
`INSPECTOR_PATH` blue). It shares `draw_keycap`, `draw_dashed_hairline` and
`draw_rail_grip` with the Sources inspector, and Move up / down sit in the
Duplicate / Add files strip.

The Process viewer draws through `app::Canvas`, the timeline's canvas: #2c2c2c
ground, board-proportioned fit, lift shadow, recessed edge. It also uses the app's
shared zoom/center, so pinch and two-finger pan work there (`App::canvas()` is
the viewer while Process is up).

## 2026-10-22 — coalescing decoder waker (task 4)

All players and native-open notifications share a Switchblade-style atomic
pending latch. Only the first wake in a redraw batch sends a proxy event;
RedrawRequested clears the latch before consuming frames so paused steps and
seek completions arriving during rendering can schedule another frame. The
callback is armed after window/GPU initialization and replays pending startup
work. Arming and notification are serialized to avoid duplicate startup events.

Focused tests cover concurrent player notifications, clearing and re-waking,
completion during rendering, both startup orderings and concurrent arm/wake.
This changes event-loop notifications only; task 20's FilmCraft contention and
any performance measurement remain separate.

On macOS, `cargo test` passes (130 passed, 3 ignored). Clippy across all targets
is blocked by the existing `overly_complex_bool_expr` in `src/cut.rs:1096`;
it completes with that lint allowed, retaining existing warnings. The new module
passes rustfmt and the patch passes whitespace checks. Live startup, paused
step/seek repainting and hide/restore still need window-level verification;
no event-count or throughput benchmark was run.

## 2026-10-22 — Processor capability and stage feedback

Factories can declare generator / processor / post-processor roles and independent,
windowed or whole-clip input requirements. The Process inspector displays these
declarations; legacy plugins explicitly show undeclared requirements. The frame
preview runner refuses declared generators and whole-clip stages rather than
pretending it can execute them. These declarations do not add those execution modes.

Sessions can optionally report progress during a single process call. The UI shows
the active processor and phase, with a stage percentage only when a nonzero total
is supplied. Existing sessions retain phase-boundary feedback through process and
buffered completion; stale-generation events are ignored. Preview completion shows
the number of saved frames. Existing implementations require adoption of the new
callback to provide detailed in-flight percentages.

## 2026-10-21 — Process workspace and marked frame previews

Replaced the floating preview dialog with a Process tab after Timeline, an ordered
bypassable processor list, persistent per-processor settings, a large video viewer
and clip transport. Explicit frame previews run the enabled chain through focus;
marked frames can be revisited with previous/next rendered controls. Configuration
and timeline changes cancel stale work and invalidate the bounded cache. Buffered
stages flush in order; temporal previews decode from the kept segment boundary.
The generic factory supports an opt-out from frame preview. This remains proxy
previewing: final processor media export is not connected.

## 2026-10-21 — schema controls and live processor previews

Added a generic runtime-descriptor panel with numeric sliders and exact entry,
enums, booleans, strings, native paste and presets. A dedicated worker constructs
thread-affine sessions, decodes bounded display-proxy sections and streams paired
source/output frames into the existing renderer. Requests debounce and coalesce;
settings changes and seeks cancel active sessions and reject stale generations.
Short sections flush buffered output at EOF and timeline split/cut boundaries.
The panel exposes frame progress, throughput, ETA and independent preview playback.
The initial scope is SDR constant-rate, timestamp-preserving preview processing;
export remains the source timeline and the UI labels that distinction.

Seven regression tests cover schema defaults, numeric/text editing, proxy geometry,
input gestures, cancellation/stale generations, fractional-rate decoded frames,
buffered EOF output and timeline boundaries. The full host suite passes with 119
tests and one ignored test. Replaced a rounded angle constant with the standard
constant to remove an existing Clippy error; other pre-existing lint warnings
remain. No external processor identity, dependencies, assets or captures are
committed.

## 2026-10-21 — reliable local composition paths and discovery errors

Resolve relative plugin-directory overrides before writing generated dependencies
or changing Cargo's working directory. Report directory errors with their path;
only a missing default installation is optional. Five generic regression tests
cover relative generated dependencies, absolute overrides, missing defaults versus
explicit paths, invalid directories and empty installations. Processor identities
and implementation details remain outside committed files.

## 2026-10-21 — decoding in pure Rust (FilmCraft)

The in-process libav player and `rsmpeg` are gone: `src/player.rs` runs on FilmCraft's
`MediaSource` through `src/fc.rs` (switchblade's bridge, carried over), with the frame
cache, its runs/pending/landing rules and the whole public API unchanged. VideoToolbox
still decodes h264/hevc/vp9/av1 on Apple silicon, chosen by FilmCraft per stream and
bit-exact with its software decoders (the fallback), and the pictures match ffmpeg's
decode bit for bit on every codec the harness checks. Exact seeks decode a rewind window
before the target from the preceding keyframe (the container's own sync-sample table, MP4
sample tables or Matroska cues); same-GOP targets extend the current run as before.
Y'CbCr→RGBA at native size is one fixed-point pass. Codec coverage is FilmCraft's: h264,
hevc, vp9, av1, prores, dnxhd, mpeg-2, mjpeg and the containers mp4/mov, mkv/webm, mxf, mpeg-ts,
avi; FFV1 and other libav-only codecs no longer play (the processor preview test's synthetic
source moved from FFV1 to lossless H.264 for that reason). What it buys: no ffmpeg 8 pin, no
pkg-config, no `.cargo/config.toml`, no dylibs in the bundle, and a decoder that returns the
right frame on exact seeks into open-GOP HEVC, where libav returned the CRA picture for the
leading frames before it — for an A/B tool that is a correctness fix. Decided on the numbers
from [codec-bench](https://github.com/monomadic/codec-bench). The FilmCraft pin is a fork
revision carrying the VP9 (storytold/filmcraft#2180) and AV1 (#2608) VideoToolbox decoders.

## 2026-10-20 — the recent row remembers groups

A launch-window tile is now the SET of clips that were open together, not one
file: a pair being compared comes back as one tile that reopens the pair. The
runner records the whole open list after every load (the command line's set, or
`App::videos` after a drop lands), `~/.config/abner/recent` holds one group a
line with its paths tab-separated (the old one-path-per-line file reads as
groups of one), and the same clips in another slot order are the same entry
(`recent::merge`). A group's tile is a stack: the first clip's frame in front,
up to `recent::STACK` (3) cards peeking out above it, each 5px higher, 6px
narrower a side and dimmer; the chip reads `N CLIPS` and the meta line says
`mixed` where the clips' size or rate differ. The atlas gives each tile
`STACK` cells; a clip in two groups is probed once. A file that has gone
missing drops out of its stack (and the group opens without it); a group with
nothing left drops out of the row. The hovered tile LIFTS: each slot keeps a
0..1 amount eased over `TILE_LIFT_S` (150 ms, smoothstep) toward the hover, and
the tile grows `TILE_LIFT` (8%) about its centre with its stack and chips
following, the launch loop redrawing at display pace while any is moving; the
hit rect stays the resting one so the edge can't flicker. Tests:
`parse_keeps_absolute_unique_groups_in_order`,
`merge_puts_the_opened_group_first_and_caps`,
`merge_drops_the_same_group_in_another_order`,
`recent_tile_lift_eases_toward_the_hovered_slot_and_settles`,
`lifted_recent_tile_grows_about_its_centre_and_keeps_its_hit_rect`.

## 2026-10-20 — native File and Frame menus

The menu bar now has File (Open… ⌘O, Reveal in Finder ⇧⌘R, Export ⌘E, Close
⌘W) and Frame (Copy Frame as PNG ⌘C) beside View. `open_shim.m` builds all
three once (`ab_sync_menus`); every pick queues an `open::MenuAction` that the
runner applies in `about_to_wait`, and item state is re-derived from `App` each
turn — Export is live only where the mode has an export (the timeline's cut,
the crop marquee's ProRes), the rest need a clip, Close on the empty window
quits like ⌘W. Copy Frame reads the focused clip's shown frame back from the
player's cache (`Player::frame_at` — `take_upto` leaves frames resident, so
nothing is kept app-side outside mask mode), strips the alpha and encodes on a
worker, and the runner puts the bytes on the pasteboard as `public.png`
(`ab_copy_png`); the status line says `Copied frame as PNG (W×H)` for 3 s
(`App::notify`). Test: `copy_frame_encodes_the_shown_frame_as_rgb_png`.

## 2026-10-20 — `cargo build-with-plugins`

Dropping a processor crate into the gitignored `plugins/` directory and running
`cargo build-with-plugins [cargo build flags]` now compiles it into a launcher.
Cargo resolves dependencies from manifests before anything runs (checked on
1.98.1: config `include` is stable but contributes no dependencies, `path-bases`
is still unstable, `[patch]` can only replace), so the alias runs a small
committed helper, `tools/build-with-plugins`, that discovers the crates,
generates `plugins/.launcher` — its own package and lockfile, registering each
crate's `factories()` before `abner::run` — and builds it into `target/` as
`abner-with-plugins`. A run leaves `git status` clean and the root `Cargo.lock`
untouched; the build stamp ignores untracked files, so the hash stays honest.
Plain `cargo build` is unchanged (empty registry). `build-app.sh --with-plugins`
bundles the composed launcher. Proven with a throwaway identity processor:
`--list-processors` and `--check-processor` pass, a second run is a no-op.

## 2026-10-18 — no clip number over the canvas

The old 24px number badge still sat in the top-left of the video in Sources mode
(every cell in side by side), a leftover from the 2a HUD that the rail's keycaps
and the focused inspector made redundant. The badge, its `number_badge` helper,
the per-clip `clip_color` palette (nothing else coloured by clip index) and the
`badge_flash` timer that kept it up for 1.2 s after a selection are gone; the
rail's white keycap is the only clip number. FIGMA.md's Badge and Clip palette
rows record the retirement.

## 2026-10-18 — streaming processor contract

The independent processor API now supports zero or several output frames per input,
an end-of-stream flush, output dimensions, cancellation handles and declarative
built-in presets. The generic synthetic probe drains delayed frames and checks
one-to-one output timing. Host/composer contract version is 2 (SDK 0.2).
Implementations remain outside this repository; graph UI and media rendering are
not connected yet. Existing host tests pass (107 passed, one ignored).

## 2026-10-17 — the rubber band starts from the chapter row too

`cut_band_rows` began at the picture row, so a drag from the chapter row just
under the ruler fell through to the scrub — which made the band look like it only
worked from the bottom of the lanes. The block now runs from the chapter row (when
the window is tall enough to have one) to the foot of the keyframe row. The ruler
is still the scrub.

## 2026-10-17 — ⇧-click picks a run of clips

Shift reaches `mouse_down_with_mods` from the loop's modifier state alongside ⌥
and ⌘. On a picture or sound clip, ⇧-click picks every kept clip from the newest
pick through the clicked one — whatever lies between — adds them to the set and
leaves the playhead, so a run is two clicks and Join is one key away. With nothing
picked, or on GOP picks, it is a plain click.

## 2026-10-17 — dragging a split no longer wipes the others

`Cut::move_edge` dropped a dragged split that landed on a neighbour by keeping
only the splits strictly inside the dragged split's own neighbour bounds — which
is every OTHER split gone, every drag, so trimming one of several clips joined
all the rest. It now moves or removes the dragged split by index and leaves the
others alone (`dragging_one_split_leaves_the_others_alone`).

## 2026-10-17 — Join: adjacent picked clips become one

The footer's Join button was a placeholder; it now works. With two or more clips
picked (click, ⌘-click or the rubber band), `J` or the button drops the splits
between them (`Cut::join`, one undo step) and leaves the joined clip picked.
`Cut::joinable` is the rule: every pick must be a kept piece as it stands, and
they must run back to back — an unpicked clip or a cut between any two of them
means they are not adjacent, and Join stays dead (dimmed button, a status line
on the key). GOP picks are not clips, so Join is dead in that mode too. The same
range picked on the picture and the sound row counts once.

## 2026-10-17 — generic build-time processor entry point

Expose the application as a library accepting a processor registry. The ordinary
launcher uses an empty registry. An experimental shared CPU RGB16 API and generic
headless listing/synthetic-check commands allow independently generated launchers
to validate composition before GUI/export integration. No external implementation
identities or dependencies are committed to the host. This is not yet a processor
export workflow or the full preview/scheduling API.

## 2026-10-16 — a "Sources" heading, and the rail collapses to a mini strip

The rail now carries its own 36px heading strip under the header (`RAIL_HEAD_H`):
"Sources" and the clip count on the left, anchored on the panel so they slide
out with the cards, and the sidebar toggle on its right end — it has moved out
of the header, so the mode selector starts at x=78 (14 in fullscreen) where the
toggle used to be. Collapsing no longer removes the rail: it settles to a 44px
strip (`RAIL_MINI_W`, `Workspace::mini`) with the toggle at the top and one
keycap per clip on a 40px pitch, the focused one in the orange ring; a click
on a keycap is `select`, and the mini strip is what `list`/`source_row` describe
while collapsed, so scrolling and keep-visible work unchanged. The keycaps fade
in over the sliding cards (`1 − rail_slide`), so the two states cross over
instead of popping. The canvas starts at the strip's edge in every mode,
timeline included.

## 2026-10-15 — several clips at once on the timeline

The pick is a set now (`App::cut_picks`, newest last). A plain click on a
clip still replaces it and takes the playhead; ⌘-click toggles that clip in
and out without moving the playhead (⌘ comes to `mouse_down_with_mods` from
winit's modifier state, next to ⌥). A press on a vacant part of the lanes —
the caption or keyframe rows, the sound row without a track, any clip-free
stretch of the picture row — and a drag sweeps a rubber band
(`CutDrag::Band`, an accent wash with a 1px edge): every kept clip it touches
on the rows it crosses is picked, GOPs instead in frame detail, and ⌘ keeps
the picks it started from. A press that never grows past 4px is still a click:
it lets go of the picks and seeks on release, as before. Every pick wears the
white outline; Backspace cuts the whole set as ONE undo step
(`Cut::merge_last_undo`) and the context row says "Delete selected clips". The
ruler and the clips themselves still scrub.

## 2026-10-15 — the rail's focused inspector folds from its grip

The detail panel under the source cards now carries a 14px grip strip along
its top edge (three dots, brighter under the pointer). A click folds the panel
down behind the Duplicate / Add files row over 150 ms and the card list takes
the room; the grip rides the edge down and stays, so a second click brings the
panel back. The layout keeps the inspector's full 216px content anchored at the
top and clips it to the visible part, so nothing squashes mid-slide, and the
directory row stops answering once it is out of view. `--no-detail` reaches the
folded state for captures.

## 2026-10-15 — the cut inspector drops its clip header

With the Sources rail showing the clip in timeline mode, the cut inspector's
own header (thumbnail, name, resolution · fps · duration, and the rule under
it) said the same thing twice. It is gone; the icon tabs now start 16px
under the top edge and everything below moves up with them.

## 2026-10-14 — the timeline's inspector toggle; the inspector per Figma

The right-hand sidebar toggle from the same Figma component now sits 43px in
from the header's right edge in timeline mode and slides the cut inspector
off the right edge over the same 200 ms, independently of the rail: the
panel keeps its width and overhangs the window while the canvas reclaims the
inside part. Export and the ready lamp step left to make room;
`--no-inspector` reaches the hidden state for captures.

The focused inspector follows the revised 278:609: the clip's keycap and name
as a title row on a #0f0f0f ground, the five property rows in the mono face
between two dashed hairlines, and the directory in the design's blue. (A
commit from outside this session had already moved it most of the way; this
replaces it with the design's numbers.)

## 2026-10-14 — the rail slides

The sidebar toggle now runs the design's 200 ms slide instead of snapping.
`rail_slide` eases toward `show_sources` in `tick` and keeps the loop hot
while it moves; `Workspace` carries both the width the layout grants this
frame (`rail`, which the canvas reclaims as it shrinks) and the panel's own
width (`panel`), with the list and inspector starting at `rail - panel`, so
the cards keep their size and slide off the left edge rather than squashing.
`--no-sources` still lands on the hidden state instantly for captures.

## 2026-10-14 — the rail in timeline mode; header double-clicks stay ours

Timeline mode now carries the Sources rail as the Timeline Edit frame draws
it: rail, canvas and cut inspector share the top, the transport and lanes run
the full width beneath, and clicking a card re-cuts that clip (`select`
already reopened the cut; the rail just reaches it now). The sidebar toggle
works there too. Checkboxes and Clear stay in Sources.

Double-clicking a header button or the sidebar toggle zoomed the window. With
`FullSizeContentView` the GPU view lies under the titlebar strip, and a view
that can move the window hands AppKit the strip's gestures, whatever sits
above it in the hierarchy. `ab_pin_content_view` grafts a NO for
`mouseDownCanMoveWindow` onto winit's view class; main.rs drags the window on
a bare-strip press and zooms on its own double-click detection, as before.

## 2026-10-14 — Sources rail from the Timeline Edit prototype

The source rail now follows the "Abner — Timeline Edit" Figma file's
`Main.dc.html` (278:584): the list starts 14px under the header with no
heading or count chip, each card is 157px — cover-fitted live media with a
white 24px keycap, the filename in JetBrains Mono Medium 13, then codec ·
height and fps · duration in Regular 11 — with a 2px orange ring on the
focused clip and a grey edge on the others, each with the design's 2px dark
rim between edge and picture (the ACTIVE pill is gone; the ring says it). The inspector's path line moved to the design's 190px. The
header's segmented selector takes 122:441's look (a #151515 housing, the
selected segment lifted to #ededec with dark type) and moves right to make
room for the Finder-style sidebar toggle at x=78 (278:573): it hides the rail
in every mode that has one, the state is remembered across mode switches, and
`--no-sources` reaches the hidden state for captures. The app's own
Duplicate / Add files row and the footer line, which the design does not
have, take their own strips so they no longer sit over the inspector.

The cover crop handed the renderer an origin and size where its uv slot
takes CORNERS, so landscape previews stretched and tall clips drew upside
down (the cut inspector's picture shared the bug). `cover_uv` builds the
corners once for both; a test holds the crop centred, unmirrored and in the
box's proportion.

Not built at the time: the rail inside cut mode, the right-hand
Timeline-inspector toggle the same component describes, and the 200 ms slide
(the rail and the slide landed later the same day; the right toggle has not).

## 2026-10-14 — avoid RGBA work far before a cold seek target

A cold exact seek still decodes from the preceding keyframe, but converting
every intervening frame to full-resolution RGBA made long-GOP seeks slow and
filled the cache with frames far from the requested position. The reader now
skips RGBA conversion outside a rewind window sized from the per-clip budget
(at most about one second). It verifies the first decoded frame at or after the
target so exact landing remains valid even when earlier frames were skipped.
Nearby pre-target frames remain cached for quick backward scrubbing.

On the opt-in three-player 4K software-decoded fixture with a four-second GOP,
the cold exact seek to 3.5 s took 1.10 s versus 1.56 s with full pre-target
conversion. Cached backward seeking stayed immediate; retained RGBA fell from
759 MiB to 538 MiB. A long-GOP regression checks the exact landing and nearby
backward hit. These fixture timings do not establish the speed of a user's
particular file or VideoToolbox path.

## 2026-10-14 — hide frames from superseded timeline seeks

When a timeline click or short scrub queued a newer target behind a seek still
decoding, `tick` could upload the older seek's frame just before dispatching
the new target. The playhead was already at the new position, so this looked
like two jumps from one gesture. While a newer target is queued, the app waits
for the old seek to settle without displaying its frame, then dispatches the
new target. The coalescing test checks that no intermediate frame is uploaded.

## 2026-10-14 — seek cache gap safety and AV1 fallback

Cached spans can be disjoint after seeks. Playback now takes frames only from
the span containing its current frame; if it reaches a gap, it asks the reader
to decode through that gap instead of jumping to a later cached frame. A
pending exact seek also chooses the newest frame in the span covering its
target, even when another cached span has a later frame. A regression test
covers both cases.

VideoToolbox's AV1 capability check can return true while the actual stream
fails to decode. If native hardware AV1 produces no frames, the reader reopens
the stream with the software decoder. The AV1 decode-and-seek test now passes
in that environment.

An ignored, opt-in three-player 4K benchmark uses a 256 MiB cache per clip.
On the software fallback path here, a cold exact seek to 1.5 s took 658 ms,
a cached seek back to 1.458 s took about 2 µs, and the three caches held
759.4 MiB. These figures describe this fixture and machine, not a throughput
guarantee.

## 2026-10-14 — the frame cache: exact seeks that land at once, VP9/AV1 on VideoToolbox

Clicking the seek bar and scrubbing both took seconds on long-GOP sources: every
pointer event sent an EXACT seek, which decodes from the preceding keyframe up to
the target and threw every pre-target frame away, and each new target abandoned
the previous one, so the reader restarted the GOP decode per event and never
landed. Two wrong turns first: an exact seek on release with keyframe seeks
during the drag made every click "play" a few frames (the keyframe landed before
the pointer time and the paused drain walked forward to it); then switchblade's
seekbar model — keyframe seeks only, the clock adopting the landing — which is
fast but lands up to a GOP from the frame asked for, and this is a frame-precise
tool: with keyframe snap off, frames must be seekable directly.

What landed instead, the rule being "never throw decoded data away":

- **`Player` keeps a frame cache instead of a 4-deep queue.** Every frame the
  decoder produces — the pre-target frames of an exact seek included — goes into
  a pts-keyed cache bounded by `playback.frame_cache_mb` (default 1024 per clip;
  1080p is ~8 MB a frame, 4K ~33 MB), evicting the frame farthest from the
  position. The cache IS the queue: `take_upto`/`take_next` read from it, and
  the reader, instead of parking four frames ahead, keeps decoding while there
  is budget — so the GOP on screen stays resident and the NEXT GOP is warm by
  the time the playhead reaches it. `seek` checks the cache first and, when the
  span is resident, serves the frame on the caller's thread without a word to
  the decoder. Contiguous spans (`Cache::runs`) are tracked so "the first cached
  frame at or after t" is only trusted when nothing undecoded lies between.
  Decoding that runs back into cached frames merges spans and skips the
  download/convert. Frames are `Arc<Vec<u8>>` now; the upload path and the mask
  capture share them and the pool refills from evictions.
- Pointer seeks are EXACT again, as they must be. Measured on a 1080p pair with
  4 s / 3 s GOPs: a cold jump into an undecoded GOP lands both streams on the
  requested frame in 285–470 ms (the GOP decode, every frame cached), and every
  seek inside the cached span lands in ~1.3 ms.
- `App::seek_all` coalesces: while any player is still landing a seek
  (`Video::seeking`, cleared when a frame delivers or `buffered()` turns
  non-zero, expired after `SEEK_SETTLE`), the newest target waits in
  `queued_seek` and `tick` dispatches it once everything has landed. Seek-bar
  targets snap to the frame grid (`quantize`) and a target equal to the clock
  is dropped.
- `Player` runs ONE decoder thread when the VideoToolbox device is up: frame
  threading delays output by a packet per thread after every flush, and the
  hardware does the decode anyway.
- An exact seek FORWARD of the last decoded frame inside the same GOP (same
  keyframe index entry, not at EOF) no longer seeks the demuxer or flushes: the
  reader decodes on and the cache picks the frame out.

VP9 and AV1 now go through VideoToolbox when the chip has the block (VP9 on M1+,
AV1 on M3+), asked once per codec through `src/vt_shim.c`
(`VTIsHardwareDecodeSupported`, after registering VP9's supplemental decoder).
AV1 needs the NATIVE `av1` libav decoder — the hwaccel hangs off it and
`libdav1d`, the default, is software-only — and it has no software path, so
the chip check decides which decoder opens. The first decoded frame of every
stream logs whether it came from hardware or software. New tests: in-GOP seeks
served from the cache, the cache budget holding under playback, VP9/AV1
decode-and-seek, seek coalescing.

## 2026-10-14 — positioned copies and separate restore selection

Option-drag now inserts the copy at the drop boundary: before/after the card
under the pointer, or at the end when dropped in blank space below the cards.
Clicking a removed timeline region now selects it for restoration independently
of explicit in/out marks. Previously that click silently assigned both marks,
which made the colored handles appear when clicking dashed blank areas. The
selected removed region is outlined and X restores it without changing user marks.

## 2026-10-14 — selection deletion and Option-drag copies

Backspace in Sources now closes all checked clips, falling back to the focused
clip when none are checked. Survivors retain their playback time and focus when
possible. Option-dragging a source within the pane inserts an independent linked
copy immediately after it on release. A click without movement or a cancelled
drag creates no copy; unrelated checked sources are not duplicated.

## 2026-10-14 — Backspace closes a source

In Sources, Backspace closes the focused clip through the existing close path,
keeping survivors synced and returning to the launch window after the last clip.
Backspace on the empty window does nothing. Timeline deletion and Mask/Crop speed
reset retain their existing behavior.

## 2026-10-14 — clip preview toggle

The movie icon beside the video lane now toggles the leading clip previews.
Previews start visible; hiding them also stops their hover playback. The icon
dims when hidden and its tooltip names the next action. The setting lasts for
the current app session and leaves frame-detail cards and chapter thumbnails alone.

## 2026-10-14 — re-encode tint follows the clip

Purple re-encode regions now tint the full-height clip background, with square
internal GOP boundaries and rounded corners only at the clip's own ends. The
stripe pattern follows the original clip, and frame markers stay above the tint.
Encode buttons retain their shared drawing/hit geometry; the close-zoom encoding
rail is unchanged.

## 2026-10-14 — split-guide video preview

While the split guide is visible, the canvas displays its exact source frame using
a separate native-resolution decoder. Moving the guide reuses that decoder and
replaces pending seeks; the master clock and playback state remain untouched.
Leaving the guide or disabling the tool restores the normal playhead frame.

## 2026-10-14 — hover playhead preview

Hovering a scrubbable part of the timeline shows a translucent playhead pin and
line at the click target. Preview and scrub share the same time calculation,
including frame-card snapping. It hides everywhere while the split tool is on,
and during drags and over trim grips, removed clips and controls.

## 2026-10-14 — frame-marker height hierarchy

Zoomed timeline ticks now share an inset bottom baseline: B frames are short,
P and I frames progressively taller, and keyframes tallest, following the original
design's height rhythm. Existing frame colors and closer-zoom cards are preserved.

## 2026-10-12 — native View menu

The macOS menu bar now lists Sources, Timeline, Mask and Crop under View.
Selections use the header's existing mode transitions; a checkmark follows the
actual workspace, including toolbar and keyboard changes. Mode commands are
disabled on the empty launch screen. AppKit queues actions into the event loop
instead of mutating the player from a native callback.

## 2026-10-12 — clean background beneath frame markers

The video poster and diagonal clip fill disappear at the same visible-frame
threshold that reveals individual frame markers, rather than waiting for frame
cards. Zooming back out restores the clip treatment. Audio is unchanged.

## 2026-10-12 — Figma SVG frame icons and card fidelity

Replaced the hand-drawn frame symbols with the original Figma SVG card variants,
bundled and rendered locally. Frame labels and numbers now use JetBrains Mono
Medium with the design's tracking and icon spacing. Cards fit their image area
to the source aspect ratio, removing extra internal padding without stretching
or cropping the picture. Narrow cards retain readable type and omit the number.

## 2026-10-12 — GOP thumbnail inspection

Implemented amended Figma board 258:496: bright frame cards with the new diamond
icon language, actual per-frame previews, and Decoded / Changes controls. Changes
whitens unchanged pixels relative to the previous decoded frame; keys stay whole.
Preview jobs and atlas storage are bounded, and thumbnails retain source aspect.

Zoom stops at 160 pixels per average frame. At thumbnail detail, selecting video
selects its GOP, shows frame counts, and makes Backspace remove only that GOP.
Wider views keep clip selection. Regression coverage checks real decoded pixels,
change masking, zoom limits, GOP deletion/undo and compact layout.

## 2026-10-12 — remove the re-encoding visibility switch

Removed the toolbar switch and R binding after design review. Purple pending
regions and Encode controls remain available, including the separate strip at
close zoom. Frame cells, colors and the green keyframe-snap state are retained.
Lossless/lossy mode controls are deferred to a future design.

## 2026-10-12 — outlined frame cells and toolbar toggle states

Matched the revised Figma palette and frame-cell treatment: green keys, yellow I,
magenta P and cyan B; close zoom reveals outlined cells and type labels, then
source frame numbers. Actual timestamp intervals set cell widths, including VFR,
and partial cells at the viewport edge stay visible. The clip poster gives way
to frame cells at close zoom.

Snap now shows a green selected state. The RE-ENCODING OFF/ON switch and R key
show/hide pending regions and Encode controls without changing edits or jobs.
At close zoom, the purple encoding strip sits below the video cells. Narrow
windows move Encode all to the header so the switch and clock remain usable.

## 2026-10-12 — frame-aware split encoding and natural pinch zoom

Fully analysed I/P-only GOPs now copy the prefix before the first split and encode
the suffix through the next keyframe, adding keys at every split in that suffix.
GOPs containing B-frames, unknown types or incomplete analysis still encode whole.
Purple regions and Encode buttons use the same planned suffix. The worker verifies
the source frame types again before copying a partial GOP and retains frame timing,
audio and full-decode checks before publishing the working source.

Regression coverage includes multiple splits, incomplete metadata, B-frame rejection,
constant/variable frame rates, identical copied picture slices and unchanged audio.
Timeline pinch now matches the video canvas: spread fingers to zoom in, close them
to zoom out, preserving the source time under the pointer.

## 2026-10-12 — colored frame detail at close zoom

Timeline video clips now show tall amber keyframe markers, gray non-key I frames,
blue P frames and shorter mint B frames, matching Figma Frame marker 233:411.
Ticks appear at 10px per frame, I/P/B labels at 32px, and zero-based source frame
numbers at 80px. Zoom reaches 112px per frame. The compact track height and single
clip poster remain; this does not introduce a per-frame filmstrip.

A separate cancellable ffprobe worker streams decoded picture types and key flags
without delaying the packet index or editing. Unknown types remain neutral until
analysis arrives. Working-source replacement cancels the old reader and clears its
metadata. Markers use source presentation timestamps, including variable rates;
purple encoding overlays remain above the markers.

## 2026-10-12 — working split-GOP encoding and frame markers

The renderer conservatively processes the whole affected GOP, including the leading
piece; minimizing that span requires frame-dependency analysis.
Purple hatched regions identify GOPs crossed by kept clip boundaries, independently
of the snap toggle. Each visible region has Encode; the transport has Encode all.
Jobs run off the UI thread, deduplicate boundaries in the same GOP, and reject
concurrent submissions. A cancelled or failed job leaves the source unchanged.
Completed jobs publish a uniquely named `.encoded-*.mp4` beside the original and
switch the active source/player to it without moving the timeline. Originals stay
intact. Subsequent edits, undo and export use the working file's rescanned keys.

The initial smart-render backend supports zero-based 8-bit H.264 4:2:0 sources,
including B-frames and variable frame rates. It copies untouched GOPs, encodes
requested GOPs with closed IDRs at edit boundaries, and copies audio/subtitles
separately. Other codecs report an error; regular frame export remains available.
Before publishing, it verifies frame count, every presentation timestamp, dimensions,
keyframe placement and decoding. Intermediate files are removed on failure/cancel.
The working file is persistent; this is not a destructive overwrite of the original.

Actual frame timestamps drive frame snapping and video-lane markers. Markers appear
only when neighbours are at least 10 logical pixels apart; lookup is limited to the
visible range. Pending-GOP lookup follows edit boundaries instead of scanning the
entire source on every redraw. The export readiness label now follows actual edits.

Validated selective frame changes, identical untouched frames/audio, B-frame and
VFR timing, cancellation cleanup, pending-region undo and the real button/worker/
player replacement path. Targeted native capture verifies purple regions, inline
Encode buttons, toolbar spacing and frame markers. The UI inspection connector
stalled; the repository's targeted window-capture path completed the visual check.

## 2026-10-12 — toggleable split tool and re-encode design proposal

The Split toolbar button now toggles an armed tool. Its circular split marker
and dashed line preview the exact click target: nearest keyframe with snapping,
or the next nominal frame boundary without it. Clicking splits without moving
the playhead; the tool stays armed, and Escape or the button turns it off.
The existing S shortcut still splits directly. Added preview/click, snapping,
repeat-use and Escape regression coverage; all 72 tests pass.

Figma proposal 223:382 in the Timeline Edit file shows purple hatched re-encode
regions with per-region Encode buttons. This is a design proposal for in-place
GOP processing, not an implemented smart-render pipeline; current frame-mode
export still re-encodes the whole output.

## 2026-10-11 — stable clip presses and pointer seeks

Timeline mouse-down keeps the clip hover lift and thumbnail decoder active
through scrubbing instead of fading/restoring and restarting them on release.
Pointer seeks keep their requested clock position; only discrete seeks and
frame steps adopt the first decoded frame timestamp, once. Repeated pointer
positions no longer reissue timeline seeks. Regression coverage checks held
hover, thumbnail continuity, and a stable playhead across real decoder delivery.

## 2026-10-11 — inspector typography, Info tab, and GOP details

Matched the right inspector to Figma's SF Pro labels and section headings,
JetBrains Mono values, 22.3px rows and 16px section gaps. Tabs now read
Chapters, Subtitles, Segments, Info, with a circled info icon and hollow
keyframe diamonds. Info scrolls independently inside its fixed header/footer.
The old Count was the file's total keyframes; it is now labeled Keyframes.
The current GOP reports its index, encoded packet/frame count, duration and
video payload size in B/KiB/MiB, alongside median and longest GOP durations.
Packet counts are explicitly qualified, and sizes exclude audio/container overhead.

## 2026-10-11 — reference-video summary typography and spacing

Matched Figma 109:379 with bundled JetBrains Mono Regular at 12px/10px,
a 3px white thumbnail border, and 14px below the preview before the divider.
Short windows keep the same summary spacing rather than collapsing the gap.

## 2026-10-11 — inset selection outlines and hollow keyframe icons

Selected video and audio clips now draw their 2px white border inside the
original rounded shape, over clip contents, so the gutter cannot cut off an
outward stroke. Previous/next keyframe buttons use hollow diamonds and chevrons.

## 2026-10-11 — thumbnail joins and right-aligned transport clock

Timeline posters round only their left corners, with a square join to the clip
and a faint permanent white border instead of a hover outline. Other thumbnail
surfaces retain their rounded cards. Delete now uses an X, and the timer plus
its controls and divider move together beside the right-hand zoom controls.

## 2026-10-11 — rounded clip trim highlights

Trim highlights now use clipped slices of the clip's rounded silhouette instead
of square strips that overpainted its corners. Both video and audio ends keep
the Figma 7px radius and use the design's inset, slimmer paired grip lines.

## 2026-10-11 — text-only mode-selector hover

Hover now turns the mode label white without adding a background fill.
Only the selected mode retains the gray button fill, across all workspaces.

## 2026-10-11 — latest filled mode selector

Synced Figma 122:441 again: 385×26 dark filled housing, 2px padding, 4px gaps,
equal-width buttons, borderless gray selection and uppercase 11px JetBrains
Mono Medium. Bundled the official font and OFL license so all installations
use the same face. The shared component applies the update to every mode.

## 2026-10-11 — one shared Figma mode-selector component

Applied the updated Figma container 122:441: transparent housing with a 2px
neutral outline, gray selected fill, and SF Pro Display Medium 12px labels.
ModeSelector owns drawing and control geometry in every workspace; Timeline
no longer relocates the selector. The installed Display Medium face is preferred,
with system SF Pro at medium/display optical size as the fallback. Other interface
labels retain SF Compact Rounded. Mode-switch tests guard geometry consistency.

## 2026-10-11 — interface typography and crisp glyph placement

Verified the newer Figma label (122:444) uses SF Compact Rounded Regular at
12px. Interface labels now use that macOS font at weight 400 with em-based
sizing; the main timecode and explicitly authored mono runs retain their font.
Glyph quads align to physical pixels, avoiding a second fractional filtering
pass over rasterized coverage. Atlas keys include the face and exact raster
size, so adjacent fractional sizes cannot accidentally reuse one bitmap.

## 2026-10-10 — neutral title-bar mode selector

All four workspace modes now share the reference's dark rounded housing,
equal-width buttons, gray selected fill and border, and neutral title-case labels.
Drawing and pointer hit testing use the same inset button geometry.

## 2026-10-10 — subtitle and segment inspector tabs

Expanded the inspector selector to Chapters, Streams, Subtitles and Segments.
The new tabs show timed text cues and kept/cut ranges, with active-row highlighting
and click-to-seek. Long lists follow the playhead, like the chapter list.

## 2026-10-10 — inspector outline icons

Updated the inspector to the newer notched chapter flag, divided filmstrip,
slim list and rounded grid icons. Selected tabs and toggles have a subtle blue
outline, and the add button precedes the view toggle as in the reference.

## 2026-10-10 — full-height timeline posters

The leading video-clip area now displays its thumbnail at full track height,
under the trim grips, instead of an inset card. Short clips keep a cropped
poster rather than losing it; existing hover playback remains available.

## 2026-10-10 — timeline track-control gutter

Matched the reference's darker 49px gutter, subtle divider and muted outline
icons: bookmark, filmstrip, speaker with sound waves, and boxed A. Removed the
extra keyframe-row icon. Media clipping and track interactions are unchanged.

## 2026-10-10 — compact timeline track spacing

Applied the compact Figma track offsets: ruler at 2px, chapters at 20px, video
at 48px, audio at 108px, subtitles at 156px and keyframes at 180px. The timeline
is now 198px high (previously 222px), reclaiming space for the preview. Short
windows use the same tighter ruler gap in a 126px timeline. Drawing and hit
testing continue to share the lane geometry.

## 2026-10-10 — one split button, replacing scissors

Removed the duplicate scissors button. The outward-arrow split icon is now the
only split control and also marks the timeline razor. S keeps its existing
pointer-aware split behavior; clicking the button splits at the playhead.
Closed the toolbar gap and moved the time display left with the five-tool group.

## 2026-10-10 — keep selection outlines behind the track gutter

Kept the selected clip outline inside the timeline's content clipping region.
Panning a selected video or audio piece past the left edge now leaves the track
labels unobscured while retaining the outline above and below the clip.

## 2026-10-10 — split icon reference

Matched the split-at-playhead icon to the supplied reference: sharp outward
triangles and three separated center dashes. Its split behavior is unchanged.

## 2026-10-10 — delete picked timeline clips and refine toolbar icons

Backspace deletes the picked video/audio timeline piece through the existing cut
model, with undo; the trash button also acts on the picked piece. Updated in/out
to open arrowheads, keyframe navigation to filled diamonds with chevrons, and the
trash icon to a tapered outline, matching the supplied references.

## 2026-10-10 — current Figma transport layout

Matched Transport Toolbar 73:111: playback, six unboxed edit tools, then the
larger TIME/FRAMES display, with the design's spacing and dividers. Removed the
extra snap lamp and matched the outlined snap diamond. Zoom stays right-aligned
and hides at compact widths. Existing actions, shortcuts and hover labels remain.

## 2026-10-09 — consistent unselected chapter flags

Timeline chapters before and after the playhead now share the solid grey flag
and a 3px stem reaching the video track, matching the supplied reference.
The current chapter retains its amber treatment.

## 2026-10-09 — simpler keyframe snap icon

Replaced the magnet with a keyframe diamond centered on a vertical snap line in
both the Rust toolbar and Figma. The existing K shortcut and snap behavior remain.

## 2026-10-09 — split-at-playhead toolbar button

Added the supplied outward-arrow/dashed-playhead icon beside the scissors in the
Timeline toolbar. It splits at the current playhead using the existing snap and
undo behavior. The scissors and S shortcut retain pointer-position splitting.

## 2026-10-09 — transport matched to the supplied reference crop

The reference shows five playback controls (keyframe, frame, play, frame,
keyframe), a separator, TIME/FRAMES, another separator, and five tight edit
buttons. The transport now uses that same order and spacing at every window
width. Chapter navigation stays in the inspector; the toolbar no longer shows
chapter buttons. Play/pause uses black marks on blue; split and snap now draw
scissors and an outlined magnet to match the reference. Drawing and hit testing
share the control rectangles.

## 2026-10-09 — Timeline transport styling

Matched the selected Figma `transport/toolbar` frame at 1440px: black 50px ground,
more widely spaced playback controls, labeled time and frame readouts, and edit
tools shifted right. The shared control rectangles still drive both drawing and
hit testing. Narrow windows keep the compact arrangement, including chapter
navigation. The existing geometric icons and snap/zoom controls remain live.

Follow-up: the first pass only displayed the new playback treatment at 1400
logical pixels, so a normal half-screen window still looked unchanged. The
compact transport now uses the Figma's unboxed playback icons and labeled
timecode too. Below 900px it hides the zoom strip (wheel zoom still works),
leaving the edit tools room without overlap.

## 2026-10-08 — updated Timeline Edit page

Implemented the updated Figma Main 12:2 layout: compact centered Timeline header,
wide Export button, black five-button transport, TIME/FRAMES readout, outlined
editing controls, and the darker track ground. The preview uses the board's inset
proportions, with stacked keyframe/current-chapter tags. The inspector now begins
with a live source thumbnail, filename and metadata above Chapters/Streams; list,
grid and add controls share their drawing and input geometry. Chapter rows remain
paged clear of the footer rather than reproducing the mock's footer overlap.

Backtick switches time/frame display without moving the playhead; `{` / `}` keep
chapter navigation available after its toolbar buttons were removed in the design.
Undo remains Cmd-Z / U. `--cut --timeline-frames` exposes the frame readout for
captures. Sources/Crop/Mask keep their existing header style. The new Timeline
colors are mirrored as documented Figma variables. Build and all 68 tests pass,
including inspector navigation, linked selection behavior and the display toggle.
Final native screenshot verification is pending: macOS was locked during review.

## 2026-10-08 — Sources preview cards and header input routing

Matched Figma's Sources preview cards (81:95): full-width live previews, number
and ACTIVE badges, filenames and metadata underneath, and a source-count chip.
Cards are 184px tall with 12px gaps in a 280px rail; compact windows stack metadata.
Batch checkboxes appear on hover or when checked. Linked duplicates retain shared
file labels, and Duplicate/Add files move to the rail footer. The inspector returns
at 800px high. Existing duplication and multi-select behavior is preserved.

A native input overlay routes the exact painted header control regions to winit,
preventing AppKit's transparent titlebar from consuming button clicks as window
zoom/drag gestures. Empty header space and traffic lights retain native handling.
Build and all 68 tests pass. Live window checks confirmed mode-button single and
double clicks keep window size, while empty-header double clicks zoom and restore.
The Sources layout was visually checked at 1280×800 and in the zoomed window.

## 2026-10-08 — native titlebar double-click

The transparent full-size content view receives empty-header clicks as client
input. Runner now recognizes double-clicks using the macOS interval and calls
AppKit's zoom/restore action (or minimize/no action according to the system
preference). Tab housing, header actions, hidden controls and fullscreen are
excluded. Moving away, dragging or losing focus cancels the pending click.
Build and all 67 tests pass, including header hit regions and gesture timing.

## 2026-10-08 — Sources cards and linked duplicates

Implemented the Figma processing proposal's source rail: live rounded thumbnails,
readable metadata, item/file counts, linked-copy labels and separate viewed/checked
states. Cards keep their geometry for drawing, clicking and scrolling; resizing
keeps the viewed card visible. The 320px rail narrows at 900px; the lower inspector
now yields below 1000px high so normal windows fit three source cards.

Duplicate / Cmd-D duplicates checked items (or the viewed item) without copying
media on disk. Copies have independent decoder/mask state; paused and playing
insertion preserve master time and re-deliver shifted texture slots. X toggles the
viewed checkbox, Cmd-A selects/clears all and Clear resets batch scope. Add files /
Cmd-O uses a non-modal native multi-file picker through the Open With queue.
`--duplicate` exposes the state for visual review. Processor integration and batch processing remain
Figma proposals. All 65 tests pass, including new selection, resize, paused/batch
and playing duplicate-sync coverage. Targeted window captures verified the Sources
rail at 1440×900 and 720×480; the compact view keeps the viewed copy visible.

## 2026-10-08 — updated shared header alignment

Refreshed Figma Header `12:5`: the mode selector is now left aligned at x=85
(x=14 in fullscreen), 356px wide, with Sources / Timeline / Crop / Mask labels.
All four modes share the 44px header, outlined housing and blue active button,
so switching modes keeps the selector in place. Timeline retains its existing
Undo/Export controls and status. Drawing and hit testing use the same controls.

## 2026-10-08 — Timeline Edit header

Implemented Figma Timeline Edit header `12:5`: a 44px #050506 bar,
31px outlined tab housing, blue TIMELINE selection, green stream-copy status, and
right-aligned Undo (with ⌘Z keycap) / Export controls at the board's sizes.
The clip filename leaves the header; it remains in the native window title.
The timeline canvas and inspector start below the new header. The status yields
below 1000px so the tabs and actions fit at 720px; native traffic lights retain
100px clearance (14px in fullscreen). T / Escape still return to Sources.
The header keeps Abner’s SOURCES, TIMELINE, CROP and MASK modes, wired to
their existing actions. The existing mono text renderer is retained.
Undo/export keep their existing availability and actions. All 62 tests pass;
window captures verified the header at 1440×800 and 720×480. The existing
scrub-toolbar overlap at 720px is outside this header change.

## 2026-10-07 — the scrub panel brought level with the Figma board

Implemented from the Figma file "Abner — Timeline Edit", node 25-24 (the toolbar and
media timeline), against the build of 2026-10-05. The geometry was already the board's;
this is the detail pass:

- **Grounds**: the toolbar is `CUT_BAR` (#100f0e) and the lanes `CUT_TL` (#1a1a18), the
  board's two surfaces. The tool buttons carry the board's 1px #232323 border at an 8px
  radius; the zoom −/+ are its magnifiers (`Icon::ZoomOut`/`ZoomIn`, the handle a stair
  of squares — no diagonal primitive). The snap lamp is #20c45f at 42% with a faint halo.
- **Chapters** have three states: passed (a #393a3a flag, 2px pole down to the clips),
  current (amber, a short pole), still to come (a faint flag over a 6px hairline). The
  pole no longer runs up past the flag.
- **Clips**: the sound row is 39px (was 52) and a sound clip is the board's vertical
  gradient (#112a42 → #0c1d2f, `fade_down`) under its blue border; waveform peaks scale
  to the row with a 6px floor. Each end of a clip has the 8px trim glow and the grips
  inside it (38px on picture, 27 on sound). An idle thumbnail keeps a 16% white border
  at a 5px radius. Cues are #c1a9ee.
- **Marks**: in is a 5px bar with a foot at the top and the bottom; out keeps its tab. The
  snapped keyframes stand tall at 1px. The razor's disc sits 4px higher. The playhead's
  pin is the board's 11×13 tab with three dark grooves, and its timecode is a WHITE chip
  with black type centred under the line on the keyframe row, not a dark one beside it
  on the ruler.
- **Dark type on light chips** (flag numbers, the timecode chip, the lit tool buttons)
  read brown/grey: glyph coverage blends in linear light, so a thin black stroke's
  edges over amber came back far too bright. Shader mode 6 now lifts a dark glyph's
  coverage by the same `1 − (1 − a)^2.2` the launch overlays use (faded in below ~0.3
  luminance, so light type on dark ground is untouched), and the flag numbers are
  drawn twice half a pixel apart to stand in for the board's Bold weight.
- Not taken from the board: it draws only the play disc before the clock, where the
  toolbar keeps the chapter / keyframe / frame skips added since (they get the same
  border); the gutter icons are white as drawn there, but built from rects as before.

## 2026-10-06 — a lone file opens on the timeline

Launch with one file, drop one on an empty window, or open one from Finder / recents, and
Abner opens in TIMELINE mode; two or more files stay in SOURCES (the compare view).
`App::set_cut_default(true)` (main.rs) turns it on and `settle_cut_default` runs at launch
and after every drop (replacing with one file counts); `--mask` and `--crop` still take
their own tool, and tests leave the flag off so Sources stays what they exercise. A file
with no duration stays in Sources (the timeline needs one).

## 2026-10-06 — toolbar tabs renamed and reordered

`INPUT` → `SOURCES`, `CUT` → `TIMELINE`, shown as SOURCES · TIMELINE · CROP · MASK (the
status line's mode word follows). Only the labels and their order moved: `Action::Tool`
indices are unchanged (0 sources, 1 mask, 2 crop, 3 timeline), so nothing keyed on them
did. The code still says "cut mode" and "input mode" internally.

## 2026-10-06 — Cut mode: `+` adds a chapter, and the export writes them

A `+` beside the list / thumbnails toggle starts a chapter at the playhead ("Chapter N",
refused within half a second of an existing one). The export now carries chapters:
`cut::output_chapters` moves each by what was cut before it and drops those whose start
is inside a cut, and an ffmetadata input (`-map_chapters 1`, `-map_metadata 0` so the
file's own tags survive) writes them for both the stream-copy and the re-encode paths.
Adding a chapter alone is enough to export. No rename or delete yet, and no undo for them.

## 2026-10-06 — Cut mode: U undoes, the wheel zooms the track, a backgrounded app idles

`U` is undo as well as ⌘Z. Over the timeline, scrolling up zooms in and down zooms out
about the pointer (exponential, `cut.zoom`), a sideways swipe pans, pinch still zooms.

Cmd-tabbing back to a PLAYING clip was slow while a paused one was instant. The
difference is the loop: playing runs the Poll cadence, presenting 4K frames as fast as the
display allows, and the OS's activation work waits behind it. A backgrounded window
(`Focused(false)`) now schedules like an occluded one — idle ticks, no Poll — and its
clock is held (`dt = 0`), so playback pauses where it was instead of running on unseen;
focusing again restarts the clock and redraws at once. Not measured: this was found by
reading the loop, not by profiling, because the capture tooling here sees a black screen.

## 2026-10-06 — cut mode: the chosen inspector, a thinner playhead

The right-hand panel is the "Cut inspector (chosen)" board: the Selection block is gone
(the context row and the timeline's in/out ghosts already say it), and Segments became
chapters. Two icon tabs on top — chapters and streams. **Chapters**: a chip strip of the
stream facts (`H.264 · 2160p · 23.976 · AAC 2ch · SRT`), a count, a list / thumbnails
toggle, and one row (or card) per chapter, the one under the playhead in the highlight
yellow with a dot for whether it lands on a keyframe (green) or not (coral); a click seeks
there. **Streams**: video, audio, subtitle and keyframe sections (count, median and
longest GOP). The footer carries the result (`01:41:42  −6:30  0 re-enc`), or the file's
duration, size and container on the Streams tab. The snapping warning stays, as a coral
note above the footer: it is information the design's panel had no room for.

The facts come from one more `ffprobe -show_format -show_streams` in the scan worker
(`cut::parse_facts`, unit-tested on a JSON sample), so entering the mode still never
blocks. A removed clip is now selected by clicking its ghost on the timeline (X restores
it) — that used to be a Segments row.

The playhead is 1px (was 2) with a shorter pin (9px tab + 7px point, was 14 + 10) and a
softer glow, as the board's last edit has it.

Not built: the thumbnails view draws the film ground, not frames (nothing extracts a frame
per chapter yet); no `+` to add a chapter (the model reads chapters from the file and the
export does not write them).

## 2026-10-05 — cut mode's scrub panel rebuilt to the board's variation A

The Cut board changed after it was first built: the transport row and the six
labelled lanes gave way to one scrub panel, "clips on tracks" (variation A of the new
board 1b). Rebuilt to it; the model, the export, the header and the inspector stand.

- **Toolbar** (50px): play, timecode, then icon buttons — set in (blue), set out
  (red), split, cut selection, snap to keyframes — a snap lamp and a zoom slider
  (log scale between "whole clip" and 600 px/s; − / + step it). The buttons carry no
  words, so the hovered one names itself and its key.
- **Rows** (222px, 56px icon gutter): a time ruler, numbered chapter flags, video and
  audio as one rounded CLIP per kept piece with a grip at each end, a dashed ghost
  per cut, subtitle cues as thin bars, keyframe ticks (the two the selection snapped
  to stand tall). Short windows drop the chapter and audio rows. The overview lane,
  the legend and the long-GOP bracket are gone with the old board.
- **Grips work**: dragging a clip's edge resizes the cut beside it, slides a split, or
  trims a new cut in from the clip's own start/end — nearest keyframe, one undo step
  per drag, never across a neighbour (`Cut::move_edge`). The canvas follows the edge.
- **Razor**: over the clips the pointer shows where `S` will split (snapped), and `S`
  splits there; elsewhere it still splits at the playhead.
- In/out are a blue and a red bar with a tab; the playhead is white with a pin and a
  timecode chip. The pin's point is `Item::TriangleDown` (shader mode 9, `p1 = 2`).
- Icons are built from rects and triangles (`draw_icon`) — the renderer has no paths.
  Chapter titles and cue text, which the board no longer prints, show on hover.

## 2026-10-03 — cut mode (the Timeline Edit design's "Cut" board)

`T` (or the new CUT tab, or `--cut [in,out[,in,out…]]`) puts the focused clip on a
timeline: the Claude Design canvas "Abner Timeline Edit", board 1. Same shell as
Compare with the source rail traded for a 300px inspector on the right (Selection,
Segments, Result) and a lanes panel under the transport (rebuilt 2026-10-05, above).

`src/cut.rs` is the model: removed ranges over SOURCE time (nothing shifts), splits,
an undo stack, and the snap. `I`/`O` set in/out; with the default keyframe snap the
in point moves BACK and the out point FORWARD to keyframes, so every kept range starts
on one and `E` exports `<name>.cut.<ext>` as a stream copy (concat demuxer,
`inpoint`/`outpoint`). `K` switches to frame snap, which re-encodes (select filters,
H.264 CRF 16 + AAC) and says so in the header. `X` cuts the selection (or restores
it when it names an existing cut — click a segment row to select one), `S` splits,
⌘Z undoes, ← → step a frame, ⇧← ⇧→ a keyframe. Playback jumps over cuts.

Keyframes and chapters come from `ffprobe` (packet flags — nothing decoded), the
waveform from a streaming `ffmpeg` decode to 20 peaks/s, subtitles from the first
text stream as SRT; each on its own worker, drained in `tick`.

Departures from the board, on purpose: the warning reads "snapping also cuts N s you
meant to keep" (the board's "keeps … you meant to cut" has it backwards for an out
point that snaps forward); the Keyframes/Subtitles/Chapters tabs are not built, so
they are not drawn; the video lane has no thumbnails and there is no scene detection
(so no "detected scene" marker); cut rows are dimmed and tagged, not struck through
(the renderer has no strike-through and text is never measured app-side). The design's
translucent whites are baked to opaque colours over their known ground (`mix`) —
blending here is linear.

Also fixed: `launch_frame`'s logo-only `FrameDesc` was missing `thumbs` (the tree did
not compile at 9bb5b61).

## 2026-09-30 — recent files on the launch window

The Splash floor carries the last four clips opened, as the Design canvas "abner —
Splash, recent files" draws them: 132×74 rounded (8px) 16:9 thumbnails 64px apart,
a white hairline bevel lit from the top, the container (from the extension) and
`HH:MM:SS` duration on corner chips, `W×H` and fps underneath, under a `RECENT` /
`⌘1–n` header. Click or ⌘1–4 opens a tile through the drop path (so it is recorded
again and moves to the front); with clips up ⌘-digit stays the bare digit. Hover
turns the bevel brand blue and shows a pointer.

`src/recent.rs`: `~/.config/abner/recent`, one absolute (not canonical — no disk
access, no `/tmp` vs `/private/tmp` doubles) path per line, 12 kept, written
atomically by the RUNNER on every load (CLI or drop), never by `App`, so tests can't
touch it. No cache, per the project rule: each launch window re-probes up to 8
candidates and pulls one 320×180 cover-cropped frame at 10% in with an `ffmpeg` child
per file, on worker threads under the probe's deadline; a missing or unreadable file
drops out and the next candidate fills its place, pending tiles hold their slot as
an empty well. Thumbnails live in one 1280×180 atlas bound at slot 8 of every group
(keyless, like the plate), drawn by shader mode 14 with mode 0's rounded-box SDF;
`App` tracks which path each cell holds, so a cell uploads only when it changes.
Only the plate layout gets the row (it needs the floor between horizon and foot).

## 2026-09-28 — config file

`abner.default.toml` (compiled in) holds every setting; the first of `--config`,
`./abner.toml`, `~/.config/abner/abner.toml`, `~/.config/abner.toml` overlays it
by deep table merge. Strict: unknown keys, bad types and out-of-range values refuse
startup with the file and dotted key. Covers window size, starting view, start
paused, seek step, delta gain, blend, checker size and brush size (`src/config.rs`).

## 2026-09-28 — native comparison and editing workspace

Implemented the approved Superdesign workspace in the native renderer: left-aligned
Compare/Mask/Crop tools, colored numbered source rows with metadata, focused
inspector, neutral comparison controls, charcoal canvas, persistent transport and
compact status footer. Replaced the giant letter and overlay panels. All controls
use the existing comparison, brush, crop and export actions; `C` opens crop directly.

Drawing and pointer routing share the workspace geometry. Pan/zoom, frame-locked
comparison, painting and crop exports retain a single image transform; GPU scissors
keep zoomed images and mask overlays inside each canvas cell. Text truncation uses
actual font advances. Responsive layout narrows the source rail below 900px and
hides the inspector below 600px high; `Tab` gives the image the full window.

Validation: all 30 tests pass, including workspace input routing, clip scrolling,
side-by-side zoom anchoring, text fitting, GPU scissor bounds, sync and crop exports.
The native comparison workspace was checked with a targeted window capture.

## 2026-09-28 — `E` exports the crop as ProRes

With the marquee up, `E` re-encodes the focused clip — every frame, audio as PCM —
cut to the marquee, as ProRes 422 Proxy beside the source: `clip.mp4` →
`clip.crop.mov` (ProRes lives in QuickTime, so `.mov` whatever the source was).
It shells out to `ffmpeg` on a worker (`mask::export_prores`) rather than going
through the in-process decoder: it's an offline transcode, and ffmpeg's autorotate
puts the crop filter in the same display-pixel space as the marquee. Written to a
temporary and renamed on success, like the PNGs. The rectangle is the same one `S`
cuts, floored to even sides (`mask::even_rect`) because 4:2:2 needs whole chroma
pairs; the origin doesn't move. Progress/result ride the status line through their
own receiver (`crop_export`), so a PNG save never queues behind a long encode.

## 2026-09-27 — skip the splash for command-line launches

Any arguments disable the animated launch splash and skip probing its video asset.
Video paths go straight to playback; `--no-video-splash` alone opens a static,
centered logo without the plate, reflection, status lamp, or footer. Drag-and-drop
still loads clips, and closing the last clip returns to that same logo-only window.
Launching without arguments keeps the existing animated splash.

## 2026-09-23 — the launch window becomes the Splash surface

The launch window now stands on the brand's grid-floor plate instead of a flat
clear: `assets/banner/background-02.png` baked in beside the wordmark (a bare
binary still has no resource directory), cover-fitted and slid until its lit
horizon sits at 57.8% of the window, with the mark standing on that line and its
reflection running out across the floor. This is the design system's `Splash`
surface (Abner > Components > Splash); the geometry notes there and the constants
in `app.rs` are the same numbers.

The horizon is MEASURED, not assumed: `decode_plate` takes the plate's brightest
row and hands `App` its v, the same rule the wordmark's ink box and the glyph
metrics already follow — a different render in the slot moves the layout with it,
and `launch_frame` reads back where the cover fit actually left the line rather
than trusting the fraction it asked for (the clamp that stops the fit opening a
gap can move it).

Three renderer modes, all keyless like the wordmark (the plate is bound at slot 7
of every group): **10** draws the plate, **11** projects the mark onto the floor,
**12** is its contact shadow. Mode 11 inverts a pinhole projection of a plane
hinged at the horizon and tilted 72° — a screen row becomes a distance along the
ground, which is the same hyperbola that makes the grid converge. A straight
vertical flip is a mirror on glass; this is light on a floor. It samples an
explicit LOD (non-uniform control flow forbids derivatives there, and the
softening toward the viewer is wanted anyway), fades in from the horizon as well
as out toward the viewer, and breaks into bands at the plate's own 3px pitch.

Two shipped mistakes, both found in a window capture and worth keeping written
down: at full strength the reflection's first row is barely foreshortened, so it
landed as a second copy of the tagline directly under the real one (hence the
fade-IN); and a contact shadow dropped a twentieth of the mark's height does the
same thing, because the tagline's shadow clears the tagline. The drop is now
1.4%, and the shadow is the one place the brand book allows the lockup a shadow —
the plate's lit horizon runs straight behind the wordmark and leaves the metal
nothing to sit against.

`RectItem` gained `fade_down`, the mirror of `fade_up`: the plate needs a ground
under the traffic lights as well as one under its message. Under 900×520 the
window falls back to the bare mark on the flat clear — below that the vanishing
point leaves the frame and the horizon stops reading, which is the Splash card's
own rule. The message, the drag-hover accent swap and the launch window's alpha
are unchanged; the plate is drawn AT that alpha, so the desktop still shows
faintly through.

## 2026-09-20 — 19. per-video mask painting and grayscale export

M pauses and opens a mask over the focused video, temporarily showing it full-window.
A native-resolution binary raster supplies one 50%-alpha red/blue overlay: painted
blue replaces untouched red. Circular strokes sweep between pointer events, so quick
drags have no gaps. The brush is measured in image pixels; the overlay, pointer
outline, and hit mapping share the existing zoom/pan transform. +/- changes diameter,
Enter switches per-video masks, and M/Esc returns to the previous comparison view.

S snapshots the focused mask and saves `<video-stem>.mask.png` on a worker thread,
with white painted pixels and black untouched pixels. PNG encoding finishes before
an atomic sibling-file replacement; failures are visible in the mask strip. No new
dependencies. `--mask` makes the state directly reachable for window-capture checks.

Regression tests cover continuous/clipped strokes, exact grayscale PNG bytes and
polarity, zoom mapping, letterbox/status hit rejection, independent video masks,
focused export, and drop/replacement lifetime; all 18 tests pass. The release bundle
builds and passes codesign verification. A live targeted-window drag confirmed the
continuous blue stroke and brush ring, and S produced a verified 1280×720 grayscale
PNG with the save confirmation visible in the HUD. Clippy reports pre-existing lints.

## 2026-09-16 — Open With / double-click on the .app (TASKS.md 3)

Opening two mp4s on the installed bundle produced AppKit's own dialog — *"Abner cannot
open files in the “MPEG-4 movie” format"* — because the plist declared no document types
and nothing answered the odoc Apple Event: LaunchServices delivers opened files to the
application delegate, never as argv, so without a handler the default
`NSDocumentController` answers for the app.

**Fix.** switchblade's `open.rs` + `open_shim.m`, ported as `src/open.rs` +
`src/open_shim.m` (compiled by a new `build.rs` via `cc`). winit 0.30 owns the
`NSApplicationDelegate` and panics if it is replaced, so the shim grafts
`application:openURLs:` onto winit's delegate CLASS with `class_addMethod`, right after
`EventLoop::new` and before the run loop starts (AppKit checks `respondsToSelector` at
`finishLaunching`, and the cold-launch open event fires then). Paths buffer in a static
and `about_to_wait` drains them into `Runner::files_dropped(paths, false)` — the drop
path already does the right thing, and it is always an ADD, never the ⌘-replace, since
a ⌘ held while picking a menu item must not wipe the set. The player `Notify` hook wakes
the loop, so an open into an idling app redraws promptly.

`packaging/Info.plist.in` now carries `CFBundleDocumentTypes` (mp4/m4v, mov, mkv, webm,
avi, mpeg/ts, wmv, flv, 3gp and `public.movie`) plus `UTImportedTypeDeclarations` for
the containers macOS has no UTI for, using the identifiers VLC/IINA already import so
LaunchServices unifies rather than forks the type. No `CFBundleTypeIconFile` — the app
icon stands in. Verified with `open -a /Applications/Abner.app a.mp4 b.mp4` (title
`a.mp4 vs b.mp4`, both slots filled) and a second `open` of `c.mp4` into the running
instance (same pid, title gains `vs c.mp4`).

## 2026-09-06 — build against the keg-only ffmpeg@8

A clean `cargo build --release` stopped compiling, with five errors reported inside
`rsmpeg 0.18.0+ffmpeg.8.0`'s own source — `attempted to take value of method pix_fmts`,
`supported_framerates`, `sample_fmts`, and an `AVCodecID` expected `u32`, found `i32`.
Nothing in this repo had changed.

**Cause.** Homebrew's `ffmpeg` moved to 9.0.1 (libavcodec 63). rusty_ffmpeg generates its
bindings with bindgen from whatever headers pkg-config finds, so the build silently
retargeted ffmpeg 9, where the `AVCodec` array fields are accessor functions and
`AVCodecID` changed signedness. rsmpeg's source is written against the 8.x layout, so the
mismatch surfaces as a broken dependency crate rather than as "wrong ffmpeg" — which is
the whole trap: the errors point at a file nobody here wrote. 0.18 is rsmpeg's newest
release; there is no ffmpeg 9 support upstream to upgrade to.

**Fix.** `brew install ffmpeg@8` (8.1.2, keg-only, so it doesn't unlink ffmpeg 9) and a
new `.cargo/config.toml` that puts its pkgconfig dir on `PKG_CONFIG_PATH` for both
Homebrew prefixes. Not `force`d, so an explicit `PKG_CONFIG_PATH` still wins, and
pkg-config ignores the prefix that doesn't exist. A bare `cargo build --release` works
again with no shell setup — which matters, because the failure mode is confusing enough
that a required export would eventually be forgotten.

The two ffmpegs coexist deliberately. Decoding links the 8.x dylibs (the bundle now
carries `libavcodec.62`, and `build-app.sh` picks that up unchanged since it walks
`otool -L`); the startup probe shells out to `ffprobe` from PATH, which is ffmpeg 9 and
parses identically. Suite green, both sync tests included: the test clips are generated
by the ffmpeg 9 CLI and decoded by the ffmpeg 8 libs.

## 2026-09-06 — `--with-cli-tools` bundles the CLIs' dylibs too

`--with-cli-tools` copied `ffmpeg`/`ffprobe` off PATH into `Contents/MacOS` and stopped
there. The dylib walk at the bottom of `packaging/build-app.sh` seeded only from the main
binary, so the copied CLIs kept the absolute `/opt/homebrew/opt/ffmpeg/lib/...`
`LC_LOAD_DYLIB` entries they were built with — they ran fine on the build machine and
would not launch at all on a machine without Homebrew, which is the one case the flag
exists for. The bug was invisible locally because Homebrew was always there to answer.

The ffmpeg 8 pin made it worse rather than exposing it: the app links 8.x
(`libavcodec.62`, via rsmpeg's `ffmpeg8` feature) while Homebrew's plain `ffmpeg` formula
is now 9.x, so `command -v ffprobe` resolves to a CLI needing a dylib set the bundle had
no reason to already contain. Nothing was shared to accidentally cover it.

**Fix.** Record the CLIs actually copied in (`CLI_TOOLS`, newline-delimited — same bash
3.2 reason as `SEEN`; macOS has no `declare -A`), then run `bundle_deps_of` over each one
and add the same `@executable_path/../Frameworks` rpath the main binary gets — they sit
in `Contents/MacOS` beside it, so it reaches. Both walks run before the Frameworks
`@loader_path/.` pass and well before codesigning, which is the ordering that matters:
ad-hoc signing has to come after the last `install_name_tool` edit or the signature is
stale and the binary refuses to launch on Apple Silicon. The codesign step now iterates
`CLI_TOOLS` rather than re-deriving the pair, which also removes a `set -e` trap — with
only one of the two tools on PATH, `[ -e "$tool" ] && codesign ...` left the loop
returning 1 and aborted the build.

Verified `env -i DYLD_PRINT_LIBRARIES=1 .../Contents/MacOS/ffprobe`: all seven libav*/libsw*
load from `Contents/Frameworks`, and no `/opt/homebrew` or `/usr/local` path survives in
any binary or dylib in the bundle.

**Tradeoff, deliberately left as it is.** Frameworks now carries both SONAME sets —
`libavcodec.62` for the app and `.63` for the CLI. They cannot collide (different
filenames) and the shared third-party deps (x264, x265, dav1d, opus, SvtAv1Enc, vpx,
openssl) dedupe to one copy each, so the cost is ~16 MB on a ~65 MB bundle. The
alternative is sourcing the CLIs from the `ffmpeg@8` keg to match what the app links:
16 MB smaller, and `ffprobe` would then be the exact library version the in-process
decoder uses, which is the more defensible position for a tool whose product is
exactness — probe and decode disagreeing about a stream is precisely the class of bug
this codebase refuses everywhere else. It was not taken because it means hardcoding a
keg path (`/opt/homebrew/opt/ffmpeg@8/bin`, wrong on Intel's `/usr/local`) or adding a
lookup, and it silently drifts the day `Cargo.toml` moves to `ffmpeg9`. Worth revisiting
if the bundle is ever shipped to anyone, or if a probe/decode disagreement is ever
observed.

## 2026-09-05 — 18. app icon conforms to the macOS 26 icon guideline

The Dock drew the app icon shrunk inside a lighter rounded plate, visibly smaller than
every neighbouring icon, and re-centring or trimming the PNG changed nothing on screen.

**Cause, and it is documented.** Apple documents this outright (HIG > App icons > Icon shape, rev. 2026-06-08): *"Produce appropriately shaped, unmasked layers. The system masks all layer edges to produce an icon's final shape. For iOS, iPadOS, and macOS icons, provide square layers so the system can apply rounded corners. Providing layers with pre-defined masking negatively impacts specular highlight effects and makes edges look jagged."* and *"If you do import a background layer, make sure it's full-bleed and opaque."* macOS 26 applies the mask itself, so an app
icon must be **square, full-bleed, opaque and unmasked at 1024²**. The renders in
`assets/icons/` are none of those: a rounded body floating in a transparent margin at ~89%
of its canvas, carrying its own bevel and glow (the guideline separately says to avoid soft
feathered edges and to leave highlights, bevels and glows to the system). Not meeting the
spec, it was adapted by the system rather than masked by it — hence the plate.

**Fix.** `scripts/trim-icon.py` trims to the alpha bounding box and scales the artwork up
until the 1024² centre crop is opaque corner to corner, then flattens to RGB. `--zoom`
defaults to the smallest value that achieves this, found by binary search — 1.198 for this
render, keeping 83% — so the crop is never tighter than the guideline requires. The
render's own rounded corners are cropped away and the system's mask supplies the
silhouette. `assets/app-icon.png` is regenerated through it.

Switchblade's slot icon already satisfied the guideline (1254², fully opaque, edge to
edge), which is why its Dock icon was always right on the same `CFBundleIconFile`-only
bundle layout. Its `assets/variants/` alternates do not — `make-variants.sh` seats a
pre-masked superellipse at `BODY=824` on a 1024 canvas — and are filed as a task there.

**The process failure is the point.** Two confident causes were written into this file and
then disproven, and a third was reached by building throwaway .app bundles and measuring
what `NSWorkspace.icon(forFile:)` composited: synthetic squircles at 824 vs 1024, crisp vs
soft alpha, cream vs magenta. A wrong turn before that had blamed `CFBundleIconName` /
`Assets.car` and would have cost a full Xcode install and an Icon Composer redraw. All of
it was one paragraph of published guideline. **Read the platform's own documentation
before building a test rig against the platform.** The one artefact worth keeping is
switchblade's `packaging/check-icon.swift`, which renders what the OS actually composites
for a built bundle — useful for verifying a change, not for deriving the rule.

## 2026-09-05 — logo on the launch window, palette from the logo, transparent window

The launch window's wordmark is now `assets/logo.png` instead of tracked-out "ABNER"
type. The image already carries the "VIDEO QUALITY TESTING TOOLKIT" line, so the
second text run went with it.

- The renderer owns the mark, the way it owns the font: `include_bytes!` +
  the `png` crate (the Dock icon is decoded by AppKit, but a TEXTURE needs the pixels
  in-process, and nothing else in the tree can produce them), into a mipped
  `Rgba8UnormSrgb` texture — it is drawn at ~460 logical px from a 2056px source, so
  the mip chain is doing real work. Bound at slot 5 of EVERY bind group, so shader
  mode 7 rides whatever batch is current and needs no key. And it MEASURES the file:
  `decode_logo` takes the alpha bounding box and hands `App` the trimmed aspect plus
  the uv rect to draw, because logo.png carries ~12% margin at the top and ~18% at the
  bottom and drawn whole the mark sits visibly high in its own box. App-side code
  never guesses the proportions — the rule the text stack already follows.
- **Palette re-cut from the mark.** 2a's lime (#a6e22e) read as a different product
  sitting under the logo, so `LIME*` became `ACCENT*` = the mark's upper bar (#006dcf)
  and `ACCENT_B` = its lower bar (#e71b24, used as-is). The blue is the one deliberate
  departure from the file: at #006dcf it clears only ~4:1 against the HUD's black,
  which is under the bar for 10–11px mono, so the accent ships lifted to #1580de —
  next to the mark it still reads as the same blue, and illegible status text would
  not have. The launch window gives slot A the blue and slot B the red — the pair on
  screen is the pair on the mark
  directly above it. Both hues are far more saturated than lime, so the zone washes
  were re-weighted DOWN (0.05 → 0.035): blending is linear-space, and 5% of a primary
  already reads as a solid coloured panel. The "which slot fills next" affordance the
  original got from lime-vs-white is kept explicitly — the next free zone is the
  bright one, later empty zones sit at a twelfth of the fill and a fifth of the
  border.
- **The window is slightly transparent.** `with_transparent(true)`, a premultiplied
  surface alpha mode (falling back through post-multiplied to opaque), and
  `FrameDesc::clear` widened to RGBA — the clear colour is scaled by its own alpha at
  the `LoadOp`, since the blend state accumulates premultiplied. Backgrounds run at
  0.92 (frame) and 0.90 (launch). Video quads write alpha 1, so the picture itself is
  never see-through; only the app background, the letterbox and the launch plate let
  the desktop through. Verified from the window capture's own alpha channel
  (background pixel `07 07 09 e7`), not by eye — a capture composited on white looks
  identical to an opaque window.

## 2026-09-04 — no visible titlebar

Switchblade's glass titlebar: `setTitlebarAppearsTransparent` +
`NSWindowTitleHidden` + `FullSizeContentView`, so the wgpu surface fills the strip and
the frame runs edge to edge. The transparent bar on its own would show the default
system grey rather than the app's clear — the content view has to extend under it for
the strip to match. Traffic lights kept (they float over the content), so top-anchored
HUD rows — corner brackets, the A|B pill, the info block, the launch window's
brackets — are offset by `App::top_inset()`: `TITLEBAR_H` (28) windowed, 0 in fake
fullscreen, where the window is borderless. The window title is still set, only hidden.

## 2026-09-04 — drop-to-load (TASKS.md 1)

Drag clips onto the window and they load. Slots fill in drop order: one file fills
**A** and the launch window stays up half filled, two land as **A**/**B** and start
playing, more add C, D…. A drop onto a running comparison ADDS streams; ⌘ held at drop
time replaces the whole set. `abner one.mp4` now opens the same half-filled window
instead of erroring out.

- Event plumbing is switchblade's `FilesDropped` path (`sb-window/src/lib.rs`): winit
  reports one `DroppedFile` per file with no end-of-batch marker, so they accumulate in
  `window_event` and flush as ONE gesture from `about_to_wait` — without the batch,
  dropping a pair would land as two separate one-file loads. ⌘ is read from the
  hardware modifier state (`os_primary_modifier_down`), because a drag from Finder
  never focuses this window and so never sends a `ModifiersChanged`.
- `App::add_videos` rewinds EVERY stream to 0 on a load. A clip that kept its position
  while the arrivals decoded from the top would be silently unsynced — the one thing
  this product must never show. `App::ready()` (two or more streams) now gates the
  launch window, the transport hit-testing and the keymap.
- `Gpu::set_video_dims` rebuilds the per-video textures at runtime. Slots whose
  dimensions are unchanged KEEP their texture, so appending a C doesn't blank A and B
  until their next frame lands; any real change drops the pair-bind-group cache, whose
  entries hold views into those textures.
- Probing on the event loop is safe because `probe::run_deadlined` already bounds it —
  a dropped file on a dead mount fails in bounded time instead of hanging the window.
  A file that fails to probe or spawn is logged and skipped, not fatal: a drop is a
  guess by definition.
- The 2b launch window's targets are live state now: a filled slot shows the clip's
  name, `● WxH · codec` and a solid lime border, and a drag over the window brightens
  the empty ones (winit reports no drop POSITION, so both light together and the file
  fills the next free slot).
- New test `dropped_clips_fill_slots_in_order_and_stay_synced`: 0 → 1 (not ready) → 2
  (plays) → 3 (appends), asserting the clock rewinds and the three streams' shown pts
  stay inside a frame period.

## 2026-09-04 — .app bundling (TASKS.md 2)

- `packaging/build-app.sh` + `packaging/Info.plist.in`, switchblade's recipe minus
  document icons and asset folders: bundled ffmpeg dylibs rewritten to `@rpath`,
  ad-hoc codesign, PATH-fixing launcher, LaunchServices refresh, `--install`/`--open`/
  `--with-cli-tools`/`--sign`/`--debug`. Verified: the bundle runs with an empty PATH
  (dylibs + ffprobe lookup), and `open Abner.app` shows the launch window. The
  `cargo-bundle` metadata went — it can't rewrite dylib paths, so its bundle only ran
  on the machine that built it.
- `assets/app-icon.png` is now the icon slot for both the `.icns` and the bare
  binary's Dock icon. `set_app_icon()` returns early inside a bundle (the
  `setApplicationIconImage`-overrides-the-plist trap).
- `scripts/window-id.swift` matches the bundled app's owner name too.

## 2026-09-04 — switchblade catch-up

Assessment of abner against switchblade (forked 2026-07-23; switchblade gained ~166
commits since, of which only a handful touched shared code). Landed the fixes that were
real or latent defects; the rest became TASKS.md items 1–11.

- `0069bc8` docs: README, CLAUDE.md and `--help` brought in line with the code (no more
  drag-and-drop promise, Esc semantics, `--view` names, test list, bundle-icon trap);
  `scripts/window-id.swift` added for targeted window captures.
- `5fe8f57` `cargo update` (~60 transitive bumps, naga 30.0.1; no manifest changes —
  every direct dependency was already on its latest stable) and CLAUDE.md notes.
- `69a8a0c` `src/schedule.rs` lifted verbatim from sb-window. The redraw-cadence rules
  in `about_to_wait` were already a byte-for-byte inline of it; the point is the five
  tests pinning the occlusion / `MIN_FRAME` / idle-deadline invariants. Zero behaviour
  change.
- `1020d0b` text atlas: no mid-frame reset (earlier text in the frame had already baked
  UVs — switchblade's garbled-badge bug), a full atlas refuses + memoizes and wipes at
  `begin_frame()`; per-rect glyph uploads instead of two whole-atlas uploads per dirty
  frame (one of them dead code); 1024² → 2048².
- `380e9dd` decoder robustness from switchblade's post-fork fixes: `Drop` serialises
  with the reader's park loop (lost-wakeup thread leak); AVIO interrupt callback
  installed before `avformat_open_input` so a drop reaches a reader wedged in libav
  I/O on a dead mount (new FIFO-dribble test); a failed seek fails the player instead
  of silently desyncing; the startup `ffprobe` runs under a 30s deadline.

Deliberately NOT ported: per-player pacing anchors (abner's master clock makes the
whole class of bug impossible), the VT hardware scale chain (abner never scales), the
gamma-space surface flip (see TASKS.md 17), and the split text/tile pipeline (abner's
single pipeline cannot express the layering bugs it caused). abner is not joining
switchblade's workspace: the shared code is a few hundred lines that diverged on
purpose, and sb-window's `App` trait is shaped around a tile grid.

## 2026-07-27

- `797ef8f` feat(macos): embed and set Dock icon at startup — PNG `include_bytes!`'d
  and handed to `NSApp.setApplicationIconImage`, since a bare Mach-O has no
  `CFBundleIconFile` and running from a shell is the common case.

## 2026-07-23 — initial build

- `9097359` Window 2a, the Instrument HUD, from the Claude Design mockups: corner
  brackets, A|B toggle, per-clip info block, hover-revealed transport with seek bar,
  keycap legend.
- `fc93185` Launch window for the no-arguments / .app case (2b; drop targets
  decorative — TASKS.md 1).
- `741dcb5` Initial commit: N-player frame-locked sync on one master clock (no
  per-player pacing), exact-seek framestep with pts adoption, overlay / side-by-side /
  delta / split / checker / blend views, photo-style synced zoom, speed control, fake
  fullscreen, mip-chained video textures, ab_glyph text. Adapted from switchblade's
  media and render stack as of that date.

## 2026-11-01 — Exact trim export repairs only boundary GOPs

Frame-accurate Timeline exports now use selective GOP repair followed by the
existing packet-copy exporter. Complete GOPs remain unchanged; aligned exports
copy even in frame mode. Unsupported selective-encoding formats fail explicitly
instead of falling back to a full transcode. Crop requests always encode all kept
frames, even if the caller requests copy. Process-chain media export remains
explicitly unsupported; previews must not be mistaken for processed exports.
Regression coverage compares coded picture hashes across CFR/VFR and I/P/B
fixtures, checks automatic working-file cleanup, and verifies crop overrides copy.

## 2026-11-01 — Persistent encode requirement indicator

The loaded workspace header now reports STREAM COPY, PARTIAL RE-ENCODE, or
FULL RE-ENCODE instead of READY. The focused source's timeline edits determine
copy versus partial encoding; a crop or enabled stage in the selected processing
chain requires full encoding. Bypassed stages and other sources' timeline edits
do not affect the indicator. Keyframe analysis shows CHECKING GOPs until known.
The same indicator appears on every workspace page, including narrow Timeline
windows, with tabs reserving room for its text. The inspector badge uses the
same status instead of inferring full encoding from frame snap. Splash READY
remains a launch lamp.

## 2026-11-03 — Keep Export workspace routing consistent with the encode indicator

The newer Export workspace now preserves coded packets when no pixel processing
is requested, using the existing selective-GOP repair for exact trims. Unprocessed
sources avoid the SDR pixel pipeline; cropped/processed video and explicit ProRes
conversion still encode the complete kept video. Generator and whole-clip export
capabilities have distinct rejection messages. The header includes saved crop edits,
export crop/codec choices, and every enabled processor, even beyond the selected
preview output. Export no longer overwrites the header with READY/ENCODING.
The default preset is labelled Auto / HEVC to expose its behavior.
Regression coverage checks exact copied video packets in MP4/MKV, untouched middle
GOPs through pipeline export for CFR/VFR and B-frames, and indicator state.

## 2026-11-05 — 21. Render a Process preview segment

Process now offers Render segment (Shift-R) alongside Render frame (R). It rewinds
to the current timeline segment's start, resets the processing sessions there, and
renders until the segment end or the paired-frame preview cache budget is reached.
Without timeline segments, the clip is the segment. The old 24-frame ceiling no
longer limits multi-frame previews; retimed output also stops at the budget's pair
count. Completed frames remain available for playback, scrubbing, stepping and A/B
comparison through the existing preview cache. Cancellation and generation checks
remain shared with frame rendering. Export and footer status reserve room for the
new control at the minimum window width.
