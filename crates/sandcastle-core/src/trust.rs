//! Trust of infrastructure code (PRD §11.1): the stack's entry directory
//! and each service's module are components (roles `stack`, `service`),
//! each trusted when a record `trust/<digest>` of its digest exists. A record is written by an
//! approval and never removed (no sweep, removal or expiry reaches it).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    bundles::hex,
    closure::Closure,
    staging::Component,
    store::{Store, StoreError},
};

pub const TRUST: &str = "trust/";

/// The role of the stack's entry directory.
pub const STACK: &str = "stack";

/// The role of a service's module.
pub const SERVICE: &str = "service";

pub fn trust_key(digest: &str) -> String {
    format!("{TRUST}{digest}")
}

/// The digest of the component of `role` with the closure `closure`:
/// SHA-256 over the role, each file's path in the repository and contents,
/// and the edges (calling directory, source as written, directory
/// reached), 64 lowercase hex. Nothing else of the repository counts.
pub fn digest(role: &str, closure: &Closure) -> String {
    let files: Vec<_> = closure
        .files
        .iter()
        .map(|f| (f.path.as_str(), hex::encode(&f.bytes)))
        .collect();
    let content = serde_json::json!({"role": role, "files": files, "edges": closure.edges});
    hex::encode(&Sha256::digest(content.to_string()))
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
    use std::path::Path;

    use super::*;

    fn write(dir: &Path, files: &[(&str, &str)]) {
        for (path, contents) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, contents).unwrap();
        }
    }

    /// The digest covers each file's contents and path in the closure, the
    /// lock file included, the edges and the role; a file outside the
    /// closure does not count.
    #[test]
    fn a_components_digest_covers_its_closures_files_edges_and_role() {
        let main = [
            ("stack/main.tf", "module \"m\" { source = \"../m\" }"),
            ("stack/.terraform.lock.hcl", "lock 1"),
            ("m/main.tf", "# m"),
            ("README.md", "hello"),
        ];
        let of = |files: &[(&str, &str)]| {
            let root = tempfile::tempdir().unwrap();
            write(root.path(), files);
            let closure = crate::closure::of(root.path(), "stack").unwrap();
            (digest(STACK, &closure), digest("module", &closure))
        };
        let base = of(&main).0;
        assert_eq!(base, of(&main).0);
        assert_ne!(base, of(&main).1);
        let changed = |i: usize, file: (&'static str, &'static str)| {
            let mut files = main.to_vec();
            files[i] = file;
            of(&files).0
        };
        assert_ne!(
            base,
            changed(
                0,
                ("stack/main.tf", "module \"m\" { source = \"../m\" } # x")
            )
        );
        assert_ne!(base, changed(1, ("stack/.terraform.lock.hcl", "lock 2")));
        assert_ne!(base, changed(2, ("m/main.tf", "# m changed")));
        assert_ne!(base, changed(2, ("m/other.tf", "# m")));
        assert_eq!(base, changed(3, ("README.md", "changed")));
        assert_eq!(base, changed(3, ("other/main.tf", "resource {}")));
        // the same files reached by another source as written
        let mut moved = main.to_vec();
        moved[0] = ("stack/main.tf", "module \"m\" { source = \"./../m\" }");
        let root = tempfile::tempdir().unwrap();
        write(root.path(), &moved);
        let mut closure = crate::closure::of(root.path(), "stack").unwrap();
        let before = digest(STACK, &closure);
        closure.edges[0].1 = "../m".into();
        assert_ne!(before, digest(STACK, &closure));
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
