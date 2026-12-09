use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::{DateTime, TimeDelta, Utc};
use will_core::eval::{evaluate, State};
use will_core::plan::Plan;
use will_core::pulse::{self, Checked};
use will_core::sig;
use will_core::will::{self, Action, Will};

use crate::error::CliError;
use crate::keys;
use crate::platform::{Platform, WORKFLOW_FILE};

const WORKFLOW: &str = include_str!("../../../templates/will.yml");
const UNPINNED: &str = "WILL_REV: \"\"";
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
    format!("{}日 {}時間", d.num_days(), d.num_hours() % 24)
}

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
    format!(
        r#"# WILL

このリポジトリの作者は、更新を続けられなくなったときの扱いをここに書いておきます。

- このリポジトリは消さずに、読めるまま残してください。

```will
format = "will/0"
seq = 1                # 書き換えるたびに増やす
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
    let workflow = WORKFLOW.replacen(UNPINNED, &format!("WILL_REV: \"{BUILD_SHA}\""), 1);
    if create_new(&workflow_path, &workflow)? {
        say!(
            "  見張り: .github/workflows/{WORKFLOW_FILE} を作りました（毎時 will tick を動かします）"
        );
        if BUILD_SHA.is_empty() {
            say!("  注意: この will はビルド元の版が分からないため、WILL_REV が空です。40桁のコミット SHA を書くまで、見張りは失敗します");
        } else {
            say!("  見張りが使う版: kako-jun/will の {BUILD_SHA}");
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

pub fn sign(key: Option<PathBuf>) -> Result<(), CliError> {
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
    let parsed = will::parse_unsigned(&body)?;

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
    will::load(&signed)?;
    replace(&path, &signed, metadata.permissions())?;

    say!("WILL を読みました: 持ち物 {} 件", parsed.owned.len());
    for item in &parsed.owned {
        let action = match item.action {
            Action::Preserve => "保存（preserve）",
        };
        say!("  {}: {} → {action}", item.id, item.target);
    }
    say!("署名しました（seq {}）。", parsed.seq);
    say!("次: git commit / push。既定ブランチに載った WILL が使われます。");
    say!("注意: この版は WILL の中の秘密らしい文字列を検査しません。公開リポでは目で確かめてください。");
    Ok(())
}

pub fn ping(platform: &dyn Platform, key: Option<PathBuf>) -> Result<(), CliError> {
    let text = platform.read_will()?;
    let parsed = will::load(&text)?;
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
    Ok(())
}

struct Judged {
    will: Will,
    checked: Checked,
    state: State,
    now: DateTime<Utc>,
    text: String,
}

fn judge(platform: &dyn Platform) -> Result<Judged, CliError> {
    let text = platform.read_will()?;
    let parsed = will::load(&text)?;
    let checked = pulse::check(&platform.pulses()?, &parsed.author, &platform.repo_id());
    let now = platform.now();
    let state = evaluate(parsed.warn_after, &checked.accepted, now);
    Ok(Judged {
        will: parsed,
        checked,
        state,
        now,
        text,
    })
}

fn report(judged: &Judged) -> String {
    let Judged {
        will,
        checked,
        state,
        now,
        ..
    } = judged;
    let mut lines = Vec::new();
    let last_line = |last: DateTime<Utc>| {
        format!(
            "  最後の有効な脈（サーバーの時刻）: {}（{}前）",
            time(last),
            span((*now - last).max(TimeDelta::zero()))
        )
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
        State::Warning { last, warn_at } => {
            lines.push("状態: 警告".to_string());
            lines.push(last_line(last));
            lines.push(format!("  {} から警告の状態です", time(warn_at)));
            lines.push(
                "  この版は警告の Issue を開かず、誰にも通知しません。発動もしません。".to_string(),
            );
        }
        State::Unknown => {
            lines.push("状態: 不明（有効な脈がまだありません。何もしません）".to_string());
        }
    }
    lines.push(format!(
        "  期間: 警告まで {}日 / その後の猶予 {}日",
        will.warn_after.num_days(),
        will.grace.num_days()
    ));
    lines.push(format!("  WILL: seq {}、署名 有効", will.seq));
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

pub fn status(platform: &dyn Platform) -> Result<(), CliError> {
    say!("行き先: {}", platform.describe());
    let judged = judge(platform).inspect_err(|_| say!("状態: 不明"))?;
    say_raw!("{}", report(&judged));
    match platform.watch() {
        Some(watch) => match watch.last_run {
            Some(run) => say!(
                "  見張り: 最後の実行 {} 分前（{}）",
                (judged.now - run).num_minutes().max(0),
                watch.state
            ),
            None => say!("  見張り: まだ実行されていません（{}）", watch.state),
        },
        None => say!("  見張り: 未取得"),
    }
    let local = root().join("WILL");
    if std::fs::read_to_string(local).is_ok_and(|t| t != judged.text) {
        say!("  注意: 手元の WILL は既定ブランチの WILL と違います（判定は既定ブランチの方）");
    }
    Ok(())
}

/// 見張りの中で動く。この版は読んで計算し、出力とジョブの要約に書くだけ。
pub fn tick(platform: &dyn Platform) -> Result<(), CliError> {
    let result = judge(platform);
    let text = match &result {
        Ok(judged) => report(judged),
        Err(e) => format!("状態: 不明（何もしません）\n  {e}\n"),
    };
    if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY").map(PathBuf::from) {
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)
            .and_then(|mut f| {
                // 字下げのコードは、中身に何が書かれていても抜け出せない
                writeln!(f, "### will tick\n")?;
                crate::output::sanitize(&text)
                    .lines()
                    .try_for_each(|line| writeln!(f, "    {line}"))
            })
            .map_err(io(&path))?;
    }
    match result {
        Ok(_) => {
            say_raw!("{text}");
            Ok(())
        }
        Err(e) => {
            say!("状態: 不明（何もしません）");
            Err(e)
        }
    }
}

/// 予行だけ。実行する処理はこのバイナリに含まれない。
pub fn dry_run(platform: &dyn Platform) -> Result<(), CliError> {
    let text = platform.read_will()?;
    let parsed = will::load(&text)?;
    say!(
        "対象の WILL: {} の seq {}\n",
        platform.describe(),
        parsed.seq
    );
    say_raw!("{}", Plan::from_will(&parsed).describe());
    Ok(())
}
