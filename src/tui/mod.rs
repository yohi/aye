pub mod app;
mod overview;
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
    DefaultTerminal, Frame,
    crossterm::{
        cursor::Show,
        event::{self, Event},
        execute,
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
    io,
    panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind, resume_unwind, set_hook, take_hook},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use widgets::{DIM, WARN};

const MIN_WIDTH: u16 = 24;
const MIN_HEIGHT: u16 = 6;
const CLOCK_WIDTH: u16 = 8;
const MAX_WAIT_MS: u64 = 250;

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
    }
}

type PanicHook = dyn Fn(&PanicHookInfo<'_>) + Send + Sync;

/// どの経路で抜けても端末を復元する
pub fn with_terminal<R>(f: impl FnOnce(&mut DefaultTerminal) -> io::Result<R>) -> io::Result<R> {
    let previous: Arc<PanicHook> = Arc::from(take_hook());
    let terminal = ratatui::try_init();
    // ratatuiのフックは、どのスレッドのpanicでも端末を復元してしまうので置き換える
    let (owner, hook) = (std::thread::current().id(), previous.clone());
    set_hook(Box::new(move |info| {
        if std::thread::current().id() == owner {
            restore();
            hook(info);
        }
    }));
    let result = catch_unwind(AssertUnwindSafe(|| f(&mut terminal?)));
    // panicしたときはフックが復元済み。二度行うと、表示したpanicの上にカーソルが戻る
    if result.is_ok() {
        restore();
    }
    // panicの処理中はフックを変えられないため、受け止めてから戻す
    set_hook(Box::new(move |info| previous(info)));
    result.unwrap_or_else(|panic| resume_unwind(panic))
}

/// 端末が既に閉じていることもあるため、失敗は無視する
fn restore() {
    let _ = ratatui::try_restore();
    let _ = execute!(io::stdout(), Show);
}

pub fn run(store: Arc<Store>) -> io::Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    with_terminal(|terminal| {
        let mut app = App::default();
        // 最後に描いた時刻(秒)。Noneなら描き直す
        let mut drawn = None;
        while !stop.load(Ordering::Relaxed) {
            let now = store.now();
            let second = now.unix_ms / 1_000;
            if drawn != Some(second) {
                let snapshot = store.snapshot();
                app.clamp(&snapshot);
                let (history, clock) = (store.history(), local_time(now));
                terminal.draw(|f| draw(f, &snapshot, &history, &app, now, &clock))?;
                drawn = Some(second);
            }
            let next_second = 1_000 - now.unix_ms % 1_000;
            if !wait_input(next_second.min(MAX_WAIT_MS))? || stop.load(Ordering::Relaxed) {
                break;
            }
            while event::poll(Duration::ZERO)? {
                if let Event::Key(key) = event::read()?
                    && app.on_key(key, &store.snapshot()) == Action::Quit
                {
                    return Ok(());
                }
                drawn = None;
            }
        }
        Ok(())
    })
}

/// 入力、シグナル、期限のどれかを待つ。端末が閉じていればfalse。
/// crosstermは閉じた端末を読むと期限を過ぎても戻らないため、先にここで確かめる
fn wait_input(timeout_ms: u64) -> io::Result<bool> {
    let stdin = io::stdin();
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: timeout_ms as i64 * 1_000_000,
    };
    match poll(&mut fds, Some(&timeout)) {
        Ok(_) => {
            let closed = PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL;
            Ok(!fds[0].revents().intersects(closed))
        }
        Err(Errno::INTR) => Ok(true),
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
