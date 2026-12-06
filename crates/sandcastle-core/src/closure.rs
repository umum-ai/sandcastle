//! The stack's local module closure (PRD §11.1; the overview's trust
//! section): its entry directory and every directory that a `module`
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

/// The closure of the directory `entry` of the repository checked out at
/// `root`.
pub fn of(root: &Path, entry: &str) -> anyhow::Result<Closure> {
    let entry = normalize(entry);
    let mut reached: BTreeMap<String, Option<Call>> = BTreeMap::new();
    let mut edges = BTreeSet::new();
    let mut queue = VecDeque::from([(entry.clone(), None::<Call>)]);
    reached.insert(entry.clone(), None);
    anyhow::ensure!(
        is_directory(root, &entry),
        "the stack's directory {entry} is not a directory of the repository"
    );
    while let Some((dir, by)) = queue.pop_front() {
        let mut files = configuration_files(root, &dir)?;
        if dir == entry {
            files.extend(test_files(root, &dir)?);
        }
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
                    Source::Missing if is_override(&path) => continue,
                    Source::Missing => return Err(refuse("has no source".into())),
                    Source::Expression(e) => {
                        return Err(refuse(format!(
                            "has the source {e}, an expression, not a plain string"
                        )));
                    }
                };
                if !(source.starts_with("./") || source.starts_with("../")) {
                    return Err(refuse(format!(
                        "has the source \"{source}\": remote modules (registry, git, URL) are not supported yet; only a local source (./…, ../…) is"
                    )));
                }
                let target = resolve(&dir, &source).ok_or_else(|| {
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
        bundles::walk(&root.join(dir), &prefix(dir), &mut found)?;
        files.extend(found.into_iter().map(|f| (f.path.clone(), f)));
    }
    Ok(Closure {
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

/// The regular files directly in `dir` whose names `keep` accepts, by
/// their paths in the repository, sorted.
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

/// The configuration files of `dir` as `tofu` loads them, each `false`
/// (not a test file): `.tf`, `.tofu`, `.tf.json`, `.tofu.json`, a `.tf` or
/// `.tf.json` with a `.tofu` or `.tofu.json` of the same name skipped.
fn configuration_files(root: &Path, dir: &str) -> anyhow::Result<Vec<(String, bool)>> {
    let names = files_in(root, dir, |n| {
        [".tf", ".tofu", ".tf.json", ".tofu.json"]
            .iter()
            .any(|e| n.ends_with(e))
    })?;
    let shadowed = |name: &str| {
        let tofu = if let Some(stem) = name.strip_suffix(".tf.json") {
            format!("{stem}.tofu.json")
        } else if let Some(stem) = name.strip_suffix(".tf") {
            format!("{stem}.tofu")
        } else {
            return false;
        };
        names.contains(&tofu)
    };
    Ok(names
        .iter()
        .filter(|n| !shadowed(n))
        .map(|n| (format!("{}{n}", prefix(dir)), false))
        .collect())
}

/// The test files `tofu init` reads for `dir`, in it and in its `tests/`,
/// each `true`.
fn test_files(root: &Path, dir: &str) -> anyhow::Result<Vec<(String, bool)>> {
    let test = |n: &str| {
        [
            ".tftest.hcl",
            ".tofutest.hcl",
            ".tftest.json",
            ".tofutest.json",
        ]
        .iter()
        .any(|e| n.ends_with(e))
    };
    let mut files = Vec::new();
    for dir in [dir.to_owned(), format!("{}tests", prefix(dir))] {
        let names = files_in(root, &dir, test)?;
        files.extend(names.iter().map(|n| (format!("{}{n}", prefix(&dir)), true)));
    }
    Ok(files)
}

/// `override.*` and `*_override.*`, whose blocks may lack a `source`.
fn is_override(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    let stem = name.split('.').next().unwrap_or(name);
    stem == "override" || stem.ends_with("_override")
}

/// The `module` blocks of a file: top-level ones, and in a test file
/// those inside its `run` blocks.
fn read_blocks(root: &Path, file: &str, test: bool) -> anyhow::Result<Vec<Block>> {
    let text = String::from_utf8(std::fs::read(root.join(file))?)?;
    if file.ends_with(".json") {
        let value: serde_json::Value = serde_json::from_str(&text)?;
        json_blocks(&value, test)
    } else {
        hcl_blocks(&text, test)
    }
}

fn hcl_blocks(text: &str, test: bool) -> anyhow::Result<Vec<Block>> {
    let body = hcl::parse(text)?;
    let module = |b: &hcl::Block, name: String| {
        let source = b
            .body
            .attributes()
            .find(|a| a.key.as_str() == "source")
            .map_or(Source::Missing, |a| match &a.expr {
                hcl::Expression::String(s) => Source::Plain(s.clone()),
                e => Source::Expression(e.to_string()),
            });
        Block {
            module: name,
            source,
        }
    };
    let label = |b: &hcl::Block| b.labels.first().map(|l| l.as_str().to_owned());
    let mut blocks = Vec::new();
    for b in body.blocks() {
        match b.identifier.as_str() {
            "module" => {
                let name = format!("module \"{}\"", label(b).unwrap_or_default());
                blocks.push(module(b, name));
            }
            "run" if test => {
                let run = label(b).unwrap_or_default();
                for m in b
                    .body
                    .blocks()
                    .filter(|m| m.identifier.as_str() == "module")
                {
                    blocks.push(module(m, format!("the module of run \"{run}\"")));
                }
            }
            _ => {}
        }
    }
    Ok(blocks)
}

/// HCL's JSON syntax: a body is an object or an array of objects, and so
/// is each level of a block's labels. Any other form is refused.
fn bodies<'v>(
    value: &'v serde_json::Value,
    at: &str,
) -> anyhow::Result<Vec<&'v serde_json::Map<String, serde_json::Value>>> {
    let not = || anyhow::anyhow!("{at} is not a JSON object or an array of objects: {value}");
    match value {
        serde_json::Value::Object(o) => Ok(vec![o]),
        serde_json::Value::Array(items) => items
            .iter()
            .map(|i| i.as_object().ok_or_else(not))
            .collect(),
        _ => Err(not()),
    }
}

fn json_blocks(root: &serde_json::Value, test: bool) -> anyhow::Result<Vec<Block>> {
    let module = |body: &serde_json::Map<String, serde_json::Value>, name: String| Block {
        module: name,
        source: match body.get("source") {
            None => Source::Missing,
            Some(serde_json::Value::String(s)) => Source::Plain(s.clone()),
            Some(e) => Source::Expression(e.to_string()),
        },
    };
    let mut blocks = Vec::new();
    for body in bodies(root, "the file")? {
        if let Some(modules) = body.get("module") {
            for labels in bodies(modules, "\"module\"")? {
                for (name, value) in labels {
                    for b in bodies(value, &format!("module \"{name}\""))? {
                        blocks.push(module(b, format!("module \"{name}\"")));
                    }
                }
            }
        }
        let Some(runs) = body.get("run").filter(|_| test) else {
            continue;
        };
        for labels in bodies(runs, "\"run\"")? {
            for (run, value) in labels {
                for b in bodies(value, &format!("run \"{run}\""))? {
                    let Some(modules) = b.get("module") else {
                        continue;
                    };
                    let name = format!("the module of run \"{run}\"");
                    for m in bodies(modules, &name)? {
                        blocks.push(module(m, name.clone()));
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
            ("stack/x_override.tf", "module \"b\" { version = \"1\" }"),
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
                message.contains(&format!("\"{source}\": remote modules")),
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
