//! The question a change asks before it goes to Google: for an occurrence
//! of a series, which instances it changes (this event, this and the
//! following ones, all of them), and for an event with guests, whether
//! they are told by e-mail. Asked every time; `Enter` takes the choice,
//! `Esc` drops the change. `T`, `F` and `A` pick the instances, `S`
//! switches the e-mail. A change made with `Ctrl` held skips the question
//! (this event, nobody told).
//!
//! The question of an answer to an invitation of a series has a note, and
//! the keyboard is in it: typing writes it, `Tab` or `↑`/`↓` switches which
//! events (`Alt+T`, `Alt+A` pick), `Enter` answers. A "no" has ready-made
//! notes too, each a tile to press ([`REASONS`]).
//!
//! "All events" moves the series' master by the same amount as the
//! instance (and gives it the instance's new length); "this and
//! following" ends the series before the instance and starts a new one
//! there with the rest (`calzero::view::edit::cut_series`). Both read the
//! master's stored version first, off the UI thread, and send `If-Match`
//! with it.

use std::time::{Duration, Instant};

use calzero::event::{EventTime, OriginalStart};
use calzero::google::write::{SendUpdates, new_event_id};
use calzero::sync::poller::WriteOp;
use calzero::view::edit::{self, CutError, Target};
use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Value, json};

use super::ASK_CONTEXT;
use super::calendar::CalendarView;
use super::edit::{FieldEdit, Planned, Shown, title_of};
use super::style::{self, palette};
use super::widgets;

/// Which instances of a series a change touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    This,
    Following,
    All,
}

/// A key pressed again this soon after it was let go was held. The gap is
/// seen when the keys are handled, so a slow frame adds to it; taking a quick
/// second press for a held key only costs another press.
const REPEAT_GAP: Duration = Duration::from_millis(60);

/// A ready-made note of a "no".
pub struct Reason {
    pub emoji: &'static str,
    /// On its tile.
    pub label: &'static str,
    /// What goes into the note.
    pub note: &'static str,
}

const fn reason(emoji: &'static str, label: &'static str, note: &'static str) -> Reason {
    Reason { emoji, label, note }
}

/// The ready-made notes of a "no", for the mouse: typing is as quick for
/// the keyboard.
pub const REASONS: [Reason; 5] = [
    reason("🌴", "Vacation", "Vacation"),
    reason("😎", "Day off", "Day off, sorry"),
    reason("👥", "Meeting", "Parallel meeting"),
    reason("🤒", "Sick", "Sick, sorry"),
    reason("🙏", "Can't", "I can't manage"),
];

/// The change waiting for the answer.
#[derive(Clone)]
pub enum Asked {
    Times(Vec<(EventKey, Occurrence, Target, EventTime)>),
    Delete(Vec<(EventKey, Occurrence, Target)>),
    /// A field from the event panel.
    Fields(Vec<(EventKey, Occurrence, Target)>, Box<FieldEdit>),
    /// Taking back a change the guests were told of.
    Undo(Vec<Planned>),
    /// A new event with guests (Meet with): whether they get invitations.
    Invite(Box<super::create::NewMeeting>),
    /// An answer to an invitation of a series: this event or all of them.
    Answer(Box<Answering>),
    /// Out of office: what it declines.
    Away(Box<super::away::Plan>),
}

/// The answer waiting for its scope.
#[derive(Clone)]
pub struct Answering {
    pub o: Occurrence,
    pub response: &'static str,
    pub note: Option<String>,
}

/// The open question.
pub struct Ask {
    pub asked: Asked,
    /// Some target is an occurrence of a series.
    pub recurring: bool,
    /// Some target has other guests.
    pub guests: bool,
    pub scope: Scope,
    /// The change has one scope only (a series' rule: all of it); only
    /// whom to tell is asked.
    pub forced: Option<Scope>,
    /// Tell the guests by e-mail.
    pub notify: bool,
    /// What it does beyond the title: who is invited or removed.
    pub detail: Option<String>,
    /// An answer's note.
    pub note: Option<Entity<InputState>>,
    /// No key was pressed in the note yet: the repeats of the one held
    /// since it opened the question are not text.
    untouched: bool,
    /// The key last let go, and when ([`Ask::repeats`]).
    let_go: Option<(String, Instant)>,
    /// The ready-made note in the note, and what it replaced.
    reason: Option<(&'static str, String)>,
    pub focus: FocusHandle,
    pub(super) back: FocusHandle,
}

impl Ask {
    /// Whether its note says something else than when it opened.
    fn note_changed(&self, cx: &App) -> bool {
        match (&self.asked, &self.note) {
            (Asked::Answer(a), Some(note)) => {
                note.read(cx).value() != a.note.as_deref().unwrap_or_default()
            }
            _ => false,
        }
    }

    /// Whether a key down is one still held. An input method (fcitx5)
    /// reports a held key as let go and pressed again at once, which no
    /// hand does.
    fn repeats(&self, e: &KeyDownEvent) -> bool {
        e.is_held
            || self
                .let_go
                .as_ref()
                .is_some_and(|(key, at)| *key == e.keystroke.key && at.elapsed() < REPEAT_GAP)
    }

    /// A "no" to an invitation.
    pub fn declines(&self) -> bool {
        matches!(&self.asked, Asked::Answer(a) if a.response == "declined")
    }
}

impl CalendarView {
    pub(super) fn ask_times(
        &mut self,
        plan: Vec<(EventKey, Occurrence, Target, EventTime)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets: Vec<&Target> = plan.iter().map(|(_, _, t, _)| t).collect();
        self.open_ask(Asked::Times(plan.clone()), &targets, window, cx);
    }

    pub(super) fn ask_delete(
        &mut self,
        plan: Vec<(EventKey, Occurrence, Target)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets: Vec<&Target> = plan.iter().map(|(_, _, t)| t).collect();
        self.open_ask(Asked::Delete(plan.clone()), &targets, window, cx);
    }

    pub(super) fn ask_fields(
        &mut self,
        plan: Vec<(EventKey, Occurrence, Target)>,
        edit: FieldEdit,
        rule_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ask.is_some() {
            return;
        }
        let targets: Vec<&Target> = plan.iter().map(|(_, _, t)| t).collect();
        let asks_notify = edit.asks_notify;
        let detail = edit.detail.clone();
        self.open_ask(
            Asked::Fields(plan.clone(), Box::new(edit)),
            &targets,
            window,
            cx,
        );
        if let Some(ask) = &mut self.ask {
            // Guests coming or going: whether to e-mail them is asked.
            ask.guests |= asks_notify;
            ask.detail = detail;
            if rule_only {
                ask.recurring = false;
                ask.forced = Some(Scope::All);
            }
        }
    }

    /// `Ctrl+Z` of a change the guests were e-mailed about: whether they
    /// are told of its undoing (off unless chosen).
    /// Whether a question waits for its answer; if so, says so. Nothing
    /// that asks, and nothing from the command menu, search, quick add or
    /// settings, starts meanwhile: the question stays the one thing the
    /// keyboard answers.
    pub(super) fn question_pending(&mut self, cx: &mut Context<Self>) -> bool {
        if self.ask.is_some() {
            self.status.notice = Some("Answer the question first (Enter or Esc)".into());
            cx.notify();
            return true;
        }
        false
    }

    /// [`Self::question_pending`], or a new event is being filled in: no
    /// dialog opens over it, and no command reaches past it.
    pub(super) fn form_or_question_open(&mut self, cx: &mut Context<Self>) -> bool {
        if self.question_pending(cx) {
            return true;
        }
        if self.draft.is_some() {
            self.status.notice = Some("Create or drop the open new event first".into());
            cx.notify();
            return true;
        }
        if self.away.is_some() {
            self.status.notice = Some("Set or close the out of office first".into());
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn ask_undo(
        &mut self,
        writes: Vec<Planned>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        let back = self.focus_to_return(window, cx);
        window.focus(&focus, cx);
        self.ask = Some(Ask {
            asked: Asked::Undo(writes),
            recurring: false,
            guests: true,
            scope: Scope::This,
            forced: Some(Scope::This),
            notify: false,
            detail: None,
            note: None,
            untouched: true,
            let_go: None,
            reason: None,
            focus,
            back,
        });
        cx.notify();
    }

    /// A new event with guests: whether they get invitations by e-mail
    /// (off unless chosen, as everywhere).
    pub(super) fn ask_invite(
        &mut self,
        meeting: super::create::NewMeeting,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.question_pending(cx) {
            return false;
        }
        let focus = cx.focus_handle();
        let back = self.focus_to_return(window, cx);
        window.focus(&focus, cx);
        let guests: Vec<String> = meeting.body["attendees"]
            .as_array()
            .map(|l| {
                l.iter()
                    .filter(|g| g["organizer"] != true)
                    .filter_map(|g| {
                        let email = g["email"].as_str()?;
                        Some(match g["displayName"].as_str() {
                            Some(n) => format!("{n} <{email}>"),
                            None => email.to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let meet = meeting
            .call
            .as_ref()
            .map(|name| format!(", with {name}"))
            .unwrap_or_default();
        let when = match &meeting.time {
            calzero::event::EventTime::Timed { start, end, .. } => {
                let (a, b) = (
                    start.to_zoned(self.zone.clone()),
                    end.to_zoned(self.zone.clone()),
                );
                if a.date() == b.date() {
                    format!(
                        "{} {}–{}",
                        style::day(a.date()),
                        style::time(&a),
                        style::time(&b)
                    )
                } else {
                    format!(
                        "{} {} – {} {}",
                        style::day(a.date()),
                        style::time(&a),
                        style::day(b.date()),
                        style::time(&b)
                    )
                }
            }
            calzero::event::EventTime::AllDay { start, end } => {
                let last = end.yesterday().unwrap_or(*start);
                if last > *start {
                    format!("{} – {} · all day", style::day(*start), style::day(last))
                } else {
                    format!("{} · all day", style::day(*start))
                }
            }
        };
        let repeats = if meeting.body.get("recurrence").is_some() {
            " · repeats"
        } else {
            ""
        };
        let detail = Some(format!(
            "{when}{repeats} · {} · Invite {}{meet}",
            self.row(meeting.calendar)
                .map(|r| r.name.clone())
                .unwrap_or_default(),
            guests.join(", ")
        ));
        self.ask = Some(Ask {
            asked: Asked::Invite(Box::new(meeting)),
            recurring: false,
            guests: true,
            scope: Scope::This,
            forced: Some(Scope::This),
            notify: false,
            detail,
            note: None,
            untouched: true,
            let_go: None,
            reason: None,
            focus,
            back,
        });
        cx.notify();
        true
    }

    /// An answer to an invitation of a series: as Google Calendar asks,
    /// for this event or all events (`Alt+T`/`Alt+A`; "this and following" is not
    /// an answer Google keeps). Nobody is e-mailed either way.
    pub(super) fn ask_answer(
        &mut self,
        o: Occurrence,
        response: &'static str,
        note: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.question_pending(cx) {
            return;
        }
        let focus = cx.focus_handle();
        // Back where it was asked from: the panel, the inbox.
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.focus_to_return(window, cx));
        let said = match response {
            "accepted" => "Going: yes",
            "declined" => "Going: no",
            _ => "Going: maybe",
        };
        // A note typed before the question (`E Shift+N`) is there to change.
        let field = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(note.clone().unwrap_or_default())
                .placeholder(if note.is_some() {
                    "No note"
                } else {
                    "Add a note (empty keeps one given before)"
                })
        });
        field.update(cx, |s, cx| s.focus(window, cx));
        self.ask = Some(Ask {
            asked: Asked::Answer(Box::new(Answering { o, response, note })),
            recurring: true,
            guests: false,
            scope: Scope::This,
            forced: None,
            notify: false,
            detail: Some(said.into()),
            note: Some(field),
            untouched: true,
            let_go: None,
            reason: None,
            focus,
            back,
        });
        cx.notify();
    }

    /// Out of office: what it sends and declines (`detail`), before it does.
    pub(super) fn ask_away(
        &mut self,
        plan: super::away::Plan,
        detail: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.question_pending(cx) {
            return;
        }
        let focus = cx.focus_handle();
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.focus_to_return(window, cx));
        window.focus(&focus, cx);
        self.ask = Some(Ask {
            asked: Asked::Away(Box::new(plan)),
            recurring: false,
            guests: false,
            scope: Scope::This,
            forced: Some(Scope::This),
            notify: false,
            detail: Some(detail),
            note: None,
            untouched: true,
            let_go: None,
            reason: None,
            focus,
            back,
        });
        cx.notify();
    }

    /// Where the keyboard goes back to after the question: the event panel
    /// when it was there, else as [`Self::current_focus`] says.
    fn focus_to_return(&self, window: &Window, cx: &App) -> FocusHandle {
        match &self.panel {
            // The next guest is typed where the last one was.
            Some(p) if p.guest.focus_handle(cx).is_focused(window) => p.guest.focus_handle(cx),
            Some(p) if p.focus.contains_focused(window, cx) => p.focus.clone(),
            _ => self.current_focus(window),
        }
    }

    fn open_ask(
        &mut self,
        asked: Asked,
        targets: &[&Target],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A field left while its question opens asks the same again: the
        // question already open stays.
        if self.ask.is_some() {
            return;
        }
        let focus = cx.focus_handle();
        let back = self.focus_to_return(window, cx);
        window.focus(&focus, cx);
        // A series shown by its master alone has no single instance to
        // change: only the whole of it.
        let whole = targets.iter().any(|t| t.unexpanded_series);
        self.ask = Some(Ask {
            asked,
            recurring: !whole && targets.iter().any(|t| t.is_recurring()),
            guests: targets.iter().any(|t| t.edit.guests > 0),
            scope: Scope::This,
            forced: whole.then_some(Scope::All),
            notify: false,
            detail: None,
            note: None,
            untouched: true,
            let_go: None,
            reason: None,
            focus,
            back,
        });
        cx.notify();
    }

    pub(super) fn ask_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if let Some(ask) = &mut self.ask
            && ask.recurring
            && !(scope == Scope::Following && matches!(ask.asked, Asked::Answer(_)))
        {
            ask.scope = scope;
            cx.notify();
        }
    }

    pub(super) fn ask_toggle_notify(&mut self, cx: &mut Context<Self>) {
        if let Some(ask) = &mut self.ask
            && ask.guests
        {
            ask.notify = !ask.notify;
            cx.notify();
        }
    }

    /// A ready-made note goes into the note, in place of what is there; the
    /// one that is there already gives way to what it replaced. Nothing is
    /// sent before `Enter`.
    pub(super) fn ask_reason(
        &mut self,
        text: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ask) = self.ask.as_mut().filter(|a| a.declines()) else {
            return;
        };
        let Some(note) = ask.note.clone() else {
            return;
        };
        let now = note.read(cx).value().to_string();
        // What an untouched ready-made note replaced, if one is there.
        let before = ask
            .reason
            .take()
            .filter(|(reason, _)| now.trim() == *reason)
            .map(|(_, before)| before);
        let new = if now.trim() == text {
            before.unwrap_or_default()
        } else {
            ask.reason = Some((text, before.unwrap_or(now)));
            text.to_owned()
        };
        note.update(cx, |s, cx| s.set_value(new, window, cx));
        cx.notify();
    }

    /// `Tab`, `↑`, `↓` in an answer's question: the other choice. In any
    /// question `Tab` never leaves it.
    pub(super) fn ask_tab(&mut self, cx: &mut Context<Self>) {
        let Some(ask) = self.ask.as_ref().filter(|a| a.note.is_some()) else {
            return;
        };
        let other = match ask.scope {
            Scope::All => Scope::This,
            _ => Scope::All,
        };
        self.ask_scope(other, cx);
    }

    /// `Esc`: the change is dropped; nothing was sent.
    pub(super) fn ask_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ask) = self.ask.take() {
            window.focus(&ask.back, cx);
            let invite = matches!(ask.asked, Asked::Invite(_));
            self.depart(|d| &mut d.ask, ask, cx);
            if invite {
                self.draft_answered(false, window, cx);
            } else {
                // The card shows the event again, not what was refused.
                self.panel_refill(true, window, cx);
            }
            cx.notify();
        }
    }

    /// `Enter`: the change goes as chosen.
    pub(super) fn ask_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut ask) = self.ask.take() else {
            return;
        };
        if let (Asked::Answer(a), Some(note)) = (&mut ask.asked, &ask.note) {
            let typed = note.read(cx).value().to_string();
            // Left empty it leaves a note given before as it is; one that
            // came with the answer and was emptied takes it away.
            if a.note.is_some() || !typed.trim().is_empty() {
                a.note = Some(typed);
            }
        }
        window.focus(&ask.back, cx);
        let send = if ask.notify {
            SendUpdates::All
        } else {
            SendUpdates::None
        };
        let scope = ask.forced.unwrap_or(ask.scope);
        // The question leaves showing what it asked; the change goes.
        let asked = if self.animates(cx) {
            let asked = ask.asked.clone();
            self.depart(|d| &mut d.ask, ask, cx);
            asked
        } else {
            ask.asked
        };
        match (asked, scope) {
            (Asked::Times(plan), Scope::This) => self.commit_times(plan, send, cx),
            (Asked::Delete(plan), Scope::This) => self.delete_later(plan, send, cx),
            (Asked::Fields(plan, edit), Scope::This) => self.commit_fields(plan, *edit, send, cx),
            (Asked::Fields(plan, edit), scope) => self.series_fields(plan, *edit, scope, send, cx),
            (Asked::Undo(writes), _) => self.send_back(writes, send, cx),
            (Asked::Invite(meeting), _) => {
                let sent = self.insert_meeting(*meeting, send, cx);
                self.draft_answered(sent, window, cx);
            }
            (Asked::Away(plan), _) => self.send_away(*plan, window, cx),
            (Asked::Answer(a), scope) => self.answer_invitation(
                a.o,
                a.response,
                a.note,
                scope == Scope::All,
                cx,
                |_, _, _| {},
            ),
            (asked, scope) => self.series_change(asked, scope, send, cx),
        }
        cx.notify();
    }

    /// "This and following" or "all": reads the masters off the UI
    /// thread, then sends what each change makes of its series. Targets
    /// that are not in a series change alone.
    fn series_change(
        &mut self,
        asked: Asked,
        scope: Scope,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        let Some(library) = self.library.clone() else {
            return;
        };
        let (alone, series): (Vec<Item>, Vec<Item>) = match asked {
            Asked::Times(plan) => plan
                .into_iter()
                .map(|(k, o, t, to)| Item {
                    key: k,
                    o,
                    t,
                    to: Some(to),
                })
                .partition(|i| !i.t.is_recurring()),
            Asked::Delete(plan) => plan
                .into_iter()
                .map(|(k, o, t)| Item {
                    key: k,
                    o,
                    t,
                    to: None,
                })
                .partition(|i| !i.t.is_recurring()),
            Asked::Fields(plan, edit) => {
                self.series_fields(plan, *edit, scope, send, cx);
                return;
            }
            Asked::Undo(writes) => {
                self.send_back(writes, send, cx);
                return;
            }
            Asked::Invite(meeting) => {
                self.insert_meeting(*meeting, send, cx);
                return;
            }
            // Has one scope only.
            Asked::Away(_) => return,
            Asked::Answer(a) => {
                let all = scope == Scope::All;
                self.answer_invitation(a.o, a.response, a.note, all, cx, |_, _, _| {});
                return;
            }
        };
        let (times, deletes): (Vec<Item>, Vec<Item>) =
            alone.into_iter().partition(|i| i.to.is_some());
        self.commit_times(
            times
                .into_iter()
                .map(|i| (i.key, i.o, i.t, i.to.unwrap_or_else(|| unreachable!())))
                .collect(),
            send,
            cx,
        );
        self.delete_later(
            deletes.into_iter().map(|i| (i.key, i.o, i.t)).collect(),
            send,
            cx,
        );
        if series.is_empty() {
            return;
        }
        let wanted: Vec<(calzero::store::CalendarKey, String)> =
            series.iter().map(|i| (i.t.cal, master_id(&i.t))).collect();
        let task = cx.spawn(async move |this, cx| {
            let masters = cx
                .background_executor()
                .spawn(async move {
                    wanted
                        .into_iter()
                        .map(|(cal, id)| library.series_master(cal, &id).ok().flatten())
                        .collect::<Vec<Option<edit::SeriesParts>>>()
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                for (item, master) in series.into_iter().zip(masters) {
                    v.series_item(item, master, scope, send, cx);
                }
                cx.notify();
            });
        });
        self._series_tasks.push(task);
    }

    /// One occurrence's change to its whole series, or to the rest of it.
    fn series_item(
        &mut self,
        i: Item,
        master: Option<edit::SeriesParts>,
        scope: Scope,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        let title = title_of(&i.o);
        let zone_name = self.row(i.t.cal).and_then(|r| r.time_zone.clone());
        let zone = zone_name
            .as_deref()
            .and_then(|z| jiff::tz::TimeZone::get(z).ok())
            .unwrap_or_else(|| self.zone.clone());
        let fail = |v: &mut Self, why: &str| {
            v.status
                .write_errors
                .insert("event", format!("{title} was not changed: {why}"));
        };
        let Some(parts) = master.filter(|p| p.master["status"] != "cancelled") else {
            fail(
                self,
                "its series is not stored here yet; try again after the next sync",
            );
            return;
        };
        let (master, excluded, changed) = (parts.master, parts.cancelled, parts.changed);
        let master_id = master_id(&i.t);
        let etag = master
            .get("etag")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let Some(master_time) = edit::time_of(&master, zone_name.as_deref()) else {
            fail(self, "its series could not be read");
            return;
        };
        let recurrence: Vec<String> = master
            .get("recurrence")
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let lands = i.to.clone().unwrap_or_else(|| i.o.time.clone());
        let cut = match (scope, i.t.original_start) {
            (Scope::Following, Some(at)) => {
                match edit::cut_series(&recurrence, &master_time, at, &lands, &excluded, &zone) {
                    Ok(cut) => Some(cut),
                    // From the first instance on is the whole series.
                    Err(CutError::AtFirst) => None,
                    Err(CutError::Unsupported(why)) => {
                        fail(self, &format!("its repeat rule cannot be split ({why})"));
                        return;
                    }
                }
            }
            _ => None,
        };
        let key = i.key.clone();
        let master_write = |op: WriteOp, shown: Shown| Planned {
            key: key.clone(),
            cal: i.t.cal,
            event_id: master_id.clone(),
            op,
            shown,
            title: title.clone(),
        };
        match (i.to, cut) {
            // The rest of the series moves: the master ends before this
            // instance, a new series goes on from its new time.
            (Some(to), Some(cut)) => {
                let Ok(new_id) = new_event_id() else {
                    fail(self, "no event id could be made");
                    return;
                };
                let body = edit::following_body(&master, cut.following, &to, zone_name.as_deref());
                let at = i.t.original_start;
                let by = at.map_or_else(edit::WallShift::default, |at| {
                    edit::instance_moved(at, &to, &zone).0
                });
                let carry = edit::carried(&changed, at, &new_id, by, &zone);
                let carry_back =
                    edit::carried(&changed, at, &master_id, edit::WallShift::default(), &zone);
                let (write, undo) = split(
                    &i.key,
                    i.t.cal,
                    &master_id,
                    etag,
                    cut.master,
                    recurrence,
                    new_id,
                    body,
                    (carry, carry_back),
                    (Shown::Time(to), Shown::Time(i.o.time.clone())),
                    &title,
                );
                self.send_planned(vec![write], send, Some(vec![undo]), cx);
            }
            // The whole series moves by as much as this instance did and
            // takes its new length.
            (Some(to), None) => {
                let Some(moved) = shifted_like(&master_time, &i.o.time, &to, &zone) else {
                    fail(self, "its new time is out of range");
                    return;
                };
                // On another day the rule's days move too.
                let from = match i.o.time {
                    EventTime::Timed { start, .. } => OriginalStart::Timed(start),
                    EventTime::AllDay { start, .. } => OriginalStart::AllDay(start),
                };
                let (by, days, month_changes) = edit::instance_moved(from, &to, &zone);
                let rule = match edit::shift_recurrence(&recurrence, by, days, month_changes, &zone)
                {
                    Ok(rule) => rule,
                    Err(CutError::Unsupported(why)) => {
                        fail(
                            self,
                            &format!("its repeat rule cannot move with it ({why})"),
                        );
                        return;
                    }
                    Err(CutError::AtFirst) => recurrence.clone(),
                };
                // Its deleted instances stay out at their new slots; the ones
                // changed on their own, which Google drops, are made again.
                let mut rule = rule;
                rule.extend(edit::exdates_moved(&excluded, by, &zone));
                let mut changes = edit::time_changes(&moved, zone_name.as_deref());
                let mut back = edit::time_changes(&master_time, zone_name.as_deref());
                if rule != recurrence {
                    changes["recurrence"] = json!(rule);
                    back["recurrence"] = json!(recurrence);
                }
                let write = master_write(
                    WriteOp::Series {
                        master_id: master_id.clone(),
                        master_etag: etag.clone(),
                        master_changes: changes.clone(),
                        restore: back.clone(),
                        rest: None,
                        carry: edit::carried(&changed, None, &master_id, by, &zone),
                    },
                    Shown::Time(to),
                );
                let undo = master_write(
                    WriteOp::Series {
                        master_id: master_id.clone(),
                        master_etag: etag,
                        master_changes: back,
                        restore: changes,
                        rest: None,
                        carry: edit::carried(
                            &changed,
                            None,
                            &master_id,
                            edit::WallShift::default(),
                            &zone,
                        ),
                    },
                    Shown::Time(i.o.time.clone()),
                );
                self.send_planned(vec![write], send, Some(vec![undo]), cx);
            }
            // The series ends before this instance.
            (None, Some(cut)) => {
                let write = master_write(
                    WriteOp::Patch {
                        etag,
                        changes: json!({"recurrence": cut.master}),
                    },
                    Shown::Removed,
                );
                self.hold_deletes(vec![write], send, cx);
            }
            // The whole series goes.
            (None, None) => {
                let write = master_write(
                    WriteOp::Delete {
                        etag,
                        gone: json!({"id": master_id, "status": "cancelled"}),
                    },
                    Shown::Removed,
                );
                self.hold_deletes(vec![write], send, cx);
            }
        }
    }

    /// A panel field changed on occurrences of series: their masters are
    /// read off the UI thread, then each change goes to the whole series
    /// or, cut at the occurrence, to a new series of the rest. Targets
    /// not in a series change alone.
    pub(super) fn series_fields(
        &mut self,
        plan: Vec<(EventKey, Occurrence, Target)>,
        edit: FieldEdit,
        scope: Scope,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        if edit.call == Some(calzero::view::calls::Intent::Teams) {
            self.teams_first(plan, edit, Some(scope), send, cx);
            return;
        }
        let Some(library) = self.library.clone() else {
            return;
        };
        let (alone, series): (Vec<_>, Vec<_>) =
            plan.into_iter().partition(|(_, _, t)| !t.is_recurring());
        if !alone.is_empty() {
            self.commit_fields(alone, edit.clone(), send, cx);
        }
        if series.is_empty() {
            return;
        }
        let wanted: Vec<(calzero::store::CalendarKey, String)> = series
            .iter()
            .map(|(_, _, t)| (t.cal, master_id(t)))
            .collect();
        let task = cx.spawn(async move |this, cx| {
            let masters = cx
                .background_executor()
                .spawn(async move {
                    wanted
                        .into_iter()
                        .map(|(cal, id)| library.series_master(cal, &id).ok().flatten())
                        .collect::<Vec<Option<edit::SeriesParts>>>()
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                for ((key, o, t), master) in series.into_iter().zip(masters) {
                    v.series_fields_item(key, o, t, master, &edit, scope, send, cx);
                }
                cx.notify();
            });
        });
        self._series_tasks.push(task);
    }

    #[allow(clippy::too_many_arguments)]
    fn series_fields_item(
        &mut self,
        key: EventKey,
        o: Occurrence,
        t: Target,
        master: Option<edit::SeriesParts>,
        edit: &FieldEdit,
        scope: Scope,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        let title = title_of(&o);
        let zone_name = self.row(t.cal).and_then(|r| r.time_zone.clone());
        let zone = zone_name
            .as_deref()
            .and_then(|z| jiff::tz::TimeZone::get(z).ok())
            .unwrap_or_else(|| self.zone.clone());
        let Some(parts) = master.filter(|p| p.master["status"] != "cancelled") else {
            self.status.write_errors.insert(
                "event",
                format!("{title} was not changed: its series is not stored here yet; try again after the next sync"),
            );
            return;
        };
        let (master, excluded, changed) = (parts.master, parts.cancelled, parts.changed);
        // A call goes in and out of the series' own texts, not those of the
        // instance it was chosen on.
        let on_series = match &edit.call {
            None => edit.clone(),
            Some(intent) => match self.series_call(&master, intent) {
                Ok(changes) => FieldEdit {
                    changes,
                    ..edit.clone()
                },
                Err(why) => {
                    self.status
                        .write_errors
                        .insert("event", format!("{title} was not changed: {why}"));
                    return;
                }
            },
        };
        let edit = &on_series;
        if edit.call.is_some() {
            self.panel_call_sent(&key);
        }
        let master_id = master_id(&t);
        let etag = master
            .get("etag")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let recurrence: Vec<String> = master
            .get("recurrence")
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let master_time = edit::time_of(&master, zone_name.as_deref());
        let cut = match (scope, t.original_start, &master_time) {
            (Scope::Following, Some(at), Some(first)) => {
                match edit::cut_series(&recurrence, first, at, &o.time, &excluded, &zone) {
                    Ok(cut) => Some(cut),
                    Err(CutError::AtFirst) => None,
                    Err(CutError::Unsupported(why)) => {
                        self.status.write_errors.insert(
                            "event",
                            format!(
                                "{title} was not changed: its repeat rule cannot be split ({why})"
                            ),
                        );
                        return;
                    }
                }
            }
            _ => None,
        };
        let on_master = |op: WriteOp, shown: Shown| Planned {
            key: key.clone(),
            cal: t.cal,
            event_id: master_id.clone(),
            op,
            shown,
            title: title.clone(),
        };
        // The fields as the master has them now, to send back.
        let was = |changes: &Value| -> Value {
            let mut back = serde_json::Map::new();
            if let Some(fields) = changes.as_object() {
                for k in fields.keys() {
                    back.insert(k.clone(), master.get(k).cloned().unwrap_or(Value::Null));
                }
            }
            Value::Object(back)
        };
        match cut {
            None => {
                let write = on_master(
                    WriteOp::Patch {
                        etag: etag.clone(),
                        changes: edit.changes.clone(),
                    },
                    edit.shown.clone(),
                );
                let undo = on_master(
                    WriteOp::Patch {
                        etag,
                        changes: was(&edit.changes),
                    },
                    Shown::Fields {
                        summary: o.summary.clone(),
                        color_id: Some(o.color_id.clone()),
                    },
                );
                self.send_planned(vec![write], send, Some(vec![undo]), cx);
            }
            Some(cut) => {
                let Ok(new_id) = new_event_id() else {
                    return;
                };
                let mut body =
                    edit::following_body(&master, cut.following, &o.time, zone_name.as_deref());
                if let (Some(out), Some(changes)) = (body.as_object_mut(), edit.changes.as_object())
                {
                    for (k, v) in changes {
                        if v.is_null() {
                            out.remove(k);
                        } else {
                            out.insert(k.clone(), v.clone());
                        }
                    }
                }
                let at = t.original_start;
                let carry = edit::carried(&changed, at, &new_id, edit::WallShift::default(), &zone);
                let carry_back =
                    edit::carried(&changed, at, &master_id, edit::WallShift::default(), &zone);
                let (write, undo) = split(
                    &key,
                    t.cal,
                    &master_id,
                    etag,
                    cut.master,
                    recurrence,
                    new_id,
                    body,
                    (carry, carry_back),
                    (
                        edit.shown.clone(),
                        Shown::Fields {
                            summary: o.summary.clone(),
                            color_id: Some(o.color_id.clone()),
                        },
                    ),
                    &title,
                );
                self.send_planned(vec![write], send, Some(vec![undo]), cx);
            }
        }
    }

    /// Sends prepared writes now; `undo` takes them back with `Ctrl+Z`.
    pub(super) fn send_planned(
        &mut self,
        writes: Vec<Planned>,
        send: SendUpdates,
        undo: Option<Vec<Planned>>,
        cx: &mut Context<Self>,
    ) {
        let since = self.next_request;
        let mut all_sent = true;
        for w in writes {
            all_sent &=
                self.send_change(w.key, w.cal, w.event_id, w.op, send, w.shown, w.title, cx);
        }
        if all_sent && let Some(undo) = undo {
            self.push_undo(undo, since, send);
        }
    }

    /// The question, over the grid.
    pub(super) fn ask_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.ask.as_ref()?;
        let p = palette();
        let count = match &ask.asked {
            Asked::Times(plan) => plan.len(),
            Asked::Delete(plan) | Asked::Fields(plan, _) => plan.len(),
            Asked::Undo(writes) => writes.len().min(1),
            Asked::Invite(_) | Asked::Answer(_) | Asked::Away(_) => 1,
        };
        let verb = match ask.asked {
            Asked::Times(_) | Asked::Fields(..) => "Change",
            Asked::Delete(_) => "Delete",
            Asked::Undo(_) => "Undo",
            Asked::Invite(_) => "Create",
            Asked::Answer(_) => "Answer",
            Asked::Away(ref plan) if plan.set => "Set",
            Asked::Away(_) => "Decline",
        };
        let what = if count == 1 {
            match &ask.asked {
                Asked::Times(plan) => title_of(&plan[0].1),
                Asked::Delete(plan) | Asked::Fields(plan, _) => title_of(&plan[0].1),
                Asked::Undo(writes) => writes[0].title.clone(),
                Asked::Invite(m) => m.shown_title(),
                Asked::Answer(a) => title_of(&a.o),
                Asked::Away(plan) => plan.shown_title(),
            }
        } else {
            format!("{count} events")
        };
        let choice = |id: &'static str, label: &'static str, key: &'static str, on: bool| {
            div()
                .debug_selector(move || id.to_owned())
                .flex()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(style::RADIUS_PX))
                .when(on, |e| e.bg(p.selection))
                .child(div().w(px(14.0)).child(if on { "●" } else { "○" }))
                .child(div().flex_1().child(label))
                .child(div().text_color(p.muted).child(key))
        };
        let mut panel = div()
            .key_context(ASK_CONTEXT)
            .track_focus(&ask.focus)
            .capture_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                // `Enter` answers, unless it is still held since it opened
                // the question.
                if e.keystroke.key == "enter" && !e.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    if !v.ask.as_ref().is_some_and(|a| a.repeats(e)) {
                        v.ask_confirm(w, cx);
                    }
                    return;
                }
                if let Some(ask) = &mut v.ask
                    && ask.note.is_some()
                {
                    if !ask.repeats(e) {
                        ask.untouched = false;
                    } else if ask.untouched {
                        cx.stop_propagation();
                    }
                }
            }))
            .capture_key_up(cx.listener(|v, e: &KeyUpEvent, _, _| {
                if let Some(ask) = &mut v.ask {
                    ask.let_go = Some((e.keystroke.key.clone(), Instant::now()));
                }
            }))
            .w(px(380.0))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .bg(p.surface)
            .border_1()
            .border_color(p.edge)
            .rounded(px(style::RADIUS_RAISED_PX))
            .shadow(super::style::raised_shadow(&p))
            .child(widgets::heading(format!("{verb} {what}")))
            .when_some(ask.detail.clone(), |e, d| e.child(div().child(d)));
        if ask.forced == Some(Scope::All) && !matches!(ask.asked, Asked::Fields(..)) {
            panel = panel.child(
                div()
                    .text_color(p.muted)
                    .child("It repeats by a rule calzero cannot show instance by instance: this changes every event of it."),
            );
        }
        // With the note under the keyboard the letters are its text.
        let (this_key, all_key) = match ask.note {
            Some(_) => ("Alt+T", "Alt+A"),
            None => ("T", "A"),
        };
        let answering = matches!(ask.asked, Asked::Answer(_));
        if ask.recurring {
            panel = panel
                .child(div().text_color(p.muted).child("It repeats. Which events?"))
                .child(
                    choice("ask-this", "This event", this_key, ask.scope == Scope::This)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, e: &MouseDownEvent, _, cx| {
                                if e.click_count == 1 {
                                    v.ask_scope(Scope::This, cx);
                                }
                            }),
                        ),
                )
                .when(!answering, |e| {
                    e.child(
                        choice(
                            "ask-following",
                            "This and following events",
                            "F",
                            ask.scope == Scope::Following,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, e: &MouseDownEvent, _, cx| {
                                if e.click_count == 1 {
                                    v.ask_scope(Scope::Following, cx);
                                }
                            }),
                        ),
                    )
                })
                .child(
                    choice("ask-all", "All events", all_key, ask.scope == Scope::All)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, e: &MouseDownEvent, _, cx| {
                                if e.click_count == 1 {
                                    v.ask_scope(Scope::All, cx);
                                }
                            }),
                        ),
                );
        }
        if let Some(note) = ask.note.as_ref().filter(|_| ask.declines()) {
            let typed = note.read(cx).value().trim().to_owned();
            panel = panel.child(div().flex().gap_1().children(REASONS.map(|r| {
                let on = typed == r.note;
                div()
                    .debug_selector(move || format!("ask-reason-{}", r.label))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .py_2()
                    .rounded(px(style::RADIUS_RAISED_PX))
                    .border_1()
                    .border_color(if on { p.muted } else { p.border })
                    .cursor_pointer()
                    .hover(|e| e.bg(p.hover))
                    .when(on, |e| e.bg(p.selection))
                    .child(
                        div()
                            .text_size(px(style::TEXT_EMOJI_PX))
                            .line_height(px(style::EMOJI_LINE_PX))
                            .child(r.emoji),
                    )
                    .child(
                        div()
                            .text_size(px(style::TEXT_SMALL_PX))
                            .line_height(px(style::LINE_PX))
                            .child(r.label),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                            // Not the second press of a double-click: it
                            // would take the note out again.
                            if e.click_count == 1 {
                                v.ask_reason(r.note, w, cx);
                            }
                        }),
                    )
            })));
        }
        if let Some(note) = &ask.note {
            panel = panel.child(
                div()
                    .debug_selector(|| "ask-note".to_owned())
                    .child(Input::new(note)),
            );
        }
        if ask.guests {
            panel = panel.child(
                choice("ask-notify", "Tell the guests by e-mail", "S", ask.notify).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|v, e: &MouseDownEvent, _, cx| {
                        if e.click_count == 1 {
                            v.ask_toggle_notify(cx);
                        }
                    }),
                ),
            );
        }
        panel = panel.child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(widgets::button(
                    "ask-cancel",
                    "Cancel",
                    "Esc",
                    &p,
                    cx,
                    |v, w, cx| v.ask_cancel(w, cx),
                ))
                .child(widgets::button(
                    "ask-confirm",
                    verb,
                    "Enter",
                    &p,
                    cx,
                    |v, w, cx| v.ask_confirm(w, cx),
                )),
        );
        let refocus = match &ask.note {
            Some(note) => note.focus_handle(cx),
            None => ask.focus.clone(),
        };
        // Over everything: the grid takes no press while it asks.
        Some(
            div()
                .absolute()
                .inset_0()
                .pt(px(style::TOOLBAR_PX + 40.0))
                .flex()
                .justify_center()
                .items_start()
                .occlude()
                // A press beside it drops the change, as `Esc` does, but not a
                // note that is being written.
                .on_mouse_down(
                    MouseButton::Left,
                    widgets::press_beside(cx, |v, w, cx| {
                        if !v.ask.as_ref().is_some_and(|a| a.note_changed(cx)) {
                            v.ask_cancel(w, cx);
                        }
                    }),
                )
                .child(panel.on_mouse_down(MouseButton::Left, move |_, w, cx| {
                    // The note keeps a press on it; after any other one the
                    // keyboard is in it still (or in the question).
                    if !w.default_prevented() {
                        w.focus(&refocus, cx);
                        w.prevent_default();
                    }
                    cx.stop_propagation();
                }))
                .into_any_element(),
        )
    }
}

/// "This and following" as one write (the master is cut, then the rest
/// is created, or the master is made whole again; then the instances
/// changed on their own are made again in the rest, `carry.0`), and the
/// write that takes it back (`carry.1` in the whole series). `shown`: the
/// occurrence after, and before.
#[allow(clippy::too_many_arguments)]
fn split(
    key: &EventKey,
    cal: calzero::store::CalendarKey,
    master_id: &str,
    master_etag: Option<String>,
    cut: Vec<String>,
    whole: Vec<String>,
    new_id: String,
    body: Value,
    carry: (Carry, Carry),
    shown: (Shown, Shown),
    title: &str,
) -> (Planned, Planned) {
    let write = Planned {
        key: key.clone(),
        cal,
        event_id: new_id.clone(),
        op: WriteOp::Series {
            master_id: master_id.to_owned(),
            master_etag: master_etag.clone(),
            master_changes: json!({"recurrence": cut}),
            restore: json!({"recurrence": whole}),
            rest: Some(body),
            carry: carry.0,
        },
        shown: shown.0,
        title: title.to_owned(),
    };
    let undo = Planned {
        key: key.clone(),
        cal,
        event_id: new_id,
        op: WriteOp::Join {
            master_id: master_id.to_owned(),
            master_etag,
            restore: json!({"recurrence": whole}),
            carry: carry.1,
        },
        shown: shown.1,
        title: title.to_owned(),
    };
    (write, undo)
}

/// Changes to make again on instances: `(instance id, changes)`.
type Carry = Vec<(String, Value)>;

/// One occurrence in a series change.
struct Item {
    key: EventKey,
    o: Occurrence,
    t: Target,
    /// Its new time; `None` for a delete.
    to: Option<EventTime>,
}

/// The id of the series a target belongs to (a master shown alone is its
/// own series).
fn master_id(t: &Target) -> String {
    t.master_id.clone().unwrap_or_else(|| t.id.clone())
}

/// `master` moved on the wall clock of `zone` by as much as an instance
/// went from `old` to `new`, and given the new length.
fn shifted_like(
    master: &EventTime,
    old: &EventTime,
    new: &EventTime,
    zone: &jiff::tz::TimeZone,
) -> Option<EventTime> {
    let by = match (old, new) {
        (EventTime::Timed { start: o, .. }, EventTime::Timed { start: n, .. }) => {
            edit::WallShift::between(*o, *n, zone)
        }
        (EventTime::AllDay { start: o, .. }, EventTime::AllDay { start: n, .. }) => {
            edit::WallShift::between_days(*o, *n)
        }
        _ => return None,
    };
    match (edit::shifted(master, by, zone)?, new) {
        (
            EventTime::Timed {
                start,
                start_zone,
                end_zone,
                ..
            },
            EventTime::Timed {
                start: n, end: ne, ..
            },
        ) => Some(EventTime::Timed {
            start,
            end: start.checked_add(ne.duration_since(*n)).ok()?,
            start_zone,
            end_zone,
        }),
        (EventTime::AllDay { start, .. }, EventTime::AllDay { start: n, end: ne }) => {
            Some(EventTime::AllDay {
                start,
                end: start.checked_add(n.until(*ne).ok()?).ok()?,
            })
        }
        _ => None,
    }
}
