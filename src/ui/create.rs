//! Creating events from the grid: `C` (or a click, a drag, a click in the
//! all-day lane) opens a draft with a title field; `Enter` sends it, `Esc`
//! drops it. Where it goes and what Google gets is `chronos::view::create`.
//!
//! The write goes through the poller (`Command::Insert`), which owns the
//! account's credentials and the store. Until Google answers, the event is
//! drawn faded where it will be; when Google refuses, it disappears and the
//! toolbar says why (the visible rollback). Nobody is e-mailed: a new event
//! has no guests yet, and the insert says `sendUpdates=none`.

use chronos::google::write::{SendUpdates, new_event_id};
use chronos::store::CalendarKey;
use chronos::sync::poller::Insert;
use chronos::sync::{self};
use chronos::view::create::{self, Candidate, DraftTime, at_key, default_calendar, minutes_on};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::Date;

use super::NEW_EVENT_CONTEXT;
use super::calendar::CalendarView;
use super::data::Command;
use super::style::{self, Palette, palette};
use super::widgets;

/// A day in minutes, for [`Adjust`].
pub const DAY: i64 = 24 * 60;

/// A change to the draft's time from the keyboard.
#[derive(Debug, Clone, Copy)]
pub enum Adjust {
    /// Later by this many minutes (earlier when negative).
    Move(i64),
    /// The end later by this many minutes.
    Stretch(i64),
    AllDay,
}

/// A new event the user is naming.
pub struct Draft {
    pub time: DraftTime,
    pub calendar: CalendarKey,
    pub input: Entity<InputState>,
    /// Where the keyboard returns when it closes.
    back: FocusHandle,
    _subscription: Subscription,
}

/// A new event sent to Google, not answered yet.
#[derive(Debug, Clone)]
pub struct Pending {
    pub request: u64,
    pub calendar: CalendarKey,
    pub time: DraftTime,
    pub title: String,
    /// Google has it: it goes when the load with this number (started
    /// after the answer) has the event, so it never blinks out between.
    pub shown_by_load: Option<u64>,
}

impl CalendarView {
    /// The calendar a new event goes to (see
    /// [`chronos::view::create::default_calendar`]).
    pub(super) fn default_calendar(&self) -> Option<CalendarKey> {
        let candidates: Vec<Candidate> = self
            .snapshot
            .rows
            .iter()
            .map(|r| Candidate {
                key: r.key,
                is_default: r.is_default,
                is_primary: r.is_primary,
                can_write: r.can_write,
            })
            .collect();
        default_calendar(&candidates)
    }

    /// `C`: a draft at the next quarter hour today, or at 09:00 on the
    /// period's first day when today is not shown.
    pub(super) fn create_by_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let today_shown = self.period.contains(self.today);
        if let Some(time) = at_key(self.now, &self.zone, today_shown, self.period.first_day()) {
            self.open_draft(time, window, cx);
        }
    }

    /// Opens a draft for `time` on the default calendar.
    pub(super) fn open_draft(
        &mut self,
        time: DraftTime,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Nothing typed may be thrown away at the end: no draft until a
        // write can go out.
        if !self.status.accounts_ready || self.commands.is_none() {
            self.status.write_errors.insert(
                "event",
                "the accounts are still loading; try again in a moment".into(),
            );
            cx.notify();
            return;
        }
        let Some(calendar) = self.default_calendar() else {
            self.status.write_errors.insert(
                "event",
                "no calendar here takes new events: sign in an account (A)".into(),
            );
            cx.notify();
            return;
        };
        let back = self.current_focus(window);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_draft(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        self.draft = Some(Draft {
            time,
            calendar,
            input,
            back,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Moves, stretches or turns the draft all-day (keys in its panel).
    /// An all-day draft moves and stretches by days: 15 minutes count as a
    /// day there, so the same keys work.
    pub(super) fn adjust_draft(&mut self, adjust: Adjust, cx: &mut Context<Self>) {
        let zone = self.zone.clone();
        let Some(draft) = &mut self.draft else {
            return;
        };
        let all_day = matches!(draft.time, DraftTime::AllDay { .. });
        let days = |m: i64| {
            if all_day && m.abs() < DAY {
                m.signum() * DAY
            } else {
                m
            }
        };
        let next = match adjust {
            Adjust::Move(m) => create::shift(&draft.time, days(m)),
            Adjust::Stretch(m) => create::stretch(&draft.time, days(m)),
            Adjust::AllDay => create::toggle_all_day(&draft.time, &zone),
        };
        if let Some(next) = next {
            draft.time = next;
            cx.notify();
        }
    }

    /// `Esc` in the draft: nothing is sent.
    pub(super) fn cancel_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.take() {
            window.focus(&draft.back, cx);
            cx.notify();
        }
    }

    /// `Enter` in the draft: sends it to Google through the poller and
    /// shows it faded until the answer.
    pub(super) fn submit_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.take() else {
            return;
        };
        window.focus(&draft.back, cx);
        let title = draft.input.read(cx).value().trim().to_owned();
        let Some(row) = self.snapshot.rows.iter().find(|r| r.key == draft.calendar) else {
            self.status.write_errors.insert(
                "event",
                "the new event's calendar is gone (its account signed out); nothing was created"
                    .into(),
            );
            cx.notify();
            return;
        };
        let event_id = match new_event_id() {
            Ok(id) => id,
            Err(e) => {
                self.status
                    .write_errors
                    .insert("event", format!("cannot make an event id: {e}"));
                cx.notify();
                return;
            }
        };
        self.next_request += 1;
        let request = self.next_request;
        let insert = Insert {
            request,
            account: row.account.clone(),
            calendar: row.key,
            calendar_id: row.calendar_id.clone(),
            event_id,
            body: create::to_google(&draft.time, &title),
            // A new event has no guests; nobody is told anything.
            send: SendUpdates::None,
        };
        let sent = self
            .commands
            .as_ref()
            .is_some_and(|c| c.try_send(Command::Insert(insert)).is_ok());
        if !sent {
            self.status.write_errors.insert(
                "event",
                "the sync is not running; nothing was created".into(),
            );
            cx.notify();
            return;
        }
        self.pending.push(Pending {
            request,
            calendar: draft.calendar,
            time: draft.time,
            title,
            shown_by_load: None,
        });
        cx.notify();
    }

    /// Google answered write `request`: the event is in the store (reload
    /// shows it), or the faded one goes and the toolbar says why.
    pub(super) fn written(
        &mut self,
        request: u64,
        result: Result<(), sync::Error>,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.pending.iter().position(|p| p.request == request) else {
            return;
        };
        match result {
            Ok(()) => {
                self.status.write_errors.remove("event");
                // It stays drawn until a load that started now shows it.
                self.pending[at].shown_by_load = Some(self.load_seq + 1);
            }
            Err(e) => {
                let pending = self.pending.remove(at);
                let message = failed_message(&pending.title, &e.to_string(), e.outcome_unknown());
                self.status.write_errors.insert("event", message);
            }
        }
        self.reload(cx);
        cx.notify();
    }

    /// The poller stopped: what was still on its way may or may not have
    /// reached Google, and nothing will answer for it now.
    pub(super) fn writes_orphaned(&mut self, cx: &mut Context<Self>) {
        let waiting: Vec<Pending> = self
            .pending
            .drain(..)
            .filter(|p| p.shown_by_load.is_none())
            .collect();
        if let Some(p) = waiting.last() {
            self.status
                .write_errors
                .insert("event", failed_message(&p.title, "the sync stopped", true));
        }
        cx.notify();
    }

    /// The slot under `position` in `day`'s column: the minute, snapped.
    fn slot_at(&self, day: Date, position: Point<Pixels>) -> Option<(Date, i64)> {
        let bounds = *self.column_bounds.borrow().get(&day)?;
        let y = f32::from(position.y - bounds.origin.y);
        Some((day, create::minute_at(y, self.last_hour_px)))
    }

    /// A press on an empty part of `day`'s column starts a new event
    /// there (blocks take their own clicks).
    pub(super) fn grid_press(
        &mut self,
        day: Date,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.draft.is_some() {
            return;
        }
        let Some(slot) = self.slot_at(day, position) else {
            return;
        };
        // A press on an event still being saved is not a new one.
        let on_pending = self.pending.iter().any(|p| {
            minutes_on(&p.time, day, &self.zone)
                .is_some_and(|(from, to)| (from..to).contains(&slot.1))
        });
        if on_pending {
            return;
        }
        self.create_drag = Some(CreateDrag::Timed {
            anchor: slot,
            current: slot,
        });
        cx.notify();
    }

    /// The pressed mouse moved over `day`'s column: the new event follows.
    pub(super) fn grid_drag(&mut self, day: Date, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(slot) = self.slot_at(day, position) else {
            return;
        };
        if let Some(CreateDrag::Timed { current, .. }) = &mut self.create_drag
            && *current != slot
        {
            *current = slot;
            cx.notify();
        }
    }

    /// A press on `day` in the all-day lane starts an all-day event.
    pub(super) fn lane_press(&mut self, day: Date, cx: &mut Context<Self>) {
        if self.draft.is_none() {
            self.create_drag = Some(CreateDrag::AllDay {
                anchor: day,
                current: day,
            });
            cx.notify();
        }
    }

    pub(super) fn lane_drag(&mut self, day: Date, cx: &mut Context<Self>) {
        if let Some(CreateDrag::AllDay { current, .. }) = &mut self.create_drag
            && *current != day
        {
            *current = day;
            cx.notify();
        }
    }

    /// The mouse was let go: the pressed slot (or the dragged range)
    /// becomes a draft to name.
    pub(super) fn create_release(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.create_drag.take() else {
            return;
        };
        if let Some(time) = drag.time(&self.zone) {
            self.open_draft(time, window, cx);
        }
        cx.notify();
    }

    /// The all-day drafts (being dragged, named or sent) that cover `day`,
    /// drawn below the lane's bars.
    pub(super) fn lane_ghosts_on(&self, day: Date, cx: &App) -> Vec<LaneGhost> {
        let covers = |t: &DraftTime| matches!(t, DraftTime::AllDay { start, end } if *start <= day && day < *end);
        let mut out: Vec<LaneGhost> = self
            .pending
            .iter()
            .filter(|p| covers(&p.time))
            .map(|p| LaneGhost {
                calendar: p.calendar,
                title: p.title.clone(),
                draft: false,
            })
            .collect();
        if let Some(calendar) = self.default_calendar()
            && self
                .create_drag
                .as_ref()
                .and_then(|d| d.time(&self.zone))
                .is_some_and(|t| covers(&t))
        {
            out.push(LaneGhost {
                calendar,
                title: String::new(),
                draft: true,
            });
        }
        if let Some(d) = &self.draft
            && covers(&d.time)
        {
            out.push(LaneGhost {
                calendar: d.calendar,
                title: d.input.read(cx).value().to_string(),
                draft: true,
            });
        }
        out
    }

    /// The draft and the pending events to draw faded in `day`'s column:
    /// `(start minute, end minute, title, calendar, is the draft)`.
    pub(super) fn ghosts_on(&self, day: Date, cx: &App) -> Vec<Ghost> {
        let mut ghosts: Vec<Ghost> = self
            .pending
            .iter()
            .filter_map(|p| {
                minutes_on(&p.time, day, &self.zone).map(|(start, end)| Ghost {
                    start,
                    end,
                    title: p.title.clone(),
                    calendar: p.calendar,
                    draft: false,
                })
            })
            .collect();
        let calendar = self.default_calendar();
        if let Some(time) = self.create_drag.as_ref().and_then(|d| d.time(&self.zone))
            && let Some(calendar) = calendar
            && let Some((start, end)) = minutes_on(&time, day, &self.zone)
        {
            ghosts.push(Ghost {
                start,
                end,
                title: String::new(),
                calendar,
                draft: true,
            });
        }
        if let Some(d) = &self.draft
            && let Some((start, end)) = minutes_on(&d.time, day, &self.zone)
        {
            ghosts.push(Ghost {
                start,
                end,
                title: d.input.read(cx).value().to_string(),
                calendar: d.calendar,
                draft: true,
            });
        }
        ghosts
    }
}

/// A press-and-drag on the grid that will become a draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateDrag {
    Timed {
        anchor: (Date, i64),
        current: (Date, i64),
    },
    AllDay {
        anchor: Date,
        current: Date,
    },
}

impl CreateDrag {
    /// The event it makes now: a click is [`create::at_click`], a drag
    /// the range it covers.
    pub fn time(&self, zone: &jiff::tz::TimeZone) -> Option<DraftTime> {
        match *self {
            CreateDrag::Timed { anchor, current } if anchor == current => {
                create::at_click(anchor.0, anchor.1, zone)
            }
            CreateDrag::Timed { anchor, current } => create::from_drag(anchor, current, zone),
            CreateDrag::AllDay { anchor, current } => create::all_day(anchor, current),
        }
    }
}

/// A new all-day event drawn in the lane before Google has it.
pub struct LaneGhost {
    pub calendar: CalendarKey,
    pub title: String,
    pub draft: bool,
}

/// A new event drawn before Google has it.
pub struct Ghost {
    pub start: i64,
    pub end: i64,
    pub title: String,
    pub calendar: CalendarKey,
    /// Still being named (else sent, waiting for the answer).
    pub draft: bool,
}

/// A ghost block in a day column, `hour_px` per hour.
pub fn ghost_block(view: &CalendarView, g: &Ghost, hour_px: f32, p: &Palette) -> Div {
    let px_per_min = hour_px / 60.0;
    let height = ((g.end - g.start) as f32 * px_per_min).max(style::MIN_BLOCK_PX) - 2.0;
    let accent = style::color(
        view.snapshot
            .calendars
            .get(&g.calendar)
            .and_then(|c| c.color),
        p.fallback_event,
    );
    let title = if g.title.is_empty() {
        "(no title)".to_owned()
    } else {
        g.title.clone()
    };
    // Not occluding: the drag that draws it ends over it. A press on a
    // "saving…" event is turned away in `grid_press` instead.
    div()
        .absolute()
        .top(px(g.start as f32 * px_per_min + 1.0))
        .left_0()
        .right(px(2.0))
        .h(px(height))
        .px_1()
        .overflow_hidden()
        .rounded(px(4.0))
        .border_1()
        .border_color(accent)
        .bg(style::block_fill(accent))
        .opacity(if g.draft { 0.9 } else { 0.55 })
        .line_height(px(style::LINE_PX))
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .when(!g.draft, |e| {
            e.child(div().text_color(p.muted).child("saving…"))
        })
}

/// What the toolbar says about a new event Google did not confirm.
fn failed_message(title: &str, why: &str, outcome_unknown: bool) -> String {
    let what = if title.is_empty() {
        "The new event".to_owned()
    } else {
        format!("“{title}”")
    };
    if outcome_unknown {
        format!("{what} may have been created ({why}); the next sync shows it if it was")
    } else {
        format!("{what} was not created: {why}")
    }
}

/// What a draft's time reads as in the panel.
fn when_text(time: &DraftTime) -> String {
    match time {
        DraftTime::Timed { start, end } => {
            if start.date() == end.date()
                || (end.date() == start.date().tomorrow().unwrap_or(end.date())
                    && end.hour() == 0
                    && end.minute() == 0)
            {
                format!(
                    "{} {}–{}",
                    start.strftime("%a %-d %b"),
                    start.strftime("%H:%M"),
                    end.strftime("%H:%M")
                )
            } else {
                format!(
                    "{} – {}",
                    start.strftime("%a %-d %b %H:%M"),
                    end.strftime("%a %-d %b %H:%M")
                )
            }
        }
        DraftTime::AllDay { start, end } => {
            let last = end.yesterday().unwrap_or(*end);
            if last == *start {
                format!("{} · all day", start.strftime("%a %-d %b"))
            } else {
                format!(
                    "{} – {} · all day",
                    start.strftime("%a %-d %b"),
                    last.strftime("%a %-d %b")
                )
            }
        }
    }
}

/// The draft's panel, while one is open.
pub fn panel(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let draft = view.draft.as_ref()?;
    let p = palette();
    let row = view.snapshot.rows.iter().find(|r| r.key == draft.calendar);
    let calendar = row.map_or_else(String::new, |r| format!("{} · {}", r.name, r.account));
    let color = style::color(row.and_then(|r| r.color), p.fallback_event);
    let input = draft.input.clone();
    // The zone the times are in, when it is not the system's (travel, or
    // another primary zone), so 09:00 is not misread.
    let zone_text = match (view.zone.iana_name(), view.system_zone.iana_name()) {
        (Some(zone), system)
            if Some(zone) != system && matches!(draft.time, DraftTime::Timed { .. }) =>
        {
            zone.replace('_', " ")
        }
        _ => String::new(),
    };
    Some(
        div()
            .key_context(NEW_EVENT_CONTEXT)
            .absolute()
            .inset_0()
            .pt(px(style::TOOLBAR_PX + 8.0))
            .flex()
            .justify_center()
            .items_start()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, window, cx| input.update(cx, |s, cx| s.focus(window, cx))),
            )
            .child(
                widgets::panel(&p)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("New event"))
                    .child(Input::new(&draft.input))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(12.0))
                            .child(div().size(px(10.0)).rounded(px(2.0)).bg(color))
                            .child(calendar)
                            .child(div().flex_1())
                            .child(div().text_color(p.muted).child(zone_text))
                            .child(div().text_color(p.muted).child(when_text(&draft.time))),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted)
                            .child("Alt+↑/↓ move · Ctrl+↑/↓ length · Alt/Ctrl+PgUp/PgDn by a day · Alt+A all day"),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_1()
                            .child(widgets::button(
                                "draft-save",
                                "Create",
                                "Enter",
                                &p,
                                cx,
                                |v, w, cx| v.submit_draft(w, cx),
                            ))
                            .child(widgets::button(
                                "draft-cancel",
                                "Cancel",
                                "Esc",
                                &p,
                                cx,
                                |v, w, cx| v.cancel_draft(w, cx),
                            )),
                    ),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;
    use jiff::tz::TimeZone;

    use super::*;

    #[::core::prelude::v1::test]
    fn a_failure_says_whether_the_event_may_exist() {
        assert_eq!(
            failed_message("Lunch", "Google refused", false),
            "“Lunch” was not created: Google refused"
        );
        assert!(
            failed_message("", "no answer", true)
                .starts_with("The new event may have been created")
        );
    }

    #[::core::prelude::v1::test]
    fn a_drafts_time_reads_plainly() {
        let z = TimeZone::get("Europe/Prague").unwrap();
        let t = create::at_click(date(2026, 11, 17), 9 * 60, &z).unwrap();
        assert_eq!(when_text(&t), "Tue 17 Nov 09:00–09:30");
        let t = create::at_click(date(2026, 11, 17), 23 * 60 + 30, &z).unwrap();
        assert_eq!(when_text(&t), "Tue 17 Nov 23:30–00:00");
        let t = create::all_day(date(2026, 12, 24), date(2026, 12, 26)).unwrap();
        assert_eq!(when_text(&t), "Thu 24 Dec – Sat 26 Dec · all day");
    }
}
