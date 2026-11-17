//! Entry point: the calendar window (`ui`), and the command line the
//! desktop uses around it. Everything testable without a window lives in
//! the library (`src/lib.rs`).
//!
//! - `chronos` — the window; when chronos already runs, its window comes
//!   forward instead.
//! - `chronos --next` — the meetings ahead as JSON, for the bar.
//! - `chronos --join` — opens the call of the meeting on now, or starting
//!   within a quarter of an hour.
//! - `chronos --answer <calendar> <event id> yes|no|maybe [--all]` —
//!   answers an invitation through the running chronos (nobody is
//!   e-mailed): this event, or with `--all` every event of its series.

mod ui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => {
            ui::run();
            0
        }
        ["--next"] => ui::print_next(),
        ["--join"] => ui::join(),
        ["--answer", calendar, id, reply] => answer(calendar, id, reply, false),
        ["--answer", calendar, id, reply, "--all"] => answer(calendar, id, reply, true),
        ["--help" | "-h"] => {
            println!("{}", HELP);
            0
        }
        other => {
            eprintln!("chronos: unknown arguments {other:?}\n{HELP}");
            2
        }
    };
    std::process::exit(code);
}

const HELP: &str =
    "usage: chronos [--next | --join | --answer <calendar> <event id> yes|no|maybe [--all]]";

fn answer(calendar: &str, id: &str, answer: &str, all: bool) -> i32 {
    let scope = if all { "all" } else { "this" };
    let line = format!("answer {calendar} {id} {answer} {scope}");
    let request = match chronos::control::Request::parse(&line) {
        Ok(r) => r,
        Err(why) => {
            eprintln!("chronos: {why}");
            return 2;
        }
    };
    match chronos::control::send(&request) {
        Ok(reply) if reply == "ok" => 0,
        Ok(reply) => {
            eprintln!("chronos: {reply}");
            1
        }
        Err(_) => {
            eprintln!("chronos: chronos is not running; start it to answer");
            1
        }
    }
}
