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
        .env_remove("GITHUB_ACTIONS")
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

/// 以前に GitHub で init した利用者の設定（試しの init は鍵を保存しない）。
fn configure(root: &Path) {
    fs::create_dir_all(root.join("config/will")).unwrap();
    let config = format!("key = {:?}\n", root.join("key"));
    fs::write(root.join("config/will/config.toml"), config).unwrap();
}

fn set_up(root: &Path) {
    configure(root);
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
printf '%s\n' "$*" >> "$FAKE/calls"
now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
case "$*" in
  *"--method POST"*"/comments"*)
    jq --arg t "$now" '. + {created_at: $t, updated_at: $t}' > "$FAKE/comment"
    cat "$FAKE/comment" ;;
  *"--method POST"*)
    cat > /dev/null
    printf '%s\n' '{"number":1,"title":"will: pulse","author_association":"OWNER"}' > "$FAKE/issue"
    cat "$FAKE/issue" ;;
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
    if [ -f "$FAKE/../work/WILL" ]; then printf '%s\n' '[{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","commit":{"committer":{"date":"2020-01-01T00:00:00Z"}}}]'; else printf '%s\n' '[]'; fi ;;
  *"issues?state=all"*)
    if [ -f "$FAKE/issue" ]; then printf '[%s]\n' "$(cat "$FAKE/issue")"; else printf '%s\n' '[]'; fi ;;
  *"issues?state=open"*) printf '%s\n' '[]' ;;
  *"/comments?"*)
    if [ -f "$FAKE/comment" ]; then printf '[%s]\n' "$(cat "$FAKE/comment")"; else printf '%s\n' '[]'; fi ;;
  *"contents/WILL"*) cat "$FAKE/../work/WILL" ;;
  "api repos/example/notes") printf '%s\n' '{"permissions":{"push":true}}' ;;
  *) printf '%s\n' "HTTP 404" >&2; exit 1 ;;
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

#[test]
fn sign_does_not_touch_other_files_or_follow_symlinks() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    let work = root.join("work");

    // 以前の固定名の一時ファイルが、通常ファイルでも symlink でも触られない
    fs::write(work.join("WILL.tmp"), "memo").unwrap();
    will(root, &["sign"]).assert().success();
    assert_eq!(fs::read_to_string(work.join("WILL.tmp")).unwrap(), "memo");

    let victim = root.join("victim");
    fs::write(&victim, "original").unwrap();
    fs::remove_file(work.join("WILL.tmp")).unwrap();
    std::os::unix::fs::symlink(&victim, work.join("WILL.tmp")).unwrap();
    let mode = fs::metadata(work.join("WILL")).unwrap().permissions();
    will(root, &["sign"]).assert().success();
    assert_eq!(fs::read_to_string(&victim).unwrap(), "original");
    let after = fs::symlink_metadata(work.join("WILL")).unwrap();
    assert!(after.is_file());
    assert_eq!(after.permissions(), mode);

    // WILL 自体が symlink なら拒む
    let real = root.join("real-will");
    fs::rename(work.join("WILL"), &real).unwrap();
    std::os::unix::fs::symlink(&real, work.join("WILL")).unwrap();
    let before = fs::read(&real).unwrap();
    will(root, &["sign"]).assert().code(1);
    assert_eq!(fs::read(&real).unwrap(), before);
}

#[test]
fn failed_sign_leaves_will_unchanged() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    let path = root.join("work/WILL");
    let before = fs::read(&path).unwrap();

    // 公開鍵はあるが秘密鍵が無いので、ssh-keygen が失敗する
    fs::remove_file(root.join("key")).unwrap();
    will(root, &["sign"]).assert().code(1);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read_dir(root.join("work")).unwrap().count(), 2); // WILL と .github
}

#[test]
fn crlf_is_refused_by_sign_and_readers() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    let path = root.join("work/WILL");
    let crlf = fs::read_to_string(&path).unwrap().replace('\n', "\r\n");
    fs::write(&path, &crlf).unwrap();

    will(root, &["sign"])
        .assert()
        .code(2)
        .stderr(contains("LF"));
    assert_eq!(fs::read_to_string(&path).unwrap(), crlf);
    push(root);
    local(root, &["status"]).assert().code(2);
}

#[test]
fn pulse_is_bound_to_the_repository() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    local(root, &["ping", "--repo", "Example/Notes"])
        .assert()
        .success();
    local(root, &["status", "--repo", "example/notes"])
        .assert()
        .success()
        .stdout(contains("状態: 脈あり"));
    local(root, &["status", "--repo", "example/other"])
        .assert()
        .success()
        .stdout(contains("状態: 不明"))
        .stdout(contains("別のリポ 1"));
}

#[test]
fn control_characters_are_escaped() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    fs::write(
        root.join("store/WILL"),
        "```will\nformat = \"will/0\" \u{1b}]0;x\u{7}\n```\n-----BEGIN SSH SIGNATURE-----\n-----END SSH SIGNATURE-----\n",
    )
    .unwrap();
    let summary = root.join("summary.md");
    let output = local(root, &["tick"])
        .env("GITHUB_STEP_SUMMARY", &summary)
        .assert()
        .code(2);
    let stderr = String::from_utf8(output.get_output().stderr.clone()).unwrap();
    let summary = fs::read_to_string(summary).unwrap();
    for text in [stderr, summary] {
        assert!(
            !text.contains('\u{1b}') && !text.contains('\u{7}'),
            "{text}"
        );
        assert!(text.contains("\\u{1b}"), "{text}");
    }
}

#[test]
fn closed_output_does_not_panic() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    let mut child = Process::new(assert_cmd::cargo::cargo_bin("will"))
        .current_dir(root.join("work"))
        .env("HOME", root)
        .args(["execute", "--dry-run", "--local-store"])
        .arg(root.join("store"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take()); // 読み手が先に閉じる
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// 権限と Issue の状態を環境変数で変えられる偽の `gh`。
const STRANGER_GH: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE/calls"
case "$*" in
  *"--method POST"*)
    cat > /dev/null
    printf '%s\n' '{"number":9,"title":"will: pulse","author_association":"NONE","user":{"login":"me"}}' > "$FAKE/issue"
    cat "$FAKE/issue" ;;
  *"issues?state=all"*)
    if [ -n "$EMPTY" ]; then exit 0; fi
    if [ -f "$FAKE/issue" ]; then printf '[%s]\n' "$(cat "$FAKE/issue")"; else printf '%s\n' '[]'; fi ;;
  "api user") printf '%s\n' '{"login":"Me"}' ;;
  "api repos/example/notes") printf '{"permissions":{"push":%s}}\n' "$PUSH" ;;
  *) printf '%s\n' "HTTP 404" >&2; exit 1 ;;
esac
"#;

fn fake_gh(root: &Path, script: &str) -> (std::path::PathBuf, String) {
    let fake = root.join("fake");
    fs::create_dir(&fake).unwrap();
    fs::write(fake.join("gh"), script).unwrap();
    fs::set_permissions(fake.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", fake.display(), std::env::var("PATH").unwrap());
    (fake, path)
}

#[test]
fn init_writes_only_with_permission_and_only_once() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let (fake, path) = fake_gh(root, STRANGER_GH);
    let key = root.join("key");
    let init = |push: &str, empty: &str| {
        let mut command = will(root, &["init", "--repo", "example/notes", "--key"]);
        command
            .arg(&key)
            .env("PATH", &path)
            .env("FAKE", &fake)
            .env("PUSH", push)
            .env("EMPTY", empty);
        command.assert()
    };
    let posts = || {
        fs::read_to_string(fake.join("calls"))
            .unwrap()
            .matches("--method POST")
            .count()
    };

    init("false", "")
        .code(1)
        .stdout(contains("github.com/example/notes"));
    assert_eq!(posts(), 0);
    assert!(!root.join("work/WILL").exists());

    // 一覧が空出力なら「0件」と見なさず、作らない
    init("true", "1").code(4);
    assert_eq!(posts(), 0);

    // 自分が作った Issue が関係者に見えなくても、作り直さない
    init("true", "").success();
    init("true", "").success();
    assert_eq!(posts(), 1);
}

#[test]
fn ping_shows_the_destination_before_posting() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    fs::remove_file(root.join("store/issues.json")).unwrap(); // 投稿は失敗する
    local(root, &["ping"])
        .assert()
        .code(1)
        .stdout(contains("行き先:"));
}

/// 雛形の版の置き場所は、そのままでは action を通らない。固定した SHA だけが通る。
#[test]
fn workflow_template_requires_a_pinned_version() {
    let template = include_str!("../../../templates/will.yml");
    assert!(template.contains("timeout-minutes:"));
    assert!(template.contains("- uses: kako-jun/will@unpinned.lock\n"));
    // 置き場所の値は git の枝やタグの名前になれない（いつか同名の枝やタグができても解決されない）
    let status = Process::new("git")
        .args(["check-ref-format", "refs/heads/unpinned.lock"])
        .status()
        .unwrap();
    assert!(!status.success());

    let sha = "0123456789abcdef0123456789abcdef01234567";
    for action_ref in [
        "",
        "main",
        "v1",
        "unpinned",
        "unpinned.lock",
        &sha.to_uppercase(),
    ] {
        assert_eq!(pinned(action_ref, "false"), None, "{action_ref}");
    }
    assert_eq!(pinned(sha, "false"), passed(sha, "tick"));
    assert_eq!(pinned(sha, "true"), None);
}

#[test]
fn init_writes_the_build_version_into_the_workflow() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    let workflow = fs::read_to_string(root.join("work/.github/workflows/will.yml")).unwrap();
    let rev = match env!("WILL_BUILD_SHA") {
        "" => "unpinned.lock",
        sha => sha,
    };
    let expected = format!("- uses: kako-jun/will@{rev}\n");
    assert!(workflow.contains(&expected), "{workflow}");
}

#[test]
fn trial_init_does_not_remember_the_key() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let key = root.join("key");
    local(root, &["init", "--key", key.to_str().unwrap()])
        .assert()
        .success()
        .stdout(contains("--key"));
    assert!(!root.join("config/will/config.toml").exists());
}

#[test]
fn sign_shows_the_target_and_what_happens_to_it() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    will(root, &["sign"])
        .assert()
        .success()
        .stdout(contains("github.com/example/example → 保存"));
}

// ---- action の版の検査（配布） ----

/// action.yml の `id: source` の手順（版を確かめる手順）の bash を取り出す。
fn source_script() -> String {
    let action = include_str!("../../../action.yml");
    let step = action.split_once("    - id: source\n").unwrap().1;
    let (head, body) = step.split_once("      run: |\n").unwrap();
    // run: | は id: source の手順のもの（次の手順より前にある）
    assert!(!head.contains("\n    - "), "{head}");
    body.lines()
        .take_while(|l| l.is_empty() || l.starts_with("        "))
        .map(|l| format!("{}\n", l.strip_prefix("        ").unwrap_or("")))
        .collect()
}

/// 版を確かめる手順に渡す環境変数。
struct Source<'a> {
    /// ランナーの github.action_ref に当たる値。手順はこれを読まない（入れ子では外側の版、composite では空になりうる）。
    /// 版が置き場所だけで決まることを確かめるため、ACTION_REF と GITHUB_ACTION_REF に入れて渡す
    action_ref: &'a str,
    action_path: &'a str,
    workspace: &'a str,
    self_test: &'a str,
    allow_short: &'a str,
}

/// 版を確かめる手順を動かした結果。
struct Ran {
    /// `$GITHUB_OUTPUT` の中身。失敗なら None
    output: Option<String>,
    stdout: String,
    stderr: String,
}

impl Source<'_> {
    fn run(&self) -> Ran {
        self.exec(None)
    }

    /// `$GITHUB_STEP_SUMMARY` を与えて動かす。
    fn exec(&self, summary: Option<&Path>) -> Ran {
        self.exec_with(summary, &[])
    }

    /// ほかの環境変数（ランナーの ImageOS など）も与えて動かす。
    fn exec_with(&self, summary: Option<&Path>, extra: &[(&str, &str)]) -> Ran {
        let script = source_script();
        assert!(script.contains("ACTION_PATH"), "{script}");
        assert!(!script.contains("ACTION_REF"), "{script}");
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        let mut command = Process::new("bash");
        command
            .args(["--noprofile", "--norc", "-c", &script])
            // Actions の中でテストしても、ランナーの GITHUB_* が混ざらないようにする
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
            .env("ACTION_REF", self.action_ref)
            .env("GITHUB_ACTION_REF", self.action_ref)
            .env("ACTION_PATH", self.action_path)
            .env("WORKSPACE", self.workspace)
            .env("SELF_TEST", self.self_test)
            .env("ALLOW_SHORT", self.allow_short)
            .env("GITHUB_OUTPUT", &output);
        if let Some(summary) = summary {
            command.env("GITHUB_STEP_SUMMARY", summary);
        }
        command.envs(extra.iter().copied());
        let result = command.output().unwrap();
        let stdout = String::from_utf8(result.stdout).unwrap();
        let stderr = String::from_utf8(result.stderr).unwrap();
        let ok = result.status.success();
        if !ok {
            let what = self.action_path;
            assert!(!output.exists(), "失敗したのに出力がある: {what:?}");
            assert!(!stderr.is_empty(), "失敗の理由が出ていない: {what:?}");
        }
        Ran {
            output: ok.then(|| fs::read_to_string(&output).unwrap()),
            stdout,
            stderr,
        }
    }
}

/// 利用者のリポ（uses: ./ ではない）の作業場所。
const OUTSIDE: &str = "/home/runner/work/notes/notes";

/// `uses: kako-jun/will@<rev>` で呼ばれたときの、Linux のランナー上の action の置き場所。
fn installed(rev: &str) -> String {
    format!("/home/runner/work/_actions/kako-jun/will/{rev}")
}

/// 利用者のワークフローの steps から `uses: kako-jun/will@<rev>` で呼んだ形で動かす。allow-short は "false"。
/// github.action_ref は composite action の中で空になりうるので、空で渡す（版は置き場所だけで決まる）。
fn pinned_with(rev: &str, self_test: &str, allow_short: &str) -> Ran {
    Source {
        action_ref: "",
        action_path: &installed(rev),
        workspace: OUTSIDE,
        self_test,
        allow_short,
    }
    .run()
}

fn pinned(rev: &str, self_test: &str) -> Option<String> {
    pinned_with(rev, self_test, "false").output
}

/// uses: ./ で、取り出したリポ自身を呼んだ形で動かす（版は空、置き場所は作業場所）。
fn local_with(path: &str, self_test: &str, allow_short: &str) -> Ran {
    Source {
        action_ref: "",
        action_path: path,
        workspace: path,
        self_test,
        allow_short,
    }
    .run()
}

/// 版を確かめる手順が通ったときの `$GITHUB_OUTPUT`（allow-short は "false"、ImageOS は無し）。
fn passed(sha: &str, mode: &str) -> Option<String> {
    Some(format!(
        "sha={sha}\nmode={mode}\nallow_short=false\nimage=unknown\n"
    ))
}

/// uses: ./ で取り出したリポの代わり。コミットを2つ作り、1つ目を取り出す
/// （github.sha と違う版を取り出した形）。一時ディレクトリと、取り出したコミットを返す。
fn checked_out() -> (TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = Process::new("git")
            .current_dir(dir.path())
            .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    let first = git(&["rev-parse", "HEAD"]);
    git(&["commit", "-q", "--allow-empty", "-m", "second"]);
    git(&["checkout", "-q", "--detach", &first]);
    (dir, first)
}

#[test]
fn action_accepts_only_exactly_forty_lowercase_hex_digits() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let digits = "0123456789012345678901234567890123456789";
    for ok in [sha, digits, "ffffffffffffffffffffffffffffffffffffffff"] {
        assert_eq!(pinned(ok, "false"), passed(ok, "tick"), "{ok}");
    }
    let mixed = format!("{}{}", sha[..39].to_uppercase(), &sha[39..]);
    for bad in [
        sha[..39].to_string(),                     // 39桁
        format!("{sha}0"),                         // 41桁
        sha.to_uppercase(),                        // 大文字
        format!("A{}", &sha[1..]),                 // 1文字だけ大文字
        mixed,                                     // 混在
        format!(" {sha}"),                         // 前の空白
        format!("{sha} "),                         // 後ろの空白
        format!("{sha}\n"),                        // 後ろの改行
        format!("\t{sha}"),                        // 前のタブ
        format!("refs/heads/{sha}"),               // refs の形
        format!("refs/tags/{sha}"),                // refs の形
        "refs/heads/main".to_string(),             // 枝
        "refs/tags/v1".to_string(),                // タグ
        format!("{}g", &sha[..39]),                // 16進でない文字
        format!("v{}", &sha[..39]),                // 先頭に v
        format!("{sha}\n{sha}"),                   // 2行
        format!("{}..{}", &sha[..19], &sha[..19]), // 範囲の形
    ] {
        let ran = pinned_with(&bad, "false", "false");
        assert_eq!(ran.output, None, "{bad:?}");
        assert!(ran.stderr.contains("40桁のコミット SHA"), "{}", ran.stderr);
    }
}

/// 版は、ランナーが取り出してビルドに使う置き場所（github.action_path）だけから読む。
/// github.action_ref は composite action の中で空や外側の版になりうるので読まない（actions/runner#2473・#2525）。
#[test]
fn action_reads_the_version_only_from_its_path() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let other = "fedcba9876fedcba9876fedcba9876fedcba9876";
    let at = |action_ref: &str, action_path: &str| {
        Source {
            action_ref,
            action_path,
            workspace: OUTSIDE,
            self_test: "false",
            allow_short: "false",
        }
        .run()
    };
    for path in [
        // Linux のランナー
        installed(sha),
        // Windows のランナー（\ は / にそろえて読む）
        format!("D:\\a\\_actions\\kako-jun\\will\\{sha}"),
        format!("C:\\actions-runner\\_work\\_actions\\kako-jun/will\\{sha}"),
        // 末尾の / は1つだけ外す
        format!("{}/", installed(sha)),
        format!("D:\\a\\_actions\\kako-jun\\will\\{sha}\\"),
        // コンテナのジョブ（作業の場所は /__w）
        format!("/__w/_actions/kako-jun/will/{sha}"),
    ] {
        // action_ref が空でも、別の値でも、置き場所で決まる
        for action_ref in ["", sha, other, "v1", "main"] {
            assert_eq!(
                at(action_ref, &path).output,
                passed(sha, "tick"),
                "{path} {action_ref}"
            );
        }
    }
    let mixed = format!("{}{}", sha[..39].to_uppercase(), &sha[39..]);
    for path in [
        // タグ・枝の名前
        installed("v1"),
        installed("v1.0.0"),
        installed("main"),
        installed("unpinned.lock"),
        // 桁数
        installed(&sha[..39]),
        installed(&format!("{sha}0")),
        // 大文字の16進
        installed(&sha.to_uppercase()),
        installed(&mixed),
        format!("D:\\a\\_actions\\kako-jun\\will\\{}", sha.to_uppercase()),
        // 似た名前・大小の違う名前
        format!("/home/runner/work/_actions/kako-jun/will2/{sha}"),
        format!("/home/runner/work/_actions/kako-jun/will-fork/{sha}"),
        format!("/home/runner/work/_actions/xkako-jun/will/{sha}"),
        format!("/home/runner/work/_actions/kako-jun/Will/{sha}"),
        // フォークの持ち主
        format!("/home/runner/work/_actions/someone/will/{sha}"),
        // 入れ子: 外側の action の置き場所
        "/home/runner/work/_actions/someone/wrapper/v1".to_string(),
        format!("/home/runner/work/_actions/someone/wrapper/{sha}"),
        // _actions の下でない置き場所（作業場所の中の写しなど）
        format!("{OUTSIDE}/vendor/kako-jun/will/{sha}"),
        format!("/home/runner/work/kako-jun/will/{sha}"),
        format!("D:\\a\\notes\\notes\\vendor\\kako-jun\\will\\{sha}"),
        // _actions はあるが、kako-jun の直前が _actions でない（別の action の中の写し）
        format!("/home/runner/work/_actions/someone/x/main/kako-jun/will/{sha}"),
        format!("/home/runner/work/x_actions/kako-jun/will/{sha}"),
        format!("/home/runner/work/_actions_/kako-jun/will/{sha}"),
        // 置き場所の下や、置き場所の外
        format!("{}/sub", installed(sha)),
        format!("{}//", installed(sha)),
        format!("kako-jun/will/{sha}"),
        sha.to_string(),
        String::new(),
    ] {
        // action_ref が正しい SHA でも、置き場所が違えば通さない
        for action_ref in ["", sha] {
            let ran = at(action_ref, &path);
            assert_eq!(ran.output, None, "{path} {action_ref}");
            assert!(ran
                .stderr
                .contains("uses: kako-jun/will@<40桁のコミット SHA>"));
            assert!(ran.stderr.contains("タグや枝の名前では動きません"));
        }
    }
    // 大小の違う持ち主は、小文字で書くよう案内する
    let ran = at(
        sha,
        &format!("/home/runner/work/_actions/Kako-Jun/will/{sha}"),
    );
    assert_eq!(ran.output, None);
    assert!(
        ran.stderr
            .contains("kako-jun/will は小文字のまま書いてください"),
        "{}",
        ran.stderr
    );

    // 入れ子: 外側の composite action（someone/wrapper@v1）の中から kako-jun/will@<sha> を呼ぶと、
    // action_ref は外側の v1 になりうるが、内側の置き場所は kako-jun/will 自身のものなので、その版で通る
    assert_eq!(at("v1", &installed(sha)).output, passed(sha, "tick"));
    assert_eq!(at(other, &installed(sha)).output, passed(sha, "tick"));
}

/// ランナーのイメージ（ImageOS）をキャッシュのキーのために出す。安全な文字のほかは unknown にする。
#[test]
fn the_runner_image_is_passed_on_only_in_safe_characters() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let path = installed(sha);
    let source = Source {
        action_ref: "",
        action_path: &path,
        workspace: OUTSIDE,
        self_test: "false",
        allow_short: "false",
    };
    let image = |value: &str| {
        let output = source
            .exec_with(None, &[("ImageOS", value)])
            .output
            .unwrap();
        output
            .lines()
            .find_map(|l| l.strip_prefix("image="))
            .unwrap()
            .to_string()
    };
    for ok in ["ubuntu24", "ubuntu22", "win25", "macos15", "a.b_c-1"] {
        assert_eq!(image(ok), ok);
    }
    for bad in [
        "",
        "ubuntu 24",
        "ubuntu24\nsha=x",
        "ubuntu24\n",
        "a/b",
        "$(touch pwned)",
        "x}",
        "ubuntu24 ",
    ] {
        assert_eq!(image(bad), "unknown", "{bad:?}");
    }
    // 無ければ unknown
    assert_eq!(source.run().output, passed(sha, "tick"));
}

/// uses: ./ かどうかは、置き場所が作業場所と同じディレクトリか（-ef）で決める。リポの名前には頼らない。
/// 版は github.sha ではなく、取り出したコミット（ビルドするもの）にする。
#[test]
fn uses_dot_is_recognized_by_the_same_directory_and_uses_the_checked_out_commit() {
    let action = include_str!("../../../action.yml");
    assert!(!action.contains("${{ github.sha }}"));
    assert!(!action.contains("${{ github.repository }}"));

    let (repo, first) = checked_out();
    let path = repo.path().to_str().unwrap();
    let links = tempfile::tempdir().unwrap();
    let link = links.path().join("workspace");
    std::os::unix::fs::symlink(repo.path(), &link).unwrap();
    let local = |action_path: &str, workspace: &str| {
        Source {
            action_ref: "",
            action_path,
            workspace,
            self_test: "true",
            allow_short: "false",
        }
        .run()
    };
    // 書き方が違っても、同じディレクトリなら uses: ./ と見なす
    for workspace in [
        path.to_string(),
        format!("{path}/."),
        link.to_str().unwrap().to_string(),
    ] {
        assert_eq!(
            local(path, &workspace).output,
            passed(&first, "self-test"),
            "{workspace}"
        );
    }
    // 別のディレクトリなら、版が空の呼び出しは止める
    let (elsewhere, _) = checked_out();
    let elsewhere = elsewhere.path().to_str().unwrap();
    for (action_path, workspace) in [(path, elsewhere), (elsewhere, path), (path, ""), ("", "")] {
        let ran = local(action_path, workspace);
        assert_eq!(ran.output, None, "{action_path} {workspace}");
        assert!(ran.stderr.contains("40桁のコミット SHA"), "{}", ran.stderr);
    }
    // git でコミットを読めなければ止める
    let plain = tempfile::tempdir().unwrap();
    let plain = plain.path().to_str().unwrap();
    let ran = local(plain, plain);
    assert_eq!(ran.output, None);
    assert!(
        ran.stderr.contains("git で読めませんでした"),
        "{}",
        ran.stderr
    );
}

/// uses: ./ は自己試験（ビルドと起動だけ）にだけ使い、自己試験は uses: ./ でだけ使う。
#[test]
fn uses_dot_runs_only_as_the_self_test_and_the_self_test_only_there() {
    let (repo, first) = checked_out();
    let path = repo.path().to_str().unwrap();
    assert_eq!(
        local_with(path, "true", "false").output,
        passed(&first, "self-test")
    );
    for spelling in ["false", "FALSE"] {
        let ran = local_with(path, spelling, "false");
        assert_eq!(ran.output, None, "{spelling}");
        assert!(ran.stderr.contains("self-test: \"true\""), "{}", ran.stderr);
    }
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let ran = pinned_with(sha, "true", "false");
    assert_eq!(ran.output, None);
    assert!(ran.stderr.contains("uses: ./"), "{}", ran.stderr);

    // ci.yml の自己試験は、資格情報を残さずに取り出し、uses: ./ で self-test を指定する
    let ci = include_str!("../../../.github/workflows/ci.yml");
    let job = ci.split_once("\n  action:\n").unwrap().1;
    assert!(
        job.contains(
            "        with:\n          persist-credentials: false\n      - uses: ./\n        with:\n          self-test: \"true\"\n"
        ),
        "{job}"
    );
}

/// GitHub の式の `==` は文字列の大小を区別しないが、bash の `==` は区別する。
/// 入力を式で比べると、"TRUE" が版の検査を「自己試験でない」として通り、式の if では自己試験の側に入って、
/// tick が黙って飛ばされる。だから版の検査が入力を小文字にそろえて true / false のほかを止め、
/// 以降の手順はその手順の出力（mode）だけで分かれる（if: の形は action_steps_branch_only_on_step_outputs）。
#[test]
fn self_test_in_other_spellings_also_fails_outside_the_self_test() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    // 固定した外部の呼び出しでは、どの書き方の true も自己試験として止める
    for spelling in ["true", "TRUE", "True", "tRuE"] {
        let ran = pinned_with(sha, spelling, "false");
        assert_eq!(ran.output, None, "{spelling}");
        assert!(ran.stderr.contains("self-test は"), "{}", ran.stderr);
    }
    // false はどの書き方でも tick を動かす
    for spelling in ["false", "FALSE", "False"] {
        assert_eq!(pinned(sha, spelling), passed(sha, "tick"), "{spelling}");
    }
    // 自分の試験では、どの書き方の true も自己試験になる
    let (repo, first) = checked_out();
    let path = repo.path().to_str().unwrap();
    for spelling in ["true", "TRUE", "True"] {
        assert_eq!(
            local_with(path, spelling, "false").output,
            passed(&first, "self-test"),
            "{spelling}"
        );
    }
    // true / false のほかは、自分の試験でも外部の呼び出しでも止める
    for bad in [
        "", "yes", "no", "1", "0", "on", "true ", " true", "\"true\"", "true\n", "t",
    ] {
        for ran in [
            pinned_with(sha, bad, "false"),
            local_with(path, bad, "false"),
        ] {
            assert_eq!(ran.output, None, "{bad:?}");
            assert!(
                ran.stderr.contains("self-test には"),
                "{bad:?}: {}",
                ran.stderr
            );
        }
    }
}

/// allow-short も、版を確かめる手順で小文字にそろえて true / false のほかを止める。
/// tick の手順は、そろえた値（手順の出力）だけを環境変数で受ける。
#[test]
fn allow_short_is_normalized_and_other_values_fail() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let out = |value: &str| {
        Some(format!(
            "sha={sha}\nmode=tick\nallow_short={value}\nimage=unknown\n"
        ))
    };
    for (spelling, value) in [
        ("true", "true"),
        ("TRUE", "true"),
        ("True", "true"),
        ("false", "false"),
        ("FALSE", "false"),
        ("False", "false"),
    ] {
        assert_eq!(
            pinned_with(sha, "false", spelling).output,
            out(value),
            "{spelling}"
        );
    }
    let (repo, _) = checked_out();
    let path = repo.path().to_str().unwrap();
    for bad in ["", "yes", "no", "1", "0", "true ", " false", "t"] {
        let ran = pinned_with(sha, "false", bad);
        assert_eq!(ran.output, None, "{bad:?}");
        assert!(
            ran.stderr.contains("allow-short には"),
            "{bad:?}: {}",
            ran.stderr
        );
        // 自己試験でも、入力の誤りは止める
        assert_eq!(local_with(path, "true", bad).output, None, "{bad:?}");
    }
}

/// 検査が通ったら、決めた版と mode をログとジョブの要約に残す。失敗したときは要約に書かない。
#[test]
fn the_decided_version_goes_to_the_log_and_the_summary() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let dir = tempfile::tempdir().unwrap();
    let summary = dir.path().join("summary");
    fs::write(&summary, "前の手順の要約\n").unwrap();
    let path = installed(sha);
    let source = |self_test| Source {
        action_ref: sha,
        action_path: &path,
        workspace: OUTSIDE,
        self_test,
        allow_short: "false",
    };
    let ran = source("false").exec(Some(&summary));
    assert_eq!(ran.output, passed(sha, "tick"));
    assert!(
        ran.stdout.contains(sha) && ran.stdout.contains("tick"),
        "{}",
        ran.stdout
    );
    let written = fs::read_to_string(&summary).unwrap();
    // 前の中身は残し、後ろに足す
    let added = written.strip_prefix("前の手順の要約\n").unwrap();
    assert!(added.contains(sha) && added.contains("tick"), "{written}");

    // 失敗したときは足さない
    let ran = source("true").exec(Some(&summary));
    assert_eq!(ran.output, None);
    assert_eq!(fs::read_to_string(&summary).unwrap(), written);

    // uses: ./ の自己試験でも、取り出したコミットと mode を書く
    let (repo, first) = checked_out();
    let repo = repo.path().to_str().unwrap();
    let summary = dir.path().join("local");
    let ran = Source {
        action_ref: "",
        action_path: repo,
        workspace: repo,
        self_test: "true",
        allow_short: "false",
    }
    .exec(Some(&summary));
    assert_eq!(ran.output, passed(&first, "self-test"));
    let written = fs::read_to_string(&summary).unwrap();
    assert!(
        written.contains(&first) && written.contains("self-test"),
        "{written}"
    );
}

/// action.yml の手順（`    - ` で始まる塊）を順に取り出す。
fn action_steps() -> Vec<&'static str> {
    let action = include_str!("../../../action.yml");
    let steps = action.split_once("\n  steps:\n").unwrap().1;
    steps.split("\n    - ").skip(1).collect()
}

/// if: は、版を確かめる手順やキャッシュの手順の出力だけを見る（入力や文脈を式で比べない）。
#[test]
fn action_steps_branch_only_on_step_outputs() {
    let mut conditions = 0;
    for step in action_steps() {
        for line in step.lines().filter(|l| l.trim_start().starts_with("if:")) {
            conditions += 1;
            let expression = line.split_once("if:").unwrap().1;
            for word in expression.split(|c: char| c.is_whitespace() || "!=()'\"&|".contains(c)) {
                if word.contains('.') {
                    assert!(word.starts_with("steps."), "{line}");
                }
            }
            assert!(expression.contains("steps."), "{line}");
        }
    }
    assert!(conditions >= 4, "{conditions}");
}

/// actions/cache はジョブが成功したときにしか保存しない。tick が失敗で終わっても毎回ビルドし直さないように、
/// 読み出しと保存を分け、ビルドの直後に同じキーと場所で保存する。キーには OS と CPU とイメージと版を入れる。
/// 版を確かめる置き場所と、ビルドするソースの置き場所は同じ式から受ける。
#[test]
fn action_caches_the_build_even_when_tick_fails() {
    let action = include_str!("../../../action.yml");
    assert!(!action.contains("actions/cache@"));
    let steps = action_steps();
    let find = |needle: &str| {
        let found: Vec<usize> = (0..steps.len())
            .filter(|&i| steps[i].contains(needle))
            .collect();
        assert_eq!(found.len(), 1, "{needle}");
        found[0]
    };
    let source = find("id: source");
    let restore = find("uses: actions/cache/restore@");
    let build = find("cargo install");
    let save = find("uses: actions/cache/save@");
    let tick = find("will \"${args[@]}\"");
    assert!(source < restore && restore < build && build + 1 == save && save < tick);
    // will 自身の試験（self-test）ではキャッシュを読まず、毎回ビルドする
    assert!(
        steps[restore].starts_with("id: cache\n      if: steps.source.outputs.mode == 'tick'\n"),
        "{}",
        steps[restore]
    );
    let build_if =
        "if: steps.source.outputs.mode == 'self-test' || steps.cache.outputs.cache-hit != 'true'\n";
    assert!(steps[build].starts_with(build_if), "{}", steps[build]);
    // will 自身の試験（self-test）では保存しない
    let save_if =
        "if: steps.cache.outputs.cache-hit != 'true' && steps.source.outputs.mode == 'tick'\n";
    assert!(steps[save].starts_with(save_if), "{}", steps[save]);
    // 読み出しと保存は同じコミットの actions/cache のサブパス
    let pin = |step: &str| {
        step.split_once('@')
            .unwrap()
            .1
            .split_once(' ')
            .unwrap()
            .0
            .to_string()
    };
    assert_eq!(pin(steps[restore]), pin(steps[save]));
    // キーと場所は両方で同じ
    let value = |step: &str, key: &str| {
        step.lines()
            .find_map(|l| l.trim().strip_prefix(key))
            .unwrap()
            .trim()
            .to_string()
    };
    assert_eq!(value(steps[restore], "key:"), value(steps[save], "key:"));
    assert_eq!(value(steps[restore], "path:"), value(steps[save], "path:"));
    // キーには OS・CPU・イメージ（新しい glibc のビルドを古いイメージで使わない）・版を入れる
    assert_eq!(
        value(steps[restore], "key:"),
        "will-${{ runner.os }}-${{ runner.arch }}-${{ steps.source.outputs.image }}-${{ steps.source.outputs.sha }}"
    );
    // 版を確かめる手順とビルドの手順は、同じ式から置き場所を受け、ビルドはそこを使う
    let path_env = "ACTION_PATH: ${{ github.action_path }}";
    assert!(steps[source].contains(path_env));
    assert!(steps[build].contains(path_env));
    assert!(steps[build].contains("\"$ACTION_PATH/crates/will-cli\""));
    assert!(!action.contains("GITHUB_ACTION_PATH"));
}

#[test]
fn init_writes_the_build_version_into_the_workflow_or_the_placeholder() {
    let template = include_str!("../../../templates/will.yml");
    // 雛形の uses: は1行だけで、版の置き場所もその1か所だけ
    let uses: Vec<&str> = template.lines().filter(|l| l.contains("uses:")).collect();
    assert_eq!(uses, ["      - uses: kako-jun/will@unpinned.lock"]);
    assert_eq!(template.matches("kako-jun/will@unpinned.lock").count(), 1);
}

/// init が書いた `uses:` を、そのまま action の版の検査にかける。
/// ビルド元が分かれば通り、分からなければ unpinned.lock のままで失敗する（どちらのビルドでも意味を持つ）。
#[test]
fn init_writes_a_version_that_the_action_accepts_or_warns() {
    let sandbox = sandbox();
    let root = sandbox.path();
    configure(root);
    let key = root.join("key");
    let output = local(root, &["init", "--key", key.to_str().unwrap()])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).unwrap();
    let template = include_str!("../../../templates/will.yml");
    let workflow = fs::read_to_string(root.join("work/.github/workflows/will.yml")).unwrap();

    let line = workflow
        .lines()
        .find(|l| l.contains("uses:"))
        .unwrap()
        .to_string();
    let rev = line.strip_prefix("      - uses: kako-jun/will@").unwrap();
    // 変わるのは uses: の行だけ
    assert_eq!(
        workflow.replacen(&line, "      - uses: kako-jun/will@unpinned.lock", 1),
        template
    );

    let build_sha = env!("WILL_BUILD_SHA");
    if build_sha.is_empty() {
        assert_eq!(rev, "unpinned.lock");
        assert!(stdout.contains("kako-jun/will@unpinned.lock"), "{stdout}");
        assert_eq!(pinned(rev, "false"), None);
    } else {
        assert_eq!(rev, build_sha);
        // その SHA が kako-jun/will の main にあることを、compare（main が含むか）で確かめるよう案内する。
        // コミットのページの「どの枝にも属さない」は、どれかの枝にあることしか示さないので使わない
        assert!(
            stdout.contains(&format!(
                "https://api.github.com/repos/kako-jun/will/compare/{build_sha}...main"
            )),
            "{stdout}"
        );
        for word in ["identical", "ahead", "diverged"] {
            assert!(stdout.contains(word), "{stdout}");
        }
        // GitHub が解決するのはフォークにだけあるコミットまで。手元にしかないコミットは解決できない
        assert!(
            stdout.contains("手元にしかないコミットは解決できず、見張りが失敗します"),
            "{stdout}"
        );
        assert!(!stdout.contains("/commit/"), "{stdout}");
        assert!(!stdout.contains("どの枝にも属さない"), "{stdout}");
        assert_eq!(pinned(rev, "false"), passed(build_sha, "tick"));
    }
}
