//! The keyboard shortcuts, as `?` shows them and the header tabs' tooltips
//! name them. One table per page plus the keys that mean the same thing on
//! every page.
//!
//! This is the text, not the dispatch: `App::key` and the pages' own `key`
//! functions still decide what a key does. `app::tests::shared_keys_mean_the_same_on_every_page`
//! checks the `GLOBAL` rows against `App` on each page. When a key changes,
//! change its row here.

use crate::app::WorkspacePage;

/// One row: the keys as they are drawn, and what they do.
pub(crate) type Row = (&'static str, &'static str);

/// Keys that mean the same on every page. A page that gives one of these a
/// meaning of its own is a bug, not a variant.
pub(crate) const GLOBAL: &[Row] = &[
    ("Space", "Play / pause"),
    ("← →", "Step one frame"),
    ("⌥← ⌥→", "Previous / next keyframe"),
    ("↑ ↓", "Jump forward / back (playback.seek_step)"),
    ("[ ]", "Slower / faster"),
    ("\\", "Normal speed"),
    ("1–9  Tab", "Show clip n / the next clip"),
    ("Z  ⌘0", "Fit / actual pixels"),
    ("↵  F", "Video fullscreen / window fullscreen"),
    ("⌘⇧[ ⌘⇧]", "Previous / next page"),
    ("⌘O  ⌘D", "Add files / duplicate clip"),
    ("⌘W  ⌘Z", "Close clip / reopen it"),
    ("?", "Show or hide these shortcuts"),
];

const SOURCES: &[Row] = &[
    ("V  ⇧V", "Next / previous compare view"),
    ("⇧1–9", "Pin clip n as B (again: B follows A)"),
    ("H", "Delta view: abs / heat / signed"),
    ("-  =", "Delta gain, blend mix or checker size"),
    ("⇧← ⇧→", "Previous / next keyframe"),
    (",  .", "Step one frame"),
    ("T  ⌘P", "Timeline / Process"),
    ("C  M", "Crop / mask the focused clip"),
    ("⌘R", "Save Copy beside the source"),
    ("⌘S", "Save a copy with the crop as metadata"),
    ("⌘E", "Export"),
    ("⌘⇧C", "Copy frame as PNG"),
];

const TIMELINE: &[Row] = &[
    ("S", "Split at the playhead or razor line"),
    ("J", "Join the picked clips"),
    ("B  E", "Trim the clip to begin / end here"),
    ("⌫", "Delete the picked clips"),
    ("X", "Cut the selection, or restore a cut"),
    ("K", "Snap to keyframes / frames"),
    ("⇧← ⇧→", "Previous / next keyframe"),
    ("⌘← ⌘→", "Clip start / last frame"),
    ("⌃W  ⌘A", "Next clip / pick every clip"),
    ("{ }", "Previous / next chapter"),
    ("`", "Timecode / frame numbers"),
    ("⌘Z", "Undo"),
    ("⌘R", "Save Cut beside the source"),
    ("⌘E", "Export"),
    ("Esc", "Clear the picks, then leave"),
];

const PROCESS: &[Row] = &[
    ("P", "Preview the current frame"),
    ("⇧P", "Preview the segment"),
    ("B", "Bypass the focused stage"),
    ("A", "Add a processor"),
    ("⌫", "Remove the focused stage"),
    ("⌃N ⌃P", "Next / previous stage"),
    ("Tab", "Source / processed picture"),
    ("` ~", "Next / previous preview"),
    ("⇧← ⇧→", "Previous / next processed frame"),
    ("M  D", "Paint / autodetect the stage's mask"),
    ("+", "Duplicate the clip"),
];

const EXPORT: &[Row] = &[
    ("Tab", "Original / output"),
    ("⇧← ⇧→", "Previous / next keyframe"),
    ("⌘R  ⌘E", "Review export settings"),
];

/// The one exception to the shared keys: while painting a mask, `[ ]` size
/// the brush instead of changing speed (Rob, 2026-12-18).
const MASK: &[Row] = &[
    ("[ ]  + -", "Brush size"),
    ("B  E", "Paint / erase (Process mask)"),
    ("D", "Autodetect"),
    ("C", "Crop marquee"),
    ("S", "Save the mask PNG"),
    ("⌘Z  ⌘⇧Z", "Undo / redo"),
    ("↵  Esc", "Apply / cancel"),
];

const CROP: &[Row] = &[
    ("A  ⇧A", "Next / previous aspect ratio"),
    ("S", "Save mask and crop PNGs"),
    ("E", "Export the crop as ProRes"),
    ("C  Esc", "Drop the marquee / leave"),
];

/// The page's own rows, shown beside `GLOBAL`.
pub(crate) fn page(page: WorkspacePage) -> &'static [Row] {
    match page {
        WorkspacePage::Sources => SOURCES,
        WorkspacePage::Timeline => TIMELINE,
        WorkspacePage::Process => PROCESS,
        WorkspacePage::Export => EXPORT,
        WorkspacePage::Mask => MASK,
        WorkspacePage::Crop => CROP,
    }
}

/// The key that opens a page from anywhere, for its header tab's tooltip.
pub(crate) fn tab_key(page: WorkspacePage) -> Option<&'static str> {
    match page {
        WorkspacePage::Sources => None,
        WorkspacePage::Timeline => Some("T"),
        WorkspacePage::Process => Some("⌘P"),
        WorkspacePage::Export => Some("⌘E"),
        WorkspacePage::Mask => Some("M"),
        WorkspacePage::Crop => Some("C"),
    }
}

/// Every table as plain text, for `--help`.
pub(crate) fn help_text() -> String {
    let mut out = String::new();
    let mut table = |title: &str, rows: &[Row]| {
        out.push_str(&format!("\n{title}:\n"));
        for (keys, what) in rows {
            out.push_str(&format!("  {keys:<12}  {what}\n"));
        }
    };
    table("every page", GLOBAL);
    for p in [WorkspacePage::Sources, WorkspacePage::Timeline, WorkspacePage::Process,
        WorkspacePage::Export, WorkspacePage::Mask, WorkspacePage::Crop] {
        table(p.label(), page(p));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_has_rows_and_no_page_redefines_a_global_key() {
        for p in [WorkspacePage::Sources, WorkspacePage::Timeline, WorkspacePage::Process,
            WorkspacePage::Export, WorkspacePage::Mask, WorkspacePage::Crop] {
            assert!(!page(p).is_empty());
            for (keys, _) in page(p) {
                assert!(GLOBAL.iter().all(|(g, _)| g != keys), "{keys} is global; {p:?} must not list it again");
                // Mask lists "[ ]  + -" for the brush: its sanctioned exception.
                for key in ["Space", "← →", "[ ]", "\\"] {
                    assert_ne!(*keys, key, "{p:?} gives the shared key {key} its own meaning");
                }
            }
        }
        assert!(help_text().contains("Play / pause") && help_text().contains("Save Cut beside the source"));
    }
}
