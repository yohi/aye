use super::{INVALID, classify, storage::MountTable};
use crate::{
    clock::Stamp,
    model::{Failure, Observed, reason},
};
use rustix::{
    fd::{AsRawFd, OwnedFd},
    fs::{AtFlags, FileType, Mode, OFlags, ResolveFlags, Statx, StatxFlags, openat2, statx},
    io::Errno,
};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::File,
    io::Read,
    os::unix::ffi::OsStrExt,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub const SOURCE: &str = "git metadata";
const UNSAFE: Failure = Failure::Definite(reason::UNVERIFIED);
const TIMEOUT: Failure = Failure::Definite(reason::TIMEOUT);
const MAX_DEPTH: usize = 48;
const MAX_PATH: usize = 4095;
const MAX_METADATA: usize = 4096;
const MAX_CACHE: usize = 128;
const TTL_MS: u64 = 10_000;
const SCAN_BUDGET: Duration = Duration::from_millis(75);
const NO_TRAVERSAL: ResolveFlags = ResolveFlags::NO_XDEV.union(ResolveFlags::NO_SYMLINKS);

/// Mount identity is scoped to the observer's namespace. Bind mounts with
/// distinct mount IDs are intentionally treated as separate observations.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DirectoryId {
    pub mount: u64,
    pub major: u32,
    pub minor: u32,
    pub inode: u64,
}

impl DirectoryId {
    pub(super) fn pinned(fd: &OwnedFd) -> Result<Self, Failure> {
        stat(fd).map(|s| Self::from_stat(&s))
    }

    fn from_stat(s: &Statx) -> Self {
        Self {
            mount: s.stx_mnt_id,
            major: s.stx_dev_major,
            minor: s.stx_dev_minor,
            inode: s.stx_ino,
        }
    }

    pub fn label(self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.mount, self.major, self.minor, self.inode
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct WorktreeId {
    pub root: DirectoryId,
    pub git_dir: DirectoryId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    Branch(String),
    Detached,
}

impl Head {
    pub fn label(&self) -> &str {
        match self {
            Self::Branch(name) => name,
            Self::Detached => "Detached HEAD",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub id: WorktreeId,
    pub root: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    pub id: DirectoryId,
    pub root: PathBuf,
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
    pub worktree: Option<Worktree>,
    pub head: Head,
}

fn stat(fd: &OwnedFd) -> Result<Statx, Failure> {
    let fields = StatxFlags::TYPE
        | StatxFlags::INO
        | StatxFlags::MNT_ID
        | StatxFlags::CTIME
        | StatxFlags::NLINK
        | StatxFlags::SIZE;
    let s = statx(
        fd,
        "",
        AtFlags::EMPTY_PATH | AtFlags::STATX_DONT_SYNC,
        fields,
    )
    .map_err(|e| classify(&e.into()))?;
    if !StatxFlags::from_bits_retain(s.stx_mask).contains(fields) || s.stx_nlink == 0 {
        return Err(UNSAFE);
    }
    Ok(s)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fingerprint {
    id: DirectoryId,
    changed: (i64, u32),
}

impl Fingerprint {
    fn of(s: &Statx) -> Self {
        Self {
            id: DirectoryId::from_stat(s),
            changed: (s.stx_ctime.tv_sec, s.stx_ctime.tv_nsec),
        }
    }
}

struct Node {
    fd: OwnedFd,
    stat: Statx,
}

impl Node {
    fn is(&self, expected: FileType) -> bool {
        FileType::from_raw_mode(self.stat.stx_mode.into()) == expected
    }

    fn text(&self) -> Result<Vec<u8>, Failure> {
        // Reopen the pinned regular file, not the untrusted name. Never read a
        // symlink, FIFO, device, or a hard link to a different local file.
        if !self.is(FileType::RegularFile)
            || self.stat.stx_nlink != 1
            || self.stat.stx_size > MAX_METADATA as u64
        {
            return Err(UNSAFE);
        }
        let path = format!("/proc/self/fd/{}", self.fd.as_raw_fd());
        let file = File::open(path).map_err(|e| classify(&e))?;
        let mut bytes = Vec::new();
        file.take((MAX_METADATA + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| classify(&e))?;
        if bytes.len() > MAX_METADATA
            || Fingerprint::of(&stat(&self.fd)?) != Fingerprint::of(&self.stat)
        {
            return Err(UNSAFE);
        }
        let line = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
        if line.is_empty() || line.iter().any(|b| b.is_ascii_control()) {
            return Err(INVALID);
        }
        Ok(line.to_vec())
    }
}

type Watch = (PathBuf, Option<Fingerprint>);
type RepoResult = Result<Option<Arc<Repository>>, Failure>;

struct Search<'a> {
    cwd: &'a Path,
    anchor: &'a OwnedFd,
    mount: &'a Path,
    mounts: &'a MountTable,
    deadline: Instant,
    watched: Vec<Watch>,
}

impl Search<'_> {
    fn open(&self, path: &Path) -> Result<Option<Node>, Failure> {
        if Instant::now() >= self.deadline {
            return Err(TIMEOUT);
        }
        if !path.starts_with(self.mount)
            || path.as_os_str().len() > MAX_PATH
            || !self.mounts.is_safe(path)
        {
            return Err(UNSAFE);
        }
        // Each lookup is relative to the pinned proc cwd. NO_XDEV also stops
        // bind mounts and automounts added after mountinfo was read.
        let count = self
            .cwd
            .components()
            .zip(path.components())
            .take_while(|(a, b)| a == b)
            .count();
        let mut relative = PathBuf::new();
        for _ in self.cwd.components().skip(count) {
            relative.push("..");
        }
        relative.extend(path.components().skip(count));
        let relative = if relative.as_os_str().is_empty() {
            Path::new(".")
        } else {
            &relative
        };
        match openat2(
            self.anchor,
            relative,
            OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
            NO_TRAVERSAL,
        ) {
            Ok(fd) => Ok(Some(Node {
                stat: stat(&fd)?,
                fd,
            })),
            Err(Errno::NOENT) => Ok(None),
            Err(Errno::XDEV | Errno::LOOP | Errno::NOSYS | Errno::INVAL | Errno::AGAIN) => {
                Err(UNSAFE)
            }
            Err(e) => Err(classify(&e.into())),
        }
    }

    fn probe(&mut self, path: &Path) -> Result<Option<Node>, Failure> {
        let node = self.open(path)?;
        self.watched.push((
            path.to_path_buf(),
            node.as_ref().map(|n| Fingerprint::of(&n.stat)),
        ));
        Ok(node)
    }

    fn directory(&mut self, path: &Path) -> Result<DirectoryId, Failure> {
        self.probe(path)?
            .filter(|node| node.is(FileType::Directory))
            .map(|node| DirectoryId::from_stat(&node.stat))
            .ok_or(INVALID)
    }

    fn find(&mut self) -> RepoResult {
        let cwd = self.cwd;
        for (depth, root) in cwd.ancestors().enumerate() {
            if depth == MAX_DEPTH {
                return Err(UNSAFE);
            }
            let marker = root.join(".git");
            if let Some(node) = self.probe(&marker)? {
                let dir = if node.is(FileType::Directory) {
                    marker.clone()
                } else {
                    let line = node.text()?;
                    let target = line.strip_prefix(b"gitdir: ").ok_or(INVALID)?;
                    reference(root, target, self.mount)?
                };
                return self
                    .repository(root, &dir, Some(&marker))
                    .map(|r| Some(Arc::new(r)));
            }
            // A bare Git directory has no .git marker. Check a cheap structural
            // prerequisite before opening HEAD and do not confuse .git itself
            // (or its modules/worktrees subdirectories) with a bare repository.
            if !root.components().any(|c| c.as_os_str() == ".git")
                && self
                    .probe(&root.join("objects"))?
                    .is_some_and(|n| n.is(FileType::Directory))
                && self.probe(&root.join("HEAD"))?.is_some()
                && self
                    .probe(&root.join("refs"))?
                    .is_some_and(|n| n.is(FileType::Directory))
            {
                return self.repository(root, root, None).map(|r| Some(Arc::new(r)));
            }
            if root == self.mount {
                return Ok(None);
            }
        }
        Ok(None)
    }

    fn repository(
        &mut self,
        root: &Path,
        git_dir: &Path,
        marker: Option<&Path>,
    ) -> Result<Repository, Failure> {
        let git_id = self.directory(git_dir)?;
        let common_dir = if let Some(node) = self.probe(&git_dir.join("commondir"))? {
            let marker = marker.ok_or(INVALID)?;
            let common = reference(git_dir, &node.text()?, self.mount)?;
            // Linked worktrees carry a reciprocal pointer to this .git file.
            if git_dir.parent() != Some(common.join("worktrees").as_path()) {
                return Err(INVALID);
            }
            let backlink = self
                .probe(&git_dir.join("gitdir"))?
                .ok_or(INVALID)?
                .text()?;
            if reference(git_dir, &backlink, self.mount)? != marker {
                return Err(INVALID);
            }
            common
        } else {
            git_dir.to_path_buf()
        };
        let id = self.directory(&common_dir)?;
        self.directory(&common_dir.join("objects"))?;
        self.directory(&common_dir.join("refs"))?;
        let head = parse_head(&self.probe(&git_dir.join("HEAD"))?.ok_or(INVALID)?.text()?)?;
        let worktree = if marker.is_some() {
            Some(Worktree {
                id: WorktreeId {
                    root: self.directory(root)?,
                    git_dir: git_id,
                },
                root: root.to_path_buf(),
            })
        } else {
            None
        };
        let repository_root = if common_dir.file_name() == Some(OsStr::new(".git")) {
            common_dir.parent().ok_or(INVALID)?
        } else if marker.is_some() && common_dir == git_dir {
            root
        } else {
            &common_dir
        };
        Ok(Repository {
            id,
            root: repository_root.to_path_buf(),
            git_dir: git_dir.to_path_buf(),
            common_dir,
            worktree,
            head,
        })
    }
}

/// Accept normal Git relative references, including leading parent steps, but
/// never collapse `name/..` where name could be a symlink or mount point.
fn reference(base: &Path, bytes: &[u8], mount: &Path) -> Result<PathBuf, Failure> {
    if bytes.is_empty() {
        return Err(INVALID);
    }
    let path = Path::new(OsStr::from_bytes(bytes));
    let mut dst = base.to_path_buf();
    let mut descended = false;
    for (depth, component) in path.components().enumerate() {
        if depth == MAX_DEPTH {
            return Err(UNSAFE);
        }
        match component {
            Component::RootDir => {
                dst = PathBuf::from("/");
                descended = true;
            }
            Component::ParentDir if !descended && dst != mount && dst.pop() => {}
            Component::ParentDir => return Err(UNSAFE),
            Component::Normal(name) => {
                dst.push(name);
                descended = true;
            }
            Component::CurDir => {}
            Component::Prefix(_) => return Err(INVALID),
        }
    }
    Ok(dst)
}

fn parse_head(line: &[u8]) -> Result<Head, Failure> {
    if let Some(name) = line.strip_prefix(b"ref: refs/heads/") {
        let name = std::str::from_utf8(name).map_err(|_| INVALID)?;
        if !name.contains("..")
            && !name.contains("@{")
            && !name.ends_with('.')
            && !name.bytes().any(|b| b" ~^:?*[\\".contains(&b))
            && name
                .split('/')
                .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
        {
            return Ok(Head::Branch(name.to_owned()));
        }
    } else if matches!(line.len(), 40 | 64) && line.iter().all(u8::is_ascii_hexdigit) {
        return Ok(Head::Detached);
    }
    Err(INVALID)
}

struct Cached {
    result: RepoResult,
    watched: Vec<Watch>,
    checked: u64,
    explored: Stamp,
}

#[derive(Default)]
pub(super) struct RepoCache {
    entries: HashMap<(PathBuf, DirectoryId), Cached>,
    cycle: u64,
}

impl RepoCache {
    pub(super) fn begin(&mut self) -> Instant {
        self.cycle = self.cycle.wrapping_add(1);
        Instant::now() + SCAN_BUDGET
    }

    pub(super) fn finish(&mut self) {
        self.entries.retain(|_, entry| entry.checked == self.cycle);
    }

    pub(super) fn observe(
        &mut self,
        cwd: &Path,
        anchor: &OwnedFd,
        mounts: &MountTable,
        deadline: Instant,
        now: Stamp,
    ) -> Result<Observed<Arc<Repository>>, Failure> {
        if Instant::now() >= deadline {
            return Err(TIMEOUT);
        }
        if !cwd.is_absolute() || cwd.as_os_str().len() > MAX_PATH || !mounts.is_safe(cwd) {
            return Err(UNSAFE);
        }
        // Verify the kernel-rendered path against the pinned cwd; if it moved
        // between readlink and open, don't attribute the result to this path.
        let actual = std::fs::read_link(format!("/proc/self/fd/{}", anchor.as_raw_fd()))
            .map_err(|e| classify(&e))?;
        if actual != cwd {
            return Err(UNSAFE);
        }
        let id = DirectoryId::from_stat(&stat(anchor)?);
        let mount = mounts.verified_mount(cwd, id.mount).ok_or(UNSAFE)?;
        let mut search = Search {
            cwd,
            anchor,
            mount,
            mounts,
            deadline,
            watched: Vec::new(),
        };
        let key = (cwd.to_path_buf(), id);
        let result = if let Some(entry) = self.entries.get_mut(&key)
            && (entry.checked == self.cycle
                || (entry.result.is_ok()
                    && now.boot_ms.saturating_sub(entry.explored.boot_ms) < TTL_MS
                    && entry.watched.iter().all(|(path, expected)| {
                        search
                            .open(path)
                            .is_ok_and(|node| node.map(|n| Fingerprint::of(&n.stat)) == *expected)
                    }))) {
            entry.checked = self.cycle;
            entry.result.clone()
        } else {
            let result = search.find();
            if self.entries.contains_key(&key) || self.entries.len() < MAX_CACHE {
                self.entries.insert(
                    key,
                    Cached {
                        result: result.clone(),
                        watched: search.watched,
                        checked: self.cycle,
                        explored: now,
                    },
                );
            }
            result
        };
        let value = match result {
            Ok(Some(repo)) => Observed::ok(repo, SOURCE, now),
            Ok(None) => Observed::unknown(SOURCE, "no repository on approved mount"),
            Err(e) => Observed::from_result(Err(e), SOURCE, now),
        };
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::storage::{Mount, MountKind};
    use rustix::fs::{CWD, openat};

    #[test]
    fn cache_is_bounded_and_discards_locations_no_longer_observed() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let open =
            |p: &Path| openat(CWD, p, OFlags::PATH | OFlags::DIRECTORY, Mode::empty()).unwrap();
        let mount = DirectoryId::pinned(&open(&base)).unwrap().mount;
        let mounts = MountTable {
            mounts: vec![Mount {
                id: mount,
                path: base.clone(),
                fs_type: "tmpfs".into(),
                kind: MountKind::Tmpfs,
                device: "fixture".into(),
            }],
            proc_hides_pids: None,
        };
        let mut cache = RepoCache::default();
        cache.begin();
        let deadline = Instant::now() + Duration::from_secs(2);
        for i in 0..=MAX_CACHE {
            let cwd = base.join(i.to_string());
            std::fs::create_dir(&cwd).unwrap();
            let repo = cache
                .observe(&cwd, &open(&cwd), &mounts, deadline, Stamp::default())
                .unwrap();
            assert_eq!(repo.status, crate::model::Status::Unknown);
        }
        assert_eq!(cache.entries.len(), MAX_CACHE);
        cache.finish();
        cache.begin();
        cache.finish();
        assert!(cache.entries.is_empty());
    }
}
