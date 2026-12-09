//! 外の世界との境界。コマンドはこの trait を通してだけプラットフォームと話す。
//!
//! 書き込みは「脈の Issue を作る」と「脈をコメントする」の2つだけ。

use chrono::{DateTime, Utc};
use will_core::pulse::Comment;

use crate::error::CliError;

pub const PULSE_TITLE: &str = "will: pulse";
pub const WORKFLOW_FILE: &str = "will.yml";

pub struct PulseIssue {
    pub number: u64,
    pub created: bool,
}

pub struct Posted {
    pub issue: u64,
    pub created_at: DateTime<Utc>,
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
    /// 見張りの記録。表示にだけ使い、判定には使わない。取れなければ `None`。
    fn watch(&self) -> Option<Watch>;
}
