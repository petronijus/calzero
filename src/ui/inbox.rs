//! The invite inbox (`I`): the invitations not answered yet, the next four
//! months of the shown calendars (`calzero::view::inbox`). `↑`/`↓`
//! choose, `Y`/`N`/`M` answer (for a series, after asking whether this
//! event or all of them, as Google Calendar does), `Delete` puts one
//! aside (nothing goes to Google), `Enter` shows the event, `Esc` closes.
//! The toolbar counts them. Only what is new is listed
//! (`calzero::view::inbox::Seen`): what already waited the first time,
//! and what was put aside, is not.
//!
//! The events are read off the UI thread: when the inbox opens, and, at
//! most once a minute, after the views reload, when a listed event is over
//! and when a new day begins; a reading put off for the minute is caught up
//! by the clock. An answer goes as the panel's
//! does: on the account's own copy, nobody e-mailed, `Ctrl+Z` takes it
//! back.

use std::rc::Rc;
use std::time::{Duration, Instant};

use calzero::event::EventTime;
use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::style::{self, palette};
use super::widgets;

/// The key context of the open inbox.
pub const INBOX_CONTEXT: &str = "Inbox";

/// Days ahead the inbox reads.
pub(super) const AHEAD_DAYS: i64 = 120;
/// How often a reload reads the invitations again.
const REFRESH: Duration = Duration::from_secs(60);

/// The invitations, as last read.
#[derive(Default)]
pub struct Invites {
    pub list: Rc<Vec<Occurrence>>,
    /// When Google last changed each listed invitation (its `updated`), by
    /// [`calzero::view::inbox::invite_key`].
    pub updated: Rc<std::collections::HashMap<String, jiff::Timestamp>>,
    /// What is not listed (see the module notes); `None` until read.
    seen: Option<calzero::view::inbox::Seen>,
    read_at: Option<Instant>,
    /// A reading was asked for and not begun, or it failed: the clock's
    /// next tick asks again.
    stale: bool,
    task: Option<Task<()>>,
}

#[cfg(test)]
impl Invites {
    /// As if the last reading were over a minute ago.
    pub fn forget_reading(&mut self) {
        self.read_at = None;
    }
}

/// The open inbox: the chosen row.
pub struct InboxDialog {
    pub at: usize,
    pub focus: FocusHandle,
    back: FocusHandle,
}

impl CalendarView {
    /// Reads the invitations off the UI thread, unless they were read
    /// within a minute (`force`: now).
    pub(super) fn refresh_invites(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.invites.task.is_some()
            || (!force && self.invites.read_at.is_some_and(|t| t.elapsed() < REFRESH))
        {
            self.invites.stale = true;
            return;
        }
        let Some(library) = self.library.clone() else {
            return;
        };
        let zone = self.zone.clone();
        let (now, today) = (self.now, self.today);
        let end = today
            .checked_add(jiff::Span::new().days(AHEAD_DAYS))
            .unwrap_or(today);
        self.invites.stale = false;
        self.invites.task = Some(cx.spawn(async move |this, cx| {
            let list = cx
                .background_executor()
                .spawn(async move {
                    use calzero::view::inbox;
                    let Ok(snapshot) = library.load(today, end, &zone, false) else {
                        return None;
                    };
                    let items = snapshot.occurrences.items;
                    let waiting: Vec<Occurrence> = inbox::pending(&items, now, &zone)
                        .into_iter()
                        .map(|i| items[i].clone())
                        .collect();
                    let keys: Vec<String> = waiting.iter().map(inbox::invite_key).collect();
                    let stored = library.inbox_seen().ok()?;
                    let (listed, seen) = inbox::sort_out(&keys, stored.as_ref());
                    if stored.as_ref() != Some(&seen) {
                        // Not stored: the same is worked out next time.
                        let _ = library.save_inbox_seen(&seen);
                    }
                    let list: Vec<Occurrence> =
                        listed.into_iter().map(|i| waiting[i].clone()).collect();
                    let updated = list
                        .iter()
                        .filter_map(|o| {
                            let raw = library.raw_of(o.cal, &o.id, o.master_id.as_deref())?;
                            let at = raw.get("updated")?.as_str()?.parse().ok()?;
                            Some((inbox::invite_key(o), at))
                        })
                        .collect();
                    Some((list, seen, updated))
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.invites.task = None;
                v.invites.stale |= list.is_none();
                if let Some((list, seen, updated)) = list {
                    v.invites.seen = Some(seen);
                    v.invites.list = Rc::new(list);
                    v.invites.updated = Rc::new(updated);
                    v.invites.read_at = Some(Instant::now());
                    if let Some(d) = &mut v.inbox {
                        d.at = d.at.min(v.invites.list.len().saturating_sub(1));
                    }
                    v.announce_invites();
                }
                cx.notify();
            });
        }));
    }

    /// Whether the invitations are to be read again with nothing new in the
    /// store: a reading is still owed, or a listed event is over (its
    /// series' next one takes its place).
    pub(super) fn invites_due(&self) -> bool {
        let over = |o| calzero::view::inbox::is_over(o, self.now, &self.zone);
        self.invites.stale || self.invites.list.iter().any(over)
    }

    /// `I`: the inbox, or closed again.
    pub(super) fn open_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inbox.is_some() {
            self.close_inbox(window, cx);
            return;
        }
        if self.form_or_question_open(cx) {
            return;
        }
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.current_focus(window));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.inbox = Some(InboxDialog { at: 0, focus, back });
        self.refresh_invites(true, cx);
        cx.notify();
    }

    pub(super) fn close_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = self.inbox.take() {
            window.focus(&d.back, cx);
            self.depart(|g| &mut g.inbox, d, cx);
            cx.notify();
        }
    }

    pub(super) fn inbox_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.invites.list.len() as isize;
        if let Some(d) = &mut self.inbox
            && n > 0
        {
            d.at = (d.at as isize + by).rem_euclid(n) as usize;
            cx.notify();
        }
    }

    /// `Enter`: the chosen invitation's day, the event selected.
    pub(super) fn inbox_show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = self.inbox_chosen() else {
            return;
        };
        let day = o.start(&self.zone).to_zoned(self.zone.clone()).date();
        if let Some(d) = self.inbox.take() {
            self.depart(|g| &mut g.inbox, d, cx);
        }
        self.go_to_day(day, cx);
        self.leave_card(&EventKey::of(&o), window, cx);
        self.selection.only(EventKey::of(&o));
        if self.ask.is_none() {
            window.focus(&self.grid_focus(), cx);
        }
        self.focus_floating_card(window, cx);
        cx.notify();
    }

    fn inbox_chosen(&self) -> Option<Occurrence> {
        let at = self.inbox.as_ref()?.at;
        self.invites.list.get(at).cloned()
    }

    /// `Y`/`N`/`M`: the chosen invitation answered; an event of a
    /// series asks first whether for this event or all of them
    /// ([`CalendarView::respond`]). Out of the list once sent.
    pub(super) fn inbox_answer(
        &mut self,
        response: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(o) = self.inbox_chosen() else {
            return;
        };
        self.respond(o, response, None, window, cx);
    }

    /// `Delete`: the chosen invitation is put aside; it is still
    /// unanswered (the grid shows it so) and nothing goes to Google.
    pub(super) fn inbox_dismiss(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.inbox_chosen() else {
            return;
        };
        let Some(seen) = &mut self.invites.seen else {
            return;
        };
        seen.0.insert(calzero::view::inbox::invite_key(&o));
        let seen = seen.clone();
        self.drop_invite(&o, true, cx);
        if let Some(library) = self.library.clone() {
            cx.background_executor()
                .spawn(async move {
                    let _ = library.save_inbox_seen(&seen);
                })
                .detach();
        }
    }

    /// An answer sent: its row leaves the inbox (all of the series' rows
    /// when the series was answered). A series answered for one event
    /// comes back with its next one at the next reading.
    pub(super) fn drop_invite(&mut self, o: &Occurrence, series: bool, cx: &mut Context<Self>) {
        let gone = EventKey::of(o);
        let master = o.master_id.clone();
        let left: Vec<Occurrence> = self
            .invites
            .list
            .iter()
            .filter(|x| {
                EventKey::of(x) != gone
                    && !(series && x.cal == o.cal && master.is_some() && x.master_id == master)
            })
            .cloned()
            .collect();
        self.invites.list = Rc::new(left);
        if let Some(d) = &mut self.inbox {
            d.at = d.at.min(self.invites.list.len().saturating_sub(1));
        }
        cx.notify();
    }
}

/// The open inbox, over the views.
pub fn render(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let d = view.inbox.as_ref()?;
    let p = palette();
    let zone = view.zone.clone();
    let list = &view.invites.list;
    let rows: Vec<Div> = list
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let when = match &o.time {
                EventTime::Timed { start, end, .. } => {
                    let (a, b) = (start.to_zoned(zone.clone()), end.to_zoned(zone.clone()));
                    format!(
                        "{} {}–{}",
                        style::day(a.date()),
                        style::time(&a),
                        style::time(&b)
                    )
                }
                EventTime::AllDay { start, .. } => {
                    format!("{} · all day", style::day(*start))
                }
            };
            let series = if o.master_id.is_some() {
                " · repeats"
            } else {
                ""
            };
            let calendar = view.row(o.cal).map(|r| r.name.clone()).unwrap_or_default();
            div()
                .flex()
                .gap_3()
                .px_2()
                .py(px(3.0))
                .rounded(px(style::RADIUS_PX))
                .when(i == d.at, |e| e.bg(p.selection))
                .child(div().flex_1().overflow_hidden().child(style::title(o)))
                .child(div().text_color(p.muted).child(format!("{when}{series}")))
                .child(
                    div()
                        .w(px(150.0))
                        .overflow_hidden()
                        .text_color(p.muted)
                        .child(calendar),
                )
        })
        .collect();
    let empty = list.is_empty();
    Some(
        widgets::modal(&d.focus, INBOX_CONTEXT, cx, |v, w, cx| v.close_inbox(w, cx))
            .child(
                widgets::dialog(&p, &d.focus)
                    .w(px(720.0))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(style::TEXT_PX))
                    .child(
                        widgets::heading("Invitations to answer"),
                    )
                    .when(empty, |e| {
                        e.child(div().py_2().text_color(p.muted).child(
                            if view.invites.task.is_some() {
                                "Reading…"
                            } else {
                                "No new invitations"
                            },
                        ))
                    })
                    .children(rows)
                    .child(
                        div().pt_2().text_color(p.muted).text_size(px(style::TEXT_SMALL_PX)).child(
                            "↑↓ choose · Y yes · N no · M maybe · Delete puts it aside · Enter shows it · Esc closes",
                        ),
                    ),
            )
            .into_any_element(),
    )
}
