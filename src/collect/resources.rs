use super::{
    INVALID, Roots, read_text,
    storage::{MountTable, Probe, resolve_local},
};
use crate::{
    clock::Stamp,
    model::{Failure, MAX_GAP_MS},
};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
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
    // guestはuserに含まれるため、先頭8項目だけを足す
    let fields = line
        .split_whitespace()
        .take(8)
        .map(|v| v.parse::<u64>().map_err(|_| INVALID))
        .collect::<Result<Vec<_>, _>>()?;
    if fields.len() < 8 {
        return Err(INVALID);
    }
    let total = fields
        .iter()
        .try_fold(0u64, |sum, &v| sum.checked_add(v))
        .ok_or(INVALID)?;
    Ok(CpuTimes {
        total,
        idle: fields[3] + fields[4],
    })
}

pub fn read_memory(r: &Roots) -> Result<Memory, Failure> {
    let text = read_text(&r.proc.join("meminfo"))?;
    let bytes = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok())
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
