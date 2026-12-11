//! WILL の厳格な読み取り。一つでも解釈できなければ全体を拒む。

mod common;

use common::{document, signed, Key};
use will_core::will::{load, load_with, parse_unsigned, parse_unsigned_with, WillError};

/// `from` を `to` に変えた WILL が「解釈できない」になること。
fn unreadable(author: &str, from: &str, to: &str) {
    let base = document(author);
    assert!(base.contains(from), "置き換え元がない: {from}");
    unreadable_document(&base.replacen(from, to, 1));
}

fn unreadable_document(text: &str) {
    let result = parse_unsigned(text);
    assert!(
        matches!(result, Err(WillError::Unreadable(_))),
        "受理された、または別の失敗: {result:?}\n{text}"
    );
}

fn accepted(author: &str, from: &str, to: &str) {
    let base = document(author);
    assert!(base.contains(from), "置き換え元がない: {from}");
    let text = base.replacen(from, to, 1);
    let result = parse_unsigned(&text);
    assert!(result.is_ok(), "拒まれた: {result:?}\n{text}");
}

#[test]
fn unknown_key_at_any_level_rejects_the_whole_will() {
    let key = Key::new();
    for after in ["seq = 1\n", "grace = \"30d\"\n", "action = \"preserve\"\n"] {
        unreadable(&key.public, after, &format!("{after}extra = 1\n"));
    }
}

#[test]
fn unknown_section_rejects_the_whole_will() {
    let key = Key::new();
    for section in [
        "[[rented]]",
        "[[stanch]]",
        "[family]",
        "[conditions]",
        "[change_cooldown]",
        "[pulse.extra]",
    ] {
        unreadable(
            &key.public,
            "action = \"preserve\"\n",
            &format!("action = \"preserve\"\n\n{section}\n"),
        );
    }
}

#[test]
fn one_bad_item_rejects_all_items() {
    let key = Key::new();
    unreadable(
        &key.public,
        "action = \"preserve\"\n",
        "action = \"preserve\"\n\n[[owned]]\nid = \"two\"\nkind = \"github-repo\"\n\
         ref = \"github.com/example/two\"\naction = \"delete\"\n",
    );
}

#[test]
fn unknown_actions_and_known_actions_without_their_table_are_rejected() {
    let key = Key::new();
    for action in [
        "delete",
        // 知っている行き先でも、必要な表（publish / relax / close）や欄（heirs ...）が無ければ拒む
        "publish",
        "relax",
        "close",
        "inherit",
        "transfer",
        "Preserve",
        "preserve ",
        "",
    ] {
        unreadable(&key.public, "\"preserve\"", &format!("\"{action}\""));
    }
}

#[test]
fn only_github_repo_is_a_kind() {
    let key = Key::new();
    for kind in ["gitlab-repo", "GitHub-Repo", ""] {
        unreadable(&key.public, "\"github-repo\"", &format!("\"{kind}\""));
    }
}

#[test]
fn only_format_zero_is_read() {
    let key = Key::new();
    for format in ["will/1", "will/0.1", "WILL/0", ""] {
        unreadable(&key.public, "\"will/0\"", &format!("\"{format}\""));
    }
}

#[test]
fn seq_boundary_is_one() {
    let key = Key::new();
    unreadable(&key.public, "seq = 1", "seq = 0");
    accepted(&key.public, "seq = 1", "seq = 1");
    accepted(&key.public, "seq = 1", "seq = 2");
}

#[test]
fn seq_must_be_a_single_non_negative_integer() {
    let key = Key::new();
    for seq in ["seq = -1", "seq = \"1\"", "seq = 1.0", "seq = 1\nseq = 2"] {
        unreadable(&key.public, "seq = 1", seq);
    }
}

#[test]
fn missing_required_key_is_not_filled_with_a_default() {
    let key = Key::new();
    for line in [
        "format = \"will/0\"\n",
        "seq = 1\n",
        "warn_after = \"30d\"\n",
        "grace = \"30d\"\n",
        "id = \"repo\"\n",
        "kind = \"github-repo\"\n",
        "ref = \"github.com/example/notes\"\n",
        "action = \"preserve\"\n",
    ] {
        unreadable(&key.public, line, "");
    }
}

#[test]
fn period_lower_boundary_is_one_day() {
    let key = Key::new();
    for name in ["warn_after", "grace"] {
        let from = format!("{name} = \"30d\"");
        unreadable(&key.public, &from, &format!("{name} = \"0d\""));
        accepted(&key.public, &from, &format!("{name} = \"1d\""));
        accepted(&key.public, &from, &format!("{name} = \"2d\""));
    }
}

#[test]
fn period_upper_boundary_is_36500_days() {
    let key = Key::new();
    for name in ["warn_after", "grace"] {
        let from = format!("{name} = \"30d\"");
        accepted(&key.public, &from, &format!("{name} = \"36499d\""));
        accepted(&key.public, &from, &format!("{name} = \"36500d\""));
        unreadable(&key.public, &from, &format!("{name} = \"36501d\""));
    }
}

#[test]
fn ambiguous_period_notation_is_rejected() {
    let key = Key::new();
    for value in [
        "30",
        "30h",
        "30D",
        "d",
        "",
        "-1d",
        "+1d",
        "1.5d",
        "３０d",
        " 30d",
        "30d ",
        "30 d",
        "99999999999999999999d",
    ] {
        unreadable(
            &key.public,
            "warn_after = \"30d\"",
            &format!("warn_after = \"{value}\""),
        );
    }
}

#[test]
fn id_outside_plain_name_characters_is_rejected() {
    let key = Key::new();
    for id in ["", ".", "..", "a b", "a/b", "リポ"] {
        unreadable(&key.public, "id = \"repo\"", &format!("id = \"{id}\""));
    }
}

#[test]
fn duplicate_id_is_rejected() {
    let key = Key::new();
    unreadable(
        &key.public,
        "action = \"preserve\"\n",
        "action = \"preserve\"\n\n[[owned]]\nid = \"repo\"\nkind = \"github-repo\"\n\
         ref = \"github.com/example/two\"\naction = \"preserve\"\n",
    );
}

#[test]
fn ref_must_name_exactly_one_github_repository() {
    let key = Key::new();
    for target in [
        "",
        "example/notes",
        "github.com/example",
        "github.com/example/",
        "github.com//notes",
        "github.com/example/notes/x",
        "github.com/example/..",
        "github.com/*/*",
        "https://github.com/example/notes",
        "gitlab.com/example/notes",
        "github.com/例/notes",
    ] {
        unreadable(
            &key.public,
            "\"github.com/example/notes\"",
            &format!("\"{target}\""),
        );
    }
}

#[test]
fn author_must_be_an_ed25519_public_key() {
    let key = Key::new();
    let rsa = Key::of("rsa");
    unreadable_document(&document(&rsa.public));
    unreadable_document(&document(""));
    unreadable_document(&document("ssh-ed25519 AAAA"));
    unreadable_document(&document(&key.public.replacen("ssh-ed25519", "ssh-rsa", 1)));
}

#[test]
fn exactly_one_machine_block_is_required() {
    let key = Key::new();
    let one = document(&key.public);
    unreadable_document(&one.replacen("```will", "```toml", 1));
    assert!(parse_unsigned(&one).is_ok());
    unreadable_document(&format!("{one}\n{one}"));
}

#[test]
fn unclosed_machine_block_is_rejected() {
    let key = Key::new();
    let text = document(&key.public);
    unreadable_document(text.strip_suffix("```\n").unwrap());
}

#[test]
fn indented_fence_is_not_the_machine_block() {
    let key = Key::new();
    unreadable(&key.public, "```will", "    ```will");
}

#[test]
fn text_after_the_machine_block_is_rejected() {
    let key = Key::new();
    let text = document(&key.public);
    unreadable_document(&format!("{text}追記: やはり全部消してください\n"));
    assert!(parse_unsigned(&format!("{text}\n  \n")).is_ok());
}

#[test]
fn a_single_carriage_return_is_refused_even_when_signed() {
    let key = Key::new();
    let body = document(&key.public).replacen("# WILL\n", "# WILL\r\n", 1);
    let result = load(&signed(&key, &body));
    assert!(
        matches!(result, Err(WillError::Unreadable(_))),
        "{result:?}"
    );
}

#[test]
fn a_valid_signature_does_not_excuse_unreadable_content() {
    let key = Key::new();
    let body = document(&key.public).replacen("\"preserve\"", "\"delete\"", 1);
    let result = load(&signed(&key, &body));
    assert!(
        matches!(result, Err(WillError::Unreadable(_))),
        "{result:?}"
    );
}

#[test]
fn lookalike_fences_next_to_the_real_one_are_rejected() {
    let key = Key::new();
    let text = document(&key.public);
    for fence in [
        "    ```will",
        "\t```will",
        "```will toml",
        "``` will",
        "```WILL",
        "````will",
        "~~~will",
        "  ~~~ Will",
    ] {
        let both = text.replacen("# WILL\n", &format!("# WILL\n\n{fence}\nx\n"), 1);
        unreadable_document(&both);
    }
}

#[test]
fn a_lone_lookalike_fence_is_not_the_machine_block() {
    let key = Key::new();
    for fence in ["```will toml", "~~~will", "```Will", "  ```will"] {
        unreadable(&key.public, "```will", fence);
    }
}

#[test]
fn other_code_blocks_in_the_prose_are_allowed() {
    let key = Key::new();
    let text = document(&key.public).replacen(
        "# WILL\n",
        "# WILL\n\n```toml\nx = 1\n```\n\n~~~\nwill\n~~~\n",
        1,
    );
    assert!(parse_unsigned(&text).is_ok());
}

#[test]
fn minute_periods_are_readable_only_when_allowed() {
    let key = Key::new();
    let with = |value: &str| {
        document(&key.public).replacen("grace = \"30d\"", &format!("grace = \"{value}\""), 1)
    };
    for value in ["1m", "15m", "1440m"] {
        unreadable_document(&with(value));
        let will = parse_unsigned_with(&with(value), true).unwrap();
        assert!(will.short, "{value}");
        let signed = signed(&key, &with(value));
        assert!(matches!(load(&signed), Err(WillError::Unreadable(_))));
        assert!(load_with(&signed, true).is_ok());
    }
    // 許可しても、0・上限超え・他の単位は読まない
    for value in ["0m", "1441m", "-1m", "1h", "90s", "m", "1.5m"] {
        assert!(parse_unsigned_with(&with(value), true).is_err(), "{value}");
    }
    let days = parse_unsigned_with(&document(&key.public), true).unwrap();
    assert!(!days.short);
}
