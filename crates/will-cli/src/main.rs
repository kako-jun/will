//! will コマンド（試作）。何も消さず、渡さず、公開しない。

#[macro_use]
mod output;
mod commands;
mod error;
mod github;
mod history_git;
mod inspect;
mod keys;
mod local;
mod platform;

use std::path::PathBuf;
use std::process::ExitCode;

use chrono::{DateTime, Utc};
use clap::{Parser, Subcommand};

use crate::error::CliError;
use crate::github::GitHub;
use crate::local::LocalStore;
use crate::platform::Platform;

#[derive(Parser)]
#[command(
    name = "will",
    version,
    about = "遺言ファイル WILL の試作（何も消さず、渡さない）"
)]
struct Cli {
    /// 対象の GitHub リポ（owner/repo）。省略時はいまのリポ。--local-store では init の雛形に使うだけ
    #[arg(long, global = true)]
    repo: Option<String>,
    /// GitHub の代わりに手元のディレクトリを使う（試し用）
    #[arg(long, global = true, value_name = "DIR")]
    local_store: Option<PathBuf>,
    /// 分単位の短い期間（テスト用）の WILL を読む・署名する
    #[arg(long, global = true)]
    allow_short: bool,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// WILL と見張りのワークフローを作り、脈の Issue を用意する
    Init {
        /// SSH の Ed25519 鍵
        #[arg(long)]
        key: Option<PathBuf>,
    },
    /// 手元の WILL に署名する
    Sign {
        #[arg(long)]
        key: Option<PathBuf>,
    },
    /// 署名つきの脈を送る
    Ping {
        #[arg(long)]
        key: Option<PathBuf>,
    },
    /// いまの状態を表示する
    Status {
        /// その時刻（RFC3339）に脈がないとして計算する。何も書かない
        #[arg(long, value_parser = rfc3339)]
        as_of: Option<DateTime<Utc>>,
    },
    /// 見張り（Actions の中で動く）。警告の Issue と発動（予行）の記録を書く
    Tick {
        /// その時刻（RFC3339）に脈がないとして計算する。何も書かない
        #[arg(long, value_parser = rfc3339)]
        as_of: Option<DateTime<Utc>>,
    },
    /// 発動の予行
    Execute {
        /// 予行する。この版には実行する機能がないので必須
        #[arg(long)]
        dry_run: bool,
    },
}

fn rfc3339(text: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| format!("時刻は 2027-02-15T00:00:00Z の形（RFC3339）です: {e}"))
}

fn run(cli: Cli) -> Result<(), CliError> {
    let allow_short = cli.allow_short;
    if let Cmd::Sign { key } = cli.command {
        return commands::sign(key, allow_short);
    }
    if let Cmd::Execute { dry_run: false } = cli.command {
        return Err(CliError::Other(
            "この版には実行する機能がありません。`will execute --dry-run` を使ってください".into(),
        ));
    }

    let (platform, repo): (Box<dyn Platform>, String) = match cli.local_store {
        Some(dir) => {
            let repo = cli.repo.unwrap_or_else(|| "example/example".into());
            (Box::new(LocalStore::new(dir, repo.clone())), repo)
        }
        None => {
            let github = GitHub::new(cli.repo)?;
            let repo = github.repo().to_string();
            (Box::new(github), repo)
        }
    };
    let platform = platform.as_ref();
    match cli.command {
        Cmd::Init { key } => commands::init(platform, &repo, key),
        Cmd::Ping { key } => commands::ping(platform, key, allow_short),
        Cmd::Status { as_of } => commands::status(platform, allow_short, as_of),
        Cmd::Tick { as_of } => commands::tick(platform, allow_short, as_of),
        Cmd::Execute { .. } => commands::dry_run(platform, allow_short),
        Cmd::Sign { .. } => unreachable!("sign は上で処理した"),
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            // 引数の誤りは 1。2 は「WILL が解釈できない」に使う
            let code = u8::from(e.use_stderr());
            let _ = e.print();
            return ExitCode::from(code);
        }
    };
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            warn!("{e}");
            ExitCode::from(e.code())
        }
    }
}
