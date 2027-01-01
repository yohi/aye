mod support;
use aye::{
    collect::agents::*,
    model::*,
    tui::{app::*, widgets::graph},
};
use ratatui::crossterm::event::{KeyCode::*, KeyEvent, KeyModifiers};
use support::*;

const ALERT: &str = "! WARN opencode 1234567: high CPU (+1 more)";

#[test]
fn visual_overview_reuses_all_four_columns_across_bands() {
    let s = snapshot();
    for (width, height, gap) in [
        (120, 40, 1),
        (123, 43, 1),
        (161, 51, 2),
        (200, 60, 2),
        (240, 70, 2),
    ] {
        let buf = screen(&App::default(), &s, width, height);
        let corners = |y, symbol| {
            (0..width)
                .filter(|&x| buf[(x, y)].symbol() == symbol)
                .collect::<Vec<_>>()
        };
        let starts = (0..height)
            .filter(|&y| !corners(y, "╭").is_empty())
            .collect::<Vec<_>>();
        let ends = (0..height)
            .filter(|&y| !corners(y, "╰").is_empty())
            .collect::<Vec<_>>();
        assert_eq!(starts.len(), 4, "{}\n{}", width, lines(&buf).join("\n"));
        assert_eq!(ends.len(), 4, "{}\n{}", width, lines(&buf).join("\n"));
        let left = corners(starts[0], "╭");
        let right = corners(starts[0], "╮");
        assert_eq!(left.len(), 4);
        assert_eq!(right.len(), 4);
        let available = width - 3 * gap;
        for i in 0..4 {
            let expected_width = available / 4 + u16::from((i as u16) < available % 4);
            assert_eq!(right[i] + 1 - left[i], expected_width);
            if i > 0 {
                assert_eq!(left[i] - right[i - 1] - 1, gap);
            }
        }
        assert_eq!((left[0], right[3]), (0, width - 1));
        for (i, (begin, finish)) in [
            ([0, 1, 2, 3].as_slice(), [0, 1, 2, 3].as_slice()),
            (&[0, 1, 2, 3], &[0, 1, 2, 3]),
            (&[0, 1, 3], &[0, 2, 3]),
            (&[0, 2], &[1, 3]),
        ]
        .into_iter()
        .enumerate()
        {
            let begins = begin.iter().map(|&x| left[x]).collect::<Vec<_>>();
            let finishes = finish.iter().map(|&x| right[x]).collect::<Vec<_>>();
            assert_eq!(corners(starts[i], "╭"), begins);
            assert_eq!(corners(ends[i], "╰"), begins);
            assert_eq!(corners(starts[i], "╮"), finishes);
            assert_eq!(corners(ends[i], "╯"), finishes);
            for (&x, &last) in begins.iter().zip(&finishes) {
                for y in starts[i] + 1..ends[i] {
                    assert_eq!((buf[(x, y)].symbol(), buf[(last, y)].symbol()), ("│", "│"));
                }
            }
            if i > 0 {
                assert_eq!(starts[i], ends[i - 1] + 2);
            }
        }
    }
}

#[test]
fn visual_wide_memory_leads_with_a_bold_percentage_and_padded_history() {
    use ratatui::style::Modifier;
    let buf = screen(&App::default(), &snapshot(), 161, 51);
    let rendered = lines(&buf);
    let heading = rendered
        .iter()
        .position(|line| line.contains("CPU (host)"))
        .unwrap() as u16;
    let memory_x = (1..161)
        .find(|&x| buf[(x, heading)].symbol() == "╭")
        .unwrap();
    let cpu_right = (1..memory_x)
        .find(|&x| buf[(x, heading)].symbol() == "╮")
        .unwrap();
    assert!((1..cpu_right).all(|x| buf[(x, heading + 1)].symbol() == " "));
    assert_eq!(buf[(memory_x + 2, heading + 2)].symbol(), " ");
    let value = &buf[(memory_x + 3, heading + 2)];
    assert_eq!(value.symbol(), "5"); // 35 GiB used of 60 GiB.
    assert!(value.modifier.contains(Modifier::BOLD));
    assert!(rendered[usize::from(heading + 3)].contains("35/60G"));
    assert!(
        !buf[(memory_x + 3, heading + 3)]
            .modifier
            .contains(Modifier::BOLD)
    );
    assert!(
        rendered
            .iter()
            .any(|line| line.matches("10s avg").count() >= 2)
    );
}

#[test]
fn visual_top_agents_keeps_measurements_close_at_240_columns() {
    let text = show(&App::default(), &snapshot(), 240, 70);
    let heading = text
        .lines()
        .find(|line| line.contains("CPU/1C") && line.contains("PROJECT"))
        .unwrap();
    assert!(
        heading.find("CPU/1C").unwrap() - heading.find("AGENT").unwrap() <= 55,
        "{heading}"
    );
    assert!(text.contains("of 29 shown"), "{text}");
}

#[test]
fn overview_dashboard_groups_panels_by_purpose() {
    let s = snapshot();
    for (width, height) in [(120, 40), (160, 50)] {
        let text = show(&App::default(), &s, width, height);
        let rows = text.lines().collect::<Vec<_>>();
        let row = |title: &str| {
            rows.iter()
                .position(|line| line.contains(title))
                .unwrap_or_else(|| panic!("missing {title}\n{text}"))
        };
        assert_eq!(row("CPU (host)"), row("Storage (root)"), "{text}");
        assert_eq!(row("AI Agents"), row("Top Agents (by CPU)"), "{text}");
        assert_eq!(row("Loaded LLMs"), row("Alerts ("), "{text}");
        assert!(row("CPU (host)") < row("AI Agents") && row("AI Agents") < row("Alerts ("));
    }
}

#[test]
fn graph_scales_to_two_rows() {
    let g = graph(&[None, Some(0.0), Some(50.0), Some(100.0)]);
    let expected = if std::env::var_os("TERM").is_some_and(|term| term == "dumb") {
        ["...#", ".###"]
    } else {
        ["   █", " ▁██"]
    };
    assert_eq!(g, expected);
}

#[test]
fn overview_narrow_stacks_agent_and_llm_sections() {
    let l = lines(&screen(&App::default(), &snapshot(), 44, 35));
    assert!(l[0].starts_with("Aye  Overview") && l[0].contains("12:40:05"));
    assert!(l.last().unwrap().starts_with(ALERT));
    let t = l.join("\n");
    for want in [
        "CPU (host)",
        "12%",
        "35/60G",
        "41%",
        "Intel (i915)",
        "Usage Unsupported",
        "AI Agents 30",
        "(deleted)",
        "my-app",
        "3 of 29 shown",
        "Loaded LLMs (1)",
        "activity Unknown",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

#[test]
fn overview_wide_short_keeps_metrics_and_warning_visible() {
    let l = lines(&screen(&App::default(), &snapshot(), 100, 13));
    assert!(l.iter().any(|l| {
        ["CPU", "Memory", "Storage", "GPU"]
            .iter()
            .all(|t| l.contains(t))
    }));
    assert!(
        l.iter()
            .any(|l| l.contains("AI Agents 30") && l.contains("Top Agents"))
    );
    assert!(l.last().unwrap().starts_with(ALERT));
}

#[test]
fn overview_labels_cpu_storage_and_agent_breakdown() {
    let t = show(&App::default(), &snapshot(), 120, 40);
    for want in [
        "CPU (host)",
        "12%",
        "59G free",
        "opencode 29",
        "claude 1",
        "CPU/1C",
        "RSS~",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

#[test]
fn overview_preserves_agent_cpu_above_one_hundred_percent() {
    let mut s = snapshot();
    s.agents.value.as_mut().unwrap().agents[0].cpu_percent = Observed::ok(101.0, "proc", at(0));
    let t = show(&App::default(), &s, 120, 40);
    assert!(t.contains("101%"), "{t}");
}

#[test]
fn overview_handles_acceptance_sizes_and_tiny_terminal() {
    let s = snapshot();
    for (width, height) in [(80, 24), (120, 40), (160, 50)] {
        let t = show(&App::default(), &s, width, height);
        assert!(t.contains("Aye"), "{width}x{height}\n{t}");
        assert!(t.contains("AI Agents"), "{width}x{height}\n{t}");
        assert!(t.contains("Loaded LLMs"), "{width}x{height}\n{t}");
    }
    assert!(show(&App::default(), &s, 24, 6).contains("Aye"));
    assert!(show(&App::default(), &s, 23, 5).starts_with("Terminal too small"));
}

#[test]
fn missing_values_are_named_not_zero() {
    let mut s = snapshot();
    s.cpu_percent = Observed::pending("proc");
    s.ollama = Observed::unavailable("ollama", reason::REFUSED);
    s.agents.value.as_mut().unwrap().unreadable = 1;
    let t = show(&App::default(), &s, 60, 35);
    for want in [
        "Pending",
        "Unavailable: connection refused",
        "AI Agents 30+ partial",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    s.agents = Observed::unavailable("proc", reason::PERMISSION);
    let t = show(&App::default(), &s.aged(at(0), 2_000, 10_000), 60, 35);
    assert!(
        t.contains("Unavailable: permission denied") && !t.contains("AI Agents 0"),
        "{t}"
    );
    let t = show(
        &App::default(),
        &snapshot().aged(at(6_001), 2_000, 10_000),
        60,
        24,
    );
    assert!(t.contains("12% Stale"), "{t}");
}

#[test]
fn short_terminal_scrolls_but_keeps_the_alert() {
    let (mut app, s) = (App::default(), snapshot());
    let before = lines(&screen(&app, &s, 44, 10));
    assert!(before.join("\n").contains("12%") && !before.join("\n").contains("(deleted)"));
    press(&mut app, &s, &[Down]);
    let after = lines(&screen(&app, &s, 44, 10));
    assert!(after.join("\n").contains("(deleted)"));
    assert!(before[9].starts_with(ALERT) && after[9].starts_with(ALERT));
}

#[test]
fn columns_drop_when_narrow_and_no_size_panics() {
    let (app, s) = (App::default(), snapshot());
    let (w44, w38, w30) = (
        show(&app, &s, 44, 35),
        show(&app, &s, 38, 35),
        show(&app, &s, 30, 35),
    );
    assert!(w44.contains("my-app") && w44.contains("229M"));
    assert!(!w38.contains("my-app") && w38.contains("229M"));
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
    let b = screen(&App::default(), &s, 44, 35);
    let rendered = lines(&b);
    let heading = rendered
        .iter()
        .position(|line| line.contains("Top Agents"))
        .unwrap() as u16;
    for y in (heading + 2)..=(heading + 4) {
        assert_eq!(
            (b[(0, y)].symbol(), b[(43, y)].symbol()),
            ("│", "│"),
            "{}",
            rendered.join("\n")
        );
    }
    assert!(!rendered.concat().chars().any(char::is_control));
    assert!(rendered[usize::from(heading + 2)].contains("100%"));
    assert!(rendered[usize::from(heading + 4)].contains("230M"));
}

#[test]
fn wide_overview_project_names_keep_their_suffix() {
    let mut s = snapshot();
    s.agents.value.as_mut().unwrap().agents[0].project = Observed::ok(
        Project::Dir("prefix-that-is-long-enough-to-hide-the-tail-XYZ".into()),
        "proc",
        at(0),
    );
    let rendered = lines(&screen(&App::default(), &s, 160, 50));
    let row = rendered
        .iter()
        .find(|line| line.contains("100%") && line.contains("opencode"))
        .expect("top agent row");
    assert!(row.contains("tail-XYZ"), "{row}");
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
    assert!(
        t.lines()
            .any(|row| row.contains('>') && row.contains("opencode") && row.contains("p26")),
        "{t}"
    );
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
        assert!(!first[2].contains("CPU 12%"), "{}", first.join("\n"));
        press(&mut app, &s, &[Down; 30]);
        let end = lines(&screen(&app, &s, 44, h));
        assert!(end.join("\n").contains("connection refused"));
        assert!(end[usize::from(h) - 1].starts_with(ALERT));
        // 末尾を超えて送った後の↑も、すぐに効く
        press(&mut app, &s, &[Up]);
        assert_ne!(lines(&screen(&app, &s, 44, h))[2], end[2]);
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
        assert!(
            t.lines()
                .any(|row| row.contains('>') && row.contains("opencode")),
            "{h}\n{t}"
        );
    }
}
