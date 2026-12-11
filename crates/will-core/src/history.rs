//! WILL の全版（git の履歴）から、いま有効な版と、保留中の版を決める。
//!
//! 履歴は信用しない（攻撃者が seq を並べ替える・同じ seq の別の中身を足す・巨大にする）。
//! 外のコマンドは呼ばず、読み取った `Candidate` と、見張りが開いた通知（`Notice`）、脈だけから、
//! 純粋に計算する。保存した状態には頼らない。
//!
//! 規則（設計は docs/design.md の 4・5・9 章）:
//! - **最大の seq だけが有効の候補**。履歴で seq が戻る・同じ seq で中身が違う・署名が無い・
//!   読めない・知らない format の版は、有効な版の列に入れず、警告として返す
//! - **新しい版は `change_cooldown` が過ぎるまで効かない**。待ちの長さは**旧い（いま有効な）版**の値で決める。
//!   待ちの起点は、見張りが通知の Issue を開いた時刻（サーバーの記録）。commit の時刻は本人が書けるので使わない
//! - 待ちが過ぎても、旧い版が「脈あり」でなければ効かない（本人の脈が先に来る必要がある）。
//!   署名者（author）が変わる版は、さらに、通知より後の**旧い鍵の脈**が要る
//! - 最新の commit の WILL が読めなければ、全体を「不明」にする。履歴を最後まで読めていない時も同じ
//! - 見張りが一度通知した最大の seq が履歴から消えていたら、履歴が書き換えられた疑いとして「不明」にする
//!   （push 権限だけの者に、履歴の書き換えで待ちを飛ばされないため）

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, TimeDelta, Utc};

use crate::diff::{self, Diff};
use crate::pulse;
use crate::sig;
use crate::will::{self, Will, WillError};

/// 読む版の数の上限。超えたら、最古まで読めていないものとして「未確認」にする。
pub const MAX_VERSIONS: usize = 200;
/// 読む本文の合計の上限（バイト）。超えたら同じく「未確認」。
pub const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// 有効な seq からこれより離れた seq の版は「異常」として有効にしない（巨大な seq で取り消しを封じる攻撃への対策）。
pub const MAX_SEQ_JUMP: u64 = 1000;

/// git の1つの commit にあった WILL の本文。
#[derive(Debug, Clone)]
pub enum Body {
    Text(String),
    /// その commit には WILL が無い（削除された）。
    Absent,
    /// 大きすぎて読まなかった。
    TooLarge,
    /// UTF-8 でない。
    NotText,
}

/// 履歴の1つの版。本人が書き換えられる時刻（commit の日時）は表示の参考にだけ持つ。
#[derive(Debug, Clone)]
pub struct Candidate {
    pub commit: String,
    pub time: Option<DateTime<Utc>>,
    pub body: Body,
}

/// 履歴を最後まで読めたか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Completeness {
    Complete,
    /// 浅い clone・件数や大きさの上限などで、最古まで読めていない（理由つき）。
    Incomplete(String),
}

/// 履歴の読み取り結果。`candidates` は古い順。最後が、いまの既定ブランチの先頭の WILL。
#[derive(Debug, Clone)]
pub struct RawHistory {
    pub candidates: Vec<Candidate>,
    pub completeness: Completeness,
}

/// 見張りが開いた「WILL が変わった」通知の記録（サーバーの時刻つき）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub seq: u64,
    pub digest: String,
    pub opened_at: DateTime<Utc>,
}

/// 有効かもしれない1つの版。
#[derive(Debug, Clone)]
pub struct Version {
    pub will: Will,
    pub text: String,
    /// 全バイトの SHA-256（`sha256:<16進>`）。
    pub digest: String,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Absent,
    TooLarge,
    NotText,
    Unsigned,
    BadSignature(String),
    OtherFormat(String),
    Unreadable(String),
}

impl Problem {
    pub fn label(&self) -> String {
        match self {
            Self::Absent => "WILL が無い（削除された）".into(),
            Self::TooLarge => "大きすぎて読めない".into(),
            Self::NotText => "UTF-8 の文字ではない".into(),
            Self::Unsigned => "署名が無い".into(),
            Self::BadSignature(_) => "署名が検証できない".into(),
            Self::OtherFormat(f) => format!("知らない format（{}）", diff::safe(f)),
            Self::Unreadable(_) => "解釈できない".into(),
        }
    }
}

/// 履歴にあった、疑わしいもの・注意が要るもの。有効にはしない（警告として見せる）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Anomaly {
    /// 有効な版にならなかった版（署名なし・解釈できない・format が違う・削除など）。
    Invalid { commit: String, problem: Problem },
    /// 履歴の流れの中で、それまでの最大より小さい seq が現れた（巻き戻し）。
    Regressed {
        commit: String,
        seq: u64,
        max_before: u64,
    },
    /// 同じ seq で中身が違う版がある。`resolved` は、見張りの通知の記録の指紋で1つに決まったか。
    SameSeqDifferent { seq: u64, resolved: bool },
    /// 見張りの通知の Issue が、作成の後に編集されていた。待ちの起点に使わない。
    NoticeEdited { number: u64 },
    /// 有効な seq から離れすぎた seq の版（有効にも保留にもしない）。
    SeqTooFar { seq: u64, effective: u64 },
    /// 有効な seq の並びに欠番がある。
    Gap { from: u64, to: u64 },
}

fn short(commit: &str) -> String {
    commit.chars().take(12).collect()
}

impl Anomaly {
    pub fn describe(&self) -> String {
        match self {
            Self::Invalid { commit, problem } => format!(
                "commit {} の WILL は有効な版として数えません: {}",
                diff::safe(&short(commit)),
                problem.label()
            ),
            Self::Regressed {
                commit,
                seq,
                max_before,
            } => format!(
                "commit {} で seq が {max_before} から {seq} に戻っています（巻き戻し）。最大の seq の版が有効です",
                diff::safe(&short(commit))
            ),
            Self::SameSeqDifferent { seq, resolved } => {
                if *resolved {
                    format!("seq {seq} に中身の違う版が複数あります。見張りの通知の記録と一致する版だけを数えます")
                } else {
                    format!("seq {seq} に中身の違う版が複数あり、どれも有効にしません")
                }
            }
            Self::NoticeEdited { number } => format!(
                "変更の通知の Issue #{number} は作成の後に編集されているため、待ちの起点として数えません（書き換えの疑い）"
            ),
            Self::SeqTooFar { seq, effective } => format!(
                "seq {seq} の版は、有効な seq {effective} から離れすぎているため、有効にも保留にもしません（上限 +{MAX_SEQ_JUMP}）"
            ),
            Self::Gap { from, to } => {
                format!("seq {from} の次が {to} で、間の seq が履歴にありません（欠番）")
            }
        }
    }
}

/// 効かせない理由。いずれも、全体を「不明」にして何も実行しない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// 最新の commit の WILL が読めない（解釈できない・署名が無効・削除）。
    Tip(WillError),
    TipAbsent,
    /// 履歴を最後まで読めていない。
    Incomplete(String),
    /// 有効な版が1つも無い。
    NoValidVersion,
    /// 見張りが通知した seq が、履歴から消えている（履歴の書き換えの疑い）。
    Rewritten {
        announced: u64,
        found: Option<u64>,
    },
}

impl Blocked {
    pub fn describe(&self) -> String {
        match self {
            Self::Tip(WillError::Unreadable(m)) | Self::Tip(WillError::BadSignature(m)) => {
                m.clone()
            }
            Self::TipAbsent => "既定ブランチの最新の commit に WILL がありません".into(),
            Self::Incomplete(why) => format!(
                "WILL の履歴を最後まで読めていません（未確認）: {why}。履歴が確かめられないので、書き換えの安全を判断できず、何も実行しません"
            ),
            Self::NoValidVersion => "履歴に、有効な WILL（署名が正しく解釈できるもの）がありません".into(),
            Self::Rewritten { announced, found } => format!(
                "見張りが通知した seq {announced} が履歴から消えています（履歴の最大は {}）。履歴が書き換えられた疑いがあるため、何も実行しません。意図した取り消しなら、それより大きい seq で WILL に署名し直して push してください",
                found.map_or_else(|| "なし".to_string(), |s| format!("seq {s}"))
            ),
        }
    }
}

/// 保留の版が、まだ効かない理由と時刻。
#[derive(Debug, Clone)]
pub struct Pending {
    pub version: Version,
    /// 見張りが通知を開いた時刻。まだなら、待ちの時計は始まっていない。
    pub notice_at: Option<DateTime<Utc>>,
    /// 待ち（旧い版の `change_cooldown`）。
    pub cooldown: TimeDelta,
    /// 待ちが過ぎる時刻（通知の時刻 + 待ち）。通知がまだなら無い。
    pub cooldown_ends: Option<DateTime<Utc>>,
    /// 効く時刻。旧い版の脈（と、鍵が変わる時は通知後の脈）が必要で、まだなら無い。
    pub effective_at: Option<DateTime<Utc>>,
    pub author_changed: bool,
    pub diff: Diff,
    pub human_changed: bool,
}

impl Pending {
    /// 人向けの説明（状態の表示・通知・予行で共通）。
    pub fn describe(&self, now: DateTime<Utc>) -> Vec<String> {
        let mut lines = vec![format!(
            "WILL の新しい版（seq {}）が保留中です。いまは旧い版で判定します",
            self.version.will.seq
        )];
        match (self.cooldown_ends, self.effective_at) {
            (None, _) => lines.push(format!(
                "待ち（{}）の時計は、見張りがこの版を通知してから始まります",
                diff::period(self.cooldown)
            )),
            (Some(ends), None) => lines.push(format!(
                "待ちは {} に過ぎます{}。{}",
                time(ends),
                if now >= ends {
                    "（過ぎています）"
                } else {
                    ""
                },
                self.pulse_need()
            )),
            (Some(ends), Some(at)) => {
                if now >= at {
                    lines.push(format!("{} から効きます", time(at)));
                } else {
                    lines.push(format!(
                        "待ちは {} に過ぎ、{} に効きます（あと {}）",
                        time(ends),
                        time(at),
                        remaining(at - now)
                    ));
                }
            }
        }
        if self.author_changed {
            lines.push(
                "署名者（author）の鍵が変わる版です。旧い鍵で ping すると効きます（鍵を盗んだだけでは、旧い鍵の脈を出せない者に乗っ取られないため）".into(),
            );
        }
        lines.push(
            "取り消すには、旧い内容のまま seq を上げて署名し直し、push してください（旧い鍵を持つ本人だけができます。この版が有効になる前にだけ効きます）".into(),
        );
        lines
    }

    fn pulse_need(&self) -> &'static str {
        if self.author_changed {
            "旧い鍵の脈（will ping）が通知より後に来るまで効きません"
        } else {
            "旧い版が「脈あり」でないため、本人の脈（will ping）が来るまで効きません"
        }
    }
}

/// 署名つきの本文から、人向けの文を取り出す。
fn human_of(text: &str) -> Option<&str> {
    sig::split(text).and_then(|(signed, _)| will::human_text(signed))
}

fn time(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

fn remaining(d: TimeDelta) -> String {
    let d = d.max(TimeDelta::zero());
    format!(
        "{}日 {}時間 {}分",
        d.num_days(),
        d.num_hours() % 24,
        d.num_minutes() % 60
    )
}

/// 決まった結果。
#[derive(Debug, Clone)]
pub struct Resolved {
    /// いま有効な版。
    pub effective: Version,
    /// 保留中の最大 seq の版（あれば）。
    pub pending: Option<Pending>,
    /// 取り消しとして有効になったが、見張りの通知がまだ無い版。見張りが記録する（取り消しの時刻の根拠）。
    pub unrecorded: Option<Version>,
    pub anomalies: Vec<Anomaly>,
    /// 既定ブランチの先頭の WILL の本文（手元との比較に使う）。
    pub tip_text: String,
}

/// 本文を読んで、有効な版か、有効でない理由かにする。
fn read(candidate: &Candidate, allow_short: bool) -> Result<Version, (Problem, Option<WillError>)> {
    let text = match &candidate.body {
        Body::Text(t) => t,
        Body::Absent => return Err((Problem::Absent, None)),
        Body::TooLarge => {
            return Err((
                Problem::TooLarge,
                Some(WillError::Unreadable("WILL が大きすぎます".into())),
            ))
        }
        Body::NotText => {
            return Err((
                Problem::NotText,
                Some(WillError::Unreadable("WILL が UTF-8 でない".into())),
            ))
        }
    };
    match will::load_with(text, allow_short) {
        Ok(will) => Ok(Version {
            digest: pulse::fingerprint(text.as_bytes()),
            will,
            text: text.clone(),
            commit: candidate.commit.clone(),
        }),
        Err(WillError::Unreadable(m)) => {
            let problem = match will::peek_format(text) {
                Some(f) if f != "will/0" => Problem::OtherFormat(f),
                _ => Problem::Unreadable(m.clone()),
            };
            Err((problem, Some(WillError::Unreadable(m))))
        }
        Err(WillError::BadSignature(m)) => {
            let problem = if sig::split(text).is_none() {
                Problem::Unsigned
            } else {
                Problem::BadSignature(m.clone())
            };
            Err((problem, Some(WillError::BadSignature(m))))
        }
    }
}

/// 効く時刻。`base`（待ちが過ぎる時刻）以降で、旧い版が「脈あり」になっている最初の時刻。
/// 鍵が変わる版は、さらに、通知より後の脈が最後の脈であることを求める。
/// `pulses` は、旧い版の author の有効な脈（サーバーの時刻）。古い順。
fn effective_at(
    base: DateTime<Utc>,
    notice_at: DateTime<Utc>,
    pulses: &[DateTime<Utc>],
    warn_after: TimeDelta,
    needs_new_pulse: bool,
) -> Option<DateTime<Utc>> {
    let ok = |t: DateTime<Utc>| {
        let i = pulses.partition_point(|&p| p <= t);
        let Some(&last) = i.checked_sub(1).and_then(|i| pulses.get(i)) else {
            return false;
        };
        let alive = last
            .checked_add_signed(warn_after)
            .is_some_and(|until| t < until);
        alive && (!needs_new_pulse || last > notice_at)
    };
    if ok(base) {
        return Some(base);
    }
    // 待ちが過ぎた後の最初の脈。その時刻には、脈あり（かつ通知より後の脈）になる
    let i = pulses.partition_point(|&p| p <= base);
    pulses.get(i).copied().filter(|&p| ok(p))
}

/// 履歴から、有効な版と保留中の版を決める。
///
/// - `notices`: 見張りが開いた通知（全部。閉じたものも）。待ちの起点と、書き換えの検出に使う
/// - `pulses_for`: その WILL の author の鍵で有効な脈の時刻（古い順）を返す
/// - `now`: 現在時刻（時計が戻っても、待ちが短くならない側に倒れる: 起点は通知の時刻のまま）
pub fn resolve(
    history: &RawHistory,
    notices: &[Notice],
    now: DateTime<Utc>,
    allow_short: bool,
    pulses_for: &dyn Fn(&Will) -> Vec<DateTime<Utc>>,
) -> Result<Resolved, Blocked> {
    if let Completeness::Incomplete(why) = &history.completeness {
        return Err(Blocked::Incomplete(why.clone()));
    }
    if history.candidates.len() > MAX_VERSIONS {
        return Err(Blocked::Incomplete(format!(
            "WILL を変えた commit が {MAX_VERSIONS} 件を超えています"
        )));
    }
    if history.candidates.is_empty() {
        return Err(Blocked::TipAbsent);
    }

    let mut anomalies = Vec::new();
    let mut valid: Vec<Version> = Vec::new();
    let mut max_before = 0u64;
    let mut tip_text = String::new();
    for (index, candidate) in history.candidates.iter().enumerate() {
        let is_tip = index + 1 == history.candidates.len();
        match read(candidate, allow_short) {
            Ok(version) => {
                if is_tip {
                    tip_text = version.text.clone();
                }
                if version.will.seq < max_before {
                    anomalies.push(Anomaly::Regressed {
                        commit: candidate.commit.clone(),
                        seq: version.will.seq,
                        max_before,
                    });
                }
                max_before = max_before.max(version.will.seq);
                valid.push(version);
            }
            Err((problem, error)) => {
                if is_tip {
                    return Err(match (&problem, error) {
                        (Problem::Absent, _) | (_, None) => Blocked::TipAbsent,
                        (_, Some(e)) => Blocked::Tip(e),
                    });
                }
                anomalies.push(Anomaly::Invalid {
                    commit: candidate.commit.clone(),
                    problem,
                });
            }
        }
    }

    // seq ごとに、中身（指紋）が異なる版を集める。同じ中身が何度か現れるのは問題にしない
    let mut by_seq: BTreeMap<u64, Vec<Version>> = BTreeMap::new();
    for version in valid {
        let slot = by_seq.entry(version.will.seq).or_default();
        if !slot.iter().any(|v| v.digest == version.digest) {
            slot.push(version);
        }
    }

    // 見張りの通知の記録: seq -> 指紋の集合
    let mut announced: BTreeMap<u64, BTreeSet<&str>> = BTreeMap::new();
    for notice in notices {
        announced
            .entry(notice.seq)
            .or_default()
            .insert(notice.digest.as_str());
    }

    // 履歴が書き換えられていないか。一度通知した最大の seq が、履歴から消えていたら不明
    if let Some((&floor, digests)) = announced.iter().next_back() {
        let found = by_seq.keys().next_back().copied();
        let present = match found {
            Some(max) if max > floor => true,
            Some(max) if max == floor => by_seq[&max]
                .iter()
                .any(|v| digests.contains(v.digest.as_str())),
            _ => false,
        };
        if !present {
            return Err(Blocked::Rewritten {
                announced: floor,
                found,
            });
        }
    }

    // seq ごとの候補の組。同じ seq で中身が違う版は、評価の時に1つに決める（`pick`）
    let groups: Vec<(u64, Vec<Version>)> = by_seq.into_iter().collect();
    for pair in groups.windows(2) {
        let (from, to) = (pair[0].0, pair[1].0);
        if to.saturating_sub(from) > 1 {
            anomalies.push(Anomaly::Gap { from, to });
        }
    }
    let mut conflicts: BTreeMap<u64, bool> = BTreeMap::new();
    // 同じ seq の組から1つ選ぶ。旧い有効版の鍵で署名された側を先に（本人側）、残りは通知の指紋で
    let mut pick = |seq: u64, versions: &[Version], key: Option<&str>| -> Option<Version> {
        if let [only] = versions {
            return Some(only.clone());
        }
        let own: Vec<&Version> = versions
            .iter()
            .filter(|v| key.is_some_and(|k| sig::same_key(k, &v.will.author)))
            .collect();
        let pool: Vec<&Version> = if own.is_empty() {
            versions.iter().collect()
        } else {
            own
        };
        let chosen = if let [only] = pool.as_slice() {
            Some((*only).clone())
        } else {
            let known = announced.get(&seq);
            let matching: Vec<&&Version> = pool
                .iter()
                .filter(|v| known.is_some_and(|k| k.contains(v.digest.as_str())))
                .collect();
            if let [only] = matching.as_slice() {
                Some((***only).clone())
            } else {
                None
            }
        };
        conflicts.insert(seq, chosen.is_some());
        chosen
    };

    // 最初の版は、旧い版が無いので待たずに有効。以降は、1つずつ、旧い版の待ちを通った版だけが有効になる
    let notice_at = |v: &Version| {
        notices
            .iter()
            .filter(|n| n.seq == v.will.seq && n.digest == v.digest)
            .map(|n| n.opened_at)
            .min()
    };
    let mut start = 0;
    let mut effective = loop {
        let Some((seq, versions)) = groups.get(start) else {
            return Err(Blocked::NoValidVersion);
        };
        start += 1;
        if let Some(v) = pick(*seq, versions, None) {
            break v;
        }
    };
    let commit_times: BTreeMap<&str, DateTime<Utc>> = history
        .candidates
        .iter()
        .filter_map(|c| c.time.map(|t| (c.commit.as_str(), t)))
        .collect();
    let mut cache: BTreeMap<String, Vec<DateTime<Utc>>> = BTreeMap::new();
    let mut pending = None;
    let mut unrecorded: Option<Version> = None;
    // 取り消しの範囲（`range_end` の手前まで）の版は、この時刻までに効いていなければ置き換えられる
    let mut range_end = 0usize;
    let mut limit = DateTime::<Utc>::MAX_UTC;
    let total = groups.len();
    let mut k = start;
    while k < total {
        let (seq, versions) = &groups[k];
        let Some(version) = pick(*seq, versions, Some(&effective.will.author)) else {
            k += 1;
            continue;
        };
        if *seq > effective.will.seq.saturating_add(MAX_SEQ_JUMP) {
            anomalies.push(Anomaly::SeqTooFar {
                seq: *seq,
                effective: effective.will.seq,
            });
            k += 1;
            continue;
        }
        if k >= range_end {
            range_end = 0;
            limit = DateTime::<Utc>::MAX_UTC;
            // 取り消し: いま有効な版の author の鍵で署名された、より大きい seq の、実質が同じ版。
            // それより前の保留の版（別の author の版を含む）は、取り消しの通知の時刻までに効いていなければ置き換える
            let revoker = (k + 1..total).rev().find_map(|j| {
                let (s, vs) = &groups[j];
                let c = pick_quiet(vs, &effective, announced.get(s))?;
                Some((j, c))
            });
            if let Some((j, r)) = revoker {
                range_end = j;
                // 取り消しの時刻の上限: 通知の時刻と、commit の日時の早いほう。commit の日時は偽れるが、
                // 偽って動かせるのは「取り消しをより早く見せる」方向だけで、攻撃者の得にならない
                let committed = commit_times.get(r.commit.as_str()).copied();
                match notice_at(&r) {
                    Some(t) => limit = committed.map_or(t, |c| c.min(t)),
                    None => {
                        limit = DateTime::<Utc>::MIN_UTC;
                        unrecorded = Some(r);
                    }
                }
            }
        }
        let bound = effective.will.seq.saturating_add(MAX_SEQ_JUMP);
        let next = groups[k + 1..].iter().find(|(s, _)| *s <= bound);
        let last = next.is_none();
        let author_changed = !sig::same_key(&effective.will.author, &version.will.author);
        let changes = diff::diff(&effective.will, &version.will);
        let human_changed = human_of(&effective.text) != human_of(&version.text);
        if !author_changed && changes.is_empty() {
            // 実質の変更が無い版（例: 取り消しのための署名し直し）は、待たずに有効になる
            effective = version;
            k += 1;
            continue;
        }
        let cooldown = effective.will.change_cooldown;
        let noticed = notice_at(&version);
        let pulses = cache
            .entry(effective.will.author.clone())
            .or_insert_with(|| pulses_for(&effective.will))
            .clone();
        let cooldown_ends = noticed.and_then(|t| t.checked_add_signed(cooldown));
        let at = noticed.zip(cooldown_ends).and_then(|(t, ends)| {
            effective_at(ends, t, &pulses, effective.will.warn_after, author_changed)
        });
        // 途中の版は、次の版が現れた（通知された）時までに効いていれば有効。それ以外は、次の版に置き換えられた
        let cutoff = next
            .and_then(|(_, vs)| vs.iter().filter_map(&notice_at).min())
            .unwrap_or(now)
            .min(limit);
        if at.is_some_and(|at| at <= cutoff) {
            effective = version;
        } else if last && k >= range_end {
            pending = Some(Pending {
                version,
                notice_at: noticed,
                cooldown,
                cooldown_ends,
                effective_at: at,
                author_changed,
                diff: changes,
                human_changed,
            });
        }
        k += 1;
    }
    for (seq, resolved) in conflicts {
        anomalies.push(Anomaly::SameSeqDifferent { seq, resolved });
    }
    // 取り消した版が、実際に有効になっていれば記録の対象。そうでなければ記録は要らない
    let unrecorded = unrecorded.filter(|r| r.digest == effective.digest);

    Ok(Resolved {
        effective,
        pending,
        unrecorded,
        anomalies,
        tip_text,
    })
}

/// 取り消しになる版か。まず、いま有効な版の author の鍵で署名された版だけに絞り（囮の版が同じ seq に
/// 並んでいても、組の大きさは条件にしない）、その中で、より大きい seq・実質の中身が同じ版を探す。
/// 本人側の版が2つ以上あれば、見張りの通知の指紋で1つに決める（決まらなければ取り消しとしない）。
fn pick_quiet(
    versions: &[Version],
    effective: &Version,
    known: Option<&BTreeSet<&str>>,
) -> Option<Version> {
    let own: Vec<&Version> = versions
        .iter()
        .filter(|v| sig::same_key(&effective.will.author, &v.will.author))
        .collect();
    let chosen = match own.as_slice() {
        [only] => *only,
        [] => return None,
        many => {
            let matching: Vec<&&Version> = many
                .iter()
                .filter(|v| known.is_some_and(|k| k.contains(v.digest.as_str())))
                .collect();
            match matching.as_slice() {
                [only] => **only,
                _ => return None,
            }
        }
    };
    (chosen.will.seq > effective.will.seq && diff::diff(&effective.will, &chosen.will).is_empty())
        .then(|| chosen.clone())
}
