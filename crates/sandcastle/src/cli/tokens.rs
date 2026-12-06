//! The token directory: one owner-only file per instance URL.

use std::{fmt::Write as _, io::Write, path::PathBuf};

use sandcastle_core::pkce;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Context, Res, TOKEN_DIR, said};

/// The tokens of one instance as its file keeps them.
#[derive(Serialize, Deserialize)]
pub(super) struct Stored {
    pub(super) url: String,
    pub(super) access_token: String,
    /// Seconds since the epoch on the CLI's clock.
    pub(super) expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) refresh_token: Option<String>,
}

/// The token directory: one owner-only file per instance URL, named by the
/// SHA-256 of the URL.
pub(super) struct Tokens {
    dir: PathBuf,
}

impl Tokens {
    pub(super) fn of(cx: &Context) -> Res<Self> {
        let dir = if let Some(dir) = cx.var(TOKEN_DIR) {
            PathBuf::from(dir)
        } else if let Some(xdg) = cx.var("XDG_CONFIG_HOME") {
            PathBuf::from(xdg).join("sandcastle/tokens")
        } else if let Some(home) = cx.var("HOME") {
            PathBuf::from(home).join(".config/sandcastle/tokens")
        } else {
            return Err(said(format!(
                "no directory for tokens: set {TOKEN_DIR}, XDG_CONFIG_HOME or HOME"
            )));
        };
        Ok(Self { dir })
    }

    fn file(&self, url: &str) -> PathBuf {
        let hash = Sha256::digest(url.as_bytes())
            .iter()
            .fold(String::new(), |mut hash, b| {
                let _ = write!(hash, "{b:02x}");
                hash
            });
        self.dir.join(format!("{hash}.json"))
    }

    pub(super) fn load(&self, url: &str) -> Res<Option<Stored>> {
        let file = self.file(url);
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(said(format!("reading {}: {e}", file.display()))),
        };
        let stored: Stored = serde_json::from_slice(&bytes)
            .map_err(|e| said(format!("{} is not a token file: {e}", file.display())))?;
        Ok((stored.url == url).then_some(stored))
    }

    /// Replaces the instance's file at once: written owner-only beside it,
    /// then renamed over it.
    pub(super) fn save(&self, stored: &Stored) -> Res<()> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let failed =
            |e: std::io::Error| said(format!("storing the token in {}: {e}", self.dir.display()));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(failed)?;
        let temp = self.dir.join(format!(".{}.tmp", pkce::random()));
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .and_then(|mut f| {
                f.write_all(&serde_json::to_vec(stored).expect("JSON of strings and a number"))?;
                f.sync_all()
            })
            .and_then(|()| std::fs::rename(&temp, self.file(&stored.url)));
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written.map_err(failed)
    }
}
