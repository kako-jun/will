//! WILL ファイルの厳格な読み取り。解釈できないものが一つでもあれば全体を拒む。

use std::collections::{BTreeMap, BTreeSet};

use chrono::{NaiveDate, TimeDelta};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::sig;

const FENCE_OPEN: &str = "```will";
const FENCE_CLOSE: &str = "```";
const FORMAT: &str = "will/0";
const MAX_DAYS: i64 = 36_500;
/// 分単位はテスト用。1日を超える期間は日数で書く。
const MAX_MINUTES: i64 = 1_440;
/// 継ぐ人の候補の上限。
const MAX_HEIRS: usize = 10;
/// WILL 全体（署名を含む）の大きさの上限。これを超えたら、読まずに拒む。
pub const MAX_BYTES: usize = 256 * 1024;
/// `[[owned]]` `[[rented]]` `[[stanch]]` それぞれの件数の上限。
pub const MAX_ITEMS: usize = 200;
/// `[ext.*]` の件数、1件あたりの欄の数と大きさの上限。
pub const MAX_EXT: usize = 32;
pub const MAX_EXT_FIELDS: usize = 16;
pub const MAX_EXT_BYTES: usize = 2048;
const MAX_URL: usize = 200;
const MAX_REF: usize = 253;
const DIGEST_PREFIX: &str = "sha256:";
/// 新しい seq の WILL が効くまでの待ち（`change_cooldown` の既定）。日数。
pub const DEFAULT_CHANGE_COOLDOWN_DAYS: i64 = 14;

/// 借り物の種類（この版が知っているもの）。
const RENTED_KINDS: &[&str] = &["domain", "server", "d1-database", "package-name"];
/// 「緩める」で選べるライセンス。権利を足す方向のものだけ。
const RELAX_LICENSES: &[&str] = &[
    "MIT",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "0BSD",
    "Unlicense",
    "CC0-1.0",
];
/// 止血の `ref` に書けない語（実行役自身の資格・秘密そのものを指す語）。見当で拒む検査で、完全ではない。
/// 大文字小文字と `_` を正規化したうえで、含まれていれば拒む。
const CREDENTIAL_SUBSTRINGS: &[&str] = &[
    "token",
    "secret",
    "credential",
    "password",
    "passwd",
    "apikey",
    "bearer",
    "oauth",
];
/// `-` で区切った語の並びとして含まれていれば拒む（`.` `:` で分けた各部分ごとに見る）。
/// `deploy-keys`（複数形）は通す。`deploy-key` は鍵そのものを指しうるので拒む。
const CREDENTIAL_WORD_RUNS: &[&[&str]] = &[
    &["ghp"],
    &["pat"],
    &["pats"],
    &["jwt"],
    &["cred"],
    &["creds"],
    &["executor"],
    &["api", "key"],
    &["sa", "key"],
    &["deploy", "key"],
    &["private", "key"],
];
/// 部分全体がちょうどこれの時だけ拒む（`my-app-repo` や `myapp` は正当な名前）。
const CREDENTIAL_WHOLE: &[&str] = &[
    "app",
    "apps",
    "self",
    "github-app",
    "gitlab-app",
    "installation-app",
];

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
    /// 新しい seq の WILL が効くまでの待ち。**この WILL が有効な間、次の版に課す待ち**
    /// （新しい版の値ではなく、旧い版の値で決まる）。書かなければ 14 日。
    pub change_cooldown: TimeDelta,
    /// 分単位の短い期間（テスト用）を含む。
    pub short: bool,
    /// 人向けの文の指紋（書かれていれば、読む時に一致を確かめ済み）。
    pub human_digest: Option<String>,
    /// 本人の物。
    pub owned: Vec<Owned>,
    /// 事業者との契約。そのままは相続できない。
    pub rented: Vec<Rented>,
    /// 止血。書かれた順に、課金の停止が先、鍵の無効化が最後。
    pub stanch: Vec<Stanch>,
    /// 遺族の送り先（お願い）。
    pub family: Option<Family>,
    /// `critical = false` で、この版が知らないので無視した拡張。dry-run に必ず出す。
    pub ignored_extensions: Vec<String>,
    /// 無視した拡張の、`critical` 以外の欄の名前（`will sign` が見せる）。
    pub ignored_extension_fields: ExtFields,
    /// 無視した拡張の、TOML を復号した欄名と文字列（配列は連結したものも）。秘密の検査に使う。
    pub ignored_extension_values: ExtFields,
}

/// 拡張の名前と、`critical` 以外の欄の名前。
pub type ExtFields = Vec<(String, Vec<String>)>;

#[derive(Debug, Clone)]
pub struct Owned {
    pub id: String,
    /// `github.com/<owner>/<repo>`
    pub target: String,
    pub action: Action,
    pub burdens: Vec<Burden>,
    /// `requests = ["support-family"]`
    pub requests_support: bool,
}

#[derive(Debug, Clone)]
pub struct Rented {
    pub id: String,
    pub kind: String,
    pub target: String,
    pub provider: String,
    pub action: Action,
    pub burdens: Vec<Burden>,
    pub requests_support: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Burden {
    PersonalData,
    Billing,
    Vulnerabilities,
}

impl Burden {
    pub fn name(self) -> &'static str {
        match self {
            Self::PersonalData => "personal-data",
            Self::Billing => "billing",
            Self::Vulnerabilities => "vulnerabilities",
        }
    }

    /// 継ぐ人に見せる、人の言葉の名前。
    pub fn label(self) -> &'static str {
        match self {
            Self::PersonalData => "利用者の個人情報を預かっている",
            Self::Billing => "課金が続いている",
            Self::Vulnerabilities => "放置すると危ない脆弱性がある",
        }
    }
}

/// 行き先。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Preserve,
    Inherit(Inherit),
    Publish(Publish),
    Relax(Relax),
    Close(Close),
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Preserve => "preserve",
            Self::Inherit(_) => "inherit",
            Self::Publish(_) => "publish",
            Self::Relax(_) => "relax",
            Self::Close(_) => "close",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inherit {
    /// 順位つき。`github:<名前>` の名前の部分。
    pub heirs: Vec<String>,
    pub accept_within: TimeDelta,
    /// 全員が断った時の最後の行き先。
    pub fallback: Fallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    Close,
    Preserve,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Publish {
    /// 最新の中身だけを別の公開リポジトリへ出す。
    Snapshot { to: String },
    /// リポジトリ自体を公開に切り替える（履歴・Issue・PR も見える）。
    Flip,
}

/// 緩める。生前の条件付き許諾（方式 A）だけ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relax {
    pub license: String,
    pub fork_welcome_notice: bool,
    pub not_later_than: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Close {
    pub export_window: TimeDelta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StanchStep {
    StopBilling,
    RevokeKeys,
}

impl StanchStep {
    pub fn name(self) -> &'static str {
        match self {
            Self::StopBilling => "stop-billing",
            Self::RevokeKeys => "revoke-keys",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stanch {
    pub step: StanchStep,
    /// 何を止めるかの参照（`<提供元>:<名前>`）。秘密そのものは書かない。
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Family {
    /// `https://` の送り先だけ。
    pub support_url: String,
    /// 遺族の了解を得た、という本人の宣言。偽りなら表示しない側に倒す。
    pub consented: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    format: String,
    seq: u64,
    author: String,
    human_digest: Option<String>,
    pulse: RawPulse,
    #[serde(default)]
    owned: Vec<RawItem>,
    #[serde(default)]
    rented: Vec<RawItem>,
    #[serde(default)]
    stanch: Vec<RawStanch>,
    family: Option<RawFamily>,
    #[serde(default)]
    ext: BTreeMap<String, toml::Table>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPulse {
    warn_after: String,
    grace: String,
    change_cooldown: Option<String>,
}

/// `[[owned]]` と `[[rented]]` の共通の形。節ごとの必須・禁止は `build_item` が確かめる。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawItem {
    id: String,
    kind: String,
    #[serde(rename = "ref")]
    target: String,
    action: String,
    provider: Option<String>,
    heirs: Option<Vec<String>>,
    accept_within: Option<String>,
    fallback: Option<String>,
    burdens: Option<Vec<String>>,
    requests: Option<Vec<String>>,
    publish: Option<RawPublish>,
    relax: Option<RawRelax>,
    close: Option<RawClose>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPublish {
    mode: Option<String>,
    to: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRelax {
    mode: String,
    license: String,
    scope: Option<String>,
    notice: Option<String>,
    not_later_than: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawClose {
    export_window: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStanch {
    step: String,
    when: String,
    #[serde(rename = "ref")]
    target: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFamily {
    support_url: String,
    consented: bool,
}

/// 署名つきの WILL を読む。解釈と署名の両方が通ったものだけを返す。
pub fn load(text: &str) -> Result<Will, WillError> {
    load_with(text, false)
}

/// `allow_short` は、分単位の短い期間（テスト用）を読むことを呼ぶ側が明示した時だけ真にする。
pub fn load_with(text: &str, allow_short: bool) -> Result<Will, WillError> {
    check_size(text)?;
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
    check_size(document)?;
    require_lf(document)?;
    let (human, block) = split_human_and_machine(document).map_err(WillError::Unreadable)?;
    let table: toml::Table = toml::from_str(&block)
        .map_err(|e| WillError::Unreadable(format!("機械向けの記述を解釈できません:\n{e}")))?;
    // 知らない版は、中身を読む前に全体を拒む（版が違えば、他のキーの意味も違いうる）
    match table.get("format") {
        Some(toml::Value::String(f)) if f == FORMAT => {}
        Some(toml::Value::String(f)) => {
            return Err(WillError::Unreadable(format!(
                "format = {f:?} は知らない版です（使えるのは {FORMAT}）"
            )))
        }
        _ => {
            return Err(WillError::Unreadable(
                "format がありません（または文字列ではありません）".into(),
            ))
        }
    }
    let raw: Raw = table.try_into().map_err(|e| {
        WillError::Unreadable(format!(
            "機械向けの記述を解釈できません（この版が知らないキーや節を含みます）:\n{e}"
        ))
    })?;
    let will = convert(raw, allow_short).map_err(WillError::Unreadable)?;
    if let Some(written) = &will.human_digest {
        let actual = human_digest(human);
        if *written != actual {
            return Err(WillError::Unreadable(format!(
                "human_digest が人向けの文と一致しません。人向けの文を直したなら、機械向けの記述を見直したうえで human_digest = \"{actual}\" に書き換えてください（書かれているのは {written:?}）"
            )));
        }
    }
    Ok(will)
}

/// 人向けの文の指紋。`human_text` の全バイトの SHA-256 を `sha256:<小文字16進>` で表す。
pub fn human_digest(human_text: &str) -> String {
    let hash = Sha256::digest(human_text.as_bytes());
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    format!("{DIGEST_PREFIX}{hex}")
}

/// 署名や中身の検証をせずに、機械向けの記述の `format` の文字列だけを読む。
/// 履歴の中の「読めなかった版」が、知らない版の書式なのかを見分けるために使う。
pub fn peek_format(text: &str) -> Option<String> {
    if text.len() > MAX_BYTES || text.contains('\r') {
        return None;
    }
    let (signed, _) = sig::split(text).unwrap_or((text, ""));
    let (_, block) = split_human_and_machine(signed).ok()?;
    let table: toml::Table = toml::from_str(&block).ok()?;
    match table.get("format") {
        Some(toml::Value::String(f)) => Some(f.clone()),
        _ => None,
    }
}

/// 人向けの文（```will の囲みより前の全部）を返す。囲みが正しく1つでなければ `None`。
pub fn human_text(document: &str) -> Option<&str> {
    split_human_and_machine(document).ok().map(|(h, _)| h)
}

/// 大きすぎる入力は、構文を読む前に拒む（件数・長さで時間と記憶を使わせない）。
fn check_size(text: &str) -> Result<(), WillError> {
    if text.len() > MAX_BYTES {
        return Err(WillError::Unreadable(format!(
            "WILL が大きすぎます（{} バイト。上限は {MAX_BYTES} バイト）",
            text.len()
        )));
    }
    Ok(())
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

/// 囲みの前（人向けの文）と、囲みの中（機械向けの記述）に分ける。
fn split_human_and_machine(document: &str) -> Result<(&str, String), String> {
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
    // LF だけと確かめてあるので、行の長さ + 1 で位置が決まる
    let human_len: usize = lines[..open].iter().map(|l| l.len() + 1).sum();
    Ok((&document[..human_len], lines[open + 1..close].join("\n")))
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
    // 情報の最初の語が will の時だけ（```willow などは別の言語名）
    line.trim_start_matches(marker)
        .split_whitespace()
        .next()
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
    if let Some(digest) = &raw.human_digest {
        if !is_digest(digest) {
            return Err(format!(
                "human_digest = {digest:?} は \"sha256:\" と小文字16進64桁の形です"
            ));
        }
    }
    let (warn_after, short_warn) = period("warn_after", &raw.pulse.warn_after, allow_short)?;
    let (grace, short_grace) = period("grace", &raw.pulse.grace, allow_short)?;
    let (change_cooldown, short_cooldown) = match &raw.pulse.change_cooldown {
        Some(value) => period("change_cooldown", value, allow_short)?,
        None => (TimeDelta::days(DEFAULT_CHANGE_COOLDOWN_DAYS), false),
    };

    for (name, count, max) in [
        ("[[owned]]", raw.owned.len(), MAX_ITEMS),
        ("[[rented]]", raw.rented.len(), MAX_ITEMS),
        ("[[stanch]]", raw.stanch.len(), MAX_ITEMS),
        ("[ext.*]", raw.ext.len(), MAX_EXT),
    ] {
        if count > max {
            return Err(format!("{name} が {count} 件あります（上限は {max} 件）"));
        }
    }
    let family = raw.family.map(convert_family).transpose()?;

    let mut ids = BTreeSet::new();
    let mut owned = Vec::with_capacity(raw.owned.len());
    for item in raw.owned {
        let built = build_item(item, Section::Owned, &mut ids, family.is_some())?;
        owned.push(Owned {
            id: built.id,
            target: built.target,
            action: built.action,
            burdens: built.burdens,
            requests_support: built.requests_support,
        });
    }
    let mut rented = Vec::with_capacity(raw.rented.len());
    for item in raw.rented {
        let kind = item.kind.clone();
        let provider = item.provider.clone();
        let built = build_item(item, Section::Rented, &mut ids, family.is_some())?;
        rented.push(Rented {
            id: built.id,
            kind,
            target: built.target,
            provider: provider.unwrap_or_default(),
            action: built.action,
            burdens: built.burdens,
            requests_support: built.requests_support,
        });
    }
    let stanch = convert_stanch(raw.stanch)?;
    let (ignored_extensions, ignored_extension_fields, ignored_extension_values) =
        convert_ext(raw.ext)?;

    Ok(Will {
        seq: raw.seq,
        author: raw.author.trim().to_string(),
        warn_after,
        grace,
        change_cooldown,
        short: short_warn || short_grace || short_cooldown,
        human_digest: raw.human_digest,
        owned,
        rented,
        stanch,
        family,
        ignored_extensions,
        ignored_extension_fields,
        ignored_extension_values,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Owned,
    Rented,
}

struct Built {
    id: String,
    target: String,
    action: Action,
    burdens: Vec<Burden>,
    requests_support: bool,
}

fn build_item(
    item: RawItem,
    section: Section,
    ids: &mut BTreeSet<String>,
    has_family: bool,
) -> Result<Built, String> {
    if !is_name(&item.id) {
        return Err(format!("id = {:?} は英数字と - _ . だけです", item.id));
    }
    // 持ち物と借り物で id を共有する（止血や告知から指すため、重複させない）
    if !ids.insert(item.id.clone()) {
        return Err(format!("id = {:?} が重複しています", item.id));
    }
    let id = item.id.as_str();
    let place = match section {
        Section::Owned => "持ち物",
        Section::Rented => "借り物",
    };
    let label = format!("{place} {id:?}");

    match section {
        Section::Owned => {
            if item.kind != "github-repo" {
                return Err(format!(
                    "{label}: kind = {:?} は知らない種類です（この版で使えるのは github-repo）",
                    item.kind
                ));
            }
            if !is_github_repo_ref(&item.target) {
                return Err(format!(
                    "{label}: ref は github.com/<owner>/<repo> の形です"
                ));
            }
            if item.provider.is_some() {
                return Err(format!(
                    "{label}: provider は借り物（[[rented]]）だけに書きます"
                ));
            }
        }
        Section::Rented => {
            if !RENTED_KINDS.contains(&item.kind.as_str()) {
                return Err(format!(
                    "{label}: kind = {:?} は知らない種類です（この版で使えるのは {}）",
                    item.kind,
                    RENTED_KINDS.join(" / ")
                ));
            }
            if !is_rented_ref(&item.target) {
                return Err(format!(
                    "{label}: ref は英数字と - _ . : / だけの、{MAX_REF}文字以内の名前です"
                ));
            }
            match &item.provider {
                Some(p) if is_name(p) => {}
                Some(p) => {
                    return Err(format!(
                        "{label}: provider = {p:?} は英数字と - _ . だけです"
                    ))
                }
                None => {
                    return Err(format!(
                        "{label}: provider がありません（借り物は事業者の名前が必須です）"
                    ))
                }
            }
        }
    }

    let burdens = convert_burdens(item.burdens.as_deref(), &label)?;
    let requests_support = match item.requests.as_deref() {
        None => false,
        Some([only]) if only == "support-family" => {
            if !has_family {
                return Err(format!(
                    "{label}: requests = [\"support-family\"] は、[family] がないと使えません"
                ));
            }
            true
        }
        Some(other) => {
            return Err(format!(
                "{label}: requests = {other:?} は解釈できません（この版で使えるのは [\"support-family\"] だけ）"
            ))
        }
    };

    // 行き先ごとに、必要な欄と、書いてはいけない欄を確かめる
    let has = |name: &str| match name {
        "heirs" => item.heirs.is_some(),
        "accept_within" => item.accept_within.is_some(),
        "fallback" => item.fallback.is_some(),
        "publish" => item.publish.is_some(),
        "relax" => item.relax.is_some(),
        "close" => item.close.is_some(),
        _ => false,
    };
    let allowed: &[&str] = match item.action.as_str() {
        "preserve" => &[],
        "inherit" => &["heirs", "accept_within", "fallback"],
        "publish" => &["publish"],
        "relax" => &["relax"],
        "close" => &["close"],
        other => {
            return Err(format!(
                "{label}: action = {other:?} は解釈できません（preserve / inherit / publish / relax / close のどれか）"
            ))
        }
    };
    for name in [
        "heirs",
        "accept_within",
        "fallback",
        "publish",
        "relax",
        "close",
    ] {
        if has(name) && !allowed.contains(&name) {
            return Err(format!(
                "{label}: {name} は action = {:?} には書けません",
                item.action
            ));
        }
        if !has(name) && allowed.contains(&name) {
            return Err(format!(
                "{label}: action = {:?} には {name} が必要です",
                item.action
            ));
        }
    }
    if section == Section::Rented && !matches!(item.action.as_str(), "inherit" | "close") {
        return Err(format!(
            "{label}: 借り物に書ける action は inherit と close だけです（{:?} は持ち物だけ。借り物は事業者の手続きに従います）",
            item.action
        ));
    }

    let action = match item.action.as_str() {
        "preserve" => Action::Preserve,
        "inherit" => Action::Inherit(convert_inherit(&item, section, &label)?),
        "publish" => Action::Publish(convert_publish(
            item.publish.as_ref().expect("確認済み"),
            &item.target,
            &label,
        )?),
        "relax" => Action::Relax(convert_relax(
            item.relax.as_ref().expect("確認済み"),
            &label,
        )?),
        "close" => Action::Close(Close {
            export_window: days_only(
                "export_window",
                &item.close.as_ref().expect("確認済み").export_window,
            )?,
        }),
        _ => unreachable!("上で確かめた"),
    };

    Ok(Built {
        id: item.id,
        target: item.target,
        action,
        burdens,
        requests_support,
    })
}

fn convert_burdens(burdens: Option<&[String]>, label: &str) -> Result<Vec<Burden>, String> {
    let mut out: Vec<Burden> = Vec::new();
    for b in burdens.unwrap_or_default() {
        let burden = match b.as_str() {
            "personal-data" => Burden::PersonalData,
            "billing" => Burden::Billing,
            "vulnerabilities" => Burden::Vulnerabilities,
            other => {
                return Err(format!(
                    "{label}: burdens に {other:?} は書けません（personal-data / billing / vulnerabilities）"
                ))
            }
        };
        if out.contains(&burden) {
            return Err(format!("{label}: burdens に {b:?} が重複しています"));
        }
        out.push(burden);
    }
    Ok(out)
}

fn convert_inherit(item: &RawItem, section: Section, label: &str) -> Result<Inherit, String> {
    let raw_heirs = item.heirs.as_deref().expect("確認済み");
    if raw_heirs.is_empty() || raw_heirs.len() > MAX_HEIRS {
        return Err(format!(
            "{label}: heirs は1人以上{MAX_HEIRS}人以下の、順位つきの一覧です"
        ));
    }
    let mut heirs: Vec<String> = Vec::new();
    for heir in raw_heirs {
        let name = heir
            .strip_prefix("github:")
            .filter(|n| is_login(n))
            .ok_or_else(|| {
                format!("{label}: heirs の {heir:?} は \"github:<GitHub のログイン名>\" の形です")
            })?;
        if heirs.iter().any(|h| h.eq_ignore_ascii_case(name)) {
            return Err(format!("{label}: heirs に {heir:?} が重複しています"));
        }
        heirs.push(name.to_string());
    }
    let accept_within = days_only(
        "accept_within",
        item.accept_within.as_deref().expect("確認済み"),
    )?;
    let fallback = match (item.fallback.as_deref().expect("確認済み"), section) {
        ("close", _) => Fallback::Close,
        ("preserve", Section::Owned) => Fallback::Preserve,
        (other, _) => {
            return Err(format!(
                "{label}: fallback = {other:?} は解釈できません（持ち物は close / preserve、借り物は close だけ）"
            ))
        }
    };
    Ok(Inherit {
        heirs,
        accept_within,
        fallback,
    })
}

fn convert_publish(raw: &RawPublish, target: &str, label: &str) -> Result<Publish, String> {
    match (raw.mode.as_deref().unwrap_or("snapshot"), raw.to.as_deref()) {
        ("snapshot", Some(to)) => {
            if !is_github_repo_ref(to) {
                return Err(format!(
                    "{label}: publish.to は github.com/<owner>/<repo> の形です"
                ));
            }
            if to.eq_ignore_ascii_case(target) {
                return Err(format!("{label}: publish.to が公開前のリポジトリと同じです"));
            }
            Ok(Publish::Snapshot { to: to.to_string() })
        }
        ("snapshot", None) => Err(format!(
            "{label}: publish.mode = \"snapshot\" には publish.to（公開先のリポジトリ）が必要です"
        )),
        ("flip", None) => Ok(Publish::Flip),
        ("flip", Some(_)) => Err(format!(
            "{label}: publish.mode = \"flip\" に publish.to は書けません（リポジトリ自体を公開に切り替えます）"
        )),
        (other, _) => Err(format!(
            "{label}: publish.mode = {other:?} は解釈できません（snapshot / flip）"
        )),
    }
}

fn convert_relax(raw: &RawRelax, label: &str) -> Result<Relax, String> {
    if raw.mode != "pre-granted" {
        return Err(format!(
            "{label}: relax.mode = {:?} は解釈できません（この版で使えるのは pre-granted だけ）",
            raw.mode
        ));
    }
    if !RELAX_LICENSES.contains(&raw.license.as_str()) {
        return Err(format!(
            "{label}: relax.license = {:?} は使えません（権利を足す方向の {}）",
            raw.license,
            RELAX_LICENSES.join(" / ")
        ));
    }
    if raw
        .scope
        .as_deref()
        .is_some_and(|s| s != "own-contributions")
    {
        return Err(format!(
            "{label}: relax.scope は own-contributions だけです（本人が権利を持つ部分だけを緩められます）"
        ));
    }
    let fork_welcome_notice = match raw.notice.as_deref() {
        None => false,
        Some("fork-welcome") => true,
        Some(other) => {
            return Err(format!(
                "{label}: relax.notice = {other:?} は解釈できません（fork-welcome だけ）"
            ))
        }
    };
    let not_later_than = raw
        .not_later_than
        .as_deref()
        .map(|d| {
            // YYYY-MM-DD の10文字だけ。実在する日付でなければ拒む
            let shaped = d.len() == 10
                && d.bytes().enumerate().all(|(i, b)| {
                    if i == 4 || i == 7 {
                        b == b'-'
                    } else {
                        b.is_ascii_digit()
                    }
                });
            shaped
                .then(|| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                .flatten()
                .ok_or_else(|| {
                    format!(
                        "{label}: relax.not_later_than = {d:?} は実在する YYYY-MM-DD の日付です"
                    )
                })
        })
        .transpose()?;
    Ok(Relax {
        license: raw.license.clone(),
        fork_welcome_notice,
        not_later_than,
    })
}

/// 止血。順序は、課金の停止が最初、鍵の無効化が最後（実行役が自分の鍵を先に失わないため）。
fn convert_stanch(raw: Vec<RawStanch>) -> Result<Vec<Stanch>, String> {
    let mut out: Vec<Stanch> = Vec::with_capacity(raw.len());
    let mut seen_last = false;
    for item in raw {
        let step = match item.step.as_str() {
            "stop-billing" => StanchStep::StopBilling,
            "revoke-keys" => StanchStep::RevokeKeys,
            other => {
                return Err(format!(
                    "止血: step = {other:?} は知らない手順です（stop-billing / revoke-keys）"
                ))
            }
        };
        let when_last = match (step, item.when.as_str()) {
            (StanchStep::StopBilling, "first") => false,
            (StanchStep::StopBilling, "last") => {
                return Err(
                    "止血: stop-billing に when = \"last\" は書けません（課金の停止は最初です）"
                        .into(),
                )
            }
            (StanchStep::RevokeKeys, "last") => true,
            (StanchStep::RevokeKeys, "first") => {
                return Err(
                    "止血: revoke-keys に when = \"first\" は書けません（鍵を先に無効にすると、実行役が継ぐ・公開・畳むための鍵まで失います。最後です）"
                        .into(),
                )
            }
            (_, other) => {
                return Err(format!(
                    "止血: when = {other:?} は解釈できません（first / last）"
                ))
            }
        };
        if seen_last && !when_last {
            return Err(
                "止血: 課金の停止（first）は、鍵の無効化（last）より前に書きます（書いた順が実行の順です）".into(),
            );
        }
        seen_last |= when_last;
        let well_formed = item
            .target
            .split_once(':')
            .is_some_and(|(provider, name)| is_name(provider) && is_name(name));
        if !well_formed {
            return Err(format!(
                    "止血: ref = {:?} は \"<提供元>:<名前>\" の形です（カード番号や鍵そのものは書きません）",
                item.target
            ));
        }
        if names_a_credential(&item.target) {
            return Err(format!(
                "止血: ref = {:?} は実行役自身の資格です。ここには書けません（最後に実行役が自分で手放します）",
                item.target
            ));
        }
        let entry = Stanch {
            step,
            target: item.target,
        };
        if out.contains(&entry) {
            return Err(format!(
                "止血: {} {:?} が重複しています",
                entry.step.name(),
                entry.target
            ));
        }
        out.push(entry);
    }
    Ok(out)
}

/// `ref` 全体（提供元も名前も）が、実行役自身の資格や秘密を指していないか。
fn names_a_credential(target: &str) -> bool {
    let normalized = target.to_ascii_lowercase().replace('_', "-");
    if CREDENTIAL_SUBSTRINGS.iter().any(|w| normalized.contains(w)) {
        return true;
    }
    normalized.split(['.', ':']).any(|part| {
        if CREDENTIAL_WHOLE.contains(&part) {
            return true;
        }
        let words: Vec<&str> = part.split('-').collect();
        CREDENTIAL_WORD_RUNS
            .iter()
            .any(|run| words.windows(run.len()).any(|w| w == *run))
    })
}

fn convert_family(raw: RawFamily) -> Result<Family, String> {
    let url = &raw.support_url;
    let authority = url
        .strip_prefix("https://")
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or(""));
    let valid = authority.is_some_and(|a| !a.is_empty() && !a.contains('@'))
        && url.len() <= MAX_URL
        && url.bytes().all(|b| b.is_ascii_graphic());
    if !valid {
        return Err(format!(
            "family.support_url = {url:?} は https:// で始まる、{MAX_URL}文字以内の URL です（認証情報や空白は含められません）"
        ));
    }
    Ok(Family {
        support_url: raw.support_url,
        consented: raw.consented,
    })
}

/// 拡張。この版は拡張を1つも実装していないので、知らないものとして扱う。
/// critical（既定）なら全体を拒み、`critical = false` なら名前を記録して無視する。
fn convert_ext(
    raw: BTreeMap<String, toml::Table>,
) -> Result<(Vec<String>, ExtFields, ExtFields), String> {
    let mut ignored = Vec::new();
    let mut fields_seen = Vec::new();
    let mut values_seen = Vec::new();
    for (key, body) in raw {
        if !is_ext_key(&key) {
            return Err(format!(
                "拡張の名前 {key:?} は \"<名前>/<版>\" の形です（名前は小文字・数字・- と /、版は 1 以上の整数。例 github/environment/1）"
            ));
        }
        let critical = match body.get("critical") {
            None => true,
            Some(toml::Value::Boolean(b)) => *b,
            Some(_) => return Err(format!("拡張 {key:?}: critical は true か false です")),
        };
        if critical {
            return Err(format!(
                "拡張 {key:?} は critical で、この版は知りません。知らない拡張がある WILL は、全体を実行しません（無視してよい拡張には critical = false を書きます）"
            ));
        }
        // 中身は読まないが、個人情報の置き場にされないよう、大きさに上限を置く
        let fields: Vec<String> = body.keys().filter(|k| *k != "critical").cloned().collect();
        let size = toml::to_string(&body).map_or(usize::MAX, |t| t.len());
        if fields.len() > MAX_EXT_FIELDS || size > MAX_EXT_BYTES {
            return Err(format!(
                "拡張 {key:?} が大きすぎます（欄は {MAX_EXT_FIELDS} 個、全体で {MAX_EXT_BYTES} バイトまで）"
            ));
        }
        let mut values = Vec::new();
        collect_strings(&toml::Value::Table(body.clone()), &mut values);
        values_seen.push((key.clone(), values));
        fields_seen.push((key.clone(), fields));
        ignored.push(key);
    }
    Ok((ignored, fields_seen, values_seen))
}

/// 値の中の欄名と文字列を、復号した形で集める。配列の文字列は、連結したものも加える
/// （`["ghp_", "xxxx"]` のような分割を見るため）。
fn collect_strings(value: &toml::Value, out: &mut Vec<String>) {
    match value {
        toml::Value::String(s) => out.push(s.clone()),
        toml::Value::Array(items) => {
            let mut joined = String::new();
            for item in items {
                collect_strings(item, out);
                if let toml::Value::String(s) = item {
                    joined.push_str(s);
                }
            }
            if items.len() > 1 {
                out.push(joined);
            }
        }
        toml::Value::Table(table) => {
            for (k, v) in table {
                out.push(k.clone());
                collect_strings(v, out);
            }
        }
        _ => {}
    }
}

/// `<名前>/<版>`。名前は小文字・数字・`-` を `/` でつないだもの、版は先頭が 0 でない整数。
fn is_ext_key(key: &str) -> bool {
    let Some((name, version)) = key.rsplit_once('/') else {
        return false;
    };
    let segment = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    name.split('/').all(segment)
        && !version.is_empty()
        && version.len() <= 9
        && !version.starts_with('0')
        && version.bytes().all(|b| b.is_ascii_digit())
}

fn is_digest(s: &str) -> bool {
    s.strip_prefix(DIGEST_PREFIX).is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn is_rented_ref(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_REF
        && !s.contains("..")
        && !s.starts_with('/')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:/".contains(c))
}

/// GitHub のログイン名: 英数字と `-`（先頭と末尾は `-` 不可、連続不可）、39文字まで。
fn is_login(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 39
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// GitHub のリポジトリ名: `is_name` で、100文字まで、`.git` で終わらない。
fn is_repo_name(s: &str) -> bool {
    is_name(s) && s.len() <= 100 && !s.to_ascii_lowercase().ends_with(".git")
}

/// `github.com/<ログイン名>/<リポジトリ名>`
fn is_github_repo_ref(s: &str) -> bool {
    s.strip_prefix("github.com/")
        .and_then(|path| path.split_once('/'))
        .is_some_and(|(owner, repo)| is_login(owner) && is_repo_name(repo))
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// 日数だけの期間（`30d`）。分は読まない。
fn days(value: &str) -> Option<TimeDelta> {
    value
        .strip_suffix('d')
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse::<i64>().ok())
        .filter(|n| (1..=MAX_DAYS).contains(n))
        .map(TimeDelta::days)
}

fn days_only(name: &str, value: &str) -> Result<TimeDelta, String> {
    days(value).ok_or_else(|| format!("{name} = {value:?} は \"30d\" の形の日数（1d 以上）です"))
}

/// 期間は `30d` のような日数。`15m` のような分は、許可された時だけ読む。
/// 戻り値の真偽は、分単位だったかどうか。
fn period(name: &str, value: &str, allow_short: bool) -> Result<(TimeDelta, bool), String> {
    if let Some(d) = days(value) {
        return Ok((d, false));
    }
    let minutes = value
        .strip_suffix('m')
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse::<i64>().ok())
        .filter(|n| (1..=MAX_MINUTES).contains(n));
    match minutes {
        Some(n) if allow_short => Ok((TimeDelta::minutes(n), true)),
        Some(_) => Err(format!(
            "{name} = {value:?} は分単位の短い期間（テスト用）です。--allow-short を付けた時だけ読みます"
        )),
        None => Err(format!(
            "{name} = {value:?} は \"30d\" の形の日数（1d 以上）です"
        )),
    }
}
