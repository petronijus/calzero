//! Headless tests of the calendar window: GPUI's test platform renders the
//! view without a display, keystrokes go through the real keymap, and the
//! data is an in-memory store. Nothing reaches Google, the keyring or the
//! desktop.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_channel::{Receiver, Sender};
use calzero::account::SignedIn;
use calzero::auth::{AccountClient, ClientKind, OAuthClient, Workspace};
use calzero::calendar::CalendarEntry;
use calzero::clients::Clients;
use calzero::secrets::RefreshToken;
use calzero::store::{CalendarKey, Store};
use calzero::sync::poller::Update;
use calzero::sync::schedule::AccountState;
use calzero::view::accounts::{Message, Phase, Row};
use calzero::view::color::CALENDAR_PALETTE;
use calzero::view::period::ViewKind;
use calzero::view::prefs::Prefs;
use calzero::view::settings::Section;
use gpui::{Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use jiff::civil::date;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::calendar::CalendarView;
use super::data::{
    AccountOps, Added, BoxFuture, Command, Library, MsOps, PendingConnect, PendingSignIn, Unpolled,
    Why,
};

const ME: &str = "me@example.com";

fn entry(id: &str) -> CalendarEntry {
    CalendarEntry::from_google(json!({
        "id": id, "summary": id, "accessRole": "owner", "selected": true,
        "primary": id == ME, "timeZone": "Europe/Prague",
        "conferenceProperties": {"allowedConferenceSolutionTypes": ["hangoutsMeet"]},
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
        .expect("calendars")
        .keys;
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
    /// The user's own OAuth clients.
    clients: RefCell<Arc<Clients>>,
    /// The accounts connected again, each time.
    connects: RefCell<Vec<Vec<String>>>,
    /// Connecting again leaves every account out for this reason.
    left_out: Option<(Why, String)>,
    /// Connecting again waits for this.
    connect_held: Option<Receiver<()>>,
    /// The clients noted beside tokens.
    noted: RefCell<Vec<(String, RefreshToken)>>,
}

const NEW: &str = "new@example.com";

impl AccountOps for FakeAccounts {
    fn looks_up(&self) -> bool {
        false
    }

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
                    hosted_domain: None,
                    client: match kind {
                        ClientKind::Google => OAuthClient::new("id", "secret"),
                        ClientKind::Workspace => OAuthClient::for_workspace(
                            Workspace::parse(None, "work.example").expect("a domain"),
                            "id",
                            "secret",
                        ),
                    },
                    refresh: RefreshToken::new("refresh"),
                    missing_scopes: Vec::new(),
                })
            }),
        })
    }

    fn connect(
        &self,
        accounts: Vec<String>,
        _clients: HashMap<String, AccountClient>,
        _commands: Sender<Command>,
    ) -> BoxFuture<(Vec<Unpolled>, Vec<Added>)> {
        self.connects.borrow_mut().push(accounts.clone());
        let left_out = self.left_out.clone();
        let held = self.connect_held.clone();
        Box::pin(async move {
            if let Some(held) = held {
                let _ = held.recv().await;
            }
            let unpolled = left_out.map(|(why, problem)| {
                let out = |a| Unpolled {
                    account: Some(a),
                    why,
                    problem: problem.clone(),
                };
                accounts.into_iter().map(out).collect()
            });
            (unpolled.unwrap_or_default(), Vec::new())
        })
    }

    fn note_issuer(&self, account: String, refresh: RefreshToken) -> BoxFuture<Result<(), String>> {
        self.noted.borrow_mut().push((account, refresh));
        Box::pin(async { Ok(()) })
    }

    fn clients(&self) -> Arc<Clients> {
        self.clients.borrow().clone()
    }

    fn forget_clients(&self) -> BoxFuture<Result<(), String>> {
        self.clients.take();
        Box::pin(async { Ok(()) })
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

/// Microsoft conferencing that reaches nothing: it connects a fixed account
/// and hands back a fixed Teams join link, recording what it was asked.
struct FakeMs {
    account: String,
    join_url: String,
    configured: bool,
    meetings: RefCell<Vec<(String, String)>>,
    /// Why no meeting is made.
    refuses: Option<String>,
    /// The meeting is made once this says so.
    held: Option<Receiver<()>>,
    disconnects: RefCell<Vec<String>>,
}

impl Default for FakeMs {
    fn default() -> Self {
        Self {
            account: "alex@work.example".into(),
            join_url: "https://teams.microsoft.com/l/meetup-join/xyz".into(),
            configured: true,
            meetings: RefCell::new(Vec::new()),
            refuses: None,
            held: None,
            disconnects: RefCell::new(Vec::new()),
        }
    }
}

impl MsOps for FakeMs {
    fn configured(&self) -> bool {
        self.configured
    }

    fn start_connect(
        &self,
        _again: Option<String>,
        _cancel: Receiver<()>,
    ) -> Result<PendingConnect, String> {
        let account = self.account.clone();
        Ok(PendingConnect {
            url: "https://login.example/consent".into(),
            finish: Box::pin(async move { Ok(account) }),
        })
    }

    fn disconnect(&self, account: String) -> BoxFuture<Result<(), String>> {
        self.disconnects.borrow_mut().push(account);
        Box::pin(async { Ok(()) })
    }

    fn create_meeting(
        &self,
        account: String,
        subject: String,
        _start: Timestamp,
        _end: Timestamp,
    ) -> BoxFuture<Result<String, String>> {
        self.meetings.borrow_mut().push((account, subject));
        let made = match &self.refuses {
            Some(why) => Err(why.clone()),
            None => Ok(self.join_url.clone()),
        };
        let held = self.held.clone();
        Box::pin(async move {
            if let Some(held) = held {
                let _ = held.recv().await;
            }
            made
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
    open_full(cx, fake, false)
}

/// The window with dialogs and panels moving in and out, as the app has
/// them; the other tests have them come and go in one frame.
fn open_moving(cx: &mut TestAppContext) -> Harness<'_> {
    open_full(cx, FakeAccounts::default(), true)
}

fn open_full(cx: &mut TestAppContext, fake: FakeAccounts, motion: bool) -> Harness<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.bind_keys(super::key_bindings());
        cx.set_reduce_motion(!motion);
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
        // No Teams unless a test brings it (`with_teams`), whatever app the
        // build carries: a package is tested with the real one compiled in.
        let ms: Rc<dyn MsOps> = Rc::new(FakeMs {
            configured: false,
            ..FakeMs::default()
        });
        view.update(cx, |v, _| v.set_microsoft(ms, None));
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
    /// `secondary-` is a text field's own modifier: Ctrl, on macOS Cmd.
    fn keys(&mut self, keystrokes: &str) {
        self.cx.simulate_keystrokes(keystrokes);
        self.cx.run_until_parked();
    }

    fn read<R>(&mut self, f: impl FnOnce(&CalendarView) -> R) -> R {
        self.cx.update(|_, cx| f(self.view.read(cx)))
    }

    fn draft_call(&mut self) -> calzero::view::create::Call {
        self.cx.update(|_, cx| self.view.read(cx).draft_call(cx))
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
    h.keys("w shift-right");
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
fn shift_and_an_arrow_go_a_whole_block_and_j_and_k_nothing(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("3");
    let at = h.read(|v| v.period.start());
    let days = |h: &mut Harness| {
        let now = h.read(|v| v.period.start());
        at.until(now).unwrap().get_days()
    };
    h.keys("right");
    assert_eq!(days(&mut h), 1);
    h.keys("shift-right");
    assert_eq!(days(&mut h), 4);
    h.keys("shift-left j k");
    assert_eq!(days(&mut h), 1);
    h.keys("left w");
    let week = h.read(|v| v.period.start());
    h.keys("right");
    let arrow = h.read(|v| v.period.start());
    h.keys("left shift-right");
    assert_eq!(h.read(|v| v.period.start()), arrow);
    assert_ne!(week, arrow);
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
    // ME, then "Add: Google account" (and the Workspace's, with one).
    h.keys("a down enter");
    assert_eq!(*h.accounts.sign_ins.borrow(), [(ClientKind::Google, None)]);
    let Ok(Command::AddAccount { email, client, .. }) = h.commands.try_recv() else {
        panic!("the new account was not handed to the poller");
    };
    assert_eq!(email, NEW);
    let signed_with = calzero::auth::AccountClient {
        kind: ClientKind::Google,
        hosted_domain: None,
    };
    assert_eq!(client.as_ref(), Some(&signed_with), "kept with the account");
    assert_eq!(
        h.read(|v| v.status.account_clients.get(NEW).cloned()),
        Some(signed_with)
    );
    assert_eq!(
        h.read(|v| v.status.account_order.clone()),
        [ME.to_owned(), NEW.to_owned()]
    );
    assert_eq!(
        message(&mut h),
        Some(Message::Done(format!("{NEW} signed in")))
    );
}

/// A Workspace's client of the user's own, as an import brings it.
fn own_clients() -> RefCell<Arc<Clients>> {
    let lines = "CALZERO_GOOGLE_WORKSPACE_DOMAINS=work.example\n\
                 CALZERO_GOOGLE_WORKSPACE_NAME=Example\n\
                 CALZERO_GOOGLE_WORKSPACE_CLIENT_ID=id\n\
                 CALZERO_GOOGLE_WORKSPACE_CLIENT_SECRET=secret\n";
    RefCell::new(Arc::new(Clients::parse(lines).expect("clients")))
}

/// `calzero --import-clients`, or `--forget-clients`, beside the window.
fn clients_changed(h: &mut Harness) {
    let (tx, rx) = async_channel::bounded(1);
    h.cx.update(|window, cx| {
        let request = calzero::control::Request::Clients;
        h.view
            .update(cx, |v, cx| v.on_request(request, tx, window, cx))
    });
    h.cx.run_until_parked();
    assert_eq!(rx.try_recv().as_deref(), Ok("ok"));
}

#[gpui::test]
fn an_imported_workspace_is_offered_beside_any_google_account(cx: &mut TestAppContext) {
    let accounts = FakeAccounts {
        clients: own_clients(),
        ..FakeAccounts::default()
    };
    let mut h = open_with(cx, accounts);
    h.keys("a");
    let rows = h.read(|v| v.account_rows());
    assert!(rows.ends_with(&[
        Row::Add(ClientKind::Google),
        Row::Add(ClientKind::Workspace)
    ]));
}

#[gpui::test]
fn changed_clients_connect_every_account_again(cx: &mut TestAppContext) {
    let accounts = FakeAccounts {
        left_out: Some((Why::NoClient, "no OAuth client".into())),
        ..FakeAccounts::default()
    };
    let mut h = open_with(cx, accounts);
    clients_changed(&mut h);
    assert_eq!(*h.accounts.connects.borrow(), [vec![ME.to_owned()]]);
    // Left without a client, it is asked about no more with the one before,
    // and says why; it is still there.
    let Ok(Command::RemoveAccount { email }) = h.commands.try_recv() else {
        panic!("the account is not polled any more");
    };
    assert_eq!(email, ME);
    assert!(h.commands.try_recv().is_err(), "its data stays");
    h.read(|v| {
        assert_eq!(v.status.account_order, [ME]);
        assert_eq!(
            v.status.problems.get(&Some(ME.to_owned())).unwrap(),
            "no OAuth client"
        );
        assert!(v.status.accounts_ready && !v.clients_stale);
    });
}

#[gpui::test]
fn an_account_the_keyring_did_not_read_for_goes_on_and_is_tried_again(cx: &mut TestAppContext) {
    let accounts = FakeAccounts {
        left_out: Some((Why::Unread { again: true }, "keyring busy".into())),
        ..FakeAccounts::default()
    };
    let mut h = open_with(cx, accounts);
    clients_changed(&mut h);
    assert!(h.commands.try_recv().is_err(), "polled as before");
    assert!(h.read(|v| v.status.problems.contains_key(&Some(ME.to_owned()))));
    let mut tries_after = |secs| {
        h.cx.executor()
            .advance_clock(std::time::Duration::from_secs(secs));
        h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.tick_clock(cx)));
        h.cx.run_until_parked();
        h.accounts.connects.borrow().len()
    };
    // After a minute, then after two.
    assert_eq!([59, 2, 61, 60].map(&mut tries_after), [1, 2, 2, 3]);
}

#[gpui::test]
fn a_dismissed_keyring_is_left_alone(cx: &mut TestAppContext) {
    let accounts = FakeAccounts {
        left_out: Some((Why::Unread { again: false }, "dismissed".into())),
        ..FakeAccounts::default()
    };
    let mut h = open_with(cx, accounts);
    clients_changed(&mut h);
    h.read(|v| assert!(v.unread.next.is_none() && v.status.accounts_ready));
}

#[gpui::test]
fn an_account_signed_out_while_it_connected_does_not_come_back(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            let gone = Unpolled {
                account: Some("gone@example.com".into()),
                why: Why::NoToken,
                problem: "not signed in".into(),
            };
            v.accounts_connected(vec![gone], Vec::new(), cx);
        })
    });
    h.read(|v| {
        assert!(!v.status.accounts.contains_key("gone@example.com"));
        assert!(v.status.problems.is_empty());
    });
}

#[gpui::test]
fn a_token_that_worked_is_noted_with_its_client(cx: &mut TestAppContext) {
    let h = open(cx);
    let refresh = RefreshToken::new("r").issued_to("id");
    let update = Update::TokenWorked {
        account: ME.into(),
        refresh: refresh.clone(),
    };
    h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.on_update(update, cx)));
    assert_eq!(*h.accounts.noted.borrow(), [(ME.to_owned(), refresh)]);
}

#[gpui::test]
fn events_can_be_made_while_the_keyring_is_read_again(cx: &mut TestAppContext) {
    let (answer, held) = async_channel::bounded(1);
    let accounts = FakeAccounts {
        connect_held: Some(held),
        left_out: Some((Why::NoClient, "no OAuth client".into())),
        ..FakeAccounts::default()
    };
    let mut h = open_with(cx, accounts);
    clients_changed(&mut h);
    h.read(|v| assert!(v.connecting && v.status.accounts_ready));
    // Another sign-in, or a sign-out, waits; one that had begun ends now.
    h.keys("a down enter");
    assert!(h.accounts.sign_ins.borrow().is_empty());
    h.keys("escape");
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.signed_in_since.push(ME.into())));
    answer.try_send(()).unwrap();
    h.cx.run_until_parked();
    // What was read is from before it: nothing is disconnected by it, and
    // the accounts connect once more.
    assert_eq!(h.accounts.connects.borrow().len(), 2);
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn a_row_says_not_syncing_only_for_an_account_left_out(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let left_out = |h: &mut Harness<'_>| h.read(|v| super::accounts::left_out(&v.status, ME));
    assert!(!left_out(&mut h));
    let problem = |h: &mut Harness<'_>| {
        h.cx.update(|_, cx| {
            h.view
                .update(cx, |v, _| v.status.problems.insert(None, "locked".into()))
        })
    };
    problem(&mut h);
    assert!(left_out(&mut h), "at the start");
    h.cx.update(|_, cx| {
        h.view
            .update(cx, |v, _| v.status.connected.insert(ME.into()))
    });
    assert!(!left_out(&mut h), "goes on with what it had");
}

#[gpui::test]
fn changed_clients_wait_for_a_sign_in_under_way(cx: &mut TestAppContext) {
    let accounts = FakeAccounts {
        wait_for_cancel: true,
        ..FakeAccounts::default()
    };
    let mut h = open_with(cx, accounts);
    h.keys("a down enter");
    clients_changed(&mut h);
    assert!(h.accounts.connects.borrow().is_empty());
    h.keys("escape");
    let tick = |h: &mut Harness<'_>| {
        h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.tick_clock(cx)));
        h.cx.run_until_parked();
    };
    tick(&mut h);
    tick(&mut h);
    assert_eq!(h.accounts.connects.borrow().len(), 1, "caught up, once");
}

#[gpui::test]
fn a_keyring_that_did_not_read_is_asked_again_before_a_sign_in(cx: &mut TestAppContext) {
    // Signed in now, the account could get a token of another client than
    // the user's own, which nobody could read.
    let mut h = open(cx);
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            v.status.problems.insert(None, "keyring locked".into());
        })
    });
    h.keys("a down enter");
    assert!(h.accounts.sign_ins.borrow().is_empty());
    let Some(Message::Failed(why)) = message(&mut h) else {
        panic!("the dialog says why");
    };
    assert!(why.contains("keyring locked"), "{why}");
    assert_eq!(h.accounts.connects.borrow().len(), 1);
    // It reads now: the next try signs in.
    h.keys("enter");
    assert_eq!(h.accounts.sign_ins.borrow().len(), 1);
}

#[gpui::test]
fn the_settings_name_the_users_own_clients_and_remove_them_once_confirmed(cx: &mut TestAppContext) {
    let accounts = FakeAccounts {
        clients: own_clients(),
        ..FakeAccounts::default()
    };
    let mut h = open_with(cx, accounts);
    h.cx.update(|window, cx| {
        h.view.update(cx, |v, cx| {
            v.open_settings_at(Section::Accounts, window, cx)
        })
    });
    let said = |h: &mut Harness<'_>| h.read(|v| v.settings.as_ref().unwrap().message.clone());
    let there = |h: &Harness<'_>| h.accounts.clients.borrow().names();
    // A key held down asks, or says how, but never answers.
    for held in ["down enter enter enter", "delete delete delete left"] {
        h.keys(held);
        assert!(said(&mut h).is_some());
        assert_eq!(there(&h), ["Example Workspace"]);
    }
    h.keys("delete");
    assert!(said(&mut h).unwrap().contains("Enter removes them"));
    h.keys("enter");
    assert_eq!(said(&mut h).as_deref(), Some("Removed."));
    assert!(there(&h).is_empty());
    assert_eq!(h.accounts.connects.borrow().len(), 1, "without them now");
    h.keys("enter");
    assert!(said(&mut h).unwrap().contains("--import-clients"));
}

#[gpui::test]
fn without_a_workspace_of_ones_own_there_is_one_google_sign_in(cx: &mut TestAppContext) {
    // Nobody imported a Workspace's client here, and no build carries one:
    // one "add" row, any Google account.
    let mut h = open(cx);
    h.keys("a");
    let adds: Vec<_> = h
        .read(|v| v.account_rows())
        .into_iter()
        .filter(|r| matches!(r, Row::Add(_)))
        .collect();
    assert_eq!(adds, [Row::Add(ClientKind::Google)]);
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
        [(ClientKind::Google, Some(ME.to_owned()))]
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
                    result: Err(calzero::sync::Error::ForeignList { account: ME.into() }),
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

#[gpui::test]
fn someone_elses_calendar_leaves_the_list_on_the_second_click_only(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let friend = CalendarEntry::from_google(json!({
        "id": "friend@example.com", "summary": "Friend", "accessRole": "reader",
        "selected": true, "etag": "\"e1\"", "timeZone": "Europe/Prague",
    }))
    .expect("a calendar entry");
    let keys = h.library.with_store_mut(|s| {
        s.replace_calendar_list(ME, &[entry(ME), entry("team"), friend])
            .expect("calendars")
            .keys
    });
    h.reload();
    let (team, friend) = (keys[1], keys[2]);
    let unpin = |h: &mut Harness, key| {
        h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.unpin_calendar(key, cx)));
        h.cx.run_until_parked();
    };

    // The account's own calendar never leaves the list.
    unpin(&mut h, team);
    unpin(&mut h, team);
    assert!(h.commands.try_recv().is_err(), "an own calendar stays");

    // Someone else's: the first click asks, the second sends.
    unpin(&mut h, friend);
    assert!(h.commands.try_recv().is_err(), "asked first");
    assert_eq!(h.read(|v| v.confirm_unpin), Some(friend));
    unpin(&mut h, friend);
    let Ok(Command::List(change)) = h.commands.try_recv() else {
        panic!("expected a calendar-list change");
    };
    assert_eq!(change.calendar_id, "friend@example.com");
    assert_eq!(change.account, ME);
    assert!(matches!(
        change.op,
        calzero::sync::poller::ListOp::Unpin { etag: Some(ref e) } if e == "\"e1\""
    ));
    assert_eq!(h.read(|v| v.confirm_unpin), None);
}

/// A friend's calendar pinned to `ME`'s list beside its own two; their
/// keys.
fn with_friend(h: &mut Harness) -> Vec<CalendarKey> {
    let friend = CalendarEntry::from_google(json!({
        "id": "Friend@Example.com", "summary": "Friend", "accessRole": "reader",
        "selected": true, "etag": "\"e1\"", "timeZone": "Europe/Prague",
    }))
    .expect("a calendar entry");
    let keys = h.library.with_store_mut(|s| {
        s.replace_calendar_list(ME, &[entry(ME), entry("team"), friend])
            .expect("calendars")
            .keys
    });
    h.reload();
    keys
}

#[gpui::test]
fn del_in_the_list_takes_someone_elses_calendar_out_on_the_second_press(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let keys = with_friend(&mut h);
    // To the friend's row: the list's third.
    h.keys("tab");
    while h.read(|v| v.selected_calendar) != Some(keys[2]) {
        h.keys("j");
    }
    h.keys("delete");
    assert!(h.commands.try_recv().is_err(), "asked first");
    assert_eq!(h.read(|v| v.confirm_unpin), Some(keys[2]));
    h.keys("delete");
    let Ok(Command::List(change)) = h.commands.try_recv() else {
        panic!("expected a calendar-list change");
    };
    assert_eq!(change.calendar_id, "Friend@Example.com");
    // The account's own calendar: Del does nothing.
    h.keys("k delete delete");
    assert!(h.commands.try_recv().is_err(), "an own calendar stays");
}

fn leaked(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// The row of calendar `key` in the list.
fn row_of(h: &mut Harness, key: CalendarKey) -> usize {
    h.read(|v| v.snapshot.rows.iter().position(|r| r.key == key))
        .expect("a row")
}

/// Takes the open menu's entry `label`.
fn take_entry(h: &mut Harness, label: &str) {
    let i = h.read(|v| {
        v.menu
            .as_ref()
            .and_then(|m| m.entries.iter().position(|(l, ..)| *l == label))
    });
    let i = i.unwrap_or_else(|| panic!("no entry {label}"));
    h.cx.update(|w, cx| h.view.update(cx, |v, cx| v.menu_take(Some(i), w, cx)));
    h.cx.run_until_parked();
}

#[gpui::test]
fn a_rows_three_dots_open_its_menu_where_a_removal_asks_first(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let keys = with_friend(&mut h);
    let row = row_of(&mut h, keys[2]);
    let more = leaked(format!("calendar-more-{row}"));
    assert!(h.cx.debug_bounds(more).is_none(), "only under the mouse");
    let over = leaked(format!("calendar-row-{row}"));
    let bounds = h.cx.debug_bounds(over).expect("the row");
    h.cx.simulate_mouse_move(bounds.center(), None, gpui::Modifiers::none());
    h.cx.run_until_parked();
    click(&mut h, more);
    take_entry(&mut h, "Remove from list…");
    assert_eq!(h.read(|v| v.confirm_unpin), Some(keys[2]));
    assert!(h.commands.try_recv().is_err(), "asked first");
    // Through the menu again: asked anew, never sent.
    click(&mut h, leaked(format!("calendar-row-{row}")));
    h.keys("tab o");
    take_entry(&mut h, "Remove from list…");
    assert!(h.commands.try_recv().is_err(), "asked again");
    click(&mut h, leaked(format!("calendar-remove-{row}")));
    assert!(matches!(h.commands.try_recv(), Ok(Command::List(_))));
    // The account's own calendars cannot leave.
    h.keys("k o");
    assert!(h.read(|v| {
        let m = v.menu.as_ref().expect("the menu");
        m.entries.iter().all(|(l, ..)| !l.starts_with("Remove"))
    }));
    h.keys("escape");
    assert!(h.read(|v| v.menu.is_none()));
}

#[gpui::test]
fn the_dot_opens_the_colours_and_hides_nothing(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let key = h.read(|v| v.snapshot.rows[1].key);
    let shown = h.read(|v| v.snapshot.rows[1].shown);
    click(&mut h, "calendar-dot-1");
    assert_eq!(h.read(|v| v.palette_open), Some(key));
    assert_eq!(h.read(|v| v.snapshot.rows[1].shown), shown);
    click(&mut h, "calendar-dot-1");
    assert_eq!(h.read(|v| v.palette_open), None);
    // The name opens no colours; the menu hides and opens the settings.
    click(&mut h, "calendar-row-1");
    assert_eq!(h.read(|v| v.palette_open), None);
    h.keys("tab o");
    take_entry(&mut h, if shown { "Hide" } else { "Show" });
    assert_eq!(h.read(|v| v.snapshot.rows[1].shown), !shown);
    h.keys("o");
    take_entry(&mut h, "Calendar settings…");
    assert_eq!(
        h.read(|v| v.settings.as_ref().and_then(|s| s.calendar)),
        Some(key)
    );
}

#[gpui::test]
fn the_sidebar_button_collapses_and_opens_it(cx: &mut TestAppContext) {
    let mut h = open(cx);
    assert!(h.read(|v| v.prefs.sidebar));
    click(&mut h, "sidebar-toggle");
    assert!(!h.read(|v| v.prefs.sidebar));
    assert_eq!(h.setting("view.sidebar").as_deref(), Some("0"));
    click(&mut h, "sidebar-toggle");
    assert!(h.read(|v| v.prefs.sidebar));
}

#[gpui::test]
fn a_pinned_persons_name_and_portrait_are_asked_for(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let asks =
        h.cx.update(|_, cx| h.view.update(cx, |v, _| v.fake_lookups(ME)));
    with_friend(&mut h);
    let asked: Vec<Vec<String>> = std::iter::from_fn(|| asks.try_recv().ok())
        .filter_map(|a| match a {
            calzero::lookup::Ask::Identify { emails, .. } => Some(emails),
            _ => None,
        })
        .collect();
    assert!(
        asked
            .iter()
            .any(|e| e == &["friend@example.com".to_owned()]),
        "{asked:?}"
    );
    // The account's own and group calendars are no one to ask about.
    assert!(
        asked.iter().flatten().all(|e| e == "friend@example.com"),
        "{asked:?}"
    );
}

#[gpui::test]
fn the_mouse_in_the_sidebar_leaves_the_keyboard_in_the_grid(cx: &mut TestAppContext) {
    let mut h = open(cx);
    // A click on a calendar's row (its palette) does not take the keys:
    // `M` still switches the view.
    click(&mut h, "calendar-row-1");
    h.keys("m");
    assert_eq!(h.read(|v| v.period.kind()), ViewKind::Month);
}

#[gpui::test]
fn a_click_in_the_grid_takes_the_keyboard_back_from_the_list(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("tab");
    assert!(h.cx.update(|w, cx| h.view.read(cx).list_focus.is_focused(w)));
    let bounds = h.cx.debug_bounds("time-grid").expect("the time grid");
    h.cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    h.cx.run_until_parked();
    h.keys("escape escape m");
    assert_eq!(h.read(|v| v.period.kind()), ViewKind::Month);

    // A press on an event, which stops the press there, too.
    h.keys("w tab");
    let cal = h.keys[0];
    h.store_put(
        cal,
        timed(
            "focus",
            "2026-11-19T10:00:00+01:00",
            "2026-11-19T11:00:00+01:00",
        ),
    );
    h.reload();
    let at = at_hour(&mut h, "2026-11-19", 10.5);
    h.cx.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(
        !h.cx
            .update(|w, cx| h.view.read(cx).list_focus.is_focused(w)),
        "the list let the keyboard go"
    );
}

#[gpui::test]
fn del_after_a_click_on_a_calendar_deletes_no_event(cx: &mut TestAppContext) {
    let mut h = open(cx);
    met_anna(&mut h);
    h.keys("n");
    assert!(h.read(|v| !v.selection.is_empty()));
    click(&mut h, "calendar-row-1");
    assert!(
        h.read(|v| v.selection.is_empty()),
        "the click lets the events go"
    );
    let shown = h.read(|v| v.shown_items().len());
    h.keys("delete");
    assert_eq!(h.read(|v| v.shown_items().len()), shown, "nothing deleted");
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn a_removal_asked_about_is_forgotten_when_the_list_is_left(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let keys = with_friend(&mut h);
    h.keys("tab");
    while h.read(|v| v.selected_calendar) != Some(keys[2]) {
        h.keys("j");
    }
    h.keys("delete");
    assert_eq!(h.read(|v| v.confirm_unpin), Some(keys[2]));
    h.keys("escape");
    assert_eq!(h.read(|v| v.confirm_unpin), None);
    // Back on the row: a single `Del` asks again, it does not send.
    h.keys("tab");
    while h.read(|v| v.selected_calendar) != Some(keys[2]) {
        h.keys("j");
    }
    h.keys("delete");
    assert!(h.commands.try_recv().is_err(), "asked again");
    // Moving to another row forgets it too.
    h.keys("k");
    assert_eq!(h.read(|v| v.confirm_unpin), None);
}

#[gpui::test]
fn every_account_is_asked_about_a_pinned_person(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let personal =
        h.cx.update(|_, cx| h.view.update(cx, |v, _| v.fake_lookups(ME)));
    with_friend(&mut h);
    // A second account's workers start later: its sources are asked too.
    let work = h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            let rx = v.fake_lookups("work@example.com");
            v.identify_calendar_people(cx);
            rx
        })
    });
    let identified = |rx: &Receiver<calzero::lookup::Ask>| {
        // Drained: every search worker gets its copy.
        let asks: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        asks.into_iter().any(|a| {
            matches!(a, calzero::lookup::Ask::Identify { ref emails, .. }
                if emails.contains(&"friend@example.com".to_owned()))
        })
    };
    assert!(identified(&personal), "the first account");
    assert!(identified(&work), "the second account");
    // Asked once a session each.
    h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.identify_calendar_people(cx)));
    assert!(!identified(&personal) && !identified(&work));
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
        [(ClientKind::Google, None)],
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
fn body(w: &calzero::sync::poller::Write) -> &Value {
    match &w.op {
        calzero::sync::poller::WriteOp::Insert { body } => body,
        other => panic!("not an insert: {other:?}"),
    }
}

fn next_insert(h: &mut Harness) -> calzero::sync::poller::Write {
    loop {
        match h.commands.try_recv() {
            Ok(Command::Write(w))
                if matches!(w.op, calzero::sync::poller::WriteOp::Insert { .. }) =>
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
    assert_eq!(insert.send, calzero::google::write::SendUpdates::None);
    assert_eq!(body(&insert)["summary"], "Lunch m");
    assert_eq!(
        body(&insert)["start"],
        serde_json::json!({"dateTime": "2026-11-18T11:15:00", "timeZone": "Europe/Prague"})
    );
    assert!(calzero::google::write::is_valid_event_id(&insert.event_id));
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
                    result: Err(calzero::sync::Error::NotPolled { account: ME.into() }),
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
            calzero::view::create::DraftTime::Timed { start, end } => (
                start.strftime("%F %H:%M").to_string(),
                end.strftime("%F %H:%M").to_string(),
            ),
            calzero::view::create::DraftTime::AllDay { start, end } => {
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
    let minute = calzero::view::create::minute_at(y, hour_px);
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
    use calzero::view::create::{Snap, drag_range, exact_minute_at};
    let expected = drag_range(
        (date(2026, 11, 19), exact_minute_at(y1, hour_px)),
        (date(2026, 11, 20), exact_minute_at(y2, hour_px)),
        Snap::Quarter,
        &jiff::tz::TimeZone::get("Europe/Prague").unwrap(),
    )
    .unwrap();
    let calzero::view::create::DraftTime::Timed { start, end } = expected else {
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
fn the_form_of_a_new_event_sends_everything_filled_in(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("c");
    h.cx.simulate_input("Workshop");
    // Tab: the day, the start, the end, the last day.
    h.keys("tab secondary-a");
    h.cx.simulate_input("2026-11-20");
    h.keys("tab secondary-a");
    h.cx.simulate_input("14:30");
    h.keys("tab secondary-a");
    h.cx.simulate_input("16:00");
    h.keys("tab");
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-20 14:30".into(), "2026-11-20 16:00".into()))
    );
    // Past the last day and the guests: where, what about, reminders.
    h.keys("tab tab");
    h.cx.simulate_input("Rudolfinum");
    h.keys("tab");
    h.cx.simulate_input("Agenda m");
    h.keys("enter");
    h.cx.simulate_input("second line");
    // Its marks too: the second line bold.
    h.keys("shift-home ctrl-b");
    // A file: only Drive's; what is typed and not added goes too.
    h.keys("tab");
    h.cx.simulate_input("https://example.com/");
    eprintln!(
        "DBG {:?}",
        h.cx.update(|_, cx| {
            let d = h.view.read(cx).draft.as_ref().unwrap();
            (
                d.link.read(cx).value().to_string(),
                d.description.read(cx).rich().text().to_owned(),
                d.reminders.read(cx).value().to_string(),
                d.location.read(cx).value().to_string(),
            )
        })
    );
    h.keys("enter");
    assert!(h.read(|v| v.draft.as_ref().unwrap().error.is_some()));
    h.keys("secondary-a");
    h.cx.simulate_input("https://drive.google.com/file/d/1");
    h.keys("enter");
    h.cx.simulate_input("https://drive.google.com/file/d/2");
    h.keys("enter alt-d");
    h.cx.simulate_input("https://docs.google.com/document/d/3");
    h.keys("tab");
    h.cx.simulate_input("10m");
    // The switches, from any field; a list by arrows and Enter.
    h.keys("alt-b alt-v alt-j alt-r down enter alt-k down enter alt-c down enter");
    assert_eq!(h.read(|v| v.draft.as_ref().unwrap().calendar), h.keys[1]);
    h.keys("ctrl-enter");
    let insert = next_insert(&mut h);
    assert_eq!(insert.calendar, h.keys[1]);
    assert_eq!(insert.send, calzero::google::write::SendUpdates::None);
    let b = body(&insert);
    assert_eq!(b["summary"], "Workshop");
    assert_eq!(b["start"]["dateTime"], "2026-11-20T14:30:00");
    assert_eq!(b["end"]["dateTime"], "2026-11-20T16:00:00");
    assert_eq!(b["location"], "Rudolfinum");
    // With a mark it goes as HTML.
    assert_eq!(b["description"], "Agenda m<br><b>second line</b>");
    assert_eq!(
        b["reminders"],
        json!({"useDefault": false, "overrides": [{"method": "popup", "minutes": 10}]})
    );
    assert_eq!(b["transparency"], "transparent");
    assert_eq!(b["visibility"], "public");
    assert_eq!(b["recurrence"], json!(["RRULE:FREQ=DAILY"]));
    assert!(b["colorId"].is_string());
    assert!(b["conferenceData"]["createRequest"].is_object());
    assert!(b.get("attendees").is_none());
    let files: Vec<&str> = b["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["fileUrl"].as_str())
        .collect();
    assert_eq!(
        files,
        [
            "https://drive.google.com/file/d/1",
            "https://docs.google.com/document/d/3"
        ]
    );
}

fn with_teams(h: &mut Harness, ms: FakeMs, account: Option<&str>) -> Rc<FakeMs> {
    let ms = Rc::new(ms);
    let ops: Rc<dyn MsOps> = ms.clone();
    let account = account.map(str::to_owned);
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            v.prefs.call_provider = calzero::view::prefs::CallProvider::Teams;
            v.set_microsoft(ops, account)
        })
    });
    ms
}

const JOIN: &str = "https://teams.microsoft.com/l/meetup-join/xyz";

#[gpui::test]
fn a_new_event_with_teams_goes_out_with_its_link(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let ms = with_teams(&mut h, FakeMs::default(), Some("alex@work.example"));
    h.keys("c");
    h.cx.simulate_input("Sync");
    let location = h.read(|v| v.draft.as_ref().unwrap().location.clone());
    h.cx.update(|w, cx| location.update(cx, |s, cx| s.focus(w, cx)));
    h.cx.simulate_input("Hall");
    // The preferred call, the other one, none, and round.
    use calzero::view::create::Call;
    for call in [Call::Teams, Call::Meet, Call::None, Call::Teams] {
        h.keys("alt-j");
        assert_eq!(h.draft_call(), call);
    }
    assert!(ms.meetings.borrow().is_empty(), "nothing is made yet");
    h.keys("ctrl-enter");
    let insert = next_insert(&mut h);
    let b = body(&insert);
    assert_eq!(b["location"], "Hall");
    assert_eq!(b["description"], JOIN);
    assert!(b.get("conferenceData").is_none());
    assert_eq!(
        *ms.meetings.borrow(),
        [("alex@work.example".to_owned(), "Sync".to_owned())]
    );
    assert_eq!(h.read(|v| v.pending.len()), 1);
    // Ctrl+Z takes back just that.
    h.keys("ctrl-z");
    let writes = h.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].event_id, insert.event_id);
}

#[gpui::test]
fn a_teams_meeting_is_made_only_after_the_question(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let ms = with_teams(&mut h, FakeMs::default(), Some("alex@work.example"));
    h.keys("c tab tab tab tab tab");
    h.cx.simulate_input("pat@example.com");
    h.keys("enter");
    // Guests bring the preferred call along.
    assert_eq!(h.draft_call(), calzero::view::create::Call::Teams);
    h.keys("ctrl-enter");
    let detail = h.read(|v| v.ask.as_ref().unwrap().detail.clone().unwrap());
    assert!(detail.ends_with(", with Microsoft Teams"), "{detail}");
    assert!(ms.meetings.borrow().is_empty());
    h.keys("escape");
    assert!(ms.meetings.borrow().is_empty(), "dropped: none made");
    assert!(h.read(|v| v.draft.is_some()));
    h.keys("ctrl-enter enter");
    let insert = next_insert(&mut h);
    assert_eq!(insert.send, calzero::google::write::SendUpdates::None);
    assert_eq!(body(&insert)["location"], JOIN);
    assert_eq!(body(&insert)["attendees"][1]["email"], "pat@example.com");
    assert_eq!(ms.meetings.borrow().len(), 1);
}

#[gpui::test]
fn guests_bring_the_call_the_calendar_prefers(cx: &mut TestAppContext) {
    use calzero::view::create::Call;
    let mut h = open(cx);
    h.activate();
    let room = add_room(&mut h);
    let cal = h.keys[0];
    let with_guests = |h: &mut Harness| h.read(|v| v.call_for(cal, None, true, false));
    assert_eq!(with_guests(&mut h), Call::Meet);
    // Teams that nobody can make: Google Meet, so the event is not refused.
    with_teams(&mut h, FakeMs::default(), None);
    assert_eq!(with_guests(&mut h), Call::Meet);
    with_teams(&mut h, FakeMs::default(), Some("alex@work.example"));
    assert_eq!(with_guests(&mut h), Call::Teams);
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.prefs.call_provider = room));
    assert_eq!(with_guests(&mut h), Call::from(room));
    assert_eq!(h.read(|v| v.call_for(cal, None, false, false)), Call::None);
    // A call typed already is enough; one chosen is added all the same.
    assert!(h.read(|v| v.call_typed(&["", "at https://zoom.us/j/9"])));
    assert!(h.read(|v| v.call_typed(&[ROOM])));
    assert_eq!(h.read(|v| v.call_for(cal, None, true, true)), Call::None);
    let chosen = h.read(|v| v.call_for(cal, Some(Call::Meet), true, true));
    assert_eq!(chosen, Call::Meet);
    h.keys("c tab tab tab tab tab");
    h.cx.simulate_input("pat@example.com");
    h.keys("enter ctrl-enter");
    let detail = h.read(|v| v.ask.as_ref().unwrap().detail.clone().unwrap());
    assert!(detail.ends_with(", with Room"), "{detail}");
    h.keys("enter");
    let insert = next_insert(&mut h);
    assert_eq!(insert.send, calzero::google::write::SendUpdates::None);
    assert_eq!(body(&insert)["location"], ROOM);
    assert!(body(&insert).get("conferenceData").is_none());
}

#[gpui::test]
fn a_quick_add_whose_teams_meeting_fails_comes_back(cx: &mut TestAppContext) {
    let mut h = open(cx);
    met_anna(&mut h);
    let refusing = FakeMs {
        refuses: Some("not allowed".into()),
        ..FakeMs::default()
    };
    with_teams(&mut h, refusing, Some("alex@work.example"));
    const TEXT: &str = "Sync w/ anna fri 10";
    h.keys("q");
    h.cx.run_until_parked();
    h.cx.simulate_input(TEXT);
    h.cx.run_until_parked();
    h.keys("enter");
    let detail = h.read(|v| v.ask.as_ref().unwrap().detail.clone().unwrap());
    assert!(detail.ends_with(", with Microsoft Teams"), "{detail}");
    h.keys("enter");
    h.cx.run_until_parked();
    assert!(h.writes().is_empty(), "nothing reached Google");
    let error = h.read(|v| v.status.write_errors.get("event").cloned().unwrap());
    assert!(error.contains("Q, Alt+L brings it back"), "{error}");
    h.keys("q alt-l");
    let input = h.read(|v| v.quick_add.as_ref().unwrap().input.clone());
    let text = h.cx.update(|_, cx| input.read(cx).value().to_string());
    assert_eq!(text, TEXT);
}

#[gpui::test]
fn no_teams_meeting_no_event_and_the_form_comes_back(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let refusing = FakeMs {
        refuses: Some("not allowed".into()),
        ..FakeMs::default()
    };
    with_teams(&mut h, refusing, Some("alex@work.example"));
    h.keys("c");
    h.cx.simulate_input("Sync");
    h.keys("alt-j ctrl-enter");
    assert!(h.writes().is_empty(), "nothing reached Google");
    assert!(h.read(|v| v.pending.is_empty() && v.undo.is_empty()));
    let error = h.read(|v| v.status.write_errors.get("event").cloned().unwrap());
    assert!(
        error.contains("not allowed") && error.contains("Alt+L"),
        "{error}"
    );
    // Back with the call still chosen; without it, it goes.
    h.keys("c alt-l");
    use calzero::view::create::Call;
    assert_eq!(h.draft_call(), Call::Teams);
    h.keys("alt-j alt-j ctrl-enter");
    assert_eq!(body(&next_insert(&mut h))["summary"], "Sync");
}

#[gpui::test]
fn the_sync_stopping_while_a_teams_meeting_is_made_sends_nothing(cx: &mut TestAppContext) {
    let mut h = open(cx);
    with_teams(&mut h, FakeMs::default(), Some("alex@work.example"));
    h.keys("c");
    h.cx.simulate_input("Sync");
    h.keys("alt-j");
    h.cx.update(|w, cx| {
        h.view.update(cx, |v, cx| {
            v.submit_draft(w, cx);
            v.writes_orphaned(cx);
        })
    });
    assert!(h.writes().is_empty());
    assert!(h.read(|v| v.last_draft.is_some() && v.pending.is_empty()));
    let error = h.read(|v| v.status.write_errors.get("event").cloned().unwrap());
    assert!(error.contains("was not created"), "{error}");
}

/// A new event "Sync" whose Teams meeting is made when the sender says so.
fn waiting_for_teams(h: &mut Harness) -> async_channel::Sender<()> {
    h.activate();
    let (go, held) = async_channel::bounded(1);
    let ms = FakeMs {
        held: Some(held),
        ..FakeMs::default()
    };
    with_teams(h, ms, Some("alex@work.example"));
    h.keys("c");
    h.cx.simulate_input("Sync");
    h.keys("alt-j ctrl-enter");
    assert!(h.writes().is_empty());
    assert!(h.read(|v| v.pending.iter().any(|p| p.waits)));
    go
}

#[gpui::test]
fn ctrl_z_while_teams_is_made_calls_the_event_off(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let go = waiting_for_teams(&mut h);
    h.keys("ctrl-z");
    assert!(h.read(|v| v.pending.is_empty() && v.undo.is_empty()));
    go.try_send(()).unwrap();
    assert!(h.writes().is_empty(), "neither created nor deleted");
    h.keys("c alt-l");
    let title = h.read(|v| v.draft.as_ref().unwrap().input.clone());
    let title = h.cx.update(|_, cx| title.read(cx).value().to_string());
    assert_eq!(title, "Sync");
}

#[gpui::test]
fn another_change_while_teams_is_made_keeps_the_order_of_undo(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let go = waiting_for_teams(&mut h);
    h.keys("c");
    h.cx.simulate_input("Other");
    h.keys("enter");
    let other = next_insert(&mut h);
    go.try_send(()).unwrap();
    h.cx.run_until_parked();
    let sync = next_insert(&mut h);
    assert_eq!(body(&sync)["location"], JOIN);
    h.keys("ctrl-z");
    assert_eq!(
        h.writes()[0].event_id,
        other.event_id,
        "the later one first"
    );
    h.keys("ctrl-z");
    assert_eq!(h.writes()[0].event_id, sync.event_id);
}

#[gpui::test]
fn microsoft_not_answering_creates_nothing(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let go = waiting_for_teams(&mut h);
    h.cx.executor()
        .advance_clock(std::time::Duration::from_secs(61));
    h.cx.run_until_parked();
    let error = h.read(|v| v.status.write_errors.get("event").cloned().unwrap());
    assert!(error.contains("did not answer"), "{error}");
    let _ = go.try_send(());
    assert!(h.writes().is_empty());
    assert!(h.read(|v| v.pending.is_empty() && v.last_draft.is_some()));
}

#[gpui::test]
fn the_calendar_gone_while_teams_is_made_creates_nothing(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let go = waiting_for_teams(&mut h);
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            Rc::make_mut(&mut v.snapshot).rows.clear();
        })
    });
    go.try_send(()).unwrap();
    assert!(h.writes().is_empty());
    assert!(h.read(|v| v.pending.is_empty() && v.last_draft.is_some()));
}

#[gpui::test]
fn the_waiting_event_is_not_deleted_at_google_and_holds_quit_once(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let go = waiting_for_teams(&mut h);
    let key = h.read(|v| calzero::view::selection::EventKey {
        cal: v.pending[0].calendar,
        id: v.pending[0].event_id.clone(),
    });
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.selection.set(vec![key])));
    h.keys("delete");
    assert!(h.writes().is_empty());
    h.keys("ctrl-q");
    let notice = h.read(|v| v.status.notice.clone().unwrap());
    assert!(notice.contains("Ctrl+Q again"), "{notice}");
    go.try_send(()).unwrap();
    assert_eq!(body(&next_insert_parked(&mut h))["summary"], "Sync");
}

#[gpui::test]
fn closing_the_window_is_held_once_as_ctrl_q_is(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let close = |h: &mut Harness<'_>| -> bool {
        h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.may_quit("Closing", cx)))
    };
    assert!(close(&mut h), "nothing waits");
    let _go = waiting_for_teams(&mut h);
    assert!(!close(&mut h));
    let notice = h.read(|v| v.status.notice.clone().unwrap());
    assert!(
        notice.ends_with("Closing again quits without it"),
        "{notice}"
    );
    assert!(close(&mut h));
}

fn next_insert_parked(h: &mut Harness) -> calzero::sync::poller::Write {
    h.cx.run_until_parked();
    next_insert(h)
}

#[gpui::test]
fn the_form_without_a_microsoft_account_says_so(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    with_teams(&mut h, FakeMs::default(), None);
    h.keys("c");
    h.cx.simulate_input("Sync");
    click(&mut h, "draft-call-Teams");
    use calzero::view::create::Call;
    assert_eq!(h.draft_call(), Call::None);
    let error = h.read(|v| v.draft.as_ref().unwrap().error.clone().unwrap());
    assert!(error.contains("Microsoft account"), "{error}");
    h.keys("alt-j");
    assert_eq!(h.draft_call(), Call::Meet, "what can be had");
    assert!(h.writes().is_empty());
}

#[gpui::test]
fn guests_of_the_form_are_invited_only_after_the_question(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("c");
    h.cx.simulate_input("Sync");
    let guest = h.read(|v| v.draft.as_ref().unwrap().guest.clone());
    h.cx.update(|w, cx| guest.update(cx, |s, cx| s.focus(w, cx)));
    h.cx.simulate_input("pat@example.com");
    h.keys("enter");
    h.cx.simulate_input("sam@example.com");
    h.keys("enter");
    h.cx.simulate_input("sam@example.com");
    h.keys("enter");
    let guests = |h: &mut Harness| -> Vec<String> {
        h.read(|v| {
            v.draft
                .as_ref()
                .map(|d| d.guests.iter().map(|g| g.email.clone()).collect())
                .unwrap_or_default()
        })
    };
    assert_eq!(guests(&mut h), ["pat@example.com", "sam@example.com"]);
    h.keys("alt-x");
    assert_eq!(guests(&mut h), ["pat@example.com"]);
    // Somebody half typed is not lost, nor is the event sent without them.
    h.cx.simulate_input("nobody");
    h.keys("enter");
    assert!(h.read(|v| v.draft.as_ref().unwrap().error.is_some()));
    h.keys("ctrl-enter");
    assert!(h.read(|v| v.ask.is_none() && v.draft.as_ref().unwrap().error.is_some()));
    h.keys("secondary-a backspace ctrl-enter");
    assert!(h.read(|v| v.ask.is_some()), "asked first");
    assert!(h.commands.try_recv().is_err());
    // The question dropped: the form is back with everything in it.
    h.keys("escape");
    assert_eq!(guests(&mut h), ["pat@example.com"]);
    h.keys("enter enter");
    let insert = next_insert(&mut h);
    assert_eq!(insert.send, calzero::google::write::SendUpdates::None);
    let b = body(&insert);
    assert_eq!(b["summary"], "Sync");
    assert_eq!(b["attendees"][1]["email"], "pat@example.com");
    assert!(b["conferenceData"]["createRequest"].is_object());
    assert!(h.read(|v| v.draft.is_none() && v.asked_draft.is_none()));
}

#[gpui::test]
fn the_form_keeps_what_does_not_read_and_escapes_in_steps(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("c");
    h.cx.simulate_input("Review");
    h.keys("tab tab secondary-a");
    h.cx.simulate_input("soon");
    h.keys("ctrl-enter");
    assert!(h.commands.try_recv().is_err(), "nothing was sent");
    assert!(h.read(|v| v.draft.as_ref().unwrap().error.is_some()));
    // Esc: out of the field, then out of the form; a list first.
    h.keys("alt-r");
    assert!(h.read(|v| v.draft.as_ref().unwrap().list.is_some()));
    h.keys("escape");
    assert!(h.read(|v| v.draft.as_ref().unwrap().list.is_none()));
    h.keys("tab escape");
    assert!(h.read(|v| v.draft.is_some()), "back to the title");
    h.keys("escape");
    assert!(h.read(|v| v.draft.is_none()));
}

/// Types `text` over the form's focused field.
fn retype(h: &mut Harness, text: &str) {
    h.keys("secondary-a");
    h.cx.simulate_input(text);
}

#[gpui::test]
fn a_field_that_does_not_read_never_turns_the_others_into_typed_ones(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    // 11:15-11:45; a bad start, another day, then a good start.
    h.keys("c tab tab");
    retype(&mut h, "soon");
    h.keys("shift-tab");
    retype(&mut h, "2026-11-10");
    h.keys("tab");
    retype(&mut h, "10:00");
    h.keys("ctrl-enter");
    let insert = next_insert(&mut h);
    assert_eq!(body(&insert)["start"]["dateTime"], "2026-11-10T10:00:00");
    assert_eq!(body(&insert)["end"]["dateTime"], "2026-11-10T10:30:00");

    // A bad last day, then another start: the old end is not typed.
    h.keys("c tab tab tab tab");
    retype(&mut h, "foo");
    h.keys("shift-tab shift-tab");
    retype(&mut h, "14:00");
    h.keys("tab");
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-18 14:00".into(), "2026-11-18 14:30".into()))
    );
}

#[gpui::test]
fn adding_a_guest_keeps_a_time_that_does_not_read(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("c tab tab");
    retype(&mut h, "14:3O");
    h.keys("tab tab tab");
    h.cx.simulate_input("pat@example.com");
    h.keys("enter ctrl-enter");
    assert!(h.read(|v| v.ask.is_none()), "nobody is invited to 11:15");
    assert!(h.read(|v| v.draft.as_ref().unwrap().error.is_some()));
    assert_eq!(h.read(|v| v.draft.as_ref().unwrap().guests.len()), 1);
}

#[gpui::test]
fn a_zone_change_under_the_form_moves_no_instant(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("c");
    let start = |h: &mut Harness| {
        h.read(|v| match &v.draft.as_ref().unwrap().time {
            calzero::view::create::DraftTime::Timed { start, .. } => start.timestamp(),
            calzero::view::create::DraftTime::AllDay { .. } => panic!("timed"),
        })
    };
    let before = start(&mut h);
    let view = h.view.clone();
    h.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.zone = TimeZone::get("America/New_York").unwrap();
            cx.notify();
        })
    });
    h.cx.run_until_parked();
    h.keys("tab tab");
    assert_eq!(start(&mut h), before);
    assert!(!h.read(|v| v.draft_times_stale()), "shown in the new zone");
    retype(&mut h, "6:15");
    h.keys("tab");
    assert_eq!(
        start(&mut h),
        before + jiff::Span::new().hours(1),
        "typed in the zone it is shown in"
    );
}

#[gpui::test]
fn all_day_from_a_time_field_keeps_the_keyboard(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("c tab tab alt-a");
    assert!(h.read(|v| matches!(
        v.draft.as_ref().unwrap().time,
        calzero::view::create::DraftTime::AllDay { .. }
    )));
    h.keys("alt-a");
    assert!(draft_times(&mut h).is_some_and(|t| t.0.ends_with("09:00")));
    h.keys("tab tab alt-a escape escape");
    assert!(h.read(|v| v.draft.is_none()), "Esc still reaches the form");
}

#[gpui::test]
fn an_open_form_is_never_replaced_and_a_lost_one_comes_back(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("c");
    h.cx.simulate_input("Review");
    h.keys("ctrl-k");
    assert!(h.read(|v| v.commands_menu.is_none()));
    let location = h.read(|v| v.draft.as_ref().unwrap().location.clone());
    h.cx.update(|w, cx| location.update(cx, |s, cx| s.focus(w, cx)));
    h.cx.simulate_input("Hall");
    // Dropped by Esc, and back.
    h.keys("escape escape");
    assert!(h.read(|v| v.draft.is_none()));
    h.keys("c alt-l ctrl-enter");
    let insert = next_insert(&mut h);
    assert_eq!(body(&insert)["summary"], "Review");
    assert_eq!(body(&insert)["location"], "Hall");
    // Refused by Google, and back; nothing goes by itself.
    let request = insert.request;
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.on_update(
                Update::Written {
                    request,
                    result: Err(calzero::sync::Error::NotPolled { account: ME.into() }),
                },
                cx,
            )
        })
    });
    h.cx.run_until_parked();
    assert!(h.writes().is_empty());
    h.keys("c alt-l ctrl-enter");
    assert_eq!(body(&next_insert(&mut h))["location"], "Hall");
}

#[gpui::test]
fn a_meeting_is_trimmed_once_and_a_list_takes_enter(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let view = h.view.clone();
    h.cx.update(|_, cx| {
        view.update(cx, |v, _| {
            v.prefs.start_late = 5;
            v.prefs.end_early = 5;
        })
    });
    h.keys("c tab tab tab tab tab");
    let mut times = Vec::new();
    for _ in 0..3 {
        h.cx.simulate_input("pat@example.com");
        h.keys("enter");
        times.push(draft_times(&mut h));
        h.keys("alt-x");
    }
    assert!(times[0].as_ref().is_some_and(|t| t.0.ends_with("11:20")));
    assert!(times.iter().all(|t| *t == times[0]), "{times:?}");
    h.keys("alt-r down enter");
    assert!(h.read(|v| v.draft.as_ref().unwrap().repeat) == calzero::view::panel::Repeat::Daily);
    assert!(h.writes().is_empty(), "Enter took the row, nothing else");
}

#[gpui::test]
fn a_click_on_a_person_invites_them_to_the_new_event(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let mut met = organised(
        "met",
        "2026-11-19T13:00:00+01:00",
        "2026-11-19T14:00:00+01:00",
    );
    met["attendees"] = json!([
        {"email": ME, "self": true, "organizer": true},
        {"email": "pat@example.com", "displayName": "Pat Novak"},
    ]);
    let cal = h.keys[0];
    h.store_put(cal, met);
    h.keys("c tab tab tab tab tab");
    h.cx.simulate_input("nov");
    h.cx.run_until_parked();
    click(&mut h, "draft-person-0");
    let guests = h.read(|v| v.draft.as_ref().unwrap().guests.clone());
    assert_eq!(guests.len(), 1);
    assert_eq!(guests[0].email, "pat@example.com");
    // The keyboard is still in the field; a click takes them out again.
    h.cx.simulate_input("x");
    let typed = h.read(|v| v.draft.as_ref().unwrap().guest.clone());
    let typed = h.cx.update(|_, cx| typed.read(cx).value().to_string());
    assert_eq!(typed, "x");
    click(&mut h, "draft-guest-0");
    assert!(h.read(|v| v.draft.as_ref().unwrap().guests.is_empty()));
    assert!(h.writes().is_empty());
}

#[gpui::test]
fn a_click_on_a_place_fills_the_forms_location(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("c");
    let location = h.read(|v| v.draft.as_ref().unwrap().location.clone());
    h.cx.update(|w, cx| location.update(cx, |s, cx| s.focus(w, cx)));
    h.cx.simulate_input("Rudol");
    h.cx.run_until_parked();
    let view = h.view.clone();
    h.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            let d = v.draft.as_mut().unwrap();
            d.places.list = Some(calzero::places::Suggestions::new(vec![
                calzero::places::Place {
                    name: "Rudolfinum".into(),
                    label: "POI".into(),
                    location: Some("Praha 1".into()),
                    zip: None,
                },
            ]));
            cx.notify();
        })
    });
    h.cx.run_until_parked();
    click(&mut h, "place-0");
    h.keys("ctrl-enter");
    let insert = next_insert(&mut h);
    assert_eq!(body(&insert)["location"], "Rudolfinum, Praha 1");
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
    let slot = calzero::view::create::minute_at(y, hour_px);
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
        calzero::view::create::exact_minute_at(y, hour_px),
        calzero::view::create::exact_minute_at(y2, hour_px),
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
    // ... and opens its card beside it, over the next days.
    assert!(h.read(|v| v.panel.as_ref().is_some_and(|p| p.key.id == "mine")));
    h.cx.update(|w, cx| h.view.update(cx, |v, cx| v.close_panel(w, cx)));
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
fn next_write(h: &mut Harness) -> calzero::sync::poller::Write {
    match h.commands.try_recv() {
        Ok(Command::Write(w)) => *w,
        Ok(_) => panic!("another command than a write was sent"),
        Err(_) => panic!("no write was sent"),
    }
}

/// Answers write `request` as Google would have.
fn answer(h: &mut Harness, request: u64, result: Result<(), calzero::sync::Error>) {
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
                calzero::event::EventTime::Timed { start, end, .. } => (
                    start
                        .to_zoned(TimeZone::get("Europe/Prague").unwrap())
                        .strftime("%F %H:%M")
                        .to_string(),
                    end.to_zoned(TimeZone::get("Europe/Prague").unwrap())
                        .strftime("%H:%M")
                        .to_string(),
                ),
                calzero::event::EventTime::AllDay { start, end } => {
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
    let calzero::sync::poller::WriteOp::Patch { etag, changes } = &second.op else {
        panic!("a patch: {:?}", second.op)
    };
    assert_eq!(etag.as_deref(), Some("\"v1\""));
    assert_eq!(
        changes["start"],
        json!({"dateTime": "2026-11-16T09:30:00+01:00", "timeZone": "Europe/Prague", "date": null})
    );
    assert_eq!(second.send, calzero::google::write::SendUpdates::None);
    answer(&mut h, first.request, Ok(()));
    answer(&mut h, second.request, Ok(()));

    h.keys("ctrl-z");
    let back = next_write(&mut h);
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &back.op else {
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
        Err(calzero::sync::Error::Api(
            calzero::google::ApiError::Conflict,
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
    let calzero::sync::poller::WriteOp::Delete { etag, gone } = &w.op else {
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
        calzero::google::write::SendUpdates::All,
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
        calzero::sync::poller::WriteOp::Delete { .. }
    ));
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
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
    let calzero::sync::poller::WriteOp::Series {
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
    let calzero::sync::poller::WriteOp::Series {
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
    assert_eq!(split.send, calzero::google::write::SendUpdates::None);
    assert!(h.commands.try_recv().is_err(), "nothing else");
    // Ctrl+Z joins it again.
    answer(&mut h, split.request, Ok(()));
    h.keys("ctrl-z");
    assert!(matches!(
        next_write(&mut h).op,
        calzero::sync::poller::WriteOp::Join { .. }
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

fn patch_start(w: &calzero::sync::poller::Write) -> (String, String) {
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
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
fn the_open_card_has_the_keyboard_until_it_closes(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let cal = h.keys[0];
    let mut invited = timed(
        "invited",
        "2026-11-19T13:00:00+01:00",
        "2026-11-19T14:00:00+01:00",
    );
    invited["organizer"] = json!({"email": "boss@example.com"});
    invited["attendees"] = json!([
        {"email": "boss@example.com", "organizer": true, "responseStatus": "accepted"},
        {"email": ME, "self": true, "responseStatus": "needsAction"},
    ]);
    h.store_put(cal, invited);
    h.reload();
    let at = at_hour(&mut h, "2026-11-19", 13.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    // Letters of the grid do nothing to it: the views stay.
    h.keys("1 5 u");
    assert!(h.read(|v| v.period.days().len() == 7 && v.panel.is_some()));
    h.keys("y");
    let w = h.writes().remove(0);
    assert_eq!(w.event_id, "invited");
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert!(changes.to_string().contains("accepted"));
    // Another event's card: its event, whatever else was selected.
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            let invited = v.selection.keys()[0].clone();
            v.selection.set(vec![
                invited,
                calzero::view::selection::EventKey {
                    cal,
                    id: "invited".into(),
                },
            ]);
        })
    });
    h.keys("b");
    assert_eq!(h.writes()[0].event_id, "mine");
    // In a field a letter is text.
    h.keys("t");
    h.cx.simulate_input("y");
    assert!(h.writes().is_empty());
    h.keys("secondary-z escape");
    h.keys("w");
    h.cx.simulate_input("n m");
    assert!(h.writes().is_empty(), "the description is text too");
    h.keys("secondary-a backspace escape");
    h.writes();
    // Delete is the card's event only, and the keyboard goes on.
    h.keys("delete");
    assert_eq!(h.read(|v| v.deleting[0].writes.len()), 1);
    assert_eq!(h.read(|v| v.deleting[0].writes[0].event_id.clone()), "mine");
    h.keys("ctrl-z");
    assert!(h.read(|v| v.deleting.is_empty()));
    // Closed, the letters are the grid's again.
    h.keys("escape escape m");
    assert!(h.read(|v| v.panel.is_none() && !v.period.kind().is_time_grid()));
}

/// Two events of the account's own, and the first one's card open.
fn two_and_a_card(h: &mut Harness) -> gpui::Point<gpui::Pixels> {
    h.activate();
    let cal = h.keys[0];
    h.store_put(
        cal,
        timed(
            "other",
            "2026-11-19T13:00:00+01:00",
            "2026-11-19T14:00:00+01:00",
        ),
    );
    h.reload();
    let mine = at_hour(h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    assert_eq!(card(h).as_deref(), Some("mine"));
    h.writes();
    at_hour(h, "2026-11-19", 13.5)
}

fn card(h: &mut Harness) -> Option<String> {
    h.read(|v| v.panel.as_ref().map(|p| p.key.id.clone()))
}

#[gpui::test]
fn turning_to_another_event_leaves_the_card(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let other = two_and_a_card(&mut h);
    // Dragged away: no card, and Delete is the dragged one.
    let to = at_hour(&mut h, "2026-11-20", 13.5);
    drag(&mut h, other, to, gpui::Modifiers::none());
    h.cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(card(&mut h), None);
    assert_eq!(h.writes().len(), 1);
    h.keys("delete");
    assert_eq!(
        h.read(|v| v.deleting[0].writes[0].event_id.clone()),
        "other"
    );
}

#[gpui::test]
fn a_press_in_the_month_is_never_the_cards_event(cx: &mut TestAppContext) {
    let mut h = open(cx);
    two_and_a_card(&mut h);
    let (cal, view) = (h.keys[0], h.view.clone());
    let other = calzero::view::selection::EventKey {
        cal,
        id: "other".into(),
    };
    let press = |count: usize| gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        click_count: count,
        ..Default::default()
    };
    for count in 1..=2 {
        let key = other.clone();
        h.cx.update(|w, cx| view.update(cx, |v, cx| v.event_press(key, &press(count), w, cx)));
        h.cx.run_until_parked();
        assert_eq!(card(&mut h), (count == 2).then(|| "other".to_owned()));
    }
    h.keys("delete");
    assert_eq!(
        h.read(|v| v.deleting[0].writes[0].event_id.clone()),
        "other"
    );
}

#[gpui::test]
fn what_was_refused_is_corrected_in_its_field(cx: &mut TestAppContext) {
    let mut h = open(cx);
    two_and_a_card(&mut h);
    h.keys("s secondary-a");
    h.cx.simulate_input("9:3o");
    h.keys("enter backspace");
    h.cx.simulate_input("5");
    let start = h.read(|v| v.panel.as_ref().unwrap().start.clone());
    let start = h.cx.update(|_, cx| start.read(cx).value().to_string());
    assert_eq!(start, "9:35", "the keyboard stayed in the field");
    assert!(h.read(|v| v.deleting.is_empty()));
    h.keys("enter");
    assert_eq!(h.writes().len(), 1);
    // Nobody known: the next letters are still the guest's name.
    h.keys("p");
    h.cx.simulate_input("jan");
    h.keys("enter");
    h.cx.simulate_input("any");
    assert!(h.writes().is_empty());
    let guest = h.read(|v| v.panel.as_ref().unwrap().guest.clone());
    let guest = h.cx.update(|_, cx| guest.read(cx).value().to_string());
    assert_eq!(guest, "janany");
    // One added: after the question comes the next.
    h.keys("secondary-a");
    h.cx.simulate_input("pat@example.com");
    h.keys("enter");
    assert!(h.read(|v| v.ask.is_some()));
    h.keys("enter");
    h.writes();
    h.cx.simulate_input("any");
    assert!(h.writes().is_empty());
}

#[gpui::test]
fn letters_step_in_an_open_list_and_a_held_key_writes_once(cx: &mut TestAppContext) {
    let mut h = open(cx);
    two_and_a_card(&mut h);
    h.keys("r j k j y n delete");
    assert!(h.read(|v| v.panel.as_ref().unwrap().picker.is_some()));
    assert!(h.writes().is_empty() && h.read(|v| v.deleting.is_empty()));
    h.keys("escape b b b");
    assert_eq!(h.writes().len(), 1, "held down");
}

#[gpui::test]
fn the_right_click_menu_gives_the_keyboard_back_to_the_card(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let other = two_and_a_card(&mut h);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    let cal = h.keys[0];
    let right = |h: &mut Harness, id: &str, at| {
        let key = calzero::view::selection::EventKey { cal, id: id.into() };
        let view = h.view.clone();
        h.cx.update(|w, cx| view.update(cx, |v, cx| v.open_event_menu(key, at, w, cx)));
        h.cx.run_until_parked();
    };
    right(&mut h, "mine", mine);
    assert_eq!(
        h.read(|v| (
            v.menu.is_some(),
            v.panel.is_some(),
            v.selection.keys().len()
        )),
        (true, true, 1)
    );
    h.keys("escape m");
    assert!(
        h.read(|v| v.period.kind().is_time_grid()),
        "M is the card's"
    );
    right(&mut h, "other", other);
    assert_eq!(card(&mut h), None);
    h.keys("escape m");
    assert!(h.read(|v| !v.period.kind().is_time_grid()));
}

#[gpui::test]
fn a_docked_card_leaves_the_keyboard_and_more_events_close_a_floating_one(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    assert!(h.read(|v| v.panel.is_some()));
    h.cx.simulate_click(mine, gpui::Modifiers::control());
    assert!(h.read(|v| v.panel.is_none()));
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.prefs.panel_docked = true));
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    assert!(h.read(|v| v.panel.is_some()));
    h.keys("m");
    assert!(h.read(|v| !v.period.kind().is_time_grid()));
}

#[gpui::test]
fn the_panel_docks_and_floats_from_the_keyboard(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.cx.run_until_parked();
    let floating = h.cx.debug_bounds("event-panel-card").expect("the card");
    // From a field: it keeps the keyboard, both ways.
    h.keys("e t");
    h.keys("ctrl-shift-b");
    assert!(h.read(|v| v.prefs.panel_docked && v.panel.is_some()));
    let docked = h.cx.debug_bounds("event-panel-card").expect("the panel");
    assert!(docked.origin.x > floating.origin.x);
    h.keys("ctrl-shift-b");
    assert!(h.read(|v| !v.prefs.panel_docked));
    h.cx.simulate_input("typed");
    let title = h.cx.update(|_, cx| {
        let v = h.view.read(cx);
        v.panel.as_ref().unwrap().title.read(cx).value().to_string()
    });
    assert!(title.contains("typed"), "the title has it: {title}");
    // From the days beside a docked panel: floating, it has the keyboard.
    h.cx.update(|w, cx| {
        h.view.update(cx, |v, cx| {
            v.prefs.panel_docked = true;
            w.focus(&v.grid_focus(), cx);
        })
    });
    h.cx.run_until_parked();
    h.keys("ctrl-shift-b");
    assert!(h.cx.update(|w, cx| {
        let v = h.view.read(cx);
        v.panel.as_ref().unwrap().focus.is_focused(w)
    }));
    // In the command menu, with its key.
    h.keys("ctrl-k");
    h.cx.simulate_input("dock or float");
    h.cx.run_until_parked();
    let (found, keys) = h.read(|v| {
        let m = v.commands_menu.as_ref().unwrap();
        let e = &m.entries[m.shown[0]];
        (e.title.clone(), e.keys.clone())
    });
    assert_eq!(found, "Dock or float the event panel");
    assert!(!keys.is_empty());
}

#[gpui::test]
fn docking_leaves_the_keyboard_where_it_belongs(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;
    let mut h = open(cx);
    let _asks = lookups(&mut h);
    h.activate();
    let on_grid = |h: &mut Harness| {
        h.cx.update(|w, cx| h.view.read(cx).grid_focus().is_focused(w))
    };
    let on_card = |h: &mut Harness| {
        h.cx.update(|w, cx| {
            let v = h.view.read(cx);
            v.panel.as_ref().is_some_and(|p| p.focus.is_focused(w))
        })
    };
    // None open: the next one's place, said.
    h.keys("ctrl-shift-b");
    assert!(h.read(|v| v.prefs.panel_docked && v.status.notice.is_some()));
    h.keys("ctrl-shift-b");
    // The card gives the keyboard back as it docks, and takes it floating.
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(on_card(&mut h));
    h.keys("ctrl-shift-b");
    assert!(on_grid(&mut h));
    h.keys("ctrl-shift-b");
    assert!(on_card(&mut h));
    // An open list keeps it.
    h.keys("e c");
    h.keys("ctrl-shift-b");
    assert!(on_card(&mut h) && h.read(|v| v.panel.as_ref().unwrap().picker.is_some()));
    h.keys("escape");
    // Docked on one event with another selected: floating, the selected one.
    h.cx.update(|w, cx| h.view.update(cx, |v, cx| w.focus(&v.grid_focus(), cx)));
    h.cx.run_until_parked();
    h.keys("n");
    let selected = h.read(|v| v.selection.keys().to_vec());
    assert_eq!(selected.len(), 1);
    assert!(h.read(|v| v.panel.as_ref().unwrap().key != selected[0]));
    h.keys("ctrl-shift-b");
    assert!(h.read(|v| v.panel.as_ref().unwrap().key == selected[0]));
    assert!(on_card(&mut h));
    // With several selected it closes.
    h.keys("ctrl-shift-b");
    h.keys("ctrl-a");
    h.keys("ctrl-shift-b");
    assert!(h.read(|v| v.panel.is_none() && !v.prefs.panel_docked));
    // From another field, by the command menu: the field keeps it.
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.prefs.panel_docked = true));
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.cx.run_until_parked();
    h.keys("f");
    h.keys("ctrl-k");
    h.cx.simulate_input("dock or float");
    h.cx.run_until_parked();
    h.keys("enter");
    assert!(h.read(|v| !v.prefs.panel_docked && v.panel.is_some()));
    assert!(h.cx.update(|w, cx| {
        let v = h.view.read(cx);
        v.people
            .side
            .as_ref()
            .unwrap()
            .input
            .focus_handle(cx)
            .is_focused(w)
    }));
    assert!(h.writes().is_empty());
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
        calzero::sync::poller::WriteOp::Delete { .. }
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
    assert_eq!(pasted.send, calzero::google::write::SendUpdates::None);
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
    assert_eq!(w.send, calzero::google::write::SendUpdates::All);
    // The guests were told: taking it back asks whether to tell them.
    h.keys("ctrl-z");
    assert!(h.read(|v| v.ask.is_some()));
    assert!(h.commands.try_recv().is_err());
    h.keys("enter");
    let back = next_write(&mut h);
    assert_eq!(
        back.send,
        calzero::google::write::SendUpdates::None,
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
        Err(calzero::sync::Error::Api(
            calzero::google::ApiError::Conflict,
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
    let calzero::sync::poller::WriteOp::Patch { changes, etag } = &w.op else {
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
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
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
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(changes["attendees"].as_array().unwrap().len(), 1);
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);

    // The next guest could follow. Esc leaves a field, then closes the
    // panel.
    h.keys("escape e l escape");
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
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(changes["attendees"][1]["responseStatus"], "accepted");
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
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

// ── people: guest suggestions, answers with a note, Meet with ──────────

/// An event the account organises under its own address, so that a first
/// guest brings the organiser onto the list.
fn organised(id: &str, start: &str, end: &str) -> Value {
    let mut e = timed(id, start, end);
    e["organizer"] = json!({"email": ME, "self": true});
    e
}

/// Stores a meeting with Anna Novak in the primary calendar, so that she
/// is someone the user has met, and an event of the account's own with
/// no guests on Thursday 10:00; returns the point to click on the latter.
fn met_anna(h: &mut Harness) -> gpui::Point<gpui::Pixels> {
    let mut with_anna = organised(
        "with-anna",
        "2026-11-19T14:00:00+01:00",
        "2026-11-19T15:00:00+01:00",
    );
    with_anna["attendees"] = json!([
        {"email": ME, "self": true, "organizer": true, "responseStatus": "accepted"},
        {"email": "anna.novak@example.com", "displayName": "Anna Novak"},
    ]);
    let solo = organised(
        "solo",
        "2026-11-19T10:00:00+01:00",
        "2026-11-19T11:00:00+01:00",
    );
    let cal = h.keys[0];
    h.store_put(cal, with_anna);
    h.store_put(cal, solo);
    h.reload();
    at_hour(h, "2026-11-19", 10.5)
}

/// The guest list of a patch.
fn attendees_of(w: &calzero::sync::poller::Write) -> Vec<Value> {
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch: {:?}", w.op)
    };
    changes["attendees"].as_array().cloned().unwrap_or_default()
}

fn guest_of<'a>(list: &'a [Value], email: &str) -> Option<&'a Value> {
    list.iter().find(|a| a["email"] == email)
}

#[gpui::test]
fn a_guest_typed_in_part_is_completed_from_the_people_the_user_has_met(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let solo = met_anna(&mut h);
    h.cx.simulate_click(solo, gpui::Modifiers::none());
    h.keys("enter e p");
    h.cx.simulate_input("ann");
    h.cx.run_until_parked();
    let shown: Vec<String> = h.read(|v| {
        v.people
            .search
            .as_ref()
            .map(|s| s.shown.iter().map(|f| f.email.clone()).collect())
            .unwrap_or_default()
    });
    assert_eq!(shown, ["anna.novak@example.com"], "read from the store");

    // Enter takes the suggestion; the guests are asked about, nobody is
    // e-mailed unless chosen.
    h.keys("enter");
    assert!(h.read(|v| v.ask.as_ref().is_some_and(|a| a.guests)));
    assert!(h.commands.try_recv().is_err(), "nothing before the answer");
    h.keys("enter");
    let w = next_write(&mut h);
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    assert_eq!(w.event_id, "solo");
    let list = attendees_of(&w);
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(
        guest_of(&list, "anna.novak@example.com").map(|a| a["displayName"].clone()),
        Some(json!("Anna Novak")),
        "with the name the user knows her by"
    );
    assert!(
        guest_of(&list, ME).is_some_and(|a| a["organizer"] == true),
        "the organiser is on the list too: {list:?}"
    );
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    let request = &changes["conferenceData"]["createRequest"];
    assert_eq!(request["conferenceSolutionKey"]["type"], "hangoutsMeet");
    assert!(
        request["requestId"].as_str().is_some_and(|r| !r.is_empty()),
        "the first guest brings a Meet call: {changes}"
    );
}

#[gpui::test]
fn a_full_address_nobody_suggests_is_invited_as_typed(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let solo = met_anna(&mut h);
    h.cx.simulate_click(solo, gpui::Modifiers::none());
    h.keys("enter e p");
    h.cx.simulate_input("zed@elsewhere.example");
    h.cx.run_until_parked();
    assert!(
        h.read(|v| v.people.search.as_ref().is_some_and(|s| s.shown.is_empty())),
        "nobody matches"
    );
    h.keys("enter enter");
    let w = next_write(&mut h);
    let list = attendees_of(&w);
    assert_eq!(
        guest_of(&list, "zed@elsewhere.example"),
        Some(&json!({"email": "zed@elsewhere.example"})),
        "no name made up for it: {list:?}"
    );
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
}

#[gpui::test]
fn text_that_is_nobody_and_no_address_invites_no_one(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let solo = met_anna(&mut h);
    h.cx.simulate_click(solo, gpui::Modifiers::none());
    h.keys("enter e p");
    h.cx.simulate_input("qqq");
    h.cx.run_until_parked();
    h.keys("enter");
    assert!(h.read(|v| v.ask.is_none()), "nothing to ask about");
    assert!(h.commands.try_recv().is_err());
    assert!(
        h.read(|v| v.status.write_errors.get("event").cloned())
            .is_some_and(|e| e.contains("qqq")),
        "it says why"
    );
}

#[gpui::test]
fn an_answer_with_a_note_goes_on_the_accounts_own_entry(cx: &mut TestAppContext) {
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
    h.store_put(cal, invite);
    h.reload();
    let at = at_hour(&mut h, "2026-11-20", 11.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("e shift-y");
    assert!(h.read(|v| v.panel.is_some()), "the panel opens");
    assert!(
        h.commands.try_recv().is_err(),
        "nothing is sent before Enter"
    );
    assert_eq!(
        h.read(|v| v.panel.as_ref().and_then(|p| p.note_for)),
        Some("accepted")
    );

    // The keys are text in the note field.
    h.cx.simulate_input("Running 10 min late");
    h.cx.run_until_parked();
    h.keys("enter");
    let w = next_write(&mut h);
    assert_eq!((w.calendar, w.event_id.as_str()), (cal, "invite"));
    let list = attendees_of(&w);
    let me = guest_of(&list, ME).expect("the account's entry");
    assert_eq!(me["responseStatus"], "accepted");
    assert_eq!(me["comment"], "Running 10 min late");
    assert_eq!(
        guest_of(&list, "boss@example.com").map(|a| a["responseStatus"].clone()),
        Some(json!("accepted")),
        "the organiser's entry is untouched"
    );
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    assert!(h.commands.try_recv().is_err(), "one write");
}

#[gpui::test]
fn declining_with_a_note_asks_no_one_to_be_told(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mut invite = timed(
        "invite",
        "2026-11-20T11:00:00+01:00",
        "2026-11-20T12:00:00+01:00",
    );
    invite["organizer"] = json!({"email": "boss@example.com"});
    invite["attendees"] = json!([
        {"email": "boss@example.com", "organizer": true},
        {"email": ME, "self": true, "responseStatus": "needsAction"},
    ]);
    let cal = h.keys[0];
    h.store_put(cal, invite);
    h.reload();
    let at = at_hour(&mut h, "2026-11-20", 11.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("e shift-n");
    h.cx.simulate_input("Clash with the offsite");
    h.cx.run_until_parked();
    h.keys("enter");
    let w = next_write(&mut h);
    let list = attendees_of(&w);
    let me = guest_of(&list, ME).expect("the account's entry");
    assert_eq!(me["responseStatus"], "declined");
    assert_eq!(me["comment"], "Clash with the offsite");
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
}

/// Stands in for the account's lookup workers; what the view asks of
/// them comes out of the returned receiver.
fn lookups(h: &mut Harness) -> Receiver<calzero::lookup::Ask> {
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.fake_lookups(ME)))
}

/// The newest free/busy question among what was asked.
fn last_free_busy(asks: &Receiver<calzero::lookup::Ask>) -> (u64, Vec<String>) {
    let mut last = None;
    while let Ok(ask) = asks.try_recv() {
        if let calzero::lookup::Ask::FreeBusy { id, emails, .. } = ask {
            last = Some((id, emails));
        }
    }
    last.expect("a free/busy question was asked")
}

fn answer_busy(h: &mut Harness, id: u64, busy: Vec<calzero::people::Busy>) {
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.on_answer(
                calzero::lookup::Answer::Busy {
                    id,
                    account: ME.into(),
                    result: Ok(busy),
                },
                cx,
            )
        })
    });
    h.cx.run_until_parked();
}

fn instant(text: &str) -> Timestamp {
    text.parse().expect("an instant")
}

#[gpui::test]
fn meet_with_suggests_times_everyone_is_free_and_creates_the_event_with_invitations(
    cx: &mut TestAppContext,
) {
    let mut h = open(cx);
    let asks = lookups(&mut h);
    h.keys("f");
    assert!(h.read(|v| v.people.side.is_some()), "the side panel opens");
    // The user's own time comes from the store, not from Google.
    assert!(
        std::iter::from_fn(|| asks.try_recv().ok()).next().is_none(),
        "nothing is asked before someone is picked"
    );

    // The first person's domain picks the account that asks.
    h.cx.simulate_input("pat@example.com");
    h.cx.run_until_parked();
    h.keys("enter");
    assert_eq!(
        h.read(|v| v.people.side.as_ref().map(|s| s.people.len())),
        Some(1)
    );
    let (id, emails) = last_free_busy(&asks);
    assert_eq!(emails, ["pat@example.com"]);

    // Pat is busy on Wednesday from 11:00 to 17:00 and on Thursday morning.
    let busy = vec![
        (
            instant("2026-11-18T11:00:00+01:00"),
            instant("2026-11-18T17:00:00+01:00"),
        ),
        (
            instant("2026-11-19T09:00:00+01:00"),
            instant("2026-11-19T12:00:00+01:00"),
        ),
    ];
    answer_busy(
        &mut h,
        id,
        vec![calzero::people::Busy {
            email: "pat@example.com".into(),
            busy: busy.clone(),
            known: true,
        }],
    );
    let slots = h.read(|v| {
        v.people
            .side
            .as_ref()
            .map(|s| s.slots.clone())
            .unwrap_or_default()
    });
    assert!(!slots.is_empty(), "there are times");
    let now = instant("2026-11-18T10:00:00Z");
    for slot in &slots {
        assert!(slot.start >= now, "none in the past: {slot:?}");
        assert!(slot.busy.is_empty(), "everyone is free: {slot:?}");
        assert!(
            busy.iter().all(|(s, e)| slot.end <= *s || slot.start >= *e),
            "{slot:?} is over Pat's busy time"
        );
    }
    let first = slots[0].clone();

    // Enter with nothing typed opens a draft at the first time, with Pat.
    h.keys("enter");
    assert!(h.read(|v| v.people.side.is_none()), "the panel closes");
    let guests: Vec<String> = h.read(|v| {
        v.draft
            .as_ref()
            .map(|d| d.guests.iter().map(|g| g.email.clone()).collect())
            .unwrap_or_default()
    });
    assert_eq!(guests, ["pat@example.com"]);
    let times = h.read(|v| {
        v.draft.as_ref().and_then(|d| match &d.time {
            calzero::view::create::DraftTime::Timed { start, end } => {
                Some((start.timestamp(), end.timestamp()))
            }
            calzero::view::create::DraftTime::AllDay { .. } => None,
        })
    });
    assert_eq!(times, Some((first.start, first.end)));
    assert!(h.commands.try_recv().is_err(), "nothing sent yet");

    // Naming it asks about the invitations first; they are e-mailed only
    // when chosen.
    h.cx.simulate_input("Planning");
    h.keys("enter");
    assert!(h.commands.try_recv().is_err(), "asked first");
    assert!(h.read(|v| {
        v.ask
            .as_ref()
            .is_some_and(|a| matches!(a.asked, super::ask::Asked::Invite(_)) && !a.notify)
    }));
    h.keys("s enter");
    let insert = next_insert(&mut h);
    assert_eq!(insert.send, calzero::google::write::SendUpdates::All);
    assert_eq!(insert.account, ME);
    assert_eq!(insert.calendar, h.keys[0]);
    let event = body(&insert);
    assert_eq!(event["summary"], "Planning");
    assert_eq!(
        event["attendees"],
        json!([
            {"email": ME, "organizer": true, "responseStatus": "accepted"},
            {"email": "pat@example.com"},
        ])
    );
    assert_eq!(
        event["conferenceData"]["createRequest"]["conferenceSolutionKey"]["type"],
        "hangoutsMeet"
    );
    assert!(h.read(|v| v.draft.is_none() && v.people.overlay.is_none()));
    assert_eq!(h.read(|v| v.pending.len()), 1);
}

#[gpui::test]
fn the_invitations_of_a_new_meeting_are_not_sent_when_the_question_is_dropped(
    cx: &mut TestAppContext,
) {
    let mut h = open(cx);
    let asks = lookups(&mut h);
    h.keys("f");
    h.cx.simulate_input("pat@example.com");
    h.cx.run_until_parked();
    h.keys("enter");
    let (id, _) = last_free_busy(&asks);
    answer_busy(
        &mut h,
        id,
        vec![
            calzero::people::Busy {
                email: "pat@example.com".into(),
                busy: Vec::new(),
                known: true,
            },
            calzero::people::Busy {
                email: ME.into(),
                busy: Vec::new(),
                known: true,
            },
        ],
    );
    h.keys("enter");
    h.cx.simulate_input("Planning");
    h.keys("enter escape");
    assert!(h.read(|v| v.ask.is_none()));
    assert!(h.commands.try_recv().is_err(), "Esc sends nothing");
    assert!(h.read(|v| v.pending.is_empty()));
}

#[gpui::test]
fn meet_with_says_so_when_no_account_can_look_people_up(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("f");
    assert!(h.read(|v| v.people.side.is_none()));
    assert!(
        h.read(|v| v.status.notice.clone())
            .is_some_and(|n| n.contains("nobody's time can be read")),
        "it says why"
    );
}

#[gpui::test]
fn e_f_lays_the_guests_busy_times_over_the_grid_and_escape_takes_them_off(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let asks = lookups(&mut h);
    let mut meeting = organised(
        "meeting",
        "2026-11-19T13:00:00+01:00",
        "2026-11-19T14:00:00+01:00",
    );
    meeting["attendees"] = json!([
        {"email": ME, "self": true, "organizer": true},
        {"email": "guest@example.com", "displayName": "Guest"},
        {"email": "other@example.com"},
    ]);
    let cal = h.keys[0];
    h.store_put(cal, meeting);
    h.reload();
    let at = at_hour(&mut h, "2026-11-19", 13.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("e f");
    let (id, emails) = last_free_busy(&asks);
    assert_eq!(
        emails,
        ["guest@example.com", "other@example.com"],
        "the guests, not the account itself"
    );
    assert!(h.read(|v| {
        v.people
            .overlay
            .as_ref()
            .is_some_and(|o| o.lanes.iter().all(|l| l.loading))
    }));

    answer_busy(
        &mut h,
        id,
        vec![
            calzero::people::Busy {
                email: "guest@example.com".into(),
                busy: vec![(
                    instant("2026-11-19T12:30:00+01:00"),
                    instant("2026-11-19T13:30:00+01:00"),
                )],
                known: true,
            },
            calzero::people::Busy {
                email: "other@example.com".into(),
                busy: Vec::new(),
                known: false,
            },
        ],
    );
    let (spans, unknown, loading) = h.read(|v| {
        let o = v.people.overlay.as_ref().expect("the overlay");
        (
            o.lanes.iter().map(|l| l.spans.len()).collect::<Vec<_>>(),
            o.lanes.iter().map(|l| l.unknown).collect::<Vec<_>>(),
            o.lanes.iter().any(|l| l.loading),
        )
    });
    assert_eq!(spans, [1, 0]);
    assert_eq!(unknown, [false, true], "an unshared calendar says so");
    assert!(!loading);
    // Drawn on Thursday, in its person's lane of two.
    let drawn = h.read(|v| v.overlay_on(date(2026, 11, 19)));
    assert_eq!(drawn.len(), 1);
    assert_eq!(
        (drawn[0].lane, drawn[0].lanes, drawn[0].start, drawn[0].end),
        (0, 2, 12 * 60 + 30, 13 * 60 + 30)
    );
    assert!(h.read(|v| v.overlay_on(date(2026, 11, 18)).is_empty()));

    // Esc closes the card, then, on the grid, hides it; the selection stays.
    h.keys("escape");
    assert!(h.read(|v| v.panel.is_none() && v.people.overlay.is_some()));
    h.keys("escape");
    assert!(h.read(|v| v.people.overlay.is_none()));
    assert_eq!(selected(&mut h), ["meeting"]);
    assert!(h.commands.try_recv().is_err(), "reads only");
}

#[gpui::test]
fn e_f_on_an_event_without_guests_only_says_so(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let asks = lookups(&mut h);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("e f");
    assert!(h.read(|v| v.people.overlay.is_none()));
    assert!(asks.try_recv().is_err(), "nobody to ask about");
    assert!(
        h.read(|v| v.status.notice.clone())
            .is_some_and(|n| n.contains("no other guests"))
    );
}

/// The keyboard goes to the grid, where `Ctrl+Z` is bound.
fn to_grid(h: &mut Harness) {
    h.cx.update(|window, cx| {
        let focus = h.view.read(cx).grid_focus();
        window.focus(&focus, cx);
    });
    h.cx.run_until_parked();
}

/// An invitation to `id` from someone else, which the account has not
/// answered (`status`) yet.
fn invitation(id: &str, start: &str, end: &str, status: &str) -> Value {
    let mut e = timed(id, start, end);
    e["organizer"] = json!({"email": "boss@example.com"});
    e["attendees"] = json!([
        {"email": "boss@example.com", "organizer": true, "responseStatus": "accepted"},
        {"email": ME, "self": true, "responseStatus": status},
    ]);
    e
}

fn patch_changes(w: &calzero::sync::poller::Write) -> &Value {
    match &w.op {
        calzero::sync::poller::WriteOp::Patch { changes, .. } => changes,
        other => panic!("not a patch: {other:?}"),
    }
}

/// The primary calendar's list entry as Google sends it for an account
/// whose calendars have no Google Meet: no `conferenceProperties`.
fn without_meet(h: &mut Harness) {
    let plain = CalendarEntry::from_google(json!({
        "id": ME, "summary": ME, "accessRole": "owner", "selected": true,
        "primary": true, "timeZone": "Europe/Prague",
    }))
    .expect("a calendar entry");
    h.library.with_store_mut(|s| {
        s.replace_calendar_list(ME, &[plain, entry("team")])
            .expect("calendars")
    });
    h.reload();
    assert!(
        h.read(|v| v
            .row(v.snapshot.rows[0].key)
            .is_some_and(|r| !r.allows_meet)),
        "the primary calendar allows no Meet now"
    );
}

#[gpui::test]
fn undo_of_the_first_guest_restores_the_guests_and_takes_the_meet_call_off(
    cx: &mut TestAppContext,
) {
    let mut h = open(cx);
    let own = json!([{"email": ME, "self": true, "organizer": true, "responseStatus": "accepted"}]);
    let mut lonely = organised(
        "lonely",
        "2026-11-19T10:00:00+01:00",
        "2026-11-19T11:00:00+01:00",
    );
    lonely["attendees"] = own.clone();
    let cal = h.keys[0];
    h.store_put(cal, lonely);
    h.reload();
    let at = at_hour(&mut h, "2026-11-19", 10.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("enter e p");
    h.cx.simulate_input("ann@example.com");
    h.keys("enter");
    assert!(h.read(|v| v.ask.is_some()), "the guests are asked about");
    h.keys("enter");
    let sent = next_write(&mut h);
    assert_eq!(sent.send, calzero::google::write::SendUpdates::None);
    assert!(
        patch_changes(&sent)["conferenceData"]["createRequest"].is_object(),
        "the first guest brought a Meet call"
    );
    answer(&mut h, sent.request, Ok(()));

    // Nobody was e-mailed, so there is nothing to ask: it goes back at once.
    to_grid(&mut h);
    h.keys("ctrl-z");
    assert!(h.read(|v| v.ask.is_none()), "no question for a quiet step");
    let back = next_write(&mut h);
    assert_eq!(back.event_id, "lonely");
    assert_eq!(back.send, calzero::google::write::SendUpdates::None);
    assert_eq!(
        patch_changes(&back),
        &json!({"attendees": own, "conferenceData": null}),
        "the guests as they were, and no call"
    );
    assert!(h.commands.try_recv().is_err(), "one write");
}

#[gpui::test]
fn undo_of_a_meeting_made_with_invitations_asks_again_and_deletes_it_telling_no_one(
    cx: &mut TestAppContext,
) {
    let mut h = open(cx);
    let asks = lookups(&mut h);
    h.keys("f");
    h.cx.simulate_input("pat@example.com");
    h.cx.run_until_parked();
    h.keys("enter");
    let (id, _) = last_free_busy(&asks);
    answer_busy(
        &mut h,
        id,
        vec![calzero::people::Busy {
            email: "pat@example.com".into(),
            busy: Vec::new(),
            known: true,
        }],
    );
    h.keys("enter");
    h.cx.simulate_input("Planning");
    h.keys("enter s enter");
    let insert = next_insert(&mut h);
    assert_eq!(insert.send, calzero::google::write::SendUpdates::All);
    answer(&mut h, insert.request, Ok(()));

    // Pat was e-mailed an invitation: taking the meeting back asks whether
    // to tell Pat, and off is the default.
    to_grid(&mut h);
    h.keys("ctrl-z");
    assert!(h.commands.try_recv().is_err(), "asked first");
    assert!(h.read(|v| {
        v.ask
            .as_ref()
            .is_some_and(|a| matches!(a.asked, super::ask::Asked::Undo(_)) && !a.notify)
    }));
    h.keys("enter");
    let gone = next_write(&mut h);
    assert_eq!(gone.event_id, insert.event_id, "the event just made");
    assert!(matches!(
        gone.op,
        calzero::sync::poller::WriteOp::Delete { .. }
    ));
    assert_eq!(gone.send, calzero::google::write::SendUpdates::None);
    assert!(h.commands.try_recv().is_err(), "one write");
}

#[gpui::test]
fn the_question_names_who_is_invited_or_removed_and_whether_a_call_comes_with_them(
    cx: &mut TestAppContext,
) {
    let mut h = open(cx);
    let solo = met_anna(&mut h);
    h.cx.simulate_click(solo, gpui::Modifiers::none());
    h.keys("enter e p");
    h.cx.simulate_input("ann");
    h.cx.run_until_parked();
    h.keys("enter");
    assert_eq!(
        h.read(|v| v.ask.as_ref().and_then(|a| a.detail.clone())),
        Some("Invite Anna Novak <anna.novak@example.com>, with Google Meet".into()),
        "the first guest brings a call, and the person is named as the user knows them"
    );
    h.keys("escape");
    assert!(h.commands.try_recv().is_err());

    // Removing a guest names the address.
    h.keys("escape escape");
    let with_anna = at_hour(&mut h, "2026-11-19", 14.5);
    h.cx.simulate_click(with_anna, gpui::Modifiers::none());
    h.keys("enter");
    let index = h.read(|v| {
        v.panel
            .as_ref()
            .and_then(|p| {
                p.details
                    .guests
                    .iter()
                    .position(|g| g.email == "anna.novak@example.com")
            })
            .expect("Anna on the panel's list")
    });
    h.cx.update(|window, cx| {
        h.view.update(cx, |v, cx| {
            v.panel_action(super::panel::PanelAction::RemoveGuest(index), window, cx)
        })
    });
    h.cx.run_until_parked();
    assert_eq!(
        h.read(|v| v.ask.as_ref().map(|a| (a.guests, a.detail.clone()))),
        Some((true, Some("Remove anna.novak@example.com".into())))
    );
}

#[gpui::test]
fn the_question_of_a_new_meeting_lists_its_guests(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let asks = lookups(&mut h);
    h.keys("f");
    for who in ["pat@example.com", "kim@example.com"] {
        h.cx.simulate_input(who);
        h.cx.run_until_parked();
        h.keys("enter");
    }
    let (id, emails) = last_free_busy(&asks);
    assert_eq!(emails, ["pat@example.com", "kim@example.com"]);
    answer_busy(
        &mut h,
        id,
        emails
            .iter()
            .map(|email| calzero::people::Busy {
                email: email.clone(),
                busy: Vec::new(),
                known: true,
            })
            .collect(),
    );
    h.keys("enter");
    h.cx.simulate_input("Planning");
    h.keys("enter");
    assert_eq!(
        h.read(|v| v.ask.as_ref().and_then(|a| a.detail.clone()))
            .and_then(|d| d.split_once(" · ").map(|(_, rest)| rest.to_owned())),
        Some("me@example.com · Invite pat@example.com, kim@example.com, with Google Meet".into()),
        "the organiser is not among the invited (after the time)"
    );
}

#[gpui::test]
fn a_calendar_without_google_meet_gets_no_call_with_its_first_guest_and_e_j_says_why(
    cx: &mut TestAppContext,
) {
    let mut h = open(cx);
    let solo = met_anna(&mut h);
    without_meet(&mut h);
    h.cx.simulate_click(solo, gpui::Modifiers::none());
    h.keys("enter e p");
    h.cx.simulate_input("ann");
    h.cx.run_until_parked();
    h.keys("enter");
    assert_eq!(
        h.read(|v| v.ask.as_ref().and_then(|a| a.detail.clone())),
        Some("Invite Anna Novak <anna.novak@example.com>".into()),
        "no call is promised"
    );
    h.keys("enter");
    let w = next_write(&mut h);
    assert!(
        patch_changes(&w).get("conferenceData").is_none(),
        "Google refuses a whole change with a call the calendar cannot have: {w:?}"
    );
    assert_eq!(attendees_of(&w).len(), 2);
    answer(&mut h, w.request, Ok(()));

    // E J adds a call by hand: it sends nothing and says why.
    h.keys("escape escape");
    let at = at_hour(&mut h, "2026-11-19", 10.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("e j");
    assert!(h.commands.try_recv().is_err(), "nothing sent");
    assert!(
        h.read(|v| v.status.write_errors.get("event").cloned())
            .is_some_and(|e| e.contains("Google Meet")),
        "it says why"
    );
}

#[gpui::test]
fn a_note_without_an_answer_to_an_invitation_sends_nothing_and_says_so(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    h.store_put(
        cal,
        invitation(
            "invite",
            "2026-11-20T11:00:00+01:00",
            "2026-11-20T12:00:00+01:00",
            "needsAction",
        ),
    );
    h.reload();
    let at = at_hour(&mut h, "2026-11-20", 11.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("enter");
    h.cx.update(|window, cx| {
        // The pen opens the note field.
        h.view.update(cx, |v, _| {
            if let Some(p) = &mut v.panel {
                p.note_open = true;
            }
        });
        let note = h
            .view
            .read(cx)
            .panel
            .as_ref()
            .expect("the panel")
            .note
            .clone();
        note.update(cx, |s, cx| s.focus(window, cx));
    });
    h.cx.simulate_input("Running late");
    h.cx.run_until_parked();
    h.keys("enter");
    assert!(h.commands.try_recv().is_err(), "an answer is never made up");
    assert!(
        h.read(|v| v.status.write_errors.get("event").cloned())
            .is_some_and(|e| e.contains("answer first")),
        "it says why"
    );
}

#[gpui::test]
fn a_note_goes_with_the_answer_given_before(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    h.store_put(
        cal,
        invitation(
            "invite",
            "2026-11-20T11:00:00+01:00",
            "2026-11-20T12:00:00+01:00",
            "tentative",
        ),
    );
    h.reload();
    let at = at_hour(&mut h, "2026-11-20", 11.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("enter");
    h.cx.update(|window, cx| {
        // The pen opens the note field.
        h.view.update(cx, |v, _| {
            if let Some(p) = &mut v.panel {
                p.note_open = true;
            }
        });
        let note = h
            .view
            .read(cx)
            .panel
            .as_ref()
            .expect("the panel")
            .note
            .clone();
        note.update(cx, |s, cx| s.focus(window, cx));
    });
    h.cx.simulate_input("Probably there");
    h.cx.run_until_parked();
    h.keys("enter");
    let w = next_write(&mut h);
    let list = attendees_of(&w);
    let me = guest_of(&list, ME).expect("the account's entry");
    assert_eq!(me["responseStatus"], "tentative");
    assert_eq!(me["comment"], "Probably there");
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
}

#[gpui::test]
fn the_right_click_menu_answers_the_event_it_was_opened_on_not_the_last_selected(
    cx: &mut TestAppContext,
) {
    let mut h = open(cx);
    let cal = h.keys[0];
    h.store_put(
        cal,
        invitation(
            "invite-a",
            "2026-11-20T11:00:00+01:00",
            "2026-11-20T12:00:00+01:00",
            "needsAction",
        ),
    );
    h.store_put(
        cal,
        invitation(
            "invite-b",
            "2026-11-20T14:00:00+01:00",
            "2026-11-20T15:00:00+01:00",
            "needsAction",
        ),
    );
    h.reload();
    let a = at_hour(&mut h, "2026-11-20", 11.5);
    let b = at_hour(&mut h, "2026-11-20", 14.5);
    h.cx.simulate_click(a, gpui::Modifiers::none());
    h.cx.simulate_click(b, gpui::Modifiers::shift());
    h.cx.run_until_parked();
    assert_eq!(selected(&mut h), ["invite-a", "invite-b"], "B is the last");

    let key = calzero::view::selection::EventKey {
        cal,
        id: "invite-a".into(),
    };
    h.cx.update(|window, cx| {
        h.view
            .update(cx, |v, cx| v.open_event_menu(key, a, window, cx))
    });
    h.cx.run_until_parked();
    let no = h.read(|v| {
        v.menu
            .as_ref()
            .and_then(|m| {
                m.entries
                    .iter()
                    .position(|(label, ..)| *label == "Going: no")
            })
            .expect("an invitation can be declined from the menu")
    });
    h.cx.update(|window, cx| h.view.update(cx, |v, cx| v.menu_take(Some(no), window, cx)));
    h.cx.run_until_parked();
    let w = next_write(&mut h);
    assert_eq!(w.event_id, "invite-a", "the event that was clicked");
    let list = attendees_of(&w);
    assert_eq!(
        guest_of(&list, ME).map(|a| a["responseStatus"].clone()),
        Some(json!("declined"))
    );
    assert!(h.commands.try_recv().is_err(), "B was not touched");
}

#[gpui::test]
fn the_guests_are_chosen_with_the_arrows_and_changed_with_alt_keys(cx: &mut TestAppContext) {
    let mut h = open(cx);
    met_anna(&mut h);
    let with_anna = at_hour(&mut h, "2026-11-19", 14.5);
    h.cx.simulate_click(with_anna, gpui::Modifiers::none());
    h.keys("enter e p");
    h.cx.run_until_parked();
    // The organiser (the account) is not choosable: Anna is.
    h.keys("down");
    assert_eq!(
        h.read(|v| v.panel.as_ref().and_then(|p| p.guest_at)),
        Some(1)
    );
    h.keys("alt-o");
    // Changing who comes asks whether to tell them; it is a plain change.
    if h.read(|v| v.ask.is_some()) {
        h.keys("enter");
    }
    let w = next_write(&mut h);
    let list = attendees_of(&w);
    assert_eq!(
        guest_of(&list, "anna.novak@example.com").map(|g| g["optional"].clone()),
        Some(json!(true))
    );
    h.keys("alt-x");
    assert!(
        h.read(|v| v.ask.as_ref().and_then(|a| a.detail.clone()))
            .is_some_and(|d| d.contains("anna.novak@example.com")),
        "removing asks, naming her"
    );
}

#[gpui::test]
fn the_command_menu_finds_a_command_by_its_initials_and_runs_it_on_the_grid(
    cx: &mut TestAppContext,
) {
    let mut h = open(cx);
    h.keys("ctrl-k");
    assert!(h.read(|v| v.commands_menu.is_some()));
    h.cx.simulate_input("show mon");
    h.cx.run_until_parked();
    let first = h.read(|v| {
        let m = v.commands_menu.as_ref().unwrap();
        m.entries[m.shown[0]].title.clone()
    });
    assert_eq!(first, "Show the month");
    // Its key is the keymap's.
    let keys = h.read(|v| {
        let m = v.commands_menu.as_ref().unwrap();
        m.entries[m.shown[0]].keys.clone()
    });
    assert_eq!(keys, "M");
    h.keys("enter");
    assert!(h.read(|v| v.commands_menu.is_none()));
    assert_eq!(
        h.read(|v| v.period.kind()),
        calzero::view::period::ViewKind::Month
    );
    // Back on the grid: its single keys work.
    h.keys("w");
    assert_eq!(
        h.read(|v| v.period.kind()),
        calzero::view::period::ViewKind::Week
    );

    // From a text field too, and Esc gives the keyboard back to it.
    h.keys(".");
    h.keys("ctrl-k");
    assert!(h.read(|v| v.commands_menu.is_some()));
    h.cx.simulate_input("gtd");
    h.cx.run_until_parked();
    h.keys("escape");
    assert!(h.read(|v| v.commands_menu.is_none()));
    h.cx.simulate_input("5 dec");
    h.keys("enter");
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 30));

    // `?` lists the shortcuts.
    h.keys("?");
    assert!(h.read(|v| v.commands_menu.as_ref().is_some_and(|m| m.shortcuts)));
    h.keys("escape");
}

#[gpui::test]
fn search_finds_an_event_without_accents_and_goes_to_it(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut later = organised(
        "zapas",
        "2027-01-14T18:00:00+01:00",
        "2027-01-14T20:00:00+01:00",
    );
    later["summary"] = "Zápas Sparta".into();
    h.store_put(cal, later);
    h.reload();
    h.keys("/");
    h.cx.run_until_parked();
    h.cx.simulate_input("zapas");
    h.cx.run_until_parked();
    assert_eq!(
        h.read(|v| v.search.as_ref().map(|s| s.hits.len())),
        Some(1),
        "found in January, far outside the days loaded for the grid"
    );
    h.keys("enter");
    assert!(h.read(|v| v.search.is_none()));
    assert!(h.read(|v| v.period.contains(date(2027, 1, 14))));
    h.cx.run_until_parked();
    assert_eq!(
        h.read(|v| v.selection.last().map(|k| k.id.clone())),
        Some("zapas".to_string())
    );
    // The keyboard is on the grid: the event's keys act on it.
    h.keys("enter");
    assert!(h.read(|v| v.panel.as_ref().is_some_and(|p| p.key.id == "zapas")));
}

#[gpui::test]
fn quick_add_reads_a_sentence_and_creates_it_at_once(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("q");
    assert!(h.read(|v| v.quick_add.is_some()));
    h.cx.simulate_input("Lunch tomorrow 12");
    h.cx.run_until_parked();
    h.keys("enter");
    assert!(h.read(|v| v.quick_add.is_none()));
    let w = next_write(&mut h);
    let calzero::sync::poller::WriteOp::Insert { body } = &w.op else {
        panic!("an insert: {:?}", w.op)
    };
    assert_eq!(body["summary"], "Lunch");
    assert_eq!(body["start"]["dateTime"], "2026-11-19T12:00:00");
    // As long as the setting says (30 minutes by default).
    assert_eq!(body["end"]["dateTime"], "2026-11-19T12:30:00");
    assert!(body.get("attendees").is_none());
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
}

#[gpui::test]
fn quick_add_with_someone_met_asks_about_the_invitation(cx: &mut TestAppContext) {
    let mut h = open(cx);
    met_anna(&mut h);
    h.keys("q");
    h.cx.run_until_parked();
    h.cx.simulate_input("Sync w/ anna fri 10 weekly");
    h.cx.run_until_parked();
    h.keys("enter");
    assert!(
        h.read(|v| v.ask.as_ref().and_then(|a| a.detail.clone()))
            .is_some_and(|d| d.contains("anna.novak@example.com")),
        "the question names her"
    );
    h.keys("enter");
    let w = next_write(&mut h);
    let calzero::sync::poller::WriteOp::Insert { body } = &w.op else {
        panic!("an insert: {:?}", w.op)
    };
    assert_eq!(body["summary"], "Sync");
    assert_eq!(body["recurrence"], json!(["RRULE:FREQ=WEEKLY"]));
    assert_eq!(body["start"]["dateTime"], "2026-11-20T10:00:00");
    assert!(
        body["attendees"]
            .as_array()
            .is_some_and(|l| l.iter().any(|g| g["email"] == "anna.novak@example.com"))
    );
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);

    // A name nobody matches is said, not guessed.
    h.keys("q");
    h.cx.simulate_input("Tea w/ zbigniew");
    h.cx.run_until_parked();
    h.keys("enter");
    assert!(h.read(|v| v.quick_add.is_some()), "stays open");
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn export_writes_the_selected_event_as_a_new_ics_file(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("calzero-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut h = open(cx);
    let to = dir.clone();
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.export_dir = Some(to)));
    let solo = met_anna(&mut h);
    h.cx.simulate_click(solo, gpui::Modifiers::none());
    h.keys("e x");
    h.cx.run_until_parked();
    h.keys("e x");
    h.cx.run_until_parked();
    let first = std::fs::read_to_string(dir.join("solo.ics")).expect("the file");
    assert!(first.contains("SUMMARY:solo\r\n"), "{first}");
    assert!(first.contains("DTSTART"), "{first}");
    // The second export did not overwrite the first.
    assert!(dir.join("solo (2).ics").exists());
    assert!(
        h.read(|v| v.status.notice.clone())
            .is_some_and(|n| n.contains("solo (2).ics"))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn the_agenda_lists_the_period_and_its_events_work_as_on_the_grid(cx: &mut TestAppContext) {
    let mut h = open(cx);
    met_anna(&mut h);
    h.keys("l");
    assert!(h.read(|v| v.agenda));
    h.cx.run_until_parked();
    // Selecting and opening work from the list.
    h.keys("n");
    assert!(h.read(|v| !v.selection.is_empty()));
    h.keys("enter");
    assert!(h.read(|v| v.panel.is_some()));
    h.keys("escape escape");
    // A view key is the grid again.
    h.keys("w");
    assert!(h.read(|v| !v.agenda));
}

#[gpui::test]
fn settings_change_the_week_the_clock_and_new_events_and_are_stored(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("ctrl-,");
    assert!(h.read(|v| v.settings.is_some()));
    // Week starts on Sunday: the row under the region.
    h.keys("down right");
    assert_eq!(
        h.read(|v| v.period.week_start()),
        jiff::civil::Weekday::Sunday
    );
    assert_eq!(
        h.read(|v| v.period.start().weekday()),
        jiff::civil::Weekday::Sunday
    );
    // 12-hour clock.
    h.keys("down right");
    assert_eq!(h.read(|v| v.prefs.clock), calzero::view::clock::Clock::H12);
    let shown = h.read(|_| {
        let z = "2026-11-18T14:30:00+01:00[Europe/Prague]"
            .parse::<jiff::Zoned>()
            .unwrap();
        super::style::time(&z)
    });
    assert_eq!(shown, "2:30 pm");
    // New events last 45 minutes (General's ninth row).
    h.keys("down down down down down down right");
    assert_eq!(h.read(|v| v.prefs.default_minutes), 45);
    h.keys("escape");
    assert!(h.read(|v| v.settings.is_none()));
    h.cx.run_until_parked();
    let stored = h.library.with_store(|s| {
        (
            s.setting("view.clock").unwrap(),
            s.setting("view.week_start").unwrap(),
            s.setting("event.default_minutes").unwrap(),
        )
    });
    assert_eq!(
        stored,
        (Some("12h".into()), Some("sun".into()), Some("45".into()))
    );
    // `C` makes an event of the new length.
    h.keys("c");
    let length = h.read(|v| match v.draft.as_ref().map(|d| d.time.clone()) {
        Some(calzero::view::create::DraftTime::Timed { start, end }) => {
            Some((&end - &start).get_minutes())
        }
        _ => None,
    });
    assert_eq!(length, Some(45));
}

#[gpui::test]
fn a_space_typed_in_quick_add_stays_in_the_field(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("q");
    h.keys("a space b");
    let text = h.read(|v| v.quick_add.as_ref().map(|b| b.input.clone()));
    let value =
        h.cx.update(|_, cx| text.map(|i| i.read(cx).value().to_string()));
    assert_eq!(value.as_deref(), Some("a b"));
    assert!(h.read(|v| v.accounts_dialog.is_none()));
}

#[gpui::test]
fn the_global_keys_wait_while_a_question_is_open(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let solo = met_anna(&mut h);
    h.cx.simulate_click(solo, gpui::Modifiers::none());
    h.keys("enter e p");
    h.cx.simulate_input("zed@elsewhere.example");
    h.cx.run_until_parked();
    h.keys("enter");
    assert!(h.read(|v| v.ask.is_some()), "the guest asks about e-mail");
    for key in ["ctrl-k", "ctrl-f", "ctrl-,"] {
        h.keys(key);
        assert!(
            h.read(|v| v.commands_menu.is_none() && v.search.is_none() && v.settings.is_none()),
            "{key} waits"
        );
        assert!(
            h.read(|v| v.ask.is_some()),
            "the question stays after {key}"
        );
    }
    h.keys("escape");
    assert!(h.read(|v| v.ask.is_none()));
    assert!(h.commands.try_recv().is_err(), "nothing was sent");
}

#[gpui::test]
fn quick_add_never_guesses_between_people_of_the_same_name(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut two = organised(
        "two",
        "2026-11-19T14:00:00+01:00",
        "2026-11-19T15:00:00+01:00",
    );
    two["attendees"] = json!([
        {"email": ME, "self": true, "organizer": true, "responseStatus": "accepted"},
        {"email": "tom.a@example.com", "displayName": "Tom Able"},
        {"email": "tom.b@example.com", "displayName": "Tom Baker"},
    ]);
    h.store_put(cal, two);
    h.reload();
    h.keys("q");
    h.cx.run_until_parked();
    h.cx.simulate_input("Sync w/ tom fri 10");
    h.cx.run_until_parked();
    h.keys("enter");
    assert!(h.read(|v| v.quick_add.is_some()), "stays open");
    assert!(h.read(|v| v.ask.is_none()));
    assert!(
        h.read(|v| v.status.notice.clone())
            .is_some_and(|n| n.contains("tom.a@example.com") && n.contains("tom.b@example.com")),
        "it lists who could be meant"
    );
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn a_new_week_start_keeps_today_in_sight(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let today = h.read(|v| v.today);
    h.keys("ctrl-, right escape");
    assert!(h.read(|v| v.period.contains(today)));
    h.keys("ctrl-, right escape");
    assert!(h.read(|v| v.period.contains(today)));
}

#[gpui::test]
fn the_inbox_lists_invitations_and_asks_this_event_or_all_for_a_series(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut weekly = invitation(
        "weekly",
        "2026-11-19T10:00:00+01:00",
        "2026-11-19T10:30:00+01:00",
        "needsAction",
    );
    weekly["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=4"]);
    weekly["etag"] = "\"w7\"".into();
    h.store_put(cal, weekly);
    h.store_put(
        cal,
        invitation(
            "once",
            "2026-11-20T15:00:00+01:00",
            "2026-11-20T16:00:00+01:00",
            "needsAction",
        ),
    );
    h.store_put(
        cal,
        invitation(
            "answered",
            "2026-11-20T09:00:00+01:00",
            "2026-11-20T10:00:00+01:00",
            "accepted",
        ),
    );
    h.reload();
    h.keys("i");
    h.cx.run_until_parked();
    let listed: Vec<String> = h.read(|v| v.invites.list.iter().map(|o| o.id.clone()).collect());
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert!(
        listed[0].starts_with("weekly"),
        "the series once, first: {listed:?}"
    );
    assert_eq!(listed[1], "once");
    // A series asks first, as Google Calendar does: this event or all of
    // them ("this and following" is no answer).
    h.keys("y");
    h.cx.run_until_parked();
    assert!(h.read(|v| v.ask.is_some()), "asked which events");
    assert!(
        h.commands.try_recv().is_err(),
        "nothing sent before the answer"
    );
    h.keys("alt-f");
    assert_eq!(
        h.read(|v| v.ask.as_ref().map(|a| a.scope)),
        Some(super::ask::Scope::This)
    );
    h.keys("alt-a enter");
    h.cx.run_until_parked();
    let w = next_write(&mut h);
    assert_eq!(w.event_id, "weekly", "the series' master");
    let calzero::sync::poller::WriteOp::Patch { etag, changes } = &w.op else {
        panic!("{:?}", w.op)
    };
    assert_eq!(etag.as_deref(), Some("\"w7\""));
    let me = changes["attendees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["self"] == true)
        .unwrap()
        .clone();
    assert_eq!(me["responseStatus"], "accepted");
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    assert_eq!(
        h.read(|v| v.invites.list.len()),
        1,
        "answered: out of the list"
    );
}

#[gpui::test]
fn a_new_system_zone_is_offered_once_and_taken_on_alt_y(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let tokyo = jiff::tz::TimeZone::get("Asia/Tokyo").unwrap();
    let seen = tokyo.clone();
    h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.system_zone_seen(seen, cx)));
    assert!(h.read(|v| v.zone_offer.is_some()));
    // Keeping it: not asked again for the same zone.
    h.keys("alt-n");
    assert!(h.read(|v| v.zone_offer.is_none()));
    let again = tokyo.clone();
    h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.system_zone_seen(again, cx)));
    assert!(h.read(|v| v.zone_offer.is_none()), "asked once");
    // Another new zone is asked about, and taken: a local primary follows.
    let ny = jiff::tz::TimeZone::get("America/New_York").unwrap();
    h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.system_zone_seen(ny, cx)));
    h.keys("alt-y");
    assert_eq!(
        h.read(|v| v.zone.iana_name().map(str::to_owned)),
        Some("America/New_York".into())
    );
}

#[gpui::test]
fn reminders_come_once_when_due_and_a_call_a_minute_before(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut sync = organised(
        "sync",
        "2026-11-19T10:00:00+01:00",
        "2026-11-19T10:30:00+01:00",
    );
    sync["reminders"] =
        json!({"useDefault": false, "overrides": [{"method": "popup", "minutes": 10}]});
    sync["hangoutLink"] = "https://meet.google.com/abc".into();
    h.store_put(cal, sync);
    h.reload();
    let library = h.library.clone();
    let zone = jiff::tz::TimeZone::get("Europe/Prague").unwrap();
    let alerts = calzero::upcoming::Alerts {
        reminders: true,
        meeting_before: Some(1),
    };
    let plan_at = |s: &str| {
        library
            .reminders(instant(s), 30, &zone, alerts, &[])
            .expect("plan")
    };
    let (tx, _rx) = async_channel::unbounded();
    let mut look = |at: &str| {
        let plan = plan_at(at);
        let now = instant(at);
        let tx = tx.clone();
        h.cx.update(|_, cx| h.view.update(cx, |v, _| v.show_due(&plan, now, &tx)));
    };
    look("2026-11-19T09:40:00+01:00"); // the first look starts the clock
    look("2026-11-19T09:49:00+01:00");
    look("2026-11-19T09:50:10+01:00"); // the 10-minute reminder
    look("2026-11-19T09:50:40+01:00"); // not again
    look("2026-11-19T09:59:10+01:00"); // a minute before, with a call
    let shown = h.read(|v| v.reminders.shown.clone());
    assert_eq!(
        shown,
        vec![
            ("sync".to_string(), instant("2026-11-19T09:50:00+01:00")),
            ("sync".to_string(), instant("2026-11-19T09:59:00+01:00")),
        ]
    );
}

#[gpui::test]
fn reminders_are_picked_from_a_plan_kept_until_something_changes(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let reminding = |id: &str| {
        let mut e = organised(id, "2026-11-18T12:00:00+01:00", "2026-11-18T12:30:00+01:00");
        e["reminders"] =
            json!({"useDefault": false, "overrides": [{"method": "popup", "minutes": 10}]});
        e
    };
    let (tx, _rx) = async_channel::unbounded();
    let look = |h: &mut Harness<'_>, at: &str| -> Vec<String> {
        let tx = tx.clone();
        h.cx.update(|_, cx| {
            h.view.update(cx, |v, cx| {
                v.fixed_now = Some(instant(at));
                v.check_reminders(tx, cx);
            })
        });
        h.cx.run_until_parked();
        h.read(|v| v.reminders.shown.iter().map(|(t, _)| t.clone()).collect())
    };
    h.store_put(cal, reminding("first"));
    h.reload();
    assert!(look(&mut h, "2026-11-18T11:30:00+01:00").is_empty());
    // Put in the store behind the view's back: the plan does not have it.
    h.store_put(cal, reminding("second"));
    assert_eq!(look(&mut h, "2026-11-18T11:50:10+01:00"), ["first"]);
    // A reload plans again; what was shown is not shown again.
    h.reload();
    assert_eq!(look(&mut h, "2026-11-18T11:50:40+01:00"), ["first"]);
    let mut third = reminding("third");
    third["start"]["dateTime"] = "2026-11-18T12:01:00+01:00".into();
    h.store_put(cal, third);
    h.reload();
    assert_eq!(
        look(&mut h, "2026-11-18T11:51:10+01:00"),
        ["first", "third"]
    );
    // Turned off in the settings, the plan is not the one asked for.
    let mut fourth = reminding("fourth");
    fourth["start"]["dateTime"] = "2026-11-18T12:02:00+01:00".into();
    h.store_put(cal, fourth);
    h.reload();
    look(&mut h, "2026-11-18T11:51:40+01:00");
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.prefs.reminders = false));
    assert_eq!(
        look(&mut h, "2026-11-18T11:52:10+01:00"),
        ["first", "third"]
    );
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.prefs.reminders = true));
    // An hour later the plan is made again, change or not.
    let mut later = reminding("later");
    later["start"]["dateTime"] = "2026-11-18T13:10:00+01:00".into();
    later["end"]["dateTime"] = "2026-11-18T13:30:00+01:00".into();
    h.store_put(cal, later);
    assert_eq!(
        look(&mut h, "2026-11-18T13:00:10+01:00"),
        ["first", "third", "later"]
    );
}

#[gpui::test]
fn a_calendar_list_as_it_was_reads_nothing_again(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mut listed = |changed: bool| {
        let before = h.read(|v| v.load_seq);
        h.cx.update(|_, cx| {
            h.view.update(cx, |v, cx| {
                v.status
                    .failures
                    .insert((ME.into(), None), "no network".into());
                let list = calzero::sync::CalendarList {
                    calendars: Vec::new(),
                    rejected: Vec::new(),
                    changed,
                };
                let account = ME.into();
                v.on_update(Update::CalendarList { account, list }, cx);
                assert!(v.status.failures.is_empty(), "the account answers again");
            })
        });
        h.cx.run_until_parked();
        h.read(|v| v.load_seq) - before
    };
    assert_eq!(listed(false), 0);
    assert_eq!(listed(true), 1);
}

#[gpui::test]
fn a_pass_that_failed_halfway_shows_what_it_stored(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let start = "2026-11-19T10:00:00+01:00";
    h.store_put(cal, organised("stored", start, "2026-11-19T10:30:00+01:00"));
    let mut fail = |changed: bool| {
        h.cx.update(|_, cx| {
            h.view.update(cx, |v, cx| {
                let update = Update::Failed {
                    account: ME.into(),
                    calendar: Some(cal),
                    error: calzero::sync::Error::NotPolled { account: ME.into() },
                    changed,
                };
                v.on_update(update, cx);
            })
        });
        h.cx.run_until_parked();
        h.ids().contains(&"stored".to_owned())
    };
    assert!(!fail(false), "nothing to read");
    assert!(fail(true));
}

#[gpui::test]
fn an_invitation_whose_event_is_over_leaves_the_inbox_by_the_clock(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let start = "2026-11-18T11:10:00+01:00";
    let soon = invitation("soon", start, "2026-11-18T11:20:00+01:00", "needsAction");
    h.store_put(cal, soon);
    let view = h.view.clone();
    h.cx.update(|_, cx| view.update(cx, |v, cx| v.refresh_invites(true, cx)));
    h.cx.run_until_parked();
    let listed =
        |h: &mut Harness<'_>| -> bool { h.read(|v| v.invites.list.iter().any(|o| o.id == "soon")) };
    assert!(listed(&mut h));
    let mut tick = |at: &str| {
        let now = instant(at);
        h.cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.fixed_now = Some(now);
                v.invites.forget_reading();
                v.tick_clock(cx);
            })
        });
        h.cx.run_until_parked();
        listed(&mut h)
    };
    assert!(tick("2026-11-18T11:19:00+01:00"));
    assert!(!tick("2026-11-18T11:20:00+01:00"));
}

#[gpui::test]
fn an_invitation_read_too_soon_after_the_last_one_is_caught_up(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let listed =
        |h: &mut Harness<'_>| -> bool { h.read(|v| v.invites.list.iter().any(|o| o.id == "late")) };
    let tick = |h: &mut Harness<'_>| {
        h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.tick_clock(cx)));
        h.cx.run_until_parked();
    };
    // The inbox was read when the window opened: within the minute, the
    // reload shows the event and puts the inbox off.
    let (start, end) = ("2026-11-20T10:00:00+01:00", "2026-11-20T11:00:00+01:00");
    h.store_put(cal, invitation("late", start, end, "needsAction"));
    h.reload();
    tick(&mut h);
    assert!(!listed(&mut h));
    // The minute over, the clock reads it with nothing new in the store.
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.invites.forget_reading()));
    tick(&mut h);
    assert!(listed(&mut h));
}

#[gpui::test]
fn a_store_that_did_not_read_is_read_again_by_the_clock(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let (start, end) = ("2026-11-18T12:00:00+01:00", "2026-11-18T12:30:00+01:00");
    let mut e = organised("soon", start, end);
    e["reminders"] =
        json!({"useDefault": false, "overrides": [{"method": "popup", "minutes": 10}]});
    h.store_put(cal, e);
    let (tx, _rx) = async_channel::unbounded();
    let at = |h: &mut Harness<'_>, now: &str| -> (bool, bool, usize) {
        let (now, tx) = (instant(now), tx.clone());
        h.cx.update(|_, cx| {
            h.view.update(cx, |v, cx| {
                v.fixed_now = Some(now);
                v.tick_clock(cx);
                v.check_reminders(tx, cx);
            })
        });
        h.cx.run_until_parked();
        let there = h.ids().contains(&"soon".to_owned());
        h.read(|v| (v.status.error.is_some(), there, v.reminders.shown.len()))
    };
    assert_eq!(at(&mut h, "2026-11-18T11:49:50+01:00"), (false, false, 0));
    h.library.set_broken(true);
    h.reload();
    assert_eq!(at(&mut h, "2026-11-18T11:50:20+01:00"), (true, false, 0));
    // It reads again: the events are there, and the reminder that came due
    // meanwhile.
    h.library.set_broken(false);
    assert_eq!(at(&mut h, "2026-11-18T11:50:50+01:00"), (false, true, 1));
}

#[gpui::test]
fn the_inbox_answers_an_occurrence_changed_on_its_own_alone(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    // A series answered "no" whole, and one occurrence of it changed on
    // its own that waits for an answer.
    let mut weekly = invitation(
        "weekly",
        "2026-11-19T10:00:00+01:00",
        "2026-11-19T10:30:00+01:00",
        "declined",
    );
    weekly["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=4"]);
    h.store_put(cal, weekly);
    let mut moved = invitation(
        "weekly_20261126T090000Z",
        "2026-11-26T11:00:00+01:00",
        "2026-11-26T11:30:00+01:00",
        "needsAction",
    );
    moved["recurringEventId"] = "weekly".into();
    moved["originalStartTime"] = json!({"dateTime": "2026-11-26T10:00:00+01:00"});
    moved["etag"] = "\"m3\"".into();
    h.store_put(cal, moved);
    h.reload();
    h.keys("i");
    h.cx.run_until_parked();
    let listed: Vec<String> = h.read(|v| v.invites.list.iter().map(|o| o.id.clone()).collect());
    assert_eq!(listed, ["weekly_20261126T090000Z"]);
    h.keys("y");
    h.cx.run_until_parked();
    assert!(h.read(|v| v.ask.is_some()), "an event of a series asks");
    h.keys("enter");
    h.cx.run_until_parked();
    let w = next_write(&mut h);
    assert_eq!(
        w.event_id, "weekly_20261126T090000Z",
        "this event (the default): that one alone, not the series"
    );
    let calzero::sync::poller::WriteOp::Patch { etag, .. } = &w.op else {
        panic!("{:?}", w.op)
    };
    assert_eq!(etag.as_deref(), Some("\"m3\""));
}

#[gpui::test]
fn this_event_of_a_series_is_answered_on_its_own_instance(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut weekly = invitation(
        "weekly",
        "2026-11-19T10:00:00+01:00",
        "2026-11-19T10:30:00+01:00",
        "needsAction",
    );
    weekly["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=4"]);
    weekly["etag"] = "\"w7\"".into();
    h.store_put(cal, weekly);
    h.reload();
    h.keys("i");
    h.cx.run_until_parked();
    h.keys("n");
    h.cx.run_until_parked();
    h.keys("alt-t enter");
    h.cx.run_until_parked();
    let w = next_write(&mut h);
    assert_eq!(w.event_id, "weekly_20261119T090000Z", "the instance");
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("{:?}", w.op)
    };
    let me = changes["attendees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["self"] == true)
        .unwrap()
        .clone();
    assert_eq!(me["responseStatus"], "declined");
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    assert!(
        h.read(|v| v.invites.list.is_empty()),
        "answered: out of the list until its next event is read"
    );
}

/// The inbox asks about a weekly invitation that has the note
/// "maybe late" from before; returns the harness at the question of `N`.
fn declining_a_series(cx: &mut TestAppContext) -> Harness<'_> {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut weekly = invitation(
        "weekly",
        "2026-11-19T10:00:00+01:00",
        "2026-11-19T10:30:00+01:00",
        "needsAction",
    );
    weekly["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=4"]);
    weekly["etag"] = "\"w7\"".into();
    for a in weekly["attendees"].as_array_mut().unwrap() {
        if a["self"] == true {
            a["comment"] = "maybe late".into();
        }
    }
    h.store_put(cal, weekly);
    h.reload();
    h.keys("i");
    h.cx.run_until_parked();
    h.keys("n");
    h.cx.run_until_parked();
    h
}

/// The account's own entry in the next write, and the event it goes to.
fn next_answer(h: &mut Harness) -> (String, Value) {
    let w = next_write(h);
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("{:?}", w.op)
    };
    let me = changes["attendees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["self"] == true)
        .unwrap()
        .clone();
    (w.event_id, me)
}

#[gpui::test]
fn a_series_is_declined_with_the_note_typed_at_once(cx: &mut TestAppContext) {
    let mut h = declining_a_series(cx);
    // The letters of other questions are text here.
    h.cx.simulate_input("at a fair, sorry");
    let scope = |h: &mut Harness| h.read(|v| v.ask.as_ref().map(|a| a.scope));
    assert_eq!(scope(&mut h), Some(super::ask::Scope::This));
    h.keys("tab shift-tab down up alt-a alt-t");
    assert_eq!(scope(&mut h), Some(super::ask::Scope::This));
    h.keys("tab");
    h.cx.simulate_input("!");
    h.keys("enter");
    let (id, me) = next_answer(&mut h);
    assert_eq!(id, "weekly", "all events");
    assert_eq!(me["responseStatus"], "declined");
    assert_eq!(me["comment"], "at a fair, sorry!");
}

#[gpui::test]
fn a_press_in_the_question_leaves_the_keyboard_in_its_note(cx: &mut TestAppContext) {
    let mut h = declining_a_series(cx);
    for at in ["ask-all", "ask-note", "ask-this"] {
        let at = h.cx.debug_bounds(at).expect("shown").center();
        h.cx.simulate_click(at, gpui::Modifiers::none());
        h.cx.simulate_input("x");
    }
    h.keys("enter");
    let (id, me) = next_answer(&mut h);
    assert_eq!(id, "weekly_20261119T090000Z");
    assert_eq!(me["comment"], "xxx");
}

#[gpui::test]
fn the_key_held_since_it_opened_the_question_is_no_text(cx: &mut TestAppContext) {
    let mut h = declining_a_series(cx);
    let press = |h: &mut Harness, held: bool| {
        h.cx.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse("n").expect("a key"),
            is_held: held,
            prefer_character_input: false,
        });
    };
    press(&mut h, true);
    press(&mut h, true);
    let note = |h: &mut Harness| {
        let field = h.read(|v| v.ask.as_ref().unwrap().note.clone().unwrap());
        h.cx.update(|_, cx| field.read(cx).value().to_string())
    };
    assert_eq!(note(&mut h), "");
    h.keys("n");
    assert_eq!(note(&mut h), "n");
}

#[gpui::test]
fn the_questions_note_left_empty_keeps_the_one_given_before(cx: &mut TestAppContext) {
    let mut h = declining_a_series(cx);
    h.keys("enter");
    let (_, me) = next_answer(&mut h);
    assert_eq!(me["responseStatus"], "declined");
    assert_eq!(me["comment"], "maybe late");
}

#[gpui::test]
fn a_note_typed_before_the_question_is_changed_or_emptied_in_it(cx: &mut TestAppContext) {
    for (typed, sent) in [("", None), ("ill", Some("ill"))] {
        let mut h = declining_a_series(cx);
        h.keys("escape");
        let o = h.read(|v| v.invites.list[0].clone());
        let view = h.view.clone();
        h.cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.respond(o, "declined", Some("maybe late".into()), window, cx);
            });
        });
        h.cx.run_until_parked();
        h.keys("secondary-a backspace");
        h.cx.simulate_input(typed);
        h.keys("enter");
        let (_, me) = next_answer(&mut h);
        assert_eq!(me.get("comment").and_then(Value::as_str), sent);
    }
}

/// A press on the ready-made note `label`.
fn press_reason(h: &mut Harness, label: &str) {
    let tile = match label {
        "Vacation" => "ask-reason-Vacation",
        "Day off" => "ask-reason-Day off",
        "Meeting" => "ask-reason-Meeting",
        "Sick" => "ask-reason-Sick",
        _ => "ask-reason-Can't",
    };
    let at = h.cx.debug_bounds(tile).expect("its tile").center();
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.cx.run_until_parked();
}

#[gpui::test]
fn a_no_takes_a_ready_made_note_by_a_press(cx: &mut TestAppContext) {
    for reason in super::ask::REASONS {
        let mut h = declining_a_series(cx);
        press_reason(&mut h, reason.label);
        h.keys("enter");
        assert_eq!(next_answer(&mut h).1["comment"], reason.note);
    }
    // Another one replaces it, the same one again takes it out (the note
    // from before stays).
    let mut h = declining_a_series(cx);
    for label in ["Vacation", "Meeting", "Meeting"] {
        press_reason(&mut h, label);
    }
    h.keys("enter");
    assert_eq!(next_answer(&mut h).1["comment"], "maybe late");
    // A double-click is one press.
    let mut h = declining_a_series(cx);
    press_reason(&mut h, "Sick");
    let at = h.cx.debug_bounds("ask-reason-Sick").expect("it").center();
    h.cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: at,
        click_count: 2,
        ..Default::default()
    });
    h.keys("enter");
    assert_eq!(next_answer(&mut h).1["comment"], "Sick, sorry");
    // Typing goes on after it.
    let mut h = declining_a_series(cx);
    press_reason(&mut h, "Vacation");
    h.cx.simulate_input(" till Friday");
    h.keys("enter");
    assert_eq!(next_answer(&mut h).1["comment"], "Vacation till Friday");
}

#[gpui::test]
fn a_yes_offers_no_ready_made_notes(cx: &mut TestAppContext) {
    let mut h = declining_a_series(cx);
    h.keys("escape y");
    assert!(h.cx.debug_bounds("ask-reason-Vacation").is_none());
    h.keys("enter");
    let (_, me) = next_answer(&mut h);
    assert_eq!(me["responseStatus"], "accepted");
    assert_eq!(me["comment"], "maybe late");
}

#[gpui::test]
fn a_ready_made_note_taken_out_gives_back_what_it_replaced(cx: &mut TestAppContext) {
    let mut h = declining_a_series(cx);
    h.cx.simulate_input("my words");
    for label in ["Vacation", "Meeting"] {
        press_reason(&mut h, label);
    }
    h.cx.simulate_input(" ");
    press_reason(&mut h, "Meeting");
    h.keys("enter");
    assert_eq!(next_answer(&mut h).1["comment"], "my words");
}

#[gpui::test]
fn a_held_enter_does_not_answer_the_question_it_opened(cx: &mut TestAppContext) {
    let mut h = declining_a_series(cx);
    let held = gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("enter").expect("a key"),
        is_held: true,
        prefer_character_input: false,
    };
    h.cx.simulate_event(held);
    assert!(h.read(|v| v.ask.is_some()));
    assert!(h.commands.try_recv().is_err(), "nothing is sent");
    // As an input method reports it: let go and pressed again at once.
    let keystroke = gpui::Keystroke::parse("enter").expect("a key");
    h.cx.simulate_event(gpui::KeyUpEvent {
        keystroke: keystroke.clone(),
    });
    h.cx.simulate_event(gpui::KeyDownEvent {
        keystroke,
        is_held: false,
        prefer_character_input: false,
    });
    assert!(h.read(|v| v.ask.is_some()));
    std::thread::sleep(std::time::Duration::from_millis(90));
    h.keys("enter");
    assert!(h.read(|v| v.ask.is_none()));
}

#[gpui::test]
fn a_click_beside_keeps_a_note_being_written(cx: &mut TestAppContext) {
    let mut h = declining_a_series(cx);
    h.cx.simulate_input("ill");
    click_beside(&mut h);
    assert!(h.read(|v| v.ask.is_some()));
    h.keys("enter");
    assert_eq!(next_answer(&mut h).1["comment"], "ill");
    let mut h = declining_a_series(cx);
    click_beside(&mut h);
    assert!(h.read(|v| v.ask.is_none()));
}

/// The week's Friday and Thursday have invitations; a selected all-day
/// "vacation" spans them (2026-11-19 to 20).
fn going_away(cx: &mut TestAppContext) -> Harness<'_> {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut weekly = invitation(
        "weekly",
        "2026-11-12T10:00:00+01:00",
        "2026-11-12T10:30:00+01:00",
        "accepted",
    );
    weekly["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=4"]);
    weekly["etag"] = "\"w7\"".into();
    h.store_put(cal, weekly);
    for (id, day, status) in [
        ("once", "2026-11-20", "needsAction"),
        ("no", "2026-11-20", "declined"),
        ("after", "2026-11-21", "accepted"),
    ] {
        let at = |t: &str| format!("{day}T{t}:00+01:00");
        h.store_put(cal, invitation(id, &at("15:00"), &at("16:00"), status));
    }
    let vacation = json!({
        "id": "vacation", "status": "confirmed", "summary": "vacation",
        "iCalUID": "vacation@x", "etag": "\"v\"",
        "start": {"date": "2026-11-19"}, "end": {"date": "2026-11-21"},
        "organizer": {"email": ME, "self": true},
    });
    h.store_put(cal, vacation);
    h.reload();
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            let o = v
                .shown_items()
                .iter()
                .find(|o| o.id == "vacation")
                .cloned()
                .expect("the vacation");
            v.selection.only(calzero::view::selection::EventKey::of(&o));
        })
    });
    h.keys("shift-o");
    h
}

fn away_meetings(h: &mut Harness) -> Vec<String> {
    h.read(|v| {
        let d = v.away.as_ref().expect("the dialog");
        d.found.meetings.iter().map(|o| o.id.clone()).collect()
    })
}

#[gpui::test]
fn out_of_office_declines_the_days_invitations_once_google_has_it(cx: &mut TestAppContext) {
    let mut h = going_away(cx);
    assert_eq!(
        away_meetings(&mut h),
        ["weekly_20261119T090000Z", "once"],
        "the selected event's days, what is not declined yet"
    );
    h.keys("enter");
    assert!(h.read(|v| v.ask.is_some()), "asked first");
    assert!(h.commands.try_recv().is_err(), "nothing sent before it");
    h.keys("enter");
    assert!(h.read(|v| v.away.is_none() && v.ask.is_none()));
    let w = next_write(&mut h);
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    assert_eq!(w.calendar, h.keys[0]);
    let calzero::sync::poller::WriteOp::Insert { body } = &w.op else {
        panic!("{:?}", w.op)
    };
    assert_eq!(body["eventType"], "outOfOffice");
    assert_eq!(body["start"]["dateTime"], "2026-11-19T00:00:00");
    assert_eq!(body["end"]["dateTime"], "2026-11-21T00:00:00");
    assert_eq!(
        body["outOfOfficeProperties"]["autoDeclineMode"],
        "declineOnlyNewConflictingInvitations"
    );
    assert!(h.commands.try_recv().is_err(), "the meetings wait for it");
    answer(&mut h, w.request, Ok(()));
    let mut declined = Vec::new();
    for _ in 0..2 {
        let (id, me) = next_answer(&mut h);
        assert_eq!(me["responseStatus"], "declined");
        assert_eq!(me["comment"], "I am out of office");
        declined.push(id);
    }
    declined.sort();
    assert_eq!(declined, ["once", "weekly_20261119T090000Z"]);
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn a_meeting_kept_is_not_declined_for_an_out_of_office(cx: &mut TestAppContext) {
    let mut h = going_away(cx);
    // The second one is kept, and Google is told to decline nothing.
    h.keys("down alt-x alt-n enter enter");
    let w = next_write(&mut h);
    let calzero::sync::poller::WriteOp::Insert { body } = &w.op else {
        panic!("{:?}", w.op)
    };
    assert_eq!(
        body["outOfOfficeProperties"]["autoDeclineMode"],
        "declineNone"
    );
    answer(&mut h, w.request, Ok(()));
    assert_eq!(next_answer(&mut h).0, "weekly_20261119T090000Z");
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn an_out_of_office_google_refuses_declines_nothing(cx: &mut TestAppContext) {
    let mut h = going_away(cx);
    h.keys("enter enter");
    let w = next_write(&mut h);
    answer(
        &mut h,
        w.request,
        Err(calzero::sync::Error::NotPolled { account: ME.into() }),
    );
    assert!(h.commands.try_recv().is_err(), "nothing is declined");
    // Nor one taken back before Google answered.
    let mut h = going_away(cx);
    h.keys("enter enter");
    let w = next_write(&mut h);
    h.keys("ctrl-z");
    while h.commands.try_recv().is_ok() {}
    answer(&mut h, w.request, Ok(()));
    while let Ok(c) = h.commands.try_recv() {
        if let Command::Write(w) = c {
            assert!(
                !matches!(w.op, calzero::sync::poller::WriteOp::Patch { .. }),
                "{w:?}"
            );
        }
    }
}

#[gpui::test]
fn a_meeting_moved_meanwhile_is_not_declined_and_failures_are_counted(cx: &mut TestAppContext) {
    let mut h = going_away(cx);
    h.keys("enter enter");
    let w = next_write(&mut h);
    // The organiser moves one while Google makes the out of office.
    let mut moved = invitation(
        "once",
        "2026-11-20T17:00:00+01:00",
        "2026-11-20T18:00:00+01:00",
        "needsAction",
    );
    moved["etag"] = "\"o2\"".into();
    let cal = h.keys[0];
    h.store_put(cal, moved);
    h.reload();
    answer(&mut h, w.request, Ok(()));
    assert!(h.read(|v| v.away_waits()), "not the moment to quit");
    let sent = next_write(&mut h);
    assert_eq!(sent.event_id, "weekly_20261119T090000Z");
    assert!(
        matches!(&sent.seen, Some(calzero::event::EventTime::Timed { start, .. })
            if *start == instant("2026-11-19T10:00:00+01:00")),
        "only where it was seen"
    );
    assert!(h.commands.try_recv().is_err(), "the moved one stays");
    let gone = Err(calzero::sync::Error::NotPolled { account: ME.into() });
    answer(&mut h, sent.request, gone);
    let said = h.read(|v| v.status.write_errors.get("away").cloned().unwrap());
    assert!(
        said.starts_with("2 of 2 meetings were not declined"),
        "{said}"
    );
    assert!(said.contains("once (changed)"), "{said}");
    assert!(h.read(|v| !v.away_waits()));
    // It hides no other change's error.
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.status.write_errors.insert("event", "a conflict".into());
            assert_eq!(v.status_line(), "a conflict · 1 more");
            // Not read while the store cannot be.
            v.status.error = Some("cannot read".into());
            v.dismiss_errors(cx);
            v.status.error = None;
            assert_eq!(v.status.write_errors.len(), 2);
            v.dismiss_errors(cx);
            assert!(v.status_line().starts_with("2 of 2"));
        })
    });
}

#[gpui::test]
fn an_out_of_office_refused_comes_back_as_it_was(cx: &mut TestAppContext) {
    let mut h = going_away(cx);
    h.keys("alt-x alt-n enter enter");
    let w = next_write(&mut h);
    let refused = Err(calzero::sync::Error::NotPolled { account: ME.into() });
    answer(&mut h, w.request, refused);
    h.keys("shift-o");
    h.keys("enter");
    let detail = h.read(|v| v.ask.as_ref().unwrap().detail.clone().unwrap());
    assert!(detail.contains("Declines 1 meeting now"), "{detail}");
    assert!(detail.contains("left to answer"), "{detail}");
}

#[gpui::test]
fn the_list_of_meetings_follows_the_store(cx: &mut TestAppContext) {
    let mut h = going_away(cx);
    let cal = h.keys[0];
    let mut free = invitation(
        "free",
        "2026-11-19T12:00:00+01:00",
        "2026-11-19T13:00:00+01:00",
        "needsAction",
    );
    free["transparency"] = "transparent".into();
    h.store_put(cal, free);
    h.reload();
    assert_eq!(
        away_meetings(&mut h),
        ["weekly_20261119T090000Z", "free", "once"]
    );
    // What takes no time is kept unless chosen.
    h.keys("enter");
    let detail = h.read(|v| v.ask.as_ref().unwrap().detail.clone().unwrap());
    assert!(detail.contains("Declines 2 meetings now"), "{detail}");
    // No other dialog opens under it.
    h.keys("escape ctrl-,");
    assert!(h.read(|v| v.away.is_some() && v.settings.is_none()));
}

fn named(h: &mut Harness, title: &str) -> calzero::sync::poller::Write {
    h.keys("c");
    h.cx.simulate_input(title);
    h.keys("enter");
    let w = next_insert(h);
    h.cx.run_until_parked();
    w
}

#[gpui::test]
fn an_event_named_as_time_off_offers_the_out_of_office(cx: &mut TestAppContext) {
    let mut h = open(cx);
    named(&mut h, "Lunch");
    assert!(h.read(|v| v.away_offer.is_none()));
    named(&mut h, "Day off");
    assert!(h.read(|v| v.away_offer.is_some()));
    assert!(h.cx.debug_bounds("away-offer").is_some());
    assert!(h.commands.try_recv().is_err(), "nothing but the event");
    // Its own hours, in the dialog; nothing is sent by opening it.
    h.keys("shift-o");
    let from = h.cx.update(|_, cx| h.view.read(cx).away_texts_typed(cx));
    assert_eq!(from[0], "18 Nov 2026 11:15");
    assert_eq!(from[1], "18 Nov 2026 11:45");
    assert!(h.read(|v| v.away_offer.is_none()));
    h.keys("escape");
    assert!(h.commands.try_recv().is_err());
    // `Alt+H` hides it.
    named(&mut h, "vacation");
    h.keys("alt-h");
    assert!(h.read(|v| v.away_offer.is_none() && v.away.is_none()));
}

#[gpui::test]
fn the_offer_goes_with_its_event_and_the_setting(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let w = named(&mut h, "vacation");
    let refused = Err(calzero::sync::Error::NotPolled { account: ME.into() });
    answer(&mut h, w.request, refused);
    assert!(h.cx.debug_bounds("away-offer").is_none());
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.prefs.away_offer = false));
    named(&mut h, "vacation");
    assert!(h.cx.debug_bounds("away-offer").is_none());
}

#[gpui::test]
fn the_offer_follows_its_event(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let w = named(&mut h, "vacation");
    let mut event = body(&w).clone();
    event["id"] = w.event_id.clone().into();
    event["status"] = "confirmed".into();
    event["etag"] = "\"1\"".into();
    event["iCalUID"] = "v@x".into();
    // All day instead, as after a drag.
    event["start"] = json!({"date": "2026-11-19"});
    event["end"] = json!({"date": "2026-11-21"});
    let cal = h.keys[0];
    h.store_put(cal, event.clone());
    answer(&mut h, w.request, Ok(()));
    h.reload();
    h.keys("shift-o");
    let texts = h.cx.update(|_, cx| h.view.read(cx).away_texts_typed(cx));
    assert_eq!(texts[..2], ["19 Nov 2026", "20 Nov 2026"]);
    h.keys("escape");
    // Deleted, it takes the offer along.
    let w = named(&mut h, "Day off");
    event = body(&w).clone();
    event["id"] = w.event_id.clone().into();
    event["status"] = "cancelled".into();
    h.store_put(cal, event);
    answer(&mut h, w.request, Ok(()));
    h.reload();
    h.reload();
    assert!(h.read(|v| v.away_offer.is_none()));
}

#[gpui::test]
fn the_card_and_menu_of_time_off_open_the_out_of_office(cx: &mut TestAppContext) {
    let mut h = going_away(cx);
    let key = h.read(|v| v.selection.last().cloned().unwrap());
    h.keys("escape enter");
    assert!(h.read(|v| v.panel.is_some()));
    click(&mut h, "panel-away");
    assert_eq!(away_meetings(&mut h).len(), 2);
    h.keys("escape escape escape");
    let view = h.view.clone();
    let at = gpui::point(gpui::px(300.0), gpui::px(300.0));
    h.cx.update(|w, cx| view.update(cx, |v, cx| v.open_event_menu(key, at, w, cx)));
    h.keys("enter");
    assert!(h.read(|v| v.away.is_some()), "its first entry");
    h.keys("escape");
    // Another event's card has no such button.
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter");
    assert!(h.cx.debug_bounds("event-panel-card").is_some());
    assert!(h.cx.debug_bounds("panel-away").is_none());
}

#[gpui::test]
fn a_renamed_event_offers_the_out_of_office(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter e t secondary-a backspace");
    h.cx.simulate_input("Day off");
    h.cx.update(|_, cx| {
        h.view
            .update(cx, |v, _| v.today = jiff::civil::date(2026, 11, 16))
    });
    h.keys("enter");
    assert!(h.cx.debug_bounds("away-offer").is_some());
    let w = next_write(&mut h);
    let gone = Err(calzero::sync::Error::NotPolled { account: ME.into() });
    answer(&mut h, w.request, gone);
    assert!(h.read(|v| v.away_offer.is_none()), "refused, it goes");
}

#[gpui::test]
fn an_out_of_office_is_removed_from_the_dialog_and_its_card(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    h.store_put(
        cal,
        json!({
            "id": "ooo", "status": "confirmed", "summary": "away", "etag": "\"o\"",
            "iCalUID": "ooo@x", "eventType": "outOfOffice",
            "organizer": {"email": ME, "self": true},
            "start": {"dateTime": "2026-11-18T14:00:00+01:00"},
            "end": {"dateTime": "2026-11-18T15:00:00+01:00"},
        }),
    );
    h.reload();
    let there = |h: &mut Harness| h.read(|v| v.shown_items().iter().any(|o| o.id == "ooo"));
    // Set asks first; Cancel closes.
    h.keys("shift-o");
    click(&mut h, "away-set");
    assert!(h.read(|v| v.ask.is_some()));
    h.keys("escape");
    click(&mut h, "away-cancel");
    assert!(h.read(|v| v.away.is_none()));
    h.keys("shift-o");
    h.keys("alt-r");
    assert!(h.read(|v| v.away.is_some()), "to set another");
    assert!(!there(&mut h));
    // Again while it goes: nothing, and `Ctrl+Z` brings it back.
    h.keys("alt-r");
    assert_eq!(h.read(|v| v.deleting.len()), 1);
    h.keys("escape ctrl-z");
    assert!(there(&mut h));
    // The palm's cross by the account, and its key.
    click(&mut h, "account-away-off-0");
    assert!(!there(&mut h));
    h.cx.run_until_parked();
    assert!(
        h.cx.debug_bounds("account-away-0").is_none(),
        "the palm goes"
    );
    h.keys("ctrl-z");
    assert!(there(&mut h));
    h.keys("alt-shift-o");
    assert!(!there(&mut h));
    h.keys("ctrl-z");
    assert!(there(&mut h));
    // From Settings.
    h.keys("ctrl-, 5");
    h.keys("down enter");
    h.keys("escape");
    assert!(!there(&mut h));
    h.keys("ctrl-z");
    assert!(there(&mut h));
    // From its card; it goes to Google by its version.
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            v.selection.only(calzero::view::selection::EventKey {
                cal,
                id: "ooo".into(),
            })
        })
    });
    h.keys("enter");
    click(&mut h, "panel-away-remove");
    assert!(!there(&mut h));
    h.cx.executor()
        .advance_clock(super::edit::UNDO_WINDOW + std::time::Duration::from_millis(10));
    h.cx.run_until_parked();
    let w = next_write(&mut h);
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    assert!(matches!(
        &w.op,
        calzero::sync::poller::WriteOp::Delete { etag, .. } if etag.as_deref() == Some("\"o\"")
    ));
}

#[gpui::test]
fn own_meetings_are_declined_under_an_out_of_office_already_set(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let own = json!({
        "id": "walk", "status": "confirmed", "summary": "Walk", "etag": "\"w\"",
        "iCalUID": "walk@x", "organizer": {"email": ME, "self": true},
        "start": {"dateTime": "2026-11-19T15:00:00+01:00"},
        "end": {"dateTime": "2026-11-19T15:30:00+01:00"},
        "attendees": [
            {"email": ME, "self": true, "organizer": true, "responseStatus": "accepted"},
            {"email": "b@example.com", "responseStatus": "accepted"},
        ],
    });
    h.store_put(cal, own);
    h.store_put(
        cal,
        json!({
            "id": "ooo", "status": "confirmed", "summary": "away", "etag": "\"o\"",
            "iCalUID": "ooo@x", "eventType": "outOfOffice",
            "organizer": {"email": ME, "self": true},
            "start": {"dateTime": "2026-11-19T00:00:00+01:00"},
            "end": {"dateTime": "2026-11-20T00:00:00+01:00"},
        }),
    );
    h.store_put(
        cal,
        json!({
            "id": "vacation", "status": "confirmed", "summary": "vacation", "etag": "\"v\"",
            "iCalUID": "vacation@x", "organizer": {"email": ME, "self": true},
            "start": {"date": "2026-11-19"}, "end": {"date": "2026-11-20"},
        }),
    );
    h.reload();
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            v.selection.only(calzero::view::selection::EventKey {
                cal,
                id: "vacation".into(),
            })
        })
    });
    // Its card says it is on.
    h.keys("enter");
    assert!(h.cx.debug_bounds("panel-away-off").is_some());
    h.keys("shift-o");
    assert_eq!(away_meetings(&mut h), ["walk"]);
    h.keys("enter");
    h.keys("enter");
    let w = next_write(&mut h);
    assert_eq!(w.event_id, "walk", "no second out of office");
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    answer(&mut h, w.request, Ok(()));
    assert_eq!(
        h.read(|v| v.status.notice.clone()).as_deref(),
        Some("1 meeting declined")
    );
}

#[gpui::test]
fn no_offer_where_an_out_of_office_is_already(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut away = json!({
        "id": "ooo", "status": "confirmed", "summary": "away", "etag": "\"o\"",
        "iCalUID": "ooo@x", "eventType": "outOfOffice",
        "organizer": {"email": ME, "self": true},
    });
    away["start"] = json!({"dateTime": "2026-11-18T00:00:00+01:00"});
    away["end"] = json!({"dateTime": "2026-11-19T00:00:00+01:00"});
    h.store_put(cal, away);
    named(&mut h, "vacation");
    assert!(h.read(|v| v.away_offer.is_none()));
}

#[gpui::test]
fn out_of_office_starts_as_the_settings_say(cx: &mut TestAppContext) {
    use calzero::view::settings::Section;
    let mut h = open(cx);
    h.keys("ctrl-, 5");
    assert_eq!(
        h.read(|v| v.settings.as_ref().unwrap().section),
        Section::Away
    );
    // Offer, new ones, those there: all off; then the message.
    h.keys("down right down right down right down down enter secondary-a backspace");
    h.cx.simulate_input("Gone fishing");
    h.keys("enter escape");
    assert!(h.read(|v| v.settings.is_none()));
    let stored = h.setting("away.texts").expect("stored");
    assert!(stored.contains("Gone fishing"), "{stored}");
    assert_eq!(h.setting("away.offer").as_deref(), Some("0"));
    let cal = h.keys[0];
    let at = |t: &str| format!("2026-11-18T{t}:00+01:00");
    h.store_put(
        cal,
        invitation("once", &at("15:00"), &at("16:00"), "accepted"),
    );
    h.keys("shift-o");
    let texts = h.cx.update(|_, cx| h.view.read(cx).away_texts_typed(cx));
    assert_eq!(texts[3], "Gone fishing");
    assert_eq!(away_meetings(&mut h), ["once"]);
    h.keys("enter");
    let detail = h.read(|v| v.ask.as_ref().unwrap().detail.clone().unwrap());
    assert!(detail.contains("No meeting is declined"), "{detail}");
    assert!(detail.contains("left to answer"), "{detail}");
    // Ticked, it is declined.
    h.keys("escape alt-x enter");
    let detail = h.read(|v| v.ask.as_ref().unwrap().detail.clone().unwrap());
    assert!(detail.contains("Declines 1 meeting now"), "{detail}");
}

#[gpui::test]
fn out_of_office_asks_for_days_it_can_read(cx: &mut TestAppContext) {
    let mut h = going_away(cx);
    h.keys("tab secondary-a backspace");
    h.cx.simulate_input("2026-11-01");
    h.keys("enter");
    assert!(h.read(|v| v.ask.is_none()), "the last day before the first");
    h.keys("secondary-a backspace");
    h.cx.simulate_input("2026-11-19");
    h.cx.run_until_parked();
    assert_eq!(away_meetings(&mut h), ["weekly_20261119T090000Z"]);
    // `Esc` in the question goes back to the dialog, `Esc` again closes it.
    h.keys("alt-a enter");
    assert!(h.read(|v| {
        let detail = v.ask.as_ref().unwrap().detail.clone().unwrap();
        detail.contains("No meeting is declined")
    }));
    h.keys("escape");
    assert!(h.read(|v| v.ask.is_none() && v.away.is_some()));
    h.keys("escape");
    assert!(h.read(|v| v.away.is_none()));
    assert!(h.commands.try_recv().is_err(), "nothing is sent");
}

#[gpui::test]
fn escape_drops_the_answer_and_its_note(cx: &mut TestAppContext) {
    let mut h = declining_a_series(cx);
    h.cx.simulate_input("ill");
    h.keys("escape");
    assert!(h.read(|v| v.ask.is_none() && v.inbox.is_some()));
    assert!(h.commands.try_recv().is_err(), "nothing is sent");
}

#[gpui::test]
fn the_bar_answers_an_event_of_a_week_not_shown(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    // Three weeks ahead: not in the week on screen.
    let mut weekly = invitation(
        "later",
        "2026-12-10T10:00:00+01:00",
        "2026-12-10T10:30:00+01:00",
        "needsAction",
    );
    weekly["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=2"]);
    weekly["etag"] = "\"l1\"".into();
    h.store_put(cal, weekly);
    h.reload();
    let (tx, rx) = async_channel::bounded(1);
    let request = calzero::control::Request::Answer {
        calendar: cal.number(),
        event_id: "later_20261217T090000Z".into(),
        response: "accepted",
        all: false,
    };
    h.cx.update(|window, cx| {
        h.view
            .update(cx, |v, cx| v.on_request(request, tx, window, cx))
    });
    h.cx.run_until_parked();
    assert_eq!(rx.try_recv().as_deref(), Ok("ok"));
    h.cx.run_until_parked();
    let w = next_write(&mut h);
    assert_eq!(w.event_id, "later_20261217T090000Z", "that event alone");
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    // One that does not exist says so.
    let (tx, rx) = async_channel::bounded(1);
    let request = calzero::control::Request::Answer {
        calendar: cal.number(),
        event_id: "nothing".into(),
        response: "accepted",
        all: true,
    };
    h.cx.update(|window, cx| {
        h.view
            .update(cx, |v, cx| v.on_request(request, tx, window, cx))
    });
    h.cx.run_until_parked();
    assert_eq!(rx.try_recv().as_deref(), Ok("error: no such event ahead"));
}

#[gpui::test]
fn p_pins_the_person_and_says_when_only_free_busy_is_shared(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let _asks = lookups(&mut h);
    h.keys("p");
    h.cx.simulate_input("pat@example.com");
    h.cx.run_until_parked();
    h.keys("enter");
    let Ok(Command::List(change)) = h.commands.try_recv() else {
        panic!("expected a calendar-list change");
    };
    assert_eq!(change.calendar_id, "pat@example.com");
    assert!(matches!(change.op, calzero::sync::poller::ListOp::Pin));
    assert!(h.commands.try_recv().is_err(), "one change");
    let message =
        |h: &mut Harness| h.read(|v| v.people.side.as_ref().and_then(|s| s.message.clone()));
    assert!(message(&mut h).unwrap().starts_with("Adding"));

    // Google's answer: no calendar shared. Nothing was added; the dialog says so.
    let answer = Err(calzero::sync::Error::NotShared {
        calendar_id: "pat@example.com".into(),
    });
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            assert!(v.list_written(change.request, &answer, cx))
        })
    });
    assert!(message(&mut h).unwrap().contains("free/busy"));
    assert_eq!(
        h.read(|v| v.people.side.as_ref().map(|s| s.pinning)),
        Some(None)
    );
}

#[gpui::test]
fn an_event_made_on_the_grid_beside_a_teammate_invites_them(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let _asks = lookups(&mut h);
    h.keys("f");
    h.cx.simulate_input("pat@example.com");
    h.cx.run_until_parked();
    h.keys("enter");
    assert_eq!(
        h.read(|v| v.people.side.as_ref().map(|s| s.people.len())),
        Some(1)
    );
    // `C` (or a click or drag on the grid) while Pat is picked in Meet with
    // (`F`): a meeting with Pat.
    h.cx.update(|window, cx| h.view.update(cx, |v, cx| v.create_by_key(window, cx)));
    let guests: Vec<String> = h.read(|v| {
        v.draft
            .as_ref()
            .map(|d| d.guests.iter().map(|g| g.email.clone()).collect())
            .unwrap_or_default()
    });
    assert_eq!(guests, ["pat@example.com"]);
    assert!(h.read(|v| v.people.side.is_none()), "the panel closes");
    h.cx.simulate_input("Catch-up");
    h.keys("enter");
    assert!(h.read(|v| v.ask.is_some()), "asked about the invitation");
    h.keys("enter");
    let insert = next_insert(&mut h);
    assert_eq!(insert.send, calzero::google::write::SendUpdates::None);
    let event = body(&insert);
    assert_eq!(event["attendees"][1]["email"], "pat@example.com");
    assert_eq!(
        event["conferenceData"]["createRequest"]["conferenceSolutionKey"]["type"],
        "hangoutsMeet"
    );
}

#[gpui::test]
fn an_event_made_on_the_grid_with_nobody_picked_has_no_guests(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("c");
    assert!(h.read(|v| v.draft.as_ref().is_some_and(|d| d.guests.is_empty())));
}

#[gpui::test]
fn a_new_meeting_starts_late_and_ends_early_as_set(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let _asks = lookups(&mut h);
    // Ctrl+, : rows 3 and 4 are the meeting trims.
    // Above General's working hours, illustrations and the browser:
    // meetings end early, start late.
    h.keys("ctrl-, up up up up up up up right up right escape");
    assert_eq!(h.read(|v| (v.prefs.start_late, v.prefs.end_early)), (5, 5));
    let span = |h: &mut Harness| {
        h.read(|v| {
            v.draft.as_ref().and_then(|d| match &d.time {
                calzero::view::create::DraftTime::Timed { start, end } => Some((
                    start.minute(),
                    (end.timestamp().as_second() - start.timestamp().as_second()) / 60,
                )),
                calzero::view::create::DraftTime::AllDay { .. } => None,
            })
        })
    };
    // Alone: an event, not a meeting, keeps its slot.
    h.cx.update(|window, cx| h.view.update(cx, |v, cx| v.create_by_key(window, cx)));
    let (minute, length) = span(&mut h).unwrap();
    assert_eq!((minute % 15, length), (0, 30));
    h.keys("escape");
    // With someone picked: five minutes late, five early.
    h.keys("f");
    h.cx.simulate_input("pat@example.com");
    h.cx.run_until_parked();
    h.keys("enter");
    h.cx.update(|window, cx| h.view.update(cx, |v, cx| v.create_by_key(window, cx)));
    let (minute, length) = span(&mut h).unwrap();
    assert_eq!((minute % 15, length), (5, 20));
}

#[gpui::test]
fn a_meeting_on_a_personal_calendar_gets_no_call_when_set_to_work_only(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let _asks = lookups(&mut h);
    // Conferencing (4): the second row is the automatic call; one step
    // forward takes it from every calendar to work accounts only.
    h.keys("ctrl-, 4 down right escape");
    assert_eq!(
        h.read(|v| v.prefs.auto_meet),
        calzero::view::prefs::AutoMeet::WorkOnly
    );
    h.keys("f");
    h.cx.simulate_input("pat@example.com");
    h.cx.run_until_parked();
    h.keys("enter");
    h.cx.update(|window, cx| h.view.update(cx, |v, cx| v.create_by_key(window, cx)));
    h.cx.simulate_input("Catch-up");
    h.keys("enter enter");
    let insert = next_insert(&mut h);
    let event = body(&insert);
    assert_eq!(event["attendees"][1]["email"], "pat@example.com");
    assert!(event.get("conferenceData").is_none(), "{event}");
}

#[gpui::test]
fn an_invitation_put_aside_leaves_the_inbox_and_stays_unanswered(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    h.store_put(
        cal,
        invitation(
            "once",
            "2026-11-20T15:00:00+01:00",
            "2026-11-20T16:00:00+01:00",
            "needsAction",
        ),
    );
    h.reload();
    h.keys("i");
    h.cx.run_until_parked();
    assert_eq!(h.read(|v| v.invites.list.len()), 1, "new: listed");
    h.keys("delete");
    h.cx.run_until_parked();
    assert!(h.read(|v| v.invites.list.is_empty()));
    assert!(h.commands.try_recv().is_err(), "nothing goes to Google");
    assert!(
        h.setting("inbox.seen").is_some_and(|s| s.contains("once")),
        "remembered"
    );
    // Read again (as after a sync): still put aside.
    h.keys("escape i");
    h.cx.run_until_parked();
    assert!(h.read(|v| v.invites.list.is_empty()));
}

#[gpui::test]
fn a_click_opens_a_floating_card_and_a_click_beside_it_closes_it(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    let width_before = h.cx.debug_bounds("day-2026-11-16").unwrap().size.width;
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(h.read(|v| v.panel.is_some()));
    // Floating: the days keep their width.
    let card = h.cx.debug_bounds("event-panel-card").expect("the card");
    let column = h.cx.debug_bounds("day-2026-11-16").expect("Monday");
    assert!(
        card.origin.x >= column.origin.x + column.size.width,
        "beside Monday's column: {card:?} {column:?}"
    );
    assert_eq!(column.size.width, width_before);
    // A click on empty grid closes it and makes no event.
    let empty = at_hour(&mut h, "2026-11-20", 20.0);
    h.cx.simulate_click(empty, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(h.read(|v| v.panel.is_none() && v.draft.is_none()));
    // Docked: the panel takes the right and the days fit beside it.
    h.cx.update(|w, cx| h.view.update(cx, |v, cx| v.toggle_panel_dock(w, cx)));
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.cx.run_until_parked();
    let day = h.cx.debug_bounds("day-2026-11-22").expect("Sunday");
    let card = h.cx.debug_bounds("event-panel-card").expect("the panel");
    assert!(day.origin.x + day.size.width <= card.origin.x + gpui::px(1.0));
}

#[gpui::test]
fn the_card_asks_who_the_guests_are_and_shows_their_names(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let asks = lookups(&mut h);
    let cal = h.keys[0];
    let mut meeting = organised(
        "sync",
        "2026-11-19T14:00:00+01:00",
        "2026-11-19T15:00:00+01:00",
    );
    meeting["attendees"] = json!([
        {"email": ME, "self": true, "organizer": true, "responseStatus": "accepted"},
        {"email": "Pat@Example.com", "responseStatus": "needsAction"},
    ]);
    h.store_put(cal, meeting);
    h.reload();
    let at = at_hour(&mut h, "2026-11-19", 14.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(h.read(|v| v.panel.is_some()));
    // Every search worker (contacts, other contacts, directory) is asked.
    let ids: Vec<u64> = std::iter::from_fn(|| asks.try_recv().ok())
        .filter_map(|a| match a {
            calzero::lookup::Ask::Identify { id, emails } => {
                assert!(emails.contains(&"pat@example.com".to_owned()), "{emails:?}");
                Some(id)
            }
            _ => None,
        })
        .collect();
    let id = *ids.first().expect("asked who the guests are");
    assert!(ids.iter().all(|&i| i == id), "one question");
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.on_answer(
                calzero::lookup::Answer::Identified {
                    id,
                    people: vec![calzero::people::Person {
                        email: "pat@example.com".into(),
                        name: Some("Pat Smith".into()),
                        photo: None,
                    }],
                },
                cx,
            )
        })
    });
    assert_eq!(
        h.read(|v| v
            .people
            .faces
            .known
            .get("pat@example.com")
            .and_then(|f| f.name.clone())),
        Some("Pat Smith".into())
    );
    // Opened again: not asked again.
    h.keys("escape");
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(
        std::iter::from_fn(|| asks.try_recv().ok())
            .all(|a| !matches!(a, calzero::lookup::Ask::Identify { .. })),
        "asked once a session"
    );
}

impl Harness<'_> {
    /// Lets `time` pass and draws the window again, as the next frames do.
    fn wait(&mut self, time: std::time::Duration) {
        self.cx.executor().advance_clock(time);
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
    }
}

#[gpui::test]
fn a_closed_dialog_moves_out_with_the_keyboard_already_back(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    h.keys("ctrl-,");
    assert!(h.read(|v| v.settings.is_some()));
    h.keys("escape");
    assert!(h.read(|v| v.settings.is_none()), "closed at once");
    assert!(h.read(|v| v.departures.settings.is_some()), "still leaving");
    let view = h.view.clone();
    let on_grid =
        h.cx.update(|window, cx| view.read(cx).grid_focus().is_focused(window));
    assert!(on_grid, "the keyboard does not wait for the motion");
    h.wait(std::time::Duration::from_millis(500));
    assert!(h.read(|v| v.departures.settings.is_none()), "gone");
}

#[gpui::test]
fn a_dialog_opened_again_on_its_way_out_is_the_open_one(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    h.keys("ctrl-, escape ctrl-,");
    assert!(h.read(|v| v.settings.is_some()));
    h.wait(std::time::Duration::from_millis(10));
    assert!(h.read(|v| v.departures.settings.is_none()));
}

#[gpui::test]
fn animations_turn_off_in_the_settings_and_dialogs_go_at_once(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    // General's eighth row.
    h.keys("ctrl-, down down down down down down down right");
    assert!(!h.read(|v| v.prefs.motion));
    h.keys("escape");
    assert!(h.read(|v| v.departures.settings.is_none()));
    h.cx.run_until_parked();
    assert_eq!(h.setting("view.motion").as_deref(), Some("0"));
}

/// The panel's event and the text of its location field.
fn panel_location(h: &mut Harness<'_>) -> Option<(calzero::view::selection::EventKey, String)> {
    let view = h.view.clone();
    h.cx.update(|_, cx| {
        let p = view.read(cx).panel.as_ref()?;
        Some((p.key.clone(), p.location.read(cx).value().to_string()))
    })
}

#[gpui::test]
fn a_late_load_for_a_closed_panel_never_fills_the_next_one(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    let cal = h.keys[0];
    let mut a = timed(
        "a",
        "2026-11-19T09:00:00+01:00",
        "2026-11-19T10:00:00+01:00",
    );
    a["location"] = json!("Room A");
    let mut b = timed(
        "b",
        "2026-11-19T11:00:00+01:00",
        "2026-11-19T12:00:00+01:00",
    );
    b["location"] = json!("Room B");
    h.library.with_store_mut(|s| {
        s.put_written(cal, a).expect("put");
        s.put_written(cal, b).expect("put");
    });
    h.reload();
    let open = |h: &mut Harness<'_>, hour: f32| {
        let at = at_hour(h, "2026-11-19", hour);
        h.cx.simulate_click(at, gpui::Modifiers::none());
        if h.read(|v| v.panel.is_none()) {
            h.keys("enter");
        }
        h.cx.run_until_parked();
    };
    open(&mut h, 9.5);
    let (key_a, place) = panel_location(&mut h).expect("A's panel");
    assert_eq!(place, "Room A");
    let view = h.view.clone();
    h.cx.update(|window, cx| view.update(cx, |v, cx| v.close_panel(window, cx)));
    assert!(h.read(|v| v.departures.panel.is_some()), "A leaves");
    h.wait(std::time::Duration::from_millis(500));
    open(&mut h, 11.5);
    let (key_b, place) = panel_location(&mut h).expect("B's panel");
    assert_ne!(key_a, key_b);
    assert_eq!(place, "Room B");
    // A's event read, answering only now, is not B's.
    h.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.panel_loaded(&key_a, Some(json!({"location": "Room A"})), window, cx)
        })
    });
    assert_eq!(
        panel_location(&mut h).map(|p| p.1).as_deref(),
        Some("Room B")
    );
}

#[gpui::test]
fn the_question_moving_out_sends_its_change_once(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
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
    assert!(h.read(|v| v.ask.is_none() && v.departures.ask.is_some()));
    let w = next_write(&mut h);
    assert_eq!(w.send, calzero::google::write::SendUpdates::All);
    // Enter again while the question is still on its way out.
    h.keys("enter");
    h.wait(std::time::Duration::from_millis(500));
    assert!(
        !matches!(h.commands.try_recv(), Ok(Command::Write(_))),
        "sent once"
    );
    assert_eq!(time_of(&mut h, "meeting").unwrap().0, "2026-11-19 13:15");
}

#[gpui::test]
fn the_sidebar_slides_and_the_days_widen_with_it(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    let view = h.view.clone();
    let width = |h: &mut Harness<'_>| {
        h.cx.update(|window, cx| view.read(cx).content_width(window))
    };
    let open = width(&mut h);
    h.keys(";");
    assert!(!h.read(|v| v.prefs.sidebar), "closed at once");
    h.wait(std::time::Duration::from_millis(60));
    let moving = width(&mut h);
    assert!(
        moving > open,
        "the days widen as it goes: {moving} > {open}"
    );
    h.wait(std::time::Duration::from_millis(500));
    let closed = width(&mut h);
    assert!(closed > moving);
    assert_eq!(closed - open, super::style::SIDEBAR_PX);
}

#[gpui::test]
fn esc_closes_the_panel_a_click_opened(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    h.store_put(
        cal,
        timed(
            "a",
            "2026-11-19T09:00:00+01:00",
            "2026-11-19T10:00:00+01:00",
        ),
    );
    h.reload();
    let at = at_hour(&mut h, "2026-11-19", 9.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    assert!(h.read(|v| v.panel.is_some()), "a click opens the panel");
    h.keys("escape");
    assert!(h.read(|v| v.panel.is_none()), "Esc closes it");
    assert!(
        !h.read(|v| v.selection.is_empty()),
        "the event stays selected"
    );
    h.keys("escape");
    assert!(h.read(|v| v.selection.is_empty()));
}

#[gpui::test]
fn e_g_opens_the_location_in_maps(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut lunch = timed(
        "lunch",
        "2026-11-19T12:00:00+01:00",
        "2026-11-19T13:00:00+01:00",
    );
    lunch["location"] = json!("Dejvická 1, Praha");
    h.store_put(cal, lunch);
    h.reload();
    let at = at_hour(&mut h, "2026-11-19", 12.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("escape");
    assert!(h.read(|v| v.panel.is_none() && !v.selection.is_empty()));
    // From the grid: the panel opens for it and the map opens.
    h.keys("e g");
    assert_eq!(
        h.cx.opened_url().as_deref(),
        Some("https://www.google.com/maps/search/?api=1&query=Dejvick%C3%A1+1%2C+Praha")
    );
    assert!(h.commands.try_recv().is_err(), "nothing is written");
}

impl Harness<'_> {
    /// Makes the window the active one, as on the desktop: focus moves
    /// then send `Blur` to the field left (an inactive test window never
    /// does).
    fn activate(&mut self) {
        self.cx.update(|window, _| window.activate_window());
        self.cx.run_until_parked();
    }

    /// The writes sent since the last look; other commands (the window's
    /// focus for the poll schedule) are passed over.
    fn writes(&mut self) -> Vec<calzero::sync::poller::Write> {
        self.cx.run_until_parked();
        std::iter::from_fn(|| self.commands.try_recv().ok())
            .filter_map(|c| match c {
                Command::Write(w) => Some(*w),
                _ => None,
            })
            .collect()
    }

    /// The one write sent since the last look.
    fn only_write(&mut self) -> calzero::sync::poller::Write {
        let mut writes = self.writes();
        assert_eq!(writes.len(), 1, "exactly one write");
        writes.remove(0)
    }
}

/// Puts `places` under the open card's location field, as Mapy.com's
/// answer would (the tests' build carries no key).
fn suggest_places(h: &mut Harness<'_>, places: &[(&str, &str)]) {
    let list = calzero::places::Suggestions::new(
        places
            .iter()
            .map(|(name, location)| calzero::places::Place {
                name: (*name).into(),
                label: "Adresa".into(),
                location: Some((*location).into()),
                zip: None,
            })
            .collect(),
    );
    let view = h.view.clone();
    h.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.panel.as_mut().expect("the card").places.list = Some(list);
            cx.notify();
        })
    });
}

#[gpui::test]
fn a_suggested_address_goes_in_and_is_the_only_thing_saved(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter");
    h.keys("e l");
    h.cx.simulate_input("Dejv");
    assert!(h.commands.try_recv().is_err(), "typing saves nothing");
    suggest_places(
        &mut h,
        &[
            ("Dejvická 1", "Praha 6 - Dejvice, Česko"),
            ("Dejvická 2", "Praha 6 - Dejvice, Česko"),
        ],
    );
    h.keys("down down");
    assert!(h.commands.try_recv().is_err(), "choosing saves nothing");
    h.keys("enter");
    let w = next_write(&mut h);
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(
        changes,
        &json!({"location": "Dejvická 2, Praha 6 - Dejvice, Česko"}),
        "the chosen place, not the fragment"
    );
    assert!(h.commands.try_recv().is_err(), "saved once");
    assert!(h.read(|v| v.panel.as_ref().unwrap().places.list.is_none()));
}

#[gpui::test]
fn e_j_with_teams_creates_a_meeting_and_puts_its_link_in(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let ms = Rc::new(FakeMs::default());
    let ops: Rc<dyn MsOps> = ms.clone();
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            v.prefs.call_provider = calzero::view::prefs::CallProvider::Teams;
            v.set_microsoft(ops, Some("alex@work.example".into()));
        })
    });
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter");
    h.keys("e j enter");
    let w = next_write(&mut h);
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(
        changes,
        &json!({"location": "https://teams.microsoft.com/l/meetup-join/xyz"}),
        "the Teams join link goes into the free location"
    );
    assert_eq!(ms.meetings.borrow().len(), 1, "one meeting made");
    assert_eq!(ms.meetings.borrow()[0].0, "alex@work.example");
}

#[gpui::test]
fn e_j_with_teams_but_no_account_asks_to_connect(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            v.prefs.call_provider = calzero::view::prefs::CallProvider::Teams;
        })
    });
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter");
    h.keys("e j enter");
    h.cx.run_until_parked();
    assert!(h.commands.try_recv().is_err(), "nothing is sent to Google");
    assert!(
        h.read(|v| v
            .status
            .write_errors
            .get("event")
            .is_some_and(|m| m.contains("Microsoft"))),
        "a notice points to Settings › Conferencing"
    );
}

const ROOM: &str = "https://acme.example/room/1";

/// A call link made in the settings, from the keyboard.
fn add_room(h: &mut Harness) -> calzero::view::prefs::CallProvider {
    // The last row of Conferencing adds one.
    h.keys("g m up enter");
    h.cx.simulate_input("Room");
    h.keys("enter");
    h.cx.simulate_input("http://plain.example");
    h.keys("enter");
    assert!(h.read(|v| v.settings.as_ref().unwrap().message.is_some()));
    h.keys("secondary-a");
    h.cx.simulate_input(ROOM);
    h.keys("enter");
    let link = h.read(|v| v.calls.links[0].clone());
    assert_eq!((link.name.as_str(), link.url.as_str()), ("Room", ROOM));
    assert!(
        h.setting("conferencing.calls")
            .is_some_and(|s| s.contains(ROOM))
    );
    h.keys("escape");
    assert!(h.read(|v| v.settings.is_none()));
    calzero::view::prefs::CallProvider::Link(link.id)
}

#[gpui::test]
fn a_call_link_is_offered_by_e_j_joined_swapped_and_removed(cx: &mut TestAppContext) {
    use calzero::view::calls::CallChoice;
    use calzero::view::prefs::CallProvider::Meet;
    let mut h = open(cx);
    let room = add_room(&mut h);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("e j");
    assert!(
        h.commands.try_recv().is_err(),
        "opening the list sends nothing"
    );
    let offers = h.read(|v| v.call_offers());
    assert_eq!(offers[0], CallChoice::Add(Meet));
    let at = offers
        .iter()
        .position(|c| *c == CallChoice::Add(room))
        .unwrap();
    for _ in 0..at {
        h.keys("down");
    }
    h.keys("enter");
    let w = next_write(&mut h);
    assert_eq!(patch_changes(&w), &json!({"location": ROOM}));
    assert_eq!(w.send, calzero::google::write::SendUpdates::None);
    assert!(
        matches!(&w.op, calzero::sync::poller::WriteOp::Patch { etag, .. } if etag.is_some()),
        "guarded by the version seen"
    );
    // The field shows it, so leaving the field takes nothing out again.
    let shown = h.cx.update(|_, cx| {
        let p = h.view.read(cx).panel.as_ref().unwrap().location.clone();
        p.read(cx).value().to_string()
    });
    assert_eq!(shown, ROOM);
    assert_eq!(
        h.read(|v| v.panel.as_ref().unwrap().details.join.clone())
            .as_deref(),
        Some(ROOM)
    );
    h.keys("e l escape");
    assert!(h.commands.try_recv().is_err(), "nothing is written over it");
    // Enter at once never swaps the call it has.
    h.keys("e j enter");
    h.cx.run_until_parked();
    assert!(h.commands.try_recv().is_err(), "nothing is chosen yet");
    assert!(h.read(|v| v.panel.as_ref().unwrap().picker.is_some()));
    // Swapped for Google Meet in one change.
    h.keys("down enter");
    let w = next_write(&mut h);
    let changes = patch_changes(&w).clone();
    assert_eq!(changes["location"], "");
    assert!(changes["conferenceData"]["createRequest"].is_object());
    // And removed: the last choice.
    let n = h.read(|v| v.call_offers().len());
    h.keys("e j");
    for _ in 0..n {
        h.keys("down");
    }
    h.keys("enter");
    let w = next_write(&mut h);
    assert_eq!(patch_changes(&w), &json!({"conferenceData": null}));
}

#[gpui::test]
fn e_j_preselects_nothing_beside_somebody_elses_call(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter e l");
    h.cx.simulate_input("https://zoom.us/j/9");
    h.keys("enter");
    let w = next_write(&mut h);
    answer(&mut h, w.request, Ok(()));
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            let p = v.panel.as_mut().unwrap();
            p.details.join = Some("https://zoom.us/j/9".into());
        })
    });
    h.keys("escape e j enter");
    assert!(h.read(|v| v.panel.as_ref().unwrap().picker.is_some()));
    assert!(h.writes().is_empty(), "nothing chosen, nothing sent");
    // The call changed under the open list: what is chosen is refused.
    h.keys("down");
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            v.panel.as_mut().unwrap().details.conference = true;
        })
    });
    h.keys("enter");
    assert!(h.writes().is_empty());
    let error = h.read(|v| v.status.write_errors.get("event").cloned().unwrap());
    assert!(error.contains("just changed"), "{error}");
}

#[gpui::test]
fn a_calendar_and_an_account_prefer_their_own_call(cx: &mut TestAppContext) {
    use calzero::view::create::Call;
    use calzero::view::prefs::CallProvider::{Meet, Teams};
    let mut h = open(cx);
    let room = add_room(&mut h);
    let id = match room {
        calzero::view::prefs::CallProvider::Link(id) => id,
        _ => unreachable!(),
    };
    let cal = h.keys[0];
    assert_eq!(h.read(|v| v.preferred_call(cal)), Meet);
    // The first account: the row after the three preferences.
    h.keys("g m down down down right right");
    h.keys("escape");
    assert_eq!(h.read(|v| v.preferred_call(cal)), Teams);
    // The calendar's own, the last of its rows, wins.
    h.cx.update(|w, cx| {
        h.view
            .update(cx, |v, cx| v.open_calendar_settings(cal, w, cx))
    });
    h.keys("up left escape escape");
    assert_eq!(h.read(|v| v.preferred_call(cal)), room);
    assert_eq!(
        h.read(|v| v.call_for(cal, None, true, false)),
        Call::Link(id)
    );
    // A new event's first call by key is it, and goes out with it.
    h.keys("c");
    h.cx.simulate_input("Sync");
    h.keys("alt-j");
    assert_eq!(h.draft_call(), Call::Link(id));
    h.keys("ctrl-enter");
    let insert = next_insert(&mut h);
    assert_eq!(body(&insert)["location"], ROOM);
    assert!(body(&insert).get("conferenceData").is_none());
    // Removed in the settings: the account's is next.
    h.keys("g m up up delete escape");
    assert!(h.read(|v| v.calls.links.is_empty()));
    assert_eq!(h.read(|v| v.preferred_call(cal)), Teams);
}

#[gpui::test]
fn a_call_for_a_whole_series_keeps_the_series_own_texts(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let ms = with_teams(&mut h, FakeMs::default(), Some("alex@work.example"));
    let cal = h.keys[0];
    let mut weekly = timed(
        "weekly",
        "2026-11-02T16:00:00+01:00",
        "2026-11-02T17:00:00+01:00",
    );
    weekly["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=6"]);
    weekly["start"]["timeZone"] = json!("Europe/Prague");
    weekly["end"]["timeZone"] = json!("Europe/Prague");
    weekly["location"] = json!("Hall");
    weekly["description"] = json!("Series agenda");
    let mut own = timed(
        "weekly_20261116T150000Z",
        "2026-11-16T16:00:00+01:00",
        "2026-11-16T17:00:00+01:00",
    );
    own["recurringEventId"] = json!("weekly");
    own["originalStartTime"] = json!({"dateTime": "2026-11-16T16:00:00+01:00"});
    own["location"] = json!("Attic");
    own["description"] = json!("Only today");
    h.library.with_store_mut(|s| {
        s.put_written(cal, weekly).expect("put");
        s.put_written(cal, own).expect("put");
    });
    h.reload();
    let at = at_hour(&mut h, "2026-11-16", 16.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("e j enter");
    // Asked first: no meeting is made for a question not answered.
    assert!(h.read(|v| v.ask.as_ref().is_some_and(|a| a.recurring)));
    assert!(ms.meetings.borrow().is_empty());
    h.keys("escape");
    assert!(ms.meetings.borrow().is_empty() && h.commands.try_recv().is_err());
    h.keys("e j enter");
    h.keys("a enter");
    let w = next_write(&mut h);
    assert_eq!(w.event_id, "weekly");
    assert_eq!(
        patch_changes(&w),
        &json!({"description": format!("Series agenda\n{JOIN}")})
    );
    assert_eq!(ms.meetings.borrow().len(), 1);
}

#[gpui::test]
fn a_late_teams_meeting_never_undoes_a_newer_choice(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let (go, held) = async_channel::bounded(1);
    with_teams(
        &mut h,
        FakeMs {
            held: Some(held),
            ..FakeMs::default()
        },
        Some("alex@work.example"),
    );
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("e j enter");
    assert!(h.commands.try_recv().is_err(), "still being made");
    // Google Meet instead.
    h.keys("e j down enter");
    let w = next_write(&mut h);
    assert!(patch_changes(&w)["conferenceData"]["createRequest"].is_object());
    go.try_send(()).unwrap();
    h.cx.run_until_parked();
    assert!(h.commands.try_recv().is_err(), "the newer choice stands");
}

#[gpui::test]
fn a_call_is_not_added_to_an_event_not_read_yet(cx: &mut TestAppContext) {
    use calzero::view::calls::CallChoice;
    use calzero::view::prefs::CallProvider::Meet;
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.cx.update(|w, cx| {
        h.view.update(cx, |v, cx| {
            v.panel.as_mut().unwrap().raw = Some(json!({}));
            v.panel_action(
                super::panel::PanelAction::Call(CallChoice::Add(Meet)),
                w,
                cx,
            );
        })
    });
    h.cx.run_until_parked();
    assert!(h.commands.try_recv().is_err());
    assert!(h.read(|v| v.status.write_errors.contains_key("event")));
}

#[gpui::test]
fn a_call_is_added_to_the_text_a_sync_brought_meanwhile(cx: &mut TestAppContext) {
    let mut h = open(cx);
    add_room(&mut h);
    let cal = h.keys[0];
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("e j down");
    let raw = h.read(|v| v.panel.as_ref().unwrap().raw.clone().unwrap());
    let mut theirs = raw.clone();
    theirs["location"] = json!("Hall");
    theirs["description"] = json!("Their agenda");
    theirs["etag"] = json!("\"v9\"");
    h.library
        .with_store_mut(|s| s.put_written(cal, theirs).expect("put"));
    // In the store, not shown yet: nothing goes out.
    h.keys("enter");
    assert!(h.commands.try_recv().is_err());
    assert!(h.read(|v| v.status.write_errors.contains_key("event")));
    // Shown: on their text, under their version.
    h.reload();
    h.keys("e j down enter");
    let w = next_write(&mut h);
    assert_eq!(
        patch_changes(&w),
        &json!({"description": format!("Their agenda\n{ROOM}")})
    );
    assert!(matches!(
        &w.op,
        calzero::sync::poller::WriteOp::Patch { etag, .. } if etag.as_deref() == Some("\"v9\"")
    ));
}

#[gpui::test]
fn a_late_teams_meeting_of_a_deleted_series_is_dropped(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let (go, held) = async_channel::bounded(1);
    with_teams(
        &mut h,
        FakeMs {
            held: Some(held),
            ..FakeMs::default()
        },
        Some("alex@work.example"),
    );
    let cal = h.keys[0];
    let mut weekly = timed(
        "weekly",
        "2026-11-02T16:00:00+01:00",
        "2026-11-02T17:00:00+01:00",
    );
    weekly["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=6"]);
    weekly["start"]["timeZone"] = json!("Europe/Prague");
    weekly["end"]["timeZone"] = json!("Europe/Prague");
    h.store_put(cal, weekly.clone());
    h.reload();
    let at = at_hour(&mut h, "2026-11-16", 16.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("e j enter");
    h.keys("a enter");
    weekly["status"] = json!("cancelled");
    h.store_put(cal, weekly);
    h.reload();
    go.try_send(()).unwrap();
    h.cx.run_until_parked();
    assert!(h.commands.try_recv().is_err(), "nothing for what is gone");
}

#[gpui::test]
fn connecting_microsoft_in_settings_remembers_the_account(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let ms = Rc::new(FakeMs::default());
    let ops: Rc<dyn MsOps> = ms.clone();
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.set_microsoft(ops, None)));
    // Settings → Conferencing (4): rows are the default call, Google Meet
    // auto-add, then the Microsoft account. Enter on the third connects it.
    h.keys("ctrl-, 4 down down enter");
    h.cx.run_until_parked();
    assert_eq!(
        h.read(|v| v.microsoft.clone()),
        Some("alex@work.example".into())
    );
    assert_eq!(
        h.setting("conferencing.microsoft_account").as_deref(),
        Some("alex@work.example"),
        "and it is stored for next time"
    );
    // Enter again disconnects it.
    h.keys("enter");
    h.cx.run_until_parked();
    assert_eq!(h.read(|v| v.microsoft.clone()), None);
    assert_eq!(ms.disconnects.borrow().len(), 1);
    assert_eq!(
        h.setting("conferencing.microsoft_account").as_deref(),
        Some("")
    );
}

#[gpui::test]
fn esc_closes_the_suggestions_then_leaves_the_field(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter e l");
    h.cx.simulate_input("Dejv");
    suggest_places(&mut h, &[("Dejvická 1", "Praha 6, Česko")]);
    h.keys("escape");
    assert!(h.read(|v| {
        let p = v.panel.as_ref().unwrap();
        p.places.list.is_none() && p.places.failed.is_none()
    }));
    let in_field = h.cx.update(|w, cx| {
        use gpui::Focusable as _;
        h.view
            .read(cx)
            .panel
            .as_ref()
            .unwrap()
            .location
            .focus_handle(cx)
            .is_focused(w)
    });
    assert!(in_field, "the first Esc only closes the list");
    // Enter with no list keeps what was typed.
    h.keys("enter");
    let w = next_write(&mut h);
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(changes, &json!({"location": "Dejv"}));
}

#[gpui::test]
fn an_answer_for_another_card_or_an_older_question_is_dropped(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter e l");
    h.cx.simulate_input("Dejv");
    let place = calzero::places::Place {
        name: "Dejvická 1".into(),
        label: "Adresa".into(),
        location: None,
        zip: None,
    };
    let view = h.view.clone();
    let key = h.read(|v| v.panel.as_ref().unwrap().key.clone());
    let other = calzero::view::selection::EventKey {
        id: "someone-else".into(),
        ..key.clone()
    };
    h.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.places_answered(&other, 4, Ok(vec![place.clone()]), cx);
            // Typing asked at least once since question 0.
            v.places_answered(&key, 0, Ok(vec![place.clone()]), cx);
        })
    });
    assert!(h.read(|v| v.panel.as_ref().unwrap().places.list.is_none()));
}

#[gpui::test]
fn a_click_on_a_suggestion_saves_it_not_the_fragment(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter e l");
    h.cx.simulate_input("Rudol");
    suggest_places(
        &mut h,
        &[
            ("Rudolfinum", "Praha 1, Česko"),
            ("Rudolfova", "Brno, Česko"),
        ],
    );
    h.cx.run_until_parked();
    let row = h.cx.debug_bounds("place-0").expect("the first suggestion");
    h.cx.simulate_click(row.center(), gpui::Modifiers::none());
    let w = h.only_write();
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(
        changes,
        &json!({"location": "Rudolfinum, Praha 1, Česko"}),
        "the place once, the fragment never"
    );
}

#[gpui::test]
fn a_saved_field_left_afterwards_sends_nothing_again(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter e l");
    h.cx.simulate_input("Dejv");
    suggest_places(&mut h, &[("Dejvická 1", "Praha 6, Česko")]);
    h.keys("down enter");
    // Enter takes the keyboard to the card: the field blurs too.
    let w = h.only_write();
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(changes, &json!({"location": "Dejvická 1, Praha 6, Česko"}));
    // Into the field and out again, nothing changed.
    h.keys("e l escape");
    assert!(h.writes().is_empty(), "a visit writes nothing");
    // The same holds for the description.
    h.keys("e w");
    h.cx.simulate_input("Agenda");
    h.keys("escape");
    let w = h.only_write();
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(changes, &json!({"description": "Agenda"}));
    h.keys("e w escape");
    assert!(h.writes().is_empty(), "the description once");
}

#[gpui::test]
fn a_click_in_a_field_of_the_card_types_there(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    assert!(h.read(|v| v.panel.is_some()), "a click opens the card");
    h.cx.run_until_parked();
    let field =
        h.cx.debug_bounds("location-field")
            .expect("the location field");
    h.cx.simulate_click(field.center(), gpui::Modifiers::none());
    h.cx.simulate_input("Dejvice");
    assert_eq!(panel_value(&mut h, |p| &p.location), "Dejvice");
    // A press on the card's bare header takes the keyboard to the card.
    let card = h.cx.debug_bounds("event-panel-card").expect("the card");
    let header = card.origin + gpui::point(gpui::px(40.0), gpui::px(12.0));
    h.cx.simulate_click(header, gpui::Modifiers::none());
    let view = h.view.clone();
    let on_card =
        h.cx.update(|w, cx| view.read(cx).panel.as_ref().unwrap().focus.is_focused(w));
    assert!(on_card, "the card has the keyboard");
    let w = h.only_write();
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(
        changes,
        &json!({"location": "Dejvice"}),
        "leaving saved it once"
    );
}

#[gpui::test]
fn settings_go_by_section_from_the_keyboard(cx: &mut TestAppContext) {
    use calzero::view::settings::Section;
    let mut h = open(cx);
    h.keys("g n");
    assert_eq!(
        h.read(|v| v.settings.as_ref().map(|s| s.section)),
        Some(Section::Notifications),
        "G N opens Notifications"
    );
    // The upcoming-meeting alert: from 1 minute to 2 minutes before.
    h.keys("down right");
    assert_eq!(
        h.read(|v| v.prefs.meeting_alert),
        calzero::view::prefs::MeetingAlert::Before(2)
    );
    h.keys("tab");
    assert_eq!(
        h.read(|v| v.settings.as_ref().unwrap().section),
        Section::Conferencing
    );
    h.keys("shift-tab shift-tab 1");
    assert_eq!(
        h.read(|v| v.settings.as_ref().unwrap().section),
        Section::General
    );
    h.keys("escape");
    assert!(h.read(|v| v.settings.is_none()));
    h.cx.run_until_parked();
    assert_eq!(h.setting("notify.meeting_alert").as_deref(), Some("2"));
}

#[gpui::test]
fn a_calendars_default_reminders_are_set_from_the_settings(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("g c");
    let first = h.read(|v| v.snapshot.rows[0].clone());
    h.keys("enter");
    assert_eq!(
        h.read(|v| v.settings.as_ref().unwrap().calendar),
        Some(first.key),
        "Enter opens the calendar"
    );
    // The fourth row is the reminders field; Enter goes into it.
    h.keys("down down down enter");
    // Typed letters stay in the field: `j` and `k` move nothing.
    h.cx.simulate_input("1j");
    let typed = h.read(|v| v.settings.as_ref().unwrap().calendar_at);
    assert_eq!(typed, 3, "the row stays");
    h.cx.update(|w, cx| {
        let field = h.view.read(cx).settings.as_ref().unwrap().reminders.clone();
        field.update(cx, |f, cx| f.set_value("15m, 1h email", w, cx));
    });
    assert!(h.commands.try_recv().is_err(), "nothing until Enter");
    h.keys("enter");
    let Ok(Command::List(change)) = h.commands.try_recv() else {
        panic!("a calendar-list change")
    };
    assert_eq!(change.calendar_id, first.calendar_id);
    let calzero::sync::poller::ListOp::DefaultReminders { reminders, etag } = &change.op else {
        panic!("default reminders")
    };
    assert_eq!(
        reminders,
        &json!([{"method": "popup", "minutes": 15}, {"method": "email", "minutes": 60}])
    );
    assert_eq!(etag, &first.etag);
    // Esc: back to the list, then closed.
    h.keys("escape");
    assert!(h.read(|v| v.settings.as_ref().unwrap().calendar.is_none()));
    h.keys("escape");
    assert!(h.read(|v| v.settings.is_none()));
}

#[gpui::test]
fn reminders_that_do_not_read_send_nothing_and_say_why(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("g c enter down down down enter");
    h.cx.simulate_input("soon");
    h.keys("enter");
    assert!(h.commands.try_recv().is_err());
    let message = h.read(|v| v.settings.as_ref().unwrap().message.clone());
    assert!(message.is_some_and(|m| m.contains("does not read")));
}

#[gpui::test]
fn reminders_in_the_command_menu_find_the_calendars_settings(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("ctrl-k");
    h.cx.simulate_input("reminders");
    let titles = h.read(|v| {
        let m = v.commands_menu.as_ref().unwrap();
        m.shown
            .iter()
            .map(|&i| m.entries[i].title.clone())
            .collect::<Vec<_>>()
    });
    assert!(
        titles.iter().any(|t| t.starts_with("Settings: calendars")),
        "{titles:?}"
    );
    assert!(
        titles
            .iter()
            .any(|t| t.starts_with("Settings: notifications"))
    );
}

#[gpui::test]
fn a_new_invitation_is_announced_and_the_waiting_ones_are_not(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let read = |h: &mut Harness<'_>| {
        let view = h.view.clone();
        h.cx.update(|_, cx| view.update(cx, |v, cx| v.refresh_invites(true, cx)));
        h.cx.run_until_parked();
    };
    let sent_at = |id: &str, start: &str, end: &str, updated: &str| {
        let mut e = invitation(id, start, end, "needsAction");
        e["updated"] = json!(updated);
        e
    };
    // The run starts at 10:00 UTC (the harness's now).
    let start: jiff::Timestamp = "2026-11-18T10:00:00Z".parse().unwrap();
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.restart_announcements(start)));
    // Sent before the run (a first sync brings it in late): passed over.
    h.store_put(
        cal,
        sent_at(
            "waiting",
            "2026-11-19T10:00:00+01:00",
            "2026-11-19T11:00:00+01:00",
            "2026-11-17T08:00:00Z",
        ),
    );
    read(&mut h);
    assert!(
        h.read(|v| v.reminders.invited.is_empty()),
        "older than the run"
    );
    // Sent during the run: announced, once.
    h.store_put(
        cal,
        sent_at(
            "fresh",
            "2026-11-20T10:00:00+01:00",
            "2026-11-20T11:00:00+01:00",
            "2026-11-18T10:05:00Z",
        ),
    );
    read(&mut h);
    assert_eq!(h.read(|v| v.reminders.invited.clone()), ["fresh"]);
    read(&mut h);
    assert_eq!(h.read(|v| v.reminders.invited.len()), 1, "once");

    // Off in the settings: nothing announced.
    h.cx.update(|_, cx| {
        h.view
            .update(cx, |v, _| v.prefs.invite_notifications = false)
    });
    h.store_put(
        cal,
        sent_at(
            "quiet",
            "2026-11-20T14:00:00+01:00",
            "2026-11-20T15:00:00+01:00",
            "2026-11-18T10:06:00Z",
        ),
    );
    read(&mut h);
    assert_eq!(h.read(|v| v.reminders.invited.len()), 1);
}

#[gpui::test]
fn the_dialog_says_what_google_answered_about_default_reminders(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("g c enter down down down enter");
    h.cx.update(|w, cx| {
        let field = h.view.read(cx).settings.as_ref().unwrap().reminders.clone();
        field.update(cx, |f, cx| f.set_value("30m", w, cx));
    });
    h.keys("enter");
    let Ok(Command::List(change)) = h.commands.try_recv() else {
        panic!("a calendar-list change")
    };
    let message = |h: &mut Harness<'_>| h.read(|v| v.settings.as_ref().unwrap().message.clone());
    assert_eq!(message(&mut h).as_deref(), Some("Sending to Google…"));
    // Again before Google answered: nothing more is sent.
    h.keys("enter enter");
    assert!(h.commands.try_recv().is_err(), "one change on its way");
    assert!(message(&mut h).unwrap().contains("still on its way"));
    // Google says the entry changed meanwhile: the dialog says so.
    let view = h.view.clone();
    h.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.written(
                change.request,
                Err(calzero::sync::Error::Api(
                    calzero::google::ApiError::Conflict,
                )),
                cx,
            )
        })
    });
    let said = message(&mut h).unwrap();
    assert!(said.contains("settings changed at Google"), "{said}");
    assert!(!said.contains("event"), "{said}");
}

/// A wheel's notches (positive: up, or left) over the middle of the window.
fn notch(h: &mut Harness<'_>, x: f32, y: f32) {
    let at = gpui::point(gpui::px(900.0), gpui::px(500.0));
    h.cx.simulate_event(gpui::MouseMoveEvent {
        position: at,
        ..Default::default()
    });
    h.cx.simulate_event(gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Lines(gpui::point(3.0 * x, 3.0 * y)),
        ..Default::default()
    });
}

/// Lets frames pass until the hours rest; where they were in each.
fn hours_by_frame(h: &mut Harness<'_>) -> Vec<f32> {
    (0..40)
        .map(|_| {
            h.cx.executor()
                .advance_clock(std::time::Duration::from_millis(10));
            let view = h.view.clone();
            h.cx.update(|window, cx| {
                super::wheel::frame(&view, window, cx);
                window.refresh();
            });
            h.cx.run_until_parked();
            h.read(|v| f32::from(v.scroll.offset().y))
        })
        .collect()
}

#[gpui::test]
fn a_notch_of_the_wheel_scrolls_the_hours_smoothly(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| v.scroll_pending = None);
    });
    let before = h.read(|v| f32::from(v.scroll.offset().y));
    notch(&mut h, 0.0, -1.0);
    assert_eq!(
        h.read(|v| f32::from(v.scroll.offset().y)),
        before,
        "no jump"
    );
    let seen = hours_by_frame(&mut h);
    let end = *seen.last().expect("frames");
    assert!(end < before - 30.0, "{before} {seen:?}");
    let between = seen.iter().filter(|y| **y < before && **y > end).count();
    assert!(between >= 4, "{seen:?}");
    assert!(seen.windows(2).all(|w| w[1] <= w[0]), "{seen:?}");
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 16));
    // An arrow glides too.
    h.keys("up");
    let seen = hours_by_frame(&mut h);
    let hour = h.read(|v| v.last_hour_px);
    let moved = seen.last().expect("frames") - end;
    assert!((moved - hour).abs() < 1.0, "{moved} of {hour}");
}

#[gpui::test]
fn a_notch_sideways_slides_a_week_in(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| v.scroll_pending = None);
    });
    let hours = h.read(|v| f32::from(v.scroll.offset().y));
    notch(&mut h, 1.0, 0.0);
    notch(&mut h, -1.0, 0.0);
    notch(&mut h, -1.0, 0.0);
    assert_eq!(h.read(|v| f32::from(v.scroll.offset().y)), hours);
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.pan.reset()));
    notch(&mut h, 1.0, 0.0);
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.pan.reset()));
    notch(&mut h, -1.0, 0.0);
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 23));
    let w = h.read(|v| v.last_period_px);
    let at = h.read(|v| v.pan.offset());
    assert!(at < -w / 4.0, "the old week is still there: {at} of {w}");
    // One back on the way: from where it is, nothing jumps.
    notch(&mut h, 1.0, 0.0);
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 16));
    let back = h.read(|v| v.pan.offset());
    assert!(back >= 0.0 && back < w, "{back}");
    hours_by_frame(&mut h);
    assert_eq!(h.read(|v| v.pan.offset()), 0.0);
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 16));
}

#[gpui::test]
fn a_notch_over_the_month_is_a_month_and_over_a_dialog_scrolls_it(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    h.keys("m");
    notch(&mut h, 0.0, -1.0);
    assert_eq!(h.read(|v| v.period.start().month()), 12);
    assert!(h.read(|v| v.pan.offset()) != 0.0, "it slides");
    hours_by_frame(&mut h);
    h.keys("ctrl-,");
    hours_by_frame(&mut h);
    notch(&mut h, 0.0, -1.0);
    hours_by_frame(&mut h);
    assert_eq!(h.read(|v| v.period.start().month()), 12);
}

#[gpui::test]
fn without_motion_a_notch_jumps(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| v.scroll_pending = None);
    });
    let before = h.read(|v| f32::from(v.scroll.offset().y));
    notch(&mut h, 0.0, -1.0);
    assert!(h.read(|v| f32::from(v.scroll.offset().y)) < before);
    notch(&mut h, -1.0, 0.0);
    assert_eq!(h.read(|v| v.period.start()), date(2026, 11, 23));
    assert_eq!(h.read(|v| v.pan.offset()), 0.0);
}

/// A pinch at `y` in the window: `deltas` one event each, between a start
/// and an end.
fn pinch(h: &mut Harness<'_>, y: f32, deltas: &[f32]) {
    use gpui::TouchPhase::{Ended, Moved, Started};
    let moves = deltas.iter().map(|d| (*d, Moved));
    for (delta, phase) in std::iter::once((0.0, Started))
        .chain(moves)
        .chain([(0.0, Ended)])
    {
        h.cx.simulate_event(gpui::PinchEvent {
            position: gpui::point(gpui::px(900.0), gpui::px(y)),
            delta,
            phase,
            ..Default::default()
        });
    }
    h.cx.run_until_parked();
}

/// The hour of the day at `y` in the window.
fn hour_at(h: &mut Harness<'_>, y: f32) -> f32 {
    h.read(|v| {
        let top = f32::from(v.scroll.bounds().top() + v.scroll.offset().y);
        (y - top) / v.last_hour_px
    })
}

/// How far the hours can be scrolled; none when the whole day shows.
fn hours_beyond(h: &mut Harness<'_>) -> f32 {
    h.read(|v| f32::from(v.scroll.max_offset().y).abs())
}

/// The hours at noon in the middle, scrolled there by nobody else.
fn at_noon(h: &mut Harness<'_>) {
    h.cx.update(|window, cx| {
        h.view.update(cx, |v, _| {
            v.scroll_pending = None;
            let y = -7.0 * v.last_hour_px;
            v.scroll.set_offset(gpui::point(gpui::px(0.0), gpui::px(y)));
        });
        window.refresh();
    });
    h.cx.run_until_parked();
}

#[gpui::test]
fn a_pinch_stretches_the_hours_around_the_mouse_and_is_kept(cx: &mut TestAppContext) {
    let mut h = open(cx);
    at_noon(&mut h);
    let (before, under) = (h.read(|v| v.last_hour_px), hour_at(&mut h, 500.0));
    pinch(&mut h, 500.0, &[0.05; 6]);
    let after = h.read(|v| v.last_hour_px);
    // macOS tells each event's growth, the others the fingers' scale.
    let grown = if cfg!(target_os = "macos") {
        1.05f32.powi(6)
    } else {
        1.3
    };
    let want = before * grown;
    assert!((after - want).abs() < 0.5, "{after}, not {want}");
    let now = hour_at(&mut h, 500.0);
    assert!((now - under).abs() < 0.02, "{under} went to {now}");
    // Let go, it is stored; nothing else waits for it.
    let kept = h.setting("view.hours_per_screen").expect("stored");
    let hours: f32 = kept.parse().expect("hours");
    assert!((hours - 12.0 / grown).abs() < 0.02, "{kept}");
    // Over the month there are no hours to zoom.
    h.keys("m");
    pinch(&mut h, 500.0, &[0.2]);
    assert_eq!(h.setting("view.hours_per_screen"), Some(kept));
}

#[gpui::test]
fn pinched_together_the_whole_day_fits_and_stays_fitted(cx: &mut TestAppContext) {
    let mut h = open(cx);
    at_noon(&mut h);
    assert!(hours_beyond(&mut h) > 100.0);
    pinch(&mut h, 500.0, &[-0.3; 8]);
    assert_eq!(h.setting("view.hours_per_screen").as_deref(), Some("day"));
    assert!(hours_beyond(&mut h) < 0.5);
    let tall = h.read(|v| v.last_hour_px);
    // A lower window, a week with another all-day lane, a bar on top.
    h.cx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(700.0)));
    h.cx.run_until_parked();
    assert!(h.read(|v| v.last_hour_px) < tall);
    assert!(hours_beyond(&mut h) < 0.5);
    h.keys("shift-right");
    assert!(hours_beyond(&mut h) < 0.5);
    h.keys("shift-left ctrl-shift-a");
    assert!(hours_beyond(&mut h) < 0.5);
    let without = h.read(|v| v.last_hour_px);
    offer_update(&mut h, calzero::update::Package::Apt { repo: true });
    assert!(h.read(|v| v.last_hour_px) < without, "the bar takes room");
    assert!(hours_beyond(&mut h) < 0.5);
    // Back to the usual height by its key, and to the day by its own.
    h.keys("ctrl-shift-0");
    assert!(hours_beyond(&mut h) > 100.0);
    h.keys("ctrl-shift-9");
    assert!(hours_beyond(&mut h) < 0.5);
}

#[gpui::test]
fn the_wheel_with_ctrl_zooms_and_without_it_scrolls(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    at_noon(&mut h);
    let at = gpui::point(gpui::px(900.0), gpui::px(500.0));
    let ctrl = |h: &mut Harness<'_>, y: f32| {
        h.cx.simulate_event(gpui::ScrollEvent {
            position: at,
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0 * y)),
            modifiers: gpui::Modifiers::control(),
            ..Default::default()
        });
    };
    let (before, under) = (h.read(|v| v.last_hour_px), hour_at(&mut h, 500.0));
    ctrl(&mut h, 1.0);
    assert!(h.read(|v| v.last_hour_px) < before * 1.1, "no jump");
    hours_by_frame(&mut h);
    let after = h.read(|v| v.last_hour_px);
    assert!((after / before - 1.15).abs() < 0.01, "{before} {after}");
    let now = hour_at(&mut h, 500.0);
    assert!((now - under).abs() < 0.02, "{under} went to {now}");
    // Stored once it rests.
    h.cx.executor()
        .advance_clock(std::time::Duration::from_millis(500));
    h.cx.run_until_parked();
    let kept = h.setting("view.hours_per_screen").expect("stored");
    assert!((kept.parse::<f32>().expect("hours") - 12.0 / 1.15).abs() < 0.05);
    // Down: shorter hours, never a scroll.
    ctrl(&mut h, -1.0);
    hours_by_frame(&mut h);
    assert!((h.read(|v| v.last_hour_px) / before - 1.0).abs() < 0.01);
    let (height, y) = h.read(|v| (v.last_hour_px, v.scroll.offset().y));
    notch(&mut h, 0.0, -1.0);
    hours_by_frame(&mut h);
    assert_eq!(h.read(|v| v.last_hour_px), height);
    assert!(h.read(|v| v.scroll.offset().y) < y);
}

#[gpui::test]
fn a_pinch_over_a_dialog_leaves_the_hours(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let before = h.read(|v| v.last_hour_px);
    h.keys("ctrl-,");
    let dialog = h.cx.debug_bounds("settings").map(|b| b.center().y);
    pinch(&mut h, dialog.map_or(400.0, f32::from), &[0.2; 3]);
    assert_eq!(h.read(|v| v.last_hour_px), before);
}

#[gpui::test]
fn a_zoom_not_at_rest_is_stored_when_calzero_ends(cx: &mut TestAppContext) {
    let h = open(cx);
    h.cx.simulate_event(gpui::PinchEvent {
        position: gpui::point(gpui::px(900.0), gpui::px(500.0)),
        delta: 0.5,
        phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    assert_eq!(h.setting("view.hours_per_screen"), None);
    let mut quit = || {
        let kept =
            h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.keep_prefs(cx)));
        kept.expect("a store").detach();
        h.cx.run_until_parked();
        h.setting("view.hours_per_screen")
    };
    assert_eq!(quit().as_deref(), Some("8.0"));
    assert_eq!(quit().as_deref(), Some("8.0"), "nothing more to store");
}

/// The wheel turned by `notches` at `at`, with `modifiers`.
fn wheel(
    h: &mut Harness<'_>,
    at: gpui::Point<gpui::Pixels>,
    notches: f32,
    modifiers: gpui::Modifiers,
) {
    h.cx.simulate_event(gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0 * notches)),
        modifiers,
        ..Default::default()
    });
    h.cx.run_until_parked();
}

#[gpui::test]
fn after_a_zoom_ctrl_v_pastes_where_the_still_mouse_now_is(cx: &mut TestAppContext) {
    let mut h = open(cx);
    at_noon(&mut h);
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("escape ctrl-c");
    let at = at_hour(&mut h, "2026-11-19", 17.05);
    h.cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
    h.keys("ctrl-shift-9");
    let hour = hour_at(&mut h, f32::from(at.y));
    assert!((hour - 17.05).abs() > 0.5, "another time: {hour}");
    h.writes();
    h.keys("ctrl-v");
    let pasted = next_insert(&mut h);
    let slot = (hour * 4.0).floor() / 4.0;
    let want = format!(
        "2026-11-19T{:02}:{:02}:00+01:00",
        slot as u32,
        (slot.fract() * 60.0) as u32
    );
    assert_eq!(body(&pasted)["start"]["dateTime"], want);
}

#[gpui::test]
fn ctrl_v_pastes_only_where_the_mouse_shows_a_time(cx: &mut TestAppContext) {
    let mut h = open(cx);
    at_noon(&mut h);
    let none = gpui::Modifiers::none();
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, none);
    h.keys("escape ctrl-c");
    h.writes();
    let thursday = at_hour(&mut h, "2026-11-19", 15.05);
    // On a day's header no hour is under the mouse.
    let header = gpui::point(
        thursday.x,
        h.read(|v| v.days_top()) + gpui::px(super::style::DAY_HEADER_PX / 2.0),
    );
    h.cx.simulate_mouse_move(header, None, none);
    h.keys("ctrl-v");
    assert!(h.writes().is_empty());
    assert!(
        h.read(|v| v.status.notice.clone())
            .is_some_and(|n| n.contains("Point at"))
    );
    // The month and the agenda show other days there than the week did.
    for view in ["m", "l"] {
        h.cx.simulate_mouse_move(thursday, None, none);
        h.keys(view);
        assert!(h.read(|v| !v.shows_hours()), "{view}");
        h.keys("ctrl-v");
        h.cx.simulate_mouse_move(thursday, None, none);
        h.keys("ctrl-v");
        assert!(h.writes().is_empty(), "{view}");
        h.keys("w");
    }
    // Picked in the menu with the mouse: where that was before.
    h.cx.simulate_mouse_move(thursday, None, none);
    h.keys("ctrl-k");
    h.cx.simulate_input("paste under");
    let row = at_hour(&mut h, "2026-11-18", 12.0);
    h.cx.simulate_mouse_move(row, None, none);
    h.keys("enter");
    let pasted = next_insert(&mut h);
    assert_eq!(
        body(&pasted)["start"]["dateTime"],
        "2026-11-19T15:00:00+01:00"
    );
}

#[gpui::test]
fn an_all_day_event_is_pasted_on_the_day_whose_header_is_pointed_at(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut trip = timed("trip", "", "");
    trip["start"] = json!({"date": "2026-11-17"});
    trip["end"] = json!({"date": "2026-11-18"});
    h.store_put(cal, trip);
    h.reload();
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            let key = calzero::view::selection::EventKey {
                cal,
                id: "trip".into(),
            };
            v.selection.set(vec![key]);
        })
    });
    h.keys("ctrl-c");
    let x = at_hour(&mut h, "2026-11-20", 12.0).x;
    let y = h.read(|v| v.days_top()) + gpui::px(super::style::DAY_HEADER_PX / 2.0);
    let none = gpui::Modifiers::none();
    h.cx.simulate_mouse_move(gpui::point(x, y), None, none);
    h.writes();
    h.keys("ctrl-v");
    assert_eq!(body(&next_insert(&mut h))["start"]["date"], "2026-11-20");
    // Not from the toolbar above it.
    h.cx.simulate_mouse_move(gpui::point(x, gpui::px(5.0)), None, none);
    h.keys("ctrl-v");
    assert!(h.writes().is_empty());
}

#[gpui::test]
fn a_day_long_drag_rests_though_the_lane_changes_the_fitted_hours(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    let mut trip = timed("trip", "", "");
    trip["start"] = json!({"date": "2026-11-16"});
    trip["end"] = json!({"date": "2026-11-18"});
    h.store_put(cal, trip);
    h.reload();
    h.keys("ctrl-shift-9");
    let none = gpui::Modifiers::none();
    let height = h.read(|v| v.last_hour_px);
    let edge = at_hour(&mut h, "2026-11-16", 10.0 - 2.0 / height);
    let mut lane_grew = false;
    for y in 0..30 {
        let mut to = at_hour(&mut h, "2026-11-17", 9.0);
        to.y += gpui::px(2.0 * y as f32 - 30.0);
        drag(&mut h, edge, to, none);
        let rests = h.read(|v| v.event_drag.as_ref().map(|d| d.to));
        lane_grew |= h.read(|v| v.last_hour_px) < height;
        for _ in 0..3 {
            h.cx.update(|window, _| window.refresh());
            h.cx.run_until_parked();
            assert_eq!(h.read(|v| v.event_drag.as_ref().map(|d| d.to)), rests);
        }
        h.cx.update(|_, cx| {
            h.view.update(cx, |v, cx| {
                v.event_drag = None;
                cx.notify();
            })
        });
        h.cx.run_until_parked();
    }
    assert!(lane_grew, "it was a day long in some");
}

#[gpui::test]
fn ctrl_held_to_zoom_in_a_drag_does_not_skip_the_question(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let mut meeting = timed(
        "meeting",
        "2026-11-19T13:00:00+01:00",
        "2026-11-19T14:00:00+01:00",
    );
    meeting["attendees"] = json!([{"email": ME, "self": true}, {"email": "guest@example.com"}]);
    let cal = h.keys[0];
    h.store_put(cal, meeting);
    h.reload();
    at_noon(&mut h);
    let (none, ctrl) = (gpui::Modifiers::none(), gpui::Modifiers::control());
    let left = gpui::MouseButton::Left;
    let from = at_hour(&mut h, "2026-11-19", 13.5);
    let to = at_hour(&mut h, "2026-11-20", 15.5);
    drag(&mut h, from, to, none);
    wheel(&mut h, to, -20.0, ctrl);
    assert!(hours_beyond(&mut h) < 0.5, "the whole day");
    // It is where the mouse now is, though that has not moved.
    let (dragged, under) = h.read(|v| {
        let drag = v.event_drag.as_ref().expect("still dragged");
        (drag.to, v.minute_at_point(to).expect("on the grid"))
    });
    assert_eq!(dragged, under);
    h.cx.simulate_mouse_up(to, left, ctrl);
    h.cx.run_until_parked();
    assert!(h.read(|v| v.ask.is_some()), "guests: it asks");
    assert!(h.writes().is_empty());
    h.keys("escape");
    // Ctrl let go and pressed again is meant: at once, as without a zoom.
    let from = at_hour(&mut h, "2026-11-19", 13.5);
    let to = at_hour(&mut h, "2026-11-20", 15.5);
    drag(&mut h, from, to, none);
    wheel(&mut h, to, 1.0, ctrl);
    h.cx.simulate_mouse_move(to, left, none);
    h.cx.simulate_mouse_move(to, left, ctrl);
    h.cx.simulate_mouse_up(to, left, ctrl);
    h.cx.run_until_parked();
    assert!(h.read(|v| v.ask.is_none()));
    let sent = h.writes();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].send, calzero::google::write::SendUpdates::None);
}

#[gpui::test]
fn a_key_pressed_while_a_scroll_coasts_does_not_zoom(cx: &mut TestAppContext) {
    let mut h = open(cx);
    at_noon(&mut h);
    let fingers = |h: &mut Harness<'_>, y: f32, modifiers, touch_phase, after_ms| {
        h.cx.executor()
            .advance_clock(std::time::Duration::from_millis(after_ms));
        h.cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(gpui::px(900.0), gpui::px(500.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(y))),
            modifiers,
            touch_phase,
            ..Default::default()
        });
        h.cx.run_until_parked();
        h.read(|v| (v.last_hour_px, f32::from(v.scroll.offset().y)))
    };
    let (none, ctrl) = (gpui::Modifiers::none(), gpui::Modifiers::control());
    use gpui::TouchPhase::{Ended, Moved, Started};
    let (height, y) = fingers(&mut h, 0.0, none, Started, 0);
    fingers(&mut h, -20.0, none, Moved, 16);
    fingers(&mut h, 0.0, none, Ended, 16);
    // The fingers are off; what macOS sends after them goes on scrolling.
    assert_eq!(fingers(&mut h, -20.0, ctrl, Moved, 16), (height, y - 40.0));
    assert_eq!(fingers(&mut h, -5.0, ctrl, Moved, 16), (height, y - 45.0));
    // Fingers put down with Ctrl zoom, whatever comes after.
    fingers(&mut h, 0.0, ctrl, Started, 16);
    let (taller, _) = fingers(&mut h, 50.0, ctrl, Moved, 16);
    assert!((taller / height - 0.2f32.exp()).abs() < 0.01);
    assert!(fingers(&mut h, 25.0, none, Moved, 16).0 > taller);
    // After a pause it is another scroll.
    let (height, y) = fingers(&mut h, 0.0, none, Moved, 200);
    assert_eq!(fingers(&mut h, -10.0, none, Moved, 16), (height, y - 10.0));
}

#[gpui::test]
fn a_notch_right_after_a_zoom_still_scrolls(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    at_noon(&mut h);
    // How far a notch goes by itself.
    let y = |h: &mut Harness<'_>| h.read(|v| f32::from(v.scroll.offset().y));
    let before = y(&mut h);
    notch(&mut h, 0.0, -1.0);
    hours_by_frame(&mut h);
    let alone = before - y(&mut h);
    assert!(alone > 30.0);
    let at = gpui::point(gpui::px(900.0), gpui::px(500.0));
    let height = h.read(|v| v.last_hour_px);
    let under = hour_at(&mut h, 500.0);
    wheel(&mut h, at, 1.0, gpui::Modifiers::control());
    notch(&mut h, 0.0, -1.0);
    hours_by_frame(&mut h);
    let now = h.read(|v| v.last_hour_px);
    assert!((now / height - 1.15).abs() < 0.01, "the whole zoom");
    // As far; what it scrolled before the zoom ended grew with the hours.
    let scrolled = (hour_at(&mut h, 500.0) - under) * now;
    assert!(
        (alone - 1.0..alone * 1.15 + 1.0).contains(&scrolled),
        "{scrolled}, alone {alone}"
    );
}

/// Drags row `from` of the list to `to` and lets it go there.
fn drag_row(h: &mut Harness<'_>, from: usize, to: gpui::Point<gpui::Pixels>) {
    let left = gpui::MouseButton::Left;
    let none = gpui::Modifiers::none();
    let row = leaked(format!("calendar-row-{from}"));
    let at = h.cx.debug_bounds(row).expect("the row").center();
    h.cx.simulate_mouse_down(at, left, none);
    for part in [0.5, 1.0, 1.0] {
        let p = at + (to - at).map(|d| d * part);
        h.cx.simulate_mouse_move(p, Some(left), none);
        h.cx.run_until_parked();
    }
    h.cx.simulate_mouse_up(to, left, none);
    h.cx.run_until_parked();
}

#[gpui::test]
fn calendars_are_dragged_into_another_order(cx: &mut TestAppContext) {
    let mut h = open(cx);
    with_friend(&mut h);
    let keys = |h: &mut Harness<'_>| -> Vec<CalendarKey> {
        h.read(|v| v.snapshot.rows.iter().map(|r| r.key).collect())
    };
    let before = keys(&mut h);
    let account = h.read(|v| v.snapshot.rows[0].account.clone());
    let n = h.read(|v| {
        v.snapshot
            .rows
            .iter()
            .take_while(|r| r.account == account)
            .count()
    });
    assert!(n >= 2);
    let last = leaked(format!("calendar-row-{}", n - 1));
    let to = h.cx.debug_bounds(last).expect("the row").center();
    drag_row(&mut h, 0, to);
    let mut want = before.clone();
    want[..n].rotate_left(1);
    assert_eq!(keys(&mut h), want);
    h.reload();
    assert_eq!(keys(&mut h), want, "stored");
    assert!(h.commands.try_recv().is_err(), "nothing goes to Google");
    // Let go over the grid: as it was.
    let grid = h.cx.debug_bounds("time-grid").expect("grid").center();
    drag_row(&mut h, 0, grid);
    h.cx.update(|w, _| w.refresh());
    h.cx.run_until_parked();
    assert_eq!(keys(&mut h), want);
}

#[gpui::test]
fn the_colours_unfold_and_fold(cx: &mut TestAppContext) {
    let mut h = open_moving(cx);
    let height = |h: &mut Harness<'_>| {
        let a = h.cx.debug_bounds("calendar-row-0").expect("row");
        let b = h.cx.debug_bounds("calendar-row-1").expect("row");
        f32::from(b.top() - a.bottom())
    };
    let ms = std::time::Duration::from_millis;
    let closed = height(&mut h);
    click(&mut h, "calendar-dot-0");
    h.wait(ms(40));
    let part = height(&mut h);
    h.wait(ms(200));
    let open = height(&mut h);
    assert!(closed < part && part < open, "{closed} {part} {open}");
    click(&mut h, "calendar-dot-0");
    h.wait(ms(40));
    assert!(height(&mut h) < open);
    h.wait(ms(200));
    assert_eq!(height(&mut h), closed);
}

#[gpui::test]
fn more_in_the_all_day_lane_opens_it_wherever_it_is_clicked(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    for i in 0..6 {
        h.store_put(
            cal,
            json!({
                "id": format!("day{i}"), "status": "confirmed", "etag": "\"1\"",
                "summary": format!("Day {i}"),
                "start": { "date": "2026-11-18" }, "end": { "date": "2026-11-19" },
            }),
        );
    }
    h.reload();
    let ms = std::time::Duration::from_millis;
    let grid_top = |h: &mut Harness<'_>| h.cx.debug_bounds("time-grid").expect("grid").top();
    let top = grid_top(&mut h);
    // The mouse resting on it opens the lane over the hours; away, it
    // folds; only passing by, nothing.
    let none = gpui::Modifiers::none();
    let over = h.cx.debug_bounds("all-day-more-9").expect("+N").center();
    let away = gpui::point(over.x, over.y + gpui::px(400.0));
    h.cx.simulate_mouse_move(over, None, none);
    h.cx.simulate_mouse_move(away, None, none);
    h.wait(ms(300));
    assert!(h.cx.debug_bounds("all-day-more-9").is_some(), "passing by");
    h.cx.simulate_mouse_move(over, None, none);
    h.wait(ms(150));
    assert!(h.cx.debug_bounds("all-day-more-9").is_none(), "open");
    assert_eq!(grid_top(&mut h), top, "the hours stay");
    h.cx.simulate_mouse_move(
        over + gpui::point(gpui::px(0.0), gpui::px(20.0)),
        None,
        none,
    );
    h.wait(ms(400));
    assert!(
        h.cx.debug_bounds("all-day-more-9").is_none(),
        "still over it"
    );
    h.cx.simulate_mouse_move(away, None, none);
    h.wait(ms(300));
    assert!(h.cx.debug_bounds("all-day-more-9").is_some(), "folded");
    // The Wednesday of the strip's middle week.
    let more = "all-day-more-9";
    let b = h.cx.debug_bounds(more).expect("+N");
    let right = gpui::point(b.right() - gpui::px(8.0), b.center().y);
    h.cx.simulate_click(right, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(h.read(|v| v.draft.is_none()), "no new event");
    assert!(h.cx.debug_bounds(more).is_none(), "all are shown");
    click(&mut h, "all-day-less");
    assert!(h.cx.debug_bounds(more).is_some());
    assert!(h.read(|v| v.draft.is_none()));
}

/// Six all-day events on Wednesday and the middle of its "+N".
fn crowded_lane(h: &mut Harness<'_>) -> gpui::Point<gpui::Pixels> {
    let cal = h.keys[0];
    for i in 0..6 {
        h.store_put(
            cal,
            json!({
                "id": format!("day{i}"), "status": "confirmed", "etag": "\"1\"",
                "summary": format!("Day {i}"),
                "start": { "date": "2026-11-18" }, "end": { "date": "2026-11-19" },
            }),
        );
    }
    h.reload();
    h.cx.debug_bounds("all-day-more-9").expect("+N").center()
}

#[gpui::test]
fn a_click_after_resting_on_more_opens_the_lane_and_no_event(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let at = crowded_lane(&mut h);
    let (none, left) = (gpui::Modifiers::none(), gpui::MouseButton::Left);
    let ms = std::time::Duration::from_millis;
    // Rested, opened, clicked, a pixel off.
    h.cx.simulate_mouse_move(at, None, none);
    h.wait(ms(150));
    assert!(h.cx.debug_bounds("all-day-more-9").is_none(), "open");
    h.cx.simulate_mouse_down(at, left, none);
    let near = at + gpui::point(gpui::px(1.0), gpui::px(0.0));
    h.cx.simulate_mouse_move(near, Some(left), none);
    h.cx.simulate_mouse_up(near, left, none);
    h.cx.run_until_parked();
    assert!(h.read(|v| v.panel.is_none() && v.draft.is_none() && v.event_drag.is_none()));
    assert!(h.read(|v| v.prefs.density.lane == calzero::view::density::Lane::Expanded));
    click(&mut h, "all-day-less");
    // Pressed just before it would open.
    h.cx.simulate_mouse_move(at, None, none);
    h.wait(ms(60));
    h.cx.simulate_mouse_down(at, left, none);
    h.wait(ms(100));
    h.cx.simulate_mouse_up(at, left, none);
    h.cx.run_until_parked();
    assert!(h.read(|v| v.prefs.density.lane == calzero::view::density::Lane::Expanded));
}

#[gpui::test]
fn a_drag_over_more_opens_nothing_and_a_view_change_ends_the_look(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let at = crowded_lane(&mut h);
    let (none, left) = (gpui::Modifiers::none(), gpui::MouseButton::Left);
    let ms = std::time::Duration::from_millis;
    let grid = at_hour(&mut h, "2026-11-19", 15.0);
    h.cx.simulate_mouse_down(grid, left, none);
    h.cx.simulate_mouse_move(at, Some(left), none);
    h.wait(ms(300));
    assert!(
        h.cx.debug_bounds("all-day-more-9").is_some(),
        "not in a drag"
    );
    h.cx.simulate_mouse_up(at, left, none);
    h.cx.run_until_parked();
    h.keys("escape escape");
    let away = gpui::point(at.x, at.y + gpui::px(400.0));
    h.cx.simulate_mouse_move(away, None, none);
    h.cx.simulate_mouse_move(at, None, none);
    h.wait(ms(150));
    h.keys("m w");
    assert!(
        h.cx.debug_bounds("all-day-more-9").is_some(),
        "over with it"
    );
}

#[gpui::test]
fn a_shaky_press_on_a_rows_eye_still_hides_it(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let shown = h.read(|v| v.snapshot.rows[1].shown);
    let (none, left) = (gpui::Modifiers::none(), gpui::MouseButton::Left);
    let row = h.cx.debug_bounds("calendar-row-1").expect("row").center();
    h.cx.simulate_mouse_move(row, None, none);
    h.cx.run_until_parked();
    let eye = h.cx.debug_bounds("calendar-eye-1").expect("eye").center();
    let near = eye + gpui::point(gpui::px(1.0), gpui::px(0.0));
    h.cx.simulate_mouse_move(eye, None, none);
    h.cx.simulate_mouse_down(eye, left, none);
    h.cx.simulate_mouse_move(near, Some(left), none);
    h.cx.run_until_parked();
    h.cx.simulate_mouse_up(near, left, none);
    h.cx.run_until_parked();
    assert_eq!(h.read(|v| v.snapshot.rows[1].shown), !shown);
}

#[gpui::test]
fn the_calendar_menu_gives_the_keyboard_back_to_a_field(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let _asks = lookups(&mut h);
    h.keys("f");
    let before = h.cx.update(|w, cx| w.focused(cx));
    assert!(before.is_some());
    let key = h.read(|v| v.snapshot.rows[1].key);
    let at = gpui::point(gpui::px(40.0), gpui::px(300.0));
    h.cx.update(|w, cx| {
        h.view
            .update(cx, |v, cx| v.open_calendar_menu(key, at, w, cx))
    });
    h.keys("escape");
    assert!(h.read(|v| v.menu.is_none()));
    assert!(h.cx.update(|w, cx| w.focused(cx)) == before);
}

#[gpui::test]
fn a_known_kind_of_event_has_its_illustration_unless_turned_off(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let cal = h.keys[0];
    h.store_put(
        cal,
        json!({
            "id": "trip", "status": "confirmed", "etag": "\"1\"",
            "summary": "Flight to London",
            "start": { "dateTime": "2026-11-18T13:00:00+01:00" },
            "end": { "dateTime": "2026-11-18T15:00:00+01:00" },
        }),
    );
    h.reload();
    let open_it = |h: &mut Harness<'_>, id: &str| {
        let key = h.read(|v| {
            let o = v.snapshot.occurrences.items.iter().find(|o| o.id == id);
            calzero::view::selection::EventKey::of(o.expect("there"))
        });
        h.cx.update(|w, cx| h.view.update(cx, |v, cx| v.open_panel(key, w, cx)));
        h.cx.run_until_parked();
    };
    open_it(&mut h, "trip");
    assert!(h.cx.debug_bounds("event-art").is_some());
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.prefs.art = false;
            cx.notify();
        })
    });
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("event-art").is_none());
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.prefs.art = true));
    open_it(&mut h, "team-standup");
    assert!(h.cx.debug_bounds("event-art").is_none());
}

#[gpui::test]
fn a_kept_sidebar_is_drawn_anew_only_for_what_changes_and_takes_clicks(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let dot = h.cx.debug_bounds("calendar-dot-1").expect("dot").center();
    // Frames that change nothing in it, and how often it was drawn.
    let frames = |h: &mut Harness<'_>| {
        for _ in 0..4 {
            h.cx.update(|_, cx| h.view.update(cx, |_, cx| cx.notify()));
            h.cx.run_until_parked();
        }
        h.cx.update(|_, cx| h.view.read(cx).sidebar_view.read(cx).drawn)
    };
    frames(&mut h);
    let kept = frames(&mut h);
    assert_eq!(frames(&mut h), kept, "not drawn again");
    // The first key after the mouse draws everything (GPUI's hover).
    h.keys("down");
    let kept = frames(&mut h);
    h.keys("down up");
    assert_eq!(frames(&mut h), kept, "the hours scrolled beside it");
    // A press in it works as in one drawn.
    h.cx.simulate_click(dot, gpui::Modifiers::none());
    h.cx.run_until_parked();
    let key = h.read(|v| v.snapshot.rows[1].key);
    assert_eq!(h.read(|v| v.palette_open), Some(key));
    let mut before = frames(&mut h);
    assert!(before > kept, "its colours show");
    for change in 0..6 {
        h.cx.update(|w, cx| {
            h.view.update(cx, |v, cx| match change {
                0 => v.toggle_calendar_shown(key, cx),
                1 => v.set_calendar_color(key, Some("#f83a22".into()), cx),
                2 => v.go_to_day(date(2027, 1, 5), cx),
                3 => {
                    v.mini_month = Some(date(2027, 3, 1));
                    cx.notify();
                }
                4 => {
                    v.prefs.theme = calzero::view::prefs::Theme::Light;
                    cx.notify();
                }
                _ => w.focus(&v.list_focus.clone(), cx),
            })
        });
        h.cx.run_until_parked();
        let after = frames(&mut h);
        assert!(after > before, "change {change}");
        assert_eq!(frames(&mut h), after, "and kept again");
        before = after;
    }
}

#[gpui::test]
fn the_bar_asks_the_running_app_what_is_next(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let ask = |h: &mut Harness<'_>| -> Value {
        let (tx, rx) = async_channel::bounded(1);
        h.cx.update(|window, cx| {
            h.view.update(cx, |v, cx| {
                v.on_request(calzero::control::Request::Next, tx, window, cx)
            })
        });
        h.cx.run_until_parked();
        let line = rx.try_recv().expect("an answer");
        assert!(!line.contains('\n'), "one line");
        serde_json::from_str(&line).expect("JSON")
    };
    let has = |v: &Value, title: &str| {
        let list = v["meetings"].as_array().expect("meetings");
        list.iter().any(|m| m["title"] == title)
    };
    let first = ask(&mut h);
    assert!(!has(&first, "Just added"));
    // A change the app knows of shows at once, though it keeps the list.
    let cal = h.keys[0];
    let ending = |id: &str, title: &str| {
        let mut e = timed(id, "2026-11-18T10:30:00+01:00", "2026-11-18T11:03:00+01:00");
        e["summary"] = title.into();
        e
    };
    h.store_put(cal, ending("added", "Just added"));
    assert_eq!(ask(&mut h), first, "kept until something changes");
    h.reload();
    assert!(has(&ask(&mut h), "Just added"));
    // Over, it is gone without another read.
    let mut unread = ending("unread", "Not read");
    unread["end"]["dateTime"] = "2026-11-18T12:00:00+01:00".into();
    h.store_put(cal, unread);
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, _| {
            v.fixed_now = Some("2026-11-18T10:03:30Z".parse().expect("now"));
        })
    });
    assert!(!has(&ask(&mut h), "Not read"));
    assert!(!has(&ask(&mut h), "Just added"));
}

/// A press and release low on the left, beside every dialog.
fn click_beside(h: &mut Harness) {
    let size = h.cx.update(|w, _| w.viewport_size());
    let at = gpui::point(gpui::px(6.0), size.height - gpui::px(6.0));
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.cx.run_until_parked();
}

#[gpui::test]
fn a_click_beside_a_dialog_closes_it_and_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let mut h = open(cx);
    type Open = fn(&CalendarView) -> bool;
    let dialogs: [(&str, Open); 9] = [
        ("ctrl-,", |v| v.settings.is_some()),
        ("ctrl-shift-i", |v| v.about.is_some()),
        ("a", |v| v.accounts_dialog.is_some()),
        ("shift-z", |v| v.zones_dialog.is_some()),
        ("ctrl-k", |v| v.commands_menu.is_some()),
        ("ctrl-f", |v| v.search.is_some()),
        ("c", |v| v.draft.is_some()),
        (".", |v| v.go_to.is_some()),
        ("i", |v| v.inbox.is_some()),
    ];
    for (keys, is_open) in dialogs {
        h.keys(keys);
        assert!(h.read(is_open), "{keys} opens");
        click_beside(&mut h);
        assert!(!h.read(is_open), "{keys}: closed");
        assert!(h.read(|v| v.draft.is_none()), "{keys}: nothing made");
        let view = h.view.clone();
        assert!(
            h.cx.update(|w, cx| view.read(cx).grid_focus().is_focused(w)),
            "{keys}: the keyboard is back"
        );
    }
    assert!(h.commands.try_recv().is_err(), "nothing is sent");
}

#[gpui::test]
fn a_click_on_a_dialog_keeps_it_and_the_search_of_zones_closes_alone(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("shift-z");
    click(&mut h, "zone-row-1");
    assert!(h.read(|v| v.picker.is_some()));
    click_beside(&mut h);
    assert!(h.read(|v| v.picker.is_none() && v.zones_dialog.is_some()));
    click(&mut h, "zone-row-0");
    assert!(h.read(|v| v.zones_dialog.is_some()));
}

#[gpui::test]
fn a_form_clicked_away_is_kept_for_alt_l(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("c");
    h.cx.simulate_input("Lunch");
    h.cx.run_until_parked();
    click_beside(&mut h);
    assert!(h.read(|v| v.draft.is_none() && v.last_draft.is_some()));
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn a_click_beside_the_question_drops_it_and_sends_nothing(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let solo = met_anna(&mut h);
    h.cx.simulate_click(solo, gpui::Modifiers::none());
    h.keys("enter e p");
    h.cx.simulate_input("zed@elsewhere.example");
    h.cx.run_until_parked();
    h.keys("enter");
    assert!(h.read(|v| v.ask.is_some()));
    // The second press of a double-click is not a press beside it.
    let at = gpui::point(gpui::px(6.0), gpui::px(300.0));
    h.cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: at,
        click_count: 2,
        ..Default::default()
    });
    assert!(h.read(|v| v.ask.is_some()));
    click_beside(&mut h);
    assert!(h.read(|v| v.ask.is_none()));
    assert!(h.commands.try_recv().is_err(), "nothing is sent");
}

#[gpui::test]
fn about_shows_the_app_icon(cx: &mut TestAppContext) {
    let mut h = open(cx);
    assert!(h.cx.debug_bounds("about-icon").is_none(), "no dialog yet");
    h.keys("ctrl-shift-i");
    let icon = h.cx.debug_bounds("about-icon").expect("the icon in About");
    assert_eq!(f32::from(icon.size.width), super::style::APP_ICON_PX);
}

/// A text field's key to the end of its text: `Ctrl+End`, on macOS `Cmd+↓`
/// (gpui-base binds no `Ctrl+End` there).
const TEXT_END: &str = if cfg!(target_os = "macos") {
    "cmd-down"
} else {
    "ctrl-end"
};

/// An event with Google's HTML description, its card open.
fn open_html_description<'a>(cx: &'a mut TestAppContext, html: &str) -> Harness<'a> {
    let mut h = open(cx);
    h.activate();
    let cal = h.keys[0];
    let mut e = timed(
        "html",
        "2026-11-18T10:00:00+01:00",
        "2026-11-18T11:00:00+01:00",
    );
    e["description"] = json!(html);
    h.library
        .with_store_mut(|s| s.put_written(cal, e).expect("put"));
    h.reload();
    let at = at_hour(&mut h, "2026-11-18", 10.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("enter");
    h
}

fn panel_rich(h: &mut Harness) -> calzero::view::description::Rich {
    h.cx.update(|_, cx| {
        let v = h.view.read(cx);
        v.panel
            .as_ref()
            .expect("the panel")
            .description
            .read(cx)
            .rich()
            .clone()
    })
}

fn written_description(h: &mut Harness) -> String {
    let w = h.only_write();
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    changes["description"]
        .as_str()
        .expect("the description")
        .to_owned()
}

#[gpui::test]
fn an_html_description_shows_its_marks_and_a_visit_writes_nothing(cx: &mut TestAppContext) {
    use calzero::view::description::{Mark, parse};
    let html = "<p dir=\"ltr\">Hi <b>everyone</b>,</p><p dir=\"ltr\">see \
        <a href=\"https://example.com/a\">the doc</a>.</p>";
    let mut h = open_html_description(cx, html);
    let rich = panel_rich(&mut h);
    assert_eq!(rich, parse(html));
    assert_eq!(panel_description(&mut h), "Hi everyone,\nsee the doc.");
    assert!(rich.spans().iter().any(|s| s.mark == Mark::Bold));
    // A visit writes nothing: the marks are not "changed".
    h.keys("e w escape");
    assert!(
        h.writes().is_empty(),
        "an unchanged description is not written"
    );
    // Typed text goes back as HTML, the marks kept.
    h.keys(&format!("e w {TEXT_END}"));
    h.cx.simulate_input(" Bye");
    h.keys("escape");
    let written = written_description(&mut h);
    let back = parse(&written);
    assert_eq!(back.text(), "Hi everyone,\nsee the doc. Bye");
    assert!(written.contains("<b>everyone</b>"), "{written}");
    assert!(
        written.contains("<a href=\"https://example.com/a\">the doc</a>"),
        "{written}"
    );
}

#[gpui::test]
fn ctrl_b_bolds_the_selection_and_what_is_typed_next(cx: &mut TestAppContext) {
    use calzero::view::description::Mark;
    let mut h = open_html_description(cx, "<p>one two</p>");
    // The selection: all of it.
    h.keys("e w secondary-a ctrl-b");
    assert_eq!(panel_rich(&mut h).spans().len(), 1);
    // Nothing selected: what is typed next. Off again for it.
    h.keys(&format!("{TEXT_END} ctrl-b"));
    h.cx.simulate_input(" three");
    let rich = panel_rich(&mut h);
    assert_eq!(rich.text(), "one two three");
    assert_eq!(rich.spans()[0].range, 0..7, "{rich:?}");
    assert_eq!(rich.spans()[0].mark, Mark::Bold);
    h.keys("escape");
    assert_eq!(written_description(&mut h), "<b>one two</b> three");
}

#[gpui::test]
fn ctrl_k_links_the_selection(cx: &mut TestAppContext) {
    let mut h = open_html_description(cx, "<p>the doc</p>");
    h.keys("e w secondary-a ctrl-k");
    h.cx.simulate_input("https://example.com");
    // The text's keys stay out of the link line: a half-typed address is
    // kept. (`Ctrl+I`, not `Ctrl+B`: on macOS the field moves the caret
    // left on `Ctrl+B`.)
    h.keys("ctrl-k ctrl-i");
    h.cx.simulate_input("/d");
    h.keys("enter");
    // The keyboard is back in the text; leaving it writes the link.
    h.keys("escape");
    assert_eq!(
        written_description(&mut h),
        "<a href=\"https://example.com/d\">the doc</a>"
    );
}

/// The middle of `range` of the card's description, in the window.
fn description_point(h: &mut Harness, range: std::ops::Range<usize>) -> gpui::Point<gpui::Pixels> {
    h.cx.update(|_, cx| {
        let v = h.view.read(cx);
        v.panel
            .as_ref()
            .expect("the panel")
            .description
            .read(cx)
            .bounds_of(range, cx)
            .expect("drawn")
            .center()
    })
}

fn description_focused(h: &mut Harness) -> bool {
    h.cx.update(|window, cx| {
        let v = h.view.read(cx);
        v.panel
            .as_ref()
            .expect("the panel")
            .description
            .read(cx)
            .is_focused(window, cx)
    })
}

#[gpui::test]
fn slash_searches_the_settings_and_enter_goes_to_the_row(cx: &mut TestAppContext) {
    use calzero::view::settings::Section;
    let mut h = open(cx);
    let at = |h: &mut Harness| {
        h.read(|v| {
            v.settings
                .as_ref()
                .map(|s| (s.section, s.at, s.find.is_some()))
        })
    };
    h.keys("ctrl-, /");
    assert_eq!(at(&mut h), Some((Section::General, 0, true)));
    // Letters are the search's, not the dialog's keys (`l` would change
    // a row).
    h.cx.simulate_input("links");
    h.keys("enter");
    assert_eq!(at(&mut h), Some((Section::General, 16, false)));
    assert_eq!(h.read(|v| v.prefs), Prefs::default(), "nothing changed");
    // By another name, the second of what it found.
    h.keys("ctrl-f");
    h.cx.simulate_input("trim");
    h.keys("down enter");
    assert_eq!(
        at(&mut h),
        Some((Section::General, 10, false)),
        "Meetings end"
    );
    // A row of the Out of office page, after its own rows.
    h.keys("/");
    h.cx.simulate_input("new invitations");
    h.keys("enter");
    let row = h.read(|v| {
        let s = v.settings.as_ref().unwrap();
        super::settings::row_label_at(v, s.section, s.at)
    });
    assert_eq!(row.as_deref(), Some("New invitations"));
    // A calendar by its name.
    let name = h.read(|v| v.snapshot.rows[1].name.clone());
    h.keys("/");
    h.cx.simulate_input(&name);
    h.keys("enter");
    assert_eq!(at(&mut h), Some((Section::Calendars, 1, false)));
    // Esc lets the search go, the settings stay.
    h.keys("/");
    h.cx.simulate_input("zzzz");
    h.keys("escape");
    assert_eq!(at(&mut h), Some((Section::Calendars, 1, false)));
    h.keys("escape");
    assert!(h.read(|v| v.settings.is_none()));
}

#[gpui::test]
fn the_command_menu_opens_the_settings_at_a_row(cx: &mut TestAppContext) {
    use calzero::view::settings::Section;
    let mut h = open(cx);
    h.keys("ctrl-k");
    h.cx.simulate_input("links open");
    h.keys("enter");
    assert_eq!(
        h.read(|v| v.settings.as_ref().map(|s| (s.section, s.at))),
        Some((Section::General, 16))
    );
    h.keys("escape ctrl-k");
    h.cx.simulate_input("snooze");
    h.keys("enter");
    assert_eq!(
        h.read(|v| v.settings.as_ref().map(|s| (s.section, s.at))),
        Some((Section::Notifications, 3)),
        "Snooze for"
    );
}

#[gpui::test]
fn links_open_in_the_browser_chosen_in_the_settings(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let fake = calzero::browsers::parse_entry(
        "fake.desktop",
        "[Desktop Entry]\nType=Application\nName=Fake Browser\nExec=true %u\n\
         Categories=Network;WebBrowser;\n",
        std::path::Path::new("/usr/share/applications/fake.desktop"),
    )
    .expect("a browser");
    h.cx.update(|_, cx| {
        cx.set_global(super::links::Links {
            browsers: vec![fake],
            chosen: None,
        })
    });
    let open = |h: &mut Harness, url: &str| h.cx.update(|_, cx| super::links::open(url, cx));
    open(&mut h, "https://example.com/a");
    assert_eq!(h.cx.opened_url().as_deref(), Some("https://example.com/a"));
    // General's last row.
    h.keys("ctrl-,");
    for _ in 0..16 {
        h.keys("down");
    }
    h.keys("right");
    let chosen =
        h.cx.update(|_, cx| cx.global::<super::links::Links>().chosen.clone());
    assert_eq!(chosen.as_deref(), Some("fake.desktop"));
    h.keys("escape");
    h.cx.run_until_parked();
    assert_eq!(h.setting("browser").as_deref(), Some("fake.desktop"));
    // The web goes to it (the system's handler sees nothing); mail does not.
    open(&mut h, "https://example.com/b");
    assert_eq!(h.cx.opened_url().as_deref(), Some("https://example.com/a"));
    open(&mut h, "mailto:a@example.com");
    assert_eq!(h.cx.opened_url().as_deref(), Some("mailto:a@example.com"));
    // Round, back to the system's default, stored as none.
    h.keys("ctrl-,");
    for _ in 0..16 {
        h.keys("down");
    }
    h.keys("right escape");
    h.cx.run_until_parked();
    assert_eq!(h.setting("browser").as_deref(), Some(""));
    open(&mut h, "https://example.com/c");
    assert_eq!(h.cx.opened_url().as_deref(), Some("https://example.com/c"));
}

#[gpui::test]
fn a_click_opens_a_link_of_a_description_that_is_read(cx: &mut TestAppContext) {
    let mut h = open_html_description(
        cx,
        "<p>see <a href=\"https://example.com/d\">the doc</a> or https://example.com/e</p>",
    );
    h.cx.run_until_parked();
    // Plain text is the editor's: a click there edits, opens nothing.
    let text = description_point(&mut h, 1..2);
    h.cx.simulate_click(text, gpui::Modifiers::none());
    assert_eq!(h.cx.opened_url(), None);
    h.keys("escape");
    assert!(!description_focused(&mut h));
    // Read, a link shows a hand, plain text does not.
    let doc = description_point(&mut h, 5..6);
    let hand = |h: &mut Harness| {
        h.cx.update(|_, cx| {
            let v = h.view.read(cx);
            v.panel
                .as_ref()
                .expect("the panel")
                .description
                .read(cx)
                .hand()
        })
    };
    h.cx.simulate_mouse_move(text, None, gpui::Modifiers::none());
    assert!(!hand(&mut h));
    h.cx.simulate_mouse_move(doc, None, gpui::Modifiers::none());
    assert!(hand(&mut h));
    // ... and opens on a click, leaving the field alone.
    h.cx.simulate_click(doc, gpui::Modifiers::none());
    assert_eq!(h.cx.opened_url().as_deref(), Some("https://example.com/d"));
    assert!(!description_focused(&mut h));
    // Edited, a click puts the cursor on a link; Ctrl+click opens it.
    h.keys("e w");
    let address = description_point(&mut h, 20..21);
    h.cx.simulate_mouse_move(address, None, gpui::Modifiers::none());
    assert!(!hand(&mut h), "a click would edit");
    h.cx.simulate_mouse_move(address, None, gpui::Modifiers::control());
    assert!(hand(&mut h), "Ctrl+click opens");
    h.cx.simulate_click(address, gpui::Modifiers::none());
    assert_eq!(h.cx.opened_url().as_deref(), Some("https://example.com/d"));
    assert!(description_focused(&mut h));
    h.cx.simulate_click(address, gpui::Modifiers::control());
    assert_eq!(h.cx.opened_url().as_deref(), Some("https://example.com/e"));
    h.keys("escape");
    assert!(
        h.writes().is_empty(),
        "nothing was edited, nothing is written"
    );
}

#[gpui::test]
fn a_plain_description_stays_plain_until_it_gets_a_mark(cx: &mut TestAppContext) {
    let mut h = open_html_description(cx, "plain");
    h.keys(&format!("e w {TEXT_END}"));
    h.cx.simulate_input(" text");
    h.keys("escape");
    assert_eq!(written_description(&mut h), "plain text");
    h.keys("e w secondary-a ctrl-i escape");
    assert_eq!(written_description(&mut h), "<i>plain text</i>");
}

#[gpui::test]
fn a_call_link_keeps_an_html_description_html(cx: &mut TestAppContext) {
    let mut h = open(cx);
    add_room(&mut h);
    let cal = h.keys[0];
    let mut e = timed(
        "html",
        "2026-11-18T10:00:00+01:00",
        "2026-11-18T11:00:00+01:00",
    );
    e["location"] = json!("Hall");
    e["description"] = json!("<p dir=\"ltr\"><b>Agenda</b></p>");
    h.library
        .with_store_mut(|s| s.put_written(cal, e).expect("put"));
    h.reload();
    let at = at_hour(&mut h, "2026-11-18", 10.5);
    h.cx.simulate_click(at, gpui::Modifiers::none());
    h.keys("e j down enter");
    let w = next_write(&mut h);
    assert_eq!(
        patch_changes(&w),
        &json!({"description": format!("<p dir=\"ltr\"><b>Agenda</b></p><br>{}", ROOM.replace('&', "&amp;"))})
    );
}

fn panel_description(h: &mut Harness) -> String {
    h.cx.update(|_, cx| {
        let v = h.view.read(cx);
        let p = v.panel.as_ref().expect("the panel");
        p.description.read(cx).rich().text().to_owned()
    })
}

/// A newer release offered to a deb install with calzero's repository.
fn offer_update(h: &mut Harness<'_>, package: calzero::update::Package) {
    use calzero::update::{Available, Install, Release, Version};
    let available = Available {
        release: Release {
            version: Version(9, 0, 0),
            page: "https://github.com/petronijus/calzero/releases/tag/v9.0.0".into(),
            assets: Vec::new(),
        },
        install: Install::Package(package),
    };
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.updates.state = super::update::State::Available(available);
            cx.notify();
        })
    });
    h.cx.run_until_parked();
}

#[gpui::test]
fn a_newer_release_is_offered_under_the_toolbar_and_put_off_with_alt_u(cx: &mut TestAppContext) {
    use calzero::update::Package;
    let mut h = open(cx);
    assert!(h.cx.debug_bounds("update-bar").is_none());
    offer_update(&mut h, Package::Apt { repo: true });
    assert!(h.cx.debug_bounds("update-bar").is_some());
    // A package manager's update: the command, copied.
    h.keys("ctrl-shift-u");
    let notice = h.read(|v| v.status.notice.clone()).unwrap();
    assert!(notice.contains("sudo apt update"), "{notice}");
    let copied = h.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(
        copied.as_deref(),
        Some("sudo apt update && sudo apt install --only-upgrade calzero")
    );
    assert!(h.commands.try_recv().is_err(), "nothing sent to Google");
    // Not now: gone, for this release.
    h.keys("alt-u");
    assert!(h.cx.debug_bounds("update-bar").is_none());
    assert_eq!(
        h.read(|v| v.updates.dismissed),
        Some(calzero::update::Version(9, 0, 0))
    );
}

/// GitHub and the disk as the update tests want them.
#[derive(Default)]
struct FakeUpdates {
    /// The newest release; without one GitHub is out of reach.
    release: std::sync::Mutex<Option<calzero::update::Version>>,
    /// What the next downloads end with, first to last; then they work.
    fails: std::sync::Mutex<Vec<calzero::update::Error>>,
    /// The versions put in place, and what each look was newer than.
    done: std::sync::Mutex<Vec<calzero::update::Version>>,
    looks: std::sync::Mutex<Vec<Option<calzero::update::Version>>>,
    tidied: std::sync::atomic::AtomicUsize,
    restarts: std::sync::Mutex<Vec<std::path::PathBuf>>,
}

/// Its handle: the view and the test share it.
#[derive(Clone, Default)]
struct Fake(std::sync::Arc<FakeUpdates>);

impl super::update::UpdateOps for Fake {
    fn enabled(&self) -> bool {
        true
    }

    fn detect(&self) -> calzero::update::Install {
        let bundle = "/Applications/calzero.app".into();
        calzero::update::Install::MacApp { bundle }
    }

    fn tidy(&self, _: &calzero::update::Install) {
        self.0
            .tidied
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn check(
        &self,
        have: Option<calzero::update::Version>,
    ) -> Result<Option<calzero::update::Available>, calzero::update::Error> {
        self.0.looks.lock().unwrap().push(have);
        let Some(newest) = *self.0.release.lock().unwrap() else {
            return Err(calzero::update::Error::Network("offline".into()));
        };
        Ok((Some(newest) > have).then(|| release_of(newest, self.detect())))
    }

    fn stage(
        &self,
        available: &calzero::update::Available,
    ) -> Result<super::update::PutInPlace, calzero::update::Error> {
        let mut fails = self.0.fails.lock().unwrap();
        if !fails.is_empty() {
            return Err(fails.remove(0));
        }
        let (all, version) = (self.0.clone(), available.release.version);
        Ok(Box::new(move || {
            all.done.lock().unwrap().push(version);
            let start = "/nonexistent/calzero.app".into();
            Ok(calzero::update::apply::InPlace { version, start })
        }))
    }

    fn restart(&self, program: &std::path::Path) -> Result<(), calzero::update::Error> {
        self.0.restarts.lock().unwrap().push(program.into());
        Ok(())
    }
}

/// A release with every file `install` needs.
fn release_of(
    version: calzero::update::Version,
    install: calzero::update::Install,
) -> calzero::update::Available {
    use calzero::update::{Asset, Available, Release, verify};
    let own = install.asset_name(version).unwrap();
    let files = [own.as_str(), verify::SUMS, verify::SIGNATURE];
    let assets = files.map(|name| Asset {
        name: name.into(),
        url: format!("https://example.com/{name}"),
    });
    Available {
        release: Release {
            version,
            page: "https://example.com".into(),
            assets: assets.into(),
        },
        install,
    }
}

/// calzero as an official build with `fake`'s GitHub, where `version` is
/// the newest.
fn updates(h: &mut Harness<'_>, version: calzero::update::Version) -> Fake {
    let fake = Fake::default();
    fake.newest(version);
    let ops = std::sync::Arc::new(fake.clone());
    h.cx.update(|_, cx| h.view.update(cx, |v, _| v.updates.ops = ops));
    fake
}

impl Fake {
    fn newest(&self, version: calzero::update::Version) {
        *self.0.release.lock().unwrap() = Some(version);
    }

    fn done(&self) -> Vec<calzero::update::Version> {
        self.0.done.lock().unwrap().clone()
    }
}

fn look(h: &mut Harness<'_>, by_hand: bool) {
    h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.look_for_update(by_hand, cx)));
    h.cx.run_until_parked();
}

fn set_install_updates(h: &mut Harness<'_>, on: bool) {
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.prefs.update_install = on;
            v.update_settings_changed(cx);
        })
    });
    h.cx.run_until_parked();
}

fn installed(h: &mut Harness<'_>) -> Option<calzero::update::Version> {
    h.read(|v| v.updates.installed.as_ref().map(|i| i.next.version))
}

/// What the bar shows, if it is there.
fn on_the_bar(h: &mut Harness<'_>) -> Option<super::update::Step> {
    let (step, shown) = h.read(|v| v.updates.step());
    assert_eq!(h.cx.debug_bounds("update-bar").is_some(), shown);
    shown.then_some(step)
}

#[gpui::test]
fn a_newer_calzero_installs_itself_and_runs_from_the_next_start(cx: &mut TestAppContext) {
    use super::update::Step;
    use calzero::update::Version;
    let mut h = open(cx);
    let fake = updates(&mut h, Version(9, 0, 0));
    h.cx.update(|_, cx| h.view.update(cx, |v, cx| v.start_update_looks(cx)));
    h.cx.executor()
        .advance_clock(std::time::Duration::from_secs(59));
    h.cx.run_until_parked();
    assert_eq!(installed(&mut h), None, "the calendar first");
    h.cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    h.cx.run_until_parked();
    assert_eq!(fake.0.tidied.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(installed(&mut h), Some(Version(9, 0, 0)));
    assert_eq!(fake.done(), [Version(9, 0, 0)]);
    // Said, with the restart on offer; put away, it stays so after a look.
    assert!(matches!(on_the_bar(&mut h), Some(Step::Restart(_))));
    h.keys("alt-u");
    assert_eq!(on_the_bar(&mut h), None);
    look(&mut h, false);
    assert_eq!(on_the_bar(&mut h), None);
    assert_eq!(fake.done().len(), 1, "not twice");
    // One that comes out before the restart takes its place.
    fake.newest(Version(9, 1, 0));
    look(&mut h, false);
    assert_eq!(
        fake.0.looks.lock().unwrap().last(),
        Some(&Some(Version(9, 0, 0)))
    );
    assert_eq!(installed(&mut h), Some(Version(9, 1, 0)));
    assert!(matches!(on_the_bar(&mut h), Some(Step::Restart(_))));
    assert!(h.commands.try_recv().is_err(), "nothing sent to Google");
}

#[gpui::test]
fn with_installing_turned_off_a_newer_calzero_is_offered(cx: &mut TestAppContext) {
    use super::update::Step;
    use calzero::update::Version;
    let mut h = open(cx);
    let fake = updates(&mut h, Version(9, 0, 0));
    set_install_updates(&mut h, false);
    look(&mut h, false);
    assert!(fake.done().is_empty());
    assert!(matches!(on_the_bar(&mut h), Some(Step::Get { .. })));
    // Turned on, the one on offer comes.
    set_install_updates(&mut h, true);
    assert_eq!(installed(&mut h), Some(Version(9, 0, 0)));
}

#[gpui::test]
fn turned_off_while_it_downloads_an_unseen_update_is_only_offered(cx: &mut TestAppContext) {
    use super::update::{State, UpdateOps as _};
    use calzero::update::Version;
    let mut h = open(cx);
    let fake = updates(&mut h, Version(9, 0, 0));
    let available = release_of(Version(9, 0, 0), fake.detect());
    let mut ready = |asked, look, install| {
        h.cx.update(|_, cx| {
            h.view.update(cx, |v, _| {
                v.prefs.update_check = look;
                v.prefs.update_install = install;
                v.quit_held = true;
                v.updates.state = State::Installing {
                    version: Version(9, 0, 0),
                    asked,
                    replacing: false,
                };
                let goes_on = v.may_replace_calzero(&available);
                assert_eq!(goes_on, v.updates.holds_quit());
                // A quit held for something else does not let this one go.
                assert_eq!(goes_on, !v.quit_held);
                goes_on
            })
        })
    };
    assert!(ready(false, true, true));
    assert!(ready(true, false, false));
    assert!(!ready(false, true, false));
    assert!(!ready(false, false, true));
    assert!(h.read(|v| matches!(v.updates.state, State::Available(_))));
}

#[gpui::test]
fn a_release_put_off_does_not_install_itself(cx: &mut TestAppContext) {
    use calzero::update::Version;
    let mut h = open(cx);
    let fake = updates(&mut h, Version(9, 0, 0));
    set_install_updates(&mut h, false);
    look(&mut h, false);
    h.keys("alt-u");
    assert_eq!(on_the_bar(&mut h), None);
    // Nor when the setting comes on, nor by the next look.
    set_install_updates(&mut h, true);
    look(&mut h, false);
    assert!(fake.done().is_empty());
    assert_eq!(on_the_bar(&mut h), None);
    // The one after it does, and asked for by hand so does this one.
    h.keys("ctrl-shift-u");
    assert_eq!(installed(&mut h), Some(Version(9, 0, 0)));
    fake.newest(Version(9, 1, 0));
    look(&mut h, false);
    assert_eq!(installed(&mut h), Some(Version(9, 1, 0)));
}

#[gpui::test]
fn the_key_does_what_the_bar_says_when_one_waits_and_a_newer_one_is_out(cx: &mut TestAppContext) {
    use super::update::{State, Step, UpdateOps as _};
    use calzero::update::Version;
    let mut h = open(cx);
    let fake = updates(&mut h, Version(9, 0, 0));
    look(&mut h, false);
    set_install_updates(&mut h, false);
    fake.newest(Version(9, 1, 0));
    look(&mut h, false);
    let version_of = |step: Option<Step>| match step {
        Some(Step::Get { available, .. }) => ("get", available.release.version),
        Some(Step::Restart(next)) => ("restart", next.version),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        version_of(on_the_bar(&mut h)),
        ("get", Version(9, 1, 0)),
        "the newer one first"
    );
    // Put off: the restart into the one installed is left, and the key does
    // that rather than get the one refused.
    h.keys("alt-u");
    assert_eq!(
        version_of(on_the_bar(&mut h)),
        ("restart", Version(9, 0, 0))
    );
    // Also while a newer one comes unseen.
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.updates.state = State::Installing {
                version: Version(9, 1, 0),
                asked: false,
                replacing: false,
            };
            cx.notify();
        })
    });
    h.cx.run_until_parked();
    assert_eq!(
        version_of(on_the_bar(&mut h)),
        ("restart", Version(9, 0, 0))
    );
    // About to restart, nothing is replaced any more.
    let available = release_of(Version(9, 1, 0), fake.detect());
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.prefs.update_install = true;
            v.update_calzero(cx);
            assert!(!v.may_replace_calzero(&available));
        })
    });
    h.cx.run_until_parked();
    assert_eq!(
        *fake.0.restarts.lock().unwrap(),
        [std::path::PathBuf::from("/nonexistent/calzero.app")]
    );
    assert_eq!(fake.done(), [Version(9, 0, 0)]);
}

#[gpui::test]
fn what_is_offered_stays_on_the_bar_while_calzero_looks_again(cx: &mut TestAppContext) {
    use super::update::Step;
    use calzero::update::Version;
    let mut h = open(cx);
    let fake = updates(&mut h, Version(9, 0, 0));
    set_install_updates(&mut h, false);
    look(&mut h, false);
    // Offline: what was offered still is, during the look and after it.
    *fake.0.release.lock().unwrap() = None;
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.look_for_update(false, cx);
            assert!(v.updates.looking.is_some());
            assert!(matches!(v.updates.step(), (Step::Get { .. }, true)));
        })
    });
    h.cx.run_until_parked();
    assert!(matches!(on_the_bar(&mut h), Some(Step::Get { .. })));
    // The key during an unseen look: that one answers.
    h.keys("alt-u");
    h.cx.update(|_, cx| {
        h.view.update(cx, |v, cx| {
            v.updates.state = super::update::State::Idle;
            v.look_for_update(false, cx);
            v.update_calzero(cx);
        })
    });
    h.cx.run_until_parked();
    let notice = h.read(|v| v.status.notice.clone()).unwrap();
    assert!(notice.contains("offline"), "{notice}");
    assert_eq!(fake.0.looks.lock().unwrap().len(), 3);
}

#[gpui::test]
fn an_update_that_fails_unseen_is_offered_and_a_bad_one_says_why(cx: &mut TestAppContext) {
    use super::update::Step;
    use calzero::update::{Error, Version};
    let mut h = open(cx);
    let fake = updates(&mut h, Version(9, 0, 0));
    *fake.0.fails.lock().unwrap() = vec![
        Error::Network("offline".into()),
        Error::Untrusted("a checksum does not match".into()),
    ];
    let why = |h: &mut Harness<'_>| match on_the_bar(h) {
        Some(Step::Get { why, .. }) => why,
        other => panic!("{other:?}"),
    };
    look(&mut h, false);
    assert_eq!(why(&mut h), None);
    look(&mut h, false);
    let said = why(&mut h);
    assert!(said.as_ref().is_some_and(|w| w.contains("checksum")));
    // Not downloaded again by itself, and the reason stays.
    look(&mut h, false);
    assert_eq!(why(&mut h), said);
    assert!(fake.done().is_empty());
    h.keys("ctrl-shift-u");
    assert_eq!(installed(&mut h), Some(Version(9, 0, 0)));
}

#[gpui::test]
fn quitting_waits_for_an_update_only_where_it_would_break_it(cx: &mut TestAppContext) {
    use super::update::State;
    use calzero::update::Version;
    let mut h = open(cx);
    let mut installing = |asked, replacing| {
        h.cx.update(|_, cx| {
            h.view.update(cx, |v, cx| {
                v.updates.state = State::Installing {
                    version: Version(9, 0, 0),
                    asked,
                    replacing,
                };
                cx.notify();
            })
        });
        h.cx.run_until_parked();
        let shown = h.cx.debug_bounds("update-bar").is_some();
        (shown, h.read(|v| v.quit_waits()))
    };
    let waits = Some("An update is being installed");
    // Unseen and still downloading, it holds nobody.
    assert_eq!(installing(false, false), (false, None));
    assert_eq!(installing(false, true), (false, waits));
    assert_eq!(installing(true, false), (true, waits));
    // Asked for while it goes on unseen, it shows.
    installing(false, false);
    h.keys("ctrl-shift-u");
    assert!(h.cx.debug_bounds("update-bar").is_some());
    h.keys("ctrl-q");
    let notice = h.read(|v| v.status.notice.clone()).unwrap();
    assert!(notice.contains("An update is being installed"), "{notice}");
}

#[gpui::test]
fn the_cards_illustration_is_in_memory_only_while_a_card_shows_it(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let cal = h.keys[0];
    h.store_put(
        cal,
        timed(
            "coffee",
            "2026-11-19T13:00:00+01:00",
            "2026-11-19T14:00:00+01:00",
        ),
    );
    h.store_put(
        cal,
        timed(
            "plain",
            "2026-11-16T13:00:00+01:00",
            "2026-11-16T14:00:00+01:00",
        ),
    );
    h.reload();
    h.read(|v| v.prefs.art)
        .then_some(())
        .expect("illustrations on");
    let picture = super::art::picture(calzero::view::art::of("coffee", None).expect("coffee"))
        .expect("a picture");
    let cached = |h: &mut Harness| h.cx.update(|_, cx| picture.is_asset_cached(cx));
    let coffee = at_hour(&mut h, "2026-11-19", 13.5);
    h.cx.simulate_click(coffee, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(h.read(|v| v.art_shown.held()), vec![picture.id()]);
    assert!(cached(&mut h), "decoded while the card shows it");
    // Another event's card, without a picture: the coffee one goes.
    let plain = at_hour(&mut h, "2026-11-16", 13.5);
    h.cx.simulate_click(plain, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(h.read(|v| v.art_shown.held()).is_empty());
    assert!(!cached(&mut h), "released with its card");
    assert_eq!(card(&mut h).as_deref(), Some("plain"));
    // Back, then closed: decoded again, released again.
    h.cx.simulate_click(coffee, gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(card(&mut h).as_deref(), Some("coffee"));
    assert!(cached(&mut h));
    h.keys("escape escape");
    h.cx.run_until_parked();
    assert!(h.read(|v| v.panel.is_none() && v.art_shown.held().is_empty()));
    assert!(!cached(&mut h));
}

// ── the date format, the calendar of a date field, the emoji of a title ──

/// No write was sent.
fn unwritten(h: &mut Harness) -> bool {
    h.writes().is_empty()
}

/// The one write sent.
fn next_write_only(h: &mut Harness) -> calzero::sync::poller::Write {
    let mut sent = h.writes();
    assert_eq!(sent.len(), 1, "one write");
    sent.remove(0)
}

/// What a date field of the form says.
fn draft_day(h: &mut Harness, last: bool) -> String {
    h.cx.update(|_, cx| {
        let v = h.view.read(cx);
        let d = v.draft.as_ref().expect("the form");
        d.day_input(last).read(cx).value().to_string()
    })
}

/// The days and times the event `id` is shown at.
fn shown_days(h: &mut Harness, id: &str) -> (String, String) {
    h.read(|v| {
        let items = v.shown_items();
        let o = items.iter().find(|o| o.id == id).expect("shown");
        match &o.time {
            calzero::event::EventTime::Timed { start, end, .. } => {
                let at =
                    |t: &Timestamp| t.to_zoned(v.zone.clone()).strftime("%F %H:%M").to_string();
                (at(start), at(end))
            }
            calzero::event::EventTime::AllDay { start, end } => {
                (start.to_string(), end.to_string())
            }
        }
    })
}

/// The day the open calendar is on.
fn picked(h: &mut Harness) -> Option<String> {
    h.read(|v| v.day_pick.as_ref().map(|p| p.at.to_string()))
}

#[gpui::test]
fn a_region_changes_dates_everywhere_and_the_open_card_is_rewritten(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter");
    assert_eq!(panel_value(&mut h, |p| &p.day), "16 Nov 2026");
    // Central Europe, the United Kingdom, the United States.
    h.keys("ctrl-, right");
    h.cx.run_until_parked();
    assert_eq!(panel_value(&mut h, |p| &p.day), "16.11.2026");
    h.keys("right right");
    h.cx.run_until_parked();
    assert_eq!(panel_value(&mut h, |p| &p.day), "11/16/2026");
    assert_eq!(panel_value(&mut h, |p| &p.start), "9:00 am");
    h.keys("escape");
    h.cx.run_until_parked();
    assert_eq!(h.setting("view.dates").as_deref(), Some("mdy/"));
    assert_eq!(h.setting("view.week_start").as_deref(), Some("sun"));
    // Visiting the fields moves nothing; a date typed is month first.
    h.keys("e d escape e s escape e q escape e d");
    assert!(unwritten(&mut h), "nothing was typed");
    retype(&mut h, "11/18");
    h.keys("enter");
    assert_eq!(
        patch_start(&next_write_only(&mut h)),
        (
            "2026-11-18T09:00:00+01:00".into(),
            "2026-11-18T10:00:00+01:00".into()
        )
    );
}

#[gpui::test]
fn a_new_events_days_are_picked_from_the_keyboard(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("c tab");
    assert_eq!(draft_day(&mut h, false), "18 Nov 2026");
    assert!(h.cx.debug_bounds("day-pick").is_none(), "only when asked");
    // ↓ opens it on the field's day; then the arrows walk.
    h.keys("down");
    assert_eq!(picked(&mut h).as_deref(), Some("2026-11-18"));
    assert!(h.cx.debug_bounds("day-pick").is_some());
    h.keys("down right");
    assert_eq!(draft_day(&mut h, false), "26 Nov 2026");
    h.keys("pagedown left up");
    assert_eq!(draft_day(&mut h, false), "18 Dec 2026");
    // Esc: as it was, and the form stays.
    h.keys("escape");
    assert_eq!(draft_day(&mut h, false), "18 Nov 2026");
    assert!(h.read(|v| v.draft.is_some() && v.day_pick.is_none()));
    // Tab takes the day; the length is kept.
    h.keys("down right right tab");
    assert!(h.read(|v| v.day_pick.is_none()));
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-20 11:15".into(), "2026-11-20 11:45".into()))
    );
    // The last day: never before the first; typing moves the calendar.
    h.keys("tab tab down up up");
    assert_eq!(picked(&mut h).as_deref(), Some("2026-11-20"));
    retype(&mut h, "mon");
    assert_eq!(picked(&mut h).as_deref(), Some("2026-11-23"));
    h.keys("tab");
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-20 11:15".into(), "2026-11-23 11:45".into()))
    );
}

#[gpui::test]
fn enter_in_the_calendar_takes_the_day_only(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("c");
    h.cx.simulate_input("Trip");
    h.keys("tab down right enter");
    // It took the day, and the keyboard is still in its field.
    assert!(h.read(|v| v.draft.is_some()), "the form is open");
    assert!(unwritten(&mut h));
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-19 11:15".into(), "2026-11-19 11:45".into()))
    );
    assert_eq!(draft_day(&mut h, false), "19 Nov 2026");
    h.keys("ctrl-enter");
    assert_eq!(
        body(&next_insert(&mut h))["start"]["dateTime"],
        "2026-11-19T11:15:00"
    );
}

#[gpui::test]
fn days_are_picked_with_the_mouse(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("c alt-a");
    h.cx.run_until_parked();
    click(&mut h, "draft-last-day");
    assert!(h.cx.debug_bounds("day-pick").is_some());
    // A day before the first is not for picking.
    click(&mut h, "pick-day-2026-11-17");
    assert!(h.read(|v| v.day_pick.is_some()));
    click(&mut h, "day-pick-next");
    click(&mut h, "day-pick-prev");
    click(&mut h, "pick-day-2026-11-20");
    assert!(h.read(|v| v.day_pick.is_none()));
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-18".into(), "2026-11-21".into()))
    );
    // The first day moves them all.
    click(&mut h, "draft-first-day");
    click(&mut h, "pick-day-2026-11-24");
    assert_eq!(
        draft_times(&mut h),
        Some(("2026-11-24".into(), "2026-11-27".into()))
    );
    // Its button closes it, and so does leaving the field.
    click(&mut h, "draft-first-day");
    click(&mut h, "draft-first-day");
    assert!(h.cx.debug_bounds("day-pick").is_none());
}

#[gpui::test]
fn the_cards_last_day_stretches_it_and_no_other_field_shortens_it(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("enter");
    h.cx.run_until_parked();
    click(&mut h, "card-last-day");
    click(&mut h, "pick-day-2026-11-18");
    assert_eq!(
        patch_start(&next_write_only(&mut h)),
        (
            "2026-11-16T09:00:00+01:00".into(),
            "2026-11-18T10:00:00+01:00".into()
        )
    );
    h.cx.run_until_parked();
    assert_eq!(panel_value(&mut h, |p| &p.last), "18 Nov 2026");
    // Through every field and out: nothing is sent.
    h.keys("e d escape e s escape e q escape e d escape e t escape");
    assert!(unwritten(&mut h));
    // The start alone; the last day stays.
    h.keys("e s");
    retype(&mut h, "8:00");
    h.keys("enter");
    next_write_only(&mut h);
    assert_eq!(
        shown_days(&mut h, "mine"),
        ("2026-11-16 08:00".into(), "2026-11-18 10:00".into())
    );
    // Taken back: the card says so again.
    h.keys("ctrl-z");
    h.cx.run_until_parked();
    assert_eq!(panel_value(&mut h, |p| &p.start), "09:00");
}

#[gpui::test]
fn an_all_day_events_end_is_its_last_day(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let cal = h.keys[0];
    h.store_put(
        cal,
        json!({"id": "trip", "summary": "🌴 Trip", "etag": "\"v1\"",
            "organizer": {"self": true},
            "start": {"date": "2026-11-17"}, "end": {"date": "2026-11-19"}}),
    );
    h.reload();
    let key = h.read(|v| {
        let items = v.shown_items();
        let o = items.iter().find(|o| o.id == "trip").expect("shown");
        calzero::view::selection::EventKey::of(o)
    });
    h.cx.update(|w, cx| h.view.update(cx, |v, cx| v.open_panel(key, w, cx)));
    h.cx.run_until_parked();
    assert_eq!(panel_value(&mut h, |p| &p.last), "18 Nov 2026");
    h.keys("e q");
    retype(&mut h, "20.11.");
    h.keys("enter");
    let w = next_write_only(&mut h);
    let calzero::sync::poller::WriteOp::Patch { changes, .. } = &w.op else {
        panic!("a patch")
    };
    assert_eq!(changes["end"]["date"], "2026-11-21");
    // Its emoji stands beside the title; a visit writes nothing.
    assert_eq!(panel_value(&mut h, |p| &p.title), "Trip");
    h.keys("e t escape");
    assert!(unwritten(&mut h));
}

#[gpui::test]
fn the_out_of_offices_days_have_the_calendar_too(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("shift-o");
    h.cx.run_until_parked();
    let texts =
        |h: &mut Harness| h.cx.update(|_, cx| h.view.read(cx).away_texts_typed(cx))[..2].to_vec();
    assert_eq!(texts(&mut h), ["18 Nov 2026", "18 Nov 2026"]);
    h.keys("alt-d down enter");
    // Enter closed the calendar only; the last day, now before the first,
    // is the first again.
    assert!(h.read(|v| v.away.is_some() && v.ask.is_none() && v.day_pick.is_none()));
    assert_eq!(texts(&mut h), ["25 Nov 2026", ""]);
    h.keys("tab alt-d right enter");
    assert_eq!(texts(&mut h), ["25 Nov 2026", "26 Nov 2026"]);
    // A time beside the day stays.
    retype(&mut h, "27 nov 13:00");
    h.keys("alt-d right enter");
    assert_eq!(texts(&mut h)[1], "28 Nov 2026 13:00");
    h.keys("alt-d escape");
    assert!(
        h.read(|v| v.away.is_some()),
        "Esc closes the calendar first"
    );
}

#[gpui::test]
fn an_emoji_is_picked_for_a_new_event(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    h.keys("c");
    h.cx.simulate_input("Alex");
    h.keys("alt-e");
    assert!(h.cx.debug_bounds("emoji-pick").is_some());
    h.cx.simulate_input("birthday");
    h.keys("enter");
    assert!(h.read(|v| v.emoji_pick.is_none()));
    assert_eq!(
        h.read(|v| v.draft.as_ref().unwrap().emoji.clone())
            .as_deref(),
        Some("🎂")
    );
    // The keyboard is back in the title.
    h.cx.simulate_input(" 30");
    h.keys("enter");
    assert_eq!(body(&next_insert(&mut h))["summary"], "🎂 Alex 30");
    h.cx.run_until_parked();
    assert_eq!(h.setting("emoji.recent").as_deref(), Some("🎂"));
    // Next time it is the first of them; Backspace takes it off.
    h.keys("c alt-e enter alt-e backspace");
    assert_eq!(h.read(|v| v.draft.as_ref().unwrap().emoji.clone()), None);
    // Esc leaves the form open.
    h.keys("alt-e escape");
    assert!(h.read(|v| v.draft.is_some() && v.emoji_pick.is_none()));
}

#[gpui::test]
fn an_events_emoji_is_changed_on_its_card(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let mine = at_hour(&mut h, "2026-11-16", 9.5);
    h.cx.simulate_click(mine, gpui::Modifiers::none());
    h.keys("e u");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("emoji-pick").is_some());
    // The arrows walk the suggested ones.
    h.keys("right enter");
    let summary = |w: &calzero::sync::poller::Write| {
        let calzero::sync::poller::WriteOp::Patch { changes, etag } = &w.op else {
            panic!("a patch")
        };
        assert_eq!(etag.as_deref(), Some("\"v1\""));
        assert_eq!(w.send, calzero::google::write::SendUpdates::None);
        changes["summary"].as_str().unwrap().to_owned()
    };
    assert_eq!(summary(&next_write_only(&mut h)), "🎉 mine");
    assert!(unwritten(&mut h), "sent once");
    h.cx.run_until_parked();
    assert_eq!(panel_value(&mut h, |p| &p.title), "mine");
    // Taken back, the button and the title say so.
    h.keys("ctrl-z");
    h.cx.run_until_parked();
    assert_eq!(h.read(|v| v.panel.as_ref().unwrap().emoji.clone()), None);
    // With the mouse.
    unwritten(&mut h);
    click(&mut h, "title-emoji");
    click(&mut h, "emoji-1-0");
    assert_eq!(
        h.read(|v| v.panel.as_ref().unwrap().emoji.clone())
            .as_deref(),
        Some("🎉"),
        "the one used last is first"
    );
}

/// Opens the card of the event `id`.
fn open_card(h: &mut Harness, id: &str) {
    let key = h.read(|v| {
        let items = v.shown_items();
        let o = items.iter().find(|o| o.id == id).expect("shown");
        calzero::view::selection::EventKey::of(o)
    });
    h.cx.update(|w, cx| h.view.update(cx, |v, cx| v.open_panel(key, w, cx)));
    h.cx.run_until_parked();
}

#[gpui::test]
fn another_cards_calendar_never_writes_into_this_one(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let cal = h.keys[0];
    h.store_put(
        cal,
        timed(
            "other",
            "2026-11-20T09:00:00+01:00",
            "2026-11-20T10:00:00+01:00",
        ),
    );
    h.reload();
    open_card(&mut h, "mine");
    click(&mut h, "card-first-day");
    open_card(&mut h, "other");
    h.keys("e d");
    assert!(h.cx.debug_bounds("day-pick").is_none());
    h.keys("escape escape escape");
    assert!(unwritten(&mut h));
    assert_eq!(shown_days(&mut h, "other").0, "2026-11-20 09:00".to_owned());
}

#[gpui::test]
fn esc_in_the_cards_calendar_keeps_a_move_made_elsewhere(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    open_card(&mut h, "mine");
    click(&mut h, "card-first-day");
    let cal = h.keys[0];
    h.store_put(
        cal,
        timed(
            "mine",
            "2026-11-19T09:00:00+01:00",
            "2026-11-19T10:00:00+01:00",
        ),
    );
    h.reload();
    h.cx.run_until_parked();
    assert_eq!(panel_value(&mut h, |p| &p.day), "19 Nov 2026");
    assert_eq!(picked(&mut h).as_deref(), Some("2026-11-19"));
    h.keys("escape escape");
    assert!(unwritten(&mut h));
    // Walked away from it and back with Esc, too.
    h.keys("e d down right right escape escape");
    assert!(unwritten(&mut h));
}

#[gpui::test]
fn another_window_takes_no_day_walked_over(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    open_card(&mut h, "mine");
    h.keys("e d down right right");
    h.cx.deactivate_window();
    h.cx.run_until_parked();
    assert!(unwritten(&mut h), "only looked elsewhere");
    h.activate();
    assert_eq!(picked(&mut h).as_deref(), Some("2026-11-18"));
    h.keys("enter");
    assert_eq!(
        patch_start(&next_write_only(&mut h)).0,
        "2026-11-18T09:00:00+01:00"
    );
}

#[gpui::test]
fn a_refused_question_puts_the_card_back(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.activate();
    let cal = h.keys[0];
    let mut event = organised(
        "meeting",
        "2026-11-19T14:00:00+01:00",
        "2026-11-19T15:00:00+01:00",
    );
    event["attendees"] = json!([
        {"email": ME, "self": true, "organizer": true, "responseStatus": "accepted"},
        {"email": "ann@example.com"},
    ]);
    h.store_put(cal, event);
    h.reload();
    open_card(&mut h, "meeting");
    h.keys("e u right enter");
    assert!(h.read(|v| v.ask.is_some()), "guests: asked");
    h.keys("escape");
    h.cx.run_until_parked();
    assert_eq!(h.read(|v| v.panel.as_ref().unwrap().emoji.clone()), None);
    h.keys("e d down right enter");
    assert!(h.read(|v| v.ask.is_some()));
    h.keys("escape");
    h.cx.run_until_parked();
    assert_eq!(panel_value(&mut h, |p| &p.day), "19 Nov 2026");
    assert!(unwritten(&mut h));
}
