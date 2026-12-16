//! Out of office (`Shift+O`, the command menu, Settings): the days away
//! and the meetings they collide with, over the views
//! (`calzero::view::away`).
//!
//! The days start from the selected event's (an all-day "vacation" says
//! them already), else from today. `Enter` asks once more, saying what
//! happens; only then Google gets the out of office. The meetings left
//! ticked are declined with the message once Google has it, so that
//! nothing is declined for an out of office that was refused. Nobody is
//! e-mailed by calzero; Google tells the organisers of the invitations it
//! declines itself in its own way, which the question says.

use calzero::google::write::SendUpdates;
use calzero::store::CalendarKey;
use calzero::view::art;
use calzero::view::away::{self, Days, Meets};
use calzero::view::create::DraftTime;
use calzero::view::dates::DateFormat;
use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::daypick::{self, DayField};
use super::style::{self, palette};
use super::widgets;

/// The key context of the dialog.
pub const AWAY_CONTEXT: &str = "Away";
/// The most meetings drawn around the chosen one.
const ROWS: usize = 8;

/// The open dialog.
pub struct AwayDialog {
    /// The account's primary calendar it goes to.
    calendar: CalendarKey,
    /// From, to, title, message.
    fields: [Entity<InputState>; 4],
    /// Google declines the invitations that arrive for those days.
    pub decline_new: bool,
    /// The invitations there are declined unless kept, else kept unless
    /// ticked.
    decline_there: bool,
    pub found: Found,
    /// The meetings that stay as they are, as the user said.
    kept: Vec<EventKey>,
    /// Those that would stay (free, all day), declined as the user said.
    chosen: Vec<EventKey>,
    /// Which meetings would stay unless chosen.
    notices: Vec<EventKey>,
    at: usize,
    focus: FocusHandle,
    back: FocusHandle,
    /// The reading of the meetings under way, and for what.
    reading: Option<(For, Task<()>)>,
    _subscriptions: Vec<Subscription>,
}

/// What was read for the days typed.
#[derive(Default)]
pub struct Found {
    /// What it was read for.
    of: Option<For>,
    pub meetings: Vec<Occurrence>,
    /// An out of office already on those days.
    pub already: Vec<Occurrence>,
    /// A series could not be read.
    incomplete: bool,
}

/// The calendar, the days and the zone their midnights are in.
#[derive(Clone, PartialEq)]
struct For {
    calendar: CalendarKey,
    days: Days,
    zone: jiff::tz::TimeZone,
}

/// What was filled in, to bring back when Google did not take it.
#[derive(Clone)]
pub struct Filled {
    calendar: CalendarKey,
    texts: [String; 4],
    /// What its days are written in.
    dates: DateFormat,
    decline_new: bool,
    decline_there: bool,
    kept: Vec<EventKey>,
    chosen: Vec<EventKey>,
}

/// An out of office suggested for an event named as time off.
pub struct Offer {
    /// The event: renamed or gone, the offer goes with it.
    key: EventKey,
    /// Its time when last seen; loads keep it current.
    days: Days,
    /// How many invitations it would meet, and on which days.
    meets: (usize, Days),
}

impl AwayDialog {
    /// The field of the first day, or the last.
    pub fn day_input(&self, last: bool) -> Entity<InputState> {
        self.fields[usize::from(last)].clone()
    }
}

impl super::motion::Leave for AwayDialog {
    fn leave(&mut self) {
        self.reading = None;
        self._subscriptions.clear();
    }
}

/// What the question is about: the out of office, and what it declines.
#[derive(Clone)]
pub struct Plan {
    calendar: CalendarKey,
    /// It is set; else one is there and only meetings are declined.
    pub set: bool,
    body: serde_json::Value,
    time: DraftTime,
    title: String,
    message: String,
    declines: Vec<Occurrence>,
    of: For,
    filled: Filled,
}

impl Plan {
    pub fn shown_title(&self) -> String {
        if !self.set {
            return match self.declines.len() {
                1 => "1 meeting".into(),
                n => format!("{n} meetings"),
            };
        }
        format!("“{}”", self.title)
    }
}

/// The meetings an out of office declines.
pub struct Declines {
    /// The out of office's insert.
    request: u64,
    /// That was sent; else only meetings are declined.
    set: bool,
    meetings: Vec<Occurrence>,
    message: String,
    of: For,
    filled: Filled,
    /// Their declines on the way to Google, with the meetings' titles.
    sent: Vec<(u64, String)>,
    /// Those still being read before they are sent.
    reading: usize,
    /// Those not declined, and why.
    failed: Vec<String>,
    /// Google may have taken one of those after all.
    unsure: bool,
    total: usize,
}

impl AwayDialog {
    fn declines(&self, o: &Occurrence) -> bool {
        let key = EventKey::of(o);
        if self.stays(&key) {
            self.chosen.contains(&key)
        } else {
            !self.kept.contains(&key)
        }
    }

    /// Whether it is kept unless ticked.
    fn stays(&self, key: &EventKey) -> bool {
        !self.decline_there || self.notices.contains(key)
    }

    fn set(&mut self, key: EventKey, decline: bool) {
        self.kept.retain(|k| *k != key);
        self.chosen.retain(|k| *k != key);
        if self.stays(&key) {
            if decline {
                self.chosen.push(key);
            }
        } else if !decline {
            self.kept.push(key);
        }
    }
}

impl CalendarView {
    /// The calendars an out of office can be on: the accounts' own.
    fn away_calendars(&self) -> Vec<CalendarKey> {
        self.snapshot
            .rows
            .iter()
            .filter(|r| r.is_primary && r.can_write)
            .map(|r| r.key)
            .collect()
    }

    pub(super) fn open_away(&mut self, offered: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.away.is_some() && self.ask.is_none() {
            return;
        }
        if self.form_or_question_open(cx) {
            return;
        }
        let own = self.away_calendars();
        let selected = self.selection.last().and_then(|k| self.shown(k));
        // Another time off that is selected is the one meant.
        let other = !offered
            && selected.as_ref().is_some_and(|o| {
                art::is_time_off(o.summary.as_deref().unwrap_or_default())
                    && self.away_offer.as_ref().is_some_and(|f| !f.key.is(o))
            });
        self.away_offering = None;
        let offer = if other {
            None
        } else {
            self.away_offer
                .take()
                .and_then(|f| Some((f.key.cal, self.offered(&f)?)))
        };
        self.status.write_errors.remove("away");
        // The selected event's account, else the default calendar's.
        let account = offer
            .as_ref()
            .map(|(cal, _)| *cal)
            .or_else(|| selected.as_ref().map(|o| o.cal))
            .or_else(|| self.default_calendar())
            .and_then(|c| self.row(c))
            .map(|r| r.account.clone());
        let calendar = own
            .iter()
            .copied()
            .find(|c| self.row(*c).map(|r| &r.account) == account.as_ref())
            .or_else(|| own.first().copied());
        let Some(calendar) = calendar else {
            self.status.write_errors.insert(
                "event",
                "no account here can be out of office: sign one in (A)".into(),
            );
            cx.notify();
            return;
        };
        let time_off_days = selected
            .as_ref()
            .filter(|o| art::is_time_off(o.summary.as_deref().unwrap_or_default()))
            .map(|o| Days::exactly(&o.time, &self.zone));
        let days = match &offer {
            Some((_, days)) => Some(*days),
            None if time_off_days.is_some() => time_off_days,
            None => selected.map(|o| Days::of(&o, &self.zone)),
        }
        .filter(|d| d.last >= self.today)
        .unwrap_or(Days::whole(self.today, self.today));
        let [first, last] = days.typed(self.prefs.dates);
        let texts = self.away_texts.clone();
        // What was not created comes back, but not over other days asked for.
        let asked = offer.is_some() || time_off_days.is_some();
        let same = |f: &Filled| {
            Days::parse(&f.texts[0], &f.texts[1], self.today, f.dates)
                .is_ok_and(|d| d.first <= days.last && days.first <= d.last)
        };
        let unsent = if !asked || self.away_unsent.as_ref().is_some_and(same) {
            self.away_unsent.take()
        } else {
            None
        };
        let filled = unsent
            .filter(|f| own.contains(&f.calendar))
            .unwrap_or_else(|| Filled {
                calendar,
                texts: [first, last, texts.title, texts.message],
                dates: self.prefs.dates,
                decline_new: self.prefs.away_new,
                decline_there: self.prefs.away_existing,
                kept: Vec::new(),
                chosen: Vec::new(),
            });
        let [mut from, mut to, title, message] = filled.texts.clone();
        // Written before the date format changed: never read in the new one
        // as it is (`5/11` would be another day).
        if filled.dates != self.prefs.dates {
            [from, to] = away::rewritten([&from, &to], self.today, filled.dates, self.prefs.dates);
        }
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.current_focus(window));
        let mut field = |text: String, hint: &'static str| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(text)
                    .placeholder(hint)
            })
        };
        let fields = [
            field(from, "tomorrow · fri · 26.11. · fri 13:00"),
            field(to, "The same day"),
            field(title, away::TITLE),
            field(message, "No message"),
        ];
        let subscriptions = [DayField::AwayFirst, DayField::AwayLast]
            .into_iter()
            .zip(&fields)
            .map(|(of, f)| {
                cx.subscribe_in(f, window, move |v, _, e: &InputEvent, window, cx| match e {
                    InputEvent::Change => {
                        v.read_away(false, cx);
                        v.day_typed(of, cx);
                    }
                    InputEvent::Blur => v.day_left(of, window),
                    _ => {}
                })
            })
            .collect();
        fields[0].update(cx, |s, cx| s.focus(window, cx));
        self.away = Some(AwayDialog {
            calendar: filled.calendar,
            fields,
            decline_new: filled.decline_new,
            decline_there: filled.decline_there,
            found: Found::default(),
            kept: filled.kept,
            chosen: filled.chosen,
            notices: Vec::new(),
            at: 0,
            focus: cx.focus_handle(),
            back,
            reading: None,
            _subscriptions: subscriptions,
        });
        self.read_away(false, cx);
        cx.notify();
    }

    /// An event on `calendar` was named: when that says time off, its out
    /// of office is offered under the toolbar, unless one is there already.
    /// Nothing is sent; `Shift+O` opens the dialog for it.
    pub(super) fn offer_away(
        &mut self,
        key: EventKey,
        title: &str,
        time: &calzero::event::EventTime,
        cx: &mut Context<Self>,
    ) {
        if !self.prefs.away_offer || !art::is_time_off(title) {
            return;
        }
        let days = Days::exactly(time, &self.zone);
        let account = self.row(key.cal).map(|r| r.account.clone());
        let own = self
            .away_calendars()
            .into_iter()
            .find(|c| self.row(*c).map(|r| &r.account) == account.as_ref());
        let (Some(own), Some(library)) = (own, self.library.clone()) else {
            return;
        };
        if days.last < self.today {
            return;
        }
        self.away_offer = None;
        let (zone, now) = (self.zone.clone(), self.now);
        // Replaced by another name, answered or dismissed: dropped.
        self.away_offering = Some(cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { library.away_meets(own, days, &zone, now) })
                .await;
            let _ = this.update(cx, |v, cx| {
                let list = read.map(|r| r.list).unwrap_or_default();
                if list.iter().any(|(_, m)| *m == Meets::Away) {
                    return;
                }
                let meets = list.iter().filter(|(_, m)| *m == Meets::Invitation);
                v.away_offer = Some(Offer {
                    key,
                    days,
                    meets: (meets.count(), days),
                });
                cx.notify();
            });
        }));
    }

    /// Whether `key` is deleted, the delete waiting or on its way.
    fn away_held(&self, key: &EventKey) -> bool {
        let waits = self.deleting.iter().flat_map(|d| &d.writes);
        waits.into_iter().any(|w| w.key == *key)
            || self
                .changes
                .iter()
                .any(|c| c.key == *key && c.to == super::edit::Shown::Removed)
    }

    /// The out of offices set and not being removed.
    pub(super) fn aways(&self) -> impl Iterator<Item = &Occurrence> {
        self.away_ahead.iter().filter(|o| {
            !away::is_over(o, self.now, &self.zone) && !self.away_held(&EventKey::of(o))
        })
    }

    /// The one of `account` on now, or the next.
    pub(super) fn away_of(&self, account: &str) -> Option<&Occurrence> {
        self.aways()
            .find(|o| self.row(o.cal).is_some_and(|r| r.account == account))
    }

    /// `Alt+Shift+O`: the selected out of office, the one over the selected
    /// event's days, or its account's (else the default calendar's) is
    /// turned off; never another account's.
    pub(super) fn away_off(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form_or_question_open(cx) {
            return;
        }
        let selected = self.selection.last().and_then(|k| self.shown(k));
        let account = selected
            .as_ref()
            .map(|o| o.cal)
            .or_else(|| self.default_calendar())
            .and_then(|c| self.row(c))
            .map(|r| r.account.clone());
        let set = selected
            .as_ref()
            .and_then(|o| {
                self.aways()
                    .find(|a| a.id == o.id)
                    .or_else(|| self.away_over(o))
            })
            .or_else(|| self.away_of(account.as_deref()?))
            .cloned();
        match set {
            Some(o) => {
                self.remove_away(o, window, cx);
            }
            None => {
                self.status.notice = Some(match account {
                    Some(a) => format!("No out of office is set on {a}"),
                    None => "No out of office is set".into(),
                });
                cx.notify();
            }
        }
    }

    /// Whether `o` is one of them (on any calendar it shows on).
    pub(super) fn is_away(&self, o: &Occurrence) -> bool {
        self.away_ahead.iter().any(|a| a.id == o.id)
    }

    /// The out of office set over the days of `o`, on its account.
    pub(super) fn away_over(&self, o: &Occurrence) -> Option<&Occurrence> {
        let account = |c: CalendarKey| self.row(c).map(|r| r.account.as_str());
        let days = Days::of(o, &self.zone);
        self.aways().find(|a| {
            let d = Days::of(a, &self.zone);
            account(a.cal) == account(o.cal) && d.first <= days.last && days.first <= d.last
        })
    }

    /// The dialog's out of offices already there, without those going.
    fn away_already(&self) -> Vec<Occurrence> {
        let all = self.away.iter().flat_map(|d| &d.found.already);
        all.filter(|o| !self.away_held(&EventKey::of(o)))
            .cloned()
            .collect()
    }

    /// Whether one of those takes all of the days typed: only meetings are
    /// declined then, no other is set.
    fn away_covered(&self, cx: &App) -> bool {
        let Some(Some((from, to))) = self.away_for(cx).map(|f| f.days.span(&f.zone)) else {
            return false;
        };
        self.away_already().iter().any(|o| {
            matches!(&o.time, calzero::event::EventTime::Timed { start, end, .. }
                if *start <= from.timestamp() && to.timestamp() <= *end)
        })
    }

    /// `Alt+R`, or a press on Turn off: the out of office already on those
    /// days (`i`th) is deleted as any event (`Ctrl+Z` undoes).
    pub(super) fn away_remove(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = self.away_already().into_iter().nth(i) else {
            return;
        };
        // One of a series is asked about, over no dialog; else it stays, for
        // another to be set instead.
        if o.master_id.is_some() || o.unexpanded_series {
            self.close_away(window, cx);
        }
        self.remove_away(o, window, cx);
    }

    /// Deletes the out of office `o`; what it declined stays declined.
    /// Whether it goes (not refused, not asked about first).
    pub(super) fn remove_away(
        &mut self,
        o: Occurrence,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        const HELD: std::time::Duration = std::time::Duration::from_millis(700);
        let now = std::time::Instant::now();
        let held = self.away_off_at.replace(now);
        if held.is_some_and(|at| now.duration_since(at) < HELD) {
            return false;
        }
        let account = self.row(o.cal).map(|r| r.account.clone());
        let key = EventKey::of(&o);
        if self.away_held(&key) {
            self.status.notice = Some("It is being removed already · Ctrl+Z undoes".into());
            cx.notify();
            return false;
        }
        // One of a series has no version of its own: only where it is seen.
        if o.etag.is_none() && self.shown(&key).is_none() {
            self.status.notice = Some("Go to its day to remove one of a series".into());
            cx.notify();
            return false;
        }
        let label = Days::exactly(&o.time, &self.zone).label(self.prefs.clock, self.prefs.dates);
        let writable = |cal: CalendarKey| self.row(cal).is_some_and(|r| r.can_write);
        match calzero::view::edit::target(&o, writable) {
            Ok(t) => {
                let plan = vec![(EventKey::of(&o), o, t)];
                if plan[0].2.needs_asking() {
                    self.ask_delete(plan, window, cx);
                    return false;
                }
                self.delete_later(plan, SendUpdates::None, cx);
                self.status.notice = Some(format!(
                    "Out of office is off ({label}, {}), meetings it declined stay declined · Ctrl+Z undoes",
                    account.unwrap_or_default()
                ));
                cx.notify();
                return true;
            }
            Err(why) => {
                self.status.write_errors.insert(
                    "event",
                    format!("the out of office cannot be removed: {}", why.message()),
                );
            }
        }
        cx.notify();
        false
    }

    /// Whether `o` is time off of the user's own that is not over: its card
    /// and menu offer the out of office.
    pub(super) fn time_off(&self, o: &Occurrence) -> bool {
        o.edit.guests == 0
            && !self.is_away(o)
            && art::is_time_off(o.summary.as_deref().unwrap_or_default())
            && Days::of(o, &self.zone).last >= self.today
            && self.row(o.cal).is_some_and(|r| r.can_write)
            && !self.away_calendars().is_empty()
    }

    /// The days an offer is for, while its event is there and named as time
    /// off; one on days that are not loaded is taken as last seen.
    fn offered(&self, f: &Offer) -> Option<Days> {
        self.row(f.key.cal)?;
        if let Some(o) = self.shown(&f.key) {
            return art::is_time_off(o.summary.as_deref().unwrap_or_default())
                .then(|| Days::exactly(&o.time, &self.zone));
        }
        let loaded = f.days.first < self.period.next().end_day()
            && f.days.last >= self.period.prev().first_day();
        (!loaded).then_some(f.days)
    }

    /// The events were read again: the offer's is seen again.
    pub(super) fn refresh_away_offer(&mut self) {
        // One whose event waits out a delete may come back.
        if self
            .away_offer
            .as_ref()
            .is_some_and(|f| self.away_held(&f.key))
        {
            return;
        }
        if let Some(mut f) = self.away_offer.take()
            && let Some(days) = self.offered(&f)
        {
            f.days = days;
            self.away_offer = Some(f);
        }
    }

    /// `Alt+H`: no out of office for that event.
    pub(super) fn dismiss_away_offer(&mut self, cx: &mut Context<Self>) {
        self.away_offering = None;
        if self.away_offer.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn close_away(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = self.away.take() {
            window.focus(&d.back, cx);
            self.depart(|g| &mut g.away, d, cx);
            cx.notify();
        }
    }

    fn away_days(&self, cx: &App) -> Option<Result<Days, &'static str>> {
        let d = self.away.as_ref()?;
        let text = |i: usize| d.fields[i].read(cx).value().to_string();
        Some(Days::parse(
            &text(0),
            &text(1),
            self.today,
            self.prefs.dates,
        ))
    }

    /// What the dialog's fields say.
    #[cfg(test)]
    pub(super) fn away_texts_typed(&self, cx: &App) -> Vec<String> {
        let fields = self.away.iter().flat_map(|d| &d.fields);
        fields.map(|f| f.read(cx).value().to_string()).collect()
    }

    /// What the list has to be read for; `None` when the days are none.
    fn away_for(&self, cx: &App) -> Option<For> {
        Some(For {
            calendar: self.away.as_ref()?.calendar,
            days: self.away_days(cx)?.ok()?,
            zone: self.zone.clone(),
        })
    }

    /// The calendar wrote a day: the meetings of those days are read.
    pub(super) fn read_away_days(&mut self, cx: &mut Context<Self>) {
        self.read_away(false, cx);
    }

    /// The store changed: the open dialog's list is read again.
    pub(super) fn read_away_again(&mut self, cx: &mut Context<Self>) {
        if self.away.is_some() {
            self.read_away(true, cx);
        }
    }

    /// Reads the meetings of the days typed, off the UI thread; what was
    /// read for other days is gone at once. `again`: for the same ones too.
    fn read_away(&mut self, again: bool, cx: &mut Context<Self>) {
        cx.notify();
        let of = self.away_for(cx);
        let (Some(library), now) = (self.library.clone(), self.now) else {
            return;
        };
        let Some(d) = &mut self.away else {
            return;
        };
        let Some(of) = of else {
            d.found = Found::default();
            d.reading = None;
            return;
        };
        let same = d.found.of.as_ref() == Some(&of);
        if !again && (same || d.reading.as_ref().is_some_and(|(r, _)| *r == of)) {
            return;
        }
        if !same {
            d.found = Found::default();
            d.at = 0;
        }
        let wanted = of.clone();
        let task = cx.spawn(async move |this, cx| {
            let read = {
                let of = of.clone();
                cx.background_executor()
                    .spawn(async move { library.away_meets(of.calendar, of.days, &of.zone, now) })
                    .await
            };
            let _ = this.update(cx, |v, cx| {
                let Some(d) = &mut v.away else {
                    return;
                };
                d.reading = None;
                match read {
                    Ok(read) => {
                        let mut found = Found {
                            of: Some(of),
                            incomplete: read.incomplete,
                            ..Found::default()
                        };
                        d.notices.clear();
                        for (o, what) in read.list {
                            match what {
                                Meets::Away => {
                                    found.already.push(o);
                                    continue;
                                }
                                Meets::Notice => d.notices.push(EventKey::of(&o)),
                                Meets::Invitation => {}
                                Meets::Nothing => continue,
                            }
                            found.meetings.push(o);
                        }
                        d.at = d.at.min(found.meetings.len().saturating_sub(1));
                        d.found = found;
                    }
                    Err(e) => {
                        v.status
                            .write_errors
                            .insert("event", format!("the meetings could not be read: {e}"));
                    }
                }
                cx.notify();
            });
        });
        d.reading = Some((wanted, task));
    }

    /// `Alt+C`: the next account.
    pub(super) fn away_account(&mut self, cx: &mut Context<Self>) {
        let own = self.away_calendars();
        if let Some(d) = &mut self.away
            && !own.is_empty()
        {
            let at = own.iter().position(|c| *c == d.calendar).unwrap_or(0);
            d.calendar = own[(at + 1) % own.len()];
            self.read_away(false, cx);
        }
    }

    /// `Alt+N`: Google declines new invitations, or does not.
    pub(super) fn away_new(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.away {
            d.decline_new = !d.decline_new;
            cx.notify();
        }
    }

    pub(super) fn away_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.away {
            let n = d.found.meetings.len() as isize;
            if n > 0 {
                d.at = (d.at as isize + by).rem_euclid(n) as usize;
                cx.notify();
            }
        }
    }

    /// `Alt+X`, or a press on meeting `i`: declined, or kept.
    pub(super) fn away_toggle(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        let Some(d) = &mut self.away else {
            return;
        };
        let i = i.unwrap_or(d.at);
        let Some(o) = d.found.meetings.get(i) else {
            return;
        };
        let (key, declined) = (EventKey::of(o), d.declines(o));
        d.at = i;
        d.set(key, !declined);
        cx.notify();
    }

    /// `Alt+A`: all of them declined, or (when they are) all kept.
    pub(super) fn away_toggle_all(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.away {
            let all = d.found.meetings.iter().all(|o| d.declines(o));
            let keys: Vec<EventKey> = d.found.meetings.iter().map(EventKey::of).collect();
            for key in keys {
                d.set(key, !all);
            }
            cx.notify();
        }
    }

    /// `Tab`: the next field; it never leaves the dialog.
    pub(super) fn away_tab(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &self.away else {
            return;
        };
        let n = d.fields.len() as isize;
        let at = d
            .fields
            .iter()
            .position(|f| f.focus_handle(cx).is_focused(window))
            .map_or(0, |i| (i as isize + by).rem_euclid(n) as usize);
        d.fields[at].clone().update(cx, |s, cx| s.focus(window, cx));
    }

    /// `Enter`: asks, saying what happens.
    pub(super) fn away_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let days = match self.away_days(cx) {
            Some(Ok(days)) => days,
            Some(Err(why)) => {
                self.status.notice = Some(why.into());
                cx.notify();
                return;
            }
            None => return,
        };
        if !self.status.accounts_ready || self.commands.is_none() {
            self.status.write_errors.insert(
                "event",
                "the accounts are still loading; try again in a moment".into(),
            );
            cx.notify();
            return;
        }
        let Some(of) = self.away_for(cx) else {
            return;
        };
        if self
            .away
            .as_ref()
            .is_some_and(|d| d.found.of.as_ref() != Some(&of))
        {
            self.status.notice = Some("The meetings of those days are still being read".into());
            self.read_away(false, cx);
            return;
        }
        let Some(d) = &self.away else {
            return;
        };
        let Some(account) = self.row(d.calendar).map(|r| r.account.clone()) else {
            self.status.write_errors.insert(
                "event",
                "that account was signed out; nothing was set".into(),
            );
            cx.notify();
            return;
        };
        let text = |i: usize| d.fields[i].read(cx).value().trim().to_owned();
        let (title, message) = (text(2), text(3));
        let Some((body, time)) = away::event(days, &self.zone, &title, &message, d.decline_new)
        else {
            self.status.notice = Some("Nothing is left between that start and end".into());
            cx.notify();
            return;
        };
        let declines: Vec<Occurrence> = d
            .found
            .meetings
            .iter()
            .filter(|o| d.declines(o))
            .cloned()
            .collect();
        let covered = self.away_covered(cx);
        if covered && declines.is_empty() {
            self.status.notice = Some("Out of office is set there and no meeting is ticked".into());
            cx.notify();
            return;
        }
        let mut says = vec![format!(
            "{} · {account}",
            days.label(self.prefs.clock, self.prefs.dates)
        )];
        says.push(match declines.len() {
            0 => "No meeting is declined now.".into(),
            1 => "Declines 1 meeting now.".into(),
            n => format!("Declines {n} meetings now."),
        });
        says.push(if covered {
            "The out of office already there stays as it is.".into()
        } else if d.decline_new {
            "Google declines new invitations to those days, and may e-mail their organisers.".into()
        } else {
            "New invitations are left to answer.".into()
        });
        let plan = Plan {
            calendar: d.calendar,
            title: body["summary"].as_str().unwrap_or_default().to_owned(),
            set: !covered,
            body,
            time,
            message,
            declines,
            of,
            filled: Filled {
                calendar: d.calendar,
                texts: d.fields.each_ref().map(|f| f.read(cx).value().to_string()),
                dates: self.prefs.dates,
                decline_new: d.decline_new,
                decline_there: d.decline_there,
                kept: d.kept.clone(),
                chosen: d.chosen.clone(),
            },
        };
        self.ask_away(plan, says.join("\n"), window, cx);
    }

    /// The question was answered: Google gets the out of office.
    pub(super) fn send_away(&mut self, plan: Plan, window: &mut Window, cx: &mut Context<Self>) {
        let sent = if plan.set {
            self.insert_away(
                plan.calendar,
                plan.body,
                super::create::event_time(&plan.time),
                plan.title,
                cx,
            )
        } else {
            // A number of its own, for the batch.
            self.next_request += 1;
            Some(self.next_request)
        };
        let Some(request) = sent else {
            // The toolbar says why; the dialog stays to try again.
            return;
        };
        self.quit_held = false;
        self.status.write_errors.remove("away");
        self.away_declines.push(Declines {
            request,
            set: plan.set,
            total: plan.declines.len(),
            meetings: plan.declines,
            message: plan.message,
            of: plan.of,
            filled: plan.filled,
            sent: Vec::new(),
            reading: 0,
            failed: Vec::new(),
            unsure: false,
        });
        self.close_away(window, cx);
        if !plan.set {
            self.away_written(request, Ok(()), cx);
        }
    }

    /// Whether the out of office `request` was taken back (`Ctrl+Z`).
    fn away_undone(&self, request: u64) -> bool {
        !self.undo.iter().any(|s| s.requests.contains(&request))
    }

    /// Google answered the out of office `request`: the meetings chosen are
    /// declined now, those still where they were seen; or they stay when
    /// there is none (`Err`: whether it may exist after all; then it is not
    /// put under `Enter` again).
    pub(super) fn away_written(
        &mut self,
        request: u64,
        made: Result<(), bool>,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.away_declines.iter().position(|d| d.request == request) else {
            return;
        };
        if let Err(may_exist) = made {
            let d = self.away_declines.remove(i);
            self.status.notice = Some(if may_exist {
                "No meeting was declined".into()
            } else {
                self.away_unsent = Some(d.filled);
                "No meeting was declined · Shift+O brings it back".into()
            });
            return;
        }
        let d = &mut self.away_declines[i];
        let (of, now) = (d.of.clone(), self.now);
        let Some(library) = self.library.clone().filter(|_| !d.meetings.is_empty()) else {
            self.away_declines.remove(i);
            return;
        };
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { library.away_meets(of.calendar, of.days, &of.zone, now) })
                .await;
            let _ = this.update(cx, |v, cx| v.away_decline(request, read, cx));
        })
        .detach();
    }

    /// Declines the meetings of the out of office `request` that are still
    /// what the user saw.
    fn away_decline(
        &mut self,
        request: u64,
        read: Result<super::data::AwayMeets, super::data::LoadError>,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.away_declines.iter().position(|d| d.request == request) else {
            return;
        };
        if self.away_declines[i].set && self.away_undone(request) {
            self.away_declines.remove(i);
            self.status.notice = Some("Taken back: no meeting was declined".into());
            cx.notify();
            return;
        }
        let d = &mut self.away_declines[i];
        let now: Vec<Occurrence> = match read {
            Ok(read) => read.list.into_iter().map(|(o, _)| o).collect(),
            Err(e) => {
                for seen in std::mem::take(&mut d.meetings) {
                    d.failed
                        .push(format!("{} (not read: {e})", style::title(&seen)));
                }
                Vec::new()
            }
        };
        let note = Some(d.message.clone()).filter(|m| !m.trim().is_empty());
        let mut send = Vec::new();
        for seen in std::mem::take(&mut d.meetings) {
            let key = EventKey::of(&seen);
            match now.iter().find(|o| key.is(o)) {
                Some(o) if o.time == seen.time => send.push(o.clone()),
                Some(_) => d.failed.push(format!("{} (changed)", style::title(&seen))),
                None => d.failed.push(format!(
                    "{} (gone or answered meanwhile)",
                    style::title(&seen)
                )),
            }
        }
        d.reading = send.len();
        for o in send {
            let title = style::title(&o).to_string();
            self.answer_invitation(
                o,
                "declined",
                note.clone(),
                false,
                cx,
                move |v, sent, cx| {
                    let at = v.next_request;
                    if let Some(d) = v.away_declines.iter_mut().find(|d| d.request == request) {
                        d.reading -= 1;
                        if sent {
                            d.sent.push((at, title));
                        } else {
                            d.failed.push(title);
                        }
                    }
                    v.away_settle(cx);
                },
            );
        }
        self.away_settle(cx);
    }

    /// Google answered one of the declines.
    pub(super) fn away_answered(
        &mut self,
        request: u64,
        result: &Result<(), calzero::sync::Error>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut ours = false;
        for d in &mut self.away_declines {
            if let Some(i) = d.sent.iter().position(|(r, _)| *r == request) {
                ours = true;
                let (_, title) = d.sent.remove(i);
                if let Err(e) = result {
                    d.unsure |= e.outcome_unknown();
                    d.failed.push(format!("{title} ({e})"));
                }
            }
        }
        self.away_settle(cx);
        ours
    }

    /// Says what came of the batches that are through.
    fn away_settle(&mut self, cx: &mut Context<Self>) {
        let (done, left) = std::mem::take(&mut self.away_declines)
            .into_iter()
            .partition(|d: &Declines| {
                d.meetings.is_empty() && d.sent.is_empty() && d.reading == 0 && d.total > 0
            });
        self.away_declines = left;
        let done: Vec<Declines> = done;
        for d in done {
            if d.failed.is_empty() {
                let set = if d.set { "Out of office is set, " } else { "" };
                self.status.notice = Some(match d.total {
                    1 => format!("{set}1 meeting declined"),
                    n => format!("{set}{n} meetings declined"),
                });
            } else {
                self.status.write_errors.insert(
                    "away",
                    format!(
                        "{} of {} meetings {} declined: {}",
                        d.failed.len(),
                        d.total,
                        if d.unsure { "may not be" } else { "were not" },
                        d.failed.join(", ")
                    ),
                );
            }
            cx.notify();
        }
    }

    /// The sync stopped: nothing will answer for those on their way.
    pub(super) fn away_orphaned(&mut self, cx: &mut Context<Self>) {
        let left: usize = self
            .away_declines
            .drain(..)
            .map(|d| d.meetings.len() + d.sent.len() + d.reading)
            .sum();
        if left > 0 {
            self.status.write_errors.insert(
                "away",
                format!("the sync stopped: {left} meetings may not be declined"),
            );
            cx.notify();
        }
    }

    /// Whether meetings are still being declined: not the moment to quit.
    pub(super) fn away_waits(&self) -> bool {
        self.away_declines.iter().any(|d| d.total > 0)
    }

    /// The send half of [`CalendarView::send_away`]: an insert nobody is
    /// e-mailed about, that `Ctrl+Z` takes back.
    fn insert_away(
        &mut self,
        calendar: CalendarKey,
        body: serde_json::Value,
        time: calzero::event::EventTime,
        title: String,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        self.insert_undoable(calendar, body, time, title, SendUpdates::None, cx)
            .then_some(self.next_request)
    }
}

/// The offer under the toolbar.
pub fn offer_bar(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<Div> {
    let offer = view.away_offer.as_ref()?;
    let days = view.offered(offer)?;
    let p = palette();
    let meets = match offer.meets.0 {
        _ if offer.meets.1 != days => String::new(),
        0 => String::new(),
        1 => " · 1 meeting then".into(),
        n => format!(" · {n} meetings then"),
    };
    Some(
        div()
            .debug_selector(|| "away-offer".into())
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
            .child(div().flex_1().child(format!(
                "🌴 Set out of office for {}?{meets}",
                days.label(view.prefs.clock, view.prefs.dates)
            )))
            .child(widgets::button(
                "away-yes",
                "Set it…",
                "Shift+O",
                &p,
                cx,
                |v, w, cx| v.open_away(true, w, cx),
            ))
            .child(widgets::button(
                "away-no",
                "Not now",
                "Alt+H",
                &p,
                cx,
                |v, _, cx| v.dismiss_away_offer(cx),
            )),
    )
}

/// The open dialog, over the views.
pub fn render(
    view: &CalendarView,
    window: &Window,
    cx: &mut Context<CalendarView>,
) -> Option<AnyElement> {
    let d = view.away.as_ref()?;
    let p = palette();
    let days = view.away_days(cx)?;
    let account = view
        .row(d.calendar)
        .map(|r| r.account.clone())
        .unwrap_or_default();
    let row = |label: &'static str| {
        div().flex().items_center().gap_2().child(
            div()
                .w(px(90.0))
                .flex_none()
                .text_color(p.muted)
                .child(label),
        )
    };
    let hint = |text: String| {
        div()
            .text_color(p.muted)
            .text_size(px(style::TEXT_SMALL_PX))
            .child(text)
    };
    // Icons, not ☑ and ☐: the first is an emoji, in colour beside the other.
    let check = |on: bool| {
        let (name, color) = if on {
            ("square-check", p.foreground)
        } else {
            ("square", p.muted)
        };
        div()
            .h(px(style::LINE_PX))
            .flex()
            .items_center()
            .child(super::panel::icon(name, color))
    };
    let says = match &days {
        Ok(days) if days.from.is_some() || days.until.is_some() => {
            days.label(view.prefs.clock, view.prefs.dates)
        }
        Ok(days) => match days.count() {
            1 => format!("{} · 1 day", days.label(view.prefs.clock, view.prefs.dates)),
            n => format!(
                "{} · {n} days",
                days.label(view.prefs.clock, view.prefs.dates)
            ),
        },
        Err(why) => (*why).to_owned(),
    };
    let read = days.is_ok() && d.found.of == view.away_for(cx);
    let n = d.found.meetings.len();
    let declined = d.found.meetings.iter().filter(|o| d.declines(o)).count();
    let first = d.at.saturating_sub(ROWS / 2).min(n.saturating_sub(ROWS));
    let rows: Vec<AnyElement> = d
        .found
        .meetings
        .iter()
        .enumerate()
        .skip(first)
        .take(ROWS)
        .map(|(i, o)| {
            let on = d.declines(o);
            let when = match &o.time {
                calzero::event::EventTime::Timed { start, .. } => {
                    let z = start.to_zoned(view.zone.clone());
                    format!("{} {}", style::day(z.date()), style::time(&z))
                }
                calzero::event::EventTime::AllDay { start, .. } => {
                    format!("{} · all day", style::day(*start))
                }
            };
            div()
                .id(("away-meeting", i))
                .debug_selector(move || format!("away-meeting-{i}"))
                .flex()
                .gap_2()
                .px_2()
                .py(px(style::DOT_PX / 4.0))
                .rounded(px(style::RADIUS_PX))
                .cursor_pointer()
                .when(i == d.at, |e| e.bg(p.selection))
                .when(!on, |e| e.text_color(p.muted))
                .child(check(on))
                .child(div().flex_1().overflow_hidden().child(style::title(o)))
                .child(div().text_color(p.muted).child(when))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                        if e.click_count == 1 {
                            v.away_toggle(Some(i), cx);
                        }
                    }),
                )
                .into_any_element()
        })
        .collect();
    let meetings = match (read, n) {
        (false, _) if days.is_ok() => "Reading the meetings of those days…".to_owned(),
        (false, _) => String::new(),
        (true, 0) => "No meetings on those days to decline".to_owned(),
        (true, n) => {
            format!("Decline {declined} of {n} meetings on those days, with the message")
        }
    };
    let already = view.away_already();
    let set = if !view.away_covered(cx) {
        "Set out of office…"
    } else {
        "Decline meetings…"
    };
    let refocus = d.fields[0].focus_handle(cx);
    Some(
        widgets::modal(&d.focus, AWAY_CONTEXT, cx, |v, w, cx| v.close_away(w, cx))
            .child(
                widgets::dialog(&p, &refocus)
                    .text_size(px(style::TEXT_PX))
                    .child(widgets::heading("🌴 Out of office"))
                    .child(
                        row("Account").child(
                            div()
                                .id("away-account")
                                .debug_selector(|| "away-account".to_owned())
                                .flex()
                                .flex_1()
                                .gap_2()
                                .cursor_pointer()
                                .child(account)
                                .when(view.away_calendars().len() > 1, |e| {
                                    e.child(div().text_color(p.muted).child("Alt+C"))
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|v, e: &MouseDownEvent, _, cx| {
                                        if e.click_count == 1 {
                                            v.away_account(cx);
                                        }
                                    }),
                                ),
                        ),
                    )
                    .child(
                        row("From, to").children([DayField::AwayFirst, DayField::AwayLast].map(
                            |of| {
                                div()
                                    .flex_1()
                                    .children(daypick::field(view, of, window, cx))
                            },
                        )),
                    )
                    .children(
                        daypick::calendar(
                            view,
                            [DayField::AwayFirst, DayField::AwayLast],
                            window,
                            cx,
                        )
                        .map(|c| row("").child(c)),
                    )
                    .child(row("").child(match &days {
                        Ok(_) => hint(says),
                        Err(_) => hint(says).text_color(p.warning),
                    }))
                    .children(already.iter().enumerate().map(|(i, o)| {
                        row("")
                            .child(
                                div().flex_1().min_w_0().child(
                                    hint(format!(
                                        "“{}” is there already: {}",
                                        style::title(o),
                                        Days::exactly(&o.time, &view.zone)
                                            .label(view.prefs.clock, view.prefs.dates)
                                    ))
                                    .text_color(p.warning),
                                ),
                            )
                            .child(widgets::button(
                                ("away-remove", i),
                                "Turn off",
                                if i == 0 { "Alt+R" } else { "" },
                                &p,
                                cx,
                                move |v, w, cx| v.away_remove(i, w, cx),
                            ))
                    }))
                    .child(row("Title").child(div().flex_1().child(Input::new(&d.fields[2]))))
                    .child(row("Message").child(div().flex_1().child(Input::new(&d.fields[3]))))
                    .child(
                        row("New ones").child(
                            div()
                                .id("away-new")
                                .debug_selector(|| "away-new".to_owned())
                                .flex()
                                .flex_1()
                                .gap_2()
                                .cursor_pointer()
                                .child(check(d.decline_new))
                                .child(
                                    div()
                                        .flex_1()
                                        .child("Google declines new invitations, with the message"),
                                )
                                .child(div().text_color(p.muted).child("Alt+N"))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|v, e: &MouseDownEvent, _, cx| {
                                        if e.click_count == 1 {
                                            v.away_new(cx);
                                        }
                                    }),
                                ),
                        ),
                    )
                    .child(hint(meetings))
                    .children(rows)
                    .when(read && d.found.incomplete, |e| {
                        e.child(
                            hint(
                                "A series cannot be read here: its meetings are not listed".into(),
                            )
                            .text_color(p.warning),
                        )
                    })
                    .when(n > ROWS, |e| {
                        e.child(hint(format!("{} of {n} shown", n.min(ROWS))))
                    })
                    .child(hint(
                        "Alt+D calendar · ↑↓ choose a meeting · Alt+X decline or keep · Alt+A all"
                            .into(),
                    ))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(widgets::button(
                                "away-cancel",
                                "Cancel",
                                "Esc",
                                &p,
                                cx,
                                |v, w, cx| v.close_away(w, cx),
                            ))
                            .child(widgets::button(
                                "away-set",
                                set,
                                "Enter",
                                &p,
                                cx,
                                |v, w, cx| v.away_confirm(w, cx),
                            )),
                    ),
            )
            .into_any_element(),
    )
}
