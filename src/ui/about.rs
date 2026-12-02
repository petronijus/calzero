//! About (`Ctrl+Shift+I`, or the command menu): which calzero this is —
//! its version, the commit and date it was built from (`version`) — and
//! where it keeps its data. `Esc` closes it.

use std::sync::{Arc, OnceLock};

use calzero::version;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::style::{self, palette};
use super::widgets;

/// The key context of the dialog.
pub const ABOUT_CONTEXT: &str = "About";

/// The app's icon (`assets/icon/calzero.svg`, the one the package installs).
fn icon() -> Arc<Image> {
    static ICON: OnceLock<Arc<Image>> = OnceLock::new();
    ICON.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            include_bytes!("../../assets/icon/calzero.svg").to_vec(),
        ))
    })
    .clone()
}

/// The open dialog.
pub struct AboutDialog {
    pub focus: FocusHandle,
    back: FocusHandle,
}

impl super::motion::Leave for AboutDialog {}

impl CalendarView {
    pub(super) fn open_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form_or_question_open(cx) {
            return;
        }
        if self.about.is_some() {
            self.close_about(window, cx);
            return;
        }
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.current_focus(window));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.about = Some(AboutDialog { focus, back });
        cx.notify();
    }

    pub(super) fn close_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(a) = self.about.take() {
            window.focus(&a.back, cx);
            self.depart(|d| &mut d.about, a, cx);
            cx.notify();
        }
    }
}

/// The dialog, over the views.
pub fn render(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let a = view.about.as_ref()?;
    let p = palette();
    let build = version::THIS;
    let data = calzero::store::Store::default_path()
        .map(|path| home_as_tilde(&path))
        .unwrap_or_else(|_| "no data directory".to_owned());
    let row = |label: &'static str, value: String| {
        div()
            .flex()
            .gap_3()
            .child(div().w(px(110.0)).text_color(p.muted).child(label))
            // A long path wraps inside the dialog.
            .child(div().flex_1().min_w_0().child(value))
    };
    Some(
        widgets::modal(&a.focus, ABOUT_CONTEXT, cx, |v, w, cx| v.close_about(w, cx))
            .child(
                widgets::dialog(&p, &a.focus)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                img(icon())
                                    .debug_selector(|| "about-icon".to_owned())
                                    .flex_none()
                                    .size(px(style::APP_ICON_PX)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex()
                                            .items_baseline()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_size(px(style::TEXT_TITLE_PX))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child("calzero"),
                                            )
                                            .child(div().text_color(p.muted).child(build.version)),
                                    )
                                    .child(div().text_color(p.muted).child(
                                        "A keyboard-first Google Calendar client for the Linux desktop.",
                                    )),
                            ),
                    )
                    .child(div().h(px(4.0)))
                    .child(row("Version", build.version.to_owned()))
                    .child(row("Built from", build.origin()))
                    .child(row("Data", data))
                    .child(row("Updates", view.update_line()))
                    .child(
                        div()
                            .pt_2()
                            .text_color(p.muted)
                            .text_size(px(style::TEXT_SMALL_PX))
                            .child("? shortcuts · Esc closes"),
                    ),
            )
            .into_any_element(),
    )
}

/// `path` with the home directory written `~`, as people read it.
fn home_as_tilde(path: &std::path::Path) -> String {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .and_then(|home| path.strip_prefix(home).ok().map(|rest| rest.to_owned()))
        .map_or_else(
            || path.display().to_string(),
            |rest| format!("~/{}", rest.display()),
        )
}
