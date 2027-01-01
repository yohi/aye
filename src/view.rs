use crate::{
    alerts::Alert,
    collect::{
        agents::{Agent, AgentList, Project},
        ollama::Placement,
    },
    model::{Observed, Status, reason},
    store::Snapshot,
};
use std::{cmp::Ordering, collections::BTreeMap};
use unicode_width::UnicodeWidthStr;

#[allow(clippy::large_enum_variant)]
pub enum Row<'a> {
    Agent(&'a Agent),
    Container {
        id: &'a str,
        label: String,
        agents: Vec<&'a Agent>,
        cpu: Observed<f64>,
        rss: Observed<u64>,
    },
}

impl Row<'_> {
    fn sort_key(&self) -> SortKey {
        match self {
            Row::Agent(a) => agent_key(a),
            Row::Container {
                agents, cpu, rss, ..
            } => (
                cpu.value,
                rss.value,
                agents.iter().map(|a| a.pid).min().unwrap_or_default(),
            ),
        }
    }
}

/// CPU、RSS、pid
type SortKey = (Option<f64>, Option<u64>, u32);

fn agent_key(a: &Agent) -> SortKey {
    (a.cpu_percent.value, a.rss_bytes.value, a.pid)
}

/// CPUとRSSは降順で値の無いものが最後、pidは昇順
fn heaviest_first(a: &SortKey, b: &SortKey) -> Ordering {
    let cpu = match (a.0, b.0) {
        (Some(a), Some(b)) => b.total_cmp(&a),
        (a, b) => b.is_some().cmp(&a.is_some()),
    };
    cpu.then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2))
}

pub fn agent_rows(s: &Snapshot) -> Vec<Row<'_>> {
    let mut rows = Vec::new();
    let mut containers: BTreeMap<&str, Vec<&Agent>> = BTreeMap::new();
    for agent in s.agents.value.iter().flat_map(|l| &l.agents) {
        match &agent.container_id {
            Some(id) => containers.entry(id).or_default().push(agent),
            None => rows.push(Row::Agent(agent)),
        }
    }
    rows.extend(containers.into_iter().map(|(id, mut agents)| {
        agents.sort_by(|a, b| heaviest_first(&agent_key(a), &agent_key(b)));
        Row::Container {
            id,
            label: container_label(id, &s.container_names),
            cpu: total(&agents.iter().map(|a| &a.cpu_percent).collect::<Vec<_>>()),
            rss: total(&agents.iter().map(|a| &a.rss_bytes).collect::<Vec<_>>()),
            agents,
        }
    }));
    rows.sort_by(|a, b| heaviest_first(&a.sort_key(), &b.sort_key()));
    rows
}

fn container_label(id: &str, names: &Observed<BTreeMap<String, String>>) -> String {
    match names.value.as_ref().and_then(|n| n.get(id)) {
        Some(name) if names.status == Status::Stale => format!("{name}~"),
        Some(name) => name.clone(),
        None => id.chars().take(12).collect(),
    }
}

/// "30"、一部しか見えなければ "30+ partial"
pub fn agent_count(l: &AgentList) -> String {
    let partial = if l.is_complete() { "" } else { "+ partial" };
    format!("{}{partial}", l.agents.len())
}

/// Agentが0件のときの説明。1件以上ならNone
pub fn no_agents_message(l: &AgentList) -> Option<String> {
    let message = if l.is_complete() {
        "No supported agents detected (supported: opencode, claude, codex, antigravity)"
    } else {
        "No supported agents visible (partial scan)"
    };
    l.agents.is_empty().then(|| message.to_string())
}

/// 1つでも欠ければ合計を出さない
pub fn total<T: Clone + std::iter::Sum<T>>(values: &[&Observed<T>]) -> Observed<T> {
    let source = values.first().map_or("proc", |o| o.source);
    let is_measured = |o: &Observed<T>| matches!(o.status, Status::Ok | Status::Stale);
    let measured: Option<Vec<T>> = values
        .iter()
        .map(|o| o.value.clone().filter(|_| is_measured(o)))
        .collect();
    let oldest = values.iter().min_by_key(|o| o.observed_boot_ms);
    if let (Some(measured), Some(oldest)) = (measured, oldest) {
        let stale = values.iter().find(|o| o.status == Status::Stale);
        return Observed {
            value: Some(measured.into_iter().sum()),
            status: stale.map_or(Status::Ok, |o| o.status),
            source,
            observed_at_ms: oldest.observed_at_ms,
            observed_boot_ms: oldest.observed_boot_ms,
            reason: stale.and_then(|o| o.reason),
        };
    }
    let only_waiting = values
        .iter()
        .all(|o| is_measured(o) || o.status == Status::Pending);
    if only_waiting && !values.is_empty() {
        Observed::pending(source)
    } else {
        Observed::unavailable(source, reason::PARTIAL)
    }
}

pub fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 7] = ["B", "K", "M", "G", "T", "P", "E"];
    const G: usize = 3;
    let (mut value, mut unit) = (n as f64, 0);
    // 丸めて1024になる値は、次の単位で表す
    while value.round() >= 1024.0 {
        value /= 1024.0;
        unit += 1;
    }
    // 9.95以上は、小数1桁に丸めると10.0になる
    let digits = usize::from(unit >= G && value < 9.95);
    format!("{value:.digits$}{}", UNITS[unit])
}

/// "512B/s", "18.4MiB/s", "124MiB/s"
pub fn fmt_rate(bytes_per_second: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let (mut value, mut unit) = (bytes_per_second.max(0.0), 0);
    while value.round() >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let digits = usize::from(unit > 0 && value < 99.95);
    format!("{value:.digits$}{}/s", UNITS[unit])
}

pub fn fmt_celsius(value: &f64) -> String {
    format!("{value:.0}°C")
}

pub fn fmt_watts(value: &f64) -> String {
    format!("{value:.1}W")
}

pub fn fmt_ghz(khz: u64) -> String {
    format!("{:.1} GHz", khz as f64 / 1_000_000.0)
}

pub fn fmt_duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        _ => format!("{}d", secs / 86_400),
    }
}

pub fn percent(value: &f64) -> String {
    format!("{value:.0}%")
}

pub fn project_name(project: &Project) -> String {
    match project {
        Project::Repo(name) | Project::Dir(name) => clean(name),
        Project::Home => "~".to_string(),
        Project::Deleted => "(deleted)".to_string(),
    }
}

pub fn placement_name(placement: &Placement) -> String {
    match placement {
        Placement::Cpu => "CPU".to_string(),
        Placement::Gpu => "GPU".to_string(),
        Placement::Mixed { gpu_percent } => format!("CPU/GPU {gpu_percent}% GPU"),
    }
}

pub fn short<T>(o: &Observed<T>, f: impl Fn(&T) -> String) -> String {
    match (o.status, &o.value) {
        (Status::Ok, Some(v)) => f(v),
        (Status::Stale, Some(v)) => format!("{}~", f(v)),
        (Status::Pending, _) => "...".into(),
        (Status::Unsupported, _) => "unsup".into(),
        (Status::Unknown, _) => "?".into(),
        (Status::Unavailable | Status::Ok | Status::Stale, _) => "n/a".into(),
    }
}

pub fn clean(s: &str) -> String {
    s.replace(char::is_control, "?")
}

/// 末尾を…で省き、表示幅をwidthに揃える
pub fn fit_head(s: &str, width: usize) -> String {
    let s = clean(s);
    let shortened = s.char_indices().map(|(i, _)| format!("{}…", &s[..i]));
    fit(&s, shortened, width)
}

/// 先頭を…で省き、表示幅をwidthに揃える
pub fn fit_tail(s: &str, width: usize) -> String {
    let s = clean(s);
    let starts = std::iter::once(s.len()).chain(s.char_indices().rev().map(|(i, _)| i));
    fit(&s, starts.map(|i| format!("…{}", &s[i..])), width)
}

/// shortenedは短い順の候補。幅は文字列全体で測り、結合する絵文字でも桁を揃える
fn fit(s: &str, shortened: impl Iterator<Item = String>, width: usize) -> String {
    let mut out = if s.width() <= width {
        s.to_string()
    } else {
        shortened
            .take_while(|c| c.width() <= width)
            .last()
            .unwrap_or_default()
    };
    out.push_str(&" ".repeat(width - out.width()));
    out
}

pub fn alert_line(alerts: &[Alert]) -> Option<String> {
    let (first, rest) = alerts.split_first()?;
    let cpu = first.sustained_cpu.map(|c| format!("{c:.0}% CPU"));
    let deleted = first.cwd_deleted.then(|| "cwd deleted".to_string());
    let reasons: Vec<String> = cpu.into_iter().chain(deleted).collect();
    let mut line = format!(
        "! {} {}: {}",
        first.kind.name(),
        first.pid,
        reasons.join(", ")
    );
    if !rest.is_empty() {
        line.push_str(&format!(" (+{} more)", rest.len()));
    }
    Some(line)
}
