//! 「いま発動したら何がどうなるか」の計画と、人の言葉の予行。
//! 計画を実行する処理は、この版には存在しない。

use crate::facts::{
    Evidence, Facts, Fetched, Finding, HistoryCounts, PublishFacts, RelaxFacts, Scan,
};
use crate::will::{Action, Burden, Fallback, Publish, StanchStep, Will};

/// 秘密の検査の注意。検査したと言う時も、しなかった時も、必ず添える。
pub const SCAN_CAVEAT: &str =
    "gitleaks の既定の規則までの検査です。見つからないことは、秘密が無いことを意味しません";
/// 一覧に出す行数の上限。
const SHOW: usize = 10;

#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    pub target: String,
    /// 借り物なら事業者の名前。
    pub provider: Option<String>,
    /// 借り物の種類（domain / server / d1-database / package-name）。
    pub kind: Option<String>,
    pub action: Action,
    pub burdens: Vec<Burden>,
    pub reversible: bool,
    pub requests_support: bool,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub items: Vec<Item>,
    /// 止血。書かれた順（課金の停止が先、鍵の無効化が最後）。
    pub stanch: Vec<(StanchStep, String)>,
    /// 表示してよい遺族の送り先。本人が「了解を得た」と宣言し、どれかの対象が頼んでいる時だけ。
    pub support_url: Option<String>,
    /// この版が知らないので無視した拡張。
    pub ignored_extensions: Vec<String>,
}

impl Plan {
    pub fn from_will(will: &Will) -> Self {
        let mut items: Vec<Item> = Vec::new();
        for o in &will.owned {
            items.push(Item {
                id: o.id.clone(),
                target: o.target.clone(),
                provider: None,
                kind: None,
                action: o.action.clone(),
                burdens: o.burdens.clone(),
                reversible: matches!(o.action, Action::Preserve),
                requests_support: o.requests_support,
            });
        }
        for r in &will.rented {
            items.push(Item {
                id: r.id.clone(),
                target: r.target.clone(),
                provider: Some(r.provider.clone()),
                kind: Some(r.kind.clone()),
                action: r.action.clone(),
                burdens: r.burdens.clone(),
                // 借り物は事業者の手続きしだいで、こちらでは戻せると言えない
                reversible: false,
                requests_support: r.requests_support,
            });
        }
        let requested = items.iter().any(|i| i.requests_support);
        let support_url = will
            .family
            .as_ref()
            .filter(|f| f.consented && requested)
            .map(|f| f.support_url.clone());
        Self {
            items,
            stanch: will
                .stanch
                .iter()
                .map(|s| (s.step, s.target.clone()))
                .collect(),
            support_url,
            ignored_extensions: will.ignored_extensions.clone(),
        }
    }

    /// 外から読み取った事実なしの予行。公開・緩めるの事実は「未取得」「未検査」と出す。
    pub fn describe(&self) -> String {
        self.describe_with(&Evidence::default())
    }

    /// 行き先ごとに、読み取った事実を差し込んだ予行。
    pub fn describe_with(&self, evidence: &Evidence) -> String {
        let mut out = String::from(
            "これは予行です。何も消さず、誰にも渡さず、何も公開せず、何も書き換えません。\n\n",
        );
        if self.items.is_empty() && self.stanch.is_empty() {
            out.push_str("機械向けの記述に対象がないため、発動しても何も起こりません。\n");
        } else {
            out.push_str("いま発動したとすると、世界はこうなります。\n");
        }
        for (step, target) in self
            .stanch
            .iter()
            .filter(|s| s.0 == StanchStep::StopBilling)
        {
            out.push_str(&format!(
                "\n最初に止血: {} {target}\n   他の作業より前に行います。\n",
                step_label(*step)
            ));
        }
        for (n, item) in self.items.iter().enumerate() {
            out.push_str(&describe_item(n + 1, item, evidence));
        }
        for (step, target) in self.stanch.iter().filter(|s| s.0 == StanchStep::RevokeKeys) {
            out.push_str(&format!(
                "\n最後に止血: {} {target}\n   すべての行き先の後に行います（先に鍵を失うと、他の作業ができなくなるため）。\n",
                step_label(*step)
            ));
        }
        if let Some(url) = &self.support_url {
            out.push_str(&format!(
                "\nお願い（義務ではありません）: これを使って利益が出たら、できれば作者の家族を助けてください。\n   送り先: {url}\n   （本人の署名つきの WILL に書かれた送り先です）\n"
            ));
        }
        if !self.ignored_extensions.is_empty() {
            out.push_str("\n無視した拡張（この版は知らないため。基本の行き先どおりに扱います）:\n");
            for name in &self.ignored_extensions {
                out.push_str(&format!("  - {name}\n"));
            }
        }
        out.push_str(
            "\n実行されないもの:\n  \
             - 人向けの文は読んでいません。そこに書いてあっても、機械向けの記述にない項目は実行されません。\n\
             \n注意: WILL は法律上の遺言の代わりになりません。あなたの著作権などは相続人に相続されます。\n\
             （試作版には実行する機能がありません。この予行は判定と表示だけです）\n",
        );
        out
    }
}

fn step_label(step: StanchStep) -> &'static str {
    match step {
        StanchStep::StopBilling => "課金の停止（stop-billing）",
        StanchStep::RevokeKeys => "鍵の無効化（revoke-keys）",
    }
}

fn describe_item(n: usize, item: &Item, evidence: &Evidence) -> String {
    let place = match &item.provider {
        Some(provider) => format!("借り物 {}（{}、事業者 {provider}）", item.target, item.id),
        None => format!("リポジトリ {}（{}）", item.target, item.id),
    };
    let mut out = String::new();
    match &item.action {
        Action::Preserve => out.push_str(&format!(
            "\n{n}. {place} — 保存\n   \
             読み取り専用（アーカイブ）にして残します。消さず、誰にも渡さず、公開の範囲も変えません。\n   \
             いま非公開なら非公開のままです。ライセンスも変わりません。\n   \
             残るもの: コード、コミットの履歴、Issue、PR。\n   \
             変わるもの: 新しい push・Issue・PR・コメントは、解除されるまでできません。\n"
        )),
        Action::Inherit(i) => {
            let heirs: Vec<String> = i
                .heirs
                .iter()
                .enumerate()
                .map(|(rank, h)| format!("{}位 github:{h}", rank + 1))
                .collect();
            let names: Vec<String> = i.heirs.iter().map(|h| format!("github:{h}")).collect();
            out.push_str(&format!(
                "\n{n}. {place} — 継ぐ\n   継ぐ人の候補（順位順）: {}。\n   順位: {}\n   \
                 先の順位の人が断るか、{}日以内に答えなければ、次の人に尋ねます。\n   \
                 全員が断ったら: {}。\n",
                names.join(" → "),
                heirs.join("、"),
                i.accept_within.num_days(),
                match i.fallback {
                    Fallback::Close => "畳む（持ち出しの期間を置いてから、消す・解約する）",
                    Fallback::Preserve => "保存する（読み取り専用で残す）",
                },
            ));
            if item.burdens.is_empty() {
                out.push_str(
                    "   継ぐ人に見せる負担: 書かれていません（継ぐ人は事前に確認して断れます）。\n",
                );
            } else {
                let shown: Vec<&str> = item.burdens.iter().map(|b| b.label()).collect();
                out.push_str(&format!(
                    "   継ぐ人には、先に次の負担を見せます: {}。見たうえで、断ることができます。\n",
                    shown.join("、")
                ));
            }
        }
        Action::Publish(Publish::Snapshot { to }) => {
            out.push_str(&format!(
                "\n{n}. {place} — 公開（snapshot）\n   最新の中身だけを {to} へ出します。履歴・Issue・PR は出ません。\n   公開は取り消せません。\n"
            ));
            out.push_str(&publish_facts(evidence.get(&item.id), false));
        }
        Action::Publish(Publish::Flip) => {
            out.push_str(&format!(
                "\n{n}. {place} — 公開（flip）\n   リポジトリ自体を公開に切り替えます。過去のすべてのコミット・Issue・PR・Actions の履歴が誰にでも見えます。\n   公開は取り消せません。\n"
            ));
            out.push_str(&publish_facts(evidence.get(&item.id), true));
        }
        Action::Relax(r) => {
            out.push_str(&format!(
                "\n{n}. {place} — 緩める\n   本人が権利を持つ部分を {} でも使えるようにする、と WILL に書かれています（生前の条件付き許諾。法的な効力は未確認です）。他の貢献者の部分は、元のライセンスのままのはずです。\n",
                r.license
            ));
            out.push_str(&relax_facts(evidence.get(&item.id)));
            if r.fork_welcome_notice {
                out.push_str("   「もういないので遠慮せずフォークして」という告知を出します。\n");
            }
            if let Some(date) = r.not_later_than {
                out.push_str(&format!(
                    "   遅くとも {date} には、見張りが止まっていても許諾が効く、と書かれています。\n"
                ));
            }
            out.push_str("   いったん許諾すると取り消せない性質のものです。実際に効くかどうかは、法的には未確認です。\n");
        }
        Action::Close(c) => {
            out.push_str(&format!(
                "\n{n}. {place} — 畳む\n   利用者へ告知し、{}日の持ち出しの期間を置いてから消す・解約します。\n   消えるもの: {}\n   戻せません。また、利用者の手元や他所にある写しには届きません。\n",
                c.export_window.num_days(),
                what_disappears(item),
            ));
        }
    }
    if item.provider.is_some() {
        out.push_str("   事業者の手続きしだいです。そのままは相続できません。\n");
    }
    if !item.burdens.is_empty() {
        let names: Vec<&str> = item.burdens.iter().map(|b| b.name()).collect();
        out.push_str(&format!("   負担: {}\n", names.join(", ")));
    }
    if item.reversible {
        out.push_str("   戻せます: アーカイブは、権限のある人が解除できます。\n");
    }
    out
}

fn what_disappears(item: &Item) -> &'static str {
    match item.kind.as_deref() {
        None => "リポジトリ本体（コード、コミットの履歴、Issue、PR）",
        Some("domain") => "ドメインの名前（更新しないので、いずれ失効し、他の人が取れるようになります）",
        Some("server") => "サーバーとその中のデータ（解約・停止します）",
        Some("d1-database") => "データベースとその中のデータすべて",
        Some("package-name") => "公開したパッケージ（取り下げます。名前は事業者の規則しだいで、他の人が取れる場合があります）",
        Some(_) => "借り物とその中身",
    }
}

fn missing(reason: &str) -> String {
    format!("未取得（{reason}）")
}

fn count(value: &Fetched<u64>, unit: &str) -> String {
    match value {
        Fetched::Got(n) => format!("{n} {unit}"),
        Fetched::Missing(reason) => missing(reason),
    }
}

fn publish_facts(facts: Option<&Facts>, flip: bool) -> String {
    let facts: Option<&PublishFacts> = match facts {
        Some(Facts::Publish(f)) => Some(f),
        _ => None,
    };
    let mut out = String::new();
    if flip {
        match facts.and_then(|f| f.counts.as_ref()) {
            Some(HistoryCounts {
                commits,
                issues,
                pulls,
                runs,
            }) => out.push_str(&format!(
                "   見えるもの: コミット {}、Issue {}、PR {}、Actions の実行 {}。\n",
                count(commits, "件"),
                count(issues, "件"),
                count(pulls, "件"),
                count(runs, "回"),
            )),
            None => out.push_str(&format!(
                "   見えるもの: コミット・Issue・PR・Actions の実行の数は{}。\n",
                missing("調べていません")
            )),
        }
    } else {
        match facts.and_then(|f| f.files.as_ref()) {
            Some(Fetched::Got(files)) => {
                out.push_str(&format!("   出るファイル: 最新の {} 個。\n", files.total));
                for name in files.top.iter().take(SHOW) {
                    out.push_str(&format!("     {name}\n"));
                }
                if files.total > files.top.len().min(SHOW) {
                    out.push_str(&format!(
                        "     ほか {} 個\n",
                        files.total - files.top.len().min(SHOW)
                    ));
                }
            }
            Some(Fetched::Missing(reason)) => {
                out.push_str(&format!("   出るファイル: {}。\n", missing(reason)))
            }
            None => out.push_str(&format!(
                "   出るファイル: {}。\n",
                missing("調べていません")
            )),
        }
    }
    let scope = if flip {
        "履歴全体"
    } else {
        "手元の作業ツリー（コミット前のファイルを含みうる）"
    };
    match facts.map(|f| &f.scan) {
        Some(Scan::Done(findings)) => {
            if findings.is_empty() {
                out.push_str(&format!(
                    "   秘密らしきもの（gitleaks で{scope}を検査）: 見つかりませんでした。\n"
                ));
            } else {
                out.push_str(&format!(
                    "   秘密らしきもの（gitleaks で{scope}を検査）: {} 件\n",
                    findings.len()
                ));
                for f in findings.iter().take(SHOW) {
                    out.push_str(&format!("     {}\n", finding_line(f)));
                }
                if findings.len() > SHOW {
                    out.push_str(&format!("     ほか {} 件\n", findings.len() - SHOW));
                }
            }
        }
        Some(Scan::Skipped(reason)) => out.push_str(&format!(
            "   秘密らしきもの: 未検査（{reason}）。公開してよいかは、別に確かめてください。\n"
        )),
        None => out.push_str(
            "   秘密らしきもの: 未検査（調べていません）。公開してよいかは、別に確かめてください。\n",
        ),
    }
    out.push_str(&format!("   注意: {SCAN_CAVEAT}。\n"));
    if !flip {
        out.push_str(
            "   注意: 検査の対象は手元の作業ツリーで、公開される HEAD のコミットとは違います。作業ツリーで消した秘密が HEAD に残っていても見つかりません。公開前に、HEAD のコミットを別途検査してください。\n",
        );
    }
    out
}

fn finding_line(f: &Finding) -> String {
    let at = match &f.commit {
        Some(commit) => format!("{} 行目（コミット {commit}）", f.line),
        None => format!("{} 行目", f.line),
    };
    format!("{} {at}（{}）", f.file, f.rule)
}

fn relax_facts(facts: Option<&Facts>) -> String {
    let facts: Option<&RelaxFacts> = match facts {
        Some(Facts::Relax(f)) => Some(f),
        _ => None,
    };
    match facts.map(|f| &f.authors) {
        Some(Fetched::Got(a)) if a.others == 0 => {
            let mut out = String::from(
                "   他の貢献者: 履歴からは見つかりませんでした（コミットのメールでの近似で、厳密ではありません。committer や共著者の記載の無い人は数えていません）。\n",
            );
            out.push_str(&without_email(a.without_email));
            out
        }
        Some(Fetched::Got(a)) => {
            let mut out = format!(
                "   他の貢献者 {} 人の書いた部分は、元のライセンスのままです。\n   （コミットの作者のメールと共著者の記載で数えた近似で、厳密ではありません。本人が複数のメールを使っていれば多く数え、コミットした人（committer）・メールの無い記載・履歴の書き換えで消えた作者は数えていません）\n",
                a.others
            );
            out.push_str(&without_email(a.without_email));
            out
        }
        Some(Fetched::Missing(reason)) => format!(
            "   他の貢献者の数: {}。他の貢献者がいれば、その人の書いた部分は元のライセンスのままです。\n",
            missing(reason)
        ),
        None => format!(
            "   他の貢献者の数: {}。他の貢献者がいれば、その人の書いた部分は元のライセンスのままです。\n",
            missing("調べていません")
        ),
    }
}

fn without_email(n: usize) -> String {
    if n == 0 {
        String::new()
    } else {
        format!("   メールの無いコミットが {n} 件あり、作者を数えていません。\n")
    }
}
