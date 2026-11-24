//! People: suggestions for the guest field, other people's time on the
//! grid, and finding a time to meet.
//!
//! - **Suggestions.** Typing in a people field (the event panel's guests,
//!   Meet with, teammates) lists whom the text may mean: the stored
//!   events' guests at once, the accounts' contacts, other contacts and
//!   Workspace directory as they answer (`calzero::lookup`). `↑`/`↓`
//!   choose, `Enter` takes the chosen one (or the typed address), `Esc`
//!   closes the list.
//! - **Overlay.** `E F` lays the selected event's guests' busy times over
//!   the grid (Google `freeBusy`), one narrow lane per person; `Esc` on
//!   the grid hides it. Meet with and teammates use the same overlay.
//! - **Meet with** (`F`): people are picked on the right; their busy times
//!   are shown and the times when everyone (and the user) is free are
//!   suggested. `Enter` on a suggestion opens a new event there with them
//!   as guests and a Google Meet call; creating it asks whether to e-mail
//!   the invitations.
//! - **Teammates** (`P`): a dialog that pins someone's calendar to the
//!   calendar list (`pin.rs`), so it syncs and can be coloured, hidden and
//!   removed like the others. It needs a calendar the account may read;
//!   free/busy alone is Meet with's.
//!
//! All of it reads only; nothing here writes to Google until the user
//! creates the event.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_channel::Sender;
use calzero::auth::OAuthClient;
use calzero::google::GoogleCalendar;
use calzero::lookup::{self, Answer, Ask, Role};
use calzero::people::{self, Busy, Found, Slot, Source, Suggestions, Want};
use calzero::secrets::RefreshToken;
use calzero::view::create::DraftTime;
use calzero::view::selection::EventKey;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::{Timestamp, civil::Date};
use serde_json::Value;

use super::PEOPLE_FIELD_CONTEXT;
use super::calendar::CalendarView;
use super::panel::{PANEL_PX, chip};
use super::style::{self, Palette, palette};
use super::widgets;

/// Suggestions shown under a people field.
const SHOWN: usize = 8;
/// Stored guests read for suggestions; refreshed after this long.
const MET_LIMIT: usize = 2000;
const MET_FRESH: Duration = Duration::from_secs(120);
/// Days Meet with looks ahead.
const MEET_DAYS: i64 = 14;
/// The name of the user's own (hidden) lane in Meet with.
const OWN_LANE: &str = "you";
/// Suggested times shown.
const MEET_SLOTS: usize = 8;

/// Lane colours of the overlay, one per person in turn.
const LANE_HUES: [f32; 6] = [0.58, 0.08, 0.33, 0.83, 0.15, 0.48];

/// Which field a search is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFor {
    Guest,
    Side,
    /// The form of a new event.
    Draft,
}

/// The suggestions for one field.
pub struct PeopleSearch {
    pub to: SearchFor,
    pub id: u64,
    list: Suggestions,
    except: Vec<String>,
    pub shown: Vec<Found>,
    pub at: Option<usize>,
    /// The user chose with `↑`/`↓` (else `Enter` takes a typed address
    /// as it is).
    moved: bool,
}

/// Whose time the overlay shows, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayFor {
    /// `E F`: the guests of this event.
    Guests(EventKey),
    /// The side panel (Meet with or teammates).
    Side,
    /// A new event Meet with opened: shown until it is created or dropped.
    Draft,
}

/// One person's lane.
#[derive(Debug, Clone)]
pub struct Lane {
    pub email: String,
    pub label: String,
    /// Busy times (and titles, when their events could be read).
    pub spans: Vec<(Timestamp, Timestamp)>,
    pub titles: Vec<Option<String>>,
    /// Google would not tell (not shared, no such calendar).
    pub unknown: bool,
    pub loading: bool,
    /// Their events, not just free/busy, are asked for (teammates).
    pub events: bool,
    /// Counted for suggestions, not drawn (the user's own calendars).
    pub hidden: bool,
}

/// Other people's time over the grid.
pub struct Overlay {
    pub to: OverlayFor,
    pub account: String,
    pub lanes: Vec<Lane>,
    /// The days asked for, `end` exclusive.
    pub range: (Date, Date),
    /// The newest question for it.
    pub id: u64,
}

/// The side panel's job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideMode {
    MeetWith,
    Teammates,
}

/// The side panel: Meet with or teammates.
pub struct Side {
    pub mode: SideMode,
    pub input: Entity<InputState>,
    pub people: Vec<Found>,
    pub minutes: i64,
    pub slots: Vec<Slot>,
    pub at: usize,
    pub focus: FocusHandle,
    back: FocusHandle,
    /// Teammates: the calendar-list change sent and not answered yet.
    pub pinning: Option<u64>,
    /// Teammates: what the last attempt came to.
    pub message: Option<String>,
    _subscription: Subscription,
}

impl super::motion::Leave for Side {
    fn leave(&mut self) {
        self._subscription = Subscription::new(|| {});
    }
}

/// Who the guests of the events opened are: names and photos.
#[derive(Default)]
pub struct Faces {
    /// By address (lower case).
    pub known: HashMap<String, Face>,
    /// Addresses asked about already, by the account whose People sources
    /// were asked (each account once a session: a colleague is found in
    /// the work account's directory, not in the personal contacts).
    asked: std::collections::HashSet<(String, String)>,
    /// Addresses whose photo was looked for on the disk this session.
    read: std::collections::HashSet<String>,
    /// The questions asked, for their answers.
    ids: std::collections::HashSet<u64>,
}

/// One person's name and photo on disk, as far as known.
#[derive(Debug, Clone, Default)]
pub struct Face {
    pub name: Option<String>,
    pub photo: Option<std::path::PathBuf>,
}

/// Lookups and what they found.
pub struct People {
    workers: HashMap<String, Vec<(Role, Sender<Ask>)>>,
    tasks: HashMap<String, Vec<Task<()>>>,
    answers: Sender<Answer>,
    next_id: u64,
    met: Rc<Vec<Found>>,
    met_at: Option<Instant>,
    met_task: Option<Task<()>>,
    pub search: Option<PeopleSearch>,
    pub overlay: Option<Overlay>,
    pub side: Option<Side>,
    pub faces: Faces,
}

impl People {
    pub fn new(answers: Sender<Answer>) -> Self {
        Self {
            workers: HashMap::new(),
            tasks: HashMap::new(),
            answers,
            next_id: 0,
            met: Rc::default(),
            met_at: None,
            met_task: None,
            search: None,
            overlay: None,
            side: None,
            faces: Faces::default(),
        }
    }

    fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Sends `ask` to `account`'s workers of `role` (all accounts: `None`).
    fn send(&self, account: Option<&str>, role: impl Fn(Role) -> bool, ask: &Ask) {
        for (a, workers) in &self.workers {
            if account.is_some_and(|x| x != a) {
                continue;
            }
            for (r, tx) in workers {
                if role(*r) {
                    let _ = tx.try_send(ask.clone());
                }
            }
        }
    }

    pub fn has_lookups(&self, account: &str) -> bool {
        self.workers.contains_key(account)
    }
}

impl CalendarView {
    /// Starts `account`'s lookup workers (again, after a new sign-in).
    pub(super) fn start_lookups(
        &mut self,
        account: String,
        client: OAuthClient,
        refresh: RefreshToken,
        cx: &mut Context<Self>,
    ) {
        if !self.account_ops.looks_up() {
            return;
        }
        let mut workers = Vec::new();
        let mut tasks = Vec::new();
        let roles = Source::REMOTE
            .iter()
            .map(|s| Role::Search(*s))
            .chain([Role::Calendar]);
        for role in roles {
            let (tx, rx) = async_channel::unbounded();
            let api = GoogleCalendar::connect(client.clone(), refresh.clone());
            let answers = self.people.answers.clone();
            tasks.push(cx.background_executor().spawn(lookup::serve(
                account.clone(),
                role,
                api,
                rx,
                answers,
            )));
            workers.push((role, tx));
        }
        self.people.workers.insert(account.clone(), workers);
        self.people.tasks.insert(account, tasks);
        self.identify_calendar_people(cx);
    }

    /// The people whose calendars are in the list: their names and
    /// portraits for the sidebar.
    pub(super) fn identify_calendar_people(&mut self, cx: &mut Context<Self>) {
        let emails: Vec<String> = self
            .snapshot
            .rows
            .iter()
            .filter_map(|r| r.person.clone())
            .collect();
        self.identify(emails, cx);
    }

    /// Registers a stand-in for `account`'s lookup workers in tests: every
    /// role shares one channel, which the test reads the asks from and
    /// answers through `on_answer`. No network, no threads.
    #[cfg(test)]
    pub(super) fn fake_lookups(&mut self, account: &str) -> async_channel::Receiver<Ask> {
        let (tx, rx) = async_channel::unbounded();
        let roles = Source::REMOTE
            .iter()
            .map(|s| Role::Search(*s))
            .chain([Role::Calendar]);
        self.people
            .workers
            .insert(account.to_owned(), roles.map(|r| (r, tx.clone())).collect());
        rx
    }

    /// `account` signed out: its workers stop.
    pub(super) fn forget_lookups(&mut self, account: &str) {
        self.people.workers.remove(account);
        self.people.tasks.remove(account);
    }

    /// The guests `emails` of an event opened: their photos kept on disk
    /// are read, and the People sources of every signed-in account asked
    /// who they are (each account once a session), off the UI thread.
    ///
    /// An account whose workers do not run yet (the first load comes from
    /// the store, ahead of the sign-in) is asked when they start
    /// (`start_lookups` asks again for the calendar list's people).
    pub(super) fn identify(&mut self, emails: Vec<String>, cx: &mut Context<Self>) {
        let mut emails: Vec<String> = emails
            .into_iter()
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| calzero::people::is_email(e))
            .collect();
        emails.sort();
        emails.dedup();
        let accounts: Vec<String> = self.people.workers.keys().cloned().collect();
        for account in accounts {
            let new: Vec<String> = emails
                .iter()
                .filter(|e| {
                    self.people
                        .faces
                        .asked
                        .insert((account.clone(), (*e).clone()))
                })
                .cloned()
                .collect();
            if new.is_empty() {
                continue;
            }
            let id = self.people.next();
            self.people.faces.ids.insert(id);
            self.people.send(
                Some(&account),
                |r| matches!(r, Role::Search(_)),
                &Ask::Identify { id, emails: new },
            );
        }
        // The disk is looked at once a session for each address.
        let new: Vec<String> = emails
            .into_iter()
            .filter(|e| self.people.faces.read.insert(e.clone()))
            .collect();
        if new.is_empty() {
            return;
        }
        let Some(dir) = calzero::avatars::cache_dir() else {
            return;
        };
        let task = cx.spawn(async move |this, cx| {
            let kept: Vec<(String, std::path::PathBuf)> = cx
                .background_executor()
                .spawn(async move {
                    new.into_iter()
                        .filter_map(|e| calzero::avatars::cached(&dir, &e).map(|p| (e, p)))
                        .collect()
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                for (email, path) in kept {
                    v.people.faces.known.entry(email).or_default().photo = Some(path);
                }
                cx.notify();
            });
        });
        task.detach();
    }

    /// Someone's photo to fetch: fetched off the UI thread into the cache,
    /// shown when it is there.
    fn fetch_face(&mut self, email: String, url: String, cx: &mut Context<Self>) {
        let Some(dir) = calzero::avatars::cache_dir() else {
            return;
        };
        let task = cx.spawn(async move |this, cx| {
            let fetched = cx
                .background_executor()
                .spawn({
                    let email = email.clone();
                    async move { calzero::avatars::fetch(&dir, &email, &url) }
                })
                .await;
            if let Ok(path) = fetched {
                let _ = this.update(cx, |v, cx| {
                    v.people.faces.known.entry(email).or_default().photo = Some(path);
                    cx.notify();
                });
            }
        });
        task.detach();
    }

    /// A lookup answered.
    pub(super) fn on_answer(&mut self, answer: Answer, cx: &mut Context<Self>) {
        match answer {
            Answer::Identified { id, people } => {
                if !self.people.faces.ids.contains(&id) {
                    return;
                }
                for p in people {
                    let face = self.people.faces.known.entry(p.email.clone()).or_default();
                    if face.name.is_none() {
                        face.name = p.name;
                    }
                    let want_photo = face.photo.is_none();
                    if want_photo && let Some(url) = p.photo {
                        self.fetch_face(p.email, url, cx);
                    }
                }
                cx.notify();
            }
            Answer::Found { id, found, .. } => {
                if let Some(s) = &mut self.people.search
                    && s.id == id
                {
                    s.list.add(found);
                    refresh_shown(s);
                    cx.notify();
                }
            }
            Answer::Busy { id, result, .. } => {
                let Some(o) = &mut self.people.overlay else {
                    return;
                };
                if o.id != id {
                    return;
                }
                match result {
                    Ok(list) => {
                        for b in list {
                            if let Some(l) = o
                                .lanes
                                .iter_mut()
                                .find(|l| l.email.eq_ignore_ascii_case(&b.email) && !l.events)
                            {
                                l.titles = vec![None; b.busy.len()];
                                l.spans = b.busy;
                                l.unknown = !b.known;
                                l.loading = false;
                            }
                        }
                    }
                    Err(e) => {
                        for l in o.lanes.iter_mut().filter(|l| !l.events && !l.hidden) {
                            l.loading = false;
                        }
                        self.status.notice = Some(format!("free/busy: {e}"));
                    }
                }
                self.suggest_slots();
                cx.notify();
            }
            Answer::Events {
                id,
                calendar_id,
                result,
                ..
            } => {
                let Some(o) = &mut self.people.overlay else {
                    return;
                };
                if o.id != id {
                    return;
                }
                let Some(l) = o
                    .lanes
                    .iter_mut()
                    .find(|l| l.email.eq_ignore_ascii_case(&calendar_id))
                else {
                    return;
                };
                match result {
                    Ok(Some(events)) => {
                        let (spans, titles) = event_spans(&events);
                        l.spans = spans;
                        l.titles = titles;
                        l.loading = false;
                    }
                    // Only free/busy is shared: ask for that instead.
                    Ok(None) => {
                        l.events = false;
                        self.ask_overlay(true, cx);
                    }
                    Err(e) => {
                        l.loading = false;
                        self.status.notice = Some(format!("{calendar_id}: {e}"));
                    }
                }
                cx.notify();
            }
        }
    }

    // ── suggestions ─────────────────────────────────────────────────────

    /// The text of a people field changed: new suggestions.
    pub(super) fn people_typed(
        &mut self,
        to: SearchFor,
        text: &str,
        except: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let text = text.trim();
        if text.is_empty() {
            self.people.search = None;
            cx.notify();
            return;
        }
        self.load_met(cx);
        let id = self.people.next();
        let mut list = Suggestions::new(text);
        list.add(self.people.met.iter().cloned());
        let mut search = PeopleSearch {
            to,
            id,
            list,
            except,
            shown: Vec::new(),
            at: None,
            moved: false,
        };
        refresh_shown(&mut search);
        self.people.search = Some(search);
        self.people.send(
            None,
            |r| matches!(r, Role::Search(_)),
            &Ask::Search {
                id,
                query: text.to_owned(),
            },
        );
        cx.notify();
    }

    /// The stored events' guests, as last read.
    pub(super) fn people_met(&self) -> &[Found] {
        &self.people.met
    }

    /// Reads the stored events' guests soon, unless they are fresh.
    pub(super) fn people_met_soon(&mut self, cx: &mut Context<Self>) {
        self.load_met(cx);
    }

    /// Reads the stored events' guests off the UI thread, unless fresh.
    fn load_met(&mut self, cx: &mut Context<Self>) {
        if self.people.met_task.is_some()
            || self.people.met_at.is_some_and(|t| t.elapsed() < MET_FRESH)
        {
            return;
        }
        let Some(library) = self.library.clone() else {
            return;
        };
        self.people.met_task = Some(cx.spawn(async move |this, cx| {
            let met = cx
                .background_executor()
                .spawn(async move { library.people_met(MET_LIMIT) })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.people.met = Rc::new(met);
                v.people.met_at = Some(Instant::now());
                v.people.met_task = None;
                // What is typed now gets them too.
                if let Some(s) = &mut v.people.search {
                    s.list.add(v.people.met.iter().cloned());
                    refresh_shown(s);
                    cx.notify();
                }
            });
        }));
    }

    /// Focus is in the side panel: its input, or the dialog around it
    /// (a click on the dialog's own surface takes focus off the input,
    /// and `Esc` must still close it).
    fn side_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.people.side.as_ref().is_some_and(|s| {
            s.input.focus_handle(cx).is_focused(window) || s.focus.contains_focused(window, cx)
        })
    }

    /// `↑`/`↓` in a people field.
    pub(super) fn people_step(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let Some(s) = &mut self.people.search else {
            return false;
        };
        if s.shown.is_empty() {
            return false;
        }
        let n = s.shown.len() as isize;
        s.at = Some(match s.at {
            None if by > 0 => 0,
            None => n as usize - 1,
            Some(i) => (i as isize + by).rem_euclid(n) as usize,
        });
        s.moved = true;
        cx.notify();
        true
    }

    /// Whom `Enter` in a people field means: the chosen suggestion, or the
    /// typed address when the user did not choose. Closes the list.
    pub(super) fn people_pick(&mut self, to: SearchFor, typed: &str) -> Option<Found> {
        let s = self.people.search.take_if(|s| s.to == to);
        let typed = typed.trim();
        if let Some(s) = &s
            && (s.moved || !people::is_email(typed))
            && let Some(f) = s.at.and_then(|i| s.shown.get(i))
        {
            return Some(f.clone());
        }
        if people::is_email(typed) {
            return Some(
                s.as_ref()
                    .and_then(|s| {
                        s.shown
                            .iter()
                            .find(|f| f.email.eq_ignore_ascii_case(typed))
                            .cloned()
                    })
                    .unwrap_or_else(|| Found::new(typed, None, Source::Recent)),
            );
        }
        None
    }

    /// Suggestion `i` is the chosen one (a click); `false` when it is gone.
    pub(super) fn people_choose(&mut self, i: usize) -> bool {
        let Some(s) = self.people.search.as_mut().filter(|s| i < s.shown.len()) else {
            return false;
        };
        s.at = Some(i);
        s.moved = true;
        true
    }

    /// `Esc` in a people field: closes the list (`true`), or nothing to do.
    pub(super) fn people_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.people.search.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    /// `↑`/`↓` in a people field.
    pub(super) fn people_key(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft.is_some() {
            self.people_step(by, cx);
            return;
        }
        let in_side = self.side_has_focus(window, cx);
        if in_side {
            self.side_step(by, cx);
        } else if !self.people_step(by, cx) {
            // No suggestions: the arrows choose one of the guests.
            self.guest_step(by, cx);
        }
    }

    /// `Esc` in a people field: the list, then the side panel or the
    /// field.
    pub(super) fn people_key_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let in_side = self.side_has_focus(window, cx);
        if in_side {
            self.side_escape(window, cx);
        } else if !self.people_escape(cx) {
            self.panel_escape(window, cx);
        }
    }

    // ── the overlay ─────────────────────────────────────────────────────

    /// `E F`: the selected event's guests' busy times over the grid, or
    /// off again.
    pub(super) fn toggle_guest_overlay(&mut self, cx: &mut Context<Self>) {
        let key = self
            .selection
            .last()
            .cloned()
            .or_else(|| self.panel.as_ref().map(|p| p.key.clone()));
        let Some(key) = key else {
            return;
        };
        if self
            .people
            .overlay
            .as_ref()
            .is_some_and(|o| o.to == OverlayFor::Guests(key.clone()))
        {
            self.people.overlay = None;
            cx.notify();
            return;
        }
        let Some(account) = self.row(key.cal).map(|r| r.account.clone()) else {
            return;
        };
        let Some(library) = self.library.clone() else {
            return;
        };
        let Some(o) = self.shown(&key) else {
            return;
        };
        let (cal, id, master) = (o.cal, o.id.clone(), o.master_id.clone());
        let task =
            cx.spawn(async move |this, cx| {
                let raw =
                    cx.background_executor()
                        .spawn(async move {
                            library.raw_event(cal, &id).ok().flatten().or_else(|| {
                                library.raw_event(cal, master.as_deref()?).ok().flatten()
                            })
                        })
                        .await;
                let _ = this.update(cx, |v, cx| {
                    let guests = raw
                        .map(|r| calzero::view::panel::Details::of(&r).guests)
                        .unwrap_or_default();
                    let lanes: Vec<Lane> = guests
                        .iter()
                        .filter(|g| !g.is_self)
                        .map(|g| lane(&g.email, g.name.as_deref(), false))
                        .collect();
                    if lanes.is_empty() {
                        v.status.notice = Some("The event has no other guests".into());
                        cx.notify();
                        return;
                    }
                    v.people.overlay = Some(Overlay {
                        to: OverlayFor::Guests(key),
                        account,
                        lanes,
                        range: (Date::MIN, Date::MIN),
                        id: 0,
                    });
                    v.ask_overlay(true, cx);
                });
            });
        self._series_tasks.push(task);
    }

    /// Asks for the overlay's lanes over the days the grid holds; only
    /// when they changed, unless `again`.
    pub(super) fn ask_overlay(&mut self, again: bool, cx: &mut Context<Self>) {
        let range = (self.period.prev().first_day(), self.period.next().end_day());
        let range = match &self.people.side {
            // Suggestions look two weeks ahead of today too.
            Some(s) if s.mode == SideMode::MeetWith => {
                let ahead = self
                    .today
                    .checked_add(jiff::Span::new().days(MEET_DAYS))
                    .unwrap_or(range.1);
                (range.0.min(self.today), range.1.max(ahead))
            }
            _ => range,
        };
        let id = self.people.next();
        let zone = self.zone.clone();
        let Some(o) = &mut self.people.overlay else {
            return;
        };
        if !again && o.range == range {
            return;
        }
        o.range = range;
        o.id = id;
        let instant = |d: Date| {
            d.to_zoned(zone.clone())
                .map(|z| z.timestamp().to_string())
                .unwrap_or_default()
        };
        let (from, to) = (instant(range.0), instant(range.1));
        let busy: Vec<String> = o
            .lanes
            .iter()
            .filter(|l| !l.events && !l.hidden)
            .map(|l| l.email.clone())
            .collect();
        // The user's own lane comes from the store, not from Google.
        for l in o.lanes.iter_mut().filter(|l| !l.hidden) {
            l.loading = true;
        }
        let account = o.account.clone();
        if !busy.is_empty() {
            for chunk in busy.chunks(calzero::google::people::FREE_BUSY_MAX) {
                self.people.send(
                    Some(&account),
                    |r| r == Role::Calendar,
                    &Ask::FreeBusy {
                        id,
                        topic: 1,
                        emails: chunk.to_vec(),
                        from: from.clone(),
                        to: to.clone(),
                    },
                );
            }
        }
        let events: Vec<String> = self
            .people
            .overlay
            .iter()
            .flat_map(|o| o.lanes.iter().filter(|l| l.events))
            .map(|l| l.email.clone())
            .collect();
        for (i, email) in events.into_iter().enumerate() {
            self.people.send(
                Some(&account),
                |r| r == Role::Calendar,
                &Ask::Events {
                    id,
                    topic: 2 + i as u32,
                    calendar_id: email,
                    from: from.clone(),
                    to: to.clone(),
                },
            );
        }
        if !self.people.has_lookups(&account) {
            self.status.notice = Some(format!(
                "{account} is not signed in on this machine: nobody's time can be read"
            ));
        }
        cx.notify();
    }

    /// `Esc` on the grid: the overlay goes first.
    pub(super) fn hide_overlay(&mut self, cx: &mut Context<Self>) -> bool {
        if self.people.side.is_some() {
            return false;
        }
        if self.people.overlay.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    /// The overlay's lanes drawn on `day`: `(lane, of lanes, start
    /// minute, end minute, title, colour)`.
    pub(super) fn overlay_on(&self, day: Date) -> Vec<OverlaySpan> {
        let Some(o) = &self.people.overlay else {
            return Vec::new();
        };
        let shown: Vec<&Lane> = o.lanes.iter().filter(|l| !l.hidden).collect();
        let n = shown.len();
        let mut out = Vec::new();
        for (i, l) in shown.iter().enumerate() {
            for (start, end, k) in people::on_day(&l.spans, day, &self.zone) {
                out.push(OverlaySpan {
                    lane: i,
                    lanes: n,
                    start,
                    end,
                    title: l.titles.get(k).cloned().flatten(),
                    who: l.label.clone(),
                    color: lane_color(i),
                });
            }
        }
        out
    }

    // ── Meet with and teammates ─────────────────────────────────────────

    /// `F` (Meet with) or `P` (teammates): the side panel, or closed when
    /// it is open in that mode.
    pub(super) fn open_side(
        &mut self,
        mode: SideMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(s) = &self.people.side {
            if s.mode == mode {
                window.focus(&s.input.focus_handle(cx), cx);
                return;
            }
            self.close_side(window, cx);
        }
        if self.people.workers.is_empty() {
            self.status.notice =
                Some("No account is signed in on this machine: nobody's time can be read".into());
            cx.notify();
            return;
        }
        let placeholder = match mode {
            SideMode::MeetWith => "Meet with: name or e-mail, Enter",
            SideMode::Teammates => "Add a calendar: name or e-mail, Enter",
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(
            &input,
            window,
            |v, input, e: &InputEvent, window, cx| match e {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    let except = v
                        .people
                        .side
                        .as_ref()
                        .map(|s| s.people.iter().map(|p| p.email.clone()).collect())
                        .unwrap_or_default();
                    v.people_typed(SearchFor::Side, &text, except, cx);
                }
                InputEvent::PressEnter { .. } => v.side_enter(window, cx),
                _ => {}
            },
        );
        let back = self.current_focus(window);
        input.update(cx, |s, cx| s.focus(window, cx));
        self.people.side = Some(Side {
            mode,
            input,
            people: Vec::new(),
            minutes: 30,
            slots: Vec::new(),
            at: 0,
            focus: cx.focus_handle(),
            back,
            pinning: None,
            message: None,
            _subscription: sub,
        });
        // Teammates are pinned to the list, not laid over the grid: no
        // overlay (`pin.rs`).
        if mode == SideMode::Teammates {
            cx.notify();
            return;
        }
        // A new overlay for the panel's people; the user's own time counts
        // for suggestions without a lane.
        let account = self.side_account(None);
        let mut lanes = Vec::new();
        if mode == SideMode::MeetWith {
            lanes.push(Lane {
                hidden: true,
                ..lane(OWN_LANE, None, false)
            });
            self.load_own_time(cx);
        }
        self.people.overlay = account.map(|account| Overlay {
            to: OverlayFor::Side,
            account,
            lanes,
            range: (Date::MIN, Date::MIN),
            id: 0,
        });
        self.ask_overlay(true, cx);
        cx.notify();
    }

    /// The user's own busy times for Meet with's suggestions: every shown
    /// calendar of every account, from the store (off the UI thread), for
    /// the days suggestions look at. Declined events and all-day ones do
    /// not count.
    fn load_own_time(&mut self, cx: &mut Context<Self>) {
        let Some(library) = self.library.clone() else {
            return;
        };
        let zone = self.zone.clone();
        let first = self.today;
        let end = first
            .checked_add(jiff::Span::new().days(MEET_DAYS + 1))
            .unwrap_or(first);
        let task = cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { library.load(first, end, &zone, false) })
                .await;
            let _ = this.update(cx, |v, cx| {
                let spans: Vec<(Timestamp, Timestamp)> = loaded
                    .map(|snap| {
                        snap.occurrences
                            .items
                            .iter()
                            .filter(|o| !o.declined)
                            .filter_map(|o| match &o.time {
                                calzero::event::EventTime::Timed { start, end, .. } => {
                                    Some((*start, *end))
                                }
                                calzero::event::EventTime::AllDay { .. } => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(l) = v
                    .people
                    .overlay
                    .as_mut()
                    .and_then(|o| o.lanes.iter_mut().find(|l| l.hidden))
                {
                    l.titles = vec![None; spans.len()];
                    l.spans = spans;
                    l.loading = false;
                }
                v.suggest_slots();
                cx.notify();
            });
        });
        self._series_tasks.push(task);
    }

    /// The account that asks about `email`'s time: the one of the same
    /// domain (a Workspace colleague), else the default calendar's.
    pub(super) fn side_account(&self, email: Option<&str>) -> Option<String> {
        let domain = email
            .and_then(|e| e.split_once('@'))
            .map(|(_, d)| d.to_lowercase());
        let accounts: Vec<&String> = self.people.workers.keys().collect();
        domain
            .and_then(|d| {
                accounts
                    .iter()
                    .find(|a| a.to_lowercase().ends_with(&format!("@{d}")))
                    .map(|a| (*a).clone())
            })
            .or_else(|| {
                self.default_calendar()
                    .and_then(|c| self.row(c))
                    .map(|r| r.account.clone())
                    .filter(|a| self.people.has_lookups(a))
            })
            .or_else(|| accounts.first().map(|a| (*a).clone()))
    }

    /// `Enter` in the side panel's field: takes the person; with nothing
    /// typed, opens a new event at the chosen time (Meet with).
    fn side_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &self.people.side else {
            return;
        };
        let input = s.input.clone();
        let typed = input.read(cx).value().to_string();
        if typed.trim().is_empty() {
            if s.mode == SideMode::MeetWith {
                self.side_create(window, cx);
            }
            return;
        }
        let Some(found) = self.people_pick(SearchFor::Side, &typed) else {
            self.status.notice = Some(format!(
                "`{}` is nobody known: type an e-mail",
                typed.trim()
            ));
            cx.notify();
            return;
        };
        input.update(cx, |s, cx| s.set_value("", window, cx));
        if self
            .people
            .side
            .as_ref()
            .is_some_and(|s| s.mode == SideMode::Teammates)
        {
            self.pin_calendar(found, cx);
        } else {
            self.side_add(found, cx);
        }
    }

    fn side_add(&mut self, found: Found, cx: &mut Context<Self>) {
        let Some(s) = &mut self.people.side else {
            return;
        };
        if s.people
            .iter()
            .any(|p| p.email.eq_ignore_ascii_case(&found.email))
        {
            return;
        }
        let teammates = s.mode == SideMode::Teammates;
        s.people.push(found.clone());
        // The first person decides which account asks (their domain).
        let first = s.people.len() == 1;
        let account = if first {
            self.side_account(Some(&found.email))
        } else {
            None
        };
        if let Some(o) = &mut self.people.overlay {
            if let Some(a) = account {
                o.account = a;
            }
            o.lanes
                .push(lane(&found.email, found.name.as_deref(), teammates));
        }
        self.ask_overlay(true, cx);
    }

    /// Removes person `i` from the side panel.
    pub(super) fn side_remove(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(s) = &mut self.people.side else {
            return;
        };
        if i >= s.people.len() {
            return;
        }
        let gone = s.people.remove(i);
        if let Some(o) = &mut self.people.overlay {
            o.lanes
                .retain(|l| l.hidden || !l.email.eq_ignore_ascii_case(&gone.email));
        }
        self.suggest_slots();
        cx.notify();
    }

    /// `Ctrl+↑`/`Ctrl+↓`: the meeting 15 minutes shorter or longer.
    pub(super) fn side_length(&mut self, by: i64, cx: &mut Context<Self>) {
        let Some(s) = &mut self.people.side else {
            return;
        };
        s.minutes = (s.minutes + by).clamp(15, 8 * 60);
        self.suggest_slots();
        cx.notify();
    }

    /// `↑`/`↓` in the side panel with nothing typed: the suggested times.
    pub(super) fn side_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.people_step(by, cx) {
            return;
        }
        let Some(s) = &mut self.people.side else {
            return;
        };
        if !s.slots.is_empty() {
            let n = s.slots.len() as isize;
            s.at = (s.at as isize + by).rem_euclid(n) as usize;
            cx.notify();
        }
    }

    /// The times everyone in the side panel is free.
    fn suggest_slots(&mut self) {
        let (Some(s), Some(o)) = (&mut self.people.side, &self.people.overlay) else {
            return;
        };
        if s.mode != SideMode::MeetWith || s.people.is_empty() {
            s.slots.clear();
            return;
        }
        if o.lanes.iter().any(|l| l.loading) {
            return;
        }
        let busy: Vec<Busy> = o
            .lanes
            .iter()
            .map(|l| Busy {
                email: l.email.clone(),
                busy: l.spans.clone(),
                known: !l.unknown,
            })
            .collect();
        let step = if s.minutes % 30 == 0 { 30 } else { 15 };
        let from = self.now;
        let until = self
            .today
            .checked_add(jiff::Span::new().days(MEET_DAYS))
            .unwrap_or(self.today);
        let want = Want {
            from,
            until,
            minutes: s.minutes,
            day_start: self.prefs.work_start,
            day_end: self.prefs.work_end,
            step,
            zone: self.zone.clone(),
            weekdays: self.prefs.work_days.by_day(),
        };
        s.slots = people::suggest(&busy, &want, MEET_SLOTS);
        s.at = s.at.min(s.slots.len().saturating_sub(1));
    }

    /// `Enter` on a suggested time: a new event there, with the people as
    /// guests and a Google Meet call; the side panel closes.
    fn side_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tick_clock(cx);
        let Some(s) = &self.people.side else {
            return;
        };
        // A panel left open a while: times that have begun are not offered.
        if s.slots.get(s.at).is_some_and(|slot| slot.start < self.now) {
            self.suggest_slots();
            self.status.notice = Some("That time has passed: the suggestions are new".into());
            cx.notify();
            return;
        }
        let Some(s) = &self.people.side else {
            return;
        };
        let Some(slot) = s.slots.get(s.at).cloned() else {
            self.status.notice = Some("No time suggested yet: add people first".into());
            cx.notify();
            return;
        };
        let guests = s.people.clone();
        let zone = self.zone.clone();
        let time = DraftTime::Timed {
            start: slot.start.to_zoned(zone.clone()),
            end: slot.end.to_zoned(zone),
        };
        // The overlay stays while the draft is open: the people's time is
        // still there to see.
        self.leave_side(window, cx);
        if let Some(o) = &mut self.people.overlay {
            o.to = OverlayFor::Draft;
        }
        let start = slot.start.to_zoned(self.zone.clone()).date();
        self.go_to_day(start, cx);
        self.open_draft_with(time, guests, window, cx);
    }

    /// `Esc` in the side panel: the list closes first, then the panel.
    pub(super) fn side_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.people_escape(cx) {
            return;
        }
        self.close_side(window, cx);
    }

    /// The people picked in the side panel, for a new event made on the
    /// grid: the panel closes as it does for a suggested time, and their
    /// time stays on the grid while the draft is open. None picked: the
    /// panel stays as it is.
    pub(super) fn side_people_to_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Found> {
        let picked = self
            .people
            .side
            .as_ref()
            .map(|s| s.people.clone())
            .unwrap_or_default();
        if picked.is_empty() {
            return picked;
        }
        self.leave_side(window, cx);
        self.people.search = None;
        if let Some(o) = &mut self.people.overlay
            && o.to == OverlayFor::Side
        {
            o.to = OverlayFor::Draft;
        }
        picked
    }

    /// The side panel closes, the keyboard back where it was.
    fn leave_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.people.side.take() {
            window.focus(&s.back, cx);
            self.depart(|d| &mut d.side, s, cx);
        }
    }

    fn close_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_side(window, cx);
        if self
            .people
            .overlay
            .as_ref()
            .is_some_and(|o| o.to == OverlayFor::Side)
        {
            self.people.overlay = None;
        }
        self.people.search = None;
        cx.notify();
    }
}

/// One span of the overlay as drawn.
pub struct OverlaySpan {
    pub lane: usize,
    pub lanes: usize,
    pub start: i64,
    pub end: i64,
    pub title: Option<String>,
    pub who: String,
    pub color: Hsla,
}

fn lane(email: &str, name: Option<&str>, events: bool) -> Lane {
    Lane {
        email: email.to_owned(),
        label: name.unwrap_or(email).to_owned(),
        spans: Vec::new(),
        titles: Vec::new(),
        unknown: false,
        loading: true,
        events,
        hidden: false,
    }
}

pub fn lane_color(i: usize) -> Hsla {
    hsla(LANE_HUES[i % LANE_HUES.len()], 0.55, 0.55, 1.0)
}

fn refresh_shown(s: &mut PeopleSearch) {
    let chosen = s.at.and_then(|i| s.shown.get(i)).map(|f| f.email.clone());
    s.shown = s.list.ranked(&s.except, SHOWN);
    // The chosen one stays chosen as later sources re-rank the list; the
    // first is chosen until then.
    s.at = chosen
        .and_then(|e| s.shown.iter().position(|f| f.email == e))
        .or(Some(0))
        .filter(|_| !s.shown.is_empty());
}

/// Times and titles of another calendar's events (`events.list`): timed
/// events only, an all-day one is no busy time on the grid; free
/// (`transparent`) and declined ones do not count.
fn event_spans(events: &[Value]) -> (Vec<(Timestamp, Timestamp)>, Vec<Option<String>>) {
    let mut spans = Vec::new();
    let mut titles = Vec::new();
    for e in events {
        if e.get("status").and_then(Value::as_str) == Some("cancelled")
            || e.get("transparency").and_then(Value::as_str) == Some("transparent")
        {
            continue;
        }
        let at = |k: &str| {
            e.get(k)?
                .get("dateTime")?
                .as_str()?
                .parse::<Timestamp>()
                .ok()
        };
        if let (Some(s), Some(t)) = (at("start"), at("end"))
            && s < t
        {
            spans.push((s, t));
            titles.push(e.get("summary").and_then(Value::as_str).map(str::to_owned));
        }
    }
    (spans, titles)
}

/// The suggestions under a people field.
pub fn suggestions(view: &CalendarView, to: SearchFor, p: &Palette) -> Option<Div> {
    let s = view.people.search.as_ref().filter(|s| s.to == to)?;
    (!s.shown.is_empty()).then(|| {
        suggestion_list(p).children(
            s.shown
                .iter()
                .enumerate()
                .map(|(i, f)| suggestion(f, s.at == Some(i), p)),
        )
    })
}

/// The suggestions under the new event's guest field; a click adds one.
pub fn suggestions_to_click(
    view: &CalendarView,
    p: &Palette,
    cx: &mut Context<CalendarView>,
) -> Option<Div> {
    let s = view
        .people
        .search
        .as_ref()
        .filter(|s| s.to == SearchFor::Draft)?;
    (!s.shown.is_empty()).then(|| {
        suggestion_list(p).children(s.shown.iter().enumerate().map(|(i, f)| {
            suggestion(f, s.at == Some(i), p)
                .debug_selector(move || format!("draft-person-{i}"))
                .cursor_pointer()
                .hover(|e| e.bg(p.hover))
                .on_mouse_down(
                    MouseButton::Left,
                    // The field keeps the keyboard: leaving it would close
                    // the list before the click lands.
                    cx.listener(move |v, _, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        v.draft_pick_guest(i, window, cx);
                    }),
                )
        }))
    })
}

fn suggestion_list(p: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(p.border)
        .rounded(px(style::RADIUS_PX))
}

fn suggestion(f: &Found, chosen: bool, p: &Palette) -> Div {
    let source = match f.source {
        Source::Recent => "met",
        Source::Contacts => "contact",
        Source::Directory => "directory",
        Source::OtherContacts => "e-mailed",
    };
    div()
        .flex()
        .gap_2()
        .px_2()
        .py(px(2.0))
        .when(chosen, |e| e.bg(p.selection))
        .child(div().flex_1().overflow_hidden().child(f.label()))
        .child(div().text_color(p.muted).child(source))
}

/// The side panel (Meet with, teammates), on the right.
pub fn render_side(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<Div> {
    let s = view.people.side.as_ref()?;
    let p = palette();
    if s.mode == SideMode::Teammates {
        // A dialog in the middle of the window, not a column (`pin.rs`).
        // A click on the dialog keeps the keyboard in its field (the
        // backdrop's own handler would take it to the dialog's frame and
        // typing would go nowhere); a click beside it closes the dialog.
        let mut dialog = super::widgets::panel(&p)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, window, cx| {
                    if let Some(s) = &v.people.side {
                        window.focus(&s.input.focus_handle(cx), cx);
                    }
                    cx.stop_propagation();
                }),
            )
            .child(widgets::heading("Add a calendar"))
            .child(div().text_color(p.muted).child(
                "Someone's calendar joins your list, to colour, hide or remove. \
                 Enter adds · Esc closes",
            ))
            .child(Input::new(&s.input));
        if let Some(list) = suggestions(view, SearchFor::Side, &p) {
            dialog = dialog.child(list);
        }
        if let Some(message) = &s.message {
            dialog = dialog.child(div().text_color(p.foreground).child(message.clone()));
        }
        return Some(
            super::widgets::modal(&s.focus, PEOPLE_FIELD_CONTEXT, cx)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|v, _, window, cx| v.close_side(window, cx)),
                )
                .pt(px(0.0))
                .items_center()
                .child(dialog),
        );
    }
    let (title, keys) = match s.mode {
        SideMode::MeetWith => (
            "Meet with",
            "Enter adds · ↑↓ times · Enter on a time creates · Ctrl+↑↓ length · Esc",
        ),
        SideMode::Teammates => ("Teammates", "Enter adds · Esc closes"),
    };
    let lanes: &[Lane] = view
        .people
        .overlay
        .as_ref()
        .map_or(&[], |o| o.lanes.as_slice());
    let mut col = div()
        .key_context(PEOPLE_FIELD_CONTEXT)
        .track_focus(&s.focus)
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .absolute()
        .top(px(super::style::TOOLBAR_PX))
        .bottom_0()
        // Left of the event panel when both are open.
        .right(px(if view.panel.is_some() && view.prefs.panel_docked {
            PANEL_PX
        } else {
            0.0
        }))
        .w(px(PANEL_PX))
        .overflow_hidden()
        .occlude()
        .border_l_1()
        .border_color(p.border)
        .bg(p.surface)
        .text_size(px(style::TEXT_PX))
        .child(widgets::heading(title))
        .child(div().text_color(p.muted).child(keys))
        .child(Input::new(&s.input));
    if let Some(list) = suggestions(view, SearchFor::Side, &p) {
        col = col.child(list);
    }
    let shown: Vec<&Lane> = lanes.iter().filter(|l| !l.hidden).collect();
    for (i, person) in s.people.iter().enumerate() {
        let state = shown
            .iter()
            .position(|l| l.email.eq_ignore_ascii_case(&person.email))
            .map(|k| {
                let l = shown[k];
                let note = if l.loading {
                    " · reading…"
                } else if l.unknown {
                    " · not shared"
                } else if l.events {
                    " · calendar"
                } else {
                    ""
                };
                (lane_color(k), note)
            });
        let (color, note) = state.unwrap_or((p.muted, ""));
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(widgets::dot(color))
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .child(format!("{}{note}", person.label())),
                )
                .child(chip(&p, "×".into(), cx, move |v, _, cx| {
                    v.side_remove(i, cx)
                })),
        );
    }
    if s.mode == SideMode::MeetWith && !s.people.is_empty() {
        col = col.child(
            div()
                .text_color(p.muted)
                .child(format!("Suggested times · {} min", s.minutes)),
        );
        if s.slots.is_empty() {
            let waiting = lanes.iter().any(|l| l.loading);
            col = col.child(div().text_color(p.muted).child(if waiting {
                "Reading their calendars…"
            } else {
                "No time in the next two weeks"
            }));
        }
        let zone = view.zone.clone();
        for (i, slot) in s.slots.iter().enumerate() {
            let start = slot.start.to_zoned(zone.clone());
            let end = slot.end.to_zoned(zone.clone());
            let when = format!(
                "{} {}–{}",
                start.strftime("%a %-d %b"),
                super::style::time(&start),
                super::style::time(&end)
            );
            let who = if slot.busy.is_empty() && !slot.unknown.is_empty() {
                format!(
                    "Free as far as known · not shared: {}",
                    slot.unknown.join(", ")
                )
            } else if slot.busy.is_empty() {
                "Everyone is free".to_owned()
            } else {
                format!("Busy: {}", slot.busy.join(", "))
            };
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .px_2()
                    .py_1()
                    .rounded(px(style::RADIUS_PX))
                    .border_1()
                    .border_color(p.border)
                    .when(i == s.at, |e| e.bg(p.selection))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, _, w, cx| {
                            cx.stop_propagation();
                            if let Some(s) = &mut v.people.side {
                                s.at = i;
                            }
                            v.side_create(w, cx);
                        }),
                    )
                    .child(when)
                    .child(div().text_color(p.muted).child(who)),
            );
        }
    }
    Some(col)
}

/// The overlay's spans in a day column.
pub fn overlay_blocks(view: &CalendarView, day: Date, hour_px: f32) -> Vec<Div> {
    let per_min = hour_px / 60.0;
    view.overlay_on(day)
        .into_iter()
        .map(|s| {
            let n = s.lanes.max(1) as f32;
            let tall = (s.end - s.start) as f32 * per_min;
            div()
                .absolute()
                .top(px(s.start as f32 * per_min))
                .h(px(tall.max(2.0)))
                .left(relative(s.lane as f32 / n))
                .w(relative(1.0 / n))
                .bg(s.color.opacity(0.18))
                .border_l_2()
                .border_color(s.color.opacity(0.7))
                .overflow_hidden()
                .text_size(px(style::TEXT_HINT_PX))
                .text_color(s.color)
                .when(tall >= 14.0, |e| {
                    e.child(div().px_1().child(s.title.unwrap_or(s.who)))
                })
        })
        .collect()
}
