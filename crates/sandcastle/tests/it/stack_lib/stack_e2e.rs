//! `scripts/stack-e2e.sh` on a host that lacks what it needs.

use std::{os::unix::fs::symlink, process::Command};

use super::ROOT;

/// Without cargo, which builds the tests, it names the tool and exits 75
/// (`BLOCKED`), as for any other tool of the host, whatever it is asked.
#[test]
fn stack_e2e_names_a_missing_cargo_and_is_blocked() {
    // a PATH of the shell's own tools alone
    let path = tempfile::tempdir().unwrap();
    for tool in ["bash", "dirname", "sed"] {
        let found = Command::new("bash")
            .args(["-c", "type -P \"$0\"", tool])
            .output()
            .unwrap();
        let found = String::from_utf8(found.stdout).unwrap();
        symlink(found.trim(), path.path().join(tool)).unwrap();
    }
    for args in [
        &["--list", "local_mcp_two_services"][..],
        &["local_mcp_two_services"],
    ] {
        let ran = Command::new(path.path().join("bash"))
            .arg("scripts/stack-e2e.sh")
            .args(args)
            .current_dir(ROOT)
            .env("PATH", path.path())
            .output()
            .unwrap();
        let said = String::from_utf8(ran.stderr).unwrap();
        assert_eq!(ran.status.code(), Some(75), "{args:?}: {said}");
        assert!(said.contains("cargo is not on PATH"), "{args:?}: {said}");
    }
}
