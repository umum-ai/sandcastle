//! The project's spend as the stand measures it (`stack-lib/gcp-spend.sh`),
//! with the shims of `gcp_shims`: the billing export read with `bq`, the
//! usage it does not cover yet estimated from Cloud Monitoring (`curl`) and
//! Cloud Build's history (`gcloud`) at Google's published prices, each hour
//! counted once, and the refusals before either stand starts.

use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::APIS;

/// 2026-12-07T09:00:00Z and 10:00, billing windows.
const NINE: &str = "1796634000";
const TEN: &str = "1796637600";

/// Shims whose billing export holds `rows` (`<currency>,<key>,<hour>,<units>,<billed>`),
/// each with the count of all, as the query answers.
fn billed(rows: &[&str]) -> Shims {
    let n = rows.len().to_string();
    let body: String = rows.iter().flat_map(|r| [r, ",", &n, "\n"]).collect();
    exported(&body)
}

/// Shims whose billing export answers `body`, the CSV's rows as they are.
fn exported(body: &str) -> Shims {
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
        &format!("currency,k,usage_hour,units,billed,row_count\n{body}"),
    );
    shims
}

/// Cloud Monitoring's answer of minute sums, each `(end, value)`.
fn minutes(points: &[(&str, &str)]) -> String {
    let points: Vec<String> = points
        .iter()
        .map(|(end, value)| format!(r#"{{"interval":{{"endTime":"{end}"}},"value":{value}}}"#))
        .collect();
    format!(r#"{{"timeSeries":[{{"points":[{}]}}]}}"#, points.join(","))
}

/// Cloud Monitoring's answer of one minute's sum ending at 08:01.
fn hour(value: &str) -> String {
    minutes(&[("2026-12-07T08:01:00Z", value)])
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
    let shims = billed(&["USD,other,0,0,2.5"]);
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
    assert!(bq.contains("--max_rows=1000000"), "{bq}");
    // Cloud Build's usage keyed by the machine class its SKU names
    assert!(
        bq.contains("CONCAT('build-', CASE WHEN REGEXP_CONTAINS(LOWER(sku.description), r'(^|[^0-9])32([^0-9]|$)') THEN 'highcpu-32'"),
        "{bq}"
    );
    // the estimate covers all since milestone 46, at each size's vCPU and
    // GiB, by the minute, so that each sum lies in one billing window
    let curl = shims.log("curl");
    assert!(
        curl.contains("interval.startTime=2026-12-07T00:00:00Z"),
        "{curl}"
    );
    assert!(curl.contains("aggregation.alignmentPeriod=60s"), "{curl}");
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
/// arrived and an earlier one's has not, and of an hour of Cloud Run's vCPU
/// only part is billed. The billed dollars all count; only the usage the
/// billing data does not reach is estimated, and takes the spend over the
/// limit.
#[test]
fn uncovered_recent_usage_takes_a_billed_spend_over_the_limit() {
    let shims = billed(&[
        "USD,other,0,0,3.00",
        &format!("USD,build-highcpu-32:seconds,{TEN},90,0.20"),
        &format!("USD,run:seconds,{NINE},4000,0.10"),
    ]);
    // the 9:00 window (10:00 ends its last minute), 10,000 vCPU-s ($0.24, of
    // which 6,000 not billed: $0.144) and 20,000 GiB-s ($0.05, none billed)
    shims.answer(
        "monitoring",
        &minutes(&[
            ("2026-12-07T09:01:00Z", r#"{"doubleValue":4000}"#),
            ("2026-12-07T10:00:00.000Z", r#"{"int64Value":"6000"}"#),
        ]),
    );
    shims.answer(
        "monitoring-memory",
        &minutes(&[("2026-12-07T09:30:00Z", r#"{"int64Value":"20000"}"#)]),
    );
    // E2_HIGHCPU_32: at 10:00 for 90 s (billed), at 8:00 for 30 minutes
    // ($1.92, not billed yet)
    shims.answer(
        "builds",
        r#"[{"startTime":"2026-12-07T10:00:00.5Z","finishTime":"2026-12-07T10:01:30.5Z","options":{"machineType":"E2_HIGHCPU_32"}},
            {"startTime":"2026-12-07T08:00:00Z","finishTime":"2026-12-07T08:30:00Z","options":{"machineType":"E2_HIGHCPU_32"}},
            {"createTime":"2026-12-07T08:00:00Z"}]"#,
    );
    let (code, err) = spend(&shims, "5", "gcp_spend_check gcp-up");
    assert_eq!(code, 75, "{err}");
    assert!(
        err.contains("so far is $5.42 of the limit $5.00 ($2.12 of it estimated at Google's published prices; source: billing+estimate)"),
        "{err}"
    );
    assert!(err.ends_with("nothing started"), "{err}");
}

/// A 20-minute build from 9:50 to 10:10 ($1.28 on `E2_HIGHCPU_32`) is
/// billed in both hourly windows it ran in, 600 s each. Fully billed, none
/// of it is estimated and the start goes on under $10; with only its first
/// window billed, its second is the estimate's.
#[test]
fn a_build_across_an_hour_is_matched_to_both_windows() {
    let build = r#"[{"startTime":"2026-12-07T09:50:00Z","finishTime":"2026-12-07T10:10:00Z","options":{"machineType":"E2_HIGHCPU_32"}}]"#;
    let first = format!("USD,build-highcpu-32:seconds,{NINE},600,0.64");
    let second = format!("USD,build-highcpu-32:seconds,{TEN},600,0.64");
    for (rows, said) in [
        (
            vec!["USD,other,0,0,8.20", first.as_str(), second.as_str()],
            "$9.48 of the limit $10.00 ($0.00 of it estimated at Google's published prices; source: billing)",
        ),
        (
            vec!["USD,other,0,0,8.20", first.as_str()],
            "$9.48 of the limit $10.00 ($0.64 of it estimated at Google's published prices; source: billing+estimate)",
        ),
    ] {
        let shims = billed(&rows);
        shims.answer("builds", build);
        let (code, err) = spend(&shims, "10", "gcp_spend_check gcp-up");
        assert_eq!(code, 0, "{err}");
        assert!(err.contains(said), "{err}");
    }
}

/// Two 10-minute builds in one hour, the billing data holding one of
/// them: the billed one counts as billed, only the other is estimated.
/// The export's SKU names the machine (the default's $0.06,
/// `E2_HIGHCPU_32`'s $0.64), so whichever of the two is billed, the
/// other is estimated at its own price: the default billed, $10.10
/// refuses; `E2_HIGHCPU_32` billed (at $0.624), $9.94 goes on.
#[test]
fn a_partly_billed_hour_estimates_only_its_unbilled_part() {
    for (billed_rows, first, code_said, said) in [
        (
            vec![format!("USD,build-highcpu-32:seconds,{NINE},600,0.64")],
            "E2_HIGHCPU_32",
            0,
            "so far is $1.28 of the limit $10.00 ($0.64 of it estimated at Google's published prices; source: billing+estimate)",
        ),
        (
            vec![
                "USD,other,0,0,9.40".to_owned(),
                format!("USD,build-standard:seconds,{NINE},600,0.06"),
            ],
            "E2_STANDARD_2",
            75,
            "so far is $10.10 of the limit $10.00 ($0.64 of it estimated at Google's published prices; source: billing+estimate)",
        ),
        (
            vec![
                "USD,other,0,0,9.256".to_owned(),
                format!("USD,build-highcpu-32:seconds,{NINE},600,0.624"),
            ],
            "E2_STANDARD_2",
            0,
            "so far is $9.94 of the limit $10.00 ($0.06 of it estimated at Google's published prices; source: billing+estimate)",
        ),
    ] {
        let rows: Vec<&str> = billed_rows.iter().map(String::as_str).collect();
        let shims = billed(&rows);
        shims.answer(
            "builds-regional",
            &format!(
                r#"[{{"startTime":"2026-12-07T09:00:00Z","finishTime":"2026-12-07T09:10:00Z","options":{{"machineType":"{first}"}}}},
                    {{"startTime":"2026-12-07T09:20:00Z","finishTime":"2026-12-07T09:30:00Z","options":{{"machineType":"E2_HIGHCPU_32"}}}}]"#
            ),
        );
        let (code, err) = spend(&shims, "10", "gcp_spend_check gcp-up");
        assert_eq!(code, code_said, "{err}");
        assert!(err.contains(said), "{err}");
    }
}

/// `bq query` returns 100 rows unless told more: 150 hourly windows all
/// count. An answer with fewer rows than it counts cannot establish what
/// was billed, and refuses rather than falls back to the estimate.
#[test]
fn every_billing_row_counts_and_a_cut_answer_refuses() {
    let rows: Vec<String> = (0..150)
        .map(|i| format!("USD,run:requests,{},10,0.01", 1_796_634_000 + 3600 * i))
        .collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let (code, err) = spend(&billed(&rows), "10", "gcp_spend_check gcp-up");
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("so far is $1.50 of the limit"), "{err}");
    let cut = exported("USD,other,0,0,1.00,2\n");
    let (code, err) = spend(&cut, "10", "gcp_spend_check gcp-up");
    assert_eq!(code, 75, "{err}");
    assert!(err.contains("could not be measured"), "{err}");
}

/// Without billing data the whole spend is the estimate since milestone
/// 46, said so: Cloud Run's vCPU and GiB, and the builds of the global
/// history and of the stand's region, each history its own.
#[test]
fn without_billing_data_the_spend_is_an_estimate_and_says_so() {
    let shims = Shims::new("ya29.t");
    shims.answer("monitoring", &hour(r#"{"int64Value":"1000"}"#));
    shims.answer("monitoring-memory", &hour(r#"{"doubleValue":2000}"#));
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
    shims.answer("monitoring", &hour(r#"{"doubleValue":14400}"#));
    shims.answer("monitoring-memory", &hour(r#"{"doubleValue":57600}"#));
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
    assert_eq!(code, 75, "{err}");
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
                billed(&["USD,other,0,0,1"])
            } else {
                Shims::new("ya29.t")
            };
            break_it(&shims);
            let (code, err) = spend(&shims, "10", "gcp_spend_check gcp-up");
            assert_eq!(code, 75, "{err}");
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
        let shims = billed(&["USD,other,0,0,4.2"]);
        let (code, out, err) = shims.run(
            A,
            Some("fixmate-r0"),
            &format!("SANDCASTLE_GCP_SPEND_LIMIT=4 {script}"),
        );
        assert_eq!((code, out.as_str()), (75, ""), "{script}: {err}");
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
    assert_eq!(code, 75, "{err}");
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
        assert_eq!(code, 75, "{unmeasured:?}: {err}");
        assert!(err.contains("could not be measured"), "{err}");
        assert!(err.ends_with("nothing started"), "{err}");
    }
}
