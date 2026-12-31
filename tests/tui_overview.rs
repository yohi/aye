mod support;
use aye::{
    collect::agents::*,
    model::*,
    tui::{app::*, widgets::graph},
};
use ratatui::crossterm::event::{KeyCode::*, KeyEvent, KeyModifiers};
use support::*;

const ALERT: &str = "! opencode 1234567: 100% CPU, cwd deleted";

#[test]
fn graph_scales_to_two_rows() {
    let g = graph(&[None, Some(0.0), Some(50.0), Some(100.0)]);
    assert_eq!(g, ["   █", " ▁██"]);
}

#[test]
fn overview_narrow_44x19() {
    let l = lines(&screen(&App::default(), &snapshot(), 44, 19));
    assert!(l[0].starts_with("Aye  Overview") && l[0].ends_with("12:40:05"));
    assert!(l[18].starts_with(ALERT));
    let t = l.join("\n");
    for want in [
        "CPU 12%",
        "MEM 35/60G",
        "41%",
        "Intel (i915)",
        "usage Unsupported",
        "AGENTS 30",
        "(deleted)",
        "my-app",
        "2 agents",
        "+26 more",
        "LLMS 1",
        "activity Unknown",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

#[test]
fn overview_wide_100x12() {
    let l = lines(&screen(&App::default(), &snapshot(), 100, 12));
    assert!(
        l.iter()
            .any(|l| ["CPU", "MEM", "DISK", "GPU"].iter().all(|t| l.contains(t)))
    );
    assert!(
        l.iter()
            .any(|l| l.contains("AGENTS 30") && l.contains("LLMS 1"))
    );
    assert!(l[11].starts_with(ALERT));
}

#[test]
fn missing_values_are_named_not_zero() {
    let mut s = snapshot();
    s.cpu_percent = Observed::pending("proc");
    s.ollama = Observed::unavailable("ollama", reason::REFUSED);
    s.agents.value.as_mut().unwrap().unreadable = 1;
    let t = show(&App::default(), &s, 60, 24);
    for want in [
        "CPU Pending",
        "Unavailable: connection refused",
        "AGENTS 30+ partial",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    s.agents = Observed::unavailable("proc", reason::PERMISSION);
    let t = show(&App::default(), &s.aged(at(0), 2_000, 10_000), 60, 24);
    assert!(
        t.contains("Unavailable: permission denied") && !t.contains("AGENTS 0"),
        "{t}"
    );
    let t = show(
        &App::default(),
        &snapshot().aged(at(6_001), 2_000, 10_000),
        60,
        24,
    );
    assert!(t.contains("CPU 12% Stale"), "{t}");
}

#[test]
fn short_terminal_scrolls_but_keeps_the_alert() {
    let (mut app, s) = (App::default(), snapshot());
    let before = lines(&screen(&app, &s, 44, 10));
    assert!(before.join("\n").contains("CPU 12%") && !before.join("\n").contains("(deleted)"));
    press(&mut app, &s, &[Down]);
    let after = lines(&screen(&app, &s, 44, 10));
    assert!(after.join("\n").contains("(deleted)"));
    assert!(before[9].starts_with(ALERT) && after[9].starts_with(ALERT));
}

#[test]
fn columns_drop_when_narrow_and_no_size_panics() {
    let (app, s) = (App::default(), snapshot());
    let (w44, w40, w30) = (
        show(&app, &s, 44, 19),
        show(&app, &s, 40, 19),
        show(&app, &s, 30, 19),
    );
    assert!(w44.contains("my-app") && w44.contains("229M"));
    assert!(!w40.contains("my-app") && w40.contains("229M"));
    assert!(!w30.contains("229M") && w30.contains("claude"));
    assert!(show(&app, &s, 23, 19).contains("Terminal too small"));
    assert!(show(&app, &s, 44, 5).contains("Terminal too small"));
    for w in 1..=120 {
        for h in 1..=40 {
            screen(&app, &s, w, h);
        }
    }
}

#[test]
fn hostile_names_do_not_break_columns() {
    let mut s = snapshot();
    let l = s.agents.value.as_mut().unwrap();
    l.agents[0].project = Observed::ok(
        Project::Dir("\u{1b}[2J日本語のとても長い名前".into()),
        "proc",
        at(0),
    );
    s.container_names
        .value
        .as_mut()
        .unwrap()
        .values_mut()
        .for_each(|v| *v = "全角の\nとても長いコンテナ名".into());
    let b = screen(&App::default(), &s, 44, 19);
    for y in 10..=13 {
        assert_eq!(
            (b[(0, y)].symbol(), b[(43, y)].symbol()),
            ("│", "│"),
            "{}",
            lines(&b).join("\n")
        );
    }
    assert!(!lines(&b).concat().chars().any(char::is_control));
}

#[test]
fn selection_is_clamped_when_agents_exit() {
    let (mut app, mut s) = (App::default(), snapshot());
    app.screen = Screen::Agents;
    press(&mut app, &s, &[Down; 5]);
    assert_eq!(app.selected, Some(4));
    s.agents.value.as_mut().unwrap().agents.truncate(1);
    app.clamp(&s);
    assert_eq!(app.selected, Some(0));
    s.agents.value.as_mut().unwrap().agents.clear();
    app.clamp(&s);
    assert_eq!(app.selected, None);
    screen(&app, &s, 80, 24);
}

#[test]
fn keys_switch_screens_and_quit() {
    let (mut app, s) = (App::default(), snapshot());
    press(&mut app, &s, &[Char('2')]);
    assert_eq!(app.screen, Screen::System);
    press(&mut app, &s, &[Tab]);
    assert_eq!(app.screen, Screen::Resources);
    press(&mut app, &s, &[BackTab, BackTab]);
    assert_eq!(app.screen, Screen::Overview);
    press(&mut app, &s, &[Down, Enter]);
    assert_eq!((app.screen, app.selected), (Screen::Agents, None));
    assert_eq!(press(&mut app, &s, &[Char('q')]), Action::Quit);
    assert_eq!(
        app.on_key(KeyEvent::new(Char('c'), KeyModifiers::CONTROL), &s),
        Action::Quit
    );
}

#[test]
fn hidden_agents_and_models_can_be_selected() {
    let (mut app, s) = (App::default(), snapshot());
    assert!(!show(&app, &s, 44, 19).contains("│>"));
    press(&mut app, &s, &[Down; 29]);
    let t = show(&app, &s, 44, 19);
    assert!(t.contains(">opencode") && t.contains("p26"), "{t}");
    press(&mut app, &s, &[Down; 5]);
    assert_eq!(app.selected, Some(29));
    let t = show(&app, &s, 44, 10);
    assert!(t.contains(">bge-m3 loaded"), "{t}");
    press(&mut app, &s, &[Enter]);
    assert_eq!(app.screen, Screen::Llms);
}

#[test]
fn overview_enter_follows_the_selected_model() {
    let (mut app, mut s) = (App::default(), snapshot());
    s.agents.value.as_mut().unwrap().agents.truncate(1);
    press(&mut app, &s, &[Down, Down]);
    s.agents = snapshot().agents; // Agentが増え、モデルの行が下へずれる
    press(&mut app, &s, &[Enter]);
    assert_eq!(app.screen, Screen::Llms);
}

#[test]
fn last_agent_row_shows_the_overview_to_its_end() {
    let mut s = snapshot();
    s.ollama = Observed::ok(vec![], "ollama", at(0));
    for h in [14, 12] {
        let mut app = App::default();
        press(&mut app, &s, &[Down; 29]);
        let l = lines(&screen(&app, &s, 44, h));
        let t = l.join("\n");
        assert!(t.contains("No models loaded") && t.contains(">"), "{t}");
        assert!(l[usize::from(h) - 1].starts_with(ALERT), "{t}");
    }
}

#[test]
fn overview_without_rows_scrolls_by_line() {
    let mut s = snapshot();
    s.ollama = Observed::unavailable("ollama", reason::REFUSED);
    s.agents.value.as_mut().unwrap().agents.clear();
    for h in [14, 12] {
        let mut app = App {
            terminal_height: h,
            ..Default::default()
        };
        assert!(!show(&app, &s, 44, h).contains("connection refused"));
        press(&mut app, &s, &[Down]);
        let first = lines(&screen(&app, &s, 44, h));
        assert!(!first[1].contains("CPU 12%"), "{}", first.join("\n"));
        press(&mut app, &s, &[Down; 30]);
        let end = lines(&screen(&app, &s, 44, h));
        assert!(end.join("\n").contains("connection refused"));
        assert!(end[usize::from(h) - 1].starts_with(ALERT));
        // 末尾を超えて送った後の↑も、すぐに効く
        press(&mut app, &s, &[Up]);
        assert_ne!(lines(&screen(&app, &s, 44, h))[1], end[1]);
        // 行が現れても、送った位置をその行の選択とはみなさない
        app.clamp(&snapshot());
        assert_eq!(app.selected, None);
    }
}

#[test]
fn selected_model_stays_visible_on_a_short_wide_terminal() {
    let (mut app, s) = (App::default(), snapshot());
    press(&mut app, &s, &[Down; 30]);
    let t = show(&app, &s, 100, 6);
    assert!(t.contains(">bge-m3") || t.contains("> bge-m3"), "{t}");
}

#[test]
fn last_agent_row_stays_visible_on_a_very_short_terminal() {
    let mut s = snapshot();
    s.ollama = Observed::ok(vec![], "ollama", at(0));
    for h in [6, 7] {
        let mut app = App::default();
        press(&mut app, &s, &[Down; 29]);
        let t = show(&app, &s, 44, h);
        assert!(t.contains(">opencode"), "{h}\n{t}");
    }
}
