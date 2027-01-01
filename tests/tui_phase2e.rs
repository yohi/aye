mod support;
use aye::{
    collect::{
        agents::*,
        docker::{Container, Health},
        observe::{
            net::{NetInterface, NetKind, NetRates, NetReport},
            sensors::{TempRole, TempSensor, Thermal},
        },
        repository::{DirectoryId, Head, Repository, Worktree, WorktreeId},
        storage::{DiskUsage, InodeUsage, MountStat},
    },
    model::*,
    notices::*,
    store::*,
    tui::{ProjectSort, ServiceSort, app::*},
};
use ratatui::crossterm::event::KeyCode::*;
use std::collections::BTreeSet;
use support::*;

const SCREENS: [Screen; 8] = [
    Screen::Overview,
    Screen::System,
    Screen::Resources,
    Screen::Agents,
    Screen::Llms,
    Screen::Services,
    Screen::Projects,
    Screen::Network,
];
const SIZES: [(u16, u16); 5] = [(80, 24), (120, 40), (160, 50), (200, 60), (240, 70)];

fn ok<T: Clone>(v: T) -> Observed<T> {
    Observed::ok(v, "test", at(0))
}

fn has(text: &str, wants: &[&str]) {
    for want in wants {
        assert!(text.contains(want), "{want}\n{text}");
    }
}

fn on(screen: Screen, size: (u16, u16)) -> App {
    App {
        screen,
        terminal_width: size.0,
        terminal_height: size.1,
        ..Default::default()
    }
}

/// Everything seen while scrolling an open page or a line page to its end
fn scrolled(app: &mut App, s: &Snapshot, size: (u16, u16)) -> String {
    let mut seen = String::new();
    for _ in 0..200 {
        seen.push_str(&show(app, s, size.0, size.1));
        press(app, s, &[Down]);
    }
    seen
}

fn container(n: usize, state: &str, health: Health) -> Container {
    Container {
        id: format!("{n:064}"),
        name: format!("svc-{n:02}"),
        image: format!("registry.example/long/image/path/number-{n}:latest"),
        state: state.into(),
        status: format!("Up {n} hours"),
        health,
        compose_project: Some(format!("proj-{}", n % 3)),
        compose_service: Some(format!("web-{n}")),
    }
}

fn mount(
    name: &str,
    device: &str,
    tmpfs: bool,
    capacity: f64,
    inodes: f64,
    available: u64,
) -> MountStat {
    MountStat {
        device: device.into(),
        mount: name.into(),
        fs_type: if tmpfs { "tmpfs" } else { "ext4" }.into(),
        is_tmpfs: tmpfs,
        capacity: ok(DiskUsage {
            total: 100 << 30,
            used: (capacity as u64) << 30,
            percent: capacity,
        }),
        inodes: ok(InodeUsage {
            total: 1_000,
            free: available,
            available,
            used: 1_000 - available,
            percent: inodes,
        }),
    }
}

fn nic(name: &str, kind: NetKind) -> NetInterface {
    NetInterface {
        name: name.into(),
        ifindex: Some(2),
        kind,
        wireless: false,
        state: Some("up".into()),
        mtu: Some(1500),
        speed_mbps: Some(2500),
        duplex: Some("full".into()),
        rates: ok(NetRates {
            rx_bps: 2048.0,
            tx_bps: 1024.0,
            rx_pps: 1.0,
            tx_pps: 1.0,
        }),
        rx_errors: 3,
        rx_drops: 4,
        tx_errors: 5,
        tx_drops: 6,
    }
}

fn repository(inode: u64, branch: Option<&str>) -> Repository {
    let id = |inode| DirectoryId {
        mount: 1,
        major: 8,
        minor: 1,
        inode,
    };
    let root = format!("/code/{inode}/same-name");
    Repository {
        id: id(inode),
        root: root.clone().into(),
        git_dir: format!("{root}/.git").into(),
        common_dir: format!("{root}/.git").into(),
        head: branch.map_or(Head::Detached, |b| Head::Branch(b.into())),
        worktree: Some(Worktree {
            id: WorktreeId {
                root: id(inode + 1),
                git_dir: id(inode + 2),
            },
            root: root.into(),
        }),
    }
}

/// The default snapshot plus containers, mounts, interfaces, repositories,
/// a process tree and notices
fn rich() -> Snapshot {
    let mut s = snapshot();
    s.thermal = ok(Thermal::default());
    let mut containers = vec![
        container(0, "running", Health::Healthy),
        container(1, "exited", Health::Unknown),
        container(2, "running", Health::Unhealthy),
    ];
    containers.extend((3..40).map(|n| container(n, "running", Health::Unknown)));
    s.containers = ok(containers);
    let mounts = vec![
        mount("/", "8:1", false, 91.0, 25.0, 750),
        mount("/data", "8:2", false, 25.0, 96.0, 40),
        mount("/tmp", "0:30", true, 10.0, 100.0, 0),
    ];
    s.mounts = ok(mounts.clone());
    let present: BTreeSet<_> = mounts
        .iter()
        .map(|m| (m.device.clone(), m.mount.clone()))
        .collect();
    let mut book = NoticeBook::default();
    book.storage(&s.mounts, &present, at(0));
    let mut notices = book.list();
    let mut stale = notice(
        NoticeKind::StaleAgent,
        "opencode 1234567: stale agent candidate",
    );
    stale.evidence = vec![
        "lifetime average CPU 99%".into(),
        "Manual inspection recommended".into(),
    ];
    notices.push(stale);
    sort(&mut notices);
    s.notices = notices;

    s.network = ok(NetReport {
        interfaces: std::iter::once(nic("docker0", NetKind::Bridge))
            .chain([nic("eno1", NetKind::Physical)])
            .chain((0..30).map(|n| nic(&format!("veth{n:011}"), NetKind::Veth)))
            .collect(),
        physical: nic("x", NetKind::Physical).rates,
        virtual_total: nic("x", NetKind::Physical).rates,
    });

    let list = &mut s.agents.value.as_mut().unwrap().agents;
    for (i, a) in list.iter_mut().enumerate().take(12) {
        let (inode, branch) = match i {
            0 => (10, None),
            1 => (20, Some("feature/a-very-long-branch-name")),
            _ if i % 2 == 0 => (10, None),
            _ => (20, Some("feature/a-very-long-branch-name")),
        };
        a.environment = Environment::Host;
        a.container_id = None;
        a.repository = ok(repository(inode, branch).into());
    }
    let heavy = &mut list[0];
    heavy.exe_state = LinkState::Deleted;
    heavy.workdir_state = LinkState::Deleted;
    heavy.tree = ProcessTree {
        nodes: (1..=20)
            .map(|n| ProcessNode {
                pid: 5_000 + n,
                ppid: 1234567,
                start_ticks: 1,
                depth: 1 + u8::from(n % 2 == 0),
                comm: format!("child-{n}"),
                state: 'R',
                rss_bytes: ok(1 << 20),
                cpu_percent: ok(1.0),
                elapsed_secs: ok(60),
            })
            .collect(),
        truncated: false,
        partial: false,
    };
    s
}

/// Nothing could be observed
fn dark() -> Snapshot {
    let mut s = Snapshot::empty(at(0));
    s.containers = Observed::unavailable("docker", reason::PERMISSION);
    s.mounts = Observed::unavailable("mountinfo", reason::PERMISSION);
    s.network = Observed::unavailable("proc/net/dev", reason::PERMISSION);
    s.agents = Observed::unavailable("proc", reason::PERMISSION);
    s.thermal = Observed::unsupported("sysfs/hwmon", reason::NOT_SUPPORTED);
    s
}

#[test]
fn all_screens_draw_at_every_size_and_state() {
    for s in [rich(), dark(), Snapshot::empty(at(0))] {
        for screen_ in SCREENS {
            let mut app = on(screen_, (80, 24));
            for (w, h) in SIZES.into_iter().chain([(24, 6), (23, 5), (44, 10)]) {
                screen(&app, &s, w, h);
            }
            for w in (24..=160).step_by(7) {
                for h in (6..=50).step_by(5) {
                    screen(&app, &s, w, h);
                }
            }
            // selected, opened and the other network view
            press(&mut app, &s, &[Down, Down, Enter, Down]);
            for (w, h) in SIZES.into_iter().chain([(24, 6), (60, 12)]) {
                screen(&app, &s, w, h);
            }
            press(&mut app, &s, &[Esc, Char('v'), Down, Enter]);
            for (w, h) in SIZES.into_iter().chain([(24, 6), (60, 12)]) {
                screen(&app, &s, w, h);
            }
        }
    }
}

#[test]
fn eight_tabs_are_reachable_and_identifiable_at_80_columns() {
    let s = rich();
    let mut app = on(Screen::Overview, (80, 24));
    for expected in SCREENS.into_iter().cycle().take(9) {
        assert_eq!(app.screen, expected);
        let text = show(&app, &s, 80, 24);
        let tabs = text.lines().nth(1).unwrap();
        has(
            tabs,
            &[
                "1 ", "2 Sys", "3 Res", "4 Agents", "5 LLMs", "6 Svc", "7 Proj", "8 Net",
            ],
        );
        assert!(tabs.contains('[') && tabs.contains(']'), "{tabs}");
        has(&text, &["Aye", "LIVE", "12:40:05", "q Quit"]);
        press(&mut app, &s, &[Tab]);
    }
    press(&mut app, &s, &[Char('1'), BackTab]);
    assert_eq!(app.screen, Screen::Network);
    for (key, expected) in ('1'..='8').zip(SCREENS) {
        press(&mut app, &s, &[Char(key)]);
        assert_eq!(app.screen, expected);
    }
    has(
        &show(&app, &s, 120, 40),
        &["6 Services", "7 Projects", "[8 Network & Alerts]"],
    );
    has(&show(&app, &s, 60, 20), &["Network & Alerts  1 2 3"]);
    press(&mut app, &s, &[Esc]);
    assert_eq!(app.screen, Screen::Overview);
}

#[test]
fn warnings_are_on_the_first_80x24_view_of_every_screen() {
    let s = rich();
    for screen_ in SCREENS {
        let text = show(&on(screen_, (80, 24)), &s, 80, 24);
        let last = text.lines().last().unwrap();
        has(last, &["! CRIT", "more)"]);
    }
    let overview = show(&on(Screen::Overview, (80, 24)), &s, 80, 24);
    has(
        &overview,
        &[
            "Warnings 3 crit, 1 warn",
            "Stale agents 1",
            "Containers 39 run, 1 unhealthy",
            "Active repos 2, worktrees 2",
            "Storage CRIT",
            "CPU (host)",
        ],
    );
}

#[test]
fn only_active_warnings_are_pinned_or_counted() {
    let mut s = rich();
    for (n, state) in s.notices.iter_mut().zip(
        [NoticeState::Unknown, NoticeState::Resolved]
            .into_iter()
            .cycle(),
    ) {
        n.state = state;
    }
    let mut info = notice(NoticeKind::DeletedExecutable, "info only");
    info.severity = Severity::Info;
    s.notices.push(info);
    let text = show(&on(Screen::Overview, (120, 40)), &s, 120, 40);
    assert!(
        !text.contains("info only") && !text.contains("! CRIT"),
        "{text}"
    );
    has(
        &text,
        &[
            "Warnings 0+? crit, 0+? warn",
            "No alerts from available data",
        ],
    );
    let mut app = on(Screen::Network, (120, 40));
    press(&mut app, &s, &[Char('v')]);
    has(
        &show(&app, &s, 120, 40),
        &["INFO", "Unknown", "Resolved", "info only"],
    );
}

#[test]
fn warning_counts_are_marked_when_temperature_or_a_notice_is_uncertain() {
    let package = |celsius| {
        ok(Thermal {
            temps: vec![TempSensor {
                driver: "coretemp".into(),
                device: "coretemp.0".into(),
                label: None,
                role: TempRole::CpuPackage,
                celsius,
                high: Some(80.0),
                critical: Some(100.0),
            }],
            ..Default::default()
        })
    };
    let overview = |change: &dyn Fn(&mut Snapshot)| {
        let mut s = rich();
        change(&mut s);
        show(&on(Screen::Overview, (80, 24)), &s, 80, 24)
    };
    let certain = ["Warnings 3 crit, 1 warn", "Stale agents 1 "];
    let uncertain = ["Warnings 3+? crit, 1+? warn", "Stale agents 1+?"];
    has(&overview(&|s| s.thermal = package(ok(40.0))), &certain);
    // no sensor at all is not a failure to observe
    has(
        &overview(&|s| s.thermal = Observed::unsupported("sysfs/hwmon", reason::NOT_SUPPORTED)),
        &certain,
    );
    has(
        &overview(&|s| s.thermal = Observed::unavailable("sysfs/hwmon", reason::IO)),
        &uncertain,
    );
    has(
        &overview(&|s| s.thermal = Observed::pending("sysfs/hwmon")),
        &uncertain,
    );
    has(
        &overview(&|s| {
            s.thermal = package(Observed::unavailable("sysfs/hwmon", reason::IO));
        }),
        &uncertain,
    );
    has(
        &overview(&|s| {
            let mut old = notice(NoticeKind::CpuTemperature, "was hot");
            old.state = NoticeState::Unknown;
            s.notices.push(old);
        }),
        &uncertain,
    );
}

#[test]
fn stale_agents_give_no_repository_count() {
    let mut s = rich();
    s.agents.status = Status::Stale;
    let text = show(&on(Screen::Overview, (80, 24)), &s, 80, 24);
    has(&text, &["Active repos Stale"]);
    assert!(!text.contains("worktrees"), "{text}");
}

#[test]
fn an_unknown_alert_does_not_blame_observation_alone() {
    let mut s = rich();
    for n in &mut s.notices {
        n.state = NoticeState::Unknown;
    }
    let mut app = on(Screen::Network, (120, 40));
    press(&mut app, &s, &[Char('v'), Down, Enter]);
    let text = scrolled(&mut app, &s, (120, 40));
    has(&text, &["cannot be evaluated now", "last warning"]);
}

#[test]
fn services_list_counts_sort_filter_and_detail() {
    let s = rich();
    for size in SIZES {
        let mut app = on(Screen::Services, size);
        has(
            &show(&app, &s, size.0, size.1),
            &[
                "39 running",
                "1 stopped",
                "1 unhealthy",
                "systemd: not collected",
                "NAME",
                "STATE",
                "HEALTH",
                "svc-00",
            ],
        );
        press(&mut app, &s, &[Down; 60]);
        assert_eq!(app.selected, Some(39));
        assert_eq!(app.target, Some(Target::Service(format!("{:064}", 1))));
        press(&mut app, &s, &[Up]);
        assert_eq!(app.selected, Some(38));
        has(&show(&app, &s, size.0, size.1), &["svc-39"]);
        press(&mut app, &s, &[Enter]);
        has(
            &scrolled(&mut app, &s, size),
            &[
                "Compose project: proj-0",
                "Compose service: web-39",
                "Status / uptime: Up 39 hours",
                "Health: unknown",
            ],
        );
        press(&mut app, &s, &[Esc]);
        assert_eq!(app.selected, Some(38));
    }

    let mut app = on(Screen::Services, (120, 40));
    // the selection follows the container through a new order
    press(&mut app, &s, &[Down, Down]);
    assert_eq!(app.target, Some(Target::Service(format!("{:064}", 2))));
    press(&mut app, &s, &[Char('s'), Char('s')]);
    assert_eq!(app.service_sort, ServiceSort::Health);
    assert_eq!(app.selected, Some(0));
    press(&mut app, &s, &[Char('/')]);
    for c in "unhealthy".chars() {
        press(&mut app, &s, &[Char(c)]);
    }
    press(&mut app, &s, &[Enter]);
    let text = show(&app, &s, 120, 40);
    has(&text, &["svc-02", "Filter: /unhealthy"]);
    assert!(!text.contains("svc-05"), "{text}");
    // the Agents screen keeps its own filter
    assert!(app.filter.is_empty());
}

#[test]
fn unobservable_docker_is_a_reason_not_zero() {
    let s = dark();
    for size in SIZES {
        let text = show(&on(Screen::Services, size), &s, size.0, size.1);
        has(&text, &["Unavailable: permission denied"]);
        assert!(
            !text.contains("0 running") && !text.contains("0 unhealthy"),
            "{text}"
        );
    }
    let text = show(&on(Screen::Overview, (80, 24)), &s, 80, 24);
    has(
        &text,
        &["Containers Unavailable", "Active repos Unavailable"],
    );
}

#[test]
fn projects_keep_same_names_apart_and_never_show_partial_totals() {
    let mut s = rich();
    s.agents.value.as_mut().unwrap().agents[1].rss_bytes =
        Observed::unavailable("proc", reason::PERMISSION);
    for size in SIZES {
        let mut app = on(Screen::Projects, size);
        let text = show(&app, &s, size.0, size.1);
        has(
            &text,
            &[
                "2 repositories",
                "#1 same-name",
                "#2 same-name",
                "Unknown",
                "Only worktrees with observed agents",
                "AGENTS",
                "WARN",
            ],
        );
        // the repository with an unmeasured agent has no RSS total
        let row = text
            .lines()
            .find(|l| l.contains("#2 same-name") && l.contains('│'))
            .unwrap();
        assert!(row.contains("n/a"), "{row}");
        press(&mut app, &s, &[Down, Enter]);
        has(
            &scrolled(&mut app, &s, size),
            &[
                "Detached HEAD",
                "opencode #1234567",
                "state S",
                "WARN Stale agent",
                "Agents observed: 6",
            ],
        );
        press(&mut app, &s, &[Esc, Down, Enter]);
        has(
            &scrolled(&mut app, &s, size),
            &["feature/a-very-long-branch", "claude #2000"],
        );
        press(&mut app, &s, &[Esc, Down, Enter]);
        let unknown = scrolled(&mut app, &s, size);
        has(&unknown, &["not attributed", "opencode #3026"]);
    }
    let mut app = on(Screen::Projects, (120, 40));
    let sorts = [
        ProjectSort::Agents,
        ProjectSort::Cpu,
        ProjectSort::Rss,
        ProjectSort::Warnings,
        ProjectSort::Name,
    ];
    for sort in sorts {
        press(&mut app, &s, &[Char('s')]);
        assert_eq!(app.project_sort, sort);
        let text = show(&app, &s, 120, 40);
        // the unverified row stays last whatever the order
        let row = |label: &str| {
            text.lines()
                .position(|l| l.contains('│') && l.contains(label))
                .unwrap_or_else(|| panic!("{label}\n{text}"))
        };
        let unknown = row("│ Unknown");
        assert!(
            row("#1 same-name") < unknown && row("#2 same-name") < unknown,
            "{text}"
        );
    }
}

#[test]
fn network_lists_every_interface_with_link_details_and_history() {
    let s = rich();
    for size in SIZES {
        let mut app = on(Screen::Network, size);
        let text = show(&app, &s, size.0, size.1);
        has(
            &text,
            &[
                "[Interfaces]",
                "INTERFACE",
                "TYPE",
                "eno1",
                "physical",
                "bridge",
            ],
        );
        // physical before virtual
        assert!(text.find("eno1") < text.find("docker0"), "{text}");
        press(&mut app, &s, &[Down, Enter]);
        has(
            &scrolled(&mut app, &s, size),
            &[
                "speed 2500Mb/s",
                "duplex full",
                "MTU 1500",
                "RX 3 · TX 5",
                "RX 4 · TX 6",
                "RX physical total",
                "TX physical total",
            ],
        );
        press(&mut app, &s, &[Esc]);
        press(&mut app, &s, &[Down; 60]);
        has(&show(&app, &s, size.0, size.1), &["veth00000000029"]);
    }
    let text = show(&on(Screen::Network, (80, 24)), &dark(), 80, 24);
    has(&text, &["Unavailable: permission denied"]);
}

#[test]
fn alerts_view_filters_sorts_and_opens_evidence() {
    let s = rich();
    for size in SIZES {
        let mut app = on(Screen::Network, size);
        press(&mut app, &s, &[Char('v')]);
        has(
            &show(&app, &s, size.0, size.1),
            &[
                "Active 4",
                "SEV",
                "CRIT",
                "Sources: filesystems Ok",
                "agents Ok",
            ],
        );
        press(&mut app, &s, &[Down; 9]);
        assert_eq!(app.selected, Some(3));
        press(&mut app, &s, &[Char('/')]);
        for c in "stale".chars() {
            press(&mut app, &s, &[Char(c)]);
        }
        press(&mut app, &s, &[Enter, Down, Enter]);
        has(
            &scrolled(&mut app, &s, size),
            &[
                "Severity: WARN · Active",
                "Target: agent pid 1234567",
                "Observed: observed",
                "Threshold: threshold",
                "First observed:",
                "Last observed:",
                "Manual inspection recommended",
            ],
        );
        press(&mut app, &s, &[Esc]);
        assert_eq!((app.screen, app.selected), (Screen::Network, Some(0)));
    }
    let mut app = on(Screen::Network, (120, 40));
    press(&mut app, &s, &[Char('v')]);
    for _ in 0..4 {
        press(&mut app, &s, &[Char('s')]);
        has(&show(&app, &s, 120, 40), &["Active 4"]);
    }
    let mut app = on(Screen::Network, (80, 24));
    press(&mut app, &s, &[Char('v')]);
    has(
        &show(&app, &dark(), 80, 24),
        &[
            "filesystems Unavailable",
            "temperature Unsupported",
            "agents Unavailable",
        ],
    );
}

#[test]
fn resources_show_capacity_inodes_tmpfs_and_state_words() {
    let s = rich();
    for size in SIZES {
        let mut app = on(Screen::Resources, size);
        let text = scrolled(&mut app, &s, size);
        has(
            &text,
            &[
                "Filesystems & Inodes",
                "INODES",
                "STATE",
                "CAP CRIT",
                "INODE CRIT",
                "INODE FULL",
                "tmpfs",
                "not reserved RAM",
                "960 used, 40 available, 1000 total",
            ],
        );
    }
    let mut s = rich();
    s.notices.clear();
    s.mounts.value.as_mut().unwrap()[0].inodes =
        Observed::unsupported("statvfs", reason::NOT_SUPPORTED);
    let mut app = on(Screen::Resources, (120, 40));
    let text = scrolled(&mut app, &s, (120, 40));
    has(&text, &["INODE unsup", "Unsupported"]);
    let row = text
        .lines()
        .find(|l| l.contains("INODE unsup"))
        .unwrap_or_default();
    assert!(!row.contains("OK") && !row.contains(" 0%"), "{row}");
    let mut app = on(Screen::Resources, (80, 24));
    has(
        &scrolled(&mut app, &dark(), (80, 24)),
        &["Unavailable: permission denied"],
    );
}

#[test]
fn agents_mark_warnings_and_detail_the_process_tree() {
    let mut s = rich();
    for size in SIZES {
        let mut app = on(Screen::Agents, size);
        has(&show(&app, &s, size.0, size.1), &["! opencode"]);
        press(&mut app, &s, &[Down, Enter]);
        has(
            &scrolled(&mut app, &s, size),
            &[
                "WARN Active:",
                "Manual inspection recommended",
                "Executable: Deleted",
                "Working dir state: Deleted",
                "Own:",
                "CPU 100% · RSS 1.1G",
                "Tree total (agent + descendants):",
                "CPU 120%",
                "child-20 #5020",
            ],
        );
    }
    s.agents.value.as_mut().unwrap().agents[0].tree.partial = true;
    let mut app = on(Screen::Agents, (80, 24));
    press(&mut app, &s, &[Down, Enter]);
    let text = scrolled(&mut app, &s, (80, 24));
    has(&text, &["CPU Unavailable", "partial: some processes"]);
    assert!(!text.contains("CPU 120%"), "{text}");
}

#[test]
fn long_and_hostile_names_stay_inside_the_layout() {
    let mut s = rich();
    let name = format!("\x1b[31m{}", "長い名前".repeat(40));
    s.containers.value.as_mut().unwrap()[0].name = name.clone();
    s.containers.value.as_mut().unwrap()[0].image = name.clone();
    s.network.value.as_mut().unwrap().interfaces[1].name = name.clone();
    s.mounts.value.as_mut().unwrap()[0].mount = name;
    for screen_ in [Screen::Services, Screen::Resources, Screen::Network] {
        let mut app = on(screen_, (80, 24));
        press(&mut app, &s, &[Down, Enter]);
        for (w, h) in SIZES {
            assert!(!show(&app, &s, w, h).contains('\x1b'));
            assert!(!show(&on(screen_, (w, h)), &s, w, h).contains('\x1b'));
        }
    }
}

#[test]
fn an_opened_item_that_disappears_closes() {
    let mut s = rich();
    let mut app = on(Screen::Services, (80, 24));
    press(&mut app, &s, &[Down, Enter]);
    assert!(app.open.is_some());
    s.containers = ok(Vec::new());
    app.clamp(&s);
    assert_eq!((app.open.clone(), app.selected), (None, None));
    has(&show(&app, &s, 80, 24), &["No containers reported"]);
}

#[test]
fn phase25_network_draws_each_physical_history_once_beside_active_alerts() {
    let s = rich();
    for size in SIZES {
        let app = on(Screen::Network, size);
        let text = show(&app, &s, size.0, size.1);
        for metric in ["RX physical total", "TX physical total"] {
            assert_eq!(text.matches(metric).count(), 1, "{text}");
        }
        if size.0 >= 120 {
            assert!(
                text.lines().any(|line| {
                    line.contains("╭─ Interfaces ") && line.contains("╭─ Interface: eno1 ")
                }),
                "{text}"
            );
            has(&text, &["Active Alerts", "Errors / Drops: cumulative"]);
        }
    }
}

#[test]
fn phase25_services_put_running_first_and_keep_stopped_filterable() {
    let mut s = rich();
    s.containers = ok(vec![
        container(0, "exited", Health::Unknown),
        container(1, "created", Health::Unknown),
        container(2, "running", Health::Healthy),
    ]);
    let mut app = on(Screen::Services, (160, 50));
    let text = show(&app, &s, 160, 50);
    has(
        &text,
        &["1 running", "2 stopped", "Filter: All", "running first"],
    );
    assert!(
        text.lines().any(|line| {
            line.contains("╭─ Containers ") && line.contains("╭─ Container: svc-02 ")
        }),
        "{text}"
    );
    // The left table ends near its three rows, even at 50 lines.
    assert!(
        text.lines().take(12).any(|line| line.starts_with('╰')),
        "{text}"
    );
    press(&mut app, &s, &[Down]);
    assert_eq!(app.target, Some(Target::Service(format!("{:064}", 2))));
    press(&mut app, &s, &[Char('/')]);
    for c in "stopped".chars() {
        press(&mut app, &s, &[Char(c)]);
    }
    press(&mut app, &s, &[Enter]);
    let text = show(&app, &s, 160, 50);
    has(&text, &["Filter: /stopped", "svc-00", "svc-01"]);
    assert!(!text.contains("svc-02"), "{text}");
}

#[test]
fn compact_services_shows_filter_through_input_apply_and_clear() {
    let mut s = rich();
    s.containers = ok(vec![
        container(0, "exited", Health::Unknown),
        container(1, "created", Health::Unknown),
        container(2, "running", Health::Healthy),
    ]);
    let mut app = on(Screen::Services, (36, 24));
    press(&mut app, &s, &[Down]);
    assert_eq!(app.target, Some(Target::Service(format!("{:064}", 2))));

    for (query, visible, hidden) in [
        ("stopped", &["svc-00", "svc-01"][..], "svc-02"),
        ("VC-02", &["svc-02"][..], "svc-00"),
    ] {
        press(&mut app, &s, &[Char('/')]);
        for c in query.chars() {
            press(&mut app, &s, &[Char(c)]);
        }
        let editing = format!("Filter: /{query}_");
        has(&show(&app, &s, 36, 24), &[&editing]);
        press(&mut app, &s, &[Enter]);
        let applied = show(&app, &s, 36, 24);
        has(&applied, &[&format!("Filter: /{query}")]);
        has(&applied, visible);
        assert!(!applied.contains(&editing), "{applied}");
        assert!(!applied.contains(hidden), "{applied}");
        press(&mut app, &s, &[Char('/'), Esc]);
        has(
            &show(&app, &s, 36, 24),
            &["Filter: All", "svc-00", "svc-02"],
        );
    }
}

#[test]
fn compact_services_keeps_the_tail_and_cursor_of_a_long_filter() {
    let s = rich();
    let mut app = on(Screen::Services, (36, 24));
    let query = format!("{}検索末尾", "日本語".repeat(20));
    press(&mut app, &s, &[Char('/')]);
    for c in query.chars() {
        press(&mut app, &s, &[Char(c)]);
    }
    // The buffer helper prints a space for the second cell of a wide character.
    let editing = show(&app, &s, 36, 24);
    has(&editing, &["Filter: /…"]);
    has(&editing.replace(' ', ""), &["検索末尾_"]);
    press(&mut app, &s, &[Enter]);
    let applied = show(&app, &s, 36, 24);
    has(&applied, &["Filter: /…"]);
    let cells = applied.replace(' ', "");
    has(&cells, &["検索末尾"]);
    assert!(!cells.contains("検索末尾_"), "{applied}");
    assert_eq!(app.service_filter, query);
}

#[test]
fn phase25_projects_keep_selected_repository_context_on_resize() {
    let s = rich();
    let mut app = on(Screen::Projects, (80, 24));
    press(&mut app, &s, &[Down, Down]);
    let target = app.target.clone();
    let short = show(&app, &s, 80, 24);
    has(
        &short,
        &["2 repositories", "2 worktrees", "30 live", "18 unknown"],
    );
    app.terminal_width = 160;
    app.terminal_height = 50;
    app.clamp(&s);
    assert_eq!(app.target, target);
    let wide = show(&app, &s, 160, 50);
    assert!(
        wide.lines().any(|line| {
            line.contains("╭─ Repositories ") && line.contains("╭─ Worktrees ")
        }),
        "{wide}"
    );
    has(
        &wide,
        &["feature/a-very-long-branch", "╭─ Agents ", "claude", "2000"],
    );
    press(&mut app, &s, &[Down]);
    let unknown = show(&app, &s, 160, 50);
    has(&unknown, &["Unknown agents", "not attributed"]);
    assert!(!unknown.contains("feature/a-very-long-branch"));
    app.terminal_width = 80;
    app.terminal_height = 24;
    press(&mut app, &s, &[Enter]);
    has(
        &scrolled(&mut app, &s, (80, 24)),
        &["not attributed", "opencode #3026"],
    );
}

#[test]
fn phase25_agents_show_selected_detail_and_process_tree_without_opening_it() {
    let s = rich();
    for size in SIZES.into_iter().filter(|size| size.0 >= 120) {
        let mut app = on(Screen::Agents, size);
        press(&mut app, &s, &[Down]);
        let text = show(&app, &s, size.0, size.1);
        has(
            &text,
            &[
                "30 live, 18 zombies",
                "Head: Detached HEAD",
                "Process Tree",
                "child-1",
            ],
        );
        assert!(
            text.lines().any(|line| {
                line.contains("╭─ Agent Processes ") && line.contains("╭─ Agent Details: opencode ")
            }),
            "{text}"
        );
        assert!(app.detail.is_none());
    }
}

#[test]
fn phase25_agent_container_preview_requires_an_exact_observed_id() {
    let mut s = rich();
    let id = format!("{:064}", 12);
    let agent = &mut s.agents.value.as_mut().unwrap().agents[0];
    agent.environment = Environment::Docker;
    agent.container_id = Some(id.clone());
    let mut other = container(12, "running", Health::Healthy);
    other.id = format!("{id}0");
    other.name = "prefix-only".into();
    let mut exact = container(12, "running", Health::Healthy);
    exact.name = "long-agent-container-name".into();
    s.containers = ok(vec![other, exact]);
    let mut app = on(Screen::Agents, (160, 50));
    app.agent_view = AgentView::Container;
    press(&mut app, &s, &[Char('/')]);
    for c in "long-agent-container".chars() {
        press(&mut app, &s, &[Char(c)]);
    }
    press(&mut app, &s, &[Enter, Down]);
    let text = show(&app, &s, 160, 50);
    has(
        &text,
        &["long-agent-container-name", "Compose project: proj-0"],
    );
    assert!(!text.contains("prefix-only"), "{text}");
    s.containers.value.as_mut().unwrap().pop();
    let text = show(&app, &s, 160, 50);
    has(&text, &["No matching agents"]);
}

#[test]
fn phase25_overview_groups_resource_and_workload_status() {
    let s = rich();
    let text = show(&on(Screen::Overview, (160, 50)), &s, 160, 50);
    has(
        &text,
        &[
            "Disk I/O",
            "Network I/O",
            "Thermal / Power",
            "Filesystems / Inodes",
            "Projects / Services",
            "1 stopped",
            "18 zombies",
            "Host ",
            "Docker ",
            "Ollama",
            "activity Unknown",
            "Warnings 3 crit, 1 warn",
        ],
    );
    assert!(
        text.lines().any(|line| {
            line.contains("╭─ Disk I/O ") && line.contains("╭─ Filesystems / Inodes ")
        }),
        "{text}"
    );
}

#[test]
fn phase25_system_pairs_related_sections_at_standard_width() {
    let s = rich();
    let text = scrolled(&mut on(Screen::System, (120, 40)), &s, (120, 40));
    for pair in [
        ["╭─ Storage ", "╭─ Storage Devices "],
        ["╭─ Network Interfaces ", "╭─ CPU Frequency "],
        ["╭─ Sensors ", "╭─ Power Domains "],
    ] {
        assert!(
            text.lines()
                .any(|line| pair.iter().all(|title| line.contains(title))),
            "{pair:?}"
        );
    }
}

#[test]
fn phase25_interface_full_name_is_reachable_in_compact_detail() {
    let mut s = rich();
    s.network.value.as_mut().unwrap().interfaces[1].name =
        format!("{}detail-suffix", "長い名前".repeat(24));
    let mut app = on(Screen::Network, (80, 24));
    press(&mut app, &s, &[Down, Enter]);
    has(&scrolled(&mut app, &s, (80, 24)), &["detail-suffix"]);
}

#[test]
fn phase25_narrow_footer_keeps_quit_and_warning_on_separate_lines() {
    let s = rich();
    let text = show(&on(Screen::Services, (44, 12)), &s, 44, 12);
    let mut rows = text.lines().rev();
    assert!(rows.next().unwrap().starts_with("! CRIT"), "{text}");
    assert!(rows.next().unwrap().contains("q Quit"), "{text}");
}

#[test]
fn phase25_llms_wrap_a_long_model_name_when_the_detail_panel_has_room() {
    let mut s = rich();
    s.ollama.value.as_mut().unwrap()[0].name = format!(
        "{}middle-of-model{}",
        "model-prefix-".repeat(9),
        "model-suffix-".repeat(9)
    );
    let text = show(&on(Screen::Llms, (120, 40)), &s, 120, 40);
    has(&text, &["middle-of-model", "Activity: Unknown"]);
}

#[test]
fn visual_top_agents_uses_the_same_exact_docker_name_as_the_agent_screen() {
    let mut s = rich();
    let id = format!("{:064}", 12);
    let a = &mut s.agents.value.as_mut().unwrap().agents[0];
    a.environment = Environment::Docker;
    a.container_id = Some(id.clone());
    let mut prefix_only = container(12, "running", Health::Healthy);
    prefix_only.id = format!("{id}0");
    prefix_only.name = "prefix-only".into();
    let mut exact = container(12, "running", Health::Healthy);
    exact.name = "build-agent".into();
    s.containers = ok(vec![prefix_only, exact]);

    for screen in [Screen::Overview, Screen::Agents] {
        has(&show(&on(screen, (160, 50)), &s, 160, 50), &["build-agent"]);
    }
    s.containers.value.as_mut().unwrap().pop();
    let text = show(&on(Screen::Overview, (160, 50)), &s, 160, 50);
    assert!(
        text.contains("000000000000") && !text.contains("prefix-only"),
        "{text}"
    );
}

#[test]
fn visual_wide_services_leaves_two_cells_between_list_and_detail() {
    let s = rich();
    let buf = screen(&on(Screen::Services, (240, 70)), &s, 240, 70);
    let rows = lines(&buf);
    let y = rows
        .iter()
        .position(|row| row.contains("╭─ Containers ") && row.contains("╭─ Container:"))
        .unwrap() as u16;
    let end = (0..240).find(|&x| buf[(x, y)].symbol() == "╮").unwrap();
    let start = (end + 1..240)
        .find(|&x| buf[(x, y)].symbol() == "╭")
        .unwrap();
    assert_eq!(start - end - 1, 2);
    assert_eq!(buf[(start + 2, y + 1)].symbol(), " ");
    assert_eq!(buf[(start + 3, y + 1)].symbol(), "N");
}

#[test]
fn visual_standard_thermal_values_keep_the_full_unavailable_status() {
    let mut s = rich();
    s.thermal = Observed::unavailable("sysfs", reason::PERMISSION);
    s.power = Observed::unavailable("sysfs", reason::PERMISSION);
    let text = show(&on(Screen::Overview, (120, 40)), &s, 120, 40);
    let mut card = text
        .lines()
        .skip_while(|line| !line.contains("╭─ Thermal / Power "));
    assert!(card.next().is_some(), "{text}");
    for entry in ["Unavailable", "Unavailable"] {
        let row = card.next().unwrap();
        let contents = row.split('│').nth(5).unwrap();
        assert!(contents.trim_end().ends_with(entry), "{row}");
    }
}

#[test]
fn compact_panels_show_the_full_root_inode_status_in_standard_overview() {
    let mut s = rich();
    s.mounts.value.as_mut().unwrap()[0].inodes =
        Observed::unsupported("statvfs", reason::NOT_SUPPORTED);
    let text = show(&on(Screen::Overview, (120, 40)), &s, 120, 40);
    has(&text, &["Inodes (/): Unsupported"]);
}

#[test]
fn compact_panels_keep_the_agent_omission_notice_after_wrapped_children() {
    let mut s = rich();
    let tree = &mut s.agents.value.as_mut().unwrap().agents[0].tree;
    tree.nodes[0].comm = "c".into();
    tree.nodes[1].comm = format!("second-child-{}", "a".repeat(60));
    let size = (120, 25);
    let mut app = on(Screen::Agents, size);
    press(&mut app, &s, &[Down]);
    let preview = show(&app, &s, size.0, size.1);
    has(
        &preview,
        &["c #5001", "+19 descendants · Enter for details"],
    );
    assert!(!preview.contains("second-child-"), "{preview}");
    press(&mut app, &s, &[Enter]);
    has(&scrolled(&mut app, &s, size), &["second-child-"]);
}

#[test]
fn compact_panels_reserve_network_space_for_a_warning_and_omission_notice() {
    let s = rich();
    let size = (120, 20);
    let text = show(&on(Screen::Network, size), &s, size.0, size.1);
    let alerts = text.split_once("╭─ Active Alerts ").unwrap().1;
    has(
        &text,
        &["RX physical total", "TX physical total", "Interface: eno1"],
    );
    has(alerts, &["+3 more · v for Alerts"]);
    assert!(
        alerts.lines().take(3).any(|line| line.contains("│ ! CRIT")),
        "{text}"
    );
}
