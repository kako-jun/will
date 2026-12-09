//! 手元の鍵。秘密鍵は読まず、署名は `ssh-keygen` に任せる。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::error::CliError;

#[derive(Serialize, Deserialize)]
struct Config {
    key: PathBuf,
}

fn config_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("will").join("config.toml"))
}

/// `--key`、設定ファイル、`~/.ssh/id_ed25519` の順で決める。
pub fn resolve(flag: Option<PathBuf>) -> Result<PathBuf, CliError> {
    if let Some(key) = flag {
        return Ok(key);
    }
    if let Some(path) = config_path().filter(|p| p.exists()) {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| CliError::Other(format!("{}: {e}", path.display())))?;
        let config: Config = toml::from_str(&text)
            .map_err(|e| CliError::Other(format!("{}: {e}", path.display())))?;
        return Ok(config.key);
    }
    dirs::home_dir()
        .map(|h| h.join(".ssh").join("id_ed25519"))
        .ok_or_else(|| CliError::Other("--key で鍵を指定してください".into()))
}

pub fn remember(key: &Path) -> Result<(), CliError> {
    let Some(path) = config_path() else {
        return Ok(());
    };
    let key = std::path::absolute(key).map_err(|e| CliError::Other(e.to_string()))?;
    let text = toml::to_string(&Config { key }).map_err(|e| CliError::Other(e.to_string()))?;
    path.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| std::fs::write(&path, text))
        .map_err(|e| CliError::Other(format!("{}: {e}", path.display())))
}

/// 公開鍵を `ssh-ed25519 AAAA...` の形で返す。コメント（利用者名やホスト名）は落とす。
pub fn public_key(key: &Path) -> Result<String, CliError> {
    let path = if key.extension().is_some_and(|e| e == "pub") {
        key.to_path_buf()
    } else {
        let mut name = key.as_os_str().to_owned();
        name.push(".pub");
        PathBuf::from(name)
    };
    let text = std::fs::read_to_string(&path)
        .map_err(|e| CliError::Other(format!("公開鍵を読めません: {}: {e}", path.display())))?;
    let mut parts = text.split_whitespace();
    let line = match (parts.next(), parts.next()) {
        (Some(kind), Some(data)) => format!("{kind} {data}"),
        _ => String::new(),
    };
    if will_core::sig::parse_ed25519(&line).is_none() {
        return Err(CliError::Other(format!(
            "ssh-ed25519 の公開鍵ではありません: {}",
            path.display()
        )));
    }
    Ok(line)
}

pub fn sign(key: &Path, namespace: &str, message: &[u8]) -> Result<String, CliError> {
    let fail = |e: std::io::Error| CliError::Other(format!("ssh-keygen を実行できません: {e}"));
    let mut child = Command::new("ssh-keygen")
        .args(["-Y", "sign", "-n", namespace, "-f"])
        .arg(key)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(fail)?;
    if let Some(mut stdin) = child.stdin.take() {
        // 鍵が読めないと ssh-keygen は先に終わる。理由は下で stderr から出す
        let _ = stdin.write_all(message);
    }
    let out = child.wait_with_output().map_err(fail)?;
    if !out.status.success() {
        return Err(CliError::Other(format!(
            "署名できません: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    String::from_utf8(out.stdout).map_err(|e| CliError::Other(e.to_string()))
}
