//! Energy counters of the Linux powercap framework (Intel and AMD RAPL).
//! RAPL reports what the processor estimates for each domain; it is not the
//! power drawn by the whole computer.

use super::{Sysfs, complete, due, interval_secs};
use crate::{
    clock::Stamp,
    collect::{
        INVALID, Roots,
        storage::{MountTable, Probe},
    },
    model::{Failure, Observed, Status, reason},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const SOURCE: &str = "sysfs/powercap";
const MAX_ENTRIES: usize = 64;
const MAX_DOMAINS: usize = 32;
/// No domain draws this much, so a larger delta is not real consumption.
const MAX_WATTS: f64 = 2_000.0;
/// Name shown for a top-level zone whose own name could not be read
const UNIDENTIFIED: &str = "unknown";

#[derive(Clone, Debug, PartialEq)]
pub struct PowerDomain {
    /// e.g. intel-rapl:0:0
    pub id: String,
    /// e.g. package-0, core, uncore, dram, psys
    pub name: String,
    /// Domain that already includes this one
    pub parent: Option<String>,
    /// Average over the last interval
    pub watts: Observed<f64>,
    pub energy_joules: Option<f64>,
}

/// CPU package total. Subdomains are inside their package and psys covers
/// more than the CPU, so neither is added. An unidentified zone may be a
/// package, so it leaves the total unavailable.
pub fn package_power(domains: &[PowerDomain]) -> Observed<f64> {
    let packages: Vec<_> = domains
        .iter()
        .filter(|d| {
            d.parent.is_none() && (d.name.starts_with("package-") || d.name == UNIDENTIFIED)
        })
        .map(|d| &d.watts)
        .collect();
    // Every package has a reading but some are old: the total is as old as
    // the oldest of them.
    let measured: Option<Vec<f64>> = packages
        .iter()
        .map(|o| {
            o.value
                .filter(|_| matches!(o.status, Status::Ok | Status::Stale))
        })
        .collect();
    if let Some(watts) = measured
        && let Some(stale) = packages.iter().find(|o| o.status == Status::Stale)
        && let Some(oldest) = packages.iter().min_by_key(|o| o.observed_boot_ms)
    {
        return Observed {
            value: Some(watts.iter().sum()),
            reason: stale.reason,
            status: Status::Stale,
            ..(**oldest).clone()
        };
    }
    let now = Stamp {
        boot_ms: packages
            .iter()
            .filter_map(|o| o.observed_boot_ms)
            .min()
            .unwrap_or(0),
        unix_ms: packages
            .iter()
            .filter_map(|o| o.observed_at_ms)
            .min()
            .unwrap_or(0),
        monotonic_ms: 0,
    };
    complete(&packages, SOURCE, now, |watts| watts.iter().sum())
}

/// A zone's own name; an empty one identifies nothing
fn zone_name(sysfs: Sysfs<'_>, dir: &Path) -> Result<String, Failure> {
    sysfs
        .text(&dir.join("name"))
        .and_then(|n| if n.is_empty() { Err(INVALID) } else { Ok(n) })
}

struct Zone {
    id: String,
    dir: PathBuf,
    name: String,
    unidentified: Option<Failure>,
    max_uj: Option<u64>,
}

#[derive(Default)]
pub struct PowerSampler {
    zones: Vec<Zone>,
    discovered_at: Option<u64>,
    previous: BTreeMap<String, (u64, Stamp)>,
}

impl PowerSampler {
    pub fn sample(
        &mut self,
        r: &Roots,
        mounts: &MountTable,
        probe: Probe<'_>,
        now: Stamp,
    ) -> Result<Vec<PowerDomain>, Failure> {
        let sysfs = Sysfs { mounts, probe };
        let missing = Failure::Unsupported(reason::NOT_REPORTED);
        // An id can be registered again for another zone, so its cached name
        // and energy baseline hold only while the name stays the same.
        let renamed: Vec<String> = self
            .zones
            .iter()
            .filter(|z| {
                let cached = z.unidentified.map_or_else(|| Ok(z.name.clone()), Err);
                zone_name(sysfs, &z.dir) != cached
            })
            .map(|z| z.id.clone())
            .collect();
        if !renamed.is_empty() || due(self.discovered_at, now) {
            match discover(sysfs, r) {
                Ok(zones) => self.zones = zones,
                Err(Failure::Definite(reason::NOT_FOUND)) => return Err(missing),
                Err(e) => return Err(e),
            }
            self.discovered_at = Some(now.boot_ms);
            for id in &renamed {
                self.previous.remove(id);
            }
        }
        if self.zones.is_empty() {
            return Err(missing);
        }
        let mut domains = Vec::with_capacity(self.zones.len());
        for zone in &self.zones {
            let energy = match &zone.unidentified {
                Some(why) => Err(*why),
                None => sysfs.number::<u64>(&zone.dir.join("energy_uj")),
            };
            let watts = match energy {
                Ok(energy) => {
                    let before = self.previous.insert(zone.id.clone(), (energy, now));
                    match watts(before, energy, zone.max_uj, now) {
                        Some(Ok(w)) => Observed::ok(w, SOURCE, now),
                        Some(Err(e)) => Observed::from_result(Err(e), SOURCE, now),
                        None => Observed::pending(SOURCE),
                    }
                }
                Err(e) => {
                    self.previous.remove(&zone.id);
                    Observed::from_result(Err(e), SOURCE, now)
                }
            };
            domains.push(PowerDomain {
                id: zone.id.clone(),
                name: zone.name.clone(),
                parent: (zone.id.matches(':').count() > 1)
                    .then(|| zone.id.rsplit_once(':').map(|(p, _)| p.to_string()))
                    .flatten(),
                watts,
                energy_joules: energy.ok().map(|uj| uj as f64 / 1_000_000.0),
            });
        }
        Ok(domains)
    }
}

fn watts(
    before: Option<(u64, Stamp)>,
    energy: u64,
    max: Option<u64>,
    now: Stamp,
) -> Option<Result<f64, Failure>> {
    let (old, at) = before?;
    let seconds = interval_secs(at, now)?;
    let limit_uj = MAX_WATTS * 1_000_000.0 * seconds;
    let delta = match energy.checked_sub(old) {
        Some(delta) => delta,
        None => {
            // A wrap starts near the top and lands near zero. Anything else is
            // a reset, and the interval is not measured.
            let max = max?;
            let room = max.checked_sub(old)?;
            if room as f64 > limit_uj || energy as f64 > limit_uj {
                return None;
            }
            room.checked_add(energy)?
        }
    };
    Some(if delta as f64 > limit_uj {
        Err(INVALID)
    } else {
        Ok(delta as f64 / 1_000_000.0 / seconds)
    })
}

fn discover(sysfs: Sysfs<'_>, r: &Roots) -> Result<Vec<Zone>, Failure> {
    let class = r.sys.join("class/powercap");
    let mut zones = Vec::new();
    for entry in sysfs.list(&class, MAX_ENTRIES)? {
        let Some(id) = entry.to_str().filter(|n| n.contains(':')) else {
            continue;
        };
        let dir = class.join(id);
        let (name, unidentified) = match zone_name(sysfs, &dir) {
            Ok(name) => (name, None),
            // A subzone is inside its parent and is never added to the total.
            Err(_) if id.matches(':').count() > 1 => continue,
            Err(why) => (UNIDENTIFIED.to_string(), Some(why)),
        };
        if zones.len() == MAX_DOMAINS {
            return Err(Failure::Definite(reason::INCOMPLETE));
        }
        zones.push(Zone {
            id: id.to_string(),
            max_uj: sysfs.number(&dir.join("max_energy_range_uj")).ok(),
            dir,
            name,
            unidentified,
        });
    }
    // The MMIO interface reports the same package a second time.
    let names: Vec<String> = zones
        .iter()
        .filter(|z| !z.id.starts_with("intel-rapl-mmio"))
        .map(|z| z.name.clone())
        .collect();
    // Without a name, a zone cannot be shown to be a copy.
    zones.retain(|z| {
        !z.id.starts_with("intel-rapl-mmio") || z.unidentified.is_some() || !names.contains(&z.name)
    });
    Ok(zones)
}
