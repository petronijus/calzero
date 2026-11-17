//! The invite inbox (`I`): the invitations not answered yet, the next four
//! months of the shown calendars (`chronos::view::inbox`). `↑`/`↓`
//! choose, `Y`/`N`/`M` answer (for a series, after asking whether this
//! event or all of them, as Google Calendar does), `Enter` shows
//! the event, `Esc` closes. The toolbar counts them.
//!
//! The events are read off the UI thread: when the inbox opens, and after
//! the views reload, at most once a minute. An answer goes as the panel's
//! does: on the account's own copy, nobody e-mailed, `Ctrl+Z` takes it
//! back.

use std::rc::Rc;
use std::time::{Duration, Instant};

use chronos::event::EventTime;
use chronos::view::occurrence::Occurrence;
use chronos::view::selection::EventKey;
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
    read_at: Option<Instant>,
    task: Option<Task<()>>,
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
        self.invites.task = Some(cx.spawn(async move |this, cx| {
            let list = cx
                .background_executor()
                .spawn(async move {
                    let Ok(snapshot) = library.load(today, end, &zone, false) else {
                        return None;
                    };
                    let items = snapshot.occurrences.items;
                    let keep = chronos::view::inbox::pending(&items, now, &zone);
                    Some(
                        keep.into_iter()
                            .map(|i| items[i].clone())
                            .collect::<Vec<_>>(),
                    )
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.invites.task = None;
                if let Some(list) = list {
                    v.invites.list = Rc::new(list);
                    v.invites.read_at = Some(Instant::now());
                    if let Some(d) = &mut v.inbox {
                        d.at = d.at.min(v.invites.list.len().saturating_sub(1));
                    }
                }
                cx.notify();
            });
        }));
    }

    /// `I`: the inbox, or closed again.
    pub(super) fn open_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inbox.is_some() {
            self.close_inbox(window, cx);
            return;
        }
        if self.question_pending(cx) {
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
        self.inbox = None;
        self.go_to_day(day, cx);
        self.selection.only(EventKey::of(&o));
        window.focus(&self.grid_focus(), cx);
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
                        a.strftime("%a %-d %b"),
                        style::time(&a),
                        style::time(&b)
                    )
                }
                EventTime::AllDay { start, .. } => {
                    format!("{} · all day", start.strftime("%a %-d %b"))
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
                .rounded(px(4.0))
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
        widgets::modal(&d.focus, INBOX_CONTEXT, cx)
            .child(
                widgets::panel(&p)
                    .w(px(720.0))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(12.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Invitations to answer"),
                    )
                    .when(empty, |e| {
                        e.child(div().py_2().text_color(p.muted).child(
                            if view.invites.task.is_some() {
                                "Reading…"
                            } else {
                                "Nothing waits for an answer"
                            },
                        ))
                    })
                    .children(rows)
                    .child(
                        div().pt_2().text_color(p.muted).text_size(px(11.0)).child(
                            "↑↓ choose · Y yes · N no · M maybe · Enter shows it · Esc closes",
                        ),
                    ),
            )
            .into_any_element(),
    )
}
