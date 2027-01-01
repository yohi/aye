mod support;
use aye::{
    alerts::CpuWatch,
    cli::{Command, render},
    collect::{
        agents::*,
        docker::*,
        http::Deadline,
        observe::sensors::{TempRole, TempSensor, Thermal},
        storage::*,
    },
    model::*,
    notices::*,
    store::Store,
    view,
};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    fs::File,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use support::*;

// ---- Docker ----

fn containers(body: &str) -> ContainerList {
    let f = FakeRoot::new();
    let s = Server::unix(f.path("d.sock"), ok_json(body));
    let c = aye::clock::SystemClock;
    let got = read_containers(&s.endpoint, &Deadline::new(&c, Duration::from_secs(1))).unwrap();
    assert!(s.requests()[0].starts_with("GET /containers/json?all=1 HTTP/1.1\r\n"));
    got
}

#[test]
fn containers_report_state_health_and_compose_only() {
    let got = containers(
        r#"[
        {"Id":"a","Names":["/web"],"Image":"nginx","State":"running","Status":"Up 2 hours (healthy)",
         "Labels":{"com.docker.compose.project":"shop","com.docker.compose.service":"web","secret":"SENTINEL_SECRET"},
         "Command":"SENTINEL_SECRET"},
        {"Id":"b","Names":["/db"],"Image":"pg","State":"exited","Status":"Exited (0) 3 days ago","Labels":{}},
        {"Id":"c","Names":["/bad"],"Image":"x","State":"running","Status":"Up 1 minute (unhealthy)","Labels":null},
        {"Id":"d","Names":["/new"],"Image":"x","State":"restarting","Status":"Up 1 second (health: starting)"},
        {"Id":"e","Names":["/old"]},
        {"Id":"f","Names":["/made"],"State":"created","Status":"Created"},
        {"Id":"g","Names":["/p"],"State":"paused","Status":"Up 1 hour (Paused)"}
        ]"#,
    );
    let by = |id: &str| got.containers.iter().find(|c| c.id == id).unwrap();
    assert_eq!(
        (
            by("a").name.as_str(),
            by("a").image.as_str(),
            by("a").health
        ),
        ("web", "nginx", Health::Healthy)
    );
    assert_eq!(
        (
            by("a").compose_project.as_deref(),
            by("a").compose_service.as_deref()
        ),
        (Some("shop"), Some("web"))
    );
    assert_eq!(
        (by("b").state.as_str(), by("b").health),
        ("exited", Health::Unknown)
    );
    assert_eq!(by("c").health, Health::Unhealthy);
    assert_eq!(by("d").health, Health::Starting);
    assert_eq!(
        (by("e").compose_project.clone(), by("e").health),
        (None, Health::Unknown)
    );
    assert!(!format!("{:?}", got.containers).contains("SENTINEL_SECRET"));
    assert!(!got.truncated);
    // legacy: running, paused, restarting, or no State field
    assert_eq!(
        got.names.values().cloned().collect::<BTreeSet<_>>(),
        ["web", "bad", "new", "old", "p"].map(String::from).into()
    );
}

#[test]
fn container_list_is_capped_keeping_live_containers() {
    let mut items: Vec<String> = (0..1001)
        .map(|n| format!(r#"{{"Id":"s{n}","Names":["/s{n}"],"State":"exited"}}"#))
        .collect();
    items.push(r#"{"Id":"live","Names":["/live"],"State":"running"}"#.into());
    let got = containers(&format!("[{}]", items.join(",")));
    assert_eq!((got.containers.len(), got.truncated), (1000, true));
    assert!(got.containers.iter().any(|c| c.id == "live"));
}

// ---- filesystems and inodes ----

fn usage(percent: f64) -> DiskUsage {
    DiskUsage {
        total: 100,
        used: percent as u64,
        percent,
    }
}

fn table(mountinfo: &str) -> MountTable {
    let f = FakeRoot::new();
    f.write("proc/self/mountinfo", mountinfo);
    MountTable::read(&f.roots()).unwrap()
}

#[test]
fn inode_formula_and_invalid_counts() {
    let u = inode_usage(100, 7, 7).unwrap();
    assert_eq!((u.total, u.free, u.available, u.used), (100, 7, 7, 93));
    assert_eq!(u.percent, 93.0);
    assert_eq!(
        inode_usage(100, 10, 5).unwrap().percent,
        90.0 / 95.0 * 100.0
    );
    assert_eq!(inode_usage(100, 0, 0).unwrap().percent, 100.0);
    assert_eq!(
        inode_usage(0, 0, 0),
        Err(Failure::Unsupported(reason::NOT_REPORTED))
    );
    assert_eq!(
        inode_usage(10, 11, 1),
        Err(Failure::Definite(reason::INVALID))
    );
    assert_eq!(
        inode_usage(10, 10, 0),
        Err(Failure::Definite(reason::INVALID))
    );
    // a changed limit is simply recomputed
    assert_eq!(inode_usage(200, 100, 100).unwrap().percent, 50.0);
}

#[test]
fn one_pass_measures_local_and_tmpfs_once_and_never_unsafe_mounts() {
    let t = table(
        "1 0 8:1 / / rw - ext4 a rw
2 1 8:1 /x /bind rw - ext4 a rw
3 1 0:20 / /tmp rw - tmpfs t rw
4 1 0:21 / /run rw - tmpfs t rw
5 1 0:21 / /run2 rw - tmpfs t rw
6 1 0:22 / /ram rw - ramfs t rw
7 1 0:9 / /nas rw - nfs4 h:/ rw
8 1 0:10 / /auto rw - autofs x rw
9 8 8:2 / /auto/usb rw - ext4 b rw
10 8 0:23 / /auto/tmp rw - tmpfs t rw
",
    );
    let calls = RefCell::new(vec![]);
    let scan = read_mounts(&t, at(0), &|p: &Path| {
        calls.borrow_mut().push(p.to_str().unwrap().to_string());
        Ok(Measurement {
            capacity: Ok(usage(50.0)),
            inodes: inode_usage(100, 50, 50),
        })
    });
    assert_eq!(*calls.borrow(), ["/", "/tmp", "/run"]);
    let got: Vec<_> = scan
        .mounts
        .iter()
        .map(|m| (m.mount.as_str(), m.is_tmpfs))
        .collect();
    assert_eq!(
        got,
        [
            ("/", false),
            ("/tmp", true),
            ("/run", true),
            ("/nas", false),
            ("/auto/usb", false)
        ]
    );
    assert_eq!(scan.mounts[3].inodes.reason, Some(reason::REMOTE));
    assert_eq!(scan.mounts[4].capacity.reason, Some(reason::UNVERIFIED));
    let legacy: Vec<_> = scan.filesystems.iter().map(|f| f.mount.as_str()).collect();
    assert_eq!(legacy, ["/", "/nas", "/auto/usb"]);
    assert!(scan.present.contains(&("0:10".into(), "/auto".into())));
}

#[test]
fn each_side_of_a_measurement_fails_on_its_own() {
    let t = table("1 0 8:1 / / rw - ext4 a rw\n");
    let bad = Failure::Definite(reason::INVALID);
    for (capacity, inodes) in [
        (Err(bad), inode_usage(10, 5, 5)),
        (Ok(usage(1.0)), Err(bad)),
    ] {
        let m = Measurement {
            capacity: capacity.clone(),
            inodes: inodes.clone(),
        };
        let scan = read_mounts(&t, at(0), &|_: &Path| Ok(m.clone()));
        assert_eq!(scan.mounts[0].capacity.value, capacity.ok());
        assert_eq!(scan.mounts[0].inodes.value, inodes.ok());
    }
    let scan = read_mounts(&t, at(0), &|_: &Path| Err(bad));
    assert_eq!(scan.mounts[0].capacity.status, Status::Unavailable);
    assert_eq!(scan.mounts[0].inodes.status, Status::Unavailable);
}

#[test]
fn tmpfs_mounts_are_capped() {
    let mut info = String::from("1 0 8:1 / / rw - ext4 a rw\n");
    for n in 0..70 {
        info.push_str(&format!(
            "{} 1 0:{} / /t{n} rw - tmpfs t rw\n",
            n + 2,
            n + 100
        ));
    }
    let scan = read_mounts(&table(&info), at(0), &|_: &Path| {
        Err(Failure::Definite(reason::IO))
    });
    assert_eq!(scan.mounts.iter().filter(|m| m.is_tmpfs).count(), 64);
    assert!(scan.truncated);
}

// ---- notices: filesystems and temperature ----

fn mount_stat(capacity: Option<f64>, inodes: Option<(u64, u64)>) -> Observed<Vec<MountStat>> {
    let unavailable = || Observed::unavailable("statvfs", reason::IO);
    let m = MountStat {
        device: "8:1".into(),
        mount: "/".into(),
        fs_type: "ext4".into(),
        is_tmpfs: false,
        capacity: capacity.map_or_else(
            || Observed::unavailable("statvfs", reason::IO),
            |p| Observed::ok(usage(p), "statvfs", at(0)),
        ),
        inodes: inodes.map_or_else(unavailable, |(total, free)| {
            Observed::ok(inode_usage(total, free, free).unwrap(), "statvfs", at(0))
        }),
    };
    Observed::ok(vec![m], "mountinfo", at(0))
}

fn present() -> BTreeSet<(String, String)> {
    [("8:1".to_string(), "/".to_string())].into()
}

fn brief(book: &NoticeBook) -> Vec<(NoticeKind, Severity, NoticeState)> {
    book.list()
        .iter()
        .map(|n| (n.kind, n.severity, n.state))
        .collect()
}

#[test]
fn capacity_and_inode_thresholds() {
    use {NoticeKind::*, NoticeState::Active, Severity::*};
    let check = |capacity, inodes| {
        let mut book = NoticeBook::default();
        book.storage(&mount_stat(Some(capacity), Some(inodes)), &present(), at(0));
        brief(&book)
    };
    // 99.93% shows as 100% but 7 inodes remain
    assert_eq!(
        check(81.0, (10_000, 7)),
        [
            (Inode, Critical, Active),
            (StorageCapacity, Warning, Active)
        ]
    );
    let mut book = NoticeBook::default();
    book.storage(
        &mount_stat(Some(81.0), Some((10_000, 7))),
        &present(),
        at(0),
    );
    assert!(book.list()[0].observed.contains("7 inodes remaining"));
    assert_eq!(check(10.0, (100, 0)), [(InodeExhausted, Critical, Active)]);
    assert_eq!(
        check(95.0, (100, 75)),
        [(StorageCapacity, Critical, Active)]
    );
    assert_eq!(check(79.9, (100, 16)), []);
    assert_eq!(check(1.0, (100, 15)), [(Inode, Warning, Active)]);
}

#[test]
fn filesystem_notices_deduplicate_resolve_and_turn_unknown() {
    use {NoticeKind::*, NoticeState::*, Severity::*};
    let mut book = NoticeBook::default();
    book.storage(&mount_stat(Some(85.0), None), &present(), at(0));
    book.storage(&mount_stat(Some(92.0), None), &present(), at(2_000));
    assert_eq!(brief(&book), [(StorageCapacity, Critical, Active)]);
    let n = &book.list()[0];
    assert_eq!(
        (n.first_observed_ms, n.last_observed_ms),
        (at(0).unix_ms, at(2_000).unix_ms)
    );
    // value unavailable, collector failure and a kept value all mean Unknown
    book.storage(&mount_stat(None, None), &present(), at(4_000));
    assert_eq!(brief(&book), [(StorageCapacity, Critical, Unknown)]);
    book.storage(
        &Observed::unavailable("mountinfo", reason::IO),
        &BTreeSet::new(),
        at(5_000),
    );
    assert_eq!(brief(&book), [(StorageCapacity, Critical, Unknown)]);
    let mut kept = mount_stat(Some(10.0), None);
    kept.update(Err(Failure::Transient(reason::TIMEOUT)), at(5_500));
    book.storage(&kept, &present(), at(5_500));
    assert_eq!(brief(&book), [(StorageCapacity, Critical, Unknown)]);
    // still mounted but no longer listed (covered): Unknown
    let none = Observed::ok(vec![], "mountinfo", at(0));
    book.storage(&none, &present(), at(6_000));
    assert_eq!(brief(&book), [(StorageCapacity, Critical, Unknown)]);
    book.storage(&mount_stat(Some(10.0), None), &present(), at(8_000));
    assert_eq!(brief(&book), [(StorageCapacity, Critical, Resolved)]);
    // recurring: one entry again, with a new first observation
    book.storage(&mount_stat(Some(85.0), None), &present(), at(9_000));
    assert_eq!(brief(&book), [(StorageCapacity, Warning, Active)]);
    assert_eq!(book.list()[0].first_observed_ms, at(9_000).unix_ms);
    // unmounted
    book.storage(&none, &BTreeSet::new(), at(10_000));
    assert_eq!(brief(&book), [(StorageCapacity, Warning, Resolved)]);
}

#[test]
fn resolved_history_is_bounded() {
    let mut book = NoticeBook::default();
    let many = |percent| {
        let mut o = mount_stat(Some(percent), None);
        let first = o.value.as_ref().unwrap()[0].clone();
        o.value = Some(
            (0..150)
                .map(|n| MountStat {
                    mount: format!("/m{n:03}"),
                    ..first.clone()
                })
                .collect(),
        );
        o
    };
    book.storage(&many(99.0), &BTreeSet::new(), at(0));
    book.storage(&many(1.0), &BTreeSet::new(), at(1));
    assert_eq!(book.list().len(), 100);
}

#[test]
fn cpu_temperature_uses_the_sensor_thresholds() {
    let thermal = |celsius: Option<f64>, high, critical| {
        let sensor = TempSensor {
            driver: "coretemp".into(),
            device: "coretemp.0".into(),
            label: Some("Package id 0".into()),
            role: TempRole::CpuPackage,
            celsius: celsius.map_or_else(
                || Observed::unavailable("sysfs/hwmon", reason::IO),
                |c| Observed::ok(c, "sysfs/hwmon", at(0)),
            ),
            high,
            critical,
        };
        Observed::ok(
            Thermal {
                temps: vec![sensor],
                ..Default::default()
            },
            "sysfs/hwmon",
            at(0),
        )
    };
    let run = |c, high, critical| {
        let mut book = NoticeBook::default();
        book.thermal(&thermal(Some(c), high, critical), at(0));
        book.list().first().map(|n| n.severity)
    };
    assert_eq!(run(85.0, Some(80.0), Some(100.0)), Some(Severity::Warning));
    assert_eq!(run(85.0, None, Some(100.0)), None);
    assert_eq!(run(90.0, None, Some(100.0)), Some(Severity::Warning));
    assert_eq!(
        run(100.0, Some(80.0), Some(100.0)),
        Some(Severity::Critical)
    );
    assert_eq!(run(150.0, None, None), None);
    let mut book = NoticeBook::default();
    book.thermal(&thermal(Some(99.0), Some(80.0), None), at(0));
    book.thermal(&thermal(None, Some(80.0), None), at(1));
    assert_eq!(book.list()[0].state, NoticeState::Unknown);
    book.thermal(&thermal(Some(50.0), Some(80.0), None), at(2));
    assert_eq!(book.list()[0].state, NoticeState::Resolved);

    // the state after a warning at 85 (high 80, critical 100)
    let after = |celsius: f64, high, critical| {
        let mut book = NoticeBook::default();
        book.thermal(&thermal(Some(85.0), Some(80.0), Some(100.0)), at(0));
        book.thermal(&thermal(Some(celsius), high, critical), at(1));
        book.list()[0].state
    };
    use NoticeState::*;
    // both thresholds lost: a low reading proves nothing either
    assert_eq!(after(85.0, None, None), Unknown);
    assert_eq!(after(50.0, None, None), Unknown);
    // only "high" lost: 85 is below critical-10, but not below what warned
    assert_eq!(after(85.0, None, Some(100.0)), Unknown);
    assert_eq!(after(79.0, None, Some(100.0)), Resolved);
    assert_eq!(after(79.0, Some(80.0), Some(100.0)), Resolved);

    // an unknown period and a looser limit do not forget what warned
    let mut book = NoticeBook::default();
    book.thermal(&thermal(Some(99.0), Some(80.0), Some(100.0)), at(0));
    book.thermal(&thermal(Some(95.0), None, None), at(1));
    book.thermal(&thermal(Some(95.0), None, Some(100.0)), at(2));
    book.thermal(&thermal(Some(85.0), None, Some(100.0)), at(3));
    assert_eq!(book.list()[0].state, Unknown);
    // a new episode after Resolved starts from its own limit
    book.thermal(&thermal(Some(50.0), Some(80.0), None), at(4));
    book.thermal(&thermal(Some(95.0), None, Some(100.0)), at(5));
    book.thermal(&thermal(Some(85.0), None, Some(100.0)), at(6));
    assert_eq!(book.list()[0].state, Resolved);
}

// ---- processes ----

/// Points proc/<pid>/<name> at "<dir> (deleted)", which leads to a really removed inode.
fn deleted_link(f: &FakeRoot, pid: u32, name: &str) -> File {
    let real = f.path(&format!("home/gone-{pid}-{name}"));
    let held = if name == "cwd" {
        std::fs::create_dir(&real).unwrap();
        let held = File::open(&real).unwrap();
        std::fs::remove_dir(&real).unwrap();
        held
    } else {
        let held = File::create(&real).unwrap();
        std::fs::remove_file(&real).unwrap();
        held
    };
    let suffixed = PathBuf::from(format!("{} (deleted)", real.display()));
    let rel = format!("home/gone-{pid}-{name} (deleted)");
    f.link(&rel, format!("/proc/self/fd/{}", held.as_raw_fd()));
    f.link(&format!("proc/{pid}/{name}"), &suffixed);
    if name == "exe" {
        maps(f, pid, "08:01", held.metadata().unwrap().ino(), &suffixed);
    }
    held
}

/// The mapping of the executable, on the device of the fixture's "/" (8:1)
fn maps(f: &FakeRoot, pid: u32, device: &str, inode: u64, path: &Path) {
    f.write(
        &format!("proc/{pid}/maps"),
        &format!(
            "55d000-55e000 r-xp 00000000 {device} {inode}          {}\n",
            path.display()
        ),
    );
}

fn scan(f: &FakeRoot) -> AgentList {
    let mut l = AgentScanner::new(f.roots()).scan(at(0)).unwrap();
    l.agents.sort_by_key(|a| a.pid);
    l
}

fn claude(pid: u32) -> ProcSpec {
    ProcSpec {
        pid,
        comm: "claude",
        exe: "/b/claude",
        ..Default::default()
    }
}

#[test]
fn a_deleted_suffix_alone_is_not_proof() {
    let f = FakeRoot::new();
    f.write("home/kept (deleted)", "");
    std::fs::create_dir(f.path("home/dir (deleted)")).unwrap();
    f.proc(claude(1));
    f.link("proc/1/exe", f.path("home/kept (deleted)"));
    f.link("proc/1/cwd", f.path("home/dir (deleted)"));
    f.proc(claude(2));
    let _held = (deleted_link(&f, 2, "exe"), deleted_link(&f, 2, "cwd"));
    f.proc(claude(3));
    f.link("proc/3/exe", "/nonexistent/claude (deleted)");
    std::fs::remove_file(f.path("proc/3/cwd")).unwrap();
    f.proc(claude(4));
    let states: Vec<_> = scan(&f)
        .agents
        .iter()
        .map(|a| (a.exe_state, a.workdir_state))
        .collect();
    use LinkState::*;
    assert_eq!(
        states,
        [
            (Unknown, Unknown),
            // a deleted cwd cannot be checked without touching it
            (Deleted, Unknown),
            (Unknown, Unknown),
            (Present, Present)
        ]
    );
}

#[test]
fn deleted_links_are_not_checked_across_namespaces_containers_or_unsafe_mounts() {
    let f = FakeRoot::new();
    let id = "a".repeat(64);
    f.proc(ProcSpec {
        ns: "mnt:[2]",
        ..claude(1)
    });
    f.proc(ProcSpec {
        cgroup: format!("0::/docker-{id}.scope\n"),
        ..claude(2)
    });
    f.proc(claude(3));
    let _held = [
        deleted_link(&f, 1, "cwd"),
        deleted_link(&f, 2, "cwd"),
        deleted_link(&f, 3, "cwd"),
    ];
    f.write(
        "proc/self/mountinfo",
        &format!(
            "{MOUNTS}3 1 0:9 / {} rw - nfs4 h:/ rw\n",
            f.path("home/gone-3-cwd (deleted)").display()
        ),
    );
    assert!(
        scan(&f)
            .agents
            .iter()
            .all(|a| a.workdir_state == LinkState::Unknown)
    );
}

#[test]
fn a_deleted_executable_needs_proof_that_it_is_on_a_local_filesystem() {
    let f = FakeRoot::new();
    let mut held = Vec::new();
    for pid in 1..=6 {
        f.proc(claude(pid));
        held.push(deleted_link(&f, pid, "exe"));
    }
    let ino = |n: usize| held[n].metadata().unwrap().ino();
    let path = |pid: u32| std::fs::read_link(f.path(&format!("proc/{pid}/exe"))).unwrap();
    // a filesystem that mountinfo does not list, as after a lazy unmount
    maps(&f, 2, "00:2f", ino(1), &path(2));
    // a listed filesystem that is not local
    maps(&f, 3, "00:09", ino(2), &path(3));
    // no mapping to go by
    std::fs::remove_file(f.path("proc/4/maps")).unwrap();
    // the link leads somewhere else than what is mapped
    maps(&f, 5, "08:01", ino(4) + 1, &path(5));
    // one of the mappings of that name is elsewhere
    let local = std::fs::read_to_string(f.path("proc/6/maps")).unwrap();
    f.write(
        "proc/6/maps",
        &format!("{local}{}", local.replace("08:01", "00:2f")),
    );
    f.write(
        "proc/self/mountinfo",
        &format!("{MOUNTS}3 1 0:9 / /nas rw - nfs4 h:/ rw\n"),
    );
    let states: Vec<_> = scan(&f).agents.iter().map(|a| a.exe_state).collect();
    use LinkState::*;
    assert_eq!(
        states,
        [Deleted, Unknown, Unknown, Unknown, Unknown, Unknown]
    );
}

#[test]
fn tty_state_and_lifetime_average_come_from_stat() {
    let f = FakeRoot::new();
    let hz = rustix::param::clock_ticks_per_second();
    f.proc(ProcSpec {
        state: 'R',
        ticks: 250 * hz,
        start: 500 * hz,
        ..claude(1)
    });
    f.proc(ProcSpec {
        start: 2_000 * hz,
        ..claude(2)
    });
    let mut l = scan(&f);
    let a = &l.agents[0];
    assert_eq!(
        (a.state, a.has_tty, a.lifetime_cpu_percent),
        ('R', false, Some(50.0))
    );
    assert_eq!(l.agents[1].lifetime_cpu_percent, None);
    let stat = std::fs::read_to_string(f.path("proc/1/stat")).unwrap();
    f.write(
        "proc/1/stat",
        &stat.replacen("R 0 0 0 0", "R 0 0 0 34816", 1),
    );
    l = scan(&f);
    assert!(l.agents[0].has_tty);
}

fn child(f: &FakeRoot, pid: u32, ppid: u32) {
    f.proc(ProcSpec {
        pid,
        ppid,
        comm: "sh",
        exe: "/b/sh",
        ..Default::default()
    });
}

fn tree_pids(a: &Agent) -> Vec<(u32, u8)> {
    a.tree.nodes.iter().map(|n| (n.pid, n.depth)).collect()
}

#[test]
fn trees_are_multi_level_and_nested_agents_own_their_subtree() {
    let f = FakeRoot::new();
    f.proc(claude(10));
    child(&f, 11, 10);
    child(&f, 12, 11);
    f.proc(ProcSpec {
        ppid: 11,
        ..claude(20)
    });
    child(&f, 21, 20);
    child(&f, 30, 999); // missing parent
    child(&f, 40, 41); // cycle without an agent
    child(&f, 41, 40);
    let l = scan(&f);
    assert_eq!(tree_pids(&l.agents[0]), [(11, 1), (12, 2)]);
    assert_eq!(tree_pids(&l.agents[1]), [(21, 1)]);
    let a = &l.agents[0];
    assert!(!a.tree.truncated && !a.tree.partial);
    assert_eq!(a.tree.nodes[0].comm, "sh");
    let page = rustix::param::page_size() as u64;
    assert_eq!(a.rss_bytes.value, Some(10 * page));
    assert_eq!(view::tree_rss(a).value, Some(30 * page));
    assert_eq!(view::tree_cpu(a).status, Status::Pending);
}

#[test]
fn a_cycle_through_the_agent_terminates() {
    let f = FakeRoot::new();
    f.proc(ProcSpec {
        ppid: 11,
        ..claude(10)
    });
    child(&f, 11, 10);
    assert_eq!(tree_pids(&scan(&f).agents[0]), [(11, 1)]);
}

#[test]
fn trees_are_capped_by_depth_and_size() {
    let f = FakeRoot::new();
    f.proc(claude(1));
    for pid in 2..=20 {
        child(&f, pid, pid - 1);
    }
    f.proc(claude(1000));
    for pid in 1001..=1300 {
        child(&f, pid, 1000);
    }
    let l = scan(&f);
    let deep = &l.agents[0].tree;
    assert_eq!((deep.nodes.len(), deep.truncated), (16, true));
    let wide = &l.agents[1].tree;
    assert_eq!((wide.nodes.len(), wide.truncated), (256, true));
    assert_eq!(view::tree_rss(&l.agents[1]).value, None);
}

#[test]
fn tree_cpu_uses_the_previous_sample_and_unreadable_processes_make_it_partial() {
    let f = FakeRoot::new();
    let hz = rustix::param::clock_ticks_per_second();
    f.proc(claude(1));
    child(&f, 2, 1);
    let mut scanner = AgentScanner::new(f.roots());
    scanner.scan(at(0)).unwrap();
    f.proc(ProcSpec {
        pid: 2,
        ppid: 1,
        ticks: hz,
        ..Default::default()
    });
    let l = scanner.scan(at(2_000)).unwrap();
    assert_eq!(l.agents[0].tree.nodes[0].cpu_percent.value, Some(50.0));
    assert_eq!(view::tree_cpu(&l.agents[0]).value, Some(50.0));
    // PID reuse: a new start time has no previous sample
    f.proc(ProcSpec {
        pid: 2,
        ppid: 1,
        ticks: 2 * hz,
        start: 999,
        ..Default::default()
    });
    let l = scanner.scan(at(4_000)).unwrap();
    assert_eq!(
        l.agents[0].tree.nodes[0].cpu_percent.status,
        Status::Pending
    );
    child(&f, 3, 1);
    f.deny("proc/3/stat");
    let l = scanner.scan(at(6_000)).unwrap();
    assert!(l.agents[0].tree.partial);
    assert_eq!(view::tree_rss(&l.agents[0]).value, None);
    assert!(l.agents[0].rss_bytes.value.is_some());
}

// ---- notices: agents ----

const DAY: u64 = 86_400;

fn candidate(cpu: Option<f64>) -> Agent {
    let mut a = agent(5, AgentKind::Claude, cpu, 1127, Project::Deleted);
    a.ppid = 1;
    a.has_tty = false;
    a.exe_state = LinkState::Deleted;
    a.workdir_state = LinkState::Deleted;
    a.lifetime_cpu_percent = Some(99.0);
    a.elapsed_secs = Observed::ok(65 * DAY, "proc", at(0));
    a
}

fn list(agents: Vec<Agent>) -> Observed<AgentList> {
    Observed::ok(
        AgentList {
            agents,
            ..Default::default()
        },
        "proc",
        at(0),
    )
}

struct Agents {
    book: NoticeBook,
    watch: CpuWatch,
}

impl Agents {
    fn new() -> Self {
        Self {
            book: NoticeBook::default(),
            watch: CpuWatch::default(),
        }
    }
    fn see(&mut self, list: &Observed<AgentList>, boot_ms: u64) {
        if let Some(l) = &list.value {
            self.watch.observe(&l.agents, boot_ms);
        }
        self.book.agents(list, &self.watch, at(boot_ms));
    }
    fn kinds(&self) -> Vec<(NoticeKind, NoticeState)> {
        self.book.list().iter().map(|n| (n.kind, n.state)).collect()
    }
    fn stale(&self) -> Option<Notice> {
        self.book
            .list()
            .into_iter()
            .find(|n| n.kind == NoticeKind::StaleAgent && n.state == NoticeState::Active)
    }
}

#[test]
fn a_65_day_deleted_agent_is_a_candidate_on_the_first_scan() {
    let f = FakeRoot::new();
    let hz = rustix::param::clock_ticks_per_second();
    let page = rustix::param::page_size() as u64;
    f.write("proc/uptime", &format!("{}.00 0.00\n", 65 * DAY + 10));
    f.proc(ProcSpec {
        ppid: 1,
        ticks: 65 * DAY * hz,
        start: 10 * hz,
        rss_pages: (11 << 30) / 10 / page,
        ..claude(5)
    });
    let _held = (deleted_link(&f, 5, "exe"), deleted_link(&f, 5, "cwd"));
    let l = scan(&f);
    let mut a = Agents::new();
    a.see(&Observed::ok(l, "proc", at(0)), 0);
    let n = a.stale().expect("candidate");
    assert_eq!(n.severity, Severity::Warning);
    let text = n.evidence.join("\n");
    assert!(text.contains("lifetime average CPU 100%"), "{text}");
    assert!(!text.contains("observed by Aye"), "{text}");
    assert!(text.contains("PPID 1") && text.contains("no controlling terminal"));
    assert!(text.contains("RSS 1.1G"), "{text}");
    assert_eq!(n.evidence.last().unwrap(), "Manual inspection recommended");
}

#[test]
fn each_stale_rule_is_required() {
    let stale = |change: fn(&mut Agent)| {
        let mut agent = candidate(Some(0.0));
        change(&mut agent);
        let mut a = Agents::new();
        a.see(&list(vec![agent]), 0);
        a.stale().is_some()
    };
    assert!(stale(|_| {}));
    assert!(stale(|a| a.exe_state = LinkState::Present));
    assert!(stale(|a| a.workdir_state = LinkState::Present));
    // normal long running daemon, PPID 1 only
    assert!(!stale(|a| {
        a.exe_state = LinkState::Present;
        a.workdir_state = LinkState::Present;
    }));
    assert!(!stale(
        |a| a.elapsed_secs = Observed::ok(DAY - 1, "proc", at(0))
    ));
    // deleted exe only / deleted cwd only, idle
    assert!(!stale(|a| a.lifetime_cpu_percent = Some(49.0)));
    assert!(!stale(|a| {
        a.lifetime_cpu_percent = None;
        a.exe_state = LinkState::Present;
    }));
}

#[test]
fn observed_cpu_needs_120_continuous_seconds() {
    let mut agent = candidate(Some(95.0));
    agent.lifetime_cpu_percent = Some(1.0);
    let busy = list(vec![agent.clone()]);
    let mut a = Agents::new();
    let mut t = 0;
    while t < 120_000 {
        a.see(&busy, t);
        assert!(a.stale().is_none(), "{t}");
        t += 5_000;
    }
    a.see(&busy, t);
    let text = a.stale().unwrap().evidence.join("\n");
    assert!(
        text.contains("observed by Aye: >=90% CPU continuously for 120s")
            && text.contains("lifetime average CPU 1%"),
        "{text}"
    );
    // a gap restarts the timer: still high, so neither Active nor Resolved
    a.see(&busy, t + 7_000);
    assert!(
        a.kinds()
            .contains(&(NoticeKind::StaleAgent, NoticeState::Unknown))
    );
    // a counter reset (pending CPU) also restarts it
    let mut reset = agent.clone();
    reset.cpu_percent = Observed::pending("proc");
    a.see(&list(vec![reset]), t + 9_000);
    assert!(a.stale().is_none());
    // measured idle: resolved
    let mut idle = agent.clone();
    idle.cpu_percent = Observed::ok(0.0, "proc", at(0));
    a.see(&list(vec![idle]), t + 11_000);
    assert!(
        a.kinds()
            .contains(&(NoticeKind::StaleAgent, NoticeState::Resolved))
    );
    // a short spike never fires
    let mut s = Agents::new();
    s.see(&busy, 0);
    s.see(&busy, 5_000);
    assert!(s.stale().is_none());
}

#[test]
fn agent_notices_need_positive_evidence_to_resolve() {
    use {NoticeKind::*, NoticeState::*};
    let mut deleted = candidate(Some(0.0));
    deleted.lifetime_cpu_percent = Some(0.0);
    let mut a = Agents::new();
    a.see(&list(vec![deleted.clone()]), 0);
    // DeletedExecutable is Info, DeletedWorkdir is Warning
    assert_eq!(
        a.kinds(),
        [(DeletedWorkdir, Active), (DeletedExecutable, Active)]
    );
    assert_eq!(a.book.list()[1].severity, Severity::Info);

    let mut unknown = deleted.clone();
    unknown.exe_state = LinkState::Unknown;
    unknown.workdir_state = LinkState::Unknown;
    unknown.project = Observed::unavailable("proc", reason::IO);
    a.see(&list(vec![unknown]), 2_000);
    assert!(a.kinds().iter().all(|(_, s)| *s == Unknown));

    a.see(&list(vec![deleted.clone()]), 4_000);
    let mut partial = list(vec![]);
    partial.value.as_mut().unwrap().unreadable = 1;
    a.see(&partial, 6_000);
    assert!(a.kinds().iter().all(|(_, s)| *s == Unknown));

    a.see(&list(vec![deleted.clone()]), 8_000);
    a.see(&Observed::unavailable("proc", reason::IO), 10_000);
    assert!(a.kinds().iter().all(|(_, s)| *s == Unknown));

    // PID reuse never inherits
    let mut reused = deleted.clone();
    reused.start_ticks = 77;
    a.see(&list(vec![reused]), 12_000);
    let states: Vec<_> = a
        .book
        .list()
        .iter()
        .map(|n| (n.target.clone(), n.state, n.first_observed_ms))
        .collect();
    assert_eq!(states.len(), 4);
    assert!(states.iter().all(|(t, s, first)| match t {
        NoticeTarget::Agent {
            start_ticks: 77, ..
        } => *s == Active && *first == at(12_000).unix_ms,
        _ => *s == Resolved,
    }));

    a.see(&list(vec![]), 14_000);
    assert!(a.kinds().iter().all(|(_, s)| *s == Resolved));
}

#[test]
fn sustained_cpu_keeps_the_existing_rule() {
    let busy = list(vec![agent(
        1,
        AgentKind::Codex,
        Some(95.0),
        1,
        Project::Home,
    )]);
    let mut a = Agents::new();
    for n in 0..60 {
        a.see(&busy, n * 5_000);
    }
    assert!(a.kinds().is_empty());
    a.see(&busy, 300_000);
    assert_eq!(a.kinds(), [(NoticeKind::SustainedCpu, NoticeState::Active)]);
}

// ---- store, json, doctor ----

#[test]
fn the_store_publishes_notices_once_and_ages_them_to_unknown() {
    let f = FakeRoot::new();
    f.proc(claude(5));
    let _held = deleted_link(&f, 5, "exe");
    let s = Server::unix(
        f.path("home/d.sock"),
        ok_json(r#"[{"Id":"aaa","Names":["/lab-g"],"State":"exited"}]"#),
    );
    let clock = Arc::new(FakeClock::default());
    let mut c = config(&f, closed_port());
    c.clock = clock.clone();
    c.fast = Duration::from_secs(3_600);
    c.slow = Duration::from_secs(3_600);
    let store = Store::start(c);
    let ours = || {
        let snapshot = store.snapshot();
        snapshot
            .notices
            .into_iter()
            .find(|n| n.kind == NoticeKind::DeletedExecutable)
    };
    wait_until("notice", || ours().is_some());
    wait_until("containers", || store.snapshot().containers.value.is_some());
    let snapshot = store.snapshot();
    assert_eq!(snapshot.containers.value.unwrap()[0].name, "lab-g");
    assert!(snapshot.container_names.value.unwrap().is_empty());
    wait_until("mounts", || store.snapshot().mounts.value.is_some());
    assert_eq!(s.requests().len(), 1);
    assert_eq!(ours().unwrap().state, NoticeState::Active);
    clock.set(at(6_001));
    assert_eq!(ours().unwrap().state, NoticeState::Unknown);
}

#[test]
fn json_is_unchanged_and_doctor_reports_without_names() {
    let mut s = snapshot();
    s.mounts = mount_stat(Some(99.0), None);
    s.containers = Observed::unavailable("docker", reason::PERMISSION);
    let mut book = NoticeBook::default();
    book.storage(&s.mounts, &present(), at(0));
    s.notices = book.list();
    let l = s.agents.value.as_mut().unwrap();
    l.agents[0].exe_state = LinkState::Unknown;
    l.agents[1].tree.partial = true;
    for command in [
        Command::Status { json: true },
        Command::Agents { json: true },
    ] {
        let json = render(command, &s);
        for key in [
            "containers\"",
            "mounts",
            "notices",
            "exe_state",
            "tree",
            "has_tty",
            "lifetime",
        ] {
            assert!(!json.contains(key), "{key}");
        }
    }
    let doctor = render(Command::Doctor, &s);
    let line = |item: &str| {
        doctor
            .lines()
            .find(|l| l.split_whitespace().next() == Some(item))
            .unwrap_or_else(|| panic!("{item}: {doctor}"))
    };
    assert!(line("containers").contains(reason::PERMISSION));
    assert!(line("inodes").contains("not ok: 1 of 1"));
    assert!(line("tmpfs").contains("0 mounts"));
    assert!(line("agent_state").contains("exe unknown: 1 of 30"));
    assert!(line("process_tree").contains("partial: 1 of 30"));
    assert!(line("notices").contains("active 1"));
    for secret in ["lab-g", "1234567", "my-app"] {
        assert!(!doctor.contains(secret), "{doctor}");
    }
}

#[test]
fn a_missing_workdir_still_warns_where_the_link_count_is_unverified() {
    let kinds = |change: fn(&mut Agent)| {
        let mut agent = candidate(Some(0.0));
        agent.exe_state = LinkState::Present;
        agent.workdir_state = LinkState::Unknown;
        change(&mut agent);
        let mut a = Agents::new();
        a.see(&list(vec![agent]), 0);
        a.kinds()
    };
    let deleted = (NoticeKind::DeletedWorkdir, NoticeState::Active);
    assert!(kinds(|_| {}).contains(&deleted));
    assert!(!kinds(|a| a.container_id = Some("c".into())).contains(&deleted));
    assert!(!kinds(|a| a.workdir_state = LinkState::Present).contains(&deleted));
    // unconfirmed deletion is never evidence for a stale agent
    let stale = (NoticeKind::StaleAgent, NoticeState::Active);
    assert!(!kinds(|_| {}).contains(&stale));
}
