//! The running calzero, from outside: a Unix socket in the user's runtime
//! directory (`$XDG_RUNTIME_DIR/calzero.sock`, owner-only like the
//! directory) through which a second `calzero` shows the running window
//! instead of opening another, and the bar answers an invitation.
//!
//! One request per connection, one line each way. A request names what to
//! do; the answer is `ok` (or what was asked for), or `error: <why>`:
//! - `show` — the window comes forward;
//! - `next` — the meetings ahead, as JSON on the one line (the bar asks);
//! - `clients` — the user's own OAuth clients changed in the keyring: they
//!   are read again and every account connects with its own;
//! - `answer <calendar> <event id> yes|no|maybe [all]` — the account's
//!   answer, as the event panel sends it (nobody e-mailed): to this event
//!   alone, or with `all` to every event of its series (Google Calendar's
//!   "All events", which also replaces answers given to single events).

use std::path::{Path, PathBuf};

/// A request to the running app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Show,
    /// The meetings ahead, as `calzero --next` prints them.
    Next,
    /// The user's own OAuth clients changed ([`crate::clients`]).
    Clients,
    Answer {
        calendar: i64,
        event_id: String,
        response: &'static str,
        /// Every event of the series, not this one alone.
        all: bool,
    },
}

impl Request {
    /// The line that carries it.
    pub fn to_line(&self) -> String {
        match self {
            Request::Show => "show".into(),
            Request::Next => "next".into(),
            Request::Clients => "clients".into(),
            Request::Answer {
                calendar,
                event_id,
                response,
                all,
            } => format!(
                "answer {calendar} {event_id} {}{}",
                match *response {
                    "accepted" => "yes",
                    "declined" => "no",
                    _ => "maybe",
                },
                if *all { " all" } else { "" }
            ),
        }
    }

    /// Reads a request line; anything else is an error saying why.
    pub fn parse(line: &str) -> Result<Self, String> {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["show"] => Ok(Request::Show),
            ["next"] => Ok(Request::Next),
            ["clients"] => Ok(Request::Clients),
            ["answer", calendar, id, answer, scope @ ..] => {
                let all = match scope {
                    [] | ["this"] => false,
                    ["all"] => true,
                    _ => return Err("the scope is `this` or `all`".into()),
                };
                let calendar = calendar
                    .parse()
                    .map_err(|_| format!("`{calendar}` is not a calendar number"))?;
                if id.is_empty() || id.len() > 1024 || !id.bytes().all(|b| b.is_ascii_graphic()) {
                    return Err("not an event id".into());
                }
                Ok(Request::Answer {
                    calendar,
                    event_id: (*id).to_owned(),
                    response: response(answer)
                        .ok_or_else(|| format!("`{answer}` is not an answer: yes, no or maybe"))?,
                    all,
                })
            }
            _ => Err(format!("unknown request `{}`", line.trim())),
        }
    }
}

/// `yes`, `no`, `maybe` as Google's answers.
pub fn response(word: &str) -> Option<&'static str> {
    Some(match word {
        "yes" | "accepted" => "accepted",
        "no" | "declined" => "declined",
        "maybe" | "tentative" => "tentative",
        _ => return None,
    })
}

/// Where the socket is: in the runtime directory (one per user, which only
/// they can enter); `None` without one, and then there is no single
/// instance.
pub fn socket_path() -> Option<PathBuf> {
    runtime_dir().map(|d| d.join("calzero.sock"))
}

/// The lock a running calzero holds for its lifetime (see
/// [`socket_path`]).
pub fn lock_path() -> Option<PathBuf> {
    runtime_dir().map(|d| d.join("calzero.lock"))
}

/// The directory for them: `XDG_RUNTIME_DIR`, or, on macOS, which sets
/// none, calzero's own (`own_runtime_dir`); only one that is absolute, the
/// user's own and closed to everyone else (mode 0700).
pub(crate) fn runtime_dir() -> Option<PathBuf> {
    let set = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let dir = set.filter(|d| is_private_dir(d));
    #[cfg(target_os = "macos")]
    let dir = dir.or_else(|| own_runtime_dir(&PathBuf::from(std::env::var_os("HOME")?)));
    dir
}

fn is_private_dir(dir: &Path) -> bool {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    dir.is_absolute()
        && std::fs::metadata(dir).is_ok_and(|meta| {
            meta.is_dir()
                && meta.uid() == rustix::process::getuid().as_raw()
                && meta.permissions().mode() & 0o077 == 0
        })
}

/// `~/Library/Application Support/calzero`, made when it is missing. Not
/// the user's temporary directory: macOS deletes what nobody touched there
/// for three days, the lock of a calzero open for longer too, and the next
/// one started would not see the first.
#[cfg(target_os = "macos")]
fn own_runtime_dir(home: &Path) -> Option<PathBuf> {
    let dir = home.join("Library/Application Support/calzero");
    if home.is_absolute() {
        crate::store::make_private_dir(&dir).ok()?;
    }
    is_private_dir(&dir).then_some(dir)
}

/// Sends `request` to the running app and returns its answer line; `Err`
/// when no app answers (none runs, or the socket is stale).
pub fn send(request: &Request) -> std::io::Result<String> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    let path = socket_path().ok_or_else(|| std::io::Error::other("no runtime directory"))?;
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    stream.write_all(format!("{}\n", request.to_line()).as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip_and_nonsense_says_why() {
        for r in [
            Request::Show,
            Request::Next,
            Request::Clients,
            Request::Answer {
                calendar: 3,
                event_id: "abc_20261117T090000Z".into(),
                response: "declined",
                all: false,
            },
            Request::Answer {
                calendar: 3,
                event_id: "abc_20261117T090000Z".into(),
                response: "accepted",
                all: true,
            },
        ] {
            assert_eq!(Request::parse(&r.to_line()), Ok(r));
        }
        assert!(
            Request::parse("answer x y yes")
                .unwrap_err()
                .contains("calendar")
        );
        assert!(
            Request::parse("answer 3 y perhaps")
                .unwrap_err()
                .contains("yes, no or maybe")
        );
        assert_eq!(
            Request::parse("answer 3 abc yes this"),
            Request::parse("answer 3 abc yes")
        );
        assert!(
            Request::parse("answer 3 abc yes following")
                .unwrap_err()
                .contains("`this` or `all`")
        );
        assert!(Request::parse("rm -rf /").unwrap_err().contains("unknown"));
    }

    #[test]
    fn only_a_directory_closed_to_everyone_else_holds_the_lock() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("calzero-runtime-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mode = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o755);
        assert!(!is_private_dir(&dir), "others may enter");
        mode(0o700);
        assert!(is_private_dir(&dir));
        assert!(!is_private_dir(&dir.join("missing")));
        assert!(!is_private_dir(Path::new("relative")));
        #[cfg(target_os = "macos")]
        {
            let own = own_runtime_dir(&dir).unwrap();
            assert_eq!(own, dir.join("Library/Application Support/calzero"));
            assert!(is_private_dir(&own));
            assert_eq!(own_runtime_dir(&dir), Some(own), "found again");
            assert_eq!(own_runtime_dir(Path::new("relative")), None);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
