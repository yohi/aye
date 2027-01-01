#![allow(dead_code)]
use aye::{
    alerts::Alert,
    clock::*,
    collect::{
        Roots, agents::*, docker::DockerSource, gpu::Gpu, http::Endpoint, ollama::*, resources::*,
        storage::*,
    },
    history::History,
    model::*,
    notices::*,
    store::*,
    tui::{self, app::*},
};
use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Buffer,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::{
        fs::{PermissionsExt, symlink},
        net::UnixListener,
    },
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

pub const MOUNTS: &str = "1 0 8:1 / / rw - ext4 /dev/a rw\n2 1 0:5 / /proc rw - proc proc rw\n";

pub fn at(boot_ms: u64) -> Stamp {
    Stamp {
        boot_ms,
        monotonic_ms: boot_ms,
        unix_ms: 1_000_000 + boot_ms,
    }
}

#[derive(Default)]
pub struct FakeClock(Mutex<Stamp>);
impl FakeClock {
    pub fn set(&self, s: Stamp) {
        *self.0.lock().unwrap() = s;
    }
}
impl Clock for FakeClock {
    fn now(&self) -> Stamp {
        *self.0.lock().unwrap()
    }
}

pub struct FakeRoot {
    dir: tempfile::TempDir,
}
impl FakeRoot {
    pub fn new() -> Self {
        let f = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        for d in ["proc", "sys", "etc", "home"] {
            fs::create_dir(f.path(d)).unwrap();
        }
        f.write("proc/self/mountinfo", MOUNTS);
        f.write("proc/uptime", "1000.00 0.00\n");
        f.link("proc/self/ns/mnt", "mnt:[1]");
        f
    }
    pub fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(rel)
    }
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
        Roots {
            proc: self.path("proc"),
            sys: self.path("sys"),
            etc: self.path("etc"),
            home: Some(self.path("home")),
        }
    }
}

pub struct ProcSpec {
    pub pid: u32,
    pub ppid: u32,
    pub comm: &'static str,
    pub state: char,
    pub ticks: u64,
    pub start: u64,
    pub rss_pages: u64,
    pub exe: &'static str,
    pub cwd: PathBuf,
    pub cmdline: &'static str,
    pub cgroup: String,
    pub ns: &'static str,
}
impl Default for ProcSpec {
    fn default() -> Self {
        Self {
            pid: 1,
            ppid: 0,
            comm: "zsh",
            state: 'S',
            ticks: 0,
            start: 100,
            rss_pages: 10,
            exe: "/usr/bin/zsh",
            cwd: "/srv/x".into(),
            cmdline: "zsh\0",
            cgroup: "0::/user.slice\n".into(),
            ns: "mnt:[1]",
        }
    }
}
impl FakeRoot {
    pub fn proc(&self, p: ProcSpec) {
        let d = format!("proc/{}", p.pid);
        // 3番目以降の項目: state ppid ... utime(14) stime(15) ... starttime(22) vsize(23) rss(24)
        self.write(
            &format!("{d}/stat"),
            &format!(
                "{} ({}) {} {} 0 0 0 0 0 0 0 0 0 {} 0 0 0 20 0 1 0 {} 0 {} 0\n",
                p.pid, p.comm, p.state, p.ppid, p.ticks, p.start, p.rss_pages
            ),
        );
        self.write(&format!("{d}/comm"), &format!("{}\n", p.comm));
        self.write(&format!("{d}/cmdline"), p.cmdline);
        self.write(&format!("{d}/environ"), "API_KEY=SENTINEL_SECRET\0");
        self.write(&format!("{d}/cgroup"), &p.cgroup);
        if !p.exe.is_empty() {
            self.link(&format!("{d}/exe"), p.exe);
        } // 空なら読めないexe
        self.link(&format!("{d}/cwd"), &p.cwd);
        self.link(&format!("{d}/ns/mnt"), p.ns);
    }
}

#[derive(Clone)]
pub enum Reply {
    Bytes(Vec<u8>),
    Drip(Vec<u8>, Duration),
    Silent,
}
pub fn ok_json(body: &str) -> Reply {
    Reply::Bytes(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes(),
    )
}
pub struct Server {
    pub endpoint: Endpoint,
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<String>>>,
    thread: Option<JoinHandle<()>>,
}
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
    fn start(
        endpoint: Endpoint,
        reply: Reply,
        accept: impl Fn() -> Option<Box<dyn Stream>> + Send + 'static,
    ) -> Self {
        let (stop, seen) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(vec![])),
        );
        let (st, se) = (stop.clone(), seen.clone());
        let thread = std::thread::spawn(move || {
            while !st.load(Ordering::Relaxed) {
                let Some(mut s) = accept() else {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                let (mut req, mut b) = (vec![], [0u8; 1024]);
                while !req.ends_with(b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(n) if n > 0 => req.extend(&b[..n]),
                        _ => break,
                    }
                }
                se.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&req).into_owned());
                match &reply {
                    Reply::Bytes(r) => {
                        let _ = s.write_all(r);
                    }
                    Reply::Drip(r, every) => {
                        for x in r {
                            if st.load(Ordering::Relaxed) || s.write_all(&[*x]).is_err() {
                                break;
                            }
                            std::thread::sleep(*every);
                        }
                    }
                    Reply::Silent => {
                        while !st.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                    }
                }
            }
        });
        Self {
            endpoint,
            stop,
            seen,
            thread: Some(thread),
        }
    }
    pub fn requests(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}
pub fn closed_port() -> Endpoint {
    Endpoint::Tcp(
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap(),
    )
}

pub fn agent(pid: u32, kind: AgentKind, cpu: Option<f64>, rss_mib: u64, project: Project) -> Agent {
    let t = at(0);
    Agent {
        kind,
        pid,
        ppid: 7,
        start_ticks: 1,
        cpu_percent: cpu.map_or(Observed::pending("proc"), |c| Observed::ok(c, "proc", t)),
        rss_bytes: Observed::ok(rss_mib << 20, "proc", t),
        elapsed_secs: Observed::ok(3_700, "proc", t),
        project: Observed::ok(project, "proc", t),
        environment: Environment::Host,
        working_directory: Observed::pending("git metadata"),
        repository: Observed::pending("git metadata"),
        container_id: None,
        activity: Observed::unknown("proc", reason::NOT_OBSERVABLE),
        exe_state: LinkState::Present,
        workdir_state: LinkState::Present,
        has_tty: true,
        lifetime_cpu_percent: None,
        state: 'S',
        tree: ProcessTree::default(),
    }
}
/// 30 Agent(ホスト28、コンテナlab-gに2)、ゾンビ18、行数29
pub fn snapshot() -> Snapshot {
    let t = at(0);
    let id = "a".repeat(64);
    let mut agents = vec![
        agent(
            1234567,
            AgentKind::Opencode,
            Some(100.0),
            1126,
            Project::Deleted,
        ),
        agent(
            2000,
            AgentKind::Claude,
            Some(6.0),
            229,
            Project::Repo("my-app".into()),
        ),
    ];
    for pid in [2101, 2102] {
        let mut a = agent(
            pid,
            AgentKind::Opencode,
            Some(0.5),
            115,
            Project::Dir("work".into()),
        );
        a.container_id = Some(id.clone());
        a.environment = Environment::Docker;
        agents.push(a);
    }
    agents.extend((1..=26).map(|n| {
        agent(
            3000 + n,
            AgentKind::Opencode,
            Some(0.0),
            10,
            Project::Dir(format!("p{n}")),
        )
    }));
    let mut s = Snapshot::empty(t);
    s.host = Observed::ok(
        Host {
            os: "Test OS".into(),
            kernel: "7.0".into(),
            hostname: "box".into(),
            cpu_model: "Test CPU".into(),
            cpu_count: 24,
        },
        "proc",
        t,
    );
    s.uptime_secs = Observed::ok(90_000.0, "proc", t);
    s.cpu_percent = Observed::ok(12.0, "proc", t);
    s.memory = Observed::ok(
        Memory {
            free: Some(1024 * 1024 * 1024),
            buffers: Some(64 * 1024 * 1024),
            cached: Some(256 * 1024 * 1024),
            reclaimable: Some(16 * 1024 * 1024),
            total: 60 << 30,
            used: 35 << 30,
            swap_total: 8 << 30,
            swap_used: 1 << 30,
        },
        "proc",
        t,
    );
    s.load = Observed::ok([1.92, 2.1, 1.88], "proc", t);
    s.filesystems = Observed::ok(
        vec![
            Filesystem {
                mount: "/".into(),
                fs_type: "ext4".into(),
                usage: Observed::ok(
                    DiskUsage {
                        total: 100 << 30,
                        used: 41 << 30,
                        percent: 41.0,
                    },
                    "statvfs",
                    t,
                ),
            },
            Filesystem {
                mount: "/nas".into(),
                fs_type: "nfs4".into(),
                usage: Observed::unsupported("mountinfo", reason::REMOTE),
            },
        ],
        "mountinfo",
        t,
    );
    s.gpus = Observed::ok(
        vec![Gpu {
            name: "Intel (i915)".into(),
            usage_percent: Observed::unsupported("sysfs", reason::NOT_SUPPORTED),
            vendor: Some("Intel".into()),
            model: Some("0x7d67".into()),
            driver: Some("i915".into()),
            integration: "Unknown".into(),
            pci_address: Some("0000:00:02.0".into()),
            device_nodes: vec!["card1".into()],
            dedicated_memory_used: Observed::unsupported("sysfs", reason::NOT_SUPPORTED),
            dedicated_memory_total: Observed::unsupported("sysfs", reason::NOT_SUPPORTED),
            shared_memory_used: Observed::unsupported("sysfs", reason::NOT_SUPPORTED),
            shared_memory_total: Observed::unsupported("sysfs", reason::NOT_SUPPORTED),
            runtime_power_state: Observed::ok("suspended".into(), "sysfs", t),
        }],
        "sysfs",
        t,
    );
    s.agents = Observed::ok(
        AgentList {
            agents,
            zombies: 18,
            ..Default::default()
        },
        "proc",
        t,
    );
    s.container_names = Observed::ok([(id, "lab-g".to_string())].into(), "docker", t);
    s.ollama = Observed::ok(
        vec![LoadedModel {
            name: "bge-m3".into(),
            quantization: Observed::ok("F16".into(), "ollama", t),
            context_length: Observed::ok(4096, "ollama", t),
            size_bytes: Observed::ok(1 << 30, "ollama", t),
            vram_bytes: Observed::ok(0, "ollama", t),
            placement: Observed::ok(Placement::Cpu, "ollama", t),
            expires_at: Observed::unavailable("ollama", reason::NOT_REPORTED),
            activity: Observed::unknown("ollama", reason::NOT_OBSERVABLE),
        }],
        "ollama",
        t,
    );
    s.alerts = vec![Alert {
        kind: AgentKind::Opencode,
        pid: 1234567,
        sustained_cpu: Some(100.0),
        cwd_deleted: true,
    }];
    s.notices = vec![
        notice(NoticeKind::SustainedCpu, "opencode 1234567: high CPU"),
        notice(
            NoticeKind::DeletedWorkdir,
            "opencode 1234567: working directory deleted",
        ),
    ];
    s
}

/// An active warning of the agent 1234567
pub fn notice(kind: NoticeKind, summary: &str) -> Notice {
    Notice {
        kind,
        severity: Severity::Warning,
        target: NoticeTarget::Agent {
            pid: 1234567,
            start_ticks: 1,
        },
        summary: summary.into(),
        observed: "observed".into(),
        threshold: "threshold".into(),
        evidence: Vec::new(),
        first_observed_ms: 1_000_000,
        last_observed_ms: 1_000_000,
        state: NoticeState::Active,
    }
}
pub fn config(f: &FakeRoot, ollama: Endpoint) -> Config {
    f.write(
        "proc/meminfo",
        "MemTotal: 1000 kB\nMemAvailable: 400 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n",
    );
    Config {
        roots: f.roots(),
        ollama,
        docker: DockerSource {
            docker_host: Some(format!("unix://{}", f.path("home/d.sock").display())),
            runtime_dir: None,
        },
        fast: Duration::from_millis(20),
        slow: Duration::from_millis(50),
        http_timeout: Duration::from_millis(200),
        clock: Arc::new(SystemClock),
    }
}
pub fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..400 {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out: {what}");
}

pub fn screen(app: &App, s: &Snapshot, w: u16, h: u16) -> Buffer {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut hist = History::default();
    hist.cpu.push(0, 12.0);
    t.draw(|f| tui::draw(f, s, &hist, app, at(0), "12:40:05"))
        .unwrap();
    t.backend().buffer().clone()
}
pub fn lines(b: &Buffer) -> Vec<String> {
    (0..b.area.height)
        .map(|y| (0..b.area.width).map(|x| b[(x, y)].symbol()).collect())
        .collect()
}
pub fn show(app: &App, s: &Snapshot, w: u16, h: u16) -> String {
    lines(&screen(app, s, w, h)).join("\n")
}
pub fn press(app: &mut App, s: &Snapshot, codes: &[KeyCode]) -> Action {
    let mut last = Action::None;
    for c in codes {
        last = app.on_key(KeyEvent::new(*c, KeyModifiers::NONE), s);
        app.clamp(s);
    }
    last
}
