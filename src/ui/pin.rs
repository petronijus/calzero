//! Other people's calendars in the calendar list: pinned with `P`, taken
//! out again from the sidebar.
//!
//! Pinning subscribes the account to the calendar (`calendarList.insert`),
//! so it behaves like the user's own: it syncs, can be coloured, hidden and
//! kept hidden. Both changes are sent by the poller only after an explicit
//! action here: a person chosen in the dialog, a second click on "Remove".
//! A calendar leaves the store when the list read after the removal no
//! longer has it, never on this module's word.

use chronos::people::Found;
use chronos::store::CalendarKey;
use chronos::sync;
use chronos::sync::poller::{Command, ListChange, ListOp};
use gpui_kit::*;

use super::calendar::CalendarView;

/// A calendar-list change sent and not answered yet.
pub enum ListPending {
    Pin { who: String },
    Unpin { name: String },
}

impl CalendarView {
    /// `Enter` on a person in the `P` dialog: their calendar joins the list
    /// of the account that can see it.
    pub(super) fn pin_calendar(&mut self, found: Found, cx: &mut Context<Self>) {
        let email = found.email.to_lowercase();
        let who = found.name.clone().unwrap_or_else(|| email.clone());
        let message = if self
            .snapshot
            .rows
            .iter()
            .any(|r| r.calendar_id.eq_ignore_ascii_case(&email))
        {
            Some(format!("{who} is in your calendar list already"))
        } else if self
            .people
            .side
            .as_ref()
            .is_some_and(|s| s.pinning.is_some())
        {
            Some("Still adding the last one".to_owned())
        } else {
            None
        };
        if let Some(message) = message {
            self.set_pin_message(Some(message), cx);
            return;
        }
        let Some(account) = self.side_account(Some(&email)) else {
            self.set_pin_message(Some("No account is signed in here".into()), cx);
            return;
        };
        self.next_request += 1;
        let request = self.next_request;
        let change = ListChange {
            request,
            account,
            calendar_id: email,
            op: ListOp::Pin,
        };
        if !self.send_list_change(change) {
            self.set_pin_message(
                Some("The sync is not running; nothing was added".into()),
                cx,
            );
            return;
        }
        self.list_ops
            .insert(request, ListPending::Pin { who: who.clone() });
        if let Some(s) = &mut self.people.side {
            s.pinning = Some(request);
        }
        self.set_pin_message(Some(format!("Adding {who}…")), cx);
    }

    /// "Remove from list" on a calendar of someone else: the first click
    /// asks, the second sends.
    pub(super) fn unpin_calendar(&mut self, key: CalendarKey, cx: &mut Context<Self>) {
        let Some(row) = self.snapshot.rows.iter().find(|r| r.key == key).cloned() else {
            return;
        };
        // Only someone else's calendar leaves the list: never the account's
        // own, whatever the row says.
        if !row.can_unpin {
            return;
        }
        if self.confirm_unpin != Some(key) {
            self.confirm_unpin = Some(key);
            cx.notify();
            return;
        }
        self.confirm_unpin = None;
        self.next_request += 1;
        let request = self.next_request;
        let change = ListChange {
            request,
            account: row.account.clone(),
            calendar_id: row.calendar_id.clone(),
            op: ListOp::Unpin {
                etag: row.etag.clone(),
            },
        };
        if self.send_list_change(change) {
            self.list_ops
                .insert(request, ListPending::Unpin { name: row.name });
        } else {
            self.status.write_errors.insert(
                "calendars",
                "The sync is not running; nothing was removed".into(),
            );
        }
        cx.notify();
    }

    fn send_list_change(&mut self, change: ListChange) -> bool {
        self.commands
            .as_ref()
            .is_some_and(|c| c.try_send(Command::List(Box::new(change))).is_ok())
    }

    /// Google answered a calendar-list change: `false` when `request` is
    /// not one.
    pub(super) fn list_written(
        &mut self,
        request: u64,
        result: &Result<(), sync::Error>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pending) = self.list_ops.remove(&request) else {
            return false;
        };
        match (pending, result) {
            (ListPending::Pin { who }, result) => {
                if let Some(s) = &mut self.people.side
                    && s.pinning == Some(request)
                {
                    s.pinning = None;
                }
                let message = match result {
                    Ok(()) => format!("Added {who}. Another one, or Esc"),
                    Err(sync::Error::NotShared { .. }) => format!(
                        "{who} shares no calendar with you, only free/busy at most: F finds a time"
                    ),
                    Err(e) => format!("{who} was not added: {e}"),
                };
                self.set_pin_message(Some(message), cx);
            }
            (ListPending::Unpin { .. }, Ok(())) => {
                self.status.write_errors.remove("calendars");
            }
            (ListPending::Unpin { name }, Err(e)) => {
                self.status
                    .write_errors
                    .insert("calendars", format!("{name} was not removed: {e}"));
            }
        }
        cx.notify();
        true
    }

    fn set_pin_message(&mut self, message: Option<String>, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.people.side {
            s.message = message;
        }
        cx.notify();
    }
}
