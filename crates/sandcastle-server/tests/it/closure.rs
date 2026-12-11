//! The stack's local module closure (PRD §11.1, §9.4): the stack's
//! component is its entry directory with every directory its local module
//! calls reach, transitively; its digest covers their files and the calls;
//! a change outside it leaves the stack trusted; a closure that cannot be
//! approved fails the seq at the step `trust`; a bundle holds exactly the
//! closure's files, and an apply reading a file outside it fails.

use crate::common;

use common::{APPROVER, Harness, TOKEN, Tree, block, sha};
use sandcastle_core::{
    bundles::{self, Bundle},
    staging::{ResultBlock, Status},
};
use serde_json::{Value, json};

impl Harness {
    /// Trusts the stack content of the commit `sha` of `demo/infra`, as an
    /// approval of it would, its directories left unrecorded (here, not in
    /// `common`: the CLI's tests share that and approve for real).
    pub fn trust_stack(&self, sha: &str) {
        common::trust_stack(
            &*self.store,
            &self.github,
            &self.settings,
            &self.config,
            sha,
        );
    }
}

/// The stack's root module, calling the module `app` beside it.
const ROOT: &str = "# the stack\nmodule \"app\" {\n  source = \"../app\"\n}\n";
/// `app`, calling `leaf` relative to itself, in JSON.
const APP: &str = r#"{"module": {"leaf": {"source": "./leaf"}}}"#;

/// A stack repository: `stack` calls the sibling `app` (from `main.tf`),
/// which calls `app/leaf` (from a `.tofu.json`); `docs/notes.md` is outside
/// the closure. `leaf` is the leaf module's text.
fn tree(leaf: &str) -> Tree {
    let file = |text: &str| (text.to_owned(), false);
    Tree::from([
        ("stack/main.tf".into(), file(ROOT)),
        ("stack/.terraform.lock.hcl".into(), file("# lock\n")),
        ("app/main.tofu.json".into(), file(APP)),
        ("app/leaf/main.tf".into(), file(&format!("# leaf {leaf}\n"))),
        ("docs/notes.md".into(), file("outside the closure\n")),
    ])
}

/// Points `demo/infra`'s `main` at the commit `sha(seed)` with `tree`.
fn commit(h: &Harness, seed: &str, tree: Tree) -> String {
    let commit = sha(seed);
    h.github.set_commit("demo/infra", "main", &commit, tree);
    commit
}

/// Creates (or updates) `name` over MCP and runs the seq to its end.
async fn converge(h: &Harness, name: &str) -> ResultBlock {
    let seq = h.create(name, json!({})).await.unwrap()["seq"]
        .as_u64()
        .unwrap();
    h.run(name, seq).await
}

fn journal(h: &Harness, name: &str) -> Value {
    let record = &h.store.dump()[&format!("journal/{name}")];
    serde_json::from_slice(&record.value).unwrap()
}

fn good_bundle(h: &Harness, name: &str, inc: &str) -> (String, Bundle) {
    let digest = journal(h, name)["good"].as_str().unwrap().to_owned();
    let record = &h.store.dump()[&bundles::bundle_key(inc, &digest)];
    (digest, serde_json::from_slice(&record.value).unwrap())
}

/// A REST GET with the harness's token: the answer's JSON.
async fn rest(h: &Harness, path: &str) -> Value {
    let request = axum::http::Request::get(path)
        .header("authorization", format!("Bearer {}", *TOKEN))
        .body(axum::body::Body::empty())
        .unwrap();
    let (status, body) = h.send(request).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn a_change_to_a_leaf_module_waits_naming_every_directory_and_the_bundle_holds_the_closure() {
    let h = Harness::new();
    let one = commit(&h, "infra-one", tree("one"));
    h.trust_stack(&one);
    assert_eq!(converge(&h, "demo").await.status, Status::Ready);

    // only the leaf changes: the update waits on the whole closure
    let two = commit(&h, "infra-two", tree("two"));
    let result = converge(&h, "demo").await;
    assert_eq!((result.seq, result.status), (2, Status::AwaitingApproval));
    let approval = result.approval.clone().unwrap();
    let link = format!("http://127.0.0.1:1/demo/infra/compare/main...{two}");
    let component = json!({
        "repo": "demo/infra",
        "path": "stack",
        "directories": [
            {"path": "app", "diff_url": link},
            {"path": "app/leaf", "diff_url": link},
            {"path": "stack", "diff_url": link},
        ],
    });
    let mcp = h.get("demo").await.unwrap();
    assert_eq!(mcp["approval"]["components"], json!([component]));
    assert_eq!(rest(&h, "/v1/stagings/demo").await, mcp);
    let listed = rest(&h, "/v1/stagings").await;
    assert_eq!(listed["stagings"][0]["approval"], mcp["approval"]);

    let (status, approved) = h.approve_as(APPROVER, &approval.id).await;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(approved["components"], json!([component]));
    assert_eq!(approved["restarted"], json!([{"name": "demo", "seq": 2}]));
    let result = h.run("demo", 2).await;
    assert_eq!((result.seq, result.status), (2, Status::Ready));
    // the apply ran in the entry directory, its modules beside it as tofu
    // init loads them, the leaf the changed one
    let applied = h.iac.applies.lock().unwrap().last().unwrap().clone();
    assert!(applied.request.dir.ends_with("stack"));
    let leaf = &applied.modules["../app/leaf"]["main.tf"];
    assert_eq!(leaf, b"# leaf two\n");
    assert!(applied.modules.contains_key("../app"));

    // the stored bundle: exactly the closure's files at their paths
    let (digest, stored) = good_bundle(&h, "demo", "demo-1");
    let paths: Vec<_> = stored.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "app/leaf/main.tf",
            "app/main.tofu.json",
            "stack/.terraform.lock.hcl",
            "stack/main.tf"
        ]
    );
    assert_eq!(stored.path, "stack");

    // the branch gone, the destroy runs from that bundle
    h.github.remove_branch("demo/infra", "main");
    let fetches = h.github.fetches.lock().unwrap().len();
    let destroyed = h.destroyed("demo").await;
    assert_eq!(destroyed.status, Status::Destroyed, "{:?}", destroyed.error);
    assert_eq!(h.github.fetches.lock().unwrap().len(), fetches);
    let logs = h.logs("demo", 3).await.unwrap();
    let ran: Vec<_> = logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "destroy_bundle")
        .map(|e| e["bundle"].clone())
        .collect();
    assert_eq!(ran, [json!(digest)]);
}

#[tokio::test]
async fn what_is_outside_the_closure_leaves_it_trusted_and_a_calls_source_counts() {
    let h = Harness::new();
    let base = tree("one");
    h.trust_stack(&commit(&h, "infra-base", base.clone()));
    assert_eq!(converge(&h, "demo").await.status, Status::Ready);

    // a file outside the closure changed: no approval
    let mut outside = base.clone();
    outside.insert("docs/notes.md".into(), ("changed\n".into(), false));
    outside.insert("other/main.tf".into(), ("# not called\n".into(), false));
    commit(&h, "infra-outside", outside);
    let result = converge(&h, "demo").await;
    assert_eq!((result.status, result.approval), (Status::Ready, None));

    // the same directory called by another source as written: untrusted
    let mut source = base.clone();
    let moved = ROOT.replace("\"../app\"", "\"./../app\"");
    source.insert("stack/main.tf".into(), (moved, false));
    commit(&h, "infra-source", source);
    let result = converge(&h, "demo").await;
    assert_eq!(result.status, Status::AwaitingApproval);

    // a directory called only from a main.tf that main.tofu shadows is not
    // in the closure; an override block without `source` is accepted
    let mut shadowed = base.clone();
    let shadow = "module \"gone\" {\n  source = \"../shadowed\"\n}\n";
    shadowed.insert("stack/calls.tf".into(), (shadow.into(), false));
    shadowed.insert(
        "stack/calls.tofu".into(),
        ("# shadows calls.tf\n".into(), false),
    );
    shadowed.insert("shadowed/main.tf".into(), ("# one\n".into(), false));
    // (a dotted name: OpenTofu strips the whole extension, then `_override`)
    let over = "module \"app\" {\n  count = 1\n}\n";
    shadowed.insert("stack/team.prod_override.tf".into(), (over.into(), false));
    let trusted = commit(&h, "infra-shadowed", shadowed.clone());
    h.trust_stack(&trusted);
    let result = converge(&h, "demo").await;
    assert_eq!(
        (result.status, result.approval),
        (Status::Ready, None),
        "{:?}",
        result.error
    );
    let (_, stored) = good_bundle(&h, "demo", "demo-1");
    assert!(
        stored
            .files
            .iter()
            .all(|f| !f.path.starts_with("shadowed/"))
    );
    shadowed.insert("shadowed/main.tf".into(), ("# two\n".into(), false));
    commit(&h, "infra-shadowed-two", shadowed);
    let result = converge(&h, "demo").await;
    assert_eq!((result.status, result.approval), (Status::Ready, None));
}

#[tokio::test]
async fn a_closure_that_cannot_be_approved_fails_at_trust_naming_the_file_and_the_source() {
    let h = Harness::new();
    let file = |text: &str| (text.to_owned(), false);
    let call = |source: &str| format!("module \"x\" {{\n  source = \"{source}\"\n}}\n");
    let with = |extra: &[(&str, String)]| {
        let mut tree = tree("one");
        for (path, text) in extra {
            tree.insert((*path).into(), file(text));
        }
        tree
    };
    let reached = "(reached by module \"app\" in stack/main.tf, source \"../app\")";
    let cases: Vec<(Tree, Vec<String>)> = vec![
        (
            with(&[("stack/x.tf", call("../../outside"))]),
            vec!["stack/x.tf".into(), "\"../../outside\", which leaves the repository".into()],
        ),
        (
            with(&[("stack/x.tf", call("../none"))]),
            vec!["stack/x.tf".into(), "\"../none\", which names no directory".into()],
        ),
        (
            with(&[("stack/x.tf", "module \"x\" {".into())]),
            vec!["stack/x.tf cannot be read as OpenTofu: ".into()],
        ),
        (
            with(&[("stack/x.tf.json", "42".into())]),
            vec!["stack/x.tf.json cannot be read as OpenTofu: the file is not a JSON object".into()],
        ),
        (
            with(&[("app/leaf/main.tf", "module {".into())]),
            vec![
                "app/leaf/main.tf (reached by module \"leaf\" in app/main.tofu.json, source \"./leaf\") cannot be read as OpenTofu: "
                    .into(),
            ],
        ),
        (
            with(&[("app/main.tofu.json", "{".into())]),
            vec![format!("app/main.tofu.json {reached} cannot be read as OpenTofu: ")],
        ),
        (
            with(&[("stack/x.tf", "module \"x\" {}\n".into())]),
            vec!["stack/x.tf: module \"x\" has no source".into()],
        ),
        (
            with(&[("stack/x.tf", "module \"x\" {\n  source = var.where\n}\n".into())]),
            vec!["stack/x.tf: module \"x\" has the source var.where, an expression".into()],
        ),
        (
            with(&[("stack/x.tf.json", r#"{"module": {"x": {"source": "../${var.where}"}}}"#.into())]),
            vec!["stack/x.tf.json: module \"x\" has the source \"../${var.where}\", a template".into()],
        ),
        (
            with(&[("stack/x.tf", call("hashicorp/consul/aws"))]),
            vec!["stack/x.tf: module \"x\" has the source \"hashicorp/consul/aws\": only a local source (./…, ../…) or a GitHub git source pinned to a full commit SHA is accepted".into()],
        ),
        (
            with(&[("stack/x.tf", call("git::https://example.com/m.git"))]),
            vec!["stack/x.tf: module \"x\" has the source \"git::https://example.com/m.git\": only a local source".into()],
        ),
        (
            with(&[("stack/x.tf", call("https://example.com/m.zip"))]),
            vec!["\"https://example.com/m.zip\": only a local source (./…, ../…) or a GitHub git source pinned to a full commit SHA is accepted: git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>".into()],
        ),
        (
            with(&[("stack/x.tf.json", r#"[{"module": [{"x": [{"source": "hashicorp/consul/aws"}]}]}]"#.into())]),
            vec!["stack/x.tf.json: module \"x\" has the source \"hashicorp/consul/aws\": only".into()],
        ),
        (
            with(&[("app/main.tofu.json", r#"[{"module": [{"y": {"source": "git::https://example.com/m.git"}}]}]"#.into())]),
            vec![format!("app/main.tofu.json {reached}: module \"y\" has the source \"git::https://example.com/m.git\": only")],
        ),
        (
            with(&[(
                "stack/tests/main.tftest.hcl",
                "run \"plan\" {\n  module {\n    source = \"git::https://example.com/m.git\"\n  }\n}\n".into(),
            )]),
            vec!["stack/tests/main.tftest.hcl: the module of run \"plan\" has the source \"git::https://example.com/m.git\": a test file's module must be local (./…, ../…)".into()],
        ),
    ];
    for (i, (tree, says)) in cases.into_iter().enumerate() {
        commit(&h, &format!("infra-refused-{i}"), tree);
        let result = converge(&h, "demo").await;
        assert_eq!(result.status, Status::Failed, "case {i}: {result:?}");
        assert_eq!(result.approval, None);
        let error = result.error.unwrap();
        assert_eq!(error.step, "trust", "case {i}");
        for said in says {
            assert!(error.message.contains(&said), "case {i}: {}", error.message);
        }
        // the block over REST says the same
        let rest = rest(&h, "/v1/stagings/demo").await;
        assert_eq!(block(rest).error.unwrap().message, error.message);
    }
    // nothing was built or applied
    assert!(h.builder.builds.lock().unwrap().is_empty());
    assert!(h.iac.applies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_stack_reading_a_file_outside_its_closure_fails_at_the_apply() {
    let h = Harness::new();
    let reads = |path: &str| {
        let mut tree = tree("one");
        let text = format!("{ROOT}locals {{\n  notes = file(\"{path}\")\n}}\n");
        tree.insert("stack/main.tf".into(), (text, false));
        tree.insert("stack/notes.md".into(), ("inside\n".into(), false));
        tree
    };
    // a file inside the closure is there
    h.trust_stack(&commit(&h, "infra-inside", reads("./notes.md")));
    assert_eq!(converge(&h, "demo").await.status, Status::Ready);
    // one outside it is not, though the repository holds it
    let outside = commit(&h, "infra-outside", reads("../docs/notes.md"));
    assert!(h.github.tree(&outside).contains_key("docs/notes.md"));
    h.trust_stack(&outside);
    let result = converge(&h, "demo").await;
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.unwrap();
    assert_eq!(error.step, "apply");
    let says = "no file exists at \"../docs/notes.md\"";
    assert!(error.excerpt.contains(says), "{error:?}");
}

/// [`common::CONFIG`] naming Terraform `1.17.3`, published under the
/// instance's Terraform source.
fn terraform(h: &Harness) -> String {
    let source = h.settings.terraform_releases.clone();
    let exe = common::exe_of("terraform", "1.17.3", "release");
    h.releases
        .publish_of("terraform", &source, "1.17.3", &exe, None);
    common::CONFIG.replace(
        "stack: {repo",
        "iac: {binary: terraform, version: 1.17.3}\nstack: {repo",
    )
}

/// One checkout read by each binary: `stack/calls.tf` calls `../only-tf`,
/// which its counterpart `stack/calls.tofu` does not, and the two declare
/// different things; `app` calls `./leaf` from `main.tofu.json`, and
/// `stack/both.tf` calls `../tofu-only`, which holds only a `.tofu` file.
/// `OpenTofu`'s closure is today's; Terraform's reads the `.tf` files, so its
/// approval (another id, after the binary switch) names `only-tf` and not
/// `app/leaf`, and its bundle holds no `.tofu` file (`app/leaf`'s files lie
/// under `app`, as every file under a reached directory does) and keeps
/// `tofu-only` as an empty directory.
#[tokio::test]
async fn the_files_approved_bundled_and_run_are_those_the_configs_binary_reads() {
    let h = Harness::new();
    let file = |text: &str| (text.to_owned(), false);
    let mut fixture = tree("one");
    let only_tf = "variable \"tf\" {}\nmodule \"only_tf\" {\n  source = \"../only-tf\"\n}\n";
    fixture.insert("stack/calls.tf".into(), file(only_tf));
    fixture.insert("stack/calls.tofu".into(), file("variable \"tofu\" {}\n"));
    fixture.insert(
        "only-tf/main.tf".into(),
        file("# called by calls.tf only\n"),
    );
    let both = "module \"tofu_only\" {\n  source = \"../tofu-only\"\n}\n";
    fixture.insert("stack/both.tf".into(), file(both));
    fixture.insert("tofu-only/main.tofu".into(), file("# OpenTofu's only\n"));
    let commit = commit(&h, "infra-fixture", fixture);
    let approved = async |name: &str| {
        let waiting = converge(&h, name).await;
        assert_eq!(
            waiting.status,
            Status::AwaitingApproval,
            "{:?}",
            waiting.error
        );
        let approval = waiting.approval.unwrap();
        let (status, answer) = h.approve_as(APPROVER, &approval.id).await;
        assert_eq!(status, 200, "{answer}");
        let result = h.run(name, waiting.seq).await;
        assert_eq!(result.status, Status::Ready, "{:?}", result.error);
        let dirs = &answer["components"][0]["directories"];
        let dirs: Vec<_> = dirs
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["path"].clone())
            .collect();
        (approval.id, dirs)
    };
    let paths = |name: &str, inc: &str| {
        let (_, stored) = good_bundle(&h, name, inc);
        let paths: Vec<_> = stored.files.iter().map(|f| f.path.clone()).collect();
        (paths, stored.empty)
    };

    let (tofu_id, dirs) = approved("tofu").await;
    let dirs_of = |paths: &[&str]| paths.iter().map(|p| json!(p)).collect::<Vec<_>>();
    assert_eq!(dirs, dirs_of(&["app", "app/leaf", "stack", "tofu-only"]));
    let (files, empty) = paths("tofu", "tofu-1");
    assert_eq!(
        files,
        [
            "app/leaf/main.tf",
            "app/main.tofu.json",
            "stack/.terraform.lock.hcl",
            "stack/both.tf",
            "stack/calls.tf",
            "stack/calls.tofu",
            "stack/main.tf",
            "tofu-only/main.tofu",
        ]
    );
    assert_eq!(empty, [] as [String; 0]);

    h.reconfigure(&terraform(&h));
    let (terraform_id, dirs) = approved("tf").await;
    assert_ne!(terraform_id, tofu_id);
    assert_eq!(dirs, dirs_of(&["app", "only-tf", "stack", "tofu-only"]));
    let (files, empty) = paths("tf", "tf-1");
    assert_eq!(
        files,
        [
            "app/leaf/main.tf",
            "only-tf/main.tf",
            "stack/.terraform.lock.hcl",
            "stack/both.tf",
            "stack/calls.tf",
            "stack/main.tf",
        ]
    );
    assert_eq!(empty, ["tofu-only"]);
    let applied = h.iac.applies.lock().unwrap().last().unwrap().clone();
    assert_eq!(applied.binary, "terraform");
    assert!(applied.modules["../tofu-only"].is_empty());
    assert!(applied.modules.contains_key("../only-tf"));
    assert!(!applied.modules.contains_key("../app/leaf"));
    assert!(!applied.files.contains_key("calls.tofu"));
    // one commit, read by both
    assert_eq!(h.github.branch("demo/infra", "main"), commit);
}
