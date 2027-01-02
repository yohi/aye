mod agents;
pub mod app;
mod llms;
mod network;
mod observe;
mod overview;
mod projects;
mod resources;
mod services;
pub mod widgets;

pub use network::{NetView, NoticeSort};
pub use projects::ProjectSort;
pub use services::ServiceSort;

use crate::{
    clock::Stamp,
    history::History,
    store::{Snapshot, Store},
    view::{fit_head, pinned_notice},
};
use app::{Action, App, Screen, Target};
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
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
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
use widgets::{ACCENT, DIM, Page, SELECTED, WARN, severity_style};

const MIN_WIDTH: u16 = 24;
const MIN_HEIGHT: u16 = 6;
const CLOCK_WIDTH: u16 = 15;
const MAX_WAIT_MS: u64 = 250;
const MAX_QUEUED: usize = 64;

#[cfg(test)]
mod tests {
    use super::CLOCK_WIDTH;

    #[test]
    fn clock_width_fits_delay_status_and_time() {
        assert!(CLOCK_WIDTH >= "DELAY  00:00:00".len() as u16);
    }
}

fn chrome_rows(width: u16, height: u16, has_alert: bool) -> (u16, u16, u16) {
    let tabs = u16::from(width >= 64);
    let help = u16::from(height >= 8);
    (tabs, help, u16::from(has_alert))
}

fn body_height(width: u16, height: u16, has_alert: bool) -> u16 {
    let (tabs, help, alert) = chrome_rows(width, height, has_alert);
    let [after_title, after_tabs] = chrome_gaps(width, height);
    height.saturating_sub(1 + tabs + help + alert + after_title + after_tabs)
}

fn chrome_gaps(width: u16, height: u16) -> [u16; 2] {
    [
        u16::from(width >= widgets::WIDE_DETAIL_WIDTH && height >= 46),
        u16::from(width >= widgets::DETAIL_WIDTH && height >= 38),
    ]
}

/// Number key, name, and the short label for narrow terminals
const TABS: [(Screen, &str, &str); 8] = [
    (Screen::Overview, "Overview", "Over"),
    (Screen::System, "System", "Sys"),
    (Screen::Resources, "Resources", "Res"),
    (Screen::Agents, "Agents", "Agents"),
    (Screen::Llms, "LLMs", "LLMs"),
    (Screen::Services, "Services", "Svc"),
    (Screen::Projects, "Projects", "Proj"),
    (Screen::Network, "Network & Alerts", "Net"),
];

/// Width of the tabs with their full names
const FULL_TABS_WIDTH: u16 = 97;

/// The details opened on a list screen, also previewed below its list
fn item_page(
    area: Rect,
    s: &Snapshot,
    h: &History,
    boot_ms: u64,
    screen: Screen,
    target: &Target,
) -> Option<Page> {
    match screen {
        Screen::Services => services::detail_page(area, s, target),
        Screen::Projects => projects::detail_page(area, s, target),
        Screen::Network => network::detail_page(area, s, h, boot_ms, target),
        _ => None,
    }
}

/// clockは表示用のHH:MM:SS、nowは推移の右端
pub fn draw(f: &mut Frame, s: &Snapshot, h: &History, app: &app::App, now: Stamp, clock: &str) {
    let area = f.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        f.render_widget("Terminal too small", area);
        return;
    }
    let pinned = pinned_notice(&s.notices);
    let (tabs_height, help_height, alert_height) =
        chrome_rows(area.width, area.height, pinned.is_some());
    let [after_title, after_tabs] = chrome_gaps(area.width, area.height);
    let [title_row, _, tabs_row, _, body, help_row, alert_row] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(after_title),
        Constraint::Length(tabs_height),
        Constraint::Length(after_tabs),
        Constraint::Fill(1),
        Constraint::Length(help_height),
        Constraint::Length(alert_height),
    ])
    .areas(area);
    let (_, name, short) = TABS
        .into_iter()
        .find(|(screen, ..)| *screen == app.screen)
        .expect("every screen has a tab");
    let name = match app.screen {
        Screen::System => "System Info",
        Screen::Resources => "Resource Usage",
        Screen::Agents => "AI Agents",
        _ => name,
    };
    let [title, right] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(CLOCK_WIDTH)]).areas(title_row);
    let room = usize::from(title.width.saturating_sub(1));
    let label = if tabs_height == 0 {
        if help_height == 0 {
            let short = if app.screen == Screen::Overview {
                "O"
            } else {
                short
            };
            format!("Aye {short} 1-8 j/k Enter q")
        } else {
            format!("Aye  {name}  1 2 3 4 5 6 7 8")
        }
    } else {
        format!("Aye v{}  ·  System & AI Monitor", env!("CARGO_PKG_VERSION"))
    };
    f.render_widget(
        Line::styled(
            fit_head(&label, room),
            Style::new().add_modifier(Modifier::BOLD),
        ),
        title,
    );
    let age_ms = now.unix_ms.saturating_sub(s.taken_at_ms);
    let update = if age_ms <= 2_000 { "LIVE" } else { "DELAY" };
    let update_style = if update == "LIVE" { ACCENT } else { WARN };
    f.render_widget(
        Line::from(vec![
            Span::styled(update, update_style),
            Span::styled(format!("  {clock}"), DIM),
        ])
        .alignment(Alignment::Right),
        right,
    );
    let full = area.width >= FULL_TABS_WIDTH;
    let tabs: Vec<Span<'static>> = TABS
        .into_iter()
        .zip(1..)
        .map(|((screen, name, short), key)| {
            let label = format!("{key} {}", if full { name } else { short });
            if screen == app.screen {
                Span::styled(format!("[{label}]"), SELECTED)
            } else {
                Span::raw(format!(" {label} "))
            }
        })
        .collect();
    if tabs_height > 0 {
        f.render_widget(Paragraph::new(Line::from(tabs)), tabs_row);
    }
    if help_height > 0 {
        let guide = if app.filtering {
            if area.width >= 40 {
                "Type to filter  Enter Apply  Esc Clear"
            } else {
                "Enter Apply  Esc Clear"
            }
        } else if app.detail.is_some() || app.group_detail.is_some() || app.open.is_some() {
            "↑↓ j/k Scroll details  Esc Back"
        } else {
            match app.screen {
                Screen::Agents => {
                    "v View  s Sort  / Filter  ↑↓ j/k Select  Enter Details  Esc Overview"
                }
                Screen::System | Screen::Resources => {
                    "Tab / 1-8 Switch  ↑↓ j/k Scroll  Esc Overview"
                }
                Screen::Llms => "Tab / 1-8 Switch  ↑↓ j/k Select model  Esc Overview",
                Screen::Services => "s Sort  / Filter  ↑↓ j/k Select  Enter Details  Esc Overview",
                Screen::Projects => "s Sort  ↑↓ j/k Select  Enter Details  Esc Overview",
                Screen::Network if app.net_view == NetView::Alerts => {
                    "v View  s Sort  / Filter  ↑↓ j/k Select  Enter Details  Esc Overview"
                }
                Screen::Network => "v View  ↑↓ j/k Select  Enter Details  Esc Overview",
                Screen::Overview => "Tab / 1-8 Switch  ↑↓ j/k Select  Enter Open",
            }
        };
        let quit = if app.filtering { "" } else { "  q Quit" };
        let room = usize::from(help_row.width).saturating_sub(quit.len());
        let guide = format!("{}{quit}", fit_head(guide, room));
        f.render_widget(Paragraph::new(guide).style(DIM), help_row);
    }
    if alert_height > 0
        && let Some((severity, alert)) = pinned
    {
        let alert = fit_head(&alert, usize::from(alert_row.width));
        f.render_widget(
            Paragraph::new(alert).style(severity_style(severity)),
            alert_row,
        );
    }
    let top = app.selected.unwrap_or_default();
    match app.screen {
        Screen::Overview => overview::draw(f, body, s, h, app.selected, now),
        Screen::System => resources::system_page(body, s).draw(f.buffer_mut(), top),
        Screen::Resources => {
            resources::resources_page(body, s, h, now.boot_ms).draw(f.buffer_mut(), top)
        }
        Screen::Agents => agents::draw(f, body, s, app),
        Screen::Llms => llms::draw(f, body, s, app.selected),
        Screen::Services | Screen::Projects | Screen::Network => {
            let opened = app
                .open
                .as_ref()
                .and_then(|target| item_page(body, s, h, now.boot_ms, app.screen, target));
            match (opened, app.screen) {
                (Some(page), _) => page.draw(f.buffer_mut(), top),
                (None, Screen::Services) => services::draw(f, body, s, app),
                (None, Screen::Projects) => projects::draw(f, body, s, app),
                (None, _) => network::draw(f, body, s, h, app, now.boot_ms),
            }
        }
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
    run_with_stop(store, &stop)
}

pub(crate) fn run_with_stop(store: Arc<Store>, stop: &AtomicBool) -> io::Result<()> {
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
