//! Phase 2 spike: the write side of `calzero::google` against real
//! calendars, end to end.
//!
//!   just write-spike <account e-mail> <calendar id> <second calendar id>
//!
//! Use two test calendars of the account, without guests
//! (`sendUpdates=none` throughout, so nobody is e-mailed either way). The
//! spike:
//! 1. inserts an event under a fresh client id in the first calendar, then
//!    sends the same insert again: the second must return the same event;
//! 2. patches it with its etag, then patches with the old etag: 412;
//! 3. moves it to the second calendar with the old etag: 412; with the
//!    current one: it is there and gone from the first;
//! 4. deletes it there with an old etag: 412; with the current one; again:
//!    already gone;
//! 5. inserts what the new event's form sends with everything filled in (a
//!    repeating event with a call, no guests), reads it back, deletes it.
//!
//! `CALZERO_SPIKE_DRIVE_LINK`, a Google Drive link, is attached in step 5.
//!
//! Prints each step's outcome; never a token. A failing step still deletes
//! the event wherever it is, so nothing is left behind.

use calzero::auth::OAuthClient;
use calzero::google::write::{Deleted, Etag, SendUpdates, new_event_id};
use calzero::google::{ApiError, GoogleCalendar};
use calzero::secrets::TokenStore;
use calzero::store::Store;
use calzero::view::create::{self, Extras};
use calzero::view::panel::{self, Repeat, Visibility};
use serde_json::json;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [email, first, second] = args.as_slice() else {
        eprintln!("usage: write_spike <account e-mail> <calendar id> <second calendar id>");
        std::process::exit(2);
    };
    match async_io::block_on(run(email, first, second)) {
        Ok(()) => println!("all steps as expected"),
        Err(e) => {
            eprintln!("write spike failed: {e}");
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

async fn run(email: &str, first: &str, second: &str) -> Result<(), BoxError> {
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
    let id = new_event_id()?;

    let result = match steps(&mut api, &id, first, second).await {
        Ok(()) => form(&mut api, first).await,
        Err(e) => Err(e),
    };
    if result.is_err() {
        // Delete it wherever it ended up.
        for calendar in [first, second] {
            if let Ok(Some(event)) = api.event(calendar, &id).await
                && event["status"] != "cancelled"
                && let Some(etag) = Etag::of(&event)
            {
                let cleaned = api.delete(calendar, &id, &etag, SendUpdates::None).await;
                println!("cleanup in {calendar}: {cleaned:?}");
            }
        }
    }
    result
}

async fn steps(
    api: &mut GoogleCalendar,
    id: &str,
    first: &str,
    second: &str,
) -> Result<(), BoxError> {
    let none = SendUpdates::None;
    let event = json!({
        "summary": "calzero write spike",
        "start": {"dateTime": "2026-12-01T10:00:00", "timeZone": "Europe/Prague"},
        "end": {"dateTime": "2026-12-01T10:30:00", "timeZone": "Europe/Prague"},
    });
    let inserted = api.insert(first, id, &event, none).await?;
    check("insert under the client id", inserted["id"] == id)?;
    let again = api.insert(first, id, &event, none).await?;
    check(
        "the same insert again returns the same event",
        again["id"] == id && again["etag"] == inserted["etag"],
    )?;

    let v1 = Etag::of(&inserted).ok_or("no etag")?;
    let patched = api
        .patch(
            first,
            id,
            &v1,
            &json!({"summary": "calzero write spike (patched)"}),
            none,
        )
        .await?;
    let v2 = Etag::of(&patched).ok_or("no etag")?;
    check("patch with the current etag", v2 != v1)?;
    let stale = api
        .patch(first, id, &v1, &json!({"summary": "lost update"}), none)
        .await;
    check(
        "patch with the old etag is a conflict",
        matches!(stale, Err(ApiError::Conflict)),
    )?;

    let stale = api.move_event(first, id, &v1, second, none).await;
    println!(
        "     move with the old etag answered: {:?}",
        stale.as_ref().map(|_| "moved")
    );
    check(
        "move with the old etag is a conflict",
        matches!(stale, Err(ApiError::Conflict)),
    )?;
    let moved = api.move_event(first, id, &v2, second, none).await?;
    let v3 = Etag::of(&moved).ok_or("no etag")?;
    check("move with the current etag", moved["id"] == id)?;
    let there = api.event(second, id).await?;
    check(
        "the event is in the second calendar",
        there.is_some_and(|e| e["status"] != "cancelled"),
    )?;
    let here = api.event(first, id).await?;
    check(
        "and no longer in the first",
        here.is_none_or(|e| e["status"] == "cancelled"),
    )?;

    let stale = api.delete(second, id, &v1, none).await;
    check(
        "delete with an old etag is a conflict",
        matches!(stale, Err(ApiError::Conflict)),
    )?;
    let deleted = api.delete(second, id, &v3, none).await?;
    check("delete with the current etag", deleted == Deleted::Now)?;
    let gone = api.delete(second, id, &v3, none).await?;
    check("delete again: already gone", gone == Deleted::Already)?;
    Ok(())
}

/// The new event's form with everything filled in.
async fn form(api: &mut GoogleCalendar, calendar: &str) -> Result<(), BoxError> {
    let id = new_event_id()?;
    let result = form_steps(api, calendar, &id).await;
    // Google sets the call up after the insert, which changes the version
    // under the delete: read again, a few times.
    let mut cleaned = Ok(());
    for _ in 0..5 {
        let event = match api.event(calendar, &id).await {
            Ok(Some(event)) => event,
            Ok(None) => break,
            Err(e) => {
                cleaned = Err(e.into());
                continue;
            }
        };
        let Some(etag) = Etag::of(&event).filter(|_| event["status"] != "cancelled") else {
            break;
        };
        match api.delete(calendar, &id, &etag, SendUpdates::None).await {
            Ok(gone) => {
                cleaned = check("the form's event is deleted", gone == Deleted::Now);
                break;
            }
            Err(e) => cleaned = Err(e.into()),
        }
    }
    result.and(cleaned)
}

async fn form_steps(api: &mut GoogleCalendar, calendar: &str, id: &str) -> Result<(), BoxError> {
    let zone = jiff::tz::TimeZone::get("Europe/Prague")?;
    // A Saturday, repeating on weekdays.
    let time = create::at_click(jiff::civil::date(2026, 12, 5), 600, &zone).ok_or("no time")?;
    let extras = Extras {
        location: "Rudolfinum".into(),
        description: "First line\nsecond line".into(),
        reminders: "10m, 1h email".into(),
        repeat: Repeat::Weekdays,
        busy: false,
        visibility: Visibility::Private,
        color: Some("5".into()),
        links: std::env::var("CALZERO_SPIKE_DRIVE_LINK")
            .into_iter()
            .collect(),
    };
    let mut body = create::to_google(&time, "calzero write spike (form)");
    check(
        "the extras read",
        create::with_extras(&mut body, &time, &extras, Some("Europe/Prague")),
    )?;
    body["conferenceData"] = panel::meet_added(&new_event_id()?)["conferenceData"].clone();
    api.insert(calendar, id, &body, SendUpdates::None).await?;
    let event = api.event(calendar, id).await?.ok_or("not there")?;
    for field in [
        "summary",
        "location",
        "description",
        "recurrence",
        "transparency",
        "visibility",
        "colorId",
    ] {
        check(&format!("{field} as sent"), event[field] == body[field])?;
    }
    let reminders = event["reminders"]["overrides"].as_array().map(Vec::len);
    check("both reminders", reminders == Some(2))?;
    if !extras.links.is_empty() {
        check(
            "the attached file",
            event["attachments"][0]["fileUrl"] == extras.links[0].as_str(),
        )?;
        println!("     its title: {}", event["attachments"][0]["title"]);
    }
    check("a call", event["conferenceData"].is_object())?;
    check("nobody invited", event.get("attendees").is_none())
}
