//! Headless tests of the calendar window: GPUI's test platform renders the
//! view without a display, keystrokes go through the real keymap, and the
//! data is an in-memory store. Nothing reaches Google, the keyring or the
//! desktop.

use chronos::calendar::CalendarEntry;
use chronos::store::{CalendarKey, Store};
use chronos::view::color::CALENDAR_PALETTE;
use chronos::view::prefs::Prefs;
use gpui::{Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use jiff::civil::date;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::calendar::CalendarView;
use super::data::Library;

const ME: &str = "me@example.com";

fn entry(id: &str) -> CalendarEntry {
    CalendarEntry::from_google(json!({
        "id": id, "summary": id, "accessRole": "owner", "selected": true,
        "primary": id == ME, "timeZone": "Europe/Prague",
    }))
    .expect("a calendar entry")
}

fn timed(id: &str, start: &str, end: &str) -> Value {
    json!({"id": id, "summary": id, "start": {"dateTime": start}, "end": {"dateTime": end}})
}

/// A store with two calendars of one account and a few events in the week
/// of Monday 2026-11-16.
fn store() -> (Store, Vec<CalendarKey>) {
    let mut s = Store::open_in_memory().expect("store");
    s.add_account(ME).expect("account");
    let keys = s
        .replace_calendar_list(ME, &[entry(ME), entry("team")])
        .expect("calendars");
    let mut declined = timed(
        "declined",
        "2026-11-17T09:00:00+01:00",
        "2026-11-17T10:00:00+01:00",
    );
    declined["attendees"] = json!([{"email": ME, "self": true, "responseStatus": "declined"}]);
    let pages = [
        vec![
            timed(
                "mine",
                "2026-11-16T09:00:00+01:00",
                "2026-11-16T10:00:00+01:00",
            ),
            declined,
        ],
        vec![timed(
            "team-standup",
            "2026-11-18T09:00:00+01:00",
            "2026-11-18T09:15:00+01:00",
        )],
    ];
    for (key, page) in keys.iter().zip(pages) {
        let pass = s.begin_sync(*key).expect("pass");
        s.apply(&pass, page).expect("page");
        s.finish_sync(pass, "token").expect("finish");
    }
    (s, keys)
}

struct Harness<'a> {
    view: Entity<CalendarView>,
    library: Library,
    keys: Vec<CalendarKey>,
    cx: &'a mut VisualTestContext,
}

/// The window at Wednesday 2026-11-18 11:00 Prague, focused on the grid.
fn open(cx: &mut TestAppContext) -> Harness<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.bind_keys(super::key_bindings());
    });
    let (store, keys) = store();
    let library = Library::from_store(store);
    let zone = TimeZone::get("Europe/Prague").expect("zone");
    let now: Timestamp = "2026-11-18T10:00:00Z".parse().expect("now");
    let lib = library.clone();
    let (view, cx) = cx.add_window_view(move |window, cx| {
        CalendarView::for_test(zone, now, lib, Prefs::default(), window, cx)
    });
    cx.update(|window, cx| {
        let focus = view.read(cx).grid_focus();
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    Harness {
        view,
        library,
        keys,
        cx,
    }
}

impl Harness<'_> {
    fn keys(&mut self, keystrokes: &str) {
        self.cx.simulate_keystrokes(keystrokes);
        self.cx.run_until_parked();
    }

    fn read<R>(&mut self, f: impl FnOnce(&CalendarView) -> R) -> R {
        self.cx.update(|_, cx| f(self.view.read(cx)))
    }

    fn ids(&mut self) -> Vec<String> {
        self.read(|v| {
            v.snapshot
                .occurrences
                .items
                .iter()
                .map(|o| o.id.clone())
                .collect()
        })
    }

    fn setting(&self, key: &str) -> Option<String> {
        self.library.with_store(|s| s.setting(key).ok().flatten())
    }
}

#[gpui::test]
fn the_week_opens_with_the_events_of_the_shown_calendars(cx: &mut TestAppContext) {
    let mut h = open(cx);
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 16));
    let ids = h.ids();
    assert!(ids.contains(&"mine".to_owned()) && ids.contains(&"team-standup".to_owned()));
    assert!(h.read(|v| v.snapshot.occurrences.items.iter().any(|o| o.declined)));
}

#[gpui::test]
fn views_switch_and_arrows_move(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("3");
    assert_eq!(h.read(|v| v.period.days().len()), 3);
    assert_eq!(
        h.read(|v| v.period.start()),
        date(2026, 11, 18),
        "from today"
    );
    h.keys("right");
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 19));
    h.keys("left left");
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 17));
    h.keys("w j");
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 23));
    h.keys("t");
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 16));
    // Up and down scroll the hours, not the days.
    h.keys("down up");
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 16));
}

#[gpui::test]
fn weekends_hide_and_the_choice_is_stored(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("ctrl-shift-e");
    assert_eq!(h.read(|v| v.period.days().len()), 5);
    assert_eq!(h.setting("view.hidden_days").as_deref(), Some("sat,sun"));
    h.keys("ctrl-shift-e");
    assert_eq!(h.read(|v| v.period.days().len()), 7);
}

#[gpui::test]
fn declined_events_hide_and_show(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("ctrl-shift-d");
    assert!(!h.ids().contains(&"declined".to_owned()));
    assert_eq!(h.setting("view.show_declined").as_deref(), Some("0"));
    h.keys("ctrl-shift-d");
    assert!(h.ids().contains(&"declined".to_owned()));
}

#[gpui::test]
fn go_to_date_reads_free_text(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys(".");
    assert!(h.read(|v| v.go_to.is_some()));
    h.cx.simulate_input("5 dec");
    h.keys("enter");
    assert!(h.read(|v| v.go_to.is_none()), "closed");
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 30));

    // Nonsense keeps the field open and says so; Escape closes it.
    h.keys(".");
    assert!(h.read(|v| v.go_to.is_some()), "opens again");
    h.cx.simulate_input("smarch");
    h.keys("enter");
    assert!(h.read(|v| v.go_to.is_some()), "stays open");
    assert!(
        h.cx.update(|_, cx| h.view.read(cx).go_to_error(cx)),
        "says so"
    );
    h.keys("escape");
    assert!(h.read(|v| v.go_to.is_none()));
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 30));
    // Back on the grid: single keys work again.
    h.keys("t");
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 16));
}

#[gpui::test]
fn the_calendar_list_works_from_the_keyboard(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let (mine, team) = (h.keys[0], h.keys[1]);
    h.keys("tab");
    assert_eq!(h.read(|v| v.selected_calendar), Some(mine));
    h.keys("j");
    assert_eq!(h.read(|v| v.selected_calendar), Some(team));

    // Hide the team calendar: its events go.
    h.keys("space");
    assert!(!h.ids().contains(&"team-standup".to_owned()));
    let shown = h.read(|v| {
        v.snapshot
            .rows
            .iter()
            .find(|r| r.key == team)
            .map(|r| r.shown)
    });
    assert_eq!(shown, Some(false));

    // A colour of its own, then Google's again.
    h.keys("c");
    let color = h.read(|v| {
        v.snapshot
            .rows
            .iter()
            .find(|r| r.key == team)
            .and_then(|r| r.color_override.clone())
    });
    assert_eq!(color.as_deref(), Some(CALENDAR_PALETTE[0]));
    h.keys("shift-c");
    let color = h.read(|v| {
        v.snapshot
            .rows
            .iter()
            .find(|r| r.key == team)
            .and_then(|r| r.color_override.clone())
    });
    assert_eq!(color, None);

    // The default for new events, and a new place in the list.
    h.keys("enter");
    assert!(h.read(|v| {
        v.snapshot
            .rows
            .iter()
            .any(|r| r.key == team && r.is_default)
    }));
    h.keys("alt-up");
    let order: Vec<CalendarKey> = h.read(|v| v.snapshot.rows.iter().map(|r| r.key).collect());
    assert_eq!(order, [team, mine]);

    // Escape returns to the grid, where single keys switch views again.
    h.keys("escape 3");
    assert_eq!(h.read(|v| v.period.days().len()), 3);
}

#[gpui::test]
fn the_sidebar_toggles_and_is_remembered(cx: &mut TestAppContext) {
    let mut h = open(cx);
    assert!(h.read(|v| v.prefs.sidebar));
    h.keys("`");
    assert!(!h.read(|v| v.prefs.sidebar));
    assert_eq!(h.setting("view.sidebar").as_deref(), Some("0"));
    h.keys("`");
    assert!(h.read(|v| v.prefs.sidebar));
    h.keys("ctrl-b");
    assert!(!h.read(|v| v.prefs.sidebar));
    h.keys(";");
    assert!(h.read(|v| v.prefs.sidebar));
}

#[gpui::test]
fn go_to_date_returns_to_the_list_it_was_opened_from(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("tab .");
    h.cx.simulate_input("fri");
    h.keys("enter");
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 16));
    // Still in the list: `j` selects the next calendar, not a view.
    let team = h.keys[1];
    h.keys("j");
    assert_eq!(h.read(|v| v.selected_calendar), Some(team));
}

#[gpui::test]
fn quick_changes_in_the_list_land_in_order(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let (mine, team) = (h.keys[0], h.keys[1]);
    h.keys("tab j");
    // Without waiting between the keys.
    h.cx.simulate_keystrokes("space space c c alt-up alt-down");
    h.cx.run_until_parked();
    let row = |h: &mut Harness, k| {
        h.read(|v| {
            v.snapshot
                .rows
                .iter()
                .find(|r| r.key == k)
                .map(|r| (r.shown, r.color_override.clone()))
        })
    };
    assert_eq!(
        row(&mut h, team),
        Some((true, Some(CALENDAR_PALETTE[1].to_owned())))
    );
    let order: Vec<CalendarKey> = h.read(|v| v.snapshot.rows.iter().map(|r| r.key).collect());
    assert_eq!(order, [mine, team]);
    let stored = h.library.with_store(|s| {
        s.calendars()
            .ok()
            .and_then(|c| c.into_iter().find(|c| c.key == team))
            .map(|c| (c.prefs.shown, c.prefs.color))
    });
    assert_eq!(
        stored,
        Some((Some(true), Some(CALENDAR_PALETTE[1].to_owned())))
    );
}
