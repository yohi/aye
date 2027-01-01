mod support;
use aye::{
    collect::{
        observe::{cpufreq::*, disk::*, net::*, power::*, psi::*, sensors::*},
        storage::{MountTable, probe_link},
    },
    model::*,
};
use support::*;

fn mounts(f: &FakeRoot) -> MountTable {
    MountTable::read(&f.roots()).unwrap()
}

// ---- Disk ----

/// major minor name reads rmerged rsect rms writes wmerged wsect wms inflight ioticks
fn diskline(
    dev: &str,
    name: &str,
    reads: u64,
    rsect: u64,
    writes: u64,
    wsect: u64,
    busy: u64,
) -> String {
    format!("{dev} {name} {reads} 0 {rsect} 0 {writes} 0 {wsect} 0 3 {busy} 0 0 0 0 0 0 0\n")
}

fn block(f: &FakeRoot, name: &str, target: &str, seq: u64) {
    f.write(&format!("sys/{target}/diskseq"), &format!("{seq}\n"));
    f.link(
        &format!("sys/class/block/{name}"),
        f.path(&format!("sys/{target}")),
    );
}

/// 物理Disk、Partition、その上のDevice Mapper、別の物理Disk、loop
fn disks(f: &FakeRoot, scale: u64) {
    let nvme = "devices/pci0000:00/0000:01:00.0/nvme/nvme0/nvme0n1";
    block(f, "nvme0n1", nvme, 1);
    block(f, "nvme0n1p1", &format!("{nvme}/nvme0n1p1"), 1);
    f.write(&format!("sys/{nvme}/nvme0n1p1/partition"), "1\n");
    block(f, "dm-0", "devices/virtual/block/dm-0", 2);
    block(
        f,
        "sda",
        "devices/pci0000:00/0000:00:14.0/usb1/1-1/host0/block/sda",
        3,
    );
    block(f, "loop0", "devices/virtual/block/loop0", 4);
    let s = scale;
    f.write(
        "proc/diskstats",
        &[
            diskline(
                "259 0",
                "nvme0n1",
                100 * s,
                2048 * s,
                10 * s,
                4096 * s,
                500 * s,
            ),
            diskline(
                "259 1",
                "nvme0n1p1",
                100 * s,
                2048 * s,
                10 * s,
                4096 * s,
                500 * s,
            ),
            diskline(
                "252 0",
                "dm-0",
                100 * s,
                2048 * s,
                10 * s,
                4096 * s,
                500 * s,
            ),
            diskline("8 0", "sda", 20 * s, 512 * s, 0, 0, 100 * s),
            diskline("7 0", "loop0", 0, 0, 0, 0, 0),
        ]
        .concat(),
    );
}

fn disk<'a>(r: &'a DiskReport, name: &str) -> &'a DiskDevice {
    r.devices.iter().find(|d| d.name == name).unwrap()
}

fn sample_disks(s: &mut DiskSampler, f: &FakeRoot, ms: u64) -> DiskReport {
    s.sample(&f.roots(), Some(&mounts(f)), &probe_link, at(ms))
        .unwrap()
}

#[test]
fn disk_first_sample_is_pending_then_uses_512_byte_sectors() {
    let f = FakeRoot::new();
    let mut s = DiskSampler::default();
    disks(&f, 1);
    let first = sample_disks(&mut s, &f, 1_000);
    assert_eq!(disk(&first, "nvme0n1").rates.status, Status::Pending);
    assert_eq!(first.total.status, Status::Pending);
    disks(&f, 2);
    let second = sample_disks(&mut s, &f, 3_000);
    let d = disk(&second, "nvme0n1");
    let rates = d.rates.value.unwrap();
    // 2048 sectors * 512 B / 2 s
    assert_eq!(rates.read_bps, 524_288.0);
    assert_eq!(rates.write_bps, 1_048_576.0);
    assert_eq!((rates.read_iops, rates.write_iops), (50.0, 5.0));
    // 500 ms busy in 2 000 ms
    assert_eq!(d.busy_percent.value, Some(25.0));
    assert_eq!(d.in_flight, 3);
}

#[test]
fn disk_total_counts_only_whole_physical_disks() {
    let f = FakeRoot::new();
    let mut s = DiskSampler::default();
    disks(&f, 1);
    sample_disks(&mut s, &f, 1_000);
    disks(&f, 2);
    let r = sample_disks(&mut s, &f, 3_000);
    assert_eq!(disk(&r, "nvme0n1").kind, DiskKind::Physical);
    assert_eq!(disk(&r, "sda").kind, DiskKind::Physical);
    assert_eq!(disk(&r, "nvme0n1p1").kind, DiskKind::Partition);
    assert_eq!(disk(&r, "dm-0").kind, DiskKind::DeviceMapper);
    assert_eq!(disk(&r, "loop0").kind, DiskKind::Loop);
    assert_eq!(r.total.value.unwrap().read_bps, 524_288.0 + 131_072.0);
    assert_eq!(r.physical, 2);
}

#[test]
fn disk_kinds_cover_raid_ram_zram_nbd_and_iscsi() {
    let f = FakeRoot::new();
    let targets = [
        ("md0", "devices/virtual/block/md0", DiskKind::Raid),
        ("ram0", "devices/virtual/block/ram0", DiskKind::Ram),
        ("zram0", "devices/virtual/block/zram0", DiskKind::Ram),
        ("nbd0", "devices/virtual/block/nbd0", DiskKind::Network),
        ("rbd0", "devices/rbd/0/block/rbd0", DiskKind::Network),
        (
            "sdb",
            "devices/platform/host3/session1/target3:0:0/block/sdb",
            DiskKind::Network,
        ),
        ("ublkb0", "devices/virtual/block/ublkb0", DiskKind::Virtual),
    ];
    let mut stats = String::new();
    for (i, (name, target, _)) in targets.iter().enumerate() {
        block(&f, name, target, i as u64);
        stats += &diskline(&format!("9 {i}"), name, 1, 1, 1, 1, 1);
    }
    f.write("proc/diskstats", &stats);
    let r = sample_disks(&mut DiskSampler::default(), &f, 1_000);
    for (name, _, kind) in targets {
        assert_eq!(disk(&r, name).kind, kind, "{name}");
    }
    assert_eq!(r.total.status, Status::Unavailable);
}

#[test]
fn disk_total_is_not_complete_when_a_device_cannot_be_classified() {
    let f = FakeRoot::new();
    let mut s = DiskSampler::default();
    disks(&f, 1);
    let mut stats = std::fs::read_to_string(f.path("proc/diskstats")).unwrap();
    stats += &diskline("8 16", "sdz", 1, 1, 1, 1, 1);
    f.write("proc/diskstats", &stats);
    let r = sample_disks(&mut s, &f, 1_000);
    assert_eq!(disk(&r, "sdz").kind, DiskKind::Unknown);
    assert_eq!(r.total.status, Status::Unavailable);
    assert_eq!(r.total.reason, Some(reason::PARTIAL_DEVICES));
}

#[test]
fn disk_reset_replacement_and_gap_go_back_to_pending() {
    let f = FakeRoot::new();
    let mut s = DiskSampler::default();
    disks(&f, 2);
    sample_disks(&mut s, &f, 1_000);
    // counter reset
    disks(&f, 1);
    let r = sample_disks(&mut s, &f, 3_000);
    assert_eq!(disk(&r, "nvme0n1").rates.status, Status::Pending);
    // same name, new diskseq
    disks(&f, 2);
    let nvme = "devices/pci0000:00/0000:01:00.0/nvme/nvme0/nvme0n1";
    f.write(&format!("sys/{nvme}/diskseq"), "99\n");
    let r = sample_disks(&mut s, &f, 5_000);
    assert_eq!(disk(&r, "nvme0n1").rates.status, Status::Pending);
    assert_eq!(disk(&r, "sda").rates.status, Status::Ok);
    // gap
    disks(&f, 3);
    let r = sample_disks(&mut s, &f, 20_000);
    assert_eq!(disk(&r, "sda").rates.status, Status::Pending);
    // removal forgets the counters
    f.write(
        "proc/diskstats",
        &diskline("259 0", "nvme0n1", 1, 1, 1, 1, 1),
    );
    let r = sample_disks(&mut s, &f, 22_000);
    assert_eq!(r.devices.len(), 1);
}

#[test]
fn disk_rejects_malformed_and_oversized_input() {
    let f = FakeRoot::new();
    let mut s = DiskSampler::default();
    let read = |s: &mut DiskSampler| s.sample(&f.roots(), Some(&mounts(&f)), &probe_link, at(1));
    for bad in [
        "garbage\n",
        "8 0 sda 1 2 3\n",
        "8 0 sda 1 0 -1 0 1 0 1 0 0 0 0\n",
    ] {
        f.write("proc/diskstats", bad);
        assert_eq!(
            read(&mut s).unwrap_err(),
            Failure::Definite(reason::INVALID),
            "{bad}"
        );
    }
    f.write("proc/diskstats", &"x".repeat(2 << 20));
    assert!(read(&mut s).is_err());
    let many: String = (0..600)
        .map(|i| diskline(&format!("8 {i}"), &format!("sd{i}"), 1, 1, 1, 1, 1))
        .collect();
    f.write("proc/diskstats", &many);
    assert!(read(&mut s).is_err());
}

#[test]
fn disk_without_verified_sysfs_still_reports_each_device() {
    let f = FakeRoot::new();
    disks(&f, 1);
    let r = DiskSampler::default()
        .sample(&f.roots(), None, &probe_link, at(1))
        .unwrap();
    assert_eq!(r.devices.len(), 5);
    assert!(r.devices.iter().all(|d| d.kind == DiskKind::Unknown));
}

// ---- Network ----

const NET_HEADER: &str = "Inter-|   Receive |  Transmit\n face |bytes packets|bytes packets\n";

fn netline(name: &str, rx: u64, tx: u64) -> String {
    format!(
        "{name}: {rx} {} 1 2 0 0 0 0 {tx} {} 3 4 0 0 0 0\n",
        rx / 100,
        tx / 100
    )
}

fn iface(f: &FakeRoot, name: &str, dir: &str, ifindex: u32, kind: u32, uevent: &str) {
    let base = format!("sys/{dir}/{name}");
    f.write(&format!("{base}/ifindex"), &format!("{ifindex}\n"));
    f.write(&format!("{base}/iflink"), &format!("{ifindex}\n"));
    f.write(&format!("{base}/type"), &format!("{kind}\n"));
    f.write(&format!("{base}/operstate"), "up\n");
    f.write(&format!("{base}/mtu"), "1500\n");
    f.write(&format!("{base}/uevent"), uevent);
    f.link(&format!("sys/class/net/{name}"), f.path(&base));
}

const VIRT: &str = "devices/virtual/net";

fn network(f: &FakeRoot, scale: u64) {
    let pci = "devices/pci0000:00/0000:84:00.0/net";
    iface(f, "eno1", pci, 2, 1, "");
    f.link(
        &format!("sys/{pci}/eno1/device"),
        f.path("sys/devices/pci0000:00/0000:84:00.0"),
    );
    f.write(&format!("sys/{pci}/eno1/speed"), "1000\n");
    f.write(&format!("sys/{pci}/eno1/duplex"), "full\n");
    iface(f, "lo", VIRT, 1, 772, "");
    iface(f, "docker0", VIRT, 3, 1, "DEVTYPE=bridge\n");
    iface(f, "veth1", VIRT, 4, 1, "");
    f.write(&format!("sys/{VIRT}/veth1/iflink"), "2\n");
    iface(f, "tun0", VIRT, 5, 65534, "");
    iface(f, "wg0", VIRT, 6, 65534, "DEVTYPE=wireguard\n");
    iface(f, "eno1.5", VIRT, 7, 1, "DEVTYPE=vlan\n");
    iface(f, "bond0", VIRT, 8, 1, "DEVTYPE=bond\n");
    let s = scale;
    let names = [
        "lo", "eno1", "docker0", "veth1", "tun0", "wg0", "eno1.5", "bond0",
    ];
    let lines: String = names
        .iter()
        .map(|n| netline(n, 10_000 * s, 4_000 * s))
        .collect();
    f.write("proc/net/dev", &format!("{NET_HEADER}{lines}"));
}

fn nic<'a>(r: &'a NetReport, name: &str) -> &'a NetInterface {
    r.interfaces.iter().find(|i| i.name == name).unwrap()
}

fn sample_net(s: &mut NetSampler, f: &FakeRoot, ms: u64) -> NetReport {
    s.sample(&f.roots(), Some(&mounts(f)), &probe_link, at(ms))
        .unwrap()
}

#[test]
fn network_rates_are_deltas_and_totals_do_not_mix_layers() {
    let f = FakeRoot::new();
    let mut s = NetSampler::default();
    network(&f, 1);
    let first = sample_net(&mut s, &f, 1_000);
    assert_eq!(nic(&first, "eno1").rates.status, Status::Pending);
    network(&f, 3);
    let r = sample_net(&mut s, &f, 3_000);
    let eno = nic(&r, "eno1");
    let rates = eno.rates.value.unwrap();
    assert_eq!((rates.rx_bps, rates.tx_bps), (10_000.0, 4_000.0));
    assert_eq!((rates.rx_pps, rates.tx_pps), (100.0, 40.0));
    assert_eq!(
        (eno.rx_errors, eno.rx_drops, eno.tx_errors, eno.tx_drops),
        (1, 2, 3, 4)
    );
    assert_eq!(
        (eno.speed_mbps, eno.duplex.as_deref()),
        (Some(1000), Some("full"))
    );
    assert_eq!((eno.mtu, eno.state.as_deref()), (Some(1500), Some("up")));
    assert_eq!(eno.ifindex, Some(2));
    // physical: eno1 only. virtual: everything else but loopback
    assert_eq!(r.physical.value.unwrap().rx_bps, 10_000.0);
    assert_eq!(r.virtual_total.value.unwrap().rx_bps, 60_000.0);
    for (name, kind) in [
        ("lo", NetKind::Loopback),
        ("eno1", NetKind::Physical),
        ("docker0", NetKind::Bridge),
        ("veth1", NetKind::Veth),
        ("tun0", NetKind::Tunnel),
        ("wg0", NetKind::Tunnel),
        ("eno1.5", NetKind::Vlan),
        ("bond0", NetKind::Bond),
    ] {
        assert_eq!(nic(&r, name).kind, kind, "{name}");
    }
}

#[test]
fn network_recreated_reused_or_reset_interfaces_are_pending() {
    let f = FakeRoot::new();
    let mut s = NetSampler::default();
    network(&f, 2);
    sample_net(&mut s, &f, 1_000);
    network(&f, 3);
    f.write(
        "sys/devices/pci0000:00/0000:84:00.0/net/eno1/ifindex",
        "40\n",
    );
    let r = sample_net(&mut s, &f, 3_000);
    assert_eq!(nic(&r, "eno1").rates.status, Status::Pending);
    assert_eq!(r.physical.status, Status::Pending);
    assert_eq!(nic(&r, "docker0").rates.status, Status::Ok);
    network(&f, 1);
    f.write(
        "sys/devices/pci0000:00/0000:84:00.0/net/eno1/ifindex",
        "40\n",
    );
    let r = sample_net(&mut s, &f, 5_000);
    assert_eq!(nic(&r, "docker0").rates.status, Status::Pending);
}

#[test]
fn network_interface_missing_from_sysfs_makes_totals_partial() {
    let f = FakeRoot::new();
    network(&f, 1);
    let mut text = std::fs::read_to_string(f.path("proc/net/dev")).unwrap();
    text += &netline("ghost0", 1, 1);
    f.write("proc/net/dev", &text);
    let r = sample_net(&mut NetSampler::default(), &f, 1_000);
    assert_eq!(nic(&r, "ghost0").kind, NetKind::Unknown);
    assert_eq!(r.physical.status, Status::Unavailable);
    assert_eq!(r.physical.reason, Some(reason::PARTIAL_DEVICES));
}

#[test]
fn network_rejects_malformed_input() {
    let f = FakeRoot::new();
    for bad in [
        "eth0: 1 2 3\n",
        "no colon here\n",
        "eth0: a b c d e f g h i j k l m n o p\n",
    ] {
        f.write("proc/net/dev", &format!("{NET_HEADER}{bad}"));
        let got = NetSampler::default().sample(&f.roots(), Some(&mounts(&f)), &probe_link, at(1));
        assert_eq!(
            got.unwrap_err(),
            Failure::Definite(reason::INVALID),
            "{bad}"
        );
    }
}

// ---- PSI ----

#[test]
fn pressure_reads_some_and_full_but_not_the_undefined_cpu_full() {
    let f = FakeRoot::new();
    let both = "some avg10=12.40 avg60=3.00 avg300=1.00 total=500\nfull avg10=0.10 avg60=0.20 avg300=0.30 total=7\n";
    f.write("proc/pressure/cpu", both);
    f.write("proc/pressure/memory", both);
    f.write(
        "proc/pressure/io",
        "some avg10=2.10 avg60=0.00 avg300=0.00 total=1\n",
    );
    let p = read_pressure(&f.roots(), at(1));
    let cpu = p.cpu.value.unwrap();
    assert_eq!(
        (
            cpu.some.avg10,
            cpu.some.avg60,
            cpu.some.avg300,
            cpu.some.total_us
        ),
        (12.4, 3.0, 1.0, 500)
    );
    assert_eq!(cpu.full, None);
    assert_eq!(p.memory.value.unwrap().full.unwrap().total_us, 7);
    assert_eq!(p.io.value.unwrap().full, None);
}

#[test]
fn pressure_disabled_or_invalid_is_not_zero() {
    let f = FakeRoot::new();
    f.write(
        "proc/pressure/cpu",
        "some avg10=101 avg60=0 avg300=0 total=1\n",
    );
    f.write(
        "proc/pressure/memory",
        "full avg10=0 avg60=0 avg300=0 total=1\n",
    );
    let p = read_pressure(&f.roots(), at(1));
    assert_eq!(p.cpu.reason, Some(reason::INVALID));
    assert_eq!(p.memory.reason, Some(reason::INVALID));
    assert_eq!(p.io.status, Status::Unsupported);
    assert_eq!(p.io.value, None);
}

// ---- Sensors ----

fn hwmon(f: &FakeRoot, n: u32, driver: &str, device: &str, files: &[(&str, &str)]) {
    let dir = format!("sys/devices/{device}/hwmon/hwmon{n}");
    f.write(&format!("{dir}/name"), &format!("{driver}\n"));
    for (file, body) in files {
        f.write(&format!("{dir}/{file}"), &format!("{body}\n"));
    }
    f.link(
        &format!("{dir}/device"),
        f.path(&format!("sys/devices/{device}")),
    );
    f.link(&format!("sys/class/hwmon/hwmon{n}"), f.path(&dir));
}

fn sample_sensors(f: &FakeRoot, s: &mut SensorSampler, ms: u64) -> Thermal {
    s.sample(&f.roots(), &mounts(f), &probe_link, at(ms))
        .unwrap()
}

#[test]
fn cpu_package_temperature_is_not_the_hottest_core() {
    let f = FakeRoot::new();
    hwmon(
        &f,
        0,
        "coretemp",
        "platform/coretemp.0",
        &[
            ("temp1_input", "41000"),
            ("temp1_label", "Package id 0"),
            ("temp1_max", "85000"),
            ("temp1_crit", "105000"),
            ("temp2_input", "90000"),
            ("temp2_label", "Core 0"),
            ("temp3_input", "30000"),
        ],
    );
    let t = sample_sensors(&f, &mut SensorSampler::default(), 1_000);
    let package = t.cpu_package().unwrap();
    assert_eq!(package.celsius.value, Some(41.0));
    assert_eq!((package.high, package.critical), (Some(85.0), Some(105.0)));
    assert_eq!(
        t.temps
            .iter()
            .filter(|s| s.role == TempRole::CpuCore)
            .count(),
        1
    );
    // no label: never guessed as CPU
    let unlabeled = t.temps.iter().find(|s| s.label.is_none()).unwrap();
    assert_eq!(unlabeled.role, TempRole::Other);
}

#[test]
fn temperature_out_of_range_or_unreadable_is_not_clamped() {
    let f = FakeRoot::new();
    hwmon(
        &f,
        0,
        "coretemp",
        "platform/coretemp.0",
        &[
            ("temp1_input", "200000"),
            ("temp1_label", "Package id 0"),
            ("temp2_input", "x"),
            ("temp2_label", "Core 0"),
            ("temp3_input", "40000"),
            ("temp3_label", "Core 1"),
        ],
    );
    f.deny("sys/devices/platform/coretemp.0/hwmon/hwmon0/temp3_input");
    let t = sample_sensors(&f, &mut SensorSampler::default(), 1_000);
    assert_eq!(
        t.cpu_package().unwrap().celsius.reason,
        Some(reason::INVALID)
    );
    let core = |label: &str| {
        t.temps
            .iter()
            .find(|s| s.label.as_deref() == Some(label))
            .unwrap()
    };
    assert_eq!(core("Core 0").celsius.status, Status::Unavailable);
    assert_eq!(core("Core 1").celsius.reason, Some(reason::PERMISSION));
}

#[test]
fn device_backed_sensors_that_issue_commands_are_not_read() {
    let f = FakeRoot::new();
    hwmon(
        &f,
        0,
        "nvme",
        "pci0000:00/nvme/nvme0",
        &[("temp1_input", "24850"), ("temp1_label", "Composite")],
    );
    hwmon(
        &f,
        1,
        "mt7925_phy0",
        "pci0000:00/phy0",
        &[("temp1_input", "29000")],
    );
    hwmon(
        &f,
        2,
        "mystery",
        "platform/mystery",
        &[("temp1_input", "29000")],
    );
    let t = sample_sensors(&f, &mut SensorSampler::default(), 1_000);
    assert!(t.temps.is_empty());
    let skipped: Vec<_> = t
        .skipped
        .iter()
        .map(|s| (s.driver.as_str(), s.reason))
        .collect();
    assert_eq!(
        skipped,
        [
            ("nvme", reason::POWER_SAVING),
            ("mt7925_phy0", reason::POWER_SAVING),
            ("mystery", reason::UNVERIFIED),
        ]
    );
}

#[test]
fn gpu_sensors_need_a_device_that_cannot_runtime_suspend() {
    let f = FakeRoot::new();
    let pci = "pci0000:00/0000:03:00.0";
    hwmon(
        &f,
        0,
        "amdgpu",
        pci,
        &[
            ("temp1_input", "55000"),
            ("temp1_label", "edge"),
            ("power1_average", "35000000"),
            ("power1_cap", "200000000"),
        ],
    );
    f.write(&format!("sys/devices/{pci}/power/control"), "auto\n");
    f.write(
        &format!("sys/devices/{pci}/power/runtime_status"),
        "active\n",
    );
    let mut s = SensorSampler::default();
    let t = sample_sensors(&f, &mut s, 1_000);
    assert!(t.temps.is_empty() && t.gpu_power.is_empty());
    assert_eq!(t.skipped[0].reason, reason::POWER_SAVING);
    f.write(&format!("sys/devices/{pci}/power/control"), "on\n");
    let t = sample_sensors(&f, &mut s, 20_000);
    assert_eq!(t.temps[0].role, TempRole::Gpu);
    assert_eq!(t.temps[0].device, "0000:03:00.0");
    let power = &t.gpu_power[0];
    assert_eq!(
        (power.watts.value, power.average, power.limit_watts),
        (Some(35.0), true, Some(200.0))
    );
}

#[test]
fn fans_report_rpm_or_why_not() {
    let f = FakeRoot::new();
    hwmon(
        &f,
        0,
        "nct6798",
        "platform/nct",
        &[
            ("fan1_input", "900"),
            ("fan1_label", "CPU Fan"),
            ("fan2_input", "x"),
        ],
    );
    let t = sample_sensors(&f, &mut SensorSampler::default(), 1_000);
    assert_eq!(t.fans[0].rpm.value, Some(900));
    assert_eq!(t.fans[0].label.as_deref(), Some("CPU Fan"));
    assert_eq!(t.fans[1].rpm.status, Status::Unavailable);
}

#[test]
fn sensor_removal_and_unsafe_links() {
    let f = FakeRoot::new();
    hwmon(
        &f,
        0,
        "coretemp",
        "platform/coretemp.0",
        &[("temp1_input", "41000"), ("temp1_label", "Package id 0")],
    );
    let mut s = SensorSampler::default();
    sample_sensors(&f, &mut s, 1_000);
    std::fs::remove_file(f.path("sys/devices/platform/coretemp.0/hwmon/hwmon0/temp1_input"))
        .unwrap();
    let t = sample_sensors(&f, &mut s, 3_000);
    assert_eq!(
        t.cpu_package().unwrap().celsius.reason,
        Some(reason::NOT_FOUND)
    );
    // a link that leaves sysfs for a remote mount is never followed
    f.write(
        "proc/self/mountinfo",
        &format!("{MOUNTS}3 1 0:9 / /mnt/nfs rw - nfs host:/x rw\n"),
    );
    f.link(
        "sys/devices/platform/coretemp.0/hwmon/hwmon0/temp1_input",
        "/mnt/nfs/secret",
    );
    let t = sample_sensors(&f, &mut s, 5_000);
    assert_eq!(
        t.cpu_package().unwrap().celsius.reason,
        Some(reason::UNVERIFIED)
    );
}

#[test]
fn no_hwmon_is_unsupported() {
    let f = FakeRoot::new();
    let got = SensorSampler::default().sample(&f.roots(), &mounts(&f), &probe_link, at(1));
    assert_eq!(got.unwrap_err(), Failure::Unsupported(reason::NOT_REPORTED));
}

// ---- Power ----

const MAX_UJ: u64 = 262_143_328_850;

fn zone(f: &FakeRoot, zone: &str, name: &str, energy: u64) {
    let dir = format!("sys/devices/virtual/powercap/{zone}");
    f.write(&format!("{dir}/name"), &format!("{name}\n"));
    f.write(&format!("{dir}/energy_uj"), &format!("{energy}\n"));
    f.write(
        &format!("{dir}/max_energy_range_uj"),
        &format!("{MAX_UJ}\n"),
    );
    f.link(&format!("sys/class/powercap/{zone}"), f.path(&dir));
}

fn sample_power(f: &FakeRoot, s: &mut PowerSampler, ms: u64) -> Vec<PowerDomain> {
    s.sample(&f.roots(), &mounts(f), &probe_link, at(ms))
        .unwrap()
}

#[test]
fn package_power_is_energy_delta_over_time_and_children_are_not_added() {
    let f = FakeRoot::new();
    let mut s = PowerSampler::default();
    let set = |e: u64| {
        zone(&f, "intel-rapl:0", "package-0", e);
        zone(&f, "intel-rapl:0:0", "core", e / 2);
        zone(&f, "intel-rapl:1", "package-1", e);
        zone(&f, "intel-rapl:2", "psys", e * 3);
        // same package through the MMIO interface: not a second package
        zone(&f, "intel-rapl-mmio:0", "package-0", e);
    };
    set(1_000_000);
    let first = sample_power(&f, &mut s, 1_000);
    assert_eq!(package_power(&first).status, Status::Pending);
    set(1_000_000 + 96_400_000);
    let d = sample_power(&f, &mut s, 3_000);
    assert_eq!(d.len(), 4);
    assert_eq!(d[0].watts.value, Some(48.2));
    assert_eq!(package_power(&d).value, Some(96.4));
    let core = d.iter().find(|d| d.name == "core").unwrap();
    assert_eq!(core.parent.as_deref(), Some("intel-rapl:0"));
}

#[test]
fn energy_wrap_is_counted_once_but_a_reset_is_not() {
    let f = FakeRoot::new();
    let mut s = PowerSampler::default();
    zone(&f, "intel-rapl:0", "package-0", MAX_UJ - 50_000_000);
    sample_power(&f, &mut s, 1_000);
    zone(&f, "intel-rapl:0", "package-0", 50_000_000);
    let d = sample_power(&f, &mut s, 3_000);
    assert!((d[0].watts.value.unwrap() - 50.0).abs() < 0.001);
    // decrease from the middle of the range is a reset
    zone(&f, "intel-rapl:0", "package-0", 100_000_000_000);
    sample_power(&f, &mut s, 5_000);
    zone(&f, "intel-rapl:0", "package-0", 10);
    let d = sample_power(&f, &mut s, 7_000);
    assert_eq!(d[0].watts.status, Status::Pending);
    // an interval long enough to wrap more than once is not trusted
    zone(&f, "intel-rapl:0", "package-0", 20);
    let d = sample_power(&f, &mut s, 60_000);
    assert_eq!(d[0].watts.status, Status::Pending);
}

#[test]
fn unreadable_energy_says_permission_denied() {
    let f = FakeRoot::new();
    zone(&f, "intel-rapl:0", "package-0", 1);
    f.deny("sys/devices/virtual/powercap/intel-rapl:0/energy_uj");
    let d = sample_power(&f, &mut PowerSampler::default(), 1_000);
    assert_eq!(d[0].watts.reason, Some(reason::PERMISSION));
    let total = package_power(&d);
    assert_eq!(
        (total.status, total.reason),
        (Status::Unavailable, Some(reason::PERMISSION))
    );
}

#[test]
fn no_powercap_is_unsupported() {
    let f = FakeRoot::new();
    let got = PowerSampler::default().sample(&f.roots(), &mounts(&f), &probe_link, at(1));
    assert_eq!(got.unwrap_err(), Failure::Unsupported(reason::NOT_REPORTED));
}

// ---- CPU frequency ----

fn policy(f: &FakeRoot, n: u32, cpus: &str, extra: &[(&str, &str)]) {
    let dir = format!("sys/devices/system/cpu/cpufreq/policy{n}");
    for (k, v) in [
        ("affected_cpus", cpus),
        ("related_cpus", cpus),
        ("scaling_cur_freq", "3200000"),
        ("scaling_min_freq", "800000"),
        ("scaling_max_freq", "5600000"),
        ("scaling_governor", "powersave"),
    ]
    .iter()
    .chain(extra)
    {
        f.write(&format!("{dir}/{k}"), &format!("{v}\n"));
    }
}

#[test]
fn frequency_prefers_measured_average_and_skips_offline_policies() {
    let f = FakeRoot::new();
    policy(&f, 0, "0 1", &[("cpuinfo_avg_freq", "4200000")]);
    policy(&f, 2, "2", &[]);
    policy(&f, 3, "", &[]);
    policy(&f, 10, "10", &[("scaling_cur_freq", "junk")]);
    let p = FreqSampler::default()
        .sample(&f.roots(), &mounts(&f), &probe_link, at(1))
        .unwrap();
    assert_eq!(p.len(), 3);
    assert_eq!(
        (
            p[0].cpus.as_str(),
            p[0].current_khz.value,
            p[0].current_khz.source
        ),
        ("0 1", Some(4_200_000), "cpuinfo_avg_freq")
    );
    assert_eq!(
        (p[1].current_khz.value, p[1].current_khz.source),
        (Some(3_200_000), "scaling_cur_freq")
    );
    assert_eq!(
        (p[1].min_khz, p[1].max_khz, p[1].governor.as_deref()),
        (Some(800_000), Some(5_600_000), Some("powersave"))
    );
    assert_eq!(p[2].current_khz.status, Status::Unavailable);
}

#[test]
fn no_cpufreq_is_unsupported() {
    let f = FakeRoot::new();
    let got = FreqSampler::default().sample(&f.roots(), &mounts(&f), &probe_link, at(1));
    assert_eq!(got.unwrap_err(), Failure::Unsupported(reason::NOT_REPORTED));
}

#[test]
fn an_attribute_without_a_device_behind_it_is_not_an_io_error() {
    // ENODEV: acpi_fan publishes fan1_input on machines that report no speed
    let error = std::io::Error::from_raw_os_error(19);
    assert_eq!(
        aye::collect::classify(&error),
        Failure::Definite(reason::NOT_REPORTED)
    );
}

#[test]
fn link_state_is_current_and_static_attributes_refresh_slowly() {
    let f = FakeRoot::new();
    let mut s = NetSampler::default();
    network(&f, 1);
    sample_net(&mut s, &f, 1_000);
    let dir = "sys/devices/pci0000:00/0000:84:00.0/net/eno1";
    f.write(&format!("{dir}/operstate"), "down\n");
    f.write(&format!("{dir}/mtu"), "9000\n");
    let r = sample_net(&mut s, &f, 3_000);
    assert_eq!(nic(&r, "eno1").state.as_deref(), Some("down"));
    assert_eq!(nic(&r, "eno1").mtu, Some(1500));
    let r = sample_net(&mut s, &f, 13_000);
    assert_eq!(nic(&r, "eno1").mtu, Some(9000));
    // a down link is not asked for its speed
    assert_eq!(nic(&r, "eno1").speed_mbps, None);
}

#[test]
fn held_slow_readings_stay_with_their_own_channel() {
    let f = FakeRoot::new();
    hwmon(
        &f,
        0,
        "nct6798",
        "platform/nct",
        &[
            ("temp1_input", "30000"),
            ("temp2_input", "60000"),
            ("fan1_input", "700"),
            ("fan2_input", "900"),
        ],
    );
    let mut s = SensorSampler::default();
    let first = sample_sensors(&f, &mut s, 1_000);
    let second = sample_sensors(&f, &mut s, 3_000);
    assert_eq!(first, second);
    let temps: Vec<_> = second.temps.iter().map(|t| t.celsius.value).collect();
    assert_eq!(temps, [Some(30.0), Some(60.0)]);
    let fans: Vec<_> = second.fans.iter().map(|t| t.rpm.value).collect();
    assert_eq!(fans, [Some(700), Some(900)]);
}

// ---- A hwmon number that now names another device ----

/// Samples `old` as hwmon0, then lets the injected probe resolve the same
/// number to `new` before the next sample.
fn swap_hwmon0(old: &str, old_control: &str, new: &str, new_control: &str) -> (Thermal, Thermal) {
    let f = FakeRoot::new();
    let add = |n: u32, driver: &str, device: &str, control: &str, milli: &str, micro: &str| {
        let files = [
            ("temp1_input", milli),
            ("temp1_label", "Package id 0"),
            ("temp2_input", milli),
            ("power1_average", micro),
        ];
        hwmon(&f, n, driver, device, &files);
        f.write(&format!("sys/devices/{device}/power/control"), control);
    };
    add(0, old, "platform/old", old_control, "40000", "35000000");
    add(1, new, "platform/new", new_control, "77000", "77000000");
    let link = f.path("sys/class/hwmon/hwmon0");
    let other = f.path("sys/class/hwmon/hwmon1");
    let target = f.path("sys/devices/platform/new/hwmon/hwmon1");
    let swapped = std::cell::Cell::new(false);
    let probe = |p: &std::path::Path| {
        if swapped.get() && p == link {
            return Ok(Some(target.clone()));
        }
        // the new device is visible only under the reused number
        if p == other {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        probe_link(p)
    };
    let mut s = SensorSampler::default();
    let mut sample = |ms| s.sample(&f.roots(), &mounts(&f), &probe, at(ms)).unwrap();
    let before = sample(1_000);
    swapped.set(true);
    (before, sample(3_000))
}

fn readings(t: &Thermal) -> Vec<f64> {
    let temps = t.temps.iter().filter_map(|s| s.celsius.value);
    let power = t.gpu_power.iter().filter_map(|p| p.watts.value);
    temps.chain(power).collect()
}

#[test]
fn a_reused_hwmon_number_does_not_inherit_permission_to_read() {
    for (old, old_control) in [("coretemp", "auto"), ("amdgpu", "on")] {
        let (before, after) = swap_hwmon0(old, old_control, "nvme", "on");
        assert!(readings(&before).contains(&40.0), "{old}: {before:?}");
        // neither the new device's values nor the old device's held ones
        assert_eq!(readings(&after), Vec::<f64>::new(), "{old}");
        assert_eq!(after.skipped[0].driver, "nvme", "{old}");
        assert_eq!(after.skipped[0].reason, reason::POWER_SAVING, "{old}");
    }
}

#[test]
fn a_replacement_gpu_is_judged_by_its_own_power_control() {
    let (_, suspendable) = swap_hwmon0("amdgpu", "on", "amdgpu", "auto");
    assert_eq!(readings(&suspendable), Vec::<f64>::new());
    assert_eq!(suspendable.skipped[0].reason, reason::POWER_SAVING);
    let (_, always_on) = swap_hwmon0("amdgpu", "on", "amdgpu", "on");
    assert_eq!(readings(&always_on), [77.0, 77.0, 77.0]);
    assert_eq!(always_on.temps[0].device, "new");
}

#[test]
fn a_driver_change_on_the_same_path_is_noticed() {
    let f = FakeRoot::new();
    let files = [("temp1_input", "40000"), ("temp1_label", "Package id 0")];
    hwmon(&f, 0, "coretemp", "platform/dev", &files);
    let mut s = SensorSampler::default();
    sample_sensors(&f, &mut s, 1_000);
    f.write("sys/devices/platform/dev/hwmon/hwmon0/name", "nvme\n");
    let t = sample_sensors(&f, &mut s, 3_000);
    assert!(t.temps.is_empty(), "{t:?}");
    assert_eq!(t.skipped[0].reason, reason::POWER_SAVING);
}

// ---- A power zone that cannot be identified ----

/// package-0 and one more zone, sampled twice; `break_name` damages the latter
fn total_with(zone_id: &str, name: &str, break_name: impl Fn(&FakeRoot, &str)) -> Observed<f64> {
    let f = FakeRoot::new();
    let mut s = PowerSampler::default();
    zone(&f, "intel-rapl:0", "package-0", 1_000_000);
    zone(&f, zone_id, name, 1_000_000);
    break_name(&f, &format!("sys/devices/virtual/powercap/{zone_id}/name"));
    sample_power(&f, &mut s, 1_000);
    f.write(
        "sys/devices/virtual/powercap/intel-rapl:0/energy_uj",
        "21000000\n",
    );
    package_power(&sample_power(&f, &mut s, 3_000))
}

#[test]
fn an_unidentified_package_leaves_no_complete_total() {
    let denied = total_with("intel-rapl:1", "package-1", |f, name| f.deny(name));
    assert_eq!(
        (denied.status, denied.value, denied.reason),
        (Status::Unavailable, None, Some(reason::PERMISSION))
    );
    let empty = total_with("intel-rapl:1", "package-1", |f, name| f.write(name, "\n"));
    assert_eq!(
        (empty.status, empty.value, empty.reason),
        (Status::Unavailable, None, Some(reason::INVALID))
    );
}

#[test]
fn an_unidentified_top_level_mmio_zone_leaves_no_complete_total() {
    // its name is the only thing that could show it repeats a known package
    let total = total_with("intel-rapl-mmio:1", "package-1", |f, name| f.deny(name));
    assert_eq!(
        (total.status, total.value, total.reason),
        (Status::Unavailable, None, Some(reason::PERMISSION))
    );
}

#[test]
fn an_unidentified_subzone_does_not_hide_the_total() {
    // a subzone is inside its package
    for id in ["intel-rapl:0:0", "intel-rapl-mmio:0:0"] {
        let total = total_with(id, "core", |f, name| f.deny(name));
        assert_eq!(total.value, Some(10.0), "{id}");
    }
}

#[test]
fn an_identified_mmio_duplicate_is_counted_once() {
    let total = total_with("intel-rapl-mmio:0", "package-0", |_, _| {});
    assert_eq!(total.value, Some(10.0));
}

#[test]
fn unidentified_zones_are_not_deduplicated_by_their_placeholder_name() {
    let f = FakeRoot::new();
    for id in ["intel-rapl:1", "intel-rapl-mmio:1"] {
        zone(&f, id, "package-1", 1);
        f.deny(&format!("sys/devices/virtual/powercap/{id}/name"));
    }
    let domains = sample_power(&f, &mut PowerSampler::default(), 1_000);
    assert_eq!(domains.len(), 2, "{domains:?}");
}

// ---- Review follow-ups ----

#[test]
fn stale_package_readings_give_a_stale_total_with_the_oldest_time() {
    let domain = |name: &str, status, ms| PowerDomain {
        id: name.into(),
        name: name.into(),
        parent: None,
        watts: Observed {
            status,
            reason: (status == Status::Stale).then_some(reason::EXPIRED),
            ..Observed::ok(10.0, "sysfs/powercap", at(ms))
        },
        energy_joules: None,
    };
    let total = package_power(&[
        domain("package-0", Status::Stale, 2_000),
        domain("package-1", Status::Ok, 5_000),
    ]);
    assert_eq!(
        (
            total.status,
            total.value,
            total.observed_boot_ms,
            total.reason
        ),
        (
            Status::Stale,
            Some(20.0),
            Some(2_000),
            Some(reason::EXPIRED)
        )
    );
    let mut missing = domain("package-1", Status::Ok, 5_000);
    missing.watts = Observed::unavailable("sysfs/powercap", reason::PERMISSION);
    let total = package_power(&[domain("package-0", Status::Stale, 2_000), missing]);
    assert_eq!((total.status, total.value), (Status::Unavailable, None));
}

#[test]
fn a_zone_renamed_under_the_same_id_starts_over() {
    let f = FakeRoot::new();
    let mut s = PowerSampler::default();
    zone(&f, "intel-rapl:0", "package-0", 1_000_000);
    sample_power(&f, &mut s, 1_000);
    zone(&f, "intel-rapl:0", "package-1", 21_000_000);
    let d = sample_power(&f, &mut s, 3_000);
    assert_eq!(d[0].name, "package-1");
    assert_eq!(d[0].watts.status, Status::Pending);
    zone(&f, "intel-rapl:0", "package-1", 41_000_000);
    assert_eq!(sample_power(&f, &mut s, 5_000)[0].watts.value, Some(10.0));
}

#[test]
fn changed_disk_attributes_are_read_again() {
    let f = FakeRoot::new();
    disks(&f, 1);
    let dm = "sys/devices/virtual/block/dm-0";
    f.write(&format!("{dm}/slaves/sda/dev"), "8:0\n");
    let mut s = DiskSampler::default();
    let first = sample_disks(&mut s, &f, 1_000);
    assert_eq!(disk(&first, "dm-0").backing, ["sda"]);
    assert_eq!(disk(&first, "dm-0").mapper, None);
    f.write(&format!("{dm}/slaves/sdb/dev"), "8:16\n");
    f.write(&format!("{dm}/dm/name"), "root\n");
    let later = sample_disks(&mut s, &f, 12_000);
    assert_eq!(disk(&later, "dm-0").backing, ["sda", "sdb"]);
    assert_eq!(disk(&later, "dm-0").mapper.as_deref(), Some("root"));
}

#[test]
fn a_virtual_interface_with_a_peer_link_is_not_assumed_to_be_veth() {
    let f = FakeRoot::new();
    // ipvlan publishes no DEVTYPE either, and its iflink names the parent
    iface(&f, "ipvlan0", VIRT, 9, 1, "");
    f.write(&format!("sys/{VIRT}/ipvlan0/iflink"), "2\n");
    f.write(
        "proc/net/dev",
        &format!("{NET_HEADER}{}", netline("ipvlan0", 1, 1)),
    );
    let r = sample_net(&mut NetSampler::default(), &f, 1_000);
    assert_eq!(nic(&r, "ipvlan0").kind, NetKind::Virtual);
}
