//! When each account's calendar list and each of its calendars are read
//! next. Pure bookkeeping: every method takes the current instant, so the
//! timing is tested without waiting, and the [`Poller`](super::poller)
//! only carries out the [`Work`] it is handed.
//!
//! The rules:
//!
//! - A calendar is polled every [`PollConfig::focused`] while the app has
//!   focus and every [`PollConfig::background`] otherwise; gaining focus
//!   polls at once what is older than the focused interval.
//! - A calendar whose `syncToken` expired on two passes in a row gets
//!   [`PollConfig::slow`]. Google's public holiday calendars answer 410 to
//!   every token, so each of their passes is a full listing; polling them
//!   at the focused rate would re-read them every few seconds for nothing.
//!   One pass that keeps its token puts the calendar back on the fast
//!   schedule.
//! - The calendar list, which rarely changes, is read every
//!   [`PollConfig::calendar_list`], and at once when a calendar answers
//!   404 or 403 (it may have been removed or unshared).
//! - A failure of one calendar backs that calendar off exponentially, from
//!   [`PollConfig::retry_first`] up to [`PollConfig::retry_max`], and never
//!   sooner than a `Retry-After` Google sent.
//! - A failure of the whole account backs the account off: unreachable
//!   (offline, token endpoint down) from [`PollConfig::unreachable_first`]
//!   up to [`PollConfig::unreachable_max`]; a revoked or rejected sign-in
//!   stops its polling until the account is added again.
//! - [`Schedule::poll_now`] (a refresh asked for by the user, a push
//!   notification, the network coming back) makes its targets due at once.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::{Error, PassOutcome};
use crate::auth;
use crate::google::ApiError;
use crate::store::CalendarKey;

/// The poller's intervals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollConfig {
    /// Between two passes over a calendar while the app has focus.
    pub focused: Duration,
    /// Between two passes while it does not.
    pub background: Duration,
    /// Between two reads of an account's calendar list.
    pub calendar_list: Duration,
    /// For calendars whose `syncToken` never survives.
    pub slow: Duration,
    /// The first pause after a calendar (or list) failed; it doubles with
    /// every further failure.
    pub retry_first: Duration,
    pub retry_max: Duration,
    /// The first pause after an account could not be reached; it doubles
    /// with every further failure.
    pub unreachable_first: Duration,
    pub unreachable_max: Duration,
}

impl Default for PollConfig {
    /// A poll of an account takes about 2 s (2026-11-15, 14 calendars over
    /// two accounts), so 10 s while focused keeps new meetings a few
    /// seconds away and Google's per-user quota far off. Push
    /// notifications (phase 1, the relay) will make even that rare.
    fn default() -> Self {
        Self {
            focused: Duration::from_secs(10),
            background: Duration::from_secs(60),
            calendar_list: Duration::from_secs(5 * 60),
            slow: Duration::from_secs(60 * 60),
            retry_first: Duration::from_secs(30),
            retry_max: Duration::from_secs(30 * 60),
            unreachable_first: Duration::from_secs(5),
            unreachable_max: Duration::from_secs(5 * 60),
        }
    }
}

/// The shortest interval or pause the schedule uses.
pub const SHORTEST_INTERVAL: Duration = Duration::from_secs(1);

impl PollConfig {
    fn at_least(self, floor: Duration) -> Self {
        Self {
            focused: self.focused.max(floor),
            background: self.background.max(floor),
            calendar_list: self.calendar_list.max(floor),
            slow: self.slow.max(floor),
            retry_first: self.retry_first.max(floor),
            retry_max: self.retry_max.max(floor),
            unreachable_first: self.unreachable_first.max(floor),
            unreachable_max: self.unreachable_max.max(floor),
        }
    }
}

/// Whether the app has focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Focused,
    Background,
}

/// Whether an account is being polled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountState {
    Active,
    /// Google (or its token endpoint) could not be reached; the next
    /// attempt is at `retry_at`.
    Unreachable {
        failures: u32,
        retry_at: Instant,
    },
    /// The sign-in is no longer valid (revoked, scope withdrawn, refresh
    /// token refused): nothing is polled until the account signs in again.
    NeedsSignIn,
}

/// One step for the poller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    CalendarList {
        account: String,
    },
    Calendar {
        account: String,
        key: CalendarKey,
        calendar_id: String,
    },
}

/// What [`Schedule::poll_now`] makes due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Every account: its calendar list and all its calendars.
    All,
    Account(String),
    /// One calendar (a push notification names one).
    Calendar {
        account: String,
        key: CalendarKey,
    },
}

#[derive(Debug)]
struct CalendarSlot {
    calendar_id: String,
    due: Instant,
    /// When its last pass finished.
    synced: Option<Instant>,
    /// Passes in a row whose `syncToken` had expired.
    resyncs: u32,
    /// Failures in a row.
    failures: u32,
}

impl CalendarSlot {
    fn new(calendar_id: String, now: Instant) -> Self {
        Self {
            calendar_id,
            due: now,
            synced: None,
            resyncs: 0,
            failures: 0,
        }
    }

    fn is_slow(&self) -> bool {
        self.resyncs >= 2
    }
}

#[derive(Debug)]
struct AccountSlot {
    email: String,
    state: AccountState,
    list_due: Instant,
    list_failures: u32,
    calendars: HashMap<CalendarKey, CalendarSlot>,
}

impl AccountSlot {
    /// Whether anything of the account may run at `now`.
    fn may_run(&self, now: Instant) -> bool {
        match self.state {
            AccountState::Active => true,
            AccountState::Unreachable { retry_at, .. } => retry_at <= now,
            AccountState::NeedsSignIn => false,
        }
    }

    /// The earliest due instant of its list and calendars.
    fn earliest_due(&self) -> Instant {
        self.calendars
            .values()
            .map(|c| c.due)
            .fold(self.list_due, Instant::min)
    }
}

/// How an error concerns the account as a whole, if it does.
enum AccountFailure {
    Unreachable,
    NeedsSignIn,
}

fn account_failure(error: &Error) -> Option<AccountFailure> {
    let error = match error {
        Error::Api(error) => error,
        Error::ForeignList { .. } => return Some(AccountFailure::NeedsSignIn),
        Error::Store(_)
        | Error::NotPolled { .. }
        | Error::NotShared { .. }
        | Error::HalfDone { .. } => return None,
    };
    match error {
        ApiError::Network(_) => Some(AccountFailure::Unreachable),
        // The token endpoint could not be reached or failed in passing.
        ApiError::Auth(
            auth::Error::Http(_)
            | auth::Error::Io(_)
            | auth::Error::TimedOut
            | auth::Error::BadResponse(_),
        ) => Some(AccountFailure::Unreachable),
        ApiError::Auth(auth::Error::Google { status, .. })
            if *status == 408 || *status == 429 || *status >= 500 =>
        {
            Some(AccountFailure::Unreachable)
        }
        // Revoked, never granted, the wrong account, a client disabled or
        // blocked by a Workspace admin (any other refusal by the token
        // endpoint): only signing in again helps.
        ApiError::Auth(_) | ApiError::Unauthorized => Some(AccountFailure::NeedsSignIn),
        _ => None,
    }
}

/// `first`, doubled for every failure after the first, capped at `max`.
fn backoff(first: Duration, max: Duration, failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(31);
    first.saturating_mul(1 << doublings).min(max)
}

/// The poll times of every account and calendar.
#[derive(Debug)]
pub struct Schedule {
    config: PollConfig,
    activity: Activity,
    accounts: Vec<AccountSlot>,
}

impl Schedule {
    /// Intervals under [`SHORTEST_INTERVAL`] are raised to it, so no
    /// configuration can poll Google in a tight loop.
    pub fn new(config: PollConfig, activity: Activity) -> Self {
        Self {
            config: config.at_least(SHORTEST_INTERVAL),
            activity,
            accounts: Vec::new(),
        }
    }

    pub fn config(&self) -> &PollConfig {
        &self.config
    }

    pub fn activity(&self) -> Activity {
        self.activity
    }

    /// Adds an account with the calendars the store already knows, all of
    /// them due now, its calendar list first. Adding an account again (a
    /// new sign-in) starts it over as active.
    pub fn add_account(
        &mut self,
        email: &str,
        calendars: impl IntoIterator<Item = (CalendarKey, String)>,
        now: Instant,
    ) {
        self.remove_account(email);
        self.accounts.push(AccountSlot {
            email: email.to_owned(),
            state: AccountState::Active,
            list_due: now,
            list_failures: 0,
            calendars: calendars
                .into_iter()
                .map(|(key, id)| (key, CalendarSlot::new(id, now)))
                .collect(),
        });
    }

    /// Stops polling an account; returns whether it was polled.
    pub fn remove_account(&mut self, email: &str) -> bool {
        let before = self.accounts.len();
        self.accounts.retain(|a| a.email != email);
        self.accounts.len() != before
    }

    pub fn account_state(&self, email: &str) -> Option<&AccountState> {
        self.account(email).map(|a| &a.state)
    }

    /// The calendars polled for an account, with Google's ids.
    pub fn calendars(&self, email: &str) -> Vec<(CalendarKey, &str)> {
        self.account(email)
            .map(|a| {
                a.calendars
                    .iter()
                    .map(|(key, c)| (*key, c.calendar_id.as_str()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// When the calendar is due next.
    pub fn calendar_due(&self, email: &str, key: CalendarKey) -> Option<Instant> {
        Some(self.account(email)?.calendars.get(&key)?.due)
    }

    /// When the account's calendar list is due next.
    pub fn list_due(&self, email: &str) -> Option<Instant> {
        Some(self.account(email)?.list_due)
    }

    /// The most overdue step at `now`; a calendar list before calendars
    /// due at the same instant, so a pass never runs over a calendar the
    /// list just dropped. Ties go by account order, then calendar key, so
    /// the order never depends on hashing.
    pub fn next_work(&self, now: Instant) -> Option<Work> {
        type Rank = (Instant, usize, u8, Option<CalendarKey>);
        let mut best: Option<(Rank, Work)> = None;
        let mut consider = |rank: Rank, work: &dyn Fn() -> Work| {
            if rank.0 <= now && best.as_ref().is_none_or(|(b, _)| rank < *b) {
                best = Some((rank, work()));
            }
        };
        for (index, account) in self.accounts.iter().enumerate() {
            if !account.may_run(now) {
                continue;
            }
            consider((account.list_due, index, 0, None), &|| Work::CalendarList {
                account: account.email.clone(),
            });
            for (key, calendar) in &account.calendars {
                consider((calendar.due, index, 1, Some(*key)), &|| Work::Calendar {
                    account: account.email.clone(),
                    key: *key,
                    calendar_id: calendar.calendar_id.clone(),
                });
            }
        }
        best.map(|(_, work)| work)
    }

    /// When the next step falls due; `None` when nothing is polled.
    pub fn next_wake(&self) -> Option<Instant> {
        self.accounts
            .iter()
            .filter_map(|a| match a.state {
                AccountState::Active => Some(a.earliest_due()),
                AccountState::Unreachable { retry_at, .. } => Some(a.earliest_due().max(retry_at)),
                AccountState::NeedsSignIn => None,
            })
            .min()
    }

    /// Records a calendar list read at `now`: calendars new to it are due
    /// at once, the ones it no longer has are dropped.
    pub fn list_synced(
        &mut self,
        email: &str,
        calendars: impl IntoIterator<Item = (CalendarKey, String)>,
        now: Instant,
    ) {
        let interval = self.config.calendar_list;
        let Some(account) = self.account_mut(email) else {
            return;
        };
        account.state = AccountState::Active;
        account.list_due = after(now, interval);
        account.list_failures = 0;
        let mut previous = std::mem::take(&mut account.calendars);
        account.calendars = calendars
            .into_iter()
            .map(|(key, id)| {
                let slot = match previous.remove(&key) {
                    Some(mut slot) => {
                        slot.calendar_id = id;
                        slot
                    }
                    None => CalendarSlot::new(id, now),
                };
                (key, slot)
            })
            .collect();
    }

    pub fn list_failed(&mut self, email: &str, error: &Error, now: Instant) {
        if let Some(failure) = account_failure(error) {
            return self.account_failed(email, failure, now);
        }
        let (first, max) = (self.config.retry_first, self.config.retry_max);
        let Some(account) = self.account_mut(email) else {
            return;
        };
        if matches!(error, Error::Api(_)) {
            // Google answered, so the account is reachable.
            account.state = AccountState::Active;
        }
        account.list_failures += 1;
        let pause = backoff(first, max, account.list_failures).max(retry_after(error, max));
        account.list_due = after(now, pause);
    }

    /// Records a pass over a calendar that ended at `now`.
    pub fn calendar_synced(
        &mut self,
        email: &str,
        key: CalendarKey,
        outcome: &PassOutcome,
        now: Instant,
    ) {
        let (interval, slow) = (self.interval(), self.config.slow);
        let Some(account) = self.account_mut(email) else {
            return;
        };
        account.state = AccountState::Active;
        let Some(calendar) = account.calendars.get_mut(&key) else {
            return;
        };
        match outcome {
            PassOutcome::Synced(stats) => {
                calendar.failures = 0;
                calendar.resyncs = if stats.resynced {
                    calendar.resyncs.saturating_add(1)
                } else {
                    0
                };
                calendar.synced = Some(now);
                calendar.due = after(now, if calendar.is_slow() { slow } else { interval });
            }
            // Another pass ran (another process, or a lease left over by a
            // crash); try again on the normal schedule.
            PassOutcome::Busy | PassOutcome::Overtaken => calendar.due = after(now, interval),
        }
    }

    pub fn calendar_failed(&mut self, email: &str, key: CalendarKey, error: &Error, now: Instant) {
        if let Some(failure) = account_failure(error) {
            // The calendar stays due: it runs first once the account is
            // back.
            return self.account_failed(email, failure, now);
        }
        let (first, max) = (self.config.retry_first, self.config.retry_max);
        let Some(account) = self.account_mut(email) else {
            return;
        };
        if let Error::Api(api) = error {
            account.state = AccountState::Active;
            if matches!(api, ApiError::NotFound | ApiError::Forbidden { .. }) {
                // Unless the list is failing itself: then its own backoff
                // stands.
                if account.list_failures == 0 {
                    account.list_due = account.list_due.min(now);
                }
            }
        }
        let Some(calendar) = account.calendars.get_mut(&key) else {
            return;
        };
        calendar.failures += 1;
        let pause = backoff(first, max, calendar.failures).max(retry_after(error, max));
        calendar.due = after(now, pause);
    }

    /// Changes between focused and background. Gaining focus makes due at
    /// once every calendar on the normal schedule whose last pass is older
    /// than the focused interval.
    pub fn set_activity(&mut self, activity: Activity) {
        self.activity = activity;
        if activity != Activity::Focused {
            return;
        }
        let focused = self.config.focused;
        for calendar in self
            .accounts
            .iter_mut()
            .flat_map(|a| a.calendars.values_mut())
        {
            if calendar.is_slow() || calendar.failures > 0 {
                continue;
            }
            if let Some(synced) = calendar.synced {
                calendar.due = calendar.due.min(synced + focused);
            }
        }
    }

    /// Makes `target` due at once, an unreachable account included (the
    /// network may be back); an account that must sign in again stays as
    /// it is.
    pub fn poll_now(&mut self, target: &Target, now: Instant) {
        for account in &mut self.accounts {
            let matches = match target {
                Target::All => true,
                Target::Account(email) | Target::Calendar { account: email, .. } => {
                    account.email == *email
                }
            };
            if !matches {
                continue;
            }
            match &mut account.state {
                AccountState::NeedsSignIn => continue,
                AccountState::Unreachable { retry_at, .. } => *retry_at = now,
                AccountState::Active => {}
            }
            match target {
                Target::Calendar { key, .. } => {
                    if let Some(calendar) = account.calendars.get_mut(key) {
                        calendar.due = now;
                    }
                }
                Target::All | Target::Account(_) => {
                    account.list_due = now;
                    for calendar in account.calendars.values_mut() {
                        calendar.due = now;
                    }
                }
            }
        }
    }

    fn account_failed(&mut self, email: &str, failure: AccountFailure, now: Instant) {
        let (first, max) = (self.config.unreachable_first, self.config.unreachable_max);
        let Some(account) = self.account_mut(email) else {
            return;
        };
        account.state = match failure {
            AccountFailure::NeedsSignIn => AccountState::NeedsSignIn,
            AccountFailure::Unreachable => {
                let failures = match account.state {
                    AccountState::Unreachable { failures, .. } => failures + 1,
                    _ => 1,
                };
                AccountState::Unreachable {
                    failures,
                    retry_at: after(now, backoff(first, max, failures)),
                }
            }
        };
    }

    fn interval(&self) -> Duration {
        match self.activity {
            Activity::Focused => self.config.focused,
            Activity::Background => self.config.background,
        }
    }

    fn account(&self, email: &str) -> Option<&AccountSlot> {
        self.accounts.iter().find(|a| a.email == email)
    }

    fn account_mut(&mut self, email: &str) -> Option<&mut AccountSlot> {
        self.accounts.iter_mut().find(|a| a.email == email)
    }
}

/// The pause Google asked for, if it did, at most `max`: the header
/// comes from the network, and a proxy's `Retry-After` of a day must not
/// park a calendar past the longest backoff.
fn retry_after(error: &Error, max: Duration) -> Duration {
    match error {
        Error::Api(ApiError::Google {
            retry_after: Some(pause),
            ..
        }) => (*pause).min(max),
        _ => Duration::ZERO,
    }
}

/// The longest pause [`after`] adds; no interval comes near it.
const LONGEST_PAUSE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// `now + pause`, which cannot overflow.
fn after(now: Instant, pause: Duration) -> Instant {
    now.checked_add(pause.min(LONGEST_PAUSE)).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;
    use crate::sync::PassStats;

    const A: &str = "a@example.com";
    const B: &str = "b@example.com";

    fn key(n: i64) -> CalendarKey {
        CalendarKey::for_test(n)
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn calendars(keys: &[i64]) -> Vec<(CalendarKey, String)> {
        keys.iter().map(|n| (key(*n), format!("cal-{n}"))).collect()
    }

    /// Account `A` with calendars 1 and 2, its list read and both
    /// calendars synced at `t0`.
    fn settled(t0: Instant) -> Schedule {
        let mut s = Schedule::new(PollConfig::default(), Activity::Focused);
        s.add_account(A, calendars(&[1, 2]), t0);
        s.list_synced(A, calendars(&[1, 2]), t0);
        s.calendar_synced(A, key(1), &synced(false), t0);
        s.calendar_synced(A, key(2), &synced(false), t0);
        s
    }

    fn synced(resynced: bool) -> PassOutcome {
        PassOutcome::Synced(PassStats {
            full: resynced,
            resynced,
            ..PassStats::default()
        })
    }

    fn network() -> Error {
        Error::Api(ApiError::Network(ureq::Error::Io(io::Error::other("down"))))
    }

    fn server_error(retry_after: Option<Duration>) -> Error {
        Error::Api(ApiError::Google {
            status: 503,
            reason: "backendError".into(),
            message: "scripted".into(),
            retry_after,
        })
    }

    fn calendar_work(n: i64) -> Work {
        Work::Calendar {
            account: A.into(),
            key: key(n),
            calendar_id: format!("cal-{n}"),
        }
    }

    #[test]
    fn a_new_account_reads_its_list_first_then_every_calendar() {
        let t0 = Instant::now();
        let mut s = Schedule::new(PollConfig::default(), Activity::Focused);
        s.add_account(A, calendars(&[1]), t0);
        assert_eq!(
            s.next_work(t0),
            Some(Work::CalendarList { account: A.into() })
        );

        s.list_synced(A, calendars(&[1, 3]), t0);
        let mut due: Vec<_> = std::iter::from_fn(|| {
            let work = s.next_work(t0)?;
            if let Work::Calendar { key, .. } = &work {
                s.calendar_synced(A, *key, &synced(false), t0);
            }
            Some(work)
        })
        .collect();
        due.sort_by_key(|w| format!("{w:?}"));
        assert_eq!(due, vec![calendar_work(1), calendar_work(3)]);
        assert_eq!(s.next_wake(), Some(t0 + secs(10)));
    }

    #[test]
    fn nothing_is_due_before_its_time() {
        let t0 = Instant::now();
        let s = settled(t0);
        assert_eq!(s.next_work(t0 + secs(9)), None);
        assert!(matches!(
            s.next_work(t0 + secs(10)),
            Some(Work::Calendar { .. })
        ));
    }

    #[test]
    fn background_polls_less_often_and_focus_catches_up() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        s.set_activity(Activity::Background);
        let t1 = t0 + secs(10);
        s.calendar_synced(A, key(1), &synced(false), t1);
        assert_eq!(s.calendar_due(A, key(1)), Some(t1 + secs(60)));

        // Focus again 30 s later: the pass at t1 is older than 10 s.
        s.set_activity(Activity::Focused);
        assert_eq!(s.calendar_due(A, key(1)), Some(t1 + secs(10)));
        assert_eq!(s.next_work(t1 + secs(9)), Some(calendar_work(2)));
        s.calendar_synced(A, key(2), &synced(false), t1 + secs(9));
        assert_eq!(s.next_work(t1 + secs(10)), Some(calendar_work(1)));
    }

    #[test]
    fn a_token_that_never_survives_moves_to_the_slow_schedule() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        let slow = s.config().slow;

        // One expired token is normal (weeks without a poll): still fast.
        s.calendar_synced(A, key(2), &synced(true), t0);
        assert_eq!(s.calendar_due(A, key(2)), Some(t0 + secs(10)));

        let t1 = t0 + secs(10);
        s.calendar_synced(A, key(2), &synced(true), t1);
        assert_eq!(s.calendar_due(A, key(2)), Some(t1 + slow));

        // Focus does not pull a slow calendar in.
        s.set_activity(Activity::Background);
        s.set_activity(Activity::Focused);
        assert_eq!(s.calendar_due(A, key(2)), Some(t1 + slow));

        // A pass that keeps its token makes it fast again.
        let t2 = t1 + slow;
        s.calendar_synced(A, key(2), &synced(false), t2);
        assert_eq!(s.calendar_due(A, key(2)), Some(t2 + secs(10)));
    }

    #[test]
    fn a_failing_calendar_backs_off_alone() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        let t1 = t0 + secs(10);
        s.calendar_failed(A, key(1), &server_error(None), t1);
        assert_eq!(s.calendar_due(A, key(1)), Some(t1 + secs(30)));
        s.calendar_failed(A, key(1), &server_error(None), t1);
        assert_eq!(s.calendar_due(A, key(1)), Some(t1 + secs(60)));
        for _ in 0..10 {
            s.calendar_failed(A, key(1), &server_error(None), t1);
        }
        assert_eq!(s.calendar_due(A, key(1)), Some(t1 + secs(30 * 60)));

        // The other calendar and the account carry on.
        assert_eq!(s.calendar_due(A, key(2)), Some(t0 + secs(10)));
        assert_eq!(s.account_state(A), Some(&AccountState::Active));

        // A failing calendar keeps its pause when focus returns.
        s.set_activity(Activity::Background);
        s.set_activity(Activity::Focused);
        assert_eq!(s.calendar_due(A, key(1)), Some(t1 + secs(30 * 60)));

        s.calendar_synced(A, key(1), &synced(false), t1);
        assert_eq!(s.calendar_due(A, key(1)), Some(t1 + secs(10)));
        s.calendar_failed(A, key(1), &server_error(None), t1);
        assert_eq!(
            s.calendar_due(A, key(1)),
            Some(t1 + secs(30)),
            "a success resets the backoff"
        );
    }

    #[test]
    fn retry_after_is_honoured() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        s.calendar_failed(A, key(1), &server_error(Some(secs(600))), t0);
        assert_eq!(s.calendar_due(A, key(1)), Some(t0 + secs(600)));
    }

    #[test]
    fn a_lost_calendar_rereads_the_list_at_once() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        let t1 = t0 + secs(10);
        s.calendar_failed(A, key(2), &Error::Api(ApiError::NotFound), t1);
        assert_eq!(s.list_due(A), Some(t1));
        assert_eq!(
            s.next_work(t1),
            Some(Work::CalendarList { account: A.into() })
        );

        s.list_synced(A, calendars(&[1]), t1);
        assert_eq!(s.calendars(A), vec![(key(1), "cal-1")]);
        assert_eq!(
            s.calendar_due(A, key(1)),
            Some(t0 + secs(10)),
            "a calendar the list keeps keeps its timing"
        );
    }

    #[test]
    fn a_failing_list_backs_off_but_calendars_go_on() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        let t1 = t0 + secs(300);
        let refused = Error::Api(ApiError::BadResponse("no primary calendar".into()));
        s.list_failed(A, &refused, t1);
        assert_eq!(s.list_due(A), Some(t1 + secs(30)));
        assert_eq!(s.account_state(A), Some(&AccountState::Active));
        assert!(matches!(s.next_work(t1), Some(Work::Calendar { .. })));
    }

    #[test]
    fn an_unreachable_account_backs_off_and_comes_back() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        let t1 = t0 + secs(10);
        s.calendar_failed(A, key(1), &network(), t1);
        assert_eq!(
            s.account_state(A),
            Some(&AccountState::Unreachable {
                failures: 1,
                retry_at: t1 + secs(5)
            })
        );
        assert_eq!(s.next_work(t1 + secs(4)), None, "the whole account waits");
        assert_eq!(s.next_wake(), Some(t1 + secs(5)));
        assert_eq!(
            s.next_work(t1 + secs(5)),
            Some(calendar_work(1)),
            "the calendar that failed is still due"
        );

        let t2 = t1 + secs(5);
        s.calendar_failed(A, key(1), &network(), t2);
        assert_eq!(
            s.account_state(A),
            Some(&AccountState::Unreachable {
                failures: 2,
                retry_at: t2 + secs(10)
            })
        );

        s.calendar_synced(A, key(1), &synced(false), t2 + secs(10));
        assert_eq!(s.account_state(A), Some(&AccountState::Active));
    }

    #[test]
    fn an_unreachable_token_endpoint_is_unreachable_not_signed_out() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        let refresh_failed = Error::Api(ApiError::Auth(auth::Error::Http(ureq::Error::Io(
            io::Error::other("down"),
        ))));
        s.list_failed(A, &refresh_failed, t0);
        assert!(matches!(
            s.account_state(A),
            Some(AccountState::Unreachable { .. })
        ));
    }

    #[test]
    fn a_revoked_account_stops_until_it_signs_in_again() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        s.add_account(B, calendars(&[7]), t0);
        s.calendar_failed(
            A,
            key(1),
            &Error::Api(ApiError::Auth(auth::Error::Revoked)),
            t0,
        );
        assert_eq!(s.account_state(A), Some(&AccountState::NeedsSignIn));

        // Only B is polled; a refresh does not wake A.
        s.poll_now(&Target::All, t0);
        let mut accounts = Vec::new();
        while let Some(work) = s.next_work(t0) {
            match &work {
                Work::CalendarList { account } => {
                    s.list_synced(account, calendars(&[7]), t0);
                }
                Work::Calendar { account, key, .. } => {
                    s.calendar_synced(account, *key, &synced(false), t0);
                }
            }
            accounts.push(match work {
                Work::CalendarList { account } | Work::Calendar { account, .. } => account,
            });
        }
        assert!(accounts.iter().all(|a| a == B), "{accounts:?}");
        s.remove_account(B);
        assert_eq!(s.next_wake(), None);

        s.add_account(A, calendars(&[1, 2]), t0);
        assert_eq!(s.account_state(A), Some(&AccountState::Active));
        assert_eq!(
            s.next_work(t0),
            Some(Work::CalendarList { account: A.into() })
        );
    }

    #[test]
    fn a_refused_fresh_token_needs_a_new_sign_in() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        s.calendar_failed(A, key(1), &Error::Api(ApiError::Unauthorized), t0);
        assert_eq!(s.account_state(A), Some(&AccountState::NeedsSignIn));
    }

    #[test]
    fn poll_now_makes_targets_due_and_retries_an_unreachable_account() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        let slow = s.config().slow;
        s.calendar_synced(A, key(2), &synced(true), t0);
        s.calendar_synced(A, key(2), &synced(true), t0);
        assert_eq!(s.calendar_due(A, key(2)), Some(t0 + slow));

        // A push notification for the slow calendar.
        let t1 = t0 + secs(1);
        s.poll_now(
            &Target::Calendar {
                account: A.into(),
                key: key(2),
            },
            t1,
        );
        assert_eq!(s.next_work(t1), Some(calendar_work(2)));
        assert_eq!(s.calendar_due(A, key(1)), Some(t0 + secs(10)));

        s.calendar_failed(A, key(1), &network(), t1);
        assert_eq!(s.next_work(t1), None);
        s.poll_now(&Target::Account(A.into()), t1);
        assert_eq!(
            s.next_work(t1),
            Some(Work::CalendarList { account: A.into() })
        );
    }

    #[test]
    fn a_busy_calendar_is_tried_again_on_the_normal_schedule() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        s.calendar_synced(A, key(2), &synced(true), t0);
        s.calendar_synced(A, key(2), &PassOutcome::Busy, t0);
        assert_eq!(s.calendar_due(A, key(2)), Some(t0 + secs(10)));
        s.calendar_synced(A, key(2), &synced(true), t0);
        assert_eq!(
            s.calendar_due(A, key(2)),
            Some(t0 + s.config().slow),
            "a skipped pass does not reset the resync streak"
        );
    }

    #[test]
    fn a_huge_retry_after_is_capped() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        s.calendar_failed(A, key(1), &server_error(Some(Duration::MAX)), t0);
        assert_eq!(s.calendar_due(A, key(1)), Some(t0 + secs(30 * 60)));
        s.list_failed(A, &server_error(Some(Duration::MAX)), t0);
        assert_eq!(s.list_due(A), Some(t0 + secs(30 * 60)));
    }

    #[test]
    fn the_token_endpoint_status_decides_between_offline_and_sign_in() {
        let refused = |status: u16, error: &str| {
            Error::Api(ApiError::Auth(auth::Error::Google {
                status,
                error: error.into(),
                description: String::new(),
            }))
        };
        let t0 = Instant::now();
        for (status, error, unreachable) in [
            (503, "backend_error", true),
            (429, "rate_limited", true),
            (401, "invalid_client", false),
            (400, "unauthorized_client", false),
        ] {
            let mut s = settled(t0);
            s.list_failed(A, &refused(status, error), t0);
            assert_eq!(
                matches!(s.account_state(A), Some(AccountState::Unreachable { .. })),
                unreachable,
                "{status} {error}"
            );
            if !unreachable {
                assert_eq!(s.account_state(A), Some(&AccountState::NeedsSignIn));
            }
        }
    }

    #[test]
    fn a_list_without_the_own_calendar_stops_the_account() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        s.list_failed(A, &Error::ForeignList { account: A.into() }, t0);
        assert_eq!(s.account_state(A), Some(&AccountState::NeedsSignIn));
        assert_eq!(s.next_work(t0 + secs(3600)), None);
    }

    #[test]
    fn a_lost_calendar_does_not_cut_a_failing_list_short() {
        let t0 = Instant::now();
        let mut s = settled(t0);
        s.list_failed(A, &server_error(None), t0);
        s.calendar_failed(A, key(2), &Error::Api(ApiError::NotFound), t0);
        assert_eq!(s.list_due(A), Some(t0 + secs(30)));
    }

    #[test]
    fn zero_intervals_are_raised_to_the_floor() {
        let zero = PollConfig {
            focused: Duration::ZERO,
            background: Duration::ZERO,
            calendar_list: Duration::ZERO,
            slow: Duration::ZERO,
            retry_first: Duration::ZERO,
            retry_max: Duration::ZERO,
            unreachable_first: Duration::ZERO,
            unreachable_max: Duration::ZERO,
        };
        let t0 = Instant::now();
        let mut s = Schedule::new(zero, Activity::Focused);
        s.add_account(A, calendars(&[1]), t0);
        s.calendar_synced(A, key(1), &synced(false), t0);
        assert_eq!(s.calendar_due(A, key(1)), Some(t0 + SHORTEST_INTERVAL));
        s.calendar_failed(A, key(1), &network(), t0);
        assert_eq!(s.next_wake(), Some(t0 + SHORTEST_INTERVAL));
    }

    #[test]
    fn backoff_doubles_up_to_its_cap() {
        let (first, max) = (secs(5), secs(300));
        let pauses: Vec<_> = (1..=8).map(|n| backoff(first, max, n).as_secs()).collect();
        assert_eq!(pauses, [5, 10, 20, 40, 80, 160, 300, 300]);
        assert_eq!(backoff(first, max, u32::MAX), max);
    }
}
