use super::{
    INVALID, Roots, classify,
    storage::{MountTable, Probe, resolve_sysfs},
};
use crate::{
    clock::Stamp,
    model::{Failure, MAX_GAP_MS, Observed, reason},
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Gpu {
    pub name: String,
    pub usage_percent: Observed<f64>,
    #[serde(skip)]
    pub vendor: Option<String>,
    #[serde(skip)]
    pub model: Option<String>,
    #[serde(skip)]
    pub driver: Option<String>,
    #[serde(skip)]
    pub integration: String,
    #[serde(skip)]
    pub pci_address: Option<String>,
    #[serde(skip)]
    pub device_nodes: Vec<String>,
    #[serde(skip)]
    pub dedicated_memory_used: Observed<u64>,
    #[serde(skip)]
    pub dedicated_memory_total: Observed<u64>,
    #[serde(skip)]
    pub shared_memory_used: Observed<u64>,
    #[serde(skip)]
    pub shared_memory_total: Observed<u64>,
    #[serde(skip)]
    pub runtime_power_state: Observed<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Npu {
    pub name: String,
    pub driver: Option<String>,
    pub pci_address: Option<String>,
    pub usage_percent: Observed<f64>,
    /// Resident NPU buffer bytes; the ivpu driver does not publish a total.
    pub memory_bytes: Observed<u64>,
    pub runtime_power_state: Observed<String>,
}

#[derive(Default)]
pub struct NpuSampler {
    previous: BTreeMap<String, (u64, Stamp)>,
}

const MAX_ACCEL_CLASS_ENTRIES: usize = 64;
const MAX_NPU_DEVICES: usize = 16;

impl NpuSampler {
    fn observe(&mut self, key: &str, busy_us: u64, now: Stamp) -> Result<Option<f64>, Failure> {
        let previous = self.previous.insert(key.to_string(), (busy_us, now));
        let Some((last_busy, last_at)) = previous else {
            return Ok(None);
        };
        let Some(boot_elapsed_ms) = now.boot_ms.checked_sub(last_at.boot_ms) else {
            return Ok(None);
        };
        if boot_elapsed_ms > MAX_GAP_MS {
            return Ok(None);
        }
        let Some(elapsed_ms) = now.monotonic_ms.checked_sub(last_at.monotonic_ms) else {
            return Ok(None);
        };
        let Some(busy_delta) = busy_us.checked_sub(last_busy) else {
            return Ok(None);
        };
        if elapsed_ms == 0 || elapsed_ms > MAX_GAP_MS {
            return Ok(None);
        }
        let percent = busy_delta as f64 * 100.0 / (elapsed_ms as f64 * 1_000.0);
        if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
            return Err(INVALID);
        }
        Ok(Some(percent))
    }
}

/// Detect NPU devices through the verified sysfs mount. The ivpu busy-time
/// counter is a driver-maintained software counter and does not wake the NPU.
pub fn read_npus(
    r: &Roots,
    now: Stamp,
    counter_stamp: &mut impl FnMut() -> Stamp,
    mounts: &MountTable,
    probe: Probe<'_>,
    sampler: &mut NpuSampler,
) -> Result<Vec<Npu>, Failure> {
    let resolve = |path: &Path| resolve_sysfs(path, mounts, probe);
    let accel = match resolve(&r.sys.join("class/accel")) {
        Ok(path) => path,
        Err(Failure::Definite(reason::NOT_FOUND)) => {
            sampler.previous.clear();
            return Err(Failure::Definite(reason::NO_NPU));
        }
        Err(error) => return Err(error),
    };
    let entries = match std::fs::read_dir(&accel) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            sampler.previous.clear();
            return Err(Failure::Definite(reason::NO_NPU));
        }
        Err(error) => return Err(classify(&error)),
    };
    let names = accel_names(entries.map(|entry| {
        entry
            .map(|entry| entry.file_name())
            .map_err(|error| classify(&error))
    }))?;
    let mut result = Vec::with_capacity(names.len());
    let mut keys = std::collections::BTreeSet::new();
    let mut first_error = None;
    for name in names {
        let class_device = accel.join(name);
        let device = match resolve(&class_device.join("device")) {
            Ok(path) => path,
            Err(Failure::Definite(reason::NOT_FOUND)) => {
                first_error.get_or_insert(Failure::Definite(reason::INCOMPLETE));
                continue;
            }
            Err(error) => {
                first_error.get_or_insert(error);
                continue;
            }
        };
        let key = device.to_string_lossy().into_owned();
        match read_npu(&device, &resolve, now, counter_stamp, sampler) {
            Ok(npu) => {
                let identity = npu.pci_address.clone().unwrap_or(key);
                if keys.insert(identity) {
                    result.push(npu);
                    if result.len() > MAX_NPU_DEVICES {
                        return Err(INVALID);
                    }
                }
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    if result.is_empty() {
        sampler.previous.clear();
        return Err(Failure::Definite(reason::NO_NPU));
    }
    sampler.previous.retain(|key, _| keys.contains(key));
    Ok(result)
}

fn accel_names(
    entries: impl IntoIterator<Item = Result<std::ffi::OsString, Failure>>,
) -> Result<Vec<std::ffi::OsString>, Failure> {
    let mut names = Vec::new();
    for (index, entry) in entries.into_iter().enumerate() {
        if index >= MAX_ACCEL_CLASS_ENTRIES {
            return Err(Failure::Definite(reason::INCOMPLETE));
        }
        let name = entry?;
        if name.to_str().is_some_and(|name| {
            name.strip_prefix("accel")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        }) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn read_npu(
    device: &Path,
    resolve: &Resolve<'_>,
    now: Stamp,
    counter_stamp: &mut impl FnMut() -> Stamp,
    sampler: &mut NpuSampler,
) -> Result<Npu, Failure> {
    let read = |file: &str| resolve(&device.join(file)).and_then(|path| read_small(&path, 4096));
    let uevent = read("uevent")?;
    let driver = uevent
        .lines()
        .find_map(|line| line.strip_prefix("DRIVER="))
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let pci_address = uevent
        .lines()
        .find_map(|line| line.strip_prefix("PCI_SLOT_NAME="))
        .filter(|value| valid_pci_address(value))
        .map(str::to_string);
    let pci_id = uevent
        .lines()
        .find_map(|line| line.strip_prefix("PCI_ID="))
        .and_then(parse_pci_id);
    let vendor = pci_id.as_ref().map(|(vendor, _)| vendor.as_str());
    let model = pci_id.as_ref().map(|(_, model)| model.as_str());
    let name = match (vendor, model) {
        (Some("8086"), Some(model)) => format!("Intel NPU ({model})"),
        (Some(vendor), Some(model)) => format!("{vendor}:{model} NPU"),
        _ => "NPU".to_string(),
    };
    let key = pci_address
        .clone()
        .unwrap_or_else(|| device.to_string_lossy().into_owned());
    let usage_percent = if driver.as_deref() == Some("intel_vpu") {
        let counter = read("npu_busy_time_us")
            .map_err(unsupported_if_missing)
            .and_then(|text| parse_u64(&text));
        let counter_at = counter_stamp();
        match counter {
            Ok(busy) => match sampler.observe(&key, busy, counter_at) {
                Ok(Some(percent)) => Observed::ok(percent, "sysfs/ivpu", counter_at),
                Ok(None) => Observed::pending("sysfs/ivpu"),
                Err(error) => Observed::from_result(Err(error), "sysfs/ivpu", counter_at),
            },
            Err(error) => Observed::from_result(Err(error), "sysfs/ivpu", counter_at),
        }
    } else {
        Observed::unsupported("sysfs/ivpu", reason::NOT_SUPPORTED)
    };
    let memory = if driver.as_deref() == Some("intel_vpu") {
        read("npu_memory_utilization")
            .map_err(unsupported_if_missing)
            .and_then(|text| parse_u64(&text))
    } else {
        Err(Failure::Unsupported(reason::NOT_SUPPORTED))
    };
    let power_state = read("power/runtime_status").and_then(|text| {
        let state = text.trim();
        (!state.is_empty() && state.len() <= 32)
            .then(|| state.to_string())
            .ok_or(INVALID)
    });
    Ok(Npu {
        name,
        driver,
        pci_address,
        usage_percent,
        memory_bytes: Observed::from_result(memory, "sysfs/ivpu", now),
        runtime_power_state: Observed::from_result(power_state, "sysfs", now),
    })
}

fn read_small(path: &Path, limit: usize) -> Result<String, Failure> {
    let file = std::fs::File::open(path).map_err(|error| classify(&error))?;
    let mut bytes = Vec::with_capacity(limit.min(256));
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| classify(&error))?;
    if bytes.len() > limit {
        return Err(INVALID);
    }
    String::from_utf8(bytes).map_err(|_| INVALID)
}

fn parse_pci_id(value: &str) -> Option<(String, String)> {
    let (vendor, model) = value.split_once(':')?;
    let valid = |part: &str| part.len() == 4 && part.bytes().all(|byte| byte.is_ascii_hexdigit());
    (valid(vendor) && valid(model))
        .then(|| (vendor.to_ascii_uppercase(), model.to_ascii_uppercase()))
}

fn parse_u64(text: &str) -> Result<u64, Failure> {
    text.trim().parse().map_err(|_| INVALID)
}

fn unsupported_if_missing(error: Failure) -> Failure {
    match error {
        Failure::Definite(reason::NOT_FOUND) => Failure::Unsupported(reason::NOT_SUPPORTED),
        other => other,
    }
}

fn valid_pci_address(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 12
        && bytes[4] == b':'
        && bytes[7] == b':'
        && bytes[10] == b'.'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| [4, 7, 10].contains(&index) || byte.is_ascii_hexdigit())
}

/// sysfsでも、リンクを解決して安全と確かめた場所だけに触れる。probeは本番ではprobe_linkを渡す
pub fn read_gpus(
    r: &Roots,
    now: Stamp,
    mounts: &MountTable,
    probe: Probe<'_>,
) -> Result<Vec<Gpu>, Failure> {
    let no_gpu = Failure::Definite(reason::NO_GPU);
    let resolve = |path: &Path| resolve_sysfs(path, mounts, probe);
    let drm = match resolve(&r.sys.join("class/drm")) {
        Ok(drm) => drm,
        Err(Failure::Definite(reason::NOT_FOUND)) => return Err(no_gpu),
        Err(e) => return Err(e),
    };
    let entries = match std::fs::read_dir(&drm) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(no_gpu),
        Err(e) => return Err(classify(&e)),
    };
    let mut nodes = Vec::new();
    for entry in entries {
        let name = entry.map_err(|e| classify(&e))?.file_name();
        let Some(text) = name.to_str() else {
            continue;
        };
        // cardNのConnector (cardN-DP-1) は除き、render nodeも識別する。
        if let Some(number) = text
            .strip_prefix("card")
            .and_then(|suffix| suffix.parse::<u32>().ok())
        {
            nodes.push((0, number, name));
        } else if let Some(number) = text
            .strip_prefix("renderD")
            .and_then(|suffix| suffix.parse::<u32>().ok())
        {
            nodes.push((1, number, name));
        }
    }
    if nodes.is_empty() {
        return Err(no_gpu);
    }
    if nodes.len() > 32 {
        return Err(INVALID);
    }
    nodes.sort_by_key(|(kind, number, _)| (*kind, *number));
    let mut gpus = Vec::<Gpu>::new();
    let mut identities = BTreeMap::<String, usize>::new();
    for (_, _, node) in nodes {
        let device = drm.join(&node).join("device");
        let key = resolve(&device)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| device.to_string_lossy().into_owned());
        let node = node.to_string_lossy().into_owned();
        if let Some(index) = identities.get(&key) {
            gpus[*index].device_nodes.push(node);
            continue;
        }
        let mut gpu = read_gpu(&device, &resolve, now);
        if let Some(address) = &gpu.pci_address {
            if let Some(index) = identities.get(address) {
                gpus[*index].device_nodes.push(node);
                continue;
            }
            identities.insert(address.clone(), gpus.len());
        }
        gpu.device_nodes.push(node);
        identities.insert(key, gpus.len());
        gpus.push(gpu);
        if gpus.len() > 16 {
            return Err(INVALID);
        }
    }
    Ok(gpus)
}

const AMD: &str = "0x1002";

type Resolve<'a> = dyn Fn(&Path) -> Result<PathBuf, Failure> + 'a;

fn read_gpu(device: &Path, resolve: &Resolve<'_>, now: Stamp) -> Gpu {
    let read = |file: &str| resolve(&device.join(file)).and_then(|path| read_small(&path, 4096));
    let vendor = match read("vendor") {
        Ok(text) => vendor_id(text.trim()).map(Some),
        // PCIではないGPUにはvendorが無い
        Err(Failure::Definite(reason::NOT_FOUND)) => Ok(None),
        Err(e) => Err(e),
    };
    let label = match vendor.as_ref().ok().and_then(Option::as_deref) {
        Some("0x8086") => "Intel",
        Some(AMD) => "AMD",
        Some("0x10de") => "NVIDIA",
        Some(id) => id,
        None => "unknown",
    };
    let uevent = read("uevent").ok().unwrap_or_default();
    let driver = uevent
        .lines()
        .find_map(|line| line.strip_prefix("DRIVER="))
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let pci_address = uevent
        .lines()
        .find_map(|line| line.strip_prefix("PCI_SLOT_NAME="))
        .filter(|value| valid_pci_address(value))
        .map(str::to_string);
    let model = read("device")
        .ok()
        .map(|value| value.trim().to_ascii_uppercase())
        .filter(|value| {
            value.len() == 6
                && value.starts_with("0X")
                && value[2..].bytes().all(|byte| byte.is_ascii_hexdigit())
        });
    let name = match &driver {
        Some(driver) => format!("{label} ({driver})"),
        None => label.to_string(),
    };
    let usage = match &vendor {
        Ok(Some(id)) if id == AMD => read_busy(read("gpu_busy_percent")),
        Ok(_) => Err(Failure::Unsupported(reason::NOT_SUPPORTED)),
        // 識別できないのは、非対応とは別の失敗
        Err(e) => Err(*e),
    };
    let read_optional_metric = |file: &str| {
        read(file)
            .map_err(unsupported_if_missing)
            .and_then(|text| parse_u64(&text))
    };
    let dedicated_memory_used =
        Observed::from_result(read_optional_metric("mem_info_vram_used"), "sysfs", now);
    let dedicated_memory_total =
        Observed::from_result(read_optional_metric("mem_info_vram_total"), "sysfs", now);
    let shared_memory_used =
        Observed::from_result(read_optional_metric("mem_info_gtt_used"), "sysfs", now);
    let shared_memory_total =
        Observed::from_result(read_optional_metric("mem_info_gtt_total"), "sysfs", now);
    let runtime_power_state = Observed::from_result(
        read("power/runtime_status").and_then(|text| {
            let value = text.trim();
            (!value.is_empty() && value.len() <= 32)
                .then(|| value.to_string())
                .ok_or(INVALID)
        }),
        "sysfs",
        now,
    );
    Gpu {
        name,
        usage_percent: Observed::from_result(usage, "sysfs", now),
        vendor: vendor.ok().flatten(),
        model,
        driver,
        integration: "Unknown".into(),
        pci_address,
        device_nodes: Vec::new(),
        dedicated_memory_used,
        dedicated_memory_total,
        shared_memory_used,
        shared_memory_total,
        runtime_power_state,
    }
}

/// "0x"と16進4桁だけを受け付ける
fn vendor_id(text: &str) -> Result<String, Failure> {
    text.strip_prefix("0x")
        .filter(|d| d.len() == 4 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|_| text.to_string())
        .ok_or(INVALID)
}

fn read_busy(text: Result<String, Failure>) -> Result<f64, Failure> {
    let text = text.map_err(|e| match e {
        Failure::Definite(reason::NOT_FOUND) => Failure::Unsupported(reason::NOT_SUPPORTED),
        other => other,
    })?;
    text.trim()
        .parse::<u8>()
        .ok()
        .filter(|&v| v <= 100)
        .map(f64::from)
        .ok_or(INVALID)
}

#[cfg(test)]
mod tests {
    use super::accel_names;
    use crate::model::{Failure, reason};
    use std::ffi::OsString;

    #[test]
    fn accel_enumeration_ignores_unrelated_entries_without_truncating() {
        let entries = (0..17)
            .map(|index| Ok(OsString::from(format!("other-{index:02}"))))
            .chain([Ok(OsString::from("accel0"))]);

        assert_eq!(accel_names(entries).unwrap(), [OsString::from("accel0")]);
    }

    #[test]
    fn accel_enumeration_rejects_an_unbounded_directory() {
        let entries = (0..65).map(|index| Ok(OsString::from(format!("other-{index:02}"))));
        assert_eq!(
            accel_names(entries),
            Err(Failure::Definite(reason::INCOMPLETE))
        );
    }
}
