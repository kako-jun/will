//! WILL ファイルの厳格な読み取り。解釈できないものが一つでもあれば全体を拒む。

use chrono::TimeDelta;
use serde::Deserialize;

use crate::sig;

const FENCE_OPEN: &str = "```will";
const FENCE_CLOSE: &str = "```";
const FORMAT: &str = "will/0";
const MAX_DAYS: i64 = 36_500;
/// 分単位はテスト用。1日を超える期間は日数で書く。
const MAX_MINUTES: i64 = 1_440;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WillError {
    /// 機械向けの記述が解釈できない。
    Unreadable(String),
    /// 署名が無い、または検証できない。
    BadSignature(String),
}

#[derive(Debug, Clone)]
pub struct Will {
    pub seq: u64,
    pub author: String,
    pub warn_after: TimeDelta,
    pub grace: TimeDelta,
    /// 分単位の短い期間（テスト用）を含む。
    pub short: bool,
    pub owned: Vec<Owned>,
}

#[derive(Debug, Clone)]
pub struct Owned {
    pub id: String,
    /// `github.com/<owner>/<repo>`
    pub target: String,
    pub action: Action,
}

/// 行き先。この版が解釈できるのは保存だけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Preserve,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    format: String,
    seq: u64,
    author: String,
    pulse: RawPulse,
    #[serde(default)]
    owned: Vec<RawOwned>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPulse {
    warn_after: String,
    grace: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOwned {
    id: String,
    kind: String,
    #[serde(rename = "ref")]
    target: String,
    action: String,
}

/// 署名つきの WILL を読む。解釈と署名の両方が通ったものだけを返す。
pub fn load(text: &str) -> Result<Will, WillError> {
    load_with(text, false)
}

/// `allow_short` は、分単位の短い期間（テスト用）を読むことを呼ぶ側が明示した時だけ真にする。
pub fn load_with(text: &str, allow_short: bool) -> Result<Will, WillError> {
    require_lf(text)?;
    let (signed, signature) = sig::split(text).ok_or_else(|| {
        WillError::BadSignature("署名がありません（または署名の後に文字があります）".into())
    })?;
    let will = parse_unsigned_with(signed, allow_short)?;
    if !sig::verify(
        &will.author,
        sig::NAMESPACE_FILE,
        signed.as_bytes(),
        signature,
    ) {
        return Err(WillError::BadSignature(
            "署名が author の鍵で検証できません".into(),
        ));
    }
    Ok(will)
}

/// 署名の部分を除いた本文を読む（`sign` が署名の前に使う）。
pub fn parse_unsigned(document: &str) -> Result<Will, WillError> {
    parse_unsigned_with(document, false)
}

pub fn parse_unsigned_with(document: &str, allow_short: bool) -> Result<Will, WillError> {
    require_lf(document)?;
    let block = machine_block(document).map_err(WillError::Unreadable)?;
    let raw: Raw = toml::from_str(&block).map_err(|e| {
        WillError::Unreadable(format!(
            "機械向けの記述を解釈できません（この版が知らないキーや節を含みます）:\n{e}"
        ))
    })?;
    convert(raw, allow_short).map_err(WillError::Unreadable)
}

/// 署名はバイト列に対するもの。git などが改行を変えると壊れるので、LF 以外は署名もせず読みもしない。
fn require_lf(text: &str) -> Result<(), WillError> {
    if text.contains('\r') {
        return Err(WillError::Unreadable(
            "改行は LF だけです（CR が含まれています）。LF に直して署名し直してください。git が変換する場合は .gitattributes に `WILL text eol=lf` を書きます".into(),
        ));
    }
    Ok(())
}

fn machine_block(document: &str) -> Result<String, String> {
    let lines: Vec<&str> = document.lines().collect();
    let opens: Vec<usize> = (0..lines.len())
        .filter(|&i| looks_like_will_fence(lines[i]))
        .collect();
    let open = match opens.as_slice() {
        &[open] if lines[open].trim_end() == FENCE_OPEN => open,
        _ => {
            return Err(format!(
                "機械向けの記述は、行の先頭から ```will とだけ書いた囲み1つだけにします（will の囲みに見える行が {} 個あります）",
                opens.len()
            ))
        }
    };
    let close = (open + 1..lines.len())
        .find(|&i| lines[i].trim_end() == FENCE_CLOSE)
        .ok_or("```will の囲みが閉じていません")?;
    if lines[close + 1..].iter().any(|l| !l.trim().is_empty()) {
        return Err("機械向けの記述の後には、署名以外を書けません".into());
    }
    Ok(lines[open + 1..close].join("\n"))
}

/// 人が「will の囲み」と読みうる行。字下げ、``` と ~~~、大文字、後ろの語を含む。
/// どれが本物か紛らわしい書き方は、全体を拒むために数える。
fn looks_like_will_fence(line: &str) -> bool {
    let line = line.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let Some(marker) = ['`', '~']
        .into_iter()
        .find(|&m| line.starts_with(&String::from_iter([m; 3])))
    else {
        return false;
    };
    let info = line.trim_start_matches(marker).trim_start();
    info.get(..4)
        .is_some_and(|word| word.eq_ignore_ascii_case("will"))
}

fn convert(raw: Raw, allow_short: bool) -> Result<Will, String> {
    if raw.format != FORMAT {
        return Err(format!(
            "format = {:?} は知らない版です（使えるのは {FORMAT}）",
            raw.format
        ));
    }
    if raw.seq == 0 {
        return Err("seq は 1 以上です".into());
    }
    if sig::parse_ed25519(&raw.author).is_none() {
        return Err("author は ssh-ed25519 の公開鍵です".into());
    }
    let (warn_after, short_warn) = period("warn_after", &raw.pulse.warn_after, allow_short)?;
    let (grace, short_grace) = period("grace", &raw.pulse.grace, allow_short)?;

    let mut owned: Vec<Owned> = Vec::with_capacity(raw.owned.len());
    for item in raw.owned {
        if !is_name(&item.id) {
            return Err(format!("id = {:?} は英数字と - _ . だけです", item.id));
        }
        if owned.iter().any(|o| o.id == item.id) {
            return Err(format!("id = {:?} が重複しています", item.id));
        }
        let id = &item.id;
        if item.kind != "github-repo" {
            return Err(format!(
                "対象 {id:?}: kind = {:?} は知らない種類です（この版で使えるのは github-repo）",
                item.kind
            ));
        }
        let valid_ref = item
            .target
            .strip_prefix("github.com/")
            .and_then(|path| path.split_once('/'))
            .is_some_and(|(owner, repo)| is_name(owner) && is_name(repo));
        if !valid_ref {
            return Err(format!(
                "対象 {id:?}: ref は github.com/<owner>/<repo> の形です"
            ));
        }
        let action = match item.action.as_str() {
            "preserve" => Action::Preserve,
            other => {
                return Err(format!(
                    "対象 {id:?}: action = {other:?} は解釈できません（この版で使えるのは preserve だけ）"
                ))
            }
        };
        owned.push(Owned {
            id: item.id,
            target: item.target,
            action,
        });
    }

    Ok(Will {
        seq: raw.seq,
        author: raw.author.trim().to_string(),
        warn_after,
        grace,
        short: short_warn || short_grace,
        owned,
    })
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// 期間は `30d` のような日数。`15m` のような分は、許可された時だけ読む。
/// 戻り値の真偽は、分単位だったかどうか。
fn period(name: &str, value: &str, allow_short: bool) -> Result<(TimeDelta, bool), String> {
    let number = |suffix: char, max: i64| {
        value
            .strip_suffix(suffix)
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<i64>().ok())
            .filter(|n| (1..=max).contains(n))
    };
    if let Some(n) = number('d', MAX_DAYS) {
        return Ok((TimeDelta::days(n), false));
    }
    match number('m', MAX_MINUTES) {
        Some(n) if allow_short => Ok((TimeDelta::minutes(n), true)),
        Some(_) => Err(format!(
            "{name} = {value:?} は分単位の短い期間（テスト用）です。--allow-short を付けた時だけ読みます"
        )),
        None => Err(format!(
            "{name} = {value:?} は \"30d\" の形の日数（1d 以上）です"
        )),
    }
}
