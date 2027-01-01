use std::collections::VecDeque;

const BUCKET_MS: u64 = 10_000;
const MAX_BUCKETS: usize = 600;

/// 10秒ごとの平均。最大600区間。時刻はすべてboot_ms
#[derive(Clone, Debug, Default)]
pub struct Series {
    /// (区間の番号, 合計, 件数)
    buckets: VecDeque<(u64, f64, u32)>,
}

impl Series {
    pub fn push(&mut self, boot_ms: u64, value: f64) {
        let index = boot_ms / BUCKET_MS;
        match self.buckets.back_mut() {
            Some((last, sum, count)) if *last == index => {
                *sum += value;
                *count += 1;
            }
            _ => self.buckets.push_back((index, value, 1)),
        }
        if self.buckets.len() > MAX_BUCKETS {
            self.buckets.pop_front();
        }
    }

    /// 古い順に常にn件。右端が現在の区間で、値の無い区間はNone
    pub fn last(&self, boot_ms: u64, n: usize) -> Vec<Option<f64>> {
        let current = boot_ms / BUCKET_MS;
        let mut out = vec![None; n];
        for &(index, sum, count) in &self.buckets {
            let slot = current
                .checked_sub(index)
                .and_then(|age| usize::try_from(age).ok())
                .and_then(|age| n.checked_sub(age + 1));
            if let Some(slot) = slot {
                out[slot] = Some(sum / f64::from(count));
            }
        }
        out
    }
}

/// memoryは使用率(%)。ほかは単位のままの値
#[derive(Clone, Debug, Default)]
pub struct History {
    pub cpu: Series,
    pub memory: Series,
    /// bytes/s over physical devices; only complete totals are pushed
    pub disk_read: Series,
    pub disk_write: Series,
    pub net_rx: Series,
    pub net_tx: Series,
    /// °C and W
    pub cpu_temperature: Series,
    pub package_power: Series,
}
