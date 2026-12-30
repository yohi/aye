use super::{INVALID, Roots, classify, read_text};
use crate::{
    clock::Stamp,
    model::{Failure, Observed, reason},
};
use serde::Serialize;
use std::{io::ErrorKind, path::Path};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Gpu {
    pub name: String,
    pub usage_percent: Observed<f64>,
}

pub fn read_gpus(r: &Roots, now: Stamp) -> Result<Vec<Gpu>, Failure> {
    let no_gpu = Failure::Definite(reason::NO_GPU);
    let drm = r.sys.join("class/drm");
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
        .map(|(_, card)| read_gpu(&drm.join(card).join("device"), now))
        .collect())
}

const AMD: &str = "0x1002";

fn read_gpu(device: &Path, now: Stamp) -> Gpu {
    let vendor = read_text(&device.join("vendor")).ok();
    let vendor = vendor.as_deref().map(str::trim);
    let label = match vendor {
        Some("0x8086") => "Intel",
        Some(AMD) => "AMD",
        Some("0x10de") => "NVIDIA",
        Some(id) => id,
        None => "unknown",
    };
    let driver = read_text(&device.join("uevent")).ok().and_then(|text| {
        text.lines()
            .find_map(|l| l.strip_prefix("DRIVER="))
            .map(str::to_string)
    });
    let name = match driver {
        Some(driver) => format!("{label} ({driver})"),
        None => label.to_string(),
    };
    let usage = if vendor == Some(AMD) {
        read_busy(&device.join("gpu_busy_percent"))
    } else {
        Err(Failure::Unsupported(reason::NOT_SUPPORTED))
    };
    Gpu {
        name,
        usage_percent: Observed::from_result(usage, "sysfs", now),
    }
}

fn read_busy(path: &Path) -> Result<f64, Failure> {
    let text = read_text(path).map_err(|e| match e {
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
