//! The stack's local module closure (PRD §11.1; `docs/trust.md`,
//! the stack's component): its entry directory and every directory that a `module`
//! call's local source names in it and, transitively, in the directories so
//! reached. The calls are read from the OpenTofu files directly in each
//! directory, as `tofu init` loads them, and for the entry directory from
//! the test files `tofu init` reads too. A closure that cannot be approved
//! (a source that is remote, not a plain string, leaves the repository or
//! names no directory of it; a file that cannot be read) is refused,
//! naming the file, the source and the call that reached the file.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
};

use crate::bundles::{self, File};

/// A call `(calling directory, source as written, directory reached)`,
/// directories relative to the repository's root, `/`-separated (`""` the
/// root itself).
pub type Edge = (String, String, String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closure {
    /// The entry directory, as the reader resolved it (`""` the root).
    pub entry: String,
    /// Every directory, the entry directory included, sorted.
    pub directories: Vec<String>,
    /// Every call with a local source, sorted, once each.
    pub edges: Vec<Edge>,
    /// Every regular file under each directory, by its path in the
    /// repository, sorted, once each.
    pub files: Vec<File>,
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
        let Call {
            module,
            file,
            source,
        } = self;
        write!(f, "reached by {module} in {file}, source \"{source}\"")
    }
}

/// A `module` block as read from a file: its name (as a message shows
/// it) and its `source`.
struct Block {
    module: String,
    source: Source,
}

enum Source {
    Missing,
    Plain(String),
    /// Not a plain string: the expression as written.
    Expression(String),
}

/// The closure of the stack's directory `entry` of the repository checked
/// out at `root`, calling no service's module.
pub fn of(root: &Path, entry: &str) -> anyhow::Result<Closure> {
    stack(root, entry, &BTreeMap::new())
}

/// The closure of the stack's directory `entry` of the repository checked
/// out at `root`. `services` names each service of the config, with whether
/// it has a `module`: a call of a file of the entry directory with the
/// literal source `../svc/<name>` is that service's module, a component of
/// its own. It is kept as an edge as written (reaching `service:<name>`)
/// and reads nothing of this repository; it is refused when no service of
/// that name has a module. Each module service's place,
/// `<parent of entry>/svc/<name>`, is the bundle's link to its module: a
/// file of the closure at it, under it or at `<parent of entry>/svc` is
/// refused.
pub fn stack(
    root: &Path,
    entry: &str,
    services: &BTreeMap<String, bool>,
) -> anyhow::Result<Closure> {
    let entry = normalize(entry);
    anyhow::ensure!(
        is_directory(root, &entry),
        "the stack's directory {entry} is not a directory of the repository"
    );
    let closure = read(root, &entry, Some(services))?;
    if !entry.is_empty() {
        let svc = format!("{}svc", prefix(parent(&entry)));
        for (name, _) in services.iter().filter(|(_, module)| **module) {
            let place = format!("{svc}/{name}");
            let file = closure.files.iter().find(|f| {
                f.path == svc || f.path == place || f.path.starts_with(&format!("{place}/"))
            });
            if let Some(file) = file {
                anyhow::bail!(
                    "{}: the stack's closure holds this file, and {place} is the place of the service {name}'s module (../svc/{name} from {entry})",
                    file.path
                );
            }
        }
    }
    Ok(closure)
}

/// The closure of a service's module, the directory `module` of the
/// repository checked out at `root`: never a root module, so no test file
/// is read for calls. A refusal names the module path or the file, never
/// the service, which its caller adds.
pub fn service(root: &Path, module: &str) -> anyhow::Result<Closure> {
    anyhow::ensure!(
        !module.starts_with('/'),
        "the module path \"{module}\" is absolute; it is a directory of the repository"
    );
    let entry = resolve("", module.trim_end_matches('/'))
        .ok_or_else(|| anyhow::anyhow!("the module path \"{module}\" leaves the repository"))?;
    anyhow::ensure!(
        is_directory(root, &entry),
        "the module path \"{module}\" names no directory of the repository"
    );
    read(root, &entry, None)
}

/// The directory `dir` is in, `""` for the root.
fn parent(dir: &str) -> &str {
    dir.rsplit_once('/').map_or("", |(p, _)| p)
}

/// Whether `name` is one normal path component, as `../svc/<name>` needs.
pub fn one_component(name: &str) -> bool {
    !(name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\'))
}

/// The closure from `entry`; `stack`: the stack's, with its services (its
/// test files read, its `../svc/<name>` calls kept).
fn read(
    root: &Path,
    entry: &str,
    stack: Option<&BTreeMap<String, bool>>,
) -> anyhow::Result<Closure> {
    let entry = entry.to_owned();
    let mut reached: BTreeMap<String, Option<Call>> = BTreeMap::new();
    let mut edges = BTreeSet::new();
    let mut queue = VecDeque::from([(entry.clone(), None::<Call>)]);
    reached.insert(entry.clone(), None);
    while let Some((dir, by)) = queue.pop_front() {
        let files = tofu_files(root, &dir, stack.is_some() && dir == entry)?;
        for (path, test) in files {
            // a module's file is named with the call that reached it
            let file = match &by {
                Some(call) => format!("{path} ({call})"),
                None => path.clone(),
            };
            let blocks = read_blocks(root, &path, test).map_err(|e| {
                let diagnostic = format!("{e:#}");
                anyhow::anyhow!(
                    "{file} cannot be read as OpenTofu: {}",
                    diagnostic.trim_start()
                )
            })?;
            for Block { module, source } in blocks {
                let refuse = |why: String| anyhow::anyhow!("{file}: {module} {why}");
                let source = match source {
                    Source::Plain(s) if s.contains("${") || s.contains("%{") => {
                        return Err(refuse(format!(
                            "has the source \"{s}\", a template, not a plain string"
                        )));
                    }
                    Source::Plain(s) => s,
                    Source::Missing if !test && is_override(&path) => continue,
                    Source::Missing => return Err(refuse("has no source".into())),
                    Source::Expression(e) => {
                        return Err(refuse(format!(
                            "has the source {e}, an expression, not a plain string"
                        )));
                    }
                };
                // the stack's call of a service's module: this spelling only,
                // in a file of the entry directory
                let service = source
                    .strip_prefix("../svc/")
                    .filter(|name| dir == entry && parent(&path) == entry && one_component(name));
                if let (Some(services), Some(name)) = (stack, service) {
                    match services.get(name) {
                        Some(true) => {
                            let reached = format!("service:{name}");
                            edges.insert((dir.clone(), source.clone(), reached));
                            continue;
                        }
                        Some(false) => {
                            return Err(refuse(format!(
                                "has the source \"{source}\", and the service {name} has no module"
                            )));
                        }
                        None => {
                            return Err(refuse(format!(
                                "has the source \"{source}\", and no service {name} exists"
                            )));
                        }
                    }
                }
                // OpenTofu reads `\` in a local source as `/`, on every platform
                let local = source.replace('\\', "/");
                if !(local.starts_with("./") || local.starts_with("../")) {
                    return Err(refuse(format!(
                        "has the source \"{source}\": remote modules (registry, git, URL) are not supported yet; use a local source (./…, ../…)."
                    )));
                }
                let target = resolve(&dir, &local).ok_or_else(|| {
                    refuse(format!(
                        "has the source \"{source}\", which leaves the repository"
                    ))
                })?;
                if !is_directory(root, &target) {
                    return Err(refuse(format!(
                        "has the source \"{source}\", which names no directory of the repository"
                    )));
                }
                edges.insert((dir.clone(), source.clone(), target.clone()));
                if !reached.contains_key(&target) {
                    let call = Call {
                        module: module.clone(),
                        file: path.clone(),
                        source,
                    };
                    reached.insert(target.clone(), Some(call.clone()));
                    queue.push_back((target, Some(call)));
                }
            }
        }
    }
    let mut files = BTreeMap::new();
    for dir in reached.keys() {
        let mut found = Vec::new();
        let owner = if stack.is_some() {
            "the stack"
        } else {
            "the module"
        };
        bundles::walk(&root.join(dir), &prefix(dir), &mut found, owner)?;
        files.extend(found.into_iter().map(|f| (f.path.clone(), f)));
    }
    Ok(Closure {
        entry,
        directories: reached.into_keys().collect(),
        edges: edges.into_iter().collect(),
        files: files.into_values().collect(),
    })
}

/// A directory's path relative to the repository: no `.`, empty or
/// trailing segments.
fn normalize(dir: &str) -> String {
    let segments: Vec<_> = dir
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    segments.join("/")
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
    let path = root.join(dir);
    if !path.is_dir() {
        return Ok(names);
    }
    for entry in std::fs::read_dir(path)? {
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

/// OpenTofu's file extensions, as its `fileExt` tells them; none is a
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

fn extension(name: &str) -> Option<&'static str> {
    EXTENSIONS.into_iter().find(|e| name.ends_with(e))
}

fn is_test(ext: &str) -> bool {
    ext.contains("test")
}

/// OpenTofu's `IsIgnoredFile`: hidden files and editors' backups.
fn ignored(name: &str) -> bool {
    name.starts_with('.') || name.ends_with('~') || (name.starts_with('#') && name.ends_with('#'))
}

/// The files `tofu init` reads for `dir`, each with whether it is a test
/// file, as OpenTofu's `dirFiles` selects them: its configuration files
/// and, with `tests`, its test files and those of its `tests/`; ignored
/// names skipped, and a `.tf…` file skipped beside the `.tofu…` file of
/// the same name.
fn tofu_files(root: &Path, dir: &str, tests: bool) -> anyhow::Result<Vec<(String, bool)>> {
    let mut dirs = vec![(dir.to_owned(), false)];
    if tests {
        dirs.push((format!("{}tests", prefix(dir)), true));
    }
    let mut files = Vec::new();
    for (dir, only_tests) in dirs {
        let names = files_in(root, &dir, |n| {
            !ignored(n)
                && extension(n).is_some_and(|e| {
                    if only_tests {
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
fn is_override(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    let base = extension(name).map_or(name, |e| &name[..name.len() - e.len()]);
    base == "override" || base.ends_with("_override")
}

/// The `module` blocks of a file: top-level ones, and in a test file
/// those inside its `run` blocks.
fn read_blocks(root: &Path, file: &str, test: bool) -> anyhow::Result<Vec<Block>> {
    let text = String::from_utf8(std::fs::read(root.join(file))?)?;
    if file.ends_with(".json") {
        json_blocks(&serde_json::from_str(&text)?, test)
    } else {
        hcl_blocks(&text, test)
    }
}

/// The one `source` of a block among `sources`; two are refused, as
/// OpenTofu refuses a duplicate argument.
fn one_source(name: &str, mut sources: impl Iterator<Item = Source>) -> anyhow::Result<Source> {
    let source = sources.next().unwrap_or(Source::Missing);
    anyhow::ensure!(
        sources.next().is_none(),
        "{name} has the argument source more than once"
    );
    Ok(source)
}

fn hcl_blocks(text: &str, test: bool) -> anyhow::Result<Vec<Block>> {
    let body = hcl::parse(text)?;
    let module = |b: &hcl::Block, name: String| {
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
        })
    };
    let label = |b: &hcl::Block| b.labels.first().map(|l| l.as_str().to_owned());
    let mut blocks = Vec::new();
    for b in body.blocks() {
        match b.identifier.as_str() {
            "module" => {
                let name = format!("module \"{}\"", label(b).unwrap_or_default());
                blocks.push(module(b, name)?);
            }
            "run" if test => {
                let run = label(b).unwrap_or_default();
                for m in b
                    .body
                    .blocks()
                    .filter(|m| m.identifier.as_str() == "module")
                {
                    blocks.push(module(m, format!("the module of run \"{run}\""))?);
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
    Object(Vec<(String, Json)>),
    Array(Vec<Json>),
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
            Json::Object(members) => {
                f.write_str("{")?;
                for (i, (k, v)) in members.iter().enumerate() {
                    write!(f, "{}{}:{v}", if i > 0 { "," } else { "" }, string(k))?;
                }
                f.write_str("}")
            }
            Json::Array(items) => {
                f.write_str("[")?;
                for (i, v) in items.iter().enumerate() {
                    write!(f, "{}{v}", if i > 0 { "," } else { "" })?;
                }
                f.write_str("]")
            }
            Json::String(s) => write!(f, "{}", string(s)),
            Json::Other(v) => write!(f, "{v}"),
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
    let module = |body: &Members, name: String| {
        let sources = all(body, "source").map(|v| match v {
            Json::String(s) => Source::Plain(s.clone()),
            e => Source::Expression(e.to_string()),
        });
        Ok::<_, anyhow::Error>(Block {
            source: one_source(&name, sources)?,
            module: name,
        })
    };
    let mut blocks = Vec::new();
    for body in bodies(root, "the file")? {
        for modules in all(body, "module") {
            for labels in bodies(modules, "\"module\"")? {
                for (name, value) in labels {
                    for b in bodies(value, &format!("module \"{name}\""))? {
                        blocks.push(module(b, format!("module \"{name}\""))?);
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
                                blocks.push(module(m, name.clone())?);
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

    fn closure(files: &[(&str, &str)]) -> anyhow::Result<Closure> {
        of(tree(files).path(), "stack")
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
        let of = |call: &str| stack(files(call).path(), "infra/stack", &services);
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
        assert_eq!(stack(root.path(), "", &services).unwrap().edges.len(), 1);
        let root = tree(&[("main.tf", "module \"m\" { source = \"../svc/web/x\" }")]);
        assert!(
            format!("{:#}", stack(root.path(), "", &services).unwrap_err())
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
        let c = service(root.path(), "./deploy/app/").unwrap();
        assert_eq!(c.entry, "deploy/app");
        assert_eq!(c.directories, ["deploy/app", "deploy/shared"]);
        assert_eq!(c.files.len(), 3);
        let refused = |path: &str| format!("{:#}", service(root.path(), path).unwrap_err());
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
            assert!(
                message.ends_with(&format!("\"{source}\": remote modules (registry, git, URL) are not supported yet; use a local source (./…, ../…).")),
                "{message}"
            );
        }
        let message = one(
            "stack/a.tf.json",
            r#"[{"module": [{"x": [{"source": "git::https://e.com/m"}]}]}]"#,
        );
        assert!(
            message.starts_with(
                "stack/a.tf.json: module \"x\" has the source \"git::https://e.com/m\": remote"
            ),
            "{message}"
        );
        let message = one(
            "stack/tests/a.tftest.hcl",
            "run \"r\" {\n  module {\n    source = \"git::https://e.com/m\"\n  }\n}\n",
        );
        assert!(
            message.starts_with("stack/tests/a.tftest.hcl: the module of run \"r\" has the source"),
            "{message}"
        );
    }
}
