//! 書式の拡張まわりの、コマンドを通した試験: 署名前の秘密の検査、人向けの文の指紋、予行の表示。
#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::Command as Process;

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use tempfile::TempDir;

fn sandbox() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let status = Process::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
        .arg(dir.path().join("key"))
        .status()
        .unwrap();
    assert!(status.success());
    fs::create_dir(dir.path().join("work")).unwrap();
    fs::create_dir_all(dir.path().join("config/will")).unwrap();
    fs::write(
        dir.path().join("config/will/config.toml"),
        format!("key = {:?}\n", dir.path().join("key")),
    )
    .unwrap();
    dir
}

fn will(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("will").unwrap();
    command
        .current_dir(root.join("work"))
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("GIT_CEILING_DIRECTORIES", root)
        .env_remove("GITHUB_REPOSITORY")
        .env_remove("GITHUB_STEP_SUMMARY")
        .env_remove("GITHUB_ACTIONS")
        .args(args);
    command
}

fn local(root: &Path, args: &[&str]) -> Command {
    let mut command = will(root, args);
    command.arg("--local-store").arg(root.join("store"));
    command
}

fn init(root: &Path) -> String {
    let key = root.join("key");
    local(root, &["init", "--key", key.to_str().unwrap()])
        .assert()
        .success();
    fs::read_to_string(root.join("work/WILL")).unwrap()
}

fn is_signed(root: &Path) -> bool {
    fs::read_to_string(root.join("work/WILL"))
        .unwrap()
        .contains("BEGIN SSH SIGNATURE")
}

#[test]
fn the_init_template_carries_a_digest_that_matches_and_signs() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    assert!(template.contains("human_digest = \"sha256:"), "{template}");
    will(root, &["sign"]).assert().success();
    assert!(is_signed(root));
}

#[test]
fn editing_the_human_text_without_the_digest_stops_signing() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let edited = template.replace("読めるまま残してください", "全部消してください");
    assert_ne!(template, edited);
    fs::write(root.join("work/WILL"), &edited).unwrap();
    will(root, &["sign"])
        .assert()
        .code(2)
        .stderr(contains("human_digest"));
    assert!(!is_signed(root));
}

#[test]
fn sign_refuses_secret_looking_strings_and_leaves_the_file_alone() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    for secret in [
        "連絡先は someone@example.com です。".to_string(),
        format!("token: ghp_{}", "a1B2c3D4e5".repeat(3)),
        "-----BEGIN OPENSSH PRIVATE KEY-----".to_string(),
    ] {
        // 人向けの文に足す。指紋も合わせて直すので、拒む理由は秘密の検査だけ
        let human = template.split("```will").next().unwrap().to_string() + &secret + "\n\n";
        let digest = will_core::will::human_digest(&human);
        let machine = template.split_once("```will").unwrap().1;
        let machine = machine
            .lines()
            .map(|l| {
                if l.starts_with("human_digest") {
                    format!("human_digest = \"{digest}\"")
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let text = format!("{human}```will{machine}\n");
        fs::write(root.join("work/WILL"), &text).unwrap();
        will(root, &["sign"])
            .assert()
            .code(1)
            .stderr(contains("秘密らしい文字列"));
        assert_eq!(fs::read_to_string(root.join("work/WILL")).unwrap(), text);
    }
}

#[test]
fn sign_only_warns_about_random_looking_strings() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let text = template.replace(
        "action = \"preserve\"",
        "action = \"preserve\"\n# 参照 aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1dF",
    );
    fs::write(root.join("work/WILL"), text).unwrap();
    will(root, &["sign"])
        .assert()
        .success()
        .stdout(contains("警告").and(contains("乱数らしい")));
    assert!(is_signed(root));
}

#[test]
fn dry_run_shows_every_section_and_the_ignored_extension() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let text = template.replace(
        "action = \"preserve\"\n",
        r#"action = "preserve"
requests = ["support-family"]

[[stanch]]
step = "stop-billing"
when = "first"
ref = "cloudflare:account"
[[stanch]]
step = "revoke-keys"
when = "last"
ref = "github:deploy-keys"

[[rented]]
id = "domain"
kind = "domain"
ref = "example.net"
provider = "registrar"
action = "inherit"
heirs = ["github:heir-a", "github:heir-b"]
accept_within = "30d"
fallback = "close"
burdens = ["billing"]

[family]
support_url = "https://example.org/support"
consented = true

[ext."github/environment/1"]
critical = false
"#,
    );
    fs::write(root.join("work/WILL"), text).unwrap();
    will(root, &["sign"])
        .assert()
        .success()
        .stdout(contains("借り物 1 件").and(contains("止血 2 件")))
        .stdout(contains("無視します"));
    fs::copy(root.join("work/WILL"), root.join("store/WILL")).unwrap();
    let out = local(root, &["execute", "--dry-run"])
        .assert()
        .success()
        .stdout(contains("最初に止血: 課金の停止"))
        .stdout(contains("最後に止血: 鍵の無効化"))
        .stdout(contains("継ぐ"))
        .stdout(contains("github:heir-a → github:heir-b"))
        .stdout(contains("事業者の手続きしだい"))
        .stdout(contains("負担: billing"))
        .stdout(contains("https://example.org/support"))
        .stdout(contains("無視した拡張"))
        .stdout(contains("github/environment/1"))
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();
    // 止血は、先に課金の停止、行き先、最後に鍵の無効化
    let first = out.find("最初に止血").unwrap();
    let item = out.find("1. リポジトリ").unwrap();
    let last = out.find("最後に止血").unwrap();
    assert!(first < item && item < last, "{out}");
}

#[test]
fn a_critical_extension_makes_every_command_refuse() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let text = template.replace(
        "action = \"preserve\"\n",
        "action = \"preserve\"\n\n[ext.\"github/environment/1\"]\nreviewers = [\"a\"]\n",
    );
    fs::write(root.join("work/WILL"), text).unwrap();
    will(root, &["sign"])
        .assert()
        .code(2)
        .stderr(contains("critical"));
    assert!(!is_signed(root));
}

#[test]
fn sign_reports_extension_fields_and_a_past_not_later_than() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let text = template
        .replace(
            "action = \"preserve\"\n",
            "action = \"relax\"\nrelax = { mode = \"pre-granted\", license = \"MIT\", not_later_than = \"2001-01-01\" }\n\n[ext.\"a/b/1\"]\ncritical = false\nchild_name = \"x\"\n",
        );
    fs::write(root.join("work/WILL"), text).unwrap();
    will(root, &["sign"])
        .assert()
        .success()
        .stdout(contains("欄: child_name"))
        .stdout(contains("個人情報"))
        .stdout(contains("過去の日付"));
}

#[test]
fn sign_catches_secrets_hidden_after_author_line_comments_and_fake_signature_lines() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let author_line = template
        .lines()
        .find(|l| l.starts_with("author"))
        .unwrap()
        .to_string();
    let with_comment = template.replacen(
        &author_line,
        &format!("{author_line} # ghp_{}", "a".repeat(30)),
        1,
    );
    // 人向けの文に、署名風の1行の後ろへ秘密を置く（指紋が合うよう直す）
    let human = template.split("```will").next().unwrap().to_string()
        + "-----BEGIN SSH SIGNATURE-----\nAKIAIOSFODNN7EXAMPLE\n\n";
    let digest = will_core::will::human_digest(&human);
    let machine = template.split_once("```will").unwrap().1;
    let machine: String = machine
        .lines()
        .map(|l| {
            if l.starts_with("human_digest") {
                format!("human_digest = \"{digest}\"\n")
            } else {
                format!("{l}\n")
            }
        })
        .collect();
    let with_fake_signature = format!("{human}```will{machine}");
    for text in [with_comment, with_fake_signature] {
        fs::write(root.join("work/WILL"), &text).unwrap();
        will(root, &["sign"]).assert().code(1).stderr(
            contains("秘密らしい文字列").and(contains("https://github.com/<owner>/<repo>")),
        );
        assert_eq!(fs::read_to_string(root.join("work/WILL")).unwrap(), text);
    }
}

#[test]
fn sign_scans_decoded_extension_values_and_leaves_the_file_alone() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let tail = "a1B2c3D4e5".repeat(3);
    let full_width: String = format!("ghp_{tail}")
        .chars()
        .map(|c| char::from_u32(c as u32 - 0x21 + 0xFF01).unwrap())
        .collect();
    for body in [
        // 複数行文字列の行継続
        format!("note = \"\"\"ghp_\\\n    {tail}\"\"\"\n"),
        // 配列での分割
        format!("parts = [\"ghp_\", \"{tail}\"]\n"),
        // 全角
        format!("note = \"{full_width}\"\n"),
        // ゼロ幅スペースの挿入（TOML の \u エスケープ）
        format!("note = \"g\\u200bhp_{tail}\"\n"),
    ] {
        let text = template.replace(
            "action = \"preserve\"\n",
            &format!("action = \"preserve\"\n\n[ext.\"a/b/1\"]\ncritical = false\n{body}"),
        );
        fs::write(root.join("work/WILL"), &text).unwrap();
        will(root, &["sign"])
            .assert()
            .code(1)
            .stderr(contains("拡張 a/b/1 の値"));
        assert_eq!(fs::read_to_string(root.join("work/WILL")).unwrap(), text);
    }
}

#[test]
fn sign_states_that_extension_bodies_cannot_be_fully_checked() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let text = template.replace(
        "action = \"preserve\"\n",
        "action = \"preserve\"\n\n[ext.\"a/b/1\"]\ncritical = false\nnote = \"x\"\n",
    );
    fs::write(root.join("work/WILL"), text).unwrap();
    will(root, &["sign"])
        .assert()
        .success()
        .stdout(contains("検査しきれません"));
}

#[test]
fn sign_scans_the_key_comment_inside_the_author_quotes() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let author_line = template
        .lines()
        .find(|l| l.starts_with("author"))
        .unwrap()
        .to_string();
    let close = author_line.rfind('"').unwrap();
    let tail = "a1B2c3D4e5".repeat(3);
    for comment in [format!("ghp_{tail}"), "AKIAIOSFODNN7EXAMPLE".to_string()] {
        let mut edited = author_line.clone();
        edited.insert_str(close, &format!(" {comment}"));
        let text = template.replacen(&author_line, &edited, 1);
        fs::write(root.join("work/WILL"), &text).unwrap();
        will(root, &["sign"])
            .assert()
            .code(1)
            .stderr(contains("秘密らしい文字列"));
        assert_eq!(fs::read_to_string(root.join("work/WILL")).unwrap(), text);
    }
    // 公開鍵の後ろのメール形は警告だけで、署名できる
    let mut edited = author_line.clone();
    edited.insert_str(close, " me@example.com");
    fs::write(
        root.join("work/WILL"),
        template.replacen(&author_line, &edited, 1),
    )
    .unwrap();
    will(root, &["sign"])
        .assert()
        .success()
        .stdout(contains("公開鍵のコメント"));
}

#[test]
fn sign_scans_the_decoded_author_comment_with_toml_escapes() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let author_line = template
        .lines()
        .find(|l| l.starts_with("author"))
        .unwrap()
        .to_string();
    let close = author_line.rfind('"').unwrap();
    let tail = "a1B2c3D4e5".repeat(3);
    // `_` を TOML のエスケープで書く（生の文字には ghp_ が現れない）
    for escaped in [
        format!("ghp\\u005f{tail}"),
        format!("ghp\\U0000005f{tail}"),
        format!("ghp\\x5f{tail}"),
        format!("g\\u0068p_{tail}"),
    ] {
        let mut edited = author_line.clone();
        edited.insert_str(close, &format!(" {escaped}"));
        let text = template.replacen(&author_line, &edited, 1);
        fs::write(root.join("work/WILL"), &text).unwrap();
        // 署名されない（秘密として断るか、この版が読めないエスケープとして拒む）
        will(root, &["sign"]).assert().failure();
        assert_eq!(fs::read_to_string(root.join("work/WILL")).unwrap(), text);
    }
}

#[test]
fn sign_refuses_an_escaped_author_comment_as_a_secret() {
    let sandbox = sandbox();
    let root = sandbox.path();
    let template = init(root);
    let author_line = template
        .lines()
        .find(|l| l.starts_with("author"))
        .unwrap()
        .to_string();
    let close = author_line.rfind('"').unwrap();
    let mut edited = author_line.clone();
    edited.insert_str(close, &format!(" ghp\\u005f{}", "a1B2c3D4e5".repeat(3)));
    fs::write(
        root.join("work/WILL"),
        template.replacen(&author_line, &edited, 1),
    )
    .unwrap();
    will(root, &["sign"])
        .assert()
        .code(1)
        .stderr(contains("author の鍵コメント"));
}
