use super::*;
use jiff::civil::date;
use serde_json::json;

const ACCOUNT: &str = "alex@example.com";

fn prague() -> TimeZone {
    TimeZone::get("Europe/Prague").unwrap()
}

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn entry(id: &str) -> CalendarEntry {
    CalendarEntry::from_google(json!({
        "id": id, "summary": id, "accessRole": "owner", "timeZone": "Europe/Prague",
    }))
    .unwrap()
}

/// A store with one account and one calendar.
fn store() -> (Store, CalendarKey) {
    let mut s = Store::open_in_memory().unwrap();
    s.add_account(ACCOUNT).unwrap();
    let keys = s
        .replace_calendar_list(ACCOUNT, &[entry(ACCOUNT)])
        .unwrap()
        .keys;
    (s, keys[0])
}

fn timed(id: &str, start: &str, end: &str) -> Value {
    json!({"id": id, "status": "confirmed", "summary": id,
        "start": {"dateTime": start}, "end": {"dateTime": end}})
}

fn all_day(id: &str, start: &str, end: &str) -> Value {
    json!({"id": id, "summary": id, "start": {"date": start}, "end": {"date": end}})
}

/// Runs one complete pass with a single page.
fn sync(s: &mut Store, cal: CalendarKey, items: Vec<Value>, token: &str) -> ApplyReport {
    let pass = s.begin_sync(cal).unwrap();
    let report = s.apply(&pass, items).unwrap();
    s.finish_sync(pass, token).unwrap();
    report
}

/// A database file at an older schema `version` with one account and, when
/// `calendar`, its calendar 1.
fn old_database(version: usize, calendar: bool) -> (PathBuf, Connection) {
    let dir = std::env::temp_dir().join(format!("calzero-v{version}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut conn = Connection::open(dir.join("calzero.sqlite3")).unwrap();
    let tx = conn.transaction().unwrap();
    for step in &schema::MIGRATIONS[..version] {
        step.run(&tx).unwrap();
    }
    tx.pragma_update(None, "user_version", version as u32)
        .unwrap();
    tx.execute(
        "INSERT INTO accounts (email, added_utc) VALUES (?1, 0)",
        [ACCOUNT],
    )
    .unwrap();
    if calendar {
        tx.execute(
            "INSERT INTO calendars (account, id, summary, access_role, is_primary, hidden,
                 selected, raw, list_order, sync_token)
             VALUES (?1, 'c', 'c', 'owner', 1, 0, 1, '{}', 0, 'token')",
            [ACCOUNT],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    (dir, conn)
}

fn ids(events: &[StoredEvent]) -> Vec<&str> {
    events.iter().map(|e| e.id.as_str()).collect()
}

/// Everything in the week of 2026-11-16, Prague time.
fn week(s: &Store) -> Vec<StoredEvent> {
    s.events_between(
        ts("2026-11-15T23:00:00Z"),
        ts("2026-11-22T23:00:00Z"),
        &prague(),
    )
    .unwrap()
}

// ── schema ──────────────────────────────────────────────────────────────

#[test]
fn new_database_is_at_the_latest_version() {
    let s = Store::open_in_memory().unwrap();
    assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION as usize, schema::MIGRATIONS.len());
}

#[test]
fn a_file_mostly_of_free_room_is_compacted_and_keeps_its_data() {
    let dir = std::env::temp_dir().join(format!("calzero-compact-{}", std::process::id()));
    let path = dir.join("calzero.sqlite3");
    let big = "x".repeat(8 << 20);
    {
        let mut s = Store::open(&path).unwrap();
        s.add_account(ACCOUNT).unwrap();
        s.set_setting("big", &big).unwrap();
        s.set_setting("kept", "yes").unwrap();
    }
    assert!(!Store::compact(&path).unwrap(), "nothing to give back");
    // A reader beside it, as the views are.
    let mut reader = Store::open(&path).unwrap();
    reader.set_setting("big", "").unwrap();
    assert!(Store::compact(&path).unwrap());
    assert!(std::fs::metadata(&path).unwrap().len() < 1 << 20);
    assert_eq!(reader.setting("kept").unwrap().as_deref(), Some("yes"));
    assert_eq!(reader.accounts().unwrap(), [ACCOUNT]);
    reader.set_setting("kept", "still").unwrap();
    assert!(!Store::compact(&path).unwrap(), "once");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn file_database_reopens_with_its_data_and_refuses_a_newer_schema() {
    let dir = std::env::temp_dir().join(format!("calzero-store-{}", std::process::id()));
    let path = dir.join("nested").join("calzero.sqlite3");
    {
        let mut s = Store::open(&path).unwrap();
        s.add_account(ACCOUNT).unwrap();
    }
    {
        let s = Store::open(&path).unwrap();
        assert_eq!(s.accounts().unwrap(), [ACCOUNT]);
        assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
        let mode: String = s
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    match Store::open(&path) {
        Err(Error::NewerSchema { found, supported }) => {
            assert_eq!((found, supported), (SCHEMA_VERSION + 1, SCHEMA_VERSION));
        }
        Err(e) => panic!("unexpected error {e}"),
        Ok(_) => panic!("opened a newer schema"),
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn settings_round_trip_and_survive_a_reopen() {
    let dir = std::env::temp_dir().join(format!("calzero-settings-{}", std::process::id()));
    let path = dir.join("calzero.sqlite3");
    {
        let mut s = Store::open(&path).unwrap();
        assert_eq!(s.setting("hours_per_screen").unwrap(), None);
        s.set_setting("hours_per_screen", "12").unwrap();
        s.set_setting("hours_per_screen", "8").unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.setting("hours_per_screen").unwrap().as_deref(), Some("8"));
    drop(s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_version_1_database_gains_settings_and_keeps_its_data() {
    let (dir, conn) = old_database(1, false);
    drop(conn);
    let mut s = Store::open(&dir.join("calzero.sqlite3")).unwrap();
    assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(s.accounts().unwrap(), [ACCOUNT]);
    s.set_setting("k", "v").unwrap();
    drop(s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn calendar_prefs_are_kept_per_calendar() {
    let mut s = Store::open_in_memory().unwrap();
    s.add_account(ACCOUNT).unwrap();
    let keys = s
        .replace_calendar_list(ACCOUNT, &[entry(ACCOUNT), entry("team"), entry("holidays")])
        .unwrap()
        .keys;
    let prefs = |s: &Store| -> Vec<(CalendarKey, CalendarPrefs)> {
        s.calendars()
            .unwrap()
            .into_iter()
            .map(|c| (c.key, c.prefs))
            .collect()
    };
    assert!(
        prefs(&s)
            .iter()
            .all(|(_, p)| *p == CalendarPrefs::default())
    );

    s.set_calendar_shown(keys[2], Some(false)).unwrap();
    s.set_calendar_color(keys[2], Some("#ff0000")).unwrap();
    s.set_default_calendar(keys[1]).unwrap();
    s.set_default_calendar(keys[0]).unwrap();
    let p = prefs(&s);
    assert_eq!(p[2].1.shown, Some(false));
    assert_eq!(p[2].1.color.as_deref(), Some("#ff0000"));
    let defaults: Vec<CalendarKey> = p
        .iter()
        .filter(|(_, p)| p.is_default)
        .map(|(k, _)| *k)
        .collect();
    assert_eq!(defaults, [keys[0]], "only one default");

    let reader = CalendarEntry::from_google(json!({
        "id": "shared", "summary": "shared", "accessRole": "reader",
    }))
    .unwrap();
    let all = s
        .replace_calendar_list(
            ACCOUNT,
            &[entry(ACCOUNT), entry("team"), entry("holidays"), reader],
        )
        .unwrap()
        .keys;
    assert!(matches!(
        s.set_default_calendar(all[3]),
        Err(Error::ReadOnlyCalendar(_))
    ));

    s.set_calendar_color(keys[2], None).unwrap();
    s.set_calendar_shown(keys[2], None).unwrap();
    assert_eq!(prefs(&s)[2].1.color, None);
    assert_eq!(prefs(&s)[2].1.shown, None);

    // Placed calendars first, in their order; the rest in Google's.
    s.set_calendar_order(&[keys[2], keys[0]]).unwrap();
    let order: Vec<CalendarKey> = prefs(&s).iter().map(|(k, _)| *k).collect();
    assert_eq!(order, [keys[2], keys[0], keys[1], all[3]]);

    // A forgotten calendar takes its prefs with it; an unknown key fails.
    s.replace_calendar_list(ACCOUNT, &[entry(ACCOUNT), entry("team")])
        .unwrap();
    assert!(matches!(
        s.set_calendar_shown(keys[2], Some(true)),
        Err(Error::UnknownCalendar(_))
    ));
    let rows: i64 = s
        .conn
        .query_row(
            "SELECT count(*) FROM calendar_prefs WHERE cal = ?1",
            [keys[2].0],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn the_accounts_answer_is_stored_and_read_back() {
    let (mut s, cal) = store();
    let mut declined = timed(
        "d",
        "2026-11-17T09:00:00+01:00",
        "2026-11-17T10:00:00+01:00",
    );
    declined["attendees"] = json!([{"email": ACCOUNT, "self": true, "responseStatus": "declined"}]);
    sync(
        &mut s,
        cal,
        vec![
            declined,
            timed(
                "n",
                "2026-11-17T11:00:00+01:00",
                "2026-11-17T12:00:00+01:00",
            ),
        ],
        "t",
    );
    let w = week(&s);
    assert_eq!(w[0].self_response, Some(crate::event::Response::Declined));
    assert_eq!(w[1].self_response, None);
}

#[test]
fn version_3_derives_answers_from_stored_events() {
    let (dir, conn) = old_database(2, true);
    {
        let insert = |id: &str, raw: &str| {
            conn.execute(
                "INSERT INTO events (cal, id, status, kind, start_utc, end_utc, raw, sync_generation)
                 VALUES (1, ?1, 'confirmed', 'timed', 0, 60, ?2, 0)",
                [id, raw],
            )
            .unwrap();
        };
        insert(
            "yes",
            r#"{"attendees":[{"self":true,"responseStatus":"accepted"}]}"#,
        );
        insert("odd", r#"{"attendees":"nope"}"#);
        insert(
            "mixed",
            r#"{"attendees":["x",5,null,{"self":true,"responseStatus":"declined"}]}"#,
        );
        insert(
            "other",
            r#"{"attendees":[{"email":"x","responseStatus":"declined"}]}"#,
        );
        insert("none", r#"{}"#);
    }
    drop(conn);
    let s = Store::open(&dir.join("calzero.sqlite3")).unwrap();
    let answers: Vec<(String, Option<String>)> = s
        .conn
        .prepare("SELECT id, self_response FROM events ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        answers,
        [
            ("mixed".into(), Some("declined".into())),
            ("none".into(), None),
            ("odd".into(), None),
            ("other".into(), None),
            ("yes".into(), Some("accepted".into())),
        ]
    );
    drop(s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_read_snapshot_does_not_see_commits_made_during_it() {
    let dir = std::env::temp_dir().join(format!("calzero-snapshot-{}", std::process::id()));
    let path = dir.join("calzero.sqlite3");
    let mut reader = Store::open(&path).unwrap();
    let mut writer = Store::open(&path).unwrap();
    writer.add_account(ACCOUNT).unwrap();
    let seen = reader
        .read_snapshot(|s| {
            let before = s.accounts()?;
            writer.add_account("other@example.com")?;
            let after = s.accounts()?;
            Ok((before, after))
        })
        .unwrap();
    assert_eq!(seen.0, seen.1, "one snapshot");
    assert_eq!(
        reader.accounts().unwrap().len(),
        2,
        "the next read is fresh"
    );

    // An error inside ends the snapshot too.
    let failed: Result<(), Error> = reader.read_snapshot(|_| Err(Error::NoDataDir));
    assert!(failed.is_err());
    assert_eq!(reader.accounts().unwrap().len(), 2);

    // A panic inside ends it too: the connection stays usable.
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = reader.read_snapshot(|s| -> Result<(), Error> {
            s.accounts()?;
            panic!("a bug while loading");
        });
    }));
    assert!(caught.is_err());
    assert!(reader.read_snapshot(|s| s.accounts()).is_ok());
    drop((reader, writer));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn data_path_follows_xdg_and_ignores_relative_paths() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    };
    assert_eq!(
        data_path(env(&[("XDG_DATA_HOME", "/data"), ("HOME", "/home/p")])).unwrap(),
        PathBuf::from("/data/calzero/calzero.sqlite3")
    );
    assert_eq!(
        data_path(env(&[("XDG_DATA_HOME", "rel"), ("HOME", "/home/p")])).unwrap(),
        PathBuf::from("/home/p/.local/share/calzero/calzero.sqlite3")
    );
    assert!(matches!(data_path(env(&[])), Err(Error::NoDataDir)));
}

// ── accounts and calendars ──────────────────────────────────────────────

#[test]
fn accounts_are_idempotent_and_removing_one_forgets_its_data() {
    let (mut s, cal) = store();
    s.add_account(ACCOUNT).unwrap();
    s.add_account("alex.doe@work.example").unwrap();
    assert_eq!(s.accounts().unwrap().len(), 2);
    sync(
        &mut s,
        cal,
        vec![timed("a", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z")],
        "t1",
    );

    assert!(s.remove_account(ACCOUNT).unwrap());
    assert!(!s.remove_account(ACCOUNT).unwrap());
    assert!(s.calendars().unwrap().is_empty());
    assert!(week(&s).is_empty());
    assert!(matches!(s.sync_token(cal), Err(Error::UnknownCalendar(_))));
}

#[test]
fn an_accounts_client_is_kept_from_its_sign_in_and_changed_by_the_next() {
    let (mut s, _) = store();
    s.add_account(ACCOUNT).unwrap();
    assert!(
        s.account_clients().unwrap().is_empty(),
        "not known before a sign-in"
    );
    let work = AccountClient {
        kind: ClientKind::Workspace,
        hosted_domain: Some("work.example".into()),
    };
    s.set_account_client("alex.doe@work.example", &work)
        .unwrap();
    let consumer = AccountClient {
        kind: ClientKind::Google,
        hosted_domain: None,
    };
    s.set_account_client(ACCOUNT, &consumer).unwrap();
    assert_eq!(s.accounts().unwrap().len(), 2, "a sign-in adds the account");
    let clients = s.account_clients().unwrap();
    assert_eq!(clients["alex.doe@work.example"], work);
    assert_eq!(clients[ACCOUNT], consumer);
    s.set_account_client(ACCOUNT, &work).unwrap();
    assert_eq!(s.account_clients().unwrap()[ACCOUNT], work);
    // Adding it again (the poller does at every start) keeps it.
    s.add_account(ACCOUNT).unwrap();
    assert_eq!(s.account_clients().unwrap()[ACCOUNT], work);
}

#[test]
fn calendar_list_replacement_keeps_keys_and_drops_missing_calendars() {
    let (mut s, cal) = store();
    sync(
        &mut s,
        cal,
        vec![timed("a", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z")],
        "t1",
    );
    let keys = s
        .replace_calendar_list(ACCOUNT, &[entry("holidays"), entry(ACCOUNT)])
        .unwrap()
        .keys;
    assert_eq!(keys[1], cal, "a known calendar keeps its key");
    assert_eq!(s.sync_token(cal).unwrap().as_deref(), Some("t1"));
    let listed: Vec<_> = s
        .calendars()
        .unwrap()
        .into_iter()
        .map(|c| c.entry.id)
        .collect();
    assert_eq!(listed, ["holidays", ACCOUNT], "list order follows Google's");

    s.replace_calendar_list(ACCOUNT, &[entry("holidays")])
        .unwrap();
    assert!(
        week(&s).is_empty(),
        "a dropped calendar takes its events along"
    );

    assert!(matches!(
        s.replace_calendar_list("nobody@example.com", &[]),
        Err(Error::UnknownAccount(_))
    ));
}

#[test]
fn calendar_entry_round_trips() {
    let (s, cal) = store();
    let stored = s.calendars().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].key, cal);
    assert_eq!(stored[0].account, ACCOUNT);
    assert_eq!(stored[0].entry, entry(ACCOUNT));
}

// ── sync ────────────────────────────────────────────────────────────────

#[test]
fn first_pass_is_full_and_stores_the_token() {
    let (mut s, cal) = store();
    let pass = s.begin_sync(cal).unwrap();
    assert!(pass.is_full());
    assert_eq!(pass.sync_token(), None);
    s.apply(
        &pass,
        vec![timed("a", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z")],
    )
    .unwrap();
    assert_eq!(s.finish_sync(pass, "t1").unwrap(), 0);

    let pass = s.begin_sync(cal).unwrap();
    assert_eq!(pass.sync_token(), Some("t1"));
    assert!(!pass.is_full());
}

#[test]
fn incremental_pass_updates_and_deletes() {
    let (mut s, cal) = store();
    sync(
        &mut s,
        cal,
        vec![
            timed("a", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z"),
            timed("b", "2026-11-17T09:00:00Z", "2026-11-17T10:00:00Z"),
        ],
        "t1",
    );
    let report = sync(
        &mut s,
        cal,
        vec![
            timed("a", "2026-11-18T09:00:00Z", "2026-11-18T10:00:00Z"),
            json!({"id": "b", "status": "cancelled"}),
            json!({"id": "never-seen", "status": "cancelled"}),
        ],
        "t2",
    );
    assert_eq!(
        report,
        ApplyReport {
            upserted: 1,
            deleted: 1,
            cancelled_roots: vec!["b".into(), "never-seen".into()],
            ..ApplyReport::default()
        }
    );
    let events = week(&s);
    assert_eq!(ids(&events), ["a"]);
    assert!(matches!(
        events[0].time,
        EventTime::Timed { start, .. } if start == ts("2026-11-18T09:00:00Z")
    ));
    assert_eq!(s.sync_token(cal).unwrap().as_deref(), Some("t2"));
}

#[test]
fn full_resync_sweeps_only_at_the_end() {
    let (mut s, cal) = store();
    sync(
        &mut s,
        cal,
        vec![
            timed("a", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z"),
            timed("gone", "2026-11-17T09:00:00Z", "2026-11-17T10:00:00Z"),
        ],
        "t1",
    );

    // Google answered 410: start over without the token.
    let pass = s.begin_full_sync(cal).unwrap();
    assert!(pass.is_full());
    assert_eq!(s.sync_token(cal).unwrap(), None);
    s.apply(
        &pass,
        vec![timed("a", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z")],
    )
    .unwrap();
    assert_eq!(
        ids(&week(&s)),
        ["a", "gone"],
        "nothing disappears while the pass runs"
    );
    assert_eq!(s.finish_sync(pass, "t2").unwrap(), 1);
    assert_eq!(ids(&week(&s)), ["a"]);
}

#[test]
fn interrupted_full_pass_restarts_full() {
    let (mut s, cal) = store();
    let pass = s.begin_sync(cal).unwrap();
    s.apply(
        &pass,
        vec![timed(
            "stale",
            "2026-11-16T09:00:00Z",
            "2026-11-16T10:00:00Z",
        )],
    )
    .unwrap();
    drop(pass); // the app died before the last page, holding the lease

    let later = Timestamp::now() + PASS_LEASE + std::time::Duration::from_secs(1);
    let pass = s.begin_sync_at(cal, later).unwrap();
    assert!(
        pass.is_full(),
        "no token was stored, so the next pass is full"
    );
    s.apply(
        &pass,
        vec![timed("a", "2026-11-16T11:00:00Z", "2026-11-16T12:00:00Z")],
    )
    .unwrap();
    s.finish_sync(pass, "t1").unwrap();
    assert_eq!(ids(&week(&s)), ["a"]);
}

#[test]
fn a_pass_overtaken_by_a_full_resync_is_refused() {
    let (mut s, cal) = store();
    sync(&mut s, cal, vec![], "t1");
    let old = s.begin_sync(cal).unwrap();
    let new = s.begin_full_sync(cal).unwrap();
    let late = vec![timed("a", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z")];
    assert!(matches!(s.apply(&old, late), Err(Error::StalePass(_))));
    assert!(matches!(
        s.finish_sync(old, "t-old"),
        Err(Error::StalePass(_))
    ));
    assert_eq!(s.finish_sync(new, "t2").unwrap(), 0);
    assert_eq!(s.sync_token(cal).unwrap().as_deref(), Some("t2"));
    assert!(week(&s).is_empty());
}

#[test]
fn a_page_is_all_or_nothing() {
    let (mut s, cal) = store();
    let pass = s.begin_sync(cal).unwrap();
    // Valid JSON cannot make an insert fail, so a temporary trigger makes
    // the second item's insert fail.
    s.conn
        .execute_batch(
            "CREATE TEMP TRIGGER fail_b BEFORE INSERT ON events WHEN NEW.id = 'b'
             BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
    let page = vec![
        timed("a", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z"),
        timed("b", "2026-11-16T11:00:00Z", "2026-11-16T12:00:00Z"),
    ];
    assert!(matches!(s.apply(&pass, page), Err(Error::Sqlite(_))));
    assert!(week(&s).is_empty(), "the first item was rolled back too");
}

#[test]
fn unparseable_events_are_kept_hidden_and_reported() {
    let (mut s, cal) = store();
    let report = sync(
        &mut s,
        cal,
        vec![
            json!({"id": "bad", "start": {"date": "2026-11-16"}}),
            json!({"summary": "no id at all"}),
            timed("ok", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z"),
        ],
        "t1",
    );
    assert_eq!(report.upserted, 1);
    assert_eq!(report.rejected.len(), 2);
    assert_eq!(report.rejected[0].id.as_deref(), Some("bad"));
    assert_eq!(ids(&week(&s)), ["ok"]);
    let kept = s.raw_event(cal, "bad").unwrap().unwrap();
    assert_eq!(kept["start"]["date"], "2026-11-16");

    // A later, valid version of the event replaces it.
    sync(
        &mut s,
        cal,
        vec![all_day("bad", "2026-11-16", "2026-11-17")],
        "t2",
    );
    assert_eq!(ids(&week(&s)), ["bad", "ok"]);
}

// ── recurring series ────────────────────────────────────────────────────

fn series_page() -> Vec<Value> {
    vec![
        json!({"id": "s", "iCalUID": "s@google.com", "summary": "Weekly",
            "start": {"dateTime": "2026-11-02T10:00:00+01:00", "timeZone": "Europe/Prague"},
            "end": {"dateTime": "2026-11-02T11:00:00+01:00", "timeZone": "Europe/Prague"},
            "recurrence": ["RRULE:FREQ=WEEKLY;BYDAY=MO"]}),
        json!({"id": "s_20261116T090000Z", "recurringEventId": "s", "summary": "Moved",
            "originalStartTime": {"dateTime": "2026-11-16T10:00:00+01:00"},
            "start": {"dateTime": "2026-11-16T14:00:00+01:00"},
            "end": {"dateTime": "2026-11-16T15:00:00+01:00"}}),
        json!({"id": "s_20261109T090000Z", "status": "cancelled", "recurringEventId": "s",
            "originalStartTime": {"dateTime": "2026-11-09T10:00:00+01:00"}}),
    ]
}

#[test]
fn series_are_stored_as_master_exceptions_and_tombstones() {
    let (mut s, cal) = store();
    let report = sync(&mut s, cal, series_page(), "t1");
    assert_eq!((report.upserted, report.tombstoned), (2, 1));

    let masters = s.series_masters().unwrap();
    assert_eq!(ids(&masters), ["s"]);
    assert_eq!(masters[0].recurrence, ["RRULE:FREQ=WEEKLY;BYDAY=MO"]);

    // The view query has the changed instance, never the master.
    assert_eq!(ids(&week(&s)), ["s_20261116T090000Z"]);

    let ex = s.series_exceptions(cal, "s").unwrap();
    assert_eq!(ids(&ex.changed), ["s_20261116T090000Z"]);
    assert_eq!(
        ex.changed[0].original_start,
        Some(OriginalStart::Timed(ts("2026-11-16T09:00:00Z")))
    );
    assert_eq!(
        ex.cancelled,
        [Tombstone {
            cal,
            id: "s_20261109T090000Z".into(),
            recurring_event_id: "s".into(),
            original_start: Some(OriginalStart::Timed(ts("2026-11-09T09:00:00Z"))),
        }]
    );
}

#[test]
fn cancelling_a_changed_instance_by_id_alone_keeps_what_the_store_knew() {
    let (mut s, cal) = store();
    sync(&mut s, cal, series_page(), "t1");
    let report = sync(
        &mut s,
        cal,
        vec![json!({"id": "s_20261116T090000Z", "status": "cancelled"})],
        "t2",
    );
    assert_eq!(report.tombstoned, 1);
    assert!(week(&s).is_empty());
    let ex = s.series_exceptions(cal, "s").unwrap();
    assert!(ex.changed.is_empty());
    assert_eq!(ex.cancelled.len(), 2);
    assert_eq!(
        ex.cancelled[1].original_start,
        Some(OriginalStart::Timed(ts("2026-11-16T09:00:00Z")))
    );
}

#[test]
fn cancelling_a_series_removes_the_master_only() {
    let (mut s, cal) = store();
    sync(&mut s, cal, series_page(), "t1");
    let report = sync(
        &mut s,
        cal,
        vec![json!({"id": "s", "status": "cancelled"})],
        "t2",
    );
    assert_eq!(report.deleted, 1);
    assert!(s.series_masters().unwrap().is_empty());
    // Google still lists the moved instance as confirmed; it stays until
    // Google cancels it too.
    assert_eq!(ids(&week(&s)), ["s_20261116T090000Z"]);
    let ex = s.series_exceptions(cal, "s").unwrap();
    assert_eq!((ex.changed.len(), ex.cancelled.len()), (1, 1));
}

#[test]
fn an_exception_cancelled_by_id_after_its_master_becomes_a_tombstone() {
    let (mut s, cal) = store();
    sync(&mut s, cal, series_page(), "t1");
    let report = sync(
        &mut s,
        cal,
        vec![json!({"id": "s", "status": "cancelled"})],
        "t2",
    );
    assert_eq!(report.cancelled_roots, ["s"]);
    assert_eq!(
        s.live_exceptions(cal, &report.cancelled_roots).unwrap(),
        ["s_20261116T090000Z"]
    );

    let report = sync(
        &mut s,
        cal,
        vec![json!({"id": "s_20261116T090000Z", "status": "cancelled"})],
        "t3",
    );
    assert_eq!(report.tombstoned, 1);
    assert!(week(&s).is_empty());
    assert!(s.live_exceptions(cal, &["s".into()]).unwrap().is_empty());
}

/// Seen on a real calendar: a full listing holds a deleted series' master
/// (only `id` and `status`) together with its instances, some of them
/// still confirmed, in either order. The result must not depend on it.
#[test]
fn a_cancelled_master_and_its_instances_in_either_order() {
    let mut page = series_page();
    page[0] = json!({"id": "s", "status": "cancelled"});
    let mut reversed = page.clone();
    reversed.reverse();

    let (mut a, cal_a) = store();
    sync(&mut a, cal_a, page, "t1");
    let (mut b, cal_b) = store();
    sync(&mut b, cal_b, reversed, "t1");

    assert_eq!(ids(&week(&a)), ["s_20261116T090000Z"]);
    assert_eq!(ids(&week(&b)), ids(&week(&a)));
    assert!(a.series_masters().unwrap().is_empty());
    assert_eq!(
        a.series_exceptions(cal_a, "s").unwrap().cancelled.len(),
        b.series_exceptions(cal_b, "s").unwrap().cancelled.len()
    );
}

// ── reading ─────────────────────────────────────────────────────────────

#[test]
fn range_query_overlap_rules() {
    let (mut s, cal) = store();
    sync(
        &mut s,
        cal,
        vec![
            // Ends exactly where the week starts: outside.
            timed("before", "2026-11-15T22:00:00Z", "2026-11-15T23:00:00Z"),
            // Starts before, ends inside.
            timed("straddles", "2026-11-15T22:30:00Z", "2026-11-15T23:30:00Z"),
            // Zero length at the very start: inside.
            timed("reminder", "2026-11-15T23:00:00Z", "2026-11-15T23:00:00Z"),
            // Starts exactly where the week ends: outside.
            timed("after", "2026-11-22T23:00:00Z", "2026-11-23T00:00:00Z"),
            // Sunday 22 November: the last day of the week in Prague.
            all_day("sunday", "2026-11-22", "2026-11-23"),
            // Monday 23 November: outside.
            all_day("next-monday", "2026-11-23", "2026-11-24"),
            // Ends (exclusively) on Monday 16 November: outside.
            all_day("last-week", "2026-11-14", "2026-11-16"),
            all_day("trip", "2026-11-10", "2026-11-18"),
        ],
        "t1",
    );
    assert_eq!(
        ids(&week(&s)),
        ["trip", "sunday", "straddles", "reminder"],
        "all-day events first, then by start"
    );
}

#[test]
fn zone_less_events_carry_the_calendar_zone() {
    let (mut s, cal) = store();
    sync(
        &mut s,
        cal,
        vec![timed("a", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z")],
        "t1",
    );
    let e = &week(&s)[0];
    assert_eq!(e.calendar_zone.as_deref(), Some("Europe/Prague"));
    assert!(matches!(
        &e.time,
        EventTime::Timed {
            start_zone: None,
            ..
        }
    ));
}

#[test]
fn day_bounds_follow_the_view_zone() {
    let z = prague();
    // A whole Prague day.
    assert_eq!(
        day_bounds(ts("2026-11-15T23:00:00Z"), ts("2026-11-16T23:00:00Z"), &z),
        (date(2026, 11, 16), date(2026, 11, 17))
    );
    // Part of a day still covers it.
    assert_eq!(
        day_bounds(ts("2026-11-16T08:00:00Z"), ts("2026-11-16T09:00:00Z"), &z),
        (date(2026, 11, 16), date(2026, 11, 17))
    );
    // Over the end of summer time (25 October 2026, a 25-hour day).
    assert_eq!(
        day_bounds(ts("2026-10-24T22:00:00Z"), ts("2026-10-25T23:00:00Z"), &z),
        (date(2026, 10, 25), date(2026, 10, 26))
    );
    // An empty range still yields a valid (empty) bound.
    let (a, b) = day_bounds(ts("2026-11-15T23:00:00Z"), ts("2026-11-15T23:00:00Z"), &z);
    assert!(a <= b);
}

// ── exclusive passes ────────────────────────────────────────────────────

#[test]
fn a_second_pass_waits_while_one_is_alive() {
    let (mut s, cal) = store();
    sync(&mut s, cal, vec![], "t1");
    let a = s.begin_sync(cal).unwrap();
    assert!(matches!(s.begin_sync(cal), Err(Error::SyncBusy(_))));
    s.finish_sync(a, "t2").unwrap();
    let b = s.begin_sync(cal).unwrap();
    assert_eq!(b.sync_token(), Some("t2"));
}

#[test]
fn a_long_full_pass_is_not_restarted_by_polls() {
    let (mut s, cal) = store();
    let full = s.begin_sync(cal).unwrap();
    assert!(full.is_full());
    // The token is gone while the full pass runs; a poll must not start
    // another full pass over it.
    assert!(matches!(s.begin_sync(cal), Err(Error::SyncBusy(_))));
    s.apply(
        &full,
        vec![timed("a", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z")],
    )
    .unwrap();
    s.finish_sync(full, "t1").unwrap();
    assert_eq!(ids(&week(&s)), ["a"]);
}

#[test]
fn an_overtaken_pass_cannot_put_old_data_over_new() {
    let (mut s, cal) = store();
    sync(
        &mut s,
        cal,
        vec![timed("x", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z")],
        "t1",
    );
    // Pass A hangs; its lease runs out and pass B takes over.
    let a = s.begin_sync(cal).unwrap();
    let later = Timestamp::now() + PASS_LEASE + std::time::Duration::from_secs(1);
    let b = s.begin_sync_at(cal, later).unwrap();
    s.apply(&b, vec![json!({"id": "x", "status": "cancelled"})])
        .unwrap();
    s.finish_sync(b, "t2").unwrap();

    // A's late response still holds the old copy of x.
    let late = vec![timed("x", "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z")];
    assert!(matches!(s.apply(&a, late), Err(Error::StalePass(_))));
    assert!(matches!(
        s.finish_sync(a, "t1-late"),
        Err(Error::StalePass(_))
    ));
    assert!(week(&s).is_empty());
    assert_eq!(s.sync_token(cal).unwrap().as_deref(), Some("t2"));
}

#[test]
fn abandoning_a_pass_frees_the_calendar_at_once() {
    let (mut s, cal) = store();
    sync(&mut s, cal, vec![], "t1");
    let a = s.begin_sync(cal).unwrap();
    s.abandon_sync(a).unwrap();
    let b = s.begin_sync(cal).unwrap();
    assert_eq!(b.sync_token(), Some("t1"), "the token is untouched");

    // A stale pass releases nothing.
    let c = s.begin_full_sync(cal).unwrap();
    s.abandon_sync(b).unwrap();
    assert!(matches!(s.begin_sync(cal), Err(Error::SyncBusy(_))));
    s.finish_sync(c, "t2").unwrap();
}

#[test]
fn a_forgotten_calendar_key_is_never_reused() {
    let (mut s, first) = store();
    let keys = s
        .replace_calendar_list(ACCOUNT, &[entry(ACCOUNT), entry("second")])
        .unwrap()
        .keys;
    assert_eq!(keys[0], first);
    // Forget the calendar with the highest key, then add another one.
    s.replace_calendar_list(ACCOUNT, &[entry(ACCOUNT)]).unwrap();
    let again = s
        .replace_calendar_list(ACCOUNT, &[entry(ACCOUNT), entry("third")])
        .unwrap()
        .keys;
    assert!(again[1] > keys[1], "{} reused {}", again[1], keys[1]);
}

#[test]
fn an_unreadable_exception_still_hides_its_instance() {
    let (mut s, cal) = store();
    sync(&mut s, cal, series_page(), "t1");
    let report = sync(
        &mut s,
        cal,
        vec![json!({"id": "s_20261116T090000Z", "status": "weird",
            "recurringEventId": "s",
            "originalStartTime": {"dateTime": "2026-11-16T10:00:00+01:00"},
            "start": {"dateTime": "2026-11-16T14:00:00+01:00"},
            "end": {"dateTime": "2026-11-16T15:00:00+01:00"}})],
        "t2",
    );
    assert_eq!(report.rejected.len(), 1);
    let ex = s.series_exceptions(cal, "s").unwrap();
    assert!(ex.changed.is_empty());
    assert_eq!(
        ex.unreadable,
        [Tombstone {
            cal,
            id: "s_20261116T090000Z".into(),
            recurring_event_id: "s".into(),
            original_start: Some(OriginalStart::Timed(ts("2026-11-16T09:00:00Z"))),
        }]
    );
}

#[test]
fn an_existing_loose_data_directory_is_made_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("calzero-perm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = dir.join("calzero.sqlite3");
    drop(Store::open(&path).unwrap());
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&path), 0o600);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_written_event_shows_at_once_and_follows_google_after() {
    let (mut s, cal) = store();
    sync(
        &mut s,
        cal,
        vec![timed(
            "a",
            "2026-11-16T09:00:00+01:00",
            "2026-11-16T10:00:00+01:00",
        )],
        "t1",
    );
    s.put_written(
        cal,
        timed(
            "new",
            "2026-11-17T09:00:00+01:00",
            "2026-11-17T09:30:00+01:00",
        ),
    )
    .unwrap();
    assert_eq!(ids(&week(&s)), ["a", "new"]);
    assert_eq!(
        s.sync_token(cal).unwrap().as_deref(),
        Some("t1"),
        "the token stays"
    );

    // Google's later version wins as usual.
    let mut renamed = timed(
        "new",
        "2026-11-17T09:00:00+01:00",
        "2026-11-17T09:30:00+01:00",
    );
    renamed["summary"] = json!("renamed");
    sync(&mut s, cal, vec![renamed], "t2");
    assert_eq!(week(&s)[1].summary.as_deref(), Some("renamed"));

    // A full pass that no longer finds it sweeps it.
    let pass = s.begin_full_sync(cal).unwrap();
    s.apply(
        &pass,
        vec![timed(
            "a",
            "2026-11-16T09:00:00+01:00",
            "2026-11-16T10:00:00+01:00",
        )],
    )
    .unwrap();
    s.finish_sync(pass, "t3").unwrap();
    assert_eq!(ids(&week(&s)), ["a"]);
    assert!(matches!(
        s.put_written(CalendarKey(999), json!({})),
        Err(Error::UnknownCalendar(_))
    ));
}

#[test]
fn an_unchanged_or_older_version_leaves_the_stored_event_alone() {
    let (mut s, cal) = store();
    let version = |summary: &str, etag: &str, updated: &str| {
        let mut e = timed(
            "a",
            "2026-11-16T09:00:00+01:00",
            "2026-11-16T10:00:00+01:00",
        );
        e["summary"] = json!(summary);
        e["etag"] = json!(etag);
        e["updated"] = json!(updated);
        e["start"]["timeZone"] = json!("Europe/Prague");
        e
    };
    let first = version("first", "\"1\"", "2026-11-16T08:00:00.000Z");
    assert_eq!(sync(&mut s, cal, vec![first.clone()], "t1").upserted, 1);

    // A full pass listing it unchanged writes nothing and sweeps nothing.
    let pass = s.begin_full_sync(cal).unwrap();
    assert_eq!(s.apply(&pass, vec![first.clone()]).unwrap().upserted, 0);
    assert_eq!(s.finish_sync(pass, "t2").unwrap(), 0);
    assert_eq!(ids(&week(&s)), ["a"]);

    // The user's write lands while a pass listed the older version.
    let pass = s.begin_full_sync(cal).unwrap();
    s.put_written(cal, version("written", "\"2\"", "2026-11-16T08:05:00.000Z"))
        .unwrap();
    assert_eq!(s.apply(&pass, vec![first]).unwrap().upserted, 0);
    assert_eq!(s.finish_sync(pass, "t3").unwrap(), 0, "not swept");
    assert_eq!(week(&s)[0].summary.as_deref(), Some("written"));

    // A newer version replaces it.
    let newer = version("newer", "\"3\"", "2026-11-16T08:10:00.000Z");
    assert_eq!(sync(&mut s, cal, vec![newer.clone()], "t4").upserted, 1);
    assert_eq!(week(&s)[0].summary.as_deref(), Some("newer"));

    // Times that hang on the calendar's zone are read again every time.
    let mut bare = newer;
    bare["start"] = json!({"dateTime": "2026-11-16T09:00:00"});
    bare["end"] = json!({"dateTime": "2026-11-16T10:00:00"});
    bare["etag"] = json!("\"4\"");
    bare["updated"] = json!("2026-11-16T08:20:00.000Z");
    assert_eq!(sync(&mut s, cal, vec![bare.clone()], "t5").upserted, 1);
    assert_eq!(sync(&mut s, cal, vec![bare], "t6").upserted, 1);
}

#[test]
fn version_4_derives_edit_facts_from_stored_events() {
    let (dir, conn) = old_database(3, true);
    {
        let insert = |id: &str, raw: &str| {
            conn.execute(
                "INSERT INTO events (cal, id, status, kind, start_utc, end_utc, raw, sync_generation)
                 VALUES (1, ?1, 'confirmed', 'timed', 0, 60, ?2, 0)",
                [id, raw],
            )
            .unwrap();
        };
        insert(
            "mine",
            r#"{"organizer":{"self":true},"colorId":"5","attendees":[{"self":true},{"email":"a"},{"email":"r","resource":true},"x"]}"#,
        );
        insert(
            "guest",
            r#"{"organizer":{"email":"o"},"guestsCanModify":true}"#,
        );
        insert(
            "odd",
            r#"{"organizer":"o","attendees":"nope","guestsCanModify":"yes"}"#,
        );
        insert("none", r#"{}"#);
    }
    drop(conn);
    let s = Store::open(&dir.join("calzero.sqlite3")).unwrap();
    let facts: Vec<(String, bool, bool, u32, Option<String>)> = s
        .conn
        .prepare(
            "SELECT id, organizer_self, guests_can_modify, guests, color_id FROM events ORDER BY id",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        facts,
        [
            ("guest".into(), false, true, 0, None),
            ("mine".into(), true, false, 2, Some("5".into())),
            ("none".into(), false, false, 0, None),
            ("odd".into(), false, false, 0, None),
        ]
    );
    drop(s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn people_met_are_the_guests_of_stored_events_most_often_first() {
    let (mut s, cal) = store();
    s.add_account("me@x.cz").unwrap();
    let meeting = |id: &str, start: &str, guests: Value| {
        let mut e = timed(id, start, "2026-11-17T11:00:00+01:00");
        e["attendees"] = guests;
        e
    };
    sync(
        &mut s,
        cal,
        vec![
            meeting(
                "m1",
                "2026-11-17T10:00:00+01:00",
                json!([
                    {"email": "me@x.cz", "self": true},
                    {"email": "Anna@X.cz", "displayName": "Anna"},
                    {"email": "room@resource.calendar.google.com", "resource": true},
                ]),
            ),
            meeting(
                "m2",
                "2026-11-16T10:00:00+01:00",
                json!([
                    {"email": "me@x.cz"},
                    {"email": "anna@x.cz"},
                    {"email": "bob@x.cz"},
                    {"email": "not an address"},
                ]),
            ),
        ],
        "t1",
    );
    let met = s.people_met(10).unwrap();
    let list: Vec<(&str, Option<&str>, u32)> = met
        .iter()
        .map(|f| (f.email.as_str(), f.name.as_deref(), f.met))
        .collect();
    assert_eq!(
        list,
        vec![("anna@x.cz", Some("Anna"), 2), ("bob@x.cz", None, 1)]
    );
    assert_eq!(met[0].last_met, Some(ts("2026-11-17T09:00:00Z")));
}

/// Every kind of row version 7 derives something for.
fn page_of_every_kind() -> Vec<Value> {
    let series = |id: &str, rule: &str| {
        let mut e = timed(id, "2026-01-05T09:00:00+01:00", "2026-01-05T10:00:00+01:00");
        e["start"]["timeZone"] = json!("Europe/Prague");
        e["recurrence"] = json!([rule]);
        e
    };
    let mut met = timed(
        "met",
        "2026-11-17T10:00:00+01:00",
        "2026-11-17T11:00:00+01:00",
    );
    met["attendees"] = json!([
        {"email": "me@x.cz", "self": true, "responseStatus": "accepted"},
        {"email": "Anna@X.cz", "displayName": "Anna"},
        {"email": "anna@x.cz"},
        {"email": "room@resource.calendar.google.com", "resource": true},
        {"displayName": "No address"},
        "odd",
    ]);
    let mut away = timed(
        "away",
        "2026-11-19T00:00:00+01:00",
        "2026-11-20T00:00:00+01:00",
    );
    away["eventType"] = json!("outOfOffice");
    let mut birthday = all_day("birthday", "2026-11-18", "2026-11-19");
    birthday["recurrence"] = json!(["RRULE:FREQ=YEARLY;COUNT=3"]);
    let mut zoneless = series("zoneless", "RRULE:FREQ=WEEKLY;UNTIL=20260201T000000Z");
    zoneless["start"] = json!({"dateTime": "2026-01-05T09:00:00+01:00"});
    vec![
        met,
        away,
        birthday,
        zoneless,
        series("endless", "RRULE:FREQ=WEEKLY"),
        series("over", "RRULE:FREQ=WEEKLY;UNTIL=20260201T000000Z"),
        series("counted", "RRULE:FREQ=WEEKLY;COUNT=4"),
        series("unreadable", "RRULE:FREQ=NEVER"),
        json!({"id": "over_20260112T080000Z", "status": "cancelled", "recurringEventId": "over",
            "originalStartTime": {"dateTime": "2026-01-12T09:00:00+01:00"}}),
        json!({"id": "broken", "start": {"dateTime": "nonsense"}, "end": {"date": "2026-11-18"}}),
    ]
}

/// Every row of the tables an event is stored in, as text.
fn event_tables(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    for table in ["events", "event_json", "event_guests"] {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY cal, id, 3"))
            .unwrap();
        let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
        let mut rows = stmt.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let row: Vec<String> = names
                .iter()
                .enumerate()
                .map(|(i, n)| format!("{n}={:?}", r.get_ref(i).unwrap()))
                .collect();
            out.push(format!("{table}: {}", row.join(" ")));
        }
    }
    out
}

#[test]
fn version_7_stores_old_events_as_a_sync_would() {
    let (dir, conn) = old_database(6, true);
    // The same events as this version stores them, put back into the old
    // table with nothing version 7 adds.
    let synced = {
        let mut s = Store::open(&dir.join("synced.sqlite3")).unwrap();
        s.add_account(ACCOUNT).unwrap();
        let mut c = entry("c");
        c.time_zone = None;
        let cal = s.replace_calendar_list(ACCOUNT, &[c]).unwrap().keys[0];
        sync(&mut s, cal, page_of_every_kind(), "token");
        event_tables(&s.conn)
    };
    conn.execute_batch(&format!(
        "ATTACH '{}' AS new;
         INSERT INTO events (cal, id, status, etag, updated, ical_uid, summary, kind, start_utc,
             end_utc, start_zone, end_zone, start_date, end_date, recurrence, recurring_event_id,
             original_start_utc, original_start_date, parse_error, raw, sync_generation,
             self_response, organizer_self, guests_can_modify, guests, color_id, derived)
         SELECT cal, id, status, etag, updated, ical_uid, summary, kind, start_utc,
             end_utc, start_zone, end_zone, start_date, end_date, recurrence, recurring_event_id,
             original_start_utc, original_start_date, parse_error, raw, sync_generation,
             self_response, organizer_self, guests_can_modify, guests, color_id, derived
         FROM new.events JOIN new.event_json USING (cal, id);
         DETACH new;",
        dir.join("synced.sqlite3").display()
    ))
    .unwrap();
    drop(conn);

    let s = Store::open(&dir.join("calzero.sqlite3")).unwrap();
    assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
    let migrated = event_tables(&s.conn);
    assert_eq!(migrated, synced);
    assert_eq!(migrated.len(), 10 + 10 + 1, "events, their JSON, one guest");
    // The calendar goes on from its token, and nothing is left behind.
    let cal = s.calendars().unwrap()[0].key;
    assert_eq!(s.sync_token(cal).unwrap().as_deref(), Some("token"));
    let of = |what: &str| -> i64 {
        let sql = format!("SELECT count(*) FROM {what}");
        s.conn.query_row(&sql, [], |r| r.get(0)).unwrap()
    };
    assert_eq!(of("sqlite_schema WHERE name = 'events_v6'"), 0);
    assert_eq!(of("pragma_foreign_key_check"), 0);
    drop(s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_view_reads_only_the_series_that_reach_it() {
    let (mut s, cal) = store();
    sync(&mut s, cal, page_of_every_kind(), "t1");
    let after = |s: &Store, at: &str| -> Vec<String> {
        let masters = s.series_masters_after(ts(at)).unwrap();
        masters.into_iter().map(|m| m.id).collect()
    };
    let all = [
        "birthday",
        "counted",
        "endless",
        "over",
        "unreadable",
        "zoneless",
    ];
    assert_eq!(after(&s, "2026-01-05T00:00:00Z"), all);
    // The one that cannot be read stays, for the view to say so; the one in
    // its calendar's zone too, since that zone may change.
    assert_eq!(
        after(&s, "2026-03-01T00:00:00Z"),
        ["birthday", "endless", "unreadable", "zoneless"]
    );
    assert_eq!(
        after(&s, "2029-01-01T00:00:00Z"),
        ["endless", "unreadable", "zoneless"]
    );
    // A series taken further is read further.
    let mut longer = page_of_every_kind().swap_remove(5);
    assert_eq!(longer["id"], "over");
    longer["recurrence"] = json!(["RRULE:FREQ=WEEKLY;UNTIL=20270201T000000Z"]);
    sync(&mut s, cal, vec![longer], "t2");
    assert!(after(&s, "2026-12-01T00:00:00Z").contains(&"over".into()));
}

#[test]
fn an_events_json_and_guests_change_and_go_with_it() {
    let (mut s, cal) = store();
    sync(&mut s, cal, page_of_every_kind(), "t1");
    let guests = |s: &Store| -> Vec<String> {
        let met = s.people_met(10).unwrap();
        met.into_iter().map(|f| f.email).collect()
    };
    assert_eq!(guests(&s), ["anna@x.cz"]);
    let mut other = page_of_every_kind().swap_remove(0);
    other["attendees"] = json!([{"email": "bob@x.cz"}]);
    sync(&mut s, cal, vec![other.clone()], "t2");
    assert_eq!(guests(&s), ["bob@x.cz"]);
    assert!(!Error::UnknownCalendar(cal).is_unreadable_value());
    s.conn
        .execute("UPDATE event_json SET raw = '{' WHERE id = 'away'", [])
        .unwrap();
    assert!(s.raw_event(cal, "away").unwrap_err().is_unreadable_value());
    assert_eq!(s.raw_event(cal, "met").unwrap(), Some(other));

    let gone = json!({"id": "met", "status": "cancelled"});
    assert_eq!(sync(&mut s, cal, vec![gone], "t3").deleted, 1);
    assert!(guests(&s).is_empty());
    assert_eq!(s.raw_event(cal, "met").unwrap(), None);
    // A sweep and a forgotten account leave nothing either.
    let left = |s: &Store| -> (i64, i64) {
        let sql = "SELECT (SELECT count(*) FROM events), (SELECT count(*) FROM event_json)";
        s.conn
            .query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
    };
    let pass = s.begin_full_sync(cal).unwrap();
    s.apply(&pass, page_of_every_kind()).unwrap();
    s.finish_sync(pass, "t4").unwrap();
    assert_eq!(left(&s), (10, 10));
    let pass = s.begin_full_sync(cal).unwrap();
    s.apply(&pass, page_of_every_kind().split_off(8)).unwrap();
    assert_eq!(s.finish_sync(pass, "t5").unwrap(), 8);
    assert_eq!(left(&s), (2, 2));
    s.remove_account(ACCOUNT).unwrap();
    assert_eq!(left(&s), (0, 0));
}

#[test]
fn out_of_offices_ahead_are_read_by_their_kind() {
    let (mut s, cal) = store();
    let away = |id: &str, start: &str, end: &str| {
        let mut e = timed(id, start, end);
        e["eventType"] = json!("outOfOffice");
        e
    };
    sync(
        &mut s,
        cal,
        vec![
            away(
                "late",
                "2026-12-24T00:00:00+01:00",
                "2026-12-28T00:00:00+01:00",
            ),
            away(
                "on",
                "2026-11-16T00:00:00+01:00",
                "2026-11-20T00:00:00+01:00",
            ),
            away(
                "over",
                "2026-11-02T00:00:00+01:00",
                "2026-11-03T00:00:00+01:00",
            ),
            timed(
                "work",
                "2026-11-19T09:00:00+01:00",
                "2026-11-19T10:00:00+01:00",
            ),
        ],
        "t1",
    );
    let now = ts("2026-11-18T10:00:00Z");
    assert_eq!(ids(&s.away_after(cal, now).unwrap()), ["on", "late"]);
}

#[test]
fn an_unchanged_calendar_list_writes_nothing() {
    let (mut s, _) = store();
    let list = [entry(ACCOUNT), entry("team")];
    let first = s.replace_calendar_list(ACCOUNT, &list).unwrap();
    assert!(first.changed, "one was added");
    let writes = |s: &Store| -> i64 {
        s.conn
            .query_row("SELECT total_changes()", [], |r| r.get(0))
            .unwrap()
    };
    let before = writes(&s);
    let again = s.replace_calendar_list(ACCOUNT, &list).unwrap();
    assert_eq!((again.changed, &again.keys), (false, &first.keys));
    assert_eq!(writes(&s), before);
    // Another order, another field of the JSON, one gone: each a change.
    let turned = [entry("team"), entry(ACCOUNT)];
    let turned = s.replace_calendar_list(ACCOUNT, &turned).unwrap();
    assert!(turned.changed);
    assert_eq!(turned.keys, [first.keys[1], first.keys[0]]);
    let mut reminds = entry(ACCOUNT);
    reminds.raw["defaultReminders"] = json!([{"method": "popup", "minutes": 5}]);
    let list = [entry("team"), reminds];
    assert!(s.replace_calendar_list(ACCOUNT, &list).unwrap().changed);
    assert!(!s.replace_calendar_list(ACCOUNT, &list).unwrap().changed);
    assert!(
        s.replace_calendar_list(ACCOUNT, &list[..1])
            .unwrap()
            .changed
    );
}
