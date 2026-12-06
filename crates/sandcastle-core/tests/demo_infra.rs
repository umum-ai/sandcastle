//! The stand's stack repository, `demo/repos/demo/infra`: each ref's tree
//! read by the product's closure and digest, as a create's trust check
//! reads it (no tofu). Each ref shows one case of the stand's walk
//! (demo/README.md).

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use sandcastle_core::{
    closure::{self, Closure},
    trust,
};

fn infra(r: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../demo/repos/demo/infra")
        .join(r)
}

fn closure_of(r: &str) -> anyhow::Result<Closure> {
    // the stack calls the web service's own module: `web` has one
    closure::stack(&infra(r), "stack", &BTreeMap::from([("web".into(), true)]))
}

fn digest(r: &str) -> String {
    trust::digest(trust::STACK, &closure_of(r).unwrap())
}

/// Every file of a ref's tree, by its path in the repository.
fn files(r: &str) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let name = path.strip_prefix(root).unwrap().display().to_string();
                out.insert(name, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(&infra(r), &infra(r), &mut out);
    out
}

/// The paths whose files differ between two refs (added, removed or
/// changed).
fn differ(a: &str, b: &str) -> Vec<String> {
    let (a, b) = (files(a), files(b));
    let paths: BTreeSet<_> = a.keys().chain(b.keys()).collect();
    paths
        .into_iter()
        .filter(|p| a.get(*p) != b.get(*p))
        .cloned()
        .collect()
}

const REFS: [&str; 7] = [
    "main",
    "stack-comment",
    "module-change",
    "outside-change",
    "remote-module",
    "escaping-module",
    "read-outside",
];

#[test]
fn every_ref_of_the_stack_repository_shows_its_case() {
    let mut refs: Vec<_> = std::fs::read_dir(infra(""))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    refs.sort();
    let mut expected = REFS.to_vec();
    expected.sort();
    assert_eq!(refs, expected);

    // main: the stack and its module outside it, and nothing else
    let main = closure_of("main").unwrap();
    assert_eq!(main.directories, ["modules/notice", "stack"]);
    let paths: Vec<_> = main.files.iter().map(|f| f.path.as_str()).collect();
    assert!(files("main").contains_key("README.md"));
    assert!(!paths.contains(&"README.md"), "{paths:?}");
    assert!(paths.contains(&"stack/.terraform.lock.hcl"), "{paths:?}");
    assert!(paths.contains(&"modules/notice/main.tf"), "{paths:?}");
    // the web service's module is a call to the service, not a directory
    assert!(
        main.edges
            .contains(&("stack".into(), "../svc/web".into(), "service:web".into())),
        "{:?}",
        main.edges
    );

    // stack-comment: a comment of the stack's directory
    assert_eq!(differ("main", "stack-comment"), ["stack/main.tf"]);
    assert_ne!(digest("stack-comment"), digest("main"));
    // module-change: only under the module's directory, another digest
    let changed = differ("main", "module-change");
    assert!(!changed.is_empty());
    assert!(
        changed.iter().all(|p| p.starts_with("modules/notice/")),
        "{changed:?}"
    );
    assert_ne!(digest("module-change"), digest("main"));
    // outside-change: only outside the closure, main's digest
    let changed = differ("main", "outside-change");
    assert!(!changed.is_empty());
    let inside = |p: &String| {
        main.directories
            .iter()
            .any(|d| p.starts_with(&format!("{d}/")))
    };
    assert!(!changed.iter().any(inside), "{changed:?}");
    assert_eq!(digest("outside-change"), digest("main"));

    // the refs that cannot be approved, naming the file and the source
    let refused = |r: &str| format!("{:#}", closure_of(r).unwrap_err());
    let remote = refused("remote-module");
    assert!(
        remote.starts_with(
            "stack/remote.tf: module \"remote\" has the source \"git::https://github.com/demo/modules.git//notice?ref=v1\": remote modules"
        ),
        "{remote}"
    );
    assert!(remote.contains("not supported yet"), "{remote}");
    let escaping = refused("escaping-module");
    assert_eq!(
        escaping,
        "stack/escaping.tf: module \"escaping\" has the source \"../../outside\", which leaves the repository"
    );

    // read-outside: the file it reads is in its tree, not in its closure
    let closure = closure_of("read-outside").unwrap();
    let all = files("read-outside");
    let mut reads = Vec::new();
    for (path, text) in all.iter().filter(|(p, _)| p.starts_with("stack/")) {
        let text = String::from_utf8_lossy(text);
        for read in text
            .split("file(\"")
            .skip(1)
            .filter_map(|t| t.split('"').next())
        {
            reads.push((path.clone(), read.to_owned()));
        }
    }
    assert_eq!(
        reads,
        [("stack/readme.tf".to_owned(), "../README.md".to_owned())]
    );
    assert!(all.contains_key("README.md"));
    assert!(closure.files.iter().all(|f| f.path != "README.md"));
    assert_ne!(digest("read-outside"), digest("main"));
}

/// The provider addresses a directory's `.tf` files declare in
/// `required_providers`, and whether it has a `docker_*` resource.
fn providers(dir: &Path) -> (BTreeSet<String>, bool) {
    let (mut declared, mut docker) = (BTreeSet::new(), false);
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "tf") {
            continue;
        }
        let body = hcl::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for block in body.blocks() {
            match block.identifier.as_str() {
                "terraform" => {
                    let required = block
                        .body
                        .blocks()
                        .filter(|b| b.identifier.as_str() == "required_providers");
                    for attribute in required.flat_map(|b| b.body.attributes()) {
                        let hcl::Expression::Object(object) = &attribute.expr else {
                            panic!("{path:?}: {attribute:?}");
                        };
                        for (key, value) in object {
                            if key.to_string().trim_matches('"') == "source" {
                                let hcl::Expression::String(source) = value else {
                                    panic!("{path:?}: {value:?}");
                                };
                                declared.insert(format!("registry.opentofu.org/{source}"));
                            }
                        }
                    }
                }
                "resource" => {
                    let kind = block.labels.first().map(|l| l.as_str().to_owned());
                    docker |= kind.is_some_and(|k| k.starts_with("docker_"));
                }
                _ => {}
            }
        }
    }
    (declared, docker)
}

/// In every ref, the stack's lock file pins every provider a directory of
/// the closure requires, and each directory with a Docker resource declares
/// the Docker provider itself.
#[test]
fn every_closure_directory_uses_only_providers_the_stacks_lock_file_pins() {
    for r in REFS {
        let lock = std::fs::read_to_string(infra(r).join("stack/.terraform.lock.hcl")).unwrap();
        let lock = hcl::parse(&lock).unwrap();
        let pinned: BTreeSet<String> = lock
            .blocks()
            .filter(|b| b.identifier.as_str() == "provider")
            .map(|b| b.labels[0].as_str().to_owned())
            .collect();
        // a ref refused at trust has no closure: its directories as main's
        let directories = match closure_of(r) {
            Ok(c) => c.directories,
            Err(_) => closure_of("main").unwrap().directories,
        };
        for dir in directories {
            let (declared, docker) = providers(&infra(r).join(&dir));
            assert!(
                declared.is_subset(&pinned),
                "{r}/{dir}: {declared:?} {pinned:?}"
            );
            if docker {
                assert!(
                    declared.contains("registry.opentofu.org/kreuzwerker/docker"),
                    "{r}/{dir}"
                );
            }
        }
    }
}
