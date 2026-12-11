//! The files of a module directory as the binary reads them: the walk of
//! a path in the checkout and the extensions of module and test files.

use std::path::Path;

use super::{
    Block, Reader,
    blocks::{hcl_blocks, json_blocks},
};

pub(super) fn prefix(dir: &str) -> String {
    if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    }
}

/// The directory a local `source` names from `dir`; `None` when it leaves
/// the repository.
pub(super) fn resolve(dir: &str, source: &str) -> Option<String> {
    let mut path: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for segment in source.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                path.pop()?;
            }
            s => path.push(s),
        }
    }
    Some(path.join("/"))
}

/// Why [`walk`] refuses a path.
pub(super) enum Walk {
    /// `..` past the repository's root.
    Leaves,
    /// A component is no directory, or a symbolic link.
    NoDirectory,
}

/// `path` from the directory `dir` of the checkout at `root`, as the file
/// system walks it, before anything there is read: it must not leave the
/// repository, and each component it enters, before a `..` too, must be a
/// directory and no symbolic link (`link/..` would be the link target's
/// parent, outside perhaps).
pub(super) fn walk(root: &Path, dir: &str, path: &str) -> Result<String, Walk> {
    resolve(dir, path).ok_or(Walk::Leaves)?;
    let mut at: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                at.pop();
            }
            s => {
                at.push(s);
                if !is_directory(root, &at.join("/")) {
                    return Err(Walk::NoDirectory);
                }
            }
        }
    }
    Ok(at.join("/"))
}

/// Whether `dir` is a directory of the checkout, reached through no
/// symbolic link (one could lead out of the repository).
fn is_directory(root: &Path, dir: &str) -> bool {
    let mut at = root.to_path_buf();
    for segment in dir.split('/').filter(|s| !s.is_empty()) {
        at.push(segment);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_dir() => {}
            _ => return false,
        }
    }
    true
}

/// The regular files directly in `dir` whose names `keep` accepts, sorted.
fn files_in(root: &Path, dir: &str, keep: impl Fn(&str) -> bool) -> anyhow::Result<Vec<String>> {
    let mut names = Vec::new();
    // a link (to a directory outside the repository, perhaps) is not
    // followed: the closure's walk refuses it
    if !is_directory(root, dir) {
        return Ok(names);
    }
    for entry in std::fs::read_dir(root.join(dir))? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if entry.file_type()?.is_file() && keep(name) {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// `OpenTofu`'s file extensions, as its `fileExt` tells them; none is a
/// suffix of another.
const EXTENSIONS: [&str; 8] = [
    ".tf",
    ".tf.json",
    ".tftest.hcl",
    ".tftest.json",
    ".tofu",
    ".tofu.json",
    ".tofutest.hcl",
    ".tofutest.json",
];

pub fn extension(name: &str) -> Option<&'static str> {
    EXTENSIONS.into_iter().find(|e| name.ends_with(e))
}

fn is_test(ext: &str) -> bool {
    ext.contains("test")
}

/// `OpenTofu`'s and Terraform's `IsIgnoredFile`: hidden files and editors'
/// backups.
pub fn ignored(name: &str) -> bool {
    name.starts_with('.') || name.ends_with('~') || (name.starts_with('#') && name.ends_with('#'))
}

/// The files `init` of `reader` reads for `dir`, each with whether it is a
/// test file, as `OpenTofu`'s and Terraform's `dirFiles` select them: its
/// configuration files and, with `tests`, its test files and those of its
/// `tests/`; ignored names skipped, only the extensions `reader` reads, and
/// a `.tf…` file skipped beside the `.tofu…` file of the same name (which
/// only `OpenTofu` reads).
pub(super) fn tofu_files(
    root: &Path,
    dir: &str,
    tests: bool,
    reader: Reader,
) -> anyhow::Result<Vec<(String, bool)>> {
    let mut dirs = vec![(dir.to_owned(), false)];
    if tests {
        dirs.push((format!("{}tests", prefix(dir)), true));
    }
    let mut files = Vec::new();
    for (dir, only_tests) in dirs {
        let names = files_in(root, &dir, |n| {
            !ignored(n)
                && extension(n).is_some_and(|e| {
                    if !reader.reads(e) {
                        false
                    } else if only_tests {
                        is_test(e)
                    } else {
                        tests || !is_test(e)
                    }
                })
        })?;
        let shadowed = |name: &str, ext: &str| {
            let stem = &name[..name.len() - ext.len()];
            ext.starts_with(".tf")
                && names.contains(&format!("{stem}{}", ext.replacen(".tf", ".tofu", 1)))
        };
        for name in &names {
            let ext = extension(name).unwrap_or_default();
            if !shadowed(name, ext) {
                files.push((format!("{}{name}", prefix(&dir)), is_test(ext)));
            }
        }
    }
    Ok(files)
}

/// `override.*` and `*_override.*`, the name without its extension, whose
/// blocks may lack a `source`.
pub fn is_override(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    let base = extension(name).map_or(name, |e| &name[..name.len() - e.len()]);
    base == "override" || base.ends_with("_override")
}

/// Whether the module file `path` is in the JSON syntax (`.tf.json`,
/// `.tofu.json`, `.tftest.json`): its extension, as written, is `json`.
pub(super) fn is_json(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e == "json")
}

/// The `module` blocks of a file: top-level ones, and in a test file
/// those inside its `run` blocks.
pub(super) fn read_blocks(root: &Path, file: &str, test: bool) -> anyhow::Result<Vec<Block>> {
    let content = String::from_utf8(std::fs::read(root.join(file))?)?;
    if is_json(file) {
        json_blocks(&serde_json::from_str(&content)?, test)
    } else {
        hcl_blocks(&content, test)
    }
}
