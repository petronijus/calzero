//! Phase 1 spike: sync real accounts into the local store with
//! `calzero::sync`, twice — the first run is a full sync (or incremental if
//! the store already has tokens), the second shows what a poll costs.
//!
//!   just sync-spike                      # every account already in the store
//!   just sync-spike someone@example.com  # accounts signed in with sign-in-spike
//!
//! Uses the app's store (`$XDG_DATA_HOME/calzero/calzero.sqlite3`) and the
//! refresh tokens `just sign-in-spike` put into the keyring. Prints counts
//! and timings per calendar; never a token or an event's content.

use std::time::Instant;

use calzero::auth::OAuthClient;
use calzero::google::GoogleCalendar;
use calzero::secrets::TokenStore;
use calzero::store::Store;
use calzero::sync::{self, AccountSync, PassOutcome};
use jiff::{ToSpan, Zoned};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

fn main() {
    let emails: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = async_io::block_on(run(emails)) {
        eprintln!("sync spike failed: {e}");
        std::process::exit(1);
    }
}

async fn run(emails: Vec<String>) -> Result<(), BoxError> {
    // A store from before the rename moves first, as the app's first start
    // would move it; a fresh one made here would leave it behind.
    calzero::legacy::prepare().map_err(|r| r.to_string())?;
    let path = Store::default_path()?;
    let mut store = Store::open(&path)?;
    println!("store: {}", path.display());
    let emails = if emails.is_empty() {
        store.accounts()?
    } else {
        emails
    };
    if emails.is_empty() {
        return Err("no accounts in the store; pass the e-mail of an account \
                    signed in with `just sign-in-spike`"
            .into());
    }

    let keyring = TokenStore::connect().await?;
    calzero::clients::load().await?;
    // The client each account signed in with, as the app's store keeps it.
    let known = Store::open_read_only(&Store::default_path()?)
        .and_then(|s| s.account_clients())
        .unwrap_or_default();
    for email in &emails {
        let Some(refresh) = keyring.load(email).await? else {
            println!("{email}: no refresh token in the keyring; run `just sign-in-spike` first");
            continue;
        };
        let client =
            OAuthClient::for_account(email, known.get(email.as_str()).map(|c| c.kind), &refresh)?;
        store.add_account(email)?;
        let mut api = GoogleCalendar::connect(client, refresh);
        for round in ["first run", "second run"] {
            let started = Instant::now();
            match sync::sync_account(&mut store, email, &mut api).await {
                Ok(report) => {
                    println!("\n{email}, {round}: {:.2?}", started.elapsed());
                    print_report(&store, &report)?;
                }
                Err(e) => {
                    println!("\n{email}, {round}: failed: {e}");
                    break;
                }
            }
        }
    }

    let now = Zoned::now();
    let week = store.events_between(
        now.timestamp(),
        now.checked_add(7.days())?.timestamp(),
        now.time_zone(),
    )?;
    println!(
        "\nstore: {} single events and exceptions in the next 7 days, {} recurring series",
        week.len(),
        store.series_masters()?.len()
    );
    Ok(())
}

fn print_report(store: &Store, report: &AccountSync) -> Result<(), BoxError> {
    let calendars = store.calendars()?;
    let name = |key| {
        calendars
            .iter()
            .find(|c| c.key == key)
            .map_or("?", |c| c.entry.display_name())
    };
    for rejected in &report.rejected_calendars {
        println!(
            "  calendar list entry {} rejected: {}",
            rejected.id.as_deref().unwrap_or("without id"),
            rejected.error
        );
    }
    for c in &report.calendars {
        let line = match &c.result {
            Ok(PassOutcome::Synced(s)) => {
                let mut line = format!(
                    "{}{} {} page(s): {} stored, {} deleted, {} tombstoned, {} swept",
                    if s.full { "full" } else { "incremental" },
                    if s.resynced { " (token expired)" } else { "" },
                    s.pages,
                    s.upserted,
                    s.deleted,
                    s.tombstoned,
                    s.swept,
                );
                if s.rechecked > 0 {
                    line.push_str(&format!(", {} rechecked", s.rechecked));
                }
                if !s.rejected.is_empty() {
                    line.push_str(&format!(", {} unreadable", s.rejected.len()));
                }
                line
            }
            Ok(PassOutcome::Busy) => "skipped: another pass is running".into(),
            Ok(PassOutcome::Overtaken) => "overtaken by a newer pass".into(),
            Err(e) => format!("failed: {e}"),
        };
        println!("  {:<40} {line}", name(c.key));
        if let Ok(PassOutcome::Synced(s)) = &c.result {
            for r in &s.rejected {
                println!("      {r}");
            }
        }
    }
    Ok(())
}
