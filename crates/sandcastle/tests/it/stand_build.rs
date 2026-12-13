//! Only test builds enable the `sandcastle-core` feature `fault-injection`.
//! Check Cargo's feature resolution for the binary built by `stack-up`
//! (`cargo build -p sandcastle-cli`) without compiling or starting it.

use std::process::Command;

fn features(args: &[&str]) -> String {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let out = Command::new(env!("CARGO"))
        .args(["tree", "--frozen", "--prefix", "none"])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn the_binary_stack_up_builds_has_no_fault_injection_point() {
    let stand = features(&["-p", "sandcastle-cli", "-e", "no-dev,features"]);
    assert!(stand.contains("sandcastle-core v"), "{stand}");
    assert!(!stand.contains("fault-injection"), "{stand}");
    // the tests that stop executions do enable it: the check sees it
    let tests = features(&["-p", "sandcastle-server", "-e", "features"]);
    assert!(tests.contains(r#"sandcastle-core feature "fault-injection""#));
}
