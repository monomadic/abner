# Restructuring tasks

These tasks carry out the recommendations in [REWRITE-NOTES.md](REWRITE-NOTES.md).
Read that file first: it says why each change is wanted. This file says what to
do. **The order to work in is the "Order" section below, not the task numbers.**

Written 2026-12-12 against commit `e88e059`. Line numbers below are from that
commit and will drift. Find things by name (`grep -n "fn activate" src/app.rs`),
not by line.

Revised 2026-12-12 after a review of both files (see "What the review changed"
at the end). Tasks added by the review are R53 to R59; no task was renumbered,
so numbers no longer run in working order.

Tasks are numbered R1 to R59. When one lands, replace its body here with
`*(done YYYY-MM-DD, see HISTORY.md)*` and add a HISTORY.md entry under the same
number, as TASKS.md does.

## How to work through this file

Do one task per session and one task per commit. Take the first task in the
"Order" section that is not done and whose "Needs" tasks are done. Do not start
a task marked **Owner decision** until the owner has answered the question it
asks. Do not start a task marked **Deferred** or **Gated** until its stated
condition is met; say so and take the next one.

### Rules for every task

1. **No behaviour change unless the task says so.** Most tasks move or rename
   code. If the app would act differently afterwards (a different status line, a
   key that now does something, a frame drawn elsewhere), you have gone outside
   the task. Undo that part.
2. **Move code, do not rewrite it.** When a function moves to another file, its
   body stays byte for byte the same except for paths that must change
   (`self.cut_drag` becoming `self.timeline.drag`, `super::` becoming `crate::`).
   Do not reformat, rename locals, reorder arms, or "tidy while you are there".
   A reviewer checks these commits by seeing that the diff is only a move.
3. **Do not change the list under "What would stay exactly as it is"** in the
   notes: the master clock, the frame cache, exact coalesced seeks, a failed seek
   failing the player, cuts as source-time ranges, the config overlay, the
   processor boundary, no node canvas, the renderer measuring what it owns, and
   `schedule.rs` owning the redraw cadence.
4. **Keep the external processor boundary** (CLAUDE.md, "External processor
   boundary"). Nothing committed may name an external processor or its repository.
5. **Run the checks before you say a task is done.** Both must pass:

   ```bash
   cargo test
   ```

   ```bash
   cargo clippy --all-targets -- -D warnings
   ```

   `cargo test` needs `ffmpeg` on PATH (it generates small test clips). If a test
   failed before your change too, say so and show the output; do not hide it and
   do not "fix" it inside this task.
6. **For any task that touches drawing or pointer handling, compare captures.**
   Take a capture before your change and after it, of each page the task touched,
   and look at both. The commands are in CLAUDE.md under "Rules" (`--view`,
   `--cut`, `--mask`, `--crop` and the other capture flags reach each state;
   `scripts/window-id.swift` gives the window id). Never inject global keystrokes.
7. **Update the notes that name what you moved.** CLAUDE.md names files,
   functions, fields and constants. If your task moved or renamed one that
   CLAUDE.md mentions, change the mention in the same commit. Search for the old
   name: `grep -n "old_name" CLAUDE.md FIGMA.md docs/*.md`.
8. **Stop and report instead of guessing** when: a step's description does not
   match the code you find; a move needs a behaviour change to compile; a test
   fails and the cause is not your edit; or the diff is growing past what the
   task describes. Say what you found and what you would do next.
9. **Do not delete tests to make a change compile.** A test that reaches a field
   that moved gets the new path. A test that can no longer be written is a
   finding to report.

### Words used below

- **One-shot job**: a worker thread that sends exactly one result and ends.
- **Streaming job**: a worker thread that sends many messages, then ends.
- **Page**: one of the six header tabs, `WorkspacePage` in `src/app.rs`
  (Sources, Mask, Crop, Timeline, Process, Export).
- **Shell**: what every page shares: header, source rail, footer, transport.
- **Survey task**: a task whose output is a short written finding (in the commit
  message or the task's own section of this file), not a code change. It exists
  because the next task's steps depend on facts that were not checked when this
  file was written.

### What was checked when this was written, and what was not

Checked in the tree: the enums and their locations, the `Receiver` fields, the
`Session` trait's methods and its six wrappers, the `Item` variants, the CLI
flags, the `App` field list, and how the loop stays awake while a worker runs.
Not checked: the bodies of `tick`, `key`, `mouse_down` and the `build_*`
functions line by line, the dependency edges between modules, build times, and
the insides of `media_io.rs` and `processor_gui.rs` beyond their outlines (R55
and R57 survey them). Tasks that depend on unchecked facts begin with a survey
step.

## Order

Structural cleanup is not the goal by itself. A known correctness bug comes
before restructuring, and the larger structures (hit list, scenarios, crates,
one text system) have to show a benefit before they spread. Work in this order:

1. **Finish the job work and say what it delivered.** R4, R5, R6, R7, R53, R8.
   R60 (the job-service design) is done: it became TASKS.md items 26 to 31.
   R8's HISTORY entry states what `Job` and `Stream` actually changed (one way
   to deliver a result and wake the loop) and what they did not (see R53).
2. **The frame grid: TASKS.md item 24.** R49, then R54. This is a correctness
   fix, the only one in this file, and it is first in TASKS.md's "Now" list.
3. **Split the large files. Low risk, and may be interleaved with any other
   step.** `app.rs`: R16 to R26, then R58. Stop before R27. `media_io.rs`: R55,
   R56. `processor_gui.rs`: R57.
4. **Shared action state for controls and menus.** R9, R10, R11, R12. Stop
   there: R13 to R15 are deferred.
5. **Prototype scenarios and the hit list.** R28; R30, R31, R32. R33 (the
   rollout) starts only when R31's stale-geometry tests pass and the owner has
   seen the pilot.
6. **Session wrapper tests.** R34, R35. R36 and R37 only if R34 or R35 shows a
   limitation worth an API version bump.
7. **Gated, in no fixed order, each only when its gate is met:** R59 then R38 to
   R43 (crates); R44 to R47 (drawing); R48 (typed time in `cut.rs`); R13 to R15
   (keys and text actions); R29 (flags as scenario steps); R50 to R52.

Finishing every task is not a prerequisite for anything. Each numbered step
above is useful if the work stops after it.

---

## Phase 1: one job type for background work (notes §5)

**Why first:** small, local, one receiver at a time.

**What it delivers, and what it does not.** One way to hand back a worker's
result, to tell "still running" from "ended without a value", and (after R8) to
wake the loop when a worker ends. It does **not** make work stop when its owner
goes away: dropping a `Job` raises a flag, and as of R3 no worker reads it
(`src/job.rs` says so on each accessor). It also adds no scheduling: "attention
owns the decoder" stays the explicit check it is today (R6). Do not describe
this phase as cancellation or prioritisation in commit messages or notes. R53
finds out which workers could honour the flag.

**Today.** Each background result is an `Option<Receiver<…>>` field with its own
`std::thread::spawn`, its own `try_recv` in `tick` or `Cut::poll`, and its own
handling of "the worker died" (`TryRecvError::Disconnected`). `cut.rs` has a
local helper `take` inside `Cut::poll` for the one-shot case. No `App` worker
wakes the event loop: the loop is kept running while one is pending (see the
`let animating = …` line in `App::tick`, about `app.rs:4514`) or the 100 ms idle
tick finds the result.

The fields, as of `e88e059`:

| Field | File | Kind |
| --- | --- | --- |
| `mask_save`, `crop_export`, `frame_copy`, `source_copy` | `app.rs` (`App`) | one-shot |
| `KeyIndex::rx` | `app.rs` | one-shot |
| `scan`, `cue_rx`, `encode`, `export` | `cut.rs` (`Cut`) | one-shot |
| `frame_rx`, `wave_rx` | `cut.rs` (`Cut`) | streaming |
| `RecentRow::workers` | `app.rs` | one-shot each, many at once |
| `CutThumbs::rx` (with `tx`) | `app.rs` | streaming, shared channel |
| `movie_warnings` | `app.rs` (`App`) | long-lived channel, not a job |
| `Panel`'s `rx: Receiver<Event>` | `processor_gui.rs` | streaming, own protocol |
| `done` in the export job | `export_page.rs` | one-shot, own protocol |
| `watermark::Task::receiver` | `watermark.rs` | one-shot |
| three receivers | `media_io.rs` | pipeline internals, not UI jobs |

### R1. Add `src/job.rs`

*(done 2026-12-12, see HISTORY.md)*

### R2. Convert `App`'s four one-shot receivers

*(done 2026-12-12, see HISTORY.md)*

### R3. Convert `KeyIndex::rx`

*(done 2026-12-12, see HISTORY.md)*

### R4. Convert `Cut`'s one-shot receivers

*(done 2026-12-12, see HISTORY.md)*

### R5. Add a streaming job and convert `frame_rx` and `wave_rx`

*(done 2026-12-12, see HISTORY.md)*

### R6. Convert the thumbnail workers

*(done 2026-12-12, see HISTORY.md)*

### R7. Survey the receivers that stay

*(done 2026-12-12, see HISTORY.md)*

### R53. Survey: what happens to a worker whose owner is gone

*(done 2026-12-12, see HISTORY.md)* Findings, read from the tree at `96fe8b4`:

Production spawn sites only. Test-only spawns are left out: all of
`waker.rs`, `player.rs`'s test reader, `probe::run_deadlined` and
`smart::run` (both `#[cfg(test)]`), and test drains in `processor_gui.rs` and
`export_page.rs`. Scoped threads inside one export (`media_io` audio, chain and
writer; `processor_gui`'s render reader) live and die with their export and are
covered by its row. "Job flag" is the `job::Cancel` raised when the `Job` or
`Stream` is dropped; no Job flag is read anywhere except the frame reader's.

How outputs are written decides "safe to stop": exports stage to a working
file and publish by hard link or `publish_by_rename` (`media_io::ExportOutput`);
the metadata save stages `*.metadata-<pid>.partial.*` and renames over the source
last; mask PNGs write a temp and rename (`mask::save`). Nothing leaves a
half-written file at its destination, so "not safe" below means a result the
user asked for would be lost, not that a file would be corrupted.

| Worker | Reads a cancel flag? | Safe to stop early? | Longest it can run | Owner dropped when | Holds while running |
| --- | --- | --- | --- | --- | --- |
| `Cut::open` scan (`cut.rs`, `scan` → `media_metadata::timeline` in `fc::deadlined`) | No Job flag. `deadlined`'s own flag is raised only when its 30 s deadline passes; Filmcraft polls it between samples | Yes (read only) | Job thread: 30 s deadline. The deadlined helper: until it sees the flag, or forever in a stuck kernel read | `Cut` dropped: `add_videos`, `duplicate_source`, `close_active`, `refresh_source_after_metadata_write`; App dropped (window closed) | demuxer + file handle |
| re-scan after an encode (`Cut::poll`) | as above | Yes | as above | as above | as above |
| `Cut::open` cues (`media_io::cues`) | Never | Yes | subtitle track length; no deadline | `Cut` dropped | demuxer + file handle |
| `Cut::open` waveform (`read_wave`, a `Stream`) | `Cut::cancel` (not its Job flag), per 1 s audio block, and Filmcraft via `with_cancel` | Yes | audio length | `Cut` dropped (its `Drop` raises `cancel`) | audio decoder |
| `start_frame_reader` frame info (`read_frames`, a `Stream`) | Its Job flag, per packet (`media_io::inspect`) | Yes | file length | reader restarted (`start_frame_reader`), `Cut` dropped | demuxer + decoder |
| `Cut::start_encode` GOP repair (`Recipe::run` → `smart_work`) | `Cut::cancel`, between regions/steps | Mechanically yes (staged), but it is user work | regions × encode time | `Cut` dropped: the repair is CANCELLED | decoder + encoder, recovery record |
| `Cut::start_export` (`export_with_checkpoint`, one per kept clip) | Never: `&Default::default()` | Mechanically yes; user work | clip length × clips | `Cut` dropped: export runs to the end | decoder (+ encoder for frame snap), recovery record |
| `App::save_mask_to` (`mask::save`, `save_rgba`) | Never | No: user's save | ms (PNG encode + write) | App dropped | file handle |
| `App::export_crop` (`mask::export_prores` → `media_io::export`) | Never (no cancel parameter on that path) | Mechanically yes; user work | clip length (full ProRes encode) | App dropped: runs to the end | decoder + ProRes encoder |
| `App::export_timeline_metadata_clips` (`export_metadata_copy` per span) | Never (`AtomicBool::new(false)` inside) | Mechanically yes; user work | packet copy of each span | App dropped: runs to the end | demuxer/muxer |
| `copy_source`, pipelines (`Export::render_segments`) | Never (`Default` passed) | Mechanically yes; user work | clip length × chain cost | App dropped: runs to the end | decoder, encoder, processor sessions, the registry `Mutex` while it builds sessions |
| `copy_source`, input crop (`Recipe::run`, `Operation::Crop`) | Passed `Default`; `Crop` ignores it anyway | Mechanically yes; user work | clip length | App dropped: runs to the end | decoder + encoder |
| `copy_source`, timeline render / plain copy (`render_timeline_to`, `copy_source_file`) | Never | Mechanically yes; user work | file length (copy or packet render) | App dropped: runs to the end | file handles |
| `App::save_metadata_changes` (`save_metadata_edit_in_place`) | Never | No: replaces the source at its last step; stopping loses the user's save (the source stays intact) | packet copy of the whole file | App dropped: runs to the end | demuxer/muxer, the staged file |
| `App::copy_frame` (PNG encode in memory) | Never | Yes | ms | App dropped | one RGBA frame |
| `App::keyframe_step` key index (`cut::keyframes` → `scan`) | as the scan row | Yes | as the scan row | another clip stepped (`key_index` replaced), App dropped | as the scan row |
| `recent::spawn_thumbs`, one per file (`thumb`: probe + `frame`) | No Job flag; `fc::deadlined` per step | Yes | `probe`'s deadline + `THUMB_DEADLINE` (20 s) per decode | never before it finishes (`RecentRow` lives with the App); App dropped | demuxer + decoder |
| `tick_cut_thumbs`, `cut-thumb` (`recent::frame` / `timeline_frame`) | No Job flag; `fc::deadlined` per decode | Yes | 20 s per decode; `timeline_frame` decodes twice, so 40 s | active clip changes (`CutThumbs::reset` clears `jobs` and `pending`), App dropped | demuxer + decoder |
| `fc::deadlined` helper (behind probe, scan, thumbnails) | Its own flag, raised at the deadline; Filmcraft polls it between samples | Yes | until the flag is seen; forever if stuck in a kernel read (documented: abandoned, not joined) | its caller gives up at the deadline | file handle (+ decoder) |
| `Player` reader (`player.rs`) | `Shared::cancel` and `closed`, between samples and in its park loop | Yes | parks at EOF until a seek; exits on `closed` | `Video` dropped (close, clip list change), backdrop player dropped when a clip loads | decoder (VideoToolbox session), frame cache up to `frame_cache_mb` |
| Process preview worker (`processor_gui.rs`, `Worker`) | Each render's `Cancellation` (in `active`); `Mailbox::stop` between renders | Yes | lives as long as the `Panel`; one render at a time | `Panel` dropped (App dropped): `Drop` cancels the render, `Worker::drop` sets `stop` | kept processor sessions (models), host decoder (`Kept`), preview cache |
| Export page job (`launch`, `export_page.rs`) | Its `Cancellation` and `copy_cancel`, per frame / per packet | Mechanically yes; user work | clip length × chain cost | `Page` dropped (App dropped): `Drop` calls `cancel()`, so the export STOPS | decoder, chain sessions, encoder, muxer, recovery record |
| Watermark detection (`watermark::Task::spawn`) | `Task::cancel` per sampled frame (`Progress::checkpoint`) and Filmcraft via `with_cancel`; a stall watchdog (`STALL_SECONDS`) also ends it | Yes | sample count × decode; the watchdog bounds a stall | `watermark_task` set to `None` (mask changed, Stop, mode left, many more), App dropped | decoder |

**1. Safe to stop, flag not read today.** Background reads whose result is
dropped with their owner:

- the timeline scan and its re-scan, the key index scan: the Job flag is not
  passed in, and `fc::deadlined` makes its own flag;
- both thumbnail workers (`recent-thumb`, `cut-thumb`): same, through
  `recent::decoded`;
- `Cut::open`'s cue read: `media_io::cues` takes no flag.

None is the one-line change the task hoped for: the reader they call takes no
flag. A single follow-up covers four of them: let `fc::deadlined` take the
caller's `&Cancel` and raise its own flag when that one is raised (or watch both),
then pass `cancel` from `scan`, `keyframes` and `recent::decoded`. The cue read
would need a flag parameter on `media_io::cues`. `copy_frame` is safe too, but it
runs for milliseconds.

The user-requested workers are not candidates, but they disagree on what
dropping the owner means, which is worth an owner decision rather than a fix:
the timeline's GOP repair (`Cut::cancel`) and the Export page's job (`Page::drop`)
are cancelled when their owner goes, while the timeline's own export, the crop
export, every `source_copy` render or copy, the mask save and the metadata save
run to the end.

**2. Can detached work pile up?** Yes, in three ways, none bounded by a count:

- Closing and reopening the clip (or duplicating or adding sources, all of which
  drop the `Cut`) while a scan runs: each `Cut::open` starts a scan Job thread
  plus its `deadlined` helper and a cue thread. The waveform and frame readers of
  the old `Cut` stop at their next block or packet; the scan and cues do not.
  Alive at once: about 3 threads per open in the last 30 s (scan deadline), plus
  cue reads for as long as their subtitle track takes. Nothing caps the opens.
- Stepping keyframes (⌥←/⌥→) across different clips: each new clip replaces
  `key_index` and starts another scan; up to 2 threads per clip stepped in the
  last 30 s.
- Switching the active clip in the timeline while posters decode:
  `CutThumbs::reset` clears `pending`, which is what limits `cut-thumb` to 2, so
  each switch allows 2 more. Each is bounded by 20 s per decode (40 s for a
  changed-pixels poster), with a `deadlined` helper beside it: up to 4 threads
  per switch in the last 40 s. Scrubbing does not add any: the seek guard holds
  new starts while a seek is landing.

Exports do not pile up within a window (each slot refuses a second start:
`source_copy`, `crop_export`, `Cut::export`, the export queue's one worker), but
closing a window does not stop the timeline export, crop export or
`source_copy`. With `Desktop` opening a new `Runner` per window, each closed
window can leave one of each running to the end of its clip. And on storage that
hangs in the kernel, every `deadlined` miss leaves one thread behind for good, as
`fc.rs` already documents.

**3. Ordering beyond the thumbnail guard?** None needed. What exists is already
enforced at the call sites: `Cut::start_encode` / `start_export` refuse while a
scan, encode or export is running, and a finished encode starts the re-scan from
`Cut::poll`; one `source_copy` at a time; the export page runs one job at a time
and releases the preview's sessions first (`release_sessions`). The metadata save
renames over a source that readers may have open, but on the supported local
filesystems open readers keep the old inode, and `Cmd::RefreshSource` reopens
afterwards. No case found needs a scheduler, so no task is written for one.

**Owner decision (2026-12-12), revised the same day:** the first answer was to
cancel user work when its clip or window closes. Weighing the risks (a stray ⌘W or
Backspace discarding a long render) led to a better structure instead: the
process owns long-running jobs, windows only submit them, and only quitting stops
them. R60 wrote that design up; the owner approved it, and it is TASKS.md items 26
to 31.

### R8. Wake the loop from jobs and stop keeping it hot for them

*(done 2026-12-12, see HISTORY.md)*

### R60. One job service for the process — **Owner decision**

*(done 2026-12-12, see HISTORY.md. The owner approved the design with answers to
its three questions; it is TASKS.md items 26 to 31.)*

---

## Phase 2: one action vocabulary (notes §3)

**Today.** Five enums:

- `Key` (public, `app.rs:49`): raw keys (`Char`, arrows, `Enter`, `Space`,
  `Escape`, `Tab`, `Backspace`) mixed with intents that `lib.rs` has already
  decided (`Close`, `OpenFiles`, `Undo`, `Redo`, `Render`, `SaveProject`,
  `DuplicateSources`, `OpenPipeline`, `ActualSize`, `PrevMode`, `NextMode`,
  `KeyframeBack`, `KeyframeForward`, `PreviousKeyframe`, `NextKeyframe`,
  `ClipStart`, `ClipEnd`, `NextClip`, `SelectAll`, `CmdDigit`, `Cmd`).
- `Action` (private, `app.rs` near line 9234) and `CutAction` nested in it: what
  a button means. Performed by `App::activate` (near line 5200) and
  `App::cut_action`. `App::control_dead` (near line 1603) answers "is this
  button disabled".
- `MenuAction` (`open.rs:16`): menu picks, numbered to match `open_shim.m`.
  Applied by `App::menu` (near line 2172). Menu state is pushed by
  `Runner::sync_menus` in `lib.rs`, which passes five separate values
  (`workspace_mode`, `ready`, `can_export`, `edit_history`, `mask_menu`).
- `Cmd` (`app.rs:103`): requests from `App` to the runner. **`Cmd` stays as it
  is.** It is not a user intent.
- `export_page::Action` (`export_page.rs:57`): the Export page's own buttons.
  Leave it alone in this phase.

**The commitment is R9 to R12 only:** one place that says whether a control or
a menu item is enabled or checked, and one entry that performs it. Routing every
key through `Action` (R13, R14) and giving actions a text form (R15) are larger
design choices and are **deferred**; each says what would justify it.

### R9. Move `Action` and `CutAction` into `src/action.rs`

Move both enums, unchanged, into a new module and make them `pub(crate)`.
`app.rs` imports them. Nothing else changes. `Action::Tool` holds a
`WorkspacePage` and `Action::View` holds a `Mode`; both types stay in `app.rs`
and are imported by `action.rs`.

### R10. One function for an action's state

**Needs:** R9.

1. Add to `action.rs`:

   ```rust
   pub(crate) struct ActionState { pub enabled: bool, pub checked: bool }
   ```

2. Add `App::action_state(&self, a: &Action) -> ActionState`. Its `enabled` is
   exactly `!self.control_dead(a)` to start with. Its `checked` is `false` to
   start with.
3. Find every place that decides whether a control is dimmed or dead without
   calling `control_dead`. Search: `grep -n "control_dead\|\.dead\b\|disabled" src/app.rs`.
   One is known: the `build_hud` line that tests
   `matches!(control.action, Action::Save) && self.mask_save.is_some()`. Move
   each such test into `action_state` and make the call site ask it.
4. Find where a control is drawn as selected (the current tab, the current
   view, erase on, the mask view). Move each test into `checked` the same way.
5. Rename nothing else. `control_dead` may stay as a one-line wrapper if many
   call sites use it.

**Done when:** drawing asks `action_state` for dimmed and selected, captures of
Sources, Timeline, Mask and Crop match the before captures, checks pass.

### R11. `App::perform` as the single entry, and menu picks as actions

**Needs:** R10.

1. Add `pub fn perform(&mut self, a: Action)`: return at once if
   `!self.action_state(&a).enabled`; otherwise call `activate`. Then make
   `activate` private to `perform`'s callers: every call to `self.activate(…)`
   from outside `perform` becomes `self.perform(…)`. Check each one: a caller
   that relied on `activate` running for a dead control is a finding to report.
2. Add `Action` variants for the menu picks that have none:
   `OpenFiles`, `Close`, `Reveal`, `CopyFile`, `CopyPathname`, `CopyFrame`,
   `Undo`, `Redo`, `ImportMask`, `ExportMask`. Move each arm's body from
   `App::menu` into `activate` under the new variant, unchanged. Move each arm's
   guard (`if self.ready()`, `if self.edit_history().undo`, the
   `mask_menu().is_some_and(|m| m.enabled)` test) into `action_state`.
3. `App::menu` becomes a map from `MenuAction` to `Action` followed by
   `self.perform(action)`. `MenuAction::MaskClear` maps to the existing
   `Action::ClearMask`, `MaskAutodetect` to `Action::Autodetect`, `Export` to
   `Action::Export`.
4. One special case must survive: `CopyFile` while a text field is focused
   copies the field's selection (`self.editing_text()`). Keep that test first.
5. `MenuAction` and its tag numbers do not change: `open_shim.m` depends on them.

**Done when:** `App::menu` contains no logic except the map and the text-field
case; the existing menu tests (`grep -n "app.menu\|\.menu(" src/app.rs`) pass
unchanged.

### R12. Menu state from `action_state`

**Needs:** R11.

`Runner::sync_menus` (`lib.rs`) calls `open::sync_menus(mode, ready, can_export,
edit_history, mask_menu)`. Keep the C signature of `ab_sync_menus` as it is.
Change only where the Rust side gets the values: `can_export` becomes
`app.action_state(&Action::Export).enabled`, undo and redo become the state of
`Action::Undo` and `Action::Redo`. `App::can_export` and `edit_history` stay if
other code calls them, but must return the same answer as `action_state` (make
one call the other). Add a test that for a fresh `App` and for an `App` with one
clip, the menu's inputs equal the corresponding `action_state` answers.

### R13. Intent keys become actions — **Deferred**

**Needs:** R11. **Do only when** one of these is true, and name it in the
commit: a key and its button or menu item have been found to disagree about
when they are allowed (a bug, with a test); or the owner wants a key binding
made configurable that is an intent today. Convert only the variants that the
reason covers. Otherwise leave `App::key` as it is.

The `Key` variants that are already intents each get mapped to an `Action` at
the top of `App::key`, then performed:

| `Key` | `Action` |
| --- | --- |
| `Close` | `Close` |
| `OpenFiles` | `OpenFiles` |
| `Undo`, `Redo` | `Undo`, `Redo` |
| `OpenPipeline` | `OpenPipeline` |
| `SaveProject` | `Cut(CutAction::SaveProject)` if that is what the arm does today; check |
| `Render`, `DuplicateSources`, `ActualSize`, `PrevMode`, `NextMode`, `KeyframeBack`, `KeyframeForward`, `PreviousKeyframe`, `NextKeyframe`, `ClipStart`, `ClipEnd`, `NextClip`, `SelectAll` | a new variant each, unless one exists |

Steps, one `Key` variant at a time:

1. Read its arm in `App::key`. Note every condition it tests (page, text field
   focused, clips loaded).
2. If an `Action` with the same effect exists, use it. If not, add one and move
   the arm's body into `activate`.
3. Move the arm's conditions into `action_state`.
4. Replace the arm with `Key::X => self.perform(Action::X)`.
5. `App::key` passes some keys to `Panel::key` (Process) and `Page::key` (Export)
   first. Do not change that order. Those two functions keep taking `Key`.

Leave `Key::Char`, the arrows, `Enter`, `Space`, `Escape`, `Tab`, `Backspace`,
`CmdDigit` and `Cmd` for R14. Do not remove any `Key` variant in this task:
`lib.rs` still produces them.

**Done when:** each intent arm in `App::key` is one `perform` call; checks pass.

### R14. Raw keys through one lookup — **Deferred**

**Needs:** R13. **Do only when** the owner asks for configurable key bindings
beyond the three in `[keys]`, or for a shortcut list generated from the code.
Scenarios do not need this (R28 uses typed steps). It is the largest task in
the phase; if it is started, do it in the slices below, one commit each.

Goal: `App::key` becomes

```rust
pub fn key(&mut self, k: Key) {
    /* text-field and page-owned handling that returns early, as today */
    if let Some(a) = self.key_action(k) { self.perform(a); }
}
fn key_action(&self, k: Key) -> Option<Action>   // reads state, changes nothing
```

`key_action` takes `&self`: what a key means is decided without side effects,
so a test or a shortcut list can ask the same question.

Slices:

1. **Config bindings.** The `[keys]` bindings (`quit`, `next_source`,
   `fullscreen_video`) resolve first in `App::key` today. Move that resolution
   into `key_action`.
2. **Keys that mean the same on every page** (space, `V`, digits, `[` `]`,
   Backspace speed reset, `Z`, and so on). Read the arms; move each into
   `key_action` with a new or existing `Action`.
3. **Timeline keys** (`B`, `E`, `S`, `J`, `K`, `T`, Backspace delete, arrows).
   Most already map to `CutAction`s.
4. **Mask and Crop keys** (`M`, `C`, `A`, `+`, `-`, `S`, `E`).
5. **What is left.** Anything that cannot be expressed as "this key means this
   action in this state" stays in a match after the `key_action` call. List what
   stayed and why in the commit message.

Rules for every slice:

- An arm that holds a few lines of inline work needs a new `Action` variant and
  its body moved to `activate`. Do not leave work in `key_action`.
- Key repeat handling lives in `lib.rs` (`event.repeat`). Do not move it.
- After each slice run the whole suite. Key tests are spread through the test
  module (`grep -n "app.key(" src/app.rs | wc -l` shows how many).

### R15. A text form for actions — **Deferred, probably never**

**Needs:** R14. The first version of this file had every `Action` round-trip
through `Display` and `FromStr` so scenario files could name them. R28 now uses
typed scenario steps deserialized by serde, which checks the file's shape and
needs no string grammar. Do this task only if something other than scenarios
needs actions as text (a command palette, key bindings written as action names
in the config). If so: `name` or `name:argument`, lower case, and a test that
every variant round-trips.

---

## Phase 3: split `app.rs` by page, without a trait (notes §1, §10)

**Why no trait yet:** the notes say the trait comes after the seams are visible.
This phase only makes them visible. Every task here is a move with no behaviour
change. `App` stays one struct until R21.

A fact about Rust that makes this safe: a child module can read the private
fields of a struct defined in its parent. So `src/app/timeline.rs`, declared as
`mod timeline;` inside `src/app/mod.rs`, can hold an `impl App { … }` block that
uses `self.cut_drag` with no visibility changes.

### R16. Turn `app.rs` into a directory

`git mv src/app.rs src/app/mod.rs`. Nothing else. `include_str!`,
`include_bytes!` and `#[path]` uses inside the file take paths relative to the
file: find them (`grep -n "include_\|#\[path" src/app/mod.rs`) and fix each.
Build and test.

### R17. Move the test module to its own file

**Needs:** R16.

The test module starts at `#[cfg(test)] mod tests {` (about line 9984) and runs
to the end of the file. Move its contents to `src/app/tests.rs` and leave
`#[cfg(test)] mod tests;` behind. The contents do not change; `use super::*;`
still works.

### R18. Move the timeline UI to `src/app/timeline.rs`

**Needs:** R16.

The third `impl App` block (starting about line 6553) is the cut-mode UI:
`cut_action`, `cut_lanes`, `build_cut_timeline`, the thumbnail ticking and so
on. CLAUDE.md calls it "the second `impl App` block".

1. Move that whole `impl` block to `src/app/timeline.rs`, with
   `use super::*;` at the top.
2. Move the types only it uses: `CutLanes`, `CutDrag`, `CutThumbs`, `ThumbCell`,
   `ThumbMsg`, `SplitPreview`. For each, check with grep that nothing outside
   the moved block names it; if something does, make the type `pub(super)`.
3. Functions in the first `impl App` block that are timeline-only (their name
   starts with `cut_`, or they are called only from the moved block) move too.
   When unsure, leave the function where it is.
4. Do not move constants yet (R24).

**Done when:** `mod.rs` is shorter by roughly the size of that block, the diff
is a move, checks pass, a `--cut` capture matches.

### R19. Move the Mask, Crop and autodetect code

**Needs:** R16. Three commits, one file each:

- `src/app/mask_page.rs`: painting, strokes, the brush, mask undo and redo,
  mask save, mask import and export, the in-place editor and its leave prompt
  (`guard_leave`, `answer_leave`, `Leave`).
- `src/app/crop_page.rs`: the marquee, `CropGrab`, `aspect_buttons`,
  `build_crop_labels`, the crop export.
- `src/app/detect.rs`: the autodetect setup and review (`Detection`,
  `DetectionReview`, `detect_watermark`, `poll_watermark`, the `detection_*`
  helpers).

Find candidates by name: `grep -n "    fn .*\(mask\|stroke\|brush\)" src/app/mod.rs`
and the same for `crop\|aspect\|marquee` and `detect`. A function used by two of
these files stays in `mod.rs`. Do not split a function in two to make it fit.

### R20. Move the launch window, the rail and the shell

**Needs:** R16. Three commits:

- `src/app/launch.rs`: `RecentRow`, `RecentTile`, `RecentClip`, `Backdrop`,
  `tick_backdrop`, the launch `build_*` functions and the plate and logo layout.
- `src/app/rail.rs`: `SourceRailLayout`, `SourceStage`, `build_sources`,
  the rail resize and the inspector fold, `draw_rail_grip`.
- `src/app/shell.rs`: `Workspace`, `Control`, `controls`, the header, footer and
  transport drawing, `footer_button`, `footer_bar`, `draw_cut_footer_button`.
  (CLAUDE.md names a `footer_export` function; it no longer exists under that
  name. Correct the note when you move the footer code.)

After this task `mod.rs` should hold: the `App` struct, its constructor, the
clock and seek code (`tick`'s core, `seek_all`, `dispatch_seek`, `sync_jumps`),
`key`, the pointer entry points, `activate`, and `build_hud`. Report its line
count in the commit message.

### R21. Group the timeline's fields into `TimelineState`

**Needs:** R18. First task in this phase that edits function bodies, but only
field paths.

1. In `timeline.rs` define `pub(super) struct TimelineState { … }` holding the
   `App` fields used only by timeline code. Candidates (check each with grep):
   `cut_tab`, `cut_scrub_press`, `cut_hover_at`, `cut_prefetch`, `cut_frames`,
   `frame_changes`, `cut_gop`, `cut_thumbs`, `chapter_first`, `chapter_seen`,
   `chapter_wheel`, `cut_posters`, `cut_thumb`, `split_preview`, `cut_picks`,
   `cut_band_base`, `cut_edge_grab`, `split_tool`, `cut_hot`, `cut_drag`,
   `cut_last_t`. (`frame_detail_boot` and `cut_boot` are set by CLI flags and
   go to R23's `Pending` group.)
2. A field qualifies only if every use outside `timeline.rs` is in the
   constructor or in a test. Check each:
   `grep -n "self\.cut_picks" src/app/*.rs`. A field that other pages read stays
   on `App`.
3. `cut: Option<Cut>`, `cut_video`, `cut_mode`, `cut_default` and `key_index`
   stay on `App` in this task: the clock and other pages read them.
4. Add `timeline: TimelineState` to `App`, give `TimelineState` a `Default` or a
   `new` that sets the same initial values the constructor set, and rename each
   use (`self.cut_picks` becomes `self.timeline.picks`; drop the `cut_` prefix
   inside the struct).
5. Move one field per build if the compiler errors get confusing. Tests that
   touch a moved field get the new path.

### R22. Group the Mask, Crop and autodetect fields

**Needs:** R19. Same method as R21, three commits:

- `MaskState`: `mask_erase`, `mask_view`, `brush_diameter`, `brush_slider_drag`,
  `mask_coverage`, `painting`, `stroke_last`, `stroke_before`, `mask_undo`,
  `mask_redo`, `mask_history_id`, `mask_status`, `mask_save`, `editor_baseline`,
  `leave_prompt`. `masks: Vec<Option<Mask>>` and `mask_mode` stay on `App`
  (the Process page and drawing read them).
- `CropState`: `crop_drag`, `last_click`, `aspect`, `crop_export`. `crop:
  Option<Crop>` stays on `App` if other pages read it; check.
- `DetectState`: `detection_range`, `detection_drag`, `detection_panel`,
  `detection_samples`, `detection_samples_drag`, `detection_sensitivity_drag`,
  `detection_area`, `detection_area_visible`, `detection_result`,
  `watermark_task`.

### R23. Group the launch, rail and capture-flag fields

**Needs:** R20. Same method:

- `LaunchState`: `logo_aspect`, `plate_size`, `plate_horizon`, `video_splash`,
  `backdrop_src`, `backdrop`, `recent`, `drag_hover`.
- `RailState`: `source_scroll`, `source_width`, `source_resize`,
  `source_copy_drag`, `source_status`, `sidebar_visible`, `rail_slide`,
  `show_detail`, `detail_slide`, the fullscreen rail fields.
- `Pending` (things a CLI flag asks for once the app is ready):
  `pending_processor_mask`, `pending_mask_ask`, `pending_autodetect`,
  `frame_detail_boot`, `cut_boot`. Do not spend effort beyond grouping them
  (R29 may remove some later).

### R24. Move layout constants next to their surface

**Needs:** R18 to R20.

`app/mod.rs` has about 190 top-level constants. For each, find its users
(`grep -n "CONST_NAME" src/`). A constant used by one file under `src/app/`
moves to that file. A constant used by two or more stays in `mod.rs`, or moves to
`src/app/metrics.rs` if `mod.rs` is still crowded. A constant used outside
`src/app/` keeps its visibility. Do not rename or change a value. FIGMA.md
mirrors some of these by name: after the move, check
`grep -n "CONST_NAME" FIGMA.md CLAUDE.md` and fix any file path they state.

### R25. One `Tween` type for the slides

**Needs:** R23.

Today `rail_slide`, `side_slide`, `detail_slide` and `fullscreen_rail_slide` are
`f32`s stepped toward a target in `tick` by a local closure named `toward`
(search `let toward` and `_slide`), each
with a duration constant, and `App` has a function that says whether any is
still moving.

1. Add `src/tween.rs`:

   ```rust
   pub(crate) struct Tween { value: f32, seconds: f32 }
   impl Tween {
       pub(crate) fn new(shown: bool, seconds: f32) -> Self;
       pub(crate) fn step(&mut self, dt: f32, shown: bool);   // linear, as `toward` is today
       pub(crate) fn snap(&mut self, shown: bool);
       pub(crate) fn get(&self) -> f32;
       pub(crate) fn animating(&self, shown: bool) -> bool;
   }
   ```

2. Replace the four fields one at a time. `get()` must return exactly the value
   the old field held at each step: read the old stepping code first. The detail
   fold steps differently from the others (`detail_slide` has its own
   expression); match it, do not unify it.
3. `RecentRow::lift`/`animate` (the tile hover) and `Cut`'s settle
   (`advance_settle`, `SETTLE_S`) are also hand-kept. Leave both alone unless
   their curves are the same linear step; say which you found.

Tests: there is at least one test that sets `app.rail_slide` directly
(`grep -n "_slide" src/app/tests.rs`). Keep it passing through `snap` or a
test-only setter.

### R26. Write down what each page needs from the shell

**Needs:** R21 to R23. **Survey task.**

For each of `timeline.rs`, `mask_page.rs`, `crop_page.rs`, `detect.rs`: list
every `App` field and method it uses that is not in its own state struct.
Produce the list mechanically: grep the file for `self\.[a-z_]*`, sort and
count the names, and remove the page's own state field. Mark each remaining name
as read-only or written. Put the four lists at the top of each file
as a doc comment headed "Uses from App". These lists are the input to R27: the
union is what a `Ctx` would have to offer.

### R58. Check what the split encloses

**Needs:** R21 to R23, R26. Added by the review.

Moving `impl App` blocks into child modules is organisational only: a child
module can read every private field of `App`, so nothing stops `timeline.rs`
from writing a mask field. The state structs are the one place a boundary can
be enforced today, in one direction. This task enforces it and measures the
rest.

1. For each of `TimelineState`, `MaskState`, `CropState`, `DetectState`,
   `LaunchState`, `RailState`: make every field private to the module that
   defines it (no `pub`, no `pub(super)`). Build.
2. Each compile error is a use from outside the owning module. For each, choose
   one: move the using code into the owning module (if it belongs there); or add
   one narrow method on the state struct (`fn picks(&self) -> &[usize]`, not a
   getter per field by reflex). Do not make the field visible again. Tests may
   use `#[cfg(test)]` accessors.
3. Record in this section, per state struct: fields, outside uses found, methods
   added. A struct that needed an accessor for most of its fields is not a real
   unit; say so.
4. The other direction stays open: each page module still reaches all of `App`.
   Take R26's "Uses from App" lists and count, per page, the `App` fields it
   **writes** that are not its own state. Put the four numbers here.

**Done when:** page state fields are private to their modules, the table and the
four counts are in this section, checks pass. **State the result plainly:** after
this task the split encloses page state from the rest of the app, and does not
enclose the app from the pages. R27 is the only task that would.

### R27. The `Page` trait and `Ctx` — **Owner decision**

**Needs:** R26, R58.

Do not start this without the owner. The notes say `Ctx` "needs to be designed
against the four pages at once" and that a `Ctx` exposing everything "is `App`
under another name". What to bring to the owner: the four "Uses from App" lists
from R26, the size of their union, which entries are read-only, and R58's
write counts (a page that writes few shared fields is cheap to put behind a
`Ctx`; one that writes many is not). The owner
decides whether the trait is worth it and what `Ctx` holds. Only then write
implementation tasks.

---

## Phase 4: scenarios, as an optional tool (notes §9)

A scenario is for reaching a state that takes a **sequence** of steps, which a
flag cannot express. It does not replace the capture flags: they keep working,
CLAUDE.md and HISTORY.md refer to them, and a flag is the shorter way to reach a
single state. Treat this phase as a prototype. If after R28 no capture or test
is easier to write as a scenario than with flags, stop and say so.

### R28. `--scenario <file.toml>`

**Needs:** R11.

1. Define the file in a new `src/scenario.rs`, deserialized with serde and
   `deny_unknown_fields` like the config. Steps are typed data, not strings:

   ```toml
   sources = ["a.mp4", "b.mp4"]
   size = [1280, 800]                 # optional, logical px

   [[step]]
   tool = "timeline"                  # a header tab
   [[step]]
   wait_for = "keyframes"             # a named condition, see step 4
   [[step]]
   seek = 2.5
   [[step]]
   cut = "split"
   [[step]]
   toggle = "inspector"
   ```

   ```rust
   #[derive(Deserialize)] #[serde(rename_all = "snake_case", deny_unknown_fields)]
   enum Step { Tool(Page), View(ViewName), Seek(f64), Cut(CutStep), Toggle(Panel), WaitFor(Cond) }
   ```

   Start with only the variants the first real scenario needs. Each step that
   acts maps to an `Action` (or one existing `App` call for `Seek`) in one
   `fn apply(&mut App, &Step)`. Do not add a step kind without a scenario that
   uses it.
2. Parse it in `src/lib.rs` where the flags are parsed. A missing file, an
   unknown key or an unknown step exits with code 2 before the window opens,
   naming the file and the entry, as config errors do.
3. `sources` are loaded exactly as positional file arguments are. `size` sets
   the initial window size.
4. **Waiting is on state, never on time.** `wait_for` names a condition that
   `fn settled(&App, Cond) -> bool` answers each tick:

   | `Cond` | True when |
   | --- | --- |
   | `ready` | `App::ready()` |
   | `seek` | no player is still landing a seek and no seek is queued |
   | `keyframes` | the timeline's keyframe scan has delivered |
   | `idle` | no `Job` or `Stream` owned by `App` or `Cut` is pending |

   Add a condition only with a scenario that needs it. There is no
   `wait:<seconds>` step: a fixed sleep passes on a fast machine and fails on a
   slow one. Every `wait_for` has a timeout (default 10 s, `timeout_s` on the
   step overrides); on timeout the scenario stops, logs at `error` which
   condition never held, and the process exits non-zero when the window closes.
5. Steps run in order, at most one per tick, starting once `ready` holds. A
   step whose action is disabled when its turn comes stops the scenario the
   same way a timeout does. Do not skip it and carry on: later steps assumed it.
6. Tests, with no window (the helpers the existing tests use, `tick_until`
   among them): two steps apply in order; a `wait_for` holds the queue until
   its condition is true and not before (drive a real worker, the keyframe
   scan, and assert the step after it did not run while the scan was pending);
   a condition that never holds times out and reports its name.
7. Add `--scenario` to the `--help` text and to CLAUDE.md's "Rules" section
   beside the capture advice, described as the way to reach multi-step states.

### R29. Capture flags as scenario steps — **Deferred**

**Needs:** R28. **Do only for a flag where it removes code:** the flag's
handling can become "push these steps" and a `pending_*` field on `App` then
has no writer and can be deleted. Check that first, per flag, and skip the flag
if it does not hold. **Every flag keeps working, with the same name and
arguments.** This task does not reduce the number of ways to reach a state; it
only removes duplicate plumbing where the two ways can share it.

The capture flags are: `--crop`, `--mask`, `--cut`, `--no-detail`,
`--no-inspector`, `--no-sources`, `--sources-width`, `--frame-detail`,
`--frame-changes`, `--timeline-frames`, `--processor-mask`,
`--processor-mask-ask`, `--processor-autodetect`, `--processor-autodetect-run`,
`--processor-render`. For a flag that qualifies: read what it does today in
`lib.rs`, add the step kinds it needs, change its handling to push them, and
compare a capture made with the flag before and after.

---

## Phase 5: one layout pass for drawing and hit regions (notes §2)

**Today.** Drawing pushes `Item`s into a `Vec<Item>`. Pointer handling calls the
same geometry functions again (`Workspace::new`, `controls`, `cut_lanes`,
`SourceRailLayout`, `aspect_buttons`) and tests rectangles by hand. One thing
that arrangement gets right: a press is tested against geometry computed **at
the press**, from the state as it is then.

**The hazard this phase must not introduce.** A hit list taken from the last
drawn frame is one frame old. Between that frame and a press the layout can
change without a redraw: the window was resized, a list was scrolled, a key
toggled a panel, a worker's result changed what is shown. Drawing and input
would then agree with each other and both be wrong about the present. R30 picks
a rule that prevents this and R31 tests it. R33 does not start until those
tests pass.

Start this phase only after Phase 3 through R20, so each surface is in its own
file. R30 to R32 are a prototype on one surface.

### R30. Introduce `Frame`

1. Add a new `src/frame.rs`. It depends on `render` for `Item` and `RectPx` and
   on nothing in `app` or `action`: the target type is a parameter from the
   start, so the draw side never learns what a hit means.

   ```rust
   pub struct Frame<T> { pub items: Vec<Item>, pub hits: Vec<Hit<T>>, /* current clips */ }
   pub struct Hit<T> {
       pub rect: RectPx,
       pub clip: Option<RectPx>,       // see step 2
       pub target: T,
       pub tip: Option<String>,
   }
   impl<T> Frame<T> {
       pub fn push(&mut self, item: Item);                 // tracks the clips in force
       pub fn hit(&mut self, rect: RectPx, target: T) -> &mut Hit<T>;
       pub fn at(&self, x: f32, y: f32) -> Option<&Hit<T>>; // last pushed wins; outside its clip = no hit
   }
   ```

   The app instantiates it as `Frame<Target>` with
   `enum Target { Action(Action) /* more variants arrive with R33 */ }` defined
   in `src/app/`.
2. **Clips are not a stack.** The renderer keeps one rectangular clip
   (`Item::Clip(Some(r))` replaces it, `Item::Clip(None)` clears it) and,
   separately, one rounded clip (`Item::RoundedClip`), as `render.rs` shows
   where it walks the list. `Frame::push` tracks both the same way, and a hit
   records the intersection of the two rectangles in force (the rounded clip's
   bounding rectangle; corners are not tested). Confirm this against
   `render.rs` before writing it, and say so if the renderer has since grown
   nesting: then the frame needs a stack too, and this step changes.
3. Change the top-level build call in `App::tick` to build into a `Frame`, and
   pass `&mut frame.items` to the existing `build_*` functions. No builder
   changes signature yet.
4. **Decide how a press finds current geometry, and write the decision here.**
   The rule to implement unless the code rules it out:

   - A **press, release or scroll** is resolved against hits built from the
     state at that moment: `App::hits_now(vp) -> Vec<Hit<Target>>` runs the same
     build into a scratch `Frame` and discards the items. `build_hud` already
     takes `&self`, so this needs no state change; check that every builder it
     calls does too, and that the viewport `App` uses is the current one after
     a resize (find how `App` learns the size; if only `tick` tells it, the
     runner must pass the size with the pointer event or on resize).
   - **Hover** (highlight, tooltip, cursor) may use the last drawn frame's
     hits, kept as `last_hits`: it is redrawn next frame anyway.

   If a builder cannot run outside `tick` (it mutates, or needs something only
   the renderer has), stop and report which one; do not fall back to
   `last_hits` for presses without the owner agreeing.
5. Unit-test `Frame::at`: later hit wins; a point outside the hit's clip misses;
   a point inside the rectangular clip but outside the rounded clip's bounds
   misses; an empty frame returns `None`.

**Done when:** every frame is built into a `Frame`, `hits` is always empty,
nothing looks or behaves differently, and step 4's decision is written down.

### R31. Pilot: the crop aspect buttons

**Needs:** R30, R11.

`aspect_buttons` already returns one set of rectangles that is both drawn and
hit. Convert it:

1. Where the buttons are drawn, also call `frame.hit(rect, Target::Action(…))`
   for each. Add an `Action::Aspect(usize)` variant if the press does not map to
   an existing action.
2. At the top of the pointer-press path (`mouse_down_with_mods`), before the
   existing chain: resolve the pointer by R30's rule; on `Target::Action(a)`,
   `perform(a)` and return.
3. Delete the old hand-written hit test for the aspect buttons from the pointer
   path.
4. The rule "a press is taken before the marquee's own grab" must still hold:
   there is a test for presses on the aspect row; it must pass unchanged. So must
   the Process page's embedded editor, which shows the same row.
5. **Stale-geometry tests.** Each presses a button **without a tick between the
   change and the press**, and asserts the press lands on what is there now:

   - after a resize that moves the aspect row (change the viewport, press where
     the button now is: it acts; press where it was: it does not);
   - after a change that drops presets from the end of the row (a narrower
     canvas: a press on the old place of a dropped preset does nothing);
   - after a key that removes the row (`C` drops the marquee: a press on the old
     row is not an aspect press);
   - the first press after launch, with no frame drawn yet.

   If any of these needs a tick to pass, the rule from R30 is not implemented;
   fix that, do not add the tick to the test.

### R32. Hover, cursor and tooltips from the hit list

**Needs:** R31.

For the piloted surface only: the hover highlight and the tooltip come from
`last_hits` (`Hit::tip`) instead of a second geometry lookup. Add a `cursor`
field to `Hit` only when a converted control needs a non-default cursor.

After this task, write three lines in this section for the owner: what the
pilot removed (lines, a duplicated lookup), what it cost (a build per press;
measure it once, `Instant` around `hits_now` on a loaded timeline), and whether
the remaining surfaces look like the pilot or like special cases.

### R33. Roll out, one surface per commit — **Gated**

**Needs:** R32, R31's stale-geometry tests passing, and the owner's go-ahead
after reading R32's three lines. Order, easiest first:

1. the footer buttons (`footer_button`, `draw_cut_footer_button`, the
   `cut_footer_*` rectangles);
2. the header (sidebar toggle, tabs, right toggle);
3. the context row (`controls`);
4. the source rail (cards, keycaps, hover Duplicate / Remove, the grip);
5. the launch window's recent tiles (the hit rect must not scale with the
   hover lift: push the unscaled rect);
6. the timeline lanes, last.

For each: push hits where the surface draws, route presses through R30's rule,
delete the old hit test, compare captures, run the suite, and add that
surface's own stale-geometry test (the rail after a scroll; the timeline after
a zoom; the header after a resize across `CUT_COLUMNS_MIN_W`).

**Drags.** A drag keeps the target it grabbed on press until release. Never
re-resolve the target while a button is down. The timeline's edge drag
(`cut_edge_grab`, `Cut::hold_layout`) depends on this. For the timeline, add
`Target` variants that carry what the press handler needs (which clip edge,
which lane) and leave the drag code itself alone.

---

## Phase 6: a session that cannot lose frames by omission (notes §6)

The notes say to reshape the trait "with the next API version bump, not before".
R34 and R35 need no bump and can be done at any time. R36 and R37 are a bump.

**Today.** `Session` (`crates/processor-api/src/lib.rs`, about line 240) has 18
methods; `output_dimensions`, `cancellation` and `progress` are required and the
rest have defaults. Production wrappers: `ReportingSession` and `Downsized`
(`src/processor_gui.rs`), `CallBoundary` (`crates/processing/src/progress.rs`),
`Lent` (`crates/processing/src/reuse.rs`), `Rgb16Boundary`
(`crates/processing/src/negotiation.rs`), `BoundSession`
(`crates/processor-api/src/spatial.rs`).

### R34. A forwarding test for every wrapper

No API change. This turns the "every wrapping session must forward…" rules into
a test.

1. In `crates/processor-api`, behind a `#[cfg(any(test, feature = "testing"))]`
   gate (add the feature if the other crates need it), add a `Recording` session
   that counts calls to each of the 18 methods and returns recognisable values
   (one distinct frame from `drain`, another from `drain_video`, `true` from
   `reset`).
2. For each of the six wrappers, add a test that wraps a `Recording`, calls
   every `Session` method on the wrapper once, and asserts which calls reached
   the inner session.
3. The methods that must reach the inner session for every wrapper:
   `set_progress_reporter`, `set_frame_progress_reporter`, `reset`, `drain`,
   `drain_video`. For the others, assert what the wrapper does today and add a
   comment where not forwarding is deliberate.
4. If a wrapper fails one of the five, that is a real bug. Report it and fix it
   in a separate commit with its own HISTORY entry.

### R35. Survey the `Frame` / `VideoFrame` pairs

**Survey task.** The trait has `process`/`process_video`, `finish`/`finish_video`,
`drain`/`drain_video`, and `process_with_inputs`. Find every caller of the
legacy `Frame` methods in `src/` and `crates/`
(`grep -rn "\.process(\|\.finish()\|\.drain()\|process_with_inputs" src crates`).
For each, say whether it could call the `VideoFrame` method instead. Write the
result into this task's section. It decides how large R36 is.

### R36. Split wrappers from leaves — **Owner decision, gated** (API version 3)

**Gate:** R34 found a wrapper that failed to forward, or R35 found that the
legacy pairs cannot be retired without a trait change. If R34's tests pass for
all six wrappers and stay in the suite, the "must forward" rules are already
enforced by a test, and that may be enough: say so to the owner and do not
propose the bump for its own sake.

**Needs:** R34, R35, and the owner's go-ahead for a version bump, because every
external processor must be updated and `package.metadata.abner-host.version` in
`Cargo.toml` goes from 2 to 3.

The notes sketch `impl<W: Wrapper> Session for W` with "every method forwards
to `inner()` unless overridden". A blanket impl cannot be overridden per type,
so the overriding has to happen on the `Wrapper` trait itself:

```rust
pub trait Wrapper {
    fn inner(&mut self) -> &mut dyn Session;
    fn inner_ref(&self) -> &dyn Session;
    // One method per Session method, each defaulting to a forward. A wrapper
    // overrides only the ones it changes. There is no do-nothing default.
    fn process_video(&mut self, f: VideoFrame) -> Result<Vec<VideoFrame>> { self.inner().process_video(f) }
    /* … */
}
impl<W: Wrapper> Session for W { /* each method calls the Wrapper method of the same name */ }
```

A leaf processor keeps implementing `Session` directly and is unaffected.

Convert the six wrappers one per commit. R34's tests must pass unchanged after
each.

### R37. Pull-only output — **Owner decision** (same version bump as R36)

**Needs:** R36.

`process_video` and `finish_video` return nothing; `drain_video` is the only way
frames come out and is called until it returns none. Remove the legacy `Frame`
methods if R35 found no remaining caller. Every host call site that today
processes and then drains until dry (`FormatPlan::drain`, `drain_native`,
`drain_stage_native`, `drain_chain`, `Chain::drain`, `Chain::drain_video`) keeps
its drain loop and loses the code that handles frames returned by the first
call. The memory bound on a batch is enforced in that one drain. The
conversion digests (`print_conversion_digests`) must not change.

---

## Phase 7: a workspace of crates (notes §8) — **Gated**

More crates cost something in a project meant for quick experiments, and the
notes say they simplify none of the hard media paths. Nothing in this phase
after R59 and R38 starts without evidence that it pays: a build-time number, or
a boundary that is being crossed and causing bugs.

### R59. Measure builds before changing how they are split

**Survey task.** Added by the review. On the owner's machine, with a warm
`target/`, record in this section (commit hash, machine, `rustc --version`):

| Measurement | Command |
| --- | --- |
| Clean debug build | `cargo clean && cargo build --timings` |
| Rebuild after touching the UI | `touch src/app.rs && cargo build` (or `src/app/mod.rs`) |
| Rebuild after touching the player | `touch src/player.rs && cargo build` |
| Rebuild after touching media I/O | `touch src/media_io.rs && cargo build` |
| Test build after touching the UI | `touch src/app.rs && cargo test --no-run` |
| Player tests alone | `cargo test player::` wall time |

Run each rebuild three times and give the median. From `--timings`, note how
much of the root crate's time is codegen (which a split parallelises) and how
much is the dependencies (which it does not touch).

**The gate for R39 to R43:** the owner reads these numbers and R38's edges and
says go. A reasonable bar: an edit to the UI rebuilds in noticeably less time
once the player and media code are separate crates, by an amount the `--timings`
breakdown makes plausible. If the root crate's own share is small, the split
will not help and the phase stops here.

### R38. Survey module dependencies

**Survey task.** For each of `fc.rs`, `player.rs`, `probe.rs`,
`media_metadata.rs`, `media_packets.rs`, `media_io.rs`, `waker.rs`, `render.rs`,
`text.rs`, `canvas.rs`: list the `crate::` paths it uses
(`grep -n "crate::" src/player.rs | grep -o "crate::[a-z_]*" | sort | uniq -c`).
The question for each planned crate in the notes' table: which of its modules
reach into a module that would sit in a crate above it? Each such edge must be
cut before the move. Write the edges into this section. A crate whose modules
have many upward edges is not a clean boundary yet: say which, and do not plan
its extraction.

### R39. Make the root a Cargo workspace

**Needs:** R38, R59, and the owner's go-ahead on R59's gate.

The root `Cargo.toml` has no `[workspace]` today; `crates/processing` carries its
own `Cargo.lock`. Add `[workspace]` with `members` for the root package and the
two crates. Then check three things that could break:

- `cargo build-with-plugins` (the launcher under `plugins/.launcher` has its own
  `[workspace]`; it must still build and must not be pulled into the root one —
  add `exclude` if needed);
- `tools/build-with-plugins` itself;
- `./packaging/build-app.sh` (it finds the binary in `target/release`).

If `crates/processing` is built on its own anywhere (its README will say), keep
that working. Report what you ran.

### R40. Extract `abner-player`

**Needs:** R39, and R38 showing no upward edges (or those edges cut first).

`crates/player` takes `fc.rs`, `player.rs`, `probe.rs`, `vt_shim.c` and the part
of `build.rs` that compiles it (the `cc::Build` for `ab_vt`; the `open_shim.m`
build and the version stamp stay in the root), plus whatever R38 shows they need
(`media_metadata.rs` is likely). The root crate re-exports it
(`pub use abner_player as player;` or keeps `mod player` as a thin re-export) so
no call site changes in this commit. Re-run R59's rebuild measurements
afterwards and add them beside the baseline; if the UI rebuild did not get
faster, report that before extracting anything else. The FilmCraft git pin moves into this
crate's `Cargo.toml`; if another crate also depends on FilmCraft, put the pin in
`[workspace.dependencies]` so there is one. The player's tests move with it and
must still generate their ffmpeg clips.

### R41. Extract `abner-media`

**Needs:** R40, and R56 first if it is going to be done at all (split the file
where it is, then move the directory). `media_io`, `media_packets.rs`, the MKV
append code, with `fastmkv`. Same method. `media_io.rs` uses the processor crates; R38 says which.

### R42. Extract `abner-draw`

**Needs:** R30 (so `Frame` and `Hit` exist), R39. `render.rs`, `render/`,
`text.rs`, `frame.rs`, `shader.wgsl`, the embedded logo and plate assets and
their decode functions. `Frame<T>` is generic over its target from R30, so it
moves with no change.

### R43. Split the UI from the runner — **Owner decision**

**Needs:** R40 to R42.

`abner-ui` (shell, pages, actions; no winit, no AppKit) and `abner` (winit loop,
runner, `open_shim.m`, menus, CLI). The notes say the boundary "needs a clear
contract": it is `Cmd`, `FrameDesc` and the per-tick texture uploads. Bring the
owner a list of every winit or AppKit type that `src/app/` names today
(`grep -rn "winit::\|objc\|open::" src/app/`) and a proposal for each.

---

## Phase 8: one draw vocabulary (notes §7)

Each task here is independent of the others.

### R44. Move widget-level `Item` variants back to their callers

`Item::SourceFormatTags`, `Item::TagRow` and `Item::FooterSplit` are whole
widgets inside the draw vocabulary. For each: find where `render.rs` expands it,
move that expansion into a function in the module that pushes it (the function
emits `Item::Shape` / `Item::Label` / `Item::Rect`), and delete the variant.
If the expansion needs something only the renderer has (a text measurement),
stop and report: that variant stays.

### R45. One module for colour tokens

Translucent design colours are baked opaque by hand with `mix()` over their
ground at each call site. Add `src/tokens.rs` (or extend
`src/workspace_theme.rs` if that is already where theme colours live — read it
first) with one function per token that takes the ground it sits on and returns
the opaque colour. Convert call sites one surface at a time; the resulting
colour values must be identical (assert it in a test for each token before
deleting the old expression).

### R46. The launch screen's own pipeline — **Owner decision**

Shader modes 10 to 13 and `Item::Logo`, `Plate`, `LogoFloor`, `LogoShadow`,
`Vignette`, `Scanlines` exist only for the launch window, and every bind group
carries the logo and plate textures for them. Moving them to a separate small
pipeline changes the render pass structure and bind group layout. Ask the owner
before starting; bring the list of bind group slots that would be freed.

### R47. One text system — **Owner decision**

There are two: the ab_glyph atlas (`Item::Text`) and figleaf's CoreText
(`Item::Label`). TASKS.md item 8 is the same question from the other side. This
is a design decision (can CoreText through figleaf serve the mono readouts,
measuring and wrapping included?), not a task to execute. **Evidence to bring
the owner, all of it, before any conversion is proposed:**

1. An inventory: `Item::Text` uses by surface, and which `TextItem` features
   each uses (`max_width`, `wrap`, `tracking`, alignment, `VAlign`, chips and
   `TextBg`, the physical-pixel rasterising).
2. For each feature, whether figleaf's text has it today, measured the same
   way, or would need work in figleaf.
3. A side-by-side on three representative screens (the timeline with its mono
   readouts, the Process settings column with wrapped tooltips, the source
   rail at each `SourceStage`): the same frame drawn with each system, captured
   and compared for metrics, truncation points and sharpness at 1x and 2x.
4. Frame cost of each on the densest screen.

If the inventory shows features figleaf lacks, the answer may be to keep both
and write down which system each kind of text uses.

**A standing rule instead of a task:** when a surface is redrawn for another
reason, draw it with figleaf (`Item::Shape`, `Item::Label`) and not new
`Item::Rect`s, as CLAUDE.md's "Drawing Figma controls with figleaf" says. Do not
convert surfaces for its own sake.

---

## Phase 9: typed time (notes §4) — R49 and R54 promoted to step 2 of the Order

TASKS.md item 24 is a known timing bug: the player names frame `i` as
`i * frame_s` from the header's rate, so a file whose real rate differs gets
frame times that drift from the container's, a short frame count, and frames a
step never shows. Its fix is per-frame timestamps, which is the notes' `Grid`.
A correctness bug outranks restructuring, so R49 and R54 come straight after
Phase 1. The time types are introduced **only on the paths this bug touches**.
R48, the wider `cut.rs` change, stays gated.

### R49. Survey and design the frame grid — with TASKS.md item 24

*(done 2026-12-12, see HISTORY.md. The owner read the design and chose the
piecewise grid; the findings and design below stay, as R54's specification.)*

**Survey task.** Rewritten by the review; it was a pointer before. Read TASKS.md
item 24 and HISTORY 2026-12-10 (keyframe steps were made to survive the drift)
first.

1. **Where the rate-based grid is produced and used.** Known from the tree at
   `eeab3a8`, to be confirmed and completed:

   | Place | What it does |
   | --- | --- |
   | `fc::timing` | returns `(frame_s, nominal_frames)` from the header |
   | `player.rs` `grid_index(t, frame_s)` | time to frame index |
   | `player.rs`, the reader's `to_index` / `key_of` closures and `fc::frame_at(&src, index, frame_s, …)` | index to time, and the request to FilmCraft |
   | `Shared::grid` (`(frame_s, frames)`) and the clamp near `grid_index(t, frame_s).min(frames - 1)` | seek targets snapped to the grid |
   | `Shared::animation` (`starts`, the per-frame table animations already carry) | the existing real-timestamp path |
   | `App::quantize` | seek-bar targets to the frame grid |
   | the frame step (`t + 0.5/fps`, `t − 1.5/fps`) and `0.5 / fps` end-of-clip tests in `app.rs` | stepping and "at the last frame" |
   | `Cut`'s frame snap (`K`) and `cut.rs` frame info | cut points on frames |
   | `processor_gui` output grid (`Panel::shown`, `source_seek`) | a second grid, on the output rate |

   Find the rest: `grep -n "frame_s\|/ *fps\|/ self.fps\|\* *fps" src/*.rs src/app/*.rs`.
   Mark each use as "bug path" (its answer is wrong when the real rate differs
   from the header's) or "not affected".
2. **Where the real timestamps come from.** Item 24 says "per-frame timestamps
   from the packet table, as animations already carry in `starts`". Find what
   FilmCraft exposes for a video track without decoding (the sample table the
   keyframe scan already reads; `media_packets.rs` for the other containers),
   what it costs on a two-hour file (time and memory: 8 bytes a frame is about
   1.4 MB at 24 fps), and whether it is in decode or presentation order.
3. **Write the design in this section**, short:

   ```rust
   pub struct SourceTime(/* µs, i64 */);          // a clip's own presentation time
   pub struct FrameIndex(pub u64);
   pub struct Grid { /* sorted presentation times */ }
   impl Grid {
       fn frame_at(&self, t: SourceTime) -> FrameIndex;   // the frame shown at t
       fn time_of(&self, f: FrameIndex) -> SourceTime;
       fn len(&self) -> u64;
   }
   ```

   Say: where `Grid` lives (beside the player: it is the player's truth); how a
   clip with no usable table falls back (a `Grid` built from the rate, which is
   today's behaviour, behind the same type); how `starts` for animations folds
   into it or stays; what `App` reads to step a frame (`grid.time_of(frame + 1)`
   in place of the half-period nudges) and to quantise; and which "not
   affected" uses stay as `f64`. The master clock stays `f64` seconds: this
   task does not retype the app.
4. **The test clip.** Say how `cargo test` makes a file whose real rate differs
   from its header (the item names a Matroska clip at 23.98 with a 23.976
   header) and a variable-frame-rate one, small enough for the suite.

#### Findings (2026-12-12, at `f38d3cc`)

**1. Every use of the rate.** "Bug path": the answer is wrong when the real rate
differs from the header's. "Origin": correct timestamps, but in the container's
own coordinates, which FilmCraft does not always use (see 2).

| Place | What it does | Verdict |
| --- | --- | --- |
| `fc::timing` | period and count from the header rate × duration | bug path (count) |
| `fc::request(index, frame_s)` | asks for frame `i` at `(i + 0.25) · frame_s` | bug path |
| `player.rs` `grid_index`, `Shared::grid`, the clamp in `Player::seek` | target → grid frame | bug path |
| reader `to_index` / `key_of` / `decode` | cache keys and requests on the grid | bug path: cached frames carry grid times, so `shown_pts` drifts |
| reader `keyframe_before` | sync times mapped through `to_index` | bug path |
| `Shared::animation` (`starts`), `animation_frame_time`, `animation_frame_duration` | real per-frame times for animated WebP | correct; folds into `Grid` |
| `App::quantize` | seek-bar target to `round(t · fps) / fps` | bug path |
| `App::step` | `from ± 0.5 / 1.5 periods`, then adopts the grid pts | bug path |
| `App::fps_of` / `self.fps` | the FIRST clip's rate, used for every clip's steps | bug path with two clips of different rates |
| resume target (`duration − 1/fps`), the shell's last-frame clamp, the cut edge's "last frame" (`now − 1/fps`) | "the frame before" by subtraction | bug path at ends |
| frame number in the footer and the timeline (`(t · fps).round()`) | label | bug path (label drift) |
| `fmt_tc` | non-drop timecode over the rounded rate | not affected: timecode is nominal by definition |
| `0.5/fps` end-of-clip tests (backdrop, timeline thumb play), the `elsewhere` check, `pps / fps` zoom, detection `samples_count`, test tolerances | tolerances and sampling | not affected |
| `Cut::frames`, `keys`, `next_frame`, `clip_end`, `on_key` (`media_metadata::timeline`) | real packet times | origin |
| `App::split_target` fallback (`ceil(t · fps)`) when `Cut::frames` is empty | split point | bug path (only before the scan lands) |
| `processor_gui` `source_frame` / `source_seek` / `Panel::shown` | source side of the output grid, on the header rate | bug path (source side); the output grid is the plugin's declared rate and stays |
| `watermark` plan (`start · fps`, `at(i) + 0.25 · frame_s`) | detection frames by index | bug path |
| `media_io` exports, GOP repair | iterate the container's own sample times | origin |
| `recent` thumbnails, export review player | a time, or a `Player` | inherit whatever the player does |

**2. Where real timestamps come from, and what they cost.** Measured with a
temporary test on a 2-hour 23.976 fps clip (172,627 frames, 64×36, B-frames),
MP4 and MKV from the same stream:

- `media_metadata::timeline` (the packet table the timeline scan already reads)
  takes 11 to 18 ms for either container; the table is about 1.4 MB as `i64`
  µs. Packets come in DECODE order: the table must be sorted.
- FilmCraft resolves a request as "the last sample presented at or before t",
  after rounding t to the track's timebase to the NEAREST unit (so on 1 ms
  Matroska the boundary sits 0.5 ms early). Its decoded `VideoFrame::pts` is
  always 0 ("informational"), so a frame cannot tell its own time.
- Coordinates: on a clip that starts at 0 both containers' table times are
  exactly FilmCraft's frame boundaries (11 of 11 checked by which frame a request
  returns). On clips remuxed with a 1.5 s start offset, MP4 still matched, but
  FilmCraft REBASES a Matroska track to 0 while the packet table keeps 1.5 s:
  every boundary was off by the offset. A table rebuilt from container metadata
  is therefore wrong for such Matroska files.
- FilmCraft already holds the right table: each container implements
  `VideoSamples` (`count`, `pts`, `sample_at`) in its own request coordinates,
  but `MediaSource` does not expose it. Matroska opens LAZILY (Cues-driven, the
  fork's change): only the first span is indexed, and the full table needs the
  cluster walk FilmCraft does on demand (`indexed()`). The 15 ms above was a
  19 MB file already in the page cache, so it says nothing about I/O. The walk is
  exactly what fork commit `11ebe47d` removed from the open: "a 2 GB, 27-minute
  MKV not in the page cache took 3.7 s to its first picture (about 0.17 s once
  cached), and on a network volume far longer".

**3. Design.**

```rust
// src/grid.rs, beside the player: it is the player's truth.
pub struct SourceTime(pub i64);          // µs, FilmCraft's request coordinates
pub struct FrameIndex(pub u64);
pub struct Grid { starts: Arc<[i64]> }   // sorted presentation times, µs
impl Grid {
    pub fn from_times(starts: Arc<[i64]>) -> Self;
    pub fn from_rate(frame_s: f64, frames: u64) -> Self; // today's grid, same type
    pub fn frame_at(&self, t: SourceTime) -> FrameIndex;  // last start <= t, clamped
    pub fn time_of(&self, f: FrameIndex) -> SourceTime;
    pub fn len(&self) -> u64;
}
```

- **Source of the table:** a new `MediaSource` method in the pinned FilmCraft
  fork, `fn video_times(&self) -> Option<Arc<[Tick]>>`, returning the
  `VideoSamples` presentation times in request coordinates (sorted), with a
  default of `None`; proposed upstream like the fork's other commits. Rebuilding
  it in abner from `media_metadata` would have to copy FilmCraft's Matroska
  rebase rule and would break silently when that rule changes.
- **Fallback:** `None` (a source FilmCraft cannot index, or a failed walk) gives
  `Grid::from_rate`, today's behaviour behind the same type.
- **When it is built:** by the reader before its first decode, published as
  `Shared::grid` (replacing the `(f64, u64)` pair) and read by `App` through
  `Player::grid()`. For MP4 the table is in the header (`moov`), already read.
  For lazily opened Matroska a whole table at open is NOT an option: it brings
  back the cluster walk `11ebe47d` removed (3.7 s to first picture on a cold
  2 GB file). **Owner question**, between:
  - *Piecewise grid* (recommended): FilmCraft's lazy window already indexes the
    spans around the frames asked for. `video_times` returns what is indexed so
    far, and `Grid` is exact inside indexed spans and rate-based between them,
    growing as the window grows. Steps and seeks always happen where the window
    is, so they are exact; only a global frame NUMBER far from anything indexed
    stays an estimate. The open stays as fast as now.
  - *Rate grid, then swap:* walk the clusters on a background thread and swap
    to the full table when it lands. The swap changes every cached frame's key
    (a flush mid-session), and the walk competes with playback for the disk;
    on a network volume that is the slow part.
  Either way, measure a cold large 4K MKV in R54 step 2.

  **Owner's answer (2026-12-12): the piecewise grid.** R54 follows it:
  `video_times` returns the indexed spans, `Grid` holds exact spans with the rate
  between them, and a growing window extends the `Grid` without re-keying frames
  already cached (their times were exact when cached). R54 step 1's unit tests add
  a table with gaps: `frame_at` and `time_of` inside a span, between spans, and
  across a span joining its neighbour.
- **Requests:** frame `i` is asked for at `time_of(i)` exactly (FilmCraft's
  nearest rounding lands on it); the quarter-period offset and `grid_index` go.
  Cache keys are `time_of(i)` in µs, so `shown_pts` is the container's time.
- **Animations:** `starts` becomes `Grid::from_times`; `animation_frame_time`
  and the separate `starts` branches in the reader go, since every clip has a
  real table.
- **`App`:** `step` targets `grid.time_of(frame_at(from) ± 1)` of the FOCUSED
  clip and adopts it (no half-period nudges); `quantize` snaps to the nearer of
  `time_of(frame_at(t))` and the next start, as `round` does today; the "frame
  before" uses `frame_at(t) − 1`; the frame number shown is `frame_at(t)`. The
  master clock stays `f64` seconds; `SourceTime` exists only inside the player
  and `Grid`, converted at `Player`'s methods.
- **Stays `f64` and rate-based:** `fmt_tc`, the end-of-clip and `elsewhere`
  tolerances, the zoom threshold, detection sampling, test tolerances,
  `self.fps` for display.
- **Out of R54, found here:** the origin rows (`Cut::frames`/`keys`, exports, GOP
  repair) read raw container times. If FilmCraft rebases Matroska and these do
  not, a Matroska clip whose timestamps do not start at 0 has its timeline and
  export ranges off by the start offset relative to what the player shows. Only
  the player side was measured; this wants its own check (a TASKS.md item) once
  `video_times` exists, since the same table would serve both. The processor
  page's source side and the watermark plan also move to `Grid` after R54.

**4. Test clips** (ffmpeg, as the suite already does; `mkvpropedit` is the one
new tool, and tests that need it skip without it, like the ffmpeg ones):

- **Header disagrees with the stream, exaggerated:** 2 s at 25 fps into MKV,
  then `mkvpropedit clip.mkv --edit track:v1 --set default-duration=41666666`
  (a 24 fps header; checked: mkvinfo reads 24.000 over 50 packets). FilmCraft's Matroska rate is `DefaultDuration` when present,
  so the header claims 48 frames over 50 real ones. The true 23.98-in-23.976
  case drifts one frame in 6000 (over 250 s): keep that as an ignored test.
  MP4 has no such field (FilmCraft takes the rate from the median sample
  duration), so this case is Matroska only.
- **Variable rate:** a 30 fps source, `-frames:v 45 -vf
  "setpts='if(lt(N,30),N/30,1+(N-30)/15)/TB'" -fps_mode passthrough`: 1 s at
  30 fps then 1 s at 15 fps, as MP4 and MKV (checked: steps of 1/30 s, then
  1/15 s from 1.0 s).
- **Start offset:** the constant-rate clip remuxed with `-c copy
  -output_ts_offset 1.5` into MKV, the case that showed the rebase.

**Done when:** the table is complete, the design is written here, and the owner
has read it. It changes how frames are named, which is the product; do not
start R54 on an unread design.

### R54. Implement the frame grid — closes TASKS.md item 24

**Needs:** R49 read by the owner. Added by the review. **This task changes
behaviour:** it is a bug fix.

Follow R49's design. In order, one commit each:

1. `SourceTime`, `FrameIndex` and `Grid` with unit tests on hand-made tables:
   constant rate; a rate that differs from a nominal one by 1 part in 6000; a
   variable-rate table; `frame_at` at, just before and just after a boundary.
2. Build the `Grid` when a player opens and make the player's bug-path uses
   read it. A clip with no table gets the rate-built grid, and every existing
   test passes unchanged at this point.
3. Frame step and `quantize` in `app.rs` read the grid.
4. The new tests, on R49's test clips: every real frame is reached by stepping
   from 0 to the end, none twice; the frame count equals the container's; after
   stepping N frames `t` equals the container's timestamp for frame N; two
   clips with different real rates stay within a frame of each other at the
   same `t`.
5. Move item 24 from TASKS.md to HISTORY.md, and correct CLAUDE.md's "Framestep"
   paragraph, which describes the half-period offsets.

The sync suite is the acceptance test (CLAUDE.md: "sync IS the product"). Stop
and report if any existing sync or seek test needs its expectation changed: say
which and why before changing it.

### R48. `SourceTime` and `TimelineTime` in `cut.rs` only — **Gated**

**Gate:** R54 has landed (so `SourceTime` exists and is not defined twice), and
either a bug has been found that passing a source time to the lanes' pixel
conversion caused, or the owner asks for it. The rule it would enforce is
already written in CLAUDE.md and `Cut::pos` is the one way through.

In `src/cut.rs`, reuse R54's `SourceTime` and add:

```rust
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)] pub struct TimelineTime(pub f64);
```

Change only `Cut::pos` to take `SourceTime` and return `TimelineTime`, and
`Cut::source` the reverse. Fix every caller by converting at the call. That is
deliberately ugly: each conversion marks a place where the kind of time is not
yet tracked. Then make the lanes' pixel conversion (the `* pps` sites in
`src/app/timeline.rs`) take `TimelineTime`, so passing a source time there no
longer compiles. Do not go further in this task.

---

## Smaller points (notes §10)

### R50. Platform calls behind a trait

**Survey first.** List every call from Rust into AppKit or the shim
(`grep -rn "ab_[a-z_]*(" src/*.rs`, plus the `objc` uses in `lib.rs`): titlebar,
icon, drops, menus, pasteboard, panels, reveal. Then define
`trait Platform` with one method per call and two implementations, macOS and
no-op, in `src/platform.rs`; `open.rs`'s existing `#[cfg(target_os = "macos")]
mod imp` and its non-macOS twin are already most of this. The runner holds a
`Box<dyn Platform>`. Do it only after R43 is decided, since the runner's shape
depends on it.

### R51. Split CLAUDE.md — **Owner decision**

The notes say CLAUDE.md is doing three jobs: instructions, architecture
reference, decision history. It is the owner's instruction file, so do not
restructure it unasked. If the owner agrees: rules and commands stay in
CLAUDE.md; architecture moves to `docs/ARCHITECTURE.md` by section, text
unchanged; "tried and rejected" paragraphs move to HISTORY.md under their
dates. Nothing is deleted or reworded in the move.

### R52. Offscreen frames from scenarios (notes §9, second half)

**Needs:** R28, R42, and R43 decided.

Run a scenario against the UI with an offscreen wgpu target and write a PNG;
compare against a stored image with a tolerance. Worth doing only if R28's
scenarios are in real use by then. Not specified further here:
it depends on how R43 draws the UI/runner line. Known hazards from the notes:
images differ across GPU drivers and font versions (use the bundled fonts only),
and video frames need a fixed decode path (software, not VideoToolbox).

---

## Gaps and validation

Added by the review. The first version of this file planned `app.rs` in detail
and treated the two other very large files as boundaries that already existed.
These tasks cover them, without growing into another long phase: each split is
a move decided by a survey. R53 (worker cancellation), R58 (what the page split
encloses) and R59 (build measurements) are the other three validation tasks and
sit in their phases above.

### R55. Survey `media_io.rs`

**Survey task.** 5,379 lines, tests from about line 4223; nothing inside it was
read when this file was first written. It holds several export paths that share
helpers. From its outline, the groups appear to be:

| Group | Named by |
| --- | --- |
| Source model and reading | `Sample`, `Track`, `Input`, `inspect` |
| Metadata and chapters | `MetadataEdit`, `SourceMeta`, `TrackMeta`, `source_meta`, `ExportChapter`, `movie_tags`, `save_metadata_edit_in_place`, `export_metadata_copy` |
| Subtitles | `cues`, `SubTrack`, `subtitle_tracks`, the `tx3g_*`, `vtt_*` and `mkv_sub*` functions |
| Safe output | `Pending`, `write_new_export`, `ExportOutput`, `publish_by_rename`, `next_render_path`, `copy_sibling` |
| MP4 boxes and finishing | `box_bytes`, `child_boxes`, `chapter_trak`, `ilst`, `finish_mp4`, `new_mux` |
| Matroska writing | `ebml`, `mkv_track`, `MkvSink`, `remux_mkv`, `mkv_append`, `mkv_tags`, `write_attachments`, `index_appended` |
| Packet copy | `validate_copy_ranges`, `copy_ranges`, `write_packet*`, `carry_transform` |
| Re-encode of kept ranges | `H264`, `AudioFeed`, `encode_audio`, `encode_ranges`, `encode_video_ranges`, `trim_regions` |
| Entry points and planning | `export`, `export_with_cancel`, `export_with_checkpoint`, `export_input`, `smart_work` |
| Processed export pipeline | `pipeline_export_with_inputs`, `Prep`, `Feed`, `Held`, `Output`, `PipelineEncoder`, `write_frames`, the WebP writers |

Confirm or correct the groups by reading. Then, for each group, list which
other groups' private items it uses (a call graph between groups, not between
functions). Write into this section: the corrected table with line counts; the
edges; which groups can move to a file of their own with only `pub(super)`
added; which are tangled and with what; and where the tests divide. Do not
propose changing any export's behaviour or the order in which outputs are
written: the split is for reading.

### R56. Split `media_io.rs` along R55's groups

**Needs:** R55. One commit per group, least-connected first, under Rules 1 and
2 (moves only). `git mv src/media_io.rs src/media_io/mod.rs` first, as R16 does
for `app.rs`; then a file per group (`src/media_io/mkv.rs`, `mp4.rs`,
`subtitles.rs`, `metadata.rs`, `output.rs`, `copy.rs`, `encode.rs`,
`pipeline.rs`, or what R55 found). `mod.rs` keeps the entry points and
re-exports whatever other modules import, so no caller outside changes. Leave a
tangled group where it is and say so.

After each commit: `cargo test`, and the bit-exactness checks the exports have
(`print_conversion_digests`, and the export tests in `export_page.rs` and
`media_io`'s own) must give the same output. Update `docs/NATIVE-MEDIA.md` and
CLAUDE.md where they name a function's file.

### R57. Survey `processor_gui.rs`

**Survey task.** 7,721 lines, tests from about line 5039. Its `impl Panel`
block runs for about 3,100 lines (near lines 1672 to 4777). It already has
child modules (`picker.rs` at 2,075 lines, `preview_disk.rs`,
`source_indicator.rs`, `dropdown.rs`). From its outline, the parts appear to
be: the settings schema and its fields (`Choice`, `Kind`, `Field`); the preview
worker and its protocol (`Request`, `Job`, `Mailbox`, `Worker`, `Event`,
`Kept`, `StageFeedback`, `StageLive`, `StageClock`, `RateSnapshot`); two
session wrappers (`ReportingSession`, `Downsized`); small animations
(`SwitchSlide`, `CardSlide`, `CardDrag`); and `Panel`, which is the page.

Write into this section:

1. The parts, corrected, with line counts, and for `impl Panel` a grouping of
   its methods by what they serve (drawing, pointer, keys, the render queue,
   the renders pane, the mask editor glue, retiming, export hand-off).
2. Which parts use only their own types and could move to a child module as
   they are (the worker and its protocol look like the first candidate: it is
   the part with threads in it, and it should be testable without a `Panel`).
3. What `Panel` reads and writes on `App`, and what `App` reads and writes on
   `Panel` (`grep -n "panel\.\|self\.processor" src/app.rs` and the reverse).
   This is the same question R26 asks of the other pages.
4. Whether the wrappers belong in `crates/processing` beside the other four.
5. A name collision to settle: this file has its own `struct Job`, and
   `src/job.rs` now has `Job<T>`. Say which should be renamed.

Then write the split as tasks (R60 onward) in this section, in the form R18
and R19 use. Do not move anything in this task.

---

## What the review changed (2026-12-12)

For anyone comparing with the first version of this file (`629ca4f`):

- **Order.** The file was worked in number order, which put structural cleanup
  first and the one correctness fix last. The "Order" section now governs.
- **Phase 1** no longer claims cancellation or scheduling; R53 was added to
  find out what dropping a job actually stops.
- **Phase 2** commits to shared action state (R9 to R12). R13 to R15 are
  deferred with stated conditions.
- **Phase 3** gained R58, which enforces the one boundary the split can enforce
  and says plainly what it does not enclose.
- **Phase 4** scenarios are an optional tool beside the flags, with typed steps
  and waits on state. `wait:<seconds>` is gone. R29 is deferred.
- **Phase 5** resolves presses against current state, not the last frame, with
  stale-geometry tests before any rollout. `Frame<T>` is generic from the
  start and the clip model (two independent clips, not a stack) is specified.
- **Phases 6 to 8** have evidence gates: R36 only if tests show a limitation,
  crates only after R59's measurements, one text system only after an inventory
  and a side-by-side.
- **Phase 9**: R49 became a real survey and design task for TASKS.md item 24,
  R54 implements it, and both moved to step 2.
- **New coverage**: `media_io.rs` (R55, R56) and `processor_gui.rs` (R57).

## What these tasks do not cover

From the notes' "What this would not fix": none of this simplifies the player,
the cache, the exact-seek path or the export pipeline, and none of it makes the
timeline's lane geometry or the retiming preview simple. R54 changes how the
player names frames because that is a bug; R56 moves export code between files
without changing what any export does. If any other task seems to require
changing one of those, it has been misread.
