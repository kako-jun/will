//! 行き先ごとの予行の文。読み取った事実の差し込みと、未取得・未検査の書き方。

use chrono::{NaiveDate, TimeDelta};
use will_core::facts::{
    AuthorCount, Evidence, Facts, Fetched, FileSummary, Finding, HistoryCounts, PublishFacts,
    RelaxFacts, Scan,
};
use will_core::plan::{Item, Plan};
use will_core::will::{Action, Burden, Close, Fallback, Inherit, Publish, Relax};

fn item(id: &str, action: Action) -> Item {
    Item {
        id: id.into(),
        target: "github.com/example/notes".into(),
        provider: None,
        kind: None,
        action,
        burdens: vec![],
        reversible: false,
        requests_support: false,
    }
}

fn plan(items: Vec<Item>) -> Plan {
    Plan {
        items,
        stanch: vec![],
        support_url: None,
        ignored_extensions: vec![],
    }
}

fn snapshot() -> Action {
    Action::Publish(Publish::Snapshot {
        to: "github.com/example/notes-archive".into(),
    })
}

fn relax() -> Action {
    Action::Relax(Relax {
        license: "MIT".into(),
        fork_welcome_notice: true,
        not_later_than: NaiveDate::from_ymd_opt(2040, 1, 1),
    })
}

fn files(total: usize, shown: usize) -> Fetched<FileSummary> {
    Fetched::Got(FileSummary {
        total,
        top: (0..shown).map(|n| format!("src/file{n}.rs")).collect(),
    })
}

fn with(id: &str, facts: Facts) -> Evidence {
    let mut e = Evidence::default();
    e.insert(id, facts);
    e
}

fn publish(
    files: Option<Fetched<FileSummary>>,
    counts: Option<HistoryCounts>,
    scan: Scan,
) -> Facts {
    Facts::Publish(PublishFacts {
        files,
        counts,
        scan,
    })
}

fn describe(item: Item, evidence: &Evidence) -> String {
    plan(vec![item]).describe_with(evidence)
}

fn finding(n: u64, commit: Option<&str>) -> Finding {
    Finding {
        rule: "generic-api-key".into(),
        file: format!("config/dev{n}.env"),
        line: n,
        commit: commit.map(str::to_string),
    }
}

// ---- 公開 snapshot ----

#[test]
fn snapshot_shows_file_count_top_files_and_findings() {
    let ev = with(
        "r",
        publish(
            Some(files(214, 10)),
            None,
            Scan::Done(vec![finding(3, None), finding(41, None)]),
        ),
    );
    let text = describe(item("r", snapshot()), &ev);
    assert!(text.contains("最新の 214 個"), "{text}");
    assert!(text.contains("src/file0.rs"));
    assert!(text.contains("ほか 204 個"), "{text}");
    assert!(
        text.contains(
            "gitleaks で手元の作業ツリー（コミット前のファイルを含みうる）を検査）: 2 件"
        ),
        "{text}"
    );
    assert!(text.contains("config/dev3.env 3 行目（generic-api-key）"));
    assert!(text.contains("秘密が無いことを意味しません"));
    assert!(text.contains("公開は取り消せません"));
}

#[test]
fn snapshot_with_few_files_lists_all_without_remainder() {
    let ev = with("r", publish(Some(files(3, 3)), None, Scan::Done(vec![])));
    let text = describe(item("r", snapshot()), &ev);
    assert!(text.contains("最新の 3 個"));
    assert!(!text.contains("ほか"), "{text}");
}

#[test]
fn zero_findings_is_not_called_verified_or_safe() {
    let ev = with("r", publish(Some(files(1, 1)), None, Scan::Done(vec![])));
    let text = describe(item("r", snapshot()), &ev);
    assert!(text.contains("見つかりませんでした"), "{text}");
    assert!(text.contains("秘密が無いことを意味しません"));
    assert!(!text.contains("検査済み"));
    assert!(!text.contains("安全"));
}

#[test]
fn skipped_scan_says_unscanned_and_never_scanned() {
    let ev = with(
        "r",
        publish(
            Some(files(1, 1)),
            None,
            Scan::Skipped("gitleaks が見つかりません".into()),
        ),
    );
    let text = describe(item("r", snapshot()), &ev);
    assert!(
        text.contains("未検査（gitleaks が見つかりません）"),
        "{text}"
    );
    assert!(!text.contains("検査済み"));
    assert!(text.contains("秘密が無いことを意味しません"));
}

#[test]
fn without_any_facts_everything_is_missing_or_unscanned() {
    for action in [snapshot(), Action::Publish(Publish::Flip)] {
        let text = describe(item("r", action), &Evidence::default());
        assert!(text.contains("未取得"), "{text}");
        assert!(text.contains("未検査"), "{text}");
        assert!(!text.contains("検査済み"));
    }
}

#[test]
fn missing_files_are_reported_with_the_reason() {
    let ev = with(
        "r",
        publish(
            Some(Fetched::Missing("git が見つかりません".into())),
            None,
            Scan::Skipped("x".into()),
        ),
    );
    let text = describe(item("r", snapshot()), &ev);
    assert!(text.contains("未取得（git が見つかりません）"), "{text}");
}

#[test]
fn many_findings_are_truncated_to_the_top() {
    let all: Vec<Finding> = (1..=25).map(|n| finding(n, None)).collect();
    let ev = with("r", publish(Some(files(1, 1)), None, Scan::Done(all)));
    let text = describe(item("r", snapshot()), &ev);
    assert!(text.contains(": 25 件"));
    assert!(text.contains("dev10.env"));
    assert!(!text.contains("dev11.env"), "{text}");
    assert!(text.contains("ほか 15 件"));
}

// ---- 公開 flip ----

fn counts(c: Fetched<u64>, i: Fetched<u64>, p: Fetched<u64>, r: Fetched<u64>) -> HistoryCounts {
    HistoryCounts {
        commits: c,
        issues: i,
        pulls: p,
        runs: r,
    }
}

#[test]
fn flip_shows_counts_and_scans_the_whole_history() {
    let ev = with(
        "r",
        publish(
            None,
            Some(counts(
                Fetched::Got(1200),
                Fetched::Got(38),
                Fetched::Got(12),
                Fetched::Got(940),
            )),
            Scan::Done(vec![finding(7, Some("abcd1234"))]),
        ),
    );
    let text = describe(item("r", Action::Publish(Publish::Flip)), &ev);
    assert!(
        text.contains("コミット 1200 件、Issue 38 件、PR 12 件、Actions の実行 940 回"),
        "{text}"
    );
    assert!(text.contains("gitleaks で履歴全体を検査）: 1 件"));
    assert!(text.contains("コミット abcd1234"));
    assert!(!text.contains("出るファイル"));
}

#[test]
fn flip_counts_can_be_partly_missing() {
    let ev = with(
        "r",
        publish(
            None,
            Some(counts(
                Fetched::Got(5),
                Fetched::Got(0),
                Fetched::Missing("gh が失敗しました".into()),
                Fetched::Missing("gh が見つかりません".into()),
            )),
            Scan::Skipped("x".into()),
        ),
    );
    let text = describe(item("r", Action::Publish(Publish::Flip)), &ev);
    assert!(
        text.contains("コミット 5 件、Issue 0 件、PR 未取得（gh が失敗しました）"),
        "{text}"
    );
    assert!(text.contains("Actions の実行 未取得（gh が見つかりません）"));
}

// ---- 緩める ----

fn relax_facts(authors: Fetched<AuthorCount>) -> Evidence {
    with("r", Facts::Relax(RelaxFacts { authors }))
}

#[test]
fn relax_states_other_contributors_without_asserting_legal_effect() {
    let text = describe(
        item("r", relax()),
        &relax_facts(Fetched::Got(AuthorCount {
            others: 2,
            without_email: 0,
        })),
    );
    assert!(
        text.contains("他の貢献者 2 人の書いた部分は、元のライセンスのままです"),
        "{text}"
    );
    assert!(text.contains("厳密ではありません"));
    assert!(text.contains("法的な効力は未確認"));
}

#[test]
fn relax_with_zero_others_does_not_claim_there_are_none() {
    let text = describe(
        item("r", relax()),
        &relax_facts(Fetched::Got(AuthorCount {
            others: 0,
            without_email: 0,
        })),
    );
    assert!(text.contains("見つかりませんでした"), "{text}");
    assert!(text.contains("厳密ではありません"));
    assert!(!text.contains("0 人"));
}

#[test]
fn relax_reports_commits_without_email() {
    let text = describe(
        item("r", relax()),
        &relax_facts(Fetched::Got(AuthorCount {
            others: 1,
            without_email: 4,
        })),
    );
    assert!(text.contains("メールの無いコミットが 4 件"), "{text}");
}

#[test]
fn relax_with_many_others_and_missing_facts() {
    let text = describe(
        item("r", relax()),
        &relax_facts(Fetched::Got(AuthorCount {
            others: 1500,
            without_email: 0,
        })),
    );
    assert!(text.contains("他の貢献者 1500 人"));
    let text = describe(
        item("r", relax()),
        &relax_facts(Fetched::Missing("git が見つかりません".into())),
    );
    assert!(text.contains("未取得（git が見つかりません）"), "{text}");
    assert!(text.contains("元のライセンスのまま"));
    let text = describe(item("r", relax()), &Evidence::default());
    assert!(text.contains("他の貢献者の数: 未取得"));
}

// ---- 継ぐ・保存・畳む ----

#[test]
fn inherit_shows_rank_deadline_fallback_and_burdens() {
    let mut it = item(
        "r",
        Action::Inherit(Inherit {
            heirs: vec!["heir-a".into(), "heir-b".into()],
            accept_within: TimeDelta::days(30),
            fallback: Fallback::Close,
        }),
    );
    it.burdens = vec![Burden::Billing, Burden::PersonalData];
    let text = describe(it, &Evidence::default());
    assert!(
        text.contains("1位 github:heir-a、2位 github:heir-b"),
        "{text}"
    );
    assert!(text.contains("30日以内"));
    assert!(text.contains("全員が断ったら: 畳む"));
    assert!(text.contains("課金が続いている"));
    assert!(text.contains("利用者の個人情報を預かっている"));
    assert!(text.contains("断ることができます"));
    assert!(text.contains("負担: personal-data, billing") || text.contains("負担: billing"));
}

#[test]
fn inherit_without_burdens_says_none_written_and_preserve_fallback() {
    let text = describe(
        item(
            "r",
            Action::Inherit(Inherit {
                heirs: vec!["heir-a".into()],
                accept_within: TimeDelta::days(7),
                fallback: Fallback::Preserve,
            }),
        ),
        &Evidence::default(),
    );
    assert!(text.contains("書かれていません"), "{text}");
    assert!(text.contains("全員が断ったら: 保存する"));
}

#[test]
fn preserve_says_what_remains_and_what_stops() {
    let mut it = item("r", Action::Preserve);
    it.reversible = true;
    let text = describe(it, &Evidence::default());
    assert!(text.contains("残るもの"), "{text}");
    assert!(text.contains("できません"));
    assert!(text.contains("戻せます"));
}

#[test]
fn close_says_window_and_what_disappears_per_kind() {
    let close = || {
        Action::Close(Close {
            export_window: TimeDelta::days(30),
        })
    };
    let text = describe(item("r", close()), &Evidence::default());
    assert!(text.contains("30日の持ち出しの期間"), "{text}");
    assert!(text.contains("リポジトリ本体"));
    assert!(text.contains("戻せません"));
    for (kind, word) in [
        ("domain", "ドメインの名前"),
        ("server", "サーバー"),
        ("d1-database", "データベース"),
        ("package-name", "パッケージ"),
    ] {
        let mut it = item("r", close());
        it.provider = Some("p".into());
        it.kind = Some(kind.into());
        let text = describe(it, &Evidence::default());
        assert!(text.contains(word), "{kind}: {text}");
    }
}

#[test]
fn legal_notice_is_always_last_and_fixed() {
    let text = plan(vec![]).describe();
    assert!(text.contains("WILL は法律上の遺言の代わりになりません"));
    assert!(text.contains("相続人に相続されます"));
}

#[test]
fn describe_without_evidence_equals_empty_evidence() {
    let p = plan(vec![item("r", snapshot()), item("s", relax())]);
    assert_eq!(p.describe(), p.describe_with(&Evidence::default()));
}
