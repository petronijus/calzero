//! Copies of events: `Ctrl+D` duplicates the selected events in place,
//! an `Alt`-drag where it ends; `Ctrl+C` and `Ctrl+X` keep them, `Ctrl+V`
//! puts copies at the time under the mouse (the earliest one there, the
//! others as far from it as they were). `Ctrl+X` deletes the originals
//! as `Delete` does, with its undo window.
//!
//! A copy is a new event with the original's content and no guests or
//! conferencing (`calzero::view::edit::duplicate_body`): it never invites
//! anyone. It goes to the original's calendar when the account may write
//! there, else to the default calendar. The original's stored JSON is read
//! off the UI thread first. `Ctrl+Z` deletes the copies again.

use calzero::event::EventTime;
use calzero::store::CalendarKey;
use calzero::sync::poller::WriteOp;
use calzero::view::edit;
use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use gpui_kit::*;
use jiff::civil::Date;
use serde_json::{Value, json};

use super::calendar::CalendarView;
use super::edit::{Planned, Shown, title_of};

impl CalendarView {
    /// `Ctrl+D`: the selected events again, at the same times.
    pub(super) fn duplicate_selected(&mut self, cx: &mut Context<Self>) {
        let moves: Vec<(EventKey, EventTime)> = self
            .selection
            .keys()
            .iter()
            .filter_map(|k| Some((k.clone(), self.shown(k)?.time)))
            .collect();
        self.duplicate_to(moves, cx);
    }

    /// Copies of the events `moves` names, at the times it gives them.
    pub(super) fn duplicate_to(
        &mut self,
        moves: Vec<(EventKey, EventTime)>,
        cx: &mut Context<Self>,
    ) {
        let kept: Vec<Occurrence> = moves.iter().filter_map(|(k, _)| self.shown(k)).collect();
        self.duplicate_kept(kept, moves, cx);
    }

    /// One copy of `o` (its JSON `raw`) at `time`; adds the write that
    /// takes it back to `undo`.
    fn insert_copy(
        &mut self,
        o: &Occurrence,
        raw: &Value,
        time: EventTime,
        undo: &mut Vec<Planned>,
        cx: &mut Context<Self>,
    ) -> Option<EventKey> {
        let calendar = if self.row(o.cal).is_some_and(|r| r.can_write) {
            o.cal
        } else {
            self.default_calendar()?
        };
        let zone = self.row(calendar).and_then(|r| r.time_zone.clone());
        let body = edit::duplicate_body(raw, &time, zone.as_deref());
        let title = o.summary.clone().unwrap_or_default();
        let id = self.send_insert(
            calendar,
            body,
            time,
            title,
            calzero::google::write::SendUpdates::None,
            cx,
        )?;
        undo.push(Planned {
            key: EventKey {
                cal: calendar,
                id: id.clone(),
            },
            cal: calendar,
            event_id: id.clone(),
            op: WriteOp::Delete {
                etag: None,
                gone: json!({"id": id, "status": "cancelled"}),
            },
            shown: Shown::Removed,
            title: title_of(o),
        });
        Some(EventKey { cal: calendar, id })
    }

    /// `Ctrl+C`: the selected events are kept for `Ctrl+V`.
    pub(super) fn copy_selected(&mut self, cx: &mut Context<Self>) {
        self.clipboard = self
            .selection
            .keys()
            .iter()
            .filter_map(|k| self.shown(k))
            .collect();
        if !self.clipboard.is_empty() {
            self.status.notice = Some(match self.clipboard.as_slice() {
                [one] => format!("Copied {} · Ctrl+V puts it under the mouse", title_of(one)),
                many => format!(
                    "Copied {} events · Ctrl+V puts them under the mouse",
                    many.len()
                ),
            });
            cx.notify();
        }
    }

    /// `Ctrl+X`: kept for `Ctrl+V`, and deleted (with the undo window).
    pub(super) fn cut_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_selected(cx);
        self.delete_selected(false, window, cx);
    }

    /// The day view, a week or a few days: not the month, nor the agenda.
    pub(super) fn shows_hours(&self) -> bool {
        !self.agenda && self.period.kind().is_time_grid()
    }

    /// The day and exact minute under the mouse, if they are in sight: on
    /// the hours, or, for the day of an all-day event, above them too.
    fn pointed_at(&self, all_day: bool) -> Option<(Date, f64)> {
        let at = self.cursor.filter(|_| self.shows_hours())?;
        let mut sight = self.scroll.bounds();
        if all_day {
            let bottom = sight.bottom();
            sight.origin.y = self.days_top();
            sight.size.height = bottom - sight.origin.y;
        }
        self.minute_at_point(at).filter(|_| sight.contains(&at))
    }

    /// `Ctrl+V`: copies of the kept events, the earliest at the time
    /// under the mouse (its day for all-day events).
    pub(super) fn paste(&mut self, cx: &mut Context<Self>) {
        let first = self.clipboard.iter().min_by_key(|o| o.start(&self.zone));
        let all_day = first.is_some_and(|o| matches!(o.time, EventTime::AllDay { .. }));
        let Some((day, minute)) = self.pointed_at(all_day) else {
            self.status.notice = Some(if self.shows_hours() {
                "Point at the time to paste at".into()
            } else {
                "Paste in a view with hours, at the time under the mouse".into()
            });
            cx.notify();
            return;
        };
        let Some(first) = first else {
            return;
        };
        let slot = (minute as i64).div_euclid(calzero::view::create::SNAP_MINUTES)
            * calzero::view::create::SNAP_MINUTES;
        let Some(at) = day
            .at((slot / 60) as i8, (slot % 60) as i8, 0, 0)
            .to_zoned(self.zone.clone())
            .ok()
            .map(|z| z.timestamp())
        else {
            return;
        };
        let shift = match &first.time {
            EventTime::Timed { start, .. } => edit::WallShift::between(*start, at, &self.zone),
            EventTime::AllDay { start, .. } => edit::WallShift::between_days(*start, day),
        };
        let zone = self.zone.clone();
        let moves: Vec<(EventKey, EventTime)> = self
            .clipboard
            .iter()
            .filter_map(|o| Some((EventKey::of(o), edit::shifted(&o.time, shift, &zone)?)))
            .collect();
        // The originals may be gone (cut): copy from what was kept.
        let kept = self.clipboard.clone();
        self.duplicate_kept(kept, moves, cx);
    }

    /// Copies of the events `kept` (which may no longer be shown) at the
    /// times `moves` gives them; the copies become the selection. The
    /// originals' JSON is read off the UI thread first.
    fn duplicate_kept(
        &mut self,
        kept: Vec<Occurrence>,
        moves: Vec<(EventKey, EventTime)>,
        cx: &mut Context<Self>,
    ) {
        let Some(library) = self.library.clone() else {
            return;
        };
        let originals: Vec<(Occurrence, EventTime)> = kept
            .into_iter()
            .filter_map(|o| {
                let t = moves.iter().find(|(k, _)| k.is(&o))?.1.clone();
                Some((o, t))
            })
            .collect();
        let wanted: Vec<(CalendarKey, String, String)> = originals
            .iter()
            .map(|(o, _)| (o.cal, o.id.clone(), o.master_id.clone().unwrap_or_default()))
            .collect();
        let task = cx.spawn(async move |this, cx| {
            let raws = cx
                .background_executor()
                .spawn(async move {
                    wanted
                        .into_iter()
                        .map(|(cal, id, master)| library.raw_of(cal, &id, Some(&master)))
                        .collect::<Vec<Option<Value>>>()
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                let since = v.next_request;
                let mut undo = Vec::new();
                let mut made = Vec::new();
                for ((o, time), raw) in originals.into_iter().zip(raws) {
                    let raw = raw.unwrap_or_else(|| json!({"summary": o.summary}));
                    if let Some(key) = v.insert_copy(&o, &raw, time, &mut undo, cx) {
                        made.push(key);
                    }
                }
                v.push_undo(undo, since, calzero::google::write::SendUpdates::None);
                if !made.is_empty() {
                    v.selection.set(made);
                }
                cx.notify();
            });
        });
        self._series_tasks.push(task);
    }
}
