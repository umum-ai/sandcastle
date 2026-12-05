//! What `scripts/stack-lib.sh` derives from `EPIC_ID` for `stack-up` and
//! `stack-down`: the data directory, the Docker label and the pattern that
//! selects the instance's processes. Ports are not derived: each daemon binds
//! port 0 and the system gives it a free one.

use std::process::Command;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// Sources stack-lib.sh with `EPIC_ID` (unset for `None`) and runs `script`.
fn lib(epic_id: Option<&str>, script: &str) -> (i32, String) {
    let mut bash = Command::new("bash");
    bash.arg("-c")
        .arg(format!("source scripts/stack-lib.sh; {script}"))
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", "/state")
        .env_remove("EPIC_ID");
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
        let script = format!(r#"[[ {cmdline:?} =~ $BIN_RE ]] && echo yes || echo no"#);
        lib(Some(id), &script).1 == "yes"
    };
    let bin = |id: &str| format!("/state/sandcastle/stacks/{id}/bin/sandcastle");
    assert!(matches("a", &format!("{} converge --name demo", bin("a"))));
    assert!(matches("a", &bin("a")));
    for other in ["a-2", "b", "aa"] {
        assert!(
            !matches("a", &format!("{} serve --config x", bin(other))),
            "{other}"
        );
    }
    assert!(!matches("a", &format!("{}-old serve", bin("a"))));
    assert!(!matches("a", &format!("vim {}", bin("a"))));
    assert_ne!(derived(Some("a"))[1], derived(Some("a-2"))[1]);
}

/// The config `stack_config` writes, parsed as `serve` parses it.
fn config(env: &[(&str, &str)]) -> sandcastle_core::config::Config {
    let mut bash = Command::new("bash");
    bash.arg("-c")
        .arg("source scripts/stack-lib.sh; check_limits && stack_config tok http://gh host")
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
    sandcastle_core::config::Config::from_yaml(&String::from_utf8(out.stdout).unwrap()).unwrap()
}

#[test]
fn the_config_holds_the_two_services_and_the_limits() {
    use std::time::Duration;
    let c = config(&[]);
    assert_eq!(c.services.keys().collect::<Vec<_>>(), ["hello", "web"]);
    assert_eq!(c.repos, ["demo/infra", "demo/hello", "demo/web"]);
    assert_eq!(c.cloud.local.unwrap().instance, "epic-a");
    assert_eq!(c.limits.ttl, Duration::from_secs(72 * 3600));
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
    assert_eq!(
        entry["command"],
        "env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh"
    );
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
