//! The gate's check of the length of a file (decision 14): no file the repository tracks holds more
//! than [`LIMIT`] lines, whatever its kind and wherever it lies, but the decision's two exceptions
//! ([`EXCEPTIONS`]). A file the repository does not track (`target/`, say) is not checked.

use std::{fs, io::ErrorKind, path::Path};

/// The most lines a tracked file may hold.
pub const LIMIT: usize = 500;

/// The tracked files the limit does not bind (decision 14): `Cargo.lock`, which is generated, and
/// the PRD, a document a reader needs whole.
const EXCEPTIONS: [&str; 2] = ["Cargo.lock", "docs/PRD.md"];

/// One line for every file of `tracked` (the output of `git ls-files -z` in `root`: paths relative
/// to `root`, each ended by a NUL) over [`LIMIT`] lines but [`EXCEPTIONS`],
/// `<path> has <n> lines, over the limit of 500`, by path. A symbolic link is not followed, and a
/// tracked file missing from the work tree has nothing to check.
///
/// # Errors
///
/// When a tracked file cannot be read.
pub fn over_limit(tracked: &str, root: &Path) -> Result<Vec<String>, String> {
    let mut paths: Vec<&str> = tracked
        .split('\0')
        .filter(|p| !p.is_empty() && !EXCEPTIONS.contains(p))
        .collect();
    paths.sort_unstable();
    let mut over = Vec::new();
    for path in paths {
        let full = root.join(path);
        let failed = |e: std::io::Error| format!("{path}: {e}");
        match fs::symlink_metadata(&full) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(failed(e)),
            Ok(meta) if !meta.is_file() => continue,
            Ok(_) => {}
        }
        let lines = lines(&fs::read(&full).map_err(failed)?);
        if lines > LIMIT {
            over.push(format!(
                "{path} has {lines} lines, over the limit of {LIMIT}"
            ));
        }
    }
    Ok(over)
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

    /// `paths` as `git ls-files -z` lists them.
    fn listed(paths: &[&str]) -> String {
        paths.iter().flat_map(|p| [*p, "\0"]).collect()
    }

    #[test]
    fn every_tracked_file_over_the_limit_is_named_with_its_length() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "a/src/lib.rs", 501);
        write(root, "scripts/long.sh", 900);
        write(root, "demo/README.md", 600);
        write(root, "b/src/main.rs", 500);
        let tracked = listed(&[
            "scripts/long.sh",
            "a/src/lib.rs",
            "b/src/main.rs",
            "demo/README.md",
        ]);
        assert_eq!(
            over_limit(&tracked, root),
            Ok(vec![
                "a/src/lib.rs has 501 lines, over the limit of 500".to_owned(),
                "demo/README.md has 600 lines, over the limit of 500".to_owned(),
                "scripts/long.sh has 900 lines, over the limit of 500".to_owned(),
            ])
        );
    }

    #[test]
    fn the_exceptions_an_untracked_file_and_a_symbolic_link_pass() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "Cargo.lock", 4000);
        write(root, "docs/PRD.md", 912);
        // the same names elsewhere are no exception
        write(root, "crates/a/Cargo.lock", 501);
        write(root, "PRD.md", 501);
        // untracked: not listed
        write(root, "target/debug/build.log", 9000);
        // a link to a long file is not followed
        write(root, "elsewhere/long.rs", 900);
        std::os::unix::fs::symlink(root.join("elsewhere/long.rs"), root.join("link.rs")).unwrap();
        let tracked = listed(&[
            "Cargo.lock",
            "PRD.md",
            "crates/a/Cargo.lock",
            "docs/PRD.md",
            "link.rs",
        ]);
        assert_eq!(
            over_limit(&tracked, root),
            Ok(vec![
                "PRD.md has 501 lines, over the limit of 500".to_owned(),
                "crates/a/Cargo.lock has 501 lines, over the limit of 500".to_owned(),
            ])
        );
    }

    #[test]
    fn a_tracked_file_missing_from_the_work_tree_passes() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(over_limit(&listed(&["gone.md"]), dir.path()), Ok(vec![]));
    }

    #[test]
    fn a_last_line_without_its_newline_counts() {
        assert_eq!(lines(b""), 0);
        assert_eq!(lines(b"a\nb\n"), 2);
        assert_eq!(lines(b"a\nb"), 2);
    }
}
