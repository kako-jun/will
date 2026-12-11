//! 手元の git の履歴から、WILL の全版を読む（`--local-store` が git の作業ツリーの時）。
//!
//! 呼ぶのは `inspect::read_only` の許可の一覧にある `git` だけ（引数の配列の完全一致・読み取り専用・
//! 環境固定・時間と出力の上限・プロセスグループごとの停止）。履歴は信用しない入力として読む。
//! 浅い clone・件数や大きさの上限は「未確認」（`Completeness::Incomplete`）にする。

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use will_core::history::{
    Body, Candidate, Completeness, RawHistory, MAX_TOTAL_BYTES, MAX_VERSIONS,
};
use will_core::will::MAX_BYTES;

use crate::error::CliError;
use crate::inspect::{
    call, valid_commit, Exit, Limits, RunError, Runner, HISTORY_FORMAT, HISTORY_MAX_COUNT,
};

const LIST_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(20),
    max_output: 1 << 20,
};
const SMALL_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(20),
    max_output: 1 << 10,
};
/// 1つの版の本文。上限を1バイト超えたら大きすぎると分かる。
const BLOB_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(20),
    max_output: MAX_BYTES + 1,
};

fn unavailable(program: &str, e: &RunError) -> CliError {
    CliError::Unavailable(format!(
        "git で WILL の履歴を読めません: {}",
        match e {
            RunError::NotFound => format!("{program} が見つかりません"),
            RunError::TimedOut => format!("{program} が時間内に終わりませんでした"),
            RunError::TooLarge => format!("{program} の出力が大きすぎます"),
            RunError::Refused => format!("{program} の呼び出しは許可の一覧にありません"),
            RunError::Failed => format!("{program} を実行できませんでした"),
        }
    ))
}

fn git(
    runner: &dyn Runner,
    dir: &Path,
    args: &[&str],
    limits: Limits,
) -> Result<Exit, CliError> {
    call(runner, "git", args, Some(dir), limits).map_err(|e| unavailable("git", &e))
}

/// `dir` の git の履歴から、WILL を変えた commit の全版を、古い順に読む。
pub fn read(runner: &dyn Runner, dir: &Path) -> Result<RawHistory, CliError> {
    let head = git(
        runner,
        dir,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        SMALL_LIMITS,
    )?;
    if head.code != Some(0) {
        return Err(CliError::Unavailable(
            "git の履歴に commit がありません（WILL を commit してください）".into(),
        ));
    }
    let shallow = git(
        runner,
        dir,
        &["rev-parse", "--is-shallow-repository"],
        SMALL_LIMITS,
    )?;
    let shallow = match (shallow.code, String::from_utf8_lossy(&shallow.stdout).trim()) {
        (Some(0), "false") => false,
        (Some(0), "true") => true,
        // 浅いかどうか分からないなら、深いとは仮定しない
        _ => true,
    };
    let list = git(
        runner,
        dir,
        &[
            "log",
            "--first-parent",
            "--no-show-signature",
            "--no-textconv",
            "--no-ext-diff",
            HISTORY_MAX_COUNT,
            HISTORY_FORMAT,
            "HEAD",
            "--",
            "WILL",
        ],
        LIST_LIMITS,
    )?;
    if list.code != Some(0) {
        return Err(CliError::Unavailable(
            "git log が失敗しました（WILL の履歴を読めません）".into(),
        ));
    }
    let text = String::from_utf8_lossy(&list.stdout);
    let mut commits: Vec<(String, Option<DateTime<Utc>>)> = Vec::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let Some((id, time)) = line.split_once('\u{1}') else {
            return Err(CliError::Unavailable(
                "git log の出力を読めません".into(),
            ));
        };
        if !valid_commit(id) {
            return Err(CliError::Unavailable("git log の出力を読めません".into()));
        }
        let time = time
            .parse::<i64>()
            .ok()
            .and_then(|t| DateTime::from_timestamp(t, 0));
        commits.push((id.to_string(), time));
    }
    let mut incomplete: Option<String> = shallow.then(|| {
        "浅い clone で、履歴の一部しか手元にありません（git fetch --unshallow してください）"
            .to_string()
    });
    if commits.len() > MAX_VERSIONS {
        commits.truncate(MAX_VERSIONS);
        incomplete.get_or_insert_with(|| {
            format!("WILL を変えた commit が {MAX_VERSIONS} 件を超えています")
        });
    }

    // 新しい順に読み、合計の大きさに上限を置く
    let mut total = 0usize;
    let mut candidates = Vec::with_capacity(commits.len());
    for (id, time) in commits {
        if total > MAX_TOTAL_BYTES {
            incomplete.get_or_insert_with(|| "WILL の履歴の合計が大きすぎます".to_string());
            break;
        }
        let spec = format!("{id}:WILL");
        let body = match call(
            runner,
            "git",
            &["cat-file", "blob", &spec],
            Some(dir),
            BLOB_LIMITS,
        ) {
            Ok(Exit {
                code: Some(0),
                stdout,
            }) => {
                total += stdout.len();
                match String::from_utf8(stdout) {
                    Ok(t) => Body::Text(t),
                    Err(_) => Body::NotText,
                }
            }
            // その commit に WILL が無い（削除された）
            Ok(_) => Body::Absent,
            Err(RunError::TooLarge) => Body::TooLarge,
            Err(e) => return Err(unavailable("git", &e)),
        };
        candidates.push(Candidate {
            commit: id,
            time,
            body,
        });
    }
    candidates.reverse();
    Ok(RawHistory {
        candidates,
        completeness: incomplete.map_or(Completeness::Complete, Completeness::Incomplete),
    })
}
