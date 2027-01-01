//! Disk I/O, network I/O, PSI, sensors, power and CPU frequency.
//! Only statistics the kernel already holds are read. Nothing is written,
//! and no block device node or network socket is opened.

pub mod cpufreq;
pub mod disk;
pub mod net;
pub mod power;
pub mod psi;
pub mod sensors;

use super::{
    classify, read_small,
    storage::{MountTable, Probe, resolve_sysfs},
};
use crate::{
    clock::Stamp,
    model::{Failure, MAX_GAP_MS, Observed, Status, reason},
};
use std::{ffi::OsString, path::Path, path::PathBuf};

/// Static attributes are read again after this long.
const REFRESH_MS: u64 = 10_000;
const ATTRIBUTE_LIMIT: usize = 4096;

/// A rate needs two samples that are not too far apart. Suspend counts as a gap.
fn interval_secs(previous: Stamp, now: Stamp) -> Option<f64> {
    if now.boot_ms.checked_sub(previous.boot_ms)? > MAX_GAP_MS {
        return None;
    }
    let ms = now.monotonic_ms.checked_sub(previous.monotonic_ms)?;
    (1..=MAX_GAP_MS)
        .contains(&ms)
        .then_some(ms as f64 / 1_000.0)
}

fn due(at: Option<u64>, now: Stamp) -> bool {
    at.is_none_or(|at| now.boot_ms.saturating_sub(at) >= REFRESH_MS)
}

/// sysfs access that resolves every link and checks the mounts on the way.
#[derive(Clone, Copy)]
struct Sysfs<'a> {
    mounts: &'a MountTable,
    probe: Probe<'a>,
}

impl Sysfs<'_> {
    fn resolve(&self, path: &Path) -> Result<PathBuf, Failure> {
        resolve_sysfs(path, self.mounts, self.probe)
    }

    /// Trimmed content of one attribute
    fn text(&self, path: &Path) -> Result<String, Failure> {
        let text = read_small(&self.resolve(path)?, ATTRIBUTE_LIMIT)?;
        Ok(text.trim().to_string())
    }

    fn number<T: std::str::FromStr>(&self, path: &Path) -> Result<T, Failure> {
        self.text(path)?.parse().map_err(|_| super::INVALID)
    }

    /// Entry names of a directory, sorted. Too many entries is an error, not a truncation.
    fn list(&self, path: &Path, limit: usize) -> Result<Vec<OsString>, Failure> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(self.resolve(path)?).map_err(|e| classify(&e))? {
            if names.len() == limit {
                return Err(Failure::Definite(reason::INCOMPLETE));
            }
            names.push(entry.map_err(|e| classify(&e))?.file_name());
        }
        names.sort();
        Ok(names)
    }
}

/// Sum of several observations, only when every one of them was measured.
fn complete<T: Clone, U: Clone>(
    parts: &[&Observed<T>],
    source: &'static str,
    now: Stamp,
    sum: impl FnOnce(Vec<T>) -> U,
) -> Observed<U> {
    if parts.is_empty() {
        return Observed::unavailable(source, reason::NOT_REPORTED);
    }
    let values: Option<Vec<T>> = parts
        .iter()
        .map(|o| o.value.clone().filter(|_| o.status == Status::Ok))
        .collect();
    match values {
        Some(values) => Observed::ok(sum(values), source, now),
        None if parts
            .iter()
            .all(|o| matches!(o.status, Status::Ok | Status::Pending)) =>
        {
            Observed::pending(source)
        }
        None => {
            let why = parts
                .iter()
                .find(|o| !matches!(o.status, Status::Ok | Status::Pending))
                .and_then(|o| o.reason);
            Observed::unavailable(source, why.unwrap_or(reason::PARTIAL_DEVICES))
        }
    }
}
