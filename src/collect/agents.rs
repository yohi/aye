use super::{
    INVALID, Roots, classify,
    resources::read_uptime,
    storage::{MountTable, Probe, probe_link, resolve_local},
};
use crate::{
    clock::Stamp,
    model::{Failure, MAX_GAP_MS, Observed, reason},
};
use serde::Serialize;
use std::{
    collections::HashMap,
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

const SOURCE: &str = "proc";
/// カーネルが、削除されたファイルへのリンク先に付ける接尾辞
const DELETED: &[u8] = b" (deleted)";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Opencode,
    Claude,
    Codex,
    Antigravity,
}

impl AgentKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Opencode => "opencode",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
        }
    }
}

struct Rule {
    kind: AgentKind,
    exes: &'static [&'static str],
    scripts: &'static [&'static str],
}

const RULES: &[Rule] = &[
    Rule {
        kind: AgentKind::Opencode,
        exes: &["opencode", "opencode.exe", "opencode2", "opencode2.exe"],
        scripts: &["opencode"],
    },
    Rule {
        kind: AgentKind::Claude,
        exes: &["claude", "claude.exe"],
        scripts: &["claude"],
    },
    Rule {
        kind: AgentKind::Codex,
        exes: &["codex"],
        scripts: &["codex", "codex.js"],
    },
    Rule {
        kind: AgentKind::Antigravity,
        exes: &["agy"],
        scripts: &[],
    },
];

/// スクリプトを実行する環境の実行ファイル名
const RUNTIMES: &[&str] = &["node", "bun", "deno"];
/// 実行ファイル名が読めない場合に、実行環境とみなすcomm
const RUNTIME_COMMS: &[&str] = &["node", "node-MainThread", "MainThread", "bun", "deno"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Project {
    Repo(String),
    Dir(String),
    Home,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Agent {
    pub kind: AgentKind,
    pub pid: u32,
    pub ppid: u32,
    pub start_ticks: u64,
    pub cpu_percent: Observed<f64>,
    pub rss_bytes: Observed<u64>,
    pub elapsed_secs: Observed<u64>,
    pub project: Observed<Project>,
    pub container_id: Option<String>,
    /// 常にUnknown
    pub activity: Observed<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct AgentList {
    pub agents: Vec<Agent>,
    pub zombies: usize,
    /// 必要な情報を読めず、Agentかどうか判定できなかったプロセス数
    pub unreadable: usize,
    /// hidepidで隠れているか、その有無を確認できない
    pub view_limited: bool,
}

/// unreadableが0で、view_limitedが偽のときだけ完全
impl AgentList {
    pub fn is_complete(&self) -> bool {
        self.unreadable == 0 && !self.view_limited
    }
}

pub struct AgentScanner {
    roots: Roots,
    prev: HashMap<(u32, u64), (u64, Stamp)>,
}

impl AgentScanner {
    pub fn new(roots: Roots) -> Self {
        Self {
            roots,
            prev: HashMap::new(),
        }
    }

    pub fn scan(&mut self, now: Stamp) -> Result<AgentList, Failure> {
        let mounts = MountTable::read(&self.roots).unwrap_or_default();
        let mut list = AgentList {
            view_limited: mounts.proc_hides_pids != Some(false),
            ..Default::default()
        };
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&self.roots.proc).map_err(|e| classify(&e))? {
            let entry = entry.map_err(|e| classify(&e))?;
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
                continue;
            };
            match inspect(&entry.path(), pid) {
                Seen::Agent(c) => found.push(c),
                Seen::Zombie => list.zombies += 1,
                Seen::Unreadable => list.unreadable += 1,
                Seen::Other => {}
            }
        }

        // 本体を子に持つ起動用プロセスを除く
        let natives: Vec<(u32, AgentKind)> = found
            .iter()
            .filter(|c| !c.by_script)
            .map(|c| (c.stat.ppid, c.kind))
            .collect();
        found.retain(|c| !(c.by_script && natives.contains(&(c.pid, c.kind))));

        let uptime = read_uptime(&self.roots);
        let hz = rustix::param::clock_ticks_per_second();
        let page = rustix::param::page_size() as u64;
        let self_ns = std::fs::read_link(self.roots.proc.join("self/ns/mnt")).ok();
        let mut seen = HashMap::new();
        for c in found {
            let Stat {
                ppid,
                ticks,
                start,
                rss_pages,
                ..
            } = c.stat;
            let mut cpu_percent = Observed::pending(SOURCE);
            if let Some(&(before, at)) = self.prev.get(&(c.pid, start)) {
                let ms = now.boot_ms.saturating_sub(at.boot_ms);
                if let Some(used) = ticks.checked_sub(before)
                    && ms > 0
                    && ms <= MAX_GAP_MS
                {
                    let percent = used as f64 / hz as f64 / (ms as f64 / 1_000.0) * 100.0;
                    cpu_percent = Observed::ok(percent, SOURCE, now);
                }
            }
            seen.insert((c.pid, start), (ticks, now));

            let cgroup = std::fs::read(c.dir.join("cgroup")).ok();
            let container_id = cgroup
                .as_deref()
                .and_then(|b| container_id(&String::from_utf8_lossy(b)));
            // コンテナに属するか分からないプロセスも、ホストの経路は使わない
            let same_ns = cgroup.is_some()
                && container_id.is_none()
                && self_ns.is_some()
                && std::fs::read_link(c.dir.join("ns/mnt")).ok() == self_ns;
            let project = std::fs::read_link(c.dir.join("cwd"))
                .map_err(|e| classify(&e))
                .and_then(|cwd| {
                    let home = self.roots.home.as_deref();
                    resolve_project(&cwd, same_ns, home, &mounts, &probe_link)
                });

            list.agents.push(Agent {
                kind: c.kind,
                pid: c.pid,
                ppid,
                start_ticks: start,
                cpu_percent,
                rss_bytes: Observed::from_result(
                    rss_pages.checked_mul(page).ok_or(INVALID),
                    SOURCE,
                    now,
                ),
                elapsed_secs: Observed::from_result(
                    uptime.map(|up| (up as u64).saturating_sub(start / hz)),
                    SOURCE,
                    now,
                ),
                project: Observed::from_result(project, SOURCE, now),
                container_id,
                activity: Observed::unknown(SOURCE, reason::NOT_OBSERVABLE),
            });
        }
        self.prev = seen;
        Ok(list)
    }
}

struct Stat {
    comm: String,
    state: u8,
    ppid: u32,
    ticks: u64,
    start: u64,
    rss_pages: u64,
}

fn parse_stat(bytes: &[u8]) -> Option<Stat> {
    // commは空白や括弧を含むため、最初の"("と最後の")"で区切る
    let open = bytes.iter().position(|&b| b == b'(')?;
    let close = bytes.iter().rposition(|&b| b == b')')?;
    let comm = String::from_utf8_lossy(bytes.get(open + 1..close)?).into_owned();
    let rest = std::str::from_utf8(&bytes[close + 1..]).ok()?;
    let fields: Vec<&str> = rest.split_ascii_whitespace().collect();
    let number = |i: usize| fields.get(i)?.parse::<u64>().ok();
    Some(Stat {
        comm,
        state: *fields.first()?.as_bytes().first()?,
        ppid: u32::try_from(number(1)?).ok()?,
        ticks: number(11)?.checked_add(number(12)?)?,
        start: number(19)?,
        rss_pages: number(21)?,
    })
}

struct Candidate {
    dir: PathBuf,
    pid: u32,
    kind: AgentKind,
    /// nodeなどの実行環境で動いている
    by_script: bool,
    stat: Stat,
}

enum Seen {
    Agent(Candidate),
    Zombie,
    Unreadable,
    Other,
}

/// 途中で消えたプロセスの読み取りエラーか
fn vanished(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
        || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
}

fn native_kind(name: &[u8]) -> Option<AgentKind> {
    RULES
        .iter()
        .find(|r| r.exes.iter().any(|e| e.as_bytes() == name))
        .map(|r| r.kind)
}

/// 次の引数を値として使う、nodeとbunのオプション。全部ではない
const VALUE_OPTIONS: &[&[u8]] = &[
    b"-r",
    b"--require",
    b"--import",
    b"--preload",
    b"--loader",
    b"--experimental-loader",
    b"-C",
    b"--conditions",
    b"--title",
    b"--env-file",
    b"--env-file-if-exists",
    b"--cwd",
];

/// cmdlineの中身は外に出さず、種類だけを返す
fn script_kind(cmdline: &[u8]) -> Option<AgentKind> {
    let mut is_value = false;
    let script = cmdline.split(|&b| b == 0).skip(1).find(|a| {
        if std::mem::take(&mut is_value) {
            return false;
        }
        is_value = VALUE_OPTIONS.contains(a);
        !a.is_empty() && !a.starts_with(b"-")
    })?;
    let name = Path::new(OsStr::from_bytes(script)).file_name()?;
    RULES
        .iter()
        .find(|r| r.scripts.iter().any(|s| name == *s))
        .map(|r| r.kind)
}

fn inspect(dir: &Path, pid: u32) -> Seen {
    let stat = match std::fs::read(dir.join("stat")) {
        Ok(bytes) => parse_stat(&bytes),
        Err(e) if vanished(&e) => return Seen::Other,
        Err(_) => None,
    };
    let Some(stat) = stat else {
        return Seen::Unreadable;
    };
    let by_comm = native_kind(stat.comm.as_bytes());
    if matches!(stat.state, b'Z' | b'X') {
        return if by_comm.is_some() {
            Seen::Zombie
        } else {
            Seen::Other
        };
    }
    // 他のユーザーのexeは読めないのが普通なので、その場合はcommで判断する
    let exe = std::fs::read_link(dir.join("exe")).ok();
    let exe_name = exe.as_deref().and_then(Path::file_name).map(|n| {
        let n = n.as_bytes();
        // 更新で置き換えられた実行ファイルも同じ名前として扱う
        n.strip_suffix(DELETED).unwrap_or(n)
    });
    // shebangで起動したスクリプトは、commがAgentの名前のまま実行環境で動くことがある
    let by_script = match exe_name {
        Some(name) => RUNTIMES.iter().any(|r| r.as_bytes() == name),
        None => RUNTIME_COMMS.contains(&stat.comm.as_str()),
    };
    let mut kind = by_comm.or_else(|| exe_name.and_then(native_kind));
    if kind.is_none() && by_script {
        match std::fs::read(dir.join("cmdline")) {
            Ok(bytes) if !bytes.is_empty() => kind = script_kind(&bytes),
            Err(e) if vanished(&e) => return Seen::Other,
            _ => return Seen::Unreadable,
        }
    }
    match kind {
        Some(kind) => Seen::Agent(Candidate {
            dir: dir.to_path_buf(),
            pid,
            kind,
            by_script,
            stat,
        }),
        None => Seen::Other,
    }
}

/// probeは安全と確認した経路にだけ呼ぶ。本番ではprobe_linkを渡す
pub fn resolve_project(
    cwd: &Path,
    same_ns: bool,
    home: Option<&Path>,
    mounts: &MountTable,
    probe: Probe<'_>,
) -> Result<Project, Failure> {
    const UNVERIFIED: Failure = Failure::Definite(reason::UNVERIFIED);
    let name = |p: &Path| {
        p.file_name()
            .unwrap_or(p.as_os_str())
            .to_string_lossy()
            .into_owned()
    };
    let is_home = |p: &Path| same_ns && home == Some(p);
    if is_home(cwd) {
        return Ok(Project::Home);
    }
    let deleted = cwd.as_os_str().as_bytes().ends_with(DELETED);
    if !same_ns || !mounts.is_safe(cwd) {
        return if deleted {
            Err(UNVERIFIED)
        } else {
            Ok(Project::Dir(name(cwd)))
        };
    }
    // Noneは経路が無いことを表す
    let look = |p: &Path| {
        let (Some(parent), Some(last)) = (p.parent(), p.file_name()) else {
            return Err(UNVERIFIED);
        };
        // 途中のリンクは1段ずつ確かめて解決する。最後の名前はたどらない
        let found = resolve_local(parent, mounts, probe).and_then(|dir| {
            let p = dir.join(last);
            if !mounts.is_safe(&p) {
                return Err(UNVERIFIED);
            }
            probe(&p).map_err(|e| classify(&e))
        });
        match found {
            Ok(_) => Ok(Some(())),
            Err(e) if e == Failure::Definite(reason::NOT_FOUND) => Ok(None),
            Err(e) => Err(e),
        }
    };
    if deleted && look(cwd)?.is_none() {
        return Ok(Project::Deleted);
    }
    for dir in cwd.ancestors() {
        if look(&dir.join(".git"))?.is_some() {
            return Ok(if is_home(dir) {
                Project::Home
            } else {
                Project::Repo(name(dir))
            });
        }
    }
    Ok(Project::Dir(name(cwd)))
}

pub fn container_id(cgroup: &str) -> Option<String> {
    let is_id = |s: &&str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    cgroup.lines().find_map(|line| {
        // 先頭から調べるので、入れ子では最も外側が採られる
        let mut parts = line.split('/').peekable();
        while let Some(part) = parts.next() {
            let id = match part
                .strip_prefix("docker-")
                .and_then(|p| p.strip_suffix(".scope"))
            {
                Some(id) => Some(id),
                None if part == "docker" => parts.peek().copied(),
                None => None,
            };
            if let Some(id) = id.filter(is_id) {
                return Some(id.to_string());
            }
        }
        None
    })
}
