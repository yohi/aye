use super::{
    INVALID, Roots, classify, read_text,
    storage::{MountTable, Probe, resolve_sysfs},
};
use crate::{
    clock::Stamp,
    model::{Failure, Observed, reason},
};
use serde::Serialize;
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Gpu {
    pub name: String,
    pub usage_percent: Observed<f64>,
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
    let mut cards = Vec::new();
    for entry in entries {
        let name = entry.map_err(|e| classify(&e))?.file_name();
        // card0-DP-1のような出力端子は除く
        let number = name
            .to_str()
            .and_then(|n| n.strip_prefix("card"))
            .and_then(|n| n.parse::<u32>().ok());
        if let Some(number) = number {
            cards.push((number, name));
        }
    }
    if cards.is_empty() {
        return Err(no_gpu);
    }
    cards.sort();
    Ok(cards
        .into_iter()
        .map(|(_, card)| read_gpu(&drm.join(card).join("device"), &resolve, now))
        .collect())
}

const AMD: &str = "0x1002";

type Resolve<'a> = dyn Fn(&Path) -> Result<PathBuf, Failure> + 'a;

fn read_gpu(device: &Path, resolve: &Resolve<'_>, now: Stamp) -> Gpu {
    let read = |file: &str| resolve(&device.join(file)).and_then(|path| read_text(&path));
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
    let driver = read("uevent").ok().and_then(|text| {
        text.lines()
            .find_map(|l| l.strip_prefix("DRIVER="))
            .map(str::to_string)
    });
    let name = match driver {
        Some(driver) => format!("{label} ({driver})"),
        None => label.to_string(),
    };
    let usage = match &vendor {
        Ok(Some(id)) if id == AMD => read_busy(read("gpu_busy_percent")),
        Ok(_) => Err(Failure::Unsupported(reason::NOT_SUPPORTED)),
        // 識別できないのは、非対応とは別の失敗
        Err(e) => Err(*e),
    };
    Gpu {
        name,
        usage_percent: Observed::from_result(usage, "sysfs", now),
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
