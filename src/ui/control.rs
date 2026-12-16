//! The running app's side of `calzero::control`: it listens on the socket
//! and carries the requests out on the UI thread (the window forward, an
//! invitation answered); and the command line's: `--next` and `--join`
//! read the store, they need no running app.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};

use async_channel::{Receiver, Sender};
use calzero::control::{Request, socket_path};
use calzero::store::CalendarKey;
use calzero::upcoming::{self, Meeting};
use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use calzero::view::zones::resolve;
use gpui_kit::*;
use jiff::{Span, Timestamp};
use serde_json::Value;

use super::calendar::CalendarView;
use super::data;

/// How far ahead the bar looks.
const BAR_AHEAD_HOURS: i64 = 18;
/// A meeting this soon is the one `--join` opens.
const JOIN_SOON_MINUTES: i64 = 15;

/// How long the meetings read for the bar are kept when nothing changes.
const BAR_KEEPS: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// The meetings ahead, kept for the bar's next question: it asks every half
/// minute, and what it is told changes mostly with the clock alone.
#[derive(Default)]
pub struct BarMeetings {
    list: Option<(Timestamp, Vec<Meeting>)>,
    /// Counts what makes `list` old, so a read begun before is not kept.
    changes: u64,
}

impl BarMeetings {
    /// The store changed: to be read again.
    pub fn changed(&mut self) {
        self.list = None;
        self.changes += 1;
    }
}

/// A request and where its answer line goes.
pub type Asked = (Request, Sender<String>);

/// Takes the single-instance lock, held as long as the returned file is:
/// `Ok(None)` without a runtime directory (no single instance), `Err` when
/// another calzero holds it.
pub fn lock() -> Result<Option<std::fs::File>, ()> {
    let Some(path) = calzero::control::lock_path() else {
        return Ok(None);
    };
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
    else {
        return Ok(None);
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(()),
        Err(std::fs::TryLockError::Error(_)) => Ok(None),
    }
}

/// Binds the socket (taking over a stale one: only the lock's holder
/// calls this) and serves it on a thread of
/// its own; the requests come out of the returned receiver. `None` when
/// another calzero answers on it, or there is no runtime directory.
pub fn listen() -> Option<Receiver<Asked>> {
    let path = socket_path()?;
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        if UnixStream::connect(&path).is_ok() {
            return None;
        }
        // Left by a calzero that is gone: only a socket is taken over.
        if !meta.file_type().is_socket() || std::fs::remove_file(&path).is_err() {
            return None;
        }
    }
    let listener = UnixListener::bind(&path).ok()?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let (tx, rx) = async_channel::unbounded::<Asked>();
    std::thread::Builder::new()
        .name("calzero-control".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let tx = tx.clone();
                // One request each; a slow client holds only its own.
                std::thread::spawn(move || serve_one(stream, &tx));
            }
        })
        .ok()?;
    Some(rx)
}

fn serve_one(stream: UnixStream, tx: &Sender<Asked>) {
    use std::io::Read as _;
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let mut line = String::new();
    // One short line: nobody makes it read more.
    let mut reader = BufReader::new((&stream).take(4096));
    if reader.read_line(&mut line).is_err() || !line.ends_with('\n') {
        return;
    }
    let answer = match Request::parse(&line) {
        Ok(request) => {
            let (reply, replied) = async_channel::bounded(1);
            if tx.send_blocking((request, reply)).is_err() {
                "error: calzero is closing".to_owned()
            } else {
                replied
                    .recv_blocking()
                    .unwrap_or_else(|_| "error: no answer".into())
            }
        }
        Err(why) => format!("error: {why}"),
    };
    let mut stream = stream;
    let _ = stream.write_all(format!("{answer}\n").as_bytes());
}

impl CalendarView {
    /// A request from outside, on the UI thread; its answer line goes to
    /// `reply` (at once, or once an event not on screen is read).
    pub(super) fn on_request(
        &mut self,
        request: Request,
        reply: Sender<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match request {
            Request::Show => {
                window.activate_window();
                let _ = reply.try_send("ok".into());
            }
            Request::Next => self.bar_asks(reply, cx),
            Request::Answer {
                calendar,
                event_id,
                response,
                all,
            } => {
                let key = EventKey {
                    cal: CalendarKey::from_number(calendar),
                    id: event_id,
                };
                let found: Option<Occurrence> = self.shown(&key).or_else(|| {
                    self.invites
                        .list
                        .iter()
                        .find(|o| EventKey::of(o) == key)
                        .cloned()
                });
                if let Some(o) = found {
                    self.outside_answer(o, response, all, cx);
                    let _ = reply.try_send("ok".into());
                    return;
                }
                // Not on screen (another week is shown, or the views have
                // not caught up with the last sync): read from the store,
                // off the UI thread, around today as the bar sees it.
                let Some(library) = self.library.clone() else {
                    let _ = reply.try_send("error: no store".into());
                    return;
                };
                let zone = self.zone.clone();
                let today = self.today;
                let from = today.yesterday().unwrap_or(today);
                let to = today
                    .checked_add(Span::new().days(super::inbox::AHEAD_DAYS))
                    .unwrap_or(today);
                let task = cx.spawn(async move |this, cx| {
                    let found = cx
                        .background_executor()
                        .spawn(async move {
                            let snapshot = library.load(from, to, &zone, false).ok()?;
                            snapshot
                                .occurrences
                                .items
                                .into_iter()
                                .find(|o| EventKey::of(o) == key)
                        })
                        .await;
                    let line = match found {
                        Some(o) => this
                            .update(cx, |v, cx| {
                                v.outside_answer(o, response, all, cx);
                                "ok".to_owned()
                            })
                            .unwrap_or_else(|_| "error: calzero is closing".into()),
                        None => "error: no such event ahead".into(),
                    };
                    let _ = reply.send(line).await;
                });
                self._series_tasks.push(task);
            }
        }
    }

    /// The bar asks what is ahead: from what was last read, or read now,
    /// off the UI thread.
    fn bar_asks(&mut self, reply: Sender<String>, cx: &mut Context<Self>) {
        let now = self.fixed_now.unwrap_or_else(Timestamp::now);
        let fresh = self.bar_meetings.list.as_ref().is_some_and(|(at, _)| {
            *at <= now && at.checked_add(BAR_KEEPS).is_ok_and(|until| now < until)
        });
        if fresh {
            let _ = reply.try_send(self.bar_line(now));
            return;
        }
        let Some(library) = self.library.clone() else {
            let _ = reply.try_send("error: the store is not open yet".into());
            return;
        };
        let zone = self.zone.clone();
        let changes = self.bar_meetings.changes;
        let task = cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { ahead(&library, &zone, now) })
                .await;
            let line = match read {
                Ok(list) => this
                    .update(cx, |v, _| {
                        v.bar_meetings.list = Some((now, list));
                        let line = v.bar_line(now);
                        if v.bar_meetings.changes != changes {
                            v.bar_meetings.list = None;
                        }
                        line
                    })
                    .unwrap_or_else(|_| "error: calzero is closing".into()),
                Err(why) => format!("error: {why}"),
            };
            let _ = reply.send(line).await;
        });
        task.detach();
    }

    #[cfg(test)]
    pub(super) fn bar_meetings_for_test(&mut self) -> &mut (Timestamp, Vec<Meeting>) {
        self.bar_meetings.list.as_mut().expect("kept")
    }

    /// The kept meetings as the bar's line at `now`; those over are left
    /// out.
    fn bar_line(&mut self, now: Timestamp) -> String {
        let list = match &mut self.bar_meetings.list {
            Some((_, list)) => {
                list.retain(|m| m.end > now);
                list.as_slice()
            }
            None => &[],
        };
        upcoming::bar_json(
            list,
            now,
            &self.zone,
            self.prefs.clock,
            self.prefs.dates,
            self.prefs.bar_ahead.minutes(),
        )
        .to_string()
    }

    /// An answer from the bar or the command line: Google's answer comes
    /// later, and a failure is said on the desktop, where that user looks.
    fn outside_answer(
        &mut self,
        o: Occurrence,
        response: &'static str,
        all: bool,
        cx: &mut Context<Self>,
    ) {
        self.answer_invitation(o, response, None, all, cx, |v, sent, _| {
            if sent {
                v.outside_writes.insert(v.next_request);
            }
        });
    }

    /// `Y`/`N`/`M` on an invitation, from the event panel or the inbox:
    /// an event of a series asks first, as Google Calendar does, whether
    /// the answer is for this event or all of them; a single event is
    /// answered at once.
    pub(super) fn respond(
        &mut self,
        o: Occurrence,
        response: &'static str,
        note: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if o.master_id.is_some() {
            self.ask_answer(o, response, note, window, cx);
        } else {
            self.answer_invitation(o, response, note, false, cx, |_, _, _| {});
        }
    }

    /// Answers an invitation, its JSON read off the UI thread first: this
    /// event alone, or (`all`) the whole series on its master, at the
    /// master's version. The second is Google Calendar's "All events": it
    /// also replaces the answers given to single events of the series.
    /// Nobody is e-mailed. `done` hears whether it went.
    pub(super) fn answer_invitation(
        &mut self,
        o: Occurrence,
        response: &'static str,
        note: Option<String>,
        all: bool,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
    ) {
        let Some(library) = self.library.clone() else {
            return;
        };
        let series = all && o.master_id.is_some();
        let (cal, id, master) = (o.cal, o.id.clone(), o.master_id.clone());
        let task = cx.spawn(async move |this, cx| {
            let raw = cx
                .background_executor()
                .spawn(async move {
                    let master_raw = || library.raw_event(cal, master.as_deref()?).ok().flatten();
                    if series {
                        master_raw()
                    } else {
                        // An event the series generates has no copy of
                        // its own yet: the master's stands for it.
                        library.raw_of(cal, &id, master.as_deref())
                    }
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                let Some(raw) = raw else {
                    v.status.notice = Some("The invitation could not be read".into());
                    cx.notify();
                    done(v, false, cx);
                    return;
                };
                let mut target = o.clone();
                if series && let Some(master) = &o.master_id {
                    target.id = master.clone();
                    target.master_id = None;
                    target.etag = raw.get("etag").and_then(Value::as_str).map(str::to_owned);
                }
                let sent = v.answer(&target, &raw, response, note.as_deref(), cx);
                if sent {
                    v.drop_invite(&o, series, cx);
                }
                done(v, sent, cx);
            });
        });
        self._series_tasks.push(task);
    }
}

/// The meetings ahead, read from the store: the bar's and `--join`'s.
fn meetings() -> Result<
    (
        Vec<Meeting>,
        jiff::tz::TimeZone,
        calzero::view::prefs::Prefs,
    ),
    String,
> {
    meetings_in().map(|(list, zone, prefs, _)| (list, zone, prefs))
}

/// [`meetings`], and the library they came from.
fn meetings_in() -> Result<
    (
        Vec<Meeting>,
        jiff::tz::TimeZone,
        calzero::view::prefs::Prefs,
        data::Library,
    ),
    String,
> {
    let (library, prefs, zones) =
        data::open_read_only().map_err(|e| format!("cannot read the local store: {e}"))?;
    let system = jiff::tz::TimeZone::system();
    let zone = resolve(zones.primary(), &system).unwrap_or(system);
    let list = ahead(&library, &zone, Timestamp::now())?;
    Ok((list, zone, prefs, library))
}

/// The meetings from `now` on, as far as the bar looks. Blocking.
fn ahead(
    library: &data::Library,
    zone: &jiff::tz::TimeZone,
    now: Timestamp,
) -> Result<Vec<Meeting>, String> {
    let today = now.to_zoned(zone.clone()).date();
    let end = today
        .checked_add(Span::new().days(2))
        .map_err(|e| e.to_string())?;
    let snapshot = library
        .load(today, end, zone, false)
        .map_err(|e| format!("cannot read the store: {e}"))?;
    let items = &snapshot.occurrences.items;
    let ahead = upcoming::next(items, now, Span::new().hours(BAR_AHEAD_HOURS));
    let links = library.call_links();
    let list = ahead
        .into_iter()
        .filter_map(|i| {
            let o = items[i].clone();
            let raw: Option<Value> = library.raw_of(o.cal, &o.id, o.master_id.as_deref());
            // Free time and markers of a state are not meetings.
            if raw.as_ref().is_some_and(|r| !upcoming::is_meeting(r)) {
                return None;
            }
            let join = raw
                .as_ref()
                .and_then(|r| calzero::view::panel::Details::with_links(r, &links).join);
            let calendar = snapshot
                .rows
                .iter()
                .find(|r| r.key == o.cal)
                .map(|r| r.name.clone())
                .unwrap_or_default();
            let (start, end) = match &o.time {
                calzero::event::EventTime::Timed { start, end, .. } => (*start, *end),
                calzero::event::EventTime::AllDay { .. } => (now, now),
            };
            Some(Meeting {
                occurrence: o,
                start,
                end,
                join,
                calendar,
            })
        })
        .collect();
    Ok(list)
}

/// `calzero --next`: the bar's JSON on standard output.
pub fn print_next() -> i32 {
    match meetings() {
        Ok((list, zone, prefs)) => {
            println!(
                "{}",
                upcoming::bar_json(
                    &list,
                    Timestamp::now(),
                    &zone,
                    prefs.clock,
                    prefs.dates,
                    prefs.bar_ahead.minutes(),
                )
            );
            0
        }
        Err(e) => {
            eprintln!("calzero: {e}");
            1
        }
    }
}

/// `calzero --join`: opens the call of the meeting on now (or starting
/// within a quarter of an hour) in the browser.
pub fn join() -> i32 {
    match meetings_in() {
        Ok((list, _, _, library)) => {
            match upcoming::to_join(
                &list,
                Timestamp::now(),
                Span::new().minutes(JOIN_SOON_MINUTES),
            )
            .and_then(|m| m.join.clone())
            // A link from an event anyone can send: only the web.
            .filter(|u| u.starts_with("https://"))
            {
                Some(url) => {
                    // In the browser chosen in the settings, else the
                    // system's default.
                    let chosen = library.browser().and_then(|id| {
                        calzero::browsers::installed()
                            .into_iter()
                            .find(|b| b.id == id)
                            .and_then(|b| b.command(&url))
                    });
                    let started = match chosen.as_deref() {
                        Some([program, args @ ..]) => std::process::Command::new(program)
                            .args(args)
                            .spawn()
                            .is_ok(),
                        _ => false,
                    };
                    if started {
                        0
                    } else {
                        match std::process::Command::new("xdg-open").arg(&url).status() {
                            Ok(s) if s.success() => 0,
                            _ => {
                                eprintln!("calzero: cannot open {url}");
                                1
                            }
                        }
                    }
                }
                None => {
                    eprintln!(
                        "calzero: no meeting with a call now or within {JOIN_SOON_MINUTES} minutes"
                    );
                    1
                }
            }
        }
        Err(e) => {
            eprintln!("calzero: {e}");
            1
        }
    }
}
