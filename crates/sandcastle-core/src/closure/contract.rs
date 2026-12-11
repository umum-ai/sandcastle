//! The stack contract (PRD §9.1): what the stack's entry directory must
//! declare.

use std::{collections::BTreeSet, path::Path};

use super::{
    Reader,
    blocks::declarations,
    entry_dir,
    files::{is_json, tofu_files},
    is_override,
};

/// The variables the stack contract (PRD §9.1) needs its entry directory
/// to declare, and its output.
pub const CONTRACT_VARIABLES: [&str; 4] = ["name", "images", "assets", "refs"];
pub const CONTRACT_OUTPUT: &str = "sandcastle";

/// The stack contract of the stack's directory `entry` of the checkout at
/// `root`.
///
/// It is what of [`CONTRACT_VARIABLES`] and [`CONTRACT_OUTPUT`] no file of
/// the directory declares, each naming the directory. The files are those
/// the closure reads there under `reader` (no test file), an override file
/// declaring nothing, as in `OpenTofu` and Terraform. Nothing is read when
/// the directory is not one of the repository, and a file that does not
/// parse declares nothing: the closure refuses both.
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
            format!("{dir}: the stack's directory declares no {kind} \"{name}\", which the stack contract needs (PRD §9.1)")
        })
        .collect()
}
