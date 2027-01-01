use super::{INVALID, Roots, classify};
use crate::{
    clock::Stamp,
    model::{Failure, Observed, reason},
};
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::OsString,
    os::unix::ffi::OsStringExt,
    path::{Component, Path, PathBuf},
};

const SOURCE: &str = "statvfs";
const MAX_LINKS: u32 = 40;
const MAX_TMPFS: usize = 64;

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

#[derive(Clone, Debug, PartialEq)]
pub struct InodeUsage {
    pub total: u64,
    pub free: u64,
    /// Free to unprivileged users
    pub available: u64,
    pub used: u64,
    pub percent: f64,
}

/// What one statvfs call says. Capacity and inodes fail independently.
#[derive(Clone, Debug)]
pub struct Measurement {
    pub capacity: Result<DiskUsage, Failure>,
    pub inodes: Result<InodeUsage, Failure>,
}

/// A local or tmpfs mount, or one that is listed but never measured
#[derive(Clone, Debug, PartialEq)]
pub struct MountStat {
    /// major:minor
    pub device: String,
    pub mount: String,
    pub fs_type: String,
    /// The size of a tmpfs is a limit, not reserved memory
    pub is_tmpfs: bool,
    pub capacity: Observed<DiskUsage>,
    pub inodes: Observed<InodeUsage>,
}

#[derive(Debug, Default)]
pub struct MountScan {
    /// CLI JSON v1: local filesystems, without tmpfs
    pub filesystems: Vec<Filesystem>,
    /// The same entries plus visible tmpfs. Bind mounts of one device are
    /// merged into the first visible path.
    pub mounts: Vec<MountStat>,
    /// More tmpfs mounts exist than are listed
    pub truncated: bool,
    /// (device, mount) of every line of mountinfo, to tell an unmount apart
    pub present: BTreeSet<(String, String)>,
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
    pub parent_id: u64,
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
                parent_id: std::str::from_utf8(fields[1])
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
            .filter(|m| path.starts_with(&m.path) && self.is_visible(m))
            .max_by_key(|m| m.path.as_os_str().len())?;
        (nearest.id == id).then_some(nearest.path.as_path())
    }

    fn is_visible(&self, mount: &Mount) -> bool {
        let mut current = mount;
        let mut child_path = None;
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current.id) {
                return false;
            }
            if child_path != Some(current.path.as_path()) {
                let topmost = self
                    .mounts
                    .iter()
                    .rev()
                    .find(|candidate| candidate.path == current.path);
                if topmost.is_none_or(|topmost| topmost.id != current.id) {
                    return false;
                }
            }
            if current.parent_id == 0 {
                return true;
            }
            let Some(parent) = self
                .mounts
                .iter()
                .find(|candidate| candidate.id == current.parent_id)
            else {
                return current.path == Path::new("/");
            };
            let Some(current_index) = self
                .mounts
                .iter()
                .position(|candidate| candidate.id == current.id)
            else {
                return false;
            };
            if self.mounts.iter().skip(current_index + 1).any(|candidate| {
                candidate.parent_id == parent.id
                    && candidate.path != parent.path
                    && candidate.path.starts_with(&parent.path)
                    && current.path.starts_with(&candidate.path)
            }) {
                return false;
            }
            child_path = Some(current.path.as_path());
            current = parent;
        }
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
    measure(path)?.capacity
}

/// One statvfs call, for both capacity and inodes
pub fn measure(path: &Path) -> Result<Measurement, Failure> {
    let s = rustix::fs::statvfs(path).map_err(|e| classify(&e.into()))?;
    let bytes = |blocks: u64| blocks.saturating_mul(s.f_frsize);
    let used = bytes(s.f_blocks.saturating_sub(s.f_bfree));
    // dfと同じく、予約領域を除いた割合にする
    let usable = used.saturating_add(bytes(s.f_bavail));
    let capacity = if usable == 0 {
        Err(INVALID)
    } else {
        Ok(DiskUsage {
            total: bytes(s.f_blocks),
            used,
            percent: used as f64 / usable as f64 * 100.0,
        })
    };
    Ok(Measurement {
        capacity,
        inodes: inode_usage(s.f_files, s.f_ffree, s.f_favail),
    })
}

/// used = total - free, percent = used / (used + available)
pub fn inode_usage(total: u64, free: u64, available: u64) -> Result<InodeUsage, Failure> {
    // No inode count at all, as on btrfs or vfat
    if total == 0 {
        return Err(Failure::Unsupported(reason::NOT_REPORTED));
    }
    let used = total.checked_sub(free).ok_or(INVALID)?;
    let usable = used
        .checked_add(available)
        .filter(|&n| n > 0)
        .ok_or(INVALID)?;
    Ok(InodeUsage {
        total,
        free,
        available,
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
    let both = |path: &Path| {
        Ok(Measurement {
            capacity: measure(path),
            inodes: Err(Failure::Unsupported(reason::NOT_REPORTED)),
        })
    };
    scan_mounts(t, now, &both, false).filesystems
}

/// measure is only called for safe local and tmpfs mounts, once per path
pub fn read_mounts(
    t: &MountTable,
    now: Stamp,
    measure: &dyn Fn(&Path) -> Result<Measurement, Failure>,
) -> MountScan {
    scan_mounts(t, now, measure, true)
}

fn scan_mounts(
    t: &MountTable,
    now: Stamp,
    measure: &dyn Fn(&Path) -> Result<Measurement, Failure>,
    with_tmpfs: bool,
) -> MountScan {
    let mut cache: HashMap<&Path, Result<Measurement, Failure>> = HashMap::new();
    let mut observe = |m| observe_mount(t, m, now, measure, &mut cache);
    let mut scan = MountScan {
        present: t
            .mounts
            .iter()
            .map(|m| (m.device.clone(), m.path.to_string_lossy().into_owned()))
            .collect(),
        ..Default::default()
    };
    let mut devices = HashSet::new();
    for m in &t.mounts {
        if matches!(m.kind, MountKind::Hidden | MountKind::Tmpfs)
            || !devices.insert(m.device.as_str())
        {
            continue;
        }
        scan.filesystems.push(Filesystem {
            mount: m.path.to_string_lossy().into_owned(),
            fs_type: m.fs_type.clone(),
            usage: observe(m).capacity,
        });
    }
    let (mut devices, mut tmpfs) = (HashSet::new(), 0);
    for m in &t.mounts {
        let is_tmpfs = m.kind == MountKind::Tmpfs;
        // A covered mount cannot be measured through its path
        if m.kind == MountKind::Hidden
            || (is_tmpfs && (!with_tmpfs || !t.is_safe(&m.path)))
            || !t.is_visible(m)
            || !devices.insert(m.device.as_str())
        {
            continue;
        }
        if is_tmpfs {
            if tmpfs == MAX_TMPFS {
                scan.truncated = true;
                continue;
            }
            tmpfs += 1;
        }
        scan.mounts.push(observe(m));
    }
    scan
}

fn observe_mount<'a>(
    t: &MountTable,
    m: &'a Mount,
    now: Stamp,
    measure: &dyn Fn(&Path) -> Result<Measurement, Failure>,
    cache: &mut HashMap<&'a Path, Result<Measurement, Failure>>,
) -> MountStat {
    let measured = if is_local(m) && t.is_safe(&m.path) {
        cache
            .entry(&m.path)
            .or_insert_with(|| measure(&m.path))
            .clone()
    } else if m.kind == MountKind::Remote {
        Err(Failure::Unsupported(reason::REMOTE))
    } else {
        // リモートとは限らない。fuseblkや、automountの下のローカルディスクなど
        Err(Failure::Unsupported(reason::UNVERIFIED))
    };
    let (capacity, inodes) = match measured {
        Ok(both) => (both.capacity, both.inodes),
        Err(e) => (Err(e), Err(e)),
    };
    MountStat {
        device: m.device.clone(),
        mount: m.path.to_string_lossy().into_owned(),
        fs_type: m.fs_type.clone(),
        is_tmpfs: m.kind == MountKind::Tmpfs,
        capacity: Observed::from_result(capacity, SOURCE, now),
        inodes: Observed::from_result(inodes, SOURCE, now),
    }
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
                    parent_id: 0,
                    path: PathBuf::from("/work"),
                    fs_type: "ext4".into(),
                    kind: MountKind::Local,
                    device: "/dev/old".into(),
                },
                Mount {
                    id: 11,
                    parent_id: 0,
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

    #[test]
    fn verified_mount_accepts_visible_overmount_with_same_path_parent() {
        let table = MountTable {
            mounts: vec![
                Mount {
                    id: 1,
                    parent_id: 0,
                    path: PathBuf::from("/"),
                    fs_type: "ext4".into(),
                    kind: MountKind::Local,
                    device: "/dev/root".into(),
                },
                Mount {
                    id: 10,
                    parent_id: 1,
                    path: PathBuf::from("/work"),
                    fs_type: "ext4".into(),
                    kind: MountKind::Local,
                    device: "/dev/old".into(),
                },
                Mount {
                    id: 11,
                    parent_id: 10,
                    path: PathBuf::from("/work"),
                    fs_type: "ext4".into(),
                    kind: MountKind::Local,
                    device: "/dev/new".into(),
                },
                Mount {
                    id: 12,
                    parent_id: 11,
                    path: PathBuf::from("/work/child"),
                    fs_type: "ext4".into(),
                    kind: MountKind::Local,
                    device: "/dev/child".into(),
                },
            ],
            proc_hides_pids: None,
        };

        assert_eq!(
            table.verified_mount(Path::new("/work/project"), 11),
            Some(Path::new("/work"))
        );
        assert_eq!(
            table.verified_mount(Path::new("/work/child/project"), 12),
            Some(Path::new("/work/child"))
        );
        assert_eq!(table.verified_mount(Path::new("/work/project"), 10), None);
    }

    #[test]
    fn verified_mount_ignores_descendants_of_a_covered_parent_mount() {
        let temp = tempfile::tempdir().unwrap();
        let proc = temp.path().join("proc");
        std::fs::create_dir_all(proc.join("self")).unwrap();
        std::fs::write(
            proc.join("self/mountinfo"),
            concat!(
                "1 99 8:1 / / rw - ext4 /dev/root rw\n",
                "10 1 8:2 / /work rw - ext4 /dev/old rw\n",
                "11 10 8:3 / /work/child rw - ext4 /dev/hidden rw\n",
                "12 1 8:4 / /work rw - ext4 /dev/visible rw\n",
            ),
        )
        .unwrap();
        let table = MountTable::read(&Roots {
            proc,
            sys: temp.path().join("sys"),
            etc: temp.path().join("etc"),
            home: None,
        })
        .unwrap();

        assert_eq!(
            table.verified_mount(Path::new("/work/child/project"), 12),
            Some(Path::new("/work"))
        );
        assert_eq!(
            table.verified_mount(Path::new("/work/child/project"), 11),
            None
        );
    }

    #[test]
    fn verified_mount_rejects_a_mount_covered_by_an_intermediate_ancestor() {
        let table = MountTable {
            mounts: vec![
                Mount {
                    id: 1,
                    parent_id: 0,
                    path: PathBuf::from("/"),
                    fs_type: "ext4".into(),
                    kind: MountKind::Local,
                    device: "/dev/root".into(),
                },
                Mount {
                    id: 10,
                    parent_id: 1,
                    path: PathBuf::from("/a/b/c"),
                    fs_type: "ext4".into(),
                    kind: MountKind::Local,
                    device: "/dev/hidden".into(),
                },
                Mount {
                    id: 11,
                    parent_id: 1,
                    path: PathBuf::from("/a/b"),
                    fs_type: "ext4".into(),
                    kind: MountKind::Local,
                    device: "/dev/cover".into(),
                },
            ],
            proc_hides_pids: None,
        };

        assert_eq!(table.verified_mount(Path::new("/a/b/c/project"), 10), None);
        assert_eq!(
            table.verified_mount(Path::new("/a/b/c/project"), 11),
            Some(Path::new("/a/b"))
        );
    }
}
