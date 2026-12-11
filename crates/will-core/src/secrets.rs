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

/// 署名の対象の本文を検査する。`author`（公開鍵）と `human_digest` の行、署名の部分は見ない。
pub fn scan(document: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (index, raw_line) in document.lines().enumerate() {
        let line_no = index + 1;
        // 署名の対象の本文に、本物の署名は含まれない。署名風の行があっても、以降の検査は続ける
        let stripped = strip_known_value(raw_line);
        let line = stripped.as_str();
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
            push(Severity::Strong, "メールアドレス");
        }
        if has_random_looking(line) {
            push(Severity::Weak, "長い乱数らしい文字列");
        }
    }
    findings
}

/// `author = "ssh-ed25519 ..."` と `human_digest = "sha256:..."` の、値の文字列だけを取り除く。
/// 同じ行のコメントや他の文字列は、そのまま検査に残す。
fn strip_known_value(line: &str) -> String {
    let trimmed = line.trim_start();
    for (key, shape) in [("author", "ssh-ed25519 "), ("human_digest", "sha256:")] {
        let Some(rest) = trimmed.strip_prefix(key) else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(inner) = rest.strip_prefix('"') else {
            continue;
        };
        if let Some(end) = inner.find('"') {
            if inner[..end].starts_with(shape) {
                return format!("{key} = {}", &inner[end + 1..]);
            }
        }
    }
    line.to_string()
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
