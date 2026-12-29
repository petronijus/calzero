//! The calendar window's root view: the period on screen, its data, the
//! poller's state, the sidebar, and the actions that move through time.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_channel::Sender;
use calzero::auth::AccountClient;
use calzero::store::CalendarKey;
use calzero::sync::poller::Update;
use calzero::sync::schedule::{AccountState, Activity, PollConfig, Target};
use calzero::view::accounts::AccountsDialog;
use calzero::view::color::{next_in_palette, previous_in_palette};
use calzero::view::density::{Density, Lane};
use calzero::view::emoji::Step;
use calzero::view::goto;
use calzero::view::list::{move_within_account, step_selection};
use calzero::view::pan::Pan;
use calzero::view::period::{Period, ViewKind};
use calzero::view::prefs::Prefs;
use calzero::view::selection::{EventKey, Selection};
use calzero::view::zones::Zones;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;

use super::ask::{Ask, Scope};
use super::create::{Adjust, CreateDrag, DAY, Pending};
use super::data::{
    self, AccountOps, CalendarChange, Command, GoogleAccounts, Library, MicrosoftConferencing,
    MsOps, Poller, Snapshot,
};
use super::daypick::DayStep;
use super::draft::{Draft, DraftList, DraftSwitch};
use super::drag::EventDrag;
use super::edit::{Change, Deleting, UndoStep};
use super::motion::Kind;
use super::panel::{EventPanel, Field, PanelAction, PanelList};
use super::select::BoxDrag;
use super::style::{self, palette};
use super::zones::{Picker, PickerMode};
use super::*;
use calzero::view::settings::Section as SettingsSection;

/// How long after the start the store is compacted, if it is worth it.
const COMPACT_AFTER: Duration = Duration::from_secs(90);
/// How often the clock (now line, today) is re-read.
const CLOCK_TICK: Duration = Duration::from_secs(30);
/// How long the time grid keeps trying to reach its first scroll position.
pub(super) const SCROLL_SETTLE: Duration = Duration::from_secs(2);
/// The first day of the week until settings exist (phase 4).
const WEEK_START: Weekday = Weekday::Monday;

pub struct CalendarView {
    focus: FocusHandle,
    /// The sidebar's calendar list, when it has the keyboard.
    pub(super) list_focus: FocusHandle,
    /// The zone the views are drawn in: the primary one of `zones`.
    pub(super) zone: TimeZone,
    /// The system's zone, which [`calzero::view::zones::LOCAL`] stands for.
    pub(super) system_zone: TimeZone,
    /// The system's zone changed to this one: the toolbar asks (`zones.rs`).
    pub(super) zone_offer: Option<TimeZone>,
    /// A changed zone the user chose to keep away from.
    pub(super) zone_dismissed: Option<String>,
    pub(super) zones: Zones,
    /// The user changed the zones before the store opened.
    pub(super) zones_touched: bool,
    /// The time zones dialog's selected row, while it is open.
    pub(super) zones_dialog: Option<usize>,
    pub(super) zones_focus: FocusHandle,
    pub(super) zones_return: Option<FocusHandle>,
    pub(super) zones_message: Option<String>,
    /// The zone search or label field, while it is open.
    pub(super) picker: Option<Picker>,
    /// Every zone name, read off the UI thread when first searched.
    pub(super) zone_names: Option<Rc<Vec<String>>>,
    pub(super) loading_zone_names: bool,
    /// A fixed clock (the UI tests); `None` reads the system's.
    pub(super) fixed_now: Option<Timestamp>,
    pub(super) bar_meetings: super::control::BarMeetings,
    pub(super) now: Timestamp,
    pub(super) today: Date,
    pub(super) period: Period,
    pub(super) pan: Pan,
    pub(super) prefs: Prefs,
    /// The user changed a preference before the store opened: keep theirs
    /// over the stored ones.
    prefs_touched: bool,
    pub(super) snapshot: Rc<Snapshot>,
    /// The time grid's vertical scroll.
    pub(super) scroll: ScrollHandle,
    pub(super) lane_peek: super::time_grid::LanePeek,
    /// What the arrows still have to scroll the hours.
    pub(super) hours_glide: calzero::view::glide::Glide,
    pub(super) wheel: super::wheel::Wheel,
    pub(super) hour_zoom: super::wheel::HourZoom,
    /// Since when the time grid wants to scroll to the morning (or to two
    /// hours before now): re-applied while the window settles, for at most
    /// [`SCROLL_SETTLE`].
    pub(super) scroll_pending: Option<Instant>,
    /// The hour height of the last frame, to keep the top hour when it
    /// changes.
    pub(super) last_hour_px: f32,
    /// The period's width (the month's height) at the last frame, for a
    /// slide started where no window is at hand.
    pub(super) last_period_px: f32,
    /// The month the sidebar's mini month shows when the user moved it
    /// away from the period's month.
    pub(super) mini_month: Option<Date>,
    /// The calendar selected in the sidebar's list.
    pub(super) selected_calendar: Option<CalendarKey>,
    /// The calendar whose colour swatches are open.
    pub(super) palette_open: Option<CalendarKey>,
    pub(super) sidebar_view: Entity<super::sidebar::SidebarView>,
    /// What the sidebar drew in the last frame.
    pub(super) sidebar_was: Option<super::sidebar::Shown>,
    /// The sidebar's small motions and the calendar being dragged.
    pub(super) list_motion: super::sidebar::ListMotion,
    /// The row under the mouse, which shows its tools.
    pub(super) hovered_calendar: Option<CalendarKey>,
    /// Where each row's name was last drawn: its menu opens below it.
    pub(super) calendar_rows: std::collections::HashMap<CalendarKey, Point<Pixels>>,
    /// The "go to date" field, while it is open.
    pub(super) go_to: Option<Entity<InputState>>,
    /// The text that named no date; the field says so while it still
    /// holds that text.
    go_to_failed: Option<SharedString>,
    /// Where the keyboard was when the field opened; it returns there.
    go_to_return: Option<FocusHandle>,
    /// The accounts dialog (`A`), while it is open.
    pub(super) accounts_dialog: Option<AccountsDialog>,
    pub(super) accounts_focus: FocusHandle,
    /// Where the keyboard was when the dialog opened; it returns there.
    pub(super) accounts_return: Option<FocusHandle>,
    /// Google's consent page of the sign-in waiting for the browser.
    pub(super) sign_in_url: Option<SharedString>,
    /// Dropping it stops the wait for the browser.
    pub(super) sign_in_cancel: Option<async_channel::Sender<()>>,
    /// The number of the latest sign-in; an older one that ends is not
    /// the one the dialog waits for.
    pub(super) sign_in_seq: u64,
    pub(super) signing_out: Option<Task<()>>,
    pub(super) account_ops: Rc<dyn AccountOps>,
    /// The user's own OAuth clients changed and the accounts are still
    /// connected with the ones before.
    pub(super) clients_stale: bool,
    pub(super) unread: super::accounts::Unread,
    /// The keyring is being read to connect accounts again.
    pub(super) connecting: bool,
    /// Accounts signed in since that began: it may have read what was
    /// there before.
    pub(super) signed_in_since: Vec<String>,
    /// Connecting a Microsoft account and making Teams meetings with it.
    pub(super) ms_ops: Rc<dyn MsOps>,
    /// The connected Microsoft account (Teams conferencing), if any.
    pub(super) microsoft: Option<String>,
    /// The user's call links, and the calls accounts and calendars prefer.
    pub(super) calls: calzero::view::calls::Calls,
    /// A connect or disconnect is in flight (no second one meanwhile).
    pub(super) ms_busy: bool,
    /// Held while a connection waits for the browser; dropping it ends the
    /// wait (the settings dialog closed).
    pub(super) ms_connect_cancel: Option<async_channel::Sender<()>>,
    /// The connection attempt the dialog still cares about.
    pub(super) ms_connect_seq: u64,
    /// An event a Teams meeting is being created for (`E J`), so a second
    /// press does not make a second meeting.
    pub(super) teams_pending: Option<super::panel::TeamsPending>,
    /// Counts them, so one given up is not taken for a later one.
    pub(super) teams_seq: u64,
    /// The new event being named, while its panel is open.
    pub(super) draft: Option<Draft>,
    /// A draft whose invitations are being asked about.
    pub(super) asked_draft: Option<Draft>,
    /// Drafts sent to Google, by request, until it answers.
    pub(super) sent_drafts: Vec<(u64, Draft)>,
    /// The quick-add texts on their way, and the one `Q`, `Alt+L` brings back.
    pub(super) sent_quick: Vec<(u64, String)>,
    pub(super) last_quick: Option<String>,
    /// The last draft dropped or not taken (`Alt+L` brings it back).
    pub(super) last_draft: Option<Draft>,
    /// `Ctrl+Q` was held back once (see [`Self::quit`]).
    pub(super) quit_held: bool,
    /// The last key that acted on a card's event, till it is let go.
    pub(super) last_chord: Option<(PanelAction, std::time::Instant)>,
    /// New events sent to Google and not answered yet, drawn faded.
    pub(super) pending: Vec<Pending>,
    /// The number of the last write sent to the poller.
    pub(super) next_request: u64,
    /// Calendar-list changes sent and not answered (`pin.rs`).
    pub(super) list_ops: HashMap<u64, super::pin::ListPending>,
    /// The calendar whose removal from the list the next click confirms.
    pub(super) confirm_unpin: Option<CalendarKey>,
    /// The number of the last load started.
    pub(super) load_seq: u64,
    /// A press-and-drag on the grid that will become a new event.
    pub(super) create_drag: Option<CreateDrag>,
    /// The selected events (see `select.rs`).
    pub(super) selection: Selection,
    /// The event under the mouse, for `X`.
    pub(super) hovered: Option<EventKey>,
    /// A `Shift`-drag box selecting events, and the selection it began
    /// with.
    pub(super) box_drag: Option<BoxDrag>,
    pub(super) box_base: Selection,
    /// Changes sent to Google, drawn until a load has them (`edit.rs`).
    pub(super) changes: Vec<Change>,
    /// What `Ctrl+Z` sends back, newest last.
    pub(super) undo: Vec<UndoStep>,
    /// Deletes waiting out their undo window.
    pub(super) deleting: Vec<Deleting>,
    pub(super) next_delete: u64,
    /// The question a change asks first (`ask.rs`).
    pub(super) ask: Option<Ask>,
    /// A press on an event that may become a drag (`drag.rs`).
    pub(super) event_drag: Option<EventDrag>,
    /// The event panel, while it is open (`panel.rs`).
    pub(super) panel: Option<EventPanel>,
    /// Suggestions, other people's time and Meet with (`people.rs`).
    pub(super) people: super::people::People,
    /// An event's context menu (`menu.rs`).
    pub(super) menu: Option<super::menu::EventMenu>,
    /// The command menu (`commands.rs`).
    pub(super) commands_menu: Option<super::commands::CommandMenu>,
    /// The event search (`search.rs`).
    pub(super) search: Option<super::search::EventSearch>,
    /// Quick add (`quickadd.rs`).
    pub(super) quick_add: Option<super::quickadd::QuickAddBox>,
    /// The agenda list instead of the grid (`agenda.rs`).
    pub(super) agenda: bool,
    /// The settings dialog (`settings.rs`).
    pub(super) settings: Option<super::settings::SettingsDialog>,
    /// Where exports go instead of the downloads folder (the UI tests).
    pub(super) export_dir: Option<std::path::PathBuf>,
    /// The invitations not answered yet, and the open inbox (`inbox.rs`).
    pub(super) invites: super::inbox::Invites,
    pub(super) inbox: Option<super::inbox::InboxDialog>,
    /// Out of office (`Shift+O`).
    pub(super) away: Option<super::away::AwayDialog>,
    /// Meetings being declined for an out of office, first its answer.
    pub(super) away_declines: Vec<super::away::Declines>,
    /// What was filled in for one that was not created.
    pub(super) away_unsent: Option<super::away::Filled>,
    /// The out of office a new event suggests, until answered.
    pub(super) away_offer: Option<super::away::Offer>,
    /// What it meets is being read.
    pub(super) away_offering: Option<Task<()>>,
    /// The out of offices set, not over yet.
    pub(super) away_ahead: Vec<calzero::view::occurrence::Occurrence>,
    /// When one was last turned off: a key held down takes no other.
    pub(super) away_off_at: Option<std::time::Instant>,
    /// What an out of office starts with (Settings).
    pub(super) away_texts: calzero::view::away::Texts,
    /// The calendar under a date field.
    pub(super) day_pick: Option<super::daypick::DayPick>,
    /// The emoji picker under a title, and the emoji used last.
    pub(super) emoji_pick: Option<super::emojipick::EmojiPick>,
    pub(super) emoji_recent: calzero::view::emoji::Recent,
    /// About (`Ctrl+Shift+I`).
    pub(super) about: Option<super::about::AboutDialog>,
    /// A newer calzero: looked for, offered, installed (`update`).
    pub(super) updates: super::update::Updates,
    /// Overlays closed and still moving out (`motion`).
    pub(super) departures: super::motion::Departures,
    /// The sidebar opening or closing: since when, how much of it was out
    /// then, and whether it opens.
    sidebar_move: Option<(Instant, f32, bool)>,
    /// How much of the sidebar's width is out in the frame drawn (0 to 1):
    /// what the views beside it lay out against.
    sidebar_shown: f32,
    /// Reminders shown and snoozed (`notify.rs`).
    pub(super) reminders: super::notify::Reminders,
    /// The rendering benchmark, when `CALZERO_BENCH` asks for one.
    pub(super) bench: Option<super::bench::Bench>,
    /// The event card's illustrations in memory: only the drawn ones.
    pub(super) art_shown: super::art::Shown,
    /// Writes the bar asked for (`control.rs`), whose failure is said on
    /// the desktop.
    pub(super) outside_writes: std::collections::HashSet<u64>,
    /// The events `Ctrl+C`/`Ctrl+X` kept (`clip.rs`).
    pub(super) clipboard: Vec<calzero::view::occurrence::Occurrence>,
    /// Where the mouse is, unless on the event's panel, for `Ctrl+V`: the
    /// time there changes as the hours scroll and zoom under it.
    pub(super) cursor: Option<Point<Pixels>>,
    pub(super) _series_tasks: Vec<Task<()>>,
    /// Where each day column was last drawn, to read a click's time.
    pub(super) column_bounds:
        Rc<std::cell::RefCell<std::collections::HashMap<Date, Bounds<Pixels>>>>,
    pub(super) library: Option<Library>,
    pub(super) commands: Option<Sender<Command>>,
    loading: Option<Task<()>>,
    /// The last load failed; the clock tries again.
    load_failed: bool,
    reload_pending: bool,
    pub(super) status: Status,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
    _go_to_subscription: Option<Subscription>,
}

/// What the toolbar reports about the data behind the view.
#[derive(Default)]
pub(super) struct Status {
    pub opened: bool,
    /// The stored accounts were handed to the poller (or found unusable);
    /// until then accounts cannot change.
    pub accounts_ready: bool,
    /// The accounts in the store's order (the order they were added).
    pub account_order: Vec<String>,
    /// The client each account last signed in with, where the store
    /// knows it (see `Store::account_clients`).
    pub account_clients: HashMap<String, AccountClient>,
    /// The accounts the poller has a token and a client for.
    pub connected: HashSet<String>,
    pub accounts: BTreeMap<String, AccountState>,
    /// Accounts that could not be polled at start, by account (`None`:
    /// all of them); cleared when the account signs in.
    pub problems: BTreeMap<Option<String>, String>,
    /// The store could not be read.
    pub error: Option<String>,
    /// What just happened, with how to take it back ("Deleted … · Ctrl+Z
    /// undoes"); cleared by the next one.
    pub notice: Option<String>,
    /// Settings that could not be stored, by kind ("view", "calendars");
    /// each is cleared by the next save of its kind that works. A load
    /// does not clear them.
    pub write_errors: BTreeMap<&'static str, String>,
    /// The latest failure of each step that is failing, per account and
    /// calendar (`None`: the calendar list); cleared by its next success.
    pub failures: BTreeMap<(String, Option<CalendarKey>), String>,
}

/// Where the toolbar is the window's titlebar (macOS: the system bar is
/// transparent, see `window_options` in `mod.rs`) a press on its own surface
/// moves the window and a double-click zooms it, as in any titlebar.
fn titlebar_drag(e: &MouseDownEvent, window: &mut Window) {
    if !style::TOOLBAR_IS_TITLEBAR {
        return;
    }
    if e.click_count == 2 {
        window.titlebar_double_click();
    } else {
        window.start_window_move();
    }
}

impl CalendarView {
    pub fn new(zone: TimeZone, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self::build(zone, None, window, cx);
        // A benchmark or a demo run shows nothing on the desktop.
        this.reminders.quiet |= this.bench.is_some() || data::demo();
        let start = Self::start(window.is_window_active(), cx);
        this._tasks.push(start);
        // Reminders: looked for every half minute; a notification's button
        // comes back here, where the window is.
        let (pressed, presses) = async_channel::unbounded::<super::notify::Pressed>();
        this.reminders.pressed = Some(pressed.clone());
        this._tasks.push(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(super::notify::CHECK).await;
                let pressed = pressed.clone();
                if this
                    .update(cx, |v, cx| v.check_reminders(pressed, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        this._tasks.push(cx.spawn_in(window, async move |this, cx| {
            while let Ok(p) = presses.recv().await {
                if this
                    .update_in(cx, |v, window, cx| v.on_pressed(p, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        this
    }

    /// A view over `library` at the fixed time `now`, without the poller
    /// or the keyring: the UI tests.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn for_test(
        zone: TimeZone,
        now: Timestamp,
        library: Library,
        prefs: Prefs,
        commands: Sender<Command>,
        account_ops: Rc<dyn AccountOps>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::build(zone, Some(now), window, cx);
        let accounts = library.with_store(|s| s.accounts()).unwrap_or_default();
        this.status.account_clients = library
            .with_store(|s| s.account_clients())
            .unwrap_or_default();
        for a in &accounts {
            this.status.accounts.insert(a.clone(), AccountState::Active);
        }
        this.status.account_order = accounts;
        this.status.accounts_ready = true;
        this.library = Some(library);
        this.commands = Some(commands);
        this.account_ops = account_ops;
        this.prefs = prefs;
        this.period = this.period.with_hidden(prefs.hidden_days);
        this.apply_look(cx);
        this.apply_week_start(cx);
        this.status.opened = true;
        // Reminders are recorded, never shown on the test machine's desktop.
        this.reminders.quiet = true;
        this.reload(cx);
        this
    }

    /// The UI tests' Microsoft conferencing: their own ops, and whether an
    /// account is already connected.
    #[cfg(test)]
    pub fn set_microsoft(&mut self, ops: Rc<dyn MsOps>, connected: Option<String>) {
        self.ms_ops = ops;
        self.microsoft = connected;
    }

    fn build(
        zone: TimeZone,
        fixed_now: Option<Timestamp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let now = fixed_now.unwrap_or_else(Timestamp::now);
        let today = now.to_zoned(zone.clone()).date();
        let activation = cx.observe_window_activation(window, |this, window, _| {
            let activity = if window.is_window_active() {
                Activity::Focused
            } else {
                Activity::Background
            };
            if let Some(commands) = &this.commands {
                let _ = commands.try_send(Command::Activity(activity));
            }
        });
        let (answers, answered) = async_channel::unbounded();
        let mut this = Self {
            people: super::people::People::new(answers),
            menu: None,
            commands_menu: None,
            search: None,
            quick_add: None,
            agenda: false,
            settings: None,
            export_dir: None,
            invites: Default::default(),
            inbox: None,
            away: None,
            away_declines: Vec::new(),
            away_unsent: None,
            away_offer: None,
            away_ahead: Vec::new(),
            away_off_at: None,
            away_offering: None,
            away_texts: Default::default(),
            day_pick: None,
            emoji_pick: None,
            emoji_recent: Default::default(),
            about: None,
            updates: Default::default(),
            departures: Default::default(),
            sidebar_move: None,
            sidebar_shown: 1.0,
            reminders: Default::default(),
            bench: super::bench::Bench::from_env(),
            art_shown: Default::default(),
            outside_writes: Default::default(),
            focus: cx.focus_handle(),
            list_focus: cx.focus_handle(),
            system_zone: zone.clone(),
            zone_offer: None,
            zone_dismissed: None,
            zone,
            zones: Zones::default(),
            zones_touched: false,
            zones_dialog: None,
            zones_focus: cx.focus_handle(),
            zones_return: None,
            zones_message: None,
            picker: None,
            zone_names: None,
            loading_zone_names: false,
            fixed_now,
            bar_meetings: Default::default(),
            now,
            today,
            period: Period::containing(ViewKind::Week, today, WEEK_START),
            pan: Pan::default(),
            prefs: Prefs::default(),
            prefs_touched: false,
            snapshot: Rc::new(Snapshot::default()),
            scroll: ScrollHandle::new(),
            lane_peek: Default::default(),
            hours_glide: Default::default(),
            wheel: Default::default(),
            hour_zoom: Default::default(),
            scroll_pending: Some(Instant::now()),
            last_hour_px: 0.0,
            last_period_px: 0.0,
            mini_month: None,
            selected_calendar: None,
            palette_open: None,
            sidebar_view: {
                let owner = cx.weak_entity();
                cx.new(|_| super::sidebar::SidebarView::new(owner))
            },
            sidebar_was: None,
            list_motion: Default::default(),
            hovered_calendar: None,
            calendar_rows: Default::default(),
            go_to: None,
            go_to_failed: None,
            go_to_return: None,
            accounts_dialog: None,
            accounts_focus: cx.focus_handle(),
            accounts_return: None,
            sign_in_url: None,
            sign_in_cancel: None,
            sign_in_seq: 0,
            signing_out: None,
            account_ops: Rc::new(GoogleAccounts),
            clients_stale: false,
            unread: Default::default(),
            connecting: false,
            signed_in_since: Vec::new(),
            ms_ops: Rc::new(MicrosoftConferencing),
            microsoft: None,
            calls: Default::default(),
            ms_busy: false,
            ms_connect_cancel: None,
            ms_connect_seq: 0,
            teams_pending: None,
            teams_seq: 0,
            draft: None,
            asked_draft: None,
            sent_drafts: Vec::new(),
            sent_quick: Vec::new(),
            last_quick: None,
            last_draft: None,
            quit_held: false,
            last_chord: None,
            pending: Vec::new(),
            next_request: 0,
            list_ops: HashMap::new(),
            confirm_unpin: None,
            load_seq: 0,
            create_drag: None,
            selection: Selection::default(),
            hovered: None,
            box_drag: None,
            box_base: Selection::default(),
            changes: Vec::new(),
            undo: Vec::new(),
            deleting: Vec::new(),
            next_delete: 0,
            ask: None,
            event_drag: None,
            clipboard: Vec::new(),
            panel: None,
            cursor: None,
            _series_tasks: Vec::new(),
            column_bounds: Rc::default(),
            library: None,
            commands: None,
            loading: None,
            load_failed: false,
            reload_pending: false,
            status: Status::default(),
            _tasks: Vec::new(),
            _subscriptions: vec![activation],
            _go_to_subscription: None,
        };
        this._tasks.push(cx.spawn(async move |this, cx| {
            while let Ok(answer) = answered.recv().await {
                if this.update(cx, |v, cx| v.on_answer(answer, cx)).is_err() {
                    break;
                }
            }
        }));
        // The system's zone, looked at once a minute off the UI thread (it
        // reads /etc/localtime); not in the tests, which fix the zone.
        if fixed_now.is_none() {
            this._tasks.push(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(super::zones::SYSTEM_ZONE_CHECK)
                        .await;
                    let now = cx
                        .background_executor()
                        .spawn(async { TimeZone::system() })
                        .await;
                    if this
                        .update(cx, |v, cx| v.system_zone_seen(now, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        this._tasks.push(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CLOCK_TICK).await;
                if this.update(cx, |v, cx| v.tick_clock(cx)).is_err() {
                    break;
                }
            }
        }));
        this.start_update_looks(cx);
        this
    }

    /// Opens the store, starts the poller and hands it the accounts.
    fn start(focused: bool, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let opened = cx.background_executor().spawn(async { data::open() }).await;
            let opened = match opened {
                Ok(o) => o,
                Err(e) => {
                    let _ = this.update(cx, |v, cx| {
                        v.status.error = Some(format!("cannot open the local store: {e}"));
                        cx.notify();
                    });
                    return;
                }
            };
            let (commands, command_rx) = async_channel::unbounded();
            let (update_tx, updates) = async_channel::unbounded();
            let activity = if focused {
                Activity::Focused
            } else {
                Activity::Background
            };
            let poller = Poller::new(opened.poller_store, PollConfig::default(), activity);
            let polling = cx
                .background_executor()
                .spawn(poller.run(command_rx, update_tx));
            // The network back, or the machine awake: everything polled.
            let waking = cx
                .background_executor()
                .spawn(calzero::sync::wake::watch(commands.clone()));
            // A demo run draws its fictional accounts and polls none.
            let adding = if data::demo() {
                Task::ready((Vec::new(), Vec::new()))
            } else {
                cx.background_executor().spawn(data::add_accounts(
                    opened.accounts.clone(),
                    opened.account_clients.clone(),
                    commands.clone(),
                ))
            };
            let accounts = opened.accounts;
            let ok = this.update(cx, |v, cx| {
                v.library = Some(opened.library);
                // The Microsoft account connected last time, unless the user
                // already connected or disconnected one while the store
                // opened (then `microsoft` or `ms_busy` is set, and wins).
                v.calls = opened.calls;
                v.away_texts = opened.away_texts;
                v.emoji_recent = opened.emoji;
                cx.set_global(super::links::Links {
                    browsers: opened.browsers,
                    chosen: opened.browser,
                });
                if v.microsoft.is_none() && !v.ms_busy {
                    v.microsoft = opened.microsoft;
                }
                // What the user changed while the store opened wins; the
                // rest is as stored.
                v.prefs = Prefs::overlay(opened.prefs, Prefs::default(), v.prefs);
                v.period = v.period.with_hidden(v.prefs.hidden_days);
                v.apply_look(cx);
                v.apply_week_start(cx);
                if v.prefs_touched {
                    v.prefs_changed(cx);
                }
                v.zones = Zones::overlay(opened.zones, &Zones::default(), v.zones.clone());
                v.commands = Some(commands);
                v.status.opened = true;
                for a in &accounts {
                    v.status.accounts.insert(a.clone(), AccountState::Active);
                }
                v.status.account_order = accounts;
                v.status.account_clients = opened.account_clients;
                v._tasks.push(polling);
                v._tasks.push(waking);
                let store = std::mem::take(&mut v.zones_touched);
                v.zones_changed(store, cx);
            });
            if ok.is_err() {
                return;
            }
            // Once a start, when the first rush is over; not in a benchmark.
            if this.update(cx, |v, _| v.bench.is_none()).unwrap_or(false) {
                let timer = cx.background_executor().timer(COMPACT_AFTER);
                cx.background_executor()
                    .spawn(async move {
                        timer.await;
                        if let Err(e) = data::compact() {
                            eprintln!("calzero: the store was not compacted: {e}");
                        }
                    })
                    .detach();
            }
            let (unpolled, added) = adding.await;
            let _ = this.update(cx, |v, cx| {
                v.accounts_connected(unpolled, added, cx);
            });
            while let Ok(update) = updates.recv().await {
                if this.update(cx, |v, cx| v.on_update(update, cx)).is_err() {
                    break;
                }
            }
            // The poller is gone: nothing will answer the writes on their way.
            let _ = this.update(cx, |v, cx| v.writes_orphaned(cx));
        })
    }

    pub(super) fn on_update(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::CalendarList { account, list } => {
                self.status.failures.remove(&(account, None));
                // Read every few minutes, and mostly as it was.
                if list.changed {
                    self.reload(cx);
                }
            }
            Update::Pass {
                account,
                calendar,
                outcome,
            } => {
                self.status.failures.remove(&(account, Some(calendar)));
                if outcome.changed() {
                    self.reload(cx);
                }
            }
            Update::Failed {
                account,
                calendar,
                error,
                changed,
            } => {
                self.status
                    .failures
                    .insert((account, calendar), error.to_string());
                if changed {
                    self.reload(cx);
                }
            }
            Update::Account { account, state } => {
                self.status.accounts.insert(account, state);
            }
            Update::TokenWorked { account, refresh } => {
                // Not noted now, the next start finds out again.
                let noting = self.account_ops.note_issuer(account, refresh);
                cx.background_executor()
                    .spawn(async move {
                        if let Err(e) = noting.await {
                            eprintln!("calzero: an account's OAuth client was not noted: {e}");
                        }
                    })
                    .detach();
            }
            Update::Forgotten { account, result } => self.forgotten(account, result, cx),
            Update::Written { request, result } => self.written(request, result, cx),
        }
        cx.notify();
    }

    /// Re-reads the shown periods and their neighbours (which a pan
    /// reveals) from the store, off the UI thread. A reload asked for while
    /// one runs follows it.
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        self.bar_meetings.changed();
        self.reminders.changed();
        // Other people's time follows the days shown.
        self.ask_overlay(false, cx);
        let Some(library) = self.library.clone() else {
            return;
        };
        if self.loading.is_some() {
            self.reload_pending = true;
            return;
        }
        let (first, end) = (self.period.prev().first_day(), self.period.next().end_day());
        let zone = self.zone.clone();
        let show_declined = self.prefs.show_declined;
        let now = self.now;
        self.load_seq += 1;
        let seq = self.load_seq;
        self.loading = Some(cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let snapshot = library.load(first, end, &zone, show_declined)?;
                    // Only marks: none of them blanks the calendar.
                    let away = library.away_ahead(&zone, now).unwrap_or_default();
                    Ok::<_, data::LoadError>((snapshot, away))
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.loading = None;
                v.load_failed = loaded.is_err();
                match loaded {
                    Ok((snapshot, away)) => {
                        v.away_ahead = away;
                        v.snapshot = Rc::new(snapshot);
                        v.status.error = None;
                        v.identify_calendar_people(cx);
                        // New events and changes this load already shows.
                        v.pending
                            .retain(|p| p.shown_by_load.is_none_or(|by| seq < by));
                        v.changes
                            .retain(|c| c.shown_by_load.is_none_or(|by| seq < by));
                        // Selected events that are gone are no longer selected.
                        let mut selection = v.selection.clone();
                        selection.retain_in(&v.shown_items());
                        v.selection = selection;
                        v.read_away_again(cx);
                        v.refresh_away_offer();
                    }
                    Err(e) => v.status.error = Some(format!("cannot read the local store: {e}")),
                }
                if std::mem::take(&mut v.reload_pending) {
                    v.reload(cx);
                }
                // The invitations, at most once a minute; after the views,
                // which read the same store and are waited for.
                v.refresh_invites(false, cx);
                cx.notify();
            });
        }));
    }

    pub(super) fn tick_clock(&mut self, cx: &mut Context<Self>) {
        self.now = self.fixed_now.unwrap_or_else(Timestamp::now);
        let day = std::mem::replace(&mut self.today, self.now.to_zoned(self.zone.clone()).date());
        // A new day is one further to read.
        if day != self.today || self.invites_due() {
            self.refresh_invites(false, cx);
        }
        self.catch_up_with_clients(cx);
        // The store did not read: nothing else may ask for it soon.
        if self.load_failed && self.loading.is_none() {
            self.reload(cx);
        }
        cx.notify();
    }

    pub(super) fn set_period(&mut self, period: Period, cx: &mut Context<Self>) {
        self.pan.reset();
        self.lane_peek_end();
        if period != self.period {
            self.period = period;
            self.mini_month = None;
            self.reload(cx);
        }
        cx.notify();
    }

    /// Moves by `steps` periods, as a pan or a key does.
    pub(super) fn step(&mut self, steps: i32, cx: &mut Context<Self>) {
        if steps != 0 {
            self.lane_peek_end();
            self.period = self.period.shift(steps);
            self.mini_month = None;
            self.reload(cx);
        }
    }

    fn show(&mut self, kind: ViewKind, cx: &mut Context<Self>) {
        self.tick_clock(cx);
        // A view key is the grid again.
        self.agenda = false;
        let p = self.period.switch(kind, self.today);
        self.set_period(p, cx);
    }

    /// Where the keyboard is: the time zones dialog, the sidebar's list,
    /// or else the grid.
    pub(super) fn current_focus(&self, window: &Window) -> FocusHandle {
        if self.zones_focus.is_focused(window) {
            self.zones_focus.clone()
        } else if self.list_focus.is_focused(window) {
            self.list_focus.clone()
        } else {
            self.focus.clone()
        }
    }

    /// The grid's focus handle.
    pub(super) fn grid_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Shows the period of the current kind that contains `date`.
    pub(super) fn go_to_day(&mut self, date: Date, cx: &mut Context<Self>) {
        let p = self.period.go_to(date);
        self.travel_to(p, cx);
    }

    fn go_to_today(&mut self, _: &GoToToday, _: &mut Window, cx: &mut Context<Self>) {
        self.tick_clock(cx);
        let p = self.period.today(self.today);
        self.scroll_pending = Some(Instant::now());
        self.hours_glide.stop();
        self.travel_to(p, cx);
    }

    fn next_period(&mut self, _: &NextPeriod, _: &mut Window, cx: &mut Context<Self>) {
        let p = self.period.next();
        self.travel_to(p, cx);
    }

    fn previous_period(&mut self, _: &PreviousPeriod, _: &mut Window, cx: &mut Context<Self>) {
        let p = self.period.prev();
        self.travel_to(p, cx);
    }

    fn move_horizontally(&mut self, forward: bool, cx: &mut Context<Self>) {
        let p = self.period.nudge(forward);
        self.travel_to(p, cx);
    }

    /// Goes to `target` as a key, a button or a date asks (next or previous
    /// period, an arrow, Today, a day picked): the period changes at once,
    /// so the keyboard never waits, and the old days slide out toward their
    /// side while the new ones slide in ([`calzero::view::pan::slide_from`]).
    /// Without motion, or in the agenda, it simply changes.
    pub(super) fn travel_to(&mut self, target: Period, cx: &mut Context<Self>) {
        let from = if self.animates(cx) && !self.agenda {
            // A slide still running goes on from where it is.
            let w = self.last_period_px;
            let from = calzero::view::pan::slide_from(&self.period, &target, w);
            (from + self.pan.offset()).clamp(-w, w)
        } else {
            0.0
        };
        self.set_period(target, cx);
        self.pan.slide(from, cx.background_executor().now());
        cx.notify();
    }

    /// Up and down: an hour in the time grid, a month in the month view.
    fn move_vertically(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.period.kind().is_time_grid() {
            let by = if down {
                -self.last_hour_px
            } else {
                self.last_hour_px
            };
            if self.animates(cx) {
                self.hours_glide.push(by, cx.background_executor().now());
            } else {
                self.scroll_hours(by);
            }
            self.scroll_pending = None;
            cx.notify();
        } else {
            let p = self.period.nudge(down);
            self.travel_to(p, cx);
        }
    }

    fn zoom_in(&mut self, _: &ZoomHoursIn, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_by_key(Density::zoom_in, cx);
    }

    fn zoom_out(&mut self, _: &ZoomHoursOut, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_by_key(Density::zoom_out, cx);
    }

    fn reset_zoom(&mut self, _: &ResetHourZoom, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_by_key(|d, _| d.reset_zoom(), cx);
    }

    fn fit_day(&mut self, _: &FitDay, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_by_key(|d, _| d.show_day(), cx);
    }

    fn cycle_lane(&mut self, _: &CycleAllDayLane, _: &mut Window, cx: &mut Context<Self>) {
        self.cycle_lane_by_mouse(cx);
    }

    /// The lane's label or a collapsed count, clicked: as Shift+Ctrl+A.
    pub(super) fn cycle_lane_by_mouse(&mut self, cx: &mut Context<Self>) {
        self.lane_peek_end();
        self.prefs.density.cycle_lane();
        self.prefs_changed(cx);
    }

    /// "+N" in the all-day lane: show every row.
    pub(super) fn expand_lane(&mut self, cx: &mut Context<Self>) {
        self.lane_peek_end();
        self.prefs.density.lane = Lane::Expanded;
        self.prefs_changed(cx);
    }

    /// "less": the lane as high as it usually gets.
    pub(super) fn cap_lane(&mut self, cx: &mut Context<Self>) {
        self.lane_peek_end();
        self.prefs.density.lane = Lane::Capped;
        self.prefs_changed(cx);
    }

    fn toggle_declined(&mut self, _: &ToggleDeclined, _: &mut Window, cx: &mut Context<Self>) {
        self.prefs.show_declined = !self.prefs.show_declined;
        self.prefs_changed(cx);
        self.reload(cx);
    }

    fn toggle_weekends(&mut self, _: &ToggleWeekends, _: &mut Window, cx: &mut Context<Self>) {
        self.prefs.hidden_days.toggle_weekends();
        let p = self.period.with_hidden(self.prefs.hidden_days);
        self.prefs_changed(cx);
        self.set_period(p, cx);
    }

    pub(super) fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.sidebar = !self.prefs.sidebar;
        if self.animates(cx) {
            let now = cx.background_executor().now();
            self.sidebar_move = Some((now, self.sidebar_shown, self.prefs.sidebar));
        }
        // A removal asked about is not left armed out of sight.
        self.confirm_unpin = None;
        if !self.prefs.sidebar && self.list_focus.is_focused(window) {
            window.focus(&self.focus, cx);
        }
        self.prefs_changed(cx);
    }

    /// Redraws and stores the preferences off the UI thread; the time grid
    /// keeps its top hour (it rescales the scroll on the next frame).
    pub(super) fn prefs_changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(library) = self.library.clone() else {
            self.prefs_touched = true;
            return;
        };
        library.want_prefs(self.prefs);
        self.save_settings(cx);
    }

    /// Stores what was last marked in the library (preferences, time
    /// zones) off the UI thread; a failure stays in the toolbar until a
    /// save works.
    pub(super) fn save_settings(&mut self, cx: &mut Context<Self>) {
        let Some(library) = self.library.clone() else {
            return;
        };
        let saving = cx
            .background_executor()
            .spawn(async move { library.save_wanted() });
        cx.spawn(async move |this, cx| {
            let saved = saving.await;
            let _ = this.update(cx, |v, cx| {
                match saved {
                    Ok(()) => v.status.write_errors.remove("view"),
                    Err(e) => v
                        .status
                        .write_errors
                        .insert("view", format!("cannot store the view settings: {e}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(commands) = &self.commands {
            let _ = commands.try_send(Command::PollNow(Target::All));
        }
        self.reload(cx);
    }

    // ── the calendar list ───────────────────────────────────────────────

    /// Shows a change to a calendar at once, stores it off the UI thread
    /// (in order with the ones before it), then reloads.
    pub(super) fn change_calendar(&mut self, change: CalendarChange, cx: &mut Context<Self>) {
        let Some(library) = self.library.clone() else {
            return;
        };
        Rc::make_mut(&mut self.snapshot).apply(&change);
        library.queue_change(change);
        cx.notify();
        let saving = cx
            .background_executor()
            .spawn(async move { library.save_changes() });
        cx.spawn(async move |this, cx| {
            let saved = saving.await;
            let _ = this.update(cx, |v, cx| {
                match saved {
                    Ok(()) => v.status.write_errors.remove("calendars"),
                    Err(e) => v.status.write_errors.insert(
                        "calendars",
                        format!("cannot store the calendar settings: {e}"),
                    ),
                };
                v.reload(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn toggle_calendar_shown(&mut self, key: CalendarKey, cx: &mut Context<Self>) {
        let Some(row) = self.snapshot.rows.iter().find(|r| r.key == key) else {
            return;
        };
        self.change_calendar(CalendarChange::Shown(key, !row.shown), cx);
    }

    pub(super) fn set_calendar_color(
        &mut self,
        key: CalendarKey,
        color: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.change_calendar(CalendarChange::Color(key, color), cx);
    }

    /// The chosen calendar's next (or previous) colour of the palette.
    fn step_color(&mut self, forward: bool, cx: &mut Context<Self>) {
        let row = self
            .selected_row_key()
            .and_then(|k| self.snapshot.rows.iter().find(|r| r.key == k));
        if let Some(row) = row {
            let current = row.color_override.as_deref();
            let to = if forward {
                next_in_palette(current)
            } else {
                previous_in_palette(current)
            };
            let key = row.key;
            self.set_calendar_color(key, Some(to.to_owned()), cx);
        }
    }

    /// A calendar's colour choices under its row, or away again.
    pub(super) fn toggle_palette(&mut self, key: CalendarKey, cx: &mut Context<Self>) {
        self.confirm_unpin = None;
        self.set_palette((self.palette_open != Some(key)).then_some(key), cx);
    }

    fn selected_row_key(&self) -> Option<CalendarKey> {
        self.selected_calendar
            .filter(|k| self.snapshot.rows.iter().any(|r| r.key == *k))
    }

    fn select_calendar(&mut self, forward: bool, cx: &mut Context<Self>) {
        let keys: Vec<CalendarKey> = self.snapshot.rows.iter().map(|r| r.key).collect();
        self.confirm_unpin = None;
        self.selected_calendar = step_selection(&keys, self.selected_row_key(), forward);
        cx.notify();
    }

    fn move_calendar(&mut self, up: bool, cx: &mut Context<Self>) {
        let Some(key) = self.selected_row_key() else {
            return;
        };
        let rows: Vec<(CalendarKey, String)> = self
            .snapshot
            .rows
            .iter()
            .map(|r| (r.key, r.account.clone()))
            .collect();
        if let Some(order) = move_within_account(&rows, key, up) {
            self.set_palette(None, cx);
            self.rows_move(&order, cx);
            self.change_calendar(CalendarChange::Order(order), cx);
        }
    }

    fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.prefs.sidebar {
            self.prefs.sidebar = true;
            self.prefs_changed(cx);
        }
        if self.selected_row_key().is_none() {
            self.selected_calendar = self.snapshot.rows.first().map(|r| r.key);
        }
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    // ── go to date ──────────────────────────────────────────────────────

    fn open_go_to(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Go to date: 5 Nov, in 10 weeks, fri, 24.12.")
        });
        let subscription = cx.subscribe_in(
            &state,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let text = state.read(cx).value();
                    match goto::parse(&text, this.today, this.prefs.dates) {
                        Some(date) => {
                            this.close_go_to(true, window, cx);
                            this.go_to_day(date, cx);
                        }
                        None => {
                            this.go_to_failed = Some(text);
                            cx.notify();
                        }
                    }
                }
                InputEvent::Change => cx.notify(),
                // Focus went elsewhere (a click): leave it there.
                InputEvent::Blur => this.close_go_to(false, window, cx),
                _ => {}
            },
        );
        self.go_to_return = Some(if self.list_focus.is_focused(window) {
            self.list_focus.clone()
        } else {
            self.focus.clone()
        });
        state.update(cx, |s, cx| s.focus(window, cx));
        self.go_to = Some(state);
        self.go_to_failed = None;
        self._go_to_subscription = Some(subscription);
        cx.notify();
    }

    /// Closes the field; with `restore`, the keyboard goes back to where
    /// it was when the field opened.
    fn close_go_to(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self.go_to.take() {
            self._go_to_subscription = None;
            self.depart(|d| &mut d.go_to, field, cx);
            if let Some(back) = self.go_to_return.take()
                && restore
            {
                window.focus(&back, cx);
            }
            cx.notify();
        }
    }

    // ── layout ──────────────────────────────────────────────────────────

    /// The sidebar's width in the frame drawn: part of it while it opens
    /// or closes.
    pub(super) fn sidebar_px(&self) -> f32 {
        style::SIDEBAR_PX * self.sidebar_shown
    }

    /// How much of the sidebar is out this frame, from its move or else
    /// from the preference; a frame more is asked for while it moves.
    fn step_sidebar(&mut self, window: &mut Window, cx: &App) {
        let settled = if self.prefs.sidebar { 1.0 } else { 0.0 };
        self.sidebar_shown = match self.sidebar_move {
            Some((since, from, opening)) if self.animates(cx) => {
                let elapsed = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(since);
                match calzero::view::motion::sidebar_shown(from, opening, elapsed) {
                    Some(shown) => {
                        window.request_animation_frame();
                        shown
                    }
                    None => {
                        self.sidebar_move = None;
                        settled
                    }
                }
            }
            _ => {
                self.sidebar_move = None;
                settled
            }
        };
    }

    /// The width the views have: the window less the sidebar.
    pub(super) fn content_width(&self, window: &Window) -> f32 {
        let sidebar = self.sidebar_px();
        // A docked event panel and Meet with's column take the right of the
        // window: the days fit beside them. A floating panel is over them,
        // and so is the dialog that pins a calendar (`P`).
        let docked = self.panel.is_some() && self.prefs.panel_docked;
        let column = self
            .people
            .side
            .as_ref()
            .is_some_and(|s| s.mode == super::people::SideMode::MeetWith);
        let panel = (u8::from(docked) + u8::from(column)) as f32 * super::panel::PANEL_PX;
        (f32::from(window.viewport_size().width) - sidebar - panel).max(1.0)
    }

    /// The pixel length of one period along the pan axis: the days' width
    /// in the time grid, the month's height.
    pub(super) fn period_px(&self, window: &Window) -> f32 {
        if self.period.kind().is_time_grid() {
            (self.content_width(window) - self.gutter_px()).max(1.0)
        } else {
            let height = f32::from(window.viewport_size().height);
            (height - style::TOOLBAR_PX - style::ROW_PX).max(1.0)
        }
    }

    /// Feeds a scroll event to the pan: sideways in the time grid, up and
    /// down in the month. A wheel notch steps a whole period, which slides in
    /// as with a key.
    pub(super) fn on_scroll(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.wheel.is_sending() {
            // Of the wheel's own glide, up and down: the hours' alone.
            return;
        }
        let time_grid = self.period.kind().is_time_grid();
        let steps = match event.delta {
            ScrollDelta::Pixels(d) => {
                let (along, across) = if time_grid {
                    (f32::from(d.x), f32::from(d.y))
                } else {
                    (f32::from(d.y), f32::from(d.x))
                };
                if along.abs() <= across.abs() && !self.pan.is_gesture() {
                    return;
                }
                // A positive delta moves the content toward later; the
                // pan's positive is toward later periods.
                self.pan.scroll(
                    -along,
                    self.period_px(window),
                    cx.background_executor().now(),
                )
            }
            ScrollDelta::Lines(l) => {
                let along = if time_grid { l.x } else { l.y };
                if along == 0.0 {
                    return;
                }
                let notches = self
                    .wheel
                    .notches
                    .add(along, cx.background_executor().now());
                if notches != 0 {
                    let p = self.period.shift(-notches);
                    self.travel_to(p, cx);
                }
                0
            }
        };
        self.step(steps, cx);
        cx.stop_propagation();
        cx.notify();
    }

    /// The toolbar: Today and the period's steps, its title, the views
    /// (each with its key), what is waiting, settings and the command
    /// menu. Every button does what its key does.
    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let current = self.period.kind();
        // Days other than one, three or seven show as a fourth choice.
        let other_days = match current {
            ViewKind::Days(n) if n != 1 && n != 3 => Some(n),
            _ => None,
        };
        let view = |id: &'static str,
                    label: String,
                    key: &'static str,
                    on: bool,
                    kind: ViewKind,
                    cx: &mut Context<Self>| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .h(px(style::CONTROL_PX))
                .text_size(px(style::TEXT_SMALL_PX))
                .cursor_pointer()
                .when(on, |e| e.bg(p.selection))
                .hover(|e| e.bg(p.hover))
                .on_mouse_down(MouseButton::Left, widgets::keep_out_of_titlebar_drag)
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    v.show(kind, cx);
                }))
                .child(label)
                .child(div().text_color(p.muted).child(key))
        };
        let views = div()
            .flex()
            .flex_none()
            .rounded(px(style::RADIUS_PX))
            .border_1()
            .border_color(p.border)
            .overflow_hidden()
            .child(view(
                "view-day",
                "Day".into(),
                "D",
                current == ViewKind::Days(1),
                ViewKind::Days(1),
                cx,
            ))
            .child(view(
                "view-3days",
                "3 days".into(),
                "3",
                current == ViewKind::Days(3),
                ViewKind::Days(3),
                cx,
            ))
            .when_some(other_days, |e, n| {
                e.child(view(
                    "view-days",
                    format!("{n} days"),
                    "",
                    true,
                    ViewKind::Days(n),
                    cx,
                ))
            })
            .child(view(
                "view-week",
                "Week".into(),
                "W",
                current == ViewKind::Week,
                ViewKind::Week,
                cx,
            ))
            .child(view(
                "view-month",
                "Month".into(),
                "M",
                current == ViewKind::Month,
                ViewKind::Month,
                cx,
            ));
        let mut flags: Vec<String> = Vec::new();
        if let Some(zone) = self.zones.travelling() {
            flags.push(format!("in {} (Esc: home)", zone.replace('_', " ")));
        }
        if !self.prefs.show_declined {
            flags.push("declined hidden".into());
        }
        if !self.prefs.hidden_days.to_setting().is_empty() {
            flags.push("days hidden".into());
        }
        div()
            .flex()
            .flex_none()
            .h(px(style::TOOLBAR_PX))
            .pr_4()
            .pl(px(style::TOOLBAR_LEFT_PX))
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .on_mouse_down(MouseButton::Left, |e, window, _| titlebar_drag(e, window))
            .child(widgets::icon_button(
                "sidebar-toggle",
                if self.prefs.sidebar {
                    "panel-left-close"
                } else {
                    "panel-left-open"
                },
                &p,
                cx,
                |v, w, cx| v.toggle_sidebar(w, cx),
            ))
            .child(widgets::button(
                "today",
                "Today",
                "T",
                &p,
                cx,
                |v, w, cx| v.go_to_today(&GoToToday, w, cx),
            ))
            .child(widgets::button(
                "previous",
                "←",
                "",
                &p,
                cx,
                |v, w, cx| v.previous_period(&PreviousPeriod, w, cx),
            ))
            .child(widgets::button("next", "→", "", &p, cx, |v, w, cx| {
                v.next_period(&NextPeriod, w, cx)
            }))
            .child(
                div()
                    .text_size(px(style::TEXT_TITLE_PX))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.period.title()),
            )
            .when(!flags.is_empty(), |e| {
                e.child(
                    div()
                        .text_size(px(style::TEXT_SMALL_PX))
                        .text_color(p.muted)
                        .child(flags.join(" · ")),
                )
            })
            .child(div().flex_1())
            .when_some(self.status.notice.clone(), |e, notice| {
                e.child(
                    div()
                        .debug_selector(|| "notice".into())
                        .mr_3()
                        .text_size(px(style::TEXT_PX))
                        .text_color(p.foreground)
                        .child(notice),
                )
            })
            .child(
                div()
                    .id("status-line")
                    .debug_selector(|| "status-line".into())
                    .min_w_0()
                    .truncate()
                    .text_size(px(style::TEXT_PX))
                    .text_color(p.warning)
                    .when(self.shown_error().is_some(), |e| {
                        let full = SharedString::from(self.status_line());
                        e.cursor_pointer()
                            .tooltip(move |w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(full.clone())
                                    .build(w, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, _, cx| v.dismiss_errors(cx)))
                    })
                    .child(self.status_line()),
            )
            .when(self.shown_error().is_some(), |e| {
                e.child(widgets::button(
                    "status-dismiss",
                    "Dismiss",
                    "Esc",
                    &p,
                    cx,
                    |v, _, cx| v.dismiss_errors(cx),
                ))
            })
            .child(views)
            .child(widgets::button(
                "settings",
                "Settings",
                "Ctrl+,",
                &p,
                cx,
                |v, w, cx| v.open_settings(w, cx),
            ))
            .child(widgets::button(
                "commands",
                "Commands",
                "Ctrl+K",
                &p,
                cx,
                |v, w, cx| v.open_commands(false, w, cx),
            ))
    }

    /// Which error the toolbar says now, the others after it: an event's
    /// first, a batch's last; none while the store cannot be read.
    fn shown_error(&self) -> Option<&'static str> {
        if self.status.error.is_some() {
            return None;
        }
        let all = &self.status.write_errors;
        let first = all.contains_key("event").then_some("event");
        first
            .or_else(|| all.keys().copied().find(|k| *k != "away"))
            .or_else(|| all.keys().copied().next())
    }

    /// `Esc` on the grid, or a press: the error shown was read.
    pub(super) fn dismiss_errors(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.shown_error() {
            self.status.write_errors.remove(key);
            cx.notify();
        }
    }

    /// One line about anything that keeps the view from being current.
    pub(super) fn status_line(&self) -> String {
        let s = &self.status;
        if let Some(e) = &s.error {
            return e.clone();
        }
        if let Some(key) = self.shown_error() {
            let more = match s.write_errors.len() {
                1 => String::new(),
                n => format!(" · {} more", n - 1),
            };
            return format!("{}{more}", s.write_errors[key]);
        }
        if !s.opened {
            return String::new();
        }
        if s.accounts.is_empty() && s.problems.is_empty() {
            return "No account yet: press A to add one".into();
        }
        let mut parts: Vec<String> = Vec::new();
        for (account, state) in &s.accounts {
            match state {
                AccountState::Active => {}
                AccountState::Unreachable { .. } => parts.push(format!("{account}: offline")),
                AccountState::NeedsSignIn => parts.push(format!("{account}: sign in again")),
            }
        }
        parts.extend(s.problems.values().cloned());
        if parts.is_empty() && !s.failures.is_empty() {
            let failing: std::collections::BTreeSet<&String> =
                s.failures.keys().map(|(a, _)| a).collect();
            parts.extend(failing.into_iter().map(|a| format!("{a}: sync error")));
        }
        if !self.snapshot.occurrences.unexpanded.is_empty() {
            parts.push(format!(
                "{} repeating event(s) shown once: their rule is not supported",
                self.snapshot.occurrences.unexpanded.len()
            ));
        }
        parts.join(" · ")
    }

    /// The "go to date" field holds text that named no date.
    pub(super) fn go_to_error(&self, cx: &App) -> bool {
        match (&self.go_to, &self.go_to_failed) {
            (Some(state), Some(failed)) => state.read(cx).value() == *failed,
            _ => false,
        }
    }

    fn go_to_box(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let state = self.go_to.as_ref()?;
        let error = self.go_to_error(cx);
        let p = palette();
        Some(
            div()
                .key_context(GO_TO_CONTEXT)
                .absolute()
                .top(px(style::TOOLBAR_PX + 8.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        // The press is also what it lands on's.
                        .on_mouse_down_out(cx.listener(|v, _, w, cx| v.close_go_to(true, w, cx)))
                        .w(px(420.0))
                        .p_2()
                        .rounded(px(style::RADIUS_RAISED_PX))
                        .border_1()
                        .border_color(if error { p.warning } else { p.edge })
                        .bg(p.surface)
                        .shadow(style::raised_shadow(&p))
                        .child(Input::new(state))
                        .when(error, |e| {
                            e.child(
                                div()
                                    .pt_1()
                                    .text_size(px(style::TEXT_SMALL_PX))
                                    .text_color(p.warning)
                                    .child("Not a date this understands"),
                            )
                        }),
                ),
        )
    }
}

/// Window-wide mouse listeners for a drag that creates an event: it ends
/// wherever the mouse is let go (over an event, the sidebar, a dialog),
/// and a move with no button down means it was let go outside the window.
/// Element listeners only hear the mouse over their own hitbox, so these
/// are registered on the window while painting.
fn drag_watch(cx: &mut Context<CalendarView>) -> impl IntoElement {
    let view = cx.entity().downgrade();
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let on_up = view.clone();
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    let _ = on_up.update(cx, |v, cx| {
                        v.create_release(window, cx);
                        // Ctrl alone commits at once; Ctrl+Alt is the fine snap.
                        let instant = e.modifiers.control && !e.modifiers.alt;
                        v.event_drag_release(instant, window, cx);
                    });
                }
            });
            let on_move = view.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let _ = on_move.update(cx, |v, cx| {
                    // "Paste under the mouse" is picked in the menu with the
                    // mouse too: under it stays what was there before.
                    if v.commands_menu.is_none() {
                        v.cursor = Some(e.position);
                    }
                    if e.pressed_button.is_none() {
                        // The button went up outside the window.
                        if v.create_drag.take().is_some()
                            | v.box_drag.take().is_some()
                            | v.event_drag.take().is_some()
                        {
                            cx.notify();
                        }
                    } else if e.pressed_button == Some(MouseButton::Left) {
                        v.drag_to(e, cx);
                    }
                });
            });
        },
    )
    .absolute()
    .size_0()
}

impl Focusable for CalendarView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CalendarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let started = Instant::now();
        let element = self.render_view(window, cx).into_any_element();
        self.art_shown.end_frame(window, cx);
        if self.bench.is_some() {
            self.bench_frame(started.elapsed(), window, cx);
        }
        element
    }
}

impl CalendarView {
    /// The benchmark's way to a view kind (`show` is private to this file).
    pub(super) fn bench_show(&mut self, kind: ViewKind, cx: &mut Context<Self>) {
        self.show(kind, cx);
    }

    fn render_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.step_sidebar(window, cx);
        let period_px = self.period_px(window);
        self.last_period_px = period_px;
        let steps = self.pan.tick(period_px, cx.background_executor().now());
        if steps != 0 {
            self.step(steps, cx);
        }
        if self.pan.is_moving() {
            window.request_animation_frame();
        }
        self.step_hours(window, cx);
        self.step_hour_zoom(window, cx);
        let p = palette();
        if !self.shows_hours() {
            // Nothing is placed by columns that are no longer drawn.
            self.column_bounds.borrow_mut().clear();
        }
        let body = if self.agenda {
            super::agenda::render(self, cx).into_any_element()
        } else if self.period.kind().is_time_grid() {
            super::time_grid::render(self, window, cx).into_any_element()
        } else {
            super::month::render(self, window, cx).into_any_element()
        };
        // Opening or closing, the sidebar keeps its width and slides under
        // the edge of a narrower box: its right edge leads.
        let sidebar = (self.sidebar_shown > 0.0).then(|| {
            div()
                .flex_none()
                .flex()
                .justify_end()
                .w(px(self.sidebar_px()))
                .h_full()
                .overflow_hidden()
                .child(self.sidebar(window, cx))
                .into_any_element()
        });
        let go_to = self.present(
            "go-to-motion",
            |v| &mut v.go_to,
            |d| &mut d.go_to,
            |_| Kind::Menu,
            |v, _, cx| v.go_to_box(cx).map(IntoElement::into_any_element),
            window,
            cx,
        );
        let accounts = self.present(
            "accounts-motion",
            |v| &mut v.accounts_dialog,
            |d| &mut d.accounts,
            |_| Kind::Dialog,
            super::accounts::render,
            window,
            cx,
        );
        let zones = self.present(
            "zones-motion",
            |v| &mut v.zones_dialog,
            |d| &mut d.zones,
            |_| Kind::Dialog,
            |v, _, cx| super::zones::dialog(v, cx),
            window,
            cx,
        );
        let picker = self.present(
            "picker-motion",
            |v| &mut v.picker,
            |d| &mut d.picker,
            |_| Kind::Menu,
            |v, _, cx| super::zones::picker(v, cx),
            window,
            cx,
        );
        if self.draft_times_stale() {
            cx.defer_in(window, |v, w, cx| {
                v.draft_commit_times(w, cx);
            });
        }
        if self.panel_stale() {
            cx.defer_in(window, |v, w, cx| v.panel_refill(false, w, cx));
        }
        let draft = self.present(
            "draft-motion",
            |v| &mut v.draft,
            |d| &mut d.draft,
            |_| Kind::Card,
            |v, w, cx| super::draft::panel(v, w, cx),
            window,
            cx,
        );
        let ask = self.present(
            "ask-motion",
            |v| &mut v.ask,
            |d| &mut d.ask,
            |_| Kind::Dialog,
            |v, _, cx| v.ask_panel(cx),
            window,
            cx,
        );
        let event_panel = self.present(
            "event-panel-motion",
            |v| &mut v.panel,
            |d| &mut d.panel,
            |v| {
                if v.prefs.panel_docked {
                    Kind::Drawer(super::panel::PANEL_PX)
                } else {
                    Kind::Card
                }
            },
            |v, w, cx| super::panel::render(v, w, cx),
            window,
            cx,
        );
        let side = self.present(
            "side-motion",
            |v| &mut v.people.side,
            |d| &mut d.side,
            |v| match v.people.side.as_ref().map(|s| s.mode) {
                Some(super::people::SideMode::MeetWith) => Kind::Drawer(super::panel::PANEL_PX),
                _ => Kind::Dialog,
            },
            |v, _, cx| super::people::render_side(v, cx).map(IntoElement::into_any_element),
            window,
            cx,
        );
        let menu = self.present(
            "menu-motion",
            |v| &mut v.menu,
            |d| &mut d.menu,
            |_| Kind::Menu,
            |v, _, cx| super::menu::render(v, cx),
            window,
            cx,
        );
        let commands_menu = self.present(
            "commands-motion",
            |v| &mut v.commands_menu,
            |d| &mut d.commands,
            |_| Kind::Dialog,
            |v, _, cx| super::commands::render(v, cx),
            window,
            cx,
        );
        let search = self.present(
            "search-motion",
            |v| &mut v.search,
            |d| &mut d.search,
            |_| Kind::Dialog,
            |v, _, cx| super::search::render(v, cx),
            window,
            cx,
        );
        let quick_add = self.present(
            "quick-add-motion",
            |v| &mut v.quick_add,
            |d| &mut d.quick_add,
            |_| Kind::Dialog,
            |v, _, cx| super::quickadd::render(v, cx),
            window,
            cx,
        );
        let settings = self.present(
            "settings-motion",
            |v| &mut v.settings,
            |d| &mut d.settings,
            |_| Kind::Dialog,
            |v, _, cx| super::settings::render(v, cx),
            window,
            cx,
        );
        let away = self.present(
            "away-motion",
            |v| &mut v.away,
            |d| &mut d.away,
            |_| Kind::Dialog,
            |v, w, cx| super::away::render(v, w, cx),
            window,
            cx,
        );
        let about = self.present(
            "about-motion",
            |v| &mut v.about,
            |d| &mut d.about,
            |_| Kind::Dialog,
            |v, _, cx| super::about::render(v, cx),
            window,
            cx,
        );
        let inbox = self.present(
            "inbox-motion",
            |v| &mut v.inbox,
            |d| &mut d.inbox,
            |_| Kind::Dialog,
            |v, _, cx| super::inbox::render(v, cx),
            window,
            cx,
        );
        div()
            .relative()
            .font(style::ui_font(cx))
            .on_action(cx.listener(|v, _: &ShowDay, _, cx| v.show(ViewKind::Days(1), cx)))
            .on_action(cx.listener(|v, _: &ShowDays2, _, cx| v.show(ViewKind::Days(2), cx)))
            .on_action(cx.listener(|v, _: &ShowDays3, _, cx| v.show(ViewKind::Days(3), cx)))
            .on_action(cx.listener(|v, _: &ShowDays4, _, cx| v.show(ViewKind::Days(4), cx)))
            .on_action(cx.listener(|v, _: &ShowDays5, _, cx| v.show(ViewKind::Days(5), cx)))
            .on_action(cx.listener(|v, _: &ShowDays6, _, cx| v.show(ViewKind::Days(6), cx)))
            .on_action(cx.listener(|v, _: &ShowDays7, _, cx| v.show(ViewKind::Days(7), cx)))
            .on_action(cx.listener(|v, _: &ShowDays8, _, cx| v.show(ViewKind::Days(8), cx)))
            .on_action(cx.listener(|v, _: &ShowDays9, _, cx| v.show(ViewKind::Days(9), cx)))
            .on_action(cx.listener(|v, _: &ShowWeek, _, cx| v.show(ViewKind::Week, cx)))
            .on_action(cx.listener(|v, _: &ShowMonth, _, cx| v.show(ViewKind::Month, cx)))
            .on_action(cx.listener(Self::go_to_today))
            .on_action(cx.listener(Self::next_period))
            .on_action(cx.listener(Self::previous_period))
            .on_action(cx.listener(Self::refresh))
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::reset_zoom))
            .on_action(cx.listener(Self::fit_day))
            .on_action(cx.listener(Self::cycle_lane))
            .on_action(cx.listener(Self::toggle_declined))
            .on_action(cx.listener(Self::toggle_weekends))
            .on_action(cx.listener(|v, _: &ToggleSidebar, w, cx| v.toggle_sidebar(w, cx)))
            .on_action(cx.listener(|v, _: &TogglePanelDock, w, cx| v.toggle_panel_dock_key(w, cx)))
            .on_action(cx.listener(|v, _: &FocusCalendarList, w, cx| v.focus_list(w, cx)))
            .on_action(cx.listener(|v, _: &FocusGrid, w, cx| {
                v.set_palette(None, cx);
                v.confirm_unpin = None;
                w.focus(&v.focus, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|v, _: &GoToDate, w, cx| v.open_go_to(w, cx)))
            .on_action(cx.listener(|v, _: &OpenAccounts, w, cx| v.open_accounts(w, cx)))
            .on_action(cx.listener(|v, _: &AccountsUp, _, cx| v.accounts_step(false, cx)))
            .on_action(cx.listener(|v, _: &AccountsDown, _, cx| v.accounts_step(true, cx)))
            .on_action(cx.listener(|v, _: &AccountsEnter, w, cx| v.accounts_enter(w, cx)))
            .on_action(cx.listener(|v, _: &AccountsSignOut, _, cx| v.accounts_delete(cx)))
            .on_action(cx.listener(|v, _: &AccountsRevoke, w, cx| v.accounts_revoke(w, cx)))
            .on_action(
                cx.listener(|v, _: &AccountsSignInAgain, w, cx| v.accounts_sign_in_again(w, cx)),
            )
            .on_action(cx.listener(|v, _: &AccountsEscape, w, cx| v.accounts_escape(w, cx)))
            .on_action(cx.listener(|v, _: &CopySignInLink, _, cx| v.copy_sign_in_link(cx)))
            .on_action(
                cx.listener(|v, _: &TravelToZone, w, cx| v.open_picker(PickerMode::Travel, w, cx)),
            )
            .on_action(cx.listener(|v, _: &TravelBack, w, cx| v.escape_grid(w, cx)))
            .on_action(cx.listener(|v, _: &ToggleHoveredEvent, _, cx| v.toggle_hovered(cx)))
            .on_action(cx.listener(|v, _: &SelectNextEvent, _, cx| v.step_selection(true, cx)))
            .on_action(cx.listener(|v, _: &SelectPreviousEvent, _, cx| v.step_selection(false, cx)))
            .on_action(cx.listener(|v, _: &SelectAllEvents, _, cx| v.select_all(cx)))
            .on_action(cx.listener(|v, _: &DeleteEvents, w, cx| v.delete_selected(false, w, cx)))
            .on_action(
                cx.listener(|v, _: &DeleteEventsAtOnce, w, cx| v.delete_selected(true, w, cx)),
            )
            .on_action(cx.listener(|v, _: &Undo, w, cx| v.undo(w, cx)))
            .on_action(cx.listener(|v, _: &DuplicateEvents, _, cx| v.duplicate_selected(cx)))
            .on_action(cx.listener(|v, _: &CopyEvents, _, cx| v.copy_selected(cx)))
            .on_action(cx.listener(|v, _: &CutEvents, w, cx| v.cut_selected(w, cx)))
            .on_action(cx.listener(|v, _: &PasteEvents, _, cx| v.paste(cx)))
            .on_action(cx.listener(|v, _: &OpenEvent, w, cx| v.open_selected(None, w, cx)))
            .on_action(cx.listener(|v, _: &PanelEscape, w, cx| v.panel_escape(w, cx)))
            .on_action(cx.listener(|v, _: &PanelUp, _, cx| v.list_step(false, cx)))
            .on_action(cx.listener(|v, _: &PanelDown, _, cx| v.list_step(true, cx)))
            .on_action(cx.listener(|v, _: &PanelEnter, w, cx| v.list_pick(w, cx)))
            .on_action(
                cx.listener(|v, _: &JoinCall, w, cx| v.chord_action(PanelAction::Join, w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &EditTitle, w, cx| v.open_selected(Some(Field::Title), w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &EditDay, w, cx| v.open_selected(Some(Field::Day), w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &EditStart, w, cx| v.open_selected(Some(Field::Start), w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &EditEnd, w, cx| v.open_selected(Some(Field::End), w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &EditZone, w, cx| v.open_selected(Some(Field::Zone), w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &EditAllDay, w, cx| v.chord_action(PanelAction::AllDay, w, cx)),
            )
            .on_action(cx.listener(|v, _: &EditRepeat, w, cx| {
                v.open_selected(None, w, cx);
                v.open_list(PanelList::Repeat(0), w, cx);
            }))
            .on_action(cx.listener(|v, _: &EditCalendar, w, cx| {
                v.open_selected(None, w, cx);
                v.open_list(PanelList::Calendar(0), w, cx);
            }))
            .on_action(
                cx.listener(|v, _: &EditGuests, w, cx| v.open_selected(Some(Field::Guest), w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &EditCall, w, cx| v.chord_action(PanelAction::CallList, w, cx)),
            )
            .on_action(cx.listener(|v, _: &EditLocation, w, cx| {
                v.open_selected(Some(Field::Location), w, cx)
            }))
            .on_action(
                cx.listener(|v, _: &EditLinks, w, cx| v.open_selected(Some(Field::Link), w, cx)),
            )
            .on_action(cx.listener(|v, _: &EditDescription, w, cx| {
                v.open_selected(Some(Field::Description), w, cx)
            }))
            .on_action(cx.listener(|v, _: &EditReminders, w, cx| {
                v.open_selected(Some(Field::Reminders), w, cx)
            }))
            .on_action(
                cx.listener(|v, _: &EditBusy, w, cx| v.chord_action(PanelAction::Busy, w, cx)),
            )
            .on_action(cx.listener(|v, _: &EditVisibility, w, cx| {
                v.chord_action(PanelAction::Visibility, w, cx)
            }))
            .on_action(cx.listener(|v, _: &AnswerYes, w, cx| {
                v.chord_action(PanelAction::Answer("accepted"), w, cx)
            }))
            .on_action(cx.listener(|v, _: &AnswerNo, w, cx| {
                v.chord_action(PanelAction::Answer("declined"), w, cx)
            }))
            .on_action(cx.listener(|v, _: &AnswerMaybe, w, cx| {
                v.chord_action(PanelAction::Answer("tentative"), w, cx)
            }))
            .on_action(cx.listener(|v, _: &MailGuests, w, cx| {
                v.chord_action(PanelAction::MailGuests, w, cx)
            }))
            .on_action(
                cx.listener(|v, _: &OpenInGoogle, w, cx| {
                    v.chord_action(PanelAction::OpenWeb, w, cx)
                }),
            )
            .on_action(cx.listener(|v, _: &OpenLocation, w, cx| {
                v.chord_action(PanelAction::OpenLocation, w, cx)
            }))
            .on_action(cx.listener(|v, _: &PlaceUp, _, cx| v.place_step(-1, cx)))
            .on_action(cx.listener(|v, _: &PlaceDown, _, cx| v.place_step(1, cx)))
            .on_action(cx.listener(|v, _: &PlaceEscape, _, cx| v.place_escape(cx)))
            .on_action(cx.listener(|v, _: &EventsEarlier, w, cx| v.nudge(-15, false, w, cx)))
            .on_action(cx.listener(|v, _: &EventsLater, w, cx| v.nudge(15, false, w, cx)))
            .on_action(cx.listener(|v, _: &EventsShorter, w, cx| v.nudge(-15, true, w, cx)))
            .on_action(cx.listener(|v, _: &EventsLonger, w, cx| v.nudge(15, true, w, cx)))
            .on_action(
                cx.listener(|v, _: &EventsDayEarlier, w, cx| v.nudge(-24 * 60, false, w, cx)),
            )
            .on_action(cx.listener(|v, _: &EventsDayLater, w, cx| v.nudge(24 * 60, false, w, cx)))
            .on_action(cx.listener(|v, _: &AskThis, _, cx| v.ask_scope(Scope::This, cx)))
            .on_action(cx.listener(|v, _: &AskFollowing, _, cx| v.ask_scope(Scope::Following, cx)))
            .on_action(cx.listener(|v, _: &AskAll, _, cx| v.ask_scope(Scope::All, cx)))
            .on_action(cx.listener(|v, _: &AskNotify, _, cx| v.ask_toggle_notify(cx)))
            .on_action(cx.listener(|v, _: &AskTab, _, cx| v.ask_tab(cx)))
            .on_action(cx.listener(|v, _: &AskCancel, w, cx| v.ask_cancel(w, cx)))
            .on_action(cx.listener(|v, _: &OpenTimeZones, w, cx| v.open_zones(w, cx)))
            .on_action(cx.listener(|v, _: &ZonesUp, _, cx| v.zones_step(false, cx)))
            .on_action(cx.listener(|v, _: &ZonesDown, _, cx| v.zones_step(true, cx)))
            .on_action(cx.listener(|v, _: &ZonesEnter, w, cx| v.zones_enter(w, cx)))
            .on_action(cx.listener(|v, _: &ZonesRename, w, cx| v.zones_rename(w, cx)))
            .on_action(cx.listener(|v, _: &ZonesRemove, _, cx| v.zones_remove(cx)))
            .on_action(cx.listener(|v, _: &ZonesMoveLeft, _, cx| v.zones_shift(false, cx)))
            .on_action(cx.listener(|v, _: &ZonesMoveRight, _, cx| v.zones_shift(true, cx)))
            .on_action(cx.listener(|v, _: &CloseTimeZones, w, cx| v.close_zones(w, cx)))
            .on_action(cx.listener(|v, _: &ClosePicker, w, cx| v.close_picker(true, w, cx)))
            .on_action(cx.listener(|v, _: &CreateEvent, w, cx| v.create_by_key(w, cx)))
            .on_action(cx.listener(|v, _: &GuestOverlay, _, cx| v.toggle_guest_overlay(cx)))
            .on_action(cx.listener(|v, _: &MeetWith, w, cx| {
                v.open_side(super::people::SideMode::MeetWith, w, cx)
            }))
            .on_action(cx.listener(|v, _: &Teammates, w, cx| {
                v.open_side(super::people::SideMode::Teammates, w, cx)
            }))
            .on_action(cx.listener(|v, _: &PeopleUp, w, cx| v.people_key(-1, w, cx)))
            .on_action(cx.listener(|v, _: &PeopleDown, w, cx| v.people_key(1, w, cx)))
            .on_action(cx.listener(|v, _: &PeopleEscape, w, cx| v.people_key_escape(w, cx)))
            .on_action(cx.listener(|v, _: &MeetShorter, _, cx| v.side_length(-15, cx)))
            .on_action(cx.listener(|v, _: &GuestOptional, w, cx| v.chosen_guest(false, w, cx)))
            .on_action(cx.listener(|v, _: &GuestRemove, w, cx| v.chosen_guest(true, w, cx)))
            .on_action(cx.listener(|v, _: &QuickAdd, w, cx| v.open_quick_add(w, cx)))
            .on_action(cx.listener(|v, _: &ExportEvents, _, cx| v.export_selected(cx)))
            .on_action(cx.listener(|v, _: &OpenInbox, w, cx| v.open_inbox(w, cx)))
            .on_action(cx.listener(|v, _: &AcceptSystemZone, _, cx| v.accept_system_zone(cx)))
            .on_action(cx.listener(|v, _: &KeepZone, _, cx| v.keep_zone(cx)))
            .on_action(cx.listener(|v, _: &InboxUp, _, cx| v.inbox_step(-1, cx)))
            .on_action(cx.listener(|v, _: &InboxDown, _, cx| v.inbox_step(1, cx)))
            .on_action(cx.listener(|v, _: &InboxYes, w, cx| v.inbox_answer("accepted", w, cx)))
            .on_action(cx.listener(|v, _: &InboxNo, w, cx| v.inbox_answer("declined", w, cx)))
            .on_action(cx.listener(|v, _: &InboxMaybe, w, cx| v.inbox_answer("tentative", w, cx)))
            .on_action(cx.listener(|v, _: &InboxDismiss, _, cx| v.inbox_dismiss(cx)))
            .on_action(cx.listener(|v, _: &InboxShow, w, cx| v.inbox_show(w, cx)))
            .on_action(cx.listener(|v, _: &CloseInbox, w, cx| v.close_inbox(w, cx)))
            .on_action(cx.listener(|v, _: &OpenSettings, w, cx| v.open_settings(w, cx)))
            .on_action(cx.listener(|v, _: &SettingsUp, _, cx| v.settings_step(-1, cx)))
            .on_action(cx.listener(|v, _: &SettingsRemove, w, cx| v.settings_remove(w, cx)))
            .on_action(cx.listener(|v, _: &SettingsDown, _, cx| v.settings_step(1, cx)))
            .on_action(cx.listener(|v, _: &SettingsBack, w, cx| v.settings_change(false, w, cx)))
            .on_action(cx.listener(|v, _: &SettingsForward, w, cx| v.settings_change(true, w, cx)))
            .on_action(cx.listener(|v, _: &CloseSettings, w, cx| v.close_settings(w, cx)))
            .on_action(cx.listener(|v, _: &SettingsFind, w, cx| v.settings_find(w, cx)))
            .on_action(cx.listener(|v, _: &SettingsFindUp, _, cx| v.settings_find_step(-1, cx)))
            .on_action(cx.listener(|v, _: &SettingsFindDown, _, cx| v.settings_find_step(1, cx)))
            .on_action(
                cx.listener(|v, _: &SettingsNextSection, _, cx| v.settings_section(true, cx)),
            )
            .on_action(
                cx.listener(|v, _: &SettingsPreviousSection, _, cx| v.settings_section(false, cx)),
            )
            .on_action(cx.listener(|v, _: &SettingsGeneral, w, cx| {
                v.open_settings_at(SettingsSection::General, w, cx)
            }))
            .on_action(cx.listener(|v, _: &SettingsCalendars, w, cx| {
                v.open_settings_at(SettingsSection::Calendars, w, cx)
            }))
            .on_action(cx.listener(|v, _: &SettingsNotifications, w, cx| {
                v.open_settings_at(SettingsSection::Notifications, w, cx)
            }))
            .on_action(cx.listener(|v, _: &SettingsConferencing, w, cx| {
                v.open_settings_at(SettingsSection::Conferencing, w, cx)
            }))
            .on_action(cx.listener(|v, _: &SettingsAccounts, w, cx| {
                v.open_settings_at(SettingsSection::Accounts, w, cx)
            }))
            .on_action(cx.listener(|v, _: &SettingsShortcuts, w, cx| {
                v.open_settings_at(SettingsSection::Shortcuts, w, cx)
            }))
            .on_action(cx.listener(|v, _: &SettingsAbout, w, cx| {
                v.open_settings_at(SettingsSection::About, w, cx)
            }))
            .on_action(cx.listener(|v, _: &OpenAway, w, cx| v.open_away(false, w, cx)))
            .on_action(cx.listener(|v, _: &KeepIn, _, cx| v.dismiss_away_offer(cx)))
            .on_action(cx.listener(|v, _: &SettingsAway, w, cx| {
                v.open_settings_at(SettingsSection::Away, w, cx)
            }))
            .on_action(cx.listener(|v, _: &AwayOff, w, cx| v.away_off(w, cx)))
            .on_action(cx.listener(|v, _: &AwayRemove, w, cx| v.away_remove(0, w, cx)))
            .on_action(cx.listener(|v, _: &CloseAway, w, cx| v.close_away(w, cx)))
            .on_action(cx.listener(|v, _: &AwayConfirm, w, cx| v.away_confirm(w, cx)))
            .on_action(cx.listener(|v, _: &AwayAccount, _, cx| v.away_account(cx)))
            .on_action(cx.listener(|v, _: &AwayNew, _, cx| v.away_new(cx)))
            .on_action(cx.listener(|v, _: &AwayUp, _, cx| v.away_step(-1, cx)))
            .on_action(cx.listener(|v, _: &AwayDown, _, cx| v.away_step(1, cx)))
            .on_action(cx.listener(|v, _: &AwayToggle, _, cx| v.away_toggle(None, cx)))
            .on_action(cx.listener(|v, _: &AwayToggleAll, _, cx| v.away_toggle_all(cx)))
            .on_action(cx.listener(|v, _: &AwayTab, w, cx| v.away_tab(1, w, cx)))
            .on_action(cx.listener(|v, _: &AwayBackTab, w, cx| v.away_tab(-1, w, cx)))
            .on_action(cx.listener(|v, _: &OpenAbout, w, cx| v.open_about(w, cx)))
            .on_action(cx.listener(|v, _: &CloseAbout, w, cx| v.close_about(w, cx)))
            .on_action(cx.listener(|v, _: &UpdateCalzero, _, cx| v.update_calzero(cx)))
            .on_action(cx.listener(|v, _: &DismissUpdate, _, cx| v.dismiss_update(cx)))
            .on_action(cx.listener(|v, _: &ToggleAgenda, _, cx| {
                v.lane_peek_end();
                v.agenda = !v.agenda;
                cx.notify();
            }))
            .on_action(cx.listener(|v, _: &CloseQuickAdd, w, cx| v.close_quick_add(w, cx)))
            .on_action(cx.listener(|v, _: &QuickAddBringBack, w, cx| v.quick_bring_back(w, cx)))
            .on_action(cx.listener(|v, _: &SearchEvents, w, cx| v.open_search(w, cx)))
            .on_action(cx.listener(|v, _: &SearchUp, _, cx| v.search_step(-1, cx)))
            .on_action(cx.listener(|v, _: &SearchDown, _, cx| v.search_step(1, cx)))
            .on_action(cx.listener(|v, _: &SearchEscape, w, cx| v.close_search(w, cx)))
            .on_action(cx.listener(|v, _: &OpenCommands, w, cx| v.open_commands(false, w, cx)))
            .on_action(cx.listener(|v, _: &ShowShortcuts, w, cx| v.open_commands(true, w, cx)))
            .on_action(cx.listener(|v, _: &CommandsUp, _, cx| v.commands_step(-1, cx)))
            .on_action(cx.listener(|v, _: &CommandsDown, _, cx| v.commands_step(1, cx)))
            .on_action(cx.listener(|v, _: &CommandsEscape, w, cx| v.close_commands(w, cx)))
            .on_action(cx.listener(|v, _: &MenuUp, _, cx| v.menu_step(-1, cx)))
            .on_action(cx.listener(|v, _: &MenuDown, _, cx| v.menu_step(1, cx)))
            .on_action(cx.listener(|v, _: &MenuEnter, w, cx| v.menu_take(None, w, cx)))
            .on_action(cx.listener(|v, _: &MenuEscape, w, cx| v.menu_close(w, cx)))
            .on_action(cx.listener(|v, _: &MeetLonger, _, cx| v.side_length(15, cx)))
            .on_action(
                cx.listener(|v, _: &AnswerYesNote, w, cx| v.answer_with_note("accepted", w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &AnswerNoNote, w, cx| v.answer_with_note("declined", w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &AnswerMaybeNote, w, cx| v.answer_with_note("tentative", w, cx)),
            )
            .child(drag_watch(cx))
            .on_action(cx.listener(|v, _: &DayDown, w, cx| v.day_down(w, cx)))
            .on_action(cx.listener(|v, _: &DayUp, w, cx| v.day_step(DayStep::Days(-7), w, cx)))
            .on_action(cx.listener(|v, _: &DayLeft, w, cx| v.day_step(DayStep::Days(-1), w, cx)))
            .on_action(cx.listener(|v, _: &DayRight, w, cx| v.day_step(DayStep::Days(1), w, cx)))
            .on_action(
                cx.listener(|v, _: &DayMonthBack, w, cx| v.day_step(DayStep::Months(-1), w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &DayMonthOn, w, cx| v.day_step(DayStep::Months(1), w, cx)),
            )
            .on_action(cx.listener(|v, _: &DayTake, w, cx| v.day_take(w, cx)))
            .on_action(cx.listener(|v, _: &DayEscape, w, cx| v.day_escape(w, cx)))
            .on_action(cx.listener(|v, _: &PickEmoji, w, cx| v.emoji_key(w, cx)))
            .on_action(
                cx.listener(|v, _: &EditEmoji, w, cx| v.open_selected(Some(Field::Emoji), w, cx)),
            )
            .on_action(cx.listener(|v, _: &EmojiLeft, _, cx| v.emoji_step(Step::Left, cx)))
            .on_action(cx.listener(|v, _: &EmojiRight, _, cx| v.emoji_step(Step::Right, cx)))
            .on_action(cx.listener(|v, _: &EmojiUp, _, cx| v.emoji_step(Step::Up, cx)))
            .on_action(cx.listener(|v, _: &EmojiDown, _, cx| v.emoji_step(Step::Down, cx)))
            .on_action(cx.listener(|v, _: &EmojiRemove, w, cx| v.emoji_remove_key(w, cx)))
            .on_action(cx.listener(|v, _: &EmojiEscape, w, cx| v.close_emoji(w, cx)))
            .on_action(cx.listener(|v, _: &CancelDraft, w, cx| v.draft_escape(w, cx)))
            .on_action(cx.listener(|v, _: &SubmitDraft, w, cx| v.submit_draft(w, cx)))
            .on_action(cx.listener(|v, _: &DraftNextField, w, cx| v.draft_tab(1, w, cx)))
            .on_action(cx.listener(|v, _: &DraftPreviousField, w, cx| v.draft_tab(-1, w, cx)))
            .on_action(
                cx.listener(|v, _: &DraftRepeat, w, cx| {
                    v.draft_open_list(DraftList::Repeat, w, cx)
                }),
            )
            .on_action(cx.listener(|v, _: &DraftCalendar, w, cx| {
                v.draft_open_list(DraftList::Calendar, w, cx)
            }))
            .on_action(
                cx.listener(|v, _: &DraftColor, w, cx| v.draft_open_list(DraftList::Color, w, cx)),
            )
            .on_action(cx.listener(|v, _: &DraftCall, _, cx| v.draft_switch(DraftSwitch::Call, cx)))
            .on_action(cx.listener(|v, _: &DraftBusy, _, cx| v.draft_switch(DraftSwitch::Busy, cx)))
            .on_action(cx.listener(|v, _: &DraftVisibility, _, cx| {
                v.draft_switch(DraftSwitch::Visibility, cx)
            }))
            .on_action(cx.listener(|v, _: &DraftRemoveGuest, _, cx| v.draft_remove_guest(None, cx)))
            .on_action(cx.listener(|v, _: &DraftRemoveLink, _, cx| v.draft_remove_link(None, cx)))
            .capture_key_down(cx.listener(|v, _, _, _| v.wheel.stop()))
            .capture_key_up(cx.listener(|v, _, _, _| v.last_chord = None))
            .on_action(cx.listener(|v, _: &super::Quit, _, cx| v.quit(cx)))
            .on_action(cx.listener(|v, _: &DraftBringBack, w, cx| v.draft_bring_back(w, cx)))
            .on_action(cx.listener(|v, _: &DraftListUp, _, cx| v.draft_list_step(-1, cx)))
            .on_action(cx.listener(|v, _: &DraftListDown, _, cx| v.draft_list_step(1, cx)))
            .on_action(cx.listener(|v, _: &DraftListEnter, w, cx| v.draft_list_enter(w, cx)))
            .on_action(
                cx.listener(|v, _: &DraftEarlier, w, cx| v.adjust_draft(Adjust::Move(-15), w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &DraftLater, w, cx| v.adjust_draft(Adjust::Move(15), w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &DraftShorter, w, cx| {
                    v.adjust_draft(Adjust::Stretch(-15), w, cx)
                }),
            )
            .on_action(
                cx.listener(|v, _: &DraftLonger, w, cx| v.adjust_draft(Adjust::Stretch(15), w, cx)),
            )
            .on_action(cx.listener(|v, _: &DraftDayEarlier, w, cx| {
                v.adjust_draft(Adjust::Move(-DAY), w, cx)
            }))
            .on_action(
                cx.listener(|v, _: &DraftDayLater, w, cx| v.adjust_draft(Adjust::Move(DAY), w, cx)),
            )
            .on_action(cx.listener(|v, _: &DraftDayShorter, w, cx| {
                v.adjust_draft(Adjust::Stretch(-DAY), w, cx)
            }))
            .on_action(cx.listener(|v, _: &DraftDayLonger, w, cx| {
                v.adjust_draft(Adjust::Stretch(DAY), w, cx)
            }))
            .on_action(
                cx.listener(|v, _: &DraftToggleAllDay, w, cx| {
                    v.adjust_draft(Adjust::AllDay, w, cx)
                }),
            )
            .on_action(cx.listener(|v, _: &CloseGoToDate, w, cx| v.close_go_to(true, w, cx)))
            .on_action(cx.listener(|v, _: &MoveLeft, _, cx| v.move_horizontally(false, cx)))
            .on_action(cx.listener(|v, _: &MoveRight, _, cx| v.move_horizontally(true, cx)))
            .on_action(cx.listener(|v, _: &MoveUp, _, cx| v.move_vertically(false, cx)))
            .on_action(cx.listener(|v, _: &MoveDown, _, cx| v.move_vertically(true, cx)))
            .on_action(
                cx.listener(|v, _: &SelectPreviousCalendar, _, cx| v.select_calendar(false, cx)),
            )
            .on_action(cx.listener(|v, _: &SelectNextCalendar, _, cx| v.select_calendar(true, cx)))
            .on_action(cx.listener(|v, _: &ToggleCalendar, _, cx| {
                if let Some(key) = v.selected_row_key() {
                    v.toggle_calendar_shown(key, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &NextCalendarColor, _, cx| v.step_color(true, cx)))
            .on_action(cx.listener(|v, _: &PreviousCalendarColor, _, cx| v.step_color(false, cx)))
            .on_action(cx.listener(|v, _: &ResetCalendarColor, _, cx| {
                if let Some(key) = v.selected_row_key() {
                    v.set_calendar_color(key, None, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &MakeDefaultCalendar, _, cx| {
                // Only a calendar that takes new events can be the default.
                let writable = v
                    .selected_row_key()
                    .and_then(|k| v.snapshot.rows.iter().find(|r| r.key == k))
                    .filter(|r| r.can_write)
                    .map(|r| r.key);
                if let Some(key) = writable {
                    v.change_calendar(CalendarChange::Default(key), cx);
                }
            }))
            .on_action(cx.listener(|v, _: &CalendarMenu, w, cx| {
                if let Some(key) = v.selected_row_key() {
                    let at = v.calendar_rows.get(&key).copied();
                    let at = at.unwrap_or_else(|| point(px(40.0), px(200.0)));
                    v.open_calendar_menu(key, at, w, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &CalendarColors, _, cx| {
                if let Some(key) = v.selected_row_key() {
                    v.toggle_palette(key, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &CalendarSettings, w, cx| {
                if let Some(key) = v.selected_row_key() {
                    v.open_calendar_settings(key, w, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &MoveCalendarUp, _, cx| v.move_calendar(true, cx)))
            .on_action(cx.listener(|v, _: &MoveCalendarDown, _, cx| v.move_calendar(false, cx)))
            .on_action(cx.listener(|v, _: &RemoveCalendar, _, cx| {
                if let Some(key) = v.selected_row_key() {
                    v.unpin_calendar(key, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(p.background)
            .text_color(p.foreground)
            .text_size(px(style::TEXT_PX))
            .child(self.toolbar(cx))
            .children(super::zones::zone_offer(self, cx))
            .children(super::update::bar(self, cx))
            .children(super::away::offer_bar(self, cx))
            .child(
                div().flex().flex_1().min_h_0().children(sidebar).child(
                    div()
                        .key_context(GRID_CONTEXT)
                        .track_focus(&self.focus)
                        // A press in the views takes the keyboard back from
                        // the calendar list, or from nowhere, before an
                        // event or the grid handles (and stops) it; a field
                        // or the panel keeps it.
                        .capture_any_mouse_down(cx.listener(|v, _, window, cx| {
                            let lost = window.focused(cx).is_none_or(|f| f == v.list_focus);
                            if lost {
                                window.focus(&v.focus, cx);
                            }
                        }))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(body),
                ),
            )
            .children(go_to)
            .children(accounts)
            .children(zones)
            .children(picker)
            .children(event_panel)
            .children(side)
            .children(draft)
            .children(menu)
            .children(search)
            .children(quick_add)
            .children(settings)
            .children(about)
            .children(away)
            .children(inbox)
            .children(commands_menu)
            // The question is over everything: it has the keyboard.
            .children(ask)
            .child(super::wheel::listener(&cx.entity()))
    }
}
