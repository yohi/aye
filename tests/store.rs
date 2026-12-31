mod support;
use aye::{clock::*, collect::http::Endpoint, model::*, store::*, view::*};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use support::*;

#[test]
fn hanging_ollama_does_not_block_resources() {
    let (f, s) = (FakeRoot::new(), Server::tcp(Reply::Silent));
    let store = Store::start(config(&f, s.endpoint.clone()));
    wait_until("memory", || store.snapshot().memory.status == Status::Ok);
    let first = store.snapshot().memory.observed_boot_ms;
    wait_until("memory refresh", || {
        store.snapshot().memory.observed_boot_ms > first
    });
    assert_ne!(store.snapshot().ollama.status, Status::Ok);
}

#[test]
fn docker_failure_keeps_container_agents_visible() {
    let f = FakeRoot::new();
    let id = "b".repeat(64);
    f.proc(ProcSpec {
        exe: "/b/claude",
        cgroup: format!("0::/docker-{id}.scope\n"),
        ..Default::default()
    });
    let store = Store::start(config(&f, closed_port()));
    store.wait_ready(Duration::from_secs(2));
    let s = store.snapshot();
    assert_eq!(
        (s.container_names.status, s.ollama.status),
        (Status::Unavailable, Status::Unavailable)
    );
    assert!(matches!(&agent_rows(&s)[0], Row::Container { label, .. } if *label == "b".repeat(12)));
}

#[test]
fn docker_socket_on_an_unsafe_mount_is_never_contacted() {
    for (fs, want, contacted) in [
        ("ext4", Status::Ok, true),
        ("nfs4", Status::Unavailable, false),
        ("autofs", Status::Unavailable, false),
    ] {
        let f = FakeRoot::new();
        let s = Server::unix(
            f.path("home/d.sock"),
            ok_json(r#"[{"Id":"aaa","Names":["/lab-g"]}]"#),
        );
        f.write(
            "proc/self/mountinfo",
            &format!(
                "{MOUNTS}3 1 0:9 / {} rw - {fs} x rw\n",
                f.path("home").display()
            ),
        );
        let store = Store::start(config(&f, closed_port()));
        store.wait_ready(Duration::from_secs(2));
        let names = store.snapshot().container_names;
        assert_eq!(
            (names.status, !s.requests().is_empty()),
            (want, contacted),
            "{fs}"
        );
        if !contacted {
            assert_eq!(names.reason, Some(reason::UNVERIFIED), "{fs}");
        }
    }
}

#[test]
fn alerts_disappear_when_the_agent_collector_stops() {
    let f = FakeRoot::new();
    f.proc(ProcSpec {
        exe: "/b/claude",
        cwd: "/srv/aye-test-gone (deleted)".into(),
        ..Default::default()
    });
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

/// 印を付けている間、収集スレッドからの呼び出しでだけpanicする
struct FaultyClock {
    test: std::thread::ThreadId,
    broken: AtomicBool,
}
impl Clock for FaultyClock {
    fn now(&self) -> Stamp {
        assert!(
            std::thread::current().id() == self.test || !self.broken.load(Ordering::Relaxed),
            "boom"
        );
        SystemClock.now()
    }
}

#[test]
fn collectors_report_a_panic_and_resume() {
    let f = FakeRoot::new();
    f.proc(ProcSpec {
        exe: "/b/claude",
        cwd: "/srv/aye-test-gone (deleted)".into(),
        ..Default::default()
    });
    let clock = Arc::new(FaultyClock {
        test: std::thread::current().id(),
        broken: AtomicBool::new(false),
    });
    let mut c = config(&f, closed_port());
    c.clock = clock.clone();
    let store = Store::start(c);
    let healthy = |s: &Snapshot| s.memory.status == Status::Ok && s.alerts.len() == 1;
    wait_until("first values", || healthy(&store.snapshot()));
    clock.broken.store(true, Ordering::Relaxed);
    wait_until("panics reported", || {
        let s = store.snapshot();
        let reasons = [
            s.memory.reason,
            s.gpus.reason,
            s.filesystems.reason,
            s.agents.reason,
            s.container_names.reason,
            s.ollama.reason,
        ];
        reasons == [Some(reason::INTERNAL); 6] && s.alerts.is_empty()
    });
    clock.broken.store(false, Ordering::Relaxed);
    wait_until("resumed", || healthy(&store.snapshot()));
}

#[test]
fn history_records_only_new_measurements() {
    let f = FakeRoot::new();
    let store = Store::start(config(&f, closed_port()));
    store.wait_ready(Duration::from_secs(2));
    let (h, now) = (store.history(), store.now().boot_ms);
    // proc/statが無いので、CPUは0ではなく空白のまま
    assert_eq!(h.cpu.last(now, 5), [None; 5]);
    assert!(h.memory.last(now, 5).contains(&Some(60.0)));
}

#[test]
fn empty_environment_values_are_unset() {
    const NAME: &str = "empty_environment_values_are_unset";
    const VARS: [&str; 3] = ["DOCKER_HOST", "XDG_RUNTIME_DIR", "OLLAMA_HOST"];
    // 環境変数は他のテストと共有されるため、子プロセスにだけ設定する
    if std::env::var_os("AYE_TEST_CHILD").is_some() {
        let c = Config::from_env();
        assert_eq!((c.docker.docker_host, c.docker.runtime_dir), (None, None));
        assert_eq!(c.ollama, Endpoint::Tcp("127.0.0.1:11434".parse().unwrap()));
        assert_eq!(
            [c.fast, c.slow, c.http_timeout],
            [2, 10, 2].map(Duration::from_secs)
        );
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([NAME, "--exact", "--nocapture"])
        .env("AYE_TEST_CHILD", "1")
        .envs(VARS.map(|v| (v, "")))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn unsafe_os_release_does_not_stop_other_collectors() {
    let f = FakeRoot::new();
    f.write("remote/os-release", "PRETTY_NAME=Remote\n");
    f.link("etc/os-release", "../remote/os-release");
    f.write(
        "proc/self/mountinfo",
        &format!(
            "{MOUNTS}3 1 0:9 / {} rw - nfs4 x rw\n",
            f.path("remote").display()
        ),
    );
    f.proc(ProcSpec {
        exe: "/b/claude",
        ..Default::default()
    });
    let store = Store::start(config(&f, closed_port()));
    store.wait_ready(Duration::from_secs(2));
    let s = store.snapshot();
    assert_eq!(
        (s.host.status, s.host.reason),
        (Status::Unavailable, Some(reason::UNVERIFIED))
    );
    assert_eq!(
        (s.memory.status, s.agents.status, s.filesystems.status),
        (Status::Ok, Status::Ok, Status::Ok)
    );
}

#[test]
fn unsafe_sysfs_does_not_stop_other_collectors() {
    let f = FakeRoot::new();
    f.write("sys/class/drm/card0/device/vendor", "0x8086\n");
    f.write(
        "proc/self/mountinfo",
        &format!(
            "{MOUNTS}3 1 0:9 / {} rw - nfs4 x rw\n",
            f.path("sys").display()
        ),
    );
    let store = Store::start(config(&f, closed_port()));
    store.wait_ready(Duration::from_secs(2));
    let s = store.snapshot();
    assert_eq!(
        (s.gpus.status, s.gpus.reason),
        (Status::Unavailable, Some(reason::UNVERIFIED))
    );
    assert_eq!(
        (s.memory.status, s.agents.status, s.filesystems.status),
        (Status::Ok, Status::Ok, Status::Ok)
    );
    let doctor = aye::cli::render(aye::cli::Command::Doctor, &s);
    assert!(
        doctor
            .lines()
            .any(|l| l.starts_with("gpus") && l.ends_with(reason::UNVERIFIED)),
        "{doctor}"
    );
}
