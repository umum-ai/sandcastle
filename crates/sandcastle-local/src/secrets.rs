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

/// The file of the GitHub App's client secret, which the browser flow's
/// upstream leg sends to GitHub (`stack-up` writes the stand's).
pub const GITHUB_APP_SECRET: &str = "github-app-client-secret";

/// The file of the secret GitHub signs webhook deliveries with
/// (`X-Hub-Signature-256`); without it `serve` takes no delivery.
pub const GITHUB_WEBHOOK_SECRET: &str = "github-webhook-secret";

/// The file of the token `serve` writes to GitHub with, as Sandcastle's bot
/// account (the stand's fake GitHub takes it as `sandcastle-stand[bot]`).
pub const GITHUB_BOT_TOKEN: &str = "github-bot-token";

/// The file of the optional password on links to full output (none: links
/// open without one).
pub const LINK_PASSWORD: &str = "link-password";

/// The secret `name` of the area `data` (its file, without a final newline),
/// or `None` when there is none. A file others may read is refused. No error
/// shows the content.
///
/// # Errors
///
/// When the file cannot be read, may be read by others than its owner, or is empty.
pub fn secret(data: &Path, name: &str) -> anyhow::Result<Option<String>> {
    use std::os::unix::fs::PermissionsExt;
    let path = data.join(name);
    let meta = match fs::metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        meta => meta.with_context(|| format!("reading {}", path.display()))?,
    };
    ensure!(
        meta.permissions().mode().trailing_zeros() >= 6,
        "{} may be read by others than its owner",
        path.display()
    );
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let text = text.strip_suffix('\n').unwrap_or(&text);
    ensure!(!text.is_empty(), "{} is empty", path.display());
    Ok(Some(text.to_owned()))
}

/// The key that signs the instance's access tokens, from `<data>/signing-key`:
/// made (random, mode 0600) at the first call, read again at every later one,
/// so tokens outlive a restart of `serve`.
///
/// # Errors
///
/// When the key cannot be made, linked in place or read.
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

    #[test]
    fn a_secret_is_read_from_its_owner_only_file_and_never_shown_in_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(secret(dir.path(), GITHUB_APP_SECRET).unwrap(), None);
        let path = dir.path().join(GITHUB_APP_SECRET);
        fs::write(&path, "s3cret-value\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let read = secret(dir.path(), GITHUB_APP_SECRET).unwrap();
        assert_eq!(read.as_deref(), Some("s3cret-value"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let error = format!("{:#}", secret(dir.path(), GITHUB_APP_SECRET).unwrap_err());
        assert!(!error.contains("s3cret"), "{error}");
    }

    #[test]
    fn the_link_password_is_refused_when_others_may_read_it_or_it_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(secret(dir.path(), LINK_PASSWORD).unwrap(), None);
        let path = dir.path().join(LINK_PASSWORD);
        fs::write(&path, "link-pass\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            secret(dir.path(), LINK_PASSWORD).unwrap().as_deref(),
            Some("link-pass")
        );
        for mode in [0o640, 0o604] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            let error = format!("{:#}", secret(dir.path(), LINK_PASSWORD).unwrap_err());
            assert!(error.contains("read by others"), "{error}");
            assert!(
                !error.contains("link-pass\n") && !error.contains(": link-pass"),
                "{error}"
            );
        }
        for empty in ["", "\n"] {
            fs::write(&path, empty).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            let error = format!("{:#}", secret(dir.path(), LINK_PASSWORD).unwrap_err());
            assert!(error.ends_with("is empty"), "{error}");
        }
    }
}
