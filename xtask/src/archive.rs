//! The archive of an adopter's documents that a release publishes.
//!
//! It holds the README, the licence, the documents, the skills, `bootstrap/gcp`, the Google Cloud
//! example stack, and every other tracked file those documents link, so that a link opens in the
//! unpacked archive as in the repository.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Component, Path};
use std::process::Command;

/// The archive's name among a release's assets.
pub const NAME: &str = "sandcastle-docs.tar.gz";

/// What the archive holds whether a document links it or not: these files, and what lies under
/// these directories.
const PACKED: [&str; 6] = [
    "README.md",
    "LICENSE",
    "docs/",
    "skills/",
    "bootstrap/gcp/",
    "demo/repos/demo/infra-gcp/main/",
];

/// What of [`PACKED`] is for this repository's own work: packed only where a packed document links it.
const OWN: [&str; 2] = ["docs/agents/", "docs/contract/"];

/// The archive's files, by path from `root`, a checkout of the repository.
///
/// They are those of its tracked files that [`PACKED`] names, and those the packed documents link,
/// theirs too. A linked directory brings what is under it.
///
/// # Errors
///
/// When git does not list the tracked files, or a document cannot be read.
pub fn files(root: &Path) -> Result<BTreeSet<String>, String> {
    let out = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git ls-files: {e}"))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(format!("git ls-files: {}", said.trim()));
    }
    let listed = String::from_utf8_lossy(&out.stdout);
    let tracked: BTreeSet<&str> = listed.split_terminator('\0').collect();
    let under = |path: &str, dirs: &[&str]| dirs.iter().any(|dir| path.starts_with(dir));
    let mut todo: Vec<&str> = tracked
        .iter()
        .copied()
        .filter(|path| under(path, &PACKED) && !under(path, &OWN))
        .collect();
    let mut packed = BTreeSet::new();
    while let Some(path) = todo.pop() {
        if !packed.insert(path.to_owned()) || Path::new(&path).extension().is_none_or(|e| e != "md")
        {
            continue;
        }
        let text = fs::read_to_string(root.join(path)).map_err(|e| format!("{path}: {e}"))?;
        for target in links(&text).filter_map(|link| resolved(path, link)) {
            let dir = format!("{target}/");
            let linked = |path: &&str| **path == target || path.starts_with(&dir);
            todo.extend(tracked.iter().copied().filter(linked));
        }
    }
    Ok(packed)
}

/// The targets of `text`'s Markdown links, without their anchors; a link within the document is none.
fn links(text: &str) -> impl Iterator<Item = &str> {
    text.split("](")
        .skip(1)
        .filter_map(|rest| rest.split_once(')')?.0.split('#').next())
        .filter(|target| !target.is_empty())
}

/// The path from the repository's root of what `document` links as `link`; none outside the root.
fn resolved(document: &str, link: &str) -> Option<String> {
    let mut path: Vec<&str> = document.split('/').collect();
    path.pop();
    for part in Path::new(link).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(path.pop()?),
            Component::Normal(name) => path.push(name.to_str()?),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!path.is_empty()).then(|| path.join("/"))
}

/// Packs [`files`] of the checkout `root` into the gzipped tar `to`, under the directory
/// `sandcastle-<version>/`. The same files give the same bytes.
///
/// # Errors
///
/// When the files cannot be listed or read, or `to` cannot be written.
pub fn pack(root: &Path, version: &str, to: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", to.display());
    let gz = flate2::write::GzEncoder::new(
        File::create(to).map_err(failed)?,
        flate2::Compression::default(),
    );
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    tar.follow_symlinks(false);
    for path in files(root)? {
        tar.append_path_with_name(root.join(&path), format!("sandcastle-{version}/{path}"))
            .map_err(|e| format!("{path}: {e}"))?;
    }
    let file = tar.into_inner().map_err(failed)?.finish();
    file.map(drop).map_err(failed)
}

#[cfg(test)]
mod tests;
