//! OpenSSH の署名（SSHSIG）の切り出しと検証。署名そのものは `ssh-keygen` が行う。

use ssh_key::{Algorithm, PublicKey, SshSig};

/// WILL に対する署名の名前空間。
pub const NAMESPACE_FILE: &str = "will-file";
/// 脈に対する署名の名前空間。
pub const NAMESPACE_PING: &str = "will-ping";

const BEGIN: &str = "-----BEGIN SSH SIGNATURE-----";
const END: &str = "-----END SSH SIGNATURE-----";

/// 末尾に署名がある文書を「署名の対象」と「署名」に分ける。
/// 署名が無い、または署名の後に何か続く場合は `None`。
pub fn split(text: &str) -> Option<(&str, &str)> {
    let mut offset = 0;
    let mut begin = None;
    for line in text.split_inclusive('\n') {
        if line.trim_end() == BEGIN {
            begin = Some(offset);
        }
        offset += line.len();
    }
    let (signed, signature) = text.split_at(begin?);
    let body = signature.trim_end();
    if !body.ends_with(END) || body.matches(END).count() != 1 {
        return None;
    }
    Some((signed, signature))
}

/// 公開鍵を読む。試作で受け付けるのは Ed25519 だけ。
pub fn parse_ed25519(public_key: &str) -> Option<PublicKey> {
    let key = PublicKey::from_openssh(public_key.trim()).ok()?;
    (key.algorithm() == Algorithm::Ed25519).then_some(key)
}

/// `author` の鍵による `message` への署名かを確かめる。
pub fn verify(author: &str, namespace: &str, message: &[u8], armored: &str) -> bool {
    let Some(key) = parse_ed25519(author) else {
        return false;
    };
    let Ok(signature) = SshSig::from_pem(format!("{}\n", armored.trim_end())) else {
        return false;
    };
    key.verify(namespace, message, &signature).is_ok()
}
