//! The config and settings stack-lib.sh writes for the stand, the limits in
//! effect, and the reconcile command `stack_env` prints.

use super::*;

/// The config `stack_control` writes, parsed as `serve` parses it.
fn config(env: &[(&str, &str)]) -> sandcastle_core::config::Config {
    let text = lib_out("stack_control host http://host:4250/package.txt", env);
    sandcastle_core::config::Config::from_yaml(&text).unwrap()
}

/// The config maps the demo stack's variable to the stand's env secret, and
/// the settings name the instance's env file in its data directory, where
/// `stack-up` writes that secret.
#[test]
fn the_config_names_the_env_secret_and_the_settings_its_env_file() {
    let c = config(&[]);
    let named: Vec<_> = c.env_secrets.iter().collect();
    assert_eq!(
        named,
        [(&"TF_VAR_demo_secret".to_owned(), &"demo-secret".to_owned())]
    );
    let local = settings().cloud.local.unwrap();
    assert_eq!(
        local.env_file.as_deref(),
        Some("/state/sandcastle/stacks/epic-a/data/env-secrets")
    );
    assert_eq!(local.data, "/state/sandcastle/stacks/epic-a/data");
    // every variant of the control repository names it too
    for variant in [
        "no-agent",
        "no-approver",
        "low-stagings",
        "terraform",
        "latest",
    ] {
        let text = crate::stand::variant(variant);
        assert!(
            text.contains("env_secrets: {TF_VAR_demo_secret: demo-secret}"),
            "{variant}"
        );
    }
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
            "demo/modules",
            "demo/platform"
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
/// environment, gives both stands the product's TTL and expiry interval
/// (decision 21: no timer of a stand tuned for a walk): the local stand's
/// config and the Google Cloud stand's, each as its script writes it from the
/// entry's environment, have `Limits::default()`'s, with 3 and 10 stagings.
/// Both entries select the Google Cloud stand's project, fixmate-r0.
#[test]
fn the_t3_entry_starts_both_stands_with_the_products_timers() {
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
    assert!(entry("stack-up").starts_with(&format!("env {project}")));
    assert_eq!(
        entry("stack-down"),
        format!("env {project}./scripts/stack-down.sh")
    );
    // A command's own environment in an empty one but the login's HOME,
    // with stack-up's limit check and a config in place of the start of
    // services.
    let in_env = |command: &str, script: &str| {
        let prefix = command.strip_suffix("./scripts/stack-up.sh").unwrap();
        let line = format!(
            "{prefix}bash -c 'set -euo pipefail; source scripts/stack-lib.sh; check_limits && {script}'"
        );
        let out = Command::new("sh")
            .args(["-c", &line])
            .current_dir(ROOT)
            .env_clear()
            .env("HOME", "/home/t3")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{line}: {stderr}");
        String::from_utf8(out.stdout).unwrap()
    };
    let limits = |config: &str| {
        let c = sandcastle_core::config::Config::from_yaml(config).unwrap();
        (c.limits.ttl, c.limits.expiry_interval, c.limits.stagings)
    };
    let product = sandcastle_core::config::Limits::default();
    let up = entry("stack-up");
    assert_eq!(
        limits(&in_env(
            &up,
            "stack_control host http://host:4250/package.txt"
        )),
        (product.ttl, product.expiry_interval, 3)
    );
    let gcp = "source scripts/stack-lib/gcp.sh; gcp_control r s gs://shared/stand";
    assert_eq!(
        limits(&in_env(&up, gcp)),
        (product.ttl, product.expiry_interval, 10)
    );
}

/// Every documented start of the local stand, in every demo walk but gcp's, is
/// `stack-up`'s entry of `t3.json` with the product's TTL and expiry interval:
/// no walk tunes a limit so that a timer fires (decision 21).
#[test]
fn the_walks_start_the_local_stand_with_the_product_s_timers() {
    let start = "eval \"$(EPIC_ID=… env SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)\"";
    let mut docs: Vec<_> = std::fs::read_dir(format!("{ROOT}/demo"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "md") && !p.ends_with("gcp.md"))
        .collect();
    docs.sort();
    for doc in docs {
        let text = std::fs::read_to_string(&doc).unwrap();
        for var in ["SANDCASTLE_TTL", "SANDCASTLE_EXPIRY_INTERVAL"] {
            assert!(!text.contains(var), "{}: {var}", doc.display());
        }
        for line in text
            .lines()
            .filter(|l| l.contains("./scripts/stack-up.sh)\""))
        {
            assert!(line.contains(start), "{}: {line}", doc.display());
        }
    }
}

/// What stack-up prints with the script's own defaults and an override.
#[test]
fn stack_up_prints_the_limits_in_effect() {
    let printed = |env: &str| {
        let script = "source scripts/stack-lib.sh; check_limits && stack_env 1 gh tok reg:5000";
        lib(
            Some("a"),
            &format!("{env} bash -c 'set -euo pipefail; {script}'"),
        )
        .1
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
    let script = format!(
        "set -euo pipefail\nsource {ROOT}/scripts/stack-lib.sh\nstack_scripts\nstack_env 1 gh tok reg:5000"
    );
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
