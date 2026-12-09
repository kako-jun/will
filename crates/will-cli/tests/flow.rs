//! 手元のファイルと偽の `gh` を使った通しの試験。実際の GitHub には触れない。
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command as Process;

use assert_cmd::Command;
use predicates::str::contains;
use tempfile::TempDir;

/// 一時の鍵・作業ディレクトリ・設定の置き場。
fn sandbox() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let status = Process::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
        .arg(dir.path().join("key"))
        .status()
        .unwrap();
    assert!(status.success());
    fs::create_dir(dir.path().join("work")).unwrap();
    dir
}

fn will(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("will").unwrap();
    command
        .current_dir(root.join("work"))
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("GIT_CEILING_DIRECTORIES", root)
        .env_remove("GITHUB_REPOSITORY")
        .env_remove("GITHUB_STEP_SUMMARY")
        .args(args);
    command
}

fn local(root: &Path, args: &[&str]) -> Command {
    let mut command = will(root, args);
    command.arg("--local-store").arg(root.join("store"));
    command
}

fn push(root: &Path) {
    fs::copy(root.join("work/WILL"), root.join("store/WILL")).unwrap();
}

fn set_up(root: &Path) {
    let key = root.join("key");
    local(root, &["init", "--key", key.to_str().unwrap()])
        .assert()
        .success();
    will(root, &["sign"]).assert().success();
    push(root);
}

#[test]
fn golden_path_with_local_store() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);

    local(root, &["status"])
        .assert()
        .success()
        .stdout(contains("状態: 不明"));
    local(root, &["ping"]).assert().success();
    local(root, &["tick"])
        .assert()
        .success()
        .stdout(contains("状態: 脈あり"));
    local(root, &["execute", "--dry-run"])
        .assert()
        .success()
        .stdout(contains("— 保存"));

    // 31日後として読むと警告になる
    let path = root.join("store/issues.json");
    let store = fs::read_to_string(&path).unwrap();
    let later = (chrono::Utc::now() + chrono::TimeDelta::days(31)).to_rfc3339();
    fs::write(
        &path,
        store.replacen('{', &format!("{{\"now\": \"{later}\","), 1),
    )
    .unwrap();
    local(root, &["status"])
        .assert()
        .success()
        .stdout(contains("状態: 警告"));
}

#[test]
fn refuses_when_in_doubt() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    let signed = fs::read_to_string(root.join("store/WILL")).unwrap();

    local(root, &["execute"]).assert().code(1);

    fs::write(root.join("store/WILL"), signed.replace("30d", "31d")).unwrap();
    local(root, &["execute", "--dry-run"]).assert().code(3);
    local(root, &["tick"]).assert().code(3);

    fs::write(
        root.join("store/WILL"),
        signed.replace("\"preserve\"", "\"close\""),
    )
    .unwrap();
    local(root, &["execute", "--dry-run"]).assert().code(2);

    fs::remove_file(root.join("store/WILL")).unwrap();
    local(root, &["status"]).assert().code(4);
}

/// 呼ばれた内容を記録し、決まった応答を返す偽の `gh`。
const FAKE_GH: &str = r#"#!/bin/sh
echo "$*" >> "$FAKE/calls"
now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
case "$*" in
  *"--method POST"*"/comments"*)
    jq --arg t "$now" '. + {created_at: $t, updated_at: $t}' > "$FAKE/comment"
    cat "$FAKE/comment" ;;
  *"--method POST"*)
    cat > /dev/null
    echo '{"number":1,"title":"will: pulse","author_association":"OWNER"}' > "$FAKE/issue"
    cat "$FAKE/issue" ;;
  *"issues?state=all"*)
    if [ -f "$FAKE/issue" ]; then echo "[$(cat "$FAKE/issue")]"; else echo '[]'; fi ;;
  *"/comments?"*)
    if [ -f "$FAKE/comment" ]; then echo "[$(cat "$FAKE/comment")]"; else echo '[]'; fi ;;
  *"contents/WILL"*) cat "$FAKE/../work/WILL" ;;
  *) echo "HTTP 404" >&2; exit 1 ;;
esac
"#;

#[test]
fn github_adapter_writes_only_the_pulse_issue_and_comment() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let fake = root.join("fake");
    fs::create_dir(&fake).unwrap();
    fs::write(fake.join("gh"), FAKE_GH).unwrap();
    fs::set_permissions(fake.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", fake.display(), std::env::var("PATH").unwrap());
    let run = |args: &[&str]| {
        let mut command = will(root, args);
        command
            .env("PATH", &path)
            .env("FAKE", &fake)
            .args(["--repo", "example/notes"]);
        command.assert()
    };

    let key = root.join("key");
    run(&["init", "--key", key.to_str().unwrap()]).success();
    will(root, &["sign"]).assert().success();
    run(&["ping"]).success();
    run(&["tick"]).success().stdout(contains("状態: 脈あり"));
    run(&["status"])
        .success()
        .stdout(contains("見張り: 未取得"));
    run(&["execute", "--dry-run"])
        .success()
        .stdout(contains("github.com/example/notes"));

    let calls = fs::read_to_string(fake.join("calls")).unwrap();
    let writes: Vec<&str> = calls.lines().filter(|l| l.contains("--method")).collect();
    assert_eq!(
        writes,
        [
            "api --method POST repos/example/notes/issues --input -",
            "api --method POST repos/example/notes/issues/1/comments --input -",
        ]
    );
}
