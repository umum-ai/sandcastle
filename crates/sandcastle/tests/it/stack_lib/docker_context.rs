//! The Docker context of the stand, kept by a fresh serve and reconcile, and
//! the default context pinned by its endpoint.

use super::*;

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

/// The registry of cloud.local in the settings `serve_fresh` wrote.
fn registry_of(s: &Stand) -> String {
    let settings = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
    let settings = sandcastle_core::config::Settings::from_yaml(&settings).unwrap();
    settings.local().unwrap().registry.clone().unwrap()
}
