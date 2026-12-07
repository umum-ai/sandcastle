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
use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der, PublicKeyX509Der},
    rsa::{KeyPair, KeySize},
    signature::KeyPair as _,
};
use base64::Engine as _;

/// The file of the key that signs the instance's access tokens.
pub const SIGNING_KEY: &str = "signing-key";

const KEY_BYTES: usize = 32;

/// The file of the GitHub App's client secret, which the browser flow's
/// upstream leg sends to GitHub (`stack-up` writes the stand's).
pub const GITHUB_APP_SECRET: &str = "github-app-client-secret";

/// The file of the secret GitHub signs webhook deliveries with
/// (`X-Hub-Signature-256`); without it `serve` takes no delivery.
pub const GITHUB_WEBHOOK_SECRET: &str = "github-webhook-secret";

/// The file of the GitHub App's id, the `iss` of its JWTs.
pub const GITHUB_APP_ID: &str = "github-app-id";

/// The file of the GitHub App's private key (PKCS#8 PEM), which signs its
/// JWTs: Sandcastle authenticates as the App with it, and acts on GitHub
/// with the installation tokens those JWTs mint.
pub const GITHUB_APP_KEY: &str = "github-app-key";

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
        let mut key = [0u8; KEY_BYTES];
        getrandom::fill(&mut key).map_err(|e| anyhow::anyhow!("a random signing key: {e}"))?;
        write_once(data, SIGNING_KEY, &key)?;
    }
    let key = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        key.len() == KEY_BYTES,
        "{} is not a signing key of {KEY_BYTES} bytes",
        path.display()
    );
    Ok(key)
}

/// Writes `content` as the secret `name` of the area `data` (mode 0600)
/// unless one is there: written whole beside it, then linked in place (which
/// never replaces a file already there), so no start reads it half written.
fn write_once(data: &Path, name: &str, content: &[u8]) -> anyhow::Result<()> {
    fs::create_dir_all(data).with_context(|| format!("creating {}", data.display()))?;
    let path = data.join(name);
    let partial = data.join(format!("{name}.{}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&partial)
        .with_context(|| format!("creating {}", partial.display()))?;
    file.write_all(content)?;
    file.sync_all()?;
    let linked = fs::hard_link(&partial, &path);
    let _ = fs::remove_file(&partial);
    match linked {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            Err(e).with_context(|| format!("creating {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// A new RSA-2048 key pair of a GitHub App, made with aws-lc-rs: its
/// private key as PKCS#8 PEM and its public key as `SubjectPublicKeyInfo`
/// PEM.
///
/// # Errors
///
/// When the key cannot be made.
pub fn app_key_pair() -> anyhow::Result<(String, String)> {
    let key = KeyPair::generate(KeySize::Rsa2048)
        .map_err(|_| anyhow::anyhow!("making an RSA key failed"))?;
    let private: Pkcs8V1Der = key
        .as_der()
        .map_err(|_| anyhow::anyhow!("encoding the key failed"))?;
    Ok((pem("PRIVATE KEY", private.as_ref()), public_pem(&key)?))
}

/// The GitHub App's private key of the area `data` (`github-app-key`), made
/// at the first call and kept at every later one; returns its public key
/// (`SubjectPublicKeyInfo` PEM), the one GitHub holds of the App.
///
/// # Errors
///
/// When the key cannot be made or written, or what is there is no PKCS#8
/// RSA key in PEM.
pub fn app_key(data: &Path) -> anyhow::Result<String> {
    if secret(data, GITHUB_APP_KEY)?.is_none() {
        let (private, _) = app_key_pair()?;
        write_once(data, GITHUB_APP_KEY, private.as_bytes())?;
    }
    let path = data.join(GITHUB_APP_KEY);
    let text = secret(data, GITHUB_APP_KEY)?.context("the key just made")?;
    let body: String = text.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(body)
        .with_context(|| format!("{} is no PEM", path.display()))?;
    let key = KeyPair::from_pkcs8(&der)
        .map_err(|e| anyhow::anyhow!("{} is no PKCS#8 RSA key: {e}", path.display()))?;
    public_pem(&key)
}

fn public_pem(key: &KeyPair) -> anyhow::Result<String> {
    let public: PublicKeyX509Der = key
        .public_key()
        .as_der()
        .map_err(|_| anyhow::anyhow!("encoding the public key failed"))?;
    Ok(pem("PUBLIC KEY", public.as_ref()))
}

/// `der` as PEM under `label`, in lines of 64 characters (RFC 7468).
fn pem(label: &str, der: &[u8]) -> String {
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in text.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push('\n');
    }
    out + &format!("-----END {label}-----\n")
}

/// The GitHub App's id and private key, from the area `data`: `serve`,
/// `reconcile` and `converge` act on GitHub as the App.
///
/// # Errors
///
/// When either is missing, naming its file, or cannot be read.
pub fn app_credentials(data: &Path) -> anyhow::Result<(String, String)> {
    let read = |name: &str, what: &str| {
        secret(data, name)?.with_context(|| {
            let file = data.join(name);
            format!("no GitHub App {what}: {} does not exist", file.display())
        })
    };
    Ok((read(GITHUB_APP_ID, "id")?, read(GITHUB_APP_KEY, "key")?))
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

    /// The App's key is made once, owner-only, and signs what its public key
    /// verifies; the credentials name whichever of the id and key is missing.
    #[test]
    fn the_apps_key_is_made_once_and_its_public_key_verifies_its_jwts() {
        use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let error = format!("{:#}", app_credentials(&data).unwrap_err());
        assert!(error.contains("no GitHub App id") && error.contains(GITHUB_APP_ID));
        let public = app_key(&data).unwrap();
        let mode = fs::metadata(data.join(GITHUB_APP_KEY))
            .unwrap()
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
        assert_eq!(app_key(&data).unwrap(), public, "kept");
        fs::write(data.join(GITHUB_APP_ID), "7").unwrap();
        fs::set_permissions(data.join(GITHUB_APP_ID), fs::Permissions::from_mode(0o600)).unwrap();
        let (id, private) = app_credentials(&data).unwrap();
        assert_eq!(id, "7");
        assert!(
            private.lines().next() == Some(&format!("-----BEGIN {}-----", "PRIVATE KEY")),
            "PKCS#8"
        );

        let claims = serde_json::json!({"iss": "7", "exp": 4_000_000_000_u64});
        let key = EncodingKey::from_rsa_pem(private.as_bytes()).unwrap();
        let jwt = jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &key).unwrap();
        let public = DecodingKey::from_rsa_pem(public.as_bytes()).unwrap();
        let validation = Validation::new(Algorithm::RS256);
        jsonwebtoken::decode::<serde_json::Value>(&jwt, &public, &validation).unwrap();
        let (_, other) = app_key_pair().unwrap();
        let other = DecodingKey::from_rsa_pem(other.as_bytes()).unwrap();
        assert!(jsonwebtoken::decode::<serde_json::Value>(&jwt, &other, &validation).is_err());

        fs::remove_file(data.join(GITHUB_APP_KEY)).unwrap();
        let error = format!("{:#}", app_credentials(&data).unwrap_err());
        assert!(error.contains("no GitHub App key") && error.contains(GITHUB_APP_KEY));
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
