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
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
};

use crate::{
    bundles::{self, File},
    providers::GitHub,
};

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

/// What the refusal of a source that is neither local nor recognised says
/// is accepted.
const ACCEPTED: &str = "only a local source (./…, ../…) or a GitHub git source pinned to a full commit SHA is accepted: git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>";

/// A GitHub git source, `git::https://github.com/<owner>/<repo>[.git]`
/// or `github.com/<owner>/<repo>[.git]`, then `//<dir>` (none: the
/// repository's root) and any query; checked in order: recognised, its
/// repository in `repos`, its query exactly `ref=<40 hex digits>`. The
/// pin (lowercased) and the directory as written; else why not, as the
/// end of a refusal after `has the source "<source>"`.
fn github_source(source: &str, repos: &[String]) -> Result<(Pin, String), String> {
    let not = || format!(": {ACCEPTED}");
    let rest = source
        .strip_prefix("git::https://github.com/")
        .or_else(|| source.strip_prefix("github.com/"))
        .ok_or_else(not)?;
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };
    let (repo, dir) = path.split_once("//").unwrap_or((path, ""));
    let (owner, name) = repo.split_once('/').ok_or_else(not)?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    let valid = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    if !(valid(owner) && valid(name)) {
        return Err(not());
    }
    let repo = format!("{owner}/{name}");
    if !repos.contains(&repo) {
        return Err(format!(
            ": the repository {repo} is not in repos, so no module is fetched from it"
        ));
    }
    let sha = query
        .and_then(|q| q.strip_prefix("ref="))
        .filter(|sha| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| {
            ": its ref must be a full commit SHA (?ref=<40 hex digits> and no other parameter), not a branch, a tag or a short SHA".to_owned()
        })?;
    let sha = sha.to_ascii_lowercase();
    Ok((Pin { repo, sha }, dir.to_owned()))
}

/// The calls followed from the entry so far, and the directories still to
/// visit with the call that reached each.
#[derive(Default)]
struct Reach {
    /// Each remote module's checkout, by its commit.
    roots: BTreeMap<Pin, PathBuf>,
    reached: BTreeMap<Place, Option<Call>>,
    edges: BTreeSet<Edge>,
    calls: BTreeSet<RemoteCall>,
    queue: VecDeque<(Place, Option<Call>)>,
}

/// Each block's sources as declared, in the order the binary merges them:
/// (from an override file, its directory if remote).
type Declared = BTreeMap<String, Vec<(bool, Option<Place>)>>;

/// The closure from `entry`; `stack`: the stack's, with its services (its
/// test files read, its `../svc/<name>` calls kept).
async fn read(
    root: &Path,
    entry: &str,
    stack: Option<&BTreeMap<String, bool>>,
    remotes: &Remotes<'_>,
    reader: Reader,
    mut all: Option<&mut Vec<anyhow::Error>>,
) -> anyhow::Result<Closure> {
    // a refusal is kept, and the block, file or directory it is about
    // skipped, with `all`; else it ends the read
    let own = Place {
        pin: None,
        dir: entry.to_owned(),
    };
    let mut reach = Reach::default();
    reach.queue.push_back((own.clone(), None));
    reach.reached.insert(own.clone(), None);
    while let Some((place, by)) = reach.queue.pop_front() {
        let base = match &place.pin {
            None => root.to_path_buf(),
            Some(pin) => reach.roots[pin].clone(),
        };
        let tests = stack.is_some() && place == own;
        let read_files = match read_place(&base, &place, by.as_ref(), tests, reader, &mut all) {
            Ok(read_files) => read_files,
            Err(e) => {
                keep(&mut all, e)?;
                continue;
            }
        };
        let mut declared = Declared::new();
        for (path, file, test, blocks) in read_files {
            let at = InFile {
                place: &place,
                base: &base,
                path: &path,
                file: &file,
                test,
            };
            for block in blocks {
                let called = follow(&mut reach, &at, block, stack, &own, remotes, &mut declared);
                if let Err(e) = called.await {
                    keep(&mut all, e)?;
                }
            }
        }
        remote_calls(&place, declared, &mut reach.calls);
    }
    let owner = if stack.is_some() {
        "the stack"
    } else {
        "the module"
    };
    let Reach {
        roots,
        reached,
        edges,
        calls,
        ..
    } = reach;
    let (files, remote) = reached_files(root, owner, &reached, &roots, reader, &mut all)?;
    Ok(Closure {
        entry: entry.to_owned(),
        directories: reached
            .keys()
            .filter(|p| p.pin.is_none())
            .map(|p| p.dir.clone())
            .collect(),
        edges: edges.into_iter().collect(),
        files: files.into_values().collect(),
        remotes: remote
            .into_iter()
            .map(|(Pin { repo, sha }, (directories, files))| Remote {
                repo,
                sha,
                directories,
                files: files.into_values().collect(),
            })
            .collect(),
        calls: calls.into_iter().collect(),
    })
}

/// A module file of `place` (in the checkout `base`), read: its path, its
/// name in messages, and whether it is a test file.
struct InFile<'a> {
    place: &'a Place,
    base: &'a Path,
    path: &'a str,
    file: &'a str,
    test: bool,
}

/// Follows the call `block` of the file `at`: its edge and its source as
/// declared recorded, the directory it reaches queued once. `Err` is the
/// refusal of the call.
async fn follow(
    reach: &mut Reach,
    at: &InFile<'_>,
    block: Block,
    stack: Option<&BTreeMap<String, bool>>,
    own: &Place,
    remotes: &Remotes<'_>,
    declared: &mut Declared,
) -> anyhow::Result<()> {
    let InFile {
        place,
        base,
        path,
        file,
        test,
    } = *at;
    let Block {
        module,
        label,
        source,
    } = block;
    let refuse = |why: String| anyhow::anyhow!("{file}: {module} {why}");
    let source = match source {
        Source::Plain(s) if s.contains("${") || s.contains("%{") => {
            return Err(refuse(format!(
                "has the source \"{s}\", a template, not a plain string"
            )));
        }
        Source::Plain(s) => s,
        Source::Missing if !test && is_override(path) => return Ok(()),
        Source::Missing => return Err(refuse("has no source".into())),
        Source::Expression(e) => {
            return Err(refuse(format!(
                "has the source {e}, an expression, not a plain string"
            )));
        }
    };
    // the stack's call of a service's module: this spelling only, in a file
    // of the entry directory
    let service = source
        .strip_prefix("../svc/")
        .filter(|name| place == own && parent(path) == own.dir && one_component(name));
    if let (Some(services), Some(name)) = (stack, service) {
        return match services.get(name) {
            Some(true) => {
                let reached = format!("service:{name}");
                reach
                    .edges
                    .insert((place.dir.clone(), source.clone(), reached));
                if let Some(label) = label {
                    declared
                        .entry(label)
                        .or_default()
                        .push((is_override(path), None));
                }
                Ok(())
            }
            Some(false) => Err(refuse(format!(
                "has the source \"{source}\", and the service {name} has no module"
            ))),
            None => Err(refuse(format!(
                "has the source \"{source}\", and no service {name} exists"
            ))),
        };
    }
    // OpenTofu and Terraform read `\` in a local source as `/`, on every
    // platform
    let local = source.replace('\\', "/");
    let is_local = local.starts_with("./") || local.starts_with("../");
    let target = if is_local {
        local_target(base, place, &source, &local).map_err(refuse)?
    } else {
        // a test file's call is downloaded by `init`: no override of
        // Sandcastle's can point it at a copy
        if test || label.is_none() {
            return Err(refuse(format!(
                "has the source \"{source}\": a test file's module must be local (./…, ../…)"
            )));
        }
        match remote_target(&source, remotes, &mut reach.roots, refuse).await? {
            Some(target) => target,
            // offline: the source checked, its content never read
            None => return Ok(()),
        }
    };
    if let Some(label) = label.filter(|_| !test) {
        let remote = (!is_local).then(|| target.clone());
        let set = (is_override(path), remote);
        declared.entry(label).or_default().push(set);
    }
    reach
        .edges
        .insert((place.to_string(), source.clone(), target.to_string()));
    if !reach.reached.contains_key(&target) {
        let call = || Call {
            module: module.clone(),
            file: named(place, path),
            source: source.clone(),
        };
        reach.reached.insert(target.clone(), Some(call()));
        reach.queue.push_back((target, Some(call())));
    }
    Ok(())
}

/// A file of `place`, named with the repository of a remote module.
fn named(place: &Place, path: &str) -> String {
    place
        .pin
        .as_ref()
        .map_or_else(|| path.to_owned(), |pin| format!("{path} of {}", pin.repo))
}

/// The directory of `place`'s repository the local source names, `local` as
/// read (`\` as `/`). `Err` is why the call is refused.
fn local_target(base: &Path, place: &Place, source: &str, local: &str) -> Result<Place, String> {
    let target = match walk(base, &place.dir, local) {
        Ok(target) => target,
        Err(Walk::Leaves) => {
            return Err(format!(
                "has the source \"{source}\", which leaves the repository"
            ));
        }
        Err(Walk::NoDirectory) => {
            return Err(format!(
                "has the source \"{source}\", which names no directory of the repository"
            ));
        }
    };
    Ok(Place {
        pin: place.pin.clone(),
        dir: target,
    })
}

/// A module file read: `(path, name, test, blocks)`.
type ReadFile = (String, String, bool, Vec<Block>);

/// The blocks of each module file of `place` (its test files too with
/// `tests`), each file named with the call `by` that reached it: `(path,
/// name, test, blocks)`. A file that cannot be read is a refusal kept in
/// `all`; `Err` is the directory's refusal, or the end of the read.
fn read_place(
    base: &Path,
    place: &Place,
    by: Option<&Call>,
    tests: bool,
    reader: Reader,
    all: &mut Option<&mut Vec<anyhow::Error>>,
) -> anyhow::Result<Vec<ReadFile>> {
    let mut read_files = Vec::new();
    for (path, test) in tofu_files(base, &place.dir, tests, reader)? {
        // a module's file is named with the call that reached it
        let file = by.map_or_else(
            || named(place, &path),
            |call| format!("{} ({call})", named(place, &path)),
        );
        match read_blocks(base, &path, test) {
            Ok(blocks) => read_files.push((path, file, test, blocks)),
            Err(e) => {
                let diagnostic = format!("{e:#}");
                keep(
                    all,
                    anyhow::anyhow!(
                        "{file} cannot be read as {}: {}",
                        reader.name(),
                        diagnostic.trim_start()
                    ),
                )?;
            }
        }
    }
    Ok(read_files)
}

/// The directory the remote `source` names, its commit checked out into
/// `roots` once. `Ok(None)` offline, where the source is checked and its
/// content never read; `Err` is the refusal of the call.
async fn remote_target(
    source: &str,
    remotes: &Remotes<'_>,
    roots: &mut BTreeMap<Pin, PathBuf>,
    refuse: impl Fn(String) -> anyhow::Error + Send + Sync,
) -> anyhow::Result<Option<Place>> {
    let (pin, selected) = github_source(source, remotes.repos)
        .map_err(|why| refuse(format!("has the source \"{source}\"{why}")))?;
    let leaves = || {
        refuse(format!(
            "has the source \"{source}\": its directory \"{selected}\" leaves the repository {}",
            pin.repo
        ))
    };
    let Some(checkout) = remotes.checkout else {
        return match resolve("", &selected) {
            None => Err(leaves()),
            Some(_) => Ok(None),
        };
    };
    if !roots.contains_key(&pin) {
        let at = match checkout.checkout(&pin.repo, &pin.sha).await {
            Ok(Some(at)) => at,
            Ok(None) => {
                return Err(refuse(format!(
                    "has the source \"{source}\": the commit {} does not exist in {}",
                    pin.sha, pin.repo
                )));
            }
            Err(e) => return Err(refuse(format!("has the source \"{source}\": {e:#}"))),
        };
        roots.insert(pin.clone(), at);
    }
    let target = match walk(&roots[&pin], "", &selected) {
        Ok(target) => target,
        Err(Walk::Leaves) => return Err(leaves()),
        Err(Walk::NoDirectory) => {
            return Err(refuse(format!(
                "has the source \"{source}\": its directory \"{selected}\" names no directory of {} at {}",
                pin.repo, pin.sha
            )));
        }
    };
    Ok(Some(Place {
        pin: Some(pin),
        dir: target,
    }))
}

/// Every declared source is in the closure; the one the binary takes (the
/// last override file's by name, else the primary file's) is what the
/// bundle's override points at its copy when it is remote.
fn remote_calls(
    place: &Place,
    declared: BTreeMap<String, Vec<(bool, Option<Place>)>>,
    calls: &mut BTreeSet<RemoteCall>,
) {
    for (block, sets) in declared {
        let last = sets.iter().rev().find(|(o, _)| *o);
        let effective = last.or_else(|| sets.iter().find(|(o, _)| !o));
        if let Some((_, Some(to))) = effective {
            calls.insert(RemoteCall {
                from: place.clone(),
                block,
                to: to.clone(),
            });
        }
    }
}

/// The remote modules' directories and files, by their commit.
type RemoteFiles = BTreeMap<Pin, (Vec<String>, BTreeMap<String, File>)>;

/// The files of every reached directory, by path: the entry repository's
/// (of `owner`), and each remote module's with its directories. A directory
/// that cannot be walked is a refusal kept in `all`.
fn reached_files(
    root: &Path,
    owner: &str,
    reached: &BTreeMap<Place, Option<Call>>,
    roots: &BTreeMap<Pin, PathBuf>,
    reader: Reader,
    all: &mut Option<&mut Vec<anyhow::Error>>,
) -> anyhow::Result<(BTreeMap<String, File>, RemoteFiles)> {
    let mut files = BTreeMap::new();
    let mut remote = RemoteFiles::new();
    for place in reached.keys() {
        let mut found = Vec::new();
        let dir = &place.dir;
        let into = match &place.pin {
            None => {
                if let Err(e) = bundles::walk(&root.join(dir), &prefix(dir), &mut found, owner) {
                    keep(all, e)?;
                    continue;
                }
                found.retain(|f| reader.keeps(&f.path));
                &mut files
            }
            Some(pin) => {
                let owner = format!("{} at {}", pin.repo, pin.sha);
                if let Err(e) =
                    bundles::walk(&roots[pin].join(dir), &prefix(dir), &mut found, &owner)
                {
                    keep(all, e)?;
                    continue;
                }
                found.retain(|f| reader.keeps(&f.path));
                let (dirs, files) = remote.entry(pin.clone()).or_default();
                dirs.push(dir.clone());
                files
            }
        };
        into.extend(found.into_iter().map(|f| (f.path.clone(), f)));
    }
    Ok((files, remote))
}

fn prefix(dir: &str) -> String {
    if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    }
}

/// The directory a local `source` names from `dir`; `None` when it leaves
/// the repository.
fn resolve(dir: &str, source: &str) -> Option<String> {
    let mut path: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for segment in source.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                path.pop()?;
            }
            s => path.push(s),
        }
    }
    Some(path.join("/"))
}

/// Why [`walk`] refuses a path.
enum Walk {
    /// `..` past the repository's root.
    Leaves,
    /// A component is no directory, or a symbolic link.
    NoDirectory,
}

/// `path` from the directory `dir` of the checkout at `root`, as the file
/// system walks it, before anything there is read: it must not leave the
/// repository, and each component it enters, before a `..` too, must be a
/// directory and no symbolic link (`link/..` would be the link target's
/// parent, outside perhaps).
fn walk(root: &Path, dir: &str, path: &str) -> Result<String, Walk> {
    resolve(dir, path).ok_or(Walk::Leaves)?;
    let mut at: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                at.pop();
            }
            s => {
                at.push(s);
                if !is_directory(root, &at.join("/")) {
                    return Err(Walk::NoDirectory);
                }
            }
        }
    }
    Ok(at.join("/"))
}

/// Whether `dir` is a directory of the checkout, reached through no
/// symbolic link (one could lead out of the repository).
fn is_directory(root: &Path, dir: &str) -> bool {
    let mut at = root.to_path_buf();
    for segment in dir.split('/').filter(|s| !s.is_empty()) {
        at.push(segment);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_dir() => {}
            _ => return false,
        }
    }
    true
}

/// The regular files directly in `dir` whose names `keep` accepts, sorted.
fn files_in(root: &Path, dir: &str, keep: impl Fn(&str) -> bool) -> anyhow::Result<Vec<String>> {
    let mut names = Vec::new();
    // a link (to a directory outside the repository, perhaps) is not
    // followed: the closure's walk refuses it
    if !is_directory(root, dir) {
        return Ok(names);
    }
    for entry in std::fs::read_dir(root.join(dir))? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if entry.file_type()?.is_file() && keep(name) {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// `OpenTofu`'s file extensions, as its `fileExt` tells them; none is a
/// suffix of another.
const EXTENSIONS: [&str; 8] = [
    ".tf",
    ".tf.json",
    ".tftest.hcl",
    ".tftest.json",
    ".tofu",
    ".tofu.json",
    ".tofutest.hcl",
    ".tofutest.json",
];

pub(crate) fn extension(name: &str) -> Option<&'static str> {
    EXTENSIONS.into_iter().find(|e| name.ends_with(e))
}

fn is_test(ext: &str) -> bool {
    ext.contains("test")
}

/// `OpenTofu`'s and Terraform's `IsIgnoredFile`: hidden files and editors'
/// backups.
pub(crate) fn ignored(name: &str) -> bool {
    name.starts_with('.') || name.ends_with('~') || (name.starts_with('#') && name.ends_with('#'))
}

/// The files `init` of `reader` reads for `dir`, each with whether it is a
/// test file, as `OpenTofu`'s and Terraform's `dirFiles` select them: its
/// configuration files and, with `tests`, its test files and those of its
/// `tests/`; ignored names skipped, only the extensions `reader` reads, and
/// a `.tf…` file skipped beside the `.tofu…` file of the same name (which
/// only `OpenTofu` reads).
fn tofu_files(
    root: &Path,
    dir: &str,
    tests: bool,
    reader: Reader,
) -> anyhow::Result<Vec<(String, bool)>> {
    let mut dirs = vec![(dir.to_owned(), false)];
    if tests {
        dirs.push((format!("{}tests", prefix(dir)), true));
    }
    let mut files = Vec::new();
    for (dir, only_tests) in dirs {
        let names = files_in(root, &dir, |n| {
            !ignored(n)
                && extension(n).is_some_and(|e| {
                    if !reader.reads(e) {
                        false
                    } else if only_tests {
                        is_test(e)
                    } else {
                        tests || !is_test(e)
                    }
                })
        })?;
        let shadowed = |name: &str, ext: &str| {
            let stem = &name[..name.len() - ext.len()];
            ext.starts_with(".tf")
                && names.contains(&format!("{stem}{}", ext.replacen(".tf", ".tofu", 1)))
        };
        for name in &names {
            let ext = extension(name).unwrap_or_default();
            if !shadowed(name, ext) {
                files.push((format!("{}{name}", prefix(&dir)), is_test(ext)));
            }
        }
    }
    Ok(files)
}

/// `override.*` and `*_override.*`, the name without its extension, whose
/// blocks may lack a `source`.
pub(crate) fn is_override(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    let base = extension(name).map_or(name, |e| &name[..name.len() - e.len()]);
    base == "override" || base.ends_with("_override")
}

/// Whether the module file `path` is in the JSON syntax (`.tf.json`,
/// `.tofu.json`, `.tftest.json`): its extension, as written, is `json`.
fn is_json(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e == "json")
}

/// The `module` blocks of a file: top-level ones, and in a test file
/// those inside its `run` blocks.
fn read_blocks(root: &Path, file: &str, test: bool) -> anyhow::Result<Vec<Block>> {
    let content = String::from_utf8(std::fs::read(root.join(file))?)?;
    if is_json(file) {
        json_blocks(&serde_json::from_str(&content)?, test)
    } else {
        hcl_blocks(&content, test)
    }
}

/// The variables the stack contract (PRD §9.1) needs its entry directory
/// to declare, and its output.
pub const CONTRACT_VARIABLES: [&str; 4] = ["name", "images", "assets", "refs"];
pub const CONTRACT_OUTPUT: &str = "sandcastle";

/// The stack contract of the stack's directory `entry` of the checkout at
/// `root`.
///
/// It is what of [`CONTRACT_VARIABLES`] and [`CONTRACT_OUTPUT`] no file of
/// the directory declares, each naming the directory. The files are those
/// the closure reads there under `reader` (no test file), an override file
/// declaring nothing, as in `OpenTofu` and Terraform. Nothing is read when
/// the directory is not one of the repository, and a file that does not
/// parse declares nothing: the closure refuses both.
#[must_use]
pub fn contract(root: &Path, entry: &str, reader: Reader) -> Vec<String> {
    let Ok(entry) = entry_dir(root, entry) else {
        return Vec::new();
    };
    let mut declared = BTreeSet::new();
    for (path, _) in tofu_files(root, &entry, false, reader).unwrap_or_default() {
        if is_override(&path) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(&path)) else {
            continue;
        };
        declared.extend(declarations(&text, is_json(&path)).unwrap_or_default());
    }
    let dir = if entry.is_empty() { "." } else { &entry };
    let wanted = CONTRACT_VARIABLES.iter().map(|v| ("variable", *v));
    wanted
        .chain([("output", CONTRACT_OUTPUT)])
        .filter(|(kind, name)| !declared.contains(&(kind.to_string(), name.to_string())))
        .map(|(kind, name)| {
            format!("{dir}: the stack's directory declares no {kind} \"{name}\", which the stack contract needs (PRD §9.1)")
        })
        .collect()
}

/// The `variable` and `output` blocks of a file, `(kind, label)`.
fn declarations(text: &str, json: bool) -> anyhow::Result<Vec<(String, String)>> {
    const KINDS: [&str; 2] = ["variable", "output"];
    let mut out = Vec::new();
    if json {
        let root: Json = serde_json::from_str(text)?;
        for body in bodies(&root, "the file")? {
            for kind in KINDS {
                for blocks in all(body, kind) {
                    for labels in bodies(blocks, kind)? {
                        // a label declares a block only with a body: `[]` is none
                        let declared = labels
                            .iter()
                            .filter(|(_, v)| matches!(bodies(v, kind), Ok(b) if !b.is_empty()));
                        out.extend(declared.map(|(name, _)| (kind.into(), name.clone())));
                    }
                }
            }
        }
    } else {
        for b in hcl::parse(text)?.blocks() {
            let kind = b.identifier.as_str();
            if let (true, Some(label)) = (KINDS.contains(&kind), b.labels.first()) {
                out.push((kind.into(), label.as_str().into()));
            }
        }
    }
    Ok(out)
}

/// The one `source` of a block among `sources`; two are refused, as
/// `OpenTofu` refuses a duplicate argument.
fn one_source(name: &str, mut sources: impl Iterator<Item = Source>) -> anyhow::Result<Source> {
    let source = sources.next().unwrap_or(Source::Missing);
    anyhow::ensure!(
        sources.next().is_none(),
        "{name} has the argument source more than once"
    );
    Ok(source)
}

fn hcl_blocks(content: &str, test: bool) -> anyhow::Result<Vec<Block>> {
    let body = hcl::parse(content)?;
    let module = |b: &hcl::Block, name: String, label: Option<String>| {
        let sources = b
            .body
            .attributes()
            .filter(|a| a.key.as_str() == "source")
            .map(|a| match &a.expr {
                hcl::Expression::String(s) => Source::Plain(s.clone()),
                e => Source::Expression(e.to_string()),
            });
        Ok::<_, anyhow::Error>(Block {
            source: one_source(&name, sources)?,
            module: name,
            label,
        })
    };
    let label = |b: &hcl::Block| b.labels.first().map(|l| l.as_str().to_owned());
    let mut blocks = Vec::new();
    for b in body.blocks() {
        match b.identifier.as_str() {
            "module" => {
                let label = label(b).unwrap_or_default();
                blocks.push(module(b, format!("module \"{label}\""), Some(label))?);
            }
            "run" if test => {
                let run = label(b).unwrap_or_default();
                for m in b
                    .body
                    .blocks()
                    .filter(|m| m.identifier.as_str() == "module")
                {
                    blocks.push(module(m, format!("the module of run \"{run}\""), None)?);
                }
            }
            _ => {}
        }
    }
    Ok(blocks)
}

/// A JSON value as HCL's JSON syntax reads it: an object keeps every
/// member in order, a repeated name included (a block type given twice
/// declares the blocks of both), where `serde_json::Value` keeps the last.
enum Json {
    Object(Vec<(String, Self)>),
    Array(Vec<Self>),
    String(String),
    Other(serde_json::Value),
}

impl<'de> serde::Deserialize<'de> for Json {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Json;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry()? {
                    members.push(member);
                }
                Ok(Json::Object(members))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Json::Array(items))
            }
            fn visit_str<E>(self, s: &str) -> Result<Json, E> {
                Ok(Json::String(s.to_owned()))
            }
            fn visit_bool<E>(self, b: bool) -> Result<Json, E> {
                Ok(Json::Other(b.into()))
            }
            fn visit_i64<E>(self, n: i64) -> Result<Json, E> {
                Ok(Json::Other(n.into()))
            }
            fn visit_u64<E>(self, n: u64) -> Result<Json, E> {
                Ok(Json::Other(n.into()))
            }
            fn visit_f64<E>(self, n: f64) -> Result<Json, E> {
                Ok(Json::Other(n.into()))
            }
            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Other(serde_json::Value::Null))
            }
        }
        d.deserialize_any(Visitor)
    }
}

impl std::fmt::Display for Json {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let string = |s: &str| serde_json::Value::from(s);
        match self {
            Self::Object(members) => {
                f.write_str("{")?;
                for (i, (k, v)) in members.iter().enumerate() {
                    write!(f, "{}{}:{v}", if i > 0 { "," } else { "" }, string(k))?;
                }
                f.write_str("}")
            }
            Self::Array(items) => {
                f.write_str("[")?;
                for (i, v) in items.iter().enumerate() {
                    write!(f, "{}{v}", if i > 0 { "," } else { "" })?;
                }
                f.write_str("]")
            }
            Self::String(s) => write!(f, "{}", string(s)),
            Self::Other(v) => write!(f, "{v}"),
        }
    }
}

type Members = [(String, Json)];

/// HCL's JSON syntax: a body is an object or an array of objects, and so
/// is each level of a block's labels. Any other form is refused.
fn bodies<'v>(value: &'v Json, at: &str) -> anyhow::Result<Vec<&'v Members>> {
    let not = || anyhow::anyhow!("{at} is not a JSON object or an array of objects: {value}");
    match value {
        Json::Object(o) => Ok(vec![o]),
        Json::Array(items) => items
            .iter()
            .map(|i| match i {
                Json::Object(o) => Ok(&o[..]),
                _ => Err(not()),
            })
            .collect(),
        _ => Err(not()),
    }
}

/// Every member named `key`, in order.
fn all<'v>(body: &'v Members, key: &'v str) -> impl Iterator<Item = &'v Json> {
    body.iter().filter(move |(k, _)| k == key).map(|(_, v)| v)
}

fn json_blocks(root: &Json, test: bool) -> anyhow::Result<Vec<Block>> {
    let module = |body: &Members, name: String, label: Option<&str>| {
        let sources = all(body, "source").map(|v| match v {
            Json::String(s) => Source::Plain(s.clone()),
            e => Source::Expression(e.to_string()),
        });
        Ok::<_, anyhow::Error>(Block {
            source: one_source(&name, sources)?,
            module: name,
            label: label.map(str::to_owned),
        })
    };
    let mut blocks = Vec::new();
    for body in bodies(root, "the file")? {
        for modules in all(body, "module") {
            for labels in bodies(modules, "\"module\"")? {
                for (name, value) in labels {
                    for b in bodies(value, &format!("module \"{name}\""))? {
                        blocks.push(module(b, format!("module \"{name}\""), Some(name))?);
                    }
                }
            }
        }
        for runs in all(body, "run").filter(|_| test) {
            for labels in bodies(runs, "\"run\"")? {
                for (run, value) in labels {
                    for b in bodies(value, &format!("run \"{run}\""))? {
                        let name = format!("the module of run \"{run}\"");
                        for modules in all(b, "module") {
                            for m in bodies(modules, &name)? {
                                blocks.push(module(m, name.clone(), None)?);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (path, contents) in files {
            let file = root.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, contents).unwrap();
        }
        root
    }

    fn block<T>(f: impl std::future::Future<Output = T>) -> T {
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        runtime.unwrap().block_on(f)
    }

    fn closure(files: &[(&str, &str)]) -> anyhow::Result<Closure> {
        block(of(tree(files).path(), "stack"))
    }

    fn refused(files: &[(&str, &str)]) -> String {
        format!("{:#}", closure(files).unwrap_err())
    }

    #[test]
    fn a_stack_calls_a_service_module_by_its_literal_source_only() {
        let services = BTreeMap::from([("web".to_owned(), true), ("api".to_owned(), false)]);
        let files = |call: &str| {
            tree(&[
                (
                    "infra/stack/main.tf",
                    &format!("module \"m\" {{ source = \"{call}\" }}"),
                ),
                ("infra/svc/web/main.tf", "# the stack's own"),
                ("infra/svc/helper/main.tf", "# the stack's own"),
            ])
        };
        let of = |call: &str| {
            block(stack(
                files(call).path(),
                "infra/stack",
                &services,
                &NO_REMOTES,
                Reader::OpenTofu,
            ))
        };
        let c = of("../svc/web").unwrap();
        assert_eq!(c.directories, ["infra/stack"]);
        let edge = (
            "infra/stack".into(),
            "../svc/web".into(),
            "service:web".into(),
        );
        assert_eq!(c.edges, [edge]);
        assert_eq!(c.files.len(), 1);
        // another spelling resolves in the stack's repository, as today
        let c = of("./../svc/helper").unwrap();
        assert_eq!(c.directories, ["infra/stack", "infra/svc/helper"]);
        let refused = |call: &str| format!("{:#}", of(call).unwrap_err());
        assert_eq!(
            refused("../svc/helper"),
            "infra/stack/main.tf: module \"m\" has the source \"../svc/helper\", and no service helper exists"
        );
        assert!(refused("../svc/api").ends_with("and the service api has no module"));
        // a file of the closure at a module service's place is refused
        let message = refused("../svc");
        assert!(
            message.starts_with("infra/svc/web/main.tf: the stack's closure holds this file, and infra/svc/web is the place"),
            "{message}"
        );
        // a stack at the root calls ../svc/<name>; other escapes stay refused
        let root = tree(&[("main.tf", "module \"m\" { source = \"../svc/web\" }")]);
        assert_eq!(
            block(stack(
                root.path(),
                "",
                &services,
                &NO_REMOTES,
                Reader::OpenTofu
            ))
            .unwrap()
            .edges
            .len(),
            1
        );
        let root = tree(&[("main.tf", "module \"m\" { source = \"../svc/web/x\" }")]);
        assert!(
            format!(
                "{:#}",
                block(stack(
                    root.path(),
                    "",
                    &services,
                    &NO_REMOTES,
                    Reader::OpenTofu
                ))
                .unwrap_err()
            )
            .ends_with("which leaves the repository")
        );
    }

    #[test]
    fn a_service_module_reads_no_test_file_and_refuses_bad_paths() {
        let root = tree(&[
            (
                "deploy/app/main.tf",
                "module \"s\" { source = \"../shared\" }",
            ),
            (
                "deploy/app/a.tftest.hcl",
                "run \"r\" {\n  module {\n    source = \"git::x\"\n  }\n}\n",
            ),
            ("deploy/shared/main.tf", ""),
            ("README.md", ""),
        ]);
        let c = block(service(
            root.path(),
            "./deploy/app/",
            &NO_REMOTES,
            Reader::OpenTofu,
        ))
        .unwrap();
        assert_eq!(c.entry, "deploy/app");
        assert_eq!(c.directories, ["deploy/app", "deploy/shared"]);
        assert_eq!(c.files.len(), 3);
        let refused = |path: &str| {
            format!(
                "{:#}",
                block(service(root.path(), path, &NO_REMOTES, Reader::OpenTofu)).unwrap_err()
            )
        };
        assert!(refused("/deploy").contains("\"/deploy\" is absolute"));
        assert!(refused("../deploy").ends_with("\"../deploy\" leaves the repository"));
        assert!(refused("nowhere").ends_with("names no directory of the repository"));
        assert!(refused("README.md").ends_with("names no directory of the repository"));
    }

    #[test]
    fn calls_are_followed_transitively_from_every_form() {
        let c = closure(&[
            (
                "stack/main.tf",
                "module \"a\" {\n  source = \"../modules/a\"\n}\n",
            ),
            ("stack/.terraform.lock.hcl", "lock"),
            (
                "modules/a/main.tofu.json",
                r#"[{"module": [{"b": [{"source": "./b"}]}]}]"#,
            ),
            ("modules/a/b/main.tf", "# leaf"),
            ("other/x.tf", "module \"x\" { source = \"../nowhere\" }"),
            (
                "stack/tests/a.tftest.hcl",
                "run \"r\" {\n  module {\n    source = \"../modules/t\"\n  }\n}\n",
            ),
            ("modules/t/main.tf", ""),
        ])
        .unwrap();
        assert_eq!(
            c.directories,
            ["modules/a", "modules/a/b", "modules/t", "stack"]
        );
        let edge = |a: &str, s: &str, b: &str| (a.to_owned(), s.to_owned(), b.to_owned());
        assert_eq!(
            c.edges,
            [
                edge("modules/a", "./b", "modules/a/b"),
                edge("stack", "../modules/a", "modules/a"),
                edge("stack", "../modules/t", "modules/t"),
            ]
        );
        let paths: Vec<_> = c.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "modules/a/b/main.tf",
                "modules/a/main.tofu.json",
                "modules/t/main.tf",
                "stack/.terraform.lock.hcl",
                "stack/main.tf",
                "stack/tests/a.tftest.hcl"
            ]
        );
    }

    #[test]
    fn a_shadowed_file_and_an_override_without_source() {
        let c = closure(&[
            ("stack/main.tf", "module \"a\" { source = \"../a\" }"),
            ("stack/main.tofu", "# shadows main.tf"),
            ("stack/x_override.tf", "module \"b\" { count = 1 }"),
            (
                "stack/override.tf.json",
                r#"{"module": {"c": {"source": "../c"}}}"#,
            ),
            ("a/main.tf", ""),
            ("c/main.tf", ""),
        ])
        .unwrap();
        assert_eq!(c.directories, ["c", "stack"]);
    }

    #[test]
    fn a_block_type_repeated_in_a_json_object_declares_the_blocks_of_both() {
        let c = closure(&[
            (
                "stack/main.tf.json",
                r#"{"module": {"a": {"source": "../a"}}, "module": {"b": {"source": "../b"}}}"#,
            ),
            ("a/main.tf", "# a"),
            ("b/main.tf", "# b"),
        ])
        .unwrap();
        assert_eq!(c.directories, ["a", "b", "stack"]);
        assert_eq!(c.edges.len(), 2);
        let paths: Vec<_> = c.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a/main.tf", "b/main.tf", "stack/main.tf.json"]);
        let message = refused(&[(
            "stack/main.tf.json",
            r#"{"module": {"a": {"source": "../a", "source": "../b"}}}"#,
        )]);
        assert!(message.contains("source more than once"), "{message}");
    }

    #[test]
    fn only_the_files_tofu_reads_give_calls() {
        let call = |to: &str| format!("module \"m\" {{ source = \"{to}\" }}");
        let run =
            |to: &str| format!("run \"r\" {{\n  module {{\n    source = \"{to}\"\n  }}\n}}\n");
        let c = closure(
            &[
                ("stack/main.tf", String::new()),
                // a test file beside the `.tofutest.hcl` of the same name is skipped
                ("stack/a.tftest.hcl", run("../shadowed")),
                ("stack/a.tofutest.hcl", run("../read")),
                (
                    "stack/tests/b.tftest.json",
                    r#"{"run": {"r": {"module": {"source": "git::x"}}}}"#.into(),
                ),
                ("stack/tests/b.tofutest.json", "{}".into()),
                // hidden files and editors' backups are ignored, unparsable or not
                ("stack/.hidden.tf", call("../hidden")),
                ("stack/.broken.tf", "module {".into()),
                ("stack/#main.tf#", "module {".into()),
                // configuration files in tests/ are not read, nor test files of a module
                ("stack/tests/x.tf", call("git::x")),
                ("read/main.tf", String::new()),
                ("read/m.tftest.hcl", run("git::x")),
                ("shadowed/main.tf", String::new()),
                ("hidden/main.tf", String::new()),
            ]
            .iter()
            .map(|(p, t)| (*p, t.as_str()))
            .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(c.directories, ["read", "stack"]);
        // every regular file under a directory is in the closure's files
        assert!(c.files.iter().any(|f| f.path == "stack/.hidden.tf"));
    }

    fn read_by(reader: Reader, files: &[(&str, &str)]) -> Closure {
        let root = tree(files);
        let services = BTreeMap::new();
        block(stack(root.path(), "stack", &services, &NO_REMOTES, reader)).unwrap()
    }

    fn paths(c: &Closure) -> Vec<&str> {
        c.files.iter().map(|f| f.path.as_str()).collect()
    }

    /// Terraform reads every `.tf…` file, a shadowed one and its test files
    /// included, and no `.tofu…` file, which its closure leaves out; the
    /// same names are ignored.
    #[test]
    fn terraform_reads_the_tf_files_and_leaves_out_opentofus() {
        let call = |to: &str| format!("module \"m\" {{ source = \"{to}\" }}");
        let run =
            |to: &str| format!("run \"r\" {{\n  module {{\n    source = \"{to}\"\n  }}\n}}\n");
        let files = [
            ("stack/main.tf", call("../tf")),
            ("stack/main.tofu", call("../tofu")),
            ("stack/a.tftest.hcl", run("../tftest")),
            ("stack/tests/b.tofutest.hcl", run("../tofutest")),
            ("stack/.hidden.tf", call("../hidden")),
            ("stack/tests/x.tf", call("git::x")),
            ("tf/main.tf", String::new()),
            ("tf/sub/extra.tofu.json", "{}".into()),
            ("tofu/main.tf", String::new()),
            ("tftest/main.tf", String::new()),
            ("tofutest/main.tf", String::new()),
            ("hidden/main.tf", String::new()),
        ];
        let files: Vec<_> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let tf = read_by(Reader::Terraform, &files);
        assert_eq!(tf.directories, ["stack", "tf", "tftest"]);
        assert_eq!(
            paths(&tf),
            [
                "stack/.hidden.tf",
                "stack/a.tftest.hcl",
                "stack/main.tf",
                "stack/tests/x.tf",
                "tf/main.tf",
                "tftest/main.tf",
            ]
        );
        let tofu = read_by(Reader::OpenTofu, &files);
        assert_eq!(tofu.directories, ["stack", "tftest", "tofu", "tofutest"]);
        assert!(paths(&tofu).contains(&"stack/main.tf"));
        assert!(paths(&tofu).contains(&"stack/tests/b.tofutest.hcl"));
    }

    /// A `.tf` beside a `.tofu` declaring other things: each binary's
    /// digest is its own. A directory read the same by both: one digest.
    /// A directory reached whose only file is `.tofu` stays in Terraform's
    /// directories with no file.
    #[test]
    fn a_digest_differs_per_binary_only_where_their_files_differ() {
        let digest = |reader, files: &[(&str, &str)]| {
            crate::trust::digest(crate::trust::STACK, &read_by(reader, files))
        };
        let shadowed = [
            ("stack/main.tf", "variable \"tf\" {}"),
            ("stack/main.tofu", "variable \"tofu\" {}"),
        ];
        assert_ne!(
            digest(Reader::OpenTofu, &shadowed),
            digest(Reader::Terraform, &shadowed)
        );
        let same = [
            ("stack/main.tf", "module \"a\" { source = \"../a\" }"),
            ("a/main.tf.json", "{}"),
            ("a/notes.md", "not configuration"),
        ];
        assert_eq!(
            digest(Reader::OpenTofu, &same),
            digest(Reader::Terraform, &same)
        );
        let only_tofu = [
            ("stack/main.tf", "module \"a\" { source = \"../a\" }"),
            ("a/main.tofu", ""),
        ];
        let c = read_by(Reader::Terraform, &only_tofu);
        assert_eq!(c.directories, ["a", "stack"]);
        assert_eq!(paths(&c), ["stack/main.tf"]);
    }

    /// Refusals name the binary that reads the file; the contract is read
    /// from its files.
    #[test]
    fn a_file_terraform_cannot_read_is_named_as_terraforms() {
        let root = tree(&[("stack/main.tf", "module {"), ("stack/main.tofu", "")]);
        let services = BTreeMap::new();
        let read = stack(
            root.path(),
            "stack",
            &services,
            &NO_REMOTES,
            Reader::Terraform,
        );
        let message = format!("{:#}", block(read).unwrap_err());
        assert!(
            message.starts_with("stack/main.tf cannot be read as Terraform: "),
            "{message}"
        );
        let declared = "variable \"name\" {}\nvariable \"images\" {}\nvariable \"assets\" {}\nvariable \"refs\" {}\noutput \"sandcastle\" {}\n";
        let root = tree(&[("stack/main.tofu", declared), ("stack/main.tf", "")]);
        assert_eq!(
            contract(root.path(), "stack", Reader::OpenTofu),
            Vec::<String>::new()
        );
        assert_eq!(contract(root.path(), "stack", Reader::Terraform).len(), 5);
    }

    #[test]
    fn an_override_file_is_known_by_its_name_without_its_extension() {
        let c = closure(&[
            ("stack/main.tf", "module \"a\" { source = \"../a\" }"),
            ("stack/team.prod_override.tf", "module \"a\" { count = 1 }"),
            (
                "stack/x.y_override.tf.json",
                r#"{"module": {"a": {"count": 1}}}"#,
            ),
            ("a/main.tf", ""),
        ])
        .unwrap();
        assert_eq!(c.directories, ["a", "stack"]);
        // a primary file's block needs its source, and so does a test
        // file's whatever its name
        assert!(
            refused(&[("stack/team.prod.tf", "module \"a\" { count = 1 }")])
                .ends_with("has no source")
        );
        assert!(
            refused(&[(
                "stack/x_override.tftest.hcl",
                "run \"r\" {\n  module {}\n}\n"
            )])
            .ends_with("has no source")
        );
    }

    #[test]
    fn a_backslash_in_a_local_source_is_a_slash() {
        let c = closure(&[
            (
                "stack/main.tf",
                r#"module "a" { source = "../modules\\a" }"#,
            ),
            ("stack/b.tf", r#"module "b" { source = "..\\b" }"#),
            ("modules/a/main.tf", ""),
            ("b/main.tf", ""),
        ])
        .unwrap();
        assert_eq!(c.directories, ["b", "modules/a", "stack"]);
        let edge = |s: &str, b: &str| ("stack".to_owned(), s.to_owned(), b.to_owned());
        assert_eq!(
            c.edges,
            [edge("../modules\\a", "modules/a"), edge("..\\b", "b")]
        );
        assert!(
            refused(&[("stack/main.tf", r#"module "a" { source = "..\\..\\out" }"#)])
                .ends_with("which leaves the repository")
        );
    }

    #[test]
    fn refusals_name_the_file_the_source_and_the_call() {
        let calls = |leaf: &str| {
            refused(&[
                ("stack/main.tf", "module \"m\" { source = \"../m\" }"),
                ("m/main.tf", leaf),
            ])
        };
        let m = "m/main.tf (reached by module \"m\" in stack/main.tf, source \"../m\")";
        assert_eq!(
            calls("module \"x\" { source = \"../../out\" }"),
            format!("{m}: module \"x\" has the source \"../../out\", which leaves the repository")
        );
        let message = calls("module {");
        assert!(
            message.starts_with(&format!("{m} cannot be read as OpenTofu: ")),
            "{message}"
        );
        let one = |file: &str, text: &str| refused(&[(file, text)]);
        assert!(
            one("stack/main.tf", "module \"x\" { source = \"./none\" }")
                .ends_with("names no directory of the repository")
        );
        assert_eq!(
            one("stack/main.tf", "module \"x\" {}"),
            "stack/main.tf: module \"x\" has no source"
        );
        assert!(
            one("stack/main.tf", "module \"x\" { source = var.s }")
                .contains("var.s, an expression")
        );
        assert!(
            one("stack/main.tf", "module \"x\" { source = \"./${var.s}\" }")
                .contains("an expression")
        );
        assert!(
            one(
                "stack/a.tf.json",
                r#"{"module": {"x": {"source": "./${var.s}"}}}"#
            )
            .contains("a template")
        );
        assert!(
            one("stack/a.tf.json", "42")
                .starts_with("stack/a.tf.json cannot be read as OpenTofu: the file is not")
        );
        for source in [
            "hashicorp/consul/aws",
            "git::https://example.com/m.git",
            "https://example.com/m.zip",
        ] {
            let message = one(
                "stack/main.tf",
                &format!("module \"x\" {{ source = \"{source}\" }}"),
            );
            assert_eq!(
                message,
                format!("stack/main.tf: module \"x\" has the source \"{source}\": {ACCEPTED}")
            );
        }
        let message = one(
            "stack/a.tf.json",
            r#"[{"module": [{"x": [{"source": "git::https://e.com/m"}]}]}]"#,
        );
        assert!(
            message.starts_with(
                "stack/a.tf.json: module \"x\" has the source \"git::https://e.com/m\": only a local source"
            ),
            "{message}"
        );
        let message = one(
            "stack/tests/a.tftest.hcl",
            "run \"r\" {\n  module {\n    source = \"git::https://e.com/m\"\n  }\n}\n",
        );
        assert_eq!(
            message,
            "stack/tests/a.tftest.hcl: the module of run \"r\" has the source \"git::https://e.com/m\": a test file's module must be local (./…, ../…)"
        );
    }

    #[test]
    fn a_github_source_is_recognised_listed_and_pinned_in_this_order() {
        let repos = ["demo/modules".to_owned()];
        let sha = "0123456789abcdef0123456789ABCDEF01234567";
        let pin = |dir: &str| {
            let sha = sha.to_ascii_lowercase();
            let repo = "demo/modules".to_owned();
            Ok((Pin { repo, sha }, dir.to_owned()))
        };
        let of = |s: &str| github_source(s, &repos);
        for (source, dir) in [
            (
                format!("git::https://github.com/demo/modules.git//notice?ref={sha}"),
                "notice",
            ),
            (
                format!("git::https://github.com/demo/modules?ref={sha}"),
                "",
            ),
            (format!("github.com/demo/modules//a/b?ref={sha}"), "a/b"),
            (format!("github.com/demo/modules.git?ref={sha}"), ""),
        ] {
            assert_eq!(of(&source), pin(dir), "{source}");
        }
        let accepted = format!(": {ACCEPTED}");
        for source in [
            "hashicorp/consul/aws",
            "git::https://gitlab.com/demo/modules.git?ref=x",
            "git::ssh://git@github.com/demo/modules.git",
            "https://github.com/demo/modules/archive/main.zip",
            "s3::https://s3.amazonaws.com/b/m.zip",
            "github.com/demo",
            "github.com/../modules",
            "github.com/demo/.git",
        ] {
            assert_eq!(of(source), Err(accepted.clone()), "{source}");
        }
        assert_eq!(
            of("github.com/demo/Modules?ref=v1"),
            Err(
                ": the repository demo/Modules is not in repos, so no module is fetched from it"
                    .into()
            )
        );
        for query in [
            "",
            "?ref=v1",
            "?ref=main",
            "?ref=0123456",
            &format!("?ref={sha}&depth=1"),
            &format!("?depth=1&ref={sha}"),
            &format!("?ref={sha}0"),
        ] {
            let message = of(&format!("github.com/demo/modules{query}")).unwrap_err();
            assert!(
                message.contains("must be a full commit SHA"),
                "{query}: {message}"
            );
        }
    }
}
