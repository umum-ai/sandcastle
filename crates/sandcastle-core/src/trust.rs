//! Trust of infrastructure code (PRD §11.1), the part milestone 20 needs:
//! the stack's entry directory is one component, trusted when a record
//! `trust/<digest>` of its digest exists. A record is written by an
//! approval and never removed (no sweep, removal or expiry reaches it).

use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    bundles::hex,
    staging::Component,
    store::{Store, StoreError},
};

pub const TRUST: &str = "trust/";

/// The role of the stack's entry directory.
pub const STACK: &str = "stack";

pub fn trust_key(digest: &str) -> String {
    format!("{TRUST}{digest}")
}

/// The digest of the component of `role` whose files are those under `dir`
/// (regular files only, as a bundle keeps them): SHA-256 over the role and
/// each file's path relative to `dir` and contents, 64 lowercase hex.
/// Nothing outside `dir` counts.
pub fn digest(role: &str, dir: &Path) -> anyhow::Result<String> {
    let mut files = Vec::new();
    crate::bundles::walk(dir, "", &mut files)?;
    let files: Vec<_> = files
        .iter()
        .map(|f| (f.path.as_str(), hex::encode(&f.bytes)))
        .collect();
    let content = serde_json::json!({"role": role, "files": files});
    Ok(hex::encode(&Sha256::digest(content.to_string())))
}

/// The id of a pending manifest, the untrusted components of a seq by
/// their digests: 16 hex of its digest, the same for the same components.
pub fn manifest_id(digests: &[String]) -> String {
    let manifest = serde_json::to_vec(digests).expect("digests serialize");
    hex::encode(&Sha256::digest(manifest))[..16].to_owned()
}

/// What a trust record keeps: the component as it was approved, the
/// approval and its approver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trust {
    pub role: String,
    pub component: Component,
    pub approval: String,
    pub by: String,
    pub at: String,
}

pub fn trusted(store: &dyn Store, digest: &str) -> Result<bool, StoreError> {
    Ok(store.get(&trust_key(digest))?.is_some())
}

/// Records trust of `digest`, create-if-absent: a record already there
/// (an earlier approval of the same content) stays as it is.
pub fn record(store: &dyn Store, digest: &str, trust: &Trust) -> Result<(), StoreError> {
    let value = serde_json::to_vec(trust).expect("a trust record serializes");
    match store.put(&trust_key(digest), &value, 0) {
        Ok(_) | Err(StoreError::Conflict(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, files: &[(&str, &str)]) {
        for (path, contents) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, contents).unwrap();
        }
    }

    /// The digest covers each file's contents and path inside the
    /// directory, the lock file included, and the role; a file outside the
    /// directory does not count.
    #[test]
    fn a_components_digest_covers_its_directorys_files_and_its_role() {
        let of = |files: &[(&str, &str)]| {
            let root = tempfile::tempdir().unwrap();
            write(root.path(), files);
            digest(STACK, &root.path().join("stack")).unwrap()
        };
        let main = [
            ("stack/main.tf", "resource {}"),
            ("stack/.terraform.lock.hcl", "lock 1"),
            ("README.md", "hello"),
        ];
        let base = of(&main);
        assert_eq!(base, of(&main));
        let changed = |i: usize, file: (&'static str, &'static str)| {
            let mut files = main;
            files[i] = file;
            of(&files)
        };
        assert_ne!(base, changed(0, ("stack/main.tf", "resource {} # x")));
        assert_ne!(base, changed(0, ("stack/other.tf", "resource {}")));
        assert_ne!(base, changed(1, ("stack/.terraform.lock.hcl", "lock 2")));
        assert_eq!(base, changed(2, ("README.md", "changed")));
        assert_eq!(base, changed(2, ("other/main.tf", "resource {}")));
        let root = tempfile::tempdir().unwrap();
        write(root.path(), &main);
        let dir = root.path().join("stack");
        assert_ne!(digest("module", &dir).unwrap(), base);
    }

    #[test]
    fn a_manifest_id_is_16_hex_of_its_components() {
        let a = manifest_id(&["a".repeat(64)]);
        assert_eq!(a.len(), 16);
        assert!(
            a.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_eq!(a, manifest_id(&["a".repeat(64)]));
        assert_ne!(a, manifest_id(&["b".repeat(64)]));
    }
}
