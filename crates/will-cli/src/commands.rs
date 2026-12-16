use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::{DateTime, TimeDelta, Utc};
use will_core::eval::{evaluate, is_current_warning, State, Warned};
use will_core::history::{self, Blocked, Pending, Resolved};
use will_core::plan::Plan;
use will_core::pulse::{self, Checked, Comment};
use will_core::secrets::{self, Severity};
use will_core::sig;
use will_core::will::{self, Action, Will};

use crate::error::CliError;
use crate::inspect::{Inspector, Runner, SystemRunner};
use crate::keys;
use crate::platform::{
    ChangeNotice, Platform, Warnings, TRIGGER_MARKER, WARNING_MARKER, WORKFLOW_FILE,
};

#[cfg(test)]
#[path = "gitlab_boundary_tests.rs"]
mod gitlab_boundary_tests;

const WORKFLOW: &str = include_str!("../../../templates/will.yml");
/// 雛形の `uses:` の、版が未記入の置き場所。`init` がビルド元の SHA に置き換える。
/// `unpinned.lock` は、`.lock` で終わるので git の枝やタグの名前になれない（`git check-ref-format`）。
/// `unpinned` のような普通の名前だと、いつか同名の枝やタグができたとき、書き換え忘れのワークフローがそれを取得してしまう。
const UNPINNED: &str = "kako-jun/will@unpinned.lock";
/// このバイナリのビルド元。分からなければ空（build.rs）。
const BUILD_SHA: &str = env!("WILL_BUILD_SHA");

/// 作業中のリポの根。git の外ならいまのディレクトリ。
fn root() -> PathBuf {
    Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| PathBuf::from(s.trim_end_matches('\n')))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn io(path: &Path) -> impl Fn(std::io::Error) -> CliError + '_ {
    move |e| CliError::Other(format!("{}: {e}", path.display()))
}

fn time(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

fn span(d: TimeDelta) -> String {
    format!(
        "{}日 {}時間 {}分",
        d.num_days(),
        d.num_hours() % 24,
        d.num_minutes() % 60
    )
}

/// WILL に書かれた期間。日で割り切れなければ分で出す。
fn period(d: TimeDelta) -> String {
    if d.num_seconds() % 86_400 == 0 {
        format!("{}日", d.num_days())
    } else {
        format!("{}分", d.num_minutes())
    }
}

const SHORT_NOTICE: &str = "テスト用の短い期間（分単位）です";

/// 既にあるファイルは上書きしない。
fn create_new(path: &Path, content: &str) -> Result<bool, CliError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io(path))?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file
            .write_all(content.as_bytes())
            .map(|_| true)
            .map_err(io(path)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(io(path)(e)),
    }
}

/// 中身を置き換える。一時ファイルは毎回違う名前で新しく作るので、既存のファイルや
/// symlink を開かない。途中で失敗すれば元のファイルはそのまま残る。
fn replace(path: &Path, content: &str, permissions: std::fs::Permissions) -> Result<(), CliError> {
    let directory = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::Builder::new()
        .prefix(".WILL.")
        .tempfile_in(directory)
        .map_err(io(path))?;
    temporary
        .write_all(content.as_bytes())
        .and_then(|_| temporary.as_file().set_permissions(permissions))
        .and_then(|_| temporary.as_file().sync_all())
        .map_err(io(path))?;
    temporary.persist(path).map_err(|e| io(path)(e.error))?;
    Ok(())
}

fn template(author: &str, repo: &str) -> String {
    let human = "# WILL\n\nこのリポジトリの作者は、更新を続けられなくなったときの扱いをここに書いておきます。\n\n- このリポジトリは消さずに、読めるまま残してください。\n\n";
    let digest = will::human_digest(human);
    format!(
        r#"{human}```will
format = "will/0"
seq = 1                # 書き換えるたびに増やす
human_digest = "{digest}"   # 上の人向けの文の指紋。文だけ直して機械向けを見直していないと、読む側が検出する
author = "{author}"

[pulse]
warn_after = "30d"     # 脈が途絶えてから警告まで
grace = "30d"          # 警告から発動まで

[[owned]]
id = "repo"
kind = "github-repo"
ref = "github.com/{repo}"
action = "preserve"
```
"#
    )
}

pub fn init(platform: &dyn Platform, repo: &str, key: Option<PathBuf>) -> Result<(), CliError> {
    let key = keys::resolve(key)?;
    let author = keys::public_key(&key)?;
    let root = root();
    let will_path = root.join("WILL");
    let workflow_path = root.join(".github").join("workflows").join(WORKFLOW_FILE);

    say!("行き先: {}", platform.describe());
    platform.ensure_writable()?;
    if create_new(&will_path, &template(&author, repo))? {
        say!("WILL を作りました（署名はまだです）。");
    } else {
        say!("WILL は既にあるので、変えていません。");
    }
    say!("  鍵: {}（ssh-ed25519）", key.display());
    let workflow = if BUILD_SHA.is_empty() {
        WORKFLOW.to_string()
    } else {
        WORKFLOW.replacen(UNPINNED, &format!("kako-jun/will@{BUILD_SHA}"), 1)
    };
    if create_new(&workflow_path, &workflow)? {
        say!(
            "  見張り: .github/workflows/{WORKFLOW_FILE} を作りました（毎時 will tick を動かします）"
        );
        if BUILD_SHA.is_empty() {
            say!("  注意: この will はビルド元の版が分からないため、ワークフローの uses: が {UNPINNED} のままです。unpinned.lock を、kako-jun/will の main にある40桁のコミット SHA に書き換えるまで、見張りは失敗します");
        } else {
            say!("  見張りが使う版: kako-jun/will の {BUILD_SHA}");
            say!("  この SHA が kako-jun/will の main にあることを確かめてください（フォークにだけあるコミットでも GitHub は uses: を解決します。手元にしかないコミットは解決できず、見張りが失敗します）: https://api.github.com/repos/kako-jun/will/compare/{BUILD_SHA}...main を開き、status が identical か ahead（main がこの SHA を含む）であること。behind・diverged・見つからない（404）なら main にありません");
        }
    } else {
        say!("  見張り: .github/workflows/{WORKFLOW_FILE} は既にあるので、変えていません");
    }
    if !platform.is_trial() {
        keys::remember(&key)?;
    }
    let issue = platform.ensure_pulse_issue()?;
    say!(
        "  脈の Issue: 「will: pulse」{}（#{}）",
        if issue.created {
            "を作りました"
        } else {
            "は既にあります"
        },
        issue.number
    );
    if platform.is_trial() {
        say!("試し用なので鍵の場所は保存していません。sign と ping にも --key を付けてください");
    } else {
        say!("次: WILL を確かめて `will sign`、git commit / push、そして `will ping`");
    }
    Ok(())
}

pub fn sign(key: Option<PathBuf>, allow_short: bool) -> Result<(), CliError> {
    let path = root().join("WILL");
    let metadata = std::fs::symlink_metadata(&path).map_err(io(&path))?;
    if !metadata.is_file() {
        return Err(CliError::Other(format!(
            "{} が通常のファイルではありません（symlink は扱いません）",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(&path).map_err(io(&path))?;
    let body = sig::split(&text).map_or(text.as_str(), |(signed, _)| signed);
    let mut body = body.to_string();
    if !body.ends_with('\n') {
        body.push('\n');
    }
    let parsed = will::parse_unsigned_with(&body, allow_short)?;

    refuse_secrets(&body, &parsed)?;

    let key = keys::resolve(key)?;
    let public = keys::public_key(&key)?;
    let same_key = sig::parse_ed25519(&public).map(|k| k.key_data().clone())
        == sig::parse_ed25519(&parsed.author).map(|k| k.key_data().clone());
    if !same_key {
        return Err(CliError::Signature(
            "署名しようとした鍵が WILL の author と違います".into(),
        ));
    }

    let signature = keys::sign(&key, sig::NAMESPACE_FILE, body.as_bytes())?;
    let signed = format!("{body}{signature}");
    // 書き込む前に、読む側と同じ関数で確かめる
    will::load_with(&signed, allow_short)?;
    replace(&path, &signed, metadata.permissions())?;

    say!(
        "WILL を読みました: 持ち物 {} 件、借り物 {} 件、止血 {} 件",
        parsed.owned.len(),
        parsed.rented.len(),
        parsed.stanch.len()
    );
    for item in &parsed.owned {
        say!(
            "  {}: {} → {}",
            item.id,
            item.target,
            action_label(&item.action)
        );
    }
    for item in &parsed.rented {
        say!(
            "  {}: {}（{}）→ {}",
            item.id,
            item.target,
            item.provider,
            action_label(&item.action)
        );
    }
    for (name, fields) in &parsed.ignored_extension_fields {
        let fields = if fields.is_empty() {
            "欄なし".to_string()
        } else {
            fields.join(", ")
        };
        say!("  拡張 {name} は、この版が知らないので無視します（critical = false）。欄: {fields}");
    }
    if !parsed.ignored_extensions.is_empty() {
        say!("注意: 拡張の本文は読まれません。秘密らしい文字列の検査は、復号した値に対しても行いますが、検査しきれません（分割・言い換え・名前などは見逃します）。家族や子供の名前などの個人情報を書いていないか、目で確かめてください。");
    }
    let today = chrono::Utc::now().date_naive();
    for item in &parsed.owned {
        if let Action::Relax(relax) = &item.action {
            if relax.not_later_than.is_some_and(|d| d < today) {
                say!(
                    "警告: {} の not_later_than（{}）は過去の日付です。発動を待たず、すでに許諾が効いている書き方になります（意図したものか確かめてください）。",
                    item.id,
                    relax.not_later_than.unwrap()
                );
            }
        }
    }
    say!("署名しました（seq {}）。", parsed.seq);
    say!(
        "注意: すでに有効な WILL がある場合、この seq は push しても、見張りが通知してから、いま有効な版の change_cooldown（書かなければ{}日）が過ぎるまで効きません。待ちの長さは、この版でなく旧い版の値で決まります。署名者（author）を変える時は、旧い鍵での ping も要ります。",
        will::DEFAULT_CHANGE_COOLDOWN_DAYS
    );
    if parsed.short {
        say!("注意: {SHORT_NOTICE}。ping・status・tick にも --allow-short が要ります。本番には使わないでください。");
    }
    say!("次: git commit / push。既定ブランチに載った WILL が使われます。");
    say!("注意: 人向けの文に、家族や子供の名前・年齢・学校などを書いていないか、目で確かめてください（機械では見分けられません）。");
    if parsed.human_digest.is_none() {
        say!(
            "ヒント: human_digest = \"{}\" を機械向けの記述に書くと、人向けの文だけを直したときに検出できます。",
            will::human_digest(will::human_text(&body).unwrap_or_default())
        );
    }
    Ok(())
}

/// 署名の前に、秘密らしい文字列を探す。既知の形は署名を断り、乱数らしいだけのものは警告に留める。
fn refuse_secrets(body: &str, parsed: &Will) -> Result<(), CliError> {
    let findings = secrets::scan(body);
    for f in findings.iter().filter(|f| f.severity == Severity::Weak) {
        say!(
            "警告: {} 行目に{}があります。秘密でなければ、このまま署名できます。",
            f.line,
            f.what
        );
    }
    let strong: Vec<String> = findings
        .iter()
        .filter(|f| f.severity == Severity::Strong)
        .map(|f| format!("{} 行目: {}", f.line, f.what))
        .collect();
    // 拡張の本文は読まれないので、復号した値にも検査をかける（それでも検査しきれない）
    let mut strong = strong;
    // author の鍵コメントも、TOML を復号した値で見る（\u005f などのエスケープで書かれた秘密を見逃さない）
    for found in secrets::scan_author_comment(&parsed.author) {
        let text = format!("author の鍵コメント: {}", found.what);
        if found.severity == Severity::Strong {
            strong.push(text);
        } else {
            say!("警告: {text}があります。秘密でなければ、このまま署名できます。");
        }
    }
    for (name, values) in &parsed.ignored_extension_values {
        for found in values.iter().flat_map(|v| secrets::scan_value(v)) {
            let text = format!("拡張 {name} の値: {}", found.what);
            if found.severity == Severity::Strong {
                strong.push(text);
            } else {
                say!("警告: {text}があります。秘密でなければ、このまま署名できます。");
            }
        }
    }
    if strong.is_empty() {
        return Ok(());
    }
    Err(CliError::Other(format!(
        "秘密らしい文字列があるため、署名しません（公開される WILL に、トークン・鍵・メールアドレスは書きません）。\n  {}\n  書き換えて、もう一度 will sign を実行してください。クローン URL は https://github.com/<owner>/<repo> の形にし、連絡先は連絡できる場所の URL にしてください。",
        strong.join("\n  ")
    )))
}

fn action_label(action: &Action) -> &'static str {
    match action {
        Action::Preserve => "保存（preserve）",
        Action::Inherit(_) => "継ぐ（inherit）",
        Action::Publish(_) => "公開（publish）",
        Action::Relax(_) => "緩める（relax）",
        Action::Close(_) => "畳む（close）",
    }
}

pub fn ping(
    platform: &dyn Platform,
    key: Option<PathBuf>,
    allow_short: bool,
) -> Result<(), CliError> {
    // 脈は、いま有効な WILL の author の鍵で署名する（保留中の新しい版の鍵ではない）
    let current = current(platform, allow_short, platform.now())?;
    let text = current.resolved.effective.text.clone();
    let parsed = current.resolved.effective.will.clone();
    let key = keys::resolve(key)?;

    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|e| CliError::Other(format!("乱数が取れません: {e}")))?;
    let nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let claimed = platform.now();
    let payload = pulse::payload(
        &platform.repo_id(),
        &pulse::fingerprint(text.as_bytes()),
        claimed,
        &nonce,
    );
    let signature = keys::sign(&key, sig::NAMESPACE_PING, payload.as_bytes())?;
    if !sig::verify(
        &parsed.author,
        sig::NAMESPACE_PING,
        payload.as_bytes(),
        &signature,
    ) {
        return Err(CliError::Signature(
            "この鍵の脈は WILL の author と一致せず無効になるため、送りません".into(),
        ));
    }

    say!("行き先: {}", platform.describe());
    let posted = platform.post_pulse(&format!("{payload}{signature}"))?;
    if !pulse::within_skew(claimed, posted.created_at) {
        return Err(CliError::Other(format!(
            "脈を送りましたが、手元の時計がサーバーと10分以上ずれているため無効です（サーバーの時刻 {}）。時計を合わせてもう一度送ってください",
            time(posted.created_at)
        )));
    }
    say!(
        "脈を送りました（Issue #{} のコメント、サーバーの時刻 {}）。",
        posted.issue,
        time(posted.created_at)
    );
    if let Some(pending) = &current.resolved.pending {
        say!(
            "保留中の WILL の新しい版（seq {}）があります。`will status` で、いつ効くかを確かめてください。心当たりが無ければ、旧い内容のまま seq を上げて署名し直し、push してください",
            pending.version.will.seq
        );
    }
    Ok(())
}

/// 作成の後に編集された通知がこれを超えたら、通知の開き直しを続けず、不明にする（連投を避ける）。
const MAX_EDITED_NOTICES: usize = 3;

/// 履歴・通知・脈から決めた、いまの WILL。
struct Current {
    resolved: Resolved,
    notices: Vec<ChangeNotice>,
    comments: Vec<Comment>,
}

fn blocked(reason: Blocked) -> CliError {
    match reason {
        Blocked::Tip(will::WillError::Unreadable(m)) => CliError::Uninterpretable(m),
        Blocked::Tip(will::WillError::BadSignature(m)) => CliError::Signature(m),
        Blocked::TipAbsent => CliError::Unavailable(Blocked::TipAbsent.describe()),
        other => CliError::History(other.describe()),
    }
}

fn current(
    platform: &dyn Platform,
    allow_short: bool,
    now: DateTime<Utc>,
) -> Result<Current, CliError> {
    let history = platform.will_history()?;
    let notices = platform.change_notices()?;
    let comments = platform.pulses()?;
    let repo = platform.repo_id();
    // 作成の後に編集された通知は、待ちの起点にも書き換えの検出にも数えない
    let (notices, edited): (Vec<_>, Vec<_>) = notices.into_iter().partition(|n| !n.edited);
    if edited.len() > MAX_EDITED_NOTICES {
        return Err(CliError::History(format!(
            "編集された変更の通知の Issue が {} 件あります（{MAX_EDITED_NOTICES} 件まで）。通知を書き換えて待ちの起点をずらそうとしている疑いがあるため、これ以上は通知を開かず、不明として扱い、何も実行しません。リポジトリの書き込み権限と、Issue の編集履歴を確かめてください",
            edited.len()
        )));
    }
    let known: Vec<_> = notices.iter().map(|n| n.notice.clone()).collect();
    let mut resolved = history::resolve(&history, &known, now, allow_short, &|w| {
        pulse::check(&comments, &w.author, &repo).accepted
    })
    .map_err(blocked)?;
    resolved.anomalies.extend(
        edited
            .iter()
            .map(|n| history::Anomaly::NoticeEdited { number: n.number }),
    );
    Ok(Current {
        resolved,
        notices,
        comments,
    })
}

struct Judged {
    will: Will,
    resolved: Resolved,
    notices: Vec<ChangeNotice>,
    checked: Checked,
    warnings: Warnings,
    state: State,
    now: DateTime<Utc>,
    text: String,
}

fn judge(
    platform: &dyn Platform,
    allow_short: bool,
    as_of: Option<DateTime<Utc>>,
) -> Result<Judged, CliError> {
    let now = as_of.unwrap_or_else(|| platform.now());
    let Current {
        resolved,
        notices,
        comments,
    } = current(platform, allow_short, now)?;
    let parsed = resolved.effective.will.clone();
    let text = resolved.tip_text.clone();
    let checked = pulse::check(&comments, &parsed.author, &platform.repo_id());
    let warnings = platform.warnings()?;
    let opened: Vec<DateTime<Utc>> = warnings.open.iter().map(|w| w.opened_at).collect();
    let state = evaluate(
        parsed.warn_after,
        parsed.grace,
        &checked.accepted,
        &opened,
        now,
    );
    Ok(Judged {
        will: parsed,
        resolved,
        notices,
        checked,
        warnings,
        state,
        now,
        text,
    })
}

impl Judged {
    /// その猶予の起点になっている警告の Issue の番号。
    fn number(&self, warned: Warned) -> Option<u64> {
        self.warnings
            .open
            .iter()
            .find(|w| w.opened_at == warned.opened_at)
            .map(|w| w.number)
    }
}

fn report(judged: &Judged, as_of: bool) -> String {
    let Judged {
        will,
        checked,
        state,
        now,
        ..
    } = judged;
    let mut lines = Vec::new();
    if as_of {
        lines.push(format!(
            "（as-of）{} の時点で、このあと脈がないとした計算です。何も書き込みません。",
            time(*now)
        ));
    }
    let last_line = |last: DateTime<Utc>| {
        format!(
            "  最後の有効な脈（サーバーの時刻）: {}（{}前）",
            time(last),
            span((*now - last).max(TimeDelta::zero()))
        )
    };
    let issue_line = |warned: Warned| {
        let number = judged
            .number(warned)
            .map_or_else(String::new, |n| format!(" #{n}"));
        format!("  警告の Issue{number}（作成 {}）", time(warned.opened_at))
    };
    match *state {
        State::Alive { last, warn_at } => {
            lines.push("状態: 脈あり".to_string());
            lines.push(last_line(last));
            lines.push(format!(
                "  脈がなければ {} に警告の状態になります",
                time(warn_at)
            ));
        }
        State::Warning {
            last,
            warn_at,
            warned,
        } => {
            lines.push("状態: 警告".to_string());
            lines.push(last_line(last));
            lines.push(format!("  {} から警告の状態です", time(warn_at)));
            match warned {
                Some(warned) => {
                    lines.push(issue_line(warned));
                    lines.push(format!(
                        "  脈がなければ {} 以降に発動（予行）になります",
                        time(warned.trigger_at)
                    ));
                }
                None => {
                    lines.push(
                        "  警告の Issue はまだありません。猶予は、見張りが Issue を開いた時刻から数えます"
                            .to_string(),
                    );
                    if let Some(at) = warn_at.checked_add_signed(will.grace).filter(|_| as_of) {
                        lines.push(format!(
                            "  仮に見張りが {} に開いていれば、{} 以降に発動（予行）です（この時点では{}）",
                            time(warn_at),
                            time(at),
                            if *now >= at {
                                "発動（予行）の見込み"
                            } else {
                                "猶予の中"
                            }
                        ));
                    }
                }
            }
        }
        State::Triggered { last, warned, .. } => {
            lines.push("状態: 発動（予行）".to_string());
            lines.push(last_line(last));
            lines.push(issue_line(warned));
            lines.push(format!("  {} に猶予が切れました", time(warned.trigger_at)));
            lines.push(
                "  予行です。何も消さず、渡さず、公開していません。脈を送れば戻ります".to_string(),
            );
        }
        State::Unknown => {
            lines.push("状態: 不明（有効な脈がまだありません。何もしません）".to_string());
        }
    }
    lines.push(format!(
        "  期間: 警告まで {} / その後の猶予 {}",
        period(will.warn_after),
        period(will.grace)
    ));
    if will.short {
        lines.push(format!("  注意: {SHORT_NOTICE}"));
    }
    lines.push(format!("  WILL: seq {}、署名 有効", will.seq));
    lines.extend(change_lines(&judged.resolved, *now));
    let r = checked.rejected;
    if r.total() > 0 {
        lines.push(format!(
            "  数えなかった脈: {} 件（編集 {} / 形式 {} / 署名 {} / 別のリポ {} / 時刻ずれ {} / 重複 {}）",
            r.total(),
            r.edited,
            r.malformed,
            r.bad_signature,
            r.other_repo,
            r.skewed,
            r.replayed
        ));
    }
    lines.join("\n") + "\n"
}

/// 保留中の新しい版と、履歴の警告の表示。
fn change_lines(resolved: &Resolved, now: DateTime<Utc>) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(pending) = &resolved.pending {
        for line in pending.describe(now) {
            lines.push(format!("  {line}"));
        }
        lines.extend(diff_lines(pending).into_iter().map(|l| format!("  {l}")));
    }
    for anomaly in &resolved.anomalies {
        lines.push(format!("  注意: {}", anomaly.describe()));
    }
    lines
}

fn diff_lines(pending: &Pending) -> Vec<String> {
    let mut lines = Vec::new();
    let changes = pending.diff.lines();
    if changes.is_empty() {
        lines.push("差分: 機械向けの記述に、行き先・継ぐ人・期間・止血の変更はありません".into());
    } else {
        lines.push("差分（旧い版 → 新しい版）:".into());
        lines.extend(changes.into_iter().map(|l| format!("  - {l}")));
    }
    if pending.human_changed {
        lines.push("人向けの文も変わっています（人向けの文は実行に使われません）".into());
    }
    lines
}

pub fn status(
    platform: &dyn Platform,
    allow_short: bool,
    as_of: Option<DateTime<Utc>>,
) -> Result<(), CliError> {
    say!("行き先: {}", platform.describe());
    let judged = judge(platform, allow_short, as_of).inspect_err(|_| say!("状態: 不明"))?;
    say_raw!("{}", report(&judged, as_of.is_some()));
    match platform.watch() {
        Some(watch) => match watch.last_run {
            Some(run) => say!(
                "  見張り: 最後の実行 {} 分前（{}）",
                (platform.now() - run).num_minutes().max(0),
                watch.state
            ),
            None => say!("  見張り: まだ実行されていません（{}）", watch.state),
        },
        None => say!("  見張り: 未取得"),
    }
    let local = root().join("WILL");
    if std::fs::read_to_string(local).is_ok_and(|t| t != judged.text) {
        say!("  注意: 手元の WILL は既定ブランチの WILL と違います（判定は既定ブランチの履歴から決めた、有効な版）");
    }
    Ok(())
}

fn warning_body(platform: &dyn Platform, will: &Will, last: DateTime<Utc>) -> String {
    let short = if will.short {
        format!("\n**{SHORT_NOTICE}。**\n")
    } else {
        String::new()
    };
    format!(
        "{WARNING_MARKER}\n@{owner}\n{short}\n\
         will の見張り（試作）からの警告です。有効な脈が {warn_after} 以上ありません。\n\n\
         - 最後の有効な脈（サーバーの時刻）: {last}\n\
         - この Issue の作成から {grace} のあいだ脈がなければ、「発動（予行）」をここに記録します\n\
         - 止めるには `will ping` で脈を送ってください。次の見張りがこの Issue を閉じます\n\
         - この Issue を手で閉じても脈にはなりません。見張りは新しい警告を開き、猶予を数え直します\n\n\
         予行だけです。何も消さず、誰にも渡さず、何も公開しません。\n",
        owner = platform.owner(),
        warn_after = period(will.warn_after),
        grace = period(will.grace),
        last = time(last),
    )
}

fn trigger_body(will: &Will, warned: Warned) -> String {
    let short = if will.short {
        format!("\n**{SHORT_NOTICE}。**\n")
    } else {
        String::new()
    };
    // 字下げのコードにして、中の文字が Markdown や呼び出しとして働かないようにする
    let plan: String = Plan::from_will(will)
        .describe()
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect();
    format!(
        "{TRIGGER_MARKER}\n{short}\n**発動（予行）** の記録です。猶予は {} に切れました（seq {}）。\n\
         何も実行していません。`will ping` で脈を送れば戻ります。\n\n{plan}",
        time(warned.trigger_at),
        will.seq,
    )
}

/// 状態に合わせて、警告の Issue と発動（予行）の記録をそろえる。何度呼んでも増えない。
/// 書くのは警告の Issue を開く・閉じる・記録をコメントする、の3つだけ。
fn act(platform: &dyn Platform, judged: &Judged, lines: &mut String) -> Result<(), CliError> {
    let (last, warn_at) = match judged.state {
        // 起点が無いときは、閉じもしない
        State::Unknown => return Ok(()),
        State::Alive { last, warn_at }
        | State::Warning { last, warn_at, .. }
        | State::Triggered { last, warn_at, .. } => (last, warn_at),
    };
    let alive = matches!(judged.state, State::Alive { .. });
    let opening = matches!(judged.state, State::Warning { warned: None, .. });
    let recording = match judged.state {
        State::Triggered { warned, .. } => Some(warned),
        _ => None,
    };
    // 脈が戻ったら全部、途絶の中では、いまの途絶より前の古い警告を閉じる
    let stale: Vec<u64> = judged
        .warnings
        .open
        .iter()
        .filter(|w| alive || !is_current_warning(w.opened_at, last, warn_at))
        .map(|w| w.number)
        .collect();
    if stale.is_empty() && !opening && recording.is_none() {
        return Ok(());
    }
    if let Err(reason) = platform.may_record() {
        lines.push_str(&format!("  {reason}\n"));
        return Ok(());
    }
    platform.ensure_watcher()?;
    for number in stale {
        platform.close_warning(number)?;
        let why = if alive {
            "脈があるので、"
        } else {
            "いまの途絶より前の"
        };
        lines.push_str(&format!("  {why}警告の Issue #{number} を閉じました\n"));
    }
    if opening {
        if let Some(number) = judged.warnings.foreign {
            return Err(CliError::Other(format!(
                "Issue #{number} は警告の目印がありますが、見張りが作ったものではありません。増やさないように、新しい警告は開きません（その Issue を閉じてください）"
            )));
        }
        let warning = platform.open_warning(&warning_body(platform, &judged.will, last))?;
        lines.push_str(&format!(
            "  警告の Issue #{} を開きました。猶予は {} から {} です\n",
            warning.number,
            time(warning.opened_at),
            period(judged.will.grace)
        ));
    }
    if let Some((warned, number)) = recording.and_then(|w| Some((w, judged.number(w)?))) {
        if platform.trigger_recorded(number)? {
            lines.push_str(&format!(
                "  発動（予行）は Issue #{number} に記録済みです\n"
            ));
        } else {
            platform.record_trigger(number, &trigger_body(&judged.will, warned))?;
            lines.push_str(&format!(
                "  発動（予行）を Issue #{number} に記録しました\n"
            ));
        }
    }
    Ok(())
}

/// 通知の Issue の本文。差分は字下げのコードにして、中の文字が Markdown や @ の呼び出しとして働かないようにする。
fn change_body(platform: &dyn Platform, judged: &Judged, pending: &Pending) -> String {
    let now = judged.now;
    let mut detail: Vec<String> = pending.describe(now);
    detail.extend(diff_lines(pending));
    for anomaly in &judged.resolved.anomalies {
        detail.push(format!("注意: {}", anomaly.describe()));
    }
    let code: String = crate::output::sanitize(&detail.join("\n"))
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect();
    format!(
        "@{owner}\n\nwill の見張り（試作）からの通知です。`WILL` の新しい版（seq {seq}）が見つかりました。\n\n\
         - 新しい版は、この Issue を開いた時刻（サーバーの記録）から、**旧い版の** `change_cooldown`（{cooldown}）が過ぎるまで効きません。その間は旧い版で判定します\n\
         - 心当たりが無ければ、リポジトリへの push 権限と署名の鍵を確かめ、旧い内容のまま seq を上げて署名し直して push してください\n\
         - この Issue を閉じても、待ちは短くなりません\n\
         - 取り消しは、この版が有効になる前にだけ効きます。有効になった後は、旧い鍵の取り消しは通りません\n\n\
         予行だけです。何も消さず、誰にも渡さず、何も公開しません。\n\n{code}",
        owner = platform.owner(),
        seq = pending.version.will.seq,
        cooldown = period(pending.cooldown),
    )
}

/// WILL の変更の通知を、そろえる。何度呼んでも、同じ版に2つ目は開かない。
/// 書くのは、通知の Issue を開く・閉じるだけ。
fn act_changes(
    platform: &dyn Platform,
    judged: &Judged,
    lines: &mut String,
) -> Result<(), CliError> {
    let resolved = &judged.resolved;
    let noticed = |seq: u64, digest: &str| {
        judged
            .notices
            .iter()
            .any(|n| n.notice.seq == seq && n.notice.digest == digest)
    };
    let opening = resolved
        .pending
        .as_ref()
        .filter(|p| !noticed(p.version.will.seq, &p.version.digest));
    // 取り消しとして有効になった版にも、時刻の根拠として通知を1件残す（取り消しの時刻を固定する）
    let recording = resolved
        .unrecorded
        .as_ref()
        .filter(|v| !noticed(v.will.seq, &v.digest));
    let keep: Vec<(u64, &str)> = resolved
        .pending
        .iter()
        .map(|p| (p.version.will.seq, p.version.digest.as_str()))
        .chain(
            resolved
                .unrecorded
                .iter()
                .map(|v| (v.will.seq, v.digest.as_str())),
        )
        .collect();
    let stale: Vec<u64> = judged
        .notices
        .iter()
        .filter(|n| n.open && !keep.contains(&(n.notice.seq, n.notice.digest.as_str())))
        .map(|n| n.number)
        .collect();
    if opening.is_none() && recording.is_none() && stale.is_empty() {
        return Ok(());
    }
    if let Err(reason) = platform.may_record() {
        lines.push_str(&format!("  {reason}\n"));
        return Ok(());
    }
    platform.ensure_watcher()?;
    for number in stale {
        platform.close_change_notice(number)?;
        lines.push_str(&format!("  変更の通知の Issue #{number} を閉じました\n"));
    }
    if let Some(pending) = opening {
        let body = change_body(platform, judged, pending);
        let notice = platform.open_change_notice(
            pending.version.will.seq,
            &pending.version.digest,
            &body,
        )?;
        lines.push_str(&format!(
            "  WILL の新しい版（seq {}）の通知を Issue #{} に開きました。待ちは {} から {} です\n",
            pending.version.will.seq,
            notice.number,
            time(notice.notice.opened_at),
            period(pending.cooldown)
        ));
    }
    if let Some(version) = recording {
        let body = format!(
            "@{owner}\n\nwill の見張り（試作）からの通知です。`WILL` の seq {seq} は、いま有効な版と実質の中身が同じ、同じ鍵で署名された版（取り消し）です。\n\n\
             - これより前の保留の版は、この Issue を開いた時刻までに効いていなければ、置き換えられて効きません（取り消しの時刻の記録です）\n\
             - この Issue を閉じても、記録は残ります\n\n\
             予行だけです。何も消さず、誰にも渡さず、何も公開しません。\n",
            owner = platform.owner(),
            seq = version.will.seq,
        );
        let notice = platform.open_change_notice(version.will.seq, &version.digest, &body)?;
        lines.push_str(&format!(
            "  WILL の取り消し（seq {}）を Issue #{} に記録しました\n",
            version.will.seq, notice.number
        ));
    }
    Ok(())
}

fn summarize(text: &str) -> Result<(), CliError> {
    let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY").map(PathBuf::from) else {
        return Ok(());
    };
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)
        .and_then(|mut f| {
            // 字下げのコードは、中身に何が書かれていても抜け出せない
            writeln!(f, "### will tick\n")?;
            crate::output::sanitize(text)
                .lines()
                .try_for_each(|line| writeln!(f, "    {line}"))
        })
        .map_err(io(&path))
}

/// 見張りの中で動く。状態を毎回計算し、警告と発動（予行）の記録だけを書く。
/// `as_of` があるときは計算して表示するだけで、何も書き込まない。
pub fn tick(
    platform: &dyn Platform,
    allow_short: bool,
    as_of: Option<DateTime<Utc>>,
) -> Result<(), CliError> {
    let judged = match judge(platform, allow_short, as_of) {
        Ok(judged) => judged,
        Err(e) => {
            summarize(&format!("状態: 不明（何もしません）\n  {e}\n"))?;
            say!("状態: 不明（何もしません）");
            return Err(e);
        }
    };
    let mut text = report(&judged, as_of.is_some());
    let acted = match as_of {
        Some(_) => Ok(()),
        None => {
            // 片方が失敗しても、もう片方は書く（通知が警告を止めない）
            let warned = act(platform, &judged, &mut text);
            let changed = act_changes(platform, &judged, &mut text);
            warned.and(changed)
        }
    };
    if let Err(e) = &acted {
        text.push_str(&format!("  書き込みを中断しました: {e}\n"));
    }
    say_raw!("{text}");
    summarize(&text)?;
    acted
}

/// 予行だけ。実行する処理はこのバイナリに含まれない。
pub fn dry_run(platform: &dyn Platform, allow_short: bool) -> Result<(), CliError> {
    dry_run_with(platform, allow_short, &SystemRunner)
}

/// 外のコマンド（git・gh・gitleaks）を差し替えられる版。試験で使う。
pub fn dry_run_with(
    platform: &dyn Platform,
    allow_short: bool,
    runner: &dyn Runner,
) -> Result<(), CliError> {
    let now = platform.now();
    let resolved = current(platform, allow_short, now)?.resolved;
    let parsed = resolved.effective.will.clone();
    say!(
        "対象の WILL: {} の seq {}\n",
        platform.describe(),
        parsed.seq
    );
    let notes = change_lines(&resolved, now);
    if !notes.is_empty() {
        say!("WILL の履歴について:");
        say_raw!("{}\n", notes.join("\n"));
    }
    // 手元の checkout は、対象が「いま開いているリポジトリ」の時だけ読む
    let evidence = Inspector {
        runner,
        cwd: std::env::current_dir().ok(),
    }
    .gather(&parsed);
    say_raw!("{}", Plan::from_will(&parsed).describe_with(&evidence));
    Ok(())
}
