//! 手元のファイルを使うアダプタ（`--local-store`）。GitHub に触れずに流れを試す。
//!
//! `<dir>/WILL` が「既定ブランチの WILL」、`<dir>/issues.json` が Issue とコメント。
//! `issues.json` の `now` を書くと、その時刻として振る舞う。

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use will_core::pulse::Comment;

use crate::error::CliError;
use crate::platform::{Platform, Posted, PulseIssue, Watch, PULSE_TITLE};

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
    #[serde(default)]
    comments: Vec<StoredComment>,
}

#[derive(Serialize, Deserialize)]
struct StoredComment {
    body: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl LocalStore {
    pub fn new(dir: PathBuf, repo: String) -> Self {
        Self { dir, repo }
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

    fn read_will(&self) -> Result<String, CliError> {
        let path = self.dir.join("WILL");
        std::fs::read_to_string(&path)
            .map_err(|e| CliError::Unavailable(format!("{}: {e}", path.display())))
    }

    fn ensure_pulse_issue(&self) -> Result<PulseIssue, CliError> {
        let mut store = self.load()?;
        if let Some(issue) = store.issues.iter().find(|i| i.title == PULSE_TITLE) {
            return Ok(PulseIssue {
                number: issue.number,
                created: false,
            });
        }
        let number = store.issues.iter().map(|i| i.number).max().unwrap_or(0) + 1;
        store.issues.push(Issue {
            number,
            title: PULSE_TITLE.into(),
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
            created_at,
            updated_at: created_at,
        });
        self.save(&store)?;
        Ok(Posted {
            issue: number,
            created_at,
        })
    }

    fn watch(&self) -> Option<Watch> {
        None
    }
}
