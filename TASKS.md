# abner — open work

Numbered for reference; order is priority. Move a task to [HISTORY.md](HISTORY.md)
when it lands (keep its number there so old references still resolve).
Effort estimates come from the 2026-09-04 comparison against switchblade.

19. *(done 2026-09-20 — mask painting; see HISTORY.md)*

## Now

1. *(done 2026-09-04 — see HISTORY.md)*
2. *(done 2026-09-04 — see HISTORY.md)*
3. *(done 2026-09-16 — see HISTORY.md)*
24. *(done 2026-12-13 — see HISTORY.md)*

## Next

23. **Spatial input persistence and intermediate stages.** The first implementation
   is in [SPATIAL-INPUTS.md](docs/SPATIAL-INPUTS.md). Persist source crops and plugin
   image/mask bindings with a complete project, add mask import, and provide a
   stage-input preview before allowing spatial bindings after an enabled upstream
   processor. Current bindings are static and session-local; timeline crops are
   already saved with the edit.

20. **Three-stream cold seek on FilmCraft.** `benchmark_three_4k_players` (cold exact
   seek to 3.5 s in a 4 s 4K H.264 GOP): one player lands in 690 ms against the libav
   player's 824, three players in 947 against 861 (interleaved medians, 2026-10-21). The
   contention is between streams, not per stream, and it is not rayon (capping its pool at
   2 / 4 / 6 threads is slower at every setting). Suspects: FilmCraft's VideoToolbox output
   copy on the session callback threads, the GOP cache storing every decoded picture of the
   decode-forward as planar frames (allocation churn under three sources), and our RGBA
   buffers (696 MiB resident for three players against 490: the rewind window plus
   decoding ahead to the budget). Profile with three sources before changing anything.
   2026-10-27: [profile and reproduction](docs/SEEK-PROFILING.md) added. On an M4 Pro,
   interleaved release medians are 388/618 ms (one, FilmCraft/libav) and 534/795 ms
   (three): the latency crossover did not reproduce. Three-stream peak RSS is
   3435/901 MiB; FilmCraft retains 2278 MiB of planar pictures in addition to RGBA.
   Callback copy is the leading measured cost; pool allocation/lock and GOP insertion
   time are small. No decoder policy or budget change; investigation stays open.

22. **Cheaper reference decoding in FilmCraft.** A cold seek still decodes and copies
   every picture from the keyframe to the target (see HISTORY 2026-11-02 for figures).
   Two upstream-shaped wins: don't copy/deinterleave VideoToolbox output for pictures
   that are only references (the profile's biggest measured cost), and skip
   non-reference samples before the target — `GopCache::frame_late` already skips
   disposable samples before `late_before`; check whether `FrameRequest` can pass the
   target as `late_before` from Abner (the rewind window would then need its own decode
   after landing).

26. **One job service for the process** (approved 2026-12-12, REWRITE-TASKS R60).
    Long-running user work belongs to the process, not to a window: a `Jobs`
    service owned by `Desktop` (`lib.rs`, beside the shared `registry`). A window
    submits a `Recipe` (`encode_recovery`) and gets a job id; closing a clip or
    window never stops a job. The service runs up to `[jobs] parallel` jobs at
    once, in submission order: a new key in `abner.default.toml` with its
    `config.rs` field and range check (default 1, today's behaviour; 1 to 8). The
    preview releases its processor sessions before any job starts
    (`release_sessions`). The Export page's per-window queue moves onto the
    service, and every window's Export page shows the whole queue in order with
    the jobs it submitted marked. Keep the boundary data only: a `Recipe` in, an
    id and progress and result events out, no window or GPU state, and no
    assumption that the submitter is a local window. Abner is meant to serve other
    Abner instances over the network one day, and a remote peer can only submit
    work described by data. Build no networking for it now. Needs REWRITE-TASKS
    R8 (jobs wake the loop).
27. **Move the window-owned long work onto the job service.** The timeline's
    export and GOP repair (`Cut::start_export`, `start_encode`), the crop export
    (`App::export_crop`), and every `source_copy` path
    (`export_timeline_metadata_clips`, the three in `copy_source`,
    `save_metadata_changes`). Results go back to the window that submitted them,
    found by window id, if it is still open (`OpenExportAsSource`,
    `OpenExportsAsSources`, `OpenCopiedSource`); otherwise they stay in the job
    list. A metadata save's `RefreshSource` goes to every window showing that
    path. The mask save and Copy Frame as PNG stay window-owned `Job`s
    (milliseconds; the mask's pixels live with the clip). Carry these over from
    R60: `copy_sibling` writes straight to its final `…-copy` name, so anything
    that stops it must remove the partial file; never check a cancel flag inside
    publishing (`publish_by_rename` claims the name with an empty file first, and
    the metadata save's last `rename` replaces the source); a stopped export
    keeps its working file and recovery record, and the job list is where the
    user discards them.
28. **Quit and recovery at the process level.** Quitting asks only when a job is
    running: quit and offer it at the next launch, or wait. Queued-only jobs are
    already saved on submit (`Record::save`) and come back without a prompt.
    Recovery on launch moves from each `Runner` (`recover_encodes`) to `Desktop`,
    so it is offered once, not once per window.
29. **A job list in the Window menu**, each job with its progress, next to the
    windows' entries. A dedicated Jobs window only if this and the Export page
    queue turn out to be too cramped: it costs another `Runner` and GPU surface.
30. **Background reads stop with their owner** (REWRITE-TASKS R53, question 1).
    The timeline scan and re-scan, the key index scan, and both thumbnail workers
    ignore the `Job` flag they are given: they run through `fc::deadlined`, which
    makes its own flag and raises it only at the deadline. Let `deadlined` take the
    caller's `Cancel` as well, then pass it from `cut::scan`, `cut::keyframes` and
    `recent::decoded`. Give `media_io::cues` a flag parameter for the cue read.
    This also bounds the pile-up R53 found: closing and reopening a clip during a
    scan, stepping keyframes across clips, and switching the timeline's clip
    while posters decode (`CutThumbs::reset` clears the 2-job cap).

21. *(done 2026-11-05 — Process Render segment uses the preview cache budget;
    Export supports the enabled chain and selective packet copy; see HISTORY.md)*

4. *(done 2026-10-22 — coalescing decoder waker; see HISTORY.md)*
5. **Mip floor for many-up layouts.** `MIP_LEVELS = 4` floors a 3840-wide source at
   480px on the long side — fine for 2-up, but a 6-up side-by-side on a retina window
   minifies that into a ~300px cell, which is exactly the shimmer the chain exists to
   prevent. Bump to 6 (~32 KB and two tiny blits per upload). One line; verify with a
   capture of `--view sbs` on three or more 4K clips.
6. **Re-measure `QUEUE_DEPTH` at native 4K × N.** abner keeps 4 (switchblade tuned
   down to 3 for one lane). At 4K RGBA that is ~132 MB of queue per player plus the
   recycle pool, ~400 MB per pair. Measure RSS on a 4K pair and a 4K triple before
   changing; the two-player sync test's timing margins depend on it.
7. **Comment the odd-rotation fallthrough.** `player.rs` maps a non-quarter-turn
   rotation to `-1`, which falls through to no transpose. Switchblade falls back to
   software decode (which autorotates); abner has no fallback chain, so such a clip
   renders unrotated. Rare. Either document it at the match or add the sw fallback.
33. **What item 24 left on the header's rate.** R54 moved the player, frame step
    and the seek bar's snap onto each clip's real frame times (`grid.rs`). R49's
    table (REWRITE-TASKS, Phase 9) lists the rest, still on `fps`: the "frame
    before" subtractions (resume target `duration − 1/fps`, the shell's last-frame
    clamp, the cut edge's `now − 1/fps`), the frame number in the footer and the
    timeline (`(t · fps).round()`, read `frame_at` instead), `App::fps_of` (the
    FIRST clip's rate, still the step's fallback and tolerance), `split_target`'s
    `ceil(t · fps)` before the scan lands, the Process page's source side
    (`source_frame` / `source_seek` / `Panel::shown`) and the watermark plan.
    Animations still keep their own `starts` path beside `Grid`. And one check
    first: the timeline's `Cut::frames` / `keys`, the exports and GOP repair read
    the container's raw times, which keep a Matroska file's start offset where the
    player now uses FilmCraft's rebased ones, so on `offset.mkv` (R54's test clip)
    the timeline and the export ranges may sit 1.5 s off what is shown. Measure
    that before anything else here; `video_times` could serve both.

34. **[Frontload migration](https://github.com/monomadic/frontload/blob/main/MIGRATION.md) — inspection (F2).**
    Compare probe and media_metadata results
    before adopting bounded inspection. Preserve deadlines, colour declarations,
    processor checks and format fallbacks. Check VFR and item 33's offset.mkv
    across playback, timeline and export.

35. **Frontload metadata transactions (F3, after F1).** Move title, rotation,
    tags and chapters to shared transactions. Replace manual reseating in
    media_io and pipeline after testing exhausted reserve, targeted tags,
    attachments and multi-generation MKV/WebM pipeline restore. Keep stamp
    failures as warnings. Evaluate MP4/MOV embedding separately.

36. **Reversible Save through Frontload (F4).** Adopt supported crop, trim and
    rotation plans per container. Preserve sibling Save and confirmed Save In
    Place. Reopen with expandable original bounds. Check repeated edits, undo,
    sync state, packet identity, audio alignment, failure recovery and external
    playback before enabling each combination.

37. **Frontload streaming exports (F5).** Migrate remux and rendered outputs
    one mode at a time. Keep GOP decisions and checkpoints here. Test front
    indexes, conversion losses, cancellation, resume and large-file throughput.
    Preserve final validation, rejected partials with diagnostics, duration
    warnings and byte-identical copies.

## Later

38. **Shared demuxing trial (F6).** Only if the Frontload prototype is viable,
    compare exact seeks, VFR stepping, synchronized playback, cache behaviour
    and latency with FilmCraft. Retain frame timing and Main 10 support.

39. **Run a pipeline from the command line** (Rob, 2026-12-18).
    `abner pipeline run FILE…` renders a `.abner-pipeline`, an `.abner-package` or a
    media file's recorded pipeline with no app window: flatten, find the original
    (`--original`, `--search`; never a panel), check, build the `Recipe` and run it
    through the Export page's own worker, factored out so there is one render path.
    Progress on stderr by default, `--json` events for scripts, and `--window` for a
    small progress-only window (another `Runner` kind: names, stage, bar, Cancel).
    The whole plan, exit codes and open questions are in
    [PIPELINES.md](docs/PIPELINES.md#running-a-pipeline-without-the-window-planned).
    Builds on item 26's Recipe-in, events-out boundary; do it with or after 26.

8. **CoreText whole-string text stack.** Replace ab_glyph per-glyph layout with
   switchblade's `text_shim.m` + `TextRaster` trait (2026-07-29 design): real shaping,
   font fallback, ellipsis truncation, one quad per label instead of one per glyph, and
   no dependence on hardcoded `/System/Library/Fonts` paths (abner renders NO text if
   none of its five candidates parse). 1–2 days. Only worth it if the HUD grows beyond
   a fixed overlay — items 1–7 cover every actual defect without it. Bring the raster
   budget (`schedule_rasters`) across with it, not before.
9. **Modifier chords.** `main.rs` reads `logical_key` unconditionally; with ⌘/⌥/⌃ held
   macOS composes the character (⌥s → ß), so any future chord binding silently fails.
   Switchblade uses `key_without_modifiers()` plus a `ModifiersChanged` arm. ~20
   lines, on demand.
10. **objc2 0.6 / objc2-app-kit 0.3.** Five AppKit calls to migrate, but winit 0.30
    still pulls objc2 0.5 transitively, so upgrading now only duplicates the stack.
    Do it when winit 0.31 ships (0.31.0-beta.2 as of 2026-09-04).
11. *(done 2026-11-20 — strict all-target Clippy cleanup; see HISTORY.md)*
31. **Resume an interrupted encode where it stopped.** Recovery today restarts
    every job except the Matroska remux step, which continues from its
    checkpoint. Writing encodes as segments joined at keyframes (the GOP repair
    already works that way) would let a job quit at item 28 continue instead of
    restarting. Worth it once long renders are common; measure first.

25. **Restructuring, one step at a time.** [REWRITE-NOTES.md](docs/REWRITE-NOTES.md)
    says what would be organised differently; [REWRITE-TASKS.md](docs/REWRITE-TASKS.md)
    breaks it into tasks R1 to R60, each one commit, worked in the order its "Order"
    section gives (not by number). R1 to R7 and R53 are done, and R60 became items
    26 to 31 here. Item 24 above was its R49 and R54 (done 2026-12-13). Tasks marked "Owner decision", "Deferred"
    or "Gated" there wait for their condition.

## Ideas (unscheduled, from the README)

12. **Loupe** — a magnifier following the pointer showing A|B split at 4–8× inside the ring.
13. **Flicker** — auto-alternate A/B every N frames (temporal delta your eyes compute).
14. **Horizontal wipe** to pair with the vertical split.
15. *(done 2026-12-13 — heatmap delta with a legend; see HISTORY.md)*
16. *(done 2026-12-13 — signed delta; see HISTORY.md)*
17. **Gamma-space delta?** The surface is sRGB and delta/blend/checker run in linear
    light. Switchblade moved to a non-sRGB surface (2026-08); porting that would make
    `|A−B|` a gamma-space difference, arguably more perceptually uniform for an A/B tool.
    A product decision, not a fix — decide deliberately, don't inherit it.
