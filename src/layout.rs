//! Side-by-side layout of overlapping timed events in a day column.
//!
//! The day and week views draw each timed event as a block whose height is
//! its duration. Events that overlap must share the column's width, and how
//! they share it decides how much text each block can show — the
//! information density this app is built around. The rules:
//!
//! 1. Every event occupies at least `min_span` (see [`layout`]), so a block
//!    that the view draws taller than its duration — a zero-length reminder,
//!    a 5-minute event at low zoom — still never covers its neighbour.
//! 2. Events are split into *clusters*: maximal groups connected by overlap.
//!    Events in different clusters never affect each other's width.
//! 3. Inside a cluster, each event takes the leftmost *lane* that is free at
//!    its start (events sorted by start, longer first on ties), so the
//!    earliest and longest events sit on the left and stay readable.
//! 4. Every lane in a cluster has the same width, `1 / lanes`.
//! 5. An event then *expands* to the right over lanes that stay free for its
//!    whole occupied span, so a short event next to a gap is not squeezed
//!    for nothing.
//!
//! Events touching end-to-start (`a.end == b.start`) do not overlap.
//!
//! [`cascade`] lays the column out as the old app does (and Google
//! Calendar): an event that starts inside a longer one once that one's
//! title can be read above it is drawn *over* it, indented to the right,
//! so the long event keeps its whole width underneath; events that start
//! together (closer than that) share the width side by side, by the rules
//! above, inside the room they have.
//!
//! Units are the caller's: the views pass minutes from the top of the
//! visible day. The caller clips events to that day (multi-day and
//! past-midnight events), maps wall-clock time to grid position (DST days
//! have 23 or 25 hours) and derives `min_span` from the minimum block height
//! in pixels and the current hour height.

/// One timed event to lay out, in the caller's unit. `end < start` is
/// treated as zero length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: i64,
    pub end: i64,
}

impl Span {
    pub fn new(start: i64, end: i64) -> Self {
        Self { start, end }
    }
}

/// Where one event is drawn inside its day column, as fractions of the
/// column's width: `0.0 <= left < right <= 1.0`, exactly (both are computed
/// from integer lane numbers, so a block that reaches the right edge ends at
/// exactly `1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Left edge.
    pub left: f32,
    /// Right edge.
    pub right: f32,
    /// The lane the event was assigned (0 = leftmost).
    pub lane: usize,
    /// Lanes the block covers, `>= 1` (more when it expanded).
    pub span_lanes: usize,
    /// Lanes in the event's overlap cluster.
    pub lanes: usize,
    /// How many events it is drawn over ([`cascade`]); a deeper block is
    /// drawn later, on top. 0 with [`layout`].
    pub depth: usize,
}

impl Placement {
    pub fn width(&self) -> f32 {
        self.right - self.left
    }
}

/// Lays out `spans` and returns one [`Placement`] per span, in input order.
///
/// `min_span` is the smallest extent an event occupies (in the spans' unit;
/// negative values count as 0): the view passes the duration that its
/// minimum block height corresponds to at the current zoom.
pub fn layout(spans: &[Span], min_span: i64) -> Vec<Placement> {
    let min_span = min_span.max(0);
    // The occupied extent of every event: [start, end) with end >= start + min_span.
    let occ: Vec<(i64, i64)> = spans
        .iter()
        .map(|s| (s.start, s.end.max(s.start.saturating_add(min_span))))
        .collect();

    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by_key(|&i| (occ[i].0, std::cmp::Reverse(occ[i].1)));

    let mut out = vec![
        Placement {
            left: 0.0,
            right: 1.0,
            lane: 0,
            span_lanes: 1,
            lanes: 1,
            depth: 0,
        };
        spans.len()
    ];

    let mut cluster: Vec<usize> = Vec::new();
    let mut cluster_end = i64::MIN;
    for &i in &order {
        if !cluster.is_empty() && occ[i].0 >= cluster_end {
            place_cluster(&occ, &cluster, &mut out);
            cluster.clear();
        }
        cluster_end = if cluster.is_empty() {
            occ[i].1
        } else {
            cluster_end.max(occ[i].1)
        };
        cluster.push(i);
    }
    if !cluster.is_empty() {
        place_cluster(&occ, &cluster, &mut out);
    }
    out
}

/// Assigns lanes inside one cluster (already sorted) and expands each event
/// over the lanes to its right that stay free for its whole occupied span.
fn place_cluster(occ: &[(i64, i64)], cluster: &[usize], out: &mut [Placement]) {
    // lane_ends[l] = occupied end of the last event placed in lane l.
    let mut lane_ends: Vec<i64> = Vec::new();
    let mut lane_of = Vec::with_capacity(cluster.len());
    for &i in cluster {
        let start = occ[i].0;
        let lane = match lane_ends.iter().position(|&end| end <= start) {
            Some(l) => l,
            None => {
                lane_ends.push(i64::MIN);
                lane_ends.len() - 1
            }
        };
        lane_ends[lane] = occ[i].1;
        lane_of.push(lane);
    }

    let lanes = lane_ends.len();
    for (k, &i) in cluster.iter().enumerate() {
        let lane = lane_of[k];
        let (start, end) = occ[i];
        // Expand right while no event in the next lane overlaps this one.
        let mut span_lanes = 1;
        'expand: for next in lane + 1..lanes {
            for (m, &j) in cluster.iter().enumerate() {
                if lane_of[m] == next && occ[j].0 < end && start < occ[j].1 {
                    break 'expand;
                }
            }
            span_lanes += 1;
        }
        out[i] = Placement {
            left: lane as f32 / lanes as f32,
            right: (lane + span_lanes) as f32 / lanes as f32,
            lane,
            span_lanes,
            lanes,
            depth: 0,
        };
    }
}

/// Lays `spans` out with nesting (see the module notes). `readable` is how
/// long after an event's start its title can be read (in the spans' unit):
/// an event starting at least that much later inside it is drawn over it,
/// `indent` (a fraction of the column) further right, to the same right
/// edge. One starting sooner shares the width with it side by side.
pub fn cascade(spans: &[Span], min_span: i64, readable: i64, indent: f32) -> Vec<Placement> {
    let min_span = min_span.max(0);
    let readable = readable.max(1);
    let indent = indent.clamp(0.0, 0.5);
    let occ: Vec<(i64, i64)> = spans
        .iter()
        .map(|s| (s.start, s.end.max(s.start.saturating_add(min_span))))
        .collect();
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by_key(|&i| (occ[i].0, std::cmp::Reverse(occ[i].1), i));

    // Groups of events that share a room side by side. A group lives
    // inside the room its parent event leaves (the whole column for the
    // first level); `parent` is that event, `first` the group's start.
    struct Group {
        parent: Option<usize>,
        first: i64,
        members: Vec<usize>,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut group_of = vec![usize::MAX; spans.len()];
    let mut depth = vec![0usize; spans.len()];
    let mut placed: Vec<usize> = Vec::new();
    for &i in &order {
        let start = occ[i].0;
        // The block drawn on top where this one starts: the deepest of
        // those running then, the latest placed on a tie.
        let under = placed
            .iter()
            .copied()
            .filter(|&j| occ[j].0 <= start && start < occ[j].1)
            .max_by_key(|&j| (depth[j], occ[j].0));
        let g = match under {
            // It started long enough before: this one goes over it, in a
            // group of its own (or one that began there just before).
            Some(j) if start - occ[j].0 >= readable => {
                let near = groups.iter().position(|g| {
                    g.parent == Some(j)
                        && start - g.first < readable
                        && g.members
                            .iter()
                            .any(|&m| occ[m].0 <= start && start < occ[m].1)
                });
                depth[i] = depth[j] + 1;
                near.unwrap_or_else(|| {
                    groups.push(Group {
                        parent: Some(j),
                        first: start,
                        members: Vec::new(),
                    });
                    groups.len() - 1
                })
            }
            // Started together: side by side with it.
            Some(j) => {
                depth[i] = depth[j];
                group_of[j]
            }
            None => {
                let open = groups.iter().position(|g| {
                    g.parent.is_none() && g.members.iter().any(|&m| start < occ[m].1)
                });
                open.unwrap_or_else(|| {
                    groups.push(Group {
                        parent: None,
                        first: start,
                        members: Vec::new(),
                    });
                    groups.len() - 1
                })
            }
        };
        groups[g].members.push(i);
        group_of[i] = g;
        placed.push(i);
    }

    // Each group shares its room by the side-by-side rules; a group's room
    // is its parent's block, indented. Parents are placed first (groups
    // are made in start order, a parent always before its children).
    let mut out = vec![
        Placement {
            left: 0.0,
            right: 1.0,
            lane: 0,
            span_lanes: 1,
            lanes: 1,
            depth: 0,
        };
        spans.len()
    ];
    for g in &groups {
        let (left, right) = match g.parent {
            None => (0.0, 1.0),
            Some(j) => {
                let p = out[j];
                let left = (p.left + indent).min(p.right - indent.max(0.05));
                (left.max(p.left), p.right)
            }
        };
        let member_spans: Vec<Span> = g.members.iter().map(|&m| spans[m]).collect();
        for (&m, inner) in g.members.iter().zip(layout(&member_spans, min_span)) {
            let width = right - left;
            out[m] = Placement {
                left: left + inner.left * width,
                right: if inner.right >= 1.0 {
                    right
                } else {
                    left + inner.right * width
                },
                depth: depth[m],
                ..inner
            };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nest(spans: &[(i64, i64)]) -> Vec<Placement> {
        let spans: Vec<Span> = spans.iter().map(|&(s, e)| Span::new(s, e)).collect();
        cascade(&spans, MIN, 30, 0.15)
    }

    #[test]
    fn an_event_inside_a_long_one_is_drawn_over_it_indented() {
        // A workshop 10:00–17:00, a daily at 11:00, a call at 11:10.
        let p = nest(&[(600, 1020), (660, 690), (670, 700)]);
        assert_close(p[0].left, 0.0);
        assert_close(p[0].right, 1.0);
        assert_eq!(p[0].depth, 0);
        // The daily goes over the workshop, indented; with the call it
        // shares the room up to the workshop's right edge.
        assert_eq!(p[1].depth, 1);
        assert_close(p[1].left, 0.15);
        assert_close(p[2].right, 1.0);
        // The call starts 10 minutes into the daily: beside it, not over.
        assert_eq!(p[2].depth, 1);
        assert!(
            p[1].right <= p[2].left + 1e-6 || p[2].right <= p[1].left + 1e-6,
            "{p:?}"
        );
        assert!(p[1].left >= 0.15 - 1e-6 && p[2].left >= 0.15 - 1e-6);
    }

    #[test]
    fn events_starting_together_share_the_width() {
        let p = nest(&[(600, 660), (600, 630), (610, 640)]);
        assert!(p.iter().all(|x| x.depth == 0));
        let spans: Vec<Span> = [(600, 660), (600, 630), (610, 640)]
            .iter()
            .map(|&(s, e)| Span::new(s, e))
            .collect();
        assert_valid(&spans, MIN, &p);
    }

    #[test]
    fn nesting_goes_deeper_and_events_apart_keep_the_whole_column() {
        let p = nest(&[(600, 900), (660, 840), (720, 780), (960, 1000)]);
        assert_eq!(p.iter().map(|x| x.depth).collect::<Vec<_>>(), [0, 1, 2, 0]);
        assert!(p[2].left > p[1].left && p[1].left > p[0].left);
        assert_close(p[3].left, 0.0);
        assert_close(p[3].right, 1.0);
    }

    /// Minimum span used by most tests: 15 minutes.
    const MIN: i64 = 15;

    fn lay(spans: &[(i64, i64)]) -> Vec<Placement> {
        let spans: Vec<Span> = spans.iter().map(|&(s, e)| Span::new(s, e)).collect();
        layout(&spans, MIN)
    }

    fn assert_close(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-6, "{a} != {b}");
    }

    /// The invariants every layout must keep, for any input: placements lie
    /// inside the column, and no two events that overlap in time (by their
    /// occupied span) overlap on screen.
    fn assert_valid(spans: &[Span], min_span: i64, p: &[Placement]) {
        assert_eq!(spans.len(), p.len());
        let occ = |s: &Span| (s.start, s.end.max(s.start.saturating_add(min_span.max(0))));
        for (k, pl) in p.iter().enumerate() {
            assert!(
                0.0 <= pl.left && pl.left < pl.right && pl.right <= 1.0,
                "event {k} outside the column: {pl:?}"
            );
            assert!(pl.lane + pl.span_lanes <= pl.lanes, "event {k}: {pl:?}");
        }
        for a in 0..spans.len() {
            for b in a + 1..spans.len() {
                let ((sa, ea), (sb, eb)) = (occ(&spans[a]), occ(&spans[b]));
                let time = sa < eb && sb < ea;
                let space = p[a].left < p[b].right && p[b].left < p[a].right;
                assert!(
                    !(time && space),
                    "events {a} {:?} and {b} {:?} collide: {:?} {:?}",
                    spans[a],
                    spans[b],
                    p[a],
                    p[b]
                );
            }
        }
    }

    #[test]
    fn an_empty_day_has_no_placements() {
        assert!(lay(&[]).is_empty());
    }

    #[test]
    fn a_lone_event_takes_the_full_width() {
        let p = lay(&[(60, 120)]);
        assert_eq!((p[0].lane, p[0].lanes), (0, 1));
        assert_eq!((p[0].left, p[0].right), (0.0, 1.0));
    }

    #[test]
    fn events_touching_end_to_start_do_not_share_the_width() {
        let p = lay(&[(60, 120), (120, 180)]);
        assert!(p.iter().all(|p| p.lanes == 1 && p.width() == 1.0));
    }

    #[test]
    fn two_overlapping_events_split_the_width_in_half() {
        let p = lay(&[(60, 120), (90, 150)]);
        assert_eq!((p[0].lane, p[1].lane), (0, 1));
        assert_close(p[0].right, 0.5);
        assert_close(p[1].left, 0.5);
        assert_close(p[1].right, 1.0);
    }

    #[test]
    fn placements_come_back_in_input_order_not_time_order() {
        let p = lay(&[(90, 150), (60, 120)]);
        assert_eq!((p[0].lane, p[1].lane), (1, 0));
    }

    #[test]
    fn the_longer_event_goes_left_when_two_start_together() {
        let p = lay(&[(60, 90), (60, 180)]);
        assert_eq!((p[0].lane, p[1].lane), (1, 0));
    }

    #[test]
    fn a_freed_lane_is_reused_instead_of_opening_a_new_one() {
        // A runs all morning; B and C follow each other next to it.
        let p = lay(&[(0, 240), (0, 60), (60, 120)]);
        assert_eq!(p[2].lane, 1);
        assert!(p.iter().all(|p| p.lanes == 2));
    }

    #[test]
    fn separate_clusters_do_not_affect_each_others_width() {
        let p = lay(&[(0, 60), (30, 90), (600, 660)]);
        assert_eq!(p[0].lanes, 2);
        assert_eq!(p[2].lanes, 1);
        assert_eq!(p[2].width(), 1.0);
    }

    #[test]
    fn a_cluster_ends_where_the_next_event_starts_exactly() {
        // Three events end at 60; the two after it form their own cluster of
        // two lanes, not a continuation of the three-lane one.
        let p = lay(&[(0, 60), (10, 60), (20, 60), (60, 120), (70, 130)]);
        assert_eq!(p[0].lanes, 3);
        assert_eq!((p[3].lanes, p[4].lanes), (2, 2));
        assert_close(p[3].width(), 0.5);
        assert_close(p[4].width(), 0.5);
    }

    #[test]
    fn an_event_expands_over_lanes_that_stay_free_for_its_duration() {
        // A and B overlap C on the left; D starts after B ends, so in the
        // three-lane cluster D (lane 1) can widen over the free lane 2.
        //   A 0..300 lane 0, B 0..60 lane 1, C 30..90 lane 2, D 90..150 lane 1
        let p = lay(&[(0, 300), (0, 60), (30, 90), (90, 150)]);
        assert_eq!((p[3].lane, p[3].span_lanes, p[3].lanes), (1, 2, 3));
        assert_close(p[3].left, 1.0 / 3.0);
        assert_eq!(p[3].right, 1.0);
        // B cannot expand: C overlaps it in lane 2.
        assert_eq!(p[1].span_lanes, 1);
    }

    #[test]
    fn expansion_respects_the_minimum_span_of_a_short_neighbour() {
        // C is zero-length at 50 and occupies 50..65 in lane 2; D (60..90)
        // in lane 1 must not widen over it.
        let p = lay(&[(0, 120), (0, 60), (50, 50), (60, 90)]);
        assert_eq!((p[2].lane, p[3].lane), (2, 1));
        assert_eq!(p[3].span_lanes, 1);
    }

    #[test]
    fn a_zero_length_event_still_gets_a_block_and_overlaps_what_follows() {
        let p = lay(&[(600, 600), (605, 660)]);
        assert_eq!(p[0].lanes, 2);
        assert_eq!((p[0].lane, p[1].lane), (0, 1));
    }

    #[test]
    fn a_larger_minimum_span_separates_events_that_only_look_apart() {
        // 10:00–10:05 and 10:15–10:30. At high zoom they sit one above the
        // other; at low zoom a block one text line tall (here: 20 minutes)
        // would cover the next, so they must go side by side.
        let spans = [Span::new(600, 605), Span::new(615, 630)];
        assert_eq!(layout(&spans, 10)[1].lanes, 1);
        let wide = layout(&spans, 20);
        assert_eq!((wide[0].lane, wide[1].lane, wide[1].lanes), (0, 1, 2));
    }

    #[test]
    fn extreme_times_do_not_overflow() {
        let spans = [
            Span::new(i64::MAX - 1, i64::MAX),
            Span::new(i64::MIN, i64::MIN + 1),
        ];
        let p = layout(&spans, MIN);
        assert_valid(&spans, MIN, &p);
    }

    #[test]
    fn the_right_edge_is_exactly_one_when_a_block_reaches_it() {
        // Seven concurrent events open seven lanes; the last event takes the
        // freed lane 1 and expands over lanes 2–6. With `left + width` in
        // floats its right edge came out as 1.0000001.
        let mut raw = vec![(0, 300)];
        raw.extend(std::iter::repeat_n((0, 10), 6));
        raw.push((100, 200));
        let p = lay(&raw);
        let last = p[7];
        assert_eq!((last.lane, last.span_lanes, last.lanes), (1, 6, 7));
        assert_eq!(last.right, 1.0);
        assert!(p.iter().all(|pl| pl.right <= 1.0));
    }

    /// xorshift64*: a deterministic generator, so a failure always reproduces
    /// with the printed seed.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: u64) -> i64 {
            (self.next() % n) as i64
        }
    }

    #[test]
    fn random_days_never_put_overlapping_events_on_top_of_each_other() {
        for seed in 1..=5_000u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let n = 1 + rng.below(14) as usize;
            let spans: Vec<Span> = (0..n)
                .map(|_| {
                    // Starts on a 5-minute grid (ties are common), lengths
                    // from zero to four hours, a few negative.
                    let start = rng.below(288) * 5;
                    let len = match rng.below(10) {
                        0 => 0,
                        1 => -rng.below(30),
                        _ => rng.below(240),
                    };
                    Span::new(start, start + len)
                })
                .collect();
            let min_span = [0, 5, 15, 30][rng.below(4) as usize];
            let p = layout(&spans, min_span);
            assert_valid(&spans, min_span, &p);
        }
    }
}
