//! 状態の計算。状態は保存せず、毎回この純粋関数で計算し直す。

use chrono::{DateTime, TimeDelta, Utc};

/// 警告の Issue の作成時刻（サーバー）が、`warn_at`（見張りの時計で判断）より
/// この秒数まで早くても、いまの途絶への警告とみなす。時計の小さなずれを吸収する。
pub const CLOCK_TOLERANCE_SECONDS: i64 = 60;

/// いま数えている警告の Issue。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Warned {
    /// 作成時刻（サーバーの記録）。猶予の起点。
    pub opened_at: DateTime<Utc>,
    /// この時刻から発動（予行）。
    pub trigger_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 脈あり。
    Alive {
        last: DateTime<Utc>,
        warn_at: DateTime<Utc>,
    },
    /// 脈が `warn_after` 以上途絶えている。`warned` が無ければ、警告の Issue がまだ無い。
    Warning {
        last: DateTime<Utc>,
        warn_at: DateTime<Utc>,
        warned: Option<Warned>,
    },
    /// 警告の Issue の作成から `grace` が過ぎた。試作では記録するだけ。
    Triggered {
        last: DateTime<Utc>,
        warn_at: DateTime<Utc>,
        warned: Warned,
    },
    /// 有効な脈が一つも無い。判断の起点が無いので、途絶とは数えない。
    Unknown,
}

/// その警告が、いまの途絶に対するものか。最後の脈より前の警告や、
/// 期間が延びる前に開いた警告は、猶予の起点にしない。
pub fn is_current_warning(
    opened_at: DateTime<Utc>,
    last: DateTime<Utc>,
    warn_at: DateTime<Utc>,
) -> bool {
    opened_at > last && opened_at >= warn_at - TimeDelta::seconds(CLOCK_TOLERANCE_SECONDS)
}

/// `warnings` は、見張り自身が開いた警告の Issue の作成時刻。
/// 複数あれば新しい方（発動が遅くなる方）を起点にする。
pub fn evaluate(
    warn_after: TimeDelta,
    grace: TimeDelta,
    pulses: &[DateTime<Utc>],
    warnings: &[DateTime<Utc>],
    now: DateTime<Utc>,
) -> State {
    let Some(&last) = pulses.iter().max() else {
        return State::Unknown;
    };
    let Some(warn_at) = last.checked_add_signed(warn_after) else {
        return State::Unknown;
    };
    if now < warn_at {
        return State::Alive { last, warn_at };
    }
    let warned = warnings
        .iter()
        .copied()
        .filter(|&opened_at| is_current_warning(opened_at, last, warn_at))
        .max()
        .and_then(|opened_at| {
            let trigger_at = opened_at.checked_add_signed(grace)?;
            Some(Warned {
                opened_at,
                trigger_at,
            })
        });
    match warned {
        Some(warned) if now >= warned.trigger_at => State::Triggered {
            last,
            warn_at,
            warned,
        },
        _ => State::Warning {
            last,
            warn_at,
            warned,
        },
    }
}
