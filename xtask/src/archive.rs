//! The release ships the handbook sources and their supporting files.
//! Only an explicit entry in `book-files.txt` adds a file to the archive.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::Path;
use std::process::Command;

/// The archive's name among a release's assets.
pub const NAME: &str = "sandcastle-docs.tar.gz";

const MANIFEST: &str = "book-files.txt";

/// The files of a release, in a stable order relative to the repository root.
///
/// # Errors
///
/// Returns an error if the manifest is missing or malformed, a path does not
/// name a tracked regular file, or a symlink redirects any part of a path.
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
    let tracked: BTreeSet<_> = out.stdout.split(|byte| *byte == 0).collect();
    let root = root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let check = |name: &str| {
        if name.is_empty() || !tracked.contains(name.as_bytes()) {
            return Err(format!("{MANIFEST}: expected a tracked file, got {name:?}"));
        }
        let path = root.join(name);
        let resolved = path.canonicalize().map_err(|e| format!("{name}: {e}"))?;
        if path != resolved || !path.is_file() {
            return Err(format!("{name}: expected a regular file without symlinks"));
        }
        Ok(path)
    };
    let manifest = fs::read_to_string(check(MANIFEST)?).map_err(|e| format!("{MANIFEST}: {e}"))?;
    let mut packed = BTreeSet::new();
    for name in manifest.lines() {
        check(name)?;
        if !packed.insert(name.to_owned()) {
            return Err(format!("{MANIFEST}: duplicate entry {name}"));
        }
    }
    if !packed.contains(MANIFEST) {
        return Err(format!(
            "{MANIFEST} must include itself to rebuild the book"
        ));
    }
    Ok(packed)
}

/// Packs [`files`] of the checkout `root` into the gzipped tar `to`, under the directory
/// `sandcastle-<version>/`. The same files give the same bytes.
///
/// # Errors
///
/// When the files cannot be listed or read, or `to` cannot be written.
pub fn pack(root: &Path, version: &str, to: &Path) -> Result<(), String> {
    let packed = files(root)?;
    let failed = |e: std::io::Error| format!("{}: {e}", to.display());
    let gz = flate2::write::GzEncoder::new(
        File::create(to).map_err(failed)?,
        flate2::Compression::default(),
    );
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    tar.follow_symlinks(false);
    for path in packed {
        tar.append_path_with_name(root.join(&path), format!("sandcastle-{version}/{path}"))
            .map_err(|e| format!("{path}: {e}"))?;
    }
    let file = tar.into_inner().map_err(failed)?.finish();
    file.map(drop).map_err(failed)
}

#[cfg(test)]
mod tests;
