//! The stand's stack repository, `demo/repos/demo/infra`: each ref's tree
//! read by the product's closure and digest, as a create's trust check
//! reads it on the stand (the stand's config, each ref's tree and the
//! remote modules of `demo/modules` as the fake GitHub serves them, at its
//! SHAs; no tofu). Each ref shows one case of the stand's walk
//! (demo/README.md), with the outcome it states.

use crate::common;
use crate::handler;
use crate::stand;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use sandcastle_core::{
    closure::Closure,
    config::Config,
    staging::{Approval, ResultBlock, Status},
    trust,
};
use serde_json::json;

use handler::{FAKE, approve_variant, as_approver, create, refused, stack_change, stand_harness};

fn closure_of(r: &str) -> anyhow::Result<Closure> {
    stand::stack(&stand::config(), &stand::Fake::load(), r)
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

const REFS: [&str; 13] = [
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
    "tf-module",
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
    expected.sort_unstable();
    assert_eq!(refs, expected);

    let main = main_is_the_stack_and_its_module();
    stack_comment_and_module_change_differ_where_they_say();
    outside_change_keeps_the_digest(&main);
    let config = stand::config();
    remote_modules_are_pinned_by_commit(&config);
    tf_module_follows_the_binary(&config);
    remote_unlisted_is_not_in_repos(&config);
    refused_refs_say_why();
    read_outside_is_in_the_tree_not_the_closure();
}

/// `main`: the stack and its module outside it, and nothing else.
fn main_is_the_stack_and_its_module() -> Closure {
    let main = closure_of("main").unwrap();
    assert_eq!(main.directories, ["modules/notice", "stack"]);
    assert_eq!(main.remotes, [] as [sandcastle_core::closure::Remote; 0]);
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
    main
}

/// `stack-comment` and `module-change`: where each differs from `main`.
fn stack_comment_and_module_change_differ_where_they_say() {
    // stack-comment: a comment of the stack's directory
    assert_eq!(differ("main", "stack-comment"), ["stack/main.tf"]);
    assert_ne!(digest("stack-comment"), digest("main"));
    // module-change: only under the module's directory, another digest
    let changed = differ("main", "module-change");
    assert_ne!(changed, [] as [String; 0]);
    assert!(
        changed.iter().all(|p| p.starts_with("modules/notice/")),
        "{changed:?}"
    );
    assert_ne!(digest("module-change"), digest("main"));
}

/// `outside-change`: only outside `main`'s closure, `main`'s digest.
fn outside_change_keeps_the_digest(main: &Closure) {
    let changed = differ("main", "outside-change");
    assert_ne!(changed, [] as [String; 0]);
    let inside = |p: &String| {
        main.directories
            .iter()
            .any(|d| p.starts_with(&format!("{d}/")))
    };
    assert!(!changed.iter().any(inside), "{changed:?}");
    assert_eq!(digest("outside-change"), digest("main"));
}

/// The remote module, pinned: each ref a digest of its own.
fn remote_modules_are_pinned_by_commit(config: &Config) {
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
}

/// `tf-module`: a module call only Terraform reads.
fn tf_module_follows_the_binary(config: &Config) {
    let terraform = Config::from_yaml(&stand::variant("terraform")).unwrap();
    let (tofu, tf) = (config, &terraform);
    let fake = stand::Fake::load();
    let of = |c: &sandcastle_core::config::Config, r: &str| stand::stack(c, &fake, r).unwrap();
    let paths = |c: &Closure| -> Vec<String> { c.files.iter().map(|f| f.path.clone()).collect() };
    assert_eq!(differ("main", "tf-module").len(), 3);
    let (under_tofu, under_terraform) = (of(tofu, "tf-module"), of(tf, "tf-module"));
    assert_eq!(under_tofu.directories, ["modules/notice", "stack"]);
    let has = |c: &Closure, p: &str| paths(c).iter().any(|f| f == p);
    assert!(has(&under_tofu, "stack/calls.tf") && has(&under_tofu, "stack/calls.tofu"));
    assert!(!has(&under_tofu, "modules/tf-only/main.tf"));
    assert_eq!(
        under_terraform.directories,
        ["modules/notice", "modules/tf-only", "stack"]
    );
    assert!(has(&under_terraform, "stack/calls.tf"));
    assert!(has(&under_terraform, "modules/tf-only/main.tf"));
    assert!(
        paths(&under_terraform)
            .iter()
            .all(|f| Path::new(f).extension().is_none_or(|e| e != "tofu"))
    );
    let digest_of = |c: &Closure| trust::digest(trust::STACK, c);
    assert_ne!(digest_of(&under_tofu), digest_of(&under_terraform));
    assert_eq!(digest_of(&of(tofu, "main")), digest_of(&of(tf, "main")));
}

/// The unlisted ref's repository is not in repos.
fn remote_unlisted_is_not_in_repos(config: &Config) {
    let unlisted = String::from_utf8(files("remote-unlisted")["stack/remote.tf"].clone()).unwrap();
    assert!(
        unlisted.contains("github.com/demo/unlisted//"),
        "{unlisted}"
    );
    assert!(!config.repos.contains(&"demo/unlisted".to_owned()));
}

/// The refs that cannot be approved, with the messages a create gets.
fn refused_refs_say_why() {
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
}

/// `read-outside`: the file it reads is in its tree, not in its closure.
fn read_outside_is_in_the_tree_not_the_closure() {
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

/// The provider sources (`kreuzwerker/docker`) a directory's `.tf` files
/// declare in `required_providers`, and whether it has a `docker_*` resource.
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
                            panic!("{}: {attribute:?}", path.display());
                        };
                        for (key, value) in object {
                            if key.to_string().trim_matches('"') == "source" {
                                let hcl::Expression::String(source) = value else {
                                    panic!("{}: {value:?}", path.display());
                                };
                                declared.insert(source.clone());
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
/// the closure (`OpenTofu`'s and Terraform's) requires, under `OpenTofu`'s registry and under Terraform's
/// (one version, one constraints and one set of hashes each), and each directory with a Docker resource declares
/// the Docker provider itself.
#[test]
fn every_closure_directory_uses_only_providers_the_stacks_lock_file_pins() {
    let fake = stand::Fake::load();
    for r in REFS {
        let lock =
            std::fs::read_to_string(fake.tree("demo/infra", r).join("stack/.terraform.lock.hcl"))
                .unwrap();
        let lock = hcl::parse(&lock).unwrap();
        let locked: BTreeMap<String, String> = lock
            .blocks()
            .filter(|b| b.identifier.as_str() == "provider")
            .map(|b| {
                (
                    b.labels[0].as_str().to_owned(),
                    hcl::to_string(&b.body).unwrap(),
                )
            })
            .collect();
        // both registries' blocks of one provider say the same
        let mut pinned = BTreeSet::new();
        for (address, body) in &locked {
            let Some(source) = address.strip_prefix("registry.opentofu.org/") else {
                continue;
            };
            let terraform = format!("registry.terraform.io/{source}");
            assert_eq!(locked.get(&terraform), Some(body), "{r}: {address}");
            pinned.insert(source.to_owned());
        }
        assert_eq!(locked.len(), 2 * pinned.len(), "{r}: {locked:?}");
        // under each binary's selection: a ref refused at trust has no
        // closure, its directories as main's; a remote module's in its
        // repository at the pinned commit
        let root = fake.tree("demo/infra", r);
        let mut directories: Vec<PathBuf> = Vec::new();
        for c in stand::configs() {
            let closure = stand::stack(&c, &fake, r)
                .unwrap_or_else(|_| stand::stack(&c, &fake, "main").unwrap());
            directories.extend(closure.directories.iter().map(|d| root.join(d)));
            for remote in &closure.remotes {
                let root = fake.tree(&remote.repo, &remote.sha);
                directories.extend(remote.directories.iter().map(|d| root.join(d)));
            }
        }
        for dir in directories {
            let (declared, docker) = providers(&dir);
            assert!(
                declared.is_subset(&pinned),
                "{r}: {dir:?}: {declared:?} {pinned:?}"
            );
            if docker {
                assert!(declared.contains("kreuzwerker/docker"), "{r}: {dir:?}");
            }
        }
    }
}

const INFRA: &str = "## The stack: `demo/infra`";
const WEB: &str = "## The service module: `demo/web`";

/// The stand's refs as a create meets them: the config `stack_control`
/// writes and every ref's tree and SHA as the fake GitHub serves them, on
/// the real handler and converge (no tofu, no stand). Each pinned ref
/// waits for an approval listing its `demo/modules` commit under the
/// stack's component; each refusing ref of `demo/infra` and of `demo/web`
/// fails at `trust` with exactly the message demo/README.md states for it.
#[tokio::test]
async fn each_stand_ref_creates_as_demo_readme_states() {
    let h = stand_harness(&stand::yaml());
    let web = h.settings.github.web.clone().unwrap();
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

/// A create of the staging `walk` that waits for an approval: approved by
/// the stand's approver, the same seq runs again to its end. The id it
/// waited on and that end.
async fn approved(h: &common::Harness, overrides: serde_json::Value) -> (Approval, ResultBlock) {
    let waiting = create(h, overrides).await;
    assert_eq!(waiting.status, Status::AwaitingApproval, "{waiting:?}");
    let approval = waiting.approval.unwrap();
    let (status, body) = h.approve_as(common::APPROVER, &approval.id).await;
    assert_eq!(status, 200, "{body}");
    (approval, h.run("walk", waiting.seq).await)
}

/// Every other fixed ref of the stand, created as `demo-agent` on the real
/// handler and converge with the stand's config (builds, applies and probes
/// the harness's doubles; the module refs of `demo/modules` are those the
/// pinned stack refs above reach): the stack's refs that wait do so on
/// ids of their own and, approved, reach the end the doubles give (ready;
/// `read-outside` fails at apply, as demo/README.md states);
/// `outside-change` needs no approval once `main` is approved; web's
/// `module-change` waits on the service's component alone; every ref of
/// web, hello and site resolves to the fake's SHA and passes trust.
#[tokio::test]
async fn each_other_stand_ref_creates_on_the_handler_and_converge() {
    let h = stand_harness(&stand::yaml());
    let mut ids = BTreeSet::new();
    for r in ["main", "stack-comment", "module-change", "read-outside"] {
        stack_change(&h, r);
        let (approval, result) = approved(&h, json!({})).await;
        assert!(ids.insert(approval.id), "{r}: the id of another ref");
        match r {
            "read-outside" => {
                let error = result.error.unwrap();
                assert_eq!(error.step, "apply", "{r}");
                assert!(
                    error
                        .excerpt
                        .contains(r#"no file exists at "../README.md""#),
                    "{r}: {}",
                    error.excerpt
                );
            }
            _ => assert_eq!(result.status, Status::Ready, "{r}: {result:?}"),
        }
    }
    stack_change(&h, "module-change");
    let waiting = create(&h, json!({})).await;
    assert_eq!(waiting.status, Status::Ready, "approved: {waiting:?}");
    stack_change(&h, "outside-change");
    let result = create(&h, json!({})).await;
    assert_eq!(result.status, Status::Ready, "{result:?}");
    assert_eq!(result.approval, None);

    stack_change(&h, "main");
    let (approval, result) = approved(&h, json!({"web": "module-change"})).await;
    assert_eq!(result.status, Status::Ready, "{result:?}");
    let components = &approval.components;
    assert_eq!(components.len(), 1, "{components:?}");
    let commit = FAKE.sha("demo/web", "module-change");
    assert_eq!(
        (components[0].repo.as_str(), components[0].path.as_str()),
        ("demo/web", "deploy")
    );
    assert!(
        components[0].directories[0].diff_url.contains(&commit),
        "{components:?}"
    );
    let mut cases = vec![];
    for (svc, repo) in [
        ("web", "demo/web"),
        ("hello", "demo/hello"),
        ("site", "demo/site"),
    ] {
        for r in stand::refs(repo) {
            let refused =
                svc == "web" && ["remote-module", "escaping-module"].contains(&r.as_str());
            if !refused {
                cases.push((svc, repo, r));
            }
        }
    }
    for (svc, repo, r) in cases {
        let result = create(&h, json!({svc: r})).await;
        assert_eq!(result.status, Status::Ready, "{svc}={r}: {result:?}");
        assert_eq!(result.approval, None, "{svc}={r}");
        let pinned = &result.composition[svc];
        assert_eq!(
            (pinned.requested.as_str(), pinned.sha.clone()),
            (r.as_str(), FAKE.sha(repo, &r))
        );
    }
}

/// The control repository's `no-approver` (the approver out of `allow`),
/// approved by the approver through `POST /v1/config/{id}` on the real
/// handler: from the next call the approver still approves what a staging
/// of demo-agent waits on (the same seq then runs to ready) and still sees
/// the configs, and is refused every staging operation as an account
/// outside `allow` is: REST's create with 401 `unauthorized`, MCP's with
/// its 401 challenge.
#[tokio::test]
async fn under_no_approver_the_approver_approves_a_waiting_change_and_creates_nothing() {
    let h = stand_harness(&stand::yaml());
    approve_variant(&h, "no-approver").await;
    let waiting = create(&h, json!({})).await;
    assert_eq!(waiting.status, Status::AwaitingApproval, "{waiting:?}");
    let id = waiting.approval.unwrap().id;
    let (status, body) = h.approve_as(common::APPROVER, &id).await;
    assert_eq!(status, 200, "{body}");
    let result = h.run("walk", waiting.seq).await;
    assert_eq!(result.status, Status::Ready, "{result:?}");
    let (status, configs) = as_approver(&h, "GET", "/v1/config").await;
    assert_eq!(
        (status, &configs["pending"]),
        (200, &json!(null)),
        "{configs}"
    );

    let (status, refused) = as_approver(&h, "POST", "/v1/stagings").await;
    assert_eq!(status, 401, "{refused}");
    assert_eq!(refused["code"], "unauthorized", "{refused}");
    let token = common::token_for(common::KEY, common::APPROVER, common::BASE, 4_000_000_000);
    let params = json!({"name": "create_staging", "arguments": {"name": "mine"}});
    let request = common::mcp(Some(&token), "tools/call", params);
    let (status, body) = h.send(request).await;
    assert_eq!(status, 401, "{body}");
    assert!(h.get("mine").await.is_err(), "nothing was created");
}

/// The control repository's `low-stagings` (`limits.stagings` 1), approved
/// by the approver on the real handler: with one live staging, the next
/// create of another name is refused `staging_limit`, naming the limit.
#[tokio::test]
async fn under_low_stagings_the_next_create_beyond_the_limit_is_refused() {
    let h = stand_harness(&stand::yaml());
    approve_variant(&h, "low-stagings").await;
    let first = create(&h, json!({})).await;
    assert_eq!(first.status, Status::AwaitingApproval, "{first:?}");
    let refused = h.create("second", json!({})).await.unwrap_err();
    assert!(refused.starts_with("staging_limit: "), "{refused}");
    assert!(refused.contains("limits.stagings) is 1"), "{refused}");
}
