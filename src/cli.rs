use crate::{
    collect::{
        agents::{Agent, AgentKind, AgentList, LinkState},
        observe::{
            power::package_power,
            sensors::{TempRole, Thermal},
        },
        ollama::LoadedModel,
    },
    model::{Observed, Status, reason},
    notices::NoticeState,
    store::{Config, Snapshot, Store},
    tui,
    view::{
        Row, agent_count, agent_rows, alert_line, clean, fit_head, fmt_bytes, fmt_duration,
        no_agents_message, percent, placement_name, project_name, short,
    },
};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{self, IsTerminal, Write},
    process::ExitCode,
    time::Duration,
};
use unicode_width::UnicodeWidthStr;

/// CPU使用率の差分を待たせないための、CLIだけの短い間隔
const CLI_FAST: Duration = Duration::from_millis(500);
const CLI_READY_TIMEOUT: Duration = Duration::from_secs(3);
const NO_TERMINAL: &str = "aye: the TUI needs a terminal; try 'aye status'";
const TERMINAL_FAILED: &str = "aye: the terminal could not be used";
const DESKTOP_WIDTH: u32 = 328;

#[derive(Parser)]
#[command(name = "aye", about = "Monitor local resources and AI agents")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Open the terminal UI (default)
    Tui,
    /// Show an overview
    Status {
        #[arg(long)]
        json: bool,
    },
    /// List AI agents
    Agents {
        #[arg(long)]
        json: bool,
    },
    /// List loaded models
    Llms {
        #[arg(long)]
        json: bool,
    },
    /// Show whether each source can be read, and why not
    Doctor,
    /// Run the desktop monitor (requires the desktop feature)
    Desktop {
        /// Select layer-shell or the GNOME Shell extension publisher
        #[arg(long, value_enum, default_value = "wayland")]
        backend: DesktopBackend,
        /// Panel width in logical pixels
        #[arg(long, default_value_t = DESKTOP_WIDTH, value_parser = clap::value_parser!(u32).range(240..=420))]
        width: u32,
        /// Also open the TUI and share a single collection store
        #[arg(long)]
        with_tui: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum DesktopBackend {
    Wayland,
    Gnome,
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let command = match Cli::try_parse_from(args) {
        Ok(cli) => cli.command.unwrap_or(Command::Tui),
        Err(e) => {
            // 書き込み先が閉じていても、clapの終了コードは変えない
            let _ = e.print();
            return u8::try_from(e.exit_code()).map_or(ExitCode::FAILURE, ExitCode::from);
        }
    };
    if command == Command::Tui && !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        let _ = writeln!(io::stderr(), "{NO_TERMINAL}");
        return ExitCode::FAILURE;
    }
    if let Command::Desktop {
        backend,
        width,
        with_tui,
    } = command
    {
        return desktop(backend, width, with_tui);
    }
    silence_collector_panics();
    if command == Command::Tui {
        // 上のフックに重ねる。収集スレッドを始める前に済ませる
        tui::install_panic_hook();
        return match tui::run(Store::start(Config::from_env())) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => {
                let _ = writeln!(io::stderr(), "{TERMINAL_FAILED}");
                ExitCode::FAILURE
            }
        };
    }
    let mut config = Config::from_env();
    config.fast = CLI_FAST;
    let store = Store::start(config);
    store.wait_ready(CLI_READY_TIMEOUT);
    emit(&render(command, &store.snapshot()))
}

#[cfg(feature = "desktop")]
fn desktop(backend: DesktopBackend, width: u32, with_tui: bool) -> ExitCode {
    if with_tui && !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        let _ = writeln!(io::stderr(), "aye: --with-tui requires a terminal");
        return ExitCode::FAILURE;
    }
    silence_collector_panics();
    if with_tui {
        tui::install_panic_hook();
    }
    match crate::desktop::run(backend, width, with_tui) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            let _ = writeln!(io::stderr(), "aye: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "desktop"))]
fn desktop(_: DesktopBackend, _: u32, _: bool) -> ExitCode {
    let _ = writeln!(io::stderr(), "aye: rebuild with --features desktop");
    ExitCode::FAILURE
}

fn emit(out: &str) -> ExitCode {
    let mut stdout = io::stdout().lock();
    match writeln!(stdout, "{out}").and_then(|()| stdout.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// TUI and Desktop are not rendered by this API.
pub fn render(cmd: Command, s: &Snapshot) -> String {
    match cmd {
        Command::Tui | Command::Desktop { .. } => String::new(),
        Command::Status { json: true } => json!(s).to_string(),
        Command::Status { json: false } => status_text(s),
        Command::Agents { json: true } => json!({
            "schema_version": s.schema_version,
            "taken_at_ms": s.taken_at_ms,
            "agents": s.agents,
            "container_names": s.container_names,
        })
        .to_string(),
        Command::Agents { json: false } => agents_text(s),
        Command::Llms { json: true } => json!({
            "schema_version": s.schema_version,
            "taken_at_ms": s.taken_at_ms,
            "ollama": s.ollama,
            "cloud_llm": s.cloud_llm,
        })
        .to_string(),
        Command::Llms { json: false } => llms_text(s),
        Command::Doctor => doctor_text(s),
    }
}

fn status_text(s: &Snapshot) -> String {
    let mut lines = vec![
        format!(
            "Host: {}",
            short(&s.host, |h| format!(
                "{}  {}  kernel {}",
                clean(&h.hostname),
                clean(&h.os),
                clean(&h.kernel)
            ))
        ),
        format!(
            "Uptime: {}",
            short(&s.uptime_secs, |secs| fmt_duration(*secs as u64))
        ),
        format!("CPU: {}", short(&s.cpu_percent, percent)),
        format!(
            "Memory: {}",
            short(&s.memory, |m| format!(
                "{}/{}  Swap: {}/{}",
                fmt_bytes(m.used),
                fmt_bytes(m.total),
                fmt_bytes(m.swap_used),
                fmt_bytes(m.swap_total)
            ))
        ),
        format!(
            "Load: {}",
            short(&s.load, |[a, b, c]| format!("{a:.2} {b:.2} {c:.2}"))
        ),
    ];
    match &s.filesystems.value {
        Some(list) => lines.extend(list.iter().map(|f| {
            let usage = short(&f.usage, |u| {
                format!(
                    "{:.0}% ({}/{})",
                    u.percent,
                    fmt_bytes(u.used),
                    fmt_bytes(u.total)
                )
            });
            format!("Disk {}: {usage}", clean(&f.mount))
        })),
        None => lines.push(format!(
            "Disk: {}",
            short(&s.filesystems, |_| String::new())
        )),
    }
    match &s.gpus.value {
        Some(list) => lines.extend(list.iter().map(|g| {
            let usage = short(&g.usage_percent, percent);
            format!("GPU {}: {usage}", clean(&g.name))
        })),
        None => lines.push(format!("GPU: {}", short(&s.gpus, |_| String::new()))),
    }
    lines.push(format!("Agents: {}", short(&s.agents, agent_count)));
    lines.push(format!(
        "LLMs: {}",
        short(&s.ollama, |models| models.len().to_string())
    ));
    lines.extend(alert_line(&s.alerts));
    lines.join("\n")
}

fn agents_text(s: &Snapshot) -> String {
    let mut lines = vec![format!("Agents: {}", short(&s.agents, agent_count))];
    if let Some(list) = &s.agents.value {
        match no_agents_message(list) {
            Some(message) => lines.push(message),
            None => lines.extend(agent_table(s)),
        }
    }
    lines.push(format!("Zombies: {}", short(&s.agents, zombie_count)));
    lines.push("RSS may include shared memory".to_string());
    lines.join("\n")
}

/// 一部しか見えなければ、件数と同じ印を付ける
fn zombie_count(list: &AgentList) -> String {
    let partial = if list.is_complete() { "" } else { "+ partial" };
    format!("{}{partial}", list.zombies)
}

/// 名前の列は一番長い名前に合わせる。上限を超える名前だけを省く
const NAME_WIDTH: std::ops::RangeInclusive<usize> = 16..=48;

fn agent_table(s: &Snapshot) -> Vec<String> {
    let rows = agent_rows(s);
    let longest = rows.iter().filter_map(|row| match row {
        Row::Agent(_) => None,
        Row::Container { label, .. } => Some(clean(label).width()),
    });
    let width = longest
        .max()
        .unwrap_or_default()
        .clamp(*NAME_WIDTH.start(), *NAME_WIDTH.end());
    let line = |cells: [&str; 7]| table_line(width, cells);
    let mut lines = vec![line([
        "NAME", "PID", "PPID", "CPU", "RSS", "ELAPSED", "PROJECT",
    ])];
    for row in rows {
        match row {
            Row::Agent(a) => lines.push(line(agent_cells(a, "").each_ref().map(String::as_str))),
            Row::Container {
                label,
                agents,
                cpu,
                rss,
                ..
            } => {
                let plural = if agents.len() == 1 { "" } else { "s" };
                lines.push(line([
                    &label,
                    &format!("{} agent{plural}", agents.len()),
                    "",
                    &short(&cpu, percent),
                    &short(&rss, |n| fmt_bytes(*n)),
                    "",
                    "",
                ]));
                lines.extend(
                    agents
                        .iter()
                        .map(|a| line(agent_cells(a, "  ").each_ref().map(String::as_str))),
                );
            }
        }
    }
    lines
}

/// indentが空でなければコンテナの内訳
fn agent_cells(a: &Agent, indent: &str) -> [String; 7] {
    let mut project = short(&a.project, project_name);
    if !indent.is_empty() {
        project = format!("in container: {project}");
    }
    [
        format!("{indent}{}", a.kind.name()),
        a.pid.to_string(),
        a.ppid.to_string(),
        short(&a.cpu_percent, percent),
        short(&a.rss_bytes, |n| fmt_bytes(*n)),
        short(&a.elapsed_secs, |n| fmt_duration(*n)),
        project,
    ]
}

fn table_line(name_width: usize, cells: [&str; 7]) -> String {
    let [name, pid, ppid, cpu, rss, elapsed, project] = cells;
    let name = fit_head(name, name_width);
    let line = format!("{name} {pid:>9} {ppid:>7} {cpu:>5} {rss:>6} {elapsed:>7}  {project}");
    line.trim_end().to_string()
}

fn llms_text(s: &Snapshot) -> String {
    let mut lines = Vec::new();
    match &s.ollama.value {
        Some(models) => {
            lines.push(format!(
                "Local (ollama): {}",
                short(&s.ollama, |m| m.len().to_string())
            ));
            if models.is_empty() {
                lines.push("  no loaded models".to_string());
            }
            lines.extend(models.iter().map(|m| model_line(m, s.ollama.status)));
        }
        None => lines.push(format!("Local (ollama): {}", missing(&s.ollama))),
    }
    lines.push(format!("Cloud: {}", missing(&s.cloud_llm)));
    lines.join("\n")
}

fn model_line(m: &LoadedModel, outer: Status) -> String {
    let loaded = if outer == Status::Stale {
        "loaded~"
    } else {
        "loaded"
    };
    format!(
        "  {}  {loaded}  quant {}  ctx {}  size {}  vram {}  {}  activity Unknown",
        clean(&m.name),
        short(&m.quantization, |q| clean(q)),
        short(&m.context_length, u64::to_string),
        short(&m.size_bytes, |n| fmt_bytes(*n)),
        short(&m.vram_bytes, |n| fmt_bytes(*n)),
        short(&m.placement, placement_name),
    )
}

/// 値の無い観測を、固定の語句と理由で表す
fn missing<T>(o: &Observed<T>) -> String {
    let status = status_name(o.status);
    match o.reason {
        Some(reason) => format!("{status} ({reason})"),
        None => status.to_string(),
    }
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Ok => "ok",
        Status::Pending => "pending",
        Status::Stale => "stale",
        Status::Unavailable => "unavailable",
        Status::Unsupported => "unsupported",
        Status::Unknown => "unknown",
    }
}

/// 値や接続先は出さず、項目名、状態、取得元、固定の理由だけを並べる
fn doctor_text(s: &Snapshot) -> String {
    [
        doctor_line("host", &s.host),
        doctor_line("architecture", &s.architecture),
        doctor_line("cpu_topology", &s.topology)
            + if s
                .topology
                .value
                .as_ref()
                .is_some_and(|t| t.packages.is_none())
            {
                "  packages not reported"
            } else {
                ""
            },
        doctor_line("uptime_secs", &s.uptime_secs),
        doctor_line("cpu_percent", &s.cpu_percent),
        doctor_line("logical_cpus", &s.logical_cpus)
            + &inner_note(
                "usage",
                s.logical_cpus.value.as_deref().unwrap_or_default(),
                |c| &c.usage,
            ),
        doctor_line("memory", &s.memory) + &memory_note(s),
        doctor_line("load", &s.load),
        doctor_line("filesystems", &s.filesystems)
            + &inner_note(
                "capacity",
                s.filesystems.value.as_deref().unwrap_or_default(),
                |f| &f.usage,
            ),
        doctor_line("gpus", &s.gpus)
            + &accelerator_identity_note(s.gpus.value.as_deref().unwrap_or_default(), |g| {
                format!(
                    "{}/{}",
                    g.name.split_whitespace().next().unwrap_or("unknown"),
                    g.driver.as_deref().unwrap_or("unknown")
                )
            })
            + &inner_note("usage", s.gpus.value.as_deref().unwrap_or_default(), |g| {
                &g.usage_percent
            })
            + &inner_note(
                "dedicated memory",
                s.gpus.value.as_deref().unwrap_or_default(),
                |g| &g.dedicated_memory_used,
            )
            + &inner_note(
                "dedicated memory total",
                s.gpus.value.as_deref().unwrap_or_default(),
                |g| &g.dedicated_memory_total,
            )
            + &inner_note(
                "shared memory",
                s.gpus.value.as_deref().unwrap_or_default(),
                |g| &g.shared_memory_used,
            )
            + &inner_note(
                "shared memory total",
                s.gpus.value.as_deref().unwrap_or_default(),
                |g| &g.shared_memory_total,
            )
            + &inner_note(
                "runtime power",
                s.gpus.value.as_deref().unwrap_or_default(),
                |g| &g.runtime_power_state,
            ),
        doctor_line("npus", &s.npus)
            + &accelerator_identity_note(s.npus.value.as_deref().unwrap_or_default(), |n| {
                format!(
                    "{}/{}",
                    n.name.split_whitespace().next().unwrap_or("unknown"),
                    n.driver.as_deref().unwrap_or("unknown")
                )
            })
            + &inner_note("usage", s.npus.value.as_deref().unwrap_or_default(), |n| {
                &n.usage_percent
            })
            + &inner_note("memory", s.npus.value.as_deref().unwrap_or_default(), |n| {
                &n.memory_bytes
            })
            + &inner_note(
                "runtime power",
                s.npus.value.as_deref().unwrap_or_default(),
                |n| &n.runtime_power_state,
            ),
        doctor_line("agents", &s.agents) + &agents_note(s.agents.value.as_ref()),
        doctor_line("repository", &s.agents)
            + &inner_note(
                "git identity",
                s.agents.value.as_ref().map_or(&[], |l| l.agents.as_slice()),
                |a| &a.repository,
            ),
        doctor_line("disk_io", &s.disks)
            + &inner_note(
                "rates",
                s.disks.value.as_ref().map_or(&[], |d| d.devices.as_slice()),
                |d| &d.rates,
            )
            + &total_note(s.disks.value.as_ref().map(|d| &d.total)),
        doctor_line("network_io", &s.network)
            + &inner_note(
                "rates",
                s.network
                    .value
                    .as_ref()
                    .map_or(&[], |n| n.interfaces.as_slice()),
                |i| &i.rates,
            )
            + &total_note(s.network.value.as_ref().map(|n| &n.physical)),
        doctor_line("psi_cpu", &s.pressure.cpu),
        doctor_line("psi_memory", &s.pressure.memory),
        doctor_line("psi_io", &s.pressure.io),
        doctor_line(
            "cpu_temperature",
            &from(&s.thermal, |t| t.cpu_temperature()),
        ),
        doctor_line("package_power", &from(&s.power, |p| package_power(p))),
        doctor_line("cpu_frequency", &s.cpufreq)
            + &inner_note(
                "current",
                s.cpufreq.value.as_deref().unwrap_or_default(),
                |p| &p.current_khz,
            ),
        doctor_line("nvme_temperature", &from(&s.thermal, nvme_temperature)),
        doctor_line(
            "gpu_temperature",
            &from(&s.thermal, |t| {
                gpu_reading(
                    t,
                    t.temps
                        .iter()
                        .find(|s| s.role == TempRole::Gpu)
                        .map(|s| &s.celsius),
                )
            }),
        ),
        doctor_line(
            "gpu_power",
            &from(&s.thermal, |t| {
                gpu_reading(t, t.gpu_power.first().map(|p| &p.watts))
            }),
        ),
        doctor_line(
            "fans",
            &from(&s.thermal, |t| {
                t.fans
                    .iter()
                    .map(|f| &f.rpm)
                    .find(|o| o.status == Status::Ok)
                    .or(t.fans.first().map(|f| &f.rpm))
                    .cloned()
                    .unwrap_or_else(not_reported)
            }),
        ),
        doctor_line("container_names", &s.container_names),
        doctor_line("containers", &s.containers)
            + if s.containers_truncated {
                "  list truncated"
            } else {
                ""
            },
        doctor_line("inodes", &s.mounts)
            + &inner_note(
                "inodes",
                s.mounts.value.as_deref().unwrap_or_default(),
                |m| &m.inodes,
            ),
        doctor_line("tmpfs", &s.mounts) + &tmpfs_note(s),
        doctor_line("agent_state", &s.agents) + &agent_state_note(s.agents.value.as_ref()),
        doctor_line("process_tree", &s.agents) + &process_tree_note(s.agents.value.as_ref()),
        notices_line(s),
        doctor_line("ollama", &s.ollama),
        doctor_line("cloud_llm", &s.cloud_llm),
    ]
    .join("\n")
}

/// A value derived from a collection, or the collection's own status
fn from<T, U: Clone>(outer: &Observed<T>, inner: impl Fn(&T) -> Observed<U>) -> Observed<U> {
    match &outer.value {
        Some(value) => inner(value),
        None => Observed {
            value: None,
            status: outer.status,
            source: outer.source,
            observed_at_ms: None,
            observed_boot_ms: None,
            reason: outer.reason,
        },
    }
}

fn not_reported<T: Clone>() -> Observed<T> {
    Observed::unsupported("sysfs/hwmon", reason::NOT_REPORTED)
}

/// NVMe temperatures are never polled; say so when a drive has a sensor.
fn nvme_temperature(t: &Thermal) -> Observed<f64> {
    t.skipped
        .iter()
        .find(|s| s.driver == "nvme")
        .map_or_else(not_reported, |s| {
            Observed::unavailable("sysfs/hwmon", s.reason)
        })
}

fn gpu_reading(t: &Thermal, found: Option<&Observed<f64>>) -> Observed<f64> {
    let skipped = t
        .skipped
        .iter()
        .find(|s| matches!(s.driver.as_str(), "amdgpu" | "i915" | "xe" | "nouveau"));
    match (found, skipped) {
        (Some(o), _) => o.clone(),
        (None, Some(s)) => Observed::unavailable("sysfs/hwmon", s.reason),
        (None, None) => not_reported(),
    }
}

fn total_note<T>(total: Option<&Observed<T>>) -> String {
    match total {
        Some(o) if o.status != Status::Ok => format!(
            "  total {}{}",
            status_name(o.status),
            o.reason.map(|r| format!(": {r}")).unwrap_or_default()
        ),
        _ => String::new(),
    }
}

fn accelerator_identity_note<T>(devices: &[T], identity: impl Fn(&T) -> String) -> String {
    let identities: std::collections::BTreeSet<_> = devices.iter().map(identity).collect();
    if identities.is_empty() {
        String::new()
    } else {
        format!(
            "  vendor/driver: {}",
            identities.into_iter().collect::<Vec<_>>().join(", ")
        )
    }
}

fn doctor_line<T>(item: &str, o: &Observed<T>) -> String {
    let status = status_name(o.status);
    let reason = o.reason.unwrap_or("-");
    format!("{item:<16} {status:<12} {:<10} {reason}", o.source)
}

/// 一覧は取れても中の値が取れていなければ、その件数と理由を添える。どれのことかは書かない
fn inner_note<T, U>(what: &str, list: &[T], inner: impl Fn(&T) -> &Observed<U>) -> String {
    let mut failures: BTreeMap<String, usize> = BTreeMap::new();
    for o in list.iter().map(inner).filter(|o| o.status != Status::Ok) {
        let reason = o.reason.map(|r| format!(": {r}")).unwrap_or_default();
        *failures
            .entry(format!("{}{reason}", status_name(o.status)))
            .or_default() += 1;
    }
    if failures.is_empty() {
        return String::new();
    }
    let count: usize = failures.values().sum();
    let reasons: Vec<String> = failures
        .iter()
        .map(|(why, n)| format!("{n} {why}"))
        .collect();
    format!(
        "  {what} not ok: {count} of {} ({})",
        list.len(),
        reasons.join(", ")
    )
}

fn memory_note(s: &Snapshot) -> String {
    let Some(m) = &s.memory.value else {
        return String::new();
    };
    let absent = [
        ("free", m.free),
        ("buffers", m.buffers),
        ("cached", m.cached),
        ("reclaimable", m.reclaimable),
        ("cache", m.cache()),
    ]
    .into_iter()
    .filter_map(|(name, value)| value.is_none().then_some(name))
    .collect::<Vec<_>>();
    if absent.is_empty() {
        String::new()
    } else {
        format!("  unavailable: {}", absent.join(", "))
    }
}

fn agents_note(list: Option<&AgentList>) -> String {
    let partial = list
        .filter(|l| !l.is_complete())
        .map(|l| format!("  partial (unreadable: {})", l.unreadable))
        .unwrap_or_default();
    let supported = [
        AgentKind::Opencode,
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
    ]
    .map(AgentKind::name)
    .join(", ");
    format!("{partial}  supported: {supported}")
}

fn tmpfs_note(s: &Snapshot) -> String {
    let Some(mounts) = &s.mounts.value else {
        return String::new();
    };
    let tmpfs: Vec<_> = mounts.iter().filter(|m| m.is_tmpfs).collect();
    let truncated = if s.mounts_truncated {
        " (truncated)"
    } else {
        ""
    };
    format!("  {} mounts{truncated}", tmpfs.len())
        + &inner_note("capacity", &tmpfs, |m| &m.capacity)
}

fn agent_state_note(list: Option<&AgentList>) -> String {
    let Some(list) = list else {
        return String::new();
    };
    let total = list.agents.len();
    let unknown = |state: fn(&Agent) -> LinkState| {
        list.agents
            .iter()
            .filter(|a| state(a) == LinkState::Unknown)
            .count()
    };
    format!(
        "  exe unknown: {} of {total}, cwd unknown: {} of {total}",
        unknown(|a| a.exe_state),
        unknown(|a| a.workdir_state)
    )
}

fn process_tree_note(list: Option<&AgentList>) -> String {
    let Some(list) = list else {
        return String::new();
    };
    let total = list.agents.len();
    let count = |f: fn(&Agent) -> bool| list.agents.iter().filter(|a| f(a)).count();
    format!(
        "  partial: {} of {total}, truncated: {} of {total}",
        count(|a| a.tree.partial),
        count(|a| a.tree.truncated)
    )
}

/// Counts only; the targets would name paths and processes
fn notices_line(s: &Snapshot) -> String {
    let all_current = [s.mounts.status, s.thermal.status, s.agents.status]
        .iter()
        .all(|&status| status == Status::Ok);
    let (status, why) = if all_current {
        ("ok", "-")
    } else {
        ("unknown", "some sources not observed")
    };
    let count = |state| s.notices.iter().filter(|n| n.state == state).count();
    format!(
        "{:<16} {status:<12} {:<10} {why}  active {}, unknown {}, resolved {}",
        "notices",
        "aye",
        count(NoticeState::Active),
        count(NoticeState::Unknown),
        count(NoticeState::Resolved)
    )
}

/// メインスレッド以外のpanicは何も出さない。例外の詳細を画面に出さないため
fn silence_collector_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some("main") {
            default(info);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process;

    const CHILD: &str = "AYE_TEST_PANIC_CHILD";

    #[test]
    fn collector_panics_print_nothing() {
        if std::env::var_os(CHILD).is_some() {
            silence_collector_panics();
            let thread = std::thread::spawn(|| panic!("SENTINEL_SECRET"));
            assert!(thread.join().is_err());
            return;
        }
        let o = process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "cli::tests::collector_panics_print_nothing",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(o.status.success() && err.is_empty(), "{err}");
    }
}
