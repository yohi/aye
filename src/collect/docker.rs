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

/// 応答のうち、この2項目だけを取り出す
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Container {
    id: String,
    names: Vec<String>,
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
/// コンテナID -> 名前(先頭の/を除く)
pub fn read_container_names(
    ep: &Endpoint,
    deadline: &Deadline<'_>,
) -> Result<BTreeMap<String, String>, Failure> {
    let body = get(ep, Api::DockerContainers, deadline)?;
    let containers: Vec<Container> = serde_json::from_slice(&body).map_err(|_| INVALID)?;
    Ok(containers
        .into_iter()
        .filter_map(|c| {
            let name = c.names.first()?;
            let name = name.strip_prefix('/').unwrap_or(name).to_owned();
            Some((c.id, name))
        })
        .collect())
}
