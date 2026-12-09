//! The restart of serve and of the fake GitHub on a stand that runs.

use super::*;

#[test]
fn stack_up_restores_serve_only_when_its_leader_is_gone_and_the_fake_github_runs() {
    let mut s = Stand::new();
    let plan = |s: &Stand, answers: bool| s.up(&format!("ready() {{ {answers}; }}; stand_plan")).1;
    let github = s.spawn("github", "exec sleep 60");
    // serve leads its group with a child of its own, as a converge
    let serve = s.spawn("serve", "sleep 60 & wait");
    assert_eq!(plan(&s, true), "print");
    assert_eq!(plan(&s, false), "rebuild", "serve runs and does not answer");

    s.kill_leader(serve);
    assert_eq!(
        plan(&s, false),
        "restore",
        "the leader is dead, not reaped yet"
    );
    s.reap(serve);
    let group = Command::new("kill")
        .args(["-0", "--", &format!("-{serve}")])
        .status()
        .unwrap();
    assert!(group.success(), "the child lives on in serve's group");
    assert_eq!(plan(&s, false), "restore");
    assert_eq!(plan(&s, true), "print");

    // a live process holding the pid recorded for serve is not serve
    let other = s.spawn("other", "exec sleep 60");
    let reused = format!("{other} Thu Jan  1 00:00:00 1970\n");
    std::fs::write(s.dir().join("serve.id"), reused).unwrap();
    assert!(!s.alive("serve"));
    assert_eq!(plan(&s, false), "restore");

    s.kill_leader(github);
    assert_eq!(plan(&s, false), "rebuild", "the fake GitHub is gone too");
}

/// The restarted serve gets the stand's saved tool environment, not the
/// restarting shell's: it and the printed reconcile command, run from
/// another directory with yet another Docker endpoint, reach the same one.
#[test]
fn a_restart_starts_serve_on_the_saved_port_with_the_stands_config_and_tools_and_records_it() {
    let mut s = Stand::new();
    let (code, _, err) = s.lib(r"DOCKER_HOST=unix:///saved.sock stack_scripts");
    assert_eq!(code, 0, "{err}");
    // what the serve that died logged, its port line among it
    let log = s.dir().join("logs/serve.log");
    std::fs::write(&log, "listening on 127.0.0.1:4242\nremoved image x\n").unwrap();
    s.spawn("github", "exec sleep 60");
    s.bin(concat!(
        r#"printf '%s\n' "${DOCKER_HOST-unset}" "${SANDCASTLE_APPROVERS-unset}" "$@" >"$0.$1"; [[ $1 == serve ]] || exit 0; "#,
        r#"echo "listening on ${*: -1}"; exec sleep 60"#
    ));
    let (code, _, err) =
        s.up("export DOCKER_HOST=unix:///restarting.sock SANDCASTLE_APPROVERS=caller; ready() { alive serve; }; restart_serve");
    assert_eq!(code, 0, "{err}");
    // a caller's approvers reach neither serve nor reconcile
    let (code, _, err) = s.up(
        r#"cd /; export DOCKER_HOST=unix:///caller.sock SANDCASTLE_APPROVERS=caller; eval "$SANDCASTLE_RECONCILE""#,
    );
    assert_eq!(code, 0, "{err}");
    let ran = |cmd: &str| std::fs::read_to_string(s.dir().join(format!("bin/sandcastle.{cmd}")));
    let settings = s.dir().join("settings.yaml");
    let settings = settings.to_str().unwrap();
    assert_eq!(
        ran("serve").unwrap().lines().collect::<Vec<_>>(),
        [
            "unix:///saved.sock",
            "demo-approver",
            "serve",
            "--settings",
            settings,
            "--listen",
            "127.0.0.1:4242"
        ]
    );
    assert_eq!(
        ran("reconcile").unwrap().lines().collect::<Vec<_>>(),
        [
            "unix:///saved.sock",
            "unset",
            "reconcile",
            "--settings",
            settings
        ]
    );
    // the restart appends to serve's log: the earlier lines stay
    let log = std::fs::read_to_string(&log).unwrap();
    assert!(
        log.starts_with(
            "listening on 127.0.0.1:4242\nremoved image x\nlistening on 127.0.0.1:4242\n"
        ),
        "{log}"
    );
    // stack-down finds the new serve among the groups it stops
    assert!(s.alive("serve"));
    let id = std::fs::read_to_string(s.dir().join("serve.id")).unwrap();
    let pids = std::fs::read_to_string(s.dir().join("pids")).unwrap();
    assert!(pids.ends_with(&id), "{id} in {pids}");
}

#[test]
fn a_failed_restart_fails_and_leaves_the_stand_as_it_is() {
    let mut s = Stand::new();
    s.spawn("github", "exec sleep 60");
    s.bin("echo 'binding 127.0.0.1:4242: address in use'; exit 1");
    // a stand-in for stack-down, which a failed restart must not run
    let down = s.state.path().join("scripts/stack-down.sh");
    std::fs::create_dir_all(down.parent().unwrap()).unwrap();
    std::fs::write(
        &down,
        "#!/usr/bin/env bash
touch \"$0.ran\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&down, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (code, _, err) = s.up(&format!(
        "ROOT={:?}; ready() {{ false; }}; restart_serve",
        s.state.path()
    ));
    assert_eq!(code, 1);
    assert!(!s.state.path().join("scripts/stack-down.sh.ran").exists());
    assert!(
        err.contains("serve exited") && err.contains("address in use"),
        "{err}"
    );
    assert!(s.dir().join("stack.env").exists() && s.dir().join("data").exists());
    assert!(s.alive("github"));
}

/// `SANDCASTLE_GITHUB_STOP` and `SANDCASTLE_GITHUB_START`, copied as stack-up
/// prints them and run from another directory with a bare environment, stop
/// the fake GitHub alone and start it again on the address stack.env records,
/// serving the same demo/repos; serve, the data and stack.env stay, and
/// stack-down finds the new process among the groups it stops. Meanwhile
/// stack-up would restore the stand, not rebuild it.
#[test]
fn the_printed_github_stop_and_start_restart_the_fake_github_on_its_address_keeping_the_stand() {
    let mut s = Stand::new();
    s.spawn("serve", "exec sleep 60");
    s.spawn("github", "exec sleep 60");
    std::fs::write(s.dir().join("data/journal"), "kept").unwrap();
    s.bin(r#"printf '%s\n' "$@" >"$0.$1"; echo "listening on ${*: -1}"; exec sleep 60"#);
    let env = std::fs::read_to_string(s.dir().join("stack.env")).unwrap();
    let copied = |key: &str| {
        env.lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .unwrap()
            .to_owned()
    };
    let run = |line: String| {
        let out = Command::new("sh")
            .args(["-c", &line])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{line}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run(copied("SANDCASTLE_GITHUB_STOP"));
    assert!(!s.alive("github"));
    assert!(s.alive("serve"));
    let plan = s.up("ready() { false; }; stand_plan").1;
    assert_eq!(plan, "restore", "the fake GitHub alone is gone");

    run(copied("SANDCASTLE_GITHUB_START"));
    assert!(s.alive("github") && s.alive("serve"));
    let repos = std::path::Path::new(ROOT).canonicalize().unwrap();
    let repos = repos.join("demo/repos");
    let ran = std::fs::read_to_string(s.dir().join("bin/sandcastle.fake-github")).unwrap();
    assert_eq!(
        ran.lines().collect::<Vec<_>>(),
        [
            "fake-github",
            "--repos",
            repos.to_str().unwrap(),
            "--repos",
            s.dir().join("control").to_str().unwrap(),
            "--repos",
            s.dir().join("platform").to_str().unwrap(),
            "--client-id",
            "Iv23.sandcastle-stand",
            "--client-secret-file",
            s.dir()
                .join("data/github-app-client-secret")
                .to_str()
                .unwrap(),
            "--webhook-url",
            "http://127.0.0.1:4242/github/webhook",
            "--webhook-secret-file",
            s.dir().join("data/github-webhook-secret").to_str().unwrap(),
            "--app-id",
            "4242",
            "--app-public-key-file",
            s.dir().join("github-app-public-key.pem").to_str().unwrap(),
            // the walks' stand: tokens of a few minutes, renewed before they expire
            "--token-lifetime",
            "8m",
            "--default-branches",
            s.dir().join("default-branches").to_str().unwrap(),
            "--listen",
            "127.0.0.1:1"
        ]
    );
    assert_eq!(
        std::fs::read_to_string(s.dir().join("data/journal")).unwrap(),
        "kept"
    );
    assert_eq!(
        std::fs::read_to_string(s.dir().join("stack.env")).unwrap(),
        env
    );
    let id = std::fs::read_to_string(s.dir().join("github.id")).unwrap();
    let pids = std::fs::read_to_string(s.dir().join("pids")).unwrap();
    assert!(pids.ends_with(&id), "{id} in {pids}");
}
