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
assoc=${FAKE_ASSOC:-$assoc}
# 失敗の注入。FAIL は何もせず失敗、LOSE は書き込みを済ませてから応答だけ失う
if [ -n "$FAIL" ]; then
  case "$*" in *"$FAIL"*) cat > /dev/null; printf '%s\n' "HTTP 500" >&2; exit 1 ;; esac
fi
reply() {
  if [ -n "$LOSE" ]; then printf '%s\n' "HTTP 502" >&2; exit 1; fi
  cat "$FAKE/new"
}
case "$*" in
  *"--method POST"*"/comments"*)
    n=$(number "$4")
    [ -f "$FAKE/comments-$n" ] || printf '%s\n' '[]' > "$FAKE/comments-$n"
    jq --arg t "$now" --arg l "$login" --arg k "$kind" --arg a "$assoc" \
      '. + {created_at: $t, updated_at: $t, author_association: $a, user: {login: $l, type: $k}}' > "$FAKE/new"
    jq --slurpfile c "$FAKE/new" '. + $c' "$FAKE/comments-$n" > "$FAKE/tmp" && mv "$FAKE/tmp" "$FAKE/comments-$n"
    reply ;;
  *"--method POST"*)
    jq --slurpfile all "$FAKE/issues" --arg t "$now" --arg l "$login" --arg k "$kind" --arg a "$assoc" \
      '. + {number: (([$all[0][].number] | max // 0) + 1), state: "open", created_at: $t, author_association: $a, user: {login: $l, type: $k}}' > "$FAKE/new"
    jq --slurpfile i "$FAKE/new" '. + $i' "$FAKE/issues" > "$FAKE/tmp" && mv "$FAKE/tmp" "$FAKE/issues"
    reply ;;
  *"--method PATCH"*)
    n=$(number "$4")
    cat > /dev/null
    jq --argjson n "$n" 'map(if .number == $n then .state = "closed" else . end)' "$FAKE/issues" > "$FAKE/tmp" && mv "$FAKE/tmp" "$FAKE/issues"
    jq --argjson n "$n" '.[] | select(.number == $n)' "$FAKE/issues" ;;
  "api user")
    if [ -n "$USER_ERROR" ]; then printf '%s\n' "$USER_ERROR" >&2; exit 1; fi
    if [ "$kind" = User ] && [ -z "$HIDE_USER" ]; then
      printf '{"login":"%s"}\n' "$login"
    else
      printf '%s\n' "gh: Resource not accessible by integration (HTTP 403)" >&2; exit 1
    fi ;;
  *"lastEditedAt"*)
    # 通知の Issue の編集の記録（まとめて問い合わせる）。$FAKE/edited-<番号> があれば編集済み
    out=""
    i=0
    for arg in "$@"; do
      case "$arg" in n[0-9]*=*) num=${arg#*=}
        if [ -f "$FAKE/edited-$num" ]; then e='"2020-01-01T00:00:00Z"'; else e=null; fi
        out="$out\"i$i\":{\"number\":$num,\"lastEditedAt\":$e,\"includesCreatedEdit\":false,\"userContentEdits\":{\"totalCount\":0},\"timelineItems\":{\"totalCount\":0}},"
        i=$((i+1)) ;; esac
    done
    printf '%s\n' "{\"data\":{\"repository\":{${out%,}}}}" ;;
  *"commits?path=WILL"*)
    if [ -f "$FAKE/commits" ]; then cat "$FAKE/commits"
    elif [ -f "$FAKE/WILL" ]; then printf '%s\n' '[{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","commit":{"committer":{"date":"2020-01-01T00:00:00Z"}}}]'
    else printf '%s\n' '[]'; fi ;;
  *"issues?state=all"*) cat "$FAKE/issues" ;;
  *"issues?state=open"*) jq 'map(select(.state == "open"))' "$FAKE/issues" ;;
  *"/comments?"*)
    n=$(number "$3")
    if [ -f "$FAKE/comments-$n" ]; then cat "$FAKE/comments-$n"; else printf '%s\n' '[]'; fi ;;
  *"contents/WILL"*)
    for last; do :; done
    sha=$(printf '%s' "$last" | sed 's/.*ref=//')
    if [ -f "$FAKE/WILL-$sha" ]; then cat "$FAKE/WILL-$sha"
    elif [ -f "$FAKE/WILL" ]; then cat "$FAKE/WILL"
    else printf '%s\n' "gh: Not Found (HTTP 404)" >&2; exit 1; fi ;;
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
            .env_remove("FAKE_ASSOC")
            .env_remove("FAIL")
            .env_remove("LOSE")
            .env_remove("HIDE_USER")
            .env_remove("USER_ERROR")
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
fn a_user_token_writes_nothing_and_says_so() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    for _ in 0..3 {
        s.actions(&["tick"])
            .env("FAKE_USER", "example")
            .assert()
            .code(1)
            .stderr(contains("github.token"));
    }
    // 開く前だけでなく、記録と閉じる操作もしない
    s.add_issue(warning_issue(2, BOT, "Bot", "NONE", "2026-02-01T00:00:00Z"));
    s.actions(&["tick"])
        .env("FAKE_USER", "example")
        .assert()
        .code(1);
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn a_token_whose_owner_stays_hidden_opens_at_most_one_warning() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    let tick = || {
        let mut command = s.actions(&["tick"]);
        command.env("FAKE_USER", "example").env("HIDE_USER", "1");
        command.assert().code(1)
    };
    tick().stderr(contains("github.token"));
    for _ in 0..3 {
        tick().stderr(contains("増やさない"));
    }
    assert_eq!(s.writes().len(), 1, "{}", s.calls());
}

#[test]
fn an_unknown_token_identity_writes_nothing() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.actions(&["tick"])
        .env("FAIL", "api user")
        .assert()
        .code(4);
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn a_rate_limit_or_another_403_is_not_taken_for_the_watcher() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    for error in [
        "gh: API rate limit exceeded for installation ID 1. (HTTP 403)",
        "gh: You have exceeded a secondary rate limit. (HTTP 403)",
        "gh: Too Many Requests (HTTP 429)",
        "gh: Forbidden (HTTP 403)",
        "gh: Resource not accessible by integration (HTTP 500)",
    ] {
        s.actions(&["tick"])
            .env("USER_ERROR", error)
            .assert()
            .code(4);
        assert!(s.writes().is_empty(), "{error}: {}", s.calls());
    }
}

#[test]
fn another_bots_record_is_not_counted_and_does_not_pile_up() {
    let s = overdue();
    s.write_json(
        "fake/comments-2",
        &json!([{"body": format!("{TRIGGER}\n"), "created_at": OLD, "updated_at": OLD,
                 "author_association": "NONE", "user": {"login": "other-app[bot]", "type": "Bot"}}]),
    );
    for _ in 0..2 {
        s.actions(&["tick"])
            .assert()
            .code(1)
            .stderr(contains("増やさない"));
    }
    assert!(s.writes().is_empty(), "{}", s.calls());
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

// ---- 部分失敗と再実行 ----

const OLD: &str = "2026-02-01T00:00:00Z";
const OPEN: &str = "api --method POST repos/example/notes/issues --input -";
const RECORD: &str = "api --method POST repos/example/notes/issues/2/comments --input -";

fn count(s: &Sandbox, name: &str) -> usize {
    s.read_json(name).as_array().unwrap().len()
}

/// 偽の GitHub に、猶予の過ぎた見張りの警告（#2）がある状態。
fn overdue() -> Sandbox {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.add_issue(warning_issue(2, BOT, "Bot", "NONE", OLD));
    s
}

#[test]
fn a_warning_that_failed_to_open_is_opened_once_later() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.actions(&["tick"])
        .env("FAIL", "--method POST")
        .assert()
        .code(4)
        .stdout(contains("書き込みを中断しました"));
    assert_eq!(count(&s, "fake/issues"), 1);
    for _ in 0..2 {
        s.actions(&["tick"]).assert().success();
    }
    assert_eq!(count(&s, "fake/issues"), 2);
}

#[test]
fn a_warning_opened_without_a_reply_is_not_opened_again() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.actions(&["tick"]).env("LOSE", "1").assert().code(4);
    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("状態: 警告"));
    assert_eq!(count(&s, "fake/issues"), 2);
    assert_eq!(s.writes(), [OPEN]);
}

#[test]
fn a_failed_record_is_retried_and_kept_to_one() {
    let s = overdue();
    s.actions(&["tick"])
        .env("FAIL", "--method POST")
        .assert()
        .code(4);
    assert!(!s.path("fake/comments-2").exists());
    for _ in 0..2 {
        s.actions(&["tick"]).assert().success();
    }
    assert_eq!(count(&s, "fake/comments-2"), 1);
    assert_eq!(count(&s, "fake/issues"), 2);
}

#[test]
fn a_record_posted_without_a_reply_is_not_posted_again() {
    let s = overdue();
    s.actions(&["tick"]).env("LOSE", "1").assert().code(4);
    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("記録済み"));
    assert_eq!(count(&s, "fake/comments-2"), 1);
}

#[test]
fn a_close_that_failed_halfway_is_finished_by_the_next_run() {
    let s = overdue();
    s.add_issue(warning_issue(3, BOT, "Bot", "NONE", "2026-02-02T00:00:00Z"));
    s.laptop(&["ping", "--key"])
        .arg(s.path("key"))
        .assert()
        .success();
    s.actions(&["tick"])
        .env("FAIL", "PATCH repos/example/notes/issues/3 ")
        .assert()
        .code(4);
    let states = || {
        let issues = s.read_json("fake/issues");
        [issues[1]["state"].clone(), issues[2]["state"].clone()]
    };
    assert_eq!(states(), [json!("closed"), json!("open")]);
    s.actions(&["tick"]).assert().success();
    assert_eq!(states(), [json!("closed"), json!("closed")]);
}

#[test]
fn a_stale_warning_that_cannot_be_closed_stops_before_opening_a_new_one() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    // 最後の脈より前の警告
    s.add_issue(warning_issue(2, BOT, "Bot", "NONE", "2025-01-01T00:00:00Z"));
    s.actions(&["tick"])
        .env("FAIL", "--method PATCH")
        .assert()
        .code(4);
    assert_eq!(count(&s, "fake/issues"), 2);
    assert!(!s.writes().iter().any(|w| w.contains("POST")));
}

// ---- 読めないときは書かない ----

#[test]
fn nothing_is_written_when_any_read_fails() {
    let s = overdue();
    for fail in [
        "contents/WILL",
        "issues?state=all",
        "issues/1/comments?",
        "issues?state=open",
        "issues/2/comments?",
    ] {
        s.actions(&["tick"]).env("FAIL", fail).assert().code(4);
        assert!(s.writes().is_empty(), "{fail}: {}", s.calls());
    }
}

#[test]
fn a_warning_without_a_creation_time_stops_everything() {
    let s = overdue();
    let mut issues = s.read_json("fake/issues");
    issues[1].as_object_mut().unwrap().remove("created_at");
    s.write_json("fake/issues", &issues);
    s.actions(&["tick"]).assert().code(4);
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn a_tampered_will_leaves_open_warnings_alone() {
    let s = overdue();
    let will = fs::read_to_string(s.path("fake/WILL")).unwrap();
    fs::write(s.path("fake/WILL"), will.replacen("30d", "1d", 1)).unwrap();
    s.actions(&["tick"]).assert().code(3);
    assert!(s.writes().is_empty(), "{}", s.calls());
}

// ---- 書いてよい場所 ----

#[test]
fn only_the_exact_actions_flag_allows_writing() {
    let s = overdue();
    for value in ["", "false", "TRUE", "1"] {
        s.laptop(&["tick"])
            .env("GITHUB_ACTIONS", value)
            .assert()
            .success()
            .stdout(contains("書きません"));
    }
    // 読むだけのコマンドは、Actions の中でも書かない
    s.actions(&["status"]).assert().success();
    s.actions(&["execute", "--dry-run"]).assert().success();
    assert!(s.writes().is_empty(), "{}", s.calls());
}

// ---- 閉じた・編集した・複数の警告、他の作成者 ----

#[test]
fn a_closed_or_edited_warning_is_not_evidence_and_grace_restarts() {
    let cases: [(&str, &str); 3] = [
        ("state", "closed"),
        ("title", "will: warning (読んだ)"),
        ("body", "読んだ\n<!-- will:warning/0 -->\n"),
    ];
    for (field, value) in cases {
        let s = overdue();
        let mut issues = s.read_json("fake/issues");
        issues[1][field] = json!(value);
        s.write_json("fake/issues", &issues);
        s.actions(&["tick"])
            .assert()
            .success()
            .stdout(contains("状態: 警告"))
            .stdout(contains("#3 を開きました"));
        assert_eq!(s.writes(), [OPEN], "{field}");
    }
}

#[test]
fn a_warning_with_text_appended_by_the_web_editor_still_counts() {
    let s = overdue();
    let mut issues = s.read_json("fake/issues");
    issues[1]["body"] = json!(format!("{MARKER}\r\n追記\r\n"));
    s.write_json("fake/issues", &issues);
    s.actions(&["tick"]).assert().success();
    assert_eq!(s.writes(), [RECORD]);
}

#[test]
fn the_newest_of_several_warnings_delays_the_record() {
    let s = overdue();
    let now = text(Utc::now());
    s.add_issue(warning_issue(3, BOT, "Bot", "NONE", &now));
    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("状態: 警告"))
        .stdout(contains("警告の Issue #3"));
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn a_marked_issue_from_an_insider_or_another_bot_blocks_opening() {
    for (login, kind, association) in [
        ("example", "User", "OWNER"),
        ("friend", "User", "MEMBER"),
        ("friend", "User", "COLLABORATOR"),
        ("other-app[bot]", "Bot", "NONE"),
    ] {
        let s = Sandbox::new();
        s.github_silent_since_pulse();
        s.add_issue(warning_issue(2, login, kind, association, OLD));
        s.actions(&["tick"]).assert().code(1).stderr(contains("#2"));
        assert!(s.writes().is_empty(), "{login}: {}", s.calls());
    }
}

#[test]
fn an_insiders_comment_cannot_suppress_the_record() {
    let s = overdue();
    for association in ["OWNER", "MEMBER", "COLLABORATOR"] {
        s.write_json(
            "fake/comments-2",
            &json!([{"body": format!("{TRIGGER}\n"), "created_at": OLD, "updated_at": OLD,
                     "author_association": association, "user": {"login": "friend", "type": "User"}}]),
        );
        s.actions(&["tick"])
            .assert()
            .success()
            .stdout(contains("に記録しました"));
        assert_eq!(count(&s, "fake/comments-2"), 2, "{association}");
    }
}

#[test]
fn the_watchers_record_on_a_later_page_is_counted() {
    let s = overdue();
    let comment = |body: String, login: &str, kind: &str| {
        json!([{"body": body, "created_at": OLD, "updated_at": OLD,
                "author_association": "NONE", "user": {"login": login, "type": kind}}])
        .to_string()
    };
    let pages =
        comment("読んだ".into(), "example", "User") + &comment(format!("{TRIGGER}\n"), BOT, "Bot");
    fs::write(s.path("fake/comments-2"), pages).unwrap();
    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("記録済み"));
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn an_invalid_pulse_does_not_close_the_warning() {
    let s = overdue();
    let mut comments = s.read_json("fake/comments-1");
    let now = text(Utc::now());
    comments
        .as_array_mut()
        .unwrap()
        .push(json!({"body": "生きてます", "created_at": now, "updated_at": now}));
    s.write_json("fake/comments-1", &comments);
    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("状態: 発動（予行）"));
    assert_eq!(s.writes(), [RECORD]);
}

#[test]
fn a_token_that_does_not_look_like_an_insider_does_not_pile_up_warnings() {
    for association in ["CONTRIBUTOR", "NONE"] {
        let s = Sandbox::new();
        s.github_silent_since_pulse();
        for _ in 0..3 {
            s.actions(&["tick"])
                .env("FAKE_USER", "member")
                .env("FAKE_ASSOC", association)
                .assert()
                .code(1);
        }
        assert!(s.writes().is_empty(), "{association}: {}", s.calls());
    }
}

// ---- 短い期間 ----

#[test]
fn allowed_short_periods_work_for_every_command_and_are_labelled() {
    let s = Sandbox::new();
    s.set_periods("15m", "30d");
    s.sign(&["--allow-short"]);
    s.github_silent_since_pulse();
    s.add_issue(warning_issue(2, BOT, "Bot", "NONE", OLD));
    s.actions(&["status", "--allow-short"])
        .assert()
        .success()
        .stdout(contains("テスト用の短い期間"));
    s.actions(&["execute", "--dry-run", "--allow-short"])
        .assert()
        .success();
    s.actions(&["tick", "--allow-short"]).assert().success();
    assert!(s.read_json("fake/comments-2")[0]["body"]
        .as_str()
        .unwrap()
        .contains("テスト用の短い期間"));
    // 許可を外した見張りは、開いた警告があっても何も書かない
    s.actions(&["ping", "--allow-short", "--key"])
        .arg(s.path("key"))
        .assert()
        .success();
    let before = s.writes().len();
    s.actions(&["tick"]).assert().code(2);
    assert_eq!(s.writes().len(), before);
}

// ---- ひな形の bash ----

/// action の `run: |` の中身を、順に取り出す（ひな形のワークフローは action を呼ぶだけ）。
fn template_scripts() -> Vec<String> {
    let template = include_str!("../../../action.yml");
    let mut scripts = Vec::new();
    let mut lines = template.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim() != "run: |" {
            continue;
        }
        let mut script = String::new();
        while let Some(body) = lines.peek().and_then(|l| l.strip_prefix("        ")) {
            script.push_str(body);
            script.push('\n');
            lines.next();
        }
        scripts.push(script);
    }
    scripts
}

#[test]
fn the_last_step_passes_inputs_as_single_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("will");
    fs::write(
        &fake,
        "#!/bin/sh\nfor a in \"$@\"; do printf '<%s>' \"$a\"; done\nexit \"${CODE:-0}\"\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let script = template_scripts().pop().unwrap();
    let run = |allow: &str, as_of: &str, code: &str| {
        let output = Process::new("bash")
            .args(["--noprofile", "--norc", "-eo", "pipefail", "-c", &script])
            .current_dir(dir.path())
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("HOME", dir.path())
            .env("WILL_ALLOW_SHORT", allow)
            .env("AS_OF", as_of)
            .env("CODE", code)
            .output()
            .unwrap();
        (
            String::from_utf8(output.stdout).unwrap(),
            output.status.code().unwrap(),
        )
    };
    assert_eq!(run("false", "", "0"), ("<tick>".into(), 0));
    assert_eq!(run("true", "", "0"), ("<tick><--allow-short>".into(), 0));
    for not_true in ["", "TRUE", "yes", "true "] {
        assert_eq!(run(not_true, "", "0").0, "<tick>", "{not_true:?}");
    }
    for value in [
        "2027-02-15T00:00:00Z",
        "x --allow-short",
        "--help",
        "$(touch pwned)",
        "`touch pwned`",
        "\"; touch pwned; \"",
        "a\ntouch pwned",
        "*",
        " ",
    ] {
        assert_eq!(
            run("false", value, "0"),
            (format!("<tick><--as-of={value}>"), 0)
        );
    }
    assert!(!dir.path().join("pwned").exists());
    // will の失敗はステップの失敗になる
    assert_eq!(run("false", "", "4").1, 4);
}

#[test]
fn the_last_step_with_the_real_binary_never_writes_for_any_as_of_input() {
    let s = overdue();
    let script = template_scripts().pop().unwrap();
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_will"));
    let path = format!(
        "{}:{}:{}",
        binary.parent().unwrap().display(),
        s.path("bin").display(),
        std::env::var("PATH").unwrap()
    );
    for (value, code) in [
        ("2027-02-15T00:00:00Z", 0),
        ("--help", 1),
        ("2027-02-15T00:00:00Z --allow-short", 1),
        (" ", 1),
        ("2027-02-15", 1),
    ] {
        let status = Process::new("bash")
            .args(["--noprofile", "--norc", "-c", &script])
            .current_dir(s.path("work"))
            .env("PATH", &path)
            .env("HOME", s.dir.path())
            .env("XDG_CONFIG_HOME", s.path("config"))
            .env("FAKE", s.path("fake"))
            .env("GITHUB_ACTIONS", "true")
            .env("GITHUB_REPOSITORY", "example/notes")
            .env("GIT_CEILING_DIRECTORIES", s.dir.path())
            .env_remove("GITHUB_STEP_SUMMARY")
            .env_remove("FAKE_USER")
            .env_remove("FAKE_ASSOC")
            .env_remove("FAIL")
            .env_remove("LOSE")
            .env("WILL_ALLOW_SHORT", "false")
            .env("AS_OF", value)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code), "{value:?}");
    }
    assert!(s.writes().is_empty(), "{}", s.calls());
}

// ---- WILL の書き換え: 見張りが通知を1件だけ開き、古くなれば閉じる ----

const V1: &str = "1111111111111111111111111111111111111111";
const V2: &str = "2222222222222222222222222222222222222222";
const V3: &str = "3333333333333333333333333333333333333333";

impl Sandbox {
    /// 偽の GitHub の履歴を、新しい順の commit にする。中身は `fake/WILL-<sha>`。
    fn github_history(&self, shas: &[&str]) {
        let list: Vec<Value> = shas
            .iter()
            .map(|sha| json!({"sha": sha, "commit": {"committer": {"date": "2020-01-01T00:00:00Z"}}}))
            .collect();
        self.write_json("fake/commits", &Value::Array(list));
    }

    /// `work/WILL` の seq と猶予を書き換えて署名し、`fake/WILL-<sha>` に置く。
    fn version(&self, sha: &str, seq: u64, grace: &str) {
        let path = self.path("work/WILL");
        let text = fs::read_to_string(&path).unwrap();
        let text = regex_free_replace(&text, "seq = ", seq);
        let text = text.replace("grace = \"30d\"", &format!("grace = \"{grace}\""));
        let text = text.replace("grace = \"3d\"", &format!("grace = \"{grace}\""));
        fs::write(&path, text).unwrap();
        self.sign(&[]);
        fs::copy(
            self.path("fake/WILL"),
            self.path(&format!("fake/WILL-{sha}")),
        )
        .unwrap();
    }

    fn change_notices(&self) -> Vec<Value> {
        self.read_json("fake/issues")
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["title"].as_str().unwrap().starts_with("will: change"))
            .cloned()
            .collect()
    }
}

/// `seq = <数字>` の行の数字を置き換える。
fn regex_free_replace(text: &str, key: &str, value: u64) -> String {
    text.lines()
        .map(|line| {
            let number = line
                .strip_prefix(key)
                .map_or("", |rest| rest.split('#').next().unwrap_or(""));
            if number.trim().parse::<u64>().is_ok() {
                format!("{key}{value}")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

#[test]
fn the_watcher_opens_one_change_notice_and_closes_it_when_it_goes_stale() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.version(V1, 1, "30d");
    s.version(V2, 2, "3d");
    s.github_history(&[V2, V1]);

    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("の通知を Issue #"));
    s.actions(&["tick"]).assert().success();
    let notices = s.change_notices();
    assert_eq!(notices.len(), 1, "2回目は増やさない: {}", s.calls());
    let notice = &notices[0];
    assert_eq!(notice["user"]["login"], BOT);
    assert_eq!(notice["title"], "will: change seq 2");
    let body = notice["body"].as_str().unwrap();
    assert!(
        body.starts_with("<!-- will:change/0 seq=2 digest=sha256:"),
        "{body}"
    );
    assert!(
        body.contains("警告から発動までの猶予（grace）: 30日 → 3日"),
        "{body}"
    );
    assert!(body.contains("@example"));
    // 書き込んだのは、Issue の作成だけ（通知の分）。コメントも別の Issue も増えない
    let change_posts = s
        .writes()
        .iter()
        .filter(|w| w.contains("--method POST") && w.ends_with("/issues --input -"))
        .count();
    assert!(change_posts >= 1);

    // 本人が seq 3 で旧い内容に署名し直した（取り消し）。通知は古くなり、見張りが閉じる
    s.version(V3, 3, "30d");
    s.github_history(&[V3, V2, V1]);
    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("変更の通知の Issue #"))
        .stdout(contains("を閉じました"));
    // 取り消した版にも、取り消しの時刻の根拠として通知が1件残る（旧い保留の通知は閉じる）
    let notices = s.change_notices();
    assert_eq!(notices.len(), 2, "{}", s.calls());
    assert_eq!(notices[0]["state"], "closed");
    assert_eq!(notices[1]["title"], "will: change seq 3");
}

#[test]
fn an_edited_notice_is_not_counted_and_the_watcher_opens_a_fresh_one() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.version(V1, 1, "30d");
    s.version(V2, 2, "3d");
    s.github_history(&[V2, V1]);
    s.actions(&["tick"]).assert().success();
    let first = s.change_notices()[0]["number"].as_u64().unwrap();
    // 書き込み権限者が、通知の Issue を後から編集した（作成時刻は昔のまま）
    fs::write(s.path(&format!("fake/edited-{first}")), "").unwrap();
    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("作成の後に編集されている"))
        .stdout(contains("の通知を Issue #"));
    assert_eq!(s.change_notices().len(), 2);
}

#[test]
fn when_the_edit_record_cannot_be_read_the_state_is_unknown_and_nothing_is_written() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.version(V1, 1, "30d");
    s.version(V2, 2, "3d");
    s.github_history(&[V2, V1]);
    s.actions(&["tick"]).assert().success();
    let before = s.writes().len();
    s.actions(&["tick"])
        .env("FAIL", "lastEditedAt")
        .assert()
        .code(4);
    assert_eq!(s.writes().len(), before);
}

#[test]
fn a_laptop_or_as_of_run_never_opens_a_change_notice() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.version(V1, 1, "30d");
    s.version(V2, 2, "3d");
    s.github_history(&[V2, V1]);
    s.laptop(&["tick"])
        .assert()
        .success()
        .stdout(contains("保留中"));
    s.actions(&["tick", "--as-of", "2026-06-01T00:00:00Z"])
        .assert()
        .success();
    assert!(s.change_notices().is_empty());
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn another_bots_or_an_insiders_notice_is_not_the_watchers_so_it_does_not_suppress_ours() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.version(V1, 1, "30d");
    s.version(V2, 2, "3d");
    s.github_history(&[V2, V1]);
    let digest = {
        let out = Process::new("sha256sum")
            .arg(s.path("fake/WILL"))
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()[..64].to_string()
    };
    let marker = format!("<!-- will:change/0 seq=2 digest=sha256:{digest} -->\n");
    for (n, login, kind, assoc) in [
        (5, "other[bot]", "Bot", "NONE"),
        (6, "example", "User", "OWNER"),
    ] {
        s.add_issue(
            json!({"number": n, "title": "will: change seq 2", "state": "open",
            "body": marker, "created_at": "2000-01-01T00:00:00Z",
            "author_association": assoc, "user": {"login": login, "type": kind}}),
        );
    }
    s.actions(&["tick"])
        .assert()
        .success()
        .stdout(contains("の通知を Issue #"));
    let ours: Vec<Value> = s
        .change_notices()
        .into_iter()
        .filter(|i| i["user"]["login"] == BOT)
        .collect();
    assert_eq!(ours.len(), 1);
}

#[test]
fn a_notice_that_keeps_being_edited_stops_after_a_few_and_becomes_unknown() {
    let s = Sandbox::new();
    s.github_silent_since_pulse();
    s.version(V1, 1, "30d");
    s.version(V2, 2, "3d");
    s.github_history(&[V2, V1]);
    for _ in 0..4 {
        s.actions(&["tick"]).assert().success();
        for notice in s.change_notices() {
            let n = notice["number"].as_u64().unwrap();
            fs::write(s.path(&format!("fake/edited-{n}")), "").unwrap();
        }
    }
    assert_eq!(s.change_notices().len(), 4);
    let before = s.writes().len();
    s.actions(&["tick"])
        .assert()
        .code(5)
        .stdout(contains("状態: 不明"));
    assert_eq!(s.writes().len(), before, "もう通知を開かない");
}

/// action の最後の手順（tick）の `env:` の行を取り出す。
fn last_step_env() -> Vec<String> {
    let action = include_str!("../../../action.yml");
    let last = action.rsplit_once("    - if: ").unwrap().1;
    let env = last.split_once("      env:\n").unwrap().1;
    env.lines()
        .take_while(|l| l.starts_with("        "))
        .map(|l| l.trim().to_string())
        .filter(|l| !l.starts_with('#'))
        .collect()
}

#[test]
fn the_last_step_gets_inputs_and_a_fixed_token_only_through_the_environment() {
    let action = include_str!("../../../action.yml");
    // スクリプトには式を埋め込まない
    let scripts = template_scripts();
    assert!(scripts.len() >= 4);
    for script in &scripts {
        assert!(!script.contains("${{"), "{script}");
    }
    assert!(scripts.last().unwrap().contains("will \"${args[@]}\""));
    // tick を動かすかは、版を確かめる手順の出力で決める（入力を式で比べない）
    assert!(action.contains("    - if: steps.source.outputs.mode == 'tick'\n"));
    assert_eq!(
        last_step_env(),
        [
            "GH_TOKEN: ${{ github.token }}",
            "WILL_ALLOW_SHORT: ${{ steps.source.outputs.allow_short }}",
            "AS_OF: ${{ inputs.as-of }}",
        ]
    );
    // トークンの入力は無く、GH_TOKEN は1か所で github.token に固定
    let inputs = action
        .split_once("\ninputs:\n")
        .unwrap()
        .1
        .split_once("\nruns:\n")
        .unwrap()
        .0;
    let names: Vec<&str> = inputs
        .lines()
        .filter_map(|l| l.strip_prefix("  "))
        .filter(|l| !l.starts_with(' ') && !l.starts_with('#'))
        .filter_map(|l| l.strip_suffix(':'))
        .collect();
    assert_eq!(names, ["as-of", "allow-short", "self-test"]);
    assert_eq!(action.matches("GH_TOKEN").count(), 1);
    assert!(!action.to_lowercase().contains("inputs.token"));
    assert!(!action.contains("secrets."));

    // as-of と allow-short は、両方あっても1つずつの引数になる
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("will");
    fs::write(
        &fake,
        "#!/bin/sh\nfor a in \"$@\"; do printf '<%s>' \"$a\"; done\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Process::new("bash")
        .args(["--noprofile", "--norc", "-c", scripts.last().unwrap()])
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env("WILL_ALLOW_SHORT", "true")
        .env("AS_OF", "2027-02-15T00:00:00Z --x")
        .env("GH_TOKEN", "secret-token")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "<tick><--allow-short><--as-of=2027-02-15T00:00:00Z --x>"
    );
    // 環境変数が無いときは set -u で失敗する（入力を取りこぼして素通りしない）
    let status = Process::new("bash")
        .args(["--noprofile", "--norc", "-c", scripts.last().unwrap()])
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env_remove("WILL_ALLOW_SHORT")
        .env_remove("AS_OF")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success());
}
