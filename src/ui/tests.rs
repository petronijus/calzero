//! Headless tests of the calendar window: GPUI's test platform renders the
//! view without a display, keystrokes go through the real keymap, and the
//! data is an in-memory store. Nothing reaches Google, the keyring or the
//! desktop.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_channel::Receiver;
use chronos::account::SignedIn;
use chronos::auth::{ClientKind, OAuthClient};
use chronos::calendar::CalendarEntry;
use chronos::secrets::RefreshToken;
use chronos::store::{CalendarKey, Store};
use chronos::sync::poller::Update;
use chronos::sync::schedule::AccountState;
use chronos::view::accounts::{Message, Phase};
use chronos::view::color::CALENDAR_PALETTE;
use chronos::view::prefs::Prefs;
use gpui::{Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use jiff::civil::date;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::calendar::CalendarView;
use super::data::{AccountOps, BoxFuture, Command, Library, PendingSignIn};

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

/// Sign-ins and sign-outs without Google or the keyring: a sign-in
/// comes back at once as `NEW`, or with `wait_for_cancel` only ends when
/// it is cancelled; a sign-out works unless `revoke_fails`.
#[derive(Default)]
struct FakeAccounts {
    sign_ins: RefCell<Vec<(ClientKind, Option<String>)>>,
    sign_outs: RefCell<Vec<(String, bool)>>,
    revoke_fails: bool,
    wait_for_cancel: bool,
    cancelled: Arc<AtomicBool>,
}

const NEW: &str = "new@example.com";

impl AccountOps for FakeAccounts {
    fn start_sign_in(
        &self,
        kind: ClientKind,
        again: Option<String>,
        cancel: Receiver<()>,
    ) -> Result<PendingSignIn, String> {
        self.sign_ins.borrow_mut().push((kind, again));
        let wait = self.wait_for_cancel;
        let cancelled = Arc::clone(&self.cancelled);
        Ok(PendingSignIn {
            url: "https://accounts.example/consent".into(),
            finish: Box::pin(async move {
                if wait {
                    let _ = cancel.recv().await;
                    cancelled.store(true, Ordering::SeqCst);
                    return Err("cancelled".into());
                }
                Ok(SignedIn {
                    email: NEW.into(),
                    client: OAuthClient::new(kind, "id", "secret"),
                    refresh: RefreshToken::new("refresh"),
                    missing_scopes: Vec::new(),
                })
            }),
        })
    }

    fn sign_out(&self, account: String, revoke: bool) -> BoxFuture<Result<(), String>> {
        self.sign_outs.borrow_mut().push((account, revoke));
        let fails = self.revoke_fails;
        Box::pin(async move {
            if fails {
                Err("Google could not be reached".into())
            } else {
                Ok(())
            }
        })
    }
}

struct Harness<'a> {
    view: Entity<CalendarView>,
    library: Library,
    keys: Vec<CalendarKey>,
    /// What the view told the poller.
    commands: Receiver<Command>,
    accounts: Rc<FakeAccounts>,
    cx: &'a mut VisualTestContext,
}

/// The window at Wednesday 2026-11-18 11:00 Prague, focused on the grid.
fn open(cx: &mut TestAppContext) -> Harness<'_> {
    open_with(cx, FakeAccounts::default())
}

fn open_with(cx: &mut TestAppContext, fake: FakeAccounts) -> Harness<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.bind_keys(super::key_bindings());
    });
    let (store, keys) = store();
    let library = Library::from_store(store);
    let zone = TimeZone::get("Europe/Prague").expect("zone");
    let now: Timestamp = "2026-11-18T10:00:00Z".parse().expect("now");
    let lib = library.clone();
    let (command_tx, commands) = async_channel::unbounded();
    let accounts = Rc::new(fake);
    let ops: Rc<dyn AccountOps> = accounts.clone();
    let (view, cx) = cx.add_window_view(move |window, cx| {
        CalendarView::for_test(
            zone,
            now,
            lib,
            Prefs::default(),
            command_tx,
            ops,
            window,
            cx,
        )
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
        commands,
        accounts,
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

fn phase(h: &mut Harness) -> Option<Phase> {
    h.read(|v| v.accounts_dialog.as_ref().map(|d| d.phase().clone()))
}

fn message(h: &mut Harness) -> Option<Message> {
    h.read(|v| {
        v.accounts_dialog
            .as_ref()
            .and_then(|d| d.message().cloned())
    })
}

#[gpui::test]
fn the_accounts_dialog_opens_and_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("a");
    assert_eq!(phase(&mut h), Some(Phase::Browsing));
    // The grid's keys do not reach through it.
    h.keys("m");
    assert!(h.read(|v| v.period.kind().is_time_grid()));
    h.keys("escape");
    assert_eq!(phase(&mut h), None);
    h.keys("m");
    assert!(!h.read(|v| v.period.kind().is_time_grid()));
}

#[gpui::test]
fn an_account_is_added_from_the_dialog(cx: &mut TestAppContext) {
    let mut h = open(cx);
    // ME, then "Add: personal", "Add: Acme".
    h.keys("a down enter");
    assert_eq!(
        *h.accounts.sign_ins.borrow(),
        [(ClientKind::Personal, None)]
    );
    let Ok(Command::AddAccount { email, .. }) = h.commands.try_recv() else {
        panic!("the new account was not handed to the poller");
    };
    assert_eq!(email, NEW);
    assert_eq!(
        h.read(|v| v.status.account_order.clone()),
        [ME.to_owned(), NEW.to_owned()]
    );
    assert_eq!(
        message(&mut h),
        Some(Message::Done(format!("{NEW} signed in")))
    );
}

#[gpui::test]
fn an_account_that_must_sign_in_again_does_so_with_its_own_name(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.on_update(
                Update::Account {
                    account: ME.into(),
                    state: AccountState::NeedsSignIn,
                },
                cx,
            )
        })
    });
    h.keys("a enter");
    assert_eq!(
        *h.accounts.sign_ins.borrow(),
        [(ClientKind::Personal, Some(ME.to_owned()))]
    );
}

#[gpui::test]
fn sign_out_asks_then_hands_the_data_to_the_poller(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("a delete");
    assert_eq!(phase(&mut h), Some(Phase::ConfirmSignOut(ME.into())));
    h.keys("escape");
    assert!(h.accounts.sign_outs.borrow().is_empty(), "Esc keeps it");

    h.keys("delete enter");
    assert_eq!(
        *h.accounts.sign_outs.borrow(),
        [(ME.to_owned(), false)],
        "Enter removes it from this computer only"
    );
    let Ok(Command::ForgetAccount { email }) = h.commands.try_recv() else {
        panic!("the poller was not asked to forget the account");
    };
    assert_eq!(email, ME);
    assert_eq!(phase(&mut h), Some(Phase::SigningOut(ME.into())));

    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.on_update(
                Update::Forgotten {
                    account: ME.into(),
                    result: Ok(()),
                },
                cx,
            )
        })
    });
    h.cx.run_until_parked();
    assert_eq!(phase(&mut h), Some(Phase::Browsing));
    assert!(h.read(|v| v.status.account_order.is_empty()));
    assert_eq!(
        message(&mut h),
        Some(Message::Done(format!("{ME} signed out")))
    );
}

#[gpui::test]
fn a_sign_out_google_did_not_hear_changes_nothing(cx: &mut TestAppContext) {
    let mut h = open_with(
        cx,
        FakeAccounts {
            revoke_fails: true,
            ..FakeAccounts::default()
        },
    );
    h.keys("a delete enter");
    assert!(h.commands.try_recv().is_err(), "the data stays");
    assert_eq!(h.read(|v| v.status.account_order.clone()), [ME.to_owned()]);
    assert!(matches!(message(&mut h), Some(Message::Failed(_))));
    assert_eq!(phase(&mut h), Some(Phase::Browsing));
}

#[gpui::test]
fn r_also_revokes_the_access_at_google(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("a r");
    assert!(
        h.accounts.sign_outs.borrow().is_empty(),
        "only while asking"
    );
    h.keys("delete r");
    assert_eq!(*h.accounts.sign_outs.borrow(), [(ME.to_owned(), true)]);
}

#[gpui::test]
fn esc_stops_waiting_for_the_browser(cx: &mut TestAppContext) {
    let mut h = open_with(
        cx,
        FakeAccounts {
            wait_for_cancel: true,
            ..FakeAccounts::default()
        },
    );
    h.keys("a down enter");
    assert!(matches!(phase(&mut h), Some(Phase::SigningIn { .. })));
    assert!(h.read(|v| v.sign_in_url.is_some()));
    h.keys("escape");
    assert!(
        h.accounts.cancelled.load(Ordering::SeqCst),
        "the wait ended"
    );
    assert_eq!(phase(&mut h), Some(Phase::Browsing));
    assert_eq!(message(&mut h), None, "a cancel is not a failure");
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn accounts_wait_until_the_start_handed_them_to_the_poller(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.status.accounts_ready = false));
    h.keys("a down enter");
    assert!(h.accounts.sign_ins.borrow().is_empty());
    assert!(matches!(message(&mut h), Some(Message::Failed(_))));
}

#[gpui::test]
fn data_the_poller_could_not_delete_is_said_and_offered_again(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("a delete enter");
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.on_update(
                Update::Forgotten {
                    account: ME.into(),
                    result: Err(chronos::sync::Error::ForeignList { account: ME.into() }),
                },
                cx,
            )
        })
    });
    h.cx.run_until_parked();
    assert_eq!(h.read(|v| v.status.account_order.clone()), [ME.to_owned()]);
    assert_eq!(
        h.read(|v| v.status.accounts.get(ME).cloned()),
        Some(AccountState::NeedsSignIn)
    );
    let Some(Message::Failed(text)) = message(&mut h) else {
        panic!("expected a failure message");
    };
    assert!(
        text.contains("signed out") && text.contains("sign out again"),
        "{text}"
    );
}

fn zone_name(h: &mut Harness) -> Option<String> {
    h.read(|v| v.zone.iana_name().map(str::to_owned))
}

#[gpui::test]
fn travel_takes_the_views_to_another_zone_and_esc_brings_them_home(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("z");
    h.cx.simulate_input("tokyo");
    h.cx.run_until_parked();
    assert_eq!(
        h.read(|v| v.picker.as_ref().and_then(|p| p.matches.first().cloned())),
        Some("Asia/Tokyo".to_owned())
    );
    h.keys("enter");
    assert_eq!(zone_name(&mut h).as_deref(), Some("Asia/Tokyo"));
    assert!(h.read(|v| v.picker.is_none()));
    // Travel is not stored.
    assert_eq!(h.setting("view.time_zones"), None);
    h.keys("escape");
    assert_eq!(zone_name(&mut h).as_deref(), Some("Europe/Prague"));
}

#[gpui::test]
fn zones_are_added_made_primary_renamed_and_stored(cx: &mut TestAppContext) {
    let mut h = open(cx);
    // Rows: the system zone, "Add time zone…".
    h.keys("shift-z down enter");
    h.cx.simulate_input("new york");
    h.cx.run_until_parked();
    h.keys("enter");
    let names = |h: &mut Harness| -> Vec<String> {
        h.read(|v| v.zones.entries().iter().map(|e| e.name.clone()).collect())
    };
    assert_eq!(names(&mut h), ["America/New_York", "local"]);
    assert_eq!(
        zone_name(&mut h).as_deref(),
        Some("Europe/Prague"),
        "a new zone is secondary"
    );
    assert_eq!(h.read(|v| v.gutter_px()), 2.0 * super::style::GUTTER_PX);

    // New York is selected; make it primary.
    h.keys("enter");
    assert_eq!(names(&mut h), ["local", "America/New_York"]);
    assert_eq!(zone_name(&mut h).as_deref(), Some("America/New_York"));

    h.keys("r");
    h.cx.simulate_input("NYC");
    h.cx.run_until_parked();
    h.keys("enter");
    let stored = h.setting("view.time_zones").unwrap_or_default();
    assert!(
        stored.contains("America/New_York") && stored.contains("NYC"),
        "{stored}"
    );

    // The last zone cannot go.
    h.keys("delete");
    h.keys("delete");
    assert_eq!(names(&mut h).len(), 1);
    assert!(h.read(|v| v.zones_message.is_some()));
    h.keys("escape");
    assert!(h.read(|v| v.zones_dialog.is_none()));
}

#[gpui::test]
fn the_zone_search_is_picked_with_the_arrows(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("z");
    h.cx.simulate_input("america/");
    h.cx.run_until_parked();
    let second = h.read(|v| v.picker.as_ref().and_then(|p| p.matches.get(1).cloned()));
    h.keys("down");
    assert_eq!(h.read(|v| v.picker.as_ref().map(|p| p.chosen)), Some(1));
    h.keys("enter");
    assert_eq!(zone_name(&mut h), second);
    h.keys("z escape");
    assert!(h.read(|v| v.picker.is_none()));
}

/// Clicks the middle of the element with `selector`.
fn click(h: &mut Harness, selector: &'static str) {
    let bounds =
        h.cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not drawn"));
    h.cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    h.cx.run_until_parked();
}

#[gpui::test]
fn dialog_rows_are_selected_with_the_mouse(cx: &mut TestAppContext) {
    let mut h = open(cx);
    // "Add time zone…" opens the search at once; a match is taken by a
    // click.
    h.keys("shift-z");
    click(&mut h, "zone-row-1");
    assert!(h.read(|v| v.picker.is_some()));
    h.cx.simulate_input("tokyo");
    h.cx.run_until_parked();
    click(&mut h, "zone-match-0");
    assert_eq!(
        h.read(|v| v.zones.entries().first().map(|e| e.name.clone())),
        Some("Asia/Tokyo".to_owned())
    );
    click(&mut h, "zone-row-1");
    assert_eq!(
        h.read(|v| v.zones_dialog),
        Some(1),
        "a zone row only selects"
    );

    h.keys("escape a");
    // An account row selects; Enter on an account that works does nothing.
    click(&mut h, "account-row-0");
    h.keys("enter");
    assert!(h.accounts.sign_ins.borrow().is_empty());
    click(&mut h, "account-row-1");
    assert_eq!(
        *h.accounts.sign_ins.borrow(),
        [(ClientKind::Personal, None)],
        "an add row acts on a click"
    );
}

#[gpui::test]
fn single_keys_never_fire_while_a_text_field_has_the_keyboard(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let before = h.read(|v| v.period);
    // "m", "3", "w", "t", "a" and "z" are view, account and zone keys on
    // the grid; typed into a field they are text.
    h.keys(".");
    h.cx.simulate_input("m3wtaz");
    h.cx.run_until_parked();
    assert_eq!(h.read(|v| v.period), before);
    assert!(h.read(|v| v.accounts_dialog.is_none() && v.picker.is_none()));
    let typed = h.cx.update(|_, cx| {
        h.view
            .read(cx)
            .go_to
            .as_ref()
            .map(|g| g.read(cx).value().to_string())
    });
    assert_eq!(typed.as_deref(), Some("m3wtaz"));
}

fn next_insert(h: &mut Harness) -> chronos::sync::poller::Insert {
    loop {
        match h.commands.try_recv() {
            Ok(Command::Insert(insert)) => return insert,
            Ok(_) => continue,
            Err(_) => panic!("no insert was sent"),
        }
    }
}

#[gpui::test]
fn c_names_a_new_event_and_sends_it_without_telling_anyone(cx: &mut TestAppContext) {
    let mut h = open(cx);
    // 11:00 in Prague: the next quarter hour at least five minutes ahead.
    h.keys("c");
    assert!(h.read(|v| v.draft.is_some()));
    h.cx.simulate_input("Lunch m");
    h.cx.run_until_parked();
    assert!(h.read(|v| v.period.kind().is_time_grid()), "m is text here");
    h.keys("enter");
    let insert = next_insert(&mut h);
    assert_eq!(insert.account, ME);
    assert_eq!(insert.calendar, h.keys[0], "the primary calendar");
    assert_eq!(insert.send, chronos::google::write::SendUpdates::None);
    assert_eq!(insert.body["summary"], "Lunch m");
    assert_eq!(
        insert.body["start"],
        serde_json::json!({"dateTime": "2026-11-18T11:15:00", "timeZone": "Europe/Prague"})
    );
    assert!(chronos::google::write::is_valid_event_id(&insert.event_id));
    assert!(h.read(|v| v.draft.is_none()));
    assert_eq!(
        h.read(|v| v.pending.len()),
        1,
        "drawn faded until Google answers"
    );

    let request = insert.request;
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.on_update(
                Update::Written {
                    request,
                    result: Ok(()),
                },
                cx,
            )
        })
    });
    h.cx.run_until_parked();
    assert!(h.read(|v| v.pending.is_empty()));
}

#[gpui::test]
fn esc_drops_a_draft_and_a_refused_one_says_why(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("c");
    h.cx.simulate_input("never");
    h.keys("escape");
    assert!(h.read(|v| v.draft.is_none()));
    assert!(h.commands.try_recv().is_err(), "nothing was sent");

    h.keys("c");
    h.cx.simulate_input("Standup");
    h.keys("enter");
    let request = next_insert(&mut h).request;
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.on_update(
                Update::Written {
                    request,
                    result: Err(chronos::sync::Error::NotPolled { account: ME.into() }),
                },
                cx,
            )
        })
    });
    h.cx.run_until_parked();
    assert!(h.read(|v| v.pending.is_empty()), "the faded event goes");
    let error = h.read(|v| v.status.write_errors.get("event").cloned());
    assert!(
        error
            .as_deref()
            .is_some_and(|e| e.contains("“Standup” was not created")),
        "{error:?}"
    );
}

/// A point `down` px below the top of the visible hours, in `day`'s column.
fn grid_point(h: &mut Harness, day: &str, down: f32) -> (gpui::Point<gpui::Pixels>, f32) {
    let body = h.cx.debug_bounds("time-grid").expect("the time grid");
    let column =
        h.cx.debug_bounds(Box::leak(format!("day-{day}").into_boxed_str()))
            .expect("the day column");
    let y = body.origin.y + gpui::px(down);
    let point = gpui::point(column.origin.x + gpui::px(20.0), y);
    (point, f32::from(y - column.origin.y))
}

fn draft_times(h: &mut Harness) -> Option<(String, String)> {
    h.read(|v| {
        v.draft.as_ref().map(|d| match &d.time {
            chronos::view::create::DraftTime::Timed { start, end } => (
                start.strftime("%F %H:%M").to_string(),
                end.strftime("%F %H:%M").to_string(),
            ),
            chronos::view::create::DraftTime::AllDay { start, end } => {
                (start.to_string(), end.to_string())
            }
        })
    })
}

#[gpui::test]
fn a_click_on_the_grid_starts_half_an_hour_there(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let (point, y) = grid_point(&mut h, "2026-11-19", 60.0);
    let hour_px = h.read(|v| v.last_hour_px);
    let minute = chronos::view::create::minute_at(y, hour_px);
    h.cx.simulate_click(point, gpui::Modifiers::none());
    h.cx.run_until_parked();
    let at = |m: i64| format!("2026-11-19 {:02}:{:02}", m / 60, m % 60);
    assert_eq!(draft_times(&mut h), Some((at(minute), at(minute + 30))));
    h.keys("escape");
    assert!(h.commands.try_recv().is_err());

    // A click on an event is the event's: no new one.
    let (on_event, _) = grid_point(&mut h, "2026-11-16", 0.0);
    let block = h.read(|v| v.last_hour_px) * 9.5;
    let column = h.cx.debug_bounds("day-2026-11-16").unwrap();
    let point = gpui::point(on_event.x, column.origin.y + gpui::px(block));
    let body = h.cx.debug_bounds("time-grid").unwrap();
    assert!(
        body.contains(&point),
        "09:30 is on screen, so the click lands"
    );
    h.cx.simulate_click(point, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(draft_times(&mut h), None, "09:00-10:00 \"mine\" is there");
}

#[gpui::test]
fn a_drag_across_days_spans_them(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let (from, y1) = grid_point(&mut h, "2026-11-19", 40.0);
    let (to, y2) = grid_point(&mut h, "2026-11-20", 200.0);
    let hour_px = h.read(|v| v.last_hour_px);
    h.cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(
        h.read(|v| v.create_drag.is_some()),
        "a ghost follows the mouse"
    );
    h.cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.run_until_parked();
    let (m1, m2) = (
        chronos::view::create::minute_at(y1, hour_px),
        chronos::view::create::minute_at(y2, hour_px) + 15,
    );
    assert_eq!(
        draft_times(&mut h),
        Some((
            format!("2026-11-19 {:02}:{:02}", m1 / 60, m1 % 60),
            format!("2026-11-20 {:02}:{:02}", m2 / 60, m2 % 60)
        ))
    );
}

#[gpui::test]
fn a_click_in_the_all_day_lane_starts_an_all_day_event(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let lane = h.cx.debug_bounds("lane-2026-11-19").expect("the lane cell");
    // Low in the cell, below any bar.
    let point = gpui::point(
        lane.center().x,
        lane.origin.y + lane.size.height - gpui::px(2.0),
    );
    h.cx.simulate_click(point, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-19".to_owned(), "2026-11-20".to_owned()))
    );
}

#[gpui::test]
fn the_drafts_time_changes_from_its_title_field(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("c");
    // 11:15-11:45 on Wednesday.
    h.keys("alt-down alt-down ctrl-down alt-pagedown");
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-19 11:45".to_owned(), "2026-11-19 12:30".to_owned()))
    );
    h.keys("alt-a");
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-19".to_owned(), "2026-11-20".to_owned()))
    );
    h.keys("ctrl-down ctrl-pagedown alt-up");
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-18".to_owned(), "2026-11-21".to_owned())),
        "all day, the same keys move and stretch by days"
    );
    h.keys("enter");
    let insert = next_insert(&mut h);
    assert_eq!(
        insert.body["start"],
        serde_json::json!({"date": "2026-11-18"})
    );
    assert_eq!(
        insert.body["end"],
        serde_json::json!({"date": "2026-11-21"})
    );
}

#[gpui::test]
fn the_more_chip_and_a_release_elsewhere_never_make_events(cx: &mut TestAppContext) {
    let mut h = open(cx);
    // A drag that ends over an event still ends: a draft for its range.
    let (from, _) = grid_point(&mut h, "2026-11-19", 40.0);
    let column = h.cx.debug_bounds("day-2026-11-16").unwrap();
    let over_event = gpui::point(
        column.origin.x + gpui::px(10.0),
        column.origin.y + gpui::px(h.read(|v| v.last_hour_px) * 9.5),
    );
    h.cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.simulate_mouse_up(over_event, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(h.read(|v| v.create_drag.is_none()), "the drag ended");
    assert!(h.read(|v| v.draft.is_some()));
    h.keys("escape");

    // A press, then the button let go outside the window: the next move
    // drops the drag, and a later mouse-up opens nothing.
    h.cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.simulate_mouse_move(from, None, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(h.read(|v| v.create_drag.is_none()));
    h.cx.simulate_mouse_up(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(h.read(|v| v.draft.is_none()));
}

#[gpui::test]
fn a_double_click_never_presses_the_panels_button(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("c");
    let create = h.cx.debug_bounds("draft-save").expect("the Create button");
    // The second click of a double-click.
    h.cx.simulate_event(gpui::MouseDownEvent {
        position: create.center(),
        modifiers: gpui::Modifiers::none(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    h.cx.simulate_event(gpui::MouseUpEvent {
        position: create.center(),
        modifiers: gpui::Modifiers::none(),
        button: gpui::MouseButton::Left,
        click_count: 2,
    });
    h.cx.run_until_parked();
    assert!(h.read(|v| v.draft.is_some()));
    assert!(h.commands.try_recv().is_err(), "nothing was sent");
    // A single click does.
    click(&mut h, "draft-save");
    next_insert(&mut h);
}

#[gpui::test]
fn writes_on_their_way_are_reported_when_the_sync_stops(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("c");
    h.cx.simulate_input("Review");
    h.keys("enter");
    next_insert(&mut h);
    h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.writes_orphaned(cx)));
    assert!(h.read(|v| v.pending.is_empty()));
    let error = h.read(|v| v.status.write_errors.get("event").cloned());
    assert!(
        error
            .as_deref()
            .is_some_and(|e| e.contains("“Review” may have been created")),
        "{error:?}"
    );
}
