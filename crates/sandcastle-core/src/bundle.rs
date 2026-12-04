//! Bundles (PRD §9.4): exactly what destroy and re-apply need, recorded in
//! the Store before apply as `bundles/<name>/<digest>`, a gzipped tar of
//! `stack/` (the stack's files as applied, tfvars included), `svc/<service>/`
//! (the service modules) and `bundle.json` (the tfvars and the IaC binary and
//! version). The digest is the SHA-256 of those bytes; the archive is
//! deterministic, so the same files give the same digest.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The bundle's own record, at the archive's top.
pub const META: &str = "bundle.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Iac {
    pub binary: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub iac: Iac,
    /// `name`, `images`, `refs` as applied; never `assets`, whose local
    /// paths are made anew from [`Meta::assets`] for each run.
    pub tfvars: Value,
    /// The artifact digest of each `assets` service (absent before
    /// milestone 8 and without asset services): pulled again by digest.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub assets: BTreeMap<String, String>,
}

/// The Store key of a staging's bundle.
pub fn key(name: &str, digest: &str) -> String {
    format!("bundles/{name}/{digest}")
}

/// The directory holding a staging's bundles in the Store.
pub fn dir(name: &str) -> String {
    format!("bundles/{name}")
}

type Tar = tar::Builder<GzEncoder<Vec<u8>>>;

/// Adds the files under `dir` as `prefix/…`, sorted, leaving out what is
/// not the stack's own: tofu's `.terraform` and the backend sandcastle writes.
fn add_dir(tar: &mut Tar, dir: &Path, prefix: &str) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("read {}", dir.display()))?
        .collect::<std::io::Result<_>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let file = entry.file_name().to_string_lossy().into_owned();
        if file == ".terraform" || file == sandcastle_iac::BACKEND_FILE {
            continue;
        }
        let name = format!("{prefix}/{file}");
        if entry.path().is_dir() {
            add_dir(tar, &entry.path(), &name)?;
        } else {
            tar.append_path_with_name(entry.path(), &name)?;
        }
    }
    Ok(())
}

/// The bundle of the prepared `stack` directory and the modules in `svc`
/// (if any), and its digest.
pub fn pack(stack: &Path, svc: &Path, meta: &Meta) -> Result<(Vec<u8>, String)> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
    tar.mode(tar::HeaderMode::Deterministic);
    let record = serde_json::to_vec_pretty(meta)?;
    let mut header = tar::Header::new_gnu();
    header.set_size(record.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append_data(&mut header, META, record.as_slice())?;
    add_dir(&mut tar, stack, "stack")?;
    if svc.is_dir() {
        add_dir(&mut tar, svc, "svc")?;
    }
    let bytes = tar.into_inner()?.finish()?;
    let digest = crate::build::sha256(&bytes);
    Ok((bytes, digest))
}

/// Unpacks a bundle into `dest` (which should be fresh); its record.
pub fn unpack(bytes: &[u8], dest: &Path) -> Result<Meta> {
    std::fs::create_dir_all(dest)?;
    // `unpack` refuses entries escaping the directory.
    tar::Archive::new(GzDecoder::new(bytes)).unpack(dest)?;
    let mut text = String::new();
    std::fs::File::open(dest.join(META))?.read_to_string(&mut text)?;
    Ok(serde_json::from_str(&text)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_unpacks_to_the_files_it_packed() {
        let root = std::env::temp_dir().join(format!("sandcastle-bundle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let stack = root.join("infra/stack");
        let svc = root.join("infra/svc");
        std::fs::create_dir_all(stack.join(".terraform/providers")).unwrap();
        std::fs::create_dir_all(svc.join("hello")).unwrap();
        std::fs::write(stack.join("main.tf"), "stack").unwrap();
        std::fs::write(stack.join(sandcastle_iac::BACKEND_FILE), "{}").unwrap();
        std::fs::write(stack.join(".terraform/providers/x"), "x").unwrap();
        std::fs::write(svc.join("hello/main.tf"), "module").unwrap();
        let meta = Meta {
            iac: Iac {
                binary: "tofu".into(),
                version: "1.0.0".into(),
            },
            tfvars: serde_json::json!({ "name": "demo" }),
            assets: BTreeMap::from([("page".into(), "sha256:a".into())]),
        };
        let (bytes, digest) = pack(&stack, &svc, &meta).unwrap();
        assert_eq!(
            pack(&stack, &svc, &meta).unwrap().1,
            digest,
            "deterministic"
        );
        let dest = root.join("out");
        assert_eq!(unpack(&bytes, &dest).unwrap(), meta);
        assert_eq!(std::fs::read(dest.join("stack/main.tf")).unwrap(), b"stack");
        assert_eq!(
            std::fs::read(dest.join("svc/hello/main.tf")).unwrap(),
            b"module"
        );
        assert!(!dest.join("stack/.terraform").exists());
        assert!(
            !dest
                .join("stack")
                .join(sandcastle_iac::BACKEND_FILE)
                .exists()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_record_of_milestone_7_reads_without_assets() {
        let old =
            r#"{"iac": {"binary": "tofu", "version": "1.13.11"}, "tfvars": {"name": "demo"}}"#;
        let meta: Meta = serde_json::from_str(old).unwrap();
        assert!(meta.assets.is_empty());
        assert_eq!(serde_json::to_value(&meta).unwrap().get("assets"), None);
    }
}
