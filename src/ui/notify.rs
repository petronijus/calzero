//! Reminders on the desktop: each popup reminder of the shown calendars'
//! events (the event's own, else its calendar's default) is a desktop
//! notification when it comes due, and a meeting with a call gets one a
//! minute before it starts. The notification offers Join (when there is
//! a call), Snooze (five minutes) and Open (the event in calzero).
//!
//! What is due is worked out off the UI thread every half minute
//! (`Library::reminders`, `calzero::upcoming::fires`); a reminder that
//! came due while the machine slept is dropped after ten minutes. The
//! notification is `notify-send`, run on a thread of its own that waits
//! for the button pressed; titles go to it as arguments, never through a
//! shell, with markup characters escaped.

use std::collections::HashSet;
use std::time::Duration;

use async_channel::Sender;
use calzero::upcoming::fires;
use calzero::view::selection::EventKey;
use gpui_kit::*;
use jiff::{Span, Timestamp};

use super::calendar::CalendarView;
use super::data::Reminder;

/// How often due reminders are looked for.
pub const CHECK: Duration = Duration::from_secs(30);
/// How far ahead reminders are planned.
const AHEAD_HOURS: i64 = 30;
/// A snoozed reminder comes back after this.
const SNOOZE_MINUTES: i64 = 5;

/// What was shown, and what comes back.
#[derive(Default)]
pub struct Reminders {
    sent: HashSet<(EventKey, i64)>,
    last: Option<Timestamp>,
    snoozed: Vec<(Timestamp, Reminder)>,
    task: Option<Task<()>>,
    /// What was shown: its title and moment (what the UI tests check).
    pub shown: Vec<(String, Timestamp)>,
    /// Record only, show nothing on the desktop (the UI tests).
    pub quiet: bool,
}

/// A button pressed on a notification.
pub enum Pressed {
    Join(String),
    Snooze(Reminder),
    Open(Reminder),
}

impl CalendarView {
    /// Looks for reminders due since the last look (off the UI thread)
    /// and shows them.
    pub(super) fn check_reminders(&mut self, pressed: Sender<Pressed>, cx: &mut Context<Self>) {
        if self.reminders.task.is_some() {
            return;
        }
        let Some(library) = self.library.clone() else {
            return;
        };
        let now = Timestamp::now();
        let zone = self.zone.clone();
        self.reminders.task = Some(cx.spawn(async move |this, cx| {
            let planned = cx
                .background_executor()
                .spawn(async move { library.reminders(now, AHEAD_HOURS, &zone) })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.reminders.task = None;
                v.show_due(planned, now, &pressed, cx);
            });
        }));
    }

    pub(super) fn show_due(
        &mut self,
        planned: Vec<Reminder>,
        now: Timestamp,
        pressed: &Sender<Pressed>,
        _cx: &mut Context<Self>,
    ) {
        // The first look reaches back as far as a reminder may be late.
        let start = now.checked_sub(Span::new().minutes(10)).unwrap_or(now);
        let last = *self.reminders.last.get_or_insert(start);
        self.reminders.last = Some(now);
        let mut due: Vec<Reminder> = planned
            .into_iter()
            .filter(|r| fires(r.at, last, now))
            .collect();
        // Snoozed ones whose time has come.
        let (back, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.reminders.snoozed)
            .into_iter()
            .partition(|(at, _)| *at <= now);
        self.reminders.snoozed = waiting;
        due.extend(back.into_iter().map(|(_, r)| r));
        for r in due {
            let key = (EventKey::of(&r.occurrence), r.at.as_second());
            if self.reminders.sent.insert(key) {
                self.reminders
                    .shown
                    .push((super::style::title(&r.occurrence), r.at));
                if !self.reminders.quiet {
                    notify(&r, now, &self.zone, pressed.clone());
                }
            }
        }
        // What is over is forgotten.
        let keep_after = now.as_second() - 2 * 24 * 3600;
        self.reminders
            .shown
            .retain(|(_, at)| at.as_second() > keep_after);
        self.reminders
            .sent
            .retain(|(_, at)| *at > now.as_second() - 2 * 24 * 3600);
    }

    /// A notification's button.
    pub(super) fn on_pressed(
        &mut self,
        pressed: Pressed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match pressed {
            Pressed::Join(url) => cx.open_url(&url),
            Pressed::Snooze(mut r) => {
                let at = Timestamp::now()
                    .checked_add(Span::new().minutes(SNOOZE_MINUTES))
                    .unwrap_or_else(|_| Timestamp::now());
                r.at = at;
                self.reminders.snoozed.push((at, r));
            }
            Pressed::Open(r) => {
                window.activate_window();
                let day = r.start.to_zoned(self.zone.clone()).date();
                self.go_to_day(day, cx);
                self.selection.only(EventKey::of(&r.occurrence));
                window.focus(&self.grid_focus(), cx);
                cx.notify();
            }
        }
    }
}

/// Shows `r` and waits, on a thread of its own, for a button.
fn notify(r: &Reminder, now: Timestamp, zone: &jiff::tz::TimeZone, pressed: Sender<Pressed>) {
    let title = escape(&super::style::title(&r.occurrence));
    let start = r.start.to_zoned(zone.clone());
    let left = (r.start.as_second() - now.as_second()).div_euclid(60);
    let when = if left <= 0 {
        format!("now · {}", super::style::time(&start))
    } else if left < 60 {
        format!("in {left} min · {}", super::style::time(&start))
    } else {
        format!(
            "{} {}",
            start.strftime("%a %-d %b"),
            super::style::time(&start)
        )
    };
    let mut args: Vec<String> = vec![
        "--app-name=calzero".into(),
        "--icon=x-office-calendar".into(),
        "--category=calendar".into(),
    ];
    if r.join.is_some() {
        args.push("--action=join=Join".into());
    }
    args.push(format!("--action=snooze=Snooze {SNOOZE_MINUTES} min"));
    args.push("--action=open=Open".into());
    args.push("--".into());
    args.push(title);
    args.push(escape(&when));
    let r = r.clone();
    let spawned = std::thread::Builder::new()
        .name("calzero-notify".into())
        .spawn(move || {
            let Ok(out) = std::process::Command::new("notify-send")
                .args(&args)
                .output()
            else {
                return;
            };
            let action = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let p = match action.as_str() {
                "join" => r.join.clone().map(Pressed::Join),
                "snooze" => Some(Pressed::Snooze(r)),
                "open" => Some(Pressed::Open(r)),
                _ => None,
            };
            if let Some(p) = p {
                let _ = pressed.send_blocking(p);
            }
        });
    if let Err(e) = spawned {
        eprintln!("calzero: cannot show a reminder: {e}");
    }
}

/// A plain notification, no buttons (an error the user is not looking at
/// calzero to see); off the UI thread. The thread it runs on comes back
/// for a caller that is about to exit and must wait for it.
pub fn tell(text: &str) -> Option<std::thread::JoinHandle<()>> {
    let text = escape(text);
    std::thread::Builder::new()
        .name("calzero-notify".into())
        .spawn(move || {
            let _ = std::process::Command::new("notify-send")
                .args([
                    "--app-name=calzero",
                    "--urgency=critical",
                    "--",
                    "calzero",
                    &text,
                ])
                .status();
        })
        .ok()
}

/// Text for a notification body, which a daemon may read as markup.
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
