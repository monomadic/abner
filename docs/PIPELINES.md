# Pipelines: how an output was made, and how to make it again

Every Matroska (MKV/WebM) file Abner writes records the pipeline that made it
and which file it was made from, so the original can be found again and the
pipeline restored on it and run again. `src/pipeline.rs` is the format;
`src/app/pipelines.rs` is the app's side.

## The document

One JSON document (`format: "abner-pipeline"`, `version: 1`):

| Field | What it holds |
|---|---|
| `abner` | The build that wrote it (`0.1.0 · 4fd1bdf · 2026-12-13 11:20`). |
| `created` | Unix seconds. |
| `source` | The file the step read: `name`, `path`, `size`, `quick`, `blake3`, `duration`, `width`, `height`, `codec`. |
| `output` | The output's file name, when there was one. |
| `operation` | What ran: the same `Operation` the interrupted-encode recovery recipe stores (`Export` with keeps, chapters, chain and settings, masks, crops, container and codec settings; or `Cut`, `Timeline`, `Crop`, `Repair`). |
| `processors` | Each processor's id, name and a 16-digit BLAKE3 of its settings schema. |
| `parent` | The source's own document, when the source was itself an Abner output. |

- **`quick`** is BLAKE3 of the size and the first and last MiB. It is cheap
  enough to test every file of the right size in a folder, and it is what
  finding and restoring use.
- **`blake3`** is the whole file. It is the proof (`pipeline find --verify`).
- **Masks** are run-length encoded (`"rle1:…"`, `processor-api`'s
  `mask_codec`). A 4K mask that was 8 MB as a JSON array is a few KB, so a
  pipeline with masks still fits in a tag. The old array form still reads.

## Where it lives

- **In the output.** It is the global Matroska tag `ABNER_PIPELINE`, with
  `ABNER_SOURCE` (the first original's name) and `ABNER_SOURCE_BLAKE3` beside it
  for tag viewers (`ffprobe -show_format`, `mkvinfo`). It is written through
  fastmkv once the export has finished, so the clusters are not touched. If it
  cannot be written, the export still succeeds and the Render Log says why.
  MP4 and MOV outputs carry nothing yet.
- **On its own.** A `.abner-pipeline` file is the same document, pretty-printed.
  File > Save Pipeline… writes the current state without rendering anything.
  `abner pipeline save OUT.mkv` writes a recorded one. The file is small and
  carries the original's hashes, so it can be sent somewhere else, such as a
  file server, and matched against the files there.
- **The recovery recipe** (`~/.config/abner/interrupted-encodes/v1`) holds the
  same `Operation`, so a document is that recipe plus identity and lineage. The
  timeline's `<clip>.abner.json` sidecar remains the editable state of a clip
  being worked on. Restoring a pipeline writes into that same timeline model.

## Packages

A `.abner-package` holds everything a render needs in one file: the pipeline,
the original and the masks. File > **Save Package…** writes one from the
current state, and `abner pipeline package FILE` writes one from a recorded
pipeline. It is a stored (uncompressed) zip, so any unzip tool opens it, and
storing costs nothing because video does not compress further:

```text
pipeline.abner-pipeline     the document, flattened onto its original;
                            source.path names the member below
media/<original name>       the original, byte for byte
masks/<stage>/<input>.png   each mask as an 8-bit grey PNG
```

The mask PNGs are there to look at and edit. On open, a PNG replaces the mask in
the document, so a mask can be fixed in an image editor without opening Abner.
Opening a package from Finder, a drop or the command line unpacks the original
into `~/Library/Caches/abner/packages/<quick hash>/`, or does nothing if a
matching copy is already there. It checks the copy against the recorded hash,
then restores the pipeline onto it. `abner pipeline unpack PKG [DIR]` does the
unpacking alone.

## Restoring

File > **Restore Original Pipeline…** appears only while the focused clip
carries a document Abner can read. Opening a `.abner-pipeline` file from Finder,
a drop, File > Open or the command line does the same.

1. **Flatten.** If the source was itself an Abner output, the steps are folded
   into one step on the first original where they compose (see below).
   Otherwise only the last step is restored, onto its own source, and the
   warning says why.
2. **Find the original.** Abner checks the recorded path, then a file with the
   same name, then any file with the same size and quick hash, beside the
   document and in the recorded folder. If none matches, an open panel asks
   for it. A chosen file that does not match is used anyway, with a warning.
3. **Open it and restore.** The original is opened, or focused if it is already
   open. Abner restores the Process chain (order, settings and masks), the
   timeline (kept ranges as clips, clip crops, segment pipelines and chapters,
   as one undo step) and the Export page (container, ProRes, lossless, bitrate
   and crop). Abner then opens Process if any processor runs, otherwise
   Timeline or Export.
4. **Warn.** A single alert lists everything that differs: missing processors,
   processors whose settings schema changed, a different Abner build, a
   different source duration and a source that did not match.

The result is "reasonably similar" by design. GPU inference, VideoToolbox
encoders and changed model weights all drift, so the document records what is
needed to explain a difference, not to promise identical bytes.

## Flattening a lineage

The steps `A → B → C` flatten into one export of `A` when every later step can
be moved back onto the original:

- **Time always composes.** A later step's kept ranges are on the earlier
  output's clock and map back through the earlier kept ranges (`map_keeps`). A
  range that crosses an earlier join becomes two ranges.
- **Chains concatenate.** `A`'s processors run first, then `B`'s.
- **Crops compose** when nothing processed the frames in between. The later
  crop is offset by the earlier one.
- **Refused:** a later crop, mask, clip crop or segment pipeline that was drawn
  on frames an earlier processor produced. A processor could have changed the
  geometry, for example by upscaling, so the drawing no longer lines up with the
  original. The same processor running in both steps with its own masks is
  also refused.

A refused lineage still restores its last step onto the intermediate file,
which carries its own document, so it can be restored in turn.

## Command line

```sh
abner pipeline show final.mkv            # the document, lineage included
abner pipeline show final.mkv --flat     # folded onto the first original
abner pipeline save final.mkv            # → final.mkv.abner-pipeline
abner pipeline find final.abner-pipeline /Volumes/archive --verify
abner pipeline check final.mkv           # what would differ running it here
abner pipeline package final.mkv         # → final.mkv.abner-package
abner pipeline unpack job.abner-package  # unpack the original, print its path
abner --restore-pipeline final.mkv       # open the app and restore (captures)
```

`find` walks the folders and lists every file of the original's size and quick
hash. With `--verify`, it lists only files whose whole-file BLAKE3 also matches.
It exits non-zero when it finds nothing.

## Running a pipeline without the window (planned)

Not built yet; TASKS.md item 34. Rob asked for it on 2026-12-18: Abner should
run a pipeline from the command line without opening the app, or with at most a
very small window that only shows progress. Everything below is the intended
shape, not current behaviour.

```sh
abner pipeline run final.abner-pipeline              # find the original, render, exit
abner pipeline run job.abner-package -o out.mkv      # unpack, render to out.mkv
abner pipeline run final.mkv --original ~/src/a.mov  # skip the search
abner pipeline run *.abner-pipeline --search /Volumes/archive
abner pipeline run final.abner-pipeline --window     # the small progress window
abner pipeline run final.abner-pipeline --json       # one JSON event per line
```

`FILE` is anything `pipeline show` reads: a `.abner-pipeline`, an
`.abner-package`, or a media file carrying `ABNER_PIPELINE`. Several files run
one after another, in the order given.

### What it does

The same steps as [Restoring](#restoring), with every question answered up front
instead of by a panel:

1. **Flatten** the lineage as Restore does. A refused lineage runs only its last
   step on the intermediate file, and says so.
2. **Find the original**: `--original PATH` if given, otherwise the recorded
   path, then the same name, then size and quick hash beside the document, in
   the recorded folder and under each `--search DIR`. A package unpacks into its
   cache folder first. Nothing found exits 3; there is no open panel to fall
   back on.
3. **Check** as `pipeline check` does. A missing processor, or an original that
   does not match its hash, refuses the run (exit 4) unless `--accept-mismatch`
   is given. A changed settings schema, a different build or a different
   duration only warns, as the restore alert does.
4. **Build a `Recipe`** (`encode_recovery`) from the flattened `Operation` and
   run it. Export operations use the Export page's own worker path
   (`pipeline_export_with_inputs`, three threads, the same conversions); `Cut`,
   `Timeline`, `Crop` and `Repair` use `NativeJob::run`. There must be one
   render path: factor the worker out of `export_page::Page` so the page and
   the CLI call the same function, rather than a second copy here. This is the
   "Recipe in, progress and result events out" boundary of item 26's job
   service; the CLI is that service's first client with no window.
5. **Stamp** the output with its own document, `parent` included, as every
   export is.

### Output and safety

- `-o OUT` names the output; its extension picks the container. Without it, the
  output goes beside the original, named from the recorded `output` (else
  `<original stem>.pipeline.<ext>`). An existing file is never overwritten, as
  with `--export-run`. The container layout rule (index and metadata up front)
  applies unchanged.
- The run writes a recovery record like any export, so a run that is killed
  can be resumed from the app. Ctrl-C raises the job's cancel flag; the working
  file and record stay, as for a stopped export (exit 130).
- Processors come from the registry of the binary that runs it. A pipeline that
  uses plugins must run under `abner-with-plugins` (or with
  `ABNER_PLUGIN_PATH`), and a missing processor is reported by id, never
  skipped.
- Segment pipelines on the timeline are refused, as the Export press refuses
  them today, until their export path exists.

### Progress

- **Terminal (default):** one status line on stderr, rewritten in place on a
  TTY: file, stage, frame `n / total`, percent, fps and ETA. Off a TTY, one line
  each time the percent moves. Totals come from the host's two-level progress
  (`abner_processing::progress`), so a batched stage moves in its batch's
  steps, never backwards. Warnings print as they arrive, and the Render Log's
  lines go to stderr at the end.
- **`--json`:** one object per line on stdout (`start`, `progress`, `warning`,
  `done`, `failed`), for scripts and for driving the run from another program.
- **`--window`:** a small fixed-size window with no shell: the source and output
  names, the current stage, one progress bar with fps and ETA, and Cancel.
  Closing it cancels. It is another kind of `Runner` on the same event loop,
  drawn with the existing renderer and figleaf controls, with no decoder,
  player or source rail. On macOS the Dock tile shows the progress too. It
  appears only when asked for; the default never opens a window.
- **Quiet:** `-q` prints only warnings and the output path.

Exit codes: 0 rendered, 1 failed, 2 bad arguments or config (as config errors
already do), 3 original not found, 4 refused by the check, 130 cancelled.

### To check before building

- That VideoToolbox encode and Metal processors run from a process that never
  starts `NSApplication` (plain `pipeline run` without `--window`). If either
  needs it, the default run starts a hidden, Dock-less application instead
  (`NSApplicationActivationPolicyProhibited`) and still shows no window.
- That the export worker's progress events carry everything the terminal line
  needs (frame totals and fps) without reading `Page` state.
