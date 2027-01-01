use crate::{
    alerts::{Alert, CpuWatch},
    clock::{Clock, Stamp, SystemClock},
    collect::{
        Roots,
        agents::{AgentList, AgentScanner, LinkState},
        docker::{Container, DockerSource, docker_endpoint, read_containers},
        gpu::{Gpu, Npu, NpuSampler, read_gpus, read_npus},
        http::{Deadline, Endpoint},
        observe::{
            cpufreq::{FreqPolicy, FreqSampler},
            disk::{DiskReport, DiskSampler},
            net::{NetReport, NetSampler},
            power::{PowerDomain, PowerSampler, package_power},
            psi::{Pressure, read_pressure},
            sensors::{SensorSampler, Thermal},
        },
        ollama::{LoadedModel, ollama_endpoint, read_loaded_models},
        resources::{
            CpuSampler, CpuTopology, Host, LogicalCpu, Memory, architecture, read_host, read_load,
            read_memory, read_topology, read_uptime,
        },
        storage::{Filesystem, MountStat, MountTable, measure, probe_link, read_mounts},
    },
    history::History,
    model::{Failure, MAX_GAP_MS, Observed, Status, reason},
    notices::{self, Notice, NoticeBook, NoticeState, NoticeTarget},
};
use serde::Serialize;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub schema_version: u32,
    pub taken_at_ms: u64,
    pub host: Observed<Host>,
    #[serde(skip)]
    pub architecture: Observed<String>,
    #[serde(skip)]
    pub topology: Observed<CpuTopology>,
    pub uptime_secs: Observed<f64>,
    pub cpu_percent: Observed<f64>,
    #[serde(skip)]
    pub logical_cpus: Observed<Vec<LogicalCpu>>,
    pub memory: Observed<Memory>,
    pub load: Observed<[f64; 3]>,
    pub filesystems: Observed<Vec<Filesystem>>,
    pub gpus: Observed<Vec<Gpu>>,
    #[serde(skip)]
    pub npus: Observed<Vec<Npu>>,
    // Not part of CLI JSON v1.
    #[serde(skip)]
    pub disks: Observed<DiskReport>,
    #[serde(skip)]
    pub network: Observed<NetReport>,
    #[serde(skip)]
    pub pressure: Pressure,
    #[serde(skip)]
    pub thermal: Observed<Thermal>,
    #[serde(skip)]
    pub power: Observed<Vec<PowerDomain>>,
    #[serde(skip)]
    pub cpufreq: Observed<Vec<FreqPolicy>>,
    pub agents: Observed<AgentList>,
    pub container_names: Observed<BTreeMap<String, String>>,
    pub ollama: Observed<Vec<LoadedModel>>,
    /// 常にUnsupported
    pub cloud_llm: Observed<String>,
    pub alerts: Vec<Alert>,
    /// Running and stopped containers
    #[serde(skip)]
    pub containers: Observed<Vec<Container>>,
    /// More containers exist than are listed
    #[serde(skip)]
    pub containers_truncated: bool,
    /// Local filesystems and tmpfs, with inodes
    #[serde(skip)]
    pub mounts: Observed<Vec<MountStat>>,
    /// More tmpfs mounts exist than are listed
    #[serde(skip)]
    pub mounts_truncated: bool,
    /// Active first, then by severity and target
    #[serde(skip)]
    pub notices: Vec<Notice>,
}

impl Snapshot {
    /// schema_versionは1。cloud_llm以外はPending
    pub fn empty(now: Stamp) -> Self {
        Self {
            schema_version: 1,
            taken_at_ms: now.unix_ms,
            host: Observed::pending("proc"),
            architecture: Observed::pending("uname"),
            topology: Observed::pending("sysfs"),
            uptime_secs: Observed::pending("proc"),
            cpu_percent: Observed::pending("proc"),
            logical_cpus: Observed::pending("proc/stat"),
            memory: Observed::pending("proc"),
            load: Observed::pending("proc"),
            filesystems: Observed::pending("mountinfo"),
            gpus: Observed::pending("sysfs"),
            npus: Observed::pending("sysfs"),
            disks: Observed::pending("proc/diskstats"),
            network: Observed::pending("proc/net/dev"),
            pressure: Pressure::default(),
            thermal: Observed::pending("sysfs/hwmon"),
            power: Observed::pending("sysfs/powercap"),
            cpufreq: Observed::pending("sysfs/cpufreq"),
            agents: Observed::pending("proc"),
            container_names: Observed::pending("docker"),
            ollama: Observed::pending("ollama"),
            cloud_llm: Observed::unsupported("cloud", reason::NOT_SUPPORTED),
            alerts: Vec::new(),
            containers: Observed::pending("docker"),
            containers_truncated: false,
            mounts: Observed::pending("mountinfo"),
            mounts_truncated: false,
            notices: Vec::new(),
        }
    }

    /// 各値にagedを適用し、外側がStaleなら内側のOkもStaleにする。失効した警告も消す
    pub fn aged(&self, now: Stamp, fast_ms: u64, slow_ms: u64) -> Self {
        let agents = aged_with(&self.agents, now, fast_ms, |list, why| {
            for a in &mut list.agents {
                mark_stale(&mut a.cpu_percent, why);
                mark_stale(&mut a.rss_bytes, why);
                mark_stale(&mut a.elapsed_secs, why);
                mark_stale(&mut a.project, why);
                mark_stale(&mut a.working_directory, why);
                mark_stale(&mut a.repository, why);
                mark_stale(&mut a.activity, why);
                a.exe_state = LinkState::Unknown;
                a.workdir_state = LinkState::Unknown;
                for n in &mut a.tree.nodes {
                    mark_stale(&mut n.cpu_percent, why);
                    mark_stale(&mut n.rss_bytes, why);
                    mark_stale(&mut n.elapsed_secs, why);
                }
            }
        });
        let alerts_hold = agents.status == Status::Ok
            && agents
                .observed_boot_ms
                .is_some_and(|at| now.boot_ms.saturating_sub(at) <= MAX_GAP_MS);
        let mounts = aged_with(&self.mounts, now, fast_ms, |list, why| {
            for m in list {
                mark_stale(&mut m.capacity, why);
                mark_stale(&mut m.inodes, why);
            }
        });
        let thermal = aged_with(&self.thermal, now, fast_ms, |thermal, why| {
            for t in &mut thermal.temps {
                mark_stale(&mut t.celsius, why);
            }
            for f in &mut thermal.fans {
                mark_stale(&mut f.rpm, why);
            }
            for g in &mut thermal.gpu_power {
                mark_stale(&mut g.watts, why);
            }
        });
        // A notice whose source is no longer current is not known to hold
        let mut notices = self.notices.clone();
        for n in &mut notices {
            let current = match n.target {
                NoticeTarget::Filesystem { .. } => mounts.status == Status::Ok,
                NoticeTarget::Sensor { .. } => thermal.status == Status::Ok,
                NoticeTarget::Agent { .. } => alerts_hold,
            };
            if !current && n.state == NoticeState::Active {
                n.state = NoticeState::Unknown;
            }
        }
        notices::sort(&mut notices);
        Self {
            mounts,
            thermal,
            notices,
            containers: self.containers.aged(now, slow_ms),
            containers_truncated: self.containers_truncated,
            mounts_truncated: self.mounts_truncated,
            schema_version: self.schema_version,
            taken_at_ms: now.unix_ms,
            host: self.host.aged(now, fast_ms),
            architecture: self.architecture.clone(),
            topology: self.topology.aged(now, slow_ms),
            uptime_secs: self.uptime_secs.aged(now, fast_ms),
            cpu_percent: self.cpu_percent.aged(now, fast_ms),
            logical_cpus: aged_with(&self.logical_cpus, now, fast_ms, |cores, why| {
                for core in cores {
                    mark_stale(&mut core.usage, why);
                }
            }),
            memory: self.memory.aged(now, fast_ms),
            load: self.load.aged(now, fast_ms),
            filesystems: aged_with(&self.filesystems, now, fast_ms, |list, why| {
                for f in list {
                    mark_stale(&mut f.usage, why);
                }
            }),
            gpus: aged_with(&self.gpus, now, fast_ms, |list, why| {
                for g in list {
                    mark_stale(&mut g.usage_percent, why);
                    mark_stale(&mut g.dedicated_memory_used, why);
                    mark_stale(&mut g.dedicated_memory_total, why);
                    mark_stale(&mut g.shared_memory_used, why);
                    mark_stale(&mut g.shared_memory_total, why);
                    mark_stale(&mut g.runtime_power_state, why);
                }
            }),
            npus: aged_with(&self.npus, now, fast_ms, |list, why| {
                for npu in list {
                    mark_stale(&mut npu.usage_percent, why);
                    mark_stale(&mut npu.memory_bytes, why);
                    mark_stale(&mut npu.runtime_power_state, why);
                }
            }),
            disks: aged_with(&self.disks, now, fast_ms, |report, why| {
                mark_stale(&mut report.total, why);
                for d in &mut report.devices {
                    mark_stale(&mut d.rates, why);
                    mark_stale(&mut d.busy_percent, why);
                }
            }),
            network: aged_with(&self.network, now, fast_ms, |report, why| {
                mark_stale(&mut report.physical, why);
                mark_stale(&mut report.virtual_total, why);
                for i in &mut report.interfaces {
                    mark_stale(&mut i.rates, why);
                }
            }),
            pressure: Pressure {
                cpu: self.pressure.cpu.aged(now, fast_ms),
                memory: self.pressure.memory.aged(now, fast_ms),
                io: self.pressure.io.aged(now, fast_ms),
            },
            power: aged_with(&self.power, now, fast_ms, |domains, why| {
                for d in domains {
                    mark_stale(&mut d.watts, why);
                }
            }),
            cpufreq: aged_with(&self.cpufreq, now, fast_ms, |policies, why| {
                for p in policies {
                    mark_stale(&mut p.current_khz, why);
                }
            }),
            agents,
            container_names: self.container_names.aged(now, slow_ms),
            ollama: aged_with(&self.ollama, now, slow_ms, |list, why| {
                for m in list {
                    mark_stale(&mut m.quantization, why);
                    mark_stale(&mut m.context_length, why);
                    mark_stale(&mut m.size_bytes, why);
                    mark_stale(&mut m.vram_bytes, why);
                    mark_stale(&mut m.placement, why);
                    mark_stale(&mut m.expires_at, why);
                    mark_stale(&mut m.activity, why);
                }
            }),
            cloud_llm: self.cloud_llm.clone(),
            alerts: if alerts_hold {
                self.alerts.clone()
            } else {
                Vec::new()
            },
        }
    }
}

type Reason = Option<&'static str>;

/// agedを適用し、Staleになったら内側の値にもmarkで伝える
fn aged_with<T: Clone>(
    outer: &Observed<T>,
    now: Stamp,
    interval_ms: u64,
    mark: impl FnOnce(&mut T, Reason),
) -> Observed<T> {
    let mut aged = outer.aged(now, interval_ms);
    if aged.status == Status::Stale
        && let Some(value) = &mut aged.value
    {
        mark(value, aged.reason);
    }
    aged
}

fn mark_stale<T>(inner: &mut Observed<T>, why: Reason) {
    if inner.status == Status::Ok {
        inner.status = Status::Stale;
        inner.reason = why;
    }
}

#[derive(Clone)]
pub struct Config {
    pub roots: Roots,
    pub docker: DockerSource,
    pub ollama: Endpoint,
    pub fast: Duration,
    pub slow: Duration,
    pub http_timeout: Duration,
    pub clock: Arc<dyn Clock>,
}

impl Config {
    pub fn from_env() -> Self {
        // 空の値は未設定とみなす。UTF-8でない値は、既定の接続先に置き換えず失敗させる
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(|v| v.to_string_lossy().into_owned())
        };
        Self {
            roots: Roots::system(),
            docker: DockerSource {
                docker_host: var("DOCKER_HOST"),
                runtime_dir: var("XDG_RUNTIME_DIR"),
            },
            ollama: ollama_endpoint(var("OLLAMA_HOST").as_deref()),
            fast: Duration::from_secs(2),
            slow: Duration::from_secs(10),
            http_timeout: Duration::from_secs(2),
            clock: Arc::new(SystemClock),
        }
    }
}

const RESOURCES: &str = "resources";
const STORAGE: &str = "storage";
const AGENTS: &str = "agents";
const DOCKER: &str = "docker";
const OLLAMA: &str = "ollama";
const OBSERVATION: &str = "observation";
/// 最初の表示に必要な周期の数。CPU使用率は2回の計測で決まる
const READY: [(&str, u32); 6] = [
    (RESOURCES, 2),
    (STORAGE, 1),
    (AGENTS, 2),
    (DOCKER, 1),
    (OLLAMA, 1),
    (OBSERVATION, 2),
];

pub struct Store {
    config: Config,
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    snapshot: Snapshot,
    history: History,
    cycles: BTreeMap<&'static str, u32>,
    notices: NoticeBook,
}

impl Store {
    pub fn start(config: Config) -> Arc<Store> {
        let store = Arc::new(Store {
            state: Mutex::new(State {
                snapshot: Snapshot::empty(config.clock.now()),
                history: History::default(),
                cycles: BTreeMap::new(),
                notices: NoticeBook::default(),
            }),
            changed: Condvar::new(),
            config,
        });
        let (fast, slow) = (store.config.fast, store.config.slow);
        store.spawn(
            RESOURCES,
            fast,
            ResourceContext::default(),
            Collector::RESOURCES,
        );
        store.spawn(STORAGE, fast, (), Collector::STORAGE);
        store.spawn(
            OBSERVATION,
            fast,
            ObserveContext::default(),
            Collector::OBSERVATION,
        );
        let scanner = AgentScanner::new(store.config.roots.clone());
        let watch = CpuWatch::default();
        store.spawn(AGENTS, fast, (scanner, watch), Collector::AGENTS);
        store.spawn(DOCKER, slow, (), Collector::DOCKER);
        store.spawn(OLLAMA, slow, (), Collector::OLLAMA);
        store
    }

    pub fn now(&self) -> Stamp {
        self.config.clock.now()
    }

    pub fn snapshot(&self) -> Snapshot {
        let now = self.now();
        let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        let (fast, slow) = (ms(self.config.fast), ms(self.config.slow));
        self.lock().snapshot.aged(now, fast, slow)
    }

    pub fn history(&self) -> History {
        self.lock().history.clone()
    }

    /// resourcesとagentsが2周、他が1周するか、期限が来るまで待つ
    pub fn wait_ready(&self, timeout: Duration) {
        let deadline = Deadline::new(&*self.config.clock, timeout);
        let mut state = self.lock();
        while READY
            .iter()
            .any(|(name, need)| state.cycles.get(name).is_none_or(|done| done < need))
        {
            let Ok(left) = deadline.remaining() else {
                return;
            };
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// 1つの収集元がpanicしても、他の値は読めるようにする
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn spawn<C: Send + 'static>(
        self: &Arc<Self>,
        name: &'static str,
        interval: Duration,
        context: C,
        collector: Collector<C>,
    ) {
        let (store, config) = (Arc::downgrade(self), self.config.clone());
        std::thread::Builder::new()
            .name(format!("aye-{name}"))
            .spawn(move || {
                let context = RefCell::new(context);
                while store.strong_count() > 0 {
                    run_guarded(
                        || {
                            let mut context = context.borrow_mut();
                            let update = (collector.collect)(&mut context, &config);
                            publish(&store, update);
                        },
                        || {
                            let mut context = context.borrow_mut();
                            publish(&store, (collector.panicked)(&mut context));
                        },
                    );
                    if let Some(store) = store.upgrade() {
                        *store.lock().cycles.entry(name).or_default() += 1;
                        store.changed.notify_all();
                    }
                    std::thread::sleep(interval);
                }
            })
            .expect("failed to start a collector thread");
    }
}

fn publish(store: &Weak<Store>, update: Update<'_>) {
    if let Some(store) = store.upgrade() {
        update(&mut store.lock());
    }
}

/// 収集した結果の反映。これを呼ぶ間だけロックを持つ
type Update<'a> = Box<dyn FnOnce(&mut State) + 'a>;

/// Cは周期をまたいで持ち越す値
struct Collector<C> {
    collect: for<'a> fn(&'a mut C, &Config) -> Update<'a>,
    /// collectがpanicしたときに、担当する値をすべて失敗にする
    panicked: for<'a> fn(&'a mut C) -> Update<'a>,
}

/// 明確な失敗。値も時刻も残らない
fn fail<T: Clone>(target: &mut Observed<T>) {
    target.update(Err(Failure::Definite(reason::INTERNAL)), Stamp::default());
}

fn update_resource_cpu(
    snapshot: &mut Snapshot,
    cores: Result<Vec<LogicalCpu>, Failure>,
    topology: Option<Result<CpuTopology, Failure>>,
    now: Stamp,
) {
    snapshot.logical_cpus.update(cores, now);
    if let Some(result) = topology {
        snapshot.topology.update(result, now);
    }
}

#[derive(Default)]
struct ResourceContext {
    cpu: CpuSampler,
    topology_sample: Option<(Vec<u32>, Stamp)>,
    architecture_sampled: bool,
    npu_sampler: NpuSampler,
}

impl Collector<ResourceContext> {
    const RESOURCES: Self = Self {
        collect: |context, config| {
            let (roots, now) = (&config.roots, config.clock.now());
            let (cpu, cores) = context.cpu.sample(roots, now);
            let arch =
                (!std::mem::replace(&mut context.architecture_sampled, true)).then(architecture);
            let memory = read_memory(roots);
            let load = read_load(roots);
            let uptime = read_uptime(roots);
            let mounts = MountTable::read(roots);
            let mounts = mounts.as_ref().map_err(|e| *e);
            let topology = match &cores {
                Ok(cores) => {
                    let ids = cores.iter().map(|c| c.id).collect::<Vec<_>>();
                    let refresh = context
                        .topology_sample
                        .as_ref()
                        .is_none_or(|(previous, at)| {
                            *previous != ids
                                || u128::from(now.boot_ms.saturating_sub(at.boot_ms))
                                    >= config.slow.as_millis()
                        });
                    refresh.then(|| {
                        let result = mounts.and_then(|mounts| read_topology(roots, mounts, &ids));
                        if result.is_ok() {
                            context.topology_sample = Some((ids, now));
                        }
                        result
                    })
                }
                Err(e) => {
                    context.topology_sample = None;
                    Some(Err(*e))
                }
            };
            let host = mounts.and_then(|mounts| read_host(roots, mounts, &probe_link));
            let gpus = mounts.and_then(|mounts| read_gpus(roots, now, mounts, &probe_link));
            let npus = mounts.and_then(|mounts| {
                read_npus(
                    roots,
                    now,
                    &mut || config.clock.now(),
                    mounts,
                    &probe_link,
                    &mut context.npu_sampler,
                )
            });
            Box::new(move |state| {
                let (s, h) = (&mut state.snapshot, &mut state.history);
                if let Ok(Some(percent)) = cpu {
                    h.cpu.push(now.boot_ms, percent);
                }
                if let Ok(m) = &memory
                    && m.total > 0
                {
                    let percent = m.used as f64 / m.total as f64 * 100.0;
                    h.memory.push(now.boot_ms, percent);
                }
                match cpu {
                    Ok(Some(percent)) => s.cpu_percent.update(Ok(percent), now),
                    // 差分を取り直している間は、前の値を残さない
                    Ok(None) => s.cpu_percent = Observed::pending(s.cpu_percent.source),
                    Err(e) => s.cpu_percent.update(Err(e), now),
                }
                update_resource_cpu(s, cores, topology, now);
                if let Some(result) = arch {
                    s.architecture.update(result, now);
                }
                s.memory.update(memory, now);
                s.load.update(load, now);
                s.uptime_secs.update(uptime, now);
                s.host.update(host, now);
                s.gpus.update(gpus, now);
                s.npus.update(npus, now);
            })
        },
        panicked: |context| {
            *context = ResourceContext::default();
            Box::new(|state| {
                let s = &mut state.snapshot;
                fail(&mut s.cpu_percent);
                fail(&mut s.logical_cpus);
                fail(&mut s.topology);
                fail(&mut s.architecture);
                fail(&mut s.memory);
                fail(&mut s.load);
                fail(&mut s.uptime_secs);
                fail(&mut s.host);
                fail(&mut s.gpus);
                fail(&mut s.npus);
            })
        },
    };
}

impl Collector<(AgentScanner, CpuWatch)> {
    const AGENTS: Self = Self {
        collect: |(scanner, watch), config| {
            let now = config.clock.now();
            let result = scanner.scan(now);
            match &result {
                Ok(list) => watch.observe(&list.agents, now.boot_ms),
                Err(_) => watch.reset(),
            }
            Box::new(move |state| {
                let s = &mut state.snapshot;
                s.agents.update(result, now);
                // 一時的な失敗では、残っている前回の一覧から作り直す
                let agents = s.agents.value.as_ref().map_or(&[][..], |l| &l.agents);
                s.alerts = watch.alerts(agents, now.boot_ms);
                state.notices.agents(&s.agents, watch, now);
                s.notices = state.notices.list();
            })
        },
        panicked: |(_, watch)| {
            watch.reset();
            Box::new(|state| {
                let s = &mut state.snapshot;
                fail(&mut s.agents);
                s.alerts.clear();
                state
                    .notices
                    .agents(&s.agents, &CpuWatch::default(), Stamp::default());
                s.notices = state.notices.list();
            })
        },
    };
}

#[derive(Default)]
struct ObserveContext {
    disk: DiskSampler,
    net: NetSampler,
    sensors: SensorSampler,
    power: PowerSampler,
    frequency: FreqSampler,
}

impl Collector<ObserveContext> {
    const OBSERVATION: Self = Self {
        collect: |context, config| {
            let (roots, clock) = (&config.roots, &config.clock);
            let mounts = MountTable::read(roots);
            let mounts = mounts.as_ref().map_err(|e| *e);
            // Each source is stamped where it is read; rates use that time.
            let disk_at = clock.now();
            let disks = context
                .disk
                .sample(roots, mounts.ok(), &probe_link, disk_at);
            let net_at = clock.now();
            let network = context.net.sample(roots, mounts.ok(), &probe_link, net_at);
            let pressure = read_pressure(roots, clock.now());
            let power_at = clock.now();
            let power = mounts.and_then(|m| context.power.sample(roots, m, &probe_link, power_at));
            let thermal_at = clock.now();
            let thermal =
                mounts.and_then(|m| context.sensors.sample(roots, m, &probe_link, thermal_at));
            let frequency_at = clock.now();
            let cpufreq = mounts.and_then(|m| {
                context
                    .frequency
                    .sample(roots, m, &probe_link, frequency_at)
            });
            Box::new(move |state| {
                let (s, h) = (&mut state.snapshot, &mut state.history);
                if let Some(total) = disks.as_ref().ok().and_then(|d| d.total.value) {
                    h.disk_read.push(disk_at.boot_ms, total.read_bps);
                    h.disk_write.push(disk_at.boot_ms, total.write_bps);
                }
                if let Some(total) = network.as_ref().ok().and_then(|n| n.physical.value) {
                    h.net_rx.push(net_at.boot_ms, total.rx_bps);
                    h.net_tx.push(net_at.boot_ms, total.tx_bps);
                }
                if let Some(celsius) = thermal
                    .as_ref()
                    .ok()
                    .and_then(|t| t.cpu_temperature().value)
                {
                    h.cpu_temperature.push(thermal_at.boot_ms, celsius);
                }
                if let Some(watts) = power.as_ref().ok().and_then(|p| package_power(p).value) {
                    h.package_power.push(power_at.boot_ms, watts);
                }
                s.disks.update(disks, disk_at);
                s.network.update(network, net_at);
                s.pressure = pressure;
                s.thermal.update(thermal, thermal_at);
                state.notices.thermal(&s.thermal, thermal_at);
                s.notices = state.notices.list();
                s.power.update(power, power_at);
                s.cpufreq.update(cpufreq, frequency_at);
            })
        },
        panicked: |context| {
            *context = ObserveContext::default();
            Box::new(|state| {
                let s = &mut state.snapshot;
                fail(&mut s.disks);
                fail(&mut s.network);
                fail(&mut s.pressure.cpu);
                fail(&mut s.pressure.memory);
                fail(&mut s.pressure.io);
                fail(&mut s.thermal);
                fail(&mut s.power);
                fail(&mut s.cpufreq);
                state.notices.thermal(&s.thermal, Stamp::default());
                s.notices = state.notices.list();
            })
        },
    };
}

impl Collector<()> {
    const STORAGE: Self = Self {
        collect: |_, config| {
            let now = config.clock.now();
            let result = MountTable::read(&config.roots).map(|t| read_mounts(&t, now, &measure));
            Box::new(move |state| {
                let s = &mut state.snapshot;
                let (filesystems, mounts, present) = match result {
                    Ok(scan) => {
                        s.mounts_truncated = scan.truncated;
                        (Ok(scan.filesystems), Ok(scan.mounts), scan.present)
                    }
                    Err(e) => (Err(e), Err(e), Default::default()),
                };
                s.filesystems.update(filesystems, now);
                s.mounts.update(mounts, now);
                state.notices.storage(&s.mounts, &present, now);
                s.notices = state.notices.list();
            })
        },
        panicked: |_| {
            Box::new(|state| {
                let s = &mut state.snapshot;
                fail(&mut s.filesystems);
                fail(&mut s.mounts);
                state
                    .notices
                    .storage(&s.mounts, &Default::default(), Stamp::default());
                s.notices = state.notices.list();
            })
        },
    };

    const DOCKER: Self = Self {
        collect: |_, config| {
            let now = config.clock.now();
            // 後から起動したDockerにも追従できるよう、毎回接続先から決め直す
            let result = MountTable::read(&config.roots)
                .and_then(|mounts| docker_endpoint(&config.docker, &mounts, &probe_link))
                .and_then(|endpoint| {
                    let deadline = Deadline::new(&*config.clock, config.http_timeout);
                    read_containers(&endpoint, &deadline)
                });
            Box::new(move |state| {
                let s = &mut state.snapshot;
                let (containers, names) = match result {
                    Ok(list) => {
                        s.containers_truncated = list.truncated;
                        (Ok(list.containers), Ok(list.names))
                    }
                    Err(e) => (Err(e), Err(e)),
                };
                s.containers.update(containers, now);
                s.container_names.update(names, now);
            })
        },
        panicked: |_| {
            Box::new(|state| {
                fail(&mut state.snapshot.containers);
                fail(&mut state.snapshot.container_names);
            })
        },
    };

    const OLLAMA: Self = Self {
        collect: |_, config| {
            let now = config.clock.now();
            let deadline = Deadline::new(&*config.clock, config.http_timeout);
            let result = read_loaded_models(&config.ollama, &deadline, now);
            Box::new(move |state| state.snapshot.ollama.update(result, now))
        },
        panicked: |_| Box::new(|state| fail(&mut state.snapshot.ollama)),
    };
}

/// fがpanicしたらon_panicを呼んでfalseを返す
pub fn run_guarded(f: impl FnOnce(), on_panic: impl FnOnce()) -> bool {
    let finished = catch_unwind(AssertUnwindSafe(f)).is_ok();
    if !finished {
        on_panic();
    }
    finished
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::resources::{CpuUsage, LogicalCpu};
    use std::{fs, sync::Mutex};

    struct TestClock(Mutex<Stamp>);

    impl Clock for TestClock {
        fn now(&self) -> Stamp {
            *self.0.lock().unwrap()
        }
    }

    #[test]
    fn resource_collection_retries_topology_after_a_failed_sample() {
        let temp = tempfile::tempdir().unwrap();
        let proc = temp.path().join("proc");
        let sys = temp.path().join("sys");
        let etc = temp.path().join("etc");
        fs::create_dir_all(proc.join("self")).unwrap();
        fs::create_dir_all(&sys).unwrap();
        fs::create_dir_all(&etc).unwrap();
        fs::write(
            proc.join("self/mountinfo"),
            format!(
                "1 0 8:1 / / rw - ext4 /dev/root rw\n2 1 0:2 / {} rw - sysfs sysfs rw\n",
                sys.display()
            ),
        )
        .unwrap();
        fs::write(
            proc.join("stat"),
            "cpu 1 0 0 1 0 0 0 0\ncpu0 1 0 0 1 0 0 0 0\n",
        )
        .unwrap();
        let now = Stamp {
            boot_ms: 100,
            monotonic_ms: 100,
            unix_ms: 1_000,
        };
        let clock = Arc::new(TestClock(Mutex::new(now)));
        let config = Config {
            roots: Roots {
                proc,
                sys: sys.clone(),
                etc,
                home: None,
            },
            docker: DockerSource {
                docker_host: None,
                runtime_dir: None,
            },
            ollama: Endpoint::Tcp("127.0.0.1:1".parse().unwrap()),
            fast: Duration::from_millis(10),
            slow: Duration::from_secs(60),
            http_timeout: Duration::from_millis(10),
            clock,
        };
        let mut context = ResourceContext::default();
        let mut state = State {
            snapshot: Snapshot::empty(now),
            history: History::default(),
            cycles: BTreeMap::new(),
            notices: NoticeBook::default(),
        };

        (Collector::RESOURCES.collect)(&mut context, &config)(&mut state);
        assert_eq!(state.snapshot.topology.status, Status::Unavailable);

        let topology = sys.join("devices/system/cpu/cpu0/topology");
        fs::create_dir_all(&topology).unwrap();
        fs::write(topology.join("core_cpus_list"), "0\n").unwrap();
        fs::write(topology.join("physical_package_id"), "0\n").unwrap();

        (Collector::RESOURCES.collect)(&mut context, &config)(&mut state);
        assert_eq!(state.snapshot.topology.status, Status::Ok);
    }

    #[test]
    fn transient_logical_cpu_failure_keeps_the_previous_observation() {
        let now = Stamp {
            boot_ms: 100,
            monotonic_ms: 100,
            unix_ms: 1_000,
        };
        let previous_at = Stamp {
            boot_ms: 90,
            monotonic_ms: 90,
            unix_ms: 990,
        };
        let core = LogicalCpu {
            id: 0,
            usage: Observed::ok(
                CpuUsage {
                    busy: 1.0,
                    user: 1.0,
                    system: 0.0,
                    idle: 99.0,
                    iowait: 0.0,
                },
                "proc/stat",
                previous_at,
            ),
        };
        let mut snapshot = Snapshot::empty(previous_at);
        snapshot.logical_cpus = Observed::ok(vec![core], "proc/stat", previous_at);

        update_resource_cpu(
            &mut snapshot,
            Err(Failure::Transient(reason::TIMEOUT)),
            None,
            now,
        );

        assert_eq!(snapshot.logical_cpus.status, Status::Ok);
        assert_eq!(
            snapshot.logical_cpus.observed_boot_ms,
            Some(previous_at.boot_ms)
        );
        assert_eq!(snapshot.logical_cpus.reason, Some(reason::TIMEOUT));
        assert_eq!(snapshot.logical_cpus.value.as_ref().unwrap()[0].id, 0);
    }
}

#[cfg(test)]
mod observation_tests {
    use super::*;
    use std::{fs, sync::Mutex};

    /// Every read of the clock is 10 ms after the one before.
    struct SteppingClock(Mutex<u64>);

    impl Clock for SteppingClock {
        fn now(&self) -> Stamp {
            let mut ms = self.0.lock().unwrap();
            *ms += 10;
            Stamp {
                boot_ms: *ms,
                monotonic_ms: *ms,
                unix_ms: *ms,
            }
        }
    }

    #[test]
    fn each_source_is_published_with_the_time_it_was_read() {
        let temp = tempfile::tempdir().unwrap();
        let proc = temp.path().join("proc");
        fs::create_dir_all(proc.join("self")).unwrap();
        fs::create_dir_all(proc.join("net")).unwrap();
        fs::write(
            proc.join("self/mountinfo"),
            "1 0 8:1 / / rw - ext4 /dev/root rw\n",
        )
        .unwrap();
        let line = "eth0: 1 1 0 0 0 0 0 0 1 1 0 0 0 0 0 0\n";
        fs::write(proc.join("net/dev"), format!("head\nhead\n{line}")).unwrap();
        let config = Config {
            roots: Roots {
                proc,
                sys: temp.path().join("sys"),
                etc: temp.path().join("etc"),
                home: None,
            },
            docker: DockerSource {
                docker_host: None,
                runtime_dir: None,
            },
            ollama: Endpoint::Tcp("127.0.0.1:1".parse().unwrap()),
            fast: Duration::from_secs(2),
            slow: Duration::from_secs(10),
            http_timeout: Duration::from_millis(10),
            clock: Arc::new(SteppingClock(Mutex::new(0))),
        };
        let mut context = ObserveContext::default();
        let mut state = State {
            snapshot: Snapshot::empty(Stamp::default()),
            history: History::default(),
            cycles: BTreeMap::new(),
            notices: NoticeBook::default(),
        };
        (Collector::OBSERVATION.collect)(&mut context, &config)(&mut state);
        (Collector::OBSERVATION.collect)(&mut context, &config)(&mut state);
        let network = state.snapshot.network;
        let rates = &network.value.as_ref().unwrap().interfaces[0].rates;
        assert_eq!(network.observed_boot_ms, rates.observed_boot_ms);
    }
}
