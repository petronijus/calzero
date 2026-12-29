//! The accounts dialog (`A`): the signed-in accounts with their state,
//! adding one (Google's consent page in the browser), signing one in again
//! and signing one out. Its logic is `calzero::view::accounts`; this maps
//! it to elements and carries out what it asks for.
//!
//! Sign-out: the token leaves the keyring (`calzero::account::sign_out`;
//! with `R`, after calzero's access is revoked at Google, which signs the
//! account out on every computer), then the poller deletes the account's
//! calendars and events from the store. Nothing changes when Google or
//! the keyring cannot be reached, so it can be tried again.

use std::time::{Duration, Instant};

use calzero::account::SignedIn;
use calzero::auth::AccountClient;
use calzero::google::GoogleCalendar;
use calzero::sync::schedule::AccountState;
use calzero::sync::{self};
use calzero::view::accounts::{AccountsDialog, Effect, Message, Phase, Row, SignOutFailure, rows};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::ACCOUNTS_CONTEXT;
use super::calendar::CalendarView;
use super::data::{Added, Command, Unpolled, Why};
use super::style::{self, palette};
use super::widgets;

/// The accounts the keyring did not read for.
#[derive(Default)]
pub struct Unread {
    accounts: Vec<String>,
    /// How often in a row it did not.
    tries: u32,
    /// When it is asked again; `None` when it is not, by itself.
    pub(super) next: Option<Instant>,
}

/// How long the keyring is left alone after `tries` times it did not read:
/// a minute (at login it may only be starting), doubled up to an hour.
fn ask_keyring_again_in(tries: u32) -> Duration {
    Duration::from_secs(60 << tries.saturating_sub(1).min(6)).min(Duration::from_secs(3600))
}

impl CalendarView {
    /// The dialog's rows, from the accounts the view knows.
    pub(super) fn account_rows(&self) -> Vec<Row> {
        rows(
            self.status.account_order.iter().map(|a| {
                let needs = matches!(self.status.accounts.get(a), Some(AccountState::NeedsSignIn));
                let known = self.status.account_clients.get(a).map(|c| c.kind);
                (a.clone(), needs, known)
            }),
            self.account_ops.clients().workspace(),
        )
    }

    pub(super) fn open_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.accounts_dialog.is_none() {
            self.accounts_dialog = Some(AccountsDialog::new());
            self.accounts_return = Some(if self.list_focus.is_focused(window) {
                self.list_focus.clone()
            } else {
                self.grid_focus()
            });
        }
        window.focus(&self.accounts_focus, cx);
        cx.notify();
    }

    pub(super) fn accounts_step(&mut self, down: bool, cx: &mut Context<Self>) {
        let rows = self.account_rows();
        if let Some(d) = &mut self.accounts_dialog {
            d.step(down, &rows);
            cx.notify();
        }
    }

    pub(super) fn accounts_click(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.account_rows();
        let effect = self
            .accounts_dialog
            .as_mut()
            .and_then(|d| d.click(index, &rows));
        if let Some(effect) = effect {
            self.carry_out(effect, window, cx);
        }
        cx.notify();
    }

    pub(super) fn accounts_sign_in_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.account_rows();
        let effect = self
            .accounts_dialog
            .as_mut()
            .and_then(|d| d.sign_in_again(&rows));
        if let Some(effect) = effect {
            self.carry_out(effect, window, cx);
        }
        cx.notify();
    }

    pub(super) fn accounts_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.account_rows();
        let effect = self.accounts_dialog.as_mut().and_then(|d| d.enter(&rows));
        if let Some(effect) = effect {
            self.carry_out(effect, window, cx);
        }
        cx.notify();
    }

    pub(super) fn accounts_revoke(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let effect = self.accounts_dialog.as_mut().and_then(|d| d.revoke());
        if let Some(effect) = effect {
            self.carry_out(effect, window, cx);
        }
        cx.notify();
    }

    pub(super) fn accounts_delete(&mut self, cx: &mut Context<Self>) {
        let rows = self.account_rows();
        if let Some(d) = &mut self.accounts_dialog {
            d.delete(&rows);
            cx.notify();
        }
    }

    pub(super) fn accounts_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let effect = self.accounts_dialog.as_mut().and_then(|d| d.escape());
        if let Some(effect) = effect {
            self.carry_out(effect, window, cx);
        }
        cx.notify();
    }

    /// A press beside the dialog: as `Esc`, but a stray one never cancels
    /// a sign-in the browser is busy with.
    pub(super) fn accounts_press_beside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .accounts_dialog
            .as_ref()
            .is_some_and(|d| !matches!(d.phase(), Phase::SigningIn { .. }))
        {
            self.accounts_escape(window, cx);
        }
    }

    pub(super) fn copy_sign_in_link(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = &self.sign_in_url {
            cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
        }
    }

    /// Why accounts cannot change yet, if they cannot: until the start has
    /// handed the stored accounts to the poller, a change could cross it.
    fn accounts_busy(&self) -> Option<String> {
        if !self.status.accounts_ready || self.commands.is_none() {
            Some("the accounts are still loading; try again in a moment".into())
        } else if self.connecting {
            Some(
                "the keyring is being read; answer its question if there is one, then try again"
                    .into(),
            )
        } else {
            None
        }
    }

    fn carry_out(&mut self, effect: Effect, window: &mut Window, cx: &mut Context<Self>) {
        match effect {
            Effect::SignIn { kind, again } => {
                if let Some(busy) = self.accounts_busy() {
                    self.end_sign_in(Err(busy), &[]);
                    return;
                }
                // The keyring did not read when the accounts were connected.
                // Which clients the user has is not known then, and a token
                // of another client would replace the account's: the keyring
                // is asked again first, and may bring the accounts back.
                if let Some(problem) = self.status.problems.get(&None).cloned() {
                    self.clients_changed(cx);
                    let again = format!("{problem}; asking again, try in a moment");
                    self.end_sign_in(Err(again), &[]);
                    return;
                }
                let (cancel, cancelled) = async_channel::bounded::<()>(1);
                match self.account_ops.start_sign_in(kind, again, cancelled) {
                    Ok(pending) => {
                        super::links::open(&pending.url, cx);
                        self.sign_in_url = Some(pending.url.into());
                        self.sign_in_seq += 1;
                        let seq = self.sign_in_seq;
                        self.sign_in_cancel = Some(cancel);
                        let finish = pending.finish;
                        // Runs to its end even when cancelled: a token
                        // Google issued is kept and its account polled.
                        cx.spawn(async move |this, cx| {
                            let result = cx.background_executor().spawn(finish).await;
                            let _ = this.update(cx, |v, cx| v.signed_in(seq, result, cx));
                        })
                        .detach();
                    }
                    Err(e) => self.end_sign_in(Err(e), &[]),
                }
            }
            Effect::CancelSignIn => {
                // The wait for the browser ends and the listener closes; a
                // browser that comes back later finds nobody.
                self.sign_in_cancel = None;
                self.sign_in_url = None;
            }
            Effect::SignOut { account, revoke } => {
                if let Some(busy) = self.accounts_busy() {
                    self.end_sign_out(&account, Err(SignOutFailure::Unchanged(busy)));
                    return;
                }
                let forget = self.account_ops.sign_out(account.clone(), revoke);
                self.signing_out = Some(cx.spawn(async move |this, cx| {
                    let result = cx.background_executor().spawn(forget).await;
                    let _ = this.update(cx, |v, cx| v.token_forgotten(account, result, cx));
                }));
            }
            Effect::Close => {
                if let Some(back) = self.accounts_return.take() {
                    window.focus(&back, cx);
                }
                if let Some(d) = self.accounts_dialog.take() {
                    self.depart(|d| &mut d.accounts, d, cx);
                }
            }
        }
    }

    /// Sign-in number `seq` ended. A token Google issued goes to the
    /// poller even when the user stopped waiting meanwhile (it is in the
    /// keyring); the dialog only hears about the sign-in it waits for.
    fn signed_in(&mut self, seq: u64, result: Result<SignedIn, String>, cx: &mut Context<Self>) {
        let current = seq == self.sign_in_seq;
        if current {
            self.sign_in_cancel = None;
            self.sign_in_url = None;
        }
        let signed = match result {
            Ok(s) => s,
            Err(e) => {
                if current {
                    self.end_sign_in(Err(e), &[]);
                }
                cx.notify();
                return;
            }
        };
        let email = signed.email.clone();
        let (client, refresh) = (signed.client.clone(), signed.refresh.clone());
        let account_client = AccountClient {
            kind: signed.client.kind(),
            hosted_domain: signed.hosted_domain,
        };
        let api = GoogleCalendar::connect(signed.client, signed.refresh);
        let handed = self.commands.as_ref().is_some_and(|c| {
            c.try_send(Command::AddAccount {
                email: email.clone(),
                api,
                client: Some(account_client.clone()),
            })
            .is_ok()
        });
        if handed {
            self.status
                .account_clients
                .insert(email.clone(), account_client);
        }
        if !handed {
            let problem = format!("{email}: signed in, but the sync has stopped; restart calzero");
            self.status
                .problems
                .insert(Some(email.clone()), problem.clone());
            if current {
                self.end_sign_in(Err(problem), &[]);
            }
            cx.notify();
            return;
        }
        self.start_lookups(email.clone(), client, refresh, cx);
        // A sign-in that worked used the keyring, so a start-up keyring
        // problem is over too.
        self.status.problems.remove(&Some(email.clone()));
        self.status.problems.remove(&None);
        self.unread.accounts.retain(|a| *a != email);
        self.status.connected.insert(email.clone());
        if self.connecting {
            self.signed_in_since.push(email.clone());
        }
        if !self.status.account_order.contains(&email) {
            self.status.account_order.push(email.clone());
        }
        self.status
            .accounts
            .insert(email.clone(), AccountState::Active);
        if current {
            self.end_sign_in(Ok(email), &signed.missing_scopes);
        }
        cx.notify();
    }

    fn end_sign_in(&mut self, result: Result<String, String>, missing: &[&str]) {
        if let Some(d) = &mut self.accounts_dialog {
            d.sign_in_ended(result, missing);
        }
    }

    /// The token left the keyring (after Google revoked the access, when
    /// asked): the poller deletes the account's data next.
    fn token_forgotten(
        &mut self,
        account: String,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        self.signing_out = None;
        match result {
            Ok(()) => {
                let sent = self.commands.as_ref().is_some_and(|c| {
                    c.try_send(Command::ForgetAccount {
                        email: account.clone(),
                    })
                    .is_ok()
                });
                if !sent {
                    self.data_left(&account, "the sync has stopped".into());
                }
            }
            Err(e) => self.end_sign_out(&account, Err(SignOutFailure::Unchanged(e))),
        }
        cx.notify();
    }

    /// The user's own OAuth clients changed in the keyring: every account
    /// connects again, each with the client its token belongs to.
    pub(super) fn clients_changed(&mut self, cx: &mut Context<Self>) {
        // A demo's fictional accounts have no clients.
        self.clients_stale = !super::data::demo();
        self.catch_up_with_clients(cx);
    }

    /// Connects accounts again: all of them after a change of clients, the
    /// ones the keyring did not read for when their time comes. Waits until
    /// nothing else changes accounts (the clock asks again until then): a
    /// sign-out crossing it could see its account handed back to the poller.
    pub(super) fn catch_up_with_clients(&mut self, cx: &mut Context<Self>) {
        let busy = self.accounts_busy().is_some()
            || self.signing_out.is_some()
            || self.sign_in_cancel.is_some();
        let Some(commands) = self.commands.clone().filter(|_| !busy) else {
            return;
        };
        let now = cx.background_executor().now();
        let accounts = if std::mem::take(&mut self.clients_stale) {
            self.unread.tries = 0;
            self.status.account_order.clone()
        } else if self.unread.next.is_some_and(|at| at <= now) {
            self.unread.accounts.clone()
        } else {
            return;
        };
        self.unread.next = None;
        self.connecting = true;
        self.signed_in_since.clear();
        let known = self.status.account_clients.clone();
        let connecting = self.account_ops.connect(accounts.clone(), known, commands);
        cx.spawn(async move |this, cx| {
            let (mut unpolled, added) = cx.background_executor().spawn(connecting).await;
            let _ = this.update(cx, |v, cx| {
                v.connecting = false;
                // A sign-in that ended meanwhile (cancelled ones may) knows
                // better: once more, with its token.
                let since = std::mem::take(&mut v.signed_in_since);
                unpolled.retain(|u| u.account.as_ref().is_none_or(|a| !since.contains(a)));
                v.clients_stale |= !since.is_empty();
                // Said before.
                v.status.problems.remove(&None);
                for a in accounts {
                    v.status.problems.remove(&Some(a));
                }
                for u in &unpolled {
                    // Its token has no client, or is gone: nothing asks
                    // with what it had before. One the keyring did not
                    // read for goes on with it.
                    if let (Some(a), Why::NoToken | Why::NoClient) = (&u.account, u.why) {
                        v.disconnect(a.clone());
                    }
                }
                v.accounts_connected(unpolled, added, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// `account` stays, its events too, but is not asked about any more.
    fn disconnect(&mut self, account: String) {
        self.forget_lookups(&account);
        self.status.connected.remove(&account);
        if let Some(c) = &self.commands {
            let _ = c.try_send(Command::RemoveAccount { email: account });
        }
    }

    /// The accounts were handed to the poller: their lookups start, the
    /// ones left out say why, and the keyring is asked again for those it
    /// did not read for.
    pub(super) fn accounts_connected(
        &mut self,
        unpolled: Vec<Unpolled>,
        added: Vec<Added>,
        cx: &mut Context<Self>,
    ) {
        for a in added {
            self.status.connected.insert(a.email.clone());
            self.start_lookups(a.email, a.client, a.refresh, cx);
        }
        let mut unread = Vec::new();
        let mut again = false;
        for u in unpolled {
            if let Some(a) = &u.account
                && !self.status.account_order.contains(a)
            {
                // Signed out meanwhile.
                continue;
            }
            if let Why::Unread { again: worth_it } = u.why {
                again |= worth_it;
                match &u.account {
                    Some(a) => unread.push(a.clone()),
                    None => unread.clone_from(&self.status.account_order),
                }
            }
            match u.account {
                Some(a) if u.why == Why::NoToken => {
                    self.status.accounts.insert(a, AccountState::NeedsSignIn);
                }
                account => {
                    self.status.problems.insert(account, u.problem);
                }
            }
        }
        self.unread.tries = if again { self.unread.tries + 1 } else { 0 };
        self.unread.next =
            again.then(|| cx.background_executor().now() + ask_keyring_again_in(self.unread.tries));
        self.unread.accounts = unread;
        self.status.accounts_ready = true;
        self.catch_up_with_clients(cx);
        cx.notify();
    }

    /// The poller stopped polling `account` and deleted its data.
    pub(super) fn forgotten(
        &mut self,
        account: String,
        result: Result<(), sync::Error>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(()) => {
                self.forget_lookups(&account);
                self.status.account_order.retain(|a| *a != account);
                self.status.accounts.remove(&account);
                self.status.connected.remove(&account);
                self.status.problems.remove(&Some(account.clone()));
                self.status.failures.retain(|(a, _), _| *a != account);
                self.end_sign_out(&account, Ok(()));
            }
            Err(e) => self.data_left(&account, e.to_string()),
        }
        self.reload(cx);
    }

    /// The token is gone but the account's data is not: it can no longer
    /// sync, and signing out again removes the rest.
    fn data_left(&mut self, account: &str, why: String) {
        self.status
            .accounts
            .insert(account.to_owned(), AccountState::NeedsSignIn);
        self.end_sign_out(account, Err(SignOutFailure::DataLeft(why)));
    }

    fn end_sign_out(&mut self, account: &str, result: Result<(), SignOutFailure>) {
        if let Some(d) = &mut self.accounts_dialog {
            d.sign_out_ended(account, result);
        }
    }
}

/// Whether an account could not be connected; the status line says why.
pub(super) fn left_out(status: &super::calendar::Status, email: &str) -> bool {
    let said = |account| status.problems.contains_key(&account);
    !status.connected.contains(email) && (said(Some(email.to_owned())) || said(None))
}

/// How an account stands, for its row.
fn state_text(state: Option<&AccountState>, left_out: bool) -> (&'static str, bool) {
    match state {
        Some(AccountState::Active) | None if left_out => ("not syncing", true),
        Some(AccountState::Active) | None => ("signed in", false),
        Some(AccountState::Unreachable { .. }) => ("offline", false),
        Some(AccountState::NeedsSignIn) => ("needs to sign in again", true),
    }
}

pub fn render(
    view: &mut CalendarView,
    _window: &mut Window,
    cx: &mut Context<CalendarView>,
) -> Option<AnyElement> {
    let dialog = view.accounts_dialog.as_ref()?;
    let p = palette();
    let rows = view.account_rows();
    let selected = dialog.selected(&rows);
    let phase = dialog.phase().clone();
    let browsing = phase == Phase::Browsing;

    let mut list = div().flex().flex_col().gap_1();
    for (i, row) in rows.iter().enumerate() {
        let here = i == selected && browsing;
        let (label, detail, warn) = match row {
            Row::Account { email, .. } => {
                let (text, warn) = state_text(
                    view.status.accounts.get(email),
                    left_out(&view.status, email),
                );
                let detail = match &phase {
                    Phase::SigningOut(x) if x == email => "signing out…",
                    Phase::SigningIn { again: Some(x), .. } if x == email => "signing in…",
                    _ => text,
                };
                (email.clone(), detail, warn)
            }
            Row::Add(kind) => (format!("Add: {}", kind.label()), "", false),
        };
        let first_add =
            matches!(row, Row::Add(_)) && i > 0 && matches!(rows[i - 1], Row::Account { .. });
        let actions = match row {
            Row::Account { .. } if here => Some(
                div()
                    .flex()
                    .gap_1()
                    .child(widgets::button(
                        ("account-sign-in", i),
                        "Sign in again",
                        "S",
                        &p,
                        cx,
                        |v, w, cx| v.accounts_sign_in_again(w, cx),
                    ))
                    .child(widgets::button(
                        ("account-sign-out", i),
                        "Sign out",
                        "Del",
                        &p,
                        cx,
                        |v, _, cx| v.accounts_delete(cx),
                    )),
            ),
            _ => None,
        };
        list = list.child(
            div()
                .id(("account", i))
                .debug_selector(|| format!("account-row-{i}"))
                .when(first_add, |e| e.mt_2())
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .h(px(30.0))
                .rounded(px(style::RADIUS_PX))
                .cursor_pointer()
                .when(here, |e| e.bg(p.selection))
                .hover(|e| e.bg(p.hover))
                .on_click(cx.listener(move |v, _, w, cx| v.accounts_click(i, w, cx)))
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(label),
                )
                .when(!here || actions.is_none(), |e| {
                    e.child(
                        div()
                            .text_size(px(style::TEXT_SMALL_PX))
                            .text_color(if warn { p.warning } else { p.muted })
                            .child(detail),
                    )
                })
                .children(actions),
        );
    }

    let (question, buttons): (Option<String>, Option<Div>) = match &phase {
        Phase::Browsing => (None, None),
        Phase::ConfirmSignOut(a) => (
            Some(format!(
                "Sign {a} out? Removing it from this computer takes its calendars \
                 out of calzero here; nothing is deleted at Google. Revoking also \
                 ends calzero's access at Google, which signs it out on every computer."
            )),
            Some(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(widgets::button(
                        "sign-out-here",
                        "Remove from this computer",
                        "Enter",
                        &p,
                        cx,
                        |v, w, cx| v.accounts_enter(w, cx),
                    ))
                    .child(widgets::button(
                        "sign-out-revoke",
                        "Also revoke at Google",
                        "R",
                        &p,
                        cx,
                        |v, w, cx| v.accounts_revoke(w, cx),
                    ))
                    .child(widgets::button(
                        "sign-out-keep",
                        "Keep",
                        "Esc",
                        &p,
                        cx,
                        |v, w, cx| v.accounts_escape(w, cx),
                    )),
            ),
        ),
        Phase::SigningIn { kind, .. } => (
            Some(format!(
                "Finish signing in ({}) in the browser.",
                kind.label()
            )),
            Some(
                div()
                    .flex()
                    .gap_1()
                    .child(widgets::button(
                        "sign-in-copy",
                        "Copy the link",
                        "Ctrl+C",
                        &p,
                        cx,
                        |v, _, cx| v.copy_sign_in_link(cx),
                    ))
                    .child(widgets::button(
                        "sign-in-cancel",
                        "Cancel",
                        "Esc",
                        &p,
                        cx,
                        |v, w, cx| v.accounts_escape(w, cx),
                    )),
            ),
        ),
        Phase::SigningOut(a) => (Some(format!("Signing {a} out…")), None),
    };
    let message = dialog.message().map(|m| match m {
        Message::Done(t) => (t.clone(), false),
        Message::Failed(t) => (t.clone(), true),
    });
    let confirming = matches!(phase, Phase::ConfirmSignOut(_));

    Some(
        widgets::modal(&view.accounts_focus, ACCOUNTS_CONTEXT, cx, |v, w, cx| {
            v.accounts_press_beside(w, cx)
        })
        .child(
            widgets::dialog(&p, &view.accounts_focus)
                .when(confirming, |e| e.border_color(p.warning))
                .child(widgets::heading("Accounts"))
                .child(list)
                .children(question.map(|q| {
                    div()
                        .text_size(px(style::TEXT_PX))
                        .text_color(if confirming { p.warning } else { p.foreground })
                        .child(q)
                }))
                .children(buttons)
                .children(message.map(|(text, failed)| {
                    div()
                        .text_size(px(style::TEXT_PX))
                        .text_color(if failed { p.warning } else { p.foreground })
                        .child(text)
                }))
                .when(browsing, |e| {
                    e.child(div().flex().justify_end().child(widgets::button(
                        "accounts-close",
                        "Close",
                        "Esc",
                        &p,
                        cx,
                        |v, w, cx| v.accounts_escape(w, cx),
                    )))
                }),
        )
        .into_any_element(),
    )
}
