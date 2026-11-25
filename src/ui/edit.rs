//! Changing events that exist, from the grid: moving and resizing them
//! (drag, `Alt+arrows`), deleting them (`Delete`), and taking a change
//! back (`Ctrl+Z`). What goes to Google is `calzero::view::edit`; this
//! maps it to writes through the poller and shows each change at once.
//!
//! A change is drawn as it will be from the moment it is made (an
//! overlay over the loaded events, [`CalendarView::shown_items`]) until a
//! load after Google's answer has it; a refused one disappears and the
//! toolbar says why, a conflict included (the event was changed
//! elsewhere: it shows as it is now). A delete waits [`UNDO_WINDOW`]
//! before it is sent, so `Ctrl+Z` takes it back without Google; other
//! changes are taken back by sending the old values.
//!
//! A change to an occurrence of a series, or to an event with guests,
//! asks first (see `ask.rs`): which instances, and whether to tell the
//! guests. With `Ctrl` held the change goes at once to this instance
//! only, and nobody is e-mailed.

use std::time::Duration;

use calzero::event::EventTime;
use calzero::google::write::SendUpdates;
use calzero::store::CalendarKey;
use calzero::sync::poller::{Write, WriteOp};
use calzero::sync::{self};
use calzero::view::edit::{self, Target};
use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use gpui_kit::*;
use jiff::SignedDuration;
use serde_json::Value;

use super::calendar::CalendarView;
use super::data::Command;

/// How long a delete waits for `Ctrl+Z` before it is sent.
pub const UNDO_WINDOW: Duration = Duration::from_secs(6);

/// A change sent to Google and drawn before a load has it.
#[derive(Debug, Clone)]
pub struct Change {
    pub request: u64,
    /// The occurrence as shown (the write may go to another copy).
    pub key: EventKey,
    pub to: Shown,
    pub title: String,
    /// Google has it: it goes when the load with this number has it.
    pub shown_by_load: Option<u64>,
}

/// How a changed occurrence is drawn until a load has the change.
#[derive(Debug, Clone, PartialEq)]
pub enum Shown {
    Time(EventTime),
    Removed,
    /// Its title or colour changed (`None`: as it was); other fields do
    /// not show on the grid.
    Fields {
        summary: Option<String>,
        color_id: Option<Option<String>>,
    },
}

/// A change from the event panel to fields other than the time.
#[derive(Debug, Clone)]
pub struct FieldEdit {
    /// What Google gets.
    pub changes: Value,
    /// What takes it back: the same fields as they were.
    pub undo: Value,
    pub shown: Shown,
    /// The series' rule (`recurrence`): it belongs to the whole series,
    /// so an occurrence's change goes to its master.
    pub series_rule: bool,
    /// Guests come or go: whether they are e-mailed is always asked.
    pub asks_notify: bool,
    /// What the question says it does beyond the title ("Invite …").
    pub detail: Option<String>,
    /// A change of the call: worked out again on the fields it goes to (a
    /// series' own).
    pub call: Option<calzero::view::calls::Intent>,
}

/// One write, prepared: to take a change back (`Ctrl+Z`), or a delete
/// waiting out its undo window.
#[derive(Debug, Clone)]
pub struct Planned {
    pub key: EventKey,
    pub cal: CalendarKey,
    pub event_id: String,
    pub op: WriteOp,
    pub shown: Shown,
    pub title: String,
}

/// What one `Ctrl+Z` sends back.
#[derive(Debug, Clone)]
pub struct UndoStep {
    pub writes: Vec<Planned>,
    /// The writes the step takes back; when one of them fails, there is
    /// nothing to take back and the step goes.
    pub requests: Vec<u64>,
    /// Whom the change told: when guests were e-mailed, taking it back
    /// asks again.
    pub send: SendUpdates,
}

/// Deletes waiting out [`UNDO_WINDOW`].
pub struct Deleting {
    pub id: u64,
    pub writes: Vec<Planned>,
    pub send: SendUpdates,
    pub _timer: Task<()>,
}

impl CalendarView {
    /// The account's calendar `cal`, as the sidebar lists it.
    pub(super) fn row(&self, cal: CalendarKey) -> Option<&super::data::CalendarRow> {
        self.snapshot.rows.iter().find(|r| r.key == cal)
    }

    /// The occurrence shown for `key`.
    pub(super) fn shown(&self, key: &EventKey) -> Option<Occurrence> {
        self.shown_items().iter().find(|o| key.is(o)).cloned()
    }

    /// The copies changes of `keys` go to, with their titles; a refused
    /// one is left out and the toolbar says why.
    pub(super) fn targets(&mut self, keys: &[EventKey]) -> Vec<(EventKey, Occurrence, Target)> {
        let mut out = Vec::new();
        let mut refused = None;
        for key in keys {
            let Some(o) = self.shown(key) else {
                continue;
            };
            let writable = |cal: CalendarKey| self.row(cal).is_some_and(|r| r.can_write);
            match edit::target(&o, writable) {
                Ok(t) => out.push((key.clone(), o, t)),
                Err(why) => refused = Some((title_of(&o), why)),
            }
        }
        match refused {
            Some((title, why)) => {
                self.status.write_errors.insert(
                    "event",
                    format!("{title} cannot be changed: {}", why.message()),
                );
            }
            None => {
                self.status.write_errors.remove("event");
            }
        }
        out
    }

    /// Sends one write for the occurrence `key` and draws `shown` for it
    /// at once; `false` when nothing was sent (the toolbar says why).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_change(
        &mut self,
        key: EventKey,
        cal: CalendarKey,
        event_id: String,
        op: WriteOp,
        send: SendUpdates,
        shown: Shown,
        title: String,
        cx: &mut Context<Self>,
    ) -> bool {
        // The time the user saw it at, for an instance with no version
        // of its own (`WriteOp`'s etag `None`).
        let seen = (event_id == key.id)
            .then(|| {
                self.snapshot
                    .occurrences
                    .items
                    .iter()
                    .find(|o| key.is(o))
                    .map(|o| o.time.clone())
            })
            .flatten();
        let series = (event_id == key.id)
            .then(|| {
                let all = &self.snapshot.occurrences.items;
                all.iter().find(|o| key.is(o))?.master_id.clone()
            })
            .flatten();
        let at = (seen, series, false);
        self.send_change_seen(key, cal, event_id, op, send, shown, title, at, cx)
    }

    /// [`Self::send_change`] of an event last seen at `seen`, which may be
    /// on days that are not loaded; `series` and
    /// `answer` as in [`Write`].
    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_change_seen(
        &mut self,
        key: EventKey,
        cal: CalendarKey,
        event_id: String,
        op: WriteOp,
        send: SendUpdates,
        shown: Shown,
        title: String,
        (seen, series, answer): (Option<EventTime>, Option<String>, bool),
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((account, calendar_id)) = self
            .row(cal)
            .map(|r| (r.account.clone(), r.calendar_id.clone()))
        else {
            self.status.write_errors.insert(
                "event",
                format!("{title}: its calendar is gone; nothing was changed"),
            );
            return false;
        };
        self.next_request += 1;
        let request = self.next_request;
        let write = Write {
            request,
            account,
            calendar: cal,
            calendar_id,
            event_id,
            op,
            send,
            seen,
            series,
            answer,
        };
        let sent = self
            .commands
            .as_ref()
            .is_some_and(|c| c.try_send(Command::Write(Box::new(write))).is_ok());
        if !sent {
            self.status.write_errors.insert(
                "event",
                "the sync is not running; nothing was changed".into(),
            );
            return false;
        }
        self.changes.push(Change {
            request,
            key,
            to: shown,
            title,
            shown_by_load: None,
        });
        cx.notify();
        true
    }

    /// Google answered a change: a load shows it, or it is taken off and
    /// the toolbar says why. `false` when `request` is not a change.
    pub(super) fn change_written(
        &mut self,
        request: u64,
        result: &Result<(), sync::Error>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(at) = self.changes.iter().position(|c| c.request == request) else {
            return false;
        };
        let key = self.changes[at].key.clone();
        match result {
            Ok(()) => self.changes[at].shown_by_load = Some(self.load_seq + 1),
            Err(e) => {
                self.forget_undo(request);
                let change = self.changes.remove(at);
                self.status
                    .write_errors
                    .insert("event", change_failed(&change, e));
            }
        }
        self.panel_reread(&key, cx);
        self.reload(cx);
        cx.notify();
        true
    }

    /// Moves or resizes occurrences to the times in `moves`, from a drag
    /// or a key. Asks first when a change needs it (see `ask.rs`), unless
    /// `instant`: then this instance only, nobody told.
    pub(super) fn change_times(
        &mut self,
        moves: Vec<(EventKey, EventTime)>,
        instant: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys: Vec<EventKey> = moves.iter().map(|(k, _)| k.clone()).collect();
        let plan: Vec<(EventKey, Occurrence, Target, EventTime)> = self
            .targets(&keys)
            .into_iter()
            .filter_map(|(key, o, t)| {
                let to = moves.iter().find(|(k, _)| *k == key)?.1.clone();
                (to != o.time).then_some((key, o, t, to))
            })
            .collect();
        if plan.is_empty() {
            cx.notify();
            return;
        }
        // Ctrl means "this instance only", which a series shown by its
        // master alone does not have: it asks.
        let asks = |t: &Target| t.needs_asking() && (!instant || t.unexpanded_series);
        if plan.iter().any(|(_, _, t, _)| asks(t)) {
            self.ask_times(plan, window, cx);
            return;
        }
        self.commit_times(plan, SendUpdates::None, cx);
    }

    /// Sends the time changes of `plan` to the copies they go to, this
    /// instance only; one `Ctrl+Z` takes them all back.
    pub(super) fn commit_times(
        &mut self,
        plan: Vec<(EventKey, Occurrence, Target, EventTime)>,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        let since = self.next_request;
        let mut undo = Vec::new();
        for (key, o, t, to) in plan {
            let zone = self.row(t.cal).and_then(|r| r.time_zone.clone());
            let title = title_of(&o);
            let sent = self.send_change(
                key.clone(),
                t.cal,
                t.id.clone(),
                WriteOp::Patch {
                    etag: t.etag.clone(),
                    changes: edit::time_changes(&to, zone.as_deref()),
                },
                send,
                Shown::Time(to),
                title.clone(),
                cx,
            );
            if sent {
                undo.push(Planned {
                    key,
                    cal: t.cal,
                    event_id: t.id.clone(),
                    // Based on the version the change was made on; the
                    // poller follows it to the version the change made.
                    op: WriteOp::Patch {
                        etag: t.etag.clone(),
                        changes: edit::time_changes(&o.time, zone.as_deref()),
                    },
                    shown: Shown::Time(o.time.clone()),
                    title,
                });
            }
        }
        self.push_undo(undo, since, send);
    }

    /// Keeps `writes` for `Ctrl+Z`, for the requests sent after `since`.
    pub(super) fn push_undo(&mut self, writes: Vec<Planned>, since: u64, send: SendUpdates) {
        if writes.is_empty() {
            return;
        }
        self.undo.push(UndoStep {
            writes,
            requests: (since + 1..=self.next_request).collect(),
            send,
        });
    }

    /// The step that takes back the one write `request`, whatever else was
    /// sent since it was numbered.
    pub(super) fn push_undo_of(&mut self, writes: Vec<Planned>, request: u64, send: SendUpdates) {
        self.undo.push(UndoStep {
            writes,
            requests: std::iter::once(request).collect(),
            send,
        });
    }

    /// A write failed: the step that would take it back goes.
    pub(super) fn forget_undo(&mut self, request: u64) {
        self.undo.retain(|step| !step.requests.contains(&request));
    }

    /// A field of `key`'s event changed in the panel: it goes to the copy
    /// the change reaches everyone through, asking first where needed.
    pub(super) fn change_fields(
        &mut self,
        key: EventKey,
        edit: FieldEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((key, o, t)) = self.targets(std::slice::from_ref(&key)).into_iter().next() else {
            cx.notify();
            return;
        };
        if edit.series_rule && t.is_recurring() {
            // The rule is the series': all of it, asking only whom to tell.
            if t.edit.guests > 0 || edit.asks_notify {
                self.ask_fields(vec![(key, o, t)], edit, true, window, cx);
            } else {
                self.series_fields(
                    vec![(key, o, t)],
                    edit,
                    super::ask::Scope::All,
                    SendUpdates::None,
                    cx,
                );
            }
            return;
        }
        if t.needs_asking() || edit.asks_notify {
            self.ask_fields(vec![(key, o, t)], edit, false, window, cx);
            return;
        }
        self.commit_fields(vec![(key, o, t)], edit, SendUpdates::None, cx);
    }

    /// Sends a field change to the copies `plan` names, this instance
    /// only; `Ctrl+Z` sends the old values back.
    pub(super) fn commit_fields(
        &mut self,
        plan: Vec<(EventKey, Occurrence, Target)>,
        edit: FieldEdit,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        if edit.call == Some(calzero::view::calls::Intent::Teams) {
            self.teams_first(plan, edit, None, send, cx);
            return;
        }
        let since = self.next_request;
        let mut undo = Vec::new();
        for (key, o, t) in plan {
            let title = title_of(&o);
            let sent = self.send_change(
                key.clone(),
                t.cal,
                t.id.clone(),
                WriteOp::Patch {
                    etag: t.etag.clone(),
                    changes: edit.changes.clone(),
                },
                send,
                edit.shown.clone(),
                title.clone(),
                cx,
            );
            if sent {
                self.panel_patched(&key, &edit.changes, cx);
                undo.push(Planned {
                    key,
                    cal: t.cal,
                    event_id: t.id.clone(),
                    op: WriteOp::Patch {
                        etag: t.etag.clone(),
                        changes: edit.undo.clone(),
                    },
                    shown: Shown::Fields {
                        summary: o.summary.clone(),
                        color_id: Some(o.color_id.clone()),
                    },
                    title,
                });
            }
        }
        self.push_undo(undo, since, send);
    }

    /// `Delete`: the selected events go, after [`UNDO_WINDOW`] for
    /// `Ctrl+Z`; asks first where a delete needs it.
    pub(super) fn delete_selected(
        &mut self,
        instant: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = self.selection.keys().to_vec();
        let plan = self.targets(&keys);
        if plan.is_empty() {
            cx.notify();
            return;
        }
        let asks = |t: &Target| t.needs_asking() && (!instant || t.unexpanded_series);
        if plan.iter().any(|(_, _, t)| asks(t)) {
            self.ask_delete(plan, window, cx);
            return;
        }
        self.delete_later(plan, SendUpdates::None, cx);
    }

    /// Hides the events of `plan` now and deletes them at Google after
    /// [`UNDO_WINDOW`] unless `Ctrl+Z` comes first.
    pub(super) fn delete_later(
        &mut self,
        plan: Vec<(EventKey, Occurrence, Target)>,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        let writes = plan
            .into_iter()
            .map(|(key, o, t)| Planned {
                key,
                cal: t.cal,
                event_id: t.id.clone(),
                op: WriteOp::Delete {
                    etag: t.etag.clone(),
                    gone: edit::gone(&t),
                },
                shown: Shown::Removed,
                title: title_of(&o),
            })
            .collect();
        self.hold_deletes(writes, send, cx);
    }

    /// Hides what `writes` delete now and sends them after
    /// [`UNDO_WINDOW`] unless `Ctrl+Z` comes first.
    pub(super) fn hold_deletes(
        &mut self,
        writes: Vec<Planned>,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        if writes.is_empty() {
            return;
        }
        self.next_delete += 1;
        let id = self.next_delete;
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_WINDOW).await;
            let _ = this.update(cx, |v, cx| v.delete_now(id, cx));
        });
        for w in &writes {
            self.selection.toggle_off(&w.key);
        }
        let mut titles: Vec<&str> = writes
            .iter()
            .filter(|w| w.shown == Shown::Removed)
            .map(|w| w.title.as_str())
            .collect();
        titles.dedup();
        self.status.notice = Some(match titles.as_slice() {
            [one] => format!("Deleted {one} · Ctrl+Z undoes"),
            many => format!("Deleted {} events · Ctrl+Z undoes", many.len()),
        });
        self.deleting.push(Deleting {
            id,
            writes,
            send,
            _timer: timer,
        });
        cx.notify();
    }

    /// The undo window of delete `id` is over: it goes to Google.
    fn delete_now(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(at) = self.deleting.iter().position(|d| d.id == id) else {
            return;
        };
        let deleting = self.deleting.remove(at);
        for w in deleting.writes {
            self.send_change(
                w.key,
                w.cal,
                w.event_id,
                w.op,
                deleting.send,
                w.shown,
                w.title,
                cx,
            );
        }
        if self.deleting.is_empty() {
            self.status.notice = None;
        }
        cx.notify();
    }

    /// `Ctrl+Z`: the last delete still waiting comes back; else the last
    /// change Google has is sent back.
    pub(super) fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A question waits: it is answered first.
        if self.question_pending(cx) {
            return;
        }
        self.away_off_at = None;
        if let Some(deleting) = self.deleting.pop() {
            // Dropping its timer cancels the delete.
            let mut keys: Vec<EventKey> = deleting.writes.iter().map(|w| w.key.clone()).collect();
            keys.dedup();
            self.selection.set(keys);
            self.status.notice = None;
            cx.notify();
            return;
        }
        let Some(step) = self.undo.pop() else {
            return;
        };
        // A new event still waiting for its Teams meeting: nothing of it is
        // at Google, so it is just not created.
        if let [request] = step.requests[..]
            && self.call_off(request)
        {
            cx.notify();
            return;
        }
        if step.send == SendUpdates::None {
            self.send_back(step.writes, SendUpdates::None, cx);
        } else {
            // The guests heard of the change: whether they hear of its
            // undoing is asked again.
            self.ask_undo(step.writes, window, cx);
        }
    }

    /// Sends the writes of an undo step, telling the guests as `send`.
    pub(super) fn send_back(
        &mut self,
        writes: Vec<Planned>,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        for w in writes {
            self.send_change(w.key, w.cal, w.event_id, w.op, send, w.shown, w.title, cx);
        }
        self.status.notice = Some("Undone".into());
        cx.notify();
    }

    /// `Alt+Up`/`Alt+Down` and friends: the selected events move (or,
    /// `resize`, their end moves) by `minutes`; all-day events by whole
    /// days.
    pub(super) fn nudge(
        &mut self,
        minutes: i64,
        resize: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let by = SignedDuration::from_mins(minutes);
        // Whole days are days on the calendar.
        let wall = if minutes % (24 * 60) == 0 {
            edit::WallShift::days(minutes / (24 * 60))
        } else {
            edit::WallShift::minutes(minutes)
        };
        let min = SignedDuration::from_mins(calzero::view::create::SNAP_MINUTES);
        let moves: Vec<(EventKey, EventTime)> = self
            .selection
            .keys()
            .iter()
            .filter_map(|key| {
                let o = self.shown(key)?;
                let to = match (&o.time, resize) {
                    (EventTime::Timed { end, .. }, true) => {
                        edit::with_end(&o.time, end.checked_add(by).ok()?, min)?
                    }
                    (EventTime::AllDay { end, .. }, true) => {
                        let days = minutes / (24 * 60);
                        edit::with_last_day(
                            &o.time,
                            end.checked_add(jiff::ToSpan::days(days - 1)).ok()?,
                        )?
                    }
                    (_, false) => edit::shifted(&o.time, wall, &self.zone)?,
                };
                Some((key.clone(), to))
            })
            .collect();
        if !moves.is_empty() {
            self.change_times(moves, false, window, cx);
        }
    }
}

/// How an occurrence is named in messages: its title in quotes.
pub fn title_of(o: &Occurrence) -> String {
    match o.summary.as_deref().map(str::trim) {
        Some(t) if !t.is_empty() => format!("“{t}”"),
        _ => "an event with no title".into(),
    }
}

/// What the toolbar says about a change Google did not take.
fn change_failed(change: &Change, e: &sync::Error) -> String {
    let what = match change.to {
        Shown::Removed => "deleted",
        Shown::Time(_) | Shown::Fields { .. } => "changed",
    };
    match e {
        sync::Error::Api(calzero::google::ApiError::Conflict) => format!(
            "{} was changed elsewhere, so it was not {what}; it shows as it is now",
            change.title
        ),
        e if e.outcome_unknown() => format!(
            "{} may not have been {what} ({e}); the next sync shows how it is",
            change.title
        ),
        e => format!("{} was not {what}: {e}", change.title),
    }
}
