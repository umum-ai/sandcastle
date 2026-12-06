//! Remote modules (PRD §11.1; milestone 23): a `module` source of GitHub
//! git form, its repository in the config's `repos` and pinned to a full
//! commit SHA, is fetched at that commit through Sandcastle's GitHub
//! client and belongs to the component that calls it: its files and commit
//! in the component's digest and approval, its copy in the bundle, which an
//! override file of Sandcastle's own points the call at when materialised.

use crate::common;

use std::sync::Arc;

use common::{APPROVER, CONFIG, FakeDocker, Harness, IacAs, TOKEN, Tree, sha};
use sandcastle_core::{
    bundles::{self, Bundle},
    process::ToolFailed,
    providers::{ApplyRequest, IacRunner},
    staging::{Approval, ResultBlock, Status},
};
use serde_json::{Value, json};

/// [`CONFIG`] listing the module repositories in `repos` too, the
/// service `web` with the module `deploy/app`.
fn config() -> String {
    CONFIG
        .replace("repos: [", "repos: [demo/modules, demo/more, ")
        .replace(
            "  web: {repo: demo/web, build:",
            "  web: {repo: demo/web, module: deploy/app, build:",
        )
}

fn harness() -> Harness {
    Harness::with_config("test", Arc::<FakeDocker>::default(), &config())
}

/// Points `branch` of `repo` at the commit `sha(seed)` with the tree
/// `files`; its SHA.
fn commit(h: &Harness, repo: &str, branch: &str, seed: &str, files: &[(&str, &str)]) -> String {
    let commit = sha(seed);
    let tree: Tree = files
        .iter()
        .map(|(p, t)| ((*p).to_owned(), ((*t).to_owned(), false)))
        .collect();
    h.github.set_commit(repo, branch, &commit, tree);
    commit
}

/// `demo/modules` at the commit `sha(seed)` on `main`: `notice` calls
/// `../shared`, each naming `text`; a README outside both.
fn modules(h: &Harness, seed: &str, text: &str) -> String {
    let notice = format!("# notice: {text}\nmodule \"shared\" {{\n  source = \"../shared\"\n}}\n");
    let shared = format!("# shared: {text}\n");
    let files = [
        ("notice/main.tf", notice.as_str()),
        ("shared/main.tf", shared.as_str()),
        ("README.md", "outside"),
    ];
    commit(h, "demo/modules", "main", seed, &files)
}

/// Points `main` of `demo/infra` at the commit `sha(seed)`: the harness's
/// stack tree with `files`. Its SHA.
fn stack(h: &Harness, seed: &str, files: &[(&str, &str)]) -> String {
    let commit = sha(seed);
    h.github.set_branch("demo/infra", "main", &commit);
    let mut tree = h.github.tree(&commit);
    for (path, text) in files {
        tree.insert((*path).into(), ((*text).into(), false));
    }
    h.github.set_commit("demo/infra", "main", &commit, tree);
    commit
}

/// The web service's tree at `sha(seed)` on `branch`, its module
/// `deploy/app` holding `main.tf` with `text`.
fn web(h: &Harness, branch: &str, seed: &str, text: &str) -> String {
    let commit = sha(seed);
    h.github.set_branch("demo/web", branch, &commit);
    let mut tree = h.github.tree(&commit);
    tree.insert("deploy/app/main.tf".into(), (text.into(), false));
    h.github.set_commit("demo/web", branch, &commit, tree);
    commit
}

fn call(name: &str, source: &str) -> String {
    format!("module \"{name}\" {{\n  source = \"{source}\"\n}}\n")
}

/// `sha` with every other hex letter upper-case.
fn mixed(sha: &str) -> String {
    let mixed = sha.chars().enumerate();
    mixed
        .map(|(i, c)| {
            if i % 2 == 0 {
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect()
}

fn remote(repo: &str, commit: &str, dir: &str) -> Value {
    let diff_url = format!("http://127.0.0.1:1/{repo}/tree/{commit}/{dir}");
    json!({"repo": repo, "commit": commit, "path": dir, "diff_url": diff_url})
}

fn approval(result: &ResultBlock) -> Approval {
    assert_eq!(result.status, Status::AwaitingApproval, "{result:?}");
    result.approval.clone().expect("an approval")
}

async fn run(h: &Harness, name: &str, overrides: Value) -> ResultBlock {
    let seq = h.create(name, overrides).await.unwrap()["seq"]
        .as_u64()
        .unwrap();
    h.run(name, seq).await
}

fn good_bundle(h: &Harness, name: &str, inc: &str) -> Bundle {
    let journal: Value =
        serde_json::from_slice(&h.store.dump()[&format!("journal/{name}")].value).unwrap();
    let digest = journal["good"].as_str().unwrap();
    serde_json::from_slice(&h.store.dump()[&bundles::bundle_key(inc, digest)].value).unwrap()
}

fn file<'b>(bundle: &'b Bundle, path: &str) -> Option<&'b str> {
    let found = bundle.files.iter().find(|f| f.path == path);
    found.map(|f| std::str::from_utf8(&f.bytes).unwrap())
}

/// Another pin on a call: a new approval, naming that commit.
async fn another_pin_is_a_new_approval(h: &Harness, infra: &str, m1: &str) {
    let m2 = sha("modules-two");
    let mut tree = h.github.tree(infra);
    tree.insert(
        "stack/short.tf".into(),
        (
            call(
                "again",
                &format!("github.com/demo/modules//notice?ref={m2}"),
            ),
            false,
        ),
    );
    h.github
        .set_commit("demo/infra", "main", &sha("infra-pin-two"), tree);
    let waiting = run(h, "third", json!({})).await;
    let components = serde_json::to_value(approval(&waiting).components).unwrap();
    assert_eq!(
        components[0]["remote_modules"],
        json!([
            remote("demo/modules", m1, "notice"),
            remote("demo/modules", m1, "shared"),
            remote("demo/modules", &m2, "notice"),
            remote("demo/modules", &m2, "shared")
        ])
    );
}

/// The stack calls one remote module in each source form, one pin written
/// in mixed case: it waits with them listed on MCP and REST, goes on after
/// approval, applies the pinned copy (the override merged, nothing
/// downloaded), and keeps the pin when the remote branch moves.
#[tokio::test]
async fn a_pinned_remote_module_of_the_stack_is_approved_with_it_and_bundled() {
    let h = harness();
    web(&h, "main", "web-main", "# web\n");
    let m1 = modules(&h, "modules-one", "one");
    let infra = stack(
        &h,
        "infra-remote",
        &[
            (
                "stack/remote.tf",
                &call(
                    "notice",
                    &format!(
                        "git::https://github.com/demo/modules.git//notice?ref={}",
                        mixed(&m1)
                    ),
                ),
            ),
            (
                "stack/short.tf",
                &call(
                    "again",
                    &format!("github.com/demo/modules//notice?ref={m1}"),
                ),
            ),
        ],
    );
    let result = run(&h, "demo", json!({})).await;
    let asked = approval(&result);
    let components = serde_json::to_value(&asked.components).unwrap();
    assert_eq!(components[0]["repo"], "demo/infra");
    assert_eq!(
        components[0]["remote_modules"],
        json!([
            remote("demo/modules", &m1, "notice"),
            remote("demo/modules", &m1, "shared")
        ])
    );
    // fetched once, by the verified SHA; nothing built
    let fetches = h.github.fetches.lock().unwrap().clone();
    assert!(
        fetches.contains(&("demo/modules".into(), m1.clone())),
        "{fetches:?}"
    );
    assert!(h.builder.builds.lock().unwrap().is_empty());
    // MCP's get_staging and REST's GET show the same approval
    let request = axum::http::Request::get("/v1/stagings/demo")
        .header("authorization", format!("Bearer {}", *TOKEN))
        .body(axum::body::Body::empty())
        .unwrap();
    let (_, rest) = h.send(request).await;
    let rest: Value = serde_json::from_str(&rest).unwrap();
    assert_eq!(rest, h.get("demo").await.unwrap());
    assert_eq!(rest["approval"]["components"], components);

    let (status, answer) = h.approve_as(APPROVER, &asked.id).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["components"], components);
    let ready = h.run("demo", 1).await;
    assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
    // the apply loaded the copies through Sandcastle's override file
    let applied = h.iac.applies.lock().unwrap()[0].clone();
    let copy = format!("../sandcastle-remote/demo/modules/{m1}");
    let notice = &applied.modules[&format!("{copy}/notice")];
    assert_eq!(
        notice["main.tf"],
        h.github.tree(&m1)["notice/main.tf"].0.as_bytes()
    );
    assert!(applied.modules.contains_key(&format!("{copy}/shared")));
    let ours = &applied.files["sandcastle_override.tf.json"].0;
    let ours: Value = serde_json::from_slice(ours).unwrap();
    assert_eq!(
        ours,
        json!({"module": {
            "again": {"source": format!("{copy}/notice")},
            "notice": {"source": format!("{copy}/notice")},
        }})
    );
    // the stored bundle: the remote files as fetched, no override file
    let bundle = good_bundle(&h, "demo", "demo-1");
    let at = format!("sandcastle-remote/demo/modules/{m1}");
    assert_eq!(
        file(&bundle, &format!("{at}/shared/main.tf")),
        Some("# shared: one\n")
    );
    assert!(file(&bundle, &format!("{at}/README.md")).is_none());
    assert!(
        bundle
            .files
            .iter()
            .all(|f| !f.path.ends_with("_override.tf.json")),
        "{:?}",
        bundle.files
    );

    // the remote branch moves: the pin holds, no approval
    modules(&h, "modules-two", "two");
    let other = run(&h, "other", json!({})).await;
    assert_eq!(other.status, Status::Ready, "{:?}", other.error);
    assert_eq!(other.approval, None);
    let bundle = good_bundle(&h, "other", "other-1");
    assert_eq!(
        file(&bundle, &format!("{at}/shared/main.tf")),
        Some("# shared: one\n")
    );
    another_pin_is_a_new_approval(&h, &infra, &m1).await;
}

/// A service's module calls a remote module (shorthand form), which calls
/// another remote module: both followed under the same rules, listed with
/// the service's component, bundled and pointed at their copies from the
/// real directories behind the `svc/web` link.
#[tokio::test]
async fn a_service_module_and_a_remote_module_call_remote_modules_too() {
    let h = harness();
    let inner = commit(
        &h,
        "demo/more",
        "main",
        "more-one",
        &[("inner/main.tf", "# inner\n")],
    );
    let outer_call = call(
        "inner",
        &format!("git::https://github.com/demo/more//inner?ref={inner}"),
    );
    let outer = commit(
        &h,
        "demo/modules",
        "main",
        "modules-outer",
        &[("outer/main.tf", &outer_call)],
    );
    // the service's call in HCL's JSON syntax, `module` and its block as
    // arrays of objects
    let source = format!("github.com/demo/modules.git//outer?ref={outer}");
    let web_commit = web(&h, "main", "web-remote", "# web\n");
    let mut tree = h.github.tree(&web_commit);
    let json_call = json!({"module": [{"outer": [{"source": source}]}]});
    tree.insert(
        "deploy/app/main.tf.json".into(),
        (json_call.to_string(), false),
    );
    h.github.set_commit("demo/web", "main", &web_commit, tree);
    let infra = stack(
        &h,
        "infra-calls",
        &[("stack/svc.tf", &call("web", "../svc/web"))],
    );
    h.trust_stack(&infra);
    let waiting = run(&h, "demo", json!({})).await;
    let components = serde_json::to_value(approval(&waiting).components).unwrap();
    // the service alone is pending, both remote modules under it
    assert_eq!(components.as_array().unwrap().len(), 1, "{components}");
    assert_eq!(components[0]["repo"], "demo/web");
    assert_eq!(
        components[0]["remote_modules"],
        json!([
            remote("demo/modules", &outer, "outer"),
            remote("demo/more", &inner, "inner")
        ])
    );
    let ready = approved_seq(&h, waiting).await;
    assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
    let applied = h.iac.applies.lock().unwrap()[0].clone();
    assert!(
        applied
            .modules
            .contains_key(&format!("../sandcastle-remote/demo/more/{inner}/inner")),
        "{:?}",
        applied.modules.keys()
    );
    let bundle = good_bundle(&h, "demo", "demo-1");
    assert_eq!(
        bundle.overrides["sandcastle-modules/web/deploy/app"]["outer"],
        format!("sandcastle-remote/demo/modules/{outer}/outer")
    );
    assert_eq!(
        bundle.overrides[&format!("sandcastle-remote/demo/modules/{outer}/outer")]["inner"],
        format!("sandcastle-remote/demo/more/{inner}/inner")
    );

    // the IaC double's init: without the overrides, the remote sources stay
    // and tofu with no network fails
    let dir = tempfile::tempdir().unwrap();
    let bare = Bundle {
        overrides: std::collections::BTreeMap::default(),
        ..bundle
    };
    let request = ApplyRequest {
        binary: h.shipped().display().to_string(),
        iac: "tofu".into(),
        work: dir.path().into(),
        dir: bare.materialise(dir.path()).unwrap(),
        inputs: bare.inputs.clone(),
        env: bare.env.clone(),
    };
    let iac = IacAs { iac: h.iac.clone() };
    let error = iac.apply(&request).await.unwrap_err();
    let failed = error
        .downcast_ref::<ToolFailed>()
        .expect("a tool's failure");
    assert_eq!(failed.message, "tofu init failed");
    assert!(failed.output.contains(&source), "{}", failed.output);
}

async fn approved_seq(h: &Harness, waiting: ResultBlock) -> ResultBlock {
    let (status, answer) = h.approve_as(APPROVER, &approval(&waiting).id).await;
    assert_eq!(status, 200, "{answer}");
    h.run(&waiting.name, waiting.seq).await
}

/// After an approval, the bytes of one reached remote file changed at the
/// same pin (the double serving other content under it) make the next
/// create wait on an approval of another id; a file outside the reached
/// directories changes nothing.
#[tokio::test]
async fn a_remote_files_bytes_are_in_the_callers_digest() {
    let h = harness();
    web(&h, "main", "web-main", "# web\n");
    let m1 = modules(&h, "modules-one", "one");
    stack(
        &h,
        "infra-remote",
        &[(
            "stack/remote.tf",
            &call(
                "notice",
                &format!("github.com/demo/modules//notice?ref={m1}"),
            ),
        )],
    );
    let first = run(&h, "demo", json!({})).await;
    let first_id = approval(&first).id;
    assert_eq!(approved_seq(&h, first).await.status, Status::Ready);
    // outside the reached directories: still trusted
    let mut tree = h.github.tree(&m1);
    tree.insert("README.md".into(), ("changed".into(), false));
    h.github
        .set_commit("demo/modules", "main", &m1, tree.clone());
    assert_eq!(run(&h, "outside", json!({})).await.status, Status::Ready);
    // one reached file's bytes: another approval
    tree.insert("shared/main.tf".into(), ("# shared: other\n".into(), false));
    h.github.set_commit("demo/modules", "main", &m1, tree);
    let again = run(&h, "again", json!({})).await;
    assert_ne!(approval(&again).id, first_id);
}

async fn refused(h: &Harness, overrides: Value) -> String {
    let result = run(h, "demo", overrides).await;
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.unwrap();
    assert_eq!(error.step, "trust");
    assert!(h.builder.builds.lock().unwrap().is_empty());
    assert!(h.iac.applies.lock().unwrap().is_empty());
    error.message
}

const ACCEPTED: &str = "only a local source (./…, ../…) or a GitHub git source pinned to a full commit SHA is accepted: git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>";
const NOT_PINNED: &str = "its ref must be a full commit SHA (?ref=<40 hex digits> and no other parameter), not a branch, a tag or a short SHA";

/// The sources `trust` refuses, each with why (what follows the source).
fn refused_sources(m1: &str, named: &str, unknown: &str) -> Vec<(String, String)> {
    vec![
        ("hashicorp/consul/aws".into(), format!(": {ACCEPTED}")),
        (
            format!("git::https://gitlab.com/demo/modules.git//notice?ref={m1}"),
            format!(": {ACCEPTED}"),
        ),
        (
            format!("github.com/demo/unlisted//notice?ref={m1}"),
            ": the repository demo/unlisted is not in repos, so no module is fetched from it"
                .into(),
        ),
        (
            "github.com/demo/modules//notice".into(),
            format!(": {NOT_PINNED}"),
        ),
        (
            "github.com/demo/modules//notice?ref=main".into(),
            format!(": {NOT_PINNED}"),
        ),
        (
            "git::https://github.com/demo/modules.git//notice?ref=v1".into(),
            format!(": {NOT_PINNED}"),
        ),
        (
            format!("github.com/demo/modules//notice?ref={}", &m1[..7]),
            format!(": {NOT_PINNED}"),
        ),
        (
            format!("github.com/demo/modules//notice?ref={named}"),
            format!(": the commit {named} does not exist in demo/modules"),
        ),
        (
            format!("github.com/demo/modules//notice?ref={unknown}"),
            format!(": the commit {unknown} does not exist in demo/modules"),
        ),
        (
            format!("github.com/demo/modules//../out?ref={m1}"),
            ": its directory \"../out\" leaves the repository demo/modules".into(),
        ),
        (
            format!("github.com/demo/modules//nowhere?ref={m1}"),
            format!(": its directory \"nowhere\" names no directory of demo/modules at {m1}"),
        ),
    ]
}

/// Each refusal of a remote source fails at `trust`, naming the file, the
/// block and the source as written.
#[tokio::test]
async fn each_remote_source_that_cannot_be_approved_fails_at_trust() {
    let h = harness();
    let m1 = modules(&h, "modules-one", "one");
    let escape = call("out", "../../outside");
    commit(
        &h,
        "demo/modules",
        "escape",
        "modules-escape",
        &[("escape/main.tf", &escape)],
    );
    let m_escape = sha("modules-escape");
    // a branch named with 40 hex digits, at another commit
    let named = "abcdef0123456789abcdef0123456789abcdef01";
    h.github
        .set_commit("demo/modules", named, &m1, h.github.tree(&m1));
    let unknown = "0000000000000000000000000000000000000bad";
    let cases = refused_sources(&m1, named, unknown);
    for (i, (source, why)) in cases.into_iter().enumerate() {
        stack(
            &h,
            &format!("infra-refused-{i}"),
            &[("stack/x.tf", &call("x", &source))],
        );
        let message = refused(&h, json!({})).await;
        assert_eq!(
            message,
            format!("stack/x.tf: module \"x\" has the source \"{source}\"{why}"),
            "case {i}"
        );
    }
    // nothing asked of the unlisted repository
    let resolves = h.github.resolves.lock().unwrap().clone();
    assert!(
        resolves.iter().all(|(r, _)| r != "demo/unlisted"),
        "{resolves:?}"
    );
    let fetches = h.github.fetches.lock().unwrap().clone();
    assert!(
        fetches.iter().all(|(r, _)| r != "demo/unlisted"),
        "{fetches:?}"
    );

    // a local call leaving the remote repository names the call that reached it
    let source = format!("github.com/demo/modules//escape?ref={m_escape}");
    stack(&h, "infra-escape", &[("stack/x.tf", &call("x", &source))]);
    assert_eq!(
        refused(&h, json!({})).await,
        format!(
            "escape/main.tf of demo/modules (reached by module \"x\" in stack/x.tf, source \"{source}\"): module \"out\" has the source \"../../outside\", which leaves the repository"
        )
    );
    // a test file's run block: downloaded by tofu init, never redirected
    let pinned = format!("github.com/demo/modules//notice?ref={m1}");
    let run_block = format!("run \"r\" {{\n  module {{\n    source = \"{pinned}\"\n  }}\n}}\n");
    stack(
        &h,
        "infra-test-file",
        &[("stack/tests/a.tftest.hcl", &run_block)],
    );
    assert_eq!(
        refused(&h, json!({})).await,
        format!(
            "stack/tests/a.tftest.hcl: the module of run \"r\" has the source \"{pinned}\": a test file's module must be local (./…, ../…)"
        )
    );
}

/// A service module's refusal names the service and its repository first.
#[tokio::test]
async fn a_service_modules_remote_source_refused_names_the_service() {
    let h = harness();
    web(
        &h,
        "main",
        "web-tag",
        &call("r", "github.com/demo/modules//page?ref=v1"),
    );
    stack(
        &h,
        "infra-calls",
        &[("stack/svc.tf", &call("web", "../svc/web"))],
    );
    assert_eq!(
        refused(&h, json!({})).await,
        format!(
            "the service web (demo/web): deploy/app/main.tf: module \"r\" has the source \"github.com/demo/modules//page?ref=v1\": {NOT_PINNED}"
        )
    );
}

/// Every declared source of a block is in the closure; the one `OpenTofu`
/// takes (the last override file's by name, else the primary file's) is
/// pointed at its copy when remote, by an override file of Sandcastle's
/// own that sorts after the adopter's and overwrites none of them.
#[tokio::test]
async fn an_override_files_source_is_the_effective_one_and_the_bundle_follows_it() {
    let h = harness();
    web(&h, "main", "web-main", "# web\n");
    let m1 = modules(&h, "modules-one", "one");
    let pinned = format!("github.com/demo/modules//notice?ref={m1}");
    let copy = format!("../sandcastle-remote/demo/modules/{m1}/notice");
    let ready = async |name: &str| {
        let waiting = run(&h, name, json!({})).await;
        let components = serde_json::to_value(approval(&waiting).components).unwrap();
        assert_eq!(
            components[0]["remote_modules"],
            json!([
                remote("demo/modules", &m1, "notice"),
                remote("demo/modules", &m1, "shared")
            ])
        );
        let ready = approved_seq(&h, waiting).await;
        assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
        let applies = h.iac.applies.lock().unwrap().clone();
        applies.last().unwrap().clone()
    };

    // a remote override over a local primary: the copy is effective; the
    // name after the adopter's last override file is a directory of theirs
    let adopters = call("x", &pinned);
    let occupied = "z_override_sandcastle_override.tf.json/README.md";
    stack(
        &h,
        "infra-remote-override",
        &[
            ("stack/x.tf", &call("x", "../modules/web")),
            ("stack/z_override.tf", &adopters),
            (&format!("stack/{occupied}"), "a directory's file"),
        ],
    );
    let applied = ready("over").await;
    assert_eq!(applied.files["z_override.tf"].0, adopters.as_bytes());
    // the directory stays the adopter's, its file approved and bundled
    let (dir, _) = occupied.split_once('/').unwrap();
    assert!(
        !applied.files.contains_key(dir),
        "{:?}",
        applied.files.keys()
    );
    let bundle = good_bundle(&h, "over", "over-1");
    let theirs = file(&bundle, &format!("stack/{occupied}"));
    assert_eq!(theirs, Some("a directory's file"));
    let ours = &applied.files["z_override_sandcastle_override_sandcastle_override.tf.json"].0;
    let ours: Value = serde_json::from_slice(ours).unwrap();
    assert_eq!(ours, json!({"module": {"x": {"source": copy}}}));
    assert!(
        applied.modules.contains_key(&copy),
        "{:?}",
        applied.modules.keys()
    );

    // a local override over a remote primary: the remote module is still
    // approved and bundled, and the local override is what loads
    let local = call("x", "../modules/web");
    stack(
        &h,
        "infra-local-override",
        &[
            ("stack/x.tf", &call("x", &pinned)),
            ("stack/x_override.tf", &local),
        ],
    );
    let applied = ready("under").await;
    assert_eq!(applied.files["x_override.tf"].0, local.as_bytes());
    assert!(
        !applied.modules.contains_key(&copy),
        "{:?}",
        applied.modules.keys()
    );
    assert!(
        applied
            .files
            .keys()
            .all(|f| !f.contains("sandcastle_override")),
        "{:?}",
        applied.files.keys()
    );
    let bundle = good_bundle(&h, "under", "under-1");
    let at = format!("sandcastle-remote/demo/modules/{m1}/notice/main.tf");
    assert!(file(&bundle, &at).is_some(), "{:?}", bundle.files);
}
