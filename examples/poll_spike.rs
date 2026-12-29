//! Phase 1 spike: run `calzero::sync::poller` against the real accounts
//! for a while and print every step it takes, as the app will run it.
//!
//!   just poll-spike          # two minutes, focused intervals
//!   just poll-spike 600      # ten minutes
//!
//! Uses the app's store and the refresh tokens `just sign-in-spike` put
//! into the keyring, for every account already in the store. Prints
//! counts and timings; never a token or an event's content. Calendars
//! whose `syncToken` never survives (Google's holiday calendars) should
//! show two full passes and then move to the hourly schedule.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use async_io::Timer;
use calzero::auth::OAuthClient;
use calzero::google::GoogleCalendar;
use calzero::secrets::TokenStore;
use calzero::store::{CalendarKey, Store};
use calzero::sync::PassOutcome;
use calzero::sync::poller::{Command, Poller, Update};
use calzero::sync::schedule::{Activity, PollConfig};
use futures_lite::future;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

fn main() {
    let seconds = match std::env::args().nth(1).map(|s| s.parse::<u64>()) {
        None => 120,
        Some(Ok(s)) => s,
        Some(Err(e)) => {
            eprintln!("poll spike: the duration must be whole seconds: {e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = async_io::block_on(run(Duration::from_secs(seconds))) {
        eprintln!("poll spike failed: {e}");
        std::process::exit(1);
    }
}

async fn run(duration: Duration) -> Result<(), BoxError> {
    // A store from before the rename moves first, as the app's first start
    // would move it; a fresh one made here would leave it behind.
    calzero::legacy::prepare().map_err(|r| r.to_string())?;
    let path = Store::default_path()?;
    let store = Store::open(&path)?;
    let emails = store.accounts()?;
    if emails.is_empty() {
        return Err("no accounts in the store; run `just sync-spike <e-mail>` first".into());
    }
    // A second connection for names, as the views will read the store.
    let names: HashMap<CalendarKey, String> = Store::open(&path)?
        .calendars()?
        .into_iter()
        .map(|c| (c.key, c.entry.display_name().to_owned()))
        .collect();

    let (commands, command_rx) = async_channel::unbounded();
    let (update_tx, updates) = async_channel::unbounded();
    let keyring = TokenStore::connect().await?;
    calzero::clients::load().await?;
    // The client each account signed in with, as the app's store keeps it.
    let known = Store::open_read_only(&Store::default_path()?)
        .and_then(|s| s.account_clients())
        .unwrap_or_default();
    for email in &emails {
        let Some(refresh) = keyring.load(email).await? else {
            println!("{email}: no refresh token in the keyring; skipped");
            continue;
        };
        let client =
            OAuthClient::for_account(email, known.get(email.as_str()).map(|c| c.kind), &refresh)?;
        commands
            .send(Command::AddAccount {
                email: email.clone(),
                api: GoogleCalendar::connect(client, refresh),
                client: None,
            })
            .await?;
    }

    let poller = Poller::new(store, PollConfig::default(), Activity::Focused);
    let started = Instant::now();
    let printing = async {
        while let Ok(update) = updates.recv().await {
            print_update(started, &names, &update);
        }
    };
    let deadline = async {
        Timer::after(duration).await;
        // Dropping the sender stops the poller after its current step.
        drop(commands);
    };
    // The printer ends once the poller has stopped and its last update is
    // printed.
    future::zip(
        future::zip(poller.run(command_rx, update_tx), deadline),
        printing,
    )
    .await;
    println!("{:>7.1?}  stopped", started.elapsed());
    Ok(())
}

fn print_update(started: Instant, names: &HashMap<CalendarKey, String>, update: &Update) {
    let name = |key: &CalendarKey| names.get(key).map_or("(new calendar)", String::as_str);
    let at = started.elapsed();
    match update {
        Update::Account { account, state } => println!("{at:>7.1?}  {account}: {state:?}"),
        Update::TokenWorked { account, .. } => println!("{at:>7.1?}  {account}: its token works"),
        Update::Written { request, result } => {
            println!("{at:>7.1?}  write {request}: {result:?}")
        }
        Update::Forgotten { account, result } => match result {
            Ok(()) => println!("{at:>7.1?}  {account}: forgotten"),
            Err(e) => println!("{at:>7.1?}  {account}: could not be forgotten: {e}"),
        },
        Update::CalendarList { account, list } => println!(
            "{at:>7.1?}  {account}: calendar list, {} calendars, {} unreadable",
            list.calendars.len(),
            list.rejected.len()
        ),
        Update::Pass {
            calendar, outcome, ..
        } => {
            let line = match outcome {
                PassOutcome::Synced(s) => format!(
                    "{}{}, {} page(s), {} stored, {} deleted, {} tombstoned, {} swept{}",
                    if s.full { "full" } else { "incremental" },
                    if s.resynced { " (token expired)" } else { "" },
                    s.pages,
                    s.upserted,
                    s.deleted,
                    s.tombstoned,
                    s.swept,
                    if s.changed() { "  CHANGED" } else { "" },
                ),
                PassOutcome::Busy => "skipped: another pass is running".into(),
                PassOutcome::Overtaken => "overtaken by a newer pass".into(),
            };
            println!("{at:>7.1?}    {:<40} {line}", name(calendar));
        }
        Update::Failed {
            account,
            calendar,
            error,
            ..
        } => match calendar {
            Some(key) => println!("{at:>7.1?}    {:<40} failed: {error}", name(key)),
            None => println!("{at:>7.1?}  {account}: failed: {error}"),
        },
    }
}
