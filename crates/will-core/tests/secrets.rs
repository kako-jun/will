//! 秘密らしい文字列の検査。既知の形は強く、乱数らしいだけのものは弱く出す。

use will_core::secrets::{scan, Severity};

fn strong(text: &str) -> usize {
    scan(text)
        .iter()
        .filter(|f| f.severity == Severity::Strong)
        .count()
}

fn weak(text: &str) -> usize {
    scan(text)
        .iter()
        .filter(|f| f.severity == Severity::Weak)
        .count()
}

#[test]
fn private_key_blocks_are_strong() {
    for header in [
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----BEGIN PRIVATE KEY-----",
        "  -----BEGIN EC PRIVATE KEY-----",
    ] {
        assert_eq!(strong(header), 1, "{header}");
    }
    // 公開鍵や署名の囲みは秘密ではない
    assert_eq!(strong("-----BEGIN PUBLIC KEY-----"), 0);
}

#[test]
fn well_known_token_shapes_are_strong() {
    let long = "a1B2c3D4e5F6g7H8i9J0k1L2";
    for token in [
        format!("ghp_{long}"),
        format!("gho_{long}"),
        format!("ghs_{long}"),
        format!("github_pat_{long}"),
        format!("glpat-{long}"),
        "AKIAIOSFODNN7EXAMPLE".to_string(),
        "xoxb-123456789012-abcdef".to_string(),
        format!("sk-{long}"),
        format!("AIza{}", "x".repeat(35)),
    ] {
        assert_eq!(strong(&format!("token = \"{token}\"")), 1, "{token}");
        assert_eq!(strong(&token), 1, "{token}");
    }
}

#[test]
fn token_prefix_boundaries() {
    // 接頭辞の後の長さの境界（ghp_ は20文字）
    assert_eq!(strong(&format!("ghp_{}", "a".repeat(20))), 1);
    assert_eq!(strong(&format!("ghp_{}", "a".repeat(19))), 0);
    assert_eq!(strong("ghp_"), 0);
    // 英数字の直後にある接頭辞は別の語の一部（誤検出を避ける）
    assert_eq!(strong(&format!("xghp_{}", "a".repeat(30))), 0);
    assert_eq!(strong(&format!("task-{}", "a".repeat(30))), 0);
    // 普通の語
    assert_eq!(strong("sk-learn is a library"), 0);
    assert_eq!(strong("github.com/example/design-memo-archive"), 0);
}

#[test]
fn email_addresses_are_strong() {
    for text in [
        "contact: someone@example.com",
        "a.b+c@sub.example.co.jp",
        "x@y.z",
    ] {
        assert_eq!(strong(text), 1, "{text}");
    }
    for text in [
        "@heir-a",
        "github:heir-a",
        "a@",
        "@example.com",
        "a@localhost",
        "a@.com",
        "user @ example.com",
        "メール: 家族@例.jp",
    ] {
        assert_eq!(strong(text), 0, "{text}");
    }
}

#[test]
fn long_random_looking_strings_are_weak_not_strong() {
    let mixed = "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1dF";
    assert_eq!(mixed.len(), 32);
    assert_eq!((weak(mixed), strong(mixed)), (1, 0));
    // 31文字は見ない
    assert_eq!(weak(&mixed[..31]), 0);
    // 16進だけの32文字（Git の SHA 等）
    assert_eq!(weak(&"0123456789abcdef".repeat(2)), 1);
    assert_eq!(weak(&"0123456789abcdef".repeat(2)[..31]), 0);
    // 大文字・小文字・数字のどれかが欠ければ、乱数らしいとは言わない
    assert_eq!(weak("abcdefghijklmnopqrstuvwxyzabcdef"), 0);
    assert_eq!(weak("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef"), 0);
    // 普通の長い語・パスは数えない
    assert_eq!(
        weak("https://example.org/support/a/very/long/path/to/somewhere"),
        0
    );
    assert_eq!(
        weak("github.com/example/design-memo-archive-of-everything"),
        0
    );
}

#[test]
fn author_digest_and_signature_lines_are_not_scanned() {
    let author = String::from(
        "author = \"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAbCdEfGhIjKlMnOpQrStUvWxYz0123456789ab\"\nx = 1\n"
    );
    assert!(scan(&author).is_empty());
    let digest = format!(
        "human_digest = \"sha256:{}\"\n",
        "0123456789abcdef".repeat(4)
    );
    assert!(scan(&digest).is_empty());
    let signature = "x = 1\n-----BEGIN SSH SIGNATURE-----\nU1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAgaB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1dF\n-----END SSH SIGNATURE-----\n";
    assert!(scan(signature).is_empty());
    // 署名の後ろに秘密を足されても見逃さない
    let after = format!("{signature}ghp_{}\n", "a".repeat(30));
    assert_eq!(strong(&after), 1);
}

#[test]
fn findings_carry_one_based_line_numbers() {
    let found = scan("ok\nok\nsomeone@example.com\n");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].line, 3);
    assert!(scan("").is_empty());
}

#[test]
fn a_clean_will_has_no_findings() {
    let text = "# WILL\n\nこのリポジトリを残してください。\n\n```will\nformat = \"will/0\"\nseq = 1\n\n[[owned]]\nid = \"repo\"\nref = \"github.com/example/notes\"\n[family]\nsupport_url = \"https://example.org/support\"\n```\n";
    assert!(scan(text).is_empty());
}
