use super::widgets::{
    ACCENT, Column, DIM, STANDARD, WIDE, columns, detail_padding, detail_panel, field,
    field_wrapped, list_row, missing, panel, status_style, table_header, table_row, worded,
};
use crate::{
    collect::ollama::LoadedModel,
    model::Status,
    store::Snapshot,
    view::{clean, fit_tail, fmt_bytes, placement_name, short},
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::Line,
    widgets::{Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

pub(super) fn draw(f: &mut Frame, area: Rect, s: &Snapshot, selected: Option<usize>) {
    let models = s.ollama.value.as_deref().unwrap_or_default();
    let index = selected.unwrap_or(0).min(models.len().saturating_sub(1));
    let model = models.get(index);
    if area.height < 8 || (area.width < STANDARD && area.height < 15) {
        draw_short(f, area, s, model, selected.is_some());
        return;
    }

    if area.width >= STANDARD {
        let [left, right] = columns(area, if area.width >= WIDE { [7, 3] } else { [2, 1] });
        let detail_height = if model.is_some() { 8 } else { 3 };
        let name = detail_name(
            model,
            left.width,
            left.height.saturating_sub(detail_height + 5),
        );
        let detail_height = detail_height + name.len() as u16;
        let list_height = fit_list(models.len(), area.height.saturating_sub(detail_height))
            .max(5)
            .min(area.height);
        let [list, detail] = Layout::vertical([
            Constraint::Length(list_height),
            Constraint::Length(detail_height),
        ])
        .areas(left);
        let [runtime, cloud] =
            Layout::vertical([Constraint::Length(5), Constraint::Length(3)]).areas(right);
        draw_table(f, list, s, models, index);
        draw_detail(f, detail, model, s.ollama.status, name);
        draw_runtime(f, runtime, model);
        draw_cloud(f, cloud, s);
    } else {
        let paired = area.width >= 64;
        let support_height = if paired { 5 } else { 8 };
        let detail_height = if model.is_some() { 8 } else { 3 };
        let name = detail_name(
            model,
            area.width,
            area.height
                .saturating_sub(detail_height + support_height + 4),
        );
        let detail_height = detail_height + name.len() as u16;
        let list_height = fit_list(
            models.len(),
            area.height.saturating_sub(detail_height + support_height),
        );
        let [list, detail, support] = Layout::vertical([
            Constraint::Length(list_height),
            Constraint::Length(detail_height),
            Constraint::Length(support_height),
        ])
        .areas(area);
        let [runtime, cloud] = if paired {
            columns(support, [3, 2])
        } else {
            Layout::vertical([Constraint::Length(5), Constraint::Length(3)]).areas(support)
        };
        draw_table(f, list, s, models, index);
        draw_detail(f, detail, model, s.ollama.status, name);
        draw_runtime(f, runtime, model);
        draw_cloud(f, cloud, s);
    }
}

fn fit_list(models: usize, room: u16) -> u16 {
    (models.clamp(1, 10) as u16 + 3).min(room.max(4))
}

fn loaded(status: Status) -> &'static str {
    if status == Status::Stale {
        "loaded~"
    } else {
        "loaded"
    }
}

fn draw_table(f: &mut Frame, area: Rect, s: &Snapshot, models: &[LoadedModel], selected: usize) {
    let title = if s.ollama.status == Status::Stale {
        "Local LLMs (Ollama) · Stale"
    } else {
        "Local LLMs (Ollama)"
    };
    let mut inner = panel(f.buffer_mut(), area, title);
    if models.is_empty() {
        f.render_widget(
            Paragraph::new(empty_message(s))
                .style(status_style(s.ollama.status))
                .wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }
    if inner.is_empty() {
        return;
    }
    let width = usize::from(inner.width);
    let size = if width >= 29 { 7 } else { 0 };
    let quant = if width >= 50 { 10 } else { 0 };
    let context = if width >= 38 { 7 } else { 0 };
    let fixed = [size, 7, quant, context];
    let name = width
        .saturating_sub(fixed.iter().sum::<usize>() + fixed.iter().filter(|&&w| w > 0).count())
        .min(32);
    let cols = [
        Column::text("MODEL", name),
        Column::number("SIZE", size),
        Column::text("STATUS", 7),
        Column::text("QUANT", quant),
        Column::number("CONTEXT", context),
    ];
    if inner.height > 1 {
        f.render_widget(table_header(&cols), Rect { height: 1, ..inner });
        inner.y += 1;
        inner.height -= 1;
    }
    let visible = usize::from(inner.height);
    let first = (selected + 1).saturating_sub(visible);
    for ((i, m), y) in models
        .iter()
        .enumerate()
        .skip(first)
        .zip(inner.y..inner.bottom())
    {
        let model_name = fit_tail(&m.name, name);
        let cells = [
            (model_name.as_str(), Style::default()),
            (
                &short(&m.size_bytes, |n| fmt_bytes(*n)),
                status_style(m.size_bytes.status),
            ),
            (loaded(s.ollama.status), status_style(s.ollama.status)),
            (
                &short(&m.quantization, |q| clean(q)),
                status_style(m.quantization.status),
            ),
            (
                &short(&m.context_length, u64::to_string),
                status_style(m.context_length.status),
            ),
        ];
        list_row(
            f.buffer_mut(),
            inner,
            y,
            table_row(&cols, cells),
            i == selected,
        );
    }
}

fn detail_name(model: Option<&LoadedModel>, width: u16, room: u16) -> Vec<Line<'static>> {
    let Some(model) = model.filter(|_| room > 0) else {
        return Vec::new();
    };
    if "Model Details: ".len() + model.name.width() <= usize::from(width.saturating_sub(4)) {
        return Vec::new();
    }
    let width = width.saturating_sub(2 + 2 * detail_padding(width));
    let lines = field_wrapped("Model:", model.name.clone(), width);
    if lines.len() <= usize::from(room) {
        lines
    } else {
        Vec::new()
    }
}

fn draw_detail(
    f: &mut Frame,
    area: Rect,
    model: Option<&LoadedModel>,
    status: Status,
    mut name: Vec<Line<'static>>,
) {
    let title = model.filter(|_| name.is_empty()).map_or_else(
        || "Model Details".into(),
        |m| format!("Model Details: {}", clean(&m.name)),
    );
    let inner = detail_panel(f.buffer_mut(), area, &title);
    let lines = match model {
        Some(m) => vec![
            field("Status:", loaded(status).into()),
            field("Activity:", worded(&m.activity, |a| clean(a))),
            field("Size:", worded(&m.size_bytes, |n| fmt_bytes(*n))),
            field("Quantization:", worded(&m.quantization, |q| clean(q))),
            field("Context:", worded(&m.context_length, u64::to_string)),
            field(
                "Expiry:",
                if m.expires_at.value.is_some() {
                    worded(&m.expires_at, |at| {
                        at.format("%Y-%m-%d %H:%M:%S %:z").to_string()
                    })
                } else {
                    missing(&m.expires_at)
                },
            ),
        ],
        None => vec![Line::styled("No model selected", DIM)],
    };
    name.extend(lines);
    f.render_widget(Paragraph::new(name), inner);
}

fn draw_runtime(f: &mut Frame, area: Rect, model: Option<&LoadedModel>) {
    let inner = detail_panel(f.buffer_mut(), area, "Runtime / Placement");
    let mut lines = vec![field("Runtime:", "Ollama · Local".into())];
    if let Some(m) = model {
        lines.push(field("Placement:", worded(&m.placement, placement_name)));
        lines.push(field("VRAM:", worded(&m.vram_bytes, |n| fmt_bytes(*n))));
    } else {
        lines.push(Line::styled("Placement depends on a loaded model", DIM));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_cloud(f: &mut Frame, area: Rect, s: &Snapshot) {
    let inner = panel(f.buffer_mut(), area, "Cloud LLMs");
    let text = Line::styled(
        worded(&s.cloud_llm, |v| clean(v)),
        status_style(s.cloud_llm.status),
    );
    f.render_widget(text, inner);
}

fn empty_message(s: &Snapshot) -> String {
    if s.ollama.value.is_some() {
        if s.ollama.status == Status::Stale {
            "No models at last observation · Stale".into()
        } else {
            "No models loaded".into()
        }
    } else {
        missing(&s.ollama)
    }
}

fn draw_short(
    f: &mut Frame,
    area: Rect,
    s: &Snapshot,
    model: Option<&LoadedModel>,
    selected: bool,
) {
    let Some(m) = model else {
        f.render_widget(
            Paragraph::new(empty_message(s)).wrap(Wrap { trim: true }),
            area,
        );
        return;
    };
    let status = loaded(s.ollama.status);
    let activity = worded(&m.activity, |a| clean(a));
    let quant = short(&m.quantization, |q| clean(q));
    let ctx = short(&m.context_length, u64::to_string);
    let size = short(&m.size_bytes, |n| fmt_bytes(*n));
    let vram = short(&m.vram_bytes, |n| fmt_bytes(*n));
    let placement = short(&m.placement, placement_name);
    let first = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(1),
        area.height,
    );
    for (text, y) in [
        Line::styled(format!("MODEL {} · {status}", clean(&m.name)), ACCENT),
        Line::raw(format!("activity {activity}  quant {quant}  ctx {ctx}")),
        Line::raw(format!("size {size}  vram {vram}")),
        Line::raw(format!("placement {placement}")),
    ]
    .into_iter()
    .zip(first.y..first.bottom())
    {
        list_row(f.buffer_mut(), first, y, text, selected && y == area.y);
    }
}
