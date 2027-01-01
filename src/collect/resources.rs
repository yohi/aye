use super::{
    INVALID, Roots, read_text,
    storage::{MountTable, Probe, probe_link, resolve_local, resolve_sysfs},
};
use crate::{
    clock::Stamp,
    model::{Failure, MAX_GAP_MS, Observed, reason},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    #[serde(skip)]
    pub free: Option<u64>,
    #[serde(skip)]
    pub buffers: Option<u64>,
    #[serde(skip)]
    pub cached: Option<u64>,
    #[serde(skip)]
    pub reclaimable: Option<u64>,
}

impl Memory {
    /// Buffers is reported separately. Cache overlaps the kernel's Available estimate.
    pub fn cache(&self) -> Option<u64> {
        self.cached?
            .checked_add(self.reclaimable?)
            .filter(|&n| n <= self.total)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Host {
    pub os: String,
    pub kernel: String,
    pub hostname: String,
    pub cpu_model: String,
    pub cpu_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuTimes {
    pub total: u64,
    pub idle: u64,
}

#[derive(Default)]
pub struct CpuMeter {
    prev: Option<(CpuTimes, Stamp)>,
}

impl CpuMeter {
    /// 初回、MAX_GAP_MS超の空白、差分0以下ではNone
    pub fn observe(&mut self, cur: CpuTimes, now: Stamp) -> Option<f64> {
        let (prev, at) = self.prev.replace((cur, now))?;
        if now.boot_ms.saturating_sub(at.boot_ms) > MAX_GAP_MS {
            return None;
        }
        let total = cur.total.checked_sub(prev.total).filter(|&d| d > 0)?;
        // iowaitは減ることがあるため、idleの差分は0で止める
        let idle = cur.idle.saturating_sub(prev.idle).min(total);
        Some((total - idle) as f64 / total as f64 * 100.0)
    }
}

pub fn read_cpu_times(r: &Roots) -> Result<CpuTimes, Failure> {
    let text = read_text(&r.proc.join("stat"))?;
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("cpu "))
        .ok_or(INVALID)?;
    let fields = cpu_fields(line.split_whitespace())?;
    Ok(CpuTimes {
        total: fields.into_iter().sum(),
        idle: fields[3] + fields[4],
    })
}

const CPU_SOURCE: &str = "proc/stat";
const MAX_CPUS: usize = 8192;
type Counters = [u64; 8];

fn cpu_fields(mut fields: impl Iterator<Item = impl AsRef<str>>) -> Result<Counters, Failure> {
    // Guest / guest_nice are already included in user / nice.
    let mut counters = [0; 8];
    let mut total = 0u64;
    for counter in &mut counters {
        *counter = fields
            .next()
            .ok_or(INVALID)?
            .as_ref()
            .parse()
            .map_err(|_| INVALID)?;
        total = total.checked_add(*counter).ok_or(INVALID)?;
    }
    Ok(counters)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuUsage {
    pub busy: f64,
    pub user: f64,
    pub system: f64,
    pub idle: f64,
    pub iowait: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LogicalCpu {
    pub id: u32,
    pub usage: Observed<CpuUsage>,
}

#[derive(Default)]
pub struct CpuSampler {
    previous: BTreeMap<u32, Counters>,
    aggregate: Option<Counters>,
    at: Option<Stamp>,
}

type CpuSample = (
    Result<Option<f64>, Failure>,
    Result<Vec<LogicalCpu>, Failure>,
);

impl CpuSampler {
    pub fn sample(&mut self, r: &Roots, now: Stamp) -> CpuSample {
        let text = match read_text(&r.proc.join("stat")) {
            Ok(text) => text,
            Err(e) => {
                *self = Self::default();
                return (Err(e), Err(e));
            }
        };
        let consecutive = self
            .at
            .replace(now)
            .is_some_and(|at| (1..=MAX_GAP_MS).contains(&now.boot_ms.saturating_sub(at.boot_ms)));
        let mut current = BTreeMap::new();
        let mut aggregate = None;
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            let Some(label) = fields.next() else { continue };
            if label == "cpu" {
                aggregate = Some(if aggregate.is_none() {
                    cpu_fields(fields)
                } else {
                    Err(INVALID)
                });
            } else if let Some(id) = label
                .strip_prefix("cpu")
                .and_then(|s| s.parse::<u32>().ok())
            {
                current
                    .entry(id)
                    .and_modify(|value| *value = Err(INVALID))
                    .or_insert_with(|| cpu_fields(fields));
                if current.len() > MAX_CPUS {
                    *self = Self::default();
                    return (Err(INVALID), Err(INVALID));
                }
            } else if !current.is_empty() {
                // CPU rows in proc/stat precede all other counters.
                break;
            }
        }
        let aggregate = aggregate.unwrap_or(Err(INVALID));
        let before = std::mem::replace(&mut self.aggregate, aggregate.ok());
        let total = aggregate.map(|counters| {
            consecutive
                .then_some(before)
                .flatten()
                .and_then(|before| delta(before, counters))
                .map(|usage| usage.busy)
        });
        let before = std::mem::take(&mut self.previous);
        let cores = current
            .into_iter()
            .map(|(id, result)| {
                let usage = match result {
                    Ok(counters) => {
                        self.previous.insert(id, counters);
                        let value = before
                            .get(&id)
                            .filter(|_| consecutive)
                            .and_then(|&old| delta(old, counters));
                        value.map_or_else(
                            || Observed::pending(CPU_SOURCE),
                            |v| Observed::ok(v, CPU_SOURCE, now),
                        )
                    }
                    Err(e) => Observed::from_result(Err(e), CPU_SOURCE, now),
                };
                LogicalCpu { id, usage }
            })
            .collect::<Vec<_>>();
        (
            total,
            if cores.is_empty() {
                Err(INVALID)
            } else {
                Ok(cores)
            },
        )
    }
}

fn delta(before: Counters, after: Counters) -> Option<CpuUsage> {
    let mut diff = [0; 8];
    for (i, count) in diff.iter_mut().enumerate() {
        *count = if i == 4 {
            after[i].saturating_sub(before[i])
        } else {
            after[i].checked_sub(before[i])?
        };
    }
    let [user, nice, system, idle, iowait, irq, softirq, _steal] = diff;
    let total: u64 = diff.into_iter().sum();
    if total == 0 {
        return None;
    }
    let pct = |n| n as f64 * 100.0 / total as f64;
    Some(CpuUsage {
        busy: pct(total - idle - iowait),
        user: pct(user + nice),
        system: pct(system + irq + softirq),
        idle: pct(idle),
        iowait: pct(iowait),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct CpuTopology {
    pub physical_cores: usize,
    pub packages: Option<usize>,
    pub threads_per_core: RangeInclusive<usize>,
    /// Intel hybrid PMU CPU lists, when both account for every observed core.
    pub hybrid_cores: Option<(usize, usize)>,
}

pub fn architecture() -> Result<String, Failure> {
    let uname = rustix::system::uname();
    let machine = uname.machine().to_str().map_err(|_| INVALID)?;
    (!machine.is_empty())
        .then(|| machine.to_owned())
        .ok_or(INVALID)
}

pub fn read_topology(
    r: &Roots,
    mounts: &MountTable,
    online: &[u32],
) -> Result<CpuTopology, Failure> {
    let deadline = Instant::now() + Duration::from_millis(100);
    let read = |path: PathBuf| {
        if Instant::now() >= deadline {
            return Err(Failure::Definite(reason::TIMEOUT));
        }
        let path = resolve_sysfs(&path, mounts, &probe_link)?;
        read_text(&path)
    };
    let source = |id, key| {
        read(
            r.sys
                .join(format!("devices/system/cpu/cpu{id}/topology/{key}")),
        )
    };
    let pmu = |name| {
        read(r.sys.join(format!("bus/event_source/devices/{name}/cpus")))
            .and_then(|text| cpu_ranges(&text))
    };
    let hybrid = pmu("cpu_core").ok().zip(pmu("cpu_atom").ok());
    let mut cores = BTreeMap::new();
    let mut packages = BTreeSet::new();
    let mut packages_known = true;
    for &id in online {
        let ranges = cpu_ranges(&source(id, "core_cpus_list")?)?;
        if !cpu_in(&ranges, id) {
            return Err(INVALID);
        }
        let class = hybrid
            .as_ref()
            .and_then(|(p, e)| match (cpu_in(p, id), cpu_in(e, id)) {
                (true, false) => Some(true),
                (false, true) => Some(false),
                _ => None,
            });
        let (threads, core_class) = cores.entry(ranges).or_insert((0usize, class));
        *threads += 1;
        if *core_class != class {
            *core_class = None;
        }
        if let Some(package) = source(id, "physical_package_id")
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
        {
            packages.insert(package);
        } else {
            packages_known = false;
        }
    }
    let mut ranges: Vec<_> = cores.keys().flatten().copied().collect();
    ranges.sort_unstable();
    if ranges.windows(2).any(|pair| pair[0].1 >= pair[1].0) {
        return Err(INVALID);
    }
    let min = cores
        .values()
        .map(|(threads, _)| *threads)
        .min()
        .ok_or(Failure::Definite(reason::NOT_REPORTED))?;
    let max = cores
        .values()
        .map(|(threads, _)| *threads)
        .max()
        .ok_or(INVALID)?;
    if max == 1 && !packages_known {
        // Linux can publish singleton sibling masks and package -1 as defaults
        // on architectures that provide no actual topology.
        return Err(Failure::Unsupported(reason::NOT_REPORTED));
    }
    let hybrid_cores = cores
        .values()
        .try_fold((0, 0), |(p, e), (_, class)| match class {
            Some(true) => Some((p + 1, e)),
            Some(false) => Some((p, e + 1)),
            None => None,
        });
    Ok(CpuTopology {
        physical_cores: cores.len(),
        packages: packages_known.then_some(packages.len()),
        threads_per_core: min..=max,
        hybrid_cores,
    })
}

fn cpu_ranges(list: &str) -> Result<Vec<(u32, u32)>, Failure> {
    let mut ranges = Vec::new();
    for part in list.trim().split(',') {
        let (lo, hi) = part.split_once('-').unwrap_or((part, part));
        let lo: u32 = lo.parse().map_err(|_| INVALID)?;
        let hi: u32 = hi.parse().map_err(|_| INVALID)?;
        if lo > hi || ranges.len() == MAX_CPUS || ranges.last().is_some_and(|&(_, prev)| prev >= lo)
        {
            return Err(INVALID);
        }
        ranges.push((lo, hi));
    }
    Ok(ranges)
}

fn cpu_in(ranges: &[(u32, u32)], id: u32) -> bool {
    let i = ranges.partition_point(|&(_, hi)| hi < id);
    ranges.get(i).is_some_and(|&(lo, _)| lo <= id)
}

pub fn read_memory(r: &Roots) -> Result<Memory, Failure> {
    let text = read_text(&r.proc.join("meminfo"))?;
    let bytes = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| {
                let mut fields = v.split_whitespace();
                let kb = fields.next()?.parse::<u64>().ok()?;
                (fields.next() == Some("kB") && fields.next().is_none()).then_some(kb)
            })
            .and_then(|kb| kb.checked_mul(1024))
            .ok_or(INVALID)
    };
    let total = bytes("MemTotal")?;
    let swap_total = bytes("SwapTotal")?;
    Ok(Memory {
        total,
        used: total.checked_sub(bytes("MemAvailable")?).ok_or(INVALID)?,
        swap_total,
        swap_used: swap_total.checked_sub(bytes("SwapFree")?).ok_or(INVALID)?,
        free: bytes("MemFree").ok().filter(|n| *n <= total),
        buffers: bytes("Buffers").ok().filter(|n| *n <= total),
        cached: bytes("Cached").ok().filter(|n| *n <= total),
        reclaimable: bytes("SReclaimable").ok().filter(|n| *n <= total),
    })
}

pub fn read_load(r: &Roots) -> Result<[f64; 3], Failure> {
    let text = read_text(&r.proc.join("loadavg"))?;
    let mut fields = text.split_whitespace();
    let mut next = || number(fields.next());
    Ok([next()?, next()?, next()?])
}

pub fn read_uptime(r: &Roots) -> Result<f64, Failure> {
    let text = read_text(&r.proc.join("uptime"))?;
    number(text.split_whitespace().next())
}

/// os-releaseは、安全なローカルの場所だと確かめられたときだけ読む。probeは本番ではprobe_linkを渡す
pub fn read_host(r: &Roots, mounts: &MountTable, probe: Probe<'_>) -> Result<Host, Failure> {
    let line = |path: PathBuf| {
        let value = read_text(&path)?.trim().to_string();
        if value.is_empty() {
            Err(INVALID)
        } else {
            Ok(value)
        }
    };
    let os_release = resolve_local(&r.etc.join("os-release"), mounts, probe)?;
    let os = read_text(&os_release)?
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim().trim_matches(['"', '\'']).to_string())
        .filter(|v| !v.is_empty())
        .ok_or(INVALID)?;
    let cpuinfo = read_text(&r.proc.join("cpuinfo"))?;
    let entries = |key: &'static str| {
        cpuinfo
            .lines()
            .filter_map(|l| l.split_once(':'))
            .filter(move |(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim())
    };
    // ARM64などにはmodel nameが無い。CPU名が無くても、ほかの項目は返す
    let cpu_model = entries("model name")
        .next()
        .map(str::to_string)
        .unwrap_or_else(|| {
            let ids: Vec<String> = [
                ("implementer", entries("CPU implementer").next()),
                ("part", entries("CPU part").next()),
            ]
            .into_iter()
            .filter_map(|(label, id)| Some(format!("{label} {}", id?)))
            .collect();
            if ids.is_empty() {
                "unknown".to_string()
            } else {
                format!("ARM {}", ids.join(" "))
            }
        });
    let cpu_count = entries("processor").count();
    if cpu_count == 0 {
        return Err(INVALID);
    }
    Ok(Host {
        os,
        kernel: line(r.proc.join("sys/kernel/osrelease"))?,
        hostname: line(r.proc.join("sys/kernel/hostname"))?,
        cpu_model,
        cpu_count,
    })
}

/// 0以上の有限の小数だけを受け付ける
fn number(field: Option<&str>) -> Result<f64, Failure> {
    field
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or(INVALID)
}
