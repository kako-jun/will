//! 外の世界との境界。コマンドはこの trait を通してだけプラットフォームと話す。
//!
//! GitHub・GitLab など、プラットフォーム固有の名前（見張りの作成者名・CI の書式）はここに置かず、各アダプタに閉じる。
//!
//! 書き込みは次だけ。脈の Issue を作る、脈をコメントする、警告の Issue を開く・閉じる、
//! 警告の Issue に発動（予行）の記録をコメントする、WILL の変更の通知の Issue を開く・閉じる。

use chrono::{DateTime, Utc};
use will_core::history::{Notice, RawHistory};
use will_core::pulse::Comment;

use crate::error::CliError;

pub const PULSE_TITLE: &str = "will: pulse";
pub const WORKFLOW_FILE: &str = "will.yml";
pub const WARNING_TITLE: &str = "will: warning";
/// 本文の先頭に置く目印。作成者の確認と合わせて、will が書いたものを見分ける。
pub const WARNING_MARKER: &str = "<!-- will:warning/0 -->";
pub const TRIGGER_MARKER: &str = "<!-- will:triggered-dry-run/0 -->";
/// WILL の新しい seq を見つけた時に、見張りが開く通知の Issue の題の前半。
pub const CHANGE_TITLE_PREFIX: &str = "will: change";
const CHANGE_MARKER: &str = "<!-- will:change/0 ";

/// 通知の本文の先頭の行。seq と、その WILL 全体の指紋を持つ。
/// 見張りだけが書く（作成者の確認と合わせて、第三者の同じ形の Issue は数えない）。
pub fn change_marker(seq: u64, digest: &str) -> String {
    format!("{CHANGE_MARKER}seq={seq} digest={digest} -->")
}

/// 通知の本文の先頭の行を厳密に読む。形が違えば `None`。
pub fn parse_change_marker(body: &str) -> Option<(u64, String)> {
    let line = body.lines().next()?;
    let rest = line.strip_prefix(CHANGE_MARKER)?.strip_suffix(" -->")?;
    let (seq, digest) = rest.split_once(" digest=")?;
    let seq = seq.strip_prefix("seq=")?;
    let hex = digest.strip_prefix("sha256:")?;
    let ok = !seq.is_empty()
        && seq.bytes().all(|b| b.is_ascii_digit())
        && hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    ok.then(|| seq.parse().ok())
        .flatten()
        .map(|n| (n, digest.to_string()))
}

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

/// 見張りが開いた、WILL の変更の通知。閉じたものも、記録として数える。
#[derive(Debug, Clone)]
pub struct ChangeNotice {
    pub number: u64,
    pub notice: Notice,
    pub open: bool,
    /// 作成の後に、題か本文が編集された。書き込み権限者が過去の通知を書き換えて待ちの起点をずらせるので、数えない。
    pub edited: bool,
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
    /// 脈に書き込むリポの名前（`<ホスト>/<パス>`、小文字。例: `github.com/<owner>/<repo>`）。プラットフォームごとに別の名前になり、脈の署名に入る。
    fn repo_id(&self) -> String;
    /// このリポに書き込む権限が無ければ失敗する。何かを作る前に呼ぶ。
    fn ensure_writable(&self) -> Result<(), CliError> {
        Ok(())
    }
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
    /// 既定ブランチで WILL を変えた commit の全版（古い順）。信用しない入力として読む。
    fn will_history(&self) -> Result<RawHistory, CliError>;
    /// 見張りが開いた変更の通知（閉じたものも）。
    fn change_notices(&self) -> Result<Vec<ChangeNotice>, CliError>;
    fn open_change_notice(
        &self,
        seq: u64,
        digest: &str,
        body: &str,
    ) -> Result<ChangeNotice, CliError>;
    fn close_change_notice(&self, number: u64) -> Result<(), CliError>;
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
