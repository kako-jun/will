# will

作者が更新を続けられなくなったときのリポジトリの扱いを、`WILL` という1枚のファイルに書いて署名しておくための道具です。

**試作の最初の段階です。何も消さず、誰にも渡さず、何も公開せず、可視性もライセンスも変えません。実行する処理はプログラムに入っていません。** 仕様もまだ決まっていません。設計の案は [docs/design.md](docs/design.md) にあります（設計に書いてあって、下の「できること」に無いものは、まだ動きません）。

`WILL` は法律上の遺言の代わりになりません。

## できること

| コマンド | すること | 書き込むもの |
|---|---|---|
| `will init` | `WILL` の雛形と見張りのワークフローを作る（既にあれば変えない） | 手元の2ファイルと鍵の場所の設定。GitHub に Issue「will: pulse」 |
| `will sign` | 手元の `WILL` に SSH の Ed25519 鍵で署名する | 手元の `WILL` |
| `will ping` | 署名つきの脈を送る | Issue「will: pulse」へのコメント1件 |
| `will status` | 脈あり／警告／不明を表示する | なし |
| `will tick` | 見張り用。状態を計算して出力とジョブの要約に出す | なし（ジョブの要約だけ） |
| `will execute --dry-run` | いま発動したらどうなるかを文章で表示する | なし |

行き先として解釈できるのは、`[[owned]]` の `kind = "github-repo"` と `action = "preserve"`（保存）だけです。期間は `"30d"` のような日数だけです。

## できないこと（この段階では未実装）

- 実行。保存（アーカイブ）も含め、何も実行しません
- 警告の Issue を開く、継ぐ人に知らせる、猶予の後の発動の判定。**脈が途絶えても、誰にも通知は届きません**
- `--as-of`、`--json`
- 継ぐ・公開・緩める・畳む、`[[rented]]`・`[[stanch]]`・`[family]`・`[ext.*]`・`human_digest`・`change_cooldown`（書くと「解釈できない」になります）
- `WILL` の中の秘密らしい文字列の検出。**公開リポでは、署名の前に目で確かめてください**
- 書き換えの安全策（`seq` の巻き戻しの検出、予告期間、変更の通知）。`WILL` の中の公開鍵を信じるので、**リポに push できる人は、自分の鍵で署名した `WILL` に差し替えられます**
- GitLab、Releases でのバイナリ配布、crates.io での公開

また、次は実際の GitHub ではまだ確かめていません。

- 利用者のリポでのワークフローの実行（試験は手元のファイルと偽の `gh` で行っています）
- 公開リポで60日間活動がないと定期実行が止まる条件への対応（止まると何も判定されません）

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

見張りのワークフロー（[templates/will.yml](templates/will.yml)）は、固定した版の will をビルドして毎時 `will tick` を動かします。権限は `contents: read` と `issues: read` だけです。

**取得元と危険**: ワークフローは https://github.com/kako-jun/will の `WILL_REV` のコミットのソースを取得し（依存は crates.io から、`Cargo.lock` の版）、あなたのリポのランナーでビルドして、上の権限のトークンを渡して実行します。そのコミットのコードを信頼することになります。非公開リポでは中身を読める権限です。`will init` は自分のビルド元の SHA を `WILL_REV` に書きます。分からないときは空のままで、40桁の SHA を書くまでワークフローは失敗します。版を上げるときは、差分を確かめてから SHA を書き換えてください。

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

`<ディレクトリ>/issues.json` の最上位に `"now": "2027-02-01T00:00:00Z"` を足すと、その時刻として判定します。

## 終了コード

0 = 正常、1 = その他の誤り、2 = `WILL` が解釈できない、3 = 署名が無効、4 = プラットフォームから読めない（不明）。

## 開発

```console
$ cargo fmt --all --check
$ cargo clippy --all-targets -- -D warnings
$ cargo test          # ssh-keygen と jq が要ります。実際の GitHub には触れません
```
