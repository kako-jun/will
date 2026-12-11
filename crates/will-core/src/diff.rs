//! 2つの WILL の、機械向けの記述の差分を、人が読める文にする。
//!
//! 見せるのは、行き先・継ぐ人・期間・止血・遺族の送り先・署名者の指紋・拡張の名前だけ。
//! 鍵そのもの・拡張の本文・遺族の送り先（了解の宣言が無いもの）は出さない。
//! 値は長さを切り、秘密らしい文字列の検査（`secrets`）に掛かるものは伏せる。
//! 公開の Issue に貼る文なので、WILL に何が書かれていても、秘密や個人情報を運ばない側に倒す。

use std::collections::BTreeMap;

use chrono::TimeDelta;

use crate::secrets;
use crate::sig;
use crate::will::{Action, Burden, Fallback, Publish, Stanch, StanchStep, Will};

/// 1つの値の表示の長さの上限（文字数）。
const MAX_VALUE_CHARS: usize = 80;
/// 差分の行数の上限。超えた分は件数だけ出す。
pub const MAX_LINES: usize = 60;
/// 伏せた値の代わりに出す文。
pub const HIDDEN: &str = "（秘密らしい文字列があるため表示しません）";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Diff {
    /// 機械向けの記述の変更。空なら、行き先・継ぐ人・期間・止血などに実質の変更が無い。
    pub changes: Vec<String>,
    /// `changes` の行数の上限で省いた件数。
    pub omitted: usize,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// 表示用の行（上限を超えた分は件数にする）。
    pub fn lines(&self) -> Vec<String> {
        let mut lines = self.changes.clone();
        if self.omitted > 0 {
            lines.push(format!("ほか {} 件の変更（省略）", self.omitted));
        }
        lines
    }
}

/// 期間の表示。日で割り切れなければ分。
pub fn period(d: TimeDelta) -> String {
    if d.num_seconds() % 86_400 == 0 {
        format!("{}日", d.num_days())
    } else {
        format!("{}分", d.num_minutes())
    }
}

/// 値を、長さを切り、秘密らしければ伏せて、表示してよい形にする。
pub fn safe(value: &str) -> String {
    let cut: String = value.chars().take(MAX_VALUE_CHARS).collect();
    let cut = if value.chars().count() > MAX_VALUE_CHARS {
        format!("{cut}…")
    } else {
        cut
    };
    let clean: String = cut
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if secrets::scan_value(&clean).is_empty() && secrets::scan_value(value).is_empty() {
        clean
    } else {
        HIDDEN.to_string()
    }
}

type Fields = Vec<(&'static str, String)>;

struct Entry {
    place: &'static str,
    fields: Fields,
}

fn burdens(list: &[Burden]) -> String {
    if list.is_empty() {
        "なし".into()
    } else {
        list.iter().map(|b| b.name()).collect::<Vec<_>>().join(", ")
    }
}

fn action_fields(action: &Action, fields: &mut Fields) {
    fields.push(("行き先", action.name().to_string()));
    match action {
        Action::Preserve => {}
        Action::Inherit(i) => {
            let heirs = i
                .heirs
                .iter()
                .map(|h| format!("github:{h}"))
                .collect::<Vec<_>>()
                .join(" → ");
            fields.push(("継ぐ人（順位順）", heirs));
            fields.push(("受け入れの期限", period(i.accept_within)));
            fields.push((
                "全員が断った時",
                match i.fallback {
                    Fallback::Close => "畳む".to_string(),
                    Fallback::Preserve => "保存".to_string(),
                },
            ));
        }
        Action::Publish(p) => match p {
            Publish::Snapshot { to } => {
                fields.push(("公開の方式", "snapshot（最新の中身だけ）".into()));
                fields.push(("公開先", to.clone()));
            }
            Publish::Flip => fields.push(("公開の方式", "flip（履歴ごと公開）".into())),
        },
        Action::Relax(r) => {
            fields.push(("許諾するライセンス", r.license.clone()));
            fields.push((
                "フォーク歓迎の告知",
                if r.fork_welcome_notice {
                    "あり"
                } else {
                    "なし"
                }
                .into(),
            ));
            fields.push((
                "許諾の期限",
                r.not_later_than
                    .map_or_else(|| "なし".to_string(), |d| d.to_string()),
            ));
        }
        Action::Close(c) => fields.push(("持ち出しの期間", period(c.export_window))),
    }
}

fn entries(will: &Will) -> BTreeMap<String, Entry> {
    let mut map = BTreeMap::new();
    for o in &will.owned {
        let mut fields: Fields = vec![("対象", o.target.clone())];
        action_fields(&o.action, &mut fields);
        fields.push(("負担", burdens(&o.burdens)));
        fields.push((
            "遺族へのお願い",
            if o.requests_support {
                "あり"
            } else {
                "なし"
            }
            .into(),
        ));
        map.insert(
            o.id.clone(),
            Entry {
                place: "持ち物",
                fields,
            },
        );
    }
    for r in &will.rented {
        let mut fields: Fields = vec![
            ("種類", r.kind.clone()),
            ("事業者", r.provider.clone()),
            ("対象", r.target.clone()),
        ];
        action_fields(&r.action, &mut fields);
        fields.push(("負担", burdens(&r.burdens)));
        fields.push((
            "遺族へのお願い",
            if r.requests_support {
                "あり"
            } else {
                "なし"
            }
            .into(),
        ));
        map.insert(
            r.id.clone(),
            Entry {
                place: "借り物",
                fields,
            },
        );
    }
    map
}

fn stanch_line(s: &Stanch) -> String {
    let when = match s.step {
        StanchStep::StopBilling => "最初",
        StanchStep::RevokeKeys => "最後",
    };
    format!("{}（{when}） {}", s.step.name(), s.target)
}

fn family_text(will: &Will) -> String {
    match &will.family {
        None => "なし".into(),
        Some(f) if f.consented => format!("送り先 {}", f.support_url),
        // 了解の宣言が無い送り先は、実行でも表示しないので、差分にも出さない
        Some(_) => "あり（了解の宣言が無いため、送り先は表示しません）".into(),
    }
}

fn describe(entry: &Entry) -> String {
    entry
        .fields
        .iter()
        .map(|(k, v)| format!("{k}={}", safe(v)))
        .collect::<Vec<_>>()
        .join("、")
}

/// `old` から `new` への、機械向けの記述の変更。`seq` と人向けの文の違いは含めない
/// （呼び出す側が、必要なら別に示す）。
pub fn diff(old: &Will, new: &Will) -> Diff {
    let mut lines: Vec<String> = Vec::new();

    if !sig::same_key(&old.author, &new.author) {
        lines.push(format!(
            "署名者（author）の鍵が変わります: {} → {}",
            sig::fingerprint(&old.author).unwrap_or_else(|| "不明".into()),
            sig::fingerprint(&new.author).unwrap_or_else(|| "不明".into()),
        ));
    }
    for (label, a, b) in [
        (
            "警告までの期間（warn_after）",
            old.warn_after,
            new.warn_after,
        ),
        ("警告から発動までの猶予（grace）", old.grace, new.grace),
        (
            "WILL の書き換えの待ち（change_cooldown）",
            old.change_cooldown,
            new.change_cooldown,
        ),
    ] {
        if a != b {
            lines.push(format!("{label}: {} → {}", period(a), period(b)));
        }
    }

    let (a, b) = (entries(old), entries(new));
    for (id, entry) in &a {
        if !b.contains_key(id) {
            lines.push(format!(
                "{} {} を削除: {}",
                entry.place,
                safe(id),
                describe(entry)
            ));
        }
    }
    for (id, entry) in &b {
        match a.get(id) {
            None => lines.push(format!(
                "{} {} を追加: {}",
                entry.place,
                safe(id),
                describe(entry)
            )),
            Some(before) => {
                let mut keys: Vec<&'static str> = Vec::new();
                for (k, _) in before.fields.iter().chain(entry.fields.iter()) {
                    if !keys.contains(k) {
                        keys.push(k);
                    }
                }
                let get = |fields: &Fields, key: &str| {
                    fields
                        .iter()
                        .find(|(k, _)| *k == key)
                        .map(|(_, v)| v.clone())
                };
                for key in keys {
                    let (x, y) = (get(&before.fields, key), get(&entry.fields, key));
                    if x != y {
                        lines.push(format!(
                            "{} {} の{key}: {} → {}",
                            entry.place,
                            safe(id),
                            x.map_or_else(|| "なし".to_string(), |v| safe(&v)),
                            y.map_or_else(|| "なし".to_string(), |v| safe(&v)),
                        ));
                    }
                }
            }
        }
    }

    let (sa, sb): (Vec<String>, Vec<String>) = (
        old.stanch.iter().map(stanch_line).collect(),
        new.stanch.iter().map(stanch_line).collect(),
    );
    if sa != sb {
        let show = |v: &[String]| {
            if v.is_empty() {
                "なし".to_string()
            } else {
                v.iter().map(|s| safe(s)).collect::<Vec<_>>().join(" → ")
            }
        };
        lines.push(format!(
            "止血（書いた順が実行の順）: {} → {}",
            show(&sa),
            show(&sb)
        ));
    }

    let (fa, fb) = (family_text(old), family_text(new));
    if fa != fb {
        lines.push(format!("遺族の送り先: {} → {}", safe(&fa), safe(&fb)));
    }

    // 拡張は名前だけ。本文は読まれず、個人情報の置き場にされうるので、中身は出さない
    let names = |w: &Will| -> Vec<String> { w.ignored_extensions.clone() };
    let (ea, eb) = (names(old), names(new));
    for n in eb.iter().filter(|n| !ea.contains(n)) {
        lines.push(format!("拡張 {} を追加（中身は表示しません）", safe(n)));
    }
    for n in ea.iter().filter(|n| !eb.contains(n)) {
        lines.push(format!("拡張 {} を削除", safe(n)));
    }
    for n in eb.iter().filter(|n| ea.contains(n)) {
        let find = |w: &Will| {
            w.ignored_extension_values
                .iter()
                .find(|(name, _)| name == n)
                .map(|(_, v)| v.clone())
        };
        if find(old) != find(new) {
            lines.push(format!(
                "拡張 {} の中身が変わりました（中身は表示しません）",
                safe(n)
            ));
        }
    }

    let omitted = lines.len().saturating_sub(MAX_LINES);
    lines.truncate(MAX_LINES);
    Diff {
        changes: lines,
        omitted,
    }
}
