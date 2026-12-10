# If abner were written again: structural notes

Written 2026-12-10 against commit `7b3e7b9`.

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
`cut_edge_grab`). The hit list has to carry enough for that.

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

**Cost.** Low. This is mostly mechanical and can be done in the existing code.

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
struct Job<T> { rx: Receiver<T>, cancel: Cancel, progress: Arc<Progress> }

impl<T> Job<T> {
    fn spawn(wake: &Waker, f: impl FnOnce(&Cancel, &Progress) -> T + Send) -> Job<T>;
    fn poll(&mut self) -> Poll<T>;      // Pending | Ready(T) | Gone
}
impl<T> Drop for Job<T> { /* raises cancel */ }
```

Dropping a job cancels it, which is what "drops the model when the clip list
changes" already wants. Every job wakes the loop the same way when it finishes.
A streaming variant covers thumbnails and the preview worker.

**What it buys.** One place to get the lost-wakeup and thread-leak rules right
(the player has three such rules, each "a shipped bug"). "Attention owns the
decoder" (thumbnail jobs wait while a seek is landing) becomes a priority on the
job runner, not a check at each call site.

**Cost.** Low. It can be introduced one receiver at a time.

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

## 9. Scenarios and offscreen frames in place of capture flags

**Today.** There are 28 command-line flags. About fifteen exist so a UI state can
be reached for a window capture without injecting keystrokes: `--crop`, `--mask`,
`--cut`, `--no-detail`, `--no-inspector`, `--no-sources`, `--sources-width`,
`--frame-detail`, `--frame-changes`, `--timeline-frames`, `--processor-mask`,
`--processor-mask-ask`, `--processor-autodetect`, `--processor-autodetect-run`,
`--processor-render`. Each new state needs a new flag. Visual checks are a manual
`screencapture` of the live window.

**Instead.** With one `Action` vocabulary (change 3), a scenario is data:

```toml
sources = ["a.mp4", "b.mp4"]
size = [1280, 800]
actions = ["tool:timeline", "seek:2.5", "cut:split", "toggle:inspector"]
```

`abner --scenario s.toml` reaches the state in the live app. The same file, run
against `abner-ui` with an offscreen wgpu target, writes a PNG. That gives
golden-image tests for layout, and a way for an agent or CI to check a visual
change without a window on screen.

**What it buys.** The capture flags are replaced by one. Layout regressions
(overlaps at narrow widths, a rail that squashes mid-slide) become test failures.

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

A rewrite is not on the table, but most of this can be reached in place. Ordered
by payoff against risk:

1. **Jobs (5).** Small, local, one receiver at a time. Removes a class of bugs.
2. **Actions (3).** Mechanical. Unlocks scenarios and configurable keys.
3. **Split `app.rs` by page (1), without the trait.** Move the Timeline, Crop and
   Mask code and their fields into modules as plain structs owned by `App`. No
   behaviour change. The trait comes after the seams are visible.
4. **Scenarios (9), live-window half.** Replace the capture flags once actions
   exist.
5. **Hit list (2).** Page by page, starting with the newest surface.
6. **Session trait (6).** With the next API version bump, not before.
7. **Crates (8).** After the page split; `abner-player` first, since it is
   nearly separable already.
8. **Draw vocabulary (7).** Gradually, as surfaces are redrawn with figleaf.
9. **Typed time (4).** Last and only if a timing bug justifies it. In a rewrite
   it would be first; as a retrofit it touches everything.
