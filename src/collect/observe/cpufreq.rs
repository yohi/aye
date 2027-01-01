use super::{Sysfs, due};
use crate::{
    clock::Stamp,
    collect::{
        Roots,
        storage::{MountTable, Probe},
    },
    model::{Failure, Observed, reason},
};
use std::{collections::BTreeMap, path::PathBuf};

const MAX_ENTRIES: usize = 1100;

#[derive(Clone, Debug, PartialEq)]
pub struct FreqPolicy {
    pub id: u32,
    /// Online CPUs sharing this policy, as the kernel writes them
    pub cpus: String,
    /// kHz. The source tells a hardware-measured average (cpuinfo_avg_freq)
    /// from the driver's view (scaling_cur_freq), which may be only requested.
    pub current_khz: Observed<u64>,
    pub min_khz: Option<u64>,
    pub max_khz: Option<u64>,
    pub governor: Option<String>,
}

#[derive(Clone)]
struct Fixed {
    cpus: String,
    min_khz: Option<u64>,
    max_khz: Option<u64>,
    governor: Option<String>,
}

#[derive(Default)]
pub struct FreqSampler {
    policies: BTreeMap<u32, (PathBuf, Fixed)>,
    discovered_at: Option<u64>,
}

impl FreqSampler {
    pub fn sample(
        &mut self,
        r: &Roots,
        mounts: &MountTable,
        probe: Probe<'_>,
        now: Stamp,
    ) -> Result<Vec<FreqPolicy>, Failure> {
        let sysfs = Sysfs { mounts, probe };
        let missing = Failure::Unsupported(reason::NOT_REPORTED);
        if due(self.discovered_at, now) {
            let root = r.sys.join("devices/system/cpu/cpufreq");
            let names = match sysfs.list(&root, MAX_ENTRIES) {
                Ok(names) => names,
                Err(Failure::Definite(reason::NOT_FOUND)) => return Err(missing),
                Err(e) => return Err(e),
            };
            self.policies = names
                .iter()
                .filter_map(|name| {
                    let id: u32 = name.to_str()?.strip_prefix("policy")?.parse().ok()?;
                    let dir = root.join(name);
                    // empty when every CPU of the policy is offline
                    let cpus = sysfs.text(&dir.join("affected_cpus")).ok()?;
                    (!cpus.is_empty()).then(|| {
                        let fixed = Fixed {
                            cpus,
                            min_khz: sysfs.number(&dir.join("scaling_min_freq")).ok(),
                            max_khz: sysfs.number(&dir.join("scaling_max_freq")).ok(),
                            governor: sysfs.text(&dir.join("scaling_governor")).ok(),
                        };
                        (id, (dir, fixed))
                    })
                })
                .collect();
            self.discovered_at = Some(now.boot_ms);
        }
        if self.policies.is_empty() {
            return Err(missing);
        }
        Ok(self
            .policies
            .iter()
            .map(|(&id, (dir, fixed))| {
                let measured = sysfs.number(&dir.join("cpuinfo_avg_freq"));
                let (current, source) = match measured {
                    Ok(khz) => (Ok(khz), "cpuinfo_avg_freq"),
                    Err(_) => (
                        sysfs.number(&dir.join("scaling_cur_freq")),
                        "scaling_cur_freq",
                    ),
                };
                FreqPolicy {
                    id,
                    cpus: fixed.cpus.clone(),
                    current_khz: Observed::from_result(current, source, now),
                    min_khz: fixed.min_khz,
                    max_khz: fixed.max_khz,
                    governor: fixed.governor.clone(),
                }
            })
            .collect())
    }
}
