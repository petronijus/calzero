//! The GPUI app: one window with the calendar views. Views map state to
//! elements and input to actions; the logic they use lives in the library
//! (`chronos::view`), the data comes from [`data`].

mod calendar;
mod data;
mod month;
mod style;
mod time_grid;

use gpui_kit::*;

use calendar::CalendarView;

/// The key context of the calendar grid. Single-key commands bind here
/// only, so they never fire while a text field has focus.
pub const GRID_CONTEXT: &str = "CalendarGrid";

actions!(
    chronos,
    [
        ShowDay,
        ShowDays2,
        ShowDays3,
        ShowDays4,
        ShowDays5,
        ShowDays6,
        ShowDays7,
        ShowDays8,
        ShowDays9,
        ShowWeek,
        ShowMonth,
        GoToToday,
        NextPeriod,
        PreviousPeriod,
        Refresh,
        ZoomHoursIn,
        ZoomHoursOut,
        ResetHourZoom,
        CycleAllDayLane,
        Quit,
    ]
);

/// Every binding of the calendar window. Check here for collisions before
/// adding one.
fn key_bindings() -> Vec<KeyBinding> {
    let grid = Some(GRID_CONTEXT);
    vec![
        KeyBinding::new("1", ShowDay, grid),
        KeyBinding::new("d", ShowDay, grid),
        KeyBinding::new("2", ShowDays2, grid),
        KeyBinding::new("3", ShowDays3, grid),
        KeyBinding::new("4", ShowDays4, grid),
        KeyBinding::new("5", ShowDays5, grid),
        KeyBinding::new("6", ShowDays6, grid),
        KeyBinding::new("7", ShowDays7, grid),
        KeyBinding::new("8", ShowDays8, grid),
        KeyBinding::new("9", ShowDays9, grid),
        KeyBinding::new("0", ShowWeek, grid),
        KeyBinding::new("w", ShowWeek, grid),
        KeyBinding::new("m", ShowMonth, grid),
        KeyBinding::new("t", GoToToday, grid),
        KeyBinding::new("j", NextPeriod, grid),
        KeyBinding::new("k", PreviousPeriod, grid),
        KeyBinding::new("ctrl-r", Refresh, None),
        // Shift+Ctrl+. / , / 0. GPUI may report the shifted character
        // instead of shift plus the key, so every spelling is bound: US
        // (`>`, `<`, `)`) and Czech QWERTY (`:`, `?`; its Shift+é is 0).
        KeyBinding::new("ctrl-shift-.", ZoomHoursIn, grid),
        KeyBinding::new("ctrl->", ZoomHoursIn, grid),
        KeyBinding::new("ctrl-:", ZoomHoursIn, grid),
        KeyBinding::new("ctrl-shift-,", ZoomHoursOut, grid),
        KeyBinding::new("ctrl-<", ZoomHoursOut, grid),
        KeyBinding::new("ctrl-?", ZoomHoursOut, grid),
        KeyBinding::new("ctrl-shift-0", ResetHourZoom, grid),
        KeyBinding::new("ctrl-)", ResetHourZoom, grid),
        KeyBinding::new("ctrl-shift-a", CycleAllDayLane, grid),
        KeyBinding::new("ctrl-q", Quit, None),
    ]
}

/// Starts the app and blocks until it quits.
pub fn run() {
    // Reads /etc/localtime and the zone file: before the UI loop starts.
    let zone = jiff::tz::TimeZone::system();
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        cx.bind_keys(key_bindings());
        cx.on_action(|_: &Quit, cx| cx.quit());
        let bounds = Bounds::centered(None, size(px(1400.0), px(900.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("chronos".into()),
            titlebar: Some(TitlebarOptions {
                title: Some("chronos".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opened = gpui_kit::open_window(options, cx, |window, cx| {
            let view = cx.new(|cx| CalendarView::new(zone, window, cx));
            let focus = view.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            view
        });
        if let Err(e) = opened {
            eprintln!("chronos: cannot open a window: {e}");
            cx.quit();
        }
    });
}
