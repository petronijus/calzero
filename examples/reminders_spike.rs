//! Phase 6 spike: a calendar's default reminders written to Google
//! (`calendarList.patch`, `google::write::list_default_reminders`) against a
//! real test calendar, end to end.
//!
//!   just reminders-spike <account e-mail> <calendar id>
//!
//! Use a test calendar the account owns. A calendar list entry belongs to
//! the account alone, so nobody is told about any of this. The spike:
//! 1. sets two default reminders with the entry's current etag;
//! 2. sends another change with the etag from before step 1: Google must
//!    answer 412 (else the conflict check exists only in the unit test);
//! 3. sets none (`[]`) with the current etag: the defaults are gone;
//! 4. puts the reminders back as they were, also when a step failed.
//!
//! Prints each step's outcome; never a token.

use calzero::auth::OAuthClient;
use calzero::google::write::Etag;
use calzero::google::{ApiError, GoogleCalendar};
use calzero::secrets::TokenStore;
use calzero::store::Store;
use serde_json::{Value, json};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [email, calendar] = args.as_slice() else {
        eprintln!("usage: reminders_spike <account e-mail> <calendar id>");
        std::process::exit(2);
    };
    match async_io::block_on(run(email, calendar)) {
        Ok(()) => println!("all steps as expected"),
        Err(e) => {
            eprintln!("reminders spike failed: {e}");
            std::process::exit(1);
        }
    }
}

fn check(step: &str, ok: bool) -> Result<(), BoxError> {
    println!("{} {step}", if ok { "ok  " } else { "FAIL" });
    if ok {
        Ok(())
    } else {
        Err(format!("unexpected outcome: {step}").into())
    }
}

/// The calendar's entry in the account's calendar list.
async fn entry(api: &mut GoogleCalendar, calendar: &str) -> Result<Value, BoxError> {
    api.calendar_list()
        .await?
        .into_iter()
        .find(|e| e["id"] == calendar)
        .ok_or_else(|| "the calendar is not in the account's list".into())
}

/// A list entry's default reminders; a missing field is none.
fn defaults(entry: &Value) -> Value {
    entry
        .get("defaultReminders")
        .cloned()
        .unwrap_or_else(|| json!([]))
}

async fn run(email: &str, calendar: &str) -> Result<(), BoxError> {
    let keyring = TokenStore::connect().await?;
    calzero::clients::load().await?;
    // The client each account signed in with, as the app's store keeps it.
    let known = Store::open_read_only(&Store::default_path()?)
        .and_then(|s| s.account_clients())
        .unwrap_or_default();
    let refresh = keyring
        .load(email)
        .await?
        .ok_or("no refresh token for that account in the keyring")?;
    let client = OAuthClient::for_account(email, known.get(email).map(|c| c.kind), &refresh)?;
    let mut api = GoogleCalendar::connect(client, refresh);

    let before = entry(&mut api, calendar).await?;
    let original = defaults(&before);
    println!("     the calendar's default reminders now: {original}");

    let result = steps(&mut api, calendar, &before).await;
    // Back as they were, with whatever etag the entry has now.
    let now = entry(&mut api, calendar).await?;
    if defaults(&now) != original {
        let restored = api
            .list_default_reminders(calendar, &original, Etag::of(&now).as_ref())
            .await?;
        check(
            "the default reminders are back as they were",
            defaults(&restored) == original,
        )?;
    }
    result
}

async fn steps(api: &mut GoogleCalendar, calendar: &str, before: &Value) -> Result<(), BoxError> {
    let v1 = Etag::of(before).ok_or("the list entry has no etag")?;

    let two = json!([
        {"method": "popup", "minutes": 10},
        {"method": "email", "minutes": 60},
    ]);
    let set = api
        .list_default_reminders(calendar, &two, Some(&v1))
        .await?;
    check(
        "two default reminders set with the current etag",
        defaults(&set) == two,
    )?;
    let v2 = Etag::of(&set).ok_or("the answer has no etag")?;
    check("the entry has a new etag", v2 != v1)?;

    let stale = api
        .list_default_reminders(
            calendar,
            &json!([{"method": "popup", "minutes": 5}]),
            Some(&v1),
        )
        .await;
    println!(
        "     a change with the old etag answered: {:?}",
        stale.as_ref().map(|_| "applied")
    );
    check(
        "a change with the old etag is a conflict (412)",
        matches!(stale, Err(ApiError::Conflict)),
    )?;

    let cleared = api
        .list_default_reminders(calendar, &json!([]), Some(&v2))
        .await?;
    check(
        "none clears the default reminders",
        defaults(&cleared) == json!([]),
    )?;
    Ok(())
}
