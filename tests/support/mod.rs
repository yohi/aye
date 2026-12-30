#![allow(dead_code)]
use aye::{clock::*, collect::Roots};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    sync::Mutex,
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
