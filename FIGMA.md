# Figma → abner: design system rules

How to turn a Figma design into abner code (and back) through the Figma MCP.
Read this before implementing anything from Figma. CLAUDE.md has the wider
architecture; this file is only the design ↔ code contract.

**The Sources rail, header and timeline now come from a second file:**
[Abner — Timeline Edit](https://www.figma.com/design/YV0duGxqSLOKfiQsdD746T)
(file key `YV0duGxqSLOKfiQsdD746T`): `Main.dc.html` 12:2 is the current shell
(header 12:5 with the segmented selector 122:441 and the sidebar toggles
278:573, Sources sidebar 278:584), `Sources — sidebar hidden` 280:3785 the
hidden state. Its JetBrains Mono IS the app's bundled header/regular faces,
so card type copies 1:1. The tokens there (`sources/panel` #050506 =
`WORKSPACE_PANEL`, `ink`/`secondary`/`selected` = `SOURCE_*`, the ring
#ff9d00 = `SOURCE_RING`) follow the same rules as below.

**The Figma file:** [Abner — Screens](https://www.figma.com/design/a5aV8WGfzSy9nWBea6Oqyb)
(file key `a5aV8WGfzSy9nWBea6Oqyb`). Sections: *Launch window (Splash)*,
*Workspace* (Single, Side by side, Difference, Mask, Crop), *Components, tokens
& assets*. Every frame is 1280×800, the default window (`abner.default.toml`
`[window]`), so Figma x/y ARE the app's logical px at that size.

**Crop and Mask were re-exported on 2026-11-21** into the section *Tools — Crop &
Mask (2026-11-21)* (Mask `50:662`, Crop `50:670`, the button component set
`Abner / Canvas / Button` `50:661`), built from the app's own draw list at 1280×800
with the current shell (44px header, figleaf button bar, 180px rail, 38px status
line) and the crop ratio row. The older *Workspace* Mask `4:276` / Crop `4:365`
frames are the 2026-09-28 shell and are kept for reference only. Interface labels
the app draws in SF Compact Rounded are SF Pro Regular there: Figma could not load
the rounded face.

## 0. The one thing that is different here

abner is **not a web app**. There is no React/Vue, no CSS, no DOM, no bundler,
no component tree. The whole UI is one immediate-mode list of draw items,
rebuilt every frame in `src/app/mod.rs` and drawn by a single wgpu pipeline
(`src/render.rs` + `src/shader.wgsl`). So:

- `get_design_context` output (React + Tailwind) is **a spec to read, never
  code to paste**. Translate it into `Item`s.
- A Figma *component* maps to a **builder function** in `app/mod.rs`, not a class.
- Controls drawn with figleaf (see CLAUDE.md, "Drawing Figma controls with
  figleaf") may use its layout solver and, where the owner can run it, its
  Figma plugin's exported Rust; read that section before hand-translating a
  control into `Item::Rect`s.
- Otherwise Figma *auto-layout* has no runtime equivalent: layout is explicit geometry,
  computed once in `Workspace::new` / `controls()` and shared by drawing AND
  hit testing. Read the resolved x/y/w/h from Figma, then express them the way
  the code already does (offsets from `rail`, `HEADER_H`, etc.), not as magic
  absolute numbers.
- `generate_figma_design` (web capture) does not apply — there is no page to
  capture. To refresh a screen, capture the real window (§8) and rebuild with
  `use_figma`.

## 1. Tokens

### Where they live

| Kind | Code (source of truth) | Figma |
|---|---|---|
| Colours | `const NAME: [f32; 4]` at the bottom of `src/app/mod.rs` (workspace block ~`HEADER_H`…`TOOL_BG`; launch block `LAUNCH_BG`…`FORMATS`; crop `CROP_*`) | Variable collection **Abner** (mode *Dark*): `shell/*`, `text/*`, `accent`, `mask-red`, `transport/track`, `crop/*`, `mask/*`, `launch/*`, `clip/1–9` |
| Clip palette | Retired with the canvas badge (2026-10-18); nothing in `src/app/mod.rs` colours by clip index | `clip/1` … `clip/9` |
| Type | `ui_label(items, x, y, px, color, text, align, max_width)`; sizes 9/10/11/13 | Text styles `mono/13`, `mono/11`, `mono/11 medium`, `mono/10`, `mono/10 tracked`, `mono/9` |
| Metrics | `HEADER_H 44`, `CONTEXT_H 40`, `SOURCE_H 196`, `TRANSPORT_H 60`, `STATUS_H 28`, `TITLEBAR_H 28`, `CROP_*`, `SEEK_GRAB` | Resolved geometry in the frames |
| Behavioural defaults | `abner.default.toml` (window size, view, gain, blend, checker, brush) | — |

Each Figma variable's **description names its code constant** — use it to find
the line to change.

### Format and the one transformation

Colours are authored as **sRGB components in 0–1** (`[r, g, b, a]`), usually
written from hex: `[29.0 / 255.0, 27.0 / 255.0, 27.0 / 255.0, 1.0]` for
`#1d1b1b`, or via `hex_color(0x61b5ee)`. The shader's `ui_color()`
(`src/shader.wgsl`) decodes them to linear because the surface is
`*UnormSrgb` and re-encodes on write. Opaque colours therefore copy 1:1
between Figma and code.

**Alpha does not copy 1:1.** Blending on the GPU is linear-space; Figma blends
in sRGB. A translucent black in code darkens far less than the same alpha in
Figma. The Figma variables carry the *visually equivalent* alpha and the
description carries the code value:

| Token | Code | Figma |
|---|---|---|
| `crop/dim` | `CROP_DIM` black @ **0.95** | @ 0.74 |
| `transport/track` | `TRACK` white @ **0.14** | @ 0.36 |
| marquee label chip | `CROP_CHIP` white @ **0.03** | white @ 0.12 (unbound fill) |

Rule of thumb when going Figma → code for a dark overlay of Figma alpha `a`:
code alpha ≈ `1 − (1 − a)^2.2` (the same lift CLAUDE.md documents for the
Splash card's CSS alphas). Verify with a window capture — it is an
approximation, and bright footage is where it shows.

```rust
// src/app/mod.rs — how a token is declared and used
const CONTROL_BG: [f32; 4] = [26.0 / 255.0, 26.0 / 255.0, 26.0 / 255.0, 1.0]; // #1a1a1a
items.push(Item::Rect(RectItem { radius: 7.0, ..RectItem::new(control.r, CONTROL_BG) }));
```

Adding a token: add the `const` in the right block of `app/mod.rs` with a `///`
comment saying what it is and why, AND add the Figma variable with that
constant's name in its description. There is no generator — keep them in step
by hand.

## 2. Components

| Figma component (Components board) | Code |
|---|---|
| **Badge** (`Clip=1…9`) | Removed from the canvas (2026-10-18); the rail's white keycap (`SOURCE_KEYCAP`) is the only clip number |
| **Tool tab** (`Selected`/`Idle`) | `controls()` → `Action::Tool`, drawn by `draw_tool_control`; `CUT_HEADER_BLUE` + white when selected |
| **Segment** (`Selected`/`Idle`/`Disabled`) | `controls()` → `Action::View/Brush/Save/Export/Param`; `CONTROL_BG` r7 selected, r6 hover; `WORKSPACE_MUTED` while its worker runs |
| **Source row** | the rail loop in `build_hud` (`source_row()`, `SOURCE_H`) |
| **Inspector row** | the inspector loop in `build_hud` (rows 23px apart) |
| **Transport** (`Playing=Yes/No`) | `build_transport`, `btn_prev/btn_play/btn_next/seek_rect` |
| **Status bar** (`Mode=Input/Mask/Crop`) | `build_status_line` |
| **Crop marquee** | `build_crop_layer` + `build_crop_labels` (size/ratio chip, corner-coordinate chips; `CROP_*` consts) |
| **Crop ratio row** (`Abner / Canvas / Button` instances, 22px, on the canvas's bottom edge) | `aspect_buttons` / `draw_aspect_buttons` over `ASPECTS`; the button itself is `ButtonBar::button` (`src/canvas.rs`) |
| **Traffic lights** | *not drawn by abner* — macOS draws them; shown for layout only |

Architecture rules that a new component must follow:

1. **One rect, two uses.** Anything clickable gets its rectangle from a
   function (`controls()`, `btn_play()`, `source_row()`, `Workspace`) that BOTH
   the builder and the pointer handler call. Never compute a hit rect
   separately from the drawn one.
2. **The renderer measures.** Text width, ellipsis, the logo's ink box and the
   plate's horizon are measured by `render.rs`/`text.rs`. Pass `max_width` to
   `ui_label` and let it truncate; never estimate glyph widths app-side
   (`MONO_ADV` only steps between runs).
3. **Glyph-free controls.** Transport/step/play glyphs are geometry
   (`Item::Triangle`, `Item::Rect`), never font glyphs — the system mono fonts
   have no media-control glyphs and a font's ▶ never centres.
4. **Keys and CLI too.** Every control needs a key (handled in `App::key`) and,
   for anything visual, a way to reach it from the command line (`--view`,
   `--mask`, `--crop`) so it can be verified without injecting keystrokes.

```rust
// A context-row control: geometry in controls(), drawing in build_hud().
out.push(Control::new(RectPx { x, y, w: 122.0, h: 27.0 }, "Export ProRes", false, Action::Export));
// …then build_hud draws every Control the same way (fill if selected/hovered,
// centred 11px label) and mouse_down() hit-tests the same Vec<Control>.
```

There is no Storybook. The component documentation is the Figma
**Components** board plus the doc comments on the builder functions.

## 3. Frameworks & build

- **Language:** Rust 2024, one crate (`Cargo.toml`). Build: `cargo build` /
  `cargo test`; the `.app` is `packaging/build-app.sh`.
- **Windowing:** winit 0.30 (`src/main.rs`). **GPU:** wgpu 30, one pipeline,
  instanced quads in logical px, WGSL in `src/shader.wgsl` (`include_str!`).
- **Text:** ab_glyph over system fonts, R8 atlas (`src/text.rs`).
- **Shader modes** are the "styling primitives": 0 rect (SDF rounded box,
  border, fades), 1 texture, 2–5 compare views, 6 glyph, 7 logo, 8 mask,
  9 triangle, 10–13 launch plate/floor/shadow/overlays. A new visual effect is
  a new mode or a new `RectItem` flag, not a new pipeline.
- Needs ffmpeg **8.x** dev libraries (see CLAUDE.md → Rules).

## 4. Assets

- Everything shipped is **baked into the binary** — `include_bytes!` /
  `include_str!`: `assets/app-icon.png` (`main.rs`), `assets/logo.png` and
  `assets/banner/background-02.png` (`render.rs`), `abner.default.toml`
  (`config.rs`). The one runtime file is the launch loop video
  (`assets/banner/background-02-loop.mp4`, bundled as
  `Contents/Resources/background.mp4`, found via `backdrop_path`).
- **Slots, not references.** `assets/logo.png` and `assets/app-icon.png` are
  SLOTS: an alternate becomes the mark by `cp` (logo) or by
  `scripts/trim-icon.py` (icon — square, full-bleed, opaque, unmasked 1024²).
  Code never names `assets/logo/logo-05.png`.
- Images are decoded once with the `png` crate into mipped textures bound at
  fixed slots of every bind group (logo 5, plate 7). Optimisation = mips +
  measuring the alpha bbox at load (`decode_logo`), so exported padding never
  matters. No CDN; nothing is fetched at runtime.
- Figma's image fills (video frames, logo, plate) are **illustrations**. Don't
  export them back into `assets/`; the real assets are already there.

## 5. Icons

There is no icon set. The UI has no icon glyphs by design; the few pictograms
are geometry:

- transport step/play/pause → `Item::Triangle` + `Item::Rect` in
  `build_transport`;
- crop handles → rects in `build_crop_layer`;
- the READY lamp → two rounded rects.

If a Figma design introduces an icon, draw it from `Rect`/`Triangle` items (or
add a shader mode for a genuinely new shape). Do not add an icon font or SVG
rasteriser. In Figma, such icons are imported SVGs named `icon/<name>` or
live inside the component that owns them (e.g. *Transport → Step back*).

## 6. Styling approach

- No CSS. "Style" is: the token `const`s, the `RectItem` fields
  (`radius`, `border_w`, `border_color`, `fade_up/down/x`), the `TextItem`
  fields (`px`, `tracking`, `align`, `valign`, `max_width`, `bg`), and shader
  modes.
- **Global styles:** the opaque shell surfaces (`WORKSPACE_PANEL`), the canvas
  (`CANVAS_BG`), the clear, and the rule that UI colours are sRGB decoded by
  `ui_color()`.
- **Font:** SF Mono (`FONT_CANDIDATES` in `text.rs`, falling back to Menlo,
  Monaco…). Figma has no SF Mono, so the text styles use **JetBrains Mono** as
  a stand-in — compare spacing, not glyph shapes. Sizes and tracking in the
  text styles are the code's.
- **Responsive rules** live in code, not in Figma frames:
  - rail 280px, 210px (≤ 30% of width) below 900px wide; `Tab` hides the whole
    shell (`Workspace::new(…, visible=false)`);
  - inspector hides below 800px high; minimum window 720×480;
  - transport drops the `frame · speed` readout below 720px; the status bar
    drops key hints below 1000px;
  - the launch window falls back from Splash to the bare mark under 900×520
    (`SPLASH_MIN_W/H`).
  Figma only shows 1280×800. If a design needs a breakpoint, express it as one
  of these threshold checks and mention it in the frame's description.
- **Z-order is push order.** Later `Item`s draw on top; `Item::Clip` scissors
  (the canvas clip keeps zoomed video and mask/crop dimming out of the shell).

## 7. Project structure

```
src/main.rs      CLI, winit loop, macOS window/titlebar/icon, drops, Open With
src/schedule.rs  redraw cadence (switchblade's, verbatim)
src/app/mod.rs   master clock, input, UI layout + drawing, tokens (consts)
src/app/timeline.rs, mask_page.rs, crop_page.rs, detect.rs
                 the timeline, Mask, Crop and autodetect code (`impl App` blocks)
src/app/launch.rs, rail.rs, shell.rs
                 launch window; sources rail; Workspace, header, transport, footer
src/render.rs    wgpu pipeline, Item types, textures, logo/plate decoding
src/shader.wgsl  every visual primitive (modes 0–13), ui_color()
src/text.rs      font loading + glyph atlas
src/mask.rs      masks, crop geometry (Crop), PNG/ProRes export
src/player.rs    libav decode, one player per clip
src/probe.rs     ffprobe at startup
src/config.rs    abner.default.toml overlay
src/open.rs + open_shim.m   Open With / double-click
assets/          baked-in images (slots) + the launch loop video
packaging/       .app build, icon check
scripts/         window-id.swift (captures), trim-icon.py
```

Feature organisation is by module, and inside `src/app/` by builder:
`build_hud` (shell), `build_transport` and `build_status_line` (in `shell.rs`),
`build_mask_layer` (in `mask_page.rs`) / `build_crop_layer`, `launch_frame` (in
`launch.rs`). A new surface gets its
own `build_*` function called from `tick`; its layout rects come from
`Workspace` or a small `fn …_rect(&self) -> RectPx`.

## 8. Workflow: implementing a Figma change

1. `get_screenshot` / `get_metadata` on the frame or component (file key
   above). Treat `get_design_context` code as a spec only (§0).
2. Map every colour to a variable → its code `const` (the variable
   description names it). New colour ⇒ new `const` + new variable.
3. Map geometry to the existing layout functions; change `Workspace`,
   `controls()` or the `*_H` consts rather than hard-coding positions in a
   builder.
4. Implement, `cargo test` (sync is the product — keep it green).
5. Verify with a targeted window capture, never injected keystrokes:
   ```bash
   screencapture -x -o -l "$(swift scripts/window-id.swift | head -1)" shot.png
   ```
   Use `--view <mode>`, `--mask`, `--crop x,y,w,h` to reach the state; make
   test clips with `ffmpeg -f lavfi -i testsrc2=size=1280x720:rate=30 -t 6 -g 30 a.mp4`.
   Compare the capture (2560×1600 on a retina display = 2× the frame) with the
   Figma frame.
6. **Code → Figma:** when the UI changes in code, update the Figma screen with
   `use_figma` (edit the component, not each screen, where possible) so the file
   stays the picture of what ships. Keep alpha tokens in their sRGB-equivalent
   form (§1).

## Timeline Edit header

The Timeline page follows [Main 12:2](https://www.figma.com/design/YV0duGxqSLOKfiQsdD746T/Abner-Timeline-Edit?node-id=12-2), including the 12:5 header, 12:42 canvas,
12:65 inspector and 73:111 toolbar. Its 382×24 mode selector is centered in the
space between native traffic lights and export actions. It retains Sources /
Timeline / Crop / Mask, with Timeline selected at runtime. Sources, Crop and Mask
keep their existing header layout. Undo remains available through Cmd-Z / U.

The preview is centered at the board's 764×430 proportions within a 1140×583
canvas. Keyframe and current-chapter tags stack at its upper left; keyframe facts
use the decoder's actual key flags (KEY, without claiming every key is IDR).
The inspector shows a live 93×54 source thumbnail, filename and source metadata
above Chapters/Streams, with list/grid and add-chapter controls. It tightens the
header gap in shorter windows and paginates chapter rows to prevent footer overlap.

Transport 73:111 is a 50px black bar: five playback controls around a 34px
play disc, five unboxed 32px editing buttons with 6px gaps, then a 20px clock
with working TIME/FRAMES selectors. Separators divide these groups; zoom stays
right-aligned and hides below 900px. Snap uses an outlined keyframe diamond.
Backtick toggles the readout; `--cut --timeline-frames` opens that state.
`{` / `}` navigate chapters. Drawing and input share control geometry down to 720px.
`CUT_CANVAS`, `CUT_HEADER_HOUSING`, `CUT_HEADER_INK`, `CUT_CHAPTER_TAG`,
`CUT_BAR`, `CUT_TL` and `CUT_AMBER` mirror the Timeline variables.
Dynamic media, waveform, chapters and ranges come from the loaded clip; static
Figma video placeholders are not shipped. Existing geometric icon builders remain
the native implementation per §5.

## Sources cards and duplication

Implemented [Sources preview cards 81:95](https://www.figma.com/design/YV0duGxqSLOKfiQsdD746T/Abner-Timeline-Edit?node-id=81-95).
`build_sources` draws 184px cards with 12px gaps and insets, full-width 100px
rounded live thumbnails, number badges and an ACTIVE label. Measured filenames
and format/resolution plus frame-rate/duration sit beneath the preview. `SOURCE_*`
tokens mirror the source-card variables. The 280px rail narrows to 210px below
900px, stacking metadata in compact windows; the inspector appears at 800px high.
Shared-file labels appear only for linked items. Checkboxes appear on hover or
when checked; Duplicate and Add files sit at the bottom of the rail.

Checkboxes define a separate batch selection; clicking a card or using 1–9 only
changes the viewer. X toggles the viewed item, Cmd-A toggles all, Clear empties the
selection. Duplicate / Cmd-D inserts copies beside checked sources (or the viewed
source when none are checked), sharing their file paths with independent decoders
and mask state. No file is copied, renamed or written. The master time and playback
state survive insertion; shifted slots are exact-seeked and uploaded again.
Add files / Cmd-O opens the macOS multi-file picker through the existing open queue.
`--duplicate` makes the linked-copy state reachable for targeted window captures.
Processor/edit-stack controls remain proposals; this change implements the source rail.

The compact timeline uses Figma 73:162 track offsets (2/20/48/108/156/180px)
inside a 198px content area, trimming the obsolete empty bottom margin. Short
windows omit chapter/audio rows and use a 126px content area.

### Interface typography (2026-10-11)

The newer title-bar label `122:444` in the Timeline Edit file uses **SF Compact
Rounded Regular**, 12px. `ui_label` selects this interface face from the macOS
system font, with weight 400 and em sizing. Direct `TextItem` runs default to
monospace for clocks and technical readouts. Both faces share one glyph atlas;
its keys include face and exact size, and rendered glyphs align to physical
pixels. Other platforms retain the existing font fallback.

### Shared mode selector (2026-10-11)

The latest Timeline Edit container `122:441` supersedes the rounded header font:
all four labels use **SF Pro Display Medium**, 12px, tracking 0.0337px. The
383×24 selector has a transparent housing, 2px white/19% outline and a gray
selected button (133/31% fill, white/8% border). `ModeSelector` owns its controls
and drawing across every mode, anchored after the traffic lights. Remaining
interface labels continue using SF Compact Rounded.

### Latest mode-selector revision (2026-10-11)

`122:441` now uses bundled JetBrains Mono Medium, uppercase at 11px, retaining
0.0337px tracking. Geometry is 385×26, radius 8, padding 2, gap 4, with four
92.25×22 buttons. Housing is #1a1b1c with no border; selection is #858585 at
44% over the housing, radius 4, no border. This supersedes the SF Pro Display
and transparent-outline selector above. Font and OFL license live in assets/fonts.

### Frame detail (2026-10-12)

Timeline Edit component 233:411 maps to `draw_frame_marker`: amber keyframes,
gray non-key I, blue P and mint B ticks. Native compact lanes scale the tick heights
proportionally. Labels appear at 32px/frame and zero-based frame numbers at 80px;
ticks start at 10px. Decoded metadata loads progressively; unknown types are gray
until available. The single clip poster remains, with a dark label strip ensuring
readability. Purple encode overlays retain priority over frame detail.

### Frame cells and toolbar toggles (2026-10-12)

The revised 233:411 component uses #00ff26 keyframes, #f6ff00 non-key I,
#ff00d5 P and #00d0ff B. At 32px/frame, a dark rounded cell replaces the poster
with a 1px colored outline, full-height 5px left edge and 8px type label; frame
numbers appear at 80px/frame. Intermediate zoom keeps full-height colored lines.
Native lanes retain their compact height. Cell widths follow actual timestamps.

Toolbar states follow 245:455: snap uses a green icon/border over #082b16.
The re-encoding switch was removed after review. Pending regions and Encode
controls remain available; lossless/lossy mode selection is deferred.
At close zoom, pending regions occupy a separate strip below the frame cells.
The pending-GOP action is labelled Render, with a ⌘R keycap and an outlined
header button beside Export. At narrower widths it moves into the scrub toolbar
when there is room. Drawing and pointer handling share all control/region geometry.
The Timeline bottom status bar carries TIMELINE followed by a compact outlined
Split button with a small split icon and S keycap, then a Join button with a J keycap, drawn disabled unless two or more adjacent clips are picked. The
footer also carries Save with a ⌘S keycap; it writes an editable `.abner.json`
timeline beside the source and loads it when that source is reopened. The
footer is 38px tall, leaving 6px around the buttons. A larger Split version
with a slightly larger icon follows the edit icons in the
scrub toolbar when width permits. Both invoke the same one-shot split as S;
the scrub toolbar's split icon still arms the persistent tool. The former
footer status and shortcut text remain removed.

### GOP thumbnails and frame icons (2026-10-12)

Amended Timeline Edit board `258:496` supersedes the close-zoom cell treatment
above. At 80 average pixels per frame, cards show real decoded thumbnails; zoom
stops at 160 pixels per average frame, with horizontal panning for navigation.
Card widths still follow timestamps and never exceed 160px. Source aspect ratio
is preserved. The existing green/yellow/magenta/cyan palette now fills the header
and 3px card outline, with dark labels and icons: hollow diamond for keys, dotted
diamond for other I frames, left-arrow diamond for P, two-arrow diamond for B.

Decoded / Changes controls share geometry with hit testing; D switches views.
Changes compares consecutive decoded thumbnails, whitening pixels whose RGB
difference is at most 12/255 per channel. Keyframes remain complete images. This
is a visual change mask, not codec residual data or dependency analysis. Workers
load visible frames with at most two requests in flight and a bounded atlas.

At thumbnail zoom, clicking video selects the containing GOP, with a white inset
outline and frame-type summary; Backspace removes that GOP and Undo restores it.
Audio and wider video views retain clip selection. Purple encode regions remain
in their own strip. `--frame-detail` and `--frame-changes` open the two views at
maximum detail for native inspection.

### Original frame SVGs and card typography (2026-10-12)

Frame headers now embed the original dark SVG exports from the card instances
258:460 / 258:468 / 258:615 / 258:486, under `assets/frame-icons`. resvg renders
the unchanged assets at 4x into reserved atlas cells; intrinsic sizes and view
boxes are retained. The hand-built diamond/arrow approximations are removed.

Card labels and numbers use the bundled JetBrains Mono Medium at 15px with 1.4px
tracking, with the Figma icon slots and label offsets. Narrow cards hide the number
instead of shrinking the type. Containers retain 8px outer / 7px image radii, a
3px colored inset and 20px identity row. Image height follows the actual video
aspect ratio; portrait cards narrow to keep images within the 120px height cap.

### Header tabs and READY chip (2026-10-26)

`MainNav` 382:4686 (inside the `Header` component 382:4716, which every shell
frame instances) is now four SEPARATE tabs, not a segmented housing: 110×30,
radius 4, 5px gap, starting at x=75 — idle tabs have no fill and a 1px
white/12% border with an SF Pro Medium 12px label (#ededec, tracking
0.0337px); the selected tab carries a 2px `header/ink` (#0088ff,
`CUT_HEADER_INK`) ring over the same colour at 18% and a #f0f3f7 label. A
`Status / READY` chip (126×28, white/9% fill, radius 4, a 6px #90c9a4 lamp and
JetBrains Mono Medium 10px "READY" in #c8c8c8) ends 11px from the right edge;
the header's `Toggle Inspector` instance is hidden, not deleted. Not yet
implemented in `ModeSelector`.

### Process inspector and switch animation (2026-10-28)

The current right panel is [Settings inspector · RIFE 97:2651](https://www.figma.com/design/uQBG2iP285riqFV7PTUjxS?node-id=97-2651).
Its fields remain schema-driven for every processor; plugin bounds and descriptions
remain authoritative. [Switch 103:2651](https://www.figma.com/design/uQBG2iP285riqFV7PTUjxS?node-id=103-2651)
is a 61×27 housing with a 28×21 thumb, 3px inset and 27px horizontal travel.
`Panel::switch_position` supplies the shared progress for the card and inspector;
`draw_processor_switch` paints the thumb and label together. The native 180ms
cubic ease-out slide reverses from its current position and requests continuous
redraws only until settled. Click bounds are `card_switch` / `settings_switch`;
presets share `preset_buttons` between drawing and hit testing.

### Minimal Export workspace (2026-11-01)

`src/export_page.rs` implements the minimal [Signal Export variant 232:4510](https://www.figma.com/design/oDvZ81OLuzewiI2oLcqeVU?node-id=232-4510),
with the user's attached dark-mode reference taking precedence over the light board.
It uses native UI text, geometric drawing, a live video texture, and shared `Layout`
rectangles for drawing and input. The footer is an Export / Cancel / Reveal output
button bar; Timeline editing actions from the reference's footer are deliberately
replaced per the user's correction. `--export INPUT` opens this view for capture.

### Processors rail (2026-11-01)

The Process page's left rail follows the user's Figma rail capture (280px rail
at 2×): a `CATEGORY` label over wrapping chips (ALL, then every category a
processor declares, in the API's order; the picked one is an 18px pill ringed
`SOURCE_RING`), then one rounded group box (#121212, 1px #2e2e2e, radius 14,
10px padding) holding 30px rows on a 33px pitch — name only, white when on or
focused and #8c8c8c otherwise, with a 34×18 pill switch (`draw_rail_switch`,
orange on, grey outlined off; the settings inspector keeps the 61×27 Switch).
A chip filters the rows (`Panel::filter` / `visible`); Move up / down step over
hidden rows. The focused inspector shows the chain position as a 24px round
badge before the name. `chips`, `card` and `card_switch` are the one geometry
for drawing and hit testing.

### Shared canvas and attachments (2026-11-14)

`src/canvas.rs` owns the reusable `Canvas`, `ButtonBar`, typed `Button<Action>`,
and optional bottom `TimelineAttachment`. `Canvas::layout` reserves the top bar
and bottom transport/lanes before returning the video viewport. Timeline can
request a full-window-width bottom attachment while the video stays between
its side columns. Sources, Timeline, Process and Export all use this layout;
Mask/Crop use the workspace or embedded Process canvas.

Canvas grounds, inner edges, video shadows, button surfaces and button labels
use figleaf through the host renderer. The embedded editor's equal-width button
row uses figleaf auto layout; its resolved rectangles are the hit targets.
Page-specific actions, video textures, mask overlays and timeline editing state
remain in their owners. Fit/zoom math lives with the canvas; Export now uses the
same pointer-anchored zoom, scroll-pan and actual-size path as other pages.

The shared ground is currently #1d1b1b. Existing inset versus document-style
fit policies remain explicit; full Figma canvas-style reconciliation is deferred.
Change shared styling here rather than introducing a page-local drawing path.

### Header bar (2026-12-14, Abner v2 `77:778`)

The header's geometry is the figleaf plugin's export of the frame,
`src/app/header_bar.rs`: generated, so regenerate it from the frame and
never edit it (it needs figleaf at or past `98a2511`). `shell::HeaderLayout`
solves it at the window's width and reads the keys, the Page Nav and its
tab pitch from the solved boxes by node index (the `HeaderLayout` consts:
re-check them after a re-export that adds or removes nodes). Three things the
frame can't say are the app's: fullscreen drops the lights and the blank slot
that mirrors them and both flexible spaces share what they leave; a fifth tab
(Crop, Mask) keeps the row centred where the four sit; and below the narrowest
width the row fits, the right-hand keys are pulled back in and the tabs shrink
(Figma would overflow). Text never moves those boxes, so the app solves with a
stand-in text backend; the renderer measures the labels when it centres a
tab's icon and label (`Item::IconLabel`). The frame is 39 tall, so
`HEADER_H` is 39 (`header_matches_figma_77_778` pins both).
The export's drawing (`draw_selection`) is one fixed state (Light, Sources
selected, the frame's Edit / Render labels), so the app draws the state
itself: the keys' art is exported per theme from `1273:14792`, `1275:16632`
and `1275:17262` (`assets/header-icons/`, 30×29 so the keycap's drop shadow is
kept; `header_key_art`), labels are SF Pro Rounded Medium 13/16 with 0.5
tracking (`HEADER_TAB_FONT`), and Dark's selected fill is
`topbar/button-bg-selected` #373736 @ 31% composited on black, #111111.
The labels stay Sources · Timeline · Process · Export.

### Button bar metrics (2026-11-14)

`ButtonBar` owns the 40px default height, 12px horizontal / 6px vertical
padding, 4px button gap and 8px group gap. `Canvas::layout` takes a visibility
flag rather than a page-selected bar height. All four pages use `control`,
`trailing`, or `row` for the standard 28px button rectangles; Export's 32px
primary action uses `primary_rect`. Both drawing and hit testing consume those
rectangles. Labels/actions, widths required by their content and group ordering
remain page-owned; colours, radii, fonts and effects stay in the shared painter.

### Export screen round trip (2026-11-16)

The edited Export screen is now `548:5796` on **04 · Screens** in the Signal
file (`oDvZ81OLuzewiI2oLcqeVU`); it supersedes the exported `545:36` frame.
The native page uses its compact codec/container choices, recessed filename,
directory picker, blue actions, progress card and five playback controls.
The six static control SVGs are preserved in `assets/export-icons/` and rendered
through the existing icon atlas. Figleaf draws the controls, labels and surfaces;
the shared Canvas/ButtonBar and native application header remain shared.

Progress, ETA, footage, source metadata and queue entries remain live data.
Completed-output review uses keyframe navigation; while exporting, the boundary
controls visit the oldest/latest buffered preview. Tab still switches the source
comparison. The design omits the former bitrate field; the existing HEVC target
and export pipeline are retained. The bottom attachment adapts down to 720×480,
hiding the secondary subtitle/timecode where needed to keep controls separate.

**Canvas side re-edited (2026-11-17, `Canvas / Export` 621:8921):** the Button
Bar is hidden, so the page has no bar and one Export button (the sidebar's);
the picture meets the header on a 10px-radius canvas (top corners); the bottom
attachment is black and runs the transport row, the 4px review track 66px
down, then the job card from 84px down to 16px above the status line
(`Layout::seek`, `Layout::job_card`). The frame draws the card 11px lower
(95px); the app keeps 84 so the card's text fits the 176px attachment of a
minimum window. Dead step controls dim under a black veil, not the old grey.
The card keeps its opaque fills (the frame's #1b1919 @ 46% and white @ 12%
read too bright in linear blending).
The Filename and Directory fields follow 547:5962 / 547:5966: #9fa89f fill,
7px radius, #222422 type, an inner shadow, and the frame's white @ 62% edge
baked opaque (#dbdedb) over the fill.

### Process screen export (2026-11-16)

The native Process page is `590:5862`, "Process / Native app · Ready", on
**04 · Screens** in the Signal file (`oDvZ81OLuzewiI2oLcqeVU`), below the
native Export frame `548:5796`. It was rebuilt as editable layers from a
1280×800 window capture (`--process` on two test clips: first processor
focused, nothing enabled, no renders). The frame is nested auto layout
(header / body / status vertically; rail, canvas and inspector across the
body, each a vertical stack), so its spacing is padding and gaps chosen to
land within a pixel or two of the capture, not the app's own rectangles.
Only the switch housings, icon vectors and slider/seek tracks stay
absolutely positioned.
The header is an instance of `Header / mode + session` 77:778 in Night mode
with Process selected; it keeps that component's 45px height and tab styling.
Rail rows, settings fields and inspector rows are instances of three local
components beside the frame: `Process / Processor row` 590:5863,
`Process / Settings field` 590:5867 and `Process / Info row` 590:5871.
Colours are bound to Signal variables only where the hex matched exactly.
The canvas picture is an image fill of the test pattern.

### Process info pane (2026-11-16)

`draw_info` follows the edited `Processor info` 594:6111 in that frame. The
round chain-position badge is gone; a 24px default processor icon takes its
place (`assets/process-icons/processor.svg`, the tile outline and chip glyph
exported from 598:5986, drawn through the icon atlas over a #1c1d1c tile).
The categories sit under the name in #ff8d28, then a blank line and the
wrapped description when the processor declares one. Four rows follow on a
24px pitch, labels indented 31px past the icon and values at 10px #c8c8c8;
the Input row is hidden in the design and dropped from the code, since the
settings header already carries the input shape. `INFO_H` 220 and
`INFO_DESCRIPTION_H` 56 are the pane's two heights. The pane keeps its native
310px width (the frame's column is 290). The name stays in the header face and
the description in the inspector face, not the frame's JetBrains Mono Bold /
Regular. The description copy in the frame is placeholder text.

### Process canvas and rail (2026-11-17)

The frame's `Document` 595:6384 and inset rail are implemented. The canvas
has a 10px corner radius (`CANVAS_RADIUS`) and its ButtonBar sits UNDER the
picture (`Canvas::bar_below`), carrying the lower corners; the picture meets
the header. The bar in the frame is the shared Button Bar component with its
default labels (16:9 / 1080p / Reset / Save ProRes) — content belongs to the
page, so the code keeps the format summary and the Source | Rendered switch
there. The bar keeps the shared 40px height (the frame's instance is 35) and
the ground stays #1d1b1b. A picture zoomed past the viewport is clipped
square: there is no rounded clip. The rail follows the frame's auto-layout
padding: every section is inset 10px (`RAIL_PAD_X`) and the column 14px top
and bottom (`RAIL_PAD_Y`); the processor box and renders pane are 260px wide
in a 280px rail, chips wrap between 23px and 16px from the edges, and the
Move up / down buttons are 27px tall with a 9px gap in a 39px strip
(`ACTIONS_H`). The grip keeps the Sources rail's 14px strip (9 in the frame).

### Timeline screen export (2026-11-17)

The native Timeline page is `612:5851`, "Timeline / Native app · Ready", on
**04 · Screens** in the Signal file (`oDvZ81OLuzewiI2oLcqeVU`), below the
Process frame and its components. It was rebuilt as editable layers from a
1280×800 window capture (`--cut 6,9` on a 20 s test clip with sound: one clip,
a selection whose out snapped from 9 s to the 10 s keyframe, the playhead on
the in point, and the inspector on Info, which is now its default tab).
The frame is nested auto layout: header / body / transport / lanes / status
vertically; the sources rail, canvas and inspector across the body; each lane
a row of gutter + track; the ruler, the picture clip's GOP cells and the sound
clip's peaks are rows of equal fills. Spacing is padding and gaps chosen to
land within a pixel or two of the capture, not the app's own rectangles.
Only what rides OVER the layout is absolutely positioned: the frame badge on
the canvas, the zoom thumb, and in the lanes the in / out markers, the dashed
"as asked" line and the playhead (itself a vertical stack: pin, stem, chip).
The header is a copy of the Process frame's `Header / mode + session` instance
with the selected-tab overrides moved to Timeline. Inspector rows and the
status-line buttons are instances of local components under the frame:
`Timeline / Footer button` 612:5839 (Label, Key), `Timeline / Info row`
612:5843 (Label, Value) and the set `Timeline / Info section header` 613:5921
(Title; Kind = Picture / Sound / Keyframes picks the icon).
Colours are bound to Signal variables only where the hex matched exactly
(blue, the Night canvas, raised and transport-bar surfaces). The canvas and
thumbnail pictures reuse the Process frame's test-pattern image fill.
Not carried over: the diagonal hatching on GOP cells whose thumbnails have not
loaded (flat `CUT_FILM` cells), the Split button's glyph, and the exact
waveform. The icons are redrawn as vectors; the app draws them from rects and
triangles, so there is no source SVG to import.

**Edited in Figma the same day and implemented** (`612:5851` re-read): the
canvas (`617:8883`) is a 10px-radius panel whose picture meets the header and
whose `Button Bar` instance sits UNDER it with the lower corners, as on
Process (`Canvas::bar_below`, `CANVAS_RADIUS`); the transport runs steps ·
clock · split tool · spacer · zoom · divider · "Snap to Keyframes" with a
32×16 switch (`617:8899`: `SOURCE_RING` orange under a 1px white edge, no box,
no keyframe glyph) ending 16px from the right (`cut_snap_rect`); the divider
before the zoom is hidden. The bar's labels (16:9 · 1080p · Reset · Save
ProRes) are the component's defaults, so the app keeps its own "Crop clip".
The lanes are now an unmodified instance of the library component
`Abner / Timeline / Lanes` (`117:4432`), whose row offsets are `cut_lanes`'s
own; its sample content (chapters, cuts, captions) is not this capture's
state. One known difference is left alone: the component draws the playhead's
timecode chip in the chapter row, the app in the tick row under the lanes.
A later edit made the page black: the frame (#010101), the header and the
inspector fill #000000, the header's bottom hairline and the inspector's edge
are gone, and the lanes instance takes a #161515 ground (`CUT_TL`). In the
app the Timeline header, rail and inspector are one black ground with no
rules, and the clear behind the canvas's rounded corners is black.


### Empty processor chain and Add Processor dialog — 2026-11-20

Refreshed Signal frames `655:6349` and `655:6576` (dialog `655:6669`) before
implementation. The chain begins empty; the installed catalog lives in a modal
with full-width category tabs, a searchable left list, and settings plus metadata
on the right. The 880×640 reference geometry adapts to smaller windows. The
empty state hides the inspector and keeps the render-history panel below the
Add Processor card. Runtime descriptors supply every processor name, category,
setting and metadata value. Draft settings stay separate from the live chain
until Add; Cancel restores the previous selection. Existing spatial input
editors remain available after adding a processor.

Native release window captures inspected at 1280×800 logical pixels using a
synthetic clip. See `docs/validation/add-processor-dialog.md` for checks and limits.

The dialog refresh later on 2026-11-20 adopts the new search SVG (`687:7381`),
260px search field with a 2px orange focus border, fixed 42px catalog rows with
icons and categories in every state, the 291px list viewport, and the outlined
close button. Search text selection retains the focus border. Optional `Factory::build_status` metadata supplies the orange build-status
label below the processor ID. Missing or blank values hide the label without
leaving a gap; descriptions continue to come from the factory.
The native release capture confirms the focus border and updated layout; all
45 processor tests pass.
