//! What the Google Cloud stand says of its run, with the shims of
//! `gcp_shims`: the project's spend against its limit before anything
//! starts, the TTL, the reconcile and Scheduler jobs, the image's build and
//! the deployed sizes `gcp-up.sh` prints, and the inventory and the spend
//! `gcp-down.sh` prints after its teardown.

use std::collections::BTreeMap;

use super::gcp::{A, B};
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, gcp_up, output, read};

/// The `KEY=value` lines of `out`, unquoted by bash.
fn env(shims: &Shims, out: &str) -> BTreeMap<String, String> {
    let file = shims.dir.path().join("printed.env");
    std::fs::write(&file, out).unwrap();
    let keys: Vec<_> = out
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, _)| k)
        .collect();
    let script = format!(
        r#"source '{}'; for k in {}; do printf '%s=%s\n' "$k" "${{!k}}"; done"#,
        file.display(),
        keys.join(" ")
    );
    let (code, values, err) = shims.run(A, None, &script);
    assert_eq!(code, 0, "{err}");
    values
        .lines()
        .map(|l| l.split_once('=').unwrap())
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// The spend's lines: two amounts in dollars, which part is estimated, the
/// limit.
fn assert_spend(env: &BTreeMap<String, String>, limit: &str) {
    let amount = |key: &str| {
        let v = &env[key];
        let (dollars, cents) = v.split_once('.').unwrap_or_else(|| panic!("{key}={v}"));
        assert!(
            dollars.parse::<u32>().is_ok() && cents.len() == 2 && cents.parse::<u8>().is_ok(),
            "{key}={v}"
        );
        v.parse::<f64>().unwrap()
    };
    assert!(amount("SANDCASTLE_GCP_SPEND_ESTIMATED") <= amount("SANDCASTLE_GCP_SPEND"));
    let source = env["SANDCASTLE_GCP_SPEND_SOURCE"].as_str();
    assert!(
        ["billing", "billing+estimate", "estimate"].contains(&source),
        "{source}"
    );
    assert_eq!(env["SANDCASTLE_GCP_SPEND_LIMIT"], limit);
}

#[test]
fn gcp_up_prints_the_spend_the_jobs_the_build_and_the_sizes() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let up = "env -u SANDCASTLE_TTL SANDCASTLE_GCP_SPEND_LIMIT=4.5 SANDCASTLE_GCP_CONVERGE_MEMORY=2Gi \
              SANDCASTLE_GCP_GITHUB_MEMORY=1Gi scripts/gcp-up.sh";
    let (code, out, err) = shims.run(A, Some("fixmate-r0"), up);
    assert_eq!(code, 0, "{err}");
    // the spend is said before anything is made
    let said = err.find("the spend of fixmate-r0 so far is $").expect(&err);
    assert!(said < err.find("building").expect(&err), "{err}");
    assert!(err.contains("of the limit $4.50 ("), "{err}");
    let printed = env(&shims, &out);
    assert_spend(&printed, "4.50");
    let dir = shims.stand("fixmate-r0", A);
    let image = read(dir.join("image"));
    let expected = [
        ("SANDCASTLE_GCP_STAGINGS", "6"),
        ("SANDCASTLE_GCP_RECONCILE_JOB", output("reconcile_job")),
        ("SANDCASTLE_GCP_SCHEDULER_JOB", output("scheduler_job")),
        ("SANDCASTLE_GCP_CONVERGE_JOB", output("converge_job")),
        ("SANDCASTLE_GCP_IMAGE", image.trim()),
        ("SANDCASTLE_GCP_IMAGE_BUILD", "built"),
        ("SANDCASTLE_GCP_SERVE_CPU", output("serve_cpu")),
        ("SANDCASTLE_GCP_SERVE_MEMORY", output("serve_memory")),
        ("SANDCASTLE_GCP_RECONCILE_CPU", output("reconcile_cpu")),
        (
            "SANDCASTLE_GCP_RECONCILE_MEMORY",
            output("reconcile_memory"),
        ),
        ("SANDCASTLE_GCP_CONVERGE_CPU", output("converge_cpu")),
        ("SANDCASTLE_GCP_CONVERGE_MEMORY", "2Gi"),
        ("SANDCASTLE_GCP_GITHUB_CPU", "1"),
        ("SANDCASTLE_GCP_GITHUB_MEMORY", "1Gi"),
    ];
    for (key, value) in expected {
        assert_eq!(printed[key], value, "{key}");
    }
    let build = |printed: &BTreeMap<String, String>| {
        let id = &printed["SANDCASTLE_GCP_IMAGE_BUILD_ID"];
        let took = &printed["SANDCASTLE_GCP_IMAGE_BUILD_DURATION"];
        assert!(id == RUN || id == "unknown", "{id}");
        assert!(seconds(took) || took == "unknown", "{took}");
    };
    build(&printed);
    // the module gets the overrides set, and no other; the fake GitHub its own
    let vars: serde_json::Value =
        serde_json::from_str(&read(dir.join("stand.tfvars.json"))).unwrap();
    assert_eq!(vars["converge_memory"], "2Gi");
    for unset in [
        "serve_cpu",
        "serve_memory",
        "reconcile_cpu",
        "reconcile_memory",
        "converge_cpu",
    ] {
        assert!(vars.get(unset).is_none(), "{unset}");
    }
    let github: serde_yaml::Value = serde_yaml::from_str(&read(dir.join("github.yaml"))).unwrap();
    let limits = &github["spec"]["template"]["spec"]["containers"][0]["resources"]["limits"];
    assert_eq!(
        (&limits["cpu"], &limits["memory"]),
        (&"1".into(), &"1Gi".into())
    );

    // again: the same inputs, the image reused, its build named
    let (code, out, err) = shims.run(
        A,
        Some("fixmate-r0"),
        "env -u SANDCASTLE_TTL scripts/gcp-up.sh",
    );
    assert_eq!(code, 0, "{err}");
    let again = env(&shims, &out);
    assert_eq!(again["SANDCASTLE_GCP_IMAGE_BUILD"], "reused");
    // the override unset, the module's default is deployed again
    assert_eq!(again["SANDCASTLE_GCP_CONVERGE_MEMORY"], "1Gi");
    assert_eq!(again["SANDCASTLE_GCP_GITHUB_MEMORY"], "512Mi");
    assert_spend(&again, "10.00");
    build(&again);
}

/// A limit that is no lowering of $10, or a malformed size,
/// starts nothing: neither stand, no call to Google Cloud.
#[test]
fn a_limit_above_ten_or_a_bad_size_starts_nothing() {
    for (variable, value) in [
        ("SANDCASTLE_GCP_SPEND_LIMIT", "10.01"),
        ("SANDCASTLE_GCP_SPEND_LIMIT", "0"),
        ("SANDCASTLE_GCP_SPEND_LIMIT", "ten"),
        ("SANDCASTLE_GCP_SERVE_MEMORY", "lots"),
        ("SANDCASTLE_GCP_GITHUB_CPU", ""),
    ] {
        for script in ["scripts/stack-up.sh", "scripts/gcp-up.sh"] {
            let shims = Shims::new("ya29.t");
            let (code, out, err) = shims.run(
                A,
                Some("fixmate-r0"),
                &format!("{variable}='{value}' {script}"),
            );
            assert_eq!(
                (code, out.as_str()),
                (2, ""),
                "{variable}={value} {script}: {err}"
            );
            assert!(err.contains(variable), "{err}");
            assert_eq!(shims.log("gcloud"), "", "{script}");
            assert!(!shims.dir.path().join("sandcastle").exists(), "{script}");
        }
    }
}

/// Runs `script` after the stand's libraries, `gcp_spend` answering `spend`
/// (a failure for `None`), the limit `limit`: its code and stderr.
fn checked(limit: &str, spend: Option<&str>, script: &str) -> (i32, String) {
    let answer = spend.map_or_else(|| "return 1".to_owned(), |s| format!("echo '{s}'"));
    let (code, _, err) = Shims::new("ya29.t").run(
        A,
        Some("fixmate-r0"),
        &format!(
            "SANDCASTLE_GCP_SPEND_LIMIT={limit}; source scripts/stack-lib.sh; source scripts/stack-lib/gcp.sh
             gcp_spend() {{ {answer}; }}; {script}"
        ),
    );
    (code, err)
}

#[test]
fn the_spend_refuses_at_the_limit_and_when_it_cannot_be_measured() {
    let (code, err) = checked(
        "4",
        Some("3.99 0.50 billing+estimate"),
        "gcp_spend_check stack-up",
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        err,
        "stack-up: the spend of fixmate-r0 so far is $3.99 of the limit $4.00 ($0.50 of it estimated at Google's published prices; source: billing+estimate)"
    );
    let (code, err) = checked("4", Some("4.00 4.00 estimate"), "gcp_spend_check stack-up");
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("so far is $4.00 of the limit $4.00"), "{err}");
    assert!(err.ends_with("nothing started"), "{err}");
    for unmeasured in [
        None,
        Some(""),
        Some("0 0 estimate"),
        Some("1.00 0.00 guess"),
        Some("0.00 0.00 billing+estimate estimate"),
        Some("0.00 0.00 estimate\n0.00 0.00 estimate"),
        Some("0.00 0.00 estimates"),
    ] {
        let (code, err) = checked("10", unmeasured, "gcp_spend_check gcp-up");
        assert_eq!(code, 3, "{unmeasured:?}: {err}");
        assert!(err.contains("could not be measured"), "{err}");
        assert!(err.ends_with("nothing started"), "{err}");
    }
}

/// The TTL and expiry interval are the local stand's (the product's
/// defaults unless set); the number of stagings `SANDCASTLE_GCP_STAGINGS`
/// before `SANDCASTLE_STAGINGS`; a malformed one is refused before anything
/// starts.
#[test]
fn the_stands_ttl_is_the_local_stands() {
    let shims = Shims::new("ya29.t");
    let limits = |set: &str| {
        let script = format!(
            "unset SANDCASTLE_GCP_STAGINGS SANDCASTLE_EXPIRY_INTERVAL; {set} source scripts/stack-lib.sh; \
             source scripts/stack-lib/gcp.sh; gcp_control r | grep -o 'ttl: \"[^\"]*\".*stagings: [0-9]*'"
        );
        let (code, out, err) = shims.run(A, Some("fixmate-r0"), &script);
        assert_eq!(code, 0, "{err}");
        out
    };
    let ttl = |set: &str| limits(set).split(',').next().unwrap().to_owned();
    assert_eq!(ttl("unset SANDCASTLE_TTL;"), r#"ttl: "72h""#);
    assert_eq!(ttl("export SANDCASTLE_TTL=2m;"), r#"ttl: "2m""#);
    // a stand's own TTL is not read any more (decision 21)
    let entry = "export SANDCASTLE_STAGINGS=3 SANDCASTLE_GCP_TTL=90m SANDCASTLE_GCP_STAGINGS=10;";
    assert_eq!(
        limits(entry),
        r#"ttl: "72h", expiry_interval: "5m", stagings: 10"#
    );
    for bad in ["SANDCASTLE_TTL=0m", "SANDCASTLE_GCP_STAGINGS=ten"] {
        let script = format!("export {bad}; scripts/gcp-up.sh");
        let (code, _, err) = shims.run(A, Some("fixmate-r0"), &script);
        assert_eq!(code, 2, "{bad}: {err}");
        assert!(shims.log("tofu").is_empty(), "{bad}");
    }
}

/// The control repository's branch two-installations is its config reading
/// demo-second/hello too, and nothing else changed.
#[test]
fn the_two_installations_config_reads_the_second_installations_repository_too() {
    let shims = Shims::new("ya29.t");
    let config = |function: &str| {
        let script =
            format!("source scripts/stack-lib.sh; source scripts/stack-lib/gcp.sh; {function} r");
        let (code, out, err) = shims.run(A, Some("fixmate-r0"), &script);
        assert_eq!(code, 0, "{err}");
        out
    };
    let main = config("gcp_control");
    let repos = "repos: [demo/infra-gcp, demo/hello, demo/site]";
    let two = main.replace(
        repos,
        "repos: [demo/infra-gcp, demo/hello, demo/site, demo-second/hello]",
    );
    assert_ne!(two, main);
    assert_eq!(config("gcp_control_two_installations"), two);
}

/// gcp-down prints what the key still owns by kind, the Scheduler's and
/// the Cloud Run jobs among them, and the spend after its teardown.
#[test]
fn gcp_down_prints_the_inventory_and_the_spend_after_its_teardown() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let cs = "projects/fixmate-r0/locations/europe-west1/jobs";
    shims.answer(
        "schedules",
        &format!("{cs}/sc-e4edd498-tick\tsandcastle-stand={A}\n"),
    );
    shims.answer(
        "jobs",
        &format!("sc-e4edd498-converge\t{A}\nsc-e4edd498-reconcile\t{A}\n"),
    );
    // the instance's tag key (another key's of the same prefix stays)
    shims.answer(
        "tags",
        &format!("sc-e4edd498-instance\tsandcastle-stand={A}\nsc-e4edd498-instance-b\tsandcastle-stand={B}\n"),
    );
    shims.answer(
        "views",
        &format!("sc-e4edd498-jobs\tsandcastle-stand={A}\n"),
    );
    shims.live();
    let (code, out, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 0, "{err}");
    let gcloud = shims.log("gcloud");
    let value = "resource-manager tags values delete fixmate-r0/sc-e4edd498-instance/own --quiet";
    let key = "resource-manager tags keys delete fixmate-r0/sc-e4edd498-instance --quiet";
    assert!(gcloud.find(value).expect(&gcloud) < gcloud.find(key).expect(&gcloud));
    // after the jobs and services its bindings went with
    assert!(gcloud.find("run jobs delete").unwrap() < gcloud.find(value).unwrap());
    assert!(!gcloud.contains("instance-b"), "{gcloud}");
    let printed = env(&shims, &out);
    assert_eq!(
        printed["SANDCASTLE_GCP_INVENTORY"],
        "schedules=0 jobs=0 services=0 tags=0 buckets=0 repositories=0 secrets=0 views=0 accounts=0"
    );
    assert_eq!(printed["SANDCASTLE_GCP_LEFT"], "0");
    assert_spend(&printed, "10.00");
    assert!(
        err.contains("gcp-down: the spend of fixmate-r0 so far is $"),
        "{err}"
    );

    assert!(!shims.stand("fixmate-r0", A).exists());

    // what the key still owns fails it, keeps its directory and is counted
    // and named: a removal that failed, one that said it succeeded while
    // the job is still listed; a kind not listed again leaves LEFT unknown
    for (fail, jobs, left) in [
        (Some("run jobs delete *"), "jobs=1", "1"),
        (None, "jobs=1", "1"),
        (Some("run jobs list *"), "jobs=unknown", "unknown"),
    ] {
        let shims = Shims::new("ya29.t");
        shims.answer("apis", APIS);
        shims.answer("jobs", &format!("sc-e4edd498-reconcile\t{A}\n"));
        if let Some(pattern) = fail {
            shims.fail(pattern);
        }
        let (code, out, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
        assert_eq!(code, 1, "{fail:?}: {err}");
        let printed = env(&shims, &out);
        assert_eq!(printed["SANDCASTLE_GCP_LEFT"], left, "{fail:?}");
        assert!(
            printed["SANDCASTLE_GCP_INVENTORY"].contains(&format!(" {jobs} ")),
            "{fail:?}: {}",
            printed["SANDCASTLE_GCP_INVENTORY"]
        );
        assert_spend(&printed, "10.00");
        assert!(shims.stand("fixmate-r0", A).exists(), "{fail:?}");
        if left == "1" {
            assert!(
                err.contains("still there: jobs sc-e4edd498-reconcile"),
                "{err}"
            );
        }
    }
}

/// stack-up's start of both stands measures the spend once, before either
/// starts: refused, neither starts (a measure inherited from outside is not
/// taken); let through, gcp-up.sh takes that measure and does not measure
/// again, so that it cannot refuse once the local stand runs.
#[test]
fn one_measure_of_the_spend_decides_for_both_stands() {
    let up = |spend: &str, inherited: &str| {
        let shims = Shims::new("ya29.t");
        shims.answer("apis", APIS);
        let local = shims.dir.path().join("local-up");
        let script = format!(
            "export SANDCASTLE_GCP_SPEND_LIMIT=4 {inherited}; unset SANDCASTLE_TTL
             source scripts/stack-lib.sh; source scripts/stack-lib/gcp.sh
             gcp_spend() {{ echo '{spend}'; }}
             gcp_check && gcp_stack_up scripts/gcp-up.sh touch {local:?}"
        );
        let (code, _, err) = shims.run(A, Some("fixmate-r0"), &script);
        (shims, local.exists(), code, err)
    };
    for inherited in ["", "_SANDCASTLE_GCP_SPEND_MEASURED='0.00 0.00 billing'"] {
        let (shims, local, code, err) = up("4.00 0.00 billing", inherited);
        assert_eq!(code, 3, "{err}");
        assert!(
            err.contains("stack-up: the spend of fixmate-r0 so far is $4.00"),
            "{err}"
        );
        assert!(!local, "{inherited}");
        // the token alone (gcp_check), nothing of the project
        assert_eq!(shims.log("gcloud"), "auth print-access-token\n");
        assert!(!shims.stand("fixmate-r0", A).exists());
    }
    let (shims, local, code, err) = up("3.99 0.00 billing", "");
    assert_eq!(code, 0, "{err}");
    assert!(local);
    let dir = shims.stand("fixmate-r0", A);
    let printed = env(&shims, &read(dir.join("gcp.env")));
    assert_eq!(printed["SANDCASTLE_GCP_SPEND"], "3.99");
    assert_eq!(printed["SANDCASTLE_GCP_SPEND_SOURCE"], "billing");
    let log = read(dir.join("stack-up.log"));
    assert!(log.contains("gcp-up: the spend of fixmate-r0 so far is $3.99 of the limit $4.00 ($0.00 of it estimated at Google's published prices; source: billing) (stack-up's measure)"), "{log}");
    // stack-up.sh starts both stands this way, and gcp-up.sh no other
    let stack_up = read(format!("{}/scripts/stack-up.sh", super::ROOT));
    assert!(stack_up.contains(
        r#"gcp_stack_up "$ROOT/scripts/gcp-up.sh" env -u SANDCASTLE_GCP_TEST_PROJECT "$ROOT/scripts/stack-up.sh""#
    ));
    assert_eq!(stack_up.matches("gcp-up.sh").count(), 1, "{stack_up}");
}

/// The Actions run of the image's build (the `gh` shim's).
const RUN: &str = "https://github.com/umum-ai/sandcastle/actions/runs/1";

/// A duration in seconds, such as `431s`.
fn seconds(text: &str) -> bool {
    text.strip_suffix('s')
        .is_some_and(|n| n.parse::<u32>().is_ok())
}

/// The image's build on an up, down, up: the first start has GitHub
/// Actions build it and says its run and how long it waited; after the
/// teardown the next start copies it from ghcr and says it was reused.
#[test]
fn the_images_build_is_said_and_its_reuse_after_a_teardown() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let up = || {
        let (code, out, err) = shims.run(
            A,
            Some("fixmate-r0"),
            "env -u SANDCASTLE_TTL scripts/gcp-up.sh",
        );
        assert_eq!(code, 0, "{err}");
        (env(&shims, &out), err)
    };
    let (printed, err) = up();
    assert!(err.contains(&format!("its build: {RUN}\n")), "{err}");
    assert!(
        err.contains(&format!("was built; its build: {RUN}, waited for ")),
        "{err}"
    );
    assert_eq!(printed["SANDCASTLE_GCP_IMAGE_BUILD"], "built");
    assert_eq!(printed["SANDCASTLE_GCP_IMAGE_BUILD_ID"], RUN);
    assert!(seconds(&printed["SANDCASTLE_GCP_IMAGE_BUILD_DURATION"]));
    let repository = "projects/fixmate-r0/locations/europe-west1/repositories/sc-e4edd498-instance";
    shims.answer("repositories", &format!("{repository}\t{A}\n"));
    shims.live();
    let (code, _, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 0, "{err}");
    assert!(shims.images("sc-e4edd498-instance").is_empty());
    let (printed, err) = up();
    assert!(
        err.contains("was reused; its build: unknown, waited for unknown"),
        "{err}"
    );
    assert_eq!(printed["SANDCASTLE_GCP_IMAGE_BUILD"], "reused");
    assert_eq!(printed["SANDCASTLE_GCP_IMAGE_BUILD_ID"], "unknown");
    assert_eq!(printed["SANDCASTLE_GCP_IMAGE_BUILD_DURATION"], "unknown");
    assert_eq!(shims.log("git").matches("push ").count(), 1);
    assert_eq!(shims.log("gh").matches("run list ").count(), 1);
}

/// Inputs with uncommitted changes start nothing, nothing is made; a ghcr
/// that refuses an anonymous read stops the start before any push, naming
/// the package's settings.
#[test]
fn uncommitted_inputs_or_a_private_package_stop_the_start() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.dirty(" M crates/sandcastle/src/main.rs\n?? crates/new.rs\n");
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 1, "{err}");
    assert!(err.ends_with(
        "image-tag: the image's inputs have uncommitted changes, commit them first: crates/sandcastle/src/main.rs crates/new.rs"
    ), "{err}");
    assert_eq!(shims.log("tofu"), "");

    shims.dirty("");
    shims.ghcr_denied();
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 1, "{err}");
    let settings = "https://github.com/orgs/umum-ai/packages/container/sandcastle/settings";
    assert!(
        err.contains(&format!("the package must be public ({settings})")),
        "{err}"
    );
    assert!(err.contains("DENIED"), "{err}");
    assert_eq!(shims.log("git"), "");
}

/// serve runs no reconciler on gcp: gcp-up runs the reconcile job once
/// after deploying and waits for it, before it asks for the seeded config.
#[test]
fn gcp_up_runs_the_reconcile_job_once_after_deploying() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let gcloud = shims.log("gcloud");
    let run =
        "run jobs execute sc-e4edd498-reconcile --project=fixmate-r0 --region=europe-west1 --wait";
    assert_eq!(gcloud.matches("run jobs execute").count(), 1, "{gcloud}");
    assert!(gcloud.contains(run), "{gcloud}");
    // after serve and the job are deployed (the fake GitHub before them)
    assert!(
        gcloud.find("run services replace").unwrap() < gcloud.find(run).unwrap(),
        "{gcloud}"
    );
    assert!(!shims.dir.path().join("config-before-a-pass").exists());
    assert!(
        err.contains("sc-e4edd498-tick runs sc-e4edd498-reconcile every 5 minutes"),
        "{err}"
    );
}
