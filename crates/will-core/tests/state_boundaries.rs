//! 状態の境界。時刻は引数で渡す。

use chrono::{DateTime, TimeDelta, Utc};
use will_core::eval::{evaluate, State};

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

#[test]
fn warning_starts_exactly_at_warn_after() {
    let last = at("2026-01-01T00:00:00Z");
    let after = TimeDelta::days(30);
    let warn_at = last + after;
    let state = |offset| evaluate(after, &[last], warn_at + TimeDelta::seconds(offset));
    assert_eq!(state(-1), State::Alive { last, warn_at });
    assert_eq!(state(0), State::Warning { last, warn_at });
    assert_eq!(state(1), State::Warning { last, warn_at });
}

#[test]
fn no_pulse_is_unknown_however_late_it_is() {
    let state = evaluate(TimeDelta::days(1), &[], at("9999-12-31T00:00:00Z"));
    assert_eq!(state, State::Unknown);
}

#[test]
fn the_latest_pulse_counts_regardless_of_order() {
    let old = at("2026-01-01T00:00:00Z");
    let new = at("2026-03-01T00:00:00Z");
    let now = at("2026-03-02T00:00:00Z");
    for pulses in [[old, new], [new, old]] {
        assert!(matches!(
            evaluate(TimeDelta::days(30), &pulses, now),
            State::Alive { last, .. } if last == new
        ));
    }
}

#[test]
fn an_unrepresentable_deadline_is_unknown_not_a_panic() {
    let state = evaluate(
        TimeDelta::days(1),
        &[DateTime::<Utc>::MAX_UTC],
        DateTime::<Utc>::MAX_UTC,
    );
    assert_eq!(state, State::Unknown);
}

#[test]
fn the_deadline_counts_the_leap_day() {
    let last = at("2028-02-28T12:00:00Z");
    let state = evaluate(TimeDelta::days(1), &[last], at("2028-02-29T11:59:59Z"));
    assert!(matches!(
        state,
        State::Alive { warn_at, .. } if warn_at == at("2028-02-29T12:00:00Z")
    ));
}
