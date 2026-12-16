//! GitHub のアダプタ。認証と HTTP は `gh` に任せる（手元でも Actions の中でも同じ）。

use std::io::Write;
use std::process::{Command, Stdio};

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use will_core::history::{
    Body, Candidate, Completeness, Notice, RawHistory, MAX_TOTAL_BYTES, MAX_VERSIONS,
};
use will_core::pulse::Comment;
use will_core::will::MAX_BYTES;

use crate::error::CliError;
use crate::inspect::valid_commit;
use crate::platform::{
    change_marker, parse_change_marker, ChangeNotice, Platform, Posted, PulseIssue, Warning,
    Warnings, Watch, CHANGE_TITLE_PREFIX, PULSE_TITLE, TRIGGER_MARKER, WARNING_MARKER,
    WARNING_TITLE, WORKFLOW_FILE,
};

/// Actions の `GITHUB_TOKEN` で作ったものの作成者。利用者はこの名前を取れない（GitHub 固有。trait には出さない）。
pub(crate) const WATCHER_LOGIN: &str = "github-actions[bot]";

const RAW: &str = "Accept: application/vnd.github.raw+json";

pub struct GitHub {
    repo: String,
}

#[derive(Deserialize)]
struct Issue {
    number: u64,
    title: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    author_association: String,
    pull_request: Option<serde_json::Value>,
    user: Option<User>,
    body: Option<String>,
    created_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct User {
    login: String,
    #[serde(default, rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct CommitItem {
    sha: String,
    commit: CommitInfo,
}

#[derive(Deserialize)]
struct CommitInfo {
    committer: Option<CommitStamp>,
}

#[derive(Deserialize)]
struct CommitStamp {
    date: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct IssueComment {
    body: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    user: Option<User>,
}

fn is_watcher(user: Option<&User>) -> bool {
    user.is_some_and(|u| u.login == WATCHER_LOGIN && u.kind == "Bot")
}

/// 関係者か bot。公開リポで誰でも作れるものと区別する。
fn is_insider(association: &str, user: Option<&User>) -> bool {
    matches!(association, "OWNER" | "MEMBER" | "COLLABORATOR")
        || user.is_some_and(|u| u.kind == "Bot")
}

impl GitHub {
    /// `--repo`、`GITHUB_REPOSITORY`、いまのディレクトリのリポ（`gh`）の順で決める。
    pub fn new(repo: Option<String>) -> Result<Self, CliError> {
        let repo = match repo.or_else(|| std::env::var("GITHUB_REPOSITORY").ok()) {
            Some(repo) => repo,
            None => {
                let out = gh(
                    &[
                        "repo",
                        "view",
                        "--json",
                        "nameWithOwner",
                        "-q",
                        ".nameWithOwner",
                    ],
                    None,
                )?;
                String::from_utf8_lossy(&out).trim().to_string()
            }
        };
        let ok = repo.split_once('/').is_some_and(|(owner, name)| {
            [owner, name].iter().all(|s| {
                !s.is_empty()
                    && *s != "."
                    && *s != ".."
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            })
        });
        if !ok {
            return Err(CliError::Other(format!(
                "リポは <owner>/<repo> の形で指定してください: {repo:?}"
            )));
        }
        Ok(Self { repo })
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    fn list<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>, CliError> {
        let url = format!("repos/{}/{path}", self.repo);
        let out = gh(&["api", "--paginate", &url], None)?;
        let mut items = Vec::new();
        // --paginate はページごとの配列を続けて出すことがある
        for page in serde_json::Deserializer::from_slice(&out).into_iter::<Vec<T>>() {
            items.extend(page.map_err(unreadable)?);
        }
        Ok(items)
    }

    fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T, CliError> {
        self.send("POST", path, body)
    }

    fn send<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T, CliError> {
        let url = format!("repos/{}/{path}", self.repo);
        let out = gh(
            &["api", "--method", method, &url, "--input", "-"],
            Some(body.to_string().as_bytes()),
        )?;
        serde_json::from_slice(&out).map_err(unreadable)
    }

    /// 通知の Issue の題・本文が、作成の後に編集されたか（GraphQL の `lastEditedAt`・`includesCreatedEdit`・
    /// `userContentEdits`・題の変更の記録）。REST の `created_at` は編集で変わらないので、
    /// 書き込み権限者が bot の過去の Issue を自分の seq と指紋に書き換えると、待ちの起点を過去にずらせてしまう。
    /// 1回の問い合わせに複数の Issue をまとめる（レート制限のため。25件ずつ）。
    /// 取れない時は、数えずに不明の側へ倒す（エラー）。編集された Issue の番号を返す。
    fn edited_among(&self, numbers: &[u64]) -> Result<std::collections::BTreeSet<u64>, CliError> {
        const FIELDS: &str = "number lastEditedAt includesCreatedEdit userContentEdits(first:1){totalCount} timelineItems(first:1,itemTypes:[RENAMED_TITLE_EVENT]){totalCount}";
        let (owner, name) = self.repo.split_once('/').unwrap_or_default();
        let mut edited = std::collections::BTreeSet::new();
        for chunk in numbers.chunks(25) {
            let vars: String = (0..chunk.len()).map(|i| format!(",$n{i}:Int!")).collect();
            let picks: String = (0..chunk.len())
                .map(|i| format!("i{i}:issue(number:$n{i}){{{FIELDS}}} "))
                .collect();
            let query = format!(
                "query=query($owner:String!,$name:String!{vars}){{repository(owner:$owner,name:$name){{{picks}}}}}"
            );
            let owner_arg = format!("owner={owner}");
            let name_arg = format!("name={name}");
            let numbers_args: Vec<String> = chunk
                .iter()
                .enumerate()
                .map(|(i, n)| format!("n{i}={n}"))
                .collect();
            let mut args: Vec<&str> = vec![
                "api", "graphql", "-f", &query, "-f", &owner_arg, "-f", &name_arg,
            ];
            for arg in &numbers_args {
                args.push("-F");
                args.push(arg);
            }
            let out = gh(&args, None)?;
            let value: serde_json::Value = serde_json::from_slice(&out).map_err(unreadable)?;
            for (i, number) in chunk.iter().enumerate() {
                let bad = || {
                    CliError::Unavailable(format!(
                        "通知の Issue #{number} の編集の記録を読めません"
                    ))
                };
                let issue = value
                    .pointer(&format!("/data/repository/i{i}"))
                    .filter(|v| v.is_object())
                    .ok_or_else(bad)?;
                let count = |p: &str| issue.pointer(p).and_then(serde_json::Value::as_u64);
                let read = (
                    issue.get("lastEditedAt"),
                    issue.get("includesCreatedEdit").and_then(|v| v.as_bool()),
                    count("/userContentEdits/totalCount"),
                    count("/timelineItems/totalCount"),
                );
                let (Some(last), Some(created), Some(edits), Some(renames)) = read else {
                    return Err(bad());
                };
                if !last.is_null() || created || edits > 0 || renames > 0 {
                    edited.insert(*number);
                }
            }
        }
        Ok(edited)
    }

    fn pulse_issues(&self) -> Result<Vec<Issue>, CliError> {
        let mut issues: Vec<Issue> = self.list("issues?state=all&per_page=100")?;
        issues.retain(|i| i.pull_request.is_none() && i.title == PULSE_TITLE);
        issues.sort_by_key(|i| i.number);
        Ok(issues)
    }

    /// `contents/WILL` の 404 を、何が無いのかが分かる言葉にする。
    fn explain_missing_will(&self, error: CliError) -> CliError {
        match &error {
            CliError::Unavailable(m) if m.contains("HTTP 404") => {}
            _ => return error,
        }
        let url = format!("repos/{}", self.repo);
        CliError::Unavailable(match gh(&["api", &url], None) {
            Ok(_) => format!(
                "github.com/{} の既定ブランチに WILL がありません。`will sign` した WILL を commit して push してください",
                self.repo
            ),
            Err(_) => format!(
                "github.com/{} を読めません。リポの名前が違うか、読む権限がありません",
                self.repo
            ),
        })
    }

    /// 脈を書く先。公開リポでは誰でも同じ題の Issue を作れるので、
    /// 関係者か、いま認証している本人が作ったものだけを使う。
    fn own_pulse_issue(&self) -> Result<Option<u64>, CliError> {
        let issues = self.pulse_issues()?;
        let trusted = issues.iter().find(|i| {
            matches!(
                i.author_association.as_str(),
                "OWNER" | "MEMBER" | "COLLABORATOR"
            )
        });
        if let Some(issue) = trusted {
            return Ok(Some(issue.number));
        }
        if issues.is_empty() {
            return Ok(None);
        }
        // 組織の非公開メンバーなどは関係者に見えないことがある。作り直して増やさないための確認
        let me: User = serde_json::from_slice(&gh(&["api", "user"], None)?).map_err(unreadable)?;
        Ok(issues
            .iter()
            .find(|i| {
                i.user
                    .as_ref()
                    .is_some_and(|u| u.login.eq_ignore_ascii_case(&me.login))
            })
            .map(|i| i.number))
    }
}

impl Platform for GitHub {
    fn describe(&self) -> String {
        format!("github.com/{}", self.repo)
    }

    fn owner(&self) -> String {
        self.repo
            .split_once('/')
            .map_or_else(String::new, |(owner, _)| owner.to_string())
    }

    /// 手元の `gh` は本人として書くので、見張りの記録と見分けられず、増え続ける。
    fn may_record(&self) -> Result<(), String> {
        if std::env::var("GITHUB_ACTIONS").is_ok_and(|v| v == "true") {
            Ok(())
        } else {
            Err("GitHub Actions の外なので、警告の Issue や記録は書きません".into())
        }
    }

    /// `GET /user` は利用者のトークンなら誰かが分かり、Actions の `github.token` では
    /// 403「Resource not accessible by integration」になる。レート制限などの 403 は見張りとみなさない。
    /// 第三者が作れるものは判断に使わないので、外から見張りを止められない。
    fn ensure_watcher(&self) -> Result<(), CliError> {
        match gh(&["api", "user"], None) {
            Ok(out) => {
                let me: User = serde_json::from_slice(&out).map_err(unreadable)?;
                Err(CliError::Other(format!(
                    "GH_TOKEN が利用者 {} のトークンなので、何も書きません。ワークフローの GH_TOKEN は github.token のままにしてください",
                    me.login
                )))
            }
            Err(CliError::Unavailable(m))
                if m.contains("HTTP 403")
                    && m.contains("Resource not accessible by integration") =>
            {
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn repo_id(&self) -> String {
        format!("github.com/{}", self.repo).to_ascii_lowercase()
    }

    fn ensure_writable(&self) -> Result<(), CliError> {
        #[derive(Deserialize)]
        struct Repository {
            permissions: Option<Permissions>,
        }
        #[derive(Deserialize)]
        struct Permissions {
            #[serde(default)]
            push: bool,
        }
        let url = format!("repos/{}", self.repo);
        let repository: Repository =
            serde_json::from_slice(&gh(&["api", &url], None)?).map_err(unreadable)?;
        if repository.permissions.is_some_and(|p| p.push) {
            Ok(())
        } else {
            Err(CliError::Other(format!(
                "{} に書き込む権限がありません。何も作らずに終了します（--repo や GITHUB_REPOSITORY を確かめてください）",
                self.describe()
            )))
        }
    }

    /// 既定ブランチで WILL を変えた commit を新しい順に読み（上限あり）、各 commit の WILL を取る。
    /// 取れない版があれば、安全のため全体を「不明」にする（読めた分だけで判断しない）。
    fn will_history(&self) -> Result<RawHistory, CliError> {
        let mut commits: Vec<(String, Option<DateTime<Utc>>)> = Vec::new();
        let mut incomplete = None;
        // 上限を1件超えて読み、超えたかを見分ける
        for page in 1..=3 {
            let url = format!(
                "repos/{}/commits?path=WILL&per_page=100&page={page}",
                self.repo
            );
            let items: Vec<CommitItem> = serde_json::from_slice(
                &gh(&["api", &url], None).map_err(|e| self.explain_missing_will(e))?,
            )
            .map_err(unreadable)?;
            let full = items.len() == 100;
            for item in items {
                if !valid_commit(&item.sha) {
                    return Err(CliError::Unavailable(
                        "GitHub の commit の ID を読めません".into(),
                    ));
                }
                commits.push((item.sha, item.commit.committer.and_then(|c| c.date)));
            }
            if !full || commits.len() > MAX_VERSIONS {
                break;
            }
        }
        if commits.is_empty() {
            return Err(self.explain_missing_will(CliError::Unavailable("HTTP 404".into())));
        }
        if commits.len() > MAX_VERSIONS {
            commits.truncate(MAX_VERSIONS);
            incomplete = Some(format!(
                "WILL を変えた commit が {MAX_VERSIONS} 件を超えています"
            ));
        }
        let mut total = 0usize;
        let mut candidates = Vec::with_capacity(commits.len());
        for (sha, time) in commits {
            if total > MAX_TOTAL_BYTES {
                incomplete.get_or_insert_with(|| "WILL の履歴の合計が大きすぎます".to_string());
                break;
            }
            let url = format!("repos/{}/contents/WILL?ref={sha}", self.repo);
            let body = match gh_bounded(&["api", "-H", RAW, &url], MAX_BYTES + 1) {
                Ok(Some(bytes)) => {
                    total += bytes.len();
                    match String::from_utf8(bytes) {
                        Ok(t) => Body::Text(t),
                        Err(_) => Body::NotText,
                    }
                }
                Ok(None) => Body::TooLarge,
                // その commit では WILL が消えている
                Err(CliError::Unavailable(m)) if m.contains("HTTP 404") => Body::Absent,
                Err(e) => return Err(e),
            };
            candidates.push(Candidate {
                commit: sha,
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

    fn change_notices(&self) -> Result<Vec<ChangeNotice>, CliError> {
        let issues: Vec<Issue> = self.list("issues?state=all&per_page=100")?;
        let mut notices = Vec::new();
        for issue in issues {
            if issue.pull_request.is_some()
                || !issue.title.starts_with(CHANGE_TITLE_PREFIX)
                || !is_watcher(issue.user.as_ref())
            {
                continue;
            }
            let (Some((seq, digest)), Some(opened_at)) = (
                issue.body.as_deref().and_then(parse_change_marker),
                issue.created_at,
            ) else {
                continue;
            };
            notices.push(ChangeNotice {
                number: issue.number,
                notice: Notice {
                    seq,
                    digest,
                    opened_at,
                },
                open: issue.state == "open",
                edited: false,
            });
        }
        let numbers: Vec<u64> = notices.iter().map(|n| n.number).collect();
        let edited = self.edited_among(&numbers)?;
        for notice in &mut notices {
            notice.edited = edited.contains(&notice.number);
        }
        Ok(notices)
    }

    fn open_change_notice(
        &self,
        seq: u64,
        digest: &str,
        body: &str,
    ) -> Result<ChangeNotice, CliError> {
        let issue: Issue = self.post(
            "issues",
            serde_json::json!({
                "title": format!("{CHANGE_TITLE_PREFIX} seq {seq}"),
                "body": format!("{}\n{body}", change_marker(seq, digest)),
            }),
        )?;
        if !is_watcher(issue.user.as_ref()) {
            return Err(CliError::Other(format!(
                "変更の通知の Issue #{} を開きましたが、作成者が {WATCHER_LOGIN} ではないため待ちの起点にできません。ワークフローの GH_TOKEN は github.token のままにし、この Issue は閉じてください",
                issue.number
            )));
        }
        let opened_at = issue.created_at.ok_or_else(|| {
            CliError::Unavailable(format!("Issue #{} の作成時刻がありません", issue.number))
        })?;
        Ok(ChangeNotice {
            number: issue.number,
            notice: Notice {
                seq,
                digest: digest.to_string(),
                opened_at,
            },
            open: true,
            edited: false,
        })
    }

    fn close_change_notice(&self, number: u64) -> Result<(), CliError> {
        let _: Issue = self.send(
            "PATCH",
            &format!("issues/{number}"),
            serde_json::json!({ "state": "closed" }),
        )?;
        Ok(())
    }

    fn ensure_pulse_issue(&self) -> Result<PulseIssue, CliError> {
        if let Some(number) = self.own_pulse_issue()? {
            return Ok(PulseIssue {
                number,
                created: false,
            });
        }
        self.ensure_writable()?;
        let issue: Issue = self.post(
            "issues",
            serde_json::json!({
                "title": PULSE_TITLE,
                "body": "will の脈を受ける Issue です。コメントは `will ping` が書きます。消したり編集したりしないでください。",
            }),
        )?;
        Ok(PulseIssue {
            number: issue.number,
            created: true,
        })
    }

    fn pulses(&self) -> Result<Vec<Comment>, CliError> {
        let mut comments = Vec::new();
        // 署名で選ぶので、同じ題の Issue はすべて読んでよい
        for issue in self.pulse_issues()? {
            let page: Vec<IssueComment> =
                self.list(&format!("issues/{}/comments?per_page=100", issue.number))?;
            comments.extend(page.into_iter().map(|c| Comment {
                body: c.body.unwrap_or_default(),
                created_at: c.created_at,
                updated_at: c.updated_at,
            }));
        }
        Ok(comments)
    }

    fn post_pulse(&self, body: &str) -> Result<Posted, CliError> {
        let issue = self.own_pulse_issue()?.ok_or_else(|| {
            CliError::Other(format!(
                "Issue「{PULSE_TITLE}」がありません。先に will init を実行してください"
            ))
        })?;
        let comment: IssueComment = self.post(
            &format!("issues/{issue}/comments"),
            serde_json::json!({ "body": body }),
        )?;
        Ok(Posted {
            issue,
            created_at: comment.created_at,
        })
    }

    fn warnings(&self) -> Result<Warnings, CliError> {
        let issues: Vec<Issue> = self.list("issues?state=open&per_page=100")?;
        let mut warnings = Warnings::default();
        for issue in issues {
            let marked = issue.pull_request.is_none()
                && issue.title == WARNING_TITLE
                && issue
                    .body
                    .as_deref()
                    .is_some_and(|b| b.starts_with(WARNING_MARKER));
            if !marked {
                continue;
            }
            if is_watcher(issue.user.as_ref()) {
                warnings.open.push(warning(&issue)?);
            } else if is_insider(&issue.author_association, issue.user.as_ref()) {
                warnings.foreign = Some(issue.number);
            }
        }
        Ok(warnings)
    }

    fn open_warning(&self, body: &str) -> Result<Warning, CliError> {
        let issue: Issue = self.post(
            "issues",
            serde_json::json!({ "title": WARNING_TITLE, "body": body }),
        )?;
        if !is_watcher(issue.user.as_ref()) {
            return Err(CliError::Other(format!(
                "警告の Issue #{} を開きましたが、作成者が {WATCHER_LOGIN} ではないため猶予の起点にできません。ワークフローの GH_TOKEN は github.token のままにし、この Issue は閉じてください",
                issue.number
            )));
        }
        warning(&issue)
    }

    fn trigger_recorded(&self, warning: u64) -> Result<bool, CliError> {
        let comments: Vec<IssueComment> =
            self.list(&format!("issues/{warning}/comments?per_page=100"))?;
        let marked: Vec<&IssueComment> = comments
            .iter()
            .filter(|c| {
                c.body
                    .as_deref()
                    .is_some_and(|b| b.starts_with(TRIGGER_MARKER))
            })
            .collect();
        // 記録として数えるのは見張りのものだけ。関係者が先に書いても抑えられない
        if marked.iter().any(|c| is_watcher(c.user.as_ref())) {
            return Ok(true);
        }
        // 別の bot の資格で動くと、自分の記録を数えられず増え続ける
        if marked
            .iter()
            .any(|c| c.user.as_ref().is_some_and(|u| u.kind == "Bot"))
        {
            return Err(CliError::Other(format!(
                "Issue #{warning} に、見張りではない bot の発動の記録があります。増やさないように、記録しません（ワークフローの GH_TOKEN を確かめてください）"
            )));
        }
        Ok(false)
    }

    fn record_trigger(&self, warning: u64, body: &str) -> Result<(), CliError> {
        let _: IssueComment = self.post(
            &format!("issues/{warning}/comments"),
            serde_json::json!({ "body": body }),
        )?;
        Ok(())
    }

    fn close_warning(&self, warning: u64) -> Result<(), CliError> {
        let _: Issue = self.send(
            "PATCH",
            &format!("issues/{warning}"),
            serde_json::json!({ "state": "closed" }),
        )?;
        Ok(())
    }

    fn watch(&self) -> Option<Watch> {
        #[derive(Deserialize)]
        struct Workflow {
            state: String,
        }
        #[derive(Deserialize)]
        struct Runs {
            workflow_runs: Vec<Run>,
        }
        #[derive(Deserialize)]
        struct Run {
            created_at: DateTime<Utc>,
        }
        let url = format!("repos/{}/actions/workflows/{WORKFLOW_FILE}", self.repo);
        let workflow: Workflow = serde_json::from_slice(&gh(&["api", &url], None).ok()?).ok()?;
        let runs: Runs =
            serde_json::from_slice(&gh(&["api", &format!("{url}/runs?per_page=1")], None).ok()?)
                .ok()?;
        Some(Watch {
            state: workflow.state,
            last_run: runs.workflow_runs.first().map(|r| r.created_at),
        })
    }
}

fn warning(issue: &Issue) -> Result<Warning, CliError> {
    let opened_at = issue.created_at.ok_or_else(|| {
        CliError::Unavailable(format!("Issue #{} の作成時刻がありません", issue.number))
    })?;
    Ok(Warning {
        number: issue.number,
        opened_at,
    })
}

fn unreadable(e: serde_json::Error) -> CliError {
    CliError::Unavailable(format!("GitHub の応答を読めません: {e}"))
}

fn gh(args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, CliError> {
    let fail = |e: std::io::Error| CliError::Unavailable(format!("gh を実行できません: {e}"));
    let mut child = Command::new("gh")
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(fail)?;
    if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(bytes).map_err(fail)?;
    }
    let out = child.wait_with_output().map_err(fail)?;
    if out.status.success() {
        // どの呼び出しも何かを返すはず。空は「0件」ではなく失敗として扱う
        if out.stdout.iter().all(u8::is_ascii_whitespace) {
            return Err(CliError::Unavailable("gh の出力が空です".into()));
        }
        Ok(out.stdout)
    } else {
        Err(CliError::Unavailable(format!(
            "gh が失敗しました: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// 出力が `max` バイトを超えたら、読むのをやめて `Ok(None)`（大きすぎる）にする。
/// 履歴の中の巨大な WILL で、記憶を使い切らないため。
fn gh_bounded(args: &[&str], max: usize) -> Result<Option<Vec<u8>>, CliError> {
    use std::io::Read;
    let fail = |e: std::io::Error| CliError::Unavailable(format!("gh を実行できません: {e}"));
    let mut child = Command::new("gh")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(fail)?;
    let mut stdout = child.stdout.take().expect("piped");
    // 標準エラーを読まずに止めると、gh が書き込みで止まるので、別のスレッドで読む
    let stderr = child.stderr.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut err = Vec::new();
        let _ = stderr.take(64 * 1024).read_to_end(&mut err);
        err
    });
    let mut data = Vec::new();
    let read = (&mut stdout).take(max as u64 + 1).read_to_end(&mut data);
    if data.len() > max {
        let _ = child.kill();
        let _ = child.wait();
        // 標準エラーを読むスレッドは待たない（子の子が管を握っていても、ここで止まらない）
        drop(reader);
        return Ok(None);
    }
    read.map_err(fail)?;
    let status = child.wait().map_err(fail)?;
    let err = reader.join().unwrap_or_default();
    if status.success() {
        if data.iter().all(u8::is_ascii_whitespace) {
            return Err(CliError::Unavailable("gh の出力が空です".into()));
        }
        Ok(Some(data))
    } else {
        Err(CliError::Unavailable(format!(
            "gh が失敗しました: {}",
            String::from_utf8_lossy(&err).trim()
        )))
    }
}
