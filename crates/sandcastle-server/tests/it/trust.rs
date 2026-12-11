//! Untrusted stack content stops a create or update at `awaiting_approval`
//! before any build or apply. Approval over REST records durable trust and
//! restarts every waiting staging on the same seq. Even an approver cannot
//! grant trust through MCP.

use crate::common;

use common::{APPROVER, Harness, TOKEN, block, mcp, rpc_result, sha, ticks_until};
use sandcastle_core::staging::{Approval, ResultBlock, Status};
use serde_json::{Value, json};

mod directories;

/// The stack's component of `demo/infra` at `commit`, as the block names it.
fn component(commit: &str) -> Value {
    let link = format!("http://127.0.0.1:1/demo/infra/compare/main...{commit}");
    json!({
        "repo": "demo/infra",
        "path": "stack",
        "directories": [
            {"path": "modules/web", "diff_url": link},
            {"path": "stack", "diff_url": link},
        ],
    })
}

/// The approval of a block waiting for it.
fn approval(result: &ResultBlock) -> Approval {
    assert_eq!(result.status, Status::AwaitingApproval, "{result:?}");
    result.approval.clone().expect("an approval")
}

/// The kinds of a seq's events, in order.
async fn kinds(h: &Harness, name: &str, seq: u64) -> Vec<String> {
    let logs = h.logs(name, seq).await.unwrap();
    let events = logs["events"].as_array().unwrap();
    events
        .iter()
        .map(|e| {
            e["step"].as_str().map_or_else(
                || e["event"].as_str().unwrap().to_owned(),
                |step| format!("{} {step}", e["event"].as_str().unwrap()),
            )
        })
        .collect()
}

/// Creates `name` over MCP and runs its execution to the wait: its block.
async fn waiting(h: &Harness, name: &str) -> ResultBlock {
    let seq = h.create(name, json!({})).await.unwrap()["seq"]
        .as_u64()
        .unwrap();
    let result = h.run(name, seq).await;
    approval(&result);
    result
}

fn receipts(h: &Harness) -> usize {
    let keys = h.store.dump().into_keys();
    keys.filter(|k| k.starts_with("receipts/")).count()
}

#[tokio::test]
async fn an_untrusted_stack_waits_and_one_approval_runs_the_same_seq_to_ready() {
    let h = Harness::new();
    let commit = h.change_stack("infra-new");
    assert_eq!(h.create("demo", json!({})).await.unwrap()["seq"], 1);
    let result = h.run("demo", 1).await;
    let approval = approval(&result);
    assert_eq!(approval.id.len(), 16);
    assert!(
        approval
            .id
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
    let components = serde_json::to_value(&approval.components).unwrap();
    assert_eq!(components, json!([component(&commit)]));
    // nothing built, applied or probed; the wait is logged with its component
    assert!(h.builder.builds.lock().unwrap().is_empty());
    assert!(h.iac.applies.lock().unwrap().is_empty());
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
    assert_eq!(
        kinds(&h, "demo", 1).await,
        [
            "started resolve",
            "ended resolve",
            "execution_started",
            "awaiting_approval",
            "finished"
        ]
    );
    let logs = h.logs("demo", 1).await.unwrap();
    let wait = &logs["events"][3];
    assert_eq!(wait["id"], approval.id.as_str());
    assert_eq!(wait["components"], components);
    assert_eq!(logs["events"][4]["status"], "awaiting_approval");
    // `wait` answers at once, on a clock nobody moves
    let now = h.now();
    let answered = h.wait("demo", 1, 900).await.unwrap();
    assert_eq!(block(answered.clone()), result);
    assert_eq!(answered["approval"]["id"], approval.id.as_str());
    assert_eq!(h.now(), now);

    let (status, approved) = h.approve_as(APPROVER, &approval.id).await;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(
        approved,
        json!({"id": approval.id, "components": components,
               "restarted": [{"name": "demo", "seq": 1}]})
    );
    // the same seq goes on, launched by the approval: no new command
    assert_eq!(
        h.executor.starts(),
        [("demo".into(), 1), ("demo".into(), 1)]
    );
    assert_eq!(receipts(&h), 1);
    let release = h.gates.hold("apply", "demo");
    let (_, run) = h.spawn_run("demo", 1);
    h.gates.entered.notified().await;
    let router = h.router.clone();
    let wait = tokio::spawn(async move {
        let arguments = json!({"name": "demo", "seq": 1, "timeout_seconds": 900});
        common::call(router, "wait_staging", arguments).await
    });
    // made after the approval, it follows the seq: pending while it converges
    h.clock.until_sleeping(1).await;
    assert!(!wait.is_finished());
    let got = block(h.get("demo").await.unwrap());
    assert_eq!((got.status, got.approval), (Status::Converging, None));
    release.send(()).unwrap();
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!((result.seq, result.status), (1, Status::Ready));
    let answered = block(h.driven(wait).await.unwrap().unwrap());
    assert_eq!(answered, block(h.get("demo").await.unwrap()));
    assert_eq!(answered.status, Status::Ready);
    assert_eq!(answered.approval, None);
    let kinds = kinds(&h, "demo", 1).await;
    let tail: Vec<&str> = kinds[5..].iter().map(String::as_str).collect();
    assert_eq!(
        &tail[..3],
        ["trusted", "execution_started", "started build"]
    );
    assert_eq!(tail.last(), Some(&"finished"));
}

#[tokio::test]
async fn get_and_list_show_the_approval_alike_over_mcp_and_rest() {
    let h = Harness::new();
    // a staging not waiting shows `approval: null`
    let other = h.ready("other", json!({})).await;
    assert_eq!(other.approval, None);
    let other = h.get("other").await.unwrap();
    assert_eq!(other["approval"], Value::Null);
    h.change_stack("infra-new");
    let result = waiting(&h, "demo").await;
    let mcp_get = h.get("demo").await.unwrap();
    let rest = |path: &str| {
        let request = axum::http::Request::get(path)
            .header("authorization", format!("Bearer {}", *TOKEN))
            .body(axum::body::Body::empty())
            .unwrap();
        h.send(request)
    };
    let (status, rest_get) = rest("/v1/stagings/demo").await;
    assert_eq!(status, 200);
    let rest_get: Value = serde_json::from_str(&rest_get).unwrap();
    assert_eq!(rest_get, mcp_get);
    assert_eq!(block(mcp_get.clone()), result);
    let (_, rest_wait) = rest("/v1/stagings/demo/wait?seq=1").await;
    assert_eq!(serde_json::from_str::<Value>(&rest_wait).unwrap(), mcp_get);
    let entry = json!({"stagings": [{
        "name": "demo", "seq": 1, "status": "awaiting_approval",
        "approval": mcp_get["approval"], "attention": null, "expires_at": mcp_get["expires_at"],
        "composition": mcp_get["composition"], "basis": null,
    }, {
        "name": "other", "seq": 1, "status": "ready",
        "approval": null, "attention": null, "expires_at": other["expires_at"],
        "composition": other["composition"], "basis": null,
    }]});
    assert_eq!(h.list().await.unwrap(), entry);
    let (_, rest_list) = rest("/v1/stagings").await;
    assert_eq!(serde_json::from_str::<Value>(&rest_list).unwrap(), entry);
}

#[tokio::test]
async fn mcp_names_no_approval_tool_and_refuses_a_call_to_one_whatever_the_token() {
    let h = Harness::new();
    h.change_stack("infra-new");
    let id = approval(&waiting(&h, "demo").await).id;
    mcp_refuses_approval(&h, &id).await;
    assert_eq!(approval(&block(h.get("demo").await.unwrap())).id, id);
}

/// Even an approver's token cannot grant trust through MCP.
pub(super) async fn mcp_refuses_approval(h: &Harness, id: &str) {
    let approver = common::token_for(common::KEY, APPROVER, common::BASE, 4_000_000_000);
    let before = h.store.dump();
    for token in [&*TOKEN, &approver] {
        let (status, body) = h.send(mcp(Some(token), "tools/list", json!({}))).await;
        assert_eq!(status, 200, "{body}");
        let listed = rpc_result(&body);
        let tools = listed["result"]["tools"].as_array().unwrap();
        assert!(
            !tools
                .iter()
                .any(|t| t["name"].as_str().unwrap().contains("approv"))
        );
        for tool in ["approve", "approve_staging"] {
            let params = json!({"name": tool, "arguments": {"id": id}});
            let (_, body) = h.send(mcp(Some(token), "tools/call", params)).await;
            let answer = rpc_result(&body);
            let refused = answer.get("error").is_some() || answer["result"]["isError"] == true;
            assert!(refused, "{answer}");
        }
    }
    assert_eq!(h.store.dump(), before);
}

#[tokio::test]
async fn only_the_stack_directorys_files_make_its_digest() {
    let h = Harness::new();
    // the trusted main's stack directory, with a file changed outside it
    let mut tree = h.github.tree(&sha("infra-main"));
    tree.insert("README.md".into(), ("changed".into(), false));
    tree.insert("modules/x/main.tf".into(), ("# x".into(), false));
    h.github
        .set_commit("demo/infra", "main", &sha("infra-outside"), tree.clone());
    assert_eq!(h.ready("aa", json!({})).await.status, Status::Ready);
    // a file's content, a file's path and the lock file inside it each count
    let main = tree["stack/main.tf"].clone();
    let (mut content, mut path, mut lock) = (tree.clone(), tree.clone(), tree.clone());
    content.insert("stack/main.tf".into(), ("# changed".into(), false));
    path.remove("stack/main.tf");
    path.insert("stack/root.tf".into(), main);
    lock.insert("stack/.terraform.lock.hcl".into(), ("# lock".into(), false));
    for (i, (seed, changed)) in [("content", content), ("path", path), ("lock", lock)]
        .into_iter()
        .enumerate()
    {
        let commit = sha(&format!("infra-{seed}"));
        h.github.set_commit("demo/infra", "main", &commit, changed);
        let name = format!("b{i}");
        let seq = h.create(&name, json!({})).await.unwrap()["seq"]
            .as_u64()
            .unwrap();
        approval(&h.run(&name, seq).await);
        h.destroyed(&name).await;
    }
}

#[tokio::test]
async fn an_approval_of_a_non_approver_or_an_id_nobody_waits_on_is_refused_changing_nothing() {
    let h = Harness::new();
    h.change_stack("infra-new");
    let id = approval(&waiting(&h, "demo").await).id;
    let refused = |answer: (u16, Value), status: u16, code: &str| {
        assert_eq!(answer.0, status, "{}", answer.1);
        assert_eq!(answer.1["code"], code, "{}", answer.1);
    };
    let before = h.store.dump();
    refused(h.approve_as("demo-agent", &id).await, 403, "not_approver");
    refused(
        h.approve_as(APPROVER, "0123456789abcdef").await,
        404,
        "unknown_approval",
    );
    assert_eq!(h.store.dump(), before);
    assert_eq!(h.executor.starts().len(), 1);

    // stale: the staging moved on to other content
    h.change_stack("infra-newer");
    let seq = h.create("demo", json!({})).await.unwrap()["seq"]
        .as_u64()
        .unwrap();
    let newer = approval(&h.run("demo", seq).await).id;
    assert_ne!(newer, id);
    let before = h.store.dump();
    refused(h.approve_as(APPROVER, &id).await, 404, "unknown_approval");
    assert_eq!(h.store.dump(), before);

    // stale: it ran
    assert_eq!(h.approve_as(APPROVER, &newer).await.0, 200);
    assert_eq!(h.run("demo", seq).await.status, Status::Ready);
    let before = h.store.dump();
    refused(
        h.approve_as(APPROVER, &newer).await,
        404,
        "unknown_approval",
    );
    assert_eq!(h.store.dump(), before);
}

/// An approval lands between an execution's read of trust (absent) and its
/// write of the wait: the execution reads trust again after its write and
/// goes on, on the same seq, with no second approval, no command and no
/// reconciler pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_execution_whose_wait_lands_after_an_approval_goes_on_by_itself() {
    let h = Harness::new();
    h.change_stack("infra-new");
    let id = approval(&waiting(&h, "aa").await).id;
    assert_eq!(h.create("bb", json!({})).await.unwrap()["seq"], 1);
    let release = h.store.hold(|key, value| {
        key == "journal/bb" && String::from_utf8_lossy(value).contains("awaiting_approval")
    });
    let (_, bb) = h.spawn_run("bb", 1);
    h.store.entered.notified().await;
    let (status, approved) = h.approve_as(APPROVER, &id).await;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(approved["restarted"], json!([{"name": "aa", "seq": 1}]));
    release.send(()).unwrap();
    // bb reads trust again and goes on: nothing it waits on reads the clock
    let result = bb.await.unwrap().unwrap();
    assert_eq!(
        (result.seq, result.status),
        (1, Status::Ready),
        "{result:?}"
    );
    // one start of bb, two creates
    let starts = h.executor.starts();
    assert_eq!(starts.iter().filter(|(n, _)| n == "bb").count(), 1);
    assert_eq!(receipts(&h), 2);
    let kinds = kinds(&h, "bb", 1).await;
    let wait = kinds.iter().position(|k| k == "awaiting_approval").unwrap();
    assert_eq!(
        kinds[wait + 1..wait + 4],
        ["finished", "trusted", "started build"]
    );
    // aa, restarted by the approval, runs too
    assert_eq!(h.run("aa", 1).await.status, Status::Ready);
}

/// An approval whose `serve` dies after it recorded trust and claimed the
/// first restart: the next reconciler pass restarts every staging waiting on
/// content now trusted, on its own seq, and leaves one waiting on other
/// content waiting.
#[tokio::test]
async fn a_pass_after_an_approval_that_died_midway_restarts_every_staging_it_trusted() {
    let mut h = Harness::new();
    h.change_stack("infra-new");
    let id = approval(&waiting(&h, "aa").await).id;
    assert_eq!(approval(&waiting(&h, "bb").await).id, id);
    h.change_stack("infra-other");
    let other = approval(&waiting(&h, "cc").await).id;
    assert_ne!(other, id);
    let reached = h.faults.arm("after-claim");
    tokio::select! {
        biased;
        _ = reached => {}
        r = h.approve_as(APPROVER, &id) => panic!("{r:?}"),
    }
    h.restart();
    h.ops.reconcile("sandcastle reconcile").await;
    for name in ["aa", "bb"] {
        let result = h.run(name, 1).await;
        assert_eq!((result.seq, result.status), (1, Status::Ready), "{name}");
    }
    assert_eq!(approval(&block(h.get("cc").await.unwrap())).id, other);
    assert_eq!(receipts(&h), 3);
}

#[tokio::test]
async fn trust_stays_for_later_stagings_and_a_new_serve() {
    let mut h = Harness::new();
    h.change_stack("infra-new");
    let id = approval(&waiting(&h, "aa").await).id;
    assert_eq!(h.approve_as(APPROVER, &id).await.0, 200);
    assert_eq!(h.run("aa", 1).await.status, Status::Ready);
    assert_eq!(h.ready("bb", json!({})).await.approval, None);
    h.restart();
    assert_eq!(h.ready("cc", json!({})).await.approval, None);
    // the trust record outlives the sweep and the removal of every staging
    for name in ["aa", "bb", "cc"] {
        h.destroyed(name).await;
    }
    h.ops.reconcile("sandcastle reconcile").await;
    assert!(h.store.dump().keys().any(|k| k.starts_with("trust/")));
    assert_eq!(h.ready("dd", json!({})).await.approval, None);
}

#[tokio::test]
async fn a_waiting_staging_is_live_expires_is_destroyed_offline_and_is_superseded() {
    let h = Harness::new();
    let _serve = h.serve_background();
    h.change_stack("infra-new");
    let expires = h.now().as_secs() + common::TTL;
    let id = approval(&waiting(&h, "aa").await).id;
    waiting(&h, "bb").await;
    waiting(&h, "cc").await;
    // three live, waiting ones included: the limit (3) is reached
    let refused = h.create("dd", json!({})).await.unwrap_err();
    assert!(refused.starts_with("staging_limit:"), "{refused}");
    let list = h.list().await.unwrap();
    let live = list["stagings"].as_array().unwrap();
    assert_eq!(live.len(), 3);
    for entry in live {
        assert_eq!(entry["status"], "awaiting_approval");
        assert_eq!(entry["approval"]["id"], id.as_str());
    }

    // destroyed with no approval, fetching nothing
    let fetches = h.github.fetches.lock().unwrap().len();
    let destroyed = h.destroyed("aa").await;
    assert_eq!(destroyed.status, Status::Destroyed, "{:?}", destroyed.error);
    assert_eq!(h.github.fetches.lock().unwrap().len(), fetches);
    let superseded = block(h.wait("aa", 1, 0).await.unwrap());
    assert_eq!(
        (superseded.status, superseded.superseded_by),
        (Status::Superseded, Some(2))
    );

    // a newer command supersedes the waiting seq and is checked again
    assert_eq!(
        h.create("bb", json!({"web": "feature"})).await.unwrap()["seq"],
        2
    );
    let superseded = block(h.wait("bb", 1, 900).await.unwrap());
    assert_eq!(
        (superseded.status, superseded.superseded_by),
        (Status::Superseded, Some(2))
    );
    assert_eq!(kinds(&h, "bb", 1).await.last().unwrap(), "superseded");
    assert_eq!(approval(&h.run("bb", 2).await).id, id);

    // left alone, cc expires by its TTL and is destroyed
    ticks_until(&h, expires, "cc", 1).await;
    assert_eq!(h.seq("cc").await, 2);
    let result = h.run("cc", 2).await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    let list = h.list().await.unwrap();
    let names: Vec<&str> = list["stagings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["bb"]);
    assert!(h.builder.builds.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_changed_stack_waits_on_a_new_id_for_an_update_and_a_create_and_one_approval_runs_both() {
    let h = Harness::new();
    h.change_stack("infra-one");
    let first = approval(&waiting(&h, "aa").await).id;
    assert_eq!(h.approve_as(APPROVER, &first).await.0, 200);
    assert_eq!(h.run("aa", 1).await.status, Status::Ready);

    h.change_stack("infra-two");
    assert_eq!(h.create("aa", json!({})).await.unwrap()["seq"], 2);
    let update = approval(&h.run("aa", 2).await);
    let created = approval(&waiting(&h, "bb").await);
    assert_ne!(update.id, first);
    assert_eq!(created, update);
    let (status, refused) = h.approve_as(APPROVER, &first).await;
    assert_eq!(
        (status, &refused["code"]),
        (404, &json!("unknown_approval"))
    );

    let (status, approved) = h.approve_as(APPROVER, &update.id).await;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(
        approved["restarted"],
        json!([{"name": "aa", "seq": 2}, {"name": "bb", "seq": 1}])
    );
    assert_eq!(h.run("aa", 2).await.status, Status::Ready);
    assert_eq!(h.run("bb", 1).await.status, Status::Ready);
    assert_eq!(receipts(&h), 3);
    // the update replaced what aa deployed: its URLs answer the new seq
    let aa = block(h.get("aa").await.unwrap());
    assert_eq!((aa.seq, aa.approval), (2, None));
}
