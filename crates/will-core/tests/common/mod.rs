//! テスト用の鍵と署名。鍵は実行のたびに一時ディレクトリに作り、残さない。
#![allow(dead_code)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use tempfile::TempDir;

pub struct Key {
    _dir: TempDir,
    path: PathBuf,
    pub public: String,
}

impl Key {
    pub fn new() -> Self {
        Self::of("ed25519")
    }

    pub fn of(kind: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        let status = Command::new("ssh-keygen")
            .args(["-q", "-t", kind, "-N", "", "-C", "test", "-f"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let public = std::fs::read_to_string(dir.path().join("key.pub")).unwrap();
        let public = public
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        Self {
            _dir: dir,
            path,
            public,
        }
    }

    pub fn sign(&self, namespace: &str, message: &str) -> String {
        let mut child = Command::new("ssh-keygen")
            .args(["-Y", "sign", "-n", namespace, "-f"])
            .arg(&self.path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(message.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    }
}

/// 解釈できる、署名前の WILL。
pub fn document(author: &str) -> String {
    format!(
        r#"# WILL

このリポジトリは残してください。

```will
format = "will/0"
seq = 1
author = "{author}"

[pulse]
warn_after = "30d"
grace = "30d"

[[owned]]
id = "repo"
kind = "github-repo"
ref = "github.com/example/notes"
action = "preserve"
```
"#
    )
}

pub fn signed(key: &Key, body: &str) -> String {
    format!("{body}{}", key.sign("will-file", body))
}

/// `document` の機械向けの記述の末尾に `extra`（節や行）を足したもの。
pub fn with_extra(author: &str, extra: &str) -> String {
    document(author).replacen("```\n", &format!("\n{extra}\n```\n"), 1)
}
