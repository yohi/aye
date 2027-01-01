use super::{Sysfs, complete, due, interval_secs, read_small};
use crate::{
    clock::Stamp,
    collect::{
        INVALID, Roots,
        storage::{MountTable, Probe},
    },
    model::{Failure, Observed, reason},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const SOURCE: &str = "proc/diskstats";
const READ_LIMIT: usize = 1 << 20;
const MAX_DEVICES: usize = 512;
/// diskstats always counts 512-byte sectors, whatever the device uses.
const SECTOR: f64 = 512.0;
/// io_ticks advances in jiffies, so a short interval can read slightly over 100%.
const BUSY_TOLERANCE: f64 = 110.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskKind {
    Physical,
    Partition,
    DeviceMapper,
    Raid,
    Loop,
    Ram,
    Network,
    Virtual,
    Unknown,
}

impl DiskKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Physical => "physical",
            Self::Partition => "partition",
            Self::DeviceMapper => "dm",
            Self::Raid => "raid",
            Self::Loop => "loop",
            Self::Ram => "ram",
            Self::Network => "network",
            Self::Virtual => "virtual",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DiskRates {
    pub read_bps: f64,
    pub write_bps: f64,
    pub read_iops: f64,
    pub write_iops: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiskDevice {
    pub name: String,
    /// (major, minor)
    pub devno: (u32, u32),
    pub kind: DiskKind,
    pub transport: Option<&'static str>,
    pub model: Option<String>,
    /// device-mapper name
    pub mapper: Option<String>,
    /// devices a dm or md device is built on
    pub backing: Vec<String>,
    pub in_flight: u64,
    pub rates: Observed<DiskRates>,
    pub busy_percent: Observed<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiskReport {
    pub devices: Vec<DiskDevice>,
    /// Sum over whole physical disks. Partitions and stacked devices are the
    /// same I/O seen again, so they are never added.
    pub total: Observed<DiskRates>,
    pub physical: usize,
}

#[derive(Clone, Copy)]
struct Counters {
    reads: u64,
    read_sectors: u64,
    writes: u64,
    write_sectors: u64,
    busy_ms: u64,
}

struct Line {
    devno: (u32, u32),
    name: String,
    counters: Counters,
    in_flight: u64,
}

fn parse(text: &str) -> Result<Vec<Line>, Failure> {
    let mut lines = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 14 || lines.len() == MAX_DEVICES {
            return Err(INVALID);
        }
        let number = |i: usize| fields[i].parse::<u64>().map_err(|_| INVALID);
        let id = |i: usize| fields[i].parse::<u32>().map_err(|_| INVALID);
        let name = fields[2];
        // The name becomes a sysfs path component.
        if name.contains('/') || name.starts_with('.') {
            return Err(INVALID);
        }
        lines.push(Line {
            devno: (id(0)?, id(1)?),
            name: name.to_string(),
            counters: Counters {
                reads: number(3)?,
                read_sectors: number(5)?,
                writes: number(7)?,
                write_sectors: number(9)?,
                busy_ms: number(12)?,
            },
            in_flight: number(11)?,
        });
    }
    Ok(lines)
}

#[derive(Clone)]
struct Identity {
    kind: DiskKind,
    transport: Option<&'static str>,
    model: Option<String>,
    mapper: Option<String>,
    backing: Vec<String>,
}

struct Previous {
    devno: (u32, u32),
    /// Changes when a name is reused by another device
    sequence: Option<u64>,
    identity: Identity,
    identified_at: u64,
    counters: Counters,
    at: Stamp,
}

#[derive(Default)]
pub struct DiskSampler {
    previous: BTreeMap<String, Previous>,
}

impl DiskSampler {
    pub fn sample(
        &mut self,
        r: &Roots,
        mounts: Option<&MountTable>,
        probe: Probe<'_>,
        now: Stamp,
    ) -> Result<DiskReport, Failure> {
        let lines = read_small(&r.proc.join("diskstats"), READ_LIMIT).and_then(|t| parse(&t));
        let lines = lines.inspect_err(|_| self.previous.clear())?;
        let sysfs = mounts.map(|mounts| Sysfs { mounts, probe });
        let mut previous = std::mem::take(&mut self.previous);
        let mut devices = Vec::with_capacity(lines.len());
        for line in lines {
            let class = r.sys.join("class/block").join(&line.name);
            let dir = sysfs.and_then(|s| Some((s, s.resolve(&class).ok()?)));
            let sequence = dir
                .as_ref()
                .and_then(|(s, dir)| s.number(&dir.join("diskseq")).ok());
            let before = previous
                .remove(&line.name)
                .filter(|p| p.devno == line.devno && p.sequence == sequence);
            // A dm or md device can be renamed or rebuilt in place, and a
            // failed read is retried, so attributes are reused only for a while.
            let (identity, identified_at) = match &before {
                Some(p)
                    if p.identity.kind != DiskKind::Unknown && !due(Some(p.identified_at), now) =>
                {
                    (p.identity.clone(), p.identified_at)
                }
                _ => (identify(&line.name, dir.as_ref(), &r.sys), now.boot_ms),
            };
            let (rates, busy) = rates(before.as_ref(), line.counters, now);
            devices.push(DiskDevice {
                name: line.name.clone(),
                devno: line.devno,
                kind: identity.kind,
                transport: identity.transport,
                model: identity.model.clone(),
                mapper: identity.mapper.clone(),
                backing: identity.backing.clone(),
                in_flight: line.in_flight,
                rates,
                busy_percent: busy,
            });
            self.previous.insert(
                line.name,
                Previous {
                    devno: line.devno,
                    sequence,
                    identity,
                    identified_at,
                    counters: line.counters,
                    at: now,
                },
            );
        }
        let physical: Vec<_> = devices
            .iter()
            .filter(|d| d.kind == DiskKind::Physical)
            .map(|d| &d.rates)
            .collect();
        let count = physical.len();
        let total = if devices.iter().any(|d| d.kind == DiskKind::Unknown) {
            Observed::unavailable(SOURCE, reason::PARTIAL_DEVICES)
        } else {
            complete(&physical, SOURCE, now, |parts| {
                parts.iter().fold(DiskRates::default(), |a, b| DiskRates {
                    read_bps: a.read_bps + b.read_bps,
                    write_bps: a.write_bps + b.write_bps,
                    read_iops: a.read_iops + b.read_iops,
                    write_iops: a.write_iops + b.write_iops,
                })
            })
        };
        Ok(DiskReport {
            devices,
            total,
            physical: count,
        })
    }
}

fn rates(
    before: Option<&Previous>,
    now_counters: Counters,
    now: Stamp,
) -> (Observed<DiskRates>, Observed<f64>) {
    let pending = || (Observed::pending(SOURCE), Observed::pending(SOURCE));
    let Some((before, seconds)) =
        before.and_then(|p| Some((p.counters, interval_secs(p.at, now)?)))
    else {
        return pending();
    };
    let per_second = |new: u64, old: u64| new.checked_sub(old).map(|delta| delta as f64 / seconds);
    let (Some(read), Some(write), Some(reads), Some(writes)) = (
        per_second(now_counters.read_sectors, before.read_sectors),
        per_second(now_counters.write_sectors, before.write_sectors),
        per_second(now_counters.reads, before.reads),
        per_second(now_counters.writes, before.writes),
    ) else {
        // A counter went back: reset or wrap. Start again.
        return pending();
    };
    let rates = DiskRates {
        read_bps: read * SECTOR,
        write_bps: write * SECTOR,
        read_iops: reads,
        write_iops: writes,
    };
    let busy = match per_second(now_counters.busy_ms, before.busy_ms) {
        // ms of busy time per second, as a percentage
        Some(ms) if ms / 10.0 <= BUSY_TOLERANCE => {
            Observed::ok((ms / 10.0).min(100.0), SOURCE, now)
        }
        Some(_) => Observed::unavailable(SOURCE, reason::INVALID),
        None => Observed::pending(SOURCE),
    };
    (Observed::ok(rates, SOURCE, now), busy)
}

fn identify(name: &str, dir: Option<&(Sysfs<'_>, PathBuf)>, sys: &Path) -> Identity {
    let mut identity = Identity {
        kind: DiskKind::Unknown,
        transport: None,
        model: None,
        mapper: None,
        backing: Vec::new(),
    };
    let Some((sysfs, dir)) = dir else {
        return identity;
    };
    let Ok(path) = dir.strip_prefix(sys).map(|p| p.to_string_lossy()) else {
        return identity;
    };
    match sysfs.resolve(&dir.join("partition")) {
        Ok(_) => {
            identity.kind = DiskKind::Partition;
            return identity;
        }
        Err(Failure::Definite(reason::NOT_FOUND)) => {}
        Err(_) => return identity,
    }
    let prefixed = |prefix: &str| name.starts_with(prefix);
    identity.kind = if prefixed("loop") {
        DiskKind::Loop
    } else if prefixed("ram") || prefixed("zram") {
        DiskKind::Ram
    } else if prefixed("dm-") {
        DiskKind::DeviceMapper
    } else if prefixed("md") {
        DiskKind::Raid
    } else if prefixed("nbd")
        || prefixed("rbd")
        || prefixed("drbd")
        // iSCSI and NVMe over Fabrics look like ordinary disks otherwise.
        || path.contains("/session")
        || path.contains("virtual/nvme-fabrics")
    {
        DiskKind::Network
    } else if path.contains("virtual/nvme-subsystem") {
        // Native multipath head: local or fabric cannot be told from here.
        DiskKind::Unknown
    } else if path.starts_with("devices/virtual/") {
        DiskKind::Virtual
    } else {
        DiskKind::Physical
    };
    match identity.kind {
        DiskKind::Physical => {
            identity.transport = if path.contains("/usb") {
                Some("usb")
            } else if prefixed("nvme") {
                Some("nvme")
            } else if path.contains("/virtio") {
                Some("virtio")
            } else if path.contains("/ata") {
                Some("sata")
            } else {
                None
            };
            identity.model = sysfs
                .text(&dir.join("device/model"))
                .ok()
                .filter(|m| !m.is_empty());
        }
        DiskKind::DeviceMapper | DiskKind::Raid => {
            identity.mapper = sysfs.text(&dir.join("dm/name")).ok();
            identity.backing = sysfs
                .list(&dir.join("slaves"), 64)
                .unwrap_or_default()
                .iter()
                .map(|n| n.to_string_lossy().into_owned())
                .collect();
        }
        _ => {}
    }
    identity
}
