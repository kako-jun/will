//! 予行の文に差し込む、外から読み取った事実。
//!
//! 取れなかったものは `Missing`（未取得）や `Scan::Skipped`（未検査）として持つ。
//! 失敗を「0件」や「問題なし」に見せないための型で、検査済みとは決して言わない。

use std::collections::BTreeMap;

/// 取れた値、または取れなかった理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched<T> {
    Got(T),
    Missing(String),
}

/// 公開される最新の中身のファイル。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSummary {
    pub total: usize,
    /// 一覧の上位（並べた先頭）。
    pub top: Vec<String>,
}

/// リポジトリごと公開した時に見えるものの数。各値は別々に取れないことがある。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryCounts {
    pub commits: Fetched<u64>,
    pub issues: Fetched<u64>,
    pub pulls: Fetched<u64>,
    pub runs: Fetched<u64>,
}

/// 秘密らしきものの見つかった場所。値そのものは持たない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule: String,
    pub file: String,
    pub line: u64,
    /// 履歴の検査でだけ付く。
    pub commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scan {
    /// 検査していない。理由つき。
    Skipped(String),
    /// gitleaks の既定の規則で検査し、見つかったもの（0件を含む）。
    Done(Vec<Finding>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishFacts {
    /// snapshot だけ。
    pub files: Option<Fetched<FileSummary>>,
    /// flip だけ。
    pub counts: Option<HistoryCounts>,
    pub scan: Scan,
}

/// 本人以外の作者。commit のメールで近似した数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorCount {
    pub others: usize,
    /// メールが空で、数えられなかったコミット。
    pub without_email: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaxFacts {
    pub authors: Fetched<AuthorCount>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Facts {
    Publish(PublishFacts),
    Relax(RelaxFacts),
}

/// 項目の id ごとの事実。無い項目は、未取得・未検査として書かれる。
#[derive(Debug, Clone, Default)]
pub struct Evidence {
    by_id: BTreeMap<String, Facts>,
}

impl Evidence {
    pub fn insert(&mut self, id: &str, facts: Facts) {
        self.by_id.insert(id.to_string(), facts);
    }

    pub fn get(&self, id: &str) -> Option<&Facts> {
        self.by_id.get(id)
    }
}
