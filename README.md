# Aye

Linux PCのリソースと、AI Agent・ローカルLLMの稼働状況を1画面で見るための、読み取り専用のTUI/CLIです。端末のペインに開いたままにして、ちらっと見る使い方を想定しています。

- CPU、メモリ、ストレージ(inodeとtmpfsを含む)、GPU、AI Agent、Ollamaのロード済みモデルをまとめて表示します。
- Dockerコンテナ、Agentが動いているRepository、Network Interface、警告の一覧を専用画面で示します。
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

### Desktop monitor (experimental)

`aye desktop` displays a translucent, click-through summary at the top right
of a Wayland desktop with `zwlr_layer_shell_v1`. `aye desktop --backend gnome`
publishes the same dashboard for the experimental GNOME Shell 50 extension.
Both use the `desktop` feature and the Cairo and Pango development libraries.

```bash
cargo build --release --locked --features desktop
./target/release/aye desktop
```

Use `desktop --with-tui` to open both views from one terminal and share
collection. Press `Ctrl+C` to stop a foreground desktop monitor. See the
[desktop monitor guide](docs/desktop-monitor.md) for compatibility, settings,
[GNOME installation and removal](docs/desktop-monitor.md#try-the-gnome-50-extension),
autostart, and validation results.

## TUI controls

| Key | Action |
| --- | --- |
| `1`–`8` | Select Overview, System Info, Resource Usage, AI Agents, LLMs, Services, Projects, or Network & Alerts |
| `Tab` / `Shift+Tab`, `→` / `←`, `l` / `h` | Switch to the next or previous screen |
| `↑` / `↓`, `j` / `k` | Select a row or scroll the current page |
| `Enter` | Follow the selected Overview row, expand or collapse an agent container, or open the selected item's details in AI Agents, Services, Projects, and Network & Alerts |
| `s` | Change sort order in AI Agents, Services, Projects, or the Alerts view |
| `/` | Filter AI Agents, Services, or Alerts; each screen keeps its own filter |
| `v` | Cycle Agent, Process, Project, Worktree, and Container views, or switch between Interfaces and Alerts |
| `Esc` | Close details and return to the selected row, or return to Overview from a list |
| `q` / `Ctrl+C` | Quit |

While entering a filter, use `Enter` to apply it or `Esc` to clear it. Use `Ctrl+C` to quit from filter input. Selection follows the same item if updates or sorting move it; if the item disappears, selection moves to a nearby row.

### Responsive layout

- **Compact (under 120 columns or short windows):** lists prioritize essential columns. Select a row and press `Enter` to scroll its full details. System Info and Resource Usage use `↑` / `↓` to reach sections below the viewport.
- **Standard (120+ columns with enough height):** AI Agents, Services, Projects, and Network & Alerts show details beside the list. Overview aligns resource, activity, and alert panels on a shared four-column grid; System Info pairs related sections.
- **Wide (160+ columns):** more room is allocated to names, context, and details. Projects shows worktrees and agents for the selected repository; Interfaces also shows active warnings alongside the interface list.

Tabs use short names below 97 columns. Below 64, the title identifies the current screen. A terminal smaller than 24×6 shows `Terminal too small`. LLMs prioritizes the selected model when height is limited. The bottom line shows the highest-priority active warning; use `8`, `v`, select a warning, and press `Enter` for the full evidence.

## Services, Projects, and Network & Alerts

**Services** starts at `Filter: All`, sorted by name with running containers first. The summary keeps running, stopped, and unhealthy counts visible. Use `/` and type `stopped` to show exited, created, and dead containers; clear the filter with `/` and `Esc`. Sort by name, state, health, or Compose project, or filter by those fields. Select a container to see its name, image, state, ID, status or uptime, health, and Compose project and service. Health comes from the Docker status suffix, or is `unknown` when Docker does not report it. The list contains at most 1000 containers; a failed Docker observation is shown with its reason. **systemd services are not collected.**

**Projects** groups live agents by verified repository identity, so repositories with identical names stay separate. Counts cover repositories and worktrees with observed agents. Unknown agents are grouped separately and do not count toward any repository. A total with missing inputs is unavailable; RSS may count shared memory more than once. Details show branches or detached HEAD, worktrees, agent observations, and warnings. AI Agents also has Project and Worktree views for verified groups; unverified agents appear separately in those views. Container names in AI Agents use existing observations with a matching ID; otherwise the short ID is shown. No Git command is run.

**Network & Alerts** lists physical interfaces first. RX/TX charts show physical totals once per view; selected-interface details show its current rates and its cumulative Errors and Drops. In short terminals the charts are available in interface details. Speed and Duplex are only read from physical wired links that are up; other links show `n/a`. Use `v` for the filterable Alerts list, which includes Active, Unknown, and Resolved notices. Details include severity, target, measured value, threshold, evidence, and first and last observation times. There are no alert actions or network probes.

## 警告

警告は収集時に一度だけ判定し、画面ごとに判定し直しません。最下部の行とOverviewの警告欄に出るのは、**ActiveのWARNとCRIT**だけです。INFO、Unknown、ResolvedはNetwork & AlertsのAlertsで確認します。

| 種類 | 条件 |
| --- | --- |
| ストレージ容量 | 80%以上でWARN、90%以上でCRIT |
| inode | 85%以上でWARN、95%以上でCRIT。利用可能なinodeが0なら `Inodes exhausted`(CRIT) |
| CPU Package温度 | センサーの `high`(無ければ `critical − 10°C`)以上でWARN、`critical` 以上でCRIT |
| CPU高負荷 | 1コアの90%以上が5分間続くとWARN |
| 作業ディレクトリのパスが見つからない(削除は未確認) | WARN |
| 長時間・高CPUのAgent候補(削除未確認) | 下記(WARN) |

長時間・高CPUのAgent候補(画面の表示は `Stale agent`)は、対応するAgentのうち、次のすべてを満たすものに出します。

1. 稼働時間が24時間以上。
2. Ayeが1コアの90%以上を120秒間続けて観測した、または生存期間の平均CPUが50%以上。
3. 親プロセスがPID 1(PPIDが1)。
4. 制御端末が無い。

これは `/proc/<pid>/stat` などの観測だけに基づく候補で、**実行ファイルや作業ディレクトリが削除されたこと、プロセスが孤児化・故障していること、停止すべきことは示しません。** 意図してデタッチした常駐Agentも候補になり得ます。反対に、`systemd --user` などのsubreaperに引き取られた孤児はPPIDが1にならないため、候補になりません。PPIDが1で制御端末が無いだけでは何も出しません。根拠では「生存期間の平均」と「Ayeが観測した継続時間」を分けて示し、Ayeの起動前から続いていたとは述べません。手動で確認してください。**Ayeはプロセスの停止や修復を自動で行いません。**

観測できなくなった警告はUnknownになり、条件が解消したことを新しい観測で確かめた場合だけResolvedになります。温度警告は、しきい値を読めなくなった場合(`high` だけを失って `critical` が残る場合を含む)は解消とみなさず、発火時の基準を下回る温度と有効なしきい値がそろった場合だけResolvedになります。PIDが再利用されても、以前の警告は引き継ぎません。しきい値の変更には対応していません。PSIによる警告はありません。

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
| コンテナ(停止中を含む) | Dockerの `GET /containers/json?all=1` | 10秒 |
| ロード済みモデル | Ollamaの `GET /api/ps` | 10秒 |

- `OLLAMA_HOST` がループバックを指すときはそこへ、それ以外は `127.0.0.1:11434` へ接続します。受け付けるのは `[http://]ホスト[:ポート]` の形式(末尾の `/` は可)で、ホストは `localhost` かループバックのIPアドレスです。`https://` には対応していません。`https://`、大文字の `HTTP://`、パス付きの値は解釈せず、ポートの指定も無視して `127.0.0.1:11434` へ接続します。
- Dockerへは一覧の取得1回だけを行います。停止中のコンテナも返りますが、読むのはID、名前、Image、State、Status、Composeのproject/serviceのラベルだけです。環境変数、ログ、ほかのラベルは読まず、コンテナの操作もしません。Dockerソケットへのアクセス権はroot相当の強い権限なので、付与は慎重にしてください。CLI JSONのコンテナ名は従来どおり稼働中のものだけです。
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

TUIの最下部の `!` で始まる行は、最も重大なActiveの警告です(「警告」の節を参照)。PCが混んでいるときなどに一度でもCPUが90%を下回ると、継続時間を数え直します。高CPUの警告が出るのは、観測を続けるTUIだけです。短時間で終わる `aye status` には、従来どおり作業ディレクトリの削除の警告だけが出ます。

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
- AgentのCPU使用率は1コアを100%とします。一覧の値には、Agentが起動した子プロセスの消費は含みません(詳細のTree totalを参照)。
- RSSはプロセス間で共有するメモリを重複して数えます。合計は目安です。
- Ollamaからはロード済みかどうかしか分かりません。推論中かどうかは常に `Unknown` です。
- クラウドLLMの観測には対応していません。

## ストレージ、inode、tmpfs

- inodeの使用数は `f_files − f_ffree`、使用率は `used / (used + f_favail) × 100` です。総inode数が0のファイルシステム(btrfsなど)は `Unsupported` とし、0%にはしません。容量とinodeは別々に扱い、片方が取れなくてももう片方を示します。
- Resource Usageの `Filesystems & Inodes` には、ローカルのファイルシステムと、見えていて安全と確認できたtmpfs(最大64)を表示します。同じデバイス(major:minor)のbind mountは最初のパスにまとめます。リモート、未確認、automountの下のマウントは測りません。
- STATEの `OK` は、容量とinodeの両方を測れて警告が無い場合だけです。
- **tmpfsのサイズは上限であり、予約されたRAMではありません。** ディスクやメモリの合計には足しません。ramfsはtmpfsとして扱いません。

## Agentのプロセスツリー

AI Agentsの詳細には、実行ファイルと作業ディレクトリの状態(Present、Deleted、Unknown)、子孫プロセス、Agent自身と子孫を合わせたCPU／RSSを示します。子孫はコマンド名だけを読み、引数は読みません。入れ子のAgentの子孫は、内側のAgentに含めます。深さ16、256件で打ち切り、打ち切りや読めないプロセスがある場合は合計を出しません。**実行ファイルと作業ディレクトリの削除は確定できません。** 末尾の ` (deleted)` は実在する名前にも含まれ得て、区別するには実体を調べる必要がありますが、その前に実体がローカルのファイルシステムにあると確かめる手段がないためです。接尾辞のあるものや読めないものは `Unknown`、それ以外は `Present` です。AI Agentsの `Deleted` というProject表示と `aye status` の `cwd deleted` は、作業ディレクトリのパスが見つからないことに基づく従来の表示で、削除を確認したものではありません。警告の一覧では「削除未確認」と示します。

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
- 温度警告は、センサーが公開するしきい値だけを使います(「警告」の節を参照)。`high` も `critical` も無いセンサーは警告しません。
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

### 未対応と未検証

- 未対応: systemdのサービス、コンテナのCPU／メモリ／ネットワーク／Block I/Oと再起動回数、PSIによる警告、しきい値の設定変更。
- 実端末の確認: 上記と同じ1台のtmuxで、80×24、120×40、160×50の全8画面を開き、終了後に端末設定が戻ることを確かめました。詳細画面の操作は80×24で確かめています。
- 性能(公開前の削除判定の修正より前のバイナリで測定し、修正後は測り直していません): Phase 2Eの変更前後を同時に180秒動かした比較(120×40、約810〜830プロセス、26 Agent、コンテナ41)では、平均CPUが1コアの1.77%と1.68%で、差は測定の揺れの範囲とみなしています。平均RSSは5,508 KiBから6,964 KiBへ増えました。Docker APIの呼び出し回数は同じで、subprocessは起動しません。`statvfs` はtmpfsを含む分だけ増えます。画面切り替えの応答時間は数値で測っていません。
- 未検証: tmux以外の端末ソフト、MSRV 1.88でのビルド、hidepidや他ユーザーのプロセスがある実機。長時間・高CPUのAgent候補とinode枯渇は、実機で再現せず見本データのテストだけです。

設計は[設計書](docs/superpowers/specs/2026-12-30-aye-tui-mvp-design.md)を参照してください。

## ライセンス

[MIT](LICENSE)
