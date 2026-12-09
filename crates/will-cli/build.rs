//! ビルド元のコミット SHA を埋め込む。`init` が見張りの版の固定に使う。
//! 分からないとき（git の外、別のリポの中、未コミットの変更あり）は空にする。

use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(String::from_utf8(output.stdout).ok()?.trim().to_string())
}

fn source_sha(root: &Path) -> Option<String> {
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    if Path::new(&top).canonicalize().ok()? != root {
        return None;
    }
    // cargo の checkout には追跡外のファイルが置かれるので、追跡しているものだけを見る
    if !git(root, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return None;
    }
    git(root, &["rev-parse", "HEAD"])
}

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo が設定する");
    let root = Path::new(&manifest).join("../..").canonicalize();
    let sha = root.ok().and_then(|root| {
        for name in ["HEAD", "logs/HEAD", "index"] {
            if let Some(path) = git(&root, &["rev-parse", "--git-path", name]) {
                println!("cargo:rerun-if-changed={}", root.join(path).display());
            }
        }
        for name in ["crates", "templates", "Cargo.toml", "Cargo.lock"] {
            println!("cargo:rerun-if-changed={}", root.join(name).display());
        }
        source_sha(&root)
    });
    println!("cargo:rustc-env=WILL_BUILD_SHA={}", sha.unwrap_or_default());
}
