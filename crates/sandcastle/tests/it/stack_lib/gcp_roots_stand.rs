//! The Google Cloud stand's example of the long-lived roots
//! (`scripts/stack-lib/gcp-roots.sh`): `gcp-up.sh` run whole on the shims of
//! `gcp_shims`, its fake GitHub the real one and its `serve` the harness's,
//! both in the test's process, the fake in the stand's mode with the
//! credential and the tokens of the stand's own. What the start opens,
//! publishes and prints (`gcp_roots_stand_scripts`: what the printed commands
//! do).

use std::collections::{BTreeMap, BTreeSet};

use axum::{body::Body, extract::Request};
use sandcastle_core::{basis::Basis, faults::Faults, roots::RootPr};
use sandcastle_local::fake_github::{BOTS, USERS};
use serde_json::{Value, json};

use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, P, SHARED, output, read};
use super::{Command, ROOT, Stand as LocalStand};
use crate::{
    common::{Extra, Harness, OnFake, roots_world::settings, send},
    gcp_world::{PROJECT, SHARED_STATE, Stand, walk::ready},
};

/// The example's repository, and the bucket of its roots' states.
pub(super) const REPO: &str = "demo/platform";
pub(super) const STATES: &str = "sc-e4edd498-roots-state-123456789012";
pub(super) const GITHUB: &str = "https://sc-e4edd498-github-123456789012.europe-west1.run.app";
/// The stand's credential for its fake GitHub.
pub(super) const CREDENTIAL: &str = "the-credential-of-the-stand";
/// The secrets whose files are the code of the example's branches.
pub(super) const CODE: [&str; 4] = [
    "roots-network",
    "roots-app",
    "roots-network-change",
    "roots-app-change",
];

/// The stand's own GitHub token of the demo account `login`.
pub(super) fn token(login: &str) -> String {
    format!("gho_of_the_stand_{}", login.trim_end_matches("[bot]"))
}

/// A stand on the shims whose fake GitHub and `serve` run in the test.
pub(super) struct Roots {
    pub(super) shims: Shims,
    pub(super) h: Harness,
    pub(super) f: OnFake,
}

impl Roots {
    /// The stand's secrets made by an earlier start, its fake GitHub up with
    /// the repositories the image serves with them, the seeded config current.
    pub(super) async fn new() -> Self {
        let shims = Shims::new("ya29.t");
        shims.answer("apis", APIS);
        let secrets = shims.stand("fixmate-r0", A).join("secrets");
        std::fs::create_dir_all(&secrets).unwrap();
        let tokens: String = (USERS.iter().chain(&BOTS))
            .map(|(login, _)| [login, " ", &token(login), "\n"].concat())
            .collect();
        std::fs::write(secrets.join("stand-credential"), CREDENTIAL).unwrap();
        std::fs::write(secrets.join("github-tokens"), &tokens).unwrap();
        let (runtime, source) = (output("runtime_account"), output("source_bucket"));
        shims.lib(
            A,
            &format!(
                "source scripts/stack-lib/gcp-roots.sh
                 SANDCASTLE_GCP_ROOTS_STATE_BUCKET={STATES} SANDCASTLE_GCP_GITHUB_URL={GITHUB}
                 gcp_platform '{0}' && gcp_control {runtime} {source} {SHARED} >'{0}/control'",
                secrets.display()
            ),
        );
        let config = read(secrets.join("control"));
        let platform = image(shims.dir.path(), &secrets);
        let h = Harness::new();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let stand = sandcastle_local::fake_github::Stand::new(CREDENTIAL.into(), &tokens);
        let extra = Extra {
            config: Some(Box::new(move |_| config)),
            also: Some(platform),
            stand: Some(stand.unwrap()),
            ..Extra::default()
        };
        let f = OnFake::serve_with(&h, settings(&h, &format!("{url}/")), listener, extra).await;
        std::fs::write(shims.dir.path().join("github"), &f.base).unwrap();
        std::fs::write(shims.dir.path().join("outputs/public_url"), url).unwrap();
        Self { shims, h, f }
    }

    /// `gcp-up.sh` run to its end: the lines it printed.
    pub(super) fn up(&self) -> String {
        let bin = env!("CARGO_BIN_EXE_sandcastle");
        let up = format!("SANDCASTLE_BIN='{bin}' scripts/gcp-up.sh");
        let run = || self.shims.run(A, Some("fixmate-r0"), &up);
        let (code, out, err) = tokio::task::block_in_place(run);
        assert_eq!(code, 0, "{err}");
        out
    }

    /// The record of PR `number` in `serve`'s Store.
    pub(super) fn record(&self, number: u64) -> RootPr {
        let basis = Basis {
            repo: REPO.into(),
            number,
        };
        let read = sandcastle_core::roots::read(&*self.h.store, &basis);
        read.unwrap().expect("the PR's record").1
    }

    /// The code of `root` as the fake GitHub serves it on `branch`.
    pub(super) async fn code(&self, branch: &str, root: &str) -> String {
        let path = format!("/repos/{REPO}/contents/roots/{root}/main.tf?ref={branch}");
        let request = Request::get(path).header("accept", "application/vnd.github.raw+json");
        let request = request.body(Body::empty()).unwrap();
        let (status, text) = send(self.f.fake.clone(), request).await;
        assert_eq!(status, 200, "{text}");
        text
    }
}

/// The repositories the image serves beside the demo's, made by the
/// `Dockerfile`'s own commands, with each secret `<file>` of `secrets`
/// mounted as Cloud Run mounts it: their directory under `dir`.
fn image(dir: &std::path::Path, secrets: &std::path::Path) -> std::path::PathBuf {
    let mounts = dir.join("mounts");
    for name in CODE {
        std::fs::create_dir_all(mounts.join(name)).unwrap();
        std::os::unix::fs::symlink(secrets.join(name), mounts.join(name).join(name)).unwrap();
    }
    let dockerfile = read(format!("{ROOT}/bootstrap/gcp/Dockerfile"));
    let (_, after) = dockerfile
        .split_once("COPY demo/repos /stand/repos\nRUN ")
        .unwrap();
    let (run, _) = after.split_once("\nENTRYPOINT").unwrap();
    let served = dir.join("control");
    let run = run
        .replace("/stand/control", &served.display().to_string())
        .replace("/secrets/", &format!("{}/", mounts.display()));
    let made = Command::new("sh").args(["-ec", &run]).status().unwrap();
    assert!(made.success());
    // the test writes the control repository itself
    std::fs::remove_dir_all(served.join("demo/control")).unwrap();
    served
}

/// The `KEY=value` lines of `out`, each value as bash reads it.
pub(super) fn printed(shims: &Shims, out: &str) -> BTreeMap<String, String> {
    let file = shims.dir.path().join("printed");
    std::fs::write(&file, out).unwrap();
    let script = format!(
        r#"source '{0}'; for k in $(grep -oE '^[A-Z_]+=' '{0}'); do k="${{k%=}}"; printf '%s=%s\n' "$k" "${{!k}}"; done"#,
        file.display()
    );
    let (code, values, err) = shims.run(A, None, &script);
    assert_eq!(code, 0, "{err}");
    let values = values.lines().map(|l| l.split_once('=').unwrap());
    values.map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

/// The start opens both PRs of the example on its fake GitHub, whose
/// branches declare the stand's bucket and each root's prefix, and prints
/// the example's lines under the stand's own names; a second start finds the
/// PRs open, opens none and prints the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gcp_roots_stand() {
    let w = Roots::new().await;
    let pulls = format!("/repos/{REPO}/pulls?state=all");
    assert_eq!(w.f.read(&pulls).await.1, json!([]));
    let out = w.up();
    let opened = w.f.read(&pulls).await.1;
    let heads: BTreeSet<&str> = (opened.as_array().unwrap().iter())
        .map(|p| p["head"]["ref"].as_str().unwrap())
        .collect();
    assert_eq!(
        heads,
        BTreeSet::from(["network-change", "network-app-change"])
    );

    states_are_the_stands(&w);
    // what it serves is what the start uploaded
    let secrets = w.shims.stand("fixmate-r0", A).join("secrets");
    for (branch, root, secret) in [
        ("main", "network", "roots-network"),
        ("main", "app", "roots-app"),
        ("network-change", "network", "roots-network-change"),
        ("network-app-change", "network", "roots-network-change"),
        ("network-app-change", "app", "roots-app-change"),
    ] {
        let code = w.code(branch, root).await;
        assert_eq!(code, read(secrets.join(secret)), "{branch} {root}");
        let backend = format!(
            "terraform {{\n  backend \"gcs\" {{\n    bucket = \"{STATES}\"\n    prefix = \"{root}\"\n  }}\n}}\n"
        );
        assert!(code.starts_with(&backend), "{code}");
        assert!(
            code.contains("\ndata \"terraform_remote_state\" \"wait\" {\n"),
            "{code}"
        );
        assert!(!code.contains("$'"), "{code}");
    }
    lines(&w, &out);

    let again = w.up();
    assert_eq!(w.f.read(&pulls).await.1, opened);
    let example = |out: &str| -> Vec<String> {
        let lines = out.lines().filter(|l| l.contains("SANDCASTLE_GCP_ROOTS_"));
        lines.map(str::to_owned).collect()
    };
    assert_eq!(example(&again), example(&out));
}

/// The roots' states are in a bucket of the stand's own, labelled from its
/// creation and given to the bootstrap with one prefix per root; the stand's
/// account may act as the roots identity.
fn states_are_the_stands(w: &Roots) {
    let gcloud = w.shims.log("gcloud");
    let created = format!(
        "storage buckets create gs://{STATES} {P} --location=europe-west1 \
         --uniform-bucket-level-access --public-access-prevention --soft-delete-duration=0 \
         --labels=sandcastle-stand={A}"
    );
    let granted = format!(
        "iam service-accounts add-iam-policy-binding {} {P} --member=user:stand@example.com \
         --role=roles/iam.serviceAccountTokenCreator --condition=None",
        output("roots_account")
    );
    for call in [created, granted] {
        assert!(gcloud.lines().any(|l| l == call), "{call} in {gcloud}");
    }
    let dir = w.shims.stand("fixmate-r0", A);
    let vars: Value = serde_json::from_str(&read(dir.join("stand.tfvars.json"))).unwrap();
    let prefixes = ["network", "app"].map(|root| format!("gs://{STATES}/{root}"));
    assert_eq!(vars["root_states"], json!(prefixes));
    // it exists before the bootstrap grants it
    let up = read(format!("{ROOT}/scripts/gcp-up.sh"));
    let at = |s: &str| up.find(s).unwrap_or_else(|| panic!("{s}"));
    assert!(at("own_bucket \"$SANDCASTLE_GCP_ROOTS_STATE_BUCKET\"") < at("<<JSON"));
}

/// Every line of the example is printed, each PR's with its number and
/// approval id, under names no line of the local stand has; none holds the
/// stand's credential or a GitHub token.
fn lines(w: &Roots, out: &str) {
    let env = printed(&w.shims, out);
    assert!(
        env.keys().all(|k| k.starts_with("SANDCASTLE_GCP_")),
        "{out}"
    );
    let local = LocalStand::new()
        .lib("stack_env 1 http://gh tok reg; roots_commands 2")
        .1;
    assert!(local.contains("SANDCASTLE_ROOTS_SLOW_APPLY="), "{local}");
    assert!(!local.contains("SANDCASTLE_GCP_"), "{local}");

    let bin = w.shims.stand("fixmate-r0", A).join("bin");
    let path = |name: &str| bin.join(name).display().to_string();
    let (cli, post, comment) = (path("approver-cli"), path("github-post"), path("comment"));
    let mut expected: BTreeMap<String, String> = [
        ("APPROVER_CLI", cli.clone()),
        ("APPROVER_LOGIN", path("approver-login")),
        ("RECONCILE", path("reconcile")),
        ("ROOTS_JOB", output("roots_job").into()),
        ("ROOTS_IDENTITY", output("roots_account").into()),
        ("ROOTS_STATE_BUCKET", STATES.into()),
        ("ROOTS_CPU", "1".into()),
        ("ROOTS_MEMORY", "512Mi".into()),
        ("ROOTS_SLOW_APPLY", path("roots-slow")),
        ("ROOTS_INTERRUPT", path("roots-interrupt")),
        ("ROOTS_DRIFT_PLAN", format!("{cli} drift-plan")),
        (
            "ROOTS_DRIFT_OUTPUT",
            format!("{cli} drift-plan <run> <root>"),
        ),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value))
    .collect();
    let secrets = w.shims.stand("fixmate-r0", A).join("secrets");
    let credential = std::fs::read_to_string(secrets.join("stand-credential")).unwrap();
    for (n, stem) in [(1, "NETWORK"), (2, "BOTH")] {
        let stand = format!("{post} /_stand/repos/{REPO}/pulls/{n}");
        let id = w.record(n).approval.expect("an approval id");
        expected.extend(
            [
                (
                    "PAGE",
                    format!("'{GITHUB}/{REPO}/pull/{n}?stand={credential}'"),
                ),
                ("STATUS", format!("{cli} roots {REPO}#{n}")),
                ("APPROVE", format!("{cli} approve {id}")),
                ("APPLY", format!("{cli} apply <plan-set-id>")),
                ("APPLY_COMMENT", "sandcastle apply <plan-set-id>".into()),
                ("PUSH", format!("{stand}/push")),
                (
                    "HAND_MERGE",
                    format!("{stand}/merge -d merge_method=squash"),
                ),
            ]
            .map(|(key, value)| (format!("ROOTS_{stem}_{key}"), value)),
        );
    }
    for (root, stem) in [("network", "NETWORK"), ("app", "APP")] {
        let unlock = format!("sandcastle unlock-root {REPO} {root}");
        let by = |who: &str| format!("{comment} {who} \"{REPO}#2\" \"{unlock}\"");
        expected.extend(
            [
                (
                    format!("UNLOCK_{stem}"),
                    format!("{cli} unlock-root {REPO} {root}"),
                ),
                (format!("UNLOCK_{stem}_COMMENT"), unlock.clone()),
                (format!("UNLOCK_{stem}_POST_COMMENT"), by("demo-approver")),
                (
                    format!("UNLOCK_{stem}_POST_COMMENT_OUTSIDER"),
                    by("demo-outsider"),
                ),
                (
                    format!("DRIFT_{stem}"),
                    format!("{} {root}", path("roots-drift")),
                ),
            ]
            .map(|(key, value)| (format!("ROOTS_{key}"), value)),
        );
    }
    let of_roots = |key: &str| {
        let names = ["ROOTS_", "APPROVER_CLI", "APPROVER_LOGIN", "RECONCILE"];
        key.starts_with(names[0]) || names[1..].contains(&key)
    };
    let shown: BTreeMap<String, String> = (env.iter())
        .map(|(key, value)| (key["SANDCASTLE_GCP_".len()..].to_owned(), value.clone()))
        .filter(|(key, _)| of_roots(key))
        .collect();
    assert_eq!(shown, expected);
    // the scripts hold the credential themselves; a page's link carries it
    let scripts = shown.iter().filter(|(key, _)| !key.ends_with("_PAGE"));
    for (_, value) in scripts {
        assert!(
            !value.contains(CREDENTIAL) && !value.contains("gho_"),
            "{value}"
        );
    }
}

/// The seeded config, the roots and their repository in it, still stages the
/// stand's two services: a create of it is approved and ready.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_stand_still_stages_the_two_services() {
    let shims = Shims::new("ya29.t");
    let seeded = format!("gcp_control r@p s {SHARED_STATE}");
    let secret = "sc-e4edd498-env-demo-secret";
    // a secret the world's settings grant
    let config = shims.lib(A, &seeded).replace(secret, "demo-key");
    assert!(config.contains("\nroots:\n"), "{config}");
    let stand = Stand::new(&config).await;
    stand.google.secrets.add(PROJECT, "demo-key", "value");
    stand.share(SHARED_STATE, "hello");
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let result = ready(&stand, &serve, "both", json!({})).await;
    let urls: Vec<&str> = result.urls.keys().map(String::as_str).collect();
    assert_eq!(urls, ["hello", "site"], "{result:?}");
}
