//! The command menu (`Ctrl+K`): every command by name, searchable, with
//! its key; `?` opens it as the list of keyboard shortcuts. `↑`/`↓`
//! choose, `Enter` runs the command where the keyboard was, `Esc`
//! closes. Typed text matches as `calzero::view::commands::rank` says.
//!
//! The keys shown are read from the keymap, so the menu never names a key
//! that does something else.

use calzero::store::CalendarKey;
use calzero::view::commands::{Stroke, key_label, rank};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::style::{self, palette};
use super::widgets;
use super::*;

/// The key context around the menu's field.
pub const COMMANDS_CONTEXT: &str = "CommandMenu";

/// Rows shown at once.
const ROWS: usize = 14;

/// What a command does.
pub enum Does {
    Action(Box<dyn Action>),
    /// Shows or hides a calendar.
    Calendar(CalendarKey),
    /// Opens the settings at a row.
    Setting(calzero::view::settings::Place),
}

pub struct Entry {
    pub section: &'static str,
    pub title: String,
    pub keywords: String,
    pub does: Does,
    pub keys: String,
}

/// The open menu.
pub struct CommandMenu {
    pub input: Entity<InputState>,
    pub entries: Vec<Entry>,
    /// Indices into `entries`, best first.
    pub shown: Vec<usize>,
    pub at: usize,
    /// Opened as the list of shortcuts (`?`).
    pub shortcuts: bool,
    back: FocusHandle,
    _subscription: Subscription,
}

impl super::motion::Leave for CommandMenu {
    fn leave(&mut self) {
        self._subscription = Subscription::new(|| {});
    }
}

/// Every command, by section, in the order the menu lists them.
fn table() -> Vec<(&'static str, &'static str, &'static str, Box<dyn Action>)> {
    vec![
        ("Event", "Create an event", "new add", Box::new(CreateEvent)),
        (
            "Event",
            "Quick add…",
            "new natural language sentence",
            Box::new(QuickAdd),
        ),
        (
            "Event",
            "Meet with…",
            "find time people schedule",
            Box::new(MeetWith),
        ),
        (
            "Event",
            "Open the selected event",
            "panel details",
            Box::new(OpenEvent),
        ),
        ("Event", "Edit the title", "rename", Box::new(EditTitle)),
        (
            "Event",
            "Pick the emoji…",
            "icon smiley symbol title",
            Box::new(EditEmoji),
        ),
        ("Event", "Edit the day", "date", Box::new(EditDay)),
        ("Event", "Edit the start", "time", Box::new(EditStart)),
        ("Event", "Edit the end", "time", Box::new(EditEnd)),
        ("Event", "Edit the time zone", "", Box::new(EditZone)),
        (
            "Event",
            "Make it all day (or timed)",
            "",
            Box::new(EditAllDay),
        ),
        (
            "Event",
            "Repeat…",
            "recurrence series",
            Box::new(EditRepeat),
        ),
        (
            "Event",
            "Change the calendar or colour…",
            "move color",
            Box::new(EditCalendar),
        ),
        (
            "Event",
            "Edit the guests",
            "people invite participants",
            Box::new(EditGuests),
        ),
        (
            "Event",
            "Add, swap or remove a call",
            "video call conference google meet microsoft teams zoom link",
            Box::new(EditCall),
        ),
        (
            "Event",
            "Join the call",
            "meet zoom teams video",
            Box::new(JoinCall),
        ),
        (
            "Event",
            "Edit the location",
            "place room",
            Box::new(EditLocation),
        ),
        (
            "Event",
            "Attach a Google Drive file",
            "link attachment",
            Box::new(EditLinks),
        ),
        (
            "Event",
            "Edit the description",
            "notes",
            Box::new(EditDescription),
        ),
        (
            "Event",
            "Edit the reminders",
            "notification alert",
            Box::new(EditReminders),
        ),
        (
            "Event",
            "Show as busy or free",
            "transparency",
            Box::new(EditBusy),
        ),
        (
            "Event",
            "Change the visibility",
            "private public",
            Box::new(EditVisibility),
        ),
        ("Event", "Going: yes", "rsvp accept", Box::new(AnswerYes)),
        ("Event", "Going: no", "rsvp decline", Box::new(AnswerNo)),
        (
            "Event",
            "Going: maybe",
            "rsvp tentative",
            Box::new(AnswerMaybe),
        ),
        (
            "Event",
            "Going: yes, with a note",
            "rsvp comment",
            Box::new(AnswerYesNote),
        ),
        (
            "Event",
            "Going: no, with a note",
            "rsvp comment",
            Box::new(AnswerNoNote),
        ),
        (
            "Event",
            "Going: maybe, with a note",
            "rsvp comment",
            Box::new(AnswerMaybeNote),
        ),
        (
            "Event",
            "Show the guests' free/busy",
            "availability overlay",
            Box::new(GuestOverlay),
        ),
        (
            "Event",
            "E-mail the guests",
            "mail participants",
            Box::new(MailGuests),
        ),
        (
            "Event",
            "Open in Google Calendar",
            "web browser",
            Box::new(OpenInGoogle),
        ),
        (
            "Event",
            "Open the location in maps",
            "address place map directions google",
            Box::new(OpenLocation),
        ),
        (
            "Event",
            "Export the selected events (ICS)",
            "ical file download",
            Box::new(ExportEvents),
        ),
        (
            "Event",
            "Duplicate the selected events",
            "copy",
            Box::new(DuplicateEvents),
        ),
        (
            "Event",
            "Copy the selected events",
            "clipboard",
            Box::new(CopyEvents),
        ),
        (
            "Event",
            "Cut the selected events",
            "clipboard",
            Box::new(CutEvents),
        ),
        (
            "Event",
            "Paste under the mouse",
            "clipboard",
            Box::new(PasteEvents),
        ),
        (
            "Event",
            "Delete the selected events",
            "remove",
            Box::new(DeleteEvents),
        ),
        (
            "Event",
            "Delete the selected events at once",
            "remove now",
            Box::new(DeleteEventsAtOnce),
        ),
        (
            "Event",
            "Move 15 minutes earlier",
            "nudge",
            Box::new(EventsEarlier),
        ),
        (
            "Event",
            "Move 15 minutes later",
            "nudge",
            Box::new(EventsLater),
        ),
        (
            "Event",
            "Make 15 minutes shorter",
            "resize",
            Box::new(EventsShorter),
        ),
        (
            "Event",
            "Make 15 minutes longer",
            "resize",
            Box::new(EventsLonger),
        ),
        (
            "Event",
            "Move a day earlier",
            "nudge",
            Box::new(EventsDayEarlier),
        ),
        (
            "Event",
            "Move a day later",
            "nudge",
            Box::new(EventsDayLater),
        ),
        ("Event", "Undo", "back revert", Box::new(Undo)),
        (
            "Selection",
            "Select the next event",
            "",
            Box::new(SelectNextEvent),
        ),
        (
            "Selection",
            "Select the previous event",
            "",
            Box::new(SelectPreviousEvent),
        ),
        (
            "Selection",
            "Select all shown events",
            "",
            Box::new(SelectAllEvents),
        ),
        (
            "Selection",
            "Select the event under the mouse",
            "toggle hovered",
            Box::new(ToggleHoveredEvent),
        ),
        (
            "Navigation",
            "Search events…",
            "find",
            Box::new(SearchEvents),
        ),
        ("Navigation", "Go to today", "now", Box::new(GoToToday)),
        (
            "Event",
            "Invitations to answer…",
            "inbox invites rsvp pending",
            Box::new(OpenInbox),
        ),
        (
            "Event",
            "Out of office…",
            "vacation holiday away ooo decline days off",
            Box::new(OpenAway),
        ),
        (
            "Event",
            "Turn out of office off",
            "vacation holiday away ooo end cancel remove",
            Box::new(AwayOff),
        ),
        (
            "Event",
            "Out of office: not for this event",
            "vacation offer dismiss hide",
            Box::new(KeepIn),
        ),
        ("Navigation", "Go to date…", "jump", Box::new(GoToDate)),
        (
            "Navigation",
            "Next period",
            "forward week",
            Box::new(NextPeriod),
        ),
        (
            "Navigation",
            "Previous period",
            "back week",
            Box::new(PreviousPeriod),
        ),
        ("View", "Show a day", "1", Box::new(ShowDay)),
        ("View", "Show 2 days", "", Box::new(ShowDays2)),
        ("View", "Show 3 days", "", Box::new(ShowDays3)),
        ("View", "Show 4 days", "", Box::new(ShowDays4)),
        ("View", "Show 5 days", "work week", Box::new(ShowDays5)),
        ("View", "Show 6 days", "", Box::new(ShowDays6)),
        ("View", "Show 7 days", "", Box::new(ShowDays7)),
        ("View", "Show 8 days", "", Box::new(ShowDays8)),
        ("View", "Show 9 days", "", Box::new(ShowDays9)),
        ("View", "Show the week", "", Box::new(ShowWeek)),
        ("View", "Show the month", "", Box::new(ShowMonth)),
        (
            "View",
            "Show as a list (agenda)",
            "agenda list",
            Box::new(ToggleAgenda),
        ),
        (
            "View",
            "Zoom hours in",
            "density bigger",
            Box::new(ZoomHoursIn),
        ),
        (
            "View",
            "Zoom hours out",
            "density smaller",
            Box::new(ZoomHoursOut),
        ),
        (
            "View",
            "Default hour size",
            "zoom reset",
            Box::new(ResetHourZoom),
        ),
        (
            "View",
            "Fit the whole day",
            "zoom hours screen density",
            Box::new(FitDay),
        ),
        (
            "View",
            "Expand or collapse the all-day lane",
            "",
            Box::new(CycleAllDayLane),
        ),
        (
            "View",
            "Show or hide declined events",
            "",
            Box::new(ToggleDeclined),
        ),
        (
            "View",
            "Show or hide weekends",
            "hide days",
            Box::new(ToggleWeekends),
        ),
        (
            "View",
            "Show or hide the sidebar",
            "calendar list",
            Box::new(ToggleSidebar),
        ),
        (
            "View",
            "Dock or float the event panel",
            "undock card side",
            Box::new(TogglePanelDock),
        ),
        ("View", "Refresh", "sync reload poll", Box::new(Refresh)),
        (
            "People",
            "Add someone's calendar…",
            "colleague workspace teammate pin subscribe",
            Box::new(Teammates),
        ),
        (
            "Time zones",
            "Travel to a time zone…",
            "zone",
            Box::new(TravelToZone),
        ),
        (
            "Time zones",
            "Travel back home",
            "zone",
            Box::new(TravelBack),
        ),
        (
            "Time zones",
            "Use the system's new time zone",
            "zone travel changed",
            Box::new(AcceptSystemZone),
        ),
        (
            "Time zones",
            "Keep the time zone (not the system's new one)",
            "zone travel changed",
            Box::new(KeepZone),
        ),
        (
            "Time zones",
            "Time zones…",
            "clock columns",
            Box::new(OpenTimeZones),
        ),
        (
            "Calendars",
            "Go to the calendar list",
            "sidebar",
            Box::new(FocusCalendarList),
        ),
        (
            "Calendars",
            "The chosen calendar's menu…",
            "hide show default move remove options",
            Box::new(CalendarMenu),
        ),
        (
            "Calendars",
            "The chosen calendar's colours…",
            "color palette",
            Box::new(CalendarColors),
        ),
        (
            "Calendars",
            "The chosen calendar's settings…",
            "reminders color default",
            Box::new(CalendarSettings),
        ),
        (
            "Accounts",
            "Accounts…",
            "sign in out google",
            Box::new(OpenAccounts),
        ),
        (
            "App",
            "Settings…",
            "preferences options theme clock week general",
            Box::new(OpenSettings),
        ),
        (
            "App",
            "Settings: calendars and their default reminders…",
            "reminders default notifications colour color hide show calendar list",
            Box::new(SettingsCalendars),
        ),
        (
            "App",
            "Settings: notifications…",
            "reminders alerts upcoming meeting sound snooze invitations desktop",
            Box::new(SettingsNotifications),
        ),
        (
            "App",
            "Settings: conferencing…",
            "google meet microsoft teams zoom video call link conference",
            Box::new(SettingsConferencing),
        ),
        (
            "App",
            "Settings: out of office…",
            "vacation holiday away message title decline offer",
            Box::new(SettingsAway),
        ),
        (
            "App",
            "Update calzero",
            "upgrade new version release check install",
            Box::new(UpdateCalzero),
        ),
        (
            "App",
            "Not now for this update",
            "dismiss update hide later",
            Box::new(DismissUpdate),
        ),
        (
            "App",
            "About calzero",
            "version build release info",
            Box::new(OpenAbout),
        ),
        (
            "App",
            "Show keyboard shortcuts",
            "help keys",
            Box::new(ShowShortcuts),
        ),
        ("App", "Quit", "exit close", Box::new(Quit)),
    ]
}

impl CalendarView {
    /// `Ctrl+K` (or `?` with `shortcuts`): the menu, from where the
    /// keyboard is; again closes it.
    pub(super) fn open_commands(
        &mut self,
        shortcuts: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.form_or_question_open(cx) {
            return;
        }
        if self.commands_menu.is_some() {
            self.close_commands(window, cx);
            return;
        }
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let label = |action: &dyn Action| -> String {
            keymap
                .bindings_for_action(action)
                .next()
                .map(|b| {
                    let strokes: Vec<Stroke> = b
                        .keystrokes()
                        .iter()
                        .map(|k| {
                            let k = k.inner();
                            Stroke {
                                control: k.modifiers.control,
                                alt: k.modifiers.alt,
                                shift: k.modifiers.shift,
                                key: &k.key,
                            }
                        })
                        .collect();
                    key_label(&strokes)
                })
                .unwrap_or_default()
        };
        let mut entries: Vec<Entry> = table()
            .into_iter()
            .map(|(section, title, keywords, action)| Entry {
                section,
                title: title.to_owned(),
                keywords: keywords.to_owned(),
                keys: label(&*action),
                does: Does::Action(action),
            })
            .collect();
        for row in &self.snapshot.rows {
            let shown = row.shown;
            entries.push(Entry {
                section: "Calendars",
                title: format!(
                    "{} “{}” ({})",
                    if shown { "Hide" } else { "Show" },
                    row.name,
                    row.account
                ),
                keywords: "calendar toggle".to_owned(),
                keys: String::new(),
                does: Does::Calendar(row.key),
            });
        }
        // Each row of the settings, to open them at it (not among the
        // shortcuts: they have no key); the sections that are only a way
        // to a dialog have commands of their own.
        use calzero::view::settings::{Place, Section};
        for place in Place::all() {
            if !shortcuts
                && let Place::Row(section, row) = place
                && !matches!(
                    section,
                    Section::Accounts | Section::Shortcuts | Section::About
                )
            {
                entries.push(Entry {
                    section: "Settings",
                    title: format!("Settings: {}", row.label()),
                    keywords: place.keywords(),
                    keys: String::new(),
                    does: Does::Setting(place),
                });
            }
        }
        drop(keymap);
        // Back exactly where the keyboard was, a text field included.
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.current_focus(window));
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if shortcuts {
                "Search the keyboard shortcuts"
            } else {
                "Type a command"
            })
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |v, input, e: &InputEvent, window, cx| match e {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    v.commands_typed(&text, cx);
                }
                InputEvent::PressEnter { .. } => v.run_command(None, window, cx),
                _ => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        let shown = (0..entries.len()).collect();
        self.commands_menu = Some(CommandMenu {
            input,
            entries,
            shown,
            at: 0,
            shortcuts,
            back,
            _subscription: sub,
        });
        cx.notify();
    }

    fn commands_typed(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(m) = &mut self.commands_menu else {
            return;
        };
        let items: Vec<(&str, &str)> = m
            .entries
            .iter()
            .map(|e| (e.title.as_str(), e.keywords.as_str()))
            .collect();
        m.shown = rank(text, &items);
        m.at = 0;
        cx.notify();
    }

    pub(super) fn commands_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(m) = &mut self.commands_menu
            && !m.shown.is_empty()
        {
            let n = m.shown.len() as isize;
            m.at = (m.at as isize + by).rem_euclid(n) as usize;
            cx.notify();
        }
    }

    /// `Enter` or a click: the command runs where the keyboard was.
    pub(super) fn run_command(
        &mut self,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(m) = self.commands_menu.take() else {
            return;
        };
        window.focus(&m.back, cx);
        let does = m
            .shown
            .get(row.unwrap_or(m.at))
            .and_then(|&i| m.entries.get(i))
            .map(|e| match &e.does {
                Does::Action(action) => Does::Action(action.boxed_clone()),
                Does::Calendar(key) => Does::Calendar(*key),
                Does::Setting(place) => Does::Setting(*place),
            });
        self.depart(|d| &mut d.commands, m, cx);
        match does {
            Some(Does::Action(action)) => window.dispatch_action(action, cx),
            Some(Does::Calendar(key)) => self.toggle_calendar_shown(key, cx),
            Some(Does::Setting(place)) => self.open_settings_place(place, window, cx),
            None => {}
        }
        cx.notify();
    }

    pub(super) fn close_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = self.commands_menu.take() {
            window.focus(&m.back, cx);
            self.depart(|d| &mut d.commands, m, cx);
            cx.notify();
        }
    }
}

/// The open menu, over everything.
pub fn render(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let m = view.commands_menu.as_ref()?;
    let p = palette();
    // The chosen row stays in sight.
    let first = m.at.saturating_sub(ROWS - 1);
    let mut list = div().flex().flex_col();
    let mut last_section = "";
    for (row, &i) in m.shown.iter().enumerate().skip(first).take(ROWS) {
        let e = &m.entries[i];
        if e.section != last_section {
            last_section = e.section;
            list = list.child(
                div()
                    .px_2()
                    .pt_1()
                    .text_size(px(style::TEXT_HINT_PX))
                    .text_color(p.muted)
                    .child(e.section),
            );
        }
        list = list.child(
            div()
                .flex()
                .gap_3()
                .px_2()
                .py(px(3.0))
                .rounded(px(style::RADIUS_PX))
                .cursor_pointer()
                .when(row == m.at, |d| d.bg(p.selection))
                .hover(|d| d.bg(p.hover))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, w, cx| {
                        cx.stop_propagation();
                        v.run_command(Some(row), w, cx);
                    }),
                )
                .child(div().flex_1().child(e.title.clone()))
                .child(
                    div()
                        .text_color(if m.shortcuts { p.foreground } else { p.muted })
                        .child(e.keys.clone()),
                ),
        );
    }
    if m.shown.is_empty() {
        list = list.child(div().px_2().py_1().text_color(p.muted).child("No command"));
    }
    Some(
        div()
            .absolute()
            .inset_0()
            .pt(px(super::style::TOOLBAR_PX + 24.0))
            .flex()
            .justify_center()
            .items_start()
            .bg(hsla(0.0, 0.0, 0.0, 0.35))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                widgets::press_beside(cx, |v, w, cx| v.close_commands(w, cx)),
            )
            .child(
                div()
                    .key_context(COMMANDS_CONTEXT)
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
                    .child(Input::new(&m.input))
                    .child(list)
                    .child(
                        div()
                            .px_2()
                            .text_color(p.muted)
                            .text_size(px(style::TEXT_HINT_PX))
                            .child(format!(
                                "{} commands · ↑↓ choose · Enter runs · Esc closes",
                                m.shown.len()
                            )),
                    ),
            )
            .into_any_element(),
    )
}
