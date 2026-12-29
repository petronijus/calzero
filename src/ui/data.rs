//! The views' data: read from the store off the UI thread, kept fresh by
//! the poller.
//!
//! The app opens two store connections at start: the poller's, which it
//! hands over, and the views' [`Library`], which is only ever locked on the
//! background executor. Both are opened there too, since opening reads
//! and migrates the database file.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use calzero::account::{self, Keyring, SignedIn};
use calzero::auth::{AccountClient, ClientKind, OAuthClient};
use calzero::clients::Clients;
use calzero::google::{GoogleCalendar, HttpTransport, OAuthCredentials};
use calzero::ms;
use calzero::secrets::{RefreshToken, TokenStore};
use calzero::store::{self, CalendarKey, Store};
use calzero::sync::poller;
use calzero::view::calls::{Calls, CustomLink, KEY_CALLS};
use calzero::view::color::Rgb;
use calzero::view::occurrence::{Occurrences, away_ahead, is_shown, occurrences, shown_calendars};
use calzero::view::period::start_of_day;
use calzero::view::prefs::{KEY_MS_ACCOUNT, Prefs};
use calzero::view::zones::{KEY_ZONES, Zones};
use futures_lite::FutureExt;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

pub type Command = poller::Command<HttpTransport, OAuthCredentials>;
pub type Poller = poller::Poller<HttpTransport, OAuthCredentials>;

/// The stored row of `id`, when it is of `master` (none: a single event's).
fn own_row(
    store: &Store,
    cal: CalendarKey,
    id: &str,
    master: Option<&str>,
) -> Result<Option<serde_json::Value>, store::Error> {
    Ok(store.raw_event(cal, id)?.filter(|raw| {
        master.is_none_or(|m| {
            raw["status"] != "cancelled"
                && raw["recurringEventId"].as_str().is_none_or(|of| of == m)
        })
    }))
}

/// The event `id` as stored; one its series `master` generates (no row of
/// its own) as its series.
fn own_or_series(
    store: &Store,
    cal: CalendarKey,
    id: &str,
    master: Option<&str>,
) -> Result<Option<serde_json::Value>, store::Error> {
    match (own_row(store, cal, id, master)?, master) {
        (None, Some(master)) => store.raw_event(cal, master),
        (own, _) => Ok(own),
    }
}

/// What [`Library::load`] reads.
fn read_days(
    store: &Store,
    first: Date,
    end: Date,
    zone: &TimeZone,
    show_declined: bool,
) -> Result<Snapshot, store::Error> {
    let stored = store.calendars()?;
    let shown = shown_calendars(&stored);
    let mut calendars = HashMap::new();
    let mut rows = Vec::with_capacity(stored.len());
    for c in &stored {
        let color = c
            .prefs
            .color
            .as_deref()
            .or(c.entry.background_color.as_deref())
            .and_then(Rgb::parse);
        calendars.insert(c.key, CalendarStyle { color });
        rows.push(CalendarRow {
            key: c.key,
            account: c.account.clone(),
            name: c.entry.display_name().to_owned(),
            color,
            color_override: c.prefs.color.clone(),
            shown: is_shown(c),
            is_default: c.prefs.is_default,
            can_write: c.entry.access_role.can_write(),
            calendar_id: c.entry.id.clone(),
            is_primary: c.entry.primary,
            time_zone: c.entry.time_zone.clone(),
            allows_meet: c.entry.allows_meet(),
            can_unpin: !c.entry.primary
                && c.entry.access_role != calzero::calendar::AccessRole::Owner,
            etag: c.entry.etag.clone(),
            person: c
                .entry
                .person()
                .filter(|_| !c.entry.primary)
                .map(str::to_ascii_lowercase),
            default_reminders: c
                .entry
                .raw
                .get("defaultReminders")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        });
    }
    let mut occurrences = occurrences(
        store,
        &shown,
        start_of_day(first, zone),
        start_of_day(end, zone),
        zone,
    )?;
    if !show_declined {
        occurrences.items.retain(|o| !o.declined);
    }
    Ok(Snapshot {
        calendars,
        rows,
        occurrences,
    })
}

/// What a time away meets ([`Library::away_meets`]).
#[derive(Default)]
pub struct AwayMeets {
    pub list: Vec<(
        calzero::view::occurrence::Occurrence,
        calzero::view::away::Meets,
    )>,
    /// A series could not be read: the list may lack its meetings.
    pub incomplete: bool,
}

/// How a calendar is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarStyle {
    /// Its colour in calzero: the user's choice, else Google's.
    pub color: Option<Rgb>,
}

/// One row of the sidebar's calendar list.
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarRow {
    pub key: CalendarKey,
    pub account: String,
    pub name: String,
    pub color: Option<Rgb>,
    /// The colour the user chose, `None` when it is Google's.
    pub color_override: Option<String>,
    pub shown: bool,
    pub is_default: bool,
    /// The account may add events to it (it can be the default).
    pub can_write: bool,
    /// Google's id of the calendar, for writes.
    pub calendar_id: String,
    pub is_primary: bool,
    /// The calendar's own zone, for an event that has none.
    pub time_zone: Option<String>,
    /// Its events may have a Google Meet call.
    pub allows_meet: bool,
    /// Someone else's calendar the account subscribed to: it can be taken
    /// out of the list again (the account's own calendars cannot).
    pub can_unpin: bool,
    /// The list entry's version, sent with the removal.
    pub etag: Option<String>,
    /// Whose calendar it is, for their portrait: someone else's personal
    /// calendar (`CalendarEntry::person`), lower case.
    pub person: Option<String>,
    /// The reminders its events get by default (`defaultReminders`).
    pub default_reminders: serde_json::Value,
}

/// A popup reminder of an event.
#[derive(Debug, Clone)]
pub struct Reminder {
    pub occurrence: calzero::view::occurrence::Occurrence,
    /// When it pops up.
    pub at: jiff::Timestamp,
    pub start: jiff::Timestamp,
    pub join: Option<String>,
    /// The upcoming-meeting alert, not an ordinary reminder.
    pub meeting: bool,
}

/// What the views show for a range of days.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub calendars: HashMap<CalendarKey, CalendarStyle>,
    /// Every calendar, in the list's order (by account).
    pub rows: Vec<CalendarRow>,
    pub occurrences: Occurrences,
}

impl Snapshot {
    /// Shows `change` in the calendar list at once, before it is stored
    /// (the reload after the save brings the events and the stored truth).
    pub fn apply(&mut self, change: &CalendarChange) {
        match change {
            CalendarChange::Shown(cal, shown) => {
                for row in self.rows.iter_mut().filter(|r| r.key == *cal) {
                    row.shown = *shown;
                }
            }
            CalendarChange::Color(cal, color) => {
                for row in self.rows.iter_mut().filter(|r| r.key == *cal) {
                    row.color_override = color.clone();
                    if let Some(rgb) = color.as_deref().and_then(Rgb::parse) {
                        row.color = Some(rgb);
                    }
                }
            }
            CalendarChange::Default(cal) => {
                for row in &mut self.rows {
                    row.is_default = row.key == *cal;
                }
            }
            CalendarChange::Order(order) => {
                self.rows
                    .sort_by_key(|r| order.iter().position(|k| *k == r.key).unwrap_or(usize::MAX));
            }
        }
    }
}

/// A change to a calendar the user made in the sidebar; local to calzero,
/// never sent to Google.
#[derive(Debug, Clone, PartialEq)]
pub enum CalendarChange {
    Shown(CalendarKey, bool),
    Color(CalendarKey, Option<String>),
    Default(CalendarKey),
    /// The whole list's new order.
    Order(Vec<CalendarKey>),
}

/// The views' store connection.
#[derive(Clone)]
pub struct Library {
    store: Arc<Mutex<Store>>,
    /// The preferences to store next. A save takes it under the store's
    /// lock, so saves land in order and the last change wins.
    wanted: Arc<Mutex<Option<Prefs>>>,
    /// The time zone list to store next, like `wanted`.
    wanted_zones: Arc<Mutex<Option<Zones>>>,
    /// The call links and defaults to store next, like `wanted`.
    wanted_calls: Arc<Mutex<Option<Calls>>>,
    /// The out of office's texts to store next, like `wanted`.
    wanted_emoji: Arc<Mutex<Option<calzero::view::emoji::Recent>>>,
    wanted_away: Arc<Mutex<Option<calzero::view::away::Texts>>>,
    /// The browser links open in to store next (`Some(None)`: the
    /// system's default), like `wanted`.
    wanted_browser: Arc<Mutex<Option<Option<String>>>>,
    /// Calendar changes to store, oldest first. Each save drains it under
    /// the store's lock, so quick changes land in the order they were made.
    changes: Arc<Mutex<VecDeque<CalendarChange>>>,
}

/// What [`open`] found.
pub struct Opened {
    pub library: Library,
    /// The stored view preferences.
    pub prefs: Prefs,
    /// The stored time zone columns.
    pub zones: Zones,
    /// The user's call links and the calls accounts and calendars prefer.
    pub calls: Calls,
    /// What an out of office starts with.
    pub away_texts: calzero::view::away::Texts,
    /// The emoji used last.
    pub emoji: calzero::view::emoji::Recent,
    /// The browser links open in (a desktop file id), if one is chosen.
    pub browser: Option<String>,
    /// The browsers installed.
    pub browsers: Vec<calzero::browsers::Browser>,
    pub poller_store: Store,
    pub accounts: Vec<String>,
    /// The client each account last signed in with, where known.
    pub account_clients: HashMap<String, AccountClient>,
    /// The connected Microsoft account (Teams conferencing), if any.
    pub microsoft: Option<String>,
}

/// A demo run (`CALZERO_DEMO=1`, for screenshots; `just demo`): the views
/// draw the store, its accounts are never handed to the poller, so nothing
/// reaches Google, the keyring or the desktop. `examples/demo_store.rs`
/// fills such a store with fictional data.
pub fn demo() -> bool {
    std::env::var_os("CALZERO_DEMO").is_some_and(|v| !v.is_empty() && v != "0")
}

/// Opens the store twice (views, poller) and lists its accounts. Blocking:
/// call on the background executor.
pub fn open() -> Result<Opened, store::Error> {
    let path = Store::default_path()?;
    let views = Store::open(&path)?;
    let poller_store = Store::open(&path)?;
    let accounts = views.accounts()?;
    let account_clients = views.account_clients()?;
    // A setting that cannot be read is the default, like one never stored.
    let prefs = Prefs::load(|key| views.setting(key).ok().flatten());
    let zones = Zones::load(views.setting(KEY_ZONES).ok().flatten().as_deref());
    let microsoft = views
        .setting(KEY_MS_ACCOUNT)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty());
    let calls = Calls::load(views.setting(KEY_CALLS).ok().flatten().as_deref());
    let away_texts = calzero::view::away::Texts::load(
        views
            .setting(calzero::view::away::KEY_TEXTS)
            .ok()
            .flatten()
            .as_deref(),
    );
    let browser = views
        .setting(calzero::browsers::KEY_BROWSER)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty());
    let emoji = calzero::view::emoji::Recent::load(
        views
            .setting(calzero::view::emoji::KEY_RECENT)
            .ok()
            .flatten()
            .as_deref(),
    );
    Ok(Opened {
        away_texts,
        emoji,
        browser,
        browsers: calzero::browsers::installed(),
        prefs,
        zones,
        calls,
        library: Library {
            store: Arc::new(Mutex::new(views)),
            wanted: Arc::new(Mutex::new(None)),
            wanted_zones: Arc::default(),
            wanted_calls: Arc::default(),
            wanted_emoji: Arc::default(),
            wanted_away: Arc::default(),
            wanted_browser: Arc::default(),
            changes: Arc::default(),
        },
        poller_store,
        accounts,
        account_clients,
        microsoft,
    })
}

/// Gives back the room deleted events left in the store. Blocking.
pub fn compact() -> Result<bool, store::Error> {
    Store::compact(&Store::default_path()?)
}

/// The store for reading only, from a process beside the app (the bar's
/// `calzero --next`): no migration, no second connection.
pub fn open_read_only() -> Result<(Library, Prefs, Zones), store::Error> {
    let store = Store::open_read_only(&Store::default_path()?)?;
    let prefs = Prefs::load(|key| store.setting(key).ok().flatten());
    let zones = Zones::load(store.setting(KEY_ZONES).ok().flatten().as_deref());
    Ok((Library::from_store(store), prefs, zones))
}

impl Library {
    /// A library over an open store (the UI tests, a read-only one).
    pub fn from_store(store: Store) -> Self {
        Self {
            store: Arc::new(Mutex::new(store)),
            wanted: Arc::new(Mutex::new(None)),
            wanted_zones: Arc::default(),
            wanted_calls: Arc::default(),
            wanted_emoji: Arc::default(),
            wanted_away: Arc::default(),
            wanted_browser: Arc::default(),
            changes: Arc::default(),
        }
    }

    /// Runs `f` on the store, for the UI tests' checks.
    #[cfg(test)]
    pub fn with_store<R>(&self, f: impl FnOnce(&Store) -> R) -> R {
        let store = self.store.lock().unwrap_or_else(|e| e.into_inner());
        f(&store)
    }

    /// Makes every read fail, or work again, for the UI tests.
    #[cfg(test)]
    pub fn set_broken(&self, broken: bool) {
        if broken {
            let store = self.store.clone();
            let panicked = std::thread::spawn(move || {
                let _held = store.lock();
                std::panic::resume_unwind(Box::new(()));
            });
            let _ = panicked.join();
        } else {
            self.store.clear_poison();
        }
    }

    /// Runs `f` on the store with write access, for the UI tests' setup.
    #[cfg(test)]
    pub fn with_store_mut<R>(&self, f: impl FnOnce(&mut Store) -> R) -> R {
        let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut store)
    }

    /// Everything the views show from `first` to `end` (exclusive), in
    /// `zone`: the shown calendars' occurrences, declined ones only when
    /// `show_declined`. Blocking: call on the background executor.
    pub fn load(
        &self,
        first: Date,
        end: Date,
        zone: &TimeZone,
        show_declined: bool,
    ) -> Result<Snapshot, LoadError> {
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        // One snapshot: a page the poller commits halfway through cannot
        // show an instance twice or not at all.
        Ok(store.read_snapshot(|store| read_days(store, first, end, zone, show_declined))?)
    }

    /// The out of offices on the accounts' own calendars not over by `now`,
    /// soonest first. Blocking: call on the background executor.
    pub fn away_ahead(
        &self,
        zone: &TimeZone,
        now: Timestamp,
    ) -> Result<Vec<calzero::view::occurrence::Occurrence>, LoadError> {
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        Ok(store.read_snapshot(|store| {
            let mut out = Vec::new();
            for c in store.calendars()? {
                if !c.entry.primary || !c.entry.access_role.can_write() {
                    continue;
                }
                out.extend(away_ahead(store, c.key, now)?);
            }
            out.sort_by_key(|o| o.start(zone));
            Ok(out)
        })?)
    }

    /// What on `cal` in `days` matters to a time away there and is not over
    /// by `now`, soonest first; and whether a series could not be read.
    /// Blocking: call on the background executor.
    pub fn away_meets(
        &self,
        cal: CalendarKey,
        days: calzero::view::away::Days,
        zone: &TimeZone,
        now: Timestamp,
    ) -> Result<AwayMeets, LoadError> {
        use calzero::view::away::{self, Meets};
        let mut out = AwayMeets::default();
        let Some((start, end)) = days.span(zone) else {
            return Ok(out);
        };
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        Ok(store.read_snapshot(|store| {
            let found = occurrences(store, &[cal], start.timestamp(), end.timestamp(), zone)?;
            out.incomplete = !found.unexpanded.is_empty();
            // A series' instances share their master: read once.
            let mut masters: HashMap<String, Meets> = HashMap::new();
            for o in found.items {
                if away::is_over(&o, now, zone) || o.unexpanded_series {
                    continue;
                }
                let what = |raw: Option<serde_json::Value>| {
                    raw.as_ref().map_or(Meets::Nothing, away::meets)
                };
                let own = own_row(store, cal, &o.id, o.master_id.as_deref())?;
                let meets = match (own, &o.master_id) {
                    (None, Some(master)) => match masters.get(master) {
                        Some(meets) => *meets,
                        None => {
                            let meets = what(store.raw_event(cal, master)?);
                            masters.insert(master.clone(), meets);
                            meets
                        }
                    },
                    (own, _) => what(own),
                };
                if meets != Meets::Nothing {
                    out.list.push((o, meets));
                }
            }
            Ok(out)
        })?)
    }

    /// The reminders of the shown calendars' events starting within the
    /// next `hours` (an all-day one at the start of its day): each popup
    /// reminder's moment, and a minute before a meeting with a call, with
    /// what the notification says and the call to join (one of the user's
    /// own `links` too). Blocking: call on the background executor.
    pub fn reminders(
        &self,
        now: jiff::Timestamp,
        hours: i64,
        zone: &TimeZone,
        alerts: calzero::upcoming::Alerts,
        links: &[CustomLink],
    ) -> Result<Vec<Reminder>, LoadError> {
        let today = now.to_zoned(zone.clone()).date();
        let days = jiff::Span::new().days(hours / 24 + 2);
        let Ok(end) = today.checked_add(days) else {
            return Ok(Vec::new());
        };
        let until = now
            .checked_add(jiff::Span::new().hours(hours))
            .unwrap_or(now);
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        Ok(store.read_snapshot(|store| {
            let days = read_days(store, today, end, zone, false)?;
            let defaults: HashMap<CalendarKey, &serde_json::Value> = days
                .rows
                .iter()
                .map(|r| (r.key, &r.default_reminders))
                .collect();
            let mut out = Vec::new();
            for o in &days.occurrences.items {
                // An all-day event starts at the start of its day here.
                let start = o.start(zone);
                if o.declined || start <= now || start > until {
                    continue;
                }
                let raw = match own_or_series(store, o.cal, &o.id, o.master_id.as_deref()) {
                    Ok(Some(raw)) => raw,
                    Ok(None) => continue,
                    // The other events' reminders still come.
                    Err(e) if e.is_unreadable_value() => continue,
                    Err(e) => return Err(e),
                };
                let defaults = defaults.get(&o.cal).copied();
                let defaults = defaults.unwrap_or(&serde_json::Value::Null);
                let join = calzero::view::panel::Details::with_links(&raw, links).join;
                let timed_call =
                    join.is_some() && matches!(o.time, calzero::event::EventTime::Timed { .. });
                for (at, pops) in calzero::upcoming::plan(&raw, defaults, start, timed_call, alerts)
                {
                    out.push(Reminder {
                        occurrence: o.clone(),
                        at,
                        start,
                        join: join.clone(),
                        meeting: pops == calzero::upcoming::Pops::Meeting,
                    });
                }
            }
            Ok(out)
        })?)
    }

    /// The people the stored events had as guests (the guest field's
    /// first suggestions). Blocking: call on the background executor.
    pub fn people_met(&self, limit: usize) -> Vec<calzero::people::Found> {
        let store = self
            .store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.people_met(limit).unwrap_or_default()
    }

    /// The JSON Google sent for an event, for a duplicate. Blocking: call
    /// on the background executor.
    pub fn raw_event(
        &self,
        cal: CalendarKey,
        id: &str,
    ) -> Result<Option<serde_json::Value>, LoadError> {
        let store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        Ok(store.raw_event(cal, id)?)
    }

    /// The event `id` as stored; one its series `master` generates (no row of
    /// its own) as its series. A row left by the other part of a series cut
    /// in two is not its own. Blocking.
    pub fn raw_of(
        &self,
        cal: CalendarKey,
        id: &str,
        master: Option<&str>,
    ) -> Option<serde_json::Value> {
        let store = self.store.lock().ok()?;
        own_or_series(&store, cal, id, master).ok().flatten()
    }

    /// A series' master as Google sent it, and its instances that were
    /// deleted or changed on their own. Blocking: call on the background
    /// executor.
    pub fn series_master(
        &self,
        cal: CalendarKey,
        master_id: &str,
    ) -> Result<Option<calzero::view::edit::SeriesParts>, LoadError> {
        let store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        let Some(master) = store.raw_event(cal, master_id)? else {
            return Ok(None);
        };
        let ex = store.series_exceptions(cal, master_id)?;
        let mut changed = Vec::new();
        for e in &ex.changed {
            if let (Some(at), Some(raw)) = (e.original_start, store.raw_event(cal, &e.id)?) {
                changed.push((at, raw));
            }
        }
        let cancelled = ex
            .cancelled
            .iter()
            .chain(&ex.unreadable)
            .filter_map(|t| t.original_start)
            .collect();
        Ok(Some(calzero::view::edit::SeriesParts {
            master,
            cancelled,
            changed,
        }))
    }

    /// Queues a change from the sidebar for [`Library::save_changes`].
    /// Cheap: never waits on the store.
    pub fn queue_change(&self, change: CalendarChange) {
        if let Ok(mut changes) = self.changes.lock() {
            changes.push_back(change);
        }
    }

    /// Stores the queued changes in order. Blocking: call on the
    /// background executor. Stops at the first that fails; the ones after
    /// it are dropped, since they were made on top of it.
    pub fn save_changes(&self) -> Result<(), LoadError> {
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        let queued: Vec<CalendarChange> = self
            .changes
            .lock()
            .map_err(|_| LoadError::Poisoned)?
            .drain(..)
            .collect();
        for change in queued {
            match change {
                CalendarChange::Shown(cal, shown) => store.set_calendar_shown(cal, Some(shown))?,
                CalendarChange::Color(cal, color) => {
                    store.set_calendar_color(cal, color.as_deref())?
                }
                CalendarChange::Default(cal) => store.set_default_calendar(cal)?,
                CalendarChange::Order(order) => store.set_calendar_order(&order)?,
            }
        }
        Ok(())
    }

    /// Marks `prefs` to be stored by the next [`Library::save_wanted`].
    /// Cheap: never waits on the store.
    pub fn want_prefs(&self, prefs: Prefs) {
        if let Ok(mut wanted) = self.wanted.lock() {
            *wanted = Some(prefs);
        }
    }

    /// Marks the time zone list to be stored by the next
    /// [`Library::save_wanted`]. Cheap: never waits on the store.
    pub fn want_zones(&self, zones: Zones) {
        if let Ok(mut wanted) = self.wanted_zones.lock() {
            *wanted = Some(zones);
        }
    }

    /// Marks the call links and defaults, as [`Library::want_zones`].
    pub fn want_calls(&self, calls: Calls) {
        if let Ok(mut wanted) = self.wanted_calls.lock() {
            *wanted = Some(calls);
        }
    }

    /// Marks the out of office's texts, as [`Library::want_zones`].
    pub fn want_away_texts(&self, texts: calzero::view::away::Texts) {
        if let Ok(mut wanted) = self.wanted_away.lock() {
            *wanted = Some(texts);
        }
    }

    /// Marks the emoji used last, as [`Library::want_zones`].
    pub fn want_emoji(&self, recent: calzero::view::emoji::Recent) {
        if let Ok(mut wanted) = self.wanted_emoji.lock() {
            *wanted = Some(recent);
        }
    }

    /// Marks the browser links open in, as [`Library::want_zones`].
    pub fn want_browser(&self, browser: Option<String>) {
        if let Ok(mut wanted) = self.wanted_browser.lock() {
            *wanted = Some(browser);
        }
    }

    /// The browser links open in, as stored. Blocking.
    pub fn browser(&self) -> Option<String> {
        self.store
            .lock()
            .ok()
            .and_then(|s| s.setting(calzero::browsers::KEY_BROWSER).ok().flatten())
            .filter(|s| !s.is_empty())
    }

    /// The user's own call links as stored. Blocking.
    pub fn call_links(&self) -> Vec<CustomLink> {
        let setting = self
            .store
            .lock()
            .ok()
            .and_then(|s| s.setting(KEY_CALLS).ok().flatten());
        Calls::load(setting.as_deref()).links
    }

    /// Stores the preferences and time zones last marked, if any, all at
    /// once. Blocking: call on the background executor.
    pub fn save_wanted(&self) -> Result<(), LoadError> {
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        let prefs = self.wanted.lock().map_err(|_| LoadError::Poisoned)?.take();
        let zones = self
            .wanted_zones
            .lock()
            .map_err(|_| LoadError::Poisoned)?
            .take();
        let mut settings: Vec<(&str, String)> = prefs.map(|p| p.to_settings()).unwrap_or_default();
        if let Some(zones) = zones {
            settings.push((KEY_ZONES, zones.to_setting()));
        }
        let calls = self
            .wanted_calls
            .lock()
            .map_err(|_| LoadError::Poisoned)?
            .take();
        if let Some(calls) = calls {
            settings.push((KEY_CALLS, calls.to_setting()));
        }
        let away = self
            .wanted_away
            .lock()
            .map_err(|_| LoadError::Poisoned)?
            .take();
        if let Some(texts) = away {
            settings.push((calzero::view::away::KEY_TEXTS, texts.to_setting()));
        }
        let emoji = self
            .wanted_emoji
            .lock()
            .map_err(|_| LoadError::Poisoned)?
            .take();
        if let Some(recent) = emoji {
            settings.push((calzero::view::emoji::KEY_RECENT, recent.to_setting()));
        }
        let browser = self
            .wanted_browser
            .lock()
            .map_err(|_| LoadError::Poisoned)?
            .take();
        if let Some(browser) = browser {
            settings.push((calzero::browsers::KEY_BROWSER, browser.unwrap_or_default()));
        }
        if settings.is_empty() {
            return Ok(());
        }
        let pairs: Vec<(&str, &str)> = settings.iter().map(|(k, v)| (*k, v.as_str())).collect();
        store.set_settings(&pairs)?;
        Ok(())
    }

    /// Stores the connected Microsoft account's address (`Some`) or clears it
    /// (`None`), for Teams conferencing. Blocking: call on the background
    /// executor. The refresh token itself lives in the keyring.
    pub fn remember_microsoft(&self, account: Option<&str>) -> Result<(), LoadError> {
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        store.set_setting(KEY_MS_ACCOUNT, account.unwrap_or(""))?;
        Ok(())
    }
}

impl Library {
    /// The invitations the inbox no longer lists; `None` when the inbox
    /// has never stored any (its first reading). Blocking.
    pub fn inbox_seen(&self) -> Result<Option<calzero::view::inbox::Seen>, LoadError> {
        use calzero::view::inbox::Seen;
        let store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        Ok(store.setting(Seen::KEY)?.map(|s| Seen::from_setting(&s)))
    }

    /// Stores them. Blocking.
    pub fn save_inbox_seen(&self, seen: &calzero::view::inbox::Seen) -> Result<(), LoadError> {
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        store.set_setting(calzero::view::inbox::Seen::KEY, &seen.to_setting())?;
        Ok(())
    }

    /// The release the user said "Not now" to, if any. Blocking.
    pub fn update_dismissed(&self) -> Result<Option<calzero::update::Version>, LoadError> {
        let store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        Ok(store
            .setting(calzero::update::KEY_DISMISSED)?
            .and_then(|s| calzero::update::Version::parse(&s)))
    }

    /// Stores it. Blocking.
    pub fn save_update_dismissed(
        &self,
        version: calzero::update::Version,
    ) -> Result<(), LoadError> {
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        store.set_setting(calzero::update::KEY_DISMISSED, &version.to_string())?;
        Ok(())
    }
}

#[derive(Debug)]
pub enum LoadError {
    Store(store::Error),
    /// A load panicked while holding the connection.
    Poisoned,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Store(e) => e.fmt(f),
            LoadError::Poisoned => f.write_str("the store connection is unusable after a crash"),
        }
    }
}

impl From<store::Error> for LoadError {
    fn from(e: store::Error) -> Self {
        LoadError::Store(e)
    }
}

/// An account that could not be handed to the poller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unpolled {
    /// `None`: no account could be (the keyring is unavailable).
    pub account: Option<String>,
    pub why: Why,
    /// What went wrong, for the status line; never a token.
    pub problem: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// No token on this machine: the account signs in again.
    NoToken,
    /// The client that got its token is not there.
    NoClient,
    /// The keyring did not read. What the poller had before still belongs
    /// together; `again`, when asking once more by itself makes sense.
    Unread { again: bool },
}

/// An account handed to the poller, for its lookup workers too.
pub struct Added {
    pub email: String,
    pub client: OAuthClient,
    pub refresh: RefreshToken,
}

/// Reads the user's own OAuth clients (`calzero::clients`) and each
/// account's refresh token from the keyring and hands the account to the
/// poller, in place of what it had. Returns the accounts that could not be
/// added and the ones that were.
pub async fn add_accounts(
    accounts: Vec<String>,
    clients: HashMap<String, AccountClient>,
    commands: Sender<Command>,
) -> (Vec<Unpolled>, Vec<Added>) {
    let none = |again, problem| {
        let all = Unpolled {
            account: None,
            why: Why::Unread { again },
            problem,
        };
        (vec![all], Vec::new())
    };
    let keyring = match TokenStore::connect().await {
        Ok(k) => k,
        Err(e) => return none(e.may_pass(), format!("keyring unavailable: {e}")),
    };
    // Without them no account is connected: a token works only with the
    // client that got it, and asked with another it looks revoked.
    if let Err(e) = calzero::clients::load().await {
        let problem = format!("your own OAuth clients could not be read: {e}");
        return none(e.may_pass(), problem);
    }
    let mut unpolled = Vec::new();
    let mut added = Vec::new();
    for email in accounts {
        let connected = match keyring.load(&email).await {
            // With the client the token belongs to.
            Ok(Some(refresh)) => {
                let known = clients.get(&email).map(|c| c.kind);
                match OAuthClient::for_account(&email, known, &refresh) {
                    Ok(client) => Ok((client, refresh)),
                    Err(e) => Err((Why::NoClient, e.to_string())),
                }
            }
            Ok(None) => Err((Why::NoToken, "not signed in on this machine".into())),
            Err(e) => Err((
                Why::Unread {
                    again: e.may_pass(),
                },
                e.to_string(),
            )),
        };
        let (client, refresh) = match connected {
            Ok(both) => both,
            Err((why, problem)) => {
                unpolled.push(Unpolled {
                    problem: format!("{email}: {problem}"),
                    account: Some(email),
                    why,
                });
                continue;
            }
        };
        let api = GoogleCalendar::connect(client.clone(), refresh.clone());
        if commands
            .send(Command::AddAccount {
                email: email.clone(),
                api,
                client: None,
            })
            .await
            .is_err()
        {
            break;
        }
        added.push(Added {
            email,
            client,
            refresh,
        });
    }
    (unpolled, added)
}

/// A sign-in on its way: the page to open, and the wait for the browser.
pub struct PendingSignIn {
    pub url: String,
    pub finish: BoxFuture<Result<SignedIn, String>>,
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Signs accounts in and out. The app's is [`GoogleAccounts`]; the UI
/// tests put in their own, so nothing reaches Google or the keyring.
pub trait AccountOps {
    /// Starts a sign-in (see [`account::start`] and [`account::finish`]);
    /// the wait for the browser ends when `cancel`'s sender is dropped.
    fn start_sign_in(
        &self,
        kind: ClientKind,
        again: Option<String>,
        cancel: Receiver<()>,
    ) -> Result<PendingSignIn, String>;
    /// Forgets the account's token, revoking the access at Google first
    /// with `revoke` (see [`account::sign_out`]); its data is the
    /// poller's to delete.
    fn sign_out(&self, account: String, revoke: bool) -> BoxFuture<Result<(), String>>;
    /// Connects the accounts again, each with the client it has now (see
    /// [`add_accounts`]).
    fn connect(
        &self,
        accounts: Vec<String>,
        clients: HashMap<String, AccountClient>,
        commands: Sender<Command>,
    ) -> BoxFuture<(Vec<Unpolled>, Vec<Added>)>;
    /// Notes beside `account`'s token in the keyring which client got it,
    /// as `refresh` says.
    fn note_issuer(&self, account: String, refresh: RefreshToken) -> BoxFuture<Result<(), String>>;
    /// The user's own OAuth clients, as last read from the keyring.
    fn clients(&self) -> Arc<Clients>;
    /// Removes them from the keyring.
    fn forget_clients(&self) -> BoxFuture<Result<(), String>>;
    /// Whether a signed-in account gets lookup workers that ask Google
    /// about people (`false` in the UI tests: nothing reaches Google).
    fn looks_up(&self) -> bool;
}

/// Google's consent page, the keyring and Google's revoke endpoint.
pub struct GoogleAccounts;

impl AccountOps for GoogleAccounts {
    fn looks_up(&self) -> bool {
        true
    }

    fn connect(
        &self,
        accounts: Vec<String>,
        clients: HashMap<String, AccountClient>,
        commands: Sender<Command>,
    ) -> BoxFuture<(Vec<Unpolled>, Vec<Added>)> {
        Box::pin(add_accounts(accounts, clients, commands))
    }

    fn note_issuer(&self, account: String, refresh: RefreshToken) -> BoxFuture<Result<(), String>> {
        Box::pin(async move {
            let keyring = TokenStore::connect().await.map_err(|e| e.to_string())?;
            let noted = keyring.note_issuer(&account, &refresh).await;
            noted.map_err(|e| e.to_string())
        })
    }

    fn clients(&self) -> Arc<Clients> {
        calzero::clients::current()
    }

    fn forget_clients(&self) -> BoxFuture<Result<(), String>> {
        Box::pin(async { calzero::clients::forget().await.map_err(|e| e.to_string()) })
    }

    fn start_sign_in(
        &self,
        kind: ClientKind,
        again: Option<String>,
        cancel: Receiver<()>,
    ) -> Result<PendingSignIn, String> {
        let sign_in = account::start(kind, again.as_deref()).map_err(|e| e.to_string())?;
        Ok(PendingSignIn {
            url: sign_in.url().to_owned(),
            finish: Box::pin(async move {
                let keys = Keyring::connect().await.map_err(|e| e.to_string())?;
                // Ends when the sender is dropped.
                let cancelled = async move {
                    let _ = cancel.recv().await;
                };
                account::finish(sign_in, again.as_deref(), &keys, cancelled)
                    .await
                    .map_err(|e| e.to_string())
            }),
        })
    }

    fn sign_out(&self, account: String, revoke: bool) -> BoxFuture<Result<(), String>> {
        Box::pin(async move {
            let keys = Keyring::connect().await.map_err(|e| e.to_string())?;
            account::sign_out(&account, revoke, &keys)
                .await
                .map_err(|e| e.to_string())
        })
    }
}

/// How long a Microsoft connection waits for the browser to come back.
const MS_CONNECT_TIMEOUT: Duration = Duration::from_secs(300);

/// A Microsoft connection on its way: the page to open, and the wait for the
/// browser, ending in the connected account.
pub struct PendingConnect {
    pub url: String,
    pub finish: BoxFuture<Result<String, String>>,
}

/// Connecting a Microsoft account and creating Teams meetings with it. The
/// app's is [`MicrosoftConferencing`]; the UI tests put in their own, so
/// nothing reaches Microsoft or the keyring.
pub trait MsOps {
    /// Whether the user brought a Microsoft app at all; without one there
    /// is no Teams conferencing.
    fn configured(&self) -> bool;
    /// Starts connecting a Microsoft account (`again` re-selects one); the
    /// wait for the browser ends when `cancel`'s sender is dropped. The
    /// refresh token goes into the keyring; the connected address comes back.
    fn start_connect(
        &self,
        again: Option<String>,
        cancel: Receiver<()>,
    ) -> Result<PendingConnect, String>;
    /// Forgets the Microsoft refresh token for `account` (disconnecting it).
    fn disconnect(&self, account: String) -> BoxFuture<Result<(), String>>;
    /// Creates a Teams meeting titled `subject` from `start` to `end` with
    /// `account`, returning its join URL. Refreshes the token first.
    fn create_meeting(
        &self,
        account: String,
        subject: String,
        start: Timestamp,
        end: Timestamp,
    ) -> BoxFuture<Result<String, String>>;
}

/// The Microsoft identity platform, Microsoft Graph and the keyring.
pub struct MicrosoftConferencing;

impl MsOps for MicrosoftConferencing {
    fn configured(&self) -> bool {
        ms::auth::MsApp::current().is_ok()
    }

    fn start_connect(
        &self,
        again: Option<String>,
        cancel: Receiver<()>,
    ) -> Result<PendingConnect, String> {
        let app = ms::auth::MsApp::current().map_err(|e| e.to_string())?;
        let sign_in = ms::auth::SignIn::start(app, again.as_deref()).map_err(|e| e.to_string())?;
        let url = sign_in.url().to_owned();
        Ok(PendingConnect {
            url,
            finish: Box::pin(async move {
                let connect = async {
                    sign_in
                        .finish(MS_CONNECT_TIMEOUT)
                        .await
                        .map_err(|e| e.to_string())
                };
                // Ends when the dialog drops the sender.
                let cancelled = async {
                    let _ = cancel.recv().await;
                    Err::<ms::auth::Tokens, String>("the connection was cancelled".into())
                };
                let tokens = connect.or(cancelled).await?;
                let keys = TokenStore::connect().await.map_err(|e| e.to_string())?;
                keys.store_microsoft(&tokens.identity.username, &tokens.refresh)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(tokens.identity.username)
            }),
        })
    }

    fn disconnect(&self, account: String) -> BoxFuture<Result<(), String>> {
        Box::pin(async move {
            let keys = TokenStore::connect().await.map_err(|e| e.to_string())?;
            keys.delete_microsoft(&account)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn create_meeting(
        &self,
        account: String,
        subject: String,
        start: Timestamp,
        end: Timestamp,
    ) -> BoxFuture<Result<String, String>> {
        Box::pin(async move {
            let app = ms::auth::MsApp::current().map_err(|e| e.to_string())?;
            let keys = TokenStore::connect().await.map_err(|e| e.to_string())?;
            let refresh = keys
                .load_microsoft(&account)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "the Microsoft account is not connected any more".to_string())?;
            let (access, rotated) = ms::auth::refresh(&app, &refresh)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(rotated) = rotated {
                // Best effort: a lost rotation only costs a reconnect later.
                // Disconnected meanwhile, it stays forgotten.
                if let Ok(Some(_)) = keys.load_microsoft(&account).await {
                    let _ = keys.store_microsoft(&account, &rotated).await;
                }
            }
            let meeting = ms::graph::create_meeting(&access, &subject, start, end)
                .await
                .map_err(|e| e.to_string())?;
            Ok(meeting.join_url)
        })
    }
}
