use crate::{
    collect::{agents::Environment, docker::Health},
    history::{History, Series},
    model::{Observed, Status},
    notices::Severity,
    store::Snapshot,
    view::{
        active_warnings, all_alert_sources_observed, fmt_bytes, fmt_celsius, fmt_rate,
        pinned_notice, placement_name, repository_counts,
    },
};
use std::collections::BTreeMap;

#[derive(PartialEq)]
pub(super) struct Dashboard {
    pub freshness: &'static str,
    pub alert_counts: String,
    pub sections: Vec<Section>,
    pub alert: Option<(Severity, String)>,
}

#[derive(PartialEq, serde::Serialize)]
pub(super) struct Section {
    pub title: &'static str,
    pub rows: Vec<Row>,
}

#[derive(PartialEq, serde::Serialize)]
pub(super) struct Row {
    pub label: String,
    pub value: String,
    pub detail: bool,
    pub meter: Option<f64>,
    pub history: Vec<Option<f64>>,
}

impl Row {
    fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            detail: false,
            meter: None,
            history: Vec::new(),
        }
    }

    fn meter(mut self, value: Option<f64>) -> Self {
        self.meter = value.filter(|v| v.is_finite());
        self
    }

    fn detail(mut self) -> Self {
        self.detail = true;
        self
    }
}

impl Dashboard {
    pub fn new(s: &Snapshot, history: &History, boot_ms: u64) -> Self {
        let freshness = match (s.cpu_percent.status, s.memory.status) {
            (Status::Ok, Status::Ok) => "LIVE",
            (Status::Stale, _) | (_, Status::Stale) => "STALE",
            (Status::Pending, _) | (_, Status::Pending) => "STARTING",
            _ => "LIMITED",
        };
        let critical = active_warnings(&s.notices)
            .filter(|n| n.severity == Severity::Critical)
            .count();
        let warning = active_warnings(&s.notices)
            .filter(|n| n.severity == Severity::Warning)
            .count();
        let partial = if all_alert_sources_observed(s) {
            ""
        } else {
            " · partial"
        };
        Self {
            freshness,
            alert_counts: format!("{critical} CRIT · {warning} WARN{partial}"),
            alert: pinned_notice(&s.notices).map(|(severity, title)| (severity, bounded(&title))),
            sections: vec![
                Section {
                    title: "SYSTEM",
                    rows: system(s),
                },
                Section {
                    title: "PHYSICAL I/O",
                    rows: io(s, history, boot_ms),
                },
                Section {
                    title: "AI AGENTS",
                    rows: agents(s),
                },
                Section {
                    title: "PROJECTS & SERVICES",
                    rows: projects(s),
                },
                Section {
                    title: "LOCAL LLMs",
                    rows: models(s),
                },
            ],
        }
    }

    #[cfg(test)]
    pub fn value(&self, label: &str) -> &str {
        self.sections
            .iter()
            .flat_map(|s| &s.rows)
            .find(|r| r.label == label)
            .map_or("", |r| r.value.as_str())
    }
}

fn status(status: Status) -> &'static str {
    match status {
        Status::Pending => "Pending",
        Status::Stale => "Stale",
        Status::Unsupported => "Unsupported",
        Status::Unknown => "Unknown",
        Status::Unavailable | Status::Ok => "Unavailable",
    }
}

fn current<T>(reading: &Observed<T>) -> Option<&T> {
    reading
        .value
        .as_ref()
        .filter(|_| reading.status == Status::Ok)
}

fn reading<T>(observation: &Observed<T>, format: impl FnOnce(&T) -> String) -> String {
    current(observation).map_or_else(|| status(observation.status).into(), format)
}

fn nested<O, T>(
    outer: &Observed<O>,
    find: impl FnOnce(&O) -> Option<&Observed<T>>,
    format: impl FnOnce(&T) -> String,
) -> String {
    current(outer).and_then(find).map_or_else(
        || status(outer.status).into(),
        |inner| reading(inner, format),
    )
}

fn bounded(s: &str) -> String {
    let mut chars = s.chars();
    let mut text: String = chars
        .by_ref()
        .take(160)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}') {
                '?'
            } else {
                c
            }
        })
        .collect();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}

fn pct(v: &f64) -> String {
    format!("{v:.1}%")
}

fn system(s: &Snapshot) -> Vec<Row> {
    let memory_pct = current(&s.memory)
        .filter(|memory| memory.total > 0)
        .map(|memory| memory.used as f64 / memory.total as f64 * 100.0);
    let memory = reading(&s.memory, |m| {
        format!("{} / {}", fmt_bytes(m.used), fmt_bytes(m.total))
    });
    let root = current(&s.filesystems)
        .and_then(|list| list.iter().find(|fs| fs.mount == "/"))
        .map(|fs| &fs.usage);
    let root_value = |format: fn(&crate::collect::storage::DiskUsage) -> String| {
        root.map_or_else(
            || status(s.filesystems.status).into(),
            |usage| reading(usage, format),
        )
    };
    let temperature = nested(
        &s.thermal,
        |thermal| thermal.cpu_package().map(|t| &t.celsius),
        fmt_celsius,
    );
    let accelerator_usage = |usage: &Observed<f64>, more| {
        let usage = reading(usage, pct);
        if more > 0 {
            format!("{usage} · +{more}")
        } else {
            usage
        }
    };
    let gpu = reading(&s.gpus, |gpus| {
        gpus.split_first().map_or_else(
            || "None detected".into(),
            |(device, others)| accelerator_usage(&device.usage_percent, others.len()),
        )
    });
    let npu = reading(&s.npus, |npus| {
        npus.split_first().map_or_else(
            || "None detected".into(),
            |(device, others)| accelerator_usage(&device.usage_percent, others.len()),
        )
    });
    vec![
        Row::new("CPU", reading(&s.cpu_percent, pct)).meter(current(&s.cpu_percent).copied()),
        Row::new(
            "Memory",
            memory_pct.map_or_else(|| status(s.memory.status).into(), |p| pct(&p)),
        )
        .meter(memory_pct),
        Row::new("Used / Total", memory),
        Row::new("Root storage", root_value(|d| pct(&d.percent)))
            .meter(root.and_then(current).map(|d| d.percent)),
        Row::new(
            "Root free¹",
            root_value(|d| fmt_bytes(d.total.saturating_sub(d.used))),
        ),
        Row::new("CPU package", temperature),
        Row::new("GPU", gpu),
        Row::new("NPU", npu),
    ]
}

fn io(s: &Snapshot, h: &History, boot_ms: u64) -> Vec<Row> {
    fn rate(label: &str, value: String, history: &Series, boot_ms: u64) -> Row {
        let mut row = Row::new(label, value);
        row.history = history.last(boot_ms, 12);
        row
    }
    let disk = |field: fn(&crate::collect::observe::disk::DiskRates) -> f64| {
        nested(&s.disks, |d| Some(&d.total), |d| fmt_rate(field(d)))
    };
    let net = |field: fn(&crate::collect::observe::net::NetRates) -> f64| {
        nested(&s.network, |n| Some(&n.physical), |n| fmt_rate(field(n)))
    };
    vec![
        rate("Disk read", disk(|d| d.read_bps), &h.disk_read, boot_ms),
        rate("Disk write", disk(|d| d.write_bps), &h.disk_write, boot_ms),
        rate("Network RX", net(|n| n.rx_bps), &h.net_rx, boot_ms),
        rate("Network TX", net(|n| n.tx_bps), &h.net_tx, boot_ms),
    ]
}

fn agents(s: &Snapshot) -> Vec<Row> {
    let Some(list) = current(&s.agents) else {
        return vec![Row::new("Live / Zombie", status(s.agents.status))];
    };
    let (mut host, mut docker, mut unknown) = (0, 0, 0);
    let mut kinds = BTreeMap::new();
    for agent in &list.agents {
        match agent.environment {
            Environment::Host => host += 1,
            Environment::Docker => docker += 1,
            Environment::Unknown => unknown += 1,
        }
        *kinds.entry(agent.kind.name()).or_insert(0) += 1;
    }
    let partial = if list.is_complete() { "" } else { "+" };
    let mut rows = vec![
        Row::new(
            "Live / Zombie",
            format!("{}{partial} / {}{partial}", list.agents.len(), list.zombies),
        ),
        Row::new(
            "Host / Docker",
            format!("{host}{partial} / {docker}{partial}"),
        ),
    ];
    if unknown > 0 {
        rows.push(Row::new("Unknown location", format!("{unknown}{partial}")));
    }
    let kinds = kinds
        .iter()
        .map(|(name, count)| format!("{name} {count}{partial}"))
        .collect::<Vec<_>>();
    for pair in kinds.chunks(2) {
        rows.push(Row::new(pair.join("   ·   "), ""));
    }
    rows
}

fn projects(s: &Snapshot) -> Vec<Row> {
    let repositories = repository_counts(s).map_or_else(
        || status(s.agents.status).into(),
        |(repos, trees, partial)| format!("{repos}{partial} / {trees}{partial}"),
    );
    let containers = reading(&s.containers, |containers| {
        let running = containers.iter().filter(|c| c.state == "running").count();
        let unhealthy = containers
            .iter()
            .filter(|c| c.health == Health::Unhealthy)
            .count();
        let unknown_state = containers.iter().any(|c| c.state.is_empty());
        let unknown_health = containers
            .iter()
            .any(|c| c.state == "running" && c.health == Health::Unknown);
        let running_partial = if s.containers_truncated || unknown_state {
            "+"
        } else {
            ""
        };
        let health_partial = if s.containers_truncated || unknown_health || unknown_state {
            "+"
        } else {
            ""
        };
        format!("{running}{running_partial} / {unhealthy}{health_partial}")
    });
    vec![
        Row::new("Repos / Worktrees", repositories),
        Row::new("Running / Unhealthy", containers),
    ]
}

fn models(s: &Snapshot) -> Vec<Row> {
    const DISPLAYED_MODELS: usize = 2;
    let mut rows = vec![Row::new(
        "Loaded models",
        reading(&s.ollama, |models| models.len().to_string()),
    )];
    if let Some(models) = current(&s.ollama) {
        rows.extend(models.iter().take(DISPLAYED_MODELS).map(|m| {
            let placement = reading(&m.placement, placement_name);
            let activity = reading(&m.activity, |a| bounded(a));
            Row::new(
                bounded(&m.name),
                format!("Ollama · {placement} · {activity}"),
            )
            .detail()
        }));
        if models.len() > DISPLAYED_MODELS {
            rows.push(Row::new(
                "",
                format!("+{} in TUI", models.len() - DISPLAYED_MODELS),
            ));
        }
    }
    rows
}
