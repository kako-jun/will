//! 失敗と終了コード。どの失敗でも、実行や書き込みには進まない。

use thiserror::Error;
use will_core::will::WillError;

#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    Other(String),
    #[error("この WILL は解釈できないため、発動しても何も実行されません。\n  {0}")]
    Uninterpretable(String),
    #[error("署名が無効なため、発動しても何も実行されません。\n  {0}")]
    Signature(String),
    #[error("プラットフォームから読めません（不明）。\n  {0}")]
    Unavailable(String),
    #[error("WILL の履歴を信用できないため、不明として扱い、何も実行しません。\n  {0}")]
    History(String),
}

impl CliError {
    pub fn code(&self) -> u8 {
        match self {
            Self::Other(_) => 1,
            Self::Uninterpretable(_) => 2,
            Self::Signature(_) => 3,
            Self::Unavailable(_) => 4,
            Self::History(_) => 5,
        }
    }
}

impl From<WillError> for CliError {
    fn from(e: WillError) -> Self {
        match e {
            WillError::Unreadable(m) => Self::Uninterpretable(m),
            WillError::BadSignature(m) => Self::Signature(m),
        }
    }
}
