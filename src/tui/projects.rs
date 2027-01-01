//! Repositories with observed agents, grouped by identity as on the Agents screen.

use super::{
    agents::{self, Entry, Group, GroupKey},
    app::{App, Target},
    item_page,
    widgets::{
        Column, DIM, Page, Panel, field, field_wrapped, list_regions, missing, rest, select_table,
        severity_style, status_style, table_row, worded,
    },
};
use crate::{
    collect::{agents::Agent, repository::DirectoryId},
    history::History,
    model::Observed,
    store::Snapshot,
    view::{
        agent_warnings, clean, fit_head, fmt_bytes, fmt_duration, no_agents_message, percent,
        short, total,
    },
};
use ratatui::{Frame, layout::Rect, style::Style, text::Line, widgets::Paragraph};
use std::cmp::Reverse;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectSort {
    #[default]
    Name,
    Agents,
    Cpu,
    Rss,
    Warnings,
}

impl ProjectSort {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Name => Self::Agents,
            Self::Agents => Self::Cpu,
            Self::Cpu => Self::Rss,
            Self::Rss => Self::Warnings,
            Self::Warnings => Self::Name,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Name => "Name ↑",
            Self::Agents => "Agents ↓",
            Self::Cpu => "CPU ↓",
            Self::Rss => "RSS ↓",
            Self::Warnings => "Warnings ↓",
        }
    }
}

struct Project<'a> {
    /// None for the agents whose repository is not verified
    group: Option<Group<'a>>,
    id: Option<DirectoryId>,
    name: String,
    agents: Vec<&'a Agent>,
    cpu: Observed<f64>,
    rss: Observed<u64>,
    warnings: usize,
}

fn project<'a>(
    s: &Snapshot,
    group: Option<Group<'a>>,
    name: String,
    agents: Vec<&'a Agent>,
) -> Project<'a> {
    let id = group.as_ref().and_then(|g| match g.key {
        GroupKey::Repository(id) => Some(id),
        GroupKey::Worktree(..) => None,
    });
    let cpu = total(&agents.iter().map(|a| &a.cpu_percent).collect::<Vec<_>>());
    let rss = total(&agents.iter().map(|a| &a.rss_bytes).collect::<Vec<_>>());
    let warnings = agents
        .iter()
        .map(|a| agent_warnings(&s.notices, a).count())
        .sum();
    Project {
        group,
        id,
        name,
        agents,
        cpu,
        rss,
        warnings,
    }
}

/// The unverified agents stay last, as one row that is no repository
fn listed<'a>(s: &'a Snapshot, sort: ProjectSort) -> Vec<Project<'a>> {
    let tags = agents::group_identity_tags(s, false);
    let mut list = Vec::new();
    let mut unverified = Vec::new();
    for entry in agents::repository_entries(s, false) {
        match entry {
            Entry::Group(group) => {
                let mut name = group.name();
                if let Some(tag) = tags.get(&group.key) {
                    name = format!("#{tag} {name}");
                }
                let members = group.agents.clone();
                list.push(project(s, Some(group), name, members));
            }
            Entry::Unknown(agent) => unverified.push(agent),
            Entry::Top(_) | Entry::Child(_) => {}
        }
    }
    list.sort_by(|a, b| {
        match sort {
            ProjectSort::Name => std::cmp::Ordering::Equal,
            ProjectSort::Agents => b.agents.len().cmp(&a.agents.len()),
            // Values that are not totals go last
            ProjectSort::Cpu => match (a.cpu.value, b.cpu.value) {
                (Some(a), Some(b)) => b.total_cmp(&a),
                (a, b) => b.is_some().cmp(&a.is_some()),
            },
            ProjectSort::Rss => Reverse(a.rss.value).cmp(&Reverse(b.rss.value)),
            ProjectSort::Warnings => b.warnings.cmp(&a.warnings),
        }
        .then_with(|| a.name.cmp(&b.name))
    });
    if !unverified.is_empty() {
        list.push(project(s, None, "Unknown".into(), unverified));
    }
    list
}

pub(super) fn keys(s: &Snapshot, app: &App) -> Vec<Target> {
    listed(s, app.project_sort)
        .into_iter()
        .map(|p| Target::Project(p.id))
        .collect()
}

fn warning_text(s: &Snapshot, agent: &Agent) -> Vec<String> {
    agent_warnings(&s.notices, agent)
        .map(|n| format!("{} {}", n.severity.label(), n.kind.label()))
        .collect()
}

fn agent_lines(lines: &mut Vec<Line<'static>>, s: &Snapshot, a: &Agent, width: u16) {
    let branch = agents::verified(a).map_or("Unknown", |r| r.head.label());
    lines.extend(field_wrapped(
        "Agent:",
        format!(
            "{} #{} · state {} · CPU {} · RSS {} · up {}",
            a.kind.name(),
            a.pid,
            a.state,
            worded(&a.cpu_percent, percent),
            worded(&a.rss_bytes, |n| fmt_bytes(*n)),
            worded(&a.elapsed_secs, |n| fmt_duration(*n)),
        ),
        width,
    ));
    let mut text = format!("branch {}", clean(branch));
    for warning in warning_text(s, a) {
        text.push_str(&format!(" · ! {warning}"));
    }
    lines.extend(field_wrapped(" ", text, width));
}

pub(super) fn detail_page(area: Rect, s: &Snapshot, target: &Target) -> Option<Page> {
    let Target::Project(id) = target else {
        return None;
    };
    let found = listed(s, ProjectSort::Name)
        .into_iter()
        .find(|p| p.id == *id)?;
    let width = area.width.saturating_sub(4);
    let mut lines = Vec::new();
    if let Some(group) = &found.group {
        let worktrees = group.worktrees();
        for (tree_id, repo) in &worktrees {
            if let Some(tree) = &repo.worktree {
                lines.extend(field_wrapped(
                    "Worktree:",
                    format!(
                        "{} · {}",
                        agents::path_name(&tree.root),
                        clean(group.worktree_head(*tree_id))
                    ),
                    width,
                ));
            }
        }
        if worktrees.is_empty() {
            lines.push(field("Worktree:", "Bare repository".into()));
        }
    } else {
        lines.extend(field_wrapped(
            "Unverified:",
            "repository unknown; not attributed to any project".into(),
            width,
        ));
    }
    for agent in &found.agents {
        agent_lines(&mut lines, s, agent, width);
    }
    lines.push(field("Agents observed:", found.agents.len().to_string()));
    lines.push(field("CPU (1 core):", worded(&found.cpu, percent)));
    lines.push(field("RSS~:", worded(&found.rss, |n| fmt_bytes(*n))));
    lines.push(Line::styled("RSS may count shared memory twice", DIM));
    if let Some(group) = &found.group {
        lines.extend(field_wrapped(
            "Repository:",
            group.repo.root.display().to_string(),
            width,
        ));
    }
    let mut page = Page::new(area);
    page.row([1], |_| {
        [Panel::new(format!("Project: {}", found.name), lines)]
    });
    Some(page)
}

pub(super) fn draw(f: &mut Frame, area: Rect, s: &Snapshot, h: &History, app: &App, boot_ms: u64) {
    let [header, table, preview] = list_regions(area, 2.min(area.height.saturating_sub(2)));
    let list = listed(s, app.project_sort);
    let summary = match &s.agents.value {
        Some(agents) => {
            let repos = list.iter().filter(|p| p.group.is_some()).count();
            let partial = if agents.is_complete() {
                ""
            } else {
                " · partial scan"
            };
            format!(
                "{repos} repositories with observed agents{partial}  ·  Sort: {}",
                app.project_sort.label()
            )
        }
        None => format!("Agents {}", missing(&s.agents)),
    };
    let lines = vec![
        Line::styled(summary, status_style(s.agents.status)),
        Line::styled(
            "Only worktrees with observed agents · RSS~ may count shared memory twice",
            DIM,
        ),
    ];
    f.render_widget(Paragraph::new(lines), header);
    if list.is_empty() {
        let message = s
            .agents
            .value
            .as_ref()
            .and_then(no_agents_message)
            .unwrap_or_else(|| missing(&s.agents));
        let lines = field_wrapped("Projects:", message, table.width);
        f.render_widget(Paragraph::new(lines), table);
        return;
    }
    let width = table.width.saturating_sub(4);
    let trees = if width >= 56 { 9 } else { 0 };
    let cpu = if width >= 32 { 6 } else { 0 };
    let rss = if width >= 40 { 6 } else { 0 };
    let name = rest(width, &[trees, 6, cpu, rss, 5]).min(40);
    let columns = [
        Column::text("REPOSITORY", name),
        Column::number("ACTIVE WT", trees),
        Column::number("AGENTS", 6),
        Column::number("CPU", cpu),
        Column::number("RSS~", rss),
        Column::number("WARN", 5),
    ];
    let selected = app.selected.filter(|&i| i < list.len());
    select_table(
        f.buffer_mut(),
        table,
        "Repositories",
        &columns,
        list.len(),
        selected,
        |i| {
            let p = &list[i];
            let worst = p
                .agents
                .iter()
                .flat_map(|a| agent_warnings(&s.notices, a))
                .map(|n| n.severity)
                .max();
            table_row(
                &columns,
                [
                    (fit_head(&p.name, name).as_str(), Style::default()),
                    (
                        &p.group
                            .as_ref()
                            .map_or_else(|| "-".into(), |g| g.worktrees().len().to_string()),
                        DIM,
                    ),
                    (&p.agents.len().to_string(), Style::default()),
                    (&short(&p.cpu, percent), status_style(p.cpu.status)),
                    (
                        &short(&p.rss, |n| fmt_bytes(*n)),
                        status_style(p.rss.status),
                    ),
                    (
                        &p.warnings.to_string(),
                        worst.map(severity_style).unwrap_or(DIM),
                    ),
                ],
            )
        },
    );
    let target = Target::Project(list[selected.unwrap_or(0)].id);
    if let Some(page) = item_page(preview, s, h, boot_ms, app.screen, &target) {
        page.draw(f.buffer_mut(), 0);
    }
}
