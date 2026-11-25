//! Export (`E X`): the selected events as an iCalendar file in the
//! downloads folder (`calzero::ics`). A series' occurrence that Google
//! has no version of its own for is written as that one occurrence, not
//! the whole series. The file is new: an existing one is never
//! overwritten, the name gets a number instead. The JSON is read and the
//! file written off the UI thread.

use std::path::{Path, PathBuf};

use calzero::event::EventTime;
use calzero::store::CalendarKey;
use gpui_kit::*;
use serde_json::{Value, json};

use super::calendar::CalendarView;
use super::edit::title_of;

impl CalendarView {
    pub(super) fn export_selected(&mut self, cx: &mut Context<Self>) {
        let Some(library) = self.library.clone() else {
            return;
        };
        let chosen: Vec<_> = self
            .selection
            .keys()
            .iter()
            .filter_map(|k| self.shown(k))
            .collect();
        if chosen.is_empty() {
            self.status.notice = Some("Select the events to export first".into());
            cx.notify();
            return;
        }
        let title = match chosen.as_slice() {
            [one] => title_of(one).trim_matches(['“', '”']).to_owned(),
            many => format!("{} events", many.len()),
        };
        let wanted: Vec<(CalendarKey, String, Option<String>, EventTime)> = chosen
            .iter()
            .map(|o| (o.cal, o.id.clone(), o.master_id.clone(), o.time.clone()))
            .collect();
        let now = self.now;
        let dir = self.export_dir.clone();
        let task = cx.spawn(async move |this, cx| {
            let written = cx
                .background_executor()
                .spawn(async move {
                    let events: Vec<Value> = wanted
                        .into_iter()
                        .filter_map(|(cal, id, master, time)| {
                            let own = library.raw_of(cal, &id, master.as_deref())?;
                            // Its own row, or the series it is made from.
                            if own["id"].as_str() == Some(id.as_str()) {
                                return Some(own);
                            }
                            Some(occurrence_of(own, &id, &time))
                        })
                        .collect();
                    let text = calzero::ics::calendar(&events, now);
                    let dir = dir.or_else(downloads).ok_or_else(|| {
                        std::io::Error::other("no downloads folder (HOME is not set)")
                    })?;
                    std::fs::create_dir_all(&dir)
                        .and_then(|()| write_new(&dir, &calzero::ics::file_name(&title), &text))
                        .map(|path| (path, events.len()))
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.status.notice = Some(match written {
                    Ok((path, n)) => format!(
                        "Exported {n} event{} to {}",
                        if n == 1 { "" } else { "s" },
                        path.display()
                    ),
                    Err(e) => format!("The export could not be written: {e}"),
                });
                cx.notify();
            });
        });
        self._series_tasks.push(task);
    }
}

/// One occurrence of a series as an event of its own: the master's
/// content at the occurrence's time, without the rule.
fn occurrence_of(mut master: Value, id: &str, time: &EventTime) -> Value {
    let zone = master
        .pointer("/start/timeZone")
        .cloned()
        .unwrap_or(Value::Null);
    let uid = master
        .get("iCalUID")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if let Some(m) = master.as_object_mut() {
        m.remove("recurrence");
        m.insert("id".into(), json!(id));
        m.insert("iCalUID".into(), json!(format!("{id}-{uid}")));
        let (start, end) = match time {
            EventTime::Timed { start, end, .. } => (
                json!({"dateTime": start.to_string(), "timeZone": zone}),
                json!({"dateTime": end.to_string(), "timeZone": zone}),
            ),
            EventTime::AllDay { start, end } => (
                json!({"date": start.to_string()}),
                json!({"date": end.to_string()}),
            ),
        };
        m.insert("start".into(), start);
        m.insert("end".into(), end);
    }
    master
}

/// The downloads folder: `XDG_DOWNLOAD_DIR` from the environment or from
/// `~/.config/user-dirs.dirs` (what `xdg-user-dirs` keeps), else
/// `~/Downloads`; `None` without a home.
fn downloads() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    if let Some(p) = std::env::var_os("XDG_DOWNLOAD_DIR").map(PathBuf::from)
        && p.is_absolute()
    {
        return Some(p);
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let from_file = std::fs::read_to_string(config.join("user-dirs.dirs"))
        .ok()
        .and_then(|text| user_dir(&text, "XDG_DOWNLOAD_DIR", &home));
    Some(from_file.unwrap_or_else(|| home.join("Downloads")))
}

/// `key`'s folder in a `user-dirs.dirs` file: `KEY="$HOME/Downloads"`.
fn user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with(key) && l[key.len()..].trim_start().starts_with('='))?;
    let value = line.split_once('=')?.1.trim().trim_matches('"');
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    path.is_absolute().then_some(path)
}

/// Writes `text` to a file of `name` in `dir` that does not exist yet:
/// `name`, else `name (2)`, `name (3)`…; never over another file.
///
/// The text goes to a hidden temporary file first and appears under its
/// name only whole (a hard link, which fails when the name exists), so a
/// failed write leaves nothing half-written behind.
fn write_new(dir: &Path, name: &str, text: &str) -> std::io::Result<PathBuf> {
    use std::io::Write as _;
    let temp = dir.join(format!(".{name}.{}.part", std::process::id()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut f| {
            f.write_all(text.as_bytes())?;
            f.sync_all()
        });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "ics"));
    let mut result = Err(std::io::Error::other("too many files of that name"));
    for n in 1..1000 {
        let path = if n == 1 {
            dir.join(name)
        } else {
            dir.join(format!("{stem} ({n}).{ext}"))
        };
        match std::fs::hard_link(&temp, &path) {
            Ok(()) => {
                result = Ok(path);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    // The temporary name goes either way; the file stays under its own.
    let _ = std::fs::remove_file(&temp);
    result
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::user_dir;

    #[test]
    fn the_downloads_folder_is_read_from_user_dirs() {
        let home = Path::new("/home/u");
        let text =
            "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/Stažené\"\n";
        assert_eq!(
            user_dir(text, "XDG_DOWNLOAD_DIR", home),
            Some(PathBuf::from("/home/u/Stažené"))
        );
        assert_eq!(
            user_dir("XDG_DOWNLOAD_DIR=\"relative\"", "XDG_DOWNLOAD_DIR", home),
            None
        );
        assert_eq!(user_dir("", "XDG_DOWNLOAD_DIR", home), None);
    }
}
