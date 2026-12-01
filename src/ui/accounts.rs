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

use calzero::account::SignedIn;
use calzero::auth::{AccountClient, Workspace};
use calzero::google::GoogleCalendar;
use calzero::sync::schedule::AccountState;
use calzero::sync::{self};
use calzero::view::accounts::{AccountsDialog, Effect, Message, Phase, Row, SignOutFailure, rows};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::ACCOUNTS_CONTEXT;
use super::calendar::CalendarView;
use super::data::Command;
use super::style::{self, palette};
use super::widgets;

impl CalendarView {
    /// The dialog's rows, from the accounts the view knows.
    pub(super) fn account_rows(&self) -> Vec<Row> {
        rows(
            self.status.account_order.iter().map(|a| {
                let needs = matches!(self.status.accounts.get(a), Some(AccountState::NeedsSignIn));
                let known = self.status.account_clients.get(a).map(|c| c.kind);
                (a.clone(), needs, known)
            }),
            Workspace::built_in(),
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

/// How an account stands, for its row.
fn state_text(state: Option<&AccountState>) -> (&'static str, bool) {
    match state {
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
                let (text, warn) = state_text(view.status.accounts.get(email));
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
