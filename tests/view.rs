mod support;
use aye::{alerts::*, collect::agents::*, model::*, view::*};
use support::*;

#[test]
fn containers_are_grouped_and_sorted_with_host_agents() {
    let mut s = snapshot();
    s.agents.value.as_mut().unwrap().agents[1].cpu_percent = Observed::pending("proc");
    let rows = agent_rows(&s);
    assert_eq!(rows.len(), 29);
    assert!(matches!(rows[0], Row::Agent(a) if a.pid == 1234567));
    let Row::Container {
        label,
        agents,
        cpu,
        rss,
        ..
    } = &rows[1]
    else {
        panic!("container expected")
    };
    assert_eq!(
        (label.as_str(), agents.len(), cpu.value, rss.value),
        ("lab-g", 2, Some(1.0), Some(230 << 20))
    );
    assert!(matches!(rows[28], Row::Agent(a) if a.pid == 2000));
}

#[test]
fn incomplete_totals_never_look_complete() {
    let ok = |v: f64| Observed::ok(v, "proc", at(0));
    let gone = Observed::<f64>::unavailable("proc", reason::PERMISSION);
    let wait = Observed::<f64>::pending("proc");
    let stale = ok(3.0).aged(at(6_001), 2_000);
    let t = |v: &[&Observed<f64>]| {
        let o = total(v);
        (o.status, o.value)
    };
    assert_eq!(t(&[&ok(30.0), &ok(1.0)]), (Status::Ok, Some(31.0)));
    assert_eq!(t(&[&ok(30.0), &gone]), (Status::Unavailable, None));
    assert_eq!(t(&[&gone, &gone]), (Status::Unavailable, None));
    assert_eq!(t(&[&wait, &gone]), (Status::Unavailable, None));
    assert_eq!(t(&[&ok(30.0), &wait]), (Status::Pending, None));
    assert_eq!(t(&[&ok(30.0), &stale]), (Status::Stale, Some(33.0)));
    assert_eq!(t(&[]), (Status::Unavailable, None));
}

#[test]
fn container_label_shows_stale_and_missing_names() {
    let label = |s: &aye::store::Snapshot| {
        agent_rows(s)
            .into_iter()
            .find_map(|r| match r {
                Row::Container { label, .. } => Some(label),
                _ => None,
            })
            .unwrap()
    };
    let mut s = snapshot();
    s.container_names.status = Status::Stale;
    assert_eq!(label(&s), "lab-g~");
    s.container_names = Observed::unavailable("docker", reason::REFUSED);
    assert_eq!(label(&s), "a".repeat(12));
}

#[test]
fn partial_scans_are_not_reported_as_none() {
    let mut l = AgentList::default();
    assert!(
        no_agents_message(&l)
            .unwrap()
            .starts_with("No supported agents detected")
    );
    l.unreadable = 1;
    assert_eq!(
        no_agents_message(&l).unwrap(),
        "No supported agents visible (partial scan)"
    );
    l.agents = snapshot().agents.value.unwrap().agents;
    assert_eq!(
        (agent_count(&l).as_str(), no_agents_message(&l)),
        ("30+ partial", None)
    );
}

#[test]
fn text_is_cleaned_and_fitted_by_display_width() {
    assert_eq!(clean("a\u{1b}[31mb\n"), "a?[31mb?");
    assert_eq!(fit_tail("runtime-lab-697fcdb-g", 12), "…b-697fcdb-g");
    assert_eq!(fit_head("日本語名", 5), "日本…");
    assert_eq!(fit_head("日本語名", 4), "日… ");
    assert_eq!(fit_head("ab", 4), "ab  ");
    assert_eq!(
        [
            fmt_bytes(1126 << 20),
            fmt_bytes(229 << 20),
            fmt_bytes(35 << 30)
        ],
        ["1.1G", "229M", "35G"]
    );
    assert_eq!(
        [28, 2_160, 3_700, 5_400_000].map(fmt_duration),
        ["28s", "36m", "1h", "62d"]
    );
}

#[test]
fn every_status_has_a_distinct_short_form() {
    let f = |o: &Observed<u8>| short(o, |v| v.to_string());
    let ok = Observed::ok(5, "x", at(0));
    let got = [
        f(&ok),
        f(&ok.aged(at(7), 2)),
        f(&Observed::pending("x")),
        f(&Observed::unavailable("x", "y")),
        f(&Observed::unsupported("x", "y")),
        f(&Observed::unknown("x", "y")),
    ];
    assert_eq!(got, ["5", "5~", "...", "n/a", "unsup", "?"]);
}

#[test]
fn reasons_merge_into_one_line() {
    let both = Alert {
        kind: AgentKind::Opencode,
        pid: 1234567,
        sustained_cpu: Some(100.0),
        cwd_deleted: true,
    };
    let other = Alert {
        kind: AgentKind::Claude,
        pid: 2,
        sustained_cpu: None,
        cwd_deleted: true,
    };
    assert_eq!(alert_line(&[]), None);
    assert_eq!(
        alert_line(std::slice::from_ref(&other)).unwrap(),
        "! claude 2: cwd deleted"
    );
    assert_eq!(
        alert_line(&[both, other]).unwrap(),
        "! opencode 1234567: 100% CPU, cwd deleted (+1 more)"
    );
}
