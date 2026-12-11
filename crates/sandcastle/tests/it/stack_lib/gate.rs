//! The registry gate: taken while a stopped registry starts, outliving a
//! killed `stack-up`, and keeping the stand from its teardown.

use super::*;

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
stand_docker() {{ if [[ "$1 ${{3-}}" == "rm old-id" ]]; then GATE=""; fi; GATE="$GATE" docker "$@"; }}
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
        .args([
            "-c",
            "set -euo pipefail; source scripts/stack-lib.sh; registry_up 4243",
        ])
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
        .args([
            "-c",
            "set -euo pipefail; source scripts/stack-lib.sh; registry_gate_take $$",
        ])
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
