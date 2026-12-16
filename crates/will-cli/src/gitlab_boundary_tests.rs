//! GitLab 向けアダプタを後から差し込めることの確認。
//! GitHub 版とは別名の偽アダプタ（`FakeGitLab`）で、境界を通る主要なコマンド
//! （ping・tick・status）が、プラットフォームに依存せず動くことを確かめる。
//! 本物の GitLab には触れない。GitLab の実装は、この偽アダプタと同じ形で足す。

use std::cell::{Cell, RefCell};
use std::process::Command;

use chrono::{DateTime, TimeDelta, Utc};
use will_core::history::{Body, Candidate, Completeness, RawHistory};
use will_core::pulse::Comment;
use will_core::sig;

use super::{judge, ping, report, status, template, tick};
use crate::error::CliError;
use crate::keys;
use crate::platform::{
    ChangeNotice, Platform, Posted, PulseIssue, Warning, Warnings, Watch, TRIGGER_MARKER,
    WARNING_MARKER,
};

const REPO: &str = "gitlab.example/group/proj";

struct Note {
    number: u64,
    body: String,
    opened_at: DateTime<Utc>,
    closed: bool,
    comments: Vec<String>,
}

struct State {
    now: DateTime<Utc>,
    pulses: Vec<Comment>,
    notes: Vec<Note>,
}

struct FakeGitLab {
    will: String,
    state: RefCell<State>,
    /// 見張りが作ったのではない、警告の目印つきの Issue（作成者の判定はアダプタの仕事）。
    foreign: Cell<Option<u64>>,
    /// 見張りの資格か。偽なら `ensure_watcher` が失敗する。
    watcher_ok: Cell<bool>,
    ensure_watcher_calls: Cell<usize>,
}

impl FakeGitLab {
    fn set_now(&self, now: DateTime<Utc>) {
        self.state.borrow_mut().now = now;
    }
    /// 開いている警告の数と、発動（予行）の記録の数。
    fn counts(&self) -> (usize, usize) {
        let s = self.state.borrow();
        (
            s.notes.iter().filter(|n| !n.closed).count(),
            s.notes
                .iter()
                .flat_map(|n| &n.comments)
                .filter(|c| c.starts_with(TRIGGER_MARKER))
                .count(),
        )
    }
}

impl Platform for FakeGitLab {
    fn describe(&self) -> String {
        "偽の GitLab（試験用）".into()
    }
    fn owner(&self) -> String {
        "group".into()
    }
    fn ensure_watcher(&self) -> Result<(), CliError> {
        self.ensure_watcher_calls
            .set(self.ensure_watcher_calls.get() + 1);
        if self.watcher_ok.get() {
            Ok(())
        } else {
            Err(CliError::Other("見張りの資格ではない（試験）".into()))
        }
    }
    fn repo_id(&self) -> String {
        REPO.into()
    }
    fn now(&self) -> DateTime<Utc> {
        self.state.borrow().now
    }
    fn will_history(&self) -> Result<RawHistory, CliError> {
        Ok(RawHistory {
            candidates: vec![Candidate {
                commit: "0".repeat(40),
                time: None,
                body: Body::Text(self.will.clone()),
            }],
            completeness: Completeness::Complete,
        })
    }
    fn change_notices(&self) -> Result<Vec<ChangeNotice>, CliError> {
        Ok(Vec::new())
    }
    fn open_change_notice(&self, _: u64, _: &str, _: &str) -> Result<ChangeNotice, CliError> {
        Err(CliError::Other("この試験では開かない".into()))
    }
    fn close_change_notice(&self, _: u64) -> Result<(), CliError> {
        Ok(())
    }
    fn ensure_pulse_issue(&self) -> Result<PulseIssue, CliError> {
        Ok(PulseIssue {
            number: 1,
            created: false,
        })
    }
    fn pulses(&self) -> Result<Vec<Comment>, CliError> {
        Ok(self.state.borrow().pulses.clone())
    }
    fn post_pulse(&self, body: &str) -> Result<Posted, CliError> {
        let mut s = self.state.borrow_mut();
        let created_at = s.now;
        s.pulses.push(Comment {
            body: body.into(),
            created_at,
            updated_at: created_at,
        });
        Ok(Posted {
            issue: 1,
            created_at,
        })
    }
    fn warnings(&self) -> Result<Warnings, CliError> {
        Ok(Warnings {
            open: self
                .state
                .borrow()
                .notes
                .iter()
                .filter(|n| !n.closed)
                .map(|n| Warning {
                    number: n.number,
                    opened_at: n.opened_at,
                })
                .collect(),
            foreign: self.foreign.get(),
        })
    }
    fn open_warning(&self, body: &str) -> Result<Warning, CliError> {
        let mut s = self.state.borrow_mut();
        let (number, opened_at) = (s.notes.len() as u64 + 2, s.now);
        s.notes.push(Note {
            number,
            body: body.into(),
            opened_at,
            closed: false,
            comments: Vec::new(),
        });
        Ok(Warning { number, opened_at })
    }
    fn trigger_recorded(&self, warning: u64) -> Result<bool, CliError> {
        Ok(self
            .state
            .borrow()
            .notes
            .iter()
            .filter(|n| n.number == warning)
            .flat_map(|n| &n.comments)
            .any(|c| c.starts_with(TRIGGER_MARKER)))
    }
    fn record_trigger(&self, warning: u64, body: &str) -> Result<(), CliError> {
        let mut s = self.state.borrow_mut();
        s.notes
            .iter_mut()
            .find(|n| n.number == warning)
            .ok_or_else(|| CliError::Other("警告が無い".into()))?
            .comments
            .push(body.into());
        Ok(())
    }
    fn close_warning(&self, warning: u64) -> Result<(), CliError> {
        let mut s = self.state.borrow_mut();
        if let Some(n) = s.notes.iter_mut().find(|n| n.number == warning) {
            n.closed = true;
        }
        Ok(())
    }
    fn watch(&self) -> Option<Watch> {
        None
    }
}

fn fake(will: String, now: DateTime<Utc>) -> FakeGitLab {
    FakeGitLab {
        will,
        state: RefCell::new(State {
            now,
            pulses: Vec::new(),
            notes: Vec::new(),
        }),
        foreign: Cell::new(None),
        watcher_ok: Cell::new(true),
        ensure_watcher_calls: Cell::new(0),
    }
}

/// 署名つきの WILL と、その鍵。
fn signed_will(dir: &std::path::Path) -> (String, std::path::PathBuf) {
    let key = dir.join("key");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
        .arg(&key)
        .status()
        .unwrap();
    assert!(made.success());
    let author = keys::public_key(&key).unwrap();
    let mut body = template(&author, "group/proj");
    if !body.ends_with('\n') {
        body.push('\n');
    }
    let signature = keys::sign(&key, sig::NAMESPACE_FILE, body.as_bytes()).unwrap();
    (format!("{body}{signature}"), key)
}

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

#[test]
fn a_gitlab_shaped_adapter_drives_ping_tick_and_status() {
    let dir = tempfile::tempdir().unwrap();
    let (will, key) = signed_will(dir.path());
    let t0 = at("2026-01-01T00:00:00Z");
    let platform = fake(will, t0);
    let day = TimeDelta::days(1);

    // 脈を送る。署名の対象は、このプラットフォームの repo_id
    ping(&platform, Some(key.clone()), false).unwrap();
    let pulses = platform.pulses().unwrap();
    assert_eq!(pulses.len(), 1);
    assert!(pulses[0].body.contains(REPO));
    // 脈の本文の2行目が、このプラットフォームの repo_id そのもの
    assert_eq!(pulses[0].body.lines().nth(1), Some(REPO));

    // 脈の途絶の前は何も書かない
    platform.set_now(t0 + day * 29);
    tick(&platform, false, None).unwrap();
    status(&platform, false, None).unwrap(); // 落ちないこと（出力は標準出力へ直接出るので、下で report を見る）
    let judged = judge(&platform, false, None).unwrap();
    let text = report(&judged, false);
    assert!(text.contains("状態: 脈あり"), "{text}");
    assert_eq!(platform.counts(), (0, 0));
    assert_eq!(platform.ensure_watcher_calls.get(), 0);

    // 警告まで過ぎたら、1つだけ開く。何度回しても増えない
    platform.set_now(t0 + day * 31);
    for _ in 0..3 {
        tick(&platform, false, None).unwrap();
    }
    assert_eq!(platform.counts(), (1, 0));
    assert!(platform.ensure_watcher_calls.get() > 0);
    assert!(platform.state.borrow().notes[0]
        .body
        .starts_with(WARNING_MARKER));
    assert!(platform.state.borrow().notes[0].body.contains("@group"));

    // 猶予が過ぎたら、発動（予行）を1度だけ記録する
    platform.set_now(t0 + day * 62);
    for _ in 0..2 {
        tick(&platform, false, None).unwrap();
    }
    assert_eq!(platform.counts(), (1, 1));

    // 脈で戻り、警告は閉じる。記録は消えない
    ping(&platform, Some(key), false).unwrap();
    tick(&platform, false, None).unwrap();
    assert_eq!(platform.counts(), (0, 1));

    // `--as-of` は計算して表示するだけで、何も書かない
    platform.set_now(t0 + day * 200);
    tick(&platform, false, Some(t0 + day * 300)).unwrap();
    assert_eq!(platform.counts(), (0, 1));
}

#[test]
fn the_watchers_identity_check_stays_in_the_adapter() {
    let dir = tempfile::tempdir().unwrap();
    let (will, key) = signed_will(dir.path());
    let t0 = at("2026-01-01T00:00:00Z");
    let platform = fake(will, t0);
    ping(&platform, Some(key), false).unwrap();
    platform.set_now(t0 + TimeDelta::days(31));

    // 見張りの資格でなければ、何も書かずに失敗する
    platform.watcher_ok.set(false);
    let err = tick(&platform, false, None).unwrap_err().to_string();
    assert!(err.contains("見張りの資格ではない"), "{err}");
    assert_eq!(platform.ensure_watcher_calls.get(), 1);
    assert_eq!(platform.counts(), (0, 0));

    // 見張りが作ったのではない目印つきの Issue があれば、増やさないように新しい警告を開かない
    platform.watcher_ok.set(true);
    platform.foreign.set(Some(99));
    let err = tick(&platform, false, None).unwrap_err().to_string();
    assert!(err.contains("目印があります"), "{err}");
    assert_eq!(platform.counts(), (0, 0));

    // 片づけば、開く
    platform.foreign.set(None);
    tick(&platform, false, None).unwrap();
    assert_eq!(platform.counts(), (1, 0));
}
