//! Keeps the store up to date while the app runs: carries out the
//! [`Schedule`]'s work one step at a time and reports what each step did.
//!
//! The poller owns its own store connection (WAL lets the views read
//! through theirs meanwhile) and runs on a background executor. The app
//! talks to it over two channels: [`Command`]s in (accounts signed in or
//! out, focus, refresh), [`Update`]s out (a pass finished, a calendar list
//! changed, an account went offline or needs to sign in again). It stops
//! when the app drops its command sender or its update receiver, after
//! the step in progress.
//!
//! Steps run one after another: a pass interleaves network and store work
//! on one connection, and a poll of every calendar takes about a second
//! per account. A command waits for the step in progress to end.

use std::collections::HashMap;
use std::time::Instant;

use async_channel::{Receiver, Sender, TryRecvError};
use async_io::Timer;
use futures_lite::future;

use super::schedule::{AccountState, Activity, PollConfig, Schedule, Target, Work};
use super::{CalendarList, Error, FailedPass, PassOutcome, sync_calendar, sync_calendar_list};
use crate::auth::AccountClient;
use crate::event::EventTime;
use crate::google::write::{Etag, SendUpdates};
use crate::google::{ApiError, CalendarApi, Credentials, Transport};
use crate::secrets::RefreshToken;
use crate::store::{CalendarKey, Store};
use serde_json::Value;

/// Whether `event` (Google's answer to a write) waits for a video call
/// Google is still setting up.
fn call_is_pending(event: &Value) -> bool {
    event
        .pointer("/conferenceData/createRequest/status/statusCode")
        .and_then(Value::as_str)
        == Some("pending")
}

/// Whether `op` asks Google to set up a video call (which Google may do
/// after answering, as a version of its own).
fn asked_for_call(op: &WriteOp) -> bool {
    let body = match op {
        WriteOp::Insert { body } => body,
        WriteOp::Patch { changes, .. } => changes,
        _ => return false,
    };
    body.pointer("/conferenceData/createRequest").is_some()
}

/// What the app tells the poller.
pub enum Command<T, C> {
    /// Polls an account signed in with `api`; an account already polled
    /// starts over with it (a new sign-in after a revoked one). `client`
    /// is the client it just signed in with, kept in the store
    /// (`Store::set_account_client`); `None` for an account signed in
    /// before, polled again at start.
    AddAccount {
        email: String,
        api: CalendarApi<T, C>,
        client: Option<AccountClient>,
    },
    /// Stops polling an account. Its data stays in the store.
    RemoveAccount {
        email: String,
    },
    /// Stops polling an account and deletes it from the store with its
    /// calendars and events (sign-out); answered with
    /// [`Update::Forgotten`]. Done here, between two steps, so no pass of
    /// the account writes after its data is gone.
    ForgetAccount {
        email: String,
    },
    /// Carries out a write the user made (see [`Write`]); answered with
    /// [`Update::Written`]. Sent here so the write uses the account's
    /// credentials and lands in the store between two sync steps, in the
    /// order the user made them.
    Write(Box<Write>),
    /// Changes the account's calendar list (see [`ListChange`]); answered
    /// with [`Update::Written`] like a write, and followed by a read of
    /// the list.
    List(Box<ListChange>),
    Activity(Activity),
    /// Polls at once: the user asked for a refresh, a push notification
    /// named a calendar, or the network came back.
    PollNow(Target),
}

/// A write to one event at Google.
#[derive(Debug, Clone)]
pub struct Write {
    /// The app's number for the write, echoed in [`Update::Written`].
    pub request: u64,
    pub account: String,
    pub calendar: CalendarKey,
    pub calendar_id: String,
    /// The event's id: a client-chosen one for an insert
    /// ([`crate::google::write::new_event_id`]), an instance's
    /// (`<master>_<start>`) for a change to one instance of a series.
    pub event_id: String,
    pub op: WriteOp,
    pub send: SendUpdates,
    /// The time the user saw the event at. A generated instance has no
    /// version of its own to send `If-Match` with: Google's is read first,
    /// and when its time is not this one (changed elsewhere since), the
    /// write is a conflict instead of going over that change.
    pub seen: Option<EventTime>,
    /// The series the instance is of. Two parts of a series Google cut in
    /// two name their instances alike, so a version read from Google is of
    /// this one or a conflict.
    pub series: Option<String>,
    /// The patch is the account's own answer: of the attendees it sends only
    /// the own entry is meant, the others go as Google has them.
    pub answer: bool,
}

/// A change to an account's calendar list, made by the user.
#[derive(Debug, Clone)]
pub struct ListChange {
    /// The app's number for it, echoed in [`Update::Written`].
    pub request: u64,
    pub account: String,
    /// Google's id of the calendar (a colleague's address).
    pub calendar_id: String,
    pub op: ListOp,
}

/// What a [`ListChange`] does.
#[derive(Debug, Clone)]
pub enum ListOp {
    /// Adds the calendar to the list, when the account can read its
    /// events (a calendar with only free/busy shared is no calendar to
    /// show: [`Error::NotShared`]).
    Pin,
    /// Takes the calendar out of the list; `etag` is the entry's version
    /// the user saw.
    Unpin { etag: Option<String> },
    /// Sets the reminders the calendar's events get by default
    /// (`defaultReminders`), against the entry's version the user saw.
    DefaultReminders {
        etag: Option<String>,
        reminders: Value,
    },
}

/// What a [`Write`] does.
#[derive(Debug, Clone)]
pub enum WriteOp {
    /// Creates the event `body`.
    Insert { body: Value },
    /// Changes the fields in `changes` of the version the user saw
    /// (`etag`; `None` for an instance the series generates, which has no
    /// version of its own until it is read, or for an event this poller
    /// created: the version its insert made).
    Patch {
        etag: Option<String>,
        changes: Value,
    },
    /// Deletes the version the user saw; `gone` is what the store keeps
    /// in its place until the next poll (a cancellation: the row goes,
    /// or a cancelled instance stays as a tombstone).
    Delete { etag: Option<String>, gone: Value },
    /// Moves the version the user saw to the calendar `destination`
    /// (Google's id `destination_id`); the organiser becomes that
    /// calendar. The store keeps it there and no longer here.
    Move {
        etag: Option<String>,
        destination: CalendarKey,
        destination_id: String,
    },
    /// A series reshaped: "all events" moved, or "this and following"
    /// split off. The series `master_id` takes `master_changes`; then, for
    /// a split, the new series `rest` is created under `event_id` (only
    /// when the master took the change; when it fails, the master gets
    /// `restore` back, so the series is whole either way). Last, `carry`
    /// makes again the changes of instances changed on their own, which
    /// Google drops when a series moves or is cut: `(instance id,
    /// changes)`.
    Series {
        master_id: String,
        master_etag: Option<String>,
        master_changes: Value,
        restore: Value,
        rest: Option<Value>,
        carry: Vec<(String, Value)>,
    },
    /// Takes a split back: deletes the new series `event_id`, then gives
    /// the master `restore` (only when the delete went through) and makes
    /// again its instances' own changes (`carry`).
    Join {
        master_id: String,
        master_etag: Option<String>,
        restore: Value,
        carry: Vec<(String, Value)>,
    },
}

/// What the poller tells the app.
#[derive(Debug)]
pub enum Update {
    /// An account's calendar list was read and stored.
    CalendarList { account: String, list: CalendarList },
    /// A pass over a calendar ended; the views re-read the store when it
    /// says something changed ([`PassOutcome::changed`]).
    Pass {
        account: String,
        calendar: CalendarKey,
        outcome: PassOutcome,
    },
    /// A step failed; `calendar` is `None` for the calendar list. The store
    /// kept what it had, and what a pass stored before it failed: then
    /// `changed`, and the views re-read it.
    Failed {
        account: String,
        calendar: Option<CalendarKey>,
        error: Error,
        changed: bool,
    },
    /// An account's state changed (it went unreachable, came back, or must
    /// sign in again).
    Account {
        account: String,
        state: AccountState,
    },
    /// A write the app asked for ended; on success the event is in the
    /// store.
    Written {
        request: u64,
        result: Result<(), Error>,
    },
    /// An account's token, of which nobody had noted the client that got
    /// it, worked with the one it says now: to be noted
    /// (`TokenStore::note_issuer`).
    TokenWorked {
        account: String,
        refresh: RefreshToken,
    },
    /// An account asked to be forgotten is no longer polled, and its data
    /// is deleted unless `result` says otherwise.
    Forgotten {
        account: String,
        result: Result<(), Error>,
    },
}

/// One own write of an event: the version it started from, and the one
/// Google answered with.
type VersionEdge = (Option<String>, String);

pub struct Poller<T, C> {
    store: Store,
    schedule: Schedule,
    apis: HashMap<String, CalendarApi<T, C>>,
    /// Accounts whose token does not say which client got it: the first
    /// answer from Google proves it is the one they are asked with.
    unnoted: HashMap<String, RefreshToken>,
    /// The versions this poller's own writes made of each event: the etag
    /// a write was based on, and the one Google answered with. A user who
    /// changes an event twice before the first answer arrives sends the
    /// second change based on the version they saw; it goes out based on
    /// the version the first change made, so it is no conflict, while a
    /// change made elsewhere still is.
    /// Every edge is a write that went through with `If-Match` (or an
    /// insert), so following them never skips a change made elsewhere.
    own_versions: HashMap<(CalendarKey, String), Vec<VersionEdge>>,
    /// Events whose last own write asked Google for a video call: the
    /// version that write made. Google answers with the call already set
    /// up (or pending), and still makes a new version of the event a
    /// moment later, which is no change made elsewhere (see
    /// [`Self::call_settled`]; seen live 2026-11-17).
    calls_pending: HashMap<(CalendarKey, String), Value>,
}

impl<T: Transport, C: Credentials> Poller<T, C> {
    pub fn new(store: Store, config: PollConfig, activity: Activity) -> Self {
        Self {
            store,
            schedule: Schedule::new(config, activity),
            apis: HashMap::new(),
            unnoted: HashMap::new(),
            own_versions: HashMap::new(),
            calls_pending: HashMap::new(),
        }
    }

    /// Runs until the app drops its end of either channel.
    pub async fn run(mut self, commands: Receiver<Command<T, C>>, updates: Sender<Update>) {
        loop {
            loop {
                match commands.try_recv() {
                    Ok(command) => {
                        if self.apply(command, &updates).await.is_err() {
                            return;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    // The app is shutting down: due work is not done.
                    Err(TryRecvError::Closed) => return,
                }
            }
            if let Some(work) = self.schedule.next_work(Instant::now()) {
                if self.step(work, &updates).await.is_err() {
                    return;
                }
                continue;
            }
            let next = self.schedule.next_wake();
            let woken = future::or(async { Some(commands.recv().await) }, async {
                match next {
                    Some(at) => {
                        Timer::at(at).await;
                    }
                    None => future::pending::<()>().await,
                }
                None
            })
            .await;
            match woken {
                Some(Ok(command)) => {
                    if self.apply(command, &updates).await.is_err() {
                        return;
                    }
                }
                // Every command sender is gone: the app is shutting down.
                Some(Err(_)) => return,
                None => {}
            }
        }
    }

    /// Carries out a command; `Err` when the app no longer listens.
    async fn apply(&mut self, command: Command<T, C>, updates: &Sender<Update>) -> Result<(), ()> {
        let now = Instant::now();
        match command {
            Command::AddAccount { email, api, client } => {
                let calendars = match self.known_calendars(&email, client.as_ref()) {
                    Ok(calendars) => calendars,
                    Err(error) => {
                        // Without the stored calendars the list read (due at
                        // once) brings them in.
                        send(
                            updates,
                            Update::Failed {
                                account: email.clone(),
                                calendar: None,
                                error,
                                changed: false,
                            },
                        )
                        .await?;
                        Vec::new()
                    }
                };
                self.schedule.add_account(&email, calendars, now);
                self.unnoted.remove(&email);
                self.unnoted
                    .extend(api.unnoted().map(|token| (email.clone(), token)));
                self.apis.insert(email.clone(), api);
                send(
                    updates,
                    Update::Account {
                        account: email,
                        state: AccountState::Active,
                    },
                )
                .await?;
            }
            Command::RemoveAccount { email } => {
                self.schedule.remove_account(&email);
                self.apis.remove(&email);
            }
            Command::ForgetAccount { email } => {
                self.schedule.remove_account(&email);
                self.apis.remove(&email);
                let result = self
                    .store
                    .remove_account(&email)
                    .map(|_| ())
                    .map_err(Error::Store);
                send(
                    updates,
                    Update::Forgotten {
                        account: email,
                        result,
                    },
                )
                .await?;
            }
            Command::Write(write) => {
                let request = write.request;
                let result = self.write(*write).await;
                send(updates, Update::Written { request, result }).await?;
            }
            Command::List(change) => {
                let request = change.request;
                let result = self.list_change(*change).await;
                send(updates, Update::Written { request, result }).await?;
            }
            Command::Activity(activity) => self.schedule.set_activity(activity),
            Command::PollNow(target) => self.schedule.poll_now(&target, now),
        }
        Ok(())
    }

    /// Sends a write with the account's API and stores Google's answer.
    /// Whatever the outcome, the calendar is polled at once, so the store
    /// follows Google even when an answer or the store write failed.
    ///
    /// An insert whose answer was lost (network, 5xx) is sent once more:
    /// the client id makes that safe, and it settles whether the event
    /// exists. Changes and deletes are not repeated after a lost answer
    /// (the API repeats only what Google did not carry out); they send
    /// `If-Match` with the version the user saw, and a 412 comes back as
    /// a conflict, never sent again without it.
    async fn write(&mut self, write: Write) -> Result<(), Error> {
        if !self.apis.contains_key(&write.account) {
            return Err(Error::NotPolled {
                account: write.account,
            });
        }
        let (cal, id) = (write.calendar, write.event_id.clone());
        let mut stored: Vec<(CalendarKey, Value)> = Vec::new();
        let mut result = self.carry_out(&write, &mut stored).await;
        // A conflict that is only the call Google set up for an own write:
        // the write goes once more, on that version.
        if matches!(result, Err(Error::Api(ApiError::Conflict))) && self.call_settled(&write).await
        {
            stored.clear();
            result = self.carry_out(&write, &mut stored).await;
        }
        let key = (cal, id.clone());
        match stored
            .iter()
            .find(|(at, e)| *at == cal && e["id"] == id.as_str())
        {
            Some((_, event)) if asked_for_call(&write.op) => {
                self.calls_pending.insert(key, event.clone());
            }
            Some(_) => {
                self.calls_pending.remove(&key);
            }
            None => {}
        }
        self.schedule.poll_now(
            &Target::Calendar {
                account: write.account.clone(),
                key: cal,
            },
            Instant::now(),
        );
        if let WriteOp::Move { destination, .. } = &write.op {
            self.schedule.poll_now(
                &Target::Calendar {
                    account: write.account.clone(),
                    key: *destination,
                },
                Instant::now(),
            );
        }
        // Done at Google: a store that cannot keep an answer now gets it
        // from the poll just asked for.
        for (at, event) in stored {
            let _ = self.store.put_written(at, event);
        }
        let _ = id;
        result
    }

    /// Changes the account's calendar list at Google. The list is read
    /// again at once whatever the outcome, and the store follows it: a
    /// calendar taken out goes from the store with its events only then,
    /// never on this call's word alone.
    async fn list_change(&mut self, change: ListChange) -> Result<(), Error> {
        let Some(api) = self.apis.get_mut(&change.account) else {
            return Err(Error::NotPolled {
                account: change.account,
            });
        };
        let result = match &change.op {
            ListOp::Pin => {
                let from = jiff::Timestamp::now();
                let to = from + jiff::SignedDuration::from_hours(24);
                match api
                    .others_events(&change.calendar_id, &from.to_string(), &to.to_string())
                    .await
                {
                    Ok(Some(_)) => api
                        .list_insert(&change.calendar_id)
                        .await
                        .map(|_| ())
                        .map_err(Error::Api),
                    Ok(None) => Err(Error::NotShared {
                        calendar_id: change.calendar_id.clone(),
                    }),
                    Err(e) => Err(Error::Api(e)),
                }
            }
            ListOp::Unpin { etag } => api
                .list_delete(&change.calendar_id, etag.clone().map(Etag).as_ref())
                .await
                .map(|_| ())
                .map_err(Error::Api),
            ListOp::DefaultReminders { etag, reminders } => api
                .list_default_reminders(
                    &change.calendar_id,
                    reminders,
                    etag.clone().map(Etag).as_ref(),
                )
                .await
                .map(|_| ())
                .map_err(Error::Api),
        };
        self.schedule
            .poll_now(&Target::Account(change.account), Instant::now());
        result
    }

    /// The writes of `write` at Google; what the store should keep of
    /// their answers goes to `stored`, even when a later step fails.
    async fn carry_out(
        &mut self,
        write: &Write,
        stored: &mut Vec<(CalendarKey, Value)>,
    ) -> Result<(), Error> {
        let (cal, id, send) = (write.calendar, write.event_id.as_str(), write.send);
        let calendar_id = write.calendar_id.as_str();
        match &write.op {
            WriteOp::Insert { body } => {
                let event = self.insert_once(write, id, body).await?;
                stored.push((cal, event));
            }
            WriteOp::Patch { etag, changes } => {
                let mut changes = changes.clone();
                let mut etag = etag.clone();
                if write.answer && self.current(cal, id, etag.clone()).is_none() {
                    let (v, event) = self.read_version(write, id).await?;
                    own_answer_on(&mut changes, &event)?;
                    etag = Some(v.0);
                }
                let event = self
                    .patch_seen(write, id, etag, write.seen.as_ref(), &changes)
                    .await?;
                stored.push((cal, event));
            }
            WriteOp::Delete { etag, gone } => {
                let v = self
                    .version_for(write, id, etag.clone(), write.seen.as_ref())
                    .await?;
                self.api(write)?
                    .delete(calendar_id, id, &v, send)
                    .await
                    .map_err(Error::Api)?;
                stored.push((cal, gone.clone()));
            }
            WriteOp::Move {
                etag,
                destination,
                destination_id,
            } => {
                let v = self
                    .version_for(write, id, etag.clone(), write.seen.as_ref())
                    .await?;
                let event = self
                    .api(write)?
                    .move_event(calendar_id, id, &v, destination_id, send)
                    .await
                    .map_err(Error::Api)?;
                if let Some(to) = Etag::of(&event) {
                    self.record(*destination, id, &[etag.clone(), Some(v.0)], to.0);
                }
                // Gone from here; Google's version is there.
                stored.push((cal, serde_json::json!({"id": id, "status": "cancelled"})));
                stored.push((*destination, event));
            }
            WriteOp::Series {
                master_id,
                master_etag,
                master_changes,
                restore,
                rest,
                carry,
            } => {
                let cut = self
                    .patch_seen(write, master_id, master_etag.clone(), None, master_changes)
                    .await?;
                let cut_version = Etag::of(&cut).map(|e| e.0);
                stored.push((cal, cut));
                if let Some(body) = rest {
                    match self.insert_once(write, id, body).await {
                        Ok(event) => stored.push((cal, event)),
                        Err(error) => {
                            // The series must not stay cut short: whole again.
                            let back = self
                                .patch_seen(write, master_id, cut_version, None, restore)
                                .await;
                            return match back {
                                Ok(event) => {
                                    stored.push((cal, event));
                                    Err(error)
                                }
                                Err(_) => Err(Error::HalfDone {
                                    what: format!(
                                        "the series ends before this event, but its rest could not be created ({error})"
                                    ),
                                }),
                            };
                        }
                    }
                }
                // The instances belong to the new series after a split.
                let (series, known) = match rest {
                    Some(_) => (id, None),
                    None => (master_id.as_str(), master_etag.clone()),
                };
                self.carry(write, series, known, carry, stored).await?;
            }
            WriteOp::Join {
                master_id,
                master_etag,
                restore,
                carry,
            } => {
                let v = self.version_for(write, id, None, None).await?;
                self.api(write)?
                    .delete(calendar_id, id, &v, send)
                    .await
                    .map_err(Error::Api)?;
                stored.push((cal, serde_json::json!({"id": id, "status": "cancelled"})));
                match self
                    .patch_seen(write, master_id, master_etag.clone(), None, restore)
                    .await
                {
                    Ok(event) => stored.push((cal, event)),
                    Err(error) => {
                        return Err(Error::HalfDone {
                            what: format!(
                                "the later series is gone, but the earlier one could not be made whole again ({error})"
                            ),
                        });
                    }
                }
                self.carry(write, master_id, master_etag.clone(), carry, stored)
                    .await?;
            }
        }
        Ok(())
    }

    /// Makes again the changes of instances changed on their own (see
    /// [`WriteOp::Series`]); the instance's version is read first. One
    /// that fails is said, the others still go.
    ///
    /// Changing an instance makes a new version of its series (`series`,
    /// at `known` before): that version is read back and taken as the
    /// poller's own, so the next change of the series (its `Ctrl+Z`)
    /// is no conflict.
    async fn carry(
        &mut self,
        write: &Write,
        series: &str,
        known: Option<String>,
        carry: &[(String, Value)],
        stored: &mut Vec<(CalendarKey, Value)>,
    ) -> Result<(), Error> {
        if carry.is_empty() {
            return Ok(());
        }
        let before = self.current(write.calendar, series, known);
        let mut failed = 0;
        for (instance, changes) in carry {
            match self.patch_of(write, series, instance, changes).await {
                Ok(event) => stored.push((write.calendar, event)),
                Err(_) => failed += 1,
            }
        }
        let calendar_id = write.calendar_id.clone();
        if let Ok(Some(now)) = self.api(write)?.event(&calendar_id, series).await
            && let Some(to) = Etag::of(&now)
        {
            self.record(write.calendar, series, &[before], to.0);
            stored.push((write.calendar, now));
        }
        if failed == 0 {
            Ok(())
        } else {
            Err(Error::HalfDone {
                what: format!(
                    "the series changed, but {failed} event(s) changed on their own lost their own details"
                ),
            })
        }
    }

    fn api(&mut self, write: &Write) -> Result<&mut CalendarApi<T, C>, Error> {
        self.apis
            .get_mut(&write.account)
            .ok_or_else(|| Error::NotPolled {
                account: write.account.clone(),
            })
    }

    /// Creates `body` under `id`; a lost answer is sent once more (the
    /// client id makes that safe).
    async fn insert_once(&mut self, write: &Write, id: &str, body: &Value) -> Result<Value, Error> {
        let (cal, send) = (write.calendar, write.send);
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self
                .api(write)?
                .insert(&write.calendar_id, id, body, send)
                .await
            {
                Ok(event) => {
                    // Undoing it later deletes this version.
                    if let Some(to) = Etag::of(&event) {
                        self.record(cal, id, &[None], to.0);
                    }
                    return Ok(event);
                }
                Err(e) if attempt == 1 && answer_lost(&e) => continue,
                Err(e) => return Err(Error::Api(e)),
            }
        }
    }

    /// Patches `id` at the version the user saw (`etag`, else read and
    /// checked against `seen`).
    async fn patch_seen(
        &mut self,
        write: &Write,
        id: &str,
        etag: Option<String>,
        seen: Option<&EventTime>,
        changes: &Value,
    ) -> Result<Value, Error> {
        let v = self.version_for(write, id, etag.clone(), seen).await?;
        let event = self
            .api(write)?
            .patch(&write.calendar_id, id, &v, changes, write.send)
            .await
            .map_err(Error::Api)?;
        if let Some(to) = Etag::of(&event) {
            self.record(write.calendar, id, &[etag, Some(v.0)], to.0);
        }
        Ok(event)
    }

    /// Patches `instance` of `series` at Google's version.
    async fn patch_of(
        &mut self,
        write: &Write,
        series: &str,
        instance: &str,
        changes: &Value,
    ) -> Result<Value, Error> {
        let current = self.current(write.calendar, instance, None);
        let calendar_id = write.calendar_id.clone();
        let v = version(
            self.api(write)?,
            &calendar_id,
            instance,
            current,
            None,
            Some(series),
        )
        .await?;
        let event = self
            .api(write)?
            .patch(&write.calendar_id, instance, &v, changes, write.send)
            .await
            .map_err(Error::Api)?;
        if let Some(to) = Etag::of(&event) {
            self.record(write.calendar, instance, &[None, Some(v.0)], to.0);
        }
        Ok(event)
    }

    /// Google's version of a generated instance as the user saw it, and the
    /// event.
    async fn read_version(&mut self, write: &Write, id: &str) -> Result<(Etag, Value), Error> {
        let calendar_id = write.calendar_id.clone();
        checked(
            self.api(write)?,
            &calendar_id,
            id,
            write.seen.as_ref(),
            write.series.as_deref(),
        )
        .await
    }

    /// The version to send `If-Match` with: the one the user saw, past
    /// this poller's own later writes; for a generated instance (none of
    /// its own yet) Google's, when it is still at the time `seen`.
    async fn version_for(
        &mut self,
        write: &Write,
        id: &str,
        etag: Option<String>,
        seen: Option<&EventTime>,
    ) -> Result<Etag, Error> {
        let current = self.current(write.calendar, id, etag);
        let calendar_id = write.calendar_id.clone();
        let series = (id == write.event_id)
            .then(|| write.series.clone())
            .flatten();
        version(
            self.api(write)?,
            &calendar_id,
            id,
            current,
            seen,
            series.as_deref(),
        )
        .await
    }

    /// Whether the event `write` is about changed at Google only by the
    /// video call an own write asked for: it is read, and when it is the
    /// version that write made but for the call (and its version, its
    /// time stamp), Google's version is taken as the poller's own. Any
    /// other difference leaves the conflict for the user.
    async fn call_settled(&mut self, write: &Write) -> bool {
        let key = (write.calendar, write.event_id.clone());
        let Some(ours) = self.calls_pending.get(&key).cloned() else {
            return false;
        };
        let calendar_id = write.calendar_id.clone();
        let Ok(api) = self.api(write) else {
            return false;
        };
        let Ok(Some(now)) = api.event(&calendar_id, &write.event_id).await else {
            return false;
        };
        let but_the_call = |e: &Value| {
            let mut e = e.clone();
            if let Some(m) = e.as_object_mut() {
                for k in ["etag", "updated", "conferenceData", "hangoutLink"] {
                    m.remove(k);
                }
            }
            e
        };
        let (Some(from), Some(to)) = (Etag::of(&ours), Etag::of(&now)) else {
            return false;
        };
        if but_the_call(&ours) != but_the_call(&now) || call_is_pending(&now) {
            return false;
        }
        self.calls_pending.remove(&key);
        self.record(write.calendar, &write.event_id, &[Some(from.0)], to.0);
        true
    }

    /// `etag` past the poller's own writes that started from it.
    fn current(&self, cal: CalendarKey, id: &str, etag: Option<String>) -> Option<String> {
        let Some(edges) = self.own_versions.get(&(cal, id.to_owned())) else {
            return etag;
        };
        let mut etag = etag;
        // Each edge at most once: a cycle cannot loop.
        for _ in 0..edges.len() {
            match edges.iter().rev().find(|(from, _)| *from == etag) {
                Some((_, to)) if etag.as_deref() != Some(to.as_str()) => etag = Some(to.clone()),
                _ => break,
            }
        }
        etag
    }

    /// The write on `id` that started from each of `from` made `to`.
    fn record(&mut self, cal: CalendarKey, id: &str, from: &[Option<String>], to: String) {
        let edges = self.own_versions.entry((cal, id.to_owned())).or_default();
        for f in from {
            if f.as_deref() != Some(to.as_str()) {
                edges.retain(|(old, _)| old != f);
                edges.push((f.clone(), to.clone()));
            }
        }
    }

    /// The account's calendars the store already has, so polling starts
    /// before the calendar list is read; first the account itself, with
    /// the client it signed in with when it just did.
    fn known_calendars(
        &mut self,
        email: &str,
        client: Option<&AccountClient>,
    ) -> Result<Vec<(CalendarKey, String)>, Error> {
        match client {
            Some(client) => self.store.set_account_client(email, client)?,
            None => self.store.add_account(email)?,
        }
        Ok(self
            .store
            .calendars()?
            .into_iter()
            .filter(|c| c.account == email)
            .map(|c| (c.key, c.entry.id))
            .collect())
    }

    /// Runs one step and reports it; `Err` when the app no longer listens.
    async fn step(&mut self, work: Work, updates: &Sender<Update>) -> Result<(), ()> {
        let account = match &work {
            Work::CalendarList { account } | Work::Calendar { account, .. } => account.clone(),
        };
        let Some(api) = self.apis.get_mut(&account) else {
            // Cannot happen: accounts enter the schedule with their API.
            self.schedule.remove_account(&account);
            return Ok(());
        };
        let before = self.schedule.account_state(&account).cloned();
        let update = match work {
            Work::CalendarList { .. } => {
                let result = sync_calendar_list(&mut self.store, &account, api).await;
                let now = Instant::now();
                match result {
                    Ok(list) => {
                        let calendars = list
                            .calendars
                            .iter()
                            .map(|(key, entry)| (*key, entry.id.clone()));
                        self.schedule.list_synced(&account, calendars, now);
                        Update::CalendarList {
                            account: account.clone(),
                            list,
                        }
                    }
                    Err(error) => {
                        self.schedule.list_failed(&account, &error, now);
                        Update::Failed {
                            account: account.clone(),
                            calendar: None,
                            error,
                            changed: false,
                        }
                    }
                }
            }
            Work::Calendar {
                key, calendar_id, ..
            } => {
                let result = sync_calendar(&mut self.store, api, key, &calendar_id).await;
                let now = Instant::now();
                match result {
                    Ok(outcome) => {
                        self.schedule.calendar_synced(&account, key, &outcome, now);
                        Update::Pass {
                            account: account.clone(),
                            calendar: key,
                            outcome,
                        }
                    }
                    Err(FailedPass { error, changed }) => {
                        self.schedule.calendar_failed(&account, key, &error, now);
                        Update::Failed {
                            account: account.clone(),
                            calendar: Some(key),
                            error,
                            changed,
                        }
                    }
                }
            }
        };
        let worked = !matches!(update, Update::Failed { .. });
        send(updates, update).await?;
        if worked && let Some(refresh) = self.unnoted.remove(&account) {
            let account = account.clone();
            send(updates, Update::TokenWorked { account, refresh }).await?;
        }
        let after = self.schedule.account_state(&account).cloned();
        if let Some(state) = after.filter(|after| !same_state(before.as_ref(), after)) {
            send(updates, Update::Account { account, state }).await?;
        }
        Ok(())
    }
}

/// Whether the state is unchanged in kind (an unreachable account's next
/// retry moving is not news).
fn same_state(before: Option<&AccountState>, after: &AccountState) -> bool {
    before.is_some_and(|before| std::mem::discriminant(before) == std::mem::discriminant(after))
}

/// The version to send `If-Match` with: `known`, or for a generated
/// instance (no version of its own yet) the one Google has now, when the
/// instance is still at the time the user saw (`seen`); one changed
/// elsewhere since is a conflict.
async fn version<T: Transport, C: Credentials>(
    api: &mut CalendarApi<T, C>,
    calendar_id: &str,
    event_id: &str,
    known: Option<String>,
    seen: Option<&EventTime>,
    series: Option<&str>,
) -> Result<Etag, Error> {
    if let Some(etag) = known {
        return Ok(Etag(etag));
    }
    Ok(checked(api, calendar_id, event_id, seen, series).await?.0)
}

/// Puts the own entry of the answer in `changes` among the attendees `event`
/// has at Google.
fn own_answer_on(changes: &mut Value, event: &Value) -> Result<(), Error> {
    let conflict = || Error::Api(ApiError::Conflict);
    // A list Google cut short cannot be sent back.
    if event["attendeesOmitted"] == true {
        return Err(conflict());
    }
    let is_own = |a: &Value| a["self"] == true;
    let mine = changes["attendees"]
        .as_array()
        .and_then(|l| l.iter().find(|a| is_own(a)))
        .cloned()
        .ok_or_else(conflict)?;
    let mut list = event["attendees"].as_array().cloned().unwrap_or_default();
    let own = list.iter_mut().find(|a| is_own(a)).ok_or_else(conflict)?;
    *own = mine;
    changes["attendees"] = Value::Array(list);
    Ok(())
}

/// The event `event_id` as Google has it, with its version: at `seen` and of
/// `series` still, or a conflict.
async fn checked<T: Transport, C: Credentials>(
    api: &mut CalendarApi<T, C>,
    calendar_id: &str,
    event_id: &str,
    seen: Option<&EventTime>,
    series: Option<&str>,
) -> Result<(Etag, Value), Error> {
    let event = api
        .event(calendar_id, event_id)
        .await?
        .filter(|e| e["status"] != "cancelled")
        .ok_or(Error::Api(ApiError::NotFound))?;
    if let (Some(series), Some(of)) = (series, event["recurringEventId"].as_str())
        && series != of
    {
        return Err(Error::Api(ApiError::Conflict));
    }
    if let Some(seen) = seen {
        let now = match crate::event::Change::from_google(event.clone(), None) {
            Ok(crate::event::Change::Upsert(e)) => Some(e.time),
            _ => None,
        };
        let instants = |t: &EventTime| match t {
            EventTime::Timed { start, end, .. } => (Some((*start, *end)), None),
            EventTime::AllDay { start, end } => (None, Some((*start, *end))),
        };
        if now.as_ref().map(instants) != Some(instants(seen)) {
            return Err(Error::Api(ApiError::Conflict));
        }
    }
    let etag = Etag::of(&event)
        .ok_or_else(|| Error::Api(ApiError::BadResponse("an event without an etag".into())))?;
    Ok((etag, event))
}

/// Whether a write may have been carried out although no answer said so.
fn answer_lost(e: &crate::google::ApiError) -> bool {
    use crate::google::ApiError;
    matches!(e, ApiError::Network(_))
        || matches!(e, ApiError::Google { status, .. } if *status >= 500)
}

async fn send(updates: &Sender<Update>, update: Update) -> Result<(), ()> {
    updates.send(update).await.map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use super::*;
    use crate::google::{ApiError, RetryPolicy};
    use crate::sync::fake::*;

    type Commands = Sender<Command<Arc<FakeGoogle>, FakeCredentials>>;

    /// Intervals so long that only what is due at once runs: every poll
    /// in these tests is asked for.
    fn config() -> PollConfig {
        let hour = Duration::from_secs(3600);
        PollConfig {
            focused: hour,
            background: hour,
            calendar_list: hour,
            slow: hour,
            retry_first: hour,
            retry_max: hour,
            unreachable_first: hour,
            unreachable_max: hour,
        }
    }

    fn start() -> (Commands, Receiver<Update>, JoinHandle<()>) {
        let (commands, command_rx) = async_channel::unbounded();
        let (update_tx, updates) = async_channel::unbounded();
        let poller = Poller::new(store(), config(), Activity::Focused);
        let handle = thread::spawn(move || block_on(poller.run(command_rx, update_tx)));
        (commands, updates, handle)
    }

    fn add(commands: &Commands, google: &Arc<FakeGoogle>, credentials: FakeCredentials) {
        let api =
            CalendarApi::new(Arc::clone(google), credentials).with_retry(RetryPolicy::IMMEDIATE);
        commands
            .send_blocking(Command::AddAccount {
                email: ACCOUNT.into(),
                api,
                client: None,
            })
            .unwrap();
    }

    /// The next update, or a panic after 5 s.
    fn next(updates: &Receiver<Update>) -> Update {
        block_on(future::or(
            async { Some(updates.recv().await.unwrap()) },
            async {
                Timer::after(Duration::from_secs(5)).await;
                None
            },
        ))
        .expect("no update within 5 s")
    }

    /// The next write's answer, past the polls it set off.
    fn written(updates: &Receiver<Update>) -> Update {
        loop {
            let update = next(updates);
            if matches!(update, Update::Written { .. }) {
                return update;
            }
        }
    }

    /// The next `n` updates.
    fn take(updates: &Receiver<Update>, n: usize) -> Vec<Update> {
        (0..n).map(|_| next(updates)).collect()
    }

    fn passes(updates: &[Update]) -> Vec<(bool, bool)> {
        let mut passes: Vec<_> = updates
            .iter()
            .filter_map(|u| match u {
                Update::Pass {
                    outcome: PassOutcome::Synced(stats),
                    ..
                } => Some((stats.full, stats.changed())),
                _ => None,
            })
            .collect();
        passes.sort();
        passes
    }

    fn stop(commands: Commands, handle: JoinHandle<()>) {
        drop(commands);
        handle.join().unwrap();
    }

    /// The account's calendar and the holiday calendar, one event in the
    /// first. `online` switches the network.
    fn google(online: Arc<Mutex<bool>>) -> Arc<FakeGoogle> {
        FakeGoogle::new(move |r| {
            if !*online.lock().unwrap() {
                return offline();
            }
            match r.path.as_str() {
                "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT, HOLIDAYS])),
                path if path.ends_with("/events") => {
                    let items = match (path.contains("holiday"), r.param("syncToken")) {
                        (false, None) => vec![timed(
                            "a",
                            "2026-11-16T09:00:00+01:00",
                            "2026-11-16T10:00:00+01:00",
                        )],
                        _ => vec![],
                    };
                    ok(last_page(items, "s1"))
                }
                other => panic!("unexpected request {other}"),
            }
        })
    }

    #[test]
    fn a_token_whose_client_nobody_noted_is_reported_once_it_works() {
        let (commands, updates, handle) = start();
        let google = google(Arc::new(Mutex::new(true)));
        let with = |id: &str, revoked| FakeCredentials {
            unnoted: Some(RefreshToken::new("r").issued_to(id)),
            revoked,
            ..FakeCredentials::default()
        };
        // Until the account's state is news (refused) or the token works.
        let worked = || {
            loop {
                match next(&updates) {
                    Update::TokenWorked { refresh, .. } => {
                        break refresh.client_id().map(Into::into);
                    }
                    Update::Account {
                        state: AccountState::NeedsSignIn,
                        ..
                    } => break None::<String>,
                    _ => {}
                }
            }
        };
        add(&commands, &google, with("not its own", true));
        assert_eq!(worked(), None);
        add(&commands, &google, with("its own", false));
        assert_eq!(worked().as_deref(), Some("its own"));
        stop(commands, handle);
    }

    #[test]
    fn an_account_that_just_signed_in_keeps_its_client_in_the_store() {
        let dir =
            std::env::temp_dir().join(format!("calzero-poller-client-{}", std::process::id()));
        let path = dir.join("calzero.sqlite3");
        let (commands, command_rx) = async_channel::unbounded();
        let (update_tx, updates) = async_channel::unbounded();
        let poller = Poller::new(Store::open(&path).unwrap(), config(), Activity::Focused);
        let handle = thread::spawn(move || block_on(poller.run(command_rx, update_tx)));
        let google = google(Arc::new(Mutex::new(true)));
        let client = AccountClient {
            kind: crate::auth::ClientKind::Workspace,
            hosted_domain: Some("work.example".into()),
        };
        commands
            .send_blocking(Command::AddAccount {
                email: ACCOUNT.into(),
                api: CalendarApi::new(Arc::clone(&google), FakeCredentials::default())
                    .with_retry(RetryPolicy::IMMEDIATE),
                client: Some(client.clone()),
            })
            .unwrap();
        assert!(matches!(next(&updates), Update::Account { .. }));
        stop(commands, handle);
        let stored = Store::open(&path).unwrap().account_clients().unwrap();
        assert_eq!(stored.get(ACCOUNT), Some(&client));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_account_is_polled_and_each_step_reported() {
        let google = google(Arc::new(Mutex::new(true)));
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());

        let first = take(&updates, 4);
        assert!(matches!(
            &first[0],
            Update::Account {
                state: AccountState::Active,
                ..
            }
        ));
        let Update::CalendarList { list, .. } = &first[1] else {
            panic!("expected the calendar list, got {:?}", first[1]);
        };
        assert_eq!(list.calendars.len(), 2);
        // Full passes; only the account's calendar had an event.
        assert_eq!(passes(&first), [(true, false), (true, true)]);

        commands
            .send_blocking(Command::PollNow(Target::All))
            .unwrap();
        let second = take(&updates, 3);
        assert!(matches!(second[0], Update::CalendarList { .. }));
        assert_eq!(
            passes(&second),
            [(false, false), (false, false)],
            "incremental passes that changed nothing"
        );
        stop(commands, handle);
    }

    #[test]
    fn an_offline_account_is_reported_and_comes_back_on_request() {
        let online = Arc::new(Mutex::new(false));
        let google = google(Arc::clone(&online));
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());

        let first = take(&updates, 3);
        assert!(matches!(
            &first[1],
            Update::Failed {
                calendar: None,
                error: Error::Api(ApiError::Network(_)),
                ..
            }
        ));
        assert!(matches!(
            &first[2],
            Update::Account {
                state: AccountState::Unreachable { failures: 1, .. },
                ..
            }
        ));
        // Nothing more is tried during the backoff: the calendars the
        // store did not know yet were never reached.
        assert_eq!(google.requests().len(), 1);

        *online.lock().unwrap() = true;
        commands
            .send_blocking(Command::PollNow(Target::Account(ACCOUNT.into())))
            .unwrap();
        let back = take(&updates, 2);
        assert!(matches!(back[0], Update::CalendarList { .. }));
        assert!(matches!(
            back[1],
            Update::Account {
                state: AccountState::Active,
                ..
            }
        ));
        assert_eq!(passes(&take(&updates, 2)).len(), 2);
        stop(commands, handle);
    }

    #[test]
    fn a_revoked_account_waits_for_a_new_sign_in() {
        let google = google(Arc::new(Mutex::new(true)));
        let (commands, updates, handle) = start();
        let revoked = FakeCredentials {
            revoked: true,
            ..FakeCredentials::default()
        };
        add(&commands, &google, revoked);
        let first = take(&updates, 3);
        assert!(matches!(
            &first[2],
            Update::Account {
                state: AccountState::NeedsSignIn,
                ..
            }
        ));

        // A refresh does not wake it; a new sign-in does.
        commands
            .send_blocking(Command::PollNow(Target::All))
            .unwrap();
        add(&commands, &google, FakeCredentials::default());
        assert!(matches!(
            next(&updates),
            Update::Account {
                state: AccountState::Active,
                ..
            }
        ));
        assert!(matches!(next(&updates), Update::CalendarList { .. }));
        assert_eq!(
            google
                .requests()
                .iter()
                .filter(|r| r.path == "/users/me/calendarList")
                .count(),
            1,
            "nothing was sent with the revoked sign-in"
        );
        stop(commands, handle);
    }

    #[test]
    fn a_removed_account_is_no_longer_polled() {
        let google = google(Arc::new(Mutex::new(true)));
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());
        take(&updates, 4);
        commands
            .send_blocking(Command::RemoveAccount {
                email: ACCOUNT.into(),
            })
            .unwrap();
        commands
            .send_blocking(Command::PollNow(Target::All))
            .unwrap();
        let requests = google.requests().len();
        stop(commands, handle);
        assert_eq!(google.requests().len(), requests);
        assert!(updates.try_recv().is_err(), "no update after the removal");
    }

    #[test]
    fn a_forgotten_account_stops_and_its_data_goes() {
        let google = google(Arc::new(Mutex::new(true)));
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());
        take(&updates, 4);
        commands
            .send_blocking(Command::ForgetAccount {
                email: ACCOUNT.into(),
            })
            .unwrap();
        assert!(matches!(
            next(&updates),
            Update::Forgotten { ref account, result: Ok(()) } if account == ACCOUNT
        ));
        let requests = google.requests().len();
        commands
            .send_blocking(Command::PollNow(Target::All))
            .unwrap();

        // Signed in again, it starts from nothing: full passes, as on the
        // first sign-in, because no sync token survived.
        add(&commands, &google, FakeCredentials::default());
        let again = take(&updates, 4);
        assert_eq!(passes(&again), [(true, false), (true, true)]);
        assert_eq!(
            google.requests().len(),
            requests + 3,
            "nothing was polled between the sign-out and the sign-in"
        );
        stop(commands, handle);
    }

    #[test]
    fn a_readable_calendar_is_pinned_and_taken_out_again_on_the_users_word() {
        let google = google(Arc::new(Mutex::new(true)));
        google.answer_writes(|w| {
            Ok(crate::google::Response {
                status: if w.method.as_str() == "DELETE" {
                    204
                } else {
                    200
                },
                body: String::new(),
                retry_after: None,
            })
        });
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());
        take(&updates, 4);
        let friend = "friend@example.com";
        let change = |request, op| {
            Command::List(Box::new(ListChange {
                request,
                account: ACCOUNT.into(),
                calendar_id: friend.into(),
                op,
            }))
        };
        // Nothing is sent before a command: sync only reads.
        assert!(google.sent.lock().unwrap().is_empty());

        commands.send_blocking(change(1, ListOp::Pin)).unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 1,
                result: Ok(())
            }
        ));
        commands
            .send_blocking(change(
                2,
                ListOp::Unpin {
                    etag: Some("\"9\"".into()),
                },
            ))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 2,
                result: Ok(())
            }
        ));
        let sent = google.sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].method.as_str(), "POST");
        assert!(sent[0].url.ends_with("/users/me/calendarList"));
        assert!(sent[0].body.as_deref().unwrap().contains(friend));
        assert_eq!(sent[1].method.as_str(), "DELETE");
        assert!(
            sent[1]
                .url
                .ends_with(&format!("/users/me/calendarList/{friend}"))
        );
        assert_eq!(sent[1].if_match.as_deref(), Some("\"9\""));
        drop(sent);
        stop(commands, handle);
    }

    #[test]
    fn a_calendar_with_only_free_busy_shared_is_not_pinned() {
        let google = FakeGoogle::new(|r| match r.path.as_str() {
            "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT])),
            "/calendars/friend@example.com/events" => status(403, "forbidden"),
            path if path.ends_with("/events") => ok(last_page(vec![], "s1")),
            other => panic!("unexpected request {other}"),
        });
        // No write handler: a write would fail the test.
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());
        take(&updates, 3);
        commands
            .send_blocking(Command::List(Box::new(ListChange {
                request: 5,
                account: ACCOUNT.into(),
                calendar_id: "friend@example.com".into(),
                op: ListOp::Pin,
            })))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 5,
                result: Err(Error::NotShared { .. })
            }
        ));
        assert!(google.sent.lock().unwrap().is_empty());
        stop(commands, handle);
    }

    #[test]
    fn an_insert_is_sent_with_its_id_and_lands_in_the_store() {
        let google = google(Arc::new(Mutex::new(true)));
        google.answer_writes(|w| {
            let mut event: serde_json::Value =
                serde_json::from_str(w.body.as_deref().unwrap()).unwrap();
            event["status"] = "confirmed".into();
            event["etag"] = "\"1\"".into();
            ok(event)
        });
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());
        let first = take(&updates, 4);
        let Update::CalendarList { list, .. } = &first[1] else {
            panic!("expected the calendar list");
        };
        let (calendar, entry) = list
            .calendars
            .iter()
            .find(|(_, e)| e.id == ACCOUNT)
            .cloned()
            .unwrap();
        let insert = |request, account: &str| {
            Command::Write(Box::new(Write {
                request,
                account: account.into(),
                calendar,
                calendar_id: entry.id.clone(),
                event_id: "abcdefghij".into(),
                op: WriteOp::Insert {
                    body: serde_json::json!({"summary": "new",
                    "start": {"dateTime": "2026-11-17T09:00:00+01:00"},
                    "end": {"dateTime": "2026-11-17T09:30:00+01:00"}}),
                },
                send: SendUpdates::None,
                seen: None,
                series: None,
                answer: false,
            }))
        };
        commands.send_blocking(insert(7, ACCOUNT)).unwrap();
        assert!(matches!(
            next(&updates),
            Update::Written {
                request: 7,
                result: Ok(())
            }
        ));
        assert!(
            google.sent.lock().unwrap()[0]
                .url
                .contains("sendUpdates=none")
        );

        // An account that is not polled gets nothing sent.
        commands
            .send_blocking(insert(8, "other@example.com"))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 8,
                result: Err(Error::NotPolled { .. })
            }
        ));
        assert_eq!(google.sent.lock().unwrap().len(), 1);
        stop(commands, handle);
    }

    #[test]
    fn an_insert_whose_answer_was_lost_is_sent_once_more() {
        let google = google(Arc::new(Mutex::new(true)));
        let mut answered = 0;
        google.answer_writes(move |w| {
            answered += 1;
            if answered == 1 {
                return offline();
            }
            let mut event: serde_json::Value =
                serde_json::from_str(w.body.as_deref().unwrap()).unwrap();
            event["status"] = "confirmed".into();
            ok(event)
        });
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());
        let first = take(&updates, 4);
        let Update::CalendarList { list, .. } = &first[1] else {
            panic!("expected the calendar list");
        };
        let (calendar, entry) = list.calendars[0].clone();
        commands
            .send_blocking(Command::Write(Box::new(Write {
                request: 1,
                account: ACCOUNT.into(),
                calendar,
                calendar_id: entry.id.clone(),
                event_id: "abcdefghij".into(),
                op: WriteOp::Insert {
                    body: serde_json::json!({"summary": "x",
                    "start": {"dateTime": "2026-11-17T09:00:00+01:00"},
                    "end": {"dateTime": "2026-11-17T09:30:00+01:00"}}),
                },
                send: SendUpdates::None,
                seen: None,
                series: None,
                answer: false,
            })))
            .unwrap();
        assert!(matches!(
            next(&updates),
            Update::Written {
                request: 1,
                result: Ok(())
            }
        ));
        let sent = google.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 2, "sent again with the same id");
        assert_eq!(sent[0].body, sent[1].body);
        // The calendar is polled at once after the write.
        assert!(matches!(next(&updates), Update::Pass { .. }));
        stop(commands, handle);
    }

    #[test]
    fn changes_send_the_version_seen_and_follow_their_own_versions() {
        let google = FakeGoogle::new(|r| match r.path.as_str() {
            "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT])),
            path if path.ends_with("/events") => ok(last_page(
                vec![timed(
                    "a",
                    "2026-11-16T09:00:00+01:00",
                    "2026-11-16T10:00:00+01:00",
                )],
                "s1",
            )),
            // A generated instance, read for its version.
            path if path.ends_with("/events/s_20261117T080000Z") => {
                let mut e = timed(
                    "s_20261117T080000Z",
                    "2026-11-17T09:00:00+01:00",
                    "2026-11-17T10:00:00+01:00",
                );
                e["etag"] = "\"i1\"".into();
                ok(e)
            }
            other => panic!("unexpected request {other}"),
        });
        let mut version = 1;
        google.answer_writes(move |w| match (w.method.as_str(), w.if_match.as_deref()) {
            (_, Some("\"elsewhere\"")) => status(412, "conditionNotMet"),
            ("PATCH", Some(_)) => {
                version += 1;
                let mut e: serde_json::Value =
                    serde_json::from_str(w.body.as_deref().unwrap()).unwrap();
                e["id"] = "a".into();
                e["status"] = "confirmed".into();
                e["etag"] = format!("\"{version}\"").into();
                e["start"] = serde_json::json!({"dateTime": "2026-11-16T11:00:00+01:00"});
                e["end"] = serde_json::json!({"dateTime": "2026-11-16T12:00:00+01:00"});
                ok(e)
            }
            ("DELETE", Some(_)) => ok(serde_json::json!({})),
            other => panic!("unexpected write {other:?}"),
        });
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());
        let first = take(&updates, 3);
        let Update::CalendarList { list, .. } = &first[1] else {
            panic!("expected the calendar list");
        };
        let (calendar, entry) = list.calendars[0].clone();
        let write = |request, event_id: &str, op| {
            Command::Write(Box::new(Write {
                request,
                account: ACCOUNT.into(),
                calendar,
                calendar_id: entry.id.clone(),
                event_id: event_id.into(),
                op,
                send: SendUpdates::None,
                seen: None,
                series: None,
                answer: false,
            }))
        };
        let patch = |etag: Option<&str>| WriteOp::Patch {
            etag: etag.map(str::to_owned),
            changes: serde_json::json!({"summary": "moved"}),
        };
        let if_match = |n: usize| google.sent.lock().unwrap()[n].if_match.clone();

        // Two changes made on the version the user saw ("1"): the second
        // goes out on the version the first one made.
        commands
            .send_blocking(write(1, "a", patch(Some("\"1\""))))
            .unwrap();
        commands
            .send_blocking(write(2, "a", patch(Some("\"1\""))))
            .unwrap();
        for request in [1, 2] {
            let Update::Written { request: r, result } = written(&updates) else {
                unreachable!()
            };
            assert_eq!((r, result.is_ok()), (request, true));
        }
        assert_eq!(if_match(0).as_deref(), Some("\"1\""));
        assert_eq!(if_match(1).as_deref(), Some("\"2\""));

        // A version changed elsewhere is a conflict, not sent again.
        commands
            .send_blocking(write(3, "a", patch(Some("\"elsewhere\""))))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 3,
                result: Err(Error::Api(ApiError::Conflict))
            }
        ));
        assert_eq!(google.sent.lock().unwrap().len(), 3);

        // A generated instance: its version is read first.
        commands
            .send_blocking(write(4, "s_20261117T080000Z", patch(None)))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 4,
                result: Ok(())
            }
        ));
        assert_eq!(if_match(3).as_deref(), Some("\"i1\""));

        // A delete of what the user saw goes out on the newest own version.
        commands
            .send_blocking(write(
                5,
                "a",
                WriteOp::Delete {
                    etag: Some("\"1\"".into()),
                    gone: serde_json::json!({"id": "a", "status": "cancelled"}),
                },
            ))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 5,
                result: Ok(())
            }
        ));
        assert_eq!(if_match(4).as_deref(), Some("\"3\""));
        assert!(
            google
                .sent
                .lock()
                .unwrap()
                .iter()
                .all(|w| w.url.contains("sendUpdates=none")),
            "every write says whom to tell"
        );
        stop(commands, handle);
    }

    #[test]
    fn a_split_creates_the_rest_only_after_the_cut_and_undoes_the_cut_when_it_cannot() {
        let google = FakeGoogle::new(|r| match r.path.as_str() {
            "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT])),
            path if path.ends_with("/events") => ok(last_page(vec![], "s1")),
            // The instance was moved elsewhere to 10:00 since the user saw it.
            path if path.ends_with("/events/m_20261117T080000Z") => {
                let mut e = timed(
                    "m_20261117T080000Z",
                    "2026-11-17T10:00:00+01:00",
                    "2026-11-17T11:00:00+01:00",
                );
                e["recurringEventId"] = "m".into();
                ok(e)
            }
            other => panic!("unexpected request {other}"),
        });
        google.answer_writes(|w| match (w.method.as_str(), w.if_match.as_deref()) {
            ("PATCH", Some("\"stale\"")) => status(412, "conditionNotMet"),
            ("PATCH", Some("\"m1\"")) => ok(serde_json::json!({"id": "m", "etag": "\"m2\"",
                "status": "confirmed", "recurrence": ["RRULE:FREQ=DAILY;UNTIL=20261116T225959Z"],
                "start": {"dateTime": "2026-11-01T09:00:00+01:00"},
                "end": {"dateTime": "2026-11-01T10:00:00+01:00"}})),
            ("PATCH", Some("\"m2\"")) => ok(serde_json::json!({"id": "m", "etag": "\"m3\"",
                "status": "confirmed", "recurrence": ["RRULE:FREQ=DAILY"],
                "start": {"dateTime": "2026-11-01T09:00:00+01:00"},
                "end": {"dateTime": "2026-11-01T10:00:00+01:00"}})),
            ("POST", None) => status(400, "invalid"),
            other => panic!("unexpected write {other:?}"),
        });
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());
        let first = take(&updates, 3);
        let Update::CalendarList { list, .. } = &first[1] else {
            panic!("expected the calendar list");
        };
        let (calendar, entry) = list.calendars[0].clone();
        let split = |request, master_etag: &str| {
            Command::Write(Box::new(Write {
                request,
                account: ACCOUNT.into(),
                calendar,
                calendar_id: entry.id.clone(),
                event_id: "abcdefghij".into(),
                op: WriteOp::Series {
                    master_id: "m".into(),
                    master_etag: Some(master_etag.into()),
                    master_changes: serde_json::json!({"recurrence": ["RRULE:FREQ=DAILY;UNTIL=20261116T225959Z"]}),
                    restore: serde_json::json!({"recurrence": ["RRULE:FREQ=DAILY"]}),
                    rest: Some(serde_json::json!({"summary": "rest"})),
                    carry: Vec::new(),
                },
                send: SendUpdates::None,
                seen: None,
                series: None,
                answer: false,
            }))
        };
        let sent = || google.sent.lock().unwrap().clone();

        // The master changed elsewhere: a conflict, and no new series.
        commands.send_blocking(split(1, "\"stale\"")).unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 1,
                result: Err(Error::Api(ApiError::Conflict))
            }
        ));
        assert_eq!(sent().len(), 1);

        // The rest cannot be created: the master is made whole again, on
        // the version the cut made.
        commands.send_blocking(split(2, "\"m1\"")).unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 2,
                result: Err(Error::Api(_))
            }
        ));
        let sent_now = sent();
        assert_eq!(sent_now.len(), 4);
        assert_eq!(sent_now[2].method.as_str(), "POST");
        assert_eq!(sent_now[3].if_match.as_deref(), Some("\"m2\""));
        assert!(
            sent_now[3]
                .body
                .as_deref()
                .unwrap()
                .contains("FREQ=DAILY\"")
        );

        // An instance changed elsewhere since the user saw it at 09:00.
        let seen = |h: i8| {
            let at = |h: i8| {
                jiff::civil::date(2026, 11, 17)
                    .at(h, 0, 0, 0)
                    .to_zoned(jiff::tz::TimeZone::get("Europe/Prague").unwrap())
                    .unwrap()
                    .timestamp()
            };
            EventTime::Timed {
                start: at(h),
                end: at(h + 1),
                start_zone: None,
                end_zone: None,
            }
        };
        commands
            .send_blocking(Command::Write(Box::new(Write {
                request: 3,
                account: ACCOUNT.into(),
                calendar,
                calendar_id: entry.id.clone(),
                event_id: "m_20261117T080000Z".into(),
                op: WriteOp::Patch {
                    etag: None,
                    changes: serde_json::json!({"summary": "x"}),
                },
                send: SendUpdates::None,
                seen: Some(seen(9)),
                series: None,
                answer: false,
            })))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 3,
                result: Err(Error::Api(ApiError::Conflict))
            }
        ));
        assert_eq!(sent().len(), 4, "nothing written over it");

        // At the time seen, but of the series' other part.
        commands
            .send_blocking(Command::Write(Box::new(Write {
                request: 4,
                account: ACCOUNT.into(),
                calendar,
                calendar_id: entry.id.clone(),
                event_id: "m_20261117T080000Z".into(),
                op: WriteOp::Patch {
                    etag: None,
                    changes: serde_json::json!({"summary": "x"}),
                },
                send: SendUpdates::None,
                seen: Some(seen(10)),
                series: Some("m_R20261117T080000".into()),
                answer: false,
            })))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 4,
                result: Err(Error::Api(ApiError::Conflict))
            }
        ));
        assert_eq!(sent().len(), 4, "nothing written to the other part");
        stop(commands, handle);
    }

    #[test]
    fn an_own_answer_goes_on_the_attendees_google_has() {
        let me = |answer: &str| serde_json::json!({"email": "me@x", "self": true, "responseStatus": answer});
        let guest =
            |id: &str, answer: &str| serde_json::json!({"email": id, "responseStatus": answer});
        let mut changes =
            serde_json::json!({"attendees": [me("declined"), guest("gone@x", "needsAction")]});
        let mut event =
            serde_json::json!({"attendees": [guest("new@x", "accepted"), me("accepted")]});
        own_answer_on(&mut changes, &event).unwrap();
        assert_eq!(
            changes["attendees"],
            serde_json::json!([guest("new@x", "accepted"), me("declined")])
        );
        event["attendeesOmitted"] = true.into();
        assert!(own_answer_on(&mut changes, &event).is_err());
    }

    #[test]
    fn a_moved_series_makes_its_changed_instances_again_and_keeps_its_own_version() {
        let google = FakeGoogle::new(|r| match r.path.as_str() {
            "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT])),
            path if path.ends_with("/events") => ok(last_page(vec![], "s1")),
            path if path.ends_with("/events/m_20261118T081500Z") => {
                let mut e = timed(
                    "m_20261118T081500Z",
                    "2026-11-18T09:15:00+01:00",
                    "2026-11-18T10:15:00+01:00",
                );
                e["etag"] = "\"i1\"".into();
                ok(e)
            }
            // The series after its instance changed: a newer version.
            path if path.ends_with("/events/m") => {
                let mut e = timed(
                    "m",
                    "2026-11-16T09:15:00+01:00",
                    "2026-11-16T10:15:00+01:00",
                );
                e["etag"] = "\"m3\"".into();
                ok(e)
            }
            other => panic!("unexpected request {other}"),
        });
        google.answer_writes(|w| {
            let mut e: serde_json::Value =
                serde_json::from_str(w.body.as_deref().unwrap()).unwrap();
            e["status"] = "confirmed".into();
            e["start"] = serde_json::json!({"dateTime": "2026-11-16T09:15:00+01:00"});
            e["end"] = serde_json::json!({"dateTime": "2026-11-16T10:15:00+01:00"});
            match w.if_match.as_deref() {
                Some("\"m1\"") => {
                    e["id"] = "m".into();
                    e["etag"] = "\"m2\"".into();
                }
                Some("\"i1\"") => {
                    e["id"] = "m_20261118T081500Z".into();
                    e["etag"] = "\"i2\"".into();
                }
                Some("\"m3\"") => {
                    e["id"] = "m".into();
                    e["etag"] = "\"m4\"".into();
                }
                other => panic!("unexpected If-Match {other:?}"),
            }
            ok(e)
        });
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());
        let first = take(&updates, 3);
        let Update::CalendarList { list, .. } = &first[1] else {
            panic!("expected the calendar list");
        };
        let (calendar, entry) = list.calendars[0].clone();
        let write = |request, op| {
            Command::Write(Box::new(Write {
                request,
                account: ACCOUNT.into(),
                calendar,
                calendar_id: entry.id.clone(),
                event_id: "m".into(),
                op,
                send: SendUpdates::None,
                seen: None,
                series: None,
                answer: false,
            }))
        };
        commands
            .send_blocking(write(
                1,
                WriteOp::Series {
                    master_id: "m".into(),
                    master_etag: Some("\"m1\"".into()),
                    master_changes: serde_json::json!({"start": {"dateTime": "2026-11-16T09:15:00+01:00"}}),
                    restore: serde_json::json!({}),
                    rest: None,
                    carry: vec![(
                        "m_20261118T081500Z".into(),
                        serde_json::json!({"summary": "changed"}),
                    )],
                },
            ))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 1,
                result: Ok(())
            }
        ));
        // Ctrl+Z, based on the version the user saw: it goes out on the
        // series' version after the instance was made again.
        commands
            .send_blocking(write(
                2,
                WriteOp::Patch {
                    etag: Some("\"m1\"".into()),
                    changes: serde_json::json!({"summary": "back"}),
                },
            ))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written {
                request: 2,
                result: Ok(())
            }
        ));
        let sent = google.sent.lock().unwrap().clone();
        let matches: Vec<_> = sent
            .iter()
            .map(|w| w.if_match.clone().unwrap_or_default())
            .collect();
        assert_eq!(matches, ["\"m1\"", "\"i1\"", "\"m3\""]);
        assert!(sent[1].body.as_deref().unwrap().contains("changed"));
        stop(commands, handle);
    }

    #[test]
    fn the_poller_stops_when_the_app_stops_listening() {
        let google = google(Arc::new(Mutex::new(true)));
        let (commands, updates, handle) = start();
        drop(updates);
        add(&commands, &google, FakeCredentials::default());
        handle.join().unwrap();
        assert!(commands.is_closed());
    }

    #[test]
    fn a_closed_command_channel_stops_the_poller_before_due_work() {
        let google = google(Arc::new(Mutex::new(true)));
        let (commands, command_rx) = async_channel::unbounded();
        let (update_tx, updates) = async_channel::unbounded();
        add(&commands, &google, FakeCredentials::default());
        drop(commands);
        let poller = Poller::new(store(), config(), Activity::Focused);
        block_on(poller.run(command_rx, update_tx));
        assert!(
            google.requests().is_empty(),
            "the due list read was not done"
        );
        assert!(matches!(updates.try_recv(), Ok(Update::Account { .. })));
    }

    #[test]
    fn the_poller_future_is_send() {
        fn assert_send<F: Send>(_: F) {}
        let (_commands, command_rx) = async_channel::unbounded();
        let (update_tx, _updates) = async_channel::unbounded();
        let poller: Poller<Arc<FakeGoogle>, FakeCredentials> =
            Poller::new(store(), config(), Activity::Focused);
        assert_send(poller.run(command_rx, update_tx));
    }

    /// An event inserted with a Meet call that Google then set up (a new
    /// version), and deleted again: the delete goes on Google's version
    /// when that is the only change, and is a conflict when the title
    /// changed too.
    fn call_then_delete(title_changed: bool) -> Update {
        let summary = if title_changed { "renamed" } else { "sync" };
        let google = FakeGoogle::new(move |r| match r.path.as_str() {
            "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT])),
            path if path.ends_with("/events") => ok(last_page(vec![], "s1")),
            path if path.ends_with("/events/abcdefghij0123456789uv") => {
                let mut e = timed(
                    "abcdefghij0123456789uv",
                    "2026-11-18T09:00:00+01:00",
                    "2026-11-18T09:30:00+01:00",
                );
                e["summary"] = summary.into();
                e["etag"] = "\"called\"".into();
                e["hangoutLink"] = "https://meet.google.com/abc".into();
                e["conferenceData"] = serde_json::json!({"conferenceId": "abc"});
                ok(e)
            }
            other => panic!("unexpected request {other}"),
        });
        google.answer_writes(|w| match (w.method.as_str(), w.if_match.as_deref()) {
            ("POST", None) => {
                let mut e = timed(
                    "abcdefghij0123456789uv",
                    "2026-11-18T09:00:00+01:00",
                    "2026-11-18T09:30:00+01:00",
                );
                e["summary"] = "sync".into();
                e["etag"] = "\"inserted\"".into();
                // Google answers with the call set up, and still makes a
                // new version a moment later.
                e["conferenceData"] = serde_json::json!({"createRequest": {
                    "requestId": "r1", "status": {"statusCode": "success"}}});
                ok(e)
            }
            ("DELETE", Some("\"called\"")) => ok(serde_json::json!({})),
            ("DELETE", Some(_)) => status(412, "conditionNotMet"),
            other => panic!("unexpected write {other:?}"),
        });
        let (commands, updates, handle) = start();
        add(&commands, &google, FakeCredentials::default());
        let first = take(&updates, 3);
        let Update::CalendarList { list, .. } = &first[1] else {
            panic!("expected the calendar list");
        };
        let (calendar, entry) = list.calendars[0].clone();
        let write = |request, op| {
            Command::Write(Box::new(Write {
                request,
                account: ACCOUNT.into(),
                calendar,
                calendar_id: entry.id.clone(),
                event_id: "abcdefghij0123456789uv".into(),
                op,
                send: SendUpdates::None,
                seen: None,
                series: None,
                answer: false,
            }))
        };
        let mut body = timed(
            "x",
            "2026-11-18T09:00:00+01:00",
            "2026-11-18T09:30:00+01:00",
        );
        body.as_object_mut().unwrap().remove("id");
        body["conferenceData"] = serde_json::json!({"createRequest": {
            "requestId": "r1", "conferenceSolutionKey": {"type": "hangoutsMeet"}}});
        commands
            .send_blocking(write(1, WriteOp::Insert { body }))
            .unwrap();
        assert!(matches!(
            written(&updates),
            Update::Written { result: Ok(()), .. }
        ));
        commands
            .send_blocking(write(
                2,
                WriteOp::Delete {
                    etag: None,
                    gone: serde_json::json!({"id": "abcdefghij0123456789uv", "status": "cancelled"}),
                },
            ))
            .unwrap();
        let done = written(&updates);
        stop(commands, handle);
        done
    }

    #[test]
    fn the_call_google_set_up_for_an_own_write_is_no_conflict() {
        assert!(matches!(
            call_then_delete(false),
            Update::Written { result: Ok(()), .. }
        ));
    }

    #[test]
    fn a_change_beside_the_call_is_still_a_conflict() {
        assert!(matches!(
            call_then_delete(true),
            Update::Written {
                result: Err(Error::Api(ApiError::Conflict)),
                ..
            }
        ));
    }
}
