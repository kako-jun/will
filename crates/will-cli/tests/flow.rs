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

/// action の版を確かめる手順を実際に動かす。コミット SHA で固定していなければ失敗する。
#[test]
fn workflow_template_requires_a_pinned_version() {
    let template = include_str!("../../../templates/will.yml");
    assert!(template.contains("timeout-minutes:"));
    assert!(template.contains("- uses: kako-jun/will@unpinned\n"));
    assert!(!template.contains("ls-remote"));
    let action = include_str!("../../../action.yml");
    // 外部の action はタグではなくコミットで固定する
    let uses = |l: &&str| l.trim_start().trim_start_matches("- ").starts_with("uses:");
    for line in action.lines().filter(uses) {
        let rev = line.split_once('@').unwrap().1;
        let sha = rev.split_whitespace().next().unwrap();
        assert!(
            sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "{line}"
        );
    }

    // 失敗したときに $GITHUB_OUTPUT へ何も書かないことは、run_source_step が確かめる
    let run = run_source_step;
    let sha = "0123456789abcdef0123456789abcdef01234567";
    for (action_ref, repository) in [
        ("", "someone/notes"),
        ("main", "someone/notes"),
        ("v1", "kako-jun/will"),
        ("unpinned", "someone/notes"),
        (&sha.to_uppercase(), "someone/notes"),
    ] {
        assert_eq!(run(action_ref, repository, "false"), None, "{action_ref}");
    }
    assert_eq!(run(sha, "someone/notes", "false"), passed(sha, "tick"));
    // 固定しない呼び出しは、kako-jun/will 自身の試験だけ
    assert_eq!(
        run("", "kako-jun/will", "false"),
        passed(SELF_COMMIT, "tick")
    );
    assert_eq!(
        run("", "kako-jun/will", "true"),
        passed(SELF_COMMIT, "self-test")
    );
    assert_eq!(run(sha, "someone/notes", "true"), None);
    assert_eq!(run(sha, "kako-jun/will", "true"), None);
}

#[test]
fn init_writes_the_build_version_into_the_workflow() {
    let sandbox = sandbox();
    let root = sandbox.path();
    set_up(root);
    let workflow = fs::read_to_string(root.join("work/.github/workflows/will.yml")).unwrap();
    let rev = match env!("WILL_BUILD_SHA") {
        "" => "unpinned",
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

/// action.yml の最初の `run: |`（版を確かめる手順）を取り出して動かす。
/// 通れば `$GITHUB_OUTPUT` に書かれた中身、失敗すれば None を返す。allow-short は "false"。
fn run_source_step(action_ref: &str, repository: &str, self_test: &str) -> Option<String> {
    run_source_step_with(action_ref, repository, self_test, "false").0
}

/// 版を確かめる手順を、allow-short も指定して動かす。`$GITHUB_OUTPUT` の中身（失敗なら None）と、標準エラーを返す。
fn run_source_step_with(
    action_ref: &str,
    repository: &str,
    self_test: &str,
    allow_short: &str,
) -> (Option<String>, String) {
    let action = include_str!("../../../action.yml");
    let script: String = action
        .split_once("      run: |\n")
        .unwrap()
        .1
        .lines()
        .take_while(|l| l.starts_with("        "))
        .map(|l| format!("{}\n", l.trim_start()))
        .collect();
    assert!(script.contains("ACTION_REF"), "{script}");
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("output");
    let result = Process::new("bash")
        .args(["--noprofile", "--norc", "-c", &script])
        .env("ACTION_REF", action_ref)
        .env("REPOSITORY", repository)
        .env("COMMIT", SELF_COMMIT)
        .env("SELF_TEST", self_test)
        .env("ALLOW_SHORT", allow_short)
        .env("GITHUB_OUTPUT", &output)
        .output()
        .unwrap();
    let stderr = String::from_utf8(result.stderr).unwrap();
    let ok = result.status.success();
    if !ok {
        assert!(!output.exists(), "失敗したのに出力がある: {action_ref:?}");
        assert!(!stderr.is_empty(), "失敗の理由が出ていない: {action_ref:?}");
    }
    (ok.then(|| fs::read_to_string(&output).unwrap()), stderr)
}

/// 版を確かめる手順が通ったときの `$GITHUB_OUTPUT`（allow-short は "false"）。
fn passed(sha: &str, mode: &str) -> Option<String> {
    Some(format!("sha={sha}\nmode={mode}\nallow_short=false\n"))
}

/// 自己試験のときに使われる、いま試しているコミット（github.sha の代わり）。
const SELF_COMMIT: &str = "fedcba9876fedcba9876fedcba9876fedcba9876";

#[test]
fn action_accepts_only_exactly_forty_lowercase_hex_digits() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let digits = "0123456789012345678901234567890123456789";
    for ok in [sha, digits, "ffffffffffffffffffffffffffffffffffffffff"] {
        assert_eq!(
            run_source_step(ok, "someone/notes", "false"),
            passed(ok, "tick"),
            "{ok}"
        );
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
        assert_eq!(
            run_source_step(&bad, "someone/notes", "false"),
            None,
            "{bad:?}"
        );
        // 自分のリポでも、空でない固定されない版は通さない
        assert_eq!(
            run_source_step(&bad, "kako-jun/will", "false"),
            None,
            "{bad:?}"
        );
    }
}

#[test]
fn action_runs_unpinned_only_as_the_self_test_of_kako_jun_will() {
    assert_eq!(
        run_source_step("", "kako-jun/will", "false"),
        passed(SELF_COMMIT, "tick")
    );
    assert_eq!(
        run_source_step("", "kako-jun/will", "true"),
        passed(SELF_COMMIT, "self-test")
    );
    // action_ref が空でも、別のリポ（フォークや似た名前）からは通さない
    for repository in [
        "",
        "someone/notes",
        "someone/will",
        "kako-jun/will-fork",
        "kako-jun/willx",
        "xkako-jun/will",
        "kako-jun/will/",
        " kako-jun/will",
        "kako-jun/will ",
    ] {
        assert_eq!(
            run_source_step("", repository, "false"),
            None,
            "{repository:?}"
        );
        assert_eq!(
            run_source_step("", repository, "true"),
            None,
            "{repository:?}"
        );
    }
    // ci.yml の自己試験は uses: ./ で self-test を指定する
    let ci = include_str!("../../../.github/workflows/ci.yml");
    assert!(ci.contains("      - uses: ./\n        with:\n          self-test: \"true\"\n"));
}

#[test]
fn self_test_fails_outside_the_self_test() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    for repository in ["someone/notes", "kako-jun/will"] {
        assert_eq!(
            run_source_step(sha, repository, "true"),
            None,
            "{repository}"
        );
        assert_eq!(
            run_source_step(sha, repository, "false"),
            passed(sha, "tick")
        );
    }
    assert_eq!(run_source_step("", "someone/notes", "true"), None);
}

/// GitHub の式の `==` は文字列の大小を区別しないが、bash の `==` は区別する。
/// 入力を式で比べると、"TRUE" が版の検査を「自己試験でない」として通り、式の if では自己試験の側に入って、
/// tick が黙って飛ばされる。だから版の検査が入力を小文字にそろえて true / false のほかを止め、
/// 以降の手順はその手順の出力（mode）だけで分かれる。
#[test]
fn self_test_in_other_spellings_also_fails_outside_the_self_test() {
    let action = include_str!("../../../action.yml");
    assert!(action.contains("self_test_lc=\"${SELF_TEST,,}\"\n"));
    assert!(action.contains("    - if: steps.source.outputs.mode == 'self-test'\n"));
    assert!(action.contains("    - if: steps.source.outputs.mode == 'tick'\n"));
    // 入力を式の if で比べる手順は無い
    for line in action.lines().filter(|l| l.contains("if:")) {
        assert!(!line.contains("inputs."), "{line}");
    }

    let sha = "0123456789abcdef0123456789abcdef01234567";
    // 固定した外部の呼び出しでは、どの書き方の true も自己試験として止める
    for spelling in ["true", "TRUE", "True", "tRuE"] {
        let (output, stderr) = run_source_step_with(sha, "someone/notes", spelling, "false");
        assert_eq!(output, None, "{spelling}");
        assert!(
            stderr.contains("self-test は kako-jun/will 自身の試験"),
            "{stderr}"
        );
    }
    // false はどの書き方でも tick を動かす
    for spelling in ["false", "FALSE", "False"] {
        assert_eq!(
            run_source_step(sha, "someone/notes", spelling),
            passed(sha, "tick"),
            "{spelling}"
        );
    }
    // 自分の試験では、どの書き方の true も自己試験になる
    for spelling in ["true", "TRUE", "True"] {
        assert_eq!(
            run_source_step("", "kako-jun/will", spelling),
            passed(SELF_COMMIT, "self-test"),
            "{spelling}"
        );
    }
    // true / false のほかは、自分の試験でも外部の呼び出しでも止める
    for bad in [
        "", "yes", "no", "1", "0", "on", "true ", " true", "\"true\"", "true\n", "t",
    ] {
        for (action_ref, repository) in [(sha, "someone/notes"), ("", "kako-jun/will")] {
            let (output, stderr) = run_source_step_with(action_ref, repository, bad, "false");
            assert_eq!(output, None, "{bad:?}");
            assert!(stderr.contains("self-test には"), "{bad:?}: {stderr}");
        }
    }
}

/// allow-short も、版を確かめる手順で小文字にそろえて true / false のほかを止める。
/// tick の手順は、そろえた値（手順の出力）だけを環境変数で受ける。
#[test]
fn allow_short_is_normalized_and_other_values_fail() {
    let action = include_str!("../../../action.yml");
    assert!(action.contains("allow_short_lc=\"${ALLOW_SHORT,,}\"\n"));
    assert!(action.contains("        ALLOW_SHORT: ${{ inputs.allow-short }}\n"));
    assert!(action.contains("        WILL_ALLOW_SHORT: ${{ steps.source.outputs.allow_short }}\n"));
    assert_eq!(action.matches("inputs.allow-short").count(), 1);

    let sha = "0123456789abcdef0123456789abcdef01234567";
    let out = |value: &str| Some(format!("sha={sha}\nmode=tick\nallow_short={value}\n"));
    for (spelling, value) in [
        ("true", "true"),
        ("TRUE", "true"),
        ("True", "true"),
        ("false", "false"),
        ("FALSE", "false"),
        ("False", "false"),
    ] {
        assert_eq!(
            run_source_step_with(sha, "someone/notes", "false", spelling).0,
            out(value),
            "{spelling}"
        );
    }
    for bad in ["", "yes", "no", "1", "0", "true ", " false", "t"] {
        let (output, stderr) = run_source_step_with(sha, "someone/notes", "false", bad);
        assert_eq!(output, None, "{bad:?}");
        assert!(stderr.contains("allow-short には"), "{bad:?}: {stderr}");
        // 自己試験でも、入力の誤りは止める
        assert_eq!(
            run_source_step_with("", "kako-jun/will", "true", bad).0,
            None,
            "{bad:?}"
        );
    }
}

/// init が書いた `uses:` を、そのまま action の版の検査にかける。
/// ビルド元が分かれば通り、分からなければ unpinned のままで失敗する（どちらのビルドでも意味を持つ）。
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

    // 雛形の uses: は1行だけで、版の置き場所もその1か所だけ
    let uses: Vec<&str> = template.lines().filter(|l| l.contains("uses:")).collect();
    assert_eq!(uses, ["      - uses: kako-jun/will@unpinned"]);
    assert_eq!(template.matches("kako-jun/will@unpinned").count(), 1);

    let line = workflow
        .lines()
        .find(|l| l.contains("uses:"))
        .unwrap()
        .to_string();
    let rev = line.strip_prefix("      - uses: kako-jun/will@").unwrap();
    // 変わるのは uses: の行だけ
    assert_eq!(workflow.replacen(&line, uses[0], 1), template);

    let build_sha = env!("WILL_BUILD_SHA");
    if build_sha.is_empty() {
        assert_eq!(rev, "unpinned");
        assert!(stdout.contains("注意:"), "{stdout}");
        assert!(stdout.contains("kako-jun/will@unpinned"), "{stdout}");
        assert_eq!(run_source_step(rev, "someone/notes", "false"), None);
    } else {
        assert_eq!(rev, build_sha);
        assert!(!stdout.contains("注意:"), "{stdout}");
        assert!(
            stdout.contains(&format!("見張りが使う版: kako-jun/will の {build_sha}")),
            "{stdout}"
        );
        assert_eq!(
            run_source_step(rev, "someone/notes", "false"),
            passed(build_sha, "tick")
        );
    }
}
