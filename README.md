# will

作者が更新を続けられなくなったときのリポジトリの扱いを、`WILL` という1枚のファイルに書いて署名しておくための道具です。

**試作の最初の段階です。何も消さず、誰にも渡さず、何も公開せず、可視性もライセンスも変えません。実行する処理はプログラムに入っていません。** 仕様もまだ決まっていません。設計の案は [docs/design.md](docs/design.md) にあります（設計に書いてあって、下の「できること」に無いものは、まだ動きません）。

`WILL` は法律上の遺言の代わりになりません。

## できること

| コマンド | すること | 書き込むもの |
|---|---|---|
| `will init` | `WILL` の雛形と見張りのワークフローを作る（既にあれば変えない）。ワークフローは、この will のビルド元のコミット SHA で固定した action `kako-jun/will` を呼ぶ数行です | 手元の2ファイルと鍵の場所の設定。GitHub に Issue「will: pulse」 |
| `will sign` | 手元の `WILL` を読み、秘密らしい文字列があれば断り、SSH の Ed25519 鍵で署名する | 手元の `WILL` |
| `will ping` | 署名つきの脈を送る | Issue「will: pulse」へのコメント1件 |
| `will status` | 脈あり／警告／発動（予行）／不明を表示する | なし |
| `will tick` | 見張り用。状態を計算して、警告の Issue と発動（予行）の記録をそろえる | Issue「will: warning」を開く・閉じる、そこへのコメント1件（とジョブの要約） |
| `will execute --dry-run` | いま発動したらどうなるかを、行き先ごとに文章で表示する。外のコマンド（`git`・`gh`・`gitleaks`）を**読み取りだけ**で呼び、公開するファイル数・Issue/PR 数・秘密らしきもの・他の貢献者の数を添える。呼べなければ「未取得」「未検査」と出す | なし |

`WILL` の機械向けの記述（` ```will ` の TOML）として解釈できるもの（詳しい決まりは [docs/design.md](docs/design.md) の3章）。**読み取りと検証までで、実行はしません**。解釈できないものが一つでもあれば、`WILL` 全体を解釈できないものとして扱い、何も実行しません。

| 節・キー | 内容 |
|---|---|
| `[[owned]]` | 本人の物（`kind = "github-repo"`）。行き先 `action` は `preserve`（保存）・`inherit`（継ぐ）・`publish`（公開）・`relax`（緩める）・`close`（畳む） |
| `[[rented]]` | 事業者との契約（ドメイン・サーバー・D1・パッケージ名）。`provider` が必須で、行き先は `inherit` と `close` だけ |
| `[[stanch]]` | 止血。`stop-billing`（課金の停止）が先、`revoke-keys`（鍵の無効化）が最後。書いた順が実行の順 |
| `[family]` | 遺族の送り先 `support_url`（https）と `consented` だけ。名前・続柄・年齢などの欄は存在せず、書くと「解釈できない」 |
| `[ext."<名前>/<版>"]` | 拡張。`critical`（既定 true）の拡張は、知らない実装が `WILL` 全体を実行しない。`critical = false` なら無視して基本の行き先どおりに扱い、無視したことを予行に出す。この版は拡張を1つも実装していない |
| `human_digest` | 人向けの文の指紋（SHA-256）。文だけを直して機械向けを見直していないと、読むときに検出して拒む。省略できる |

期間は `"30d"` のような日数です（分単位は[試すとき](#短い期間で試す)だけ）。`will init` のひな形は `preserve` 1件と、正しい `human_digest` を入れて作ります。

`will sign` は、署名の前に本文（人向けの文を含む）を検査します。秘密鍵・主要なトークン・メールアドレスの形があれば**署名を断ります**。公開鍵の鍵コメントのメール形と、長い乱数らしい文字列は**警告するだけ**で、署名はできます。全角や不可視文字を挟んだ書き方も見ます。ただし半角カナ・合字・囲み英数字（Ⓐ や ① など）は変換しないので、見逃します。見つからなくても秘密がないことの保証ではないので、公開リポでは目でも確かめてください。**`[ext.*]` の本文は読まれず、検査もしきれません**（復号した値は見ますが、分割・言い換え・名前や住所などは見逃します）。個人情報を書かないでください。

## 見張りの流れ

状態はどこにも保存せず、毎回 `WILL`・脈・警告の Issue の作成時刻・現在時刻から計算します。

1. **脈あり**: 何も作りません
2. **警告**: 最後の有効な脈から `warn_after` が過ぎたら、`tick` が Issue「will: warning」を開き、本文でリポの持ち主を @ で呼びます
3. **発動（予行）**: その Issue の作成時刻（GitHub の記録）から `grace` が過ぎたら、予行の文を Issue にコメントします。**何も実行しません**。見張りが止まっていた分は猶予に数えません
4. 有効な脈が届くと脈ありに戻り、次の `tick` が警告の Issue を閉じます

- 何度走っても、開いている警告の Issue とその記録は増えません。ただし、警告を手で閉じる・題や本文の先頭を編集する・記録を消すと、次の `tick` が開き直す・書き直すので、同じ途絶に2つ以上残ることがあります
- 警告の Issue と発動の記録として数えるのは、`github-actions[bot]` が作り、先頭に目印があるものだけです（Issue は題も一致し、開いているもの）。第三者や関係者が同じ形の Issue やコメントを作っても、根拠にしません
- ただし、関係者（持ち主・メンバー・コラボレーター）や別の bot が目印つきの警告の Issue を開いたままにしていると、新しい警告を開かずに失敗します。別の bot の目印つきの記録がある場合も、記録せずに失敗します。第三者の Issue やコメントでは止まりません
- 見張りが開いた警告の題や本文の先頭を編集すると、数えられなくなります。次の `tick` は新しい警告を開いて猶予を数え直し、編集した元の Issue は開いたまま残ります（自動では閉じないので、手で閉じてください）
- 警告の Issue を手で閉じても脈にはなりません。次の `tick` が新しい警告を開き、猶予を数え直します
- 有効な脈が1件も無い、読めない、解釈できないときは、Issue を開きも閉じもしません
- `tick` が GitHub に書くのは Actions の中（`GITHUB_ACTIONS=true`）だけです。手元で `will tick` を実行しても書きません
- ワークフローの `GH_TOKEN` は `github.token` のままにしてください。`tick` は書く直前に `gh api user` を呼び、利用者のトークンなら何も書かずに失敗します（`github.token` と分かるのは 403「Resource not accessible by integration」の時だけで、レート制限などほかの失敗では書きません。`github.token` が実際にこの応答を返すことは、実機では未確認です）
- `status` と `tick` の `--as-of <RFC3339>` は、その時刻に脈がないとした計算を表示するだけで、何も書き込みません

### 予行の読み取りと限界

`will execute --dry-run` は、手元のコマンドを**読み取りだけ**で呼びます。リポジトリの中身は信用できないものとして扱います。

- 呼ぶのは、許可した引数の並びと**完全に一致**するものだけです（未知のフラグ・`--xxx=` 形・短縮形・重複は呼びません）。シェルは通しません。時間（gh・git は20秒、gitleaks は120秒）と出力（1〜8 MiB）に上限があり、時間切れや出力超過では孫プロセスまで止めます
- 子プロセスの環境は空にして、`PATH`・`HOME` など必要なものだけを渡します。`GIT_DIR`・`GIT_EXTERNAL_DIFF`・`GITLEAKS_CONFIG`・`GH_HOST` などは渡しません。git の設定（`core.fsmonitor`・`core.hooksPath`・`core.pager`・`core.sshCommand`・`gpg.program`・`log.showSignature` など）は上書きし、リポジトリ内の設定で外のプログラムが動かないようにしています（gitleaks の履歴の検査にも `--no-textconv --no-ext-diff` を付けます）
- 手元の履歴や中身を読むのは、**手元のリポジトリの `origin` が対象と一致する時だけ**です（https・ssh・`.git` 付きを同じに扱います）。一致しない・確かめられない時は、`gh` の数だけを出し、ファイル数・秘密の検査・他の貢献者の数は「未取得」「未検査（手元のリポジトリが対象と一致しません）」です。サブディレクトリで実行しても、リポジトリ全体を数えます
- 公開（snapshot）: `git` で最新のファイルの数と先頭10件。`gitleaks`（既定の規則）で**手元の作業ツリー**を検査します（コミット前のファイルや、`.gitignore` のファイルを含みうるので、HEAD の中身そのものではありません。作業ツリーで消した秘密が HEAD に残っていても見つかりません。公開前に、HEAD のコミットを別途検査してください）
- 公開（flip）: `gh` でコミット・Issue・PR・Actions の実行の数。`gitleaks` で履歴全体を検査します
- `gitleaks` は、リポジトリ側の設定（`.gitleaks.toml`・`.gitleaksignore`・`gitleaks:allow` のコメント）を使わず、既定の規則に固定して呼びます。git のリポジトリで HEAD があり（履歴の検査は浅い clone でない）、gitleaks が正常に終わった時だけ「検査した」と書きます。無い・失敗・前提を満たさない時は「未検査」で、**検査済みとは言いません**。検査した時も、既定の規則までで、見つからないことは秘密が無いことを意味しません
- 緩める: 履歴の作者のメール（`.mailmap` を通さない）と `Co-authored-by` の記載から、本人以外を数えます。**近似であり厳密ではありません**。本人は、持ち主の GitHub の noreply メールと、利用者の全体の git 設定のメールだけです（リポジトリ内の設定は使いません）。本人が複数のメールを使っていれば多く数えます。コミットした人（committer）・メールの無い記載・履歴の書き換えで消えた作者は数えません。浅い clone は履歴が足りないので数えず「未取得」です
- **信頼できるリポジトリで実行してください。** `origin` はリポジトリ内の設定なので偽装できます。悪意あるリポジトリで実行すると、その内容が対象のものとして表示されうります（外のプログラムが動くことは防いでいますが、表示される事実の正しさまでは保証しません）
- 近似の限界: 作者のメールは無認証です。他人が持ち主のメールを author にして commit すると、持ち主の分として数えられます。`setsid` した孫プロセスは止められません。bare リポジトリ・worktree・サブモジュールでの動作は、実機では未確認です
- 効力が不確かなもの（緩める）は、断定せず「法的な効力は未確認」と書きます
- 見張りの Issue に残す予行の記録（`tick`）は、外のコマンドを呼ばず、事実の欄は「未取得」「未検査」のままです

## WILL の書き換えの安全

`WILL` を書き換えられる人（リポに push できる人）が、行き先や継ぐ人をすぐに差し替えられないようにします。判定は毎回、`WILL` の**履歴全体**（既定ブランチで `WILL` を変えた commit、最大200件・合計16 MiB）から計算し直します。

- **有効の候補は、有効な版の中で `seq` が最大のもの**です。古い版に戻されても、`seq` の巻き戻しは警告され、最大の `seq` が優先されます。署名が無い・検証できない・解釈できない・同じ `seq` で中身が違う版は数えません（欠番は警告だけ）
- **最新の `WILL` が読めない**、履歴を最後まで読めない（浅い clone・200件超・大きすぎる）、見張りが通知した `seq` が履歴から消えている（force push の疑い）時は、**「不明」として何も実行しません**（終了コード 5）
- **新しい `seq` はすぐには効きません。** 見張り（`will tick`、Actions の中だけ）が Issue「will: change seq N」を開いた時刻から、**いま有効な版**の `[pulse] change_cooldown`（書かなければ `14d`、`1d` 以上）が過ぎるまで「保留」で、その間は旧い版で判定します。待ちは新しい版でなく旧い版の値で決まるので、新しい版の中で短くしても効きません。警告中・猶予中の書き換えは、有効な脈が先に来ない限り効きません。署名者（`author`）を変える版は、通知より後の**旧い鍵での脈**も要ります
- 通知の Issue と `status`・`tick`・`execute --dry-run` の出力に、**差分**（署名者の指紋・期間・行き先・継ぐ人・止血・遺族の送り先・拡張の名前）が出ます。秘密らしい値は伏せ、鍵は指紋だけ、拡張は名前だけです
- **取り消し**は、旧い内容のまま `seq` を上げて署名し直し、push します。いま有効な版の鍵で署名された、実質が同じ版は、それより前の保留の版（別の署名者の版を含む）をすべて置き換えます。取り消しの後に通常の `ping` をしても、置き換えた版は有効になりません。**ただし、保留の版がすでに有効になった後は、旧い鍵の取り消しは通りません**。`ping` だけでは保留は取り消せません
- 有効な `seq` より 1000 を超えて大きい `seq` の版は、有効にも保留にもしません（巨大な `seq` で取り消しを封じられないため）。同じ `seq` で中身が違う版は、旧い有効版の鍵で署名された側を優先します
- 通知の Issue が作成の後に編集されていたら（GraphQL の `lastEditedAt` などで検出）数えず、新しい通知を開き直します。**同じ `github-actions[bot]` として動く別のワークフローが偽の通知を作ることは検出できません**。`WILL` を変えた無効な commit を200件超積まれると判定が恒久的に「不明」になります（何も実行されない側）。手元の履歴の読み取りは、既定ブランチでなく HEAD です。編集された通知が3件を超えたら、これ以上は開かず「不明」にします。編集された通知は閉じても数え続けるので、復旧するには、書き込み権限者・管理者が該当の通知 Issue を削除してください（次の実行から数えられなくなります）。不明の間は `will ping` も止まります（攻撃者が通知を4回編集すると、本人は ping できなくなる。何も実行されない安全側の、可用性の限界です）。取り消しの時刻は、通知の時刻と取り消しの commit の日時の早いほうを上限にします。**鍵そのものが盗まれた場合は、この仕組みでは防げません**（本人が気づく時間を作るだけです）
- 履歴は GitHub の API（`commits`・`contents`）から読みます（Actions の見張りは checkout しないため）。`--local-store` の保存先が git のリポジトリなら、許可した `git log`・`git cat-file` だけで読みます
- 限界: 見張りが通知していない版の書き換え（最初の `WILL`・通知前に消された版）は検出できません。通知の時計は見張りが動いた時に始まります。詳しくは [docs/design.md](docs/design.md) の 4.1 と 9章

2.2 の「60日で定期実行が止まるか」の実機観察の手順は [docs/observation.md](docs/observation.md) にあります（**まだ実行していません**）。

## できないこと（この段階では未実装）

- 実行。保存（アーカイブ）も含め、何も実行しません
- 継ぐ人への通知（呼ぶのはリポの持ち主だけです。組織のリポでは、@ は誰にも届かないことがあります）、立会人の確認、発動（予行）のラベル
- `--json`
- 継ぐ・公開・緩める・畳むの実行、`accept` / `decline`、`not_before`
- `conditions`・一般の告知 `notice`（書くと「解釈できない」になります）
- `WILL` の中の秘密らしい文字列の検出は、既知の形と乱数らしい文字列だけです。**公開リポでは、署名の前に目で確かめてください**。人向けの文に家族の名前などを書いていないかは機械では分かりません
- 書き換えの安全策の残り: 見張りが通知していない版（最初の `WILL` など）の履歴の書き換え（force push）は検出できません。鍵そのものを盗まれた場合は、本人が `change_cooldown` の間に気づかなければ防げません。署名者（`author`）の変更は、旧い鍵の脈がなければ効きません（下の「WILL の書き換えの安全」）
- GitLab、crates.io での公開
- Releases でのバイナリ配布（[.github/workflows/release.yml](.github/workflows/release.yml) を置いただけで、タグは打っていません。公開するかは依頼者が決めます）。release.yml の決まりと限界:
  - タグ（`v` で始まる）を push すると、4ターゲットのバイナリと `SHA256SUMS`（`sha256sum -c SHA256SUMS` で確かめられる形）を、Releases の**下書き**に置きます。公開は依頼者が手で行います
  - タグから先頭の `v` を除いたものが、`crates/will-cli/Cargo.toml` の `version` と違えば、ビルドの前に失敗します（例: 版が `0.0.1` ならタグは `v0.0.1`）
  - 同じタグの Releases（下書きを含む）が既にあると、Releases を作る前に失敗します（下書きはタグを占めないので、`gh release view` で確かめてから作ります）。やり直すときは、先にその Releases を消してください
  - Linux のバイナリは `ubuntu-latest` でビルドし、その glibc に結びつきます。それより古い glibc の Linux では動かないことがあります（その場合は `cargo install` でビルドしてください）。musl の静的なビルドと、ビルドの来歴の証明（attestation）はまだありません

実際の GitHub で確かめたのは、`init`・`ping`・`status` と、公開リポでの見張りの手動実行（脈ありの判定まで）です。次はまだ確かめていません（試験は手元のファイルと偽の `gh` で行っています）。

- 実際の GitHub で、警告の Issue を開く・記録する・閉じること、通知が届くこと
- 別のリポのワークフローから action `kako-jun/will@<コミット SHA>` を呼んで動くこと。実際のランナーの置き場所から版を読めること（入れ子の呼び出しを含む）も、まだ確かめていません（試験は、will 自身の CI での `uses: ./` によるビルドと起動と、置き場所の形を与えて版の検査を動かすところまでです）
- 定期実行（schedule）による起動
- 公開リポで60日間活動がないと定期実行が止まる条件への対応（止まると何も判定されません）
- 非公開リポの見張りは、Actions の利用枠や課金の設定しだいで動かないことがあります

## 使い方

必要なもの: Rust（cargo）、`ssh-keygen`、ログイン済みの [`gh`](https://cli.github.com/)。鍵にパスフレーズがあれば端末で聞かれます。ssh-agent の鍵を使う場合は `--key` に公開鍵（`.pub`）を指定します。

```console
$ cargo install --locked --git https://github.com/kako-jun/will will-cli
$ cd <自分のリポ>
$ will init            # --key <鍵> で鍵を指定（省略時は ~/.ssh/id_ed25519）
$ $EDITOR WILL
$ will sign
$ git add WILL .github/workflows/will.yml
$ git commit -m "WILL を置く" && git push
$ will ping
$ will status
$ will execute --dry-run
```

`init` は対象のリポに書き込む権限がなければ何も作りません。`init` と `ping` は、書き込む前に行き先のリポを表示します。

`WILL` の改行は LF だけです（CRLF は署名も読み取りもしません）。symlink の `WILL` には署名しません。

脈にはリポの名前が入ります。リポの名前を変えたり移したりしたら、もう一度 `will ping` してください（それまでは「不明」です）。

判定に使うのは **既定ブランチの `WILL`** です。脈の時刻は GitHub が付けた時刻だけを信じます。脈のコメントを編集すると、その脈は数えません。

### 見張りのワークフロー

見張りは、リポ直下の [action.yml](action.yml)（composite action）です。利用者のリポには、この action を呼ぶ数行のワークフロー（[templates/will.yml](templates/will.yml)）を `.github/workflows/will.yml` として置きます。置き方は2つです。

- `will init` に置かせる。`uses: kako-jun/will@` の後ろに、使った will のビルド元のコミット SHA を書き込みます
- 手で書く。下の形をそのまま使い、`<40桁のコミット SHA>` を https://github.com/kako-jun/will の main にあるコミットの SHA にします

```yaml
name: will
on:
  schedule:
    - cron: "17 * * * *"
  workflow_dispatch:
    inputs:
      as_of:
        description: "この時刻に脈がないとして計算する。何も書かない"
        required: false
        default: ""
permissions:
  contents: read
  issues: write
concurrency:
  group: will-tick
  cancel-in-progress: false
jobs:
  tick:
    runs-on: ubuntu-latest
    timeout-minutes: 20
    steps:
      - uses: kako-jun/will@<40桁のコミット SHA>
        with:
          as-of: ${{ inputs.as_of }}
          allow-short: "false"
```

action は、固定したコミットにある自分自身のソースから will をビルドし（初回だけ。2回目からは Actions のキャッシュを使います。キャッシュのキーは、ランナーの OS・CPU・イメージ（`ImageOS`。新しい glibc のイメージで作ったビルドを古いイメージで使わないため）・コミット SHA です）、毎時 `will tick` を動かします。権限は `contents: read` と `issues: write` だけで、同時に走るのは1つです。決めた版は、ログとジョブの要約に「will の版」として出ます。

**動かせるランナー**: GitHub が用意する `ubuntu-latest`（上の形のまま）です。action は bash 4 以上と、Rust（cargo）を使います。GitHub の Ubuntu のランナーには、どちらも最初から入っています。自分で用意したランナー（self-hosted）の macOS（bash 3.2）と、Windows のランナーでは確かめていません。`container:` のジョブも確かめていません（コンテナの中には `ImageOS` が渡らないので、キャッシュのキーのイメージは `unknown` になります）。

利用者が使う action の入力は2つです（もう1つの `self-test` は、will 自身の試験だけのものです）。

| 入力 | 既定 | 内容 |
|---|---|---|
| `as-of` | 空 | 時刻（例 `2027-02-15T00:00:00Z`）を入れると、その時刻に脈がないとして計算だけをし、何も書きません。上の形では、手動実行の入力 `as_of` をそのまま渡しています |
| `allow-short` | `"false"` | `"true"` のときだけ、分単位の短い期間の `WILL` を読みます（[試すとき](#短い期間で試す)だけ）。`"true"` か `"false"` のほか（`"yes"` や空など）を書くと、action は何もせずに失敗します（大文字・小文字は問いません） |

トークンの入力はありません。action の中で `github.token` に固定しています。別のトークンでは、見張りが開いた警告の Issue を見張りのものと認識できないためです。

**版はコミット SHA で固定します。** `uses: kako-jun/will@` の後ろが40桁のコミット SHA でなければ（タグや枝の名前なら）、action は何もせずに失敗します。タグや枝は後から別のコミットに付け替えられるので、あなたが確かめていないコードが、あなたのリポの権限で動くおそれがあるためです。`kako-jun/will` は小文字のまま書いてください。action は版を、ランナーが実際に取り出した自分の置き場所（`github.action_path`。`uses: kako-jun/will@<SHA>` なら `…/_actions/kako-jun/will/<SHA>`）から読み、最後の4つがちょうど `_actions`・`kako-jun`・`will`・40桁の小文字の16進であることを、大小を区別して確かめます（ランナーは取得した action を必ず `<作業の場所>/_actions/<持ち主>/<リポ>/<版>` に置きます。作業場所の中の写し、たとえば `uses: ./vendor/kako-jun/will/<SHA>` は通しません。例外は kako-jun/will 自身の試験の `uses: ./` だけです）。この検査は書き間違い（タグ・枝・大文字）を止めるためのもので、同じ名前のディレクトリを別の場所に作って（たとえば別のリポで `_actions/kako-jun/will/<SHA>` の形をまねて）わざと呼ぶことまでは止めません。`will init` がビルド元の SHA を分からなかったとき（git の外でビルドした、未コミットの変更がある、など）は、`uses: kako-jun/will@unpinned.lock` のまま置きます。`unpinned.lock` は git の枝やタグの名前になれない値で、決して解決されません。40桁の SHA に書き換えるまで、ワークフローは失敗します。

**版に `github.action_ref` は使いません。** composite action の中では、`github.action_ref` が空になったり、別の composite action の中から呼んだ（入れ子の）ときに外側の action の版になったりする既知の不具合があります（[actions/runner#2473](https://github.com/actions/runner/issues/2473)・[#2525](https://github.com/actions/runner/issues/2525)）。そのため、ビルドに使うのと同じ置き場所から版を読みます。入れ子で呼んでも、置き場所は内側の `kako-jun/will` 自身のものなので、確かめる版とビルドするソースはずれません（ただし、入れ子の呼び出しも含め、別のリポから実際に呼んで動くことは、まだ確かめていません）。

**その SHA が kako-jun/will のものかを確かめてください。** GitHub は、フォークにだけあるコミットの SHA でも `uses: kako-jun/will@<SHA>` を解決します（フォークの持ち主が書いたコードが、kako-jun/will の名前で動きます）。手で書くときも、`will init` が書いたときも、`https://api.github.com/repos/kako-jun/will/compare/<SHA>...main` を開き（`gh api repos/kako-jun/will/compare/<SHA>...main --jq .status` でも同じです）、`status` が `identical` か `ahead`（main がその SHA を含む）であることを確かめてください。`behind`・`diverged`・見つからない（404）なら、main のコミットではありません。コミットのページに「このリポのどの枝にも属さない」と出ないことは、どれかの枝にあることしか示さず、main にあることの確かめにはなりません。

`will init` は既にあるワークフローを書き換えません。以前の版を置いたリポ（`issues: read` のもの、`WILL_REV` を書く形のもの）では、`.github/workflows/will.yml` を消してから新しい版の `will init` をやり直すか、上の形に直してください。

**取得元と危険**: ワークフローは https://github.com/kako-jun/will の、`uses:` に書いたコミットの action とソースを取得し（依存は crates.io から、`Cargo.lock` の版）、あなたのリポのランナーでビルドして、上の権限のトークンを渡して実行します。そのコミットのコードを信頼することになります。非公開リポでは中身を読める権限です。版を上げるときは、差分を確かめてから SHA を書き換えてください。

### 短い期間で試す

使い捨てのリポで一周を確かめるときだけ、分単位の期間（`1m`〜`1440m`）が使えます。`--allow-short` を付けない限り、署名も読み取りもせず「解釈できない」になります。

1. `WILL` を `warn_after = "15m"`、`grace = "15m"` にして `will sign --allow-short`、commit、push
2. `.github/workflows/will.yml` の `allow-short` を `"true"` にし、`cron: "17 * * * *"` を `cron: "*/5 * * * *"`（GitHub の最短は5分）にして push
3. `will ping --allow-short` のあと、`will status --allow-short` と Issue で、脈あり → 警告 → 発動（予行）を見る。定期実行は遅れたり抜けたりすることがあります
4. `will ping --allow-short` で、次の実行が警告の Issue を閉じることを見る
5. 終わったらワークフローを無効にするか、期間と `allow-short` と cron を元に戻す（脈を送らなければ、また警告が開きます）

### GitHub に触れずに試す

`--local-store <ディレクトリ>` を付けると、GitHub の代わりに手元のファイルを使います。`<ディレクトリ>/WILL` が既定ブランチの代わりです。

**git の管理外の空のディレクトリで行ってください**（`init` と `sign` は、いまいる場所の `WILL` とワークフローを作って書き換えます）。試しでは鍵の場所を保存しないので、`sign` と `ping` にも `--key` を付けます。

```console
$ mkdir /path/to/trial && cd /path/to/trial
$ ssh-keygen -t ed25519 -f /path/to/trial-key       # 試し用の鍵
$ will init --key /path/to/trial-key --local-store /path/to/store
$ will sign --key /path/to/trial-key
$ cp WILL /path/to/store/WILL      # push の代わり
$ will ping --key /path/to/trial-key --local-store /path/to/store
$ will status --local-store /path/to/store
```

`<ディレクトリ>/issues.json` の最上位に `"now": "2027-02-01T00:00:00Z"` を足すと、その時刻として判定します。`will tick --local-store <ディレクトリ>` は、警告の Issue と記録を同じファイルに書きます。

## 終了コード

0 = 正常、1 = その他の誤り、2 = `WILL` が解釈できない、3 = 署名が無効、4 = プラットフォームから読めない（不明）、5 = `WILL` の履歴を信用できない（浅い clone・件数や大きさの上限・履歴の書き換えの疑い・有効な版が無い）。

## 調査メモ

仕様を決めるための材料です（決定ではありません）。

- [docs/research-prior-art.md](docs/research-prior-art.md): 似た仕組み（Google・Apple・GitHub・Bitwarden など）と、採る点・採らない点の比較
- [docs/research-triggers.md](docs/research-triggers.md): 消される・失われる前に動ける機会（インフラごとの予告と、機械で受け取れるか）
- [docs/research-abuse-and-legal.md](docs/research-abuse-and-legal.md): 悪用の経路と、法的な論点（相続・著作権・個人情報・DMCA など）

## 開発

```console
$ cargo fmt --all --check
$ cargo clippy --all-targets -- -D warnings
$ cargo test          # ssh-keygen と jq が要ります。実際の GitHub には触れません
```
