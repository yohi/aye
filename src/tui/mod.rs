pub mod app;
mod overview;
mod screens;
pub mod widgets;

use crate::{
    clock::Stamp,
    history::History,
    store::{Snapshot, Store},
    view::{alert_line, fit_head},
};
use app::{Action, App, Screen};
use chrono::{DateTime, Local};
use ratatui::{
    DefaultTerminal, Frame, Terminal,
    backend::CrosstermBackend,
    crossterm::{
        cursor::Show,
        event::{self, Event},
        execute,
        terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
    },
    layout::{Constraint, Layout},
    widgets::Paragraph,
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use std::{
    cell::Cell,
    io, iter,
    mem::ManuallyDrop,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind, set_hook, take_hook},
    sync::{
        Arc, Once,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, sync_channel},
    },
    time::Duration,
};
use widgets::{DIM, WARN};

const MIN_WIDTH: u16 = 24;
const MIN_HEIGHT: u16 = 6;
const CLOCK_WIDTH: u16 = 8;
const MAX_WAIT_MS: u64 = 250;
const MAX_QUEUED: usize = 64;

/// clockは表示用のHH:MM:SS、nowは推移の右端
pub fn draw(f: &mut Frame, s: &Snapshot, h: &History, app: &app::App, now: Stamp, clock: &str) {
    let area = f.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        f.render_widget("Terminal too small", area);
        return;
    }
    let alert = alert_line(&s.alerts);
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(u16::from(alert.is_some())),
    ])
    .areas(area);
    let [title, right] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(CLOCK_WIDTH)]).areas(header);
    let name = match app.screen {
        Screen::Overview => "Overview",
        Screen::System => "System Info",
        Screen::Resources => "Resource Usage",
        Screen::Agents => "AI Agents",
        Screen::Llms => "LLMs",
    };
    // 時計との間を1桁空ける
    let room = usize::from(title.width.saturating_sub(1));
    f.render_widget(fit_head(&format!("Aye  {name}"), room), title);
    f.render_widget(Paragraph::new(clock).style(DIM), right);
    if let Some(alert) = alert {
        let alert = fit_head(&alert, usize::from(footer.width));
        f.render_widget(Paragraph::new(alert).style(WARN), footer);
    }
    if app.screen == Screen::Overview {
        overview::draw(f, body, s, h, app.selected, now);
    } else {
        screens::draw(f, body, s, h, app, now);
    }
}

thread_local! {
    /// このスレッドが端末を使っている
    static OWNS_TERMINAL: Cell<bool> = const { Cell::new(false) };
}
/// どれかのスレッドが端末を使っている
static TERMINAL_IN_USE: AtomicBool = AtomicBool::new(false);

/// 端末を使っているスレッドのpanicは復元してから従来のフックに渡し、その間の他スレッドのpanicは捨てる。
/// フックの差し替え中は既定の表示に戻る隙間ができるため、他のスレッドを始める前に一度だけ設定し、以後は外さない
pub(crate) fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = take_hook();
        set_hook(Box::new(move |info| {
            if OWNS_TERMINAL.get() {
                restore();
                previous(info);
            } else if !TERMINAL_IN_USE.load(Ordering::SeqCst) {
                previous(info);
            }
        }));
    });
}

/// どの経路で抜けても端末を復元する
pub fn with_terminal<R>(f: impl FnOnce(&mut DefaultTerminal) -> io::Result<R>) -> io::Result<R> {
    install_panic_hook();
    TERMINAL_IN_USE.store(true, Ordering::SeqCst);
    OWNS_TERMINAL.set(true);
    let result = catch_unwind(AssertUnwindSafe(|| {
        // ratatui::init()は、全スレッドで端末を復元するフックを入れるため使わない
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen)?;
        // TerminalのDropは、端末が閉じているとエラーを表示しようとする。復元はrestoreで行う
        let mut terminal = ManuallyDrop::new(Terminal::new(CrosstermBackend::new(io::stdout()))?);
        f(&mut terminal)
    }));
    // panicしたときはフックが復元済み。二度行うと、表示したpanicの上にカーソルが戻る
    if result.is_ok() {
        restore();
    }
    OWNS_TERMINAL.set(false);
    TERMINAL_IN_USE.store(false, Ordering::SeqCst);
    result.unwrap_or_else(|panic| resume_unwind(panic))
}

/// 端末が既に閉じていることもあるため、失敗は無視して残りも試みる
fn restore() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
}

pub fn run(store: Arc<Store>) -> io::Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    with_terminal(|terminal| {
        let input = read_input()?;
        let mut app = App::default();
        // 最後に描いた時刻(秒)。Noneなら描き直す
        let mut drawn = None;
        // 最後に描いた内容。キー操作は、利用者が見ているこの内容に対して行う
        let mut shown = store.snapshot();
        while !stop.load(Ordering::Relaxed) && !terminal_closed()? {
            let now = store.now();
            let second = now.unix_ms / 1_000;
            if drawn != Some(second) {
                shown = store.snapshot();
                let size = terminal.size()?;
                (app.terminal_width, app.terminal_height) = (size.width, size.height);
                app.clamp(&shown);
                let (history, clock) = (store.history(), local_time(now));
                terminal.draw(|f| draw(f, &shown, &history, &app, now, &clock))?;
                drawn = Some(second);
            }
            let next_second = 1_000 - now.unix_ms % 1_000;
            let first =
                match input.recv_timeout(Duration::from_millis(next_second.min(MAX_WAIT_MS))) {
                    Ok(event) => event,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err(io::ErrorKind::BrokenPipe.into());
                    }
                };
            // 続けて届いた分は、描画1回にまとめる
            for event in iter::once(first).chain(input.try_iter().take(MAX_QUEUED)) {
                match event? {
                    Event::Key(key) if app.on_key(key, &shown) == Action::Quit => {
                        return Ok(());
                    }
                    Event::Resize(width, height) => {
                        (app.terminal_width, app.terminal_height) = (width, height);
                    }
                    _ => {}
                }
            }
            drawn = None;
        }
        Ok(())
    })
}

/// 入力を別スレッドで読む。crosstermは、入力が途中で切れると続きが届くまで、
/// 端末が閉じるといつまでも戻らないため。終了時にこのスレッドは待たない
fn read_input() -> io::Result<Receiver<io::Result<Event>>> {
    let (sender, receiver) = sync_channel(MAX_QUEUED);
    std::thread::Builder::new()
        .name("aye-input".into())
        .spawn(move || {
            loop {
                let event = event::read();
                let failed = event.is_err();
                if sender.send(event).is_err() || failed {
                    return;
                }
            }
        })?;
    Ok(receiver)
}

/// 待たずに確かめる。入力の有無は見ない
fn terminal_closed() -> io::Result<bool> {
    let stdin = io::stdin();
    let mut fds = [PollFd::new(&stdin, PollFlags::empty())];
    match poll(&mut fds, Some(&Timespec::default())) {
        Ok(_) => {
            let closed = PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL;
            Ok(fds[0].revents().intersects(closed))
        }
        Err(Errno::INTR) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn local_time(now: Stamp) -> String {
    i64::try_from(now.unix_ms)
        .ok()
        .and_then(DateTime::from_timestamp_millis)
        .map(|t| t.with_timezone(&Local).format("%H:%M:%S").to_string())
        .unwrap_or_default()
}
