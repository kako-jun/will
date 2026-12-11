//! 秘密らしい文字列の検査。既知の形は強く、乱数らしいだけのものは弱く出す。

use will_core::secrets::{scan, scan_value, Severity};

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
fn only_the_author_key_and_the_digest_values_are_skipped() {
    let author = "author = \"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAbCdEfGhIjKlMnOpQrStUvWxYz0123456789ab\"\nx = 1\n";
    assert!(scan(author).is_empty());
    let digest = format!(
        "human_digest = \"sha256:{}\"\n",
        "0123456789abcdef".repeat(4)
    );
    assert!(scan(&digest).is_empty());
}

#[test]
fn a_comment_or_other_text_on_the_author_line_is_still_scanned() {
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAbCdEfGhIjKlMnOpQrStUvWxYz0123456789ab";
    let token = format!("ghp_{}", "a".repeat(30));
    // 同じ行のコメント
    assert_eq!(strong(&format!("author = \"{key}\" # {token} a@b.com")), 2);
    // 値が公開鍵の形でなければ、除外しない
    assert_eq!(strong(&format!("author = \"{token}\"")), 1);
    assert_eq!(strong(&format!("human_digest = \"{token}\"")), 1);
    // 人向けの文の「author」で始まる行
    assert_eq!(strong(&format!("author {token}")), 1);
    assert_eq!(strong(&format!("human_digest {token}")), 1);
    // 先頭語が author でも = が無ければ除外しない
    assert_eq!(strong("author someone@example.com"), 1);
}

#[test]
fn a_fake_signature_line_does_not_hide_what_follows() {
    // sign に渡る本文に本物の署名は無い。人向けの文に署名風の行を入れても、以降を検査する
    let text = format!(
        "author ghp_{}\n-----BEGIN SSH SIGNATURE-----\nAKIAIOSFODNN7EXAMPLE\nx@y.com\n-----END SSH SIGNATURE-----\nsk-{}\n",
        "a".repeat(30),
        "b".repeat(30)
    );
    let found = scan(&text);
    let lines: Vec<usize> = found.iter().map(|f| f.line).collect();
    for expected in [1, 3, 4, 6] {
        assert!(lines.contains(&expected), "{expected}: {found:?}");
    }
}

#[test]
fn scp_style_clone_urls_are_not_email_addresses() {
    assert_eq!(strong("git clone git@github.com:example/notes.git"), 0);
    assert_eq!(strong("git@gitlab.com:a/b"), 0);
    // 普通のメールは今までどおり
    assert_eq!(strong("連絡先 a@example.com です"), 1);
}

#[test]
fn stripe_and_npm_tokens_are_strong() {
    let tail = "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1dF";
    assert_eq!(strong(&format!("sk_live_{tail}")), 1);
    assert_eq!(strong(&format!("rk_live_{tail}")), 1);
    assert_eq!(strong(&format!("npm_{tail}")), 1);
    assert_eq!(strong(&format!("npm_{}", "a".repeat(29))), 0);
    assert_eq!(strong(&format!("npm_{}", "a".repeat(30))), 1);
    assert_eq!(strong("sk_live_"), 0);
    assert_eq!(strong("sk_test"), 0);
    assert_eq!(strong("npm_package_name"), 0);
}

#[test]
fn lowercase_and_digit_strings_are_weak() {
    let lower_digit = "a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6";
    assert_eq!(lower_digit.len(), 32);
    assert_eq!((weak(lower_digit), strong(lower_digit)), (1, 0));
    assert_eq!(weak(&lower_digit[..31]), 0);
    // 数字がなければ普通の語
    assert_eq!(weak(&"abcdefghij".repeat(4)), 0);
    // ハイフンやスラッシュを含む名前は、この規則では数えない
    assert_eq!(weak("my-repo-name-with-version-2-final-draft-xx"), 0);
    assert_eq!(weak("github.com/example/notes-2024-archive-of-things"), 0);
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

const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAbCdEfGhIjKlMnOpQrStUvWxYz0123456789ab";

#[test]
fn text_after_the_public_key_inside_the_quotes_is_scanned() {
    let token = format!("ghp_{}", "a1B2c3D4e5".repeat(3));
    for (comment, what) in [
        (token.as_str(), "token"),
        ("AKIAIOSFODNN7EXAMPLE", "aws"),
        ("-----BEGIN OPENSSH PRIVATE KEY-----", "key"),
    ] {
        let line = format!("author = \"{KEY} {comment}\"");
        assert_eq!(strong(&line), 1, "{what}");
    }
    // 引用符の外のメールは強い（鍵コメントではない）
    assert_eq!(strong(&format!("author = \"{KEY}\" # a@b.com")), 1);
    // 鍵コメントのメールは警告に落とす（user@host.example は正当にありうる）
    let with_email = format!("author = \"{KEY} a@b.com\"");
    assert_eq!((strong(&with_email), weak(&with_email)), (0, 1));
    // 素の鍵（コメントなし）は何も出ない
    assert!(scan(&format!("author = \"{KEY}\"")).is_empty());
    // 鍵コメントが user@host のように . のない形なら、メールとも数えない
    assert!(scan(&format!("author = \"{KEY} user@host\"")).is_empty());
}

#[test]
fn full_width_and_invisible_characters_do_not_hide_a_token() {
    let tail = "a1B2c3D4e5".repeat(3);
    let full_width: String = format!("ghp_{tail}")
        .chars()
        .map(|c| char::from_u32(c as u32 - 0x21 + 0xFF01).unwrap())
        .collect();
    assert_eq!(strong(&full_width), 1);
    assert_eq!(strong(&format!("g\u{200b}h\u{200d}p_{tail}")), 1);
    assert_eq!(strong(&format!("ghp\u{feff}_{tail}")), 1);
    assert_eq!(strong(&format!("ghp_\u{00ad}{tail}")), 1);
    // 全角の @ と . のメール
    assert_eq!(strong("ａ＠ｂ．ｃｏｍ"), 1);
}

#[test]
fn decoded_values_are_scanned_with_scan_value() {
    let tail = "a1B2c3D4e5".repeat(3);
    assert_eq!(strong(&format!("ghp_{tail}")), 1);
    let found = scan_value(&format!("ghp_{tail}"));
    assert!(found
        .iter()
        .any(|f| f.severity == Severity::Strong && f.line == 0));
    assert!(scan_value("普通の文字列").is_empty());
}

#[test]
fn the_decoded_author_comment_is_scanned_but_not_the_key() {
    use will_core::secrets::scan_author_comment;
    let token = format!("ghp_{}", "a1B2c3D4e5".repeat(3));
    let strong_count = |a: &str| {
        scan_author_comment(a)
            .iter()
            .filter(|f| f.severity == Severity::Strong)
            .count()
    };
    assert!(scan_author_comment(KEY).is_empty());
    assert_eq!(strong_count(&format!("{KEY} {token}")), 1);
    assert_eq!(strong_count(&format!("{KEY} AKIAIOSFODNN7EXAMPLE")), 1);
    // メール形は警告に落とす
    let email = scan_author_comment(&format!("{KEY} me@example.com"));
    assert_eq!(email.len(), 1);
    assert_eq!(email[0].severity, Severity::Weak);
    // 鍵の形でなければ何も見ない（読む側が author の形を拒む）
    assert!(scan_author_comment("not a key").is_empty());
}
