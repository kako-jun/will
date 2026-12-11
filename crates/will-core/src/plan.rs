//! 「いま発動したら何がどうなるか」の計画と、人の言葉の予行。
//! 計画を実行する処理は、この版には存在しない。

use chrono::TimeDelta;

use crate::will::{Action, Burden, Fallback, Publish, StanchStep, Will};

#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    pub target: String,
    /// 借り物なら事業者の名前。
    pub provider: Option<String>,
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

    pub fn describe(&self) -> String {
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
            out.push_str(&describe_item(n + 1, item));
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

fn days(d: TimeDelta) -> i64 {
    d.num_days()
}

fn describe_item(n: usize, item: &Item) -> String {
    let place = match &item.provider {
        Some(provider) => format!("借り物 {}（{}、事業者 {provider}）", item.target, item.id),
        None => format!("リポジトリ {}（{}）", item.target, item.id),
    };
    let mut out = String::new();
    match &item.action {
        Action::Preserve => out.push_str(&format!(
            "\n{n}. {place} — 保存\n   \
             読み取り専用（アーカイブ）にして残します。消さず、誰にも渡さず、公開の範囲も変えません。\n   \
             いま非公開なら非公開のままです。ライセンスも変わりません。\n"
        )),
        Action::Inherit(i) => {
            let heirs: Vec<String> = i.heirs.iter().map(|h| format!("github:{h}")).collect();
            out.push_str(&format!(
                "\n{n}. {place} — 継ぐ\n   継ぐ人の候補（順位順）: {}。{}日以内に受けるか決めます。\n   全員が断ったら: {}。\n",
                heirs.join(" → "),
                days(i.accept_within),
                match i.fallback {
                    Fallback::Close => "畳む",
                    Fallback::Preserve => "保存する",
                },
            ));
        }
        Action::Publish(Publish::Snapshot { to }) => out.push_str(&format!(
            "\n{n}. {place} — 公開（snapshot）\n   最新の中身だけを {to} へ出します。履歴・Issue・PR は出ません。\n   公開は取り消せません。\n"
        )),
        Action::Publish(Publish::Flip) => out.push_str(&format!(
            "\n{n}. {place} — 公開（flip）\n   リポジトリ自体を公開に切り替えます。過去のすべてのコミット・Issue・PR・Actions の履歴が誰にでも見えます。\n   公開は取り消せません。\n"
        )),
        Action::Relax(r) => {
            out.push_str(&format!(
                "\n{n}. {place} — 緩める\n   本人が権利を持つ部分を {} でも使えるようにする、と WILL に書かれています（生前の条件付き許諾。法的な効力は未確認です）。他の貢献者の部分は、元のライセンスのままのはずです。\n",
                r.license
            ));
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
        Action::Close(c) => out.push_str(&format!(
            "\n{n}. {place} — 畳む\n   利用者へ告知し、{}日の持ち出しの期間を置いてから消す・解約します。\n   戻せません。\n",
            days(c.export_window)
        )),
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
