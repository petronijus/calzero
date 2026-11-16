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

/// An event its calendar organises, at version `"v1"`.
fn timed(id: &str, start: &str, end: &str) -> Value {
    json!({"id": id, "summary": id, "etag": "\"v1\"", "organizer": {"self": true},
        "start": {"dateTime": start}, "end": {"dateTime": end}})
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

    /// Stores `event` as if a write's answer landed, outside any pass.
    fn store_put(&self, calendar: CalendarKey, event: Value) {
        self.library
            .with_store_mut(|s| s.put_written(calendar, event).expect("put"));
    }

    /// Reads the store again, as after a sync.
    fn reload(&mut self) {
        self.cx
            .update(|_, cx| self.view.update(cx, |v, cx| v.reload(cx)));
        self.cx.run_until_parked();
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

/// The body of an insert.
fn body(w: &chronos::sync::poller::Write) -> &Value {
    match &w.op {
        chronos::sync::poller::WriteOp::Insert { body } => body,
        other => panic!("not an insert: {other:?}"),
    }
}

fn next_insert(h: &mut Harness) -> chronos::sync::poller::Write {
    loop {
        match h.commands.try_recv() {
            Ok(Command::Write(w))
                if matches!(w.op, chronos::sync::poller::WriteOp::Insert { .. }) =>
            {
                return *w;
            }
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
    assert_eq!(body(&insert)["summary"], "Lunch m");
    assert_eq!(
        body(&insert)["start"],
        serde_json::json!({"dateTime": "2026-11-18T11:15:00", "timeZone": "Europe/Prague"})
    );
    assert!(chronos::google::write::is_valid_event_id(&insert.event_id));
    assert!(h.read(|v| v.draft.is_none()));
    assert_eq!(h.read(|v| v.pending.len()), 1);
    // Drawn at once as Google will have it, laid out with the rest.
    let shown = h.read(|v| {
        v.shown_items()
            .iter()
            .find(|o| o.id == insert.event_id)
            .map(|o| (o.summary.clone(), o.cal))
    });
    assert_eq!(shown, Some((Some("Lunch m".into()), h.keys[0])));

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
    assert!(h.read(|v| v.pending.is_empty()), "the shown event goes");
    assert!(
        h.read(|v| v
            .shown_items()
            .iter()
            .all(|o| o.summary.as_deref() != Some("Standup"))),
        "and is drawn no more"
    );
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
    use chronos::view::create::{Snap, drag_range, exact_minute_at};
    let expected = drag_range(
        (date(2026, 11, 19), exact_minute_at(y1, hour_px)),
        (date(2026, 11, 20), exact_minute_at(y2, hour_px)),
        Snap::Quarter,
        &jiff::tz::TimeZone::get("Europe/Prague").unwrap(),
    )
    .unwrap();
    let chronos::view::create::DraftTime::Timed { start, end } = expected else {
        panic!("timed")
    };
    assert_eq!(
        draft_times(&mut h),
        Some((
            start.strftime("%F %H:%M").to_string(),
            end.strftime("%F %H:%M").to_string()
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
        body(&insert)["start"],
        serde_json::json!({"date": "2026-11-18"})
    );
    assert_eq!(
        body(&insert)["end"],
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

#[gpui::test]
fn a_drag_snaps_by_its_modifiers_and_a_twitch_is_still_a_click(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let hour_px = h.read(|v| v.last_hour_px);
    // 3 px of movement: a click, half an hour from the slot.
    let (from, y) = grid_point(&mut h, "2026-11-19", 100.0);
    let twitch = gpui::point(from.x, from.y + gpui::px(3.0));
    h.cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.simulate_mouse_move(twitch, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.simulate_mouse_up(twitch, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.run_until_parked();
    let slot = chronos::view::create::minute_at(y, hour_px);
    let at = |m: i64| format!("2026-11-19 {:02}:{:02}", m / 60, m % 60);
    assert_eq!(draft_times(&mut h), Some((at(slot), at(slot + 30))));
    h.keys("escape");

    // Alt: whole hours, from the pressed hour.
    let (to, y2) = grid_point(&mut h, "2026-11-19", 100.0 + 1.6 * hour_px);
    let alt = gpui::Modifiers {
        alt: true,
        ..gpui::Modifiers::none()
    };
    h.cx.simulate_mouse_down(from, gpui::MouseButton::Left, alt);
    h.cx.simulate_mouse_move(to, gpui::MouseButton::Left, alt);
    h.cx.run_until_parked();
    let ghost = h.cx.update(|_, cx| {
        h.view
            .read(cx)
            .ghosts_on(date(2026, 11, 19), cx)
            .first()
            .map(|g| g.when.clone())
    });
    h.cx.simulate_mouse_up(to, gpui::MouseButton::Left, alt);
    h.cx.run_until_parked();
    let (start, end) = draft_times(&mut h).expect("a draft");
    let (exact1, exact2) = (
        chronos::view::create::exact_minute_at(y, hour_px),
        chronos::view::create::exact_minute_at(y2, hour_px),
    );
    let first = (exact1 as i64) / 60 * 60;
    let last = ((exact2 / 60.0).round() as i64 * 60).max(first + 60);
    assert_eq!((start.clone(), end.clone()), (at(first), at(last)));
    assert_eq!(
        ghost.as_deref(),
        Some(format!("{}–{}", &start[11..], &end[11..]).as_str()),
        "the ghost said where it ends while it moved"
    );
}

#[gpui::test]
fn a_sent_event_takes_its_own_clicks_and_never_shows_twice(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let (point, _) = grid_point(&mut h, "2026-11-19", 60.0);
    h.cx.simulate_click(point, gpui::Modifiers::none());
    h.cx.simulate_input("Sent");
    h.keys("enter");
    let insert = next_insert(&mut h);
    // A click where it is drawn is the event's, not a new one.
    let at = gpui::point(point.x, point.y + gpui::px(4.0));
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(h.read(|v| v.draft.is_none()));

    // The store has it before the answer arrives: drawn once.
    h.store_put(insert.calendar, {
        let mut e = body(&insert).clone();
        e["id"] = json!(insert.event_id);
        e["status"] = json!("confirmed");
        e
    });
    h.reload();
    let count = h.read(|v| {
        v.shown_items()
            .iter()
            .filter(|o| o.id == insert.event_id)
            .count()
    });
    assert_eq!(count, 1);
}

/// A point at `hours` (09:30 = 9.5) in `day`'s column.
fn at_hour(h: &mut Harness, day: &str, hours: f32) -> gpui::Point<gpui::Pixels> {
    let column =
        h.cx.debug_bounds(Box::leak(format!("day-{day}").into_boxed_str()))
            .expect("the day column");
    let hour_px = h.read(|v| v.last_hour_px);
    gpui::point(
        column.origin.x + gpui::px(20.0),
        column.origin.y + gpui::px(hours * hour_px),
    )
}

fn selected(h: &mut Harness) -> Vec<String> {
    h.read(|v| v.selection.keys().iter().map(|k| k.id.clone()).collect())
}

#[gpui::test]
fn clicks_and_keys_select_events(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    let standup = at_hour(&mut h, "2026-11-18", 9.1);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(selected(&mut h), ["mine"]);
    assert!(
        h.read(|v| v.draft.is_none()),
        "a click on an event makes none"
    );
    h.cx.simulate_click(standup, gpui::Modifiers::shift());
    h.cx.run_until_parked();
    assert_eq!(selected(&mut h), ["mine", "team-standup"]);
    h.cx.simulate_click(mine, gpui::Modifiers::control());
    h.cx.run_until_parked();
    assert_eq!(selected(&mut h), ["team-standup"]);

    // B and N step in time order from the last selected.
    h.keys("b");
    assert_eq!(selected(&mut h), ["declined"]);
    h.keys("shift-n");
    assert_eq!(selected(&mut h), ["mine"]);
    h.keys("n n");
    assert_eq!(selected(&mut h), ["team-standup"]);
    h.keys("escape");
    assert!(selected(&mut h).is_empty());
    // With nothing selected, N starts from now (Wednesday 11:00).
    h.keys("b");
    assert_eq!(selected(&mut h), ["team-standup"]);

    h.keys("ctrl-a");
    assert_eq!(selected(&mut h), ["mine", "declined", "team-standup"]);
    // A click on empty grid lets go, and starts a new event as usual.
    let empty = at_hour(&mut h, "2026-11-20", 14.0);
    h.cx.simulate_click(empty, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(selected(&mut h).is_empty());
    assert!(h.read(|v| v.draft.is_some()));
}

#[gpui::test]
fn x_toggles_the_event_under_the_mouse_and_shift_drag_draws_a_box(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_mouse_move(mine, None, gpui::Modifiers::none());
    h.keys("x");
    assert_eq!(selected(&mut h), ["mine"]);
    h.keys("x");
    assert!(selected(&mut h).is_empty());
    // Off the event, X does nothing.
    let empty = at_hour(&mut h, "2026-11-16", 13.0);
    h.cx.simulate_mouse_move(empty, None, gpui::Modifiers::none());
    h.keys("x");
    assert!(selected(&mut h).is_empty());

    // Shift-drag from Monday 10:30 up to Tuesday 09:30, ending over an
    // event: a box, no new event.
    let from = at_hour(&mut h, "2026-11-16", 10.5);
    let to = at_hour(&mut h, "2026-11-17", 9.5);
    h.cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::shift());
    h.cx.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::shift());
    h.cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::shift());
    h.cx.run_until_parked();
    assert_eq!(selected(&mut h), ["mine", "declined"]);
    assert!(h.read(|v| v.draft.is_none() && v.box_drag.is_none()));
}

/// The next write the view sent.
fn next_write(h: &mut Harness) -> chronos::sync::poller::Write {
    match h.commands.try_recv() {
        Ok(Command::Write(w)) => *w,
        Ok(_) => panic!("another command than a write was sent"),
        Err(_) => panic!("no write was sent"),
    }
}

/// Answers write `request` as Google would have.
fn answer(h: &mut Harness, request: u64, result: Result<(), chronos::sync::Error>) {
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.on_update(Update::Written { request, result }, cx)
        })
    });
    h.cx.run_until_parked();
}

fn time_of(h: &mut Harness, id: &str) -> Option<(String, String)> {
    h.read(|v| {
        v.shown_items()
            .iter()
            .find(|o| o.id == id)
            .map(|o| match &o.time {
                chronos::event::EventTime::Timed { start, end, .. } => (
                    start
                        .to_zoned(TimeZone::get("Europe/Prague").unwrap())
                        .strftime("%F %H:%M")
                        .to_string(),
                    end.to_zoned(TimeZone::get("Europe/Prague").unwrap())
                        .strftime("%H:%M")
                        .to_string(),
                ),
                chronos::event::EventTime::AllDay { start, end } => {
                    (start.to_string(), end.to_string())
                }
            })
    })
}

#[gpui::test]
fn alt_arrows_move_the_selection_and_ctrl_z_moves_it_back(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("alt-down alt-down");
    // Shown at once, 30 minutes later; each step went to Google on the
    // version the user saw (the poller follows its own versions).
    assert_eq!(
        time_of(&mut h, "mine"),
        Some(("2026-11-16 09:30".into(), "10:30".into()))
    );
    let first = next_write(&mut h);
    let second = next_write(&mut h);
    let chronos::sync::poller::WriteOp::Patch { etag, changes } = &second.op else {
        panic!("a patch: {:?}", second.op)
    };
    assert_eq!(etag.as_deref(), Some("\"v1\""));
    assert_eq!(
        changes["start"],
        json!({"dateTime": "2026-11-16T09:30:00+01:00", "timeZone": "Europe/Prague", "date": null})
    );
    assert_eq!(second.send, chronos::google::write::SendUpdates::None);
    answer(&mut h, first.request, Ok(()));
    answer(&mut h, second.request, Ok(()));

    h.keys("ctrl-z");
    let back = next_write(&mut h);
    let chronos::sync::poller::WriteOp::Patch { changes, .. } = &back.op else {
        panic!("a patch")
    };
    assert_eq!(
        changes["start"]["dateTime"], "2026-11-16T09:15:00+01:00",
        "one step back"
    );
    assert_eq!(
        time_of(&mut h, "mine"),
        Some(("2026-11-16 09:15".into(), "10:15".into()))
    );

    // A conflict takes the change off and says so.
    h.keys("shift-alt-down");
    let longer = next_write(&mut h);
    assert_eq!(time_of(&mut h, "mine").unwrap().1, "10:30");
    answer(
        &mut h,
        longer.request,
        Err(chronos::sync::Error::Api(
            chronos::google::ApiError::Conflict,
        )),
    );
    let error = h
        .read(|v| v.status.write_errors.get("event").cloned())
        .unwrap();
    assert!(error.contains("“mine” was changed elsewhere"), "{error}");
    assert_ne!(time_of(&mut h, "mine").unwrap().1, "10:30");
}

#[gpui::test]
fn delete_waits_for_ctrl_z_then_goes(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("delete");
    assert_eq!(time_of(&mut h, "mine"), None, "gone from view at once");
    assert!(h.commands.try_recv().is_err(), "nothing sent yet");
    let notice = h.read(|v| v.status.notice.clone()).unwrap();
    assert!(
        notice.contains("Deleted “mine”") && notice.contains("Ctrl+Z"),
        "{notice}"
    );
    h.keys("ctrl-z");
    assert!(time_of(&mut h, "mine").is_some(), "back");
    assert_eq!(selected(&mut h), ["mine"]);

    h.keys("backspace");
    h.cx.executor()
        .advance_clock(super::edit::UNDO_WINDOW + std::time::Duration::from_millis(10));
    h.cx.run_until_parked();
    let w = next_write(&mut h);
    let chronos::sync::poller::WriteOp::Delete { etag, gone } = &w.op else {
        panic!("a delete: {:?}", w.op)
    };
    assert_eq!(
        (w.event_id.as_str(), etag.as_deref()),
        ("mine", Some("\"v1\""))
    );
    assert_eq!(gone, &json!({"id": "mine", "status": "cancelled"}));
    assert_eq!(time_of(&mut h, "mine"), None);
}

#[gpui::test]
fn an_event_with_guests_asks_before_it_changes(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mut meeting = timed(
        "meeting",
        "2026-11-19T13:00:00+01:00",
        "2026-11-19T14:00:00+01:00",
    );
    meeting["attendees"] = json!([{"email": ME, "self": true}, {"email": "guest@example.com"}]);
    let cal = h.keys[0];
    h.library
        .with_store_mut(|s| s.put_written(cal, meeting).expect("put"));
    h.reload();
    let at = at_hour(&mut h, "2026-11-19", 13.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("alt-down");
    assert!(h.read(|v| v.ask.is_some()), "asked first");
    assert!(h.commands.try_recv().is_err());
    h.keys("escape");
    assert!(h.read(|v| v.ask.is_none()));
    assert!(h.commands.try_recv().is_err(), "dropped, nothing sent");
    assert_eq!(time_of(&mut h, "meeting").unwrap().0, "2026-11-19 13:00");

    h.keys("alt-down s enter");
    let w = next_write(&mut h);
    assert_eq!(
        w.send,
        chronos::google::write::SendUpdates::All,
        "the guests are told"
    );
    assert_eq!(time_of(&mut h, "meeting").unwrap().0, "2026-11-19 13:15");
    // Ctrl changes at once and tells nobody.
    h.keys("ctrl-delete");
    h.cx.executor()
        .advance_clock(super::edit::UNDO_WINDOW + std::time::Duration::from_millis(10));
    h.cx.run_until_parked();
    let w = next_write(&mut h);
    assert!(matches!(
        w.op,
        chronos::sync::poller::WriteOp::Delete { .. }
    ));
    assert_eq!(w.send, chronos::google::write::SendUpdates::None);
}

#[gpui::test]
fn a_guest_cannot_change_an_event(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mut theirs = timed(
        "theirs",
        "2026-11-19T15:00:00+01:00",
        "2026-11-19T16:00:00+01:00",
    );
    theirs["organizer"] = json!({"email": "boss@example.com"});
    let cal = h.keys[0];
    h.library
        .with_store_mut(|s| s.put_written(cal, theirs).expect("put"));
    h.reload();
    let at = at_hour(&mut h, "2026-11-19", 15.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("alt-down delete");
    assert!(h.commands.try_recv().is_err());
    let error = h
        .read(|v| v.status.write_errors.get("event").cloned())
        .unwrap();
    assert!(
        error.contains("only the organiser can change it"),
        "{error}"
    );
}

#[gpui::test]
fn a_series_changes_this_all_or_the_following_events(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mut weekly = timed(
        "weekly",
        "2026-11-02T16:00:00+01:00",
        "2026-11-02T17:00:00+01:00",
    );
    weekly["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=6"]);
    weekly["start"]["timeZone"] = json!("Europe/Prague");
    weekly["end"]["timeZone"] = json!("Europe/Prague");
    let cal = h.keys[0];
    h.library
        .with_store_mut(|s| s.put_written(cal, weekly).expect("put"));
    h.reload();
    // An instance changed on its own (its title).
    let mut changed = timed(
        "weekly_20261123T150000Z",
        "2026-11-23T16:00:00+01:00",
        "2026-11-23T17:00:00+01:00",
    );
    changed["summary"] = json!("weekly, changed");
    changed["recurringEventId"] = json!("weekly");
    changed["originalStartTime"] = json!({"dateTime": "2026-11-23T16:00:00+01:00"});
    changed.as_object_mut().unwrap().remove("organizer");
    changed.as_object_mut().unwrap().remove("etag");
    h.library
        .with_store_mut(|s| s.put_written(cal, changed).expect("put"));
    h.reload();
    let instance = "weekly_20261116T150000Z";
    assert!(
        time_of(&mut h, instance).is_some(),
        "Monday's instance is shown"
    );
    let at = at_hour(&mut h, "2026-11-16", 16.5);

    // All events: the master moves by as much.
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("alt-down");
    assert!(h.read(|v| v.ask.as_ref().is_some_and(|a| a.recurring)));
    h.keys("a enter");
    let w = next_write(&mut h);
    let chronos::sync::poller::WriteOp::Series {
        master_id,
        master_etag,
        master_changes,
        rest,
        carry,
        ..
    } = &w.op
    else {
        panic!("a series write: {:?}", w.op)
    };
    assert_eq!(master_id, "weekly");
    assert_eq!(
        master_etag.as_deref(),
        Some("\"v1\""),
        "the master's stored version"
    );
    assert_eq!(
        master_changes["start"]["dateTime"],
        "2026-11-02T16:15:00+01:00"
    );
    assert!(rest.is_none());
    // The instance changed on its own is made again at its new slot.
    assert_eq!(
        carry,
        &vec![(
            "weekly_20261123T151500Z".to_owned(),
            json!({"summary": "weekly, changed"})
        )]
    );
    answer(&mut h, w.request, Ok(()));
    h.keys("escape");

    // This and following: the master ends before Monday, a new series
    // goes on from Monday's new time with the rest.
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("alt-down f enter");
    let split = next_write(&mut h);
    let chronos::sync::poller::WriteOp::Series {
        master_id,
        master_changes,
        restore,
        rest: Some(body),
        carry,
        ..
    } = &split.op
    else {
        panic!("one split write: {:?}", split.op)
    };
    assert_eq!(
        carry,
        &vec![(
            format!("{}_20261123T151500Z", split.event_id),
            json!({"summary": "weekly, changed"})
        )],
        "made again in the rest"
    );
    assert_eq!(master_id, "weekly");
    assert_eq!(
        master_changes,
        &json!({"recurrence": ["RRULE:FREQ=WEEKLY;UNTIL=20261116T145959Z"]})
    );
    assert_eq!(
        restore,
        &json!({"recurrence": ["RRULE:FREQ=WEEKLY;COUNT=6"]})
    );
    // It ends where COUNT=6 ended, moved as far as the instances.
    assert_eq!(
        body["recurrence"],
        json!(["RRULE:FREQ=WEEKLY;UNTIL=20261207T151500Z"])
    );
    assert_eq!(body["start"]["dateTime"], "2026-11-16T16:15:00+01:00");
    assert_eq!(split.send, chronos::google::write::SendUpdates::None);
    assert!(h.commands.try_recv().is_err(), "nothing else");
    // Ctrl+Z joins it again.
    answer(&mut h, split.request, Ok(()));
    h.keys("ctrl-z");
    assert!(matches!(
        next_write(&mut h).op,
        chronos::sync::poller::WriteOp::Join { .. }
    ));
}

fn drag(
    h: &mut Harness,
    from: gpui::Point<gpui::Pixels>,
    to: gpui::Point<gpui::Pixels>,
    m: gpui::Modifiers,
) {
    h.cx.simulate_mouse_down(from, gpui::MouseButton::Left, m);
    let mid = gpui::point(from.x, (from.y + to.y) / 2.0);
    h.cx.simulate_mouse_move(mid, gpui::MouseButton::Left, m);
    h.cx.simulate_mouse_move(to, gpui::MouseButton::Left, m);
    h.cx.run_until_parked();
}

fn patch_start(w: &chronos::sync::poller::Write) -> (String, String) {
    let chronos::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch: {:?}", w.op)
    };
    (
        changes["start"]["dateTime"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        changes["end"]["dateTime"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

#[gpui::test]
fn events_are_dragged_to_move_and_by_their_edges_to_resize(cx: &mut TestAppContext) {
    let mut h = open(cx);
    // The body: two hours later, shown where it lands while it moves.
    let from = at_hour(&mut h, "2026-11-16", 9.5);
    let to = at_hour(&mut h, "2026-11-16", 11.5);
    drag(&mut h, from, to, gpui::Modifiers::none());
    assert_eq!(
        h.read(|v| v
            .drawn_items()
            .iter()
            .find(|o| o.id == "mine")
            .map(|o| o.time.clone())),
        h.read(|v| v
            .drag_preview(&v.shown_items())
            .first()
            .map(|(_, t)| t.clone())),
    );
    h.cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.run_until_parked();
    let w = next_write(&mut h);
    assert_eq!(
        patch_start(&w),
        (
            "2026-11-16T11:00:00+01:00".into(),
            "2026-11-16T12:00:00+01:00".into()
        )
    );

    // The bottom edge of the moved event (now 11:00-12:00, drawn there
    // while Google's answer is on its way): its end.
    let hour_px = h.read(|v| v.last_hour_px);
    let bottom = at_hour(&mut h, "2026-11-16", 12.0 - 3.0 / hour_px);
    let lower = at_hour(&mut h, "2026-11-16", 12.75);
    drag(&mut h, bottom, lower, gpui::Modifiers::none());
    h.cx.simulate_mouse_up(lower, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(
        patch_start(&next_write(&mut h)),
        (
            "2026-11-16T11:00:00+01:00".into(),
            "2026-11-16T12:45:00+01:00".into()
        )
    );

    // A click is no drag: nothing sent.
    let body = at_hour(&mut h, "2026-11-16", 11.5);
    h.cx.simulate_click(body, gpui::Modifiers::none());
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn alt_drag_ctrl_d_and_paste_make_copies_that_invite_nobody(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let from = at_hour(&mut h, "2026-11-16", 9.5);
    let to = at_hour(&mut h, "2026-11-17", 14.0);
    let alt = gpui::Modifiers {
        alt: true,
        ..gpui::Modifiers::none()
    };
    drag(&mut h, from, to, alt);
    assert!(
        h.read(|v| v.drawn_items().iter().any(|o| o.id == "mine#copy")),
        "the copy is drawn where it lands"
    );
    h.cx.simulate_mouse_up(to, gpui::MouseButton::Left, alt);
    h.cx.run_until_parked();
    let copy = next_insert(&mut h);
    assert_eq!(body(&copy)["summary"], "mine");
    assert_eq!(
        body(&copy)["start"]["dateTime"],
        "2026-11-17T13:30:00+01:00"
    );
    assert!(body(&copy).get("organizer").is_none() && body(&copy).get("attendees").is_none());
    assert_eq!(
        time_of(&mut h, "mine").unwrap().0,
        "2026-11-16 09:00",
        "the original stays"
    );
    assert_eq!(
        selected(&mut h),
        std::slice::from_ref(&copy.event_id),
        "the copy is selected"
    );

    // Ctrl+D: the same time again; Ctrl+Z deletes the copy.
    h.cx.simulate_click(from, gpui::Modifiers::none());
    h.keys("ctrl-d");
    let again = next_insert(&mut h);
    assert_eq!(
        body(&again)["start"]["dateTime"],
        "2026-11-16T09:00:00+01:00"
    );
    answer(&mut h, again.request, Ok(()));
    h.keys("ctrl-z");
    let undo = next_write(&mut h);
    assert!(matches!(
        undo.op,
        chronos::sync::poller::WriteOp::Delete { .. }
    ));
    assert_eq!(undo.event_id, again.event_id);

    // Ctrl+C, then Ctrl+V under the mouse on Thursday at 15:00.
    h.cx.simulate_click(from, gpui::Modifiers::none());
    h.keys("ctrl-c");
    let thursday = at_hour(&mut h, "2026-11-19", 15.05);
    h.cx.simulate_mouse_move(thursday, None, gpui::Modifiers::none());
    h.keys("ctrl-v");
    let pasted = next_insert(&mut h);
    assert_eq!(
        body(&pasted)["start"]["dateTime"],
        "2026-11-19T15:00:00+01:00"
    );
    assert_eq!(pasted.send, chronos::google::write::SendUpdates::None);
}

#[gpui::test]
fn undo_asks_again_after_an_email_and_forgets_a_failed_change(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mut meeting = timed(
        "meeting",
        "2026-11-19T13:00:00+01:00",
        "2026-11-19T14:00:00+01:00",
    );
    meeting["attendees"] = json!([{"email": ME, "self": true}, {"email": "guest@example.com"}]);
    let cal = h.keys[0];
    h.library
        .with_store_mut(|s| s.put_written(cal, meeting).expect("put"));
    h.reload();
    let at = at_hour(&mut h, "2026-11-19", 13.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("alt-down s enter");
    let w = next_write(&mut h);
    assert_eq!(w.send, chronos::google::write::SendUpdates::All);
    // The guests were told: taking it back asks whether to tell them.
    h.keys("ctrl-z");
    assert!(h.read(|v| v.ask.is_some()));
    assert!(h.commands.try_recv().is_err());
    h.keys("enter");
    let back = next_write(&mut h);
    assert_eq!(
        back.send,
        chronos::google::write::SendUpdates::None,
        "not unless chosen"
    );

    // A change Google refused leaves nothing to take back.
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("alt-down");
    let refused = next_write(&mut h);
    answer(
        &mut h,
        refused.request,
        Err(chronos::sync::Error::Api(
            chronos::google::ApiError::Conflict,
        )),
    );
    assert!(h.read(|v| v.undo.is_empty()), "its undo step went with it");
    h.keys("ctrl-z");
    assert!(h.commands.try_recv().is_err(), "nothing to send back");
}

fn panel_value(
    h: &mut Harness,
    f: impl Fn(&super::panel::EventPanel) -> &gpui::Entity<gpui_kit::component::input::InputState>,
) -> String {
    h.cx.update(|_, cx| {
        let v = h.view.read(cx);
        f(v.panel.as_ref().expect("the panel"))
            .read(cx)
            .value()
            .to_string()
    })
}

#[gpui::test]
fn the_panel_edits_one_field_at_a_time(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter");
    assert!(h.read(|v| v.panel.is_some()), "Enter opens the panel");
    assert_eq!(panel_value(&mut h, |p| &p.title), "mine");
    assert_eq!(panel_value(&mut h, |p| &p.start), "09:00");

    // E T: the title; Enter sends it alone.
    h.keys("e t");
    h.cx.simulate_input(" (moved)");
    h.keys("enter");
    let w = next_write(&mut h);
    let chronos::sync::poller::WriteOp::Patch { changes, etag } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(changes, &json!({"summary": "mine (moved)"}));
    assert_eq!(etag.as_deref(), Some("\"v1\""));
    assert_eq!(
        h.read(|v| v
            .shown_items()
            .iter()
            .find(|o| o.id == "mine")
            .and_then(|o| o.summary.clone())),
        Some("mine (moved)".into()),
        "shown at once"
    );

    // E B: busy becomes free.
    h.keys("e b");
    let w = next_write(&mut h);
    let chronos::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(changes, &json!({"transparency": "transparent"}));

    // The end typed in the panel moves the event's end.
    h.keys("e q");
    h.cx.update(|w, cx| {
        let end = h.view.read(cx).panel.as_ref().unwrap().end.clone();
        end.update(cx, |s, cx| s.set_value("10:45", w, cx));
    });
    h.keys("enter");
    assert_eq!(
        patch_start(&next_write(&mut h)),
        (
            "2026-11-16T09:00:00+01:00".into(),
            "2026-11-16T10:45:00+01:00".into()
        )
    );

    // A guest: whether to e-mail them is asked, and off unless chosen.
    h.keys("e p");
    h.cx.simulate_input("ann@example.com");
    h.keys("enter");
    assert!(
        h.read(|v| v.ask.as_ref().is_some_and(|a| a.guests)),
        "asked"
    );
    h.keys("enter");
    let w = next_write(&mut h);
    let chronos::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(changes["attendees"].as_array().unwrap().len(), 1);
    assert_eq!(w.send, chronos::google::write::SendUpdates::None);

    // Esc leaves a field, then closes the panel.
    h.keys("e l escape");
    assert!(h.read(|v| v.panel.is_some()));
    h.keys("escape");
    assert!(h.read(|v| v.panel.is_none()));
}

#[gpui::test]
fn an_invitation_is_answered_on_the_accounts_own_copy(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mut invite = timed(
        "invite",
        "2026-11-20T11:00:00+01:00",
        "2026-11-20T12:00:00+01:00",
    );
    invite["organizer"] = json!({"email": "boss@example.com"});
    invite["attendees"] = json!([
        {"email": "boss@example.com", "organizer": true, "responseStatus": "accepted"},
        {"email": ME, "self": true, "responseStatus": "needsAction"},
    ]);
    let cal = h.keys[0];
    h.library
        .with_store_mut(|s| s.put_written(cal, invite).expect("put"));
    h.reload();
    let at = at_hour(&mut h, "2026-11-20", 11.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("e y");
    let w = next_write(&mut h);
    assert_eq!((w.calendar, w.event_id.as_str()), (cal, "invite"));
    let chronos::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(changes["attendees"][1]["responseStatus"], "accepted");
    assert_eq!(w.send, chronos::google::write::SendUpdates::None);
}

#[gpui::test]
fn the_months_events_are_selected_and_deleted_too(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("m");
    let line =
        h.cx.debug_bounds("month-event-mine")
            .expect("mine in the month");
    h.cx.simulate_click(line.center(), gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(selected(&mut h), ["mine"]);
    h.keys("delete");
    assert_eq!(
        time_of(&mut h, "mine"),
        None,
        "gone at once, sent after the window"
    );
    h.keys("ctrl-z");
    assert!(time_of(&mut h, "mine").is_some());
}
