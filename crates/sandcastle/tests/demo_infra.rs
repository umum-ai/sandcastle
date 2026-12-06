//! The stand's stack repository, `demo/repos/demo/infra`: each ref's tree
//! read by the product's closure and digest, as a create's trust check
//! reads it on the stand (the stand's config, each ref's tree and the
//! remote modules of `demo/modules` as the fake GitHub serves them, at its
//! SHAs; no tofu). Each ref shows one case of the stand's walk
//! (demo/README.md), with the outcome it states.

#[path = "../../sandcastle-server/tests/common/mod.rs"]
mod common;
mod stand;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

use common::{Harness, Tree};
use sandcastle_core::{
    closure::Closure,
    staging::{ResultBlock, Status},
    trust,
};
use serde_json::{Value, json};

static FAKE: LazyLock<Fake> = LazyLock::new(Fake::load);
use stand::Fake;

fn closure_of(r: &str) -> anyhow::Result<Closure> {
    stand::stack(&stand::config(), &FAKE, r)
}

fn digest(r: &str) -> String {
    trust::digest(trust::STACK, &closure_of(r).unwrap())
}

/// Every file of a ref's tree as the fake serves it, by its path in the
/// repository.
fn files(r: &str) -> BTreeMap<String, Vec<u8>> {
    FAKE.files("demo/infra", r)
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

const REFS: [&str; 12] = [
    "main",
    "stack-comment",
    "module-change",
    "outside-change",
    "remote-module",
    "escaping-module",
    "read-outside",
    "remote-pinned",
    "remote-pin-change",
    "remote-unlisted",
    "remote-registry",
    "remote-other-host",
];

/// The refs the trust check refuses.
const REFUSED: [&str; 5] = [
    "remote-module",
    "escaping-module",
    "remote-unlisted",
    "remote-registry",
    "remote-other-host",
];

#[test]
fn every_ref_of_the_stack_repository_shows_its_case() {
    let mut refs = stand::refs("demo/infra");
    refs.sort();
    let mut expected = REFS.to_vec();
    expected.sort();
    assert_eq!(refs, expected);

    // main: the stack and its module outside it, and nothing else
    let main = closure_of("main").unwrap();
    assert_eq!(main.directories, ["modules/notice", "stack"]);
    assert!(main.remotes.is_empty());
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

    // the remote module, pinned: demo/modules' banner at the fake's commit
    // of its main, then of banner-change, called from modules/notice; each
    // a digest of its own, so each create waits for an approval of it
    let config = stand::config();
    assert!(config.repos.contains(&"demo/modules".to_owned()));
    for (r, at) in [
        ("remote-pinned", "main"),
        ("remote-pin-change", "banner-change"),
    ] {
        // the ref holds only the files it changes; the fake serves the rest
        assert!(stand::refs("demo/infra").contains(&r.to_owned()));
        let closure = closure_of(r).unwrap();
        let remote = &closure.remotes[..];
        assert_eq!(remote.len(), 1, "{r}");
        assert_eq!(remote[0].repo, "demo/modules");
        assert_eq!(remote[0].sha, FAKE.sha("demo/modules", at), "{r}");
        assert_eq!(remote[0].directories, ["banner"]);
        let paths: Vec<_> = remote[0].files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["banner/main.tf"], "{r}");
        let call = &closure.calls[..];
        assert_eq!(call.len(), 1, "{r}");
        assert_eq!(
            (call[0].from.dir.as_str(), call[0].block.as_str()),
            ("modules/notice", "banner")
        );
        assert_ne!(digest(r), digest("main"), "{r}");
    }
    assert_ne!(digest("remote-pinned"), digest("remote-pin-change"));
    assert_eq!(
        differ("remote-pinned", "remote-pin-change"),
        ["modules/notice/banner.tf"]
    );
    // the unlisted ref's repository is not in repos
    let unlisted = String::from_utf8(files("remote-unlisted")["stack/remote.tf"].clone()).unwrap();
    assert!(
        unlisted.contains("github.com/demo/unlisted//"),
        "{unlisted}"
    );
    assert!(!config.repos.contains(&"demo/unlisted".to_owned()));

    // the refs that cannot be approved (their messages as a create gets
    // them: each_stand_ref_creates_as_demo_readme_states)
    for r in REFUSED {
        assert!(closure_of(r).is_err(), "{r}");
    }
    let refused = |r: &str| format!("{:#}", closure_of(r).unwrap_err());
    assert!(
        refused("remote-module").starts_with(
            "stack/remote.tf: module \"remote\" has the source \"git::https://github.com/demo/modules.git//notice?ref=v1\": its ref must be a full commit SHA"
        )
    );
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

/// Every SHA a ref of the stack pins (`?ref=<40 hex>`) is the fake
/// GitHub's own SHA of a ref of `demo/modules`.
#[test]
fn every_pinned_sha_is_a_commit_of_the_module_repository() {
    let commits: BTreeSet<_> = stand::refs("demo/modules")
        .iter()
        .map(|r| FAKE.sha("demo/modules", r))
        .collect();
    let mut pinned = 0;
    for r in REFS {
        for (path, text) in files(r) {
            let text = String::from_utf8_lossy(&text);
            for sha in text
                .split("?ref=")
                .skip(1)
                .map(|t| t.split('"').next().unwrap())
                .filter(|sha| sha.len() == 40)
            {
                pinned += 1;
                assert!(commits.contains(sha), "{r}/{path}: {sha}");
            }
        }
    }
    assert!(pinned >= 4, "{pinned}");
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
        let lock =
            std::fs::read_to_string(FAKE.tree("demo/infra", r).join("stack/.terraform.lock.hcl"))
                .unwrap();
        let lock = hcl::parse(&lock).unwrap();
        let pinned: BTreeSet<String> = lock
            .blocks()
            .filter(|b| b.identifier.as_str() == "provider")
            .map(|b| b.labels[0].as_str().to_owned())
            .collect();
        // a ref refused at trust has no closure: its directories as main's;
        // a remote module's in its repository at the pinned commit
        let closure = closure_of(r).unwrap_or_else(|_| closure_of("main").unwrap());
        let root = FAKE.tree("demo/infra", r);
        let mut directories: Vec<PathBuf> =
            closure.directories.iter().map(|d| root.join(d)).collect();
        for remote in &closure.remotes {
            let root = FAKE.tree(&remote.repo, &remote.sha);
            directories.extend(remote.directories.iter().map(|d| root.join(d)));
        }
        for dir in directories {
            let (declared, docker) = providers(&dir);
            assert!(
                declared.is_subset(&pinned),
                "{r}: {dir:?}: {declared:?} {pinned:?}"
            );
            if docker {
                assert!(
                    declared.contains("registry.opentofu.org/kreuzwerker/docker"),
                    "{r}: {dir:?}"
                );
            }
        }
    }
}

const INFRA: &str = "## The stack: `demo/infra`";
const WEB: &str = "## The service module: `demo/web`";

/// The tree of the ref `r` of `repo` as the fake serves it, in the form of
/// the harness's GitHub double.
fn tree(repo: &str, r: &str) -> Tree {
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    let files = FAKE.files(repo, r).into_iter();
    files.map(|(p, b)| (p, (text(b), false))).collect()
}

/// The harness on the config `stack_config` writes (its address and
/// accounts the harness's, the rest the stand's: `repos`, the stack, the
/// services, GitHub's web address), its GitHub double serving every ref of
/// `demo/repos` at the fake's own SHA, and `web`'s module at `main`
/// trusted.
fn stand_harness() -> Harness {
    let yaml = stand::yaml();
    let mut replaced = 0;
    let lines = yaml.lines().map(|line| {
        if line.starts_with("public_url:") {
            replaced += 1;
            format!("public_url: \"{}/\"", common::BASE)
        } else if line.starts_with("allow:") {
            replaced += 1;
            format!("allow: [demo-agent, {}]", common::APPROVER)
        } else {
            line.to_owned()
        }
    });
    let yaml = lines.collect::<Vec<_>>().join("\n");
    assert_eq!(replaced, 2, "{yaml}");
    let h = Harness::with_config("test", Arc::default(), &yaml);
    let owners = Path::new(stand::ROOT).join("demo/repos/demo");
    for entry in std::fs::read_dir(owners).unwrap() {
        let repo = format!("demo/{}", entry.unwrap().file_name().to_str().unwrap());
        for r in stand::refs(&repo) {
            let sha = FAKE.sha(&repo, &r);
            h.github.set_commit(&repo, &r, &sha, tree(&repo, &r));
        }
    }
    h.trust_service("web", &FAKE.sha("demo/web", "main"));
    h
}

/// The default branch of the stack's repository moved to its ref `r`, as
/// `SANDCASTLE_STACK_CHANGE` moves it on the stand.
fn stack_change(h: &Harness, r: &str) {
    let sha = FAKE.sha("demo/infra", r);
    h.github
        .set_commit("demo/infra", "main", &sha, tree("demo/infra", r));
}

/// A create (or update) of the staging `walk` over MCP, its execution run
/// to its end.
async fn create(h: &Harness, overrides: Value) -> ResultBlock {
    let created = h.create("walk", overrides).await.unwrap();
    h.run("walk", created["seq"].as_u64().unwrap()).await
}

async fn refused(h: &Harness, overrides: Value) -> String {
    let result = create(h, overrides).await;
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.unwrap();
    assert_eq!(error.step, "trust", "{}", error.message);
    error.message
}

/// The stand's refs as a create meets them: the config `stack_config`
/// writes and every ref's tree and SHA as the fake GitHub serves them, on
/// the real handler and converge (no tofu, no stand). Each pinned ref
/// waits for an approval listing its `demo/modules` commit under the
/// stack's component; each refusing ref of `demo/infra` and of `demo/web`
/// fails at `trust` with exactly the message demo/README.md states for it.
#[tokio::test]
async fn each_stand_ref_creates_as_demo_readme_states() {
    let h = stand_harness();
    let web = h.config.github.web.clone().unwrap();
    let mut ids = BTreeSet::new();
    for (r, at) in [
        ("remote-pinned", "main"),
        ("remote-pin-change", "banner-change"),
    ] {
        stack_change(&h, r);
        let result = create(&h, json!({})).await;
        assert_eq!(result.status, Status::AwaitingApproval, "{r}: {result:?}");
        let approval = result.approval.unwrap();
        ids.insert(approval.id);
        let components = serde_json::to_value(&approval.components).unwrap();
        let commit = FAKE.sha("demo/modules", at);
        assert_eq!(components.as_array().unwrap().len(), 1, "{r}: {components}");
        assert_eq!(components[0]["repo"], "demo/infra", "{r}");
        let link = format!("{web}/demo/modules/tree/{commit}/banner");
        assert_eq!(
            components[0]["remote_modules"],
            json!([{"repo": "demo/modules", "commit": commit, "path": "banner", "diff_url": link}]),
            "{r}"
        );
    }
    assert_eq!(ids.len(), 2);

    for r in REFUSED {
        stack_change(&h, r);
        let message = refused(&h, json!({})).await;
        assert_eq!(message, stand::trust_message(INFRA, r), "{r}");
    }
    let asked = h.github.resolves.lock().unwrap().clone();
    let fetched = h.github.fetches.lock().unwrap().clone();
    let unlisted = |(repo, _): &(String, String)| repo == "demo/unlisted";
    assert!(!asked.iter().any(unlisted), "{asked:?}");
    assert!(!fetched.iter().any(unlisted), "{fetched:?}");

    // web's refusing refs, on the stack's main
    stack_change(&h, "main");
    for r in ["remote-module", "escaping-module"] {
        let message = refused(&h, json!({"web": r})).await;
        assert_eq!(message, stand::trust_message(WEB, r), "web={r}");
        assert!(
            message.starts_with("the service web (demo/web): "),
            "{message}"
        );
    }
}
