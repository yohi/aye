use super::{
    app::{AgentSort, AgentView, App},
    widgets::{
        ACCENT, Column, DIM, Page, Panel, SELECTED, STANDARD, field, list_row, missing, panel,
        status_style, table_header, table_row, worded,
    },
};
use crate::{
    collect::agents::Agent,
    store::Snapshot,
    view::{
        Row, agent_rows, clean, fmt_bytes, fmt_duration, no_agents_message, percent, project_name,
        short, total,
    },
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};
use std::{cmp::Ordering, collections::BTreeSet};

/// Expanded containers retain their process rows immediately below the group.
#[allow(clippy::large_enum_variant)]
pub(super) enum Entry<'a> {
    Top(Row<'a>),
    Child(&'a Agent),
}

impl Entry<'_> {
    pub fn agent(&self) -> Option<&Agent> {
        match self {
            Self::Top(Row::Agent(a)) | Self::Child(a) => Some(a),
            Self::Top(Row::Container { .. }) => None,
        }
    }

    fn row(&self, width: u16) -> [String; 8] {
        match self {
            Self::Top(Row::Container {
                label,
                agents,
                cpu,
                rss,
                ..
            }) => [
                "—".into(),
                format!("▸ {label}"),
                format!(
                    "{} agent{}",
                    agents.len(),
                    if agents.len() == 1 { "" } else { "s" }
                ),
                short(cpu, percent),
                short(rss, |n| fmt_bytes(*n)),
                "—".into(),
                "Docker".into(),
                "—".into(),
            ],
            Self::Top(Row::Agent(a)) | Self::Child(a) => [
                a.pid.to_string(),
                if matches!(self, Self::Child(_)) {
                    format!("↳ {}", a.kind.name())
                } else {
                    a.kind.name().into()
                },
                if matches!(self, Self::Child(_)) {
                    marked(a, short(&a.project, project_name))
                } else {
                    short(&a.project, project_name)
                },
                short(&a.cpu_percent, percent),
                short(&a.rss_bytes, |n| fmt_bytes(*n)),
                short(&a.elapsed_secs, |seconds| {
                    if width < 70 {
                        return fmt_duration(*seconds);
                    }
                    format!(
                        "{:02}:{:02}:{:02}",
                        seconds / 3600,
                        (seconds / 60) % 60,
                        seconds % 60
                    )
                }),
                if a.container_id.is_some() {
                    "Docker".into()
                } else {
                    "Host".into()
                },
                a.ppid.to_string(),
            ],
        }
    }
}

pub(super) fn entries<'a>(
    s: &'a Snapshot,
    expanded: &BTreeSet<String>,
    view: AgentView,
    sort: AgentSort,
    filter: &str,
) -> Vec<Entry<'a>> {
    let mut entries = Vec::new();
    match view {
        AgentView::Agent | AgentView::Container => {
            let mut rows: Vec<_> = agent_rows(s).into_iter().map(Entry::Top).collect();
            if sort != AgentSort::Cpu {
                rows.sort_by(|a, b| entry_cmp(a, b, sort));
            }
            for entry in rows {
                if view == AgentView::Container
                    && !matches!(&entry, Entry::Top(Row::Container { .. }))
                {
                    continue;
                }
                let mut children = match &entry {
                    Entry::Top(Row::Container { id, agents, .. }) if expanded.contains(*id) => {
                        agents.iter().copied().map(Entry::Child).collect::<Vec<_>>()
                    }
                    _ => Vec::new(),
                };
                if sort != AgentSort::Cpu {
                    children.sort_by(|a, b| entry_cmp(a, b, sort));
                }
                entries.push(entry);
                entries.extend(children);
            }
        }
        AgentView::Process | AgentView::Project => {
            // Project names are display labels, not repository identities.
            entries.extend(
                s.agents
                    .value
                    .iter()
                    .flat_map(|list| &list.agents)
                    .map(|a| Entry::Top(Row::Agent(a))),
            );
            entries.sort_by(|a, b| entry_cmp(a, b, sort));
        }
    }
    if !filter.is_empty() {
        let needle = filter.to_lowercase();
        entries.retain(|entry| entry_search(entry).to_lowercase().contains(&needle));
    }
    entries
}

fn entry_search(entry: &Entry<'_>) -> String {
    match entry {
        Entry::Top(Row::Agent(agent)) | Entry::Child(agent) => format!(
            "{} {} {} {}",
            agent.kind.name(),
            agent.pid,
            agent.ppid,
            worded(&agent.project, project_name),
        ),
        Entry::Top(Row::Container { label, agents, .. }) => format!(
            "{label} {}",
            agents
                .iter()
                .map(|agent| format!(
                    "{} {}",
                    agent.kind.name(),
                    worded(&agent.project, project_name)
                ))
                .collect::<Vec<_>>()
                .join(" "),
        ),
    }
}

fn entry_cmp(a: &Entry<'_>, b: &Entry<'_>, sort: AgentSort) -> Ordering {
    let cpu = |entry: &Entry<'_>| match entry {
        Entry::Top(Row::Agent(agent)) | Entry::Child(agent) => agent.cpu_percent.value,
        Entry::Top(Row::Container { cpu, .. }) => cpu.value,
    };
    let rss = |entry: &Entry<'_>| match entry {
        Entry::Top(Row::Agent(agent)) | Entry::Child(agent) => agent.rss_bytes.value,
        Entry::Top(Row::Container { rss, .. }) => rss.value,
    };
    let name = |entry: &Entry<'_>| match entry {
        Entry::Top(Row::Agent(agent)) | Entry::Child(agent) => agent.kind.name().to_string(),
        Entry::Top(Row::Container { label, .. }) => label.clone(),
    };
    let project = |entry: &Entry<'_>| match entry {
        Entry::Top(Row::Agent(agent)) | Entry::Child(agent) => worded(&agent.project, project_name),
        Entry::Top(Row::Container { label, .. }) => label.clone(),
    };
    match sort {
        AgentSort::Cpu => cpu(b)
            .unwrap_or_default()
            .total_cmp(&cpu(a).unwrap_or_default()),
        AgentSort::Memory => rss(b).unwrap_or_default().cmp(&rss(a).unwrap_or_default()),
        AgentSort::Name => name(a).cmp(&name(b)),
        AgentSort::Project => project(a).cmp(&project(b)),
    }
}

pub(super) fn find_agent(s: &Snapshot, key: (u32, u64)) -> Option<&Agent> {
    s.agents
        .value
        .as_ref()?
        .agents
        .iter()
        .find(|a| (a.pid, a.start_ticks) == key)
}

fn marked(a: &Agent, project: String) -> String {
    if a.container_id.is_some() {
        format!("{project} (in container)")
    } else {
        project
    }
}

pub(super) fn draw(f: &mut Frame, area: Rect, s: &Snapshot, app: &App) {
    let detail = app.detail.and_then(|key| find_agent(s, key));
    let rail = detail.is_some() && area.width >= STANDARD && area.height >= 9;
    let [listing, detail_area] = if rail {
        super::widgets::columns(area, [3, 2])
    } else {
        [area, area]
    };

    if let Some(agent) = detail {
        detail_page(detail_area, s, agent).draw(f.buffer_mut(), app.selected.unwrap_or(0));
        if !rail {
            return;
        }
    }

    let rows = entries(
        s,
        &app.expanded,
        app.agent_view,
        app.agent_sort,
        &app.filter,
    );
    let selected = detail.map_or(app.selected, |agent| {
        rows.iter().position(|row| {
            row.agent()
                .is_some_and(|a| (a.pid, a.start_ticks) == (agent.pid, agent.start_ticks))
        })
    });
    let boxed = listing.height >= if listing.width < 76 { 10 } else { 9 };
    let stacked_controls = boxed && listing.width < 76;
    let controls_height = if stacked_controls {
        4
    } else if boxed {
        3
    } else {
        1
    };
    let counts_height = if boxed { 2 } else { 0 };
    let [controls, table, counts] = Layout::vertical([
        Constraint::Length(controls_height),
        Constraint::Fill(1),
        Constraint::Length(counts_height),
    ])
    .areas(listing);
    let controls = if boxed {
        panel(f.buffer_mut(), controls, "Controls")
    } else {
        controls
    };
    draw_controls(f, controls, app, stacked_controls);
    if boxed {
        let (count, note) = totals(s);
        f.render_widget(Paragraph::new(vec![count, note]), counts);
    }

    let mut inner = if boxed {
        panel(f.buffer_mut(), table, "Agent Processes")
    } else {
        Rect::new(
            table.x + 1,
            table.y,
            table.width.saturating_sub(1),
            table.height,
        )
    };
    if inner.is_empty() {
        return;
    }
    if rows.is_empty() {
        let message = if !app.filter.is_empty() {
            "No matching agents".to_string()
        } else if s.agents.value.is_some() && app.agent_view == AgentView::Container {
            "No Docker containers observed".to_string()
        } else {
            s.agents
                .value
                .as_ref()
                .and_then(no_agents_message)
                .unwrap_or_else(|| missing(&s.agents))
        };
        f.render_widget(
            Paragraph::new(message).style(DIM).wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }

    let mut cols = agent_columns(inner.width);
    // Project mode is a project-first listing, without grouping by display name.
    let mut order = [0, 1, 2, 3, 4, 5, 6, 7];
    if app.agent_view == AgentView::Project {
        cols[..3].rotate_right(1);
        order[..3].rotate_right(1);
    }
    if inner.height > 1 {
        f.render_widget(table_header(&cols), Rect { height: 1, ..inner });
        inner.y += 1;
        inner.height -= 1;
    }
    let height = usize::from(inner.height);
    let first = selected.map_or(0, |i| (i + 1).saturating_sub(height));
    for ((i, row), y) in rows
        .iter()
        .enumerate()
        .skip(first)
        .zip(inner.y..inner.bottom())
    {
        let mut cells = row.row(inner.width);
        if let Entry::Top(Row::Container { id, .. }) = row
            && app.expanded.contains(*id)
        {
            cells[1] = cells[1].replacen('▸', "▾", 1);
        }
        let text = table_row(
            &cols,
            order.map(|i| {
                let style = match i {
                    6 if cells[i] == "Docker" => ACCENT,
                    0 | 7 => DIM,
                    _ => Style::default(),
                };
                (cells[i].as_str(), style)
            }),
        );
        list_row(f.buffer_mut(), inner, y, text, selected == Some(i));
    }
}

fn agent_columns(width: u16) -> [Column; 8] {
    let width = usize::from(width);
    let pid = if width >= 44 { 7 } else { 0 };
    let parent = if width >= 110 { 7 } else { 0 };
    let elapsed = match width {
        70.. => 11,
        56.. => 7,
        _ => 0,
    };
    let host = if width >= 56 { 6 } else { 0 };
    let rss = if width >= 28 { 5 } else { 0 };
    let name = match width {
        132.. => 26,
        88.. => 19,
        _ => 11,
    };
    let fixed = [pid, name, 6, rss, elapsed, host, parent];
    let project = width
        .saturating_sub(fixed.iter().sum::<usize>() + fixed.iter().filter(|&&w| w > 0).count());
    [
        Column::number("PID", pid),
        Column::text("AGENT", name),
        Column::text("PROJECT", project),
        Column::number("CPU", 6),
        Column::number("RSS", rss),
        Column::number("ELAPSED", elapsed),
        Column::text("HOST", host),
        Column::number("PPID", parent),
    ]
}

fn draw_controls(f: &mut Frame, area: Rect, app: &App, stacked: bool) {
    let views = [
        (AgentView::Process, "Process"),
        (AgentView::Project, "Project"),
        (AgentView::Agent, "Agent"),
        (AgentView::Container, "Container"),
    ];
    let mut modes = vec![Span::styled("View: ", DIM)];
    for (view, name) in views {
        let selected = app.agent_view == view;
        let label = if selected {
            format!("[{name}]")
        } else {
            name.into()
        };
        modes.push(Span::styled(
            label,
            if selected { SELECTED } else { Style::default() },
        ));
        modes.push(Span::raw("  "));
    }
    let sort = match app.agent_sort {
        AgentSort::Cpu => "CPU ↓",
        AgentSort::Memory => "RSS ↓",
        AgentSort::Name => "Name ↑",
        AgentSort::Project => "Project ↑",
    };
    let filter = if app.filtering {
        format!("/{}_", clean(&app.filter))
    } else if app.filter.is_empty() {
        "All".into()
    } else {
        format!("/{}", clean(&app.filter))
    };
    let settings = vec![
        Span::styled("Sort: ", DIM),
        Span::raw(sort),
        Span::styled("   Filter: ", DIM),
        Span::raw(filter),
    ];
    let lines = if stacked {
        vec![Line::from(modes), Line::from(settings)]
    } else {
        modes.extend(settings);
        vec![Line::from(modes)]
    };
    f.render_widget(Paragraph::new(lines), area);
}

fn totals(s: &Snapshot) -> (Line<'static>, Line<'static>) {
    let Some(list) = &s.agents.value else {
        return (
            Line::styled(missing(&s.agents), status_style(s.agents.status)),
            Line::default(),
        );
    };
    let count = worded(&s.agents, |list| {
        let (live, zombies) = (list.agents.len(), list.zombies);
        if list.is_complete() {
            format!("{live} live, {zombies} zombies")
        } else {
            format!("{live}+ partial live, {zombies}+ zombies")
        }
    });
    let counts = if list.is_complete() && !list.agents.is_empty() {
        let host = list
            .agents
            .iter()
            .filter(|a| a.container_id.is_none())
            .count();
        let cpu = total(
            &list
                .agents
                .iter()
                .map(|a| &a.cpu_percent)
                .collect::<Vec<_>>(),
        );
        let rss = total(&list.agents.iter().map(|a| &a.rss_bytes).collect::<Vec<_>>());
        format!(
            "{count}  ·  Host {host} / Docker {}  ·  CPU {}  ·  RSS ~{}",
            list.agents.len() - host,
            short(&cpu, percent),
            short(&rss, |n| fmt_bytes(*n))
        )
    } else {
        count
    };
    (
        Line::raw(counts),
        Line::styled(
            "CPU: 1 core = 100%   ·   RSS may include shared memory",
            DIM,
        ),
    )
}

pub(super) fn detail_page(area: Rect, s: &Snapshot, a: &Agent) -> Page {
    let mut lines = vec![
        field("PID:", a.pid.to_string()),
        field("PPID:", a.ppid.to_string()),
        field("CPU (1 core):", worded(&a.cpu_percent, percent)),
        field("RSS:", worded(&a.rss_bytes, |n| fmt_bytes(*n))),
        field("Elapsed:", worded(&a.elapsed_secs, |n| fmt_duration(*n))),
        field("Project:", marked(a, worded(&a.project, project_name))),
    ];
    let id = a.container_id.as_deref();
    let container = id.and_then(|id| {
        agent_rows(s).into_iter().find_map(|row| match row {
            Row::Container {
                id: found, label, ..
            } if found == id => Some(label),
            _ => None,
        })
    });
    if let Some(name) = container {
        lines.push(field("Container:", name));
    } else {
        lines.push(field("Environment:", "Host".into()));
    }
    lines.push(field("Activity:", worded(&a.activity, |a| clean(a))));
    let mut page = Page::new(area);
    page.row([1], |_| {
        [Panel::new(
            format!("Agent Details: {}", a.kind.name()),
            lines,
        )]
    });
    page
}
