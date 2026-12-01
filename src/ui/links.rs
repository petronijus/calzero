//! Opening a link: a web address in the browser chosen in the settings
//! (General, "Opens links in"), anything else, and a web address when
//! none is chosen or it cannot start, with the system's handler.

use calzero::browsers::{self, Browser};
use gpui_kit::*;

/// The installed browsers and the one chosen, once the store has opened.
#[derive(Default)]
pub struct Links {
    pub browsers: Vec<Browser>,
    /// A desktop file id; `None` is the system's default.
    pub chosen: Option<String>,
}

impl Global for Links {}

/// Opens `url` where the user wants links to go.
pub fn open(url: &str, cx: &mut App) {
    if browsers::is_web(url)
        && let Some(links) = cx.try_global::<Links>()
        && let Some(id) = &links.chosen
        && let Some(command) = links
            .browsers
            .iter()
            .find(|b| &b.id == id)
            .and_then(|b| b.command(url))
        && let Some((program, args)) = command.split_first()
    {
        match std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                // Reaped when it ends (a browser may run for hours), on a
                // thread of its own rather than the executor's.
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return;
            }
            // The link is not in the log: it may carry a meeting's key.
            Err(e) => eprintln!("calzero: {id} did not start ({e}); the system's default opens it"),
        }
    }
    cx.open_url(url);
}
