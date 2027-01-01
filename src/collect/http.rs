// src/collect/http.rs
use super::{INVALID, classify};
use crate::{
    clock::Clock,
    model::{Failure, reason},
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    net::{
        AddressFamily, RecvFlags, SendFlags, SocketAddrUnix, SocketFlags, SocketType, connect,
        recv, send, socket_with, sockopt::socket_error,
    },
};
use std::{cmp::Ordering, net::SocketAddr, os::fd::OwnedFd, path::PathBuf, time::Duration};
pub const MAX_HEADER: usize = 16 * 1024;
pub const MAX_BODY: usize = 8 * 1024 * 1024;
/// ヘッダーとchunkの区切りを含めた受信量の上限
const MAX_RESPONSE: usize = MAX_HEADER + MAX_BODY + 1024 * 1024;
const TIMEOUT: Failure = Failure::Transient(reason::TIMEOUT);
const INCOMPLETE: Failure = Failure::Transient(reason::INCOMPLETE);
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Tcp(SocketAddr),
    Unix(PathBuf),
}
/// 送れる要求をこの2つに限る
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    DockerContainers,
    OllamaPs,
}
pub struct Deadline<'a> {
    clock: &'a dyn Clock,
    end_boot_ms: u64,
}
impl<'a> Deadline<'a> {
    pub fn new(clock: &'a dyn Clock, timeout: Duration) -> Self {
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        Self {
            clock,
            end_boot_ms: clock.now().boot_ms.saturating_add(timeout_ms),
        }
    }
    /// 期限を過ぎていればTransient(TIMEOUT)
    pub fn remaining(&self) -> Result<Duration, Failure> {
        match self.end_boot_ms.saturating_sub(self.clock.now().boot_ms) {
            0 => Err(TIMEOUT),
            ms => Ok(Duration::from_millis(ms)),
        }
    }
}
pub fn get(ep: &Endpoint, api: Api, deadline: &Deadline<'_>) -> Result<Vec<u8>, Failure> {
    let path = match api {
        Api::DockerContainers => "/containers/json?all=1",
        Api::OllamaPs => "/api/ps",
    };
    // HTTP/1.0は、途中切断を見分けられない応答を招くため使わない
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    let socket = connect_to(ep, deadline)?;
    send_all(&socket, request.as_bytes(), deadline)?;
    let response = receive_all(&socket, deadline).and_then(|raw| parse_response(&raw));
    // 最後の受信(EOF)や解析が期限後になった応答は、成否を問わず使わない
    deadline.remaining()?;
    response
}
/// 接続が閉じるまでに届いた全バイトから、完全な本文だけを返す
pub fn parse_response(raw: &[u8]) -> Result<Vec<u8>, Failure> {
    let Some(end) = find(raw, b"\r\n\r\n") else {
        return Err(if raw.len() > MAX_HEADER {
            INVALID
        } else {
            INCOMPLETE
        });
    };
    if end + 4 > MAX_HEADER {
        return Err(INVALID);
    }
    let head = std::str::from_utf8(&raw[..end]).map_err(|_| INVALID)?;
    let body = &raw[end + 4..];
    let mut lines = head.split("\r\n");
    check_status(lines.next().unwrap_or_default())?;
    let (mut length, mut chunked) = (None, false);
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(INVALID)?;
        // 名前に空白がある行(折り返しを含む)は、区切りの解釈が割れるため拒む
        if name.is_empty() || name.contains([' ', '\t']) {
            return Err(INVALID);
        }
        let value = value.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(INVALID);
            }
            length = Some(value.parse::<usize>().map_err(|_| INVALID)?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !value.eq_ignore_ascii_case("chunked") {
                return Err(INVALID);
            }
            chunked = true;
        }
    }
    match (length, chunked) {
        (Some(n), false) if n <= MAX_BODY => match body.len().cmp(&n) {
            Ordering::Less => Err(INCOMPLETE),
            Ordering::Equal => Ok(body.to_vec()),
            Ordering::Greater => Err(INVALID),
        },
        (None, true) => decode_chunked(body),
        _ => Err(INVALID),
    }
}

fn failure(e: Errno) -> Failure {
    classify(&e.into())
}

/// 期限内にfdの準備ができるのを待つ
fn wait(fd: &OwnedFd, flags: PollFlags, deadline: &Deadline<'_>) -> Result<(), Failure> {
    loop {
        let timeout = Timespec::try_from(deadline.remaining()?).map_err(|_| INVALID)?;
        match poll(&mut [PollFd::new(fd, flags)], Some(&timeout)) {
            // 時間切れと中断は、残り時間を取り直す
            Ok(0) | Err(Errno::INTR) => {}
            // 待っている間に期限を過ぎていれば使わない。pollの時計はサスペンド中に進まない
            Ok(_) => return deadline.remaining().map(drop),
            Err(e) => return Err(failure(e)),
        }
    }
}

fn connect_to(ep: &Endpoint, deadline: &Deadline<'_>) -> Result<OwnedFd, Failure> {
    deadline.remaining()?;
    let family = match ep {
        Endpoint::Tcp(SocketAddr::V4(_)) => AddressFamily::INET,
        Endpoint::Tcp(SocketAddr::V6(_)) => AddressFamily::INET6,
        Endpoint::Unix(_) => AddressFamily::UNIX,
    };
    let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
    let socket = socket_with(family, SocketType::STREAM, flags, None).map_err(failure)?;
    let result = match ep {
        Endpoint::Tcp(addr) => connect(&socket, addr),
        Endpoint::Unix(path) => {
            let addr = SocketAddrUnix::new(path).map_err(failure)?;
            loop {
                deadline.remaining()?;
                match connect(&socket, &addr) {
                    Err(Errno::INTR) => {}
                    other => break other,
                }
            }
        }
    };
    match result {
        Ok(()) => {}
        // TCPは中断されても接続が進むため、完了を待つ
        Err(Errno::INPROGRESS | Errno::INTR) => {
            wait(&socket, PollFlags::OUT, deadline)?;
            socket_error(&socket).map_err(failure)?.map_err(failure)?;
        }
        // Unixソケットの受付待ちが満杯。完了を待つ手段が無い
        Err(Errno::AGAIN) => return Err(TIMEOUT),
        Err(e) => return Err(failure(e)),
    }
    Ok(socket)
}

fn send_all(socket: &OwnedFd, mut rest: &[u8], deadline: &Deadline<'_>) -> Result<(), Failure> {
    while !rest.is_empty() {
        wait(socket, PollFlags::OUT, deadline)?;
        match send(socket, rest, SendFlags::NOSIGNAL) {
            Ok(n) => rest = &rest[n..],
            Err(Errno::AGAIN | Errno::INTR) => {}
            Err(e) => return Err(failure(e)),
        }
    }
    Ok(())
}

/// 接続が閉じるまで受け取る
fn receive_all(socket: &OwnedFd, deadline: &Deadline<'_>) -> Result<Vec<u8>, Failure> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 8 * 1024];
    let mut in_header = true;
    loop {
        wait(socket, PollFlags::IN, deadline)?;
        match recv(socket, &mut buf[..], RecvFlags::empty()) {
            Ok((0, _)) => return Ok(raw),
            Ok((n, _)) => raw.extend_from_slice(&buf[..n]),
            Err(Errno::AGAIN | Errno::INTR) => continue,
            Err(e) => return Err(failure(e)),
        }
        in_header = in_header && find(&raw, b"\r\n\r\n").is_none();
        if (in_header && raw.len() > MAX_HEADER) || raw.len() > MAX_RESPONSE {
            return Err(INVALID);
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn check_status(line: &str) -> Result<(), Failure> {
    let mut parts = line.splitn(3, ' ');
    let version = parts.next();
    let code = parts.next().unwrap_or_default();
    if !matches!(version, Some("HTTP/1.0" | "HTTP/1.1"))
        || code.len() != 3
        || !code.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(INVALID);
    }
    match code.parse::<u16>().map_err(|_| INVALID)? {
        200 => Ok(()),
        500..=599 => Err(Failure::Transient(reason::HTTP)),
        100..=499 => Err(Failure::Definite(reason::HTTP)),
        _ => Err(INVALID),
    }
}

/// 先頭の1行と、その後ろを返す
fn split_line(data: &[u8]) -> Result<(&[u8], &[u8]), Failure> {
    let end = find(data, b"\r\n").ok_or(INCOMPLETE)?;
    Ok((&data[..end], &data[end + 2..]))
}

/// chunkの拡張とtrailerは読み飛ばす
fn decode_chunked(mut rest: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut body = Vec::new();
    loop {
        let (line, after) = split_line(rest)?;
        let size = line.split(|&b| b == b';').next().unwrap_or_default();
        let size = std::str::from_utf8(size.trim_ascii()).map_err(|_| INVALID)?;
        // from_str_radixは符号を受け付けるため、先に数字だけか確かめる
        if !size.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(INVALID);
        }
        let size = usize::from_str_radix(size, 16).map_err(|_| INVALID)?;
        rest = after;
        if size == 0 {
            break;
        }
        if size > MAX_BODY - body.len() {
            return Err(INVALID);
        }
        let (data, after) = rest.split_at_checked(size).ok_or(INCOMPLETE)?;
        body.extend_from_slice(data);
        rest = after.strip_prefix(b"\r\n").ok_or({
            if b"\r\n".starts_with(after) {
                INCOMPLETE
            } else {
                INVALID
            }
        })?;
    }
    loop {
        let (trailer, after) = split_line(rest)?;
        rest = after;
        if trailer.is_empty() {
            break;
        }
    }
    if rest.is_empty() {
        Ok(body)
    } else {
        Err(INVALID)
    }
}
