//! 状態の計算。状態は保存せず、毎回この純粋関数で計算し直す。

use chrono::{DateTime, TimeDelta, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 脈あり。
    Alive {
        last: DateTime<Utc>,
        warn_at: DateTime<Utc>,
    },
    /// 脈が `warn_after` 以上途絶えている。
    Warning {
        last: DateTime<Utc>,
        warn_at: DateTime<Utc>,
    },
    /// 有効な脈が一つも無い。判断の起点が無いので、途絶とは数えない。
    Unknown,
}

pub fn evaluate(warn_after: TimeDelta, pulses: &[DateTime<Utc>], now: DateTime<Utc>) -> State {
    let Some(&last) = pulses.iter().max() else {
        return State::Unknown;
    };
    let Some(warn_at) = last.checked_add_signed(warn_after) else {
        return State::Unknown;
    };
    if now < warn_at {
        State::Alive { last, warn_at }
    } else {
        State::Warning { last, warn_at }
    }
}
