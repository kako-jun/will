//! GitHub 経由の WILL の履歴の読み取り（偽の `gh`）。件数の上限・消えた版・巨大な版・ページ送り。
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};

use assert_cmd::Command;
use predicates::str::contains;
use serde_json::{json, Value};
use tempfile::TempDir;

struct Sandbox {
    dir: TempDir,
}

fn sha(n: usize) -> String {
    format!("{n:040x}")
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["work", "fake"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let key = dir.path().join("key");
        assert!(Process::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "k", "-f"])
            .arg(&key)
            .status()
            .unwrap()
            .success());
        let public = fs::read_to_string(dir.path().join("key.pub")).unwrap();
        let public = public
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        let s = Self { dir };
        let body = format!(
            "# WILL\n\n```will\nformat = \"will/0\"\nseq = 1\nauthor = \"{public}\"\n\n[pulse]\nwarn_after = \"30d\"\ngrace = \"30d\"\n\n[[owned]]\nid = \"repo\"\nkind = \"github-repo\"\nref = \"github.com/example/notes\"\naction = \"preserve\"\n```\n"
        );
        let text = s.sign(&body);
        fs::write(s.path("fake/WILL"), text).unwrap();
        s.write(
            "fake/issues",
            &json!([{"number": 1, "title": "will: pulse", "state": "open",
            "author_association": "OWNER", "user": {"login": "example", "type": "User"}}]),
        );
        s.write("fake/comments-1", &json!([]));
        s.write("fake/open-issues", &json!([]));
        s
    }

    fn sign(&self, body: &str) -> String {
        let mut child = Process::new("ssh-keygen")
            .args(["-Y", "sign", "-n", "will-file", "-f"])
            .arg(self.path("key"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        format!("{body}{}", String::from_utf8(out.stdout).unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, value: &Value) {
        fs::write(self.path(name), serde_json::to_vec(value).unwrap()).unwrap();
    }

    /// n 件の commit を、100件ずつのページにして置く（新しい順）。
    fn commits(&self, n: usize) {
        let all: Vec<Value> = (1..=n)
            .rev()
            .map(|i| json!({"sha": sha(i), "commit": {"committer": {"date": "2020-01-01T00:00:00Z"}}}))
            .collect();
        for (page, name) in ["commits", "commits-2", "commits-3"].iter().enumerate() {
            let chunk: Vec<Value> = all.iter().skip(page * 100).take(100).cloned().collect();
            self.write(&format!("fake/{name}"), &Value::Array(chunk));
        }
    }

    fn will(&self, args: &[&str]) -> Command {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let path = format!("{}:{}", fixtures.display(), std::env::var("PATH").unwrap());
        let mut command = Command::cargo_bin("will").unwrap();
        command
            .current_dir(self.path("work"))
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("PATH", path)
            .env("FAKE", self.path("fake"))
            .env_remove("GITHUB_ACTIONS")
            .env_remove("GITHUB_REPOSITORY")
            .args(["--repo", "example/notes"])
            .args(args);
        command
    }

    fn writes(&self) -> Vec<String> {
        fs::read_to_string(self.path("fake/calls"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("--method"))
            .map(String::from)
            .collect()
    }
}

#[test]
fn the_limit_is_exact_and_one_more_is_unconfirmed() {
    let s = Sandbox::new();
    s.commits(200);
    s.will(&["status"])
        .assert()
        .success()
        .stdout(contains("WILL: seq 1"));
    s.commits(201);
    s.will(&["status"])
        .assert()
        .code(5)
        .stdout(contains("状態: 不明"))
        .stderr(contains("未確認"));
    s.will(&["execute", "--dry-run"]).assert().code(5);
    assert!(s.writes().is_empty());
}

#[test]
fn a_version_that_vanished_is_flagged_and_a_vanished_tip_is_unknown() {
    let s = Sandbox::new();
    s.commits(3);
    fs::write(s.path(&format!("fake/404-{}", sha(2))), "").unwrap();
    s.will(&["status"])
        .assert()
        .success()
        .stdout(contains("WILL が無い（削除された）"));
    fs::write(s.path(&format!("fake/404-{}", sha(3))), "").unwrap();
    s.will(&["status"])
        .assert()
        .code(4)
        .stdout(contains("状態: 不明"));
}

#[test]
fn a_huge_version_is_cut_off_instead_of_filling_memory() {
    let s = Sandbox::new();
    s.commits(3);
    // 上限（256 KiB）を超える巨大な WILL。途中なら警告、先頭なら解釈できない
    let huge = "あ".repeat(400_000);
    fs::write(s.path(&format!("fake/WILL-{}", sha(2))), &huge).unwrap();
    s.will(&["status"])
        .assert()
        .success()
        .stdout(contains("大きすぎて読めない"));
    fs::write(s.path(&format!("fake/WILL-{}", sha(3))), &huge).unwrap();
    s.will(&["status"]).assert().code(2);
}

#[test]
fn an_empty_history_says_the_will_is_missing() {
    let s = Sandbox::new();
    fs::remove_file(s.path("fake/WILL")).unwrap();
    s.will(&["status"])
        .assert()
        .code(4)
        .stderr(contains("WILL がありません").or(contains("読めません")));
}

use predicates::prelude::*;
