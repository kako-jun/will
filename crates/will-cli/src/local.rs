//! 手元のファイルを使うアダプタ（`--local-store`）。GitHub に触れずに流れを試す。
//!
//! `<dir>/WILL` が「既定ブランチの WILL」、`<dir>/issues.json` が Issue とコメント。
//! `issues.json` の `now` を書くと、その時刻として振る舞う。
//! 警告の Issue は `author` が見張りの名前のものだけを数える。

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use will_core::history::{Body, Candidate, Completeness, Notice, RawHistory};
use will_core::pulse::Comment;

use crate::error::CliError;
use crate::history_git;
use crate::inspect::SystemRunner;
use crate::platform::{
    change_marker, parse_change_marker, ChangeNotice, Platform, Posted, PulseIssue, Warning,
    Warnings, Watch, CHANGE_TITLE_PREFIX, PULSE_TITLE, TRIGGER_MARKER, WARNING_MARKER,
    WARNING_TITLE,
};

/// 手元の保存で、見張りが書いたものの作成者の名前。試験の issues.json が GitHub の見張りと同じ値を使うので、共有する。
use crate::github::WATCHER_LOGIN as WATCHER;

pub struct LocalStore {
    dir: PathBuf,
    repo: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    now: Option<DateTime<Utc>>,
    #[serde(default)]
    issues: Vec<Issue>,
}

#[derive(Serialize, Deserialize)]
struct Issue {
    number: u64,
    title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    body: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    closed: bool,
    /// 試験用: 作成の後に編集されたことにする（GitHub の `lastEditedAt` の代わり）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    edited: bool,
    #[serde(default)]
    comments: Vec<StoredComment>,
}

#[derive(Serialize, Deserialize)]
struct StoredComment {
    body: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    author: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl LocalStore {
    pub fn new(dir: PathBuf, repo: String) -> Self {
        Self { dir, repo }
    }

    fn next_number(store: &Store) -> u64 {
        store.issues.iter().map(|i| i.number).max().unwrap_or(0) + 1
    }

    fn issue_mut(store: &mut Store, number: u64) -> Result<&mut Issue, CliError> {
        store
            .issues
            .iter_mut()
            .find(|i| i.number == number)
            .ok_or_else(|| CliError::Unavailable(format!("Issue #{number} がありません")))
    }

    fn load(&self) -> Result<Store, CliError> {
        let path = self.dir.join("issues.json");
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| CliError::Unavailable(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
            Err(e) => Err(CliError::Unavailable(format!("{}: {e}", path.display()))),
        }
    }

    fn save(&self, store: &Store) -> Result<(), CliError> {
        let json = serde_json::to_vec_pretty(store).map_err(|e| CliError::Other(e.to_string()))?;
        std::fs::create_dir_all(&self.dir)
            .and_then(|_| std::fs::write(self.dir.join("issues.json"), json))
            .map_err(|e| CliError::Unavailable(format!("{}: {e}", self.dir.display())))
    }
}

impl Platform for LocalStore {
    fn describe(&self) -> String {
        format!(
            "手元のファイル {}（GitHub には何も送りません）",
            self.dir.display()
        )
    }

    fn owner(&self) -> String {
        self.repo
            .split_once('/')
            .map_or_else(String::new, |(owner, _)| owner.to_string())
    }

    fn is_trial(&self) -> bool {
        true
    }

    fn repo_id(&self) -> String {
        format!("github.com/{}", self.repo).to_ascii_lowercase()
    }

    fn now(&self) -> DateTime<Utc> {
        self.load()
            .ok()
            .and_then(|s| s.now)
            .unwrap_or_else(Utc::now)
    }

    /// 保存先が git の作業ツリーなら、その履歴（commit 済みの WILL だけ）を読む。
    /// そうでなければ、`<dir>/WILL` 1つだけの履歴として扱う。
    fn will_history(&self) -> Result<RawHistory, CliError> {
        if self.dir.join(".git").exists() {
            return history_git::read(&SystemRunner, &self.dir);
        }
        let path = self.dir.join("WILL");
        let text = std::fs::read_to_string(&path).map_err(|e| {
            CliError::Unavailable(if e.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "手元の保存先に WILL がありません（push の代わりに {} へ置いてください）",
                    path.display()
                )
            } else {
                format!("{}: {e}", path.display())
            })
        })?;
        Ok(RawHistory {
            candidates: vec![Candidate {
                commit: "local".into(),
                time: None,
                body: Body::Text(text),
            }],
            completeness: Completeness::Complete,
        })
    }

    fn change_notices(&self) -> Result<Vec<ChangeNotice>, CliError> {
        let mut notices = Vec::new();
        for issue in self.load()?.issues {
            if !issue.title.starts_with(CHANGE_TITLE_PREFIX) || issue.author != WATCHER {
                continue;
            }
            let (Some((seq, digest)), Some(opened_at)) =
                (parse_change_marker(&issue.body), issue.created_at)
            else {
                continue;
            };
            notices.push(ChangeNotice {
                number: issue.number,
                notice: Notice {
                    seq,
                    digest,
                    opened_at,
                },
                open: !issue.closed,
                edited: issue.edited,
            });
        }
        Ok(notices)
    }

    fn open_change_notice(
        &self,
        seq: u64,
        digest: &str,
        body: &str,
    ) -> Result<ChangeNotice, CliError> {
        let mut store = self.load()?;
        let opened_at = store.now.unwrap_or_else(Utc::now);
        let number = Self::next_number(&store);
        store.issues.push(Issue {
            number,
            title: format!("{CHANGE_TITLE_PREFIX} seq {seq}"),
            body: format!("{}\n{body}", change_marker(seq, digest)),
            author: WATCHER.into(),
            created_at: Some(opened_at),
            closed: false,
            edited: false,
            comments: Vec::new(),
        });
        self.save(&store)?;
        Ok(ChangeNotice {
            number,
            notice: Notice {
                seq,
                digest: digest.to_string(),
                opened_at,
            },
            open: true,
            edited: false,
        })
    }

    fn close_change_notice(&self, number: u64) -> Result<(), CliError> {
        let mut store = self.load()?;
        Self::issue_mut(&mut store, number)?.closed = true;
        self.save(&store)
    }

    fn ensure_pulse_issue(&self) -> Result<PulseIssue, CliError> {
        let mut store = self.load()?;
        if let Some(issue) = store.issues.iter().find(|i| i.title == PULSE_TITLE) {
            return Ok(PulseIssue {
                number: issue.number,
                created: false,
            });
        }
        let number = Self::next_number(&store);
        store.issues.push(Issue {
            number,
            title: PULSE_TITLE.into(),
            body: String::new(),
            author: String::new(),
            created_at: None,
            closed: false,
            edited: false,
            comments: Vec::new(),
        });
        self.save(&store)?;
        Ok(PulseIssue {
            number,
            created: true,
        })
    }

    fn pulses(&self) -> Result<Vec<Comment>, CliError> {
        Ok(self
            .load()?
            .issues
            .into_iter()
            .filter(|i| i.title == PULSE_TITLE)
            .flat_map(|i| i.comments)
            .map(|c| Comment {
                body: c.body,
                created_at: c.created_at,
                updated_at: c.updated_at,
            })
            .collect())
    }

    fn post_pulse(&self, body: &str) -> Result<Posted, CliError> {
        let mut store = self.load()?;
        let created_at = store.now.unwrap_or_else(Utc::now);
        let issue = store
            .issues
            .iter_mut()
            .find(|i| i.title == PULSE_TITLE)
            .ok_or_else(|| {
                CliError::Other(format!(
                    "Issue「{PULSE_TITLE}」がありません。先に will init を実行してください"
                ))
            })?;
        let number = issue.number;
        issue.comments.push(StoredComment {
            body: body.into(),
            author: String::new(),
            created_at,
            updated_at: created_at,
        });
        self.save(&store)?;
        Ok(Posted {
            issue: number,
            created_at,
        })
    }

    fn warnings(&self) -> Result<Warnings, CliError> {
        let mut warnings = Warnings::default();
        for issue in self.load()?.issues {
            if issue.closed
                || issue.title != WARNING_TITLE
                || !issue.body.starts_with(WARNING_MARKER)
                || issue.author != WATCHER
            {
                continue;
            }
            let opened_at = issue.created_at.ok_or_else(|| {
                CliError::Unavailable(format!("Issue #{} の作成時刻がありません", issue.number))
            })?;
            warnings.open.push(Warning {
                number: issue.number,
                opened_at,
            });
        }
        Ok(warnings)
    }

    fn open_warning(&self, body: &str) -> Result<Warning, CliError> {
        let mut store = self.load()?;
        let opened_at = store.now.unwrap_or_else(Utc::now);
        let number = Self::next_number(&store);
        store.issues.push(Issue {
            number,
            title: WARNING_TITLE.into(),
            body: body.into(),
            author: WATCHER.into(),
            created_at: Some(opened_at),
            closed: false,
            edited: false,
            comments: Vec::new(),
        });
        self.save(&store)?;
        Ok(Warning { number, opened_at })
    }

    fn trigger_recorded(&self, warning: u64) -> Result<bool, CliError> {
        let mut store = self.load()?;
        Ok(Self::issue_mut(&mut store, warning)?
            .comments
            .iter()
            .any(|c| c.author == WATCHER && c.body.starts_with(TRIGGER_MARKER)))
    }

    fn record_trigger(&self, warning: u64, body: &str) -> Result<(), CliError> {
        let mut store = self.load()?;
        let created_at = store.now.unwrap_or_else(Utc::now);
        Self::issue_mut(&mut store, warning)?
            .comments
            .push(StoredComment {
                body: body.into(),
                author: WATCHER.into(),
                created_at,
                updated_at: created_at,
            });
        self.save(&store)
    }

    fn close_warning(&self, warning: u64) -> Result<(), CliError> {
        let mut store = self.load()?;
        Self::issue_mut(&mut store, warning)?.closed = true;
        self.save(&store)
    }

    fn watch(&self) -> Option<Watch> {
        None
    }
}
