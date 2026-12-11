//! WILL に秘密らしい文字列が入っていないかの検査。
//!
//! 公開リポに置く WILL に、トークン・鍵・メールアドレスを書かせないための、素朴な検査。
//! 見つからなくても、秘密がないことは意味しない（既知の形と、長い乱数らしい文字列だけを見る）。
//!
//! - `Strong`: 既知の形（秘密鍵の囲み、主要なトークンの接頭辞、メールアドレス）。署名を断る
//! - `Weak`: 長い乱数らしい文字列。誤検出がありうるので、警告に留める（署名は断らない）

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Strong,
    Weak,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    /// 1 から数える行番号。
    pub line: usize,
    pub what: &'static str,
}

/// 署名の対象の本文を検査する（行ごとに、Unicode を正規化してから見る）。
/// 除くのは、`author` の公開鍵の `ssh-ed25519 <base64>` の部分と、`human_digest` の指紋の値だけ。
/// 公開鍵の後ろの鍵コメントや、同じ行のコメントは検査する。
pub fn scan(document: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (index, raw_line) in document.lines().enumerate() {
        let (stripped, key_comment) = strip_known_value(raw_line);
        scan_line(&normalize(&stripped), index + 1, false, &mut findings);
        if let Some(comment) = key_comment {
            scan_line(&normalize(&comment), index + 1, true, &mut findings);
        }
    }
    findings
}

/// TOML を復号した値（拡張の欄名・文字列・配列を連結したもの）を検査する。`line` は 0。
/// 生の本文の検査（`scan`）と併用する。複数行文字列の行継続や配列での分割は、復号して初めて見える。
pub fn scan_value(value: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    scan_line(&normalize(value), 0, false, &mut findings);
    findings
}

/// 復号した `author`（公開鍵）の、鍵コメントを検査する。`ssh-ed25519 <base64>` の部分は見ない。
/// 生の本文の検査では、`\u005f` のような TOML のエスケープで書かれた鍵コメントが見えないため。
pub fn scan_author_comment(author: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    if let Some(tail) = author.trim().strip_prefix("ssh-ed25519 ") {
        let base64 = tail
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || "+/=".contains(*c))
            .count();
        scan_line(&normalize(&tail[base64..]), 0, true, &mut findings);
    }
    findings
}

/// NFKC の代わりの、最小の正規化: 全角の ASCII（U+FF01〜U+FF5E）を半角にし、
/// 不可視文字（ゼロ幅・soft hyphen・BOM・制御文字）を取り除く。他の互換文字は変換しない。
fn normalize(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFF01 + 0x21),
            '\u{3000}' => Some(' '),
            '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{00AD}'
            | '\u{FEFF}'
            | '\u{180E}' => None,
            c if c.is_control() && c != '\t' => None,
            c => Some(c),
        })
        .collect()
}

fn scan_line(line: &str, line_no: usize, author_comment: bool, findings: &mut Vec<Finding>) {
    let mut push = |severity, what| {
        findings.push(Finding {
            severity,
            line: line_no,
            what,
        })
    };
    if line.contains("-----BEGIN ") && line.contains("PRIVATE KEY-----") {
        push(Severity::Strong, "秘密鍵");
    }
    for (prefix, min_tail, what) in TOKEN_PREFIXES {
        if has_token(line, prefix, *min_tail) {
            push(Severity::Strong, what);
        }
    }
    if has_email(line) {
        // 公開鍵の鍵コメント（user@host.example）は正当にありうるので、警告に留める
        if author_comment {
            push(Severity::Weak, "メールアドレス（公開鍵のコメント）");
        } else {
            push(Severity::Strong, "メールアドレス");
        }
    }
    if has_random_looking(line) {
        push(Severity::Weak, "長い乱数らしい文字列");
    }
}

/// `author = "ssh-ed25519 <base64>"` の鍵の部分と、`human_digest = "sha256:<16進64桁>"` の値を取り除く。
/// 引用符の中の鍵の後ろ（鍵コメント）と、引用符の外のコメントは残す。
/// 戻り値の2つ目は、引用符の中の鍵コメント（あれば）。行の残りとは別に検査する。
fn strip_known_value(line: &str) -> (String, Option<String>) {
    let trimmed = line.trim_start();
    for key in ["author", "human_digest"] {
        let Some(rest) = trimmed.strip_prefix(key) else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let Some(inner) = rest.trim_start().strip_prefix('"') else {
            continue;
        };
        let Some(end) = inner.find('"') else {
            continue;
        };
        let (content, after) = (&inner[..end], &inner[end + 1..]);
        if key == "author" {
            if let Some(tail) = content.strip_prefix("ssh-ed25519 ") {
                let base64 = tail
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || "+/=".contains(*c))
                    .count();
                if base64 > 0 {
                    let comment = tail[base64..].trim();
                    return (
                        format!("author = {after}"),
                        (!comment.is_empty()).then(|| comment.to_string()),
                    );
                }
            }
        } else if let Some(hex) = content.strip_prefix("sha256:") {
            if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return (format!("human_digest = {after}"), None);
            }
        }
    }
    (line.to_string(), None)
}

/// (接頭辞, 接頭辞の後に続く最小の文字数, 名前)
const TOKEN_PREFIXES: &[(&str, usize, &str)] = &[
    ("ghp_", 20, "GitHub のトークン"),
    ("gho_", 20, "GitHub のトークン"),
    ("ghu_", 20, "GitHub のトークン"),
    ("ghs_", 20, "GitHub のトークン"),
    ("ghr_", 20, "GitHub のトークン"),
    ("github_pat_", 20, "GitHub のトークン"),
    ("glpat-", 20, "GitLab のトークン"),
    ("AKIA", 16, "AWS のアクセスキー"),
    ("ASIA", 16, "AWS のアクセスキー"),
    ("xoxb-", 10, "Slack のトークン"),
    ("xoxp-", 10, "Slack のトークン"),
    ("xoxa-", 10, "Slack のトークン"),
    ("xoxr-", 10, "Slack のトークン"),
    ("xoxs-", 10, "Slack のトークン"),
    ("sk-", 20, "API キー"),
    ("sk_live_", 16, "Stripe の API キー"),
    ("rk_live_", 16, "Stripe の API キー"),
    ("npm_", 30, "npm のトークン"),
    ("AIza", 35, "Google の API キー"),
];

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// 直前が英数字でない `prefix` の後に、トークンの文字が `min_tail` 文字以上続く。
fn has_token(line: &str, prefix: &str, min_tail: usize) -> bool {
    line.match_indices(prefix).any(|(at, _)| {
        let before_ok = line[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let tail = line[at + prefix.len()..]
            .chars()
            .take_while(|&c| is_token_char(c))
            .count();
        before_ok && tail >= min_tail
    })
}

/// `local@domain.tld` の形。`@heir` のような名前だけの @ は数えない。
fn has_email(line: &str) -> bool {
    line.match_indices('@').any(|(at, _)| {
        let local = line[..at]
            .chars()
            .rev()
            .take_while(|&c| c.is_ascii_alphanumeric() || "._%+-".contains(c))
            .count();
        let domain: String = line[at + 1..]
            .chars()
            .take_while(|&c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            .collect();
        let domain = domain.trim_end_matches('.');
        // git@github.com:a/b のような、ssh のクローン URL はメールではない
        let scp_style = line[at + 1 + domain.len()..].starts_with(':');
        local > 0
            && !scp_style
            && domain
                .split_once('.')
                .is_some_and(|(head, tail)| !head.is_empty() && !tail.is_empty())
    })
}

/// 32 文字以上で、次のどれか。
/// - 16進だけ
/// - 大文字・小文字・数字をすべて含む
/// - 英小文字と数字だけ（`-` `/` などを含まない）で、数字を含む
fn has_random_looking(line: &str) -> bool {
    line.split(|c: char| !(c.is_ascii_alphanumeric() || "+/=_-".contains(c)))
        .any(|word| {
            if word.len() < 32 {
                return false;
            }
            let hex = word.bytes().all(|b| b.is_ascii_hexdigit());
            let upper = word.bytes().any(|b| b.is_ascii_uppercase());
            let lower = word.bytes().any(|b| b.is_ascii_lowercase());
            let digit = word.bytes().any(|b| b.is_ascii_digit());
            let plain = word
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
            hex || (upper && lower && digit) || (plain && digit)
        })
}
