//! The project's spend as the stand measures it (`stack-lib/gcp-spend.sh`),
//! with the shims of `gcp_shims`: the billing export read with `bq`, the
//! usage it does not cover yet estimated from Cloud Monitoring (`curl`) and
//! Cloud Build's history (`gcloud`) at Google's published prices, and the
//! refusals before either stand starts.

use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::APIS;

/// 2026-12-07T09:00:00Z, the end of the last hour the billing data covers.
const COVERED: &str = "1796634000";

/// Shims whose billing export holds `billed` dollars, covering Cloud Run and
/// Cloud Build up to `COVERED`.
fn billed(billed: &str) -> Shims {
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
    shims.answer(
        "bq-query",
        &format!("currency,billed,run,build\nUSD,{billed},{COVERED},{COVERED}\n"),
    );
    shims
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
    let shims = billed("2.5");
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
    // the estimate covers what the billing data does not, from its end on
    let curl = shims.log("curl");
    assert!(
        curl.contains("interval.startTime=2026-12-07T09:00:00Z"),
        "{curl}"
    );
    assert!(curl.contains("billable_instance_time"), "{curl}");
}

/// Billed below the limit, the usage it does not cover yet takes the spend
/// over: Cloud Run's instance time and the builds' minutes after the end
/// of the billing data, each counted once.
#[test]
fn uncovered_recent_usage_takes_a_billed_spend_over_the_limit() {
    let shims = billed("3.5");
    // 20,000 instance-seconds: $0.58
    shims.answer(
        "monitoring",
        r#"{"timeSeries":[{"points":[{"value":{"doubleValue":20000}}]}]}"#,
    );
    // E2_HIGHCPU_32 for 90 s: 2 minutes, $0.128; one billed before the end
    shims.answer(
        "builds",
        "2026-12-07T10:00:00Z\t2026-12-07T10:01:30Z\tE2_HIGHCPU_32\n\
         2026-12-07T08:00:00Z\t2026-12-07T08:30:00Z\tE2_HIGHCPU_32\n",
    );
    // the default machine for 9.5 minutes ($0.06), one across the end (5
    // minutes after it: $0.03), one queued
    shims.answer(
        "builds-regional",
        "2026-12-07T10:00:00Z\t2026-12-07T10:09:30Z\t\n\
         2026-12-07T08:50:00Z\t2026-12-07T09:05:00Z\tUNSPECIFIED\n\
         \t\t\n",
    );
    let (code, err) = spend(&shims, "4", "gcp_spend_check gcp-up");
    assert_eq!(code, 3, "{err}");
    assert!(
        err.contains("so far is $4.30 of the limit $4.00 ($0.80 of it estimated at Google's published prices; source: billing+estimate)"),
        "{err}"
    );
    assert!(err.ends_with("nothing started"), "{err}");
}

/// Without billing data the whole spend is the estimate since milestone
/// 46, said so.
#[test]
fn without_billing_data_the_spend_is_an_estimate_and_says_so() {
    let shims = Shims::new("ya29.t");
    shims.answer(
        "monitoring",
        r#"{"timeSeries":[{"points":[{"value":{"int64Value":"1000"}}]}]}"#,
    );
    let (code, err) = spend(&shims, "10", "gcp_spend_check gcp-down");
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        err,
        "gcp-down: the spend of fixmate-r0 so far is $0.03 of the limit $10.00 ($0.03 of it estimated at Google's published prices; source: estimate)"
    );
    let curl = shims.log("curl");
    assert!(
        curl.contains("interval.startTime=2026-12-07T00:00:00Z"),
        "{curl}"
    );
}

/// A spend that cannot be measured refuses: never read as $0.
#[test]
fn an_unmeasurable_spend_refuses_and_is_never_zero() {
    let monitoring = |shims: &Shims| {
        std::fs::write(shims.dir.path().join("monitoring-fails"), "").unwrap();
    };
    let history = |shims: &Shims| shims.fail("builds list *");
    for (billing, broken) in [
        (false, monitoring as fn(&Shims)),
        (false, history),
        (true, monitoring),
        (true, history),
    ] {
        let shims = if billing {
            billed("1")
        } else {
            Shims::new("ya29.t")
        };
        broken(&shims);
        let (code, err) = spend(&shims, "10", "gcp_spend_check gcp-up");
        assert_eq!(code, 3, "{err}");
        assert!(
            err.contains("gcp-up: the spend of fixmate-r0 could not be measured"),
            "{err}"
        );
        assert!(!err.contains("so far is $"), "{err}");
    }
}

/// `stack-up.sh` refuses before either stand starts, saying the amount;
/// `gcp-up.sh` run alone refuses before its first change. Each reads, and
/// makes nothing.
#[test]
fn a_reached_limit_starts_neither_stand() {
    for script in ["scripts/stack-up.sh", "scripts/gcp-up.sh"] {
        let shims = billed("4.2");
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
