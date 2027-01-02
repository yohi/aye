//! One read-only dashboard frame per connection. Clients send no requests.

use super::dashboard::{Dashboard, Section};
use crate::{
    clock::Stamp,
    collect::{
        Roots,
        storage::{MountTable, probe_link, resolve_local},
    },
    store::Store,
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{
        AtFlags, FileType, FlockOperation, Mode, OFlags, Stat, chmod, flock, fstat, open, openat,
        statat, unlinkat,
    },
    io::Errno,
    net::{
        AddressFamily, SocketAddrUnix, SocketFlags, SocketType, bind, connect, listen, socket_with,
        sockopt,
    },
    process::geteuid,
};
use serde::Serialize;
use std::{
    env,
    io::{self, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::net::UnixListener,
    },
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

const SOCKET: &str = "aye-gnome.sock";
const LOCK: &str = "aye-gnome.lock";
const MAX_FRAME: usize = 32 * 1024;
const REFRESH_MS: u64 = 2_000;
const PRIVATE_RUNTIME: &str =
    "GNOME backend requires a local XDG_RUNTIME_DIR owned by this user with mode 0700";
const UNSAFE_SOCKET: &str = "GNOME backend found an unsafe socket path";
const SOCKET_FAILED: &str = "GNOME backend could not open its Unix socket";

pub(super) struct Publisher {
    listener: UnixListener,
    // Drop the socket name before releasing the lock.
    _socket: SocketEntry,
    _lock: OwnedFd,
    width: u32,
}

impl Publisher {
    pub fn open(width: u32) -> Result<Self, &'static str> {
        let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or(PRIVATE_RUNTIME)?);
        let mounts = MountTable::read(&Roots::system()).map_err(|_| PRIVATE_RUNTIME)?;
        let path = resolve_local(&runtime, &mounts, &probe_link).map_err(|_| PRIVATE_RUNTIME)?;
        if path != runtime {
            return Err(PRIVATE_RUNTIME);
        }
        let directory = open(
            &path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| PRIVATE_RUNTIME)?;
        let meta = fstat(&directory).map_err(|_| PRIVATE_RUNTIME)?;
        if meta.st_uid != geteuid().as_raw() || meta.st_mode & 0o7777 != 0o700 {
            return Err(PRIVATE_RUNTIME);
        }
        // The reader uses the real path; reject names that would not fit sockaddr_un.
        SocketAddrUnix::new(path.join(SOCKET)).map_err(|_| SOCKET_FAILED)?;
        let lock = openat(
            &directory,
            LOCK,
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|_| "GNOME backend could not open its private lock")?;
        let meta = fstat(&lock).map_err(|_| "GNOME backend could not inspect its private lock")?;
        if !owned_regular_lock(&meta) {
            return Err("GNOME backend found an unsafe lock");
        }
        flock(&lock, FlockOperation::NonBlockingLockExclusive).map_err(|error| {
            if error == Errno::WOULDBLOCK {
                "GNOME backend is already running"
            } else {
                "GNOME backend could not lock its runtime socket"
            }
        })?;

        // Linux has no bindat(). Pin the validated parent for bind and cleanup.
        let address =
            SocketAddrUnix::new(format!("/proc/self/fd/{}/{SOCKET}", directory.as_raw_fd()))
                .map_err(|_| SOCKET_FAILED)?;
        clear_stale_socket(&directory, &address)?;
        let fd = stream_socket().map_err(|_| SOCKET_FAILED)?;
        bind(&fd, &address).map_err(|_| SOCKET_FAILED)?;
        let stat =
            statat(&directory, SOCKET, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| SOCKET_FAILED)?;
        let socket = SocketEntry { directory, stat };
        socket.restrict_permissions()?;
        listen(&fd, 8).map_err(|_| SOCKET_FAILED)?;
        Ok(Self {
            listener: UnixListener::from(fd),
            _socket: socket,
            _lock: lock,
            width,
        })
    }

    pub fn run(self, store: &Store, stop: &AtomicBool) -> Result<(), &'static str> {
        let mut cache: Option<(u64, Vec<u8>)> = None;
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: 250_000_000,
        };
        while !stop.load(Ordering::Relaxed) {
            let mut sockets = [PollFd::new(&self.listener, PollFlags::IN)];
            match poll(&mut sockets, Some(&timeout)) {
                Ok(0) | Err(Errno::INTR) => continue,
                Ok(_) if sockets[0].revents().contains(PollFlags::IN) => {}
                _ => return Err("GNOME backend socket stopped listening"),
            }
            let mut peer = match self.listener.accept() {
                Ok((peer, _)) => peer,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::ConnectionAborted
                    ) =>
                {
                    continue;
                }
                Err(_) => return Err("GNOME backend could not accept a local connection"),
            };
            if sockopt::socket_peercred(&peer).is_ok_and(|creds| creds.uid == geteuid())
                && peer.set_nonblocking(true).is_ok()
            {
                let now = store.now();
                if cache
                    .as_ref()
                    .is_none_or(|(at, _)| now.boot_ms.saturating_sub(*at) >= REFRESH_MS)
                {
                    let dashboard =
                        Dashboard::new(&store.snapshot(), &store.history(), now.boot_ms);
                    cache = Some((now.boot_ms, encode(&dashboard, self.width, now)?));
                }
                if let Some((_, bytes)) = &cache {
                    // No peer may block the publisher. A partial write ends the connection.
                    let _ = peer.write_all(bytes);
                }
            }
            drop(peer);
            // Cap request handling even if a local client floods the small listen backlog.
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
}

fn owned_regular_lock(meta: &Stat) -> bool {
    FileType::from_raw_mode(meta.st_mode) == FileType::RegularFile
        && meta.st_uid == geteuid().as_raw()
        && meta.st_mode & 0o7777 == 0o600
        && meta.st_nlink == 1
}

fn same_socket(directory: &OwnedFd, expected: &Stat) -> bool {
    statat(directory, SOCKET, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|actual| {
        FileType::from_raw_mode(actual.st_mode) == FileType::Socket
            && actual.st_uid == geteuid().as_raw()
            && actual.st_dev == expected.st_dev
            && actual.st_ino == expected.st_ino
    })
}

fn clear_stale_socket(directory: &OwnedFd, address: &SocketAddrUnix) -> Result<(), &'static str> {
    let meta = match statat(directory, SOCKET, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => return Ok(()),
        result => result.map_err(|_| UNSAFE_SOCKET)?,
    };
    if !same_socket(directory, &meta) {
        return Err(UNSAFE_SOCKET);
    }
    let probe = stream_socket().map_err(|_| SOCKET_FAILED)?;
    match connect(&probe, address) {
        Err(Errno::CONNREFUSED) if same_socket(directory, &meta) => {
            unlinkat(directory, SOCKET, AtFlags::empty()).map_err(|_| UNSAFE_SOCKET)
        }
        _ => Err("GNOME backend socket is active or cannot be safely replaced"),
    }
}

fn stream_socket() -> rustix::io::Result<OwnedFd> {
    socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )
}

struct SocketEntry {
    directory: OwnedFd,
    stat: Stat,
}

impl SocketEntry {
    fn restrict_permissions(&self) -> Result<(), &'static str> {
        let entry = openat(
            &self.directory,
            SOCKET,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| SOCKET_FAILED)?;
        let actual = fstat(&entry).map_err(|_| SOCKET_FAILED)?;
        if FileType::from_raw_mode(actual.st_mode) != FileType::Socket
            || actual.st_dev != self.stat.st_dev
            || actual.st_ino != self.stat.st_ino
            || actual.st_uid != geteuid().as_raw()
        {
            return Err(UNSAFE_SOCKET);
        }
        chmod(
            format!("/proc/self/fd/{}", entry.as_raw_fd()),
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|_| SOCKET_FAILED)
    }
}

impl Drop for SocketEntry {
    fn drop(&mut self) {
        if same_socket(&self.directory, &self.stat) {
            let _ = unlinkat(&self.directory, SOCKET, AtFlags::empty());
        }
    }
}

#[derive(Serialize)]
struct Frame<'a> {
    version: u8,
    width: u32,
    generated_monotonic_ms: u64,
    freshness: &'static str,
    alert_counts: &'a str,
    alert: Option<(&'static str, &'a str)>,
    sections: &'a [Section],
}

fn encode(dashboard: &Dashboard, width: u32, now: Stamp) -> Result<Vec<u8>, &'static str> {
    let bytes = serde_json::to_vec(&Frame {
        version: 1,
        width,
        generated_monotonic_ms: now.monotonic_ms,
        freshness: dashboard.freshness,
        alert_counts: &dashboard.alert_counts,
        alert: dashboard
            .alert
            .as_ref()
            .map(|(severity, msg)| (severity.label(), msg.as_str())),
        sections: &dashboard.sections,
    })
    .map_err(|_| "GNOME backend could not encode the desktop snapshot")?;
    if bytes.len() > MAX_FRAME {
        return Err("GNOME backend snapshot exceeds its size limit");
    }
    Ok(bytes)
}
