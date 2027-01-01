use super::{
    INVALID, Roots, classify, read_small,
    repository::{self, DirectoryId, RepoCache, Repository},
    resources::read_uptime,
    storage::{MountKind, MountTable, Probe, probe_link, resolve_local},
};
use crate::{
    clock::Stamp,
    model::{Failure, MAX_GAP_MS, Observed, reason},
    view::clean,
};
use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, CWD, Mode, OFlags, StatxFlags, openat, readlinkat, statx},
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs::File,
    io::{self, Read},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

const SOURCE: &str = "proc";
/// カーネルが、削除されたファイルへのリンク先に付ける接尾辞
const DELETED: &[u8] = b" (deleted)";
const MAX_TREE_DEPTH: u8 = 16;
const MAX_TREE_NODES: usize = 256;
const MAX_MAPS: usize = 4 << 20;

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
    #[serde(skip)]
    pub environment: Environment,
    #[serde(skip)]
    pub working_directory: Observed<PathBuf>,
    #[serde(skip)]
    pub repository: Observed<Arc<Repository>>,
    /// 常にUnknown
    pub activity: Observed<String>,
    // Not part of CLI JSON v1.
    #[serde(skip)]
    pub exe_state: LinkState,
    #[serde(skip)]
    pub workdir_state: LinkState,
    /// It has a controlling terminal
    #[serde(skip)]
    pub has_tty: bool,
    /// CPU time over the whole lifetime, not a current or continuous value
    #[serde(skip)]
    pub lifetime_cpu_percent: Option<f64>,
    #[serde(skip)]
    pub state: char,
    #[serde(skip)]
    pub tree: ProcessTree,
}

/// Whether the file behind /proc/<pid>/exe or cwd still exists
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinkState {
    Present,
    Deleted,
    #[default]
    Unknown,
}

impl LinkState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Present => "Present",
            Self::Deleted => "Deleted",
            Self::Unknown => "Unknown",
        }
    }
}

/// A descendant of an agent. Only comm is kept, never the command line.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessNode {
    pub pid: u32,
    pub ppid: u32,
    pub start_ticks: u64,
    /// 1 is a child of the agent
    pub depth: u8,
    pub comm: String,
    pub state: char,
    pub rss_bytes: Observed<u64>,
    pub cpu_percent: Observed<f64>,
    pub elapsed_secs: Observed<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcessTree {
    /// Depth first, so depth is enough to indent. A nested agent and its
    /// descendants are in that agent's tree only.
    pub nodes: Vec<ProcessNode>,
    /// The depth or node limit was reached
    pub truncated: bool,
    /// Some processes could not be read, so descendants may be missing
    pub partial: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Environment {
    Host,
    Docker,
    Unknown,
}

impl Environment {
    pub fn label(self) -> &'static str {
        match self {
            Self::Host => "Host",
            Self::Docker => "Docker",
            Self::Unknown => "Unknown",
        }
    }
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
    repos: RepoCache,
}

impl AgentScanner {
    pub fn new(roots: Roots) -> Self {
        Self {
            roots,
            prev: HashMap::new(),
            repos: RepoCache::default(),
        }
    }

    pub fn scan(&mut self, now: Stamp) -> Result<AgentList, Failure> {
        let mounts = MountTable::read(&self.roots).unwrap_or_default();
        let mut list = AgentList {
            view_limited: mounts.proc_hides_pids != Some(false),
            ..Default::default()
        };
        let mut found = Vec::new();
        let mut procs: HashMap<u32, Stat> = HashMap::new();
        let mut hidden = list.view_limited;
        for entry in std::fs::read_dir(&self.roots.proc).map_err(|e| classify(&e))? {
            let entry = entry.map_err(|e| classify(&e))?;
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
                continue;
            };
            let stat = match std::fs::read(entry.path().join("stat")) {
                Ok(bytes) => parse_stat(&bytes),
                Err(e) if vanished(&e) => continue,
                Err(_) => None,
            };
            let Some(stat) = stat else {
                list.unreadable += 1;
                hidden = true;
                continue;
            };
            procs.insert(pid, stat.clone());
            match inspect(&entry.path(), pid, stat) {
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
        let self_root = openat(
            CWD,
            self.roots.proc.join("self/root"),
            DIRECTORY,
            Mode::empty(),
        )
        .ok()
        .and_then(|fd| DirectoryId::pinned(&fd).ok());
        let deadline = self.repos.begin();
        let mut projects: HashMap<_, Result<Project, Failure>> = HashMap::new();
        let mut seen = HashMap::new();
        // Every process is sampled, so that a descendant has a previous value
        let cpu: HashMap<u32, Observed<f64>> = procs
            .iter()
            .map(|(&pid, stat)| {
                let key = (pid, stat.start);
                let percent = self.prev.get(&key).and_then(|&(before, at)| {
                    let ms = now.boot_ms.saturating_sub(at.boot_ms);
                    let used = stat.ticks.checked_sub(before)?;
                    (ms > 0 && ms <= MAX_GAP_MS)
                        .then_some(used as f64 / hz as f64 / (ms as f64 / 1_000.0) * 100.0)
                });
                seen.insert(key, (stat.ticks, now));
                let observed = percent.map_or_else(
                    || Observed::pending(SOURCE),
                    |p| Observed::ok(p, SOURCE, now),
                );
                (pid, observed)
            })
            .collect();
        let rss =
            |pages: u64| Observed::from_result(pages.checked_mul(page).ok_or(INVALID), SOURCE, now);
        let elapsed = |start: u64| {
            Observed::from_result(
                uptime.map(|up| (up as u64).saturating_sub(start / hz)),
                SOURCE,
                now,
            )
        };
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for (&pid, stat) in &procs {
            children.entry(stat.ppid).or_default().push(pid);
        }
        for pids in children.values_mut() {
            pids.sort_unstable_by(|a, b| b.cmp(a));
        }
        let agent_pids: HashSet<u32> = found.iter().map(|c| c.pid).collect();
        let tree = |root: u32| {
            let mut tree = ProcessTree {
                partial: hidden,
                ..Default::default()
            };
            let mut visited = HashSet::from([root]);
            let below = |pid: u32, depth: u8| {
                children
                    .get(&pid)
                    .into_iter()
                    .flatten()
                    .filter(|p| !agent_pids.contains(p))
                    .map(move |&p| (p, depth))
            };
            let mut stack: Vec<(u32, u8)> = below(root, 1).collect();
            while let Some((pid, depth)) = stack.pop() {
                let Some(stat) = procs.get(&pid).filter(|_| visited.insert(pid)) else {
                    continue;
                };
                if depth > MAX_TREE_DEPTH || tree.nodes.len() == MAX_TREE_NODES {
                    tree.truncated = true;
                    continue;
                }
                tree.nodes.push(ProcessNode {
                    pid,
                    ppid: stat.ppid,
                    start_ticks: stat.start,
                    depth,
                    comm: clean(&stat.comm),
                    state: char::from(stat.state),
                    rss_bytes: rss(stat.rss_pages),
                    cpu_percent: cpu[&pid].clone(),
                    elapsed_secs: elapsed(stat.start),
                });
                stack.extend(below(pid, depth + 1));
            }
            tree
        };
        for c in found {
            let Stat {
                ppid,
                ticks,
                start,
                rss_pages,
                state,
                tty,
                ..
            } = c.stat;
            let lifetime_cpu_percent = uptime.ok().and_then(|up| {
                let secs = up - start as f64 / hz as f64;
                (secs > 0.0).then_some(ticks as f64 / hz as f64 / secs * 100.0)
            });

            let cgroup = std::fs::read(c.dir.join("cgroup")).ok();
            let container_id = cgroup
                .as_deref()
                .and_then(|b| container_id(&String::from_utf8_lossy(b)));
            // コンテナに属するか分からないプロセスも、ホストの経路は使わない
            let same_ns = cgroup.is_some()
                && container_id.is_none()
                && self_ns.is_some()
                && std::fs::read_link(c.dir.join("ns/mnt")).ok() == self_ns;
            let environment = if container_id.is_some() {
                Environment::Docker
            } else if same_ns {
                Environment::Host
            } else {
                Environment::Unknown
            };
            let cwd = std::fs::read_link(c.dir.join("cwd")).map_err(|e| classify(&e));
            let location = cwd.as_ref().map_err(|e| *e).and_then(|cwd| {
                if !same_ns || cwd.as_os_str().as_bytes().ends_with(DELETED) || !mounts.is_safe(cwd)
                {
                    return Err(Failure::Unsupported(reason::UNVERIFIED));
                }
                if Instant::now() >= deadline {
                    return Err(Failure::Definite(reason::TIMEOUT));
                }
                let proc = ProcessDirectory::open(&c.dir)?;
                let anchor = proc.cwd(self_root, cwd)?;
                let repo = self.repos.observe(cwd, &anchor, &mounts, deadline, now)?;
                if !proc.still_at(start, cwd, self_ns.as_deref()) {
                    return Err(Failure::Definite(reason::UNVERIFIED));
                }
                Ok(repo)
            });
            let exe = std::fs::read_link(c.dir.join("exe")).ok();
            let exe_state = exe_state(
                exe.as_deref(),
                || read_small(&c.dir.join("maps"), MAX_MAPS).ok(),
                same_ns,
                &mounts,
                || link_and_inode(&c.dir.join("exe")),
            );
            let workdir_state = cwd_state(cwd.as_deref().ok());
            let home = self.roots.home.as_deref();
            let project = cwd.as_ref().map_err(|e| *e).and_then(|cwd| {
                // A verified worktree gives the same legacy display label as the
                // closest .git marker. Retain the v1 fallback for name-only rows.
                if let Ok(repo) = &location
                    && let Some(tree) = repo.value.as_ref().and_then(|r| r.worktree.as_ref())
                {
                    return Ok(if home == Some(&tree.root) {
                        Project::Home
                    } else {
                        Project::Repo(path_name(&tree.root))
                    });
                }
                let key = (cwd.clone(), same_ns);
                if let Some(known) = projects.get(&key) {
                    return known.clone();
                }
                let result = resolve_project(cwd, same_ns, home, &mounts, &probe_link);
                if projects.len() < 128 {
                    projects.insert(key, result.clone());
                }
                result
            });
            let working_directory = Observed::from_result(
                location.as_ref().map_err(|e| *e).and(cwd),
                repository::SOURCE,
                now,
            );
            let repository =
                location.unwrap_or_else(|e| Observed::from_result(Err(e), repository::SOURCE, now));

            list.agents.push(Agent {
                kind: c.kind,
                pid: c.pid,
                ppid,
                start_ticks: start,
                cpu_percent: cpu[&c.pid].clone(),
                rss_bytes: rss(rss_pages),
                elapsed_secs: elapsed(start),
                project: Observed::from_result(project, SOURCE, now),
                container_id,
                environment,
                working_directory,
                repository,
                activity: Observed::unknown(SOURCE, reason::NOT_OBSERVABLE),
                exe_state,
                workdir_state,
                has_tty: tty,
                lifetime_cpu_percent,
                state: char::from(state),
                tree: tree(c.pid),
            });
        }
        self.repos.finish();
        self.prev = seen;
        Ok(list)
    }
}

/// A cwd with the suffix cannot be told apart from a real name without reaching
/// the directory, and nothing shows beforehand that its filesystem is local.
fn cwd_state(target: Option<&Path>) -> LinkState {
    match target {
        Some(t) if !t.as_os_str().as_bytes().ends_with(DELETED) => LinkState::Present,
        _ => LinkState::Unknown,
    }
}

/// A " (deleted)" suffix can be part of a real name, so the link count decides.
/// Reading it asks the file's own filesystem, and the link text does not say
/// which that is (a lazily unmounted one leaves a local looking path). So stat
/// is called only once maps shows the executable on a local filesystem.
fn exe_state(
    target: Option<&Path>,
    maps: impl FnOnce() -> Option<String>,
    same_ns: bool,
    mounts: &MountTable,
    // (link count, inode) of what the magic link leads to
    stat: impl FnOnce() -> Option<(u32, u64)>,
) -> LinkState {
    let Some(target) = target else {
        return LinkState::Unknown;
    };
    let full = target.as_os_str().as_bytes();
    let Some(path) = full.strip_suffix(DELETED) else {
        return LinkState::Present;
    };
    // same_ns is false for containers and for other mount namespaces
    if !same_ns || !mounts.is_safe(Path::new(OsStr::from_bytes(path))) {
        return LinkState::Unknown;
    }
    let Some(inode) = maps().and_then(|maps| local_inode(&maps, full, mounts)) else {
        return LinkState::Unknown;
    };
    match stat() {
        Some((0, found)) if found == inode => LinkState::Deleted,
        _ => LinkState::Unknown,
    }
}

/// The inode mapped under this name, if every such mapping is of one file on a
/// device that is mounted only as a local filesystem
fn local_inode(maps: &str, path: &[u8], mounts: &MountTable) -> Option<u64> {
    let mut found = None;
    for line in maps.lines() {
        // address perms offset major:minor inode, padding, path
        let mut rest = line;
        let mut fields = [""; 5];
        for field in &mut fields {
            (*field, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        }
        if rest.trim_start_matches(' ').as_bytes() != path {
            continue;
        }
        let file = (fields[3], fields[4].parse::<u64>().ok()?);
        if *found.get_or_insert(file) != file {
            return None;
        }
    }
    let (device, inode) = found?;
    let (major, minor) = device.split_once(':')?;
    let device = format!(
        "{}:{}",
        u32::from_str_radix(major, 16).ok()?,
        u32::from_str_radix(minor, 16).ok()?
    );
    let mut on_device = mounts
        .mounts
        .iter()
        .filter(|m| m.device == device)
        .peekable();
    on_device.peek()?;
    on_device
        .all(|m| matches!(m.kind, MountKind::Local | MountKind::Tmpfs))
        .then_some(inode)
}

fn link_and_inode(link: &Path) -> Option<(u32, u64)> {
    let wanted = StatxFlags::NLINK | StatxFlags::INO;
    let s = statx(CWD, link, AtFlags::STATX_DONT_SYNC, wanted).ok()?;
    (s.stx_mask & wanted.bits() == wanted.bits()).then_some((s.stx_nlink, s.stx_ino))
}

const DIRECTORY: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);

struct ProcessDirectory(OwnedFd);

impl ProcessDirectory {
    fn open(path: &Path) -> Result<Self, Failure> {
        openat(CWD, path, DIRECTORY | OFlags::NOFOLLOW, Mode::empty())
            .map(Self)
            .map_err(|e| classify(&e.into()))
    }

    fn link_is(&self, name: &str, value: &Path) -> bool {
        readlinkat(&self.0, name, Vec::new())
            .is_ok_and(|link| link.to_bytes() == value.as_os_str().as_bytes())
    }

    fn cwd(&self, own_root: Option<DirectoryId>, path: &Path) -> Result<OwnedFd, Failure> {
        let unsafe_path = Failure::Definite(reason::UNVERIFIED);
        if !self.link_is("cwd", path) || !self.link_is("root", Path::new("/")) {
            return Err(unsafe_path);
        }
        let open =
            |name| openat(&self.0, name, DIRECTORY, Mode::empty()).map_err(|e| classify(&e.into()));
        if Some(DirectoryId::pinned(&open("root")?)?) != own_root {
            return Err(unsafe_path);
        }
        open("cwd")
    }

    fn still_at(&self, start: u64, cwd: &Path, namespace: Option<&Path>) -> bool {
        let stat = openat(
            &self.0,
            "stat",
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        );
        let mut bytes = Vec::new();
        stat.is_ok_and(|fd| File::from(fd).take(4096).read_to_end(&mut bytes).is_ok())
            && parse_stat(&bytes)
                .is_some_and(|s| s.start == start && !matches!(s.state, b'Z' | b'X'))
            && namespace.is_some_and(|ns| self.link_is("ns/mnt", ns))
            && self.link_is("root", Path::new("/"))
            && self.link_is("cwd", cwd)
    }
}

fn path_name(p: &Path) -> String {
    p.file_name()
        .unwrap_or(p.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[derive(Clone)]
struct Stat {
    /// tty_nr is not 0
    tty: bool,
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
        tty: fields.get(4)?.parse::<i64>().ok()? != 0,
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

fn inspect(dir: &Path, pid: u32, stat: Stat) -> Seen {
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
    let is_home = |p: &Path| same_ns && home == Some(p);
    if is_home(cwd) {
        return Ok(Project::Home);
    }
    let deleted = cwd.as_os_str().as_bytes().ends_with(DELETED);
    if !same_ns || !mounts.is_safe(cwd) {
        return if deleted {
            Err(UNVERIFIED)
        } else {
            Ok(Project::Dir(path_name(cwd)))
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
    for dir in cwd.ancestors().take(48) {
        if look(&dir.join(".git"))?.is_some() {
            return Ok(if is_home(dir) {
                Project::Home
            } else {
                Project::Repo(path_name(dir))
            });
        }
    }
    Ok(Project::Dir(path_name(cwd)))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::storage::Mount;

    const TARGET: &str = "/opt/agent (deleted)";

    fn mounts() -> MountTable {
        let mount = |id, path: &str, kind, device: &str| Mount {
            id,
            parent_id: 0,
            path: path.into(),
            fs_type: String::new(),
            kind,
            device: device.into(),
        };
        MountTable {
            mounts: vec![
                mount(1, "/", MountKind::Local, "252:0"),
                mount(2, "/nas", MountKind::Remote, "0:47"),
            ],
            proc_hides_pids: None,
        }
    }

    fn maps(device: &str) -> Option<String> {
        Some(format!("00-01 r-xp 00000000 {device} 7      {TARGET}\n"))
    }

    #[test]
    fn the_file_is_never_reached_without_proof_of_a_local_filesystem() {
        let never = || -> Option<(u32, u64)> { panic!("the file was reached") };
        let state = |maps: Option<String>, same_ns| {
            exe_state(Some(Path::new(TARGET)), || maps, same_ns, &mounts(), never)
        };
        for unproven in [
            None,
            Some(String::new()),
            maps("00:2e"), // not mounted
            maps("00:2f"), // remote
            maps("bad"),
        ] {
            assert_eq!(state(unproven, true), LinkState::Unknown);
        }
        assert_eq!(state(maps("fc:00"), false), LinkState::Unknown);
        assert_eq!(cwd_state(Some(Path::new(TARGET))), LinkState::Unknown);
    }

    #[test]
    fn a_proven_local_file_is_decided_by_its_link_count() {
        let state = |stat| {
            exe_state(
                Some(Path::new(TARGET)),
                || maps("fc:00"),
                true,
                &mounts(),
                || stat,
            )
        };
        assert_eq!(state(Some((0, 7))), LinkState::Deleted);
        assert_eq!(state(Some((1, 7))), LinkState::Unknown);
        assert_eq!(state(Some((0, 8))), LinkState::Unknown);
        assert_eq!(state(None), LinkState::Unknown);
    }
}
