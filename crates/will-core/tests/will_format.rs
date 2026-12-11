//! WILL の書式（設計 3 章）: 持ち物・借り物・止血・遺族への配慮・拡張・人向けの文の指紋。
//! 正常に読めるものと、一つでも崩れたら全体を拒むものを、境界まで確かめる。

mod common;

use common::{document, signed, with_extra, Key};
use will_core::plan::Plan;
use will_core::will::{
    human_digest, human_text, load, parse_unsigned, Action, Burden, Fallback, Publish, StanchStep,
    Will, WillError,
};

fn ok(text: &str) -> Will {
    parse_unsigned(text).unwrap_or_else(|e| panic!("拒まれた: {e:?}\n{text}"))
}

fn rejected(text: &str) -> String {
    match parse_unsigned(text) {
        Err(WillError::Unreadable(m)) => m,
        other => panic!("受理された、または別の失敗: {other:?}\n{text}"),
    }
}

fn extra(extra: &str) -> String {
    with_extra(&Key::new().public, extra)
}

const INHERIT_DOMAIN: &str = r#"[[rented]]
id = "domain"
kind = "domain"
ref = "example.net"
provider = "registrar"
action = "inherit"
heirs = ["github:heir-a", "github:heir-b"]
accept_within = "30d"
fallback = "close"
burdens = ["billing"]
"#;

/// `INHERIT_DOMAIN` の1行を差し替えたもの。
fn domain_with(from: &str, to: &str) -> String {
    assert!(INHERIT_DOMAIN.contains(from), "{from}");
    extra(&INHERIT_DOMAIN.replacen(from, to, 1))
}

fn domain_without(line: &str) -> String {
    domain_with(line, "")
}

// ---- 全部入りの正常系 ----

#[test]
fn a_will_with_every_section_is_read() {
    let key = Key::new();
    let body = format!(
        r#"# WILL

人向けの文。

```will
format = "will/0"
seq = 3
author = "{}"

[pulse]
warn_after = "30d"
grace = "30d"

[[stanch]]
step = "stop-billing"
when = "first"
ref = "cloudflare:account"
[[stanch]]
step = "revoke-keys"
when = "last"
ref = "github:deploy-keys"

[[owned]]
id = "memo"
kind = "github-repo"
ref = "github.com/example/design-memo"
action = "publish"
publish = {{ mode = "snapshot", to = "github.com/example/design-memo-archive" }}

[[owned]]
id = "repo"
kind = "github-repo"
ref = "github.com/example/notes"
action = "relax"
relax = {{ mode = "pre-granted", license = "MIT", scope = "own-contributions", notice = "fork-welcome", not_later_than = "2040-01-01" }}
requests = ["support-family"]

{INHERIT_DOMAIN}
[[rented]]
id = "userdata"
kind = "d1-database"
ref = "notes-db"
provider = "cloudflare"
action = "close"
burdens = ["personal-data"]
close = {{ export_window = "30d" }}

[family]
support_url = "https://example.org/support"
consented = true

[ext."github/environment/1"]
critical = false
reviewers = ["heir-a"]
```
"#,
        key.public
    );
    let will = load(&signed(&key, &body)).expect("署名つきで読める");
    assert_eq!(will.owned.len(), 2);
    assert_eq!(will.rented.len(), 2);
    assert_eq!(will.stanch.len(), 2);
    assert_eq!(will.stanch[0].step, StanchStep::StopBilling);
    assert_eq!(will.stanch[1].step, StanchStep::RevokeKeys);
    assert_eq!(will.ignored_extensions, ["github/environment/1"]);
    assert!(will.family.as_ref().unwrap().consented);
    assert!(matches!(
        &will.owned[0].action,
        Action::Publish(Publish::Snapshot { to }) if to == "github.com/example/design-memo-archive"
    ));
    let Action::Relax(relax) = &will.owned[1].action else {
        panic!()
    };
    assert_eq!(relax.license, "MIT");
    assert!(relax.fork_welcome_notice);
    assert_eq!(relax.not_later_than.unwrap().to_string(), "2040-01-01");
    assert!(will.owned[1].requests_support);
    let Action::Inherit(inherit) = &will.rented[0].action else {
        panic!()
    };
    assert_eq!(inherit.heirs, ["heir-a", "heir-b"]);
    assert_eq!(inherit.fallback, Fallback::Close);
    assert_eq!(will.rented[0].burdens, [Burden::Billing]);
    assert_eq!(will.rented[0].provider, "registrar");
}

#[test]
fn minimal_will_has_empty_new_sections() {
    let key = Key::new();
    let will = ok(&document(&key.public));
    assert!(will.rented.is_empty());
    assert!(will.stanch.is_empty());
    assert!(will.family.is_none());
    assert!(will.ignored_extensions.is_empty());
    assert!(will.human_digest.is_none());
}

// ---- 持ち物 ----

#[test]
fn owned_actions_need_their_own_table_and_nothing_else() {
    let key = Key::new();
    let base = document(&key.public);
    let with = |action: &str, more: &str| {
        base.replacen(
            "action = \"preserve\"",
            &format!("action = \"{action}\"\n{more}"),
            1,
        )
    };
    // 表のない publish / relax / close / inherit は拒む
    for action in ["publish", "relax", "close", "inherit"] {
        rejected(&with(action, ""));
    }
    // 別の行き先の表は書けない
    rejected(&with("preserve", "close = { export_window = \"30d\" }"));
    rejected(&with(
        "publish",
        "publish = { to = \"github.com/example/a\" }\nclose = { export_window = \"30d\" }",
    ));
    rejected(&with("preserve", "heirs = [\"github:a\"]"));
    // 正しい形は読める
    ok(&with("close", "close = { export_window = \"30d\" }"));
    ok(&with(
        "publish",
        "publish = { to = \"github.com/example/a\" }",
    ));
}

#[test]
fn owned_rejects_provider() {
    let key = Key::new();
    let text = document(&key.public).replacen(
        "action = \"preserve\"",
        "action = \"preserve\"\nprovider = \"x\"",
        1,
    );
    assert!(rejected(&text).contains("provider"));
}

#[test]
fn id_is_shared_between_owned_and_rented() {
    let text = extra(&INHERIT_DOMAIN.replacen("\"domain\"\nkind", "\"repo\"\nkind", 1));
    assert!(rejected(&text).contains("重複"));
}

// ---- 公開 ----

fn publish_with(table: &str) -> String {
    let key = Key::new();
    document(&key.public).replacen(
        "action = \"preserve\"",
        &format!("action = \"publish\"\npublish = {table}"),
        1,
    )
}

#[test]
fn publish_snapshot_is_the_default_and_needs_a_destination() {
    let will = ok(&publish_with("{ to = \"github.com/example/pub\" }"));
    assert!(matches!(
        will.owned[0].action,
        Action::Publish(Publish::Snapshot { .. })
    ));
    rejected(&publish_with("{}"));
    rejected(&publish_with("{ mode = \"snapshot\" }"));
}

#[test]
fn publish_destination_must_be_a_different_valid_repository() {
    for to in [
        "github.com/example/notes",
        "GitHub.com/Example/Notes",
        "example/pub",
        "github.com/example",
        "https://github.com/example/pub",
        "github.com/例/pub",
    ] {
        rejected(&publish_with(&format!("{{ to = \"{to}\" }}")));
    }
}

#[test]
fn publish_flip_takes_no_destination() {
    let will = ok(&publish_with("{ mode = \"flip\" }"));
    assert!(matches!(
        will.owned[0].action,
        Action::Publish(Publish::Flip)
    ));
    rejected(&publish_with(
        "{ mode = \"flip\", to = \"github.com/example/pub\" }",
    ));
    for mode in ["Flip", "visibility", "", "public"] {
        rejected(&publish_with(&format!(
            "{{ mode = \"{mode}\", to = \"github.com/example/pub\" }}"
        )));
    }
}

// ---- 緩める ----

fn relax_with(table: &str) -> String {
    let key = Key::new();
    document(&key.public).replacen(
        "action = \"preserve\"",
        &format!("action = \"relax\"\nrelax = {table}"),
        1,
    )
}

#[test]
fn relax_only_pre_granted_with_a_permissive_license() {
    ok(&relax_with("{ mode = \"pre-granted\", license = \"MIT\" }"));
    for license in [
        "MIT",
        "Apache-2.0",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "ISC",
        "0BSD",
        "Unlicense",
        "CC0-1.0",
    ] {
        ok(&relax_with(&format!(
            "{{ mode = \"pre-granted\", license = \"{license}\" }}"
        )));
    }
    for license in [
        "GPL-3.0",
        "AGPL-3.0",
        "mit",
        "MIT ",
        "",
        "Proprietary",
        "MIT OR GPL-3.0",
    ] {
        rejected(&relax_with(&format!(
            "{{ mode = \"pre-granted\", license = \"{license}\" }}"
        )));
    }
    // 発動時の書き換え（B）は、この版では解釈しない
    rejected(&relax_with("{ mode = \"rewrite\", license = \"MIT\" }"));
    rejected(&relax_with("{ license = \"MIT\" }"));
    rejected(&relax_with("{ mode = \"pre-granted\" }"));
}

#[test]
fn relax_scope_is_only_own_contributions() {
    ok(&relax_with(
        "{ mode = \"pre-granted\", license = \"MIT\", scope = \"own-contributions\" }",
    ));
    for scope in ["all", "everything", ""] {
        rejected(&relax_with(&format!(
            "{{ mode = \"pre-granted\", license = \"MIT\", scope = \"{scope}\" }}"
        )));
    }
}

#[test]
fn relax_notice_and_date_boundaries() {
    ok(&relax_with(
        "{ mode = \"pre-granted\", license = \"MIT\", notice = \"fork-welcome\" }",
    ));
    rejected(&relax_with(
        "{ mode = \"pre-granted\", license = \"MIT\", notice = \"shout\" }",
    ));
    for date in ["2040-01-01", "2024-02-29", "9999-12-31"] {
        ok(&relax_with(&format!(
            "{{ mode = \"pre-granted\", license = \"MIT\", not_later_than = \"{date}\" }}"
        )));
    }
    for date in [
        "2025-02-29",
        "2040-13-01",
        "2040-00-10",
        "2040-01-32",
        "2040-1-1",
        "20400101",
        "2040/01/01",
        "2040-01-01T00:00:00Z",
        " 2040-01-01",
        "",
        "+2040-01-01",
    ] {
        rejected(&relax_with(&format!(
            "{{ mode = \"pre-granted\", license = \"MIT\", not_later_than = \"{date}\" }}"
        )));
    }
}

#[test]
fn relax_cannot_be_written_on_rented() {
    let text = extra(
        &INHERIT_DOMAIN
            .replace("action = \"inherit\"", "action = \"relax\"")
            .replace(
                "heirs = [\"github:heir-a\", \"github:heir-b\"]\naccept_within = \"30d\"\nfallback = \"close\"\n",
                "relax = { mode = \"pre-granted\", license = \"MIT\" }\n",
            ),
    );
    assert!(rejected(&text).contains("借り物"));
}

// ---- 継ぐ ----

#[test]
fn inherit_requires_heirs_period_and_a_last_destination() {
    ok(&extra(INHERIT_DOMAIN));
    for line in [
        "heirs = [\"github:heir-a\", \"github:heir-b\"]\n",
        "accept_within = \"30d\"\n",
        "fallback = \"close\"\n",
        "provider = \"registrar\"\n",
        "action = \"inherit\"\n",
    ] {
        rejected(&domain_without(line));
    }
}

#[test]
fn heirs_boundaries() {
    let heirs = |list: &str| domain_with("[\"github:heir-a\", \"github:heir-b\"]", list);
    ok(&heirs("[\"github:a\"]"));
    let ten: Vec<String> = (0..10).map(|i| format!("\"github:h{i}\"")).collect();
    ok(&heirs(&format!("[{}]", ten.join(","))));
    let eleven: Vec<String> = (0..11).map(|i| format!("\"github:h{i}\"")).collect();
    rejected(&heirs(&format!("[{}]", eleven.join(","))));
    rejected(&heirs("[]"));
    rejected(&heirs("[\"github:a\", \"github:a\"]"));
    for bad in [
        "\"a\"",
        "\"github:\"",
        "\"gitlab:a\"",
        "\"github:a b\"",
        "\"github:@a\"",
        "\"github:a/b\"",
        "\"GitHub:a\"",
    ] {
        rejected(&heirs(&format!("[{bad}]")));
    }
}

#[test]
fn accept_within_is_days_only() {
    ok(&domain_with(
        "accept_within = \"30d\"",
        "accept_within = \"1d\"",
    ));
    ok(&domain_with(
        "accept_within = \"30d\"",
        "accept_within = \"36500d\"",
    ));
    for bad in ["0d", "36501d", "15m", "30", "30h", "-1d", ""] {
        rejected(&domain_with(
            "accept_within = \"30d\"",
            &format!("accept_within = \"{bad}\""),
        ));
    }
}

#[test]
fn fallback_rented_may_only_close_but_owned_may_preserve() {
    rejected(&domain_with(
        "fallback = \"close\"",
        "fallback = \"preserve\"",
    ));
    rejected(&domain_with(
        "fallback = \"close\"",
        "fallback = \"inherit\"",
    ));
    let key = Key::new();
    let owned = |fallback: &str| {
        document(&key.public).replacen(
            "action = \"preserve\"",
            &format!(
                "action = \"inherit\"\nheirs = [\"github:a\"]\naccept_within = \"7d\"\nfallback = \"{fallback}\""
            ),
            1,
        )
    };
    let will = ok(&owned("preserve"));
    let Action::Inherit(i) = &will.owned[0].action else {
        panic!()
    };
    assert_eq!(i.fallback, Fallback::Preserve);
    ok(&owned("close"));
    rejected(&owned("delete"));
}

// ---- 借り物 ----

#[test]
fn rented_needs_provider_and_a_known_kind() {
    rejected(&domain_without("provider = \"registrar\"\n"));
    for provider in ["", "a b", "a/b", "."] {
        rejected(&domain_with(
            "provider = \"registrar\"",
            &format!("provider = \"{provider}\""),
        ));
    }
    for kind in ["domain", "server", "d1-database", "package-name"] {
        ok(&domain_with(
            "kind = \"domain\"",
            &format!("kind = \"{kind}\""),
        ));
    }
    for kind in ["github-repo", "Domain", "", "database"] {
        rejected(&domain_with(
            "kind = \"domain\"",
            &format!("kind = \"{kind}\""),
        ));
    }
}

#[test]
fn rented_ref_is_a_plain_name() {
    for good in ["example.net", "notes-db", "cloudflare:account", "a/b"] {
        ok(&domain_with(
            "ref = \"example.net\"",
            &format!("ref = \"{good}\""),
        ));
    }
    for bad in ["", "/etc", "a..b", "a b", "a;b", "https://x?a=b"] {
        rejected(&domain_with(
            "ref = \"example.net\"",
            &format!("ref = \"{bad}\""),
        ));
    }
    let long = "a".repeat(254);
    rejected(&domain_with(
        "ref = \"example.net\"",
        &format!("ref = \"{long}\""),
    ));
    let max = "a".repeat(253);
    ok(&domain_with(
        "ref = \"example.net\"",
        &format!("ref = \"{max}\""),
    ));
}

#[test]
fn rented_cannot_be_preserved_or_published() {
    let preserve = INHERIT_DOMAIN.replace(
        "action = \"inherit\"\nheirs = [\"github:heir-a\", \"github:heir-b\"]\naccept_within = \"30d\"\nfallback = \"close\"\n",
        "action = \"preserve\"\n",
    );
    assert!(rejected(&extra(&preserve)).contains("借り物"));
    let publish = preserve.replace(
        "action = \"preserve\"",
        "action = \"publish\"\npublish = { mode = \"flip\" }",
    );
    assert!(rejected(&extra(&publish)).contains("借り物"));
}

#[test]
fn rented_close_needs_an_export_window() {
    let close = INHERIT_DOMAIN.replace(
        "action = \"inherit\"\nheirs = [\"github:heir-a\", \"github:heir-b\"]\naccept_within = \"30d\"\nfallback = \"close\"\n",
        "action = \"close\"\nclose = { export_window = \"30d\" }\n",
    );
    ok(&extra(&close));
    rejected(&extra(
        &close.replace("close = { export_window = \"30d\" }\n", ""),
    ));
    for bad in ["0d", "36501d", "30m", "", "30"] {
        rejected(&extra(
            &close.replace("\"30d\" }", &format!("\"{bad}\" }}")),
        ));
    }
}

#[test]
fn burdens_are_known_and_unique() {
    for burden in ["personal-data", "billing", "vulnerabilities"] {
        ok(&domain_with(
            "burdens = [\"billing\"]",
            &format!("burdens = [\"{burden}\"]"),
        ));
    }
    let all = ok(&domain_with(
        "burdens = [\"billing\"]",
        "burdens = [\"personal-data\", \"billing\", \"vulnerabilities\"]",
    ));
    assert_eq!(all.rented[0].burdens.len(), 3);
    ok(&domain_with("burdens = [\"billing\"]", "burdens = []"));
    rejected(&domain_with(
        "burdens = [\"billing\"]",
        "burdens = [\"debt\"]",
    ));
    rejected(&domain_with(
        "burdens = [\"billing\"]",
        "burdens = [\"billing\", \"billing\"]",
    ));
    rejected(&domain_with(
        "burdens = [\"billing\"]",
        "burdens = [\"Billing\"]",
    ));
}

// ---- 止血 ----

fn stanch(items: &[(&str, &str, &str)]) -> String {
    let body: String = items
        .iter()
        .map(|(step, when, target)| {
            format!("[[stanch]]\nstep = \"{step}\"\nwhen = \"{when}\"\nref = \"{target}\"\n")
        })
        .collect();
    extra(&body)
}

#[test]
fn stanch_order_billing_first_keys_last() {
    let will = ok(&stanch(&[
        ("stop-billing", "first", "cloudflare:account"),
        ("revoke-keys", "last", "github:deploy-keys"),
    ]));
    assert_eq!(will.stanch[0].step, StanchStep::StopBilling);
    assert_eq!(will.stanch[1].step, StanchStep::RevokeKeys);
    // 片方だけ、同じ手順を複数、でもよい
    ok(&stanch(&[("stop-billing", "first", "cloudflare:account")]));
    ok(&stanch(&[("revoke-keys", "last", "github:deploy-keys")]));
    ok(&stanch(&[
        ("stop-billing", "first", "cloudflare:account"),
        ("stop-billing", "first", "vercel:team"),
        ("revoke-keys", "last", "github:deploy-keys"),
        ("revoke-keys", "last", "cloudflare:api-keys"),
    ]));
}

#[test]
fn stanch_rejects_every_order_violation() {
    // 鍵の無効化を先に（when の取り違えも含む）
    assert!(rejected(&stanch(&[("revoke-keys", "first", "github:deploy-keys")])).contains("鍵"));
    assert!(rejected(&stanch(&[("stop-billing", "last", "cloudflare:account")])).contains("課金"));
    // 書いた順が逆
    rejected(&stanch(&[
        ("revoke-keys", "last", "github:deploy-keys"),
        ("stop-billing", "first", "cloudflare:account"),
    ]));
    // 後ろから2番目で逆転
    rejected(&stanch(&[
        ("stop-billing", "first", "a:x"),
        ("revoke-keys", "last", "a:y"),
        ("stop-billing", "first", "a:z"),
    ]));
}

#[test]
fn stanch_step_when_and_ref_are_closed_sets_or_plain_names() {
    for step in ["wipe", "Stop-Billing", "", "delete-data"] {
        rejected(&stanch(&[(step, "first", "a:b")]));
    }
    for when in ["middle", "First", "", "now"] {
        rejected(&stanch(&[("stop-billing", when, "a:b")]));
    }
    for target in [
        "",
        "cloudflare",
        "cloudflare:",
        ":account",
        "a:b:c",
        "a b:c",
        "a:b c",
    ] {
        rejected(&stanch(&[("stop-billing", "first", target)]));
    }
}

#[test]
fn stanch_ref_cannot_name_the_executors_own_credentials() {
    for target in [
        "github:token",
        "github:GitHub-Token",
        "github:app",
        "github:github-app",
        "github:actions-token",
        "will:executor",
        // 大文字小文字・区切りの違いで素通りしない
        "github:GITHUB_TOKEN",
        "github:actions_token",
        "github:Actions.Token",
        "github:GITHUB-APP",
        "github:github_app",
        "github:my-secret",
        "github:client-credentials",
        "github:deploy-password",
        "github:tokens",
        "github:installation-token-2",
        // 提供元の側も見る
        "token:deploy-keys",
        "app:deploy-keys",
        "executor:x",
        "secret:x",
    ] {
        assert!(
            rejected(&stanch(&[("revoke-keys", "last", target)])).contains("実行役"),
            "{target}"
        );
    }
    // 語として含まなければ通す（apple は app ではない）
    for good in [
        "github:deploy-keys",
        "cloudflare:api-keys",
        "apple:team",
        "github:happy",
    ] {
        ok(&stanch(&[("revoke-keys", "last", good)]));
    }
}

#[test]
fn stanch_duplicates_and_missing_keys_are_rejected() {
    rejected(&stanch(&[
        ("stop-billing", "first", "a:b"),
        ("stop-billing", "first", "a:b"),
    ]));
    for missing in [
        "step = \"stop-billing\"\n",
        "when = \"first\"\n",
        "ref = \"a:b\"\n",
    ] {
        let text = extra("[[stanch]]\nstep = \"stop-billing\"\nwhen = \"first\"\nref = \"a:b\"\n")
            .replacen(missing, "", 1);
        rejected(&text);
    }
    rejected(&extra(
        "[[stanch]]\nstep = \"stop-billing\"\nwhen = \"first\"\nref = \"a:b\"\nsecret = \"x\"\n",
    ));
}

// ---- 遺族への配慮 ----

fn family(body: &str) -> String {
    extra(&format!("[family]\n{body}"))
}

#[test]
fn family_has_only_a_url_and_a_consent_flag() {
    let will = ok(&family(
        "support_url = \"https://example.org/support\"\nconsented = true",
    ));
    let f = will.family.unwrap();
    assert_eq!(f.support_url, "https://example.org/support");
    assert!(f.consented);
    ok(&family(
        "support_url = \"https://example.org\"\nconsented = false",
    ));
}

#[test]
fn family_rejects_every_personal_field() {
    for field in [
        "name = \"x\"",
        "child = \"x\"",
        "children = [\"x\"]",
        "relationship = \"son\"",
        "age = 7",
        "school = \"x\"",
        "email = \"x\"",
        "address = \"x\"",
        "note = \"x\"",
        "members = []",
    ] {
        let text = family(&format!(
            "support_url = \"https://example.org/support\"\nconsented = true\n{field}"
        ));
        let m = rejected(&text);
        assert!(
            m.contains("知らないキー") || m.contains("unknown"),
            "{field}: {m}"
        );
    }
}

#[test]
fn family_url_is_plain_https_only() {
    for url in [
        "https://example.org",
        "https://example.org/a/b?x=1#y",
        "https://a.b",
    ] {
        ok(&family(&format!(
            "support_url = \"{url}\"\nconsented = true"
        )));
    }
    for url in [
        "http://example.org",
        "ftp://example.org",
        "HTTPS://example.org",
        "https://",
        "https:///path",
        "https://user:pass@example.org",
        "https://user@example.org",
        "https://example.org/a b",
        "https://example.org/日本語",
        "example.org",
        "//example.org",
        "javascript:alert(1)",
        "",
    ] {
        rejected(&family(&format!(
            "support_url = \"{url}\"\nconsented = true"
        )));
    }
    let path = "a".repeat(200 - "https://x.org/".len());
    ok(&family(&format!(
        "support_url = \"https://x.org/{path}\"\nconsented = true"
    )));
    rejected(&family(&format!(
        "support_url = \"https://x.org/{path}a\"\nconsented = true"
    )));
}

#[test]
fn family_requires_both_keys() {
    rejected(&family("support_url = \"https://example.org\""));
    rejected(&family("consented = true"));
    rejected(&family(
        "support_url = \"https://example.org\"\nconsented = \"true\"",
    ));
    rejected(&extra("[family]"));
}

#[test]
fn requests_support_family_needs_a_family_section() {
    let key = Key::new();
    let with_request = |text: String| {
        text.replacen(
            "action = \"preserve\"",
            "action = \"preserve\"\nrequests = [\"support-family\"]",
            1,
        )
    };
    rejected(&with_request(document(&key.public)));
    let will = ok(&with_request(with_extra(
        &key.public,
        "[family]\nsupport_url = \"https://example.org\"\nconsented = true",
    )));
    assert!(will.owned[0].requests_support);
    for bad in [
        "[\"pay\"]",
        "[\"support-family\", \"support-family\"]",
        "[]",
        "[\"\"]",
    ] {
        let text = document(&key.public).replacen(
            "action = \"preserve\"",
            &format!("action = \"preserve\"\nrequests = {bad}"),
            1,
        );
        rejected(&text.replacen(
            "```\n",
            "\n[family]\nsupport_url = \"https://example.org\"\nconsented = true\n```\n",
            1,
        ));
    }
}

#[test]
fn the_support_url_is_shown_only_when_consented_and_requested() {
    let key = Key::new();
    let build = |consented: bool, request: bool| {
        let text = document(&key.public).replacen(
            "action = \"preserve\"",
            &format!(
                "action = \"preserve\"\n{}",
                if request {
                    "requests = [\"support-family\"]"
                } else {
                    ""
                }
            ),
            1,
        );
        let text = text.replacen(
            "```\n",
            &format!(
                "\n[family]\nsupport_url = \"https://example.org/support\"\nconsented = {consented}\n```\n"
            ),
            1,
        );
        Plan::from_will(&ok(&text)).describe()
    };
    let shown = build(true, true);
    assert!(shown.contains("https://example.org/support"), "{shown}");
    assert!(shown.contains("義務ではありません"));
    assert!(!build(false, true).contains("example.org"));
    assert!(!build(true, false).contains("example.org"));
}

// ---- 拡張 ----

#[test]
fn critical_extension_rejects_the_whole_will() {
    for body in [
        "[ext.\"github/environment/1\"]\ncritical = true",
        "[ext.\"github/environment/1\"]\nreviewers = [\"a\"]",
        "[ext.\"github/environment/1\"]",
    ] {
        let m = rejected(&extra(body));
        assert!(m.contains("critical"), "{body}: {m}");
    }
}

#[test]
fn non_critical_extension_is_ignored_and_reported_in_the_dry_run() {
    let text = extra(
        "[ext.\"github/environment/1\"]\ncritical = false\nreviewers = [\"heir-a\"]\n\
         [ext.\"gitlab/protected-environment/2\"]\ncritical = false",
    );
    let will = ok(&text);
    assert_eq!(
        will.ignored_extensions,
        ["github/environment/1", "gitlab/protected-environment/2"]
    );
    let dry_run = Plan::from_will(&will).describe();
    assert!(dry_run.contains("無視した拡張"));
    assert!(dry_run.contains("github/environment/1"));
    assert!(dry_run.contains("gitlab/protected-environment/2"));
    // 無視した拡張がなければ、その見出しも出さない
    let plain = Plan::from_will(&ok(&document(&Key::new().public))).describe();
    assert!(!plain.contains("無視した拡張"));
}

#[test]
fn one_critical_extension_among_ignorable_ones_still_rejects_everything() {
    rejected(&extra(
        "[ext.\"a/b/1\"]\ncritical = false\n[ext.\"c/d/1\"]\ncritical = true",
    ));
    // 基本の語彙が壊れていれば、拡張が無視できても拒む
    let text = extra("[ext.\"a/b/1\"]\ncritical = false").replacen("\"preserve\"", "\"vanish\"", 1);
    rejected(&text);
}

#[test]
fn critical_must_be_a_boolean() {
    for value in ["\"false\"", "0", "1", "\"\"", "[]"] {
        rejected(&extra(&format!("[ext.\"a/b/1\"]\ncritical = {value}")));
    }
}

#[test]
fn extension_names_need_a_name_and_a_numeric_version() {
    for key in [
        "a/1",
        "github/environment/1",
        "a-b/c-d/2",
        "a/b/10",
        "x/123456789",
    ] {
        ok(&extra(&format!("[ext.\"{key}\"]\ncritical = false")));
    }
    for key in [
        "github/environment",
        "environment",
        "a/0",
        "a/01",
        "a/b/v1",
        "a/b/1.0",
        "a/b/1234567890",
        "A/b/1",
        "a//1",
        "/a/1",
        "a/1/",
        "a b/1",
        "a/b/",
        "",
        "日本/1",
    ] {
        rejected(&extra(&format!("[ext.\"{key}\"]\ncritical = false")));
    }
}

#[test]
fn an_empty_extension_table_is_nothing_to_ignore() {
    let text = extra("[ext]");
    assert!(ok(&text).ignored_extensions.is_empty());
}

// ---- 版 ----

#[test]
fn an_unknown_format_version_is_refused_before_reading_the_rest() {
    let key = Key::new();
    for format in [
        "will/1", "will/0.1", "will/00", "will/", "WILL/0", "will/-1", "",
    ] {
        let text = document(&key.public).replacen("\"will/0\"", &format!("\"{format}\""), 1);
        let m = rejected(&text);
        assert!(m.contains("知らない版"), "{format}: {m}");
    }
    // 版が違えば、他の語彙が今の版で読める形でも拒む。新しい版の中身が壊れていても、版のせいで拒む
    let future = document(&key.public)
        .replacen("\"will/0\"", "\"will/9\"", 1)
        .replacen("[pulse]", "[pulse]\nnew_in_v9 = 1", 1);
    assert!(rejected(&future).contains("知らない版"));
    let numeric = document(&key.public).replacen("format = \"will/0\"", "format = 0", 1);
    assert!(rejected(&numeric).contains("format"));
}

// ---- human_digest ----

fn with_digest(key: &Key, human: &str, digest: &str) -> String {
    format!(
        "{human}```will\nformat = \"will/0\"\nseq = 1\nhuman_digest = \"{digest}\"\nauthor = \"{}\"\n\n[pulse]\nwarn_after = \"30d\"\ngrace = \"30d\"\n```\n",
        key.public
    )
}

#[test]
fn matching_digest_is_accepted() {
    let key = Key::new();
    let human = "# WILL\n\n残してください。\n\n";
    let text = with_digest(&key, human, &human_digest(human));
    let will = ok(&text);
    assert_eq!(
        will.human_digest.as_deref(),
        Some(human_digest(human).as_str())
    );
    assert_eq!(human_text(&text), Some(human));
}

#[test]
fn digest_format_is_sha256_lowercase_hex() {
    let d = human_digest("x");
    assert_eq!(d.len(), "sha256:".len() + 64);
    assert!(d.starts_with("sha256:"));
    assert_eq!(d, human_digest("x"));
    assert_ne!(d, human_digest("y"));
    // 既知の値（SHA-256("abc")）
    assert_eq!(
        human_digest("abc"),
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn any_change_to_the_human_text_is_detected() {
    let key = Key::new();
    let human = "# WILL\n\n残してください。\n\n";
    let digest = human_digest(human);
    for changed in [
        "# WILL\n\n全部消してください。\n\n",
        "# WILL\n\n残してください。\n",
        "# WILL\n\n残してください。\n\n\n",
        "# WILL\n\n残してください。 \n\n",
        "# will\n\n残してください。\n\n",
        "\n# WILL\n\n残してください。\n\n",
        "# WILL\n\n残してください\u{200b}。\n\n",
    ] {
        let m = rejected(&with_digest(&key, changed, &digest));
        assert!(m.contains("human_digest"), "{changed:?}: {m}");
    }
}

#[test]
fn the_error_tells_the_correct_digest() {
    let key = Key::new();
    let human = "# WILL\n\n変えた文。\n\n";
    let m = rejected(&with_digest(&key, human, &human_digest("元の文")));
    assert!(m.contains(&human_digest(human)), "{m}");
}

#[test]
fn malformed_digest_is_rejected() {
    let key = Key::new();
    let human = "# WILL\n\n";
    let good = human_digest(human);
    let hex = good.strip_prefix("sha256:").unwrap();
    for bad in [
        String::new(),
        "sha256:".to_string(),
        hex.to_string(),
        format!("sha1:{hex}"),
        format!("SHA256:{hex}"),
        format!("sha256:{}", hex.to_uppercase()),
        format!("sha256:{}", &hex[..63]),
        format!("sha256:{hex}0"),
        format!("sha256:{}g", &hex[..63]),
        format!("sha256: {hex}"),
    ] {
        rejected(&with_digest(&key, human, &bad));
    }
}

#[test]
fn digest_is_checked_for_a_signed_will_too() {
    let key = Key::new();
    let human = "# WILL\n\n残してください。\n\n";
    let body = with_digest(&key, human, &human_digest(human));
    assert!(load(&signed(&key, &body)).is_ok());
    // 署名つきでも、文と指紋が食い違えば読めない（署名の検証より前に検出する）
    let tampered = body.replacen("残してください", "全部消してください", 1);
    let result = load(&signed(&key, &tampered));
    assert!(
        matches!(result, Err(WillError::Unreadable(_))),
        "{result:?}"
    );
}

#[test]
fn digest_covers_only_the_text_before_the_fence() {
    let key = Key::new();
    let human = "# WILL\n\n本文\n\n```toml\nx = 1\n```\n\n";
    ok(&with_digest(&key, human, &human_digest(human)));
    // 囲みが正しくなければ、人向けの文を切り出さない
    assert_eq!(human_text("人向けだけ\n"), None);
}

// ---- 上限（大きさ・件数） ----

fn owned_item(i: usize) -> String {
    format!(
        "[[owned]]\nid = \"r{i}\"\nkind = \"github-repo\"\nref = \"github.com/example/r{i}\"\naction = \"preserve\"\n"
    )
}

#[test]
fn item_counts_have_an_upper_bound() {
    let key = Key::new();
    let with = |n: usize| {
        let items: String = (1..n).map(owned_item).collect();
        with_extra(&key.public, &items)
    };
    // 元の1件 + 追加の件数
    ok(&with(will_core::will::MAX_ITEMS));
    assert!(rejected(&with(will_core::will::MAX_ITEMS + 1)).contains("上限"));
}

#[test]
fn rented_stanch_and_ext_counts_have_upper_bounds() {
    let n = will_core::will::MAX_ITEMS + 1;
    let rented: String = (0..n)
        .map(|i| {
            format!(
                "[[rented]]\nid = \"d{i}\"\nkind = \"domain\"\nref = \"d{i}.example\"\nprovider = \"p\"\naction = \"close\"\nclose = {{ export_window = \"1d\" }}\n"
            )
        })
        .collect();
    assert!(rejected(&extra(&rented)).contains("上限"));
    let stanch: String = (0..n)
        .map(|i| {
            format!("[[stanch]]\nstep = \"stop-billing\"\nwhen = \"first\"\nref = \"a:b{i}\"\n")
        })
        .collect();
    assert!(rejected(&extra(&stanch)).contains("上限"));
    let ext = |count: usize| -> String {
        (0..count)
            .map(|i| format!("[ext.\"a/x{i}/1\"]\ncritical = false\n"))
            .collect()
    };
    ok(&extra(&ext(will_core::will::MAX_EXT)));
    assert!(rejected(&extra(&ext(will_core::will::MAX_EXT + 1))).contains("上限"));
}

#[test]
fn oversized_input_is_refused_quickly_without_parsing() {
    let key = Key::new();
    let started = std::time::Instant::now();
    // 2万件・約60MB
    let items: String = (0..20_000).map(|i| owned_item(i + 1000)).collect();
    let big = with_extra(&key.public, &items.repeat(30));
    assert!(big.len() > 50_000_000, "{}", big.len());
    assert!(rejected(&big).contains("大きすぎます"));
    assert!(matches!(
        load(&big),
        Err(WillError::Unreadable(m)) if m.contains("大きすぎます")
    ));
    assert!(started.elapsed().as_secs() < 2, "{:?}", started.elapsed());
}

#[test]
fn byte_limit_boundary() {
    let key = Key::new();
    let max = will_core::will::MAX_BYTES;
    // コメントで埋めて、長さをちょうど合わせる
    let make = |len: usize| {
        let base = with_extra(&key.public, "# ");
        let missing = len - base.len();
        let t = base.replacen("# \n", &format!("# {}\n", "a".repeat(missing)), 1);
        assert_eq!(t.len(), len);
        t
    };
    ok(&make(max));
    assert!(rejected(&make(max + 1)).contains("大きすぎます"));
}

// ---- 拡張の本文の上限 ----

#[test]
fn extension_body_is_bounded_and_its_fields_are_reported() {
    let will = ok(&extra(
        "[ext.\"a/b/1\"]\ncritical = false\nreviewers = [\"x\"]\nlevel = 2",
    ));
    assert_eq!(
        will.ignored_extension_fields,
        [(
            "a/b/1".to_string(),
            vec!["level".to_string(), "reviewers".to_string()]
        )]
    );
    let fields = |n: usize| -> String { (0..n).map(|i| format!("f{i} = 1\n")).collect() };
    let max = will_core::will::MAX_EXT_FIELDS;
    ok(&extra(&format!(
        "[ext.\"a/b/1\"]\ncritical = false\n{}",
        fields(max)
    )));
    assert!(rejected(&extra(&format!(
        "[ext.\"a/b/1\"]\ncritical = false\n{}",
        fields(max + 1)
    )))
    .contains("大きすぎます"));
    // 1つの値が長すぎる（個人情報の置き場にされない）
    let long = "x".repeat(will_core::will::MAX_EXT_BYTES);
    assert!(rejected(&extra(&format!(
        "[ext.\"a/b/1\"]\ncritical = false\nnote = \"{long}\""
    )))
    .contains("大きすぎます"));
    ok(&extra(
        "[ext.\"a/b/1\"]\ncritical = false\nnote = \"short\"",
    ));
}

// ---- フェンスの判定 ----

#[test]
fn fences_of_other_languages_that_merely_start_with_will_are_ordinary_blocks() {
    let key = Key::new();
    for info in ["willow", "willing", "will2", "willful text"] {
        let text = document(&key.public).replacen(
            "# WILL\n",
            &format!("# WILL\n\n```{info}\nx\n```\n"),
            1,
        );
        ok(&text);
    }
    // will 自身（後ろに語が続くものを含む）は、紛らわしいので全体を拒む
    for info in ["will", "WILL", "will toml"] {
        let text = document(&key.public).replacen(
            "# WILL\n",
            &format!("# WILL\n\n```{info}\nx\n```\n"),
            1,
        );
        rejected(&text);
    }
}

// ---- GitHub の名前 ----

#[test]
fn github_logins_follow_githubs_rules() {
    for good in ["a", "heir-a", "A1", "a-b-c", &"a".repeat(39)] {
        ok(&domain_with(
            "\"github:heir-a\"",
            &format!("\"github:{good}\""),
        ));
    }
    for bad in ["a_b", "a.b", "-a", "a-", "a--b", &"a".repeat(40), "日本"] {
        rejected(&domain_with(
            "\"github:heir-a\"",
            &format!("\"github:{bad}\""),
        ));
    }
}

#[test]
fn repository_refs_use_login_and_repository_name_rules() {
    let key = Key::new();
    let with_ref =
        |target: &str| document(&key.public).replacen("github.com/example/notes", target, 1);
    for good in [
        "github.com/a-b/notes",
        "github.com/example/my_repo.v2",
        &format!("github.com/example/{}", "r".repeat(100)),
    ] {
        ok(&with_ref(good));
    }
    for bad in [
        "github.com/a_b/notes",
        "github.com/-a/notes",
        "github.com/a--b/notes",
        "github.com/a.b/notes",
        "github.com/example/notes.git",
        &format!("github.com/example/{}", "r".repeat(101)),
        &format!("github.com/{}/notes", "a".repeat(40)),
    ] {
        rejected(&with_ref(bad));
    }
}

// ---- dry-run の relax の文面 ----

#[test]
fn relax_dry_run_does_not_assert_legal_effect() {
    let will = ok(&relax_with(
        "{ mode = \"pre-granted\", license = \"MIT\", not_later_than = \"2040-01-01\" }",
    ));
    let text = Plan::from_will(&will).describe();
    assert!(text.contains("と WILL に書かれています"), "{text}");
    assert!(text.contains("法的な効力は未確認"), "{text}");
    assert!(!text.contains("許諾は後から取り消せません"), "{text}");
}

// ---- 再レビューの指摘 ----

#[test]
fn decoded_extension_values_are_collected_for_the_secret_check() {
    let will = ok(&extra(
        "[ext.\"a/b/1\"]\ncritical = false\nnote = \"\"\"ghp_\\\n    abcdef\"\"\"\nparts = [\"ghp_\", \"xyz\"]\n",
    ));
    let (_, values) = &will.ignored_extension_values[0];
    // 複数行文字列の行継続は、復号すると連続する
    assert!(values.iter().any(|v| v == "ghp_abcdef"), "{values:?}");
    // 配列は、各要素と連結の両方
    assert!(values.iter().any(|v| v == "ghp_xyz"), "{values:?}");
    assert!(values.iter().any(|v| v == "parts"), "{values:?}");
}

#[test]
fn stanch_ref_words_refuse_credentials_by_guess_and_pass_legitimate_names() {
    for target in [
        "github:ghp",
        "github:my-ghp",
        "github:oauth",
        "github:oauth-app",
        "github:bearer",
        "github:cred",
        "github:creds",
        "github:apikey",
        "github:api-key",
        "github:API_KEY",
        "github:sa-key",
        "github:deploy-key",
        "github:pat",
        "github:pats",
        "github:github-app",
        "github:app",
        "app:x",
        "self:x",
    ] {
        assert!(
            rejected(&stanch(&[("revoke-keys", "last", target)])).contains("実行役"),
            "{target}"
        );
    }
    for target in [
        "github:my-app-repo",
        "github:app_x",
        "github:myapp",
        "github:deploy-keys",
        "github:patch",
        "github:happy-path",
        "github:credit-card-stop",
        "cloudflare:apps-team",
        "self-hosted:runner",
    ] {
        ok(&stanch(&[("revoke-keys", "last", target)]));
    }
}

#[test]
fn heirs_are_compared_case_insensitively() {
    rejected(&domain_with(
        "[\"github:heir-a\", \"github:heir-b\"]",
        "[\"github:Heir-A\", \"github:heir-a\"]",
    ));
    ok(&domain_with(
        "[\"github:heir-a\", \"github:heir-b\"]",
        "[\"github:heir-a\", \"github:heir-b2\"]",
    ));
}

#[test]
fn repository_names_ending_in_dot_git_are_refused_in_any_case() {
    let key = Key::new();
    for name in ["notes.git", "notes.GIT", "notes.Git"] {
        rejected(&document(&key.public).replacen(
            "github.com/example/notes",
            &format!("github.com/example/{name}"),
            1,
        ));
    }
}
