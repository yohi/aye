use crate::{
    history::Series,
    model::{Observed, Status},
    notices::Severity,
    view::{fit_head, fmt_bytes},
};
use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Padding, Paragraph, Widget},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(super) const DIM: Style = Style::new().fg(Color::Rgb(183, 199, 210));
pub(super) const GRAPH: Style = Style::new().fg(Color::Cyan);
pub(super) const MEMORY_GRAPH: Style = Style::new().fg(Color::Rgb(95, 174, 237));
pub(super) const ACCENT: Style = Style::new().fg(Color::Rgb(34, 211, 201));
pub(super) const WARN: Style = Style::new().fg(Color::Yellow);
pub(super) const ERROR: Style = Style::new().fg(Color::Rgb(255, 108, 120));
pub(super) const SELECTED: Style = Style::new()
    .fg(Color::Rgb(7, 23, 31))
    .bg(Color::Rgb(34, 211, 201))
    .add_modifier(Modifier::BOLD);
pub(super) const BORDER: Style = Style::new().fg(Color::Rgb(94, 137, 158));
pub(super) const STANDARD: u16 = 96;
pub(super) const WIDE: u16 = 136;
pub(super) const DETAIL_WIDTH: u16 = 120;
pub(super) const WIDE_DETAIL_WIDTH: u16 = 160;

pub(super) const DISK_WARN_PERCENT: f64 = 80.0;

/// 上段、下段。0〜100%固定で16段階
pub fn graph(values: &[Option<f64>]) -> [String; 2] {
    if std::env::var_os("TERM").is_some_and(|term| term == "dumb") {
        return graph_ascii(values);
    }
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

/// ASCII fallback for terminals that cannot render the Unicode graph.
pub(super) fn graph_ascii(values: &[Option<f64>]) -> [String; 2] {
    let level =
        |v: &Option<f64>| v.map_or(0, |v| (v / 100.0 * 16.0).round().clamp(1.0, 16.0) as usize);
    [
        values
            .iter()
            .map(|v| if level(v) > 8 { '#' } else { '.' })
            .collect(),
        values
            .iter()
            .map(|v| if level(v) > 0 { '#' } else { '.' })
            .collect(),
    ]
}

/// 使用率のバーと、その色
pub(super) fn bar(percent: f64, width: usize) -> (String, Style) {
    let filled = (percent / 100.0 * width as f64)
        .round()
        .clamp(0.0, width as f64) as usize;
    let style = if percent >= 90.0 {
        ERROR
    } else if percent >= DISK_WARN_PERCENT {
        WARN
    } else {
        ACCENT
    };
    let (solid, empty) = if ascii() { ("#", ".") } else { ("█", "░") };
    (solid.repeat(filled) + &empty.repeat(width - filled), style)
}

fn padded_box(title: &str, width: u16, padding: Padding) -> Block<'static> {
    let room = usize::from(width.saturating_sub(4));
    let title = format!("─ {} ", fit_head(title, room).trim_end());
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .padding(padding)
        .border_style(BORDER)
        .title_style(ACCENT.add_modifier(Modifier::BOLD));
    if room > 0 { block.title(title) } else { block }
}

pub(super) fn panel(buf: &mut Buffer, area: Rect, title: &str) -> Rect {
    padded_panel(buf, area, title, Padding::horizontal(1))
}

pub(super) fn padded_panel(buf: &mut Buffer, area: Rect, title: &str, padding: Padding) -> Rect {
    let block = padded_box(title, area.width, padding);
    let inner = block.inner(area);
    block.render(area, buf);
    inner
}

pub(super) fn columns<const N: usize>(area: Rect, weights: [u16; N]) -> [Rect; N] {
    Layout::horizontal(weights.map(Constraint::Fill))
        .spacing(if area.width >= WIDE_DETAIL_WIDTH {
            2
        } else {
            1
        })
        .areas(area)
}

pub(super) fn detail_padding(width: u16) -> u16 {
    if width >= 56 { 2 } else { 1 }
}

pub(super) fn detail_panel(buf: &mut Buffer, area: Rect, title: &str) -> Rect {
    padded_panel(
        buf,
        area,
        title,
        Padding::horizontal(detail_padding(area.width)),
    )
}

pub(super) fn field(label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label} "), DIM),
        Span::raw(crate::view::clean(&value)),
    ])
}

pub(super) fn field_wrapped(label: &str, value: String, width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width).max(2);
    let value = crate::view::clean(&value);
    if label.width() + 1 + value.width() <= width {
        return vec![field(label, value)];
    }
    let mut lines = vec![Line::styled(label.to_owned(), DIM)];
    let mut start = 0;
    let mut used = 0;
    for (i, ch) in value.char_indices() {
        let cells = ch.width().unwrap_or(0);
        if used + cells > width {
            lines.push(Line::raw(value[start..i].to_owned()));
            (start, used) = (i, 0);
        }
        used += cells;
    }
    if start < value.len() {
        lines.push(Line::raw(value[start..].to_owned()));
    }
    lines
}

pub(super) fn used_of(used: u64, total: u64) -> String {
    let (used, total) = (fmt_bytes(used), fmt_bytes(total));
    let unit = total.trim_start_matches(|c: char| !c.is_alphabetic());
    format!("{}/{total}", used.strip_suffix(unit).unwrap_or(&used))
}

#[derive(Clone, Copy)]
pub(super) struct Column {
    pub label: &'static str,
    pub width: usize,
    pub align: Alignment,
}

impl Column {
    pub const fn text(label: &'static str, width: usize) -> Self {
        Self {
            label,
            width,
            align: Alignment::Left,
        }
    }

    pub const fn number(label: &'static str, width: usize) -> Self {
        Self {
            label,
            width,
            align: Alignment::Right,
        }
    }
}

pub(super) fn table_row<'a>(
    columns: &[Column],
    cells: impl IntoIterator<Item = (&'a str, Style)>,
) -> Line<'static> {
    let mut spans = Vec::new();
    for (column, (value, style)) in columns.iter().zip(cells) {
        if column.width == 0 {
            continue;
        }
        if !spans.is_empty() {
            spans.push(Span::raw(" "));
        }
        let text = if column.align == Alignment::Right {
            if value.width() <= column.width {
                format!("{}{value}", " ".repeat(column.width - value.width()))
            } else if let Some(measured) = value.strip_suffix('~') {
                format!("{}~", fit_head(measured, column.width - 1))
            } else {
                fit_head(value, column.width)
            }
        } else {
            fit_head(value, column.width)
        };
        spans.push(Span::styled(text, style));
    }
    Line::from(spans)
}

pub(super) fn table_header(columns: &[Column]) -> Line<'static> {
    let heading = ACCENT.add_modifier(Modifier::BOLD);
    table_row(columns, columns.iter().map(|c| (c.label, heading)))
}

pub(super) fn list_row(buf: &mut Buffer, inner: Rect, y: u16, text: Line<'_>, selected: bool) {
    let row = Rect::new(inner.x, y, inner.width, 1);
    text.render(row, buf);
    if selected && !row.is_empty() {
        if row.x > buf.area.x {
            buf.set_string(row.x - 1, y, ">", SELECTED);
        }
        buf.set_style(row, SELECTED);
    }
}

fn ascii() -> bool {
    std::env::var_os("TERM").is_some_and(|term| term == "dumb")
}

/// Fixed 0–100% scale, with a 1–10 minute window as samples accumulate.
pub(super) fn history_plot(
    series: &Series,
    boot_ms: u64,
    width: u16,
    rows: u16,
    style: Style,
) -> Vec<Line<'static>> {
    plot(series, boot_ms, width, rows, style, None)
}

/// Scaled from 0 to the peak of the window, which the legend names.
pub(super) fn scaled_plot(
    series: &Series,
    boot_ms: u64,
    width: u16,
    rows: u16,
    style: Style,
    format: fn(f64) -> String,
) -> Vec<Line<'static>> {
    plot(series, boot_ms, width, rows, style, Some(format))
}

fn plot(
    series: &Series,
    boot_ms: u64,
    width: u16,
    rows: u16,
    style: Style,
    format: Option<fn(f64) -> String>,
) -> Vec<Line<'static>> {
    let axis = format.is_none() && rows >= 4 && width >= 22;
    let plot_width = usize::from(width.saturating_sub(if axis { 5 } else { 0 }));
    let values = series.last(boot_ms, plot_width.min(60));
    let extent = values
        .iter()
        .position(Option::is_some)
        .map_or(0, |first| values.len() - first);
    let samples = [6, 12, 30, 60]
        .into_iter()
        .find(|&n| extent <= n)
        .unwrap_or(60)
        .min(values.len());
    let values = &values[values.len() - samples..];
    let peak = values.iter().flatten().copied().fold(0.0, f64::max);
    let full = match format {
        None => 100.0,
        Some(_) => peak.max(f64::MIN_POSITIVE),
    };
    let ascii = ascii();
    let charset = if ascii {
        [' ', '.', '.', ':', ':', '*', '*', '#', '#']
    } else {
        [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█']
    };
    let mut lines = Vec::new();
    for y in 0..rows {
        let floor = usize::from(rows - y - 1) * 8;
        let bar: String = (0..plot_width)
            .map(|x| {
                let value = values[x * samples / plot_width];
                let level = value.map_or(0, |v| {
                    (v / full * f64::from(rows * 8))
                        .round()
                        .clamp(1.0, f64::from(rows * 8)) as usize
                });
                charset[level.saturating_sub(floor).min(8)]
            })
            .collect();
        let tick = if !axis {
            ""
        } else if y == 0 {
            "100% "
        } else if y == rows / 2 {
            " 50% "
        } else if y + 1 == rows {
            "  0% "
        } else {
            "     "
        };
        lines.push(Line::from(vec![
            Span::styled(tick, DIM),
            Span::styled(bar, style),
        ]));
    }
    if values.iter().all(Option::is_none) && !lines.is_empty() {
        lines[usize::from(rows / 2)] = Line::styled("No samples", DIM);
    }
    let seconds = samples * 10;
    let range = match (seconds / 60, seconds % 60) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m{s:02}s"),
    };
    let legend = if let Some(format) = format.filter(|_| values.iter().any(Option::is_some)) {
        format!("{range} · peak {}", format(peak))
    } else if format.is_some() {
        format!("{range} window")
    } else if axis {
        format!("{range} window → now · 10s avg")
    } else {
        format!("{range} · 10s avg · %")
    };
    lines.push(Line::styled(fit_head(&legend, usize::from(width)), DIM));
    lines
}

pub(super) fn severity_style(severity: Severity) -> Style {
    match severity {
        Severity::Critical => ERROR,
        Severity::Warning => WARN,
        Severity::Info => DIM,
    }
}

/// Horizontal space only helps if there is room for a table header and detail fields.
pub(super) fn master_detail(area: Rect) -> Option<[Rect; 2]> {
    (area.width >= DETAIL_WIDTH && area.height >= 9).then(|| {
        let weights = if area.width >= WIDE_DETAIL_WIDTH {
            [5, 4]
        } else {
            [3, 2]
        };
        columns(area, weights)
    })
}

/// Header, table and preview. Stack them in compact terminals.
pub(super) fn list_regions(area: Rect, header: u16, count: usize) -> [Rect; 3] {
    let [head, main] =
        Layout::vertical([Constraint::Length(header), Constraint::Fill(1)]).areas(area);
    if let Some([table, preview]) = master_detail(main) {
        return [head, table, preview];
    }
    let preview = if main.height >= 11 {
        (main.height * 2 / 5).min(9)
    } else {
        0
    };
    let table = table_area(
        Rect {
            height: main.height - preview,
            ..main
        },
        count,
    );
    let [table, preview, _] = Layout::vertical([
        Constraint::Length(table.height),
        Constraint::Length(preview),
        Constraint::Fill(1),
    ])
    .areas(main);
    [head, table, preview]
}

/// A table uses only as many rows as its entries, header and border need.
pub(super) fn table_area(area: Rect, count: usize) -> Rect {
    let natural = u16::try_from(count.saturating_add(3).max(5)).unwrap_or(u16::MAX);
    Rect {
        height: area.height.min(natural),
        ..area
    }
}

/// A boxed table that keeps the selected row in view. Without a box when very short.
pub(super) fn select_table(
    buf: &mut Buffer,
    area: Rect,
    title: &str,
    columns: &[Column],
    count: usize,
    selected: Option<usize>,
    row: impl Fn(usize) -> Line<'static>,
) {
    let area = table_area(area, count);
    let mut inner = if area.height >= 5 {
        panel(buf, area, title)
    } else {
        Rect::new(
            area.x + 1,
            area.y,
            area.width.saturating_sub(1),
            area.height,
        )
    };
    if inner.is_empty() {
        return;
    }
    if inner.height > 1 {
        table_header(columns).render(Rect { height: 1, ..inner }, buf);
        inner.y += 1;
        inner.height -= 1;
    }
    let first = selected.map_or(0, |i| (i + 1).saturating_sub(usize::from(inner.height)));
    for (i, y) in (first..count).zip(inner.y..inner.bottom()) {
        list_row(buf, inner, y, row(i), selected == Some(i));
    }
}

/// The width left for a column that takes the rest of a table
pub(super) fn rest(width: u16, fixed: &[usize]) -> usize {
    let used: usize = fixed.iter().filter(|&&w| w > 0).map(|w| w + 1).sum();
    usize::from(width).saturating_sub(used)
}

pub(super) struct Panel {
    title: String,
    lines: Vec<Line<'static>>,
}

impl Panel {
    pub fn new(title: impl Into<String>, lines: Vec<Line<'static>>) -> Self {
        Self {
            title: title.into(),
            lines,
        }
    }
}

/// Stacks rows of bordered panels, drawing only the part in the viewport.
pub(super) struct Page {
    area: Rect,
    height: u16,
    panels: Vec<(Rect, Panel)>,
    inset: u16,
    gap: u16,
}

impl Page {
    pub fn new(area: Rect) -> Self {
        Self {
            area,
            height: 0,
            panels: Vec::new(),
            inset: 1,
            gap: 0,
        }
    }

    /// Breathing room for detail panels; dense tables and resource plots use `new`.
    pub fn spaced(area: Rect) -> Self {
        Self {
            inset: detail_padding(area.width),
            gap: u16::from(area.width >= 56 && area.height >= 16),
            ..Self::new(area)
        }
    }

    pub fn content_width(&self) -> u16 {
        self.area.width.saturating_sub(2 + 2 * self.inset)
    }

    pub fn row<const N: usize>(
        &mut self,
        weights: [u16; N],
        build: impl FnOnce([u16; N]) -> [Panel; N],
    ) {
        let y = if self.height == 0 {
            0
        } else {
            self.height.saturating_add(self.gap)
        };
        let row = Rect::new(self.area.x, y, self.area.width, 1);
        let rects = columns(row, weights);
        let panels = build(rects.map(|rect| rect.width.saturating_sub(2 + 2 * self.inset)));
        let height = panels
            .iter()
            .map(|panel| panel.lines.len())
            .max()
            .unwrap_or(0);
        let height = u16::try_from(height + 2)
            .unwrap_or(u16::MAX)
            .min(u16::MAX - y);
        self.panels
            .extend(rects.into_iter().zip(panels).map(|(mut rect, panel)| {
                rect.height = u16::try_from(panel.lines.len() + 2)
                    .unwrap_or(u16::MAX)
                    .min(height);
                (rect, panel)
            }));
        self.height = y + height;
    }

    pub fn height(&self) -> usize {
        usize::from(self.height)
    }

    pub fn row_gap(&self) -> usize {
        usize::from(self.gap)
    }

    /// Remaining body lines after reserving the next panel's gap and borders.
    pub fn remaining_panel_lines(&self) -> usize {
        let gap = if self.height == 0 { 0 } else { self.row_gap() };
        usize::from(self.area.height).saturating_sub(self.height() + gap + 2)
    }

    pub fn draw(self, buf: &mut Buffer, top: usize) {
        let top = top.min(self.height().saturating_sub(usize::from(self.area.height))) as u16;
        let bottom = top.saturating_add(self.area.height);
        for (rect, panel) in self.panels {
            let start = rect.y.max(top);
            let end = rect.bottom().min(bottom);
            if start >= end {
                continue;
            }
            let mut borders = Borders::LEFT | Borders::RIGHT;
            if start == rect.y {
                borders |= Borders::TOP;
            }
            if end == rect.bottom() {
                borders |= Borders::BOTTOM;
            }
            let visible = Rect::new(rect.x, self.area.y + start - top, rect.width, end - start);
            let width = if borders.contains(Borders::TOP) {
                rect.width
            } else {
                0
            };
            let block =
                padded_box(&panel.title, width, Padding::horizontal(self.inset)).borders(borders);
            let inner = block.inner(visible);
            block.render(visible, buf);
            let skip = start.saturating_sub(rect.y + 1);
            let lines = panel
                .lines
                .into_iter()
                .skip(usize::from(skip))
                .take(usize::from(inner.height))
                .collect::<Vec<_>>();
            Paragraph::new(lines).render(inner, buf);
        }
    }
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

pub(super) fn status_style(status: Status) -> Style {
    match status {
        Status::Ok => ACCENT,
        Status::Pending => Style::new().fg(Color::Cyan),
        Status::Stale => WARN,
        Status::Unavailable => ERROR,
        Status::Unsupported => DIM,
        Status::Unknown => Style::new().fg(Color::Magenta),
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

#[cfg(test)]
mod tests {
    use super::{DIM, GRAPH, field_wrapped, graph_ascii, history_plot, status_style};
    use crate::{history::Series, model::Status};
    use ratatui::style::Color;

    #[test]
    fn graph_ascii_keeps_two_rows_and_gaps_visible() {
        assert_eq!(
            graph_ascii(&[None, Some(0.0), Some(50.0), Some(100.0)]),
            [String::from("...#"), String::from(".###")]
        );
    }

    #[test]
    fn recent_history_starts_with_a_short_window_and_keeps_gaps() {
        let mut series = Series::default();
        series.push(10_000, 40.0);
        series.push(30_000, 80.0);
        let plot = history_plot(&series, 30_000, 60, 1, GRAPH);
        assert!(plot[1].to_string().contains("1m · 10s avg"));
        let bars: Vec<_> = plot[0].to_string().chars().collect();
        assert_eq!(bars.len(), 60);
        assert!(bars[30..40].iter().all(|&cell| cell != ' '));
        assert!(bars[40..50].iter().all(|&cell| cell == ' '));
        assert!(bars[50..60].iter().all(|&cell| cell != ' '));

        series.push(130_000, 95.0);
        let plot = history_plot(&series, 130_000, 60, 1, GRAPH);
        assert!(plot[1].to_string().contains("5m · 10s avg"));
    }

    #[test]
    fn status_style_distinguishes_warning_and_non_warning_states() {
        assert_eq!(status_style(Status::Pending).fg, Some(Color::Cyan));
        assert_eq!(status_style(Status::Stale).fg, Some(Color::Yellow));
        assert_eq!(
            status_style(Status::Unavailable).fg,
            Some(Color::Rgb(255, 108, 120))
        );
        assert_eq!(status_style(Status::Unsupported), DIM);
        assert_eq!(status_style(Status::Unknown).fg, Some(Color::Magenta));
        assert_eq!(status_style(Status::Ok).fg, Some(Color::Rgb(34, 211, 201)));
    }

    #[test]
    fn field_wrapped_measures_and_renders_the_cleaned_value() {
        let lines = field_wrapped("L:", "\0ab".into(), 3);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].to_string(), "?ab");
        assert!(lines[1].width() <= 3);
    }
}
