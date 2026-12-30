//! Overview以外の4画面

use super::{
    app::{App, Screen},
    overview::{
        CPU_WIDTH, GAP, PROJECT_FROM, RSS_FROM, RSS_WIDTH, draw_row, model_line, name_width, right,
        row_cells, titled, used_of,
    },
    widgets::{DIM, GRAPH, bar, graph, missing, worded},
};
use crate::{
    clock::Stamp,
    collect::{agents::Agent, ollama::LoadedModel},
    history::{History, Series},
    model::Status,
    store::Snapshot,
    view::{
        Row, agent_rows, clean, fit_head, fmt_bytes, fmt_duration, no_agents_message, percent,
        placement_name, project_name, short,
    },
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::Line,
    widgets::{Paragraph, Wrap},
};
use std::collections::BTreeSet;

/// これより狭い幅では、その列を省く。RSSとPROJECTはOverviewと同じ
const PPID_FROM: u16 = 72;
const UP_FROM: u16 = 64;
const PID_FROM: u16 = 54;
const PID_WIDTH: usize = 7;
const UP_WIDTH: usize = 4;
const RSS_NOTE: &str = "RSS may include shared memory";

pub(super) fn draw(f: &mut Frame, area: Rect, s: &Snapshot, h: &History, app: &App, now: Stamp) {
    let width = usize::from(area.width);
    let selected = app.selected;
    match app.screen {
        Screen::Overview => {}
        Screen::System => draw_scrolled(f, area, system_lines(s, width), selected),
        Screen::Resources => {
            draw_scrolled(f, area, resource_lines(s, h, now.boot_ms, width), selected);
        }
        Screen::Agents => match app.detail.and_then(|key| find_agent(s, key)) {
            Some(agent) => draw_scrolled(f, area, detail_lines(s, agent, width), selected),
            None => draw_agents(f, area, s, app),
        },
        Screen::Llms => draw_llms(f, area, s, selected),
    }
}

/// 選択行の無い内容。topを先頭行にするが、末尾より先へは送らない
fn draw_scrolled(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>, top: Option<usize>) {
    let hidden = lines.len().saturating_sub(usize::from(area.height));
    let offset = u16::try_from(top.unwrap_or_default().min(hidden)).unwrap_or(u16::MAX);
    f.render_widget(Paragraph::new(lines).scroll((offset, 0)), area);
}

fn line(text: impl AsRef<str>, width: usize) -> Line<'static> {
    Line::raw(fit_head(text.as_ref(), width))
}

pub(super) fn system_lines(s: &Snapshot, width: usize) -> Vec<Line<'static>> {
    let mut items = vec![
        ("OS", worded(&s.host, |h| h.os.clone())),
        ("Kernel", worded(&s.host, |h| h.kernel.clone())),
        ("Host", worded(&s.host, |h| h.hostname.clone())),
        (
            "Uptime",
            worded(&s.uptime_secs, |secs| fmt_duration(*secs as u64)),
        ),
        (
            "CPU",
            worded(&s.host, |h| {
                format!("{} ({} cores)", h.cpu_model, h.cpu_count)
            }),
        ),
        ("Memory", worded(&s.memory, |m| fmt_bytes(m.total))),
        ("Swap", worded(&s.memory, |m| fmt_bytes(m.swap_total))),
    ];
    match &s.filesystems.value {
        Some(list) => items.extend(list.iter().map(|f| {
            let total = worded(&f.usage, |u| fmt_bytes(u.total));
            ("Storage", format!("{}  {}  {total}", f.mount, f.fs_type))
        })),
        None => items.push(("Storage", missing(&s.filesystems))),
    }
    match &s.gpus.value {
        Some(list) => items.extend(list.iter().map(|g| {
            let stale = if s.gpus.status == Status::Stale {
                " Stale"
            } else {
                ""
            };
            ("GPU", format!("{}{stale}", g.name))
        })),
        None => items.push(("GPU", missing(&s.gpus))),
    }
    items
        .into_iter()
        .map(|(name, value)| line(format!("{name:<8}{value}"), width))
        .collect()
}

pub(super) fn resource_lines(
    s: &Snapshot,
    h: &History,
    boot_ms: u64,
    width: usize,
) -> Vec<Line<'static>> {
    let history =
        |series: &Series| graph(&series.last(boot_ms, width)).map(|row| Line::styled(row, GRAPH));
    let mut lines = vec![line(
        format!("CPU {}", worded(&s.cpu_percent, percent)),
        width,
    )];
    lines.extend(history(&h.cpu));
    let memory = worded(&s.memory, |m| used_of(m.used, m.total));
    lines.push(line(format!("MEM {memory}"), width));
    lines.extend(history(&h.memory));
    let swap = worded(&s.memory, |m| used_of(m.swap_used, m.swap_total));
    lines.push(line(format!("Swap {swap}"), width));
    let load = worded(&s.load, |[a, b, c]| format!("{a:.2} {b:.2} {c:.2}"));
    lines.push(line(format!("Load Average {load}"), width));

    match &s.filesystems.value {
        Some(list) => {
            for f in list {
                let usage = worded(&f.usage, |u| {
                    format!("{}  {}", percent(&u.percent), used_of(u.used, u.total))
                });
                lines.push(line(format!("{}  {}  {usage}", f.mount, f.fs_type), width));
                if let Some(u) = &f.usage.value {
                    let (bar, style) = bar(u.percent, width);
                    lines.push(Line::styled(bar, style));
                }
            }
        }
        None => lines.push(line(format!("Storage {}", missing(&s.filesystems)), width)),
    }
    // 長いGPU名で使用率が切れないように、値を先に書く
    match &s.gpus.value {
        Some(list) => lines.extend(list.iter().map(|g| {
            let usage = worded(&g.usage_percent, percent);
            line(format!("GPU {usage}  {}", g.name), width)
        })),
        None => lines.push(line(format!("GPU {}", missing(&s.gpus)), width)),
    }
    lines
}

/// AI Agents画面の1行。開いたコンテナの下には内訳が続く
#[allow(clippy::large_enum_variant)]
pub(super) enum Entry<'a> {
    Top(Row<'a>),
    Child(&'a Agent),
}

impl<'a> Entry<'a> {
    /// コンテナの行ならNone
    pub(super) fn agent(&self) -> Option<&'a Agent> {
        match self {
            Entry::Top(Row::Agent(a)) | Entry::Child(a) => Some(a),
            Entry::Top(Row::Container { .. }) => None,
        }
    }
}

pub(super) fn entries<'a>(s: &'a Snapshot, expanded: &BTreeSet<String>) -> Vec<Entry<'a>> {
    let mut entries = Vec::new();
    for row in agent_rows(s) {
        let children = match &row {
            Row::Container { id, agents, .. } if expanded.contains(*id) => agents.clone(),
            _ => Vec::new(),
        };
        entries.push(Entry::Top(row));
        entries.extend(children.into_iter().map(Entry::Child));
    }
    entries
}

pub(super) fn find_agent(s: &Snapshot, key: (u32, u64)) -> Option<&Agent> {
    let agents = &s.agents.value.as_ref()?.agents;
    agents.iter().find(|a| (a.pid, a.start_ticks) == key)
}

/// コンテナ内の作業ディレクトリ名には、そうと分かる印を付ける
fn marked(a: &Agent, project: String) -> String {
    match a.container_id {
        Some(_) => format!("{project} (in container)"),
        None => project,
    }
}

/// cellsは名前(幅を揃え済み)、PID、PPID、CPU、RSS、UP、PROJECT
fn table_line(width: u16, cells: [String; 7]) -> String {
    let [name, pid, ppid, cpu, rss, up, project] = cells;
    let columns = [
        (0, name),
        (PID_FROM, right(&pid, PID_WIDTH)),
        (PPID_FROM, right(&ppid, PID_WIDTH)),
        (0, right(&cpu, CPU_WIDTH)),
        (RSS_FROM, right(&rss, RSS_WIDTH)),
        (UP_FROM, right(&up, UP_WIDTH)),
        (PROJECT_FROM, project),
    ];
    let shown: Vec<String> = columns
        .into_iter()
        .filter(|(from, _)| width >= *from)
        .map(|(_, cell)| cell)
        .collect();
    shown.join(GAP)
}

fn entry_line(entry: &Entry, width: u16) -> String {
    let name_width = name_width(width);
    let up = |a: &Agent| short(&a.elapsed_secs, |n| fmt_duration(*n));
    let cells = match entry {
        Entry::Top(row) => {
            let (name, cpu, rss, project) = row_cells(row, name_width);
            let (pid, ppid, up) = match row {
                Row::Agent(a) => (a.pid.to_string(), a.ppid.to_string(), up(a)),
                Row::Container { .. } => Default::default(),
            };
            let cpu = short(cpu, percent);
            let rss = short(rss, |n| fmt_bytes(*n));
            [name, pid, ppid, cpu, rss, up, project]
        }
        Entry::Child(a) => [
            // 内訳は1桁下げる
            fit_head(&format!(" {}", a.kind.name()), name_width),
            a.pid.to_string(),
            a.ppid.to_string(),
            short(&a.cpu_percent, percent),
            short(&a.rss_bytes, |n| fmt_bytes(*n)),
            up(a),
            marked(a, short(&a.project, project_name)),
        ],
    };
    table_line(width, cells)
}

/// 左の1桁は選択行の印に使う
fn indented(area: Rect) -> Rect {
    Rect {
        x: area.x + 1,
        width: area.width.saturating_sub(1),
        ..area
    }
}

/// 一部しか見えなければ、生存数にもゾンビ数にも+を付ける
fn agents_heading(s: &Snapshot) -> String {
    let counts = worded(&s.agents, |list| {
        let (live, zombies) = (list.agents.len(), list.zombies);
        if list.is_complete() {
            format!("{live} live, {zombies} zombies")
        } else {
            format!("{live}+ partial live, {zombies}+ zombies")
        }
    });
    format!("AGENTS {counts}")
}

fn draw_agents(f: &mut Frame, area: Rect, s: &Snapshot, app: &App) {
    let [heading, columns, list, note] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(indented(area));
    let fitted = |text: &str| fit_head(text, usize::from(heading.width));
    f.render_widget(fitted(&agents_heading(s)), heading);
    f.render_widget(Paragraph::new(fitted(RSS_NOTE)).style(DIM), note);

    let entries = entries(s, &app.expanded);
    if entries.is_empty() {
        let message = s.agents.value.as_ref().and_then(no_agents_message);
        let message = Paragraph::new(message.unwrap_or_else(|| missing(&s.agents)));
        f.render_widget(message.style(DIM).wrap(Wrap { trim: true }), list);
        return;
    }
    let header = [
        fit_head("NAME", name_width(area.width)),
        "PID".into(),
        "PPID".into(),
        "CPU".into(),
        "RSS".into(),
        "UP".into(),
        "PROJECT".into(),
    ];
    let header = fitted(&table_line(area.width, header));
    f.render_widget(Paragraph::new(header).style(DIM), columns);

    // 隠れた行を選んだら、その行が見えるまで一覧をずらす
    let height = usize::from(list.height);
    let start = app.selected.map_or(0, |i| (i + 1).saturating_sub(height));
    let visible = entries.iter().enumerate().skip(start);
    for ((i, entry), y) in visible.zip(list.y..list.bottom()) {
        let text = entry_line(entry, area.width);
        draw_row(f.buffer_mut(), list, y, &text, app.selected == Some(i));
    }
}

pub(super) fn detail_lines(s: &Snapshot, a: &Agent, width: usize) -> Vec<Line<'static>> {
    let mut items = vec![
        ("NAME", a.kind.name().to_string()),
        ("PID", a.pid.to_string()),
        ("PPID", a.ppid.to_string()),
        ("CPU", worded(&a.cpu_percent, percent)),
        ("RSS", worded(&a.rss_bytes, |n| fmt_bytes(*n))),
        ("UP", worded(&a.elapsed_secs, |n| fmt_duration(*n))),
        ("PROJECT", marked(a, worded(&a.project, project_name))),
    ];
    let container = a.container_id.as_deref();
    let label = agent_rows(s).into_iter().find_map(|row| match row {
        Row::Container { id, label, .. } if Some(id) == container => Some(label),
        _ => None,
    });
    items.extend(label.map(|label| ("CONTAINER", label)));
    let mut lines: Vec<Line> = items
        .into_iter()
        .map(|(name, value)| line(format!("{name:<11}{value}"), width))
        .collect();
    let activity = worded(&a.activity, |a| clean(a));
    lines.push(line(format!("Activity: {activity}"), width));
    lines
}

/// 1件は4行。返されなかった項目はn/a
fn model_block(m: &LoadedModel, outer: Status, width: usize) -> [String; 4] {
    [
        model_line(m, outer, width),
        format!(
            "  quant {}  ctx {}",
            short(&m.quantization, |q| clean(q)),
            short(&m.context_length, u64::to_string)
        ),
        format!(
            "  size {}  vram {}",
            short(&m.size_bytes, |n| fmt_bytes(*n)),
            short(&m.vram_bytes, |n| fmt_bytes(*n))
        ),
        format!("  placement {}", short(&m.placement, placement_name)),
    ]
}

fn draw_llms(f: &mut Frame, area: Rect, s: &Snapshot, selected: Option<usize>) {
    let area = indented(area);
    let width = usize::from(area.width);
    // (文、属するモデル)
    let mut local = vec![(titled("LOCAL (Ollama)", &s.ollama), None)];
    match &s.ollama.value {
        Some(models) if models.is_empty() => local.push(("No models loaded".into(), None)),
        Some(models) => {
            for (i, model) in models.iter().enumerate() {
                let block = model_block(model, s.ollama.status, width);
                local.extend(block.map(|text| (text, Some(i))));
            }
        }
        None => local.push((missing(&s.ollama), None)),
    }

    // CLOUDは、Localが長くても常に見えるようにする
    let cloud_height = 2;
    let room = area.height.saturating_sub(cloud_height);
    let local_height = u16::try_from(local.len()).map_or(room, |n| n.min(room));
    let [local_area, _, cloud] = Layout::vertical([
        Constraint::Length(local_height),
        Constraint::Length(u16::from(local_height < room)),
        Constraint::Length(cloud_height),
    ])
    .areas(area);
    let cloud_text = vec![line("CLOUD", width), line(missing(&s.cloud_llm), width)];
    f.render_widget(Paragraph::new(cloud_text), cloud);

    // 選択したモデルの最後の行まで見せる。ただし先頭の行は隠さない
    let of_selected = |m: &Option<usize>| selected.is_some() && *m == selected;
    let first = local.iter().position(|(_, m)| of_selected(m));
    let offset = first.map_or(0, |first| {
        let end = local.iter().rposition(|(_, m)| of_selected(m));
        let end = end.map_or(first, |last| last + 1);
        end.saturating_sub(usize::from(local_area.height))
            .min(first)
    });
    let visible = local.iter().enumerate().skip(offset);
    for ((i, (text, _)), y) in visible.zip(local_area.y..local_area.bottom()) {
        draw_row(f.buffer_mut(), local_area, y, text, first == Some(i));
    }
}
