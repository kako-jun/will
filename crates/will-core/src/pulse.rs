//! 脈の形式と、有効な脈の選び方。脈の時刻はサーバーの記録だけを信じる。

use std::collections::HashSet;

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use sha2::{Digest, Sha256};

use crate::sig;

const HEADER: &str = "will-ping/0";
const PREFIX: &str = "will-ping/";

/// 本人の時刻とサーバーの時刻の差の許容。
pub const MAX_SKEW_SECONDS: i64 = 600;

/// プラットフォームに残るコメント。時刻はサーバーが付けたもの。
#[derive(Debug, Clone)]
pub struct Comment {
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rejected {
    pub edited: usize,
    pub malformed: usize,
    pub bad_signature: usize,
    pub other_repo: usize,
    pub skewed: usize,
    pub replayed: usize,
}

impl Rejected {
    pub fn total(&self) -> usize {
        self.edited
            + self.malformed
            + self.bad_signature
            + self.other_repo
            + self.skewed
            + self.replayed
    }
}

#[derive(Debug, Clone, Default)]
pub struct Checked {
    /// 有効な脈のサーバー時刻。古い順。
    pub accepted: Vec<DateTime<Utc>>,
    pub rejected: Rejected,
}

pub fn fingerprint(will: &[u8]) -> String {
    let hex: String = Sha256::digest(will)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

/// 署名の対象になる脈のバイト列。`repo` は `github.com/<owner>/<repo>`。
/// GitHub の名前は大文字小文字を区別しないので、小文字にそろえる。
pub fn payload(repo: &str, will_fingerprint: &str, time: DateTime<Utc>, nonce: &str) -> String {
    let repo = repo.to_ascii_lowercase();
    let time = time.to_rfc3339_opts(SecondsFormat::Secs, true);
    format!("{HEADER}\n{repo}\n{will_fingerprint}\n{time}\n{nonce}\n")
}

/// 脈のコメントを検査する。脈の形をしていないコメントは数えない。
pub fn check(comments: &[Comment], author: &str, repo: &str) -> Checked {
    let mut ordered: Vec<&Comment> = comments
        .iter()
        .filter(|c| c.body.starts_with(PREFIX))
        .collect();
    ordered.sort_by_key(|c| c.created_at);

    let mut result = Checked::default();
    let mut nonces = HashSet::new();
    for comment in ordered {
        if comment.updated_at != comment.created_at {
            result.rejected.edited += 1;
            continue;
        }
        let Some((signed, signature)) = sig::split(&comment.body) else {
            result.rejected.malformed += 1;
            continue;
        };
        let Some((target, claimed, nonce)) = parse(signed) else {
            result.rejected.malformed += 1;
            continue;
        };
        if !sig::verify(author, sig::NAMESPACE_PING, signed.as_bytes(), signature) {
            result.rejected.bad_signature += 1;
        } else if !target.eq_ignore_ascii_case(repo) {
            result.rejected.other_repo += 1;
        } else if !within_skew(claimed, comment.created_at) {
            result.rejected.skewed += 1;
        } else if !nonces.insert(nonce.to_string()) {
            result.rejected.replayed += 1;
        } else {
            result.accepted.push(comment.created_at);
        }
    }
    result
}

pub fn within_skew(claimed: DateTime<Utc>, server: DateTime<Utc>) -> bool {
    (claimed - server).abs() <= TimeDelta::seconds(MAX_SKEW_SECONDS)
}

fn parse(signed: &str) -> Option<(&str, DateTime<Utc>, &str)> {
    let lines: Vec<&str> = signed.strip_suffix('\n')?.split('\n').collect();
    let &[header, repo, will, time, nonce] = lines.as_slice() else {
        return None;
    };
    if header != HEADER || repo.is_empty() || !will.starts_with("sha256:") || nonce.is_empty() {
        return None;
    }
    let time = DateTime::parse_from_rfc3339(time).ok()?;
    Some((repo, time.with_timezone(&Utc), nonce))
}
