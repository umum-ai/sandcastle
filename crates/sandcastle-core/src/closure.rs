//! The stack's local module closure (PRD §11.1; `docs/trust.md`, the stack's
//! component).
//!
//! It is the entry directory and every directory that a `module` call's
//! local source names in it and, transitively, in the directories so
//! reached. The calls are read from the files the config's binary
//! ([`Reader`]) reads directly in each directory, as its `init` loads them,
//! and for the entry directory from the test files its `init` reads too. A
//! closure that cannot be approved
//! (a source that is remote, not a plain string, leaves the repository or
//! names no directory of it; a file that cannot be read) is refused,
//! naming the file, the source and the call that reached the file.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::{bundles::File, providers::GitHub};

pub use contract::{CONTRACT_OUTPUT, CONTRACT_VARIABLES, contract};
pub(crate) use files::{extension, ignored, is_override};

use files::{Walk, prefix, walk};
use follow::read;

mod blocks;
mod contract;
mod files;
mod follow;
mod remote;

/// The `IaC` binary whose reading of a directory a closure follows: the
/// config's (`iac.binary`), `OpenTofu` when it names none.
///
/// - `OpenTofu` reads `.tf…` and `.tofu…` files, a `.tf…` file skipped beside
///   the `.tofu…` file of the same name; the closure's files are every
///   regular file of its directories, a skipped `.tf` included.
/// - Terraform reads only `.tf…` files; the closure's files leave out
///   `OpenTofu`'s own (`.tofu`, `.tofu.json`, `.tofutest.hcl`,
///   `.tofutest.json`), which Terraform never reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reader {
    #[default]
    OpenTofu,
    Terraform,
}

impl Reader {
    /// The binary the config's `iac` names.
    #[must_use]
    pub fn of(iac: Option<&crate::config::Iac>) -> Self {
        match iac {
            Some(iac) if iac.binary == "terraform" => Self::Terraform,
            _ => Self::OpenTofu,
        }
    }

    /// Its name in messages.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::OpenTofu => "OpenTofu",
            Self::Terraform => "Terraform",
        }
    }

    /// Whether it reads a file of the extension `ext` ([`extension`]).
    fn reads(self, ext: &str) -> bool {
        self == Self::OpenTofu || !ext.starts_with(".tofu")
    }

    /// Whether the file at `path` is one of a closure's files under it.
    fn keeps(self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        extension(name).is_none_or(|ext| self.reads(ext))
    }
}

/// A call `(calling directory, source as written, directory reached)`,
/// directories relative to the repository's root, `/`-separated (`""` the
/// root itself); a directory of a remote module as its [`Place`] shows it.
pub type Edge = (String, String, String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closure {
    /// The entry directory, as the reader resolved it (`""` the root).
    pub entry: String,
    /// Every directory of the component's own repository, the entry
    /// directory included, sorted.
    pub directories: Vec<String>,
    /// Every call with a local or a remote source, sorted, once each.
    pub edges: Vec<Edge>,
    /// Every regular file under each directory of its own repository, by
    /// its path in the repository, sorted, once each.
    pub files: Vec<File>,
    /// The remote modules reached, by repository and commit, sorted.
    pub remotes: Vec<Remote>,
    /// Every `module` block with a remote source, by its directory and
    /// name, and the directory it reached: what the bundle's generated
    /// override files point at its copy.
    pub calls: Vec<RemoteCall>,
}

/// A GitHub repository at a commit (40 lowercase hex).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pin {
    pub repo: String,
    pub sha: String,
}

/// A directory of a closure: of the component's own repository (no pin)
/// or of a remote module's repository at its commit.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub pin: Option<Pin>,
    pub dir: String,
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.pin {
            None => f.write_str(&self.dir),
            Some(Pin { repo, sha }) => write!(f, "{repo}@{sha}//{}", self.dir),
        }
    }
}

/// What a closure holds of one remote repository at one commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub repo: String,
    pub sha: String,
    /// Every directory reached in it, sorted.
    pub directories: Vec<String>,
    /// Every regular file under each, by its path in that repository.
    pub files: Vec<File>,
}

/// A `module` block `block` of the directory `from` whose source is
/// remote, and the directory of the remote module it reached.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RemoteCall {
    pub from: Place,
    pub block: String,
    pub to: Place,
}

/// Fetches the remote modules' repositories.
#[async_trait::async_trait]
pub trait Checkout: Send + Sync {
    /// The tree of `repo` at the commit `sha` (40 lowercase hex) checked
    /// out in a directory; `None` when `sha` is no commit of `repo`.
    async fn checkout(&self, repo: &str, sha: &str) -> anyhow::Result<Option<PathBuf>>;
}

/// The [`Checkout`] through Sandcastle's GitHub client.
///
/// `sha` counts only when GitHub resolves it to itself (a branch named with
/// 40 hex digits never stands in for a commit), and the tree is fetched by
/// it into `dir/<owner>/<repo>/<sha>`.
pub struct Fetch<'a> {
    pub github: &'a dyn GitHub,
    pub dir: PathBuf,
}

#[async_trait::async_trait]
impl Checkout for Fetch<'_> {
    async fn checkout(&self, repo: &str, sha: &str) -> anyhow::Result<Option<PathBuf>> {
        if self.github.resolve(repo, sha).await?.as_deref() != Some(sha) {
            return Ok(None);
        }
        let dest = self.dir.join(repo).join(sha);
        if dest.exists() {
            std::fs::remove_dir_all(&dest)?;
        }
        std::fs::create_dir_all(&dest)?;
        self.github.fetch(repo, sha, &dest).await?;
        Ok(Some(dest))
    }
}

/// What a closure may reach beyond its repository.
///
/// It is the config's `repos` (compared exactly as written there) and how
/// they are fetched; with no `checkout` (offline, `sandcastle validate`) a
/// remote source is checked and nothing of it is fetched or read.
pub struct Remotes<'a> {
    pub repos: &'a [String],
    pub checkout: Option<&'a dyn Checkout>,
}

/// No remote module: the config lists no repository.
pub const NO_REMOTES: Remotes<'static> = Remotes {
    repos: &[],
    checkout: None,
};

/// A refusal whose subject is written in the config (a service's name, the
/// stack's directory, a module path): `sandcastle validate` shows the
/// config file beside it. Its text is the refusal's.
#[derive(Debug)]
pub struct FromConfig(pub String);

impl std::fmt::Display for FromConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FromConfig {}

fn from_config(text: String) -> anyhow::Error {
    FromConfig(text).into()
}

/// A refusal: kept in `all` when reading goes on past it (`sandcastle
/// validate`), else returned (a create's trust check stops at the first).
fn keep(all: &mut Option<&mut Vec<anyhow::Error>>, e: anyhow::Error) -> anyhow::Result<()> {
    match all {
        Some(all) => {
            all.push(e);
            Ok(())
        }
        None => Err(e),
    }
}

/// The call that reached a module's directory, for the messages about its
/// files.
#[derive(Clone)]
struct Call {
    module: String,
    file: String,
    source: String,
}

impl std::fmt::Display for Call {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            module,
            file,
            source,
        } = self;
        write!(f, "reached by {module} in {file}, source \"{source}\"")
    }
}

/// A `module` block as read from a file: its name (as a message shows
/// it), its label (`None` in a test file's `run` block) and its `source`.
struct Block {
    module: String,
    label: Option<String>,
    source: Source,
}

enum Source {
    Missing,
    Plain(String),
    /// Not a plain string: the expression as written.
    Expression(String),
}

/// The closure of the stack's directory `entry` of the repository checked
/// out at `root`, calling no service's module and no remote one.
///
/// # Errors
///
/// When the closure cannot be approved: see [`stack`].
pub async fn of(root: &Path, entry: &str) -> anyhow::Result<Closure> {
    stack(root, entry, &BTreeMap::new(), &NO_REMOTES, Reader::OpenTofu).await
}

/// The closure of the stack's directory `entry` of the repository checked
/// out at `root`.
///
/// `services` names each service of the config, with whether
/// it has a `module`: a call of a file of the entry directory with the
/// literal source `../svc/<name>` is that service's module, a component of
/// its own. It is kept as an edge as written (reaching `service:<name>`)
/// and reads nothing of this repository; it is refused when no service of
/// that name has a module. Each module service's place,
/// `<parent of entry>/svc/<name>`, is the bundle's link to its module: a
/// file of the closure at it, under it or at `<parent of entry>/svc` is
/// refused. Remote modules are fetched through `remotes`. The files are
/// those `reader` reads.
///
/// # Errors
///
/// When the entry directory is not one of the repository, a file cannot be
/// read or parsed, a `module` source is refused, or a module service's place
/// is taken by a file of the closure.
pub async fn stack(
    root: &Path,
    entry: &str,
    services: &BTreeMap<String, bool>,
    remotes: &Remotes<'_>,
    reader: Reader,
) -> anyhow::Result<Closure> {
    stack_reading(root, entry, services, remotes, reader, None).await
}

/// Every refusal [`stack`] would make, in the order it reads, offline (no
/// remote module fetched): what `sandcastle validate` reports.
pub async fn stack_problems(
    root: &Path,
    entry: &str,
    services: &BTreeMap<String, bool>,
    repos: &[String],
    reader: Reader,
) -> Vec<anyhow::Error> {
    let remotes = Remotes {
        repos,
        checkout: None,
    };
    let mut all = Vec::new();
    if let Err(e) = stack_reading(root, entry, services, &remotes, reader, Some(&mut all)).await {
        all.push(e);
    }
    all
}

/// The stack's entry directory `entry` as a directory of the checkout at
/// `root`, checked before anything of it is read: inside the repository,
/// reached through no symbolic link.
fn entry_dir(root: &Path, entry: &str) -> anyhow::Result<String> {
    if entry.starts_with('/') {
        return Err(from_config(format!(
            "the stack's directory {entry} is absolute; it is a directory of the repository"
        )));
    }
    walk(root, "", entry).map_err(|w| match w {
        Walk::Leaves => from_config(format!(
            "the stack's directory {entry} leaves the repository"
        )),
        Walk::NoDirectory => from_config(format!(
            "the stack's directory {entry} is not a directory of the repository"
        )),
    })
}

async fn stack_reading(
    root: &Path,
    entry: &str,
    services: &BTreeMap<String, bool>,
    remotes: &Remotes<'_>,
    reader: Reader,
    mut all: Option<&mut Vec<anyhow::Error>>,
) -> anyhow::Result<Closure> {
    let entry = entry_dir(root, entry)?;
    let closure = read(
        root,
        &entry,
        Some(services),
        remotes,
        reader,
        all.as_deref_mut(),
    )
    .await?;
    if !entry.is_empty() {
        let svc = format!("{}svc", prefix(parent(&entry)));
        for (name, _) in services.iter().filter(|(_, module)| **module) {
            let place = format!("{svc}/{name}");
            let file = closure.files.iter().find(|f| {
                f.path == svc || f.path == place || f.path.starts_with(&format!("{place}/"))
            });
            if let Some(file) = file {
                let e = anyhow::anyhow!(
                    "{}: the stack's closure holds this file, and {place} is the place of the service {name}'s module (../svc/{name} from {entry})",
                    file.path
                );
                keep(&mut all, e)?;
            }
        }
    }
    Ok(closure)
}

/// The closure of a service's module, the directory `module` of the
/// repository checked out at `root`.
///
/// It is never a root module, so no test file is read for calls. A refusal
/// names the module path or the file, never the service, which its caller
/// adds.
///
/// # Errors
///
/// When the module path is absolute, leaves the repository or names no
/// directory of it, or the closure cannot be approved: see [`stack`].
pub async fn service(
    root: &Path,
    module: &str,
    remotes: &Remotes<'_>,
    reader: Reader,
) -> anyhow::Result<Closure> {
    service_reading(root, module, remotes, reader, None).await
}

/// Every refusal [`service`] would make, in the order it reads, offline.
pub async fn service_problems(
    root: &Path,
    module: &str,
    repos: &[String],
    reader: Reader,
) -> Vec<anyhow::Error> {
    let remotes = Remotes {
        repos,
        checkout: None,
    };
    let mut all = Vec::new();
    if let Err(e) = service_reading(root, module, &remotes, reader, Some(&mut all)).await {
        all.push(e);
    }
    all
}

async fn service_reading(
    root: &Path,
    module: &str,
    remotes: &Remotes<'_>,
    reader: Reader,
    all: Option<&mut Vec<anyhow::Error>>,
) -> anyhow::Result<Closure> {
    if module.starts_with('/') {
        return Err(from_config(format!(
            "the module path \"{module}\" is absolute; it is a directory of the repository"
        )));
    }
    let entry = walk(root, "", module).map_err(|w| match w {
        Walk::Leaves => from_config(format!(
            "the module path \"{module}\" leaves the repository"
        )),
        Walk::NoDirectory => from_config(format!(
            "the module path \"{module}\" names no directory of the repository"
        )),
    })?;
    read(root, &entry, None, remotes, reader, all).await
}

/// The directory `dir` is in, `""` for the root.
fn parent(dir: &str) -> &str {
    dir.rsplit_once('/').map_or("", |(p, _)| p)
}

/// Whether `name` is one normal path component, as `../svc/<name>` needs.
#[must_use]
pub fn one_component(name: &str) -> bool {
    !(name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\'))
}

#[cfg(test)]
mod tests;
