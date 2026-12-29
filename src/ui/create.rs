//! Creating events from the grid: `C` (or a click, a drag, a click in the
//! all-day lane) opens a draft with a title field; `Enter` sends it, `Esc`
//! drops it. The form itself is `draft.rs`; where it goes and what Google
//! gets is `calzero::view::create`.
//!
//! The write goes through the poller (`Command::Write`), which owns the
//! account's credentials and the store. From `Enter` on, the event is
//! drawn as it will be (laid out with the others, see
//! [`CalendarView::shown_items`]); when Google refuses, it disappears and
//! the toolbar says why (the visible rollback). Nobody is e-mailed
//! unless the question about the invitations says so.

use calzero::event::{EventTime, Status};
use calzero::google::write::{SendUpdates, new_event_id};
use calzero::store::CalendarKey;
use calzero::sync::poller::{Write, WriteOp};
use calzero::sync::{self};
use calzero::view::create::{
    self, Call, Candidate, DraftTime, Snap, at_key, default_calendar, minutes_on,
};
use calzero::view::occurrence::Occurrence;
use calzero::view::prefs::CallProvider;
use calzero::view::selection::EventKey;
use futures_lite::FutureExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::Date;
use std::borrow::Cow;

use super::calendar::CalendarView;
use super::data::Command;
use super::edit::{Planned, Shown};
use super::select::BoxDrag;
use super::style::{self, Palette};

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

/// A new event with guests, waiting for the answer whether to invite
/// them by e-mail.
#[derive(Clone)]
pub struct NewMeeting {
    pub calendar: CalendarKey,
    pub body: serde_json::Value,
    pub time: EventTime,
    pub title: String,
    /// It gets a Teams meeting, made just before it goes to Google.
    pub teams: bool,
    /// The call's name, for the question.
    pub call: Option<String>,
    /// The text it was read from (quick add), for when it is not created.
    pub typed: Option<String>,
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
    /// Its Teams meeting is being made; nothing went to Google yet.
    pub waits: bool,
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
            summary: match (self.waits, self.title.is_empty()) {
                (true, true) => Some(MAKING_TEAMS.into()),
                (true, false) => Some(format!("{} · {MAKING_TEAMS}", self.title)),
                (false, empty) => (!empty).then(|| self.title.clone()),
            },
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
        let guests = if self.draft.is_some() || self.asked_draft.is_some() {
            Vec::new()
        } else {
            self.side_people_to_draft(window, cx)
        };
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
        // One being filled in stays, with all that is typed in it.
        if self.draft.is_some() || self.asked_draft.is_some() {
            self.status.notice = Some("Create or drop the open new event first".into());
            self.draft_focus(super::draft::DraftField::Title, window, cx);
            return;
        }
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
        let draft = self.new_draft(time, calendar, guests, window, cx);
        self.draft = Some(draft);
        cx.notify();
    }

    /// Moves, stretches or turns the draft all-day (keys in its panel).
    /// An all-day draft moves and stretches by days: 15 minutes count as a
    /// day there, so the same keys work.
    pub(super) fn adjust_draft(
        &mut self,
        adjust: Adjust,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What was typed counts first; text that does not read stays.
        if !self.draft_commit_times(window, cx) {
            return;
        }
        let zone = self.zone.clone();
        let Some(draft) = &self.draft else {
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
            self.draft_time_set(next, window, cx);
        }
    }

    /// The draft is dropped: nothing is sent.
    pub(super) fn cancel_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_draft_overlay();
        if let Some(draft) = self.draft.take() {
            window.focus(&draft.back, cx);
            self.depart(|d| &mut d.draft, draft.leaving(), cx);
            if draft.has_content(cx) {
                self.last_draft = Some(draft);
            }
            cx.notify();
        }
    }

    /// Creates the draft: sends it to Google through the poller and shows
    /// it at once, as it will be. What does not read is said in the form,
    /// which stays; so does all of it when nothing could be sent, or when
    /// the question about invitations is dropped.
    pub(super) fn submit_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.question_pending(cx) || !self.draft_commit_times(window, cx) {
            return;
        }
        // A guest typed but not added yet is meant, when it is an address.
        let typed = self
            .draft
            .as_ref()
            .map(|d| d.guest.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        if !typed.is_empty() {
            if !calzero::people::is_email(&typed) {
                if let Some(d) = &mut self.draft {
                    d.error = Some(format!(
                        "“{typed}” is no guest yet: choose a suggestion or type an e-mail"
                    ));
                }
                cx.notify();
                return;
            }
            self.draft_add_guest(window, cx);
        }
        // So is a file pasted but not added yet.
        if !self.draft_add_link(window, cx) {
            return;
        }
        let Some(draft) = &self.draft else {
            return;
        };
        let title = draft.title(cx);
        let mut body = create::to_google(&draft.time, &title);
        let zone = self.row(draft.calendar).and_then(|r| r.time_zone.clone());
        if !create::with_extras(&mut body, &draft.time, &draft.extras(cx), zone.as_deref()) {
            if let Some(d) = &mut self.draft {
                d.error = Some("the reminders do not read: try 10m, 1h email, 1d".into());
            }
            cx.notify();
            return;
        }
        let Some(draft) = self.draft.take() else {
            return;
        };
        window.focus(&draft.back, cx);
        self.people
            .search
            .take_if(|s| s.to == super::people::SearchFor::Draft);
        let sent = self.create_new(
            draft.calendar,
            body,
            event_time(&draft.time),
            title,
            &draft.guests,
            draft.call,
            None,
            window,
            cx,
        );
        if !sent {
            draft.input.update(cx, |s, cx| s.focus(window, cx));
            self.draft = Some(draft);
        } else if draft.guests.is_empty() {
            self.drop_draft_overlay();
            self.depart(|d| &mut d.draft, draft.leaving(), cx);
            self.sent_drafts.push((self.next_request, draft));
        } else {
            // Kept until the question is answered.
            self.asked_draft = Some(draft);
        }
        cx.notify();
    }

    /// The question about a new event's invitations was answered: it is
    /// created, or (`created` false) back in its form as it was.
    pub(super) fn draft_answered(
        &mut self,
        created: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.asked_draft.take() else {
            return;
        };
        if created {
            self.drop_draft_overlay();
            self.sent_drafts.push((self.next_request, draft));
        } else {
            draft.input.update(cx, |s, cx| s.focus(window, cx));
            self.draft = Some(draft);
        }
        cx.notify();
    }

    /// The call a new event on `calendar` gets: as `chosen` (Google Meet
    /// only where the calendar allows one); else, with guests, the one the
    /// calendar prefers, if none was typed (`has_call`) and the settings
    /// want one: on every calendar, on work (Workspace)
    /// accounts only, or never.
    pub(super) fn call_for(
        &self,
        calendar: CalendarKey,
        chosen: Option<Call>,
        guests: bool,
        has_call: bool,
    ) -> Call {
        let row = self.row(calendar);
        let call = chosen.unwrap_or_else(|| {
            let auto = guests
                && !has_call
                && row.is_some_and(|r| {
                    let known = self.status.account_clients.get(&r.account);
                    let work = calzero::auth::AccountClient::is_work(&r.account, known);
                    self.prefs.auto_meet.adds(work)
                });
            if !auto {
                return Call::None;
            }
            match Call::from(self.preferred_call(calendar)) {
                // Nobody chose Teams here: without an account to make the
                // meeting, the event still gets a call and is not refused.
                Call::Teams if self.microsoft.is_none() => Call::Meet,
                call => call,
            }
        });
        if call == Call::Meet && !row.is_some_and(|r| r.allows_meet) {
            return Call::None;
        }
        call
    }

    /// Whether a call to join is in one of `texts` (a location, a
    /// description).
    pub(super) fn call_typed(&self, texts: &[&str]) -> bool {
        texts.iter().any(|t| {
            calzero::view::panel::call_link(t).is_some()
                || calzero::view::calls::custom_in(t, &self.calls.links).is_some()
        })
    }

    /// A new event `body` on `calendar`: at once when it has no guests
    /// (`Ctrl+Z` deletes it again); with guests, they and a call (see
    /// [`Self::call_for`]) go into it, and creating it asks whether to
    /// e-mail the invitations. `call` is the user's choice of a call, if
    /// they made one. `false`: nothing was sent or asked.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_new(
        &mut self,
        calendar: CalendarKey,
        mut body: serde_json::Value,
        time: EventTime,
        title: String,
        guests: &[calzero::people::Found],
        call: Option<Call>,
        typed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = |name: &str| body[name].as_str().unwrap_or_default();
        let has_call = self.call_typed(&[text("location"), text("description")]);
        let call = self.call_for(calendar, call, !guests.is_empty(), has_call);
        // Said before any question is asked.
        let link = match call {
            Call::Link(id) => match self.calls.link(id) {
                Some(l) => Some(l.url.clone()),
                None => {
                    self.status
                        .write_errors
                        .insert("event", "that call link was removed".into());
                    cx.notify();
                    return false;
                }
            },
            _ => None,
        };
        if call == Call::Teams && self.microsoft.is_none() {
            self.status.write_errors.insert("event", NO_TEAMS.into());
            cx.notify();
            return false;
        }
        let request = new_event_id().ok().filter(|_| call == Call::Meet);
        let call_name = match call {
            Call::None => None,
            Call::Meet => request
                .is_some()
                .then(|| self.calls.name(CallProvider::Meet)),
            Call::Teams => Some(self.calls.name(CallProvider::Teams)),
            Call::Link(id) => Some(self.calls.name(CallProvider::Link(id))),
        };
        if !guests.is_empty() {
            let organizer = self
                .row(calendar)
                .map(|r| r.calendar_id.clone())
                .unwrap_or_default();
            let names: Vec<(String, Option<String>)> = guests
                .iter()
                .map(|g| (g.email.clone(), g.name.clone()))
                .collect();
            create::with_guests(&mut body, &organizer, &names, None);
        }
        if let Some(id) = request {
            body["conferenceData"] =
                calzero::view::panel::meet_added(&id)["conferenceData"].clone();
        }
        if let Some(url) = link {
            create::with_call_link(&mut body, &url);
        }
        let meeting = NewMeeting {
            calendar,
            body,
            time,
            title,
            teams: call == Call::Teams,
            call: call_name,
            typed,
        };
        if guests.is_empty() {
            self.insert_meeting(meeting, SendUpdates::None, cx)
        } else {
            self.ask_invite(meeting, window, cx)
        }
    }

    /// The meeting Meet with made, once the invitations were asked
    /// about; `Ctrl+Z` deletes it again (telling the guests the same way).
    pub(super) fn insert_meeting(
        &mut self,
        mut m: NewMeeting,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) -> bool {
        let typed = m.typed.take();
        let alone = m.body.get("attendees").is_none() && m.body.get("recurrence").is_none();
        let (calendar, title, time) = (m.calendar, m.title.clone(), m.time.clone());
        let sent = self.insert_now(m, send, cx);
        if sent
            && alone
            && let Some(id) = self.pending.last().map(|p| p.event_id.clone())
        {
            self.offer_away(EventKey { cal: calendar, id }, &title, &time, cx);
        }
        match typed {
            Some(text) if sent => self.sent_quick.push((self.next_request, text)),
            Some(text) => self.last_quick = Some(text),
            None => {}
        }
        sent
    }

    /// Inserts `body`, which `Ctrl+Z` takes back; `false` when it could not
    /// be sent (the toolbar says why).
    pub(super) fn insert_undoable(
        &mut self,
        calendar: CalendarKey,
        body: serde_json::Value,
        time: EventTime,
        title: String,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) -> bool {
        let since = self.next_request;
        let shown = format!("“{title}”");
        let Some(id) = self.send_insert(calendar, body, time, title, send, cx) else {
            return false;
        };
        self.push_undo(vec![deleting_again(calendar, id, shown)], since, send);
        true
    }

    fn insert_now(&mut self, m: NewMeeting, send: SendUpdates, cx: &mut Context<Self>) -> bool {
        if m.teams {
            return self.insert_with_teams(m, send, cx);
        }
        let since = self.next_request;
        let shown = m.shown_title();
        let Some(id) = self.send_insert(m.calendar, m.body, m.time, m.title, send, cx) else {
            return false;
        };
        self.push_undo(vec![deleting_again(m.calendar, id, shown)], since, send);
        true
    }

    /// A new event with a Teams meeting: that is made first (through Graph,
    /// off the UI thread), so the event reaches Google with its link in it.
    /// The event is drawn at once; when no meeting comes, it is not created
    /// and its form can be brought back.
    fn insert_with_teams(
        &mut self,
        m: NewMeeting,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(account) = self.microsoft.clone() else {
            self.status.write_errors.insert("event", NO_TEAMS.into());
            cx.notify();
            return false;
        };
        let Some((start, end)) = self.call_times(&m.time) else {
            self.status
                .write_errors
                .insert("event", "this event has no time for a meeting".into());
            cx.notify();
            return false;
        };
        let shown = m.shown_title();
        let Some(write) = self.new_write(m.calendar, m.body, send, cx) else {
            return false;
        };
        self.status.write_errors.remove("event");
        self.status.notice = Some(MAKING_TEAMS.into());
        self.show_pending(&write, m.time, m.title.clone(), true);
        let undo = deleting_again(write.calendar, write.event_id.clone(), shown);
        self.push_undo_of(vec![undo], write.request, send);
        self.quit_held = false;
        let make = self.ms_ops.create_meeting(account, m.title, start, end);
        cx.spawn(async move |this, cx| {
            let timer = cx.background_executor().timer(TEAMS_TIMEOUT);
            let late = async {
                timer.await;
                Err("Microsoft did not answer in a minute".to_owned())
            };
            let made = cx.background_executor().spawn(make).or(late);
            let result = made.await;
            let _ = this.update(cx, |v, cx| v.new_teams_made(write, result, cx));
        })
        .detach();
        cx.notify();
        true
    }

    /// The Teams meeting of a new event came back (or failed).
    fn new_teams_made(
        &mut self,
        mut write: Write,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        if self.status.notice.as_deref() == Some(MAKING_TEAMS) {
            self.status.notice = None;
        }
        let request = write.request;
        // Called off, or the sync stopped meanwhile: given up then.
        let Some(at) = self.pending.iter().position(|p| p.request == request) else {
            cx.notify();
            return;
        };
        let join = match result {
            Ok(join) => join,
            Err(e) => {
                self.insert_failed(request, &format!("no Teams meeting: {e}"), false);
                cx.notify();
                return;
            }
        };
        if let WriteOp::Insert { body } = &mut write.op {
            create::with_call_link(body, &join);
        }
        self.pending[at].waits = false;
        // The account may have signed out meanwhile. (The meeting made is
        // then nobody's: it invites and tells no one.)
        if self.row(write.calendar).is_none() {
            self.insert_failed(request, "its calendar is gone", false);
        } else if !self.send_write(write) {
            self.insert_failed(request, "the sync is not running", false);
        }
        cx.notify();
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
        let write = self.new_write(calendar, body, send, cx)?;
        let id = write.event_id.clone();
        if !self.send_write(write.clone()) {
            self.status.write_errors.insert(
                "event",
                "the sync is not running; nothing was created".into(),
            );
            cx.notify();
            return None;
        }
        self.show_pending(&write, time, title, false);
        cx.notify();
        Some(id)
    }

    /// The insert of `body` into `calendar`, numbered and under a new id;
    /// `None` when there can be none (the toolbar says why).
    fn new_write(
        &mut self,
        calendar: CalendarKey,
        body: serde_json::Value,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) -> Option<Write> {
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
        Some(Write {
            request: self.next_request,
            account: row.account.clone(),
            calendar: row.key,
            calendar_id: row.calendar_id.clone(),
            event_id,
            op: WriteOp::Insert { body },
            send,
            seen: None,
            series: None,
            answer: false,
        })
    }

    /// Hands `write` to the poller; `false` when none runs.
    fn send_write(&self, write: Write) -> bool {
        self.commands
            .as_ref()
            .is_some_and(|c| c.try_send(Command::Write(Box::new(write))).is_ok())
    }

    /// The new event is drawn from now on.
    fn show_pending(&mut self, write: &Write, time: EventTime, title: String, waits: bool) {
        self.pending.push(Pending {
            request: write.request,
            calendar: write.calendar,
            event_id: write.event_id.clone(),
            time,
            title,
            shown_by_load: None,
            waits,
        });
    }

    /// New event `request` is not created after all, if it still waits for
    /// its Teams meeting; its form can be brought back.
    pub(super) fn call_off(&mut self, request: u64) -> bool {
        let waiting = |p: &Pending| p.waits && p.request == request;
        let Some(at) = self.pending.iter().position(waiting) else {
            return false;
        };
        self.pending.remove(at);
        let back = self.keep_unsent(request).unwrap_or_default();
        self.status.notice = Some(format!("Not created{back}"));
        true
    }

    /// `Ctrl+Q`.
    pub(super) fn quit(&mut self, cx: &mut Context<Self>) {
        if self.may_quit("Ctrl+Q", cx) {
            cx.quit();
        }
    }

    /// Whether calzero ends now, asked to by `how` (`Ctrl+Q`, or its window
    /// closed): a new event waiting for its Teams meeting would be lost, so
    /// the first time only says so.
    pub(super) fn may_quit(&mut self, how: &str, cx: &mut Context<Self>) -> bool {
        if let Some(waits) = self.quit_waits()
            && !std::mem::replace(&mut self.quit_held, true)
        {
            self.status.notice = Some(format!("{waits}; {how} again quits without it"));
            cx.notify();
            return false;
        }
        true
    }

    /// What quitting now would leave undone or half done (an update's
    /// restart waits for it too); `None` when nothing.
    pub(super) fn quit_waits(&self) -> Option<&'static str> {
        if matches!(self.updates.state, super::update::State::Installing(_)) {
            // Cut off between its renames, it could leave no calzero.
            return Some("An update is being installed");
        }
        let teams = self.pending.iter().any(|p| p.waits);
        match (self.away_waits(), teams) {
            (false, false) => None,
            (false, true) => Some("A new event waits for its Teams meeting"),
            (true, false) => Some("Meetings are still being declined for your out of office"),
            (true, true) => Some(
                "A new event waits for its Teams meeting, and meetings are still being declined",
            ),
        }
    }

    /// New event `request` was not created: it goes from the grid, the
    /// toolbar says why, and all that was filled in comes back when the
    /// user says so; nothing is sent again by itself.
    fn insert_failed(&mut self, request: u64, why: &str, outcome_unknown: bool) {
        let Some(at) = self.pending.iter().position(|p| p.request == request) else {
            return;
        };
        self.forget_undo(request);
        let pending = self.pending.remove(at);
        let mut message = failed_message(&pending.title, why, outcome_unknown);
        // One that may exist is not put under Enter again.
        if outcome_unknown {
            self.sent_quick.retain(|(r, _)| *r != request);
        }
        if let Some(back) = self.keep_unsent(request) {
            message.push_str(back);
        }
        self.status.write_errors.insert("event", message);
    }

    /// Keeps what was filled in for new event `request`; how to get it back.
    fn keep_unsent(&mut self, request: u64) -> Option<&'static str> {
        if let Some(i) = self.sent_drafts.iter().position(|(r, _)| *r == request) {
            self.last_draft = Some(self.sent_drafts.remove(i).1);
            return Some(" · C, Alt+L brings it back");
        }
        let i = self.sent_quick.iter().position(|(r, _)| *r == request)?;
        self.last_quick = Some(self.sent_quick.remove(i).1);
        Some(" · Q, Alt+L brings it back")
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
        let before = self.status.write_errors.get("event").cloned();
        let batch = self.away_answered(request, &result, cx);
        let changed = self.change_written(request, &result, cx);
        if batch && result.is_err() {
            // Said with its batch, once; another change's error stays.
            self.status.write_errors.remove("event");
            if let Some(e) = before {
                self.status.write_errors.insert("event", e);
            }
        }
        if changed || self.list_written(request, &result, cx) {
            return;
        }
        let Some(at) = self.pending.iter().position(|p| p.request == request) else {
            return;
        };
        match result {
            Ok(()) => {
                self.status.write_errors.remove("event");
                self.sent_drafts.retain(|(r, _)| *r != request);
                self.sent_quick.retain(|(r, _)| *r != request);
                // It stays drawn until a load that started now shows it.
                self.pending[at].shown_by_load = Some(self.load_seq + 1);
                self.away_written(request, Ok(()), cx);
            }
            Err(e) => {
                self.insert_failed(request, &e.to_string(), e.outcome_unknown());
                self.away_written(request, Err(e.outcome_unknown()), cx);
            }
        }
        self.reload(cx);
        cx.notify();
    }

    /// The poller stopped: what was still on its way may or may not have
    /// reached Google, and nothing will answer for it now.
    pub(super) fn writes_orphaned(&mut self, cx: &mut Context<Self>) {
        // Those waiting for a Teams meeting never went out, for certain.
        let unsent: Vec<u64> = self
            .pending
            .iter()
            .filter(|p| p.waits)
            .map(|p| p.request)
            .collect();
        for request in &unsent {
            self.insert_failed(*request, "the sync stopped", false);
        }
        let waiting: Vec<Pending> = self
            .pending
            .drain(..)
            .filter(|p| p.shown_by_load.is_none())
            .collect();
        self.sent_quick.clear();
        self.away_orphaned(cx);
        let sent = self.sent_drafts.drain(..).next_back();
        // The one that is certainly lost is the one kept.
        if let Some((_, draft)) = sent.filter(|_| unsent.is_empty()) {
            self.last_draft = Some(draft);
        }
        if let Some(p) = waiting.last().filter(|_| unsent.is_empty()) {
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

    /// The mouse moved with the left button held: what it drags follows.
    pub(super) fn drag_to(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.event_drag.is_some() {
            self.event_drag_to(e, cx);
        } else if self.box_drag.is_some()
            || matches!(self.create_drag, Some(CreateDrag::Timed { .. }))
        {
            self.grid_drag(e, cx);
        }
    }

    /// The hours moved under a mouse held still: what it drags goes where
    /// the mouse now is.
    pub(super) fn drag_in_place(&mut self, window: &Window, cx: &mut Context<Self>) {
        let still = MouseMoveEvent {
            position: window.mouse_position(),
            pressed_button: Some(MouseButton::Left),
            modifiers: window.modifiers(),
        };
        self.drag_to(&still, cx);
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
                title: d.title(cx),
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
                title: d.title(cx),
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
        .rounded(px(style::RADIUS_PX))
        .border_1()
        .border_color(accent)
        .bg(accent)
        .text_color(style::ink(accent))
        .opacity(0.9)
        .line_height(px(style::LINE_PX))
        .when(!two_lines, |e| e.flex().gap_1())
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .child(div().opacity(0.75).child(g.when.clone()))
}

/// Teams was asked for with no Microsoft account connected.
pub(super) const NO_TEAMS: &str =
    "connect a Microsoft account in Settings › Conferencing to add Teams";

const MAKING_TEAMS: &str = "Creating the Teams meeting…";

/// How long a new event waits for its Teams meeting.
const TEAMS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// The undoing of new event `id`.
fn deleting_again(cal: CalendarKey, id: String, title: String) -> Planned {
    Planned {
        key: EventKey {
            cal,
            id: id.clone(),
        },
        cal,
        event_id: id.clone(),
        op: WriteOp::Delete {
            etag: None,
            gone: serde_json::json!({"id": id, "status": "cancelled"}),
        },
        shown: Shown::Removed,
        title,
    }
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

#[cfg(test)]
mod tests {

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
}
