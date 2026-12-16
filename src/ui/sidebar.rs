//! The sidebar (`` ` ``): a mini month to jump to a day, and the calendar
//! list of each account, where calendars are shown or hidden, coloured,
//! reordered and one is made the default for new events. All of it is
//! calzero's own view; nothing here is sent to Google.
//!
//! Keyboard (when the list has focus, `Tab` from the grid): arrows or
//! `J`/`K` select, `Space` shows or hides, `C` and `←`/`→` cycle the colour,
//! `Alt+C` opens the colours, `Shift+C` returns to Google's, `O` opens the
//! calendar's menu, `S` its settings, `Enter` makes it the default,
//! `Alt+↑`/`Alt+↓` move it (or drag it), `Del` takes someone else's calendar out of the
//! list (pressed twice), `Tab`/`Esc` go back to the grid. A person's
//! calendar shows their portrait; a row's hover shows an eye (hide, show)
//! and three dots (its menu); its dot is its colour, and a press chooses
//! another. An account's
//! name, and "Accounts…" under the list, open the accounts dialog (`A`).

use calzero::sync::schedule::AccountState;
use std::collections::HashMap;
use std::time::Instant;

use calzero::store::CalendarKey;
use calzero::view::color::{CALENDAR_PALETTE, Rgb};
use calzero::view::list::place_within_account;
use calzero::view::motion::{UNFOLD, dot_shown, toward};
use calzero::view::period::{Period, ViewKind};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::ToSpan;
use jiff::civil::Date;

use super::LIST_CONTEXT;
use super::calendar::CalendarView;
use super::data::{CalendarChange, CalendarRow};
use super::style::{self, Palette, palette};
use super::widgets;

/// A calendar's row.
const LIST_ROW_PX: f32 = 24.0;
/// The colours' height until it has been measured.
const COLOURS_PX: f32 = 64.0;

/// What moves in the calendar list: colours opening and closing, rows
/// changing places, and the row being dragged.
#[derive(Default)]
pub struct ListMotion {
    /// Colours on their way: since when, from how much shown, opening.
    colours: HashMap<CalendarKey, (Instant, f32, bool)>,
    /// Their measured heights.
    heights: HashMap<CalendarKey, f32>,
    /// Rows on their way: since when, from how far off their place.
    rows: HashMap<CalendarKey, (Instant, f32)>,
    /// Where each account's first row starts, in the window.
    tops: HashMap<String, f32>,
    /// The calendar dragged, and the list's order under it so far.
    dragged: Option<(CalendarKey, Option<Vec<CalendarKey>>)>,
}

/// A calendar being dragged: what the mouse carries.
struct DraggedCalendar {
    key: CalendarKey,
    account: String,
    name: String,
    color: Hsla,
}

/// Its name, beside the mouse.
struct DragGhost {
    name: String,
    color: Hsla,
}

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        style::raised(div(), &p)
            .font(style::ui_font(cx))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(LIST_ROW_PX))
            .rounded(px(style::RADIUS_PX))
            .text_size(px(style::TEXT_PX))
            .text_color(p.foreground)
            .opacity(0.95)
            .child(widgets::dot(self.color))
            .child(self.name.clone())
    }
}

impl CalendarView {
    /// Opens `key`'s colours (or none), closing the ones that were open.
    pub(super) fn set_palette(&mut self, key: Option<CalendarKey>, cx: &mut Context<Self>) {
        if self.palette_open != key {
            let now = cx.background_executor().now();
            for (k, opening) in [(self.palette_open, false), (key, true)] {
                if let Some(k) = k {
                    let from = self.colours_shown(k, cx);
                    self.list_motion.colours.insert(k, (now, from, opening));
                }
            }
            self.palette_open = key;
        }
        cx.notify();
    }

    /// How much of `key`'s colours shows, 0 to 1.
    fn colours_shown(&self, key: CalendarKey, cx: &App) -> f32 {
        let settled = if self.palette_open == Some(key) {
            1.0
        } else {
            0.0
        };
        if !self.animates(cx) {
            return settled;
        }
        self.list_motion
            .colours
            .get(&key)
            .and_then(|&(since, from, opening)| {
                let elapsed = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(since);
                toward(from, if opening { 1.0 } else { 0.0 }, elapsed)
            })
            .unwrap_or(settled)
    }

    /// How far row `key` is off its place, in pixels.
    fn row_off(&self, key: CalendarKey, cx: &App) -> f32 {
        if !self.animates(cx) {
            return 0.0;
        }
        self.list_motion
            .rows
            .get(&key)
            .and_then(|&(since, from)| {
                let elapsed = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(since);
                toward(from, 0.0, elapsed)
            })
            .unwrap_or(0.0)
    }

    /// Drops what has arrived; whether something still moves.
    fn list_moves(&mut self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        let m = &mut self.list_motion;
        m.colours
            .retain(|_, (since, ..)| now.saturating_duration_since(*since) < UNFOLD);
        m.rows
            .retain(|_, (since, _)| now.saturating_duration_since(*since) < UNFOLD);
        self.animates(cx)
            && !(self.list_motion.colours.is_empty() && self.list_motion.rows.is_empty())
    }

    /// The rows as listed now: in the order the drag has them.
    fn listed(&self) -> Vec<&CalendarRow> {
        let mut rows: Vec<&CalendarRow> = self.snapshot.rows.iter().collect();
        if let Some((_, Some(order))) = &self.list_motion.dragged {
            rows.sort_by_key(|r| order.iter().position(|k| *k == r.key).unwrap_or(usize::MAX));
            // A calendar that came in meanwhile still sits with its account.
            let mut accounts: Vec<&str> = Vec::new();
            for r in &self.snapshot.rows {
                if !accounts.contains(&r.account.as_str()) {
                    accounts.push(&r.account);
                }
            }
            rows.sort_by_key(|r| accounts.iter().position(|a| *a == r.account));
        }
        rows
    }

    /// The list is about to be in `order`: the rows that change places set
    /// off from where they are now.
    pub(super) fn rows_move(&mut self, order: &[CalendarKey], cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let before: Vec<CalendarKey> = self.listed().iter().map(|r| r.key).collect();
        for (was, key) in before.iter().enumerate() {
            let Some(is) = order.iter().position(|k| k == key) else {
                continue;
            };
            if was != is {
                let from = self.row_off(*key, cx) + (was as f32 - is as f32) * LIST_ROW_PX;
                self.list_motion.rows.insert(*key, (now, from));
            }
        }
    }

    /// The mouse carries `key` over the list at window height `y`: the rows
    /// make room for it among its account's.
    fn drag_calendar(&mut self, key: CalendarKey, account: &str, y: f32, cx: &mut Context<Self>) {
        let Some(top) = self.list_motion.tops.get(account).copied() else {
            return;
        };
        if self
            .list_motion
            .dragged
            .as_ref()
            .is_none_or(|(k, _)| *k != key)
        {
            self.list_motion.dragged = Some((key, None));
            self.confirm_unpin = None;
            self.selection.clear();
            self.set_palette(None, cx);
        }
        let to = ((y - top) / LIST_ROW_PX).floor().max(0.0) as usize;
        let rows: Vec<(CalendarKey, String)> = self
            .listed()
            .iter()
            .map(|r| (r.key, r.account.clone()))
            .collect();
        if let Some(order) = place_within_account(&rows, key, to) {
            self.rows_move(&order, cx);
            self.list_motion.dragged = Some((key, Some(order)));
        }
        cx.notify();
    }

    /// Dropped on the list: the order under the mouse stays.
    fn drop_calendar(&mut self, cx: &mut Context<Self>) {
        if let Some((_, Some(_))) = &self.list_motion.dragged {
            // As listed, so a calendar that came in meanwhile is in it.
            let order: Vec<CalendarKey> = self.listed().iter().map(|r| r.key).collect();
            let stored: Vec<CalendarKey> = self.snapshot.rows.iter().map(|r| r.key).collect();
            self.list_motion.dragged = None;
            if order != stored {
                self.change_calendar(CalendarChange::Order(order), cx);
            }
        }
        self.list_motion.dragged = None;
        cx.notify();
    }

    /// The drag ended anywhere else: the rows go back.
    fn end_lost_drag(&mut self, cx: &mut Context<Self>) {
        if self.list_motion.dragged.is_some() && !cx.has_active_drag() {
            let stored: Vec<CalendarKey> = self.snapshot.rows.iter().map(|r| r.key).collect();
            self.rows_move(&stored, cx);
            self.list_motion.dragged = None;
        }
    }
}

/// The sidebar as a view of its own, so that a frame that changes nothing in
/// it (the hours scroll, an event is dragged, a card opens) draws it again
/// from what GPUI kept of the last one: no layout, no painting. What it
/// shows is all in [`Shown`]; whatever it draws that is not there would
/// go stale.
pub struct SidebarView {
    owner: WeakEntity<CalendarView>,
    /// How often it was drawn anew.
    pub drawn: usize,
}

impl SidebarView {
    pub fn new(owner: WeakEntity<CalendarView>) -> Self {
        Self { owner, drawn: 0 }
    }
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn += 1;
        self.owner
            .update(cx, |v, cx| render(v, window, cx).into_any_element())
            .unwrap_or_else(|_| div().into_any_element())
    }
}

/// Everything the sidebar draws from.
#[derive(PartialEq)]
pub struct Shown {
    period: Period,
    month: Option<Date>,
    today: Date,
    theme: calzero::view::prefs::Theme,
    rows: Vec<CalendarRow>,
    /// The accounts to sign in again.
    signed_out: Vec<String>,
    /// The out of offices the palms are for.
    aways: Vec<calzero::view::occurrence::Occurrence>,
    /// The people's names and photos.
    faces: Vec<(Option<String>, Option<std::path::PathBuf>)>,
    focused: bool,
    selected: Option<CalendarKey>,
    hovered: Option<CalendarKey>,
    palette: Option<CalendarKey>,
    confirm: Option<CalendarKey>,
}

impl CalendarView {
    /// The sidebar, kept from the last frame when nothing in it changed.
    pub(super) fn sidebar(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let shown = Shown {
            period: self.period,
            month: self.mini_month,
            today: self.today,
            theme: self.prefs.theme,
            rows: self.snapshot.rows.clone(),
            signed_out: self
                .status
                .accounts
                .iter()
                .filter(|(_, s)| matches!(s, AccountState::NeedsSignIn))
                .map(|(a, _)| a.clone())
                .collect(),
            aways: self.aways().cloned().collect(),
            faces: self
                .snapshot
                .rows
                .iter()
                .filter_map(|r| self.people.faces.known.get(r.person.as_deref()?))
                .map(|f| (f.name.clone(), f.photo.clone()))
                .collect(),
            focused: self.list_focus.is_focused(window),
            selected: self.selected_calendar,
            hovered: self.hovered_calendar,
            palette: self.palette_open,
            confirm: self.confirm_unpin,
        };
        let same = self.sidebar_was.as_ref() == Some(&shown);
        let still = same
            && self.sidebar_px() >= style::SIDEBAR_PX
            && self.list_motion.dragged.is_none()
            && !self.list_moves(cx);
        self.sidebar_was = Some(shown);
        let view = AnyView::from(self.sidebar_view.clone());
        if still {
            let style = StyleRefinement::default()
                .w(px(style::SIDEBAR_PX))
                .h_full()
                .flex_none();
            view.cached(style).into_any_element()
        } else {
            view.into_any_element()
        }
    }
}

const DAY_CELL_PX: f32 = 28.0;

pub fn render(
    view: &mut CalendarView,
    window: &mut Window,
    cx: &mut Context<CalendarView>,
) -> impl IntoElement {
    let p = palette();
    view.end_lost_drag(cx);
    if view.list_moves(cx) {
        window.request_animation_frame();
    }
    let list_focused = view.list_focus.is_focused(window);
    div()
        .id("sidebar")
        .key_context(LIST_CONTEXT)
        .track_focus(&view.list_focus)
        // The mouse does not take the keyboard into the list (only `Tab`
        // does): a click on a calendar or a day leaves the grid's keys
        // working. Runs before the focus transfer GPUI registers for
        // `track_focus` (bubble listeners run last-registered first).
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .flex_none()
        .w(px(style::SIDEBAR_PX))
        .h_full()
        .overflow_y_scroll()
        .border_r_1()
        .border_color(p.border)
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_3()
        .child(mini_month(view, &p, cx))
        .child(calendar_list(view, &p, list_focused, cx))
        .child(
            div()
                .id("accounts")
                .px_1()
                .h(px(24.0))
                .flex()
                .items_center()
                .rounded(px(style::RADIUS_PX))
                .text_color(p.faint)
                .cursor_pointer()
                .hover(|e| e.bg(p.hover))
                .on_click(cx.listener(|v, _, w, cx| v.open_accounts(w, cx)))
                .child("Accounts… (A)"),
        )
}

fn mini_month(view: &CalendarView, p: &Palette, cx: &mut Context<CalendarView>) -> Div {
    let month = view.mini_month.unwrap_or(match view.period.kind() {
        ViewKind::Month => view.period.start(),
        _ => view.period.start().first_of_month(),
    });
    let grid = Period::containing(ViewKind::Month, month, view.period.week_start());
    let (first, end) = (view.period.first_day(), view.period.end_day());
    let in_view = |d: Date| first <= d && d < end && view.period.hidden().shows(d);
    let header = div()
        .flex()
        .items_center()
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(month.strftime("%B %Y").to_string()),
        )
        .child(arrow(
            "mini-prev",
            "‹",
            p,
            cx.listener(move |v, _, _, cx| {
                v.mini_month = month.checked_sub(1.month()).ok();
                cx.notify();
            }),
        ))
        .child(arrow(
            "mini-next",
            "›",
            p,
            cx.listener(move |v, _, _, cx| {
                v.mini_month = month.checked_add(1.month()).ok();
                cx.notify();
            }),
        ));
    let weekdays = div().flex().children(
        grid.weeks()
            .first()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|d| {
                // Each column takes a seventh of the sidebar, so the week
                // spans its whole width and Sunday sits under the `›`.
                div()
                    .flex_1()
                    .text_center()
                    .text_size(px(style::TEXT_HINT_PX))
                    .text_color(p.muted)
                    .child(
                        d.strftime("%a")
                            .to_string()
                            .chars()
                            .take(2)
                            .collect::<String>(),
                    )
            }),
    );
    let weeks = grid.weeks().into_iter().enumerate().map(|(w, week)| {
        div()
            .flex()
            .children(week.into_iter().enumerate().map(|(i, d)| {
                let today = d == view.today;
                let shown = in_view(d);
                let day = div()
                    .id(("mini-day", w * 7 + i))
                    .w(px(DAY_CELL_PX))
                    .h(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .text_size(px(style::TEXT_SMALL_PX))
                    .cursor_pointer()
                    .text_color(if grid.contains(d) {
                        p.foreground
                    } else {
                        p.muted
                    })
                    .when(shown, |e| e.bg(p.selection))
                    .when(today, |e| e.bg(p.today).text_color(gpui_kit::white()))
                    .hover(|e| e.bg(p.hover))
                    .on_click(cx.listener(move |v, _, _, cx| v.go_to_day(d, cx)))
                    .child(d.day().to_string());
                // The day keeps its round shape, centred in a column as
                // wide as its weekday's above.
                div().flex_1().flex().justify_center().child(day)
            }))
    });
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(header)
        .child(weekdays)
        .children(weeks)
}

fn arrow(
    id: &'static str,
    label: &'static str,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(22.0))
        .text_center()
        .rounded(px(style::RADIUS_PX))
        .cursor_pointer()
        .text_color(p.muted)
        .hover(|e| e.bg(p.hover))
        .on_click(on_click)
        .child(label)
}

fn calendar_list(
    view: &CalendarView,
    p: &Palette,
    list_focused: bool,
    cx: &mut Context<CalendarView>,
) -> Div {
    let mut list = div()
        .id("calendar-list")
        .flex()
        .flex_col()
        .on_drag_move(cx.listener(|v, e: &DragMoveEvent<DraggedCalendar>, _, cx| {
            let (key, account) = {
                let d = e.drag(cx);
                (d.key, d.account.clone())
            };
            if e.bounds.contains(&e.event.position) {
                v.drag_calendar(key, &account, f32::from(e.event.position.y), cx);
            }
        }))
        .on_drop(cx.listener(|v, _: &DraggedCalendar, _, cx| v.drop_calendar(cx)));
    let dragged = view.list_motion.dragged.as_ref().map(|(k, _)| *k);
    let mut account: Option<&str> = None;
    for (i, row) in view.listed().into_iter().enumerate() {
        if account != Some(row.account.as_str()) {
            account = Some(row.account.as_str());
            let needs_sign_in = matches!(
                view.status.accounts.get(&row.account),
                Some(AccountState::NeedsSignIn)
            );
            list = list.child(
                div()
                    .id(("account", i))
                    .px_1()
                    .pt_2()
                    .pb_1()
                    .flex()
                    .gap_1()
                    .text_size(px(style::TEXT_SMALL_PX))
                    .text_color(p.faint)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, w, cx| v.open_accounts(w, cx)))
                    .relative()
                    .child({
                        let (rows, account) = (cx.entity().downgrade(), row.account.clone());
                        canvas(
                            move |bounds, _, cx| {
                                let top = f32::from(bounds.bottom());
                                rows.update(cx, |v, _| v.list_motion.tops.insert(account, top))
                                    .ok();
                            },
                            |_, _, _, _| (),
                        )
                        .absolute()
                        .inset_0()
                    })
                    .items_center()
                    .child(div().min_w_0().truncate().child(row.account.clone()))
                    // Out of office: the palm, and the cross that ends it.
                    .when_some(view.away_of(&row.account).cloned(), |e, set| {
                        e.child(
                            div()
                                .id(("account-away", i))
                                .debug_selector(move || format!("account-away-{i}"))
                                .flex_none()
                                .child("🌴")
                                .on_click(cx.listener(|v, _, w, cx| {
                                    cx.stop_propagation();
                                    v.open_settings_at(
                                        calzero::view::settings::Section::Away,
                                        w,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            div()
                                .id(("account-away-off", i))
                                .debug_selector(move || format!("account-away-off-{i}"))
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(style::TEXT_TITLE_PX))
                                .rounded(px(style::RADIUS_PX))
                                .hover(|e| e.bg(p.hover).text_color(p.foreground))
                                .child("✕")
                                .on_click(cx.listener(move |v, e: &ClickEvent, w, cx| {
                                    cx.stop_propagation();
                                    if e.click_count() == 1 {
                                        v.remove_away(set.clone(), w, cx);
                                    }
                                })),
                        )
                    })
                    .when(needs_sign_in, |e| {
                        e.child(div().text_color(p.warning).child("· sign in again"))
                    }),
            );
        }
        let key = row.key;
        let selected = list_focused && view.selected_calendar == Some(key);
        let color = style::color(row.color, p.fallback_event);
        // The dot is the calendar's colour; pressing it chooses another.
        // A hidden calendar's is a quiet ring.
        let dot = div()
            .id(("calendar-dot", i))
            .debug_selector(move || format!("calendar-dot-{i}"))
            .flex_none()
            .size(px(18.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .hover(|e| e.bg(p.selection))
            .on_click(cx.listener(move |v, _, _, cx| {
                v.selection.clear();
                v.selected_calendar = Some(key);
                v.toggle_palette(key, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .size(px(style::DOT_PX))
                    .rounded_full()
                    .map(|e| match row.shown {
                        true => e.bg(color),
                        false => e.border_1().border_color(color).opacity(0.6),
                    }),
            );
        let group = SharedString::from(format!("calendar-row-{i}"));
        // While its removal is asked about, the row shows that alone.
        let confirming = row.can_unpin && view.confirm_unpin == Some(key);
        let tool = |id: &'static str, icon: &'static str| {
            widgets::icon_square(icon, p.selection, p)
                .id((id, i))
                .debug_selector(move || format!("{id}-{i}"))
                // The press is the tool's: the row neither drags nor takes
                // it for its own, which would end its hover.
                .on_mouse_down(MouseButton::Left, |_, w, cx| {
                    w.prevent_default();
                    cx.stop_propagation();
                })
        };
        let eye = tool("calendar-eye", if row.shown { "eye" } else { "eye-off" }).on_click(
            cx.listener(move |v, _, _, cx| {
                v.toggle_calendar_shown(key, cx);
                cx.stop_propagation();
            }),
        );
        let more = tool("calendar-more", "ellipsis").on_click(cx.listener(
            move |v, e: &ClickEvent, w, cx| {
                v.open_calendar_menu(key, e.position() + point(px(0.0), px(10.0)), w, cx);
                cx.stop_propagation();
            },
        ));
        let remove = confirming.then(|| {
            div()
                .id(("calendar-remove", i))
                .debug_selector(move || format!("calendar-remove-{i}"))
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .px_1()
                .rounded(px(style::RADIUS_PX))
                .text_size(px(style::TEXT_HINT_PX))
                .text_color(p.warning)
                .cursor_pointer()
                .hover(|e| e.bg(p.selection))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.selection.clear();
                    v.unpin_calendar(key, cx);
                    cx.stop_propagation();
                }))
                .child("Remove?")
                .child(super::panel::icon("trash", p.warning))
        });
        let rows = cx.entity().downgrade();
        let place = canvas(
            move |bounds, _, cx| {
                let at = bounds.origin + point(px(20.0), bounds.size.height + px(2.0));
                rows.update(cx, |v, _| v.calendar_rows.insert(key, at)).ok();
            },
            |_, _, _, _| (),
        )
        .absolute()
        .inset_0();
        let known = row
            .person
            .as_deref()
            .and_then(|email| view.people.faces.known.get(email));
        let face = row.person.as_deref().map(|email| {
            super::panel::portrait(
                known.and_then(|f| f.name.as_deref()),
                email,
                known.and_then(|f| f.photo.as_deref()),
                16.0,
            )
        });
        // A person's calendar is titled with their address unless renamed:
        // their name reads better.
        let name = match (row.person.as_deref(), known.and_then(|f| f.name.clone())) {
            (Some(email), Some(person)) if row.name.eq_ignore_ascii_case(email) => person,
            _ => row.name.clone(),
        };
        let item = div()
            .id(("calendar", i))
            .debug_selector(move || format!("calendar-row-{i}"))
            .group(group.clone())
            .on_hover(cx.listener(move |v, over: &bool, _, cx| {
                if *over {
                    v.hovered_calendar = Some(key);
                } else if v.hovered_calendar == Some(key) {
                    v.hovered_calendar = None;
                }
                cx.notify();
            }))
            .flex()
            .items_center()
            .gap_2()
            .px_1()
            .h(px(LIST_ROW_PX))
            .flex_none()
            .rounded(px(style::RADIUS_PX))
            .relative()
            .top(px(view.row_off(key, cx)))
            // The one dragged leaves a faint print in its place.
            .when(dragged == Some(key), |e| e.opacity(0.35))
            .on_drag(
                DraggedCalendar {
                    key,
                    account: row.account.clone(),
                    name: name.clone(),
                    color,
                },
                |d, _, _, cx| {
                    let (name, color) = (d.name.clone(), d.color);
                    cx.new(|_| DragGhost { name, color })
                },
            )
            .when(selected, |e| e.bg(p.selection))
            .hover(|e| e.bg(p.hover))
            .on_click(cx.listener(move |v, _, _, cx| {
                v.confirm_unpin = None;
                // The keyboard stays in the grid: a `Del` meant for this
                // calendar must not delete the events selected there.
                v.selection.clear();
                v.selected_calendar = Some(key);
                v.set_palette(None, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                    v.open_calendar_menu(key, e.position, w, cx);
                    cx.stop_propagation();
                }),
            )
            .child(place)
            .child(dot)
            .children(face)
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(if row.shown { p.muted } else { p.faint })
                    .group_hover(group, |e| e.text_color(p.foreground))
                    .child(name),
            )
            .when(row.is_default, |e| {
                e.child(
                    div()
                        .text_size(px(style::TEXT_HINT_PX))
                        .text_color(p.faint)
                        .child("default"),
                )
            })
            // Only under the mouse: a long name has the whole row otherwise.
            .when(
                !confirming && dragged.is_none() && view.hovered_calendar == Some(key),
                |e| e.child(eye).child(more),
            )
            .children(remove);
        list = list.child(item);
        let shown = view.colours_shown(key, cx);
        if shown > 0.0 || view.palette_open == Some(key) {
            let height = view.list_motion.heights.get(&key).copied();
            list = list.child(
                div()
                    .flex_none()
                    .overflow_hidden()
                    // Whole, it is as high as it is.
                    .when(shown < 1.0, |e| {
                        e.h(px(height.unwrap_or(COLOURS_PX) * shown))
                    })
                    .child(palette_row(
                        i,
                        key,
                        row.color_override.as_deref(),
                        shown,
                        p,
                        cx,
                    )),
            );
        }
    }
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .px_1()
                .text_size(px(style::TEXT_SMALL_PX))
                .text_color(p.muted)
                .child("Calendars"),
        )
        .child(list)
}

/// The colour choices for one calendar: Google's palette, and its own
/// colour back when it has an override.
fn palette_row(
    i: usize,
    key: calzero::store::CalendarKey,
    chosen: Option<&str>,
    shown: f32,
    p: &Palette,
    cx: &mut Context<CalendarView>,
) -> Div {
    let rows = cx.entity().downgrade();
    let measure = canvas(
        move |bounds, _, cx| {
            let h = f32::from(bounds.size.height);
            rows.update(cx, |v, _| v.list_motion.heights.insert(key, h))
                .ok();
        },
        |_, _, _, _| (),
    )
    .absolute()
    .inset_0();
    div()
        .relative()
        .flex_none()
        .child(measure)
        .flex()
        .flex_wrap()
        .gap_1()
        .pl(px(22.0))
        .py_1()
        .children(CALENDAR_PALETTE.iter().enumerate().map(|(j, hex)| {
            let color = style::color(Rgb::parse(hex), p.fallback_event);
            div()
                .id(("palette", i * 100 + j))
                .size(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(16.0 * dot_shown(j, CALENDAR_PALETTE.len(), shown)))
                        .rounded_full()
                        .when(chosen.is_some_and(|c| c.eq_ignore_ascii_case(hex)), |e| {
                            e.border_2().border_color(p.foreground)
                        })
                        .bg(color),
                )
                .cursor_pointer()
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.set_calendar_color(key, Some((*hex).to_owned()), cx);
                    v.set_palette(None, cx);
                }))
        }))
        .when(chosen.is_some(), |e| {
            e.child(
                div()
                    .id(("palette-reset", i))
                    .px_1()
                    .text_size(px(style::TEXT_HINT_PX))
                    .text_color(p.muted)
                    .cursor_pointer()
                    .hover(|e| e.text_color(p.foreground))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.set_calendar_color(key, None, cx);
                        v.set_palette(None, cx);
                    }))
                    .child("Google's colour"),
            )
        })
}
