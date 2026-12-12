# Restructuring tasks

These tasks carry out the recommendations in [REWRITE-NOTES.md](REWRITE-NOTES.md),
in the order its last section gives. Read that file first: it says why each change
is wanted. This file says what to do.

Written 2026-12-12 against commit `e88e059`. Line numbers below are from that
commit and will drift. Find things by name (`grep -n "fn activate" src/app.rs`),
not by line.

Tasks are numbered R1 to R52. When one lands, replace its body here with
`*(done YYYY-MM-DD, see HISTORY.md)*` and add a HISTORY.md entry under the same
number, as TASKS.md does.

## How to work through this file

Do one task per session and one task per commit. Take the lowest-numbered task
that is not done and whose "Needs" tasks are done. Do not start a task marked
**Owner decision** until the owner has answered the question it asks.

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
functions line by line, the dependency edges between modules, and anything in
`media_io.rs`. Tasks that depend on unchecked facts begin with a survey step.

---

## Phase 1: one job type for background work (notes §5)

**Why first:** small, local, one receiver at a time.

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

Create the module and its tests. Convert nothing yet.

```rust
/// A raised flag a worker may poll. Raising it never forces anything:
/// a worker that does not read it runs to the end.
#[derive(Clone, Default)]
pub(crate) struct Cancel(Arc<AtomicBool>);
impl Cancel {
    pub(crate) fn raise(&self);
    pub(crate) fn raised(&self) -> bool;
    pub(crate) fn flag(&self) -> &AtomicBool;   // for APIs that take &AtomicBool
}

pub(crate) enum Poll<T> { Pending, Ready(T), Gone }

pub(crate) struct Job<T> { rx: Receiver<T>, cancel: Cancel }
impl<T: Send + 'static> Job<T> {
    /// Run `f` on a new thread. When it returns, send the value and call `wake`.
    pub(crate) fn spawn(wake: &Notify, f: impl FnOnce(&Cancel) -> T + Send + 'static) -> Job<T>;
    pub(crate) fn poll(&mut self) -> Poll<T>;
    pub(crate) fn cancel(&self) -> &Cancel;
}
impl<T> Drop for Job<T> { /* raises cancel */ }

/// For `Option<Job<T>>` slots: `None` = still pending or no job;
/// `Some(Some(v))` = finished; `Some(None)` = the worker ended without a value.
/// Clears the slot in the last two cases.
pub(crate) fn take<T>(slot: &mut Option<Job<T>>) -> Option<Option<T>>;
```

- `Notify` is `crate::player::Notify` (`Arc<dyn Fn() + Send + Sync>`).
- `Poll::Gone` is what `TryRecvError::Disconnected` means today: the thread
  panicked or returned without sending.
- `take` has the same return shape as the helper inside `Cut::poll`, so call
  sites keep their `match`.
- Do not add a `Progress` field. The notes sketch one; add it in the task that
  first needs it, not before.
- Register the module in `src/lib.rs` beside the others.

Tests to write in `job.rs`: a job returns its value through `poll`; `wake` is
called exactly once after the value is sent; a worker that panics yields `Gone`;
dropping a `Job` raises the flag the worker holds; `take` clears the slot on
`Ready` and on `Gone` and leaves it on `Pending`.

**Done when:** the module and tests exist, nothing else changed, checks pass.

### R2. Convert `App`'s four one-shot receivers

**Needs:** R1.

Fields: `mask_save`, `crop_export`, `frame_copy`, `source_copy` in `App`.

1. Add a field `wake: crate::player::Notify` to `App`, set in the constructor to
   a no-op (`Arc::new(|| {})`). R8 installs the real one.
2. For one field at a time: change its type from
   `Option<Receiver<X>>` to `Option<Job<X>>`; change the spawn site from
   `channel()` + `thread::spawn(move || { …; let _ = sender.send(result); })` to
   `Job::spawn(&self.wake, move |_cancel| { …; result })`; change the drain in
   `tick` from `try_recv` to `job::take`.
3. Keep every status string exactly as it is, including the
   `"… failed: worker stopped"` text for the `Gone` case.
4. Do not make any worker read `_cancel`. Today these workers run to the end
   even if the result is never read (a mask save still writes its file). That
   must stay true.

Find the sites with `grep -n "mask_save\|crop_export\|frame_copy\|source_copy" src/app.rs`.
Tests use `a.mask_save.is_none()` and similar; they keep working unchanged.

**Done when:** no `Receiver` remains in those four field types and checks pass.

### R3. Convert `KeyIndex::rx`

**Needs:** R1. Same steps as R2 for the `rx` field of `struct KeyIndex`
(`app.rs`, near line 189; spawned near `crate::cut::keyframes(&p)`).

### R4. Convert `Cut`'s one-shot receivers

**Needs:** R1.

Fields: `scan`, `cue_rx`, `encode`, `export` in `Cut` (`src/cut.rs`).

1. `Cut` has no access to `App::wake`. Give `Cut` its own `wake: Notify` field,
   passed to its constructor by `App` (pass `self.wake.clone()`). Tests that
   build a `Cut` directly pass a no-op.
2. Convert the four fields as in R2. Replace the local `fn take` inside
   `Cut::poll` with `crate::job::take` and delete the local one.
3. `Cut` already has `cancel: Arc<AtomicBool>` and `frame_cancel`, raised in its
   `Drop`. Leave both fields and the `Drop` alone in this task. Where a worker
   closure captured `cut.cancel.clone()`, it keeps doing so.
4. Inside `Cut::poll`, a finished `encode` spawns a new scan. That spawn becomes
   a `Job::spawn` too.

**Done when:** `cut.rs` has no `Option<Receiver<…>>` for these four, the local
`take` is gone, checks pass.

### R5. Add a streaming job and convert `frame_rx` and `wave_rx`

**Needs:** R4.

1. Add to `job.rs`:

   ```rust
   pub(crate) struct Stream<T> { rx: Receiver<T>, cancel: Cancel }
   impl<T: Send + 'static> Stream<T> {
       /// `f` gets a sender; each `send` also calls `wake`. `send` returns false
       /// once the receiving side is gone, so the worker can stop.
       pub(crate) fn spawn(wake: &Notify, f: impl FnOnce(&Cancel, &dyn Fn(T) -> bool) + Send + 'static) -> Stream<T>;
       /// Everything that has arrived, and whether the worker has ended.
       pub(crate) fn drain(&mut self, each: impl FnMut(T)) -> bool;
   }
   impl<T> Drop for Stream<T> { /* raises cancel */ }
   ```

   Test it: messages arrive in order; `drain` returns `true` only after the
   worker ends; drop raises the flag.
2. Convert `frame_rx` and `wave_rx`. The batch handling inside the loops
   (sorting `frame_info`, appending `wave`) moves into the `each` closure
   unchanged.
3. `frame_cancel` and `cancel` exist to stop these two readers. Now that each
   `Stream` carries a `Cancel`, pass `stream_cancel.flag()` where the reader
   takes `&AtomicBool`, and remove `frame_cancel` if nothing else reads it.
   Check with `grep -n "frame_cancel\|\.cancel\b" src/cut.rs`. If `cancel` is
   still read by the export or encode job, leave `cancel` in place.
4. `start_frame_reader` restarts the reader. Confirm the old reader is still
   cancelled on restart (replacing the `Stream` drops the old one, which raises
   its flag).

**Done when:** both fields are `Option<Stream<…>>` and checks pass.

### R6. Convert the thumbnail workers

**Needs:** R5.

- `RecentRow::workers: Vec<Receiver<recent::ThumbResult>>` becomes
  `Vec<Job<recent::ThumbResult>>`. The thread is spawned in `src/recent.rs`
  with `thread::Builder` and a name; add a `Job::spawn_named(name, wake, f)` if
  you need to keep the thread name (keep it: names show in profiles).
- `CutThumbs` holds both `tx` and `rx` of one channel shared by many short
  workers. Read `tick_cut_thumbs` and the `cut-thumb` spawn site first. If each
  worker sends one message, a `Vec<Job<ThumbMsg>>` replaces the shared channel.
  If workers send several messages each, leave `CutThumbs` as it is and write
  one line in this task's HISTORY entry saying why.
- Timeline thumbnail jobs must still not start while a seek is landing
  (CLAUDE.md: "attention owns the decoder"). That check stays where it is.

### R7. Survey the receivers that stay

**Needs:** nothing. **Survey task.**

For each of `App::movie_warnings`, the Process panel's `rx: Receiver<Event>`,
the export job's `done`, `watermark::Task::receiver`, and the three receivers in
`media_io.rs`, write two lines: what sends on it, and whether `Job` or `Stream`
fits without changing its behaviour. The expected answer for most is "leave it":
the panel and export page have their own cancel and progress protocols, and the
`media_io` ones are pipeline stages inside one export. Convert only
`watermark::Task` if it is a plain one-shot. Put the findings in the HISTORY
entry.

### R8. Wake the loop from jobs and stop keeping it hot for them

**Needs:** R2 to R6. **This task changes behaviour:** the loop may sleep while a
job runs, and wakes when it finishes.

1. Read how players get their waker: `src/lib.rs` near `let notify: player::Notify
   = Arc::new(move || worker_waker.wake())` (about line 551), and `src/waker.rs`.
2. Add `App::set_wake(&mut self, wake: Notify)`. It stores the handle and passes
   a clone to the existing `Cut`, if any. The runner calls it right after it
   builds its `notify`. Every later `Cut` gets `self.wake.clone()` (already true
   from R4).
3. In `App::tick`, find `let animating = …`. For each term that exists only
   because a converted job is pending (for example `self.source_copy.is_some()`),
   check whether that job also drives something that animates on screen (a
   spinner, a progress bar). If it does, leave the term. If it does not, remove
   it. List each term and your decision in the commit message.
4. Run the app and check by hand that a mask save (`--mask`, then `S` in the
   window) still shows "Saved …" promptly, and that an idle window with no job
   uses no CPU (`top -pid`).

**Done when:** jobs wake the loop, the decisions are listed, checks pass.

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

### R13. Intent keys become actions

**Needs:** R11.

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

### R14. Raw keys through one lookup

**Needs:** R13. This is the largest task in the phase. Do it in the slices
below, one commit each.

Goal: `App::key` becomes

```rust
pub fn key(&mut self, k: Key) {
    /* text-field and page-owned handling that returns early, as today */
    if let Some(a) = self.key_action(k) { self.perform(a); }
}
fn key_action(&self, k: Key) -> Option<Action>   // reads state, changes nothing
```

`key_action` takes `&self`. That is the point: what a key means is decided
without side effects, so a scenario file or a test can ask the same question.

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

### R15. A text form for actions

**Needs:** R14.

Add `impl std::str::FromStr for Action` and `impl std::fmt::Display for Action`
in `action.rs`. Form: `name` or `name:argument`, lower case, for example
`tool:timeline`, `view:delta`, `cut:split`, `toggle:inspector`, `seek:2.5`.
Add an `Action::Seek(f64)` variant performing an exact seek to that time through
the existing `seek_all` path if no such action exists.

Every variant must round-trip: write a test that, for one value of each variant,
`a.to_string().parse::<Action>()` gives back the same action. If `Action` cannot
derive `PartialEq` because of an `f64`, compare the strings.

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
  `frame_detail_boot`, `cut_boot`. Phase 4 replaces these, so do not spend
  effort beyond grouping them.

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

### R27. The `Page` trait and `Ctx` — **Owner decision**

**Needs:** R26.

Do not start this without the owner. The notes say `Ctx` "needs to be designed
against the four pages at once" and that a `Ctx` exposing everything "is `App`
under another name". What to bring to the owner: the four "Uses from App" lists
from R26, the size of their union, and which entries are read-only. The owner
decides whether the trait is worth it and what `Ctx` holds. Only then write
implementation tasks.

---

## Phase 4: scenarios, live-window half (notes §9)

### R28. `--scenario <file.toml>`

**Needs:** R15.

1. Define the file in a new `src/scenario.rs`, deserialized with serde and
   `deny_unknown_fields` like the config:

   ```toml
   sources = ["a.mp4", "b.mp4"]
   size = [1280, 800]          # optional, logical px
   actions = ["tool:timeline", "seek:2.5", "cut:split", "toggle:inspector"]
   ```

2. Parse it in `src/lib.rs` where the flags are parsed (the loop starting about
   line 198). A missing file, an unknown key or an action that does not parse
   exits with code 2 before the window opens, naming the file and the bad entry,
   as config errors do.
3. `sources` are loaded exactly as positional file arguments are. `size` sets
   the initial window size.
4. Actions run after load, in order, one per tick, starting once `App::ready()`
   is true, each through `App::perform`. Hold the list in `App` (the `Pending`
   group from R23 is the place). Add one pseudo-step, `wait:<seconds>`, that
   holds the queue for that long; some states need a worker to finish first
   (the keyframe scan before a split).
5. An action that is disabled when its turn comes is logged at `warn` with its
   text and skipped. Do not retry.
6. Test: a scenario with two actions is applied in order by ticking an `App`
   in a unit test (no window needed; use the helpers the existing tests use,
   `tick_until` among them).
7. Add `--scenario` to the `--help` text and to CLAUDE.md's "Rules" section
   beside the capture advice.

### R29. Express the capture flags as actions

**Needs:** R28.

The capture flags are: `--crop`, `--mask`, `--cut`, `--no-detail`,
`--no-inspector`, `--no-sources`, `--sources-width`, `--frame-detail`,
`--frame-changes`, `--timeline-frames`, `--processor-mask`,
`--processor-mask-ask`, `--processor-autodetect`, `--processor-autodetect-run`,
`--processor-render`.

For each flag, one commit or a few flags per commit:

1. Read what the flag does today in `lib.rs` (some already call
   `runner.app.key(Key::Char('m'))`; others set a `pending_*` field or call a
   setter).
2. Make sure an `Action` (or a short list of them) reaches the same state. Add
   variants where none exists: for example `sources-width:<px>`,
   `crop:<x,y,w,h>`, `cut:<in,out,…>`.
3. Change the flag's handling to push those actions onto the scenario queue.
   **The flag keeps working.** CLAUDE.md, HISTORY.md and the docs refer to these
   flags, and removing them is the owner's call, not this task's.
4. Compare a capture made with the flag before and after.
5. When a `pending_*` field has no remaining writer, delete it.

Flags that are not capture flags (`--config`, `--view`, `--export`,
`--export-run`, `--process`, `--processor`, `--processor-settings`,
`--add-processor`, `--duplicate`, `--reuse-window`, `--new-window`,
`--no-video-splash`, `--help`) are out of scope.

---

## Phase 5: one layout pass for drawing and hit regions (notes §2)

**Today.** Drawing pushes `Item`s into a `Vec<Item>`. Pointer handling calls the
same geometry functions again (`Workspace::new`, `controls`, `cut_lanes`,
`SourceRailLayout`, `aspect_buttons`) and tests rectangles by hand.

Start this phase only after Phase 3 through R20, so each surface is in its own
file.

### R30. Introduce `Frame`

1. Add to `src/render.rs` (or a new `src/frame.rs` if you prefer; the renderer
   must not depend on `app`):

   ```rust
   pub struct Frame { pub items: Vec<Item>, pub hits: Vec<Hit> }
   pub struct Hit {
       pub rect: RectPx,
       pub clip: Option<RectPx>,       // the Item::Clip in force when it was pushed
       pub target: Target,
       pub tip: Option<String>,
   }
   pub enum Target { Action(crate::action::Action) /* more variants arrive with R33 */ }
   impl Frame {
       pub fn push(&mut self, item: Item);                 // tracks the current clip
       pub fn hit(&mut self, rect: RectPx, target: Target) -> &mut Hit;
       pub fn at(&self, x: f32, y: f32) -> Option<&Hit>;   // last pushed wins; outside its clip = no hit
   }
   ```

2. `Frame::push` must watch for `Item::Clip` and `Item::RoundedClip` so `hit`
   can record the clip in force.
3. Change the top-level build call in `App::tick` to build into a `Frame`, and
   pass `&mut frame.items` to the existing `build_*` functions. No builder
   changes signature yet. `App` keeps the finished frame's `hits` as
   `last_hits` for the next pointer event.
4. Unit-test `Frame::at`: later hit wins; a point outside the hit's clip misses;
   an empty frame returns `None`.

**Done when:** every frame is built into a `Frame`, `hits` is always empty,
nothing looks or behaves differently.

### R31. Pilot: the crop aspect buttons

**Needs:** R30, R11.

`aspect_buttons` already returns one set of rectangles that is both drawn and
hit. Convert it:

1. Where the buttons are drawn, also call `frame.hit(rect, Target::Action(…))`
   for each. Add an `Action::Aspect(usize)` variant if the press does not map to
   an existing action.
2. At the top of the pointer-press path (`mouse_down_with_mods`), before the
   existing chain: look up `self.last_hits` at the pointer; on
   `Target::Action(a)`, `perform(a)` and return.
3. Delete the old hand-written hit test for the aspect buttons from the pointer
   path.
4. The rule "a press is taken before the marquee's own grab" must still hold:
   there is a test for presses on the aspect row; it must pass unchanged. So must
   the Process page's embedded editor, which shows the same row.

The first press after launch has no previous frame. Check that a test which
presses without ticking first still passes; if not, the test must tick once, and
you report that as a behaviour difference.

### R32. Hover, cursor and tooltips from the hit list

**Needs:** R31.

For the piloted surface only: the hover highlight and the tooltip come from
`last_hits` (`Hit::tip`) instead of a second geometry lookup. Add a `cursor`
field to `Hit` only when a converted control needs a non-default cursor.

### R33. Roll out, one surface per commit

**Needs:** R32. Order, easiest first:

1. the footer buttons (`footer_button`, `draw_cut_footer_button`, the
   `cut_footer_*` rectangles);
2. the header (sidebar toggle, tabs, right toggle);
3. the context row (`controls`);
4. the source rail (cards, keycaps, hover Duplicate / Remove, the grip);
5. the launch window's recent tiles (the hit rect must not scale with the
   hover lift: push the unscaled rect);
6. the timeline lanes, last.

For each: push hits where the surface draws, route presses through `last_hits`,
delete the old hit test, compare captures, run the suite.

**Drags.** A drag keeps the target it grabbed on press until release. Never
re-resolve the target from `last_hits` while a button is down. The timeline's
edge drag (`cut_edge_grab`, `Cut::hold_layout`) depends on this. For the
timeline, add `Target` variants that carry what the press handler needs (which
clip edge, which lane) and leave the drag code itself alone.

Stop and report if a surface's press handling depends on state computed between
draw and press in a way a one-frame-old hit list cannot give.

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

### R36. Split wrappers from leaves — **Owner decision** (API version 3)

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

## Phase 7: a workspace of crates (notes §8)

### R38. Survey module dependencies

**Survey task.** For each of `fc.rs`, `player.rs`, `probe.rs`,
`media_metadata.rs`, `media_packets.rs`, `media_io.rs`, `waker.rs`, `render.rs`,
`text.rs`, `canvas.rs`: list the `crate::` paths it uses
(`grep -n "crate::" src/player.rs | grep -o "crate::[a-z_]*" | sort | uniq -c`).
The question for each planned crate in the notes' table: which of its modules
reach into a module that would sit in a crate above it? Each such edge must be
cut before the move. Write the edges into this section.

### R39. Make the root a Cargo workspace

**Needs:** R38.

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
no call site changes in this commit. The FilmCraft git pin moves into this
crate's `Cargo.toml`; if another crate also depends on FilmCraft, put the pin in
`[workspace.dependencies]` so there is one. The player's tests move with it and
must still generate their ffmpeg clips.

### R41. Extract `abner-media`

**Needs:** R40. `media_io.rs`, `media_packets.rs`, the MKV append code, with
`fastmkv`. Same method. `media_io.rs` uses the processor crates; R38 says which.

### R42. Extract `abner-draw`

**Needs:** R30 (so `Frame` and `Hit` exist), R39. `render.rs`, `render/`,
`text.rs`, `shader.wgsl`, the embedded logo and plate assets and their decode
functions. `Target::Action` in `Frame` names `Action`, which lives in the app:
make `Frame` and `Hit` generic over the target type (`Frame<T>`) before the
move so the draw crate does not depend on the UI.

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
measuring and wrapping included?), not a task to execute. Bring the owner a
count of `Item::Text` uses by surface and which `TextItem` features each uses
(`max_width`, `wrap`, `tracking`, chips).

**A standing rule instead of a task:** when a surface is redrawn for another
reason, draw it with figleaf (`Item::Shape`, `Item::Label`) and not new
`Item::Rect`s, as CLAUDE.md's "Drawing Figma controls with figleaf" says. Do not
convert surfaces for its own sake.

---

## Phase 9: typed time (notes §4)

The notes put this last, "only if a timing bug justifies it". TASKS.md item 24
(the player's frame grid is the header's rate, not the file's) is such a bug,
and its fix (per-frame timestamps from the packet table) is the notes' `Grid`.
So R49 should be done together with item 24, by whoever does item 24.

### R48. `SourceTime` and `TimelineTime` in `cut.rs` only

A contained first step. In `src/cut.rs`:

```rust
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)] pub struct SourceTime(pub f64);
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)] pub struct TimelineTime(pub f64);
```

Keep `f64` inside for now; the notes' `Rational` is a later change. Change only
`Cut::pos` to take `SourceTime` and return `TimelineTime`, and `Cut::source` the
reverse. Fix every caller by wrapping and unwrapping at the call
(`cut.pos(SourceTime(t)).0`). That is deliberately ugly: each `.0` marks a place
where the kind of time is not yet tracked. Then make the lanes' pixel conversion
(the `* pps` sites in `src/app/timeline.rs`) take `TimelineTime`, so passing a
source time there no longer compiles. Do not go further in this task.

### R49. A `Grid` backed by real timestamps — do with TASKS.md item 24

Not specified here: it is item 24's design. When that work is planned, the
notes' `Grid { frame_at, time_of }` over a pts table is the shape to use, and
frame stepping becomes `frame + 1` on it in place of the `t + 0.5/fps` and
`t − 1.5/fps` nudges. Variable-frame-rate files are the reason the table must be
the real timestamps and not a rate.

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
compare against a stored image with a tolerance. Not specified further here:
it depends on how R43 draws the UI/runner line. Known hazards from the notes:
images differ across GPU drivers and font versions (use the bundled fonts only),
and video frames need a fixed decode path (software, not VideoToolbox).

---

## What these tasks do not cover

From the notes' "What this would not fix": none of this simplifies the player,
the cache, the exact-seek path or the export pipeline, and none of it makes the
timeline's lane geometry or the retiming preview simple. If a task seems to
require changing one of those, it has been misread.
