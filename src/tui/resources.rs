use super::widgets::{
    Column, DIM, GRAPH, MEMORY_GRAPH, Page, Panel, STANDARD, WIDE, bar, field, history_plot,
    missing, status_style, status_word, table_header, table_row, used_of, worded,
};
use crate::{
    collect::storage::Filesystem,
    history::History,
    model::{Observed, Status},
    store::Snapshot,
    view::{fit_head, fit_tail, fmt_bytes, fmt_duration, percent, short},
};
use ratatui::{layout::Rect, style::Style, text::Line};
use std::collections::HashMap;
use unicode_width::UnicodeWidthStr;

pub(super) fn system_page(area: Rect, s: &Snapshot) -> Page {
    let mut page = Page::new(area);
    let system = Panel::new(
        "System",
        vec![
            field("OS:", worded(&s.host, |h| h.os.clone())),
            field("Kernel:", worded(&s.host, |h| h.kernel.clone())),
            field("Hostname:", worded(&s.host, |h| h.hostname.clone())),
            field("Uptime:", uptime(s)),
            field("Architecture:", "Unsupported".into()),
            field("Aye:", env!("CARGO_PKG_VERSION").into()),
        ],
    );
    let cpu = Panel::new("CPU", cpu_identity(s));
    let memory = Panel::new(
        "Memory",
        vec![
            field("Total:", worded(&s.memory, |m| fmt_bytes(m.total))),
            field("Used:", worded(&s.memory, |m| fmt_bytes(m.used))),
            field("Available:", available(s)),
            field(
                "Swap total:",
                worded(&s.memory, |m| fmt_bytes(m.swap_total)),
            ),
        ],
    );
    if area.width >= STANDARD {
        page.row([1, 1], |_| [system, cpu]);
    } else {
        page.row([1], |_| [system]);
        page.row([1], |_| [cpu]);
    }
    if area.width >= 70 {
        page.row([1, 1], |_| [memory, gpu(s)]);
    } else {
        page.row([1], |_| [memory]);
        page.row([1], |_| [gpu(s)]);
    }
    page.row([1], |[width]| [storage(s, width, false)]);
    page
}

pub(super) fn resources_page(area: Rect, s: &Snapshot, h: &History, boot_ms: u64) -> Page {
    let mut page = Page::new(area);
    let width = area.width;
    let rows = match width {
        WIDE.. => 7,
        STANDARD.. => 5,
        _ => 3,
    };
    let cpu_chart = |w| {
        let value = worded(&s.cpu_percent, percent);
        let mut lines = vec![Line::styled(
            format!("CPU {value} · host total"),
            status_style(s.cpu_percent.status),
        )];
        lines.extend(history_plot(&h.cpu, boot_ms, w, rows, GRAPH));
        Panel::new("CPU Usage", lines)
    };
    let memory_chart = |w| {
        let value = worded(&s.memory, |m| {
            if m.total == 0 {
                return fmt_bytes(m.used);
            }
            percent(&(m.used as f64 * 100.0 / m.total as f64))
        });
        let mut lines = vec![Line::styled(
            format!("{value} used"),
            status_style(s.memory.status),
        )];
        lines.extend(history_plot(&h.memory, boot_ms, w, rows, MEMORY_GRAPH));
        Panel::new("Memory Usage", lines)
    };
    if width >= STANDARD {
        page.row([1, 1], |[cpu, memory]| {
            [cpu_chart(cpu), memory_chart(memory)]
        });
    } else {
        page.row([1], |[w]| [cpu_chart(w)]);
        page.row([1], |[w]| [memory_chart(w)]);
    }

    let cpu = Panel::new(
        "CPU Detail",
        vec![
            field(
                "Logical cores:",
                worded(&s.host, |h| h.cpu_count.to_string()),
            ),
            field("Per-core usage:", "Unsupported".into()),
        ],
    );
    let memory = Panel::new(
        "Memory",
        vec![
            field("Used:", worded(&s.memory, |m| used_of(m.used, m.total))),
            field("Available:", available(s)),
            field("Cache:", "Unsupported".into()),
        ],
    );
    let swap = Panel::new(
        "Swap",
        vec![
            field(
                "Used:",
                worded(&s.memory, |m| used_of(m.swap_used, m.swap_total)),
            ),
            field(
                "Free:",
                worded(&s.memory, |m| {
                    fmt_bytes(m.swap_total.saturating_sub(m.swap_used))
                }),
            ),
        ],
    );
    let load = Panel::new(
        "Load Average",
        vec![
            Line::styled("1 min / 5 min / 15 min", DIM),
            Line::raw(worded(&s.load, |[a, b, c]| {
                format!("{a:.2}  {b:.2}  {c:.2}")
            })),
        ],
    );
    if width >= WIDE {
        page.row([1, 1, 1, 1], |_| [cpu, memory, swap, load]);
        page.row([3, 1], |[storage_width, _]| {
            [storage(s, storage_width, true), gpu(s)]
        });
    } else if width >= 60 {
        page.row([1, 1], |_| [cpu, memory]);
        page.row([1, 1], |_| [swap, load]);
        page.row([1], |[w]| [storage(s, w, true)]);
        page.row([1], |_| [gpu(s)]);
    } else {
        for panel in [
            cpu,
            memory,
            swap,
            load,
            storage(s, width.saturating_sub(4), true),
            gpu(s),
        ] {
            page.row([1], |_| [panel]);
        }
    }
    page
}

fn uptime(s: &Snapshot) -> String {
    worded(&s.uptime_secs, |secs| fmt_duration(*secs as u64))
}

fn available(s: &Snapshot) -> String {
    worded(&s.memory, |m| fmt_bytes(m.total.saturating_sub(m.used)))
}

fn cpu_identity(s: &Snapshot) -> Vec<Line<'static>> {
    vec![
        field("Model:", worded(&s.host, |h| h.cpu_model.clone())),
        field(
            "Logical cores:",
            worded(&s.host, |h| h.cpu_count.to_string()),
        ),
        field("Physical cores:", "Unsupported".into()),
    ]
}

fn gpu(s: &Snapshot) -> Panel {
    let mut lines = match s.gpus.value.as_deref() {
        None => vec![Line::styled(missing(&s.gpus), status_style(s.gpus.status))],
        Some([]) => vec![field(
            "Devices:",
            format!("None observed ({})", status_word(s.gpus.status)),
        )],
        Some(gpus) => gpus
            .iter()
            .flat_map(|g| {
                [
                    field("Device:", g.name.clone()),
                    field("Usage:", worded(&g.usage_percent, percent)),
                ]
            })
            .collect(),
    };
    if s.gpus.status == Status::Stale {
        lines.insert(
            0,
            Line::styled("Device list: Stale", status_style(Status::Stale)),
        );
    }
    lines.push(field("VRAM:", "Unsupported".into()));
    Panel::new("GPU / Accelerator", lines)
}

// One column definition drives both the headers and cells for the two Storage panels.
fn storage(s: &Snapshot, width: u16, with_bar: bool) -> Panel {
    let width = usize::from(width);
    let mut track = match (with_bar, width) {
        (true, 90..) => 24,
        (true, 56..) => 16,
        (true, 44..) => 10,
        _ => 0,
    };
    let total = if width >= 32 { 6 } else { 0 };
    let mut free = if width >= 38 { 6 } else { 0 };
    let filesystem = match width {
        48.. => 10,
        25.. => 5,
        _ => 0,
    };
    let mount_width = |free, track| {
        let fixed = [filesystem, total, 6, free, 5, track];
        width.saturating_sub(fixed.iter().sum::<usize>() + fixed.iter().filter(|&&w| w > 0).count())
    };
    let mut abbreviate_mount = false;
    if with_bar {
        // Prioritize readable mount names over the bar and redundant free-space column.
        let preferred = s
            .filesystems
            .value
            .iter()
            .flatten()
            .map(|fs| fs.mount.width())
            .max()
            .unwrap_or(0)
            .clamp("MOUNT".len(), 16);
        if mount_width(free, track) < preferred {
            abbreviate_mount = true;
            track = 0;
            if mount_width(free, track) < preferred {
                free = 0;
            }
        }
    }
    let mount = mount_width(free, track);
    let mount_labels = s
        .filesystems
        .value
        .as_deref()
        .filter(|_| abbreviate_mount && mount > 0)
        .map(|list| abbreviated_mount_labels(list, mount));
    let cols = [
        Column::text("MOUNT", mount),
        Column::text(
            if filesystem >= 10 { "FILESYSTEM" } else { "FS" },
            filesystem,
        ),
        Column::number("TOTAL", total),
        Column::number("USED", 6),
        Column::number("FREE", free),
        Column::number("USE%", 5),
        Column::text("USAGE BAR", track),
    ];
    let mut lines = vec![table_header(&cols)];
    match s.filesystems.value.as_deref() {
        None => lines.push(Line::styled(
            missing(&s.filesystems),
            status_style(s.filesystems.status),
        )),
        Some([]) => lines.push(Line::styled("No filesystems observed", DIM)),
        Some(list) => lines.extend(list.iter().enumerate().map(|(index, fs)| {
            let bytes = |f: fn(&crate::collect::storage::DiskUsage) -> u64| {
                short(&fs.usage, |u| fmt_bytes(f(u)))
            };
            let (bar, color) = fs.usage.value.as_ref().map_or_else(
                || (String::new(), status_style(fs.usage.status)),
                |usage| bar(usage.percent, track),
            );
            let usage_style = if fs.usage.status == Status::Ok {
                color
            } else {
                status_style(fs.usage.status)
            };
            let mount_name = mount_labels
                .as_ref()
                .map_or(fs.mount.as_str(), |labels| labels[index].as_str());
            let cells = [
                (mount_name, Style::default()),
                (fs.fs_type.as_str(), DIM),
                (&bytes(|u| u.total), DIM),
                (&bytes(|u| u.used), Style::default()),
                (&bytes(|u| u.total.saturating_sub(u.used)), DIM),
                (&short(&fs.usage, |u| percent(&u.percent)), usage_style),
                (&bar, usage_style),
            ];
            table_row(&cols, cells)
        })),
    }
    Panel::new(observed_title("Storage", &s.filesystems), lines)
}

fn abbreviated_mount_labels(filesystems: &[Filesystem], width: usize) -> Vec<String> {
    let mut labels: Vec<_> = filesystems
        .iter()
        .map(|fs| fit_tail(&fs.mount, width))
        .collect();

    // Keep the parent visible when multiple mount paths end alike.
    let duplicated_tails = duplicate_labels(&labels);
    for ((label, fs), duplicate) in labels.iter_mut().zip(filesystems).zip(duplicated_tails) {
        if duplicate {
            *label = fit_head(&fs.mount, width);
        }
    }

    // If neither end distinguishes the mounts, use their table row numbers.
    let duplicated_labels = duplicate_labels(&labels);
    for (index, ((label, fs), duplicate)) in labels
        .iter_mut()
        .zip(filesystems)
        .zip(duplicated_labels)
        .enumerate()
    {
        if duplicate {
            let marker = format!("#{} ", index + 1);
            let tail = fit_tail(&fs.mount, width.saturating_sub(marker.len()));
            *label = marker + &tail;
        }
    }
    labels
}

fn duplicate_labels(labels: &[String]) -> Vec<bool> {
    let mut counts = HashMap::new();
    for label in labels {
        *counts.entry(label.as_str()).or_insert(0) += 1;
    }
    labels
        .iter()
        .map(|label| counts[label.as_str()] > 1)
        .collect()
}

fn observed_title<T>(title: &str, value: &Observed<T>) -> String {
    if value.status == Status::Stale {
        format!("{title} · Stale")
    } else {
        title.into()
    }
}
