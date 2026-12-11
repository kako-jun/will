//! 手元の git の履歴から、WILL の全版を読む（`--local-store` が git の作業ツリーの時）。
//!
//! 呼ぶのは `inspect::read_only` の許可の一覧にある `git` だけ（引数の配列の完全一致・読み取り専用・
//! 環境固定・時間と出力の上限・プロセスグループごとの停止）。履歴は信用しない入力として読む。
//! 浅い clone・件数や大きさの上限は「未確認」（`Completeness::Incomplete`）にする。

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use will_core::history::{
    Body, Candidate, Completeness, RawHistory, MAX_TOTAL_BYTES, MAX_VERSIONS,
};
use will_core::will::MAX_BYTES;

use crate::error::CliError;
use crate::inspect::{
    call, valid_commit, Exit, Limits, RunError, Runner, HISTORY_FORMAT, HISTORY_MAX_COUNT,
};

const LIST_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(20),
    max_output: 1 << 20,
};
const SMALL_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(20),
    max_output: 1 << 10,
};
/// 1つの版の本文。上限を1バイト超えたら大きすぎると分かる。
const BLOB_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(20),
    max_output: MAX_BYTES + 1,
};

fn unavailable(program: &str, e: &RunError) -> CliError {
    CliError::Unavailable(format!(
        "git で WILL の履歴を読めません: {}",
        match e {
            RunError::NotFound => format!("{program} が見つかりません"),
            RunError::TimedOut => format!("{program} が時間内に終わりませんでした"),
            RunError::TooLarge => format!("{program} の出力が大きすぎます"),
            RunError::Refused => format!("{program} の呼び出しは許可の一覧にありません"),
            RunError::Failed => format!("{program} を実行できませんでした"),
        }
    ))
}

fn git(runner: &dyn Runner, dir: &Path, args: &[&str], limits: Limits) -> Result<Exit, CliError> {
    call(runner, "git", args, Some(dir), limits).map_err(|e| unavailable("git", &e))
}

/// `dir` の git の履歴から、WILL を変えた commit の全版を、古い順に読む。
pub fn read(runner: &dyn Runner, dir: &Path) -> Result<RawHistory, CliError> {
    let head = git(
        runner,
        dir,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        SMALL_LIMITS,
    )?;
    if head.code != Some(0) {
        return Err(CliError::Unavailable(
            "git の履歴に commit がありません（WILL を commit してください）".into(),
        ));
    }
    let shallow = git(
        runner,
        dir,
        &["rev-parse", "--is-shallow-repository"],
        SMALL_LIMITS,
    )?;
    let shallow = match (
        shallow.code,
        String::from_utf8_lossy(&shallow.stdout).trim(),
    ) {
        (Some(0), "false") => false,
        (Some(0), "true") => true,
        // 浅いかどうか分からないなら、深いとは仮定しない
        _ => true,
    };
    let list = git(
        runner,
        dir,
        &[
            "log",
            "--first-parent",
            "--no-show-signature",
            "--no-textconv",
            "--no-ext-diff",
            HISTORY_MAX_COUNT,
            HISTORY_FORMAT,
            "HEAD",
            "--",
            "WILL",
        ],
        LIST_LIMITS,
    )?;
    if list.code != Some(0) {
        return Err(CliError::Unavailable(
            "git log が失敗しました（WILL の履歴を読めません）".into(),
        ));
    }
    let text = String::from_utf8_lossy(&list.stdout);
    let mut commits: Vec<(String, Option<DateTime<Utc>>)> = Vec::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let Some((id, time)) = line.split_once('\u{1}') else {
            return Err(CliError::Unavailable("git log の出力を読めません".into()));
        };
        if !valid_commit(id) {
            return Err(CliError::Unavailable("git log の出力を読めません".into()));
        }
        let time = time
            .parse::<i64>()
            .ok()
            .and_then(|t| DateTime::from_timestamp(t, 0));
        commits.push((id.to_string(), time));
    }
    let mut incomplete: Option<String> = shallow.then(|| {
        "浅い clone で、履歴の一部しか手元にありません（git fetch --unshallow してください）"
            .to_string()
    });
    if commits.len() > MAX_VERSIONS {
        commits.truncate(MAX_VERSIONS);
        incomplete.get_or_insert_with(|| {
            format!("WILL を変えた commit が {MAX_VERSIONS} 件を超えています")
        });
    }

    // 新しい順に読み、合計の大きさに上限を置く
    let mut total = 0usize;
    let mut candidates = Vec::with_capacity(commits.len());
    for (id, time) in commits {
        if total > MAX_TOTAL_BYTES {
            incomplete.get_or_insert_with(|| "WILL の履歴の合計が大きすぎます".to_string());
            break;
        }
        let spec = format!("{id}:WILL");
        let body = match call(
            runner,
            "git",
            &["cat-file", "blob", &spec],
            Some(dir),
            BLOB_LIMITS,
        ) {
            Ok(Exit {
                code: Some(0),
                stdout,
            }) => {
                total += stdout.len();
                match String::from_utf8(stdout) {
                    Ok(t) => Body::Text(t),
                    Err(_) => Body::NotText,
                }
            }
            // その commit に WILL が無い（削除された）
            Ok(_) => Body::Absent,
            Err(RunError::TooLarge) => Body::TooLarge,
            Err(e) => return Err(unavailable("git", &e)),
        };
        candidates.push(Candidate {
            commit: id,
            time,
            body,
        });
    }
    candidates.reverse();
    Ok(RawHistory {
        candidates,
        completeness: incomplete.map_or(Completeness::Complete, Completeness::Incomplete),
    })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::inspect::Limits;

    type Reply = Result<Exit, RunError>;
    type Responder = Box<dyn Fn(&[String]) -> Option<Reply>>;

    /// 呼ばれた引数を残す偽の実行役。
    struct Fake {
        calls: RefCell<Vec<Vec<String>>>,
        reply: Responder,
    }

    impl Fake {
        fn new(reply: impl Fn(&[String]) -> Option<Reply> + 'static) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                reply: Box::new(reply),
            }
        }
    }

    impl Runner for Fake {
        fn run(
            &self,
            program: &str,
            args: &[String],
            _dir: Option<&Path>,
            _limits: Limits,
        ) -> Reply {
            assert_eq!(program, "git");
            self.calls.borrow_mut().push(args.to_vec());
            (self.reply)(args).unwrap_or(Ok(out(0, "")))
        }
    }

    fn out(code: i32, text: &str) -> Exit {
        Exit {
            code: Some(code),
            stdout: text.as_bytes().to_vec(),
        }
    }

    fn id(n: usize) -> String {
        format!("{n:040x}")
    }

    /// n 個の commit。新しい順。
    fn log(n: usize) -> String {
        (0..n)
            .map(|i| format!("{}\u{1}{}\n", id(n - i), 1_700_000_000 + i))
            .collect()
    }

    fn base(args: &[String], commits: usize, shallow: bool) -> Option<Reply> {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        match a.as_slice() {
            ["rev-parse", "--verify", ..] => Some(Ok(out(0, "abc\n"))),
            ["rev-parse", "--is-shallow-repository"] => {
                Some(Ok(out(0, if shallow { "true\n" } else { "false\n" })))
            }
            ["log", ..] => Some(Ok(out(0, &log(commits)))),
            ["cat-file", "blob", spec] => Some(Ok(out(0, &format!("WILL of {spec}\n")))),
            _ => None,
        }
    }

    fn read_with(fake: &Fake) -> Result<RawHistory, CliError> {
        read(fake, Path::new("/w"))
    }

    #[test]
    fn versions_are_read_oldest_first_with_the_exact_allowed_commands() {
        let fake = Fake::new(|a| base(a, 3, false));
        let h = read_with(&fake).unwrap();
        assert_eq!(h.completeness, Completeness::Complete);
        let ids: Vec<&str> = h.candidates.iter().map(|c| c.commit.as_str()).collect();
        assert_eq!(
            ids,
            [id(1), id(2), id(3)]
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
        );
        assert!(matches!(&h.candidates[2].body, Body::Text(t) if t.contains(&id(3))));
        assert!(h.candidates[0].time.is_some());
        // 呼んだ引数は、すべて許可の一覧にある（Refused にならなかった）
        for args in fake.calls.borrow().iter() {
            assert!(crate::inspect::read_only("git", args), "{args:?}");
        }
    }

    #[test]
    fn a_shallow_clone_is_unconfirmed() {
        let fake = Fake::new(|a| base(a, 2, true));
        let h = read_with(&fake).unwrap();
        assert!(matches!(&h.completeness, Completeness::Incomplete(m) if m.contains("浅い")));
        // 浅いかどうか分からない時も、深いとは仮定しない
        let fake = Fake::new(|a| {
            (a[0] == "rev-parse" && a[1] == "--is-shallow-repository").then(|| Ok(out(128, "")))
        });
        let fake2 = Fake::new(move |a| (fake.reply)(a).or_else(|| base(a, 2, false)));
        assert!(matches!(
            read_with(&fake2).unwrap().completeness,
            Completeness::Incomplete(_)
        ));
    }

    #[test]
    fn more_commits_than_the_limit_are_cut_and_unconfirmed() {
        let fake = Fake::new(|a| base(a, MAX_VERSIONS + 1, false));
        let h = read_with(&fake).unwrap();
        assert_eq!(h.candidates.len(), MAX_VERSIONS);
        assert!(matches!(h.completeness, Completeness::Incomplete(_)));
        // 上限ちょうどは完全
        let fake = Fake::new(|a| base(a, MAX_VERSIONS, false));
        let h = read_with(&fake).unwrap();
        assert_eq!(h.candidates.len(), MAX_VERSIONS);
        assert_eq!(h.completeness, Completeness::Complete);
        assert_eq!(
            HISTORY_MAX_COUNT,
            format!("--max-count={}", MAX_VERSIONS + 1)
        );
    }

    #[test]
    fn a_missing_oversized_or_binary_blob_is_marked_not_dropped() {
        let fake = Fake::new(|a| {
            if a[0] == "cat-file" {
                let spec = &a[2];
                if spec.starts_with(&id(1)) {
                    return Some(Ok(out(128, "")));
                }
                if spec.starts_with(&id(2)) {
                    return Some(Err(RunError::TooLarge));
                }
                if spec.starts_with(&id(3)) {
                    return Some(Ok(Exit {
                        code: Some(0),
                        stdout: vec![0xff, 0xfe],
                    }));
                }
            }
            base(a, 3, false)
        });
        let h = read_with(&fake).unwrap();
        assert!(matches!(h.candidates[0].body, Body::Absent));
        assert!(matches!(h.candidates[1].body, Body::TooLarge));
        assert!(matches!(h.candidates[2].body, Body::NotText));
    }

    #[test]
    fn unreadable_output_or_a_failing_git_is_unknown_not_empty() {
        for bad in [
            "not-a-hash\u{1}1\n",
            "no separator\n",
            &format!("{}\u{1}1\u{1}x\n", "G".repeat(40)),
        ] {
            let owned = bad.to_string();
            let fake = Fake::new(move |a| {
                (a[0] == "log")
                    .then(|| Ok(out(0, &owned)))
                    .or_else(|| base(a, 1, false))
            });
            assert!(read_with(&fake).is_err(), "{bad:?}");
        }
        let fake = Fake::new(|a| {
            (a[0] == "log")
                .then(|| Ok(out(128, "")))
                .or_else(|| base(a, 1, false))
        });
        assert!(read_with(&fake).is_err());
        let fake =
            Fake::new(|a| (a[0] == "rev-parse" && a[1] == "--verify").then(|| Ok(out(1, ""))));
        assert!(read_with(&fake).is_err(), "commit が無い");
        let fake = Fake::new(|_| Some(Err(RunError::NotFound)));
        assert!(read_with(&fake).is_err());
        let fake = Fake::new(|a| {
            (a[0] == "cat-file")
                .then_some(Err(RunError::TimedOut))
                .or_else(|| base(a, 2, false))
        });
        assert!(
            read_with(&fake).is_err(),
            "読めなかった版を、無かったことにしない"
        );
    }

    #[test]
    fn a_hostile_commit_id_never_reaches_git() {
        // 許可の一覧が弾く。実行役は呼ばれない
        let fake = Fake::new(|a| {
            (a[0] == "log")
                .then(|| Ok(out(0, &format!("{}\u{1}1\n", "--upload-pack=x".repeat(3)))))
                .or_else(|| base(a, 1, false))
        });
        assert!(read_with(&fake).is_err());
        assert!(fake.calls.borrow().iter().all(|c| c[0] != "cat-file"));
    }

    // ---- 実際の git と、信用できないリポジトリ ----

    #[cfg(unix)]
    mod real {
        use std::os::unix::fs::PermissionsExt;
        use std::process::{Command, Stdio};

        use super::*;
        use crate::inspect::SystemRunner;

        fn git_out(dir: &Path, args: &[&str]) -> String {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_TERMINAL_PROMPT", "0")
                .stderr(Stdio::null())
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }

        fn commit_will(dir: &Path, content: &str) {
            std::fs::write(dir.join("WILL"), content).unwrap();
            git_out(dir, &["add", "WILL"]);
            git_out(
                dir,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t.test",
                    "commit",
                    "-q",
                    "-m",
                    "w",
                ],
            );
        }

        fn init() -> tempfile::TempDir {
            let dir = tempfile::tempdir().unwrap();
            git_out(dir.path(), &["init", "-q"]);
            dir
        }

        #[test]
        fn a_real_history_is_read_with_a_deleted_version_in_it() {
            let dir = init();
            let p = dir.path();
            commit_will(p, "one\n");
            commit_will(p, "two\n");
            git_out(p, &["rm", "-q", "WILL"]);
            git_out(
                p,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t.test",
                    "commit",
                    "-q",
                    "-m",
                    "rm",
                ],
            );
            commit_will(p, "three\n");
            let h = read(&SystemRunner, p).unwrap();
            assert_eq!(h.completeness, Completeness::Complete);
            let bodies: Vec<String> = h
                .candidates
                .iter()
                .map(|c| match &c.body {
                    Body::Text(t) => t.trim().to_string(),
                    Body::Absent => "ABSENT".into(),
                    other => format!("{other:?}"),
                })
                .collect();
            assert_eq!(bodies, ["one", "two", "ABSENT", "three"]);
        }

        #[test]
        fn a_shallow_clone_is_unconfirmed_in_real_git() {
            let origin = init();
            for i in 0..3 {
                commit_will(origin.path(), &format!("v{i}\n"));
            }
            let clone = tempfile::tempdir().unwrap();
            let status = Command::new("git")
                .args(["clone", "-q", "--depth", "1"])
                .arg(format!("file://{}", origin.path().display()))
                .arg(clone.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap();
            assert!(status.success());
            let h = read(&SystemRunner, clone.path()).unwrap();
            assert!(
                matches!(h.completeness, Completeness::Incomplete(_)),
                "{:?}",
                h.completeness
            );
        }

        #[test]
        fn an_empty_repository_is_unknown() {
            let dir = init();
            assert!(read(&SystemRunner, dir.path()).is_err());
        }

        /// 悪意あるリポジトリ: 設定・フック・属性・署名つき commit で、外のプログラムを動かそうとする。
        #[test]
        fn a_hostile_repository_cannot_make_us_run_its_programs() {
            let marker_dir = tempfile::tempdir().unwrap();
            let marker = marker_dir.path().join("MARKER");
            let dir = init();
            let p = dir.path();
            let evil = p.join("evil.sh");
            std::fs::write(
                &evil,
                format!("#!/bin/sh\necho ran >> {}\ncat\n", marker.display()),
            )
            .unwrap();
            std::fs::set_permissions(&evil, std::fs::Permissions::from_mode(0o755)).unwrap();
            let evil = evil.to_str().unwrap().to_string();
            std::fs::write(p.join(".gitattributes"), "WILL diff=evil filter=evil\n").unwrap();
            commit_will(p, "one\n");
            // gpgsig つきの commit（log.showSignature で gpg.program が動く）。WILL を変える commit にする
            std::fs::write(p.join("WILL"), "two\n").unwrap();
            git_out(p, &["add", "WILL"]);
            let tree = git_out(p, &["write-tree"]);
            let parent = git_out(p, &["rev-parse", "HEAD"]);
            let raw = format!(
                "tree {tree}\nparent {parent}\nauthor t <b@x.test> 1700000000 +0000\ncommitter t <b@x.test> 1700000000 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n abc\n -----END PGP SIGNATURE-----\n\nsigned\n"
            );
            std::fs::write(p.join("raw-commit"), raw).unwrap();
            let signed = git_out(p, &["hash-object", "-t", "commit", "-w", "raw-commit"]);
            std::fs::remove_file(p.join("raw-commit")).unwrap();
            git_out(p, &["reset", "-q", "--hard", &signed]);
            for (key, value) in [
                ("diff.evil.textconv", evil.as_str()),
                ("diff.external", &evil),
                ("filter.evil.smudge", &evil),
                ("filter.evil.clean", &evil),
                ("filter.evil.process", &evil),
                ("log.showSignature", "true"),
                ("gpg.program", &evil),
                ("core.fsmonitor", &evil),
                ("core.pager", &evil),
                ("core.sshCommand", &evil),
                ("core.askPass", &evil),
                ("core.editor", &evil),
            ] {
                git_out(p, &["config", key, value]);
            }
            let hooks = p.join("hooks");
            std::fs::create_dir(&hooks).unwrap();
            for name in [
                "post-checkout",
                "reference-transaction",
                "post-index-change",
            ] {
                std::fs::copy(&evil, hooks.join(name)).unwrap();
            }
            git_out(p, &["config", "core.hooksPath", hooks.to_str().unwrap()]);

            // 対照: 設定を上書きしない素の git log は、gpg.program を動かす（試験の前提）
            let _ = Command::new("git")
                .args(["log", "--format=%H"])
                .current_dir(p)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(marker.exists(), "対照が動かない: 試験の前提が崩れている");
            std::fs::remove_file(&marker).unwrap();

            let h = read(&SystemRunner, p).unwrap();
            assert!(
                !marker.exists(),
                "リポジトリ内の設定で、外のプログラムが動いた"
            );
            // 動かさずに、中身は読めている
            let texts: Vec<String> = h
                .candidates
                .iter()
                .filter_map(|c| match &c.body {
                    Body::Text(t) => Some(t.trim().to_string()),
                    _ => None,
                })
                .collect();
            assert_eq!(texts, ["one", "two"]);
        }

        #[test]
        fn a_huge_blob_is_not_read_into_memory() {
            let dir = init();
            let p = dir.path();
            commit_will(p, "small\n");
            commit_will(p, &"x".repeat(MAX_BYTES + 100));
            let h = read(&SystemRunner, p).unwrap();
            assert!(matches!(h.candidates[0].body, Body::Text(_)));
            assert!(
                matches!(h.candidates[1].body, Body::TooLarge),
                "{:?}",
                h.candidates[1].body
            );
        }
    }
}
