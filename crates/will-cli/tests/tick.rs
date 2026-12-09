//! 見張り（`tick`）: 警告の Issue、猶予、発動（予行）の記録、脈で戻る。
//! 手元の保存と、状態を持つ偽の `gh` を使う。実際の GitHub には触れない。
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};

use assert_cmd::Command;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use predicates::str::contains;
use serde_json::{json, Value};
use tempfile::TempDir;

/// 最後の脈の時刻。WILL の期間は警告まで30日、猶予30日。
const PULSE: &str = "2026-01-01T00:00:00Z";
const BOT: &str = "github-actions[bot]";
const MARKER: &str = "<!-- will:warning/0 -->";
const TRIGGER: &str = "<!-- will:triggered-dry-run/0 -->";

/// Issue とコメントを `$FAKE` に持つ偽の `gh`。投稿者は `$FAKE_USER`（省略時は Actions の bot）。
const STATEFUL_GH: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE/calls"
now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
login=${FAKE_USER:-github-actions[bot]}
kind=Bot
assoc=CONTRIBUTOR
if [ "$login" != "github-actions[bot]" ]; then kind=User; assoc=OWNER; fi
number() { printf '%s\n' "$1" | sed 's,.*/issues/\([0-9]*\).*,\1,'; }
case "$*" in
  *"--method POST"*"/comments"*)
    n=$(number "$4")
    [ -f "$FAKE/comments-$n" ] || printf '%s\n' '[]' > "$FAKE/comments-$n"
    jq --arg t "$now" --arg l "$login" --arg k "$kind" --arg a "$assoc" \
      '. + {created_at: $t, updated_at: $t, author_association: $a, user: {login: $l, type: $k}}' > "$FAKE/new"
    jq --slurpfile c "$FAKE/new" '. + $c' "$FAKE/comments-$n" > "$FAKE/tmp" && mv "$FAKE/tmp" "$FAKE/comments-$n"
    cat "$FAKE/new" ;;
  *"--method POST"*)
    jq --slurpfile all "$FAKE/issues" --arg t "$now" --arg l "$login" --arg k "$kind" --arg a "$assoc" \
      '. + {number: (([$all[0][].number] | max // 0) + 1), state: "open", created_at: $t, author_association: $a, user: {login: $l, type: $k}}' > "$FAKE/new"
    jq --slurpfile i "$FAKE/new" '. + $i' "$FAKE/issues" > "$FAKE/tmp" && mv "$FAKE/tmp" "$FAKE/issues"
    cat "$FAKE/new" ;;
  *"--method PATCH"*)
    n=$(number "$4")
    cat > /dev/null
    jq --argjson n "$n" 'map(if .number == $n then .state = "closed" else . end)' "$FAKE/issues" > "$FAKE/tmp" && mv "$FAKE/tmp" "$FAKE/issues"
    jq --argjson n "$n" '.[] | select(.number == $n)' "$FAKE/issues" ;;
  *"issues?state=all"*) cat "$FAKE/issues" ;;
  *"issues?state=open"*) jq 'map(select(.state == "open"))' "$FAKE/issues" ;;
  *"/comments?"*)
    n=$(number "$3")
    if [ -f "$FAKE/comments-$n" ]; then cat "$FAKE/comments-$n"; else printf '%s\n' '[]'; fi ;;
  *"contents/WILL"*)
    if [ -f "$FAKE/WILL" ]; then cat "$FAKE/WILL"; else printf '%s\n' "gh: Not Found (HTTP 404)" >&2; exit 1; fi ;;
  "api repos/example/notes")
    if [ -n "$NO_REPO" ]; then printf '%s\n' "gh: Not Found (HTTP 404)" >&2; exit 1; fi
    printf '%s\n' '{"permissions":{"push":true}}' ;;
  *) printf '%s\n' "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
esac
"#;

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

fn text(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

struct Sandbox {
    dir: TempDir,
}

impl Sandbox {
    /// 署名つきの WILL を置き、偽の `gh` と手元の保存の両方を用意する。
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["work", "store", "fake", "bin"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let status = Process::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
            .arg(dir.path().join("key"))
            .status()
            .unwrap();
        assert!(status.success());
        let s = Self { dir };
        let gh = s.path("bin/gh");
        fs::write(&gh, STATEFUL_GH).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        s.local(&["init", "--key"])
            .arg(s.path("key"))
            .assert()
            .success();
        s.sign(&[]);
        s.write_json("fake/issues", &json!([]));
        s
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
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
            .args(args);
        command
    }

    fn local(&self, args: &[&str]) -> Command {
        let mut command = self.will(&["--repo", "example/notes", "--local-store"]);
        command.arg(self.path("store")).args(args);
        command
    }

    /// 偽の `gh` を使う、手元からの実行。
    fn laptop(&self, args: &[&str]) -> Command {
        let path = format!(
            "{}:{}",
            self.path("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let mut command = self.will(&["--repo", "example/notes"]);
        command
            .env("PATH", path)
            .env("FAKE", self.path("fake"))
            .env_remove("FAKE_USER")
            .env_remove("NO_REPO")
            .args(args);
        command
    }

    /// Actions の中の実行。
    fn actions(&self, args: &[&str]) -> Command {
        let mut command = self.laptop(args);
        command.env("GITHUB_ACTIONS", "true");
        command
    }

    /// 署名して「既定ブランチ」に載せる。
    fn sign(&self, flags: &[&str]) {
        self.will(&["sign", "--key"])
            .arg(self.path("key"))
            .args(flags)
            .assert()
            .success();
        for place in ["store/WILL", "fake/WILL"] {
            fs::copy(self.path("work/WILL"), self.path(place)).unwrap();
        }
    }

    fn set_periods(&self, warn_after: &str, grace: &str) {
        let path = self.path("work/WILL");
        let will = fs::read_to_string(&path)
            .unwrap()
            .replace(
                "warn_after = \"30d\"",
                &format!("warn_after = \"{warn_after}\""),
            )
            .replace("grace = \"30d\"", &format!("grace = \"{grace}\""));
        fs::write(path, will).unwrap();
    }

    /// 本人の鍵で作った、`time` の脈の本文。
    fn pulse_body(&self, time: &str) -> String {
        let payload =
            format!("will-ping/0\ngithub.com/example/notes\nsha256:00\n{time}\nn-{time}\n");
        let mut child = Process::new("ssh-keygen")
            .args(["-Y", "sign", "-n", "will-ping", "-f"])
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
            .write_all(payload.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        format!("{payload}{}", String::from_utf8(output.stdout).unwrap())
    }

    fn read_json(&self, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.path(name)).unwrap()).unwrap()
    }

    fn write_json(&self, name: &str, value: &Value) {
        fs::write(self.path(name), serde_json::to_vec_pretty(value).unwrap()).unwrap();
    }

    /// 手元の保存の「いま」を固定する。
    fn set_now(&self, now: DateTime<Utc>) {
        let mut store = self.read_json("store/issues.json");
        store["now"] = json!(text(now));
        self.write_json("store/issues.json", &store);
    }

    /// 手元の保存に `time` の脈を置く。
    fn pulse_at(&self, time: DateTime<Utc>) {
        self.set_now(time);
        let mut store = self.read_json("store/issues.json");
        let body = self.pulse_body(&text(time));
        store["issues"][0]["comments"]
            .as_array_mut()
            .unwrap()
            .push(json!({"body": body, "created_at": text(time), "updated_at": text(time)}));
        self.write_json("store/issues.json", &store);
    }

    fn tick_at(&self, now: DateTime<Utc>) -> assert_cmd::assert::Assert {
        self.set_now(now);
        self.local(&["tick"]).assert().success()
    }

    /// 手元の保存の警告の Issue。(閉じたか, 記録のコメント数)
    fn local_warnings(&self) -> Vec<(bool, usize)> {
        self.read_json("store/issues.json")["issues"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["title"] == "will: warning")
            .map(|i| {
                (
                    i["closed"].as_bool().unwrap_or(false),
                    i["comments"].as_array().map_or(0, Vec::len),
                )
            })
            .collect()
    }

    /// 偽の GitHub に、脈の Issue（#1）と古い脈を置く。
    fn github_silent_since_pulse(&self) {
        self.write_json(
            "fake/issues",
            &json!([{"number": 1, "title": "will: pulse", "state": "open",
                     "author_association": "OWNER", "user": {"login": "example", "type": "User"}}]),
        );
        self.write_json(
            "fake/comments-1",
            &json!([{"body": self.pulse_body(PULSE), "created_at": PULSE, "updated_at": PULSE}]),
        );
    }

    fn add_issue(&self, issue: Value) {
        let mut issues = self.read_json("fake/issues");
        issues.as_array_mut().unwrap().push(issue);
        self.write_json("fake/issues", &issues);
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.path("fake/calls")).unwrap_or_default()
    }

    fn writes(&self) -> Vec<String> {
        self.calls()
            .lines()
            .filter(|l| l.contains("--method"))
            .map(String::from)
            .collect()
    }
}

fn warning_issue(number: u64, login: &str, kind: &str, association: &str, created: &str) -> Value {
    json!({"number": number, "title": "will: warning", "state": "open", "body": format!("{MARKER}\n"),
           "created_at": created, "author_association": association,
           "user": {"login": login, "type": kind}})
}

fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(snapshot(&path));
        } else {
            files.push((path.clone(), fs::read(path).unwrap()));
        }
    }
    files.sort();
    files
}

const DAY: TimeDelta = TimeDelta::days(1);
const SECOND: TimeDelta = TimeDelta::seconds(1);

#[test]
fn a_full_round_never_grows_however_often_it_runs() {
    let s = Sandbox::new();
    let pulse = at(PULSE);
    s.pulse_at(pulse);

    // 警告の1秒前は何も作らない
    s.tick_at(pulse + DAY * 30 - SECOND)
        .stdout(contains("状態: 脈あり"));
    assert!(s.local_warnings().is_empty());

    // 見張りが遅れても、猶予は Issue を開いた時刻から数える
    let opened = pulse + DAY * 40;
    s.tick_at(opened).stdout(contains("を開きました"));
    for hours in 1..4 {
        s.tick_at(opened + TimeDelta::hours(hours))
            .stdout(contains("状態: 警告"));
    }
    assert_eq!(s.local_warnings(), [(false, 0)]);

    s.tick_at(opened + DAY * 30 - SECOND)
        .stdout(contains("状態: 警告"));
    assert_eq!(s.local_warnings(), [(false, 0)]);
    s.tick_at(opened + DAY * 30)
        .stdout(contains("状態: 発動（予行）"))
        .stdout(contains("に記録しました"));
    s.tick_at(opened + DAY * 30 + SECOND)
        .stdout(contains("記録済み"));
    s.tick_at(opened + DAY * 90).stdout(contains("記録済み"));
    assert_eq!(s.local_warnings(), [(false, 1)]);

    // 脈で戻り、警告は閉じる。記録は消さない
    s.pulse_at(opened + DAY * 91);
    s.tick_at(opened + DAY * 91)
        .stdout(contains("状態: 脈あり"))
        .stdout(contains("閉じました"));
    s.tick_at(opened + DAY * 92)
        .stdout(contains("閉じました").count(0));
    assert_eq!(s.local_warnings(), [(true, 1)]);

    // 次の途絶は、新しい警告から猶予を数え直す
    let again = opened + DAY * 130;
    s.tick_at(again).stdout(contains("を開きました"));
    s.tick_at(again + DAY).stdout(contains("状態: 警告"));
    assert_eq!(s.local_warnings(), [(true, 1), (false, 0)]);
}

#[test]
fn a_warning_left_from_an_earlier_silence_does_not_shorten_the_next_one() {
    let s = Sandbox::new();
    let pulse = at(PULSE);
    s.pulse_at(pulse);
    s.tick_at(pulse + DAY * 30);
    // 脈が来たあと見張りが止まり、閉じる機会がないまま再び途絶えた
    s.pulse_at(pulse + DAY * 31);
    s.tick_at(pulse + DAY * 100)
        .stdout(contains("状態: 警告"))
        .stdout(contains("閉じました"))
        .stdout(contains("を開きました"));
    assert_eq!(s.local_warnings(), [(true, 0), (false, 0)]);
}

#[test]
fn closing_the_warning_by_hand_restarts_the_grace() {
    let s = Sandbox::new();
    let pulse = at(PULSE);
    s.pulse_at(pulse);
    s.tick_at(pulse + DAY * 30);
    let mut store = s.read_json("store/issues.json");
    store["issues"][1]["closed"] = json!(true);
    s.write_json("store/issues.json", &store);
    s.tick_at(pulse + DAY * 70)
        .stdout(contains("状態: 警告"))
        .stdout(contains("を開きました"));
}

#[test]
fn without_any_pulse_nothing_is_opened_or_closed() {
    let s = Sandbox::new();
    s.tick_at(at("2200-01-01T00:00:00Z"))
        .stdout(contains("状態: 不明"));
    assert!(s.local_warnings().is_empty());

    s.github_silent_since_pulse();
    s.write_json("fake/comments-1", &json!([]));
    s.add_issue(warning_issue(2, BOT, "Bot", "NONE", "2026-03-01T00:00:00Z"));
    s.actions(&["tick"]).assert().success();
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn as_of_writes_nothing_in_the_local_store() {
    let s = Sandbox::new();
    let pulse = at(PULSE);
    s.pulse_at(pulse);
    let check = |as_of: &str, expected: &str| {
        let before = snapshot(s.dir.path());
        for command in ["tick", "status"] {
            s.local(&[command, "--as-of", as_of])
                .assert()
                .success()
                .stdout(contains("何も書き込みません"))
                .stdout(contains(expected));
        }
        assert_eq!(snapshot(s.dir.path()), before);
    };
    check("2026-02-15T00:00:00Z", "猶予の中");
    check("2026-04-15T00:00:00Z", "発動（予行）の見込み");
    // 開いた警告があるとき、先の時刻を見ても記録しない
    s.tick_at(pulse + DAY * 30);
    check("2027-01-01T00:00:00Z", "状態: 発動（予行）");
    // 脈ありの時刻を見ても、閉じない
    check("2026-01-02T00:00:00Z", "状態: 脈あり");
    assert_eq!(s.local_warnings(), [(false, 0)]);
    s.local(&["tick", "--as-of", "2027-01-01"]).assert().code(1);
}

#[test]
fn as_of_writes_nothing_to_github() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    for as_of in ["2026-01-02T00:00:00Z", "2027-01-01T00:00:00Z"] {
        s.actions(&["tick", "--as-of", as_of]).assert().success();
        s.actions(&["status", "--as-of", as_of]).assert().success();
    }
    s.add_issue(warning_issue(2, BOT, "Bot", "NONE", "2026-02-01T00:00:00Z"));
    s.actions(&["tick", "--as-of", "2027-01-01T00:00:00Z"])
        .assert()
        .success()
        .stdout(contains("状態: 発動（予行）"));
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn on_github_one_warning_and_one_record_then_a_pulse_closes_it() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    for _ in 0..3 {
        s.actions(&["tick"])
            .assert()
            .success()
            .stdout(contains("状態: 警告"));
    }
    assert_eq!(
        s.writes(),
        ["api --method POST repos/example/notes/issues --input -"]
    );
    let mut issues = s.read_json("fake/issues");
    let body = issues[1]["body"].as_str().unwrap();
    assert!(
        body.starts_with(MARKER) && body.contains("@example"),
        "{body}"
    );

    // 猶予が過ぎた形にする
    issues[1]["created_at"] = json!("2026-02-01T00:00:00Z");
    s.write_json("fake/issues", &issues);
    for _ in 0..3 {
        s.actions(&["tick"])
            .assert()
            .success()
            .stdout(contains("状態: 発動（予行）"));
    }
    let record = s.read_json("fake/comments-2");
    assert_eq!(record.as_array().unwrap().len(), 1);
    let record = record[0]["body"].as_str().unwrap();
    assert!(
        record.starts_with(TRIGGER) && record.contains("予行"),
        "{record}"
    );

    s.laptop(&["ping", "--key"])
        .arg(s.path("key"))
        .assert()
        .success();
    for _ in 0..3 {
        s.actions(&["tick"])
            .assert()
            .success()
            .stdout(contains("状態: 脈あり"));
    }
    assert_eq!(
        s.writes(),
        [
            "api --method POST repos/example/notes/issues --input -",
            "api --method POST repos/example/notes/issues/2/comments --input -",
            "api --method POST repos/example/notes/issues/1/comments --input -",
            "api --method PATCH repos/example/notes/issues/2 --input -",
        ]
    );
}

#[test]
fn a_strangers_warning_is_neither_evidence_nor_touched() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    let old = "2026-02-01T00:00:00Z";
    s.add_issue(warning_issue(2, "stranger", "User", "NONE", old));
    s.add_issue(warning_issue(3, BOT, "User", "NONE", old)); // 名前だけ似せた利用者
    let mut unmarked = warning_issue(4, BOT, "Bot", "NONE", old); // 別の仕組みの Issue
    unmarked["body"] = json!("同じ題の別の Issue");
    s.add_issue(unmarked);
    let mut pr = warning_issue(5, BOT, "Bot", "NONE", old);
    pr["pull_request"] = json!({});
    s.add_issue(pr);

    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("状態: 警告"))
        .stdout(contains("#6 を開きました"));
    assert_eq!(
        s.writes(),
        ["api --method POST repos/example/notes/issues --input -"]
    );
}

#[test]
fn a_strangers_comment_does_not_stand_for_the_record() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.add_issue(warning_issue(2, BOT, "Bot", "NONE", "2026-02-01T00:00:00Z"));
    s.write_json(
        "fake/comments-2",
        &json!([{"body": format!("{TRIGGER}\n"), "created_at": PULSE, "updated_at": PULSE,
                 "author_association": "NONE", "user": {"login": "stranger", "type": "User"}}]),
    );
    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("に記録しました"));
    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("記録済み"));
    assert_eq!(s.writes().len(), 1, "{}", s.calls());
}

#[test]
fn unreadable_comments_on_the_warning_record_nothing() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.add_issue(warning_issue(2, BOT, "Bot", "NONE", "2026-02-01T00:00:00Z"));
    fs::write(s.path("fake/comments-2"), "{").unwrap();
    s.actions(&["tick"]).assert().code(4);
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn outside_actions_tick_writes_nothing() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.laptop(&["tick"])
        .assert()
        .success()
        .stdout(contains("状態: 警告"))
        .stdout(contains("書きません"));
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn a_token_that_is_not_the_watcher_does_not_pile_up_warnings() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.actions(&["tick"])
        .env("FAKE_USER", "example")
        .assert()
        .code(1)
        .stderr(contains("github.token"));
    for _ in 0..3 {
        s.actions(&["tick"])
            .env("FAKE_USER", "example")
            .assert()
            .code(1)
            .stderr(contains("増やさない"));
    }
    assert_eq!(s.writes().len(), 1, "{}", s.calls());
}

#[test]
fn short_periods_are_unreadable_unless_allowed() {
    let s = Sandbox::new();
    s.set_periods("15m", "15m");
    s.will(&["sign", "--key"])
        .arg(s.path("key"))
        .assert()
        .code(2)
        .stderr(contains("--allow-short"));
    s.sign(&["--allow-short"]);
    s.github_silent_since_pulse();
    for args in [&["tick"][..], &["status"], &["execute", "--dry-run"]] {
        s.actions(args).assert().code(2);
    }
    s.actions(&["ping", "--key"])
        .arg(s.path("key"))
        .assert()
        .code(2);
    assert!(s.writes().is_empty(), "{}", s.calls());

    s.actions(&["tick", "--allow-short"])
        .assert()
        .success()
        .stdout(contains("テスト用の短い期間"))
        .stdout(contains("15分"));
    let issues = s.read_json("fake/issues");
    assert!(issues[1]["body"]
        .as_str()
        .unwrap()
        .contains("テスト用の短い期間"));
}

#[test]
fn short_periods_hold_to_the_second() {
    let s = Sandbox::new();
    s.set_periods("15m", "15m");
    s.sign(&["--allow-short"]);
    let pulse = at(PULSE);
    s.pulse_at(pulse);
    let tick = |now| {
        s.set_now(now);
        s.local(&["tick", "--allow-short"]).assert().success()
    };
    let opened = pulse + TimeDelta::minutes(15);
    tick(opened - SECOND).stdout(contains("状態: 脈あり"));
    tick(opened).stdout(contains("を開きました"));
    let fired = opened + TimeDelta::minutes(15);
    tick(fired - SECOND).stdout(contains("状態: 警告"));
    tick(fired).stdout(contains("状態: 発動（予行）"));
}

#[test]
fn a_missing_will_is_explained_in_words() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    fs::remove_file(s.path("fake/WILL")).unwrap();
    fs::remove_file(s.path("store/WILL")).unwrap();
    for command in ["ping", "status", "tick"] {
        s.actions(&[command])
            .assert()
            .code(4)
            .stderr(contains("既定ブランチに WILL がありません"))
            .stderr(contains("404").count(0));
        s.local(&[command])
            .assert()
            .code(4)
            .stderr(contains("WILL がありません"));
    }
    s.actions(&["status"])
        .env("NO_REPO", "1")
        .assert()
        .code(4)
        .stderr(contains("読めません。リポの名前"));
    assert!(s.writes().is_empty(), "{}", s.calls());
}
