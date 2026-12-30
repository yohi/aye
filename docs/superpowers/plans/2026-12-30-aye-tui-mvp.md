# Aye TUI MVP Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** PCのリソースとAI Agent・ローカルLLMの状況を1画面で見られる、常駐向けのTUIと同じデータを出すCLI/JSONを作る。

**Architecture:** 収集元ごとのスレッドが `Store` に結果を書き、TUIとCLIは `Store::snapshot()` だけを読む。値はすべて `Observed<T>` に包み、取得状態を保持する。1クレートで、`src/lib.rs` に本体、`src/main.rs` に薄い入口を置く。

**Tech Stack:** Rust 2024 edition、ratatui 0.30(crosstermは再エクスポートを使用)、clap 4、serde 1、serde_json 1、rustix 1、signal-hook 0.4、chrono 0.4、unicode-width 0.2。開発時のみ tempfile 3。

**Spec:** `docs/superpowers/specs/2026-12-30-aye-tui-mvp-design.md`

## Global Constraints

- Linuxの一般ユーザー権限で動く。監視対象には読み取りしか行わない。推論リクエストを発行しない。
- 接続先はループバックのOllamaとUnixソケットのDockerだけ。期限は接続・送信・受信の合計で2秒。
- リモート、automount、種類の分からないマウントに `statvfs`、`lstat`、`readlink`、`connect` を行わない。リモートマウントの容量取得はOwner決定によりMVP対象外。
- 引数、環境変数、Prompt、Token、接続先のパスやURL、応答本文、例外の詳細を表示・保存・送信しない。失敗理由は `reason` モジュールの固定語句だけを使う。
- 経過・期限・間隔は `CLOCK_BOOTTIME`、UNIX時刻は表示とJSONだけに使う。
- 更新間隔はリソース・ストレージ・Agentが2秒、Ollama・Dockerが10秒。
- 未計測、失敗、一部だけの取得を、0や完全な値として表示しない。画面の文言は英語。
- 依存は上記に限る。tokio、sysinfo、HTTPクライアントは入れない。
- 絶対パスや個人のプロジェクト名をコードや見本ファイルに書かない。
- 作業は `docs/aye-tui-mvp-design` から切った `feat/tui-mvp` で行い、`master` に直接コミットしない。コミットは日本語のConventional Commits。

## 計画書の確認状況(2026-12-30)

計画書のコードを一時フォルダに取り出し、本体を `todo!()` にした全Task分の枠と組み合わせて確かめた。製品コードは作成していない。

- **確認済み(計画書の作者による確認。独立した検証ではない):** テスト77件(初回是正の71件と、再指摘で追加した6件)のコンパイル、`cargo clippy --all-targets -- -D warnings`、77件すべてが未実装を理由に失敗すること(RED)。
- **未確認:** テストが通ること(GREEN)、Taskを1つずつ積み上げた各段階でのコンパイル、`cargo fmt --check`、Task 7の端末復元の確認、Task 9の実機検証と受入条件の判定。いずれも実装時に確認し、それまで合格とみなさない。

## Review Focus

1. 収集スレッドがpanicした: 端末表示を壊さず、その収集元だけ `unavailable` になり、次の周期で再開する(Task 5、7)。
2. PCがスリープから復帰した、または時計が変わった: 高CPUの継続時間に数えず、グラフの該当区間は空白にする(Task 5)。
3. 名前に制御文字・全角文字・長い文字列が含まれる: 端末を乱さず、桁が揃う(Task 5、7)。
4. 選択中のAgentが終了して一覧が縮んだ: panicせず、選択が範囲内に収まる(Task 7)。
5. 出力がパイプで閉じられた、または端末でない場所でTUIを起動した: 前者は静かに終了し、後者は説明を出して終了コード1になる(Task 6)。

## 各Taskの共通手順

各Taskは次の5ステップで進める。Taskごとの節には、固有の内容だけを書く。

- [ ] **1. 型と関数の枠:** 「枠」のコードを書き、関数の本体は `todo!()` にする。挙げたモジュールを登録し、`cargo test --no-run` が成功することを確認する。
- [ ] **2. RED:** テストを書き、Taskの確認コマンドを実行する。**新しいテストがどれも `not yet implemented` のpanicで失敗する**ことを確認する。コンパイルエラーや別の理由の失敗はREDとみなさず、枠かテストを直す。Taskに例外の記載があればそれに従う。
- [ ] **3. GREEN:** 「決めておくこと」に従って実装し、同じコマンドが通ることを確認する。
- [ ] **4. 全体確認:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` が通ることを確認する。
- [ ] **5. コミット:** Taskの「コミット」にある文で、そのTaskのファイルだけをコミットする。`todo!()` が残った状態ではコミットしない。

テスト補助の約束: `FakeRoot` は `TempDir` を持ち、破棄時に消える。`Server` は破棄時に停止を指示してスレッドの終了を待つ。ポートは0番指定で自動割り当てとし、テスト間でファイル、ポート、環境変数を共有しない。

## File Structure

| ファイル | 役割 |
| --- | --- |
| `src/model.rs` / `src/clock.rs` | 値の状態とSnapshotの構成要素 / 時計 |
| `src/collect/mod.rs` | `Roots`、io::Errorの分類 |
| `src/collect/{resources,storage,gpu,agents}.rs` | CPU・メモリなど / マウント / GPU / Agent |
| `src/collect/{http,docker,ollama}.rs` | 最小HTTP / コンテナ名 / ロード済みモデル |
| `src/{history,alerts,store,view}.rs` | 推移 / 警告 / 収集スレッド / 行のまとめと書式 |
| `src/cli.rs`、`src/main.rs` | 引数、テキスト・JSON出力、doctor / 入口 |
| `src/tui/{mod,app,overview,screens,widgets}.rs` | 端末 / 操作状態 / Overview / 他4画面 / 部品 |
| `tests/support/mod.rs` | 見本ファイル、偽の時計とサーバー、固定Snapshot |

---

### Task 1: プロジェクト土台と値の状態

**Files:** Create `Cargo.toml`, `Cargo.lock`, `.gitignore`(`/target`), `src/lib.rs`(`pub mod clock; pub mod model;`), `src/main.rs`(空の `main`), `src/{model,clock}.rs`, `tests/model.rs`。

**確認コマンド:** `cargo test --test model`。 **コミット:** `feat: 観測値の状態モデルを追加`

```toml
# Cargo.toml
[package]
name = "aye"
version = "0.1.0"
edition = "2024"
rust-version = "1.88"
license = "MIT"

[dependencies]
chrono = { version = "0.4", default-features = false, features = ["clock"] }
clap = { version = "4", features = ["derive"] }
ratatui = "0.30"
rustix = { version = "1", features = ["event", "fs", "net", "param", "time"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
signal-hook = "0.4"
unicode-width = "0.2"

[dev-dependencies]
tempfile = "3"
```

**枠(Produces):**

```rust
// src/clock.rs
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp { pub boot_ms: u64, pub unix_ms: u64 }
pub trait Clock: Send + Sync { fn now(&self) -> Stamp; }
/// boot_msはrustixのClockId::Boottime、unix_msはClockId::Realtime
pub struct SystemClock;
impl Clock for SystemClock { fn now(&self) -> Stamp { todo!() } }
```

```rust
// src/model.rs
use crate::clock::Stamp;
use serde::Serialize;

/// 観測がこれを超えて空いたら、差分や継続時間を計算し直す
pub const MAX_GAP_MS: u64 = 6_000;
pub const EXPIRE_MS: u64 = 300_000;

pub mod reason {
    pub const TIMEOUT: &str = "timeout";
    pub const INCOMPLETE: &str = "incomplete response";
    pub const INVALID: &str = "invalid data";
    pub const HTTP: &str = "http error";
    pub const REFUSED: &str = "connection refused";
    pub const NOT_FOUND: &str = "not found";
    pub const PERMISSION: &str = "permission denied";
    pub const IO: &str = "i/o error";
    pub const INTERNAL: &str = "internal error";
    pub const EXPIRED: &str = "no recent data";
    pub const NOT_REPORTED: &str = "not reported";
    pub const PARTIAL: &str = "some agents not measured";
    pub const UNVERIFIED: &str = "cannot verify safely";
    pub const NO_GPU: &str = "no GPU detected";
    pub const NOT_SUPPORTED: &str = "not supported";
    pub const REMOTE: &str = "remote filesystem";
    pub const UNIX_ONLY: &str = "only unix sockets are supported";
    pub const NOT_OBSERVABLE: &str = "not observable";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status { Ok, Pending, Stale, Unavailable, Unsupported, Unknown }

/// 理由を&'static strに限り、実行時の値が混ざらないようにする
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure { Definite(&'static str), Transient(&'static str), Unsupported(&'static str) }

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Observed<T> {
    pub value: Option<T>,
    pub status: Status,
    pub source: &'static str,
    /// UNIX時刻(ms)。表示とJSON用
    pub observed_at_ms: Option<u64>,
    #[serde(skip)]
    pub observed_boot_ms: Option<u64>,
    pub reason: Option<&'static str>,
}
impl<T: Clone> Observed<T> {
    pub fn pending(source: &'static str) -> Self { todo!() }
    pub fn unknown(source: &'static str, reason: &'static str) -> Self { todo!() }
    pub fn unsupported(source: &'static str, reason: &'static str) -> Self { todo!() }
    pub fn unavailable(source: &'static str, reason: &'static str) -> Self { todo!() }
    pub fn ok(value: T, source: &'static str, now: Stamp) -> Self { todo!() }
    pub fn from_result(result: Result<T, Failure>, source: &'static str, now: Stamp) -> Self { todo!() }
    pub fn update(&mut self, result: Result<T, Failure>, now: Stamp) { todo!() }
    pub fn aged(&self, now: Stamp, interval_ms: u64) -> Self { todo!() }
}
```

**決めておくこと:**

- `update`: 成功は `Ok`(理由を消す)。`Definite` は値を消して `Unavailable`。`Transient` は値、状態、観測時刻を残して理由だけ更新し、値が無ければ `Unavailable`。`Unsupported` は値を消して `Unsupported`。
- `aged`: `Ok` の値だけを対象に、`boot_ms` の差が間隔の3倍を超えたら `Stale`、`EXPIRE_MS` を超えたら値を消して `Unavailable`。理由が無ければ `EXPIRED` を入れる。

**テスト:**

```rust
// tests/model.rs
use aye::{clock::*, model::*};

fn at(boot_ms: u64) -> Stamp { Stamp { boot_ms, unix_ms: 1_000_000 } }

#[test]
fn transient_failure_keeps_value_until_it_ages_out() {
    let mut o = Observed::ok(7, "ollama", at(0));
    o.update(Err(Failure::Transient(reason::TIMEOUT)), at(10_000));
    assert_eq!((o.value, o.reason), (Some(7), Some("timeout")));
    assert_eq!(o.aged(at(30_000), 10_000).status, Status::Ok);
    let s = o.aged(at(30_001), 10_000);
    assert_eq!((s.status, s.value), (Status::Stale, Some(7)));
    assert_eq!(o.aged(at(300_000), 10_000).status, Status::Stale);
    let u = o.aged(at(300_001), 10_000);
    assert_eq!((u.status, u.value, u.reason), (Status::Unavailable, None, Some("timeout")));
}

#[test]
fn definite_failure_drops_value_and_success_recovers() {
    let mut o = Observed::ok(7, "ollama", at(0));
    o.update(Err(Failure::Definite(reason::REFUSED)), at(1));
    assert_eq!((o.status, o.value), (Status::Unavailable, None));
    o.update(Ok(8), at(2));
    assert_eq!((o.status, o.value, o.reason), (Status::Ok, Some(8), None));
}

#[test]
fn wall_clock_changes_do_not_affect_age() {
    let o = Observed::ok(1, "proc", Stamp { boot_ms: 1_000, unix_ms: 5_000_000 });
    let back = Stamp { boot_ms: 7_001, unix_ms: 0 };
    let forward = Stamp { boot_ms: 1_001, unix_ms: u64::MAX };
    assert_eq!(o.aged(back, 2_000).status, Status::Stale);
    assert_eq!(o.aged(forward, 2_000).status, Status::Ok);
}

#[test]
fn pending_never_ages_and_json_hides_boot_time() {
    let o = Observed::<f64>::pending("proc").aged(at(u64::MAX), 1);
    let j = serde_json::to_value(&o).unwrap();
    assert_eq!(j["status"], "pending");
    assert!(j["value"].is_null() && j.get("observed_boot_ms").is_none());
}

#[test]
fn system_clock_moves_forward() {
    let a = SystemClock.now();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let b = SystemClock.now();
    assert!(b.boot_ms >= a.boot_ms + 15 && a.unix_ms > 1_600_000_000_000);
}
```

---

### Task 2: リソースとシステム情報の収集

**Files:** Create `src/collect/{mod,resources,storage,gpu}.rs`, `tests/support/mod.rs`, `tests/resources.rs`。Modify `src/lib.rs`(`pub mod collect;`)。`src/collect/mod.rs` に `pub mod gpu; pub mod resources; pub mod storage;`。

**確認コマンド:** `cargo test --test resources`。 **コミット:** `feat: リソースとシステム情報の収集を追加`

**Consumes:** `Stamp`、`Observed`、`Failure`、`reason`。 **枠(Produces):**

```rust
// src/collect/mod.rs
use crate::model::Failure;
use std::path::PathBuf;
#[derive(Clone, Debug)]
pub struct Roots { pub proc: PathBuf, pub sys: PathBuf, pub etc: PathBuf, pub home: Option<PathBuf> }
impl Roots { pub fn system() -> Self { todo!() } }
pub fn classify(e: &std::io::Error) -> Failure { todo!() }
```

```rust
// src/collect/resources.rs
use super::Roots;
use crate::{clock::Stamp, model::Failure};
use serde::Serialize;
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Memory { pub total: u64, pub used: u64, pub swap_total: u64, pub swap_used: u64 }
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Host { pub os: String, pub kernel: String, pub hostname: String, pub cpu_model: String, pub cpu_count: usize }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuTimes { pub total: u64, pub idle: u64 }
#[derive(Default)]
pub struct CpuMeter { prev: Option<(CpuTimes, Stamp)> }
impl CpuMeter {
    /// 初回、MAX_GAP_MS超の空白、差分0以下ではNone
    pub fn observe(&mut self, cur: CpuTimes, now: Stamp) -> Option<f64> { todo!() }
}
pub fn read_cpu_times(r: &Roots) -> Result<CpuTimes, Failure> { todo!() }
pub fn read_memory(r: &Roots) -> Result<Memory, Failure> { todo!() }
pub fn read_load(r: &Roots) -> Result<[f64; 3], Failure> { todo!() }
pub fn read_uptime(r: &Roots) -> Result<f64, Failure> { todo!() }
pub fn read_host(r: &Roots) -> Result<Host, Failure> { todo!() }
```

```rust
// src/collect/storage.rs
use super::Roots;
use crate::{clock::Stamp, model::{Failure, Observed}};
use serde::Serialize;
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DiskUsage { pub total: u64, pub used: u64, pub percent: f64 }
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Filesystem { pub mount: String, pub fs_type: String, pub usage: Observed<DiskUsage> }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MountKind { Local, Tmpfs, Remote, Hidden }
#[derive(Clone, Debug)]
pub struct Mount { pub path: PathBuf, pub fs_type: String, pub kind: MountKind, pub device: String }
#[derive(Clone, Debug, Default)]
pub struct MountTable {
    pub mounts: Vec<Mount>,
    /// Noneは確認できなかったことを表す
    pub proc_hides_pids: Option<bool>,
}
impl MountTable {
    pub fn read(r: &Roots) -> Result<Self, Failure> { todo!() }
    /// pathに至るマウントがすべてLocalかTmpfsならtrue。ファイルには触れない
    pub fn is_safe(&self, path: &Path) -> bool { todo!() }
}
/// リンクならSome(リンク先)、それ以外の実体ならNone
pub type Probe<'a> = &'a dyn Fn(&Path) -> std::io::Result<Option<PathBuf>>;
/// 本番用のProbe。symlink_metadataとread_linkを使い、リンクはたどらない
pub fn probe_link(path: &Path) -> std::io::Result<Option<PathBuf>> { todo!() }
/// リンクを1段ずつ解決し、リンクを含まない絶対パスを返す
pub fn resolve_local(path: &Path, mounts: &MountTable, probe: Probe<'_>) -> Result<PathBuf, Failure> { todo!() }
pub fn statvfs(path: &Path) -> Result<DiskUsage, Failure> { todo!() }
/// measureは安全なLocalにだけ呼ぶ。本番ではstatvfsを渡す
pub fn read_filesystems(t: &MountTable, now: Stamp, measure: &dyn Fn(&Path) -> Result<DiskUsage, Failure>) -> Vec<Filesystem> { todo!() }
```

```rust
// src/collect/gpu.rs
use super::Roots;
use crate::{clock::Stamp, model::{Failure, Observed}};
use serde::Serialize;
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Gpu { pub name: String, pub usage_percent: Observed<f64> }
pub fn read_gpus(r: &Roots, now: Stamp) -> Result<Vec<Gpu>, Failure> { todo!() }
```

**決めておくこと:**

- `classify`: TimedOut・WouldBlock・Interruptedは `Transient(TIMEOUT)`、ConnectionReset・BrokenPipe・UnexpectedEofは `Transient(INCOMPLETE)`。NotFound、PermissionDenied、ConnectionRefusedは対応する `Definite`、他は `Definite(IO)`。形式の誤りは `Definite(INVALID)`。
- CPUの合計は `/proc/stat` の先頭8項目(guestはuserに含まれるため足さない)、アイドルは `idle + iowait`。
- `Local` は `ext2 ext3 ext4 xfs btrfs zfs f2fs vfat exfat ntfs ntfs3 fuseblk`、`Tmpfs` は `tmpfs`、`Remote` は `nfs nfs4 cifs smb3 ceph 9p fuse.sshfs`、それ以外(autofsと未知の種類を含む)は `Hidden`。
- 一覧には `Local` と `Remote` だけを載せ、同じ `major:minor` は最初の1件だけ残す。`Remote` と、安全でない経路にある `Local` は `unsupported(REMOTE)`。同じ場所に重なったマウントは、すべて経路に含めて判定する。`\040` などの8進表記は戻す。
- 使用率は `df` と同じく `used / (used + available)`。
- `proc_hides_pids` は、`/proc` のマウントオプションに `hidepid=` があり、値が `0` と `off` 以外のとき `Some(true)`、それ以外は `Some(false)`。`/proc` の行が無ければ `None`。
- `is_safe` は、経路に当てはまるマウントが1件も無ければ偽。
- `resolve_local` は、先頭から1要素ずつ、`is_safe` を確かめた後にだけ `probe` を呼ぶ。リンクなら、リンク先(相対ならリンクのある場所が起点)に残りをつないで先頭からやり直す。`..` は解決済みの親へ戻る。安全でない場所、相対パス、40回を超えるリンクは `Definite(UNVERIFIED)`、`probe` の失敗は `classify`。
- OS名は `etc/os-release` の `PRETTY_NAME`、kernelとhostnameは `/proc/sys/kernel/{osrelease,hostname}`、CPUは `/proc/cpuinfo`。
- GPUは `card<数字>` だけを番号順に見る。`0x8086` はIntel、`0x1002` はAMD、`0x10de` はNVIDIA、他はID表記とし、`Intel (i915)` の形にする。AMDの使用率は、ファイルが無ければ `Unsupported`、権限不足や壊れた値なら `Unavailable`。他社は `Unsupported`。`drm` が無い場合も含め、0件なら `Definite(NO_GPU)`。

**テスト補助とテスト:**

```rust
// tests/support/mod.rs
#![allow(dead_code)]
use aye::{clock::*, collect::Roots};
use std::{fs, os::unix::fs::{PermissionsExt, symlink}, path::PathBuf, sync::Mutex};

pub const MOUNTS: &str = "1 0 8:1 / / rw - ext4 /dev/a rw\n2 1 0:5 / /proc rw - proc proc rw\n";

pub fn at(boot_ms: u64) -> Stamp { Stamp { boot_ms, unix_ms: 1_000_000 + boot_ms } }

#[derive(Default)]
pub struct FakeClock(Mutex<Stamp>);
impl FakeClock { pub fn set(&self, s: Stamp) { *self.0.lock().unwrap() = s; } }
impl Clock for FakeClock { fn now(&self) -> Stamp { *self.0.lock().unwrap() } }

pub struct FakeRoot { dir: tempfile::TempDir }
impl FakeRoot {
    pub fn new() -> Self {
        let f = Self { dir: tempfile::tempdir().unwrap() };
        for d in ["proc", "sys", "etc", "home"] { fs::create_dir(f.path(d)).unwrap(); }
        f.write("proc/self/mountinfo", MOUNTS);
        f.write("proc/uptime", "1000.00 0.00\n");
        f.link("proc/self/ns/mnt", "mnt:[1]");
        f
    }
    pub fn path(&self, rel: &str) -> PathBuf { self.dir.path().canonicalize().unwrap().join(rel) }
    pub fn write(&self, rel: &str, body: &str) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    pub fn link(&self, rel: &str, target: impl AsRef<std::path::Path>) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let _ = fs::remove_file(&p);
        symlink(target, p).unwrap();
    }
    /// 一般ユーザーでの実行が前提
    pub fn deny(&self, rel: &str) {
        fs::set_permissions(self.path(rel), fs::Permissions::from_mode(0o000)).unwrap();
    }
    pub fn roots(&self) -> Roots {
        Roots { proc: self.path("proc"), sys: self.path("sys"), etc: self.path("etc"), home: Some(self.path("home")) }
    }
}
```

```rust
// tests/resources.rs
mod support;
use aye::{collect::{gpu::*, resources::*, storage::*}, model::*};
use std::{cell::RefCell, path::Path};
use support::*;

#[test]
fn cpu_uses_delta_and_does_not_double_count_guest() {
    let f = FakeRoot::new();
    f.write("proc/stat", "cpu 100 0 100 700 100 0 0 0 50 0\n");
    let a = read_cpu_times(&f.roots()).unwrap();
    assert_eq!((a.total, a.idle), (1000, 800));
    let mut m = CpuMeter::default();
    assert_eq!(m.observe(a, at(0)), None);
    assert_eq!(m.observe(CpuTimes { total: 1100, idle: 875 }, at(2_000)), Some(25.0));
    assert_eq!(m.observe(CpuTimes { total: 1100, idle: 875 }, at(4_000)), None);
}

#[test]
fn cpu_restarts_after_a_gap() {
    let mut m = CpuMeter::default();
    m.observe(CpuTimes { total: 0, idle: 0 }, at(0));
    assert_eq!(m.observe(CpuTimes { total: 100, idle: 0 }, at(6_001)), None);
    assert_eq!(m.observe(CpuTimes { total: 200, idle: 50 }, at(8_001)), Some(50.0));
}

#[test]
fn memory_is_total_minus_available() {
    let f = FakeRoot::new();
    f.write("proc/meminfo", "MemTotal: 1000 kB\nMemFree: 1 kB\nMemAvailable: 400 kB\nSwapTotal: 10 kB\nSwapFree: 4 kB\n");
    let m = read_memory(&f.roots()).unwrap();
    assert_eq!((m.total, m.used, m.swap_used), (1_024_000, 614_400, 6_144));
}

#[test]
fn broken_files_are_failures_not_zero() {
    let f = FakeRoot::new();
    f.write("proc/stat", "garbage");
    f.write("proc/meminfo", "MemTotal: 1000 kB\n");
    assert_eq!(read_cpu_times(&f.roots()).unwrap_err(), Failure::Definite(reason::INVALID));
    assert_eq!(read_memory(&f.roots()).unwrap_err(), Failure::Definite(reason::INVALID));
}

#[test]
fn only_safe_local_mounts_are_measured() {
    let f = FakeRoot::new();
    f.write("proc/self/mountinfo", "\
1 0 8:1 / / rw - ext4 /dev/a rw
2 1 0:5 / /proc rw - proc proc rw,hidepid=invisible
3 1 8:1 /x /bind rw - ext4 /dev/a rw
4 1 0:9 / /mnt/my\\040nas rw shared:1 - nfs4 h:/e rw
5 4 8:2 / /mnt/my\\040nas/usb rw - ext4 /dev/b rw
6 1 0:10 / /auto rw - autofs systemd-1 rw
7 1 0:11 / /tmp rw - tmpfs tmpfs rw
");
    let t = MountTable::read(&f.roots()).unwrap();
    assert_eq!(t.proc_hides_pids, Some(true));
    let calls = RefCell::new(vec![]);
    let fs = read_filesystems(&t, at(0), &|p: &Path| {
        calls.borrow_mut().push(p.to_path_buf());
        Ok(DiskUsage { total: 10, used: 4, percent: 40.0 })
    });
    assert_eq!(*calls.borrow(), [Path::new("/")]);
    let got: Vec<_> = fs.iter().map(|f| (f.mount.as_str(), f.usage.status)).collect();
    assert_eq!(got, [("/", Status::Ok), ("/mnt/my nas", Status::Unsupported), ("/mnt/my nas/usb", Status::Unsupported)]);
    for (path, safe) in [("/srv/a", true), ("/tmp/a", true), ("/auto/a", false), ("/mnt/my nas/usb/a", false), ("/automatic", true)] {
        assert_eq!(t.is_safe(Path::new(path)), safe, "{path}");
    }
}

#[test]
fn paths_are_resolved_without_touching_unsafe_mounts() {
    let f = FakeRoot::new();
    f.write("proc/self/mountinfo", "1 0 8:1 / / rw - ext4 a rw\n2 1 0:7 / /run rw - tmpfs t rw\n3 1 0:9 / /nas rw - nfs4 h:/ rw\n4 1 0:8 / /auto rw - autofs x rw\n");
    let t = MountTable::read(&f.roots()).unwrap();
    assert_eq!(t.proc_hides_pids, None);
    let calls = RefCell::new(Vec::<String>::new());
    let get = |p: &str| {
        calls.borrow_mut().clear();
        let r = resolve_local(Path::new(p), &t, &|p| {
            let p = p.to_str().unwrap();
            calls.borrow_mut().push(p.into());
            match p {
                "/var/run" => Ok(Some("../run".into())),
                "/abs" => Ok(Some("/run".into())),
                "/far" => Ok(Some("/nas/x".into())),
                "/loop" => Ok(Some("/loop".into())),
                "/locked/s" => Err(std::io::ErrorKind::PermissionDenied.into()),
                "/none" => Err(std::io::ErrorKind::NotFound.into()),
                _ => Ok(None),
            }
        });
        (r, calls.borrow().clone())
    };
    let unsafe_path = Err(Failure::Definite(reason::UNVERIFIED));
    assert_eq!(get("/var/run/d.sock").0, Ok("/run/d.sock".into()));
    assert_eq!(get("/abs/d.sock").0, Ok("/run/d.sock".into()));
    assert_eq!(get("/nas/d.sock"), (unsafe_path.clone(), vec![]));
    assert_eq!(get("/auto/d.sock"), (unsafe_path.clone(), vec![]));
    assert_eq!(get("/far/d.sock"), (unsafe_path.clone(), vec!["/far".to_string()]));
    assert_eq!(get("/loop/d.sock").0, unsafe_path);
    assert_eq!(get("run/d.sock"), (unsafe_path, vec![]));
    assert_eq!(get("/locked/s").0, Err(Failure::Definite(reason::PERMISSION)));
    assert_eq!(get("/none").0, Err(Failure::Definite(reason::NOT_FOUND)));
    assert!(!MountTable::default().is_safe(Path::new("/")));
}

#[test]
fn gpu_states_are_distinct() {
    let f = FakeRoot::new();
    assert_eq!(read_gpus(&f.roots(), at(0)).unwrap_err(), Failure::Definite(reason::NO_GPU));
    for (n, vendor, driver, busy) in [(0, "0x8086", "i915", None), (1, "0x1002", "amdgpu", Some("37\n")),
        (2, "0x1002", "amdgpu", None), (3, "0x1002", "amdgpu", Some("1\n")), (4, "0x1002", "amdgpu", Some("bad"))] {
        let d = format!("sys/class/drm/card{n}/device");
        f.write(&format!("{d}/vendor"), vendor);
        f.write(&format!("{d}/uevent"), &format!("DRIVER={driver}\n"));
        if let Some(b) = busy { f.write(&format!("{d}/gpu_busy_percent"), b); }
    }
    f.write("sys/class/drm/card0-DP-1/status", "connected\n");
    f.deny("sys/class/drm/card3/device/gpu_busy_percent");
    let g = read_gpus(&f.roots(), at(0)).unwrap();
    assert_eq!(g[0].name, "Intel (i915)");
    assert_eq!(g[1].usage_percent.value, Some(37.0));
    let got: Vec<_> = g.iter().map(|g| (g.usage_percent.status, g.usage_percent.reason)).collect();
    assert_eq!(got, [
        (Status::Unsupported, Some(reason::NOT_SUPPORTED)), (Status::Ok, None),
        (Status::Unsupported, Some(reason::NOT_SUPPORTED)), (Status::Unavailable, Some(reason::PERMISSION)),
        (Status::Unavailable, Some(reason::INVALID)),
    ]);
}
```

---

### Task 3: AI Agentの検出

**Files:** Create `src/collect/agents.rs`, `tests/agents.rs`。Modify `src/collect/mod.rs`(`pub mod agents;`), `tests/support/mod.rs`。

**確認コマンド:** `cargo test --test agents`。 **コミット:** `feat: AI Agentの検出を追加`

**Consumes:** `Roots`、`MountTable`、`Observed`、`FakeRoot`。 **枠(Produces):**

```rust
// src/collect/agents.rs
use super::{Roots, storage::{MountTable, Probe}};
use crate::{clock::Stamp, model::{Failure, Observed}};
use serde::Serialize;
use std::{collections::HashMap, path::Path};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind { Opencode, Claude, Codex, Antigravity }
impl AgentKind { pub fn name(self) -> &'static str { todo!() } }
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Project { Repo(String), Dir(String), Home, Deleted }
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Agent {
    pub kind: AgentKind, pub pid: u32, pub ppid: u32, pub start_ticks: u64,
    pub cpu_percent: Observed<f64>, pub rss_bytes: Observed<u64>, pub elapsed_secs: Observed<u64>,
    pub project: Observed<Project>, pub container_id: Option<String>,
    /// 常にUnknown
    pub activity: Observed<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct AgentList {
    pub agents: Vec<Agent>, pub zombies: usize,
    /// 必要な情報を読めず、Agentかどうか判定できなかったプロセス数
    pub unreadable: usize,
    /// hidepidで隠れているか、その有無を確認できない
    pub view_limited: bool,
}
/// unreadableが0で、view_limitedが偽のときだけ完全
impl AgentList { pub fn is_complete(&self) -> bool { todo!() } }
pub struct AgentScanner { roots: Roots, prev: HashMap<(u32, u64), (u64, Stamp)> }
impl AgentScanner {
    pub fn new(roots: Roots) -> Self { todo!() }
    pub fn scan(&mut self, now: Stamp) -> Result<AgentList, Failure> { todo!() }
}
/// probeは安全と確認した経路にだけ呼ぶ。本番ではprobe_linkを渡す
pub fn resolve_project(cwd: &Path, same_ns: bool, home: Option<&Path>, mounts: &MountTable, probe: Probe<'_>) -> Result<Project, Failure> { todo!() }
pub fn container_id(cgroup: &str) -> Option<String> { todo!() }
```

**検出ルール**(完全一致。`const RULES` の表にまとめ、`comm` または実行ファイル名と照合):

| kind | 実行ファイル名 | スクリプト名 |
| --- | --- | --- |
| opencode | `opencode` `opencode.exe` `opencode2` `opencode2.exe` | `opencode` |
| claude | `claude` `claude.exe` | `claude` |
| codex | `codex` | `codex` `codex.js` |
| antigravity | `agy` | なし |

**決めておくこと:**

- 実行ファイル名が `node` `bun` `deno`、または読めずに `comm` が `node` `node-MainThread` `MainThread` `bun` `deno` の場合だけ `cmdline` を読む。argv[0]の次で `-` から始まらない最初の引数のファイル名を照合し、照合関数は `Option<AgentKind>` だけを返す。`environ` は開かない。
- スクリプト名で判定したプロセスは、直接の子に実行ファイル名で判定した同じkindの生存プロセスがあれば除く。それ以外は除かない。
- `stat` は最後の `)` より後ろを項目に分ける。状態 `Z` と `X` は一覧に入れず、`comm` が実行ファイル名の列と一致したものだけを `zombies` に数える。
- 途中で消えたプロセス(NotFound、ESRCH)は飛ばす。それ以外の理由で `stat` を読めないか壊れている場合と、`cmdline` が必要なのに読めないか空の場合は、`unreadable` に数える。スクリプト名が一致しない、または引数にスクリプトが無いプロセスは無関係と判断できるので数えない。
- `exe` を読めないだけでは `unreadable` に数えない。他のユーザーのプロセスでは普通に起こり(開発機では971個中438個)、数えると常に `partial` になるためである。この場合は `comm` で判断する。`comm` を変えている他ユーザーのAgentは見落とし得る。件数は「対応ルールで観測できた数」であり、全Agentの完全な検出を保証しないことを、READMEに書く(Owner決定)。
- `/proc` 自体が読めなければ `Err`。マウント表が読めなければ `MountTable::default()` を使う。`view_limited` は `proc_hides_pids != Some(false)`。
- CPUは `(utime + stime)の差 / CLK_TCK / 経過秒 × 100`。初回と `MAX_GAP_MS` を超えた後は `Pending`。`CLK_TCK` とページサイズは `rustix::param` から取る。
- `same_ns` は `/proc/self/ns/mnt` と対象の `ns/mnt` のリンク先が一致し、かつコンテナに属さないときだけ真。読めなければ偽。
- `resolve_project` の順序: `same_ns` でホームと一致すれば `Home`。`same_ns` でないか経路が安全でなければ、末尾が ` (deleted)` なら `Definite(UNVERIFIED)`、それ以外は `Dir(末尾の名前)`。安全なら、末尾が ` (deleted)` で `probe` がNotFoundなら `Deleted`、次に `.git` を持つ最も近い祖先を `Repo`(ホームなら `Home`)、無ければ `Dir`。`probe` がNotFound以外で失敗したら、そこで止めて `classify` の結果を返す。`.git` を調べる前にも `is_safe` で確かめる。
- `container_id` は、最も外側にある `docker-<64桁hex>.scope` または `docker/<64桁hex>` を採る。

**テスト補助(追記)とテスト:**

```rust
// tests/support/mod.rs
pub struct ProcSpec {
    pub pid: u32, pub ppid: u32, pub comm: &'static str, pub state: char, pub ticks: u64, pub start: u64,
    pub rss_pages: u64, pub exe: &'static str, pub cwd: PathBuf, pub cmdline: &'static str,
    pub cgroup: String, pub ns: &'static str,
}
impl Default for ProcSpec {
    fn default() -> Self {
        Self { pid: 1, ppid: 0, comm: "zsh", state: 'S', ticks: 0, start: 100, rss_pages: 10, exe: "/usr/bin/zsh",
            cwd: "/srv/x".into(), cmdline: "zsh\0", cgroup: "0::/user.slice\n".into(), ns: "mnt:[1]" }
    }
}
impl FakeRoot {
    pub fn proc(&self, p: ProcSpec) {
        let d = format!("proc/{}", p.pid);
        // 3番目以降の項目: state ppid ... utime(14) stime(15) ... starttime(22) vsize(23) rss(24)
        self.write(&format!("{d}/stat"), &format!("{} ({}) {} {} 0 0 0 0 0 0 0 0 0 {} 0 0 0 20 0 1 0 {} 0 {} 0\n",
            p.pid, p.comm, p.state, p.ppid, p.ticks, p.start, p.rss_pages));
        self.write(&format!("{d}/comm"), &format!("{}\n", p.comm));
        self.write(&format!("{d}/cmdline"), p.cmdline);
        self.write(&format!("{d}/environ"), "API_KEY=SENTINEL_SECRET\0");
        self.write(&format!("{d}/cgroup"), &p.cgroup);
        if !p.exe.is_empty() { self.link(&format!("{d}/exe"), p.exe); } // 空なら読めないexe
        self.link(&format!("{d}/cwd"), &p.cwd);
        self.link(&format!("{d}/ns/mnt"), p.ns);
    }
}
```

```rust
// tests/agents.rs
mod support;
use aye::{collect::{agents::*, storage::*}, model::*};
use std::{cell::RefCell, path::{Path, PathBuf}};
use support::*;

fn scan(f: &FakeRoot) -> AgentList {
    let mut l = AgentScanner::new(f.roots()).scan(at(0)).unwrap();
    l.agents.sort_by_key(|a| a.pid);
    l
}
fn pids(l: &AgentList) -> Vec<u32> { l.agents.iter().map(|a| a.pid).collect() }

#[test]
fn detects_each_agent_and_ignores_helpers() {
    let f = FakeRoot::new();
    for (pid, exe) in [(1, "/b/opencode"), (2, "/b/claude.exe"), (3, "/b/codex"), (4, "/b/agy"), (5, "/b/opencode-pty"), (6, "/b/zsh")] {
        f.proc(ProcSpec { pid, exe, comm: "MainThread", ..Default::default() });
    }
    let l = scan(&f);
    let kinds: Vec<_> = l.agents.iter().map(|a| a.kind.name()).collect();
    assert_eq!(kinds, ["opencode", "claude", "codex", "antigravity"]);
    assert!(l.is_complete() && l.agents.iter().all(|a| a.activity.status == Status::Unknown));
}

#[test]
fn node_wrapper_is_dropped_only_when_native_child_exists() {
    let f = FakeRoot::new();
    f.proc(ProcSpec { pid: 10, exe: "/b/node", cmdline: "node\0--x=1\0/a/bin/codex\0", ..Default::default() });
    f.proc(ProcSpec { pid: 11, ppid: 10, exe: "/b/codex", ..Default::default() });
    f.proc(ProcSpec { pid: 20, exe: "/b/node", cmdline: "node\0/a/bin/claude\0", ..Default::default() });
    f.proc(ProcSpec { pid: 30, exe: "/b/opencode", ..Default::default() });
    f.proc(ProcSpec { pid: 31, ppid: 30, exe: "/b/opencode", ..Default::default() });
    assert_eq!(pids(&scan(&f)), [11, 20, 30, 31]);
}

#[test]
fn zombies_count_only_known_agents() {
    let f = FakeRoot::new();
    f.proc(ProcSpec { pid: 1, exe: "/b/opencode", ..Default::default() });
    f.proc(ProcSpec { pid: 2, comm: "opencode", state: 'Z', exe: "", ..Default::default() });
    f.proc(ProcSpec { pid: 3, comm: "node", state: 'Z', exe: "", ..Default::default() });
    let l = scan(&f);
    assert_eq!((pids(&l), l.zombies), (vec![1], 1));
}

#[test]
fn unreadable_processes_make_the_list_partial() {
    let f = FakeRoot::new();
    f.proc(ProcSpec { pid: 1, exe: "/b/claude", ..Default::default() });
    f.proc(ProcSpec { pid: 2, ..Default::default() });
    f.deny("proc/2/stat");
    std::fs::create_dir(f.path("proc/3")).unwrap(); // 途中で消えたプロセス
    let l = scan(&f);
    assert_eq!((l.agents.len(), l.unreadable, l.is_complete()), (1, 1, false));
    // hidepidあり、/procの行なし、マウント表が読めない
    for mounts in [Some("2 1 0:5 / /proc rw - proc proc rw,hidepid=2\n"), Some("1 0 8:1 / / rw - ext4 a rw\n"), None] {
        let g = FakeRoot::new();
        match mounts {
            Some(m) => g.write("proc/self/mountinfo", m),
            None => g.deny("proc/self/mountinfo"),
        }
        let l = scan(&g);
        assert_eq!((l.agents.len(), l.unreadable, l.is_complete()), (0, 0, false), "{mounts:?}");
    }
}

#[test]
fn only_undeterminable_processes_count_as_unreadable() {
    let f = FakeRoot::new();
    f.proc(ProcSpec { pid: 1, comm: "daemon", exe: "", ..Default::default() }); // exeだけ不明: 無関係
    f.proc(ProcSpec { pid: 2, comm: "claude", exe: "", ..Default::default() }); // commで判定
    f.proc(ProcSpec { pid: 3, comm: "MainThread", exe: "", cmdline: "node\0/a/server.js\0", ..Default::default() }); // 無関係
    f.proc(ProcSpec { pid: 4, exe: "/b/node", cmdline: "node\0", ..Default::default() }); // スクリプトなし: 無関係
    let l = scan(&f);
    assert_eq!((pids(&l), l.unreadable, l.is_complete()), (vec![2], 0, true));
    f.proc(ProcSpec { pid: 5, exe: "/b/node", ..Default::default() });
    f.deny("proc/5/cmdline");
    f.proc(ProcSpec { pid: 6, comm: "node", exe: "", cmdline: "", ..Default::default() });
    let l = scan(&f);
    assert_eq!((pids(&l), l.unreadable, l.is_complete()), (vec![2], 2, false));
}

#[test]
fn cpu_is_pending_then_measured_and_resets() {
    let hz = rustix::param::clock_ticks_per_second();
    let f = FakeRoot::new();
    let mut s = AgentScanner::new(f.roots());
    let mut step = |ticks, start, ms| {
        f.proc(ProcSpec { exe: "/b/claude", ticks, start, ..Default::default() });
        let c = s.scan(at(ms)).unwrap().agents[0].cpu_percent.clone();
        (c.status, c.value)
    };
    assert_eq!(step(0, 100, 0), (Status::Pending, None));
    assert_eq!(step(hz, 100, 1_000), (Status::Ok, Some(100.0)));
    assert_eq!(step(hz * 9, 100, 7_001), (Status::Pending, None)); // 6秒超の空白
    assert_eq!(step(hz * 9, 200, 8_001), (Status::Pending, None)); // PIDの再利用
}

#[test]
fn comm_with_spaces_and_parens_is_parsed() {
    let f = FakeRoot::new();
    f.proc(ProcSpec { ppid: 42, comm: "a) S 1 (b", exe: "/b/claude", ..Default::default() });
    let a = scan(&f).agents.remove(0);
    assert_eq!(a.ppid, 42);
    assert_eq!(a.rss_bytes.value, Some(10 * rustix::param::page_size() as u64));
    assert_eq!(a.elapsed_secs.value, Some(1000 - 100 / rustix::param::clock_ticks_per_second()));
}

#[test]
fn project_resolution_uses_only_safe_paths() {
    let f = FakeRoot::new();
    f.write("proc/self/mountinfo", "1 0 8:1 / / rw - ext4 a rw\n2 1 0:9 / /nas rw - nfs4 h:/ rw\n3 1 0:8 / /auto rw - autofs x rw\n");
    let t = MountTable::read(&f.roots()).unwrap();
    let calls = RefCell::new(Vec::<PathBuf>::new());
    let get = |cwd: &str, same_ns: bool| {
        resolve_project(Path::new(cwd), same_ns, Some(Path::new("/h")), &t, &|p| {
            calls.borrow_mut().push(p.into());
            match p.to_str().unwrap() {
                "/h/app/.git" | "/h/odd (deleted)" => Ok(None),
                "/h/locked/.git" | "/h/hidden (deleted)" => Err(std::io::ErrorKind::PermissionDenied.into()),
                _ => Err(std::io::ErrorKind::NotFound.into()),
            }
        })
    };
    assert_eq!(get("/h", true), Ok(Project::Home));
    assert_eq!(get("/h/app/src", true), Ok(Project::Repo("app".into())));
    assert_eq!(get("/h/plain", true), Ok(Project::Dir("plain".into())));
    assert_eq!(get("/h/gone (deleted)", true), Ok(Project::Deleted));
    assert_eq!(get("/h/odd (deleted)", true), Ok(Project::Dir("odd (deleted)".into())));
    for cwd in ["/h/hidden (deleted)", "/h/locked/src"] {
        assert_eq!(get(cwd, true), Err(Failure::Definite(reason::PERMISSION)), "{cwd}");
    }
    calls.borrow_mut().clear();
    assert_eq!(get("/h/app/src", false), Ok(Project::Dir("src".into())));
    assert_eq!(get("/nas/repo/src", true), Ok(Project::Dir("src".into())));
    assert_eq!(get("/auto/x", true), Ok(Project::Dir("x".into())));
    assert_eq!(get("/nas/x (deleted)", true), Err(Failure::Definite(reason::UNVERIFIED)));
    assert!(calls.borrow().is_empty());
}

#[test]
fn container_agents_never_use_host_paths() {
    let f = FakeRoot::new();
    f.write("home/app/.git/HEAD", "");
    let cwd = f.path("home/app");
    let id = "a".repeat(64);
    f.proc(ProcSpec { pid: 1, exe: "/b/claude", cwd: cwd.clone(), ..Default::default() });
    f.proc(ProcSpec { pid: 2, exe: "/b/claude", cwd: cwd.clone(), ns: "mnt:[2]", ..Default::default() });
    f.proc(ProcSpec { pid: 3, exe: "/b/claude", cwd, cgroup: format!("0::/docker-{id}.scope\n"), ..Default::default() });
    let l = scan(&f);
    let got: Vec<_> = l.agents.iter().map(|a| a.project.value.clone().unwrap()).collect();
    assert_eq!(got, [Project::Repo("app".into()), Project::Dir("app".into()), Project::Dir("app".into())]);
    assert_eq!(l.agents[2].container_id, Some(id));
}

#[test]
fn container_id_from_cgroup() {
    let id = "a".repeat(64);
    assert_eq!(container_id(&format!("0::/user.slice/docker-{id}.scope/init")), Some(id.clone()));
    assert_eq!(container_id(&format!("5:cpu:/docker/{id}\n")), Some(id));
    assert_eq!(container_id("0::/user.slice/app.scope"), None);
}

#[test]
fn secrets_never_reach_the_model() {
    let f = FakeRoot::new();
    f.proc(ProcSpec { exe: "/b/node", cmdline: "node\0/a/bin/claude\0--key=SENTINEL_SECRET\0", ..Default::default() });
    let l = scan(&f);
    assert_eq!(l.agents.len(), 1);
    assert!(!format!("{l:?}{}", serde_json::to_string(&l).unwrap()).contains("SENTINEL_SECRET"));
}
```

---

### Task 4: OllamaとDockerの読み取り

**Files:** Create `src/collect/{http,docker,ollama}.rs`, `tests/http_sources.rs`。Modify `src/collect/mod.rs`(`pub mod docker; pub mod http; pub mod ollama;`), `tests/support/mod.rs`。

**確認コマンド:** `cargo test --test http_sources`。 **コミット:** `feat: Ollamaとコンテナ名の取得を追加`

**Consumes:** `Clock`、`Observed`、`Failure`、`classify`、`MountTable`、`Probe`、`resolve_local`。 **枠(Produces):**

```rust
// src/collect/http.rs
use crate::{clock::Clock, model::Failure};
use std::{net::SocketAddr, path::PathBuf, time::Duration};
pub const MAX_HEADER: usize = 16 * 1024;
pub const MAX_BODY: usize = 8 * 1024 * 1024;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint { Tcp(SocketAddr), Unix(PathBuf) }
/// 送れる要求をこの2つに限る
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api { DockerContainers, OllamaPs }
pub struct Deadline<'a> { clock: &'a dyn Clock, end_boot_ms: u64 }
impl<'a> Deadline<'a> {
    pub fn new(clock: &'a dyn Clock, timeout: Duration) -> Self { todo!() }
    /// 期限を過ぎていればTransient(TIMEOUT)
    pub fn remaining(&self) -> Result<Duration, Failure> { todo!() }
}
pub fn get(ep: &Endpoint, api: Api, deadline: &Deadline<'_>) -> Result<Vec<u8>, Failure> { todo!() }
/// 接続が閉じるまでに届いた全バイトから、完全な本文だけを返す
pub fn parse_response(raw: &[u8]) -> Result<Vec<u8>, Failure> { todo!() }
```

```rust
// src/collect/docker.rs
use super::{http::{Deadline, Endpoint}, storage::{MountTable, Probe}};
use crate::model::Failure;
use std::collections::BTreeMap;
/// 環境変数の値。外へ出さないため、DebugもSerializeも実装しない
#[derive(Clone, Default)]
pub struct DockerSource { pub docker_host: Option<String>, pub runtime_dir: Option<String> }
/// 安全と確かめ、リンクを解決し終えたパスだけを返す
pub fn docker_endpoint(src: &DockerSource, mounts: &MountTable, probe: Probe<'_>) -> Result<Endpoint, Failure> { todo!() }
/// コンテナID -> 名前(先頭の/を除く)
pub fn read_container_names(ep: &Endpoint, deadline: &Deadline<'_>) -> Result<BTreeMap<String, String>, Failure> { todo!() }
```

```rust
// src/collect/ollama.rs
use super::http::{Deadline, Endpoint};
use crate::{clock::Stamp, model::{Failure, Observed}};
use serde::Serialize;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement { Cpu, Gpu, Mixed { gpu_percent: u8 } }
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LoadedModel {
    pub name: String, pub quantization: Observed<String>, pub context_length: Observed<u64>,
    pub size_bytes: Observed<u64>, pub vram_bytes: Observed<u64>, pub placement: Observed<Placement>,
    /// 常にUnknown
    pub activity: Observed<String>,
}
pub fn ollama_endpoint(ollama_host: Option<&str>) -> Endpoint { todo!() }
pub fn read_loaded_models(ep: &Endpoint, deadline: &Deadline<'_>, now: Stamp) -> Result<Vec<LoadedModel>, Failure> { todo!() }
```

**決めておくこと:**

- 要求は `GET /containers/json` か `GET /api/ps` の `HTTP/1.1` で、付けるヘッダーは `Host: localhost`、`Connection: close`、`Accept: application/json` だけ。`HTTP/1.0` は、GoのサーバーがContent-Lengthの無い応答を接続の終了だけで区切り、途中切断を見分けられないため使わない。
- ソケットは最初から非ブロッキングで作る。接続、送信、受信の各待機は `rustix::event::poll` に `deadline.remaining()` を渡し、期限を更新しない。TCPの接続完了は `SO_ERROR` で確かめる。Unixソケットの接続が `EAGAIN` なら待たずに `Transient(TIMEOUT)`。`EINTR` は残り時間で再試行する。
- 受信は接続が閉じるまで続ける。ヘッダーの終わりが無いまま `MAX_HEADER` を超えるか、合計が `MAX_HEADER + MAX_BODY + 1MiB` を超えたら `Definite(INVALID)`。
- `parse_response` が受理するのは、`HTTP/1.0` または `HTTP/1.1` の200で、Content-Length 1個か `Transfer-Encoding: chunked` のどちらか一方だけを持つ応答。両方ある、重複する、どちらも無い、他のエンコーディング、余分なバイト、本文の上限超過は `Definite(INVALID)`。本文、終端チャンク、ヘッダーの途中で終われば `Transient(INCOMPLETE)`。chunkの拡張とtrailerは読み飛ばす。
- 200以外は、5xxが `Transient(HTTP)`、1xx・3xx・4xxが `Definite(HTTP)`。リダイレクトは追わない。
- JSONの誤りは `Definite(INVALID)`。`models` が無い応答も空一覧とせず `INVALID`。Docker応答は `Id` と `Names` だけの構造体で受け、`Names` が空の項目は除く。
- `DOCKER_HOST` は、`unix://` ならそのパスだけを候補とし、それ以外の値は `Unsupported(UNIX_ONLY)`。未設定なら `$XDG_RUNTIME_DIR/docker.sock`、`/var/run/docker.sock` の順。どの候補も `resolve_local` に通し、`NOT_FOUND` のときだけ次の候補へ進む。それ以外の失敗はそのまま返し、接続しない。接続には解決後のパスを使う。
- `OLLAMA_HOST` は `http://` の有無、末尾の `/`、ポートの省略(11434)を許し、`localhost` は `127.0.0.1` とみなす。ループバック以外、`https://`、解釈できない値は `127.0.0.1:11434`。名前解決はしない。
- Ollamaが返さなかった項目は `unavailable(NOT_REPORTED)`。`placement` は `size` と `size_vram` の両方があり `size > 0` のときだけ求める。

**テスト補助(追記)とテスト:**

```rust
// tests/support/mod.rs
use aye::collect::http::Endpoint;
use std::{io::{Read, Write}, net::TcpListener, os::unix::net::UnixListener, sync::{Arc, atomic::{AtomicBool, Ordering}}, thread::JoinHandle, time::Duration};

#[derive(Clone)]
pub enum Reply { Bytes(Vec<u8>), Drip(Vec<u8>, Duration), Silent }
pub fn ok_json(body: &str) -> Reply {
    Reply::Bytes(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes())
}
pub struct Server { pub endpoint: Endpoint, stop: Arc<AtomicBool>, seen: Arc<Mutex<Vec<String>>>, thread: Option<JoinHandle<()>> }
trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}
impl Server {
    pub fn tcp(reply: Reply) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let ep = Endpoint::Tcp(l.local_addr().unwrap());
        Self::start(ep, reply, move || {
            let (s, _) = l.accept().ok()?;
            s.set_nonblocking(false).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            Some(Box::new(s))
        })
    }
    pub fn unix(path: PathBuf, reply: Reply) -> Self {
        let l = UnixListener::bind(&path).unwrap();
        l.set_nonblocking(true).unwrap();
        Self::start(Endpoint::Unix(path), reply, move || {
            let (s, _) = l.accept().ok()?;
            s.set_nonblocking(false).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            Some(Box::new(s))
        })
    }
    fn start(endpoint: Endpoint, reply: Reply, accept: impl Fn() -> Option<Box<dyn Stream>> + Send + 'static) -> Self {
        let (stop, seen) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(vec![])));
        let (st, se) = (stop.clone(), seen.clone());
        let thread = std::thread::spawn(move || while !st.load(Ordering::Relaxed) {
            let Some(mut s) = accept() else { std::thread::sleep(Duration::from_millis(2)); continue };
            let (mut req, mut b) = (vec![], [0u8; 1024]);
            while !req.ends_with(b"\r\n\r\n") {
                match s.read(&mut b) { Ok(n) if n > 0 => req.extend(&b[..n]), _ => break }
            }
            se.lock().unwrap().push(String::from_utf8_lossy(&req).into_owned());
            match &reply {
                Reply::Bytes(r) => { let _ = s.write_all(r); }
                Reply::Drip(r, every) => for x in r {
                    if st.load(Ordering::Relaxed) || s.write_all(&[*x]).is_err() { break }
                    std::thread::sleep(*every);
                },
                Reply::Silent => while !st.load(Ordering::Relaxed) { std::thread::sleep(Duration::from_millis(2)); },
            }
        });
        Self { endpoint, stop, seen, thread: Some(thread) }
    }
    pub fn requests(&self) -> Vec<String> { self.seen.lock().unwrap().clone() }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}
pub fn closed_port() -> Endpoint {
    Endpoint::Tcp(TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap())
}
```

```rust
// tests/http_sources.rs
mod support;
use aye::{clock::*, collect::{docker::*, http::*, ollama::*, storage::MountTable}, model::*};
use std::{cell::RefCell, time::{Duration, Instant}};
use support::*;

fn models(s: &Endpoint, ms: u64) -> Result<Vec<LoadedModel>, Failure> {
    read_loaded_models(s, &Deadline::new(&SystemClock, Duration::from_millis(ms)), at(0))
}
fn tcp(s: &str) -> Endpoint { Endpoint::Tcp(s.parse().unwrap()) }

#[test]
fn ollama_models_report_placement_and_missing_fields() {
    let s = Server::tcp(ok_json(r#"{"models":[
        {"name":"a","size":100,"size_vram":0,"context_length":4096,"details":{"quantization_level":"F16"}},
        {"name":"b","size":100,"size_vram":100},{"name":"c","size":100,"size_vram":25},{"name":"d"}]}"#));
    let m = models(&s.endpoint, 1_000).unwrap();
    let p: Vec<_> = m.iter().map(|m| m.placement.value).collect();
    assert_eq!(p, [Some(Placement::Cpu), Some(Placement::Gpu), Some(Placement::Mixed { gpu_percent: 25 }), None]);
    assert_eq!(m[0].quantization.value.as_deref(), Some("F16"));
    assert_eq!((m[3].size_bytes.status, m[3].size_bytes.reason), (Status::Unavailable, Some(reason::NOT_REPORTED)));
    assert!(m.iter().all(|m| m.activity.status == Status::Unknown));
    let r = s.requests();
    assert!(r[0].starts_with("GET /api/ps HTTP/1.1\r\n"));
    assert!(!r[0].to_lowercase().contains("authorization"));
}

#[test]
fn empty_refused_and_malformed_are_distinct() {
    assert_eq!(models(&Server::tcp(ok_json(r#"{"models":[]}"#)).endpoint, 1_000), Ok(vec![]));
    assert_eq!(models(&closed_port(), 1_000), Err(Failure::Definite(reason::REFUSED)));
    for body in ["{}", "{", "[]"] {
        assert_eq!(models(&Server::tcp(ok_json(body)).endpoint, 1_000), Err(Failure::Definite(reason::INVALID)), "{body}");
    }
}

#[test]
fn silent_and_dripping_servers_cannot_extend_the_deadline() {
    let Reply::Bytes(b) = ok_json(r#"{"models":[]}"#) else { unreachable!() };
    for reply in [Reply::Silent, Reply::Drip(b, Duration::from_millis(50))] {
        let s = Server::tcp(reply);
        let t = Instant::now();
        assert_eq!(models(&s.endpoint, 200), Err(Failure::Transient(reason::TIMEOUT)));
        assert!(t.elapsed() < Duration::from_millis(600));
    }
}

#[test]
fn deadline_is_a_single_budget() {
    let c = FakeClock::default();
    c.set(at(1_000));
    let d = Deadline::new(&c, Duration::from_secs(2));
    c.set(Stamp { boot_ms: 2_500, unix_ms: 0 });
    assert_eq!(d.remaining(), Ok(Duration::from_millis(500)));
    c.set(at(3_000));
    assert_eq!(d.remaining(), Err(Failure::Transient(reason::TIMEOUT)));
    // 期限切れなら接続もしない
    let s = Server::tcp(ok_json(r#"{"models":[]}"#));
    assert_eq!(get(&s.endpoint, Api::OllamaPs, &d), Err(Failure::Transient(reason::TIMEOUT)));
    assert!(s.requests().is_empty());
}

#[test]
fn full_unix_backlog_does_not_block_connect() {
    use rustix::net::*;
    let f = FakeRoot::new();
    let path = f.path("full.sock");
    let addr = SocketAddrUnix::new(&path).unwrap();
    let new = || socket_with(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::NONBLOCK | SocketFlags::CLOEXEC, None).unwrap();
    let l = new();
    bind(&l, &addr).unwrap();
    listen(&l, 0).unwrap();
    let mut held = vec![];
    loop {
        let c = new();
        if connect(&c, &addr).is_err() { break }
        held.push(c);
        assert!(held.len() < 100);
    }
    let t = Instant::now();
    let r = read_container_names(&Endpoint::Unix(path), &Deadline::new(&SystemClock, Duration::from_millis(200)));
    assert_eq!(r, Err(Failure::Transient(reason::TIMEOUT)));
    assert!(t.elapsed() < Duration::from_millis(600));
}

#[test]
fn accepts_only_complete_unambiguous_messages() {
    let h = "HTTP/1.1 200 OK\r\n";
    let ok = |s: &str| parse_response(format!("{h}{s}").as_bytes());
    assert_eq!(ok("Content-Length: 2\r\n\r\n{}"), Ok(b"{}".to_vec()));
    assert_eq!(ok("transfer-encoding: chunked\r\n\r\n1;x=y\r\n{\r\n1\r\n}\r\n0\r\nT: v\r\n\r\n"), Ok(b"{}".to_vec()));
    for s in ["Content-Length: 3\r\n\r\n{}", "Transfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n", "Content-Le"] {
        assert_eq!(ok(s), Err(Failure::Transient(reason::INCOMPLETE)), "{s:?}");
    }
    for s in ["\r\n{}", "Content-Length: 1\r\n\r\n{}", "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}", "Content-Length: x\r\n\r\n{}",
        "Content-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n", "Transfer-Encoding: gzip\r\n\r\n{}",
        "Transfer-Encoding: chunked\r\n\r\nzz\r\n", "Content-Length: 8388609\r\n\r\n"] {
        assert_eq!(ok(s), Err(Failure::Definite(reason::INVALID)), "{s:?}");
    }
    let long = format!("X: {}\r\n\r\n", "a".repeat(MAX_HEADER));
    assert_eq!(ok(&long), Err(Failure::Definite(reason::INVALID)));
}

#[test]
fn http_statuses_are_classified_without_following() {
    for (line, want) in [("503 X", Failure::Transient(reason::HTTP)), ("404 X", Failure::Definite(reason::HTTP)), ("302 X\r\nLocation: http://192.0.2.1/", Failure::Definite(reason::HTTP))] {
        assert_eq!(parse_response(format!("HTTP/1.1 {line}\r\nContent-Length: 0\r\n\r\n").as_bytes()), Err(want));
    }
}

#[test]
fn docker_keeps_only_id_and_name() {
    let f = FakeRoot::new();
    let s = Server::unix(f.path("d.sock"), ok_json(r#"[{"Id":"aaa","Names":["/lab-g"],"Command":"SENTINEL_SECRET"},{"Id":"bbb","Names":[]}]"#));
    let n = read_container_names(&s.endpoint, &Deadline::new(&SystemClock, Duration::from_secs(1))).unwrap();
    assert_eq!(n.into_iter().collect::<Vec<_>>(), [("aaa".to_string(), "lab-g".to_string())]);
    assert!(s.requests()[0].starts_with("GET /containers/json HTTP/1.1\r\n"));
}

#[test]
fn endpoints_stay_local() {
    for h in [None, Some("0.0.0.0:9"), Some("http://192.0.2.1:1"), Some("https://127.0.0.1:1"), Some("example.com"), Some("127.0.0.1")] {
        assert_eq!(ollama_endpoint(h), tcp("127.0.0.1:11434"), "{h:?}");
    }
    assert_eq!(ollama_endpoint(Some("localhost:9")), tcp("127.0.0.1:9"));
    assert_eq!(ollama_endpoint(Some("http://127.0.0.1:9/")), tcp("127.0.0.1:9"));
    assert_eq!(ollama_endpoint(Some("[::1]:9")), tcp("[::1]:9"));
}

#[test]
fn docker_candidates_must_be_on_safe_mounts() {
    let f = FakeRoot::new();
    f.write("proc/self/mountinfo", "1 0 8:1 / / rw - ext4 a rw\n2 1 0:9 / /nas rw - nfs4 h:/ rw\n3 1 0:8 / /auto rw - autofs x rw\n");
    let t = MountTable::read(&f.roots()).unwrap();
    let calls = RefCell::new(0);
    let get = |host: Option<&str>, dir: Option<&str>| {
        *calls.borrow_mut() = 0;
        let src = DockerSource { docker_host: host.map(Into::into), runtime_dir: dir.map(Into::into) };
        docker_endpoint(&src, &t, &|p| {
            *calls.borrow_mut() += 1;
            match p.to_str().unwrap() {
                "/var/run" => Ok(Some("/run".into())),
                "/empty/docker.sock" | "/a/none.sock" => Err(std::io::ErrorKind::NotFound.into()),
                _ => Ok(None),
            }
        })
    };
    let unix = |p: &str| Ok(Endpoint::Unix(p.into()));
    assert_eq!(get(Some("unix:///a/b.sock"), Some("/r")), unix("/a/b.sock"));
    assert_eq!(get(None, Some("/r")), unix("/r/docker.sock"));
    assert_eq!(get(None, Some("/empty")), unix("/run/docker.sock"));
    assert_eq!(get(None, None), unix("/run/docker.sock"));
    assert_eq!(get(Some("unix:///a/none.sock"), Some("/r")), Err(Failure::Definite(reason::NOT_FOUND)));
    for (host, dir) in [(Some("unix:///nas/d.sock"), None), (Some("unix:///auto/d.sock"), None), (None, Some("/nas")), (None, Some("/auto"))] {
        assert_eq!(get(host, dir), Err(Failure::Definite(reason::UNVERIFIED)), "{host:?} {dir:?}");
        assert_eq!(*calls.borrow(), 0, "{host:?} {dir:?}");
    }
    assert_eq!(get(Some("tcp://192.0.2.1:2375"), None), Err(Failure::Unsupported(reason::UNIX_ONLY)));
    assert_eq!(*calls.borrow(), 0);
}
```

---

### Task 5: 共有状態、推移、警告、行のまとめ

**Files:** Create `src/{history,alerts,store,view}.rs`, `tests/{timeline,view,store}.rs`。Modify `src/lib.rs`(`pub mod alerts; pub mod history; pub mod store; pub mod view;`), `tests/support/mod.rs`。

**確認コマンド:** `cargo test --test timeline --test view --test store`。 **コミット:** `feat: 共有状態と推移・警告を追加`

**Consumes:** Task 1〜4の公開関数。 **枠(Produces):**

```rust
// src/history.rs
use std::collections::VecDeque;
/// 10秒ごとの平均。最大600区間。時刻はすべてboot_ms
#[derive(Clone, Debug, Default)]
pub struct Series { buckets: VecDeque<(u64, f64, u32)> }
impl Series {
    pub fn push(&mut self, boot_ms: u64, value: f64) { todo!() }
    /// 古い順に常にn件。右端が現在の区間で、値の無い区間はNone
    pub fn last(&self, boot_ms: u64, n: usize) -> Vec<Option<f64>> { todo!() }
}
/// memoryは使用率(%)
#[derive(Clone, Debug, Default)]
pub struct History { pub cpu: Series, pub memory: Series }
```

```rust
// src/alerts.rs
use crate::collect::agents::{Agent, AgentKind};
use serde::Serialize;
use std::collections::HashMap;
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Alert { pub kind: AgentKind, pub pid: u32, pub sustained_cpu: Option<f64>, pub cwd_deleted: bool }
#[derive(Default)]
pub struct CpuWatch { since: HashMap<(u32, u64), u64>, last_boot_ms: Option<u64> }
impl CpuWatch {
    /// 新しい計測に成功したときだけ呼ぶ
    pub fn observe(&mut self, agents: &[Agent], boot_ms: u64) { todo!() }
    /// 走査に失敗したときに呼ぶ
    pub fn reset(&mut self) { todo!() }
    /// 重い順
    pub fn alerts(&self, agents: &[Agent], boot_ms: u64) -> Vec<Alert> { todo!() }
}
```

```rust
// src/store.rs
use crate::{alerts::Alert, clock::{Clock, Stamp}, history::History, model::Observed};
use crate::collect::{Roots, agents::AgentList, docker::DockerSource, gpu::Gpu, http::Endpoint, ollama::LoadedModel, resources::{Host, Memory}, storage::Filesystem};
use serde::Serialize;
use std::{collections::BTreeMap, sync::Arc, time::Duration};
#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub schema_version: u32,
    pub taken_at_ms: u64,
    pub host: Observed<Host>, pub uptime_secs: Observed<f64>,
    pub cpu_percent: Observed<f64>, pub memory: Observed<Memory>, pub load: Observed<[f64; 3]>,
    pub filesystems: Observed<Vec<Filesystem>>, pub gpus: Observed<Vec<Gpu>>,
    pub agents: Observed<AgentList>, pub container_names: Observed<BTreeMap<String, String>>,
    pub ollama: Observed<Vec<LoadedModel>>,
    /// 常にUnsupported
    pub cloud_llm: Observed<String>,
    pub alerts: Vec<Alert>,
}
impl Snapshot {
    /// schema_versionは1。cloud_llm以外はPending
    pub fn empty(now: Stamp) -> Self { todo!() }
    /// 各値にagedを適用し、外側がStaleなら内側のOkもStaleにする。失効した警告も消す
    pub fn aged(&self, now: Stamp, fast_ms: u64, slow_ms: u64) -> Self { todo!() }
}
#[derive(Clone)]
pub struct Config {
    pub roots: Roots, pub docker: DockerSource, pub ollama: Endpoint,
    pub fast: Duration, pub slow: Duration, pub http_timeout: Duration, pub clock: Arc<dyn Clock>,
}
impl Config { pub fn from_env() -> Self { todo!() } }
pub struct Store { config: Config, state: std::sync::Mutex<State>, changed: std::sync::Condvar }
struct State { snapshot: Snapshot, history: History, cycles: BTreeMap<&'static str, u32> }
impl Store {
    pub fn start(config: Config) -> Arc<Store> { todo!() }
    pub fn now(&self) -> Stamp { todo!() }
    pub fn snapshot(&self) -> Snapshot { todo!() }
    pub fn history(&self) -> History { todo!() }
    /// resourcesとagentsが2周、他が1周するか、期限が来るまで待つ
    pub fn wait_ready(&self, timeout: Duration) { todo!() }
}
/// fがpanicしたらon_panicを呼んでfalseを返す
pub fn run_guarded(f: impl FnOnce(), on_panic: impl FnOnce()) -> bool { todo!() }
```

```rust
// src/view.rs
use crate::{alerts::Alert, collect::agents::{Agent, AgentList}, model::Observed, store::Snapshot};
#[allow(clippy::large_enum_variant)]
pub enum Row<'a> {
    Agent(&'a Agent),
    Container { id: &'a str, label: String, agents: Vec<&'a Agent>, cpu: Observed<f64>, rss: Observed<u64> },
}
pub fn agent_rows(s: &Snapshot) -> Vec<Row<'_>> { todo!() }
/// "30"、一部しか見えなければ "30+ partial"
pub fn agent_count(l: &AgentList) -> String { todo!() }
/// Agentが0件のときの説明。1件以上ならNone
pub fn no_agents_message(l: &AgentList) -> Option<String> { todo!() }
/// 1つでも欠ければ合計を出さない
pub fn total<T: Clone + std::iter::Sum<T>>(values: &[&Observed<T>]) -> Observed<T> { todo!() }
pub fn fmt_bytes(n: u64) -> String { todo!() }
pub fn fmt_duration(secs: u64) -> String { todo!() }
pub fn short<T>(o: &Observed<T>, f: impl Fn(&T) -> String) -> String { todo!() }
pub fn clean(s: &str) -> String { todo!() }
/// 末尾を…で省き、表示幅をwidthに揃える
pub fn fit_head(s: &str, width: usize) -> String { todo!() }
/// 先頭を…で省き、表示幅をwidthに揃える
pub fn fit_tail(s: &str, width: usize) -> String { todo!() }
pub fn alert_line(alerts: &[Alert]) -> Option<String> { todo!() }
```

**決めておくこと:**

- スレッドは `resources`(host、uptime、CPU、メモリ、Load、GPU)、`storage`、`agents`、`docker`、`ollama` の5本だけ。前の3つは `fast`、残りは `slow` 間隔。収集中はロックを持たない。スレッドは `Weak<Store>` を持ち、`Store` が破棄されたら次の周期で終わる。応答がなくても作り直さず、終了時に `join` しない。
- 各周期を `run_guarded` で囲み、panicしたら担当する値を `Definite(INTERNAL)` で更新して次の周期へ進む。
- `docker` は、周期ごとに `MountTable::read` と `docker_endpoint` からやり直す。失敗したら接続せず、その `Failure` で更新する。後からDockerが起動した場合にも追従できる。
- `State` の警告は `agents` の各周期の終わりに作り直す。走査の失敗とpanicでは、先に `CpuWatch::reset` を呼ぶ。
- `Snapshot::aged` は、適用後の `agents` が `Ok` でないか、`agents` の `observed_boot_ms` から `MAX_GAP_MS` を超えていれば、`alerts` を空にする。`Store::snapshot` は必ず `aged` を通すので、収集スレッドが止まっていても古い警告は残らない。
- 推移には、その周期で新しく計測できた値だけを入れる。失敗、`Pending`、`Stale` では何も入れない。
- `CpuWatch` は90%以上が続いた開始時刻を `(pid, start_ticks)` ごとに持つ。90%未満、未計測、前回から `MAX_GAP_MS` を超える空白で捨てる。300,000ms以上続いたら警告。`cwd_deleted` はホスト側だけを見る。`alerts` も、最後の `observe` から `MAX_GAP_MS` を超えていたら高CPUの警告を出さない。
- 警告の順は、両方該当、高CPUのみ、削除のみ。同順位はCPUの大きい順。同じプロセスは1件にまとめる。
- `total` は、全件 `Ok` なら和、1件でも `Stale` を含み残りが `Ok` なら和を `Stale`、欠けが `Pending` だけなら `Pending`、それ以外と空の入力は `Unavailable(PARTIAL)`。観測時刻は最も古いものを使う。
- コンテナの表示名はDockerの名前。`container_names` が `Stale` なら末尾に `~`。名前が無ければIDの先頭12文字。
- 行はCPU、RSS、pidの順に並べる(前2つは降順、値の無いものは最後)。コンテナのpidは最小のものを使う。
- `no_agents_message` は、完全なら `No supported agents detected (supported: opencode, claude, codex, antigravity)`、一部なら `No supported agents visible (partial scan)`。
- `short`: `Ok` は値、`Stale` は値に `~`、`Pending` は `...`、`Unavailable` は `n/a`、`Unsupported` は `unsup`、`Unknown` は `?`。
- `clean` は制御文字を `?` に置き換える。`fit_*` は `clean` を通してから幅を揃える。`fmt_bytes` は1024単位で、10未満のG以上は小数1桁、それ以外は整数。`fmt_duration` は最大の単位だけを切り捨てで出す。

**テスト補助(追記)とテスト:**

```rust
// tests/support/mod.rs
use aye::{alerts::Alert, collect::{agents::*, docker::DockerSource, gpu::Gpu, ollama::*, resources::*, storage::*}, model::*, store::*};

pub fn agent(pid: u32, kind: AgentKind, cpu: Option<f64>, rss_mib: u64, project: Project) -> Agent {
    let t = at(0);
    Agent {
        kind, pid, ppid: 7, start_ticks: 1,
        cpu_percent: cpu.map_or(Observed::pending("proc"), |c| Observed::ok(c, "proc", t)),
        rss_bytes: Observed::ok(rss_mib << 20, "proc", t), elapsed_secs: Observed::ok(3_700, "proc", t),
        project: Observed::ok(project, "proc", t), container_id: None,
        activity: Observed::unknown("proc", reason::NOT_OBSERVABLE),
    }
}
/// 30 Agent(ホスト28、コンテナlab-gに2)、ゾンビ18、行数29
pub fn snapshot() -> Snapshot {
    let t = at(0);
    let id = "a".repeat(64);
    let mut agents = vec![
        agent(1234567, AgentKind::Opencode, Some(100.0), 1126, Project::Deleted),
        agent(2000, AgentKind::Claude, Some(6.0), 229, Project::Repo("my-app".into())),
    ];
    for pid in [2101, 2102] {
        let mut a = agent(pid, AgentKind::Opencode, Some(0.5), 115, Project::Dir("work".into()));
        a.container_id = Some(id.clone());
        agents.push(a);
    }
    agents.extend((1..=26).map(|n| agent(3000 + n, AgentKind::Opencode, Some(0.0), 10, Project::Dir(format!("p{n}")))));
    let mut s = Snapshot::empty(t);
    s.host = Observed::ok(Host { os: "Test OS".into(), kernel: "7.0".into(), hostname: "box".into(), cpu_model: "Test CPU".into(), cpu_count: 24 }, "proc", t);
    s.uptime_secs = Observed::ok(90_000.0, "proc", t);
    s.cpu_percent = Observed::ok(12.0, "proc", t);
    s.memory = Observed::ok(Memory { total: 60 << 30, used: 35 << 30, swap_total: 8 << 30, swap_used: 1 << 30 }, "proc", t);
    s.load = Observed::ok([1.92, 2.1, 1.88], "proc", t);
    s.filesystems = Observed::ok(vec![
        Filesystem { mount: "/".into(), fs_type: "ext4".into(), usage: Observed::ok(DiskUsage { total: 100 << 30, used: 41 << 30, percent: 41.0 }, "statvfs", t) },
        Filesystem { mount: "/nas".into(), fs_type: "nfs4".into(), usage: Observed::unsupported("mountinfo", reason::REMOTE) },
    ], "mountinfo", t);
    s.gpus = Observed::ok(vec![Gpu { name: "Intel (i915)".into(), usage_percent: Observed::unsupported("sysfs", reason::NOT_SUPPORTED) }], "sysfs", t);
    s.agents = Observed::ok(AgentList { agents, zombies: 18, ..Default::default() }, "proc", t);
    s.container_names = Observed::ok([(id, "lab-g".to_string())].into(), "docker", t);
    s.ollama = Observed::ok(vec![LoadedModel {
        name: "bge-m3".into(), quantization: Observed::ok("F16".into(), "ollama", t), context_length: Observed::ok(4096, "ollama", t),
        size_bytes: Observed::ok(1 << 30, "ollama", t), vram_bytes: Observed::ok(0, "ollama", t),
        placement: Observed::ok(Placement::Cpu, "ollama", t), activity: Observed::unknown("ollama", reason::NOT_OBSERVABLE),
    }], "ollama", t);
    s.alerts = vec![Alert { kind: AgentKind::Opencode, pid: 1234567, sustained_cpu: Some(100.0), cwd_deleted: true }];
    s
}
pub fn config(f: &FakeRoot, ollama: Endpoint) -> Config {
    f.write("proc/meminfo", "MemTotal: 1000 kB\nMemAvailable: 400 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n");
    Config {
        roots: f.roots(), ollama,
        docker: DockerSource { docker_host: Some(format!("unix://{}", f.path("home/d.sock").display())), runtime_dir: None },
        fast: Duration::from_millis(20), slow: Duration::from_millis(50), http_timeout: Duration::from_millis(200),
        clock: Arc::new(SystemClock),
    }
}
pub fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..400 {
        if cond() { return }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out: {what}");
}
```

```rust
// tests/timeline.rs
mod support;
use aye::{alerts::*, collect::agents::*, history::*, model::*};
use support::*;

fn hot(cpu: Option<f64>) -> Vec<Agent> { vec![agent(1, AgentKind::Claude, cpu, 1, Project::Home)] }
/// fromからtoまで2秒間隔で観測する
fn run(w: &mut CpuWatch, from: u64, to: u64, cpu: Option<f64>) {
    for t in (from..=to).step_by(2_000) { w.observe(&hot(cpu), t); }
}

#[test]
fn series_averages_buckets_and_leaves_gaps_empty() {
    let mut s = Series::default();
    s.push(0, 10.0);
    s.push(2_000, 30.0);
    s.push(30_000, 50.0);
    assert_eq!(s.last(30_000, 5), [None, Some(20.0), None, None, Some(50.0)]);
    assert_eq!(s.last(50_000, 3), [Some(50.0), None, None]);
}

#[test]
fn series_survives_a_long_suspend_and_stays_bounded() {
    let mut s = Series::default();
    s.push(0, 1.0);
    s.push(864_000_000, 2.0);
    assert_eq!(s.last(864_000_000, 2), [None, Some(2.0)]);
    for n in 0..700 { s.push(900_000_000 + n * 10_000, 1.0); }
    assert_eq!(s.last(900_000_000 + 699 * 10_000, 700).iter().flatten().count(), 600);
}

#[test]
fn alert_fires_at_five_minutes_not_before() {
    let mut w = CpuWatch::default();
    run(&mut w, 0, 298_000, Some(95.0));
    assert!(w.alerts(&hot(Some(95.0)), 298_000).is_empty());
    run(&mut w, 300_000, 300_000, Some(95.0));
    assert_eq!(w.alerts(&hot(Some(95.0)), 300_000)[0].sustained_cpu, Some(95.0));
    assert!(w.alerts(&hot(Some(95.0)), 306_001).is_empty());
}

#[test]
fn dip_missing_value_failure_and_suspend_restart_the_clock() {
    type Break = fn(&mut CpuWatch);
    let breaks: [(&str, Break, u64); 4] = [
        ("dip", |w| w.observe(&hot(Some(50.0)), 200_000), 202_000),
        ("missing", |w| w.observe(&hot(None), 200_000), 202_000),
        ("failure", |w| w.reset(), 202_000),
        ("suspend", |_| (), 900_000),
    ];
    for (name, brk, resume) in breaks {
        let mut w = CpuWatch::default();
        run(&mut w, 0, 198_000, Some(95.0));
        brk(&mut w);
        run(&mut w, resume, resume + 298_000, Some(95.0));
        assert!(w.alerts(&hot(Some(95.0)), resume + 298_000).is_empty(), "{name}");
        run(&mut w, resume + 300_000, resume + 300_000, Some(95.0));
        assert_eq!(w.alerts(&hot(Some(95.0)), resume + 300_000).len(), 1, "{name}");
    }
}

#[test]
fn deleted_cwd_alerts_only_on_the_host() {
    let host = agent(1, AgentKind::Claude, None, 1, Project::Deleted);
    let mut inside = agent(2, AgentKind::Claude, None, 1, Project::Deleted);
    inside.container_id = Some("a".repeat(64));
    let a = CpuWatch::default().alerts(&[host, inside], 0);
    assert_eq!(a, [Alert { kind: AgentKind::Claude, pid: 1, sustained_cpu: None, cwd_deleted: true }]);
}

#[test]
fn stale_outer_value_marks_inner_values() {
    let s = snapshot();
    let old = s.aged(at(6_001), 2_000, 10_000);
    let a = &old.agents.value.as_ref().unwrap().agents[0];
    assert_eq!((old.agents.status, a.cpu_percent.status, a.activity.status), (Status::Stale, Status::Stale, Status::Unknown));
    assert_eq!(old.filesystems.value.as_ref().unwrap()[0].usage.status, Status::Stale);
    assert_eq!(old.ollama.status, Status::Ok);
    let late = s.aged(at(30_001), 2_000, 10_000);
    assert_eq!(late.ollama.value.as_ref().unwrap()[0].size_bytes.status, Status::Stale);
}

#[test]
fn cached_alerts_expire_with_their_observation() {
    let s = snapshot();
    assert_eq!(s.aged(at(6_000), 2_000, 10_000).alerts.len(), 1);
    assert!(s.aged(at(6_001), 2_000, 10_000).alerts.is_empty());
    // agentsがOkのままでも、6秒を超えた警告は残さない
    let slow = s.aged(at(6_001), 60_000, 60_000);
    assert_eq!((slow.agents.status, slow.alerts.len()), (Status::Ok, 0));
    // 6秒以内でも、agentsが失効していれば残さない
    assert!(s.aged(at(1_501), 500, 10_000).alerts.is_empty());
    let mut gone = snapshot();
    gone.agents = Observed::unavailable("proc", reason::INTERNAL);
    assert!(gone.aged(at(0), 2_000, 10_000).alerts.is_empty());
}
```

```rust
// tests/view.rs
mod support;
use aye::{alerts::*, collect::agents::*, model::*, view::*};
use support::*;

#[test]
fn containers_are_grouped_and_sorted_with_host_agents() {
    let mut s = snapshot();
    s.agents.value.as_mut().unwrap().agents[1].cpu_percent = Observed::pending("proc");
    let rows = agent_rows(&s);
    assert_eq!(rows.len(), 29);
    assert!(matches!(rows[0], Row::Agent(a) if a.pid == 1234567));
    let Row::Container { label, agents, cpu, rss, .. } = &rows[1] else { panic!("container expected") };
    assert_eq!((label.as_str(), agents.len(), cpu.value, rss.value), ("lab-g", 2, Some(1.0), Some(230 << 20)));
    assert!(matches!(rows[28], Row::Agent(a) if a.pid == 2000));
}

#[test]
fn incomplete_totals_never_look_complete() {
    let ok = |v: f64| Observed::ok(v, "proc", at(0));
    let gone = Observed::<f64>::unavailable("proc", reason::PERMISSION);
    let wait = Observed::<f64>::pending("proc");
    let stale = ok(3.0).aged(at(6_001), 2_000);
    let t = |v: &[&Observed<f64>]| { let o = total(v); (o.status, o.value) };
    assert_eq!(t(&[&ok(30.0), &ok(1.0)]), (Status::Ok, Some(31.0)));
    assert_eq!(t(&[&ok(30.0), &gone]), (Status::Unavailable, None));
    assert_eq!(t(&[&gone, &gone]), (Status::Unavailable, None));
    assert_eq!(t(&[&wait, &gone]), (Status::Unavailable, None));
    assert_eq!(t(&[&ok(30.0), &wait]), (Status::Pending, None));
    assert_eq!(t(&[&ok(30.0), &stale]), (Status::Stale, Some(33.0)));
    assert_eq!(t(&[]), (Status::Unavailable, None));
}

#[test]
fn container_label_shows_stale_and_missing_names() {
    let label = |s: &aye::store::Snapshot| agent_rows(s).into_iter().find_map(|r| match r {
        Row::Container { label, .. } => Some(label),
        _ => None,
    }).unwrap();
    let mut s = snapshot();
    s.container_names.status = Status::Stale;
    assert_eq!(label(&s), "lab-g~");
    s.container_names = Observed::unavailable("docker", reason::REFUSED);
    assert_eq!(label(&s), "a".repeat(12));
}

#[test]
fn partial_scans_are_not_reported_as_none() {
    let mut l = AgentList::default();
    assert!(no_agents_message(&l).unwrap().starts_with("No supported agents detected"));
    l.unreadable = 1;
    assert_eq!(no_agents_message(&l).unwrap(), "No supported agents visible (partial scan)");
    l.agents = snapshot().agents.value.unwrap().agents;
    assert_eq!((agent_count(&l).as_str(), no_agents_message(&l)), ("30+ partial", None));
}

#[test]
fn text_is_cleaned_and_fitted_by_display_width() {
    assert_eq!(clean("a\u{1b}[31mb\n"), "a?[31mb?");
    assert_eq!(fit_tail("runtime-lab-697fcdb-g", 12), "…b-697fcdb-g");
    assert_eq!(fit_head("日本語名", 5), "日本…");
    assert_eq!(fit_head("日本語名", 4), "日… ");
    assert_eq!(fit_head("ab", 4), "ab  ");
    assert_eq!([fmt_bytes(1126 << 20), fmt_bytes(229 << 20), fmt_bytes(35 << 30)], ["1.1G", "229M", "35G"]);
    assert_eq!([28, 2_160, 3_700, 5_400_000].map(fmt_duration), ["28s", "36m", "1h", "62d"]);
}

#[test]
fn every_status_has_a_distinct_short_form() {
    let f = |o: &Observed<u8>| short(o, |v| v.to_string());
    let ok = Observed::ok(5, "x", at(0));
    let got = [f(&ok), f(&ok.aged(at(7), 2)), f(&Observed::pending("x")), f(&Observed::unavailable("x", "y")),
        f(&Observed::unsupported("x", "y")), f(&Observed::unknown("x", "y"))];
    assert_eq!(got, ["5", "5~", "...", "n/a", "unsup", "?"]);
}

#[test]
fn reasons_merge_into_one_line() {
    let both = Alert { kind: AgentKind::Opencode, pid: 1234567, sustained_cpu: Some(100.0), cwd_deleted: true };
    let other = Alert { kind: AgentKind::Claude, pid: 2, sustained_cpu: None, cwd_deleted: true };
    assert_eq!(alert_line(&[]), None);
    assert_eq!(alert_line(std::slice::from_ref(&other)).unwrap(), "! claude 2: cwd deleted");
    assert_eq!(alert_line(&[both, other]).unwrap(), "! opencode 1234567: 100% CPU, cwd deleted (+1 more)");
}
```

```rust
// tests/store.rs
mod support;
use aye::{model::*, store::*, view::*};
use std::{sync::Arc, time::{Duration, Instant}};
use support::*;

#[test]
fn hanging_ollama_does_not_block_resources() {
    let (f, s) = (FakeRoot::new(), Server::tcp(Reply::Silent));
    let store = Store::start(config(&f, s.endpoint.clone()));
    wait_until("memory", || store.snapshot().memory.status == Status::Ok);
    let first = store.snapshot().memory.observed_boot_ms;
    wait_until("memory refresh", || store.snapshot().memory.observed_boot_ms > first);
    assert_ne!(store.snapshot().ollama.status, Status::Ok);
}

#[test]
fn docker_failure_keeps_container_agents_visible() {
    let f = FakeRoot::new();
    let id = "b".repeat(64);
    f.proc(ProcSpec { exe: "/b/claude", cgroup: format!("0::/docker-{id}.scope\n"), ..Default::default() });
    let store = Store::start(config(&f, closed_port()));
    store.wait_ready(Duration::from_secs(2));
    let s = store.snapshot();
    assert_eq!((s.container_names.status, s.ollama.status), (Status::Unavailable, Status::Unavailable));
    assert!(matches!(&agent_rows(&s)[0], Row::Container { label, .. } if *label == "b".repeat(12)));
}

#[test]
fn docker_socket_on_an_unsafe_mount_is_never_contacted() {
    for (fs, want, contacted) in [("ext4", Status::Ok, true), ("nfs4", Status::Unavailable, false), ("autofs", Status::Unavailable, false)] {
        let f = FakeRoot::new();
        let s = Server::unix(f.path("home/d.sock"), ok_json(r#"[{"Id":"aaa","Names":["/lab-g"]}]"#));
        f.write("proc/self/mountinfo", &format!("{MOUNTS}3 1 0:9 / {} rw - {fs} x rw\n", f.path("home").display()));
        let store = Store::start(config(&f, closed_port()));
        store.wait_ready(Duration::from_secs(2));
        let names = store.snapshot().container_names;
        assert_eq!((names.status, !s.requests().is_empty()), (want, contacted), "{fs}");
        if !contacted { assert_eq!(names.reason, Some(reason::UNVERIFIED), "{fs}"); }
    }
}

#[test]
fn alerts_disappear_when_the_agent_collector_stops() {
    let f = FakeRoot::new();
    f.proc(ProcSpec { exe: "/b/claude", cwd: "/srv/aye-test-gone (deleted)".into(), ..Default::default() });
    let clock = Arc::new(FakeClock::default());
    let mut c = config(&f, closed_port());
    c.clock = clock.clone();
    c.fast = Duration::from_secs(3_600); // 2周目を起こさない
    let store = Store::start(c);
    wait_until("alert", || store.snapshot().alerts.len() == 1);
    clock.set(at(6_000));
    assert_eq!(store.snapshot().alerts.len(), 1);
    clock.set(at(6_001));
    assert!(store.snapshot().alerts.is_empty());
}

#[test]
fn wait_ready_returns_at_its_deadline() {
    let (f, s) = (FakeRoot::new(), Server::tcp(Reply::Silent));
    let mut c = config(&f, s.endpoint.clone());
    c.http_timeout = Duration::from_millis(800);
    let store = Store::start(c);
    let t = Instant::now();
    store.wait_ready(Duration::from_millis(100));
    assert!((Duration::from_millis(90)..Duration::from_millis(500)).contains(&t.elapsed()));
}

#[test]
fn a_panicking_cycle_is_contained() {
    let mut reported = 0;
    assert!(!run_guarded(|| panic!("boom"), || reported += 1));
    assert!(run_guarded(|| (), || reported += 1));
    assert_eq!(reported, 1);
}
```

---

### Task 6: CLIとJSON

**Files:** Create `src/cli.rs`, `tests/cli.rs`。Modify `src/main.rs`(`aye::cli::run` を呼ぶだけ), `src/lib.rs`(`pub mod cli;`)。

**確認コマンド:** `cargo test --test cli`。 **コミット:** `feat: CLIとJSON出力を追加`

**Consumes:** `Store`、`Config`、`Snapshot`、`view` の関数。 **枠(Produces):**

```rust
// src/cli.rs
use crate::store::Snapshot;
use std::{ffi::OsString, process::ExitCode};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command { Tui, Status { json: bool }, Agents { json: bool }, Llms { json: bool }, Doctor }
pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode { todo!() }
/// TuiはこのAPIの対象外
pub fn render(cmd: Command, s: &Snapshot) -> String { todo!() }
```

**決めておくこと:**

- CLIでは `fast` を500msにして `Store::start` し、`wait_ready(3秒)` の後に1回だけ出力する。
- JSONは `status` が `Snapshot` 全体、`agents` が `schema_version` `taken_at_ms` `agents` `container_names`、`llms` が `schema_version` `taken_at_ms` `ollama` `cloud_llm`。
- `doctor` は1行に1項目で、項目名、状態、取得元、固定の理由だけを出す。`agents` 行には、走査が不完全なら `partial` と `unreadable` の件数を添える。検出対象のAgent名も並べる。接続先は出さない。
- `agents` のテキスト出力は、`Agents: <agent_count>` の行、一覧(コンテナ行の下に内訳を字下げ)、`Zombies: N`、`RSS may include shared memory` の順。0件なら `no_agents_message`。
- 出力は `writeln!` を使い、`BrokenPipe` は終了コード0で静かに終える。引数の誤りはclapの既定どおり2。TUIは標準入力と標準出力の両方が端末でなければ `aye: the TUI needs a terminal; try 'aye status'` を標準エラーに出し、1で終える。端末の場合の処理はTask 7でつなぎ、それまでは同じく1で終える。

**REDの例外:** `aye` を起動するテストでは、子プロセスが `todo!()` で落ちるため、呼び出し側は `assert` の失敗になる。子プロセスの標準エラーに `not yet implemented` が出ていることを1回確かめればよい。

**テスト:**

```rust
// tests/cli.rs
mod support;
use aye::{cli::*, model::*};
use serde_json::Value;
use std::process::{Command as Proc, Output, Stdio};
use support::*;

fn aye(args: &[&str]) -> Output {
    Proc::new(env!("CARGO_BIN_EXE_aye")).args(args)
        .env("OLLAMA_HOST", "127.0.0.1:1").env("DOCKER_HOST", "unix:///SENTINEL_SECRET/d.sock")
        .stdin(Stdio::null()).output().unwrap()
}
fn text(b: &[u8]) -> String { String::from_utf8(b.to_vec()).unwrap() }
fn keys(v: &Value) -> Vec<&str> { let mut k: Vec<_> = v.as_object().unwrap().keys().map(String::as_str).collect(); k.sort(); k }

#[test]
fn status_json_has_state_for_every_value() {
    let o = aye(&["status", "--json"]);
    assert_eq!(o.status.code(), Some(0));
    let j: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!((&j["schema_version"], &j["cpu_percent"]["status"], &j["ollama"]["status"]), (&1.into(), &"ok".into(), &"unavailable".into()));
    for (k, v) in j.as_object().unwrap() {
        if !["schema_version", "taken_at_ms", "alerts"].contains(&k.as_str()) {
            assert_eq!(keys(v), ["observed_at_ms", "reason", "source", "status", "value"], "{k}");
        }
    }
}

#[test]
fn agents_and_llms_json_are_subsets() {
    let j = |c| serde_json::from_str::<Value>(&render(c, &snapshot())).unwrap();
    assert_eq!(keys(&j(Command::Agents { json: true })), ["agents", "container_names", "schema_version", "taken_at_ms"]);
    assert_eq!(keys(&j(Command::Llms { json: true })), ["cloud_llm", "ollama", "schema_version", "taken_at_ms"]);
}

#[test]
fn configured_endpoints_never_leak() {
    for args in [&["doctor"][..], &["status"], &["status", "--json"], &["agents", "--json"], &["llms"]] {
        let o = aye(args);
        assert_eq!(o.status.code(), Some(0), "{args:?}");
        assert!(!format!("{}{}", text(&o.stdout), text(&o.stderr)).contains("SENTINEL_SECRET"), "{args:?}");
    }
}

#[test]
fn doctor_explains_failures() {
    let out = text(&aye(&["doctor"]).stdout);
    let line = |k: &str| out.lines().find(|l| l.contains(k)).unwrap_or_else(|| panic!("{k}: {out}")).to_string();
    assert!(line("ollama").contains("unavailable") && line("ollama").contains(reason::REFUSED));
    // ルートがoverlayなどの環境では、存在確認の前にUNVERIFIEDになる
    let docker = line("container_names");
    assert!(docker.contains("unavailable") && (docker.contains(reason::NOT_FOUND) || docker.contains(reason::UNVERIFIED)));
}

#[test]
fn text_and_json_agree_on_missing_and_partial_values() {
    let mut s = snapshot();
    s.cpu_percent = Observed::pending("proc");
    let l = s.agents.value.as_mut().unwrap();
    l.unreadable = 2;
    l.agents[2].cpu_percent = Observed::unavailable("proc", reason::PERMISSION);
    let status = render(Command::Status { json: false }, &s);
    assert!(status.lines().any(|l| l.contains("CPU") && l.contains("...")), "{status}");
    let agents = render(Command::Agents { json: false }, &s);
    assert!(agents.contains("Agents: 30+ partial") && agents.contains("Zombies: 18"));
    assert!(agents.lines().any(|l| l.contains("lab-g") && l.contains("n/a")), "{agents}");
    let j: Value = serde_json::from_str(&render(Command::Status { json: true }, &s)).unwrap();
    assert_eq!((&j["cpu_percent"]["status"], &j["agents"]["value"]["unreadable"]), (&"pending".into(), &2.into()));
}

#[test]
fn loaded_model_is_never_called_inferencing() {
    let t = render(Command::Llms { json: false }, &snapshot());
    assert!(t.contains("loaded") && t.contains("activity Unknown") && !t.to_lowercase().contains("inferencing"), "{t}");
}

#[test]
fn closed_pipe_is_quiet() {
    let o = Proc::new("sh").args(["-c", "\"$0\" status --json | true", env!("CARGO_BIN_EXE_aye")])
        .env("OLLAMA_HOST", "127.0.0.1:1").env("DOCKER_HOST", "unix:///none/d.sock").output().unwrap();
    assert_eq!(text(&o.stderr), "");
}

#[test]
fn bad_usage_and_missing_terminal_have_clear_exit_codes() {
    assert_eq!(aye(&["nope"]).status.code(), Some(2));
    let o = aye(&[]);
    assert_eq!((o.status.code(), text(&o.stderr).contains("needs a terminal")), (Some(1), true));
}
```

---

### Task 7: TUIの骨格とOverview

**Files:** Create `src/tui/{mod,app,overview,widgets}.rs`, `examples/terminal_probe.rs`, `tests/tui_overview.rs`。Modify `src/cli.rs`, `src/lib.rs`(`pub mod tui;`), `tests/support/mod.rs`。`src/tui/mod.rs` に `pub mod app; mod overview; pub mod widgets;`。

**確認コマンド:** `cargo test --test tui_overview`。 **コミット:** `feat: TUIとOverview画面を追加`

**Consumes:** `Store`、`Snapshot`、`History`、`view` の関数。 **枠(Produces):**

```rust
// src/tui/app.rs
use crate::store::Snapshot;
use ratatui::crossterm::event::KeyEvent;
use std::collections::BTreeSet;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen { #[default] Overview, System, Resources, Agents, Llms }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { None, Quit }
#[derive(Clone, Debug, Default)]
pub struct App {
    pub screen: Screen,
    /// 画面を移るとNoneに戻る
    pub selected: Option<usize>,
    /// 内訳を開いたコンテナID
    pub expanded: BTreeSet<String>,
    /// 詳細を開いたAgentの(pid, start_ticks)
    pub detail: Option<(u32, u64)>,
}
impl App {
    pub fn on_key(&mut self, key: KeyEvent, s: &Snapshot) -> Action { todo!() }
    /// 描画の前に毎回呼ぶ
    pub fn clamp(&mut self, s: &Snapshot) { todo!() }
}
```

```rust
// src/tui/widgets.rs
/// 上段、下段。0〜100%固定で16段階
pub fn graph(values: &[Option<f64>]) -> [String; 2] { todo!() }
```

```rust
// src/tui/mod.rs
use crate::{clock::Stamp, history::History, store::{Snapshot, Store}};
use ratatui::{DefaultTerminal, Frame};
use std::sync::Arc;
/// clockは表示用のHH:MM:SS、nowは推移の右端
pub fn draw(f: &mut Frame, s: &Snapshot, h: &History, app: &app::App, now: Stamp, clock: &str) { todo!() }
/// どの経路で抜けても端末を復元する
pub fn with_terminal<R>(f: impl FnOnce(&mut DefaultTerminal) -> std::io::Result<R>) -> std::io::Result<R> { todo!() }
pub fn run(store: Arc<Store>) -> std::io::Result<()> { todo!() }
```

**決めておくこと:**

- 配置は設計書6章の見本どおり。幅90以上で4タイルを横一列、AGENTSとLLMSを横並び(左58%)。タイルは高さ4。
- 余った高さはAGENTSへ回す。足りなければ本文を仮想バッファに描いて、選択行が見える位置まで縦に動かす。選択なしなら先頭を表示する。警告は常に最下行に固定する。
- Agent行の列は、名前12(幅90以上では24)、CPU 5、RSS 7、間隔2、残りがPROJECT。Agent名とPROJECTは `fit_head`、コンテナ名は末尾の違いが分かるよう `fit_tail`。コンテナ行のPROJECT欄は `2 agents`。幅44未満でPROJECT、幅32未満でRSSも省く。
- 幅24未満または高さ6未満は `Terminal too small` だけを描く(入る分だけ)。
- `graph` は値があれば最低1段は描き、`None` は空白。
- 値が `Ok` 以外のとき、タイルの見出しは `CPU Pending` のように状態を語で出す。`Stale` は `CPU 12% Stale`。AGENTSの見出しは `agent_count` で、対応ルールで観測できた数を表す。`agents` や `ollama` が `Unavailable` なら欄内に `Unavailable: <理由>` を出し、0件とは表示しない。Agent 0件は `no_agents_message`。
- コンテナ行のRSSは合計値だが、Overviewでは幅の都合で目安である旨を省き、AI Agents画面、CLI、READMEで示す。
- 色は、CPUとメモリのグラフをシアン、ディスクのバーを緑(80%以上は黄)、警告を黄、補助情報を暗い灰色とする。
- 選択できる行は、OverviewではAGENTSの表示行に続けてLLMSの行。Agent画面では一覧の行。最初の `↓` で先頭を選ぶ。Overviewの `Enter` はAI AgentsまたはLLMsへ移る。
- `run` は、最大250msのイベント待ち、`SIGINT`/`SIGTERM`/`SIGHUP` のフラグ確認、キー入力か秒の変わり目での再描画を繰り返す。
- panicフックは、メインスレッドでは端末を復元してから既定の表示を行い、収集スレッドでは何も出さない。`ratatui::init()` のフックは全スレッドで端末を復元してしまうため、`with_terminal` は呼び出し前のフックを保存し、`ratatui::init()` の後で自前のフックに置き換え、抜けるときに戻す。

**テスト補助(追記)とテスト:**

```rust
// tests/support/mod.rs
use aye::{history::History, tui::{self, app::*}};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, crossterm::event::{KeyCode, KeyEvent, KeyModifiers}};

pub fn screen(app: &App, s: &Snapshot, w: u16, h: u16) -> Buffer {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut hist = History::default();
    hist.cpu.push(0, 12.0);
    t.draw(|f| tui::draw(f, s, &hist, app, at(0), "12:40:05")).unwrap();
    t.backend().buffer().clone()
}
pub fn lines(b: &Buffer) -> Vec<String> {
    (0..b.area.height).map(|y| (0..b.area.width).map(|x| b[(x, y)].symbol()).collect()).collect()
}
pub fn show(app: &App, s: &Snapshot, w: u16, h: u16) -> String { lines(&screen(app, s, w, h)).join("\n") }
pub fn press(app: &mut App, s: &Snapshot, codes: &[KeyCode]) -> Action {
    let mut last = Action::None;
    for c in codes { last = app.on_key(KeyEvent::new(*c, KeyModifiers::NONE), s); app.clamp(s); }
    last
}
```

```rust
// tests/tui_overview.rs
mod support;
use aye::{collect::agents::*, model::*, tui::{app::*, widgets::graph}};
use ratatui::crossterm::event::{KeyCode::*, KeyEvent, KeyModifiers};
use support::*;

const ALERT: &str = "! opencode 1234567: 100% CPU, cwd deleted";

#[test]
fn graph_scales_to_two_rows() {
    let g = graph(&[None, Some(0.0), Some(50.0), Some(100.0)]);
    assert_eq!(g, ["   █", " ▁██"]);
}

#[test]
fn overview_narrow_44x19() {
    let l = lines(&screen(&App::default(), &snapshot(), 44, 19));
    assert!(l[0].starts_with("Aye  Overview") && l[0].ends_with("12:40:05"));
    assert!(l[18].starts_with(ALERT));
    let t = l.join("\n");
    for want in ["CPU 12%", "MEM 35/60G", "41%", "Intel (i915)", "usage Unsupported", "AGENTS 30", "(deleted)", "my-app", "2 agents", "+26 more", "LLMS 1", "activity Unknown"] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

#[test]
fn overview_wide_100x12() {
    let l = lines(&screen(&App::default(), &snapshot(), 100, 12));
    assert!(l.iter().any(|l| ["CPU", "MEM", "DISK", "GPU"].iter().all(|t| l.contains(t))));
    assert!(l.iter().any(|l| l.contains("AGENTS 30") && l.contains("LLMS 1")));
    assert!(l[11].starts_with(ALERT));
}

#[test]
fn missing_values_are_named_not_zero() {
    let mut s = snapshot();
    s.cpu_percent = Observed::pending("proc");
    s.ollama = Observed::unavailable("ollama", reason::REFUSED);
    s.agents.value.as_mut().unwrap().unreadable = 1;
    let t = show(&App::default(), &s, 60, 24);
    for want in ["CPU Pending", "Unavailable: connection refused", "AGENTS 30+ partial"] { assert!(t.contains(want), "{want}\n{t}"); }
    s.agents = Observed::unavailable("proc", reason::PERMISSION);
    let t = show(&App::default(), &s.aged(at(0), 2_000, 10_000), 60, 24);
    assert!(t.contains("Unavailable: permission denied") && !t.contains("AGENTS 0"), "{t}");
    let t = show(&App::default(), &snapshot().aged(at(6_001), 2_000, 10_000), 60, 24);
    assert!(t.contains("CPU 12% Stale"), "{t}");
}

#[test]
fn short_terminal_scrolls_but_keeps_the_alert() {
    let (mut app, s) = (App::default(), snapshot());
    let before = lines(&screen(&app, &s, 44, 10));
    assert!(before.join("\n").contains("CPU 12%") && !before.join("\n").contains("(deleted)"));
    press(&mut app, &s, &[Down]);
    let after = lines(&screen(&app, &s, 44, 10));
    assert!(after.join("\n").contains("(deleted)"));
    assert!(before[9].starts_with(ALERT) && after[9].starts_with(ALERT));
}

#[test]
fn columns_drop_when_narrow_and_no_size_panics() {
    let (app, s) = (App::default(), snapshot());
    let (w44, w40, w30) = (show(&app, &s, 44, 19), show(&app, &s, 40, 19), show(&app, &s, 30, 19));
    assert!(w44.contains("my-app") && w44.contains("229M"));
    assert!(!w40.contains("my-app") && w40.contains("229M"));
    assert!(!w30.contains("229M") && w30.contains("claude"));
    assert!(show(&app, &s, 23, 19).contains("Terminal too small"));
    assert!(show(&app, &s, 44, 5).contains("Terminal too small"));
    for w in 1..=120 { for h in 1..=40 { screen(&app, &s, w, h); } }
}

#[test]
fn hostile_names_do_not_break_columns() {
    let mut s = snapshot();
    let l = s.agents.value.as_mut().unwrap();
    l.agents[0].project = Observed::ok(Project::Dir("\u{1b}[2J日本語のとても長い名前".into()), "proc", at(0));
    s.container_names.value.as_mut().unwrap().values_mut().for_each(|v| *v = "全角の\nとても長いコンテナ名".into());
    let b = screen(&App::default(), &s, 44, 19);
    for y in 10..=13 {
        assert_eq!((b[(0, y)].symbol(), b[(43, y)].symbol()), ("│", "│"), "{}", lines(&b).join("\n"));
    }
    assert!(!lines(&b).concat().chars().any(char::is_control));
}

#[test]
fn selection_is_clamped_when_agents_exit() {
    let (mut app, mut s) = (App::default(), snapshot());
    app.screen = Screen::Agents;
    press(&mut app, &s, &[Down; 5]);
    assert_eq!(app.selected, Some(4));
    s.agents.value.as_mut().unwrap().agents.truncate(1);
    app.clamp(&s);
    assert_eq!(app.selected, Some(0));
    s.agents.value.as_mut().unwrap().agents.clear();
    app.clamp(&s);
    assert_eq!(app.selected, None);
    screen(&app, &s, 80, 24);
}

#[test]
fn keys_switch_screens_and_quit() {
    let (mut app, s) = (App::default(), snapshot());
    press(&mut app, &s, &[Char('2')]);
    assert_eq!(app.screen, Screen::System);
    press(&mut app, &s, &[Tab]);
    assert_eq!(app.screen, Screen::Resources);
    press(&mut app, &s, &[BackTab, BackTab]);
    assert_eq!(app.screen, Screen::Overview);
    press(&mut app, &s, &[Down, Enter]);
    assert_eq!((app.screen, app.selected), (Screen::Agents, None));
    assert_eq!(press(&mut app, &s, &[Char('q')]), Action::Quit);
    assert_eq!(app.on_key(KeyEvent::new(Char('c'), KeyModifiers::CONTROL), &s), Action::Quit);
}
```

**端末復元の確認**(GREENの後、コミットの前):

```rust
// examples/terminal_probe.rs
//! 端末復元の確認用。引数: main(本体でpanic) / worker(別スレッドでpanic)
fn main() -> std::io::Result<()> {
    let worker = std::env::args().nth(1).as_deref() == Some("worker");
    aye::tui::with_terminal(|t| {
        t.draw(|f| f.render_widget("probe", f.area()))?;
        if !worker { panic!("probe main") }
        let _ = std::thread::spawn(|| panic!("probe worker")).join();
        std::thread::sleep(std::time::Duration::from_secs(2));
        Ok(())
    })
}
```

- [ ] `cargo build --examples --bins` の後、専用サーバー `tmux -L aye-test new-session -d -x 100 -y 30` を作り、`stty -g` の出力を控える。
- [ ] `target/debug/aye` を起動し、`q`、`Ctrl+C`、別の端末からの `kill -TERM`、`kill -HUP` で終える。毎回、`stty -g` が控えと一致し、`capture-pane -p` に元のシェル画面が戻ることを確認する。
- [ ] `target/debug/examples/terminal_probe main` の後、`stty -g` が控えと一致し、`probe main` のpanic表示が読めることを確認する。
- [ ] `target/debug/examples/terminal_probe worker` の実行中は画面に `probe` だけが見え、終了後も `probe worker` の文字が無く、`stty -g` が一致することを確認する。
- [ ] `tmux -L aye-test kill-server` で、この確認用サーバーだけを閉じる。

---

### Task 8: 残り4画面

**Files:** Create `src/tui/screens.rs`, `tests/tui_screens.rs`。Modify `src/tui/{mod,app}.rs`(`mod screens;`)。

**確認コマンド:** `cargo test --test tui_screens`。 **コミット:** `feat: 詳細4画面を追加`

**Consumes:** Task 7の `App`、`draw`、テスト補助。 **Produces:** `draw` が5画面すべてを描く。公開する型は増やさない。

このTaskに新しい枠は無い。Task 7の時点で4画面は見出しだけを描くため、**REDは期待する文字列が無いという `assert` の失敗**とする。`every_screen_draws_at_every_size` だけは最初から通ってよい。

**決めておくこと:**

- **System Info**: OS、Kernel、Host、Uptime、CPU(型番とコア数)、Memory、Swap、Storage、GPUを1項目1行で出す。
- **Resource Usage**: CPUとメモリの推移(横幅いっぱい、各2段)、Swap、Load Average、マウントごとのバー、GPU使用率。リモートマウントは `/nas  nfs4  Unsupported`。
- **AI Agents**: 列は名前、PID、PPID、CPU、RSS、UP、PROJECT。幅72未満でPPID、64未満でUP、54未満でPIDを省き、その後はOverviewと同じ規則に従う。見出しは `AGENTS 30 live, 18 zombies`(一部なら `30+ partial live`)。最下部に `RSS may include shared memory`。
- コンテナ行で `Enter` を押すと内訳を開閉し、内訳のPROJECTは `work (in container)` とする。Agent行で `Enter` を押すと全項目と `Activity: Unknown` を出し、`Esc` で戻る。詳細を開いたAgentが消えたら一覧に戻る。
- **LLMs**: `LOCAL (Ollama)` と `CLOUD` の2区画。Localは名前、`loaded`、量子化、Context長、サイズ、VRAM、配置、`activity Unknown` を出し、返されなかった項目は `n/a`。0件なら `No models loaded`、接続できなければ `Unavailable: <理由>`。Cloudは `Unsupported`。
- 縦に収まらない画面は、選択行に合わせてスクロールする。選択行の無い画面では `↑` `↓` で1行ずつ動かし、`selected` を先頭行の位置として使う。

**テスト:**

```rust
// tests/tui_screens.rs
mod support;
use aye::{collect::agents::AgentList, model::*, tui::app::*};
use ratatui::crossterm::event::KeyCode::*;
use support::*;

fn on(screen: Screen) -> App { App { screen, ..Default::default() } }
fn has(t: &str, wants: &[&str]) { for w in wants { assert!(t.contains(w), "{w}\n{t}"); } }

#[test]
fn every_screen_draws_at_every_size() {
    let s = snapshot();
    for sc in [Screen::System, Screen::Resources, Screen::Agents, Screen::Llms] {
        for w in (1..=120).step_by(3) { for h in 1..=40 { screen(&on(sc), &s, w, h); } }
    }
}

#[test]
fn system_and_resources_show_measured_and_unsupported_values() {
    let s = snapshot();
    has(&show(&on(Screen::System), &s, 80, 24), &["Test OS", "7.0", "box", "1d", "Test CPU", "24", "60G", "Intel (i915)"]);
    has(&show(&on(Screen::Resources), &s, 80, 24), &["12%", "1.92", "41%", "/nas", "nfs4", "Unsupported"]);
}

#[test]
fn container_row_expands_in_place() {
    let (mut app, s) = (on(Screen::Agents), snapshot());
    assert!(!show(&app, &s, 100, 24).contains("work (in container)"));
    press(&mut app, &s, &[Down, Down, Down, Enter]);
    has(&show(&app, &s, 100, 24), &["lab-g", "work (in container)"]);
    press(&mut app, &s, &[Enter]);
    assert!(!show(&app, &s, 100, 24).contains("work (in container)"));
}

#[test]
fn agent_detail_opens_and_closes() {
    let (mut app, mut s) = (on(Screen::Agents), snapshot());
    press(&mut app, &s, &[Down, Down, Enter]);
    assert_eq!(app.detail, Some((2000, 1)));
    has(&show(&app, &s, 80, 24), &["2000", "my-app", "Activity: Unknown"]);
    press(&mut app, &s, &[Esc]);
    assert_eq!(app.detail, None);
    press(&mut app, &s, &[Enter]);
    s.agents.value.as_mut().unwrap().agents.remove(1);
    app.clamp(&s);
    assert_eq!(app.detail, None);
}

#[test]
fn zombies_partial_and_empty_states_are_explicit() {
    let mut s = snapshot();
    has(&show(&on(Screen::Agents), &s, 100, 24), &["AGENTS 30 live, 18 zombies", "RSS may include shared memory"]);
    s.agents = Observed::ok(AgentList::default(), "proc", at(0));
    has(&show(&on(Screen::Agents), &s, 100, 24), &["No supported agents detected"]);
    s.agents.value.as_mut().unwrap().view_limited = true;
    has(&show(&on(Screen::Agents), &s, 100, 24), &["No supported agents visible (partial scan)"]);
}

#[test]
fn llm_states_look_different() {
    let mut s = snapshot();
    s.ollama.value.as_mut().unwrap()[0].vram_bytes = Observed::unavailable("ollama", reason::NOT_REPORTED);
    let t = show(&on(Screen::Llms), &s, 100, 24);
    has(&t, &["LOCAL (Ollama)", "CLOUD", "Unsupported", "bge-m3", "loaded", "F16", "4096", "n/a", "activity Unknown"]);
    assert!(!t.to_lowercase().contains("inferencing"));
    s.ollama = Observed::ok(vec![], "ollama", at(0));
    has(&show(&on(Screen::Llms), &s, 100, 24), &["No models loaded"]);
    s.ollama = Observed::unavailable("ollama", reason::REFUSED);
    has(&show(&on(Screen::Llms), &s, 100, 24), &["Unavailable: connection refused"]);
}

#[test]
fn long_agent_list_scrolls_to_selection() {
    let (mut app, s) = (on(Screen::Agents), snapshot());
    assert!(!show(&app, &s, 60, 10).contains("p26"));
    press(&mut app, &s, &[Down; 29]);
    assert_eq!(app.selected, Some(28));
    assert!(show(&app, &s, 60, 10).contains("p26"));
}
```

---

### Task 9: 実機検証、負荷の実測、README

**Files:** Create `README.md`, `docs/verification/<実施日>-mvp.md`。不具合があれば、該当するソースと再現テスト。

**コミット:** `docs: READMEとMVPの検証記録を追加`

利用者のOllama、Docker、既存のAgentは止めない。停止や無応答は、Aye側の `OLLAMA_HOST` と `DOCKER_HOST` を別の先へ向けて再現する。検証記録にユーザー名、ホスト名、個人のプロジェクト名、コンテナ名、パス、接続先を書かない。確かめられなかった項目は `未検証` と理由を書き、合格としない。

- [ ] **Step 1:** `cargo build --release` を行い、`target/release/aye doctor` で各項目の状態を記録する。
- [ ] **Step 2:** `status --json` を `free -b`、`df -B1 /`、`ps`、Ollamaの `/api/ps`、`docker ps` と突き合わせる。メモリの差は2%以内、ディスク総量とロード済みモデルは一致を合格とする。
- [ ] **Step 3:** 専用のtmuxサーバーの100×30と44×19で5画面を操作し、`capture-pane -p` で数値、枠、警告を確認する。
- [ ] **Step 4:** Codexを起動して検出を確かめ、終了後は次の更新で一覧から消えることを確認する。Claude Code、OpenCode、Antigravityは起動中のもので確認する。
- [ ] **Step 5:** 閉じたポート、応答しないローカルサーバー、存在しないソケットをそれぞれ指定し、10秒間、画面の時刻が進み続け、`q` を押して1秒以内に終わることを確認する。
- [ ] **Step 6:** TUIを10分間動かし、`/proc/<pid>/stat` のCPU時間の差から平均CPU使用率を求め、開始1分後と終了時のRSS、全プロセス数、Agent数、更新間隔を記録する。RSSが増え続けていれば原因を調べる。
- [ ] **Step 7:** README(日本語)に、概要、ビルドと起動、キー操作、CLI、対象のAgentと取得元、状態の意味、実測した負荷を書く。Agentの件数は対応ルールで観測できた数であり、全Agentの完全な検出を保証しないこと、`partial` が無くても見落としはあり得ることを、件数の説明と制約の両方に明記する。ほかの制約として、Intel GPUの使用率、リモートマウントの容量、Antigravity IDE版、Docker以外のコンテナ、推論状態、RSSの重複、見えないプロセスがある場合の表示、`comm` を変えている他ユーザーのAgentを見落とし得ること、安全と確認できない場所のDockerソケットは使わないことを挙げる。
- [ ] **Step 8:** 下の対応表の9項目について、結果を検証記録に書く。
- [ ] **Step 9:** 共通手順の全体確認を通し、コミットする。

**Issue #1「MVP受入条件」との対応:**

| # | 受入条件 | 自動テスト | 実機での確認 |
| --- | --- | --- | --- |
| 1 | 5画面の操作・終了 | `keys_switch_screens_and_quit`、`every_screen_draws_at_every_size` | Task 9 Step 3 |
| 2 | 実測に基づく更新、初回を0%としない | `cpu_uses_delta_and_does_not_double_count_guest`、`missing_values_are_named_not_zero` | Step 2 |
| 3 | Agentの起動・終了、未検出と未対応の区別 | `detects_each_agent_and_ignores_helpers`、`only_undeterminable_processes_count_as_unreadable`、`partial_scans_are_not_reported_as_none` | Step 4 |
| 4 | ロード済みと推論中の区別、停止時も継続 | `llm_states_look_different`、`hanging_ollama_does_not_block_resources` | Step 5 |
| 5 | GPU等の非対応・権限不足・不在 | `gpu_states_are_distinct` | Step 1 |
| 6 | 秘密情報を出さない、制御しない | `secrets_never_reach_the_model`、`docker_keeps_only_id_and_name`、`configured_endpoints_never_leak` | Step 1 |
| 7 | 端末の復元 | なし(実際の端末が必要) | Task 7の端末復元の確認 |
| 8 | テストと実機検証、負荷の記録 | 全体確認コマンド | Step 6 |
| 9 | READMEへの記録 | なし(文書) | Step 7 |
