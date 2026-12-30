//! The GPUI app: one window with the calendar views. Views map state to
//! elements and input to actions; the logic they use lives in the library
//! (`calzero::view`), the data comes from [`data`].

mod about;
mod accounts;
mod agenda;
mod art;
mod ask;
mod away;
mod bench;
mod calendar;
mod clip;
mod commands;
mod control;
mod create;
mod data;
mod daypick;
mod draft;
mod drag;
mod edit;
mod emojipick;
mod export;
mod inbox;
mod links;
mod menu;
mod month;
mod motion;
mod notify;
mod panel;
mod people;
mod pin;
mod places;
mod quickadd;
mod rich;
mod search;
mod select;
mod settings;
mod sidebar;
mod style;
mod time_grid;
mod update;
mod wheel;
mod widgets;
mod zones;

#[cfg(test)]
mod tests;

use gpui_kit::*;

use calendar::CalendarView;

/// The key context of the calendar grid. Single-key commands bind here
/// only, so they never fire while a text field has focus.
pub const GRID_CONTEXT: &str = "CalendarGrid";
/// The key context of the sidebar's calendar list.
pub const LIST_CONTEXT: &str = "CalendarList";
/// The key context of the "go to date" field.
pub const GO_TO_CONTEXT: &str = "GoToDate";
/// The key context of a new event's panel (its title field).
pub const NEW_EVENT_CONTEXT: &str = "NewEvent";
/// The question a change asks first (`ask.rs`).
pub const ASK_CONTEXT: &str = "EditAsk";
/// The event panel (`panel.rs`); its chords work when no field of it has
/// the keyboard.
pub const PANEL_CONTEXT: &str = "EventPanel";
/// The key context of the time zones dialog.
pub const ZONES_CONTEXT: &str = "TimeZones";
/// The key context of the zone search (and the zone label field).
pub const ZONE_PICKER_CONTEXT: &str = "ZonePicker";
/// The key context of the accounts dialog.
pub const ACCOUNTS_CONTEXT: &str = "Accounts";
/// Around a field that takes people (the panel's guests, Meet with,
/// teammates): `↑`/`↓` choose a suggestion.
pub const PEOPLE_FIELD_CONTEXT: &str = "PeopleField";

actions!(
    calzero,
    [
        ShowDay,
        ShowDays2,
        ShowDays3,
        ShowDays4,
        ShowDays5,
        ShowDays6,
        ShowDays7,
        ShowDays8,
        ShowDays9,
        ShowWeek,
        ShowMonth,
        GoToToday,
        NextPeriod,
        PreviousPeriod,
        Refresh,
        ZoomHoursIn,
        ZoomHoursOut,
        ResetHourZoom,
        FitDay,
        CycleAllDayLane,
        ToggleSidebar,
        TogglePanelDock,
        FocusCalendarList,
        FocusGrid,
        GoToDate,
        CloseGoToDate,
        ToggleDeclined,
        ToggleWeekends,
        MoveLeft,
        MoveRight,
        MoveUp,
        MoveDown,
        SelectPreviousCalendar,
        SelectNextCalendar,
        ToggleCalendar,
        NextCalendarColor,
        PreviousCalendarColor,
        ResetCalendarColor,
        MakeDefaultCalendar,
        MoveCalendarUp,
        MoveCalendarDown,
        RemoveCalendar,
        CalendarMenu,
        CalendarColors,
        CalendarSettings,
        OpenAccounts,
        AccountsUp,
        AccountsDown,
        AccountsEnter,
        AccountsSignOut,
        AccountsRevoke,
        AccountsSignInAgain,
        AccountsEscape,
        CopySignInLink,
        TravelToZone,
        TravelBack,
        OpenTimeZones,
        ZonesUp,
        ZonesDown,
        ZonesEnter,
        ZonesRename,
        ZonesRemove,
        ZonesMoveLeft,
        ZonesMoveRight,
        CloseTimeZones,
        ClosePicker,
        CreateEvent,
        CancelDraft,
        DraftEarlier,
        DraftLater,
        DraftShorter,
        DraftLonger,
        DraftDayEarlier,
        DraftDayLater,
        DraftDayShorter,
        DraftDayLonger,
        DraftToggleAllDay,
        SubmitDraft,
        DraftNextField,
        DraftPreviousField,
        DraftRepeat,
        DraftCalendar,
        DraftColor,
        DraftCall,
        DraftBusy,
        DraftVisibility,
        DraftRemoveGuest,
        DraftRemoveLink,
        DraftBringBack,
        DraftListUp,
        DraftListDown,
        DraftListEnter,
        ToggleHoveredEvent,
        SelectNextEvent,
        SelectPreviousEvent,
        SelectAllEvents,
        DeleteEvents,
        DeleteEventsAtOnce,
        Undo,
        EventsEarlier,
        EventsLater,
        EventsShorter,
        EventsLonger,
        EventsDayEarlier,
        EventsDayLater,
        AskThis,
        AskFollowing,
        AskAll,
        AskNotify,
        AskTab,
        AskCancel,
        DuplicateEvents,
        CopyEvents,
        CutEvents,
        PasteEvents,
        OpenEvent,
        PanelEscape,
        PanelUp,
        PanelDown,
        PanelEnter,
        JoinCall,
        EditTitle,
        EditEmoji,
        EditDay,
        EditStart,
        EditEnd,
        EditZone,
        EditAllDay,
        EditRepeat,
        EditCalendar,
        EditGuests,
        EditCall,
        EditLocation,
        EditLinks,
        EditDescription,
        EditReminders,
        EditBusy,
        EditVisibility,
        AnswerYes,
        AnswerNo,
        AnswerMaybe,
        MailGuests,
        OpenInGoogle,
        OpenLocation,
        PlaceUp,
        PlaceDown,
        PlaceEscape,
        DayUp,
        DayDown,
        DayLeft,
        DayRight,
        DayMonthBack,
        DayMonthOn,
        DayTake,
        DayEscape,
        PickEmoji,
        EmojiLeft,
        EmojiRight,
        EmojiUp,
        EmojiDown,
        EmojiRemove,
        EmojiEscape,
        AnswerYesNote,
        AnswerNoNote,
        AnswerMaybeNote,
        GuestOverlay,
        MeetWith,
        Teammates,
        PeopleUp,
        PeopleDown,
        PeopleEscape,
        MeetShorter,
        MeetLonger,
        GuestOptional,
        GuestRemove,
        AcceptSystemZone,
        KeepZone,
        OpenInbox,
        InboxUp,
        InboxDown,
        InboxYes,
        InboxDismiss,
        InboxNo,
        InboxMaybe,
        InboxShow,
        CloseInbox,
        OpenSettings,
        SettingsUp,
        SettingsDown,
        SettingsBack,
        SettingsRemove,
        SettingsForward,
        CloseSettings,
        SettingsFind,
        SettingsFindUp,
        SettingsFindDown,
        SettingsNextSection,
        SettingsPreviousSection,
        SettingsGeneral,
        SettingsCalendars,
        SettingsNotifications,
        SettingsConferencing,
        SettingsAccounts,
        SettingsShortcuts,
        SettingsAbout,
        OpenAway,
        KeepIn,
        SettingsAway,
        CloseAway,
        AwayConfirm,
        AwayAccount,
        AwayNew,
        AwayUp,
        AwayDown,
        AwayToggle,
        AwayToggleAll,
        AwayRemove,
        AwayOff,
        AwayTab,
        AwayBackTab,
        OpenAbout,
        CloseAbout,
        UpdateCalzero,
        DismissUpdate,
        ToggleAgenda,
        ExportEvents,
        QuickAdd,
        CloseQuickAdd,
        QuickAddBringBack,
        SearchEvents,
        SearchUp,
        SearchDown,
        SearchEscape,
        OpenCommands,
        ShowShortcuts,
        CommandsUp,
        CommandsDown,
        CommandsEscape,
        MenuUp,
        MenuDown,
        MenuEnter,
        MenuEscape,
        Quit,
    ]
);

/// Every binding of the calendar window. Check here for collisions before
/// adding one.
fn key_bindings() -> Vec<KeyBinding> {
    let grid = Some(GRID_CONTEXT);
    let list = Some(LIST_CONTEXT);
    let grid_or_list = Some("CalendarGrid || CalendarList");
    let accounts = Some(ACCOUNTS_CONTEXT);
    let zones = Some(ZONES_CONTEXT);
    // The question's letters, not while its note takes text; and the note.
    let ask_keys = Some("EditAsk && !Input");
    let ask_note = Some("EditAsk > Input");
    // The panel's own keys, never while one of its fields takes text.
    let panel_keys = Some("EventPanel && !Input");
    // Its single letters, not while a list is open in it; and that list's.
    let card_keys = Some("EventPanel && !Input && !PanelList");
    let card_list = Some("PanelList && !Input");
    // Inside a people field: before the field's own keys.
    let people_field = Some("PeopleField > Input");
    // The location field, its address suggestions under it.
    let location_field = Some("LocationField > Input");
    // The form of a new event: in a field, on the form itself, and its
    // guest field.
    let draft_field = Some("NewEvent > Input");
    let draft_keys = Some("NewEvent && !Input");
    let draft_guest = Some("DraftGuest > Input");
    let day_pick = Some("DayPick > Input");
    let emoji = Some("EmojiPick > Input");
    let menu = Some(menu::MENU_CONTEXT);
    let settings = Some(settings::SETTINGS_CONTEXT);
    // The dialog's own keys, never while its field takes text.
    let settings_keys = Some("Settings && !Input");
    let about = Some(about::ABOUT_CONTEXT);
    // Out of office: the dialog, and its fields before their own keys.
    let away_keys = Some("Away && !Input");
    let away_field = Some("Away > Input");
    let inbox = Some(inbox::INBOX_CONTEXT);
    let commands_field = Some("CommandMenu > Input");
    let search_field = Some("EventSearch > Input");
    let mut bindings = vec![
        KeyBinding::new("1", ShowDay, grid),
        KeyBinding::new("d", ShowDay, grid),
        KeyBinding::new("2", ShowDays2, grid),
        KeyBinding::new("3", ShowDays3, grid),
        KeyBinding::new("4", ShowDays4, grid),
        KeyBinding::new("5", ShowDays5, grid),
        KeyBinding::new("6", ShowDays6, grid),
        KeyBinding::new("7", ShowDays7, grid),
        KeyBinding::new("8", ShowDays8, grid),
        KeyBinding::new("9", ShowDays9, grid),
        KeyBinding::new("0", ShowWeek, grid),
        KeyBinding::new("w", ShowWeek, grid),
        KeyBinding::new("m", ShowMonth, grid),
        KeyBinding::new("t", GoToToday, grid),
        KeyBinding::new("shift-right", NextPeriod, grid),
        KeyBinding::new("shift-left", PreviousPeriod, grid),
        KeyBinding::new("ctrl-r", Refresh, None),
        // Shift+Ctrl+. / , / 0 / 9. GPUI may report the shifted character
        // instead of shift plus the key, so every spelling is bound: US
        // (`>`, `<`, `)`, `(`) and Czech QWERTY (`:`, `?`; its Shift+é is 0,
        // Shift+í 9).
        KeyBinding::new("ctrl-shift-.", ZoomHoursIn, grid),
        KeyBinding::new("ctrl->", ZoomHoursIn, grid),
        KeyBinding::new("ctrl-:", ZoomHoursIn, grid),
        KeyBinding::new("ctrl-shift-,", ZoomHoursOut, grid),
        KeyBinding::new("ctrl-<", ZoomHoursOut, grid),
        KeyBinding::new("ctrl-?", ZoomHoursOut, grid),
        KeyBinding::new("ctrl-shift-0", ResetHourZoom, grid),
        KeyBinding::new("ctrl-)", ResetHourZoom, grid),
        KeyBinding::new("ctrl-shift-9", FitDay, grid),
        KeyBinding::new("ctrl-(", FitDay, grid),
        KeyBinding::new("ctrl-shift-a", CycleAllDayLane, grid),
        KeyBinding::new("ctrl-shift-d", ToggleDeclined, grid_or_list),
        KeyBinding::new("ctrl-shift-e", ToggleWeekends, grid_or_list),
        // `` ` `` is the old app's key; on Czech QWERTY that key types `;`,
        // and Ctrl+B works on any layout.
        KeyBinding::new("`", ToggleSidebar, grid_or_list),
        KeyBinding::new(";", ToggleSidebar, grid_or_list),
        KeyBinding::new("ctrl-b", ToggleSidebar, grid_or_list),
        // From the days and from anywhere in the panel, its fields included.
        KeyBinding::new("ctrl-shift-b", TogglePanelDock, grid),
        KeyBinding::new("ctrl-shift-b", TogglePanelDock, Some(PANEL_CONTEXT)),
        KeyBinding::new(".", GoToDate, grid_or_list),
        KeyBinding::new("escape", CloseGoToDate, Some(GO_TO_CONTEXT)),
        KeyBinding::new("left", MoveLeft, grid),
        KeyBinding::new("right", MoveRight, grid),
        KeyBinding::new("up", MoveUp, grid),
        KeyBinding::new("down", MoveDown, grid),
        KeyBinding::new("tab", FocusCalendarList, grid),
        // The calendar list (sidebar), when it has focus.
        KeyBinding::new("tab", FocusGrid, list),
        KeyBinding::new("escape", FocusGrid, list),
        KeyBinding::new("up", SelectPreviousCalendar, list),
        KeyBinding::new("k", SelectPreviousCalendar, list),
        KeyBinding::new("down", SelectNextCalendar, list),
        KeyBinding::new("j", SelectNextCalendar, list),
        KeyBinding::new("space", ToggleCalendar, list),
        KeyBinding::new("c", NextCalendarColor, list),
        KeyBinding::new("right", NextCalendarColor, list),
        KeyBinding::new("left", PreviousCalendarColor, list),
        KeyBinding::new("shift-c", ResetCalendarColor, list),
        KeyBinding::new("alt-c", CalendarColors, list),
        KeyBinding::new("o", CalendarMenu, list),
        KeyBinding::new("s", CalendarSettings, list),
        KeyBinding::new("enter", MakeDefaultCalendar, list),
        KeyBinding::new("alt-up", MoveCalendarUp, list),
        KeyBinding::new("alt-down", MoveCalendarDown, list),
        // Someone else's calendar out of the list: the first press asks,
        // the second sends.
        KeyBinding::new("delete", RemoveCalendar, list),
        KeyBinding::new("backspace", RemoveCalendar, list),
        // The accounts dialog.
        KeyBinding::new("a", OpenAccounts, grid_or_list),
        KeyBinding::new("up", AccountsUp, accounts),
        KeyBinding::new("k", AccountsUp, accounts),
        KeyBinding::new("down", AccountsDown, accounts),
        KeyBinding::new("j", AccountsDown, accounts),
        KeyBinding::new("enter", AccountsEnter, accounts),
        KeyBinding::new("delete", AccountsSignOut, accounts),
        KeyBinding::new("backspace", AccountsSignOut, accounts),
        KeyBinding::new("r", AccountsRevoke, accounts),
        KeyBinding::new("s", AccountsSignInAgain, accounts),
        KeyBinding::new("escape", AccountsEscape, accounts),
        KeyBinding::new("ctrl-c", CopySignInLink, accounts),
        // Time zones.
        KeyBinding::new("z", TravelToZone, grid_or_list),
        KeyBinding::new("escape", TravelBack, grid),
        KeyBinding::new("shift-z", OpenTimeZones, grid_or_list),
        KeyBinding::new("up", ZonesUp, zones),
        KeyBinding::new("k", ZonesUp, zones),
        KeyBinding::new("down", ZonesDown, zones),
        KeyBinding::new("j", ZonesDown, zones),
        KeyBinding::new("enter", ZonesEnter, zones),
        KeyBinding::new("r", ZonesRename, zones),
        KeyBinding::new("delete", ZonesRemove, zones),
        KeyBinding::new("backspace", ZonesRemove, zones),
        KeyBinding::new("alt-up", ZonesMoveLeft, zones),
        KeyBinding::new("alt-down", ZonesMoveRight, zones),
        KeyBinding::new("escape", CloseTimeZones, zones),
        KeyBinding::new("escape", ClosePicker, Some(ZONE_PICKER_CONTEXT)),
        // New events.
        KeyBinding::new("c", CreateEvent, grid),
        KeyBinding::new("x", ToggleHoveredEvent, grid),
        KeyBinding::new("n", SelectNextEvent, grid),
        KeyBinding::new("b", SelectPreviousEvent, grid),
        KeyBinding::new("shift-n", SelectPreviousEvent, grid),
        KeyBinding::new("ctrl-a", SelectAllEvents, grid),
        KeyBinding::new("delete", DeleteEvents, grid),
        KeyBinding::new("backspace", DeleteEvents, grid),
        KeyBinding::new("ctrl-delete", DeleteEventsAtOnce, grid),
        KeyBinding::new("ctrl-backspace", DeleteEventsAtOnce, grid),
        KeyBinding::new("ctrl-z", Undo, grid),
        KeyBinding::new("ctrl-d", DuplicateEvents, grid),
        KeyBinding::new("ctrl-c", CopyEvents, grid),
        KeyBinding::new("ctrl-x", CutEvents, grid),
        KeyBinding::new("ctrl-v", PasteEvents, grid),
        KeyBinding::new("enter", OpenEvent, grid),
        KeyBinding::new("e t", EditTitle, grid),
        KeyBinding::new("e t", EditTitle, panel_keys),
        KeyBinding::new("e u", EditEmoji, grid),
        KeyBinding::new("e u", EditEmoji, panel_keys),
        KeyBinding::new("e d", EditDay, grid),
        KeyBinding::new("e d", EditDay, panel_keys),
        KeyBinding::new("e s", EditStart, grid),
        KeyBinding::new("e s", EditStart, panel_keys),
        KeyBinding::new("e q", EditEnd, grid),
        KeyBinding::new("e q", EditEnd, panel_keys),
        KeyBinding::new("e z", EditZone, grid),
        KeyBinding::new("e z", EditZone, panel_keys),
        KeyBinding::new("e a", EditAllDay, grid),
        KeyBinding::new("e a", EditAllDay, panel_keys),
        KeyBinding::new("e r", EditRepeat, grid),
        KeyBinding::new("e r", EditRepeat, panel_keys),
        KeyBinding::new("e c", EditCalendar, grid),
        KeyBinding::new("e c", EditCalendar, panel_keys),
        KeyBinding::new("e p", EditGuests, grid),
        KeyBinding::new("e p", EditGuests, panel_keys),
        KeyBinding::new("e j", EditCall, grid),
        KeyBinding::new("e j", EditCall, panel_keys),
        KeyBinding::new("e l", EditLocation, grid),
        KeyBinding::new("e l", EditLocation, panel_keys),
        KeyBinding::new("e k", EditLinks, grid),
        KeyBinding::new("e k", EditLinks, panel_keys),
        KeyBinding::new("e w", EditDescription, grid),
        KeyBinding::new("e w", EditDescription, panel_keys),
        KeyBinding::new("e h", EditReminders, grid),
        KeyBinding::new("e h", EditReminders, panel_keys),
        KeyBinding::new("e b", EditBusy, grid),
        KeyBinding::new("e b", EditBusy, panel_keys),
        KeyBinding::new("e v", EditVisibility, grid),
        KeyBinding::new("e v", EditVisibility, panel_keys),
        KeyBinding::new("e y", AnswerYes, grid),
        KeyBinding::new("e y", AnswerYes, panel_keys),
        KeyBinding::new("e n", AnswerNo, grid),
        KeyBinding::new("e n", AnswerNo, panel_keys),
        KeyBinding::new("e m", AnswerMaybe, grid),
        KeyBinding::new("e m", AnswerMaybe, panel_keys),
        KeyBinding::new("e e", MailGuests, grid),
        KeyBinding::new("e e", MailGuests, panel_keys),
        KeyBinding::new("e o", OpenInGoogle, grid),
        KeyBinding::new("e o", OpenInGoogle, panel_keys),
        KeyBinding::new("e g", OpenLocation, grid),
        KeyBinding::new("e g", OpenLocation, panel_keys),
        KeyBinding::new("up", PlaceUp, location_field),
        KeyBinding::new("down", PlaceDown, location_field),
        KeyBinding::new("escape", PlaceEscape, location_field),
        KeyBinding::new("escape", PanelEscape, Some(PANEL_CONTEXT)),
        KeyBinding::new("up", PanelUp, panel_keys),
        KeyBinding::new("down", PanelDown, panel_keys),
        KeyBinding::new("enter", PanelEnter, panel_keys),
        // People.
        KeyBinding::new("e f", GuestOverlay, grid),
        KeyBinding::new("e f", GuestOverlay, panel_keys),
        KeyBinding::new("e shift-y", AnswerYesNote, grid),
        KeyBinding::new("e shift-y", AnswerYesNote, panel_keys),
        KeyBinding::new("e shift-n", AnswerNoNote, grid),
        KeyBinding::new("e shift-n", AnswerNoNote, panel_keys),
        KeyBinding::new("e shift-m", AnswerMaybeNote, grid),
        KeyBinding::new("e shift-m", AnswerMaybeNote, panel_keys),
        KeyBinding::new("f", MeetWith, grid),
        KeyBinding::new("p", Teammates, grid),
        KeyBinding::new("up", PeopleUp, people_field),
        KeyBinding::new("down", PeopleDown, people_field),
        KeyBinding::new("escape", PeopleEscape, people_field),
        KeyBinding::new("alt-o", GuestOptional, people_field),
        KeyBinding::new("alt-x", GuestRemove, people_field),
        // After a question the keyboard is back on the panel: the chosen
        // guest is still chosen.
        KeyBinding::new("alt-o", GuestOptional, panel_keys),
        KeyBinding::new("alt-x", GuestRemove, panel_keys),
        KeyBinding::new("ctrl-up", MeetShorter, people_field),
        KeyBinding::new("ctrl-down", MeetLonger, people_field),
        // The command menu: from anywhere, a text field included.
        KeyBinding::new("ctrl-k", OpenCommands, None),
        KeyBinding::new("?", ShowShortcuts, grid_or_list),
        KeyBinding::new("/", SearchEvents, grid_or_list),
        KeyBinding::new("q", QuickAdd, grid),
        KeyBinding::new("l", ToggleAgenda, grid),
        KeyBinding::new("i", OpenInbox, grid),
        KeyBinding::new("shift-o", OpenAway, grid_or_list),
        KeyBinding::new("alt-h", KeepIn, grid_or_list),
        KeyBinding::new("alt-h", KeepIn, panel_keys),
        KeyBinding::new("shift-o", OpenAway, panel_keys),
        KeyBinding::new("alt-shift-o", AwayOff, grid_or_list),
        KeyBinding::new("alt-shift-o", AwayOff, panel_keys),
        KeyBinding::new("escape", CloseAway, away_keys),
        KeyBinding::new("enter", AwayConfirm, away_keys),
        KeyBinding::new("up", AwayUp, away_keys),
        KeyBinding::new("down", AwayDown, away_keys),
        KeyBinding::new("tab", AwayTab, away_keys),
        KeyBinding::new("shift-tab", AwayBackTab, away_keys),
        KeyBinding::new("alt-c", AwayAccount, away_keys),
        KeyBinding::new("alt-n", AwayNew, away_keys),
        KeyBinding::new("alt-x", AwayToggle, away_keys),
        KeyBinding::new("alt-a", AwayToggleAll, away_keys),
        KeyBinding::new("alt-r", AwayRemove, away_keys),
        KeyBinding::new("escape", CloseAway, away_field),
        KeyBinding::new("enter", AwayConfirm, away_field),
        KeyBinding::new("up", AwayUp, away_field),
        KeyBinding::new("down", AwayDown, away_field),
        KeyBinding::new("tab", AwayTab, away_field),
        KeyBinding::new("shift-tab", AwayBackTab, away_field),
        KeyBinding::new("alt-c", AwayAccount, away_field),
        KeyBinding::new("alt-n", AwayNew, away_field),
        KeyBinding::new("alt-x", AwayToggle, away_field),
        KeyBinding::new("alt-a", AwayToggleAll, away_field),
        KeyBinding::new("alt-r", AwayRemove, away_field),
        KeyBinding::new("alt-y", AcceptSystemZone, grid_or_list),
        KeyBinding::new("alt-n", KeepZone, grid_or_list),
        KeyBinding::new("up", InboxUp, inbox),
        KeyBinding::new("k", InboxUp, inbox),
        KeyBinding::new("down", InboxDown, inbox),
        KeyBinding::new("j", InboxDown, inbox),
        KeyBinding::new("y", InboxYes, inbox),
        KeyBinding::new("delete", InboxDismiss, inbox),
        KeyBinding::new("backspace", InboxDismiss, inbox),
        KeyBinding::new("n", InboxNo, inbox),
        KeyBinding::new("m", InboxMaybe, inbox),
        KeyBinding::new("enter", InboxShow, inbox),
        KeyBinding::new("escape", CloseInbox, inbox),
        KeyBinding::new("i", CloseInbox, inbox),
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("g s", SettingsGeneral, grid_or_list),
        KeyBinding::new("g c", SettingsCalendars, grid_or_list),
        KeyBinding::new("g n", SettingsNotifications, grid_or_list),
        KeyBinding::new("g m", SettingsConferencing, grid_or_list),
        KeyBinding::new("up", SettingsUp, settings_keys),
        KeyBinding::new("k", SettingsUp, settings_keys),
        KeyBinding::new("down", SettingsDown, settings_keys),
        KeyBinding::new("j", SettingsDown, settings_keys),
        KeyBinding::new("left", SettingsBack, settings_keys),
        KeyBinding::new("h", SettingsBack, settings_keys),
        KeyBinding::new("right", SettingsForward, settings_keys),
        KeyBinding::new("l", SettingsForward, settings_keys),
        KeyBinding::new("enter", SettingsForward, settings_keys),
        KeyBinding::new("space", SettingsForward, settings_keys),
        KeyBinding::new("tab", SettingsNextSection, settings_keys),
        KeyBinding::new("shift-tab", SettingsPreviousSection, settings_keys),
        KeyBinding::new("1", SettingsGeneral, settings_keys),
        KeyBinding::new("2", SettingsCalendars, settings_keys),
        KeyBinding::new("3", SettingsNotifications, settings_keys),
        KeyBinding::new("4", SettingsConferencing, settings_keys),
        KeyBinding::new("5", SettingsAway, settings_keys),
        KeyBinding::new("6", SettingsAccounts, settings_keys),
        KeyBinding::new("7", SettingsShortcuts, settings_keys),
        KeyBinding::new("8", SettingsAbout, settings_keys),
        KeyBinding::new("delete", SettingsRemove, settings_keys),
        KeyBinding::new("backspace", SettingsRemove, settings_keys),
        KeyBinding::new("escape", CloseSettings, settings),
        KeyBinding::new("ctrl-shift-i", OpenAbout, None),
        KeyBinding::new("ctrl-shift-u", UpdateCalzero, None),
        KeyBinding::new("alt-u", DismissUpdate, None),
        KeyBinding::new("escape", CloseAbout, about),
        KeyBinding::new("e x", ExportEvents, grid),
        KeyBinding::new("e x", ExportEvents, panel_keys),
        KeyBinding::new("escape", CloseQuickAdd, Some("QuickAdd > Input")),
        KeyBinding::new("alt-l", QuickAddBringBack, Some("QuickAdd > Input")),
        KeyBinding::new("ctrl-f", SearchEvents, None),
        // A text field has its own Ctrl+F (find in the text): the event
        // search wins, the way Ctrl+F works everywhere else in calzero.
        KeyBinding::new("ctrl-f", SearchEvents, Some("Input")),
        // Searching the settings: `/` as in the calendar, Ctrl+F as
        // everywhere (after the calendar's own Ctrl+F, so that this one
        // wins in the settings); its field's ↑↓ choose among what it found.
        KeyBinding::new("/", SettingsFind, settings_keys),
        KeyBinding::new("ctrl-f", SettingsFind, settings_keys),
        KeyBinding::new("ctrl-f", SettingsFind, Some("SettingsFind > Input")),
        KeyBinding::new("up", SettingsFindUp, Some("SettingsFind > Input")),
        KeyBinding::new("down", SettingsFindDown, Some("SettingsFind > Input")),
        KeyBinding::new("up", SearchUp, search_field),
        KeyBinding::new("down", SearchDown, search_field),
        KeyBinding::new("escape", SearchEscape, search_field),
        KeyBinding::new("up", CommandsUp, commands_field),
        KeyBinding::new("down", CommandsDown, commands_field),
        KeyBinding::new("escape", CommandsEscape, commands_field),
        KeyBinding::new("up", MenuUp, menu),
        KeyBinding::new("down", MenuDown, menu),
        KeyBinding::new("enter", MenuEnter, menu),
        KeyBinding::new("escape", MenuEscape, menu),
        KeyBinding::new("ctrl-j", JoinCall, grid),
        KeyBinding::new("ctrl-j", JoinCall, panel_keys),
        KeyBinding::new("alt-up", EventsEarlier, grid),
        KeyBinding::new("alt-down", EventsLater, grid),
        KeyBinding::new("shift-alt-up", EventsShorter, grid),
        KeyBinding::new("shift-alt-down", EventsLonger, grid),
        KeyBinding::new("alt-left", EventsDayEarlier, grid),
        KeyBinding::new("alt-right", EventsDayLater, grid),
        KeyBinding::new("t", AskThis, ask_keys),
        KeyBinding::new("f", AskFollowing, ask_keys),
        KeyBinding::new("a", AskAll, ask_keys),
        KeyBinding::new("s", AskNotify, ask_keys),
        // `Enter` is taken by the question itself: a held one, which opened it,
        // must not answer it, and an action does not know (`ask.rs`).
        KeyBinding::new("escape", AskCancel, ask_keys),
        // The window's own Tab would leave the question for what is under it.
        KeyBinding::new("tab", AskTab, ask_keys),
        KeyBinding::new("shift-tab", AskTab, ask_keys),
        // An answer's question: the keyboard is in its note.
        KeyBinding::new("tab", AskTab, ask_note),
        KeyBinding::new("shift-tab", AskTab, ask_note),
        KeyBinding::new("up", AskTab, ask_note),
        KeyBinding::new("down", AskTab, ask_note),
        KeyBinding::new("alt-t", AskThis, ask_note),
        KeyBinding::new("alt-a", AskAll, ask_note),
        KeyBinding::new("enter", NoAction, ask_note),
        KeyBinding::new("escape", AskCancel, ask_note),
        KeyBinding::new("escape", CancelDraft, Some(NEW_EVENT_CONTEXT)),
        // The draft's time, from its title field: keys the field leaves
        // free (it takes Alt/Ctrl+←/→ for words).
        KeyBinding::new("alt-up", DraftEarlier, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-down", DraftLater, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("ctrl-up", DraftShorter, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("ctrl-down", DraftLonger, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-pageup", DraftDayEarlier, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-pagedown", DraftDayLater, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("ctrl-pageup", DraftDayShorter, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("ctrl-pagedown", DraftDayLonger, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-a", DraftToggleAllDay, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-r", DraftRepeat, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-c", DraftCalendar, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-k", DraftColor, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-j", DraftCall, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-b", DraftBusy, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-v", DraftVisibility, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-l", DraftBringBack, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-x", DraftRemoveGuest, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-d", DraftRemoveLink, Some(NEW_EVENT_CONTEXT)),
        // Before the field's own keys (a line break, an indent).
        KeyBinding::new("ctrl-enter", SubmitDraft, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("ctrl-enter", SubmitDraft, draft_field),
        KeyBinding::new("tab", DraftNextField, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("tab", DraftNextField, draft_field),
        KeyBinding::new("shift-tab", DraftPreviousField, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("shift-tab", DraftPreviousField, draft_field),
        // The form's open list, when no field has the keyboard.
        KeyBinding::new("up", DraftListUp, draft_keys),
        KeyBinding::new("down", DraftListDown, draft_keys),
        KeyBinding::new("enter", DraftListEnter, draft_keys),
        KeyBinding::new("up", PeopleUp, draft_guest),
        KeyBinding::new("down", PeopleDown, draft_guest),
        // The open card: the same letters without `E` (the chords stay for
        // those used to them; a mail to the guests is `I`, as `E` begins
        // them), and what acts on a selected event acts on the card's.
        // After the chords: the menus name the first binding.
        KeyBinding::new("t", EditTitle, card_keys),
        KeyBinding::new("u", EditEmoji, card_keys),
        KeyBinding::new("d", EditDay, card_keys),
        KeyBinding::new("s", EditStart, card_keys),
        KeyBinding::new("q", EditEnd, card_keys),
        KeyBinding::new("z", EditZone, card_keys),
        KeyBinding::new("a", EditAllDay, card_keys),
        KeyBinding::new("r", EditRepeat, card_keys),
        KeyBinding::new("c", EditCalendar, card_keys),
        KeyBinding::new("p", EditGuests, card_keys),
        KeyBinding::new("j", EditCall, card_keys),
        KeyBinding::new("l", EditLocation, card_keys),
        KeyBinding::new("k", EditLinks, card_keys),
        KeyBinding::new("w", EditDescription, card_keys),
        KeyBinding::new("h", EditReminders, card_keys),
        KeyBinding::new("b", EditBusy, card_keys),
        KeyBinding::new("v", EditVisibility, card_keys),
        KeyBinding::new("y", AnswerYes, card_keys),
        KeyBinding::new("n", AnswerNo, card_keys),
        KeyBinding::new("m", AnswerMaybe, card_keys),
        KeyBinding::new("shift-y", AnswerYesNote, card_keys),
        KeyBinding::new("shift-n", AnswerNoNote, card_keys),
        KeyBinding::new("shift-m", AnswerMaybeNote, card_keys),
        KeyBinding::new("i", MailGuests, card_keys),
        KeyBinding::new("o", OpenInGoogle, card_keys),
        KeyBinding::new("g", OpenLocation, card_keys),
        KeyBinding::new("f", GuestOverlay, card_keys),
        KeyBinding::new("x", ExportEvents, card_keys),
        KeyBinding::new("delete", DeleteEvents, card_keys),
        KeyBinding::new("backspace", DeleteEvents, card_keys),
        KeyBinding::new("ctrl-delete", DeleteEventsAtOnce, card_keys),
        KeyBinding::new("ctrl-backspace", DeleteEventsAtOnce, card_keys),
        KeyBinding::new("ctrl-z", Undo, card_keys),
        KeyBinding::new("ctrl-d", DuplicateEvents, card_keys),
        KeyBinding::new("ctrl-c", CopyEvents, card_keys),
        KeyBinding::new("ctrl-x", CutEvents, card_keys),
        KeyBinding::new("ctrl-v", PasteEvents, card_keys),
        KeyBinding::new("alt-up", EventsEarlier, card_keys),
        KeyBinding::new("alt-down", EventsLater, card_keys),
        KeyBinding::new("shift-alt-up", EventsShorter, card_keys),
        KeyBinding::new("shift-alt-down", EventsLonger, card_keys),
        KeyBinding::new("alt-left", EventsDayEarlier, card_keys),
        KeyBinding::new("alt-right", EventsDayLater, card_keys),
        // A list open in the card steps as the other lists do.
        KeyBinding::new("j", PanelDown, card_list),
        KeyBinding::new("k", PanelUp, card_list),
        // The calendar of a date field, the field keeping the keyboard
        // (`daypick.rs`): before the keys of what the field is in. `←` and
        // `→` are the text's until the calendar was walked in.
        KeyBinding::new("down", DayDown, Some("DayField > Input")),
        KeyBinding::new("alt-d", DayDown, away_field),
        KeyBinding::new("up", DayUp, day_pick),
        KeyBinding::new("down", DayDown, day_pick),
        KeyBinding::new("pageup", DayMonthBack, day_pick),
        KeyBinding::new("pagedown", DayMonthOn, day_pick),
        KeyBinding::new("enter", DayTake, day_pick),
        KeyBinding::new("escape", DayEscape, day_pick),
        KeyBinding::new("left", DayLeft, Some("DayWalk > Input")),
        KeyBinding::new("right", DayRight, Some("DayWalk > Input")),
        // The emoji of a title: from anywhere in the form of a new event,
        // from the card's title; and its picker.
        KeyBinding::new("alt-e", PickEmoji, Some(NEW_EVENT_CONTEXT)),
        KeyBinding::new("alt-e", PickEmoji, Some("EventTitle > Input")),
        KeyBinding::new("alt-e", EmojiEscape, emoji),
        KeyBinding::new("left", EmojiLeft, emoji),
        KeyBinding::new("right", EmojiRight, emoji),
        KeyBinding::new("up", EmojiUp, emoji),
        KeyBinding::new("down", EmojiDown, emoji),
        KeyBinding::new("backspace", EmojiRemove, emoji),
        KeyBinding::new("escape", EmojiEscape, emoji),
        KeyBinding::new("ctrl-q", Quit, None),
    ];
    // The description's marks, in its own context.
    bindings.extend(rich::key_bindings());
    bindings
}

pub use control::{join, print_next};

/// Starts the app and blocks until it quits; the process's exit code.
/// When a calzero already runs, its window comes forward instead and this
/// one ends at once.
pub fn run() -> i32 {
    // Where it runs from, before an update can put another one there.
    calzero::update::Running::this();
    // One calzero: the lock says whether another runs; then this one only
    // brings that one's window forward (it may still be starting).
    let _lock = match control::lock() {
        Ok(lock) => lock,
        Err(()) => {
            for _ in 0..50 {
                if calzero::control::send(&calzero::control::Request::Show).is_ok_and(|a| a == "ok")
                {
                    return 0;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            eprintln!("calzero: another calzero runs but does not answer");
            return 1;
        }
    };
    // An install from before the rename: its store and cache move to
    // calzero's places, never under a chronos that still has them open.
    // Starting on an empty store instead would hide the local state the
    // former one holds; nothing is deleted, so a later start finishes it.
    match calzero::legacy::prepare() {
        Ok(moved) => {
            if moved.store {
                eprintln!("calzero: moved the store from chronos");
            }
            if let Some(stranded) = moved.stranded {
                // Not a reason to stop: calzero has its own store.
                let why = format!(
                    "chronos' store stays at {}: calzero already has a store of its own",
                    stranded.display()
                );
                eprintln!("calzero: {why}");
                notify::tell(&why);
            }
        }
        Err(refusal) => {
            eprintln!("calzero: {refusal}");
            if let Some(shown) = notify::tell(&refusal.to_string()) {
                let _ = shown.join();
            }
            return 1;
        }
    }
    // The socket other calzero processes and the bar reach this one by.
    let requests = control::listen();
    // Reads /etc/localtime and the zone file: before the UI loop starts.
    let zone = jiff::tz::TimeZone::system();
    // The Lucide icons the event card draws (`icons/<name>.svg`).
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        // On macOS too, where an app outlives its windows otherwise: one
        // without its window could not be brought forward, and holding the
        // lock it would keep the next calzero from starting.
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            gpui_kit::init(cx);
            // The components (the "go to date" field) follow the views' dark
            // look until the theme setting exists (phase 4).
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
            cx.bind_keys(key_bindings());
            cx.on_action(|_: &Quit, cx| cx.quit());
            let bounds = Bounds::centered(None, size(px(1400.0), px(900.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some("calzero".into()),
                titlebar: Some(TitlebarOptions {
                    title: Some("calzero".into()),
                    // macOS: no system bar; the toolbar is the titlebar.
                    appears_transparent: style::TOOLBAR_IS_TITLEBAR,
                    traffic_light_position: style::TOOLBAR_IS_TITLEBAR.then(|| {
                        point(
                            px(style::TRAFFIC_LIGHTS_POS.0),
                            px(style::TRAFFIC_LIGHTS_POS.1),
                        )
                    }),
                }),
                app_owns_titlebar_drag: style::TOOLBAR_IS_TITLEBAR,
                ..Default::default()
            };
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                let view = cx.new(|cx| CalendarView::new(zone, window, cx));
                let focus = view.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                // Closing the window quits, so it asks as `Ctrl+Q` does.
                let closing = view.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    let quits = closing.update(cx, |v, cx| v.may_quit("Closing", cx));
                    quits.unwrap_or(true)
                });
                // Holds the view past its window, which may close first.
                let ending = view.clone();
                cx.on_app_quit(move |cx| {
                    let kept = ending.update(cx, |v, cx| v.keep_prefs(cx));
                    async move {
                        if let Some(kept) = kept {
                            kept.await;
                        }
                    }
                })
                .detach();
                view
            });
            // The window opens asynchronously; requests that came first wait
            // in the channel.
            cx.spawn(async move |cx| {
                let (window_handle, view) = match opened.await {
                    Ok(opened) => opened,
                    Err(e) => {
                        eprintln!("calzero: cannot open a window: {e}");
                        cx.update(|cx| cx.quit());
                        return;
                    }
                };
                let Some(requests) = requests else { return };
                while let Ok((request, reply)) = requests.recv().await {
                    let view = view.clone();
                    let late = reply.clone();
                    let gone = window_handle.update(cx, |_, window, cx| {
                        view.update(cx, |v, cx| v.on_request(request, reply, window, cx))
                    });
                    if gone.is_err() {
                        let _ = late.send("error: the window is gone".into()).await;
                    }
                }
            })
            .detach();
        });
    0
}
