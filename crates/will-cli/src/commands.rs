use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::{DateTime, TimeDelta, Utc};
use will_core::eval::{evaluate, State};
use will_core::plan::Plan;
use will_core::pulse::{self, Checked};
use will_core::sig;
use will_core::will::{self, Will};

use crate::error::CliError;
use crate::keys;
use crate::platform::{Platform, WORKFLOW_FILE};

const WORKFLOW: &str = include_str!("../../../templates/will.yml");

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

    println!("行き先: {}", platform.describe());
    if create_new(&will_path, &template(&author, repo))? {
        println!("WILL を作りました（署名はまだです）。");
    } else {
        println!("WILL は既にあるので、変えていません。");
    }
    println!("  鍵: {}（ssh-ed25519）", key.display());
    if create_new(&workflow_path, WORKFLOW)? {
        println!(
            "  見張り: .github/workflows/{WORKFLOW_FILE} を作りました（毎時 will tick を動かします）"
        );
    } else {
        println!("  見張り: .github/workflows/{WORKFLOW_FILE} は既にあるので、変えていません");
    }
    keys::remember(&key)?;
    let issue = platform.ensure_pulse_issue()?;
    println!(
        "  脈の Issue: 「will: pulse」{}（#{}）",
        if issue.created {
            "を作りました"
        } else {
            "は既にあります"
        },
        issue.number
    );
    println!("次: WILL を確かめて `will sign`、git commit / push、そして `will ping`");
    Ok(())
}

pub fn sign(key: Option<PathBuf>) -> Result<(), CliError> {
    let path = root().join("WILL");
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
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, &signed)
        .and_then(|_| std::fs::rename(&temporary, &path))
        .map_err(io(&path))?;

    println!(
        "WILL を読みました: 持ち物 {} 件（保存 {}）",
        parsed.owned.len(),
        parsed.owned.len()
    );
    println!("署名しました（seq {}）。", parsed.seq);
    println!("次: git commit / push。既定ブランチに載った WILL が使われます。");
    println!("注意: この版は WILL の中の秘密らしい文字列を検査しません。公開リポでは目で確かめてください。");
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
    let payload = pulse::payload(&pulse::fingerprint(text.as_bytes()), claimed, &nonce);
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

    let posted = platform.post_pulse(&format!("{payload}{signature}"))?;
    println!("行き先: {}", platform.describe());
    if !pulse::within_skew(claimed, posted.created_at) {
        return Err(CliError::Other(format!(
            "脈を送りましたが、手元の時計がサーバーと10分以上ずれているため無効です（サーバーの時刻 {}）。時計を合わせてもう一度送ってください",
            time(posted.created_at)
        )));
    }
    println!(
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
    let checked = pulse::check(&platform.pulses()?, &parsed.author);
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
            "  数えなかった脈: {} 件（編集 {} / 形式 {} / 署名 {} / 時刻ずれ {} / 重複 {}）",
            r.total(),
            r.edited,
            r.malformed,
            r.bad_signature,
            r.skewed,
            r.replayed
        ));
    }
    lines.join("\n") + "\n"
}

pub fn status(platform: &dyn Platform) -> Result<(), CliError> {
    println!("行き先: {}", platform.describe());
    let judged = judge(platform).inspect_err(|_| println!("状態: 不明"))?;
    print!("{}", report(&judged));
    match platform.watch() {
        Some(watch) => match watch.last_run {
            Some(run) => println!(
                "  見張り: 最後の実行 {} 分前（{}）",
                (judged.now - run).num_minutes().max(0),
                watch.state
            ),
            None => println!("  見張り: まだ実行されていません（{}）", watch.state),
        },
        None => println!("  見張り: 未取得"),
    }
    let local = root().join("WILL");
    if std::fs::read_to_string(local).is_ok_and(|t| t != judged.text) {
        println!("  注意: 手元の WILL は既定ブランチの WILL と違います（判定は既定ブランチの方）");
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
            .and_then(|mut f| write!(f, "### will tick\n\n```text\n{text}```\n"))
            .map_err(io(&path))?;
    }
    match result {
        Ok(_) => {
            print!("{text}");
            Ok(())
        }
        Err(e) => {
            println!("状態: 不明（何もしません）");
            Err(e)
        }
    }
}

/// 予行だけ。実行する処理はこのバイナリに含まれない。
pub fn dry_run(platform: &dyn Platform) -> Result<(), CliError> {
    let text = platform.read_will()?;
    let parsed = will::load(&text)?;
    println!(
        "対象の WILL: {} の seq {}\n",
        platform.describe(),
        parsed.seq
    );
    print!("{}", Plan::from_will(&parsed).describe());
    Ok(())
}
