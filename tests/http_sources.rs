// tests/http_sources.rs
mod support;
use aye::{
    clock::*,
    collect::{docker::*, http::*, ollama::*, storage::MountTable},
    model::*,
};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
use support::*;

fn models(s: &Endpoint, ms: u64) -> Result<Vec<LoadedModel>, Failure> {
    read_loaded_models(
        s,
        &Deadline::new(&SystemClock, Duration::from_millis(ms)),
        at(0),
    )
}
fn tcp(s: &str) -> Endpoint {
    Endpoint::Tcp(s.parse().unwrap())
}

#[test]
fn ollama_models_report_placement_and_missing_fields() {
    let s = Server::tcp(ok_json(
        r#"{"models":[
        {"name":"a","size":100,"size_vram":0,"context_length":4096,"details":{"quantization_level":"F16"}},
        {"name":"b","size":100,"size_vram":100},{"name":"c","size":100,"size_vram":25},{"name":"d"}]}"#,
    ));
    let m = models(&s.endpoint, 1_000).unwrap();
    let p: Vec<_> = m.iter().map(|m| m.placement.value).collect();
    assert_eq!(
        p,
        [
            Some(Placement::Cpu),
            Some(Placement::Gpu),
            Some(Placement::Mixed { gpu_percent: 25 }),
            None
        ]
    );
    assert_eq!(m[0].quantization.value.as_deref(), Some("F16"));
    assert_eq!(
        (m[3].size_bytes.status, m[3].size_bytes.reason),
        (Status::Unavailable, Some(reason::NOT_REPORTED))
    );
    assert!(m.iter().all(|m| m.activity.status == Status::Unknown));
    let r = s.requests();
    assert!(r[0].starts_with("GET /api/ps HTTP/1.1\r\n"));
    assert!(!r[0].to_lowercase().contains("authorization"));
}

#[test]
fn empty_refused_and_malformed_are_distinct() {
    assert_eq!(
        models(&Server::tcp(ok_json(r#"{"models":[]}"#)).endpoint, 1_000),
        Ok(vec![])
    );
    assert_eq!(
        models(&closed_port(), 1_000),
        Err(Failure::Definite(reason::REFUSED))
    );
    for body in ["{}", "{", "[]"] {
        assert_eq!(
            models(&Server::tcp(ok_json(body)).endpoint, 1_000),
            Err(Failure::Definite(reason::INVALID)),
            "{body}"
        );
    }
}

#[test]
fn silent_and_dripping_servers_cannot_extend_the_deadline() {
    let Reply::Bytes(b) = ok_json(r#"{"models":[]}"#) else {
        unreachable!()
    };
    for reply in [Reply::Silent, Reply::Drip(b, Duration::from_millis(50))] {
        let s = Server::tcp(reply);
        let t = Instant::now();
        assert_eq!(
            models(&s.endpoint, 200),
            Err(Failure::Transient(reason::TIMEOUT))
        );
        assert!(t.elapsed() < Duration::from_millis(600));
    }
}

#[test]
fn deadline_is_a_single_budget() {
    let c = FakeClock::default();
    c.set(at(1_000));
    let d = Deadline::new(&c, Duration::from_secs(2));
    c.set(Stamp {
        boot_ms: 2_500,
        monotonic_ms: 2_500,
        unix_ms: 0,
    });
    assert_eq!(d.remaining(), Ok(Duration::from_millis(500)));
    c.set(at(3_000));
    assert_eq!(d.remaining(), Err(Failure::Transient(reason::TIMEOUT)));
    // 期限切れなら接続もしない
    let s = Server::tcp(ok_json(r#"{"models":[]}"#));
    assert_eq!(
        get(&s.endpoint, Api::OllamaPs, &d),
        Err(Failure::Transient(reason::TIMEOUT))
    );
    assert!(s.requests().is_empty());
}

#[test]
fn full_unix_backlog_does_not_block_connect() {
    use rustix::net::*;
    let f = FakeRoot::new();
    let path = f.path("full.sock");
    let addr = SocketAddrUnix::new(&path).unwrap();
    let new = || {
        socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .unwrap()
    };
    let l = new();
    bind(&l, &addr).unwrap();
    listen(&l, 0).unwrap();
    let mut held = vec![];
    loop {
        let c = new();
        if connect(&c, &addr).is_err() {
            break;
        }
        held.push(c);
        assert!(held.len() < 100);
    }
    let t = Instant::now();
    let r = read_container_names(
        &Endpoint::Unix(path),
        &Deadline::new(&SystemClock, Duration::from_millis(200)),
    );
    assert_eq!(r, Err(Failure::Transient(reason::TIMEOUT)));
    assert!(t.elapsed() < Duration::from_millis(600));
}

#[test]
fn accepts_only_complete_unambiguous_messages() {
    let h = "HTTP/1.1 200 OK\r\n";
    let ok = |s: &str| parse_response(format!("{h}{s}").as_bytes());
    assert_eq!(ok("Content-Length: 2\r\n\r\n{}"), Ok(b"{}".to_vec()));
    assert_eq!(
        ok("transfer-encoding: chunked\r\n\r\n1;x=y\r\n{\r\n1\r\n}\r\n0\r\nT: v\r\n\r\n"),
        Ok(b"{}".to_vec())
    );
    for s in [
        "Content-Length: 3\r\n\r\n{}",
        "Transfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n",
        "Content-Le",
    ] {
        assert_eq!(ok(s), Err(Failure::Transient(reason::INCOMPLETE)), "{s:?}");
    }
    for s in [
        "\r\n{}",
        "Content-Length: 1\r\n\r\n{}",
        "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
        "Content-Length: x\r\n\r\n{}",
        "Content-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n",
        "Transfer-Encoding: gzip\r\n\r\n{}",
        "Transfer-Encoding: chunked\r\n\r\nzz\r\n",
        "Content-Length: 8388609\r\n\r\n",
    ] {
        assert_eq!(ok(s), Err(Failure::Definite(reason::INVALID)), "{s:?}");
    }
    let long = format!("X: {}\r\n\r\n", "a".repeat(MAX_HEADER));
    assert_eq!(ok(&long), Err(Failure::Definite(reason::INVALID)));
}

#[test]
fn http_statuses_are_classified_without_following() {
    for (line, want) in [
        ("503 X", Failure::Transient(reason::HTTP)),
        ("404 X", Failure::Definite(reason::HTTP)),
        (
            "302 X\r\nLocation: http://192.0.2.1/",
            Failure::Definite(reason::HTTP),
        ),
    ] {
        assert_eq!(
            parse_response(format!("HTTP/1.1 {line}\r\nContent-Length: 0\r\n\r\n").as_bytes()),
            Err(want)
        );
    }
}

#[test]
fn docker_keeps_only_id_and_name() {
    let f = FakeRoot::new();
    let s = Server::unix(
        f.path("d.sock"),
        ok_json(
            r#"[{"Id":"aaa","Names":["/lab-g"],"Command":"SENTINEL_SECRET"},{"Id":"bbb","Names":[]}]"#,
        ),
    );
    let n = read_container_names(
        &s.endpoint,
        &Deadline::new(&SystemClock, Duration::from_secs(1)),
    )
    .unwrap();
    assert_eq!(
        n.into_iter().collect::<Vec<_>>(),
        [("aaa".to_string(), "lab-g".to_string())]
    );
    assert!(s.requests()[0].starts_with("GET /containers/json?all=1 HTTP/1.1\r\n"));
}

#[test]
fn endpoints_stay_local() {
    for h in [
        None,
        Some("0.0.0.0:9"),
        Some("http://192.0.2.1:1"),
        Some("https://127.0.0.1:1"),
        Some("example.com"),
        Some("127.0.0.1"),
    ] {
        assert_eq!(ollama_endpoint(h), tcp("127.0.0.1:11434"), "{h:?}");
    }
    assert_eq!(ollama_endpoint(Some("localhost:9")), tcp("127.0.0.1:9"));
    assert_eq!(
        ollama_endpoint(Some("http://127.0.0.1:9/")),
        tcp("127.0.0.1:9")
    );
    assert_eq!(ollama_endpoint(Some("[::1]:9")), tcp("[::1]:9"));
}

#[test]
fn docker_candidates_must_be_on_safe_mounts() {
    let f = FakeRoot::new();
    f.write("proc/self/mountinfo", "1 0 8:1 / / rw - ext4 a rw\n2 1 0:9 / /nas rw - nfs4 h:/ rw\n3 1 0:8 / /auto rw - autofs x rw\n");
    let t = MountTable::read(&f.roots()).unwrap();
    let calls = RefCell::new(0);
    let get = |host: Option<&str>, dir: Option<&str>| {
        *calls.borrow_mut() = 0;
        let src = DockerSource {
            docker_host: host.map(Into::into),
            runtime_dir: dir.map(Into::into),
        };
        docker_endpoint(&src, &t, &|p| {
            *calls.borrow_mut() += 1;
            match p.to_str().unwrap() {
                "/var/run" => Ok(Some("/run".into())),
                "/empty/docker.sock" | "/a/none.sock" => Err(std::io::ErrorKind::NotFound.into()),
                _ => Ok(None),
            }
        })
    };
    let unix = |p: &str| Ok(Endpoint::Unix(p.into()));
    assert_eq!(get(Some("unix:///a/b.sock"), Some("/r")), unix("/a/b.sock"));
    assert_eq!(get(None, Some("/r")), unix("/r/docker.sock"));
    assert_eq!(get(None, Some("/empty")), unix("/run/docker.sock"));
    assert_eq!(get(None, None), unix("/run/docker.sock"));
    assert_eq!(
        get(Some("unix:///a/none.sock"), Some("/r")),
        Err(Failure::Definite(reason::NOT_FOUND))
    );
    for (host, dir) in [
        (Some("unix:///nas/d.sock"), None),
        (Some("unix:///auto/d.sock"), None),
        (None, Some("/nas")),
        (None, Some("/auto")),
    ] {
        assert_eq!(
            get(host, dir),
            Err(Failure::Definite(reason::UNVERIFIED)),
            "{host:?} {dir:?}"
        );
        assert_eq!(*calls.borrow(), 0, "{host:?} {dir:?}");
    }
    assert_eq!(
        get(Some("tcp://192.0.2.1:2375"), None),
        Err(Failure::Unsupported(reason::UNIX_ONLY))
    );
    assert_eq!(*calls.borrow(), 0);
}

/// 応答を全部送った後、接続を閉じる直前に時計をclose_atへ進める
fn close_after_full_response(close_at: u64) -> Result<Vec<u8>, Failure> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let ep = Endpoint::Tcp(listener.local_addr().unwrap());
    let clock = std::sync::Arc::new(FakeClock::default());
    let server_clock = clock.clone();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut request = [0u8; 1024];
        assert!(std::io::Read::read(&mut s, &mut request).unwrap() > 0);
        std::io::Write::write_all(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]")
            .unwrap();
        // クライアントが受信を終え、EOFを待ち始めてから進める
        std::thread::sleep(Duration::from_millis(100));
        server_clock.set(at(close_at));
    });
    let got = get(
        &ep,
        Api::OllamaPs,
        &Deadline::new(&*clock, Duration::from_secs(2)),
    );
    server.join().unwrap();
    got
}

#[test]
fn eof_after_the_deadline_is_a_timeout() {
    assert_eq!(close_after_full_response(1_999), Ok(b"[]".to_vec()));
    for late in [2_000, 60_000] {
        assert_eq!(
            close_after_full_response(late),
            Err(Failure::Transient(reason::TIMEOUT)),
            "{late}"
        );
    }
}
