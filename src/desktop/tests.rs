use super::{dashboard::Dashboard, paint};
use crate::{
    clock::Stamp,
    collect::{
        agents::{Agent, AgentKind, AgentList, Environment, LinkState, ProcessTree},
        ollama::{LoadedModel, Placement},
    },
    history::History,
    model::{Observed, reason},
    notices::{Notice, NoticeKind, NoticeState, NoticeTarget, Severity},
    store::Snapshot,
};

fn empty() -> Snapshot {
    Snapshot::empty(Stamp::default())
}

#[test]
fn pending_measured_zero_and_stale_are_distinct() {
    let mut snapshot = empty();
    let history = History::default();
    assert_eq!(
        Dashboard::new(&snapshot, &history, 0).value("CPU"),
        "Pending"
    );
    snapshot.cpu_percent = Observed::ok(0.0, "proc", Stamp::default());
    assert_eq!(Dashboard::new(&snapshot, &history, 0).value("CPU"), "0.0%");
    let aged = snapshot.aged(
        Stamp {
            boot_ms: 7_000,
            ..Stamp::default()
        },
        2_000,
        10_000,
    );
    assert_eq!(Dashboard::new(&aged, &history, 7_000).value("CPU"), "Stale");
}

#[test]
fn observed_empty_lists_use_zero_but_missing_lists_do_not() {
    let mut snapshot = empty();
    snapshot.agents = Observed::unavailable("proc", reason::PERMISSION);
    assert_eq!(
        Dashboard::new(&snapshot, &History::default(), 0).value("Live / Zombie"),
        "Unavailable"
    );
    snapshot.agents = Observed::ok(AgentList::default(), "proc", Stamp::default());
    snapshot.ollama = Observed::ok(vec![], "ollama", Stamp::default());
    let dashboard = Dashboard::new(&snapshot, &History::default(), 0);
    assert_eq!(dashboard.value("Live / Zombie"), "0 / 0");
    assert_eq!(dashboard.value("Loaded models"), "0");
}

#[test]
fn live_agent_groups_keep_partial_counts_and_separate_zombies() {
    let mut snapshot = empty();
    let agent = |pid, kind, environment| Agent {
        kind,
        pid,
        ppid: 1,
        start_ticks: 0,
        cpu_percent: Observed::pending("proc"),
        rss_bytes: Observed::pending("proc"),
        elapsed_secs: Observed::pending("proc"),
        project: Observed::pending("proc"),
        container_id: None,
        environment,
        working_directory: Observed::pending("proc"),
        repository: Observed::pending("proc"),
        activity: Observed::pending("proc"),
        exe_state: LinkState::Unknown,
        workdir_state: LinkState::Unknown,
        has_tty: false,
        lifetime_cpu_percent: None,
        state: 'S',
        tree: ProcessTree::default(),
    };
    snapshot.agents = Observed::ok(
        AgentList {
            agents: vec![
                agent(11, AgentKind::Opencode, Environment::Host),
                agent(12, AgentKind::Opencode, Environment::Docker),
                agent(13, AgentKind::Claude, Environment::Unknown),
            ],
            zombies: 2,
            unreadable: 1,
            view_limited: false,
        },
        "proc",
        Stamp::default(),
    );
    let dashboard = Dashboard::new(&snapshot, &History::default(), 0);
    assert_eq!(dashboard.value("Live / Zombie"), "3+ / 2+");
    assert_eq!(dashboard.value("Host / Docker"), "1+ / 1+");
    assert_eq!(dashboard.value("Unknown location"), "1+");
    assert!(
        dashboard
            .sections
            .iter()
            .flat_map(|s| &s.rows)
            .any(|r| r.label == "claude 1+   ·   opencode 2+")
    );
}

#[test]
fn loaded_models_keep_context_and_bound_names_and_rows() {
    let mut snapshot = empty();
    let model = LoadedModel {
        name: format!("unsafe\n{}", "長".repeat(500)),
        quantization: Observed::pending("ollama"),
        context_length: Observed::pending("ollama"),
        size_bytes: Observed::pending("ollama"),
        vram_bytes: Observed::pending("ollama"),
        placement: Observed::ok(Placement::Gpu, "ollama", Stamp::default()),
        expires_at: Observed::pending("ollama"),
        activity: Observed::unknown("ollama", reason::NOT_OBSERVABLE),
    };
    snapshot.ollama = Observed::ok(vec![model; 5], "ollama", Stamp::default());
    let dashboard = Dashboard::new(&snapshot, &History::default(), 0);
    assert_eq!(dashboard.value("Loaded models"), "5");
    let models = dashboard.sections.last().unwrap();
    assert_eq!(models.rows.len(), 4);
    assert!(models.rows[1].label.starts_with("unsafe?"));
    assert!(models.rows[1].label.ends_with('…'));
    assert_eq!(models.rows[1].value, "Ollama · GPU · Unknown");
    assert_eq!(models.rows[3].value, "+3 in TUI");
}

#[test]
fn top_alert_keeps_critical_severity_and_unknown_is_not_active() {
    let mut snapshot = empty();
    let critical = Notice {
        kind: NoticeKind::StorageCapacity,
        severity: Severity::Critical,
        state: NoticeState::Active,
        target: NoticeTarget::Filesystem {
            device: "0:1".into(),
            mount: "/".into(),
        },
        summary: "root capacity 95%".into(),
        observed: "95%".into(),
        threshold: "90%".into(),
        evidence: Vec::new(),
        first_observed_ms: 0,
        last_observed_ms: 0,
    };
    snapshot.notices = vec![
        critical.clone(),
        Notice {
            state: NoticeState::Unknown,
            ..critical
        },
    ];
    let dashboard = Dashboard::new(&snapshot, &History::default(), 0);
    assert_eq!(dashboard.alert_counts, "1 CRIT · 0 WARN · partial");
    assert_eq!(dashboard.alert.as_ref().unwrap().0, Severity::Critical);
    assert!(dashboard.alert.as_ref().unwrap().1.contains("95%"));
}

#[test]
fn image_has_transparent_edges_and_legible_content_area_at_double_scale() {
    let dashboard = Dashboard::new(&empty(), &History::default(), 0);
    let mut image = paint::render(&dashboard, 240, 500, 2).unwrap();
    assert_eq!((image.width(), image.height()), (480, 1000));
    let stride = image.stride() as usize;
    let data = image.data().unwrap();
    let pixel = |x: usize, y: usize| {
        u32::from_ne_bytes(data[y * stride + x * 4..][..4].try_into().unwrap())
    };
    assert_eq!(pixel(0, 0) >> 24, 0);
    let alpha = pixel(460, 700) >> 24;
    assert!((150..255).contains(&alpha));
}
