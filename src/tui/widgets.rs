use crate::{
    model::{Observed, Status},
    view::fit_head,
};
use ratatui::{
    style::{Color, Style},
    widgets::{Block, BorderType, Padding},
};
use unicode_width::UnicodeWidthStr;

pub(super) const DIM: Style = Style::new().fg(Color::DarkGray);
pub(super) const GRAPH: Style = Style::new().fg(Color::Cyan);
pub(super) const WARN: Style = Style::new().fg(Color::Yellow);

const DISK_WARN_PERCENT: f64 = 80.0;

/// 上段、下段。0〜100%固定で16段階
pub fn graph(values: &[Option<f64>]) -> [String; 2] {
    const BARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    // 計測できていれば、0%でも1段は描く
    let level =
        |v: &Option<f64>| v.map_or(0, |v| (v / 100.0 * 16.0).round().clamp(1.0, 16.0) as usize);
    [
        values
            .iter()
            .map(|v| BARS[level(v).saturating_sub(8)])
            .collect(),
        values.iter().map(|v| BARS[level(v).min(8)]).collect(),
    ]
}

/// 使用率のバーと、その色
pub(super) fn bar(percent: f64, width: usize) -> (String, Style) {
    let filled = (percent / 100.0 * width as f64)
        .round()
        .clamp(0.0, width as f64) as usize;
    let color = if percent >= DISK_WARN_PERCENT {
        Color::Yellow
    } else {
        Color::Green
    };
    let bar = "█".repeat(filled) + &"░".repeat(width - filled);
    (bar, Style::new().fg(color))
}

/// 見出し付きの枠。内側の左右を1桁ずつ空ける
pub(super) fn boxed(title: &str, width: u16) -> Block<'static> {
    let title = format!("─ {title} ");
    let room = usize::from(width.saturating_sub(2));
    let title = if title.width() > room {
        // 途中で切れたことが分かるようにする
        fit_head(&title, room)
    } else {
        title
    };
    Block::bordered()
        .border_type(BorderType::Rounded)
        .padding(Padding::horizontal(1))
        .title(title)
}

pub(super) fn status_word(status: Status) -> &'static str {
    match status {
        Status::Ok => "Ok",
        Status::Pending => "Pending",
        Status::Stale => "Stale",
        Status::Unavailable => "Unavailable",
        Status::Unsupported => "Unsupported",
        Status::Unknown => "Unknown",
    }
}

/// 値、または状態を表す語。Staleは両方
pub(super) fn worded<T>(o: &Observed<T>, f: impl Fn(&T) -> String) -> String {
    match (o.status, &o.value) {
        (Status::Ok, Some(v)) => f(v),
        (Status::Stale, Some(v)) => format!("{} Stale", f(v)),
        (status, _) => status_word(status).to_string(),
    }
}

/// 値の無い観測の説明
pub(super) fn missing<T>(o: &Observed<T>) -> String {
    match o.reason {
        Some(reason) => format!("{}: {reason}", status_word(o.status)),
        None => status_word(o.status).to_string(),
    }
}
