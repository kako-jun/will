//! 署名の検証。1バイトでも違えば受け付けない。

mod common;

use common::{document, signed, Key};
use will_core::sig;
use will_core::will::{load, WillError};

fn bad_signature(text: &str) {
    let result = load(text);
    assert!(
        matches!(result, Err(WillError::BadSignature(_))),
        "受理された、または別の失敗: {result:?}\n{text}"
    );
}

/// 鍵と、署名が通る WILL。
fn valid() -> (Key, String) {
    let key = Key::new();
    let text = signed(&key, &document(&key.public));
    assert!(load(&text).is_ok());
    (key, text)
}

#[test]
fn unsigned_will_is_refused() {
    let key = Key::new();
    bad_signature(&document(&key.public));
}

#[test]
fn tampering_with_the_human_text_breaks_the_signature() {
    let (_key, text) = valid();
    bad_signature(&text.replacen("残して", "消して", 1));
}

#[test]
fn tampering_with_the_machine_block_breaks_the_signature() {
    let (_key, text) = valid();
    bad_signature(&text.replacen("warn_after = \"30d\"", "warn_after = \"31d\"", 1));
}

#[test]
fn adding_a_byte_order_mark_breaks_the_signature() {
    let (_key, text) = valid();
    bad_signature(&format!("\u{feff}{text}"));
}

#[test]
fn text_appended_after_the_signature_is_refused() {
    let (_key, text) = valid();
    bad_signature(&format!("{text}追記\n"));
}

#[test]
fn a_second_signature_appended_is_refused() {
    let (key, text) = valid();
    let stranger = Key::new();
    for extra in [
        key.sign("will-file", &text),
        stranger.sign("will-file", &text),
    ] {
        assert!(load(&format!("{text}{extra}")).is_err());
    }
}

#[test]
fn a_line_inserted_into_the_signature_block_is_refused() {
    let (_key, text) = valid();
    bad_signature(&text.replacen(
        "-----END SSH SIGNATURE-----",
        "AAAA\n-----END SSH SIGNATURE-----",
        1,
    ));
}

#[test]
fn a_truncated_signature_block_is_refused() {
    let (_key, text) = valid();
    bad_signature(&text.replacen("-----END SSH SIGNATURE-----\n", "", 1));
}

#[test]
fn a_ping_namespace_signature_does_not_sign_a_will() {
    let key = Key::new();
    let body = document(&key.public);
    let signature = key.sign(sig::NAMESPACE_PING, &body);
    bad_signature(&format!("{body}{signature}"));
}

#[test]
fn a_signature_by_a_key_other_than_author_is_refused() {
    let author = Key::new();
    let stranger = Key::new();
    bad_signature(&signed(&stranger, &document(&author.public)));
}

#[test]
fn swapping_the_author_key_keeps_the_old_signature_invalid() {
    let (key, text) = valid();
    let stranger = Key::new();
    bad_signature(&text.replacen(&key.public, &stranger.public, 1));
}

#[test]
fn a_non_ed25519_key_never_verifies() {
    let rsa = Key::of("rsa");
    let signature = rsa.sign(sig::NAMESPACE_FILE, "message\n");
    assert!(!sig::verify(
        &rsa.public,
        sig::NAMESPACE_FILE,
        b"message\n",
        &signature
    ));
}
