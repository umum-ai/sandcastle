//! What the Google Cloud stand says of its run, with the shims of
//! `gcp_shims`: the project's spend against its limit before anything
//! starts, the TTL, the reconcile and Scheduler jobs, the image's build and
//! the deployed sizes `gcp-up.sh` prints, and the inventory and the spend
//! `gcp-down.sh` prints after its teardown.

use std::collections::BTreeMap;

use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, output, read};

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
        ("SANDCASTLE_GCP_TTL", "45m"),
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
        ("SANDCASTLE_GCP_CONVERGE_MEMORY", output("converge_memory")),
        ("SANDCASTLE_GCP_GITHUB_CPU", "1"),
        ("SANDCASTLE_GCP_GITHUB_MEMORY", "1Gi"),
    ];
    for (key, value) in expected {
        assert_eq!(printed[key], value, "{key}");
    }
    let build = |printed: &BTreeMap<String, String>| {
        let id = &printed["SANDCASTLE_GCP_IMAGE_BUILD_ID"];
        let took = &printed["SANDCASTLE_GCP_IMAGE_BUILD_DURATION"];
        let seconds = took
            .strip_suffix('s')
            .is_some_and(|n| n.parse::<u32>().is_ok());
        assert!(
            !id.is_empty() && (seconds || took == "unknown"),
            "{id} {took}"
        );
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
    assert_spend(&again, "10.00");
    build(&again);
}

/// A limit that is no lowering of $10, or a size Cloud Run does not take,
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
    ] {
        let (code, err) = checked("10", unmeasured, "gcp_spend_check gcp-up");
        assert_eq!(code, 3, "{unmeasured:?}: {err}");
        assert!(err.contains("could not be measured"), "{err}");
        assert!(err.ends_with("nothing started"), "{err}");
    }
}

#[test]
fn the_stands_ttl_is_45_minutes_unless_set() {
    let shims = Shims::new("ya29.t");
    let ttl = |set: &str| {
        let script = format!(
            "{set} source scripts/stack-lib.sh; source scripts/stack-lib/gcp.sh; gcp_control r | grep -o 'ttl: \"[^\"]*\"'"
        );
        let (code, out, err) = shims.run(A, Some("fixmate-r0"), &script);
        assert_eq!(code, 0, "{err}");
        out
    };
    assert_eq!(ttl("unset SANDCASTLE_TTL;"), r#"ttl: "45m""#);
    assert_eq!(ttl("export SANDCASTLE_TTL=2m;"), r#"ttl: "2m""#);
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
    shims.live();
    let (code, out, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 0, "{err}");
    let printed = env(&shims, &out);
    assert_eq!(
        printed["SANDCASTLE_GCP_INVENTORY"],
        "schedules=0 jobs=0 services=0 buckets=0 repositories=0 secrets=0 accounts=0"
    );
    assert_eq!(printed["SANDCASTLE_GCP_LEFT"], "0");
    assert_spend(&printed, "10.00");
    assert!(
        err.contains("gcp-down: the spend of fixmate-r0 so far is $"),
        "{err}"
    );

    // what stays is counted and named
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.answer("jobs", &format!("sc-e4edd498-reconcile\t{A}\n"));
    shims.fail("run jobs delete *");
    let (code, out, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 1, "{err}");
    let printed = env(&shims, &out);
    assert_eq!(printed["SANDCASTLE_GCP_LEFT"], "1");
    assert!(printed["SANDCASTLE_GCP_INVENTORY"].contains(" jobs=1 "));
    assert!(
        err.contains("still there: jobs sc-e4edd498-reconcile"),
        "{err}"
    );
}
