//! One list of warnings over filesystems, temperature and agents.
//!
//! The store evaluates each source once, when it is collected. A notice is
//! Resolved only by a fresh observation that shows the condition gone; when the
//! source cannot be observed it becomes Unknown.
//!
//! The JSON `alerts` of CLI v1 are separate and unchanged.

use crate::{
    alerts::{CpuWatch, HIGH_CPU_PERCENT, SUSTAINED_MS},
    clock::Stamp,
    collect::{
        agents::{Agent, AgentList, LinkState, Project},
        observe::sensors::{TempRole, TempSensor, Thermal},
        storage::MountStat,
    },
    model::{Observed, Status},
    view::{clean, fmt_bytes, fmt_celsius, fmt_duration},
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

/// Capacity in percent. The same limits as the colours of the disk bars.
pub const CAPACITY_WARNING: f64 = 80.0;
pub const CAPACITY_CRITICAL: f64 = 90.0;
/// Inodes in percent. No available inode at all is InodeExhausted.
pub const INODE_WARNING: f64 = 85.0;
pub const INODE_CRITICAL: f64 = 95.0;
/// Without a "high" of its own, a sensor warns this far below "critical" (°C)
pub const BELOW_CRITICAL: f64 = 10.0;
/// A stale agent candidate (long-running and busy, deletion unconfirmed) has
/// PPID 1 and no controlling terminal, is at least this old,
pub const STALE_UPTIME_SECS: u64 = 86_400;
/// and either was seen at 90% CPU or more for this long,
pub const STALE_SUSTAINED_MS: u64 = 120_000;
/// or averaged this much CPU over its lifetime.
pub const STALE_LIFETIME_PERCENT: f64 = 50.0;
/// Entries kept of Resolved, and of Unknown, notices
pub const MAX_HISTORY: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warning => "WARN",
            Self::Critical => "CRIT",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NoticeKind {
    StorageCapacity,
    Inode,
    InodeExhausted,
    CpuTemperature,
    SustainedCpu,
    DeletedExecutable,
    DeletedWorkdir,
    StaleAgent,
}

impl NoticeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::StorageCapacity => "Storage capacity",
            Self::Inode => "Inodes",
            Self::InodeExhausted => "Inodes exhausted",
            Self::CpuTemperature => "CPU temperature",
            Self::SustainedCpu => "Sustained CPU",
            Self::DeletedExecutable => "Deleted executable",
            Self::DeletedWorkdir => "Deleted workdir",
            Self::StaleAgent => "Stale agent",
        }
    }

    fn is_storage(self) -> bool {
        matches!(
            self,
            Self::StorageCapacity | Self::Inode | Self::InodeExhausted
        )
    }

    fn is_agent(self) -> bool {
        !self.is_storage() && self != Self::CpuTemperature
    }
}

/// Identity of what a notice is about
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NoticeTarget {
    Filesystem {
        mount: String,
        /// major:minor
        device: String,
    },
    Sensor {
        driver: String,
        device: String,
        label: Option<String>,
    },
    /// start_ticks keeps a reused PID apart
    Agent { pid: u32, start_ticks: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NoticeState {
    Active,
    Unknown,
    Resolved,
}

impl NoticeState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Unknown => "Unknown",
            Self::Resolved => "Resolved",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub severity: Severity,
    pub target: NoticeTarget,
    /// One line, with control characters already replaced
    pub summary: String,
    pub observed: String,
    pub threshold: String,
    pub evidence: Vec<String>,
    /// UNIX time. Values are of the last time the condition was seen.
    pub first_observed_ms: u64,
    pub last_observed_ms: u64,
    pub state: NoticeState,
}

/// Active first, then the most severe, then by target
pub fn sort(notices: &mut [Notice]) {
    notices.sort_by(|a, b| {
        let key = |n: &Notice| (n.state, Reverse(n.severity));
        key(a)
            .cmp(&key(b))
            .then_with(|| a.target.cmp(&b.target))
            .then(a.kind.cmp(&b.kind))
    });
}

/// One notice per (kind, target)
#[derive(Default)]
pub struct NoticeBook {
    entries: BTreeMap<(NoticeKind, NoticeTarget), Notice>,
    /// The lowest warning limit since each temperature notice began
    temperature_limits: BTreeMap<NoticeTarget, f64>,
}

/// Fresh, and not a value kept over a failed read
fn current<T>(o: &Observed<T>) -> Option<&T> {
    o.value
        .as_ref()
        .filter(|_| o.status == Status::Ok && o.reason.is_none())
}

impl NoticeBook {
    pub fn list(&self) -> Vec<Notice> {
        let mut list: Vec<Notice> = self.entries.values().cloned().collect();
        sort(&mut list);
        list
    }

    /// present: (device, mount) of every mount that exists
    pub fn storage(
        &mut self,
        mounts: &Observed<Vec<MountStat>>,
        present: &BTreeSet<(String, String)>,
        now: Stamp,
    ) {
        let list = current(mounts);
        let stats: BTreeMap<NoticeTarget, &MountStat> = list
            .into_iter()
            .flatten()
            .map(|m| {
                let target = NoticeTarget::Filesystem {
                    mount: m.mount.clone(),
                    device: m.device.clone(),
                };
                (target, m)
            })
            .collect();
        let found = stats
            .iter()
            .flat_map(|(target, m)| storage_findings(target, m))
            .collect();
        let cleared = |kind: NoticeKind, target: &NoticeTarget| match (stats.get(target), target) {
            // Any measurement that did not produce the notice again clears it
            (Some(m), _) if kind == NoticeKind::StorageCapacity => current(&m.capacity).is_some(),
            (Some(m), _) => current(&m.inodes).is_some(),
            (None, NoticeTarget::Filesystem { mount, device }) => {
                list.is_some() && !present.contains(&(device.clone(), mount.clone()))
            }
            (None, _) => false,
        };
        self.settle(NoticeKind::is_storage, found, cleared, now);
    }

    pub fn thermal(&mut self, thermal: &Observed<Thermal>, now: Stamp) {
        let sensors: BTreeMap<NoticeTarget, &TempSensor> = current(thermal)
            .into_iter()
            .flat_map(|t| &t.temps)
            .filter(|t| t.role == TempRole::CpuPackage)
            .map(|t| {
                let target = NoticeTarget::Sensor {
                    driver: t.driver.clone(),
                    device: t.device.clone(),
                    label: t.label.clone(),
                };
                (target, t)
            })
            .collect();
        let found: Vec<Notice> = sensors
            .iter()
            .filter_map(|(target, t)| temperature_finding(target, t))
            .collect();
        for n in &found {
            let key = (NoticeKind::CpuTemperature, n.target.clone());
            let ongoing = self
                .entries
                .get(&key)
                .is_some_and(|old| old.state != NoticeState::Resolved);
            if let Some(limit) = sensors.get(&n.target).and_then(|t| warning_limit(t)) {
                let kept = self.temperature_limits.get(&n.target).filter(|_| ongoing);
                let limit = kept.map_or(limit, |k| k.min(limit));
                self.temperature_limits.insert(n.target.clone(), limit);
            }
        }
        // Cool enough only by a limit that still exists and by the one that warned:
        // losing a threshold is not a lower temperature.
        let limits = self.temperature_limits.clone();
        let cleared = |_, target: &NoticeTarget| {
            sensors.get(target).is_some_and(|t| {
                current(&t.celsius).is_some_and(|c| {
                    warning_limit(t).is_some() && limits.get(target).is_none_or(|l| c < l)
                })
            })
        };
        self.settle(
            |kind| kind == NoticeKind::CpuTemperature,
            found,
            cleared,
            now,
        );
    }

    /// watch must already have observed this list
    pub fn agents(&mut self, agents: &Observed<AgentList>, watch: &CpuWatch, now: Stamp) {
        let list = current(agents);
        let by_id: BTreeMap<NoticeTarget, &Agent> = list
            .into_iter()
            .flat_map(|l| &l.agents)
            .map(|a| (agent_target(a), a))
            .collect();
        let found = by_id
            .values()
            .flat_map(|a| agent_findings(a, watch.sustained_ms(a, now.boot_ms)))
            .collect();
        let cleared = |kind, target: &NoticeTarget| match by_id.get(target) {
            Some(a) => agent_cleared(kind, a),
            None => list.is_some_and(AgentList::is_complete),
        };
        self.settle(NoticeKind::is_agent, found, cleared, now);
    }

    /// found replaces the entries of the same key; the others of this domain
    /// become Resolved only if cleared, and Unknown otherwise.
    fn settle(
        &mut self,
        domain: impl Fn(NoticeKind) -> bool,
        found: Vec<Notice>,
        cleared: impl Fn(NoticeKind, &NoticeTarget) -> bool,
        now: Stamp,
    ) {
        let mut firing = BTreeSet::new();
        for mut notice in found {
            let key = (notice.kind, notice.target.clone());
            notice.first_observed_ms = self
                .entries
                .get(&key)
                .filter(|old| old.state != NoticeState::Resolved)
                .map_or(now.unix_ms, |old| old.first_observed_ms);
            notice.last_observed_ms = now.unix_ms;
            firing.insert(key.clone());
            self.entries.insert(key, notice);
        }
        for (key, notice) in &mut self.entries {
            if !domain(key.0) || firing.contains(key) || notice.state == NoticeState::Resolved {
                continue;
            }
            // An exhausted notice and an inode notice replace each other
            let replaced = match key.0 {
                NoticeKind::Inode => Some(NoticeKind::InodeExhausted),
                NoticeKind::InodeExhausted => Some(NoticeKind::Inode),
                _ => None,
            }
            .is_some_and(|other| firing.contains(&(other, key.1.clone())));
            notice.state = if replaced || cleared(key.0, &key.1) {
                NoticeState::Resolved
            } else {
                NoticeState::Unknown
            };
        }
        for state in [NoticeState::Resolved, NoticeState::Unknown] {
            let mut old: Vec<_> = self
                .entries
                .iter()
                .filter(|(_, n)| n.state == state)
                .map(|(key, n)| (Reverse(n.last_observed_ms), key.clone()))
                .collect();
            old.sort();
            for (_, key) in old.into_iter().skip(MAX_HISTORY) {
                self.entries.remove(&key);
            }
        }
        // a limit has no use once its notice is forgotten
        let entries = &self.entries;
        self.temperature_limits.retain(|target, _| {
            entries.contains_key(&(NoticeKind::CpuTemperature, target.clone()))
        });
    }
}

/// An Active notice; the times are filled in by the book
fn notice(
    kind: NoticeKind,
    severity: Severity,
    target: &NoticeTarget,
    summary: String,
    observed: String,
    threshold: String,
) -> Notice {
    Notice {
        kind,
        severity,
        target: target.clone(),
        summary: clean(&summary),
        observed,
        threshold,
        evidence: Vec::new(),
        first_observed_ms: 0,
        last_observed_ms: 0,
        state: NoticeState::Active,
    }
}

/// The severity and the limit that was reached
fn level(value: f64, warning: f64, critical: f64) -> Option<(Severity, f64)> {
    if value >= critical {
        Some((Severity::Critical, critical))
    } else {
        (value >= warning).then_some((Severity::Warning, warning))
    }
}

fn storage_findings(target: &NoticeTarget, m: &MountStat) -> Vec<Notice> {
    let mut found = Vec::new();
    if let Some(u) = current(&m.capacity)
        && let Some((severity, limit)) = level(u.percent, CAPACITY_WARNING, CAPACITY_CRITICAL)
    {
        found.push(notice(
            NoticeKind::StorageCapacity,
            severity,
            target,
            format!("{}: capacity {:.0}% used", m.mount, u.percent),
            format!(
                "{:.0}% used ({} of {})",
                u.percent,
                fmt_bytes(u.used),
                fmt_bytes(u.total)
            ),
            format!(">= {limit:.0}%"),
        ));
    }
    if let Some(i) = current(&m.inodes) {
        let observed = format!(
            "{:.0}% used, {} inodes remaining of {}",
            i.percent, i.available, i.total
        );
        if i.available == 0 {
            found.push(notice(
                NoticeKind::InodeExhausted,
                Severity::Critical,
                target,
                format!("{}: no inodes available", m.mount),
                observed,
                "0 inodes available".into(),
            ));
        } else if let Some((severity, limit)) = level(i.percent, INODE_WARNING, INODE_CRITICAL) {
            found.push(notice(
                NoticeKind::Inode,
                severity,
                target,
                format!("{}: {} inodes remaining", m.mount, i.available),
                observed,
                format!(">= {limit:.0}%"),
            ));
        }
    }
    found
}

/// "high" first, otherwise a little below "critical"
fn warning_limit(t: &TempSensor) -> Option<f64> {
    t.high.or(t.critical.map(|c| c - BELOW_CRITICAL))
}

fn temperature_finding(target: &NoticeTarget, t: &TempSensor) -> Option<Notice> {
    let celsius = *current(&t.celsius)?;
    let (severity, limit) = level(
        celsius,
        warning_limit(t).unwrap_or(f64::INFINITY),
        t.critical.unwrap_or(f64::INFINITY),
    )?;
    Some(notice(
        NoticeKind::CpuTemperature,
        severity,
        target,
        format!("CPU temperature {}", fmt_celsius(&celsius)),
        fmt_celsius(&celsius),
        format!(">= {}", fmt_celsius(&limit)),
    ))
}

fn agent_target(a: &Agent) -> NoticeTarget {
    NoticeTarget::Agent {
        pid: a.pid,
        start_ticks: a.start_ticks,
    }
}

fn agent_findings(a: &Agent, sustained_ms: Option<u64>) -> Vec<Notice> {
    let target = agent_target(a);
    let name = format!("{} {}", a.kind.name(), a.pid);
    let mut found = Vec::new();
    let mut add = |kind, severity, what: &str, observed: String, threshold: &str| {
        found.push(notice(
            kind,
            severity,
            &target,
            format!("{name}: {what}"),
            observed,
            threshold.to_string(),
        ));
    };
    if let (Some(ms), Some(cpu)) = (sustained_ms, current(&a.cpu_percent))
        && ms >= SUSTAINED_MS
    {
        add(
            NoticeKind::SustainedCpu,
            Severity::Warning,
            "high CPU",
            format!("{cpu:.0}% CPU for {}s", ms / 1_000),
            ">= 90% CPU for 300s",
        );
    }
    // A missing path alone does not prove a deletion: it is still warned about,
    // as CLI v1 does.
    let cwd_missing = a.workdir_state == LinkState::Unknown
        && a.container_id.is_none()
        && current(&a.project) == Some(&Project::Deleted);
    if cwd_missing {
        add(
            NoticeKind::DeletedWorkdir,
            Severity::Warning,
            "working directory path missing (deletion unconfirmed)",
            "path not found; link count not verified".into(),
            "path missing",
        );
    }
    let uptime = current(&a.elapsed_secs).copied();
    let observed = sustained_ms.filter(|&ms| ms >= STALE_SUSTAINED_MS);
    let lifetime = a.lifetime_cpu_percent;
    let busy = observed.is_some() || lifetime.is_some_and(|p| p >= STALE_LIFETIME_PERCENT);
    if let Some(uptime) = uptime.filter(|&u| u >= STALE_UPTIME_SECS)
        && a.ppid == 1
        && !a.has_tty
        && busy
    {
        let mut evidence = vec![format!("uptime {}", fmt_duration(uptime))];
        // Aye can only claim the time it watched itself
        if let Some(ms) = observed {
            evidence.push(format!(
                "observed by Aye: >=90% CPU continuously for {}s",
                ms / 1_000
            ));
        }
        if let Some(p) = lifetime {
            evidence.push(format!("lifetime average CPU {p:.0}%"));
        }
        evidence.push("PPID 1".to_string());
        evidence.push("no controlling terminal".to_string());
        if let Some(rss) = current(&a.rss_bytes) {
            evidence.push(format!("RSS {}", fmt_bytes(*rss)));
        }
        evidence.push("deletion of its files is not confirmed".to_string());
        evidence.push("Manual inspection recommended".to_string());
        let mut stale = notice(
            NoticeKind::StaleAgent,
            Severity::Warning,
            &target,
            format!("{name}: long-running high-CPU candidate (deletion unconfirmed)"),
            format!("uptime {}", fmt_duration(uptime)),
            "uptime >= 24h, PPID 1, no terminal, and CPU >= 90% for 120s or lifetime average >= 50%"
                .into(),
        );
        stale.evidence = evidence;
        found.push(stale);
    }
    found
}

/// A fresh value that shows the condition of kind is gone
fn agent_cleared(kind: NoticeKind, a: &Agent) -> bool {
    let below = current(&a.cpu_percent).is_some_and(|&c| c < HIGH_CPU_PERCENT);
    match kind {
        NoticeKind::SustainedCpu => below,
        NoticeKind::DeletedWorkdir => a.workdir_state == LinkState::Present,
        NoticeKind::StaleAgent => {
            let attached = a.ppid != 1 || a.has_tty;
            let young = current(&a.elapsed_secs).is_some_and(|&u| u < STALE_UPTIME_SECS);
            let idle = below
                && a.lifetime_cpu_percent
                    .is_some_and(|p| p < STALE_LIFETIME_PERCENT);
            attached || young || idle
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sensor(device: usize) -> NoticeTarget {
        NoticeTarget::Sensor {
            driver: "coretemp".into(),
            device: format!("{device:03}"),
            label: Some("Package".into()),
        }
    }

    #[test]
    fn a_limit_lives_exactly_as_long_as_its_temperature_notice() {
        let kind = NoticeKind::CpuTemperature;
        let mut book = NoticeBook::default();
        let warn = |book: &mut NoticeBook, devices: std::ops::Range<usize>, unix_ms| {
            let found = devices
                .map(|d| {
                    book.temperature_limits.insert(sensor(d), 80.0);
                    let s = String::new;
                    notice(kind, Severity::Warning, &sensor(d), s(), s(), s())
                })
                .collect();
            let now = Stamp {
                unix_ms,
                monotonic_ms: unix_ms,
                boot_ms: unix_ms,
            };
            book.settle(|k| k == kind, found, |_, _| false, now);
        };
        // one sensor that becomes the oldest Unknown, then MAX_HISTORY newer ones
        warn(&mut book, 0..1, 1);
        warn(&mut book, 1..MAX_HISTORY + 1, 2);
        warn(&mut book, MAX_HISTORY + 1..MAX_HISTORY + 2, 3);
        warn(&mut book, 0..0, 4);
        warn(&mut book, 0..0, 5);

        let kept: BTreeSet<_> = book.entries.keys().map(|(_, t)| t.clone()).collect();
        assert_eq!(kept.len(), MAX_HISTORY);
        assert!(!kept.contains(&sensor(0)));
        assert_eq!(
            book.temperature_limits
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>(),
            kept
        );
        assert!(book.temperature_limits.values().all(|&l| l == 80.0));
    }
}
