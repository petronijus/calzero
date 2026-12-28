//! Reminders on the desktop: each popup reminder of the shown calendars'
//! events (the event's own, else its calendar's default) is a desktop
//! notification when it comes due, and a meeting with a call gets one
//! before it starts, with a chime when asked for. The notification offers
//! Join (when there is a call), Snooze and Open (the event in calzero).
//! Settings › Notifications decides which show, when the meeting alert
//! comes, its sound and how long Snooze waits.
//!
//! A new invitation (one the inbox lists that was not there at the last
//! read; never the ones waiting when calzero starts) is a notification
//! too, with Yes / No / Maybe (answered as from the inbox: nobody
//! e-mailed; a series asks this event or all first) and Open.
//!
//! The reminders ahead are planned off the UI thread (`Library::reminders`)
//! and kept in memory; every half minute the ones due are picked from the
//! plan (`calzero::upcoming::fires`). It is made again when the store
//! changed or after an hour, so a quiet calendar costs no reads. A reminder
//! that came due while the machine slept is dropped after ten minutes. The
//! notification is `notify-send`, run on a thread of its own that waits
//! for the button pressed; titles go to it as arguments, never through a
//! shell, with markup characters escaped.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use async_channel::Sender;
use calzero::upcoming::{Alerts, Kept, fires};
use calzero::view::calls::CustomLink;
use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use gpui_kit::*;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp};

use super::calendar::CalendarView;
use super::data::Reminder;

/// How often due reminders are looked for.
pub const CHECK: Duration = Duration::from_secs(30);
/// How far ahead reminders are looked for.
const AHEAD_HOURS: i64 = 30;
/// How long a plan is kept when nothing changes; it reaches this much
/// further, so its last look sees as far as its first.
const KEEPS_HOURS: i64 = 1;

/// What a plan was made for: another needs a plan of its own.
#[derive(Clone, PartialEq)]
struct PlanFor {
    zone: TimeZone,
    alerts: Alerts,
    links: Vec<CustomLink>,
}

/// What was shown, and what comes back.
#[derive(Default)]
pub struct Reminders {
    /// The reminders ahead, as last planned.
    plan: Kept<(PlanFor, Rc<[Reminder]>)>,
    sent: HashSet<(EventKey, i64)>,
    last: Option<Timestamp>,
    snoozed: Vec<(Timestamp, Reminder)>,
    task: Option<Task<()>>,
    /// What was shown: its title and moment (what the UI tests check).
    pub shown: Vec<(String, Timestamp)>,
    /// Where a notification's button goes: the window (none in tests).
    pub pressed: Option<Sender<Pressed>>,
    /// The invitations already announced or passed over.
    announced: HashSet<String>,
    /// The first inbox read of this run: only invitations Google changed
    /// after it are new.
    since: Option<Timestamp>,
    /// The new invitations announced: their titles (the UI tests).
    pub invited: Vec<String>,
    /// Record only, show nothing on the desktop (the UI tests).
    pub quiet: bool,
}

/// A button pressed on a notification.
pub enum Pressed {
    Join(String),
    Snooze(Reminder),
    Open(Reminder),
    /// An invitation answered from its notification.
    Answer(Occurrence, &'static str),
    /// An invitation's Open.
    Show(Occurrence),
}

impl Reminders {
    /// The store changed: to be planned again.
    pub fn changed(&mut self) {
        self.plan.changed();
    }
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
        let now = self.fixed_now.unwrap_or_else(Timestamp::now);
        let made_for = PlanFor {
            zone: self.zone.clone(),
            alerts: Alerts {
                reminders: self.prefs.reminders,
                meeting_before: self.prefs.meeting_alert.minutes(),
            },
            links: self.calls.links.clone(),
        };
        let keeps = SignedDuration::from_hours(KEEPS_HOURS);
        if let Some((of, plan)) = self.reminders.plan.fresh(now, keeps)
            && *of == made_for
        {
            let plan = plan.clone();
            self.show_due(&plan, now, &pressed);
            return;
        }
        let reading = self.reminders.plan.reading();
        self.reminders.task = Some(cx.spawn(async move |this, cx| {
            let (made_for, planned) = cx
                .background_executor()
                .spawn(async move {
                    let PlanFor {
                        zone,
                        alerts,
                        links,
                    } = &made_for;
                    let hours = AHEAD_HOURS + KEEPS_HOURS;
                    let planned = library.reminders(now, hours, zone, *alerts, links);
                    (made_for, planned)
                })
                .await;
            let _ = this.update(cx, |v, _| {
                v.reminders.task = None;
                match planned {
                    Ok(list) => {
                        let list: Rc<[Reminder]> = list.into();
                        let kept = (made_for, list.clone());
                        v.reminders.plan.keep(now, kept, reading);
                        v.show_due(&list, now, &pressed);
                    }
                    // The snoozed ones come back all the same; the next look
                    // reads again, from where this one should have.
                    Err(_) => {
                        let last = v.reminders.last;
                        v.show_due(&[], now, &pressed);
                        v.reminders.last = last;
                    }
                }
            });
        }));
    }

    /// Shows what of `planned` came due since the last look, and the
    /// snoozed ones whose time has come. Nothing of an event that has
    /// started.
    pub(super) fn show_due(
        &mut self,
        planned: &[Reminder],
        now: Timestamp,
        pressed: &Sender<Pressed>,
    ) {
        // The first look reaches back as far as a reminder may be late.
        let start = now.checked_sub(Span::new().minutes(10)).unwrap_or(now);
        let last = *self.reminders.last.get_or_insert(start);
        self.reminders.last = Some(now);
        let mut due: Vec<Reminder> = planned
            .iter()
            .filter(|r| r.start > now && fires(r.at, last, now))
            .cloned()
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
                    let sound = r.meeting && self.prefs.alert_sound;
                    notify(
                        &r,
                        now,
                        &self.zone,
                        self.prefs.snooze_minutes,
                        sound,
                        pressed.clone(),
                    );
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

    /// The inbox was read: the invitations Google sent or changed since
    /// the first read of this run, not announced before, are announced
    /// when the settings say so. What waited when calzero started, and
    /// what a first sync of an account brings in, is older: passed over.
    pub(super) fn announce_invites(&mut self) {
        let since = *self.reminders.since.get_or_insert(self.now);
        let list = self.invites.list.clone();
        let updated = self.invites.updated.clone();
        let new: Vec<&Occurrence> = list
            .iter()
            .filter(|o| {
                let key = calzero::view::inbox::invite_key(o);
                let fresh = updated.get(&key).is_some_and(|at| *at > since);
                fresh && self.reminders.announced.insert(key)
            })
            .collect();
        if !self.prefs.invite_notifications {
            return;
        }
        for o in new {
            self.reminders.invited.push(super::style::title(o));
            if let (false, Some(pressed)) = (self.reminders.quiet, &self.reminders.pressed) {
                notify_invite(o, &self.zone, pressed.clone());
            }
        }
    }

    /// As at the start of a run, `now`: invitations Google changed before
    /// it are not new (the UI tests start one again).
    #[cfg(test)]
    pub(super) fn restart_announcements(&mut self, now: Timestamp) {
        self.reminders.announced.clear();
        self.reminders.since = Some(now);
    }

    /// A notification's button.
    pub(super) fn on_pressed(
        &mut self,
        pressed: Pressed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match pressed {
            Pressed::Join(url) => super::links::open(&url, cx),
            Pressed::Snooze(mut r) => {
                let at = Timestamp::now()
                    .checked_add(Span::new().minutes(self.prefs.snooze_minutes))
                    .unwrap_or_else(|_| Timestamp::now());
                r.at = at;
                self.reminders.snoozed.push((at, r));
            }
            Pressed::Open(r) => self.show_from_desktop(&r.occurrence, window, cx),
            Pressed::Show(o) => self.show_from_desktop(&o, window, cx),
            Pressed::Answer(o, response) => {
                // A series asks first: the window comes forward for it.
                if o.master_id.is_some() {
                    window.activate_window();
                    if self.ask.is_some() {
                        self.status.notice = Some(format!(
                            "Answer the open question first; “{}” waits in the inbox (I)",
                            super::style::title(&o)
                        ));
                        cx.notify();
                        return;
                    }
                }
                self.respond(o, response, None, window, cx);
            }
        }
    }

    /// Open on a notification: the window, at the event, selected.
    fn show_from_desktop(&mut self, o: &Occurrence, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        let day = o.start(&self.zone).to_zoned(self.zone.clone()).date();
        self.go_to_day(day, cx);
        self.leave_card(&EventKey::of(o), window, cx);
        self.selection.only(EventKey::of(o));
        if self.ask.is_none() {
            window.focus(&self.grid_focus(), cx);
        }
        self.focus_floating_card(window, cx);
        cx.notify();
    }
}

/// Shows the new invitation `o` and waits, on a thread of its own, for a
/// button.
fn notify_invite(o: &Occurrence, zone: &jiff::tz::TimeZone, pressed: Sender<Pressed>) {
    let start = o.start(zone).to_zoned(zone.clone());
    let when = format!(
        "{} {}",
        super::style::day(start.date()),
        super::style::time(&start)
    );
    let args: Vec<String> = vec![
        "--app-name=calzero".into(),
        "--icon=x-office-calendar".into(),
        "--category=calendar".into(),
        "--action=accepted=Yes".into(),
        "--action=declined=No".into(),
        "--action=tentative=Maybe".into(),
        "--action=open=Open".into(),
        "--".into(),
        escape(&format!("Invitation: {}", super::style::title(o))),
        escape(&when),
    ];
    let o = o.clone();
    let spawned = std::thread::Builder::new()
        .name("calzero-invite".into())
        .spawn(move || {
            let Ok(out) = std::process::Command::new("notify-send")
                .args(&args)
                .output()
            else {
                return;
            };
            let action = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let p = match action.as_str() {
                "accepted" => Some(Pressed::Answer(o, "accepted")),
                "declined" => Some(Pressed::Answer(o, "declined")),
                "tentative" => Some(Pressed::Answer(o, "tentative")),
                "open" => Some(Pressed::Show(o)),
                _ => None,
            };
            if let Some(p) = p {
                let _ = pressed.send_blocking(p);
            }
        });
    if let Err(e) = spawned {
        eprintln!("calzero: cannot show an invitation: {e}");
    }
}

/// Shows `r` (with a chime when `sound`) and waits, on a thread of its
/// own, for a button; Snooze waits `snooze` minutes.
fn notify(
    r: &Reminder,
    now: Timestamp,
    zone: &jiff::tz::TimeZone,
    snooze: i64,
    sound: bool,
    pressed: Sender<Pressed>,
) {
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
            super::style::day(start.date()),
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
    args.push(format!("--action=snooze=Snooze {snooze} min"));
    args.push("--action=open=Open".into());
    args.push("--".into());
    args.push(title);
    args.push(escape(&when));
    let r = r.clone();
    let spawned = std::thread::Builder::new()
        .name("calzero-notify".into())
        .spawn(move || {
            if sound {
                chime();
            }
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

/// The sound theme's "new message" chime, on a thread of its own so the
/// notification does not wait for it: libcanberra when it is there, else
/// the freedesktop theme's file through PipeWire. Nothing when neither
/// can play it.
fn chime() {
    const NAME: &str = "message-new-instant";
    let spawned = std::thread::Builder::new()
        .name("calzero-chime".into())
        .spawn(|| {
            let played = std::process::Command::new("canberra-gtk-play")
                .args(["-i", NAME, "-d", "calzero"])
                .status()
                .is_ok_and(|s| s.success());
            if !played {
                let file = format!("/usr/share/sounds/freedesktop/stereo/{NAME}.oga");
                let _ = std::process::Command::new("pw-play").arg(file).status();
            }
        });
    if let Err(e) = spawned {
        eprintln!("calzero: cannot play the chime: {e}");
    }
}
