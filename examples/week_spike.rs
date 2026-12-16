//! Phase 0 spike: can GPUI draw a dense week fast enough on this desktop?
//!
//! A week grid with ~300 generated events laid out by `calzero::layout`,
//! vertical scrolling and hour-height zoom (`+` / `-`). Not app code: it
//! answers the questions in docs/PLAN.md, phase 0, and is then retired.
//!
//!   cargo run --release --example week_spike            # look at it
//!   cargo run --release --example week_spike -- --bench # redraw every frame,
//!                                                       # print fps + render time
//!   … -- --bench --fullscreen                           # the same, full screen
//!
//! On exit it prints the peak resident memory (VmHWM) of the process.

use std::time::{Duration, Instant};

use calzero::layout::{Placement, Span, layout};
use gpui_kit::*;

const DAYS: usize = 7;
const EVENTS: usize = 300;
/// The smallest block the view draws, in pixels (one line of text).
const MIN_BLOCK_PX: f32 = 18.0;
const DAY_NAMES: [&str; DAYS] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

struct Event {
    day: usize,
    span: Span,
    title: String,
    hue: f32,
}

/// Deterministic demo data: a busy week, many overlaps.
fn demo_events() -> Vec<Event> {
    let mut seed: u64 = 0x5EED_CA1E_17DA_7E00;
    let mut next = move |n: u64| {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) % n) as i64
    };
    (0..EVENTS)
        .map(|k| {
            let day = next(DAYS as u64) as usize;
            let start = 7 * 60 + next(13 * 4) * 15;
            let len = [15, 30, 30, 45, 60, 60, 90, 120][next(8) as usize];
            Event {
                day,
                span: Span::new(start, start + len),
                title: format!("Event {k} · {:02}:{:02}", start / 60, start % 60),
                hue: next(360) as f32 / 360.0,
            }
        })
        .collect()
}

struct WeekSpike {
    focus: FocusHandle,
    events: Vec<Event>,
    /// Pixels per hour.
    hour_px: f32,
    /// placements[i] belongs to events[i]; recomputed when the zoom changes.
    placements: Vec<Placement>,
    bench: bool,
    /// Asked for with --fullscreen; applied on the first frame, once the
    /// window is mapped (Wayland ignores it earlier).
    pending_fullscreen: bool,
    frames: u32,
    render_time: Duration,
    window_start: Instant,
}

impl WeekSpike {
    fn new(bench: bool, fullscreen: bool, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            focus: cx.focus_handle(),
            events: demo_events(),
            hour_px: 48.0,
            placements: Vec::new(),
            bench,
            pending_fullscreen: fullscreen,
            frames: 0,
            render_time: Duration::ZERO,
            window_start: Instant::now(),
        };
        this.relayout();
        this
    }

    /// Lays out every day column. The minimum span follows the zoom: a block
    /// is never shorter than MIN_BLOCK_PX on screen.
    fn relayout(&mut self) {
        let min_span = (MIN_BLOCK_PX / self.hour_px * 60.0).ceil() as i64;
        self.placements = vec![
            Placement {
                left: 0.0,
                right: 1.0,
                lane: 0,
                span_lanes: 1,
                lanes: 1,
                depth: 0
            };
            self.events.len()
        ];
        for day in 0..DAYS {
            let idx: Vec<usize> = (0..self.events.len())
                .filter(|&i| self.events[i].day == day)
                .collect();
            let spans: Vec<Span> = idx.iter().map(|&i| self.events[i].span).collect();
            for (k, p) in layout(&spans, min_span).into_iter().enumerate() {
                self.placements[idx[k]] = p;
            }
        }
    }

    fn zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.hour_px = (self.hour_px * factor).clamp(16.0, 240.0);
        self.relayout();
        cx.notify();
    }

    fn day_column(&self, day: usize) -> Div {
        let px_per_min = self.hour_px / 60.0;
        let mut col = div()
            .relative()
            .flex_1()
            .h(px(self.hour_px * 24.0))
            .border_l_1()
            .border_color(hsla(0.0, 0.0, 0.5, 0.2));
        for hour in 1..24 {
            col = col.child(
                div()
                    .absolute()
                    .top(px(hour as f32 * self.hour_px))
                    .left_0()
                    .right_0()
                    .h(px(1.0))
                    .bg(hsla(0.0, 0.0, 0.5, 0.12)),
            );
        }
        for (i, ev) in self.events.iter().enumerate() {
            if ev.day != day {
                continue;
            }
            let p = self.placements[i];
            let len = (ev.span.end - ev.span.start) as f32;
            let height = (len * px_per_min).max(MIN_BLOCK_PX) - 2.0;
            col = col.child(
                div()
                    .absolute()
                    .top(px(ev.span.start as f32 * px_per_min + 1.0))
                    .left(relative(p.left))
                    .w(relative(p.width()))
                    .h(px(height))
                    .px_1()
                    .overflow_hidden()
                    .rounded(px(4.0))
                    .border_l_2()
                    .border_color(hsla(ev.hue, 0.6, 0.45, 1.0))
                    .bg(hsla(ev.hue, 0.55, 0.55, 0.25))
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .child(ev.title.clone()),
            );
        }
        col
    }
}

impl Render for WeekSpike {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let started = Instant::now();
        if std::mem::take(&mut self.pending_fullscreen) {
            window.toggle_fullscreen();
        }

        let gutter = div()
            .w(px(56.0))
            .h(px(self.hour_px * 24.0))
            .relative()
            .children((1..24).map(|hour| {
                div()
                    .absolute()
                    .top(px(hour as f32 * self.hour_px - 7.0))
                    .right(px(6.0))
                    .text_size(px(11.0))
                    .text_color(hsla(0.0, 0.0, 0.6, 1.0))
                    .child(format!("{hour:02}:00"))
            }));
        let header = div()
            .flex()
            .flex_none()
            .pl(px(56.0))
            .h(px(32.0))
            .items_center()
            .border_b_1()
            .border_color(hsla(0.0, 0.0, 0.5, 0.3))
            .children(
                DAY_NAMES
                    .iter()
                    .map(|d| div().flex_1().text_center().text_size(px(13.0)).child(*d)),
            );
        let body = div().id("week-body").flex_1().overflow_y_scroll().child(
            div()
                .flex()
                .child(gutter)
                .children((0..DAYS).map(|d| self.day_column(d))),
        );

        let root = div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                match ev.keystroke.key.as_str() {
                    "+" | "=" => this.zoom(1.25, cx),
                    "-" => this.zoom(0.8, cx),
                    _ => {}
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(0.0, 0.0, 0.08, 1.0))
            .text_color(hsla(0.0, 0.0, 0.92, 1.0))
            .child(header)
            .child(body);

        self.render_time += started.elapsed();
        self.frames += 1;
        let window_len = self.window_start.elapsed();
        if window_len >= Duration::from_secs(1) {
            if self.bench {
                eprintln!(
                    "fps {:6.1} | view render {:6.3} ms/frame | hour {:>3.0} px",
                    self.frames as f64 / window_len.as_secs_f64(),
                    self.render_time.as_secs_f64() * 1000.0 / self.frames as f64,
                    self.hour_px
                );
            }
            self.frames = 0;
            self.render_time = Duration::ZERO;
            self.window_start = Instant::now();
        }
        if self.bench {
            // Redraw every frame: the worst case, everything re-rendered.
            window.request_animation_frame();
        }
        root
    }
}

/// Peak resident set size of this process, from /proc (Linux only).
fn peak_rss() -> Option<String> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status
        .lines()
        .find(|l| l.starts_with("VmHWM:"))
        .map(|l| l.trim_start_matches("VmHWM:").trim().to_string())
}

fn main() {
    let bench = std::env::args().any(|a| a == "--bench");
    let fullscreen = std::env::args().any(|a| a == "--fullscreen");
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1600.0), px(1000.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("calzero-week-spike".into()),
            ..Default::default()
        };
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            let view = cx.new(|cx| WeekSpike::new(bench, fullscreen, cx));
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
            view
        });
        cx.spawn(async move |_| {
            opened.await.expect("failed to open window");
        })
        .detach();
        cx.on_app_quit(|_| async {
            eprintln!("peak RSS: {}", peak_rss().unwrap_or_else(|| "n/a".into()));
        })
        .detach();
    });
}
