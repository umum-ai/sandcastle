//! The project's spend as the stand measures it (`stack-lib/gcp-spend.sh`),
//! with the shims of `gcp_shims`: the billing export read with `bq`, the
//! usage it does not cover yet estimated from Cloud Monitoring (`curl`) and
//! Cloud Build's history (`gcloud`) at Google's published prices, each hour
//! counted once, and the refusals before either stand starts.

use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::APIS;

/// 2026-12-07T09:00:00Z and 10:00, hours of usage.
const NINE: &str = "1796634000";
const TEN: &str = "1796637600";

/// Shims whose billing export holds `rows` (`<currency>,<service>,<hour>,<billed>`).
fn billed(rows: &str) -> Shims {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.answer(
        "bq-datasets",
        r#"[{"datasetReference":{"datasetId":"other","projectId":"fixmate-r0"}},{"datasetReference":{"datasetId":"billing","projectId":"fixmate-r0"}}]"#,
    );
    shims.answer("bq-tables-other", r#"[{"tableReference":{"tableId":"t"}}]"#);
    shims.answer(
        "bq-tables-billing",
        r#"[{"tableReference":{"tableId":"gcp_billing_export_resource_v1_0123AB_456789_ABCDEF"}},{"tableReference":{"tableId":"gcp_billing_export_v1_0123AB_456789_ABCDEF"}}]"#,
    );
    shims.answer("bq-query", &format!("currency,service,hour,billed\n{rows}"));
    shims
}

/// Cloud Monitoring's answer of one hourly sum starting at `start`.
fn hour(start: &str, value: &str) -> String {
    format!(
        r#"{{"timeSeries":[{{"points":[{{"interval":{{"startTime":"{start}","endTime":"2026-12-07T23:00:00Z"}},"value":{value}}}]}}]}}"#
    )
}

/// Runs `script` after the stand's libraries with the limit `limit`: its
/// code and stderr.
fn spend(shims: &Shims, limit: &str, script: &str) -> (i32, String) {
    let (code, _, err) = shims.run(
        A,
        Some("fixmate-r0"),
        &format!(
            "export SANDCASTLE_GCP_SPEND_LIMIT={limit}; source scripts/stack-lib.sh; source scripts/stack-lib/gcp.sh
             gcp_check && {script}"
        ),
    );
    (code, err)
}

#[test]
fn the_billed_spend_is_printed_against_ten_dollars() {
    let shims = billed("USD,other,0,2.5\n");
    let (code, err) = spend(&shims, "10", "gcp_spend_check gcp-up");
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        err,
        "gcp-up: the spend of fixmate-r0 so far is $2.50 of the limit $10.00 ($0.00 of it estimated at Google's published prices; source: billing)"
    );
    let bq = shims.log("bq");
    assert!(
        bq.contains("FROM `fixmate-r0.billing.gcp_billing_export_v1_0123AB_456789_ABCDEF` WHERE project.id = 'fixmate-r0'"),
        "{bq}"
    );
    // the estimate covers all since milestone 46, at each size's vCPU and GiB
    let curl = shims.log("curl");
    assert!(
        curl.contains("interval.startTime=2026-12-07T00:00:00Z"),
        "{curl}"
    );
    for metric in ["cpu/allocation_time", "memory/allocation_time"] {
        assert!(curl.contains(metric), "{curl}");
    }
    // Cloud Build's global history and the stand's region's, each by name
    let gcloud = shims.log("gcloud");
    for region in ["--region=global", "--region=europe-west1"] {
        assert!(gcloud.contains(region), "{gcloud}");
    }
}

/// Google exports usage late and in no order: a later build's charge has
/// arrived and an earlier one's has not. Only the missing build (and the
/// hour the billing data holds less of than the estimate) is estimated, and
/// takes the spend over the limit; each hour is counted once.
#[test]
fn uncovered_recent_usage_takes_a_billed_spend_over_the_limit() {
    let shims = billed(&format!(
        "USD,other,0,3.00\nUSD,build,{TEN},0.20\nUSD,run,{NINE},0.10\n"
    ));
    // 9:00, 10,000 vCPU-s and 20,000 GiB-s: $0.29, more than the $0.10 billed
    shims.answer(
        "monitoring",
        &hour("2026-12-07T09:00:00Z", r#"{"doubleValue":10000}"#),
    );
    shims.answer(
        "monitoring-memory",
        &hour("2026-12-07T09:00:00.000Z", r#"{"int64Value":"20000"}"#),
    );
    // E2_HIGHCPU_32: at 10:00 for 90 s ($0.128, billed $0.20), at 8:00 for
    // 30 minutes ($1.92, not billed yet)
    shims.answer(
        "builds",
        r#"[{"startTime":"2026-12-07T10:00:00.5Z","finishTime":"2026-12-07T10:01:30.5Z","options":{"machineType":"E2_HIGHCPU_32"}},
            {"startTime":"2026-12-07T08:00:00Z","finishTime":"2026-12-07T08:30:00Z","options":{"machineType":"E2_HIGHCPU_32"}},
            {"createTime":"2026-12-07T08:00:00Z"}]"#,
    );
    let (code, err) = spend(&shims, "5", "gcp_spend_check gcp-up");
    assert_eq!(code, 3, "{err}");
    assert!(
        err.contains("so far is $5.41 of the limit $5.00 ($2.21 of it estimated at Google's published prices; source: billing+estimate)"),
        "{err}"
    );
    assert!(err.ends_with("nothing started"), "{err}");
}

/// Without billing data the whole spend is the estimate since milestone
/// 46, said so: Cloud Run's vCPU and GiB, and the builds of the global
/// history and of the stand's region, each history its own.
#[test]
fn without_billing_data_the_spend_is_an_estimate_and_says_so() {
    let shims = Shims::new("ya29.t");
    shims.answer(
        "monitoring",
        &hour("2026-12-07T08:00:00Z", r#"{"int64Value":"1000"}"#),
    );
    shims.answer(
        "monitoring-memory",
        &hour("2026-12-07T08:00:00Z", r#"{"doubleValue":2000}"#),
    );
    // the default machine for 10 minutes ($0.06); E2_HIGHCPU_8 for 10 ($0.16)
    shims.answer(
        "builds",
        r#"[{"startTime":"2026-12-07T10:00:00Z","finishTime":"2026-12-07T10:10:00Z"}]"#,
    );
    shims.answer(
        "builds-regional",
        r#"[{"startTime":"2026-12-07T10:00:00Z","finishTime":"2026-12-07T10:10:00Z","options":{"machineType":"E2_HIGHCPU_8"}}]"#,
    );
    let (code, err) = spend(&shims, "10", "gcp_spend_check gcp-down");
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        err,
        "gcp-down: the spend of fixmate-r0 so far is $0.25 of the limit $10.00 ($0.25 of it estimated at Google's published prices; source: estimate)"
    );
}

/// An instance above 1 vCPU / 2 GiB (4 vCPU, 16 GiB, an hour) is priced at
/// its size: $0.3456 and $0.144.
#[test]
fn a_larger_size_is_priced_at_its_size() {
    let shims = Shims::new("ya29.t");
    shims.answer(
        "monitoring",
        &hour("2026-12-07T08:00:00Z", r#"{"doubleValue":14400}"#),
    );
    shims.answer(
        "monitoring-memory",
        &hour("2026-12-07T08:00:00Z", r#"{"doubleValue":57600}"#),
    );
    let (code, err) = spend(&shims, "10", "gcp_spend_check gcp-up");
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("so far is $0.49 of the limit"), "{err}");
}

/// A build still running, with an explicit machine type and no finish, is
/// counted until now (more than $10 of `E2_HIGHCPU_32` since 2026-12-07 00:30),
/// never taken for an unmeasurable history.
#[test]
fn a_running_build_counts_until_now() {
    let shims = Shims::new("ya29.t");
    shims.answer(
        "builds-regional",
        r#"[{"startTime":"2026-12-07T00:30:00Z","options":{"machineType":"E2_HIGHCPU_32"}}]"#,
    );
    let (code, err) = spend(&shims, "10", "gcp_spend_check gcp-up");
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("source: estimate)"), "{err}");
    assert!(!err.contains("could not be measured"), "{err}");
}

/// A spend that cannot be measured refuses: never read as $0. Cloud
/// Monitoring failing or answering in part, the history failing.
#[test]
fn an_unmeasurable_spend_refuses_and_is_never_zero() {
    let monitoring = |shims: &Shims| {
        std::fs::write(shims.dir.path().join("monitoring-fails"), "").unwrap();
    };
    let history = |shims: &Shims| shims.fail("builds list *");
    let errors = |shims: &Shims| {
        shims.answer(
            "monitoring",
            r#"{"executionErrors":[{"code":13,"message":"internal"}]}"#,
        );
    };
    let unreachable = |shims: &Shims| {
        shims.answer(
            "monitoring-memory",
            r#"{"timeSeries":[],"unreachable":["projects/fixmate-r0"]}"#,
        );
    };
    let paged = |shims: &Shims| shims.answer("monitoring", r#"{"nextPageToken":"p2"}"#);
    let broken: [fn(&Shims); 5] = [monitoring, history, errors, unreachable, paged];
    for billing in [false, true] {
        for break_it in broken {
            let shims = if billing {
                billed("USD,other,0,1\n")
            } else {
                Shims::new("ya29.t")
            };
            break_it(&shims);
            let (code, err) = spend(&shims, "10", "gcp_spend_check gcp-up");
            assert_eq!(code, 3, "{err}");
            assert!(
                err.contains("gcp-up: the spend of fixmate-r0 could not be measured"),
                "{err}"
            );
            assert!(!err.contains("so far is $"), "{err}");
        }
    }
}

/// `stack-up.sh` refuses before either stand starts, saying the amount;
/// `gcp-up.sh` run alone refuses before its first change. Each reads, and
/// makes nothing.
#[test]
fn a_reached_limit_starts_neither_stand() {
    for script in ["scripts/stack-up.sh", "scripts/gcp-up.sh"] {
        let shims = billed("USD,other,0,4.2\n");
        let (code, out, err) = shims.run(
            A,
            Some("fixmate-r0"),
            &format!("SANDCASTLE_GCP_SPEND_LIMIT=4 {script}"),
        );
        assert_eq!((code, out.as_str()), (3, ""), "{script}: {err}");
        let who = if script.contains("stack-up") {
            "stack-up"
        } else {
            "gcp-up"
        };
        assert!(
            err.contains(&format!(
                "{who}: the spend of fixmate-r0 so far is $4.20 of the limit $4.00"
            )),
            "{err}"
        );
        for call in shims.log("gcloud").lines() {
            assert!(
                call == "auth print-access-token" || call.starts_with("builds list "),
                "{script}: {call}"
            );
        }
        assert_eq!(shims.log("tofu"), "", "{script}");
        assert!(!shims.dir.path().join("sandcastle").exists(), "{script}");
    }
}
