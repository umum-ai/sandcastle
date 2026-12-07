//! The gate's check of the length of a file (decision 14): no file under the `src/` or the `tests/`
//! of a member of the workspace holds more than [`LIMIT`] lines, whatever its kind and however deep
//! it lies. There is no list of exceptions; files outside them (scripts, documents) are not checked
//! yet.

use std::{
    fs,
    path::{Path, PathBuf},
};

/// The most lines a file under a `src/` or a `tests/` may hold.
pub const LIMIT: usize = 500;

/// One line for every file over [`LIMIT`] lines under the `src/` or the `tests/` of a member of
/// `manifests` (name, manifest), `<path> has <n> lines, over the limit of 500`, the path relative to
/// `root`, by path. A `src/` or `tests/` that is itself a symbolic link is not followed.
///
/// # Errors
///
/// When a directory or a file under a `src/` or a `tests/` cannot be read.
pub fn over_limit(manifests: &[(String, String)], root: &Path) -> Result<Vec<String>, String> {
    let mut over = Vec::new();
    for (_, manifest) in manifests {
        for dir in ["src", "tests"] {
            let dir = Path::new(manifest).with_file_name(dir);
            if fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
                walk(&dir, &mut over)?;
            }
        }
    }
    // a member nested in another's directory is walked once
    over.sort();
    over.dedup();
    Ok(over
        .into_iter()
        .map(|(path, lines)| {
            let path = path.strip_prefix(root).unwrap_or(&path).display();
            format!("{path} has {lines} lines, over the limit of {LIMIT}")
        })
        .collect())
}

/// Adds every file under `dir` over [`LIMIT`] lines to `over`; a symbolic link is not followed.
fn walk(dir: &Path, over: &mut Vec<(PathBuf, usize)>) -> Result<(), String> {
    let failed = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    for entry in fs::read_dir(dir).map_err(|e| failed(dir, e))? {
        let entry = entry.map_err(|e| failed(dir, e))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| failed(&path, e))?;
        if kind.is_dir() {
            walk(&path, over)?;
        } else if kind.is_file() {
            let lines = lines(&fs::read(&path).map_err(|e| failed(&path, e))?);
            if lines > LIMIT {
                over.push((path, lines));
            }
        }
    }
    Ok(())
}

/// The lines of a file as `wc -l` counts them, a last line without its newline counted too.
fn lines(bytes: &[u8]) -> usize {
    bytes.split_inclusive(|&b| b == b'\n').count()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes `n` lines to `path` under `root`, its directories created.
    fn write(root: &Path, path: &str, n: usize) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "line\n".repeat(n)).unwrap();
    }

    /// The members `a` and `b` of the workspace at `root`, as the members query names them.
    fn members(root: &Path) -> Vec<(String, String)> {
        ["a", "b"]
            .map(|name| {
                let manifest = root.join(name).join("Cargo.toml");
                (name.to_owned(), manifest.display().to_string())
            })
            .to_vec()
    }

    #[test]
    fn every_file_over_the_limit_under_a_src_is_named_with_its_length() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "a/src/lib.rs", 501);
        write(root, "b/src/nested/deep/table.csv", 777);
        write(root, "b/src/main.rs", 500);
        write(root, "b/tests/it/main.rs", 501);
        assert_eq!(
            over_limit(&members(root), root),
            Ok(vec![
                "a/src/lib.rs has 501 lines, over the limit of 500".to_owned(),
                "b/src/nested/deep/table.csv has 777 lines, over the limit of 500".to_owned(),
                "b/tests/it/main.rs has 501 lines, over the limit of 500".to_owned(),
            ])
        );
    }

    #[test]
    fn a_file_of_exactly_the_limit_and_a_long_file_outside_src_pass() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "a/src/lib.rs", 500);
        write(root, "a/scripts/long.sh", 900);
        write(root, "b/README.md", 600);
        // a `tests/` that is a symbolic link is not followed
        write(root, "elsewhere/long.rs", 900);
        std::os::unix::fs::symlink(root.join("elsewhere"), root.join("b/tests")).unwrap();
        assert_eq!(over_limit(&members(root), root), Ok(vec![]));
    }

    #[test]
    fn a_last_line_without_its_newline_counts() {
        assert_eq!(lines(b""), 0);
        assert_eq!(lines(b"a\nb\n"), 2);
        assert_eq!(lines(b"a\nb"), 2);
    }
}
