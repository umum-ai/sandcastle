//! The gate's check that every member of the workspace takes the workspace's lints (decision 14):
//! its manifest sets the TOML boolean `lints.workspace` to `true`. The members are those cargo
//! reports (`cargo metadata --no-deps`), the xtask among them.

use std::fs;

/// The arguments of the members query.
pub const QUERY: [&str; 5] = ["metadata", "--format-version", "1", "--no-deps", "--locked"];

/// `Ok` when the manifest's effective `lints.workspace` is the boolean `true`, whatever TOML
/// form sets it (a `[lints]` table, a dotted key, an inline table); otherwise why not.
///
/// # Errors
///
/// What the manifest sets instead, or why it is not TOML.
pub fn takes_workspace_lints(manifest: &str) -> Result<(), String> {
    let table: toml::Table = manifest.parse().map_err(|e| format!("is not TOML: {e}"))?;
    match table.get("lints").and_then(|lints| lints.get("workspace")) {
        Some(toml::Value::Boolean(true)) => Ok(()),
        Some(toml::Value::Boolean(false)) => Err("sets lints.workspace = false".into()),
        Some(other) => Err(format!(
            "sets lints.workspace to a {}, not the boolean true",
            other.type_str()
        )),
        None => Err("does not set lints.workspace = true".into()),
    }
}

/// Every member of `metadata` (the members query's answer): its name and its manifest's path.
///
/// # Errors
///
/// When the answer is not cargo's metadata.
pub fn manifests(metadata: &str) -> Result<Vec<(String, String)>, String> {
    let metadata: serde_json::Value =
        serde_json::from_str(metadata).map_err(|e| format!("cargo metadata: {e}"))?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata: no packages")?;
    let mut manifests = Vec::new();
    for package in packages {
        let (Some(name), Some(path)) =
            (package["name"].as_str(), package["manifest_path"].as_str())
        else {
            return Err(format!(
                "cargo metadata: a package without its name or manifest: {package}"
            ));
        };
        manifests.push((name.to_owned(), path.to_owned()));
    }
    Ok(manifests)
}

/// One line for every member of `manifests` whose manifest does not take the workspace's lints,
/// naming the member, its manifest and why.
///
/// # Errors
///
/// When a manifest cannot be read.
pub fn without_lints(manifests: &[(String, String)]) -> Result<Vec<String>, String> {
    let mut refused = Vec::new();
    for (name, path) in manifests {
        let manifest = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        if let Err(why) = takes_workspace_lints(&manifest) {
            refused.push(format!("member `{name}` ({path}) {why}"));
        }
    }
    Ok(refused)
}

#[cfg(test)]
mod tests {
    use super::takes_workspace_lints;

    const PACKAGE: &str = "[package]\nname = \"m\"\n";

    fn check(rest: &str) -> Result<(), String> {
        takes_workspace_lints(&format!("{PACKAGE}{rest}"))
    }

    #[test]
    fn a_lints_table_or_a_dotted_key_setting_workspace_true_passes() {
        assert_eq!(check("\n[lints]\nworkspace = true\n"), Ok(()));
        // the root-level dotted key, before any table header
        assert_eq!(
            takes_workspace_lints(&format!("lints.workspace = true\n{PACKAGE}")),
            Ok(())
        );
    }

    #[test]
    fn a_manifest_without_an_effective_true_fails() {
        let missing = Err("does not set lints.workspace = true".to_owned());
        assert_eq!(check(""), missing);
        assert_eq!(check("\n[lints]\n"), missing);
        assert_eq!(
            check("\n[lints]\nworkspace = false\n"),
            Err("sets lints.workspace = false".to_owned())
        );
        // under another table, the same text is another key
        assert_eq!(
            check("\n[package.metadata]\nlints.workspace = true\n"),
            missing
        );
        // a comment or a string is no setting either
        assert_eq!(check("# [lints]\n# workspace = true\n"), missing);
        assert_eq!(
            check("\n[lints]\nworkspace = \"true\"\n"),
            Err("sets lints.workspace to a string, not the boolean true".to_owned())
        );
    }

    #[test]
    fn a_manifest_that_is_not_toml_fails() {
        assert!(check("[lints\n").unwrap_err().starts_with("is not TOML: "));
    }
}
