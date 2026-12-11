//! Offline checks for the stack's required declarations.

use std::{collections::BTreeSet, path::Path};

use super::{
    Reader,
    blocks::declarations,
    entry_dir,
    files::{is_json, tofu_files},
    is_override,
};

/// Every stack must declare these inputs, even with no assets or images.
pub const CONTRACT_VARIABLES: [&str; 4] = ["name", "images", "assets", "refs"];
/// The output that supplies URLs, migration jobs and probes.
pub const CONTRACT_OUTPUT: &str = "sandcastle";

/// Reports each required input or output missing from the stack's entry
/// directory in this checkout.
///
/// Use the selected binary's file rules. Test files cannot supply the
/// stack's declarations and overrides can only modify existing blocks.
/// The closure check reports paths outside the checkout and parse errors.
#[must_use]
pub fn contract(root: &Path, entry: &str, reader: Reader) -> Vec<String> {
    let Ok(entry) = entry_dir(root, entry) else {
        return Vec::new();
    };
    let mut declared = BTreeSet::new();
    for (path, _) in tofu_files(root, &entry, false, reader).unwrap_or_default() {
        if is_override(&path) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(&path)) else {
            continue;
        };
        declared.extend(declarations(&text, is_json(&path)).unwrap_or_default());
    }
    let dir = if entry.is_empty() { "." } else { &entry };
    let wanted = CONTRACT_VARIABLES.iter().map(|v| ("variable", *v));
    wanted
        .chain([("output", CONTRACT_OUTPUT)])
        .filter(|(kind, name)| !declared.contains(&(kind.to_string(), name.to_string())))
        .map(|(kind, name)| {
            format!("{dir}: the stack's directory declares no {kind} \"{name}\", which the stack contract needs")
        })
        .collect()
}
