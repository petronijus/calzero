//! The accounts dialog (`A`): the signed-in accounts with their state,
//! adding one (Google's consent page in the browser), signing one in again
//! and signing one out. Its logic is `chronos::view::accounts`; this maps
//! it to elements and carries out what it asks for.
//!
//! Sign-out: the token leaves the keyring (`chronos::account::sign_out`;
//! with `R`, after chronos's access is revoked at Google, which signs the
//! account out on every computer), then the poller deletes the account's
//! calendars and events from the store. Nothing changes when Google or
//! the keyring cannot be reached, so it can be tried again.

use chronos::account::SignedIn;
use chronos::google::GoogleCalendar;
use chronos::sync::schedule::AccountState;
use chronos::sync::{self};
use chronos::view::accounts::{AccountsDialog, Effect, Message, Phase, Row, SignOutFailure, rows};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::ACCOUNTS_CONTEXT;
use super::calendar::CalendarView;
use super::data::Command;
use super::style::{self, palette};

impl CalendarView {
    /// The dialog's rows, from the accounts the view knows.
    pub(super) fn account_rows(&self) -> Vec<Row> {
        rows(self.status.account_order.iter().cloned())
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

    pub(super) fn accounts_select(&mut self, index: usize, cx: &mut Context<Self>) {
        let rows = self.account_rows();
        if let Some(d) = &mut self.accounts_dialog {
            d.select(index, &rows);
            cx.notify();
        }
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
                        cx.open_url(&pending.url);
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
                self.accounts_dialog = None;
                if let Some(back) = self.accounts_return.take() {
                    window.focus(&back, cx);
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
        let api = GoogleCalendar::connect(signed.client, signed.refresh);
        let handed = self.commands.as_ref().is_some_and(|c| {
            c.try_send(Command::AddAccount {
                email: email.clone(),
                api,
            })
            .is_ok()
        });
        if !handed {
            let problem = format!("{email}: signed in, but the sync has stopped; restart chronos");
            self.status
                .problems
                .insert(Some(email.clone()), problem.clone());
            if current {
                self.end_sign_in(Err(problem), &[]);
            }
            cx.notify();
            return;
        }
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
) -> Option<impl IntoElement + use<>> {
    let dialog = view.accounts_dialog.as_ref()?;
    let p = palette();
    let rows = view.account_rows();
    let selected = dialog.selected(&rows);
    let phase = dialog.phase().clone();
    let browsing = phase == Phase::Browsing;

    let mut list = div().flex().flex_col().gap_1();
    for (i, row) in rows.iter().enumerate() {
        let (label, detail, warn) = match row {
            Row::Account(a) => {
                let (text, warn) = state_text(view.status.accounts.get(a));
                let detail = match &phase {
                    Phase::SigningOut(x) if x == a => "signing out…",
                    Phase::SigningIn { again: Some(x), .. } if x == a => "signing in…",
                    _ => text,
                };
                (a.clone(), detail, warn)
            }
            Row::Add(kind) => (format!("Add: {}", kind.label()), "", false),
        };
        let first_add =
            matches!(row, Row::Add(_)) && i > 0 && matches!(rows[i - 1], Row::Account(_));
        list = list.child(
            div()
                .id(("account", i))
                .when(first_add, |e| e.mt_2())
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .h(px(28.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .when(i == selected && browsing, |e| e.bg(p.selection))
                .hover(|e| e.bg(p.hover))
                .on_click(cx.listener(move |v, _, _, cx| v.accounts_select(i, cx)))
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(if warn { p.warning } else { p.muted })
                        .child(detail),
                ),
        );
    }

    let hint: SharedString = match &phase {
        Phase::Browsing => "Enter: sign in (again) · Delete: sign out · Esc: close".into(),
        Phase::ConfirmSignOut(a) => format!(
            "Sign {a} out? Enter: remove it from this computer (its calendars \
             leave chronos here; nothing is deleted at Google) · R: also revoke \
             chronos's access at Google, which signs it out on every computer · \
             Esc: keep"
        )
        .into(),
        Phase::SigningIn { kind, .. } => format!(
            "Finish signing in ({}) in the browser. Ctrl+C copies the link · Esc: cancel",
            kind.label()
        )
        .into(),
        Phase::SigningOut(a) => format!("Signing {a} out…").into(),
    };
    let message = dialog.message().map(|m| match m {
        Message::Done(t) => (t.clone(), false),
        Message::Failed(t) => (t.clone(), true),
    });
    let confirming = matches!(phase, Phase::ConfirmSignOut(_));

    Some(
        div()
            .key_context(ACCOUNTS_CONTEXT)
            .track_focus(&view.accounts_focus)
            // Modal: the views underneath take no clicks while it is open,
            // and a click anywhere keeps the keyboard in the dialog.
            .absolute()
            .inset_0()
            .pt(px(style::TOOLBAR_PX + 8.0))
            .flex()
            .justify_center()
            .items_start()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, window, cx| window.focus(&v.accounts_focus, cx)),
            )
            .child(
                div()
                    .w(px(480.0))
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if confirming { p.warning } else { p.border })
                    .bg(p.background)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Accounts"))
                    .child(list)
                    .children(message.map(|(text, failed)| {
                        div()
                            .text_size(px(12.0))
                            .text_color(if failed { p.warning } else { p.foreground })
                            .child(text)
                    }))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(if confirming { p.warning } else { p.muted })
                            .child(hint),
                    ),
            ),
    )
}
