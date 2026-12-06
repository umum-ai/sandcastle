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
    /// The files of the stack's closure exactly as applied, at their paths
    /// in the stack repository, sorted by path: nothing else of it.
    pub files: Vec<File>,
    /// The root module's directory among `files`: the stack's directory, or
    /// for a stack at its repository's root [`ROOT_STACK`].
    pub path: String,
    /// Each module service's entry directory among `files`, by the
    /// service's name: materialised, `<parent of path>/svc/<name>` is a
    /// link to it, which is the stack's call `../svc/<name>`.
    pub modules: BTreeMap<String, String>,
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
        let svc = format!("{}svc", dir_prefix(parent(&self.path)));
        for (name, entry) in &self.modules {
            // relative, so the tree means the same wherever it is written
            let up = "../".repeat(svc.split('/').count());
            let link = dest.join(&svc).join(name);
            std::fs::create_dir_all(dest.join(&svc))?;
            std::os::unix::fs::symlink(format!("{up}{entry}"), link)?;
        }
        Ok(dest.join(&self.path))
    }
}

/// The root module's directory of a bundle whose stack is at its
/// repository's root: the stack's files go under it, so that `../svc`
/// stays in the bundle.
pub const ROOT_STACK: &str = "stack";

/// The directory `dir` is in, `""` for the root.
fn parent(dir: &str) -> &str {
    dir.rsplit_once('/').map_or("", |(p, _)| p)
}

fn dir_prefix(dir: &str) -> String {
    if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    }
}

/// The files, root module directory and module entries of a bundle (PRD
/// §9.4): the stack's closure `stack` of its directory `path` at its
/// repository paths (under [`ROOT_STACK`] for a stack at the root), and
/// each module service's closure (its entry directory and files) at its
/// repository paths under `<area>/<name>/`, where `<area>` is the first of
/// `sandcastle-modules`, `sandcastle-modules-2`, … that no stack file and
/// no link occupies.
pub fn layout(
    path: &str,
    stack: Vec<File>,
    modules: BTreeMap<String, (String, Vec<File>)>,
) -> (Vec<File>, String, BTreeMap<String, String>) {
    let path = path.trim_matches('/');
    let (root, mut files) = if path.is_empty() {
        let files = stack
            .into_iter()
            .map(|f| File {
                path: format!("{ROOT_STACK}/{}", f.path),
                ..f
            })
            .collect();
        (ROOT_STACK.to_owned(), files)
    } else {
        (path.to_owned(), stack)
    };
    let first = |p: &str| p.split('/').next().unwrap_or_default().to_owned();
    let mut taken: std::collections::BTreeSet<_> = files.iter().map(|f| first(&f.path)).collect();
    taken.insert(first(&format!("{}svc", dir_prefix(parent(&root)))));
    let area = (1..)
        .map(|n| match n {
            1 => "sandcastle-modules".to_owned(),
            n => format!("sandcastle-modules-{n}"),
        })
        .find(|a| !taken.contains(a))
        .expect("a free name");
    let mut entries = BTreeMap::new();
    for (name, (entry, module)) in modules {
        let at = format!("{area}/{name}");
        let entry = entry.trim_matches('/');
        entries.insert(
            name,
            if entry.is_empty() {
                at.clone()
            } else {
                format!("{at}/{entry}")
            },
        );
        files.extend(module.into_iter().map(|f| File {
            path: format!("{at}/{}", f.path),
            ..f
        }));
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    (files, root, entries)
}

/// Every regular file under `dir`, by `prefix` and its path there; a
/// path that is not UTF-8 or not a regular file is refused, naming its
/// `owner` (`the stack`, `the module`).
pub(crate) fn walk(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<File>,
    owner: &str,
) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("{owner} holds a path that is not UTF-8: {name:?}"))?;
        let path = format!("{prefix}{name}");
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.is_dir() {
            walk(&entry.path(), &format!("{path}/"), out, owner)?;
        } else if meta.is_file() {
            out.push(File {
                path,
                exec: meta.permissions().mode() & 0o111 != 0,
                bytes: std::fs::read(entry.path())?,
            });
        } else {
            // shortcut: a bundle keeps regular files only; add links when a stack needs them.
            anyhow::bail!("{owner} holds {path}, which is not a regular file");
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
            modules: BTreeMap::new(),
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
        let mut files = Vec::new();
        walk(&dir.join("out"), "", &mut files, "the stack").unwrap();
        let again = Bundle {
            files,
            ..bundle.clone()
        };
        assert_eq!(again, bundle);
        let json: Bundle = serde_json::from_slice(&bundle.serialized()).unwrap();
        assert_eq!(json.digest(), bundle.digest());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn file(path: &str) -> File {
        File {
            path: path.into(),
            exec: false,
            bytes: path.as_bytes().to_vec(),
        }
    }

    /// A module's link reaches its files; the area takes a name no stack
    /// file has, and a stack at the root goes under a directory of its own.
    #[test]
    fn a_layout_links_each_module_beside_the_stack() {
        let module = |entry: &str, paths: &[&str]| {
            (entry.to_owned(), paths.iter().map(|p| file(p)).collect())
        };
        let modules = BTreeMap::from([(
            "web".to_owned(),
            module(
                "deploy/app",
                &["deploy/app/main.tf", "deploy/shared/main.tf"],
            ),
        )]);
        let stack = vec![file("infra/stack/main.tf"), file("sandcastle-modules/x.tf")];
        let (files, path, entries) = layout("infra/stack", stack, modules.clone());
        assert_eq!(path, "infra/stack");
        assert_eq!(entries["web"], "sandcastle-modules-2/web/deploy/app");
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "infra/stack/main.tf",
                "sandcastle-modules-2/web/deploy/app/main.tf",
                "sandcastle-modules-2/web/deploy/shared/main.tf",
                "sandcastle-modules/x.tf",
            ]
        );
        let bundle = |files, path, modules| Bundle {
            files,
            path,
            modules,
            inputs: StackInputs {
                name: "demo".into(),
                images: BTreeMap::new(),
                assets: BTreeMap::new(),
                refs: BTreeMap::new(),
            },
            env: BTreeMap::new(),
            iac: IacBinary {
                binary: "tofu".into(),
                version: "1.13.11".into(),
            },
        };
        let dir = tempfile_dir();
        let root = bundle(files, path, entries)
            .materialise(&dir.join("a"))
            .unwrap();
        let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(read("../svc/web/main.tf"), "deploy/app/main.tf");
        assert_eq!(
            read("../svc/web/../shared/main.tf"),
            "deploy/shared/main.tf"
        );
        let (files, path, entries) = layout("", vec![file("main.tf")], modules);
        assert_eq!(path, ROOT_STACK);
        assert_eq!(entries["web"], "sandcastle-modules/web/deploy/app");
        let root = bundle(files, path, entries)
            .materialise(&dir.join("b"))
            .unwrap();
        assert_eq!(read_at(&root, "main.tf"), "main.tf");
        assert_eq!(read_at(&root, "../svc/web/main.tf"), "deploy/app/main.tf");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn read_at(root: &Path, p: &str) -> String {
        std::fs::read_to_string(root.join(p)).unwrap()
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
