//! will のプラットフォームを知らない部分。
//!
//! WILL の読み取りと検証、脈の形式、状態の計算、予行の文面を持つ。
//! ここには外の世界を書き換える処理を置かない。

pub mod diff;
pub mod eval;
pub mod history;
pub mod facts;
pub mod plan;
pub mod pulse;
pub mod secrets;
pub mod sig;
pub mod will;
