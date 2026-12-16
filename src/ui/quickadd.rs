//! Quick add (`Q`): a new event typed as a sentence ("Lunch tomorrow 12",
//! "1:1 w/ alice mon 10 weekly"), read as it is typed
//! (`calzero::view::quickadd`) and shown under the field as it will be
//! created. `Enter` creates it on the default calendar: at once without
//! guests, with them after the question whether to e-mail the
//! invitations. People are found among the guests of the user's events
//! (or typed as addresses); a name nobody matches is said, not guessed.

use calzero::people::{self, Found};
use calzero::view::create::{self, DraftTime};
use calzero::view::quickadd::{self, QuickAdd};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;
use jiff::civil::Date;
use jiff::{Span, Zoned};

use super::calendar::CalendarView;
use super::style::{self, palette};
use super::widgets;

/// The key context around the field.
pub const QUICK_ADD_CONTEXT: &str = "QuickAdd";

/// The open field.
pub struct QuickAddBox {
    pub input: Entity<InputState>,
    back: FocusHandle,
    _subscription: Subscription,
}

impl super::motion::Leave for QuickAddBox {
    fn leave(&mut self) {
        self._subscription = Subscription::new(|| {});
    }
}

/// What `q` makes of the text: the time, and whom its names mean.
pub struct Reading {
    pub parsed: QuickAdd,
    pub time: Option<DraftTime>,
    pub guests: Vec<Found>,
    /// Names nobody matches.
    pub unknown: Vec<String>,
    /// Names several people match, with them.
    pub ambiguous: Vec<String>,
}

/// Whom a typed name means among the guests of the user's events.
enum Whom {
    One(Found),
    Nobody,
    Several(Vec<Found>),
}

/// The one person whose name has a word, or whose address starts with,
/// `name`; when several do, the one whose word is exactly `name`, else
/// none: an invitation never goes to a guess.
fn whom(name: &str, met: &[Found]) -> Whom {
    let n = calzero::view::search::fold(name);
    if n.chars().count() < 2 {
        return Whom::Nobody;
    }
    let words = |f: &Found| -> Vec<String> {
        let mut w: Vec<String> = f
            .name
            .as_deref()
            .map(|x| {
                calzero::view::search::fold(x)
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if let Some((local, _)) = f.email.split_once('@') {
            w.extend(
                local
                    .to_lowercase()
                    .split(['.', '_', '-', '+'])
                    .map(str::to_owned),
            );
        }
        w
    };
    let starts: Vec<&Found> = met
        .iter()
        .filter(|f| words(f).iter().any(|w| w.starts_with(&n)))
        .collect();
    match starts.as_slice() {
        [] => Whom::Nobody,
        [one] => Whom::One((*one).clone()),
        many => {
            let exact: Vec<&&Found> = many.iter().filter(|f| words(f).contains(&n)).collect();
            match exact.as_slice() {
                [one] => Whom::One((**one).clone()),
                _ => Whom::Several(many.iter().take(4).map(|f| (*f).clone()).collect()),
            }
        }
    }
}

impl CalendarView {
    /// `Q`: the field, or closed again.
    pub(super) fn open_quick_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form_or_question_open(cx) {
            return;
        }
        if self.quick_add.is_some() {
            self.close_quick_add(window, cx);
            return;
        }
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.current_focus(window));
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Lunch tomorrow 12 · 1:1 w/ alice mon 10 weekly")
        });
        let sub = cx.subscribe_in(&input, window, |v, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => v.quick_add_enter(window, cx),
            _ => {}
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        // The guests of the user's events, for the names typed.
        self.people_met_soon(cx);
        self.quick_add = Some(QuickAddBox {
            input,
            back,
            _subscription: sub,
        });
        cx.notify();
    }

    /// `Alt+L`: the text whose event was not created, in place of this one.
    pub(super) fn quick_bring_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.quick_add.as_ref().map(|b| b.input.clone()) else {
            return;
        };
        if let Some(text) = self.last_quick.take() {
            input.update(cx, |s, cx| s.set_value(text, window, cx));
            cx.notify();
        }
    }

    /// What the field's text says now.
    pub(super) fn quick_reading(&self, text: &str) -> Reading {
        let parsed = quickadd::parse(text, self.today, self.prefs.dates);
        let time = draft_time(
            &parsed,
            self.now,
            self.today,
            &self.zone,
            self.prefs.default_minutes,
        );
        let mut guests = Vec::new();
        let mut unknown = Vec::new();
        let mut ambiguous = Vec::new();
        for name in &parsed.people {
            if people::is_email(name) {
                guests.push(Found::new(name, None, people::Source::Recent));
                continue;
            }
            match whom(name, self.people_met()) {
                Whom::One(f) => guests.push(f),
                Whom::Nobody => unknown.push(name.clone()),
                Whom::Several(list) => ambiguous.push(format!(
                    "{name} ({})",
                    list.iter()
                        .map(|f| f.email.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            }
        }
        Reading {
            parsed,
            time,
            guests,
            unknown,
            ambiguous,
        }
    }

    fn quick_add_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = &self.quick_add else {
            return;
        };
        let text = b.input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        let r = self.quick_reading(&text);
        if !r.ambiguous.is_empty() {
            self.status.notice = Some(format!(
                "Who is meant? {} — type the e-mail",
                r.ambiguous.join("; ")
            ));
            cx.notify();
            return;
        }
        if !r.unknown.is_empty() {
            self.status.notice = Some(format!(
                "Nobody known as {}: type their e-mail",
                r.unknown.join(", ")
            ));
            cx.notify();
            return;
        }
        let Some(time) = r.time else {
            self.status.notice = Some("That time does not exist here".into());
            cx.notify();
            return;
        };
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
        let title = r.parsed.title.clone();
        let mut body = create::to_google(&time, &title);
        if !r.parsed.repeat.is_empty() {
            body["recurrence"] = serde_json::json!(r.parsed.repeat);
        }
        let day = match &time {
            DraftTime::Timed { start, .. } => start.date(),
            DraftTime::AllDay { start, .. } => *start,
        };
        self.close_quick_add(window, cx);
        self.go_to_day(day, cx);
        self.create_new(
            calendar,
            body,
            super::create::event_time(&time),
            title,
            &r.guests,
            None,
            Some(text),
            window,
            cx,
        );
    }

    pub(super) fn close_quick_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(b) = self.quick_add.take() {
            window.focus(&b.back, cx);
            self.depart(|d| &mut d.quick_add, b, cx);
            cx.notify();
        }
    }
}

/// When the event is: a day given and no time is all day; no day is
/// today (a time already past today is still today: the user said so);
/// neither is the next quarter hour, as `C` makes it.
pub fn draft_time(
    q: &QuickAdd,
    now: jiff::Timestamp,
    today: Date,
    zone: &jiff::tz::TimeZone,
    minutes: i64,
) -> Option<DraftTime> {
    let day = q.day.unwrap_or(today);
    if q.all_day || (q.start.is_none() && q.day_typed) {
        return Some(DraftTime::AllDay {
            start: day,
            end: day.tomorrow().ok()?,
        });
    }
    let start: Zoned = match q.start {
        Some(t) => day.to_datetime(t).to_zoned(zone.clone()).ok()?,
        // No time: the next quarter hour today, the morning of another day.
        None => match create::at_key(now, zone, day == today, day)? {
            DraftTime::Timed { start, .. } => start,
            DraftTime::AllDay { .. } => return None,
        },
    };
    let end = match q.end {
        Some(t) => {
            let mut end = day.to_datetime(t).to_zoned(zone.clone()).ok()?;
            // `22-1` ends the next day.
            if end <= start {
                end = end.checked_add(Span::new().days(1)).ok()?;
            }
            end
        }
        None => start
            .checked_add(Span::new().minutes(q.minutes.unwrap_or(minutes)))
            .ok()?,
    };
    Some(DraftTime::Timed { start, end })
}

/// The open field, with what it will create.
pub fn render(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let b = view.quick_add.as_ref()?;
    let p = palette();
    let text = b.input.read(cx).value().to_string();
    let r = view.quick_reading(&text);
    let mut preview = Vec::new();
    if !text.trim().is_empty() {
        let title = if r.parsed.title.is_empty() {
            "(no title)".to_owned()
        } else {
            r.parsed.title.clone()
        };
        preview.push(title);
        preview.push(match &r.time {
            Some(DraftTime::Timed { start, end }) if start.date() == end.date() => format!(
                "{} {}–{}",
                super::style::day(start.date()),
                super::style::time(start),
                super::style::time(end)
            ),
            // An end on another day says which.
            Some(DraftTime::Timed { start, end }) => format!(
                "{} {} – {} {}",
                super::style::day(start.date()),
                super::style::time(start),
                super::style::day(end.date()),
                super::style::time(end)
            ),
            Some(DraftTime::AllDay { start, .. }) => {
                format!("{} · all day", super::style::day(*start))
            }
            None => "a time that does not exist here".into(),
        });
        if let Some(rule) = r.parsed.repeat.first() {
            preview.push(
                rule.trim_start_matches("RRULE:FREQ=")
                    .to_lowercase()
                    .replace(";byday=", " on ")
                    .replace(',', ", "),
            );
        }
        if !r.guests.is_empty() {
            preview.push(format!(
                "with {}",
                r.guests
                    .iter()
                    .map(Found::label)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !r.unknown.is_empty() {
            preview.push(format!("who is {}?", r.unknown.join(", ")));
        }
        if !r.ambiguous.is_empty() {
            preview.push(format!("who is meant: {}?", r.ambiguous.join("; ")));
        }
    }
    let calendar = view
        .default_calendar()
        .and_then(|c| view.row(c))
        .map(|r| r.name.clone())
        .unwrap_or_default();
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
                widgets::press_beside(cx, |v, w, cx| v.close_quick_add(w, cx)),
            )
            .child(
                div()
                    .key_context(QUICK_ADD_CONTEXT)
                    .w(px(560.0))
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
                    .child(Input::new(&b.input))
                    .child(div().px_2().child(preview.join(" · ")))
                    .child(
                        div()
                            .px_2()
                            .text_color(p.muted)
                            .text_size(px(style::TEXT_HINT_PX))
                            .child(format!(
                                "On {calendar} · Enter creates{} · Esc closes",
                                if view.last_quick.is_some() {
                                    " · Alt+L brings the last one back"
                                } else {
                                    ""
                                }
                            )),
                    ),
            )
            .into_any_element(),
    )
}
