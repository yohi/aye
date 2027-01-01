use super::{INVALID, Roots, classify};
use crate::{
    clock::Stamp,
    model::{Failure, Observed, reason},
};
use serde::Serialize;
use std::{
    collections::HashSet,
    ffi::OsString,
    os::unix::ffi::OsStringExt,
    path::{Component, Path, PathBuf},
};

const SOURCE: &str = "statvfs";
const MAX_LINKS: u32 = 40;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DiskUsage {
    pub total: u64,
    pub used: u64,
    pub percent: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Filesystem {
    pub mount: String,
    pub fs_type: String,
    pub usage: Observed<DiskUsage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MountKind {
    Local,
    Tmpfs,
    Remote,
    /// 一覧には載せるが、安全とは確かめられないため触れない
    Unverified,
    Hidden,
}

#[derive(Clone, Debug)]
pub struct Mount {
    pub id: u64,
    pub path: PathBuf,
    pub fs_type: String,
    pub kind: MountKind,
    pub device: String,
}

#[derive(Clone, Debug, Default)]
pub struct MountTable {
    pub mounts: Vec<Mount>,
    /// Noneは確認できなかったことを表す
    pub proc_hides_pids: Option<bool>,
}

impl MountTable {
    pub fn read(r: &Roots) -> Result<Self, Failure> {
        let bytes = std::fs::read(r.proc.join("self/mountinfo")).map_err(|e| classify(&e))?;
        let mut table = Self::default();
        for line in bytes.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            let fields: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
            // 6項目の後に任意項目が並び、"-"の後に種類、元、オプションが続く
            let sep = fields
                .iter()
                .skip(6)
                .position(|f| *f == b"-")
                .ok_or(INVALID)?
                + 6;
            let (Some(fs_type), Some(super_options)) = (fields.get(sep + 1), fields.get(sep + 3))
            else {
                return Err(INVALID);
            };
            let path = PathBuf::from(OsString::from_vec(unescape(fields[4])));
            let fs_type = String::from_utf8_lossy(fs_type).into_owned();
            if path == Path::new("/proc") {
                // 重なっている場合は後の行が上にある
                table.proc_hides_pids = Some(hides_pids(fields[5]) || hides_pids(super_options));
            }
            table.mounts.push(Mount {
                id: std::str::from_utf8(fields[0])
                    .map_err(|_| INVALID)?
                    .parse()
                    .map_err(|_| INVALID)?,
                path,
                kind: kind_of(&fs_type),
                fs_type,
                device: String::from_utf8_lossy(fields[2]).into_owned(),
            });
        }
        Ok(table)
    }

    /// pathに至るマウントがすべてLocalかTmpfsならtrue。ファイルには触れない
    pub fn is_safe(&self, path: &Path) -> bool {
        self.all_on_path(path, is_local)
    }

    /// A pinned fd must still be on the visible, approved mount at this path.
    pub(super) fn verified_mount(&self, path: &Path, id: u64) -> Option<&Path> {
        if !self.is_safe(path) {
            return None;
        }
        let nearest = self
            .mounts
            .iter()
            .filter(|m| path.starts_with(&m.path))
            .max_by_key(|m| m.path.as_os_str().len())?;
        (nearest.id == id).then_some(nearest.path.as_path())
    }

    /// sysfsの中を読む収集用。is_safeの条件に加えて、sysfsのマウントだけを通す
    fn is_safe_for_sysfs(&self, path: &Path) -> bool {
        self.all_on_path(path, |m| is_local(m) || m.fs_type == "sysfs")
    }

    fn all_on_path(&self, path: &Path, allowed: impl Fn(&Mount) -> bool) -> bool {
        // ".."は字面では行き先が分からないため、安全とみなさない
        if path.components().any(|c| c == Component::ParentDir) {
            return false;
        }
        let mut on_path = self
            .mounts
            .iter()
            .filter(|m| path.starts_with(&m.path))
            .peekable();
        on_path.peek().is_some() && on_path.all(allowed)
    }
}

fn is_local(m: &Mount) -> bool {
    matches!(m.kind, MountKind::Local | MountKind::Tmpfs)
}

/// リンクならSome(リンク先)、それ以外の実体ならNone
pub type Probe<'a> = &'a dyn Fn(&Path) -> std::io::Result<Option<PathBuf>>;

/// 本番用のProbe。symlink_metadataとread_linkを使い、リンクはたどらない
pub fn probe_link(path: &Path) -> std::io::Result<Option<PathBuf>> {
    if std::fs::symlink_metadata(path)?.is_symlink() {
        std::fs::read_link(path).map(Some)
    } else {
        Ok(None)
    }
}

/// リンクを1段ずつ解決し、リンクを含まない絶対パスを返す
pub fn resolve_local(
    path: &Path,
    mounts: &MountTable,
    probe: Probe<'_>,
) -> Result<PathBuf, Failure> {
    resolve(path, &|p| mounts.is_safe(p), probe)
}

/// resolve_localと同じ手順で、sysfsも通す
pub fn resolve_sysfs(
    path: &Path,
    mounts: &MountTable,
    probe: Probe<'_>,
) -> Result<PathBuf, Failure> {
    resolve(path, &|p| mounts.is_safe_for_sysfs(p), probe)
}

fn resolve(
    path: &Path,
    is_safe: &dyn Fn(&Path) -> bool,
    probe: Probe<'_>,
) -> Result<PathBuf, Failure> {
    const UNVERIFIED: Failure = Failure::Definite(reason::UNVERIFIED);
    if !path.is_absolute() {
        return Err(UNVERIFIED);
    }
    let mut pending = path.to_path_buf();
    let mut links = 0;
    'restart: loop {
        let mut resolved = PathBuf::from("/");
        let mut rest = pending.components();
        while let Some(component) = rest.next() {
            match component {
                Component::ParentDir => {
                    resolved.pop();
                }
                Component::Normal(name) => {
                    let next = resolved.join(name);
                    if !is_safe(&next) {
                        return Err(UNVERIFIED);
                    }
                    let Some(target) = probe(&next).map_err(|e| classify(&e))? else {
                        resolved = next;
                        continue;
                    };
                    links += 1;
                    if links > MAX_LINKS {
                        return Err(UNVERIFIED);
                    }
                    // 絶対パスのリンク先は、joinで起点を置き換える
                    let mut joined = resolved.join(target);
                    joined.extend(rest);
                    pending = joined;
                    continue 'restart;
                }
                _ => {}
            }
        }
        return if is_safe(&resolved) {
            Ok(resolved)
        } else {
            Err(UNVERIFIED)
        };
    }
}

pub fn statvfs(path: &Path) -> Result<DiskUsage, Failure> {
    let s = rustix::fs::statvfs(path).map_err(|e| classify(&e.into()))?;
    let bytes = |blocks: u64| blocks.saturating_mul(s.f_frsize);
    let used = bytes(s.f_blocks.saturating_sub(s.f_bfree));
    // dfと同じく、予約領域を除いた割合にする
    let usable = used.saturating_add(bytes(s.f_bavail));
    if usable == 0 {
        return Err(INVALID);
    }
    Ok(DiskUsage {
        total: bytes(s.f_blocks),
        used,
        percent: used as f64 / usable as f64 * 100.0,
    })
}

/// measureは安全なLocalにだけ呼ぶ。本番ではstatvfsを渡す
pub fn read_filesystems(
    t: &MountTable,
    now: Stamp,
    measure: &dyn Fn(&Path) -> Result<DiskUsage, Failure>,
) -> Vec<Filesystem> {
    let mut devices = HashSet::new();
    t.mounts
        .iter()
        .filter(|m| m.kind != MountKind::Hidden && m.kind != MountKind::Tmpfs)
        .filter(|m| devices.insert(m.device.as_str()))
        .map(|m| Filesystem {
            mount: m.path.to_string_lossy().into_owned(),
            fs_type: m.fs_type.clone(),
            usage: if m.kind == MountKind::Local && t.is_safe(&m.path) {
                Observed::from_result(measure(&m.path), SOURCE, now)
            } else if m.kind == MountKind::Remote {
                Observed::unsupported(SOURCE, reason::REMOTE)
            } else {
                // リモートとは限らない。fuseblkや、automountの下のローカルディスクなど
                Observed::unsupported(SOURCE, reason::UNVERIFIED)
            },
        })
        .collect()
}

fn kind_of(fs_type: &str) -> MountKind {
    match fs_type {
        "ext2" | "ext3" | "ext4" | "xfs" | "btrfs" | "zfs" | "f2fs" | "vfat" | "exfat" | "ntfs"
        | "ntfs3" => MountKind::Local,
        // 実体は任意のFUSEプログラムで、通信しないことを確かめられない
        "fuseblk" => MountKind::Unverified,
        "tmpfs" => MountKind::Tmpfs,
        "nfs" | "nfs4" | "cifs" | "smb3" | "ceph" | "9p" | "fuse.sshfs" => MountKind::Remote,
        _ => MountKind::Hidden,
    }
}

fn hides_pids(options: &[u8]) -> bool {
    options
        .split(|&b| b == b',')
        .filter_map(|o| o.strip_prefix(b"hidepid="))
        .any(|v| v != b"0" && v != b"off")
}

/// mountinfoの`\040`のような8進表記を元のバイトに戻す
fn unescape(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut rest = field;
    while let Some((&first, tail)) = rest.split_first() {
        match (first, tail) {
            (
                b'\\',
                [
                    a @ b'0'..=b'3',
                    b @ b'0'..=b'7',
                    c @ b'0'..=b'7',
                    after @ ..,
                ],
            ) => {
                out.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
                rest = after;
            }
            _ => {
                out.push(first);
                rest = tail;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_mount_rejects_a_hidden_mount_at_the_visible_mount_path() {
        let table = MountTable {
            mounts: vec![
                Mount {
                    id: 10,
                    path: PathBuf::from("/work"),
                    fs_type: "ext4".into(),
                    kind: MountKind::Local,
                    device: "/dev/old".into(),
                },
                Mount {
                    id: 11,
                    path: PathBuf::from("/work"),
                    fs_type: "ext4".into(),
                    kind: MountKind::Local,
                    device: "/dev/new".into(),
                },
            ],
            proc_hides_pids: None,
        };

        assert_eq!(table.verified_mount(Path::new("/work/project"), 10), None);
        assert_eq!(
            table.verified_mount(Path::new("/work/project"), 11),
            Some(Path::new("/work"))
        );
    }
}
