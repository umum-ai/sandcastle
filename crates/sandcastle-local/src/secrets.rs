//! The local adapter's secret area (PRD §8 `Secrets`, §11.2): files of the
//! instance's data directory, outside the Store, readable only by their
//! owner.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use anyhow::{Context, ensure};

/// The file of the key that signs the instance's access tokens.
pub const SIGNING_KEY: &str = "signing-key";

const KEY_BYTES: usize = 32;

/// The key that signs the instance's access tokens, from `<data>/signing-key`:
/// made (random, mode 0600) at the first call, read again at every later one,
/// so tokens outlive a restart of `serve`.
pub fn signing_key(data: &Path) -> anyhow::Result<Vec<u8>> {
    let path = data.join(SIGNING_KEY);
    if !path.exists() {
        fs::create_dir_all(data).with_context(|| format!("creating {}", data.display()))?;
        let mut key = [0u8; KEY_BYTES];
        getrandom::fill(&mut key).map_err(|e| anyhow::anyhow!("a random signing key: {e}"))?;
        // Written whole beside it, then linked in place (which never replaces
        // a key already there): no start ever reads a key half written.
        let partial = data.join(format!("{SIGNING_KEY}.{}", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&partial)
            .with_context(|| format!("creating {}", partial.display()))?;
        file.write_all(&key)?;
        file.sync_all()?;
        let linked = fs::hard_link(&partial, &path);
        let _ = fs::remove_file(&partial);
        match linked {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(e).with_context(|| format!("creating {}", path.display()));
            }
            _ => {}
        }
    }
    let key = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        key.len() == KEY_BYTES,
        "{} is not a signing key of {KEY_BYTES} bytes",
        path.display()
    );
    Ok(key)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn the_key_is_made_once_readable_only_by_its_owner_and_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let key = signing_key(&data).unwrap();
        assert_eq!(key.len(), KEY_BYTES);
        let mode = fs::metadata(data.join(SIGNING_KEY))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(signing_key(&data).unwrap(), key);
        assert_eq!(
            fs::read_dir(&data).unwrap().count(),
            1,
            "no partial file left"
        );
        let other = tempfile::tempdir().unwrap();
        assert_ne!(signing_key(other.path()).unwrap(), key);
    }
}
