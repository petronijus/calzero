//! The form of a new event (`create.rs` opens and sends it): its title,
//! when it is, whom it is with, the call, where, what about, and how it
//! shows. Nothing goes to Google before it is created: `Enter` in the
//! title, `Ctrl+Enter` anywhere, or the button. `Tab` goes through the
//! fields; `Esc` closes a list, then goes back to the title, and from the
//! title drops the event.
//!
//! The switches have keys of their own, from any field: `Alt+A` all day,
//! `Alt+R` repeat, `Alt+C` calendar, `Alt+K` colour, `Alt+J` the call
//! (Google Meet, Microsoft Teams, none), `Alt+B` busy or free, `Alt+V`
//! visibility, `Alt+E` the emoji, `Alt+X` takes the last guest out again, `Alt+D` the last
//! attached file. `Alt+L` brings back the last one dropped, or the last one
//! Google did not take.

use calzero::people::Found;
use calzero::store::CalendarKey;
use calzero::view::create::{self, Call, DraftTime, Extras, TimeField};
use calzero::view::dates::Typing;
use calzero::view::description;
use calzero::view::emoji;
use calzero::view::panel::{
    EVENT_COLORS, Repeat, Visibility, duration_label, event_color, is_drive_link,
};
use calzero::view::prefs::CallProvider;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::NEW_EVENT_CONTEXT;
use super::calendar::CalendarView;
use super::daypick::{self, DayField};
use super::emojipick::{self, TitleOf};
use super::panel::{chip, icon, line, section};
use super::people::SearchFor;
use super::rich::{RichField, RichFieldEvent};
use super::style::{self, palette};
use super::widgets;

/// A date field's width.
const DAY_PX: f32 = 136.0;

/// The key context around the form's guest field.
pub const DRAFT_GUEST_CONTEXT: &str = "DraftGuest";

/// A field of the form, in the order `Tab` goes through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftField {
    Title,
    Day,
    Start,
    End,
    LastDay,
    Guest,
    Location,
    Description,
    Link,
    Reminders,
}

impl DraftField {
    const ALL: [DraftField; 10] = [
        DraftField::Title,
        DraftField::Day,
        DraftField::Start,
        DraftField::End,
        DraftField::LastDay,
        DraftField::Guest,
        DraftField::Location,
        DraftField::Description,
        DraftField::Link,
        DraftField::Reminders,
    ];

    fn time(self) -> Option<TimeField> {
        match self {
            DraftField::Day => Some(TimeField::Day),
            DraftField::Start => Some(TimeField::Start),
            DraftField::End => Some(TimeField::End),
            DraftField::LastDay => Some(TimeField::LastDay),
            _ => None,
        }
    }
}

/// A list to pick from, open in the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftList {
    Calendar,
    Color,
    Repeat,
}

/// A switch of the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftSwitch {
    /// The next call that can be had.
    Call,
    /// This call; again, none.
    ThisCall(Call),
    Busy,
    Visibility,
}

/// A new event the user is filling in.
pub struct Draft {
    pub time: DraftTime,
    pub calendar: CalendarKey,
    /// The title, and the emoji it starts with.
    pub input: Entity<InputState>,
    pub emoji: Option<String>,
    /// The day, the start, the end and the last day, as typed.
    times: [Entity<InputState>; 4],
    pub guest: Entity<InputState>,
    pub location: Entity<InputState>,
    pub description: Entity<RichField>,
    pub reminders: Entity<InputState>,
    /// Whom it is with; creating it then asks whether to e-mail them.
    pub guests: Vec<Found>,
    /// A Google Drive file being added, and those added.
    pub link: Entity<InputState>,
    pub links: Vec<String>,
    /// The call, when the user chose; else as the settings say.
    pub call: Option<Call>,
    pub repeat: Repeat,
    pub busy: bool,
    pub visibility: Visibility,
    pub color: Option<String>,
    /// The open list and its chosen row.
    pub list: Option<(DraftList, usize)>,
    /// Mapy.com's suggestions under the location.
    pub places: super::places::PlaceField,
    /// Why it cannot be created as it is.
    pub error: Option<String>,
    /// A complaint about the text of the guest or link field, and that
    /// text: it stays while that does (`Enter` reports a change that is
    /// none).
    complaint: Option<(String, String)>,
    /// The user set its time: adding a guest no longer trims it.
    timed: bool,
    /// It is trimmed for its guests already.
    trimmed: bool,
    /// The user typed the day it ends on.
    last_day_set: bool,
    /// What the time fields were last filled with, and the zone, clock and
    /// date format that is in.
    filled: [String; 4],
    filled_in: (TimeZone, Typing),
    pub focus: FocusHandle,
    /// Where the keyboard returns when it closes.
    pub back: FocusHandle,
    subscriptions: Vec<Subscription>,
}

impl super::motion::Leave for Draft {
    fn leave(&mut self) {
        self.subscriptions.clear();
        self.places.close();
    }
}

impl Draft {
    fn time_index(field: TimeField) -> usize {
        match field {
            TimeField::Day => 0,
            TimeField::Start => 1,
            TimeField::End => 2,
            TimeField::LastDay => 3,
        }
    }

    /// The title as Google gets it, its emoji first.
    pub fn title(&self, cx: &App) -> String {
        emoji::join(self.emoji.as_deref(), self.input.read(cx).value().trim())
    }

    /// The field of the day it starts on, or of the last.
    pub fn day_input(&self, last: bool) -> Entity<InputState> {
        self.times[if last { 3 } else { 0 }].clone()
    }

    /// The day it starts on.
    pub fn first_day(&self) -> Date {
        match &self.time {
            DraftTime::Timed { start, .. } => start.date(),
            DraftTime::AllDay { start, .. } => *start,
        }
    }

    /// Something in it is worth bringing back.
    pub fn has_content(&self, cx: &App) -> bool {
        let text = |s: &Entity<InputState>| !s.read(cx).value().trim().is_empty();
        !self.guests.is_empty()
            || self.emoji.is_some()
            || !self.links.is_empty()
            || text(&self.link)
            || text(&self.input)
            || text(&self.guest)
            || text(&self.location)
            || text(&self.reminders)
            || !self.description.read(cx).rich().text().trim().is_empty()
    }

    /// The complaint about a text that is still in its field.
    fn standing(&self, cx: &App) -> Option<(String, String)> {
        let (text, _) = self.complaint.as_ref()?;
        [&self.guest, &self.link]
            .into_iter()
            .any(|s| s.read(cx).value().trim() == text)
            .then(|| self.complaint.clone())
            .flatten()
    }

    /// What is drawn while it leaves; the draft itself is kept.
    pub fn leaving(&self) -> Self {
        Self {
            time: self.time.clone(),
            calendar: self.calendar,
            input: self.input.clone(),
            emoji: self.emoji.clone(),
            times: self.times.clone(),
            guest: self.guest.clone(),
            location: self.location.clone(),
            description: self.description.clone(),
            reminders: self.reminders.clone(),
            guests: self.guests.clone(),
            link: self.link.clone(),
            links: self.links.clone(),
            call: self.call,
            repeat: self.repeat,
            busy: self.busy,
            visibility: self.visibility,
            color: self.color.clone(),
            list: None,
            places: Default::default(),
            error: None,
            complaint: None,
            timed: self.timed,
            trimmed: self.trimmed,
            last_day_set: self.last_day_set,
            filled: self.filled.clone(),
            filled_in: self.filled_in.clone(),
            focus: self.focus.clone(),
            back: self.back.clone(),
            subscriptions: Vec::new(),
        }
    }

    /// What it has beyond its time, title and guests.
    pub fn extras(&self, cx: &App) -> Extras {
        Extras {
            location: self.location.read(cx).value().to_string(),
            // Plain while it has no marks, else HTML.
            description: description::written("", self.description.read(cx).rich()),
            reminders: self.reminders.read(cx).value().to_string(),
            repeat: self.repeat,
            busy: self.busy,
            visibility: self.visibility,
            color: self.color.clone(),
            links: self.links.clone(),
        }
    }
}

impl CalendarView {
    /// A form for `time` on `calendar` with `guests`, the keyboard in its
    /// title.
    pub(super) fn new_draft(
        &self,
        time: DraftTime,
        calendar: CalendarKey,
        guests: Vec<Found>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Draft {
        let input = |hint: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(hint))
        };
        let title = input("Title", window, cx);
        let times = ["Day", "09:00", "10:00", "Last day"].map(|hint| input(hint, window, cx));
        let typing = self.typing();
        let filled = create::time_texts(&time, &self.zone, typing);
        for (state, text) in times.iter().zip(filled.clone()) {
            state.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        let guest = input("Add a guest: name or e-mail, Enter", window, cx);
        let location = input("Add a location", window, cx);
        let link = input("Attach a Google Drive link, Enter", window, cx);
        let reminders = input("default · none · 10m, 1h email", window, cx);
        let description = cx.new(|cx| RichField::new("Add a description", window, cx).rows(2, 8));
        let mut subscriptions = Vec::new();
        for (state, field) in [
            (&title, DraftField::Title),
            (&times[0], DraftField::Day),
            (&times[1], DraftField::Start),
            (&times[2], DraftField::End),
            (&times[3], DraftField::LastDay),
            (&guest, DraftField::Guest),
            (&location, DraftField::Location),
            (&link, DraftField::Link),
            (&reminders, DraftField::Reminders),
        ] {
            subscriptions.push(cx.subscribe_in(
                state,
                window,
                move |v, _, e: &InputEvent, window, cx| v.draft_event(field, e, window, cx),
            ));
        }
        let focus = cx.focus_handle();
        let back = self.current_focus(window);
        title.update(cx, |s, cx| s.focus(window, cx));
        subscriptions.push(cx.subscribe_in(
            &description,
            window,
            |v, _, e: &RichFieldEvent, _, cx| {
                if let RichFieldEvent::Focused = e {
                    v.draft_list_close(cx);
                }
            },
        ));
        let trimmed = !guests.is_empty();
        Draft {
            time,
            calendar,
            input: title,
            emoji: None,
            times,
            guest,
            location,
            description,
            reminders,
            guests,
            link,
            links: Vec::new(),
            call: None,
            repeat: Repeat::Never,
            busy: true,
            visibility: Visibility::Default,
            color: None,
            list: None,
            places: Default::default(),
            error: None,
            complaint: None,
            timed: false,
            // Made with guests, its time came trimmed.
            trimmed,
            last_day_set: false,
            filled,
            filled_in: (self.zone.clone(), typing),
            focus,
            back,
            subscriptions,
        }
    }

    fn draft_event(
        &mut self,
        field: DraftField,
        e: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match e {
            InputEvent::Focus => self.draft_list_close(cx),
            InputEvent::Change => {
                let Some(d) = &mut self.draft else {
                    return;
                };
                if field.time().is_none() {
                    d.complaint = d.standing(cx);
                    d.error = d.complaint.as_ref().map(|c| c.1.clone());
                }
                match field {
                    DraftField::Guest => {
                        let text = d.guest.read(cx).value().to_string();
                        let except = d.guests.iter().map(|g| g.email.clone()).collect();
                        self.people_typed(SearchFor::Draft, &text, except, cx);
                    }
                    DraftField::Location => self.location_typed(cx),
                    DraftField::Day => self.day_typed(DayField::DraftFirst, cx),
                    DraftField::LastDay => self.day_typed(DayField::DraftLast, cx),
                    _ => {}
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => match field {
                DraftField::Title => self.draft_list_enter(window, cx),
                DraftField::Guest => {
                    let typed = !self.draft_text(|d| &d.guest, cx).is_empty();
                    if typed {
                        self.draft_add_guest(window, cx);
                    } else {
                        self.draft_focus(DraftField::Title, window, cx);
                    }
                }
                DraftField::Link => {
                    let typed = !self.draft_text(|d| &d.link, cx).is_empty();
                    if typed {
                        self.draft_add_link(window, cx);
                    } else {
                        self.draft_focus(DraftField::Title, window, cx);
                    }
                }
                DraftField::Location => {
                    self.take_place(window, cx);
                    self.draft_focus(DraftField::Title, window, cx);
                }
                _ => {
                    if self.draft_commit_times(window, cx) {
                        self.draft_focus(DraftField::Title, window, cx);
                    }
                }
            },
            InputEvent::Blur => match field {
                DraftField::Guest => {
                    self.people.search.take_if(|s| s.to == SearchFor::Draft);
                    cx.notify();
                }
                DraftField::Location => {
                    if let Some(d) = &mut self.draft {
                        d.places.close();
                        cx.notify();
                    }
                }
                f if f.time().is_some() => {
                    match f {
                        DraftField::Day => self.day_left(DayField::DraftFirst, window),
                        DraftField::LastDay => self.day_left(DayField::DraftLast, window),
                        _ => {}
                    }
                    self.draft_commit_times(window, cx);
                }
                _ => {}
            },
        }
    }

    /// A field has the keyboard: the list it left closes.
    fn draft_list_close(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.draft
            && d.list.take().is_some()
        {
            cx.notify();
        }
    }

    fn draft_text(&self, of: fn(&Draft) -> &Entity<InputState>, cx: &App) -> String {
        self.draft
            .as_ref()
            .map(|d| of(d).read(cx).value().trim().to_owned())
            .unwrap_or_default()
    }

    /// The time fields show the draft's time, on the views' clock and
    /// zone; those in `keep` (they do not read) stay as typed.
    fn draft_show_times(&mut self, keep: [bool; 4], window: &mut Window, cx: &mut Context<Self>) {
        let (zone, typing) = (self.zone.clone(), self.typing());
        let Some(d) = &mut self.draft else {
            return;
        };
        let texts = create::time_texts(&d.time, &zone, typing);
        for (i, text) in texts.into_iter().enumerate() {
            if !keep[i] && d.times[i].read(cx).value().as_ref() != text.as_str() {
                let shown = text.clone();
                d.times[i].update(cx, |s, cx| s.set_value(shown, window, cx));
            }
            d.filled[i] = text;
        }
        d.filled_in = (zone, typing);
    }

    /// The fields show another zone, clock or date format than the views
    /// now have.
    pub(super) fn draft_times_stale(&self) -> bool {
        self.draft.as_ref().is_some_and(|d| {
            let (zone, typing) = &d.filled_in;
            *zone != self.zone
                || typing.clock != self.prefs.clock
                || typing.dates != self.prefs.dates
        })
    }

    /// What was typed in the time fields becomes the draft's time, read in
    /// the zone and clock they were filled in. Only a field that differs
    /// from what it was filled with was typed in. `false` when one does not
    /// read: the form says so, its text stays, and the others are taken.
    pub(super) fn draft_commit_times(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let today = self.today;
        let Some(d) = &mut self.draft else {
            return true;
        };
        let (zone, mut typing) = d.filled_in.clone();
        typing.today = today;
        let all_day = matches!(d.time, DraftTime::AllDay { .. });
        let mut unread = [false; 4];
        let mut error = None;
        for field in [
            TimeField::Day,
            TimeField::Start,
            TimeField::End,
            TimeField::LastDay,
        ] {
            let i = Draft::time_index(field);
            // An all-day event has no times to read.
            if all_day && matches!(field, TimeField::Start | TimeField::End) {
                continue;
            }
            let text = d.times[i].read(cx).value().trim().to_owned();
            if text == d.filled[i] {
                continue;
            }
            match create::typed(&d.time, field, &text, &zone, typing, d.last_day_set) {
                Some(next) => {
                    d.time = next;
                    d.timed = true;
                    d.last_day_set |= field == TimeField::LastDay;
                }
                None => {
                    unread[i] = true;
                    error = error.or(Some(match field {
                        TimeField::Day => {
                            format!("“{text}” is not a day: {}, fri", typing.dates.write(today))
                        }
                        TimeField::LastDay => format!(
                            "“{text}” is not a day ({}, fri) after the start",
                            typing.dates.write(today)
                        ),
                        _ => format!("“{text}” is not a time: 09:30 or 9:30 am"),
                    }));
                }
            }
        }
        let reads = error.is_none();
        d.error = error.or_else(|| d.standing(cx).map(|c| c.1));
        self.draft_show_times(unread, window, cx);
        cx.notify();
        reads
    }

    /// The user moved, stretched or switched the draft by key; what was
    /// typed is taken already.
    pub(super) fn draft_time_set(
        &mut self,
        time: DraftTime,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self.draft_focused(window, cx);
        let all_day = matches!(time, DraftTime::AllDay { .. });
        if let Some(d) = &mut self.draft {
            d.time = time;
            d.timed = true;
            d.last_day_set &= !all_day;
        }
        self.draft_show_times([false; 4], window, cx);
        // The field goes, the keyboard does not go with it.
        if all_day && matches!(focused, Some(DraftField::Start | DraftField::End)) {
            self.draft_focus(DraftField::Day, window, cx);
        }
        cx.notify();
    }

    /// The last new event dropped, or not taken by Google, comes back; one
    /// being filled in is the last one in turn.
    pub(super) fn draft_bring_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft.is_none() {
            return;
        }
        let Some(mut last) = self.last_draft.take() else {
            return;
        };
        if let Some(now) = self.draft.take() {
            last.back = now.back.clone();
            if now.has_content(cx) {
                self.last_draft = Some(now);
            }
        }
        self.draft = Some(last);
        self.draft_show_times([false; 4], window, cx);
        self.draft_focus(DraftField::Title, window, cx);
    }

    pub(super) fn draft_focus(
        &mut self,
        field: DraftField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = &mut self.draft else {
            return;
        };
        d.list = None;
        let state = match field {
            DraftField::Title => &d.input,
            DraftField::Day => &d.times[0],
            DraftField::Start => &d.times[1],
            DraftField::End => &d.times[2],
            DraftField::LastDay => &d.times[3],
            DraftField::Guest => &d.guest,
            DraftField::Location => &d.location,
            DraftField::Link => &d.link,
            DraftField::Reminders => &d.reminders,
            DraftField::Description => {
                let text = d.description.clone();
                text.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
                return;
            }
        }
        .clone();
        state.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn draft_focused(&self, window: &Window, cx: &App) -> Option<DraftField> {
        let d = self.draft.as_ref()?;
        let on = |s: &Entity<InputState>| s.focus_handle(cx).is_focused(window);
        DraftField::ALL.into_iter().find(|f| match f {
            DraftField::Title => on(&d.input),
            DraftField::Guest => on(&d.guest),
            DraftField::Location => on(&d.location),
            DraftField::Link => on(&d.link),
            DraftField::Reminders => on(&d.reminders),
            DraftField::Description => d.description.read(cx).is_focused(window, cx),
            f => f.time().is_some_and(|t| on(&d.times[Draft::time_index(t)])),
        })
    }

    /// `Tab` and `Shift+Tab`: the next or previous field, round.
    pub(super) fn draft_tab(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &self.draft else {
            return;
        };
        let all_day = matches!(d.time, DraftTime::AllDay { .. });
        let fields: Vec<DraftField> = DraftField::ALL
            .into_iter()
            .filter(|f| !(all_day && matches!(f, DraftField::Start | DraftField::End)))
            .collect();
        let at = self
            .draft_focused(window, cx)
            .and_then(|f| fields.iter().position(|x| *x == f));
        let next = match at {
            Some(i) => (i as isize + by).rem_euclid(fields.len() as isize) as usize,
            None => 0,
        };
        // A window that is not active sends no blur: taken here as well.
        self.draft_commit_times(window, cx);
        self.draft_focus(fields[next], window, cx);
    }

    /// `Esc` in the form: the open list, then back to the title, then out.
    pub(super) fn draft_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft.is_none() {
            return;
        }
        let listing = self.draft.as_mut().is_some_and(|d| d.list.take().is_some());
        let searching = self
            .people
            .search
            .take_if(|s| s.to == SearchFor::Draft)
            .is_some();
        if listing {
            self.draft_focus(DraftField::Title, window, cx);
        } else if searching {
            cx.notify();
        } else if self.draft_focused(window, cx) == Some(DraftField::Title) {
            self.cancel_draft(window, cx);
        } else {
            self.draft_focus(DraftField::Title, window, cx);
        }
    }

    /// `Enter` in the guest field: whom it means becomes a guest.
    pub(super) fn draft_add_guest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.draft_text(|d| &d.guest, cx);
        let found = self.people_pick(SearchFor::Draft, &typed);
        // What was typed as its time counts first; a field that does not
        // read keeps its text, and the form its complaint.
        self.draft_commit_times(window, cx);
        let (late, early) = (self.prefs.start_late, self.prefs.end_early);
        let Some(d) = &mut self.draft else {
            return;
        };
        let Some(found) = found else {
            let why = format!("“{typed}” is nobody known and not an e-mail address");
            d.error = Some(why.clone());
            d.complaint = Some((typed, why));
            cx.notify();
            return;
        };
        let field = d.guest.clone();
        if !d
            .guests
            .iter()
            .any(|g| g.email.eq_ignore_ascii_case(&found.email))
        {
            // With its first guest it is a meeting: it starts late and
            // ends early as the settings say, unless its time was set.
            if !d.trimmed && !d.timed {
                d.time = create::trimmed(d.time.clone(), late, early);
                d.trimmed = true;
            }
            d.guests.push(found.clone());
        }
        field.update(cx, |s, cx| s.set_value("", window, cx));
        self.draft_commit_times(window, cx);
        self.identify(vec![found.email], cx);
        cx.notify();
    }

    /// A click on a suggestion.
    pub(super) fn draft_pick_guest(
        &mut self,
        i: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.people_choose(i) {
            self.draft_add_guest(window, cx);
            self.draft_focus(DraftField::Guest, window, cx);
        }
    }

    /// Guest `i` (the last one for `None`) is taken out again.
    pub(super) fn draft_remove_guest(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.draft {
            match i {
                Some(i) if i < d.guests.len() => {
                    d.guests.remove(i);
                }
                Some(_) => {}
                None => {
                    d.guests.pop();
                }
            }
            cx.notify();
        }
    }

    /// What is typed as a link is attached (nothing typed is fine). `false`
    /// when Google would not keep it: the form says so, the text stays.
    pub(super) fn draft_add_link(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let typed = self.draft_text(|d| &d.link, cx);
        let Some(d) = &mut self.draft else {
            return true;
        };
        if typed.is_empty() {
            return true;
        }
        if !is_drive_link(&typed) {
            let why = format!(
                "Google attaches only Google Drive links; “{typed}” can go in the description"
            );
            d.error = Some(why.clone());
            d.complaint = Some((typed, why));
            cx.notify();
            return false;
        }
        if !d.links.contains(&typed) {
            d.links.push(typed);
        }
        let field = d.link.clone();
        field.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
        true
    }

    /// Attached file `i` (the last one for `None`) is taken out again.
    pub(super) fn draft_remove_link(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.draft {
            let i = i.or(d.links.len().checked_sub(1));
            if let Some(i) = i.filter(|i| *i < d.links.len()) {
                d.links.remove(i);
            }
            cx.notify();
        }
    }

    /// The call creating the draft makes too.
    pub(super) fn draft_call(&self, cx: &App) -> Call {
        self.draft.as_ref().map_or(Call::None, |d| {
            let (location, description) = (
                d.location.read(cx).value().to_string(),
                d.description.read(cx).rich().text().to_owned(),
            );
            let has_call = self.call_typed(&[location.as_str(), description.as_str()]);
            self.call_for(d.calendar, d.call, !d.guests.is_empty(), has_call)
        })
    }

    pub(super) fn draft_switch(&mut self, switch: DraftSwitch, cx: &mut Context<Self>) {
        const NO_MEET: &str = "this calendar's events cannot have Google Meet";
        let call = self.draft_call(cx);
        let meet = self
            .draft
            .as_ref()
            .and_then(|d| self.row(d.calendar))
            .is_some_and(|r| r.allows_meet);
        let teams = self.microsoft.is_some();
        let Some(cal) = self.draft.as_ref().map(|d| d.calendar) else {
            return;
        };
        let preferred = self.preferred_call(cal);
        let Some(d) = &mut self.draft else {
            return;
        };
        match switch {
            DraftSwitch::Call => {
                let next = call.next(&self.calls, preferred, meet, teams);
                d.call = Some(next);
                // Not the one the settings prefer: why.
                d.error = match preferred {
                    CallProvider::Teams if !teams && call == Call::None => {
                        Some(super::create::NO_TEAMS.into())
                    }
                    CallProvider::Meet if !meet && call == Call::None => Some(NO_MEET.into()),
                    _ => None,
                };
            }
            DraftSwitch::ThisCall(c) if c == call => d.call = Some(Call::None),
            DraftSwitch::ThisCall(Call::Meet) if !meet => d.error = Some(NO_MEET.into()),
            DraftSwitch::ThisCall(Call::Teams) if !teams => {
                d.error = Some(super::create::NO_TEAMS.into());
            }
            DraftSwitch::ThisCall(c) => {
                d.call = Some(c);
                d.error = None;
            }
            DraftSwitch::Busy => d.busy = !d.busy,
            DraftSwitch::Visibility => d.visibility = d.visibility.next(),
        }
        cx.notify();
    }

    /// The calendars a new event can go to.
    fn draft_calendars(&self) -> Vec<CalendarKey> {
        self.snapshot
            .rows
            .iter()
            .filter(|r| r.can_write)
            .map(|r| r.key)
            .collect()
    }

    /// `Alt+C`, `Alt+K`, `Alt+R`: the list, at what is set; again closes it.
    pub(super) fn draft_open_list(
        &mut self,
        list: DraftList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .draft
            .as_ref()
            .is_some_and(|d| d.list.is_some_and(|(l, _)| l == list))
        {
            self.draft_focus(DraftField::Title, window, cx);
            return;
        }
        self.draft_commit_times(window, cx);
        let calendars = self.draft_calendars();
        let Some(d) = &mut self.draft else {
            return;
        };
        let at = match list {
            DraftList::Calendar => calendars.iter().position(|k| *k == d.calendar),
            DraftList::Color => d
                .color
                .as_deref()
                .and_then(|c| EVENT_COLORS.iter().position(|x| x.0 == c))
                .map(|i| i + 1),
            DraftList::Repeat => Repeat::ALL.iter().position(|r| *r == d.repeat),
        };
        d.list = Some((list, at.unwrap_or(0)));
        let focus = d.focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn draft_list_items(&self, list: DraftList) -> Vec<(String, Option<Hsla>)> {
        let p = palette();
        match list {
            DraftList::Calendar => self
                .draft_calendars()
                .into_iter()
                .filter_map(|k| self.row(k))
                .map(|r| {
                    (
                        calendar_label(&r.name, &r.account),
                        Some(style::color(r.color, p.fallback_event)),
                    )
                })
                .collect(),
            DraftList::Color => std::iter::once(("Calendar's colour".to_owned(), None))
                .chain(
                    EVENT_COLORS
                        .iter()
                        .map(|c| (c.1.to_owned(), Some(style::event_color(c.2)))),
                )
                .collect(),
            DraftList::Repeat => {
                let day = self.draft.as_ref().map_or(self.today, Draft::first_day);
                Repeat::ALL
                    .iter()
                    .map(|r| (r.label(day, self.prefs.dates), None))
                    .collect()
            }
        }
    }

    pub(super) fn draft_list_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some((list, at)) = self.draft.as_ref().and_then(|d| d.list) else {
            return;
        };
        let n = self.draft_list_items(list).len() as isize;
        if n > 0
            && let Some(d) = &mut self.draft
        {
            d.list = Some((list, (at as isize + by).rem_euclid(n) as usize));
            cx.notify();
        }
    }

    /// `Enter` in a list takes its row; on the form itself, with no list,
    /// it creates the event.
    pub(super) fn draft_list_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.draft.as_ref().and_then(|d| d.list) {
            Some((list, at)) => self.draft_list_take(list, at, window, cx),
            None => self.submit_draft(window, cx),
        }
    }

    fn draft_list_take(
        &mut self,
        list: DraftList,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let calendar = self.draft_calendars().get(at).copied();
        if let Some(d) = &mut self.draft {
            match list {
                DraftList::Calendar => d.calendar = calendar.unwrap_or(d.calendar),
                DraftList::Color => {
                    d.color = at
                        .checked_sub(1)
                        .and_then(|i| EVENT_COLORS.get(i))
                        .map(|c| c.0.to_owned());
                }
                DraftList::Repeat => {
                    d.repeat = Repeat::ALL.get(at).copied().unwrap_or(d.repeat);
                }
            }
        }
        self.draft_focus(DraftField::Title, window, cx);
    }
}

/// A calendar and whose it is; an account's own is named as the account.
fn calendar_label(name: &str, account: &str) -> String {
    if name == account {
        name.to_owned()
    } else {
        format!("{name} · {account}")
    }
}

/// A Drive link without what says nothing of the file; `?id=` names it.
fn short_link(url: &str) -> &str {
    let url = url.trim_start_matches("https://");
    let url = url.split('#').next().unwrap_or(url);
    match url.split_once('?') {
        Some((path, query)) if !query.split('&').any(|q| q.starts_with("id=")) => path,
        _ => url,
    }
}

/// The form, while one is open.
pub fn panel(
    view: &CalendarView,
    window: &Window,
    cx: &mut Context<CalendarView>,
) -> Option<AnyElement> {
    let d = view.draft.as_ref()?;
    let p = palette();
    let row = view.row(d.calendar);
    let calendar = row.map_or_else(String::new, |r| calendar_label(&r.name, &r.account));
    let calendar_color = style::color(row.and_then(|r| r.color), p.fallback_event);
    let color = d
        .color
        .as_deref()
        .and_then(event_color)
        .map_or(calendar_color, style::event_color);
    let color_name = d
        .color
        .as_deref()
        .and_then(|c| EVENT_COLORS.iter().find(|x| x.0 == c))
        .map_or("Calendar's colour", |c| c.1);
    let allows_meet = row.is_some_and(|r| r.allows_meet);
    let call = view.draft_call(cx);
    let all_day = matches!(d.time, DraftTime::AllDay { .. });
    let length = match &d.time {
        DraftTime::Timed { start, end } => {
            duration_label((end.timestamp().as_second() - start.timestamp().as_second()) / 60)
        }
        DraftTime::AllDay { start, end } => start
            .until(*end)
            .map(|s| duration_label(i64::from(s.get_days()) * 24 * 60))
            .unwrap_or_default(),
    };
    // The zone the times are in, when it is not the system's (travel, or
    // another primary zone), so 09:00 is not misread.
    let zone = match (view.zone.iana_name(), view.system_zone.iana_name()) {
        (Some(zone), system) if Some(zone) != system && !all_day => Some(zone.replace('_', " ")),
        _ => None,
    };
    let list = |of: DraftList, cx: &mut Context<CalendarView>| {
        let (_, at) = d.list.filter(|(l, _)| *l == of)?;
        Some(
            div()
                .ml(px(26.0))
                .flex()
                .flex_col()
                .border_1()
                .border_color(p.border)
                .rounded(px(style::RADIUS_PX))
                .children(view.draft_list_items(of).into_iter().enumerate().map(
                    |(i, (label, dot))| {
                        div()
                            .id(("draft-list", i))
                            .debug_selector(move || format!("draft-list-{i}"))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py(px(2.0))
                            .cursor_pointer()
                            .hover(|e| e.bg(p.hover))
                            .when(i == at, |e| e.bg(p.selection))
                            .when_some(dot, |e, c| e.child(widgets::dot(c)))
                            .child(label)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, _, w, cx| {
                                    w.prevent_default();
                                    cx.stop_propagation();
                                    v.draft_list_take(of, i, w, cx);
                                }),
                            )
                    },
                )),
        )
    };
    let repeat_list = list(DraftList::Repeat, cx);
    let calendar_list = list(DraftList::Calendar, cx);
    let color_list = list(DraftList::Color, cx);

    let when = section(&p)
        .child(line(
            &p,
            "clock",
            "",
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().w(px(DAY_PX)).children(daypick::field(
                    view,
                    DayField::DraftFirst,
                    window,
                    cx,
                )))
                .when(!all_day, |e| {
                    e.child(div().w(px(76.0)).child(Input::new(&d.times[1])))
                })
                .child(icon("arrow-right", p.faint))
                .when(!all_day, |e| {
                    e.child(div().w(px(76.0)).child(Input::new(&d.times[2])))
                })
                .child(div().w(px(DAY_PX)).children(daypick::field(
                    view,
                    DayField::DraftLast,
                    window,
                    cx,
                ))),
        ))
        .children(
            daypick::calendar(
                view,
                [DayField::DraftFirst, DayField::DraftLast],
                window,
                cx,
            )
            .map(|c| c.ml(px(26.0))),
        )
        .children(zone.map(|z| line(&p, "globe", "", div().text_color(p.muted).child(z))))
        .child(line(
            &p,
            "repeat",
            "Alt+R · Alt+A",
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(chip(
                    &p,
                    d.repeat.label(d.first_day(), view.prefs.dates),
                    cx,
                    |v, w, cx| v.draft_open_list(DraftList::Repeat, w, cx),
                ))
                .child(chip(
                    &p,
                    if all_day { "Make it timed" } else { "All day" }.into(),
                    cx,
                    |v, w, cx| v.adjust_draft(super::create::Adjust::AllDay, w, cx),
                ))
                .child(div().ml_1().text_color(p.muted).child(length)),
        ))
        .children(repeat_list);

    let mut people = section(&p);
    if !d.guests.is_empty() {
        people = people.child(line(
            &p,
            "users",
            "Alt+X",
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(d.guests.iter().enumerate().map(|(i, g)| {
                    div()
                        .debug_selector(move || format!("draft-guest-{i}"))
                        .child(chip(
                            &p,
                            format!("{}  ×", g.label()),
                            cx,
                            move |v, _, cx| v.draft_remove_guest(Some(i), cx),
                        ))
                })),
        ));
    }
    people = people.child(line(
        &p,
        "user-plus",
        "",
        div()
            .key_context(DRAFT_GUEST_CONTEXT)
            .child(Input::new(&d.guest)),
    ));
    if let Some(list) = super::people::suggestions_to_click(view, &p, cx) {
        people = people.child(list.ml(px(26.0)));
    }
    if !d.guests.is_empty() {
        people = people.child(
            div()
                .ml(px(26.0))
                .text_size(px(style::TEXT_SMALL_PX))
                .text_color(p.muted)
                .child("Creating it asks whether to e-mail invitations"),
        );
    }
    people = people.child(line(
        &p,
        "video",
        "Alt+J",
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(
                view.calls
                    .providers()
                    .into_iter()
                    .map(|provider| (Call::from(provider), view.calls.name(provider)))
                    .filter(|(c, _)| match c {
                        Call::Meet => allows_meet,
                        Call::Teams => view.ms_ops.configured() || call == Call::Teams,
                        _ => true,
                    })
                    .map(|(c, name)| {
                        chip(
                            &p,
                            if c == call {
                                format!("With {name}  ×")
                            } else {
                                format!("Add {name}")
                            },
                            cx,
                            move |v, _, cx| v.draft_switch(DraftSwitch::ThisCall(c), cx),
                        )
                        .when(c == call, |e| e.bg(p.selection))
                        .debug_selector(move || format!("draft-call-{c:?}"))
                    }),
            )
            .when(!allows_meet, |e| {
                e.child(
                    div()
                        .text_color(p.muted)
                        .child("No Google Meet in this calendar"),
                )
            }),
    ));

    let mut what = section(&p)
        .child(line(
            &p,
            "map-pin",
            "",
            div()
                .key_context(super::places::LOCATION_FIELD_CONTEXT)
                .child(Input::new(&d.location)),
        ))
        .children(super::places::list_of(&d.places, &p, cx))
        .child(line(&p, "text-align-start", "", d.description.clone()));
    if !d.links.is_empty() {
        what =
            what.child(line(
                &p,
                "paperclip",
                "Alt+D",
                div().flex().flex_col().items_start().gap_1().children(
                    d.links.iter().enumerate().map(|(i, url)| {
                        chip(
                            &p,
                            format!("×  {}", short_link(url)),
                            cx,
                            move |v, _, cx| v.draft_remove_link(Some(i), cx),
                        )
                        .max_w_full()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .debug_selector(move || format!("draft-link-{i}"))
                    }),
                ),
            ));
    }
    what = what.child(line(&p, "link", "", Input::new(&d.link)));

    let how = section(&p)
        .child(line(
            &p,
            "calendar-days",
            "Alt+C",
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(widgets::dot(calendar_color))
                .child(
                    chip(&p, calendar, cx, |v, w, cx| {
                        v.draft_open_list(DraftList::Calendar, w, cx)
                    })
                    .min_w_0()
                    .whitespace_nowrap()
                    .text_ellipsis(),
                ),
        ))
        .children(calendar_list)
        .child(line(
            &p,
            "palette",
            "Alt+K",
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(widgets::dot(color))
                .child(chip(&p, color_name.into(), cx, |v, w, cx| {
                    v.draft_open_list(DraftList::Color, w, cx)
                })),
        ))
        .children(color_list)
        .child(line(
            &p,
            "eye",
            "Alt+B · Alt+V",
            div()
                .flex()
                .gap_1()
                .child(chip(
                    &p,
                    if d.busy { "Busy" } else { "Free" }.into(),
                    cx,
                    |v, _, cx| v.draft_switch(DraftSwitch::Busy, cx),
                ))
                .child(chip(
                    &p,
                    match d.visibility {
                        Visibility::Default => "Default visibility",
                        Visibility::Public => "Public",
                        Visibility::Private => "Private",
                    }
                    .into(),
                    cx,
                    |v, _, cx| v.draft_switch(DraftSwitch::Visibility, cx),
                )),
        ))
        .child(line(&p, "bell", "", Input::new(&d.reminders)));

    let room = f32::from(window.viewport_size().height) - style::TOOLBAR_PX - 24.0;
    Some(
        div()
            .key_context(NEW_EVENT_CONTEXT)
            .track_focus(&d.focus)
            .absolute()
            .inset_0()
            .pt(px(style::TOOLBAR_PX + 8.0))
            .flex()
            .justify_center()
            .items_start()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                // `Alt+L` brings back what was filled in.
                widgets::press_beside(cx, |v, w, cx| v.cancel_draft(w, cx)),
            )
            .child(
                widgets::dialog(&p, &d.input.focus_handle(cx))
                    .max_h(px(room.max(200.0)))
                    .text_size(px(style::TEXT_PX))
                    .child(widgets::heading("New event"))
                    .child(
                        div()
                            .id("draft-fields")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .children(emojipick::title(view, TitleOf::Draft, window, cx))
                            .children(emojipick::picker(view, TitleOf::Draft, window, cx))
                            .child(when)
                            .child(people)
                            .child(what)
                            .child(how),
                    )
                    .when_some(d.error.clone(), |e, why| {
                        e.child(div().flex_none().text_color(p.warning).child(why))
                    })
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(style::TEXT_HINT_PX))
                                    .text_color(p.muted)
                                    .child(
                                        "Tab fields · Alt+E emoji · Alt+↑/↓ move · Ctrl+↑/↓ length",
                                    ),
                            )
                            .when(view.last_draft.is_some(), |e| {
                                e.child(widgets::button(
                                    "draft-back",
                                    "Bring back the last",
                                    "Alt+L",
                                    &p,
                                    cx,
                                    |v, w, cx| v.draft_bring_back(w, cx),
                                ))
                            })
                            .child(widgets::button(
                                "draft-save",
                                "Create",
                                "Ctrl+Enter",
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
