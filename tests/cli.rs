// tests/cli.rs
mod support;
use aye::{cli::*, model::*};
use serde_json::Value;
use std::process::{Command as Proc, Output, Stdio};
use support::*;

fn aye(args: &[&str]) -> Output {
    Proc::new(env!("CARGO_BIN_EXE_aye"))
        .args(args)
        .env("OLLAMA_HOST", "127.0.0.1:1")
        .env("DOCKER_HOST", "unix:///SENTINEL_SECRET/d.sock")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}
fn text(b: &[u8]) -> String {
    String::from_utf8(b.to_vec()).unwrap()
}
fn keys(v: &Value) -> Vec<&str> {
    let mut k: Vec<_> = v.as_object().unwrap().keys().map(String::as_str).collect();
    k.sort();
    k
}

#[cfg(feature = "desktop")]
#[test]
fn desktop_reports_missing_wayland_without_entering_the_tui() {
    let output = Proc::new(env!("CARGO_BIN_EXE_aye"))
        .arg("desktop")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("Wayland session"));
    assert!(output.stdout.is_empty());
}

#[test]
fn desktop_command_fails_with_actionable_error() {
    let output = if cfg!(feature = "desktop") {
        aye(&["desktop", "--width", "0"])
    } else {
        aye(&["desktop"])
    };
    let (exit, stderr) = if cfg!(feature = "desktop") {
        (2, "--width")
    } else {
        (1, "--features desktop")
    };
    assert_eq!(output.status.code(), Some(exit));
    assert!(text(&output.stderr).contains(stderr));
    assert!(output.stdout.is_empty());
}

#[test]
fn status_json_has_state_for_every_value() {
    let o = aye(&["status", "--json"]);
    assert_eq!(o.status.code(), Some(0));
    let j: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(j.get("npus").is_none());
    assert_eq!(
        (
            &j["schema_version"],
            &j["cpu_percent"]["status"],
            &j["ollama"]["status"]
        ),
        (&1.into(), &"ok".into(), &"unavailable".into())
    );
    for (k, v) in j.as_object().unwrap() {
        if !["schema_version", "taken_at_ms", "alerts"].contains(&k.as_str()) {
            assert_eq!(
                keys(v),
                ["observed_at_ms", "reason", "source", "status", "value"],
                "{k}"
            );
        }
    }
}

#[test]
fn agents_and_llms_json_are_subsets() {
    let j = |c| serde_json::from_str::<Value>(&render(c, &snapshot())).unwrap();
    assert_eq!(
        keys(&j(Command::Agents { json: true })),
        ["agents", "container_names", "schema_version", "taken_at_ms"]
    );
    assert_eq!(
        keys(&j(Command::Llms { json: true })),
        ["cloud_llm", "ollama", "schema_version", "taken_at_ms"]
    );
}

#[test]
fn configured_endpoints_never_leak() {
    for args in [
        &["doctor"][..],
        &["status"],
        &["status", "--json"],
        &["agents", "--json"],
        &["llms"],
    ] {
        let o = aye(args);
        assert_eq!(o.status.code(), Some(0), "{args:?}");
        assert!(
            !format!("{}{}", text(&o.stdout), text(&o.stderr)).contains("SENTINEL_SECRET"),
            "{args:?}"
        );
    }
}

#[test]
fn doctor_explains_failures() {
    let out = text(&aye(&["doctor"]).stdout);
    let line = |k: &str| {
        out.lines()
            .find(|l| l.contains(k))
            .unwrap_or_else(|| panic!("{k}: {out}"))
            .to_string()
    };
    assert!(line("ollama").contains("unavailable") && line("ollama").contains(reason::REFUSED));
    // ルートがoverlayなどの環境では、存在確認の前にUNVERIFIEDになる
    let docker = line("container_names");
    assert!(
        docker.contains("unavailable")
            && (docker.contains(reason::NOT_FOUND) || docker.contains(reason::UNVERIFIED))
    );
}

#[test]
fn text_and_json_agree_on_missing_and_partial_values() {
    let mut s = snapshot();
    s.cpu_percent = Observed::pending("proc");
    let l = s.agents.value.as_mut().unwrap();
    l.unreadable = 2;
    l.agents[2].cpu_percent = Observed::unavailable("proc", reason::PERMISSION);
    let status = render(Command::Status { json: false }, &s);
    assert!(
        status
            .lines()
            .any(|l| l.contains("CPU") && l.contains("...")),
        "{status}"
    );
    let agents = render(Command::Agents { json: false }, &s);
    assert!(agents.contains("Agents: 30+ partial") && agents.contains("Zombies: 18"));
    assert!(
        agents
            .lines()
            .any(|l| l.contains("lab-g") && l.contains("n/a")),
        "{agents}"
    );
    let j: Value = serde_json::from_str(&render(Command::Status { json: true }, &s)).unwrap();
    assert_eq!(
        (
            &j["cpu_percent"]["status"],
            &j["agents"]["value"]["unreadable"]
        ),
        (&"pending".into(), &2.into())
    );
}

#[test]
fn loaded_model_is_never_called_inferencing() {
    let t = render(Command::Llms { json: false }, &snapshot());
    assert!(
        t.contains("loaded")
            && t.contains("activity Unknown")
            && !t.to_lowercase().contains("inferencing"),
        "{t}"
    );
}

#[test]
fn closed_pipe_is_quiet() {
    let o = Proc::new("sh")
        .args([
            "-c",
            "\"$0\" status --json | true",
            env!("CARGO_BIN_EXE_aye"),
        ])
        .env("OLLAMA_HOST", "127.0.0.1:1")
        .env("DOCKER_HOST", "unix:///none/d.sock")
        .output()
        .unwrap();
    assert_eq!(text(&o.stderr), "");
}

#[test]
fn bad_usage_and_missing_terminal_have_clear_exit_codes() {
    assert_eq!(aye(&["nope"]).status.code(), Some(2));
    let o = aye(&[]);
    assert_eq!(
        (
            o.status.code(),
            text(&o.stderr).contains("needs a terminal")
        ),
        (Some(1), true)
    );
}

#[test]
fn partial_scan_marks_the_zombie_count() {
    let zombies = |s: &aye::store::Snapshot| {
        let out = render(Command::Agents { json: false }, s);
        out.lines()
            .find(|l| l.starts_with("Zombies:"))
            .map(str::to_string)
    };
    let complete = snapshot();
    assert_eq!(zombies(&complete).as_deref(), Some("Zombies: 18"));

    let mut unreadable = snapshot();
    unreadable.agents.value.as_mut().unwrap().unreadable = 1;
    let mut limited = snapshot();
    let list = limited.agents.value.as_mut().unwrap();
    (list.view_limited, list.zombies) = (true, 0);
    assert_eq!(
        zombies(&unreadable).as_deref(),
        Some("Zombies: 18+ partial")
    );
    assert_eq!(zombies(&limited).as_deref(), Some("Zombies: 0+ partial"));
}

#[test]
fn doctor_counts_inner_failures_without_paths() {
    let mut s = snapshot();
    let doctor = |s: &aye::store::Snapshot, item: &str| {
        let out = render(Command::Doctor, s);
        assert!(!out.contains("SENTINEL_SECRET"), "{out}");
        out.lines()
            .find(|l| l.starts_with(item))
            .unwrap()
            .to_string()
    };
    let gpus = doctor(&s, "gpus");
    assert!(
        gpus.contains("usage not ok: 1 of 1 (1 unsupported: not supported)")
            && gpus.contains("dedicated memory not ok: 1 of 1")
            && gpus.contains("shared memory not ok: 1 of 1"),
        "{gpus}"
    );
    let mut totals_only = s.clone();
    let gpu = &mut totals_only.gpus.value.as_mut().unwrap()[0];
    gpu.dedicated_memory_used = Observed::ok(1, "sysfs", at(0));
    gpu.shared_memory_used = Observed::ok(1, "sysfs", at(0));
    gpu.dedicated_memory_total = Observed::unavailable("sysfs", reason::PERMISSION);
    gpu.shared_memory_total = Observed::unavailable("sysfs", reason::PERMISSION);
    let gpus = doctor(&totals_only, "gpus");
    assert!(
        gpus.contains("dedicated memory total not ok: 1 of 1")
            && gpus.contains("shared memory total not ok: 1 of 1"),
        "{gpus}"
    );
    let list = s.filesystems.value.as_mut().unwrap();
    for f in list.iter_mut() {
        f.mount = "/SENTINEL_SECRET".into();
    }
    let mut denied = list[0].clone();
    denied.usage = Observed::unavailable("statvfs", reason::PERMISSION);
    list.extend([denied.clone(), denied]);
    let fs = doctor(&s, "filesystems");
    assert!(
        fs.contains("capacity not ok: 3 of 4 (")
            && fs.contains("2 unavailable: permission denied")
            && fs.contains("1 unsupported: remote filesystem"),
        "{fs}"
    );
    // すべて取れていれば何も足さない
    s.filesystems.value.as_mut().unwrap().truncate(1);
    assert!(!doctor(&s, "filesystems").contains("not ok"));
}
