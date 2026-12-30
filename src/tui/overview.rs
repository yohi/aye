use super::widgets::{DIM, GRAPH, bar, boxed, graph, missing, status_word, worded};
use crate::{
    clock::Stamp,
    collect::{ollama::LoadedModel, storage::DiskUsage},
    history::{History, Series},
    model::{Observed, Status, reason},
    store::Snapshot,
    view::{
        Row, agent_count, agent_rows, clean, fit_head, fit_tail, fmt_bytes, no_agents_message,
        percent, project_name, short,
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
use std::rc::Rc;
use unicode_width::UnicodeWidthStr;

/// これ以上の幅では、タイルを横一列、AGENTSとLLMSを横並びにする
const WIDE: u16 = 90;
const TILE_HEIGHT: u16 = 4;
const AGENTS_PERCENT: u16 = 58;
/// 高さが足りなくても、AGENTSに確保する行数
const MIN_AGENT_LINES: usize = 4;
/// 枠の上下
const BORDERS: u16 = 2;

const NAME_WIDTH: usize = 12;
const WIDE_NAME_WIDTH: usize = 24;
pub(super) const CPU_WIDTH: usize = 5;
pub(super) const RSS_WIDTH: usize = 7;
pub(super) const GAP: &str = "  ";
pub(super) const PROJECT_FROM: u16 = 44;
pub(super) const RSS_FROM: u16 = 32;

struct Heights {
    tiles: u16,
    models: u16,
    lists: u16,
}

fn heights(wide: bool, agents: usize, models: usize) -> Heights {
    // 1行も無ければ、説明を出す
    let agents = match agents {
        0 => MIN_AGENT_LINES as u16,
        n => n.min(MIN_AGENT_LINES) as u16,
    } + BORDERS;
    let models = u16::try_from(models.max(1))
        .unwrap_or(u16::MAX)
        .saturating_add(BORDERS);
    let (tiles, lists) = if wide {
        (TILE_HEIGHT, agents.max(models))
    } else {
        (TILE_HEIGHT * 2, agents.saturating_add(models))
    };
    Heights {
        tiles,
        models,
        lists,
    }
}

/// 全体を見せるのに要る行数
pub(super) fn content_height(s: &Snapshot, width: u16) -> usize {
    let models = s.ollama.value.as_ref().map_or(0, Vec::len);
    let heights = heights(width >= WIDE, agent_rows(s).len(), models);
    usize::from(heights.tiles.saturating_add(heights.lists))
}

/// selectedは選択行の位置。行が1つも無ければ、先頭に見せる行の位置
pub(super) fn draw(
    f: &mut Frame,
    area: Rect,
    s: &Snapshot,
    h: &History,
    selected: Option<usize>,
    now: Stamp,
) {
    let wide = area.width >= WIDE;
    let agents = agent_lines(s, area.width);
    let models = s.ollama.value.as_deref().unwrap_or_default();
    let Heights {
        tiles: tiles_height,
        models: models_height,
        lists: lists_height,
    } = heights(wide, agents.len(), models.len());
    // 収まらない分も含めて仮想バッファに描き、見える範囲だけを写す
    let height = tiles_height.saturating_add(lists_height).max(area.height);
    let mut body = Buffer::empty(Rect::new(0, 0, area.width, height));
    let [tiles, lists] =
        Layout::vertical([Constraint::Length(tiles_height), Constraint::Fill(1)]).areas(body.area);
    draw_tiles(&mut body, tile_areas(tiles, wide), s, h, now);

    let [agents_area, models_area] = if wide {
        Layout::horizontal([Constraint::Percentage(AGENTS_PERCENT), Constraint::Fill(1)])
            .areas(lists)
    } else {
        Layout::vertical([Constraint::Fill(1), Constraint::Length(models_height)]).areas(lists)
    };
    let selected_model = selected.and_then(|i| i.checked_sub(agents.len()));
    let selected_y = draw_agents(&mut body, agents_area, s, &agents, selected).or(draw_models(
        &mut body,
        models_area,
        s,
        models,
        selected_model,
    ));

    let hidden = height - area.height;
    let rows = agents.len() + models.len();
    let offset = match (selected, selected_y) {
        (Some(top), _) if rows == 0 => u16::try_from(top).map_or(hidden, |top| top.min(hidden)),
        // 最後の行を選んだら末尾まで見せる。その下に選べる行が無く、ほかに見る方法が無いため
        (Some(i), _) if i + 1 >= rows && models.is_empty() => hidden,
        // 横並びではモデルの行がAGENTSの末尾より上にあるので、その行は隠さない
        (Some(i), Some(y)) if i + 1 >= rows => hidden.min(y),
        // 選択行と、その次の行までを見せる
        (_, Some(y)) => (y + 2).saturating_sub(area.height).min(hidden),
        _ => 0,
    };
    for y in 0..area.height {
        for x in 0..area.width {
            f.buffer_mut()[(area.x + x, area.y + y)] = body[(x, offset + y)].clone();
        }
    }
}

fn tile_areas(area: Rect, wide: bool) -> Vec<Rect> {
    let split = |area: Rect, n: usize| -> Rc<[Rect]> {
        Layout::horizontal(vec![Constraint::Fill(1); n]).split(area)
    };
    if wide {
        return split(area, 4).to_vec();
    }
    let rows: [Rect; 2] = Layout::vertical([Constraint::Length(TILE_HEIGHT); 2]).areas(area);
    rows.iter()
        .flat_map(|row| split(*row, 2).to_vec())
        .collect()
}

fn draw_tiles(buf: &mut Buffer, areas: Vec<Rect>, s: &Snapshot, h: &History, now: Stamp) {
    let tile =
        |buf: &mut Buffer, i: usize, title: &str, lines: &dyn Fn(usize) -> [Line<'static>; 2]| {
            let block = boxed(title, areas[i].width);
            let inner = block.inner(areas[i]);
            block.render(areas[i], buf);
            Paragraph::new(lines(usize::from(inner.width)).to_vec()).render(inner, buf);
        };
    let history = |series: &Series, width: usize| {
        graph(&series.last(now.boot_ms, width)).map(|row| Line::styled(row, GRAPH))
    };

    let title = format!("CPU {}", worded(&s.cpu_percent, percent));
    tile(buf, 0, &title, &|w| history(&h.cpu, w));

    let title = format!("MEM {}", worded(&s.memory, |m| used_of(m.used, m.total)));
    tile(buf, 1, &title, &|w| history(&h.memory, w));

    let disk = root_usage(s);
    tile(buf, 2, &titled("DISK", &disk), &|w| match &disk.value {
        Some(usage) => {
            let (bar, style) = bar(usage.percent, w);
            [Line::raw(percent(&usage.percent)), Line::styled(bar, style)]
        }
        None => reason_lines(&disk, w),
    });

    let gpus = s.gpus.value.as_deref().unwrap_or_default();
    let label = match gpus.len() {
        0 | 1 => "GPU".to_string(),
        n => format!("GPU 1 of {n}"),
    };
    tile(buf, 3, &titled(&label, &s.gpus), &|w| match gpus.first() {
        Some(gpu) => [
            Line::raw(fit_head(&gpu.name, w)),
            Line::styled(
                fit_head(&format!("usage {}", worded(&gpu.usage_percent, percent)), w),
                DIM,
            ),
        ],
        None => reason_lines(&s.gpus, w),
    });
}

/// 値が中に出るタイルの見出し。Ok以外なら状態も添える
pub(super) fn titled<T>(name: &str, o: &Observed<T>) -> String {
    match o.status {
        Status::Ok => name.to_string(),
        _ => format!("{name} {}", status_word(o.status)),
    }
}

fn reason_lines<T>(o: &Observed<T>, width: usize) -> [Line<'static>; 2] {
    [
        Line::styled(fit_head(o.reason.unwrap_or_default(), width), DIM),
        Line::default(),
    ]
}

/// "35/60G"。単位が同じなら1つにまとめる
pub(super) fn used_of(used: u64, total: u64) -> String {
    let (used, total) = (fmt_bytes(used), fmt_bytes(total));
    let unit = total.trim_start_matches(|c: char| !c.is_alphabetic());
    format!("{}/{total}", used.strip_suffix(unit).unwrap_or(&used))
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

/// widthは画面全体の幅。狭いほど列を省く
fn agent_lines(s: &Snapshot, width: u16) -> Vec<String> {
    agent_rows(s)
        .iter()
        .map(|row| {
            let (name, cpu, rss, project) = row_cells(row, name_width(width));
            let mut cells = vec![name, right(&short(cpu, percent), CPU_WIDTH)];
            if width >= RSS_FROM {
                cells.push(right(&short(rss, |n| fmt_bytes(*n)), RSS_WIDTH));
            }
            if width >= PROJECT_FROM {
                cells.push(project);
            }
            cells.join(GAP)
        })
        .collect()
}

pub(super) fn name_width(width: u16) -> usize {
    if width >= WIDE {
        WIDE_NAME_WIDTH
    } else {
        NAME_WIDTH
    }
}

/// 名前(幅を揃える)、CPU、RSS、PROJECT
pub(super) fn row_cells<'r>(
    row: &'r Row,
    name_width: usize,
) -> (String, &'r Observed<f64>, &'r Observed<u64>, String) {
    match row {
        Row::Agent(a) => (
            fit_head(a.kind.name(), name_width),
            &a.cpu_percent,
            &a.rss_bytes,
            short(&a.project, project_name),
        ),
        Row::Container {
            label,
            agents,
            cpu,
            rss,
            ..
        } => {
            let plural = if agents.len() == 1 { "" } else { "s" };
            (
                fit_tail(label, name_width),
                cpu,
                rss,
                format!("{} agent{plural}", agents.len()),
            )
        }
    }
}

pub(super) fn right(s: &str, width: usize) -> String {
    format!("{s:>width$}")
}

/// 選択行があれば、そのy座標を返す
fn draw_agents(
    buf: &mut Buffer,
    area: Rect,
    s: &Snapshot,
    rows: &[String],
    selected: Option<usize>,
) -> Option<u16> {
    let title = match &s.agents.value {
        Some(_) => format!("AGENTS {}", worded(&s.agents, agent_count)),
        None => "AGENTS".to_string(),
    };
    let block = boxed(&title, area.width);
    let inner = block.inner(area);
    block.render(area, buf);
    if rows.is_empty() {
        let message = s.agents.value.as_ref().and_then(no_agents_message);
        Paragraph::new(message.unwrap_or_else(|| missing(&s.agents)))
            .style(DIM)
            .wrap(Wrap { trim: true })
            .render(inner, buf);
        return None;
    }
    let selected = selected.filter(|i| *i < rows.len());
    let height = usize::from(inner.height);
    let shown = if rows.len() <= height {
        rows.len()
    } else {
        height.saturating_sub(1)
    };
    // 隠れた行を選んだら、その行が見えるまで一覧をずらす
    let start = selected.map_or(0, |i| (i + 1).saturating_sub(shown));
    let mut selected_y = None;
    for ((i, row), y) in rows
        .iter()
        .enumerate()
        .skip(start)
        .take(shown)
        .zip(inner.y..)
    {
        let picked = selected == Some(i);
        draw_row(buf, inner, y, row, picked);
        if picked {
            selected_y = Some(y);
        }
    }
    if shown < rows.len() {
        let more = format!("+{} more", rows.len() - shown);
        let last = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
        Line::styled(more, DIM).render(last, buf);
    }
    selected_y
}

/// 選択行があれば、そのy座標を返す
fn draw_models(
    buf: &mut Buffer,
    area: Rect,
    s: &Snapshot,
    models: &[LoadedModel],
    selected: Option<usize>,
) -> Option<u16> {
    let title = match &s.ollama.value {
        Some(_) => format!("LLMS {}", worded(&s.ollama, |m| m.len().to_string())),
        None => "LLMS".to_string(),
    };
    let block = boxed(&title, area.width);
    let inner = block.inner(area);
    block.render(area, buf);
    if models.is_empty() {
        let message = match &s.ollama.value {
            Some(_) => "No models loaded".to_string(),
            None => missing(&s.ollama),
        };
        Paragraph::new(message).style(DIM).render(inner, buf);
        return None;
    }
    let mut selected_y = None;
    for ((i, model), y) in models.iter().enumerate().zip(inner.y..inner.bottom()) {
        let picked = selected == Some(i);
        let line = model_line(model, s.ollama.status, usize::from(inner.width));
        draw_row(buf, inner, y, &line, picked);
        if picked {
            selected_y = Some(y);
        }
    }
    selected_y
}

pub(super) fn model_line(m: &LoadedModel, outer: Status, width: usize) -> String {
    /// 名前にこれだけ残せなければ、activityを省く
    const MIN_NAME: usize = 8;
    let loaded = if outer == Status::Stale {
        " loaded~"
    } else {
        " loaded"
    };
    let activity = format!("{loaded}  activity {}", worded(&m.activity, |a| clean(a)));
    let suffix = if activity.width() + MIN_NAME <= width {
        activity
    } else {
        loaded.to_string()
    };
    let room = width.saturating_sub(suffix.width());
    let name = clean(&m.name);
    if name.width() <= room {
        name + &suffix
    } else {
        fit_head(&name, room) + &suffix
    }
}

/// 色だけに頼らず、選択行には左の余白に印も付ける
pub(super) fn draw_row(buf: &mut Buffer, inner: Rect, y: u16, text: &str, selected: bool) {
    let row = Rect::new(inner.x, y, inner.width, 1);
    Line::raw(fit_head(text, usize::from(inner.width))).render(row, buf);
    if selected {
        buf.set_string(inner.x - 1, y, ">", Style::new());
        buf.set_style(row, Style::new().add_modifier(Modifier::REVERSED));
    }
}
