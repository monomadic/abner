# If abner were written again: structural notes

Written 2026-12-10 against commit `7b3e7b9`. Revised 2026-12-12 after a review:
the claims for jobs, actions, the hit list and scenarios were narrowed to what
they deliver, sections 11 and 12 were added, and the order at the end was
changed to put the one correctness fix ahead of restructuring.
[REWRITE-TASKS.md](REWRITE-TASKS.md) breaks this into tasks.

The question: same language, same dependencies (winit, wgpu, FilmCraft, figleaf,
fastmkv, ab_glyph, the AppKit shim), same product. What would change in how the
code is organised?

This is not a plan to rewrite. It is a list of structural choices that would be
made differently with what is known now, each with the evidence for it in today's
tree and what it would cost. The last section orders them as changes that could be
made to the existing code one at a time.

## How this was checked

The claims below come from the architecture notes in `CLAUDE.md` and from
measurements of the tree (line counts, type definitions, greps), not from a
line-by-line read of every module. Function lengths are from a simple scan and are
approximate. Where a number is given, it was measured on the commit above.

## What would stay exactly as it is

These are the decisions that make the product what it is. A rewrite that changed
any of them would be a different, worse tool.

- **One master clock, no per-player pacing.** The app owns `t`; each player is
  drained with `take_upto(t)`. Sync is by construction, pause is "stop advancing
  `t`", speed is a scale on `dt`.
- **The frame cache is the queue.** A pts-keyed cache with contiguous-run tracking,
  served on the caller's thread when the span is resident.
- **Exact seeks only, coalesced.** Never a seek per pointer event; never a
  keyframe-landing seek bar.
- **A failed seek fails the player.** A silently unsynced stream is the one thing
  the product must not show.
- **Cuts are ranges removed in source time.** The model, the player and the export
  read the same numbers.
- **The config overlay.** One embedded default file that is the complete key set,
  a deep-merged user file, `deny_unknown_fields`, exit before the window opens.
- **The external processor boundary.** A generic API crate, a registry supplied at
  the entry point, composition outside the repository.
- **No node canvas.** An ordered strip, not a graph editor.
- **The renderer measures what it owns.** Text runs, the wordmark, the plate's
  horizon: the app never estimates them.
- **`schedule.rs` as the only owner of the redraw cadence.**

## The shape of the problem

| File | Lines | Notes |
| --- | ---: | --- |
| `src/app.rs` | 14,293 | about 9,860 before the test module at line 9865 |
| `src/processor_gui.rs` | 7,721 | tests from line 5039 |
| `src/media_io.rs` | 5,379 | tests from line 4184 |
| `src/export_page.rs` | 2,867 | |
| `src/render.rs` | 2,186 | |
| `src/cut.rs` | 2,102 | |
| `src/player.rs` | 1,824 | |
| `src/lib.rs` | 1,628 | window loop, CLI, runner |

`App` is one struct with about 150 fields. Its main `impl` block runs from line
809 to line 6100. `app.rs` holds 534 functions and 190 constants.
`build_cut_timeline` is about 750 lines, `tick` about 550 and `key` about 230.

The project describes itself as "deliberately slim — one crate, a handful of
modules". That was true when it was a two-clip A/B player. It now has six
workspace pages, a processing pipeline, an export queue, a mask editor with
autodetect, and multiple windows. The structure did not change when the scope did,
and most of the changes below follow from that.

A second symptom: `CLAUDE.md` carries a large number of rules of the form "never
do X" and "every Y must also do Z". Each one is an invariant the compiler does not
know about. Several of the changes below exist to move those rules out of prose.

---

## 1. Pages behind one trait, with `App` reduced to the shell

**Today.** `WorkspacePage` has six variants (Sources, Mask, Crop, Timeline,
Process, Export). Process and Export already live in their own modules
(`processor_gui::Panel`, `export_page::Page`) and each has its own `key`. The
other four are interleaved inside `App`: their fields sit side by side in the one
struct, and `tick`, `key`, `mouse_down` and the `build_*` functions branch on the
current page.

**Instead.**

```rust
trait Page {
    fn layout(&mut self, shell: &Shell, cx: &Ctx) -> PageLayout;
    fn draw(&self, layout: &PageLayout, out: &mut Frame);
    fn pointer(&mut self, ev: Pointer, layout: &PageLayout, cx: &mut Ctx) -> Handled;
    fn action(&mut self, a: Action, cx: &mut Ctx) -> Handled;
    fn tick(&mut self, cx: &mut Ctx);
    fn animating(&self) -> bool;
}
```

`App` keeps what every page shares: the clip list, the master clock and seek
coalescing, the view transform, the shell (header, rail, footer, transport), and
the current page. `Ctx` is the narrow handle a page gets on those.

Each page owns its own state. The cut drag state, the crop grab, the mask undo
stack and the autodetect review stop being fields of `App`.

**What it buys.** A change to the timeline cannot break crop. Each page can be
read alone. Page tests construct a page and a `Ctx`, not a whole `App`.

**Cost.** `Ctx` is the hard part. The pages share a lot (the focused clip, the
clock, the zoom, the status line), and a `Ctx` that exposes everything is `App`
under another name. It needs to be designed against the four pages at once.

## 2. One layout pass that produces drawing and hit regions together

**Today.** "One geometry for drawing AND hit testing" is the rule, and it is kept
by hand in each place: `Workspace`, `cut_lanes`, `SourceRailLayout`,
`aspect_buttons`, `controls`. Each is a separate function that both the draw path
and the pointer path must remember to call. The notes record the bugs this
prevents ("shell clicks cannot paint", "a press is taken before the marquee's own
grab", "the hit rect never scales").

**Instead.** A frame is built once into a structure that carries both:

```rust
struct Frame {
    items: Vec<Item>,          // draw list, in paint order
    hits: Vec<Hit>,            // in the same order; last one wins
}
struct Hit { rect: RectPx, clip: Option<RectPx>, target: Target, cursor: Cursor, tip: Option<Tip> }
```

A control is pushed with one call that adds its items and its hit region.
Pointer events are resolved against the previous frame's `hits`, topmost first.
Hover, tooltips and cursors come from the same list.

This is immediate-mode in shape but it is not a general UI toolkit. There are no
widget trees and no automatic layout; geometry stays explicit, as now.

**What it buys.** A control cannot be drawn without being hittable where it was
drawn, or the reverse. Clipping applies to hits the same way it applies to paint.
Tooltips ("icon-only tools that name themselves on hover") and cursor changes stop
needing their own geometry lookups.

**Cost.** Drags need care: a drag in progress must keep its target when the
layout under it changes (the timeline's edge drag already handles this with
`timeline.edge_grab`). The hit list has to carry enough for that.

There is a larger hazard, and the sentence above ("resolved against the previous
frame's `hits`") walks into it. Today a press is tested against geometry
computed at the press. A list from the last drawn frame is one frame old, and
the layout can change in between without a redraw: a resize, a scroll, a key
that toggles a panel, a worker's result. Drawing and input would agree with
each other and both be late. So presses, releases and scrolls must resolve
against hits built from the current state (the same build run again with the
items discarded); only hover may use the last frame's. That costs a build per
press and needs every builder to run outside the draw path. If one cannot, this
change does not go ahead on that surface.

Two details belong in the first version, not a later one. The hit's target is a
type parameter, so the draw side never depends on the UI's `Action`. And the
clip a hit records follows the renderer's model, which is one rectangular clip
and one independent rounded clip, not a stack.

## 3. One action vocabulary

**Today.** There are five enums for "something the user asked for":

- `Key` (public, `app.rs:49`): keyboard intents, mapped in `lib.rs`, which
  mentions `Key::` 58 times.
- `Action` (private, `app.rs:9115`): what a button press means. About 37 variants.
- `CutAction`: nested inside `Action`, also reached from keys.
- `MenuAction` (`open.rs:16`): native menu picks.
- `Cmd` (`app.rs:103`): what `App` asks the runner to do.

The same intent appears in several. Export is `Key` (⌘E), `MenuAction::Export`,
`Action::Export` and the `--export-run` flag. Each path has its own guard for
whether it is allowed.

**Instead.** One public `Action` enum for user intents, and one function that
answers whether an action is available and whether it is checked:

```rust
fn state(&self, a: &Action) -> ActionState   // { enabled, checked, label }
fn perform(&mut self, a: Action)
```

The key map is a table from key chord and context to `Action`, in the config's
terms. Menus are a table of `Action`s; `ab_sync_menus` asks `state` for each.
Buttons carry an `Action`. Capture flags become a list of `Action`s to perform
after load. `Cmd` stays, as the separate thing it is: requests from the app to
the platform.

**What it buys.** A disabled button, a greyed menu item and an ignored key can no
longer disagree. A new command is added in one place. The key bindings become
data, which is most of the way to making all of them configurable.

**Cost.** Uneven. This section describes one design but it is two commitments.
Shared state for controls and menus (`state` and `perform`, with menu picks
mapped onto actions) is mechanical and removes a real duplication. Routing
every key through `Action` and giving every action a text form is a larger
design choice: it reshapes `App::key` and adds a grammar to maintain. In the
existing code only the first is clearly worth doing. The second waits for a
feature that needs it (configurable bindings, a command palette); scenarios do
not, since typed steps serve them better than strings.

## 4. Typed time

**Today.** Time is `f64` seconds almost everywhere (`f64` appears 117 times in
`app.rs`, 127 in `cut.rs`). Several distinct quantities share that type:

- source time (a clip's own pts),
- timeline time (source time minus the cuts before it, `Cut::pos` / `Cut::source`),
- processed-output time on a retimed grid,
- the master clock.

The notes carry the consequences as rules: "never write `(t - t0) * pps` for a
source time"; framestep uses `t + 0.5/fps` and `t − 1.5/fps` "so pts rounding
can't re-land on the same frame"; seek-bar targets are quantised to the frame
grid; the Process page keeps the clock on output time while seeking players half
a source frame early.

**Instead.**

```rust
struct SourceTime(Rational);     // a clip's own time
struct TimelineTime(Rational);   // after cuts close up
struct OutputTime(Rational);     // on a processed chain's grid
struct FrameIndex(u64);

impl Cut  { fn pos(&self, t: SourceTime) -> TimelineTime; fn source(&self, u: TimelineTime) -> SourceTime; }
impl Grid { fn frame_at(&self, t: SourceTime) -> FrameIndex; fn time_of(&self, f: FrameIndex) -> SourceTime; }
```

Only `TimelineTime` converts to pixels on the lanes. Stepping is `frame + 1`
on a grid, not a float nudge. FilmCraft and the processor API already use
rationals and integer timestamps at their boundaries; the floats are in between.

**What it buys.** The timeline rule becomes a type error. Frame stepping and
quantising lose their epsilon arithmetic. The retiming logic on the Process page
gets names for the two grids it is converting between.

**Cost.** High in a rewrite and very high as a retrofit, since time touches
everything. Variable-frame-rate sources mean a "grid" is a pts table, not a
rate, so `Grid` must be backed by the real timestamps. The half-period offsets
exist because of real pts jitter; the typed version has to handle the same files.

One part of this is not optional. TASKS.md item 24 is a known bug: the player
names frames from the header's rate, so a file whose real rate differs drifts
from its container, reports a short frame count and has frames a step never
shows. Its fix is exactly `Grid` over real timestamps. That piece should be
built for the bug, with `SourceTime` and `FrameIndex` introduced on the paths
the bug touches and nowhere else. The rest of this section stays a rewrite-only
idea until another bug asks for it.

## 5. One job type for background work

**Today.** There are 18 `Receiver` fields across `App`, `Cut`, the recent row,
the export page and the processor panel: keyframe scan, cues, waveform, frame
info, encode, export, mask save, crop export, frame copy, source copy, movie
warnings, recent thumbnails, timeline thumbnails, the preview worker. Each is an
`Option<Receiver<…>>` with its own spawn, its own drain in `tick`, and its own
answer to cancellation, progress, and waking the event loop. `cut.rs` has a local
`take` helper for exactly this pattern.

**Instead.**

```rust
struct Job<T> { rx: Receiver<T>, cancel: Cancel }

impl<T> Job<T> {
    fn spawn(wake: &Notify, f: impl FnOnce(&Cancel) -> T + Send) -> Job<T>;
    fn poll(&mut self) -> Poll<T>;      // Pending | Ready(T) | Gone
}
impl<T> Drop for Job<T> { /* raises cancel */ }
```

As built (`src/job.rs`, R1 to R8) there is no progress handle: no converted
worker reports progress. Dropping a job raises its cancel flag, for a worker
that reads it (see below: most do not). Every job calls the runner's waker once
when it finishes (`App::set_wake`, R8), so the loop need not stay hot while one
runs. The streaming variant, `Stream<T>`, carries the timeline's frame info and
waveform; the recent and timeline thumbnails are one `Job` per file, and the
preview worker and the other receivers R7 lists stay as they are.

**What it buys.** One way to hand back a result, to tell "still running" from
"ended without a value", and to wake the loop when a worker ends.

**What it does not buy, unless more is done.** The first version of this section
claimed two things the type does not deliver.

- *Cancellation.* Dropping a job raises a flag. Work stops only if the worker
  reads it, and only one does: the timeline's frame-info reader (R5) stops at
  its next packet. The mask save, the crop export and the frame copy must finish
  what they write, and the others were not written to check. So "dropping a job
  cancels it" is true of the flag and false of the work. R53 surveyed which
  workers could honour it and found that detached work can pile up when a clip
  or window closes; the background reads are TASKS.md item 30, and long user
  work moves to a process-level job service (items 26 to 29) that outlives
  windows instead of being cancelled with them.
- *Scheduling.* "Attention owns the decoder" does not become a job-runner
  priority: there is no runner, only threads, and the thumbnail guard stays the
  explicit check it is. A scheduler would be a separate design, justified by a
  case the guard does not cover. None is known.

**Cost.** Low. It can be introduced one receiver at a time, and it is worth
that much. It is a local cleanup, not a fix for a class of bugs.

## 6. A processor session that cannot lose frames by omission

**Today.** `Session` has 18 methods, three of them required. The rest default to
"do nothing" or "no frames". There are six production wrappers
(`ReportingSession`, `Downsized`, `Rgb16Boundary`, `Lent`, `CallBoundary`,
`BoundSession`). The notes say, in four separate places, that every wrapping
session must forward: both progress reporter setters, `reset`, `drain`, and
`drain_video`. A wrapper that forgets `drain` "loses frames without an error".

The defaults are the problem. A default that is correct for a leaf processor is
silently wrong for a wrapper, and the trait cannot tell them apart.

**Instead.** Two changes.

Split the trait by role. A leaf implements the small core (process, finish,
dimensions). A wrapper implements a different trait that has no defaults for the
forwarding methods:

```rust
trait Wrapper { fn inner(&mut self) -> &mut dyn Session; /* plus only what it changes */ }
impl<W: Wrapper> Session for W { /* every method forwards to inner() unless overridden */ }
```

Make output pull-only. `process` accepts a frame and returns nothing; `drain`
is the single way frames come out, called until empty. `finish` flushes and the
same `drain` empties it. Today frames leave through three paths (`process`,
`finish`, `drain`), each in a `Frame` and a `VideoFrame` flavour, and callers must
drain every stage after each. With one output path there is nothing to forget.

**What it buys.** The four "must forward" rules disappear. The held-back-frames
mechanism stops being an add-on and becomes the only mechanism. The memory bound
on a batch is enforced at one call.

**Cost.** This is an API version bump for every external processor
(`package.metadata.abner-host` is at version 2). The `Frame` / `VideoFrame`
pairs suggest a migration is already half done; finishing it first would shrink
the trait before reshaping it.

## 7. One draw vocabulary and a smaller shader

**Today.** `Item` has more than twenty variants at three levels of abstraction:

- primitives: `Rect`, `Text`, `Triangle`, `Clip`, `Video`;
- figleaf: `Shape`, `Label`;
- whole widgets: `SourceFormatTags`, `TagRow`, `FooterSplit`;
- launch screen pieces: `Logo`, `Plate`, `LogoFloor`, `LogoShadow`, `Vignette`,
  `Scanlines`, `FrameIcon`.

The single shader has 14 modes. Four of them (10–13) and three `Item` variants
exist only for the launch window, and every bind group carries the logo, plate
and thumbnail textures so those modes can be keyless. There are two text systems:
the ab_glyph atlas (`Item::Text`) and figleaf's CoreText (`Item::Label`).
Translucent design tokens are baked opaque by hand with `mix()` because blending
is linear.

**Instead.**

- UI chrome is figleaf from the start: shapes, strokes, shadows and labels. No
  `Item::Rect` beside `Item::Shape`. Icons become figleaf paths, not assemblies
  of rects and triangles ("there is no path primitive").
- One text system. CoreText through figleaf if its measuring and wrapping can
  serve the mono readouts; otherwise the atlas for everything and figleaf's text
  only where an effect needs it. Two is the expensive answer.
- The main pipeline keeps what is specific to this product: video quads, the
  compare modes (delta, split, checker, blend), and the mask layer.
- The launch screen gets its own small pipeline and module. Its textures leave
  the shared bind group.
- Colour tokens live in one module that knows the ground each is drawn on and
  does the linear-space correction once, so call sites write the design's value.

**What it buys.** The shader's switch drops to the modes that matter. The
"figleaf or rects?" decision per control goes away. The widget-level `Item`
variants move back into the code that draws them.

**Cost.** figleaf did not exist in this form when most of the UI was written;
this is hindsight. The atlas text path has real work in it (physical-pixel
rasterising, the never-reset-mid-frame rule) that a single text system must
match.

In the existing code, "one text system" needs evidence before it is a plan: an
inventory of the text features each surface uses, whether figleaf has each, and
the same representative screens drawn both ways and compared. The honest
outcome may be two systems with a written rule for which text uses which.

## 8. A workspace of crates

**Today.** One application crate with 30-odd modules, plus `crates/processor-api`
and `crates/processing`. Any edit to `app.rs` recompiles the crate that also holds
the player, the media I/O and the renderer.

**Instead.**

| Crate | Holds | Depends on |
| --- | --- | --- |
| `abner-time` | the time types, grids, cut arithmetic | nothing |
| `abner-player` | `fc`, `player`, the cache, probing | FilmCraft, time |
| `abner-media` | `media_io`, `media_packets`, `media_metadata`, MKV append | FilmCraft, fastmkv, time |
| `abner-processor-api`, `abner-processing` | as now | |
| `abner-draw` | renderer, text, the `Frame` of items and hits | wgpu, figleaf |
| `abner-ui` | shell, pages, actions; no winit, no AppKit | all of the above |
| `abner` | winit loop, runner, `open_shim.m`, menus, CLI | ui |

**What it buys.** The sync core ("sync IS the product") tests without a GPU or a
window and rebuilds only when it changes. `abner-ui` with no platform dependency
is what makes headless frame tests possible (change 9). Module boundaries become
enforced: the UI cannot reach into the player's cache.

**Cost.** The boundary between `abner-ui` and the runner is where today's `Cmd`
and the per-tick texture uploads live; it needs a clear contract. More
`Cargo.toml` files to keep the FilmCraft pin in step across.

In the existing code this is gated on measurement. The build-time benefit is
assumed above, not measured: record clean and incremental build times first,
and see how much of the root crate's time a split could parallelise. Check the
dependency edges too; a module that reaches upward is not a boundary yet. If
the numbers do not show a gain, the crates are extra structure in a project
whose identity is quick experiments, and should not be made.

## 9. Scenarios and offscreen frames beside the capture flags

**Today.** There are 28 command-line flags. About fifteen exist so a UI state can
be reached for a window capture without injecting keystrokes: `--crop`, `--mask`,
`--cut`, `--no-detail`, `--no-inspector`, `--no-sources`, `--sources-width`,
`--frame-detail`, `--frame-changes`, `--timeline-frames`, `--processor-mask`,
`--processor-mask-ask`, `--processor-autodetect`, `--processor-autodetect-run`,
`--processor-render`. Each new state needs a new flag. Visual checks are a manual
`screencapture` of the live window.

**Instead.** With shared actions (change 3), a scenario is typed data:

```toml
sources = ["a.mp4", "b.mp4"]
size = [1280, 800]

[[step]]
tool = "timeline"
[[step]]
wait_for = "keyframes"
[[step]]
seek = 2.5
[[step]]
cut = "split"
```

Steps are a serde enum, so the file's shape is checked like the config's and no
action needs a string form. Waiting is on a named state (the keyframe scan has
delivered, no seek is landing), never on a number of seconds: a fixed sleep
passes on a fast machine and fails on a slow one.

`abner --scenario s.toml` reaches the state in the live app. The same file, run
against `abner-ui` with an offscreen wgpu target, writes a PNG. That gives
golden-image tests for layout, and a way for an agent or CI to check a visual
change without a window on screen.

**What it buys.** States that take a sequence of steps become reachable, which
a flag cannot express. With the offscreen half, layout regressions (overlaps at
narrow widths, a rail that squashes mid-slide) become test failures.

In a rewrite the flags would never have been written. In the existing code they
stay: the project's notes and history refer to them and a flag is the shorter
way to a single state. So scenarios are a second way to express some of the
same states, and are worth adding only if sequences are actually wanted. This
is an optional tool, to be tried on one real case before it grows.

**Cost.** Golden images are brittle across GPU drivers and font versions; the
comparison needs a tolerance and the fonts must be the bundled ones. Video frames
in a golden test need a fixed decoder path.

## 10. Smaller points

- **Tests beside what they test.** `app.rs` has 114 tests in a 4,400-line module
  at the end of the file; `processor_gui.rs` has 57. With pages split out, each
  page's tests live with it and build a page, not the whole app.
- **Layout constants grouped by surface.** The 190 constants in `app.rs` include
  rail widths, footer heights, slide durations and thresholds for every page.
  They belong in per-surface modules, next to the Figma variables they mirror.
- **Animations as one type.** The rail slide, the inspector slide, the detail
  fold and the tile lift are each a hand-kept value with a duration constant. One
  `Tween` with `animating()` feeding `schedule` covers them.
- **Platform code behind a trait from the start.** AppKit is reached from several
  places (titlebar, icon, drops, menus, pasteboard, panels). A `Platform` trait
  with a macOS implementation and a no-op one keeps the option of another OS
  open and makes the runner testable.
- **A design record separate from the agent notes.** `CLAUDE.md` is doing three
  jobs: instructions, architecture reference, and decision history. The decisions
  ("tried and rejected") belong in `HISTORY.md` or per-topic files in `docs/`,
  leaving the instructions short enough to be read every time.

## 11. The other two large files

The first version of these notes listed `processor_gui.rs` (7,721 lines) and
`media_io.rs` (5,379) in the table and then planned only `app.rs`. That was an
omission.

**`media_io.rs`** holds several export paths in one file: packet copy of kept
ranges, re-encode of kept ranges, the processed pipeline export, in-place
metadata edits, and the MP4 and Matroska writers they share, with subtitles,
chapters and safe-output helpers between them. In a rewrite each would be a
module from the start: a source model, a planner that decides copy against
encode, one module per container writer, one per path. In the existing code
the same split can be made by moving groups of functions, once a survey has
confirmed the groups and which ones are tangled. No export's behaviour or
output order changes; the split is for reading.

**`processor_gui.rs`** is a page, a preview worker with its own protocol, two
session wrappers and a settings-schema reader in one file, with one `impl
Panel` block of about 3,100 lines. It already has child modules, so the pattern
exists. The worker and its protocol are the first candidate to stand alone: it
is the part with threads in it and should be testable without a panel. What
the panel and `App` read and write on each other is the same question change 1
asks of the other pages, and has not been answered.

## 12. Boundaries have to enforce something

Moving `impl App` blocks into `src/app/timeline.rs` and friends improves
navigation and nothing else: a child module can read every private field of its
parent's struct, so the timeline can still write a mask field. Two things would
make the split more than file organisation. Page state structs whose fields are
private to their module enclose that state from everything else; that is
enforceable now. A `Ctx` (change 1) would enclose the app from the pages; that
is the larger design and may not be worth it. Until one of them is done, the
split should be described as organisational, and after the first is done, as
enclosing in one direction only.

The same test applies to every structure proposed here: say what it prevents,
and check that it does. A job that "cancels" work nobody stops, a hit list that
agrees with a stale frame, and a crate boundary that modules reach across are
all structure without enforcement.

---

## What this would not fix

- The hard parts of the product are in the player, the cache, the exact-seek
  path and the export pipeline. Those are already in reasonable modules with
  their own tests. None of the above makes them easier.
- A page trait and a hit list make the UI more regular. They do not make the
  timeline's lane geometry or the retiming preview simple; that complexity is
  real.
- More crates and more types raise the cost of a quick experiment, and this
  project's stated identity is a fast notepad for video experiments. The
  structure should be chosen so a new page or a new processor is cheap, which is
  the test each change above should be held to.

## Order, if done to the existing code

A rewrite is not on the table, but most of this can be reached in place. The
first version of this list ordered everything by structural payoff. That put a
known timing bug last and committed to the larger structures before any of them
had shown a benefit. Revised:

1. **Finish jobs (5) and state what they delivered.** Result delivery and
   wakeups; survey cancellation before claiming it.
2. **The frame grid from typed time (4), for TASKS.md item 24.** The one
   correctness fix here. Scoped to the paths the bug touches.
3. **Split the large files, without new abstractions.** `app.rs` by page (1),
   stopping before the trait, with page state made private (12);
   `media_io.rs` and `processor_gui.rs` by survey (11). Low risk, and can run
   alongside anything else.
4. **Shared action state (3).** Controls and menus only. Keys and text forms
   wait for a feature that needs them.
5. **Prototype scenarios (9) and the hit list (2).** One real scenario; one
   piloted surface, with tests for worker readiness and stale geometry. Roll
   out only if the pilot earns it.
6. **Session wrappers (6).** Forwarding tests now. An API version bump only if
   the tests expose a limitation worth the compatibility cost.
7. **Crates (8) and one draw vocabulary (7).** Only when measurements or an
   actual boundary problem justify the added structure.

No step depends on finishing the list. Each is useful if the work stops there.
