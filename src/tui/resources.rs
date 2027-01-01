use super::observe;
use super::widgets::{
    ACCENT, Column, DIM, GRAPH, MEMORY_GRAPH, Page, Panel, STANDARD, WARN, WIDE, bar, field,
    field_wrapped, history_plot, missing, rest, severity_style, status_style, status_word,
    table_header, table_row, used_of, worded,
};
use crate::{
    collect::{
        resources::Memory,
        storage::{Filesystem, MountStat},
    },
    history::History,
    model::{Observed, Status},
    notices::{NoticeKind, NoticeTarget},
    store::Snapshot,
    view::{active_warnings, fit_head, fit_tail, fmt_bytes, fmt_duration, percent, short},
};
use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span},
};
use std::collections::HashMap;
use unicode_width::UnicodeWidthStr;

pub(super) fn system_page(area: Rect, s: &Snapshot) -> Page {
    let mut page = if area.width >= super::widgets::DETAIL_WIDTH {
        Page::spaced(area)
    } else {
        Page::new(area)
    };
    let system = Panel::new(
        "System",
        vec![
            field("OS:", worded(&s.host, |h| h.os.clone())),
            field("Kernel:", worded(&s.host, |h| h.kernel.clone())),
            field("Hostname:", worded(&s.host, |h| h.hostname.clone())),
            field("Uptime:", uptime(s)),
            field("Aye:", env!("CARGO_PKG_VERSION").into()),
        ],
    );
    let cpu = Panel::new("CPU", cpu_identity(s));
    let mut memory_lines = memory_fields(s, false);
    memory_lines.push(field(
        "Swap total:",
        worded(&s.memory, |m| fmt_bytes(m.swap_total)),
    ));
    let memory = Panel::new("Memory", memory_lines);
    if area.width >= STANDARD {
        page.row([1, 1], |_| [system, cpu]);
    } else {
        page.row([1], |_| [system]);
        page.row([1], |_| [cpu]);
    }
    if area.width >= 70 {
        page.row([1, 1], |[_, gpu_width]| [memory, gpu(s, gpu_width)]);
    } else {
        page.row([1], |_| [memory]);
        page.row([1], |[gpu_width]| [gpu(s, gpu_width)]);
    }
    if area.width >= STANDARD {
        page.row([1, 1], |[mounts, devices]| {
            [
                storage(s, mounts, false),
                observe::storage_devices(s, devices),
            ]
        });
    } else {
        page.row([1], |[width]| [storage(s, width, false)]);
        page.row([1], |[width]| [observe::storage_devices(s, width)]);
    }
    observe::system_panels(&mut page, s, area.width >= STANDARD);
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

    observe::resource_panels(&mut page, s, h, boot_ms, width);
    page.row([1], |[width]| [core_usage(s, width)]);
    let memory = Panel::new("Memory Details", memory_fields(s, true));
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
    if width >= 80 {
        let combined = Panel::new(
            "Swap / Load Average",
            vec![
                field(
                    "Swap used:",
                    worded(&s.memory, |m| used_of(m.swap_used, m.swap_total)),
                ),
                field(
                    "Swap free:",
                    worded(&s.memory, |m| {
                        fmt_bytes(m.swap_total.saturating_sub(m.swap_used))
                    }),
                ),
                Line::styled("Load · 1 min / 5 min / 15 min", DIM),
                field(
                    "Load:",
                    worded(&s.load, |[a, b, c]| format!("{a:.2}  {b:.2}  {c:.2}")),
                ),
            ],
        );
        page.row([1, 1], |_| [memory, combined]);
    } else if width >= 60 {
        page.row([1], |_| [load]);
        page.row([2, 1], |_| [memory, swap]);
    } else {
        page.row([1], |_| [memory]);
        page.row([1, 1], |_| [swap, load]);
    }
    if width >= WIDE {
        page.row([3, 1], |[storage_width, gpu_width]| {
            [storage(s, storage_width, true), gpu(s, gpu_width)]
        });
        page.row([1], |[w]| [filesystems(s, w)]);
    } else {
        page.row([1], |[w]| [storage(s, w, true)]);
        page.row([1], |[w]| [filesystems(s, w)]);
        page.row([1], |[w]| [gpu(s, w)]);
    }
    observe::device_tables(&mut page, s);
    page
}

fn uptime(s: &Snapshot) -> String {
    worded(&s.uptime_secs, |secs| fmt_duration(*secs as u64))
}

fn memory_fields(s: &Snapshot, ratio: bool) -> Vec<Line<'static>> {
    let optional = |get: fn(&Memory) -> Option<u64>| {
        if s.memory.value.as_ref().is_some_and(|m| get(m).is_none()) {
            "Unavailable".into()
        } else {
            worded(&s.memory, |m| get(m).map_or_else(String::new, fmt_bytes))
        }
    };
    let mut lines = vec![
        field(
            "Used:",
            worded(&s.memory, |m| {
                if ratio {
                    used_of(m.used, m.total)
                } else {
                    fmt_bytes(m.used)
                }
            }),
        ),
        field(
            "Available:",
            worded(&s.memory, |m| fmt_bytes(m.total.saturating_sub(m.used))),
        ),
        field("Free:", optional(|m| m.free)),
        field("Buffers:", optional(|m| m.buffers)),
        field("Cached:", optional(|m| m.cached)),
        field("SReclaimable:", optional(|m| m.reclaimable)),
        field("Cache:", optional(Memory::cache)),
    ];
    if !ratio {
        lines.insert(
            0,
            field("Total:", worded(&s.memory, |m| fmt_bytes(m.total))),
        );
    }
    lines
}

fn core_usage(s: &Snapshot, width: u16) -> Panel {
    let Some(cores) = s.logical_cpus.value.as_deref() else {
        return Panel::new(
            "Per-core CPU Usage",
            vec![Line::styled(
                missing(&s.logical_cpus),
                status_style(s.logical_cpus.status),
            )],
        );
    };
    let width = usize::from(width);
    let columns = (width / 25).clamp(1, 10);
    let cell = width / columns;
    let track = cell.saturating_sub(17).min(8);
    let lines = cores
        .chunks(columns)
        .map(|cores| {
            let mut spans = Vec::new();
            for cpu in cores {
                let usage = &cpu.usage;
                let label = format!("CPU {:02} ", cpu.id);
                let text = worded(usage, |u| percent(&u.busy));
                let track = track.min(cell.saturating_sub(label.width() + text.width() + 3));
                let mut used = label.width() + text.width();
                spans.push(Span::styled(label, DIM));
                if track > 0
                    && let Some(value) = usage.value
                {
                    let (meter, style) = bar(value.busy, track);
                    spans.push(Span::styled(format!("[{meter}] "), style));
                    used += track + 3;
                }
                spans.push(Span::styled(text, status_style(usage.status)));
                spans.push(Span::raw(" ".repeat(cell.saturating_sub(used))));
            }
            Line::from(spans)
        })
        .collect();
    Panel::new(observed_title("Per-core CPU Usage", &s.logical_cpus), lines)
}

fn cpu_identity(s: &Snapshot) -> Vec<Line<'static>> {
    let packages = if s
        .topology
        .value
        .as_ref()
        .is_some_and(|t| t.packages.is_none())
    {
        "Unavailable".into()
    } else {
        worded(&s.topology, |t| {
            t.packages.map(|n| n.to_string()).unwrap_or_default()
        })
    };
    let mut lines = vec![
        field("Architecture:", worded(&s.architecture, String::clone)),
        field("Model:", worded(&s.host, |h| h.cpu_model.clone())),
        field(
            "Logical CPUs:",
            if s.logical_cpus.value.is_some() {
                worded(&s.logical_cpus, |cpu| cpu.len().to_string())
            } else {
                worded(&s.host, |h| h.cpu_count.to_string())
            },
        ),
        field(
            "Physical cores:",
            worded(&s.topology, |t| t.physical_cores.to_string()),
        ),
        field("CPU packages:", packages),
        field(
            "Threads per core:",
            worded(&s.topology, |t| {
                let (min, max) = (t.threads_per_core.start(), t.threads_per_core.end());
                if min == max {
                    min.to_string()
                } else {
                    format!("{min}–{max}")
                }
            }),
        ),
    ];
    if s.topology
        .value
        .as_ref()
        .is_some_and(|t| t.hybrid_cores.is_some())
    {
        lines.push(field(
            "P / E cores:",
            worded(&s.topology, |t| {
                t.hybrid_cores
                    .map(|(p, e)| format!("{p} / {e}"))
                    .unwrap_or_default()
            }),
        ));
    }
    lines
}

fn gpu(s: &Snapshot, width: u16) -> Panel {
    let mut lines = match s.gpus.value.as_deref() {
        None => vec![Line::styled(missing(&s.gpus), status_style(s.gpus.status))],
        Some([]) => vec![field(
            "Devices:",
            format!("None observed ({})", status_word(s.gpus.status)),
        )],
        Some(gpus) => gpus
            .iter()
            .flat_map(|g| {
                let mut lines = vec![field(
                    "Device:",
                    format!(
                        "{}{}",
                        g.name,
                        g.model
                            .as_ref()
                            .map_or_else(String::new, |model| format!(" {model}"))
                    ),
                )];
                if width >= 90 {
                    lines.push(field("Type:", g.integration.clone()));
                    if let Some(address) = &g.pci_address {
                        lines.push(field("PCI:", address.clone()));
                    }
                    if !g.device_nodes.is_empty() {
                        lines.push(field("Nodes:", g.device_nodes.join(", ")));
                    }
                }
                let memory = format!(
                    "VRAM {} · Shared {}",
                    memory_pair(&g.dedicated_memory_used, &g.dedicated_memory_total),
                    memory_pair(&g.shared_memory_used, &g.shared_memory_total)
                );
                if width < 60 {
                    lines.push(field(
                        "Usage/PM:",
                        format!(
                            "{} · {}",
                            worded(&g.usage_percent, percent),
                            worded(&g.runtime_power_state, |state| state.clone())
                        ),
                    ));
                    lines.extend(field_wrapped("Memory:", memory, width));
                } else {
                    lines.push(field("Usage:", worded(&g.usage_percent, percent)));
                    lines.extend(field_wrapped("Memory:", memory, width));
                    lines.push(field(
                        "Power:",
                        worded(&g.runtime_power_state, |state| state.clone()),
                    ));
                }
                lines
            })
            .collect(),
    };
    if s.gpus.status == Status::Stale {
        lines.insert(
            0,
            Line::styled("Device list: Stale", status_style(Status::Stale)),
        );
    }
    match s.npus.value.as_deref() {
        Some(npus) if !npus.is_empty() => {
            for npu in npus {
                lines.push(field(
                    "NPU:",
                    format!(
                        "{} · {}",
                        npu.name,
                        npu.driver.as_deref().unwrap_or("driver unknown")
                    ),
                ));
                lines.extend(field_wrapped(
                    "NPU status:",
                    format!(
                        "{} · Mem {} · PM {}",
                        worded(&npu.usage_percent, percent),
                        worded(&npu.memory_bytes, |bytes| fmt_bytes(*bytes)),
                        worded(&npu.runtime_power_state, |state| state.clone())
                    ),
                    width,
                ));
            }
        }
        _ if s.npus.status != Status::Pending => {
            lines.push(field("NPU:", status_word(s.npus.status).to_string()))
        }
        _ => {}
    }
    Panel::new("GPU / Accelerator", lines)
}

fn memory_pair(used: &Observed<u64>, total: &Observed<u64>) -> String {
    match (used.value, total.value) {
        (Some(_), Some(_)) => format!(
            "{} / {}",
            worded(used, |bytes| fmt_bytes(*bytes)),
            worded(total, |bytes| fmt_bytes(*bytes))
        ),
        (Some(_), None) => {
            format!(
                "{} used; total {}",
                worded(used, |bytes| fmt_bytes(*bytes)),
                worded(total, |bytes| fmt_bytes(*bytes))
            )
        }
        (None, _) if used.status == Status::Unsupported => "Unsupported".into(),
        (None, _) => status_word(used.status).to_string(),
    }
}

/// Capacity and inodes of local filesystems and tmpfs. The state words come from
/// the notices of the store; OK needs both values to be measured now.
fn filesystems(s: &Snapshot, width: u16) -> Panel {
    const TITLE: &str = "Filesystems & Inodes";
    let Some(list) = &s.mounts.value else {
        return Panel::new(
            TITLE,
            vec![Line::styled(
                missing(&s.mounts),
                status_style(s.mounts.status),
            )],
        );
    };
    let kind = if width >= 44 { 7 } else { 0 };
    let state = if width >= 60 { 22 } else { 11 };
    let mount = rest(width, &[kind, 5, 6, state]).min(34);
    let columns = [
        Column::text("MOUNT", mount),
        Column::text("TYPE", kind),
        Column::number("CAP", 5),
        Column::number("INODES", 6),
        Column::text("STATE", state),
    ];
    let mut lines = vec![table_header(&columns)];
    let mut details = Vec::new();
    for m in list {
        let (text, style) = mount_state(s, m);
        lines.push(table_row(
            &columns,
            [
                (fit_tail(&m.mount, mount).as_str(), Style::default()),
                (m.fs_type.as_str(), DIM),
                (
                    &short(&m.capacity, |u| percent(&u.percent)),
                    status_style(m.capacity.status),
                ),
                (
                    &short(&m.inodes, |i| percent(&i.percent)),
                    status_style(m.inodes.status),
                ),
                (&text, style),
            ],
        ));
        details.extend(field_wrapped("Mount:", m.mount.clone(), width));
        let capacity = match &m.capacity.value {
            Some(_) => worded(&m.capacity, |u| {
                format!("{} of {} used", fmt_bytes(u.used), fmt_bytes(u.total))
            }),
            None => missing(&m.capacity),
        };
        let limit = if m.is_tmpfs { " (tmpfs limit)" } else { "" };
        details.extend(field_wrapped(
            "  Capacity:",
            format!("{capacity}{limit}"),
            width,
        ));
        let inodes = match &m.inodes.value {
            Some(_) => worded(&m.inodes, |i| {
                format!(
                    "{} used, {} available, {} total",
                    i.used, i.available, i.total
                )
            }),
            None => missing(&m.inodes),
        };
        details.extend(field_wrapped("  Inodes:", inodes, width));
    }
    if list.is_empty() {
        lines.push(Line::styled("No filesystems observed", DIM));
    }
    if s.mounts_truncated {
        lines.push(Line::styled("More tmpfs mounts exist (64 listed)", WARN));
    }
    lines.extend(field_wrapped(
        "tmpfs:",
        "size is a limit, not reserved RAM; not added to totals".into(),
        width,
    ));
    lines.extend(details);
    Panel::new(observed_title(TITLE, &s.mounts), lines)
}

fn mount_state(s: &Snapshot, m: &MountStat) -> (String, Style) {
    let mut words = Vec::new();
    let mut worst = None;
    for n in active_warnings(&s.notices) {
        let NoticeTarget::Filesystem { mount, device } = &n.target else {
            continue;
        };
        if (mount, device) != (&m.mount, &m.device) {
            continue;
        }
        let level = n.severity.label();
        words.push(match n.kind {
            NoticeKind::StorageCapacity => format!("CAP {level}"),
            NoticeKind::InodeExhausted => "INODE FULL".into(),
            _ => format!("INODE {level}"),
        });
        worst = worst.max(Some(n.severity));
    }
    let mut unmeasured = None;
    for (name, status) in [("CAP", m.capacity.status), ("INODE", m.inodes.status)] {
        if status != Status::Ok {
            words.push(format!("{name} {}", state_word(status)));
            unmeasured.get_or_insert(status);
        }
    }
    if words.is_empty() {
        return ("OK".into(), ACCENT);
    }
    let style = worst.map_or_else(
        || status_style(unmeasured.unwrap_or(Status::Ok)),
        severity_style,
    );
    (words.join(", "), style)
}

/// Short enough for the STATE column
fn state_word(status: Status) -> &'static str {
    match status {
        Status::Unsupported => "unsup",
        Status::Unavailable => "n/a",
        Status::Stale => "stale",
        Status::Pending => "...",
        Status::Unknown | Status::Ok => "?",
    }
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
        width
            .saturating_sub(fixed.iter().sum::<usize>() + fixed.iter().filter(|&&w| w > 0).count())
            .min(34)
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
        .filter(|list| {
            mount > 0 && (abbreviate_mount || list.iter().any(|fs| fs.mount.width() > mount))
        })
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
    if let (Some(labels), Some(list)) = (mount_labels, &s.filesystems.value) {
        for (i, (label, fs)) in labels.iter().zip(list).enumerate() {
            if label.trim_end() != crate::view::clean(&fs.mount) {
                let label = format!("Mount #{}:", i + 1);
                lines.extend(super::widgets::field_wrapped(
                    &label,
                    fs.mount.clone(),
                    width as u16,
                ));
            }
        }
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
