// src/collect/ollama.rs
use super::{
    INVALID,
    http::{Api, Deadline, Endpoint, get},
};
use crate::{
    clock::Stamp,
    model::{Failure, Observed, reason},
};
use chrono::{DateTime, Datelike, FixedOffset};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

const SOURCE: &str = "ollama";
const DEFAULT_PORT: u16 = 11434;
const DEFAULT_ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Cpu,
    Gpu,
    Mixed { gpu_percent: u8 },
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LoadedModel {
    pub name: String,
    pub quantization: Observed<String>,
    pub context_length: Observed<u64>,
    pub size_bytes: Observed<u64>,
    pub vram_bytes: Observed<u64>,
    pub placement: Observed<Placement>,
    /// TUI-only metadata from /api/ps. Keep the v1 CLI JSON shape.
    #[serde(skip)]
    pub expires_at: Observed<DateTime<FixedOffset>>,
    /// 常にUnknown
    pub activity: Observed<String>,
}
pub fn ollama_endpoint(ollama_host: Option<&str>) -> Endpoint {
    ollama_host
        .and_then(loopback_addr)
        .map_or_else(|| Endpoint::Tcp(DEFAULT_ADDR), Endpoint::Tcp)
}
pub fn read_loaded_models(
    ep: &Endpoint,
    deadline: &Deadline<'_>,
    now: Stamp,
) -> Result<Vec<LoadedModel>, Failure> {
    let body = get(ep, Api::OllamaPs, deadline)?;
    let response: PsResponse = serde_json::from_slice(&body).map_err(|_| INVALID)?;
    Ok(response
        .models
        .into_iter()
        .map(|m| m.observe(now))
        .collect())
}

/// modelsが無い応答は、空一覧とせず失敗にする
#[derive(Deserialize)]
struct PsResponse {
    models: Vec<PsModel>,
}

#[derive(Deserialize)]
struct PsModel {
    name: String,
    size: Option<u64>,
    size_vram: Option<u64>,
    context_length: Option<u64>,
    // A malformed optional timestamp must not invalidate the loaded model list.
    expires_at: Option<serde_json::Value>,
    details: Option<PsDetails>,
}

#[derive(Deserialize)]
struct PsDetails {
    quantization_level: Option<String>,
}

impl PsModel {
    fn observe(self, now: Stamp) -> LoadedModel {
        let placement = match (self.size, self.size_vram) {
            (Some(size), Some(vram)) if size > 0 => Some(placement(size, vram)),
            _ => None,
        };
        let quantization = self
            .details
            .and_then(|d| d.quantization_level)
            .filter(|q| !q.is_empty());
        LoadedModel {
            name: self.name,
            quantization: reported(quantization, now),
            context_length: reported(self.context_length, now),
            size_bytes: reported(self.size, now),
            vram_bytes: reported(self.size_vram, now),
            placement: reported(placement, now),
            expires_at: self.expires_at.as_ref().map_or_else(
                || reported(None, now),
                |value| {
                    let Some(date) = value
                        .as_str()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    else {
                        return Observed::unavailable(SOURCE, reason::INVALID);
                    };
                    // Ollama may return Go's zero time before an expiry is scheduled.
                    reported((date.year() > 1).then_some(date), now)
                },
            ),
            activity: Observed::unknown(SOURCE, reason::NOT_OBSERVABLE),
        }
    }
}

fn reported<T: Clone>(value: Option<T>, now: Stamp) -> Observed<T> {
    let missing = Failure::Definite(reason::NOT_REPORTED);
    Observed::from_result(value.ok_or(missing), SOURCE, now)
}

/// sizeは0より大きいこと
fn placement(size: u64, vram: u64) -> Placement {
    if vram == 0 {
        Placement::Cpu
    } else if vram >= size {
        Placement::Gpu
    } else {
        // vram < sizeなので100未満になる
        let gpu_percent = (u128::from(vram) * 100 / u128::from(size)) as u8;
        Placement::Mixed { gpu_percent }
    }
}

/// ループバックと分かる値だけを返す。名前解決はしない
fn loopback_addr(host: &str) -> Option<SocketAddr> {
    let host = host.strip_prefix("http://").unwrap_or(host);
    let host = host.trim_end_matches('/');
    let host = match host.strip_prefix("localhost") {
        Some(rest) if rest.is_empty() || rest.starts_with(':') => format!("127.0.0.1{rest}"),
        _ => host.to_owned(),
    };
    let addr = host.parse::<SocketAddr>().ok().or_else(|| {
        // ポートの省略
        let ip = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            Some(v6) => IpAddr::V6(v6.parse::<Ipv6Addr>().ok()?),
            None => host.parse().ok()?,
        };
        Some(SocketAddr::new(ip, DEFAULT_PORT))
    })?;
    addr.ip().is_loopback().then_some(addr)
}
