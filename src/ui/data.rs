//! The views' data: read from the store off the UI thread, kept fresh by
//! the poller.
//!
//! The app opens two store connections at start: the poller's, which it
//! hands over, and the views' [`Library`], which is only ever locked on the
//! background executor. Both are opened there too, since opening reads
//! and migrates the database file.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_channel::Sender;
use chronos::auth::{ClientKind, OAuthClient};
use chronos::google::{GoogleCalendar, HttpTransport, OAuthCredentials};
use chronos::secrets::TokenStore;
use chronos::store::{self, CalendarKey, Store};
use chronos::sync::poller;
use chronos::view::color::Rgb;
use chronos::view::density::{self, Density};
use chronos::view::occurrence::{Occurrences, occurrences, shown_calendars};
use chronos::view::period::start_of_day;
use jiff::civil::Date;
use jiff::tz::TimeZone;

pub type Command = poller::Command<HttpTransport, OAuthCredentials>;
pub type Poller = poller::Poller<HttpTransport, OAuthCredentials>;

/// How a calendar is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarStyle {
    pub account: String,
    pub name: String,
    pub color: Option<Rgb>,
    pub text_color: Option<Rgb>,
}

/// What the views show for a range of days.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub calendars: HashMap<CalendarKey, CalendarStyle>,
    pub occurrences: Occurrences,
}

/// The views' store connection.
#[derive(Clone)]
pub struct Library {
    store: Arc<Mutex<Store>>,
    /// The preferences to store next. A save takes it under the store's
    /// lock, so saves land in order and the last change wins.
    wanted: Arc<Mutex<Option<Density>>>,
}

/// What [`open`] found.
pub struct Opened {
    pub library: Library,
    /// The stored view preferences.
    pub density: Density,
    pub poller_store: Store,
    pub accounts: Vec<String>,
}

/// Opens the store twice (views, poller) and lists its accounts. Blocking:
/// call on the background executor.
pub fn open() -> Result<Opened, store::Error> {
    let path = Store::default_path()?;
    let views = Store::open(&path)?;
    let poller_store = Store::open(&path)?;
    let accounts = views.accounts()?;
    let density = Density::load(
        views.setting(density::KEY_HOURS)?.as_deref(),
        views.setting(density::KEY_LANE)?.as_deref(),
    );
    Ok(Opened {
        density,
        library: Library {
            store: Arc::new(Mutex::new(views)),
            wanted: Arc::new(Mutex::new(None)),
        },
        poller_store,
        accounts,
    })
}

impl Library {
    /// Everything the views show from `first` to `end` (exclusive), in
    /// `zone`, for the calendars Google's grid shows (`selected`).
    /// Blocking: call on the background executor.
    pub fn load(&self, first: Date, end: Date, zone: &TimeZone) -> Result<Snapshot, LoadError> {
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        // One snapshot: a page the poller commits halfway through cannot
        // show an instance twice or not at all.
        Ok(store.read_snapshot(|store| {
            let stored = store.calendars()?;
            let shown = shown_calendars(&stored);
            let mut calendars = HashMap::new();
            for c in stored {
                calendars.insert(
                    c.key,
                    CalendarStyle {
                        account: c.account.clone(),
                        name: c.entry.display_name().to_owned(),
                        color: c.entry.background_color.as_deref().and_then(Rgb::parse),
                        text_color: c.entry.foreground_color.as_deref().and_then(Rgb::parse),
                    },
                );
            }
            let occurrences = occurrences(
                store,
                &shown,
                start_of_day(first, zone),
                start_of_day(end, zone),
                zone,
            )?;
            Ok(Snapshot {
                calendars,
                occurrences,
            })
        })?)
    }
}

impl Library {
    /// Marks `density` to be stored by the next [`Library::save_wanted`].
    /// Cheap: never waits on the store.
    pub fn want_density(&self, density: Density) {
        if let Ok(mut wanted) = self.wanted.lock() {
            *wanted = Some(density);
        }
    }

    /// Stores the preferences last marked, if any. Blocking: call on the
    /// background executor.
    pub fn save_wanted(&self) -> Result<(), LoadError> {
        let mut store = self.store.lock().map_err(|_| LoadError::Poisoned)?;
        let wanted = self.wanted.lock().map_err(|_| LoadError::Poisoned)?.take();
        let Some(density) = wanted else {
            return Ok(());
        };
        let (hours, lane) = density.to_settings();
        store.set_settings(&[(density::KEY_HOURS, &hours), (density::KEY_LANE, lane)])?;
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

/// Reads each account's refresh token from the keyring and hands the
/// account to the poller. Returns a line per account that could not be
/// added (no token, keyring error, no OAuth client in this build); never
/// a token.
pub async fn add_accounts(accounts: Vec<String>, commands: Sender<Command>) -> Vec<String> {
    let mut problems = Vec::new();
    let keyring = match TokenStore::connect().await {
        Ok(k) => k,
        Err(e) => return vec![format!("keyring unavailable: {e}")],
    };
    for email in accounts {
        let refresh = match keyring.load(&email).await {
            Ok(Some(t)) => t,
            Ok(None) => {
                problems.push(format!("{email}: not signed in on this machine"));
                continue;
            }
            Err(e) => {
                problems.push(format!("{email}: {e}"));
                continue;
            }
        };
        let client = match OAuthClient::built_in(ClientKind::for_account(&email)) {
            Ok(c) => c,
            Err(e) => {
                problems.push(format!("{email}: {e}"));
                continue;
            }
        };
        let api = GoogleCalendar::connect(client, refresh);
        if commands
            .send(Command::AddAccount { email, api })
            .await
            .is_err()
        {
            break;
        }
    }
    problems
}
