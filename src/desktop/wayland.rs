//! A single input-transparent layer surface. The only shared bytes are pixels
//! in anonymous files sent to the same-user compositor via the Wayland socket.

use super::{dashboard::Dashboard, paint};
use crate::{
    collect::{
        Roots,
        storage::{MountTable, probe_link, resolve_local},
    },
    store::Store,
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create},
    io::Errno,
    net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with, sockopt},
};
use std::{
    env,
    fs::File,
    io,
    os::{
        fd::AsFd,
        unix::{fs::FileExt, net::UnixStream},
    },
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle,
    backend::WaylandError,
    delegate_noop,
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_region, wl_registry, wl_shm, wl_shm_pool,
        wl_surface,
    },
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{
        self as layer_surface, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
    },
};

const HEIGHT: u32 = 720;
const MARGIN: i32 = 14;
const MAX_SCALE: i32 = 4;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(3);
const REFRESH: Duration = Duration::from_secs(2);
const MAX_WAIT: Duration = Duration::from_millis(250);
const CONNECTION_FAILED: &str = "the Wayland connection ended or could not be used";
const DISPLAY_REQUIRED: &str = "run from a Wayland session with a local, same-user display socket";
const BUFFER_FAILED: &str = "could not allocate or update the desktop pixel buffer";

pub(super) struct Panel {
    queue: EventQueue<State>,
    state: State,
    surface: wl_surface::WlSurface,
    role: ZwlrLayerSurfaceV1,
}

struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    shell: Option<ZwlrLayerShellV1>,
    synced: bool,
    closed: bool,
    requested_width: u32,
    size: Option<(i32, i32)>,
    scale: i32,
    dirty: bool,
    slots: [Option<Buffer>; 2],
}

impl Panel {
    pub fn open(width: u32, stop: &AtomicBool) -> Result<Option<Self>, &'static str> {
        let conn = connect_display()?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let display = conn.display();
        display.get_registry(&qh, ());
        display.sync(&qh, ());
        let mut state = State {
            compositor: None,
            shm: None,
            shell: None,
            synced: false,
            closed: false,
            requested_width: width,
            size: None,
            scale: 1,
            dirty: true,
            slots: [None, None],
        };
        let ready = wait_for(&mut queue, &mut state, stop, |s| s.synced)?;
        if !ready {
            return Ok(None);
        }
        let shell = state
            .shell
            .as_ref()
            .ok_or("the compositor does not advertise zwlr_layer_shell_v1")?;
        let compositor = state
            .compositor
            .as_ref()
            .ok_or("the compositor does not advertise wl_compositor version 4 or newer")?;
        if state.shm.is_none() {
            return Err("the compositor does not advertise wl_shm");
        }
        let surface = compositor.create_surface(&qh, ());
        let role = shell.get_layer_surface(&surface, None, Layer::Bottom, "aye".into(), &qh, ());
        role.set_size(width, HEIGHT);
        role.set_anchor(Anchor::Top | Anchor::Right);
        role.set_exclusive_zone(0);
        role.set_margin(MARGIN, MARGIN, 0, 0);
        role.set_keyboard_interactivity(KeyboardInteractivity::None);
        let region = compositor.create_region(&qh, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        surface.commit();
        let mut panel = Self {
            queue,
            state,
            surface,
            role,
        };
        let configured = wait_for(&mut panel.queue, &mut panel.state, stop, |s| {
            s.size.is_some() || s.closed
        })?;
        Ok((configured && !panel.state.closed).then_some(panel))
    }

    pub fn run(mut self, store: &Store, stop: &AtomicBool) -> Result<(), &'static str> {
        let mut next = Instant::now();
        let mut latest = None;
        while !stop.load(Ordering::Relaxed) && !self.state.closed {
            let now = Instant::now();
            if now >= next {
                let dashboard =
                    Dashboard::new(&store.snapshot(), &store.history(), store.now().boot_ms);
                self.state.dirty |= latest.as_ref() != Some(&dashboard);
                latest = Some(dashboard);
                next = now + REFRESH;
            }
            if let Some(dashboard) = latest.as_ref().filter(|_| self.state.dirty) {
                self.present(dashboard)?;
            }
            pump(
                &mut self.queue,
                &mut self.state,
                next.saturating_duration_since(Instant::now()).min(MAX_WAIT),
            )?;
        }
        Ok(())
    }

    fn present(&mut self, dashboard: &Dashboard) -> Result<(), &'static str> {
        let Some(index) = self
            .state
            .slots
            .iter()
            .position(|slot| slot.as_ref().is_none_or(|buffer| !buffer.busy))
        else {
            // The compositor may be using both buffers. Never overwrite one.
            return Ok(());
        };
        let (w, h) = self.state.size.ok_or(CONNECTION_FAILED)?;
        let scale = self.state.scale;
        let qh = self.queue.handle();
        let slot = &mut self.state.slots[index];
        if slot
            .as_ref()
            .is_none_or(|b| b.size != (w * scale, h * scale))
        {
            let new = Buffer::new(
                (w * scale, h * scale),
                index,
                self.state.shm.as_ref().ok_or(CONNECTION_FAILED)?,
                &qh,
            )?;
            *slot = Some(new);
        }
        let buffer = slot.as_mut().ok_or(BUFFER_FAILED)?;
        let mut image = paint::render(dashboard, w, h, scale).map_err(|_| BUFFER_FAILED)?;
        let data = image.data().map_err(|_| BUFFER_FAILED)?;
        buffer
            .file
            .write_all_at(&data, 0)
            .map_err(|_| BUFFER_FAILED)?;
        self.surface.set_buffer_scale(scale);
        self.surface.attach(Some(&buffer.proxy), 0, 0);
        self.surface.damage_buffer(0, 0, w * scale, h * scale);
        self.surface.commit();
        buffer.busy = true;
        self.state.dirty = false;
        Ok(())
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.role.destroy();
        self.surface.destroy();
        self.state.slots = [None, None];
        let _ = self.queue.flush();
    }
}

struct Buffer {
    proxy: wl_buffer::WlBuffer,
    file: File,
    size: (i32, i32),
    busy: bool,
}

impl Buffer {
    fn new(
        size: (i32, i32),
        index: usize,
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<State>,
    ) -> Result<Self, &'static str> {
        // Size is bounded by the requested dimensions and MAX_SCALE.
        let (width, height) = size;
        let stride = width * 4;
        let bytes = stride * height;
        let file = File::from(
            memfd_create("aye-panel", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)
                .map_err(|_| BUFFER_FAILED)?,
        );
        file.set_len(bytes as u64).map_err(|_| BUFFER_FAILED)?;
        fcntl_add_seals(&file, SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL)
            .map_err(|_| BUFFER_FAILED)?;
        let pool = shm.create_pool(file.as_fd(), bytes, qh, ());
        let proxy = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Argb8888,
            qh,
            index,
        );
        pool.destroy();
        Ok(Self {
            proxy,
            file,
            size,
            busy: false,
        })
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.proxy.destroy();
    }
}

fn connect_display() -> Result<Connection, &'static str> {
    let display = env::var_os("WAYLAND_DISPLAY").ok_or(DISPLAY_REQUIRED)?;
    let name = Path::new(&display);
    let path = if name.is_absolute() {
        name.to_path_buf()
    } else {
        let mut parts = name.components();
        if !matches!(
            (parts.next(), parts.next()),
            (Some(Component::Normal(_)), None)
        ) {
            return Err(DISPLAY_REQUIRED);
        }
        let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or(DISPLAY_REQUIRED)?);
        if !runtime.is_absolute() {
            return Err(DISPLAY_REQUIRED);
        }
        runtime.join(name)
    };
    // Reuse the collector's local-path check before traversing a path supplied
    // by the environment. The mount table is only read once at startup.
    let mounts = MountTable::read(&Roots::system()).map_err(|_| DISPLAY_REQUIRED)?;
    let path = resolve_local(&path, &mounts, &probe_link).map_err(|_| DISPLAY_REQUIRED)?;
    let address = SocketAddrUnix::new(path).map_err(|_| DISPLAY_REQUIRED)?;
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )
    .map_err(|_| DISPLAY_REQUIRED)?;
    connect(&fd, &address).map_err(|_| DISPLAY_REQUIRED)?;
    let credentials = sockopt::socket_peercred(&fd).map_err(|_| DISPLAY_REQUIRED)?;
    if credentials.uid != rustix::process::geteuid() {
        return Err(DISPLAY_REQUIRED);
    }
    Connection::from_socket(UnixStream::from(fd)).map_err(|_| DISPLAY_REQUIRED)
}

fn wait_for(
    queue: &mut EventQueue<State>,
    state: &mut State,
    stop: &AtomicBool,
    ready: impl Fn(&State) -> bool,
) -> Result<bool, &'static str> {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    while !ready(state) && !stop.load(Ordering::Relaxed) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("the Wayland compositor did not respond in time");
        }
        pump(queue, state, left.min(MAX_WAIT))?;
    }
    Ok(!stop.load(Ordering::Relaxed))
}

fn pump(
    queue: &mut EventQueue<State>,
    state: &mut State,
    timeout: Duration,
) -> Result<(), &'static str> {
    let mut interest = PollFlags::IN;
    match queue.flush() {
        Ok(()) => {}
        Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
            interest |= PollFlags::OUT
        }
        Err(_) => return Err(CONNECTION_FAILED),
    }
    if let Some(guard) = queue.prepare_read() {
        let mut fds = [PollFd::new(&*queue, interest)];
        let timeout = Timespec::try_from(timeout).map_err(|_| CONNECTION_FAILED)?;
        match poll(&mut fds, Some(&timeout)) {
            Ok(_) => {
                let events = fds[0].revents();
                if events.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) {
                    match guard.read() {
                        Ok(_) => {}
                        Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(_) => return Err(CONNECTION_FAILED),
                    }
                } else if events.contains(PollFlags::NVAL) {
                    return Err(CONNECTION_FAILED);
                }
            }
            Err(Errno::INTR) => {}
            Err(_) => return Err(CONNECTION_FAILED),
        }
    }
    queue
        .dispatch_pending(state)
        .map_err(|_| CONNECTION_FAILED)?;
    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" if version >= 4 && state.compositor.is_none() => {
                    state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
                }
                "wl_shm" if state.shm.is_none() => state.shm = Some(registry.bind(name, 1, qh, ())),
                "zwlr_layer_shell_v1" if state.shell.is_none() => {
                    state.shell = Some(registry.bind(name, 1, qh, ()))
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.synced = true;
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for State {
    fn event(
        state: &mut Self,
        role: &ZwlrLayerSurfaceV1,
        event: layer_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            layer_surface::Event::Configure {
                serial,
                width,
                height,
            } => {
                let fit = |hint, request: u32| if hint == 0 { request } else { request.min(hint) } as i32;
                state.size = Some((fit(width, state.requested_width), fit(height, HEIGHT)));
                role.ack_configure(serial);
                state.dirty = true;
            }
            layer_surface::Event::Closed => state.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::PreferredBufferScale { factor } = event {
            let scale = factor.clamp(1, MAX_SCALE);
            state.dirty |= scale != state.scale;
            state.scale = scale;
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, usize> for State {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(buffer) = &mut state.slots[*index] {
            buffer.busy = false;
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_region::WlRegion);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore ZwlrLayerShellV1);
