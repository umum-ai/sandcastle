//! The gate never runs the `gcp` adapter's contract tests, which call Google: they are the
//! example `contract` of `sandcastle-gcp`, which `cargo test` builds and clippy's `--all-targets`
//! lints, and which the gate's test run (the artifacts cargo builds as tests) never executes,
//! whatever `SANDCASTLE_GCP_TEST_PROJECT` says. The check refuses a workspace where the suite is
//! missing, or is, or shares its sources with, a target the test run executes.

/// The package of the suite.
const PACKAGE: &str = "sandcastle-gcp";
/// The suite's target, an example.
const SUITE: &str = "contract";
/// The directory of the suite's sources.
const SOURCES: &str = "/examples/contract/";

/// One line for each way the members query's answer `metadata` would have the gate run the
/// suite, or not build it.
///
/// # Errors
///
/// When the answer is not cargo's metadata.
pub fn refused(metadata: &str) -> Result<Vec<String>, String> {
    let metadata: serde_json::Value =
        serde_json::from_str(metadata).map_err(|e| format!("cargo metadata: {e}"))?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata: no packages")?;
    let mut refused = Vec::new();
    let mut found = false;
    for package in packages {
        let name = package["name"].as_str().unwrap_or_default();
        for target in package["targets"].as_array().into_iter().flatten() {
            let kinds = target["kind"].as_array().cloned().unwrap_or_default();
            let example = kinds == [serde_json::json!("example")];
            let tested = target["test"] != false;
            let target_name = target["name"].as_str().unwrap_or_default();
            let path = target["src_path"].as_str().unwrap_or_default();
            if name == PACKAGE && target_name == SUITE {
                found = true;
                if !example || tested {
                    refused.push(format!(
                        "the contract suite ({PACKAGE}'s {SUITE}) is a target the gate's tests run: it must be an example with test = false"
                    ));
                }
            } else if path.contains(SOURCES) && (!example || tested) {
                refused.push(format!(
                    "{name}'s target {target_name} ({path}) is run by the gate's tests and holds the contract suite's sources"
                ));
            }
        }
    }
    if !found {
        refused.push(format!(
            "no contract suite: {PACKAGE} has no example {SUITE}, so the gate neither builds nor lints it"
        ));
    }
    Ok(refused)
}

#[cfg(test)]
mod tests {
    use super::refused;

    fn metadata(targets: &serde_json::Value) -> String {
        serde_json::json!({"packages": [{"name": "sandcastle-gcp", "targets": targets}]})
            .to_string()
    }

    fn target(kind: &str, name: &str, test: bool) -> serde_json::Value {
        let path = if name == "it" {
            "/w/crates/sandcastle-gcp/tests/it/main.rs".into()
        } else {
            format!("/w/crates/sandcastle-gcp/examples/{name}/main.rs")
        };
        serde_json::json!({"kind": [kind], "name": name, "test": test, "src_path": path})
    }

    #[test]
    fn the_suite_as_an_example_the_tests_do_not_run_passes() {
        let targets = serde_json::json!([
            target("example", "contract", false),
            target("test", "it", true)
        ]);
        assert_eq!(refused(&metadata(&targets)), Ok(vec![]));
    }

    #[test]
    fn the_suite_the_tests_would_run_is_refused() {
        for suite in [
            target("example", "contract", true),
            target("test", "contract", true),
        ] {
            let lines = refused(&metadata(&serde_json::json!([suite]))).unwrap();
            assert_eq!(lines.len(), 1, "{lines:?}");
        }
    }

    #[test]
    fn a_missing_suite_is_refused() {
        let lines = refused(&metadata(&serde_json::json!([target("test", "it", true)]))).unwrap();
        assert!(lines[0].starts_with("no contract suite"), "{lines:?}");
    }

    #[test]
    fn the_workspace_s_suite_is_built_and_never_run() {
        let out = std::process::Command::new(env!("CARGO"))
            .args(crate::members::QUERY)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let metadata = String::from_utf8(out.stdout).unwrap();
        assert_eq!(refused(&metadata), Ok(vec![]));
    }
}
