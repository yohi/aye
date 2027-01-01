//! hwmon temperatures, fans and GPU power.
//!
//! Only drivers known to answer from a register or a cache are polled. Reading
//! an nvme temperature issues a Get Log Page command, and mt76 Wi-Fi asks its
//! firmware, which can keep the device out of its low-power states.

use super::{Sysfs, due};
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
    ffi::OsString,
    path::{Path, PathBuf},
};

const SOURCE: &str = "sysfs/hwmon";
const MAX_CHIPS: usize = 64;
const MAX_FILES: usize = 512;
const MAX_SENSORS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TempRole {
    CpuPackage,
    CpuCore,
    Gpu,
    Board,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TempSensor {
    pub driver: String,
    /// Name of the parent device; the PCI address for a GPU
    pub device: String,
    pub label: Option<String>,
    pub role: TempRole,
    pub celsius: Observed<f64>,
    /// Thresholds the driver publishes
    pub high: Option<f64>,
    pub critical: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fan {
    pub driver: String,
    pub label: Option<String>,
    pub rpm: Observed<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GpuPower {
    pub device: String,
    pub driver: String,
    pub label: Option<String>,
    /// As reported for the GPU device; board or chip depends on the driver
    pub watts: Observed<f64>,
    pub average: bool,
    pub limit_watts: Option<f64>,
}

/// A chip that exists but is deliberately not read
#[derive(Clone, Debug, PartialEq)]
pub struct Skipped {
    pub driver: String,
    pub device: String,
    pub reason: &'static str,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Thermal {
    pub temps: Vec<TempSensor>,
    pub fans: Vec<Fan>,
    pub gpu_power: Vec<GpuPower>,
    pub skipped: Vec<Skipped>,
}

impl Thermal {
    /// The hottest package sensor. A core sensor never stands in for it.
    pub fn cpu_package(&self) -> Option<&TempSensor> {
        self.temps
            .iter()
            .filter(|t| t.role == TempRole::CpuPackage)
            .max_by(|a, b| {
                let value = |t: &TempSensor| t.celsius.value.unwrap_or(f64::MIN);
                value(a).total_cmp(&value(b))
            })
    }

    pub fn cpu_temperature(&self) -> Observed<f64> {
        self.cpu_package().map_or_else(
            || Observed::unavailable(SOURCE, reason::NOT_REPORTED),
            |t| t.celsius.clone(),
        )
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Cpu,
    Board,
    Gpu,
    Skip(&'static str),
}

fn classify_driver(driver: &str) -> Class {
    match driver {
        "coretemp" | "k10temp" | "zenpower" => Class::Cpu,
        "acpitz" | "acpi_fan" | "asus" | "it87" => Class::Board,
        d if d.starts_with("nct") => Class::Board,
        "amdgpu" | "i915" | "xe" | "nouveau" => Class::Gpu,
        "nvme" | "drivetemp" => Class::Skip(reason::POWER_SAVING),
        d if d.starts_with("mt7") || d.starts_with("iwlwifi") => Class::Skip(reason::POWER_SAVING),
        _ => Class::Skip(reason::UNVERIFIED),
    }
}

/// Labels and thresholds do not change, so they are read at discovery.
struct TempChannel {
    n: u32,
    label: Option<String>,
    high: Option<f64>,
    critical: Option<f64>,
}

struct Chip {
    /// The numbered entry under class/hwmon; the number can be reused
    entry: PathBuf,
    /// What the entry resolved to at discovery. Every read goes through it.
    dir: PathBuf,
    driver: String,
    device: String,
    class: Class,
    files: Vec<OsString>,
    temps: Vec<TempChannel>,
}

#[derive(Default)]
pub struct SensorSampler {
    chips: Vec<Chip>,
    discovered_at: Option<u64>,
    slow_at: Option<u64>,
    /// Last values of the sensors that are read at the slow interval
    held: Held,
}

/// Keyed by chip directory and channel number; labels may be missing or repeat.
#[derive(Default)]
struct Held {
    temps: BTreeMap<(PathBuf, u32), TempSensor>,
    fans: BTreeMap<(PathBuf, u32), Fan>,
}

impl SensorSampler {
    pub fn sample(
        &mut self,
        r: &Roots,
        mounts: &MountTable,
        probe: Probe<'_>,
        now: Stamp,
    ) -> Result<Thermal, Failure> {
        let sysfs = Sysfs { mounts, probe };
        let missing = Failure::Unsupported(reason::NOT_REPORTED);
        // Cached classes and file lists hold only for the device they came from.
        let replaced = self.chips.iter().any(|c| !unchanged(sysfs, c));
        if replaced || due(self.discovered_at, now) {
            match discover(sysfs, &r.sys.join("class/hwmon")) {
                Ok(chips) => self.chips = chips,
                Err(Failure::Definite(reason::NOT_FOUND)) => return Err(missing),
                Err(e) => return Err(e),
            }
            self.discovered_at = Some(now.boot_ms);
            self.slow_at = None;
            self.held = Held::default();
        }
        if self.chips.is_empty() {
            return Err(missing);
        }
        let slow = due(self.slow_at, now);
        if slow {
            self.slow_at = Some(now.boot_ms);
        }
        let mut thermal = Thermal::default();
        for chip in &self.chips {
            let skip = |reason| Skipped {
                driver: chip.driver.clone(),
                device: chip.device.clone(),
                reason,
            };
            match chip.class {
                Class::Skip(why) => thermal.skipped.push(skip(why)),
                Class::Gpu if !cannot_suspend(sysfs, &chip.dir) => {
                    thermal.skipped.push(skip(reason::POWER_SAVING));
                }
                _ => read_chip(sysfs, chip, slow, &mut self.held, now, &mut thermal),
            }
            if thermal.temps.len() > MAX_SENSORS || thermal.fans.len() > MAX_SENSORS {
                return Err(INVALID);
            }
        }
        Ok(thermal)
    }
}

fn discover(sysfs: Sysfs<'_>, class: &Path) -> Result<Vec<Chip>, Failure> {
    let mut chips = Vec::new();
    for entry in sysfs.list(class, MAX_CHIPS)? {
        let entry = class.join(entry);
        let Ok(dir) = sysfs.resolve(&entry) else {
            continue;
        };
        let Ok(driver) = sysfs.text(&dir.join("name")) else {
            continue;
        };
        let device = sysfs
            .resolve(&dir.join("device"))
            .ok()
            .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let class = classify_driver(&driver);
        let files = match class {
            Class::Skip(_) => Vec::new(),
            _ => sysfs.list(&dir, MAX_FILES).unwrap_or_default(),
        };
        let mut chip = Chip {
            entry,
            dir,
            driver,
            device,
            class,
            files,
            temps: Vec::new(),
        };
        chip.temps = channels(&chip, "temp", "_input")
            .into_iter()
            .map(|n| {
                let file = |suffix: &str| chip.dir.join(format!("temp{n}_{suffix}"));
                let threshold = |suffix| sysfs.number(&file(suffix)).and_then(celsius).ok();
                TempChannel {
                    n,
                    label: sysfs.text(&file("label")).ok().filter(|t| !t.is_empty()),
                    high: threshold("max"),
                    critical: threshold("crit"),
                }
            })
            .collect();
        chips.push(chip);
    }
    Ok(chips)
}

/// The same device under the same driver. Skipped chips are never read.
fn unchanged(sysfs: Sysfs<'_>, chip: &Chip) -> bool {
    matches!(chip.class, Class::Skip(_))
        || (sysfs.resolve(&chip.entry).is_ok_and(|dir| dir == chip.dir)
            && sysfs
                .text(&chip.dir.join("name"))
                .is_ok_and(|name| name == chip.driver))
}

/// Reading can only resume or hold a device that is allowed to suspend.
fn cannot_suspend(sysfs: Sysfs<'_>, dir: &Path) -> bool {
    let read = |file: &str| sysfs.text(&dir.join("device/power").join(file));
    read("control").is_ok_and(|v| v == "on")
        || read("runtime_status").is_ok_and(|v| v == "unsupported")
}

/// "temp12_input" with ("temp", "_input") gives 12
fn channel(file: &OsString, kind: &str, suffix: &str) -> Option<u32> {
    file.to_str()?
        .strip_prefix(kind)?
        .strip_suffix(suffix)?
        .parse()
        .ok()
}

fn channels(chip: &Chip, kind: &str, suffix: &str) -> Vec<u32> {
    let mut found: Vec<u32> = chip
        .files
        .iter()
        .filter_map(|f| channel(f, kind, suffix))
        .collect();
    found.sort_unstable();
    found
}

/// hwmon temperatures are millidegrees Celsius. Implausible values are not clamped.
fn celsius(raw: i64) -> Result<f64, Failure> {
    let value = raw as f64 / 1_000.0;
    (-40.0..=150.0)
        .contains(&value)
        .then_some(value)
        .ok_or(INVALID)
}

fn read_chip(
    sysfs: Sysfs<'_>,
    chip: &Chip,
    slow: bool,
    held: &mut Held,
    now: Stamp,
    out: &mut Thermal,
) {
    let path = |file: String| chip.dir.join(file);
    let text = |file: String| sysfs.text(&path(file)).ok().filter(|t| !t.is_empty());
    let has_tdie = chip
        .temps
        .iter()
        .any(|t| t.label.as_deref() == Some("Tdie"));
    for channel in &chip.temps {
        let (n, label) = (channel.n, channel.label.clone());
        let role = match (chip.class, chip.driver.as_str(), label.as_deref()) {
            (Class::Gpu, ..) => TempRole::Gpu,
            (Class::Board, ..) => TempRole::Board,
            (_, "coretemp", Some(l)) if l.starts_with("Package id ") => TempRole::CpuPackage,
            (_, "coretemp", Some(l)) if l.starts_with("Core ") => TempRole::CpuCore,
            (_, "k10temp" | "zenpower", Some("Tdie")) => TempRole::CpuPackage,
            (_, "k10temp" | "zenpower", Some("Tctl")) if !has_tdie => TempRole::CpuPackage,
            _ => TempRole::Other,
        };
        let key = (chip.dir.clone(), n);
        if role != TempRole::CpuPackage
            && !slow
            && let Some(previous) = held.temps.get(&key)
        {
            out.temps.push(previous.clone());
            continue;
        }
        let value = sysfs
            .number(&path(format!("temp{n}_input")))
            .and_then(celsius);
        let sensor = TempSensor {
            driver: chip.driver.clone(),
            device: chip.device.clone(),
            label,
            role,
            celsius: Observed::from_result(value, SOURCE, now),
            high: channel.high,
            critical: channel.critical,
        };
        held.temps.insert(key, sensor.clone());
        out.temps.push(sensor);
    }
    for n in channels(chip, "fan", "_input") {
        let key = (chip.dir.clone(), n);
        if !slow && let Some(previous) = held.fans.get(&key) {
            out.fans.push(previous.clone());
            continue;
        }
        let fan = Fan {
            driver: chip.driver.clone(),
            label: text(format!("fan{n}_label")),
            rpm: Observed::from_result(sysfs.number(&path(format!("fan{n}_input"))), SOURCE, now),
        };
        held.fans.insert(key, fan.clone());
        out.fans.push(fan);
    }
    if chip.class != Class::Gpu {
        return;
    }
    // microwatts
    let watts = |file: String| {
        sysfs
            .number::<u64>(&path(file))
            .map(|uw| uw as f64 / 1_000_000.0)
    };
    let average = channels(chip, "power", "_average");
    let instant = channels(chip, "power", "_input");
    for (numbers, suffix) in [(average, "average"), (instant, "input")] {
        for n in numbers {
            out.gpu_power.push(GpuPower {
                device: chip.device.clone(),
                driver: chip.driver.clone(),
                label: text(format!("power{n}_label")),
                watts: Observed::from_result(watts(format!("power{n}_{suffix}")), SOURCE, now),
                average: suffix == "average",
                limit_watts: watts(format!("power{n}_cap")).ok(),
            });
        }
    }
}
