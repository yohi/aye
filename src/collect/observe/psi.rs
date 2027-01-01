use super::{ATTRIBUTE_LIMIT, read_small};
use crate::{
    clock::Stamp,
    collect::{INVALID, Roots},
    model::{Failure, Observed, reason},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PsiLine {
    /// Share of time stalled over the last 10 / 60 / 300 seconds, in percent
    pub avg10: f64,
    pub avg60: f64,
    pub avg300: f64,
    pub total_us: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Psi {
    /// At least one task was stalled
    pub some: PsiLine,
    /// All non-idle tasks were stalled. Undefined for CPU system-wide.
    pub full: Option<PsiLine>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pressure {
    pub cpu: Observed<Psi>,
    pub memory: Observed<Psi>,
    pub io: Observed<Psi>,
}

impl Default for Pressure {
    fn default() -> Self {
        Self {
            cpu: Observed::pending("proc/pressure"),
            memory: Observed::pending("proc/pressure"),
            io: Observed::pending("proc/pressure"),
        }
    }
}

/// Reads only. No trigger is registered and nothing is enabled.
pub fn read_pressure(r: &Roots, now: Stamp) -> Pressure {
    let read = |resource: &str| {
        let result = read_small(&r.proc.join("pressure").join(resource), ATTRIBUTE_LIMIT)
            .map_err(|e| match e {
                // no PSI in the kernel, or booted with psi=0 (EOPNOTSUPP)
                Failure::Definite(reason::NOT_FOUND | reason::IO) => {
                    Failure::Unsupported(reason::NOT_SUPPORTED)
                }
                other => other,
            })
            .and_then(|text| parse(&text))
            .map(|mut psi| {
                if resource == "cpu" {
                    psi.full = None;
                }
                psi
            });
        Observed::from_result(result, "proc/pressure", now)
    };
    Pressure {
        cpu: read("cpu"),
        memory: read("memory"),
        io: read("io"),
    }
}

fn parse(text: &str) -> Result<Psi, Failure> {
    let (mut some, mut full) = (None, None);
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let slot = match fields.next() {
            Some("some") => &mut some,
            Some("full") => &mut full,
            _ => return Err(INVALID),
        };
        let mut value = |key: &str| {
            fields
                .next()
                .and_then(|f| f.strip_prefix(key)?.strip_prefix('='))
                .ok_or(INVALID)
        };
        let percent = |text: &str| {
            text.parse::<f64>()
                .ok()
                .filter(|v| (0.0..=100.0).contains(v))
                .ok_or(INVALID)
        };
        *slot = Some(PsiLine {
            avg10: percent(value("avg10")?)?,
            avg60: percent(value("avg60")?)?,
            avg300: percent(value("avg300")?)?,
            total_us: value("total")?.parse().map_err(|_| INVALID)?,
        });
    }
    Ok(Psi {
        some: some.ok_or(INVALID)?,
        full,
    })
}
