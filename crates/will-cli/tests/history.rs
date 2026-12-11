//! WILL の書き換えの安全を、実際の git の履歴と手元の保存先で通しで確かめる。
//! 見張りの通知（Issue）・待ち（change_cooldown）・履歴の巻き戻し・浅い clone。
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};

use assert_cmd::Command;
use predicates::prelude::*;
use predicates::str::contains;
use serde_json::{json, Value};
use tempfile::TempDir;

const T0: &str = "2030-01-01T00:00:00Z";
const WATCHER: &str = "github-actions[bot]";

struct Sandbox {
    dir: TempDir,
    public: String,
}

fn keygen(path: &Path) -> String {
    let status = Process::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "k", "-f"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
    fs::read_to_string(path.with_extension("pub"))
        .unwrap()
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

fn sign_with(key: &Path, body: &str) -> String {
    let mut child = Process::new("ssh-keygen")
        .args(["-Y", "sign", "-n", "will-file", "-f"])
        .arg(key)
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
    assert!(out.status.success());
    format!("{body}{}", String::from_utf8(out.stdout).unwrap())
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Process::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t.test"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stderr(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["work", "store"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let public = keygen(&dir.path().join("key"));
        let s = Self { dir, public };
        git(&s.path("store"), &["init", "-q"]);
        s.issues(T0, &[pulse_issue()]);
        s
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// 署名した WILL を、保存先の git に commit する。
    fn commit(&self, seq: u64, grace: &str, extra: &str) -> String {
        let body = format!(
            "# WILL\n\n残してください。\n\n```will\nformat = \"will/0\"\nseq = {seq}\nauthor = \"{}\"\n\n[pulse]\nwarn_after = \"30d\"\ngrace = \"{grace}\"\n\n[[owned]]\nid = \"repo\"\nkind = \"github-repo\"\nref = \"github.com/example/notes\"\naction = \"preserve\"\n{extra}```\n",
            self.public
        );
        let text = sign_with(&self.path("key"), &body);
        self.commit_text(&text);
        text
    }

    fn commit_text(&self, text: &str) {
        let store = self.path("store");
        fs::write(store.join("WILL"), text).unwrap();
        git(&store, &["add", "WILL"]);
        git(&store, &["commit", "-q", "-m", "WILL"]);
    }

    fn read_issues(&self) -> Value {
        serde_json::from_slice(&fs::read(self.path("store/issues.json")).unwrap()).unwrap()
    }

    fn issues(&self, now: &str, issues: &[Value]) {
        fs::write(
            self.path("store/issues.json"),
            serde_json::to_vec(&json!({"now": now, "issues": issues})).unwrap(),
        )
        .unwrap();
    }

    fn set_now(&self, now: &str) {
        let mut store = self.read_issues();
        store["now"] = json!(now);
        self.issues(now, store["issues"].as_array().unwrap());
    }

    fn will(&self, args: &[&str]) -> Command {
        let mut command = Command::cargo_bin("will").unwrap();
        command
            .current_dir(self.path("work"))
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("GIT_CEILING_DIRECTORIES", self.dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GITHUB_REPOSITORY")
            .env_remove("GITHUB_STEP_SUMMARY")
            .env_remove("GITHUB_ACTIONS")
            .args(["--repo", "example/notes", "--local-store"])
            .arg(self.path("store"))
            .args(args);
        command
    }

    fn ping(&self) {
        self.will(&["ping", "--key"])
            .arg(self.path("key"))
            .assert()
            .success();
    }

    fn notices(&self) -> Vec<Value> {
        self.read_issues()["issues"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["title"].as_str().unwrap().starts_with("will: change"))
            .cloned()
            .collect()
    }
}

fn pulse_issue() -> Value {
    json!({"number": 1, "title": "will: pulse"})
}

#[test]
fn a_new_seq_is_announced_waits_for_the_old_cooldown_and_then_takes_effect() {
    let s = Sandbox::new();
    s.commit(1, "30d", "");
    s.ping();
    s.commit(2, "3d", "");

    // 見張りが新しい seq を見つけ、差分つきの通知を1件だけ開く
    s.set_now("2030-01-01T01:00:00Z");
    s.will(&["tick"])
        .assert()
        .success()
        .stdout(contains("WILL の新しい版（seq 2）が保留中です"))
        .stdout(contains("警告から発動までの猶予（grace）: 30日 → 3日"))
        .stdout(contains("の通知を Issue #"));
    s.will(&["tick"]).assert().success();
    let notices = s.notices();
    assert_eq!(notices.len(), 1, "2回目の tick は増やさない");
    let body = notices[0]["body"].as_str().unwrap();
    assert!(
        body.starts_with("<!-- will:change/0 seq=2 digest=sha256:"),
        "{body}"
    );
    assert_eq!(notices[0]["author"], WATCHER);
    assert!(body.contains("@example"));
    let (_, detail) = body
        .split_once("予行だけです。何も消さず、誰にも渡さず、何も公開しません。\n\n")
        .unwrap();
    assert!(
        detail.contains("警告から発動までの猶予（grace）: 30日 → 3日"),
        "{body}"
    );
    assert!(
        detail.lines().all(|l| l.starts_with("    ")),
        "差分は字下げのコード（中の文字が Markdown や @ として働かない）: {body}"
    );
    assert!(body.contains("旧い版の"), "{body}");

    // 待ち（既定14日）の前: 旧い版。ちょうど: 新しい版
    s.will(&["status", "--as-of", "2030-01-15T00:59:59Z"])
        .assert()
        .success()
        .stdout(contains("WILL: seq 1"))
        .stdout(contains("保留中"))
        .stdout(contains("あと 0日 0時間 0分"));
    s.will(&["status", "--as-of", "2030-01-15T01:00:00Z"])
        .assert()
        .success()
        .stdout(contains("WILL: seq 2"))
        .stdout(contains("保留中").not());
}

#[test]
fn a_third_partys_notice_does_not_start_the_clock() {
    let s = Sandbox::new();
    let v1 = s.commit(1, "30d", "");
    s.ping();
    let v2 = s.commit(2, "3d", "");
    let _ = v1;
    let digest = {
        // 通知の指紋は WILL 全体の SHA-256
        let out = Process::new("sha256sum")
            .arg(s.path("store/WILL"))
            .output()
            .unwrap();
        let _ = v2;
        String::from_utf8(out.stdout).unwrap()[..64].to_string()
    };
    // 第三者（見張りではない作成者）が、過去の時刻で偽の通知を置く
    let fake = json!({"number": 2, "title": "will: change seq 2",
        "body": format!("<!-- will:change/0 seq=2 digest=sha256:{digest} -->\n"),
        "author": "mallory", "created_at": "2000-01-01T00:00:00Z"});
    s.issues("2031-01-01T00:00:00Z", &[pulse_issue(), fake]);
    s.will(&["status"])
        .assert()
        .success()
        .stdout(contains("WILL: seq 1"))
        .stdout(contains("通知してから始まります"));
}

#[test]
fn a_changed_author_stays_pending_until_the_old_key_pings() {
    let s = Sandbox::new();
    s.commit(1, "30d", "");
    s.ping();
    // 別の鍵に差し替えた WILL（push 権限だけの者が書ける）
    let attacker = s.path("attacker");
    let public = keygen(&attacker);
    let body = format!(
        "# WILL\n\n```will\nformat = \"will/0\"\nseq = 2\nauthor = \"{public}\"\n\n[pulse]\nwarn_after = \"30d\"\ngrace = \"30d\"\n\n[[owned]]\nid = \"repo\"\nkind = \"github-repo\"\nref = \"github.com/example/notes\"\naction = \"preserve\"\n```\n"
    );
    s.commit_text(&sign_with(&attacker, &body));
    s.set_now("2030-01-02T00:00:00Z");
    s.will(&["tick"]).assert().success();
    s.will(&["status", "--as-of", "2030-03-01T00:00:00Z"])
        .assert()
        .success()
        .stdout(contains("WILL: seq 1"))
        .stdout(contains("署名者（author）の鍵が変わる"))
        .stdout(contains("SHA256:"))
        .stdout(contains("旧い鍵で ping すると効きます"));
    // 本人が旧い鍵で ping すると、待ちが過ぎていれば効く
    s.set_now("2030-02-01T00:00:00Z");
    s.ping();
    s.will(&["status", "--as-of", "2030-02-01T00:00:01Z"])
        .assert()
        .success()
        .stdout(contains("WILL: seq 2"));
}

#[test]
fn a_rolled_back_head_is_flagged_and_the_largest_seq_still_counts() {
    let s = Sandbox::new();
    let v1 = s.commit(1, "30d", "");
    s.ping();
    s.commit(2, "3d", "");
    s.set_now("2030-01-01T01:00:00Z");
    s.will(&["tick"]).assert().success();
    s.commit_text(&v1); // 先頭を seq 1 に戻した
    s.will(&["status", "--as-of", "2030-01-20T00:00:00Z"])
        .assert()
        .success()
        .stdout(contains("巻き戻し"))
        .stdout(contains("WILL: seq 2"));
}

#[test]
fn a_history_rewrite_that_drops_an_announced_seq_is_detected() {
    let s = Sandbox::new();
    s.commit(1, "30d", "");
    s.ping();
    s.commit(2, "3d", "");
    s.set_now("2030-01-01T01:00:00Z");
    s.will(&["tick"]).assert().success();
    // force push 相当: seq 2 の commit を履歴から消す
    git(&s.path("store"), &["reset", "-q", "--hard", "HEAD~1"]);
    s.will(&["status"])
        .assert()
        .code(5)
        .stdout(contains("状態: 不明"))
        .stderr(contains("書き換え"));
    s.will(&["execute", "--dry-run"]).assert().code(5);
    s.will(&["tick"]).assert().code(5);
}

#[test]
fn an_unsigned_or_unreadable_tip_keeps_the_existing_exit_codes() {
    let s = Sandbox::new();
    let v1 = s.commit(1, "30d", "");
    s.ping();
    let unsigned = &v1[..v1.find("-----BEGIN SSH SIGNATURE-----").unwrap()];
    s.commit_text(unsigned);
    s.will(&["status"]).assert().code(3);
    let broken = v1.replace("[pulse]", "extra = 1\n\n[pulse]");
    let body = &broken[..broken.find("-----BEGIN SSH SIGNATURE-----").unwrap()];
    s.commit_text(&sign_with(&s.path("key"), body));
    s.will(&["status"]).assert().code(2);
}

#[test]
fn an_unsigned_version_in_the_middle_is_a_warning_and_never_effective() {
    let s = Sandbox::new();
    let v1 = s.commit(1, "30d", "");
    s.ping();
    s.commit_text(&v1[..v1.find("-----BEGIN SSH SIGNATURE-----").unwrap()]);
    s.commit(3, "30d", "");
    s.will(&["status"])
        .assert()
        .success()
        .stdout(contains("署名が無い"))
        .stdout(contains("欠番"));
}

#[test]
fn a_shallow_clone_is_unconfirmed() {
    let s = Sandbox::new();
    s.commit(1, "30d", "");
    s.commit(2, "3d", "");
    s.commit(3, "4d", "");
    let clone = s.path("clone");
    let status = Process::new("git")
        .args(["clone", "-q", "--depth", "1"])
        .arg(format!("file://{}", s.path("store").display()))
        .arg(&clone)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap();
    assert!(status.success());
    fs::copy(s.path("store/issues.json"), clone.join("issues.json")).unwrap();
    let mut command = Command::cargo_bin("will").unwrap();
    command
        .current_dir(s.path("work"))
        .env("HOME", s.dir.path())
        .env("GIT_CEILING_DIRECTORIES", s.dir.path())
        .args(["--repo", "example/notes", "--local-store"])
        .arg(&clone)
        .arg("status");
    command
        .assert()
        .code(5)
        .stdout(contains("状態: 不明"))
        .stderr(contains("未確認"))
        .stderr(contains("浅い clone"));
}

#[test]
fn the_dry_run_shows_the_pending_change_and_its_diff_before_the_plan() {
    let s = Sandbox::new();
    s.commit(1, "30d", "");
    s.ping();
    s.commit(2, "3d", "");
    s.set_now("2030-01-01T01:00:00Z");
    s.will(&["execute", "--dry-run"])
        .assert()
        .success()
        .stdout(contains("対象の WILL: "))
        .stdout(contains("seq 1"))
        .stdout(contains("WILL の履歴について"))
        .stdout(contains("差分（旧い版 → 新しい版）"))
        .stdout(contains("30日 → 3日"));
}

#[test]
fn a_secret_in_a_pushed_will_never_reaches_the_notice() {
    let s = Sandbox::new();
    s.commit(1, "30d", "");
    s.ping();
    let secret = "ghp_Q7xK2mP9vL4nR8sT1wY5zB3cD6fG0hJ2kM4n";
    let body = format!(
        "# WILL\n\n```will\nformat = \"will/0\"\nseq = 2\nauthor = \"{}\"\n\n[pulse]\nwarn_after = \"30d\"\ngrace = \"30d\"\n\n[[owned]]\nid = \"repo\"\nkind = \"github-repo\"\nref = \"github.com/example/{secret}\"\naction = \"preserve\"\n```\n",
        s.public
    );
    s.commit_text(&sign_with(&s.path("key"), &body));
    s.set_now("2030-01-01T01:00:00Z");
    s.will(&["tick"])
        .assert()
        .success()
        .stdout(contains(secret).not());
    let notices = s.notices();
    assert_eq!(notices.len(), 1);
    assert!(!notices[0]["body"].as_str().unwrap().contains(secret));
    assert!(notices[0]["body"]
        .as_str()
        .unwrap()
        .contains("表示しません"));
}
