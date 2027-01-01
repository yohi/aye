use crate::clock::Stamp;
use serde::Serialize;

/// 観測がこれを超えて空いたら、差分や継続時間を計算し直す
pub const MAX_GAP_MS: u64 = 6_000;
pub const EXPIRE_MS: u64 = 300_000;

pub mod reason {
    pub const TIMEOUT: &str = "timeout";
    pub const INCOMPLETE: &str = "incomplete response";
    pub const INVALID: &str = "invalid data";
    pub const HTTP: &str = "http error";
    pub const REFUSED: &str = "connection refused";
    pub const NOT_FOUND: &str = "not found";
    pub const PERMISSION: &str = "permission denied";
    pub const IO: &str = "i/o error";
    pub const INTERNAL: &str = "internal error";
    pub const EXPIRED: &str = "no recent data";
    pub const NOT_REPORTED: &str = "not reported";
    pub const PARTIAL: &str = "some agents not measured";
    pub const UNVERIFIED: &str = "cannot verify safely";
    pub const NO_GPU: &str = "no GPU detected";
    pub const NO_NPU: &str = "no NPU detected";
    pub const NOT_SUPPORTED: &str = "not supported";
    pub const REMOTE: &str = "remote filesystem";
    pub const UNIX_ONLY: &str = "only unix sockets are supported";
    pub const NOT_OBSERVABLE: &str = "not observable";
    pub const PARTIAL_DEVICES: &str = "some devices not measured";
    pub const POWER_SAVING: &str = "not polled to protect power saving";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Pending,
    Stale,
    Unavailable,
    Unsupported,
    Unknown,
}

/// 理由を&'static strに限り、実行時の値が混ざらないようにする
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Definite(&'static str),
    Transient(&'static str),
    Unsupported(&'static str),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Observed<T> {
    pub value: Option<T>,
    pub status: Status,
    pub source: &'static str,
    /// UNIX時刻(ms)。表示とJSON用
    pub observed_at_ms: Option<u64>,
    #[serde(skip)]
    pub observed_boot_ms: Option<u64>,
    pub reason: Option<&'static str>,
}

impl<T: Clone> Observed<T> {
    pub fn pending(source: &'static str) -> Self {
        Self::empty(Status::Pending, source, None)
    }

    pub fn unknown(source: &'static str, reason: &'static str) -> Self {
        Self::empty(Status::Unknown, source, Some(reason))
    }

    pub fn unsupported(source: &'static str, reason: &'static str) -> Self {
        Self::empty(Status::Unsupported, source, Some(reason))
    }

    pub fn unavailable(source: &'static str, reason: &'static str) -> Self {
        Self::empty(Status::Unavailable, source, Some(reason))
    }

    pub fn ok(value: T, source: &'static str, now: Stamp) -> Self {
        Self::from_result(Ok(value), source, now)
    }

    pub fn from_result(result: Result<T, Failure>, source: &'static str, now: Stamp) -> Self {
        let mut observed = Self::pending(source);
        observed.update(result, now);
        observed
    }

    pub fn update(&mut self, result: Result<T, Failure>, now: Stamp) {
        match result {
            Ok(value) => {
                self.value = Some(value);
                self.status = Status::Ok;
                self.observed_at_ms = Some(now.unix_ms);
                self.observed_boot_ms = Some(now.boot_ms);
                self.reason = None;
            }
            Err(Failure::Definite(reason)) => {
                *self = Self::unavailable(self.source, reason);
            }
            Err(Failure::Unsupported(reason)) => {
                *self = Self::unsupported(self.source, reason);
            }
            Err(Failure::Transient(reason)) => {
                if self.value.is_none() {
                    *self = Self::unavailable(self.source, reason);
                } else {
                    self.reason = Some(reason);
                }
            }
        }
    }

    pub fn aged(&self, now: Stamp, interval_ms: u64) -> Self {
        let mut aged = self.clone();
        let (Status::Ok, Some(observed_boot_ms)) = (self.status, self.observed_boot_ms) else {
            return aged;
        };
        let age_ms = now.boot_ms.saturating_sub(observed_boot_ms);
        if age_ms > EXPIRE_MS {
            aged.value = None;
            aged.status = Status::Unavailable;
        } else if age_ms > interval_ms.saturating_mul(3) {
            aged.status = Status::Stale;
        } else {
            return aged;
        }
        aged.reason = aged.reason.or(Some(reason::EXPIRED));
        aged
    }

    fn empty(status: Status, source: &'static str, reason: Option<&'static str>) -> Self {
        Self {
            value: None,
            status,
            source,
            observed_at_ms: None,
            observed_boot_ms: None,
            reason,
        }
    }
}
