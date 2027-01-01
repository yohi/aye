use super::widgets::{
    ACCENT, Column, DETAIL_WIDTH, DIM, GRAPH, MEMORY_GRAPH, STANDARD, WARN, WIDE,
    WIDE_DETAIL_WIDTH, bar, columns, field, history_plot, list_row, missing, padded_panel,
    severity_style, status_style, status_word, table_header, table_row, used_of, worded,
};
use super::{agents, observe, services};
use crate::{
    clock::Stamp,
    collect::{
        agents::{AgentKind, Environment},
        observe::sensors::TempRole,
        ollama::LoadedModel,
        storage::DiskUsage,
    },
    history::History,
    model::{Observed, Status, reason},
    notices::{NoticeKind, NoticeState, NoticeTarget, Severity},
    store::Snapshot,
    view::{
        Row, active_warnings, agent_count, clean, fit_head, fit_tail, fmt_bytes, no_agents_message,
        notice_line, percent, placement_name, project_name, short,
    },
};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Padding, Paragraph, Widget, Wrap},
};
use std::collections::BTreeSet;
use unicode_width::UnicodeWidthStr;

const BAND_GAP: u16 = 1;

struct OverviewGrid {
    columns: [Rect; 4],
    padding: Padding,
}

impl OverviewGrid {
    fn new(width: u16, height: u16) -> Option<Self> {
        if width < DETAIL_WIDTH || height < 32 {
            return None;
        }
        let wide = width >= WIDE_DETAIL_WIDTH;
        let gap = if wide { 2 } else { 1 };
        let content = width - 3 * gap;
        let mut x = 0;
        let columns = std::array::from_fn(|index| {
            let width = content / 4 + u16::from((index as u16) < content % 4);
            let column = Rect::new(x, 0, width, 0);
            x += width + gap;
            column
        });
        let vertical = u16::from(wide && height >= 41);
        Some(Self {
            columns,
            padding: Padding::new(2, 2, vertical, vertical),
        })
    }

    /// Spans include the intervening gaps, but always end on an original boundary.
    fn span(&self, row: Rect, start: usize, end: usize) -> Rect {
        let x = self.columns[start].x;
        Rect::new(x, row.y, self.columns[end - 1].right() - x, row.height)
    }

    fn single_columns(&self, row: Rect) -> [Rect; 4] {
        std::array::from_fn(|i| self.span(row, i, i + 1))
    }

    fn overhead(&self) -> u16 {
        2 + self.padding.top + self.padding.bottom
    }
}

struct GridContents {
    grid: OverviewGrid,
    resources: [Vec<Line<'static>>; 4],
    workload: Vec<Line<'static>>,
}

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
    grid: Option<GridContents>,
    /// Containers, repositories and warnings in a few lines
    brief: Vec<Line<'static>>,
    /// Shown first, unless the body is too short to spare the lines
    brief_first: bool,
}

impl<'a> Dashboard<'a> {
    fn new(s: &'a Snapshot, width: u16, body: u16) -> Self {
        let rows = agents::named_rows(s);
        let models = s.ollama.value.as_deref().unwrap_or_default();
        let grid = OverviewGrid::new(width, body);
        let expanded = grid.is_some();
        let summary = agent_summary(s, expanded);
        let alerts = alerts(s);
        let (tile_height, limit, overhead) = match &grid {
            Some(grid) => {
                let overhead = grid.overhead();
                (
                    if overhead == 4 { 11 } else { 7 },
                    if body >= 41 { 8 } else { 6 },
                    overhead,
                )
            }
            None if width >= WIDE => (11, 12, 2),
            None if width >= STANDARD => (8, 8, 2),
            None => (5, 3, 2),
        };
        let top_height = overhead + 1 + visible_lines(rows.len(), limit);
        let model_height = overhead
            + if expanded && !models.is_empty() {
                let limit = if body >= 41 { 3 } else { 2 };
                1 + 2 * models.len().min(limit) as u16 + u16::from(models.len() > limit)
            } else {
                visible_lines(models.len(), if width >= STANDARD { 6 } else { 3 })
            };
        let cap = if expanded {
            if body >= 41 { 4 } else { 3 }
        } else if width >= STANDARD {
            5
        } else {
            2
        };
        let alert_height = overhead
            + u16::from(expanded)
            + if (76..STANDARD).contains(&width) && alerts.len() == 1 {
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
            strip: if expanded {
                Vec::new()
            } else {
                observe::summary(s, width)
            },
            grid: grid.map(|grid| GridContents {
                grid,
                resources: resource_cards(s),
                workload: workload_summary(s),
            }),
            brief: if expanded {
                Vec::new()
            } else {
                brief(s, width)
            },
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
        if let Some(contents) = &self.grid {
            return self.grid_heights(contents).into_iter().sum::<u16>() + 3 * BAND_GAP;
        }
        self.brief.len() as u16
            + self.tiles_height()
            + self.strip.len() as u16
            + self.bands(self.summary_height(), self.top_height)
            + self.bands(self.model_height, self.alert_height)
    }

    fn grid_heights(&self, contents: &GridContents) -> [u16; 4] {
        let overhead = contents.grid.overhead();
        let resources = contents.resources.iter().map(Vec::len).max().unwrap_or(1);
        let activity = self.summary.len().max(contents.workload.len()).max(1);
        [
            self.tile_height,
            resources as u16 + overhead,
            self.top_height.max(activity as u16 + overhead),
            self.model_height.max(self.alert_height),
        ]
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
    let expanded = board.grid.is_some();
    let (tiles, summary, top, models, warnings, padding) = if let Some(contents) = &board.grid {
        let grid = &contents.grid;
        let [tiles, metrics, activity, bottom] =
            Layout::vertical(board.grid_heights(contents).map(Constraint::Length))
                .spacing(BAND_GAP)
                .areas(buf.area);
        for ((region, title), lines) in grid
            .single_columns(metrics)
            .into_iter()
            .zip([
                "Disk I/O",
                "Network I/O",
                "Thermal / Power",
                "Filesystems / Inodes",
            ])
            .zip(&contents.resources)
        {
            let inner = padded_panel(&mut buf, region, title, grid.padding);
            Paragraph::new(lines.clone()).render(inner, &mut buf);
        }
        let workloads = padded_panel(
            &mut buf,
            grid.span(activity, 3, 4),
            "Projects / Services",
            grid.padding,
        );
        Paragraph::new(contents.workload.clone()).render(workloads, &mut buf);
        (
            grid.single_columns(tiles),
            grid.span(activity, 0, 1),
            grid.span(activity, 1, 3),
            grid.span(bottom, 0, 2),
            grid.span(bottom, 2, 4),
            grid.padding,
        )
    } else {
        let (tiles, summary, top, models, warnings) = compact_areas(&mut buf, &board);
        (
            tiles,
            summary,
            top,
            models,
            warnings,
            Padding::horizontal(1),
        )
    };
    draw_tiles(&mut buf, tiles, s, h, now, padding, expanded);

    let agent_title = if expanded {
        "AI Agents".into()
    } else {
        format!("AI Agents {}", worded(&s.agents, agent_count))
    };
    let summary = padded_panel(&mut buf, summary, &agent_title, padding);
    Paragraph::new(board.summary)
        .wrap(Wrap { trim: true })
        .render(summary, &mut buf);
    let top = padded_panel(&mut buf, top, "Top Agents (by CPU)", padding);
    let selected_agent = selected.filter(|&i| i < board.rows.len());
    let agent_y = draw_top_agents(&mut buf, top, s, &board.rows, selected_agent);
    let selected_model = selected.and_then(|i| i.checked_sub(board.rows.len()));
    let count = worded(&s.ollama, |m| m.len().to_string());
    let models = padded_panel(&mut buf, models, &format!("Loaded LLMs ({count})"), padding);
    let model_y = draw_models(&mut buf, models, s, board.models, selected_model, expanded);
    let mut alerts = padded_panel(
        &mut buf,
        warnings,
        &format!("Alerts ({})", board.alerts.len()),
        padding,
    );
    if expanded {
        let [warnings, stale] = warning_counts(s);
        Line::styled(format!("{warnings} · {stale}"), DIM).render(
            Rect {
                height: 1,
                ..alerts
            },
            &mut buf,
        );
        alerts.y += 1;
        alerts.height -= 1;
    }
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

fn compact_areas(buf: &mut Buffer, board: &Dashboard<'_>) -> ([Rect; 4], Rect, Rect, Rect, Rect) {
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
    Paragraph::new(board.brief.clone()).render(place, buf);
    Paragraph::new(board.strip.clone()).render(strip, buf);
    let tiles = if board.four_tiles {
        columns(tiles, [1; 4])
    } else {
        let [first, second] =
            Layout::vertical([Constraint::Length(board.tile_height); 2]).areas(tiles);
        let [cpu, memory] = columns(first, [1, 1]);
        let [disk, gpu] = columns(second, [1, 1]);
        [cpu, memory, disk, gpu]
    };
    let [summary, top] = board.pair(middle, [2, 3], board.summary_height(), board.top_height);
    let [models, warnings] = board.pair(bottom, [1, 1], board.model_height, board.alert_height);
    (
        tiles,
        Rect {
            height: board.summary_height(),
            ..summary
        },
        Rect {
            height: board.top_height,
            ..top
        },
        Rect {
            height: board.model_height,
            ..models
        },
        Rect {
            height: board.alert_height,
            ..warnings
        },
    )
}

fn draw_tiles(
    buf: &mut Buffer,
    [cpu, memory, disk, gpu]: [Rect; 4],
    s: &Snapshot,
    h: &History,
    now: Stamp,
    padding: Padding,
    expanded: bool,
) {
    let cpu = padded_panel(buf, cpu, "CPU (host)", padding);
    let memory = padded_panel(buf, memory, "Memory", padding);
    let used = worded(&s.memory, |m| used_of(m.used, m.total));
    let memory_value = if expanded {
        worded(&s.memory, |m| {
            if m.total == 0 {
                "Unavailable".into()
            } else {
                percent(&(m.used as f64 * 100.0 / m.total as f64))
            }
        })
    } else {
        used.clone()
    };
    for (area, value, qualifier, status, series, style) in [
        (
            cpu,
            worded(&s.cpu_percent, percent),
            "Host total".into(),
            s.cpu_percent.status,
            &h.cpu,
            GRAPH,
        ),
        (
            memory,
            memory_value,
            format!("{used} used / total"),
            s.memory.status,
            &h.memory,
            MEMORY_GRAPH,
        ),
    ] {
        let mut lines = vec![Line::styled(
            value,
            status_style(status).add_modifier(Modifier::BOLD),
        )];
        if expanded {
            lines.push(Line::styled(qualifier, DIM));
        }
        lines.extend(history_plot(
            series,
            now.boot_ms,
            area.width,
            area.height.saturating_sub(lines.len() as u16 + 1),
            style,
        ));
        Paragraph::new(lines).render(area, buf);
    }

    let root = root_usage(s);
    let disk = padded_panel(buf, disk, "Storage (root)", padding);
    let disk_lines = match &root.value {
        Some(usage) => {
            let (track, style) = bar(usage.percent, usize::from(disk.width).min(24));
            let mut lines = vec![
                Line::styled(
                    worded(&root, |u| percent(&u.percent)),
                    style.add_modifier(Modifier::BOLD),
                ),
                Line::styled(track, style),
                Line::styled(
                    format!("{} free", fmt_bytes(usage.total.saturating_sub(usage.used))),
                    DIM,
                ),
            ];
            if expanded
                && let Some(n) = active_warnings(&s.notices).find(
                    |n| matches!(&n.target, NoticeTarget::Filesystem { mount, .. } if mount == "/"),
                )
            {
                lines.push(Line::styled(
                    format!("{} {}", n.severity.label(), n.kind.label()),
                    severity_style(n.severity),
                ));
            }
            lines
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
    let gpu = padded_panel(buf, gpu, &label, padding);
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

fn agent_summary(s: &Snapshot, expanded: bool) -> Vec<Line<'static>> {
    let Some(list) = &s.agents.value else {
        return vec![Line::styled(
            missing(&s.agents),
            status_style(s.agents.status),
        )];
    };
    let mut lines = Vec::new();
    if expanded {
        let host = list
            .agents
            .iter()
            .filter(|a| a.environment == Environment::Host)
            .count();
        let docker = list
            .agents
            .iter()
            .filter(|a| a.environment == Environment::Docker)
            .count();
        let unknown = list.agents.len() - host - docker;
        let partial = if list.is_complete() { "" } else { "+" };
        let live = worded(&s.agents, |l| format!("{}{partial}", l.agents.len()));
        lines.push(Line::from(vec![
            Span::styled(
                live,
                status_style(s.agents.status).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" live", DIM),
        ]));
        lines.push(Line::styled(
            format!("{}{partial} zombies", list.zombies),
            DIM,
        ));
        if !list.agents.is_empty() {
            lines.push(Line::default());
            lines.push(Line::raw(format!(
                "Host {host}{partial} · Docker {docker}{partial}"
            )));
            if unknown > 0 {
                lines.push(Line::styled(format!("Unknown {unknown}{partial}"), DIM));
            }
        }
    }
    if let Some(message) = no_agents_message(list) {
        lines.push(Line::styled(message, DIM));
        return lines;
    }
    lines.extend(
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
        }),
    );
    lines
}

fn alerts(s: &Snapshot) -> Vec<Line<'static>> {
    active_warnings(&s.notices)
        .map(|n| {
            let style = severity_style(n.severity);
            let style = if n.severity == Severity::Critical {
                style.add_modifier(Modifier::BOLD)
            } else {
                style
            };
            Line::styled(clean(&notice_line(n)), style)
        })
        .collect()
}

fn brief(s: &Snapshot, width: u16) -> Vec<Line<'static>> {
    let containers = match services::container_counts(s) {
        Some(services::ContainerCounts {
            running,
            stopped,
            unhealthy,
            ..
        }) => {
            let partial = if s.containers_truncated { "+" } else { "" };
            let stale = if s.containers.status == Status::Stale {
                " Stale"
            } else {
                ""
            };
            format!(
                "Containers {running}{partial} run, {unhealthy}{partial} unhealthy, {stopped}{partial} stopped{stale}"
            )
        }
        None => format!("Containers {}", status_word(s.containers.status)),
    };
    let repositories = repository_summary(s, "Active repos");
    let [warnings, stale] = warning_counts(s);
    let mut lines = Vec::new();
    for (first, second) in [(warnings, stale), (containers, repositories)] {
        if width >= 64 {
            lines.push(format!("{first} · {second}"));
        } else {
            lines.extend([first, second]);
        }
    }
    if let Some(n) = storage_warning(s) {
        lines.push(format!("Storage {} {}", n.severity.label(), n.summary));
    }
    lines
        .into_iter()
        .map(|line| Line::raw(fit_head(&line, usize::from(width))))
        .collect()
}

fn repository_counts(s: &Snapshot) -> Option<(usize, usize, &'static str)> {
    // Stale agents keep no verified repository, so counting them would give 0.
    match &s.agents.value {
        Some(list) if s.agents.status == Status::Ok => {
            let mut repos = BTreeSet::new();
            let mut trees = BTreeSet::new();
            for repo in list.agents.iter().filter_map(agents::verified) {
                repos.insert(repo.id);
                trees.extend(repo.worktree.as_ref().map(|t| (repo.id, t.id)));
            }
            let partial = if list.is_complete() { "" } else { "+" };
            Some((repos.len(), trees.len(), partial))
        }
        _ => None,
    }
}

fn repository_summary(s: &Snapshot, label: &str) -> String {
    match repository_counts(s) {
        Some((repos, trees, partial)) => {
            format!("{label} {repos}{partial}, worktrees {trees}{partial}")
        }
        None => format!("{label} {}", status_word(s.agents.status)),
    }
}

fn warning_counts(s: &Snapshot) -> [String; 2] {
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
    [warnings, format!("Stale agents {stale}{partial}")]
}

fn storage_warning(s: &Snapshot) -> Option<&crate::notices::Notice> {
    active_warnings(&s.notices).find(|n| matches!(n.target, NoticeTarget::Filesystem { .. }))
}

fn resource_cards(s: &Snapshot) -> [Vec<Line<'static>>; 4] {
    let [read, write, rx, tx, temp, watts] =
        observe::summary_values(s).unwrap_or_else(|| std::array::from_fn(|_| "Pending".into()));
    let mut fs = Vec::new();
    if let Some(n) = storage_warning(s)
        && let NoticeTarget::Filesystem { mount, .. } = &n.target
    {
        let summary = if n.kind == NoticeKind::InodeExhausted {
            "inodes exhausted"
        } else {
            n.summary
                .strip_prefix(&format!("{}: ", clean(mount)))
                .unwrap_or(n.kind.label())
        };
        fs.push(Line::styled(
            format!("{} {}", n.severity.label(), clean(summary)),
            severity_style(n.severity).add_modifier(Modifier::BOLD),
        ));
        fs.push(field("Mount:", mount.clone()));
    }
    let root = s.mounts.value.iter().flatten().find(|m| m.mount == "/");
    fs.push(field(
        "Root inodes:",
        root.map_or_else(
            || {
                if s.mounts.status == Status::Ok {
                    "Not observed".into()
                } else {
                    missing(&s.mounts)
                }
            },
            |m| worded(&m.inodes, |usage| percent(&usage.percent)),
        ),
    ));
    [
        vec![
            field("Read:", read),
            field("Write:", write),
            Line::styled("Physical disks", DIM),
        ],
        vec![
            field("RX:", rx),
            field("TX:", tx),
            Line::styled("Physical interfaces", DIM),
        ],
        vec![field("CPU pkg:", temp), field("Power:", watts)],
        fs,
    ]
}

fn workload_summary(s: &Snapshot) -> Vec<Line<'static>> {
    let mut lines = match repository_counts(s) {
        Some((repos, trees, partial)) => vec![
            Line::raw(format!("{repos}{partial} observed repos")),
            Line::raw(format!("{trees}{partial} observed worktrees")),
        ],
        None => vec![field("Repos:", status_word(s.agents.status).into())],
    };
    lines.push(Line::default());
    if let Some(counts) = services::container_counts(s) {
        let partial = if s.containers_truncated { "+" } else { "" };
        let width = counts
            .running
            .max(counts.stopped)
            .max(counts.unhealthy)
            .to_string()
            .len();
        lines.extend([
            Line::raw(format!("{:>width$}{partial} running", counts.running)),
            Line::raw(format!("{:>width$}{partial} stopped", counts.stopped)),
            Line::styled(
                format!("{:>width$}{partial} unhealthy", counts.unhealthy),
                if counts.unhealthy > 0 {
                    WARN
                } else {
                    Style::default()
                },
            ),
        ]);
        if s.containers.status == Status::Stale {
            lines.push(Line::styled("Containers stale", WARN));
        }
    } else {
        lines.push(field(
            "Containers:",
            status_word(s.containers.status).into(),
        ));
    }
    lines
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
    inner: Rect,
    s: &Snapshot,
    rows: &[Row<'_>],
    selected: Option<usize>,
) -> Option<u16> {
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
    let name = if width >= 66 {
        20
    } else if width >= 42 {
        14
    } else {
        11
    };
    let project_width = if width >= 36 {
        width.saturating_sub(name + rss + rank + 6 + 4).min(24)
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
        [table_row(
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
        )]
    })
}

fn draw_models(
    buf: &mut Buffer,
    mut inner: Rect,
    s: &Snapshot,
    models: &[LoadedModel],
    selected: Option<usize>,
    expanded: bool,
) -> Option<u16> {
    if models.is_empty() {
        let message = match (&s.ollama.value, s.ollama.status) {
            (Some(_), Status::Stale) => "No models at last observation · Stale".into(),
            (Some(_), _) => "No models loaded".into(),
            _ => missing(&s.ollama),
        };
        Paragraph::new(message)
            .style(DIM)
            .wrap(Wrap { trim: true })
            .render(inner, buf);
        return None;
    }
    if expanded {
        Line::styled("Runtime: Ollama · Local", DIM).render(Rect { height: 1, ..inner }, buf);
        inner.y += 1;
        inner.height -= 1;
        let width = usize::from(inner.width);
        return draw_list(buf, inner, models.len(), selected, |i| {
            let model = &models[i];
            let stale = if s.ollama.status == Status::Stale {
                "loaded~ · "
            } else {
                ""
            };
            let details = format!(
                "{stale}{} · {} · activity {}",
                worded(&model.size_bytes, |size| fmt_bytes(*size)),
                worded(&model.placement, placement_name),
                status_word(model.activity.status),
            );
            [
                Line::styled(
                    fit_head(&model.name, width),
                    ACCENT.add_modifier(Modifier::BOLD),
                ),
                Line::styled(fit_head(&details, width), DIM),
            ]
        });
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
        [Line::raw(format!("{}{suffix}", name.trim_end()))]
    })
}

fn draw_list<const ROW_HEIGHT: usize>(
    buf: &mut Buffer,
    area: Rect,
    count: usize,
    selected: Option<usize>,
    row: impl Fn(usize) -> [Line<'static>; ROW_HEIGHT],
) -> Option<u16> {
    let height = usize::from(area.height);
    let capacity = height / ROW_HEIGHT;
    let has_more = count > capacity && height > ROW_HEIGHT;
    let shown = (height - usize::from(has_more)) / ROW_HEIGHT;
    let first = selected.map_or(0, |i| (i + 1).saturating_sub(shown));
    let mut selected_y = None;
    let mut y = area.y;
    for index in (first..count).take(shown) {
        let picked = selected == Some(index);
        if picked {
            selected_y = Some(y);
        }
        for (line, text) in row(index).into_iter().enumerate() {
            list_row(buf, area, y, text, picked && line == 0);
            y += 1;
        }
    }
    if has_more {
        let marker = Line::styled(format!("{shown} of {count} shown"), DIM);
        marker.render(Rect::new(area.x, area.bottom() - 1, area.width, 1), buf);
    }
    selected_y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_spans_include_only_the_internal_gaps() {
        let grid = OverviewGrid::new(163, 45).unwrap();
        let band = Rect::new(0, 25, 163, 11);
        assert_eq!(
            grid.single_columns(band),
            [
                Rect::new(0, 25, 40, 11),
                Rect::new(42, 25, 39, 11),
                Rect::new(83, 25, 39, 11),
                Rect::new(124, 25, 39, 11),
            ]
        );
        assert_eq!(grid.span(band, 1, 3), Rect::new(42, 25, 80, 11));
        assert_eq!(grid.span(band, 0, 2), Rect::new(0, 25, 81, 11));
        assert_eq!(grid.span(band, 2, 4), Rect::new(83, 25, 80, 11));
        assert_eq!(grid.padding, Padding::new(2, 2, 1, 1));
        assert!(OverviewGrid::new(119, 45).is_none());
        assert!(OverviewGrid::new(163, 31).is_none());
    }
}
