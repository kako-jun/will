//! 外の世界との境界。コマンドはこの trait を通してだけプラットフォームと話す。
//!
//! 書き込みは次だけ。脈の Issue を作る、脈をコメントする、警告の Issue を開く・閉じる、
//! 警告の Issue に発動（予行）の記録をコメントする。

use chrono::{DateTime, Utc};
use will_core::pulse::Comment;

use crate::error::CliError;

pub const PULSE_TITLE: &str = "will: pulse";
pub const WORKFLOW_FILE: &str = "will.yml";
pub const WARNING_TITLE: &str = "will: warning";
/// 本文の先頭に置く目印。作成者の確認と合わせて、will が書いたものを見分ける。
pub const WARNING_MARKER: &str = "<!-- will:warning/0 -->";
pub const TRIGGER_MARKER: &str = "<!-- will:triggered-dry-run/0 -->";
/// Actions の `GITHUB_TOKEN` で作ったものの作成者。利用者はこの名前を取れない。
pub const WATCHER_LOGIN: &str = "github-actions[bot]";

pub struct PulseIssue {
    pub number: u64,
    pub created: bool,
}

pub struct Posted {
    pub issue: u64,
    pub created_at: DateTime<Utc>,
}

/// 見張り自身が開いた、開いたままの警告の Issue。
#[derive(Debug, Clone, Copy)]
pub struct Warning {
    pub number: u64,
    pub opened_at: DateTime<Utc>,
}

#[derive(Debug, Default)]
pub struct Warnings {
    pub open: Vec<Warning>,
    /// 目印はあるが見張りが作ったのではない、関係者や bot の開いた Issue。
    /// これがある時は、増やさないように新しい警告を開かない。
    pub foreign: Option<u64>,
}

pub struct Watch {
    pub state: String,
    pub last_run: Option<DateTime<Utc>>,
}

pub trait Platform {
    /// 利用者に見せる行き先の名前。
    fn describe(&self) -> String;
    /// 試し用の差し替えか。試しでは、利用者の設定を書き換えない。
    fn is_trial(&self) -> bool {
        false
    }
    /// 警告の本文で呼ぶ相手（リポの持ち主）。
    fn owner(&self) -> String;
    /// ここから警告や発動の記録を書いてよいか。だめなら理由。
    fn may_record(&self) -> Result<(), String> {
        Ok(())
    }
    /// 書く直前に呼ぶ。見張りでない資格なら失敗する（書くと、数えられない記録が増え続ける）。
    fn ensure_watcher(&self) -> Result<(), CliError> {
        Ok(())
    }
    /// 脈に書き込むリポの名前（`github.com/<owner>/<repo>`、小文字）。
    fn repo_id(&self) -> String;
    /// このリポに書き込む権限が無ければ失敗する。何かを作る前に呼ぶ。
    fn ensure_writable(&self) -> Result<(), CliError> {
        Ok(())
    }
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
    /// 既定ブランチの WILL。
    fn read_will(&self) -> Result<String, CliError>;
    fn ensure_pulse_issue(&self) -> Result<PulseIssue, CliError>;
    fn pulses(&self) -> Result<Vec<Comment>, CliError>;
    fn post_pulse(&self, body: &str) -> Result<Posted, CliError>;
    fn warnings(&self) -> Result<Warnings, CliError>;
    fn open_warning(&self, body: &str) -> Result<Warning, CliError>;
    fn trigger_recorded(&self, warning: u64) -> Result<bool, CliError>;
    fn record_trigger(&self, warning: u64, body: &str) -> Result<(), CliError>;
    fn close_warning(&self, warning: u64) -> Result<(), CliError>;
    /// 見張りの記録。表示にだけ使い、判定には使わない。取れなければ `None`。
    fn watch(&self) -> Option<Watch>;
}
