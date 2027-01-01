use crate::{
    collect::agents::{Agent, AgentKind, Project},
    model::MAX_GAP_MS,
};
use serde::Serialize;
use std::{cmp::Reverse, collections::HashMap};

pub(crate) const HIGH_CPU_PERCENT: f64 = 90.0;
pub(crate) const SUSTAINED_MS: u64 = 300_000;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Alert {
    pub kind: AgentKind,
    pub pid: u32,
    pub sustained_cpu: Option<f64>,
    pub cwd_deleted: bool,
}

#[derive(Default)]
pub struct CpuWatch {
    /// (pid, start_ticks) -> 高CPUが始まった時刻
    since: HashMap<(u32, u64), u64>,
    last_boot_ms: Option<u64>,
}

impl CpuWatch {
    /// 新しい計測に成功したときだけ呼ぶ
    pub fn observe(&mut self, agents: &[Agent], boot_ms: u64) {
        if !self.is_fresh(boot_ms) {
            self.since.clear();
        }
        self.since = agents
            .iter()
            .filter(|a| a.cpu_percent.value.is_some_and(|c| c >= HIGH_CPU_PERCENT))
            .map(|a| {
                let key = (a.pid, a.start_ticks);
                (key, self.since.get(&key).copied().unwrap_or(boot_ms))
            })
            .collect();
        self.last_boot_ms = Some(boot_ms);
    }

    /// 走査に失敗したときに呼ぶ
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// How long high CPU has been seen without interruption, up to the last sample
    pub fn sustained_ms(&self, a: &Agent, boot_ms: u64) -> Option<u64> {
        // 続いたと言えるのは、最後に計測した時点まで
        let measured_until = self.last_boot_ms.filter(|_| self.is_fresh(boot_ms))?;
        let since = *self.since.get(&(a.pid, a.start_ticks))?;
        Some(measured_until.saturating_sub(since))
    }

    /// 重い順
    pub fn alerts(&self, agents: &[Agent], boot_ms: u64) -> Vec<Alert> {
        let sustained = |a: &Agent| {
            (self.sustained_ms(a, boot_ms)? >= SUSTAINED_MS)
                .then_some(a.cpu_percent.value)
                .flatten()
        };
        let mut found: Vec<(f64, Alert)> = agents
            .iter()
            .map(|a| {
                let alert = Alert {
                    kind: a.kind,
                    pid: a.pid,
                    sustained_cpu: sustained(a),
                    cwd_deleted: a.container_id.is_none()
                        && a.project.value == Some(Project::Deleted),
                };
                // 並べ替えにだけ使う。未計測は最後にする
                (a.cpu_percent.value.unwrap_or(-1.0), alert)
            })
            .filter(|(_, a)| a.sustained_cpu.is_some() || a.cwd_deleted)
            .collect();
        // 高CPUを含むものが先、その中では両方に該当するものが先
        let rank = |a: &Alert| Reverse((a.sustained_cpu.is_some(), a.cwd_deleted));
        found.sort_by(|(cpu_a, a), (cpu_b, b)| {
            rank(a)
                .cmp(&rank(b))
                .then(cpu_b.total_cmp(cpu_a))
                .then(a.pid.cmp(&b.pid))
        });
        found.into_iter().map(|(_, a)| a).collect()
    }

    fn is_fresh(&self, boot_ms: u64) -> bool {
        self.last_boot_ms
            .is_some_and(|last| boot_ms.saturating_sub(last) <= MAX_GAP_MS)
    }
}
