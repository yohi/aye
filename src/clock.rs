use rustix::time::{ClockId, clock_gettime};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub boot_ms: u64,
    pub monotonic_ms: u64,
    pub unix_ms: u64,
}

pub trait Clock: Send + Sync {
    fn now(&self) -> Stamp;
}

/// boot_msはrustixのClockId::Boottime、unix_msはClockId::Realtime
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Stamp {
        Stamp {
            boot_ms: millis(ClockId::Boottime),
            monotonic_ms: millis(ClockId::Monotonic),
            unix_ms: millis(ClockId::Realtime),
        }
    }
}

fn millis(id: ClockId) -> u64 {
    let t = clock_gettime(id);
    // 1970年より前に合わせた時計は0とする
    u64::try_from(t.tv_sec).map_or(0, |secs| secs * 1_000 + t.tv_nsec as u64 / 1_000_000)
}
