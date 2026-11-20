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

const HELP: &str = "usage: calzero [--next | --join | --answer <calendar> <event id> yes|no|maybe [--all] | --version]";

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
