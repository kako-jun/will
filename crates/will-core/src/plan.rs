//! 「いま発動したら何がどうなるか」の計画と、人の言葉の予行。
//! 計画を実行する処理は、この版には存在しない。

use crate::will::{Action, Will};

#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    pub target: String,
    pub action: Action,
    pub reversible: bool,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub items: Vec<Item>,
}

impl Plan {
    pub fn from_will(will: &Will) -> Self {
        let items = will
            .owned
            .iter()
            .map(|o| Item {
                id: o.id.clone(),
                target: o.target.clone(),
                action: o.action,
                reversible: match o.action {
                    Action::Preserve => true,
                },
            })
            .collect();
        Self { items }
    }

    pub fn describe(&self) -> String {
        let mut out = String::from(
            "これは予行です。何も消さず、誰にも渡さず、何も公開せず、何も書き換えません。\n\n",
        );
        if self.items.is_empty() {
            out.push_str("機械向けの記述に対象がないため、発動しても何も起こりません。\n");
        } else {
            out.push_str("いま発動したとすると、世界はこうなります。\n");
        }
        for (n, item) in self.items.iter().enumerate() {
            match item.action {
                Action::Preserve => out.push_str(&format!(
                    "\n{}. リポジトリ {}（{}）— 保存\n   \
                     読み取り専用（アーカイブ）にして残します。消さず、誰にも渡さず、公開の範囲も変えません。\n   \
                     いま非公開なら非公開のままです。ライセンスも変わりません。\n",
                    n + 1,
                    item.target,
                    item.id,
                )),
            }
            if item.reversible {
                out.push_str("   戻せます: アーカイブは、権限のある人が解除できます。\n");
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
