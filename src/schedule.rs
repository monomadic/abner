//! The redraw-cadence policy, factored out of the winit event loop so it
//! is unit-testable. Lifted from switchblade's `sb-window`, `PresentGate`
//! included (where a headless benchmark runner drives the same function);
//! abner's `about_to_wait` is its only caller. The rules are load-bearing —
//! the occlusion guard is a pegged-core bug — and the tests below pin them.
//!
//! The policy is pure — `Instant`, `Duration`, and three bits of window
//! state in, a [`NextFrame`] verdict out. No winit, no wgpu, no I/O.

use std::time::{Duration, Instant};

/// Housekeeping cadence while idle (decoder health, hover timeouts,
/// worker results). The beat runs `App::tick`, but a frame that would draw
/// exactly what is already on screen is never presented ([`PresentGate`]),
/// so a paused window costs no GPU work and no present.
pub const IDLE_TICK: Duration = Duration::from_millis(100);

/// Floor on the continuous-redraw interval. Pacing normally comes from
/// the blocking vsync present inside `render()`, but any path where the
/// present is skipped (occluded surface, lost surface) would otherwise
/// let the Poll loop free-run `frame()` and peg a core. 4ms caps the
/// runaway at 250fps while staying under every real refresh interval
/// (240Hz = 4.16ms), so it never throttles a visible window.
pub const MIN_FRAME: Duration = Duration::from_millis(4);

/// When the loop should next produce a frame, independent of winit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextFrame {
    /// Redraw now. `poll` keeps the event loop hot for continuous
    /// animation (winit `ControlFlow::Poll`); when false the redraw fires
    /// but control flow is left as the previous waiter set it — the
    /// idle-deadline-reached path, which does not re-arm Poll.
    Now { poll: bool },
    /// Sleep until this instant (winit `ControlFlow::WaitUntil`), then
    /// redraw.
    At(Instant),
}

/// Decide the next wake from the last frame's `Frame.animating` /
/// `redraw_at` verdict plus live window state. The single source of
/// truth for the redraw cadence.
///
/// - **Animating and visible:** game-style continuous redraw, floored at
///   [`MIN_FRAME`]. Never continuous while occluded — an occluded window
///   never presents, so the continuous path has no vsync pacing and would
///   peg a core; occlusion falls through to the idle tick, which still
///   drains ingest / config / jobs at 10Hz.
/// - **Idle:** wake on the earliest of the [`IDLE_TICK`] housekeeping
///   beat and the one-shot `redraw_at` live-video deadline. Occluded
///   ignores the deadline (nothing presents anyway).
pub fn next_frame(
    animating: bool,
    occluded: bool,
    redraw_at: Option<Instant>,
    last_frame: Instant,
    now: Instant,
) -> NextFrame {
    if animating && !occluded {
        let next = last_frame + MIN_FRAME;
        if now >= next {
            NextFrame::Now { poll: true }
        } else {
            NextFrame::At(next)
        }
    } else {
        let mut next = last_frame + IDLE_TICK;
        if !occluded && let Some(t) = redraw_at {
            next = next.min(t);
        }
        if now >= next {
            NextFrame::Now { poll: false }
        } else {
            NextFrame::At(next)
        }
    }
}

/// Decides whether a built frame goes to the GPU, so an idle window stops
/// re-presenting the same picture ten times a second.
///
/// The [`IDLE_TICK`] beat has to run `App::tick` — that is where ingest,
/// config reload and worker results drain — but until 2026-12-16 every
/// beat also encoded and presented a full frame, which is what a paused
/// window's 3–4% CPU went on (TASKS.md item 32). The verdict is read off the frame itself, never
/// off why the loop woke: a frame presents when it carries uploads, when
/// its look (item list, clear, viewport, scale) differs from the last one
/// presented, or when the renderer says the screen isn't settled yet (a
/// skipped present, a glyph the atlas refused). So housekeeping that changed
/// nothing on screen costs no present, and any change — however it
/// arrived — presents on the same beat as before.
///
/// Only a settled frame is remembered: a frame built while animating is
/// recorded with [`PresentGate::presented`]`(None)`, which costs no clone
/// on the hot path and makes the next frame present unconditionally. The
/// first frame after motion stops is therefore always presented, and is
/// the one compared against from then on.
#[derive(Debug)]
pub struct PresentGate<T> {
    last: Option<T>,
}

impl<T> Default for PresentGate<T> {
    fn default() -> Self {
        Self { last: None }
    }
}

impl<T: PartialEq> PresentGate<T> {
    /// Whether a frame with this look must present. `uploads` is any
    /// texture data the frame carries (thumbnails, a video frame): those
    /// change what is drawn without changing the list. `settled` is the
    /// renderer's word that the last present is complete.
    pub fn must_present(&self, look: &T, uploads: bool, settled: bool) -> bool {
        uploads || !settled || self.last.as_ref() != Some(look)
    }

    /// Record what was just presented: `Some(look)` for a settled frame
    /// that later frames may match, `None` while animating.
    pub fn presented(&mut self, look: Option<T>) {
        self.last = look;
    }

    /// Forget the last look, so the next frame presents whatever it is.
    pub fn invalidate(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unchanged_idle_frame_is_not_presented_again() {
        let mut gate = PresentGate::default();
        // Nothing presented yet: the first frame always goes out.
        assert!(gate.must_present(&1, false, true));
        gate.presented(Some(1));
        // The idle beat rebuilds the same picture: no present.
        assert!(!gate.must_present(&1, false, true));
        assert!(!gate.must_present(&1, false, true));
        // A different picture presents on the same beat.
        assert!(gate.must_present(&2, false, true));
    }

    #[test]
    fn uploads_present_even_when_the_list_is_unchanged() {
        // A live video frame or a landing thumbnail changes a texture
        // the same list samples.
        let mut gate = PresentGate::default();
        gate.presented(Some(1));
        assert!(gate.must_present(&1, true, true));
    }

    #[test]
    fn an_unsettled_renderer_presents_the_same_list_again() {
        // The last present was skipped (occluded) or left text for later.
        let mut gate = PresentGate::default();
        gate.presented(Some(1));
        assert!(gate.must_present(&1, false, false));
    }

    #[test]
    fn a_frame_after_animation_always_presents() {
        // Animating frames are recorded as `None` (no clone on the hot
        // path), so the frame that comes to rest presents even if it
        // happens to match the last settled look from before the motion.
        let mut gate = PresentGate::default();
        gate.presented(Some(1));
        gate.presented(None);
        assert!(gate.must_present(&1, false, true));
        gate.presented(Some(1));
        assert!(!gate.must_present(&1, false, true));
    }

    #[test]
    fn invalidate_forces_the_next_present() {
        let mut gate = PresentGate::default();
        gate.presented(Some(1));
        gate.invalidate();
        assert!(gate.must_present(&1, false, true));
    }

    #[test]
    fn idle_ticks_cost_no_presents_once_settled() {
        // Ten seconds of idle beats over a static picture: one present
        // (the first), not a hundred.
        let mut gate = PresentGate::default();
        let t0 = Instant::now();
        let mut last = t0;
        let mut now = t0;
        let mut presents = 0;
        let mut beats = 0;
        while now <= t0 + Duration::from_secs(10) {
            match next_frame(false, false, None, last, now) {
                NextFrame::Now { poll } => {
                    assert!(!poll, "idle must not re-arm Poll");
                    beats += 1;
                    last = now;
                    if gate.must_present(&"static", false, true) {
                        presents += 1;
                        gate.presented(Some("static"));
                    }
                }
                NextFrame::At(t) => now = t,
            }
        }
        assert_eq!(beats, 100, "housekeeping still runs at IDLE_TICK");
        assert_eq!(presents, 1);
    }

    #[test]
    fn animating_visible_redraws_continuously_once_min_frame_elapses() {
        let t0 = Instant::now();
        // A full MIN_FRAME after the last frame: due now, keep polling.
        assert_eq!(
            next_frame(true, false, None, t0, t0 + MIN_FRAME),
            NextFrame::Now { poll: true }
        );
        // Well past it: still due-now (never negative-sleeps).
        assert_eq!(
            next_frame(true, false, None, t0, t0 + IDLE_TICK),
            NextFrame::Now { poll: true }
        );
    }

    #[test]
    fn animating_floors_the_interval_at_min_frame() {
        let t0 = Instant::now();
        // Just after a present, before MIN_FRAME: sleep to the floor, not
        // spin — the runaway guard for a skipped vsync present.
        assert_eq!(
            next_frame(true, false, None, t0, t0 + Duration::from_millis(1)),
            NextFrame::At(t0 + MIN_FRAME)
        );
    }

    #[test]
    fn idle_waits_a_full_tick_then_redraws_without_polling() {
        let t0 = Instant::now();
        assert_eq!(
            next_frame(false, false, None, t0, t0 + Duration::from_millis(1)),
            NextFrame::At(t0 + IDLE_TICK)
        );
        // Idle-due fires a redraw but must NOT re-arm Poll.
        assert_eq!(
            next_frame(false, false, None, t0, t0 + IDLE_TICK),
            NextFrame::Now { poll: false }
        );
    }

    #[test]
    fn live_deadline_caps_the_idle_wait() {
        let t0 = Instant::now();
        let due = t0 + Duration::from_millis(33); // ~30fps frame, sooner than the tick
        assert_eq!(
            next_frame(false, false, Some(due), t0, t0 + Duration::from_millis(1)),
            NextFrame::At(due)
        );
        // A deadline later than the tick never delays the housekeeping beat.
        let far = t0 + Duration::from_millis(500);
        assert_eq!(
            next_frame(false, false, Some(far), t0, t0 + Duration::from_millis(1)),
            NextFrame::At(t0 + IDLE_TICK)
        );
    }

    #[test]
    fn occluded_never_redraws_continuously_and_ignores_the_deadline() {
        let t0 = Instant::now();
        let due = t0 + Duration::from_millis(5);
        // Animating but occluded: falls through to the idle tick, no Poll.
        assert_eq!(
            next_frame(true, true, None, t0, t0 + IDLE_TICK),
            NextFrame::Now { poll: false }
        );
        // The live deadline is ignored while occluded — full idle tick.
        assert_eq!(
            next_frame(false, true, Some(due), t0, t0 + Duration::from_millis(1)),
            NextFrame::At(t0 + IDLE_TICK)
        );
    }
}
