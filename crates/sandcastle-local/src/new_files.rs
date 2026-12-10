//! Files made only while absent, readable by their owner alone from their
//! creation: the secret area's, and the variables file of `bootstrap/gcp`.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use anyhow::{Context, bail};

/// Makes the file `name` of `dir` (mode 0600; `dir` too while absent) with
/// `content`: written whole beside it, then linked in place (which never
/// replaces a file already there), so no one reads it half written.
///
/// # Errors
///
/// When the file is there ([`io::ErrorKind::AlreadyExists`]) or cannot be made.
pub fn write_new(dir: &Path, name: &str, content: &[u8]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let partial = dir.join(format!("{name}.{}", std::process::id()));
    // one an earlier process of this id left may be readable by others
    let _ = fs::remove_file(&partial);
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)
        .and_then(|mut file| {
            file.write_all(content)?;
            file.sync_all()
        })
        .and_then(|()| fs::hard_link(&partial, dir.join(name)));
    let _ = fs::remove_file(&partial);
    written
}

/// Checks that each of `names` can be made in `dir`: none is there, and a
/// file can be made beside them (`dir` is made while absent).
///
/// # Errors
///
/// Naming the file that is there, or why none can be made.
pub fn check_new(dir: &Path, names: &[&str]) -> anyhow::Result<()> {
    for name in names {
        let path = dir.join(name);
        if fs::symlink_metadata(&path).is_ok() {
            bail!("{} is there already", path.display());
        }
    }
    let probe = format!(".sandcastle-{}", std::process::id());
    write_new(dir, &probe, b"")
        .and_then(|()| fs::remove_file(dir.join(&probe)))
        .with_context(|| format!("no file can be made in {}", dir.display()))
}

/// Makes every file of `files` (name, content) in `dir`, each as
/// [`write_new`], or none: when one cannot be made, those made are removed.
///
/// # Errors
///
/// Naming the file that cannot be made, and one made that cannot be removed.
pub fn write_all_new(dir: &Path, files: &[(&str, Vec<u8>)]) -> anyhow::Result<()> {
    for (at, (name, content)) in files.iter().enumerate() {
        let Err(e) = write_new(dir, name, content) else {
            continue;
        };
        let made = files[..at].iter().map(|(name, _)| dir.join(name));
        let left: Vec<_> = made
            .filter(|path| fs::remove_file(path).is_err())
            .map(|path| format!("; {} could not be removed", path.display()))
            .collect();
        let path = dir.join(name);
        return Err(e).with_context(|| format!("making {}{}", path.display(), left.concat()));
    }
    Ok(())
}
