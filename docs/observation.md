# 60日の実機観察の手順（設計メモ 2.2）

目的: 本人が何もしなくなった後も、見張り（GitHub Actions のスケジュール）が止まらないかを、実際のリポジトリで確かめる。設計メモ 2.2 の「未確認」を、記録で「確認済み」または「だめ」に変える。

**この手順は、まだ実行していません。** 使い捨てのリポジトリを作る操作には、リポジトリを作る権限（`gh` の既定のログインでは足りないことがある）が要るため、実行は依頼者が行うか、権限つきのトークンを渡して行います（トークンはそのコマンドの環境変数にだけ渡し、ファイル・Issue・commit に書かない）。

## 確かめること

1. 公開リポで、本人の活動が無くなって60日で、スケジュールが `disabled_inactivity` になるか
2. 見張り自身が Issue を作る（警告）ことが「活動」に数えられ、停止を防ぐか（リポ B）
3. 見張りが毎回 `enable` を呼ぶ（自己再有効化）と、止まらないか（リポ C。設計メモ 12章の1の「まず試す」方式）
4. 非公開リポでも止まるか（リポ D）
5. （できれば）GitLab の pipeline schedule が、作成者をプロジェクトから外すと無効になり、Take ownership で戻るか（リポ E）
6. keepalive（自己再有効化）が規約上許されるか: 実験の前に、その時点の GitHub の規約（Actions の利用条件）を読み直して記録する。判断がつかなければ GitHub Support に問い合わせる

## 用意するもの（使い捨て）

| 名前（例） | 公開範囲 | 置くもの | 見張りがすること |
|---|---|---|---|
| `will-observe-a` | 公開 | `WILL`、`.github/workflows/will.yml` | 何もしない（脈が無いので「不明」）。**対照** |
| `will-observe-b` | 公開 | 同上。WILL の `warn_after = "1d"`、古い脈を1つ置く | 警告の Issue を1つ開く（Actions が Issue を作る） |
| `will-observe-c` | 公開 | A と同じ + ワークフローに `enable` を呼ぶ手順 | 毎回 `PUT .../workflows/will.yml/enable` を呼ぶ |
| `will-observe-d` | 非公開 | A と同じ | 何もしない。非公開でも止まるかを見る |
| `will-observe-e`（任意） | GitLab の無料プロジェクト | 同じ周期の pipeline schedule | 作成者を外す実験用 |

- リポジトリ名・WILL の本文・Issue に、私的な名前・社内の名前を書かない（公開リポは編集履歴も残る）。WILL は `will init` のひな形のままでよい
- 始めた日（commit した日）を記録しておく。**その日が「最後の活動」**。以後、リポに push・Issue・コメントをしない（記録は別の場所に置く）
- C の `enable` の手順は、ワークフローに次を足す（権限 `actions: write` が要る。`permissions:` に足すこと。**これは実験用で、配布するワークフローには入れない**）:

```yaml
      - run: gh api --method PUT "repos/$GITHUB_REPOSITORY/actions/workflows/will.yml/enable"
        env:
          GH_TOKEN: ${{ github.token }}
```

## 手順

1. 各リポで `will init`・`will sign`・push（A・C・D は脈を送らない。B は短い期間で警告が出る状態にする）。ワークフローの `uses: kako-jun/will@` の後ろを、実験する版の40桁のコミット SHA にする
2. 最初の実行（`workflow_dispatch` で手動でよい）が成功し、毎時のスケジュールが動き始めたことを確かめる
3. **毎日**、同じ時刻に次を記録する（下の記録の様式）。60日の前後は特に漏らさない: 55日目〜65日目
4. 無効になったら、その日時・`state`・最後の実行を記録し、**その時点で実験を分岐する**:
   - 無効になった → 「再有効化 API（`enable`）で戻るか」を試す（本人の手で1回。戻ったらその時刻を記録）
   - 80日目まで無効にならない → 打ち切り。「60日では止まらなかった」と記録する
5. 結果を Issue にまとめ、設計メモ 2.2 の表の「未確認」を更新する。使い捨てリポは、記録を保存してから削除する（削除には管理の権限が要る。依頼者が行う）

## 毎日の記録の取り方

```console
$ OWNER=<持ち主>; for r in will-observe-a will-observe-b will-observe-c will-observe-d; do
    echo "== $r"
    gh api "repos/$OWNER/$r/actions/workflows" --jq '.workflows[] | select(.path|endswith("will.yml")) | "state=\(.state) updated_at=\(.updated_at)"'
    gh api "repos/$OWNER/$r/actions/runs?per_page=3" --jq '.workflow_runs[] | "run \(.created_at) event=\(.event) conclusion=\(.conclusion)"'
  done
```

- `state` は `active` / `disabled_inactivity` / `disabled_manually` など。**`disabled_inactivity` が出た最初の日**が、この観察の答え
- 見張りの記録（`will status` の「見張り: 最後の実行 N 分前」）も、手元で `will status --repo <持ち主>/<リポ>` を実行して控える
- 取れなかった（API の失敗）日は、空欄でなく「取得失敗」と書く

### 記録する項目（1日1行）

| 日付 | 経過日数 | リポ | `state` | 最後の実行（UTC） | 直近24時間の実行数 | 警告の Issue（開/閉） | 気づいたこと |
|---|---|---|---|---|---|---|---|

加えて、観察の開始時に1回だけ、次を記録する: 始めた日、各リポの公開範囲、`uses: kako-jun/will@` の SHA、GitHub の無料／有料の別（Actions の利用枠）、keepalive に関して読んだ規約の版（URL と読んだ日）。

## 結果の置き場

- **GitHub の Issue**: `kako-jun/will` に「観察: 60日でスケジュールは止まるか」の Issue を1つ立て（Issue #2 から参照する）、本文に上の様式の表を置き、日々の記録はコメントか、表の更新で追記する。結果が出たら、設計メモ 2.2 の表と「未確認の事項」の表を、Issue へのリンクつきで更新する
- 私的な名前・社内の名前・個人の連絡先を書かない（公開の Issue は編集履歴を消せない）

## 結果に応じた次の手

| 結果 | 次の手 |
|---|---|
| A が止まる・B が止まる・C が止まらない | 自己再有効化（C 方式）を、見張りのワークフローの既定にする。規約上の扱いは別に確認 |
| A・B・C すべて止まらない | 60日の停止は、この条件では起きない。注意書きを緩める（再度の観察で確認） |
| C も止まる | 第2の見張り（設計メモ 2.3）が要る。設計メモ 12章の1の (c) |
| D（非公開）だけ止まらない | 非公開リポの停止の記述が無いことの実機での裏付け。README の注意を更新 |
