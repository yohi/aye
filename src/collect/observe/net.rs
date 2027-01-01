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

const SOURCE: &str = "proc/net/dev";
const READ_LIMIT: usize = 256 * 1024;
const MAX_INTERFACES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetKind {
    Physical,
    Loopback,
    Bridge,
    Veth,
    Tunnel,
    Vlan,
    Bond,
    Virtual,
    Unknown,
}

impl NetKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Physical => "physical",
            Self::Loopback => "loopback",
            Self::Bridge => "bridge",
            Self::Veth => "veth",
            Self::Tunnel => "tunnel",
            Self::Vlan => "vlan",
            Self::Bond => "bond",
            Self::Virtual => "virtual",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetRates {
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub rx_pps: f64,
    pub tx_pps: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NetInterface {
    pub name: String,
    pub ifindex: Option<u32>,
    pub kind: NetKind,
    pub wireless: bool,
    pub state: Option<String>,
    pub mtu: Option<u32>,
    pub speed_mbps: Option<u32>,
    pub duplex: Option<String>,
    pub rates: Observed<NetRates>,
    /// Totals since the interface was created
    pub rx_errors: u64,
    pub rx_drops: u64,
    pub tx_errors: u64,
    pub tx_drops: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NetReport {
    pub interfaces: Vec<NetInterface>,
    /// Interfaces backed by a device. Not the same thing as internet traffic.
    pub physical: Observed<NetRates>,
    /// Loopback excluded. Layers overlap (bridge over veth), so this can count
    /// one packet more than once and is never added to `physical`.
    pub virtual_total: Observed<NetRates>,
}

struct Line {
    name: String,
    fields: [u64; 16],
}

fn parse(text: &str) -> Result<Vec<Line>, Failure> {
    let mut lines = Vec::new();
    // two header lines
    for line in text.lines().skip(2) {
        let (name, rest) = line.split_once(':').ok_or(INVALID)?;
        let name = name.trim();
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err(INVALID);
        }
        let mut numbers = rest.split_whitespace();
        let mut fields = [0; 16];
        for field in &mut fields {
            *field = numbers.next().and_then(|n| n.parse().ok()).ok_or(INVALID)?;
        }
        if lines.len() == MAX_INTERFACES {
            return Err(INVALID);
        }
        lines.push(Line {
            name: name.to_string(),
            fields,
        });
    }
    Ok(lines)
}

struct Previous {
    /// Attributes that rarely change, and when they were read
    described: NetInterface,
    described_at: u64,
    ifindex: Option<u32>,
    fields: [u64; 16],
    at: Stamp,
}

#[derive(Default)]
pub struct NetSampler {
    previous: BTreeMap<String, Previous>,
}

impl NetSampler {
    pub fn sample(
        &mut self,
        r: &Roots,
        mounts: Option<&MountTable>,
        probe: Probe<'_>,
        now: Stamp,
    ) -> Result<NetReport, Failure> {
        let lines = read_small(&r.proc.join("net/dev"), READ_LIMIT).and_then(|t| parse(&t));
        let lines = lines.inspect_err(|_| self.previous.clear())?;
        let sysfs = mounts.map(|mounts| Sysfs { mounts, probe });
        let mut previous = std::mem::take(&mut self.previous);
        let mut interfaces = Vec::with_capacity(lines.len());
        for line in lines {
            // Identity and link state are read every time; the rest is reused.
            let dir = sysfs.and_then(|s| {
                Some((
                    s,
                    s.resolve(&r.sys.join("class/net").join(&line.name)).ok()?,
                ))
            });
            let ifindex = dir
                .as_ref()
                .and_then(|(s, d)| s.number(&d.join("ifindex")).ok());
            let state = dir
                .as_ref()
                .and_then(|(s, d)| s.text(&d.join("operstate")).ok());
            let before = previous.remove(&line.name).filter(|p| p.ifindex == ifindex);
            let cached = before.as_ref().filter(|p| {
                !due(Some(p.described_at), now) && p.described.kind != NetKind::Unknown
            });
            let (mut interface, described_at) = match cached {
                Some(p) => (p.described.clone(), p.described_at),
                None => (
                    describe(&line.name, dir.as_ref(), &r.sys, state.as_deref()),
                    now.boot_ms,
                ),
            };
            let described = interface.clone();
            (interface.ifindex, interface.state) = (ifindex, state);
            if interface.state.as_deref() != Some("up") {
                (interface.speed_mbps, interface.duplex) = (None, None);
            }
            interface.rates = rates(before.as_ref(), line.fields, now);
            let [
                _,
                _,
                rx_errors,
                rx_drops,
                ..,
                tx_errors,
                tx_drops,
                _,
                _,
                _,
                _,
            ] = line.fields;
            (interface.rx_errors, interface.rx_drops) = (rx_errors, rx_drops);
            (interface.tx_errors, interface.tx_drops) = (tx_errors, tx_drops);
            self.previous.insert(
                line.name,
                Previous {
                    described,
                    described_at,
                    ifindex,
                    fields: line.fields,
                    at: now,
                },
            );
            interfaces.push(interface);
        }
        let unclassified = interfaces.iter().any(|i| i.kind == NetKind::Unknown);
        let total = |wanted: &dyn Fn(NetKind) -> bool| {
            let parts: Vec<_> = interfaces
                .iter()
                .filter(|i| wanted(i.kind))
                .map(|i| &i.rates)
                .collect();
            if unclassified {
                return Observed::unavailable(SOURCE, reason::PARTIAL_DEVICES);
            }
            complete(&parts, SOURCE, now, |parts| {
                parts.iter().fold(NetRates::default(), |a, b| NetRates {
                    rx_bps: a.rx_bps + b.rx_bps,
                    tx_bps: a.tx_bps + b.tx_bps,
                    rx_pps: a.rx_pps + b.rx_pps,
                    tx_pps: a.tx_pps + b.tx_pps,
                })
            })
        };
        let physical = total(&|k| k == NetKind::Physical);
        let virtual_total = total(&|k| !matches!(k, NetKind::Physical | NetKind::Loopback));
        Ok(NetReport {
            interfaces,
            physical,
            virtual_total,
        })
    }
}

/// Receive bytes and packets are fields 0 and 1, transmit 8 and 9.
fn rates(before: Option<&Previous>, fields: [u64; 16], now: Stamp) -> Observed<NetRates> {
    let computed = before.and_then(|p| {
        let seconds = interval_secs(p.at, now)?;
        let per_second = |i: usize| Some(fields[i].checked_sub(p.fields[i])? as f64 / seconds);
        Some(NetRates {
            rx_bps: per_second(0)?,
            rx_pps: per_second(1)?,
            tx_bps: per_second(8)?,
            tx_pps: per_second(9)?,
        })
    });
    computed.map_or_else(
        || Observed::pending(SOURCE),
        |v| Observed::ok(v, SOURCE, now),
    )
}

fn describe(
    name: &str,
    dir: Option<&(Sysfs<'_>, PathBuf)>,
    sys: &Path,
    state: Option<&str>,
) -> NetInterface {
    let mut interface = NetInterface {
        name: name.to_string(),
        ifindex: None,
        kind: NetKind::Unknown,
        wireless: false,
        state: None,
        mtu: None,
        speed_mbps: None,
        duplex: None,
        rates: Observed::pending(SOURCE),
        rx_errors: 0,
        rx_drops: 0,
        tx_errors: 0,
        tx_drops: 0,
    };
    // An interface of another network namespace has no entry here.
    let Some((sysfs, dir)) = dir else {
        return interface;
    };
    let ifindex: Option<u32> = sysfs.number(&dir.join("ifindex")).ok();
    interface.mtu = sysfs.number(&dir.join("mtu")).ok();
    let uevent = sysfs.text(&dir.join("uevent")).unwrap_or_default();
    let devtype = uevent.lines().find_map(|l| l.strip_prefix("DEVTYPE="));
    interface.wireless = devtype == Some("wlan");
    let device = sysfs.resolve(&dir.join("device"));
    let is_virtual = dir
        .strip_prefix(sys)
        .is_ok_and(|p| p.starts_with("devices/virtual"));
    let link = sysfs.number::<u32>(&dir.join("iflink")).ok();
    // ARPHRD_*: 772 loopback; tunnels 768, 769, 776, 778, 823 and 65534 (none)
    interface.kind = match (sysfs.number::<u32>(&dir.join("type")), devtype) {
        (Err(_), _) => NetKind::Unknown,
        (Ok(772), _) => NetKind::Loopback,
        (_, Some("bridge")) => NetKind::Bridge,
        (_, Some("vlan")) => NetKind::Vlan,
        (_, Some("bond")) => NetKind::Bond,
        (_, Some("wireguard")) => NetKind::Tunnel,
        (Ok(768 | 769 | 776 | 778 | 823 | 65534), _) => NetKind::Tunnel,
        _ if device.is_ok() => NetKind::Physical,
        _ if !matches!(device, Err(Failure::Definite(reason::NOT_FOUND))) => NetKind::Unknown,
        // sysfs has no veth marker, and ipvlan or gretap also name another
        // link, so the conventional name is required as well.
        (_, None)
            if is_virtual && name.starts_with("veth") && link.is_some() && link != ifindex =>
        {
            NetKind::Veth
        }
        _ if is_virtual => NetKind::Virtual,
        _ => NetKind::Unknown,
    };
    // Wireless and down links answer EINVAL or -1, so they are not asked.
    if interface.kind == NetKind::Physical && !interface.wireless && state == Some("up") {
        interface.speed_mbps = sysfs.number(&dir.join("speed")).ok();
        interface.duplex = sysfs
            .text(&dir.join("duplex"))
            .ok()
            .filter(|d| d != "unknown");
    }
    interface
}
