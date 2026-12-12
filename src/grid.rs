//! A clip's frame grid: which frame is shown at a time, and when a frame starts
//! (REWRITE-TASKS R49 and R54). Times are presentation times in FilmCraft's request
//! coordinates, in whole microseconds.
//!
//! A grid is built from the frame start times FilmCraft has indexed (exact), the
//! header's rate (today's fixed-rate grid), or both: a lazily opened Matroska file
//! indexes only the spans around the frames asked for, so the grid holds those spans
//! exactly and fills the stretches between them from the rate. Steps and seeks happen
//! where the index is, so they are exact; a frame number far from every span is an
//! estimate.
//!
//! Two questions, two rules: `frame_at` is the frame shown at a time (the last to start
//! at or before it); `frame_from` is where the player's exact seek lands (the first frame
//! starting at or after the time, less a quarter period, the tolerance that lets a time a
//! container rounded still name its frame).

use std::sync::Arc;

/// A clip's own presentation time, microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceTime(pub i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FrameIndex(pub u64);

/// A run of consecutive frames whose start times are known.
#[derive(Clone, Debug)]
struct Span {
    /// The index of `starts[0]`.
    first: u64,
    starts: Arc<[i64]>,
}

impl Span {
    fn end(&self) -> u64 {
        self.first + self.starts.len() as u64
    }
    fn last_time(&self) -> i64 {
        self.starts[self.starts.len() - 1]
    }
}

#[derive(Clone, Debug)]
pub struct Grid {
    /// The header's frame period, µs: fills everything no span covers.
    period: f64,
    /// The header's frame count: the length while no span reaches the end.
    nominal: u64,
    /// Sorted by time, non-overlapping, with increasing `first`.
    spans: Vec<Span>,
    /// The spans cover every frame of the clip (`from_times`).
    complete: bool,
}

impl Grid {
    /// Every frame's start time, as a complete grid. Times need not be sorted.
    pub fn from_times(starts: &[i64]) -> Self {
        let starts = sorted(starts);
        let period = typical_step(&starts);
        let n = starts.len() as u64;
        let spans = if starts.is_empty() { Vec::new() } else { vec![Span { first: 0, starts }] };
        Self { period, nominal: n.max(1), spans, complete: true }
    }

    /// Today's fixed-rate grid: frame `i` starts at `i * frame_s`.
    pub fn from_rate(frame_s: f64, frames: u64) -> Self {
        Self { period: frame_s * 1e6, nominal: frames.max(1), spans: Vec::new(), complete: false }
    }

    /// Learn the exact start times of a stretch of consecutive frames (a lazily
    /// indexed span). A span that shares a time with one already known merges into it.
    pub fn add_span(&mut self, starts: &[i64]) {
        if self.complete || starts.is_empty() {
            return;
        }
        let mut times = sorted(starts).to_vec();
        let (lo, hi) = (times[0], times[times.len() - 1]);
        // Absorb every known span that overlaps this one in time.
        let mut kept = Vec::with_capacity(self.spans.len() + 1);
        for s in self.spans.drain(..) {
            if s.last_time() >= lo && s.starts[0] <= hi {
                times.extend_from_slice(&s.starts);
            } else {
                kept.push(s);
            }
        }
        times.sort_unstable();
        times.dedup();
        let at = kept.partition_point(|s| s.starts[0] < times[0]);
        kept.insert(at, Span { first: 0, starts: times.into() });
        self.spans = kept;
        self.renumber();
    }

    /// The number of frames: exact for a complete grid, else the header's count
    /// unless the known spans reach past it.
    pub fn len(&self) -> u64 {
        if self.complete {
            return self.nominal;
        }
        self.spans.last().map_or(self.nominal, |s| s.end().max(self.nominal))
    }

    /// Whether any frame's start is known (not only the header's rate).
    pub fn has_spans(&self) -> bool {
        !self.spans.is_empty()
    }

    /// Whether every frame's start is known.
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// Whether frame `f`'s start is known exactly (it is in an indexed span).
    pub fn is_exact(&self, f: FrameIndex) -> bool {
        let k = self.spans.partition_point(|s| s.first <= f.0);
        k > 0 && f.0 < self.spans[k - 1].end()
    }

    /// Whether `t` falls inside an indexed span (from its first start to its last).
    pub fn covers(&self, t: SourceTime) -> bool {
        let k = self.spans.partition_point(|s| s.starts[0] <= t.0);
        k > 0 && t.0 <= self.spans[k - 1].last_time()
    }

    /// The header's frame period, µs.
    pub fn period_us(&self) -> f64 {
        self.period
    }

    /// The frame an exact seek to `t` lands on: the first starting at or after
    /// `t` less a quarter period (on the rate grid, today's `grid_index`).
    pub fn frame_from(&self, t: SourceTime) -> FrameIndex {
        let early = SourceTime((t.0.max(0) as f64 - 0.25 * self.period).round() as i64);
        if self.spans.is_empty() {
            let i = crate::player::grid_index(t.0.max(0) as f64, self.period);
            return FrameIndex(i.min(self.len() - 1));
        }
        let i = self.frame_at(early);
        let i = if self.time_of(i) < early && early.0 >= 0 { FrameIndex(i.0 + 1) } else { i };
        FrameIndex(i.0.min(self.len() - 1))
    }

    /// The frame shown at `t`: the last one starting at or before it.
    pub fn frame_at(&self, t: SourceTime) -> FrameIndex {
        let t = t.0.max(0);
        let last = self.len() - 1;
        let k = self.spans.partition_point(|s| s.starts[0] <= t);
        let index = if k == 0 {
            // Before every span: the rate grid from the origin.
            let i = gap_index(t as f64, self.period);
            self.spans.first().map_or(i, |s| i.min(s.first.saturating_sub(1)))
        } else {
            let s = &self.spans[k - 1];
            if t <= s.last_time() {
                s.first + s.starts.partition_point(|&x| x <= t) as u64 - 1
            } else {
                // After the span: on from its last frame at the rate, short of the next.
                let i = s.end() - 1 + gap_index((t - s.last_time()) as f64, self.period);
                self.spans.get(k).map_or(i, |n| i.min(n.first - 1))
            }
        };
        FrameIndex(index.min(last))
    }

    /// When frame `f` starts.
    pub fn time_of(&self, f: FrameIndex) -> SourceTime {
        let i = f.0.min(self.len() - 1);
        let k = self.spans.partition_point(|s| s.first <= i);
        let t = if k == 0 {
            i as f64 * self.period
        } else {
            let s = &self.spans[k - 1];
            if i < s.end() {
                return SourceTime(s.starts[(i - s.first) as usize]);
            }
            s.last_time() as f64 + (i - (s.end() - 1)) as f64 * self.period
        };
        SourceTime(t.round() as i64)
    }

    /// Give each span its first index: where the rate puts its first time, but never
    /// before the frames of the span before it.
    fn renumber(&mut self) {
        let mut next = 0;
        let mut prev_end: Option<(u64, i64)> = None;
        for s in &mut self.spans {
            let by_rate = match prev_end {
                // From the previous span's last frame, so a drifting header doesn't
                // pile up over a long gap.
                Some((end, last)) => end - 1 + gap_index((s.starts[0] - last) as f64, self.period).max(1),
                None => gap_index(s.starts[0] as f64, self.period),
            };
            s.first = by_rate.max(next);
            next = s.end();
            prev_end = Some((s.end(), s.last_time()));
        }
    }
}

/// Whole periods after `after` µs: the frame a known start (a span's last frame, or
/// the origin) shows for a full period. A thousandth of a period absorbs `time_of`
/// rounding rate-grid starts to whole µs.
fn gap_index(after: f64, period: f64) -> u64 {
    if period <= 0.0 {
        return 0;
    }
    (after.max(0.) / period + 1e-3).floor() as u64
}

fn sorted(starts: &[i64]) -> Arc<[i64]> {
    let mut v = starts.to_vec();
    v.sort_unstable();
    v.dedup();
    v.into()
}

/// The median step between consecutive starts, µs: the period of a complete grid.
fn typical_step(starts: &[i64]) -> f64 {
    let mut d: Vec<i64> = starts.windows(2).map(|w| w[1] - w[0]).collect();
    if d.is_empty() {
        return 1.0;
    }
    d.sort_unstable();
    d[d.len() / 2] as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(g: &Grid, us: i64) -> u64 {
        g.frame_at(SourceTime(us)).0
    }
    fn start(g: &Grid, i: u64) -> i64 {
        g.time_of(FrameIndex(i)).0
    }

    /// A constant-rate table: every start maps to its frame, and the frame holds
    /// until the next start.
    #[test]
    fn constant_rate_table() {
        let times: Vec<i64> = (0..100).map(|i| i * 40_000).collect();
        let g = Grid::from_times(&times);
        assert_eq!(g.len(), 100);
        for i in 0..100u64 {
            let t = start(&g, i);
            assert_eq!(t, i as i64 * 40_000);
            assert_eq!(at(&g, t), i, "at the boundary");
            assert_eq!(at(&g, t + 39_999), i, "just before the next");
            if i > 0 {
                assert_eq!(at(&g, t - 1), i - 1, "just before the boundary");
            }
        }
        assert_eq!(at(&g, 10_000_000), 99, "past the end clamps to the last frame");
        assert_eq!(at(&g, -5), 0);
    }

    /// The case of TASKS.md item 24: real frames every 1/23.98 s under a 23.976
    /// header, one part in 6000. The table reaches every real frame; the header's
    /// grid has drifted by most of a frame after 10 000 frames.
    #[test]
    fn a_rate_one_part_in_6000_off_the_header() {
        let real = 1e6 / 23.98;
        let times: Vec<i64> = (0..12_000).map(|i| (i as f64 * real).round() as i64).collect();
        let g = Grid::from_times(&times);
        assert_eq!(g.len(), 12_000);
        for (i, &t) in times.iter().enumerate() {
            assert_eq!(at(&g, t), i as u64);
            assert_eq!(start(&g, i as u64), t);
        }
        let header = Grid::from_rate(1001.0 / 24000.0, 12_000);
        let drift = (start(&header, 10_000) - times[10_000]).abs();
        assert!(drift as f64 > 0.5 * real, "the header grid should have drifted: {drift} µs");
    }

    /// A variable-rate table, unsorted as packets come in decode order.
    #[test]
    fn variable_rate_table() {
        let mut times: Vec<i64> = (0..30).map(|i| i * 33_333).collect();
        times.extend((0..15).map(|i| 1_000_000 + i * 66_667));
        times.swap(3, 5);
        times.swap(31, 33);
        let g = Grid::from_times(&times);
        assert_eq!(g.len(), 45);
        assert_eq!(at(&g, 999_999), 29);
        assert_eq!(at(&g, 1_000_000), 30);
        assert_eq!(at(&g, 1_066_666), 30);
        assert_eq!(at(&g, 1_066_667), 31);
        assert_eq!(start(&g, 31), 1_066_667);
        assert_eq!(start(&g, 44), 1_000_000 + 14 * 66_667);
    }

    fn from(g: &Grid, us: i64) -> u64 {
        g.frame_from(SourceTime(us)).0
    }

    /// On the rate grid, `frame_from` is today's `grid_index`: a quarter period of
    /// tolerance, so half-period step targets and rounded times keep their frame;
    /// `frame_at` is the frame on screen.
    #[test]
    fn rate_grid_matches_todays_rule() {
        let g = Grid::from_rate(1.0 / 30.0, 300);
        let p = 1e6 / 30.0;
        assert_eq!(from(&g, 2_000_000), 60);
        assert_eq!(from(&g, 2_000_000 - 4_000), 60);
        assert_eq!(from(&g, 2_000_000 + 4_000), 60);
        assert_eq!(from(&g, (60.5 * p) as i64), 61);
        assert_eq!(from(&g, (58.5 * p) as i64), 59);
        assert_eq!(start(&g, 60), 2_000_000);
        assert_eq!(from(&g, 100_000_000), 299);
        for t in (0..10_000_000).step_by(7_919) {
            assert_eq!(from(&g, t), ((t as f64 / p - 0.25).ceil().max(0.) as u64).min(299));
            assert_eq!(at(&g, t), ((t as f64 / p + 1e-3).floor() as u64).min(299));
        }
        for i in 0..300 {
            assert_eq!(at(&g, start(&g, i)), i);
            assert_eq!(from(&g, start(&g, i)), i);
        }
    }

    /// On a table, `frame_from` lands on the frame starting at or after the time,
    /// with the same quarter-period tolerance: a time just before a start is that
    /// frame, half a frame after a start is the next.
    #[test]
    fn frame_from_on_a_table() {
        let times: Vec<i64> = (0..100).map(|i| i * 40_000).collect();
        let g = Grid::from_times(&times);
        for i in 0..99u64 {
            let t = start(&g, i);
            assert_eq!(from(&g, t), i);
            assert_eq!(from(&g, t - 9_000), i, "within a quarter before");
            assert_eq!(from(&g, t + 20_000), i + 1, "half a frame after");
            if i >= 2 {
                assert_eq!(from(&g, t - 60_000), i - 1, "a frame and a half before: the frame after it");
            }
        }
        assert!(g.covers(SourceTime(1_000_000)));
        assert!(g.is_exact(FrameIndex(99)));
    }

    /// The owner's piecewise grid (R49): exact inside indexed spans, the rate between
    /// them, and a span that meets its neighbour merges into one.
    #[test]
    fn spans_are_exact_and_the_gaps_follow_the_rate() {
        // A 25 fps stream under a 24 fps header: the rate is wrong, the spans are right.
        let real = 40_000;
        let mut g = Grid::from_rate(1.0 / 24.0, 240);
        let span = |a: i64, b: i64| (a..b).map(|i| i * real).collect::<Vec<i64>>();
        g.add_span(&span(100, 150));
        g.add_span(&span(10, 20));

        // Inside the spans: exact.
        let f = at(&g, 10 * real);
        assert_eq!(start(&g, f), 10 * real);
        assert_eq!(start(&g, f + 9), 19 * real);
        assert_eq!(at(&g, 19 * real + 39_999), f + 9);
        let h = at(&g, 100 * real);
        assert_eq!(start(&g, h), 100 * real);
        assert_eq!(at(&g, 149 * real), h + 49);
        assert_eq!(start(&g, h + 49), 149 * real);

        // Between them: rate steps from the earlier span, never reaching the later one.
        let mid = at(&g, 60 * real);
        assert!(mid > f + 9 && mid < h, "{f} < {mid} < {h}");
        assert!(at(&g, 100 * real - 1) < h);
        // time_of and frame_at agree in the gap.
        for i in f + 10..h {
            assert_eq!(at(&g, start(&g, i)), i, "frame {i}");
        }
        // Monotonic over the whole clip.
        let mut prev = 0;
        for t in (0..8_000_000).step_by(3_001) {
            let i = at(&g, t);
            assert!(i >= prev, "went back at {t}: {prev} -> {i}");
            prev = i;
        }

        // A span joining the first one's end merges with it.
        g.add_span(&span(19, 40));
        assert_eq!(g.spans.len(), 2);
        let f2 = at(&g, 10 * real);
        assert_eq!(start(&g, f2 + 29), 39 * real);
        assert_eq!(at(&g, 39 * real), f2 + 29);
        // Indices of frames already in a span did not move.
        assert_eq!(f2, f);

        // A span past the header's count lengthens the clip.
        g.add_span(&span(240, 250));
        assert!(g.len() > 240);
        assert_eq!(start(&g, g.len() - 1), 249 * real);
    }

    /// A complete grid ignores further spans.
    #[test]
    fn a_complete_grid_ignores_spans() {
        let times: Vec<i64> = (0..10).map(|i| i * 40_000).collect();
        let mut g = Grid::from_times(&times);
        g.add_span(&[1_000_000, 1_040_000]);
        assert_eq!(g.len(), 10);
        assert_eq!(at(&g, 1_000_000), 9);
    }
}
