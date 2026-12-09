//! 状態の境界。時刻は引数で渡す。

use chrono::{DateTime, TimeDelta, Utc};
use will_core::eval::{evaluate, State, Warned};

const DAY: TimeDelta = TimeDelta::days(1);

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

#[test]
fn warning_starts_exactly_at_warn_after() {
    let last = at("2026-01-01T00:00:00Z");
    let after = TimeDelta::days(30);
    let warn_at = last + after;
    let state = |offset| {
        evaluate(
            after,
            after,
            &[last],
            &[],
            warn_at + TimeDelta::seconds(offset),
        )
    };
    assert_eq!(state(-1), State::Alive { last, warn_at });
    let warning = State::Warning {
        last,
        warn_at,
        warned: None,
    };
    assert_eq!(state(0), warning);
    assert_eq!(state(1), warning);
}

#[test]
fn no_pulse_is_unknown_however_late_it_is() {
    let state = evaluate(DAY, DAY, &[], &[], at("9999-12-31T00:00:00Z"));
    assert_eq!(state, State::Unknown);
}

#[test]
fn the_latest_pulse_counts_regardless_of_order() {
    let old = at("2026-01-01T00:00:00Z");
    let new = at("2026-03-01T00:00:00Z");
    let now = at("2026-03-02T00:00:00Z");
    for pulses in [[old, new], [new, old]] {
        assert!(matches!(
            evaluate(DAY * 30, DAY, &pulses, &[], now),
            State::Alive { last, .. } if last == new
        ));
    }
}

#[test]
fn an_unrepresentable_deadline_is_unknown_not_a_panic() {
    let state = evaluate(
        DAY,
        DAY,
        &[DateTime::<Utc>::MAX_UTC],
        &[],
        DateTime::<Utc>::MAX_UTC,
    );
    assert_eq!(state, State::Unknown);
}

#[test]
fn the_deadline_counts_the_leap_day() {
    let last = at("2028-02-28T12:00:00Z");
    let state = evaluate(DAY, DAY, &[last], &[], at("2028-02-29T11:59:59Z"));
    assert!(matches!(
        state,
        State::Alive { warn_at, .. } if warn_at == at("2028-02-29T12:00:00Z")
    ));
}

#[test]
fn the_grace_counts_from_the_warning_issue_to_the_second() {
    let last = at("2026-01-01T00:00:00Z");
    let warn_at = last + DAY;
    // 見張りが遅れて開いた警告。猶予は warn_at ではなく、ここから数える
    let opened_at = warn_at + DAY * 10;
    let warned = Warned {
        opened_at,
        trigger_at: opened_at + DAY * 7,
    };
    let state = |offset| {
        let now = warned.trigger_at + TimeDelta::seconds(offset);
        evaluate(DAY, DAY * 7, &[last], &[opened_at], now)
    };
    assert_eq!(
        state(-1),
        State::Warning {
            last,
            warn_at,
            warned: Some(warned)
        }
    );
    let triggered = State::Triggered {
        last,
        warn_at,
        warned,
    };
    assert_eq!(state(0), triggered);
    assert_eq!(state(1), triggered);
}

#[test]
fn without_a_warning_issue_it_never_triggers() {
    let last = at("2026-01-01T00:00:00Z");
    let state = evaluate(DAY, DAY, &[last], &[], at("9999-01-01T00:00:00Z"));
    assert!(matches!(state, State::Warning { warned: None, .. }));
}

#[test]
fn a_warning_from_before_the_current_silence_does_not_count() {
    let last = at("2026-03-01T00:00:00Z");
    let warn_at = last + DAY * 30;
    let now = at("2027-01-01T00:00:00Z");
    let state = |opened| evaluate(DAY * 30, DAY, &[last], &[opened], now);
    // 最後の脈より前、期間を延ばす前、時計の許容（60秒）より早いもの
    for opened in [
        at("2026-02-01T00:00:00Z"),
        last,
        last + DAY,
        warn_at - TimeDelta::seconds(61),
    ] {
        assert!(
            matches!(state(opened), State::Warning { warned: None, .. }),
            "{opened}"
        );
    }
    assert!(matches!(
        state(warn_at - TimeDelta::seconds(60)),
        State::Triggered { .. }
    ));
}

#[test]
fn a_pulse_after_the_trigger_brings_it_back() {
    let old = at("2026-01-01T00:00:00Z");
    let opened = old + DAY * 2;
    let new = old + DAY * 10;
    let state = evaluate(DAY, DAY, &[old, new], &[opened], new);
    assert!(matches!(state, State::Alive { last, .. } if last == new));
}

#[test]
fn the_newest_current_warning_is_the_starting_point() {
    let last = at("2026-01-01T00:00:00Z");
    let first = last + DAY * 2;
    let second = last + DAY * 5;
    let now = second + TimeDelta::seconds(1);
    for warnings in [[first, second], [second, first]] {
        assert!(matches!(
            evaluate(DAY, DAY * 3, &[last], &warnings, now),
            State::Warning { warned: Some(w), .. } if w.opened_at == second
        ));
    }
}

#[test]
fn with_a_one_minute_period_a_warning_at_the_pulse_itself_does_not_count() {
    let last = at("2026-01-01T00:00:00Z");
    let minute = TimeDelta::minutes(1);
    // 時計の許容（60秒）が最後の脈まで届いても、脈と同時かそれ以前の警告は数えない
    let state = |offset| {
        let opened = last + TimeDelta::seconds(offset);
        evaluate(minute, minute, &[last], &[opened], last + DAY)
    };
    assert!(matches!(state(-1), State::Warning { warned: None, .. }));
    assert!(matches!(state(0), State::Warning { warned: None, .. }));
    assert!(matches!(state(1), State::Triggered { .. }));
}
