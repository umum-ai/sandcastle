//! Directories approved before (PRD §6.5, `docs/trust.md`): an approval
//! records each directory of the whole closure at the commit approved; a
//! pending approval lists only those whose content differs from that
//! record, linked `compare/<approved>...<pending>`, and is shown again
//! against the records a later approval wrote.

use super::*;

use common::{APPROVER, Tree};
use serde_json::json;

const WEB: &str = "http://127.0.0.1:1/demo/infra/compare/";

/// Points `demo/infra`'s `main` at the commit `sha(seed)`: the stack
/// calling the nested module `./modules/run` and the sibling
/// `../modules/web`, each file holding its text. Its SHA.
fn infra(h: &Harness, seed: &str, stack: &str, run: &str, web: &str) -> String {
    let commit = sha(seed);
    let file = |text: &str| (text.to_owned(), false);
    let calls = "module \"run\" {\n  source = \"./modules/run\"\n}\nmodule \"web\" {\n  source = \"../modules/web\"\n}\n";
    let tree = Tree::from([
        ("stack/main.tf".into(), file(&format!("# {stack}\n{calls}"))),
        (
            "stack/modules/run/main.tf".into(),
            file(&format!("# {run}\n")),
        ),
        ("modules/web/main.tf".into(), file(&format!("# {web}\n"))),
        ("README.md".into(), file(seed)),
    ]);
    h.github.set_commit("demo/infra", "main", &commit, tree);
    commit
}

/// Creates `name` over MCP and runs it: the approval it waits on.
async fn waiting(h: &Harness, name: &str) -> Value {
    let created = h.create(name, json!({})).await.unwrap();
    let result = h.run(name, created["seq"].as_u64().unwrap()).await;
    assert_eq!(result.status, Status::AwaitingApproval, "{result:?}");
    h.get(name).await.unwrap()["approval"].clone()
}

/// Approves what `name` waits on and runs it to `ready`.
async fn approve(h: &Harness, name: &str, approval: &Value) {
    let id = approval["id"].as_str().unwrap();
    let (status, answer) = h.approve_as(APPROVER, id).await;
    assert_eq!(status, 200, "{answer}");
    let seq = answer["restarted"][0]["seq"].as_u64().unwrap();
    assert_eq!(h.run(name, seq).await.status, Status::Ready);
}

fn link(path: &str, base: &str, commit: &str) -> (String, String) {
    (path.into(), format!("{WEB}{base}...{commit}"))
}

/// What REST answers of `name`'s approval.
async fn rest(h: &Harness, name: &str) -> Value {
    let request = axum::http::Request::get(format!("/v1/stagings/{name}"))
        .header("authorization", format!("Bearer {}", *TOKEN))
        .body(axum::body::Body::empty())
        .unwrap();
    let (status, body) = h.send(request).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["approval"].clone()
}

/// The approval the reply to comment `id` on issue 1 shows.
fn replied(h: &Harness, id: &str) -> Value {
    let all = h.comments.on("demo/hello", 1);
    let reply = all.iter().find(|c| c.body.ends_with(&marker(id)));
    let reply = reply.expect("a reply");
    let (_, block) = reply.body.split_once("```yaml\n").unwrap();
    let block: Value = serde_yaml::from_str(block.split_once("```").unwrap().0).unwrap();
    block["approval"].clone()
}

/// Only a local module of the stack changed since its approval: the module
/// is listed and the stack is not, nested in the stack's directory or
/// beside it, linked from the commit approved; MCP, REST and the reply by
/// comment show the same.
#[tokio::test]
async fn a_changed_module_alone_is_listed_from_the_commit_approved() {
    let h = Harness::new();
    let a = infra(&h, "infra-a", "stack", "run one", "web one");
    let first = waiting(&h, "first").await;
    assert_eq!(
        links(&first),
        [
            link("modules/web", "main", &a),
            link("stack", "main", &a),
            link("stack/modules/run", "main", &a)
        ]
    );
    approve(&h, "first", &first).await;

    // the nested module changed, by comment
    let nested = infra(&h, "infra-nested", "stack", "run two", "web one");
    let event = comment_event(5001, "demo/hello", 1, "sandcastle create nested", h.now());
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202);
    assert_eq!(h.run("nested", 1).await.status, Status::AwaitingApproval);
    let want = [link("stack/modules/run", &a, &nested)];
    let mcp = h.get("nested").await.unwrap()["approval"].clone();
    assert_eq!(links(&mcp), want, "{mcp}");
    assert_eq!(rest(&h, "nested").await, mcp);
    h.ops.publish().await;
    assert_eq!(links(&replied(&h, "5001")), want);

    // the sibling module changed alone
    let sibling = infra(&h, "infra-sibling", "stack", "run one", "web two");
    let approval = waiting(&h, "sibling").await;
    assert_eq!(links(&approval), [link("modules/web", &a, &sibling)]);
}

/// A, approved; B, only the stack changed, approved whole again; C, only
/// its module changed, with a module never approved: the module from B,
/// the new one against the default branch.
#[tokio::test]
async fn each_directory_is_compared_from_the_commit_it_was_last_approved_at() {
    let h = Harness::new();
    infra(&h, "infra-a", "stack", "run one", "web one");
    let first = waiting(&h, "on-a").await;
    approve(&h, "on-a", &first).await;
    let a = sha("infra-a");
    let b = infra(&h, "infra-b", "stack two", "run one", "web one");
    let second = waiting(&h, "on-b").await;
    assert_eq!(links(&second), [link("stack", &a, &b)]);
    approve(&h, "on-b", &second).await;

    let c = sha("infra-c");
    let calls_new = "# run two\nmodule \"new\" {\n  source = \"../new\"\n}\n";
    let mut tree = h.github.tree(&b);
    tree.insert(
        "stack/modules/run/main.tf".into(),
        (calls_new.into(), false),
    );
    tree.insert(
        "stack/modules/new/main.tf".into(),
        ("# new\n".into(), false),
    );
    h.github.set_commit("demo/infra", "main", &c, tree);
    let third = waiting(&h, "on-c").await;
    assert_eq!(
        links(&third),
        [
            link("stack/modules/new", "main", &c),
            link("stack/modules/run", &b, &c)
        ]
    );
}

/// Two stagings wait at once, on B (the stack changed) and on C (the stack
/// as in B, its module changed) of a component approved at A: once B is
/// approved, the staging still waiting on C shows only what differs from
/// B, from B, on MCP, REST and its reply by comment.
#[tokio::test]
async fn a_staging_still_waiting_is_shown_against_an_approval_meanwhile() {
    let h = Harness::new();
    let a = infra(&h, "infra-a", "stack", "run one", "web one");
    let first = waiting(&h, "on-a").await;
    approve(&h, "on-a", &first).await;
    let b = infra(&h, "infra-b", "stack two", "run one", "web one");
    let on_b = waiting(&h, "on-b").await;
    let c = infra(&h, "infra-c", "stack two", "run two", "web one");
    let event = comment_event(5002, "demo/hello", 1, "sandcastle create on-c", h.now());
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202);
    assert_eq!(h.run("on-c", 1).await.status, Status::AwaitingApproval);
    let before = [link("stack", &a, &c), link("stack/modules/run", &a, &c)];
    assert_eq!(links(&h.get("on-c").await.unwrap()["approval"]), before);
    h.ops.publish().await;
    assert_eq!(links(&replied(&h, "5002")), before);

    approve(&h, "on-b", &on_b).await;
    let want = [link("stack/modules/run", &b, &c)];
    let mcp = h.get("on-c").await.unwrap()["approval"].clone();
    assert_eq!(links(&mcp), want, "{mcp}");
    assert_eq!(rest(&h, "on-c").await, mcp);
    h.ops.publish().await;
    assert_eq!(links(&replied(&h, "5002")), want);
    assert_eq!(h.get("on-c").await.unwrap()["status"], "awaiting_approval");
}

/// Two approvals show a third waiting staging again from the same journal,
/// the older rendering written first: the newer one, meeting that write,
/// reads the records again, and the staging ends on the latest bases.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rendering_that_loses_its_write_reads_the_latest_records_again() {
    let h = Harness::new();
    let a = infra(&h, "infra-a", "stack", "run one", "web one");
    let first = waiting(&h, "on-a").await;
    approve(&h, "on-a", &first).await;
    infra(&h, "infra-b", "stack two", "run one", "web one");
    let on_b = waiting(&h, "on-b").await;
    let c = infra(&h, "infra-c", "stack two", "run two", "web one");
    waiting(&h, "on-c").await;
    let d = infra(&h, "infra-d", "stack two", "run two", "web two");
    // on-a, updated: the staging limit is 3
    let on_d = waiting(&h, "on-a").await;
    assert_eq!(
        links(&on_d),
        [
            link("modules/web", &a, &d),
            link("stack", &a, &d),
            link("stack/modules/run", &a, &d)
        ]
    );

    let post = |approval: &Value| {
        let id = approval["id"].as_str().unwrap();
        let token = common::token_for(common::KEY, APPROVER, common::BASE, 4_000_000_000);
        let request = axum::http::Request::post(format!("/v1/approvals/{id}"))
            .header("authorization", format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        tokio::spawn(common::send(h.router.clone(), request))
    };
    // B's approval renders on-c against its records, and waits to write it
    let older = h.store.hold(|key, _| key == "journal/on-c");
    let first = post(&on_b);
    h.store.entered.notified().await;
    // D's renders it against B's and D's records, from the same journal
    let newer = h.store.hold(|key, _| key == "journal/on-c");
    let second = post(&on_d);
    h.store.entered.notified().await;
    older.send(()).unwrap();
    assert_eq!(first.await.unwrap().0, 200);
    newer.send(()).unwrap();
    assert_eq!(second.await.unwrap().0, 200);

    let want = [link("modules/web", &d, &c)];
    let mcp = h.get("on-c").await.unwrap()["approval"].clone();
    assert_eq!(links(&mcp), want, "{mcp}");
    assert_eq!(rest(&h, "on-c").await, mcp);
}
