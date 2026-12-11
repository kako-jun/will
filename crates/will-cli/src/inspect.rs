//! 予行のために、外のコマンド（git・gh・gitleaks）で事実を読み取る。
//!
//! - 読み取りだけ。呼べるのは、許可した引数の配列と**完全に一致**するものだけ（未知のフラグ・
//!   `--xxx=` 形・短縮形・重複は呼ばずに「未取得」にする）
//! - シェルを通さず、引数の配列で渡す。WILL の値は、検証した owner/repo だけを渡す
//! - 子プロセスの環境は空にして、必要なものだけを渡す。リポジトリ内の設定で外のプログラムが
//!   動かないよう、git の設定を上書きする（`GIT_CONFIG_COUNT`）。持ち主の信用できない
//!   リポジトリを読む前提で作る
//! - 呼べない・失敗・時間切れ・出力が大きすぎる、は失敗でなく「未取得」「未検査」として返す
//! - 検査済みとは、前提を満たした上で gitleaks が正常に終わった時だけ言う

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

/// GraphQL の問い合わせ（読み取りだけ）。許可の一覧と完全に一致する。
const GRAPHQL: &str = "query=query($owner:String!,$name:String!){repository(owner:$owner,name:$name){defaultBranchRef{target{... on Commit{history{totalCount}}}} issues{totalCount} pullRequests{totalCount}}}";
/// 作者のメール（`.mailmap` を通さない `%ae`）と、`Co-authored-by` のトレーラー。
const LOG_FORMAT: &str = "--format=%x01%ae%n%(trailers:key=Co-authored-by,valueonly)";
/// WILL を変えた commit の一覧（新しい順）。`<完全な commit ID>\x01<commit の時刻>`。
pub const HISTORY_FORMAT: &str = "--format=%H%x01%ct";
/// 読む commit の数の上限 + 1（上限を超えたことを見分けるため）。`MAX_VERSIONS + 1` と一致させる。
pub const HISTORY_MAX_COUNT: &str = "--max-count=201";
/// 履歴を走査する gitleaks が、リポジトリ内の設定で外のプログラムを動かさないために。
const LEAKS_LOG_OPTS: &str = "--log-opts=--no-textconv --no-ext-diff";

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

fn valid_owner(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 39
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn valid_repo(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s != "."
        && s != ".."
        && !s.to_ascii_lowercase().ends_with(".git")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

/// 絶対パスで、制御文字を含まず、`-` で始まらない。
fn valid_path(s: &str) -> bool {
    s.starts_with('/') && !s.chars().any(char::is_control)
}

/// `github.com/<owner>/<repo>` を、GitHub の名前の規則で検証して分ける。
pub fn split_target(target: &str) -> Option<(&str, &str)> {
    let (owner, repo) = target.strip_prefix("github.com/")?.split_once('/')?;
    (valid_owner(owner) && valid_repo(repo)).then_some((owner, repo))
}

/// 呼んでよい引数の配列か。許可した形と**完全に一致**するものだけ。
/// 可変の部分は、検証した owner・repo・絶対パスだけ。
/// commit ID（SHA-1 の40桁か、SHA-256 の64桁。小文字の16進だけ）。
pub fn valid_commit(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn read_only(program: &str, args: &[String]) -> bool {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match program {
        "git" => match a.as_slice() {
            ["rev-parse", "--show-toplevel"]
            | ["rev-parse", "--is-shallow-repository"]
            | ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]
            | ["config", "--get", "remote.origin.url"]
            | ["config", "--global", "--get", "user.email"]
            | ["ls-tree", "-r", "-z", "--name-only", "--full-tree", "HEAD"] => true,
            ["log", "--no-show-signature", "--no-textconv", "--no-ext-diff", fmt] => {
                *fmt == LOG_FORMAT
            }
            ["log", "--first-parent", "--no-show-signature", "--no-textconv", "--no-ext-diff", max, fmt, "HEAD", "--", "WILL"] => {
                *max == HISTORY_MAX_COUNT && *fmt == HISTORY_FORMAT
            }
            // フィルタ（smudge・textconv）を通さない、blob そのもの
            ["cat-file", "blob", spec] => spec.strip_suffix(":WILL").is_some_and(valid_commit),
            _ => false,
        },
        "gh" => match a.as_slice() {
            ["api", "graphql", "-f", o, "-f", n, "-f", q] => {
                *q == GRAPHQL
                    && o.strip_prefix("owner=").is_some_and(valid_owner)
                    && n.strip_prefix("name=").is_some_and(valid_repo)
            }
            ["api", path] => path
                .strip_prefix("repos/")
                .and_then(|p| p.strip_suffix("/actions/runs?per_page=1"))
                .and_then(|p| p.split_once('/'))
                .is_some_and(|(o, r)| valid_owner(o) && valid_repo(r)),
            _ => false,
        },
        "gitleaks" => leaks_args_ok(&a),
        _ => false,
    }
}

/// `scan_args` が作る形と同じ並びだけ。
fn leaks_args_ok(a: &[&str]) -> bool {
    let (history, rest) = match a {
        ["detect", "--no-git", rest @ ..] => (false, rest),
        ["detect", rest @ ..] => (true, rest),
        _ => return false,
    };
    let [source, s, config, c, ignore, i, "--ignore-gitleaks-allow", "--report-format", "json", "--report-path", "-", "--redact", "--exit-code", "2", "--no-banner", "--log-level", "error", tail @ ..] =
        rest
    else {
        return false;
    };
    *source == "--source"
        && *config == "--config"
        && *ignore == "--gitleaks-ignore-path"
        && [s, c, i].iter().all(|p| valid_path(p))
        && match tail {
            [] => !history,
            [opts] => history && *opts == LEAKS_LOG_OPTS,
            _ => false,
        }
}

pub(crate) fn call(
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

/// git の設定を上書きする。リポジトリ内の設定が、外のプログラムを動かさないように。
const GIT_OVERRIDES: &[(&str, &str)] = &[
    ("core.fsmonitor", "false"),
    ("core.hooksPath", "/dev/null"),
    ("core.pager", "cat"),
    ("core.sshCommand", "false"),
    ("core.askPass", "false"),
    ("core.editor", "false"),
    ("log.showSignature", "false"),
    ("gpg.program", "false"),
];

/// 子プロセスの環境。親の環境は渡さず、必要なものだけを渡す。
pub fn child_env(
    program: &str,
    parent: impl Iterator<Item = (String, String)>,
) -> Vec<(String, String)> {
    let parent: Vec<(String, String)> = parent.collect();
    let get = |key: &str| {
        parent
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    let mut env: Vec<(String, String)> = Vec::new();
    let mut keep = |key: &str| {
        if let Some(v) = get(key) {
            env.push((key.to_string(), v));
        }
    };
    keep("PATH");
    keep("HOME");
    keep("XDG_CONFIG_HOME");
    keep("LANG");
    keep("TMPDIR");
    if program == "gh" {
        for key in [
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "NO_PROXY",
            "https_proxy",
            "http_proxy",
            "no_proxy",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
            "GITHUB_TOKEN",
        ] {
            keep(key);
        }
        // 認証と設定の場所。向き先を変える GH_HOST・GH_REPO は渡さない
        for (k, v) in &parent {
            if k.starts_with("GH_") && k != "GH_HOST" && k != "GH_REPO" {
                env.push((k.clone(), v.clone()));
            }
        }
        env.push(("GH_PROMPT_DISABLED".into(), "1".into()));
        env.push(("GH_NO_UPDATE_NOTIFIER".into(), "1".into()));
        env.push(("NO_COLOR".into(), "1".into()));
    } else {
        env.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        env.push(("GIT_NO_REPLACE_OBJECTS".into(), "1".into()));
        env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
        env.push(("GIT_OPTIONAL_LOCKS".into(), "0".into()));
        env.push(("GIT_PAGER".into(), "cat".into()));
        env.push(("PAGER".into(), "cat".into()));
        env.push(("NO_COLOR".into(), "1".into()));
        env.push(("GIT_CONFIG_COUNT".into(), GIT_OVERRIDES.len().to_string()));
        for (n, (key, value)) in GIT_OVERRIDES.iter().enumerate() {
            env.push((format!("GIT_CONFIG_KEY_{n}"), key.to_string()));
            env.push((format!("GIT_CONFIG_VALUE_{n}"), value.to_string()));
        }
    }
    env
}

/// 子プロセスとその子孫を、まとめて止める。
fn kill_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // process_group(0) で作ったので、グループ ID は子の ID
        if let Ok(pid) = i32::try_from(child.id()) {
            // SAFETY: 自分で作ったプロセスグループへの SIGKILL だけ
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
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
            .env_clear()
            .envs(child_env(program, std::env::vars()))
            // 場所の指定が無い時は、読み取り対象のリポジトリの外で動かす
            .current_dir(dir.map_or_else(std::env::temp_dir, Path::to_path_buf));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                RunError::NotFound
            } else {
                RunError::Failed
            }
        })?;
        let Some(mut pipe) = child.stdout.take() else {
            kill_group(&mut child);
            return Err(RunError::Failed);
        };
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
                kill_group(&mut child);
                return Err(RunError::TooLarge);
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(_) => {
                    kill_group(&mut child);
                    return Err(RunError::Failed);
                }
            }
            if Instant::now() >= deadline {
                kill_group(&mut child);
                return Err(RunError::TimedOut);
            }
            thread::sleep(Duration::from_millis(10));
        };
        // 終わった後に残った子孫がいれば止める（出力の管を握り続けないように）
        kill_group(&mut child);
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

/// `origin` の URL から `(owner, repo)` を取る。https・ssh・`git@github.com:o/r`・`.git` 付き。
pub fn parse_remote(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    // スキームを外す
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    // 利用者情報（user:token@）を外す。最初の `/` までが認証の部分
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let rest = match rest[..authority_end].rfind('@') {
        Some(at) => &rest[at + 1..],
        None => rest,
    };
    // `host[:port]/o/r` または scp 形 `host:o/r`
    let (host, path) = rest.split_once(['/', ':'])?;
    if !host.eq_ignore_ascii_case("github.com") {
        return None;
    }
    // ポート番号（ssh://git@github.com:22/o/r）
    let path = match path.split_once('/') {
        Some((port, tail)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => tail,
        _ => path,
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    (valid_owner(owner) && valid_repo(repo)).then(|| (owner.to_string(), repo.to_string()))
}

/// 手元のリポジトリ。
struct Located {
    top: PathBuf,
    /// `origin` から読んだ `(owner, repo)`。読めなければ `None`。
    origin: Option<(String, String)>,
}

pub struct Inspector<'a> {
    pub runner: &'a dyn Runner,
    /// いまのディレクトリ。
    pub cwd: Option<PathBuf>,
}

impl Inspector<'_> {
    fn locate(&self) -> Result<Located, String> {
        let cwd = self
            .cwd
            .as_deref()
            .ok_or_else(|| "いまの場所が分かりません".to_string())?;
        let top = succeed(
            self.runner,
            "git",
            &["rev-parse", "--show-toplevel"],
            Some(cwd),
            GIT_LIMITS,
            "git のリポジトリではない",
        )?;
        let top = String::from_utf8_lossy(&top).trim().to_string();
        if !valid_path(&top) {
            return Err("git の場所を読めません".into());
        }
        let top = PathBuf::from(top);
        let origin = succeed(
            self.runner,
            "git",
            &["config", "--get", "remote.origin.url"],
            Some(&top),
            GIT_LIMITS,
            "origin が無い",
        )
        .ok()
        .and_then(|out| parse_remote(&String::from_utf8_lossy(&out)));
        Ok(Located { top, origin })
    }

    /// 手元の checkout を、対象と一致する時だけ返す。一致しない・確かめられない時は理由。
    fn local_for<'l>(
        located: &'l Result<Located, String>,
        target: &str,
    ) -> Result<&'l Path, String> {
        let located = located.as_ref().map_err(String::clone)?;
        let want = split_target(target)
            .ok_or_else(|| "リポジトリの名前が GitHub の規則に合いません".to_string())?;
        match &located.origin {
            Some((o, r)) if o.eq_ignore_ascii_case(want.0) && r.eq_ignore_ascii_case(want.1) => {
                Ok(&located.top)
            }
            Some(_) => Err("手元のリポジトリが対象と一致しません".into()),
            None => {
                Err("手元のリポジトリの origin を読めず、対象と一致するか確かめられません".into())
            }
        }
    }

    /// 公開と緩めるの項目の事実を集める。外の世界は読むだけ。
    pub fn gather(&self, will: &Will) -> Evidence {
        let mut evidence = Evidence::default();
        let located = self.locate();
        for item in &will.owned {
            let local = Self::local_for(&located, &item.target);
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

    fn snapshot(&self, local: Result<&Path, String>) -> PublishFacts {
        let dir = match local {
            Ok(dir) => dir,
            Err(reason) => {
                return PublishFacts {
                    files: Some(Fetched::Missing(reason.clone())),
                    counts: None,
                    scan: Scan::Skipped(reason),
                }
            }
        };
        PublishFacts {
            files: Some(self.files(dir)),
            counts: None,
            scan: self.scan(dir, false),
        }
    }

    fn flip(&self, target: &str, local: Result<&Path, String>) -> PublishFacts {
        PublishFacts {
            files: None,
            counts: Some(self.counts(target)),
            scan: match local {
                Ok(dir) => self.scan(dir, true),
                Err(reason) => Scan::Skipped(reason),
            },
        }
    }

    fn files(&self, dir: &Path) -> Fetched<FileSummary> {
        match succeed(
            self.runner,
            "git",
            &["ls-tree", "-r", "-z", "--name-only", "--full-tree", "HEAD"],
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
        let graph = succeed(
            self.runner,
            "gh",
            &[
                "api", "graphql", "-f", &owner_arg, "-f", &name_arg, "-f", GRAPHQL,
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
            Ok(v) => (
                pick(
                    v,
                    &[
                        "data",
                        "repository",
                        "defaultBranchRef",
                        "target",
                        "history",
                        "totalCount",
                    ],
                ),
                pick(v, &["data", "repository", "issues", "totalCount"]),
                pick(v, &["data", "repository", "pullRequests", "totalCount"]),
            ),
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

    /// 浅い clone か。取れなければ失敗（浅くないと言い切れない）。
    fn shallow(&self, dir: &Path) -> Result<bool, String> {
        succeed(
            self.runner,
            "git",
            &["rev-parse", "--is-shallow-repository"],
            Some(dir),
            GIT_LIMITS,
            "git のリポジトリではない",
        )
        .map(|out| String::from_utf8_lossy(&out).trim() == "true")
    }

    /// gitleaks（既定の規則）。前提を満たし、正常に終わった時だけ「検査した」とする。
    /// リポジトリ側の設定（`.gitleaks.toml`・`.gitleaksignore`・`gitleaks:allow`）は使わない。
    fn scan(&self, dir: &Path, history: bool) -> Scan {
        // 前提: git のリポジトリで、HEAD があり、履歴の検査なら浅い clone でない
        if succeed(
            self.runner,
            "git",
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
            Some(dir),
            GIT_LIMITS,
            "",
        )
        .is_err()
        {
            return Scan::Skipped("git のリポジトリではない、またはコミットがありません".into());
        }
        if history {
            match self.shallow(dir) {
                Ok(false) => {}
                Ok(true) => {
                    return Scan::Skipped("浅い clone のため、履歴の一部しか検査できません".into())
                }
                Err(reason) => return Scan::Skipped(reason),
            }
        }
        let Some(dir_arg) = dir.to_str() else {
            return Scan::Skipped("手元の場所の名前が UTF-8 ではありません".into());
        };
        // 既定の規則に固定した設定と、空の ignore の置き場（リポジトリ側のものを使わない）
        let Ok(pin) = tempfile::tempdir() else {
            return Scan::Skipped("一時の場所を作れませんでした".into());
        };
        let config = pin.path().join("gitleaks.toml");
        let ignore = pin.path().join("ignore");
        if std::fs::write(&config, "[extend]\nuseDefault = true\n").is_err()
            || std::fs::create_dir(&ignore).is_err()
        {
            return Scan::Skipped("一時の設定を書けませんでした".into());
        }
        let (Some(config_arg), Some(ignore_arg)) = (config.to_str(), ignore.to_str()) else {
            return Scan::Skipped("一時の場所の名前が UTF-8 ではありません".into());
        };
        let mut args = vec!["detect"];
        if !history {
            args.push("--no-git");
        }
        args.extend([
            "--source",
            dir_arg,
            "--config",
            config_arg,
            "--gitleaks-ignore-path",
            ignore_arg,
            "--ignore-gitleaks-allow",
            "--report-format",
            "json",
            "--report-path",
            "-",
            "--redact",
            // 見つけた時の終了コードを 1（失敗と同じ）から分ける
            "--exit-code",
            "2",
            "--no-banner",
            "--log-level",
            "error",
        ]);
        if history {
            args.push(LEAKS_LOG_OPTS);
        }
        match call(self.runner, "gitleaks", &args, Some(dir), LEAKS_LIMITS) {
            Ok(Exit {
                code: Some(0),
                stdout,
            }) => {
                // 0 は「見つからなかった」。出力があれば（空の配列のはず）読んで確かめる
                if stdout.iter().all(u8::is_ascii_whitespace) {
                    Scan::Done(Vec::new())
                } else {
                    match parse_findings(&stdout, (!history).then_some(dir)) {
                        Some(findings) if findings.is_empty() => Scan::Done(findings),
                        _ => Scan::Skipped("gitleaks の結果を読めませんでした".into()),
                    }
                }
            }
            Ok(Exit {
                code: Some(2),
                stdout,
            }) => match parse_findings(&stdout, (!history).then_some(dir)) {
                Some(findings) if !findings.is_empty() => Scan::Done(findings),
                _ => Scan::Skipped("gitleaks の結果を読めませんでした".into()),
            },
            Ok(_) => Scan::Skipped("gitleaks が失敗しました".into()),
            Err(e) => Scan::Skipped(explain("gitleaks", &e)),
        }
    }

    fn relax(&self, target: &str, local: Result<&Path, String>) -> RelaxFacts {
        match local {
            Ok(dir) => RelaxFacts {
                authors: self.authors(dir, target),
            },
            Err(reason) => RelaxFacts {
                authors: Fetched::Missing(reason),
            },
        }
    }

    /// 本人以外の作者の数。commit の作者のメールと `Co-authored-by` で近似する（厳密ではない）。
    fn authors(&self, dir: &Path, target: &str) -> Fetched<AuthorCount> {
        // 浅い clone は、履歴が足りない。数えると少なく出て、安心させてしまう
        match self.shallow(dir) {
            Ok(false) => {}
            Ok(true) => {
                return Fetched::Missing(
                    "浅い clone のため履歴が足りません（fetch-depth: 0 で取得してください）".into(),
                )
            }
            Err(reason) => return Fetched::Missing(reason),
        }
        let log = match succeed(
            self.runner,
            "git",
            &[
                "log",
                "--no-show-signature",
                "--no-textconv",
                "--no-ext-diff",
                LOG_FORMAT,
            ],
            Some(dir),
            GIT_LIMITS,
            "コミットが無い、または git のリポジトリではない",
        ) {
            Ok(out) => out,
            Err(reason) => return Fetched::Missing(reason),
        };
        // 本人は、持ち主の noreply メールと、利用者の全体の git 設定のメールだけ。
        // リポジトリ内の設定は、誰でも書けるので使わない
        let mut mine: Vec<String> = Vec::new();
        if let Some((owner, _)) = split_target(target) {
            let owner = owner.to_ascii_lowercase();
            mine.push(format!("{owner}@users.noreply.github.com"));
            mine.push(format!("+{owner}@users.noreply.github.com"));
        }
        if let Ok(out) = succeed(
            self.runner,
            "git",
            &["config", "--global", "--get", "user.email"],
            None,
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

/// `git log` の出力（`\x01<作者のメール>` の後に `Co-authored-by` の値）から、
/// 本人以外のメールの種類を数える。
/// `mine` の要素は、完全一致、または `+` で始まるものは末尾一致で本人とする。
pub fn count_others(log: &str, mine: &[String]) -> AuthorCount {
    let mut others = std::collections::BTreeSet::new();
    let mut without_email = 0;
    let is_mine = |email: &str| {
        mine.iter().any(|m| {
            if m.starts_with('+') {
                email.ends_with(m.as_str())
            } else {
                email == m
            }
        })
    };
    for record in log.split('\u{1}').skip(1) {
        let mut lines = record.lines();
        let author = lines.next().unwrap_or("").trim().to_ascii_lowercase();
        if author.is_empty() {
            without_email += 1;
        } else if !is_mine(&author) {
            others.insert(author);
        }
        // 共著者（`Name <email>`）。メールの無いものは数えられない
        for line in lines {
            let email = line
                .rsplit_once('<')
                .and_then(|(_, rest)| rest.split_once('>'))
                .map(|(e, _)| e.trim().to_ascii_lowercase())
                .filter(|e| !e.is_empty());
            if let Some(email) = email {
                if !is_mine(&email) {
                    others.insert(email);
                }
            }
        }
    }
    AuthorCount {
        others: others.len(),
        without_email,
    }
}

/// gitleaks の JSON の報告から、場所と規則だけを取る（値は読まない）。
pub fn parse_findings(out: &[u8], root: Option<&Path>) -> Option<Vec<Finding>> {
    let value: serde_json::Value = serde_json::from_slice(out).ok()?;
    let list = value.as_array()?;
    let mut findings = Vec::new();
    for entry in list {
        let text = |key: &str| entry[key].as_str().unwrap_or("").to_string();
        findings.push(Finding {
            rule: text("RuleID"),
            // 作業ツリーの検査は絶対パスで返るので、リポジトリからの相対にする
            file: {
                let file = text("File");
                match root.and_then(|r| Path::new(&file).strip_prefix(r).ok()) {
                    Some(rel) => rel.to_string_lossy().into_owned(),
                    None => file,
                }
            },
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
    type Responder = Box<dyn Fn(&str, &[String]) -> Option<Reply>>;

    /// 呼び出しを記録し、決めた答えを返す偽物。決めていない呼び出しには、ふつうの答えを返す。
    struct Fake {
        calls: RefCell<Vec<(String, Vec<String>)>>,
        reply: Responder,
    }

    impl Fake {
        fn new(reply: impl Fn(&str, &[String]) -> Option<Reply> + 'static) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                reply: Box::new(reply),
            }
        }

        fn calls(&self) -> Vec<(String, Vec<String>)> {
            self.calls.borrow().clone()
        }
    }

    /// ふつうの git の答え。
    fn base(program: &str, args: &[String]) -> Option<Reply> {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        match (program, a.as_slice()) {
            ("git", ["rev-parse", "--show-toplevel"]) => Some(out(0, "/work\n")),
            ("git", ["config", "--get", "remote.origin.url"]) => {
                Some(out(0, "https://github.com/example/notes.git\n"))
            }
            ("git", ["rev-parse", "--verify", ..]) => Some(out(0, "abc\n")),
            ("git", ["rev-parse", "--is-shallow-repository"]) => Some(out(0, "false\n")),
            ("git", ["config", "--global", ..]) => Some(out(1, "")),
            _ => None,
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
                .or_else(|| base(program, args))
                .unwrap_or_else(|| out(1, ""))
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
            cwd: Some(PathBuf::from("/work/sub")),
        }
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| i.to_string()).collect()
    }

    // ---- 許可の一覧（完全一致） ----

    #[test]
    fn the_exact_shapes_we_use_are_allowed() {
        assert!(read_only(
            "git",
            &s(&["ls-tree", "-r", "-z", "--name-only", "--full-tree", "HEAD"])
        ));
        assert!(read_only(
            "git",
            &s(&[
                "log",
                "--no-show-signature",
                "--no-textconv",
                "--no-ext-diff",
                LOG_FORMAT
            ])
        ));
        assert!(read_only(
            "git",
            &s(&["config", "--global", "--get", "user.email"])
        ));
        assert!(read_only(
            "gh",
            &s(&["api", "repos/o/r/actions/runs?per_page=1"])
        ));
        assert!(read_only(
            "gh",
            &s(&["api", "graphql", "-f", "owner=o", "-f", "name=r", "-f", GRAPHQL])
        ));
        let snapshot = [
            "detect",
            "--no-git",
            "--source",
            "/w",
            "--config",
            "/t/c.toml",
            "--gitleaks-ignore-path",
            "/t/i",
            "--ignore-gitleaks-allow",
            "--report-format",
            "json",
            "--report-path",
            "-",
            "--redact",
            "--exit-code",
            "2",
            "--no-banner",
            "--log-level",
            "error",
        ];
        assert!(read_only("gitleaks", &s(&snapshot)));
        let mut history: Vec<&str> = snapshot.to_vec();
        history.remove(1);
        history.push(LEAKS_LOG_OPTS);
        assert!(read_only("gitleaks", &s(&history)));
    }

    #[test]
    fn equivalent_spellings_and_extra_flags_are_refused() {
        let leaks = |extra: &[&str]| {
            let mut v = s(&[
                "detect",
                "--no-git",
                "--source",
                "/w",
                "--config",
                "/t/c.toml",
                "--gitleaks-ignore-path",
                "/t/i",
                "--ignore-gitleaks-allow",
                "--report-format",
                "json",
                "--report-path",
                "-",
                "--redact",
                "--exit-code",
                "2",
                "--no-banner",
                "--log-level",
                "error",
            ]);
            v.extend(s(extra));
            v
        };
        for (program, args) in [
            // gh: POST になる書き方、向き先を変える書き方
            (
                "gh",
                s(&["api", "repos/o/r/actions/runs?per_page=1", "--input=x"]),
            ),
            (
                "gh",
                s(&[
                    "api",
                    "repos/o/r/actions/runs?per_page=1",
                    "--raw-field=a=b",
                ]),
            ),
            (
                "gh",
                s(&["api", "repos/o/r/actions/runs?per_page=1", "-fa=b"]),
            ),
            (
                "gh",
                s(&["api", "repos/o/r/actions/runs?per_page=1", "--field=a=b"]),
            ),
            (
                "gh",
                s(&["api", "repos/o/r/actions/runs?per_page=1", "-Fa=b"]),
            ),
            (
                "gh",
                s(&["api", "repos/o/r/actions/runs?per_page=1", "-XPATCH"]),
            ),
            (
                "gh",
                s(&["api", "repos/o/r/actions/runs?per_page=1", "--method=PATCH"]),
            ),
            (
                "gh",
                s(&[
                    "api",
                    "repos/o/r/actions/runs?per_page=1",
                    "--hostname",
                    "evil.example",
                ]),
            ),
            (
                "gh",
                s(&[
                    "api",
                    "--hostname",
                    "evil.example",
                    "repos/o/r/actions/runs?per_page=1",
                ]),
            ),
            ("gh", s(&["api", "repos/o/r", "-f", "visibility=public"])),
            ("gh", s(&["api", "repos/o/r"])),
            ("gh", s(&["api", "repos/o/r/actions/runs?per_page=100"])),
            ("gh", s(&["api", "repos/o/r/../x/actions/runs?per_page=1"])),
            ("gh", s(&["api", "repos/-o/r/actions/runs?per_page=1"])),
            ("gh", s(&["api", "user"])),
            // GraphQL: 問い合わせの二重指定・書き換え
            (
                "gh",
                s(&[
                    "api",
                    "graphql",
                    "-f",
                    "owner=o",
                    "-f",
                    "name=r",
                    "-f",
                    GRAPHQL,
                    "-f",
                    "query=mutation{x}",
                ]),
            ),
            (
                "gh",
                s(&[
                    "api",
                    "graphql",
                    "-f",
                    "query=mutation{x}",
                    "-f",
                    "owner=o",
                    "-f",
                    "name=r",
                    "-f",
                    GRAPHQL,
                ]),
            ),
            (
                "gh",
                s(&[
                    "api",
                    "graphql",
                    "-f",
                    "owner=o",
                    "-f",
                    "name=r",
                    "-f",
                    "query=query{x}",
                ]),
            ),
            (
                "gh",
                s(&[
                    "api",
                    "graphql",
                    "-f",
                    "owner=o;x",
                    "-f",
                    "name=r",
                    "-f",
                    GRAPHQL,
                ]),
            ),
            ("gh", s(&["issue", "create"])),
            ("gh", s(&["repo", "edit", "--visibility", "public"])),
            // git
            ("git", s(&["push", "origin"])),
            ("git", s(&["commit", "-m", "x"])),
            ("git", s(&["config", "user.email", "x"])),
            ("git", s(&["config", "--get", "--file", "/x", "user.email"])),
            (
                "git",
                s(&["config", "--get", "remote.origin.url", "--file", "/x"]),
            ),
            ("git", s(&["config", "--get", "user.email"])),
            ("git", s(&["log", "--output=/tmp/x", "--format=%ae"])),
            ("git", s(&["log", "--format=%aE"])),
            (
                "git",
                s(&[
                    "log",
                    "--no-show-signature",
                    "--no-textconv",
                    "--no-ext-diff",
                    LOG_FORMAT,
                    "--output=/tmp/x",
                ]),
            ),
            (
                "git",
                s(&[
                    "log",
                    "--no-show-signature",
                    "--no-textconv",
                    "--no-ext-diff",
                    "--format=%ae",
                ]),
            ),
            ("git", s(&["ls-tree", "-r", "HEAD"])),
            (
                "git",
                s(&[
                    "ls-tree",
                    "-r",
                    "-z",
                    "--name-only",
                    "--full-tree",
                    "HEAD",
                    "--abbrev",
                ]),
            ),
            ("git", s(&["rev-parse", "--git-dir"])),
            ("git", s(&["reset", "--hard"])),
            ("git", s(&["-c", "core.pager=x", "log"])),
            // その他
            ("rm", s(&["-rf", "/"])),
            ("sh", s(&["-c", "true"])),
        ] {
            assert!(!read_only(program, &args), "{program} {args:?}");
        }
        // gitleaks: 別の報告先、短縮形、二重指定、未知のフラグ、順序の違い
        for extra in [
            &["--report-path=/tmp/x"][..],
            &["-r", "/tmp/x"],
            &["--report-path", "/tmp/x"],
            &["--config", "/etc/x"],
            &["--baseline-path", "/x"],
            &["--ignore-gitleaks-allow=false"],
            &["--verbose"],
            &["--log-opts=-p"],
        ] {
            assert!(!read_only("gitleaks", &leaks(extra)), "{extra:?}");
        }
        assert!(read_only("gitleaks", &leaks(&[])));
        for bad in [
            s(&["protect"]),
            s(&["detect"]),
            s(&[
                "detect",
                "--source",
                "relative",
                "--config",
                "/c",
                "--gitleaks-ignore-path",
                "/i",
            ]),
            // 履歴の検査で log-opts が無い（textconv を動かせる）形
            {
                let mut v = leaks(&[]);
                v.remove(1);
                v
            },
            // 作業ツリーの検査なのに log-opts がある
            leaks(&[LEAKS_LOG_OPTS]),
        ] {
            assert!(!read_only("gitleaks", &bad), "{bad:?}");
        }
        let mut other_report = leaks(&[]);
        let at = other_report
            .iter()
            .position(|a| a == "--report-path")
            .unwrap();
        other_report[at + 1] = "/tmp/x".into();
        assert!(!read_only("gitleaks", &other_report));
        let mut relative = leaks(&[]);
        relative[3] = "relative".into();
        assert!(!read_only("gitleaks", &relative));
    }

    #[test]
    fn the_history_commands_are_allowed_only_in_their_exact_shape() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let log = |extra: &[&str]| -> Vec<String> {
            let mut v = s(&[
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
            ]);
            v.extend(s(extra));
            v
        };
        assert!(read_only("git", &log(&[])));
        for ok in [format!("{sha}:WILL"), format!("{sha256}:WILL")] {
            assert!(read_only("git", &s(&["cat-file", "blob", &ok])), "{ok}");
        }
        // 引数の追加・差し替え・並べ替えは、どれも呼ばない
        assert!(!read_only("git", &log(&["--textconv"])));
        assert!(!read_only("git", &log(&["-p"])));
        let mut changed = log(&[]);
        changed[5] = "--max-count=202".into();
        assert!(!read_only("git", &changed));
        let mut changed = log(&[]);
        changed[5] = "--max-count=201 ".into();
        assert!(!read_only("git", &changed));
        for (i, other) in [
            (1, "--all"),
            (2, "--show-signature"),
            (3, "--textconv"),
            (4, "--ext-diff"),
            (7, "origin/main"),
            (7, "--all"),
            (9, "other"),
            (9, ".gitattributes"),
            (8, "-x"),
        ] {
            let mut v = log(&[]);
            v[i] = other.into();
            assert!(!read_only("git", &v), "{i} {other}");
        }
        let mut changed = log(&[]);
        changed[6] = "--format=%H %an".into();
        assert!(!read_only("git", &changed));
        let mut missing = log(&[]);
        missing.remove(1);
        assert!(!read_only("git", &missing), "--first-parent が無い");
        // cat-file は blob だけ。commit ID の形（小文字の16進40・64桁）と、固定の WILL だけ
        for bad in [
            format!("{sha}:OTHER"),
            format!("{sha}:WILL "),
            format!("{sha}:./WILL"),
            format!("{sha}:WILL:x"),
            "HEAD:WILL".to_string(),
            "main:WILL".to_string(),
            format!("{}:WILL", sha.to_uppercase()),
            format!("{}:WILL", &sha[..39]),
            format!("{sha}a:WILL"),
            format!("-{}:WILL", &sha[1..]),
            "--batch:WILL".to_string(),
            ":WILL".to_string(),
        ] {
            assert!(!read_only("git", &s(&["cat-file", "blob", &bad])), "{bad}");
        }
        for args in [
            vec!["cat-file", "-p", "x:WILL"],
            vec!["cat-file", "--textconv", "x:WILL"],
            vec!["cat-file", "--filters", "x:WILL"],
            vec!["cat-file", "blob", "--textconv", "x:WILL"],
            vec!["cat-file", "commit", "x:WILL"],
            vec!["cat-file", "blob"],
            vec!["show", "x:WILL"],
            vec!["--git-dir=/x", "cat-file", "blob", "x:WILL"],
            vec!["-c", "core.pager=x", "log"],
        ] {
            assert!(!read_only("git", &s(&args)), "{args:?}");
        }
        // 他のプログラムには効かない
        assert!(!read_only("gh", &log(&[])));
        assert!(!read_only(
            "gitleaks",
            &s(&["cat-file", "blob", &format!("{sha}:WILL")])
        ));
        assert!(valid_commit(sha) && valid_commit(sha256));
        assert!(
            !valid_commit("")
                && !valid_commit(&format!("{sha}a"))
                && !valid_commit(&"g".repeat(40))
        );
    }

    #[test]
    fn a_refused_call_never_reaches_the_runner() {
        let fake = Fake::new(|_, _| Some(out(0, "")));
        let got = call(&fake, "git", &["push"], None, GIT_LIMITS);
        assert_eq!(got.unwrap_err(), RunError::Refused);
        assert!(fake.calls().is_empty());
    }

    // ---- 子プロセスの環境 ----

    fn env_of(program: &str, parent: &[(&str, &str)]) -> Vec<(String, String)> {
        child_env(
            program,
            parent.iter().map(|(k, v)| (k.to_string(), v.to_string())),
        )
    }

    fn has(env: &[(String, String)], key: &str) -> bool {
        env.iter().any(|(k, _)| k == key)
    }

    #[test]
    fn the_child_environment_is_cleared_and_pinned() {
        let parent = [
            ("PATH", "/usr/bin"),
            ("HOME", "/home/u"),
            ("GIT_DIR", "/evil"),
            ("GIT_EXTERNAL_DIFF", "/evil"),
            ("GIT_CONFIG_GLOBAL", "/evil"),
            ("GIT_CONFIG_SYSTEM", "/evil"),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", "/evil"),
            ("GITLEAKS_CONFIG", "/evil"),
            ("GITLEAKS_CONFIG_TOML", "x"),
            ("LD_PRELOAD", "/evil.so"),
            ("GH_HOST", "evil.example"),
            ("GH_TOKEN", "t"),
            ("SECRET_OTHER", "x"),
        ];
        for program in ["git", "gitleaks"] {
            let env = env_of(program, &parent);
            for key in [
                "GIT_DIR",
                "GIT_EXTERNAL_DIFF",
                "GIT_CONFIG_GLOBAL",
                "GIT_CONFIG_SYSTEM",
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                "GITLEAKS_CONFIG",
                "GITLEAKS_CONFIG_TOML",
                "LD_PRELOAD",
                "GH_HOST",
                "GH_TOKEN",
                "SECRET_OTHER",
            ] {
                assert!(!has(&env, key), "{program}: {key}");
            }
            assert!(has(&env, "PATH") && has(&env, "HOME"));
            for (key, value) in [
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_NO_REPLACE_OBJECTS", "1"),
                ("GIT_TERMINAL_PROMPT", "0"),
            ] {
                assert!(env.contains(&(key.to_string(), value.to_string())), "{key}");
            }
            // 上書きの個数と中身がそろっている
            let count: usize = env
                .iter()
                .find(|(k, _)| k == "GIT_CONFIG_COUNT")
                .unwrap()
                .1
                .parse()
                .unwrap();
            assert_eq!(count, GIT_OVERRIDES.len());
            for n in 0..count {
                assert!(has(&env, &format!("GIT_CONFIG_KEY_{n}")));
                assert!(has(&env, &format!("GIT_CONFIG_VALUE_{n}")));
            }
            let keys: Vec<&str> = GIT_OVERRIDES.iter().map(|(k, _)| *k).collect();
            for must in [
                "core.fsmonitor",
                "core.hooksPath",
                "core.pager",
                "core.sshCommand",
                "log.showSignature",
                "gpg.program",
            ] {
                assert!(keys.contains(&must), "{must}");
            }
        }
        let env = env_of("gh", &parent);
        assert!(has(&env, "GH_TOKEN"));
        assert!(!has(&env, "GH_HOST") && !has(&env, "GIT_DIR") && !has(&env, "LD_PRELOAD"));
        assert!(!has(&env, "SECRET_OTHER"));
    }

    // ---- 名前と origin ----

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
    fn origin_urls_are_normalized() {
        let want = Some(("Example".to_string(), "Notes".to_string()));
        for url in [
            "https://github.com/Example/Notes",
            "https://github.com/Example/Notes.git",
            "https://github.com/Example/Notes.git\n",
            "https://github.com/Example/Notes/",
            "http://github.com/Example/Notes.git",
            "https://user:token@github.com/Example/Notes.git",
            "https://x-access-token:abc@github.com/Example/Notes",
            "git@github.com:Example/Notes.git",
            "git@github.com:Example/Notes",
            "ssh://git@github.com/Example/Notes.git",
            "ssh://git@github.com:22/Example/Notes.git",
            "git://github.com/Example/Notes.git",
            "https://GitHub.com/Example/Notes",
        ] {
            assert_eq!(parse_remote(url), want, "{url:?}");
        }
        for url in [
            "",
            "/home/u/notes",
            "../notes",
            "https://gitlab.com/Example/Notes.git",
            "https://github.com.evil.example/Example/Notes",
            "https://evil.example/github.com/Example/Notes",
            "git@gitlab.com:Example/Notes.git",
            "https://github.com/Example",
            "https://github.com/Example/No tes",
            "https://github.com/Example/Notes/extra",
            "file:///github.com/Example/Notes",
        ] {
            assert_eq!(parse_remote(url), None, "{url:?}");
        }
    }

    #[test]
    fn a_bad_name_calls_nothing_and_is_reported_missing() {
        let fake = Fake::new(|_, _| Some(out(0, "")));
        let counts = inspector(&fake).counts("github.com/example/no;tes");
        assert!(fake.calls().is_empty());
        for v in [&counts.commits, &counts.issues, &counts.pulls, &counts.runs] {
            assert!(
                matches!(v, Fetched::Missing(m) if m.contains("規則")),
                "{v:?}"
            );
        }
    }

    // ---- 手元のリポジトリが対象と一致するか ----

    fn will_with(actions: Vec<(&str, &str, Action)>) -> Will {
        use will_core::will::Owned;
        Will {
            seq: 1,
            author: String::new(),
            warn_after: chrono::TimeDelta::days(30),
            grace: chrono::TimeDelta::days(30),
            change_cooldown: chrono::TimeDelta::days(14),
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

    fn relax() -> Action {
        Action::Relax(will_core::will::Relax {
            license: "MIT".into(),
            fork_welcome_notice: false,
            not_later_than: None,
        })
    }

    fn snapshot() -> Action {
        Action::Publish(Publish::Snapshot {
            to: "github.com/example/out".into(),
        })
    }

    #[test]
    fn a_checkout_of_another_repository_is_never_read_for_the_target() {
        // 手元の origin は example/notes。対象は other/repo
        let fake = Fake::new(|p, a| {
            (p == "gh").then(|| {
                if a[1] == "graphql" {
                    out(0, GRAPH)
                } else {
                    out(0, r#"{"total_count":940}"#)
                }
            })
        });
        let will = will_with(vec![
            ("pub", "github.com/other/repo", snapshot()),
            (
                "flip",
                "github.com/other/repo",
                Action::Publish(Publish::Flip),
            ),
            ("rel", "github.com/other/repo", relax()),
        ]);
        let ev = inspector(&fake).gather(&will);
        let reason = "手元のリポジトリが対象と一致しません";
        let Some(Facts::Publish(p)) = ev.get("pub") else {
            panic!()
        };
        assert_eq!(p.files, Some(Fetched::Missing(reason.into())));
        assert_eq!(p.scan, Scan::Skipped(reason.into()));
        let Some(Facts::Publish(f)) = ev.get("flip") else {
            panic!()
        };
        assert_eq!(f.counts.as_ref().unwrap().commits, Fetched::Got(1200));
        assert_eq!(f.scan, Scan::Skipped(reason.into()));
        let Some(Facts::Relax(r)) = ev.get("rel") else {
            panic!()
        };
        assert_eq!(r.authors, Fetched::Missing(reason.into()));
        // 手元の履歴・中身・作者には触れていない
        for (program, args) in fake.calls() {
            assert!(
                program == "gh" || args[0] == "rev-parse" || args[0] == "config",
                "{program} {args:?}"
            );
            assert!(args.iter().all(|a| a != "ls-tree" && a != "log"));
        }
    }

    #[test]
    fn a_matching_origin_in_any_spelling_reads_the_toplevel() {
        for url in [
            "git@github.com:Example/NOTES.git",
            "https://tok@github.com/example/notes",
            "ssh://git@github.com/EXAMPLE/notes.git",
        ] {
            let fake = Fake::new(move |p, a| {
                (p == "git" && a[0] == "config" && a[1] == "--get").then(|| out(0, url))
            });
            let will = will_with(vec![("pub", "github.com/example/notes", snapshot())]);
            let ev = inspector(&fake).gather(&will);
            let Some(Facts::Publish(p)) = ev.get("pub") else {
                panic!()
            };
            assert!(
                matches!(p.files, Some(Fetched::Got(_)))
                    || matches!(&p.files, Some(Fetched::Missing(m)) if !m.contains("一致")),
                "{url}: {p:?}"
            );
            // 実行した場所は toplevel（サブディレクトリでなく）
        }
    }

    #[test]
    fn an_unreadable_origin_or_a_non_repository_is_not_assumed_to_match() {
        let fake = Fake::new(|p, a| {
            (p == "git" && a[0] == "config" && a[1] == "--get").then(|| out(1, ""))
        });
        let will = will_with(vec![("rel", "github.com/example/notes", relax())]);
        let ev = inspector(&fake).gather(&will);
        let Some(Facts::Relax(r)) = ev.get("rel") else {
            panic!()
        };
        assert!(
            matches!(&r.authors, Fetched::Missing(m) if m.contains("確かめられません")),
            "{r:?}"
        );
        let fake = Fake::new(|p, a| {
            (p == "git" && a[0] == "rev-parse" && a[1] == "--show-toplevel").then(|| out(128, ""))
        });
        let ev = inspector(&fake).gather(&will);
        let Some(Facts::Relax(r)) = ev.get("rel") else {
            panic!()
        };
        assert!(matches!(r.authors, Fetched::Missing(_)));
        assert!(fake.calls().iter().all(|(_, a)| a[0] != "log"));
    }

    #[test]
    fn gather_covers_publish_and_relax_only() {
        let fake = Fake::new(|_, _| Some(Err(RunError::NotFound)));
        let will = will_with(vec![
            ("keep", "github.com/example/notes", Action::Preserve),
            ("pub", "github.com/example/notes", snapshot()),
            (
                "flip",
                "github.com/example/notes",
                Action::Publish(Publish::Flip),
            ),
            ("rel", "github.com/example/notes", relax()),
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
    fn every_call_made_by_a_full_gather_is_on_the_allow_list() {
        let fake = Fake::new(|p, a| match (p, a[0].as_str()) {
            ("gh", _) => Some(if a[1] == "graphql" {
                out(0, GRAPH)
            } else {
                out(0, r#"{"total_count":9}"#)
            }),
            ("gitleaks", _) => Some(out(0, "")),
            ("git", "log") => Some(out(0, "\u{1}a@x.test\n")),
            ("git", "ls-tree") => Some(out(0, "a\0")),
            _ => None,
        });
        let will = will_with(vec![
            ("pub", "github.com/example/notes", snapshot()),
            (
                "flip",
                "github.com/example/notes",
                Action::Publish(Publish::Flip),
            ),
            ("rel", "github.com/example/notes", relax()),
        ]);
        let ev = inspector(&fake).gather(&will);
        let programs: Vec<String> = fake.calls().into_iter().map(|(p, _)| p).collect();
        for want in ["git", "gh", "gitleaks"] {
            assert!(programs.iter().any(|p| p == want), "{want}");
        }
        // 許可の一覧で拒まれていれば、結果にその旨が出る
        let text = format!("{:?}", ev.get("pub"))
            + &format!("{:?}", ev.get("flip"))
            + &format!("{:?}", ev.get("rel"));
        assert!(!text.contains("読み取り専用の一覧にありません"), "{text}");
        let Some(Facts::Publish(p)) = ev.get("pub") else {
            panic!()
        };
        assert_eq!(p.scan, Scan::Done(vec![]));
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

        fn running(needle: &str) -> bool {
            let out = Command::new("ps")
                .args(["-eo", "args"])
                .output()
                .unwrap()
                .stdout;
            String::from_utf8_lossy(&out)
                .lines()
                .any(|l| l.contains(needle) && !l.contains("ps -eo"))
        }

        fn script(dir: &Path, body: &str) -> String {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join("fakecmd");
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path.to_str().unwrap().to_string()
        }

        #[test]
        fn grandchildren_do_not_outlive_a_timeout() {
            let dir = tempfile::tempdir().unwrap();
            let fake = script(dir.path(), "sleep 41731 & wait");
            let got = SystemRunner.run(&fake, &[], None, limits(300, 100));
            assert_eq!(got.unwrap_err(), RunError::TimedOut);
            thread::sleep(Duration::from_millis(300));
            assert!(!running("sleep 41731"), "孫プロセスが残った");
        }

        #[test]
        fn grandchildren_do_not_outlive_a_huge_output() {
            let dir = tempfile::tempdir().unwrap();
            let fake = script(dir.path(), "sleep 41732 & yes");
            let got = SystemRunner.run(&fake, &[], None, limits(10_000, 4096));
            assert_eq!(got.unwrap_err(), RunError::TooLarge);
            thread::sleep(Duration::from_millis(300));
            assert!(!running("sleep 41732"), "孫プロセスが残った");
        }

        #[test]
        fn a_background_grandchild_after_a_normal_exit_is_stopped() {
            let dir = tempfile::tempdir().unwrap();
            let fake = script(dir.path(), "sleep 41733 &\necho done");
            let got = SystemRunner
                .run(&fake, &[], None, limits(5_000, 100))
                .unwrap();
            assert_eq!(got.stdout, b"done\n");
            thread::sleep(Duration::from_millis(300));
            assert!(!running("sleep 41733"), "孫プロセスが残った");
        }

        #[test]
        fn the_child_sees_only_the_pinned_environment() {
            std::env::set_var("WILL_TEST_LEAK", "x");
            std::env::set_var("GIT_EXTERNAL_DIFF", "/evil");
            let got = SystemRunner
                .run("env", &[], None, limits(2000, 1 << 16))
                .unwrap();
            let text = String::from_utf8_lossy(&got.stdout).to_string();
            assert!(!text.contains("WILL_TEST_LEAK"), "{text}");
            assert!(!text.contains("GIT_EXTERNAL_DIFF"), "{text}");
            assert!(text.contains("GIT_CONFIG_NOSYSTEM=1"));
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
        let fake = Fake::new(move |p, a| (a[0] == "ls-tree" && p == "git").then(|| out(0, &text)));
        let Fetched::Got(f) = inspector(&fake).files(Path::new("/w")) else {
            panic!("取れるはず")
        };
        assert_eq!(f.total, 25);
        assert_eq!(f.top.len(), 10);
        assert_eq!(f.top[0], "f00.rs");
        // サブディレクトリでも全体を数える（--full-tree）
        assert!(fake
            .calls()
            .iter()
            .any(|(_, a)| a.contains(&"--full-tree".to_string())));
    }

    #[test]
    fn files_with_odd_names_and_an_empty_tree() {
        let fake = Fake::new(|_, _| Some(out(0, "a\nb.txt\0日本語.md\0")));
        let Fetched::Got(f) = inspector(&fake).files(Path::new("/w")) else {
            panic!()
        };
        assert_eq!(f.top, vec!["a\nb.txt", "日本語.md"]);
        let fake = Fake::new(|_, _| Some(out(0, "")));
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
            let fake = Fake::new(move |_, _| Some(reply.clone()));
            let got = inspector(&fake).files(Path::new("/w"));
            assert!(
                matches!(&got, Fetched::Missing(m) if m.contains(word)),
                "{got:?}"
            );
        }
    }

    // ---- gh の数 ----

    const GRAPH: &str = r#"{"data":{"repository":{"defaultBranchRef":{"target":{"history":{"totalCount":1200}}},"issues":{"totalCount":38},"pullRequests":{"totalCount":12}}}}"#;

    fn gh_ok(program: &str, args: &[String]) -> Option<Reply> {
        (program == "gh").then(|| {
            if args[1] == "graphql" {
                out(0, GRAPH)
            } else {
                out(0, r#"{"total_count":940,"workflow_runs":[]}"#)
            }
        })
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
        assert!(calls[0].1.contains(&"owner=example".to_string()));
        assert!(calls[0].1.contains(&"name=notes".to_string()));
        assert_eq!(calls[1].1[1], "repos/example/notes/actions/runs?per_page=1");
        assert!(calls.iter().all(|(p, a)| read_only(p, a)));
    }

    #[test]
    fn counts_without_gh_or_without_login_are_missing() {
        for reply in [Err(RunError::NotFound), out(4, ""), Err(RunError::TimedOut)] {
            let fake = Fake::new(move |_, _| Some(reply.clone()));
            let c = inspector(&fake).counts("github.com/example/notes");
            for v in [&c.commits, &c.issues, &c.pulls, &c.runs] {
                assert!(matches!(v, Fetched::Missing(_)), "{v:?}");
            }
        }
    }

    #[test]
    fn a_huge_gh_answer_is_missing() {
        let fake = Fake::new(|_, _| Some(Err(RunError::TooLarge)));
        let c = inspector(&fake).counts("github.com/example/notes");
        assert!(matches!(&c.commits, Fetched::Missing(m) if m.contains("大きすぎ")));
    }

    #[test]
    fn partly_failing_gh_answers_are_kept_partly() {
        let fake = Fake::new(|_, args| {
            Some(if args[1] == "graphql" {
                out(0, GRAPH)
            } else {
                out(1, "")
            })
        });
        let c = inspector(&fake).counts("github.com/example/notes");
        assert_eq!(c.commits, Fetched::Got(1200));
        assert!(matches!(c.runs, Fetched::Missing(_)));
        let fake = Fake::new(|_, args| {
            Some(if args[1] == "graphql" {
                out(0, r#"{"data":{"repository":null}}"#)
            } else {
                out(0, "not json")
            })
        });
        let c = inspector(&fake).counts("github.com/example/notes");
        assert!(matches!(c.commits, Fetched::Missing(_)));
        assert!(matches!(c.runs, Fetched::Missing(_)));
    }

    // ---- gitleaks ----

    const LEAKS: &str = r#"[{"RuleID":"generic-api-key","File":"config/dev.env","StartLine":3,"Secret":"REDACTED","Commit":"0123456789abcdef"},{"RuleID":"private-key","File":"notes/setup.md","StartLine":41,"Commit":""}]"#;

    fn leaks_reply(code: i32, body: &'static str) -> Fake {
        Fake::new(move |p, _| (p == "gitleaks").then(|| out(code, body)))
    }

    #[test]
    fn gitleaks_exit_two_means_findings_and_only_places_are_kept() {
        let fake = leaks_reply(2, LEAKS);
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
            let fake = leaks_reply(0, body);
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
            out(2, "not json"),
            out(2, "[]"),
            out(0, LEAKS),
            out(0, "garbage"),
        ] {
            let fake = Fake::new(move |p, _| (p == "gitleaks").then(|| reply.clone()));
            let got = inspector(&fake).scan(Path::new("/w"), false);
            assert!(matches!(got, Scan::Skipped(_)), "{got:?}");
        }
    }

    #[test]
    fn without_a_git_repository_or_head_gitleaks_is_not_even_called() {
        for reply in [out(128, ""), out(1, ""), Err(RunError::NotFound)] {
            let fake = Fake::new(move |p, a| {
                (p == "git" && a[0] == "rev-parse" && a[1] == "--verify").then(|| reply.clone())
            });
            for history in [false, true] {
                let got = inspector(&fake).scan(Path::new("/w"), history);
                assert!(
                    matches!(&got, Scan::Skipped(m) if m.contains("リポジトリではない")),
                    "{got:?}"
                );
            }
            assert!(fake.calls().iter().all(|(p, _)| p != "gitleaks"));
        }
    }

    #[test]
    fn a_shallow_clone_is_not_scanned_for_history_but_the_tree_is() {
        let fake = Fake::new(|p, a| match (p, a[0].as_str()) {
            ("git", "rev-parse") if a[1] == "--is-shallow-repository" => Some(out(0, "true\n")),
            ("gitleaks", _) => Some(out(0, "")),
            _ => None,
        });
        let got = inspector(&fake).scan(Path::new("/w"), true);
        assert!(
            matches!(&got, Scan::Skipped(m) if m.contains("浅い clone")),
            "{got:?}"
        );
        assert!(fake.calls().iter().all(|(p, _)| p != "gitleaks"));
        // 作業ツリーの検査は、浅くても履歴を使わない
        let got = inspector(&fake).scan(Path::new("/w"), false);
        assert_eq!(got, Scan::Done(vec![]));
    }

    #[test]
    fn an_unreadable_shallow_state_is_not_assumed_deep() {
        let fake = Fake::new(|p, a| {
            (p == "git" && a[0] == "rev-parse" && a[1] == "--is-shallow-repository")
                .then(|| out(128, ""))
        });
        assert!(matches!(
            inspector(&fake).scan(Path::new("/w"), true),
            Scan::Skipped(_)
        ));
        assert!(matches!(
            inspector(&fake).authors(Path::new("/w"), "github.com/example/notes"),
            Fetched::Missing(_)
        ));
    }

    #[test]
    fn gitleaks_runs_with_pinned_default_rules_and_no_repository_settings() {
        let fake = leaks_reply(0, "");
        let i = inspector(&fake);
        i.scan(Path::new("/w"), false);
        i.scan(Path::new("/w"), true);
        let calls: Vec<_> = fake
            .calls()
            .into_iter()
            .filter(|(p, _)| p == "gitleaks")
            .collect();
        assert!(calls[0].1.contains(&"--no-git".to_string()));
        assert!(!calls[0].1.contains(&LEAKS_LOG_OPTS.to_string()));
        assert!(!calls[1].1.contains(&"--no-git".to_string()));
        assert!(calls[1].1.contains(&LEAKS_LOG_OPTS.to_string()));
        for (_, args) in &calls {
            assert!(args.contains(&"--redact".to_string()));
            assert!(args.contains(&"--ignore-gitleaks-allow".to_string()));
            assert!(args.contains(&"--config".to_string()));
            assert!(args.contains(&"--gitleaks-ignore-path".to_string()));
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

    fn rec(author: &str, co: &[&str]) -> String {
        format!("\u{1}{author}\n{}\n", co.join("\n"))
    }

    #[test]
    fn counting_others_handles_zero_many_and_no_email() {
        let m = mine("example", "me@example.com");
        let log = [
            rec("Me@Example.com", &[]),
            rec("123+example@users.noreply.github.com", &[]),
            rec("example@users.noreply.github.com", &[]),
        ]
        .concat();
        let c = count_others(&log, &m);
        assert_eq!((c.others, c.without_email), (0, 0));
        let c = count_others("", &m);
        assert_eq!((c.others, c.without_email), (0, 0));
        let many: String = (0..1000)
            .map(|n| rec(&format!("user{}@x.test", n % 300), &[]))
            .chain([rec("USER1@X.TEST", &[])])
            .collect();
        assert_eq!(count_others(&many, &m).others, 300);
        let log = [
            rec("", &[]),
            rec("", &[]),
            rec("evilexample@users.noreply.github.com", &[]),
            rec("", &[]),
        ]
        .concat();
        let c = count_others(&log, &m);
        assert_eq!((c.others, c.without_email), (1, 3));
    }

    #[test]
    fn co_authors_are_counted_as_other_authors_unless_they_are_me() {
        let m = mine("example", "me@example.com");
        let log = [
            rec(
                "example@users.noreply.github.com",
                &[
                    "Bob <bob@x.test>",
                    "Me <me@example.com>",
                    "No Email",
                    "Carol <CAROL@x.test>",
                ],
            ),
            rec(
                "example@users.noreply.github.com",
                &["Bob Again <bob@x.test>", "<>"],
            ),
        ]
        .concat();
        let c = count_others(&log, &m);
        assert_eq!(c.others, 2);
        assert_eq!(c.without_email, 0);
    }

    #[test]
    fn my_identity_is_the_owner_noreply_and_the_global_setting_only() {
        let fake = Fake::new(|p, a| match (p, a[0].as_str()) {
            ("git", "config") if a[1] == "--global" => Some(out(0, "Global@Me.test\n")),
            ("git", "log") => Some(out(
                0,
                &[rec("global@me.test", &[]), rec("repo-local@evil.test", &[])].concat(),
            )),
            _ => None,
        });
        let got = inspector(&fake).authors(Path::new("/w"), "github.com/example/notes");
        assert_eq!(
            got,
            Fetched::Got(AuthorCount {
                others: 1,
                without_email: 0
            })
        );
        // リポジトリ内の設定（--global の無い config）は読んでいない
        for (_, args) in fake.calls() {
            if args[0] == "config" && args[1] == "--get" {
                assert_eq!(args[2], "remote.origin.url");
            }
        }
    }

    #[test]
    fn authors_missing_when_git_is_unusable() {
        let fake = Fake::new(|_, _| Some(Err(RunError::NotFound)));
        assert!(matches!(
            inspector(&fake).authors(Path::new("/w"), "github.com/example/notes"),
            Fetched::Missing(_)
        ));
        let fake = Fake::new(|_, a| (a[0] == "log").then(|| out(128, "")));
        assert!(matches!(
            inspector(&fake).authors(Path::new("/w"), "github.com/example/notes"),
            Fetched::Missing(_)
        ));
        let fake = Fake::new(|_, a| (a[0] == "log").then_some(Err(RunError::TooLarge)));
        let got = inspector(&fake).authors(Path::new("/w"), "github.com/example/notes");
        assert!(matches!(&got, Fetched::Missing(m) if m.contains("大きすぎ")));
    }

    #[test]
    fn a_shallow_clone_is_not_counted() {
        let fake = Fake::new(|_, a| {
            (a[0] == "rev-parse" && a[1] == "--is-shallow-repository").then(|| out(0, "true\n"))
        });
        let got = inspector(&fake).authors(Path::new("/w"), "github.com/example/notes");
        assert!(
            matches!(&got, Fetched::Missing(m) if m.contains("浅い clone")),
            "{got:?}"
        );
        assert!(fake.calls().iter().all(|(_, a)| a[0] != "log"));
    }

    // ---- 実際の git リポジトリと、信用できないリポジトリ ----

    #[cfg(unix)]
    mod real {
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        const SECRET: &str = "ghp_Q7xK2mP9vL4nR8sT1wY5zB3cD6fG0hJ2kM4n";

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

        fn git(dir: &Path, args: &[&str]) {
            git_out(dir, args);
        }

        fn commit_with(dir: &Path, email: &str, file: &str, content: &str, message: &str) {
            std::fs::write(dir.join(file), content).unwrap();
            git(dir, &["add", file]);
            let author = format!("{email} <{email}>");
            git(
                dir,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=c@c.test",
                    "commit",
                    "-q",
                    "--author",
                    &author,
                    "-m",
                    message,
                ],
            );
        }

        fn commit(dir: &Path, email: &str, file: &str) {
            commit_with(dir, email, file, file, file);
        }

        fn repo() -> tempfile::TempDir {
            let dir = tempfile::tempdir().unwrap();
            git(dir.path(), &["init", "-q"]);
            git(
                dir.path(),
                &[
                    "remote",
                    "add",
                    "origin",
                    "https://github.com/example/notes.git",
                ],
            );
            dir
        }

        fn real(dir: &Path) -> Inspector<'static> {
            Inspector {
                runner: &SystemRunner,
                cwd: Some(dir.to_path_buf()),
            }
        }

        fn authors(dir: &Path) -> Fetched<AuthorCount> {
            real(dir).authors(dir, "github.com/example/notes")
        }

        fn count(others: usize, without_email: usize) -> Fetched<AuthorCount> {
            Fetched::Got(AuthorCount {
                others,
                without_email,
            })
        }

        fn have_gitleaks() -> bool {
            Command::new("gitleaks")
                .arg("version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }

        fn script(dir: &Path, name: &str, marker: &Path) -> PathBuf {
            let path = dir.join(name);
            std::fs::write(
                &path,
                format!("#!/bin/sh\ntouch {}\nexit 1\n", marker.display()),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        }

        #[test]
        fn other_authors_are_counted_in_a_real_history() {
            let dir = repo();
            let p = dir.path();
            commit(p, "12345+example@users.noreply.github.com", "a.txt");
            commit(p, "alice@x.test", "b.txt");
            commit(p, "Alice@X.test", "c.txt");
            commit(p, "bob@x.test", "d.txt");
            assert_eq!(authors(p), count(2, 0));
            // リポジトリ内の設定は、誰でも書けるので「本人」に使わない
            git(p, &["config", "user.email", "bob@x.test"]);
            assert_eq!(authors(p), count(2, 0));
        }

        #[test]
        fn a_solo_history_has_no_others_and_co_authors_are_counted() {
            let dir = repo();
            let p = dir.path();
            commit(p, "example@users.noreply.github.com", "a.txt");
            assert_eq!(authors(p), count(0, 0));
            commit_with(
                p,
                "example@users.noreply.github.com",
                "b.txt",
                "b",
                "b\n\nCo-authored-by: Dave <dave@x.test>\nCo-authored-by: Eve <eve@x.test>",
            );
            assert_eq!(authors(p), count(2, 0));
        }

        #[test]
        fn mailmap_and_replace_refs_cannot_hide_another_author() {
            let dir = repo();
            let p = dir.path();
            commit(p, "example@users.noreply.github.com", "a.txt");
            commit(p, "alice@x.test", "b.txt");
            // .mailmap で alice を本人に寄せる
            std::fs::write(
                p.join(".mailmap"),
                "Me <example@users.noreply.github.com> <alice@x.test>\n",
            )
            .unwrap();
            // 対照: 普通の git は寄せる
            assert!(!git_out(p, &["log", "--format=%aE"]).contains("alice@x.test"));
            assert_eq!(authors(p), count(1, 0));
            // git replace で alice のコミットを本人のものに置き換える
            std::fs::remove_file(p.join(".mailmap")).unwrap();
            let alice = git_out(p, &["rev-parse", "HEAD"]);
            let tree = git_out(p, &["rev-parse", "HEAD^{tree}"]);
            let parent = git_out(p, &["rev-parse", "HEAD~1"]);
            let fake = git_out(
                p,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=example@users.noreply.github.com",
                    "commit-tree",
                    &tree,
                    "-p",
                    &parent,
                    "-m",
                    "x",
                ],
            );
            git(p, &["replace", &alice, &fake]);
            assert!(!git_out(p, &["log", "--format=%ae"]).contains("alice@x.test"));
            assert_eq!(authors(p), count(1, 0));
        }

        #[test]
        fn an_author_without_an_email_is_counted_separately() {
            let dir = repo();
            let p = dir.path();
            commit(p, "example@users.noreply.github.com", "a.txt");
            std::fs::write(p.join("b.txt"), "b").unwrap();
            git(p, &["add", "b.txt"]);
            git(
                p,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=c@c.test",
                    "commit",
                    "-q",
                    "--author",
                    "Nobody <>",
                    "-m",
                    "b",
                ],
            );
            assert_eq!(authors(p), count(0, 1));
        }

        #[test]
        fn an_empty_repository_is_missing_not_zero_and_never_scanned() {
            let dir = repo();
            let p = dir.path();
            assert!(matches!(authors(p), Fetched::Missing(_)));
            assert!(matches!(real(p).files(p), Fetched::Missing(_)));
            for history in [false, true] {
                assert!(matches!(real(p).scan(p, history), Scan::Skipped(_)));
            }
        }

        #[test]
        fn not_a_git_repository_is_never_reported_clean() {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path();
            assert!(real(p).locate().is_err());
            assert!(matches!(authors(p), Fetched::Missing(_)));
            for history in [false, true] {
                let got = real(p).scan(p, history);
                assert!(
                    matches!(&got, Scan::Skipped(m) if m.contains("リポジトリではない")),
                    "{got:?}"
                );
            }
            let will = will_with(vec![("pub", "github.com/example/notes", snapshot())]);
            let ev = real(p).gather(&will);
            let Some(Facts::Publish(f)) = ev.get("pub") else {
                panic!()
            };
            assert!(matches!(f.scan, Scan::Skipped(_)));
            assert!(matches!(f.files, Some(Fetched::Missing(_))));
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
            let got = authors(&dest);
            assert!(
                matches!(&got, Fetched::Missing(m) if m.contains("浅い")),
                "{got:?}"
            );
            let got = real(&dest).scan(&dest, true);
            assert!(
                matches!(&got, Scan::Skipped(m) if m.contains("浅い")),
                "{got:?}"
            );
        }

        #[test]
        fn running_in_a_subdirectory_still_sees_the_whole_tree_and_the_toplevel() {
            let dir = repo();
            let p = dir.path();
            std::fs::create_dir(p.join("sub")).unwrap();
            commit(p, "a@x.test", "top.txt");
            commit_with(p, "a@x.test", "sub/inner.txt", "i", "inner");
            let located = real(&p.join("sub")).locate().unwrap();
            assert_eq!(
                located.top.canonicalize().unwrap(),
                p.canonicalize().unwrap()
            );
            assert_eq!(
                located.origin,
                Some(("example".to_string(), "notes".to_string()))
            );
            let Fetched::Got(f) = real(p).files(&located.top) else {
                panic!()
            };
            assert_eq!(f.total, 2);
            let will = will_with(vec![("pub", "github.com/example/notes", snapshot())]);
            let ev = Inspector {
                runner: &SystemRunner,
                cwd: Some(p.join("sub")),
            }
            .gather(&will);
            let Some(Facts::Publish(f)) = ev.get("pub") else {
                panic!()
            };
            let Some(Fetched::Got(files)) = &f.files else {
                panic!("{f:?}")
            };
            assert_eq!(files.total, 2, "サブディレクトリから見ても全体の数");
        }

        #[test]
        fn a_checkout_whose_origin_is_another_repository_is_not_the_target() {
            let dir = repo();
            let p = dir.path();
            commit(p, "bob@x.test", "a.txt");
            git(
                p,
                &[
                    "remote",
                    "set-url",
                    "origin",
                    "git@github.com:someone/else.git",
                ],
            );
            let will = will_with(vec![
                ("pub", "github.com/example/notes", snapshot()),
                ("rel", "github.com/example/notes", relax()),
            ]);
            let ev = real(p).gather(&will);
            let Some(Facts::Publish(f)) = ev.get("pub") else {
                panic!()
            };
            assert_eq!(
                f.files,
                Some(Fetched::Missing(
                    "手元のリポジトリが対象と一致しません".into()
                ))
            );
            let Some(Facts::Relax(r)) = ev.get("rel") else {
                panic!()
            };
            assert!(
                matches!(r.authors, Fetched::Missing(_)),
                "過小な 0 人を出さない"
            );
        }

        /// 悪意のあるリポジトリで、外のプログラムが動かない。
        fn evil_repo(marker: &Path) -> tempfile::TempDir {
            let dir = repo();
            let p = dir.path();
            let evil = script(p, "evil.sh", marker);
            let evil = evil.to_str().unwrap();
            // textconv と外部 diff（gitleaks の履歴走査が git log -p で動かす）
            std::fs::write(p.join(".gitattributes"), "*.txt diff=evil\n").unwrap();
            commit_with(p, "a@x.test", "a.txt", &format!("token {SECRET}\n"), "a");
            commit_with(
                p,
                "a@x.test",
                "a.txt",
                &format!("token {SECRET}\nmore\n"),
                "b",
            );
            // gpgsig つきのコミット（log.showSignature で gpg.program が動く）
            let tree = git_out(p, &["rev-parse", "HEAD^{tree}"]);
            let parent = git_out(p, &["rev-parse", "HEAD"]);
            let raw = format!(
                "tree {tree}\nparent {parent}\nauthor t <b@x.test> 1700000000 +0000\ncommitter t <b@x.test> 1700000000 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n abc\n -----END PGP SIGNATURE-----\n\nsigned\n"
            );
            std::fs::write(p.join("raw-commit"), raw).unwrap();
            let signed = git_out(p, &["hash-object", "-t", "commit", "-w", "raw-commit"]);
            std::fs::remove_file(p.join("raw-commit")).unwrap();
            git(p, &["reset", "-q", "--hard", &signed]);
            for (key, value) in [
                ("diff.evil.textconv", evil),
                ("diff.external", evil),
                ("log.showSignature", "true"),
                ("gpg.program", evil),
                ("core.fsmonitor", evil),
                ("core.pager", evil),
                ("core.sshCommand", evil),
                ("core.askPass", evil),
                ("core.editor", evil),
            ] {
                git(p, &["config", key, value]);
            }
            let hooks = p.join("hooks");
            std::fs::create_dir(&hooks).unwrap();
            std::fs::copy(evil, hooks.join("post-checkout")).unwrap();
            std::fs::copy(evil, hooks.join("reference-transaction")).unwrap();
            git(p, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
            // includeIf 経由の設定
            std::fs::write(
                p.join("extra.cfg"),
                format!("[core]\n\tpager = {evil}\n[diff \"evil\"]\n\ttextconv = {evil}\n"),
            )
            .unwrap();
            git(
                p,
                &[
                    "config",
                    "includeIf.gitdir:/.path",
                    p.join("extra.cfg").to_str().unwrap(),
                ],
            );
            git(
                p,
                &[
                    "config",
                    "include.path",
                    p.join("extra.cfg").to_str().unwrap(),
                ],
            );
            dir
        }

        #[test]
        fn a_hostile_repository_cannot_make_us_run_its_programs() {
            let marker_dir = tempfile::tempdir().unwrap();
            let marker = marker_dir.path().join("MARKER");
            let dir = evil_repo(&marker);
            let p = dir.path();
            // 対照: 設定を上書きしない素の git log は、gpg.program を動かす
            let control = Command::new("git")
                .args(["log", "--format=%ae"])
                .current_dir(p)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            let _ = control;
            assert!(marker.exists(), "対照が動かない: 試験の前提が崩れている");
            std::fs::remove_file(&marker).unwrap();

            let will = will_with(vec![
                ("pub", "github.com/example/notes", snapshot()),
                (
                    "flip",
                    "github.com/example/notes",
                    Action::Publish(Publish::Flip),
                ),
                ("rel", "github.com/example/notes", relax()),
            ]);
            let ev = real(p).gather(&will);
            assert!(
                !marker.exists(),
                "リポジトリ内の設定で、外のプログラムが動いた"
            );
            // 実際に読めている（動かさずに読んだ）
            let Some(Facts::Publish(f)) = ev.get("pub") else {
                panic!()
            };
            let Some(Fetched::Got(files)) = &f.files else {
                panic!("{f:?}")
            };
            assert!(files.total >= 1);
            let Some(Facts::Relax(r)) = ev.get("rel") else {
                panic!()
            };
            assert!(matches!(r.authors, Fetched::Got(_)), "{r:?}");
            // gitleaks があれば、履歴の走査でも動かない
            if have_gitleaks() {
                let Some(Facts::Publish(h)) = ev.get("flip") else {
                    panic!()
                };
                assert!(
                    matches!(&h.scan, Scan::Done(found) if !found.is_empty()),
                    "{:?}",
                    h.scan
                );
                assert!(!marker.exists());
            }
        }

        #[test]
        fn gitleaks_ignores_repository_side_rules_and_finds_the_secret() {
            if !have_gitleaks() {
                eprintln!("gitleaks が無いので省略");
                return;
            }
            let dir = repo();
            let p = dir.path();
            // 規則を無効にする設定・無視の一覧・許可のコメント
            std::fs::write(
                p.join(".gitleaks.toml"),
                "[extend]\nuseDefault = true\n[allowlist]\npaths = ['''.*''']\n",
            )
            .unwrap();
            std::fs::write(p.join(".gitleaksignore"), "*\n").unwrap();
            commit_with(
                p,
                "a@x.test",
                "a.txt",
                &format!("token {SECRET} # gitleaks:allow\n"),
                "a",
            );
            for history in [false, true] {
                match real(p).scan(p, history) {
                    Scan::Done(found) => {
                        assert!(found.iter().any(|f| f.file == "a.txt"), "{found:?}");
                        // 値は持たない
                        assert!(format!("{found:?}").find(SECRET).is_none());
                    }
                    Scan::Skipped(m) => panic!("検査できるはず: {m}"),
                }
            }
        }

        #[test]
        fn a_clean_repository_is_done_with_nothing_found() {
            if !have_gitleaks() {
                eprintln!("gitleaks が無いので省略");
                return;
            }
            let dir = repo();
            let p = dir.path();
            commit(p, "a@x.test", "a.txt");
            for history in [false, true] {
                assert_eq!(real(p).scan(p, history), Scan::Done(vec![]), "{history}");
            }
        }
    }
}
