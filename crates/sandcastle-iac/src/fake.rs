//! A fake OpenTofu release source for the local stand and the tests: it serves
//! `GET /v<version>/<file>` from directories laid out like the public releases
//! (`<dir>/v<version>/<file>`, the first directory that has the file wins), and
//! `GET /counts`, the number of requests it received per version since it
//! started (`{"1.12.13": 2}`; a version never asked for is absent), whatever
//! it answered.
//!
//! At start it writes two synthetic releases for this platform into its own
//! directory (recreated): [`SYNTHETIC`], whose archive matches its
//! `SHA256SUMS` entry, and [`MISMATCH`], whose archive does not. The `tofu` of
//! both answers `version` (and `version -json`) and fails anything else.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

use crate::{archive_name, sums_name};

/// A synthetic release whose archive matches its `SHA256SUMS` entry.
pub const SYNTHETIC: &str = "9.9.8-synthetic";
/// A synthetic release whose archive does not match its `SHA256SUMS` entry.
pub const MISMATCH: &str = "9.9.9-mismatch";

struct Releases {
    dirs: Vec<PathBuf>,
    counts: Mutex<BTreeMap<String, u64>>,
}

/// Writes the synthetic releases into `own` (recreated), calls `ready`, and
/// serves `own` then `shared` (e.g. the real assets of
/// `scripts/fetch-tofu-release.sh`).
pub async fn serve(
    own: &Path,
    shared: &[PathBuf],
    listener: TcpListener,
    ready: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if own.exists() {
        std::fs::remove_dir_all(own)?;
    }
    write_synthetic(own, SYNTHETIC, true)?;
    write_synthetic(own, MISMATCH, false)?;
    let mut dirs = vec![own.to_path_buf()];
    dirs.extend(shared.iter().cloned());
    let state = Arc::new(Releases {
        dirs,
        counts: Mutex::new(BTreeMap::new()),
    });
    ready()?;
    let app = Router::new()
        .route("/counts", get(counts))
        .route("/{tag}/{file}", get(file))
        .with_state(state);
    axum::serve(listener, app).await?;
    Ok(())
}

async fn counts(State(releases): State<Arc<Releases>>) -> Response {
    let counts = releases.counts.lock().unwrap().clone();
    axum::Json(counts).into_response()
}

async fn file(
    State(releases): State<Arc<Releases>>,
    UrlPath((tag, file)): UrlPath<(String, String)>,
) -> Response {
    let Some(version) = tag.strip_prefix('v') else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let name_ok = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    };
    if !name_ok(version) {
        return StatusCode::NOT_FOUND.into_response();
    }
    // Counted whatever the answer, a rejected file name too.
    *releases
        .counts
        .lock()
        .unwrap()
        .entry(version.to_string())
        .or_default() += 1;
    if !name_ok(&file) {
        return StatusCode::NOT_FOUND.into_response();
    }
    for dir in &releases.dirs {
        if let Ok(bytes) = tokio::fs::read(dir.join(&tag).join(&file)).await {
            return bytes.into_response();
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

/// Writes `<own>/v<version>/` with the archive of this platform and a
/// `SHA256SUMS` whose entry for it matches when `matching`.
fn write_synthetic(own: &Path, version: &str, matching: bool) -> Result<()> {
    let dir = own.join(format!("v{version}"));
    std::fs::create_dir_all(&dir)?;
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = version ]; then\n\
         \x20 if [ \"$2\" = -json ]; then echo '{{\"terraform_version\":\"{version}\"}}'; \
         else echo 'OpenTofu v{version}'; fi\n\
         \x20 exit 0\n\
         fi\n\
         echo 'synthetic OpenTofu {version}: runs nothing' >&2\n\
         exit 1\n"
    );
    let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_size(script.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    archive.append_data(&mut header, "tofu", script.as_bytes())?;
    let bytes = archive.into_inner()?.finish()?;
    let archive = archive_name(version);
    let summed: &[u8] = if matching { &bytes } else { b"not the archive" };
    let digest: String = Sha256::digest(summed)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(dir.join(&archive), &bytes)?;
    std::fs::write(
        dir.join(sums_name(version)),
        format!("{digest}  {archive}\n"),
    )?;
    Ok(())
}
