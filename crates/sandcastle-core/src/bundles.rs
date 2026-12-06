//! Bundles, `bundles/<incarnation>/<digest>` (PRD §9.4): what one apply ran.
//!
//! A bundle holds it whole, so that destroy, expiry and the replay of a dead
//! apply run from the Store alone and fetch nothing from GitHub. The digest
//! hashes the whole content: identical content is one record per
//! incarnation, written once.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    providers::StackInputs,
    store::{Store, StoreError},
};

pub const BUNDLES: &str = "bundles/";

/// The bundle `digest` of the incarnation `inc` (`staging::incarnation`).
#[must_use]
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
    /// Each directory among `files` with a `module` block whose source is
    /// remote, by the block's name, with the directory of the remote
    /// module's copy among `files`: materialised, each such directory gets
    /// an override file of Sandcastle's own pointing those blocks at their
    /// copies (`OpenTofu` downloads nothing). Derived from approved sources
    /// only, and not a file of the bundle.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, BTreeMap<String, String>>,
    /// Each directory a component reached that holds no file of `files`
    /// (Terraform's selection leaves out a module directory's `.tofu`
    /// files): materialised as an empty directory, so that the call of it
    /// still finds it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub empty: Vec<String>,
    pub inputs: StackInputs,
    /// The environment the `IaC` run was given.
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

/// The `IaC` executable an apply ran: its name (`tofu`, `terraform`), its
/// version and the
/// SHA-256 of the executable ([`crate::binaries`]). A destroy or a replay
/// runs only an executable of that checksum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IacBinary {
    pub binary: String,
    pub version: String,
    pub checksum: String,
}

impl Bundle {
    fn serialized(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a bundle serializes")
    }

    /// SHA-256 of the whole serialized content, 64 lowercase hex digits.
    #[must_use]
    pub fn digest(&self) -> String {
        hex::encode(&Sha256::digest(self.serialized()))
    }

    /// Writes the files into `dest`, which is emptied first; returns the
    /// root module's directory.
    ///
    /// # Errors
    ///
    /// When a directory or a file cannot be removed, created or written, or
    /// its mode cannot be set.
    pub fn materialise(&self, dest: &Path) -> std::io::Result<std::path::PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        if dest.exists() {
            std::fs::remove_dir_all(dest)?;
        }
        std::fs::create_dir_all(dest)?;
        for dir in &self.empty {
            std::fs::create_dir_all(dest.join(dir))?;
        }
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
        for (dir, blocks) in &self.overrides {
            let module: serde_json::Map<_, _> = blocks
                .iter()
                .map(|(block, to)| {
                    let source = serde_json::json!({ "source": relative(dir, to) });
                    (block.clone(), source)
                })
                .collect();
            let file = serde_json::json!({ "module": module });
            let name = self.override_name(dir);
            std::fs::write(dest.join(dir_prefix(dir) + &name), file.to_string())?;
        }
        Ok(dest.join(&self.path))
    }

    /// The name of Sandcastle's override file in the directory `dir`: free
    /// there (no file or directory of the bundle has it) and sorting after
    /// every override file of it, since `OpenTofu` merges them in the order of
    /// their names and the last wins.
    fn override_name(&self, dir: &str) -> String {
        let prefix = dir_prefix(dir);
        let below: Vec<&str> = self
            .files
            .iter()
            .filter_map(|f| f.path.strip_prefix(&prefix))
            .collect();
        // a reached directory left empty by the selection is an entry too
        let empty = self.empty.iter().filter_map(|d| d.strip_prefix(&prefix));
        let entries: BTreeSet<&str> = below
            .iter()
            .copied()
            .chain(empty)
            .map(|rest| rest.split('/').next().unwrap_or(rest))
            .collect();
        let last = below
            .iter()
            .filter(|name| !name.contains('/') && !crate::closure::ignored(name))
            .filter(|name| {
                crate::closure::extension(name).is_some_and(|e| !e.contains("test"))
                    && crate::closure::is_override(name)
            })
            .max();
        let ours = "sandcastle_override.tf.json";
        // `<stem>_…` sorts after `<stem>.<extension>`
        let after = |name: &str| {
            let ext = crate::closure::extension(name).unwrap_or_default();
            format!("{}_{ours}", &name[..name.len() - ext.len()])
        };
        let mut name = match last {
            Some(last) if *last >= ours => after(last),
            _ => ours.to_owned(),
        };
        // a directory of that name (whose files are approved): after it
        while entries.contains(name.as_str()) {
            name = after(&name);
        }
        name
    }
}

/// The local source that names the directory `to` from the directory
/// `from`, both relative to the bundle's root.
fn relative(from: &str, to: &str) -> String {
    let split = |p: &str| -> Vec<String> {
        p.split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let (from, to) = (split(from), split(to));
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = "../".repeat(from.len() - common);
    let up = if up.is_empty() { "./".to_owned() } else { up };
    format!("{up}{}", to[common..].join("/"))
}

/// The root module's directory of a bundle whose stack is at its
/// repository's root: the stack's files go under it, so that `../svc`
/// stays in the bundle.
pub const ROOT_STACK: &str = "stack";

/// The directory `dir` is in, `""` for the root.
fn parent(dir: &str) -> &str {
    dir.rsplit_once('/').map_or("", |(p, _)| p)
}

/// The first of `base`, `base-2`, `base-3`, … that is not `taken`: one of
/// the first `taken.len() + 1` is free.
fn free_name(taken: &BTreeSet<String>, base: &str) -> String {
    (1..=taken.len() + 1)
        .map(|n| match n {
            1 => base.to_owned(),
            n => format!("{base}-{n}"),
        })
        .find(|a| !taken.contains(a))
        .expect("a free name")
}

fn dir_prefix(dir: &str) -> String {
    if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    }
}

/// The remote modules of a bundle's components.
///
/// Each repository at a commit with its files (by path in that repository),
/// and each call of one, by the component that makes it (`None` the stack,
/// else the service's name); and every directory each component reached, of
/// its own repository or a remote one, by the same owner.
#[derive(Debug, Default)]
pub struct Remotes {
    pub files: BTreeMap<crate::closure::Pin, BTreeMap<String, File>>,
    pub calls: Vec<(Option<String>, crate::closure::RemoteCall)>,
    pub reached: Vec<(Option<String>, crate::closure::Place)>,
}

/// A bundle's files, root module directory, module service entries,
/// overrides and empty directories ([`Bundle`]).
pub type Layout = (
    Vec<File>,
    String,
    BTreeMap<String, String>,
    BTreeMap<String, BTreeMap<String, String>>,
    Vec<String>,
);

/// The files, root module directory, module entries and overrides of a
/// bundle (PRD §9.4).
///
/// The stack's closure `stack` of its directory `path`
/// at its repository paths (under [`ROOT_STACK`] for a stack at the root),
/// each module service's closure (its entry directory and files) at its
/// repository paths under `<area>/<name>/`, where `<area>` is the first of
/// `sandcastle-modules`, `sandcastle-modules-2`, … that no stack file and
/// no link occupies, and each remote module's files as fetched under
/// `<remote area>/<owner>/<repo>/<commit>/`, the first of
/// `sandcastle-remote`, `sandcastle-remote-2`, … that none of those
/// occupies. A reached directory at its place there under which no file
/// lies is one of the bundle's empty directories.
#[must_use]
pub fn layout(
    path: &str,
    stack: Vec<File>,
    modules: BTreeMap<String, (String, Vec<File>)>,
    remotes: Remotes,
) -> Layout {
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
    let mut taken: BTreeSet<_> = files.iter().map(|f| first(&f.path)).collect();
    taken.insert(first(&format!("{}svc", dir_prefix(parent(&root)))));
    let area = free_name(&taken, "sandcastle-modules");
    taken.insert(area.clone());
    let remote_area = free_name(&taken, "sandcastle-remote");
    let join = |at: String, dir: &str| {
        let dir = dir.trim_matches('/');
        if dir.is_empty() {
            at
        } else {
            format!("{at}/{dir}")
        }
    };
    let mut entries = BTreeMap::new();
    for (name, (entry, module)) in modules {
        let at = format!("{area}/{name}");
        entries.insert(name, join(at.clone(), &entry));
        files.extend(module.into_iter().map(|f| File {
            path: format!("{at}/{}", f.path),
            ..f
        }));
    }
    let pinned = |pin: &crate::closure::Pin| format!("{remote_area}/{}/{}", pin.repo, pin.sha);
    for (pin, remote) in remotes.files {
        let at = pinned(&pin);
        files.extend(remote.into_values().map(|f| File {
            path: format!("{at}/{}", f.path),
            ..f
        }));
    }
    let place = |owner: &Option<String>, p: &crate::closure::Place| match (&p.pin, owner) {
        (Some(pin), _) => join(pinned(pin), &p.dir),
        (None, Some(name)) => join(format!("{area}/{name}"), &p.dir),
        (None, None) if path.is_empty() => join(ROOT_STACK.to_owned(), &p.dir),
        (None, None) => p.dir.clone(),
    };
    let mut overrides: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (owner, call) in remotes.calls {
        let to = place(&owner, &call.to);
        overrides
            .entry(place(&owner, &call.from))
            .or_default()
            .insert(call.block, to);
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let empty: BTreeSet<String> = remotes
        .reached
        .iter()
        .map(|(owner, p)| place(owner, p))
        .filter(|dir| {
            let under = dir_prefix(dir);
            !files.iter().any(|f| f.path.starts_with(&under))
        })
        .collect();
    (files, root, entries, overrides, empty.into_iter().collect())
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
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        #[expect(
            clippy::unnecessary_debug_formatting,
            reason = "the name is not UTF-8, so it has no Display: its Debug form escapes the bytes that are not"
        )]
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

/// Stores `bundle` under its digest, create-if-absent.
///
/// An existing record of that digest is the same content. With `renew` an
/// existing record is written again, so that a removal at the generation it
/// read loses. Returns the digest.
///
/// # Errors
///
/// When the Store fails to read or write the record.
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
            Err(StoreError::Conflict(_)) => {}
            Err(e) => return Err(e),
        }
    }
}

/// Reads the bundle of `digest` under the incarnation `inc`.
///
/// # Errors
///
/// When the Store fails, the bundle is not in it or the record does not
/// parse.
pub fn read(store: &dyn Store, inc: &str, digest: &str) -> anyhow::Result<Bundle> {
    let key = bundle_key(inc, digest);
    let record = store
        .get(&key)?
        .ok_or_else(|| anyhow::anyhow!("the bundle {key} is not in the Store"))?;
    Ok(serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?)
}

pub mod hex {
    use std::fmt::Write as _;

    use serde::{Deserialize, Deserializer, Serializer};

    #[must_use]
    pub fn encode(bytes: &[u8]) -> String {
        bytes.iter().fold(String::new(), |mut text, b| {
            // a write into a `String` cannot fail
            let _ = write!(text, "{b:02x}");
            text
        })
    }

    /// Serialises `bytes` as a hex string.
    ///
    /// # Errors
    ///
    /// When the serializer fails.
    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&encode(bytes))
    }

    /// Reads a hex string back into bytes.
    ///
    /// # Errors
    ///
    /// When the text is not hex bytes.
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
            overrides: BTreeMap::new(),
            empty: Vec::new(),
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
                checksum: "0".repeat(64),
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
        let (files, path, entries, ..) =
            layout("infra/stack", stack, modules.clone(), Remotes::default());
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
        let bundle = |(files, path, modules, overrides)| Bundle {
            files,
            path,
            modules,
            overrides,
            empty: Vec::new(),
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
                checksum: "0".repeat(64),
            },
        };
        let dir = tempfile_dir();
        let root = bundle((files, path, entries, BTreeMap::new()))
            .materialise(&dir.join("a"))
            .unwrap();
        let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(read("../svc/web/main.tf"), "deploy/app/main.tf");
        assert_eq!(
            read("../svc/web/../shared/main.tf"),
            "deploy/shared/main.tf"
        );
        let (files, path, entries, ..) =
            layout("", vec![file("main.tf")], modules, Remotes::default());
        assert_eq!(path, ROOT_STACK);
        assert_eq!(entries["web"], "sandcastle-modules/web/deploy/app");
        let root = bundle((files, path, entries, BTreeMap::new()))
            .materialise(&dir.join("b"))
            .unwrap();
        assert_eq!(read_at(&root, "main.tf"), "main.tf");
        assert_eq!(read_at(&root, "../svc/web/main.tf"), "deploy/app/main.tf");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A reached directory under which no file of the bundle lies is kept,
    /// at its place in the bundle, and materialised empty.
    #[test]
    fn a_reached_directory_with_no_file_is_materialised_empty() {
        use crate::closure::{Pin, Place};
        let own = |dir: &str| Place {
            pin: None,
            dir: dir.into(),
        };
        let pin = Pin {
            repo: "demo/modules".into(),
            sha: "a".repeat(40),
        };
        let remotes = Remotes {
            reached: vec![
                (None, own("")),
                (None, own("modules/tofu-only")),
                (Some("web".into()), own("deploy/app")),
                (Some("web".into()), own("deploy/empty")),
                (
                    None,
                    Place {
                        pin: Some(pin),
                        dir: "net".into(),
                    },
                ),
            ],
            ..Remotes::default()
        };
        let modules = BTreeMap::from([(
            "web".to_owned(),
            ("deploy/app".to_owned(), vec![file("deploy/app/main.tf")]),
        )]);
        let (files, path, modules, overrides, empty) =
            layout("", vec![file("main.tf")], modules, remotes);
        let remote = format!("sandcastle-remote/demo/modules/{}/net", "a".repeat(40));
        assert_eq!(
            empty,
            [
                "sandcastle-modules/web/deploy/empty".to_owned(),
                remote.clone(),
                "stack/modules/tofu-only".to_owned(),
            ]
        );
        let bundle = Bundle {
            files,
            path,
            modules,
            overrides,
            empty,
            inputs: StackInputs {
                name: "demo".into(),
                images: BTreeMap::new(),
                assets: BTreeMap::new(),
                refs: BTreeMap::new(),
            },
            env: BTreeMap::new(),
            iac: IacBinary {
                binary: "terraform".into(),
                version: "1.17.3".into(),
                checksum: "0".repeat(64),
            },
        };
        let dir = tempfile_dir();
        let root = bundle.materialise(&dir.join("a")).unwrap();
        assert!(root.join("modules/tofu-only").is_dir());
        assert!(dir.join("a").join(&remote).is_dir());
        assert!(root.join("../svc/web/../empty").is_dir());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Sandcastle's override file takes no name a reached directory left
    /// empty holds.
    #[test]
    fn the_override_file_avoids_an_empty_directory_of_its_name() {
        let bundle = Bundle {
            files: vec![file("stack/main.tf")],
            path: "stack".into(),
            modules: BTreeMap::new(),
            overrides: BTreeMap::new(),
            empty: vec!["stack/sandcastle_override.tf.json".into()],
            inputs: StackInputs {
                name: "demo".into(),
                images: BTreeMap::new(),
                assets: BTreeMap::new(),
                refs: BTreeMap::new(),
            },
            env: BTreeMap::new(),
            iac: IacBinary {
                binary: "terraform".into(),
                version: "1.17.3".into(),
                checksum: "0".repeat(64),
            },
        };
        assert_eq!(
            bundle.override_name("stack"),
            "sandcastle_override_sandcastle_override.tf.json"
        );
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
