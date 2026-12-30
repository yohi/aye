# Aye TUI MVP Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** PCのリソースとAI Agent・ローカルLLMの状況を1画面で見られる、常駐向けのTUIと同じデータを出すCLI/JSONを作る。

**Architecture:** 収集元ごとのスレッドが `Store` に結果を書き、TUIとCLIは `Store::snapshot()` だけを読む。値はすべて `Observed<T>` に包み、取得状態を保持する。1クレートで、`src/lib.rs` に本体、`src/main.rs` に薄い入口を置く。

**Tech Stack:** Rust 2024 edition、ratatui 0.30(crosstermは再エクスポートを使用)、clap 4、serde 1、serde_json 1、rustix 1、signal-hook 0.4、chrono 0.4、unicode-width 0.2。開発時のみ tempfile 3。

**Spec:** `docs/superpowers/specs/2026-12-30-aye-tui-mvp-design.md`

## Global Constraints

- Linuxの一般ユーザー権限で動く。監視対象には読み取りしか行わない。推論リクエストを発行しない。
- 接続先はループバックのOllamaとUnixソケットのDockerだけ。HTTPのタイムアウトは全体で2秒。
- 引数、環境変数、Prompt、Tokenを表示・保存・送信しない。
- 更新間隔はリソース・Agentが2秒、Ollama・Dockerが10秒。
- 未計測や失敗を0として表示しない。画面の文言は英語。
- 依存は上記に限る。tokio、sysinfo、HTTPクライアントは入れない。
- 絶対パスや個人のプロジェクト名をコードや見本ファイルに書かない。
- 作業は `docs/aye-tui-mvp-design` から切った `feat/tui-mvp` で行い、`master` に直接コミットしない。コミットは日本語のConventional Commits。
- 各コミット前に `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` を通す。

## Review Focus

1. 収集スレッドがpanicした: 端末表示を壊さず、その収集元だけ `unavailable` になり、次の周期で再開する(Task 5)。
2. PCがスリープから復帰した: 空白時間を「高CPUが5分継続」に数えず、グラフの該当区間は空白にする(Task 5)。
3. 作業ディレクトリ名やコンテナ名に制御文字・全角文字・長い名前が含まれる: 端末を乱さず、桁が揃う(Task 5、7)。
4. 選択中のAgentが終了して一覧が縮んだ: panicせず、選択が範囲内に収まる(Task 7)。
5. 出力がパイプで閉じられた、または端末でない場所でTUIを起動した: 前者は静かに終了し、後者は説明を出して終了コード1になる(Task 6)。

## File Structure

| ファイル | 役割 |
| --- | --- |
| `src/model.rs` | `Observed`、`Snapshot` と、その構成要素 |
| `src/collect/mod.rs` | `Roots`、`Failure`、io::Errorの分類 |
| `src/collect/resources.rs` | CPU、メモリ、Load、システム情報 |
| `src/collect/storage.rs` / `gpu.rs` | マウント容量 / GPU |
| `src/collect/agents.rs` | 検出ルール、Agent一覧、プロジェクト名、コンテナID |
| `src/collect/http.rs` / `docker.rs` / `ollama.rs` | 最小HTTP / コンテナ名 / ロード済みモデル |
| `src/history.rs` / `src/alerts.rs` | 10秒単位の推移 / 警告判定 |
| `src/store.rs` | 共有状態と収集スレッド |
| `src/view.rs` | 行のまとめ、並べ替え、書式(TUIとCLIで共用) |
| `src/cli.rs` | 引数、テキスト・JSON出力、doctor |
| `src/tui/{mod,app,overview,screens,widgets}.rs` | 端末とイベント / 操作状態 / Overview / 他4画面 / タイルとグラフ |
| `tests/support/mod.rs` | 偽の `/proc`・`/sys` と偽サーバーを作る補助 |

---

### Task 1: プロジェクト土台と値の状態

**Files:** Create `Cargo.toml`, `Cargo.lock`, `.gitignore`(`/target`), `src/lib.rs`, `src/main.rs`, `src/model.rs`, `src/collect/mod.rs`(`Failure` のみ)。テストは `src/model.rs` 内。

**Interfaces — Produces:**

```rust
pub enum Status { Ok, Pending, Stale, Unavailable, Unsupported, Unknown } // JSONはsnake_case
pub enum Failure { Definite(String), Transient(String), Unsupported(String) }
pub struct Observed<T> {
    pub value: Option<T>, pub status: Status, pub source: String,
    pub observed_at_ms: Option<u64>, // UNIX時刻(ms)
    pub reason: Option<String>,
}
impl<T: Clone> Observed<T> {
    pub fn pending(source: &str) -> Self;
    pub fn unknown(source: &str, reason: &str) -> Self;
    pub fn unsupported(source: &str, reason: &str) -> Self;
    pub fn unavailable(source: &str, reason: &str) -> Self;
    pub fn ok(value: T, source: &str, now_ms: u64) -> Self;
    pub fn update(&mut self, result: Result<T, Failure>, now_ms: u64);
    pub fn aged(&self, now_ms: u64, interval_ms: u64) -> Self;
}
```

`update` は、成功なら `Ok`、`Definite` なら値を消して `Unavailable`、`Transient` なら値と状態を残して `reason` だけ更新(値が一度も無ければ `Unavailable`)、`Unsupported` なら値を消して `Unsupported` とする。`aged` は `Ok` の値だけを対象に、経過が間隔の3倍を超えたら `Stale`、300,000msを超えたら値を消して `Unavailable` とする。

- [ ] **Step 1: 失敗するテストを書く**

```rust
#[test] fn transient_failure_keeps_value_until_it_ages_out() {
    let mut o = Observed::ok(7, "ollama", 0);
    o.update(Err(Failure::Transient("timeout".into())), 10_000);
    assert_eq!(o.reason.as_deref(), Some("timeout"));
    assert_eq!(o.aged(30_000, 10_000).status, Status::Ok);
    let s = o.aged(30_001, 10_000);
    assert_eq!((s.status, s.value), (Status::Stale, Some(7)));
    let u = o.aged(300_001, 10_000);
    assert_eq!((u.status, u.value), (Status::Unavailable, None));
}
#[test] fn definite_failure_drops_value_at_once() {
    let mut o = Observed::ok(7, "ollama", 0);
    o.update(Err(Failure::Definite("connection refused".into())), 1);
    assert_eq!((o.status, o.value), (Status::Unavailable, None));
}
#[test] fn pending_never_ages_and_serializes_as_null() {
    let o = Observed::<f64>::pending("proc").aged(u64::MAX, 1);
    let j = serde_json::to_value(&o).unwrap();
    assert_eq!(j["status"], "pending");
    assert!(j["value"].is_null());
}
#[test] fn recovery_clears_the_reason() {
    let mut o = Observed::<i32>::unavailable("ollama", "refused");
    o.update(Ok(1), 5);
    assert_eq!((o.status, o.value, o.reason), (Status::Ok, Some(1), None));
}
```

- [ ] **Step 2:** `cargo test model` を実行し、型が無いためコンパイルに失敗することを確認する。
- [ ] **Step 3:** 上記の型とメソッドを実装する。経過時間は `saturating_sub` で求める。
- [ ] **Step 4:** `cargo test model` で4件が通ることを確認する。
- [ ] **Step 5:** `feat: 観測値の状態モデルを追加` でコミットする。

---

### Task 2: リソースとシステム情報の収集

**Files:** Create `src/collect/{resources,storage,gpu}.rs`, `tests/support/mod.rs`, `tests/resources.rs`。Modify `src/collect/mod.rs`, `src/model.rs`。

**Interfaces — Consumes:** `Failure`、`Observed`。 **Produces:**

```rust
#[derive(Clone)] pub struct Roots { pub proc: PathBuf, pub sys: PathBuf, pub etc: PathBuf, pub home: Option<PathBuf> }
impl Roots { pub fn system() -> Self }          // /proc, /sys, /etc, $HOME
pub fn classify(e: &std::io::Error) -> Failure; // タイムアウト・中断・切断はTransient、他はDefinite

pub struct Memory { pub total: u64, pub used: u64, pub swap_total: u64, pub swap_used: u64 } // bytes
pub struct Filesystem { pub mount: String, pub fs_type: String, pub total: u64, pub used: u64, pub percent: f64 }
pub struct Gpu { pub name: String, pub driver: Option<String>, pub usage_percent: Observed<f64> }
pub struct Host { pub os: String, pub kernel: String, pub hostname: String, pub cpu_model: String, pub cpu_count: usize }

pub struct CpuTimes { pub total: u64, pub idle: u64 }
pub fn read_cpu_times(r: &Roots) -> Result<CpuTimes, Failure>;
pub fn cpu_percent(prev: &CpuTimes, cur: &CpuTimes) -> Option<f64>;
pub fn read_memory(r: &Roots) -> Result<Memory, Failure>;
pub fn read_load(r: &Roots) -> Result<[f64; 3], Failure>;
pub fn read_uptime(r: &Roots) -> Result<f64, Failure>;
pub fn read_host(r: &Roots) -> Result<Host, Failure>;
pub struct Mount { pub mount: PathBuf, pub fs_type: String, pub remote: bool }
pub fn list_mounts(r: &Roots) -> Result<Vec<Mount>, Failure>;
pub fn read_filesystem(m: &Mount) -> Result<Filesystem, Failure>;
pub fn read_gpus(r: &Roots, now_ms: u64) -> Result<Vec<Gpu>, Failure>;
```

決めておくこと:

- CPUの合計は `/proc/stat` の先頭8項目(guestはuserに含まれるため足さない)、アイドルは `idle + iowait`。差分が0以下なら `None`。
- マウントは許可リスト方式。ローカルは `ext2 ext3 ext4 xfs btrfs zfs f2fs vfat exfat ntfs ntfs3 fuseblk`、リモートは `nfs nfs4 cifs smb3 ceph 9p fuse.sshfs`。`major:minor` が同じものは最初の1件だけ残す。`mountinfo` の `\040` などの8進表記を戻す。
- 使用率は `df` と同じく `used / (used + available)`。
- GPUは `card<数字>` だけを見る。ベンダーは `0x8086` Intel、`0x1002` AMD、`0x10de` NVIDIA、その他はID表記。名前はベンダー名とドライバを `Intel (i915)` の形で出す。AMDで `gpu_busy_percent` が読めれば値、それ以外は `Unsupported`。GPUが0件なら `Definite("no GPU detected")`。

- [ ] **Step 1:** `tests/support/mod.rs` に `FakeRoot` を作る。`new()`、`write(rel: &str, body: &str)`、`symlink(rel: &str, target: &str)`、`roots() -> Roots` を持ち、`tempfile::TempDir` 配下に `proc`・`sys`・`etc`・`home` を置く。
- [ ] **Step 2: 失敗するテストを書く**

```rust
#[test] fn cpu_uses_delta_and_does_not_double_count_guest() {
    let f = FakeRoot::new();
    f.write("proc/stat", "cpu 100 0 100 700 100 0 0 0 50 0\n");
    let a = read_cpu_times(&f.roots()).unwrap();
    assert_eq!((a.total, a.idle), (1000, 800));
    let b = CpuTimes { total: 1100, idle: 875 };
    assert_eq!(cpu_percent(&a, &b), Some(25.0));
    assert_eq!(cpu_percent(&a, &a), None);
}
#[test] fn memory_is_total_minus_available() {
    let f = FakeRoot::new();
    f.write("proc/meminfo", "MemTotal: 1000 kB\nMemFree: 1 kB\nMemAvailable: 400 kB\nSwapTotal: 10 kB\nSwapFree: 4 kB\n");
    let m = read_memory(&f.roots()).unwrap();
    assert_eq!((m.total, m.used, m.swap_used), (1_024_000, 614_400, 6_144));
}
#[test] fn mounts_skip_virtual_and_duplicates_and_mark_remote() {
    let f = FakeRoot::new();
    f.write("proc/self/mountinfo", "\
1 0 8:1 / / rw - ext4 /dev/a rw
2 1 0:5 / /proc rw - proc proc rw
3 1 8:1 /x /bind rw - ext4 /dev/a rw
4 1 7:1 / /snap/x ro - squashfs /dev/loop1 ro
5 1 0:9 / /mnt/my\\040nas rw shared:1 - nfs4 h:/e rw
");
    let m = list_mounts(&f.roots()).unwrap();
    let got: Vec<_> = m.iter().map(|m| (m.mount.to_str().unwrap(), m.remote)).collect();
    assert_eq!(got, [("/", false), ("/mnt/my nas", true)]);
}
#[test] fn intel_gpu_usage_is_unsupported_and_amd_is_read() {
    let f = FakeRoot::new();
    f.write("sys/class/drm/card1/device/vendor", "0x8086\n");
    f.write("sys/class/drm/card1/device/uevent", "DRIVER=i915\n");
    f.write("sys/class/drm/card1-DP-1/status", "connected\n");
    f.write("sys/class/drm/card2/device/vendor", "0x1002\n");
    f.write("sys/class/drm/card2/device/uevent", "DRIVER=amdgpu\n");
    f.write("sys/class/drm/card2/device/gpu_busy_percent", "37\n");
    let g = read_gpus(&f.roots(), 1).unwrap();
    assert_eq!(g.len(), 2);
    assert_eq!((g[0].name.as_str(), g[0].usage_percent.status), ("Intel (i915)", Status::Unsupported));
    assert_eq!(g[1].usage_percent.value, Some(37.0));
}
#[test] fn broken_files_are_failures_not_zero() {
    let f = FakeRoot::new();
    f.write("proc/stat", "garbage");
    assert!(read_cpu_times(&f.roots()).is_err());
    assert!(read_memory(&f.roots()).is_err());
}
```

- [ ] **Step 3:** `cargo test --test resources` が失敗することを確認する。
- [ ] **Step 4:** 上記の関数を実装する。容量は `rustix::fs::statvfs`、kernelとhostnameは `/proc/sys/kernel/{osrelease,hostname}`、OS名は `etc/os-release` の `PRETTY_NAME` から取る。
- [ ] **Step 5:** `cargo test --test resources` で5件が通ることを確認する。
- [ ] **Step 6:** `feat: リソースとシステム情報の収集を追加` でコミットする。

---

### Task 3: AI Agentの検出

**Files:** Create `src/collect/agents.rs`, `tests/agents.rs`。Modify `src/model.rs`。

**Interfaces — Consumes:** `Roots`、`Observed`、`Failure`、`FakeRoot`。 **Produces:**

```rust
pub enum AgentKind { Opencode, Claude, Codex, Antigravity } // 表示とJSONは opencode / claude / codex / antigravity
pub enum Project { Repo(String), Dir(String), Home, Deleted } // JSONは {"kind","name"}
pub struct Agent {
    pub kind: AgentKind, pub pid: u32, pub ppid: u32, pub start_ticks: u64,
    pub cpu_percent: Observed<f64>, pub rss_bytes: Observed<u64>, pub elapsed_secs: Observed<u64>,
    pub project: Observed<Project>, pub container_id: Option<String>, // 64桁のID
    pub activity: Observed<String>, // 常にUnknown
}
pub struct AgentList { pub agents: Vec<Agent>, pub zombies: usize }
pub struct AgentScanner { /* 前回のCPU時間を (pid, start_ticks) ごとに持つ */ }
impl AgentScanner {
    pub fn new(roots: Roots) -> Self;
    pub fn scan(&mut self, now_ms: u64, mono: std::time::Duration) -> Result<AgentList, Failure>;
}
pub fn container_id(cgroup: &str) -> Option<String>;
```

検出ルール(完全一致。`comm` または実行ファイル名と照合):

| kind | 実行ファイル名 | スクリプト名 |
| --- | --- | --- |
| opencode | `opencode` `opencode.exe` `opencode2` `opencode2.exe` | `opencode` |
| claude | `claude` `claude.exe` | `claude` |
| codex | `codex` | `codex` `codex.js` |
| antigravity | `agy` | なし |

決めておくこと:

- 実行ファイル名が `node` `bun` `deno`、または読めずに `comm` が `node` `node-MainThread` `bun` の場合だけ `cmdline` を読む。argv[0]の次にある `-` で始まらない最初の引数のファイル名を照合し、関数は `Option<AgentKind>` だけを返す。`environ` は開かない。
- スクリプト名で判定したプロセスは、直接の子に実行ファイル名で判定した同じkindの生存プロセスがあれば除く。それ以外は除かない。
- `stat` は最後の `)` より後ろを項目に分ける。状態 `Z` と `X` は `zombies` に数え、一覧に入れない。
- 途中で消えたプロセス(NotFound、ESRCH)は黙って飛ばす。`/proc` 自体が読めないときだけ `Err`。
- CPUは `(utime + stime)の差 / CLK_TCK / 経過秒 × 100`。経過は引数 `mono` の差を使う。初回は `Pending`。
- `cwd` の末尾が ` (deleted)` で、その名前の実体が無ければ `Deleted`。コンテナ内なら、ホストのパスを一切たどらず `Dir(末尾の名前)`。ホスト側は、ホームなら `Home`、それ以外は `.git`(ファイルも可)を持つ最も近い祖先の名前を `Repo`、無ければ `Dir`。見つかった祖先がホームなら `Home`。読めなければ `Unavailable`。
- `container_id` は、最も外側にある `docker-<64桁hex>.scope` または `docker/<64桁hex>` を採る。

- [ ] **Step 1:** `FakeRoot` に `proc_entry(ProcSpec)` を足す。`ProcSpec { pid, ppid, comm, state, ticks, start, rss_pages, exe, cwd, cmdline, cgroup }` は `Default` を持ち、`stat`・`cmdline`・`cgroup` を書き、`exe`・`cwd` をシンボリックリンクにする。`proc/uptime` は `new()` で `1000.00 0.00` とする。
- [ ] **Step 2: 失敗するテストを書く。** `ProcSpec` の組み立ては省略形で示す。

```rust
#[test] fn detects_each_agent_and_ignores_helpers() {
    // exe: opencode, claude.exe, codex, agy, opencode-pty, zsh
    assert_eq!(kinds(&list), [Opencode, Claude, Codex, Antigravity]);
}
#[test] fn node_wrapper_is_dropped_only_when_native_child_exists() {
    // 10: exe=node cmdline="node\0--x=1\0/a/bin/codex\0", 11: ppid=10 exe=codex
    // 20: exe=node cmdline="node\0/a/bin/claude\0" (子なし)
    // 30: exe=opencode, 31: ppid=30 exe=opencode
    assert_eq!(pids(&list), [11, 20, 30, 31]);
}
#[test] fn zombies_are_counted_separately() {
    // 1: opencode S, 2: opencode Z(exe・cwdなし)
    assert_eq!((list.agents.len(), list.zombies), (1, 1));
}
#[test] fn cpu_is_pending_then_measured_and_resets_on_pid_reuse() {
    // CLK_TCK分だけticksを増やし、1秒後に再計測
    assert_eq!(first.agents[0].cpu_percent.status, Status::Pending);
    assert_eq!(second.agents[0].cpu_percent.value, Some(100.0));
    // 同じpidでstartを変更して3回目
    assert_eq!(third.agents[0].cpu_percent.status, Status::Pending);
}
#[test] fn comm_with_spaces_and_parens_is_parsed() {
    // comm = "a) S 1 (b", exe=claude, ppid=42
    assert_eq!(list.agents[0].ppid, 42);
}
#[test] fn project_resolution() {
    // home/w/app/.git があり cwd=home/w/app/src -> Repo("app")
    // home/plain -> Dir("plain"), home -> Home, "/gone (deleted)" -> Deleted
    // コンテナ内 cwd=home/w/app/src -> Dir("src")
}
#[test] fn container_id_from_cgroup() {
    let id = "a".repeat(64);
    assert_eq!(container_id(&format!("0::/user.slice/docker-{id}.scope/init")), Some(id.clone()));
    assert_eq!(container_id(&format!("5:cpu:/docker/{id}\n")), Some(id));
    assert_eq!(container_id("0::/user.slice/app.scope"), None);
}
#[test] fn secrets_in_arguments_never_reach_the_model() {
    // cmdline="node\0/a/bin/claude\0--key=SENTINEL_SECRET\0", environにも同じ文字列
    assert!(!serde_json::to_string(&list).unwrap().contains("SENTINEL_SECRET"));
}
```

- [ ] **Step 3:** `cargo test --test agents` が失敗することを確認する。
- [ ] **Step 4:** 上記の型と関数を実装する。検出ルールは `const RULES: &[Rule]` の表にまとめる。`CLK_TCK` とページサイズは `rustix::param` から取る。
- [ ] **Step 5:** `cargo test --test agents` で8件が通ることを確認する。
- [ ] **Step 6:** `feat: AI Agentの検出を追加` でコミットする。

---

### Task 4: OllamaとDockerの読み取り

**Files:** Create `src/collect/{http,docker,ollama}.rs`, `tests/http_sources.rs`。Modify `src/model.rs`, `tests/support/mod.rs`。

**Interfaces — Consumes:** `Failure`、`classify`。 **Produces:**

```rust
pub enum Endpoint { Tcp(SocketAddr), Unix(PathBuf) }
pub fn get(ep: &Endpoint, path: &str, timeout: Duration) -> Result<Vec<u8>, Failure>;

pub fn docker_endpoint(docker_host: Option<&str>, xdg_runtime_dir: Option<&str>) -> Result<Endpoint, Failure>;
pub fn read_container_names(ep: &Endpoint, timeout: Duration) -> Result<BTreeMap<String, String>, Failure>; // ID -> 名前(先頭の/を除く)

pub enum Placement { Cpu, Gpu, Mixed { gpu_percent: u8 } }
pub struct LoadedModel {
    pub name: String, pub quantization: Option<String>, pub context_length: Option<u64>,
    pub size_bytes: Option<u64>, pub vram_bytes: Option<u64>, pub placement: Option<Placement>,
    pub activity: Observed<String>, // 常にUnknown
}
pub fn ollama_endpoint(ollama_host: Option<&str>) -> Endpoint;
pub fn read_loaded_models(ep: &Endpoint, timeout: Duration) -> Result<Vec<LoadedModel>, Failure>;
```

決めておくこと:

- `get` は `HTTP/1.0` の `GET` と `Connection: close` を送り、終端まで読む。`timeout` は接続から読み終わりまでの合計で、少しずつ届く応答でも延長しない。本文は8MiBまで。
- 200以外は、5xxが `Transient`、他は `Definite`。JSONが壊れていれば `Definite`。理由の文には応答本文を入れない。
- Docker応答は `Id` と `Names` だけを持つ構造体で受ける。
- `DOCKER_HOST` が `unix://` 以外なら `Failure::Unsupported("only unix:// is supported")`。未設定なら `$XDG_RUNTIME_DIR/docker.sock`、無ければ `/var/run/docker.sock`。
- `OLLAMA_HOST` は `http://` の有無とポートの省略(11434)を許し、`localhost` は `127.0.0.1` とみなす。ループバック以外、`https://`、解釈できない値は `127.0.0.1:11434`。

- [ ] **Step 1:** `tests/support/mod.rs` に `serve_once(response: Vec<u8>, delay: Duration) -> SocketAddr` と、Unixソケット版の `serve_once_unix(path, response)` を足す。
- [ ] **Step 2: 失敗するテストを書く**

```rust
#[test] fn ollama_models_report_placement_and_unknown_activity() {
    // size=100,size_vram=0 / 100,100 / 100,25
    assert_eq!(placements, [Placement::Cpu, Placement::Gpu, Placement::Mixed { gpu_percent: 25 }]);
    assert!(models.iter().all(|m| m.activity.status == Status::Unknown));
}
#[test] fn empty_ollama_is_ok_but_refused_is_definite() {
    // {"models":[]} -> Ok(vec![])、閉じたポート -> Err(Definite)
}
#[test] fn slow_server_times_out_as_transient() {
    // 応答を1秒遅らせ、timeout=100ms。500ms以内にErr(Transient)
}
#[test] fn dripping_server_cannot_extend_the_deadline() {
    // 50msごとに1バイト送るサーバー、timeout=200ms。600ms以内にErr(Transient)
}
#[test] fn http_errors_and_bad_json() {
    // 503 -> Transient、404 -> Definite、200で本文"{" -> Definite
}
#[test] fn docker_names_only() {
    // Command:"SENTINEL_SECRET" を含む応答 -> {"aaa…": "lab-g"}、SENTINEL_SECRETを含まない
}
#[test] fn endpoints() {
    // ollama: None, "0.0.0.0:9", "http://192.0.2.1:1", "https://127.0.0.1:1" -> 127.0.0.1:11434
    // ollama: "localhost:9", "http://127.0.0.1:9/" -> 127.0.0.1:9、"[::1]:9" -> [::1]:9
    // docker: "tcp://192.0.2.1:2375" -> Err(Unsupported)、"unix:///a/b.sock" -> Unix("/a/b.sock")
}
```

- [ ] **Step 3:** `cargo test --test http_sources` が失敗することを確認する。
- [ ] **Step 4:** 実装する。読み取りのたびに残り時間を `set_read_timeout` に設定する。
- [ ] **Step 5:** `cargo test --test http_sources` で7件が通ることを確認する。
- [ ] **Step 6:** `feat: Ollamaとコンテナ名の取得を追加` でコミットする。

---

### Task 5: 共有状態、推移、警告、行のまとめ

**Files:** Create `src/{history,alerts,store,view}.rs`, `tests/store.rs`。テストは各ファイル内と `tests/store.rs`。Modify `src/model.rs`。

**Interfaces — Consumes:** Task 1〜4の公開関数。 **Produces:**

```rust
pub struct Snapshot {
    pub schema_version: u32, // 1
    pub taken_at_ms: u64,
    pub host: Observed<Host>, pub uptime_secs: Observed<f64>,
    pub cpu_percent: Observed<f64>, pub memory: Observed<Memory>, pub load: Observed<[f64; 3]>,
    pub filesystems: Observed<Vec<Filesystem>>, pub remote_filesystems: Observed<Vec<Filesystem>>,
    pub gpus: Observed<Vec<Gpu>>,
    pub agents: Observed<AgentList>, pub container_names: Observed<BTreeMap<String, String>>,
    pub ollama: Observed<Vec<LoadedModel>>, pub cloud_llm: Observed<String>, // 常にUnsupported
    pub alerts: Vec<Alert>,
}

pub struct Series { /* 10秒ごとの平均、最大600区間 */ }
impl Series {
    pub fn push(&mut self, now_ms: u64, value: Option<f64>);
    pub fn last(&self, now_ms: u64, n: usize) -> Vec<Option<f64>>; // 古い順、常にn件、右端が現在の区間
}
#[derive(Clone)] pub struct History { pub cpu: Series, pub memory: Series } // memoryは使用率(%)

pub struct Alert { pub kind: AgentKind, pub pid: u32, pub sustained_cpu: Option<f64>, pub cwd_deleted: bool }
pub struct CpuWatch;
impl CpuWatch {
    pub fn observe(&mut self, agents: &[Agent], now_ms: u64);
    pub fn alerts(&self, agents: &[Agent], now_ms: u64) -> Vec<Alert>; // 重い順
}

pub struct Config { pub roots: Roots, pub docker: Result<Endpoint, Failure>, pub ollama: Endpoint,
    pub fast: Duration, pub slow: Duration, pub http_timeout: Duration }
impl Config { pub fn from_env() -> Self } // 2秒、10秒、2秒
pub struct Store;
impl Store {
    pub fn start(config: Config) -> Arc<Store>;
    pub fn snapshot(&self) -> Snapshot;      // agedを適用済み
    pub fn history(&self) -> History;
    pub fn wait_ready(&self, deadline: Duration); // fast系2回・他1回の完了、または期限まで待つ
}

pub enum Row<'a> {
    Agent(&'a Agent),
    Container { id: &'a str, label: String, agents: Vec<&'a Agent>, cpu: Observed<f64>, rss: Observed<u64> },
}
pub fn agent_rows(s: &Snapshot) -> Vec<Row<'_>>;
pub fn fmt_bytes(n: u64) -> String;      // 1.1G, 229M
pub fn fmt_duration(secs: u64) -> String; // 28s, 36m, 1h, 62d
pub fn short<T>(o: &Observed<T>, f: impl Fn(&T) -> String) -> String;
pub fn clean(s: &str) -> String;                      // 制御文字を?に置換
pub fn fit_head(s: &str, width: usize) -> String;     // 末尾を…で省略し、表示幅widthに揃える
pub fn fit_tail(s: &str, width: usize) -> String;     // 先頭を…で省略し、表示幅widthに揃える
pub fn alert_line(alerts: &[Alert]) -> Option<String>;
```

決めておくこと:

- スレッドは `resources`(host、uptime、CPU、メモリ、Load、GPU)、`storage`、`storage-remote`、`agents`、`docker`、`ollama` の6つ。前の4つは `fast`、残りは `slow` 間隔。リモートの容量取得が戻らなくても、他は更新され続ける。
- 各周期を `catch_unwind` で囲み、panicしたら担当する値を `Definite("internal error")` で更新して次の周期へ進む。ロックを持ったまま収集しない。
- `CpuWatch` は90%以上が続いた開始時刻を `(pid, start_ticks)` ごとに持つ。90%未満、未計測、前回から6秒を超える空白のいずれかで開始時刻を捨てる。300,000ms以上続いたら警告とする。`cwd_deleted` はホスト側だけを見る。
- 警告の順は、両方該当、高CPUのみ、削除のみ。同順位はCPUの大きい順。同じプロセスは1件にまとめる。
- コンテナの合計は、1つでも `Pending` があれば `Pending`、それ以外は取れた値の和。表示名はDockerの名前、無ければIDの先頭12文字。
- 行はCPU、RSS、pidの順で並べる(前2つは降順、値の無いものは最後)。
- `short` は、`Ok` なら値、`Stale` なら値に `~` を付け、`Pending` は `...`、`Unavailable` は `n/a`、`Unsupported` は `unsup`、`Unknown` は `?`。

- [ ] **Step 1: 失敗するテストを書く**

```rust
// history.rs
#[test] fn series_averages_buckets_and_leaves_gaps_empty() {
    s.push(0, Some(10.0)); s.push(2_000, Some(30.0)); s.push(30_000, Some(50.0));
    assert_eq!(s.last(30_000, 5), [None, Some(20.0), None, None, Some(50.0)]);
}
#[test] fn series_survives_a_long_suspend() {
    s.push(0, Some(1.0)); s.push(864_000_000, Some(2.0));
    assert_eq!(s.last(864_000_000, 2), [None, Some(2.0)]);
}
// alerts.rs(2秒間隔で観測)
#[test] fn alert_fires_after_five_minutes_not_before() {
    // 0..=298_000 で警告なし、300_000 で sustained_cpu = Some(95.0)
}
#[test] fn dip_or_suspend_restarts_the_clock() {
    // 200_000で一度50% -> 400_000でも警告なし
    // 100_000の次が900_000(スリープ) -> 900_000で警告なし
}
#[test] fn both_reasons_merge_into_one_line() {
    assert_eq!(alert_line(&a).unwrap(), "! opencode 1234567: 100% CPU, cwd deleted (+1 more)");
}
// view.rs
#[test] fn containers_are_grouped_and_sorted_with_host_agents() {
    // ホスト5%、コンテナ2件(4%+3%)、ホスト未計測 -> [Container 7%, Agent 5%, Agent Pending]
}
#[test] fn container_label_falls_back_to_short_id() { /* 名前なし -> 先頭12文字 */ }
#[test] fn names_are_cleaned_and_fitted_by_display_width() {
    assert_eq!(clean("a\u{1b}[31mb\n"), "a?[31mb?");
    assert_eq!(fit_tail("runtime-lab-697fcdb-g", 12), "…b-697fcdb-g");
    assert_eq!(fit_head("日本語名", 5), "日本…");
    assert_eq!(fit_head("ab", 4), "ab  ");
}
// tests/store.rs(FakeRootと偽サーバー、fast=20ms, slow=50ms)
#[test] fn hanging_ollama_does_not_block_resources() {
    // 応答しないサーバーを指定しても、200ms以内にcpu_percentがOkになる
}
#[test] fn definite_docker_failure_keeps_agents_visible() {
    // ソケットなし -> container_namesはUnavailable、agent_rowsにコンテナ行がある
}
#[test] fn a_panicking_collector_recovers() {
    // run_guarded(||panic!(), on_panic) がfalseを返してon_panicを1回呼び、次の呼び出しはtrue
}
```

`run_guarded(f: impl FnOnce(), on_panic: impl FnOnce()) -> bool` は `store.rs` の公開関数とし、全スレッドの周期処理で使う。

- [ ] **Step 2:** `cargo test` で、追加したテストが失敗することを確認する。
- [ ] **Step 3:** `history.rs`、`alerts.rs`、`view.rs` を実装し、`cargo test --lib` が通ることを確認する。
- [ ] **Step 4:** `store.rs` を実装し、`cargo test --test store` で3件が通ることを確認する。
- [ ] **Step 5:** `feat: 共有状態と推移・警告を追加` でコミットする。

---

### Task 6: CLIとJSON

**Files:** Create `src/cli.rs`, `tests/cli.rs`。Modify `src/main.rs`。

**Interfaces — Consumes:** `Store`、`Config`、`Snapshot`、`agent_rows`、`short` など。 **Produces:**

```rust
pub enum Command { Tui, Status { json: bool }, Agents { json: bool }, Llms { json: bool }, Doctor }
pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode;
pub fn render(cmd: &Command, s: &Snapshot) -> String;
```

決めておくこと:

- CLIでは `fast` を500msにして `Store::start` し、`wait_ready(3秒)` の後に1回だけ出力する。
- JSONは `status` が `Snapshot` 全体、`agents` が `schema_version` `taken_at_ms` `agents` `container_names`、`llms` が `schema_version` `taken_at_ms` `ollama` `cloud_llm`。
- `doctor` は1行に1項目で、項目名、状態、取得元、理由を出す。検出対象のAgent名も並べる。理由にはソケットのパスなど接続先を含めてよいが、環境変数の値そのものは出さない。
- `agents` のテキスト出力はコンテナ行の下に内訳を字下げし、最後に `Zombies: N` と `RSS may include shared memory` を出す。対象のAgentが0件なら `No supported agents detected (supported: opencode, claude, codex, antigravity)` とする。
- 出力は `writeln!` を使い、`BrokenPipe` は終了コード0で静かに終える。TUIは標準入力と標準出力の両方が端末でなければ `aye: the TUI needs a terminal; try 'aye status'` を標準エラーに出し、1で終える。

- [ ] **Step 1: 失敗するテストを書く**(`env!("CARGO_BIN_EXE_aye")` を起動し、`DOCKER_HOST` と `OLLAMA_HOST` は存在しない先に向ける)

```rust
#[test] fn status_json_has_state_for_every_value() {
    // 終了コード0。schema_version==1、cpu_percent.status=="ok"、ollama.status=="unavailable"
    // cpu_percentとollamaに source, observed_at_ms, reason のキーがある
}
#[test] fn agents_and_llms_json_are_subsets() { /* 上に挙げたキーだけを持つ */ }
#[test] fn doctor_explains_failures() { /* "ollama" と "unavailable" を含む行がある。終了コード0 */ }
#[test] fn closed_pipe_is_quiet() {
    // sh -c '"$0" status --json | true' の標準エラーに "panicked" が無い
}
#[test] fn tui_without_a_terminal_exits_1() { /* 標準エラーに "needs a terminal" */ }
#[test] fn bad_argument_is_nonzero() { /* aye nope */ }
// cli.rs内
#[test] fn loaded_model_is_never_called_inferencing() {
    // render(Llms)が "loaded" と "activity Unknown" を含み、"nferencing" を含まない
}
```

- [ ] **Step 2:** `cargo test --test cli` が失敗することを確認する。
- [ ] **Step 3:** `cli.rs` と `main.rs` を実装する。`Command::Tui` は、この時点では端末の確認だけ行い、Task 7で `tui::run` につなぐ。
- [ ] **Step 4:** `cargo test` がすべて通ることを確認する。
- [ ] **Step 5:** `feat: CLIとJSON出力を追加` でコミットする。

---

### Task 7: TUIの骨格とOverview

**Files:** Create `src/tui/{mod,app,overview,widgets}.rs`, `tests/tui_overview.rs`。Modify `src/cli.rs`。

**Interfaces — Consumes:** `Store`、`Snapshot`、`History`、`view` の関数。 **Produces:**

```rust
pub enum Screen { Overview, System, Resources, Agents, Llms } // 1〜5の順
pub enum Action { None, Quit }
pub struct App {
    pub screen: Screen,
    pub selected: Option<usize>, // 画面ごとの選択行。画面を移ると初期化
    pub expanded: BTreeSet<String>, // 内訳を開いたコンテナID
    pub detail: Option<(u32, u64)>, // 詳細を開いたAgentの (pid, start_ticks)
}
impl App {
    pub fn on_key(&mut self, key: KeyEvent, s: &Snapshot) -> Action;
    pub fn clamp(&mut self, s: &Snapshot); // 描画前に毎回呼ぶ
}
pub fn draw(f: &mut Frame, s: &Snapshot, h: &History, app: &App, clock: &str);
pub fn graph(values: &[Option<f64>]) -> [String; 2]; // 上段、下段。0〜100%固定
pub fn run(store: Arc<Store>) -> std::io::Result<()>;
```

決めておくこと:

- 配置は設計書6章の見本どおり。幅90以上で4タイルを横一列、AGENTSとLLMSを横並び(左58%)。タイルは高さ4。
- 余った高さはAGENTSへ回す。足りなければ本文を仮想バッファに描いて、選択行が見える位置まで縦に動かす。選択なしなら先頭を表示する。警告は常に最下行に固定する。
- Agent行の列は、名前12(幅90以上では24)、CPU 5、RSS 7、間隔2、残りがPROJECT。Agent名とPROJECTは `fit_head`、コンテナ名は末尾の違いが分かるよう `fit_tail`。コンテナ行のPROJECT欄は `2 agents`。幅44未満でPROJECT、幅32未満でRSSも省く。
- 幅24未満または高さ6未満は `Terminal too small` だけを描く。
- `graph` は2段で16段階。値があれば最低1段は描き、`None` は空白。
- 値が `Ok` 以外のとき、タイルの見出しは `CPU Pending` のように状態を語で出す。`Stale` は `CPU 12% Stale`。`agents` が `Unavailable` なら欄内に状態と理由を出し、0件とは表示しない。
- 色は、CPUとメモリのグラフをシアン、ディスクのバーを緑(80%以上は黄)、警告を黄、補助情報を暗い灰色とする。
- コンテナ行のRSSは合計値だが、Overviewでは幅の都合で目安である旨を省き、AI Agents画面、CLI、READMEで示す。
- 選択可能な行は、OverviewではAGENTSの表示行に続けてLLMSの行。`Enter` でAI AgentsまたはLLMsへ移る。
- `run` は、最大250msのイベント待ち、`SIGINT`/`SIGTERM`/`SIGHUP` のフラグ確認、キー入力か秒の変わり目での再描画を繰り返す。どの経路で抜けても端末を復元する。
- panicフックは、メインスレッドでは端末を復元してから既定の表示を行い、収集スレッドでは何も出力しない。`ratatui::init()` のフックは全スレッドで復元してしまうため、`ratatui::init()` を呼んだ後に自前のフックで置き換える。

- [ ] **Step 1: 失敗するテストを書く**(`TestBackend` と固定した `Snapshot` を使う)

```rust
#[test] fn graph_scales_to_two_rows() {
    let g = graph(&[None, Some(0.0), Some(50.0), Some(100.0)]);
    assert_eq!(g, ["   █".to_string(), " ▁██".to_string()]);
}
#[test] fn overview_narrow_44x19() {
    // 1行目が "Aye  Overview" で始まり時刻で終わる
    // "CPU 12%" "MEM 35/60G" "usage Unsupported" "AGENTS 30" "2 agents" "activity Unknown" を含む
    // 最終行が "! opencode 1234567: 100% CPU, cwd deleted" で始まる
}
#[test] fn overview_wide_100x12() { /* CPU, MEM, DISK, GPUの見出しが同じ行、AGENTSとLLMSの見出しが同じ行 */ }
#[test] fn pending_cpu_is_not_zero() { /* "CPU Pending" を含み "0%" を含まない(他の値は0%以外にする) */ }
#[test] fn short_terminal_scrolls_but_keeps_the_alert() {
    // 44x10: 選択なしではCPUが見え、下キーを押すとAGENTSの行が見える。最終行は常に警告
}
#[test] fn columns_drop_when_narrow_and_tiny_never_panics() {
    // 幅40: PROJECTなし・RSSあり。幅30: RSSなし。20x5: "Terminal too small"
    // 1x1から120x40までの全サイズを描いてpanicしない
}
#[test] fn hostile_names_do_not_break_columns() {
    // PROJECTが "\x1b[2J日本語のとても長い名前": 右の枠線が全行で同じ桁にある
}
#[test] fn selection_is_clamped_when_agents_exit() {
    // 5行目を選択し、Agentが1件のSnapshotでclampとdraw -> panicせず selected == Some(0)
}
#[test] fn keys_switch_screens_and_quit() {
    // '2' -> System、Tab -> Resources、BackTab -> System、'q' と Ctrl+C -> Quit
}
```

- [ ] **Step 2:** `cargo test --test tui_overview` が失敗することを確認する。
- [ ] **Step 3:** `widgets.rs`、`app.rs`、`overview.rs`、`mod.rs` の順に実装する。他の4画面は、この時点では見出しだけを描く。
- [ ] **Step 4:** `cargo test --test tui_overview` で9件が通ることを確認する。
- [ ] **Step 5: 実際の端末で終了処理を確かめる。** `tmux new-session -d -s aye -x 100 -y 30` で開いたシェルから起動し、`q`、`Ctrl+C`、`kill -TERM`、`kill -HUP` のそれぞれの後に `tmux capture-pane -p -t aye` でシェルのプロンプトが戻り、`stty -a` に `icanon` と `echo` が `-` なしで出ることを確認する。最後に、作成したこのセッションだけを閉じる。
- [ ] **Step 6:** `feat: TUIとOverview画面を追加` でコミットする。

---

### Task 8: 残り4画面

**Files:** Create `src/tui/screens.rs`, `tests/tui_screens.rs`。Modify `src/tui/{mod,app}.rs`。

**Interfaces — Consumes:** Task 7の `App`、`draw`、`widgets`。 **Produces:** `draw` が5画面すべてを描く。公開する型は増やさない。

決めておくこと:

- **System Info**: OS、Kernel、Host、Uptime、CPU(型番とコア数)、Memory、Swap、Storage、GPUを1項目1行で出す。
- **Resource Usage**: CPUとメモリの推移(横幅いっぱい、各2段)、Swap、Load Average、マウントごとのバー(リモートも含む)、GPU使用率。
- **AI Agents**: 列は名前、PID、PPID、CPU、RSS、UP、PROJECT。幅が足りなければPPID、UP、PIDの順に省き、その後はOverviewと同じ規則に従う。見出しは `AGENTS 30 live, 18 zombies`。最下部に `RSS may include shared memory`。0件のときはCLIと同じ文を出す。
- コンテナ行で `Enter` を押すと内訳を開閉し、内訳のPROJECTは `work (in container)` とする。Agent行で `Enter` を押すと全項目と `Activity: Unknown` を出し、`Esc` で戻る。詳細を開いたAgentが消えたら一覧に戻る。
- **LLMs**: `LOCAL (Ollama)` と `CLOUD` の2区画。Localは設計書の項目を出し、0件なら `No models loaded`、接続できなければ `Unavailable: <理由>`。Cloudは `Unsupported`。
- 縦に収まらない画面は、選択行に合わせてスクロールする。

- [ ] **Step 1: 失敗するテストを書く**

```rust
#[test] fn every_screen_draws_at_every_size() { /* 5画面 × 1x1〜120x40 でpanicしない */ }
#[test] fn container_row_expands_in_place() {
    // Enter前は "in container" なし、後はあり。もう一度Enterで消える
}
#[test] fn agent_detail_opens_and_closes() {
    // Enterで "Activity: Unknown" とPPIDが出る。Escで一覧。Agentが消えてclampすると一覧に戻る
}
#[test] fn zombies_and_empty_state_are_explicit() {
    // "18 zombies"。0件では "No supported agents detected"
}
#[test] fn ollama_empty_and_down_look_different() { /* "No models loaded" と "Unavailable: connection refused" */ }
#[test] fn cloud_is_unsupported_and_loaded_is_not_inferencing() { /* "Unsupported"、"nferencing" なし */ }
#[test] fn long_agent_list_scrolls_to_selection() { /* 60x10、40件、下キー30回で31件目が見える */ }
```

- [ ] **Step 2:** `cargo test --test tui_screens` が失敗することを確認する。
- [ ] **Step 3:** 4画面と詳細表示を実装する。
- [ ] **Step 4:** `cargo test` がすべて通ることを確認する。
- [ ] **Step 5:** `feat: 詳細4画面を追加` でコミットする。

---

### Task 9: 実機検証、負荷の実測、README

**Files:** Create `README.md`, `docs/verification/2026-12-30-mvp.md`(実施日に合わせて改名)。不具合があれば、該当するソースと再現テスト。

利用者のOllama、Docker、既存のAgentは止めない。停止や無応答は、Aye側の `OLLAMA_HOST` と `DOCKER_HOST` を一時的に別の先へ向けて再現する。

- [ ] **Step 1:** `cargo build --release` を行い、`target/release/aye doctor` の結果を記録する。
- [ ] **Step 2:** `status --json` の値を `free -b`、`df -B1 /`、`ps`、Ollamaの `/api/ps`、`docker ps` と突き合わせる。メモリの差は2%以内、マウント容量とロード済みモデルは一致を合格とする。
- [ ] **Step 3:** tmuxの100×30と44×19で5画面を操作し、`capture-pane` の結果から数値、枠、警告を確認する。
- [ ] **Step 4:** Codexを起動して検出を確かめ、終了後は次の更新で一覧から消えることを確認する。Codexが使えなければ未検証と記録し、利用者に伝える。Claude Code、OpenCode、Antigravityは起動中のもので確認する。
- [ ] **Step 5:** 閉じたポート、応答しないローカルサーバー、存在しないDockerソケットをそれぞれ指定し、画面の時刻とCPUが更新され続けることを確認する。
- [ ] **Step 6:** TUIを10分間動かし、`/proc/<pid>/stat` のCPU時間の差から平均CPU使用率を求め、開始1分後と終了時のRSSを記録する。同時に全プロセス数とAgent数も記録する。RSSが増え続けていれば原因を調べる。
- [ ] **Step 7:** README(日本語)に、概要、ビルドと起動、キー操作、CLI、対象のAgentと取得元、状態の意味、制約(Intel GPUの使用率、Antigravity IDE版、Docker以外のコンテナ、推論状態、RSSの重複)、実測した負荷を書く。検証記録にはユーザー名、ホスト名、個人のプロジェクト名、絶対パスを書かない。
- [ ] **Step 8:** Issue #1の「MVP受入条件」9項目を1つずつ照合し、根拠となるテスト名または手順を検証記録に書く。
- [ ] **Step 9:** 全体の確認コマンドを再度通し、`docs: READMEとMVPの検証記録を追加` でコミットする。
