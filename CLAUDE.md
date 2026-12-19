# abner — agent notes

A/B video comparison player: N videos decoded in frame-locked sync, flipped/diffed
on screen. Deliberately slim — one crate, a handful of modules, one config file, nothing
on disk but the recent-files list (the decoded-frame cache lives in memory).
Sibling project: `~/src/switchblade` (the graphics learnings came from there; its
CLAUDE.md documents the deeper media/render rationale).

**[TASKS.md](TASKS.md) is the numbered, priority-ordered list of open work;
[HISTORY.md](HISTORY.md) records what landed and why.** When a task lands, move it
from one to the other, keeping its number.

## Architecture

- `src/main.rs` — CLI + winit loop. The redraw cadence lives in `src/schedule.rs`
  (switchblade's module, verbatim, with its tests): input wakes are optimistic,
  `animating` decides if the loop stays hot, occluded windows never run the continuous
  path (no vsync present to pace them = pegged core), `MIN_FRAME` floors the Poll
  cadence, idle ticks at 100ms run `tick` but present only when the frame changed
  (`schedule::PresentGate`: uploads, a different `Look`, or `Gpu::settled()` false). `about_to_wait` is the only caller — don't grow a
  second copy of the rules there. Fake fullscreen = `set_simple_fullscreen`. **No window
  border**: macOS Tahoe draws a ~1px contour around every window WITH the window
  shadow, so `setHasShadow(false)` at creation kills it for good, windowed included
  (switchblade's trick) — the shadow is never restored.
  **No visible titlebar** (`set_titlebar_glass`, switchblade's): transparent bar,
  hidden title, and `FullSizeContentView` so the wgpu surface runs UNDER the strip —
  a transparent bar alone shows the default system grey, not the app's clear, so the
  only way to match exactly is to let the same GPU clear paint it. The traffic lights
  stay, floating over the content; the header (sidebar key at x=101, 20 in borderless
  fullscreen) is laid out by the figleaf export of Figma 77:778 (`app/header_bar.rs`,
  regenerate, never edit; FIGMA.md, "Header bar").
  The title is still SET, just hidden, so anything reading it sees the clip names.
  The Dock icon for the BARE binary is `include_bytes!`'d from `assets/app-icon.png`
  (the icon SLOT — `packaging/build-app.sh` renders the bundle's `.icns` from the same
  file, so the two can't drift; the alternates in `assets/icons/` become the icon by
  being run through `scripts/trim-icon.py <alternate> assets/app-icon.png`, not
  `cp`. The rule is **square, full-bleed, opaque, UNMASKED, 1024²** — macOS 26
  applies the rounded-rectangle mask itself. Apple documents this outright (HIG > App icons > Icon shape, rev. 2026-06-08): *"Produce appropriately shaped, unmasked layers. The system masks all layer edges to produce an icon's final shape. For iOS, iPadOS, and macOS icons, provide square layers so the system can apply rounded corners. Providing layers with pre-defined masking negatively impacts specular highlight effects and makes edges look jagged."* and *"If you do import a background layer, make sure it's full-bleed and opaque."*
  An icon that doesn't meet it gets adapted by the system instead: abner's Dock
  icon came back shrunk inside a lighter plate, which reads as padding that no
  amount of re-centring the PNG fixes. The renders in `assets/icons/` never meet
  it — a rounded body floating in a transparent margin at ~89% of its canvas,
  with its own bevel and glow (the HIG says to avoid soft feathered edges and to
  leave highlights, bevels and glows to the system, so bear that in mind when
  picking the next render). The script trims to the alpha bbox and scales up
  until the 1024² centre crop is opaque corner to corner — `--zoom` defaults to
  the smallest such value, found by search, so the crop is never tighter than the
  guideline needs. `packaging/check-icon.swift` (switchblade's, extended to take a PNG) renders
  what the OS composites — `swift packaging/check-icon.swift assets/app-icon.png`
  checks the slot BEFORE a build; run it after every icon change and look for the
  plate. Do NOT port switchblade's `seat-icon.sh`/`squircle.sh`: they seat a
  pre-masked 824px body on a transparent 1024 canvas, the opposite rule, and
  switchblade's own slot has been plated since it adopted them (checked 2026-09-22
  — the older claim here that its slot was opaque edge to edge had gone stale)) and pushed to `NSApp.setApplicationIconImage` at startup — a
  bare Mach-O has no `CFBundleIconFile`, and running from a shell is the common case
  here. **Drops** are switchblade's `FilesDropped` path: winit sends one `DroppedFile`
  per file with no end-of-batch marker, so `window_event` accumulates into `dropped`
  and `about_to_wait` flushes the whole gesture at once (without the batch, a pair
  dropped together would land as two one-file loads). A drop on the sources rail adds;
  anywhere else it replaces the set. `Runner::files_dropped` probes and
  spawns right there on the loop, which `probe`'s deadline makes safe, and logs-and-
  skips anything that fails: a drop is a guess by definition. **`set_app_icon()` returns early when the executable sits under
  `Contents/MacOS`**: inside a bundle that call OVERRIDES `AppIcon.icns` at launch, and
  switchblade lost a day to it (a stale baked-in PNG read exactly like an icon cache
  that wouldn't clear). AppKit decodes the PNG, so no image crate is pulled in; other
  platforms want an already-decoded RGBA buffer, so it's a no-op there.
- `src/player.rs` — adapted from switchblade's `SeekablePlayer`, on FilmCraft since
  2026-10-21 (`src/fc.rs` is switchblade's bridge: pure-Rust demux and decode, VideoToolbox
  for h264/hevc/vp9/av1 chosen by FilmCraft per stream with its software decoders as the
  fallback, the container's sync-sample table for keyframe landings, a one-pass fixed-point
  Y'CbCr→RGBA at native size; content-relative time, drop-wakes-the-parked-reader). Codec
  coverage is FilmCraft's (h264 / hevc / vp9 / av1 / prores / dnxhd / mpeg-2 / mjpeg in mp4,
  mov, mkv, webm, mxf, ts, avi): no FFV1, no libav long tail — a test fixture wants H.264. **Key difference: no
  per-player pacing, and a FRAME CACHE instead of a queue** (2026-10-14). The app
  owns ONE master clock and drains each player with `take_upto(t)` (pop all due,
  newest wins). Sync is by construction, pause is "stop advancing t", EOF parks the
  reader until a seek. Nearby decoded frames go into a pts-keyed cache
  bounded by `playback.frame_cache_mb` per clip, evicting the frame farthest from
  the position; the reader keeps decoding ahead while there is budget (nearby
  frames stay resident, and the next span gets warm), and `seek` serves a target whose
  span is resident on the CALLER's thread without touching the decoder. On a cold
  jump within a long GOP, the reader asks FilmCraft for the target itself (the frames before it are decoded
  as codec references, never converted), and only once the target is cached converts
  a budget-sized rewind window before it from FilmCraft's GOP cache (`backfill`), a
  span that merges into the target's. `Player::prefetch` warms FilmCraft for a seek
  that may follow (nothing converted or shown) and holds the reader still until a
  command, the position moving, or `end_prefetch`. `Player::set_jumps` names the seeks
  playback makes on its own (the loop wrap, the timeline's removed ranges): decode-ahead
  stops at a jump instead of converting frames nobody sees, the reader warms the landing
  in FilmCraft's cache while playback uses up what is cached, and a seek to a landing skips
  the rewind window. An exact seek forward in the same GOP only `extend`s (decodes and
  converts the frames on the way) within a rewind window's reach; farther, it asks for the
  target, which FilmCraft serves by continuing its running decoder. The cache IS the queue (`take_upto`/`take_next` read it;
  `buffered()` counts deliverable
  frames; `buffered() > 0` after `seek()` means it landed). `Cache::runs` tracks
  contiguous spans so "first cached frame ≥ t" is trusted only when nothing
  undecoded lies between; decoding that runs into cached frames merges spans and
  skips the download/convert. Frames are `Rgba = Arc<Vec<u8>>`, shared with the
  upload path; the pool refills from evictions. One decoder thread when
  VideoToolbox is up (frame threads add a packet of post-flush delay each and do
  nothing for a hw decode). An exact seek forward of `Pump::last_pts` inside the
  same GOP (same `av_index_search_timestamp` entry, not at EOF) neither seeks nor
  flushes — decoding on reaches it. AV1 opens the NATIVE `av1` decoder, which the
  hwaccel needs and which has no software path (`libdav1d`, the default, is
  sw-only), so `probe::vt_accel` asks the hardware first (`src/vt_shim.c`). The
  first frame of every stream logs hardware vs software at `info`. Measured
  (1080p pair, 4 s / 3 s GOPs): a cold jump lands both streams exact in 285–470 ms,
  a seek inside the cached span in ~1.3 ms. Pointer seeks are EXACT, always: this
  is a frame-precise tool, and switchblade's keyframe-landing seekbar was tried and
  rejected (it lands up to a GOP away from the frame asked for).
  Decode is at native resolution — pixels are the product here, nothing scales.
  Three robustness rules ported from switchblade (2026-09-04), each a shipped bug there:
  `Drop` takes the `cache` lock for an instant before notifying (a store+notify between
  the reader's `closed` check and its wait is a lost wakeup = leaked thread); a command
  or a drop raises a cancel flag FilmCraft polls between samples, so a decode-forward in
  progress gives up, and `fc::open` stats before opening so a FIFO or a directory fails at
  once (`unreadable_source_fails_instead_of_hanging`; a dead network mount can still block in
  the kernel, as it could the libav reader between its interrupt polls);
  a failed seek FAILS the player rather than continuing from wherever it was, because a
  silently unsynced stream is the one thing this product must never show.
- `src/config.rs` — `abner.default.toml` (repo root, `include_str!`'d, so the bundle
  needs no file on disk) is the COMPLETE key set; a user file is an overlay, deep-merged
  table by table, then the result is deserialized with `deny_unknown_fields` and
  range-checked against the same bounds as `App`'s live clamps. Only the FIRST existing
  file is read: `--config <path>` (must exist), `./abner.toml`,
  `~/.config/abner/abner.toml`, `~/.config/abner.toml`. Any error exits 2 before the
  window opens, naming the file and dotted key. A new setting = a key in the default
  file + a field in the struct (the `default_is_complete_and_valid` test catches a
  mismatch); CLI flags (`--view`) override the config.
- `src/probe.rs` / `src/media_metadata.rs` — Filmcraft metadata under a deadline.
  Common MP4/MOV and declared-timing MKV/WebM files use headers only; other supported
  sources use the Filmcraft reader. Raw container/VUI color declarations remain distinct
  from inferred playback defaults. Startup and processor SDR checks share this path.
  `fc::deadlined` bounds the caller and signals cooperative cancellation; a stuck kernel
  read is abandoned rather than joined. Reference helper deadlines remain test-only. Packet metadata is native throughout;
  additional container adapters live in `src/media_packets.rs`.
- `src/pipeline.rs` / `src/app/pipelines.rs` — **pipeline documents** (2026-12-13,
  docs/PIPELINES.md): every finished MKV/WebM export gets the global tag
  `ABNER_PIPELINE` (`pipeline::stamp`, from the job's `encode_recovery::Recipe`,
  after the file is published; a failure is a Render Log warning, never a failed
  export): the `Operation`, the source's name/size/BLAKE3 `quick` (size + first and
  last MiB) and full hash, processor schema fingerprints, the build, and the
  source's own document as `parent`. `.abner-pipeline` is the same JSON on its own
  (File > Save Pipeline…, no render). File > Restore Original Pipeline… is shown
  only while the focused clip carries one (read once per path on a worker): it
  flattens the lineage where it composes (`Document::flatten`, `map_keeps`),
  finds the original by hash (else asks), opens it and `App::apply_pipeline`
  restores chain + masks (`Panel::restore_chain`), timeline (`Cut::restore`) and
  Export settings, then one alert lists what differs (`Document::mismatches`).
  `abner pipeline show|save|find|check|package|unpack` is the CLI (find = the file-server search).
  `src/package.rs`: `.abner-package` = stored zip of the flattened document, the
  original (`media/`) and mask PNGs (`masks/<stage>/<input>.png`, which win over the
  document's masks on open); opening one unpacks the original into the cache by
  quick hash and restores onto it (File > Save Package… writes one).
- `src/recent.rs` — the launch window's recent entries: `~/.config/abner/recent`
  (written by lib.rs on every load, never by `App` — tests must not touch it) and the
  per-file Filmcraft thumbnail workers (probe + decoded frame, no cache). **An entry is a
  GROUP** (2026-10-20): the whole clip list as it stood after a load, one group a
  line, paths tab-separated, so a comparison comes back as one tile that reopens it
  whole; the tile is a stack of up to `STACK` (3) frames, each tile owns `STACK`
  atlas cells, and the hovered tile scales up 8% over 150 ms (`RecentRow::lift`,
  `animate`; the hit rect never scales). `App::RecentRow`
  owns the tiles, the atlas-cell bookkeeping and hit testing; the renderer's `thumbs`
  atlas (binding 8, mode 14) holds the frames. See HISTORY 2026-09-30 and 2026-10-20.
- `src/app/mod.rs` — master clock, modes, input, UI overlay (page code beside it, each an
  `impl App` block: `timeline.rs` cut mode, `mask_page.rs`, `crop_page.rs`, `detect.rs`
  autodetect (each page's own fields are a state struct on `App`: `timeline`,
  `mask_page`, `crop_page`, `detect`, `launch`, `rail`; what a CLI flag asks
  for once the app is ready is `pending`), `launch.rs` the launch window, `rail.rs` the sources rail, `shell.rs`
  `Workspace`, controls, header, transport and footer; `tests.rs` the tests; code two of them call stays in `mod.rs`). **Zoom** is photo-style: one
  shared `(zoom, center)` where `center` is the content point (0..1) held mid-view —
  the default fit leaves a 24-point margin at the nearest canvas edge. New clips
  and workspace changes reset the view to fit. Every video applies the shared
  transform to its own fit rect, so pan/zoom position stays synced across
  streams and side-by-side cells; pinch anchors on the pointer (solve for the content
  point under the cursor, keep it there), `clamp_center` pins the view inside the
  content, Z resets. ⌘0 (`Key::ActualSize`, `actual_size`) sets the zoom that shows the
  focused clip one video pixel per PHYSICAL pixel (`App::scale` is the last tick's
  backing scale) — below 1 for a clip smaller than its fit; a pinch never goes lower
  than where it starts, and the footer reads `1:1`. **Speed** (`[`/`]`, `\` resets) just scales the master clock's dt —
  decoders need no notion of rate (backpressure absorbs slow, frame-dropping in
  `take_upto` absorbs fast). **Frames are the file's own** (2026-12-13, `src/grid.rs`):
  each player builds a `Grid` from FilmCraft's frame start times (`video_times`), so a
  file whose real rate differs from its header's keeps every frame; where FilmCraft has
  none it is the header's rate, and a lazily opened Matroska file is exact in the spans
  read so far and rate-estimated between them (its frame count too, until its end is
  read). `frame_at` is the frame on screen (last start ≤ t); an exact seek lands on
  `frame_from` (first start ≥ t − ¼ period), and `Player::seek` snaps only where the
  frame is known, leaving an unread part to the reader. Framestep = exact seek to the
  next / previous frame's start on the FOCUSED clip's grid (`Player::grid_frame_time`;
  the old half-period nudges only until its reader has opened), then the delivered
  frame's true pts is ADOPTED as `t` (`pending` flags + `take_next`); the seek bar
  snaps with `grid_snap`. The clock wraps at the shortest stream duration
  and exact-seeks everyone to 0.
  **Seeks coalesce** (2026-10-14): `seek_all` moves `t` at once but, while any
  `Video::seeking` player hasn't landed (`SEEK_SETTLE` bounds the wait), parks the
  newest target in `queued_seek` for `tick` to dispatch after the drain — never
  send a seek per pointer event. Pointer seeks (seek bar, cut playhead drag) are
  EXACT with `adopt_seek = false` (the clock stays where the pointer put it); the
  player's frame cache is what makes them instant inside the resident span.
  Seek-bar targets are `quantize`d to the frame grid and dropped when equal to `t`.
  **The timeline seeks one stream** (2026-11-02): in cut mode only the active clip is
  drawn, so `dispatch_seek` marks the others `stale` (not seeked, not drained) and
  `tick` re-seeks a stale clip to `t` once it is on screen again. A timeline press
  that moves under `CUT_SCRUB_SLOP` (3 px) is still a click, not a second queued cold
  seek. Resting on the timeline for `PREFETCH_DWELL` while paused prefetches the
  hovered frame (`prefetch_hover`). `sync_jumps` hands every player the loop wrap and
  the timeline's cut ranges each tick, and timeline thumbnail jobs don't start while a
  seek is landing (switchblade's "attention owns the decoder").
  **Keys**: `1`–`9` pick a clip directly (`select`), `V`/Shift-V cycle the view.
  **The pair** (2026-12-13): A is the focused clip; B is `pair_b` (a spatial id) when
  ⇧1–9 pinned one (`Key::SetB`, mapped in lib.rs; again on the same clip unpins), else
  the clip after A (`b_index`). Compare modes label the pair on a ribbon over the
  canvas, "(next)" when B is not pinned. **Delta style** (`compare.delta_style`, `H`
  cycles): abs (the old |A−B|), heat (max channel error × gain through a turbo ramp)
  and signed (luma A−B: grey = equal, warm = A brighter); the shader's mode 2 takes it
  in p0 and `draw_delta_legend` draws the scale from CPU twins of the same ramps
  (`turbo`, `signed_map`), so change both together. **Refusals and errors toast**
  (`App::alert`, `draw_alert`, `ALERT_S`): a status line that starts like a refusal
  (`is_refusal`) or an `alert()` call also shows centred over the canvas foot.
  **Save vs Save In Place**: ⌘S / Save never touches the source; it writes
  `<stem>.save.N.<ext>` beside it (`media_io::save_metadata_copy`, temp file then
  rename) and opens it; it is a Sources key only, and Timeline has no Save button
  or ⌘S (2026-12-14: Rob wanted the source changed only on purpose). File > Save In
  Place… (no shortcut, `MenuAction::SaveInPlace`) is enabled only for a
  metadata/container-only edit and asks first (`ab_confirm_save_in_place`). After an
  in-place write `on_disk` records the edit written; while the clip's edit equals it
  (`in_sync`, an ordered Matroska trim keeps its cuts on the timeline) the edit is not
  "unsaved": `metadata_edit_for_active` is None, every Save is disabled and the card
  is `ClipStatus::Unmodified` (grey, no COPY tag; Figma Abner v2 1095:9038).
  **Shared keys mean the same on every page** (2026-12-13): Space plays / pauses (the
  Process panel sets `toggle_play`; B bypasses its focused stage, and Space toggles a
  checkmark only inside the Add Processor list), ←/→ step a frame, ↑/↓ jump
  `seek_step`, `[`/`]` speed and `\` resets it, ⇧-arrows step a keyframe (Process:
  a processed frame). `⌫` deletes a picked item (Timeline clips, a Process stage) and
  never closes a clip. `src/shortcuts.rs` is the text of every page's keys, shown by
  `?` (`draw_shortcut_sheet`) and the header tabs' tooltips (`draw_tab_tooltip`);
  `shared_keys_mean_the_same_on_every_page` checks its `GLOBAL` rows against `App`.
  Change a key and its row together. File-writing buttons say Save / Export (⌘R, ⌘E);
  anything that only shows a result says Preview. The tabs are Sources · Timeline ·
  Process · Export (`WorkspacePage::label`, and the View menu in open_shim.m).
  ⌥← / ⌥→ (`Key::KeyframeBack`/`KeyframeForward`, `keyframe_step`) move to the focused
  clip's previous / next keyframe on every page but Export: the timeline through its own
  `Cut`, the others through that `Cut`'s keys when it is this clip's or `key_index`
  (read once per clip on a worker; presses made meanwhile are applied when it lands),
  Process through the panel's `seek`. A focused text field takes ⌥-arrow as a word move first.
  **Timeline clip keys** (lib.rs maps them only while `App::timeline_keys()`): `B` / `E`
  (`CutAction::Trim`, `Cut::trim_clip`) make the playhead the start / end of the clip it is
  in, a split snapped as `S` snaps plus a cut of the part before / after, one undo step;
  ⌘←, ⌃A or ⌃B / ⌘→ or ⌃E (`Key::ClipStart`/`ClipEnd`) go to the clip's start / last frame, ⌃W
  (`Key::NextClip`) to the next kept clip's start, ⌘A (`Key::SelectAll`) picks every clip.
  Bare `E` is no longer export there (⌘E, the footer button).
  ⌘⇧[ / ⌘⇧] (or ⌃⇧; `Key::PrevMode`/`NextMode`, matched in lib.rs on both the bracket
  and its shifted brace) walk the header tabs in `WorkspacePage::ORDER` without
  wrapping (`cycle_workspace_mode`). On the Process page `+` duplicates,
  ←/→ step a frame (`Panel::key`); `P` / the canvas toolbar's Preview button previews the
  current frame, ⇧P / its Segment button the kept segment (⌘R does nothing there); Tab or the canvas's Source | Rendered switch
  (`compare_switch`, shown once a frame is rendered here) flips the picture at the
  shared zoom, and `--processor-render` renders on open for captures;
  `--export-run OUT` presses Export on open, writing OUT (container from its extension,
  never overwritten) with no save panel.
  ⌘W (`Key::Close`, from winit's `ModifiersChanged` state) closes the focused clip
  (`close_active`): survivors shift down a slot and are exact-seeked to the current `t`
  so each re-delivers into its new texture slot; `started` is NOT reset (the seek lands
  just past `t`, so a delivery-gated clock would deadlock). `Cmd::VideosChanged` makes
  the runner re-sync textures + title. Last clip closed = launch window; ⌘W there quits.
  The closed clip's description, crop, mask and (if it was its clip's) timeline edit go
  on `App::closed` (`CLOSED_KEEP`, no decoder kept); ⌘Z off the timeline and mask editor
  — the launch window included — reopens it in its slot with a fresh player
  (`reopen_closed`). Another clip's timeline edit follows it down a slot.
  The **workspace** (`Workspace`, `controls`, `build_hud`) shares geometry between
  drawing and pointer hit testing: a numbered source rail, focused inspector,
  Sources/Timeline/Crop/Mask toolbar, contextual controls, canvas, persistent transport and
  status line. The status line is 38px (`STATUS_H = CUT_STATUS_H`) on every page and
  holds the **Fullscreen** button (`footer_fullscreen`); cut mode adds its Join / Delete / Repair GOPs buttons there (`draw_cut_footer_button`). **Export**
  (`Action::Export` → `App::export`, the path File > Export takes, which `can_export()`
  enables) is the canvas toolbar's trailing button, beside Render (`controls`). The rail opens at 180px (`SOURCES_DEFAULT_W`, the narrowest Overlay-stage width), the minimum window is 720×480, and
  the rail's focused inspector exists only when the rail has room for one source
  card + footer + grip + inspector above its end (`Workspace::detail`) — the list
  never shrinks below a card, and cut mode's rail ends at the transport, so a
  window that fits Input's inspector may not fit cut mode's; `build_sources` clips
  the list to the rail's real end as well, and cut mode paints the transport and
  lanes grounds AFTER the rail. Cut mode's lanes lift (frame detail, encode rail)
  is a `Workspace::new` input, so the rail is laid out against the raised transport. `Enter` (config `keys.fullscreen_video`) hides the whole shell AND goes fullscreen; `Tab` (`keys.next_source`) flips clips. Bindings resolve in `App::key` before the mode-specific keys.
  `base_rect` fits within the canvas (or an individual side-by-side cell); every
  gesture and crop/mask transform uses that same rect. Shell clicks cannot paint.
  `Item::Clip` scissors video and overlays to the canvas/cell, including when zoomed.
  **The rail is the Figma "Abner — Timeline Edit" Sources sidebar (278:584,
  2026-10-14)**: 157px preview cards on a 12px gap (`SOURCE_H` 169) — cover-fitted
  live media with a white keycap, filename, codec · height / fps · duration — a 2px
  orange ring (`SOURCE_RING`) on the focused clip and a navy surface on the rest, then
  the 146px focused inspector. Under `SOURCE_OVERLAY_W` (260px panel) a card drops its text
  block and lays name + `codec · height / fps` on a dark strip over the preview's foot
  (`SourceStage::Overlay`). The
  edge drags down to `RAIL_MIN_W` (110) through two more stages (`SourceStage`): under
  `SOURCE_COMPACT_W` (180) the label, heading title, inspector and Duplicate go, and the other clips get a big centred keycap; under
  `SOURCE_KEYCAP_W` (140) the focused preview washes out under a big slot number.
  `--sources-width <px>` sets the width for captures. Dragged past halfway between
  `RAIL_MIN_W` and the mini strip, the rail folds into the mini strip (`show_sources`
  off; back out in the same drag reopens it; released shut, the drag's starting width is
  restored for the next open), and a click on the mini strip's FOCUSED keycap reopens it. The shared header keeps the left sidebar toggle at
  x=101 (20 in fullscreen), with the tabs placed by Figma 77:778's flexible spaces. Sources and Timeline
  share source cards, a count badge, the focused inspector, and the collapsed 44px
  keycap strip. Process and Export use the same slide timing and default width. Their compact strip reopens the panel.
  The visibility choice follows the user across tabs. In Timeline a click on a card
  selects the clip for editing. In the mini strip (40px pitch),
  `SourceRailLayout` supplies visible rows and card rectangles for both drawing and input, so
  clicks, scroll and keep-visible need no second path. The toggle SLIDES the panel over 200 ms
  (`rail.slide`, `RAIL_SLIDE_S`): `Workspace::rail` is the width the layout grants this
  frame and `Workspace::panel` the panel's own, with `list`/`inspector` starting at
  `rail - panel` — anchor rail content on `list.x`/`panel`, never on 0/`rail`, or it
  squashes mid-slide. The **right toggle** (`inspector_toggle`, timeline only, 43px in
  from the edge, drawn only at ≥1000px wide, `CUT_COLUMNS_MIN_W`) slides the cut inspector off the right
  edge the same way (`show_inspector`/`side_slide`): `Workspace::side` keeps
  `CUT_SIDE_W` and overhangs the window while the canvas reclaims the inside part;
  hidden = zero-width. Below CUT_COLUMNS_MIN_W the right inspector drops out while the left rail still follows its toggle. Export and the ready lamp step left of it. `--no-inspector`
  for captures. The **rail's focused inspector folds** (2026-10-15): a 14px grip
  strip of three dots rides its top edge (`Workspace::grip`, `Action::ToggleDetail`);
  a click slides the panel down behind the action row over `DETAIL_SLIDE_S` (150 ms)
  and the list takes the room. `Workspace::inspector` is the VISIBLE part — the content
  keeps its 216px layout anchored at the top and is clipped to it. The grip stays while
  folded, so it reopens; `--no-detail` for captures. The **focused inspector** (278:609) is the clip's keycap + name as a
  title row on a #0f0f0f ground, five mono rows between two dashed hairlines, and the
  directory in `INSPECTOR_PATH` blue. The Duplicate / Add files row and the footer line are the
  app's own and take their own strips (`RAIL_ACTIONS_H`, `RAIL_FOOTER_H`) so nothing
  overlaps the inspector.
  **The header strip never reaches AppKit as a titlebar**: `ab_pin_content_view`
  (open_shim.m) grafts `mouseDownCanMoveWindow = NO` onto winit's view class, because
  with `FullSizeContentView` a movable content view hands the strip's gestures to
  AppKit — a double-click on a painted header button zoomed the window, the header
  input view above notwithstanding. main.rs now drags the window itself on a bare-strip
  press (`drag_window`) and zooms on its own double-click detection.
  Source badges use numbers and nine distinct colors; keyboard selection scrolls
  the rail to keep the selected row visible. Text truncation uses measured font
  advances (`TextItem::max_width`), not character counts. Transport glyphs remain
  geometry (`Item::Triangle`), not font glyphs.
- `src/mask.rs` — per-video native-resolution binary masks, the crop marquee's geometry,
  and atomic PNG export. `App` owns lazy masks and converts pointer positions through
  `content_rect`; never invent a second zoom transform. `M` temporarily draws the focused
  video alone, `+`/`-` and `[`/`]` size the image-pixel brush (the one page where `[ ]` is not speed: Rob, 2026-12-18), `S` snapshots to a save
  worker. Blue = 255, red = 0. Renderer mode 8 samples one R8 mask texture;
  `(id, revision)` avoids idle uploads. Mask/crop controls occupy the context row and results appear in the
  footer. The mask layer is clipped to the canvas, so dimming never touches the shell. **`C` is the crop marquee** (2026-09-20): a `Crop` in IMAGE pixels
  — the mask's own grid, so one rectangle cuts both planes — drawn as dashed rects
  (the renderer has no line primitive) with white corner handles, everything outside it
  dimmed. While it is up the pointer moves/resizes it and `brush_cursor_visible()` is
  false, so painting can't run into a drag; `C` again drops it. `S` then writes the mask
  AND the video pixels under it at the same size (`<name>.mask.png` + `<name>.crop.png`). `E` (marquee up) re-encodes the whole clip cut to the same rectangle
  (floored to even sides) as ProRes 422 Proxy, `<name>.crop.mov`, via Filmcraft
  on a worker (`mask::export_prores`, its own `crop_page.export` job). With the marquee up the mask
  tint is NOT drawn (the footage shows plain, everything outside dimmed near-black at
  `CROP_DIM` 0.95 — linear blending, so lower reads grey). `A`/Shift-A step the ratio
  presets (`ASPECTS`: custom, 16:9, 3:2, 4:3, 1:1, 3:4, 2:3, 9:16, 2.39:1), and the same list is a row of
  22px buttons on the canvas's bottom edge while the marquee is up (`aspect_buttons`, 2026-11-21: one
  set of rectangles drawn and hit, in the fitted picture's 24px margin so no handle is covered at fit,
  presets that don't fit the canvas dropped from the end; a press is taken before the marquee's own
  grab, and it is the same row in the Process page's embedded editor); a preset snaps to its largest
  fit about the marquee's centre (keeping the size ratchets smaller), and corner drags
  keep the ratio (`Crop::with_corner_locked`). The marquee carries the Figma design's
  three readouts (`build_crop_labels`): `WxH - ratio` in the middle, the image-pixel
  corners `x, y` / `x+w, y+h` pinned inside the top-left and bottom-right, on flat chips
  the renderer measures (`TextBg`, `VAlign::Bottom`); small marquees drop them.
  That second file is why `Video::last_frame` exists: the GPU's copy can't be read back,
  so mask mode keeps one RGBA frame per video (cheap — it's paused, so the copy happens
  on entry and on seeks, and entering mask mode re-seeks to re-deliver the frame already
  handed back to the decoder). `--mask a.mp4 b.mp4` reaches this state for targeted
  captures without global keys, and `--crop [x,y,w,h]` reaches the marquee the same way.
- `src/cut.rs` — cut mode's model (`T`, the CUT tab, `--cut [in,out…]`): ONE clip on a
  timeline, the "Cut" board of the Claude Design canvas "Abner Timeline Edit". Cuts
  are ranges removed in SOURCE time, so the model, the player and the
  export read the same numbers. **The lanes close up over them** (2026-12-10): the axis is
  `Cut::pos` (source time minus the cuts before it; `Cut::source` is the inverse, a seam
  being the start of the clip after it), `t0` is in that timeline time, and a cut takes no
  width, so a clip trimmed at its start sits where the trim began and every clip after a
  trimmed end sits against it. Never write `(t - t0) * pps` for a source time. An edge is
  dragged by distance from the grab (`timeline.edge_grab`), since the time under the pointer
  moves as the lanes close; at a seam the pointer's side picks the edge (`cut_edge_at`).
  The close-up waits for the release (2026-12-11): the grab holds the layout
  (`Cut::hold_layout`), so what the drag removes is open space until mouse-up, then
  `settle_layout` closes it over `SETTLE_S`, tweened (`advance_settle` in `tick`).
  Removed material comes back by dragging that edge out, by undo, or by clicking the cut's seam marker on the ruler (`cut_seams`, `Cut::restore_cut`, one undo step; its hover names the removed span). Keyframe snap is the default and the whole point: in
  snaps back, out snaps forward, every kept range starts on a keyframe, and the export
  is a native Filmcraft packet copy; frame snap (`K`) re-encodes and the
  header says so. Keyframes/chapters (Filmcraft packet readers and native chapter tables), the waveform (streamed
  Filmcraft audio, 20 peaks/s) and subtitles each load on a worker and are drained by
  `Cut::poll` in `tick`. `App` keeps the model across leaving the mode, and it
  follows its clip (`cut_video`) when clips are added, duplicated or closed; closing its
  own clip moves it to `App::closed` for ⌘Z. The UI is `src/app/timeline.rs` (an `impl App` block, with its types; the fields only it reads are `TimelineState`, `App::timeline`)
  (`cut_lanes` is the one geometry for drawing AND hit testing; `Workspace` grows
  `timeline`/`side`, and its `transport` is the 50px scrub toolbar). The panel is the
  board's variation A, "clips on tracks": one clip per kept piece with working grips
  (`Cut::move_edge` — nearest keyframe, one undo per drag), a
  razor line under the pointer that is where `S` splits, icon-only tools that name
  themselves on hover. **Picks are a set** (`cut_picks`, 2026-10-15): click
  replaces, ⌘-click toggles (no playhead move), ⇧-click picks the run of kept clips from the
  newest pick through the clicked one (whatever lies between; no playhead move; a plain
  click with nothing picked), a drag from a vacant part of
  the lanes (chapter/caption/keyframe rows, clip-free stretches — the ruler stays a scrub) is a rubber band
  (`CutDrag::Band`; under 4px it is still a click = let go + seek on release),
  Backspace deletes the picks, falling back to the kept clip under the playhead, then seeks to the next kept clip after the last deletion. The footer's Delete cuts the picked set as one undo step (`Cut::merge_last_undo`), and `J` (the footer's Join button, `CutAction::Join`) makes two or more picked clips ONE clip by dropping the splits between them (`Cut::joinable`/`Cut::join`, one undo step; the joined clip stays picked). Join is dead unless the picks are adjacent kept pieces: an unpicked clip or a cut between any two of them refuses it with a status line, and GOP picks are not clips. Icons are rects and triangles (`draw_icon`): there is no path
  primitive, and `Item::TriangleDown` exists for the playhead's pin. The design's translucent tokens are baked opaque with `mix()`
  over their known ground — linear blending makes the raw alphas read far too bright.
  Not built yet: clip thumbnails, scene detection, the other three boards.
- `src/render.rs` — one wgpu pipeline for everything (rects, video quads, compare
  modes, glyphs, the logo), instanced quads in logical px. Per-video textures carry a blit-filled
  mip chain (4K fit-to-window without shimmer). Bind groups are cached per (A,B) texture
  pair; keyless items (rects/text) ride the current batch. `TextItem` carries
  align/valign/tracking and an optional rounded chip: the renderer owns the font, so
  it MEASURES each run — never estimate glyph positions app-side (`MONO_ADV` exists
  only to step *between* runs). The **wordmark** (`assets/logo.png`, the SLOT —
  currently a straight copy of `assets/logo/logo-05.png`; an alternate becomes the
  mark by `cp`, since the trim below makes its margins irrelevant) is
  `include_bytes!`'d and decoded with the `png` crate — the Dock icon goes through
  AppKit, but a texture needs the pixels in-process — into a mipped texture bound at
  slot 5 of EVERY bind group, so `Item::Logo` needs no batch key of its own. The
  renderer owns the image, so it MEASURES it: `decode_logo` takes the alpha bounding
  box and hands `App` the trimmed aspect plus the uv rect to draw, so the launch
  layout doesn't inherit whatever margin the export left (the exports carry
  uneven transparent padding — drawn whole, the mark sits visibly off-centre in its
  own box). Same rule as
  text: never estimate what the renderer can measure.
  The **launch plate** (`assets/banner/background-02.png`, the brand's bare grid-floor
  ground) is baked in the same way and bound at slot 7 of every group, and it is
  measured the same way too: `decode_plate` takes its BRIGHTEST ROW as the horizon and
  hands `App` that v, so a different render in the slot moves the launch layout with it
  instead of needing a hard-coded fraction. Modes 10 (the plate), 11 (the mark projected
  onto its floor) and 12 (the mark as a soft shadow) are keyless for the same reason
  mode 7 is.
  **The plate moves** (2026-09-23): `assets/banner/background-02-loop.mp4` plays as
  the launch floor — `App::tick_backdrop` runs its own `Player` and its own clock
  while there are no clips (a loaded clip drops the decoder), wraps with an exact
  seek to 0, and hands each frame over as `FrameDesc::plate`; `Gpu::upload_plate`
  rebuilds the plate texture at the video's size on the first frame, and main re-reads
  `plate_size` after it. The redraw is paced by `redraw_at` at the clip's fps, not
  the display's. The still PNG stays baked in: it's the horizon measurement (same
  scene, same lit line) and the fallback when the video is missing or fails. The loop
  file is DERIVED from the camera move `background-02.MP4`, whose last frame doesn't
  match its first: its last second is crossfaded into its first —
  `ffmpeg -i background-02.MP4 -filter_complex "[0:v]split[a][b];[a]trim=start=1,setpts=PTS-STARTPTS[main];[b]trim=end=1,setpts=PTS-STARTPTS[head];[main][head]xfade=transition=fade:duration=1:offset=3.0417,format=yuv420p[v]" -map "[v]" -c:v libx264 -crf 18 -preset slow -g 24 -movflags +faststart -an background-02-loop.mp4`.
  The bundle carries it as `Contents/Resources/background.mp4` (build-app.sh); a bare
  binary finds it in the source tree (`backdrop_path`).
  The surface is **opaque** (`with_transparent(false)` in main.rs, `Opaque` alpha
  mode). It used to be transparent, the desktop showing faintly through the letterbox
  and the launch window; dropped 2026-09-23. `FrameDesc::clear` still carries an alpha
  (now 1) for the plumbing that remains.
  The **floor reflection is hard-light blended** onto the plate IN the shader: fixed-
  function blending can't read the destination, but the plate is our own texture, so
  mode 11 samples it where the fragment lands (the plate's rect rides the uniforms,
  `Uniforms::plate`) and writes the blended result. That's also why `LogoFloor` is
  pushed straight after `Plate`: what's under it must BE the plate, not the plate
  under the vignette.
- `src/shader.wgsl` — modes: 0 rect, 1 tex, 2 delta, 3 split, 4 checker, 5 blend,
  6 glyph, 7 logo, 8 mask, 9 triangle, 10 launch plate, 11 the wordmark projected onto
  the plate's floor, 12 the wordmark as a soft shadow, 13 the launch overlays (radial
  vignette / scanlines). Mode 11 inverts a pinhole
  projection of a plane hinged at the horizon and tilted 72°, so a screen row becomes a
  distance along the ground — the same hyperbola that makes the grid converge, which is
  why it reads as light on a floor rather than a mirror on glass. It samples an EXPLICIT
  LOD: implicit derivatives are illegal in non-uniform control flow (a switch arm is
  exactly that), and the blur toward the viewer is wanted anyway. Mode 0's `pad` is
  four-valued: 0 none, 1 fade up (the bottom-anchored scrim), 2 fade down, 3 fade out
  to both sides (the Splash foot's hairline). The reflection deliberately does NOT follow the
  card's dark ripple/falloff group (tried 2026-09-23: the mirrored tagline under the
  real one read as weird) — it stays a faint banded mirror. Dark overlays the card
  specifies in CSS alphas are lifted to `1 − (1 − a)^2.2` (and the white scanline cut
  to ~0.012) because blending here is linear-space. Textures are sampled unconditionally then selected (uniform-control-flow
  rule), `mode` is a flat varying. Mode 0 is an SDF rounded box with `fwidth`-based
  1px AA, an optional border (colour smuggled through the unused `uv` slot) and a
  bottom-anchored scrim ramp. **UI colours are authored as sRGB hex and decoded by
  `ui_color()`** — the surface is `*UnormSrgb` and re-encodes on write, so a raw sRGB
  value lands pale. Same reason panel/scrim alphas run high (0.8–0.97): blending is
  linear-space, so 0.6 alpha barely dims bright footage.
- `src/text.rs` — ab_glyph over system fonts (SF Mono/Menlo/…), 2048² R8 shelf-packed
  atlas, glyphs rasterized at physical px and drawn at logical size, optional tracking.
  New glyphs upload as their own rects (`pending`), never the whole atlas. The atlas is
  NEVER reset mid-frame — earlier text in the frame has already baked its UVs — so a
  full atlas refuses the glyph, memoizes the miss, and `begin_frame()` wipes at the next
  frame start (then the renderer re-uploads the whole texture).
  The system mono fonts have NO media-control glyphs (⏮ ⏸ ⏭ ⏎ render as nothing) —
  use the geometric block (◀ ▶ ●) or draw the shape from rects.

## Design source

**Every screen is in Figma**: [Abner — Screens](https://www.figma.com/design/a5aV8WGfzSy9nWBea6Oqyb)
(launch + drag-over, Single, Side by side, Difference, Mask, Crop, and the component
board), rebuilt as editable layers from this code on 2026-09-28. **[FIGMA.md](FIGMA.md)
is the design ↔ code contract** — read it before implementing from Figma: tokens are
`app/mod.rs` consts mirrored as Figma variables (alphas differ — linear vs sRGB blending),
components are `build_*` functions, and MCP-generated React/CSS is a spec, never code.

The loaded workspace implements the approved Superdesign draft
`https://p.superdesign.dev/draft/2e39910e-e4b1-4236-bc2f-c1e0d5ce6f0c`
(local reference: `.superdesign/proposals/canvas.html`). It replaces the old 2a
Instrument HUD: no giant letter, Sources/View headings or fading transport.
The canvas surround is #1d1b1b; controls use neutral #1a1a1a fills and #d1d1d1
selected text. The user-requested negative border width is represented as no border.
The source palette starts #61b5ee, #e6ac69, #b89ae8 and repeats after nine slots.

**One clip is enough to play**: `App::ready()` is "any video", a lone clip lands in
slot 1 and `shown_mode()` draws it plain while keeping the selected comparison mode
for when another clip arrives. The whole empty window remains the drop target.

The launch window is the design system's **`Splash`** surface (Abner > Components >
Splash, in the Claude design system at `claude.ai/artifact/CqpfyGsUrKR6f7ZeV9fAdV`):
the brand's grid-floor plate under a radial vignette, the mark standing on its measured
horizon with the card's three stacked shadows and a floor reflection, a 3px scanline
over the art, a `READY` lamp level with the traffic lights, and the foot on the near
floor (hairline, instruction, formats between a blue and a red tick). The card's geometry notes
and `app/mod.rs`'s launch constants are the same numbers, so change them together. Under
900×520 it falls back to the bare mark on the flat clear — the card's own rule, because
below that the plate's vanishing point leaves the frame. The shadow is the single
documented exception to the brand book's "no drop shadow on the lockup".

**The palette comes from the logo, not the mock.** 2a's lime (#a6e22e) read as a
different product next to `assets/logo.png`, so `ACCENT` is the mark's upper bar
(#006dcf, lifted to #1580de — the bar itself clears only ~4:1 against the HUD's black,
under the bar for 10–11px mono). The lower bar (#e71b24) was `ACCENT_B`, slot B's
colour on the old launch zones; it went with them. The launch window's wordmark is the logo IMAGE, not type — it already carries
the "VIDEO QUALITY TESTING TOOLKIT" line that used to be a second text run.

### Drawing Figma controls with figleaf

Controls designed in Figma are drawn with the figleaf library (`../figleaf`, a
path dependency; its README's "Using figleaf in an app" is the guide), not as
more `Item::Rect`s. The shared surfaces already are: `src/canvas.rs` (grounds,
button bar), the rail and Process switches, the Export page. Reach for it
when the design has what a rect only approximates: an OUTSIDE stroke, an inner
shadow, a gradient, round-capped lines, a text effect.

- **In the draw list:** `Item::Shape(figleaf::Shape)` and
  `Item::Label(figleaf::Text)` are painted in list order and respect
  `Item::Clip`. `render.rs` owns the figleaf renderer and its CoreText fonts;
  font slot 0 is the bundled header face, 1 is SF Pro Medium (wght 510, bundled
  fallback); read the `figleaf header and interface fonts` block there for the
  rest before relying on a slot.
- **Whole pieces: the Figma plugin.** `../figleaf/plugin` shows Rust for a
  selected frame (Figma Desktop: Plugins → Development → figleaf — Rust). An
  agent cannot click it: ask the owner to run it and paste the result, or read
  the values with `use_figma` and write the calls by hand, as figleaf's
  `examples/abner_button_bar.rs` does. Put exported code in its own module,
  regenerate rather than hand-edit it, and place it with
  `Canvas::append_at(piece, [x, y])` (it always draws at the origin).
- **No adapter from an exported `Canvas` to `Item`s yet.** Write one small
  function (loop `canvas.items()`, push `Item::Shape` / `Item::Label` clones)
  and reuse it, not a copy per call site. `Composite` and `Masked` items
  (opacity groups, blend modes, blurs, masks) have no `Item`: refuse them or
  hand-write that piece. Exported `fonts` indices must be mapped to the slots
  above.
- **Blending:** the surface is sRGB with premultiplied alpha and figleaf
  blends translucent colours in linear light. Opaque colours copy from Figma
  1:1; translucent black is corrected by figleaf; write any other translucent
  fill as the opaque colour it makes on its ground, as the rail switch and the
  button bar do.
- **Layout:** figleaf's solver is fine for one control's own row (the embedded
  editor's button row); hit targets are its solved rectangles. Everything else
  stays explicit geometry shared by drawing and hit testing.
- **Check it:** look at the running window beside Figma's export of the frame,
  and read the log for `figleaf left out item` lines; nothing is dropped
  silently. Do not call it Figma-accurate until that comparison was made.

## Rules

- `cargo test` generates tiny ffmpeg test clips; the suite covers master-clock
  draining, exact seek, two-player sync, framestep adoption, reader-thread cleanup
  (condvar-parked, and a source that cannot be read), and the
  redraw cadence (`schedule::tests`), crop drags and the paired crop export, and
  slot-filling drops (0 → 1 → 2 → 3, asserting
  a lone clip plays, the clock rewinds and the streams stay inside a frame period of each other).
  Keep it green — sync IS the product.
- Building needs no ffmpeg headers or libraries: decoding is FilmCraft's pure-Rust codecs,
  git-pinned in `Cargo.toml` to a fork revision one commit past switchblade's (it carries the
  VP9 and AV1 VideoToolbox decoders until storytold/filmcraft#2180 and #2608 merge, and on
  top, branch `abner-hevc-main10`, `VtProfile::HevcMain10` for the export's Main 10, and on
  that, branch `abner-video-times`, `MediaSource::video_times` for the frame grid; move the
  pin to upstream `main` once all of them are there, together with switchblade's). Startup probing, preview
  color validation, thumbnails and waveform decoding need no FFmpeg/FFprobe process.
  Native export, text subtitle extraction and decoded-frame inspection live in `src/media_io.rs`;
  see `docs/NATIVE-MEDIA.md` for supported containers/codecs and preservation limits.
  Timeline packet/chapter/stream metadata is native too; AVI/MXF/MPEG/Y4M/APV adapters
  live in `src/media_packets.rs`. There is no production FFmpeg/FFprobe process. The other non-obvious dependencies are
  `png`, for the wordmark texture, and Git-pinned Frontload (`mkv::edit` re-exports fastmkv), which
  writes Matroska exports' global tags and display rotation after the mux and reads Matroska
  sources' tags. Track names, track and chapter tags and attachments come from the Filmcraft demuxer
  and are appended by `mkv_append` (after `remux_mkv` for packet-copy and crop exports, after
  `MkvSink`, which writes a processed export's Matroska directly with no MP4 in between), which lists every element it appends in the SeekHead
  (`index_appended`) — an element after the clusters that the index does not name is
  invisible to ffmpeg and players. Exports read subtitles and tags once from the ORIGINAL source
  (`subtitle_tracks`, `source_meta`) whatever the video goes through. Encoding exports encode
  audio beside the video (`AudioFeed`: a thread per stream, packets written once the video
  reaches their time), never after it.
- **`./packaging/build-app.sh [--open|--install]` builds `Abner.app`** — switchblade's
  recipe: release build, `assets/app-icon.png` → `AppIcon.icns`, `Info.plist.in` with
  version + a NUMERIC build stamp (`CFBundleVersion` = UTC `YYYYMMDD.HHMMSS`; the git
  hash rides in `AbnerGitHash` — when two bundles share an id `open -a Abner` goes to
  the higher version, a hash parses as ~0, and a stale cargo-bundle leftover in
  `target/` answered for the installed app and exited with usage; `--install` also
  unregisters the build-tree twin), every non-system dylib copied into `Contents/Frameworks` with
  load paths rewritten to `@rpath` (none, since the FilmCraft player; the step stays for
  whatever a future dependency brings), ad-hoc codesign (mandatory on Apple Silicon after
  `install_name_tool`), then `lsregister -f` so an in-place reinstall doesn't keep the
  old icon. `CFBundleExecutable` is a thin launcher that prepends the Homebrew bin dirs
  to PATH for compatibility with explicitly bundled diagnostic tools; media I/O needs
  no helper executable. **Open With / double-click** is `src/open.rs` + `src/open_shim.m` (switchblade's,
  compiled by `build.rs`): LaunchServices delivers opened files as an Apple Event, never
  argv, and winit 0.30 panics if its `NSApplicationDelegate` is replaced, so the shim
  grafts `application:openURLs:` onto winit's delegate class before the run loop starts.
  Each Finder selection drains as one `open::Request`. An empty window takes the
  selection. If the active window already has sources, `Desktop` creates another
  `Runner` on the same event loop. Each owns its app, GPU surface and decoder wakes.
  The native Window menu lists each document by its clip names.
  `--reuse-window` or `[window] reuse_window = true` appends to the active window.
  `--new-window` restores the default. The picker adds to the window that opened it. A window
  drop onto the sources rail (`App::over_sources`, pointer read from AppKit by
  `Runner::drop_point` — winit gives no cursor during an inbound drag) adds;
  anywhere else it also retains existing sources. No modifier is read. **The native menus** (File · Edit · View · Frame, and Mask while a mask is being painted: `App::mask_menu` is `None` = hidden, its Import/Export panels run in the runner via `Cmd::ImportMask`/`ExportMask`) are the same
  shim: `ab_sync_menus` builds them once and re-derives every item's enabled/checked
  state from `App` on each `about_to_wait` (never from clicks); a pick queues an
  `open::MenuAction` or a view request, applied on the loop. Frame > Copy Frame
  as PNG reads the shown frame from the player's cache (`Player::frame_at`), encodes
  RGB on a worker, and the runner sets the pasteboard (`ab_copy_png`) — AppKit's, so
  `App` only hands back bytes (`take_frame_png`) and shows a 3 s `notify` line. The plist's `CFBundleDocumentTypes` are the other half; without
  the handler, declaring them makes AppKit's `NSDocumentController` answer with "Abner
  cannot open files in the “MPEG-4 movie” format".
- Verify visual changes with a targeted window capture, never by injecting global
  keystrokes — a `--view` flag exists so every mode is reachable from the CLI.
  `scripts/window-id.swift` prints the window id:
  `screencapture -x -l "$(swift scripts/window-id.swift | head -1)" shot.png`.
  `ffmpeg -f lavfi -i testsrc2=size=1280x720:rate=30 -t 6 -g 30 a.mp4` makes a clip
  (vary `eq=brightness` for a B that actually differs).

## Container layout: index and metadata up front (firm rule)

Rob's decision, 2026-12-16. Every file Abner writes keeps its index and metadata at the
**front**, in space reserved for them, even where common muxers (ffmpeg, mkvmerge) put them at
the end by default. A few KB to a few MB per file is a price worth paying for:

- **Fast seeking on slow drives.** A reader must find the seek index in the file's first bytes.
  An index at the tail costs a far seek before the first real one, which on a network share or
  a spinning disk is the same stall as an MP4 without faststart.
- **Fast metadata edits on large files.** A tag, title or chapter edit must fit in padding left
  for it, so it rewrites a few KB in place, never the whole file.

How each container does it:

- **Matroska:** `MuxOptions::reserve_bytes` reserves a Void after `Tracks`; `finish` writes the
  Cues there, and `mkv_append` puts Chapters and Tags in the Void left after them
  (`front_index::mkv_place_front`); what is left over stays as room for edits. Sized by
  `front_index::mkv_reserve`: 64 KiB plus 24 bytes a cue point (a keyframe every half second, or
  every frame for all-intra video like ProRes). Only what does not fit (and attachments, which are
  streamed from the source) goes after the last Cluster.
- **MP4/MOV:** `WriterOptions::reserve_moov` reserves a `free` box after `ftyp` (ffmpeg's
  `-moov_size`), sized by `front_index::moov_reserve`: 64 KiB plus 16 bytes a sample (a 10-minute
  H.264/AAC export measured 3.9). The chapter and tag passes (`finish_mp4`) rebuild the `moov`
  after the media, then `front_index::seat_moov` moves it into the reserve with a `free` box after
  it, moving no media. If it does not fit, `seat_moov` shifts the media forward and patches the
  chunk offsets: the fallback, never the plan.
- A **partial** file (an export still running or stopped) has no index yet. It must still be
  valid up to its last whole cluster, with a true `Info/Duration` (see `LiveFile`). MKV is the
  format that can be read while exporting; MP4/MOV cannot be read until finished (fragmented MP4
  is ruled out).

Do not "save" the reserve, move the index to the end, or drop the padding to match another
tool's output. A new container writer follows the same rule.

## External processor boundary (firm rule)

Committed Abner files must not name, depend on, document, or contain implementation
knowledge about external processors or their repositories. Generic examples and
builtins may be exceptions. Runtime registries may retain and expose complete
processor information. Generated composition manifests, launcher source, lockfiles
and provenance containing external processor identities live outside this repository.
The normal executable supplies an empty registry to the library's `run` entry point.
**Previews run at the source's native size** (2026-10-26; the 640×360 proxy
made every plugin read as a quality loss): `processor_gui::render` decodes at the
clip's display dimensions and `processors.preview_cache_mb` (default 1024) is the
whole memory rule — processed frames per section, frames kept across the timeline (only
the output is kept; the Source view is the display player's frame, audit P6).
Processing preview/export now use `Player::spawn_native` and `take_next_native`:
FilmCraft planes, bit depth and color metadata stay native through the cache;
shared format negotiation converts only at plugin/geometry/sink boundaries.
Before/after display textures remain RGBA8. Ordinary playback/thumbnails keep
the optimized display reader. Native processing requires matching source geometry;
it never falls back to an 8-bit display fit. Cache accounting uses actual plane
bytes with the existing minimum budget.
**Retiming previews** (2026-11-01): a stage that changes the frame rate declares it
with `Factory::output_rate(settings, input) -> Rate` (identity by default; a
`[num, den]` rational) and emits frames on that grid in any time base (the host
converts to µs). `render` then pairs each output frame with the LATEST original at
or before it instead of requiring the input's timestamps; a render at the playhead
returns every output frame its source frame owns. The page asks the chain's rate on
the UI thread (`update_rate`, `try_lock` on the registry, which a preview or export
worker holds only while it creates its sessions and source: `RegistryAccess`, never
for the length of a job) and steps, scrubs and picks the shown frame (`Panel::shown`, the output
frame whose span holds the playhead) on the OUTPUT grid, while `source_seek` sends
the players half a source frame before the original that precedes the playhead —
so an exact seek lands on it — and the clock stays on the output time.
**Progress has two levels** (2026-11-17): plugins report `FrameProgress` (the
whole current call's steps, via `set_frame_progress_reporter`); the host owns the
total and folds the frame in (`abner_processing::progress`, never backwards, capped
below a delivered frame). Phase-local `Progress` is detail text only — it never
drives a total bar (that was the "100% while still rendering" bug). A stage that renders a buffered batch in one call sets
`FrameProgress::frames` to the frames that call returns, so the total covers the batch
(Astra: eight frames per call) instead of sitting on one frame's share. Every wrapping
`Session` must forward BOTH reporter setters, and `reset`.
**Held-back frames** (2026-12-08): a batch a call returns is bounded (512 MiB in an
export, `processors.preview_cache_mb` in a preview, `--memory-mib` in the CLI), and a
model that renders a long chunk in one pass finishes more than that at once. Such a
session returns the first frames from the call and queues the rest; `Session::drain` /
`drain_video` (no frames by default) return the next of the queue, and every caller of
`process*` and `finish*` drains every stage until it is dry before the next input
(`FormatPlan::drain`, `drain_native`, `drain_stage_native`, `drain_chain`,
`Chain::drain`, `Chain::drain_video`). The queue is first in, first out, so order holds
through later stages. Every wrapping `Session` must forward `drain` and `drain_video`
too: one that does not loses frames without an error.
**Sessions are kept** (2026-11-22): a processor whose session implements `Session::reset`
(discard buffered input and temporal state, keep the model, hand out a fresh cancellation
token; default `false`) is created once per processor, settings and input size, not once
per kept range or Render press. `abner_processing::reuse::Pool` holds them on the thread
that runs them (the export's chain thread for one job; the preview worker between renders,
settled after each and cleared by `Panel::release_sessions` when an export starts or the
clips go). The worker keeps its host decoder the same way (`Kept::decoder`,
`Source::open_kept`), and a segment render decodes and prepares on a reader thread through
the export's `media_io::Prep`. The pool keys the UNBOUND session; spatial inputs are bound per job
(`abner_processor_api::bind`), so editing a mask does not recreate a model.
**Settings explain themselves**: a property's `description` is its hover tooltip,
and `oneOf: [{const, title, description}]` names and explains each choice of a
selector (plain `enum` still works); the tooltip is the setting's text then the
current choice's. Long text is wrapped by the renderer (`TextItem::wrap`, measured
like `max_width`), never app-side.
**Downsize input** (2026-11-06; Topaz's "Focus Fix" is exactly this, not a model:
since Video AI 4.1.0 it shrinks the input to 50% / 25% and runs the chosen
enhancement model's 2x / 4x network back to size): a processor declares its
integer upscales with `Factory::scales() -> Vec<ScaleOption>` (factor + the
settings overlay that selects it, `{"scale": "2x"}` say); for a stage that
declares 2 or 4 the panel leads its settings with a host-owned "Downsize input"
row (Off · 1/2 · 1/4, only the factors declared), kept in the settings object
under `DOWNSIZE_KEY` (`$downsize`) and stripped by `split_downsize` before any
plugin sees it (`chain_rate`, `render`). `render` creates the session at
`dims / factor` with the overlay applied and wraps it in `Downsized`, which
shrinks each frame with `resample::spline_resize_rgb16` — swscale's spline
(`SWS_SPLINE`, what Topaz's export graph sets) as a float separable kernel,
verified against ffmpeg's own scale to within an LSB or two; its parity test
needs `full_chroma_inp`, since swscale otherwise halves RGB chroma on the way
in. The before stays the untouched source; the caption says "input downsized".
Refused with spatial inputs.
**Previews pane** (2026-11-20; "Renders" until 2026-12-13): the Process rail lists retained renders for the
focused source only (`visible_renders`), newest first, with atlas thumbnails.
Counts, scroll bounds, clicks, deletion and keyboard cycling share that filter.
`open_render` restores chain order, switches, settings, focus, playhead and output
rate; it cannot switch source files. `viewing_frames` resolves selected pixels in
the active cache or stash, so earlier spatial inputs remain reviewable during a
new job. Output at overlapping timestamps keeps separate render IDs within the
shared cache budget. Completed snapshots persist in the per-source disk cache (`processor_gui/preview_disk.rs`). Reopening a clip restores the thumbnails, and selecting a row loads its retained output pixels. `prune_renders` keeps disk-backed rows after RAM eviction.
Changing settings clears the review selection but does not cancel running work.
A job keeps its input snapshot and publishes under `render_key`. Another Render
press preempts it and queues it to restart; Cancel, deletion or abandoning the
source set stops work. The running row can show already-delivered frames.
Completion autoplays only if that render is still selected. The 1f · 5f · 1s · 5s
buttons choose preview length; Render segment runs to the segment/cache limit.
`loop_range` and timeline marks use the same selected cache as the displayed image.
Add Processor omits spatial controls until the processor is added. Missing required
masks show 􀇾 on the processor row and mask tile; either opens the mask editor, which
works in place (`App::inplace_mask`: tools on the bar under the picture, the settings
column as the mask panel, the view kept; HISTORY 2026-11-22), and Save clears both
warnings (it only stores the mask: rendering is Preview's, Rob 2026-12-19). Its bar is the same in Manual and Automatic: Undo, Redo
and Reset lead (Reset = the mask this input first opened with since the clip loaded, its
binding else the sidecar: `MaskState::loaded`, one undo step), Cancel and Save close it
(Save dead while nothing is painted: an empty mask is no mask, so it is never stored and
`processor_gui::has_mask` gives no tick for one); a detection under review swaps that pair
for Discard | Apply (Apply adds it), and the canvas label reads AUTOMATIC MASK RESULT. One
2px `ACCENT` ring goes round the picture and its bar together, inside their edge (the page frame
clips outside it). Paint | Erase is the Manual column's picker; Manual's Overlay · Mask · Hidden is
the canvas's view selector (`Canvas::selector_buttons`, `mask_view_buttons`), since it changes the
viewport. Autodetect's band and frame ticks sit above the seek track, clear of the timecode. Leaving it with strokes pending (Esc, M, a tab, another
card) asks on the same bar first (`guard_leave`). `--processor-mask` opens it for
captures, `--processor-mask-ask` with that question up. Autodetect there is a sub-mode
(`autodetect_setup`): the setup in the column, the range on the Process transport, the
run is the column's Detect (on the bar only while the column is slid away), and the result is held
as an orange proposal decided on the bar's Discard | Apply, with no second run (the same settings
find the same pixels); the bar carries its sensitivity (0–200%: past 100% the cutoff falls by a fifth
a step over the evidence already kept, `watermark::evidence::cutoff`) and edge offset
(`Detection`); `--processor-autodetect[-run]` reach it. The panel is `app/mask_panel.rs`
(Figma Abner v2 876:7536 / 876:7770), titled Edit Mask: an Automatic | Manual picker (`Action::MaskMode`,
the joined `segmented` control; the tile and Autodetect open Automatic, Paint mask / M Manual)
over the brush or the autodetect setup; a miss is `detect.miss`, a message that leaves the setup live;
a `<name>.mask.png` sidecar is the starting mask (`sidecar_mask`), bound to every mask input of a stage in the strip as soon as it is there, before any editor visit (`seed_sidecar_masks`, once per source, stage and input, so a cleared mask stays clear), one layout (`manual_layout`, `auto_layout`) for
drawing and hits. Scrubbing in the editor seeks to KEYFRAMES unless the target is cached
(one mask on every frame: the picture only needs to be near), and the clock adopts the
keyframe so a Preview after Save renders what is shown. Later stages can edit source-based inputs, but
rendering spatial bindings still requires the first enabled stage.
The generic API lives in `crates/processor-api`; processor implementations are
maintained independently. **Nothing is linked into Abner** (Rob, 2026-12-19: "unlink
the compile-time plugins, in favor of using dylibs for now"): every processor is a
**plugin library** (2026-12-17, docs/DYLIB-PLUGINS.md). **`cargo build-plugins`** (alias →
the committed, generic helper `tools/build-plugins`) scans the gitignored `plugins/`
directory, writes a `cdylib` shim per crate (`export_plugin!` on its `factories()`) in a
generated workspace under `plugins/.build` (own `[workspace]`, own lockfile seeded from the
root one, so the root `Cargo.lock` never learns a plugin's name), and builds them into
`target/<profile>/plugins` beside the binary with the user's `cargo build` flags
(`--dylib <name>` picks some; `--install` targets `~/.config/abner/plugins`). Cargo cannot
do the discovery itself — config `include` cannot add dependencies, and manifests take no
globs — which is why a helper exists. It sources each plugin's `abner-bundle.sh` `build`
phase before compiling (a native runtime prefix, say), and warns about a plugin link whose
target has no `Cargo.toml` instead of skipping it silently. `src/lib.rs` owns the module
tree and window loop; `src/main.rs` passes `run` an empty registry. `run` loads
`ABNER_PLUGIN_PATH`'s libraries (unset: `<exe>/plugins`, then `~/.config/abner/plugins`; a
bundle adds `Contents/PlugIns` last) through `crates/dylib-plugins` (`export_plugin!` in
`processor_api::dylib` is the whole library side). Same-toolchain Rust ABI, checked by
`abi_fingerprint` at load; every call is `catch_unwind`-guarded inside the library
(`dylib::Guarded`), so a panic never crosses. Debug builds poll and reload
(`ABNER_PLUGIN_RELOAD`); libraries are never unloaded, and `Panel::sync_catalog` plus the
generation in `chain_key` move the Process page onto the new code. The headless CLI is
`crates/processing/src/bin/abner-process.rs` (`cargo process-cli`), loading the same
libraries. **Builds** (2026-12-19, Rob): `cargo install-plugins` builds every `plugins/`
entry into `~/.config/abner/plugins` (a hook's staged native libraries go in
`<library>.runtime` beside it), `cargo app` is build-app.sh, `cargo app-with-plugins`
bundles those libraries into `Contents/PlugIns`, and `build-app.sh --with-plugins` builds
this checkout's `plugins/` as libraries and bundles just those (`tools/app`, aliases in `.cargo/config.toml`).

## Product boundary: experiment workspace

Never introduce a user-editable node canvas. This app is a fast, powerful,
extensible notepad for video experiments and clean editing. An ordered processing
strip may show sequence and open editors, but it is not a free-form graph editor.
Keep edits non-destructive wherever possible; expose compression, stream-copy and
re-encoding decisions directly rather than hiding their consequences. Users are
expected to understand video compression.

## Export queue and incoming sources (2026-11-15)

Finder opens use the window policy described above. When reuse is enabled,
Finder opens retain the existing source list and select the first arrival. File
drops and the in-app picker always retain sources in their receiving window.
Source thumbnails offer Figleaf Duplicate/Remove buttons on hover.
`export_page::Page` retains per-job snapshots in its session queue across source
changes; one worker runs at a time, and completed outputs have their own Player
for full-file review. A processed export runs on three threads (reader: decode, crop,
convert to the first stage's input; chain: the processors only; writer: RGBA, encode,
mux, `emit`), so `emit` must be `Send`. Host conversions are rayon-parallel and must
stay bit-identical (`print_conversion_digests`). The HEVC target defaults to 40 Mbps; an explicit bitrate
forces conversion even with no processing stages. Copy is a separate selection.
