use std::sync::{Arc, Mutex};

use serde_json::json;

use super::fake::*;
use super::*;
use crate::auth;
use crate::google::{Response, RetryPolicy};

#[test]
fn first_sync_lists_calendars_and_pages_through_events() {
    let google = FakeGoogle::new(|r| match r.path.as_str() {
        "/users/me/calendarList" => {
            assert_eq!(r.param("showHidden"), Some("true"));
            ok(calendar_list(&[ACCOUNT]))
        }
        "/calendars/alex@example.com/events" => {
            assert_eq!(r.param("singleEvents"), Some("false"));
            assert_eq!(r.param("syncToken"), None);
            match r.param("pageToken") {
                None => ok(json!({
                    "items": [timed("a", "2026-11-16T09:00:00+01:00", "2026-11-16T10:00:00+01:00")],
                    "nextPageToken": "p2",
                })),
                Some("p2") => ok(last_page(
                    vec![timed(
                        "b",
                        "2026-11-17T09:00:00+01:00",
                        "2026-11-17T10:00:00+01:00",
                    )],
                    "s1",
                )),
                other => panic!("unexpected page token {other:?}"),
            }
        }
        other => panic!("unexpected request {other}"),
    });
    let mut s = store();
    let report = block_on(sync_account(&mut s, ACCOUNT, &mut api(&google))).unwrap();

    assert_eq!(report.calendars.len(), 1);
    let stats = synced(&report.calendars[0].result);
    assert!(stats.full && !stats.resynced);
    assert_eq!((stats.pages, stats.upserted), (2, 2));
    assert_eq!(week_ids(&s), ["a", "b"]);
    assert_eq!(
        s.sync_token(report.calendars[0].key).unwrap().as_deref(),
        Some("s1")
    );
    assert!(google.requests().iter().all(|r| r.bearer == "t1"));
}

#[test]
fn next_pass_is_incremental_and_applies_cancellations() {
    let google = FakeGoogle::new(|r| match (r.path.as_str(), r.param("syncToken")) {
        ("/users/me/calendarList", _) => ok(calendar_list(&[ACCOUNT])),
        (_, None) => ok(last_page(
            vec![
                timed(
                    "a",
                    "2026-11-16T09:00:00+01:00",
                    "2026-11-16T10:00:00+01:00",
                ),
                timed(
                    "b",
                    "2026-11-17T09:00:00+01:00",
                    "2026-11-17T10:00:00+01:00",
                ),
            ],
            "s1",
        )),
        (_, Some("s1")) => ok(last_page(vec![cancelled("a")], "s2")),
        other => panic!("unexpected request {other:?}"),
    });
    let mut s = store();
    let mut api = api(&google);
    block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap();
    let report = block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap();

    let stats = synced(&report.calendars[0].result);
    assert!(!stats.full);
    assert_eq!(stats.deleted, 1);
    assert_eq!(week_ids(&s), ["b"]);
    assert_eq!(
        s.sync_token(report.calendars[0].key).unwrap().as_deref(),
        Some("s2")
    );
}

#[test]
fn gone_token_resyncs_fully_and_sweeps_only_at_the_end() {
    let google = FakeGoogle::new(|r| match (r.path.as_str(), r.param("syncToken")) {
        ("/users/me/calendarList", _) => ok(calendar_list(&[ACCOUNT])),
        (_, Some("old")) => status(410, "fullSyncRequired"),
        (_, None) => ok(last_page(
            vec![timed(
                "b",
                "2026-11-17T09:00:00+01:00",
                "2026-11-17T10:00:00+01:00",
            )],
            "fresh",
        )),
        other => panic!("unexpected request {other:?}"),
    });
    let mut s = store();
    let key = s
        .replace_calendar_list(
            ACCOUNT,
            &[CalendarEntry::from_google(list_entry(ACCOUNT)).unwrap()],
        )
        .unwrap()
        .keys[0];
    // A previous sync left "a" and the token "old".
    let pass = s.begin_sync(key).unwrap();
    s.apply(
        &pass,
        [timed(
            "a",
            "2026-11-16T09:00:00+01:00",
            "2026-11-16T10:00:00+01:00",
        )],
    )
    .unwrap();
    s.finish_sync(pass, "old").unwrap();

    let outcome = block_on(sync_calendar(&mut s, &mut api(&google), key, ACCOUNT)).unwrap();
    let PassOutcome::Synced(stats) = outcome else {
        panic!("expected a finished pass, got {outcome:?}");
    };
    assert!(stats.full && stats.resynced);
    assert_eq!(stats.swept, 1);
    assert_eq!(week_ids(&s), ["b"]);
    assert_eq!(s.sync_token(key).unwrap().as_deref(), Some("fresh"));
}

#[test]
fn repeated_gone_is_an_error_not_a_loop() {
    let google = FakeGoogle::new(|r| match r.path.as_str() {
        "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT])),
        _ => status(410, "fullSyncRequired"),
    });
    let mut s = store();
    let report = block_on(sync_account(&mut s, ACCOUNT, &mut api(&google))).unwrap();
    assert!(matches!(report.calendars[0].result, Err(ApiError::Gone)));
    assert_eq!(google.event_requests().len(), 2);
    // The failed pass released its lease: the next one starts at once.
    assert!(s.begin_sync(report.calendars[0].key).is_ok());
}

#[test]
fn expired_access_token_is_renewed_once() {
    let google = FakeGoogle::new(|r| match (r.bearer.as_str(), r.path.as_str()) {
        ("t1", _) => status(401, "authError"),
        (_, "/users/me/calendarList") => ok(calendar_list(&[ACCOUNT])),
        _ => ok(last_page(vec![], "s1")),
    });
    let mut s = store();
    let mut api = api(&google);
    let report = block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap();
    synced(&report.calendars[0].result);
    let bearers: Vec<_> = google.requests().into_iter().map(|r| r.bearer).collect();
    assert_eq!(bearers, ["t1", "t2", "t2"]);
}

#[test]
fn rejected_fresh_token_ends_the_account_run() {
    let google = FakeGoogle::new(|_| status(401, "authError"));
    let mut s = store();
    let err = block_on(sync_account(&mut s, ACCOUNT, &mut api(&google))).unwrap_err();
    assert!(matches!(err, Error::Api(ApiError::Unauthorized)));
    assert_eq!(google.requests().len(), 2);
}

#[test]
fn revoked_account_ends_the_run_before_any_request() {
    let google = FakeGoogle::new(|_| panic!("no request without a token"));
    let mut s = store();
    let mut api = CalendarApi::new(
        Arc::clone(&google),
        FakeCredentials {
            revoked: true,
            ..Default::default()
        },
    );
    let err = block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap_err();
    assert!(matches!(
        err,
        Error::Api(ApiError::Auth(auth::Error::Revoked))
    ));
}

#[test]
fn throttling_is_retried_until_it_passes() {
    let mut answers = vec![
        status(503, "backendError"),
        status(403, "rateLimitExceeded"),
        status(429, "rateLimitExceeded"),
    ]
    .into_iter();
    let google = FakeGoogle::new(move |r| match r.path.as_str() {
        "/users/me/calendarList" => answers
            .next()
            .unwrap_or_else(|| ok(calendar_list(&[ACCOUNT]))),
        other => panic!("unexpected request {other}"),
    });
    let mut s = store();
    let list = block_on(sync_calendar_list(&mut s, ACCOUNT, &mut api(&google))).unwrap();
    assert_eq!(list.calendars.len(), 1);
    assert_eq!(google.requests().len(), 4);
}

#[test]
fn throttling_gives_up_after_the_retries() {
    let google = FakeGoogle::new(|_| status(503, "backendError"));
    let mut s = store();
    let err = block_on(sync_account(&mut s, ACCOUNT, &mut api(&google))).unwrap_err();
    assert!(matches!(
        err,
        Error::Api(ApiError::Google { status: 503, .. })
    ));
    assert_eq!(
        google.requests().len(),
        1 + RetryPolicy::IMMEDIATE.retries as usize
    );
}

#[test]
fn a_failing_calendar_does_not_stop_the_others() {
    let google = FakeGoogle::new(|r| match r.path.as_str() {
        "/users/me/calendarList" => ok(calendar_list(&["gone@example.com", HOLIDAYS, ACCOUNT])),
        "/calendars/gone@example.com/events" => status(404, "notFound"),
        // The `#` of the id must arrive encoded, not as a fragment.
        "/calendars/cs.czech%23holiday@group.v.calendar.google.com/events" => {
            status(403, "forbidden")
        }
        "/calendars/alex@example.com/events" => ok(last_page(
            vec![timed(
                "a",
                "2026-11-16T09:00:00+01:00",
                "2026-11-16T10:00:00+01:00",
            )],
            "s1",
        )),
        other => panic!("unexpected request {other}"),
    });
    let mut s = store();
    let report = block_on(sync_account(&mut s, ACCOUNT, &mut api(&google))).unwrap();
    let results: Vec<_> = report.calendars.iter().map(|c| &c.result).collect();
    assert!(matches!(results[0], Err(ApiError::NotFound)));
    assert!(matches!(results[1], Err(ApiError::Forbidden { .. })));
    synced(results[2]);
    assert_eq!(week_ids(&s), ["a"]);
    // A refused calendar is not retried as if it were throttled.
    assert_eq!(google.event_requests().len(), 3);
}

#[test]
fn offline_keeps_the_store_and_releases_the_pass() {
    let online = Arc::new(Mutex::new(true));
    let switch = Arc::clone(&online);
    let google = FakeGoogle::new(move |r| {
        if !*switch.lock().unwrap() {
            return offline();
        }
        match r.path.as_str() {
            "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT])),
            _ => ok(last_page(
                vec![timed(
                    "a",
                    "2026-11-16T09:00:00+01:00",
                    "2026-11-16T10:00:00+01:00",
                )],
                "s1",
            )),
        }
    });
    let mut s = store();
    let mut api = api(&google);
    block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap();

    *online.lock().unwrap() = false;
    let err = block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap_err();
    assert!(matches!(err, Error::Api(ApiError::Network(_))));
    let key = the_key(&s, ACCOUNT);
    let failed = block_on(sync_calendar(&mut s, &mut api, key, ACCOUNT)).unwrap_err();
    assert!(matches!(failed.error, Error::Api(ApiError::Network(_))));
    assert!(!failed.changed, "nothing came");

    assert_eq!(week_ids(&s), ["a"]);
    assert_eq!(s.sync_token(key).unwrap().as_deref(), Some("s1"));
    assert!(
        s.begin_sync(key).is_ok(),
        "the failed pass released its lease"
    );
}

#[test]
fn a_pass_that_fails_after_a_page_says_that_it_stored_it() {
    let online = Arc::new(Mutex::new(false));
    let back = Arc::clone(&online);
    // As Google sends it: with a version and a zone.
    let mut a = timed(
        "a",
        "2026-11-16T09:00:00+01:00",
        "2026-11-16T10:00:00+01:00",
    );
    a["etag"] = json!("\"1\"");
    a["start"]["timeZone"] = json!("Europe/Prague");
    let google = FakeGoogle::new(move |r| match r.path.as_str() {
        "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT])),
        _ if r.param("pageToken").is_none() => ok(json!({"nextPageToken": "p2", "items": [a]})),
        _ if *back.lock().unwrap() => ok(json!({"items": [], "nextSyncToken": "s1"})),
        _ => Err(ureq::Error::HostNotFound),
    });
    let mut s = store();
    let mut api = api(&google);
    let list = block_on(sync_calendar_list(&mut s, ACCOUNT, &mut api)).unwrap();
    assert!(list.changed);
    let key = list.calendars[0].0;
    let failed = block_on(sync_calendar(&mut s, &mut api, key, ACCOUNT)).unwrap_err();
    assert!(failed.changed);
    assert_eq!(week_ids(&s), ["a"]);
    // The next try finds it stored: what the first one did not say, nobody
    // would.
    *online.lock().unwrap() = true;
    let outcome = block_on(sync_calendar(&mut s, &mut api, key, ACCOUNT)).unwrap();
    assert!(!outcome.changed(), "{outcome:?}");
    let list = block_on(sync_calendar_list(&mut s, ACCOUNT, &mut api)).unwrap();
    assert!(!list.changed);
}

#[test]
fn last_page_without_sync_token_fails_the_pass() {
    let google = FakeGoogle::new(|r| match r.path.as_str() {
        "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT])),
        _ => ok(json!({"items": [cancelled("x")]})),
    });
    let mut s = store();
    let report = block_on(sync_account(&mut s, ACCOUNT, &mut api(&google))).unwrap();
    assert!(matches!(
        report.calendars[0].result,
        Err(ApiError::BadResponse(_))
    ));
    let key = report.calendars[0].key;
    assert_eq!(s.sync_token(key).unwrap(), None);
    assert!(s.begin_sync(key).is_ok());
}

#[test]
fn a_running_pass_makes_the_next_one_skip() {
    let google = FakeGoogle::new(|r| match r.path.as_str() {
        "/users/me/calendarList" => ok(calendar_list(&[ACCOUNT])),
        other => panic!("no events request while a pass runs: {other}"),
    });
    let mut s = store();
    let list = block_on(sync_calendar_list(&mut s, ACCOUNT, &mut api(&google))).unwrap();
    let key = list.calendars[0].0;
    let _running = s.begin_sync(key).unwrap();
    let outcome = block_on(sync_calendar(&mut s, &mut api(&google), key, ACCOUNT)).unwrap();
    assert_eq!(outcome, PassOutcome::Busy);
}

#[test]
fn an_unreadable_list_entry_keeps_the_stored_calendar() {
    let mut role = "owner";
    let google = FakeGoogle::new(move |_| {
        let body = json!({"items": [
            {"id": ACCOUNT, "accessRole": role, "primary": true},
            {"id": "new@example.com", "accessRole": "god"},
        ]});
        role = "god";
        ok(body)
    });
    let mut s = store();
    let mut api = api(&google);
    let first = block_on(sync_calendar_list(&mut s, ACCOUNT, &mut api)).unwrap();
    assert_eq!(first.calendars.len(), 1);
    assert_eq!(first.rejected[0].id.as_deref(), Some("new@example.com"));

    let second = block_on(sync_calendar_list(&mut s, ACCOUNT, &mut api)).unwrap();
    assert_eq!(second.rejected.len(), 2);
    assert_eq!(second.calendars, first.calendars);
    assert_eq!(the_key(&s, ACCOUNT), first.calendars[0].0);
}

#[test]
fn calendar_list_follows_its_pages() {
    let google = FakeGoogle::new(|r| match r.param("pageToken") {
        None => ok(json!({"items": [list_entry("one@example.com")], "nextPageToken": "n"})),
        Some("n") => ok(json!({"items": [list_entry("two@example.com")], "nextPageToken": "m"})),
        Some("m") => ok(calendar_list(&[ACCOUNT])),
        other => panic!("unexpected page token {other:?}"),
    });
    let mut s = store();
    let list = block_on(sync_calendar_list(&mut s, ACCOUNT, &mut api(&google))).unwrap();
    let ids: Vec<_> = list.calendars.iter().map(|(_, e)| e.id.as_str()).collect();
    assert_eq!(ids, ["one@example.com", "two@example.com", ACCOUNT]);
}

#[test]
fn a_repeated_page_token_is_refused() {
    // A → B → A: a cycle, not just a token repeated at once.
    let google = FakeGoogle::new(|r| {
        let next = if r.param("pageToken") == Some("a") {
            "b"
        } else {
            "a"
        };
        ok(json!({"items": [], "nextPageToken": next}))
    });
    let mut s = store();
    let err = block_on(sync_calendar_list(&mut s, ACCOUNT, &mut api(&google))).unwrap_err();
    assert!(matches!(err, Error::Api(ApiError::BadResponse(_))));
}

/// The app runs sync on GPUI's background executor, which needs `Send`
/// futures.
#[test]
fn sync_futures_are_send() {
    fn assert_send<F: std::future::Future + Send>(_: F) {}
    let mut s = Store::open_in_memory().unwrap();
    let mut api = crate::google::GoogleCalendar::connect(
        crate::auth::OAuthClient::new("id", "secret"),
        crate::secrets::RefreshToken::new("r"),
    );
    assert_send(sync_account(&mut s, ACCOUNT, &mut api));
}

#[test]
fn a_list_without_the_own_primary_calendar_is_refused() {
    let lists = Mutex::new(vec![calendar_list(&[]), calendar_list(&[ACCOUNT])]);
    let google = FakeGoogle::new(move |r| match r.path.as_str() {
        "/users/me/calendarList" => ok(lists.lock().unwrap().pop().unwrap()),
        _ => ok(last_page(vec![], "s1")),
    });
    let mut s = store();
    let mut api = api(&google);
    block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap();
    // Then Google answers with an empty list: nothing is forgotten.
    let err = block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap_err();
    assert!(matches!(err, Error::ForeignList { .. }));
    assert_eq!(s.calendars().unwrap().len(), 1);
}

#[test]
fn an_events_page_cycle_fails_the_pass() {
    let google = FakeGoogle::new(|r| match (r.path.as_str(), r.param("pageToken")) {
        ("/users/me/calendarList", _) => ok(calendar_list(&[ACCOUNT])),
        (_, Some("a")) => ok(json!({"items": [], "nextPageToken": "b"})),
        _ => ok(json!({"items": [], "nextPageToken": "a"})),
    });
    let mut s = store();
    let report = block_on(sync_account(&mut s, ACCOUNT, &mut api(&google))).unwrap();
    assert!(matches!(
        report.calendars[0].result,
        Err(ApiError::BadResponse(_))
    ));
    assert_eq!(google.event_requests().len(), 3);
    assert!(s.begin_sync(report.calendars[0].key).is_ok());
}

#[test]
fn a_long_retry_after_is_returned_not_waited_for() {
    let google = FakeGoogle::new(|_| {
        Ok(Response {
            retry_after: Some(std::time::Duration::from_secs(3600)),
            ..status(429, "rateLimitExceeded").unwrap()
        })
    });
    let mut s = store();
    let mut api = api(&google).with_retry(RetryPolicy::default());
    let err = block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap_err();
    let Error::Api(ApiError::Google {
        status: 429,
        retry_after,
        ..
    }) = err
    else {
        panic!("expected the 429 back, got {err:?}");
    };
    assert_eq!(retry_after, Some(std::time::Duration::from_secs(3600)));
    assert_eq!(google.requests().len(), 1);
}

// ── a series cancelled in an incremental pass ───────────────────────────

const SERIES: &str = "/calendars/alex@example.com/events";

fn series_first_listing() -> Value {
    last_page(
        vec![
            json!({"id": "s", "summary": "Weekly",
                "start": {"dateTime": "2026-11-02T10:00:00+01:00", "timeZone": "Europe/Prague"},
                "end": {"dateTime": "2026-11-02T11:00:00+01:00", "timeZone": "Europe/Prague"},
                "recurrence": ["RRULE:FREQ=WEEKLY;BYDAY=MO"]}),
            json!({"id": "s_20261116T090000Z", "recurringEventId": "s", "summary": "Moved",
                "originalStartTime": {"dateTime": "2026-11-16T10:00:00+01:00"},
                "start": {"dateTime": "2026-11-16T14:00:00+01:00"},
                "end": {"dateTime": "2026-11-16T15:00:00+01:00"}}),
        ],
        "s1",
    )
}

/// Runs a first sync, then an incremental one whose page is `second`,
/// with `get` answering `events.get` for the moved instance.
fn cancel_series(
    second: Vec<Value>,
    get: Result<Response, ureq::Error>,
) -> (Store, Arc<FakeGoogle>, PassStats) {
    let mut get = Some(get);
    let google = FakeGoogle::new(move |r| match (r.path.as_str(), r.param("syncToken")) {
        ("/users/me/calendarList", _) => ok(calendar_list(&[ACCOUNT])),
        (SERIES, None) => ok(series_first_listing()),
        (SERIES, Some("s1")) => ok(last_page(second.clone(), "s2")),
        ("/calendars/alex@example.com/events/s_20261116T090000Z", _) => {
            get.take().expect("one events.get at most")
        }
        other => panic!("unexpected request {other:?}"),
    });
    let mut s = store();
    let mut api = api(&google);
    block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap();
    assert_eq!(week_ids(&s), ["s_20261116T090000Z"]);
    let report = block_on(sync_account(&mut s, ACCOUNT, &mut api)).unwrap();
    let stats = synced(&report.calendars[0].result).clone();
    (s, google, stats)
}

fn gets(google: &FakeGoogle) -> usize {
    google
        .requests()
        .iter()
        .filter(|r| r.path.contains("/events/"))
        .count()
}

#[test]
fn a_series_cancelled_alone_has_its_exceptions_rechecked() {
    let (s, google, stats) = cancel_series(
        vec![cancelled("s")],
        ok(
            json!({"id": "s_20261116T090000Z", "status": "cancelled", "recurringEventId": "s",
            "originalStartTime": {"dateTime": "2026-11-16T10:00:00+01:00"}}),
        ),
    );
    assert_eq!((stats.rechecked, gets(&google)), (1, 1));
    assert!(week_ids(&s).is_empty());
}

#[test]
fn an_exception_google_no_longer_knows_becomes_a_tombstone() {
    let (s, _, stats) = cancel_series(vec![cancelled("s")], status(404, "notFound"));
    assert_eq!(stats.rechecked, 1);
    assert!(week_ids(&s).is_empty());
}

#[test]
fn an_exception_google_still_shows_stays() {
    let (s, _, stats) = cancel_series(
        vec![cancelled("s")],
        ok(
            json!({"id": "s_20261116T090000Z", "recurringEventId": "s", "summary": "Moved",
            "originalStartTime": {"dateTime": "2026-11-16T10:00:00+01:00"},
            "start": {"dateTime": "2026-11-16T14:00:00+01:00"},
            "end": {"dateTime": "2026-11-16T15:00:00+01:00"}}),
        ),
    );
    assert_eq!(stats.rechecked, 1);
    assert_eq!(week_ids(&s), ["s_20261116T090000Z"]);
}

#[test]
fn exceptions_the_pass_mentions_are_not_rechecked() {
    let (s, google, stats) = cancel_series(
        vec![cancelled("s"), cancelled("s_20261116T090000Z")],
        status(500, "unused"),
    );
    assert_eq!((stats.rechecked, gets(&google)), (0, 0));
    assert!(week_ids(&s).is_empty());
}

#[test]
fn an_unreadable_event_counts_as_a_change() {
    let unreadable = crate::event::Change::from_google(json!({"id": "x", "start": 7}), None)
        .expect_err("a start that is a number is unreadable");
    let stats = PassStats {
        rejected: vec![unreadable],
        ..PassStats::default()
    };
    assert!(stats.changed(), "its hidden row replaced the stored event");
    assert!(!PassStats::default().changed());
}
