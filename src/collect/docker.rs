// src/collect/docker.rs
use super::{
    INVALID,
    http::{Api, Deadline, Endpoint, get},
    storage::{MountTable, Probe, resolve_local},
};
use crate::model::{Failure, reason};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// 一覧に残すコンテナ数の上限
pub const MAX_CONTAINERS: usize = 1_000;

/// 応答のうち、ここにある項目だけを取り出す
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Entry {
    id: String,
    names: Vec<String>,
    #[serde(default)]
    image: String,
    state: Option<String>,
    #[serde(default)]
    status: String,
    labels: Option<Labels>,
}

/// ほかのラベルは読み飛ばす
#[derive(Default, Deserialize)]
struct Labels {
    #[serde(rename = "com.docker.compose.project")]
    project: Option<String>,
    #[serde(rename = "com.docker.compose.service")]
    service: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Healthy,
    Unhealthy,
    Starting,
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    /// "running", "exited" and so on; empty if not reported
    pub state: String,
    /// Docker's own text, including the uptime
    pub status: String,
    pub health: Health,
    pub compose_project: Option<String>,
    pub compose_service: Option<String>,
}

#[derive(Debug, Default)]
pub struct ContainerList {
    /// Live containers first, then the others, each in Docker's order
    pub containers: Vec<Container>,
    pub truncated: bool,
    /// ID -> name of the containers the list without `all=1` would have returned
    pub names: BTreeMap<String, String>,
}

/// 環境変数の値。外へ出さないため、DebugもSerializeも実装しない
#[derive(Clone, Default)]
pub struct DockerSource {
    pub docker_host: Option<String>,
    pub runtime_dir: Option<String>,
}
/// 安全と確かめ、リンクを解決し終えたパスだけを返す
pub fn docker_endpoint(
    src: &DockerSource,
    mounts: &MountTable,
    probe: Probe<'_>,
) -> Result<Endpoint, Failure> {
    let candidates = match &src.docker_host {
        Some(host) => {
            let path = host
                .strip_prefix("unix://")
                .ok_or(Failure::Unsupported(reason::UNIX_ONLY))?;
            vec![PathBuf::from(path)]
        }
        None => src
            .runtime_dir
            .iter()
            .map(|dir| Path::new(dir).join("docker.sock"))
            .chain([PathBuf::from("/var/run/docker.sock")])
            .collect(),
    };
    let not_found = Failure::Definite(reason::NOT_FOUND);
    for path in candidates {
        match resolve_local(&path, mounts, probe) {
            Ok(resolved) => return Ok(Endpoint::Unix(resolved)),
            Err(e) if e == not_found => {}
            Err(e) => return Err(e),
        }
    }
    Err(not_found)
}
/// 状態の欄が無いか、`all=1`なしの一覧に載る状態
fn is_live(state: Option<&str>) -> bool {
    matches!(state, None | Some("running" | "paused" | "restarting"))
}

fn health(status: &str) -> Health {
    if status.ends_with("(healthy)") {
        Health::Healthy
    } else if status.ends_with("(unhealthy)") {
        Health::Unhealthy
    } else if status.ends_with("(health: starting)") {
        Health::Starting
    } else {
        Health::Unknown
    }
}

pub fn read_containers(ep: &Endpoint, deadline: &Deadline<'_>) -> Result<ContainerList, Failure> {
    let body = get(ep, Api::DockerContainers, deadline)?;
    let mut entries: Vec<Entry> = serde_json::from_slice(&body).map_err(|_| INVALID)?;
    entries.sort_by_key(|e| !is_live(e.state.as_deref()));
    let mut list = ContainerList::default();
    for e in entries {
        let first = e.names.first();
        let name = first.map(|n| n.strip_prefix('/').unwrap_or(n).to_owned());
        if let Some(name) = &name
            && is_live(e.state.as_deref())
        {
            list.names.insert(e.id.clone(), name.clone());
        }
        if list.containers.len() == MAX_CONTAINERS {
            list.truncated = true;
            continue;
        }
        let labels = e.labels.unwrap_or_default();
        list.containers.push(Container {
            name: name.unwrap_or_else(|| e.id.chars().take(12).collect()),
            id: e.id,
            image: e.image,
            state: e.state.unwrap_or_default(),
            health: health(&e.status),
            status: e.status,
            compose_project: labels.project,
            compose_service: labels.service,
        });
    }
    Ok(list)
}

/// コンテナID -> 名前(先頭の/を除く)
pub fn read_container_names(
    ep: &Endpoint,
    deadline: &Deadline<'_>,
) -> Result<BTreeMap<String, String>, Failure> {
    read_containers(ep, deadline).map(|list| list.names)
}
