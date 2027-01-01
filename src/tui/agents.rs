use super::{
    app::{AgentSort, AgentView, App},
    widgets::{
        ACCENT, Column, DIM, Page, Panel, SELECTED, STANDARD, field, field_wrapped, list_row,
        master_detail, missing, panel, severity_style, status_style, table_area, table_header,
        table_row, worded,
    },
};
use crate::{
    collect::{
        agents::{Agent, Environment},
        docker::Container,
        repository::{DirectoryId, Repository, WorktreeId},
    },
    model::{Observed, Status},
    notices::{NoticeState, NoticeTarget},
    store::Snapshot,
    view::{
        Row, agent_rows, agent_warnings, clean, fmt_bytes, fmt_duration, no_agents_message,
        percent, project_name, short, total, tree_cpu, tree_rss,
    },
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GroupKey {
    Repository(DirectoryId),
    Worktree(DirectoryId, WorktreeId),
}

pub(super) struct Group<'a> {
    pub key: GroupKey,
    pub repo: &'a Repository,
    pub agents: Vec<&'a Agent>,
    pub cpu: Observed<f64>,
    pub rss: Observed<u64>,
}

impl Group<'_> {
    pub fn name(&self) -> String {
        match self.key {
            GroupKey::Worktree(..) => {
                path_name(&self.repo.worktree.as_ref().expect("worktree group").root)
            }
            GroupKey::Repository(_) => path_name(&self.repo.root),
        }
    }

    fn kinds(&self) -> String {
        self.agents
            .iter()
            .map(|a| a.kind.name())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn worktrees(&self) -> BTreeMap<WorktreeId, &Repository> {
        self.agents
            .iter()
            .filter_map(|a| {
                let repo = verified(a)?;
                Some((repo.worktree.as_ref()?.id, repo))
            })
            .collect()
    }

    fn head(&self) -> &str {
        let head = &self.repo.head;
        if self
            .agents
            .iter()
            .filter_map(|a| verified(a))
            .all(|r| r.head == *head)
        {
            head.label()
        } else {
            "Changed during scan"
        }
    }

    pub fn worktree_head(&self, id: WorktreeId) -> &str {
        let mut repos = self.agents.iter().filter_map(|agent| {
            let repo = verified(agent)?;
            (repo.worktree.as_ref()?.id == id).then_some(repo)
        });
        let Some(first) = repos.next() else {
            return "n/a";
        };
        if repos.all(|repo| repo.head == first.head) {
            first.head.label()
        } else {
            "Changed during scan"
        }
    }
}

pub(super) fn path_name(path: &Path) -> String {
    clean(
        &path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy(),
    )
}

pub(super) fn verified(agent: &Agent) -> Option<&Repository> {
    agent
        .repository
        .value
        .as_deref()
        .filter(|_| agent.repository.status == Status::Ok && agent.environment == Environment::Host)
}

pub(super) fn repository_entries(s: &Snapshot, worktree: bool) -> Vec<Entry<'_>> {
    let mut groups = BTreeMap::<GroupKey, (&Repository, Vec<&Agent>)>::new();
    let mut entries = Vec::new();
    for agent in s.agents.value.iter().flat_map(|list| &list.agents) {
        let identity = verified(agent).and_then(|repo| {
            let key = if worktree {
                GroupKey::Worktree(repo.id, repo.worktree.as_ref()?.id)
            } else {
                GroupKey::Repository(repo.id)
            };
            Some((key, repo))
        });
        if let Some((key, repo)) = identity {
            groups
                .entry(key)
                .or_insert_with(|| (repo, Vec::new()))
                .1
                .push(agent);
        } else {
            entries.push(Entry::Unknown(agent));
        }
    }
    entries.extend(groups.into_iter().map(|(key, (repo, agents))| {
        let cpu = total(&agents.iter().map(|a| &a.cpu_percent).collect::<Vec<_>>());
        let rss = total(&agents.iter().map(|a| &a.rss_bytes).collect::<Vec<_>>());
        Entry::Group(Group {
            key,
            repo,
            agents,
            cpu,
            rss,
        })
    }));
    entries
}

pub(super) fn find_group(s: &Snapshot, key: GroupKey) -> Option<Group<'_>> {
    repository_entries(s, matches!(key, GroupKey::Worktree(..)))
        .into_iter()
        .find_map(|entry| match entry {
            Entry::Group(group) if group.key == key => Some(group),
            _ => None,
        })
}

/// Expanded containers retain their process rows immediately below the group.
#[allow(clippy::large_enum_variant)]
pub(super) enum Entry<'a> {
    Top(Row<'a>),
    Child(&'a Agent),
    Group(Group<'a>),
    Unknown(&'a Agent),
}

impl Entry<'_> {
    pub fn agent(&self) -> Option<&Agent> {
        match self {
            Self::Top(Row::Agent(a)) | Self::Child(a) | Self::Unknown(a) => Some(a),
            Self::Top(Row::Container { .. }) | Self::Group(_) => None,
        }
    }

    /// The agents this row stands for
    fn agents(&self) -> Vec<&Agent> {
        match self {
            Self::Top(Row::Container { agents, .. }) => agents.clone(),
            Self::Group(group) => group.agents.clone(),
            _ => self.agent().into_iter().collect(),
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
                a.environment.label().into(),
                a.ppid.to_string(),
            ],
            Self::Group(_) | Self::Unknown(_) => unreachable!("group table uses its own columns"),
        }
    }
}

pub(super) fn named_rows(s: &Snapshot) -> Vec<Row<'_>> {
    let mut rows = agent_rows(s);
    for row in &mut rows {
        if let Row::Container { id, label, .. } = row
            && let Some(c) = observed_container(s, id)
        {
            *label = observed_container_name(s, c);
        }
    }
    rows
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
            let mut rows: Vec<_> = named_rows(s).into_iter().map(Entry::Top).collect();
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
        AgentView::Process => {
            entries.extend(
                s.agents
                    .value
                    .iter()
                    .flat_map(|list| &list.agents)
                    .map(|a| Entry::Top(Row::Agent(a))),
            );
            entries.sort_by(|a, b| entry_cmp(a, b, sort));
        }
        AgentView::Project | AgentView::Worktree => {
            entries = repository_entries(s, view == AgentView::Worktree);
        }
    }
    if !filter.is_empty() {
        let needle = filter.to_lowercase();
        entries.retain(|entry| entry_search(entry).to_lowercase().contains(&needle));
    }
    if matches!(view, AgentView::Project | AgentView::Worktree) {
        entries.sort_by(|a, b| entry_cmp(a, b, sort));
    }
    entries
}

fn entry_search(entry: &Entry<'_>) -> String {
    match entry {
        Entry::Top(Row::Agent(agent)) | Entry::Child(agent) | Entry::Unknown(agent) => {
            agent_search(agent)
        }
        Entry::Top(Row::Container {
            id, label, agents, ..
        }) => format!(
            "{label} {id} {}",
            agents
                .iter()
                .map(|agent| agent_search(agent))
                .collect::<Vec<_>>()
                .join(" "),
        ),
        Entry::Group(group) => group
            .agents
            .iter()
            .map(|agent| agent_search(agent))
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn agent_search(agent: &Agent) -> String {
    let mut text = format!(
        "{} {} {} {} {}",
        agent.kind.name(),
        agent.pid,
        agent.ppid,
        worded(&agent.project, project_name),
        agent.environment.label()
    );
    if let Some(repo) = verified(agent) {
        use std::fmt::Write;
        let _ = write!(
            text,
            " {} {} {}",
            repo.root.display(),
            repo.head.label(),
            repo.worktree
                .as_ref()
                .map_or(Path::new(""), |w| w.root.as_path())
                .display()
        );
    }
    text
}

fn entry_cmp(a: &Entry<'_>, b: &Entry<'_>, sort: AgentSort) -> Ordering {
    let cpu = |entry: &Entry<'_>| match entry {
        Entry::Top(Row::Agent(agent)) | Entry::Child(agent) | Entry::Unknown(agent) => {
            agent.cpu_percent.value
        }
        Entry::Top(Row::Container { cpu, .. }) => cpu.value,
        Entry::Group(g) => g.cpu.value,
    };
    let rss = |entry: &Entry<'_>| match entry {
        Entry::Top(Row::Agent(agent)) | Entry::Child(agent) | Entry::Unknown(agent) => {
            agent.rss_bytes.value
        }
        Entry::Top(Row::Container { rss, .. }) => rss.value,
        Entry::Group(g) => g.rss.value,
    };
    let name = |entry: &Entry<'_>| match entry {
        Entry::Top(Row::Agent(agent)) | Entry::Child(agent) | Entry::Unknown(agent) => {
            agent.kind.name().to_string()
        }
        Entry::Top(Row::Container { label, .. }) => label.clone(),
        Entry::Group(g) => g.name(),
    };
    let project = |entry: &Entry<'_>| match entry {
        Entry::Top(Row::Agent(agent)) | Entry::Child(agent) | Entry::Unknown(agent) => {
            worded(&agent.project, project_name)
        }
        Entry::Top(Row::Container { label, .. }) => label.clone(),
        Entry::Group(g) => path_name(&g.repo.root),
    };
    match sort {
        AgentSort::Cpu => match (cpu(b), cpu(a)) {
            (Some(b), Some(a)) => b.total_cmp(&a),
            (b, a) => b.is_some().cmp(&a.is_some()),
        },
        AgentSort::Memory => rss(b).cmp(&rss(a)),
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

fn observed_container<'a>(s: &'a Snapshot, id: &str) -> Option<&'a Container> {
    let mut matches = s
        .containers
        .value
        .as_ref()?
        .iter()
        .filter(|c| c.id == id && !id.is_empty());
    let first = matches.next()?;
    (matches.next().is_none() && !first.name.is_empty()).then_some(first)
}

fn observed_container_name(s: &Snapshot, container: &Container) -> String {
    if s.containers.status == Status::Stale {
        format!("{}~", container.name)
    } else {
        container.name.clone()
    }
}

fn agent_preview(area: Rect, s: &Snapshot, a: &Agent) -> Page {
    let mut page = Page::spaced(area);
    page.row([1], |_| {
        let mut lines = vec![
            field(
                "PID:",
                format!("{} · state {} · {}", a.pid, a.state, a.environment.label()),
            ),
            field(
                "CPU / RSS:",
                format!(
                    "{} · {}",
                    worded(&a.cpu_percent, percent),
                    worded(&a.rss_bytes, |n| fmt_bytes(*n))
                ),
            ),
            field("Elapsed:", worded(&a.elapsed_secs, |n| fmt_duration(*n))),
            field("Project:", marked(a, worded(&a.project, project_name))),
        ];
        if let Some(repo) = verified(a) {
            lines.push(field("Repository:", repo.root.display().to_string()));
            lines.push(field("Head:", repo.head.label().into()));
            lines.push(field(
                "Worktree:",
                repo.worktree.as_ref().map_or_else(
                    || "Bare repository".into(),
                    |tree| tree.root.display().to_string(),
                ),
            ));
        } else {
            lines.push(field("Repository:", missing(&a.repository)));
        }
        if let Some(id) = a.container_id.as_deref() {
            lines.push(field("Container:", container_name(s, id)));
        }
        if let Some(n) = agent_warnings(&s.notices, a).next() {
            lines.push(Line::styled(clean(&n.summary), severity_style(n.severity)));
        }
        [Panel::new(
            format!("Agent Details: {}", a.kind.name()),
            lines,
        )]
    });
    let line_limit = page.remaining_panel_lines().min(14);
    if line_limit > 0 {
        page.row([1], |[width]| {
            let mut lines = Vec::new();
            process_tree_lines(&mut lines, a, width, line_limit);
            [Panel::new("Process Tree", lines)]
        });
    }
    page
}

fn container_name(s: &Snapshot, id: &str) -> String {
    observed_container(s, id).map_or_else(
        || crate::view::container_label(id, &s.container_names),
        |c| observed_container_name(s, c),
    )
}

fn preview(area: Rect, s: &Snapshot, row: &Entry<'_>) -> Page {
    match row {
        Entry::Group(group) => group_page(area, group),
        Entry::Top(Row::Container {
            id, label, agents, ..
        }) => {
            let mut page = Page::spaced(area);
            page.row([1], |[width]| {
                let mut lines = field_wrapped("Container:", label.clone(), width);
                if let Some(container) = observed_container(s, id)
                    && let Some(project) = &container.compose_project
                {
                    lines.extend(field_wrapped("Compose project:", project.clone(), width));
                }
                let kinds: BTreeSet<_> = agents.iter().map(|a| a.kind.name()).collect();
                lines.push(field(
                    "Live agents:",
                    format!(
                        "{} · {}",
                        agents.len(),
                        kinds.into_iter().collect::<Vec<_>>().join(", ")
                    ),
                ));
                lines.push(Line::styled("Enter to toggle processes", DIM));
                [Panel::new("Container Agents", lines)]
            });
            page
        }
        _ => agent_preview(area, s, row.agent().expect("agent entry")),
    }
}

pub(super) fn draw(f: &mut Frame, area: Rect, s: &Snapshot, app: &App) {
    let detail = app.detail.and_then(|key| find_agent(s, key));
    let group = app.group_detail.and_then(|key| find_group(s, key));
    let open = detail.is_some() || group.is_some();
    let [listing, detail_area] = detail_regions(area, open);
    if let Some(agent) = detail {
        detail_page(detail_area, s, agent).draw(f.buffer_mut(), app.selected.unwrap_or(0));
    } else if let Some(group) = &group {
        group_page(detail_area, group).draw(f.buffer_mut(), app.selected.unwrap_or(0));
    }
    if open && listing == detail_area {
        return;
    }

    let rows = entries(
        s,
        &app.expanded,
        app.agent_view,
        app.agent_sort,
        &app.filter,
    );
    let selected = if let Some(agent) = detail {
        rows.iter().position(|row| {
            row.agent()
                .is_some_and(|a| (a.pid, a.start_ticks) == (agent.pid, agent.start_ticks))
        })
    } else if let Some(group) = group {
        rows.iter()
            .position(|row| matches!(row, Entry::Group(g) if g.key == group.key))
    } else {
        app.selected
    };
    let boxed = listing.height >= if listing.width < 76 { 10 } else { 9 };
    let stacked_controls = boxed && listing.width < 100;
    let controls_height = if stacked_controls {
        4
    } else if boxed {
        3
    } else {
        1
    };
    let counts_height = if boxed { 2 } else { 0 };
    let [counts, controls, table] = Layout::vertical([
        Constraint::Length(counts_height),
        Constraint::Length(controls_height),
        Constraint::Fill(1),
    ])
    .areas(listing);
    let controls = if boxed {
        panel(f.buffer_mut(), controls, "Controls")
    } else {
        controls
    };
    draw_controls(f, controls, app, stacked_controls);
    if boxed {
        let (count, note) = totals(s, app.agent_view);
        f.render_widget(Paragraph::new(vec![count, note]), counts);
    }
    let table = if !open && let Some([left, right]) = master_detail(table) {
        if let Some(row) = rows.get(selected.unwrap_or(0)) {
            preview(right, s, row).draw(f.buffer_mut(), 0);
        }
        left
    } else {
        table
    };
    let table = table_area(table, rows.len());

    let grouping = matches!(app.agent_view, AgentView::Project | AgentView::Worktree);
    let worktrees = app.agent_view == AgentView::Worktree;
    let mut inner = if boxed {
        let title = match app.agent_view {
            AgentView::Project => "Repositories",
            AgentView::Worktree => "Worktrees",
            _ => "Agent Processes",
        };
        panel(f.buffer_mut(), table, title)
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

    let cols = if grouping {
        group_columns(inner.width, worktrees)
    } else {
        agent_columns(inner.width)
    };
    if inner.height > 1 {
        f.render_widget(table_header(&cols), Rect { height: 1, ..inner });
        inner.y += 1;
        inner.height -= 1;
    }
    let height = usize::from(inner.height);
    let first = selected.map_or(0, |i| (i + 1).saturating_sub(height));
    let identity_tags = group_identity_tags(s, worktrees);
    for ((i, row), y) in rows
        .iter()
        .enumerate()
        .skip(first)
        .zip(inner.y..inner.bottom())
    {
        let mut cells = if grouping {
            group_cells(row, worktrees, cols[0].width, &identity_tags)
        } else {
            row.row(inner.width)
        };
        if let Entry::Top(Row::Container { id, .. }) = row
            && app.expanded.contains(*id)
        {
            cells[1] = cells[1].replacen('▸', "▾", 1);
        }
        let severity = row
            .agents()
            .iter()
            .flat_map(|a| agent_warnings(&s.notices, a))
            .map(|n| n.severity)
            .max();
        let marked_cell = usize::from(!grouping);
        if severity.is_some() {
            cells[marked_cell] = format!("! {}", cells[marked_cell]);
        }
        let text = table_row(
            &cols,
            cells.iter().enumerate().map(|(i, cell)| {
                let style = match i {
                    _ if i == marked_cell && severity.is_some() => {
                        severity.map(severity_style).unwrap_or_default()
                    }
                    _ if cell == "Docker" => ACCENT,
                    0 | 7 if !grouping => DIM,
                    _ => Style::default(),
                };
                (cell.as_str(), style)
            }),
        );
        list_row(f.buffer_mut(), inner, y, text, selected == Some(i));
    }
}

pub(super) fn detail_regions(area: Rect, open: bool) -> [Rect; 2] {
    if open && area.width >= STANDARD && area.height >= 9 {
        super::widgets::columns(area, [3, 2])
    } else {
        [area, area]
    }
}

fn group_columns(width: u16, worktrees: bool) -> [Column; 8] {
    let width = usize::from(width);
    let rss = if width >= 28 { 7 } else { 0 };
    let context = match (worktrees, width) {
        (true, 64..) => (width / 3).min(40),
        (_, 53..) => (width / 4).min(25),
        _ => 0,
    };
    let related = if worktrees && width >= 78 {
        (width / 5).min(24)
    } else {
        0
    };
    let env = if width >= 65 { 7 } else { 0 };
    let count = if width >= 37 { 6 } else { 0 };
    let trees = if !worktrees && width >= 60 { 9 } else { 0 };
    let fixed = [count, 7, rss, trees, context, related, env];
    let name = width
        .saturating_sub(fixed.iter().filter(|&&n| n > 0).map(|n| n + 1).sum())
        .min(32);
    [
        Column::text(if worktrees { "WORKTREE" } else { "REPOSITORY" }, name),
        Column::number("AGENTS", count),
        Column::number("CPU/1C", 7),
        Column::number("RSS~", rss),
        Column::number("WORKTREES", trees),
        Column::text(if worktrees { "BRANCH" } else { "AGENT TYPES" }, context),
        Column::text("REPOSITORY", related),
        Column::text("ENV", env),
    ]
}

fn group_cells(
    row: &Entry<'_>,
    worktrees: bool,
    name_width: usize,
    identity_tags: &BTreeMap<GroupKey, usize>,
) -> [String; 8] {
    if let Entry::Group(group) = row {
        let name = group.name();
        let name = if let Some(tag) = identity_tags.get(&group.key) {
            let tag = format!("#{tag} ");
            let room = name_width.saturating_sub(tag.len());
            format!("{tag}{}", crate::view::fit_head(&name, room))
        } else {
            name
        };
        [
            name,
            group.agents.len().to_string(),
            short(&group.cpu, percent),
            short(&group.rss, |n| fmt_bytes(*n)),
            if worktrees {
                String::new()
            } else {
                group.worktrees().len().to_string()
            },
            if worktrees {
                clean(group.head())
            } else {
                group.kinds()
            },
            path_name(&group.repo.root),
            "Host".into(),
        ]
    } else if let Entry::Unknown(agent) = row {
        let label = if worktrees && verified(agent).is_some_and(|repo| repo.worktree.is_none()) {
            "Bare"
        } else {
            "Unknown"
        };
        [
            format!("{label} #{}", agent.pid),
            "1".into(),
            short(&agent.cpu_percent, percent),
            short(&agent.rss_bytes, |n| fmt_bytes(*n)),
            "—".into(),
            if worktrees {
                "—".into()
            } else {
                agent.kind.name().into()
            },
            worded(&agent.project, project_name),
            agent.environment.label().into(),
        ]
    } else {
        unreachable!("process entries use their own columns")
    }
}

pub(super) fn group_identity_tags(s: &Snapshot, worktrees: bool) -> BTreeMap<GroupKey, usize> {
    let mut names = BTreeMap::<String, Vec<GroupKey>>::new();
    for entry in repository_entries(s, worktrees) {
        if let Entry::Group(group) = entry {
            names.entry(group.name()).or_default().push(group.key);
        }
    }
    let mut tags = BTreeMap::new();
    for keys in names.into_values().filter(|keys| keys.len() > 1) {
        for (index, key) in keys.into_iter().enumerate() {
            tags.insert(key, index + 1);
        }
    }
    tags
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
    let host = if width >= 56 { 7 } else { 0 };
    let rss = if width >= 28 { 5 } else { 0 };
    let fixed = [pid, 6, rss, elapsed, host, parent];
    let available = width.saturating_sub(fixed.iter().filter(|&&w| w > 0).map(|w| w + 1).sum());
    let name = (available * 3 / 5).clamp(11, 28).min(available);
    let project = available.saturating_sub(name + 1).min(32);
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
        (AgentView::Worktree, "Worktree"),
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

fn totals(s: &Snapshot, view: AgentView) -> (Line<'static>, Line<'static>) {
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
    let coverage = if matches!(view, AgentView::Project | AgentView::Worktree) {
        let mut repos = BTreeSet::new();
        let mut trees = BTreeSet::new();
        let mut unidentified = 0;
        for agent in &list.agents {
            if let Some(repo) = verified(agent) {
                repos.insert(repo.id);
                if let Some(tree) = &repo.worktree {
                    trees.insert((repo.id, tree.id));
                }
            } else {
                unidentified += 1;
            }
        }
        format!(
            "{} repos / {} worktrees observed  ·  {unidentified} unverified  ·  {count}",
            repos.len(),
            trees.len()
        )
    } else if list.is_complete() && !list.agents.is_empty() {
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
        let unclassified = if unknown == 0 {
            String::new()
        } else {
            format!(" / Unknown {unknown}")
        };
        let cpu = total(
            &list
                .agents
                .iter()
                .map(|a| &a.cpu_percent)
                .collect::<Vec<_>>(),
        );
        let rss = total(&list.agents.iter().map(|a| &a.rss_bytes).collect::<Vec<_>>());
        format!(
            "{count}  ·  Host {host} / Docker {docker}{unclassified}  ·  CPU {}  ·  RSS ~{}",
            short(&cpu, percent),
            short(&rss, |n| fmt_bytes(*n))
        )
    } else {
        count
    };
    (
        Line::raw(coverage),
        Line::styled(
            "CPU: 1 core = 100%   ·   RSS may include shared memory",
            DIM,
        ),
    )
}

pub(super) fn detail_page(area: Rect, s: &Snapshot, a: &Agent) -> Page {
    let mut page = Page::spaced(area);
    let width = page.content_width();
    let mut lines = Vec::new();
    for n in &s.notices {
        let own = matches!(
            n.target,
            NoticeTarget::Agent { pid, start_ticks } if (pid, start_ticks) == (a.pid, a.start_ticks)
        );
        if own && n.state != NoticeState::Resolved {
            let label = format!("{} {}:", n.severity.label(), n.state.label());
            lines.extend(field_wrapped(&label, n.summary.clone(), width));
            for evidence in &n.evidence {
                lines.extend(field_wrapped("  -", evidence.clone(), width));
            }
        }
    }
    lines.extend([
        field("PID:", a.pid.to_string()),
        field("PPID:", a.ppid.to_string()),
        field("Start ticks:", a.start_ticks.to_string()),
        field("CPU (1 core):", worded(&a.cpu_percent, percent)),
        field("RSS:", worded(&a.rss_bytes, |n| fmt_bytes(*n))),
        field("Elapsed:", worded(&a.elapsed_secs, |n| fmt_duration(*n))),
        field("Project:", marked(a, worded(&a.project, project_name))),
    ]);
    lines.push(field("State:", a.state.to_string()));
    if let Some(id) = a.container_id.as_deref() {
        lines.extend(field_wrapped("Container:", container_name(s, id), width));
    } else {
        lines.push(field("Environment:", a.environment.label().into()));
    }
    lines.push(field("Activity:", worded(&a.activity, |a| clean(a))));
    lines.extend(field_wrapped(
        "Working dir:",
        worded(&a.working_directory, |p| p.display().to_string()),
        width,
    ));
    lines.extend(field_wrapped(
        "Repository:",
        worded(&a.repository, |r| r.root.display().to_string()),
        width,
    ));
    if let Some(repo) = a.repository.value.as_deref() {
        repository_details(&mut lines, repo, width, None);
    }
    process_details(&mut lines, a, width);
    page.row([1], |_| {
        [Panel::new(
            format!("Agent Details: {}", a.kind.name()),
            lines,
        )]
    });
    page
}

fn process_details(lines: &mut Vec<Line<'static>>, a: &Agent, width: u16) {
    lines.push(field("Executable:", a.exe_state.label().into()));
    lines.push(field("Working dir state:", a.workdir_state.label().into()));
    lines.extend(field_wrapped(
        "Own:",
        format!(
            "CPU {} · RSS {}",
            worded(&a.cpu_percent, percent),
            worded(&a.rss_bytes, |n| fmt_bytes(*n))
        ),
        width,
    ));
    lines.extend(field_wrapped(
        "Tree total (agent + descendants):",
        format!(
            "CPU {} · RSS~ {}",
            worded(&tree_cpu(a), percent),
            worded(&tree_rss(a), |n| fmt_bytes(*n))
        ),
        width,
    ));
    process_tree_lines(lines, a, width, usize::MAX);
}

fn process_tree_lines(lines: &mut Vec<Line<'static>>, a: &Agent, width: u16, line_limit: usize) {
    let start = lines.len();
    let count = a.tree.nodes.len();
    let mut heading = format!("{count} descendant(s)");
    if a.tree.partial {
        heading.push_str(" · partial: some processes could not be read");
    }
    if a.tree.truncated {
        heading.push_str(" · truncated at the depth or node limit");
    }
    let heading_limit = line_limit.saturating_sub(usize::from(count > 0));
    lines.extend(
        field_wrapped("Process tree:", heading, width)
            .into_iter()
            .take(heading_limit),
    );
    for (index, n) in a.tree.nodes.iter().enumerate() {
        let child = field_wrapped(
            &format!("{}└", "  ".repeat(usize::from(n.depth.saturating_sub(1)))),
            format!(
                "{} #{} {} · CPU {} · RSS {} · up {}",
                n.comm,
                n.pid,
                n.state,
                worded(&n.cpu_percent, percent),
                worded(&n.rss_bytes, |n| fmt_bytes(*n)),
                worded(&n.elapsed_secs, |n| fmt_duration(*n)),
            ),
            width,
        );
        let omission_line = usize::from(index + 1 < count);
        if lines.len() - start + child.len() + omission_line > line_limit {
            lines.push(Line::styled(
                format!("+{} descendants · Enter for details", count - index),
                DIM,
            ));
            break;
        }
        lines.extend(child);
    }
}

fn repository_details(
    lines: &mut Vec<Line<'static>>,
    repo: &Repository,
    width: u16,
    head: Option<&str>,
) {
    for (label, path) in [
        ("Git dir:", &repo.git_dir),
        ("Common dir:", &repo.common_dir),
    ] {
        lines.extend(field_wrapped(label, path.display().to_string(), width));
    }
    lines.extend(field_wrapped(
        "HEAD:",
        head.unwrap_or_else(|| repo.head.label()).into(),
        width,
    ));
    lines.extend(field_wrapped("Repository ID:", repo.id.label(), width));
    if let Some(tree) = &repo.worktree {
        lines.extend(field_wrapped(
            "Worktree:",
            tree.root.display().to_string(),
            width,
        ));
        lines.extend(field_wrapped(
            "Worktree ID:",
            format!("{} / {}", tree.id.root.label(), tree.id.git_dir.label()),
            width,
        ));
    } else {
        lines.push(field("Worktree:", "Bare repository".into()));
    }
}

pub(super) fn group_page(area: Rect, group: &Group<'_>) -> Page {
    let is_worktree = matches!(group.key, GroupKey::Worktree(..));
    let mut page = Page::spaced(area);
    let width = page.content_width();
    let mut lines = field_wrapped("Repository:", group.repo.root.display().to_string(), width);
    lines.push(field("Agents observed:", group.agents.len().to_string()));
    lines.push(field("CPU (1 core):", worded(&group.cpu, percent)));
    lines.push(field(
        "RSS estimate:",
        worded(&group.rss, |n| fmt_bytes(*n)),
    ));
    lines.extend(field_wrapped("Agent types:", group.kinds(), width));
    lines.push(Line::styled("RSS may include shared memory", DIM));
    if is_worktree {
        repository_details(&mut lines, group.repo, width, Some(group.head()));
    } else {
        lines.extend(field_wrapped(
            "Common dir:",
            group.repo.common_dir.display().to_string(),
            width,
        ));
        lines.extend(field_wrapped(
            "Repository ID:",
            group.repo.id.label(),
            width,
        ));
        let worktrees = group.worktrees();
        lines.push(field("Worktrees observed:", worktrees.len().to_string()));
        for repo in worktrees.into_values() {
            if let Some(tree) = &repo.worktree {
                lines.extend(field_wrapped(
                    "Worktree:",
                    format!("{} · {}", tree.root.display(), group.worktree_head(tree.id)),
                    width,
                ));
            }
        }
    }
    for agent in &group.agents {
        lines.extend(field_wrapped(
            "Process:",
            format!("{} #{}", agent.kind.name(), agent.pid),
            width,
        ));
    }
    let title = if is_worktree {
        "Worktree Details"
    } else {
        "Repository Details"
    };
    page.row([1], |_| [Panel::new(title, lines)]);
    page
}
