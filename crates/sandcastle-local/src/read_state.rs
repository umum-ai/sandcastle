//! The local adapter's shared states (PRD §12 `read_state`): state files
//! the instance settings list (`cloud.local.read_state`), read and never
//! written.
//!
//! A source is judged on its resolved path (every symbolic link and `..`
//! followed): it may not be inside the stagings' state directory (an
//! alias), nor inside the data directory, nor may its file, its directory
//! or an existing lock of it (`OpenTofu`'s local backend's
//! `.<file>.lock.info` beside it) be writable by the instance's account by
//! their mode bits (an overlap). The mode bits are read, not `access(2)`:
//! the judgement is the same for root, which `access` always lets write.
//! Each read judges alias and overlap again before it reads.

use std::{
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

use async_trait::async_trait;
use sandcastle_core::providers::SharedStates;

pub struct LocalStates {
    /// `cloud.local.read_state`: the state files a config may list.
    pub listed: Vec<String>,
    /// `cloud.local.data`, the directory the instance owns.
    pub data: PathBuf,
    /// The stagings' state directory, inside `data`.
    pub state_dir: PathBuf,
}

/// `path` with every symbolic link and `..` resolved, component by
/// component: an existing prefix canonicalized (a dangling link judged on
/// where it points), the rest, past the first that does not exist, as it
/// is with its `..` taken lexically.
fn resolved(path: &Path) -> std::io::Result<PathBuf> {
    let mut at = PathBuf::from("/");
    let mut exists = true;
    for part in std::path::absolute(path)?.components() {
        match part {
            Component::ParentDir => {
                at.pop();
            }
            Component::Normal(name) => {
                at.push(name);
                if !exists {
                    continue;
                }
                match std::fs::canonicalize(&at) {
                    Ok(real) => at = real,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        if let Ok(target) = std::fs::read_link(&at) {
                            at.pop();
                            at = resolved(&at.join(target))?;
                        } else {
                            exists = false;
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    Ok(at)
}

/// Whether the mode bits of `meta` let this process's account write: the
/// owner's bits when it owns it, else the group's when one of its groups
/// does, else the others'.
fn writable(meta: &std::fs::Metadata) -> bool {
    // SAFETY: geteuid(2) and getegid(2) cannot fail.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    let mode = meta.mode();
    if meta.uid() == uid {
        return mode & 0o200 != 0;
    }
    if meta.gid() == gid || groups().contains(&meta.gid()) {
        return mode & 0o020 != 0;
    }
    mode & 0o002 != 0
}

/// This process's supplementary groups.
fn groups() -> Vec<libc::gid_t> {
    // SAFETY: getgroups(2) with a size of 0 only counts them.
    let n = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    let Ok(len) = usize::try_from(n) else {
        return Vec::new();
    };
    let mut groups = vec![0; len];
    // SAFETY: the buffer holds `n` entries.
    let n = unsafe { libc::getgroups(n, groups.as_mut_ptr()) };
    groups.truncate(usize::try_from(n).unwrap_or(0));
    groups
}

/// The lock `OpenTofu`'s local backend writes beside the state `file`.
fn lock_of(file: &Path) -> Option<PathBuf> {
    let name = file.file_name()?.to_string_lossy();
    Some(file.with_file_name(format!(".{name}.lock.info")))
}

impl LocalStates {
    /// The resolved path of the listed `source` and its alias or overlap,
    /// each a problem naming it; `Err` (naming it) when it is not listed
    /// or cannot be judged.
    fn judged(&self, source: &str) -> anyhow::Result<(PathBuf, Vec<String>)> {
        if !self.listed.iter().any(|l| l == source) {
            anyhow::bail!(
                "{source} is not listed in the instance settings' cloud.local.read_state"
            );
        }
        let unjudged = |e: std::io::Error| anyhow::anyhow!("{source} cannot be judged: {e}");
        let path = resolved(Path::new(source)).map_err(unjudged)?;
        let state = resolved(&self.state_dir).map_err(unjudged)?;
        if path.starts_with(&state) {
            let problem = format!(
                "{source} aliases into the stagings' own state, {}",
                self.state_dir.display()
            );
            return Ok((path, vec![problem]));
        }
        let data = resolved(&self.data).map_err(unjudged)?;
        if path.starts_with(&data) {
            let problem = format!(
                "{source} overlaps the instance's data directory {}, which its runs write",
                self.data.display()
            );
            return Ok((path, vec![problem]));
        }
        let mut problems = Vec::new();
        let dir = path.parent().map(Path::to_path_buf);
        let lock = lock_of(&path);
        let parts = [
            ("the state file", Some(path.clone())),
            ("its directory", dir),
            ("its lock", lock),
        ];
        for (what, at) in parts {
            let Some(at) = at else { continue };
            match std::fs::metadata(&at) {
                Ok(meta) if writable(&meta) => problems.push(format!(
                    "{source} overlaps what a run could write: {what} {} is writable by the instance's account",
                    at.display()
                )),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(unjudged(e)),
            }
        }
        Ok((path, problems))
    }
}

#[async_trait]
impl SharedStates for LocalStates {
    async fn reach(&self, source: &str) -> Vec<String> {
        let (path, mut problems) = match self.judged(source) {
            Ok(judged) => judged,
            Err(e) => return vec![format!("{e:#}")],
        };
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => problems.push(format!("{source} is not a file")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                problems.push(format!("{source} does not exist"));
            }
            Err(e) => problems.push(format!("{source} cannot be judged: {e}")),
        }
        problems
    }

    async fn read(&self, source: &str) -> anyhow::Result<Vec<u8>> {
        let (path, problems) = self.judged(source)?;
        if !problems.is_empty() {
            anyhow::bail!("refused: {}", problems.join("; "));
        }
        // the resolved path, judged above: a link changed since is not followed
        std::fs::read(&path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
    }
}
