use aye::{clock::*, model::*};

fn at(boot_ms: u64) -> Stamp {
    Stamp {
        boot_ms,
        monotonic_ms: boot_ms,
        unix_ms: 1_000_000,
    }
}

#[test]
fn transient_failure_keeps_value_until_it_ages_out() {
    let mut o = Observed::ok(7, "ollama", at(0));
    o.update(Err(Failure::Transient(reason::TIMEOUT)), at(10_000));
    assert_eq!((o.value, o.reason), (Some(7), Some("timeout")));
    assert_eq!(o.aged(at(30_000), 10_000).status, Status::Ok);
    let s = o.aged(at(30_001), 10_000);
    assert_eq!((s.status, s.value), (Status::Stale, Some(7)));
    assert_eq!(o.aged(at(300_000), 10_000).status, Status::Stale);
    let u = o.aged(at(300_001), 10_000);
    assert_eq!(
        (u.status, u.value, u.reason),
        (Status::Unavailable, None, Some("timeout"))
    );
}

#[test]
fn definite_failure_drops_value_and_success_recovers() {
    let mut o = Observed::ok(7, "ollama", at(0));
    o.update(Err(Failure::Definite(reason::REFUSED)), at(1));
    assert_eq!((o.status, o.value), (Status::Unavailable, None));
    o.update(Ok(8), at(2));
    assert_eq!((o.status, o.value, o.reason), (Status::Ok, Some(8), None));
}

#[test]
fn wall_clock_changes_do_not_affect_age() {
    let o = Observed::ok(
        1,
        "proc",
        Stamp {
            boot_ms: 1_000,
            monotonic_ms: 1_000,
            unix_ms: 5_000_000,
        },
    );
    let back = Stamp {
        boot_ms: 7_001,
        monotonic_ms: 7_001,
        unix_ms: 0,
    };
    let forward = Stamp {
        boot_ms: 1_001,
        monotonic_ms: 1_001,
        unix_ms: u64::MAX,
    };
    assert_eq!(o.aged(back, 2_000).status, Status::Stale);
    assert_eq!(o.aged(forward, 2_000).status, Status::Ok);
}

#[test]
fn pending_never_ages_and_json_hides_boot_time() {
    let o = Observed::<f64>::pending("proc").aged(at(u64::MAX), 1);
    let j = serde_json::to_value(&o).unwrap();
    assert_eq!(j["status"], "pending");
    assert!(j["value"].is_null() && j.get("observed_boot_ms").is_none());
}

#[test]
fn system_clock_moves_forward() {
    let a = SystemClock.now();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let b = SystemClock.now();
    assert!(b.boot_ms >= a.boot_ms + 15 && a.unix_ms > 1_600_000_000_000);
    assert!(b.monotonic_ms >= a.monotonic_ms + 15);
}
