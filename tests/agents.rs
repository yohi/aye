mod support;
use aye::{
    collect::{agents::*, storage::*},
    model::*,
};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};
use support::*;

fn scan(f: &FakeRoot) -> AgentList {
    let mut l = AgentScanner::new(f.roots()).scan(at(0)).unwrap();
    l.agents.sort_by_key(|a| a.pid);
    l
}
fn pids(l: &AgentList) -> Vec<u32> {
    l.agents.iter().map(|a| a.pid).collect()
}

#[test]
fn detects_each_agent_and_ignores_helpers() {
    let f = FakeRoot::new();
    for (pid, exe) in [
        (1, "/b/opencode"),
        (2, "/b/claude.exe"),
        (3, "/b/codex"),
        (4, "/b/agy"),
        (5, "/b/opencode-pty"),
        (6, "/b/zsh"),
    ] {
        f.proc(ProcSpec {
            pid,
            exe,
            comm: "MainThread",
            ..Default::default()
        });
    }
    let l = scan(&f);
    let kinds: Vec<_> = l.agents.iter().map(|a| a.kind.name()).collect();
    assert_eq!(kinds, ["opencode", "claude", "codex", "antigravity"]);
    assert!(
        l.is_complete()
            && l.agents
                .iter()
                .all(|a| a.activity.status == Status::Unknown)
    );
}

#[test]
fn node_wrapper_is_dropped_only_when_native_child_exists() {
    let f = FakeRoot::new();
    f.proc(ProcSpec {
        pid: 10,
        exe: "/b/node",
        cmdline: "node\0--x=1\0/a/bin/codex\0",
        ..Default::default()
    });
    f.proc(ProcSpec {
        pid: 11,
        ppid: 10,
        exe: "/b/codex",
        ..Default::default()
    });
    f.proc(ProcSpec {
        pid: 20,
        exe: "/b/node",
        cmdline: "node\0/a/bin/claude\0",
        ..Default::default()
    });
    f.proc(ProcSpec {
        pid: 30,
        exe: "/b/opencode",
        ..Default::default()
    });
    f.proc(ProcSpec {
        pid: 31,
        ppid: 30,
        exe: "/b/opencode",
        ..Default::default()
    });
    assert_eq!(pids(&scan(&f)), [11, 20, 30, 31]);
}

#[test]
fn zombies_count_only_known_agents() {
    let f = FakeRoot::new();
    f.proc(ProcSpec {
        pid: 1,
        exe: "/b/opencode",
        ..Default::default()
    });
    f.proc(ProcSpec {
        pid: 2,
        comm: "opencode",
        state: 'Z',
        exe: "",
        ..Default::default()
    });
    f.proc(ProcSpec {
        pid: 3,
        comm: "node",
        state: 'Z',
        exe: "",
        ..Default::default()
    });
    let l = scan(&f);
    assert_eq!((pids(&l), l.zombies), (vec![1], 1));
}

#[test]
fn unreadable_processes_make_the_list_partial() {
    let f = FakeRoot::new();
    f.proc(ProcSpec {
        pid: 1,
        exe: "/b/claude",
        ..Default::default()
    });
    f.proc(ProcSpec {
        pid: 2,
        ..Default::default()
    });
    f.deny("proc/2/stat");
    std::fs::create_dir(f.path("proc/3")).unwrap(); // 途中で消えたプロセス
    let l = scan(&f);
    assert_eq!(
        (l.agents.len(), l.unreadable, l.is_complete()),
        (1, 1, false)
    );
    // hidepidあり、/procの行なし、マウント表が読めない
    for mounts in [
        Some("2 1 0:5 / /proc rw - proc proc rw,hidepid=2\n"),
        Some("1 0 8:1 / / rw - ext4 a rw\n"),
        None,
    ] {
        let g = FakeRoot::new();
        match mounts {
            Some(m) => g.write("proc/self/mountinfo", m),
            None => g.deny("proc/self/mountinfo"),
        }
        let l = scan(&g);
        assert_eq!(
            (l.agents.len(), l.unreadable, l.is_complete()),
            (0, 0, false),
            "{mounts:?}"
        );
    }
}

#[test]
fn only_undeterminable_processes_count_as_unreadable() {
    let f = FakeRoot::new();
    f.proc(ProcSpec {
        pid: 1,
        comm: "daemon",
        exe: "",
        ..Default::default()
    }); // exeだけ不明: 無関係
    f.proc(ProcSpec {
        pid: 2,
        comm: "claude",
        exe: "",
        ..Default::default()
    }); // commで判定
    f.proc(ProcSpec {
        pid: 3,
        comm: "MainThread",
        exe: "",
        cmdline: "node\0/a/server.js\0",
        ..Default::default()
    }); // 無関係
    f.proc(ProcSpec {
        pid: 4,
        exe: "/b/node",
        cmdline: "node\0",
        ..Default::default()
    }); // スクリプトなし: 無関係
    let l = scan(&f);
    assert_eq!(
        (pids(&l), l.unreadable, l.is_complete()),
        (vec![2], 0, true)
    );
    f.proc(ProcSpec {
        pid: 5,
        exe: "/b/node",
        ..Default::default()
    });
    f.deny("proc/5/cmdline");
    f.proc(ProcSpec {
        pid: 6,
        comm: "node",
        exe: "",
        cmdline: "",
        ..Default::default()
    });
    let l = scan(&f);
    assert_eq!(
        (pids(&l), l.unreadable, l.is_complete()),
        (vec![2], 2, false)
    );
}

#[test]
fn cpu_is_pending_then_measured_and_resets() {
    let hz = rustix::param::clock_ticks_per_second();
    let f = FakeRoot::new();
    let mut s = AgentScanner::new(f.roots());
    let mut step = |ticks, start, ms| {
        f.proc(ProcSpec {
            exe: "/b/claude",
            ticks,
            start,
            ..Default::default()
        });
        let c = s.scan(at(ms)).unwrap().agents[0].cpu_percent.clone();
        (c.status, c.value)
    };
    assert_eq!(step(0, 100, 0), (Status::Pending, None));
    assert_eq!(step(hz, 100, 1_000), (Status::Ok, Some(100.0)));
    assert_eq!(step(hz * 9, 100, 7_001), (Status::Pending, None)); // 6秒超の空白
    assert_eq!(step(hz * 9, 200, 8_001), (Status::Pending, None)); // PIDの再利用
}

#[test]
fn comm_with_spaces_and_parens_is_parsed() {
    let f = FakeRoot::new();
    f.proc(ProcSpec {
        ppid: 42,
        comm: "a) S 1 (b",
        exe: "/b/claude",
        ..Default::default()
    });
    let a = scan(&f).agents.remove(0);
    assert_eq!(a.ppid, 42);
    assert_eq!(
        a.rss_bytes.value,
        Some(10 * rustix::param::page_size() as u64)
    );
    assert_eq!(
        a.elapsed_secs.value,
        Some(1000 - 100 / rustix::param::clock_ticks_per_second())
    );
}

#[test]
fn project_resolution_uses_only_safe_paths() {
    let f = FakeRoot::new();
    f.write("proc/self/mountinfo", "1 0 8:1 / / rw - ext4 a rw\n2 1 0:9 / /nas rw - nfs4 h:/ rw\n3 1 0:8 / /auto rw - autofs x rw\n");
    let t = MountTable::read(&f.roots()).unwrap();
    let calls = RefCell::new(Vec::<PathBuf>::new());
    let get = |cwd: &str, same_ns: bool| {
        resolve_project(Path::new(cwd), same_ns, Some(Path::new("/h")), &t, &|p| {
            calls.borrow_mut().push(p.into());
            match p.to_str().unwrap() {
                "/h/app/.git" => Ok(None),
                "/h/locked/.git" | "/h/hidden (deleted)" => {
                    Err(std::io::ErrorKind::PermissionDenied.into())
                }
                "/h/gone (deleted)" => Err(std::io::ErrorKind::NotFound.into()),
                p if p.ends_with("/.git") => Err(std::io::ErrorKind::NotFound.into()),
                _ => Ok(None),
            }
        })
    };
    assert_eq!(get("/h", true), Ok(Project::Home));
    assert_eq!(get("/h/app/src", true), Ok(Project::Repo("app".into())));
    assert_eq!(get("/h/plain", true), Ok(Project::Dir("plain".into())));
    assert_eq!(get("/h/gone (deleted)", true), Ok(Project::Deleted));
    assert_eq!(
        get("/h/odd (deleted)", true),
        Ok(Project::Dir("odd (deleted)".into()))
    );
    for cwd in ["/h/hidden (deleted)", "/h/locked/src"] {
        assert_eq!(
            get(cwd, true),
            Err(Failure::Definite(reason::PERMISSION)),
            "{cwd}"
        );
    }
    calls.borrow_mut().clear();
    assert_eq!(get("/h/app/src", false), Ok(Project::Dir("src".into())));
    assert_eq!(get("/nas/repo/src", true), Ok(Project::Dir("src".into())));
    assert_eq!(get("/auto/x", true), Ok(Project::Dir("x".into())));
    assert_eq!(
        get("/nas/x (deleted)", true),
        Err(Failure::Definite(reason::UNVERIFIED))
    );
    assert!(calls.borrow().is_empty());
}

#[test]
fn container_agents_never_use_host_paths() {
    let f = FakeRoot::new();
    f.write("home/app/.git/HEAD", "");
    let cwd = f.path("home/app");
    let id = "a".repeat(64);
    f.proc(ProcSpec {
        pid: 1,
        exe: "/b/claude",
        cwd: cwd.clone(),
        ..Default::default()
    });
    f.proc(ProcSpec {
        pid: 2,
        exe: "/b/claude",
        cwd: cwd.clone(),
        ns: "mnt:[2]",
        ..Default::default()
    });
    f.proc(ProcSpec {
        pid: 3,
        exe: "/b/claude",
        cwd,
        cgroup: format!("0::/docker-{id}.scope\n"),
        ..Default::default()
    });
    let l = scan(&f);
    let got: Vec<_> = l
        .agents
        .iter()
        .map(|a| a.project.value.clone().unwrap())
        .collect();
    assert_eq!(
        got,
        [
            Project::Repo("app".into()),
            Project::Dir("app".into()),
            Project::Dir("app".into())
        ]
    );
    assert_eq!(l.agents[2].container_id, Some(id));
}

#[test]
fn container_id_from_cgroup() {
    let id = "a".repeat(64);
    assert_eq!(
        container_id(&format!("0::/user.slice/docker-{id}.scope/init")),
        Some(id.clone())
    );
    assert_eq!(container_id(&format!("5:cpu:/docker/{id}\n")), Some(id));
    assert_eq!(container_id("0::/user.slice/app.scope"), None);
}

#[test]
fn secrets_never_reach_the_model() {
    let f = FakeRoot::new();
    f.proc(ProcSpec {
        exe: "/b/node",
        cmdline: "node\0/a/bin/claude\0--key=SENTINEL_SECRET\0",
        ..Default::default()
    });
    let l = scan(&f);
    assert_eq!(l.agents.len(), 1);
    assert!(!format!("{l:?}{}", serde_json::to_string(&l).unwrap()).contains("SENTINEL_SECRET"));
}

#[test]
fn shebang_launcher_named_like_the_agent_is_not_counted_twice() {
    let f = FakeRoot::new();
    f.proc(ProcSpec {
        pid: 10,
        comm: "codex",
        exe: "/b/node",
        cmdline: "node\0/a/bin/codex\0",
        ..Default::default()
    });
    f.proc(ProcSpec {
        pid: 11,
        ppid: 10,
        comm: "codex",
        exe: "/b/codex",
        ..Default::default()
    });
    // 本体の子が無ければ、起動用でも数える
    f.proc(ProcSpec {
        pid: 20,
        comm: "codex",
        exe: "/b/node",
        cmdline: "node\0/a/bin/codex\0",
        ..Default::default()
    });
    assert_eq!(pids(&scan(&f)), [11, 20]);
}

#[test]
fn project_lookup_never_follows_links_into_unsafe_mounts() {
    for fs in ["nfs4", "autofs", "fuseblk"] {
        let f = FakeRoot::new();
        f.write("remote/p/sub/file", "");
        f.write("remote/p/.git/HEAD", "");
        f.link("work/p", "../remote/p");
        let remote = f.path("remote");
        f.write(
            "proc/self/mountinfo",
            &format!("{MOUNTS}3 1 0:9 / {} rw - {fs} x rw\n", remote.display()),
        );
        let t = MountTable::read(&f.roots()).unwrap();
        let touched = RefCell::new(Vec::new());
        // 削除後に、祖先がリンクへ置き換わった場合も含む
        for cwd in ["work/p/sub", "work/p/sub (deleted)", "work/p/gone/deeper"] {
            let got = resolve_project(&f.path(cwd), true, None, &t, &|p| {
                // リンクを経由する経路もremoteに届くため、実体の場所で判定する
                let real = p.parent().and_then(|d| d.canonicalize().ok());
                if p.starts_with(&remote) || real.is_some_and(|d| d.starts_with(&remote)) {
                    touched.borrow_mut().push(p.to_path_buf());
                }
                probe_link(p)
            });
            assert_eq!(
                got,
                Err(Failure::Definite(reason::UNVERIFIED)),
                "{fs} {cwd}"
            );
        }
        assert_eq!(*touched.borrow(), Vec::<PathBuf>::new(), "{fs}");
    }
}

#[test]
fn project_lookup_follows_safe_links_and_counts_a_linked_git() {
    let f = FakeRoot::new();
    f.write("home/real/sub/file", "");
    f.link("home/real/.git", "missing");
    f.link("home/alias", "real");
    let t = MountTable::read(&f.roots()).unwrap();
    for (cwd, want) in [
        ("home/alias/sub", Project::Repo("alias".into())),
        ("home/alias/sub (deleted)", Project::Deleted),
    ] {
        assert_eq!(
            resolve_project(&f.path(cwd), true, None, &t, &probe_link),
            Ok(want),
            "{cwd}"
        );
    }
}

#[test]
fn a_value_of_a_runtime_option_is_not_the_script() {
    for (cmdline, found) in [
        ("node\0--require\0/a/preload.cjs\0/a/bin/claude\0", true),
        ("node\0-r\0/a/preload.cjs\0/a/bin/claude\0", true),
        ("node\0--import\0tsx\0/a/bin/claude\0", true),
        ("bun\0--preload\0/a/preload.ts\0/a/bin/claude\0", true),
        ("node\0--require=/a/preload.cjs\0/a/bin/claude\0", true),
        // 値がAgentの名前でも、スクリプトとはみなさない
        ("node\0--title\0claude\0/a/server.js\0", false),
        ("node\0--require\0/a/claude\0/a/server.js\0", false),
        // 値を取らないオプションの次は、スクリプト
        ("node\0--enable-source-maps\0/a/bin/claude\0", true),
        ("node\0-c\0/a/bin/claude\0", true),
    ] {
        let f = FakeRoot::new();
        f.proc(ProcSpec {
            pid: 1,
            exe: "/b/node",
            cmdline,
            ..Default::default()
        });
        assert_eq!(pids(&scan(&f)) == [1], found, "{cmdline:?}");
    }
}

fn git_fixture(f: &FakeRoot, path: &str, head: &str) {
    f.write(&format!("{path}/HEAD"), head);
    std::fs::create_dir_all(f.path(&format!("{path}/objects"))).unwrap();
    std::fs::create_dir_all(f.path(&format!("{path}/refs"))).unwrap();
}

fn git_agent(f: &FakeRoot, pid: u32, start: u64, cwd: &str, ns: &'static str) {
    f.proc(ProcSpec {
        pid,
        start,
        cwd: f.path(cwd),
        comm: "claude",
        ns,
        ..Default::default()
    });
    f.link(&format!("proc/{pid}/root"), "/");
}

fn fixture_mounts(f: &FakeRoot) {
    let statx_mount_id = |path: &Path| {
        rustix::fs::statx(
            rustix::fs::CWD,
            path,
            rustix::fs::AtFlags::empty(),
            rustix::fs::StatxFlags::MNT_ID,
        )
        .unwrap()
        .stx_mnt_id
    };
    let fixture = f.path("");
    let fixture_id = statx_mount_id(&fixture);
    let proc_id = statx_mount_id(Path::new("/proc"));
    let mounts = format!(
        "{fixture_id} 0 0:0 / {} rw - ext4 fixture rw\n\
         {proc_id} 0 0:5 / /proc rw - proc proc rw\n",
        fixture.display()
    );
    f.write("proc/self/mountinfo", &mounts);
    f.link("proc/self/root", "/");
}

#[test]
fn git_identity_joins_a_linked_worktree_without_joining_same_names_or_namespaces() {
    let f = FakeRoot::new();
    fixture_mounts(&f);
    git_fixture(&f, "home/a/repo/.git", "ref: refs/heads/main\n");
    git_fixture(&f, "home/b/repo/.git", "ref: refs/heads/other\n");
    f.write(
        "home/topic/.git",
        "gitdir: ../a/repo/.git/worktrees/topic\n",
    );
    f.write("home/a/repo/.git/worktrees/topic/commondir", "../..\n");
    f.write(
        "home/a/repo/.git/worktrees/topic/gitdir",
        &format!("{}\n", f.path("home/topic/.git").display()),
    );
    f.write(
        "home/a/repo/.git/worktrees/topic/HEAD",
        "0123456789abcdef0123456789abcdef01234567\n",
    );
    git_agent(&f, 1, 100, "home/a/repo", "mnt:[1]");
    git_agent(&f, 2, 100, "home/topic", "mnt:[1]");
    git_agent(&f, 3, 100, "home/b/repo", "mnt:[1]");
    git_agent(&f, 4, 100, "home/a/repo", "mnt:[2]");
    let mut agents = scan(&f).agents;
    agents.sort_by_key(|a| a.pid);
    let main = agents[0].repository.value.as_ref().unwrap();
    let linked = agents[1].repository.value.as_ref().unwrap();
    let other = agents[2].repository.value.as_ref().unwrap();
    assert_eq!(main.id, linked.id);
    assert_ne!(
        main.worktree.as_ref().unwrap().id,
        linked.worktree.as_ref().unwrap().id
    );
    assert_ne!(main.id, other.id);
    assert_eq!(main.head.label(), "main");
    assert_eq!(linked.head.label(), "Detached HEAD");
    assert!(agents[3].repository.value.is_none());
}

#[test]
fn split_git_directory_keeps_main_and_linked_repository_roots_equal() {
    let f = FakeRoot::new();
    fixture_mounts(&f);
    git_fixture(&f, "home/metadata/repo", "ref: refs/heads/main\n");
    f.write("home/a/repo/.git", "gitdir: ../../metadata/repo\n");
    f.write(
        "home/topic/.git",
        "gitdir: ../metadata/repo/worktrees/topic\n",
    );
    f.write("home/metadata/repo/worktrees/topic/commondir", "../..\n");
    f.write(
        "home/metadata/repo/worktrees/topic/gitdir",
        &format!("{}\n", f.path("home/topic/.git").display()),
    );
    f.write(
        "home/metadata/repo/worktrees/topic/HEAD",
        "0123456789abcdef0123456789abcdef01234567\n",
    );
    git_agent(&f, 1, 100, "home/a/repo", "mnt:[1]");
    git_agent(&f, 2, 100, "home/topic", "mnt:[1]");

    let agents = scan(&f).agents;
    let main = agents[0].repository.value.as_ref().unwrap();
    let linked = agents[1].repository.value.as_ref().unwrap();
    assert_eq!(main.id, linked.id);
    assert_eq!(main.root, linked.root);
}

#[test]
fn git_scan_revalidates_branch_changes_and_never_follows_a_replaced_metadata_link() {
    let f = FakeRoot::new();
    fixture_mounts(&f);
    git_fixture(&f, "home/repo/.git", "ref: refs/heads/main\n");
    git_agent(&f, 1, 100, "home/repo", "mnt:[1]");
    let mut scanner = AgentScanner::new(f.roots());
    let mut sample = |ms| scanner.scan(at(ms)).unwrap().agents.remove(0);
    assert_eq!(sample(0).repository.value.unwrap().head.label(), "main");
    f.write("home/repo/.git/HEAD", "ref: refs/heads/renamed\n");
    assert_eq!(
        sample(2000).repository.value.unwrap().head.label(),
        "renamed"
    );
    f.write("home/secret", "ref: refs/heads/SENTINEL_SECRET\n");
    f.link("home/repo/.git/HEAD", f.path("home/secret"));
    assert!(sample(4000).repository.value.is_none());
    git_agent(&f, 1, 200, "home/repo (deleted)", "mnt:[1]");
    assert!(sample(6000).repository.value.is_none());
}

#[test]
fn git_discovery_stops_at_nested_repositories_and_understands_submodules_and_bare() {
    let f = FakeRoot::new();
    fixture_mounts(&f);
    git_fixture(&f, "home/outer/.git", "ref: refs/heads/main\n");
    git_fixture(&f, "home/outer/nested/.git", "ref: refs/heads/inner\n");
    git_fixture(
        &f,
        "home/outer/.git/modules/sub",
        "ref: refs/heads/module\n",
    );
    f.write("home/outer/sub/.git", "gitdir: ../.git/modules/sub\n");
    git_fixture(&f, "home/archive.git", "ref: refs/heads/main\n");
    f.write("home/plain/file", "");
    for (pid, cwd) in [
        (1, "home/outer"),
        (2, "home/outer/nested"),
        (3, "home/outer/sub"),
        (4, "home/archive.git"),
        (5, "home/plain"),
    ] {
        git_agent(&f, pid, 100, cwd, "mnt:[1]");
    }
    let mut agents = scan(&f).agents;
    agents.sort_by_key(|a| a.pid);
    let repo = |i: usize| agents[i].repository.value.as_ref().unwrap();
    assert_ne!(repo(0).id, repo(1).id);
    assert_ne!(repo(0).id, repo(2).id);
    assert_eq!(repo(2).head.label(), "module");
    assert!(repo(3).worktree.is_none());
    assert_eq!(agents[4].repository.status, Status::Unknown);
}

#[test]
fn git_references_fail_closed_on_mounts_and_unreadable_or_malformed_metadata() {
    let f = FakeRoot::new();
    fixture_mounts(&f);
    git_fixture(&f, "home/path/.git", "ref: refs/heads/main\n");
    git_agent(&f, 1, 100, "home/path", "mnt:[1]");
    f.deny("home/path/.git/HEAD");
    let a = scan(&f).agents.remove(0);
    assert_eq!(a.repository.reason, Some(reason::PERMISSION));

    f.link("home/alias/.git", f.path("home/path/.git"));
    git_agent(&f, 1, 100, "home/alias", "mnt:[1]");
    assert!(scan(&f).agents.remove(0).repository.value.is_none());

    git_fixture(&f, "home/target", "ref: refs/heads/main\n");
    f.write("home/path/.git/commondir", "../../target\n");
    git_agent(&f, 1, 100, "home/path", "mnt:[1]");
    assert!(scan(&f).agents.remove(0).repository.value.is_none());

    let path = f.path("home/target");
    f.write(
        "home/redirect/.git",
        &format!("gitdir: {}\n", path.display()),
    );
    git_agent(&f, 1, 100, "home/redirect", "mnt:[1]");
    let mounts = std::fs::read_to_string(f.path("proc/self/mountinfo")).unwrap();
    for kind in ["nfs4", "autofs", "fuseblk", "unrecognized"] {
        f.write(
            "proc/self/mountinfo",
            &format!(
                "{mounts}\n99999 1 0:99 / {} rw - {kind} x rw\n",
                path.display()
            ),
        );
        let agent = scan(&f).agents.remove(0);
        assert_eq!(agent.repository.reason, Some(reason::UNVERIFIED), "{kind}");
    }
}

#[test]
fn git_cache_shares_verified_cwd_and_refreshes_at_expiry_and_after_pid_reuse() {
    let f = FakeRoot::new();
    fixture_mounts(&f);
    git_fixture(&f, "home/first/.git", "ref: refs/heads/main\n");
    git_fixture(&f, "home/next/.git", "ref: refs/heads/next\n");
    for pid in [1, 2] {
        git_agent(&f, pid, 100, "home/first", "mnt:[1]");
    }
    let mut scanner = AgentScanner::new(f.roots());
    let first = scanner.scan(at(0)).unwrap().agents;
    let original = first[0].repository.value.as_ref().unwrap();
    assert!(std::sync::Arc::ptr_eq(
        original,
        first[1].repository.value.as_ref().unwrap()
    ));
    let second = scanner.scan(at(2000)).unwrap().agents;
    assert!(std::sync::Arc::ptr_eq(
        original,
        second[0].repository.value.as_ref().unwrap()
    ));
    git_agent(&f, 1, 300, "home/next", "mnt:[1]");
    let mut next = scanner.scan(at(10_000)).unwrap().agents;
    next.sort_by_key(|a| a.pid);
    assert_eq!(
        next[0].repository.value.as_ref().unwrap().head.label(),
        "next"
    );
    assert!(!std::sync::Arc::ptr_eq(
        original,
        next[1].repository.value.as_ref().unwrap()
    ));
}
