# 調査: 消される・失われる前に動ける機会（トリガー一覧）

Issue #7 の調査結果です。調べた日は 2026-12-11。各行の出典は公式の文書を優先しました。**書いてあったことだけを書き、確認できなかったことは「未確認」と書いています。** 仕様の決定ではなく、仕様を決めるための材料です。

調べた問い:
- 消される・失われる前に動ける機会は何か
- どのインフラが、何日前に、機械が受け取れる形で知らせるか
- 予告がないとき、事前に写しを預ける以外の手はあるか

## 読み方

「機械で受け取れる形」は次の意味で使います。

- **機械可読**: API・Webhook・イベント配信・機械が読める項目で取れる
- **メールのみ**: 人に宛てたメール。決まった差出人・題名なら、メールを読む仕組みで拾える可能性はあるが、公式に機械向けとは言っていない
- **なし/未確認**: 公式文書で予告の仕組みを確認できなかった

この文書で使う言葉:

- **RDAP**: ドメインなどの登録情報を、機械で引くためのプロトコル（従来の whois の後継。RFC 9083 など）。
- **脈**: will で、本人が生きていることを示す署名つきの合図（コメント）。[design.md の全体図](design.md#1-全体図)と 4 章を参照。
- **執行（execute）**: 猶予が尽きたあと、WILL に書かれた行き先（渡す・公開する・消す）を実行すること。試作では `--dry-run` で予行だけを行う。
- **ポリフィル**: プラットフォームが同じ機能を持てば不要になる、will 側の自前の部分。[design.md 2.5](design.md#25-ポリフィルの表プラットフォームが持てば消せる自前の部分) の表。
- **借り物（`rented`）**: 事業者との契約で成り立つ持ち物（ドメイン・サブスクなど）。そのままは相続できず、事業者の手続きに従う。[design.md 3 章](design.md#3-will-ファイルの書式)の書式例を参照。
- **`accept_within`**: 渡す相手が受け取りを承諾する期限（日数）。断られたら次の相手へ進む。書式は design.md 3 章を参照。

## 1. 表（トリガー種別ごと）

### 1.1 削除操作（本人または共同作業者が消す）

| 対象 | 予告 | 機械で受け取れるか | 消えた後に戻せる期間 | 出典 |
|---|---|---|---|---|
| GitHub リポジトリ | 削除の操作自体が最後の機会。削除前の予告は確認できなかった | Webhook の `repository` イベントに `deleted` があるが、**「GitHub Apps とリポジトリ Webhook はこのイベントを受け取らない」と書かれている**（組織・App 側のイベントなら別。未確認） | **90 日**（フォークのネットワークが空でないと対象外。サポート経由の復元は有料プランが必要） | [Webhook イベント](https://docs.github.com/en/webhooks/webhook-events-and-payloads)、[復元](https://docs.github.com/en/repositories/creating-and-managing-repositories/restoring-a-deleted-repository) |
| GitHub リポジトリの可視性・移管・アーカイブ | 操作の直後に通知 | `repository` イベントに `archived` / `privatized` / `publicized` / `renamed` / `transferred` がある | 本人の操作で戻せる（詳細は未確認） | [Webhook イベント](https://docs.github.com/en/webhooks/webhook-events-and-payloads) |
| GitHub アカウント削除（本人） | 確認画面のみ | なし/未確認 | 「GitHub は削除後の内容を復元できない」と書かれている。**規約には、解約・停止から 90 日以内に内容を削除する、写しの請求も 90 日以内、とある**（アカウント削除そのものの猶予かは未確認） | [アカウント削除](https://docs.github.com/en/account-and-profile/setting-up-and-managing-your-personal-account-on-github/managing-your-personal-account/deleting-your-personal-account)、[利用規約 M.2](https://docs.github.com/en/site-policy/github-terms/github-terms-of-service) |
| Google Cloud プロジェクト | 削除（シャットダウン）の操作が最後の機会 | 所有者へのメール通知の有無は文書に記載なし（未確認） | **30 日**で完全削除 | [プロジェクトの管理](https://docs.cloud.google.com/resource-manager/docs/creating-managing-projects) |
| AWS アカウント | 閉鎖の操作が最後の機会。確認メールが届く | 閉鎖は**コンソールからのみ**で API/CLI 非対応（単独アカウント）。メールのみ | **90 日**（その間は再開できる。過ぎると中身を削除。アカウント ID は再利用されない） | [アカウント閉鎖](https://docs.aws.amazon.com/awsaccountbilling/latest/aboutv2/close-account.html) |

### 1.2 アカウント停止（事業者の判断）

| 対象 | 予告 | 機械で受け取れるか | 出典 |
|---|---|---|---|
| GitHub（規約違反など） | **予告は保証されない**。「with or without notice, effective immediately」。API 規約違反の場合のみ「メールで警告するよう合理的に試みる」 | 停止を知らせる Webhook・API は確認できなかった（`installation` の `suspend` は GitHub App の権限を止める話で、アカウント停止ではない） | [利用規約 M.3・H](https://docs.github.com/en/site-policy/github-terms/github-terms-of-service) |
| そのほかの SNS・クラウド全般 | 一般に事業者の裁量。利用者の体験談は多いが、**公式に予告を約束している資料は今回見つけていない** | 未確認 | （GitHub の停止体験談は公式でないため出典にしない） |

### 1.3 支払い失敗

| 対象 | 予告・猶予 | 機械で受け取れるか | 出典 |
|---|---|---|---|
| Cloudflare | 更新支払いの失敗で **5 日の猶予**。自動で 5 日間に 5 回再試行。解決しないと自動で **Free プランに格下げ**（サイトは止まらないが有料機能を失う）。リソースの削除の有無は書かれていない | メール（題名 "We could not process your renewal payment"）。通知カタログに支払い失敗は**ない**。課金の通知は使用量が基準を超えたとき（"Usage Based Billing"）のみで、従量課金アカウントだけ | [支払い失敗の対処](https://developers.cloudflare.com/billing/troubleshoot/troubleshoot-failed-payments/)、[通知の一覧](https://developers.cloudflare.com/notifications/notification-available/index.md) |
| Google Cloud | 予算の通知は 1 日に複数回、Pub/Sub に流れる。ただし**支払い失敗や停止を知らせるとは書かれていない**（費用としきい値の状況通知） | 機械可読（Pub/Sub。少なくとも 1 回配信で重複・順不同あり。配信に失敗しても通知されない） | [予算の通知](https://docs.cloud.google.com/billing/docs/how-to/budgets-programmatic-notifications) |
| GitHub | 請求書払いの利用者だけ、遅延で利息と注文書の解約がありうる。カード払いの失敗の扱いは規約に記載なし | 未確認 | [利用規約 L](https://docs.github.com/en/site-policy/github-terms/github-terms-of-service) |
| Apple Developer Program（年会費） | 失効の 30 日前から手動で更新できる。**失効すると新規・更新ができず、App Store で配信が止まる**（すでに入れた利用者は動く）。失効後に更新すれば無料アプリは 24 時間以内に戻る | 公式ページに、リマインダーのメールの記載なし（未確認） | [更新](https://developer.apple.com/help/account/membership/renewal/) |

### 1.4 ドメイン期限

| 対象 | 予告 | 機械で受け取れるか | 出典 |
|---|---|---|---|
| ICANN のルール（gTLD 全般） | 期限の**約 1 か月前と約 1 週前**に 2 回以上、登録者へ通知（注記で 26〜35 日前と 4〜10 日前を許容）。期限後 **5 日以内に更新も削除もされなければ**追加の通知。期限から削除までの間、DNS を**止めなければならない**（原文 must be interrupted。期限から 8 日以内に削除する場合は期限から削除まで、8 日より後に削除する場合は削除前の最後の連続 8 日間。レジストリが許す範囲で）。削除後は **30 日の償還期間**（そこでは復活だけできる） | 通知はメール（書式の指定なし）。**期限そのものは RDAP で機械可読**: ドメインの `events` に `expiration`（「予定の日時に登録簿から消される」）がある | [ERRP（2024-02-21 版）](https://www.icann.org/en/contracted-parties/consensus-policies/expired-registration-recovery-policy/expired-registration-recovery-policy-21-02-2024-en)、[RFC 9083 §10.2.3](https://www.rfc-editor.org/rfc/rfc9083.html) |
| Cloudflare Registrar | 自動更新の既定は有効。**期限の 30 日前に更新を試み**、失敗すると何度か再試行し、最後は期限の前日。登録者には、1 か月以内に期限が来るものを週次、7 日以内を日次でメール。**期限の 1 日後と 20 日後にもメール**。期限後は **30 日の償還期間**（その間は移管不可、復活に追加費用の場合あり） | メールのみ。Cloudflare の通知カタログに、ドメイン期限・支払い失敗の項目は**ない** | [更新](https://developers.cloudflare.com/registrar/account-options/renew-domains/)、[通知の一覧](https://developers.cloudflare.com/notifications/notification-available/index.md) |
| Amazon Route 53 | 自動更新が有効なら **45 日前**にメール、**35 日前**に更新して結果をメール（失敗なら理由をメール）。無効なら 45 日前、30 日前、7 日前にメール。期限後は一定期間、更新または復活が可能（期間はドメインの種類による） | メールのみ（差出人は `noreply@registrar.amazon` など） | [更新](https://docs.aws.amazon.com/Route53/latest/DeveloperGuide/domain-renew.html) |
| その他の主要レジストラ | 今回は調べていない（**未確認**）。ICANN の最低ラインは上の行 | — | — |

### 1.5 無活動（長く使っていない）

| 対象 | 期間 | 予告 | 出典 |
|---|---|---|---|
| Google アカウント（個人） | **2 年**間使っていない | 複数回、アカウントのアドレスと**復旧用アドレス**にメール。**何か月前から、は公式ページに書かれていない**（第三者の転載に「少なくとも 8 か月前」とあるが、一次情報でないため採用しない）。購読・購入があるなどの例外あり | [非アクティブな Google アカウントのポリシー](https://support.google.com/accounts/answer/12418290)、[Google のブログ](https://blog.google/technology/safety-security/updating-our-inactive-account-policies/) |
| Microsoft アカウント | **2 年**間サインインしない | 公式ページにはメールの記載なし（未確認）。閉鎖後に再開できる猶予も、そのページには記載なし | [アカウントの活動ポリシー](https://support.microsoft.com/en-us/help/4511051) |
| X | ログインを 30 日ごとにするよう案内。長く使わないと永久に削除されうる。**削除の基準日・予告は公式ページを取得できず未確認**（第三者の記事では「予告なし」とされるが一次情報でない） | 未確認 | [公式ページ（取得不可）](https://help.x.com/en/rules-and-policies/inactive-x-accounts) |
| GitHub.com | 無活動で削除する公式の基準は見つからなかった（Enterprise Server の休眠ユーザーの設定は管理者向けで別物） | なし/未確認 | [休眠ユーザー（Enterprise Server）](https://docs.github.com/en/enterprise-server@3.14/admin/managing-accounts-and-repositories/managing-users-in-your-enterprise/managing-dormant-users) |
| Cloudflare / Vercel / Netlify の無料枠 | 無活動で削除する基準は**見つからなかった（未確認）** | — | — |

### 1.6 死亡

| 対象 | 仕組み | 機械で受け取れるか | 出典 |
|---|---|---|---|
| Google の「無効なアカウント マネージャー」（Inactive Account Manager） | 本人が決めた期間、使わないと、**最大 10 人**の信頼する連絡先に、本人が書いた件名・本文を送り、選んだデータの取得リンクを渡せる。活動の見方はサインイン、検索履歴、Gmail、Android の接続。作動前の本人への通知は、この資料には記載なし | メール。**これは will と同じ「脈 → 執行」の考え方の、プラットフォーム内蔵版**。読み取りの API はない（未確認） | [Inactive Account Manager](https://support.google.com/accounts/answer/3036546) |
| Apple の「故人アカウント管理連絡先」（Legacy Contact） | 本人の死後、連絡先が**アクセスキーと死亡証明書**で申請する。**機械的な作動条件はない**。購入した映画・音楽・書籍・サブスクと、パスワード・パスキーは対象外。連絡先は 1 人でもデータを完全に消せる | なし（人の手続き） | [Legacy Contact](https://support.apple.com/en-us/102631) |
| Microsoft・Meta などのほか | 今回は調べていない（**未確認**） | — | — |

### 1.7 運営終了（サービスが畳まれる）

| 対象 | 予告 | 出典 |
|---|---|---|
| 一般の SaaS・アプリ | 事業者ごとに異なる。**共通の予告の約束・機械可読の形式は見つけていない（未確認）**。今回は個別事業者の終了事例を調べていない | — |
| AWS Health（AWS の障害・計画イベント） | Amazon EventBridge で、アカウント宛ての Health イベントを **Lambda・SQS・SNS** などに流せる（少なくとも 1 回配信）。アカウント閉鎖や支払いの停止のような「アカウントの運命」を載せるかは、**この文書からは確認できず未確認** | [AWS Health と EventBridge](https://docs.aws.amazon.com/health/latest/ug/cloudwatch-events-health.html) |

## 2. 予告がない場合の手（写しを預ける以外）

予告が出ないのは、1.2 の停止、1.5 の一部（X、Microsoft）、1.7 の運営終了です。写しを預ける以外に、次の手があります。裏づけが取れたものだけ書きます。

1. **本人の「生存の信号」を、事業者の外に置く**。事業者が予告しないなら、will 自身が見張る。will が脈（署名つきのコメント）を GitHub の Issue に置く作りは、これに当たる。ただし GitHub 自体が停止されると、脈の置き場所も失われる（下の「will の仕様に効く点」2）。
2. **事業者が持つ「死亡・無活動」の機能を使う**。Google の Inactive Account Manager は、無活動の期間に応じて信頼する連絡先へ通知し、データを渡せる（1.6）。will は、これを「執行の一部を事業者に任せる」例として扱える。Apple は人の手続きのみ（1.6）。
3. **期限そのものを、通知でなく公開データとして自分で取りに行く**。ドメインの期限は RDAP の `expiration` で機械可読（1.4）。レジストラのメール（人向け）を待たなくても、will の見張りが日数を数えられる。ただし、レジストリによって RDAP の提供状況が違うかは**未確認**。
4. **戻せる期間（復元の窓）を見張りの猶予に入れる**。GitHub のリポジトリ削除 90 日、Google Cloud のプロジェクト 30 日、AWS の閉鎖 90 日、ドメインの償還 30 日（1.1・1.4）。この間は「消された」を検知しても動ける。ただし条件がある（GitHub はフォークがあると対象外、サポート経由は有料）。
5. **公的なアーカイブに自分で出す**。Software Heritage の「Save code now」は、公開リポジトリのアーカイブを API で依頼できる（`/api/1/origin/save/` の仕組みがあることは確認した。公式文書は取得を拒否され、**エンドポイントの細部・認証・制限は未確認**）。これは「自分で預ける」の一種で、事業者の外に写しを置く手である。

## 3. 結論

- **機械で受け取れる予告は少ない。** 支払い失敗とドメイン期限は、調べた範囲（Cloudflare・Route 53 など）ではメールが中心で、Webhook・API で受け取れる公式の項目は見つからなかった。機械可読なのは GitHub の `repository` Webhook（ただし削除は受け取れない）、Google Cloud の予算の Pub/Sub、AWS Health の EventBridge、そして RDAP の期限。
- **「戻せる期間」は意外に長い。** 削除後に 30〜90 日戻せる事業者が多い（GitHub リポジトリ 90 日、AWS アカウント 90 日、Google Cloud プロジェクト 30 日、ドメイン 30 日）。「消された」を後から検知しても間に合う場合がある。
- **停止と運営終了は予告を期待できない。** GitHub は停止を「予告なし、即時」にできると規約に書いている。X の無活動削除は基準を確認できなかった。
- **無活動の削除は予告がある。** Google は複数回のメールを約束している（日数は公式ページに記載なし）。Microsoft は 2 年の基準だけで予告の記載なし。
- **死亡の機能は、事業者が人の手続き（Apple）か、will と同じ脈の考え方（Google）。**

## 4. will の仕様に効く点

1. **「予告を待つ」のでなく「期限を自分で数える」が基本になる**。機械が読める予告は少ない。will の脈と猶予の作りは、事業者の予告に頼らない点で、調べた現実に合っている。借り物（`[[rented]]`）の期限は、ドメインなら RDAP の `expiration` を見張りの入力に使える（設計に書くかは別途判断）。
2. **見張りの置き場所の停止が単一の弱点になる**。GitHub は停止を予告なしで即時に行える。脈も見張りも GitHub に置く現在の設計は、GitHub がアカウントを止めた場合に両方失う。Issue #14 の「GitLab でも動く」は、見張りの複製先としても意味がある（採用するかは判断が要る）。
3. **「復元の窓」は、execute（執行）の前の猶予に使える情報になる**。借り物の書式に、事業者ごとの「戻せる日数」を持たせる余地がある（`accept_within` などと合わせて検討）。
4. **Google の Inactive Account Manager は、将来の「プラットフォームが同じ機能を持った例」として設計の対応表（[design.md 2.5](design.md#25-ポリフィルの表プラットフォームが持てば消せる自前の部分)）に加えられる**。will が持てば消せる自前部分の候補。
5. **持てない・渡せないものの注記**。Apple は購入物とパスワードを渡せない。will の書式は、事業者が許さないものを「移せない」と明示できる必要がある（`rented` の `burdens` や `fallback` が受け皿）。

## 5. 未確認事項

- GitHub のアカウント停止の予告の実態（公式の約束はなく、体験談のみ）。GitHub.com の無活動の削除基準。
- X の無活動削除の基準・予告（公式ページが取得できなかった）。
- Microsoft の無活動閉鎖の予告メールと、閉鎖後に再開できる日数（公式ページに記載なし）。
- Google の無活動削除の「何か月前から」通知するか（公式ページに記載なし）。
- Google Cloud の支払い失敗・プロジェクト停止の通知の経路。プロジェクト削除時の所有者へのメール。
- Apple Developer Program の失効前のリマインダーの有無。Google Play・Microsoft Store の開発者アカウントの失効・休眠の扱い。
- Cloudflare・Vercel・Netlify などの無料枠の無活動の扱い。
- GitHub の組織・App 側で、リポジトリ削除を受け取れるイベント（組織の監査ログのストリーミングなど）。
- RDAP の提供状況（レジストリ・レジストラ別）。
- Software Heritage の Save code now の API の細部。
- 運営終了の事例と、予告の相場。SNS（Meta など）の追悼・無活動の仕組み。
- ドメインを扱う主要レジストラ（Cloudflare・Route 53 以外）の通知。
