//! 画面への出力。WILL や `gh` の文字列が端末を操作しないようにし、
//! 出力先が閉じられていても落ちない。

use std::io::Write;

/// 改行とタブ以外の制御文字と、表示の向きを変える文字を、見える形にする。
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| {
            let hidden = (c.is_control() && c != '\n' && c != '\t')
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
            if hidden {
                c.escape_unicode().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

pub fn write(mut to: impl Write, text: &str) {
    // `will status | head` のように閉じられた出力先への失敗は無視する
    let _ = to.write_all(sanitize(text).as_bytes());
}

macro_rules! say_raw {
    ($($arg:tt)*) => {
        crate::output::write(std::io::stdout(), &format!($($arg)*))
    };
}

macro_rules! say {
    ($($arg:tt)*) => {
        say_raw!("{}\n", format_args!($($arg)*))
    };
}

macro_rules! warn {
    ($($arg:tt)*) => {
        crate::output::write(std::io::stderr(), &format!("{}\n", format_args!($($arg)*)))
    };
}
