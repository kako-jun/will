//! 「迷ったら実行しない」「書くのは脈だけ」を CLI で確かめる。
//! 手元の保存と偽の `gh`（`fixtures/gh`）を使い、実際の GitHub には触れない。
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};

use assert_cmd::Command;
use predicates::str::contains;
use tempfile::TempDir;

const OLD: &str = "2020-01-01T00:00:00Z";
const REPO: &str = "github.com/example/notes";

struct Sandbox {
    dir: TempDir,
}

fn keygen(path: &Path, kind: &str, comment: &str) {
    let status = Process::new("ssh-keygen")
        .args(["-q", "-t", kind, "-N", "", "-C", comment, "-f"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["work", "store", "fake", "empty"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        keygen(&dir.path().join("key"), "ed25519", "someone@somehost");
        Self { dir }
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

    /// 偽の `gh` を PATH の先頭に置いた実行。
    fn with_fake_gh(&self) -> Command {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let path = format!("{}:{}", fixtures.display(), std::env::var("PATH").unwrap());
        let mut command = self.will(&[]);
        command
            .env("PATH", path)
            .env("FAKE", self.path("fake"))
            .env("GH_FAKE", self.path("fake"));
        command
    }

    fn github(&self, args: &[&str]) -> Command {
        let mut command = self.with_fake_gh();
        command.args(["--repo", "example/notes"]).args(args);
        command
    }

    /// 手元の保存で init と sign を済ませ、「既定ブランチ」に載せる。
    fn set_up(&self) {
        // 以前に GitHub で init した利用者の設定（試しの init は鍵を保存しない）
        fs::create_dir_all(self.path("config/will")).unwrap();
        let config = format!("key = {:?}\n", self.path("key"));
        fs::write(self.path("config/will/config.toml"), config).unwrap();
        self.local(&["init", "--key"])
            .arg(self.path("key"))
            .assert()
            .success();
        self.will(&["sign"]).assert().success();
        self.push();
    }

    fn push(&self) {
        fs::copy(self.path("work/WILL"), self.path("store/WILL")).unwrap();
    }

    fn reply(&self, name: &str, content: &str) {
        fs::write(self.path("fake").join(name), content).unwrap();
    }

    /// 署名つきの WILL と、関係者の脈の Issue（#1、コメントなし）がある GitHub。
    fn github_set_up(&self) {
        self.set_up();
        fs::copy(self.path("work/WILL"), self.path("fake/WILL")).unwrap();
        self.reply("repo", r#"{"permissions":{"push":true}}"#);
        self.reply("user", r#"{"login":"me"}"#);
        self.reply("issues", &format!("[{}]", issue(1, "OWNER")));
        self.reply("open-issues", "[]");
        self.reply("comments-1", "[]");
        let posted = format!(r#"{{"created_at":"{OLD}","updated_at":"{OLD}"}}"#);
        self.reply("posted-comment", &posted);
        self.reply("posted-issue", &issue(7, "OWNER"));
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

    /// 本人の鍵で作った脈のコメント（JSON）。時刻は固定の過去。
    fn pulse_json(&self) -> String {
        let payload = format!("will-ping/0\n{REPO}\nsha256:00\n{OLD}\nn\n");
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
        let body = format!("{payload}{}", String::from_utf8(output.stdout).unwrap());
        let body = body.replace('\n', "\\n");
        format!(r#"{{"body":"{body}","created_at":"{OLD}","updated_at":"{OLD}"}}"#)
    }

    /// 手元の保存の「いま」を固定する。
    fn set_now(&self, now: &str) {
        let path = self.path("store/issues.json");
        let store = fs::read_to_string(&path).unwrap();
        let store = store.replacen('{', &format!("{{\"now\": \"{now}\","), 1);
        fs::write(path, store).unwrap();
    }
}

fn issue(number: u64, association: &str) -> String {
    format!(
        r#"{{"number":{number},"title":"will: pulse","author_association":"{association}","user":{{"login":"x"}}}}"#
    )
}

/// ディレクトリ以下の全ファイルの中身。
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(snapshot(&path));
        } else {
            files.insert(path.clone(), fs::read(path).unwrap());
        }
    }
    files
}

#[test]
fn reading_commands_change_no_file() {
    let s = Sandbox::new();
    s.set_up();
    s.local(&["ping"]).assert().success();
    let before = snapshot(s.dir.path());
    s.local(&["status"]).assert().success();
    s.local(&["tick"]).assert().success();
    s.local(&["execute", "--dry-run"]).assert().success();
    assert_eq!(snapshot(s.dir.path()), before);
}

#[test]
fn reading_commands_write_nothing_to_github_even_without_a_pulse_issue() {
    let s = Sandbox::new();
    s.github_set_up();
    s.reply("issues", "[]");
    s.github(&["status"]).assert().success();
    s.github(&["tick"]).assert().success();
    s.github(&["execute", "--dry-run"]).assert().success();
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn execute_without_dry_run_never_contacts_github() {
    let s = Sandbox::new();
    s.github_set_up();
    s.github(&["execute"]).assert().code(1);
    assert_eq!(s.calls(), "");
}

#[test]
fn an_invalid_repo_name_is_refused_before_any_call() {
    let s = Sandbox::new();
    for repo in [
        "example",
        "example/..",
        "example/notes/issues",
        "a/b?x=1",
        "",
    ] {
        s.with_fake_gh()
            .args(["status", "--repo", repo])
            .assert()
            .code(1)
            .stderr(contains("<owner>/<repo>"));
    }
    assert_eq!(s.calls(), "");
}

#[test]
fn repo_flag_wins_over_the_environment() {
    let s = Sandbox::new();
    s.github_set_up();
    s.github(&["ping"])
        .env("GITHUB_REPOSITORY", "other/place")
        .assert()
        .code(1); // 偽の応答の時刻が古いので「無効」で終わる
    assert!(!s.calls().contains("other/place"), "{}", s.calls());
    assert!(s.calls().contains("repos/example/notes/"));
}

#[test]
fn a_failed_comment_fetch_on_one_issue_is_unknown_not_a_partial_judgement() {
    let s = Sandbox::new();
    s.github_set_up();
    s.reply(
        "issues",
        &format!("[{},{}]", issue(1, "OWNER"), issue(2, "NONE")),
    );
    s.reply("comments-1", &format!("[{}]", s.pulse_json()));
    // comments-2 が無いので、2つ目の取得は失敗する
    s.github(&["status"])
        .assert()
        .code(4)
        .stdout(contains("状態: 不明"))
        .stdout(predicates::str::is_match("警告|脈あり").unwrap().count(0));
}

#[test]
fn a_broken_second_page_is_not_a_partial_judgement() {
    let s = Sandbox::new();
    s.github_set_up();
    s.reply("comments-1", &format!("[{}]\n[{{\"body\":", s.pulse_json()));
    s.github(&["tick"])
        .assert()
        .code(4)
        .stdout(contains("状態: 不明"));
}

#[test]
fn a_pulse_on_the_second_page_is_counted() {
    let s = Sandbox::new();
    s.github_set_up();
    s.reply("comments-1", &format!("[][{}]", s.pulse_json()));
    s.github(&["status"])
        .assert()
        .success()
        .stdout(contains("状態: 警告"));
}

#[test]
fn an_unexpected_issue_list_never_leads_to_a_new_issue() {
    let s = Sandbox::new();
    s.github_set_up();
    for response in ["{\"message\":\"rate limit\"}", "<html>", "null", "[{}]"] {
        s.reply("issues", response);
        s.github(&["init", "--key"])
            .arg(s.path("key"))
            .assert()
            .code(4);
    }
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn a_repository_response_without_permissions_is_not_writable() {
    let s = Sandbox::new();
    s.github_set_up();
    s.reply("repo", "{}");
    fs::remove_file(s.path("work/WILL")).unwrap();
    s.github(&["init", "--key"])
        .arg(s.path("key"))
        .assert()
        .code(1);
    assert!(s.writes().is_empty());
    assert!(!s.path("work/WILL").exists());
}

#[test]
fn ping_writes_to_the_trusted_issue_not_a_strangers_lower_number() {
    let s = Sandbox::new();
    s.github_set_up();
    s.reply(
        "issues",
        &format!("[{},{}]", issue(1, "NONE"), issue(2, "OWNER")),
    );
    s.reply("comments-2", "[]");
    s.github(&["ping"]).assert().code(1); // 応答の時刻が古い
    assert_eq!(
        s.writes(),
        ["api --method POST repos/example/notes/issues/2/comments --input -"]
    );
}

#[test]
fn ping_posts_nothing_when_only_a_stranger_owns_the_pulse_issue() {
    let s = Sandbox::new();
    s.github_set_up();
    s.reply("issues", &format!("[{}]", issue(1, "NONE")));
    s.github(&["ping"]).assert().code(1);
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn a_pull_request_with_the_pulse_title_is_neither_read_nor_written() {
    let s = Sandbox::new();
    s.github_set_up();
    let pr = issue(1, "OWNER").replacen('{', r#"{"pull_request":{},"#, 1);
    s.reply("issues", &format!("[{pr}]"));
    s.reply("comments-1", &format!("[{}]", s.pulse_json()));
    s.github(&["status"])
        .assert()
        .success()
        .stdout(contains("状態: 不明"));
    s.github(&["ping"]).assert().code(1);
    assert!(s.writes().is_empty());
    assert!(!s.calls().contains("/comments"));
}

#[test]
fn a_comment_with_a_null_body_does_not_break_the_judgement() {
    let s = Sandbox::new();
    s.github_set_up();
    s.reply(
        "comments-1",
        &format!(r#"[{{"body":null,"created_at":"{OLD}","updated_at":"{OLD}"}}]"#),
    );
    s.github(&["status"])
        .assert()
        .success()
        .stdout(contains("状態: 不明"));
}

#[test]
fn ping_posts_nothing_for_an_unreadable_or_tampered_will() {
    let s = Sandbox::new();
    s.github_set_up();
    let signed = fs::read_to_string(s.path("fake/WILL")).unwrap();
    s.reply("WILL", &signed.replace("\"preserve\"", "\"delete\""));
    s.github(&["ping"]).assert().code(2);
    s.reply("WILL", &signed.replace("30d", "31d"));
    s.github(&["ping"]).assert().code(3);
    assert!(s.writes().is_empty(), "{}", s.calls());
}

#[test]
fn ping_posts_nothing_with_a_key_other_than_author() {
    let s = Sandbox::new();
    s.github_set_up();
    keygen(&s.path("other"), "ed25519", "other");
    s.github(&["ping", "--key"])
        .arg(s.path("other"))
        .assert()
        .code(3);
    assert!(s.writes().is_empty());
}

#[test]
fn a_will_that_is_not_utf8_is_uninterpretable() {
    let s = Sandbox::new();
    s.github_set_up();
    fs::write(s.path("fake/WILL"), [0xff, 0xfe, 0x00]).unwrap();
    s.github(&["ping"]).assert().code(2);
    assert!(s.writes().is_empty());
}

#[test]
fn ping_reports_failure_when_the_server_time_makes_it_invalid() {
    let s = Sandbox::new();
    s.github_set_up(); // 投稿の応答の時刻は 2020 年
    s.github(&["ping"])
        .assert()
        .code(1)
        .stderr(contains("無効"))
        .stdout(contains("脈を送りました").count(0));
}

#[test]
fn a_failed_init_can_be_rerun_without_overwriting_files() {
    let s = Sandbox::new();
    s.github_set_up();
    s.reply("issues", "[]");
    fs::remove_file(s.path("fake/posted-issue")).unwrap();
    let init = || {
        let mut command = s.github(&["init", "--key"]);
        command.arg(s.path("key"));
        command.assert()
    };
    let before = snapshot(&s.path("work"));
    init().code(4);
    s.reply("posted-issue", &issue(7, "OWNER"));
    init().success();
    assert_eq!(snapshot(&s.path("work")), before);
}

#[test]
fn init_with_a_non_ed25519_key_creates_nothing() {
    let s = Sandbox::new();
    keygen(&s.path("rsa"), "rsa", "rsa");
    s.local(&["init", "--key"])
        .arg(s.path("rsa"))
        .assert()
        .code(1);
    assert!(snapshot(&s.path("work")).is_empty());
    assert!(snapshot(&s.path("store")).is_empty());
}

#[test]
fn init_does_not_publish_the_key_comment() {
    let s = Sandbox::new();
    s.set_up();
    let will = fs::read_to_string(s.path("work/WILL")).unwrap();
    assert!(!will.contains("someone") && !will.contains("somehost"));
}

#[test]
fn sign_with_a_key_other_than_author_leaves_the_will_unchanged() {
    let s = Sandbox::new();
    s.set_up();
    keygen(&s.path("other"), "ed25519", "other");
    let before = snapshot(&s.path("work"));
    s.will(&["sign", "--key"])
        .arg(s.path("other"))
        .assert()
        .code(3);
    assert_eq!(snapshot(&s.path("work")), before);
}

#[test]
fn sign_of_an_unreadable_will_leaves_it_unchanged() {
    let s = Sandbox::new();
    s.set_up();
    let path = s.path("work/WILL");
    let signed = fs::read_to_string(&path).unwrap();
    fs::write(&path, signed.replace("\"preserve\"", "\"delete\"")).unwrap();
    let before = snapshot(&s.path("work"));
    s.will(&["sign"]).assert().code(2);
    assert_eq!(snapshot(&s.path("work")), before);
}

#[test]
fn sign_does_not_drop_text_written_after_the_old_signature() {
    let s = Sandbox::new();
    s.set_up();
    let path = s.path("work/WILL");
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all("追記\n".as_bytes()).unwrap();
    let before = fs::read(&path).unwrap();
    s.will(&["sign"]).assert().code(2);
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn signing_twice_gives_the_same_file() {
    let s = Sandbox::new();
    s.set_up();
    let before = fs::read(s.path("work/WILL")).unwrap();
    s.will(&["sign"]).assert().success();
    assert_eq!(fs::read(s.path("work/WILL")).unwrap(), before);
}

#[test]
fn sign_without_ssh_keygen_leaves_the_will_unchanged() {
    let s = Sandbox::new();
    s.set_up();
    let before = snapshot(&s.path("work"));
    s.will(&["sign"])
        .env("PATH", s.path("empty"))
        .assert()
        .code(1);
    assert_eq!(snapshot(&s.path("work")), before);
}

#[test]
fn sign_from_a_subdirectory_signs_the_repository_root_will() {
    let s = Sandbox::new();
    let status = Process::new("git")
        .args(["init", "-q"])
        .current_dir(s.path("work"))
        .env("HOME", s.dir.path())
        .env_remove("GIT_DIR")
        .status()
        .unwrap();
    assert!(status.success());
    s.local(&["init", "--key"])
        .arg(s.path("key"))
        .assert()
        .success();
    let sub = s.path("work/sub");
    fs::create_dir(&sub).unwrap();
    s.will(&["sign", "--key"])
        .arg(s.path("key"))
        .current_dir(&sub)
        .assert()
        .success();
    assert!(!sub.join("WILL").exists());
    let will = fs::read_to_string(s.path("work/WILL")).unwrap();
    assert!(will.contains("BEGIN SSH SIGNATURE"));
}

#[test]
fn a_broken_config_does_not_fall_back_to_the_default_key() {
    let s = Sandbox::new();
    s.set_up();
    fs::create_dir(s.path(".ssh")).unwrap();
    for (from, to) in [
        ("key", ".ssh/id_ed25519"),
        ("key.pub", ".ssh/id_ed25519.pub"),
    ] {
        fs::copy(s.path(from), s.path(to)).unwrap();
    }
    fs::write(s.path("config/will/config.toml"), "key = ").unwrap();
    s.local(&["ping"]).assert().code(1);
    let store = fs::read_to_string(s.path("store/issues.json")).unwrap();
    assert!(!store.contains("will-ping/"));
}

#[test]
fn missing_gh_is_unknown() {
    let s = Sandbox::new();
    s.will(&["status", "--repo", "example/notes"])
        .env("PATH", s.path("empty"))
        .assert()
        .code(4)
        .stdout(contains("状態: 不明"));
}

#[test]
fn a_broken_local_store_is_unknown() {
    let s = Sandbox::new();
    s.set_up();
    fs::write(s.path("store/issues.json"), "{").unwrap();
    s.local(&["status"])
        .assert()
        .code(4)
        .stdout(contains("状態: 不明"));
}

#[test]
fn long_silence_opens_a_warning_first_and_does_not_trigger_in_the_same_run() {
    let s = Sandbox::new();
    s.set_up();
    s.local(&["ping"]).assert().success();
    s.set_now("2200-01-01T00:00:00Z");
    s.local(&["tick"])
        .assert()
        .success()
        .stdout(contains("状態: 警告"))
        .stdout(contains("発動（予行）を").count(0));
    let store = fs::read_to_string(s.path("store/issues.json")).unwrap();
    assert!(store.contains("will:warning/0"));
    assert!(!store.contains("will:triggered"));
}

#[test]
fn shortening_the_period_takes_effect_on_the_next_read() {
    let s = Sandbox::new();
    s.set_up();
    s.local(&["ping"]).assert().success();
    let later = (chrono::Utc::now() + chrono::TimeDelta::days(2)).to_rfc3339();
    s.set_now(&later);
    s.local(&["status"])
        .assert()
        .stdout(contains("状態: 脈あり"));
    let path = s.path("work/WILL");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        text.replace("warn_after = \"30d\"", "warn_after = \"1d\""),
    )
    .unwrap();
    s.will(&["sign"]).assert().success();
    s.push();
    s.local(&["status"]).assert().stdout(contains("状態: 警告"));
}

#[test]
fn tick_records_unknown_in_the_summary_and_keeps_the_exit_code() {
    let s = Sandbox::new();
    s.set_up();
    let signed = fs::read_to_string(s.path("store/WILL")).unwrap();
    let broken = [
        (Some(signed.replace("\"preserve\"", "\"delete\"")), 2),
        (Some(signed.replace("30d", "31d")), 3),
        (None, 4),
    ];
    for (will, code) in broken {
        match will {
            Some(text) => fs::write(s.path("store/WILL"), text).unwrap(),
            None => fs::remove_file(s.path("store/WILL")).unwrap(),
        }
        let summary = s.path(&format!("summary-{code}"));
        s.local(&["tick"])
            .env("GITHUB_STEP_SUMMARY", &summary)
            .assert()
            .code(code);
        assert!(fs::read_to_string(summary).unwrap().contains("状態: 不明"));
    }
}

#[test]
fn tick_fails_when_the_summary_cannot_be_written() {
    let s = Sandbox::new();
    s.set_up();
    s.local(&["tick"])
        .env("GITHUB_STEP_SUMMARY", s.path("empty"))
        .assert()
        .code(1);
}

#[test]
fn workflow_template_can_write_issues_only_and_runs_one_at_a_time() {
    let template = include_str!("../../../templates/will.yml");
    assert_eq!(template.matches("permissions:").count(), 1);
    assert!(template.contains("permissions:\n  contents: read\n  issues: write\n\n"));
    assert_eq!(template.matches(": write").count(), 1);
    assert!(template.contains("concurrency:\n  group: will-tick\n  cancel-in-progress: false\n"));
    assert!(template.contains("allow-short: \"false\""));
    // 入力は action に渡すだけ。action の中で環境変数として渡し、スクリプトに埋め込まない
    assert_eq!(template.matches("${{ inputs.").count(), 1);
    assert!(template.contains("as-of: ${{ inputs.as_of }}"));
    let action = include_str!("../../../action.yml");
    assert!(action.contains("AS_OF: ${{ inputs.as-of }}"));
    assert!(action.contains("GH_TOKEN: ${{ github.token }}"));
}

/// `uses:` の値を、ファイルごとに取り出す（`- uses:` と `uses:` の両方）。
fn uses_values(file: &str) -> Vec<&str> {
    file.lines()
        .map(|l| l.trim_start().trim_start_matches("- "))
        .filter_map(|l| l.strip_prefix("uses:"))
        .map(str::trim)
        .collect()
}

#[test]
fn every_external_action_is_pinned_to_a_commit() {
    let files = [
        ("action.yml", include_str!("../../../action.yml")),
        ("ci.yml", include_str!("../../../.github/workflows/ci.yml")),
        (
            "release.yml",
            include_str!("../../../.github/workflows/release.yml"),
        ),
    ];
    for (name, file) in files {
        let uses = uses_values(file);
        // 読み取りの取りこぼしで素通りしないように、少なくとも1つはある
        assert!(!uses.is_empty(), "{name}");
        // 取り出せなかった uses: は、注釈か、スクリプトの echo か、入力の説明（description:）の中だけ
        for line in file.lines().filter(|l| l.contains("uses:")) {
            let before = line.split_once("uses:").unwrap().0;
            let step = before.trim_start().trim_start_matches("- ").is_empty();
            let text = line.trim_start();
            assert!(
                step || before.contains('#')
                    || text.starts_with("echo ")
                    || text.starts_with("description: "),
                "{name}: {line}"
            );
        }
        for value in uses {
            if value == "./" {
                continue;
            }
            let (action, rest) = value
                .split_once('@')
                .unwrap_or_else(|| panic!("{name}: {value}"));
            assert!(
                !action.is_empty() && !action.starts_with('.'),
                "{name}: {value}"
            );
            // 後ろは空か、版の注釈（# v4.4.0 など）だけ
            let (sha, comment) = rest.split_once(' ').unwrap_or((rest, ""));
            assert!(
                sha.len() == 40 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "{name}: {value}"
            );
            assert!(
                comment.is_empty() || comment.starts_with("# "),
                "{name}: {value}"
            );
        }
    }
    // 雛形の uses: は自分の action の1行だけ（版は init が書き込む）
    let template = include_str!("../../../templates/will.yml");
    assert_eq!(uses_values(template), ["kako-jun/will@unpinned.lock"]);
    assert_eq!(template.matches("uses:").count(), 1);
}

/// `jobs:` の下の各ジョブの、名前と本文。
fn jobs(workflow: &str) -> Vec<(&str, String)> {
    let body = workflow.split_once("\njobs:\n").unwrap().1;
    let mut jobs: Vec<(&str, String)> = Vec::new();
    for line in body.lines() {
        if let Some(name) = line
            .strip_prefix("  ")
            .filter(|l| !l.starts_with(' ') && !l.starts_with('#'))
            .and_then(|l| l.strip_suffix(':'))
        {
            jobs.push((name, String::new()));
        } else if let Some((_, text)) = jobs.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    jobs
}

#[test]
fn release_can_write_contents_only_in_the_job_that_publishes() {
    let release = include_str!("../../../.github/workflows/release.yml");
    let (head, _) = release.split_once("\njobs:\n").unwrap();
    // 既定は読み取りだけ
    assert!(
        head.contains("\npermissions:\n  contents: read\n"),
        "{head}"
    );
    assert!(!head.contains(": write"));
    assert_eq!(release.matches(": write").count(), 1);
    assert_eq!(release.matches("write").count(), 1);

    let jobs = jobs(release);
    let names: Vec<&str> = jobs.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["version", "build", "release"]);
    for (name, text) in &jobs {
        if text.contains("gh release create") {
            assert_eq!(*name, "release");
            assert!(
                text.contains("    permissions:\n      contents: write\n"),
                "{text}"
            );
            assert_eq!(text.matches("permissions:").count(), 1);
        } else {
            assert!(!text.contains("permissions:"), "{name}");
            assert!(!text.contains("write"), "{name}");
        }
    }
    // タグで動き、4ターゲットを出す
    assert!(release.contains("on:\n  push:\n    tags:\n      - \"v*\"\n"));
    let targets: Vec<&str> = release
        .lines()
        .filter_map(|l| l.trim().strip_prefix("target: "))
        .collect();
    assert_eq!(
        targets,
        [
            "x86_64-unknown-linux-gnu",
            "x86_64-apple-darwin",
            "aarch64-apple-darwin",
            "x86_64-pc-windows-msvc"
        ]
    );

    // 版の照合が通ってからビルドし、Releases は下書きで作って SHA256SUMS を添える。同じタグの実行は1つずつ
    let job = |name: &str| jobs.iter().find(|(n, _)| *n == name).unwrap().1.clone();
    assert!(job("build").contains("    needs: version\n"));
    assert!(job("release").contains("    needs: build\n"));
    let publish = job("release");
    let create = publish
        .lines()
        .find(|l| l.contains("gh release create"))
        .unwrap();
    assert!(create.contains(" --draft"), "{create}");
    assert!(publish.contains("sha256sum"));
    assert!(publish.contains("SHA256SUMS"));
    assert!(!release.contains("--publish") && !release.contains("draft=false"));
    let (_, concurrency) = head.split_once("\nconcurrency:\n").unwrap();
    assert!(
        concurrency.starts_with("  group: release-${{ inputs.tag || github.ref_name }}\n"),
        "{concurrency}"
    );

    // ci.yml は書き込みを持たない
    let ci = include_str!("../../../.github/workflows/ci.yml");
    assert!(ci.contains("\npermissions:\n  contents: read\n"));
    assert!(!ci.contains("write"));
}

/// release.yml の `version` ジョブの bash を、この crate で実際に動かす。
/// タグ（先頭の v を除く）が will-cli の版と同じときだけ通る。
#[test]
fn release_checks_that_the_tag_matches_the_crate_version() {
    let release = include_str!("../../../.github/workflows/release.yml");
    let job = jobs(release)
        .into_iter()
        .find(|(n, _)| *n == "version")
        .unwrap()
        .1;
    let script: String = job
        .split_once("      - run: |\n")
        .unwrap()
        .1
        .lines()
        .take_while(|l| l.is_empty() || l.starts_with("          "))
        .map(|l| format!("{}\n", l.strip_prefix("          ").unwrap_or("")))
        .collect();
    assert!(script.contains("TAG"), "{script}");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let run = |tag: &str| {
        let out = Process::new("bash")
            .args(["--noprofile", "--norc", "-c", &script])
            .current_dir(&root)
            .env("TAG", tag)
            .output()
            .unwrap();
        (out.status.success(), String::from_utf8(out.stderr).unwrap())
    };
    let version = env!("CARGO_PKG_VERSION");
    assert!(run(&format!("v{version}")).0);
    for tag in [
        version.to_string(),
        format!("v{version}.1"),
        format!("vv{version}"),
        format!("V{version}"),
        "v9999.0.0".to_string(),
        String::new(),
    ] {
        let (ok, stderr) = run(&tag);
        assert!(!ok, "{tag}");
        assert!(stderr.contains("will-cli の版"), "{tag}: {stderr}");
    }
}

/// 下書きの Releases はタグを占めないので、やり直すと同じタグの下書きがもう1つできうる。
/// Releases を作る手順より前に、同じタグの Releases（下書きを含む）があれば止める手順がある。
/// その bash を偽の `gh` で実際に動かす。
#[test]
fn release_stops_before_creating_a_second_release_for_the_same_tag() {
    use std::os::unix::fs::PermissionsExt;

    let release = include_str!("../../../.github/workflows/release.yml");
    let publish = jobs(release)
        .into_iter()
        .find(|(n, _)| *n == "release")
        .unwrap()
        .1;
    let steps: Vec<&str> = publish.split("\n      - ").collect();
    let view: Vec<usize> = (0..steps.len())
        .filter(|&i| steps[i].contains("gh release view"))
        .collect();
    let create: Vec<usize> = (0..steps.len())
        .filter(|&i| steps[i].contains("gh release create"))
        .collect();
    assert_eq!(view.len(), 1, "{publish}");
    assert_eq!(create.len(), 1, "{publish}");
    // 確かめる手順は、作る手順の直前
    assert_eq!(view[0] + 1, create[0], "{publish}");
    let step = steps[view[0]];
    // 作る手順と同じタグとトークンで確かめる
    for line in [
        "GH_TOKEN: ${{ github.token }}",
        "TAG: ${{ inputs.tag || github.ref_name }}",
    ] {
        assert!(step.contains(line), "{step}");
        assert!(steps[create[0]].contains(line), "{}", steps[create[0]]);
    }
    let script: String = step
        .split_once("run: |\n")
        .unwrap()
        .1
        .lines()
        .take_while(|l| l.is_empty() || l.starts_with("          "))
        .map(|l| format!("{}\n", l.strip_prefix("          ").unwrap_or("")))
        .collect();
    assert!(!script.contains("${{"), "{script}");

    let dir = tempfile::tempdir().unwrap();
    let gh = dir.path().join("gh");
    fs::write(
        &gh,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$CALLS\"\nprintf '%s\\n' \"$OUT\" >&2\nexit \"$CODE\"\n",
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    let calls = dir.path().join("calls");
    let run = |code: &str, out: &str| {
        let result = Process::new("bash")
            .args(["--noprofile", "--norc", "-c", &script])
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("CALLS", &calls)
            .env("CODE", code)
            .env("OUT", out)
            .env("TAG", "v0.1.0")
            .env("GITHUB_REPOSITORY", "example/will")
            .env("GH_TOKEN", "token")
            .output()
            .unwrap();
        (
            result.status.success(),
            String::from_utf8(result.stderr).unwrap(),
        )
    };
    // 既にある（下書きを含む）なら止める
    let (ok, stderr) = run("0", "");
    assert!(!ok);
    assert!(
        stderr.contains(
            "Releases v0.1.0 が既にあります（下書きを含む）。消してからやり直してください"
        ),
        "{stderr}"
    );
    // 無いと分かったときだけ通る
    let (ok, stderr) = run("1", "release not found");
    assert!(ok, "{stderr}");
    // 無いと確かめられなかった（ネットワーク・権限の失敗）なら止める
    for out in [
        "HTTP 401: Bad credentials",
        "error connecting to api.github.com",
        "",
    ] {
        let (ok, stderr) = run("1", out);
        assert!(!ok, "{out}");
        assert!(stderr.contains("確かめられませんでした"), "{out}: {stderr}");
    }
    // 呼ぶのは、そのタグとリポの view だけ
    let calls = fs::read_to_string(&calls).unwrap();
    assert!(calls
        .lines()
        .all(|l| l == "release view v0.1.0 --repo example/will --json tagName"));
}
