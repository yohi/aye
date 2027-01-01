//! Docker containers. systemd units are not collected.

use super::{
    app::{App, Target},
    widgets::{
        Column, DIM, ERROR, Page, Panel, WARN, field, field_wrapped, list_regions, missing, rest,
        select_table, status_style, table_row,
    },
};
use crate::{
    collect::docker::{Container, Health},
    model::Status,
    store::Snapshot,
    view::{clean, fit_tail},
};
use ratatui::{Frame, layout::Rect, style::Style, text::Line, widgets::Paragraph};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ServiceSort {
    #[default]
    Name,
    State,
    Health,
    Project,
}

impl ServiceSort {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Name => Self::State,
            Self::State => Self::Health,
            Self::Health => Self::Project,
            Self::Project => Self::Name,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::State => "State",
            Self::Health => "Health",
            Self::Project => "Compose project",
        }
    }
}

fn health_word(health: Health) -> &'static str {
    match health {
        Health::Healthy => "healthy",
        Health::Unhealthy => "unhealthy",
        Health::Starting => "starting",
        Health::Unknown => "unknown",
    }
}

fn state_word(c: &Container) -> &str {
    if c.state.is_empty() { "?" } else { &c.state }
}

fn project(c: &Container) -> &str {
    c.compose_project.as_deref().unwrap_or("-")
}

pub(super) fn stopped(c: &Container) -> bool {
    matches!(c.state.as_str(), "exited" | "created" | "dead")
}

fn listed<'a>(s: &'a Snapshot, app: &App) -> Vec<&'a Container> {
    let needle = app.service_filter.to_lowercase();
    let mut list: Vec<_> = s
        .containers
        .value
        .iter()
        .flatten()
        .filter(|c| {
            if needle.is_empty() {
                return true;
            }
            if needle == "stopped" {
                return stopped(c);
            }
            let text = format!(
                "{} {} {} {}",
                c.name,
                state_word(c),
                health_word(c.health),
                project(c)
            );
            text.to_lowercase().contains(&needle)
        })
        .collect();
    // Unhealthy sorts first by health
    let health = |c: &Container| match c.health {
        Health::Unhealthy => 0,
        Health::Starting => 1,
        Health::Healthy => 2,
        Health::Unknown => 3,
    };
    list.sort_by(|a, b| {
        match app.service_sort {
            ServiceSort::Name => (a.state != "running").cmp(&(b.state != "running")),
            ServiceSort::State => a.state.cmp(&b.state),
            ServiceSort::Health => health(a).cmp(&health(b)),
            ServiceSort::Project => a.compose_project.cmp(&b.compose_project),
        }
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.id.cmp(&b.id))
    });
    list
}

pub(super) fn keys(s: &Snapshot, app: &App) -> Vec<Target> {
    listed(s, app)
        .into_iter()
        .map(|c| Target::Service(c.id.clone()))
        .collect()
}

pub(super) fn detail_page(area: Rect, s: &Snapshot, target: &Target) -> Option<Page> {
    let Target::Service(id) = target else {
        return None;
    };
    let c = s.containers.value.iter().flatten().find(|c| c.id == *id)?;
    let mut page = Page::spaced(area);
    let width = page.content_width();
    let or_none = |v: &Option<String>| v.clone().unwrap_or_else(|| "Not set".into());
    let mut lines = field_wrapped("Name:", c.name.clone(), width);
    lines.push(field("Health:", health_word(c.health).into()));
    lines.push(field("State:", state_word(c).into()));
    let status = if c.status.is_empty() {
        "Not reported".into()
    } else {
        c.status.clone()
    };
    lines.extend(field_wrapped("Status / uptime:", status, width));
    lines.extend(field_wrapped(
        "Compose project:",
        or_none(&c.compose_project),
        width,
    ));
    lines.extend(field_wrapped(
        "Compose service:",
        or_none(&c.compose_service),
        width,
    ));
    lines.push(field("ID:", c.id.chars().take(12).collect()));
    lines.extend(field_wrapped("Image:", c.image.clone(), width));
    if s.containers.status == Status::Stale {
        lines.push(Line::styled("Last observation · Stale", WARN));
    }
    page.row([1], |_| {
        [Panel::new(format!("Container: {}", clean(&c.name)), lines)]
    });
    Some(page)
}

pub(super) struct ContainerCounts {
    pub running: usize,
    pub stopped: usize,
    pub unhealthy: usize,
    pub other: usize,
}

pub(super) fn container_counts(s: &Snapshot) -> Option<ContainerCounts> {
    let list = s.containers.value.as_ref()?;
    let count = |f: fn(&Container) -> bool| list.iter().filter(|c| f(c)).count();
    let running = count(|c| c.state == "running");
    let stopped = count(stopped);
    let unhealthy = count(|c| c.health == Health::Unhealthy);
    let other = list.len() - running - stopped;
    Some(ContainerCounts {
        running,
        stopped,
        unhealthy,
        other,
    })
}

fn counts(s: &Snapshot) -> String {
    let Some(ContainerCounts {
        running,
        stopped,
        unhealthy,
        other,
    }) = container_counts(s)
    else {
        return format!("Containers {}", missing(&s.containers));
    };
    let mut text = format!("{running} running · {stopped} stopped · {unhealthy} unhealthy");
    if other > 0 {
        text.push_str(&format!(" · {other} other"));
    }
    if s.containers_truncated {
        text.push_str(" · truncated");
    }
    if s.containers.status == Status::Stale {
        text.push_str(" · Stale");
    }
    text
}

pub(super) fn draw(f: &mut Frame, area: Rect, s: &Snapshot, app: &App) {
    let list = listed(s, app);
    let [header, table, preview] =
        list_regions(area, 2.min(area.height.saturating_sub(2)), list.len());
    let filter = if !app.filtering && app.service_filter.is_empty() {
        "All".into()
    } else {
        let cursor = if app.filtering { "_" } else { "" };
        let input = format!("{}{cursor}", clean(&app.service_filter));
        let room = usize::from(header.width).saturating_sub("Filter: /".len());
        let input = if input.width() > room {
            fit_tail(&input, room)
        } else {
            input
        };
        format!("/{input}")
    };
    let lines = vec![
        Line::styled(counts(s), status_style(s.containers.status)),
        Line::styled(
            format!(
                "Filter: {filter}  Sort: {}{}  ·  systemd: not collected",
                app.service_sort.label(),
                if app.service_sort == ServiceSort::Name {
                    " (running first)"
                } else {
                    ""
                },
            ),
            DIM,
        ),
    ];
    f.render_widget(Paragraph::new(lines), header);

    if list.is_empty() {
        let message = match &s.containers.value {
            None => format!("Containers {}", missing(&s.containers)),
            Some(all) if all.is_empty() => "No containers reported".into(),
            Some(_) => "No matching containers".into(),
        };
        let lines = field_wrapped("Services:", message, table.width);
        f.render_widget(Paragraph::new(lines), table);
        return;
    }
    let width = table.width.saturating_sub(4);
    let state = if width >= 34 { 10 } else { 7 };
    let health = if width >= 28 { 9 } else { 0 };
    let project_width = if width >= 75 {
        usize::from(width / 6).min(18)
    } else {
        0
    };
    let image = if width >= 52 {
        usize::from(width / 3).min(34)
    } else {
        0
    };
    let name = rest(width, &[image, state, health, project_width]).min(30);
    let columns = [
        Column::text("NAME", name),
        Column::text("IMAGE", image),
        Column::text("STATE", state),
        Column::text("HEALTH", health),
        Column::text("PROJECT", project_width),
    ];
    let selected = app.selected.filter(|&i| i < list.len());
    select_table(
        f.buffer_mut(),
        table,
        "Containers",
        &columns,
        list.len(),
        selected,
        |i| {
            let c = list[i];
            let style = match c.health {
                Health::Unhealthy => ERROR,
                Health::Starting => WARN,
                _ => Style::default(),
            };
            table_row(
                &columns,
                [
                    (c.name.as_str(), Style::default()),
                    (&c.image, DIM),
                    (state_word(c), Style::default()),
                    (health_word(c.health), style),
                    (project(c), DIM),
                ],
            )
        },
    );
    let target = Target::Service(list[selected.unwrap_or(0)].id.clone());
    if !preview.is_empty()
        && let Some(page) = detail_page(preview, s, &target)
    {
        page.draw(f.buffer_mut(), 0);
    }
}
