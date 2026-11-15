//! The calendar window's root view: the period on screen, its data, the
//! poller's state, and the actions that move through time.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_channel::Sender;
use chronos::store::CalendarKey;
use chronos::sync::PassOutcome;
use chronos::sync::poller::Update;
use chronos::sync::schedule::{AccountState, Activity, PollConfig, Target};
use chronos::view::density::{Density, Lane};
use chronos::view::pan::Pan;
use chronos::view::period::{Period, ViewKind};
use gpui_kit::*;
use jiff::Timestamp;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;

use super::data::{self, Command, Library, Poller, Snapshot};
use super::style::{self, palette};
use super::*;

/// How often the clock (now line, today) is re-read.
const CLOCK_TICK: Duration = Duration::from_secs(30);
/// How long the time grid keeps trying to reach its first scroll position.
pub(super) const SCROLL_SETTLE: Duration = Duration::from_secs(2);
/// The first day of the week until settings exist (phase 4).
const WEEK_START: Weekday = Weekday::Monday;

pub struct CalendarView {
    focus: FocusHandle,
    pub(super) zone: TimeZone,
    pub(super) now: Timestamp,
    pub(super) today: Date,
    pub(super) period: Period,
    pub(super) pan: Pan,
    pub(super) density: Density,
    /// The user changed the density before the store opened: keep theirs
    /// over the stored one.
    density_touched: bool,
    pub(super) snapshot: Rc<Snapshot>,
    /// The time grid's vertical scroll.
    pub(super) scroll: ScrollHandle,
    /// Since when the time grid wants to scroll to the morning (or to two
    /// hours before now): kept until the layout can show that hour, since
    /// the window may still be resizing, for at most [`SCROLL_SETTLE`].
    pub(super) scroll_pending: Option<Instant>,
    /// The hour height of the last frame, to keep the top hour when it
    /// changes.
    pub(super) last_hour_px: f32,
    library: Option<Library>,
    commands: Option<Sender<Command>>,
    loading: Option<Task<()>>,
    reload_pending: bool,
    pub(super) status: Status,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// What the toolbar reports about the data behind the view.
#[derive(Default)]
pub(super) struct Status {
    pub opened: bool,
    pub accounts: BTreeMap<String, AccountState>,
    /// Accounts that could not be polled at start.
    pub problems: Vec<String>,
    /// The store could not be read.
    pub error: Option<String>,
    /// The latest failure of each step that is failing, per account and
    /// calendar (`None`: the calendar list); cleared by its next success.
    pub failures: BTreeMap<(String, Option<CalendarKey>), String>,
}

impl CalendarView {
    pub fn new(zone: TimeZone, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let now = Timestamp::now();
        let today = now.to_zoned(zone.clone()).date();
        let activation = cx.observe_window_activation(window, |this, window, _| {
            let activity = if window.is_window_active() {
                Activity::Focused
            } else {
                Activity::Background
            };
            if let Some(commands) = &this.commands {
                let _ = commands.try_send(Command::Activity(activity));
            }
        });
        let mut this = Self {
            focus: cx.focus_handle(),
            zone,
            now,
            today,
            period: Period::containing(ViewKind::Week, today, WEEK_START),
            pan: Pan::default(),
            density: Density::default(),
            density_touched: false,
            snapshot: Rc::new(Snapshot::default()),
            scroll: ScrollHandle::new(),
            scroll_pending: Some(Instant::now()),
            last_hour_px: 0.0,
            library: None,
            commands: None,
            loading: None,
            reload_pending: false,
            status: Status::default(),
            _tasks: Vec::new(),
            _subscriptions: vec![activation],
        };
        let focused = window.is_window_active();
        let start = Self::start(focused, cx);
        this._tasks.push(start);
        this._tasks.push(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CLOCK_TICK).await;
                if this.update(cx, |v, cx| v.tick_clock(cx)).is_err() {
                    break;
                }
            }
        }));
        this
    }

    /// Opens the store, starts the poller and hands it the accounts.
    fn start(focused: bool, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let opened = cx.background_executor().spawn(async { data::open() }).await;
            let opened = match opened {
                Ok(o) => o,
                Err(e) => {
                    let _ = this.update(cx, |v, cx| {
                        v.status.error = Some(format!("cannot open the local store: {e}"));
                        cx.notify();
                    });
                    return;
                }
            };
            let (commands, command_rx) = async_channel::unbounded();
            let (update_tx, updates) = async_channel::unbounded();
            let activity = if focused {
                Activity::Focused
            } else {
                Activity::Background
            };
            let poller = Poller::new(opened.poller_store, PollConfig::default(), activity);
            let polling = cx
                .background_executor()
                .spawn(poller.run(command_rx, update_tx));
            let adding = cx.background_executor().spawn(data::add_accounts(
                opened.accounts.clone(),
                commands.clone(),
            ));
            let accounts = opened.accounts;
            let ok = this.update(cx, |v, cx| {
                v.library = Some(opened.library);
                if v.density_touched {
                    v.density_changed(cx);
                } else {
                    v.density = opened.density;
                }
                v.commands = Some(commands);
                v.status.opened = true;
                for a in accounts {
                    v.status.accounts.insert(a, AccountState::Active);
                }
                v._tasks.push(polling);
                v.reload(cx);
            });
            if ok.is_err() {
                return;
            }
            let problems = adding.await;
            let _ = this.update(cx, |v, cx| {
                v.status.problems = problems;
                cx.notify();
            });
            while let Ok(update) = updates.recv().await {
                if this.update(cx, |v, cx| v.on_update(update, cx)).is_err() {
                    break;
                }
            }
        })
    }

    fn on_update(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::CalendarList { account, .. } => {
                self.status.failures.remove(&(account, None));
                self.reload(cx);
            }
            Update::Pass {
                account,
                calendar,
                outcome,
            } => {
                self.status.failures.remove(&(account, Some(calendar)));
                if let PassOutcome::Synced(stats) = outcome
                    && stats.changed()
                {
                    self.reload(cx);
                }
            }
            Update::Failed {
                account,
                calendar,
                error,
            } => {
                self.status
                    .failures
                    .insert((account, calendar), error.to_string());
            }
            Update::Account { account, state } => {
                self.status.accounts.insert(account, state);
            }
        }
        cx.notify();
    }

    /// Re-reads the shown periods and their neighbours (which a pan
    /// reveals) from the store, off the UI thread. A reload asked for while
    /// one runs follows it.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(library) = self.library.clone() else {
            return;
        };
        if self.loading.is_some() {
            self.reload_pending = true;
            return;
        }
        let (first, end) = (self.period.prev().first_day(), self.period.next().end_day());
        let zone = self.zone.clone();
        self.loading = Some(cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { library.load(first, end, &zone) })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.loading = None;
                match loaded {
                    Ok(snapshot) => {
                        v.snapshot = Rc::new(snapshot);
                        v.status.error = None;
                    }
                    Err(e) => v.status.error = Some(format!("cannot read the local store: {e}")),
                }
                if std::mem::take(&mut v.reload_pending) {
                    v.reload(cx);
                }
                cx.notify();
            });
        }));
    }

    fn tick_clock(&mut self, cx: &mut Context<Self>) {
        self.now = Timestamp::now();
        self.today = self.now.to_zoned(self.zone.clone()).date();
        cx.notify();
    }

    pub(super) fn set_period(&mut self, period: Period, cx: &mut Context<Self>) {
        self.pan.reset();
        if period != self.period {
            self.period = period;
            self.reload(cx);
        }
        cx.notify();
    }

    /// Moves by `steps` periods, as a pan or a key does.
    pub(super) fn step(&mut self, steps: i32, cx: &mut Context<Self>) {
        if steps != 0 {
            self.period = self.period.shift(steps);
            self.reload(cx);
        }
    }

    fn show(&mut self, kind: ViewKind, cx: &mut Context<Self>) {
        self.tick_clock(cx);
        let p = self.period.switch(kind, self.today);
        self.set_period(p, cx);
    }

    fn go_to_today(&mut self, _: &GoToToday, _: &mut Window, cx: &mut Context<Self>) {
        self.tick_clock(cx);
        let p = self.period.today(self.today);
        self.scroll_pending = Some(Instant::now());
        self.set_period(p, cx);
    }

    fn next_period(&mut self, _: &NextPeriod, _: &mut Window, cx: &mut Context<Self>) {
        let p = self.period.next();
        self.set_period(p, cx);
    }

    fn previous_period(&mut self, _: &PreviousPeriod, _: &mut Window, cx: &mut Context<Self>) {
        let p = self.period.prev();
        self.set_period(p, cx);
    }

    fn zoom_in(&mut self, _: &ZoomHoursIn, _: &mut Window, cx: &mut Context<Self>) {
        if self.density.zoom_in() {
            self.density_changed(cx);
        }
    }

    fn zoom_out(&mut self, _: &ZoomHoursOut, _: &mut Window, cx: &mut Context<Self>) {
        if self.density.zoom_out() {
            self.density_changed(cx);
        }
    }

    fn reset_zoom(&mut self, _: &ResetHourZoom, _: &mut Window, cx: &mut Context<Self>) {
        if self.density.reset_zoom() {
            self.density_changed(cx);
        }
    }

    fn cycle_lane(&mut self, _: &CycleAllDayLane, _: &mut Window, cx: &mut Context<Self>) {
        self.cycle_lane_by_mouse(cx);
    }

    /// The lane's label or a collapsed count, clicked: as Shift+Ctrl+A.
    pub(super) fn cycle_lane_by_mouse(&mut self, cx: &mut Context<Self>) {
        self.density.cycle_lane();
        self.density_changed(cx);
    }

    /// "+N" in the all-day lane: show every row.
    pub(super) fn expand_lane(&mut self, cx: &mut Context<Self>) {
        self.density.lane = Lane::Expanded;
        self.density_changed(cx);
    }

    /// Redraws and stores the preferences off the UI thread; the time grid
    /// keeps its top hour (it rescales the scroll on the next frame).
    fn density_changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(library) = self.library.clone() else {
            self.density_touched = true;
            return;
        };
        library.want_density(self.density);
        let saving = cx
            .background_executor()
            .spawn(async move { library.save_wanted() });
        cx.spawn(async move |this, cx| {
            if let Err(e) = saving.await {
                let _ = this.update(cx, |v, cx| {
                    v.status.error = Some(format!("cannot store the view settings: {e}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(commands) = &self.commands {
            let _ = commands.try_send(Command::PollNow(Target::All));
        }
        self.reload(cx);
    }

    /// The pixel length of one period along the pan axis: the days' width
    /// in the time grid, the month's height.
    pub(super) fn period_px(&self, window: &Window) -> f32 {
        let size = window.viewport_size();
        if self.period.kind().is_time_grid() {
            (f32::from(size.width) - style::GUTTER_PX).max(1.0)
        } else {
            (f32::from(size.height) - style::TOOLBAR_PX - style::ROW_PX).max(1.0)
        }
    }

    /// Feeds a scroll event to the pan: sideways in the time grid, up and
    /// down in the month. A wheel notch steps a whole period.
    pub(super) fn on_scroll(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let time_grid = self.period.kind().is_time_grid();
        let steps = match event.delta {
            ScrollDelta::Pixels(d) => {
                let (along, across) = if time_grid {
                    (f32::from(d.x), f32::from(d.y))
                } else {
                    (f32::from(d.y), f32::from(d.x))
                };
                if along.abs() <= across.abs() && !self.pan.is_moving() {
                    return;
                }
                // A positive delta moves the content toward later; the
                // pan's positive is toward later periods.
                self.pan
                    .scroll(-along, self.period_px(window), Instant::now())
            }
            ScrollDelta::Lines(l) => {
                let along = if time_grid { l.x } else { l.y };
                if along == 0.0 {
                    return;
                }
                self.pan.reset();
                if along > 0.0 { -1 } else { 1 }
            }
        };
        self.step(steps, cx);
        cx.stop_propagation();
        cx.notify();
    }

    fn toolbar(&self) -> impl IntoElement {
        let p = palette();
        let kind = match self.period.kind() {
            ViewKind::Days(1) => "Day".to_owned(),
            ViewKind::Days(n) => format!("{n} days"),
            ViewKind::Week => "Week".to_owned(),
            ViewKind::Month => "Month".to_owned(),
        };
        div()
            .flex()
            .flex_none()
            .h(px(style::TOOLBAR_PX))
            .px_4()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.period.title()),
            )
            .child(div().text_size(px(12.0)).text_color(p.muted).child(kind))
            .child(div().flex_1())
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.warning)
                    .child(self.status_line()),
            )
    }

    /// One line about anything that keeps the view from being current.
    fn status_line(&self) -> String {
        let s = &self.status;
        if let Some(e) = &s.error {
            return e.clone();
        }
        if !s.opened {
            return String::new();
        }
        if s.accounts.is_empty() {
            return "No account signed in: run `just sign-in-spike`, then `just sync-spike`".into();
        }
        let mut parts: Vec<String> = Vec::new();
        for (account, state) in &s.accounts {
            match state {
                AccountState::Active => {}
                AccountState::Unreachable { .. } => parts.push(format!("{account}: offline")),
                AccountState::NeedsSignIn => parts.push(format!("{account}: sign in again")),
            }
        }
        parts.extend(s.problems.iter().cloned());
        if parts.is_empty() && !s.failures.is_empty() {
            let failing: std::collections::BTreeSet<&String> =
                s.failures.keys().map(|(a, _)| a).collect();
            parts.extend(failing.into_iter().map(|a| format!("{a}: sync error")));
        }
        if !self.snapshot.occurrences.unexpanded.is_empty() {
            parts.push(format!(
                "{} repeating event(s) shown once: their rule is not supported",
                self.snapshot.occurrences.unexpanded.len()
            ));
        }
        parts.join(" · ")
    }
}

impl Focusable for CalendarView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CalendarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let period_px = self.period_px(window);
        let steps = self.pan.tick(period_px, Instant::now());
        if steps != 0 {
            self.step(steps, cx);
        }
        if self.pan.is_moving() {
            window.request_animation_frame();
        }
        let p = palette();
        let body = if self.period.kind().is_time_grid() {
            super::time_grid::render(self, window, cx).into_any_element()
        } else {
            super::month::render(self, window, cx).into_any_element()
        };
        div()
            .key_context(GRID_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|v, _: &ShowDay, _, cx| v.show(ViewKind::Days(1), cx)))
            .on_action(cx.listener(|v, _: &ShowDays2, _, cx| v.show(ViewKind::Days(2), cx)))
            .on_action(cx.listener(|v, _: &ShowDays3, _, cx| v.show(ViewKind::Days(3), cx)))
            .on_action(cx.listener(|v, _: &ShowDays4, _, cx| v.show(ViewKind::Days(4), cx)))
            .on_action(cx.listener(|v, _: &ShowDays5, _, cx| v.show(ViewKind::Days(5), cx)))
            .on_action(cx.listener(|v, _: &ShowDays6, _, cx| v.show(ViewKind::Days(6), cx)))
            .on_action(cx.listener(|v, _: &ShowDays7, _, cx| v.show(ViewKind::Days(7), cx)))
            .on_action(cx.listener(|v, _: &ShowDays8, _, cx| v.show(ViewKind::Days(8), cx)))
            .on_action(cx.listener(|v, _: &ShowDays9, _, cx| v.show(ViewKind::Days(9), cx)))
            .on_action(cx.listener(|v, _: &ShowWeek, _, cx| v.show(ViewKind::Week, cx)))
            .on_action(cx.listener(|v, _: &ShowMonth, _, cx| v.show(ViewKind::Month, cx)))
            .on_action(cx.listener(Self::go_to_today))
            .on_action(cx.listener(Self::next_period))
            .on_action(cx.listener(Self::previous_period))
            .on_action(cx.listener(Self::refresh))
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::reset_zoom))
            .on_action(cx.listener(Self::cycle_lane))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(p.background)
            .text_color(p.foreground)
            .text_size(px(style::TEXT_PX))
            .child(self.toolbar())
            .child(body)
    }
}
