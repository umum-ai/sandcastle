//! The config and settings stack-lib.sh writes for the stand, the limits in
//! effect, and the reconcile command `stack_env` prints.

use super::*;

/// The config `stack_control` writes, parsed as `serve` parses it.
fn config(env: &[(&str, &str)]) -> sandcastle_core::config::Config {
    let text = lib_out("stack_control host", env);
    sandcastle_core::config::Config::from_yaml(&text).unwrap()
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
/// environment, starts the local stand with 30s and 3 and no TTL, and the
/// Google Cloud stand with 90m and 10 (demo/gcp-walk-49.md's start). The
/// walks of the local stand start it
/// without the project, with 30m: a staging awaiting a manual approval
/// outlives a walk of a few minutes. The walks that wait for an expiry start
/// a fresh stand with a 2m TTL instead. Both entries select the Google Cloud
/// stand's project, fixmate-r0.
#[test]
fn the_t3_entry_starts_the_stand_with_the_walks_limits() {
    let t3: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{ROOT}/t3.json")).unwrap()).unwrap();
    let entry = |name: &str| {
        t3["scripts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == name)
            .unwrap()["command"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let project = "SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0 ";
    let gcp = "SANDCASTLE_GCP_TTL=90m SANDCASTLE_GCP_STAGINGS=10 ";
    assert_eq!(
        entry("stack-up"),
        format!(
            "env {project}{gcp}SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh"
        )
    );
    assert_eq!(
        entry("stack-down"),
        format!("env {project}./scripts/stack-down.sh")
    );
    // demo/gcp-walk-49.md's second gcp-up (its 18) starts with the entry's
    // inputs: the same config, so the same image
    let walk = std::fs::read_to_string(format!("{ROOT}/demo/gcp-walk-49.md")).unwrap();
    let again = format!(
        "EPIC_ID=\"$SANDCASTLE_GCP_EPIC_ID\" {} >",
        entry("stack-up").replace("stack-up.sh", "gcp-up.sh")
    );
    assert!(walk.lines().any(|l| l.starts_with(&again)), "{again}");
    let command = &entry("stack-up").replace(&format!("{project}{gcp}"), "SANDCASTLE_TTL=30m ");
    let short = command.replace("TTL=30m", "TTL=2m");

    // A command's own environment in an empty one, with stack-up's limit
    // check, config and printed values in place of the start of services.
    let in_env = |command: &str, script: &str| {
        let prefix = command.strip_suffix("./scripts/stack-up.sh").unwrap();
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
    // The documented walks start the stand as the entry does, but those that
    // wait for an expiry: they start a fresh one with the short TTL.
    for (doc, start) in [
        ("demo/rest-cli.md", command),
        ("demo/pulls.md", command),
        ("demo/basis.md", command),
        ("demo/stacks.md", &short),
        ("demo/config.md", &short),
        ("demo/comments.md", &short),
        ("demo/README.md", &short),
    ] {
        let text = std::fs::read_to_string(format!("{ROOT}/{doc}")).unwrap();
        let lines: Vec<_> = text.lines().collect();
        let starts: Vec<_> = (0..lines.len())
            .filter(|&i| lines[i].contains("./scripts/stack-up.sh)\""))
            .collect();
        assert!(!starts.is_empty(), "{doc} starts no stand");
        for i in starts {
            let line = lines[i];
            assert!(
                line.contains(&format!("eval \"$(EPIC_ID=… {start})\"")),
                "{doc}: {line}"
            );
            // a short-TTL walk starts afresh, but the instance with nothing approved
            let fresh = lines[i - 1].starts_with("EPIC_ID=… ./scripts/stack-down.sh")
                || lines[i - 1] == "export SANDCASTLE_UNAPPROVED=1";
            assert!(start == command || fresh, "{doc}: {line}");
        }
    }

    let limits = |command: &str| {
        let c = sandcastle_core::config::Config::from_yaml(&in_env(command, "stack_control host"))
            .unwrap();
        (
            c.limits.ttl.as_secs(),
            c.limits.expiry_interval.as_secs(),
            c.limits.stagings,
        )
    };
    assert_eq!(limits(command), (1800, 30, 3));
    assert_eq!(limits(&short), (120, 30, 3));
    let printed = in_env(command, "stack_env 8080 http://gh tok reg:5000");
    for line in [
        "SANDCASTLE_TTL=30m",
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
    for (key, script) in [
        ("SANDCASTLE_REGISTRY_BLOB=", "/registry-blob"),
        // how demo-agent's CLI logs in, beside the approver's
        ("SANDCASTLE_LOGIN=", "/agent-login"),
        ("SANDCASTLE_APPROVER_LOGIN=", "/approver-login"),
    ] {
        assert!(
            defaults
                .lines()
                .any(|l| l.starts_with(key) && l.ends_with(script)),
            "{key} in {defaults}"
        );
    }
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
