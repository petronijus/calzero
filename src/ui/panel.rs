//! The event panel: every field of the selected event, on the right of
//! the grid. `Enter` (or a double click) opens it for the selected event;
//! the `E` chords open it at one field (`E T` title, `E D` day, `E S`
//! start, `E Q` end, `E Z` time zone, `E A` all day, `E R` repeat, `E C`
//! calendar and colour, `E P` guests, `E J` video call, `E L` location,
//! `E K` links, `E W` description, `E H` reminders, `E B` busy or free,
//! `E V` visibility, `E Y`/`E N`/`E M` answer yes/no/maybe, `E E` e-mail
//! the guests, `E O` open in Google Calendar); `Ctrl+J` joins the call. In
//! the card itself the letters work without `E` (`I` e-mails the guests).
//!
//! Each field goes to Google on its own when it is left or `Enter` is
//! pressed in it, as one patch of that field (`calzero::view::panel`),
//! through the same path as a drag (`edit.rs`): the organiser's copy,
//! asking first for a series or guests, shown at once, `Ctrl+Z` takes it
//! back. Adding or removing a guest always asks whether to e-mail them.
//! `Esc` leaves a field, a second `Esc` closes the panel.

use calzero::event::EventTime;
use calzero::google::write::{SendUpdates, new_event_id};
use calzero::sync::poller::WriteOp;
use calzero::view::calls::{self, CallChoice, Intent};
use calzero::view::create::TimeField;
use calzero::view::dates::Typing;
use calzero::view::description::{self, Rich};
use calzero::view::edit::{self, Target};
use calzero::view::emoji;
use calzero::view::occurrence::Occurrence;
use calzero::view::panel::{
    self as fields, Details, EVENT_COLORS, Repeat, Visibility, reminders_text,
};
use calzero::view::prefs::CallProvider;
use calzero::view::selection::EventKey;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::calendar::CalendarView;
use super::daypick::{self, DayField};
use super::edit::{FieldEdit, Planned, Shown, title_of};
use super::emojipick::{self, TitleOf};
use super::rich::{RichField, RichFieldEvent};
use super::style::{self, Palette, palette};
use super::widgets;
use super::{
    CopyEvents, CutEvents, DeleteEvents, DeleteEventsAtOnce, DuplicateEvents, EventsDayEarlier,
    EventsDayLater, EventsEarlier, EventsLater, EventsLonger, EventsShorter, ExportEvents,
    GuestOverlay, JoinCall, PANEL_CONTEXT,
};

/// The panel's width.
pub const PANEL_PX: f32 = 380.0;
/// The height of an event's illustration.
const ART_PX: f32 = 124.0;

/// A field of the panel, as the chords name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Day,
    Start,
    End,
    Zone,
    Location,
    Guest,
    Link,
    Reminders,
    Repeat,
    Description,
    /// The emoji its title starts with.
    Emoji,
    LastDay,
}

impl Field {
    fn time(self) -> Option<TimeField> {
        match self {
            Field::Day => Some(TimeField::Day),
            Field::Start => Some(TimeField::Start),
            Field::End => Some(TimeField::End),
            Field::LastDay => Some(TimeField::LastDay),
            _ => None,
        }
    }
}

/// A list to pick from, open under its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelList {
    Calendar(usize),
    Color(usize),
    Repeat(usize),
    /// The calls (`E J`); none is chosen yet on an event that has one.
    Call(Option<usize>),
}

/// The open panel.
pub struct EventPanel {
    pub key: EventKey,
    /// Its calendar's name, as it was when the panel opened.
    pub calendar: String,
    /// The event's JSON (its master's for a generated instance), once read.
    pub raw: Option<Value>,
    pub details: Details,
    /// Where changes go; `Err` says why it can only be looked at.
    pub target: Result<Target, edit::Refused>,
    pub focus: FocusHandle,
    back: FocusHandle,
    pub title: Entity<InputState>,
    /// The emoji the title starts with; the field has the rest.
    pub emoji: Option<String>,
    /// The title the two were last filled with.
    filled_title: String,
    /// What the zone field was last filled with.
    filled_zone: String,
    pub day: Entity<InputState>,
    pub start: Entity<InputState>,
    pub end: Entity<InputState>,
    /// The day it ends on.
    pub last: Entity<InputState>,
    /// What the day, start, end and last day were last filled with, and the
    /// zone, clock and date format that is in.
    pub filled: [String; 4],
    filled_in: (TimeZone, Typing),
    pub zone: Entity<InputState>,
    pub location: Entity<InputState>,
    pub guest: Entity<InputState>,
    pub link: Entity<InputState>,
    pub reminders: Entity<InputState>,
    pub repeat: Entity<InputState>,
    /// The note sent with the account's answer.
    pub note: Entity<InputState>,
    /// The answer `Enter` in the note field sends (`E Shift+Y/N/M`).
    pub note_for: Option<&'static str>,
    /// The guest `↑`/`↓` in the guest field chose, for `Alt+O`
    /// (optional) and `Alt+X` (remove).
    pub guest_at: Option<usize>,
    pub description: Entity<RichField>,
    pub picker: Option<PanelList>,
    /// The window its fields are in.
    window: AnyWindowHandle,
    /// Texts a change other than typing put into the location and the
    /// description: what the field shows as long as it is not typed over.
    put: Put,
    /// The calls the open list shows.
    offered: Vec<CallChoice>,
    /// The call the event had when they were offered.
    offered_on: Option<calls::Current>,
    /// A chord's action waiting for the JSON.
    pub waiting: Option<PanelAction>,
    /// Where the event was clicked: a floating panel sits beside it.
    pub anchor: Option<Point<Pixels>>,
    /// Every guest listed, not the first few.
    pub all_guests: bool,
    /// The field for a note with the answer is shown.
    pub note_open: bool,
    /// Mapy.com's suggestions under the location field.
    pub places: super::places::PlaceField,
    _subscriptions: Vec<Subscription>,
    _load: Option<Task<()>>,
    /// The event read again from the store after Google answered a change.
    _reread: Option<Task<()>>,
}

/// The event's JSON as stored: the occurrence's own, else its series'.
async fn read_raw(
    library: super::data::Library,
    cal: calzero::store::CalendarKey,
    id: String,
    master: Option<String>,
) -> Option<Value> {
    library.raw_of(cal, &id, master.as_deref())
}

impl super::motion::Leave for EventPanel {
    fn leave(&mut self) {
        self._subscriptions.clear();
        self._load = None;
        self._reread = None;
        self.places.close();
    }
}

/// What the location and the description fields were given by other than
/// typing.
#[derive(Clone, Default)]
struct Put {
    location: Option<String>,
    description: Option<Rich>,
}

const TIME_FIELDS: [TimeField; 4] = [
    TimeField::Day,
    TimeField::Start,
    TimeField::End,
    TimeField::LastDay,
];

/// What the zone field shows for `time`.
fn zone_text(time: &EventTime) -> String {
    match time {
        EventTime::Timed { start_zone, .. } => start_zone.clone().unwrap_or_default(),
        EventTime::AllDay { .. } => String::new(),
    }
}

/// Its place in [`EventPanel`]'s `filled`.
fn time_index(of: TimeField) -> usize {
    match of {
        TimeField::Day => 0,
        TimeField::Start => 1,
        TimeField::End => 2,
        TimeField::LastDay => 3,
    }
}

impl EventPanel {
    /// The title as the card has it now, its emoji first.
    pub fn shown_title(&self, cx: &App) -> String {
        emoji::join(self.emoji.as_deref(), self.title.read(cx).value().trim())
    }

    fn time_input(&self, of: TimeField) -> &Entity<InputState> {
        match of {
            TimeField::Day => &self.day,
            TimeField::Start => &self.start,
            TimeField::End => &self.end,
            TimeField::LastDay => &self.last,
        }
    }

    /// The location and the description fields that still show `shown`
    /// show what the event has now; one typed in keeps its text.
    fn put_texts(&mut self, shown: Put, cx: &mut Context<CalendarView>) {
        let Put {
            location: was_location,
            description: was_description,
        } = shown;
        let now = &self.details;
        if was_location.is_some_and(|w| w.trim() == self.location.read(cx).value().trim())
            && now.location.trim() != self.location.read(cx).value().trim()
        {
            let (field, text) = (self.location.clone(), now.location.clone());
            self.put.location = Some(text.clone());
            let window = self.window;
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    field.update(cx, |s, cx| s.set_value(text, window, cx));
                });
            });
        }
        let shows = self.description.read(cx).rich().clone();
        if was_description.is_some_and(|w| w.same_as(&shows)) && !now.description.same_as(&shows) {
            let (field, rich) = (self.description.clone(), now.description.clone());
            self.put.description = Some(rich.clone());
            let window = self.window;
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    field.update(cx, |s, cx| s.set(rich, window, cx));
                });
            });
        }
    }
}

impl CalendarView {
    /// `Enter` on the grid: the panel of the one selected event.
    pub(super) fn open_selected(
        &mut self,
        field: Option<Field>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.meant_event(window, cx) else {
            return;
        };
        if self.panel.as_ref().is_none_or(|p| p.key != key) {
            self.open_panel(key.clone(), window, cx);
        }
        // Its event is not loaded: another one's card is not meant.
        let Some(p) = self.panel.as_ref().filter(|p| p.key == key) else {
            cx.notify();
            return;
        };
        match field {
            Some(f) => self.focus_field(f, window, cx),
            None => window.focus(&p.focus.clone(), cx),
        }
        cx.notify();
    }

    /// The event a key means: in the card its own, whatever is selected.
    fn meant_event(&self, window: &Window, cx: &App) -> Option<EventKey> {
        self.panel
            .as_ref()
            .filter(|p| p.focus.contains_focused(window, cx))
            .map(|p| p.key.clone())
            .or_else(|| self.selection.last().cloned())
    }

    /// What acts on the selected events, pressed in the card: on its event
    /// alone. The action goes on to the view.
    fn select_card(&mut self, cx: &mut Context<Self>) {
        // Its event is gone (deleted, cut): nothing is meant.
        if let Some(p) = &self.panel
            && self.shown(&p.key).is_some()
        {
            self.selection.only(p.key.clone());
            cx.propagate();
        }
    }

    /// Another event than `key` is turned to: a floating card that shows
    /// one closes, so no key goes to an event the user has left.
    pub(super) fn leave_card(
        &mut self,
        key: &EventKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.prefs.panel_docked && self.panel.as_ref().is_some_and(|p| p.key != *key) {
            self.close_panel(window, cx);
        }
    }

    /// The card floats over the days: it has the keyboard until it closes.
    pub(super) fn focus_floating_card(&self, window: &mut Window, cx: &mut Context<Self>) {
        // A question has it first.
        if self.ask.is_some() {
            return;
        }
        if let Some(p) = self.panel.as_ref().filter(|_| !self.prefs.panel_docked) {
            window.focus(&p.focus.clone(), cx);
        }
    }

    /// A click on an event: its panel, beside the point clicked when it
    /// floats; floating, it has the keyboard, docked beside the days it
    /// leaves it there.
    pub(super) fn open_panel_at(
        &mut self,
        key: EventKey,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel.as_ref().is_none_or(|p| p.key != key) {
            self.open_panel(key, window, cx);
            window.focus(&self.grid_focus(), cx);
        }
        self.focus_floating_card(window, cx);
        if let Some(p) = &mut self.panel {
            p.anchor = Some(at);
        }
        cx.notify();
    }

    /// The panel docked at the right, or floating (its header button); with
    /// none open, how the next one opens. The keyboard moves only between
    /// the days and the card itself: a floating card takes it from the days,
    /// a docked one gives it back; a field or a dialog that has it keeps it.
    pub(super) fn toggle_panel_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.panel_docked = !self.prefs.panel_docked;
        let from_grid = self.grid_focus().is_focused(window);
        match &self.panel {
            Some(p) if self.prefs.panel_docked => {
                if p.picker.is_none() && p.focus.is_focused(window) {
                    window.focus(&self.grid_focus(), cx);
                }
            }
            Some(_) if from_grid => self.focus_floating_card(window, cx),
            Some(_) => {}
            None => {
                self.status.notice = Some(
                    if self.prefs.panel_docked {
                        "Events open docked at the right"
                    } else {
                        "Events open in a floating card"
                    }
                    .into(),
                );
            }
        }
        self.prefs_changed(cx);
    }

    /// `Ctrl+Shift+B`. From the days it means what is selected there: a
    /// docked panel of another event shows the selected one as it floats
    /// (closes for several), so no key goes to an event the user has left.
    pub(super) fn toggle_panel_dock_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.panel_docked && self.grid_focus().is_focused(window) {
            let other = self.panel.as_ref().is_some_and(|p| {
                let keys = self.selection.keys();
                !keys.is_empty() && keys != [p.key.clone()]
            });
            if other {
                match self.selection.keys() {
                    [key] => {
                        let key = key.clone();
                        self.open_panel(key, window, cx);
                        window.focus(&self.grid_focus(), cx);
                    }
                    _ => self.close_panel(window, cx),
                }
            }
        }
        self.toggle_panel_dock(window, cx);
    }

    /// Where a floating panel goes: beside the day column of the point
    /// clicked (right of it, else left), the whole height of the window
    /// under the toolbar. Left, top and height, in window pixels.
    fn card_box(&self, window: &Window) -> (f32, f32, f32) {
        let (vw, vh) = (
            f32::from(window.viewport_size().width),
            f32::from(window.viewport_size().height),
        );
        let gap = 8.0;
        let w = PANEL_PX;
        let top_min = style::TOOLBAR_PX + gap;
        // Clicked: beside the column clicked. Opened from the keyboard:
        // beside the event's day.
        let x = match self.panel.as_ref().and_then(|p| p.anchor) {
            Some(at) => f32::from(at.x),
            None => {
                let day = self
                    .panel
                    .as_ref()
                    .and_then(|p| self.shown(&p.key))
                    .map(|o| o.start(&self.zone).to_zoned(self.zone.clone()).date());
                let column = day.and_then(|d| self.column_bounds.borrow().get(&d).copied());
                match column {
                    Some(b) => f32::from(b.origin.x + b.size.width / 2.0),
                    None => return (vw - w - 2.0 * gap, top_min, vh - top_min - gap),
                }
            }
        };
        let sidebar = self.sidebar_px();
        let time_grid = self.period.kind().is_time_grid();
        let grid_left = sidebar + if time_grid { self.gutter_px() } else { 0.0 };
        let columns = if time_grid {
            self.period.days().len().max(1) as f32
        } else {
            7.0
        };
        let grid_w = self.content_width(window) - if time_grid { self.gutter_px() } else { 0.0 };
        let col_w = (grid_w / columns).max(1.0);
        let i = ((x - grid_left) / col_w).floor().clamp(0.0, columns - 1.0);
        // The day columns as last drawn, where there are; else worked out.
        let (col_l, col_r) = self
            .column_bounds
            .borrow()
            .values()
            .map(|b| (f32::from(b.origin.x), f32::from(b.origin.x + b.size.width)))
            .find(|(l, r)| *l <= x && x < *r)
            .unwrap_or((grid_left + i * col_w, grid_left + (i + 1.0) * col_w));
        let left = if col_r + gap + w <= vw - gap {
            col_r + gap
        } else if col_l - gap - w >= gap {
            col_l - gap - w
        } else {
            vw - w - gap
        };
        // The whole height of the window, wherever the event is.
        (left, top_min, vh - top_min - gap)
    }

    /// Opens the panel for `key`, reading its JSON off the UI thread.
    pub(super) fn open_panel(
        &mut self,
        key: EventKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(o) = self.shown(&key) else {
            return;
        };
        let writable = |cal| self.row(cal).is_some_and(|r| r.can_write);
        let target = edit::target(&o, writable);
        let back = self
            .panel
            .take()
            .map_or_else(|| self.current_focus(window), |p| p.back);
        let input =
            |cx: &mut Context<Self>, window: &mut Window, value: String, hint: &'static str| {
                cx.new(|cx| {
                    let mut s = InputState::new(window, cx).placeholder(hint);
                    s.set_value(value, window, cx);
                    s
                })
            };
        let typing = self.typing();
        let filled = fields::time_texts(&o.time, &self.zone, typing);
        let filled_zone = zone_text(&o.time);
        let summary = o.summary.clone().unwrap_or_default();
        let (title_emoji, rest) = emoji::split(&summary);
        let title_emoji = title_emoji.map(str::to_owned);
        let title = input(cx, window, rest.to_owned(), "Title");
        let [day, start, end, last] = [(0, "Day"), (1, "09:00"), (2, "10:00"), (3, "Last day")]
            .map(|(i, hint)| input(cx, window, filled[i].clone(), hint));
        let zone_field = input(cx, window, filled_zone.clone(), "Its calendar's zone");
        let location = input(cx, window, String::new(), "Add a location");
        let guest = input(
            cx,
            window,
            String::new(),
            "Add a guest: name or e-mail, Enter",
        );
        let link = input(
            cx,
            window,
            String::new(),
            "Add a Google Drive file: its link, Enter",
        );
        let reminders = input(cx, window, String::new(), "default · none · 10m, 1h email");
        let repeat = input(
            cx,
            window,
            String::new(),
            "Custom rule: FREQ=WEEKLY;INTERVAL=2",
        );
        let note = input(cx, window, String::new(), "A note with your answer, Enter");
        let description = cx.new(|cx| RichField::new("Add a description", window, cx));
        let mut subs = Vec::new();
        for (state, field) in [
            (&title, Field::Title),
            (&day, Field::Day),
            (&start, Field::Start),
            (&end, Field::End),
            (&last, Field::LastDay),
            (&zone_field, Field::Zone),
            (&location, Field::Location),
            (&guest, Field::Guest),
            (&link, Field::Link),
            (&reminders, Field::Reminders),
            (&repeat, Field::Repeat),
        ] {
            subs.push(cx.subscribe_in(
                state,
                window,
                move |v, state, e: &InputEvent, window, cx| match e {
                    InputEvent::Change if field == Field::Guest => {
                        let text = state.read(cx).value().to_string();
                        let except = v
                            .panel
                            .as_ref()
                            .map(|p| p.details.guests.iter().map(|g| g.email.clone()).collect())
                            .unwrap_or_default();
                        v.people_typed(super::people::SearchFor::Guest, &text, except, cx);
                    }
                    // A guest is added by `Enter` only: leaving the field
                    // keeps the text and closes the suggestions.
                    InputEvent::Blur if field == Field::Guest => {
                        v.people
                            .search
                            .take_if(|s| s.to == super::people::SearchFor::Guest);
                        cx.notify();
                    }
                    InputEvent::Change if field == Field::Location => v.location_typed(cx),
                    InputEvent::Change if field == Field::Day => {
                        v.day_typed(DayField::CardFirst, cx);
                    }
                    InputEvent::Change if field == Field::LastDay => {
                        v.day_typed(DayField::CardLast, cx);
                    }
                    InputEvent::PressEnter { .. } => {
                        if field == Field::Location {
                            v.take_place(window, cx);
                        }
                        let guest = field == Field::Guest && !state.read(cx).value().is_empty();
                        let taken = v.commit_field(field, window, cx);
                        // Back to the panel, unless the change asks first;
                        // what was refused is corrected in its field, and
                        // after a guest comes the next one.
                        if let Some(p) = &v.panel
                            && v.ask.is_none()
                            && taken
                            && !guest
                        {
                            window.focus(&p.focus, cx);
                        }
                    }
                    InputEvent::Blur => {
                        if field == Field::Location
                            && let Some(p) = &mut v.panel
                        {
                            p.places.close();
                        }
                        match field {
                            Field::Day => v.day_left(DayField::CardFirst, window),
                            Field::LastDay => v.day_left(DayField::CardLast, window),
                            _ => {}
                        }
                        // The whole window lost it: the keyboard comes back
                        // to the field, and a day being walked over or a
                        // half-typed time is not what was meant.
                        if field.time().is_some() && !window.is_window_active() {
                            return;
                        }
                        v.commit_field(field, window, cx);
                    }
                    _ => {}
                },
            ));
        }
        subs.push(
            cx.subscribe_in(&note, window, |v, state, e: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = e {
                    let text = state.read(cx).value().to_string();
                    v.send_note(&text, window, cx);
                }
            }),
        );
        subs.push(cx.subscribe_in(
            &description,
            window,
            |v, _, e: &RichFieldEvent, window, cx| {
                if let RichFieldEvent::Left = e {
                    v.commit_field(Field::Description, window, cx);
                }
            },
        ));
        let focus = cx.focus_handle();
        let library = self.library.clone();
        let (cal, id, master) = (o.cal, o.id.clone(), o.master_id.clone());
        let loaded = key.clone();
        let load = library.map(|library| {
            cx.spawn_in(window, async move |this, cx| {
                let raw = cx
                    .background_executor()
                    .spawn(read_raw(library, cal, id, master))
                    .await;
                let _ =
                    this.update_in(cx, |v, window, cx| v.panel_loaded(&loaded, raw, window, cx));
            })
        });
        let calendar_name = self.row(o.cal).map(|r| r.name.clone()).unwrap_or_default();
        self.panel = Some(EventPanel {
            key,
            calendar: calendar_name,
            raw: None,
            details: Details::of(&json!({"summary": o.summary})),
            target,
            focus: focus.clone(),
            back,
            title,
            emoji: title_emoji,
            filled_title: summary,
            filled_zone,
            day,
            start,
            end,
            last,
            filled,
            filled_in: (self.zone.clone(), typing),
            zone: zone_field,
            location,
            guest,
            link,
            reminders,
            repeat,
            note,
            note_for: None,
            guest_at: None,
            description,
            picker: None,
            window: window.window_handle(),
            put: Put::default(),
            offered: Vec::new(),
            offered_on: None,
            waiting: None,
            anchor: None,
            all_guests: false,
            note_open: false,
            places: Default::default(),
            _subscriptions: subs,
            _load: load,
            _reread: None,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    /// A patch of `key` went to Google: the panel knows it at once, so a
    /// field left afterwards (a blur after `Enter`) compares with what was
    /// sent and sends nothing again. The store's copy replaces it when
    /// Google has answered ([`Self::panel_reread`]).
    pub(super) fn panel_patched(
        &mut self,
        key: &EventKey,
        changes: &Value,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panel.as_mut().filter(|p| &p.key == key) else {
            return;
        };
        let (Some(raw), Some(changes)) = (
            p.raw.as_mut().and_then(Value::as_object_mut),
            changes.as_object(),
        ) else {
            return;
        };
        // A patch replaces the fields it names (an array whole).
        for (name, value) in changes {
            raw.insert(name.clone(), value.clone());
            // Google's link goes with Google's call.
            if name == "conferenceData" {
                raw.remove("hangoutLink");
            }
        }
        // A description sent: the field shows what Google got (what HTML
        // could not keep as typed, a tab, as it went) and follows what
        // Google keeps of it when the event is read again, so leaving it
        // later never writes the same change again.
        if let Some(sent) = changes.get("description").and_then(Value::as_str) {
            let sent = description::parse(sent);
            p.put.description = Some(sent.clone());
            if !p.description.read(cx).rich().same_as(&sent) {
                let (field, window) = (p.description.clone(), p.window);
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        field.update(cx, |f, cx| f.set(sent, window, cx));
                    });
                });
            }
        }
        if let Some(raw) = &p.raw {
            let before =
                std::mem::replace(&mut p.details, Details::with_links(raw, &self.calls.links));
            // Not typed in: a call put in, swapped or taken out.
            p.put_texts(
                Put {
                    location: Some(before.location),
                    description: Some(before.description),
                },
                cx,
            );
        }
    }

    /// Google answered a change of `key`: the panel reads the event again
    /// as the store now has it (Google's copy, or the old one after a
    /// failure), unless another change of it is still on its way. The
    /// fields keep what they show: only what they compare with changes.
    pub(super) fn panel_reread(&mut self, key: &EventKey, cx: &mut Context<Self>) {
        if self
            .changes
            .iter()
            .any(|c| &c.key == key && c.shown_by_load.is_none())
        {
            return;
        }
        let master = self.shown(key).and_then(|o| o.master_id.clone());
        let (Some(library), Some(p)) = (
            self.library.clone(),
            self.panel.as_mut().filter(|p| &p.key == key),
        ) else {
            return;
        };
        let (cal, id, reread) = (key.cal, key.id.clone(), key.clone());
        p._reread = Some(cx.spawn(async move |this, cx| {
            let raw = cx
                .background_executor()
                .spawn(read_raw(library, cal, id, master))
                .await;
            let _ = this.update(cx, |v, cx| {
                if let (Some(raw), Some(p)) = (raw, v.panel.as_mut().filter(|p| p.key == reread)) {
                    p.details = Details::with_links(&raw, &v.calls.links);
                    p.raw = Some(raw);
                    p._reread = None;
                    let put = p.put.clone();
                    p.put_texts(put, cx);
                    cx.notify();
                }
            });
        }));
    }

    /// The JSON of the event `key` arrived: the fields that come from it
    /// are filled, when the panel still shows that event. Another event's
    /// JSON never fills a panel: its fields are what the panel's actions
    /// send to Google.
    pub(super) fn panel_loaded(
        &mut self,
        key: &EventKey,
        raw: Option<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.panel.as_mut().filter(|p| &p.key == key) else {
            return;
        };
        let raw = raw.unwrap_or_else(|| json!({}));
        let details = Details::with_links(&raw, &self.calls.links);
        let guests: Vec<String> = details
            .guests
            .iter()
            .filter(|g| !g.resource)
            .map(|g| g.email.clone())
            .collect();
        let set = |state: &Entity<InputState>,
                   value: String,
                   window: &mut Window,
                   cx: &mut Context<Self>| {
            state.update(cx, |s, cx| s.set_value(value, window, cx));
        };
        set(&panel.location, details.location.clone(), window, cx);
        set(
            &panel.reminders,
            reminders_text(&details.reminders),
            window,
            cx,
        );
        if Repeat::of(&details.recurrence, self.today).is_none() {
            set(&panel.repeat, details.recurrence.join("\n"), window, cx);
        }
        let own_note = details
            .guests
            .iter()
            .find(|g| g.is_self)
            .and_then(|g| g.comment.clone())
            .unwrap_or_default();
        set(&panel.note, own_note, window, cx);
        let description = details.description.clone();
        panel
            .description
            .update(cx, |s, cx| s.set(description, window, cx));
        panel.details = details;
        panel.raw = Some(raw);
        if let Some(action) = panel.waiting.take() {
            self.panel_action(action, window, cx);
        }
        // Who the guests are: names and photos for the avatars.
        self.identify(guests, cx);
        cx.notify();
    }

    /// Puts the keyboard in `field` (an `E` chord).
    pub(super) fn focus_field(
        &mut self,
        field: Field,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &self.panel else {
            return;
        };
        let focus = |s: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>| {
            s.update(cx, |s, cx| s.focus(window, cx));
        };
        match field {
            Field::Title => focus(&p.title.clone(), window, cx),
            Field::Day => focus(&p.day.clone(), window, cx),
            Field::Start => focus(&p.start.clone(), window, cx),
            // An all-day event ends with a day.
            Field::End if p.filled[2].is_empty() => focus(&p.last.clone(), window, cx),
            Field::End => focus(&p.end.clone(), window, cx),
            Field::LastDay => focus(&p.last.clone(), window, cx),
            Field::Emoji => self.toggle_emoji(TitleOf::Card, window, cx),
            Field::Zone => focus(&p.zone.clone(), window, cx),
            Field::Location => focus(&p.location.clone(), window, cx),
            Field::Guest => focus(&p.guest.clone(), window, cx),
            Field::Link => focus(&p.link.clone(), window, cx),
            Field::Reminders => focus(&p.reminders.clone(), window, cx),
            Field::Repeat => focus(&p.repeat.clone(), window, cx),
            Field::Description => {
                let d = p.description.clone();
                d.update(cx, |s, cx| s.focus(window, cx));
            }
        }
    }

    /// The panel's ×: closed, the keyboard back where it was.
    pub(super) fn close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // What is typed in a field is not lost with it.
        self.commit_focused(window, cx);
        if let Some(p) = self.panel.take() {
            match &mut self.ask {
                // Its question goes on, and returns where the card would.
                Some(ask) => ask.back = p.back.clone(),
                None => window.focus(&p.back, cx),
            }
            self.depart(|d| &mut d.panel, p, cx);
            cx.notify();
        }
    }

    /// What the card's title, time and zone fields show is not what the event now
    /// is (it was moved, a change was taken back), or not how the settings
    /// now write it.
    pub(super) fn panel_stale(&self) -> bool {
        let Some(p) = &self.panel else {
            return false;
        };
        let Some(o) = self.shown(&p.key) else {
            return false;
        };
        let (zone, typing) = &p.filled_in;
        *zone != self.zone
            || typing.clock != self.prefs.clock
            || typing.dates != self.prefs.dates
            || p.filled != fields::time_texts(&o.time, &self.zone, self.typing())
            || p.filled_title != o.summary.as_deref().unwrap_or_default()
            || p.filled_zone != zone_text(&o.time)
    }

    /// The card's title, time and zone fields show what the event has; one
    /// being typed in keeps its text, unless `dropped`: the question about
    /// what was typed was answered with no.
    pub(super) fn panel_refill(
        &mut self,
        dropped: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.panel_fill_times(|_| dropped, window, cx);
        let Some((title, zone)) = self
            .panel
            .as_ref()
            .and_then(|p| self.shown(&p.key))
            .map(|o| (o.summary.clone().unwrap_or_default(), zone_text(&o.time)))
        else {
            return;
        };
        let Some(p) = &mut self.panel else {
            return;
        };
        let typed = p.title.focus_handle(cx).is_focused(window)
            && p.shown_title(cx) != p.filled_title.trim();
        if dropped || (!typed && p.filled_title != title) {
            let (emoji, rest) = emoji::split(&title);
            p.emoji = emoji.map(str::to_owned);
            let (input, rest) = (p.title.clone(), rest.to_owned());
            input.update(cx, |s, cx| s.set_value(rest, window, cx));
        }
        p.filled_title = title;
        let typed = p.zone.focus_handle(cx).is_focused(window)
            && p.zone.read(cx).value().trim() != p.filled_zone;
        if dropped || (!typed && p.filled_zone != zone) {
            let (input, zone) = (p.zone.clone(), zone.clone());
            input.update(cx, |s, cx| s.set_value(zone, window, cx));
        }
        p.filled_zone = zone;
    }

    /// The time fields of [`Self::panel_refill`], those `taken` too: their
    /// text was read.
    fn panel_fill_times(
        &mut self,
        taken: impl Fn(TimeField) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (zone, typing) = (self.zone.clone(), self.typing());
        let Some(o) = self.panel.as_ref().and_then(|p| self.shown(&p.key)) else {
            return;
        };
        let texts = fields::time_texts(&o.time, &zone, typing);
        let Some(p) = &mut self.panel else {
            return;
        };
        let mut refilled = Vec::new();
        for of in TIME_FIELDS {
            let i = time_index(of);
            let input = p.time_input(of).clone();
            let now = input.read(cx).value().to_string();
            let typed = input.focus_handle(cx).is_focused(window) && now.trim() != p.filled[i];
            if now != texts[i] && (!typed || taken(of)) {
                let text = texts[i].clone();
                input.update(cx, |s, cx| s.set_value(text, window, cx));
                refilled.push(of);
            }
        }
        p.filled = texts;
        p.filled_in = (zone, typing);
        // An open calendar goes to the day its field now says.
        for of in refilled {
            match of {
                TimeField::Day => self.day_typed(DayField::CardFirst, cx),
                TimeField::LastDay => self.day_typed(DayField::CardLast, cx),
                _ => {}
            }
        }
        cx.notify();
    }

    /// The field with the keyboard is committed, as leaving it does.
    fn commit_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &self.panel else {
            return;
        };
        let on = |s: &Entity<InputState>| s.focus_handle(cx).is_focused(window);
        let field = [
            (&p.title, Field::Title),
            (&p.day, Field::Day),
            (&p.start, Field::Start),
            (&p.end, Field::End),
            (&p.last, Field::LastDay),
            (&p.zone, Field::Zone),
            (&p.location, Field::Location),
            (&p.reminders, Field::Reminders),
            (&p.repeat, Field::Repeat),
        ]
        .into_iter()
        .find(|(s, _)| on(s))
        .map(|(_, f)| f)
        .or_else(|| {
            p.description
                .read(cx)
                .is_focused(window, cx)
                .then_some(Field::Description)
        });
        if let Some(field) = field {
            self.commit_field(field, window, cx);
        }
    }

    /// `Esc` in the panel: out of a field, else the panel closes.
    pub(super) fn panel_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.panel else {
            return;
        };
        if p.picker.take().is_some() {
            cx.notify();
            return;
        }
        if p.focus.is_focused(window) {
            let back = p.back.clone();
            if let Some(p) = self.panel.take() {
                self.depart(|d| &mut d.panel, p, cx);
            }
            window.focus(&back, cx);
        } else {
            window.focus(&p.focus.clone(), cx);
        }
        cx.notify();
    }

    /// A field was left or confirmed: what changed in it goes to Google.
    /// `false` when it does not read (the toolbar says why).
    pub(super) fn commit_field(
        &mut self,
        field: Field,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(p) = &self.panel else {
            return true;
        };
        let Some(raw) = p.raw.clone() else {
            return true;
        };
        let key = p.key.clone();
        let text = |s: &Entity<InputState>, cx: &App| s.read(cx).value().trim().to_owned();
        let d = p.details.clone();
        let Some(o) = self.shown(&key) else {
            return true;
        };
        let undo_of = |name: &str| json!({ name: raw.get(name).cloned().unwrap_or(Value::Null) });
        let plain = |changes: Value, undo: Value| FieldEdit {
            changes,
            undo,
            shown: Shown::Fields {
                summary: None,
                color_id: None,
            },
            series_rule: false,
            asks_notify: false,
            detail: None,
            call: None,
        };
        let mut named = None;
        let edit = match field {
            Field::Title | Field::Emoji => {
                let t = p.shown_title(cx);
                if t == o.summary.as_deref().unwrap_or_default().trim() {
                    return true;
                }
                // An event of one's own becomes time off by its name.
                let before = o.summary.as_deref().unwrap_or_default();
                if o.master_id.is_none()
                    && raw.get("recurrence").is_none()
                    && d.guests.is_empty()
                    && raw.get("eventType").and_then(Value::as_str) != Some("outOfOffice")
                    && !calzero::view::art::is_time_off(before)
                {
                    named = Some((t.clone(), o.time.clone()));
                }
                FieldEdit {
                    shown: Shown::Fields {
                        summary: Some(t.clone()),
                        color_id: None,
                    },
                    ..plain(fields::text_change("summary", &t), undo_of("summary"))
                }
            }
            Field::Location => {
                let t = text(&p.location, cx);
                if t == d.location {
                    return true;
                }
                plain(fields::text_change("location", &t), undo_of("location"))
            }
            Field::Description => {
                let now = p.description.read(cx).rich().clone();
                // Plain stays plain until it gets a mark (one plain line of
                // an HTML description goes as plain text too).
                // What reads back the same as the event has is no change
                // (what HTML cannot keep), so a visit never writes.
                let written = description::written(&d.description_raw, &now);
                if now.same_as(&d.description)
                    || description::parse(&written).same_as(&d.description)
                {
                    return true;
                }
                plain(
                    fields::text_change("description", &written),
                    undo_of("description"),
                )
            }
            Field::Reminders => {
                let t = text(&p.reminders, cx);
                if t == reminders_text(&d.reminders) {
                    return true;
                }
                let Some(changes) = fields::reminders_from(&t) else {
                    self.status.write_errors.insert(
                        "event",
                        format!("reminders `{t}` do not read: try 10m, 1h email, 1d"),
                    );
                    cx.notify();
                    return false;
                };
                plain(changes, undo_of("reminders"))
            }
            Field::Guest => {
                let t = text(&p.guest, cx);
                let guest = p.guest.clone();
                let had_guests = d.guests.iter().any(|g| !g.is_self && !g.organizer);
                let has_call = d.join.is_some() || d.conference || d.conference_pending;
                let allows_meet = self.row(o.cal).is_some_and(|r| r.allows_meet);
                let Some(found) = self.people_pick(super::people::SearchFor::Guest, &t) else {
                    if !t.is_empty() {
                        self.status.write_errors.insert(
                            "event",
                            format!("`{t}` is nobody known and not an e-mail address"),
                        );
                    }
                    cx.notify();
                    return false;
                };
                let Some(mut changes) =
                    fields::guest_added_as(&raw, &found.email, found.name.as_deref())
                else {
                    self.status
                        .write_errors
                        .insert("event", format!("{} is invited already", found.email));
                    cx.notify();
                    return false;
                };
                guest.update(cx, |s, cx| s.set_value("", window, cx));
                let mut undo = undo_of("attendees");
                // A meeting gets a call: the first guest brings Google Meet
                // along, as the old app did.
                if !had_guests
                    && !has_call
                    && allows_meet
                    && let Ok(id) = new_event_id()
                {
                    changes["conferenceData"] = fields::meet_added(&id)["conferenceData"].clone();
                    undo["conferenceData"] = Value::Null;
                }
                let meet = if changes.get("conferenceData").is_some() {
                    ", with Google Meet"
                } else {
                    ""
                };
                FieldEdit {
                    asks_notify: true,
                    detail: Some(format!("Invite {}{meet}", found.label())),
                    ..plain(changes, undo)
                }
            }
            Field::Link => {
                let t = text(&p.link, cx);
                if t.is_empty() {
                    return true;
                }
                let Some(changes) = fields::link_added(&raw, &t) else {
                    self.status.write_errors.insert(
                        "event",
                        if fields::is_drive_link(&t) {
                            format!("`{t}` is attached already")
                        } else {
                            format!(
                                "Google keeps only Google Drive files as links; `{t}` can go in the description (W)"
                            )
                        },
                    );
                    cx.notify();
                    return false;
                };
                let link = p.link.clone();
                link.update(cx, |s, cx| s.set_value("", window, cx));
                plain(changes, undo_of("attachments"))
            }
            Field::Repeat => {
                let t = text(&p.repeat, cx);
                if t == d.recurrence.join("\n")
                    || (t.is_empty() && Repeat::of(&d.recurrence, self.today).is_some())
                {
                    return true;
                }
                let Some(lines) = fields::recurrence_from(&t) else {
                    self.status
                        .write_errors
                        .insert("event", format!("the rule `{t}` does not read"));
                    cx.notify();
                    return false;
                };
                self.repeat_edit(&o, lines, raw.clone(), window, cx);
                return true;
            }
            Field::Day | Field::Start | Field::End | Field::LastDay => {
                let Some(of) = field.time() else {
                    return true;
                };
                // Only what was typed is read: a field that was visited says
                // what it was filled with, and changes nothing.
                let t = text(p.time_input(of), cx);
                if t == p.filled[time_index(of)] {
                    return true;
                }
                let (zone, mut typing) = p.filled_in.clone();
                typing.today = self.today;
                let Some(to) = fields::retimed(&o.time, of, &t, &zone, typing) else {
                    let day = typing.dates.write(self.today);
                    self.status.write_errors.insert(
                        "event",
                        match of {
                            TimeField::Day => format!("“{t}” is not a day: {day}, fri"),
                            TimeField::LastDay => {
                                format!("“{t}” is not a day ({day}, fri) after the start")
                            }
                            _ => format!("“{t}” is not a time: 09:30 or 9:30 am"),
                        },
                    );
                    cx.notify();
                    return false;
                };
                if to != o.time {
                    self.change_times(vec![(key, to)], false, window, cx);
                } else {
                    // `fri` for the Friday it is on: written out again.
                    self.panel_fill_times(|f| f == of, window, cx);
                }
                return true;
            }
            Field::Zone => {
                let t = text(&p.zone, cx);
                let all_day = matches!(o.time, EventTime::AllDay { .. });
                if all_day || t.is_empty() || t == zone_text(&o.time) {
                    return true;
                }
                let Some(to) = fields::in_zone(&o.time, &t) else {
                    self.status.write_errors.insert(
                        "event",
                        format!("`{t}` is not a time zone (try Europe/Prague)"),
                    );
                    cx.notify();
                    return false;
                };
                self.change_times(vec![(key, to)], false, window, cx);
                return true;
            }
        };
        self.change_fields(key.clone(), edit, window, cx);
        if let Some((title, time)) = named {
            self.offer_away(key, &title, &time, cx);
        }
        true
    }

    /// A new repeat rule; it goes to the whole series, with the event's
    /// zone (Google needs one for a series).
    fn repeat_edit(
        &mut self,
        o: &Occurrence,
        lines: Vec<String>,
        raw: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let zone = self.row(o.cal).and_then(|r| r.time_zone.clone());
        let mut changes = json!({"recurrence": lines});
        let mut undo = json!({"recurrence": raw.get("recurrence").cloned().unwrap_or(json!([]))});
        // A single event becoming a series needs its zone named.
        if o.master_id.is_none() && !o.unexpanded_series {
            let times = edit::time_changes(&o.time, zone.as_deref());
            changes["start"] = times["start"].clone();
            changes["end"] = times["end"].clone();
            undo["start"] = raw.get("start").cloned().unwrap_or(Value::Null);
            undo["end"] = raw.get("end").cloned().unwrap_or(Value::Null);
        }
        let edit = FieldEdit {
            changes,
            undo,
            shown: Shown::Fields {
                summary: None,
                color_id: None,
            },
            series_rule: true,
            asks_notify: false,
            detail: None,
            call: None,
        };
        self.change_fields(EventKey::of(o), edit, window, cx);
    }

    /// The simple switches and actions of the panel (chords and buttons).
    pub(super) fn panel_action(
        &mut self,
        action: PanelAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &self.panel else {
            return;
        };
        let key = p.key.clone();
        let raw = p.raw.clone().unwrap_or_else(|| json!({}));
        let d = p.details.clone();
        let Some(o) = self.shown(&key) else {
            return;
        };
        let undo_of = |name: &str| json!({ name: raw.get(name).cloned().unwrap_or(Value::Null) });
        let plain = |changes: Value, undo: Value| FieldEdit {
            changes,
            undo,
            shown: Shown::Fields {
                summary: None,
                color_id: None,
            },
            series_rule: false,
            asks_notify: false,
            detail: None,
            call: None,
        };
        let edit = match action {
            PanelAction::Busy => plain(
                json!({"transparency": if d.busy { "transparent" } else { "opaque" }}),
                undo_of("transparency"),
            ),
            PanelAction::Visibility => plain(
                json!({"visibility": d.visibility.next().as_str()}),
                undo_of("visibility"),
            ),
            PanelAction::CallList => {
                if !self.call_ready(&key, window, cx) {
                    return;
                }
                let offered = self.call_offers();
                if offered.is_empty() {
                    self.status.write_errors.insert(
                        "event",
                        "this calendar's events cannot have Google Meet, and there is no \
                         other call (Settings › Conferencing)"
                            .into(),
                    );
                    cx.notify();
                } else {
                    let on = self.call_now();
                    // `Enter` at once adds a call to an event without any,
                    // somebody else's (Zoom, …) included.
                    let at = (on.is_none() && d.join.is_none()).then_some(0);
                    if let Some(p) = &mut self.panel {
                        p.offered = offered;
                        p.offered_on = on;
                    }
                    self.open_list(PanelList::Call(at), window, cx);
                }
                return;
            }
            PanelAction::Call(choice) => {
                if self.call_ready(&key, window, cx) {
                    self.call_reread(choice, key, window, cx);
                }
                return;
            }
            PanelAction::RemoveGuest(i) => {
                let Some(g) = d.guests.get(i) else {
                    return;
                };
                FieldEdit {
                    asks_notify: true,
                    detail: Some(format!("Remove {}", g.email)),
                    ..plain(fields::guest_removed(&raw, &g.email), undo_of("attendees"))
                }
            }
            PanelAction::RemoveLink(i) => {
                let Some((_, url)) = d.links.get(i) else {
                    return;
                };
                plain(fields::link_removed(&raw, url), undo_of("attachments"))
            }
            PanelAction::Color(id) => FieldEdit {
                shown: Shown::Fields {
                    summary: None,
                    color_id: Some(id.clone()),
                },
                ..plain(json!({"colorId": id}), undo_of("colorId"))
            },
            PanelAction::Repeat(r) => {
                let start = o.start(&self.zone).to_zoned(self.zone.clone()).date();
                self.repeat_edit(&o, r.lines(start), raw, window, cx);
                return;
            }
            PanelAction::AllDay => {
                let to = match &o.time {
                    EventTime::Timed { start, end, .. } => {
                        let (s, e) = (
                            start.to_zoned(self.zone.clone()),
                            end.to_zoned(self.zone.clone()),
                        );
                        let last =
                            if e.time() == jiff::civil::Time::midnight() && e.date() > s.date() {
                                e.date().yesterday().unwrap_or(e.date())
                            } else {
                                e.date()
                            };
                        EventTime::AllDay {
                            start: s.date(),
                            end: last.tomorrow().unwrap_or(last),
                        }
                    }
                    EventTime::AllDay { start, .. } => {
                        let at = |h: i8| {
                            start
                                .at(h, 0, 0, 0)
                                .to_zoned(self.zone.clone())
                                .ok()
                                .map(|z| z.timestamp())
                        };
                        let (Some(s), Some(e)) = (at(9), at(10)) else {
                            return;
                        };
                        EventTime::Timed {
                            start: s,
                            end: e,
                            start_zone: self.zone.iana_name().map(str::to_owned),
                            end_zone: None,
                        }
                    }
                };
                self.change_times(vec![(key, to)], false, window, cx);
                return;
            }
            PanelAction::Answer(response) => {
                self.respond(o.clone(), response, None, window, cx);
                return;
            }
            PanelAction::ToggleOptional(i) => {
                let Some(g) = d.guests.get(i) else {
                    return;
                };
                plain(
                    fields::guest_optional(&raw, &g.email, !g.optional),
                    undo_of("attendees"),
                )
            }
            PanelAction::MailGuests => {
                let to = d.mail_to().join(",");
                if !to.is_empty() {
                    let subject = d.title.replace(' ', "%20");
                    super::links::open(&format!("mailto:{to}?subject={subject}"), cx);
                }
                return;
            }
            PanelAction::Join => {
                if let Some(url) = &d.join {
                    super::links::open(url, cx);
                }
                return;
            }
            PanelAction::OpenWeb => {
                if let Some(url) = &d.web {
                    super::links::open(url, cx);
                }
                return;
            }
            PanelAction::OpenLocation => {
                // What the field says now: a place just typed opens too.
                let typed = p.location.read(cx).value().to_string();
                if let Some(url) = fields::location_link(&typed) {
                    super::links::open(&url, cx);
                }
                return;
            }
            PanelAction::MoveTo(cal) => {
                self.move_to_calendar(&o, cal, cx);
                return;
            }
        };
        self.change_fields(key, edit, window, cx);
    }

    /// The call events of `cal` prefer.
    pub(super) fn preferred_call(&self, cal: calzero::store::CalendarKey) -> CallProvider {
        let general = self.prefs.call_provider;
        match self.row(cal) {
            Some(r) => self.calls.preferred(&r.account, &r.calendar_id, general),
            None => self.calls.standing(general),
        }
    }

    /// The call the open event has that can be swapped or removed.
    fn call_now(&self) -> Option<calls::Current> {
        let d = &self.panel.as_ref()?.details;
        calls::current(place_of(d), &self.calls.links)
    }

    /// What `E J` offers for the open event.
    pub(super) fn call_offers(&self) -> Vec<CallChoice> {
        let Some(cal) = self.panel.as_ref().map(|p| p.key.cal) else {
            return Vec::new();
        };
        let preferred = self.preferred_call(cal);
        // Offered without an account too when it is wanted: choosing it
        // says where to connect one.
        let teams = self.microsoft.is_some()
            || self.ms_ops.configured()
            || preferred == CallProvider::Teams;
        let meet = self.row(cal).is_some_and(|r| r.allows_meet);
        let has = self.call_now().map(|c| c.provider);
        calls::offers(&self.calls, preferred, has, meet, teams)
    }

    /// Whether the open event's call can be changed now: its JSON is here
    /// (a text not read yet must not read as empty), and what is being
    /// typed in its fields went out first.
    fn call_ready(&mut self, key: &EventKey, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.commit_focused(window, cx);
        if self.question_pending(cx) {
            return false;
        }
        let loaded = self
            .panel
            .as_ref()
            .is_some_and(|p| &p.key == key && is_event(p.raw.as_ref()));
        if !loaded {
            self.call_refused("the event is not read yet; try again", cx);
            return false;
        }
        // Nothing is made for an event that cannot be changed.
        let may = !self.targets(std::slice::from_ref(key)).is_empty();
        cx.notify();
        may
    }

    fn call_refused(&mut self, why: &str, cx: &mut Context<Self>) {
        self.status.write_errors.insert("event", why.into());
        cx.notify();
    }

    /// Reads the copy the change goes to as the store has it now (a sync may
    /// have brought another's edit since the card opened), off the UI
    /// thread, then makes the choice on that.
    fn call_reread(
        &mut self,
        choice: CallChoice,
        key: EventKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(read) = self.call_text(&key, cx) else {
            return;
        };
        // Another calendar's copy of the event may know the call otherwise
        // than the one shown: its own text alone counts then.
        let is_shown = self
            .panel
            .as_ref()
            .and_then(|p| p.target.as_ref().ok())
            .is_some_and(|t| t.cal == key.cal && t.id == key.id);
        let on = is_shown.then(|| self.call_now());
        cx.spawn_in(window, async move |this, cx| {
            let raw = read.await;
            let _ = this.update_in(cx, |v, window, cx| {
                // Closed, turned to another event, or being asked about.
                if v.panel.as_ref().is_none_or(|p| p.key != key) || v.question_pending(cx) {
                    return;
                }
                if let Some(raw) = v.call_raw(&key, raw, cx) {
                    // Chosen for another call than the event has by now.
                    let links = &v.calls.links;
                    let d = Details::with_links(&raw, links);
                    if on.is_some_and(|on| calls::current(place_of(&d), links) != on) {
                        v.panel_reread(&key, cx);
                        v.call_refused(CALL_CHANGED, cx);
                        return;
                    }
                    v.call_chosen(choice, &key, raw, window, cx);
                }
            });
        })
        .detach();
    }

    /// The JSON of the copy a change of `key` goes to. While a change of
    /// its own is on its way the panel knows better than the store.
    fn call_text(&self, key: &EventKey, cx: &mut Context<Self>) -> Option<Task<Option<Value>>> {
        let panel = self.panel.as_ref().filter(|p| &p.key == key)?;
        let on_its_way = self
            .changes
            .iter()
            .any(|c| &c.key == key && c.shown_by_load.is_none());
        if on_its_way {
            return Some(Task::ready(panel.raw.clone()));
        }
        let t = panel.target.as_ref().ok()?;
        let (cal, id, master) = (t.cal, t.id.clone(), t.master_id.clone());
        let library = self.library.clone()?;
        Some(
            cx.background_executor()
                .spawn(read_raw(library, cal, id, master)),
        )
    }

    /// `raw`, when it is the version the views show (whose etag the change
    /// would send): an older text must not go out under a newer etag, nor
    /// the other way round.
    fn call_raw(
        &mut self,
        key: &EventKey,
        raw: Option<Value>,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        let raw = raw.filter(|r| is_event(Some(r)));
        let (_, _, t) = self.targets(std::slice::from_ref(key)).into_iter().next()?;
        let same = raw.as_ref().is_some_and(|r| {
            r["id"].as_str() != Some(t.id.as_str()) || r["etag"].as_str() == t.etag.as_deref()
        });
        if !same {
            self.panel_reread(key, cx);
            self.call_refused(CALL_CHANGED, cx);
            return None;
        }
        raw
    }

    /// A choice of the list of calls: put in, swapped or removed in one
    /// change.
    fn call_chosen(
        &mut self,
        choice: CallChoice,
        key: &EventKey,
        raw: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = Details::with_links(&raw, &self.calls.links);
        if !calls::removable(place_of(&d), &self.calls.links) {
            self.call_refused(
                "the call is inside the description: change it there (W)",
                cx,
            );
            return;
        }
        let intent = match choice {
            CallChoice::Remove => Intent::Remove,
            CallChoice::Add(CallProvider::Teams) => {
                // One create at a time: a second E J makes no second one.
                if self.teams_pending.is_some() {
                    self.call_refused(TEAMS_BUSY, cx);
                    return;
                }
                if self.microsoft.is_none() {
                    self.call_refused(super::create::NO_TEAMS, cx);
                    return;
                }
                Intent::Teams
            }
            CallChoice::Add(CallProvider::Meet) => {
                if !self.row(key.cal).is_some_and(|r| r.allows_meet) {
                    self.call_refused("this calendar's events cannot have Google Meet", cx);
                    return;
                }
                let Ok(id) = new_event_id() else {
                    return;
                };
                Intent::Meet(fields::meet_added(&id)["conferenceData"].clone())
            }
            CallChoice::Add(CallProvider::Link(id)) => match self.calls.link(id) {
                Some(l) => Intent::Link(l.url.clone()),
                None => {
                    self.call_refused("that call link was removed", cx);
                    return;
                }
            },
        };
        // A Teams meeting still being made for it is not wanted any more.
        if self.teams_pending.as_ref().is_some_and(|t| t.key == *key) {
            self.teams_pending = None;
        }
        let changes = calls::change(place_of(&d), &self.calls.links, &intent);
        self.status.write_errors.remove("event");
        let edit = call_edit(&raw, changes, intent);
        self.change_fields(key.clone(), edit, window, cx);
    }

    /// `intent` on the series' master, worked out on its own fields.
    pub(super) fn series_call(&self, master: &Value, intent: &Intent) -> Result<Value, String> {
        let links = &self.calls.links;
        let d = Details::with_links(master, links);
        if !calls::removable(place_of(&d), links) {
            return Err("the call is inside the series' description: change it there".into());
        }
        let changes = calls::change(place_of(&d), links, intent);
        if changes.as_object().is_none_or(|c| c.is_empty()) {
            return Err("the series itself has no such call".into());
        }
        Ok(changes)
    }

    /// A change of the call went to the series of the open event: its
    /// untouched fields follow what is read when Google has answered.
    pub(super) fn panel_call_sent(&mut self, key: &EventKey) {
        if let Some(p) = self.panel.as_mut().filter(|p| &p.key == key) {
            p.put = Put {
                location: Some(p.details.location.clone()),
                description: Some(p.details.description.clone()),
            };
        }
    }

    /// Every question is answered: the Teams meeting is created (through
    /// Graph, off the UI thread), then the change goes on with its link.
    pub(super) fn teams_first(
        &mut self,
        plan: Vec<(EventKey, Occurrence, Target)>,
        edit: FieldEdit,
        scope: Option<super::ask::Scope>,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        let Some((key, o, _)) = plan.first().cloned() else {
            return;
        };
        if self.teams_pending.is_some() {
            self.call_refused(TEAMS_BUSY, cx);
            return;
        }
        let Some(account) = self.microsoft.clone() else {
            self.call_refused(super::create::NO_TEAMS, cx);
            return;
        };
        let Some((start, end)) = self.call_times(&o.time) else {
            self.call_refused("this event has no time for a meeting", cx);
            return;
        };
        self.teams_seq += 1;
        let seq = self.teams_seq;
        self.teams_pending = Some(TeamsPending {
            seq,
            key: key.clone(),
            had: self.call_now(),
        });
        let title = o.summary.clone().unwrap_or_default();
        let make = self.ms_ops.create_meeting(account, title, start, end);
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(make).await;
            let _ = this.update(cx, |v, cx| {
                // Another call was chosen meanwhile: that one stands.
                if v.teams_pending.as_ref().is_none_or(|t| t.seq != seq) {
                    return;
                }
                let had = v.teams_pending.take().and_then(|t| t.had);
                match result {
                    Ok(join) => v.teams_meeting_made(plan, edit, scope, send, had, join, cx),
                    Err(e) => v.call_refused(&format!("no Teams meeting: {e}"), cx),
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The Teams meeting came back: the change it was for goes out with its
    /// join link.
    #[allow(clippy::too_many_arguments)]
    fn teams_meeting_made(
        &mut self,
        plan: Vec<(EventKey, Occurrence, Target)>,
        edit: FieldEdit,
        scope: Option<super::ask::Scope>,
        send: SendUpdates,
        had: Option<calls::Current>,
        join: String,
        cx: &mut Context<Self>,
    ) {
        let intent = Intent::Link(join);
        // The event as it is now: what was asked about must still be it.
        let keys: Vec<EventKey> = plan.iter().map(|(key, _, _)| key.clone()).collect();
        let now = self.targets(&keys);
        let same = now.len() == plan.len()
            && plan.iter().zip(&now).all(|((k, o, t), (k2, o2, t2))| {
                k == k2
                    && o.time == o2.time
                    && t.cal == t2.cal
                    && t.id == t2.id
                    && t.master_id == t2.master_id
                    && t.original_start == t2.original_start
                    && t.unexpanded_series == t2.unexpanded_series
            });
        if !same {
            self.call_refused(TEAMS_DROPPED, cx);
            return;
        }
        if let Some(scope) = scope {
            let edit = FieldEdit {
                call: Some(intent),
                ..edit
            };
            self.series_fields(now, edit, scope, send, cx);
            return;
        }
        let Some(key) = keys.into_iter().next() else {
            return;
        };
        let Some(read) = self.call_text(&key, cx) else {
            self.call_refused("the Teams meeting was not added: its event was closed", cx);
            return;
        };
        cx.spawn(async move |this, cx| {
            let raw = read.await;
            let _ = this.update(cx, |v, cx| v.teams_link_in(key, raw, had, intent, send, cx));
        })
        .detach();
    }

    /// Puts a Teams meeting's link into the single event it was made for.
    fn teams_link_in(
        &mut self,
        key: EventKey,
        raw: Option<Value>,
        had: Option<calls::Current>,
        intent: Intent,
        send: SendUpdates,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panel.as_ref().filter(|p| p.key == key) else {
            self.call_refused("the Teams meeting was not added: its event was closed", cx);
            return;
        };
        // A text half typed would drop the link when it is left.
        let typed = p.location.read(cx).value().trim() != p.details.location.trim()
            || !p
                .description
                .read(cx)
                .rich()
                .same_as(&p.details.description);
        let Some(raw) = self.call_raw(&key, raw, cx) else {
            return;
        };
        let links = &self.calls.links;
        let d = Details::with_links(&raw, links);
        if typed
            || calls::current(place_of(&d), links) != had
            || !calls::removable(place_of(&d), links)
        {
            self.call_refused(TEAMS_DROPPED, cx);
            return;
        }
        let changes = calls::change(place_of(&d), links, &intent);
        // Asked about already.
        let now = self.targets(std::slice::from_ref(&key));
        self.commit_fields(now, call_edit(&raw, changes, intent), send, cx);
    }

    /// The start and end instants of an event's time for a Teams meeting
    /// (an all-day event spans its days in the view zone).
    pub(super) fn call_times(
        &self,
        time: &EventTime,
    ) -> Option<(jiff::Timestamp, jiff::Timestamp)> {
        match time {
            EventTime::Timed { start, end, .. } => Some((*start, *end)),
            EventTime::AllDay { start, end } => {
                let midnight = |d: jiff::civil::Date| {
                    d.at(0, 0, 0, 0)
                        .to_zoned(self.zone.clone())
                        .ok()
                        .map(|z| z.timestamp())
                };
                Some((midnight(*start)?, midnight(*end)?))
            }
        }
    }

    /// The account's answer goes to its own copy (the one it is invited
    /// on), not the organiser's; nobody is e-mailed.
    pub(super) fn answer(
        &mut self,
        o: &Occurrence,
        raw: &Value,
        response: &'static str,
        note: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(changes) = fields::answered(raw, response, note) else {
            self.status.write_errors.insert(
                "event",
                format!("{} is not an invitation to answer", title_of(o)),
            );
            cx.notify();
            return false;
        };
        let since = self.next_request;
        let own = Details::of(raw);
        let me = own.guests.iter().find(|g| g.is_self);
        let back = fields::answered(
            raw,
            own.own_response().unwrap_or("needsAction"),
            note.map(|_| me.and_then(|g| g.comment.as_deref()).unwrap_or("")),
        );
        let key = EventKey::of(o);
        let sent = self.send_change_seen(
            key.clone(),
            o.cal,
            o.id.clone(),
            WriteOp::Patch {
                etag: o.etag.clone(),
                changes,
            },
            SendUpdates::None,
            Shown::Fields {
                summary: None,
                color_id: None,
            },
            title_of(o),
            // Only where it was seen: one moved since is a conflict.
            (
                o.etag.is_none().then(|| o.time.clone()),
                o.master_id.clone(),
                true,
            ),
            cx,
        );
        if sent && let Some(back) = back {
            let undo = vec![Planned {
                key,
                cal: o.cal,
                event_id: o.id.clone(),
                op: WriteOp::Patch {
                    etag: o.etag.clone(),
                    changes: back,
                },
                shown: Shown::Fields {
                    summary: None,
                    color_id: None,
                },
                title: title_of(o),
            }];
            self.push_undo(undo, since, SendUpdates::None);
        }
        sent
    }

    /// `↑`/`↓` in the guest field without suggestions: chooses one of the
    /// event's guests (not the organiser or the account itself).
    pub(super) fn guest_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(p) = &mut self.panel else {
            return;
        };
        let choosable: Vec<usize> = p
            .details
            .guests
            .iter()
            .enumerate()
            .filter(|(_, g)| !g.is_self && !g.organizer)
            .map(|(i, _)| i)
            .collect();
        if choosable.is_empty() {
            return;
        }
        let n = choosable.len() as isize;
        let at = p
            .guest_at
            .and_then(|g| choosable.iter().position(|i| *i == g))
            .map_or(if by > 0 { 0 } else { n - 1 }, |k| {
                (k as isize + by).rem_euclid(n)
            });
        p.guest_at = Some(choosable[at as usize]);
        cx.notify();
    }

    /// `Alt+O` / `Alt+X` in the guest field: the chosen guest becomes
    /// optional (or required again), or is removed.
    pub(super) fn chosen_guest(
        &mut self,
        remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.panel.as_ref().and_then(|p| p.guest_at) else {
            self.status.notice = Some("Choose a guest with ↑/↓ first".into());
            cx.notify();
            return;
        };
        if remove && let Some(p) = &mut self.panel {
            p.guest_at = None;
        }
        let action = if remove {
            PanelAction::RemoveGuest(i)
        } else {
            PanelAction::ToggleOptional(i)
        };
        self.panel_action(action, window, cx);
    }

    /// `E Shift+Y/N/M`: the panel opens at the note field; `Enter` there
    /// sends the answer with the note.
    pub(super) fn answer_with_note(
        &mut self,
        response: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_selected(None, window, cx);
        let Some(p) = &mut self.panel else {
            return;
        };
        p.note_for = Some(response);
        let note = p.note.clone();
        note.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// `Enter` in the note field.
    fn send_note(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.panel else {
            return;
        };
        if p.raw.is_none() {
            return;
        }
        // The note goes with the answer chosen (`E Shift+Y/N/M`) or the one
        // given before; it never makes up an answer.
        let Some(response) = p.note_for.take().or(match p.details.own_response() {
            Some("accepted") => Some("accepted"),
            Some("declined") => Some("declined"),
            Some("tentative") => Some("tentative"),
            _ => None,
        }) else {
            self.status.write_errors.insert(
                "event",
                "answer first (Shift+Y/N/M, or Yes/No/Maybe), then the note goes with it".into(),
            );
            cx.notify();
            return;
        };
        let (key, focus) = (p.key.clone(), p.focus.clone());
        let Some(o) = self.shown(&key) else {
            return;
        };
        // Back to the panel first: a series' question takes the keyboard.
        window.focus(&focus, cx);
        self.respond(o, response, Some(text.to_owned()), window, cx);
        cx.notify();
    }

    /// The event goes to another calendar of the same account
    /// (`events.move`; a series moves whole).
    fn move_to_calendar(
        &mut self,
        o: &Occurrence,
        destination: calzero::store::CalendarKey,
        cx: &mut Context<Self>,
    ) {
        let Some(Ok(t)) = self.panel.as_ref().map(|p| p.target.clone()) else {
            return;
        };
        let (Some(from), Some(to)) = (self.row(t.cal).cloned(), self.row(destination).cloned())
        else {
            return;
        };
        if from.account != to.account || !to.can_write || t.cal == destination {
            self.status.write_errors.insert(
                "event",
                "an event moves only to another calendar of the same account that it can write"
                    .into(),
            );
            cx.notify();
            return;
        }
        let (id, etag) = match (&t.master_id, t.unexpanded_series) {
            (Some(master), _) => (master.clone(), None),
            (None, _) => (t.id.clone(), t.etag.clone()),
        };
        self.send_change(
            EventKey::of(o),
            t.cal,
            id,
            WriteOp::Move {
                etag,
                destination,
                destination_id: to.calendar_id.clone(),
            },
            SendUpdates::None,
            Shown::Fields {
                summary: None,
                color_id: None,
            },
            title_of(o),
            cx,
        );
    }

    /// A chord that acts at once: opens the panel for the selected event
    /// (its JSON is needed), then acts when that has arrived.
    pub(super) fn chord_action(
        &mut self,
        action: PanelAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A key held down repeats; what it writes must not.
        let now = std::time::Instant::now();
        let held = self
            .last_chord
            .as_ref()
            .is_some_and(|(a, at)| *a == action && now.duration_since(*at) < HELD);
        let writes = matches!(
            action,
            PanelAction::Busy
                | PanelAction::Visibility
                | PanelAction::Call(_)
                | PanelAction::AllDay
                | PanelAction::Answer(_)
        );
        self.last_chord = Some((action.clone(), now));
        if held && writes {
            return;
        }
        let key = self.meant_event(window, cx);
        self.open_selected(None, window, cx);
        // The card of another event (its own is not loaded) is not meant.
        match self.panel.as_mut().filter(|p| Some(&p.key) == key.as_ref()) {
            Some(p) if p.raw.is_some() => self.panel_action(action, window, cx),
            Some(p) => p.waiting = Some(action),
            None => {}
        }
    }

    /// `E C` and `E R`: a list under the row; arrows and `Enter`.
    pub(super) fn open_list(
        &mut self,
        picker: PanelList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = &mut self.panel {
            p.picker = Some(picker);
            let focus = p.focus.clone();
            window.focus(&focus, cx);
            cx.notify();
        }
    }

    pub(super) fn list_step(&mut self, down: bool, cx: &mut Context<Self>) {
        let calendars = self.move_choices().len();
        let offers = self.panel.as_ref().map_or(0, |p| p.offered.len());
        let Some(p) = &mut self.panel else {
            return;
        };
        let step = |at: usize, n: usize| {
            if down {
                (at + 1).min(n.saturating_sub(1))
            } else {
                at.saturating_sub(1)
            }
        };
        p.picker = match p.picker {
            Some(PanelList::Calendar(at)) if !down && at == 0 => Some(PanelList::Calendar(0)),
            Some(PanelList::Calendar(at)) if down && at + 1 >= calendars => {
                Some(PanelList::Color(0))
            }
            Some(PanelList::Calendar(at)) => Some(PanelList::Calendar(step(at, calendars))),
            Some(PanelList::Color(0)) if !down && calendars > 0 => {
                Some(PanelList::Calendar(calendars - 1))
            }
            Some(PanelList::Color(at)) => Some(PanelList::Color(step(at, EVENT_COLORS.len() + 1))),
            Some(PanelList::Repeat(at)) => Some(PanelList::Repeat(step(at, Repeat::ALL.len()))),
            Some(PanelList::Call(Some(at))) => Some(PanelList::Call(Some(step(at, offers)))),
            Some(PanelList::Call(None)) => Some(PanelList::Call(if down {
                Some(0)
            } else {
                offers.checked_sub(1)
            })),
            None => None,
        };
        cx.notify();
    }

    pub(super) fn list_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Nothing chosen yet: the list stays open.
        if matches!(
            self.panel.as_ref().and_then(|p| p.picker),
            Some(PanelList::Call(None))
        ) {
            return;
        }
        let Some(picker) = self.panel.as_mut().and_then(|p| p.picker.take()) else {
            return;
        };
        let action = match picker {
            PanelList::Calendar(at) => match self.move_choices().get(at) {
                Some(cal) => PanelAction::MoveTo(*cal),
                None => return,
            },
            // The first choice is the calendar's own colour.
            PanelList::Color(0) => PanelAction::Color(None),
            PanelList::Color(at) => {
                PanelAction::Color(EVENT_COLORS.get(at - 1).map(|c| c.0.to_owned()))
            }
            PanelList::Repeat(at) => {
                PanelAction::Repeat(Repeat::ALL[at.min(Repeat::ALL.len() - 1)])
            }
            PanelList::Call(_)
                if self
                    .panel
                    .as_ref()
                    .is_some_and(|p| p.offered_on != self.call_now()) =>
            {
                self.call_refused(CALL_CHANGED, cx);
                return;
            }
            PanelList::Call(at) => match self.panel.as_ref().and_then(|p| p.offered.get(at?)) {
                Some(choice) => PanelAction::Call(*choice),
                None => return,
            },
        };
        self.panel_action(action, window, cx);
    }

    /// The calendars the event can move to: the account's others it may
    /// write.
    pub(super) fn move_choices(&self) -> Vec<calzero::store::CalendarKey> {
        let Some(Ok(t)) = self.panel.as_ref().map(|p| p.target.as_ref()) else {
            return Vec::new();
        };
        let Some(account) = self.row(t.cal).map(|r| r.account.clone()) else {
            return Vec::new();
        };
        self.snapshot
            .rows
            .iter()
            .filter(|r| r.account == account && r.can_write && r.key != t.cal)
            .map(|r| r.key)
            .collect()
    }
}

const CALL_CHANGED: &str = "the event has just changed; E J again";

const TEAMS_DROPPED: &str =
    "the Teams meeting was not added: the event was changed meanwhile; E J again";

const TEAMS_BUSY: &str = "a Teams meeting is being made already; try again when it is there";

/// A Teams meeting being made for an event that exists.
pub struct TeamsPending {
    seq: u64,
    pub key: EventKey,
    /// The call the event had when it was asked for.
    had: Option<calls::Current>,
}

/// An event's JSON was read (not the empty one of an event not stored).
fn is_event(raw: Option<&Value>) -> bool {
    raw.is_some_and(|r| r.get("id").is_some())
}

fn place_of(d: &Details) -> calls::Place<'_> {
    calls::Place {
        location: &d.location,
        description: &d.description_raw,
        conference: d.conference || d.conference_pending,
    }
}

/// A field edit that changes the call; its undo is the original of each
/// field it touches.
fn call_edit(raw: &Value, changes: Value, intent: Intent) -> FieldEdit {
    let undo = changes
        .as_object()
        .map(|o| {
            o.keys()
                .map(|k| (k.clone(), raw.get(k).cloned().unwrap_or(Value::Null)))
                .collect()
        })
        .map(Value::Object)
        .unwrap_or(Value::Null);
    FieldEdit {
        changes,
        undo,
        shown: Shown::Fields {
            summary: None,
            color_id: None,
        },
        series_rule: false,
        asks_notify: false,
        detail: None,
        call: Some(intent),
    }
}

/// The same key again this soon, never let go, is held down.
const HELD: std::time::Duration = std::time::Duration::from_millis(700);

/// What a chord or a button in the panel does.
#[derive(Debug, Clone, PartialEq)]
pub enum PanelAction {
    Busy,
    Visibility,
    /// The list of calls (`E J`).
    CallList,
    Call(CallChoice),
    AllDay,
    RemoveGuest(usize),
    ToggleOptional(usize),
    RemoveLink(usize),
    Color(Option<String>),
    Repeat(Repeat),
    MoveTo(calzero::store::CalendarKey),
    Answer(&'static str),
    MailGuests,
    Join,
    OpenWeb,
    /// `E G`: the location in Google Maps, or its call or page.
    OpenLocation,
}

/// The panel, on the right of the grid.
pub fn render(
    view: &CalendarView,
    window: &Window,
    cx: &mut Context<CalendarView>,
) -> Option<AnyElement> {
    let panel = view.panel.as_ref()?;
    let p = palette();
    let d = &panel.details;
    let o = view.shown(&panel.key);
    let read_only = panel.target.as_ref().err().map(|why| why.message());
    let calendar = o
        .as_ref()
        .and_then(|o| view.row(o.cal))
        .map_or_else(|| panel.calendar.clone(), |r| r.name.clone());
    let color_name = d
        .color
        .as_deref()
        .and_then(|c| EVENT_COLORS.iter().find(|x| x.0 == c))
        .map_or("Calendar's colour", |c| c.1);
    let start_date = o
        .as_ref()
        .map(|o| o.start(&view.zone).to_zoned(view.zone.clone()).date())
        .unwrap_or(view.today);
    let repeat_label = match Repeat::of(&d.recurrence, start_date) {
        Some(r) => r.label(start_date, view.prefs.dates),
        None if d.recurrence.is_empty() => Repeat::Never.label(start_date, view.prefs.dates),
        None => "Custom".into(),
    };
    let all_day = o
        .as_ref()
        .is_some_and(|o| matches!(o.time, EventTime::AllDay { .. }));
    let docked = view.prefs.panel_docked;
    let card = view.card_box(window);
    let editable = panel.target.is_ok();
    let is_away = panel
        .raw
        .as_ref()
        .and_then(|r| r.get("eventType"))
        .and_then(Value::as_str)
        == Some("outOfOffice");
    let picture = view
        .prefs
        .art
        .then(|| {
            let kind = panel
                .raw
                .as_ref()
                .and_then(|r| r.get("eventType"))
                .and_then(Value::as_str);
            calzero::view::art::of(&panel.shown_title(cx), kind)
        })
        .flatten()
        .and_then(super::art::picture);
    if let Some(image) = &picture {
        view.art_shown.drawn(image);
    }
    let controls = div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            div()
                .text_color(p.faint)
                .text_size(px(style::TEXT_HINT_PX))
                .child("Esc"),
        )
        .child(icon_button(
            &p,
            if docked {
                "panel-right-close"
            } else {
                "panel-right"
            },
            cx,
            |v, w, cx| v.toggle_panel_dock(w, cx),
        ))
        .child(icon_button(&p, "x", cx, |v, w, cx| v.close_panel(w, cx)));
    let mut col = div()
        .id("event-panel")
        .debug_selector(|| "event-panel-card".to_owned())
        .key_context(if panel.picker.is_some() {
            "EventPanel PanelList"
        } else {
            PANEL_CONTEXT
        })
        .track_focus(&panel.focus)
        // Nothing behind the card is under the mouse (`Ctrl+V`).
        .on_mouse_move(cx.listener(|v, _, _, _| v.cursor = None))
        .on_action(cx.listener(|v, _: &DeleteEvents, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &DeleteEventsAtOnce, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &DuplicateEvents, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &CopyEvents, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &CutEvents, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &ExportEvents, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &JoinCall, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &GuestOverlay, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &super::OpenAway, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &EventsEarlier, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &EventsLater, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &EventsShorter, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &EventsLonger, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &EventsDayEarlier, _, cx| v.select_card(cx)))
        .on_action(cx.listener(|v, _: &EventsDayLater, _, cx| v.select_card(cx)))
        .absolute()
        .when(docked, |e| {
            e.top(px(style::TOOLBAR_PX))
                .right_0()
                .bottom_0()
                .border_l_1()
                .border_color(p.border)
                .bg(p.surface)
        })
        // Floating: a card beside the event, raised over the days.
        .when(!docked, |e| {
            let (left, top, max_h) = card;
            style::raised(e, &p)
                .left(px(left))
                .top(px(top))
                .h(px(max_h))
                .rounded(px(style::RADIUS_RAISED_PX))
        })
        .w(px(PANEL_PX))
        .px_3()
        .pb_3()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scroll()
        .occlude()
        .text_size(px(style::TEXT_PX))
        .on_mouse_down(
            MouseButton::Left,
            // A press on the card keeps the keyboard in it; a field (or
            // anything focusable inside) that took the press keeps it:
            // GPUI marks that press handled before it bubbles here.
            cx.listener(|v, _, w, cx| {
                if w.default_prevented() {
                    return;
                }
                if let Some(p) = &v.panel {
                    w.focus(&p.focus.clone(), cx);
                }
            }),
        )
        // The header: docked or floating, close; over the illustration of an
        // event of a known kind, else beside what it is.
        .child(match picture {
            Some(image) => illustrated(image, docked, controls, &p),
            None => div()
                .flex()
                .items_center()
                .pt_2()
                .child(div().text_color(p.muted).child("Event"))
                .child(div().flex_1())
                .child(controls),
        })
        .when_some(read_only, |e, why| {
            e.child(
                div()
                    .text_color(p.warning)
                    .child(format!("Read only: {why}")),
            )
        })
        .children(emojipick::title(view, TitleOf::Card, window, cx))
        .children(emojipick::picker(view, TitleOf::Card, window, cx))
        // An out of office is removed here as by `Del`, said plainly.
        .when(is_away && editable, |e| {
            e.child(div().flex().child(widgets::button(
                "panel-away-remove",
                "Turn off out of office",
                "Del",
                &p,
                cx,
                |v, w, cx| {
                    let o = v.panel.as_ref().and_then(|p| v.shown(&p.key));
                    if let Some(o) = o {
                        v.remove_away(o, w, cx);
                    }
                },
            )))
        })
        // Time off with its out of office set: turned off here too.
        .when_some(
            o.as_ref()
                .filter(|o| !is_away && view.time_off(o))
                .and_then(|o| view.away_over(o))
                .cloned(),
            |e, set| {
                e.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().text_color(p.muted).child(format!(
                            "🌴 Out of office is on: {}",
                            calzero::view::away::Days::exactly(&set.time, &view.zone)
                                .label(view.prefs.clock, view.prefs.dates)
                        )))
                        .child(widgets::button(
                            "panel-away-off",
                            "Turn off",
                            "",
                            &p,
                            cx,
                            move |v, w, cx| {
                                v.remove_away(set.clone(), w, cx);
                            },
                        )),
                )
            },
        )
        // One's own time off: its out of office is a press away.
        .when(
            !is_away && o.as_ref().is_some_and(|o| view.time_off(o)),
            |e| {
                e.child(div().flex().child(widgets::button(
                    "panel-away",
                    "🌴 Out of office…",
                    "Shift+O",
                    &p,
                    cx,
                    |v, w, cx| {
                        if let Some(p) = &v.panel {
                            v.selection.only(p.key.clone());
                        }
                        v.open_away(false, w, cx);
                    },
                )))
            },
        );

    // When: the times and their length, the day, the zone, the repeat.
    let length = o.as_ref().and_then(|o| match &o.time {
        EventTime::Timed { start, end, .. } => Some(calzero::view::panel::duration_label(
            (end.as_second() - start.as_second()) / 60,
        )),
        EventTime::AllDay { start, end } => start
            .until(*end)
            .ok()
            .map(|s| calzero::view::panel::duration_label(i64::from(s.get_days()) * 24 * 60)),
    });
    col = col.child(
        section(&p)
            .when(!all_day, |e| {
                e.child(line(
                    &p,
                    "clock",
                    "S · Q",
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().w(px(76.0)).child(Input::new(&panel.start)))
                        .child(icon("arrow-right", p.faint))
                        .child(div().w(px(76.0)).child(Input::new(&panel.end)))
                        .children(length.clone().map(|l| div().text_color(p.muted).child(l))),
                ))
            })
            .child(line(
                &p,
                "calendar-days",
                if all_day { "D · Q" } else { "D" },
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().children(daypick::field(
                        view,
                        DayField::CardFirst,
                        window,
                        cx,
                    )))
                    .child(icon("arrow-right", p.faint))
                    .child(div().flex_1().min_w_0().children(daypick::field(
                        view,
                        DayField::CardLast,
                        window,
                        cx,
                    )))
                    .when(all_day, |e| {
                        e.children(length.map(|l| div().text_color(p.muted).child(l)))
                    }),
            ))
            .children(
                daypick::calendar(view, [DayField::CardFirst, DayField::CardLast], window, cx)
                    .map(|c| c.ml(px(26.0))),
            )
            .when(!all_day, |e| {
                e.child(line(&p, "globe", "Z", Input::new(&panel.zone)))
            })
            .child(line(
                &p,
                "repeat",
                "R",
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(chip(&p, repeat_label, cx, |v, w, cx| {
                        v.open_list(PanelList::Repeat(0), w, cx)
                    }))
                    .child(chip(
                        &p,
                        if all_day { "Make it timed" } else { "All day" }.into(),
                        cx,
                        |v, w, cx| v.panel_action(PanelAction::AllDay, w, cx),
                    )),
            ))
            .when_some(
                match panel.picker {
                    Some(PanelList::Repeat(at)) => Some(at),
                    _ => None,
                },
                |e, at| {
                    e.child(list(
                        &p,
                        Repeat::ALL
                            .iter()
                            .map(|r| r.label(start_date, view.prefs.dates))
                            .collect(),
                        at,
                    ))
                    .child(Input::new(&panel.repeat))
                },
            ),
    );

    // People: how many and how they answered, the first few (all on
    // request), then the account's own answer, then a field to add one.
    let (others, me) = d.people_order();
    // A guest's name and photo: the event's own name first, else who the
    // People sources say they are.
    let face = |g: &calzero::view::panel::Guest| {
        let known = view
            .people
            .faces
            .known
            .get(&g.email.trim().to_ascii_lowercase());
        (
            g.name
                .clone()
                .or_else(|| known.and_then(|k| k.name.clone())),
            known.and_then(|k| k.photo.clone()),
        )
    };
    let mut people = section(&p);
    if !d.guests.is_empty() {
        let n = d.guests.iter().filter(|g| !g.resource).count();
        let summary = d.answers_summary().unwrap_or_default();
        let detail = summary
            .split_once(" · ")
            .map(|(_, rest)| rest.replace(" · ", ", "))
            .unwrap_or_default();
        people = people.child(line(
            &p,
            "users",
            "P",
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(format!("{n} participant{}", if n == 1 { "" } else { "s" }))
                        .child(
                            div()
                                .debug_selector(|| "guest-answers".to_owned())
                                .text_color(p.muted)
                                .child(detail),
                        ),
                )
                .child(icon_button(&p, "mail", cx, |v, w, cx| {
                    v.panel_action(PanelAction::MailGuests, w, cx)
                }))
                .child(icon_button(&p, "layers", cx, |v, _, cx| {
                    v.toggle_guest_overlay(cx)
                })),
        ));
        const FEW: usize = 3;
        let shown: Vec<usize> = if panel.all_guests || others.len() <= FEW + 1 {
            others.clone()
        } else {
            others.iter().copied().take(FEW).collect()
        };
        for i in shown {
            let g = &d.guests[i];
            let tag = if g.organizer {
                Some("Organizer")
            } else if g.optional {
                Some("Optional")
            } else if g.resource {
                Some("Room")
            } else {
                None
            };
            let chosen = panel.guest_at == Some(i);
            let (name, photo) = face(g);
            people = people.child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(style::RADIUS_PX))
                    .when(chosen, |e| e.bg(p.selection))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(avatar(
                                name.as_deref(),
                                &g.email,
                                &g.response,
                                photo.as_deref(),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .child(name.clone().unwrap_or_else(|| g.email.clone()))
                                    .when_some(tag, |e, t| {
                                        e.child(
                                            div()
                                                .text_color(p.muted)
                                                .text_size(px(style::TEXT_SMALL_PX))
                                                .child(t),
                                        )
                                    }),
                            )
                            // The chosen guest's actions (↑↓ in the field,
                            // Alt+O, Alt+X).
                            .when(chosen && editable && !g.organizer, |e| {
                                e.child(chip(
                                    &p,
                                    if g.optional { "Required" } else { "Optional" }.into(),
                                    cx,
                                    move |v, w, cx| {
                                        v.panel_action(PanelAction::ToggleOptional(i), w, cx)
                                    },
                                ))
                                .child(icon_button(
                                    &p,
                                    "x",
                                    cx,
                                    move |v, w, cx| {
                                        v.panel_action(PanelAction::RemoveGuest(i), w, cx)
                                    },
                                ))
                            }),
                    )
                    .when_some(g.comment.clone(), |e, c| {
                        e.child(
                            div()
                                .pl(px(30.0))
                                .text_color(p.muted)
                                .child(format!("“{c}”")),
                        )
                    }),
            );
        }
        if !panel.all_guests && others.len() > FEW + 1 {
            people = people.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .text_color(p.muted)
                    .hover(|e| e.text_color(p.foreground))
                    .child(
                        div()
                            .w(px(22.0))
                            .flex()
                            .justify_center()
                            .child(icon("ellipsis-vertical", p.muted)),
                    )
                    .child(format!(
                        "See all {} participants",
                        others.len() + usize::from(me.is_some())
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(p) = &mut v.panel {
                                p.all_guests = true;
                            }
                            cx.notify();
                        }),
                    ),
            );
        }
    }
    if let Some(i) = me {
        let g = &d.guests[i];
        let current = g.response.as_str();
        let (name, photo) = face(g);
        people = people
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(avatar(name.as_deref(), &g.email, current, photo.as_deref()))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .child(name.clone().unwrap_or_else(|| g.email.clone())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(answers(&p, current, cx))
                    .child(icon_button(&p, "pen-line", cx, |v, _, cx| {
                        if let Some(p) = &mut v.panel {
                            p.note_open = !p.note_open;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_color(p.faint)
                            .text_size(px(style::TEXT_HINT_PX))
                            .child("⇧Y/N/M"),
                    ),
            )
            .when(
                panel.note_open || panel.note_for.is_some() || g.comment.is_some(),
                |e| {
                    e.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when_some(panel.note_for, |e, r| {
                                e.child(div().text_color(p.muted).child(match r {
                                    "accepted" => "Yes, with",
                                    "declined" => "No, with",
                                    _ => "Maybe, with",
                                }))
                            })
                            .child(div().flex_1().child(Input::new(&panel.note))),
                    )
                },
            );
    }
    people = people.child(line(
        &p,
        "user-plus",
        "P",
        div()
            .key_context(super::PEOPLE_FIELD_CONTEXT)
            .child(Input::new(&panel.guest)),
    ));
    if let Some(list) = super::people::suggestions(view, super::people::SearchFor::Guest, &p) {
        people = people.child(list);
    }
    col = col.child(people);

    // The call: its service and code, Join.
    let mut call = section(&p);
    call = match (&d.join, d.conference_pending) {
        (Some(url), _) => {
            let service = view
                .calls
                .links
                .iter()
                .find(|l| l.url == *url)
                .map(|l| l.name.clone())
                .or_else(|| calzero::view::panel::call_service(url).map(str::to_owned))
                .unwrap_or_else(|| "Video call".into());
            let code = calzero::view::panel::meeting_code(url);
            call.child(line(
                &p,
                "video",
                "Ctrl+J · J",
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().child(service))
                    .when_some(code, |e, c| e.child(div().text_color(p.muted).child(c)))
                    .child(div().flex_1())
                    .child(primary(&p, "Join", cx, |v, w, cx| {
                        v.panel_action(PanelAction::Join, w, cx)
                    }))
                    .when(view.call_now().is_some() && editable, |e| {
                        e.child(icon_button(&p, "x", cx, |v, w, cx| {
                            v.panel_action(PanelAction::Call(CallChoice::Remove), w, cx)
                        }))
                    }),
            ))
        }
        (None, true) => call.child(line(
            &p,
            "video",
            "J",
            div()
                .text_color(p.muted)
                .child("Google Meet is being set up…"),
        )),
        (None, false) => call.child(line(
            &p,
            "video",
            "J",
            chip(&p, "Add a call".into(), cx, |v, w, cx| {
                v.panel_action(PanelAction::CallList, w, cx)
            }),
        )),
    };
    if let Some(PanelList::Call(at)) = panel.picker {
        call = call.child(list(
            &p,
            panel
                .offered
                .iter()
                .map(|c| match c {
                    CallChoice::Add(provider) => view.calls.name(*provider),
                    CallChoice::Remove => "Remove the call".into(),
                })
                .collect(),
            at,
        ));
    }
    col = col.child(call);

    // The agenda (the description), then where and the links.
    col = col.child(
        section(&p)
            .child(line(&p, "text-align-start", "W", panel.description.clone()))
            .child(line(
                &p,
                "map-pin",
                "L · G",
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .debug_selector(|| "location-field".to_owned())
                            .key_context(super::places::LOCATION_FIELD_CONTEXT)
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&panel.location)),
                    )
                    .when(!panel.location.read(cx).value().trim().is_empty(), |e| {
                        e.child(
                            icon_button(&p, "external-link", cx, |v, w, cx| {
                                v.panel_action(PanelAction::OpenLocation, w, cx)
                            })
                            .id("open-location")
                            .tooltip(|w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("Open in maps (G)")
                                    .build(w, cx)
                            }),
                        )
                    }),
            ))
            .children(super::places::list(view, &p, cx)),
    );
    let mut links = section(&p);
    for (i, (title, url)) in d.links.iter().enumerate() {
        let url = url.clone();
        links = links.child(line(
            &p,
            "paperclip",
            "",
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(chip(&p, title.clone(), cx, move |_, _, cx| {
                    super::links::open(&url, cx)
                }))
                .child(div().flex_1())
                .child(icon_button(&p, "x", cx, move |v, w, cx| {
                    v.panel_action(PanelAction::RemoveLink(i), w, cx)
                })),
        ));
    }
    col = col.child(links.child(line(&p, "link", "K", Input::new(&panel.link))));

    // Where it lives and how it shows: calendar and colour, busy,
    // visibility, reminders, Google Calendar.
    let dot = o
        .as_ref()
        .map(|o| style::accent(&view.snapshot, &p, o))
        .unwrap_or(p.fallback_event);
    col = col.child(
        section(&p)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w(px(14.0))
                            .flex()
                            .justify_center()
                            .child(widgets::dot(dot)),
                    )
                    .child(div().flex_1().overflow_hidden().child(chip(
                        &p,
                        format!("{calendar} · {color_name}"),
                        cx,
                        |v, w, cx| v.open_list(PanelList::Calendar(0), w, cx),
                    )))
                    .child(
                        div()
                            .text_color(p.faint)
                            .text_size(px(style::TEXT_HINT_PX))
                            .child("C"),
                    ),
            )
            .when_some(
                match panel.picker {
                    Some(PanelList::Calendar(at)) => Some((at, None)),
                    Some(PanelList::Color(at)) => Some((usize::MAX, Some(at))),
                    _ => None,
                },
                |e, (cal_at, color_at)| {
                    let choices = view.move_choices();
                    e.child(list(
                        &p,
                        choices
                            .iter()
                            .map(|k| {
                                format!(
                                    "Move to {}",
                                    view.row(*k).map(|r| r.name.clone()).unwrap_or_default()
                                )
                            })
                            .chain(
                                std::iter::once("Calendar's colour".to_owned())
                                    .chain(EVENT_COLORS.iter().map(|c| c.1.to_owned())),
                            )
                            .collect(),
                        if cal_at == usize::MAX {
                            choices.len() + color_at.unwrap_or(0)
                        } else {
                            cal_at
                        },
                    ))
                },
            )
            .child(line(
                &p,
                "eye",
                "B · V",
                div()
                    .flex()
                    .gap_1()
                    .child(chip(
                        &p,
                        if d.busy { "Busy" } else { "Free" }.into(),
                        cx,
                        |v, w, cx| v.panel_action(PanelAction::Busy, w, cx),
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
                        |v, w, cx| v.panel_action(PanelAction::Visibility, w, cx),
                    )),
            ))
            .child(line(&p, "bell", "H", Input::new(&panel.reminders)))
            .when(d.web.is_some(), |e| {
                e.child(line(
                    &p,
                    "external-link",
                    "O",
                    chip(&p, "Open in Google Calendar".into(), cx, |v, w, cx| {
                        v.panel_action(PanelAction::OpenWeb, w, cx)
                    }),
                ))
            }),
    );
    Some(col.into_any_element())
}

/// A Lucide icon from the bundled assets.
pub(super) fn icon(name: &str, color: Hsla) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(14.0))
        .flex_none()
        .text_color(color)
}

/// A part of the card, set off from the one above by a line.
pub(super) fn section(p: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .pt_3()
        .border_t_1()
        .border_color(p.border)
}

/// A row of a section: its icon, `content`, and the keys that reach it,
/// faint at the end.
pub(super) fn line(
    p: &Palette,
    icon_name: &str,
    keys: &'static str,
    content: impl IntoElement,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(icon(icon_name, p.muted))
        .child(div().flex_1().min_w_0().child(content))
        .when(!keys.is_empty(), |e| {
            e.child(
                div()
                    .flex_none()
                    .text_color(p.faint)
                    .text_size(px(style::TEXT_HINT_PX))
                    .child(keys),
            )
        })
}

/// A square button with an icon.
fn icon_button(
    p: &Palette,
    name: &str,
    cx: &mut Context<CalendarView>,
    on_click: impl Fn(&mut CalendarView, &mut Window, &mut Context<CalendarView>) + 'static,
) -> Div {
    widgets::icon_square(name, p.hover, p).on_mouse_down(
        MouseButton::Left,
        cx.listener(move |v, _, w, cx| {
            cx.stop_propagation();
            on_click(v, w, cx);
        }),
    )
}

/// The card's header with the event's illustration across it, fading into
/// the card, and the `controls` in its corner.
fn illustrated(image: std::sync::Arc<Image>, docked: bool, controls: Div, p: &Palette) -> Div {
    let clear = Hsla {
        a: 0.0,
        ..p.surface
    };
    // The card's rim is a pixel wide.
    let corner = px(if docked {
        0.0
    } else {
        style::RADIUS_RAISED_PX - 1.0
    });
    div()
        .debug_selector(|| "event-art".to_owned())
        .flex_none()
        .relative()
        .mx(px(-12.0))
        .h(px(ART_PX))
        .child(
            // A cover reaches past its box.
            div().size_full().overflow_hidden().child(
                img(image)
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .rounded_tl(corner)
                    .rounded_tr(corner),
            ),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                // Over the picture's end, which may be between two pixels,
                // and the card's colour before it.
                .bottom(px(-2.0))
                .h(px(40.0))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(clear, 0.0),
                    linear_color_stop(p.surface, 0.88),
                )),
        )
        .child(
            controls
                .absolute()
                .top(px(8.0))
                .right(px(10.0))
                .pl_2()
                .rounded(px(style::RADIUS_PX))
                .bg(Hsla {
                    a: 0.8,
                    ..p.surface
                }),
        )
}

/// The button that stands out a little (Join): as the others, filled as a
/// chosen one.
fn primary(
    p: &Palette,
    label: &'static str,
    cx: &mut Context<CalendarView>,
    on_click: impl Fn(&mut CalendarView, &mut Window, &mut Context<CalendarView>) + 'static,
) -> Div {
    div()
        .flex_none()
        .h(px(style::CONTROL_PX))
        .px_2()
        .flex()
        .items_center()
        .rounded(px(style::RADIUS_PX))
        .border_1()
        .border_color(p.edge)
        .bg(p.selection)
        .text_size(px(style::TEXT_SMALL_PX))
        .cursor_pointer()
        .hover(|e| e.bg(p.hover))
        .child(label)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, _, w, cx| {
                cx.stop_propagation();
                on_click(v, w, cx);
            }),
        )
}

/// Someone's face, `size` px round: their photo, else their initials on
/// a colour of their own.
pub(super) fn portrait(
    name: Option<&str>,
    email: &str,
    photo: Option<&std::path::Path>,
    size: f32,
) -> Div {
    use calzero::view::panel::{avatar_hue, initials};
    div()
        .flex_none()
        .size(px(size))
        .when_some(photo.map(std::path::Path::to_path_buf), |e, path| {
            e.child(img(path).size_full().rounded_full())
        })
        .when(photo.is_none(), |e| {
            e.child(
                div()
                    .size_full()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(hsla(avatar_hue(email), 0.45, 0.42, 1.0))
                    .text_color(hsla(0.0, 0.0, 1.0, 1.0))
                    .text_size(px((size * 0.4).round()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(initials(name, email)),
            )
        })
}

/// Someone's avatar: [`portrait`], and a badge for their answer (none
/// while it is awaited).
fn avatar(name: Option<&str>, email: &str, response: &str, photo: Option<&std::path::Path>) -> Div {
    let badge = match response {
        "accepted" => Some(("check", hsla(0.38, 0.6, 0.42, 1.0))),
        "declined" => Some(("x", hsla(0.0, 0.65, 0.5, 1.0))),
        "tentative" => Some(("", hsla(0.11, 0.8, 0.5, 1.0))),
        _ => None,
    };
    portrait(name, email, photo, 22.0)
        .relative()
        .when_some(badge, |e, (name, color)| {
            e.child(
                div()
                    .absolute()
                    .right(px(-3.0))
                    .bottom(px(-3.0))
                    .size(px(12.0))
                    .rounded_full()
                    .bg(color)
                    .flex()
                    .items_center()
                    .justify_center()
                    // Maybe has no icon of its own: a question mark.
                    .when(name.is_empty(), |e| {
                        // As big as the icons of the others.
                        e.text_size(px(8.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla(0.0, 0.0, 1.0, 1.0))
                            .child("?")
                    })
                    .when(!name.is_empty(), |e| {
                        e.child(
                            svg()
                                .path(SharedString::from(format!("icons/{name}.svg")))
                                .size(px(8.0))
                                .text_color(hsla(0.0, 0.0, 1.0, 1.0)),
                        )
                    }),
            )
        })
}

/// Yes | No | Maybe with their keys, the account's answer marked.
fn answers(p: &Palette, current: &str, cx: &mut Context<CalendarView>) -> Div {
    let choice = |label: &'static str,
                  keys: &'static str,
                  response: &'static str,
                  cx: &mut Context<CalendarView>| {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .gap_1()
            .whitespace_nowrap()
            .py(px(4.0))
            .cursor_pointer()
            .when(current == response, |e| {
                e.bg(p.selection).font_weight(FontWeight::SEMIBOLD)
            })
            .hover(|e| e.bg(p.hover))
            .child(label)
            .child(
                div()
                    .text_color(p.muted)
                    .text_size(px(style::TEXT_HINT_PX))
                    .font_weight(FontWeight::NORMAL)
                    .child(keys),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    v.panel_action(PanelAction::Answer(response), w, cx);
                }),
            )
    };
    div()
        .flex_1()
        .flex()
        .rounded(px(style::RADIUS_PX))
        .border_1()
        .border_color(p.border)
        .overflow_hidden()
        .child(choice("Yes", "Y", "accepted", cx))
        .child(div().w(px(1.0)).bg(p.border))
        .child(choice("No", "N", "declined", cx))
        .child(div().w(px(1.0)).bg(p.border))
        .child(choice("Maybe", "M", "tentative", cx))
}

/// A small clickable label.
pub(super) fn chip(
    p: &Palette,
    label: String,
    cx: &mut Context<CalendarView>,
    on_click: impl Fn(&mut CalendarView, &mut Window, &mut Context<CalendarView>) + 'static,
) -> Div {
    div()
        .px_2()
        .py(px(2.0))
        .rounded(px(style::RADIUS_PX))
        .border_1()
        .border_color(p.border)
        .cursor_pointer()
        .hover(|e| e.bg(p.hover))
        .overflow_hidden()
        .child(label)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, _, w, cx| {
                cx.stop_propagation();
                on_click(v, w, cx);
            }),
        )
}

/// A list with the row `at` highlighted.
pub(super) fn list(p: &Palette, items: Vec<String>, at: impl Into<Option<usize>>) -> Div {
    let at = at.into();
    div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(p.border)
        .rounded(px(style::RADIUS_PX))
        .children(items.into_iter().enumerate().map(|(i, label)| {
            div()
                .px_2()
                .py(px(2.0))
                .when(Some(i) == at, |e| e.bg(p.selection))
                .child(label)
        }))
}
