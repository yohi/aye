//! Disk, network, pressure, thermal, power and frequency panels.

use super::widgets::{
    Column, DIM, GRAPH, MEMORY_GRAPH, Page, Panel, STANDARD, WARN, field, field_wrapped, missing,
    scaled_plot, status_style, table_header, table_row, worded,
};
use crate::{
    collect::observe::{
        disk::{DiskDevice, DiskKind, DiskRates},
        net::{NetInterface, NetRates},
        power::package_power,
        psi::{Psi, PsiLine},
        sensors::TempRole,
    },
    history::History,
    model::{Observed, Status},
    store::Snapshot,
    view::{clean, fmt_celsius, fmt_ghz, fmt_rate, fmt_watts, short},
};
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

/// Rows of one device table. More are counted, not drawn.
const MAX_ROWS: usize = 64;

fn disk_total<U: Clone>(s: &Snapshot, get: impl Fn(&DiskRates) -> U) -> Observed<U> {
    map(s.disks.value.as_ref().map(|d| &d.total), &s.disks, get)
}

fn net_total<U: Clone>(s: &Snapshot, get: impl Fn(&NetRates) -> U) -> Observed<U> {
    map(
        s.network.value.as_ref().map(|n| &n.physical),
        &s.network,
        get,
    )
}

/// A field of an inner observation, or the outer status when there is none.
fn map<O, T, U: Clone>(
    inner: Option<&Observed<T>>,
    outer: &Observed<O>,
    get: impl Fn(&T) -> U,
) -> Observed<U> {
    let (value, status, source, at, boot, reason) = match inner {
        Some(o) => (
            o.value.as_ref().map(get),
            o.status,
            o.source,
            o.observed_at_ms,
            o.observed_boot_ms,
            o.reason,
        ),
        None => (
            None,
            outer.status,
            outer.source,
            outer.observed_at_ms,
            outer.observed_boot_ms,
            outer.reason,
        ),
    };
    Observed {
        value,
        status,
        source,
        observed_at_ms: at,
        observed_boot_ms: boot,
        reason,
    }
}

fn temperature(s: &Snapshot) -> Observed<f64> {
    match &s.thermal.value {
        Some(t) => t.cpu_temperature(),
        None => map(None::<&Observed<f64>>, &s.thermal, |v| *v),
    }
}

fn watts(s: &Snapshot) -> Observed<f64> {
    match &s.power.value {
        Some(domains) => package_power(domains),
        None => map(None::<&Observed<f64>>, &s.power, |v| *v),
    }
}

/// Overview line(s). Empty until something has been observed.
pub(super) fn summary(s: &Snapshot, width: u16) -> Vec<Line<'static>> {
    let waiting = [
        s.disks.status,
        s.network.status,
        s.thermal.status,
        s.power.status,
    ]
    .iter()
    .all(|&status| status == Status::Pending);
    if waiting {
        return Vec::new();
    }
    let rate = |o: Observed<f64>| worded(&o, |v| fmt_rate(*v));
    let width = usize::from(width);
    let pair = |first: String, second: String| packed(vec![first, second], " ", width);
    let mut io = pair(
        format!("Disk R {}", rate(disk_total(s, |r| r.read_bps))),
        format!("W {}", rate(disk_total(s, |r| r.write_bps))),
    );
    io.extend(pair(
        format!("Net RX {}", rate(net_total(s, |r| r.rx_bps))),
        format!("TX {}", rate(net_total(s, |r| r.tx_bps))),
    ));
    let heat = vec![
        format!("CPU {}", worded(&temperature(s), fmt_celsius)),
        format!("Pkg {}", worded(&watts(s), fmt_watts)),
    ];
    let joined = format!("{} · {}", io.join(" · "), heat.join(" · "));
    let lines = if joined.width() <= width {
        vec![joined]
    } else {
        let mut lines = packed(io, " · ", width);
        lines.extend(packed(heat, " · ", width));
        lines
    };
    lines.into_iter().map(Line::raw).collect()
}

/// Joins parts into as few lines as fit the width. A part is never cut.
fn packed(parts: Vec<String>, separator: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for part in parts {
        match lines.last_mut() {
            Some(line) if line.width() + separator.width() + part.width() <= width => {
                *line += separator;
                *line += &part;
            }
            _ => lines.push(part),
        }
    }
    lines
}

/// Warns only against the threshold each package sensor itself publishes.
pub(super) fn temperature_warning(s: &Snapshot) -> Vec<Line<'static>> {
    let packages: Vec<_> = s
        .thermal
        .value
        .iter()
        .flat_map(|t| &t.temps)
        .filter(|t| t.role == TempRole::CpuPackage)
        .collect();
    let mut lines = Vec::new();
    for sensor in &packages {
        let Some(value) = sensor
            .celsius
            .value
            .filter(|_| sensor.celsius.status == Status::Ok)
        else {
            continue;
        };
        let Some(limit) = sensor.high.or(sensor.critical.map(|c| c - 10.0)) else {
            continue;
        };
        if value < limit {
            continue;
        }
        let critical = sensor
            .critical
            .map_or_else(String::new, |c| format!(", critical {}", fmt_celsius(&c)));
        // Several packages look alike without their labels.
        let which = sensor
            .label
            .as_deref()
            .filter(|_| packages.len() > 1)
            .map_or_else(String::new, |l| format!(" · {}", clean(l)));
        lines.push(Line::styled(
            format!(
                "! CPU package {}{which} (sensor high {}{critical})",
                fmt_celsius(&value),
                fmt_celsius(&limit)
            ),
            WARN,
        ));
    }
    lines
}

/// A value, or the status with its reason
fn reading<T>(
    label: &str,
    o: &Observed<T>,
    f: impl Fn(&T) -> String,
    width: u16,
) -> Vec<Line<'static>> {
    let text = match &o.value {
        Some(_) => worded(o, f),
        None => missing(o),
    };
    field_wrapped(label, text, width)
}

pub(super) fn resource_panels(
    page: &mut Page,
    s: &Snapshot,
    h: &History,
    boot_ms: u64,
    width: u16,
) {
    if width >= STANDARD {
        page.row([1, 1], |[disk, net]| {
            [
                disk_panel(s, h, boot_ms, disk),
                network_panel(s, h, boot_ms, net),
            ]
        });
        page.row([1, 1], |[pressure, thermal]| {
            [
                pressure_panel(s, pressure),
                thermal_panel(s, h, boot_ms, thermal),
            ]
        });
    } else {
        page.row([1], |[w]| [disk_panel(s, h, boot_ms, w)]);
        page.row([1], |[w]| [network_panel(s, h, boot_ms, w)]);
        page.row([1], |[w]| [pressure_panel(s, w)]);
        page.row([1], |[w]| [thermal_panel(s, h, boot_ms, w)]);
    }
}

fn rate_of(value: f64) -> String {
    fmt_rate(value)
}

fn disk_panel(s: &Snapshot, h: &History, boot_ms: u64, width: u16) -> Panel {
    let mut lines = Vec::new();
    for (label, value, series, style) in [
        ("Read", disk_total(s, |r| r.read_bps), &h.disk_read, GRAPH),
        (
            "Write",
            disk_total(s, |r| r.write_bps),
            &h.disk_write,
            MEMORY_GRAPH,
        ),
    ] {
        lines.extend(reading(label, &value, |v| fmt_rate(*v), width));
        lines.extend(scaled_plot(series, boot_ms, width, 2, style, rate_of));
    }
    let iops = disk_total(s, |r| (r.read_iops, r.write_iops));
    lines.extend(reading(
        "IOPS:",
        &iops,
        |(r, w)| format!("R {r:.0} · W {w:.0}"),
        width,
    ));
    let count = s.disks.value.as_ref().map_or(0, |d| d.physical);
    lines.push(Line::styled(
        format!("Total of {count} physical disk(s)"),
        DIM,
    ));
    Panel::new("Disk I/O", lines)
}

fn network_panel(s: &Snapshot, h: &History, boot_ms: u64, width: u16) -> Panel {
    let mut lines = Vec::new();
    for (label, value, series, style) in [
        ("RX", net_total(s, |r| r.rx_bps), &h.net_rx, GRAPH),
        ("TX", net_total(s, |r| r.tx_bps), &h.net_tx, MEMORY_GRAPH),
    ] {
        lines.extend(reading(label, &value, |v| fmt_rate(*v), width));
        lines.extend(scaled_plot(series, boot_ms, width, 2, style, rate_of));
    }
    let overlapping = map(
        s.network.value.as_ref().map(|n| &n.virtual_total),
        &s.network,
        |r| (r.rx_bps, r.tx_bps),
    );
    lines.extend(reading(
        "Virtual (may overlap):",
        &overlapping,
        |(rx, tx)| format!("RX {} TX {}", fmt_rate(*rx), fmt_rate(*tx)),
        width,
    ));
    lines.push(Line::styled("RX/TX: physical interfaces only", DIM));
    Panel::new("Network I/O", lines)
}

fn pressure_panel(s: &Snapshot, width: u16) -> Panel {
    let mut lines = vec![Line::styled("Stalled time · 10s / 60s / 300s avg", DIM)];
    let averages = |l: &PsiLine| format!("{:.1}% {:.1}% {:.1}%", l.avg10, l.avg60, l.avg300);
    for (name, observed) in [
        ("CPU", &s.pressure.cpu),
        ("Memory", &s.pressure.memory),
        ("I/O", &s.pressure.io),
    ] {
        match &observed.value {
            None => lines.extend(field_wrapped(
                &format!("{name:<6}"),
                missing(observed),
                width,
            )),
            Some(Psi { some, full }) => {
                let stale = if observed.status == Status::Stale {
                    " Stale"
                } else {
                    ""
                };
                lines.extend(field_wrapped(
                    &format!("{name:<6} some"),
                    format!("{}{stale}", averages(some)),
                    width,
                ));
                lines.extend(field_wrapped(
                    "       full",
                    full.as_ref()
                        .map_or_else(|| "N/A".into(), |l| format!("{}{stale}", averages(l))),
                    width,
                ));
            }
        }
    }
    Panel::new("Pressure", lines)
}

fn celsius_of(value: f64) -> String {
    fmt_celsius(&value)
}

fn watts_of(value: f64) -> String {
    fmt_watts(&value)
}

fn thermal_panel(s: &Snapshot, h: &History, boot_ms: u64, width: u16) -> Panel {
    let mut lines = reading("CPU package:", &temperature(s), fmt_celsius, width);
    lines.extend(scaled_plot(
        &h.cpu_temperature,
        boot_ms,
        width,
        1,
        GRAPH,
        celsius_of,
    ));
    lines.extend(reading("Package power:", &watts(s), fmt_watts, width));
    lines.extend(scaled_plot(
        &h.package_power,
        boot_ms,
        width,
        1,
        MEMORY_GRAPH,
        watts_of,
    ));
    let frequency = match &s.cpufreq.value {
        Some(policies) => {
            let measured: Vec<u64> = policies
                .iter()
                .filter_map(|p| p.current_khz.value)
                .collect();
            match (measured.iter().min(), measured.iter().max()) {
                (Some(&min), Some(&max)) => {
                    let mean = measured.iter().sum::<u64>() / measured.len() as u64;
                    let stale = if s.cpufreq.status == Status::Stale {
                        " Stale"
                    } else {
                        ""
                    };
                    format!(
                        "{} avg ({} – {}){stale}",
                        fmt_ghz(mean),
                        fmt_ghz(min),
                        fmt_ghz(max)
                    )
                }
                _ => "Unavailable".into(),
            }
        }
        None => missing(&s.cpufreq),
    };
    lines.extend(field_wrapped("CPU frequency:", frequency, width));
    if let Some(thermal) = &s.thermal.value {
        for sensor in thermal.temps.iter().filter(|t| t.role == TempRole::Gpu) {
            let label = sensor.label.as_deref().unwrap_or("temp");
            lines.extend(reading(
                &format!("GPU {}:", clean(label)),
                &sensor.celsius,
                fmt_celsius,
                width,
            ));
        }
        for power in &thermal.gpu_power {
            let kind = if power.average { "average" } else { "now" };
            lines.extend(reading(
                &format!("GPU power ({kind}):"),
                &power.watts,
                fmt_watts,
                width,
            ));
        }
        for fan in &thermal.fans {
            let label = fan.label.as_deref().unwrap_or(&fan.driver);
            lines.extend(reading(
                &format!("Fan {}:", clean(label)),
                &fan.rpm,
                |rpm| format!("{rpm} RPM"),
                width,
            ));
        }
    }
    Panel::new("Thermal / Power", lines)
}

/// Idle loop and RAM devices would bury the real disks.
fn listed(d: &DiskDevice) -> bool {
    !matches!(d.kind, DiskKind::Loop | DiskKind::Ram)
        || d.rates
            .value
            .is_some_and(|r| r.read_bps > 0.0 || r.write_bps > 0.0)
}

/// Columns are dropped from the right until the row fits.
fn fit<const N: usize>(mut columns: [Column; N], width: u16) -> [Column; N] {
    let mut used = 0;
    for column in &mut columns {
        used += column.width + usize::from(used > 0);
        if used > usize::from(width) {
            column.width = 0;
        }
    }
    columns
}

fn more(lines: &mut Vec<Line<'static>>, total: usize) {
    if total > MAX_ROWS {
        lines.push(Line::styled(format!("+{} more", total - MAX_ROWS), DIM));
    }
}

fn table<const N: usize>(
    columns: &[Column; N],
    cells: [String; N],
    style_of: Status,
) -> Line<'static> {
    let style = if style_of == Status::Ok {
        Default::default()
    } else {
        status_style(style_of)
    };
    table_row(columns, cells.iter().map(|c| (c.as_str(), style)))
}

pub(super) fn device_tables(page: &mut Page, s: &Snapshot) {
    page.row([1], |[width]| [disk_table(s, width)]);
    page.row([1], |[width]| [interface_table(s, width)]);
}

fn disk_table(s: &Snapshot, width: u16) -> Panel {
    let Some(report) = &s.disks.value else {
        return Panel::new("Disk Devices", vec![Line::raw(missing(&s.disks))]);
    };
    let columns = fit(
        [
            Column::text("DEVICE", 12),
            Column::number("READ/s", 10),
            Column::number("WRITE/s", 10),
            Column::text("KIND", 9),
            Column::number("R IOPS", 7),
            Column::number("W IOPS", 7),
            Column::number("BUSY", 5),
        ],
        width,
    );
    let mut lines = vec![table_header(&columns)];
    let shown: Vec<_> = report.devices.iter().filter(|d| listed(d)).collect();
    for d in shown.iter().take(MAX_ROWS) {
        let rate = |f: fn(&DiskRates) -> String| short(&d.rates, f);
        lines.push(table(
            &columns,
            [
                clean(&d.name),
                rate(|r| fmt_rate(r.read_bps)),
                rate(|r| fmt_rate(r.write_bps)),
                d.kind.name().into(),
                rate(|r| format!("{:.0}", r.read_iops)),
                rate(|r| format!("{:.0}", r.write_iops)),
                short(&d.busy_percent, |v| format!("{v:.0}%")),
            ],
            d.rates.status,
        ));
    }
    more(&mut lines, shown.len());
    lines.push(Line::styled("Partitions, dm and md repeat disk I/O", DIM));
    Panel::new("Disk Devices", lines)
}

fn interface_table(s: &Snapshot, width: u16) -> Panel {
    let Some(report) = &s.network.value else {
        return Panel::new("Network Interfaces", vec![Line::raw(missing(&s.network))]);
    };
    let columns = fit(
        [
            Column::text("INTERFACE", 15),
            Column::number("RX/s", 10),
            Column::number("TX/s", 10),
            Column::text("STATE", 7),
            Column::text("KIND", 8),
            Column::number("ERRORS", 7),
            Column::number("DROPS", 9),
        ],
        width,
    );
    let mut lines = vec![table_header(&columns)];
    for i in report.interfaces.iter().take(MAX_ROWS) {
        let rate = |f: fn(&NetRates) -> String| short(&i.rates, f);
        lines.push(table(
            &columns,
            [
                clean(&i.name),
                rate(|r| fmt_rate(r.rx_bps)),
                rate(|r| fmt_rate(r.tx_bps)),
                i.state.as_deref().map_or_else(|| "?".into(), clean),
                i.kind.name().into(),
                i.rx_errors.saturating_add(i.tx_errors).to_string(),
                i.rx_drops.saturating_add(i.tx_drops).to_string(),
            ],
            i.rates.status,
        ));
    }
    more(&mut lines, report.interfaces.len());
    lines.push(Line::styled("Errors and drops since creation", DIM));
    Panel::new("Network Interfaces", lines)
}

pub(super) fn system_panels(page: &mut Page, s: &Snapshot) {
    page.row([1], |[width]| [storage_devices(s, width)]);
    page.row([1], |[width]| [network_details(s, width)]);
    page.row([1], |[width]| [frequency_policies(s, width)]);
    page.row([1], |[width]| [sensor_list(s, width)]);
    page.row([1], |[width]| [power_domains(s, width)]);
}

fn storage_devices(s: &Snapshot, width: u16) -> Panel {
    let lines = match &s.disks.value {
        None => vec![Line::raw(missing(&s.disks))],
        Some(report) => report
            .devices
            .iter()
            .filter(|d| !matches!(d.kind, DiskKind::Partition) && listed(d))
            .take(MAX_ROWS)
            .flat_map(|d| {
                let mut text = format!("{} · {}:{}", d.kind.name(), d.devno.0, d.devno.1);
                if let Some(transport) = d.transport {
                    text += &format!(" · {transport}");
                }
                for extra in [&d.model, &d.mapper].into_iter().flatten() {
                    text += &format!(" · {extra}");
                }
                if !d.backing.is_empty() {
                    text += &format!(" · on {}", d.backing.join(", "));
                }
                field_wrapped(&format!("{}:", clean(&d.name)), text, width)
            })
            .collect(),
    };
    Panel::new("Storage Devices", lines)
}

fn network_details(s: &Snapshot, width: u16) -> Panel {
    let lines = match &s.network.value {
        None => vec![Line::raw(missing(&s.network))],
        Some(report) => report
            .interfaces
            .iter()
            .take(MAX_ROWS)
            .flat_map(|i| field_wrapped(&format!("{}:", clean(&i.name)), link_text(i), width))
            .collect(),
    };
    Panel::new("Network Interfaces", lines)
}

fn link_text(i: &NetInterface) -> String {
    let mut text = i.kind.name().to_string();
    if i.wireless {
        text += " · wireless";
    }
    if let Some(index) = i.ifindex {
        text += &format!(" · ifindex {index}");
    }
    if let Some(state) = &i.state {
        text += &format!(" · {state}");
    }
    if let Some(speed) = i.speed_mbps {
        text += &format!(" · {speed}Mb/s");
    }
    if let Some(duplex) = &i.duplex {
        text += &format!(" {duplex} duplex");
    }
    if let Some(mtu) = i.mtu {
        text += &format!(" · MTU {mtu}");
    }
    text
}

fn frequency_policies(s: &Snapshot, width: u16) -> Panel {
    let mut lines = Vec::new();
    match &s.cpufreq.value {
        None => lines.push(Line::raw(missing(&s.cpufreq))),
        Some(policies) => {
            // Policies with the same limits and governor share one line.
            let mut groups: Vec<(String, Vec<&str>)> = Vec::new();
            for p in policies {
                let ghz = |khz: Option<u64>| khz.map_or_else(|| "?".into(), fmt_ghz);
                let limits = format!(
                    "{} – {} · {}",
                    ghz(p.min_khz),
                    ghz(p.max_khz),
                    p.governor.as_deref().unwrap_or("governor unknown")
                );
                match groups.iter_mut().find(|(l, _)| *l == limits) {
                    Some((_, cpus)) => cpus.push(&p.cpus),
                    None => groups.push((limits, vec![&p.cpus])),
                }
            }
            for (limits, cpus) in groups {
                lines.extend(field_wrapped("CPUs", cpus.join(","), width));
                lines.extend(field_wrapped("  Limits:", limits, width));
            }
            let mut sources: Vec<_> = policies.iter().map(|p| p.current_khz.source).collect();
            sources.sort_unstable();
            sources.dedup();
            lines.extend(field_wrapped("Current from:", sources.join(", "), width));
        }
    }
    Panel::new("CPU Frequency", lines)
}

fn sensor_list(s: &Snapshot, width: u16) -> Panel {
    let mut lines = Vec::new();
    match &s.thermal.value {
        None => lines.push(Line::raw(missing(&s.thermal))),
        Some(thermal) => {
            for t in thermal.temps.iter().take(MAX_ROWS) {
                let name = format!(
                    "{} {}:",
                    clean(&t.driver),
                    clean(t.label.as_deref().unwrap_or("(no label)"))
                );
                let mut text = match t.celsius.value {
                    Some(_) => worded(&t.celsius, fmt_celsius),
                    None => missing(&t.celsius),
                };
                for (what, limit) in [("high", t.high), ("critical", t.critical)] {
                    if let Some(limit) = limit {
                        text += &format!(" · {what} {}", fmt_celsius(&limit));
                    }
                }
                lines.extend(field_wrapped(&name, text, width));
            }
            more(&mut lines, thermal.temps.len());
            for skipped in &thermal.skipped {
                lines.extend(field_wrapped(
                    &format!("{} {}:", clean(&skipped.driver), clean(&skipped.device)),
                    skipped.reason.into(),
                    width,
                ));
            }
            if thermal.fans.is_empty() {
                lines.push(field("Fans:", "not reported".into()));
            }
        }
    }
    Panel::new("Sensors", lines)
}

fn power_domains(s: &Snapshot, width: u16) -> Panel {
    let mut lines = match &s.power.value {
        None => vec![Line::raw(missing(&s.power))],
        Some(domains) => domains
            .iter()
            .flat_map(|d| {
                let label = format!("{} ({}):", clean(&d.name), clean(&d.id));
                let within = d
                    .parent
                    .as_ref()
                    .map_or_else(String::new, |p| format!(" · inside {p}"));
                let value = match d.watts.value {
                    Some(_) => worded(&d.watts, fmt_watts),
                    None => missing(&d.watts),
                };
                field_wrapped(&label, format!("{value}{within}"), width)
            })
            .collect(),
    };
    lines.push(Line::styled("RAPL estimates, not wall power", DIM));
    Panel::new("Power Domains", lines)
}
