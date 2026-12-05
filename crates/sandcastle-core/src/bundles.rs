//! Bundles, `bundles/<incarnation>/<digest>` (PRD §9.4): what one apply
//! ran, whole, so that destroy, expiry and the replay of a dead apply run
//! from the Store alone and fetch nothing from GitHub. The digest hashes the
//! whole content: identical content is one record per incarnation, written
//! once.

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    providers::StackInputs,
    store::{Store, StoreError},
};

pub const BUNDLES: &str = "bundles/";

/// The bundle `digest` of the incarnation `inc` (`staging::incarnation`).
pub fn bundle_key(inc: &str, digest: &str) -> String {
    format!("{BUNDLES}{inc}/{digest}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
    /// The stack repository's files exactly as applied, sorted by path.
    pub files: Vec<File>,
    /// The root module's directory among `files`.
    pub path: String,
    pub inputs: StackInputs,
    /// The environment the IaC run was given.
    pub env: BTreeMap<String, String>,
    pub iac: IacBinary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    /// Relative to the stack repository's root, `/`-separated.
    pub path: String,
    pub exec: bool,
    /// The contents, as hex: binary-safe.
    #[serde(with = "hex")]
    pub bytes: Vec<u8>,
}

/// The IaC executable an apply ran: its name as configured then, and the
/// version it reported. A destroy or a replay runs only that one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IacBinary {
    pub binary: String,
    pub version: String,
}

impl Bundle {
    /// The bundle of the files under `root` (regular files only).
    pub fn of(
        root: &Path,
        path: &str,
        inputs: StackInputs,
        env: BTreeMap<String, String>,
        iac: IacBinary,
    ) -> anyhow::Result<Self> {
        let mut files = Vec::new();
        walk(root, "", &mut files)?;
        Ok(Self {
            files,
            path: path.into(),
            inputs,
            env,
            iac,
        })
    }

    fn serialized(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a bundle serializes")
    }

    /// SHA-256 of the whole serialized content, 64 lowercase hex digits.
    pub fn digest(&self) -> String {
        hex::encode(&Sha256::digest(self.serialized()))
    }

    /// Writes the files into `dest`, which is emptied first; returns the
    /// root module's directory.
    pub fn materialise(&self, dest: &Path) -> std::io::Result<std::path::PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        if dest.exists() {
            std::fs::remove_dir_all(dest)?;
        }
        std::fs::create_dir_all(dest)?;
        for file in &self.files {
            let target = dest.join(&file.path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, &file.bytes)?;
            let mode = if file.exec { 0o755 } else { 0o644 };
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode))?;
        }
        Ok(dest.join(&self.path))
    }
}

pub(crate) fn walk(dir: &Path, prefix: &str, out: &mut Vec<File>) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("the stack holds a path that is not UTF-8: {name:?}"))?;
        let path = format!("{prefix}{name}");
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.is_dir() {
            walk(&entry.path(), &format!("{path}/"), out)?;
        } else if meta.is_file() {
            out.push(File {
                path,
                exec: meta.permissions().mode() & 0o111 != 0,
                bytes: std::fs::read(entry.path())?,
            });
        } else {
            // shortcut: a bundle keeps regular files only; add links when a stack needs them.
            anyhow::bail!("the stack holds {path}, which is not a regular file");
        }
    }
    Ok(())
}

/// Stores `bundle` under its digest, create-if-absent: an existing record
/// of that digest is the same content. With `renew` an existing record is
/// written again, so that a removal at the generation it read loses.
/// Returns the digest.
pub fn store(
    store: &dyn Store,
    inc: &str,
    bundle: &Bundle,
    renew: bool,
) -> Result<String, StoreError> {
    let digest = bundle.digest();
    let key = bundle_key(inc, &digest);
    loop {
        let at = match store.get(&key)? {
            Some(_) if !renew => return Ok(digest),
            Some(record) => record.generation,
            None => 0,
        };
        match store.put(&key, &bundle.serialized(), at) {
            Ok(_) => return Ok(digest),
            Err(StoreError::Conflict(_)) => continue,
            Err(e) => return Err(e),
        }
    }
}

pub fn read(store: &dyn Store, inc: &str, digest: &str) -> anyhow::Result<Bundle> {
    let key = bundle_key(inc, digest);
    let record = store
        .get(&key)?
        .ok_or_else(|| anyhow::anyhow!("the bundle {key} is not in the Store"))?;
    Ok(serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?)
}

pub(crate) mod hex {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        (0..text.len())
            .step_by(2)
            .map(|i| {
                text.get(i..i + 2)
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
            })
            .collect::<Option<_>>()
            .ok_or_else(|| serde::de::Error::custom("expected hex bytes"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_round_trip_bytes_and_exec_bits() {
        let dir = tempfile_dir();
        let bundle = Bundle {
            files: vec![
                File {
                    path: "stack/main.tf".into(),
                    exec: false,
                    bytes: b"# main".to_vec(),
                },
                File {
                    path: "tools/run".into(),
                    exec: true,
                    bytes: vec![0, 0xff, b'\n'],
                },
            ],
            path: "stack".into(),
            inputs: StackInputs {
                name: "demo".into(),
                images: BTreeMap::new(),
                assets: BTreeMap::new(),
                refs: BTreeMap::new(),
            },
            env: BTreeMap::new(),
            iac: IacBinary {
                binary: "tofu".into(),
                version: "1.13.0".into(),
            },
        };
        let module = bundle.materialise(&dir.join("out")).unwrap();
        assert_eq!(module, dir.join("out/stack"));
        let again = Bundle::of(
            &dir.join("out"),
            "stack",
            bundle.inputs.clone(),
            bundle.env.clone(),
            bundle.iac.clone(),
        )
        .unwrap();
        assert_eq!(again, bundle);
        let json: Bundle = serde_json::from_slice(&bundle.serialized()).unwrap();
        assert_eq!(json.digest(), bundle.digest());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn tempfile_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sandcastle-bundle-{}",
            crate::builds::attempt_id().unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        dir
    }
}
