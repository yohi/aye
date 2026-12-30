#![allow(dead_code)]
use aye::{
    clock::*,
    collect::{Roots, http::Endpoint},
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
