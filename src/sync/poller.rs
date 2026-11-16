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
use super::{CalendarList, Error, PassOutcome, sync_calendar, sync_calendar_list};
use crate::google::write::SendUpdates;
use crate::google::{CalendarApi, Credentials, Transport};
use crate::store::{CalendarKey, Store};
use serde_json::Value;

/// What the app tells the poller.
pub enum Command<T, C> {
    /// Polls an account signed in with `api`; an account already polled
    /// starts over with it (a new sign-in after a revoked one).
    AddAccount {
        email: String,
        api: CalendarApi<T, C>,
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
    /// Creates an event the user made (see [`Insert`]); answered with
    /// [`Update::Written`]. Sent here so the write uses the account's
    /// credentials and lands in the store between two sync steps.
    Insert(Insert),
    Activity(Activity),
    /// Polls at once: the user asked for a refresh, a push notification
    /// named a calendar, or the network came back.
    PollNow(Target),
}

/// A new event to create at Google.
#[derive(Debug, Clone)]
pub struct Insert {
    /// The app's number for the write, echoed in [`Update::Written`].
    pub request: u64,
    pub account: String,
    pub calendar: CalendarKey,
    pub calendar_id: String,
    /// The client-chosen id ([`crate::google::write::new_event_id`]).
    pub event_id: String,
    pub body: Value,
    pub send: SendUpdates,
}

/// What the poller tells the app.
#[derive(Debug)]
pub enum Update {
    /// An account's calendar list was read and stored.
    CalendarList { account: String, list: CalendarList },
    /// A pass over a calendar ended; the views re-read the store when its
    /// stats say something changed ([`super::PassStats::changed`]).
    Pass {
        account: String,
        calendar: CalendarKey,
        outcome: PassOutcome,
    },
    /// A step failed; `calendar` is `None` for the calendar list. The store
    /// kept what it had.
    Failed {
        account: String,
        calendar: Option<CalendarKey>,
        error: Error,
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
    /// An account asked to be forgotten is no longer polled, and its data
    /// is deleted unless `result` says otherwise.
    Forgotten {
        account: String,
        result: Result<(), Error>,
    },
}

pub struct Poller<T, C> {
    store: Store,
    schedule: Schedule,
    apis: HashMap<String, CalendarApi<T, C>>,
}

impl<T: Transport, C: Credentials> Poller<T, C> {
    pub fn new(store: Store, config: PollConfig, activity: Activity) -> Self {
        Self {
            store,
            schedule: Schedule::new(config, activity),
            apis: HashMap::new(),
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
            Command::AddAccount { email, api } => {
                let calendars = match self.known_calendars(&email) {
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
                            },
                        )
                        .await?;
                        Vec::new()
                    }
                };
                self.schedule.add_account(&email, calendars, now);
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
            Command::Insert(insert) => {
                let request = insert.request;
                let result = self.insert(insert).await;
                send(updates, Update::Written { request, result }).await?;
            }
            Command::Activity(activity) => self.schedule.set_activity(activity),
            Command::PollNow(target) => self.schedule.poll_now(&target, now),
        }
        Ok(())
    }

    /// Sends an insert with the account's API and stores Google's answer.
    /// A lost answer (network, 5xx) is sent once more: the client id makes
    /// that safe, and it settles whether the event exists. Whatever the
    /// outcome, the calendar is polled at once, so an event Google has
    /// shows up even when its answer or the store write failed.
    async fn insert(&mut self, insert: Insert) -> Result<(), Error> {
        let Some(api) = self.apis.get_mut(&insert.account) else {
            return Err(Error::NotPolled {
                account: insert.account,
            });
        };
        let mut attempt = 0;
        let event = loop {
            attempt += 1;
            match api
                .insert(
                    &insert.calendar_id,
                    &insert.event_id,
                    &insert.body,
                    insert.send,
                )
                .await
            {
                Ok(event) => break Ok(event),
                Err(e) if attempt == 1 && answer_lost(&e) => continue,
                Err(e) => break Err(Error::Api(e)),
            }
        };
        self.schedule.poll_now(
            &Target::Calendar {
                account: insert.account.clone(),
                key: insert.calendar,
            },
            Instant::now(),
        );
        // Created at Google: a store that could not keep it now gets it
        // from the poll just asked for.
        if let Ok(event) = event {
            let _ = self.store.put_written(insert.calendar, event);
            return Ok(());
        }
        event.map(|_| ())
    }

    /// The account's calendars the store already has, so polling starts
    /// before the calendar list is read.
    fn known_calendars(&mut self, email: &str) -> Result<Vec<(CalendarKey, String)>, Error> {
        self.store.add_account(email)?;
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
                    Err(error) => {
                        self.schedule.calendar_failed(&account, key, &error, now);
                        Update::Failed {
                            account: account.clone(),
                            calendar: Some(key),
                            error,
                        }
                    }
                }
            }
        };
        send(updates, update).await?;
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
            Command::Insert(Insert {
                request,
                account: account.into(),
                calendar,
                calendar_id: entry.id.clone(),
                event_id: "abcdefghij".into(),
                body: serde_json::json!({"summary": "new",
                    "start": {"dateTime": "2026-11-17T09:00:00+01:00"},
                    "end": {"dateTime": "2026-11-17T09:30:00+01:00"}}),
                send: SendUpdates::None,
            })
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
            .send_blocking(Command::Insert(Insert {
                request: 1,
                account: ACCOUNT.into(),
                calendar,
                calendar_id: entry.id.clone(),
                event_id: "abcdefghij".into(),
                body: serde_json::json!({"summary": "x",
                    "start": {"dateTime": "2026-11-17T09:00:00+01:00"},
                    "end": {"dateTime": "2026-11-17T09:30:00+01:00"}}),
                send: SendUpdates::None,
            }))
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
}
