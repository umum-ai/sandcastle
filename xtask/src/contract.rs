//! The gate never runs the suites that reach outside the process: the `gcp` adapter's contract
//! tests, which call Google, and the end-to-end tests, which drive a running stand. Each is an
//! example, which `cargo test` builds and clippy's `--all-targets` lints, and which the gate's
//! test run (the artifacts cargo builds as tests) never executes, whatever
//! `SANDCASTLE_GCP_TEST_PROJECT` says. The check refuses a workspace where a suite is missing, or
//! is, or shares its sources with, a target the test run executes.

/// Each suite: its package and its target, an example of that package, whose
/// sources are in `examples/<target>/`.
const SUITES: [(&str, &str); 2] = [("sandcastle-gcp", "contract"), ("sandcastle-cli", "e2e")];

/// One line for each way the members query's answer `metadata` would have the gate run a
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
    Ok(SUITES
        .iter()
        .flat_map(|(package, suite)| refused_of(packages, package, suite))
        .collect())
}

/// [`refused`] of the one suite `suite` of `package`.
fn refused_of(packages: &[serde_json::Value], package: &str, suite: &str) -> Vec<String> {
    let sources = format!("/examples/{suite}/");
    let mut refused = Vec::new();
    let mut found = false;
    for member in packages {
        let name = member["name"].as_str().unwrap_or_default();
        for target in member["targets"].as_array().into_iter().flatten() {
            let kinds = target["kind"].as_array().cloned().unwrap_or_default();
            let example = kinds == [serde_json::json!("example")];
            let tested = target["test"] != false;
            let target_name = target["name"].as_str().unwrap_or_default();
            let path = target["src_path"].as_str().unwrap_or_default();
            if name == package && target_name == suite {
                found = true;
                if !example || tested {
                    refused.push(format!(
                        "the {suite} suite ({package}'s {suite}) is a target the gate's tests run: it must be an example with test = false"
                    ));
                }
            } else if path.contains(&sources) && (!example || tested) {
                refused.push(format!(
                    "{name}'s target {target_name} ({path}) is run by the gate's tests and holds the {suite} suite's sources"
                ));
            }
        }
    }
    if !found {
        refused.push(format!(
            "no {suite} suite: {package} has no example {suite}, so the gate neither builds nor lints it"
        ));
    }
    refused
}

#[cfg(test)]
mod tests {
    use super::refused;

    fn metadata(targets: &serde_json::Value) -> String {
        let e2e = serde_json::json!([target("example", "e2e", false)]);
        serde_json::json!({"packages": [
            {"name": "sandcastle-gcp", "targets": targets},
            {"name": "sandcastle-cli", "targets": e2e},
        ]})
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
    fn each_suite_is_checked() {
        let lines = refused(r#"{"packages": []}"#).unwrap();
        assert!(lines[0].starts_with("no contract suite"), "{lines:?}");
        assert!(lines[1].starts_with("no e2e suite"), "{lines:?}");
    }

    #[test]
    fn the_workspace_s_suites_are_built_and_never_run() {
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
