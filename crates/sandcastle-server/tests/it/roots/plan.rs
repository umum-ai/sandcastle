//! The root run of an approval (PRD §14, docs/roots.md): started once by a
//! pass after the merge commit, it checks the merge commit out with its own
//! read token, plans each selected root none of whose upstream roots in the
//! selection waits for its apply, with the config's binary and the root's
//! own backend, saves the plans as a plan set, and the PR's one reply shows
//! it, while its approval and merge commit are still the PR's current ones.

use crate::common::{
    root_plans::FakePlans,
    roots_world::{Branch, PLATFORM, RootsWorld},
};

use super::*;

use planning::{
    NET_APP, NET_DNS, approval_of, approve, approved, opened, plan_set, published, run, started,
    starts,
};
use sandcastle_core::{providers::Executor as _, roots::keys, store::Store as _};
use tokens::minted;

#[tokio::test]
async fn approval_plans_roots_on_merge_commit() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, id, start) = approved(&mut w, NET_DNS.name).await;
    let pr = w.record(n);
    let merge = pr.approved.as_ref().unwrap().merge.clone().unwrap();
    let release = plans.hold();
    let running = {
        let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
        let approval = start.run.clone();
        tokio::spawn(async move { run.run(&approval).await.unwrap() })
    };
    plans.held.notified().await;
    // a pass while the run plans starts none
    w.pass().await;
    assert_eq!(starts(&w).len(), 1);
    release.send(()).unwrap();
    let set = running.await.unwrap().expect("its plan set");
    // nor one after it saved its set
    let body = published(&w, n).await;
    assert_eq!(starts(&w).len(), 1);
    assert_eq!(
        plans.roots(&["roots/dns", "roots/network"]),
        ["roots/dns", "roots/network"]
    );
    let saved = plan_set(&w, n).unwrap();
    assert_eq!(
        (saved.id.as_str(), saved.approval.as_str()),
        (set.as_str(), id.as_str())
    );
    for shown in [&pr.head, &pr.base_sha[..12], &merge, &set, "onto `main`"] {
        assert!(body.contains(shown), "{shown}: {body}");
    }
    for root in &saved.roots {
        assert!(root.ok, "{root:?}");
        assert!(
            body.contains(&format!("`{}` (`{}`): planned", root.root, root.path)),
            "{body}"
        );
        assert!(
            body.contains(&root.excerpt) && body.contains(&root.link),
            "{body}"
        );
        let full = opened(&w, &root.link).await;
        assert!(
            full.contains("Plan of ") && full.contains(&root.path),
            "{full}"
        );
    }
    // the plans themselves are kept under the set
    let kept = w.h.store.list(&format!("{}{set}/", keys::PLANS)).unwrap();
    assert_eq!(kept.len(), 2, "{kept:?}");
    let body = published(&w, n).await;
    assert!(body.contains(&format!("Plan set `{set}`")), "{body}");
    assert_eq!(starts(&w).len(), 1);
    assert_eq!(plans.planned().len(), 2);
}

#[tokio::test]
async fn root_run_plans_the_merge_commits_tree() {
    const HEAD: Branch = Branch {
        name: "head-side",
        base: "main",
        files: &[("roots/network/head.tf", "# from the head\n")],
    };
    let mut w = RootsWorld::new(&[HEAD], false).await;
    // the base moves on before the PR is opened: the merge holds both
    let base = w
        .push("main", &[("roots/network/base.tf", "# from the base\n")])
        .await;
    let plans = FakePlans::new();
    let (n, _, start) = approved(&mut w, HEAD.name).await;
    assert_eq!(w.record(n).base_sha, base);
    let merge = w.record(n).approved.unwrap().merge.unwrap();
    assert!(run(&w, &start, &plans).await.is_some());
    let [planned] = plans.planned().try_into().unwrap();
    let files: Vec<&str> = planned.files.keys().map(String::as_str).collect();
    assert_eq!(files, ["base.tf", "head.tf", "main.tf"], "{planned:?}");
    assert_eq!(planned.files["head.tf"], "# from the head\n");
    assert_eq!(planned.files["base.tf"], "# from the base\n");
    // the checkout a run makes of any commit: resolved, then its tarball,
    // with the run's own token
    let seen = w.seen.lock().unwrap().clone();
    let resolved = seen
        .iter()
        .find(|s| s.path == format!("/repos/{PLATFORM}/commits/{merge}"));
    assert_eq!(resolved.expect("resolved").token, start.token);
    let fetched = seen
        .iter()
        .find(|s| s.path == format!("/repos/{PLATFORM}/tarball/{merge}"));
    assert_eq!(fetched.expect("fetched").token, start.token);
}

#[tokio::test]
async fn root_run_keeps_the_roots_own_backend() {
    const BACKEND: Branch = Branch {
        name: "network-backend",
        base: "main",
        files: &[(
            "roots/network/main.tf",
            "terraform {\n  backend \"local\" { path = \"/srv/state/network.tfstate\" }\n}\n",
        )],
    };
    let mut w = RootsWorld::new(&[BACKEND], false).await;
    let plans = FakePlans::new();
    let (_, _, start) = approved(&mut w, BACKEND.name).await;
    assert!(run(&w, &start, &plans).await.is_some());
    let [planned] = plans.planned().try_into().unwrap();
    let request = &planned.request;
    assert!(request.dir.ends_with("roots/network"), "{request:?}");
    // the config's binary: the shipped tofu, the config naming none
    assert_eq!(request.binary, w.h.shipped().display().to_string());
    assert_eq!(request.iac, "tofu");
    assert!(!request.out.starts_with(&request.dir) && !request.work.starts_with(&request.dir));
    // the root's code as it is: its own backend, no file added
    assert_eq!(planned.files.keys().collect::<Vec<_>>(), ["main.tf"]);
    assert_eq!(planned.files["main.tf"], BACKEND.files[0].1);
}

#[tokio::test]
async fn root_run_gets_only_a_read_token() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, _, start) = approved(&mut w, NET_DNS.name).await;
    let tokens = minted(&w).await;
    let token = tokens.last().unwrap();
    // minted for the run, last: contents read of the PR's repository alone,
    // on its installation (the config's repositories span two)
    assert_eq!(token["installation"], 1, "{token:#}");
    assert_eq!(token["permissions"], json!({"contents": "read"}));
    assert_eq!(token["scope"]["repositories"], json!([PLATFORM]));
    let write = w.seen.lock().unwrap().clone();
    let write = write
        .iter()
        .find(|s| s.method == "POST" && s.path.ends_with("/git/commits"));
    assert_ne!(write.unwrap().token, start.token);
    let reads = |repo: &str| {
        let path = format!("/repos/{repo}/commits/main");
        let request = axum::http::Request::get(path)
            .header("authorization", format!("token {}", start.token))
            .body(axum::body::Body::empty())
            .unwrap();
        w.fake(request)
    };
    assert_eq!(reads(PLATFORM).await.0, 200);
    for other in ["demo/infra", "demo-second/hello"] {
        assert_ne!(reads(other).await.0, 200, "{other}");
    }
    // on the local adapter, the run's process gets that token alone, none
    // of serve's own variables, and reads no secret area
    let launcher = std::sync::Arc::new(tokens::Recording::default());
    let logs = tempfile::tempdir().unwrap();
    let executor = sandcastle_local::adapters::LocalExecutor {
        launcher: launcher.clone(),
        exe: "/usr/local/bin/sandcastle".into(),
        settings: "/etc/sandcastle/settings.yaml".into(),
        logs: logs.path().into(),
    };
    executor
        .start_root(&start.run, &start.key, &start.token)
        .await
        .unwrap();
    let [cmd] = launcher.0.lock().unwrap().clone().try_into().unwrap();
    assert_eq!(cmd.args[..2], ["root-run", "--settings"]);
    assert_eq!(
        cmd.env,
        [("SANDCASTLE_GITHUB_TOKEN".to_owned(), start.token.clone())].into()
    );
    let own: Vec<String> = (std::env::vars().map(|(k, _)| k))
        .filter(|k| k.starts_with("SANDCASTLE_"))
        .collect();
    assert!(own.iter().all(|k| cmd.unset.contains(k)), "{cmd:?}");
    // it plans on that token alone
    assert!(run(&w, &start, &plans).await.is_some());
    assert_eq!(plans.planned().len(), 2);
    published(&w, n).await;
    assert!(plan_set(&w, n).unwrap().roots.iter().all(|r| r.ok));
}

#[tokio::test]
async fn approval_plans_the_roots_it_selected() {
    const NETWORK: Branch = Branch {
        name: "change-network",
        base: "main",
        files: &[("roots/network/main.tf", "# network, changed\n")],
    };
    let mut w = RootsWorld::new(&[NETWORK], false).await;
    let n = w.open(NETWORK.name).await;
    let id = approve(&mut w, n).await;
    // a config approved again meanwhile gives network another directory
    let current = sandcastle_core::control::current(&*w.h.store)
        .unwrap()
        .unwrap()
        .1;
    let moved = current
        .content
        .replace("path: roots/network}", "path: roots/elsewhere}");
    assert_ne!(moved, current.content);
    let again = sandcastle_core::control::Current {
        id: sandcastle_core::config::config_id(moved.as_bytes()),
        content: moved,
        ..current
    };
    sandcastle_core::control::make_current(&*w.h.store, &again).unwrap();
    w.pass().await;
    let start = started(&w);
    assert_eq!(approval_of(&w, &start), id);
    let plans = FakePlans::new();
    assert!(run(&w, &start, &plans).await.is_some());
    assert_eq!(
        plans.roots(&["roots/network", "roots/elsewhere"]),
        ["roots/network"]
    );
}

#[tokio::test]
async fn failed_plan_has_nothing_to_apply() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    plans.fails.lock().unwrap().push("roots/dns".into());
    let output =
        "Error: Unsupported argument\n  on main.tf line 3: \"zone\" is not expected here.\n";
    plans
        .outputs
        .lock()
        .unwrap()
        .push(("roots/dns".into(), output.into()));
    let (n, _, start) = approved(&mut w, NET_DNS.name).await;
    let set = run(&w, &start, &plans).await.unwrap();
    let body = published(&w, n).await;
    let dns = plan_set(&w, n)
        .unwrap()
        .roots
        .into_iter()
        .find(|r| r.root == "dns")
        .unwrap();
    assert!(!dns.ok);
    assert!(
        body.contains("`dns` (`roots/dns`): **plan failed**"),
        "{body}"
    );
    assert!(
        body.contains("\"zone\" is not expected here") && body.contains(&dns.link),
        "{body}"
    );
    assert!(opened(&w, &dns.link).await.contains("Unsupported argument"));
    assert!(
        body.contains("`network` (`roots/network`): planned"),
        "{body}"
    );
    let nothing = format!(
        "Nothing to apply: the plan of `dns` failed, so the plan set `{set}` applies nothing"
    );
    assert!(body.contains(&nothing), "{body}");
}

#[tokio::test]
async fn dependent_root_waits_for_its_upstream_apply() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let plans = FakePlans::new();
    let (n, _, start) = approved(&mut w, NET_APP.name).await;
    assert_eq!(w.record(n).roots, ["network", "app"]);
    run(&w, &start, &plans).await.unwrap();
    assert_eq!(
        plans.roots(&["roots/network", "roots/app"]),
        ["roots/network"]
    );
    let body = published(&w, n).await;
    assert!(
        body.contains("`network` (`roots/network`): planned"),
        "{body}"
    );
    assert!(
        body.contains("`app`: waits for the apply of `network`"),
        "{body}"
    );
    assert!(!body.contains("`app` (`roots/app`)"), "{body}");
}

#[tokio::test]
async fn long_plans_fit_one_reply() {
    let names: Vec<String> = (0..24).map(|i| format!("r{i:02}")).collect();
    let roots: Vec<String> = (names.iter())
        .map(|r| format!("  - {{name: {r}, repo: demo/hello, path: many/{r}}}\n"))
        .collect();
    let roots = roots.concat();
    let paths: Vec<String> = names.iter().map(|r| format!("many/{r}/main.tf")).collect();
    let files: Vec<(&str, &str)> = paths.iter().map(|p| (p.as_str(), "# root\n")).collect();
    let many = Branch {
        name: "change-many",
        base: "main",
        files: &files,
    };
    let mut w = RootsWorld::new_with(&[many], false, &roots).await;
    let plans = FakePlans::new();
    let long = format!(
        "{}Plan: 120 to add, 0 to change, 0 to destroy.\n",
        format!("  # {}\n", "a long resource line of the plan ".repeat(3)).repeat(200)
    );
    for r in &names {
        plans
            .outputs
            .lock()
            .unwrap()
            .push((format!("many/{r}"), long.clone()));
    }
    let (n, _, start) = approved(&mut w, "change-many").await;
    run(&w, &start, &plans).await.unwrap();
    assert_eq!(plans.planned().len(), names.len());
    let body = published(&w, n).await;
    assert!(body.chars().count() <= 65_536, "{}", body.len());
    let set = plan_set(&w, n).unwrap();
    assert!(set.roots.iter().map(|r| r.excerpt.len()).sum::<usize>() > 65_536);
    for root in &set.roots {
        assert!(
            body.contains(&format!(
                "`{}` (`{}`): planned; [full output]({})",
                root.root, root.path, root.link
            )),
            "{body}"
        );
    }
    assert!(
        body.contains("[…]") && body.contains("Plan: 120 to add"),
        "{body}"
    );
}

#[tokio::test]
async fn push_after_plan_asks_for_a_new_approval() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, old, start) = approved(&mut w, NET_DNS.name).await;
    let set = run(&w, &start, &plans).await.unwrap();
    assert!(published(&w, n).await.contains(&set));
    let head = w.push_delivered(n).await;
    let body = published(&w, n).await;
    let id = w.id(n);
    assert_ne!(id, old);
    assert!(body.contains(&head[..12]), "{body}");
    assert!(
        body.contains(&format!(
            "Waiting for an approver's approval under the id `{id}`"
        )),
        "{body}"
    );
    // the old set shown void, struck through
    assert!(
        !body.contains("Plan set") && body.contains(&format!("~~`{set}`~~")),
        "{body}"
    );

    // a run of the old approval that saves its plans after a push whose
    // delivery has not come yet: a pass publishes nothing of it
    let id = approve(&mut w, n).await;
    w.pass().await;
    let second = starts(&w).last().unwrap().clone();
    assert_eq!(approval_of(&w, &second), id);
    let release = plans.hold();
    let running = {
        let run = w.f.root_run(&w.h, &second, PLATFORM, &plans);
        let set = second.run.clone();
        tokio::spawn(async move { run.run(&set).await.unwrap() })
    };
    plans.held.notified().await;
    let unseen = w
        .push(NET_DNS.name, &[("roots/dns/main.tf", "# dns, again\n")])
        .await;
    release.send(()).unwrap();
    let late = running.await.unwrap().unwrap();
    let before = w.reply(n).await;
    w.pass().await;
    assert!(
        w.h.store
            .get(&format!("{}{late}", keys::PLAN_SETS))
            .unwrap()
            .is_some()
    );
    assert_eq!(plan_set(&w, n), None);
    assert_eq!(w.reply(n).await, before);
    // its delivery, then: the PR's record and reply are the push's
    let head = w.push_delivered(n).await;
    let current = w.record(n);
    assert_ne!(head, unseen);
    assert_eq!(current.approved, None);
    let body = published(&w, n).await;
    assert!(
        body.contains(&head[..12]) && !body.contains(&late) && !body.contains("Plan set"),
        "{body}"
    );
}

/// An edit of the reply refused by GitHub once a pass put the set on the
/// PR's record is retried by a later pass only while the PR's live head is
/// still the record's: a push between the two, its delivery not come yet,
/// shows no plan of the old head.
#[tokio::test]
async fn a_refused_plan_reply_shows_no_plan_after_a_push() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, _, start) = approved(&mut w, NET_DNS.name).await;
    let set = run(&w, &start, &plans).await.unwrap();
    let before = w.reply(n).await;
    comment_writes(&w, true).await;
    w.pass().await;
    assert_eq!(plan_set(&w, n).map(|s| s.id), Some(set.clone()));
    assert_eq!(w.reply(n).await, before);
    w.push(NET_DNS.name, &[("roots/dns/main.tf", "# dns, again\n")])
        .await;
    comment_writes(&w, false).await;
    w.pass().await;
    let body = w.reply(n).await;
    assert_eq!(body, before);
    assert!(!body.contains(&set) && !body.contains("Plan set"), "{body}");
}

/// Switches the fake's refusal of the bot's comment writes.
async fn comment_writes(w: &RootsWorld, refused: bool) {
    let request = axum::http::Request::post("/_stand/comment-writes")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(axum::body::Body::from(format!("refused={refused}")))
        .unwrap();
    let (status, answer) = w.fake(request).await;
    assert_eq!(status, 200, "{answer}");
}
