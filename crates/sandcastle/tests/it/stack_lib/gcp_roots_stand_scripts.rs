//! What the Google Cloud stand prints for the long-lived roots, run as whoever
//! walks runs it: each printed command alone, from another directory, in an
//! environment holding nothing of the start, on the world of
//! `gcp_roots_stand`. The runs of the roots job are the harness's, with the
//! `IaC` runner doubled; its executions are what `gcloud` lists.

use std::{collections::BTreeMap, sync::Arc};

use serde_json::{Value, json};

use super::Command;
use super::gcp::A;
use super::gcp_roots_stand::{CREDENTIAL, GITHUB, REPO, Roots, STATES, printed, token};
use super::gcp_shims::Shims;
use super::gcp_stand::{output, read};
use crate::common::root_plans::FakePlans;

/// Two resources an apply makes, as `terraform_data` names them.
const MADE: [&str; 2] = [
    "2026ccc7-520e-7896-85d2-e66341eb885b",
    "fc7cc070-1e80-b6ac-84b4-965e5677dbf3",
];

/// The stand started, and what it printed.
struct Walk {
    w: Roots,
    env: BTreeMap<String, String>,
    plans: Arc<FakePlans>,
}

impl Walk {
    async fn started() -> Self {
        let w = Roots::new().await;
        let env = printed(&w.shims, &w.up());
        Self {
            w,
            env,
            plans: FakePlans::new(),
        }
    }

    /// Runs the printed command `SANDCASTLE_GCP_<key>`, its placeholders
    /// replaced as `given`: its code, stdout and stderr.
    fn run(&self, key: &str, given: &[(&str, &str)]) -> (i32, String, String) {
        let printed = self.env[&format!("SANDCASTLE_GCP_{key}")].clone();
        let command = (given.iter()).fold(printed, |text, (from, to)| text.replace(from, to));
        let run = || {
            Command::new("/bin/bash")
                .args(["-c", &command])
                .current_dir("/")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .output()
        };
        let out = tokio::task::block_in_place(run).unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap().trim().to_owned();
        (
            out.status.code().unwrap(),
            text(out.stdout),
            text(out.stderr),
        )
    }

    /// [`Self::run`], which must succeed: its stdout.
    fn ok(&self, key: &str, given: &[(&str, &str)]) -> String {
        let (code, out, err) = self.run(key, given);
        assert_eq!(code, 0, "{key}: {out} {err}");
        out
    }

    async fn pass(&self) {
        sandcastle_server::reconcile(&self.w.f.ops).await;
    }

    /// What the apply that makes the resource `id` of the PR's `network`
    /// reads: the seconds it waits.
    async fn waits(&self, id: &str) -> u64 {
        let code = self.w.code("network-app-change", "network").await;
        let (_, after) = code.split_once("address = \"").expect("the address");
        let address = after.split_once('"').unwrap().0;
        let path = address.strip_prefix(GITHUB).expect(address);
        let path = path.replace("${terraform_data.network.id}", id);
        let (status, state) = self.w.f.read(&path).await;
        assert_eq!(status, 200, "{state}");
        state["outputs"]["seconds"]["value"].as_u64().unwrap()
    }

    /// The calls of `gcloud` made since `before` (a log), credentials' own
    /// apart.
    fn called(&self, before: &str) -> Vec<String> {
        let log = self.w.shims.log("gcloud");
        let lines = log[before.len()..].lines().map(str::to_owned);
        lines.collect()
    }
}

/// An execution of the roots job that runs `verb`, as `gcloud` lists it.
fn execution(name: &str, verb: &str, run: &str, ended: bool) -> Value {
    let args = [
        "--settings",
        "/secrets/settings/settings.yaml",
        "--run",
        run,
    ];
    let args: Vec<&str> = (std::iter::once(verb).chain(args))
        .chain(["--launch", "k"])
        .collect();
    let mut status = json!({"startTime": "2026-12-10T10:00:00Z"});
    if ended {
        status["completionTime"] = "2026-12-10T10:01:00Z".into();
    }
    json!({
        "metadata": {"name": name},
        "spec": {"template": {"spec": {"containers": [{"args": args}]}}},
        "status": status,
    })
}

/// Criterion 13: the printed commands do what they say on this stand, each
/// with access of its own: the approver logs in, approves the PR and applies
/// its plan; the slow apply reaches one apply; the interrupt cancels the
/// running apply's execution alone, and says what to run first while none
/// runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gcp_roots_stand_walks_to_an_interrupted_apply() {
    let w = Walk::started().await;
    assert!(
        w.ok("APPROVER_LOGIN", &[])
            .ends_with("logged in as demo-approver")
    );
    w.ok("ROOTS_BOTH_APPROVE", &[]);
    w.pass().await;
    let start = w.w.h.executor.roots.lock().unwrap()[0].clone();
    let run = w.w.f.root_run(&w.w.h, &start, REPO, &w.plans);
    let set = run.run(&start.run).await.unwrap().expect("its plan set");
    w.pass().await;

    // nothing to interrupt: a plan run, an apply that ended
    let executions = |all: &[Value]| w.w.shims.answer("executions", &json!(all).to_string());
    let others = [
        execution("x-plan", "root-run", &start.run, false),
        execution("x-ended", "root-apply", "0123456789abcdef", true),
    ];
    executions(&others);
    let before = w.w.shims.log("gcloud");
    let (code, _, err) = w.run("ROOTS_INTERRUPT", &[]);
    assert_eq!(code, 1, "{err}");
    let (slow, cli) = (
        &w.env["SANDCASTLE_GCP_ROOTS_SLOW_APPLY"],
        &w.env["SANDCASTLE_GCP_APPROVER_CLI"],
    );
    let first = format!(
        "roots-interrupt: no apply run of {A} runs: first arm the slow apply ({slow}), then apply \
         a plan set that has changes ({cli} apply <plan-set-id>, the id from the PR's reply), then \
         interrupt it"
    );
    assert_eq!(err, first);
    let list = format!(
        "run jobs executions list --job={} --project=fixmate-r0 --region=europe-west1 --format=json",
        output("roots_job")
    );
    assert_eq!(w.called(&before), std::slice::from_ref(&list));

    // the armed slow apply reaches one apply of the job
    assert_eq!(w.waits(MADE[0]).await, 0);
    w.ok("ROOTS_SLOW_APPLY", &[]);
    w.ok("ROOTS_BOTH_APPLY", &[("<plan-set-id>", &set)]);
    w.pass().await;
    let applies = w.w.h.executor.applies.lock().unwrap().clone();
    let runs: Vec<&str> = applies.iter().map(|a| a.run.as_str()).collect();
    assert_eq!(runs, [set.as_str()]);
    assert_eq!(w.waits(MADE[0]).await, 0, "a plan of what is unchanged");
    assert_eq!(w.waits(MADE[1]).await, 300);

    // armed anew, the interrupt takes it back
    w.ok("ROOTS_SLOW_APPLY", &[]);
    let running = execution("x-apply", "root-apply", &set, false);
    executions(&[&others[..], &[running]].concat());
    let before = w.w.shims.log("gcloud");
    let (code, _, err) = w.run("ROOTS_INTERRUPT", &[]);
    assert_eq!(code, 0, "{err}");
    let cancel =
        "run jobs executions cancel x-apply --project=fixmate-r0 --region=europe-west1 --quiet";
    assert_eq!(w.called(&before), [list, cancel.into()]);
    assert_eq!(w.waits("c74fe9c4-5a28-353d-2bdc-f9fabaccc225").await, 0);

    // the run dead, the next pass reads its apply interrupted, and the
    // approver's unlock has it planned again
    w.w.h.executor.kill(&applies[0].id);
    w.pass().await;
    let status = w.ok("ROOTS_BOTH_STATUS", &[]);
    assert!(status.contains("apply_interrupted"), "{status}");
    let unlocked = w.ok("ROOTS_UNLOCK_NETWORK", &[]);
    assert!(unlocked.contains("replanned: true"), "{unlocked}");
    kept_out_of_arguments(&w);
}

/// The rest of the printed commands: the drift script applies the root it is
/// given on this stand's bucket under the roots identity, the reconcile
/// script runs and waits for this stand's job, the fake GitHub's controls and
/// the comments act with the stand's credential and its accounts' tokens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gcp_roots_stand_scripts_hold_their_access() {
    let w = Walk::started().await;
    let before = w.w.shims.log("gcloud");
    let applied = w.w.shims.log("tofu").len();
    w.ok("ROOTS_DRIFT_APP", &[]);
    w.ok("RECONCILE", &[]);
    let project = "--project=fixmate-r0 --region=europe-west1";
    assert_eq!(
        w.called(&before),
        [
            format!(
                "auth print-access-token --impersonate-service-account={}",
                output("roots_account")
            ),
            format!(
                "auth print-access-token --impersonate-service-account={}",
                output("roots_account")
            ),
            format!(
                "run jobs execute {} {project} --wait",
                output("reconcile_job")
            ),
        ]
    );
    let tofu = w.w.shims.log("tofu")[applied..].to_owned();
    let verbs: Vec<_> = tofu.lines().map(|l| l.split(' ').nth(1).unwrap()).collect();
    assert_eq!(verbs, ["init", "apply"], "{tofu}");
    let dir = w.w.shims.dir.path();
    let tokens = read(dir.join("tofu-token.log"));
    let as_roots = format!("ya29.as-{}", output("roots_account"));
    let last: Vec<_> = tokens.lines().rev().take(2).collect();
    assert_eq!(
        last,
        [format!("apply {as_roots}"), format!("init {as_roots}")]
    );
    let code = read(dir.join("applied.tf"));
    let backend = format!("bucket = \"{STATES}\"\n    prefix = \"app\"\n");
    assert!(code.contains(&backend), "{code}");
    assert!(
        code.contains(", changed by hand outside Sandcastle\""),
        "{code}"
    );
    assert!(!code.contains("terraform_remote_state"), "{code}");

    w.ok("APPROVER_LOGIN", &[]);
    let status = w.ok("ROOTS_BOTH_STATUS", &[]);
    assert!(
        status.contains("network") && status.contains("app"),
        "{status}"
    );
    let pull = format!("/repos/{REPO}/pulls/2");
    let head = w.w.f.read(&pull).await.1["head"]["sha"].clone();
    w.ok("ROOTS_BOTH_PUSH", &[]);
    assert_ne!(w.w.f.read(&pull).await.1["head"]["sha"], head);
    w.ok("ROOTS_NETWORK_HAND_MERGE", &[]);
    let merged = w.w.f.read(&format!("/repos/{REPO}/pulls/1")).await.1;
    assert_eq!(merged["merged"], true, "{merged}");
    w.plans.drifted.lock().unwrap().push("roots/app".into());
    let planned = w.ok("ROOTS_DRIFT_PLAN", &[]);
    let start = w.w.h.executor.drifts.lock().unwrap()[0].clone();
    assert!(planned.contains(&start.run), "{planned}");
    let run = w.w.f.drift_run(&w.w.h, &start, &w.plans);
    assert!(run.run(&start.run).await.unwrap());
    let given = [("<run>", start.run.as_str()), ("<root>", "app")];
    let read = w.ok("ROOTS_DRIFT_OUTPUT", &given);
    assert!(read.contains("state: drifted"), "{read}");
    for (key, author) in [
        ("ROOTS_UNLOCK_APP_POST_COMMENT", "demo-approver"),
        ("ROOTS_UNLOCK_APP_POST_COMMENT_OUTSIDER", "demo-outsider"),
    ] {
        let posted: Value = serde_json::from_str(&w.ok(key, &[])).unwrap();
        assert_eq!(posted["user"]["login"], author);
        assert_eq!(posted["body"], format!("sandcastle unlock-root {REPO} app"));
    }
    kept_out_of_arguments(&w);
}

/// No credential or token of the stand is in the arguments of a call.
fn kept_out_of_arguments(w: &Walk) {
    let argv = read(w.w.shims.dir.path().join("curl.argv"));
    for secret in [CREDENTIAL.to_owned(), token("demo-"), "ya29.".into()] {
        assert!(!argv.contains(&secret), "{secret} in {argv}");
    }
}

/// A script finds the tools themselves where the start had mise's shims,
/// which know no version outside a checkout.
#[test]
fn gcp_roots_stand_scripts_run_the_tools_behind_mises_shims() {
    let shims = Shims::new("ya29.t");
    let script = r#"
        source scripts/stack-lib/gcp-roots.sh
        mkdir -p "$D/shims" "$D/real/bin"
        printf '#!/bin/sh\necho "%s/real/bin/$2"\n' "$D" >"$D/mise" && chmod u+x "$D/mise"
        ln -s "$D/mise" "$D/shims/tofu"
        PATH="$D/shims:$PATH"
        scripts_tools"#;
    let dir = shims.dir.path().display().to_string();
    let path = shims.lib(A, &format!("D='{dir}'; {script}"));
    assert!(path.starts_with(&format!("{dir}/real/bin:")), "{path}");
}
