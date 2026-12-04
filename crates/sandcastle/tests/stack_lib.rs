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
