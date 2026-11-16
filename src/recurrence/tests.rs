//! Most cases are the examples of RFC 5545, section 3.8.5.3, whose results
//! the RFC lists (DTSTART in America/New_York).

use super::*;
use jiff::civil::date;

fn new_york() -> TimeZone {
    TimeZone::get("America/New_York").unwrap()
}

/// The first `n` instance starts, as New York wall-clock `YYYY-MM-DD HH:MM`.
fn starts(lines: &[&str], dtstart: &str, n: usize) -> Vec<String> {
    let tz = new_york();
    let local: DateTime = dtstart.parse().unwrap();
    let start = tz.to_ambiguous_timestamp(local).compatible().unwrap();
    let rec = Recurrence::parse(lines).unwrap();
    rec.timed_starts(start, &tz, start, "2010-01-01T00:00:00Z".parse().unwrap())
        .unwrap()
        .into_iter()
        .take(n)
        .map(|t| tz.to_datetime(t).strftime("%Y-%m-%d %H:%M").to_string())
        .collect()
}

/// `"1997-09-02 1997-09-03"` at 09:00.
fn at_nine(days: &str) -> Vec<String> {
    days.split_whitespace()
        .map(|d| format!("{d} 09:00"))
        .collect()
}

const NINE: &str = "1997-09-02T09:00";

#[test]
fn daily_for_ten() {
    assert_eq!(
        starts(&["RRULE:FREQ=DAILY;COUNT=10"], NINE, 99),
        at_nine(
            "1997-09-02 1997-09-03 1997-09-04 1997-09-05 1997-09-06 \
             1997-09-07 1997-09-08 1997-09-09 1997-09-10 1997-09-11"
        )
    );
}

#[test]
fn daily_until_stays_on_the_wall_clock_across_dst() {
    let s = starts(&["RRULE:FREQ=DAILY;UNTIL=19971224T000000Z"], NINE, 999);
    assert_eq!(s.len(), 113);
    assert_eq!(s.last().unwrap(), "1997-12-23 09:00");
    // 26 October 1997 ended daylight time in New York; still 09:00.
    assert!(s.contains(&"1997-10-27 09:00".to_owned()));
    assert!(s.iter().all(|x| x.ends_with("09:00")));
}

#[test]
fn every_other_day_and_every_ten_days() {
    assert_eq!(
        starts(&["RRULE:FREQ=DAILY;INTERVAL=2"], NINE, 5),
        at_nine("1997-09-02 1997-09-04 1997-09-06 1997-09-08 1997-09-10")
    );
    assert_eq!(
        starts(&["RRULE:FREQ=DAILY;INTERVAL=10;COUNT=5"], NINE, 99),
        at_nine("1997-09-02 1997-09-12 1997-09-22 1997-10-02 1997-10-12")
    );
}

#[test]
fn every_day_in_january_for_three_years() {
    for rule in [
        "RRULE:FREQ=YEARLY;UNTIL=20000131T140000Z;BYMONTH=1;BYDAY=SU,MO,TU,WE,TH,FR,SA",
        "RRULE:FREQ=DAILY;UNTIL=20000131T140000Z;BYMONTH=1",
    ] {
        let s = starts(&[rule], "1998-01-01T09:00", 999);
        assert_eq!(s.len(), 93, "{rule}");
        assert_eq!(s[31], "1999-01-01 09:00", "{rule}");
        assert_eq!(s.last().unwrap(), "2000-01-31 09:00", "{rule}");
    }
}

#[test]
fn weekly() {
    assert_eq!(
        starts(&["RRULE:FREQ=WEEKLY;COUNT=10"], NINE, 99),
        at_nine(
            "1997-09-02 1997-09-09 1997-09-16 1997-09-23 1997-09-30 \
             1997-10-07 1997-10-14 1997-10-21 1997-10-28 1997-11-04"
        )
    );
    assert_eq!(
        starts(
            &["RRULE:FREQ=WEEKLY;INTERVAL=2;UNTIL=19971224T000000Z;WKST=SU;BYDAY=MO,WE,FR"],
            "1997-09-01T09:00",
            99
        ),
        at_nine(
            "1997-09-01 1997-09-03 1997-09-05 1997-09-15 1997-09-17 1997-09-19 \
             1997-09-29 1997-10-01 1997-10-03 1997-10-13 1997-10-15 1997-10-17 \
             1997-10-27 1997-10-29 1997-10-31 1997-11-10 1997-11-12 1997-11-14 \
             1997-11-24 1997-11-26 1997-11-28 1997-12-08 1997-12-10 1997-12-12 \
             1997-12-22"
        )
    );
    assert_eq!(
        starts(
            &["RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=8;WKST=SU;BYDAY=TU,TH"],
            NINE,
            99
        ),
        at_nine(
            "1997-09-02 1997-09-04 1997-09-16 1997-09-18 \
             1997-09-30 1997-10-02 1997-10-14 1997-10-16"
        )
    );
}

#[test]
fn week_start_changes_which_days_share_a_week() {
    assert_eq!(
        starts(
            &["RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO"],
            "1997-08-05T09:00",
            99
        ),
        at_nine("1997-08-05 1997-08-10 1997-08-19 1997-08-24")
    );
    assert_eq!(
        starts(
            &["RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU"],
            "1997-08-05T09:00",
            99
        ),
        at_nine("1997-08-05 1997-08-17 1997-08-19 1997-08-31")
    );
}

#[test]
fn monthly_by_ordinal_weekday() {
    assert_eq!(
        starts(
            &["RRULE:FREQ=MONTHLY;COUNT=10;BYDAY=1FR"],
            "1997-09-05T09:00",
            99
        ),
        at_nine(
            "1997-09-05 1997-10-03 1997-11-07 1997-12-05 1998-01-02 \
             1998-02-06 1998-03-06 1998-04-03 1998-05-01 1998-06-05"
        )
    );
    assert_eq!(
        starts(
            &["RRULE:FREQ=MONTHLY;INTERVAL=2;COUNT=10;BYDAY=1SU,-1SU"],
            "1997-09-07T09:00",
            99
        ),
        at_nine(
            "1997-09-07 1997-09-28 1997-11-02 1997-11-30 1998-01-04 \
             1998-01-25 1998-03-01 1998-03-29 1998-05-03 1998-05-31"
        )
    );
    assert_eq!(
        starts(
            &["RRULE:FREQ=MONTHLY;COUNT=6;BYDAY=-2MO"],
            "1997-09-22T09:00",
            99
        ),
        at_nine("1997-09-22 1997-10-20 1997-11-17 1997-12-22 1998-01-19 1998-02-16")
    );
}

#[test]
fn monthly_by_month_day() {
    assert_eq!(
        starts(&["RRULE:FREQ=MONTHLY;BYMONTHDAY=-3"], "1997-09-28T09:00", 6),
        at_nine("1997-09-28 1997-10-29 1997-11-28 1997-12-29 1998-01-29 1998-02-26")
    );
    assert_eq!(
        starts(&["RRULE:FREQ=MONTHLY;COUNT=10;BYMONTHDAY=2,15"], NINE, 99),
        at_nine(
            "1997-09-02 1997-09-15 1997-10-02 1997-10-15 1997-11-02 \
             1997-11-15 1997-12-02 1997-12-15 1998-01-02 1998-01-15"
        )
    );
    assert_eq!(
        starts(
            &["RRULE:FREQ=MONTHLY;COUNT=10;BYMONTHDAY=1,-1"],
            "1997-09-30T09:00",
            99
        ),
        at_nine(
            "1997-09-30 1997-10-01 1997-10-31 1997-11-01 1997-11-30 \
             1997-12-01 1997-12-31 1998-01-01 1998-01-31 1998-02-01"
        )
    );
}

#[test]
fn days_that_do_not_exist_are_skipped() {
    assert_eq!(
        starts(
            &["RRULE:FREQ=MONTHLY;BYMONTHDAY=15,30;COUNT=5"],
            "2007-01-15T09:00",
            99
        ),
        at_nine("2007-01-15 2007-01-30 2007-02-15 2007-03-15 2007-03-30")
    );
}

#[test]
fn yearly() {
    assert_eq!(
        starts(
            &["RRULE:FREQ=YEARLY;COUNT=10;BYMONTH=6,7"],
            "1997-06-10T09:00",
            99
        ),
        at_nine(
            "1997-06-10 1997-07-10 1998-06-10 1998-07-10 1999-06-10 \
             1999-07-10 2000-06-10 2000-07-10 2001-06-10 2001-07-10"
        )
    );
    assert_eq!(
        starts(
            &["RRULE:FREQ=YEARLY;INTERVAL=2;COUNT=10;BYMONTH=1,2,3"],
            "1997-03-10T09:00",
            99
        ),
        at_nine(
            "1997-03-10 1999-01-10 1999-02-10 1999-03-10 2001-01-10 \
             2001-02-10 2001-03-10 2003-01-10 2003-02-10 2003-03-10"
        )
    );
    assert_eq!(
        starts(
            &["RRULE:FREQ=YEARLY;INTERVAL=3;COUNT=10;BYYEARDAY=1,100,200"],
            "1997-01-01T09:00",
            99
        ),
        at_nine(
            "1997-01-01 1997-04-10 1997-07-19 2000-01-01 2000-04-09 \
             2000-07-18 2003-01-01 2003-04-10 2003-07-19 2006-01-01"
        )
    );
    assert_eq!(
        starts(
            &["RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=TH"],
            "1997-03-13T09:00",
            11
        ),
        at_nine(
            "1997-03-13 1997-03-20 1997-03-27 1998-03-05 1998-03-12 1998-03-19 \
             1998-03-26 1999-03-04 1999-03-11 1999-03-18 1999-03-25"
        )
    );
}

#[test]
fn yearly_by_week_number_and_by_ordinal_in_the_year() {
    assert_eq!(
        starts(
            &["RRULE:FREQ=YEARLY;BYWEEKNO=20;BYDAY=MO"],
            "1997-05-12T09:00",
            3
        ),
        at_nine("1997-05-12 1998-05-11 1999-05-17")
    );
    assert_eq!(
        starts(&["RRULE:FREQ=YEARLY;BYDAY=20MO"], "1997-05-19T09:00", 3),
        at_nine("1997-05-19 1998-05-18 1999-05-17")
    );
}

#[test]
fn intersections_of_day_rules() {
    // Every Friday the 13th; DTSTART itself is excluded.
    assert_eq!(
        starts(
            &[
                "EXDATE;TZID=America/New_York:19970902T090000",
                "RRULE:FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=13",
            ],
            NINE,
            5
        ),
        at_nine("1998-02-13 1998-03-13 1998-11-13 1999-08-13 2000-10-13")
    );
    // The first Saturday after the first Sunday of the month.
    assert_eq!(
        starts(
            &["RRULE:FREQ=MONTHLY;BYDAY=SA;BYMONTHDAY=7,8,9,10,11,12,13"],
            "1997-09-13T09:00",
            10
        ),
        at_nine(
            "1997-09-13 1997-10-11 1997-11-08 1997-12-13 1998-01-10 \
             1998-02-07 1998-03-07 1998-04-11 1998-05-09 1998-06-13"
        )
    );
    // US presidential election day.
    assert_eq!(
        starts(
            &["RRULE:FREQ=YEARLY;INTERVAL=4;BYMONTH=11;BYDAY=TU;BYMONTHDAY=2,3,4,5,6,7,8"],
            "1996-11-05T09:00",
            3
        ),
        at_nine("1996-11-05 2000-11-07 2004-11-02")
    );
}

#[test]
fn set_positions() {
    assert_eq!(
        starts(
            &["RRULE:FREQ=MONTHLY;COUNT=3;BYDAY=TU,WE,TH;BYSETPOS=3"],
            "1997-09-04T09:00",
            99
        ),
        at_nine("1997-09-04 1997-10-07 1997-11-06")
    );
    assert_eq!(
        starts(
            &["RRULE:FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-2"],
            "1997-09-29T09:00",
            7
        ),
        at_nine("1997-09-29 1997-10-30 1997-11-27 1997-12-30 1998-01-29 1998-02-26 1998-03-30")
    );
}

#[test]
fn sub_daily_frequencies() {
    assert_eq!(
        starts(
            &["RRULE:FREQ=HOURLY;INTERVAL=3;UNTIL=19970902T210000Z"],
            NINE,
            99
        ),
        ["1997-09-02 09:00", "1997-09-02 12:00", "1997-09-02 15:00"]
    );
    assert_eq!(
        starts(&["RRULE:FREQ=MINUTELY;INTERVAL=15;COUNT=6"], NINE, 99),
        [
            "1997-09-02 09:00",
            "1997-09-02 09:15",
            "1997-09-02 09:30",
            "1997-09-02 09:45",
            "1997-09-02 10:00",
            "1997-09-02 10:15"
        ]
    );
    assert_eq!(
        starts(&["RRULE:FREQ=MINUTELY;INTERVAL=90;COUNT=4"], NINE, 99),
        [
            "1997-09-02 09:00",
            "1997-09-02 10:30",
            "1997-09-02 12:00",
            "1997-09-02 13:30"
        ]
    );
    // Every 20 minutes from 9:00 to 16:40, every day.
    let s = starts(
        &["RRULE:FREQ=DAILY;BYHOUR=9,10,11,12,13,14,15,16;BYMINUTE=0,20,40"],
        NINE,
        25,
    );
    assert_eq!(
        &s[..3],
        ["1997-09-02 09:00", "1997-09-02 09:20", "1997-09-02 09:40"]
    );
    assert_eq!(s[23], "1997-09-02 16:40");
    assert_eq!(s[24], "1997-09-03 09:00");
}

// ── beyond the RFC examples ─────────────────────────────────────────────

fn prague() -> TimeZone {
    TimeZone::get("Europe/Prague").unwrap()
}

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

#[test]
fn a_weekly_meeting_keeps_its_wall_clock_time_over_the_dst_change() {
    let rec = Recurrence::parse(&["RRULE:FREQ=WEEKLY;BYDAY=MO"]).unwrap();
    let start = ts("2026-10-19T08:00:00Z"); // 10:00 CEST
    assert_eq!(
        rec.timed_starts(start, &prague(), start, ts("2026-11-03T00:00:00Z"))
            .unwrap(),
        [
            ts("2026-10-19T08:00:00Z"),
            ts("2026-10-26T09:00:00Z"), // 10:00 CET
            ts("2026-11-02T09:00:00Z"),
        ]
    );
}

#[test]
fn the_range_only_trims_the_output_count_still_counts_from_dtstart() {
    let rec = Recurrence::parse(&["RRULE:FREQ=DAILY;COUNT=5"]).unwrap();
    let start = ts("2026-11-01T09:00:00Z");
    assert_eq!(
        rec.timed_starts(
            start,
            &TimeZone::UTC,
            ts("2026-11-04T00:00:00Z"),
            ts("2026-12-01T00:00:00Z")
        )
        .unwrap(),
        [ts("2026-11-04T09:00:00Z"), ts("2026-11-05T09:00:00Z")]
    );
}

#[test]
fn dtstart_is_an_extra_instance_outside_count_like_google() {
    // Created on a Tuesday, repeating on Mondays: Google shows the Tuesday
    // and two Mondays (test calendar, 2026-11-16), so DTSTART takes none
    // of COUNT's slots.
    let rec = Recurrence::parse(&["RRULE:FREQ=WEEKLY;BYDAY=MO;COUNT=2"]).unwrap();
    let start = ts("2026-11-17T09:00:00Z");
    assert_eq!(
        rec.timed_starts(start, &TimeZone::UTC, start, ts("2027-01-01T00:00:00Z"))
            .unwrap(),
        [
            ts("2026-11-17T09:00:00Z"),
            ts("2026-11-23T09:00:00Z"),
            ts("2026-11-30T09:00:00Z"),
        ]
    );
    // The same with UNTIL: the Tuesday, then every Monday up to it.
    let rec = Recurrence::parse(&["RRULE:FREQ=WEEKLY;BYDAY=MO;UNTIL=20261208T225959Z"]).unwrap();
    let start = ts("2026-11-17T13:00:00Z");
    assert_eq!(
        rec.timed_starts(start, &TimeZone::UTC, start, ts("2027-01-01T00:00:00Z"))
            .unwrap(),
        [
            ts("2026-11-17T13:00:00Z"),
            ts("2026-11-23T13:00:00Z"),
            ts("2026-11-30T13:00:00Z"),
            ts("2026-12-07T13:00:00Z"),
        ]
    );
}

#[test]
fn rdate_exdate_and_exrule() {
    let rec = Recurrence::parse(&[
        "RRULE:FREQ=DAILY;COUNT=5",
        "EXDATE:20261103T090000Z",
        "EXDATE;VALUE=DATE:20261104",
        "RDATE;TZID=Europe/Prague:20261110T150000",
        "EXRULE:FREQ=DAILY;INTERVAL=4;COUNT=1",
    ])
    .unwrap();
    let start = ts("2026-11-01T09:00:00Z");
    assert_eq!(
        rec.timed_starts(start, &prague(), start, ts("2026-12-01T00:00:00Z"))
            .unwrap(),
        [
            // 1 November is the EXRULE's only instance.
            ts("2026-11-02T09:00:00Z"),
            ts("2026-11-05T09:00:00Z"),
            ts("2026-11-10T14:00:00Z"),
        ]
    );
}

#[test]
fn all_day_series() {
    let rec = Recurrence::parse(&["RRULE:FREQ=YEARLY"]).unwrap();
    // A birthday on 29 February happens only in leap years.
    assert_eq!(
        rec.all_day_starts(
            date(2024, 2, 29),
            &prague(),
            date(2024, 1, 1),
            date(2033, 1, 1)
        )
        .unwrap(),
        [date(2024, 2, 29), date(2028, 2, 29), date(2032, 2, 29)]
    );

    let rec = Recurrence::parse(&[
        "RRULE:FREQ=WEEKLY;BYDAY=MO,FR;UNTIL=20261120",
        "EXDATE;VALUE=DATE:20261116",
    ])
    .unwrap();
    assert_eq!(
        rec.all_day_starts(
            date(2026, 11, 9),
            &prague(),
            date(2026, 11, 1),
            date(2027, 1, 1)
        )
        .unwrap(),
        [date(2026, 11, 9), date(2026, 11, 13), date(2026, 11, 20)]
    );

    // A UTC UNTIL on an all-day series counts by its UTC date.
    let rec = Recurrence::parse(&["RRULE:FREQ=DAILY;UNTIL=20261103T235959Z"]).unwrap();
    assert_eq!(
        rec.all_day_starts(
            date(2026, 11, 1),
            &prague(),
            date(2026, 11, 1),
            date(2026, 12, 1)
        )
        .unwrap(),
        [date(2026, 11, 1), date(2026, 11, 2), date(2026, 11, 3)]
    );
}

#[test]
fn a_rule_that_never_matches_ends_at_the_horizon() {
    let rec = Recurrence::parse(&["RRULE:FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30"]).unwrap();
    let start = ts("2026-01-30T09:00:00Z");
    assert_eq!(
        rec.timed_starts(start, &TimeZone::UTC, start, ts("2126-01-01T00:00:00Z"))
            .unwrap(),
        [start]
    );
}

#[test]
fn rules_parse_with_their_parts() {
    let r = Rule::parse("FREQ=MONTHLY;INTERVAL=2;BYDAY=+2TU,-1FR,SU;WKST=SU;X-NAME=1").unwrap();
    assert_eq!(r.freq, Frequency::Monthly);
    assert_eq!(r.interval, 2);
    assert_eq!(r.week_start, Weekday::Sunday);
    assert_eq!(
        r.by_day,
        [
            WeekdayNum {
                ordinal: Some(2),
                weekday: Weekday::Tuesday
            },
            WeekdayNum {
                ordinal: Some(-1),
                weekday: Weekday::Friday
            },
            WeekdayNum {
                ordinal: None,
                weekday: Weekday::Sunday
            },
        ]
    );
    assert_eq!(
        Rule::parse("FREQ=DAILY;UNTIL=20261231").unwrap().until,
        Some(Until::Date(date(2026, 12, 31)))
    );
}

#[test]
fn malformed_lines_are_errors_naming_the_line() {
    for (line, needle) in [
        ("RRULE:INTERVAL=2", "FREQ is missing"),
        ("RRULE:FREQ=FORTNIGHTLY", "unknown FREQ"),
        ("RRULE:FREQ=DAILY;INTERVAL=0", "INTERVAL"),
        ("RRULE:FREQ=MONTHLY;BYMONTHDAY=0", "not a number"),
        ("RRULE:FREQ=MONTHLY;BYMONTHDAY=32", "not a number"),
        ("RRULE:FREQ=MONTHLY;BYDAY=0MO", "invalid BYDAY"),
        ("RRULE:FREQ=MONTHLY;BYDAY=1Mö", "invalid BYDAY"),
        ("RRULE:FREQ=DAILY;BYSOMETHING=1", "unknown rule part"),
        ("RRULE:FREQ=DAILY;UNTIL=2026-12-31", "invalid date"),
        (
            "EXDATE;TZID=Mars/Olympus:20261231T100000",
            "unknown time zone",
        ),
        (
            "RDATE;VALUE=PERIOD:19960403T020000Z/19960403T040000Z",
            "PERIOD",
        ),
        ("DTSTART:20261231", "unknown property"),
        ("garbage", "NAME:VALUE"),
    ] {
        let err = Recurrence::parse(&[line]).unwrap_err();
        assert_eq!(err.line, line);
        let text = err.to_string();
        // INTERVAL=0 is reported as the number range.
        let needle = if needle == "INTERVAL" {
            "not a number"
        } else {
            needle
        };
        assert!(text.contains(needle), "{text} should mention {needle}");
    }
}

#[test]
fn day_numbers_round_trip() {
    for d in [
        date(1970, 1, 1),
        date(2000, 2, 29),
        date(1900, 3, 1),
        date(-44, 3, 15),
        date(9999, 12, 31),
        date(-9999, 1, 1),
    ] {
        assert_eq!(from_day_number(day_number(d)), Some(d), "{d}");
    }
    assert_eq!(day_number(date(1970, 1, 1)), 0);
    assert_eq!(weekday_of(day_number(date(2026, 11, 15))), 6, "a Sunday");
    assert_eq!(from_day_number(day_number(date(9999, 12, 31)) + 1), None);
}

#[test]
fn dtstart_in_the_second_half_of_a_dst_fold_is_not_doubled() {
    // 02:30 CET on 25 October 2026, the second 02:30 that night in Prague.
    let rec = Recurrence::parse(&["RRULE:FREQ=DAILY;COUNT=3"]).unwrap();
    let start = ts("2026-10-25T01:30:00Z");
    assert_eq!(
        rec.timed_starts(start, &prague(), start, ts("2026-11-01T00:00:00Z"))
            .unwrap(),
        [
            ts("2026-10-25T01:30:00Z"),
            ts("2026-10-26T01:30:00Z"),
            ts("2026-10-27T01:30:00Z"),
        ]
    );
}

#[test]
fn the_work_follows_the_range_not_the_age_of_the_series() {
    let week = (ts("2026-11-16T00:00:00Z"), ts("2026-11-23T00:00:00Z"));
    // Rules that would walk billions of steps from their DTSTART without
    // the jump to the range (and, sub-daily, over rejected days). Steps
    // are counted, not timed, so the test cannot flake on a busy machine.
    for (rule, start, n, max_steps) in [
        ("RRULE:FREQ=DAILY", "1900-01-01T09:00:00Z", 7, 100),
        (
            "RRULE:FREQ=MINUTELY",
            "1900-01-01T00:00:00Z",
            7 * 1440,
            60_000,
        ),
        (
            "RRULE:FREQ=SECONDLY;BYMONTH=2;BYMONTHDAY=30",
            "2000-01-01T00:00:00Z",
            0,
            100,
        ),
        (
            "RRULE:FREQ=HOURLY;BYDAY=SA",
            "1990-01-01T00:00:00Z",
            24,
            300,
        ),
        (
            "RRULE:FREQ=WEEKLY;INTERVAL=3;BYDAY=MO",
            "1950-01-02T09:00:00Z",
            1,
            100,
        ),
    ] {
        let rec = Recurrence::parse(&[rule]).unwrap();
        let mut budget = Budget::new();
        let got = rec
            .timed_starts_within(ts(start), &TimeZone::UTC, week.0, week.1, &mut budget)
            .unwrap();
        assert_eq!(got.len(), n, "{rule}");
        assert!(
            budget.spent() <= max_steps,
            "{rule}: {} steps",
            budget.spent()
        );
    }
}

#[test]
fn absurd_rules_are_refused_instead_of_freezing() {
    let week = (ts("2026-11-16T00:00:00Z"), ts("2026-11-23T00:00:00Z"));
    for rule in [
        // COUNT forces counting every minute since 1900.
        "RRULE:FREQ=MINUTELY;COUNT=4000000000",
        // 86 400 candidates a day.
        "RRULE:FREQ=DAILY;BYHOUR=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23;\
         BYMINUTE=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,\
         30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59;\
         BYSECOND=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,\
         30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59",
    ] {
        let rec = Recurrence::parse(&[rule]).unwrap();
        assert_eq!(
            rec.timed_starts(ts("1900-01-01T00:00:00Z"), &TimeZone::UTC, week.0, week.1),
            Err(TooComplex),
            "{rule}"
        );
    }
}
