use super::widgets::{
    Column, DIM, GRAPH, MEMORY_GRAPH, STANDARD, WARN, WIDE, bar, columns, field, history_plot,
    list_row, missing, panel, severity_style, status_style, status_word, table_header, table_row,
    used_of, worded,
};
use super::{agents, observe};
use crate::{
    clock::Stamp,
    collect::{
        agents::AgentKind, docker::Health, observe::sensors::TempRole, ollama::LoadedModel,
        storage::DiskUsage,
    },
    history::History,
    model::{Observed, Status, reason},
    notices::{NoticeKind, NoticeState, NoticeTarget, Severity},
    store::Snapshot,
    view::{
        Row, active_warnings, agent_count, agent_rows, fit_head, fit_tail, fmt_bytes,
        no_agents_message, notice_line, percent, project_name, short,
    },
};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::Line,
    widgets::{Paragraph, Widget, Wrap},
};
use std::collections::BTreeSet;
use unicode_width::UnicodeWidthStr;

struct Dashboard<'a> {
    rows: Vec<Row<'a>>,
    models: &'a [LoadedModel],
    summary: Vec<Line<'static>>,
    alerts: Vec<Line<'static>>,
    tile_height: u16,
    top_height: u16,
    model_height: u16,
    alert_height: u16,
    pair: bool,
    four_tiles: bool,
    strip: Vec<Line<'static>>,
    /// Containers, repositories and warnings in a few lines
    brief: Vec<Line<'static>>,
    /// Shown first, unless the body is too short to spare the lines
    brief_first: bool,
}

impl<'a> Dashboard<'a> {
    fn new(s: &'a Snapshot, width: u16, body: u16) -> Self {
        let rows = agent_rows(s);
        let models = s.ollama.value.as_deref().unwrap_or_default();
        let summary = agent_summary(s);
        let alerts = alerts(s);
        let (tile_height, limit) = match width {
            WIDE.. => (11, 12),
            STANDARD.. => (8, 8),
            _ => (5, 3),
        };
        let top_height = 3 + visible_lines(rows.len(), limit);
        let model_height = 2 + visible_lines(models.len(), if width >= STANDARD { 6 } else { 3 });
        let cap = if width >= STANDARD { 5 } else { 2 };
        let alert_height = 2 + if (76..STANDARD).contains(&width) && alerts.len() == 1 {
            2
        } else {
            visible_lines(alerts.len(), cap)
        };
        Self {
            rows,
            models,
            summary,
            alerts,
            tile_height,
            top_height,
            model_height,
            alert_height,
            pair: width >= 76,
            four_tiles: width >= STANDARD,
            strip: observe::summary(s, width),
            brief: brief(s, width),
            brief_first: body >= 16,
        }
    }

    fn tiles_height(&self) -> u16 {
        if self.four_tiles {
            self.tile_height
        } else {
            self.tile_height * 2
        }
    }

    fn summary_height(&self) -> u16 {
        self.summary.len().max(1) as u16 + 2
    }

    fn bands(&self, first: u16, second: u16) -> u16 {
        if self.pair {
            first.max(second)
        } else {
            first + second
        }
    }

    fn height(&self) -> u16 {
        self.brief.len() as u16
            + self.tiles_height()
            + self.strip.len() as u16
            + self.bands(self.summary_height(), self.top_height)
            + self.bands(self.model_height, self.alert_height)
    }

    fn pair(&self, area: Rect, weights: [u16; 2], first: u16, second: u16) -> [Rect; 2] {
        if self.pair {
            columns(area, weights)
        } else {
            Layout::vertical([Constraint::Length(first), Constraint::Length(second)]).areas(area)
        }
    }
}

fn visible_lines(count: usize, limit: usize) -> u16 {
    (count.max(1).min(limit) + usize::from(count > limit)) as u16
}

pub(super) fn content_height(s: &Snapshot, width: u16, body: u16) -> usize {
    usize::from(Dashboard::new(s, width, body).height())
}

pub(super) fn draw(
    f: &mut Frame,
    area: Rect,
    s: &Snapshot,
    h: &History,
    selected: Option<usize>,
    now: Stamp,
) {
    let board = Dashboard::new(s, area.width, area.height);
    let height = board.height();
    let mut buf = Buffer::empty(Rect::new(0, 0, area.width, height));
    let lines = board.brief.len() as u16;
    let (first, later) = if board.brief_first {
        (lines, 0)
    } else {
        (0, lines)
    };
    let [head, tiles, strip, middle, tail, bottom] = Layout::vertical([
        Constraint::Length(first),
        Constraint::Length(board.tiles_height()),
        Constraint::Length(board.strip.len() as u16),
        Constraint::Length(board.bands(board.summary_height(), board.top_height)),
        Constraint::Length(later),
        Constraint::Fill(1),
    ])
    .areas(buf.area);
    let place = if board.brief_first { head } else { tail };
    Paragraph::new(board.brief.clone()).render(place, &mut buf);
    let tiles = if board.four_tiles {
        columns(tiles, [1; 4])
    } else {
        let [first, second] =
            Layout::vertical([Constraint::Length(board.tile_height); 2]).areas(tiles);
        let [cpu, memory] = columns(first, [1, 1]);
        let [disk, gpu] = columns(second, [1, 1]);
        [cpu, memory, disk, gpu]
    };
    draw_tiles(&mut buf, tiles, s, h, now);
    Paragraph::new(board.strip.clone()).render(strip, &mut buf);

    let [summary, top] = board.pair(middle, [2, 3], board.summary_height(), board.top_height);
    let summary = panel(
        &mut buf,
        summary,
        &format!("AI Agents {}", worded(&s.agents, agent_count)),
    );
    Paragraph::new(board.summary.clone())
        .wrap(Wrap { trim: true })
        .render(summary, &mut buf);
    let selected_agent = selected.filter(|&i| i < board.rows.len());
    let agent_y = draw_top_agents(&mut buf, top, s, &board.rows, selected_agent);

    let [models, warnings] = board.pair(bottom, [1, 1], board.model_height, board.alert_height);
    let selected_model = selected.and_then(|i| i.checked_sub(board.rows.len()));
    let model_y = draw_models(&mut buf, models, s, board.models, selected_model);
    let alerts = panel(
        &mut buf,
        warnings,
        &format!("Alerts ({})", board.alerts.len()),
    );
    let shown = usize::from(alerts.height);
    let mut messages = board.alerts;
    if messages.is_empty() {
        messages.push(Line::styled(
            if all_sources_observed(s) {
                "No active alerts"
            } else {
                "No alerts from available data"
            },
            DIM,
        ));
    }
    if messages.len() > shown && shown > 0 {
        let hidden = messages.len() + 1 - shown;
        messages.truncate(shown - 1);
        messages.push(Line::styled(format!("+{hidden} more"), WARN));
    }
    if messages.len() == 1 && shown >= 2 {
        Paragraph::new(messages)
            .wrap(Wrap { trim: true })
            .render(alerts, &mut buf);
    } else {
        Paragraph::new(messages).render(alerts, &mut buf);
    }

    let hidden = height.saturating_sub(area.height);
    let selected_y = agent_y.or(model_y);
    let count = board.rows.len() + board.models.len();
    let offset = match (selected, selected_y) {
        (Some(top), _) if count == 0 => top.min(usize::from(hidden)) as u16,
        // Show the bottom band when the last selection and the bottom both fit.
        (Some(i), Some(y)) if i + 1 == count => hidden.min(y),
        (_, Some(y)) => (y + 2).saturating_sub(area.height).min(hidden),
        _ => 0,
    };
    for y in 0..area.height.min(height.saturating_sub(offset)) {
        for x in 0..area.width {
            f.buffer_mut()[(area.x + x, area.y + y)] = buf[(x, offset + y)].clone();
        }
    }
}

fn draw_tiles(
    buf: &mut Buffer,
    [cpu, memory, disk, gpu]: [Rect; 4],
    s: &Snapshot,
    h: &History,
    now: Stamp,
) {
    let cpu = panel(buf, cpu, "CPU (host)");
    let memory = panel(buf, memory, "Memory");
    for (area, value, status, series, style) in [
        (
            cpu,
            worded(&s.cpu_percent, percent),
            s.cpu_percent.status,
            &h.cpu,
            GRAPH,
        ),
        (
            memory,
            worded(&s.memory, |m| used_of(m.used, m.total)),
            s.memory.status,
            &h.memory,
            MEMORY_GRAPH,
        ),
    ] {
        let mut lines = vec![Line::styled(
            value,
            status_style(status).add_modifier(Modifier::BOLD),
        )];
        lines.extend(history_plot(
            series,
            now.boot_ms,
            area.width,
            area.height.saturating_sub(2),
            style,
        ));
        Paragraph::new(lines).render(area, buf);
    }

    let root = root_usage(s);
    let disk = panel(buf, disk, "Storage (root)");
    let disk_lines = match &root.value {
        Some(usage) => {
            let (track, style) = bar(usage.percent, usize::from(disk.width).min(24));
            vec![
                Line::styled(
                    worded(&root, |u| percent(&u.percent)),
                    style.add_modifier(Modifier::BOLD),
                ),
                Line::styled(track, style),
                Line::raw(format!(
                    "{} free",
                    fmt_bytes(usage.total.saturating_sub(usage.used))
                )),
            ]
        }
        None => vec![Line::styled(missing(&root), status_style(root.status))],
    };
    Paragraph::new(disk_lines)
        .wrap(Wrap { trim: true })
        .render(disk, buf);

    let gpus = s.gpus.value.as_deref().unwrap_or_default();
    let label = if gpus.len() > 1 {
        format!("GPU (1 of {})", gpus.len())
    } else {
        "GPU".to_string()
    };
    let gpu = panel(buf, gpu, &label);
    let mut gpu_lines = match gpus.first() {
        Some(device) => {
            let name = format!(
                "{}{}",
                device.name,
                device
                    .model
                    .as_ref()
                    .map_or_else(String::new, |model| format!(" {model}"))
            );
            vec![
                field("Usage", worded(&device.usage_percent, percent)),
                Line::raw(fit_head(&name, usize::from(gpu.width))),
            ]
        }
        None => vec![Line::styled(missing(&s.gpus), status_style(s.gpus.status))],
    };
    if let Some(npu) = s.npus.value.as_deref().and_then(|npus| npus.first()) {
        gpu_lines.push(field(
            "NPU",
            format!(
                "{} {}",
                status_word(s.npus.status),
                worded(&npu.usage_percent, percent)
            ),
        ));
    } else {
        gpu_lines.push(field("NPU", status_word(s.npus.status).to_string()));
    }
    Paragraph::new(gpu_lines)
        .wrap(Wrap { trim: true })
        .render(gpu, buf);
}

fn root_usage(s: &Snapshot) -> Observed<DiskUsage> {
    let list = &s.filesystems;
    match &list.value {
        Some(found) => found.iter().find(|f| f.mount == "/").map_or_else(
            || Observed::unavailable(list.source, reason::NOT_FOUND),
            |f| f.usage.clone(),
        ),
        None => Observed {
            value: None,
            status: list.status,
            source: list.source,
            observed_at_ms: list.observed_at_ms,
            observed_boot_ms: list.observed_boot_ms,
            reason: list.reason,
        },
    }
}

fn agent_summary(s: &Snapshot) -> Vec<Line<'static>> {
    let Some(list) = &s.agents.value else {
        return vec![Line::styled(
            missing(&s.agents),
            status_style(s.agents.status),
        )];
    };
    if let Some(message) = no_agents_message(list) {
        return vec![Line::styled(message, DIM)];
    }
    [
        AgentKind::Opencode,
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
    ]
    .into_iter()
    .filter_map(|kind| {
        let count = list.agents.iter().filter(|a| a.kind == kind).count();
        (count > 0).then(|| {
            let observed = if list.is_complete() { "" } else { "+ obs." };
            field(kind.name(), format!("{count}{observed}"))
        })
    })
    .collect()
}

fn alerts(s: &Snapshot) -> Vec<Line<'static>> {
    active_warnings(&s.notices)
        .map(|n| Line::styled(notice_line(n), severity_style(n.severity)))
        .collect()
}

fn brief(s: &Snapshot, width: u16) -> Vec<Line<'static>> {
    let containers = match &s.containers.value {
        Some(list) => {
            let running = list.iter().filter(|c| c.state == "running").count();
            let unhealthy = list
                .iter()
                .filter(|c| c.health == Health::Unhealthy)
                .count();
            let partial = if s.containers_truncated { "+" } else { "" };
            let stale = if s.containers.status == Status::Stale {
                " Stale"
            } else {
                ""
            };
            format!("Containers {running}{partial} run, {unhealthy}{partial} unhealthy{stale}")
        }
        None => format!("Containers {}", status_word(s.containers.status)),
    };
    // Stale agents keep no verified repository, so counting them would give 0
    let repositories = match &s.agents.value {
        Some(list) if s.agents.status == Status::Ok => {
            let mut repos = BTreeSet::new();
            let mut trees = BTreeSet::new();
            for repo in list.agents.iter().filter_map(agents::verified) {
                repos.insert(repo.id);
                trees.extend(repo.worktree.as_ref().map(|t| (repo.id, t.id)));
            }
            let partial = if list.is_complete() { "" } else { "+" };
            format!(
                "Active repos {}{partial}, worktrees {}{partial}",
                repos.len(),
                trees.len()
            )
        }
        _ => format!("Active repos {}", status_word(s.agents.status)),
    };
    let count = |severity| {
        active_warnings(&s.notices)
            .filter(|n| n.severity == severity)
            .count()
    };
    // A count over sources that were not all observed is not the whole count
    let partial = if all_sources_observed(s) { "" } else { "+?" };
    let warnings = format!(
        "Warnings {}{partial} crit, {}{partial} warn",
        count(Severity::Critical),
        count(Severity::Warning)
    );
    let stale = active_warnings(&s.notices)
        .filter(|n| n.kind == NoticeKind::StaleAgent)
        .count();
    let stale = format!("Stale agents {stale}{partial}");
    // The number of lines must not change with an unknown (0) width, so pairs
    // are joined only when there is certainly room for them
    let mut lines = Vec::new();
    for (first, second) in [(warnings, stale), (containers, repositories)] {
        if width >= 64 {
            lines.push(format!("{first} · {second}"));
        } else {
            lines.extend([first, second]);
        }
    }
    let storage =
        active_warnings(&s.notices).find(|n| matches!(n.target, NoticeTarget::Filesystem { .. }));
    if let Some(n) = storage {
        lines.push(format!("Storage {} {}", n.severity.label(), n.summary));
    }
    lines
        .into_iter()
        .map(|line| Line::raw(fit_head(&line, usize::from(width))))
        .collect()
}

/// Filesystems, agents and any temperature sensor were read, and no notice is
/// waiting to be evaluated again
fn all_sources_observed(s: &Snapshot) -> bool {
    // a host without sensors is not one that failed to read them
    let read = |status| matches!(status, Status::Ok | Status::Unsupported);
    let temperature = read(s.thermal.status)
        && s.thermal
            .value
            .iter()
            .flat_map(|t| &t.temps)
            .filter(|t| t.role == TempRole::CpuPackage)
            .all(|t| read(t.celsius.status));
    temperature
        && s.notices.iter().all(|n| n.state != NoticeState::Unknown)
        && s.mounts.status == Status::Ok
        && s.agents.status == Status::Ok
        && s.agents
            .value
            .as_ref()
            .is_some_and(|list| list.is_complete())
}

fn draw_top_agents(
    buf: &mut Buffer,
    area: Rect,
    s: &Snapshot,
    rows: &[Row<'_>],
    selected: Option<usize>,
) -> Option<u16> {
    let inner = panel(buf, area, "Top Agents (by CPU)");
    if rows.is_empty() {
        let status = s
            .agents
            .value
            .as_ref()
            .and_then(no_agents_message)
            .unwrap_or_else(|| missing(&s.agents));
        Paragraph::new(status)
            .wrap(Wrap { trim: true })
            .style(DIM)
            .render(inner, buf);
        return None;
    }
    let width = usize::from(inner.width);
    let rss = if width >= 30 { 5 } else { 0 };
    let rank = if width >= 34 { 2 } else { 0 };
    let name = if width >= 42 { 14 } else { 11 };
    let project_width = if width >= 36 {
        width.saturating_sub(name + rss + rank + 6 + 4).min(25)
    } else {
        0
    };
    let cols = [
        Column::number("#", rank),
        Column::text("AGENT", name),
        Column::text("PROJECT", project_width),
        Column::number("CPU/1C", 6),
        Column::number("RSS~", rss),
    ];
    table_header(&cols).render(Rect::new(inner.x, inner.y, inner.width, 1), buf);
    let list = Rect::new(
        inner.x,
        inner.y + 1,
        inner.width,
        inner.height.saturating_sub(1),
    );
    draw_list(buf, list, rows.len(), selected, |i| {
        let (name, project, cpu, rss) = match &rows[i] {
            Row::Agent(a) => (
                a.kind.name(),
                short(&a.project, project_name),
                &a.cpu_percent,
                &a.rss_bytes,
            ),
            Row::Container {
                label,
                agents,
                cpu,
                rss,
                ..
            } => (
                label.as_str(),
                format!("{} in Docker", agents.len()),
                cpu,
                rss,
            ),
        };
        let project = if project_width == 0 {
            project
        } else {
            fit_tail(&project, project_width)
        };
        let cells = [
            format!("{}", i + 1),
            name.to_string(),
            project,
            short(cpu, percent),
            short(rss, |n| fmt_bytes(*n)),
        ];
        table_row(
            &cols,
            cells
                .iter()
                .zip([
                    DIM,
                    Style::default(),
                    Style::default(),
                    status_style(cpu.status),
                    status_style(rss.status),
                ])
                .map(|(s, style)| (s.as_str(), style)),
        )
    })
}

fn draw_models(
    buf: &mut Buffer,
    area: Rect,
    s: &Snapshot,
    models: &[LoadedModel],
    selected: Option<usize>,
) -> Option<u16> {
    let count = worded(&s.ollama, |m| m.len().to_string());
    let inner = panel(buf, area, &format!("Loaded LLMs ({count})"));
    if models.is_empty() {
        let message = if s.ollama.value.is_some() {
            "No models loaded".to_string()
        } else {
            missing(&s.ollama)
        };
        Paragraph::new(message)
            .style(DIM)
            .wrap(Wrap { trim: true })
            .render(inner, buf);
        return None;
    }
    draw_list(buf, inner, models.len(), selected, |i| {
        let model = &models[i];
        let loaded = if s.ollama.status == Status::Stale {
            "loaded~"
        } else {
            "loaded"
        };
        let full = format!(
            " {loaded} · activity {}",
            status_word(model.activity.status)
        );
        let suffix = if full.width() + 8 <= usize::from(inner.width) {
            full
        } else {
            format!(" {loaded}")
        };
        let name = fit_head(
            &model.name,
            usize::from(inner.width).saturating_sub(suffix.width()),
        );
        Line::raw(format!("{}{suffix}", name.trim_end()))
    })
}

fn draw_list(
    buf: &mut Buffer,
    area: Rect,
    count: usize,
    selected: Option<usize>,
    row: impl Fn(usize) -> Line<'static>,
) -> Option<u16> {
    let capacity = usize::from(area.height);
    let has_more = count > capacity && capacity > 1;
    let shown = capacity - usize::from(has_more);
    let first = selected.map_or(0, |i| (i + 1).saturating_sub(shown));
    let mut selected_y = None;
    for (index, y) in (first..count).take(shown).zip(area.y..) {
        let picked = selected == Some(index);
        list_row(buf, area, y, row(index), picked);
        if picked {
            selected_y = Some(y);
        }
    }
    if has_more {
        let marker = Line::styled(format!("{shown} of {count} shown"), DIM);
        marker.render(Rect::new(area.x, area.bottom() - 1, area.width, 1), buf);
    }
    selected_y
}
