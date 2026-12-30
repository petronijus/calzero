//! Entry point: the calendar window (`ui`), and the command line the
//! desktop uses around it. Everything testable without a window lives in
//! the library (`src/lib.rs`).
//!
//! - `calzero` — the window; when calzero already runs, its window comes
//!   forward instead.
//! - `calzero --next` — the meetings ahead as JSON, for the bar.
//! - `calzero --join` — opens the call of the meeting on now, or starting
//!   within a quarter of an hour.
//! - `calzero --answer <calendar> <event id> yes|no|maybe [--all]` —
//!   answers an invitation through the running calzero (nobody is
//!   e-mailed): this event, or with `--all` every event of its series.
//! - `calzero --update` — looks for a newer release and, for an install
//!   that updates itself (the macOS app, the tar.gz), installs it; for a
//!   package, says the package manager's command (`calzero::update`).
//! - `calzero --import-clients <file>` — keeps OAuth clients and keys of
//!   the user's own (`NAME=value` lines; `-` reads them from the standard
//!   input) in the keyring, in place of the ones there, and has a running
//!   calzero take them over (`calzero::clients`);
//!   `calzero --forget-clients` removes them.
//! - `calzero --version` — which calzero this is (`version`).

mod ui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => ui::run(),
        ["--next"] => ui::print_next(),
        ["--join"] => ui::join(),
        ["--answer", calendar, id, reply] => answer(calendar, id, reply, false),
        ["--answer", calendar, id, reply, "--all"] => answer(calendar, id, reply, true),
        ["--update"] => update(),
        ["--import-clients", file] => import_clients(file),
        ["--forget-clients"] => forget_clients(),
        ["--version" | "-V"] => {
            println!("{}", calzero::version::THIS.line());
            0
        }
        ["--help" | "-h"] => {
            println!("{}", HELP);
            0
        }
        other => {
            eprintln!("calzero: unknown arguments {other:?}\n{HELP}");
            2
        }
    };
    std::process::exit(code);
}

const HELP: &str = "usage: calzero [--next | --join | --answer <calendar> <event id> yes|no|maybe [--all] | --update | --import-clients <file> | --forget-clients | --version]";

fn update() -> i32 {
    use calzero::update::{self, How};
    if !update::enabled() {
        eprintln!("calzero: this calzero is built from source; it updates with its checkout");
        return 1;
    }
    let available = match update::check() {
        Ok(Some(a)) => a,
        Ok(None) => {
            println!("calzero {} is the newest", calzero::version::THIS.version);
            return 0;
        }
        Err(why) => {
            eprintln!("calzero: could not look for updates: {why}");
            return 1;
        }
    };
    let version = available.release.version;
    match available.how() {
        How::Restart => {
            println!("calzero {version} is out; installing it…");
            let done = update::apply::stage(&available).and_then(update::apply::install);
            match done {
                Ok(update::apply::InPlace { version, .. }) => {
                    println!(
                        "calzero {version} is installed; a running calzero gets it when it restarts"
                    );
                    0
                }
                Err(why) => {
                    eprintln!("calzero: calzero {version} could not be installed: {why}");
                    1
                }
            }
        }
        How::Command(command) => {
            println!("calzero {version} is out; your package manager installs it: {command}");
            0
        }
        How::Help(url) => {
            println!("calzero {version} is out: {url}");
            0
        }
    }
}

fn import_clients(file: &str) -> i32 {
    use calzero::clients::{self, Clients};
    let text = if file == "-" {
        std::io::read_to_string(std::io::stdin())
    } else {
        std::fs::read_to_string(file)
    };
    let clients = match text {
        Ok(text) => Clients::parse(&text).map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    let kept = clients.and_then(|c| {
        async_io::block_on(clients::keep(&c)).map_err(|e| e.to_string())?;
        Ok(c.names().join(", "))
    });
    match kept {
        Ok(names) => {
            println!("calzero: your own clients are in the keyring: {names}");
            tell_about_clients()
        }
        Err(why) => {
            eprintln!("calzero: {file}: {why}; nothing was changed");
            1
        }
    }
}

fn forget_clients() -> i32 {
    match async_io::block_on(calzero::clients::forget()) {
        Ok(()) => {
            println!("calzero: your own clients are out of the keyring");
            tell_about_clients()
        }
        Err(why) => {
            eprintln!("calzero: {why}; nothing was changed");
            1
        }
    }
}

/// Has a running calzero connect its accounts with the clients the keyring
/// has now; without one, the next start does.
fn tell_about_clients() -> i32 {
    use std::io::ErrorKind;
    match calzero::control::send(&calzero::control::Request::Clients) {
        Ok(reply) if reply == "ok" => 0,
        // One from before `--import-clients`.
        Ok(reply) => {
            eprintln!("calzero: the running calzero did not take them ({reply}); restart it");
            1
        }
        Err(e) => match e.kind() {
            // None runs.
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => 0,
            _ => {
                eprintln!(
                    "calzero: could not tell a running calzero ({e}); restart it if one runs"
                );
                1
            }
        },
    }
}

fn answer(calendar: &str, id: &str, answer: &str, all: bool) -> i32 {
    let scope = if all { "all" } else { "this" };
    let line = format!("answer {calendar} {id} {answer} {scope}");
    let request = match calzero::control::Request::parse(&line) {
        Ok(r) => r,
        Err(why) => {
            eprintln!("calzero: {why}");
            return 2;
        }
    };
    match calzero::control::send(&request) {
        Ok(reply) if reply == "ok" => 0,
        Ok(reply) => {
            eprintln!("calzero: {reply}");
            1
        }
        Err(_) => {
            eprintln!("calzero: calzero is not running; start it to answer");
            1
        }
    }
}
