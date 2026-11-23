//! A rendering benchmark of the real window on the real store:
//! `CALZERO_BENCH=week,month,days3,card,scroll,pan,monthpan calzero` (any of them, in
//! order; `CALZERO_BENCH_SECONDS`, default 6, per scenario).
//!
//! Each scenario sets the view up, lets it settle for a second, then has
//! the window drawn every frame and measures:
//! - *build*: building the element tree in `render` (calzero's own code),
//!   per frame, median and 95th percentile;
//! - *CPU/frame*: the process's CPU time per drawn frame (build, GPUI's
//!   layout and paint, the GPU submission and everything running beside
//!   it), the cost a frame really has;
//! - *fps*: frames drawn per second (capped by the display's refresh).
//!
//! Results go to stderr, then the app quits. Reminders stay quiet while it
//! runs. Nothing is written to Google: it only draws.

use std::time::{Duration, Instant};

use calzero::view::period::ViewKind;
use gpui_kit::*;

use super::calendar::CalendarView;

/// One scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Week,
    Month,
    Days3,
    /// The week with an event card open.
    Card,
    /// The week, its grid scrolled up and down every frame.
    Scroll,
    /// The week and the month on their way to the neighbour, every frame.
    Pan,
    MonthPan,
}

impl Scenario {
    fn parse(word: &str) -> Option<Self> {
        Some(match word.trim() {
            "week" => Scenario::Week,
            "month" => Scenario::Month,
            "days3" => Scenario::Days3,
            "card" => Scenario::Card,
            "scroll" => Scenario::Scroll,
            "pan" => Scenario::Pan,
            "monthpan" => Scenario::MonthPan,
            _ => return None,
        })
    }
}

/// The benchmark in progress.
pub struct Bench {
    todo: Vec<Scenario>,
    seconds: u64,
    current: Option<Run>,
    report: Vec<String>,
}

struct Run {
    scenario: Scenario,
    started: Instant,
    /// Measuring since (after the settling second).
    measuring: Option<(Instant, f64)>,
    builds: Vec<Duration>,
    frames: u32,
}

impl Bench {
    /// From `CALZERO_BENCH`; `None` when it is not set (the normal app).
    pub fn from_env() -> Option<Self> {
        let list = std::env::var("CALZERO_BENCH").ok()?;
        let todo: Vec<Scenario> = list.split(',').filter_map(Scenario::parse).collect();
        if todo.is_empty() {
            eprintln!(
                "calzero bench: no known scenario in `{list}` (week, month, days3, card, scroll, pan, monthpan)"
            );
            return None;
        }
        let seconds = std::env::var("CALZERO_BENCH_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(6);
        Some(Self {
            todo: todo.into_iter().rev().collect(),
            seconds,
            current: None,
            report: Vec::new(),
        })
    }
}

/// The process's CPU time so far, in milliseconds.
fn cpu_ms() -> f64 {
    let Ok(stat) = std::fs::read_to_string("/proc/self/stat") else {
        return 0.0;
    };
    // After the command name in parentheses: utime and stime are fields
    // 14 and 15 (1-based), in clock ticks.
    let rest = stat.rsplit_once(')').map_or("", |(_, r)| r);
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let ticks = |i: usize| {
        fields
            .get(i)
            .and_then(|f| f.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    // Fields after ")" start at field 3; utime is 14 → index 11.
    (ticks(11) + ticks(12)) * 1000.0 / 100.0
}

fn percentile(sorted: &[Duration], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i].as_secs_f64() * 1000.0
}

impl CalendarView {
    /// After each frame was built (`build` long): the benchmark's step.
    pub(super) fn bench_frame(
        &mut self,
        build: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut bench) = self.bench.take() else {
            return;
        };
        // The data first: a benchmark of an empty grid measures nothing.
        if !self.status.opened || self.snapshot.occurrences.items.is_empty() {
            self.bench = Some(bench);
            window.request_animation_frame();
            return;
        }
        let now = Instant::now();
        if bench.current.is_none() {
            let Some(scenario) = bench.todo.pop() else {
                for line in &bench.report {
                    eprintln!("{line}");
                }
                cx.quit();
                return;
            };
            self.bench_setup(scenario, window, cx);
            bench.current = Some(Run {
                scenario,
                started: now,
                measuring: None,
                builds: Vec::new(),
                frames: 0,
            });
        }
        let seconds = bench.seconds;
        let run = bench.current.as_mut().unwrap_or_else(|| unreachable!());
        if run.scenario == Scenario::Scroll {
            // Up and down by a quarter of an hour's height each frame.
            let t = now.duration_since(run.started).as_secs_f32();
            let y = -(600.0 + 300.0 * (t * 3.0).sin());
            self.scroll.set_offset(point(px(0.0), px(y)));
        }
        if matches!(run.scenario, Scenario::Pan | Scenario::MonthPan) {
            // To and fro between the period and the next, at all stages.
            let t = now.duration_since(run.started).as_secs_f32();
            let from = -self.last_period_px * (0.5 + 0.49 * (t * 3.0).sin());
            self.pan.slide(from, now);
        }
        match run.measuring {
            None if now.duration_since(run.started) >= Duration::from_secs(1) => {
                run.measuring = Some((now, cpu_ms()));
            }
            None => {}
            Some((since, cpu)) => {
                run.builds.push(build);
                run.frames += 1;
                let elapsed = now.duration_since(since);
                if elapsed >= Duration::from_secs(seconds) {
                    let cpu_per_frame = (cpu_ms() - cpu) / f64::from(run.frames.max(1));
                    run.builds.sort();
                    bench.report.push(format!(
                        "{:8} {:5} events  build {:5.2} ms median, {:5.2} ms p95  CPU/frame {:6.2} ms  {:5.1} fps",
                        format!("{:?}", run.scenario).to_lowercase(),
                        self.snapshot.occurrences.items.len(),
                        percentile(&run.builds, 0.5),
                        percentile(&run.builds, 0.95),
                        cpu_per_frame,
                        f64::from(run.frames) / elapsed.as_secs_f64(),
                    ));
                    bench.current = None;
                }
            }
        }
        self.bench = Some(bench);
        window.request_animation_frame();
        cx.notify();
    }

    fn bench_setup(&mut self, scenario: Scenario, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        let kind = match scenario {
            Scenario::Month | Scenario::MonthPan => ViewKind::Month,
            Scenario::Days3 => ViewKind::Days(3),
            _ => ViewKind::Week,
        };
        self.bench_show(kind, cx);
        if scenario == Scenario::Card {
            // The event of the period with the most guests.
            let key = self
                .snapshot
                .occurrences
                .items
                .iter()
                .max_by_key(|o| o.edit.guests)
                .map(calzero::view::selection::EventKey::of);
            if let Some(key) = key {
                self.selection.only(key.clone());
                self.open_panel(key, window, cx);
            }
        }
    }
}
