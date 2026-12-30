//! Updates in the window: the daily look for a newer calzero
//! (`calzero::update`) and getting it. An app or a tar.gz the user can
//! write to installs it by itself, unseen, unless Settings say otherwise:
//! then, and whenever that fails, a bar under the toolbar offers it
//! (`Ctrl+Shift+U`). Installed, it runs from the next start, which the bar
//! offers too and only the user brings about (`Ctrl+Shift+U` again, with
//! what `Ctrl+Q` waits for). For a package manager the bar copies the
//! command, or opens the page that says how. `Alt+U` says "Not now" to
//! that release; a newer one is offered again.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use calzero::update::apply::InPlace;
use calzero::update::{self, Available, Error, How, Install, Pace, Version};
use gpui_kit::*;
use jiff::Timestamp;

use super::calendar::CalendarView;
use super::style::{self, palette};
use super::widgets;

/// The first look, a while after the start (the calendar first).
const FIRST_LOOK: Duration = Duration::from_secs(60);
/// Then it is asked this often whether the day's look is due.
const TICK: Duration = Duration::from_secs(60 * 60);

/// Puts a checked update in place; the one that starts next.
pub type PutInPlace = Box<dyn FnOnce() -> Result<InPlace, Error> + Send>;

/// What the window asks of `calzero::update`: an interface, so the UI
/// tests need no GitHub and no calzero to replace. All of it blocks but
/// `enabled`.
pub trait UpdateOps: Send + Sync {
    /// Whether this build looks for updates at all.
    fn enabled(&self) -> bool;
    /// How this calzero is installed.
    fn detect(&self) -> Install;
    /// Removes what earlier updates left.
    fn tidy(&self, install: &Install);
    /// A release newer than `have`.
    fn check(&self, have: Option<Version>) -> Result<Option<Available>, Error>;
    /// Downloads and checks it; nothing of this calzero is touched yet.
    fn stage(&self, available: &Available) -> Result<PutInPlace, Error>;
    /// Starts `program` once this calzero has quit.
    fn restart(&self, program: &Path) -> Result<(), Error>;
}

struct Real;

impl UpdateOps for Real {
    fn enabled(&self) -> bool {
        update::enabled()
    }

    fn detect(&self) -> Install {
        Install::detect()
    }

    fn tidy(&self, install: &Install) {
        match update::apply::tidy(install) {
            // The one that updates now clears up itself.
            Ok(()) | Err(Error::Busy) => {}
            Err(why) => eprintln!("calzero: what an earlier update left stays: {why}"),
        }
    }

    fn check(&self, have: Option<Version>) -> Result<Option<Available>, Error> {
        update::check_since(have)
    }

    fn stage(&self, available: &Available) -> Result<PutInPlace, Error> {
        let staged = update::apply::stage(available)?;
        Ok(Box::new(move || update::apply::install(staged)))
    }

    fn restart(&self, program: &Path) -> Result<(), Error> {
        update::apply::restart(program)
    }
}

/// Where updates stand.
pub struct Updates {
    pub ops: Arc<dyn UpdateOps>,
    pub state: State,
    /// The one that runs from the next start.
    pub installed: Option<Installed>,
    /// The release the user said "Not now" to (stored).
    pub dismissed: Option<Version>,
    /// How this calzero is installed, once known.
    pub install: Option<Install>,
    /// When to look next.
    pace: Pace,
    /// A look on its way, beside whatever the last one found.
    pub looking: Option<Look>,
    /// An install on its way; dropped, it stops.
    work: Option<Task<()>>,
    /// The user restarts into the installed one: nothing is replaced now.
    restarting: Option<Task<()>>,
    /// The daily looks.
    looks: Option<Task<()>>,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            ops: Arc::new(Real),
            state: State::default(),
            installed: None,
            dismissed: None,
            install: None,
            pace: Pace::default(),
            looking: None,
            work: None,
            restarting: None,
            looks: None,
        }
    }
}

/// A look for a newer release.
pub struct Look {
    /// The user asked: it says what it found, or that there is nothing new.
    by_hand: bool,
    /// Dropped, it stops.
    _task: Task<()>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle,
    Available(Available),
    Installing {
        version: Version,
        /// The user asked for it, and sees it; else it goes on unseen.
        asked: bool,
        /// Downloaded and checked: it is being put in place.
        replacing: bool,
    },
    /// Installing failed; offered again.
    Failed {
        available: Available,
        why: String,
    },
}

/// An update in place, while the calzero before it still runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub next: InPlace,
    /// "Not now" to the restart: the bar went, the next start runs it anyway.
    pub put_away: bool,
}

/// What there is to do about updates: the bar says it, `Ctrl+Shift+U` does
/// it, `Alt+U` puts it off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// To get this release; `why`: getting it failed before.
    Get {
        available: Available,
        why: Option<String>,
    },
    /// To wait until it is installed.
    Wait(Version),
    /// To restart into the one installed.
    Restart(InPlace),
    /// To look for one.
    Look,
}

impl Updates {
    /// The step to take, and whether the bar shows it. What the user put off
    /// stays off the bar; the key still gets it when nothing else is on.
    pub fn step(&self) -> (Step, bool) {
        let offer = match &self.state {
            State::Installing {
                version,
                asked: true,
                ..
            } => return (Step::Wait(*version), true),
            State::Available(available) => Some((available, None)),
            State::Failed { available, why } => Some((available, Some(why.clone()))),
            State::Installing { .. } | State::Idle => None,
        };
        let offer = offer.map(|(available, why)| {
            let step = Step::Get {
                available: available.clone(),
                why,
            };
            (step, self.dismissed != Some(available.release.version))
        });
        let restart = self
            .installed
            .as_ref()
            .map(|i| (Step::Restart(i.next.clone()), !i.put_away));
        let unseen = match &self.state {
            State::Installing { version, .. } => Some((Step::Wait(*version), false)),
            _ => None,
        };
        let on_the_bar = [&offer, &restart]
            .into_iter()
            .flatten()
            .find(|(_, shown)| *shown);
        match on_the_bar {
            Some(step) => step.clone(),
            None => unseen.or(restart).or(offer).unwrap_or((Step::Look, false)),
        }
    }

    /// Whether quitting now would break an update: cut off while its files
    /// are replaced, it could leave some of each. One still being downloaded
    /// is only lost, which matters to a user who asked for it.
    pub fn holds_quit(&self) -> bool {
        matches!(
            self.state,
            State::Installing { asked, replacing, .. } if asked || replacing
        )
    }
}

impl CalendarView {
    /// The daily look, from now on (an official build only).
    pub(super) fn start_update_looks(&mut self, cx: &mut Context<Self>) {
        let ops = self.updates.ops.clone();
        if !ops.enabled() {
            return;
        }
        self.updates.looks = Some(cx.spawn(async move |this, cx| {
            let detecting = ops.clone();
            let install = cx
                .background_executor()
                .spawn(async move { detecting.detect() })
                .await;
            let known = install.clone();
            if this
                .update(cx, |v, _| v.updates.install = Some(known))
                .is_err()
            {
                return;
            }
            cx.background_executor().timer(FIRST_LOOK).await;
            cx.background_executor()
                .spawn(async move { ops.tidy(&install) })
                .await;
            loop {
                let going_on = this.update(cx, |v, cx| {
                    if v.updates.pace.due(Timestamp::now()) {
                        v.look_for_update(false, cx);
                    }
                });
                if going_on.is_err() {
                    return;
                }
                cx.background_executor().timer(TICK).await;
            }
        }));
    }

    /// Asks GitHub for the newest calzero, and installs it where calzero
    /// does that by itself; `by_hand` says what it found even when there is
    /// nothing new, and looks with the setting off.
    pub(super) fn look_for_update(&mut self, by_hand: bool, cx: &mut Context<Self>) {
        let ops = self.updates.ops.clone();
        if !ops.enabled() {
            if by_hand {
                self.status.notice =
                    Some("This calzero is built from source: it updates with its checkout".into());
                cx.notify();
            }
            return;
        }
        if (!by_hand && !self.prefs.update_check)
            || matches!(self.updates.state, State::Installing { .. })
        {
            return;
        }
        if let Some(look) = &mut self.updates.looking {
            // The one on its way answers.
            look.by_hand |= by_hand;
            return;
        }
        let Some(library) = self.library.clone() else {
            return;
        };
        let installed = self.updates.installed.as_ref();
        let have = installed.map(|i| i.next.version).max(Version::this());
        let begun = Timestamp::now();
        let task = cx.spawn(async move |this, cx| {
            let (dismissed, found) = cx
                .background_executor()
                .spawn(async move {
                    let dismissed = library.update_dismissed().ok().flatten();
                    (dismissed, ops.check(have))
                })
                .await;
            let _ = this.update(cx, |v, cx| v.looked(begun, dismissed, found, cx));
        });
        self.updates.looking = Some(Look {
            by_hand,
            _task: task,
        });
        cx.notify();
    }

    /// What the look begun at `begun` found; `dismissed` as stored.
    fn looked(
        &mut self,
        begun: Timestamp,
        dismissed: Option<Version>,
        found: Result<Option<Available>, Error>,
        cx: &mut Context<Self>,
    ) {
        let by_hand = self.updates.looking.take().is_some_and(|l| l.by_hand);
        if found.is_ok() {
            self.updates.pace.answered(begun);
        }
        match found {
            Ok(Some(available)) => {
                // Asked for: shown even if once dismissed.
                self.updates.dismissed = dismissed.filter(|_| !by_hand);
                let version = available.release.version;
                let failed = match &self.updates.state {
                    State::Failed { available: a, why } if a.release.version == version => {
                        Some(why.clone())
                    }
                    _ => None,
                };
                if let (Some(why), false) = (failed, by_hand) {
                    // The whole download again would end the same way: until
                    // the user says so, or another release is out.
                    self.updates.state = State::Failed { available, why };
                } else {
                    self.updates.state = State::Available(available.clone());
                    if self.prefs.update_install
                        && available.how() == How::Restart
                        && self.updates.dismissed != Some(version)
                    {
                        self.install_update(available, by_hand, cx);
                    }
                }
            }
            Ok(None) => {
                self.updates.state = State::Idle;
                self.updates.pace.settled();
                if by_hand {
                    self.status.notice = Some(match &self.updates.installed {
                        Some(i) => {
                            format!("calzero {} is installed and the newest", i.next.version)
                        }
                        None => {
                            format!("calzero {} is the newest", calzero::version::THIS.version)
                        }
                    });
                }
            }
            // What was offered still is.
            Err(why) if by_hand => {
                self.status.notice = Some(format!("Could not look for updates: {why}"));
            }
            Err(_) => {}
        }
        cx.notify();
    }

    /// `Ctrl+Shift+U`: what the bar offers; without one, gets the release
    /// put off, shows the install that goes on unseen, or looks for one.
    pub(super) fn update_calzero(&mut self, cx: &mut Context<Self>) {
        let available = match self.updates.step().0 {
            Step::Get { available, .. } => available,
            Step::Restart(next) => return self.restart_updated(next.start, cx),
            Step::Look => return self.look_for_update(true, cx),
            Step::Wait(_) => {
                if let State::Installing { asked, .. } = &mut self.updates.state {
                    *asked = true;
                    self.quit_held = false;
                }
                cx.notify();
                return;
            }
        };
        self.updates.dismissed = None;
        match available.how() {
            How::Restart => self.install_update(available, true, cx),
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
    /// chooses. Nothing this calzero holds is touched meanwhile. `asked`:
    /// by the user, who sees it going on.
    fn install_update(&mut self, available: Available, asked: bool, cx: &mut Context<Self>) {
        self.updates.looking = None;
        self.updates.state = State::Installing {
            version: available.release.version,
            asked,
            replacing: false,
        };
        self.quit_held = false;
        let ops = self.updates.ops.clone();
        self.updates.work = Some(cx.spawn(async move |this, cx| {
            let attempt = available.clone();
            let staged = cx
                .background_executor()
                .spawn(async move { ops.stage(&attempt) })
                .await;
            let done = match staged {
                Ok(put_in_place) => {
                    let replace = this.update(cx, |v, cx| {
                        cx.notify();
                        v.may_replace_calzero(&available)
                    });
                    let replace = replace.unwrap_or(false);
                    let done = cx
                        .background_executor()
                        // Given up, its files go: off the UI thread too.
                        .spawn(async move { replace.then(put_in_place) })
                        .await;
                    match done {
                        Some(done) => done,
                        None => return,
                    }
                }
                Err(why) => Err(why),
            };
            let _ = this.update(cx, |v, cx| v.update_done(available, done, cx));
        }));
        cx.notify();
    }

    /// The update is ready to be put in place, and quitting waits from here
    /// on. Not when calzero is about to restart, nor when it came by itself
    /// and the user has turned that off since.
    pub(super) fn may_replace_calzero(&mut self, available: &Available) -> bool {
        let wanted = self.prefs.update_check && self.prefs.update_install;
        match &mut self.updates.state {
            State::Installing {
                asked, replacing, ..
            } if (*asked || wanted) && self.updates.restarting.is_none() => {
                *replacing = true;
                self.quit_held = false;
                true
            }
            _ => {
                self.updates.state = State::Available(available.clone());
                false
            }
        }
    }

    fn update_done(
        &mut self,
        available: Available,
        done: Result<InPlace, Error>,
        cx: &mut Context<Self>,
    ) {
        let asked = matches!(self.updates.state, State::Installing { asked: true, .. });
        self.updates.work = None;
        self.updates.state = match done {
            Ok(next) => {
                self.updates.pace.settled();
                self.updates.installed = Some(Installed {
                    next,
                    put_away: false,
                });
                State::Idle
            }
            // Nobody waits for it: offered, and tried again later.
            Err(Error::Network(_) | Error::Busy) if !asked => {
                self.updates.pace.download_broke();
                State::Available(available)
            }
            Err(why) => State::Failed {
                available,
                why: why.to_string(),
            },
        };
        cx.notify();
    }

    /// "Install updates" was turned on or off: one that is only offered
    /// installs itself now, unless the user put it off.
    pub(super) fn update_settings_changed(&mut self, cx: &mut Context<Self>) {
        if self.prefs.update_check
            && self.prefs.update_install
            && let (Step::Get { available, .. }, true) = self.updates.step()
            && available.how() == How::Restart
        {
            self.install_update(available, false, cx);
        }
        cx.notify();
    }

    /// The settings' "Install updates" where calzero does not do it.
    pub(super) fn updates_elsewhere(&self) -> Option<&'static str> {
        match self.updates.install.as_ref()? {
            Install::Package(_) => Some("By your system's package manager"),
            Install::Other => Some("By you: calzero may not write where it is"),
            Install::MacApp { .. } | Install::Tarball { .. } => None,
        }
    }

    /// Restarts into the calzero installed: what `Ctrl+Q` waits for waits
    /// here too; the new one starts once this one has quit.
    fn restart_updated(&mut self, program: PathBuf, cx: &mut Context<Self>) {
        if let Some(waits) = self.quit_waits() {
            self.status.notice = Some(format!("{waits}; restart when it is done"));
            cx.notify();
            return;
        }
        let ops = self.updates.ops.clone();
        self.updates.restarting = Some(cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { ops.restart(&program) })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.updates.restarting = None;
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

    /// `Alt+U`: puts off what the bar offers; a newer release is offered
    /// again.
    pub(super) fn dismiss_update(&mut self, cx: &mut Context<Self>) {
        match self.updates.step() {
            (Step::Get { available, .. }, true) => {
                let version = available.release.version;
                self.updates.dismissed = Some(version);
                if let Some(library) = self.library.clone() {
                    cx.background_executor()
                        .spawn(async move {
                            let _ = library.save_update_dismissed(version);
                        })
                        .detach();
                }
            }
            (Step::Restart(_), true) => {
                if let Some(installed) = &mut self.updates.installed {
                    // Only the bar goes: the next start runs it anyway.
                    installed.put_away = true;
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// One line for About: where updates stand.
    pub(super) fn update_line(&self) -> String {
        if !self.updates.ops.enabled() {
            return "Built from source: it updates with its checkout".into();
        }
        match self.updates.step().0 {
            Step::Wait(version) => format!("Installing calzero {version}…"),
            Step::Get { available, .. } => {
                format!(
                    "calzero {} is out · Ctrl+Shift+U",
                    available.release.version
                )
            }
            Step::Restart(next) => format!(
                "calzero {} is installed · Ctrl+Shift+U restarts into it",
                next.version
            ),
            Step::Look if self.updates.looking.is_some() => "Looking for a newer calzero…".into(),
            Step::Look if self.prefs.update_check => {
                "Looked for daily · Ctrl+Shift+U looks now".into()
            }
            Step::Look => "Not looked for (Settings) · Ctrl+Shift+U looks now".into(),
        }
    }
}

/// The bar under the toolbar: a newer calzero, being installed as the user
/// asked, why installing it failed, or that the next start runs it.
pub fn bar(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<Div> {
    let p = palette();
    let (step, true) = view.updates.step() else {
        return None;
    };
    let (text, action) = match step {
        Step::Wait(version) => (
            format!("Installing calzero {version}; you can go on working…"),
            None,
        ),
        Step::Get {
            available,
            why: Some(why),
        } => (
            format!(
                "calzero {} could not be installed: {why}",
                available.release.version
            ),
            Some("Try again"),
        ),
        Step::Get { available, .. } => {
            let version = available.release.version;
            match available.how() {
                How::Restart => (format!("calzero {version} is out."), Some("Install")),
                How::Command(command) => (
                    format!("calzero {version} is out: {command}"),
                    Some("Copy the command"),
                ),
                How::Help(_) => (format!("calzero {version} is out."), Some("How to update…")),
            }
        }
        Step::Restart(next) => (
            format!(
                "calzero {} is installed; it runs from the next start.",
                next.version
            ),
            Some("Restart now"),
        ),
        Step::Look => return None,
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
