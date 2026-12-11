//! The saved plan of a root on Google Cloud (`engineering/roots.md#apply-admission`): its plan
//! and its apply are containers of their own that share no directory, so
//! what the apply runs comes from the Store alone, byte for byte; and the
//! published reply's links open each one's full output.

use axum::{body::Body, http::Request};
use serde_json::{Value, json};

use crate::{
    common::router::send,
    gcp_world::{
        execution,
        roots::{NETWORK, NETWORK_DNS, PLATFORM, Roots, STATES},
        roots_tofu::Ran,
    },
};

/// The commands of `all` whose verb is `verb`, those of `root`.
fn of<'a>(all: &'a [Ran], verb: &str, root: &str) -> &'a Ran {
    let mut found = all.iter().filter(|r| r.verb == verb && r.root() == root);
    let one = found.next().expect(verb);
    assert!(found.next().is_none(), "{root} ran {verb} twice");
    one
}

/// The full output behind the link `[<what>](<link>)` of `root`'s line of
/// the reply `body`, read from `serve` as a browser does.
async fn opened(roots: &Roots, body: &str, root: &str, what: &str) -> String {
    let start = format!("`{root}` (");
    let line = body.lines().find(|l| l.starts_with(&start)).expect(body);
    let (_, rest) = line.split_once(&format!("[{what}](")).expect(line);
    let url = rest.split(')').next().unwrap();
    let path = url.strip_prefix("https://serve.test").expect(url);
    let request = Request::get(path).body(Body::empty()).unwrap();
    let (status, text) = send(roots.serve.router.clone(), request).await;
    assert_eq!(status, 200, "{text}");
    text
}

/// Two roots planned and applied, each run and each pass made by Cloud Run
/// as soon as it is launched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_saved_plan_is_applied_from_the_store_byte_for_byte() {
    let roots = Roots::flowing().await;
    let before = roots.tofu().ran().len();
    let n = roots.open(NETWORK_DNS).await;
    roots.approve(n).await;
    let (plan, returned) = roots.ended().await;
    assert_eq!((plan.args[0].as_str(), returned), ("root-run", Ok(true)));
    let planned = roots.tofu().ran().split_off(before);
    // the passes the run and the approval launched write the reply
    roots.settled().await;
    let offer = roots.reply(n).await;

    let set = roots.record(n).approved.unwrap().sets[0].clone();
    roots.apply(&set.id).await;
    let (apply, returned) = roots.ended().await;
    assert_eq!((apply.args[0].as_str(), returned), ("root-apply", Ok(true)));
    let applied = roots.tofu().ran().split_off(before + planned.len());
    roots.settled().await;
    assert_eq!(roots.states(n).await, ["network: applied", "dns: applied"]);
    let reply = roots.reply(n).await;

    // the apply makes no plan
    let verbs: Vec<&str> = applied.iter().map(|r| r.verb.as_str()).collect();
    assert_eq!(verbs, ["init", "apply", "init", "apply"]);
    for root in ["network", "dns"] {
        let (plan, apply) = (of(&planned, "plan", root), of(&applied, "apply", root));
        // no directory of one is the other's
        let work = |r: &Ran| r.env["TF_DATA_DIR"].clone();
        let container = |r: &Ran| {
            let rest = r.dir.strip_prefix(roots.stand.dir.path()).unwrap();
            rest.components().next().unwrap().as_os_str().to_owned()
        };
        assert_ne!(container(plan), container(apply));
        assert_ne!(work(plan), work(apply));
        let out = plan.args.iter().find_map(|a| a.strip_prefix("-out="));
        let out = out.unwrap();
        let file = apply.args.last().unwrap();
        assert_ne!(out, file);
        // the very plan, the very lock file, the very binary
        assert_eq!(apply.plan, Some(std::fs::read(out).unwrap()));
        assert!(plan.lock.is_some() && plan.lock == apply.lock);
        let init = of(&applied, "init", root);
        assert_eq!(init.lock, plan.lock, "the lock file the init reads");
        assert!(init.args.contains(&"-lockfile=readonly".to_owned()));
        assert_eq!(apply.binary, plan.binary);
        let checksum = sandcastle_core::assets::sha256(&apply.binary);
        assert!(checksum.ends_with(&set.binary.as_ref().unwrap().checksum));
        // the root's own backend, nothing of it overridden
        for ran in planned.iter().chain(&applied).filter(|r| r.root() == root) {
            let given = ran.args.iter().any(|a| a.starts_with("-backend"));
            assert!(!given, "{:?}", ran.args);
            let files = ran.files.iter().map(String::as_str);
            let files: Vec<&str> = files.filter(|f| !f.ends_with(".lock.hcl")).collect();
            assert_eq!(files, ["main.tf"]);
        }
        let state = roots
            .stand
            .google
            .object(STATES, &format!("{root}/default.tfstate"));
        let state: Value = serde_json::from_slice(&state.unwrap().1).unwrap();
        assert_eq!(state["serial"], json!(1));

        for (body, what, verb) in [
            (&offer, "full output", "plan"),
            (&reply, "apply output", "apply"),
        ] {
            let output = opened(&roots, body, root, what).await;
            for line in ["first line", "line 2", "line 100"] {
                let shown = (output.lines()).any(|l| {
                    l.starts_with(&format!("{verb} ")) && l.ends_with(&format!("of {root}: {line}"))
                });
                assert!(shown, "{root} {what} {line}: {output}");
            }
        }
    }
}

/// Every run is given one token, its own repository's contents to read and
/// nothing more; a drift run one per repository.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_saved_plan_is_made_and_applied_on_a_token_that_only_reads() {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK).await;
    roots.approve(n).await;
    roots.pass().await;
    let [plan] = roots.executions("root-run").try_into().unwrap();
    assert_eq!(roots.run(&plan).await, Ok(true));
    roots.pass().await;
    let set = roots.record(n).approved.unwrap().sets[0].id.clone();
    roots.apply(&set).await;
    roots.pass().await;
    let [apply] = roots.executions("root-apply").try_into().unwrap();
    assert_eq!(roots.run(&apply).await, Ok(true));
    let [drift] = roots.executions("drift-run").try_into().unwrap();

    for ran in [plan, apply, drift] {
        assert_eq!(ran.env.len(), 1, "{:?}", ran.env);
    }
    // a container reads the code with the token it was given: one each
    let tokens = roots.stand.tokens().await;
    let reads = |t: &&Value| {
        let reads = t["reads"].as_array().unwrap().iter();
        let mut asked = reads.filter_map(|r| r["request"].as_str());
        asked.any(|r| r.starts_with(&format!("GET /repos/{PLATFORM}/tarball/")))
    };
    let given: Vec<&Value> = (tokens["tokens"].as_array().unwrap().iter())
        .filter(reads)
        .collect();
    assert_eq!(given.len(), 3, "{tokens:#}");
    for token in given {
        assert!(execution(token), "{token:#}");
        assert_eq!(token["scope"]["repositories"], json!([PLATFORM]));
    }
}
