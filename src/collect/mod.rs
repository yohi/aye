pub mod agents;
pub mod docker;
pub mod gpu;
pub mod http;
pub mod observe;
pub mod ollama;
pub mod repository;
pub mod resources;
pub mod storage;

use crate::model::{Failure, reason};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Roots {
    pub proc: PathBuf,
    pub sys: PathBuf,
    pub etc: PathBuf,
    pub home: Option<PathBuf>,
}

impl Roots {
    pub fn system() -> Self {
        Self {
            proc: "/proc".into(),
            sys: "/sys".into(),
            etc: "/etc".into(),
            home: std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(PathBuf::from),
        }
    }
}

pub fn classify(e: &std::io::Error) -> Failure {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::TimedOut | K::WouldBlock | K::Interrupted => Failure::Transient(reason::TIMEOUT),
        K::ConnectionReset | K::BrokenPipe | K::UnexpectedEof => {
            Failure::Transient(reason::INCOMPLETE)
        }
        K::NotFound => Failure::Definite(reason::NOT_FOUND),
        K::PermissionDenied => Failure::Definite(reason::PERMISSION),
        K::ConnectionRefused => Failure::Definite(reason::REFUSED),
        // ENODEV: the attribute exists but nothing answers it
        _ if e.raw_os_error() == Some(19) => Failure::Definite(reason::NOT_REPORTED),
        _ => Failure::Definite(reason::IO),
    }
}

const INVALID: Failure = Failure::Definite(reason::INVALID);

fn read_text(path: &Path) -> Result<String, Failure> {
    let bytes = std::fs::read(path).map_err(|e| classify(&e))?;
    String::from_utf8(bytes).map_err(|_| INVALID)
}

/// limitを超える内容は、途中まで使わずに不正とする
fn read_small(path: &Path, limit: usize) -> Result<String, Failure> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|error| classify(&error))?;
    // procfs builds its text per read call, so start large enough for one call.
    let mut bytes = Vec::with_capacity(limit.min(8192));
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| classify(&error))?;
    if bytes.len() > limit {
        return Err(INVALID);
    }
    String::from_utf8(bytes).map_err(|_| INVALID)
}
