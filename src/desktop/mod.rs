mod dashboard;
mod gnome;
mod paint;
mod wayland;

#[cfg(test)]
mod tests;

use crate::{
    cli::DesktopBackend,
    store::{Config, Store},
    tui,
};
use signal_hook::{
    SigId,
    consts::{SIGHUP, SIGINT, SIGTERM},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

pub(crate) fn run(backend: DesktopBackend, width: u32, with_tui: bool) -> Result<(), &'static str> {
    let stop = Arc::new(AtomicBool::new(false));
    let mut handlers = SignalHandlers(Vec::new());
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        handlers.0.push(
            signal_hook::flag::register(signal, stop.clone())
                .map_err(|_| "could not register desktop shutdown signals")?,
        );
    }
    match backend {
        DesktopBackend::Wayland => {
            let Some(panel) = wayland::Panel::open(width, &stop)? else {
                return Ok(());
            };
            run_view(with_tui, &stop, |store, stop| panel.run(store, stop))
        }
        DesktopBackend::Gnome => {
            let publisher = gnome::Publisher::open(width)?;
            run_view(with_tui, &stop, |store, stop| publisher.run(store, stop))
        }
    }
}

// Callers prepare their display or socket before starting any collectors.
fn run_view(
    with_tui: bool,
    stop: &AtomicBool,
    run: impl FnOnce(&Store, &AtomicBool) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let store = Store::start(Config::from_env());
    if !with_tui {
        return run(&store, stop);
    }
    thread::scope(|scope| {
        let tui_store = Arc::clone(&store);
        let terminal = thread::Builder::new()
            .name("aye-tui".into())
            .spawn_scoped(scope, move || {
                let _stop_desktop = StopOnDrop(stop);
                tui::run_with_stop(tui_store, stop).map_err(|_| "the terminal could not be used")
            })
            .map_err(|_| "could not start the TUI")?;
        let stop_terminal = StopOnDrop(stop);
        let result = run(&store, stop);
        drop(stop_terminal);
        let terminal = terminal
            .join()
            .map_err(|_| "the TUI stopped unexpectedly")?;
        result.and(terminal)
    })
}

struct SignalHandlers(Vec<SigId>);

impl Drop for SignalHandlers {
    fn drop(&mut self) {
        for &id in &self.0 {
            signal_hook::low_level::unregister(id);
        }
    }
}

struct StopOnDrop<'a>(&'a AtomicBool);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}
