//! 予行のために、外のコマンド（git・gh・gitleaks）で事実を読み取る。
//!
//! - 読み取りだけ。呼ぶサブコマンドは許可の一覧にあるものだけで、外れたら呼ばずに「未取得」にする
//! - シェルを通さず、引数の配列で渡す。WILL の値は、検証した名前だけを渡す
//! - 呼べない・失敗・時間切れ・出力が大きすぎる、は失敗でなく「未取得」「未検査」として返す
//! - 検査済みとは、gitleaks が正常に終わった時だけ言う

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use will_core::facts::{
    AuthorCount, Evidence, Facts, Fetched, FileSummary, Finding, HistoryCounts, PublishFacts,
    RelaxFacts, Scan,
};
use will_core::will::{Action, Publish, Will};

const GH_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(20),
    max_output: 1 << 20,
};
const GIT_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(20),
    max_output: 8 << 20,
};
const LEAKS_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(120),
    max_output: 8 << 20,
};
/// 一覧に持つファイル名の数。
const TOP_FILES: usize = 10;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub timeout: Duration,
    pub max_output: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    /// 実行ファイルが無い。
    NotFound,
    /// 起動や読み取りに失敗した。
    Failed,
    TimedOut,
    TooLarge,
    /// 読み取り専用の許可の一覧に無いため、呼ばなかった。
    Refused,
}

#[derive(Debug, Clone)]
pub struct Exit {
    /// シグナルで終わった時は `None`。
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
}

/// 外のコマンドの呼び出し口。試験では偽物に差し替える。
pub trait Runner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        dir: Option<&Path>,
        limits: Limits,
    ) -> Result<Exit, RunError>;
}

/// 読み取りだけの呼び出しか。許可の一覧にないものは呼ばない。
pub fn read_only(program: &str, args: &[String]) -> bool {
    let first = args.first().map(String::as_str);
    let has = |flags: &[&str]| {
        args.iter()
            .any(|a| flags.contains(&a.as_str()) || a.starts_with("--method="))
    };
    match program {
        "git" => match first {
            Some("ls-tree" | "log" | "rev-parse") => true,
            Some("config") => args.get(1).map(String::as_str) == Some("--get"),
            _ => false,
        },
        "gh" => {
            first == Some("api")
                && !has(&["--method", "-X", "--input", "-F", "--field"])
                && !args.iter().any(|a| a.starts_with("-X"))
                && match args.get(1).map(String::as_str) {
                    Some("graphql") => args
                        .iter()
                        .any(|a| a.starts_with("query=query") || a.starts_with("query=query(")),
                    // -f / --raw-field は、付けると GET が POST になる
                    Some(path) => path.starts_with("repos/") && !has(&["-f", "--raw-field"]),
                    None => false,
                }
        }
        "gitleaks" => {
            first == Some("detect")
                && args
                    .iter()
                    .position(|a| a == "--report-path")
                    .is_none_or(|i| args.get(i + 1).map(String::as_str) == Some("-"))
        }
        _ => false,
    }
}

fn call(
    runner: &dyn Runner,
    program: &str,
    args: &[&str],
    dir: Option<&Path>,
    limits: Limits,
) -> Result<Exit, RunError> {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    if !read_only(program, &args) {
        return Err(RunError::Refused);
    }
    runner.run(program, &args, dir, limits)
}

fn explain(program: &str, e: &RunError) -> String {
    match e {
        RunError::NotFound => format!("{program} が見つかりません"),
        RunError::Failed => format!("{program} を実行できませんでした"),
        RunError::TimedOut => format!("{program} が時間内に終わりませんでした"),
        RunError::TooLarge => format!("{program} の出力が大きすぎます"),
        RunError::Refused => format!("{program} の呼び出しは読み取り専用の一覧にありません"),
    }
}

/// 成功（終了コード 0）した出力だけを返す。
fn succeed(
    runner: &dyn Runner,
    program: &str,
    args: &[&str],
    dir: Option<&Path>,
    limits: Limits,
    hint: &str,
) -> Result<Vec<u8>, String> {
    match call(runner, program, args, dir, limits) {
        Ok(Exit {
            code: Some(0),
            stdout,
        }) => Ok(stdout),
        Ok(_) => Err(format!("{program} が失敗しました（{hint}）")),
        Err(e) => Err(explain(program, &e)),
    }
}

/// 実際に外のコマンドを呼ぶ。シェルは通さない。
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        dir: Option<&Path>,
        limits: Limits,
    ) -> Result<Exit, RunError> {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("NO_COLOR", "1");
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        let mut child = command.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                RunError::NotFound
            } else {
                RunError::Failed
            }
        })?;
        let mut pipe = child.stdout.take().ok_or(RunError::Failed)?;
        let too_large = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&too_large);
        let (tx, rx) = mpsc::channel();
        let max = limits.max_output;
        thread::spawn(move || {
            let mut data = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        data.extend_from_slice(&buf[..n]);
                        if data.len() > max {
                            flag.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            }
            let _ = tx.send(data);
        });
        let deadline = Instant::now() + limits.timeout;
        let status = loop {
            if too_large.load(Ordering::SeqCst) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RunError::TooLarge);
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(_) => {
                    let _ = child.kill();
                    return Err(RunError::Failed);
                }
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RunError::TimedOut);
            }
            thread::sleep(Duration::from_millis(10));
        };
        let stdout = rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| RunError::Failed)?;
        if too_large.load(Ordering::SeqCst) || stdout.len() > max {
            return Err(RunError::TooLarge);
        }
        Ok(Exit {
            code: status.code(),
            stdout,
        })
    }
}

/// `github.com/<owner>/<repo>` を、GitHub の名前の規則で検証して分ける。
pub fn split_target(target: &str) -> Option<(&str, &str)> {
    let (owner, repo) = target.strip_prefix("github.com/")?.split_once('/')?;
    let owner_ok = !owner.is_empty()
        && owner.len() <= 39
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && !owner.contains("--")
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let repo_ok = !repo.is_empty()
        && repo.len() <= 100
        && repo != "."
        && repo != ".."
        && !repo.to_ascii_lowercase().ends_with(".git")
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.');
    (owner_ok && repo_ok).then_some((owner, repo))
}

pub struct Inspector<'a> {
    pub runner: &'a dyn Runner,
    /// いま開いているリポジトリの名前（`github.com/<owner>/<repo>`、小文字）。
    pub here: String,
    /// いまのディレクトリ。対象が `here` の時だけ、手元の checkout として読む。
    pub cwd: Option<PathBuf>,
}

impl Inspector<'_> {
    /// 公開と緩めるの項目の事実を集める。外の世界は読むだけ。
    pub fn gather(&self, will: &Will) -> Evidence {
        let mut evidence = Evidence::default();
        for item in &will.owned {
            let local = self
                .cwd
                .as_deref()
                .filter(|_| item.target.eq_ignore_ascii_case(&self.here));
            match &item.action {
                Action::Publish(Publish::Snapshot { .. }) => {
                    evidence.insert(&item.id, Facts::Publish(self.snapshot(local)));
                }
                Action::Publish(Publish::Flip) => {
                    evidence.insert(&item.id, Facts::Publish(self.flip(&item.target, local)));
                }
                Action::Relax(_) => {
                    evidence.insert(&item.id, Facts::Relax(self.relax(&item.target, local)));
                }
                _ => {}
            }
        }
        evidence
    }

    fn not_local() -> String {
        "対象は、いま開いているリポジトリではありません".to_string()
    }

    fn snapshot(&self, local: Option<&Path>) -> PublishFacts {
        let Some(dir) = local else {
            return PublishFacts {
                files: Some(Fetched::Missing(Self::not_local())),
                counts: None,
                scan: Scan::Skipped(Self::not_local()),
            };
        };
        PublishFacts {
            files: Some(self.files(dir)),
            counts: None,
            scan: self.scan(dir, false),
        }
    }

    fn flip(&self, target: &str, local: Option<&Path>) -> PublishFacts {
        PublishFacts {
            files: None,
            counts: Some(self.counts(target)),
            scan: match local {
                Some(dir) => self.scan(dir, true),
                None => Scan::Skipped(Self::not_local()),
            },
        }
    }

    fn files(&self, dir: &Path) -> Fetched<FileSummary> {
        match succeed(
            self.runner,
            "git",
            &["ls-tree", "-r", "-z", "--name-only", "HEAD"],
            Some(dir),
            GIT_LIMITS,
            "コミットが無い、または git のリポジトリではない",
        ) {
            Ok(out) => {
                let names: Vec<String> = out
                    .split(|b| *b == 0)
                    .filter(|n| !n.is_empty())
                    .map(|n| String::from_utf8_lossy(n).into_owned())
                    .collect();
                Fetched::Got(FileSummary {
                    total: names.len(),
                    top: names.into_iter().take(TOP_FILES).collect(),
                })
            }
            Err(reason) => Fetched::Missing(reason),
        }
    }

    fn counts(&self, target: &str) -> HistoryCounts {
        let missing = |reason: String| HistoryCounts {
            commits: Fetched::Missing(reason.clone()),
            issues: Fetched::Missing(reason.clone()),
            pulls: Fetched::Missing(reason.clone()),
            runs: Fetched::Missing(reason),
        };
        let Some((owner, repo)) = split_target(target) else {
            return missing("リポジトリの名前が GitHub の規則に合いません".into());
        };
        let owner_arg = format!("owner={owner}");
        let name_arg = format!("name={repo}");
        let query = "query=query($owner:String!,$name:String!){repository(owner:$owner,name:$name){defaultBranchRef{target{... on Commit{history{totalCount}}}} issues{totalCount} pullRequests{totalCount}}}";
        let graph = succeed(
            self.runner,
            "gh",
            &[
                "api", "graphql", "-f", &owner_arg, "-f", &name_arg, "-f", query,
            ],
            None,
            GH_LIMITS,
            "未認証・オフライン・権限不足など",
        )
        .and_then(|out| {
            serde_json::from_slice::<serde_json::Value>(&out)
                .map_err(|_| "gh の答えを読めません".to_string())
        });
        let pick = |value: &serde_json::Value, path: &[&str]| -> Fetched<u64> {
            let mut at = value;
            for key in path {
                at = &at[*key];
            }
            match at.as_u64() {
                Some(n) => Fetched::Got(n),
                None => Fetched::Missing("gh の答えに数がありません".into()),
            }
        };
        let (commits, issues, pulls) = match &graph {
            Ok(v) => {
                let repo = ["data", "repository"];
                (
                    pick(
                        v,
                        &[
                            repo[0],
                            repo[1],
                            "defaultBranchRef",
                            "target",
                            "history",
                            "totalCount",
                        ],
                    ),
                    pick(v, &[repo[0], repo[1], "issues", "totalCount"]),
                    pick(v, &[repo[0], repo[1], "pullRequests", "totalCount"]),
                )
            }
            Err(reason) => (
                Fetched::Missing(reason.clone()),
                Fetched::Missing(reason.clone()),
                Fetched::Missing(reason.clone()),
            ),
        };
        let runs_path = format!("repos/{owner}/{repo}/actions/runs?per_page=1");
        let runs = match succeed(
            self.runner,
            "gh",
            &["api", &runs_path],
            None,
            GH_LIMITS,
            "未認証・オフライン・権限不足など",
        )
        .and_then(|out| {
            serde_json::from_slice::<serde_json::Value>(&out)
                .map_err(|_| "gh の答えを読めません".to_string())
        }) {
            Ok(v) => pick(&v, &["total_count"]),
            Err(reason) => Fetched::Missing(reason),
        };
        HistoryCounts {
            commits,
            issues,
            pulls,
            runs,
        }
    }

    /// gitleaks（既定の規則）。正常に終わった時だけ「検査した」とする。
    fn scan(&self, dir: &Path, history: bool) -> Scan {
        let Some(dir_arg) = dir.to_str() else {
            return Scan::Skipped("手元の場所の名前が UTF-8 ではありません".into());
        };
        let mut args = vec!["detect"];
        if !history {
            args.push("--no-git");
        }
        args.extend([
            "--source",
            dir_arg,
            "--report-format",
            "json",
            "--report-path",
            "-",
            "--redact",
            // 見つかった時の終了コードを 1（失敗と同じ）から分ける
            "--exit-code",
            "2",
            "--no-banner",
            "--log-level",
            "error",
        ]);
        match call(self.runner, "gitleaks", &args, Some(dir), LEAKS_LIMITS) {
            Ok(Exit {
                code: Some(0),
                stdout,
            }) => {
                // 0 は「見つからなかった」。出力があれば（空の配列のはず）読んで確かめる
                if stdout.iter().all(u8::is_ascii_whitespace) {
                    Scan::Done(Vec::new())
                } else {
                    match parse_findings(&stdout) {
                        Some(findings) if findings.is_empty() => Scan::Done(findings),
                        _ => Scan::Skipped("gitleaks の結果を読めませんでした".into()),
                    }
                }
            }
            Ok(Exit {
                code: Some(2),
                stdout,
            }) => match parse_findings(&stdout) {
                Some(findings) if !findings.is_empty() => Scan::Done(findings),
                _ => Scan::Skipped("gitleaks の結果を読めませんでした".into()),
            },
            Ok(_) => Scan::Skipped("gitleaks が失敗しました".into()),
            Err(e) => Scan::Skipped(explain("gitleaks", &e)),
        }
    }

    fn relax(&self, target: &str, local: Option<&Path>) -> RelaxFacts {
        let Some(dir) = local else {
            return RelaxFacts {
                authors: Fetched::Missing(Self::not_local()),
            };
        };
        RelaxFacts {
            authors: self.authors(dir, target),
        }
    }

    /// 本人以外の作者の数。commit のメールで近似する（厳密ではない）。
    fn authors(&self, dir: &Path, target: &str) -> Fetched<AuthorCount> {
        // 浅い clone は、履歴が足りない。数えると少なく出て、安心させてしまう
        match succeed(
            self.runner,
            "git",
            &["rev-parse", "--is-shallow-repository"],
            Some(dir),
            GIT_LIMITS,
            "git のリポジトリではない",
        ) {
            Ok(out) if String::from_utf8_lossy(&out).trim() == "true" => {
                return Fetched::Missing(
                    "浅い clone のため履歴が足りません（fetch-depth: 0 で取得してください）".into(),
                )
            }
            Ok(_) => {}
            Err(reason) => return Fetched::Missing(reason),
        }
        let log = match succeed(
            self.runner,
            "git",
            &["log", "--format=%aE"],
            Some(dir),
            GIT_LIMITS,
            "コミットが無い、または git のリポジトリではない",
        ) {
            Ok(out) => out,
            Err(reason) => return Fetched::Missing(reason),
        };
        let mut mine: Vec<String> = Vec::new();
        if let Some((owner, _)) = split_target(target) {
            let owner = owner.to_ascii_lowercase();
            mine.push(format!("{owner}@users.noreply.github.com"));
            mine.push(format!("+{owner}@users.noreply.github.com"));
        }
        if let Ok(out) = succeed(
            self.runner,
            "git",
            &["config", "--get", "user.email"],
            Some(dir),
            GIT_LIMITS,
            "",
        ) {
            let email = String::from_utf8_lossy(&out).trim().to_ascii_lowercase();
            if !email.is_empty() {
                mine.push(email);
            }
        }
        Fetched::Got(count_others(&String::from_utf8_lossy(&log), &mine))
    }
}

/// `git log --format=%aE` の出力から、本人以外のメールの種類を数える。
/// `mine` の要素は、完全一致、または `+` で始まるものは末尾一致で本人とする。
pub fn count_others(log: &str, mine: &[String]) -> AuthorCount {
    let mut others = std::collections::BTreeSet::new();
    let mut without_email = 0;
    for line in log.lines() {
        let email = line.trim().to_ascii_lowercase();
        if email.is_empty() {
            without_email += 1;
            continue;
        }
        let is_mine = mine.iter().any(|m| {
            if m.starts_with('+') {
                email.ends_with(m.as_str())
            } else {
                email == *m
            }
        });
        if !is_mine {
            others.insert(email);
        }
    }
    AuthorCount {
        others: others.len(),
        without_email,
    }
}

/// gitleaks の JSON の報告から、場所と規則だけを取る（値は読まない）。
pub fn parse_findings(out: &[u8]) -> Option<Vec<Finding>> {
    let value: serde_json::Value = serde_json::from_slice(out).ok()?;
    let list = value.as_array()?;
    let mut findings = Vec::new();
    for entry in list {
        let text = |key: &str| entry[key].as_str().unwrap_or("").to_string();
        findings.push(Finding {
            rule: text("RuleID"),
            file: text("File"),
            line: entry["StartLine"].as_u64().unwrap_or(0),
            commit: Some(text("Commit"))
                .filter(|c| !c.is_empty())
                .map(|c| c.chars().take(8).collect()),
        });
    }
    Some(findings)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    type Reply = Result<Exit, RunError>;
    type Responder = Box<dyn Fn(&str, &[String]) -> Reply>;

    /// 呼び出しを記録し、決めた答えを返す偽物。
    struct Fake {
        calls: RefCell<Vec<(String, Vec<String>)>>,
        reply: Responder,
    }

    impl Fake {
        fn new(reply: impl Fn(&str, &[String]) -> Reply + 'static) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                reply: Box::new(reply),
            }
        }

        fn calls(&self) -> Vec<(String, Vec<String>)> {
            self.calls.borrow().clone()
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
            self.calls
                .borrow_mut()
                .push((program.to_string(), args.to_vec()));
            (self.reply)(program, args)
        }
    }

    fn out(code: i32, text: &str) -> Reply {
        Ok(Exit {
            code: Some(code),
            stdout: text.as_bytes().to_vec(),
        })
    }

    fn inspector(fake: &Fake) -> Inspector<'_> {
        Inspector {
            runner: fake,
            here: "github.com/example/notes".into(),
            cwd: Some(PathBuf::from("/work")),
        }
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| i.to_string()).collect()
    }

    // ---- 許可の一覧 ----

    #[test]
    fn only_read_only_calls_are_allowed() {
        assert!(read_only("git", &s(&["ls-tree", "-r", "HEAD"])));
        assert!(read_only("git", &s(&["log", "--format=%aE"])));
        assert!(read_only("git", &s(&["config", "--get", "user.email"])));
        assert!(read_only(
            "gh",
            &s(&["api", "repos/o/r/actions/runs?per_page=1"])
        ));
        assert!(read_only(
            "gh",
            &s(&[
                "api",
                "graphql",
                "-f",
                "owner=o",
                "-f",
                "query=query($owner:String!){x}"
            ])
        ));
        assert!(read_only(
            "gitleaks",
            &s(&["detect", "--report-path", "-", "--source", "/w"])
        ));
        for (program, args) in [
            ("git", s(&["push", "origin"])),
            ("git", s(&["commit", "-m", "x"])),
            ("git", s(&["config", "user.email", "x"])),
            ("git", s(&["reset", "--hard"])),
            ("gh", s(&["issue", "create"])),
            ("gh", s(&["repo", "edit", "--visibility", "public"])),
            ("gh", s(&["api", "--method", "PATCH", "repos/o/r"])),
            ("gh", s(&["api", "repos/o/r", "-X", "DELETE"])),
            ("gh", s(&["api", "repos/o/r", "-XPATCH"])),
            ("gh", s(&["api", "repos/o/r", "--method=PATCH"])),
            ("gh", s(&["api", "repos/o/r", "--input", "-"])),
            ("gh", s(&["api", "repos/o/r", "-f", "visibility=public"])),
            ("gh", s(&["api", "user"])),
            ("gh", s(&["api", "graphql", "-f", "query=mutation{x}"])),
            ("gitleaks", s(&["detect", "--report-path", "/etc/x"])),
            ("gitleaks", s(&["protect"])),
            ("rm", s(&["-rf", "/"])),
            ("sh", s(&["-c", "true"])),
        ] {
            assert!(!read_only(program, &args), "{program} {args:?}");
        }
    }

    #[test]
    fn a_refused_call_never_reaches_the_runner() {
        let fake = Fake::new(|_, _| out(0, ""));
        let got = call(&fake, "git", &["push"], None, GIT_LIMITS);
        assert_eq!(got.unwrap_err(), RunError::Refused);
        assert!(fake.calls().is_empty());
    }

    // ---- 名前の検証 ----

    #[test]
    fn target_names_follow_github_rules() {
        assert_eq!(
            split_target("github.com/example/notes"),
            Some(("example", "notes"))
        );
        assert_eq!(split_target("github.com/a-b/c_d.e"), Some(("a-b", "c_d.e")));
        for bad in [
            "",
            "example/notes",
            "gitlab.com/example/notes",
            "github.com/example",
            "github.com//notes",
            "github.com/example/",
            "github.com/-ex/notes",
            "github.com/ex-/notes",
            "github.com/e--x/notes",
            "github.com/example/no tes",
            "github.com/example/no\ntes",
            "github.com/example/notes;rm -rf",
            "github.com/example/$(id)",
            "github.com/example/notes/extra",
            "github.com/example/..",
            "github.com/example/x.git",
            "github.com/exa mple/notes",
            "github.com/日本語/notes",
        ] {
            assert_eq!(split_target(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_bad_name_calls_nothing_and_is_reported_missing() {
        let fake = Fake::new(|_, _| out(0, ""));
        let counts = inspector(&fake).counts("github.com/example/no;tes");
        assert!(fake.calls().is_empty());
        for v in [&counts.commits, &counts.issues, &counts.pulls, &counts.runs] {
            assert!(
                matches!(v, Fetched::Missing(m) if m.contains("規則")),
                "{v:?}"
            );
        }
    }

    // ---- 外のコマンドの実行（実際のプロセス） ----

    #[cfg(unix)]
    mod system {
        use super::*;

        fn limits(ms: u64, max: usize) -> Limits {
            Limits {
                timeout: Duration::from_millis(ms),
                max_output: max,
            }
        }

        #[test]
        fn a_missing_program_is_not_found() {
            let got = SystemRunner.run("will-no-such-program-xyz", &[], None, limits(2000, 100));
            assert_eq!(got.unwrap_err(), RunError::NotFound);
        }

        #[test]
        fn a_slow_program_times_out_and_is_stopped() {
            let started = Instant::now();
            let got = SystemRunner.run("sleep", &s(&["30"]), None, limits(200, 100));
            assert_eq!(got.unwrap_err(), RunError::TimedOut);
            assert!(started.elapsed() < Duration::from_secs(5));
        }

        #[test]
        fn a_huge_output_is_cut_off() {
            let started = Instant::now();
            let got = SystemRunner.run("yes", &[], None, limits(10_000, 4096));
            assert_eq!(got.unwrap_err(), RunError::TooLarge);
            assert!(started.elapsed() < Duration::from_secs(5));
        }

        #[test]
        fn output_and_exit_code_are_returned_and_no_shell_is_used() {
            let got = SystemRunner
                .run("echo", &s(&["a;b $(id) `x` | c"]), None, limits(2000, 1000))
                .unwrap();
            assert_eq!(got.code, Some(0));
            assert_eq!(String::from_utf8_lossy(&got.stdout), "a;b $(id) `x` | c\n");
            let got = SystemRunner
                .run("false", &[], None, limits(2000, 1000))
                .unwrap();
            assert_eq!(got.code, Some(1));
        }

        #[test]
        fn output_exactly_at_the_limit_is_kept() {
            let got = SystemRunner
                .run("echo", &s(&["abcd"]), None, limits(2000, 5))
                .unwrap();
            assert_eq!(got.stdout, b"abcd\n");
        }
    }

    // ---- ファイル ----

    #[test]
    fn files_are_counted_and_the_top_is_kept() {
        let names: Vec<String> = (0..25).map(|n| format!("f{n:02}.rs")).collect();
        let text = format!("{}\0", names.join("\0"));
        let fake = Fake::new(move |_, _| out(0, &text));
        let Fetched::Got(f) = inspector(&fake).files(Path::new("/w")) else {
            panic!("取れるはず")
        };
        assert_eq!(f.total, 25);
        assert_eq!(f.top.len(), 10);
        assert_eq!(f.top[0], "f00.rs");
    }

    #[test]
    fn files_with_odd_names_and_an_empty_tree() {
        let fake = Fake::new(|_, _| out(0, "a\nb.txt\0日本語.md\0"));
        let Fetched::Got(f) = inspector(&fake).files(Path::new("/w")) else {
            panic!()
        };
        assert_eq!(f.top, vec!["a\nb.txt", "日本語.md"]);
        let fake = Fake::new(|_, _| out(0, ""));
        let Fetched::Got(f) = inspector(&fake).files(Path::new("/w")) else {
            panic!()
        };
        assert_eq!(f.total, 0);
    }

    #[test]
    fn files_failures_become_missing_not_errors() {
        for (reply, word) in [
            (Err(RunError::NotFound), "git が見つかりません"),
            (Err(RunError::TimedOut), "時間内"),
            (Err(RunError::TooLarge), "大きすぎます"),
            (out(128, ""), "失敗"),
        ] {
            let fake = Fake::new(move |_, _| reply.clone());
            let got = inspector(&fake).files(Path::new("/w"));
            assert!(
                matches!(&got, Fetched::Missing(m) if m.contains(word)),
                "{got:?}"
            );
        }
    }

    // ---- gh の数 ----

    const GRAPH: &str = r#"{"data":{"repository":{"defaultBranchRef":{"target":{"history":{"totalCount":1200}}},"issues":{"totalCount":38},"pullRequests":{"totalCount":12}}}}"#;

    fn gh_ok(program: &str, args: &[String]) -> Reply {
        assert_eq!(program, "gh");
        if args[1] == "graphql" {
            out(0, GRAPH)
        } else {
            out(0, r#"{"total_count":940,"workflow_runs":[]}"#)
        }
    }

    #[test]
    fn counts_come_from_one_graphql_query_and_the_runs_endpoint() {
        let fake = Fake::new(gh_ok);
        let c = inspector(&fake).counts("github.com/example/notes");
        assert_eq!(c.commits, Fetched::Got(1200));
        assert_eq!(c.issues, Fetched::Got(38));
        assert_eq!(c.pulls, Fetched::Got(12));
        assert_eq!(c.runs, Fetched::Got(940));
        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        // 値は引数の配列で渡し、シェルの文字列に連結しない
        assert!(calls[0].1.contains(&"owner=example".to_string()));
        assert!(calls[0].1.contains(&"name=notes".to_string()));
        assert_eq!(calls[1].1[1], "repos/example/notes/actions/runs?per_page=1");
        assert!(calls.iter().all(|(_, a)| read_only("gh", a)));
    }

    #[test]
    fn counts_without_gh_or_without_login_are_missing() {
        for reply in [Err(RunError::NotFound), out(4, ""), Err(RunError::TimedOut)] {
            let fake = Fake::new(move |_, _| reply.clone());
            let c = inspector(&fake).counts("github.com/example/notes");
            for v in [&c.commits, &c.issues, &c.pulls, &c.runs] {
                assert!(matches!(v, Fetched::Missing(_)), "{v:?}");
            }
        }
    }

    #[test]
    fn a_huge_gh_answer_is_missing() {
        let fake = Fake::new(|_, _| Err(RunError::TooLarge));
        let c = inspector(&fake).counts("github.com/example/notes");
        assert!(matches!(&c.commits, Fetched::Missing(m) if m.contains("大きすぎ")));
    }

    #[test]
    fn partly_failing_gh_answers_are_kept_partly() {
        let fake = Fake::new(|_, args| {
            if args[1] == "graphql" {
                out(0, GRAPH)
            } else {
                out(1, "")
            }
        });
        let c = inspector(&fake).counts("github.com/example/notes");
        assert_eq!(c.commits, Fetched::Got(1200));
        assert!(matches!(c.runs, Fetched::Missing(_)));
        // 空のリポジトリ（既定ブランチなし）や権限のないリポジトリ
        let fake = Fake::new(|_, args| {
            if args[1] == "graphql" {
                out(0, r#"{"data":{"repository":null}}"#)
            } else {
                out(0, "not json")
            }
        });
        let c = inspector(&fake).counts("github.com/example/notes");
        assert!(matches!(c.commits, Fetched::Missing(_)));
        assert!(matches!(c.runs, Fetched::Missing(_)));
    }

    // ---- gitleaks ----

    const LEAKS: &str = r#"[{"RuleID":"generic-api-key","File":"config/dev.env","StartLine":3,"Secret":"REDACTED","Commit":"0123456789abcdef"},{"RuleID":"private-key","File":"notes/setup.md","StartLine":41,"Commit":""}]"#;

    #[test]
    fn gitleaks_exit_two_means_findings_and_only_places_are_kept() {
        let fake = Fake::new(|_, _| out(2, LEAKS));
        let Scan::Done(f) = inspector(&fake).scan(Path::new("/w"), true) else {
            panic!("検査できたはず")
        };
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].file, "config/dev.env");
        assert_eq!(f[0].line, 3);
        assert_eq!(f[0].commit.as_deref(), Some("01234567"));
        assert_eq!(f[1].commit, None);
    }

    #[test]
    fn gitleaks_exit_zero_is_done_with_nothing_found() {
        for body in ["", "[]\n"] {
            let fake = Fake::new(move |_, _| out(0, body));
            assert_eq!(
                inspector(&fake).scan(Path::new("/w"), false),
                Scan::Done(vec![])
            );
        }
    }

    #[test]
    fn gitleaks_trouble_is_skipped_never_done() {
        for reply in [
            Err(RunError::NotFound),
            Err(RunError::TimedOut),
            Err(RunError::TooLarge),
            out(1, ""),
            out(126, ""),
            // 見つけたと言いながら読めない、または 0 なのに見つけている
            out(2, "not json"),
            out(2, "[]"),
            out(0, LEAKS),
            out(0, "garbage"),
        ] {
            let fake = Fake::new(move |_, _| reply.clone());
            let got = inspector(&fake).scan(Path::new("/w"), false);
            assert!(matches!(got, Scan::Skipped(_)), "{got:?}");
        }
    }

    #[test]
    fn snapshot_scans_the_files_and_flip_scans_the_history() {
        let fake = Fake::new(|_, _| out(0, ""));
        let i = inspector(&fake);
        i.scan(Path::new("/w"), false);
        i.scan(Path::new("/w"), true);
        let calls = fake.calls();
        assert!(calls[0].1.contains(&"--no-git".to_string()));
        assert!(!calls[1].1.contains(&"--no-git".to_string()));
        for (_, args) in &calls {
            assert!(args.contains(&"--redact".to_string()));
            assert!(read_only("gitleaks", args));
        }
    }

    // ---- 他の貢献者 ----

    fn mine(owner: &str, config: &str) -> Vec<String> {
        vec![
            format!("{owner}@users.noreply.github.com"),
            format!("+{owner}@users.noreply.github.com"),
            config.to_string(),
        ]
    }

    #[test]
    fn counting_others_handles_zero_many_and_no_email() {
        let m = mine("example", "me@example.com");
        // 本人だけ（ノーリプライの2つの形、大文字、設定のメール）
        let log = "Me@Example.com\n123+example@users.noreply.github.com\nexample@users.noreply.github.com\n";
        let c = count_others(log, &m);
        assert_eq!((c.others, c.without_email), (0, 0));
        // 空
        let c = count_others("", &m);
        assert_eq!((c.others, c.without_email), (0, 0));
        // 多数。同じメールは1人、大文字小文字は同じ
        let many: String = (0..1000)
            .map(|n| format!("user{}@x.test\n", n % 300))
            .chain(["USER1@X.TEST\n".to_string()])
            .collect();
        let c = count_others(&many, &m);
        assert_eq!(c.others, 300);
        // メール無しは数えず、別に数える。似た名前のノーリプライは本人ではない
        let c = count_others("\n\nevilexample@users.noreply.github.com\n\n", &m);
        assert_eq!((c.others, c.without_email), (1, 3));
    }

    #[test]
    fn a_shallow_clone_is_not_counted() {
        let fake = Fake::new(|_, args| {
            if args[0] == "rev-parse" {
                out(0, "true\n")
            } else {
                out(0, "a@x.test\n")
            }
        });
        let got = inspector(&fake).authors(Path::new("/w"), "github.com/example/notes");
        assert!(
            matches!(&got, Fetched::Missing(m) if m.contains("浅い clone")),
            "{got:?}"
        );
        assert!(fake.calls().iter().all(|(_, a)| a[0] != "log"));
    }

    #[test]
    fn authors_missing_when_git_is_unusable() {
        let fake = Fake::new(|_, _| Err(RunError::NotFound));
        let got = inspector(&fake).authors(Path::new("/w"), "github.com/example/notes");
        assert!(matches!(got, Fetched::Missing(_)));
        let fake = Fake::new(|_, args| {
            if args[0] == "rev-parse" {
                out(0, "false\n")
            } else {
                out(128, "")
            }
        });
        let got = inspector(&fake).authors(Path::new("/w"), "github.com/example/notes");
        assert!(matches!(got, Fetched::Missing(_)));
        let fake = Fake::new(|_, args| {
            if args[0] == "rev-parse" {
                out(0, "false\n")
            } else {
                Err(RunError::TooLarge)
            }
        });
        let got = inspector(&fake).authors(Path::new("/w"), "github.com/example/notes");
        assert!(matches!(&got, Fetched::Missing(m) if m.contains("大きすぎ")));
    }

    // ---- gather ----

    fn will_with(actions: Vec<(&str, &str, Action)>) -> Will {
        use will_core::will::Owned;
        Will {
            seq: 1,
            author: String::new(),
            warn_after: chrono::TimeDelta::days(30),
            grace: chrono::TimeDelta::days(30),
            short: false,
            human_digest: None,
            owned: actions
                .into_iter()
                .map(|(id, target, action)| Owned {
                    id: id.into(),
                    target: target.into(),
                    action,
                    burdens: vec![],
                    requests_support: false,
                })
                .collect(),
            rented: vec![],
            stanch: vec![],
            family: None,
            ignored_extensions: vec![],
            ignored_extension_fields: vec![],
            ignored_extension_values: vec![],
        }
    }

    #[test]
    fn gather_covers_publish_and_relax_only_and_runs_nothing_for_other_actions() {
        use will_core::will::Relax;
        let fake = Fake::new(|_, _| Err(RunError::NotFound));
        let will = will_with(vec![
            ("keep", "github.com/example/notes", Action::Preserve),
            (
                "pub",
                "github.com/example/notes",
                Action::Publish(Publish::Snapshot {
                    to: "github.com/example/out".into(),
                }),
            ),
            (
                "flip",
                "github.com/example/notes",
                Action::Publish(Publish::Flip),
            ),
            (
                "rel",
                "github.com/example/notes",
                Action::Relax(Relax {
                    license: "MIT".into(),
                    fork_welcome_notice: false,
                    not_later_than: None,
                }),
            ),
        ]);
        let ev = inspector(&fake).gather(&will);
        assert!(ev.get("keep").is_none());
        for id in ["pub", "flip", "rel"] {
            assert!(ev.get(id).is_some(), "{id}");
        }
        // どのコマンドも無い環境でも、失敗でなく未取得・未検査として出る
        let Some(Facts::Publish(p)) = ev.get("pub") else {
            panic!()
        };
        assert!(matches!(p.files, Some(Fetched::Missing(_))));
        assert!(matches!(p.scan, Scan::Skipped(_)));
    }

    #[test]
    fn another_repository_is_not_read_from_the_local_checkout() {
        let fake = Fake::new(gh_ok);
        let will = will_with(vec![(
            "flip",
            "github.com/other/repo",
            Action::Publish(Publish::Flip),
        )]);
        let ev = inspector(&fake).gather(&will);
        let Some(Facts::Publish(p)) = ev.get("flip") else {
            panic!()
        };
        // gh の数は取れるが、手元の履歴は検査しない
        assert_eq!(p.counts.as_ref().unwrap().commits, Fetched::Got(1200));
        assert!(matches!(p.scan, Scan::Skipped(_)));
        assert!(fake.calls().iter().all(|(p, _)| p == "gh"));
    }

    // ---- 実際の git リポジトリ ----

    #[cfg(unix)]
    mod real_git {
        use super::*;

        fn git(dir: &Path, args: &[&str]) {
            let status = Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_TERMINAL_PROMPT", "0")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }

        fn commit(dir: &Path, email: &str, file: &str) {
            std::fs::write(dir.join(file), file).unwrap();
            git(dir, &["add", file]);
            let author = format!("{email} <{email}>");
            git(
                dir,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=committer@c.test",
                    "commit",
                    "-q",
                    "--author",
                    &author,
                    "-m",
                    file,
                ],
            );
        }

        fn repo() -> tempfile::TempDir {
            let dir = tempfile::tempdir().unwrap();
            git(dir.path(), &["init", "-q"]);
            dir
        }

        fn real(dir: &Path) -> Inspector<'static> {
            Inspector {
                runner: &SystemRunner,
                here: "github.com/example/notes".into(),
                cwd: Some(dir.to_path_buf()),
            }
        }

        #[test]
        fn other_authors_are_counted_in_a_real_history() {
            let dir = repo();
            let p = dir.path();
            commit(p, "12345+example@users.noreply.github.com", "a.txt");
            commit(p, "alice@x.test", "b.txt");
            commit(p, "Alice@X.test", "c.txt");
            commit(p, "bob@x.test", "d.txt");
            let got = real(p).authors(p, "github.com/example/notes");
            assert_eq!(
                got,
                Fetched::Got(AuthorCount {
                    others: 2,
                    without_email: 0
                })
            );
            // 他人のメールを本人の設定として持てば、その人は数えない
            git(p, &["config", "user.email", "bob@x.test"]);
            let got = real(p).authors(p, "github.com/example/notes");
            assert_eq!(
                got,
                Fetched::Got(AuthorCount {
                    others: 1,
                    without_email: 0
                })
            );
        }

        #[test]
        fn a_solo_history_has_no_others() {
            let dir = repo();
            let p = dir.path();
            commit(p, "example@users.noreply.github.com", "a.txt");
            let got = real(p).authors(p, "github.com/example/notes");
            assert_eq!(
                got,
                Fetched::Got(AuthorCount {
                    others: 0,
                    without_email: 0
                })
            );
        }

        #[test]
        fn an_empty_repository_is_missing_not_zero() {
            let dir = repo();
            let got = real(dir.path()).authors(dir.path(), "github.com/example/notes");
            assert!(matches!(got, Fetched::Missing(_)), "{got:?}");
            let got = real(dir.path()).files(dir.path());
            assert!(matches!(got, Fetched::Missing(_)), "{got:?}");
        }

        #[test]
        fn not_a_git_repository_is_missing() {
            let dir = tempfile::tempdir().unwrap();
            let got = real(dir.path()).authors(dir.path(), "github.com/example/notes");
            assert!(matches!(got, Fetched::Missing(_)), "{got:?}");
        }

        #[test]
        fn a_shallow_clone_is_refused_in_a_real_repository() {
            let origin = repo();
            commit(origin.path(), "a@x.test", "a.txt");
            commit(origin.path(), "b@x.test", "b.txt");
            let target = tempfile::tempdir().unwrap();
            let url = format!("file://{}", origin.path().display());
            let dest = target.path().join("shallow");
            git(
                target.path(),
                &["clone", "-q", "--depth", "1", &url, dest.to_str().unwrap()],
            );
            let got = real(&dest).authors(&dest, "github.com/example/notes");
            assert!(
                matches!(&got, Fetched::Missing(m) if m.contains("浅い")),
                "{got:?}"
            );
        }

        #[test]
        fn the_files_of_head_are_listed() {
            let dir = repo();
            let p = dir.path();
            commit(p, "a@x.test", "one.txt");
            commit(p, "a@x.test", "two.txt");
            let Fetched::Got(f) = real(p).files(p) else {
                panic!()
            };
            assert_eq!(f.total, 2);
            assert_eq!(f.top, vec!["one.txt", "two.txt"]);
        }

        #[test]
        fn a_missing_gitleaks_is_unscanned_in_a_real_run() {
            let dir = repo();
            // この環境の gitleaks の有無によらず、検査済みと言うのは Done の時だけ
            match real(dir.path()).scan(dir.path(), false) {
                Scan::Done(f) => assert!(f.is_empty()),
                Scan::Skipped(_) => {}
            }
        }
    }
}
