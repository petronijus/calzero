//! The sidebar's calendar list: moving the selection and reordering, on
//! the rows as they are shown (grouped by account, in the stored order).

use crate::store::CalendarKey;

/// The row after (or before) `selected`, staying at the ends; the first
/// row when nothing is selected.
pub fn step_selection(
    rows: &[CalendarKey],
    selected: Option<CalendarKey>,
    forward: bool,
) -> Option<CalendarKey> {
    let at = selected.and_then(|s| rows.iter().position(|r| *r == s));
    let i = match (at, forward) {
        (None, _) => 0,
        (Some(i), true) => (i + 1).min(rows.len().saturating_sub(1)),
        (Some(i), false) => i.saturating_sub(1),
    };
    rows.get(i).copied()
}

/// The list's order after moving `key` one place up (or down) among the
/// calendars of its own account; `None` when it cannot move (the edge of
/// its account, or not in the list). `rows` are the keys with their
/// accounts, in the shown order.
pub fn move_within_account(
    rows: &[(CalendarKey, String)],
    key: CalendarKey,
    up: bool,
) -> Option<Vec<CalendarKey>> {
    let i = rows.iter().position(|(k, _)| *k == key)?;
    let j = if up { i.checked_sub(1)? } else { i + 1 };
    let neighbour = rows.get(j)?;
    if neighbour.1 != rows[i].1 {
        return None;
    }
    let mut order: Vec<CalendarKey> = rows.iter().map(|(k, _)| *k).collect();
    order.swap(i, j);
    Some(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(n: i64) -> CalendarKey {
        CalendarKey::for_test(n)
    }

    #[test]
    fn the_selection_steps_and_stops_at_the_ends() {
        let rows = [k(1), k(2), k(3)];
        assert_eq!(step_selection(&rows, None, true), Some(k(1)));
        assert_eq!(step_selection(&rows, Some(k(1)), true), Some(k(2)));
        assert_eq!(step_selection(&rows, Some(k(3)), true), Some(k(3)));
        assert_eq!(step_selection(&rows, Some(k(1)), false), Some(k(1)));
        assert_eq!(step_selection(&rows, Some(k(9)), false), Some(k(1)));
        assert_eq!(step_selection(&[], None, true), None);
    }

    #[test]
    fn calendars_move_within_their_account_only() {
        let rows = vec![
            (k(1), "a".to_owned()),
            (k(2), "a".to_owned()),
            (k(3), "b".to_owned()),
        ];
        assert_eq!(
            move_within_account(&rows, k(2), true),
            Some(vec![k(2), k(1), k(3)])
        );
        assert_eq!(
            move_within_account(&rows, k(1), false),
            Some(vec![k(2), k(1), k(3)])
        );
        assert_eq!(
            move_within_account(&rows, k(2), false),
            None,
            "next is another account"
        );
        assert_eq!(move_within_account(&rows, k(1), true), None);
        assert_eq!(move_within_account(&rows, k(3), false), None);
        assert_eq!(move_within_account(&rows, k(7), true), None);
    }
}
