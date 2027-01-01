# Aye

Linux PCのリソースと、AI Agent・ローカルLLMの稼働状況を1画面で見るための、読み取り専用のTUI/CLIです。端末のペインに開いたままにして、ちらっと見る使い方を想定しています。

- CPU、メモリ、ストレージ、GPU、AI Agent、Ollamaのロード済みモデルをまとめて表示します。
- Disk／Network I/O、PSI、CPU温度、CPU周波数なども、取得できる範囲で表示します。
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
| `Tab` / `Shift+Tab`、`→` / `←`、`l` / `h` | 次/前の画面へ移る |
| `↑` / `↓`、`j` / `k` | 行を選ぶ、またはスクロールする |
| `Enter` | Overviewでは選択行の画面へ移る。AI Agentsでは詳細、またはコンテナの内訳を開閉する |
| `Esc` | 詳細を閉じる。それ以外ではOverviewへ戻る |
| `q` / `Ctrl+C` | 終了する |

AI Agents画面では `v` で表示を切り替え、`s` で並び順を変え、`/` で絞り込みます。フィルター入力中は `Enter` で入力を確定し、`Esc` でフィルターを消去します。終了には `Ctrl+C` を使います。ProjectはRepository単位、Worktreeは作業ツリー単位で、識別できたAgentだけを集計します。同名でも別のRepositoryは別行になり、識別できないAgentは個別に表示します。`Enter` で詳細を確認できます。

幅96文字以上では主要パネルを横に並べ、136文字以上ではResourcesのStorageとGPUも横に並べます。狭い端末では一部を縦に積み、上下キーでスクロールできます。端末が低いときのLLMs画面は選択モデルを優先します。24×6より小さい端末では `Terminal too small` と表示します。

一覧はCPU使用率の高い順に並び、更新のたびに順番が変わります。選択は、並び替わっても同じAgent、コンテナ、モデルを追います。選んだものが無くなったときだけ、近くの行に移ります。

## CLI

```text
aye / aye tui        TUI
aye status           概要
aye agents           Agent一覧
aye llms             ロード済みモデルの一覧
aye doctor           取得元ごとの取得可否と理由
```

`status`、`agents`、`llms` には `--json` を付けられます。JSONには `schema_version` と、値ごとの状態、取得元、観測時刻、理由が入ります。

`aye doctor` は、CPUトポロジー、コア別使用率、メモリの内訳、Git識別の取得可否も示します。個別のパスやブランチ名は出力しません。CLI JSON v1の項目は従来どおりです。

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
| CPUトポロジー | `/sys`、`/proc/stat` に現れるオンラインCPU | 10秒またはCPUの増減時 |
| CPUアーキテクチャ | OSが `uname` で報告する実行環境 | 起動時 |
| ストレージ | `/proc/self/mountinfo`、`statvfs` | 2秒 |
| GPU | `/sys/class/drm` | 2秒 |
| NPU | `/sys/class/accel`、対応Driverの読み取り専用sysfs | 2秒 |
| Disk I/O | `/proc/diskstats`、分類は `/sys/class/block` | 2秒 |
| Network I/O | `/proc/net/dev`、分類は `/sys/class/net` | 2秒(静的な属性は10秒) |
| PSI | `/proc/pressure/{cpu,memory,io}` | 2秒 |
| CPU Package温度 | hwmon(`coretemp`、`k10temp`、`zenpower`) | 2秒 |
| Core温度、その他の温度、Fan | hwmon(下記の対象Driverだけ) | 10秒 |
| CPU Package電力 | `/sys/class/powercap` のEnergy Counter | 2秒 |
| CPU周波数 | `/sys/devices/system/cpu/cpufreq` | 2秒(上下限とGovernorは10秒) |
| Agent | `/proc/<pid>` | 2秒 |
| コンテナ名 | Dockerの `GET /containers/json` | 10秒 |
| ロード済みモデル | Ollamaの `GET /api/ps` | 10秒 |

- `OLLAMA_HOST` がループバックを指すときはそこへ、それ以外は `127.0.0.1:11434` へ接続します。受け付けるのは `[http://]ホスト[:ポート]` の形式(末尾の `/` は可)で、ホストは `localhost` かループバックのIPアドレスです。`https://` には対応していません。`https://`、大文字の `HTTP://`、パス付きの値は解釈せず、ポートの指定も無視して `127.0.0.1:11434` へ接続します。
- `DOCKER_HOST` が `unix://` ならそのソケットを使います。それ以外の形式には接続しません。未設定なら `$XDG_RUNTIME_DIR/docker.sock`、`/var/run/docker.sock` の順に探します。
- OllamaやDockerが止まっていても、応答しなくても、ほかの値の更新は続きます。

引数、環境変数、Prompt、Token、接続先は表示しません。ホスト名、プロジェクトのフォルダ名、コンテナ名、マウント先は出力に含まれます。TUIの詳細には取得できたローカルパスとブランチ名も表示します。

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
- `bun run x`、`deno run x` の形で起動したAgentは検出しません。`partial` にも数えません。
- `--require y` のように値を別の引数で渡すオプションは、`--require`、`--title` など一部だけを認識します。ほかのオプションでは、値をスクリプト名とみなすため、Agentを見落としたり、誤って数えたりすることがあります。`partial` にも数えません。
- プロセス名(`comm`)を変えている他ユーザーのAgentは、実行ファイル名を読めないため見落とすことがあります。この場合も `partial` になりません。
- `/proc` に `hidepid` が設定されている場合と、マウント情報を読めず設定を確認できない場合は `partial` と表示し、0件でも「Agentなし」とは表示しません。PID名前空間など、ほかの理由で見えないプロセスは確認しないため、`partial` になりません。
- AntigravityのIDE版は対象外です。
- Docker以外のコンテナは判別しません。

値の意味:

- Memory Usedは `Total − Available` です。Availableは、空き領域と回収可能な領域を考慮したカーネルの見積もりです。Cacheは `Cached + SReclaimable` で、Buffersは別に表示します。Cacheの一部はAvailableに含まれるため、UsedやAvailableに足しません。内訳が欠けていれば、合計のCacheは取得不能とします。
- システムのCPU使用率は、観測間隔のCPU時間の差分から、IdleとI/O Waitを引いた割合です。Guest時間はUserに含まれるため再加算しません。コア別の行は論理CPUごとで、初回やカウンターが減った直後は `Pending` です。Threads per coreは観測されたオンラインCPUの最小〜最大です。
- AgentのCPU使用率は1コアを100%とします。Agentが起動した子プロセスの消費は含みません。
- RSSはプロセス間で共有するメモリを重複して数えます。合計は目安です。
- Ollamaからはロード済みかどうかしか分かりません。推論中かどうかは常に `Unknown` です。
- クラウドLLMの観測には対応していません。

## GPU / NPUの取得範囲

- Intel GPUとNVIDIA GPUの使用率は `unsupported` です。AMD GPUの使用率は見本ファイルでのテストだけで、実機では未検証です。
- GPUはDRMの `cardN` と `renderD*` をPCIアドレスまたは解決済みデバイスでまとめます。Connectorは数えません。型が確定できないGPUをIntegrated/Discreteと推測せず、PCI製品IDをモデル識別子として表示します。AMDのVRAM (`mem_info_vram_*`) とGTT (`mem_info_gtt_*`) はDriverが公開した使用量・合計を別々に表示します。Intel iGPUではシステムRAM全体をVRAMとして扱いません。
- Intel `ivpu` NPUではKernelが公開する `npu_busy_time_us` と `npu_memory_utilization` を読みます。使用率は `Δbusy_us × 100 / (ΔCLOCK_MONOTONIC_ms × 1,000)` で算出します。初回、カウンター減少、0秒または6秒を超える間隔では `Pending` とし、100%を超える値は不正として扱います。Driverのbusy counterと同じく、分母はSuspend時間を含みません。メモリ値はDriverが報告するResident NPU buffer bytesで、容量上限ではありません。`power/runtime_status` は状態観測だけに使い、NPUを起動しません。
- GPU全体のIntel使用率は取得しません。DRM fdinfoのEngine値は個別Clientの使用時間で、GPU全体値ではありません。全Processのfdinfo走査や、Runtime PMへの影響を確定できない計測経路は定期実行しません。NPU busy-timeはKernel 7.0のivpu実装でDriver内カウンターを読む方式です。
- NPU使用率・Resident memoryはIntel `ivpu` の該当sysfs属性があるKernelでのみ取得します。推論負荷を生成していないため、負荷中の値は未検証です。GPU/NPUのRuntime PM状態は観測値として表示します。

## Disk／Network I/O

- 速度は累積カウンターの差分を単調時計の経過時間で割った値です。初回、カウンターが減った場合、6秒を超える欠測(サスペンドを含む)の後、デバイスが作り直された場合(`diskseq`、`ifindex`の変化)は `Pending` にします。
- Diskのセクタは、デバイスによらず512 byteです(diskstatsの仕様)。単位は `KiB/s`、`MiB/s` などの2進接頭辞です。
- BUSYは「1件以上のI/Oが処理中だった時間」の割合で、`io_ticks` を使います。並列に処理できるNVMeなどでは、100%でも性能の上限とは限りません。
- Diskの合計は、**物理Disk全体だけ**を足します。Partition、Device Mapper(LVM、dm-cryptを含む)、RAIDは同じI/Oをもう一度数えることになるため、Loop、RAM、zram、NBD、iSCSIなどとともに合計に含めません。分類できないデバイスがあれば、合計は出さず、デバイス別の表示だけにします。
- NetworkのRX／TXは、**デバイスを持つ物理Interface**の合計です。インターネット通信量ではありません。仮想Interface(Bridge、veth、VPN、VLAN、Bondなど)の合計は `may overlap` と付けて別に示します。同じ通信を重ねて数えることがあるため、物理の値とは足しません。Loopbackはどちらにも含めません。
- `/proc/net/dev` に見えても `/sys/class/net` で確かめられないInterface(別のNetwork Namespaceなど)があれば、合計は出しません。
- ErrorsとDropsは、Interfaceが作られてからの累計(RXとTXの和)です。
- 読むのはカーネルが持つ統計だけです。Block Device Nodeは開かず、Ping、DNS、HTTP、パケットの取得もしません。
- 平均レイテンシ、Discard、Flushは表示しません。Process・Agent別のI/Oには対応していません。

## PSI、温度、電力、周波数

- PSIは、Resourceの待ちでタスクが止まっていた時間の割合です。使用率ではありません。`some` は1つ以上のタスクが、`full` はアイドルでない全タスクが止まっていた割合です。システム全体のCPU `full` はカーネルでは定義されないため `N/A` にします。Triggerは設定しません。表示はホスト全体の値で、cgroupごとの値ではありません。
- CPU Package温度は `Package id N`(AMDは `Tdie`、無ければ `Tctl`)だけを使います。Coreの最高温度で代用しません。ラベルの無いセンサーをCPUとはみなしません。
- `!` の温度警告は、センサーが公開する `high`(無ければ `critical − 10°C`)以上のときにOverviewだけに出します。
- CPU Package電力は、RAPLのEnergy Counterの差分から求めた平均です。**CPUが自分で見積もった値で、PC全体の消費電力や電力計の実測値ではありません。** `core`、`uncore`、`dram` はPackageなどの内側なので足しません。`psys` はCPU以外を含むため合計に入れません。
- `energy_uj` は多くの環境でrootしか読めません。その場合は `permission denied` と表示します。Ayeは権限の変更や `sudo` をしません。
- CPU周波数は、`cpuinfo_avg_freq`(ハードウェアが測った平均)があればそれを、無ければ `scaling_cur_freq`(Driverによっては要求値)を使います。どちらを使ったかはSystem Infoに示します。P／EコアとPolicyの対応付けはしていません。

### 省電力と安全のために読まないもの

- **NVMeの温度**: 読むたびにドライブへSMARTのGet Log Pageコマンドが送られるため、読みません。SATAの `drivetemp` も同様です。
- **Wi-Fi(`mt7*`、`iwlwifi*`)の温度**: ファームウェアへの問い合わせになり得るため、読みません。
- **GPUの温度と電力**: そのGPUがRuntime PMでサスペンドし得ない場合(`power/control` が `on`、または状態が `unsupported`)だけ読みます。
- **上記以外の未確認のDriver**: 読みません。対象は `coretemp`、`k10temp`、`zenpower`、`acpitz`、`acpi_fan`、`asus`、`it87`、`nct*` と、GPU Driverの `amdgpu`、`i915`、`xe`、`nouveau` です。

読まなかったセンサーの理由は、System Infoにはすべて表示します。`aye doctor` が示すのはNVMeとGPUのセンサーの理由だけです。CLI JSON v1には、この節と前節の項目を追加していません。

## 取得できないもの
- リモートマウント(NFS、CIFS、SSHFSなど)は、一覧に出しますが容量は取得しません。意図しない外部通信を避けるためです。種類の分からないマウントは一覧に出しません。
- `fuseblk`(ntfs-3gやexfat-fuseなど)は、一覧に出しますが容量は取得せず、Projectの探索にも使いません。実体が任意のFUSEプログラムで、通信しないことを確かめられないためです。
- `/etc/os-release` が安全なローカルの場所にあると確認できない場合(ルートがoverlayの環境を含む)は、OS、カーネル、ホスト名、CPUの機種をまとめて取得不能にします。
- GPU/NPUの収集も同じ判定でリンクを確かめます。`/sys` を読むため、この収集に限って `sysfs` のマウントを通します。
- 安全の判定は、マウント情報とリンクの確認時点のものです。確認後のマウントやリンクの変更、ネットワーク上のブロックデバイス(iSCSI、NBDなど)の上にあるファイルシステム、ライブラリが読むファイル(時刻表示の `/etc/localtime` など)は対象外で、通信が起きないことまでは保証しません。
- 安全なローカルの場所だと確認できないDockerソケットは使いません。その場合、コンテナ名の代わりにIDの先頭12文字を表示します。
- Git識別は、観測側と同じマウント名前空間・ルートで、安全と確認できたローカルマウント内のメタデータに限ります。Gitコマンドやリモートへの接続は行いません。別マウントへの参照やシンボリックリンクはたどりません。P／EコアはカーネルのCPU種別一覧で確認できた場合に表示します。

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

### Phase 2Dの実機確認(2027-01-02)

Intel Core Ultra 7 270K Plus、Linux 7.0.0-34の1台で確認しました。

- 取得できた項目: Disk／Network I/O、PSI、CPU温度、CPU周波数。
- 取得できなかった項目: Package電力(権限なし)、GPUの温度と電力(i915の内蔵GPUは公開しない)、Fan回転数(`acpi_fan` が値を返さない)。NVMeとWi-Fiの温度は上記の理由で読んでいません。
- 未検証: 負荷をかけたときの値。USB／SATA Disk、RAID、VPN、AMD／NVIDIAのGPU、RAPLを読める環境は、見本ファイルのテストだけです。
- 同じPCで変更前と同時に180秒動かした比較(120×40、約880プロセス、28 Agent)では、平均CPUが1コアの0.89%から1.18%へ、平均RSSが6,199 KiBから6,716 KiBへ増えました。

設計は[設計書](docs/superpowers/specs/2026-12-30-aye-tui-mvp-design.md)を参照してください。

## ライセンス

[MIT](LICENSE)
