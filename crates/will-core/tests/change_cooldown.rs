//! `change_cooldown`: 新しい seq の WILL が効くまでの待ち。書かなければ 14 日。

mod common;

use chrono::TimeDelta;
use common::{document, signed, Key};
use will_core::will::{load, load_with};

fn with_cooldown(key: &Key, value: Option<&str>) -> String {
    let doc = match value {
        Some(v) => document(&key.public).replacen(
            "grace = \"30d\"\n",
            &format!("grace = \"30d\"\nchange_cooldown = {v}\n"),
            1,
        ),
        None => document(&key.public),
    };
    signed(key, &doc)
}

#[test]
fn the_default_is_fourteen_days() {
    let key = Key::new();
    let will = load(&with_cooldown(&key, None)).unwrap();
    assert_eq!(will.change_cooldown, TimeDelta::days(14));
}

#[test]
fn a_written_value_is_read_in_days() {
    let key = Key::new();
    for (value, days) in [("\"1d\"", 1), ("\"14d\"", 14), ("\"90d\"", 90)] {
        let will = load(&with_cooldown(&key, Some(value))).unwrap();
        assert_eq!(will.change_cooldown, TimeDelta::days(days));
        assert!(!will.short);
    }
}

#[test]
fn bad_forms_make_the_whole_will_unreadable() {
    let key = Key::new();
    for value in ["\"0d\"", "\"14\"", "\"-1d\"", "\"1.5d\"", "14", "\"\"", "\"1w\"", "true"] {
        assert!(
            load(&with_cooldown(&key, Some(value))).is_err(),
            "{value} は解釈できない"
        );
    }
}

#[test]
fn minutes_are_only_for_tests_and_mark_the_will_short() {
    let key = Key::new();
    let text = with_cooldown(&key, Some("\"15m\""));
    assert!(load(&text).is_err(), "--allow-short が無ければ読まない");
    let will = load_with(&text, true).unwrap();
    assert_eq!(will.change_cooldown, TimeDelta::minutes(15));
    assert!(will.short);
}

#[test]
fn it_is_only_allowed_inside_pulse() {
    let key = Key::new();
    let doc = document(&key.public).replacen(
        "[pulse]\n",
        "change_cooldown = \"14d\"\n\n[pulse]\n",
        1,
    );
    assert!(load(&signed(&key, &doc)).is_err());
}
