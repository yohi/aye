mod support;
use aye::{
    cli::{Command, render},
    collect::observe::{cpufreq::*, disk::*, net::*, power::*, psi::*, sensors::*},
    history::History,
    model::*,
    notices::NoticeBook,
    store::*,
    tui::app::*,
};
use ratatui::crossterm::event::KeyCode::Down;
use support::*;

fn has(text: &str, wants: &[&str]) {
    for want in wants {
        assert!(text.contains(want), "{want}\n{text}");
    }
}

fn ok<T: Clone>(v: T) -> Observed<T> {
    Observed::ok(v, "test", at(0))
}

fn disk_device(name: &str, kind: DiskKind) -> DiskDevice {
    DiskDevice {
        name: name.into(),
        devno: (259, 0),
        kind,
        transport: None,
        model: Some("TEST SSD".into()),
        mapper: None,
        backing: Vec::new(),
        in_flight: 0,
        rates: ok(DiskRates {
            read_bps: (124 << 20) as f64,
            write_bps: (38 << 20) as f64,
            read_iops: 820.0,
            write_iops: 310.0,
        }),
        busy_percent: ok(12.0),
    }
}

fn nic(name: &str, kind: NetKind) -> NetInterface {
    NetInterface {
        name: name.into(),
        ifindex: Some(2),
        kind,
        wireless: false,
        state: Some("up".into()),
        mtu: Some(1500),
        speed_mbps: Some(1000),
        duplex: Some("full".into()),
        rates: ok(NetRates {
            rx_bps: 18.4 * 1048576.0,
            tx_bps: 2.1 * 1048576.0,
            rx_pps: 10.0,
            tx_pps: 5.0,
        }),
        rx_errors: 0,
        rx_drops: 7,
        tx_errors: 0,
        tx_drops: 0,
    }
}

fn observed() -> Snapshot {
    let mut s = snapshot();
    let line = PsiLine {
        avg10: 12.4,
        avg60: 3.5,
        avg300: 1.5,
        total_us: 9,
    };
    s.disks = ok(DiskReport {
        devices: vec![
            disk_device("nvme0n1", DiskKind::Physical),
            disk_device("dm-0", DiskKind::DeviceMapper),
        ],
        total: disk_device("x", DiskKind::Physical).rates,
        physical: 1,
    });
    s.network = ok(NetReport {
        interfaces: vec![
            nic("eno1", NetKind::Physical),
            nic("docker0", NetKind::Bridge),
        ],
        physical: nic("x", NetKind::Physical).rates,
        virtual_total: nic("x", NetKind::Physical).rates,
    });
    s.pressure = Pressure {
        cpu: ok(Psi {
            some: line,
            full: None,
        }),
        memory: ok(Psi {
            some: line,
            full: Some(line),
        }),
        io: Observed::unsupported("proc/pressure", reason::NOT_SUPPORTED),
    };
    s.thermal = ok(Thermal {
        temps: vec![TempSensor {
            driver: "coretemp".into(),
            device: "coretemp.0".into(),
            label: Some("Package id 0".into()),
            role: TempRole::CpuPackage,
            celsius: ok(64.0),
            high: Some(85.0),
            critical: Some(105.0),
        }],
        fans: Vec::new(),
        gpu_power: Vec::new(),
        skipped: vec![Skipped {
            driver: "nvme".into(),
            device: "nvme0".into(),
            reason: reason::POWER_SAVING,
        }],
    });
    s.power = ok(vec![PowerDomain {
        id: "intel-rapl:0".into(),
        name: "package-0".into(),
        parent: None,
        watts: Observed::unavailable("sysfs/powercap", reason::PERMISSION),
        energy_joules: None,
    }]);
    s.cpufreq = ok(vec![FreqPolicy {
        id: 0,
        cpus: "0".into(),
        current_khz: ok(4_200_000),
        min_khz: Some(800_000),
        max_khz: Some(5_600_000),
        governor: Some("powersave".into()),
    }]);
    s
}

/// 画面全体を1行ずつ送りながら集めた文字
fn scrolled(screen: Screen, s: &Snapshot, w: u16, h: u16) -> String {
    let mut app = App {
        screen,
        terminal_width: w,
        terminal_height: h,
        ..Default::default()
    };
    let mut all = String::new();
    for _ in 0..80 {
        all += &show(&app, s, w, h);
        press(&mut app, s, &[Down; 3]);
    }
    all
}

#[test]
fn resources_show_io_pressure_thermal_and_devices_at_every_size() {
    let s = observed();
    for (w, h) in [(80, 24), (120, 40), (160, 50)] {
        let t = scrolled(Screen::Resources, &s, w, h);
        has(
            &t,
            &[
                "Disk I/O",
                "Network I/O",
                "Pressure",
                "Thermal / Power",
                "124MiB/s",
                "38.0MiB/s",
                "18.4MiB/s",
                "2.1MiB/s",
                "nvme0n1",
                "dm-0",
                "eno1",
                "docker0",
                "64°C",
                "12.4%",
                "4.2 GHz",
                "permission denied",
                "Per-core CPU Usage",
            ],
        );
        has(&t, &["Storage", "GPU / Accelerator", "Memory Details"]);
    }
}

#[test]
fn system_info_lists_devices_sensors_and_why_some_are_skipped() {
    let t = scrolled(Screen::System, &observed(), 120, 40);
    has(
        &t,
        &[
            "Storage Devices",
            "TEST SSD",
            "Network Interfaces",
            "1000Mb/s",
            "CPU Frequency",
            "powersave",
            "Sensors",
            "Package id 0",
            "power saving",
            "Power Domains",
            "package-0",
        ],
    );
}

#[test]
fn overview_summarises_io_temperature_and_power() {
    for w in [80, 120, 160] {
        let t = show(&App::default(), &observed(), w, 40);
        has(&t, &["124MiB/s", "18.4MiB/s", "64°C", "Top Agents"]);
    }
    // nothing observed yet: no strip, no invented zeros
    let t = show(&App::default(), &snapshot(), 120, 40);
    assert!(!t.contains("Disk R"), "{t}");
}

#[test]
fn missing_and_partial_observations_are_words_not_zero() {
    let mut s = observed();
    s.disks = Observed::unavailable("proc/diskstats", reason::PERMISSION);
    let report = s.network.value.as_mut().unwrap();
    report.physical = Observed::unavailable("proc/net/dev", reason::PARTIAL_DEVICES);
    let t = scrolled(Screen::Resources, &s, 120, 40);
    has(&t, &["permission denied", "some devices not measured"]);
    assert!(!t.contains("Read 0B/s"), "{t}");
}

/// What the store does when the sensors are collected
fn evaluate(s: &mut Snapshot) {
    let mut book = NoticeBook::default();
    book.thermal(&s.thermal, at(0));
    s.notices = book.list();
}

#[test]
fn overview_warns_only_from_the_sensor_threshold() {
    let mut s = observed();
    s.alerts.clear();
    evaluate(&mut s);
    assert!(!show(&App::default(), &s, 160, 50).contains("CPU temperature 64"));
    s.thermal.value.as_mut().unwrap().temps[0].celsius = ok(86.0);
    evaluate(&mut s);
    has(
        &show(&App::default(), &s, 160, 50),
        &["! WARN CPU temperature 86°C"],
    );
}

#[test]
fn hostile_device_names_and_many_devices_do_not_break_the_layout() {
    let mut s = observed();
    let report = s.disks.value.as_mut().unwrap();
    report.devices = (0..200)
        .map(|i| disk_device(&format!("sd{i}\x1b[31m"), DiskKind::Physical))
        .collect();
    s.network.value.as_mut().unwrap().interfaces = (0..200)
        .map(|i| nic(&format!("veth{i:012}"), NetKind::Veth))
        .collect();
    for (w, h) in [(24, 6), (44, 10), (80, 24)] {
        let t = show(
            &App {
                screen: Screen::Resources,
                ..Default::default()
            },
            &s,
            w,
            h,
        );
        assert!(!t.contains('\x1b'));
    }
}

#[test]
fn json_keys_are_unchanged_and_doctor_explains_each_source() {
    let s = observed();
    for command in [
        Command::Status { json: true },
        Command::Agents { json: true },
        Command::Llms { json: true },
    ] {
        assert_eq!(
            render(command, &s),
            render(command, &{
                let mut without = s.clone();
                without.disks = Observed::pending("x");
                without.network = Observed::pending("x");
                without.thermal = Observed::pending("x");
                without.power = Observed::pending("x");
                without.cpufreq = Observed::pending("x");
                without.pressure = Pressure::default();
                without
            })
        );
    }
    let d = render(Command::Doctor, &s);
    let line = |item: &str| {
        d.lines()
            .find(|l| l.starts_with(item))
            .unwrap_or_else(|| panic!("{item}\n{d}"))
    };
    for item in [
        "disk_io",
        "network_io",
        "psi_cpu",
        "psi_memory",
        "cpu_temperature",
        "cpu_frequency",
    ] {
        assert!(line(item).contains("ok"), "{}", line(item));
    }
    assert!(line("psi_io").contains("unsupported"));
    assert!(line("package_power").contains("permission denied"));
    assert!(line("nvme_temperature").contains("power saving"));
    assert!(line("gpu_temperature").contains("not reported"));
    assert!(line("gpu_power").contains("not reported"));
    assert!(line("fans").contains("not reported"));
    // doctor names no device or interface
    assert!(!d.contains("nvme0n1") && !d.contains("eno1"), "{d}");
}

#[test]
fn store_collects_observations_keeps_history_and_survives_missing_sources() {
    let f = FakeRoot::new();
    let disk = "sys/devices/pci0000:00/0000:01:00.0/nvme/nvme0/nvme0n1";
    f.write(&format!("{disk}/diskseq"), "1\n");
    f.link("sys/class/block/nvme0n1", f.path(disk));
    f.write(
        "proc/diskstats",
        "259 0 nvme0n1 1 0 1 0 1 0 1 0 0 1 0 0 0 0 0 0 0\n",
    );
    let store = Store::start(config(&f, closed_port()));
    // the resources collector publishes memory on its own thread
    wait_until("disk history and memory", || {
        store.snapshot().memory.status == Status::Ok
            && store
                .history()
                .disk_read
                .last(store.now().boot_ms, 2)
                .iter()
                .any(Option::is_some)
    });
    let s = store.snapshot();
    assert_eq!(s.disks.status, Status::Ok);
    assert_eq!(s.network.status, Status::Unavailable);
    assert_eq!(s.power.status, Status::Unsupported);
    assert_eq!(s.memory.status, Status::Ok);
    assert!(
        store
            .history()
            .net_rx
            .last(store.now().boot_ms, 2)
            .iter()
            .all(Option::is_none)
    );
}

#[test]
fn old_observations_turn_stale_inside_the_report() {
    let aged = observed().aged(at(7_000), 2_000, 10_000);
    assert_eq!(aged.disks.status, Status::Stale);
    let report = aged.disks.value.unwrap();
    assert_eq!(report.total.status, Status::Stale);
    assert_eq!(report.devices[0].rates.status, Status::Stale);
    assert_eq!(
        aged.thermal.value.unwrap().temps[0].celsius.status,
        Status::Stale
    );
    assert_eq!(aged.pressure.cpu.status, Status::Stale);
}

#[test]
fn rate_history_is_scaled_to_its_own_peak() {
    let mut h = History::default();
    h.disk_read.push(at(0).boot_ms, (200 << 20) as f64);
    let app = App {
        screen: Screen::Resources,
        ..Default::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 50)).unwrap();
    terminal
        .draw(|f| aye::tui::draw(f, &observed(), &h, &app, at(0), "00:00:00"))
        .unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("peak 200MiB/s"), "{text}");
}

#[test]
fn a_narrow_overview_keeps_every_rate() {
    let mut s = observed();
    s.disks = Observed::unavailable("proc/diskstats", reason::PERMISSION);
    s.network = Observed::unavailable("proc/net/dev", reason::PERMISSION);
    for w in [24, 48, 60] {
        let t = show(&App::default(), &s, w, 60);
        has(&t, &["R Unavailable", "W Unavailable"]);
        has(&t, &["RX Unavailable", "TX Unavailable", "Pkg"]);
    }
}

#[test]
fn every_cpu_package_is_checked_against_its_own_threshold() {
    let mut s = observed();
    s.alerts.clear();
    let temps = &mut s.thermal.value.as_mut().unwrap().temps;
    temps[0].celsius = ok(84.0);
    temps[0].high = Some(90.0);
    let mut second = temps[0].clone();
    second.label = Some("Package id 1".into());
    second.celsius = ok(80.0);
    second.high = Some(75.0);
    temps.push(second);
    evaluate(&mut s);
    let t = show(&App::default(), &s, 160, 50);
    has(
        &t,
        &["! WARN CPU temperature 80°C", "Package id 1", ">= 75°C"],
    );
    assert!(!t.contains("CPU temperature 84"), "{t}");
}
