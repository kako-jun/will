//! 脈の有効性。迷うものは数えない。時刻はすべて固定値。

mod common;

use chrono::{DateTime, Utc};
use common::Key;
use will_core::pulse::{check, fingerprint, payload, Checked, Comment, Rejected};
use will_core::sig;

const REPO: &str = "github.com/example/notes";

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + seconds, 0).unwrap()
}

fn comment(body: String, server: DateTime<Utc>) -> Comment {
    Comment {
        body,
        created_at: server,
        updated_at: server,
    }
}

fn body(key: &Key, signed: &str) -> String {
    format!("{signed}{}", key.sign(sig::NAMESPACE_PING, signed))
}

fn pulse(key: &Key, claimed: DateTime<Utc>, server: DateTime<Utc>, nonce: &str) -> Comment {
    let signed = payload(REPO, &fingerprint(b"will"), claimed, nonce);
    comment(body(key, &signed), server)
}

fn run(key: &Key, comments: &[Comment]) -> Checked {
    check(comments, &key.public, REPO)
}

/// 数えず、指定の理由だけが1件になること。
fn rejected_as(key: &Key, comment: Comment, expected: Rejected) {
    let checked = run(key, &[comment]);
    assert!(checked.accepted.is_empty(), "{checked:?}");
    assert_eq!(checked.rejected, expected);
}

fn one_malformed() -> Rejected {
    Rejected {
        malformed: 1,
        ..Default::default()
    }
}

#[test]
fn ordinary_comments_are_neither_counted_nor_rejected() {
    let key = Key::new();
    let valid = pulse(&key, at(0), at(0), "n").body;
    let comments = [
        comment("生きています".into(), at(0)),
        comment(String::new(), at(0)),
        comment(format!("> {valid}"), at(0)),
        comment(format!("\u{feff}{valid}"), at(0)),
    ];
    let checked = run(&key, &comments);
    assert!(checked.accepted.is_empty());
    assert_eq!(checked.rejected.total(), 0);
}

#[test]
fn edit_time_boundary_only_unedited_pulse_counts() {
    let key = Key::new();
    for (delta, valid) in [(-1, false), (0, true), (1, false)] {
        let mut c = pulse(&key, at(0), at(0), "n");
        c.updated_at = at(delta);
        let checked = run(&key, &[c]);
        assert_eq!(checked.accepted.len(), usize::from(valid), "{delta}");
        assert_eq!(checked.rejected.edited, usize::from(!valid), "{delta}");
    }
}

#[test]
fn skew_boundary_when_the_author_clock_is_behind() {
    let key = Key::new();
    for (seconds, valid) in [(599, true), (600, true), (601, false)] {
        let checked = run(&key, &[pulse(&key, at(-seconds), at(0), "n")]);
        assert_eq!(checked.accepted.len(), usize::from(valid), "{seconds}");
        assert_eq!(checked.rejected.skewed, usize::from(!valid), "{seconds}");
    }
}

#[test]
fn skew_boundary_when_the_author_clock_is_ahead() {
    let key = Key::new();
    for (seconds, valid) in [(599, true), (600, true), (601, false)] {
        let checked = run(&key, &[pulse(&key, at(seconds), at(0), "n")]);
        assert_eq!(checked.accepted.len(), usize::from(valid), "{seconds}");
        assert_eq!(checked.rejected.skewed, usize::from(!valid), "{seconds}");
    }
}

#[test]
fn offset_notation_is_compared_as_the_same_instant() {
    let key = Key::new();
    let signed = payload(REPO, &fingerprint(b"will"), at(0), "n");
    let tokyo = at(0)
        .with_timezone(&chrono::FixedOffset::east_opt(9 * 3600).unwrap())
        .to_rfc3339();
    let signed = signed.replacen("2023-11-14T22:13:20Z", &tokyo, 1);
    assert!(signed.contains("+09:00"));
    let checked = run(&key, &[comment(body(&key, &signed), at(0))]);
    assert_eq!(checked.accepted, [at(0)]);
}

#[test]
fn the_server_time_is_what_gets_recorded() {
    let key = Key::new();
    let checked = run(&key, &[pulse(&key, at(600), at(0), "n")]);
    assert_eq!(checked.accepted, [at(0)]);
}

#[test]
fn a_stranger_signature_is_not_a_pulse() {
    let key = Key::new();
    let stranger = Key::new();
    rejected_as(
        &key,
        pulse(&stranger, at(0), at(0), "n"),
        Rejected {
            bad_signature: 1,
            ..Default::default()
        },
    );
}

#[test]
fn a_will_namespace_signature_is_not_a_pulse() {
    let key = Key::new();
    let signed = payload(REPO, &fingerprint(b"will"), at(0), "n");
    let signature = key.sign(sig::NAMESPACE_FILE, &signed);
    rejected_as(
        &key,
        comment(format!("{signed}{signature}"), at(0)),
        Rejected {
            bad_signature: 1,
            ..Default::default()
        },
    );
}

#[test]
fn rewriting_a_signed_pulse_breaks_it() {
    let key = Key::new();
    let mut c = pulse(&key, at(0), at(0), "n");
    c.body = c.body.replacen("\nn\n", "\nm\n", 1);
    rejected_as(
        &key,
        c,
        Rejected {
            bad_signature: 1,
            ..Default::default()
        },
    );
}

#[test]
fn a_pulse_copied_to_another_repository_is_not_counted() {
    let key = Key::new();
    let checked = check(
        &[pulse(&key, at(0), at(0), "n")],
        &key.public,
        "github.com/example/notes-2",
    );
    assert!(checked.accepted.is_empty());
    assert_eq!(checked.rejected.other_repo, 1);
}

#[test]
fn a_pulse_without_a_signature_is_malformed() {
    let key = Key::new();
    let signed = payload(REPO, &fingerprint(b"will"), at(0), "n");
    rejected_as(&key, comment(signed, at(0)), one_malformed());
}

#[test]
fn a_pulse_with_text_after_the_signature_is_malformed() {
    let key = Key::new();
    let mut c = pulse(&key, at(0), at(0), "n");
    c.body.push_str("追記\n");
    rejected_as(&key, c, one_malformed());
}

#[test]
fn signed_payload_with_missing_or_extra_lines_is_malformed() {
    let key = Key::new();
    let signed = payload(REPO, &fingerprint(b"will"), at(0), "n");
    for variant in [
        signed.replacen("\nn\n", "\n", 1),
        format!("{signed}extra\n"),
        format!("{signed}\n"),
    ] {
        rejected_as(&key, comment(body(&key, &variant), at(0)), one_malformed());
    }
}

#[test]
fn signed_payload_with_a_bad_field_is_malformed() {
    let key = Key::new();
    let print = fingerprint(b"will");
    let signed = payload(REPO, &print, at(0), "n");
    for (from, to) in [
        ("will-ping/0", "will-ping/1"),
        (REPO, ""),
        ("sha256:", "md5:"),
        ("2023-11-14T22:13:20Z", "2023-11-14 22:13"),
        ("\nn\n", "\n\n"),
    ] {
        let variant = signed.replacen(from, to, 1);
        assert_ne!(variant, signed);
        rejected_as(&key, comment(body(&key, &variant), at(0)), one_malformed());
    }
}

#[test]
fn a_copied_pulse_cannot_extend_the_last_time() {
    let key = Key::new();
    let original = pulse(&key, at(0), at(0), "n");
    let copy = comment(original.body.clone(), at(600));
    let checked = run(&key, &[copy, original]); // 新しい順で渡しても
    assert_eq!(checked.accepted, [at(0)]);
    assert_eq!(checked.rejected.replayed, 1);
}

#[test]
fn a_late_copy_cannot_extend_the_last_time() {
    let key = Key::new();
    let original = pulse(&key, at(0), at(0), "n");
    let copy = comment(original.body.clone(), at(601));
    let checked = run(&key, &[original, copy]);
    assert_eq!(checked.accepted, [at(0)]);
    assert_eq!(checked.rejected.skewed, 1);
}

#[test]
fn a_stranger_cannot_burn_a_nonce_before_the_author() {
    let key = Key::new();
    let stranger = Key::new();
    let checked = run(
        &key,
        &[
            pulse(&stranger, at(0), at(0), "n"),
            pulse(&key, at(1), at(1), "n"),
        ],
    );
    assert_eq!(checked.accepted, [at(1)]);
}
