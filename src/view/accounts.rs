//! The accounts dialog (`A`) without a window: its rows, the selection,
//! and what each key asks for. The view carries out the [`Effect`]s and
//! reports back with [`AccountsDialog::sign_in_ended`] and
//! [`AccountsDialog::sign_out_ended`].
//!
//! Keys: up/down move; Enter adds an account of the selected kind, or
//! signs the selected account in again when it needs to (`S` does it for
//! any account); Delete asks to sign the selected
//! account out: Enter removes it from this computer, `R` also revokes
//! calzero's access at Google (every computer); Esc cancels what is
//! pending, then closes.

use crate::auth::{ClientKind, Workspace};

/// One line of the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// A signed-in account; `needs_sign_in` when its access ended. `kind`
    /// is the client it signs in again with.
    Account {
        email: String,
        needs_sign_in: bool,
        kind: ClientKind,
    },
    /// "Add an account" of this kind.
    Add(ClientKind),
}

/// The dialog's rows: the accounts in their order (each with whether it
/// must sign in again and the client it last signed in with, if known),
/// then one "add" row per kind of account there
/// is a client for with `workspace` ([`ClientKind::offered_with`]); the
/// app's is `clients::current().workspace()`.
pub fn rows(
    accounts: impl IntoIterator<Item = (String, bool, Option<ClientKind>)>,
    workspace: Option<&Workspace>,
) -> Vec<Row> {
    accounts
        .into_iter()
        .map(|(email, needs_sign_in, known)| Row::Account {
            kind: known.unwrap_or_else(|| ClientKind::for_account_with(&email, workspace)),
            email,
            needs_sign_in,
        })
        .chain(
            ClientKind::offered_with(workspace)
                .into_iter()
                .map(Row::Add),
        )
        .collect()
}

/// What the dialog is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Browsing,
    /// Asks whether to sign this account out.
    ConfirmSignOut(String),
    /// Waiting for the browser; `again` is the account signing in again.
    SigningIn {
        kind: ClientKind,
        again: Option<String>,
    },
    SigningOut(String),
}

/// What the view must do for a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Starts a sign-in and opens Google's page in the browser.
    SignIn {
        kind: ClientKind,
        again: Option<String>,
    },
    /// Forgets the account's token and its data on this computer; with
    /// `revoke`, first revokes calzero's access at Google.
    SignOut {
        account: String,
        revoke: bool,
    },
    /// Stops waiting for the browser.
    CancelSignIn,
    Close,
}

/// The last outcome, shown under the rows until the next action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Done(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountsDialog {
    selected: usize,
    phase: Phase,
    message: Option<Message>,
}

impl Default for AccountsDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl AccountsDialog {
    pub fn new() -> Self {
        Self {
            selected: 0,
            phase: Phase::Browsing,
            message: None,
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn message(&self) -> Option<&Message> {
        self.message.as_ref()
    }

    /// The selected row's index among `rows`, kept inside them when
    /// accounts came or went.
    pub fn selected(&self, rows: &[Row]) -> usize {
        self.selected.min(rows.len().saturating_sub(1))
    }

    /// Moves the selection, stopping at the ends. Only while browsing.
    pub fn step(&mut self, down: bool, rows: &[Row]) {
        if self.phase != Phase::Browsing || rows.is_empty() {
            return;
        }
        let at = self.selected(rows);
        self.selected = if down {
            (at + 1).min(rows.len() - 1)
        } else {
            at.saturating_sub(1)
        };
    }

    /// Selects a row by index (a click), as when browsing.
    pub fn select(&mut self, index: usize, rows: &[Row]) {
        if self.phase == Phase::Browsing && index < rows.len() {
            self.selected = index;
        }
    }

    /// Enter: confirms a sign-out being asked about, or adds an account of
    /// the selected kind, or signs the selected account in again when it
    /// needs to. On an account that works it does nothing: a new consent
    /// is never started by accident.
    pub fn enter(&mut self, rows: &[Row]) -> Option<Effect> {
        match &self.phase {
            Phase::ConfirmSignOut(_) => self.confirm_sign_out(false),
            Phase::Browsing => match rows.get(self.selected(rows))? {
                Row::Account {
                    needs_sign_in: false,
                    ..
                } => None,
                Row::Account { email, kind, .. } => {
                    let (kind, email) = (*kind, email.clone());
                    self.begin_sign_in(kind, Some(email))
                }
                Row::Add(kind) => self.begin_sign_in(*kind, None),
            },
            Phase::SigningIn { .. } | Phase::SigningOut(_) => None,
        }
    }

    /// `S`: signs the selected account in again, whatever its state (to
    /// grant scopes it was refused, say).
    pub fn sign_in_again(&mut self, rows: &[Row]) -> Option<Effect> {
        if self.phase != Phase::Browsing {
            return None;
        }
        match rows.get(self.selected(rows))? {
            Row::Account { email, kind, .. } => {
                let (kind, email) = (*kind, email.clone());
                self.begin_sign_in(kind, Some(email))
            }
            Row::Add(_) => None,
        }
    }

    /// A click on row `index`: selects it, and an "add" row acts at once.
    pub fn click(&mut self, index: usize, rows: &[Row]) -> Option<Effect> {
        self.select(index, rows);
        match rows.get(index) {
            Some(Row::Add(_)) if self.phase == Phase::Browsing => self.enter(rows),
            _ => None,
        }
    }

    fn begin_sign_in(&mut self, kind: ClientKind, again: Option<String>) -> Option<Effect> {
        self.phase = Phase::SigningIn {
            kind,
            again: again.clone(),
        };
        self.message = None;
        Some(Effect::SignIn { kind, again })
    }

    /// `R` while asking: signs out and revokes the access at Google.
    pub fn revoke(&mut self) -> Option<Effect> {
        self.confirm_sign_out(true)
    }

    fn confirm_sign_out(&mut self, revoke: bool) -> Option<Effect> {
        let Phase::ConfirmSignOut(account) = &self.phase else {
            return None;
        };
        let account = account.clone();
        self.phase = Phase::SigningOut(account.clone());
        self.message = None;
        Some(Effect::SignOut { account, revoke })
    }

    /// Delete: asks whether to sign the selected account out.
    pub fn delete(&mut self, rows: &[Row]) {
        if self.phase != Phase::Browsing {
            return;
        }
        if let Some(Row::Account { email, .. }) = rows.get(self.selected(rows)) {
            self.phase = Phase::ConfirmSignOut(email.clone());
            self.message = None;
        }
    }

    /// Esc: stops waiting for the browser, or drops the question, or
    /// closes. A sign-out already sent runs to its end.
    pub fn escape(&mut self) -> Option<Effect> {
        match self.phase {
            Phase::SigningIn { .. } => {
                self.phase = Phase::Browsing;
                Some(Effect::CancelSignIn)
            }
            Phase::ConfirmSignOut(_) => {
                self.phase = Phase::Browsing;
                None
            }
            Phase::SigningOut(_) => None,
            Phase::Browsing => Some(Effect::Close),
        }
    }

    /// The sign-in ended: `Ok` with the account and the scopes the user
    /// did not grant, or the error to show. Does nothing unless the dialog
    /// waits for one (it was cancelled).
    pub fn sign_in_ended(&mut self, result: Result<String, String>, missing: &[&str]) {
        if !matches!(self.phase, Phase::SigningIn { .. }) {
            return;
        }
        self.phase = Phase::Browsing;
        self.message = Some(match result {
            Ok(account) if missing.is_empty() => Message::Done(format!("{account} signed in")),
            Ok(account) => Message::Done(format!(
                "{account} signed in without: {} (guest suggestions will miss them; \
                 sign in again to grant them)",
                missing.join(", ")
            )),
            Err(e) => Message::Failed(format!("Sign-in failed: {e}")),
        });
    }

    /// The sign-out of `account` ended.
    pub fn sign_out_ended(&mut self, account: &str, result: Result<(), SignOutFailure>) {
        if self.phase == Phase::SigningOut(account.to_owned()) {
            self.phase = Phase::Browsing;
        }
        self.message = Some(match result {
            Ok(()) => Message::Done(format!("{account} signed out")),
            Err(SignOutFailure::Unchanged(e)) => {
                Message::Failed(format!("{account} is still signed in: {e}"))
            }
            Err(SignOutFailure::DataLeft(e)) => Message::Failed(format!(
                "{account} is signed out, but its calendars are still on this computer \
                 ({e}); sign out again to remove them"
            )),
        });
    }
}

/// How a sign-out failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignOutFailure {
    /// Nothing changed (Google or the keyring out of reach).
    Unchanged(String),
    /// The token is gone, the account's data is not.
    DataLeft(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "me@example.com";
    const WORK: &str = "me@work.example";

    fn workspace() -> Workspace {
        Workspace::parse(Some("Work"), "work.example").unwrap()
    }

    fn account(email: &str, needs_sign_in: bool) -> Row {
        Row::Account {
            email: email.into(),
            needs_sign_in,
            kind: ClientKind::for_account_with(email, Some(&workspace())),
        }
    }

    /// ME works, WORK must sign in again.
    fn two() -> Vec<Row> {
        rows(
            [(ME.to_owned(), false, None), (WORK.to_owned(), true, None)],
            Some(&workspace()),
        )
    }

    #[test]
    fn the_rows_are_the_accounts_then_one_add_per_kind() {
        assert_eq!(
            two(),
            [
                account(ME, false),
                account(WORK, true),
                Row::Add(ClientKind::Google),
                Row::Add(ClientKind::Workspace),
            ]
        );
        assert_eq!(
            rows([], None),
            [Row::Add(ClientKind::Google)],
            "no Workspace"
        );
    }

    #[test]
    fn an_account_signs_in_again_with_the_client_it_signed_in_with() {
        // Signed in through "Add: Google account" although its domain is
        // the Workspace's, or kept as a Workspace account by a build that
        // no longer has one: the stored client wins over the domain.
        let r = rows(
            [
                (WORK.to_owned(), true, Some(ClientKind::Google)),
                (ME.to_owned(), true, Some(ClientKind::Workspace)),
            ],
            None,
        );
        let mut d = AccountsDialog::new();
        assert_eq!(
            d.enter(&r),
            Some(Effect::SignIn {
                kind: ClientKind::Google,
                again: Some(WORK.into())
            })
        );
        d.escape();
        d.select(1, &r);
        assert_eq!(
            d.enter(&r),
            Some(Effect::SignIn {
                kind: ClientKind::Workspace,
                again: Some(ME.into())
            })
        );
    }

    #[test]
    fn the_selection_stops_at_the_ends_and_follows_shrinking_rows() {
        let mut d = AccountsDialog::new();
        let r = two();
        d.step(false, &r);
        assert_eq!(d.selected(&r), 0);
        for _ in 0..10 {
            d.step(true, &r);
        }
        assert_eq!(d.selected(&r), 3);
        assert_eq!(
            d.selected(&rows([], Some(&workspace()))),
            1,
            "an account went away"
        );
    }

    #[test]
    fn enter_adds_an_account_or_signs_one_in_again_with_its_own_client() {
        let r = two();
        let mut d = AccountsDialog::new();
        d.select(1, &r);
        assert_eq!(
            d.enter(&r),
            Some(Effect::SignIn {
                kind: ClientKind::Workspace,
                again: Some(WORK.into())
            })
        );
        // While it waits, keys do nothing but Esc.
        d.step(true, &r);
        assert_eq!(d.enter(&r), None);
        assert_eq!(d.escape(), Some(Effect::CancelSignIn));
        assert_eq!(d.phase(), &Phase::Browsing);

        d.select(2, &r);
        assert_eq!(
            d.enter(&r),
            Some(Effect::SignIn {
                kind: ClientKind::Google,
                again: None
            })
        );
        d.sign_in_ended(Ok("new@example.com".into()), &[]);
        assert_eq!(
            d.message(),
            Some(&Message::Done("new@example.com signed in".into()))
        );
    }

    #[test]
    fn enter_never_starts_a_consent_for_an_account_that_works() {
        let r = two();
        let mut d = AccountsDialog::new();
        assert_eq!(d.enter(&r), None);
        assert_eq!(d.phase(), &Phase::Browsing);
        assert_eq!(
            d.sign_in_again(&r),
            Some(Effect::SignIn {
                kind: ClientKind::Google,
                again: Some(ME.into())
            }),
            "S asks for it"
        );
    }

    #[test]
    fn a_click_selects_and_add_rows_act_at_once() {
        let r = two();
        let mut d = AccountsDialog::new();
        assert_eq!(d.click(1, &r), None);
        assert_eq!(d.selected(&r), 1);
        assert_eq!(
            d.click(3, &r),
            Some(Effect::SignIn {
                kind: ClientKind::Workspace,
                again: None
            })
        );
    }

    #[test]
    fn a_cancelled_sign_in_reports_nothing() {
        let r = two();
        let mut d = AccountsDialog::new();
        d.select(2, &r);
        d.enter(&r);
        d.escape();
        d.sign_in_ended(Err("cancelled".into()), &[]);
        assert_eq!(d.message(), None);
    }

    #[test]
    fn sign_out_asks_first_and_esc_keeps_the_account() {
        let r = two();
        let mut d = AccountsDialog::new();
        d.delete(&r);
        assert_eq!(d.phase(), &Phase::ConfirmSignOut(ME.into()));
        assert_eq!(d.escape(), None);
        assert_eq!(d.phase(), &Phase::Browsing);

        d.delete(&r);
        assert_eq!(
            d.enter(&r),
            Some(Effect::SignOut {
                account: ME.into(),
                revoke: false
            })
        );
        assert_eq!(d.escape(), None, "a sign-out sent runs to its end");
        d.sign_out_ended(
            ME,
            Err(SignOutFailure::Unchanged(
                "Google could not be reached".into(),
            )),
        );
        assert_eq!(d.phase(), &Phase::Browsing);
        assert!(matches!(d.message(), Some(Message::Failed(_))));
        assert_eq!(d.escape(), Some(Effect::Close));
    }

    #[test]
    fn r_revokes_only_while_asking() {
        let r = two();
        let mut d = AccountsDialog::new();
        assert_eq!(d.revoke(), None);
        d.delete(&r);
        assert_eq!(
            d.revoke(),
            Some(Effect::SignOut {
                account: ME.into(),
                revoke: true
            })
        );
    }

    #[test]
    fn delete_on_an_add_row_does_nothing() {
        let r = two();
        let mut d = AccountsDialog::new();
        d.select(3, &r);
        d.delete(&r);
        assert_eq!(d.phase(), &Phase::Browsing);
    }
}
