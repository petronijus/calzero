//! Formatted descriptions against Google: what calzero writes reads back
//! as the same text and marks once Google has kept it.
//!
//!   just description-spike <account e-mail> <calendar id>
//!
//! Use a test calendar of the account, without guests (`sendUpdates=none`,
//! so nobody is e-mailed). For each case the spike inserts an event whose
//! description is what the card would write ([`description::written`] from
//! an HTML description, as Google Calendar's editor leaves one), reads the
//! event back, and compares [`description::parse`] of what Google stored
//! with what was sent; then it patches the description (the card's edit),
//! compares again, and deletes the event. A case that differs prints both
//! HTML texts (the cases are made up). Nothing is left behind, a failure
//! included.

use calzero::auth::OAuthClient;
use calzero::google::GoogleCalendar;
use calzero::google::write::{Etag, SendUpdates, new_event_id};
use calzero::secrets::TokenStore;
use calzero::store::Store;
use calzero::view::description::{self, Mark, Rich, Span};
use serde_json::json;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// How Google Calendar's own editor leaves a description: what the cases
/// are edits of.
const GOOGLE: &str = "<p dir=\"ltr\">Agenda</p>";

fn span(range: std::ops::Range<usize>, mark: Mark) -> Span {
    Span { range, mark }
}

fn cases() -> Vec<(&'static str, Rich)> {
    let link = |url: &str| Mark::Link(url.to_owned());
    vec![
        (
            "each mark",
            Rich::new(
                "bold italic underline strike link",
                vec![
                    span(0..4, Mark::Bold),
                    span(5..11, Mark::Italic),
                    span(12..21, Mark::Underline),
                    span(22..28, Mark::Strike),
                    span(29..33, link("https://example.com/doc?a=1&b=2")),
                ],
            ),
        ),
        (
            "nested marks",
            Rich::new(
                "bold and italic",
                vec![span(0..15, Mark::Bold), span(5..15, Mark::Italic)],
            ),
        ),
        (
            "lists",
            Rich::plain("Agenda\n• One\n  • Inner\n• Two\n1. First\n2. Second"),
        ),
        (
            "a numbered list from 8, Czech dates",
            Rich::plain("1. 12. kickoff\n8. 12. review\n9. 12. retro"),
        ),
        (
            "lines, spaces, an empty line",
            Rich::plain("two  spaces\n   indented\n\nČau & ahoj <ok> 🎉"),
        ),
        (
            "a web address",
            Rich::plain("see https://example.com/a?x=1&y=2 now\nmore"),
        ),
        ("one plain line with &", Rich::plain("A & B <c>")),
    ]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [email, calendar] = args.as_slice() else {
        eprintln!("usage: description_spike <account e-mail> <calendar id>");
        std::process::exit(2);
    };
    match async_io::block_on(run(email, calendar)) {
        Ok(0) => println!("every description reads back as written"),
        Ok(n) => {
            eprintln!("{n} case(s) differ");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("description spike failed: {e}");
            std::process::exit(1);
        }
    }
}

async fn run(email: &str, calendar: &str) -> Result<usize, BoxError> {
    let keyring = TokenStore::connect().await?;
    calzero::clients::load().await?;
    let known = Store::open_read_only(&Store::default_path()?)
        .and_then(|s| s.account_clients())
        .unwrap_or_default();
    let refresh = keyring
        .load(email)
        .await?
        .ok_or("no refresh token for that account in the keyring")?;
    let client = OAuthClient::for_account(email, known.get(email).map(|c| c.kind), &refresh)?;
    let mut api = GoogleCalendar::connect(client, refresh);
    let mut differ = 0;
    for (name, rich) in cases() {
        let id = new_event_id()?;
        let outcome = case(&mut api, calendar, &id, &rich).await;
        // Gone whatever happened.
        if let Ok(Some(event)) = api.event(calendar, &id).await
            && event["status"] != "cancelled"
            && let Some(etag) = Etag::of(&event)
        {
            api.delete(calendar, &id, &etag, SendUpdates::None).await?;
        }
        match outcome {
            Ok(None) => println!("ok   {name}"),
            Ok(Some((sent, stored))) => {
                differ += 1;
                println!("DIFF {name}\n     sent:   {sent}\n     stored: {stored}");
            }
            Err(e) => return Err(format!("{name}: {e}").into()),
        }
    }
    Ok(differ)
}

/// `None` when what Google keeps reads as what was sent, on insert and on
/// a patch; else the HTML sent and stored.
async fn case(
    api: &mut GoogleCalendar,
    calendar: &str,
    id: &str,
    rich: &Rich,
) -> Result<Option<(String, String)>, BoxError> {
    let none = SendUpdates::None;
    let sent = description::written(GOOGLE, rich);
    let event = json!({
        "summary": "calzero description spike",
        "start": {"dateTime": "2026-12-02T10:00:00", "timeZone": "Europe/Prague"},
        "end": {"dateTime": "2026-12-02T10:30:00", "timeZone": "Europe/Prague"},
        "description": GOOGLE,
    });
    let inserted = api.insert(calendar, id, &event, none).await?;
    let etag = Etag::of(&inserted).ok_or("no etag")?;
    // The card's edit: a patch of the description alone.
    let patched = api
        .patch(calendar, id, &etag, &json!({"description": sent}), none)
        .await?;
    let read = api.event(calendar, id).await?.ok_or("the event is gone")?;
    for stored in [&patched, &read] {
        let stored = stored["description"].as_str().unwrap_or_default();
        if !description::parse(stored).same_as(&description::parse(&sent)) {
            return Ok(Some((sent, stored.to_owned())));
        }
    }
    Ok(None)
}
