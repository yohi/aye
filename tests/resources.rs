mod support;
use aye::{
    clock::Stamp,
    collect::{gpu::*, resources::*, storage::*, *},
    model::*,
};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
};
use support::*;

fn read_npus_at(
    roots: &Roots,
    now: Stamp,
    mounts: &MountTable,
    sampler: &mut NpuSampler,
) -> Result<Vec<Npu>, Failure> {
    read_npus(roots, now, &mut || now, mounts, &probe_link, sampler)
}

#[test]
fn cpu_uses_delta_and_does_not_double_count_guest() {
    let f = FakeRoot::new();
    f.write("proc/stat", "cpu 100 0 100 700 100 0 0 0 50 0\n");
    let a = read_cpu_times(&f.roots()).unwrap();
    assert_eq!((a.total, a.idle), (1000, 800));
    let mut m = CpuMeter::default();
    assert_eq!(m.observe(a, at(0)), None);
    assert_eq!(
        m.observe(
            CpuTimes {
                total: 1100,
                idle: 875
            },
            at(2_000)
        ),
        Some(25.0)
    );
    assert_eq!(
        m.observe(
            CpuTimes {
                total: 1100,
                idle: 875
            },
            at(4_000)
        ),
        None
    );
}

#[test]
fn cpu_restarts_after_a_gap() {
    let mut m = CpuMeter::default();
    m.observe(CpuTimes { total: 0, idle: 0 }, at(0));
    assert_eq!(
        m.observe(
            CpuTimes {
                total: 100,
                idle: 0
            },
            at(6_001)
        ),
        None
    );
    assert_eq!(
        m.observe(
            CpuTimes {
                total: 200,
                idle: 50
            },
            at(8_001)
        ),
        Some(50.0)
    );
}

#[test]
fn memory_is_total_minus_available() {
    let f = FakeRoot::new();
    f.write("proc/meminfo", "MemTotal: 1000 kB\nMemFree: 1 kB\nMemAvailable: 400 kB\nSwapTotal: 10 kB\nSwapFree: 4 kB\n");
    let m = read_memory(&f.roots()).unwrap();
    assert_eq!((m.total, m.used, m.swap_used), (1_024_000, 614_400, 6_144));
    assert_eq!(m.free, Some(1024));
    assert_eq!(m.cache(), None);
}

#[test]
fn memory_cache_excludes_buffers_and_is_independent_of_used() {
    let f = FakeRoot::new();
    f.write("proc/meminfo", "MemTotal: 1000 kB\nMemAvailable: 400 kB\nMemFree: 60 kB\nBuffers: 20 kB\nCached: 100 kB\nSReclaimable: 12 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n");
    let m = read_memory(&f.roots()).unwrap();
    assert_eq!(m.cache(), Some(112 * 1024));
    assert_eq!(m.buffers, Some(20 * 1024));
    assert_eq!(m.used, 600 * 1024);
}

#[test]
fn logical_cpu_samples_reset_on_removal_or_decreasing_counters() {
    let f = FakeRoot::new();
    let mut sampler = CpuSampler::default();
    let mut sample = |time, rows| {
        f.write("proc/stat", rows);
        sampler.sample(&f.roots(), at(time)).1.unwrap()
    };
    let first = sample(0, "cpu0 100 0 100 700 100 0 0 0\n");
    assert_eq!(first[0].usage.status, Status::Pending);
    let second = sample(
        2000,
        "cpu0 110 3 102 760 120 1 1 3 999\ncpu7 100 0 0 0 0 0 0 0\ncpu8 broken\n",
    );
    assert_eq!(second[0].usage.value.unwrap().busy, 20.0);
    assert_eq!(second[0].usage.value.unwrap().user, 13.0);
    assert_eq!(second[0].usage.value.unwrap().system, 4.0);
    assert_eq!(second[0].usage.value.unwrap().idle, 60.0);
    assert_eq!(second[0].usage.value.unwrap().iowait, 20.0);
    assert_eq!(second[1].id, 7);
    assert_eq!(second[1].usage.status, Status::Pending);
    assert_eq!(second[2].usage.status, Status::Unavailable);
    let third = sample(4000, "cpu0 109 3 103 800 120 1 1 3\n");
    assert_eq!(third.len(), 1);
    assert_eq!(third[0].usage.status, Status::Pending);
    let fourth = sample(
        6000,
        "cpu0 110 3 103 801 120 1 1 3\ncpu7 101 0 0 1 0 0 0 0\n",
    );
    assert_eq!(fourth[1].usage.status, Status::Pending);
}

#[test]
fn logical_cpu_sample_survives_decreasing_iowait_counter() {
    let f = FakeRoot::new();
    let mut sampler = CpuSampler::default();
    f.write(
        "proc/stat",
        "cpu 100 0 100 700 100 0 0 0\ncpu0 100 0 100 700 100 0 0 0\n",
    );
    let (initial_aggregate, initial_cores) = sampler.sample(&f.roots(), at(0));
    assert!(initial_aggregate.is_ok());
    assert!(initial_cores.is_ok());

    f.write(
        "proc/stat",
        "cpu 110 0 100 710 95 0 0 0\ncpu0 110 0 100 710 95 0 0 0\n",
    );
    let (aggregate, cores) = sampler.sample(&f.roots(), at(2_000));

    assert_eq!(aggregate.unwrap().unwrap(), 50.0);
    assert_eq!(cores.unwrap()[0].usage.status, Status::Ok);
}

#[test]
fn topology_counts_online_siblings_and_packages_without_assuming_smt() {
    let f = FakeRoot::new();
    for (id, siblings, package) in [(0, "0,3", 0), (3, "0,3", 0), (5, "5", 0), (7, "7,9", 1)] {
        f.write(
            &format!("sys/devices/system/cpu/cpu{id}/topology/core_cpus_list"),
            siblings,
        );
        f.write(
            &format!("sys/devices/system/cpu/cpu{id}/topology/physical_package_id"),
            &package.to_string(),
        );
    }
    f.write("sys/bus/event_source/devices/cpu_core/cpus", "0,3");
    f.write("sys/bus/event_source/devices/cpu_atom/cpus", "5,7,9");
    let mounts = MountTable::read(&f.roots()).unwrap();
    let mixed = read_topology(&f.roots(), &mounts, &[0, 3, 5, 7]).unwrap();
    assert_eq!(mixed.physical_cores, 3);
    assert_eq!(mixed.packages, Some(2));
    assert_eq!(mixed.threads_per_core, 1..=2);
    assert_eq!(mixed.hybrid_cores, Some((1, 2)));
    let single = read_topology(&f.roots(), &mounts, &[0, 5, 7]).unwrap();
    assert_eq!(single.threads_per_core, 1..=1);
    assert!(read_topology(&f.roots(), &mounts, &[0, 3, 5, 7, 9]).is_err());
}

#[test]
fn broken_files_are_failures_not_zero() {
    let f = FakeRoot::new();
    f.write("proc/stat", "garbage");
    f.write("proc/meminfo", "MemTotal: 1000 kB\n");
    assert_eq!(
        read_cpu_times(&f.roots()).unwrap_err(),
        Failure::Definite(reason::INVALID)
    );
    assert_eq!(
        read_memory(&f.roots()).unwrap_err(),
        Failure::Definite(reason::INVALID)
    );
}

#[test]
fn only_safe_local_mounts_are_measured() {
    let f = FakeRoot::new();
    f.write(
        "proc/self/mountinfo",
        "\
1 0 8:1 / / rw - ext4 /dev/a rw
2 1 0:5 / /proc rw - proc proc rw,hidepid=invisible
3 1 8:1 /x /bind rw - ext4 /dev/a rw
4 1 0:9 / /mnt/my\\040nas rw shared:1 - nfs4 h:/e rw
5 4 8:2 / /mnt/my\\040nas/usb rw - ext4 /dev/b rw
6 1 0:10 / /auto rw - autofs systemd-1 rw
7 1 0:11 / /tmp rw - tmpfs tmpfs rw
",
    );
    let t = MountTable::read(&f.roots()).unwrap();
    assert_eq!(t.proc_hides_pids, Some(true));
    let calls = RefCell::new(vec![]);
    let fs = read_filesystems(&t, at(0), &|p: &Path| {
        calls.borrow_mut().push(p.to_path_buf());
        Ok(DiskUsage {
            total: 10,
            used: 4,
            percent: 40.0,
        })
    });
    assert_eq!(*calls.borrow(), [Path::new("/")]);
    let got: Vec<_> = fs
        .iter()
        .map(|f| (f.mount.as_str(), f.usage.status))
        .collect();
    assert_eq!(
        got,
        [
            ("/", Status::Ok),
            ("/mnt/my nas", Status::Unsupported),
            ("/mnt/my nas/usb", Status::Unsupported)
        ]
    );
    for (path, safe) in [
        ("/srv/a", true),
        ("/tmp/a", true),
        ("/auto/a", false),
        ("/mnt/my nas/usb/a", false),
        ("/automatic", true),
    ] {
        assert_eq!(t.is_safe(Path::new(path)), safe, "{path}");
    }
}

#[test]
fn paths_are_resolved_without_touching_unsafe_mounts() {
    let f = FakeRoot::new();
    f.write("proc/self/mountinfo", "1 0 8:1 / / rw - ext4 a rw\n2 1 0:7 / /run rw - tmpfs t rw\n3 1 0:9 / /nas rw - nfs4 h:/ rw\n4 1 0:8 / /auto rw - autofs x rw\n");
    let t = MountTable::read(&f.roots()).unwrap();
    assert_eq!(t.proc_hides_pids, None);
    let calls = RefCell::new(Vec::<String>::new());
    let get = |p: &str| {
        calls.borrow_mut().clear();
        let r = resolve_local(Path::new(p), &t, &|p| {
            let p = p.to_str().unwrap();
            calls.borrow_mut().push(p.into());
            match p {
                "/var/run" => Ok(Some("../run".into())),
                "/abs" => Ok(Some("/run".into())),
                "/far" => Ok(Some("/nas/x".into())),
                "/loop" => Ok(Some("/loop".into())),
                "/locked/s" => Err(std::io::ErrorKind::PermissionDenied.into()),
                "/none" => Err(std::io::ErrorKind::NotFound.into()),
                _ => Ok(None),
            }
        });
        (r, calls.borrow().clone())
    };
    let unsafe_path = Err(Failure::Definite(reason::UNVERIFIED));
    assert_eq!(get("/var/run/d.sock").0, Ok("/run/d.sock".into()));
    assert_eq!(get("/abs/d.sock").0, Ok("/run/d.sock".into()));
    assert_eq!(get("/nas/d.sock"), (unsafe_path.clone(), vec![]));
    assert_eq!(get("/auto/d.sock"), (unsafe_path.clone(), vec![]));
    assert_eq!(
        get("/far/d.sock"),
        (unsafe_path.clone(), vec!["/far".to_string()])
    );
    assert_eq!(get("/loop/d.sock").0, unsafe_path);
    assert_eq!(get("run/d.sock"), (unsafe_path, vec![]));
    assert_eq!(
        get("/locked/s").0,
        Err(Failure::Definite(reason::PERMISSION))
    );
    assert_eq!(get("/none").0, Err(Failure::Definite(reason::NOT_FOUND)));
    assert!(!MountTable::default().is_safe(Path::new("/")));
}

#[test]
fn gpu_states_are_distinct() {
    let f = FakeRoot::new();
    assert_eq!(gpus(&f).unwrap_err(), Failure::Definite(reason::NO_GPU));
    for (n, vendor, driver, busy) in [
        (0, "0x8086", "i915", None),
        (1, "0x1002", "amdgpu", Some("37\n")),
        (2, "0x1002", "amdgpu", None),
        (3, "0x1002", "amdgpu", Some("1\n")),
        (4, "0x1002", "amdgpu", Some("bad")),
    ] {
        let d = format!("sys/class/drm/card{n}/device");
        f.write(&format!("{d}/vendor"), vendor);
        f.write(&format!("{d}/uevent"), &format!("DRIVER={driver}\n"));
        if let Some(b) = busy {
            f.write(&format!("{d}/gpu_busy_percent"), b);
        }
        if n == 1 {
            f.write(&format!("{d}/mem_info_vram_used"), "1073741824\n");
            f.write(&format!("{d}/mem_info_vram_total"), "8589934592\n");
            f.write(&format!("{d}/mem_info_gtt_used"), "268435456\n");
            f.write(&format!("{d}/mem_info_gtt_total"), "17179869184\n");
        }
    }
    f.write("sys/class/drm/card0-DP-1/status", "connected\n");
    f.deny("sys/class/drm/card3/device/gpu_busy_percent");
    let g = gpus(&f).unwrap();
    assert_eq!(g[0].name, "Intel (i915)");
    assert_eq!(g[1].usage_percent.value, Some(37.0));
    assert_eq!(g[1].dedicated_memory_used.value, Some(1 << 30));
    assert_eq!(g[1].dedicated_memory_total.value, Some(8 << 30));
    assert_eq!(g[1].shared_memory_used.value, Some(256 << 20));
    assert_eq!(g[1].shared_memory_total.value, Some(16 << 30));
    let got: Vec<_> = g
        .iter()
        .map(|g| (g.usage_percent.status, g.usage_percent.reason))
        .collect();
    assert_eq!(
        got,
        [
            (Status::Unsupported, Some(reason::NOT_SUPPORTED)),
            (Status::Ok, None),
            (Status::Unsupported, Some(reason::NOT_SUPPORTED)),
            (Status::Unavailable, Some(reason::PERMISSION)),
            (Status::Unavailable, Some(reason::INVALID)),
        ]
    );
}

#[test]
fn intel_npu_is_detected_and_busy_time_is_delta_sampled() {
    let f = FakeRoot::new();
    let pci = "sys/devices/pci0000:00/0000:00:0b.0";
    f.write(
        &format!("{pci}/uevent"),
        "DRIVER=intel_vpu\nPCI_ID=8086:AD1D\nPCI_SLOT_NAME=0000:00:0b.0\n",
    );
    f.write(&format!("{pci}/npu_busy_time_us"), "1000\n");
    f.write(&format!("{pci}/npu_memory_utilization"), "4096\n");
    f.write(&format!("{pci}/power/runtime_status"), "suspended\n");
    f.link(
        "sys/class/accel/accel0",
        "../../devices/pci0000:00/0000:00:0b.0/accel/accel0",
    );
    f.link(
        "sys/devices/pci0000:00/0000:00:0b.0/accel/accel0/device",
        "../..",
    );
    let roots = f.roots();
    let mounts = MountTable::read(&roots).unwrap();
    let mut sampler = NpuSampler::default();

    let first = read_npus_at(&roots, at(0), &mounts, &mut sampler).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].driver.as_deref(), Some("intel_vpu"));
    assert_eq!(first[0].pci_address.as_deref(), Some("0000:00:0b.0"));
    assert_eq!(first[0].usage_percent.status, Status::Pending);
    assert_eq!(first[0].memory_bytes.value, Some(4096));
    assert_eq!(
        first[0].runtime_power_state.value.as_deref(),
        Some("suspended")
    );

    f.write(&format!("{pci}/npu_busy_time_us"), "3000\n");
    let second = read_npus_at(&roots, at(2_000), &mounts, &mut sampler).unwrap();
    assert_eq!(second[0].usage_percent.value, Some(0.1));

    f.write(&format!("{pci}/npu_busy_time_us"), "2000\n");
    let reset = read_npus_at(&roots, at(4_000), &mounts, &mut sampler).unwrap();
    assert_eq!(reset[0].usage_percent.status, Status::Pending);
    f.write(&format!("{pci}/npu_busy_time_us"), "4000\n");
    let resumed = read_npus_at(&roots, at(6_000), &mounts, &mut sampler).unwrap();
    assert_eq!(resumed[0].usage_percent.value, Some(0.1));

    f.write(&format!("{pci}/npu_busy_time_us"), "6000\n");
    let after_suspend = read_npus_at(
        &roots,
        Stamp {
            boot_ms: 18_000,
            monotonic_ms: 8_000,
            unix_ms: 1_018_000,
        },
        &mounts,
        &mut sampler,
    )
    .unwrap();
    assert_eq!(after_suspend[0].usage_percent.status, Status::Pending);

    f.write(&format!("{pci}/npu_busy_time_us"), "8000\n");
    let resumed = read_npus_at(
        &roots,
        Stamp {
            boot_ms: 20_000,
            monotonic_ms: 10_000,
            unix_ms: 1_020_000,
        },
        &mounts,
        &mut sampler,
    )
    .unwrap();
    assert_eq!(resumed[0].usage_percent.value, Some(0.1));

    f.write(&format!("{pci}/npu_busy_time_us"), "2018000\n");
    let invalid = read_npus_at(
        &roots,
        Stamp {
            boot_ms: 22_000,
            monotonic_ms: 12_000,
            unix_ms: 1_022_000,
        },
        &mounts,
        &mut sampler,
    )
    .unwrap();
    assert_eq!(invalid[0].usage_percent.status, Status::Unavailable);
    assert_eq!(invalid[0].usage_percent.reason, Some(reason::INVALID));
    f.write(&format!("{pci}/npu_busy_time_us"), "2028000\n");
    let gap = read_npus_at(&roots, at(32_000), &mounts, &mut sampler).unwrap();
    assert_eq!(gap[0].usage_percent.status, Status::Pending);
}

#[test]
fn intel_npu_usage_uses_monotonic_elapsed_time_across_suspend() {
    let f = FakeRoot::new();
    add_intel_npu(&f, 0, "0000:00:0b.0");
    let roots = f.roots();
    let mounts = MountTable::read(&roots).unwrap();
    let mut sampler = NpuSampler::default();
    let first = Stamp {
        boot_ms: 10_000,
        monotonic_ms: 10_000,
        unix_ms: 1_010_000,
    };
    read_npus_at(&roots, first, &mounts, &mut sampler).unwrap();

    f.write(
        "sys/devices/pci0000:00/0000:00:0b.0/npu_busy_time_us",
        "3000\n",
    );
    let second = Stamp {
        boot_ms: 14_000,
        monotonic_ms: 12_000,
        unix_ms: 1_014_000,
    };
    let npus = read_npus_at(&roots, second, &mounts, &mut sampler).unwrap();

    assert_eq!(npus[0].usage_percent.value, Some(0.1));
}

#[test]
fn npu_counter_stamp_is_taken_after_counter_read() {
    let f = FakeRoot::new();
    add_intel_npu(&f, 0, "0000:00:0b.0");
    let roots = f.roots();
    let mounts = MountTable::read(&roots).unwrap();
    let now = Cell::new(at(0));
    let read_delay_ms = Cell::new(100);
    let probe = |path: &Path| {
        if path
            .file_name()
            .is_some_and(|name| name == "npu_busy_time_us")
        {
            let mut stamp = now.get();
            let delay = read_delay_ms.get();
            stamp.boot_ms += delay;
            stamp.monotonic_ms += delay;
            stamp.unix_ms += delay;
            now.set(stamp);
        }
        probe_link(path)
    };
    let mut sampler = NpuSampler::default();
    read_npus(
        &roots,
        at(0),
        &mut || now.get(),
        &mounts,
        &probe,
        &mut sampler,
    )
    .unwrap();

    f.write(
        "sys/devices/pci0000:00/0000:00:0b.0/npu_busy_time_us",
        "2201000\n",
    );
    now.set(at(2_100));
    read_delay_ms.set(200);
    let npus = read_npus(
        &roots,
        at(2_100),
        &mut || now.get(),
        &mounts,
        &probe,
        &mut sampler,
    )
    .unwrap();

    assert_eq!(npus[0].usage_percent.value, Some(100.0));
}

#[test]
fn npu_enumeration_does_not_count_unrelated_class_entries_as_devices() {
    let f = FakeRoot::new();
    for index in 0..17 {
        f.write(&format!("sys/class/accel/other-{index:02}"), "");
    }
    add_intel_npu(&f, 0, "0000:00:0b.0");
    let roots = f.roots();
    let mounts = MountTable::read(&roots).unwrap();

    let npus = read_npus_at(&roots, at(0), &mounts, &mut NpuSampler::default())
        .expect("one valid NPU among unrelated class entries");
    assert_eq!(npus.len(), 1);
    assert_eq!(npus[0].pci_address.as_deref(), Some("0000:00:0b.0"));
}

#[test]
fn npu_device_limit_accepts_sixteen_and_rejects_seventeen_devices() {
    for device_count in [16, 17] {
        let f = FakeRoot::new();
        for index in 0..device_count {
            add_intel_npu(&f, index, &format!("0000:00:{:02x}.0", 0x10 + index));
        }
        let roots = f.roots();
        let mounts = MountTable::read(&roots).unwrap();
        let result = read_npus_at(&roots, at(0), &mounts, &mut NpuSampler::default());

        if device_count == 16 {
            assert_eq!(result.unwrap().len(), 16);
        } else {
            assert_eq!(result, Err(Failure::Definite(reason::INVALID)));
        }
    }
}

#[test]
fn npu_paths_on_unsafe_mounts_are_never_touched() {
    let f = FakeRoot::new();
    let pci = "sys/devices/pci0000:00/0000:00:0b.0";
    f.write(
        &format!("{pci}/uevent"),
        "DRIVER=intel_vpu\nPCI_ID=8086:AD1D\nPCI_SLOT_NAME=0000:00:0b.0\n",
    );
    f.write(&format!("{pci}/npu_busy_time_us"), "1000\n");
    f.link(
        "sys/class/accel/accel0",
        "../../devices/pci0000:00/0000:00:0b.0/accel/accel0",
    );
    f.link(
        "sys/devices/pci0000:00/0000:00:0b.0/accel/accel0/device",
        "../..",
    );
    mount(&f, &[("sys", "nfs4")]);
    let roots = f.roots();
    let mounts = MountTable::read(&roots).unwrap();
    assert_eq!(
        read_npus_at(&roots, at(0), &mounts, &mut NpuSampler::default()).unwrap_err(),
        Failure::Definite(reason::UNVERIFIED)
    );
}

#[test]
fn npu_list_is_not_successful_when_an_accel_entry_cannot_be_identified() {
    let f = FakeRoot::new();
    let pci = "sys/devices/pci0000:00/0000:00:0b.0";
    f.write(
        &format!("{pci}/uevent"),
        "DRIVER=intel_vpu\nPCI_ID=8086:AD1D\nPCI_SLOT_NAME=0000:00:0b.0\n",
    );
    f.write(&format!("{pci}/npu_busy_time_us"), "1000\n");
    f.write(&format!("{pci}/npu_memory_utilization"), "4096\n");
    f.write(&format!("{pci}/power/runtime_status"), "suspended\n");
    f.link(
        "sys/class/accel/accel0",
        "../../devices/pci0000:00/0000:00:0b.0/accel/accel0",
    );
    f.link(
        "sys/devices/pci0000:00/0000:00:0b.0/accel/accel0/device",
        "../..",
    );
    f.link(
        "sys/class/accel/accel1",
        "../../devices/pci0000:00/0000:00:0c.0/accel/accel1",
    );
    let roots = f.roots();
    let mounts = MountTable::read(&roots).unwrap();

    assert_eq!(
        read_npus_at(&roots, at(0), &mounts, &mut NpuSampler::default()),
        Err(Failure::Definite(reason::INCOMPLETE))
    );
}

#[test]
fn host_load_and_uptime_are_read_from_their_files() {
    let f = FakeRoot::new();
    f.write("etc/os-release", "NAME=X\nPRETTY_NAME=\"Test OS 1\"\n");
    f.write("proc/sys/kernel/osrelease", "6.1.0\n");
    f.write("proc/sys/kernel/hostname", "box\n");
    f.write(
        "proc/cpuinfo",
        "processor\t: 0\nmodel name\t: Test CPU\n\nprocessor\t: 1\nmodel name\t: Test CPU\n",
    );
    f.write("proc/loadavg", "0.50 1.25 2.00 1/100 42\n");
    let r = f.roots();
    let t = MountTable::read(&r).unwrap();
    let h = read_host(&r, &t, &probe_link).unwrap();
    assert_eq!(
        (
            h.os.as_str(),
            h.kernel.as_str(),
            h.hostname.as_str(),
            h.cpu_model.as_str(),
            h.cpu_count
        ),
        ("Test OS 1", "6.1.0", "box", "Test CPU", 2)
    );
    assert_eq!(read_load(&r).unwrap(), [0.5, 1.25, 2.0]);
    assert_eq!(read_uptime(&r).unwrap(), 1000.0);
    assert_eq!(
        read_memory(&r).unwrap_err(),
        Failure::Definite(reason::NOT_FOUND)
    );
}

#[test]
fn io_errors_are_classified_without_details() {
    use std::io::ErrorKind as K;
    for (kind, want) in [
        (K::TimedOut, Failure::Transient(reason::TIMEOUT)),
        (K::WouldBlock, Failure::Transient(reason::TIMEOUT)),
        (K::Interrupted, Failure::Transient(reason::TIMEOUT)),
        (K::ConnectionReset, Failure::Transient(reason::INCOMPLETE)),
        (K::BrokenPipe, Failure::Transient(reason::INCOMPLETE)),
        (K::UnexpectedEof, Failure::Transient(reason::INCOMPLETE)),
        (K::NotFound, Failure::Definite(reason::NOT_FOUND)),
        (K::PermissionDenied, Failure::Definite(reason::PERMISSION)),
        (K::ConnectionRefused, Failure::Definite(reason::REFUSED)),
        (K::Other, Failure::Definite(reason::IO)),
    ] {
        assert_eq!(classify(&kind.into()), want, "{kind:?}");
    }
    assert_eq!(Roots::system().proc, Path::new("/proc"));
}

#[test]
fn links_and_capacity_are_read_from_the_real_filesystem() {
    let f = FakeRoot::new();
    f.write("home/file", "x");
    f.link("home/link", "file");
    assert_eq!(
        probe_link(&f.path("home/link")).unwrap(),
        Some("file".into())
    );
    assert_eq!(probe_link(&f.path("home/file")).unwrap(), None);
    let u = statvfs(&f.path("home")).unwrap();
    assert!(u.total > 0 && u.used <= u.total && (0.0..=100.0).contains(&u.percent));
    assert_eq!(
        statvfs(&f.path("none")).unwrap_err(),
        Failure::Definite(reason::NOT_FOUND)
    );
}

#[test]
fn local_disk_below_an_automount_is_unverified_not_remote() {
    let f = FakeRoot::new();
    f.write(
        "proc/self/mountinfo",
        "\
1 0 8:1 / / rw - ext4 /dev/a rw
2 1 0:10 / /auto rw - autofs systemd-1 rw
3 2 8:2 / /auto/usb rw - ext4 /dev/b rw
4 2 0:11 / /auto/nas rw - nfs4 h:/e rw
",
    );
    let t = MountTable::read(&f.roots()).unwrap();
    let fs = read_filesystems(&t, at(0), &|p: &Path| {
        assert_eq!(p, Path::new("/"));
        Err(Failure::Definite(reason::IO))
    });
    let got: Vec<_> = fs
        .iter()
        .map(|f| (f.mount.as_str(), f.usage.reason))
        .collect();
    assert_eq!(
        got,
        [
            ("/", Some(reason::IO)),
            ("/auto/usb", Some(reason::UNVERIFIED)),
            ("/auto/nas", Some(reason::REMOTE)),
        ]
    );
}

/// remoteをfsのマウントにし、そこへのProbeを記録しながらread_hostを呼ぶ
fn host_with_mount(f: &FakeRoot, at_dir: &str, fs: &str) -> (Result<Host, Failure>, bool) {
    f.write("proc/sys/kernel/osrelease", "6.1.0\n");
    f.write("proc/sys/kernel/hostname", "box\n");
    f.write("proc/cpuinfo", "processor\t: 0\nmodel name\t: Test CPU\n");
    let mounted = f.path(at_dir);
    f.write(
        "proc/self/mountinfo",
        &format!("{MOUNTS}3 1 0:9 / {} rw - {fs} x rw\n", mounted.display()),
    );
    let t = MountTable::read(&f.roots()).unwrap();
    let touched = RefCell::new(false);
    let host = read_host(&f.roots(), &t, &|p| {
        if p.starts_with(&mounted) {
            *touched.borrow_mut() = true;
        }
        probe_link(p)
    });
    (host, touched.into_inner())
}

#[test]
fn os_release_is_read_through_links_on_safe_mounts() {
    let f = FakeRoot::new();
    f.write("usr/lib/os-release", "PRETTY_NAME=\"Test OS 1\"\n");
    f.link("etc/os-release", "../usr/lib/os-release");
    let (host, _) = host_with_mount(&f, "usr", "ext4");
    assert_eq!(host.unwrap().os, "Test OS 1");
}

#[test]
fn os_release_is_never_read_from_unsafe_mounts() {
    for fs in ["nfs4", "cifs", "autofs", "fuseblk", "mysteryfs"] {
        // /etc自体、リンク先、途中のディレクトリリンクの先
        for case in ["etc", "target", "intermediate"] {
            let f = FakeRoot::new();
            f.write("remote/os-release", "PRETTY_NAME=Remote\n");
            let at_dir = match case {
                "etc" => {
                    f.write("etc/os-release", "PRETTY_NAME=Remote\n");
                    "etc"
                }
                "target" => {
                    f.link("etc/os-release", "../remote/os-release");
                    "remote"
                }
                _ => {
                    f.link("usr", "remote");
                    f.link("etc/os-release", "../usr/os-release");
                    "remote"
                }
            };
            let got = host_with_mount(&f, at_dir, fs);
            assert_eq!(
                got,
                (Err(Failure::Definite(reason::UNVERIFIED)), false),
                "{fs} {case}"
            );
        }
    }
}

#[test]
fn os_release_failures_keep_their_reason() {
    let f = FakeRoot::new();
    assert_eq!(
        host_with_mount(&f, "remote", "nfs4").0,
        Err(Failure::Definite(reason::NOT_FOUND))
    );
    f.write("etc/os-release", "PRETTY_NAME=X\n");
    f.deny("etc/os-release");
    assert_eq!(
        host_with_mount(&f, "remote", "nfs4").0,
        Err(Failure::Definite(reason::PERMISSION))
    );
}

#[test]
fn fuseblk_is_listed_but_never_measured() {
    let f = FakeRoot::new();
    f.write(
        "proc/self/mountinfo",
        "1 0 8:1 / / rw - ext4 a rw\n2 1 8:2 / /win rw - fuseblk b rw\n",
    );
    let t = MountTable::read(&f.roots()).unwrap();
    assert!(!t.is_safe(Path::new("/win/x")));
    let list = read_filesystems(&t, at(0), &|p: &Path| {
        assert_eq!(p, Path::new("/"));
        Err(Failure::Definite(reason::IO))
    });
    let got: Vec<_> = list
        .iter()
        .map(|f| (f.mount.as_str(), f.usage.status, f.usage.reason))
        .collect();
    assert_eq!(
        got[1],
        ("/win", Status::Unsupported, Some(reason::UNVERIFIED))
    );
}

fn add_intel_npu(f: &FakeRoot, index: u32, pci_address: &str) {
    let pci = format!("sys/devices/pci0000:00/{pci_address}");
    f.write(
        &format!("{pci}/uevent"),
        &format!("DRIVER=intel_vpu\nPCI_ID=8086:AD1D\nPCI_SLOT_NAME={pci_address}\n"),
    );
    f.write(&format!("{pci}/npu_busy_time_us"), "1000\n");
    f.write(&format!("{pci}/npu_memory_utilization"), "4096\n");
    f.write(&format!("{pci}/power/runtime_status"), "suspended\n");
    f.link(
        &format!("sys/class/accel/accel{index}"),
        format!("../../devices/pci0000:00/{pci_address}/accel/accel{index}"),
    );
    f.link(&format!("{pci}/accel/accel{index}/device"), "../..");
}

fn gpus(f: &FakeRoot) -> Result<Vec<Gpu>, Failure> {
    let t = MountTable::read(&f.roots()).unwrap();
    read_gpus(&f.roots(), at(0), &t, &probe_link)
}

/// 実機と同じく、sysfsの中を相対リンクでたどる構成
fn sysfs_card(f: &FakeRoot) {
    let pci = "sys/devices/pci0000:00/0000:00:02.0";
    f.write(&format!("{pci}/vendor"), "0x1002\n");
    f.write(
        &format!("{pci}/uevent"),
        "DRIVER=amdgpu\nPCI_SLOT_NAME=0000:00:02.0\n",
    );
    f.write(&format!("{pci}/gpu_busy_percent"), "37\n");
    f.link(&format!("{pci}/drm/card1/device"), "../../../0000:00:02.0");
    f.link(
        "sys/class/drm/card1",
        "../../devices/pci0000:00/0000:00:02.0/drm/card1",
    );
}

fn mount(f: &FakeRoot, extra: &[(&str, &str)]) {
    let mut table = MOUNTS.to_string();
    for (n, (dir, fs)) in extra.iter().enumerate() {
        table += &format!(
            "{} 1 0:{} / {} rw - {fs} x rw\n",
            n + 3,
            n + 9,
            f.path(dir).display()
        );
    }
    f.write("proc/self/mountinfo", &table);
}

#[test]
fn gpus_are_read_through_the_links_of_a_sysfs_mount() {
    let f = FakeRoot::new();
    sysfs_card(&f);
    mount(&f, &[("sys", "sysfs")]);
    let g = gpus(&f).unwrap();
    assert_eq!(
        (g[0].name.as_str(), g[0].usage_percent.value),
        ("AMD (amdgpu)", Some(37.0))
    );
    // sysfsを通すのはGPUの収集だけ
    let t = MountTable::read(&f.roots()).unwrap();
    assert!(!t.is_safe(&f.path("sys/class")));
    assert_eq!(
        resolve_local(&f.path("sys/class"), &t, &probe_link),
        Err(Failure::Definite(reason::UNVERIFIED))
    );
}

#[test]
fn gpu_card_and_render_nodes_are_deduplicated_by_device() {
    let f = FakeRoot::new();
    sysfs_card(&f);
    let pci = "sys/devices/pci0000:00/0000:00:02.0";
    f.link(
        &format!("{pci}/drm/renderD128/device"),
        "../../../0000:00:02.0",
    );
    f.link(
        "sys/class/drm/renderD128",
        "../../devices/pci0000:00/0000:00:02.0/drm/renderD128",
    );
    mount(&f, &[("sys", "sysfs")]);
    let gpus = gpus(&f).unwrap();
    assert_eq!(gpus.len(), 1);
    assert_eq!(gpus[0].device_nodes, ["card1", "renderD128"]);
    assert_eq!(gpus[0].pci_address.as_deref(), Some("0000:00:02.0"));
}

#[test]
fn gpu_paths_on_unsafe_mounts_are_never_touched() {
    const PCI: &str = "sys/devices/pci0000:00/0000:00:02.0";
    for fs in ["nfs4", "autofs", "fuseblk", "proc", "mysteryfs"] {
        // drm自体、deviceの実体、個々のファイルのリンク先
        for case in ["drm", "device", "vendor", "gpu_busy_percent"] {
            let f = FakeRoot::new();
            sysfs_card(&f);
            let at_dir = match case {
                "drm" => "sys/class/drm".to_string(),
                "device" => PCI.to_string(),
                file => {
                    f.write(
                        "remote/file",
                        if file == "vendor" { "0x1002" } else { "99" },
                    );
                    f.link(&format!("{PCI}/{file}"), f.path("remote/file"));
                    "remote".to_string()
                }
            };
            mount(&f, &[("sys", "sysfs"), (&at_dir, fs)]);
            let t = MountTable::read(&f.roots()).unwrap();
            let bad = f.path(&at_dir);
            let touched = RefCell::new(Vec::new());
            let got = read_gpus(&f.roots(), at(0), &t, &|p| {
                if p.starts_with(&bad) {
                    touched.borrow_mut().push(p.to_path_buf());
                }
                probe_link(p)
            });
            let unverified = (Status::Unavailable, Some(reason::UNVERIFIED));
            if case == "drm" {
                assert_eq!(
                    got,
                    Err(Failure::Definite(reason::UNVERIFIED)),
                    "{fs} {case}"
                );
            } else {
                let g = &got.unwrap()[0];
                assert_eq!(
                    (g.usage_percent.status, g.usage_percent.reason),
                    unverified,
                    "{fs} {case}"
                );
            }
            assert_eq!(*touched.borrow(), Vec::<PathBuf>::new(), "{fs} {case}");
        }
    }
}

#[test]
fn unreadable_vendor_is_unavailable_not_unsupported() {
    let unsupported = (Status::Unsupported, Some(reason::NOT_SUPPORTED));
    let unavailable = |why| (Status::Unavailable, Some(why));
    for (case, want) in [
        ("missing", unsupported),
        ("other", unsupported),
        ("denied", unavailable(reason::PERMISSION)),
        ("garbage", unavailable(reason::INVALID)),
        ("empty", unavailable(reason::INVALID)),
        ("io", unavailable(reason::IO)),
    ] {
        let f = FakeRoot::new();
        let device = "sys/class/drm/card0/device";
        let vendor = format!("{device}/vendor");
        f.write(&format!("{device}/uevent"), "DRIVER=x\n");
        match case {
            "missing" => {}
            "other" => f.write(&vendor, "0x1af4\n"),
            "garbage" => f.write(&vendor, "amd\n"),
            "empty" => f.write(&vendor, ""),
            "io" => f.write(&format!("{vendor}/dir"), ""),
            _ => {
                f.write(&vendor, "0x1002\n");
                f.deny(&vendor);
            }
        }
        let g = &gpus(&f).unwrap()[0];
        assert_eq!(
            (g.usage_percent.status, g.usage_percent.reason),
            want,
            "{case}"
        );
    }
}

#[test]
fn cpu_without_a_model_name_is_named_by_its_ids() {
    // ARM64の/proc/cpuinfoにはmodel nameが無い
    for (ids, want) in [
        (
            "CPU implementer\t: 0x41\nCPU architecture: 8\nCPU part\t: 0xd0b\n",
            "ARM implementer 0x41 part 0xd0b",
        ),
        ("CPU part\t: 0xd0b\n", "ARM part 0xd0b"),
        ("", "unknown"),
    ] {
        let f = FakeRoot::new();
        f.write("etc/os-release", "PRETTY_NAME=\"Test OS\"\n");
        f.write("proc/sys/kernel/osrelease", "6.1.0\n");
        f.write("proc/sys/kernel/hostname", "box\n");
        f.write(
            "proc/cpuinfo",
            &format!("processor\t: 0\nBogoMIPS\t: 50.00\n{ids}\nprocessor\t: 1\n{ids}"),
        );
        let r = f.roots();
        let t = MountTable::read(&r).unwrap();
        let h = read_host(&r, &t, &probe_link).unwrap();
        assert_eq!((h.cpu_model.as_str(), h.cpu_count), (want, 2), "{ids:?}");
    }
}
