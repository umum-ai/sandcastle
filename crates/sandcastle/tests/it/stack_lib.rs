//! What `scripts/stack-lib.sh` derives from `EPIC_ID` for `stack-up` and
//! `stack-down`: the data directory, the Docker label and the pattern that
//! selects the instance's processes. Ports are not derived: each daemon binds
//! port 0 and the system gives it a free one.

use std::{path::Path, process::Command};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// Sources stack-lib.sh with `EPIC_ID` (unset for `None`) and runs `script`.
fn lib(epic_id: Option<&str>, script: &str) -> (i32, String) {
    let mut bash = Command::new("bash");
    bash.arg("-c")
        .arg(format!("source scripts/stack-lib.sh; {script}"))
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", "/state")
        .env_remove("EPIC_ID")
        .env_remove("SANDCASTLE_TTL")
        .env_remove("SANDCASTLE_EXPIRY_INTERVAL")
        .env_remove("SANDCASTLE_STAGINGS");
    if let Some(id) = epic_id {
        bash.env("EPIC_ID", id);
    }
    let out = bash.output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    (out.status.code().unwrap(), text.trim().into())
}

fn derived(epic_id: Option<&str>) -> Vec<String> {
    let (code, out) = lib(
        epic_id,
        r#"printf '%s\n' "$STACK_DIR" "$INSTANCE_LABEL" "$BIN""#,
    );
    assert_eq!(code, 0);
    out.lines().map(str::to_owned).collect()
}

#[test]
fn an_unset_id_gives_the_default_instance() {
    assert_eq!(
        derived(None),
        [
            "/state/sandcastle/stacks/default",
            "sandcastle-instance=default",
            "/state/sandcastle/stacks/default/bin/sandcastle",
        ]
    );
}

#[test]
fn two_ids_share_nothing() {
    let (a, b) = (derived(Some("epic-a")), derived(Some("epic-a-2")));
    for (a, b) in a.iter().zip(&b) {
        assert_ne!(a, b);
        assert!(!b.starts_with(&format!("{a}/")) && !a.starts_with(&format!("{b}/")));
    }
}

#[test]
fn an_invalid_id_is_refused() {
    for bad in ["", "Epic", "-a", "a_b", "a/b", &"a".repeat(41)] {
        assert_eq!(lib(Some(bad), "true").0, 2, "{bad:?}");
    }
}

#[test]
fn the_cleanup_of_one_id_selects_none_of_another() {
    // stack-down signals the processes whose command line matches BIN_RE
    // (pkill -f, an ERE) and removes the Docker objects with INSTANCE_LABEL.
    let matches = |id: &str, cmdline: &str| {
        let script = format!(r"[[ {cmdline:?} =~ $BIN_RE ]] && echo yes || echo no");
        lib(Some(id), &script).1 == "yes"
    };
    let bin = |id: &str| format!("/state/sandcastle/stacks/{id}/bin/sandcastle");
    assert!(matches("a", &format!("{} converge --name demo", bin("a"))));
    assert!(matches("a", &bin("a")));
    for other in ["a-2", "b", "aa"] {
        assert!(
            !matches("a", &format!("{} serve --settings x", bin(other))),
            "{other}"
        );
    }
    assert!(!matches("a", &format!("{}-old serve", bin("a"))));
    assert!(!matches("a", &format!("vim {}", bin("a"))));
    assert_ne!(derived(Some("a"))[1], derived(Some("a-2"))[1]);
}

/// The config `stack_control` writes, parsed as `serve` parses it.
fn config(env: &[(&str, &str)]) -> sandcastle_core::config::Config {
    let text = lib_out("stack_control host", env);
    sandcastle_core::config::Config::from_yaml(&text).unwrap()
}

/// The instance settings `stack_settings` writes, parsed as `serve` parses
/// them.
fn settings() -> sandcastle_core::config::Settings {
    let text = lib_out("stack_settings 4242 http://gh reg:5000", &[]);
    sandcastle_core::config::Settings::from_yaml(&text).unwrap()
}

/// The output of `script` after `stack-lib.sh` for the instance `epic-a`,
/// with the default limits but those `env` sets; it holds no token.
fn lib_out(script: &str, env: &[(&str, &str)]) -> String {
    let mut bash = Command::new("bash");
    bash.arg("-c")
        .arg(format!(
            "source scripts/stack-lib.sh; check_limits && {script}"
        ))
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", "/state")
        .env("EPIC_ID", "epic-a")
        .env_remove("SANDCASTLE_TTL")
        .env_remove("SANDCASTLE_EXPIRY_INTERVAL")
        .env_remove("SANDCASTLE_STAGINGS")
        .envs(env.iter().copied());
    let out = bash.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.contains("tokens"), "{text}");
    text
}

#[test]
fn the_config_gives_web_its_module_directory() {
    let c = config(&[]);
    let modules: Vec<_> = c
        .services
        .iter()
        .filter_map(|(n, s)| Some((n.as_str(), s.module.as_deref()?)))
        .collect();
    assert_eq!(modules, [("web", "deploy")]);
}

#[test]
fn the_config_holds_the_three_services_and_the_limits() {
    use sandcastle_local::fake_github::{ISSUE_REPO_PERMISSIONS, USERS};
    use std::time::Duration;
    let c = config(&[]);
    let settings = settings();
    // serve's URL is the tokens' issuer and audience; demo-agent, the
    // approver and demo-reader (no write access to the demo repository of
    // the issues) are allowed, demo-outsider is not (the approvers are in
    // serve's environment)
    assert_eq!(settings.public_url, "http://127.0.0.1:4242");
    assert_eq!(
        (
            settings.control.repo.as_str(),
            settings.control.path.as_str()
        ),
        ("demo/control", "sandcastle.yaml")
    );
    assert_eq!(c.allow, ["demo-agent", "demo-approver", "demo-reader"]);
    // the fake GitHub's permissions on demo/hello: of those allowed, only
    // demo-reader lacks write access; demo-outsider has it
    assert_eq!(
        ISSUE_REPO_PERMISSIONS.map(|(l, _)| l),
        USERS.map(|(l, _)| l)
    );
    let permission = |login: &str| {
        ISSUE_REPO_PERMISSIONS
            .iter()
            .find(|(l, _)| *l == login)
            .unwrap()
            .1
    };
    assert_eq!(
        c.allow.iter().map(|l| permission(l)).collect::<Vec<_>>(),
        ["write", "admin", "read"]
    );
    assert_eq!(permission("demo-outsider"), "write");
    assert_eq!(
        c.services.keys().collect::<Vec<_>>(),
        ["hello", "site", "web"]
    );
    assert_eq!(
        c.repos,
        [
            "demo/infra",
            "demo/hello",
            "demo/web",
            "demo/site",
            "demo/modules"
        ]
    );
    // the site is an asset bundle of its `assets` stage, keyed per staging
    let site = &c.services["site"].build;
    assert_eq!(site.output, sandcastle_core::config::Output::Assets);
    assert_eq!(site.target.as_deref(), Some("assets"));
    assert_eq!(site.args_for("demo-1")["STAGING"], "demo-1");
    let local = settings.cloud.local.unwrap();
    assert_eq!(local.instance, "epic-a");
    assert_eq!(local.registry.as_deref(), Some("reg:5000"));
    assert_eq!(
        local.registry_container.as_deref(),
        Some("sandcastle-registry-epic-a")
    );
    assert_eq!(c.limits.ttl, Duration::from_hours(72));
    assert_eq!(c.limits.expiry_interval, Duration::from_secs(300));
    assert_eq!(c.limits.stagings, 6);
    let c = config(&[
        ("SANDCASTLE_TTL", "2m"),
        ("SANDCASTLE_EXPIRY_INTERVAL", "30s"),
        ("SANDCASTLE_STAGINGS", "3"),
    ]);
    assert_eq!(c.limits.ttl, Duration::from_secs(120));
    assert_eq!(c.limits.expiry_interval, Duration::from_secs(30));
    assert_eq!(c.limits.stagings, 3);
}

/// The `stack-up` entry of t3.json, as the workflow runs it in a bare
/// environment, starts the stand with 2m, 30s and 3.
#[test]
fn the_t3_entry_starts_the_stand_with_short_limits() {
    let t3: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{ROOT}/t3.json")).unwrap()).unwrap();
    let entry = t3["scripts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "stack-up")
        .unwrap();
    let command = entry["command"].as_str().unwrap();
    assert_eq!(
        command,
        "env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh"
    );

    // The entry's own environment in an empty one, with stack-up's limit
    // check, config and printed values in place of the start of services.
    let prefix = command.strip_suffix("./scripts/stack-up.sh").unwrap();
    let in_entry = |script: &str| {
        let line =
            format!("{prefix}bash -c 'source scripts/stack-lib.sh; check_limits && {script}'");
        let out = Command::new("sh")
            .args(["-c", &line])
            .current_dir(ROOT)
            .env_clear()
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{line}: {stderr}");
        String::from_utf8(out.stdout).unwrap()
    };
    // The documented walks start the stand as the entry does: the expiry
    // walks wait for a pass on its 2-minute TTL.
    for doc in ["demo/README.md"] {
        let text = std::fs::read_to_string(format!("{ROOT}/{doc}")).unwrap();
        let starts: Vec<_> = text
            .lines()
            .filter(|l| l.contains("./scripts/stack-up.sh)\""))
            .collect();
        assert!(!starts.is_empty(), "{doc} starts no stand");
        for line in starts {
            let start = format!("eval \"$(EPIC_ID=… {command})\"");
            assert!(line.contains(&start), "{doc}: {line}");
        }
    }

    let config = in_entry("stack_control host");
    let c = sandcastle_core::config::Config::from_yaml(&config).unwrap();
    assert_eq!(c.limits.ttl, std::time::Duration::from_secs(120));
    assert_eq!(c.limits.expiry_interval, std::time::Duration::from_secs(30));
    assert_eq!(c.limits.stagings, 3);
    let printed = in_entry("stack_env 8080 http://gh tok reg:5000");
    for line in [
        "SANDCASTLE_TTL=2m",
        "SANDCASTLE_EXPIRY_INTERVAL=30s",
        "SANDCASTLE_STAGINGS=3",
        "SANDCASTLE_URL=http://127.0.0.1:8080",
        "SANDCASTLE_MCP_URL=http://127.0.0.1:8080/mcp",
        "SANDCASTLE_REST_URL=http://127.0.0.1:8080/v1",
        "SANDCASTLE_TOKEN=tok",
        "SANDCASTLE_REGISTRY=reg:5000",
        "SANDCASTLE_REGISTRY_CONTAINER=sandcastle-registry-default",
    ] {
        assert!(printed.lines().any(|l| l == line), "{line} in {printed}");
    }
}

/// What stack-up prints with the script's own defaults and an override.
#[test]
fn stack_up_prints_the_limits_in_effect() {
    let printed = |env: &str| {
        let script = "source scripts/stack-lib.sh; check_limits && stack_env 1 gh tok reg:5000";
        lib(Some("a"), &format!("{env} bash -c '{script}'")).1
    };
    let defaults = printed("");
    for line in [
        "SANDCASTLE_TTL=72h",
        "SANDCASTLE_EXPIRY_INTERVAL=5m",
        "SANDCASTLE_STAGINGS=6",
    ] {
        assert!(defaults.lines().any(|l| l == line), "{line} in {defaults}");
    }
    assert!(
        defaults
            .lines()
            .any(|l| l.starts_with("SANDCASTLE_REGISTRY_BLOB=") && l.ends_with("/registry-blob")),
        "{defaults}"
    );
    let set = printed("SANDCASTLE_STAGINGS=4");
    assert!(set.lines().any(|l| l == "SANDCASTLE_STAGINGS=4"), "{set}");
}

/// The file `path` holding `script`, executable, in directories made for it.
fn executable(path: &std::path::Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// `SANDCASTLE_RECONCILE`, copied as printed, or run as a path or with `eval`
/// once the printed values are evaluated, runs the stand's own binary with its
/// settings.yaml and serve's tool environment: the PATH stack-up had (where
/// serve's executions find buildx, tofu and docker) with its relative
/// entries made absolute, and the variables that choose Docker's daemon and
/// configuration: a relative config directory made absolute, the named
/// context kept, and the endpoint serve had unset left unset. It does so also
/// when the state directory has a space in it, and the same from another
/// directory in a shell whose environment has none of those, or another
/// Docker endpoint.
#[test]
fn stack_env_prints_the_reconcile_command_of_the_stand() {
    let state = tempfile::tempdir().unwrap();
    let state = state.path().join("with space");
    let tmp = tempfile::tempdir().unwrap();
    // stack-up's directory, with a tool found through a relative PATH entry
    let launch = tempfile::tempdir().unwrap();
    let launch = launch.path().canonicalize().unwrap();
    executable(
        &launch.join("tools/buildx"),
        "#!/bin/sh\necho buildx found\n",
    );
    let tools = "/opt/mise/installs/opentofu/bin:/usr/bin:/bin";
    std::fs::create_dir_all(launch.join("docker-conf")).unwrap();
    std::fs::write(
        launch.join("docker-conf/config.json"),
        "{\"currentContext\":\"x\"}",
    )
    .unwrap();
    let script =
        format!("source {ROOT}/scripts/stack-lib.sh\nstack_scripts\nstack_env 1 gh tok reg:5000");
    let out = Command::new("bash")
        .args(["-c", &script])
        .current_dir(&launch)
        .env_clear()
        .env("XDG_STATE_HOME", &state)
        .env("TMPDIR", tmp.path())
        .env("EPIC_ID", "t")
        .env("PATH", format!("tools:{tools}"))
        .env("DOCKER_CONFIG", "docker-conf")
        .env("DOCKER_CONTEXT", "rootless")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let printed = String::from_utf8(out.stdout).unwrap();
    // The stand's binary, here one that prints its PATH, Docker endpoint,
    // context and config, directory, what buildx answers and its argv.
    let stand = state.join("sandcastle/stacks/t");
    executable(
        &stand.join("bin/sandcastle"),
        concat!(
            "#!/bin/sh\necho \"$PATH\"; echo \"${DOCKER_HOST-unset}\"; echo \"$DOCKER_CONTEXT\"\n",
            "cat \"$DOCKER_CONFIG/config.json\"; echo; pwd; buildx; printf '%s\\n' \"$@\"\n",
        ),
    );
    let elsewhere = tempfile::tempdir().unwrap();
    // the value as printed after `SANDCASTLE_RECONCILE=`, copied into a shell
    let copied = printed
        .lines()
        .find_map(|l| l.strip_prefix("SANDCASTLE_RECONCILE="))
        .unwrap();
    // the stand's directory needs quoting: the printed path is a link under TMPDIR
    assert!(copied.starts_with(tmp.path().to_str().unwrap()), "{copied}");
    // the printed values evaluated, then the value run as a path or evaluated
    let quoted = r#"eval "$printed"; "$SANDCASTLE_RECONCILE""#;
    let evaluated = r#"eval "$printed"; eval "$SANDCASTLE_RECONCILE""#;
    for (shell, line) in [
        ("bash", quoted),
        ("sh", quoted),
        ("bash", evaluated),
        ("sh", evaluated),
        ("bash", copied),
        ("sh", copied),
    ] {
        // another directory, an environment with only a bare PATH and a
        // Docker endpoint of the caller's
        let out = Command::new(shell)
            .args(["-c", line])
            .current_dir(elsewhere.path())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("DOCKER_HOST", "tcp://elsewhere:2375")
            .env("printed", &printed)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{shell}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let lines: Vec<String> = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        let dir = elsewhere.path().canonicalize().unwrap();
        let path = format!("{}/tools:{tools}", launch.display());
        assert_eq!(
            lines,
            [
                path.as_str(),
                "unset",
                "rootless",
                r#"{"currentContext":"x"}"#,
                dir.to_str().unwrap(),
                "buildx found",
                "reconcile",
                "--settings",
                stand.join("settings.yaml").to_str().unwrap(),
            ],
            "{shell}: {line}"
        );
    }
}

/// A PATH's relative entries, an empty one among them, are made absolute
/// against the current directory; absolute ones are kept as they are.
#[test]
fn absolute_path_anchors_relative_entries_in_the_current_directory() {
    let (code, out) = lib(None, r#"cd /tmp && absolute_path "a/b::/usr/bin:.:""#);
    assert_eq!(code, 0);
    assert_eq!(out, "/tmp/a/b:/tmp:/usr/bin:/tmp/.:/tmp");
}

#[test]
fn a_limit_that_is_no_duration_is_refused() {
    for env in [
        "SANDCASTLE_TTL=3d",
        "SANDCASTLE_EXPIRY_INTERVAL=0s",
        "SANDCASTLE_TTL=0m0s",
        "SANDCASTLE_TTL=",
        "SANDCASTLE_EXPIRY_INTERVAL=",
        "SANDCASTLE_STAGINGS=0",
        "SANDCASTLE_STAGINGS=",
        "SANDCASTLE_STAGINGS=-1",
        "SANDCASTLE_STAGINGS=3x",
    ] {
        let script = format!("{env}; source scripts/stack-lib.sh; check_limits");
        assert_eq!(lib(Some("a"), &script).0, 2, "{env}");
    }
}

/// A stand of `EPIC_ID` `t` under a state directory of the test's own, saved
/// as stack-up saves it (serve on port 4242), with processes of the test in
/// the roles of serve and the fake GitHub; dropping it kills their groups.
struct Stand {
    state: tempfile::TempDir,
    /// `XDG_STATE_HOME` of `lib`: the state directory, or a directory in it.
    home: std::path::PathBuf,
    children: Vec<std::process::Child>,
}

impl Stand {
    fn new() -> Self {
        Self::with(4242, "http://127.0.0.1:1")
    }

    /// A stand whose serve has the port `serve` and whose fake GitHub the URL
    /// `github`.
    fn with(serve: u16, github: &str) -> Self {
        Self::under(None, serve, github)
    }

    /// The same, with `lib`'s `XDG_STATE_HOME` the directory `sub` of the
    /// state directory, if given.
    fn under(sub: Option<&str>, serve: u16, github: &str) -> Self {
        let state = tempfile::tempdir().unwrap();
        let home = sub.map_or_else(|| state.path().to_owned(), |sub| state.path().join(sub));
        let stand = Self {
            state,
            home,
            children: Vec::new(),
        };
        let dir = stand.dir();
        for sub in ["bin", "logs", "data"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(dir.join("settings.yaml"), "version: 1\n").unwrap();
        let (code, _, err) = stand.lib(&format!(
            r#"stack_scripts && stack_env {serve} {github} tok 127.0.0.1:4243 >"$STACK_DIR/stack.env""#
        ));
        assert_eq!(code, 0, "{err}");
        stand
    }

    fn dir(&self) -> std::path::PathBuf {
        self.home.join("sandcastle/stacks/t")
    }

    /// Runs `script` after stack-lib.sh: its code, stdout and stderr.
    fn lib(&self, script: &str) -> (i32, String, String) {
        let out = Command::new("bash")
            .arg("-c")
            .arg(format!("source scripts/stack-lib.sh; {script}"))
            .current_dir(ROOT)
            .env("XDG_STATE_HOME", &self.home)
            // where stand scripts are linked when the stand's directory needs quoting
            .env("TMPDIR", self.state.path())
            .env("EPIC_ID", "t")
            // only a fresh start of stack-up tears down: an inherited value does not count
            .env("TEARDOWN", "1")
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap().trim().to_owned();
        (
            out.status.code().unwrap(),
            text(out.stdout),
            text(out.stderr),
        )
    }

    /// Runs `script` as stack-up does on a saved stand: after stack-lib.sh
    /// and the stand's stack.env, its polling loops spinning instead of
    /// sleeping.
    fn up(&self, script: &str) -> (i32, String, String) {
        self.lib(&format!(
            r#"source "$STACK_DIR/stack.env"; deadline=$((SECONDS + 10)); pause() {{ :; }}; {script}"#
        ))
    }

    /// Starts `bash -c script` leading a process group of its own, as
    /// stack-up starts each process, and records it as `role`.
    fn spawn(&mut self, role: &str, script: &str) -> u32 {
        use std::os::unix::process::CommandExt;
        let child = Command::new("bash")
            .args(["-c", script])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        self.children.push(child);
        let record = format!(r#"echo "{pid} $(started {pid})" >"$STACK_DIR/{role}.id""#);
        assert_eq!(self.lib(&record).0, 0);
        pid
    }

    /// Kills the leader `pid` alone (as `kill -9 <pid>`) and leaves it a
    /// zombie: dead, not reaped yet, its pid and start still in `ps`.
    fn kill_leader(&mut self, pid: u32) {
        self.child(pid).kill().unwrap();
        // SIGKILL is delivered asynchronously: wait for the exit, leaving it unreaped (WNOWAIT)
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let waited = unsafe {
            libc::waitid(
                libc::P_PID,
                pid,
                &raw mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        assert_eq!(waited, 0, "{}", std::io::Error::last_os_error());
        let state = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        assert!(String::from_utf8(state.stdout).unwrap().starts_with('Z'));
    }

    fn reap(&mut self, pid: u32) {
        self.child(pid).wait().unwrap();
    }

    fn child(&mut self, pid: u32) -> &mut std::process::Child {
        self.children.iter_mut().find(|c| c.id() == pid).unwrap()
    }

    fn alive(&self, role: &str) -> bool {
        self.lib(&format!("alive {role}")).0 == 0
    }

    /// The stand's copy of the binary: a script of the test.
    fn bin(&self, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let bin = self.dir().join("bin/sandcastle");
        std::fs::write(&bin, format!("#!/usr/bin/env bash\n{script}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        let recorded = std::fs::read_to_string(self.dir().join("pids")).unwrap_or_default();
        let groups = recorded.lines().filter_map(|l| l.split(' ').next());
        let children: Vec<String> = self.children.iter().map(|c| c.id().to_string()).collect();
        for group in groups.chain(children.iter().map(String::as_str)) {
            let _ = Command::new("kill")
                .args(["-s", "KILL", "--", &format!("-{group}")])
                .output();
        }
        for child in &mut self.children {
            let _ = child.wait();
        }
    }
}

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
            "--bot-token-file",
            s.dir().join("data/github-bot-token").to_str().unwrap(),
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

/// A registry double serving the OCI Distribution API's `GET
/// /v2/<name>/manifests/<digest>`: 200 with the manifest for the one it
/// holds, 404 for any other. Answers `n` requests, recording each request
/// line, then ends.
fn registry_double(holds: &'static str, n: usize) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..n {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let first = first.trim_end().to_owned();
            let path = format!("GET /v2/{holds} HTTP/1.1").replace('@', "/manifests/");
            let (status, body) = if first == path {
                (
                    "200 OK",
                    r#"{"mediaType":"application/vnd.oci.image.manifest.v1+json"}"#,
                )
            } else {
                (
                    "404 Not Found",
                    r#"{"errors":[{"code":"MANIFEST_UNKNOWN"}]}"#,
                )
            };
            write!(
                conn,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            seen.push(first);
        }
        seen
    });
    (port, served)
}

/// `SANDCASTLE_REGISTRY_GET`, copied as printed and run from another directory
/// with a bare environment, asks the stand's registry for the manifest of the
/// full reference an event names (the registry's address, the repository and
/// the digest): it prints the manifest and succeeds when the registry has it,
/// fails naming the status when not, and refuses a reference that is not one.
#[test]
fn the_printed_registry_get_asks_the_stands_registry_for_a_reference() {
    const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let held: &'static str = Box::leak(format!("sandcastle/assets@{DIGEST}").into_boxed_str());
    let (port, served) = registry_double(held, 2);
    let s = Stand::new();
    let registry = format!("127.0.0.1:{port}");
    let (code, _, err) = s.lib(&format!(
        r#"stack_env 4242 http://127.0.0.1:1 tok {registry} >"$STACK_DIR/stack.env""#
    ));
    assert_eq!(code, 0, "{err}");
    let env = std::fs::read_to_string(s.dir().join("stack.env")).unwrap();
    let copied = env
        .lines()
        .find_map(|l| l.strip_prefix("SANDCASTLE_REGISTRY_GET="))
        .unwrap()
        .to_owned();
    let run = |reference: &str| {
        let out = Command::new("sh")
            .args(["-c", &format!("{copied} {reference}")])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (
            out.status.code().unwrap(),
            text(out.stdout),
            text(out.stderr),
        )
    };

    let (code, out, err) = run(&format!("{registry}/{held}"));
    assert_eq!(code, 0, "{err}");
    // the manifest's bytes exactly, so that they hash to the digest asked for
    assert_eq!(
        out,
        r#"{"mediaType":"application/vnd.oci.image.manifest.v1+json"}"#
    );
    let other = format!("{registry}/sandcastle/assets@sha256:{}", "b".repeat(64));
    let (code, _, err) = run(&other);
    assert_eq!(code, 1);
    assert!(err.contains("404"), "{err}");
    assert_eq!(
        served.join().unwrap(),
        [
            format!("GET /v2/sandcastle/assets/manifests/{DIGEST} HTTP/1.1"),
            format!(
                "GET /v2/sandcastle/assets/manifests/sha256:{} HTTP/1.1",
                "b".repeat(64)
            ),
        ]
    );
    for bad in [
        "",
        "sandcastle/assets@sha256:{DIGEST} extra",
        "sandcastle/assets",
        "sandcastle/assets:latest",
        "x@sha256:abc",
    ] {
        let bad = bad.replace("sha256:{DIGEST}", DIGEST);
        assert_eq!(run(&bad).0, 2, "{bad}");
    }
}

/// `registry_up` handles the registry's container with the docker the stand
/// saved (bin/tools), never the caller's, and stops at the first docker
/// command that fails: a failed volume create runs no container (docker would
/// make an unlabelled volume for it), a failed run fails the start.
#[test]
fn registry_up_uses_the_saved_docker_and_stops_at_its_first_failure() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let fake = |dir: &std::path::Path, script: &str| {
        std::fs::create_dir_all(dir).unwrap();
        let docker = dir.join("docker");
        std::fs::write(&docker, format!("#!/usr/bin/env bash\n{script}\n")).unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let saved = s.state.path().join("saved");
    let caller = s.state.path().join("caller");
    let log = s.state.path().join("docker.log");
    // no container yet; the daemon picks port 5555
    fake(
        &saved,
        r#"echo "$*" >>"$DOCKER_LOG"
[[ "$*" != "$FAIL"* ]] || exit 1
case "$1" in inspect) exit 1 ;; create) echo gate-id ;; port) echo 127.0.0.1:5555 ;; esac"#,
    );
    fake(&caller, r#"echo "caller $*" >>"$DOCKER_LOG"; exit 1"#);
    let (code, _, err) = s.lib(&format!(
        r#"export PATH={}:"$PATH"; stack_scripts"#,
        saved.display()
    ));
    assert_eq!(code, 0, "{err}");
    let up = |fail: &str| {
        let _ = std::fs::remove_file(&log);
        let (code, out, _) = s.lib(&format!(
            r#"export PATH={}:"$PATH" DOCKER_LOG={} FAIL={fail:?}; registry_up"#,
            caller.display(),
            log.display()
        ));
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        let calls: Vec<String> = calls
            .lines()
            .map(|l| l.split(' ').take(2).collect::<Vec<_>>().join(" "))
            .collect();
        (code, out, calls)
    };

    let (code, out, calls) = up("none");
    assert_eq!((code, out.as_str()), (0, "5555"));
    assert_eq!(
        calls,
        [
            "inspect -f",
            // decided again and started under the registry gate, released after
            "create --name",
            "inspect -f",
            "volume create",
            "run -d",
            "port sandcastle-registry-t",
            "rm -f",
            "run -d",
            "rm -v",
            "port sandcastle-registry-t"
        ]
    );
    let (code, _, calls) = up("volume create");
    assert_ne!(code, 0);
    assert_eq!(
        calls,
        [
            "inspect -f",
            "create --name",
            "inspect -f",
            "volume create",
            "rm -v"
        ]
    );
    let (code, _, calls) = up("run");
    assert_ne!(code, 0);
    assert_eq!(
        calls,
        [
            "inspect -f",
            "create --name",
            "inspect -f",
            "volume create",
            "run -d",
            "rm -v"
        ]
    );
}

/// The registry gate: a stopped registry is started only by the holder of
/// `<container>-gate`. While a reclamation holds it (dead or alive: its taker
/// starts the registry), or a live stack-up, `registry_up` returns 3 and
/// starts nothing; a gate a dead stack-up left is removed by its id and taken.
/// A running registry is left as it is, without the gate.
#[test]
fn registry_up_starts_a_stopped_registry_only_holding_the_gate() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let bin = s.state.path().join("fake");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("docker"),
        r#"#!/usr/bin/env bash
echo "$*" >>"$DOCKER_LOG"
case "$1 $3" in
  "inspect {{.State.Running}}") echo "$RUNNING" ;;
  "inspect {{.Id}}"*) [[ -z "$GATE" ]] || echo "$GATE" ;;
  "inspect "*) [[ -n "$GATE" ]] ;;
  "create "*) [[ -z "$GATE" ]] && echo mine ;;
  "rm "*) echo "$2" ;;
  "port "*) [[ -z "$STOPPED" ]] && echo 127.0.0.1:5555 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(bin.join("docker"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = s.state.path().join("docker.log");
    let up_on = |running: &str, gate: &str, call: &str| {
        let _ = std::fs::remove_file(&log);
        let (code, out, _) = s.lib(&format!(
            // the fake docker; a removed gate is gone for the next create
            r#"export PATH={}:"$PATH" DOCKER_LOG={} RUNNING={running} GATE={gate:?}
stand_docker() {{ if [[ "$1 $3" == "rm old-id" ]]; then GATE=""; fi; GATE="$GATE" docker "$@"; }}
{call}"#,
            bin.display(),
            log.display()
        ));
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        let calls: Vec<String> = calls
            .lines()
            .map(|l| l.split(' ').take(2).collect::<Vec<_>>().join(" "))
            .collect();
        (code, out, calls)
    };
    let up = |running: &str, gate: &str| up_on(running, gate, "registry_up");
    // running: no gate taken, nothing started
    let (code, out, calls) = up("true", "");
    assert_eq!((code, out.as_str()), (0, "5555"));
    assert_eq!(calls, ["inspect -f", "port sandcastle-registry-t"]);
    // a reclamation stops it right after the check, which clears its
    // published port: the saved port (print, restore) is not looked up
    let (code, out, calls) = up_on("true", "", "STOPPED=1 registry_up 4243");
    assert_eq!((code, out.as_str()), (0, "4243"));
    assert_eq!(calls, ["inspect -f"]);
    // stopped by hand, no gate: started under the gate
    let (code, _, calls) = up("false", "");
    assert_eq!(code, 0);
    assert_eq!(
        calls,
        [
            "inspect -f",
            "create --name",
            "inspect -f",
            "start sandcastle-registry-t",
            "rm -v",
            "port sandcastle-registry-t"
        ]
    );
    // a reclamation holds it, even one whose holder is dead
    for holder in ["1@1", "999999999@1"] {
        let (code, out, calls) = up("false", &format!("rec-id reclaim {holder}"));
        assert_eq!((code, out.as_str()), (3, ""));
        assert_eq!(calls, ["inspect -f", "create --name", "inspect -f"]);
    }
    // a live stack-up holds it: here this test's process
    let (code, me, _) = s.lib("proc_identity $PPID");
    assert_eq!(code, 0);
    assert!(me.starts_with(&format!("{}@", std::process::id())), "{me}");
    let (code, _, calls) = up("false", &format!("live-id stack-up {me}"));
    assert_eq!(code, 3);
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("rm") || c.starts_with("start"))
    );
    // a killed stack-up's gate is removed by its id, then taken
    let (code, _, calls) = up("false", "old-id stack-up 999999999@1");
    assert_eq!(code, 0);
    assert_eq!(
        calls,
        [
            "inspect -f",
            "create --name",
            "inspect -f",
            "rm -v",
            "create --name",
            "inspect -f",
            "start sandcastle-registry-t",
            "rm -v",
            "port sandcastle-registry-t"
        ]
    );
}

/// The stack-up gate is held by a worker that outlives a killed stack-up:
/// with the parent killed while docker blocks in `start`, the gate stays
/// held by a live holder (another stack-up leaves it alone), and the worker
/// releases it by id once the start has returned.
#[test]
fn the_gate_outlives_a_stack_up_killed_during_the_start() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let bin = s.state.path().join("fake");
    let d = s.state.path().join("d");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&d).unwrap();
    for fifo in ["started", "go", "released"] {
        assert!(
            Command::new("mkfifo")
                .arg(d.join(fifo))
                .status()
                .unwrap()
                .success()
        );
    }
    // the gate is a file naming its id, kind and holder; `start` blocks
    std::fs::write(
        bin.join("docker"),
        r#"#!/usr/bin/env bash
echo "$*" >>"$D/log"
case "$1 $3" in
  "inspect {{.State.Running}}") echo false ;;
  "inspect {{.Id}}"*) [[ -f "$D/gate" ]] && cat "$D/gate" ;;
  "inspect "*) [[ -f "$D/gate" ]] ;;
  "create "*)
    [[ ! -f "$D/gate" ]] || exit 1
    for a; do [[ "$a" != sandcastle-gate-holder=* ]] || h="${a#*=}"; done
    echo "mine stack-up $h" >"$D/gate" && echo mine ;;
  "start "*) echo started >"$D/started" && read -r _ <"$D/go" ;;
  "rm "*) rm "$D/gate" && echo released >"$D/released" ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(bin.join("docker"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let (code, _, err) = s.lib(&format!(
        r#"export PATH={}:"$PATH"; stack_scripts"#,
        bin.display()
    ));
    assert_eq!(code, 0, "{err}");
    let mut up = Command::new("bash")
        .args(["-c", "source scripts/stack-lib.sh; registry_up 4243"])
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", s.state.path())
        .env("EPIC_ID", "t")
        .env("D", &d)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::fs::read_to_string(d.join("started")).unwrap();
    up.kill().unwrap();
    up.wait().unwrap();

    let gate = std::fs::read_to_string(d.join("gate")).unwrap();
    let holder = gate.split_whitespace().nth(2).unwrap();
    assert!(!holder.starts_with(&format!("{}@", up.id())), "{gate}");
    let (code, (), ()) = Command::new("bash")
        .args(["-c", "source scripts/stack-lib.sh; registry_gate_take $$"])
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", s.state.path())
        .env("EPIC_ID", "t")
        .env("D", &d)
        .output()
        .map(|o| (o.status.code().unwrap(), (), ()))
        .unwrap();
    assert_eq!(code, 3, "a live worker holds the gate");

    std::fs::write(d.join("go"), "go\n").unwrap();
    std::fs::read_to_string(d.join("released")).unwrap();
    assert!(!d.join("gate").exists());
    let log = std::fs::read_to_string(d.join("log")).unwrap();
    assert!(log.lines().any(|l| l == "rm -v mine"), "{log}");
}

/// A stand stack-up would remove (the rebuild of a stand that does not
/// answer, the teardown of a fresh start that failed) is removed only while
/// stack-up holds the registry gate: while a reclamation holds it, nothing
/// of the stand is removed and stack-up fails. With the gate free, it is
/// taken before stack-down runs.
#[test]
fn a_held_gate_keeps_the_stand_from_its_teardown() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let bin = s.state.path().join("fake");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("docker"),
        r#"#!/usr/bin/env bash
echo "$*" >>"$DOCKER_LOG"
case "$1" in
  create) [[ -z "$GATE" ]] && echo mine || exit 1 ;;
  inspect) [[ -n "$GATE" ]] && echo "$GATE" || exit 1 ;;
  info) [[ -z "$NO_INFO" ]] || exit 1 ;; # stack-up goes no further than its teardown
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(bin.join("docker"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = s.state.path().join("docker.log");
    let (code, _, err) = s.lib(&format!(
        r#"export PATH={}:"$PATH"; stack_scripts"#,
        bin.display()
    ));
    assert_eq!(code, 0, "{err}");
    let calls = || {
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(&log);
        calls
            .lines()
            .map(|l| l.split(' ').take(2).collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
    };
    let reclaim = "rec-id reclaim 1@1";

    // rebuild: neither serve nor the fake GitHub of the saved stand answers
    let out = Command::new("bash")
        .arg("scripts/stack-up.sh")
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", s.state.path())
        .env("EPIC_ID", "t")
        .env("DOCKER_LOG", &log)
        .env("GATE", reclaim)
        .env("NO_INFO", "1")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("left as it is"), "{err}");
    assert_eq!(calls(), ["create --name", "inspect -f"]);
    assert!(s.dir().join("stack.env").exists());

    // a fresh start that failed, with TEARDOWN set
    let (code, _, err) = s.up(&format!(
        r#"export GATE={reclaim:?} DOCKER_LOG={}; TEARDOWN=1; fail "it broke""#,
        log.display()
    ));
    assert_eq!(code, 1, "{err}");
    assert_eq!(calls(), ["create --name", "inspect -f"]);
    assert!(s.dir().join("stack.env").exists());

    // the gate free: taken, then stack-down removes the stand (and the gate)
    let (code, _, err) = s.up(&format!(
        r"export GATE= DOCKER_LOG={}; teardown",
        log.display()
    ));
    assert_eq!(code, 0, "{err}");
    let calls = calls();
    assert_eq!(calls[..2], ["create --name", "info"]);
    assert!(!s.dir().exists());
}

/// The printed registry-blob reads the registry's volume through the saved
/// docker, read-only, with its own probe (run here by the docker double on a
/// directory standing for the volume): stored with its bytes (0), not stored
/// only for a confirmed missing file (1), a malformed digest (2), a volume
/// that could not be read or a lookup that failed otherwise (3).
#[test]
fn the_printed_registry_blob_tells_whether_the_storage_holds_a_digest() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let bin = s.state.path().join("fake");
    let volume = s.state.path().join("volume");
    std::fs::create_dir_all(&bin).unwrap();
    // docker run ... --entrypoint sh <image> -c <probe> sh <path>: the probe
    // runs with the path under the volume's directory
    std::fs::write(
        bin.join("docker"),
        r#"#!/usr/bin/env bash
echo "$*" >>"$DOCKER_LOG"
[[ -z "$BROKEN" ]] || exit 1
exec sh -c "${@: -3:1}" sh "$VOLUME${@: -1}"
"#,
    )
    .unwrap();
    std::fs::set_permissions(bin.join("docker"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let blobs = volume.join("var/lib/registry/docker/registry/v2/blobs/sha256");
    let hex = |p: &str| format!("{p}{}", "0".repeat(62));
    // ab…: 42 bytes; ee…: empty; cd…: none; ef: a file where a directory is
    for (p, size) in [("ab", 42), ("ee", 0)] {
        std::fs::create_dir_all(blobs.join(p).join(hex(p))).unwrap();
        std::fs::write(blobs.join(p).join(hex(p)).join("data"), vec![0; size]).unwrap();
    }
    std::fs::write(blobs.join("ef"), "").unwrap();
    let log = s.state.path().join("docker.log");
    let (code, _, err) = s.lib(&format!(
        r#"export PATH={}:"$PATH"; stack_scripts"#,
        bin.display()
    ));
    assert_eq!(code, 0, "{err}");
    let blob = |arg: &str, broken: &str| {
        let out = Command::new(s.dir().join("registry-blob"))
            .arg(arg)
            .env("DOCKER_LOG", &log)
            .env("BROKEN", broken)
            .env("VOLUME", &volume)
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
        )
    };
    let d = |p: &str| format!("sha256:{}", hex(p));
    assert_eq!(blob(&d("ab"), ""), (0, format!("{} stored 42\n", d("ab"))));
    assert_eq!(blob(&d("ee"), ""), (0, format!("{} stored 0\n", d("ee"))));
    assert_eq!(blob(&d("cd"), ""), (1, format!("{} not stored\n", d("cd"))));
    assert_eq!(blob(&d("ef"), ""), (3, String::new()));
    assert_eq!(blob("sha256:zz", "").0, 2);
    assert_eq!(blob(&d("ab"), "1").0, 3);
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(
        calls.lines().all(|l| l.starts_with(
            "run --rm --label sandcastle-instance=t --volumes-from sandcastle-registry-t:ro "
        )),
        "{calls}"
    );
}

/// stack-down removes the instance's labelled containers and volumes (the
/// registry's among them) on the daemon the stand saved (bin/tools), even
/// when the caller's docker reaches another daemon that holds none of them,
/// and when `docker context use` has since made another context current.
#[test]
fn stack_down_removes_the_registry_through_the_saved_docker() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let fake = |dir: &std::path::Path, script: &str| {
        std::fs::create_dir_all(dir).unwrap();
        let docker = dir.join("docker");
        std::fs::write(&docker, format!("#!/usr/bin/env bash\n{script}\n")).unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let saved = s.state.path().join("saved");
    let caller = s.state.path().join("caller");
    let log = s.state.path().join("docker.log");
    // as docker does, DOCKER_CONTEXT or else the config's current context;
    // only the context `stand` holds the instance's objects
    fake(
        &saved,
        r#"ctx="${DOCKER_CONTEXT:-$(sed -n 's/.*"currentContext":"\([^"]*\)".*/\1/p' "$DOCKER_CONFIG/config.json")}"
[[ "$1 $2" != "context show" ]] || { echo "$ctx"; exit; }
echo "$ctx $*" >>"$DOCKER_LOG"
[[ "$ctx" == stand ]] || exit 0
case "$1 $2" in "ps -aq") printf '%s\n' registry-id gate-id collector-id ;; "volume ls") echo sandcastle-registry-t ;; esac"#,
    );
    // reachable, and holding nothing of the instance
    fake(&caller, r#"echo "caller $*" >>"$DOCKER_LOG""#);
    let conf = s.state.path().join("docker-conf");
    std::fs::create_dir_all(&conf).unwrap();
    let current = |ctx: &str| {
        std::fs::write(
            conf.join("config.json"),
            format!(r#"{{"currentContext":"{ctx}"}}"#),
        )
        .unwrap();
    };
    current("stand");
    let (code, _, err) = s.lib(&format!(
        r#"unset DOCKER_HOST DOCKER_CONTEXT; export PATH={}:"$PATH" DOCKER_CONFIG={}; stack_scripts"#,
        saved.display(),
        conf.display()
    ));
    assert_eq!(code, 0, "{err}");
    // `docker context use other` after the stand was made
    current("other");

    let out = Command::new("bash")
        .arg("scripts/stack-down.sh")
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", s.state.path())
        .env("EPIC_ID", "t")
        .env("DOCKER_LOG", &log)
        .env(
            "PATH",
            format!("{}:{}", caller.display(), std::env::var("PATH").unwrap()),
        )
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = std::fs::read_to_string(&log).unwrap();
    let calls: Vec<&str> = calls.lines().collect();
    let label = "label=sandcastle-instance=t";
    assert_eq!(
        calls,
        [
            "stand info".to_owned(),
            format!("stand ps -aq --filter {label}"),
            // the registry, the registry gate and a collector, all labelled
            // with the instance
            "stand rm -fv registry-id gate-id collector-id".to_owned(),
            format!("stand images -q --filter {label}"),
            format!("stand volume ls -q --filter {label}"),
            "stand volume rm -f sandcastle-registry-t".to_owned(),
            format!("stand network ls -q --filter {label}"),
        ]
    );
    assert!(!s.dir().exists());
}

/// A fresh serve starts as a restarted one does (`serve_start`, through
/// bin/run): after `docker context use other`, its docker commands and the
/// printed reconcile command still reach the context the stand was made in.
#[test]
fn a_fresh_serve_and_reconcile_keep_the_docker_context_of_the_stand() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let fake = s.state.path().join("fake");
    std::fs::create_dir_all(&fake).unwrap();
    // as docker does, DOCKER_CONTEXT or else the config's current context
    std::fs::write(
        fake.join("docker"),
        r#"#!/usr/bin/env bash
echo "${DOCKER_CONTEXT:-$(sed -n 's/.*"currentContext":"\([^"]*\)".*/\1/p' "$DOCKER_CONFIG/config.json")}"
"#,
    )
    .unwrap();
    std::fs::set_permissions(fake.join("docker"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let conf = s.state.path().join("docker-conf");
    std::fs::create_dir_all(&conf).unwrap();
    let current = |ctx: &str| {
        let json = format!(r#"{{"currentContext":"{ctx}"}}"#);
        std::fs::write(conf.join("config.json"), json).unwrap();
    };
    let shell = format!(
        r#"unset DOCKER_HOST DOCKER_CONTEXT; export PATH={}:"$PATH" DOCKER_CONFIG={}"#,
        fake.display(),
        conf.display()
    );
    current("stand");
    let (code, _, err) = s.lib(&format!("{shell}; stack_scripts"));
    assert_eq!(code, 0, "{err}");
    current("other");
    s.bin(concat!(
        r#"docker context show >"$0.$1"; [[ $1 == serve ]] || exit 0; "#,
        r#"echo "listening on ${*: -1}"; exec sleep 60"#
    ));

    let (code, port, err) = s.up(&format!("{shell}; serve_fresh http://gh reg:5000"));
    assert_eq!(code, 0, "{err}");
    assert!(port.parse::<u16>().is_ok(), "{port}");
    assert_eq!(registry_of(&s), "reg:5000");
    let (code, _, err) = s.up(&format!(r#"{shell}; "$SANDCASTLE_RECONCILE""#));
    assert_eq!(code, 0, "{err}");
    let ran = |cmd: &str| std::fs::read_to_string(s.dir().join(format!("bin/sandcastle.{cmd}")));
    assert_eq!(ran("serve").unwrap(), "stand\n");
    assert_eq!(ran("reconcile").unwrap(), "stand\n");
    // stack-up starts serve no other way
    let up = std::fs::read_to_string(format!("{ROOT}/scripts/stack-up.sh")).unwrap();
    assert!(up.contains(r#"SERVE_PORT="$(serve_fresh "#), "{up}");
    assert!(!up.contains("start serve"), "{up}");
}

/// With the built-in `default` context in effect (no `contexts/` under
/// `DOCKER_CONFIG`; `DOCKER_CONTEXT` unset or `default`, `DOCKER_HOST` unset or
/// set), the stand pins the daemon as `DOCKER_HOST` (the inspected endpoint, or
/// the caller's `DOCKER_HOST`), never `DOCKER_CONTEXT=default`, which tofu's
/// docker provider cannot look up and puts before `DOCKER_HOST`; after `docker
/// context use other`, serve, reconcile and bin/tools still reach it.
#[test]
fn the_default_context_is_pinned_by_its_endpoint() {
    let inspected = "unix:///var/run/docker.sock";
    default_context_pinned_by_its_endpoint("unset DOCKER_HOST DOCKER_CONTEXT", inspected);
    default_context_pinned_by_its_endpoint(
        "unset DOCKER_HOST; export DOCKER_CONTEXT=default",
        inspected,
    );
    default_context_pinned_by_its_endpoint(
        "export DOCKER_HOST=unix:///run/explicit.sock DOCKER_CONTEXT=default",
        "unix:///run/explicit.sock",
    );
}

fn default_context_pinned_by_its_endpoint(select: &str, endpoint: &str) {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let fake = s.state.path().join("fake");
    std::fs::create_dir_all(&fake).unwrap();
    // as docker does: DOCKER_HOST, else DOCKER_CONTEXT, else the config's
    // current context, else `default`
    std::fs::write(
        fake.join("docker"),
        r#"#!/usr/bin/env bash
ctx="${DOCKER_CONTEXT:-$(sed -n 's/.*"currentContext":"\([^"]*\)".*/\1/p' "$DOCKER_CONFIG/config.json" 2>/dev/null)}"
case "$1 $2" in
  "context show") echo "${ctx:-default}" ;;
  "context inspect") [[ $3 == default ]] && echo unix:///var/run/docker.sock ;;
  *) echo "${DOCKER_HOST:-context ${ctx:-default}}" ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(fake.join("docker"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let conf = s.state.path().join("docker-conf");
    std::fs::create_dir_all(&conf).unwrap();
    let shell = format!(
        r#"{select}; export PATH={}:"$PATH" DOCKER_CONFIG={}"#,
        fake.display(),
        conf.display()
    );
    let (code, _, err) = s.lib(&format!("{shell}; stack_scripts"));
    assert_eq!(code, 0, "{err}");
    for script in ["bin/run", "bin/tools"] {
        let text = std::fs::read_to_string(s.dir().join(script)).unwrap();
        assert!(!text.contains("DOCKER_CONTEXT="), "{script}: {text}");
        assert!(
            text.contains(&format!(" DOCKER_HOST={endpoint}")),
            "{script}: {text}"
        );
    }
    // `docker context use other` after the stand was made
    std::fs::write(conf.join("config.json"), r#"{"currentContext":"other"}"#).unwrap();
    s.bin(concat!(
        r#"docker where >"$0.$1"; [[ $1 == serve ]] || exit 0; "#,
        r#"echo "listening on ${*: -1}"; exec sleep 60"#
    ));

    let (code, port, err) = s.up(&format!("{shell}; serve_fresh http://gh reg:5000"));
    assert_eq!(code, 0, "{err}");
    assert!(port.parse::<u16>().is_ok(), "{port}");
    assert_eq!(registry_of(&s), "reg:5000");
    let (code, _, err) = s.up(&format!(r#"{shell}; "$SANDCASTLE_RECONCILE""#));
    assert_eq!(code, 0, "{err}");
    let (code, tools, err) = s.lib(&format!(r#"{shell}; "$STACK_DIR/bin/tools" docker where"#));
    assert_eq!(code, 0, "{err}");
    let ran = |cmd: &str| std::fs::read_to_string(s.dir().join(format!("bin/sandcastle.{cmd}")));
    assert_eq!(ran("serve").unwrap().trim(), endpoint);
    assert_eq!(ran("reconcile").unwrap().trim(), endpoint);
    assert_eq!(tools, endpoint);
}

/// The `access_token` the [`stand_double`] issues for demo-agent's GitHub token
/// and for the code [`CODE`].
const ISSUED: &str = "sandcastle-token-from-the-double";
/// The token the double issues for the approver's GitHub token.
const ISSUED_APPROVER: &str = "approver-token-from-the-double";
const CODE: &str = "the-code-of-the-double";
/// The refresh token the double issues, and the one it refreshes.
const REFRESHED: &str = "refresh-token-from-the-double";
const REFRESH: &str = "the-refresh-token-of-the-double";

/// One HTTP double in the roles of serve and the fake GitHub: 200 on `GET
/// /v1/health` and `GET /repos/demo/hello`, 401 with the challenge on `POST
/// /mcp`, and at `POST /oauth/token` the RFC 8693 answer for the fake
/// GitHub's demo-agent token (or, issuing [`ISSUED_APPROVER`], its
/// demo-approver token) as `subject_token`, a pair for the code [`CODE`]
/// or the refresh token [`REFRESH`], and an OAuth 400 for any other.
/// Serves until the test ends, recording each request line and body.
fn stand_double() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    stand_double_approving(None)
}

/// The same, refusing demo-agent's exchange (`invalid_request`, as `serve`
/// refuses an account no approved config allows) until the file `approved`
/// exists, when given: what the [`approving_bin`]'s `approve-config` writes.
fn stand_double_approving(
    approved: Option<std::path::PathBuf>,
) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = seen.clone();
    let allowed = sandcastle_local::fake_github::USERS[0].1;
    let approver_github = sandcastle_local::fake_github::USERS[2].1;
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let (mut line, mut length) = (String::new(), 0);
            while reader.read_line(&mut line).unwrap() > 2 {
                let lower = line.to_ascii_lowercase();
                if let Some(n) = lower.strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                line.clear();
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8(body).unwrap();
            let first = first.trim_end().to_owned();
            let ok = r#"{"status":"ok"}"#.to_owned();
            let unapproved = approved.as_ref().is_some_and(|a| !a.exists());
            let refused_agent = unapproved && body.contains(&format!("subject_token={allowed}"));
            let (status, extra, answer) = match first.as_str() {
                "GET /v1/health HTTP/1.1" | "GET /repos/demo/hello HTTP/1.1" => ("200 OK", "", ok),
                "POST /mcp HTTP/1.1" => (
                    "401 Unauthorized",
                    "WWW-Authenticate: Bearer resource_metadata=\"x\"\r\n",
                    String::new(),
                ),
                "POST /oauth/token HTTP/1.1"
                    if !refused_agent
                        && body.split('&').any(|f| {
                            [allowed, approver_github]
                                .map(|t| format!("subject_token={t}"))
                                .contains(&f.to_owned())
                        }) =>
                {
                    let issued = if body.contains(approver_github) {
                        ISSUED_APPROVER
                    } else {
                        ISSUED
                    };
                    let token = format!(
                        r#"{{"access_token":"{issued}","issued_token_type":"urn:ietf:params:oauth:token-type:access_token","token_type":"Bearer","expires_in":3600}}"#
                    );
                    ("200 OK", "", token)
                }
                "POST /oauth/token HTTP/1.1"
                    if body.split('&').any(|f| {
                        f == format!("code={CODE}") || f == format!("refresh_token={REFRESH}")
                    }) =>
                {
                    let token = format!(
                        r#"{{"access_token":"{ISSUED}","expires_in":3600,"refresh_token":"{REFRESHED}","token_type":"Bearer"}}"#
                    );
                    ("200 OK", "", token)
                }
                "POST /oauth/token HTTP/1.1" if body.contains("grant_type=refresh_token") => (
                    "400 Bad Request",
                    "",
                    r#"{"error":"invalid_grant","error_description":"no such refresh token"}"#
                        .into(),
                ),
                "POST /oauth/token HTTP/1.1" if body.contains("grant_type=authorization_code") => (
                    "400 Bad Request",
                    "",
                    r#"{"error":"invalid_grant","error_description":"no such code"}"#.into(),
                ),
                "POST /oauth/token HTTP/1.1" => (
                    "400 Bad Request",
                    "",
                    r#"{"error":"invalid_request","error_description":"no allowed account"}"#
                        .into(),
                ),
                _ => ("404 Not Found", "", String::new()),
            };
            let _ = write!(
                conn,
                "HTTP/1.1 {status}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
            record.lock().unwrap().push(format!("{first} {body}"));
        }
    });
    (port, seen)
}

/// The value of `key` in the stand's stack.env, as printed.
/// The registry of cloud.local in the settings `serve_fresh` wrote.
fn registry_of(s: &Stand) -> String {
    let settings = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
    let settings = sandcastle_core::config::Settings::from_yaml(&settings).unwrap();
    settings.local().unwrap().registry.clone().unwrap()
}

fn printed(s: &Stand, key: &str) -> String {
    let env = std::fs::read_to_string(s.dir().join("stack.env")).unwrap();
    env.lines()
        .find_map(|l| l.strip_prefix(&format!("{key}=")))
        .unwrap_or_else(|| panic!("{key} in {env}"))
        .to_owned()
}

/// A fresh start's serve listens on the port its settings.yaml names as
/// `public_url`, the URL `stack_env` prints.
#[test]
fn the_listen_address_the_public_url_and_the_printed_instance_url_agree() {
    let s = Stand::new();
    s.bin(r#"printf '%s\n' "$@" >"$0.$1"; echo "listening on ${*: -1}"; exec sleep 60"#);
    let (code, port, err) = s.up("serve_fresh http://127.0.0.1:1 reg:5000");
    assert_eq!(code, 0, "{err}");
    let url = format!("http://127.0.0.1:{port}");
    let settings = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
    let settings = sandcastle_core::config::Settings::from_yaml(&settings).unwrap();
    assert_eq!(settings.public_url, url);
    let ran = std::fs::read_to_string(s.dir().join("bin/sandcastle.serve")).unwrap();
    assert!(
        ran.ends_with(&format!("--listen\n127.0.0.1:{port}\n")),
        "{ran}"
    );
    let (_, env, _) = s.lib(&format!("stack_env {port} http://gh tok reg:5000"));
    assert!(
        env.lines().any(|l| l == format!("SANDCASTLE_URL={url}")),
        "{env}"
    );
    assert!(
        env.lines()
            .any(|l| l == format!("SANDCASTLE_MCP_URL={url}/mcp")),
        "{env}"
    );
    assert!(
        env.lines()
            .any(|l| l == format!("SANDCASTLE_REST_URL={url}/v1")),
        "{env}"
    );
}

/// `SANDCASTLE_EXCHANGE`, copied as printed and run from another directory in an
/// empty environment, sends an RFC 8693 exchange of the GitHub token it is
/// given and prints the `access_token` alone; an OAuth error makes it fail
/// printing no token. The printed GitHub tokens are the fake GitHub's.
#[test]
fn the_printed_exchange_command_prints_a_fresh_token_or_fails_printing_none() {
    let (port, seen) = stand_double();
    let s = Stand::with(port, "http://127.0.0.1:1");
    let [
        (_, allowed),
        (_, denied),
        (approver, approver_token),
        (reader, reader_token),
    ] = sandcastle_local::fake_github::USERS;
    assert_eq!(printed(&s, "SANDCASTLE_READER"), reader);
    assert_eq!(printed(&s, "SANDCASTLE_READER_GITHUB_TOKEN"), reader_token);
    assert_eq!(printed(&s, "SANDCASTLE_GITHUB_TOKEN"), allowed);
    assert_eq!(printed(&s, "SANDCASTLE_GITHUB_TOKEN_DENIED"), denied);
    assert_eq!(printed(&s, "SANDCASTLE_APPROVER"), approver);
    assert_eq!(
        printed(&s, "SANDCASTLE_APPROVER_GITHUB_TOKEN"),
        approver_token
    );
    let command = printed(&s, "SANDCASTLE_EXCHANGE");
    let run = |token: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {token}")])
            .current_dir("/")
            .env_clear()
            .output()
            .unwrap()
    };
    let out = run(allowed);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!("{ISSUED}\n")
    );
    let sent = seen.lock().unwrap().last().unwrap().clone();
    let (line, form) = sent.split_once(" HTTP/1.1 ").unwrap();
    assert_eq!(line, "POST /oauth/token");
    let mut fields: Vec<&str> = form.split('&').collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange".to_owned(),
            format!("subject_token={allowed}"),
            "subject_token_type=urn%3Aietf%3Aparams%3Aoauth%3Atoken-type%3Aaccess_token".into(),
        ]
    );
    let out = run(denied);
    assert!(!out.status.success());
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("400") && stderr.contains("invalid_request"),
        "{stderr}"
    );
}

/// The id of the config the [`approving_bin`] shows as pending: YAML
/// quotes an id of digits alone, as `config` prints it.
const PENDING: &str = "1234567890123456";

/// The stand's binary as a double of the CLI against the stand: each call
/// is a line of `<bin>.calls` (its arguments, then `SANDCASTLE_URL`,
/// `SANDCASTLE_TOKEN_DIR` and `SANDCASTLE_TOKEN`, `|`-separated), `login`'s
/// standard input goes to `<bin>.login`; `config` answers no pending config
/// `nulls` times, then [`PENDING`]; `approve-config` of that id writes the
/// file `approved` and prints `{id, commit}`, of any other id refuses it
/// (`unknown_config`, exit 1); `serve` listens.
fn approving_bin(s: &Stand, approved: &Path, nulls: usize) {
    s.bin(&format!(
        r#"printf '%s|%s|%s|%s\n' "$*" "${{SANDCASTLE_URL-}}" "${{SANDCASTLE_TOKEN_DIR-}}" "${{SANDCASTLE_TOKEN-unset}}" >>"$0.calls"
case $1 in
  serve) echo "listening on ${{*: -1}}"; exec sleep 60 ;;
  login) cat >"$0.login"; echo "logged in to $SANDCASTLE_URL" >&2 ;;
  config)
    if (($(grep -c '^config|' "$0.calls") <= {nulls})); then printf 'current: null\npending: null\n'
    else printf "current: null\npending:\n  commit: abc\n  id: '{PENDING}'\n  link: http://gh/demo/control/blob/abc/sandcastle.yaml\n  problems: []\n"; fi ;;
  approve-config)
    [[ $2 == {PENDING} ]] || {{ echo "unknown_config: $2 was never a pending config" >&2; exit 1; }}
    touch "{}"; printf 'commit: abc\nid: %s\n' "$2" ;;
  *) exit 1 ;;
esac"#,
        approved.display()
    ));
}

/// The calls the [`approving_bin`] got, each a line.
fn calls(s: &Stand) -> Vec<String> {
    let calls = std::fs::read_to_string(s.dir().join("bin/sandcastle.calls"));
    calls
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// A fresh start approves the first config as the stand's approver, through
/// the CLI as `SANDCASTLE_APPROVER_CLI` runs it (the stand's URL, the
/// approver's token directory, no `SANDCASTLE_TOKEN)`: its login by exchange
/// of the approver's GitHub token, `config` until a config shows as pending
/// (the reconciler pass at serve's start reads it), `approve-config` of that
/// id. Only then does it exchange demo-agent's GitHub token, which the
/// double refuses before the approval as serve does, and prints that token,
/// judging the stand ready without any token.
#[test]
fn the_fresh_start_approves_the_pending_config_as_the_approver_then_prints_demo_agents_token() {
    let marks = tempfile::tempdir().unwrap();
    let approved = marks.path().join("approved");
    let (port, seen) = stand_double_approving(Some(approved.clone()));
    let s = Stand::new();
    approving_bin(&s, &approved, 2);
    let (code, _, err) = s.up(&format!(
        r#"fresh_env {port} http://127.0.0.1:{port} reg:5000 >"$STACK_DIR/stack.env""#
    ));
    assert_eq!(code, 0, "{err}");
    assert!(approved.exists());
    assert!(
        err.contains(&format!(
            "demo-approver approved the config {PENDING} of demo/control"
        )),
        "{err}"
    );
    let tokens = s.dir().join("approver-cli-tokens");
    let as_approver = format!("|http://127.0.0.1:{port}|{}|unset", tokens.display());
    let config = format!("config{as_approver}");
    assert_eq!(
        calls(&s),
        [
            format!("login --github-token{as_approver}"),
            config.clone(),
            config.clone(),
            config,
            format!("approve-config {PENDING}{as_approver}"),
        ]
    );
    let [(_, allowed), _, (_, approver_github), _] = sandcastle_local::fake_github::USERS;
    let login = std::fs::read_to_string(s.dir().join("bin/sandcastle.login")).unwrap();
    assert_eq!(login, approver_github);
    // the environment holds demo-agent's token, issued after the approval
    assert_eq!(evaluated(&s, "SANDCASTLE_TOKEN"), ISSUED);
    assert_eq!(evaluated(&s, "SANDCASTLE_APPROVER_TOKEN"), ISSUED_APPROVER);
    let seen = seen.lock().unwrap().clone();
    let exchanges = seen
        .iter()
        .filter(|r| r.starts_with("POST /oauth/token") && r.contains(allowed));
    assert_eq!(exchanges.count(), 1, "{seen:?}");
    // the readiness checks sent no token
    assert!(
        seen.iter()
            .all(|r| r.starts_with("POST /oauth/token") || !r.contains("Bearer")),
        "{seen:?}"
    );
}

/// With `SANDCASTLE_UNAPPROVED=1` a fresh start approves nothing and asks
/// nothing of the CLI: `SANDCASTLE_TOKEN` is printed empty, demo-agent's
/// exchange never sent, the approver's token printed as always. Any value
/// but 1 (or unset) is refused.
#[test]
fn a_fresh_start_with_nothing_approved_prints_no_agent_token() {
    let marks = tempfile::tempdir().unwrap();
    let approved = marks.path().join("approved");
    let (port, seen) = stand_double_approving(Some(approved.clone()));
    let s = Stand::new();
    approving_bin(&s, &approved, 0);
    let (code, env, err) = s.up(&format!(
        "SANDCASTLE_UNAPPROVED=1 source scripts/stack-lib.sh; pause() {{ :; }}; check_limits && fresh_env {port} http://127.0.0.1:{port} reg:5000"
    ));
    assert_eq!(code, 0, "{err}");
    assert!(env.lines().any(|l| l == "SANDCASTLE_TOKEN=''"), "{env}");
    assert!(
        env.lines()
            .any(|l| l == format!("SANDCASTLE_APPROVER_TOKEN={ISSUED_APPROVER}")),
        "{env}"
    );
    assert!(err.contains("SANDCASTLE_UNAPPROVED=1"), "{err}");
    assert_eq!(calls(&s), Vec::<String>::new());
    assert!(!approved.exists());
    let allowed = sandcastle_local::fake_github::USERS[0].1;
    let seen = seen.lock().unwrap().clone();
    assert!(!seen.iter().any(|r| r.contains(allowed)), "{seen:?}");
    for wrong in ["0", "yes", "true"] {
        let (code, _, err) = s.lib(&format!(
            "SANDCASTLE_UNAPPROVED={wrong} source scripts/stack-lib.sh; check_limits"
        ));
        assert_eq!(code, 2, "{wrong}");
        assert!(err.contains("SANDCASTLE_UNAPPROVED"), "{err}");
    }
}

/// The wait for a pending config is bounded by stack-up's deadline: past
/// it, the start fails saying what `config` answered, approving nothing.
#[test]
fn a_config_never_pending_fails_the_fresh_start_at_its_deadline() {
    let marks = tempfile::tempdir().unwrap();
    let approved = marks.path().join("approved");
    let s = Stand::new();
    approving_bin(&s, &approved, usize::MAX >> 1);
    std::fs::write(s.dir().join("pids"), "").unwrap();
    let (code, _, err) = s.up("TEARDOWN=; deadline=$SECONDS; approve_first_config 4242");
    assert_eq!(code, 1);
    assert!(
        err.contains("no config of demo/control showed as pending in 60s")
            && err.contains("pending: null"),
        "{err}"
    );
    assert!(!calls(&s).iter().any(|c| c.starts_with("approve-config")));
    assert!(!approved.exists());
}

/// A restart of serve (stack-up's restore of a stand whose serve died)
/// approves nothing, though the control repository's head shows as pending:
/// serve alone runs again, no login, `config` or `approve-config`, no
/// exchange; the approver sees the head's config still pending.
#[test]
fn a_restart_of_serve_approves_nothing_with_another_config_pending() {
    let marks = tempfile::tempdir().unwrap();
    let approved = marks.path().join("approved");
    let (port, seen) = stand_double_approving(Some(approved.clone()));
    let mut s = Stand::with(port, &format!("http://127.0.0.1:{port}"));
    approving_bin(&s, &approved, 0);
    s.spawn("github", "exec sleep 60");
    let (code, _, err) = s.up("restore");
    assert_eq!(code, 0, "{err}");
    assert!(s.alive("serve"));
    let calls = calls(&s);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("serve --settings "), "{calls:?}");
    assert!(!approved.exists());
    let seen = seen.lock().unwrap().clone();
    assert!(
        !seen.iter().any(|r| r.starts_with("POST /oauth/token")),
        "{seen:?}"
    );
    let out = Command::new("sh")
        .args([
            "-c",
            &format!("{} config", printed(&s, "SANDCASTLE_APPROVER_CLI")),
        ])
        .output()
        .unwrap();
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(shown.contains(&format!("id: '{PENDING}'")), "{shown}");
    assert!(!approved.exists());
}

/// Whether the stand lives is judged without the printed token: serve's
/// health and /mcp's 401 challenge make it print or restore, never rebuild,
/// and a restart of a dead serve succeeds on them; with the fake GitHub gone
/// it does not print.
#[test]
fn the_stand_lives_on_health_and_the_challenge_whatever_the_printed_token() {
    let (port, _) = stand_double();
    let mut s = Stand::with(port, &format!("http://127.0.0.1:{port}"));
    s.spawn("github", "exec sleep 60");
    let serve = s.spawn("serve", "exec sleep 60");
    assert_eq!(s.up("stand_plan").1, "print");
    s.kill_leader(serve);
    s.reap(serve);
    assert_ne!(s.up("stand_plan").1, "rebuild");
    s.bin(r#"echo "listening on ${*: -1}"; exec sleep 60"#);
    let (code, _, err) = s.up("restart_serve");
    assert_eq!(code, 0, "{err}");
    assert!(s.alive("serve"));

    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let github = format!("http://{}", gone.local_addr().unwrap());
    drop(gone);
    let mut s = Stand::with(port, &github);
    s.spawn("serve", "exec sleep 60");
    assert_ne!(s.up("stand_plan").1, "print");
}

/// The value of `key` in the stand's stack.env, as `eval` gives it.
fn evaluated(s: &Stand, key: &str) -> String {
    let (code, value, err) = s.lib(&format!(
        r#"source "$STACK_DIR/stack.env"; printf %s "${key}""#
    ));
    assert_eq!(code, 0, "{err}");
    value
}

/// `SANDCASTLE_AUTHORIZE_URL` is the demo client's request with a fixed
/// state and the challenge of the printed verifier, its redirect URI the
/// fake GitHub's demo page, and `SANDCASTLE_DOCUMENT_AUTHORIZE_URL` the same
/// for the document client, whose id is the URL of its document at the fake
/// GitHub; `SANDCASTLE_REDEEM`, copied as printed and run in an empty
/// environment, redeems the code it is given with the client's id (by
/// default demo-client), the redirect URI and the verifier and prints the
/// access and refresh token, or fails printing none.
#[test]
fn the_printed_authorization_urls_and_redeem_command_are_the_demo_clients() {
    use std::collections::BTreeMap;
    let (port, seen) = stand_double();
    let s = Stand::with(port, "http://127.0.0.1:1");
    let verifier = evaluated(&s, "SANDCASTLE_CODE_VERIFIER");
    assert!(
        sandcastle_core::pkce::valid_verifier(&verifier),
        "{verifier}"
    );
    assert_ne!(
        evaluated(&Stand::new(), "SANDCASTLE_CODE_VERIFIER"),
        verifier
    );
    let document = evaluated(&s, "SANDCASTLE_DOCUMENT_CLIENT");
    assert_eq!(
        document,
        format!(
            "http://127.0.0.1:1{}",
            sandcastle_local::fake_github::DEMO_DOCUMENT
        )
    );
    let challenge = sandcastle_core::pkce::s256(&verifier);
    for (key, client) in [
        ("SANDCASTLE_AUTHORIZE_URL", "demo-client"),
        ("SANDCASTLE_DOCUMENT_AUTHORIZE_URL", document.as_str()),
    ] {
        let printed_url = printed(&s, key);
        let url = url::Url::parse(printed_url.trim_matches('\'')).unwrap();
        assert_eq!(evaluated(&s, key), url.as_str());
        assert_eq!(
            url.as_str().split('?').next().unwrap(),
            format!("http://127.0.0.1:{port}/authorize")
        );
        let params: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
        let expected = [
            ("client_id", client),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("redirect_uri", "http://127.0.0.1:1/demo/callback"),
            ("response_type", "code"),
            ("state", "demo-state"),
        ];
        let expected: BTreeMap<String, String> = expected
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(params, expected, "{key}");
    }

    let command = printed(&s, "SANDCASTLE_REDEEM");
    let run = |args: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {args}")])
            .current_dir("/")
            .env_clear()
            .output()
            .unwrap()
    };
    for (args, client) in [
        (CODE.to_owned(), "demo-client"),
        (
            format!("{CODE} {document}"),
            "http%3A%2F%2F127.0.0.1%3A1%2Fclients%2Fdemo.json",
        ),
    ] {
        let out = run(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("access_token={ISSUED}\nrefresh_token={REFRESHED}\n")
        );
        let sent = seen.lock().unwrap().last().unwrap().clone();
        let (line, form) = sent.split_once(" HTTP/1.1 ").unwrap();
        assert_eq!(line, "POST /oauth/token");
        let mut fields: Vec<&str> = form.split('&').collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                format!("client_id={client}"),
                format!("code={CODE}"),
                format!("code_verifier={verifier}"),
                "grant_type=authorization_code".into(),
                "redirect_uri=http%3A%2F%2F127.0.0.1%3A1%2Fdemo%2Fcallback".into(),
            ]
        );
    }
    let out = run("not-a-code-of-the-double");
    assert!(!out.status.success());
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("redeem: invalid_grant (400"), "{stderr}");
}

/// `SANDCASTLE_REFRESH`, copied as printed and run in an empty environment,
/// refreshes with the token and the client's id it is given (by default
/// demo-client) and prints the new pair; on an OAuth error it prints the
/// error's code and no token, and fails.
#[test]
fn the_printed_refresh_command_prints_the_new_pair_or_the_error() {
    let (port, seen) = stand_double();
    let s = Stand::with(port, "http://127.0.0.1:1");
    let command = printed(&s, "SANDCASTLE_REFRESH");
    let run = |args: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {args}")])
            .current_dir("/")
            .env_clear()
            .output()
            .unwrap()
    };
    for (args, client) in [
        (REFRESH.to_owned(), "demo-client"),
        (
            format!("{REFRESH} http://127.0.0.1:1/clients/demo.json"),
            "http%3A%2F%2F127.0.0.1%3A1%2Fclients%2Fdemo.json",
        ),
    ] {
        let out = run(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("access_token={ISSUED}\nrefresh_token={REFRESHED}\n")
        );
        let sent = seen.lock().unwrap().last().unwrap().clone();
        let (_, form) = sent.split_once(" HTTP/1.1 ").unwrap();
        let mut fields: Vec<&str> = form.split('&').collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                format!("client_id={client}"),
                "grant_type=refresh_token".into(),
                format!("refresh_token={REFRESH}"),
            ]
        );
    }
    let out = run("a-used-refresh-token");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("refresh: invalid_grant (400"), "{stderr}");
    assert_eq!(run("").status.code(), Some(2));
}

/// `SANDCASTLE_CLI`, copied as printed and run from another directory, runs
/// the stand's binary (`SANDCASTLE_BIN`) with its arguments, the stand's URL
/// and its throwaway token directory (`SANDCASTLE_CLI_TOKENS`, in the stand's
/// directory), each unless the caller exports another; it sets no
/// `SANDCASTLE_TOKEN`, so one the caller exports reaches the CLI.
#[test]
fn the_printed_cli_runs_the_stands_binary_against_the_stand_with_its_token_directory() {
    // the second stand's directory needs quoting
    for s in [
        Stand::new(),
        Stand::under(Some("with space"), 4242, "http://127.0.0.1:1"),
    ] {
        let bin = s.dir().join("bin/sandcastle");
        assert_eq!(evaluated(&s, "SANDCASTLE_BIN"), bin.display().to_string());
        let tokens = s.dir().join("cli-tokens");
        assert_eq!(
            evaluated(&s, "SANDCASTLE_CLI_TOKENS"),
            tokens.display().to_string()
        );
        s.bin(r#"printf '%s\n' "$0" "$@" "${SANDCASTLE_URL-}" "${SANDCASTLE_TOKEN_DIR-}" "${SANDCASTLE_TOKEN-unset}""#);
        let command = printed(&s, "SANDCASTLE_CLI");
        let run = |env: &[(&str, &str)]| {
            let out = Command::new("sh")
                .args(["-c", &format!("{command} wait demo --seq '2 3'")])
                .current_dir("/")
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap())
                .envs(env.iter().copied())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        let (bin, tokens) = (bin.display(), tokens.display());
        assert_eq!(
            run(&[]),
            format!("{bin}\nwait\ndemo\n--seq\n2 3\nhttp://127.0.0.1:4242\n{tokens}\nunset\n")
        );
        let theirs = [
            ("SANDCASTLE_URL", "https://elsewhere.test"),
            ("SANDCASTLE_TOKEN_DIR", "/tmp/fresh"),
            ("SANDCASTLE_TOKEN", "exported"),
        ];
        assert_eq!(
            run(&theirs),
            format!(
                "{bin}\nwait\ndemo\n--seq\n2 3\nhttps://elsewhere.test\n/tmp/fresh\nexported\n"
            )
        );
    }
}

/// `SANDCASTLE_APPROVER_CLI`, copied as printed and run from another
/// directory, runs the stand's binary as the approver whatever the caller
/// exports: the stand's URL, the approver's own token directory, no
/// `SANDCASTLE_TOKEN`. `SANDCASTLE_APPROVER_LOGIN` logs it in with the
/// approver's GitHub token on standard input.
#[test]
fn the_printed_approver_cli_acts_as_the_approver_whatever_the_caller_exports() {
    for s in [
        Stand::new(),
        Stand::under(Some("with space"), 4242, "http://127.0.0.1:1"),
    ] {
        let tokens = s.dir().join("approver-cli-tokens");
        assert_eq!(
            evaluated(&s, "SANDCASTLE_APPROVER_CLI_TOKENS"),
            tokens.display().to_string()
        );
        assert_eq!(evaluated(&s, "SANDCASTLE_APPROVER"), "demo-approver");
        s.bin(r#"printf '%s\n' "$@" "${SANDCASTLE_URL-}" "${SANDCASTLE_TOKEN_DIR-}" "${SANDCASTLE_TOKEN-unset}"; [[ $1 != login ]] || cat"#);
        let run = |command: String, env: &[(&str, &str)]| {
            let out = Command::new("sh")
                .args(["-c", &command])
                .current_dir("/")
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap())
                .envs(env.iter().copied())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        let tokens = tokens.display();
        let theirs = [
            ("SANDCASTLE_URL", "https://elsewhere.test"),
            ("SANDCASTLE_TOKEN_DIR", "/tmp/fresh"),
            ("SANDCASTLE_TOKEN", "exported"),
        ];
        for env in [&[][..], &theirs[..]] {
            let approve = format!(
                "{} approve 0123456789abcdef",
                printed(&s, "SANDCASTLE_APPROVER_CLI")
            );
            assert_eq!(
                run(approve, env),
                format!("approve\n0123456789abcdef\nhttp://127.0.0.1:4242\n{tokens}\nunset\n")
            );
            assert_eq!(
                run(printed(&s, "SANDCASTLE_APPROVER_LOGIN"), env),
                format!(
                    "login\n--github-token\nhttp://127.0.0.1:4242\n{tokens}\nunset\n{}",
                    evaluated(&s, "SANDCASTLE_APPROVER_GITHUB_TOKEN")
                )
            );
        }
    }
}

/// `SANDCASTLE_STACK_CHANGE`, copied as printed, names a ref of demo/infra
/// (stack-comment by default) as its default branch in the fake GitHub's
/// file of default branches; a ref demo/repos lacks is refused, changing
/// nothing. Another repository takes its own ref, replacing only its own line.
#[test]
fn the_printed_stack_change_switches_demo_infras_default_branch() {
    let s = Stand::new();
    let command = printed(&s, "SANDCASTLE_STACK_CHANGE");
    let file = s.dir().join("default-branches");
    let run = |args: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {args}")])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .status()
            .unwrap()
            .code()
    };
    assert_eq!(run(""), Some(0));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "demo/infra stack-comment\n"
    );
    for wrong in ["nosuch", "../hello", "'a b'"] {
        assert_eq!(run(wrong), Some(2), "{wrong}");
    }
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "demo/infra stack-comment\n"
    );
    assert_eq!(run("main"), Some(0));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "demo/infra main\n");
    // another repository's branch keeps the other's line, in either order
    // and either order of arguments
    let read = || std::fs::read_to_string(&file).unwrap();
    assert_eq!(run("demo/infra module-change"), Some(0));
    assert_eq!(run("feature demo/web"), Some(0));
    assert_eq!(read(), "demo/infra module-change\ndemo/web feature\n");
    assert_eq!(run("demo/web broken"), Some(0));
    assert_eq!(read(), "demo/infra module-change\ndemo/web broken\n");
    // the changed repository's line goes last
    assert_eq!(run("demo/infra"), Some(0));
    assert_eq!(read(), "demo/web broken\ndemo/infra stack-comment\n");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(run("demo/web module-change"), Some(0));
    assert_eq!(run("remote-module"), Some(0));
    assert_eq!(read(), "demo/web module-change\ndemo/infra remote-module\n");
    // refused, changing nothing: a ref the repository lacks (another's),
    // none for a repository but demo/infra, a second repository or ref
    for wrong in [
        "demo/web stack-comment",
        "demo/hello module-change",
        "demo/web",
        "demo/nosuch main",
        "demo/web main extra",
        "demo/web demo/infra",
        "main feature",
    ] {
        assert_eq!(run(wrong), Some(2), "{wrong}");
    }
    assert_eq!(read(), "demo/web module-change\ndemo/infra remote-module\n");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(run("main"), Some(0));
    // a leftover of a fixed temporary name does not stop it
    std::fs::create_dir(s.dir().join("default-branches.partial")).unwrap();
    assert_eq!(run(""), Some(0));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "demo/infra stack-comment\n"
    );
    // a file it cannot replace fails it, leaving no temporary file
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("x")).unwrap();
    assert_eq!(run("main"), Some(1));
    assert!(file.join("x").is_dir());
    let left: Vec<_> = std::fs::read_dir(s.dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("default-branches."))
        .collect();
    assert_eq!(left, ["default-branches.partial"]);
}

/// The ref `SANDCASTLE_STACK_CHANGE` switches to by default has `main`'s
/// stack directory with one file changed, by a comment only: the same
/// files, the provider lock file among them and byte for byte the same, and
/// the changed file is `main`'s with comment lines added.
#[test]
fn the_changed_stack_differs_from_mains_in_one_file_by_a_comment() {
    let infra = Path::new(ROOT).join("demo/repos/demo/infra");
    let files = |r: &str| {
        let dir = infra.join(r).join("stack");
        let mut files: Vec<(String, String)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                assert!(e.file_type().unwrap().is_file(), "{e:?}");
                let name = e.file_name().into_string().unwrap();
                (name, std::fs::read_to_string(e.path()).unwrap())
            })
            .collect();
        files.sort();
        files
    };
    let (main, changed) = (files("main"), files("stack-comment"));
    let names = |f: &[(String, String)]| f.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
    assert_eq!(names(&main), names(&changed));
    let lock = |f: &[(String, String)]| {
        let lock = f.iter().find(|(n, _)| n == ".terraform.lock.hcl");
        lock.expect("the provider lock file").1.clone()
    };
    assert_eq!(lock(&main), lock(&changed));
    let differ: Vec<_> = main
        .iter()
        .zip(&changed)
        .filter(|(a, b)| a.1 != b.1)
        .collect();
    assert_eq!(differ.len(), 1, "{:?}", names(&main));
    let ((name, before), (_, after)) = differ[0];
    assert_ne!(name, ".terraform.lock.hcl");
    let code = |text: &str| -> Vec<String> {
        let lines = text.lines().filter(|l| !l.trim_start().starts_with('#'));
        lines.map(str::to_owned).collect()
    };
    assert_eq!(code(before), code(after));
}

/// The settings name the App's client id, its bot's login and GitHub's web
/// base, all the fake GitHub's, and the two pre-registered clients with the demo page as
/// their redirect URI.
#[test]
fn the_settings_name_the_app_and_the_two_demo_clients() {
    let c = settings();
    assert_eq!(c.github.client_id.as_deref(), Some("Iv23.sandcastle-stand"));
    assert_eq!(c.github.web.as_deref(), Some("http://gh"));
    let bot = sandcastle_local::fake_github::BOT_LOGIN;
    assert_eq!(c.github.bot.as_deref(), Some(bot));
    let clients: Vec<(&str, &[String])> = c
        .clients
        .iter()
        .map(|c| (c.id.as_str(), c.redirect_uris.as_slice()))
        .collect();
    let page = ["http://gh/demo/callback".to_owned()];
    assert_eq!(
        clients,
        [("demo-client", &page[..]), ("demo-other-client", &page[..])]
    );
    // the document client's id is a plain http URL of the fake GitHub
    assert!(c.allow_http_client_ids);
}

/// The App's client secret, its webhook secret and its installation's token
/// (the bot's) are made once each, readable only by their owner, in the
/// secret area of serve's data directory; the fake GitHub is given their
/// files at a fresh start (before serve), at github-start and at a restore,
/// and none is in an output, in settings.yaml or stack.env, or in serve's
/// environment (serve reads the webhook secret and the token from the
/// area).
#[test]
fn the_apps_secret_is_made_once_and_given_to_the_fake_github_alone() {
    use std::os::unix::fs::PermissionsExt;
    let mut s = Stand::new();
    let mut outputs = Vec::new();
    let mut run = |s: &Stand, script: &str| {
        let (code, out, err) = s.up(script);
        assert_eq!(code, 0, "{script}: {err}");
        outputs.push(format!("{out}\n{err}"));
    };
    run(&s, "app_secret");
    let names = [
        "github-app-client-secret",
        "github-webhook-secret",
        "github-bot-token",
    ];
    let secrets = names.map(|name| {
        let file = s.dir().join("data").join(name);
        let secret = std::fs::read_to_string(&file).unwrap();
        assert!(secret.len() >= 32, "{name}: {secret:?}");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
        secret
    });
    assert!(secrets[0] != secrets[1] && secrets[1] != secrets[2]);
    run(&s, "app_secret");
    for (name, secret) in names.iter().zip(&secrets) {
        let file = s.dir().join("data").join(name);
        assert_eq!(&std::fs::read_to_string(&file).unwrap(), secret);
    }
    let secret = secrets.concat();

    s.bin(concat!(
        r#"cmd=$1; env >"$0.env.$cmd"; "#,
        r#"for ((i = 1; i < $#; i++)); do j=$((i + 1)); [[ ${!i} != --*-file ]] || cat "${!j}" >>"$0.given"; done; "#,
        r#"echo "listening on ${*: -1}"; exec sleep 60"#
    ));
    let given_file = s.dir().join("bin/sandcastle.given");
    let given = || std::fs::read_to_string(&given_file).unwrap();
    // the fresh start: the secret first, then the fake GitHub, then serve
    run(&s, "github_launch 127.0.0.1:0 4242");
    assert_eq!(given(), secret);
    let up = std::fs::read_to_string(format!("{ROOT}/scripts/stack-up.sh")).unwrap();
    let at = |line: &str| up.find(line).unwrap_or_else(|| panic!("{line}"));
    assert!(at("app_secret ||") < at("github_launch 127.0.0.1:0"));
    assert!(at("github_launch 127.0.0.1:0") < at("serve_fresh "));
    // github-start, and the restore of a stand whose fake GitHub is gone
    run(&s, "github_stop; github_start");
    assert_eq!(given(), secret.repeat(2));
    s.spawn("serve", "exec sleep 60");
    run(&s, "github_stop; restore");
    assert_eq!(given(), secret.repeat(3));
    // serve, fresh: neither its settings nor its environment has the secret
    run(&s, "serve_fresh http://127.0.0.1:1 reg:5000");
    let serve_env = std::fs::read_to_string(s.dir().join("bin/sandcastle.env.serve")).unwrap();
    let config = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
    let env = std::fs::read_to_string(s.dir().join("stack.env")).unwrap();
    for (what, text) in [
        ("serve's environment", &serve_env),
        ("settings.yaml", &config),
        ("stack.env", &env),
    ]
    .into_iter()
    .chain(outputs.iter().map(|o| ("an output", o)))
    {
        for secret in &secrets {
            assert!(!text.contains(secret), "{what}");
        }
    }
    assert!(
        config.contains("client_id: \"Iv23.sandcastle-stand\""),
        "{config}"
    );
}

/// The header of stack-up.sh names the browser flow's printed values, the
/// second client, the leak search's places and prefixes and the secret's
/// file, and how to switch the control repository's config among the
/// stand's and each of its variants.
#[test]
fn the_header_says_how_to_take_an_account_out_of_allow_and_where_to_search_for_leaks() {
    use sandcastle_local::fake_github::{CODE_PREFIX, TOKEN_PREFIX};
    let up = std::fs::read_to_string(format!("{ROOT}/scripts/stack-up.sh")).unwrap();
    let header: Vec<&str> = up
        .lines()
        .skip(1)
        .take_while(|l| l.starts_with('#'))
        .collect();
    let text = header.join("\n");
    for needed in [
        "SANDCASTLE_AUTHORIZE_URL",
        "SANDCASTLE_CODE_VERIFIER",
        "SANDCASTLE_REDEEM",
        "SANDCASTLE_REFRESH",
        "SANDCASTLE_CLI",
        "SANDCASTLE_CLI_TOKENS",
        "SANDCASTLE_BIN",
        "SANDCASTLE_DOCUMENT_CLIENT",
        "SANDCASTLE_DOCUMENT_AUTHORIZE_URL",
        "SANDCASTLE_APPROVER_TOKEN",
        "SANDCASTLE_APPROVER_CLI",
        "SANDCASTLE_APPROVER_LOGIN",
        "\"$SANDCASTLE_APPROVER_CLI\" approve <id>",
        "\"$SANDCASTLE_APPROVER_CLI\" approve-config <id>",
        "\"$SANDCASTLE_APPROVER_CLI\" config",
        "SANDCASTLE_UNAPPROVED=1",
        "$SANDCASTLE_DATA_DIR/serve.id",
        "SANDCASTLE_STACK_CHANGE",
        "\"$SANDCASTLE_CONFIG_CHANGE\" no-agent",
        "no-approver",
        "low-stagings",
        "missing-repo",
        "tofu-older",
        "tofu-missing",
        "tofu-tampered",
        "terraform-tampered",
        "kubectl",
        "latest",
        "\"$SANDCASTLE_IAC_SOURCE\" tampered",
        "/tree/<sha>/<path>",
        "http://127.0.0.1:1/clients/demo.json",
        "refresh/",
        "demo-client",
        "demo-other-client",
        "/demo/callback",
        "logs/serve.log",
        "data/store",
        "$SANDCASTLE_DATA_DIR/data/github-app-client-secret",
        CODE_PREFIX,
        TOKEN_PREFIX,
    ] {
        assert!(text.contains(needed), "{needed} in the header");
    }
    for (path, _) in sandcastle_local::fake_github::WRONG_DOCUMENTS {
        let url = format!("$SANDCASTLE_GITHUB_URL{path}");
        assert!(text.contains(&url), "{url} in the header");
    }
    assert!(!text.contains("sed -i"), "{text}");
}

/// The stand's control repository, generated before the fake GitHub loads
/// it, read through the fake GitHub's own router: its default branch holds
/// the stand's config (with the stand's limits); `SANDCASTLE_CONFIG_CHANGE`,
/// copied as printed, switches it to each variant, which differs from the
/// stand's by its one file in what its name says (keeping the stand's TTL
/// and expiry interval), and back; a config it does not know is refused,
/// changing nothing. Each read asks for the raw media type, as `HttpGitHub`
/// does. On a stand of one staging, low-stagings would be the stand's own
/// config: the switch to it is refused, saying why.
#[tokio::test]
async fn the_printed_config_change_switches_the_control_repositorys_config() {
    use sandcastle_local::fake_github::{Repos, router};
    use std::time::Duration;

    let s = Stand::new();
    let script = "source scripts/stack-lib.sh && check_limits && control_repo host";
    let limits = "SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s";
    let (code, _, err) = s.lib(&format!(
        "env -u SANDCASTLE_STAGINGS {limits} bash -c '{script}'"
    ));
    assert_eq!(code, 0, "{err}");
    let repos = Repos::load(&s.dir().join("control")).unwrap();
    let app = router(repos.with_default_branches(s.dir().join("default-branches")));
    let (branch, stand, problems) = control_head(&app).await;
    assert_eq!(branch, "main");
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(stand.allow, ["demo-agent", "demo-approver", "demo-reader"]);
    let stagings = stand.limits.stagings;
    assert!(stagings > 1, "the stand's default limit, {stagings}");

    let command = printed(&s, "SANDCASTLE_CONFIG_CHANGE");
    let run = |args: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {args}")])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .status()
            .unwrap()
            .code()
    };
    for (variant, allow, stagings, missing) in [
        (
            "no-agent",
            &["demo-approver", "demo-reader"][..],
            stagings,
            false,
        ),
        (
            "no-approver",
            &["demo-agent", "demo-reader"][..],
            stagings,
            false,
        ),
        (
            "low-stagings",
            &["demo-agent", "demo-approver", "demo-reader"][..],
            1,
            false,
        ),
        (
            "missing-repo",
            &["demo-agent", "demo-approver", "demo-reader"][..],
            stagings,
            true,
        ),
    ] {
        assert_eq!(run(variant), Some(0), "{variant}");
        let (branch, config, problems) = control_head(&app).await;
        assert_eq!(branch, variant);
        assert_eq!(config.allow, allow, "{variant}");
        assert_eq!(config.limits.stagings, stagings, "{variant}");
        assert_eq!(config.limits.ttl, Duration::from_secs(120), "{variant}");
        let interval = config.limits.expiry_interval;
        assert_eq!(interval, Duration::from_secs(30), "{variant}");
        assert_eq!(
            config.services.keys().collect::<Vec<_>>(),
            ["hello", "site", "web"]
        );
        if missing {
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(
                problems[0].starts_with("repos does not list demo/site (the service site's)"),
                "{problems:?}"
            );
        } else {
            assert!(problems.is_empty(), "{variant}: {problems:?}");
        }
    }
    for wrong in ["nosuch", "main extra", "../main"] {
        assert_eq!(run(wrong), Some(2), "{wrong}");
    }
    assert_eq!(control_head(&app).await.0, "missing-repo");
    assert_eq!(run(""), Some(0));
    let (branch, config, _) = control_head(&app).await;
    assert_eq!(branch, "main");
    assert_eq!(config.allow, stand.allow);

    // one staging: low-stagings is the stand's config, and is refused
    let (code, _, err) =
        s.lib("SANDCASTLE_STAGINGS=1 bash -c 'source scripts/stack-lib.sh && control_repo host'");
    assert_eq!(code, 0, "{err}");
    let out = Command::new("sh")
        .args(["-c", &format!("{command} low-stagings")])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("above 1"), "{err}");
    assert_eq!(control_head(&app).await.0, "main");
}

/// The fake GitHub's answer to a read of `path`, which asks for the raw media
/// type as `HttpGitHub` does.
async fn control_get(app: &axum::Router, path: String) -> axum::body::Bytes {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let request = Request::get(&path)
        .header("accept", "application/vnd.github.raw+json")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200, "{path}");
    response.into_body().collect().await.unwrap().to_bytes()
}

/// The control repository's default branch, and the config it holds there
/// with its problems.
async fn control_head(
    app: &axum::Router,
) -> (String, sandcastle_core::config::Config, Vec<String>) {
    let repo: serde_json::Value =
        serde_json::from_slice(&control_get(app, "/repos/demo/control".into()).await).unwrap();
    let branch = repo["default_branch"].as_str().unwrap().to_owned();
    let path = format!("/repos/demo/control/contents/sandcastle.yaml?ref={branch}");
    let text = String::from_utf8(control_get(app, path).await.to_vec()).unwrap();
    let (config, problems) = sandcastle_core::config::Config::parse(&text).unwrap();
    (branch, config, problems)
}

/// The configs of the `IaC` binary: each parses with the `iac` or the problem
/// it is there to show.
#[test]
fn the_iac_configs_name_their_versions_or_their_problems() {
    for (variant, iac, problem) in [
        ("main", Some(("tofu", "1.13.11")), None),
        ("tofu-older", Some(("tofu", "1.12.13")), None),
        ("tofu-missing", Some(("tofu", "0.0.1")), None),
        ("tofu-tampered", Some(("tofu", "1.11.14")), None),
        ("terraform", Some(("terraform", "1.17.3")), None),
        ("terraform-missing", Some(("terraform", "0.0.1")), None),
        ("terraform-tampered", Some(("terraform", "1.17.2")), None),
        ("kubectl", None, Some("iac.binary: \"kubectl\"")),
        ("latest", None, Some("iac.version: \"latest\"")),
    ] {
        let text = lib_out(&format!("stack_control host {variant}"), &[]);
        let (config, problems) = sandcastle_core::config::Config::parse(&text).unwrap();
        match problem {
            None => assert_eq!(problems, Vec::<String>::new(), "{variant}"),
            Some(problem) => {
                assert_eq!(problems.len(), 1, "{variant}: {problems:?}");
                assert!(problems[0].starts_with(problem), "{problems:?}");
            }
        }
        let named = config
            .iac
            .as_ref()
            .map(|i| (i.binary.as_str(), i.version.as_str()));
        if let Some(iac) = iac {
            assert_eq!(named, Some(iac), "{variant}");
        }
    }
}

/// The settings the stand writes name `OpenTofu`'s and `HashiCorp`'s releases;
/// `SANDCASTLE_IAC_SOURCE`, copied as printed, points both at the fake
/// GitHub's tampered or silent source, at a URL, and back, keeping every
/// other line; anything else is refused, changing nothing.
#[test]
fn the_printed_iac_source_points_the_settings_at_a_release_source() {
    let s = Stand::new();
    let (code, _, err) =
        s.lib(r#"stack_settings 4242 http://127.0.0.1:1 reg:5000 >"$STACK_DIR/settings.yaml""#);
    assert_eq!(code, 0, "{err}");
    let read = || {
        let text = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
        sandcastle_core::config::Settings::from_yaml(&text).unwrap()
    };
    let official = "https://github.com/opentofu/opentofu/releases/download";
    let hashicorp = "https://releases.hashicorp.com/terraform";
    assert_eq!(read().iac_releases, official);
    assert_eq!(read().terraform_releases, hashicorp);
    let command = printed(&s, "SANDCASTLE_IAC_SOURCE");
    let run = |args: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {args}")])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .status()
            .unwrap()
            .code()
    };
    for (arg, tofu, terraform) in [
        (
            "tampered",
            "http://127.0.0.1:1/tampered-releases",
            "http://127.0.0.1:1/tampered-releases",
        ),
        (
            "silent",
            "http://127.0.0.1:1/silent-releases",
            "http://127.0.0.1:1/silent-releases",
        ),
        (
            "http://10.0.0.9:7/r",
            "http://10.0.0.9:7/r",
            "http://10.0.0.9:7/r",
        ),
        ("official", official, hashicorp),
    ] {
        assert_eq!(run(arg), Some(0), "{arg}");
        let settings = read();
        assert_eq!(settings.iac_releases, tofu, "{arg}");
        assert_eq!(settings.terraform_releases, terraform, "{arg}");
        assert_eq!(settings.control.repo, "demo/control");
        assert_eq!(settings.public_url, "http://127.0.0.1:4242");
    }
    for wrong in ["", "nosuch", "ftp://x", "'http://a b'", "official tampered"] {
        assert_eq!(run(wrong), Some(2), "{wrong}");
        assert_eq!(read().iac_releases, official, "{wrong}");
        assert_eq!(read().terraform_releases, hashicorp, "{wrong}");
    }
}

/// The fake GitHub's tampered release source, in `OpenTofu`'s layout (tag
/// `v<version>`, `tofu_…`) and Terraform's (tag `<version>`, `terraform_…`):
/// what its SHA256SUMS publishes for each platform's archive is not the
/// SHA-256 of the archive it serves, so the product's download refuses it;
/// other files, and a file under the other layout's tag, are not there.
/// Its route serves exactly those files.
#[tokio::test]
async fn the_tampered_sources_archives_do_not_match_the_checksums_it_serves() {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use sandcastle_core::binaries;
    use sandcastle_local::fake_github::{Repos, router, tampered};
    use tower::ServiceExt;

    let repos = tempfile::tempdir().unwrap();
    let app = router(Repos::load(repos.path()).unwrap());
    let get = async |path: &str| {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, body.to_vec())
    };

    for (binary, version, tag) in [
        ("tofu", "1.11.14", "v1.11.14"),
        ("terraform", "1.17.2", "1.17.2"),
    ] {
        let source = "http://gh/tampered-releases";
        let (_, sums, _) = binaries::urls(binary, source, version, "linux_amd64");
        let sums = sums.rsplit('/').next().unwrap().to_owned();
        assert_eq!(sums, format!("{binary}_{version}_SHA256SUMS"));
        let published = String::from_utf8(tampered(tag, &sums).unwrap()).unwrap();
        for platform in ["linux_amd64", "linux_arm64", "darwin_arm64"] {
            let (zip, _, file) = binaries::urls(binary, source, version, platform);
            assert!(zip.contains(&format!("/{tag}/{file}")), "{zip}");
            let published = binaries::published(&published, &file).unwrap();
            let served = tampered(tag, &file).unwrap();
            assert_ne!(binaries::sha256(&served), published, "{binary} {platform}");
        }
        assert_eq!(
            tampered(tag, &format!("{binary}_{version}_windows_amd64.exe")),
            None
        );
        let (_, _, file) = binaries::urls(binary, source, version, "linux_amd64");
        for file in [sums, file] {
            let served = get(&format!("/tampered-releases/{tag}/{file}")).await;
            assert_eq!(served, (200, tampered(tag, &file).unwrap()), "{file}");
        }
    }
    assert_eq!(
        get("/tampered-releases/v1.17.2/terraform_1.17.2_SHA256SUMS")
            .await
            .0,
        404
    );
    // the other layout's tag finds nothing
    assert_eq!(tampered("1.11.14", "tofu_1.11.14_SHA256SUMS"), None);
    assert_eq!(tampered("v1.17.2", "terraform_1.17.2_SHA256SUMS"), None);
}

/// stack-up prints where the two demo issues' pages are, serve's webhook
/// endpoint, Sandcastle's bot account and the comment script; the header
/// says how to post and edit a comment with it.
#[test]
fn stack_env_prints_the_issue_pages_the_webhook_the_bot_and_the_comment_command() {
    use sandcastle_local::fake_github::{BOT_LOGIN, ISSUE_REPO, ISSUES};
    let s = Stand::with(4242, "http://127.0.0.1:4343");
    assert_eq!(ISSUE_REPO, "demo/hello");
    assert_eq!(ISSUES.map(|(n, _)| n), [1, 2]);
    assert_eq!(
        evaluated(&s, "SANDCASTLE_ISSUE_PAGE"),
        "http://127.0.0.1:4343/demo/hello/issues/1"
    );
    assert_eq!(
        evaluated(&s, "SANDCASTLE_OTHER_ISSUE_PAGE"),
        "http://127.0.0.1:4343/demo/hello/issues/2"
    );
    assert_eq!(
        evaluated(&s, "SANDCASTLE_PR_PAGE"),
        "http://127.0.0.1:4343/demo/hello/pull/3"
    );
    assert_eq!(
        evaluated(&s, "SANDCASTLE_WEBHOOK_URL"),
        format!("http://127.0.0.1:4242{}", sandcastle_server::WEBHOOK_PATH)
    );
    assert_eq!(evaluated(&s, "SANDCASTLE_BOT"), BOT_LOGIN);
    let command = evaluated(&s, "SANDCASTLE_COMMENT");
    assert!(command.ends_with("/comment"), "{command}");
    // one example to copy as printed, on a fresh start and a restore alike
    // (both print stack.env), and safe to eval
    assert_eq!(
        printed(&s, "SANDCASTLE_POST_COMMENT"),
        format!("'{command} demo-agent 1 \"sandcastle list\"'")
    );
    assert_eq!(
        evaluated(&s, "SANDCASTLE_POST_COMMENT"),
        format!("{command} demo-agent 1 \"sandcastle list\"")
    );
    // stack-up picks serve's port before the fake GitHub, which delivers to it
    s.bin(r#"echo "listening on ${*: -1}"; exec sleep 60"#);
    let (code, port, err) = s.up("serve_fresh http://gh reg:5000 4545");
    assert_eq!((code, port.as_str()), (0, "4545"), "{err}");
    let settings = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
    assert!(
        settings.contains("public_url: \"http://127.0.0.1:4545\""),
        "{settings}"
    );
    let up = std::fs::read_to_string(format!("{ROOT}/scripts/stack-up.sh")).unwrap();
    for line in [
        "#   SANDCASTLE_ISSUE_PAGE, SANDCASTLE_OTHER_ISSUE_PAGE (the pages of the two",
        "#     \"$SANDCASTLE_COMMENT\" demo-agent 1 'sandcastle list'",
        "#     \"$SANDCASTLE_COMMENT\" demo-agent edit <comment-id> 'sandcastle status'",
        "#   SANDCASTLE_WEBHOOK_URL (serve's GitHub webhook endpoint,",
    ] {
        assert!(up.contains(line), "{line}");
    }
}

/// The printed comment command, run as copied, posts and edits comments on
/// the demo issues through the fake GitHub as each account, the bot's
/// included, and the issue's page posts one too; the fake GitHub delivers
/// each as an `issue_comment` event in GitHub's shape, signed over the
/// exact bytes sent with the stand's webhook secret, to its webhook URL.
#[tokio::test(flavor = "multi_thread")]
async fn the_printed_comment_command_posts_and_edits_comments_that_are_delivered_signed() {
    use axum::{body::Bytes, http::HeaderMap, routing::post};
    use sandcastle_local::fake_github::{Installation, Repos, router_with_app};

    // the receiver, in serve's place
    let (sent, delivered) = tokio::sync::mpsc::unbounded_channel::<(HeaderMap, Bytes)>();
    let receiver = axum::Router::new().route(
        "/github/webhook",
        post(move |headers: HeaderMap, body: Bytes| async move {
            sent.send((headers, body)).unwrap();
            axum::http::StatusCode::NO_CONTENT
        }),
    );
    let serve = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let serve_port = serve.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(serve, receiver).await.unwrap() });
    let github = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let github_url = format!("http://{}", github.local_addr().unwrap());

    let s = Stand::with(serve_port, &github_url);
    assert_eq!(s.lib("app_secret").0, 0);
    let read = |name: &str| std::fs::read_to_string(s.dir().join("data").join(name)).unwrap();
    let secret = read("github-webhook-secret");
    let repos = Repos::load(&std::path::Path::new(ROOT).join("demo/repos")).unwrap();
    let installation = Installation {
        webhook_url: evaluated(&s, "SANDCASTLE_WEBHOOK_URL"),
        webhook_secret: secret.clone(),
        token: read("github-bot-token"),
    };
    let fake = router_with_app(repos, None, Some(installation));
    tokio::spawn(async move { axum::serve(github, fake).await.unwrap() });

    let mut c = Comments {
        command: evaluated(&s, "SANDCASTLE_COMMENT"),
        secret,
        delivered,
    };
    let id = comments_are_created_edited_and_by_the_bot(&mut c).await;
    the_printed_example_and_a_pull_request_take_comments(&s, &mut c, &github_url).await;
    comments_are_refused(&c, id).await;
    the_issue_page_posts_and_shows_comments(&s, &mut c, &github_url, id).await;
}

/// The printed comment command, and the receiver of the webhook deliveries.
struct Comments {
    command: String,
    secret: String,
    delivered: tokio::sync::mpsc::UnboundedReceiver<(axum::http::HeaderMap, axum::body::Bytes)>,
}

impl Comments {
    /// Runs the command with `args`: its code, standard output and error.
    async fn comment(&self, args: &str) -> (Option<i32>, String, String) {
        let line = format!("{} {args}", self.command);
        let out = tokio::task::spawn_blocking(move || {
            Command::new("sh")
                .args(["-c", &line])
                .current_dir("/")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        let stdout = String::from_utf8(out.stdout).unwrap();
        (
            out.status.code(),
            stdout,
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    /// The next delivery, its headers checked and its signature verified.
    async fn next(&mut self) -> serde_json::Value {
        let (headers, body) = self.delivered.recv().await.unwrap();
        let header = |name: &str| headers[name].to_str().unwrap().to_owned();
        assert_eq!(header("x-github-event"), "issue_comment");
        assert_eq!(header("content-type"), "application/json");
        assert_eq!(header("x-github-delivery").len(), 36);
        let signed = header("x-hub-signature-256");
        assert!(sandcastle_core::webhook::verifies(
            self.secret.as_bytes(),
            &body,
            &signed
        ));
        serde_json::from_slice(&body).unwrap()
    }
}

/// A comment created, edited, and one by the bot: the deliveries; the id of
/// the first comment.
async fn comments_are_created_edited_and_by_the_bot(c: &mut Comments) -> u64 {
    use serde_json::Value;

    let (code, out, err) = c.comment("demo-agent 1 'sandcastle list \"quoted\"'").await;
    assert_eq!(code, Some(0), "{err}");
    let created: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(created["body"], "sandcastle list \"quoted\"");
    assert_eq!(created["user"]["login"], "demo-agent");
    assert_eq!(created["user"]["type"], "User");
    let id = created["id"].as_u64().unwrap();
    let event = c.next().await;
    assert_eq!(event["action"], "created");
    assert_eq!(event["comment"], created);
    assert_eq!(event["sender"]["login"], "demo-agent");
    assert_eq!(event["issue"]["number"], 1);
    assert!(event["issue"].get("pull_request").is_none(), "{event}");
    assert_eq!(event["repository"]["full_name"], "demo/hello");
    assert_eq!(event["repository"]["name"], "hello");
    assert_eq!(event["repository"]["owner"]["login"], "demo");
    assert!(event["installation"]["id"].is_u64(), "{event}");

    let (code, out, err) = c
        .comment(&format!("demo-agent edit {id} 'sandcastle status'"))
        .await;
    assert_eq!(code, Some(0), "{err}");
    let edited: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (edited["id"].as_u64(), edited["body"].as_str()),
        (Some(id), Some("sandcastle status"))
    );
    let event = c.next().await;
    assert_eq!(event["action"], "edited");
    assert_eq!(
        event["changes"]["body"]["from"],
        "sandcastle list \"quoted\""
    );
    assert_eq!(event["comment"]["body"], "sandcastle status");

    let (code, out, err) = c.comment("'sandcastle-stand[bot]' 2 'a reply'").await;
    assert_eq!(code, Some(0), "{err}");
    let bot: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(bot["user"]["login"], "sandcastle-stand[bot]");
    assert_eq!(bot["user"]["type"], "Bot");
    let event = c.next().await;
    assert_eq!(event["sender"]["type"], "Bot");
    assert_eq!(event["issue"]["number"], 2);
    assert!(bot["id"].as_u64().unwrap() > id);
    id
}

/// The printed example, run as copied, and a pull request's number.
async fn the_printed_example_and_a_pull_request_take_comments(
    s: &Stand,
    c: &mut Comments,
    github_url: &str,
) {
    use serde_json::Value;

    // the printed example, run as copied
    let example = evaluated(s, "SANDCASTLE_POST_COMMENT");
    let example = example.strip_prefix(&c.command).unwrap().to_owned();
    let (code, out, err) = c.comment(&example).await;
    assert_eq!(code, Some(0), "{err}");
    let posted: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(posted["body"], "sandcastle list");
    assert_eq!(posted["user"]["login"], "demo-agent");
    assert_eq!(c.next().await["issue"]["number"], 1);

    // a pull request's number takes a comment too, delivered as GitHub does
    let (code, out, err) = c.comment("demo-agent 3 'sandcastle list'").await;
    assert_eq!(code, Some(0), "{err}");
    let on_pr: Value = serde_json::from_str(&out).unwrap();
    assert!(
        on_pr["html_url"].as_str().unwrap().contains("/pull/3#"),
        "{on_pr}"
    );
    let event = c.next().await;
    assert_eq!(event["issue"]["number"], 3);
    assert_eq!(
        event["issue"]["pull_request"]["html_url"],
        format!("{github_url}/demo/hello/pull/3")
    );
    assert!(
        event["issue"]["pull_request"]["merged_at"].is_null(),
        "{event}"
    );
}

/// Refusals: another's comment, an account the stand has not, a number of
/// neither.
async fn comments_are_refused(c: &Comments, id: u64) {
    let (code, _, err) = c
        .comment(&format!("demo-reader edit {id} 'sandcastle list'"))
        .await;
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("403"), "{err}");
    assert_eq!(c.comment("someone 1 'sandcastle list'").await.0, Some(2));
    let (code, _, err) = c.comment("demo-agent 7 'sandcastle list'").await;
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("404"), "{err}");
}

/// The issue's page: its comments, and its form posting one as a demo account.
async fn the_issue_page_posts_and_shows_comments(
    s: &Stand,
    c: &mut Comments,
    github_url: &str,
    id: u64,
) {
    let page_url = evaluated(s, "SANDCASTLE_ISSUE_PAGE");
    let browser = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let posted = browser
        .post(&page_url)
        .form(&[("login", "demo-outsider"), ("body", "sandcastle list")])
        .send()
        .await
        .unwrap();
    assert_eq!(posted.status(), 303);
    let long = "x".repeat(sandcastle_local::fake_github::MAX_COMMENT_CHARS + 1);
    let refused = browser
        .post(&page_url)
        .form(&[("login", "demo-agent"), ("body", long.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 422);
    // the API refuses a body over GitHub's limit too, created or edited:
    // nothing stored (the page below shows none)
    let api = format!("{github_url}/repos/demo/hello/issues");
    for (method, url) in [
        (reqwest::Method::POST, format!("{api}/1/comments")),
        (reqwest::Method::PATCH, format!("{api}/comments/{id}")),
    ] {
        let refused = browser
            .request(method, url)
            .bearer_auth(sandcastle_local::fake_github::USERS[0].1)
            .json(&serde_json::json!({"body": long}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), 422);
    }
    let event = c.next().await;
    assert_eq!(event["action"], "created");
    assert_eq!(event["comment"]["user"]["login"], "demo-outsider");
    let page = browser.get(&page_url).send().await.unwrap();
    assert_eq!(page.status(), 200);
    let page = page.text().await.unwrap();
    for shown in [
        "sandcastle status",
        "demo-outsider",
        "demo-reader",
        &id.to_string(),
    ] {
        assert!(page.contains(shown), "{shown}: {page}");
    }
    assert!(!page.contains(&long[..100]), "a long body is stored");
    assert!(
        !page.contains("a reply"),
        "issue 2's comment on issue 1's page"
    );
}
