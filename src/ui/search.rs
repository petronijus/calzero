//! Event search (`/` or `Ctrl+F`): finds events of the shown calendars by
//! their title (or calendar), a year back and a year ahead, series
//! included occurrence by occurrence. `↑`/`↓` choose, `Enter` selects
//! the event and goes to its day, `Esc` closes. The events are read off
//! the UI thread once when the search opens; typing filters them
//! (`calzero::view::search`).

use std::rc::Rc;

use calzero::event::EventTime;
use calzero::view::occurrence::Occurrence;
use calzero::view::search::{Group, Hit, Searched, search_folded};
use calzero::view::selection::EventKey;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::style::{self, palette};
use super::widgets;

/// The key context around the search field.
pub const SEARCH_CONTEXT: &str = "EventSearch";

/// Days searched each way from today.
const REACH_DAYS: i64 = 366;
/// Results listed.
const LIMIT: usize = 60;
/// Rows shown at once.
const ROWS: usize = 14;

/// The open search.
pub struct EventSearch {
    pub input: Entity<InputState>,
    /// The events searched, once read; with their calendars' names.
    pub events: Option<Rc<Vec<(Occurrence, String)>>>,
    /// Each event's text, folded once (`calzero::view::search::fold`),
    /// with its start, end and day.
    texts: Rc<Vec<(String, jiff::Timestamp, jiff::Timestamp, jiff::civil::Date)>>,
    pub hits: Vec<Hit>,
    pub at: usize,
    back: FocusHandle,
    _subscription: Subscription,
    _load: Task<()>,
}

impl super::motion::Leave for EventSearch {
    fn leave(&mut self) {
        self._subscription = Subscription::new(|| {});
        self._load = Task::ready(());
    }
}

impl CalendarView {
    /// `/` or `Ctrl+F`: the search, or closed again.
    pub(super) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form_or_question_open(cx) {
            return;
        }
        if self.search.is_some() {
            self.close_search(window, cx);
            return;
        }
        let Some(library) = self.library.clone() else {
            return;
        };
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.current_focus(window));
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search events"));
        let sub = cx.subscribe_in(&input, window, |v, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => v.search_typed(cx),
            InputEvent::PressEnter { .. } => v.search_pick(None, window, cx),
            _ => {}
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        let zone = self.zone.clone();
        let show_declined = self.prefs.show_declined;
        let span = jiff::Span::new().days(REACH_DAYS);
        let first = self.today.checked_sub(span).unwrap_or(self.today);
        let end = self.today.checked_add(span).unwrap_or(self.today);
        let load = cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { library.load(first, end, &zone, show_declined) })
                .await;
            let _ = this.update(cx, |v, cx| {
                let Ok(snapshot) = loaded else {
                    v.status.notice = Some("The events could not be read for the search".into());
                    cx.notify();
                    return;
                };
                let name = |o: &Occurrence| {
                    snapshot
                        .rows
                        .iter()
                        .find(|r| r.key == o.cal)
                        .map(|r| r.name.clone())
                        .unwrap_or_default()
                };
                let events: Vec<(Occurrence, String)> = snapshot
                    .occurrences
                    .items
                    .iter()
                    .map(|o| (o.clone(), name(o)))
                    .collect();
                let zone = v.zone.clone();
                let texts: Vec<_> = events
                    .iter()
                    .map(|(o, cal)| {
                        let (start, end) = span_of(o, &zone);
                        (
                            calzero::view::search::fold(&format!(
                                "{} {cal}",
                                o.summary.as_deref().unwrap_or_default()
                            )),
                            start,
                            end,
                            start.to_zoned(zone.clone()).date(),
                        )
                    })
                    .collect();
                if let Some(s) = &mut v.search {
                    s.events = Some(Rc::new(events));
                    s.texts = Rc::new(texts);
                }
                v.search_typed(cx);
            });
        });
        self.search = Some(EventSearch {
            input,
            events: None,
            texts: Rc::default(),
            hits: Vec::new(),
            at: 0,
            back,
            _subscription: sub,
            _load: load,
        });
        cx.notify();
    }

    fn search_typed(&mut self, cx: &mut Context<Self>) {
        let (now, today) = (self.now, self.today);
        let Some(s) = &mut self.search else {
            return;
        };
        let query = s.input.read(cx).value().to_string();
        if s.events.is_none() {
            return;
        }
        let texts = s.texts.clone();
        let items: Vec<Searched> = texts
            .iter()
            .map(|(text, start, end, day)| Searched {
                text,
                start: *start,
                end: *end,
                day: *day,
            })
            .collect();
        s.hits = search_folded(&query, &items, now, today, LIMIT);
        s.at = 0;
        cx.notify();
    }

    pub(super) fn search_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.search
            && !s.hits.is_empty()
        {
            let n = s.hits.len() as isize;
            s.at = (s.at as isize + by).rem_euclid(n) as usize;
            cx.notify();
        }
    }

    /// `Enter` or a click: the event is selected, its day shown.
    pub(super) fn search_pick(
        &mut self,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = &self.search else {
            return;
        };
        let Some(hit) = s.hits.get(row.unwrap_or(s.at)) else {
            return;
        };
        let Some((o, _)) = s.events.as_ref().and_then(|e| e.get(hit.index)).cloned() else {
            return;
        };
        let day = span_of(&o, &self.zone).0.to_zoned(self.zone.clone()).date();
        if let Some(s) = self.search.take() {
            self.depart(|d| &mut d.search, s, cx);
        }
        self.go_to_day(day, cx);
        self.leave_card(&EventKey::of(&o), window, cx);
        self.selection.only(EventKey::of(&o));
        // The keyboard goes to the grid, where the event's keys work, or
        // to its open card.
        if self.ask.is_none() {
            window.focus(&self.grid_focus(), cx);
        }
        self.focus_floating_card(window, cx);
        cx.notify();
    }

    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.search.take() {
            window.focus(&s.back, cx);
            self.depart(|d| &mut d.search, s, cx);
            cx.notify();
        }
    }
}

/// When `o` is, as instants (an all-day event from the start of its first
/// day to the start of the day after its last, in `zone`).
fn span_of(o: &Occurrence, zone: &jiff::tz::TimeZone) -> (jiff::Timestamp, jiff::Timestamp) {
    match &o.time {
        EventTime::Timed { start, end, .. } => (*start, *end),
        EventTime::AllDay { start, end } => {
            let at = |d: jiff::civil::Date| {
                d.to_zoned(zone.clone())
                    .map(|z| z.timestamp())
                    .unwrap_or_default()
            };
            (at(*start), at(*end))
        }
    }
}

/// The open search, over everything.
pub fn render(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let s = view.search.as_ref()?;
    let p = palette();
    let zone = view.zone.clone();
    let first = s.at.saturating_sub(ROWS - 1);
    let mut list = div().flex().flex_col();
    let mut group: Option<Group> = None;
    if let Some(events) = &s.events {
        for (row, hit) in s.hits.iter().enumerate().skip(first).take(ROWS) {
            let Some((o, cal)) = events.get(hit.index) else {
                continue;
            };
            if group != Some(hit.group) {
                group = Some(hit.group);
                list = list.child(
                    div()
                        .px_2()
                        .pt_1()
                        .text_size(px(style::TEXT_HINT_PX))
                        .text_color(p.muted)
                        .child(hit.group.title()),
                );
            }
            let when = match &o.time {
                EventTime::Timed { start, end, .. } => {
                    let (a, b) = (start.to_zoned(zone.clone()), end.to_zoned(zone.clone()));
                    format!(
                        "{} {}–{}",
                        super::style::dates().short_year(a.date()),
                        super::style::time(&a),
                        super::style::time(&b)
                    )
                }
                EventTime::AllDay { start, .. } => {
                    format!("{} · all day", super::style::dates().short_year(*start))
                }
            };
            list = list.child(
                div()
                    .flex()
                    .gap_3()
                    .px_2()
                    .py(px(3.0))
                    .rounded(px(style::RADIUS_PX))
                    .cursor_pointer()
                    .when(row == s.at, |d| d.bg(p.selection))
                    .hover(|d| d.bg(p.hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, _, w, cx| {
                            cx.stop_propagation();
                            v.search_pick(Some(row), w, cx);
                        }),
                    )
                    .child(div().flex_1().overflow_hidden().child(style::title(o)))
                    .child(div().text_color(p.muted).child(when))
                    .child(
                        div()
                            .w(px(110.0))
                            .overflow_hidden()
                            .text_color(p.muted)
                            .child(cal.clone()),
                    ),
            );
        }
    }
    let footer = match &s.events {
        None => "Reading the events…".to_owned(),
        Some(_) if s.input.read(cx).value().trim().is_empty() => {
            "A year back and ahead · ↑↓ choose · Enter goes to it · Esc closes".to_owned()
        }
        Some(_) if s.hits.is_empty() => "No event found".to_owned(),
        Some(_) => format!(
            "{} found · ↑↓ choose · Enter goes to it · Esc closes",
            s.hits.len()
        ),
    };
    Some(
        div()
            .absolute()
            .inset_0()
            .pt(px(style::TOOLBAR_PX + 24.0))
            .flex()
            .justify_center()
            .items_start()
            .bg(hsla(0.0, 0.0, 0.0, 0.35))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                widgets::press_beside(cx, |v, w, cx| v.close_search(w, cx)),
            )
            .child(
                div()
                    .key_context(SEARCH_CONTEXT)
                    .w(px(680.0))
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.edge)
                    .rounded(px(style::RADIUS_RAISED_PX))
                    .shadow(style::raised_shadow(&p))
                    .text_size(px(style::TEXT_PX))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(Input::new(&s.input))
                    .child(list)
                    .child(
                        div()
                            .px_2()
                            .text_color(p.muted)
                            .text_size(px(style::TEXT_HINT_PX))
                            .child(footer),
                    ),
            )
            .into_any_element(),
    )
}
