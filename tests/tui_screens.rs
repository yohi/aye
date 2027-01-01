mod support;
use aye::{
    collect::{
        agents::{AgentKind, AgentList, Environment},
        gpu::Npu,
        repository::{DirectoryId, Head, Repository, Worktree, WorktreeId},
        resources::{CpuTopology, CpuUsage, LogicalCpu},
    },
    model::*,
    tui::app::*,
};
use ratatui::crossterm::event::{KeyCode::*, KeyEvent, KeyEventKind, KeyModifiers};
use support::*;

fn on(screen: Screen) -> App {
    App {
        screen,
        ..Default::default()
    }
}

#[test]
fn system_reports_topology_and_resources_scroll_to_high_cpu_ids() {
    let mut s = snapshot();
    s.architecture = Observed::ok("aarch64".into(), "uname", at(0));
    s.topology = Observed::ok(
        CpuTopology {
            physical_cores: 20,
            packages: Some(2),
            threads_per_core: 1..=2,
            hybrid_cores: Some((8, 12)),
        },
        "sysfs",
        at(0),
    );
    let measured = CpuUsage {
        busy: 64.0,
        user: 50.0,
        system: 14.0,
        idle: 35.0,
        iowait: 1.0,
    };
    s.logical_cpus = Observed::ok(
        (0..72)
            .map(|id| LogicalCpu {
                id,
                usage: if id == 1 {
                    Observed::pending("proc/stat")
                } else {
                    Observed::ok(measured, "proc/stat", at(0))
                },
            })
            .collect(),
        "proc/stat",
        at(0),
    );
    has(
        &show(&on(Screen::System), &s, 120, 40),
        &[
            "aarch64",
            "Physical cores: 20",
            "Logical CPUs: 72",
            "CPU packages: 2",
            "1–2",
            "P / E cores: 8 / 12",
            "Buffers:",
        ],
    );
    let mut app = on(Screen::Resources);
    app.terminal_width = 80;
    app.terminal_height = 24;
    scroll_to(
        &mut app,
        &s,
        &["Per-core CPU Usage", "CPU 00", "64%", "Pending"],
    );
    scroll_to(&mut app, &s, &["CPU 71"]);
    scroll_to(&mut app, &s, &["Swap", "Cache:"]);
}

#[test]
fn accelerator_panels_show_npu_usage_memory_and_power_state() {
    let mut s = snapshot();
    s.npus = Observed::ok(
        vec![Npu {
            name: "Intel NPU (AD1D)".into(),
            driver: Some("intel_vpu".into()),
            pci_address: Some("0000:00:0b.0".into()),
            usage_percent: Observed::ok(12.5, "sysfs/ivpu", at(0)),
            memory_bytes: Observed::ok(4096, "sysfs/ivpu", at(0)),
            runtime_power_state: Observed::ok("suspended".into(), "sysfs", at(0)),
        }],
        "sysfs",
        at(0),
    );
    let gpu = &mut s.gpus.value.as_mut().unwrap()[0];
    gpu.dedicated_memory_used = Observed::ok(4096, "sysfs", at(0));
    gpu.dedicated_memory_total = Observed::ok(8192, "sysfs", at(0));
    gpu.shared_memory_used = Observed::ok(1024, "sysfs", at(0));
    gpu.shared_memory_total = Observed::ok(4096, "sysfs", at(0));
    let overview = show(&on(Screen::Overview), &s, 160, 50);
    let system = show(&on(Screen::System), &s, 160, 50);
    let resources = show(&on(Screen::Resources), &s, 160, 100);
    let overview_npu = overview
        .lines()
        .find(|line| line.contains("NPU"))
        .expect("Overview should have an NPU row");
    assert!(overview_npu.contains("12%"), "{overview_npu}");
    let system_lines: Vec<_> = system.lines().collect();
    let system_npu_index = system_lines
        .iter()
        .position(|line| line.contains("NPU status:"))
        .expect("System should have an NPU status row");
    let system_npu = system_lines[system_npu_index..=system_npu_index + 1].join("\n");
    assert!(
        system_npu.contains("12%") && system_npu.contains("suspended"),
        "{system_npu}"
    );
    let resources_lines: Vec<_> = resources.lines().collect();
    let resources_npu_index = resources_lines
        .iter()
        .position(|line| line.contains("NPU status:"))
        .expect("Resources should have an NPU status row");
    let resources_npu = resources_lines[resources_npu_index..=resources_npu_index + 1].join("\n");
    assert!(
        resources_npu.contains("12%")
            && resources_npu.contains("4K")
            && resources_npu.contains("suspended"),
        "{resources_npu}"
    );
    let resources_memory_index = resources_lines
        .iter()
        .position(|line| line.contains("Memory:"))
        .expect("Resources should have a GPU memory row");
    let resources_memory =
        resources_lines[resources_memory_index..=resources_memory_index + 2].join("\n");
    assert!(
        resources_memory.contains("VRAM 4K / 8K") && resources_memory.contains("Shared 1K / 4K"),
        "{resources_memory}"
    );
}

#[test]
fn gpu_memory_panel_distinguishes_current_stale_and_unavailable_totals() {
    let mut current = snapshot();
    let gpu = &mut current.gpus.value.as_mut().unwrap()[0];
    gpu.dedicated_memory_used = Observed::ok(4096, "sysfs", at(0));
    gpu.dedicated_memory_total = Observed::ok(8192, "sysfs", at(0));
    gpu.shared_memory_used = Observed::ok(1024, "sysfs", at(0));
    gpu.shared_memory_total = Observed::ok(4096, "sysfs", at(0));
    let text = show(&on(Screen::System), &current, 160, 50);
    assert!(text.contains("VRAM 4K / 8K · Shared 1K / 4K"), "{text}");
    assert!(!text.contains("Stale"), "{text}");

    let stale = |value| {
        let mut observed = Observed::ok(value, "sysfs", at(0));
        observed.status = Status::Stale;
        observed.reason = Some(reason::EXPIRED);
        observed
    };
    let mut both_stale = current.clone();
    let gpu = &mut both_stale.gpus.value.as_mut().unwrap()[0];
    gpu.dedicated_memory_used = stale(4096);
    gpu.dedicated_memory_total = stale(8192);
    let text = show(&on(Screen::System), &both_stale, 160, 50);
    assert!(text.contains("VRAM 4K Stale / 8K Stale"), "{text}");

    let mut one_stale = current.clone();
    let gpu = &mut one_stale.gpus.value.as_mut().unwrap()[0];
    gpu.dedicated_memory_used = stale(4096);
    gpu.shared_memory_total = stale(4096);
    let text = show(&on(Screen::System), &one_stale, 160, 50);
    assert!(
        text.contains("VRAM 4K Stale / 8K · Shared 1K / 4K Stale"),
        "{text}"
    );

    let unavailable = show(&on(Screen::System), &snapshot(), 160, 50);
    assert!(
        unavailable.contains("VRAM Unsupported · Shared Unsupported"),
        "{unavailable}"
    );
}

#[test]
fn repository_and_worktree_modes_keep_verified_groups_separate_and_open_details() {
    let mut s = snapshot();
    let list = &mut s.agents.value.as_mut().unwrap().agents;
    list.truncate(3);
    for (index, agent) in list.iter_mut().enumerate() {
        let repo = if index < 2 { 10 } else { 20 };
        let id = |inode| DirectoryId {
            mount: 1,
            major: 8,
            minor: 2,
            inode,
        };
        let root = format!("/code/{index}/a-very-long-worktree-name-with-a-tail");
        agent.cpu_percent = Observed::ok(40.0, "proc", at(0));
        agent.environment = Environment::Host;
        agent.container_id = None;
        agent.repository = Observed::ok(
            Repository {
                id: id(repo),
                root: format!("/code/{repo}/same-repo-name").into(),
                git_dir: format!("{root}/.git").into(),
                common_dir: format!("/code/{repo}/same-repo-name/.git").into(),
                head: if index == 1 {
                    Head::Detached
                } else {
                    Head::Branch("feature/long-branch-name-that-can-be-read-in-details".into())
                },
                worktree: Some(Worktree {
                    id: WorktreeId {
                        root: id(100 + index as u64),
                        git_dir: id(200 + index as u64),
                    },
                    root: root.into(),
                }),
            }
            .into(),
            "git metadata",
            at(0),
        );
    }
    let mut app = on(Screen::Agents);
    press(&mut app, &s, &[Char('v'), Char('v')]);
    let repos = show(&app, &s, 120, 40);
    assert_eq!(
        repos
            .lines()
            .filter(|line| line.contains("same-repo-name"))
            .count(),
        2,
        "{repos}"
    );
    has(&repos, &["80%", "40%", "WORKTREES"]);
    press(&mut app, &s, &[Down, Enter]);
    has(
        &show(&app, &s, 120, 40),
        &[
            "Repository Details",
            "/code/10/same-repo-name",
            "Detached HEAD",
        ],
    );
    press(&mut app, &s, &[Esc, Char('v')]);
    let trees = show(&app, &s, 120, 40);
    has(&trees, &["Worktrees", "Detached HEAD", "BRANCH"]);
    press(
        &mut app,
        &s,
        &[
            Char('/'),
            Char('d'),
            Char('e'),
            Char('t'),
            Char('a'),
            Char('c'),
            Enter,
        ],
    );
    let filtered = show(&app, &s, 120, 40);
    let matching_rows = filtered
        .lines()
        .filter_map(|line| line.split('│').nth(1))
        .filter(|cells| cells.contains("40%"))
        .count();
    assert_eq!(matching_rows, 1, "{filtered}");
}

#[test]
fn repository_rows_keep_distinct_ids_visible_at_narrow_widths() {
    let mut s = snapshot();
    let agents = &mut s.agents.value.as_mut().unwrap().agents;
    agents.truncate(2);
    for (index, agent) in agents.iter_mut().enumerate() {
        let id = DirectoryId {
            mount: 0x1234_abcd,
            major: 8,
            minor: 2,
            inode: 0x1234_5678_9abc_def0 + index as u64,
        };
        agent.cpu_percent = Observed::ok(40.0, "proc", at(0));
        agent.rss_bytes = Observed::ok(64 << 20, "proc", at(0));
        agent.environment = Environment::Host;
        agent.repository = Observed::ok(
            Repository {
                id,
                root: format!("/code/{index}/same-repo-name").into(),
                git_dir: format!("/code/{index}/same-repo-name/.git").into(),
                common_dir: format!("/code/{index}/same-repo-name/.git").into(),
                head: Head::Branch("main".into()),
                worktree: Some(Worktree {
                    id: WorktreeId {
                        root: DirectoryId {
                            inode: 0x9876_5432_1000_0000 + index as u64,
                            ..id
                        },
                        git_dir: DirectoryId {
                            inode: 0x8765_4321_0000_0000 + index as u64,
                            ..id
                        },
                    },
                    root: format!("/code/{index}/same-worktree-name").into(),
                }),
            }
            .into(),
            "git metadata",
            at(0),
        );
    }

    let mut app = on(Screen::Agents);
    press(&mut app, &s, &[Char('v'), Char('v')]);
    let repositories = show(&app, &s, 80, 24);
    let labels: Vec<_> = repositories
        .lines()
        .filter(|line| line.contains("40%"))
        .filter_map(|line| line.split("│ ").nth(1)?.split_whitespace().next())
        .collect();
    assert_eq!(labels.len(), 2, "{repositories}");
    assert_ne!(labels[0], labels[1], "{repositories}");

    press(&mut app, &s, &[Char('s')]);
    let sorted = show(&app, &s, 80, 24);
    has(&sorted, &["#1", "#2"]);
    app.filter = "claude".into();
    let filtered = show(&app, &s, 80, 24);
    has(&filtered, &["#2"]);
    assert!(!filtered.contains("#1"), "{filtered}");
}

#[test]
fn worktree_branch_column_does_not_show_agent_kinds_for_unverified_or_bare_rows() {
    let mut s = snapshot();
    let agents = &mut s.agents.value.as_mut().unwrap().agents;
    agents.truncate(3);
    for (index, agent) in agents.iter_mut().enumerate() {
        agent.cpu_percent = Observed::ok(40.0, "proc", at(0));
        agent.environment = Environment::Host;
        agent.kind = match index {
            0 => AgentKind::Opencode,
            1 => AgentKind::Claude,
            _ => AgentKind::Codex,
        };
    }
    let id = DirectoryId {
        mount: 1,
        major: 8,
        minor: 2,
        inode: 100,
    };
    agents[0].repository = Observed::ok(
        Repository {
            id,
            root: "/code/known/same-repo-name".into(),
            git_dir: "/code/known/same-repo-name/.git".into(),
            common_dir: "/code/known/same-repo-name/.git".into(),
            head: Head::Branch("feature/known-branch".into()),
            worktree: Some(Worktree {
                id: WorktreeId {
                    root: DirectoryId { inode: 101, ..id },
                    git_dir: DirectoryId { inode: 102, ..id },
                },
                root: "/code/known/shared-worktree-name".into(),
            }),
        }
        .into(),
        "git metadata",
        at(0),
    );
    agents[1].repository = Observed::unavailable("git metadata", reason::PERMISSION);
    agents[2].repository = Observed::ok(
        Repository {
            id: DirectoryId { inode: 200, ..id },
            root: "/code/bare/same-repo-name".into(),
            git_dir: "/code/bare/.git".into(),
            common_dir: "/code/bare/.git".into(),
            head: Head::Branch("must-not-display".into()),
            worktree: None,
        }
        .into(),
        "git metadata",
        at(0),
    );
    let detail = (agents[1].pid, agents[1].start_ticks);

    let mut app = on(Screen::Agents);
    press(&mut app, &s, &[Char('v'), Char('v')]);
    let projects = show(&app, &s, 120, 40);
    has(&projects, &["AGENT TYPES", "opencode", "claude", "codex"]);

    press(&mut app, &s, &[Char('v')]);
    let worktrees = show(&app, &s, 120, 40);
    has(
        &worktrees,
        &["BRANCH", "feature/known-branch", "Unknown #", "Bare #"],
    );
    for line in worktrees
        .lines()
        .filter_map(|line| line.split('│').nth(1))
        .filter(|line| line.contains("Unknown #") || line.contains("Bare #"))
    {
        assert!(
            !line.contains("opencode") && !line.contains("claude") && !line.contains("codex"),
            "{line}"
        );
    }
    app.detail = Some(detail);
    has(&show(&app, &s, 120, 40), &["Agent Details: claude"]);
}

#[test]
fn group_details_show_head_disagreement_for_worktrees_and_repositories() {
    let mut s = snapshot();
    let agents = &mut s.agents.value.as_mut().unwrap().agents;
    agents.truncate(2);
    let id = DirectoryId {
        mount: 1,
        major: 8,
        minor: 2,
        inode: 100,
    };
    for (index, agent) in agents.iter_mut().enumerate() {
        agent.environment = Environment::Host;
        agent.repository = Observed::ok(
            Repository {
                id,
                root: "/code/repo".into(),
                git_dir: "/code/repo/.git".into(),
                common_dir: "/code/repo/.git".into(),
                head: Head::Branch(if index == 0 { "main" } else { "feature" }.into()),
                worktree: Some(Worktree {
                    id: WorktreeId {
                        root: DirectoryId { inode: 101, ..id },
                        git_dir: DirectoryId { inode: 102, ..id },
                    },
                    root: "/code/repo".into(),
                }),
            }
            .into(),
            "git metadata",
            at(0),
        );
    }

    let mut worktree_app = on(Screen::Agents);
    press(&mut worktree_app, &s, &[Char('v'), Char('v'), Char('v')]);
    has(&show(&worktree_app, &s, 120, 40), &["Changed during scan"]);
    press(&mut worktree_app, &s, &[Down, Enter]);
    has(
        &show(&worktree_app, &s, 120, 40),
        &["Worktree Details", "Changed during scan"],
    );

    let mut repository_app = on(Screen::Agents);
    press(
        &mut repository_app,
        &s,
        &[Char('v'), Char('v'), Down, Enter],
    );
    has(
        &show(&repository_app, &s, 120, 40),
        &["Repository Details", "Changed during scan"],
    );
}

/// Scrolls an 80x24 screen down until everything wanted is on it.
fn scroll_to(app: &mut App, s: &aye::store::Snapshot, wants: &[&str]) {
    for _ in 0..200 {
        let t = show(app, s, 80, 24);
        if wants.iter().all(|w| t.contains(w)) {
            return;
        }
        press(app, s, &[Down]);
    }
    panic!("never visible: {wants:?}\n{}", show(app, s, 80, 24));
}

fn has(t: &str, wants: &[&str]) {
    for w in wants {
        assert!(t.contains(w), "{w}\n{t}");
    }
}

#[test]
fn system_panel_grid_reflows_on_compact_terminals() {
    let s = snapshot();
    let standard = show(&on(Screen::System), &s, 120, 40);
    let compact = show(&on(Screen::System), &s, 80, 24);
    let same_row = |text: &str| {
        text.lines()
            .any(|line| line.contains("╭─ System ") && line.contains("╭─ CPU "))
    };
    assert!(same_row(&standard), "{standard}");
    assert!(!same_row(&compact), "{compact}");
}

#[test]
fn wide_resources_share_a_history_row_with_a_bounded_storage_bar() {
    let text = show(&on(Screen::Resources), &snapshot(), 160, 100);
    assert!(
        text.lines()
            .any(|line| line.contains("CPU Usage") && line.contains("Memory Usage")),
        "{text}"
    );
    let root = text.lines().find(|line| line.contains("ext4")).unwrap();
    assert!(root.find("ext4").unwrap() < root.find("41%").unwrap());
    let bar_len = if std::env::var_os("TERM").is_some_and(|term| term == "dumb") {
        root.chars().filter(|c| matches!(c, '#' | '.')).count()
    } else {
        root.chars().filter(|c| matches!(c, '█' | '░')).count()
    };
    assert!((8..=24).contains(&bar_len), "{root}");
}

#[test]
fn resources_storage_keeps_same_filesystem_mounts_distinct() {
    let mut s = snapshot();
    let filesystems = s.filesystems.value.as_mut().unwrap();
    let mut second = filesystems[0].clone();
    let usage = second.usage.value.as_mut().unwrap();
    usage.used = 83 << 30;
    usage.percent = 83.0;
    second.usage.status = Status::Stale;
    second.mount = "/srv/volumes/app-b".into();
    filesystems[0].mount = "/srv/volumes/app-a".into();
    filesystems[1].mount = "/srv/volumes/gone".into();
    filesystems[1].fs_type = "ext4".into();
    let mut nested = filesystems[0].clone();
    nested.mount = "/srv/volumes/deeply/nested/archive".into();
    filesystems.push(second);
    filesystems.push(nested);

    for width in [48, 60, 160] {
        let text = show(&on(Screen::Resources), &s, width, 120);
        for (mount, value) in [
            ("/srv/volumes/app-a", "41%"),
            ("/srv/volumes/app-b", "83%~"),
            ("/srv/volumes/gone", "unsup"),
            ("nested/archive", "41%"),
        ] {
            assert!(
                text.lines().any(|line| line.contains(mount)
                    && line.contains("ext4")
                    && line.contains(value)),
                "{width} columns: {mount} and {value} must appear on the same row\n{text}"
            );
        }
        let header = text.lines().find(|line| line.contains("USE%")).unwrap();
        has(header, &["MOUNT", "USE%"]);
        assert_eq!(header.contains("USAGE BAR"), width == 160, "{header}");
        assert_eq!(header.contains("FREE"), width >= 60, "{header}");
    }
}

#[test]
fn resources_storage_distinguishes_mounts_with_the_same_shortened_suffix() {
    let mut s = snapshot();
    let filesystems = s.filesystems.value.as_mut().unwrap();
    filesystems.truncate(1);
    filesystems[0].mount = "/mnt/a/snapshots/current".into();
    let mut second = filesystems[0].clone();
    second.mount = "/mnt/b/snapshots/current".into();
    let usage = second.usage.value.as_mut().unwrap();
    usage.used = 83 << 30;
    usage.percent = 83.0;
    filesystems.push(second);

    let mut missing = Vec::new();
    for width in [48, 60, 160] {
        let text = show(&on(Screen::Resources), &s, width, 120);
        let mounts = if width == 160 {
            ["/mnt/a/snapshots/current", "/mnt/b/snapshots/current"]
        } else {
            ["/mnt/a/", "/mnt/b/"]
        };
        for (mount, usage) in mounts.into_iter().zip(["41%", "83%"]) {
            let row = text
                .lines()
                .find(|line| line.contains("ext4") && line.contains(usage))
                .unwrap();
            if !row.contains(mount) {
                missing.push(format!("{width} columns: expected {mount} on {row}"));
            }
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

#[test]
fn resources_storage_marks_rows_if_both_shortened_ends_collide() {
    let mut s = snapshot();
    let filesystems = s.filesystems.value.as_mut().unwrap();
    filesystems.truncate(1);
    filesystems[0].mount = "/mnt/shared-parent/a/snapshots/current".into();
    let mut second = filesystems[0].clone();
    second.mount = "/mnt/shared-parent/b/snapshots/current".into();
    second.usage = Observed::unavailable("statvfs", reason::PERMISSION);
    filesystems.push(second);

    let text = show(&on(Screen::Resources), &s, 48, 120);
    for (marker, usage) in [("#1 ", "41%"), ("#2 ", "n/a")] {
        assert!(
            text.lines().any(|line| line.contains(marker)
                && line.contains("current")
                && line.contains("ext4")
                && line.contains(usage)),
            "{marker} and {usage} must appear on the same row\n{text}"
        );
    }
}

#[test]
fn agent_controls_and_process_columns_are_distinct_rows() {
    let text = show(&on(Screen::Agents), &snapshot(), 120, 40);
    let controls = text.lines().find(|line| line.contains("View:")).unwrap();
    has(
        controls,
        &[
            "Process",
            "Project",
            "Agent",
            "Container",
            "Sort:",
            "Filter:",
        ],
    );
    let header = text.lines().find(|line| line.contains("ELAPSED")).unwrap();
    assert!(header.find("PID") < header.find("AGENT"));
    has(header, &["PROJECT", "CPU", "RSS", "HOST"]);
}

#[test]
fn llm_details_track_the_selected_model_beside_runtime_information() {
    let (mut app, mut s) = (on(Screen::Llms), snapshot());
    let models = s.ollama.value.as_mut().unwrap();
    let mut other = models[0].clone();
    other.name = "other-model".into();
    other.context_length = Observed::ok(8192, "ollama", at(0));
    models.push(other);
    press(&mut app, &s, &[Down, Down]);
    let text = show(&app, &s, 120, 40);
    assert!(
        text.lines()
            .any(|line| line.contains("Local LLMs") && line.contains("Runtime / Placement")),
        "{text}"
    );
    has(&text, &["Model Details: other-model", "8192", "Cloud LLMs"]);
}

#[test]
fn model_list_names_keep_their_suffix_when_the_column_is_truncated() {
    let mut s = snapshot();
    let name = "registry/team/very-long-model-name-with-tag-v7";
    s.ollama.value.as_mut().unwrap()[0].name = name.into();
    let text = show(&on(Screen::Llms), &s, 160, 50);
    let row = text
        .lines()
        .find(|line| line.contains("registry/team"))
        .expect("model table row");
    assert!(row.contains("tag-v7"), "{row}");
}

#[test]
fn every_screen_draws_at_every_size() {
    let s = snapshot();
    for sc in [
        Screen::System,
        Screen::Resources,
        Screen::Agents,
        Screen::Llms,
    ] {
        for w in (1..=120).step_by(3) {
            for h in 1..=40 {
                screen(&on(sc), &s, w, h);
            }
        }
    }
    for sc in [
        Screen::Overview,
        Screen::System,
        Screen::Resources,
        Screen::Agents,
        Screen::Llms,
    ] {
        for (width, height) in [(80, 24), (120, 40), (160, 50), (24, 6)] {
            screen(&on(sc), &s, width, height);
        }
    }
}

#[test]
fn shared_chrome_shows_tabs_time_refresh_and_help() {
    let text = show(&on(Screen::System), &snapshot(), 100, 20);
    has(
        &text,
        &[
            "1 Overview",
            "2 System",
            "3 Resources",
            "4 Agents",
            "5 LLMs",
            "12:40:05",
            "LIVE",
            "j/k",
            "Scroll",
            "q Quit",
        ],
    );
}

#[test]
fn vim_keys_match_arrows_and_move_between_screens() {
    let s = snapshot();
    let (mut arrows, mut vim) = (on(Screen::Agents), on(Screen::Agents));
    press(&mut arrows, &s, &[Down]);
    press(&mut vim, &s, &[Char('j')]);
    assert_eq!(vim.selected, arrows.selected);

    press(&mut vim, &s, &[Char('l')]);
    assert_eq!(vim.screen, Screen::Llms);
    press(&mut vim, &s, &[Char('h')]);
    assert_eq!(vim.screen, Screen::Agents);
    press(&mut vim, &s, &[Right, Left]);
    assert_eq!(vim.screen, Screen::Agents);
}

#[test]
fn agents_cycle_views_sorts_and_filter_without_merging_projects() {
    let (mut app, s) = (on(Screen::Agents), snapshot());
    press(&mut app, &s, &[Char('v')]);
    assert_eq!(app.agent_view, AgentView::Process);
    let text = show(&app, &s, 120, 30);
    has(&text, &["2101", "2102", "Docker"]);
    assert!(!text.contains("lab-g"), "{text}");

    press(&mut app, &s, &[Char('v'), Char('v'), Char('v'), Char('v')]);
    assert_eq!(app.agent_view, AgentView::Agent);

    press(&mut app, &s, &[Char('s')]);
    assert_eq!(app.agent_sort, AgentSort::Memory);
    press(&mut app, &s, &[Char('s')]);
    let text = show(&app, &s, 120, 30);
    let claude = text.find("claude").unwrap();
    let opencode = text.find("opencode").unwrap();
    assert!(claude < opencode, "{text}");

    press(&mut app, &s, &[Char('/')]);
    for ch in "my-app".chars() {
        press(&mut app, &s, &[Char(ch)]);
    }
    press(&mut app, &s, &[Enter]);
    let text = show(&app, &s, 120, 30);
    assert!(text.contains("my-app"), "{text}");
    assert!(!text.contains("lab-g"), "{text}");
}

#[test]
fn agent_filter_ctrl_c_quits_on_press_and_ignores_release() {
    let (mut app, s) = (on(Screen::Agents), snapshot());
    press(&mut app, &s, &[Char('/')]);
    let released = KeyEvent::new_with_kind(Char('c'), KeyModifiers::CONTROL, KeyEventKind::Release);
    assert_eq!(app.on_key(released, &s), Action::None);
    assert!(app.filtering && app.filter.is_empty());

    let pressed = KeyEvent::new(Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.on_key(pressed, &s), Action::Quit);
}

#[test]
fn agent_filter_q_is_text_and_enter_and_escape_keep_their_actions() {
    let (mut app, s) = (on(Screen::Agents), snapshot());
    assert_eq!(press(&mut app, &s, &[Char('/'), Char('q')]), Action::None);
    assert!(app.filtering);
    assert_eq!(app.filter, "q");
    press(&mut app, &s, &[Enter]);
    assert!(!app.filtering);
    assert_eq!(app.filter, "q");

    press(&mut app, &s, &[Char('/'), Esc]);
    assert!(!app.filtering && app.filter.is_empty());
    assert_eq!(app.screen, Screen::Agents);
    assert_eq!(press(&mut app, &s, &[Char('q')]), Action::Quit);
}

#[test]
fn selected_agent_is_followed_after_sort_changes() {
    let (mut app, s) = (on(Screen::Agents), snapshot());
    press(&mut app, &s, &[Down]);
    assert_eq!(app.target, Some(Target::Agent((1234567, 1))));
    press(&mut app, &s, &[Char('s'), Char('s')]);
    assert_eq!(app.target, Some(Target::Agent((1234567, 1))));
    assert!(app.selected.unwrap() > 0);
}

#[test]
fn system_and_resources_show_measured_and_unsupported_values() {
    let s = snapshot();
    has(
        &show(&on(Screen::System), &s, 80, 24),
        &[
            "Test OS",
            "7.0",
            "box",
            "1d",
            "Test CPU",
            "24",
            "60G",
            "Intel (i915)",
        ],
    );
    let mut app = on(Screen::Resources);
    app.terminal_width = 80;
    app.terminal_height = 24;
    has(&show(&app, &s, 80, 24), &["12%", "58% used"]);
    scroll_to(&mut app, &s, &["Per-core CPU Usage", "Pending"]);
    scroll_to(&mut app, &s, &["1.92"]);
    scroll_to(&mut app, &s, &["41%", "/nas", "nfs4", "Unsupported"]);
}

#[test]
fn system_and_resources_show_sections_tables_and_graph_ranges() {
    let s = snapshot();
    let system = show(&on(Screen::System), &s, 120, 40);
    has(
        &system,
        &[
            "System",
            "CPU",
            "Memory",
            "Storage",
            "GPU",
            "Physical cores",
            "Architecture",
            "FILESYSTEM",
            "MOUNT",
            "TOTAL",
            "USED",
        ],
    );
    let resources = show(&on(Screen::Resources), &s, 120, 100);
    has(
        &resources,
        &[
            "CPU 12%",
            "window → now · 10s avg",
            "Memory Usage",
            "Available: 25G",
            "Cache: 272M",
            "Swap",
            "Load Average",
            "/nas",
            "GPU",
        ],
    );
}

#[test]
fn medium_resources_gives_load_average_a_full_row_without_changing_other_widths() {
    let s = snapshot();
    let medium = show(&on(Screen::Resources), &s, 79, 120);
    assert!(
        medium.contains("1.92  2.10  1.88"),
        "medium layout clipped load average values:\n{medium}"
    );
    assert!(
        medium.contains("Swap") && medium.contains("1.0/8.0G"),
        "{medium}"
    );
    for width in [60, 79] {
        let short = show(&on(Screen::Resources), &s, width, 120);
        assert!(
            short.contains("1.92  2.10  1.88"),
            "width {width}:\n{short}"
        );
    }

    let narrow = show(&on(Screen::Resources), &s, 59, 120);
    assert!(narrow.contains("Load Average"));
    let wide = show(&on(Screen::Resources), &s, 80, 120);
    assert!(wide.contains("Swap / Load Average"));
}

#[test]
fn system_and_resources_render_boxed_section_headings() {
    for screen in [Screen::System, Screen::Resources] {
        let text = show(&on(screen), &snapshot(), 120, 40);
        assert!(text.contains("╭─ "), "{screen:?}\n{text}");
    }
}

#[test]
fn system_storage_header_and_rows_share_order_at_wide_and_narrow_widths() {
    let s = snapshot();
    let wide = show(&on(Screen::System), &s, 120, 40);
    let wide_header = wide
        .lines()
        .find(|line| line.contains("FILESYSTEM"))
        .expect("wide storage header");
    assert_eq!(
        wide_header
            .split('│')
            .nth(1)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["MOUNT", "FILESYSTEM", "TOTAL", "USED", "FREE", "USE%"]
    );
    let root = wide
        .lines()
        .find(|line| line.contains("ext4"))
        .expect("root filesystem row");
    assert!(
        root.split('│')
            .nth(1)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            == ["/", "ext4", "100G", "41G", "59G", "41%"],
        "storage cells are out of order: {root}"
    );
    let remote = wide
        .lines()
        .find(|line| line.contains("nfs4"))
        .expect("remote filesystem row");
    assert_eq!(
        remote
            .split('│')
            .nth(1)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["/nas", "nfs4", "unsup", "unsup", "unsup", "unsup"]
    );

    let mut narrow_app = on(Screen::System);
    narrow_app.terminal_width = 40;
    narrow_app.terminal_height = 36;
    press(&mut narrow_app, &s, &[Down; 8]);
    let narrow = show(&narrow_app, &s, 40, 36);
    let narrow_header = narrow
        .lines()
        .find(|line| line.contains("TOTAL"))
        .expect("narrow storage header");
    let narrow_row = narrow
        .lines()
        .find(|line| line.contains("100G"))
        .expect("narrow root filesystem row");
    assert!(
        narrow_header
            .trim_matches('│')
            .split_whitespace()
            .collect::<Vec<_>>()
            == ["MOUNT", "FS", "TOTAL", "USED", "USE%"]
            && narrow_row
                .trim_matches('│')
                .split_whitespace()
                .collect::<Vec<_>>()
                == ["/", "ext4", "100G", "41G", "41%"],
        "omitted columns must be omitted from both header and row:\n{narrow}"
    );
    assert!(
        narrow_header.contains("MOUNT") && narrow_row.contains('/'),
        "mount column must remain labeled when shown:\n{narrow}"
    );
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
    has(
        &show(&app, &s, 80, 24),
        &["2000", "my-app", "Activity: Unknown"],
    );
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
    has(
        &show(&on(Screen::Agents), &s, 100, 24),
        &["30 live, 18 zombies", "RSS may include shared memory"],
    );
    s.agents = Observed::ok(AgentList::default(), "proc", at(0));
    has(
        &show(&on(Screen::Agents), &s, 100, 24),
        &["No supported agents detected"],
    );
    s.agents.value.as_mut().unwrap().view_limited = true;
    has(
        &show(&on(Screen::Agents), &s, 100, 24),
        &["No supported agents visible (partial scan)"],
    );
}

#[test]
fn llm_states_look_different() {
    let mut s = snapshot();
    s.ollama.value.as_mut().unwrap()[0].vram_bytes =
        Observed::unavailable("ollama", reason::NOT_REPORTED);
    let t = show(&on(Screen::Llms), &s, 100, 24);
    has(
        &t,
        &[
            "Local LLMs (Ollama)",
            "Cloud LLMs",
            "Unsupported",
            "bge-m3",
            "loaded",
            "F16",
            "4096",
            "VRAM: Unavailable",
            "Activity: Unknown",
        ],
    );
    assert!(!t.to_lowercase().contains("inferencing"));
    s.ollama = Observed::ok(vec![], "ollama", at(0));
    has(&show(&on(Screen::Llms), &s, 100, 24), &["No models loaded"]);
    s.ollama = Observed::unavailable("ollama", reason::REFUSED);
    has(
        &show(&on(Screen::Llms), &s, 100, 24),
        &["Unavailable: connection refused"],
    );
}

#[test]
fn llm_details_name_runtime_scope_and_unavailable_expiry() {
    let text = show(&on(Screen::Llms), &snapshot(), 120, 30);
    has(
        &text,
        &[
            "MODEL",
            "Runtime: Ollama",
            "Local",
            "loaded",
            "Expiry: Unavailable",
            "Cloud LLMs",
            "Unsupported",
        ],
    );
}

#[test]
fn llms_show_expiry_only_for_valid_timestamps_from_ollama() {
    use aye::{
        clock::SystemClock,
        collect::{http::Deadline, ollama::read_loaded_models},
    };
    let server = Server::tcp(ok_json(
        r#"{"models":[{"name":"model-a","expires_at":"2027-01-01T14:38:31.83753-07:00"},
            {"name":"model-b","expires_at":{"not":"a timestamp"}},
            {"name":"model-c","expires_at":"0001-01-01T00:00:00Z"}]}"#,
    ));
    let deadline = Deadline::new(&SystemClock, std::time::Duration::from_secs(1));
    let models = read_loaded_models(&server.endpoint, &deadline, at(0)).unwrap();
    let json = serde_json::to_value(&models).unwrap();
    assert!(json[0].get("expires_at").is_none(), "{json}");
    let mut s = snapshot();
    s.ollama = Observed::ok(models, "ollama", at(0));
    let mut app = on(Screen::Llms);
    has(
        &show(&app, &s, 120, 40),
        &["Expiry: 2027-01-01 14:38:31 -07:00", "Activity: Unknown"],
    );
    press(&mut app, &s, &[Down, Down]);
    has(
        &show(&app, &s, 120, 40),
        &["Expiry: Unavailable", "Model Details: model-b"],
    );
    press(&mut app, &s, &[Down]);
    has(
        &show(&app, &s, 120, 40),
        &["Expiry: Unavailable", "Model Details: model-c"],
    );
}

#[test]
fn long_agent_list_scrolls_to_selection() {
    let (mut app, s) = (on(Screen::Agents), snapshot());
    assert!(!show(&app, &s, 60, 10).contains("p26"));
    press(&mut app, &s, &[Down; 29]);
    assert_eq!(app.selected, Some(28));
    assert!(show(&app, &s, 60, 10).contains("p26"));
}

#[test]
fn partial_scan_marks_both_counts() {
    let mut s = snapshot();
    s.agents.value.as_mut().unwrap().unreadable = 1;
    let text = show(&on(Screen::Agents), &s, 100, 24);
    has(&text, &["30+ partial live, 18+ zombies"]);
    assert!(
        !text.contains("Host 28 / Docker 2") && !text.contains("RSS ~1.8G"),
        "{text}"
    );
}

#[test]
fn screens_without_rows_scroll_by_one_line() {
    let (mut app, s) = (on(Screen::System), snapshot());
    app.terminal_width = 80;
    app.terminal_height = 6;
    assert!(!show(&app, &s, 80, 6).contains("Test CPU"));
    press(&mut app, &s, &[Down, Down]);
    let t = show(&app, &s, 80, 6);
    assert!(
        !t.contains("Test OS") && t.contains("Kernel: 7.0") && t.contains("Uptime: 1d"),
        "{t}"
    );
    press(&mut app, &s, &[Up, Up]);
    assert!(show(&app, &s, 80, 6).contains("Test OS"));
}

#[test]
fn container_child_detail_returns_to_its_row() {
    let (mut app, s) = (on(Screen::Agents), snapshot());
    press(&mut app, &s, &[Down, Down, Down, Enter, Down, Enter]);
    assert_eq!(app.detail, Some((2101, 1)));
    has(
        &show(&app, &s, 80, 24),
        &["work (in container)", "lab-g", "Activity: Unknown"],
    );
    press(&mut app, &s, &[Esc]);
    assert_eq!((app.screen, app.selected), (Screen::Agents, Some(3)));
}

#[test]
fn up_moves_the_view_at_once_after_the_end() {
    let (mut app, s) = (on(Screen::System), snapshot());
    let top = |app: &App, h| lines(&screen(app, &s, 80, h))[2].clone();
    app.terminal_width = 80;
    app.terminal_height = 8;
    press(&mut app, &s, &[Down; 20]);
    let at_end = top(&app, 8);
    press(&mut app, &s, &[Up]);
    assert_ne!(top(&app, 8), at_end);

    // 端末が高くなった直後の↑も、すぐに効く
    press(&mut app, &s, &[Down; 20]);
    app.terminal_height = 10;
    let before_up = top(&app, 10);
    press(&mut app, &s, &[Up]);
    assert_ne!(top(&app, 10), before_up);
}

fn set_cpu(s: &mut aye::store::Snapshot, pid: u32, cpu: f64) {
    let agents = &mut s.agents.value.as_mut().unwrap().agents;
    let a = agents.iter_mut().find(|a| a.pid == pid).unwrap();
    a.cpu_percent = Observed::ok(cpu, "proc", at(0));
}

#[test]
fn enter_opens_the_agent_that_was_selected_before_a_resort() {
    let (mut app, mut s) = (on(Screen::Agents), snapshot());
    press(&mut app, &s, &[Down, Down]);
    set_cpu(&mut s, 2000, 200.0);
    // clampを挟まず、並び替わった直後にEnterが届く
    press(&mut app, &s, &[Enter]);
    assert_eq!(app.detail, Some((2000, 1)));
    press(&mut app, &s, &[Esc]);
    assert_eq!(app.selected, Some(0));
    // 詳細から戻った後も同じAgentを追う
    set_cpu(&mut s, 2000, 1.0);
    app.clamp(&s);
    let t = show(&app, &s, 100, 24);
    assert!(
        t.lines().any(|l| l.contains('>') && l.contains("my-app")),
        "{t}"
    );
}

#[test]
fn selected_container_is_followed_after_a_resort() {
    let (mut app, mut s) = (on(Screen::Agents), snapshot());
    press(&mut app, &s, &[Down, Down, Down]);
    set_cpu(&mut s, 2101, 300.0);
    app.clamp(&s);
    assert_eq!(app.selected, Some(0));
    press(&mut app, &s, &[Enter]);
    assert!(app.expanded.contains(&"a".repeat(64)) && app.detail.is_none());
}

#[test]
fn selected_model_is_followed_after_a_reorder() {
    let (mut app, mut s) = (on(Screen::Llms), snapshot());
    press(&mut app, &s, &[Down]);
    let models = s.ollama.value.as_mut().unwrap();
    let mut other = models[0].clone();
    other.name = "other".into();
    models.insert(0, other);
    app.clamp(&s);
    assert_eq!(app.selected, Some(1));
}

#[test]
fn selection_moves_to_a_neighbour_only_when_its_target_is_gone() {
    let (mut app, mut s) = (on(Screen::Agents), snapshot());
    press(&mut app, &s, &[Down, Down]);
    let agents = &mut s.agents.value.as_mut().unwrap().agents;
    agents.retain(|a| a.pid != 2000);
    app.clamp(&s);
    assert_eq!(app.selected, Some(1));
    // 移った先の行(lab-g)を、以後は追う
    set_cpu(&mut s, 2101, 300.0);
    app.clamp(&s);
    assert_eq!(app.selected, Some(0));
}

#[test]
fn long_mount_paths_do_not_hide_the_values() {
    let mut s = snapshot();
    s.filesystems.value.as_mut().unwrap()[0].mount = format!("/{}", "x".repeat(100));
    let mut app = on(Screen::Resources);
    app.terminal_width = 44;
    app.terminal_height = 30;
    press(&mut app, &s, &[Down; 50]);
    let t = show(&app, &s, 44, 30);
    let root = t.lines().find(|line| line.contains("ext4")).unwrap();
    has(root, &["41%", "41G", "100G", "…"]);
    let t = show(&on(Screen::System), &s, 44, 38);
    let root = t.lines().find(|line| line.contains("ext4")).unwrap();
    has(root, &["41%", "100G", "…"]);
}

#[test]
fn short_terminal_shows_every_model_line_instead_of_cloud() {
    let s = snapshot();
    let mut app = on(Screen::Llms);
    app.selected = Some(0);
    // 低い端末では操作ガイドをヘッダーにまとめ、警告を残す
    for h in [6, 7, 8] {
        let t = show(&app, &s, 44, h);
        has(
            &t,
            &[">MODEL bge-m3", "quant F16", "vram 0B", "placement CPU"],
        );
        assert!(!t.contains("CLOUD"), "{h}\n{t}");
    }
}
