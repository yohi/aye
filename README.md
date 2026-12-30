# Aye

Linux PCのリソースと、AI Agent・ローカルLLMの稼働状況を1画面で見るための、読み取り専用のTUI/CLIです。端末のペインに開いたままにして、ちらっと見る使い方を想定しています。

- CPU、メモリ、ストレージ、GPU、AI Agent、Ollamaのロード済みモデルをまとめて表示します。
- 取れなかった値を0や「正常」と見せず、状態と理由を示します。
- Agentやモデルの停止、設定変更、推論リクエストは行いません。
- 接続先は、ループバックのOllamaとUnixソケットのDockerだけです。

## ビルドと起動

Linuxと、Rust 1.88以降が必要です。一般ユーザー権限で動きます。

```bash
cargo build --release
./target/release/aye
```

## キー操作

| キー | 動作 |
| --- | --- |
| `1`〜`5` | 画面を選ぶ(Overview、System Info、Resource Usage、AI Agents、LLMs) |
| `Tab` / `Shift+Tab` | 次/前の画面へ移る |
| `↑` / `↓` | 行を選ぶ、またはスクロールする |
| `Enter` | Overviewでは選択行の画面へ移る。AI Agentsでは詳細、またはコンテナの内訳を開閉する |
| `Esc` | 詳細を閉じる。それ以外ではOverviewへ戻る |
| `q` / `Ctrl+C` | 終了する |

幅90文字以上では横並び、それ未満では縦積みで表示します。24×6より小さい端末では `Terminal too small` とだけ表示します。

一覧はCPU使用率の高い順に並び、更新のたびに順番が変わります。選択は行の位置に対するもので、特定のAgentを追いかけません。

## CLI

```text
aye / aye tui        TUI
aye status           概要
aye agents           Agent一覧
aye llms             ロード済みモデルの一覧
aye doctor           取得元ごとの取得可否と理由
```

`status`、`agents`、`llms` には `--json` を付けられます。JSONには `schema_version` と、値ごとの状態、取得元、観測時刻、理由が入ります。

一部の値を取得できなくても終了コードは0で、状態で伝えます。引数の誤りやAye自体の失敗は0以外です。TUIを端末以外で起動すると、説明を出して終了コード1で終わります。

## 対象のAgentと取得元

| Agent | 検出するもの |
| --- | --- |
| OpenCode | `opencode`、`opencode2`(末尾に `.exe` が付く名前も含む) |
| Claude Code | `claude`、`claude.exe` |
| Codex | `codex` |
| Antigravity | CLI版の `agy`(`antigravity` と表示) |

プロセス名と実行ファイル名で判定します。`node`、`bun`、`deno` で動くOpenCode、Claude Code、Codexは、スクリプトのファイル名が `opencode`、`claude`、`codex`、`codex.js` のどれかであれば検出します。`node .../cli.js` のような別の名前では検出しません。表に無いAgentは「対象外」であり、一覧に出ないことは、動いていないことを意味しません。

| 情報 | 取得元 | 更新間隔 |
| --- | --- | --- |
| CPU、メモリ、Load Average、OS | `/proc`、`/etc/os-release` | 2秒 |
| ストレージ | `/proc/self/mountinfo`、`statvfs` | 2秒 |
| GPU | `/sys/class/drm` | 2秒 |
| Agent | `/proc/<pid>` | 2秒 |
| コンテナ名 | Dockerの `GET /containers/json` | 10秒 |
| ロード済みモデル | Ollamaの `GET /api/ps` | 10秒 |

- `OLLAMA_HOST` がループバックを指すときはそこへ、それ以外は `127.0.0.1:11434` へ接続します。
- `DOCKER_HOST` が `unix://` ならそのソケットを使います。それ以外の形式には接続しません。未設定なら `$XDG_RUNTIME_DIR/docker.sock`、`/var/run/docker.sock` の順に探します。
- OllamaやDockerが止まっていても、応答しなくても、ほかの値の更新は続きます。

引数、環境変数、Prompt、Token、接続先は表示しません。ただし、ホスト名、プロジェクトのフォルダ名、コンテナ名、マウント先は画面、CLI、JSONに出ます。出力を他人に見せるときは注意してください。

## Agentの件数の意味

件数は、**上の対応ルールで観測できたAgentのプロセス数**です。PCで動く全Agentの完全な検出を保証しません。

- `30+ partial` は、判定に必要な情報を読めないプロセスがあった、またはほかのプロセスが見えない設定(`hidepid`)か確認できなかったことを表します。
- **`partial` が無くても、見落としはあり得ます。** 判定できないと分かったプロセスが無かった、という意味にとどまります。
- コンテナ内のAgentは、コンテナごとに1行にまとめます。件数はまとめる前のプロセス数です。
- `node` などで動く起動用プロセスは、直接の子に同じ種類のAgent本体がある場合、件数に含めません。
- 終了処理が済んでいないゾンビは、件数に含めず別に数えます。

## 状態の意味

| 状態 | 意味 | 表での短い表記 |
| --- | --- | --- |
| `ok` | 実測できた | 値だけ |
| `pending` | まだ計測が成立していない。起動直後のCPU使用率など | `...` |
| `stale` | 更新が止まっている。最後に取れた値を残している | 値の後に `~` |
| `unavailable` | 対象が無い、権限が無い、取得に失敗した、相手が値を返さなかった | `n/a` |
| `unsupported` | Ayeがその環境での取得に対応していない | `unsup` |
| `unknown` | 観測する手段が無い。Ollamaが推論中かどうかなど | `?` |

応答の遅れなど一時的かもしれない失敗では、前の値を残します。更新間隔の3倍を過ぎると `stale`、最後の成功から5分を過ぎると `unavailable` になります。接続拒否のような明確な失敗では、すぐに `unavailable` にします。

最下部の `!` で始まる行は警告です。Agentが5分間続けて1コアの90%以上を使っているとき、またはホスト側Agentの作業ディレクトリが削除されているときに出ます。PCが混んでいるときなどに一度でも90%を下回ると、5分を数え直します。高CPUの警告が出るのは、観測を続けるTUIだけです。短時間で終わる `aye status` には、作業ディレクトリの削除の警告だけが出ます。

## 制約

Agentの検出:

- 件数は対応ルールで観測できた数であり、全Agentの完全な検出を保証しません。`partial` が無くても見落としはあり得ます。
- `bun run x`、`deno run x`、`node --require y x` の形で起動したAgentは検出しません。`partial` にも数えません。
- プロセス名(`comm`)を変えている他ユーザーのAgentは、実行ファイル名を読めないため見落とすことがあります。この場合も `partial` になりません。
- `/proc` に `hidepid` が設定されている場合と、マウント情報を読めず設定を確認できない場合は `partial` と表示し、0件でも「Agentなし」とは表示しません。PID名前空間など、ほかの理由で見えないプロセスは確認しないため、`partial` になりません。
- AntigravityのIDE版は対象外です。
- Docker以外のコンテナは判別しません。

値の意味:

- AgentのCPU使用率は1コアを100%とします。Agentが起動した子プロセスの消費は含みません。
- RSSはプロセス間で共有するメモリを重複して数えます。合計は目安です。
- Ollamaからはロード済みかどうかしか分かりません。推論中かどうかは常に `Unknown` です。
- クラウドLLMの観測には対応していません。

取得できないもの:

- Intel GPUとNVIDIA GPUの使用率は `unsupported` です。AMD GPUの使用率は見本ファイルでのテストだけで、実機では未検証です。
- リモートマウント(NFS、CIFS、SSHFSなど)は、一覧に出しますが容量は取得しません。意図しない外部通信を避けるためです。種類の分からないマウントは一覧に出しません。
- 安全なローカルの場所だと確認できないDockerソケットは使いません。その場合、コンテナ名の代わりにIDの先頭12文字を表示します。

## 負荷の実測

24コアのPCで、約900プロセス、対象のAgentが30ある状態で、100×30のOverviewを約11分間表示した結果です。

| 項目 | 実測値 |
| --- | --- |
| 平均CPU使用率 | 1コアの1.04%(30秒ごとの値は0.5〜1.5%) |
| RSS | 開始1分後 5,536 kB、終了時 5,556 kB |
| 更新間隔 | リソース 2.00秒、Ollama 10.00秒 |

測り方と、そのほかの実機での確認結果は、[MVPの検証記録](docs/verification/2026-12-30-mvp.md)にあります。

## 開発

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

設計は[設計書](docs/superpowers/specs/2026-12-30-aye-tui-mvp-design.md)を参照してください。

## ライセンス

[MIT](LICENSE)
