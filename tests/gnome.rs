#![cfg(feature = "desktop")]

use rustix::process::{Pid, Signal, kill_process};
use serde_json::Value;
use std::{
    fs,
    io::Read,
    os::unix::{
        fs::{PermissionsExt, symlink},
        net::{UnixListener, UnixStream},
    },
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn command(runtime: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aye"));
    command
        .args(["desktop", "--backend", "gnome", "--width", "300"])
        .env("XDG_RUNTIME_DIR", runtime)
        .env("OLLAMA_HOST", "127.0.0.1:1")
        .env("DOCKER_HOST", "unix:///not-an-aye-test-socket")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::null());
    command
}

struct Publisher(Child);

impl Drop for Publisher {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            self.0.kill().unwrap();
            self.0.wait().unwrap();
        }
    }
}

#[test]
fn publisher_replaces_a_stale_socket_serves_private_frames_and_shuts_down() {
    // /dev/shm goes through devtmpfs, which is intentionally untrusted for IPC.
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let socket = runtime.path().join("aye-gnome.sock");
    drop(UnixListener::bind(&socket).unwrap());
    let mut app = Publisher(command(runtime.path()).spawn().unwrap());
    let start = Instant::now();
    let connection = loop {
        if let Ok(connection) = UnixStream::connect(&socket) {
            break connection;
        }
        assert!(
            app.0.try_wait().unwrap().is_none(),
            "GNOME publisher exited during startup"
        );
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(10));
    };
    connection
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut data = Vec::new();
    connection.take(32_769).read_to_end(&mut data).unwrap();
    assert!(data.len() <= 32_768);
    let frame: Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(frame["version"], 1);
    assert_eq!(frame["width"], 300);
    assert!(frame["generated_monotonic_ms"].as_u64().unwrap() > 0);
    assert_eq!(frame["sections"][0]["rows"][0]["label"], "CPU");
    assert!(frame.get("agents").is_none());
    assert_eq!(
        fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let other = command(runtime.path()).output().unwrap();
    assert_eq!(other.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&other.stderr).contains("already running"));
    assert!(UnixStream::connect(&socket).is_ok());

    kill_process(
        Pid::from_raw(app.0.id().try_into().unwrap()).unwrap(),
        Signal::TERM,
    )
    .unwrap();
    let start = Instant::now();
    loop {
        if let Some(status) = app.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!socket.exists());
}

#[test]
fn publisher_does_not_follow_a_socket_symlink_or_accept_a_public_runtime_directory() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let socket = runtime.path().join("aye-gnome.sock");
    let target = runtime.path().join("keep");
    fs::write(&target, "keep").unwrap();
    symlink(&target, &socket).unwrap();
    fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let public = command(runtime.path()).output().unwrap();
    assert_eq!(public.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&public.stderr).contains("mode 0700"));

    fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let link = command(runtime.path()).output().unwrap();
    assert_eq!(link.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&link.stderr).contains("unsafe socket"));
    assert!(fs::symlink_metadata(&socket).unwrap().is_symlink());
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
}

#[test]
fn publisher_does_not_replace_an_active_socket_even_without_its_lock() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let socket = runtime.path().join("aye-gnome.sock");
    let existing = UnixListener::bind(&socket).unwrap();
    let other = command(runtime.path()).output().unwrap();
    assert_eq!(other.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&other.stderr).contains("active"));
    assert!(UnixStream::connect(&socket).is_ok());
    drop(existing);
}
