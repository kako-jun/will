//! WILL の履歴から、有効な版と保留中の版を決める。seq・待ち・書き換えの検出。
//! 時刻はすべて固定値。履歴は信用しない入力として、悪意のある並べ方も試す。

mod common;

use chrono::{DateTime, TimeDelta, Utc};
use common::Key;
use will_core::history::{
    resolve, Anomaly, Blocked, Body, Candidate, Completeness, Notice, Problem, RawHistory,
    Resolved, MAX_VERSIONS,
};
use will_core::pulse::fingerprint;
use will_core::will::{Will, WillError};

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap() + TimeDelta::seconds(seconds)
}

const DAY: i64 = 86_400;

struct Spec<'a> {
    author: &'a Key,
    signer: &'a Key,
    seq: u64,
    cooldown: Option<&'a str>,
    grace: &'a str,
    human: &'a str,
    action: &'a str,
}

impl<'a> Spec<'a> {
    fn new(key: &'a Key, seq: u64) -> Self {
        Self {
            author: key,
            signer: key,
            seq,
            cooldown: None,
            grace: "30d",
            human: "# WILL\n\n残してください。\n",
            action: "preserve",
        }
    }

    fn text(&self) -> String {
        let cooldown = self
            .cooldown
            .map_or(String::new(), |c| format!("change_cooldown = \"{c}\"\n"));
        let body = format!(
            "{human}\n```will\nformat = \"will/0\"\nseq = {seq}\nauthor = \"{author}\"\n\n[pulse]\nwarn_after = \"30d\"\ngrace = \"{grace}\"\n{cooldown}\n[[owned]]\nid = \"repo\"\nkind = \"github-repo\"\nref = \"github.com/example/notes\"\naction = \"{action}\"\n```\n",
            human = self.human,
            seq = self.seq,
            author = self.author.public,
            grace = self.grace,
            action = self.action,
        );
        format!("{body}{}", self.signer.sign("will-file", &body))
    }
}

fn candidate(n: usize, text: &str) -> Candidate {
    Candidate {
        commit: format!("{n:040x}"),
        time: None,
        body: Body::Text(text.to_string()),
    }
}

fn history(texts: &[&str]) -> RawHistory {
    RawHistory {
        candidates: texts
            .iter()
            .enumerate()
            .map(|(i, t)| candidate(i, t))
            .collect(),
        completeness: Completeness::Complete,
    }
}

fn notice(text: &str, seq: u64, when: DateTime<Utc>) -> Notice {
    Notice {
        seq,
        digest: fingerprint(text.as_bytes()),
        opened_at: when,
    }
}

type Pulses = Vec<DateTime<Utc>>;

fn run(
    h: &RawHistory,
    notices: &[Notice],
    now: DateTime<Utc>,
    pulses: Pulses,
) -> Result<Resolved, Blocked> {
    resolve(h, notices, now, false, &|_: &Will| pulses.clone())
}

fn seq_of(r: &Resolved) -> u64 {
    r.effective.will.seq
}

// ---- 基本 ----

#[test]
fn a_single_version_is_effective_at_once() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let r = run(&history(&[&v1]), &[], at(0), vec![]).unwrap();
    assert_eq!(seq_of(&r), 1);
    assert!(r.pending.is_none() && r.anomalies.is_empty());
    assert_eq!(r.tip_text, v1);
}

#[test]
fn a_new_seq_waits_for_the_cooldown_of_the_old_version() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s2 = Spec::new(&k, 2);
    s2.grace = "3d";
    let v2 = s2.text();
    let h = history(&[&v1, &v2]);
    let n = [notice(&v2, 2, at(1000))];
    let pulses = vec![at(0)];
    // 待ちの途中
    let r = run(&h, &n, at(1000 + 14 * DAY - 1), pulses.clone()).unwrap();
    assert_eq!(seq_of(&r), 1, "待ちの間は旧い版");
    let p = r.pending.as_ref().unwrap();
    assert_eq!(p.version.will.seq, 2);
    assert_eq!(p.cooldown_ends, Some(at(1000 + 14 * DAY)));
    assert_eq!(p.effective_at, Some(at(1000 + 14 * DAY)));
    // ちょうど: 効く
    let r = run(&h, &n, at(1000 + 14 * DAY), pulses.clone()).unwrap();
    assert_eq!(seq_of(&r), 2);
    assert!(r.pending.is_none());
    // 過ぎた後
    let r = run(&h, &n, at(1000 + 14 * DAY + 1), pulses).unwrap();
    assert_eq!(seq_of(&r), 2);
}

#[test]
fn the_cooldown_clock_starts_only_when_the_watcher_announces() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s2 = Spec::new(&k, 2);
    s2.grace = "3d";
    let v2 = s2.text();
    let h = history(&[&v1, &v2]);
    // 通知が無い: commit の時刻（本人が書ける）は使わない。何年たっても効かない
    let r = run(&h, &[], at(100 * 365 * DAY), vec![at(100 * 365 * DAY - 1)]).unwrap();
    assert_eq!(seq_of(&r), 1);
    let p = r.pending.unwrap();
    assert_eq!(p.notice_at, None);
    assert_eq!(p.cooldown_ends, None);
    assert_eq!(p.effective_at, None);
    assert!(p
        .describe(at(0))
        .iter()
        .any(|l| l.contains("通知してから始まります")));
}

#[test]
fn a_new_version_cannot_shorten_its_own_wait() {
    let k = Key::new();
    let mut s1 = Spec::new(&k, 1);
    s1.cooldown = Some("14d");
    let v1 = s1.text();
    // 新しい版は自分の待ちを 1d に短縮する。効くまでの待ちは旧い版の 14d
    let mut s2 = Spec::new(&k, 2);
    s2.cooldown = Some("1d");
    s2.grace = "5d";
    let v2 = s2.text();
    let h = history(&[&v1, &v2]);
    let n = [notice(&v2, 2, at(0))];
    let r = run(&h, &n, at(DAY + 5), vec![at(0)]).unwrap();
    assert_eq!(seq_of(&r), 1, "短縮は効かない");
    assert_eq!(r.pending.unwrap().cooldown, TimeDelta::days(14));
    let r = run(&h, &n, at(14 * DAY), vec![at(0)]).unwrap();
    assert_eq!(seq_of(&r), 2);
}

#[test]
fn a_longer_wait_applies_only_to_the_next_change() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s2 = Spec::new(&k, 2);
    s2.cooldown = Some("30d");
    s2.grace = "5d";
    let v2 = s2.text();
    let mut s3 = Spec::new(&k, 3);
    s3.cooldown = Some("30d");
    s3.grace = "6d";
    let v3 = s3.text();
    let h = history(&[&v1, &v2, &v3]);
    let n = [notice(&v2, 2, at(0)), notice(&v3, 3, at(20 * DAY))];
    let pulses = vec![at(0), at(19 * DAY)];
    // seq 2 は旧い版(1)の 14d で効く。seq 3 は seq 2 の 30d を待つ
    let r = run(&h, &n, at(20 * DAY + 29 * DAY), pulses.clone()).unwrap();
    assert_eq!(seq_of(&r), 2);
    assert_eq!(r.pending.as_ref().unwrap().cooldown, TimeDelta::days(30));
    let r = run(
        &h,
        &n,
        at(20 * DAY + 30 * DAY),
        vec![at(0), at(19 * DAY), at(49 * DAY)],
    )
    .unwrap();
    assert_eq!(seq_of(&r), 3);
}

#[test]
fn a_clock_that_goes_back_never_shortens_the_wait() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s2 = Spec::new(&k, 2);
    s2.grace = "4d";
    let v2 = s2.text();
    let h = history(&[&v1, &v2]);
    let n = [notice(&v2, 2, at(10 * DAY))];
    // いまが通知より前（時計が戻った）。落ちず、旧い版のまま
    let r = run(&h, &n, at(DAY), vec![at(0)]).unwrap();
    assert_eq!(seq_of(&r), 1);
    let p = r.pending.unwrap();
    assert_eq!(p.effective_at, Some(at(24 * DAY)));
    assert!(p.describe(at(DAY)).iter().any(|l| l.contains("あと")));
}

#[test]
fn the_wait_is_not_enough_without_a_pulse_so_the_owner_must_show_up() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s2 = Spec::new(&k, 2);
    s2.grace = "4d";
    let v2 = s2.text();
    let h = history(&[&v1, &v2]);
    let n = [notice(&v2, 2, at(0))];
    // 最後の脈が古く、待ちが過ぎた時に「脈あり」でない（warn_after 30d を過ぎた）→ 効かない
    let now = at(60 * DAY);
    let r = run(&h, &n, now, vec![at(-20 * DAY)]).unwrap();
    assert_eq!(seq_of(&r), 1);
    let p = r.pending.unwrap();
    assert_eq!(p.cooldown_ends, Some(at(14 * DAY)));
    assert_eq!(p.effective_at, None);
    // 本人の脈が来た時刻に効く
    let r = run(&h, &n, now, vec![at(-20 * DAY), at(50 * DAY)]).unwrap();
    assert_eq!(seq_of(&r), 2);
    // 脈が待ちの終わりのちょうど前に来ていれば、待ちの終わりに効く
    let r = run(&h, &n, at(14 * DAY), vec![at(-20 * DAY), at(14 * DAY - 1)]).unwrap();
    assert_eq!(seq_of(&r), 2);
}

// ---- seq の全パターン ----

#[test]
fn a_regressed_seq_is_flagged_and_the_largest_seq_still_wins() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s3 = Spec::new(&k, 3);
    s3.grace = "3d";
    let v3 = s3.text();
    let mut s2 = Spec::new(&k, 2);
    s2.grace = "9d";
    let v2 = s2.text();
    // 履歴: 1, 3, 2（先頭が 2 に戻された）
    let h = history(&[&v1, &v3, &v2]);
    let n = [notice(&v3, 3, at(0))];
    let r = run(&h, &n, at(1), vec![at(0)]).unwrap();
    assert!(r.anomalies.iter().any(|a| matches!(
        a,
        Anomaly::Regressed {
            seq: 2,
            max_before: 3,
            ..
        }
    )));
    assert_eq!(r.tip_text, v2, "先頭は戻された版");
    // 最大の seq（3）が保留。戻された 2 は、通知も無いので効かない
    assert_eq!(seq_of(&r), 1);
    assert_eq!(r.pending.unwrap().version.will.seq, 3);
}

#[test]
fn rolling_the_head_back_to_an_old_signed_will_changes_nothing() {
    let k = Key::new();
    let mut s1 = Spec::new(&k, 1);
    s1.action = "preserve";
    let v1 = s1.text();
    let mut s2 = Spec::new(&k, 2);
    s2.grace = "3d";
    let v2 = s2.text();
    // seq 2 が効いた後に、先頭が seq 1（署名つきの古い写し）に差し替えられた
    let h = history(&[&v1, &v2, &v1]);
    let n = [notice(&v2, 2, at(0))];
    let r = run(&h, &n, at(30 * DAY), vec![at(29 * DAY)]).unwrap();
    assert_eq!(seq_of(&r), 2);
    assert!(r.anomalies.iter().any(|a| matches!(
        a,
        Anomaly::Regressed {
            seq: 1,
            max_before: 2,
            ..
        }
    )));
}

#[test]
fn the_same_content_repeated_is_not_a_problem() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let r = run(&history(&[&v1, &v1, &v1]), &[], at(0), vec![]).unwrap();
    assert_eq!(seq_of(&r), 1);
    assert!(r.anomalies.is_empty());
}

#[test]
fn gaps_in_seq_are_reported_but_not_refused() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s5 = Spec::new(&k, 5);
    s5.grace = "3d";
    let v5 = s5.text();
    let r = run(
        &history(&[&v1, &v5]),
        &[notice(&v5, 5, at(0))],
        at(14 * DAY),
        vec![at(0)],
    )
    .unwrap();
    assert!(r.anomalies.contains(&Anomaly::Gap { from: 1, to: 5 }));
    assert_eq!(seq_of(&r), 5, "欠番は警告だけ。待ちは通常どおり");
}

#[test]
fn the_same_seq_with_different_content_is_not_trusted() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut a = Spec::new(&k, 2);
    a.grace = "3d";
    let a = a.text();
    let mut b = Spec::new(&k, 2);
    b.grace = "4d";
    let b = b.text();
    let h = history(&[&v1, &a, &b]);
    // 通知が無ければ、どちらも数えない
    let r = run(&h, &[], at(100 * DAY), vec![at(100 * DAY)]).unwrap();
    assert_eq!(seq_of(&r), 1);
    assert!(r.pending.is_none());
    assert!(r.anomalies.contains(&Anomaly::SameSeqDifferent {
        seq: 2,
        resolved: false
    }));
    // 見張りが通知した指紋と一致する版だけを数える（後から足された別の中身は、通知の記録に負ける）
    let n = [notice(&a, 2, at(0))];
    let r = run(&h, &n, at(14 * DAY), vec![at(0)]).unwrap();
    assert_eq!(seq_of(&r), 2);
    assert_eq!(r.effective.digest, fingerprint(a.as_bytes()));
    assert!(r.anomalies.contains(&Anomaly::SameSeqDifferent {
        seq: 2,
        resolved: true
    }));
}

#[test]
fn an_unsigned_version_in_the_middle_is_flagged_and_skipped() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let unsigned = {
        let t = Spec::new(&k, 2).text();
        t[..t.find("-----BEGIN SSH SIGNATURE-----").unwrap()].to_string()
    };
    let mut s3 = Spec::new(&k, 3);
    s3.grace = "3d";
    let v3 = s3.text();
    let r = run(
        &history(&[&v1, &unsigned, &v3]),
        &[notice(&v3, 3, at(0))],
        at(14 * DAY),
        vec![at(0)],
    )
    .unwrap();
    assert!(r.anomalies.iter().any(|a| matches!(
        a,
        Anomaly::Invalid {
            problem: Problem::Unsigned,
            ..
        }
    )));
    assert_eq!(seq_of(&r), 3);
}

#[test]
fn an_unsigned_or_broken_tip_makes_everything_unknown() {
    let k = Key::new();
    let other = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let unsigned = {
        let t = Spec::new(&k, 2).text();
        t[..t.find("-----BEGIN SSH SIGNATURE-----").unwrap()].to_string()
    };
    assert!(matches!(
        run(&history(&[&v1, &unsigned]), &[], at(0), vec![]),
        Err(Blocked::Tip(WillError::BadSignature(_)))
    ));
    // 別の鍵で署名したもの（author と合わない）
    let mut forged = Spec::new(&k, 2);
    forged.signer = &other;
    let forged = forged.text();
    assert!(matches!(
        run(&history(&[&v1, &forged]), &[], at(0), vec![]),
        Err(Blocked::Tip(WillError::BadSignature(_)))
    ));
    // 解釈できない
    assert!(matches!(
        run(
            &history(&[&v1, "これは WILL ではない\n"]),
            &[],
            at(0),
            vec![]
        ),
        Err(Blocked::Tip(WillError::BadSignature(_)))
    ));
    // 署名は正しいが、知らないキーがある
    let unknown = Spec::new(&k, 2).text();
    let body = unknown[..unknown.find("-----BEGIN SSH SIGNATURE-----").unwrap()]
        .replace("[pulse]", "extra = 1\n\n[pulse]");
    let unknown = format!("{body}{}", k.sign("will-file", &body));
    assert!(matches!(
        run(&history(&[&v1, &unknown]), &[], at(0), vec![]),
        Err(Blocked::Tip(WillError::Unreadable(_)))
    ));
}

#[test]
fn another_format_is_flagged_and_never_effective() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let v9 = Spec::new(&k, 2).text().replace("will/0", "will/9");
    let v3 = Spec::new(&k, 3).text();
    let r = run(&history(&[&v1, &v9, &v3]), &[], at(0), vec![]).unwrap();
    assert!(r.anomalies.iter().any(|a| matches!(
        a,
        Anomaly::Invalid { problem: Problem::OtherFormat(f), .. } if f == "will/9"
    )));
    // 先頭が知らない format なら、全体を実行しない
    assert!(matches!(
        run(&history(&[&v1, &v9]), &[], at(0), vec![]),
        Err(Blocked::Tip(WillError::Unreadable(_)))
    ));
}

#[test]
fn deleted_oversized_and_binary_versions_are_never_effective() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut h = history(&[&v1, &v1, &v1]);
    h.candidates[1].body = Body::Absent;
    h.candidates[2].body = Body::Text(v1.clone());
    let r = run(&h, &[], at(0), vec![]).unwrap();
    assert!(r.anomalies.iter().any(|a| matches!(
        a,
        Anomaly::Invalid {
            problem: Problem::Absent,
            ..
        }
    )));
    for body in [
        Body::TooLarge,
        Body::NotText,
        Body::Text("あ".repeat(100_000)),
    ] {
        let mut h = history(&[&v1, &v1, &v1]);
        h.candidates[1].body = body;
        let r = run(&h, &[], at(0), vec![]).unwrap();
        assert!(r
            .anomalies
            .iter()
            .any(|a| matches!(a, Anomaly::Invalid { .. })));
        assert_eq!(seq_of(&r), 1);
    }
    // 先頭の削除・巨大・空の履歴は不明
    for body in [Body::Absent, Body::TooLarge, Body::NotText] {
        let mut h = history(&[&v1, &v1]);
        h.candidates[1].body = body;
        assert!(run(&h, &[], at(0), vec![]).is_err());
    }
    let empty = RawHistory {
        candidates: vec![],
        completeness: Completeness::Complete,
    };
    assert_eq!(
        run(&empty, &[], at(0), vec![]).unwrap_err(),
        Blocked::TipAbsent
    );
}

#[test]
fn no_valid_version_at_all_is_unknown() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let v1b = Spec::new(&k, 1).text().replace("30d", "29d");
    // 同じ seq の別内容しか無い（どちらも数えない）
    let err = run(&history(&[&v1, &v1b]), &[], at(0), vec![]);
    // 先頭は読めるが、有効な版が決まらない
    assert!(matches!(
        err,
        Err(Blocked::NoValidVersion) | Err(Blocked::Tip(_))
    ));
}

#[test]
fn a_shallow_or_cut_history_is_unconfirmed_and_unknown() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut h = history(&[&v1]);
    h.completeness = Completeness::Incomplete("浅い clone".into());
    let err = run(&h, &[], at(0), vec![]).unwrap_err();
    assert!(matches!(&err, Blocked::Incomplete(m) if m.contains("浅い")));
    assert!(err.describe().contains("未確認"));
    // 件数の上限を超えた入力も、読まずに不明
    let many = RawHistory {
        candidates: (0..=MAX_VERSIONS).map(|i| candidate(i, &v1)).collect(),
        completeness: Completeness::Complete,
    };
    assert!(matches!(
        run(&many, &[], at(0), vec![]),
        Err(Blocked::Incomplete(_))
    ));
    // 上限ちょうどは読める
    let exact = RawHistory {
        candidates: (0..MAX_VERSIONS).map(|i| candidate(i, &v1)).collect(),
        completeness: Completeness::Complete,
    };
    assert!(run(&exact, &[], at(0), vec![]).is_ok());
}

#[test]
fn the_largest_possible_seq_does_not_overflow() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let top = i64::MAX as u64;
    let mut big = Spec::new(&k, top);
    big.grace = "3d";
    let big = big.text();
    let r = run(
        &history(&[&v1, &big]),
        &[notice(&big, top, at(0))],
        at(14 * DAY),
        vec![at(0)],
    )
    .unwrap();
    // 離れすぎた seq は有効にならない（取り消しを封じられないため）。オーバーフローもしない
    assert_eq!(seq_of(&r), 1);
    assert!(r.anomalies.contains(&Anomaly::Gap { from: 1, to: top }));
    assert!(r.anomalies.contains(&Anomaly::SeqTooFar {
        seq: top,
        effective: 1
    }));
}

// ---- 履歴の書き換え（force push）の検出 ----

#[test]
fn an_announced_seq_that_vanished_from_history_is_detected() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s2 = Spec::new(&k, 2);
    s2.grace = "3d";
    let v2 = s2.text();
    let n = [notice(&v2, 2, at(0))];
    // 履歴が seq 1 だけに巻き戻された（force push）
    let err = run(&history(&[&v1]), &n, at(DAY), vec![at(0)]).unwrap_err();
    assert_eq!(
        err,
        Blocked::Rewritten {
            announced: 2,
            found: Some(1)
        }
    );
    assert!(err.describe().contains("書き換え"));
    // 同じ seq 2 でも、通知した指紋と違う中身にすり替えられた
    let mut other = Spec::new(&k, 2);
    other.grace = "8d";
    let other = other.text();
    assert!(matches!(
        run(&history(&[&v1, &other]), &n, at(DAY), vec![at(0)]),
        Err(Blocked::Rewritten { announced: 2, .. })
    ));
    // 本人が、それより大きい seq で署名し直せば、先へ進める
    let mut s3 = Spec::new(&k, 3);
    s3.grace = "9d";
    let v3 = s3.text();
    assert!(run(&history(&[&v1, &v3]), &n, at(DAY), vec![at(0)]).is_ok());
    // 通知が1つも無い履歴の書き換えは、見つけられない（限界）
    assert!(run(&history(&[&v1]), &[], at(DAY), vec![]).is_ok());
}

// ---- 取り消し・署名者の変更・途中の版 ----

#[test]
fn re_signing_the_old_content_with_a_higher_seq_takes_effect_at_once() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s2 = Spec::new(&k, 2);
    s2.grace = "3d";
    let v2 = s2.text();
    // 本人が seq 3 で、seq 1 と同じ内容に署名し直して取り消す
    let v3 = Spec::new(&k, 3).text();
    let h = history(&[&v1, &v2, &v3]);
    let n = [notice(&v2, 2, at(0))];
    let r = run(&h, &n, at(DAY), vec![at(0)]).unwrap();
    assert_eq!(seq_of(&r), 3, "実質の変更が無い版は、待たずに有効");
    assert!(r.pending.is_none());
    assert_eq!(r.effective.will.grace, TimeDelta::days(30));
}

#[test]
fn a_version_superseded_before_it_matures_never_takes_effect() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s2 = Spec::new(&k, 2);
    s2.grace = "3d";
    let v2 = s2.text();
    let mut s3 = Spec::new(&k, 3);
    s3.grace = "4d";
    let v3 = s3.text();
    let h = history(&[&v1, &v2, &v3]);
    // seq 3 が通知された時、seq 2 はまだ待ちの中
    let n = [notice(&v2, 2, at(0)), notice(&v3, 3, at(5 * DAY))];
    let r = run(&h, &n, at(30 * DAY), vec![at(29 * DAY)]).unwrap();
    assert_eq!(
        seq_of(&r),
        3,
        "seq 3 の待ちは seq 1 の 14d: 5d + 14d で効く"
    );
    // seq 2 の内容（grace 3d）は一度も効いていない
    let r = run(&h, &n, at(10 * DAY), vec![at(9 * DAY)]).unwrap();
    assert_eq!(seq_of(&r), 1);
    assert_eq!(r.pending.unwrap().version.will.seq, 3);
}

#[test]
fn an_intermediate_version_that_matured_in_time_is_effective() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut s2 = Spec::new(&k, 2);
    s2.grace = "3d";
    let v2 = s2.text();
    let mut s3 = Spec::new(&k, 3);
    s3.grace = "4d";
    let v3 = s3.text();
    let h = history(&[&v1, &v2, &v3]);
    let n = [notice(&v2, 2, at(0)), notice(&v3, 3, at(20 * DAY))];
    let r = run(&h, &n, at(21 * DAY), vec![at(20 * DAY)]).unwrap();
    assert_eq!(seq_of(&r), 2, "seq 2 は 14d で効いてから、seq 3 が来た");
    assert_eq!(r.pending.unwrap().version.will.seq, 3);
}

#[test]
fn a_changed_author_needs_a_pulse_from_the_old_key_after_the_announcement() {
    let old = Key::new();
    let new = Key::new();
    let v1 = Spec::new(&old, 1).text();
    let mut s2 = Spec::new(&new, 2);
    s2.grace = "3d";
    let v2 = s2.text();
    let h = history(&[&v1, &v2]);
    let n = [notice(&v2, 2, at(10 * DAY))];
    // 待ち（14d）が過ぎても、通知より前の脈しかなければ効かない
    let now = at(10 * DAY + 14 * DAY + 5);
    let r = run(&h, &n, now, vec![at(9 * DAY)]).unwrap();
    assert_eq!(seq_of(&r), 1);
    let p = r.pending.as_ref().unwrap();
    assert!(p.author_changed);
    assert_eq!(p.effective_at, None);
    assert!(p
        .diff
        .lines()
        .iter()
        .any(|l| l.contains("署名者") && l.contains("SHA256:")));
    // 旧い鍵の脈が通知より後に来れば効く
    let r = run(&h, &n, now, vec![at(9 * DAY), at(12 * DAY)]).unwrap();
    assert_eq!(seq_of(&r), 2);
    // 待ちの途中の脈は、待ちの終わりに効く（待ちは短くならない）
    let r = run(&h, &n, at(10 * DAY + 14 * DAY - 1), vec![at(12 * DAY)]).unwrap();
    assert_eq!(seq_of(&r), 1);
}

#[test]
fn a_push_only_attacker_with_their_own_key_cannot_take_over_without_the_old_key() {
    let owner = Key::new();
    let attacker = Key::new();
    let v1 = Spec::new(&owner, 1).text();
    let mut evil = Spec::new(&attacker, 2);
    evil.grace = "1d";
    let evil = evil.text();
    let h = history(&[&v1, &evil]);
    let n = [notice(&evil, 2, at(0))];
    // 本人は不在（脈が来ない）。何年待っても、旧い版のまま
    let r = run(&h, &n, at(10 * 365 * DAY), vec![at(-DAY)]).unwrap();
    assert_eq!(seq_of(&r), 1);
    assert!(r.pending.is_some());
}

#[test]
fn pulses_are_read_with_the_key_of_the_version_that_is_effective_then() {
    let old = Key::new();
    let new = Key::new();
    let v1 = Spec::new(&old, 1).text();
    let mut s2 = Spec::new(&new, 2);
    s2.grace = "29d";
    let v2 = s2.text();
    let h = history(&[&v1, &v2]);
    let n = [notice(&v2, 2, at(0))];
    let seen = std::cell::RefCell::new(Vec::new());
    let old_public = old.public.clone();
    let r = resolve(&h, &n, at(14 * DAY), false, &|w: &Will| {
        seen.borrow_mut().push(w.author.clone());
        vec![at(DAY)]
    })
    .unwrap();
    assert_eq!(seq_of(&r), 2);
    assert_eq!(seen.borrow().as_slice(), [old_public]);
}

// ---- 差分と、秘密・個人情報 ----

fn pending_diff(a: &str, b: &str, k: &Key) -> Vec<String> {
    let _ = k;
    let h = history(&[a, b]);
    let r = run(&h, &[], at(0), vec![]).unwrap();
    r.pending.unwrap().diff.lines()
}

#[test]
fn the_diff_shows_destinations_heirs_periods_and_stanch() {
    let k = Key::new();
    let base = |extra: &str, grace: &str| {
        let body = format!(
            "# WILL\n\n残す。\n\n```will\nformat = \"will/0\"\nseq = {{SEQ}}\nauthor = \"{}\"\n\n[pulse]\nwarn_after = \"30d\"\ngrace = \"{grace}\"\n\n{extra}\n```\n",
            k.public
        );
        body
    };
    let sign = |seq: u64, text: String| {
        let body = text.replace("{SEQ}", &seq.to_string());
        format!("{body}{}", k.sign("will-file", &body))
    };
    let old = sign(
        1,
        base(
            "[[owned]]\nid = \"repo\"\nkind = \"github-repo\"\nref = \"github.com/example/notes\"\naction = \"preserve\"\n\n[[stanch]]\nstep = \"stop-billing\"\nwhen = \"first\"\nref = \"cloudflare:account\"\n",
            "30d",
        ),
    );
    let new = sign(
        2,
        base(
            "[[owned]]\nid = \"repo\"\nkind = \"github-repo\"\nref = \"github.com/example/notes\"\naction = \"inherit\"\nheirs = [\"github:heir-a\", \"github:heir-b\"]\naccept_within = \"20d\"\nfallback = \"close\"\n\n[[owned]]\nid = \"extra\"\nkind = \"github-repo\"\nref = \"github.com/example/extra\"\naction = \"close\"\nclose = { export_window = \"9d\" }\n",
            "3d",
        ),
    );
    let lines = pending_diff(&old, &new, &k).join("\n");
    for needle in [
        "警告から発動までの猶予（grace）: 30日 → 3日",
        "持ち物 repo の行き先: preserve → inherit",
        "github:heir-a → github:heir-b",
        "受け入れの期限",
        "持ち物 extra を追加",
        "持ち出しの期間=9日",
        "止血（書いた順が実行の順）: stop-billing（最初） cloudflare:account → なし",
    ] {
        assert!(lines.contains(needle), "{needle}\n{lines}");
    }
    // 鍵の本文や鍵コメントは出ない
    assert!(!lines.contains(&k.public));
}

#[test]
fn nothing_secret_or_personal_travels_into_the_diff() {
    let k = Key::new();
    let secret = "ghp_Q7xK2mP9vL4nR8sT1wY5zB3cD6fG0hJ2kM4n";
    let v1 = Spec::new(&k, 1).text();
    let mut v2 = Spec::new(&k, 2);
    v2.human = "# WILL\n\n家族の花子さん（8歳）へ\n";
    let mut text = v2.text();
    // 持ち物の ref に秘密らしい名前、拡張に個人情報を置く（署名者は本人の鍵なので、署名は通る）
    let body_start = text.find("```will").unwrap();
    let sig_start = text.find("-----BEGIN SSH SIGNATURE-----").unwrap();
    let mut body = text[..sig_start].to_string();
    body = body.replacen(
        "ref = \"github.com/example/notes\"",
        &format!("ref = \"github.com/example/{secret}\""),
        1,
    );
    body = body.replacen(
        "\n```\n",
        "\n\n[ext.\"x/1\"]\ncritical = false\nname = \"山田花子 1990-01-01 hanako@example.test\"\n```\n",
        1,
    );
    let _ = body_start;
    text = format!("{body}{}", k.sign("will-file", &body));
    let h = history(&[&v1, &text]);
    let r = run(&h, &[notice(&text, 2, at(0))], at(DAY), vec![at(0)]).unwrap();
    let p = r.pending.unwrap();
    let shown = format!(
        "{}\n{}",
        p.diff.lines().join("\n"),
        p.describe(at(DAY)).join("\n")
    );
    assert!(!shown.contains(secret), "{shown}");
    assert!(shown.contains("表示しません"), "{shown}");
    for personal in ["山田花子", "hanako", "1990", "花子"] {
        assert!(!shown.contains(personal), "{personal}: {shown}");
    }
    assert!(
        shown.contains("拡張 x/1 を追加（中身は表示しません）"),
        "{shown}"
    );
    assert!(p.human_changed);
}

#[test]
fn an_unconsented_family_url_is_not_shown_and_long_values_are_cut() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let mut v2 = Spec::new(&k, 2);
    v2.grace = "3d";
    let mut text = v2.text();
    let sig_start = text.find("-----BEGIN SSH SIGNATURE-----").unwrap();
    let mut body = text[..sig_start].to_string();
    body = body.replacen(
        "\n```\n",
        "\n\n[family]\nsupport_url = \"https://example.org/support\"\nconsented = false\n```\n",
        1,
    );
    text = format!("{body}{}", k.sign("will-file", &body));
    let r = run(&history(&[&v1, &text]), &[], at(0), vec![]).unwrap();
    let shown = r.pending.unwrap().diff.lines().join("\n");
    assert!(!shown.contains("example.org"), "{shown}");
    assert!(shown.contains("送り先は表示しません"));
    assert_eq!(will_core::diff::safe(&"あ".repeat(500)).chars().count(), 81);
}

#[test]
fn a_huge_diff_is_cut_to_a_fixed_number_of_lines() {
    let k = Key::new();
    let item = |i: usize, action: &str| {
        format!("[[owned]]\nid = \"r{i}\"\nkind = \"github-repo\"\nref = \"github.com/example/r{i}\"\naction = \"{action}\"\n")
    };
    let build = |seq: u64, action: &str| {
        let items: String = (0..150)
            .map(|i| item(i, action))
            .collect::<Vec<_>>()
            .join("\n");
        let items = if action == "close" {
            items.replace(
                "action = \"close\"",
                "action = \"close\"\nclose = { export_window = \"3d\" }",
            )
        } else {
            items
        };
        let body = format!(
            "# W\n\n```will\nformat = \"will/0\"\nseq = {seq}\nauthor = \"{}\"\n\n[pulse]\nwarn_after = \"30d\"\ngrace = \"30d\"\n\n{items}\n```\n",
            k.public
        );
        format!("{body}{}", k.sign("will-file", &body))
    };
    let (a, b) = (build(1, "preserve"), build(2, "close"));
    let r = run(&history(&[&a, &b]), &[], at(0), vec![]).unwrap();
    let d = r.pending.unwrap().diff;
    assert_eq!(d.changes.len(), will_core::diff::MAX_LINES);
    assert!(d.omitted > 0);
    assert!(d.lines().last().unwrap().contains("省略"));
}

// ---- 取り消し（レビュー指摘 M1・M2・S2） ----

/// v1（本人 K1, seq 1）→ v2（攻撃者 K2, seq 2）→ v3（K1, seq 3, v1 と同じ中身 = 取り消し）。
fn revocation_case() -> (Key, Key, [String; 3]) {
    let k1 = Key::new();
    let k2 = Key::new();
    let v1 = Spec::new(&k1, 1).text();
    let v2 = Spec::new(&k2, 2).text();
    let v3 = Spec::new(&k1, 3).text();
    (k1, k2, [v1, v2, v3])
}

#[test]
fn a_revocation_survives_the_owners_next_ordinary_ping() {
    let (k1, _k2, [v1, v2, v3]) = revocation_case();
    let h = history(&[&v1, &v2, &v3]);
    let n = [notice(&v2, 2, at(0)), notice(&v3, 3, at(DAY))];
    // 取り消しの後、本人が day16 に通常の ping をしても、攻撃者の版は有効にならない
    let pulses = vec![at(-DAY), at(16 * DAY)];
    let r = run(&h, &n, at(16 * DAY), pulses).unwrap();
    assert_eq!(seq_of(&r), 3);
    assert_eq!(r.effective.will.author, k1.public, "有効なのは本人の鍵の版");
    assert!(r.pending.is_none());
}

#[test]
fn a_revocation_without_its_own_notice_still_wins_and_asks_to_be_recorded() {
    let (_k1, _k2, [v1, v2, v3]) = revocation_case();
    let h = history(&[&v1, &v2, &v3]);
    // 取り消しの通知がまだ無い（見張りが動く前）
    let n = [notice(&v2, 2, at(0))];
    let pulses = vec![at(-DAY), at(16 * DAY)];
    let r = run(&h, &n, at(16 * DAY), pulses).unwrap();
    assert_eq!(seq_of(&r), 3);
    assert_eq!(r.unrecorded.as_ref().map(|v| v.will.seq), Some(3));
}

#[test]
fn a_version_that_took_effect_before_the_revocation_stays() {
    let (_k1, _k2, [v1, v2, v3]) = revocation_case();
    let h = history(&[&v1, &v2, &v3]);
    // v2 は day14 に待ちが明け、day14 の脈で有効になった。取り消しの通知はそれより後（day20）
    let n = [notice(&v2, 2, at(0)), notice(&v3, 3, at(20 * DAY))];
    let pulses = vec![at(-DAY), at(15 * DAY)];
    let r = run(&h, &n, at(21 * DAY), pulses).unwrap();
    // v2（K2）が有効になった後の、旧い鍵の取り消しは通らない: v3 は鍵が戻る保留の版
    assert_eq!(seq_of(&r), 2);
    assert_eq!(r.pending.as_ref().map(|p| p.version.will.seq), Some(3));
}

#[test]
fn a_huge_seq_cannot_lock_out_a_revocation() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let v2 = {
        let mut s = Spec::new(&k, i64::MAX as u64);
        s.grace = "3d";
        s.text()
    };
    let h = history(&[&v1, &v2]);
    let n = [notice(&v2, i64::MAX as u64, at(0))];
    let r = run(&h, &n, at(20 * DAY), vec![at(DAY)]);
    // 巨大な seq の版は有効にならず、警告になる
    let r = r.unwrap();
    assert_eq!(seq_of(&r), 1);
    assert!(r.pending.is_none());
    assert!(r
        .anomalies
        .iter()
        .any(|a| matches!(a, Anomaly::SeqTooFar { .. })));
}

#[test]
fn a_seq_within_the_allowed_distance_is_ordinary() {
    let k = Key::new();
    let v1 = Spec::new(&k, 1).text();
    let v2 = {
        let mut s = Spec::new(&k, 1 + will_core::history::MAX_SEQ_JUMP);
        s.grace = "3d";
        s.text()
    };
    let h = history(&[&v1, &v2]);
    let r = run(&h, &[], at(0), vec![]).unwrap();
    assert!(r.pending.is_some());
}

#[test]
fn the_side_signed_by_the_old_key_wins_a_same_seq_conflict() {
    let k1 = Key::new();
    let k2 = Key::new();
    let v1 = Spec::new(&k1, 1).text();
    let a = {
        let mut s = Spec::new(&k1, 2);
        s.grace = "3d";
        s.text()
    };
    let b = Spec::new(&k2, 2).text();
    let h = history(&[&v1, &b, &a]);
    let r = run(&h, &[], at(0), vec![]).unwrap();
    assert_eq!(r.pending.as_ref().unwrap().version.will.author, k1.public);
    assert!(r.anomalies.iter().any(|a| matches!(
        a,
        Anomaly::SameSeqDifferent {
            seq: 2,
            resolved: true
        }
    )));
}

// ---- 再レビューの指摘（M1'・S1'）----

fn with_time(h: &mut RawHistory, index: usize, when: DateTime<Utc>) {
    h.candidates[index].time = Some(when);
}

/// 取り消しを、同じ seq の囮・先に置いた囮と組み合わせた時も、本人側が取り消しとして認識される。
#[test]
fn decoys_at_the_same_or_later_seqs_do_not_hide_the_revocation() {
    let (k1, k2, [v1, v2, v3]) = revocation_case();
    // 囮: 攻撃者の鍵で署名した seq 3（v2 と同内容・別内容）、seq 4〜8
    let decoy_same = Spec::new(&k2, 3).text();
    let decoy_other = {
        let mut s = Spec::new(&k2, 3);
        s.grace = "5d";
        s.text()
    };
    let later: Vec<String> = (4..=8).map(|n| Spec::new(&k2, n).text()).collect();
    let pulses = vec![at(-DAY), at(16 * DAY)];
    let n = [notice(&v2, 2, at(0))];
    // 囮が取り消しの前・後
    let mut orders: Vec<Vec<&str>> = vec![
        vec![&v1, &v2, &decoy_same, &v3],
        vec![&v1, &v2, &v3, &decoy_same],
        vec![&v1, &v2, &decoy_other, &v3],
        vec![&v1, &v2, &v3, &decoy_other],
    ];
    // 先に seq 4〜8 に囮を置かれ、本人は seq 3
    let mut many: Vec<&str> = vec![&v1, &v2, &v3];
    many.extend(later.iter().map(String::as_str));
    orders.push(many);
    for order in orders {
        let r = run(&history(&order), &n, at(16 * DAY), pulses.clone()).unwrap();
        assert_eq!(r.effective.will.author, k1.public, "{order:?}");
        assert_eq!(r.effective.will.seq, 3);
    }
    // 通知の無い間に、取り消しとして記録を求める（囮があっても）
    let r = run(
        &history(&[&v1, &v2, &decoy_same, &v3]),
        &n,
        at(16 * DAY),
        pulses.clone(),
    )
    .unwrap();
    assert_eq!(
        r.unrecorded.as_ref().map(|v| v.will.author.clone()),
        Some(k1.public.clone())
    );
    // 取り消しが seq 4（seq 3 は囮に取られた）でも同じ
    let r4 = Spec::new(&k1, 4).text();
    let r = run(
        &history(&[&v1, &v2, &decoy_same, &r4]),
        &n,
        at(16 * DAY),
        pulses,
    )
    .unwrap();
    assert_eq!(r.effective.will.author, k1.public);
    assert_eq!(r.effective.will.seq, 4);
}

/// 取り消しの通知が、本人の通常の ping より後に記録されても、結果が反転しない
/// （取り消しの commit の時刻が、ping より前なら）。
#[test]
fn a_late_recording_does_not_flip_the_result_when_the_commit_was_earlier() {
    let (k1, _k2, [v1, v2, v3]) = revocation_case();
    let mut h = history(&[&v1, &v2, &v3]);
    with_time(&mut h, 2, at(15 * DAY));
    let pulses = vec![at(-DAY), at(16 * DAY)];
    // 通知は day17（ping の後）
    let n = [notice(&v2, 2, at(0)), notice(&v3, 3, at(17 * DAY))];
    let r = run(&h, &n, at(18 * DAY), pulses.clone()).unwrap();
    assert_eq!(r.effective.will.author, k1.public);
    // 通知が無い間と同じ結果（反転しない）
    let r = run(&h, &n[..1], at(18 * DAY), pulses).unwrap();
    assert_eq!(r.effective.will.author, k1.public);
}

/// commit の日時を未来に偽っても、取り消しの時刻は遅くならない（通知の時刻のほうが早ければそちら）。
#[test]
fn a_forged_later_commit_time_cannot_delay_a_revocation() {
    let (k1, _k2, [v1, v2, v3]) = revocation_case();
    let mut h = history(&[&v1, &v2, &v3]);
    with_time(&mut h, 2, at(40 * DAY));
    let n = [notice(&v2, 2, at(0)), notice(&v3, 3, at(DAY))];
    let r = run(&h, &n, at(30 * DAY), vec![at(-DAY), at(16 * DAY)]).unwrap();
    assert_eq!(r.effective.will.author, k1.public);
}
