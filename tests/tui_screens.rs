mod support;
use aye::{collect::agents::AgentList, model::*, tui::app::*};
use ratatui::crossterm::event::KeyCode::*;
use support::*;

fn on(screen: Screen) -> App {
    App {
        screen,
        ..Default::default()
    }
}
fn has(t: &str, wants: &[&str]) {
    for w in wants {
        assert!(t.contains(w), "{w}\n{t}");
    }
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
    has(
        &show(&on(Screen::Resources), &s, 80, 24),
        &["12%", "1.92", "41%", "/nas", "nfs4", "Unsupported"],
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
        &[
            "AGENTS 30 live, 18 zombies",
            "RSS may include shared memory",
        ],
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
            "LOCAL (Ollama)",
            "CLOUD",
            "Unsupported",
            "bge-m3",
            "loaded",
            "F16",
            "4096",
            "n/a",
            "activity Unknown",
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
    has(
        &show(&on(Screen::Agents), &s, 100, 24),
        &["AGENTS 30+ partial live, 18+ zombies"],
    );
}

#[test]
fn screens_without_rows_scroll_by_one_line() {
    let (mut app, s) = (on(Screen::System), snapshot());
    assert!(!show(&app, &s, 80, 6).contains("Test CPU"));
    press(&mut app, &s, &[Down]);
    let t = show(&app, &s, 80, 6);
    assert!(
        !t.contains("Test OS") && t.contains("CPU     Test CPU"),
        "{t}"
    );
    press(&mut app, &s, &[Up]);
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
    let top = |app: &App, h| lines(&screen(app, &s, 80, h))[1].clone();
    app.terminal_height = 8;
    press(&mut app, &s, &[Down; 20]);
    assert!(top(&app, 8).starts_with("CPU"));
    press(&mut app, &s, &[Up]);
    assert!(top(&app, 8).starts_with("Uptime"), "{}", top(&app, 8));

    // 端末が高くなった直後の↑も、すぐに効く
    press(&mut app, &s, &[Down; 20]);
    app.terminal_height = 10;
    press(&mut app, &s, &[Up]);
    assert!(top(&app, 10).starts_with("Kernel"), "{}", top(&app, 10));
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
    let t = show(&on(Screen::Resources), &s, 44, 30);
    has(&t, &["41%", "41/100G", "ext4"]);
    let t = show(&on(Screen::System), &s, 44, 30);
    has(&t, &["100G", "ext4"]);
}

#[test]
fn short_terminal_shows_every_model_line_instead_of_cloud() {
    let s = snapshot();
    let mut app = on(Screen::Llms);
    app.selected = Some(0);
    // 警告の行があるので、本文は高さから2を引いた行数
    for h in [6, 7] {
        let t = show(&app, &s, 44, h);
        has(&t, &[">bge-m3", "quant F16", "vram 0B", "placement CPU"]);
        assert!(!t.contains("CLOUD"), "{h}\n{t}");
    }
    has(&show(&app, &s, 44, 8), &["placement CPU", "CLOUD"]);
}
