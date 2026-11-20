//! Creating events from the grid: `C` (or a click, a drag, a click in the
//! all-day lane) opens a draft with a title field; `Enter` sends it, `Esc`
//! drops it. Where it goes and what Google gets is `calzero::view::create`.
//!
//! The write goes through the poller (`Command::Write`), which owns the
//! account's credentials and the store. From `Enter` on, the event is
//! drawn as it will be (laid out with the others, see
//! [`CalendarView::shown_items`]); when Google refuses, it disappears and
//! the toolbar says why (the visible rollback). Nobody is e-mailed: a new event
//! has no guests yet, and the insert says `sendUpdates=none`.

use calzero::event::{EventTime, Status};
use calzero::google::write::{SendUpdates, new_event_id};
use calzero::store::CalendarKey;
use calzero::sync::poller::{Write, WriteOp};
use calzero::sync::{self};
use calzero::view::create::{
    self, Candidate, DraftTime, Snap, at_key, default_calendar, minutes_on,
};
use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::Date;
use std::borrow::Cow;

use super::NEW_EVENT_CONTEXT;
use super::calendar::CalendarView;
use super::data::Command;
use super::edit::{Planned, Shown};
use super::select::BoxDrag;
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
    /// Guests it is made with (Meet with); with them comes a Google Meet
    /// call, and creating it asks whether to e-mail invitations.
    pub guests: Vec<calzero::people::Found>,
    /// Where the keyboard returns when it closes.
    back: FocusHandle,
    _subscription: Subscription,
}

impl super::motion::Leave for Draft {
    fn leave(&mut self) {
        self._subscription = Subscription::new(|| {});
    }
}

/// A new event with guests, waiting for the answer whether to invite
/// them by e-mail.
#[derive(Clone)]
pub struct NewMeeting {
    pub calendar: CalendarKey,
    pub body: serde_json::Value,
    pub time: EventTime,
    pub title: String,
}

impl NewMeeting {
    pub fn shown_title(&self) -> String {
        if self.title.is_empty() {
            "the new event".into()
        } else {
            format!("“{}”", self.title)
        }
    }
}

/// A new event sent to Google, not answered yet.
#[derive(Debug, Clone)]
pub struct Pending {
    pub request: u64,
    pub calendar: CalendarKey,
    /// The id it was sent under, so a load that has it hides this one.
    pub event_id: String,
    pub time: EventTime,
    pub title: String,
    /// Google has it: it goes when the load with this number (started
    /// after the answer) has the event, so it never blinks out between.
    pub shown_by_load: Option<u64>,
}

/// A draft's time as an event's.
pub fn event_time(time: &DraftTime) -> EventTime {
    match time {
        DraftTime::Timed { start, end } => EventTime::Timed {
            start: start.timestamp(),
            end: end.timestamp(),
            start_zone: start.time_zone().iana_name().map(str::to_owned),
            end_zone: end.time_zone().iana_name().map(str::to_owned),
        },
        DraftTime::AllDay { start, end } => EventTime::AllDay {
            start: *start,
            end: *end,
        },
    }
}

impl Pending {
    /// The event as it will come back from Google.
    fn occurrence(&self) -> Occurrence {
        let time = self.time.clone();
        Occurrence {
            cal: self.calendar,
            id: self.event_id.clone(),
            master_id: None,
            original_start: None,
            status: Status::Confirmed,
            summary: (!self.title.is_empty()).then(|| self.title.clone()),
            time,
            ical_uid: None,
            copies: Vec::new(),
            unexpanded_series: false,
            declined: false,
            unanswered: false,
            etag: None,
            edit: Default::default(),
            color_id: None,
        }
    }
}

impl CalendarView {
    /// The calendar a new event goes to (see
    /// [`calzero::view::create::default_calendar`]).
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
        if let Some(time) = at_key(self.now, &self.zone, today_shown, self.period.first_day())
            .map(|t| create::lasting(t, self.prefs.default_minutes))
        {
            self.open_draft(time, window, cx);
        }
    }

    /// Opens a draft for `time` on the default calendar. People picked in
    /// the side panel (Meet with, teammates) come along as its guests, as
    /// a click or drag beside their calendars means a meeting with them.
    pub(super) fn open_draft(
        &mut self,
        time: DraftTime,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let guests = self.side_people_to_draft(window, cx);
        self.open_draft_with(time, guests, window, cx);
    }

    /// Opens a draft for `time` with `guests` (Meet with).
    pub(super) fn open_draft_with(
        &mut self,
        time: DraftTime,
        guests: Vec<calzero::people::Found>,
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
        // A meeting starts late and ends early as the settings say; the
        // draft shows it so, and it can still be moved.
        let time = if guests.is_empty() {
            time
        } else {
            create::trimmed(time, self.prefs.start_late, self.prefs.end_early)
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
            guests,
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
        self.drop_draft_overlay();
        if let Some(draft) = self.draft.take() {
            window.focus(&draft.back, cx);
            self.depart(|d| &mut d.draft, draft, cx);
            cx.notify();
        }
    }

    /// `Enter` in the draft: sends it to Google through the poller and
    /// shows it at once, as it will be.
    pub(super) fn submit_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.take() else {
            return;
        };
        window.focus(&draft.back, cx);
        self.drop_draft_overlay();
        let title = draft.input.read(cx).value().trim().to_owned();
        let body = create::to_google(&draft.time, &title);
        self.create_new(
            draft.calendar,
            body,
            event_time(&draft.time),
            title,
            &draft.guests,
            window,
            cx,
        );
        self.depart(|d| &mut d.draft, draft, cx);
    }

    /// A new event `body` on `calendar`: at once when it has no guests
    /// (`Ctrl+Z` deletes it again); with guests, they and a Google Meet
    /// call (where the calendar allows one) go into it, and creating it
    /// asks whether to e-mail the invitations.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_new(
        &mut self,
        calendar: CalendarKey,
        mut body: serde_json::Value,
        time: EventTime,
        title: String,
        guests: &[calzero::people::Found],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !guests.is_empty() {
            let organizer = self
                .row(calendar)
                .map(|r| r.calendar_id.clone())
                .unwrap_or_default();
            let names: Vec<(String, Option<String>)> = guests
                .iter()
                .map(|g| (g.email.clone(), g.name.clone()))
                .collect();
            // A call where the calendar allows one and the settings want
            // one: on every calendar, on work (Workspace) accounts only, or
            // never.
            let meet = self.row(calendar).is_some_and(|r| {
                let work = calzero::auth::ClientKind::for_account(&r.account)
                    == calzero::auth::ClientKind::Acme;
                r.allows_meet && self.prefs.auto_meet.adds(work)
            });
            let request = new_event_id().ok().filter(|_| meet);
            create::with_guests(&mut body, &organizer, &names, request.as_deref());
        }
        let meeting = NewMeeting {
            calendar,
            body,
            time,
            title,
        };
        if guests.is_empty() {
            self.insert_meeting(meeting, SendUpdates::None, cx);
        } else {
            self.ask_invite(meeting, window, cx);
        }
    }

    /// The meeting Meet with made, once the invitations were asked
    /// about; `Ctrl+Z` deletes it again (telling the guests the same way).
    pub(super) fn insert_meeting(
        &mut self,
        m: NewMeeting,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        let since = self.next_request;
        let shown = m.shown_title();
        if let Some(id) = self.send_insert(m.calendar, m.body, m.time, m.title, send, cx) {
            let undo = vec![Planned {
                key: EventKey {
                    cal: m.calendar,
                    id: id.clone(),
                },
                cal: m.calendar,
                event_id: id.clone(),
                op: WriteOp::Delete {
                    etag: None,
                    gone: serde_json::json!({"id": id, "status": "cancelled"}),
                },
                shown: Shown::Removed,
                title: shown,
            }];
            self.push_undo(undo, since, send);
        }
    }

    /// Meet with's draft is gone: so are the people's lanes it kept.
    fn drop_draft_overlay(&mut self) {
        if self
            .people
            .overlay
            .as_ref()
            .is_some_and(|o| o.to == super::people::OverlayFor::Draft)
        {
            self.people.overlay = None;
        }
    }

    /// Creates the event `body` on `calendar` under a new id, drawn at
    /// `time` at once. Guests are told as `send` says (a plain new event
    /// has none, and a copy never invites anyone). The new id, or `None`
    /// when nothing was sent (the toolbar says why).
    pub(super) fn send_insert(
        &mut self,
        calendar: CalendarKey,
        body: serde_json::Value,
        time: EventTime,
        title: String,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let Some(row) = self.snapshot.rows.iter().find(|r| r.key == calendar) else {
            self.status.write_errors.insert(
                "event",
                "the new event's calendar is gone (its account signed out); nothing was created"
                    .into(),
            );
            cx.notify();
            return None;
        };
        let event_id = match new_event_id() {
            Ok(id) => id,
            Err(e) => {
                self.status
                    .write_errors
                    .insert("event", format!("cannot make an event id: {e}"));
                cx.notify();
                return None;
            }
        };
        self.next_request += 1;
        let request = self.next_request;
        let insert = Write {
            request,
            account: row.account.clone(),
            calendar: row.key,
            calendar_id: row.calendar_id.clone(),
            event_id: event_id.clone(),
            op: WriteOp::Insert { body },
            send,
            seen: None,
        };
        let sent = self
            .commands
            .as_ref()
            .is_some_and(|c| c.try_send(Command::Write(Box::new(insert))).is_ok());
        if !sent {
            self.status.write_errors.insert(
                "event",
                "the sync is not running; nothing was created".into(),
            );
            cx.notify();
            return None;
        }
        self.pending.push(Pending {
            request,
            calendar,
            event_id: event_id.clone(),
            time,
            title,
            shown_by_load: None,
        });
        cx.notify();
        Some(event_id)
    }

    /// Google answered write `request`: the event is in the store (reload
    /// shows it), or the shown one goes and the toolbar says why.
    pub(super) fn written(
        &mut self,
        request: u64,
        result: Result<(), sync::Error>,
        cx: &mut Context<Self>,
    ) {
        // An answer the bar asked for: its failure is said on the desktop.
        if self.outside_writes.remove(&request)
            && let Err(e) = &result
        {
            super::notify::tell(&format!("calzero: the answer was not sent ({e})"));
        }
        if self.change_written(request, &result, cx) || self.list_written(request, &result, cx) {
            return;
        }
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
                self.forget_undo(request);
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

    /// The exact minute under `position` in `day`'s column.
    fn minute_under(&self, day: Date, position: Point<Pixels>) -> Option<(Date, f64)> {
        let bounds = *self.column_bounds.borrow().get(&day)?;
        let y = f32::from(position.y - bounds.origin.y);
        Some((day, create::exact_minute_at(y, self.last_hour_px)))
    }

    /// A press on an empty part of `day`'s column starts a new event
    /// there (blocks, the shown events included, take their own clicks).
    pub(super) fn grid_press(
        &mut self,
        day: Date,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.draft.is_some() {
            return;
        }
        let Some(at) = self.minute_under(day, e.position) else {
            return;
        };
        // A click beside a floating event card closes it, as a click
        // outside a popover does; the next one makes an event.
        if self.panel.is_some() && !self.prefs.panel_docked && !e.modifiers.shift {
            self.close_panel(window, cx);
            window.focus(&self.grid_focus(), cx);
            return;
        }
        window.focus(&self.grid_focus(), cx);
        if e.modifiers.shift {
            // A box selecting events, not a new one.
            self.box_base = self.selection.clone();
            self.box_drag = Some(BoxDrag {
                anchor: at,
                current: at,
                adds: e.modifiers.control,
            });
            self.box_to(at, cx);
            return;
        }
        if !self.selection.is_empty() {
            // The first click on empty grid lets go of the selection.
            self.selection.clear();
        }
        self.create_drag = Some(CreateDrag::Timed {
            anchor: at,
            current: at,
            pressed_y: e.position.y,
            moved: false,
            snap: snap_of(&e.modifiers),
        });
        cx.notify();
    }

    /// The day column under `position` and the exact minute there.
    pub(super) fn minute_at_point(&self, position: Point<Pixels>) -> Option<(Date, f64)> {
        let day = self
            .column_bounds
            .borrow()
            .iter()
            .find(|(_, b)| b.origin.x <= position.x && position.x < b.origin.x + b.size.width)
            .map(|(d, _)| *d)?;
        self.minute_under(day, position)
    }

    /// The pressed mouse moved anywhere in the window (over events too):
    /// the new event or the box follows it, once it moved a few pixels
    /// (less is still a click).
    pub(super) fn grid_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(at) = self.minute_at_point(e.position) else {
            return;
        };
        if self.box_drag.is_some() {
            self.box_to(at, cx);
            return;
        }
        let new_snap = snap_of(&e.modifiers);
        if let Some(CreateDrag::Timed {
            anchor,
            current,
            pressed_y,
            moved,
            snap,
        }) = &mut self.create_drag
        {
            let before = (*current, *moved, *snap);
            *current = at;
            *snap = new_snap;
            *moved |= at.0 != anchor.0 || (e.position.y - *pressed_y).abs() >= px(CLICK_SLOP_PX);
            if before != (*current, *moved, *snap) {
                cx.notify();
            }
        }
    }

    /// A press on `day` in the all-day lane starts an all-day event.
    pub(super) fn lane_press(&mut self, day: Date, cx: &mut Context<Self>) {
        if self.draft.is_none() {
            self.selection.clear();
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
        if self.box_drag.take().is_some() {
            cx.notify();
        }
        let Some(drag) = self.create_drag.take() else {
            return;
        };
        if let Some(time) = drag.time(&self.zone, self.prefs.default_minutes) {
            self.open_draft(time, window, cx);
        }
        cx.notify();
    }

    /// The events to draw: the loaded ones as the changes on their way
    /// make them (moved, gone, or waiting out a delete's undo window),
    /// and the new ones not loaded yet, as Google will have them.
    /// Borrowed when nothing is on its way.
    pub(super) fn shown_items(&self) -> Cow<'_, [Occurrence]> {
        let loaded = &self.snapshot.occurrences.items;
        let waiting: Vec<&Pending> = self
            .pending
            .iter()
            .filter(|p| {
                !loaded
                    .iter()
                    .any(|o| o.cal == p.calendar && o.id == p.event_id)
            })
            .collect();
        if waiting.is_empty() && self.changes.is_empty() && self.deleting.is_empty() {
            return Cow::Borrowed(loaded);
        }
        let held = |o: &Occurrence| {
            self.deleting
                .iter()
                .flat_map(|d| &d.writes)
                .any(|w| w.key.is(o))
        };
        let mut items: Vec<Occurrence> = loaded
            .iter()
            .filter(|o| !held(o))
            .filter_map(|o| {
                // The latest change of it wins.
                match self
                    .changes
                    .iter()
                    .rev()
                    .find(|c| c.key.is(o))
                    .map(|c| &c.to)
                {
                    Some(Shown::Removed) => None,
                    Some(Shown::Time(t)) => Some(Occurrence {
                        time: t.clone(),
                        ..o.clone()
                    }),
                    Some(Shown::Fields { summary, color_id }) => Some(Occurrence {
                        summary: summary.clone().or_else(|| o.summary.clone()),
                        color_id: color_id.clone().unwrap_or_else(|| o.color_id.clone()),
                        ..o.clone()
                    }),
                    None => Some(o.clone()),
                }
            })
            .collect();
        items.extend(waiting.into_iter().map(Pending::occurrence));
        Cow::Owned(items)
    }

    /// [`Self::shown_items`] with a drag in progress drawn where it puts
    /// its events (an `Alt`-drag: copies there, the originals stay).
    pub(super) fn drawn_items(&self) -> Cow<'_, [Occurrence]> {
        let items = self.shown_items();
        let preview = self.drag_preview(&items);
        if preview.is_empty() {
            return items;
        }
        let copies = self.event_drag.as_ref().is_some_and(|d| d.copies);
        let mut items = items.into_owned();
        for (key, time) in preview {
            let Some(at) = items.iter().position(|o| key.is(o)) else {
                continue;
            };
            if copies {
                let mut copy = items[at].clone();
                copy.id.push_str("#copy");
                copy.time = time;
                items.push(copy);
            } else {
                items[at].time = time;
            }
        }
        Cow::Owned(items)
    }

    /// The all-day drafts (being dragged or named) that cover `day`, drawn
    /// below the lane's bars.
    pub(super) fn lane_ghosts_on(&self, day: Date, cx: &App) -> Vec<LaneGhost> {
        let covers = |t: &DraftTime| matches!(t, DraftTime::AllDay { start, end } if *start <= day && day < *end);
        let mut out = Vec::new();
        if let Some(calendar) = self.default_calendar()
            && self
                .create_drag
                .as_ref()
                .and_then(|d| d.time(&self.zone, self.prefs.default_minutes))
                .is_some_and(|t| covers(&t))
        {
            out.push(LaneGhost {
                calendar,
                title: String::new(),
            });
        }
        if let Some(d) = &self.draft
            && covers(&d.time)
        {
            out.push(LaneGhost {
                calendar: d.calendar,
                title: d.input.read(cx).value().to_string(),
            });
        }
        out
    }

    /// The draft being dragged or named, drawn in `day`'s column with its
    /// time.
    pub(super) fn ghosts_on(&self, day: Date, cx: &App) -> Vec<Ghost> {
        let mut ghosts = Vec::new();
        let calendar = self.default_calendar();
        if let Some(time) = self
            .create_drag
            .as_ref()
            .and_then(|d| d.time(&self.zone, self.prefs.default_minutes))
            && let Some(calendar) = calendar
            && let Some((start, end)) = minutes_on(&time, day, &self.zone)
        {
            ghosts.push(Ghost {
                start,
                end,
                title: String::new(),
                when: clock_range(&time, &self.zone),
                calendar,
            });
        }
        if let Some(d) = &self.draft
            && let Some((start, end)) = minutes_on(&d.time, day, &self.zone)
        {
            ghosts.push(Ghost {
                start,
                end,
                title: d.input.read(cx).value().to_string(),
                when: clock_range(&d.time, &self.zone),
                calendar: d.calendar,
            });
        }
        ghosts
    }
}

/// How far the mouse may move between press and release and still be a
/// click.
const CLICK_SLOP_PX: f32 = 4.0;

/// The snapping the held modifiers ask for (see [`Snap`]).
fn snap_of(m: &Modifiers) -> Snap {
    Snap::from_modifiers(m.alt, m.control)
}

/// A press-and-drag on the grid that will become a draft.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CreateDrag {
    Timed {
        /// The exact minute pressed and the one the mouse is at.
        anchor: (Date, f64),
        current: (Date, f64),
        pressed_y: Pixels,
        /// Past [`CLICK_SLOP_PX`]: a drag, not a click.
        moved: bool,
        snap: Snap,
    },
    AllDay {
        anchor: Date,
        current: Date,
    },
}

impl CreateDrag {
    /// The event it makes now: a click is the slot clicked
    /// ([`create::at_click_snapped`]), a drag the range it covers
    /// ([`create::drag_range`]).
    /// A click makes an event `minutes` long (the setting), unless it
    /// snaps to the hour.
    pub fn time(&self, zone: &jiff::tz::TimeZone, minutes: i64) -> Option<DraftTime> {
        match *self {
            CreateDrag::Timed {
                anchor,
                moved: false,
                snap,
                ..
            } => create::at_click_snapped(anchor.0, anchor.1, snap, zone).map(|t| {
                if snap == create::Snap::Hour {
                    t
                } else {
                    create::lasting(t, minutes)
                }
            }),
            CreateDrag::Timed {
                anchor,
                current,
                snap,
                ..
            } => create::drag_range(anchor, current, snap, zone),
            CreateDrag::AllDay { anchor, current } => create::all_day(anchor, current),
        }
    }
}

/// A new all-day event drawn in the lane while it is dragged or named.
pub struct LaneGhost {
    pub calendar: CalendarKey,
    pub title: String,
}

/// A new event drawn in a day column while it is dragged or named.
pub struct Ghost {
    pub start: i64,
    pub end: i64,
    pub title: String,
    /// Its time on the view's clock, `09:15–10:00`, so a drag shows where
    /// it ends while it moves.
    pub when: String,
    pub calendar: CalendarKey,
}

/// `HH:MM–HH:MM` of a timed draft in `zone`.
fn clock_range(time: &DraftTime, zone: &jiff::tz::TimeZone) -> String {
    match time {
        DraftTime::Timed { start, end } => format!(
            "{}–{}",
            super::style::time(&start.with_time_zone(zone.clone())),
            super::style::time(&end.with_time_zone(zone.clone()))
        ),
        DraftTime::AllDay { .. } => String::new(),
    }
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
    let two_lines = height >= 2.0 * style::LINE_PX + 2.0;
    // Not occluding: the drag that draws it ends over it.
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
        .opacity(0.9)
        .line_height(px(style::LINE_PX))
        .when(!two_lines, |e| e.flex().gap_1())
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .child(div().text_color(p.muted).child(g.when.clone()))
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
                    super::style::time(start),
                    super::style::time(end)
                )
            } else {
                format!(
                    "{} {} – {} {}",
                    start.strftime("%a %-d %b"),
                    super::style::time(start),
                    end.strftime("%a %-d %b"),
                    super::style::time(end)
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
                    .when(!draft.guests.is_empty(), |e| {
                        e.child(div().text_color(p.muted).child(format!(
                            "With {} · creating asks about invitations",
                            draft
                                .guests
                                .iter()
                                .map(|g| g.label())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )))
                    })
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
