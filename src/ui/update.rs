//! Updates in the window: the daily look for a newer calzero
//! (`calzero::update`), the bar under the toolbar that offers it, and
//! getting it (`Ctrl+Shift+U`): installed for an app or a tar.gz the user
//! can write, then restarted into when the user says so (`Ctrl+Shift+U`
//! again, with what `Ctrl+Q` waits for), the command copied for a package
//! manager, the page that says how otherwise. `Alt+U` says "Not now" to
//! that release; a newer one is offered again.

use std::path::PathBuf;
use std::time::Duration;

use calzero::update::{self, Available, How, Version};
use gpui_kit::*;

use super::calendar::CalendarView;
use super::style::{self, palette};
use super::widgets;

/// The first look, a while after the start (the calendar first).
const FIRST_LOOK: Duration = Duration::from_secs(60);
/// Then once a day: calzero stays open all day.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where updates stand.
#[derive(Default)]
pub struct Updates {
    pub state: State,
    /// The release the user said "Not now" to (stored), or the bar of
    /// one installed put away.
    pub dismissed: Option<Version>,
    /// A look or an install on its way; dropped, it stops.
    work: Option<Task<()>>,
    /// The daily looks.
    looks: Option<Task<()>>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle,
    Looking,
    Available(Available),
    Installing(Version),
    /// In place; it runs from the next start (`program`).
    Installed {
        version: Version,
        program: PathBuf,
    },
    /// Installing failed; offered again.
    Failed {
        available: Available,
        why: String,
    },
}

impl Updates {
    /// The release the bar offers, if it shows.
    fn offered(&self) -> Option<&Available> {
        match &self.state {
            State::Available(a) | State::Failed { available: a, .. } => {
                (self.dismissed != Some(a.release.version)).then_some(a)
            }
            _ => None,
        }
    }
}

impl CalendarView {
    /// The daily look, from now on (an official build only).
    pub(super) fn start_update_looks(&mut self, cx: &mut Context<Self>) {
        if !update::enabled() {
            return;
        }
        self.updates.looks = Some(cx.spawn(async move |this, cx| {
            let mut wait = FIRST_LOOK;
            loop {
                cx.background_executor().timer(wait).await;
                wait = EVERY;
                if this
                    .update(cx, |v, cx| v.look_for_update(false, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// Asks GitHub for the newest calzero; `by_hand` says what it found
    /// even when there is nothing new, and looks with the setting off.
    pub(super) fn look_for_update(&mut self, by_hand: bool, cx: &mut Context<Self>) {
        if !update::enabled() {
            if by_hand {
                self.status.notice =
                    Some("This calzero is built from source: it updates with its checkout".into());
                cx.notify();
            }
            return;
        }
        if (!by_hand && !self.prefs.update_check)
            || matches!(
                self.updates.state,
                State::Looking | State::Installing(_) | State::Installed { .. }
            )
        {
            return;
        }
        let Some(library) = self.library.clone() else {
            return;
        };
        self.updates.state = State::Looking;
        self.updates.work = Some(cx.spawn(async move |this, cx| {
            let (dismissed, found) = cx
                .background_executor()
                .spawn(async move {
                    let dismissed = library.update_dismissed().ok().flatten();
                    (dismissed, update::check())
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.updates.dismissed = dismissed;
                v.updates.state = match found {
                    Ok(Some(available)) => {
                        if by_hand {
                            // Asked for: shown even if once dismissed.
                            v.updates.dismissed = None;
                        }
                        State::Available(available)
                    }
                    Ok(None) => {
                        if by_hand {
                            v.status.notice = Some(format!(
                                "calzero {} is the newest",
                                calzero::version::THIS.version
                            ));
                        }
                        State::Idle
                    }
                    Err(why) => {
                        if by_hand {
                            v.status.notice = Some(format!("Could not look for updates: {why}"));
                        }
                        State::Idle
                    }
                };
                v.updates.work = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// `Ctrl+Shift+U`: gets the release offered, restarts into one
    /// installed, or looks for one.
    pub(super) fn update_calzero(&mut self, cx: &mut Context<Self>) {
        let available = match &self.updates.state {
            State::Available(a) | State::Failed { available: a, .. } => a.clone(),
            State::Installed { program, .. } => return self.restart_updated(program.clone(), cx),
            State::Idle => return self.look_for_update(true, cx),
            State::Looking | State::Installing(_) => return,
        };
        self.updates.dismissed = None;
        match available.how() {
            How::Restart => self.install_update(available, cx),
            How::Command(command) => {
                cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                self.status.notice = Some(format!("Copied, to run in a terminal: {command}"));
            }
            How::Help(url) => super::links::open(&url, cx),
        }
        cx.notify();
    }

    /// Downloads and checks `available` and puts it in place
    /// (`update::apply`); it runs once calzero restarts, which the user
    /// chooses. Nothing this calzero holds is touched meanwhile.
    fn install_update(&mut self, available: Available, cx: &mut Context<Self>) {
        let version = available.release.version;
        self.updates.state = State::Installing(version);
        self.updates.work = Some(cx.spawn(async move |this, cx| {
            let attempt = available.clone();
            let done = cx
                .background_executor()
                .spawn(async move {
                    let staged = update::apply::stage(&attempt)?;
                    update::apply::install(staged)
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.updates.work = None;
                match done {
                    Ok(program) => {
                        v.updates.state = State::Installed { version, program };
                        cx.notify();
                    }
                    Err(why) => {
                        v.updates.state = State::Failed {
                            available,
                            why: why.to_string(),
                        };
                        cx.notify();
                    }
                }
            });
        }));
    }

    /// Restarts into the calzero installed: what `Ctrl+Q` waits for waits
    /// here too; the new one starts once this one has quit.
    fn restart_updated(&mut self, program: PathBuf, cx: &mut Context<Self>) {
        if let Some(waits) = self.quit_waits() {
            self.status.notice = Some(format!("{waits}; restart when it is done"));
            cx.notify();
            return;
        }
        self.updates.work = Some(cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { update::apply::restart(&program) })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.updates.work = None;
                match started {
                    Ok(()) => cx.quit(),
                    Err(why) => {
                        v.status.notice = Some(format!(
                            "The new calzero is installed but could not be started ({why}); quit and start calzero"
                        ));
                        cx.notify();
                    }
                }
            });
        }));
    }

    /// `Alt+U`: not this release; a newer one is offered again.
    pub(super) fn dismiss_update(&mut self, cx: &mut Context<Self>) {
        if let State::Installed { version, .. } = self.updates.state {
            // Only the bar goes: the next start runs it anyway.
            self.updates.dismissed = Some(version);
            cx.notify();
            return;
        }
        let Some(version) = self.updates.offered().map(|a| a.release.version) else {
            return;
        };
        self.updates.dismissed = Some(version);
        if let Some(library) = self.library.clone() {
            cx.background_executor()
                .spawn(async move {
                    let _ = library.save_update_dismissed(version);
                })
                .detach();
        }
        cx.notify();
    }

    /// One line for About: where updates stand.
    pub(super) fn update_line(&self) -> String {
        if !update::enabled() {
            return "Built from source: it updates with its checkout".into();
        }
        match &self.updates.state {
            State::Looking => "Looking for a newer calzero…".into(),
            State::Installing(v) => format!("Installing calzero {v}…"),
            State::Installed { version, .. } => {
                format!("calzero {version} is installed · Ctrl+Shift+U restarts into it")
            }
            State::Available(a) | State::Failed { available: a, .. } => {
                format!("calzero {} is out · Ctrl+Shift+U", a.release.version)
            }
            State::Idle if self.prefs.update_check => {
                "Looked for daily · Ctrl+Shift+U looks now".into()
            }
            State::Idle => "Not looked for (Settings) · Ctrl+Shift+U looks now".into(),
        }
    }
}

/// The bar under the toolbar: a newer calzero, being installed, or why
/// installing it failed.
pub fn bar(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<Div> {
    let p = palette();
    let u = &view.updates;
    let (text, action) = match (&u.state, u.offered()) {
        (State::Installing(v), _) => (
            format!("Installing calzero {v}; you can go on working…"),
            None,
        ),
        (State::Installed { version, .. }, _) if u.dismissed != Some(*version) => (
            format!("calzero {version} is installed; it runs from the next start."),
            Some("Restart now"),
        ),
        (State::Failed { why, .. }, Some(a)) => (
            format!(
                "calzero {} could not be installed: {why}",
                a.release.version
            ),
            Some("Try again"),
        ),
        (_, Some(a)) => {
            let version = a.release.version;
            match a.how() {
                How::Restart => (
                    format!("calzero {version} is out."),
                    Some("Update and restart"),
                ),
                How::Command(command) => (
                    format!("calzero {version} is out: {command}"),
                    Some("Copy the command"),
                ),
                How::Help(_) => (format!("calzero {version} is out."), Some("How to update…")),
            }
        }
        _ => return None,
    };
    let mut bar = div()
        .debug_selector(|| "update-bar".into())
        .flex()
        .flex_none()
        .items_center()
        .gap_3()
        .px_4()
        .py_1()
        .border_b_1()
        .border_color(p.border)
        .bg(p.selection)
        .text_size(px(style::TEXT_PX))
        .child(div().flex_1().min_w_0().child(text));
    if let Some(label) = action {
        bar = bar
            .child(widgets::button(
                "update-yes",
                label,
                "Ctrl+Shift+U",
                &p,
                cx,
                |v, _, cx| v.update_calzero(cx),
            ))
            .child(widgets::button(
                "update-no",
                "Not now",
                "Alt+U",
                &p,
                cx,
                |v, _, cx| v.dismiss_update(cx),
            ));
    }
    Some(bar)
}
