//! 行き先ごとの予行（`execute --dry-run`）を、本物の git と偽の gh・gitleaks で通す。
//! 実際の GitHub には触れない。外のコマンドが無い環境でも「未取得」「未検査」で終わる。
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use assert_cmd::Command;
use tempfile::TempDir;

const MACHINE: &str = r#"
[[owned]]
id = "pub"
kind = "github-repo"
ref = "github.com/example/notes"
action = "publish"
publish = { mode = "snapshot", to = "github.com/example/notes-archive" }

[[owned]]
id = "flip"
kind = "github-repo"
ref = "github.com/example/other"
action = "publish"
publish = { mode = "flip" }

[[owned]]
id = "rel"
kind = "github-repo"
ref = "github.com/example/third"
action = "relax"
relax = { mode = "pre-granted", license = "MIT" }
"#;

struct Sandbox {
    dir: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["work", "store", "fake", "bin", "empty"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let status = Process::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "t", "-f"])
            .arg(dir.path().join("key"))
            .status()
            .unwrap();
        assert!(status.success());
        let s = Self { dir };
        fs::create_dir_all(s.path("config/will")).unwrap();
        fs::write(
            s.path("config/will/config.toml"),
            format!("key = {:?}\n", s.path("key")),
        )
        .unwrap();
        s.will(&[])
            .args(["--repo", "example/notes", "--local-store"])
            .arg(s.path("store"))
            .args(["init", "--key"])
            .arg(s.path("key"))
            .assert()
            .success();
        let template = fs::read_to_string(s.path("work/WILL")).unwrap();
        let (head, _) = template.split_once("[[owned]]").unwrap();
        let text = format!("{head}{}\n```\n", MACHINE.trim_start());
        fs::write(s.path("work/WILL"), text).unwrap();
        s.local(&["sign"]).assert().success();
        fs::copy(s.path("work/WILL"), s.path("store/WILL")).unwrap();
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

    fn git(&self, args: &[&str]) {
        let status = Process::new("git")
            .args(args)
            .current_dir(self.path("work"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn init_repo(&self, origin: &str) {
        self.git(&["init", "-q"]);
        self.git(&["remote", "add", "origin", origin]);
    }

    fn commit(&self, email: &str, file: &str) {
        fs::write(self.path("work").join(file), file).unwrap();
        self.git(&["add", file]);
        let author = format!("{email} <{email}>");
        self.git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=c@c.test",
            "commit",
            "-q",
            "--author",
            &author,
            "-m",
            file,
        ]);
    }

    fn script(&self, name: &str, body: &str) {
        let path = self.path("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// 偽の gh（fixtures）と、偽の gitleaks（bin）を PATH の先頭に置く。
    fn dry_run(&self) -> Command {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let path = format!(
            "{}:{}:{}",
            self.path("bin").display(),
            fixtures.display(),
            std::env::var("PATH").unwrap()
        );
        let mut command = self.local(&["execute", "--dry-run"]);
        command
            .env("PATH", path)
            .env("FAKE", self.path("fake"))
            .env("GH_FAKE", self.path("fake"));
        command
    }

    fn stdout(&self, mut command: Command) -> String {
        let out = command.assert().success().get_output().stdout.clone();
        String::from_utf8(out).unwrap()
    }
}

fn graph(s: &Sandbox) {
    fs::write(
        s.path("fake/graphql"),
        r#"{"data":{"repository":{"defaultBranchRef":{"target":{"history":{"totalCount":1200}}},"issues":{"totalCount":38},"pullRequests":{"totalCount":12}}}}"#,
    )
    .unwrap();
    fs::write(s.path("fake/runs"), r#"{"total_count":940}"#).unwrap();
}

#[test]
fn every_destination_shows_facts_from_git_gh_and_gitleaks() {
    let s = Sandbox::new();
    s.init_repo("https://github.com/example/notes.git");
    s.commit("example@users.noreply.github.com", "one.txt");
    s.commit("alice@x.test", "two.txt");
    graph(&s);
    s.script(
        "gitleaks",
        r#"echo '[{"RuleID":"generic-api-key","File":"one.txt","StartLine":1,"Secret":"REDACTED"}]'; exit 2"#,
    );
    let text = s.stdout(s.dry_run());
    assert!(text.contains("公開（snapshot）"), "{text}");
    assert!(text.contains("最新の 2 個"), "{text}");
    assert!(
        text.contains("one.txt\n") && text.contains("two.txt\n"),
        "{text}"
    );
    assert!(
        text.contains(
            "gitleaks で手元の作業ツリー（コミット前のファイルを含みうる）を検査）: 1 件"
        ),
        "{text}"
    );
    assert!(text.contains("one.txt 1 行目（generic-api-key）"), "{text}");
    // 別のリポジトリは gh の数だけ。手元の履歴は検査しない
    assert!(
        text.contains("コミット 1200 件、Issue 38 件、PR 12 件、Actions の実行 940 回"),
        "{text}"
    );
    assert!(
        text.contains("未検査（手元のリポジトリが対象と一致しません）"),
        "{text}"
    );
    assert!(
        text.contains("他の貢献者の数: 未取得（手元のリポジトリが対象と一致しません"),
        "{text}"
    );
    assert!(text.contains("秘密が無いことを意味しません"));
    assert!(
        text.contains("法的な遺言の代わりになりません")
            || text.contains("法律上の遺言の代わりになりません")
    );
}

#[test]
fn without_git_gh_and_gitleaks_everything_is_missing_or_unscanned() {
    let s = Sandbox::new();
    s.init_repo("https://github.com/example/notes.git");
    s.commit("alice@x.test", "one.txt");
    let mut command = s.local(&["execute", "--dry-run"]);
    // PATH に何も無い環境
    command.env("PATH", s.path("empty"));
    let text = s.stdout(command);
    assert!(text.contains("未取得（git が見つかりません）"), "{text}");
    assert!(text.contains("未検査（git が見つかりません）"), "{text}");
    assert!(
        text.contains("Actions の実行 未取得（gh が見つかりません）"),
        "{text}"
    );
    assert!(!text.contains("検査済み"));
}

#[test]
fn an_unauthenticated_gh_and_a_failing_gitleaks_are_not_errors() {
    let s = Sandbox::new();
    s.init_repo("https://github.com/example/notes.git");
    s.commit("alice@x.test", "one.txt");
    // fake/graphql が無いと、偽の gh は HTTP 500 で失敗する
    s.script("gitleaks", "exit 1");
    let text = s.stdout(s.dry_run());
    assert!(
        text.contains("コミット 未取得（gh が失敗しました"),
        "{text}"
    );
    assert!(text.contains("未検査（gitleaks が失敗しました）"), "{text}");
    assert!(!text.contains("検査済み"));
}

#[test]
fn a_clean_gitleaks_run_is_reported_with_the_caveat_not_as_safe() {
    let s = Sandbox::new();
    s.init_repo("https://github.com/example/notes.git");
    s.commit("alice@x.test", "one.txt");
    s.script("gitleaks", "exit 0");
    let text = s.stdout(s.dry_run());
    assert!(
        text.contains(
            "手元の作業ツリー（コミット前のファイルを含みうる）を検査）: 見つかりませんでした"
        ),
        "{text}"
    );
    assert!(text.contains("秘密が無いことを意味しません"));
    assert!(!text.contains("検査済み"));
}

#[test]
fn nothing_is_written_by_the_dry_run() {
    let s = Sandbox::new();
    s.init_repo("https://github.com/example/notes.git");
    s.commit("alice@x.test", "one.txt");
    graph(&s);
    s.script("gitleaks", "exit 0");
    let before = fs::read_to_string(s.path("store/WILL")).unwrap();
    let text = s.stdout(s.dry_run());
    assert!(text.contains("これは予行です"));
    assert_eq!(fs::read_to_string(s.path("store/WILL")).unwrap(), before);
    // 偽の gh の呼び出しは、読み取り（GET）だけ
    let calls = fs::read_to_string(s.path("fake/calls")).unwrap_or_default();
    assert!(
        !calls.contains("--method") && !calls.contains("--input"),
        "{calls}"
    );
    assert!(calls.contains("graphql"));
}

#[test]
fn a_checkout_of_another_repository_gives_no_false_comfort() {
    let s = Sandbox::new();
    s.init_repo("git@github.com:someone/else.git");
    s.commit("alice@x.test", "one.txt");
    // gitleaks が「問題なし」を返す環境でも、別のリポジトリの検査結果を対象のものとして出さない
    s.script("gitleaks", "exit 0");
    let text = s.stdout(s.dry_run());
    assert!(
        text.contains("手元のリポジトリが対象と一致しません"),
        "{text}"
    );
    assert!(!text.contains("見つかりませんでした"), "{text}");
    assert!(!text.contains("one.txt"), "{text}");
    assert!(!text.contains("検査済み"));
}

#[test]
fn running_from_a_subdirectory_counts_the_whole_tree() {
    let s = Sandbox::new();
    s.init_repo("https://github.com/example/notes.git");
    fs::create_dir(s.path("work/sub")).unwrap();
    s.commit("alice@x.test", "one.txt");
    fs::write(s.path("work/sub/inner.txt"), "i").unwrap();
    s.git(&["add", "sub/inner.txt"]);
    s.git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=c@c.test",
        "commit",
        "-q",
        "-m",
        "inner",
    ]);
    s.script("gitleaks", "exit 0");
    let mut command = s.dry_run();
    command.current_dir(s.path("work/sub"));
    let text = s.stdout(command);
    assert!(text.contains("最新の 2 個"), "{text}");
}

#[test]
fn with_git_but_without_gitleaks_the_scan_is_unscanned() {
    let s = Sandbox::new();
    s.init_repo("https://github.com/example/notes.git");
    s.commit("alice@x.test", "one.txt");
    // git だけがある PATH
    let only_git = s.path("onlygit");
    fs::create_dir(&only_git).unwrap();
    std::os::unix::fs::symlink(
        String::from_utf8(Process::new("which").arg("git").output().unwrap().stdout)
            .unwrap()
            .trim(),
        only_git.join("git"),
    )
    .unwrap();
    let mut command = s.local(&["execute", "--dry-run"]);
    command.env("PATH", &only_git);
    let text = s.stdout(command);
    assert!(text.contains("最新の 1 個"), "{text}");
    assert!(
        text.contains("未検査（gitleaks が見つかりません）"),
        "{text}"
    );
    assert!(!text.contains("検査済み"));
}
