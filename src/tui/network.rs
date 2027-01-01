//! Interfaces, and the list of notices of the store. Nothing is probed or evaluated here.

use super::{
    app::{App, Target},
    widgets::{
        Column, DIM, GRAPH, MEMORY_GRAPH, Page, Panel, field, field_wrapped, list_regions,
        master_detail, missing, rest, scaled_plot, select_table, severity_style, status_style,
        table_row, worded,
    },
};
use crate::{
    collect::observe::net::{NetInterface, NetKind, NetRates},
    history::History,
    model::{Observed, Status},
    notices::{Notice, NoticeState, NoticeTarget},
    store::Snapshot,
    view::{active_warnings, clean, fmt_rate, notice_line, short},
};
use chrono::{DateTime, Local};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::Line,
    widgets::Paragraph,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetView {
    #[default]
    Interfaces,
    Alerts,
}

impl NetView {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Interfaces => Self::Alerts,
            Self::Alerts => Self::Interfaces,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoticeSort {
    /// Active first, then by severity, as the store lists them
    #[default]
    Severity,
    Type,
    Target,
    Newest,
}

impl NoticeSort {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Severity => Self::Type,
            Self::Type => Self::Target,
            Self::Target => Self::Newest,
            Self::Newest => Self::Severity,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Severity => "State/Severity",
            Self::Type => "Type",
            Self::Target => "Target",
            Self::Newest => "Newest",
        }
    }
}

/// Physical interfaces first
fn interfaces(s: &Snapshot) -> Vec<&NetInterface> {
    let mut list: Vec<_> = s.network.value.iter().flat_map(|n| &n.interfaces).collect();
    list.sort_by_key(|i| i.kind != NetKind::Physical);
    list
}

fn target_name(target: &NoticeTarget) -> String {
    match target {
        NoticeTarget::Filesystem { mount, device } => format!("{} ({device})", clean(mount)),
        NoticeTarget::Sensor { driver, label, .. } => format!(
            "{} {}",
            clean(driver),
            label.as_deref().map(clean).unwrap_or_default()
        ),
        NoticeTarget::Agent { pid, .. } => format!("agent pid {pid}"),
    }
}

fn notices<'a>(s: &'a Snapshot, app: &App) -> Vec<&'a Notice> {
    let needle = app.notice_filter.to_lowercase();
    let mut list: Vec<_> = s
        .notices
        .iter()
        .filter(|n| {
            let text = format!(
                "{} {} {} {} {}",
                n.severity.label(),
                n.state.label(),
                n.kind.label(),
                target_name(&n.target),
                n.summary
            );
            text.to_lowercase().contains(&needle)
        })
        .collect();
    match app.notice_sort {
        NoticeSort::Severity => {}
        NoticeSort::Type => list.sort_by_key(|n| n.kind),
        NoticeSort::Target => list.sort_by(|a, b| a.target.cmp(&b.target)),
        NoticeSort::Newest => list.sort_by_key(|n| std::cmp::Reverse(n.last_observed_ms)),
    }
    list
}

pub(super) fn keys(s: &Snapshot, app: &App) -> Vec<Target> {
    match app.net_view {
        NetView::Interfaces => interfaces(s)
            .into_iter()
            .map(|i| Target::Interface(i.name.clone()))
            .collect(),
        NetView::Alerts => notices(s, app)
            .into_iter()
            .map(|n| Target::Notice(n.kind, n.target.clone()))
            .collect(),
    }
}

fn time(unix_ms: u64) -> String {
    i64::try_from(unix_ms)
        .ok()
        .and_then(DateTime::from_timestamp_millis)
        .map(|t| t.with_timezone(&Local).format("%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

fn link(i: &NetInterface) -> [String; 3] {
    let unknown = || "n/a".to_string();
    [
        i.speed_mbps.map_or_else(unknown, |n| format!("{n}Mb/s")),
        i.duplex.as_deref().map_or_else(unknown, clean),
        i.mtu.map_or_else(unknown, |n| n.to_string()),
    ]
}

fn rate(o: &Observed<NetRates>, f: fn(&NetRates) -> f64) -> String {
    short(o, |r| fmt_rate(f(r)))
}

/// RX and TX of the physical interfaces, now and over the recent past
fn history_page(area: Rect, s: &Snapshot, h: &History, boot_ms: u64) -> Page {
    let mut page = Page::new(area);
    push_history(&mut page, s, h, boot_ms);
    page
}

fn push_history(page: &mut Page, s: &Snapshot, h: &History, boot_ms: u64) {
    page.row([1, 1], |[rx_width, tx_width]| {
        let panel = |label: &str, f: fn(&NetRates) -> f64, series, width, style| {
            let now = match s.network.value.as_ref().map(|n| &n.physical) {
                Some(total) if total.value.is_some() => worded(total, |r| fmt_rate(f(r))),
                Some(total) => missing(total),
                None => missing(&s.network),
            };
            let mut lines = vec![Line::raw(now)];
            lines.extend(scaled_plot(series, boot_ms, width, 1, style, |v| {
                fmt_rate(v)
            }));
            Panel::new(format!("{label} physical total"), lines)
        };
        [
            panel("RX", |r| r.rx_bps, &h.net_rx, rx_width, GRAPH),
            panel("TX", |r| r.tx_bps, &h.net_tx, tx_width, MEMORY_GRAPH),
        ]
    });
}

fn interface_panel(i: &NetInterface, width: u16, full: bool, line_limit: usize) -> Panel {
    let [speed, duplex, mtu] = link(i);
    let mut lines = if full {
        field_wrapped("Name:", i.name.clone(), width)
    } else {
        Vec::new()
    };
    lines.extend(field_wrapped(
        "Type:",
        format!(
            "{}{} · state {}",
            i.kind.name(),
            if i.wireless { " (wireless)" } else { "" },
            i.state.as_deref().map_or_else(|| "?".into(), clean)
        ),
        width,
    ));
    lines.extend(field_wrapped(
        "Link:",
        format!("speed {speed} · duplex {duplex} · MTU {mtu}"),
        width,
    ));
    lines.extend(field_wrapped(
        "Rate:",
        format!(
            "RX {} · TX {}",
            rate(&i.rates, |r| r.rx_bps),
            rate(&i.rates, |r| r.tx_bps)
        ),
        width,
    ));
    lines.push(Line::styled(
        "Errors / Drops: cumulative since creation",
        DIM,
    ));
    for (label, rx, tx) in [
        ("Errors:", i.rx_errors, i.tx_errors),
        ("Drops:", i.rx_drops, i.tx_drops),
    ] {
        lines.extend(field_wrapped(label, format!("RX {rx} · TX {tx}"), width));
    }
    lines.truncate(line_limit);
    Panel::new(format!("Interface: {}", clean(&i.name)), lines)
}

fn active_panel(warnings: &[&Notice], line_limit: usize) -> Panel {
    let shown = warnings
        .len()
        .min(3)
        .min(line_limit.saturating_sub(usize::from(warnings.len() > line_limit)));
    let mut lines: Vec<_> = warnings
        .iter()
        .take(shown)
        .map(|n| Line::styled(clean(&notice_line(n)), severity_style(n.severity)))
        .collect();
    let remaining = warnings.len() - shown;
    if remaining > 0 {
        lines.push(Line::styled(
            format!("+{remaining} more · v for Alerts"),
            DIM,
        ));
    } else if lines.is_empty() {
        lines.push(Line::styled(
            "No active warnings from observed sources",
            DIM,
        ));
    }
    Panel::new("Active Alerts", lines)
}

pub(super) fn detail_page(
    area: Rect,
    s: &Snapshot,
    h: &History,
    boot_ms: u64,
    target: &Target,
) -> Option<Page> {
    let mut page = Page::spaced(area);
    let width = page.content_width();
    match target {
        Target::Interface(name) => {
            let i = interfaces(s).into_iter().find(|i| i.name == *name)?;
            page.row([1], |[width]| [interface_panel(i, width, true, usize::MAX)]);
            // Full detail is a separate page, including the shared history
            // so it remains reachable when the list view is too short.
            push_history(&mut page, s, h, boot_ms);
        }
        Target::Notice(kind, target) => {
            let n = s
                .notices
                .iter()
                .find(|n| n.kind == *kind && n.target == *target)?;
            let mut lines = field_wrapped("Summary:", n.summary.clone(), width);
            lines.push(field(
                "Severity:",
                format!("{} · {}", n.severity.label(), n.state.label()),
            ));
            lines.extend(field_wrapped("Target:", target_name(&n.target), width));
            lines.extend(field_wrapped("Observed:", n.observed.clone(), width));
            lines.extend(field_wrapped("Threshold:", n.threshold.clone(), width));
            lines.push(field("First observed:", time(n.first_observed_ms)));
            lines.push(field("Last observed:", time(n.last_observed_ms)));
            for evidence in &n.evidence {
                lines.extend(field_wrapped("Evidence:", evidence.clone(), width));
            }
            if n.state == NoticeState::Unknown {
                lines.extend(field_wrapped(
                    "Note:",
                    "the condition cannot be evaluated now; values are from the last warning"
                        .into(),
                    width,
                ));
            }
            page.row([1], |_| {
                [Panel::new(format!("Alert: {}", n.kind.label()), lines)]
            });
        }
        _ => return None,
    }
    Some(page)
}

fn view_line(s: &Snapshot, app: &App) -> Line<'static> {
    let count = s.notices.len();
    Line::raw(match app.net_view {
        NetView::Interfaces => format!("View: [Interfaces]  Alerts ({count})  · v switch"),
        NetView::Alerts => format!("View: Interfaces  [Alerts ({count})]  · v switch"),
    })
}

pub(super) fn draw(f: &mut Frame, area: Rect, s: &Snapshot, h: &History, app: &App, boot_ms: u64) {
    match app.net_view {
        NetView::Interfaces => draw_interfaces(f, area, s, h, app, boot_ms),
        NetView::Alerts => draw_alerts(f, area, s, h, app, boot_ms),
    }
}

fn draw_interfaces(f: &mut Frame, area: Rect, s: &Snapshot, h: &History, app: &App, boot_ms: u64) {
    let history = if area.height >= 16 && s.network.value.is_some() {
        5
    } else {
        0
    };
    let [head, totals, main] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(history),
        Constraint::Fill(1),
    ])
    .areas(area);
    f.render_widget(view_line(s, app), head);
    if history > 0 {
        history_page(totals, s, h, boot_ms).draw(f.buffer_mut(), 0);
    }
    let list = interfaces(s);
    let [_, table, preview] = list_regions(main, 0, list.len());
    if !preview.is_empty() {
        let mut page = Page::spaced(preview);
        let together = master_detail(main).is_some();
        let warnings: Vec<_> = if together {
            active_warnings(&s.notices).collect()
        } else {
            Vec::new()
        };
        if let Some(interface) = list.get(app.selected.unwrap_or(0)) {
            let line_limit = if warnings.is_empty() {
                usize::MAX
            } else {
                // Reserve an alert panel with one warning and, when needed, one
                // line for the rest. Leave extra room for alerts if the interface fits.
                let alert_height = 3 + usize::from(warnings.len() > 1);
                page.remaining_panel_lines()
                    .saturating_sub(alert_height + page.row_gap())
            };
            page.row([1], |[width]| {
                [interface_panel(interface, width, false, line_limit)]
            });
        }
        let alert_lines = page.remaining_panel_lines();
        if together && alert_lines > 0 {
            page.row([1], |_| [active_panel(&warnings, alert_lines)]);
        }
        page.draw(f.buffer_mut(), 0);
    }
    if list.is_empty() {
        let message = match &s.network.value {
            Some(_) => "No interfaces reported".into(),
            None => missing(&s.network),
        };
        let lines = field_wrapped("Network:", message, table.width);
        f.render_widget(Paragraph::new(lines), table);
        return;
    }
    let width = table.width.saturating_sub(4);
    let rates = if width >= 40 { 10 } else { 0 };
    let state = if width >= 28 { 7 } else { 0 };
    let speed = if width >= 72 { 9 } else { 0 };
    let duplex = if width >= 92 { 6 } else { 0 };
    let mtu = if width >= 82 { 5 } else { 0 };
    let errors = if width >= 108 { 7 } else { 0 };
    let name = rest(
        width,
        &[8, state, rates, rates, speed, duplex, mtu, errors, errors],
    )
    .min(22);
    let columns = [
        Column::text("INTERFACE", name),
        Column::text("TYPE", 8),
        Column::text("STATE", state),
        Column::number("RX/s", rates),
        Column::number("TX/s", rates),
        Column::number("SPEED", speed),
        Column::text("DUPLEX", duplex),
        Column::number("MTU", mtu),
        Column::number("ERRORS", errors),
        Column::number("DROPS", errors),
    ];
    let selected = app.selected.filter(|&i| i < list.len());
    let title = if s.network.status == Status::Stale {
        "Interfaces · Stale"
    } else {
        "Interfaces"
    };
    select_table(
        f.buffer_mut(),
        table,
        title,
        &columns,
        list.len(),
        selected,
        |i| {
            let n = list[i];
            let [speed, duplex, mtu] = link(n);
            let style = status_style(n.rates.status);
            table_row(
                &columns,
                [
                    (n.name.as_str(), Style::default()),
                    (n.kind.name(), DIM),
                    (n.state.as_deref().unwrap_or("?"), Style::default()),
                    (&rate(&n.rates, |r| r.rx_bps), style),
                    (&rate(&n.rates, |r| r.tx_bps), style),
                    (&speed, DIM),
                    (&duplex, DIM),
                    (&mtu, DIM),
                    (
                        &n.rx_errors.saturating_add(n.tx_errors).to_string(),
                        Style::default(),
                    ),
                    (
                        &n.rx_drops.saturating_add(n.tx_drops).to_string(),
                        Style::default(),
                    ),
                ],
            )
        },
    );
}

/// Whether the sources of the notices could be observed
fn sources(s: &Snapshot) -> String {
    let word = |status: Status| super::widgets::status_word(status);
    let partial = s.agents.value.as_ref().is_some_and(|l| !l.is_complete());
    format!(
        "Sources: filesystems {} · temperature {} · agents {}{}",
        word(s.mounts.status),
        word(s.thermal.status),
        word(s.agents.status),
        if partial { " (partial)" } else { "" }
    )
}

fn draw_alerts(f: &mut Frame, area: Rect, s: &Snapshot, h: &History, app: &App, boot_ms: u64) {
    let list = notices(s, app);
    let [head, table, preview] =
        list_regions(area, 3.min(area.height.saturating_sub(2)), list.len());
    let count = |state| s.notices.iter().filter(|n| n.state == state).count();
    let filter = match (app.filtering, app.notice_filter.is_empty()) {
        (true, _) => format!("/{}_", clean(&app.notice_filter)),
        (false, true) => "All".into(),
        (false, false) => format!("/{}", clean(&app.notice_filter)),
    };
    let lines = vec![
        view_line(s, app),
        Line::raw(format!(
            "Active {} · Unknown {} · Resolved {}  Sort: {}  Filter: {filter}",
            count(NoticeState::Active),
            count(NoticeState::Unknown),
            count(NoticeState::Resolved),
            app.notice_sort.label()
        )),
        Line::styled(sources(s), DIM),
    ];
    f.render_widget(Paragraph::new(lines), head);
    if list.is_empty() {
        let message = if s.notices.is_empty() {
            "No notices from the observed sources"
        } else {
            "No matching notices"
        };
        let lines = field_wrapped("Alerts:", message.into(), table.width);
        f.render_widget(Paragraph::new(lines), table);
        return;
    }
    let width = table.width.saturating_sub(4);
    let kind = if width >= 62 { 18 } else { 0 };
    let state = if width >= 28 { 8 } else { 0 };
    let last = if width >= 100 { 14 } else { 0 };
    let summary = rest(width, &[4, state, kind, last]).min(62);
    let columns = [
        Column::text("SEV", 4),
        Column::text("STATE", state),
        Column::text("TYPE", kind),
        Column::text("SUMMARY", summary),
        Column::text("LAST SEEN", last),
    ];
    let selected = app.selected.filter(|&i| i < list.len());
    select_table(
        f.buffer_mut(),
        table,
        "Alerts",
        &columns,
        list.len(),
        selected,
        |i| {
            let n = list[i];
            let style = if n.state == NoticeState::Active {
                severity_style(n.severity)
            } else {
                DIM
            };
            table_row(
                &columns,
                [
                    (n.severity.label(), style),
                    (n.state.label(), style),
                    (n.kind.label(), Style::default()),
                    (&n.summary, Style::default()),
                    (&time(n.last_observed_ms), DIM),
                ],
            )
        },
    );
    let n = list[selected.unwrap_or(0)];
    let target = Target::Notice(n.kind, n.target.clone());
    if !preview.is_empty()
        && let Some(page) = detail_page(preview, s, h, boot_ms, &target)
    {
        page.draw(f.buffer_mut(), 0);
    }
}
