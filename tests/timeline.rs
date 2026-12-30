mod support;
use aye::{alerts::*, collect::agents::*, history::*, model::*};
use support::*;

fn hot(cpu: Option<f64>) -> Vec<Agent> {
    vec![agent(1, AgentKind::Claude, cpu, 1, Project::Home)]
}
/// fromからtoまで2秒間隔で観測する
fn run(w: &mut CpuWatch, from: u64, to: u64, cpu: Option<f64>) {
    for t in (from..=to).step_by(2_000) {
        w.observe(&hot(cpu), t);
    }
}

#[test]
fn series_averages_buckets_and_leaves_gaps_empty() {
    let mut s = Series::default();
    s.push(0, 10.0);
    s.push(2_000, 30.0);
    s.push(30_000, 50.0);
    assert_eq!(
        s.last(30_000, 5),
        [None, Some(20.0), None, None, Some(50.0)]
    );
    assert_eq!(s.last(50_000, 3), [Some(50.0), None, None]);
}

#[test]
fn series_survives_a_long_suspend_and_stays_bounded() {
    let mut s = Series::default();
    s.push(0, 1.0);
    s.push(864_000_000, 2.0);
    assert_eq!(s.last(864_000_000, 2), [None, Some(2.0)]);
    for n in 0..700 {
        s.push(900_000_000 + n * 10_000, 1.0);
    }
    assert_eq!(
        s.last(900_000_000 + 699 * 10_000, 700)
            .iter()
            .flatten()
            .count(),
        600
    );
}

#[test]
fn alert_fires_at_five_minutes_not_before() {
    let mut w = CpuWatch::default();
    run(&mut w, 0, 298_000, Some(95.0));
    assert!(w.alerts(&hot(Some(95.0)), 298_000).is_empty());
    run(&mut w, 300_000, 300_000, Some(95.0));
    assert_eq!(
        w.alerts(&hot(Some(95.0)), 300_000)[0].sustained_cpu,
        Some(95.0)
    );
    assert!(w.alerts(&hot(Some(95.0)), 306_001).is_empty());
}

#[test]
fn dip_missing_value_failure_and_suspend_restart_the_clock() {
    type Break = fn(&mut CpuWatch);
    let breaks: [(&str, Break, u64); 4] = [
        ("dip", |w| w.observe(&hot(Some(50.0)), 200_000), 202_000),
        ("missing", |w| w.observe(&hot(None), 200_000), 202_000),
        ("failure", |w| w.reset(), 202_000),
        ("suspend", |_| (), 900_000),
    ];
    for (name, brk, resume) in breaks {
        let mut w = CpuWatch::default();
        run(&mut w, 0, 198_000, Some(95.0));
        brk(&mut w);
        run(&mut w, resume, resume + 298_000, Some(95.0));
        assert!(
            w.alerts(&hot(Some(95.0)), resume + 298_000).is_empty(),
            "{name}"
        );
        run(&mut w, resume + 300_000, resume + 300_000, Some(95.0));
        assert_eq!(
            w.alerts(&hot(Some(95.0)), resume + 300_000).len(),
            1,
            "{name}"
        );
    }
}

#[test]
fn deleted_cwd_alerts_only_on_the_host() {
    let host = agent(1, AgentKind::Claude, None, 1, Project::Deleted);
    let mut inside = agent(2, AgentKind::Claude, None, 1, Project::Deleted);
    inside.container_id = Some("a".repeat(64));
    let a = CpuWatch::default().alerts(&[host, inside], 0);
    assert_eq!(
        a,
        [Alert {
            kind: AgentKind::Claude,
            pid: 1,
            sustained_cpu: None,
            cwd_deleted: true
        }]
    );
}

#[test]
fn stale_outer_value_marks_inner_values() {
    let s = snapshot();
    let old = s.aged(at(6_001), 2_000, 10_000);
    let a = &old.agents.value.as_ref().unwrap().agents[0];
    assert_eq!(
        (old.agents.status, a.cpu_percent.status, a.activity.status),
        (Status::Stale, Status::Stale, Status::Unknown)
    );
    assert_eq!(
        old.filesystems.value.as_ref().unwrap()[0].usage.status,
        Status::Stale
    );
    assert_eq!(old.ollama.status, Status::Ok);
    let late = s.aged(at(30_001), 2_000, 10_000);
    assert_eq!(
        late.ollama.value.as_ref().unwrap()[0].size_bytes.status,
        Status::Stale
    );
}

#[test]
fn cached_alerts_expire_with_their_observation() {
    let s = snapshot();
    assert_eq!(s.aged(at(6_000), 2_000, 10_000).alerts.len(), 1);
    assert!(s.aged(at(6_001), 2_000, 10_000).alerts.is_empty());
    // agentsがOkのままでも、6秒を超えた警告は残さない
    let slow = s.aged(at(6_001), 60_000, 60_000);
    assert_eq!((slow.agents.status, slow.alerts.len()), (Status::Ok, 0));
    // 6秒以内でも、agentsが失効していれば残さない
    assert!(s.aged(at(1_501), 500, 10_000).alerts.is_empty());
    let mut gone = snapshot();
    gone.agents = Observed::unavailable("proc", reason::INTERNAL);
    assert!(gone.aged(at(0), 2_000, 10_000).alerts.is_empty());
}
