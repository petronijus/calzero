//! The web browsers installed on the desktop, from their XDG desktop
//! entries, and the command that opens a link in one: links open in the
//! browser the user chose in the settings, else in the system's default.
//!
//! A browser is a desktop entry (`applications/*.desktop` under the XDG
//! data directories) that handles `http` or `https` links or is in the
//! `WebBrowser` category, shown in menus. Its `Exec` line is read as the
//! Desktop Entry Specification says (quoting, escapes, field codes), never
//! through a shell.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The setting that names the chosen browser: a desktop file id
/// (`firefox.desktop`); absent or empty, the system's default.
pub const KEY_BROWSER: &str = "browser";

/// An installed browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Browser {
    /// The desktop file id, as the setting stores it: `firefox.desktop`,
    /// `org.mozilla.firefox.desktop`.
    pub id: String,
    pub name: String,
    exec: String,
    icon: Option<String>,
    path: PathBuf,
}

impl Browser {
    /// The program and its arguments that open `url` in it.
    pub fn command(&self, url: &str) -> Option<Vec<String>> {
        command(
            &self.exec,
            url,
            &self.name,
            self.icon.as_deref(),
            &self.path,
        )
    }
}

/// The installed browsers, by name. Blocking (reads the desktop entries):
/// call off the UI thread.
pub fn installed() -> Vec<Browser> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for dir in application_dirs() {
        let mut files = Vec::new();
        entries_under(&dir, &dir, &mut files);
        files.sort();
        for (id, path) in files {
            // The first directory that has an id decides it, a hidden
            // (deleted) entry included.
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Some(b) = parse_entry(&id, &text, &path) {
                found.push(b);
            }
        }
    }
    found.sort_by_key(|b| b.name.to_lowercase());
    found
}

/// The browser after (or before) `now` in the choices: the system's
/// default (`None`), then each installed one, round. A chosen browser no
/// longer installed steps from the default.
pub fn step(installed: &[Browser], now: Option<&str>, forward: bool) -> Option<String> {
    let choices: Vec<Option<&str>> = std::iter::once(None)
        .chain(installed.iter().map(|b| Some(b.id.as_str())))
        .collect();
    let n = choices.len() as isize;
    let at = choices.iter().position(|c| *c == now).unwrap_or(0) as isize;
    let next = (at + if forward { 1 } else { -1 }).rem_euclid(n) as usize;
    choices[next].map(str::to_owned)
}

/// What the settings show for the choice.
pub fn name(installed: &[Browser], chosen: Option<&str>) -> String {
    match chosen {
        None => "The system's default".to_owned(),
        Some(id) => match installed.iter().find(|b| b.id == id) {
            Some(b) => b.name.clone(),
            None => format!("{id} (not installed: the system's default)"),
        },
    }
}

/// Whether a link goes to the chosen browser: web addresses do, mail and
/// the rest go to the system's handler for them.
pub fn is_web(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// `applications` under the XDG data directories, the most important
/// first.
fn application_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| h.join(".local/share")));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    data_home
        .into_iter()
        .chain(
            data_dirs
                .split(':')
                .map(PathBuf::from)
                .filter(|p| p.is_absolute()),
        )
        .map(|d| d.join("applications"))
        .collect()
}

/// The `.desktop` files under `dir`, with their ids (the path below
/// `root`, `/` as `-`).
fn entries_under(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            entries_under(root, &path, out);
        } else if path.extension().is_some_and(|e| e == "desktop")
            && let Ok(rel) = path.strip_prefix(root)
            && let Some(rel) = rel.to_str()
        {
            out.push((rel.replace('/', "-"), path));
        }
    }
}

/// A browser from a desktop entry's text, when it is one that shows.
pub fn parse_entry(id: &str, text: &str, path: &Path) -> Option<Browser> {
    let mut in_entry = false;
    let (mut name, mut exec, mut icon) = (None, None, None);
    let (mut app, mut hidden, mut web) = (false, false, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Type" => app = value == "Application",
            "Name" => name = Some(unescape(value)),
            "Exec" => exec = Some(unescape(value)),
            "Icon" => icon = Some(unescape(value)).filter(|i| !i.is_empty()),
            "NoDisplay" | "Hidden" => hidden |= value == "true",
            "MimeType" => {
                web |= value
                    .split(';')
                    .any(|m| m == "x-scheme-handler/http" || m == "x-scheme-handler/https")
            }
            "Categories" => web |= value.split(';').any(|c| c == "WebBrowser"),
            _ => {}
        }
    }
    let exec = exec.filter(|e| !e.trim().is_empty())?;
    // calzero is not where its own links go.
    if !app || hidden || !web || id.starts_with("calzero") {
        return None;
    }
    Some(Browser {
        id: id.to_owned(),
        name: name.unwrap_or_else(|| id.trim_end_matches(".desktop").to_owned()),
        exec,
        icon,
        path: path.to_owned(),
    })
}

/// A string value's escapes (`\s`, `\n`, `\t`, `\r`, `\\`); the `Exec`
/// line's own quoting is [`command`]'s.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            // Not a string escape: the `Exec` quoting reads it.
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The program and its arguments of an `Exec` line, `url` in place of
/// its field code (`%u`, `%U`, `%f`, `%F`), or after the rest when it has
/// none. `None` when the line cannot be read (an unclosed quote) or is
/// empty.
fn command(
    exec: &str,
    url: &str,
    name: &str,
    icon: Option<&str>,
    path: &Path,
) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut placed = false;
    let words = split_exec(exec)?;
    if words.first().is_none_or(|w| w.is_empty()) {
        return None;
    }
    for word in words {
        // A field code alone is its own arguments (or none).
        match word.as_str() {
            "%u" | "%U" | "%f" | "%F" => {
                if !placed {
                    args.push(url.to_owned());
                    placed = true;
                }
                continue;
            }
            "%i" => {
                if let Some(icon) = icon {
                    args.push("--icon".to_owned());
                    args.push(icon.to_owned());
                }
                continue;
            }
            _ => {}
        }
        let mut arg = String::with_capacity(word.len());
        let mut chars = word.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                arg.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => arg.push('%'),
                Some('u' | 'U' | 'f' | 'F') if !placed => {
                    arg.push_str(url);
                    placed = true;
                }
                Some('c') => arg.push_str(name),
                Some('k') => arg.push_str(&path.to_string_lossy()),
                // Deprecated codes, and a second URL code, stand for
                // nothing.
                Some(_) | None => {}
            }
        }
        // A word that was only codes for nothing is no argument.
        if !arg.is_empty() || word.is_empty() {
            args.push(arg);
        }
    }
    if !placed {
        args.push(url.to_owned());
    }
    Some(args)
}

/// An `Exec` line's words: split at spaces outside double quotes; inside
/// them, `\"`, `` \` ``, `\$` and `\\` are those characters.
fn split_exec(exec: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            e @ ('"' | '`' | '$' | '\\') => word.push(e),
                            other => {
                                word.push('\\');
                                word.push(other);
                            }
                        },
                        other => word.push(other),
                    }
                }
            }
            ' ' | '\t' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            other => {
                in_word = true;
                word.push(other);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, text: &str) -> Option<Browser> {
        parse_entry(id, text, Path::new("/usr/share/applications/x.desktop"))
    }

    const FIREFOX: &str = "[Desktop Entry]\nType=Application\nName=Firefox\n\
        Name[cs]=Firefox CZ\nExec=/usr/lib/firefox/firefox %u\nIcon=firefox\n\
        MimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;\n\
        [Desktop Action new-window]\nName=New Window\nExec=/usr/lib/firefox/firefox --new-window %u\n";

    #[test]
    fn a_browser_is_an_entry_for_web_links_that_shows() {
        let b = entry("firefox.desktop", FIREFOX).expect("a browser");
        assert_eq!(
            b.name, "Firefox",
            "the name, not a translation or an action's"
        );
        assert_eq!(
            b.command("https://example.com/a?b=1&c=2").unwrap(),
            ["/usr/lib/firefox/firefox", "https://example.com/a?b=1&c=2"]
        );
        let category = "[Desktop Entry]\nType=Application\nName=Web\nExec=web\nCategories=Network;WebBrowser;\n";
        assert!(entry("web.desktop", category).is_some());
        let editor =
            "[Desktop Entry]\nType=Application\nName=Editor\nExec=ed %F\nMimeType=text/plain;\n";
        assert_eq!(entry("ed.desktop", editor), None, "not a browser");
        let hidden = FIREFOX.replace("Icon=firefox", "NoDisplay=true");
        assert_eq!(entry("firefox.desktop", &hidden), None, "does not show");
        let link = FIREFOX.replace("Type=Application", "Type=Link");
        assert_eq!(entry("firefox.desktop", &link), None);
        assert_eq!(
            entry("calzero.desktop", FIREFOX),
            None,
            "not calzero itself"
        );
    }

    #[test]
    fn exec_reads_quotes_escapes_and_field_codes() {
        let p = Path::new("/a/b.desktop");
        let url = "https://x.example/?q=a b";
        assert_eq!(
            command(
                r#""/opt/My Browser/run" --flag="a \"b\" \$c" %U"#,
                url,
                "B",
                None,
                p
            )
            .unwrap(),
            ["/opt/My Browser/run", r#"--flag=a "b" $c"#, url]
        );
        assert_eq!(
            command("run %i --class=%c --from %k %u", url, "B", Some("ic"), p).unwrap(),
            [
                "run",
                "--icon",
                "ic",
                "--class=B",
                "--from",
                "/a/b.desktop",
                url
            ]
        );
        assert_eq!(
            command("run --url=%u 100%%", url, "B", None, p).unwrap(),
            ["run", &format!("--url={url}"), "100%"]
        );
        // No code: the link goes after the rest.
        assert_eq!(
            command("flatpak run org.x.B @@u @@", url, "B", None, p).unwrap(),
            ["flatpak", "run", "org.x.B", "@@u", "@@", url]
        );
        // The URL once, deprecated codes gone.
        assert_eq!(
            command("run %d %u %U", url, "B", None, p).unwrap(),
            ["run", url]
        );
        assert_eq!(command(r#"run "open"#, url, "B", None, p), None);
        assert_eq!(command("  ", url, "B", None, p), None);
        // A string escape comes before the quoting.
        assert_eq!(unescape(r"run\sit \\ \$x"), r"run it \ \$x");
    }

    #[test]
    fn the_choice_steps_from_the_default_through_each_browser() {
        let b = |id: &str| entry(id, FIREFOX).unwrap();
        let all = [b("a.desktop"), b("b.desktop")];
        assert_eq!(step(&all, None, true).as_deref(), Some("a.desktop"));
        assert_eq!(
            step(&all, Some("a.desktop"), true).as_deref(),
            Some("b.desktop")
        );
        assert_eq!(step(&all, Some("b.desktop"), true), None, "round");
        assert_eq!(step(&all, None, false).as_deref(), Some("b.desktop"));
        assert_eq!(
            step(&all, Some("gone.desktop"), true).as_deref(),
            Some("a.desktop"),
            "from the default"
        );
        assert_eq!(step(&[], None, true), None);
        assert_eq!(name(&all, None), "The system's default");
        assert_eq!(name(&all, Some("a.desktop")), "Firefox");
        assert!(name(&all, Some("gone.desktop")).contains("not installed"));
        assert!(is_web("HTTPS://x") && is_web("http://x"));
        assert!(!is_web("mailto:a@b") && !is_web("tel:1"));
    }

    #[test]
    fn the_first_data_directory_decides_an_id() {
        let dir = std::env::temp_dir().join(format!("calzero-browsers-{}", std::process::id()));
        let (home, system) = (dir.join("home"), dir.join("system"));
        for d in [&home, &system] {
            std::fs::create_dir_all(d.join("applications/sub")).unwrap();
        }
        std::fs::write(
            home.join("applications/firefox.desktop"),
            FIREFOX.replace("Icon=firefox", "Hidden=true"),
        )
        .unwrap();
        std::fs::write(system.join("applications/firefox.desktop"), FIREFOX).unwrap();
        std::fs::write(
            system.join("applications/sub/web.desktop"),
            FIREFOX.replace("Name=Firefox", "Name=Another"),
        )
        .unwrap();
        let mut files = Vec::new();
        for root in [home.join("applications"), system.join("applications")] {
            entries_under(&root, &root, &mut files);
        }
        let ids: Vec<&str> = files.iter().map(|(id, _)| id.as_str()).collect();
        assert!(ids.contains(&"sub-web.desktop"), "{ids:?}");
        // As `installed` walks them: the user's hidden entry hides the
        // system's.
        let mut seen = HashSet::new();
        let found: Vec<String> = files
            .into_iter()
            .filter(|(id, _)| seen.insert(id.clone()))
            .filter_map(|(id, path)| {
                parse_entry(&id, &std::fs::read_to_string(&path).unwrap(), &path)
            })
            .map(|b| b.name)
            .collect();
        assert_eq!(found, ["Another"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
