//! `scripts/gcp-cancel.sh`, a cancellation of the walk of
//! `demo/gcp-walk-49.md`, on the shims of `gcp_shims`: it waits for its
//! conditions over its polls, then cancels or deletes the one execution they
//! name and nothing else, or gives up at its timeout having touched nothing.
//! Its polls sleep through a shim of `sleep` that waits no time, counts them
//! and, at the n-th, runs what the test left as `at-<n>`: the cloud moving on
//! meanwhile.

use super::ROOT;
use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::read;

const TOKEN: &str = "sc-token-of-demo-agent";

/// gcp.env's variables the script reads.
fn env() -> String {
    format!(
        "SANDCASTLE_GCP_PROJECT=fixmate-r0 SANDCASTLE_GCP_REGION=europe-west1 \
         SANDCASTLE_GCP_REST_URL=https://serve/v1 SANDCASTLE_GCP_TOKEN={TOKEN} \
         SANDCASTLE_GCP_STATE_BUCKET=state SANDCASTLE_GCP_CONVERGE_JOB=sc-converge"
    )
}

/// The shims, `sleep` among them.
fn shims() -> Shims {
    let shims = Shims::new("ya29.t");
    let d = shims.dir.path();
    let sleep = format!(
        "#!/usr/bin/env bash\nD='{}'\n{}",
        d.display(),
        r#"n=$(($(cat "$D/slept" 2>/dev/null || echo 0) + 1)); echo "$n" >"$D/slept"
[[ ! -f "$D/at-$n" ]] || bash "$D/at-$n""#
    );
    let path = d.join("bin/sleep");
    std::fs::write(&path, sleep).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&path, mode).unwrap();
    shims
}

/// At the `n`-th sleep, the file `path` (under the shims' directory) holds
/// `text`.
fn at(shims: &Shims, n: u32, path: &str, text: &str) {
    let d = shims.dir.path();
    let file = d.join(format!("staged-{n}"));
    std::fs::write(&file, text).unwrap();
    let target = d.join(path);
    let script = format!(
        "mkdir -p '{}' && cp '{}' '{}'\n",
        target.parent().unwrap().display(),
        file.display(),
        target.display()
    );
    let hook = d.join(format!("at-{n}"));
    let before = std::fs::read_to_string(&hook).unwrap_or_default();
    std::fs::write(hook, before + &script).unwrap();
}

/// The file `path` (under the shims' directory) holds `text` from the start.
fn now(shims: &Shims, path: &str, text: &str) {
    let target = shims.dir.path().join(path);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(target, text).unwrap();
}

/// Runs the script with `args`: its code, stdout and stderr.
fn cancel(shims: &Shims, args: &str) -> (i32, String, String) {
    shims.run(A, None, &format!("{} scripts/gcp-cancel.sh {args}", env()))
}

fn slept(shims: &Shims) -> u32 {
    std::fs::read_to_string(shims.dir.path().join("slept")).map_or(0, |n| n.trim().parse().unwrap())
}

/// The cancels and deletes `gcloud` was asked for.
fn acted(shims: &Shims) -> Vec<String> {
    let log = shims.log("gcloud");
    log.lines()
        .filter(|l| l.contains("executions cancel") || l.contains("executions delete"))
        .map(str::to_owned)
        .collect()
}

/// Sandcastle's lock record held by `who`.
fn lock(who: &str) -> String {
    format!(
        r#"{{"ID":"0123456789abcdef","Who":"{who}","Operation":"sandcastle","Created":"2026-12-08T10:00:00Z"}}"#
    )
}

fn events(names: &[&str]) -> String {
    let events: Vec<String> = names
        .iter()
        .map(|e| format!(r#"{{"at":"2026-12-08T10:00:00Z",{e}}}"#))
        .collect();
    format!(r#"{{"name":"s","seq":2,"events":[{}]}}"#, events.join(","))
}

/// An execution of the converge job for `staging`, running or ended.
fn execution(name: &str, staging: &str, ended: bool) -> String {
    let status = if ended {
        r#"{"completionTime":"2026-12-08T10:01:00Z","cancelledCount":1}"#
    } else {
        r#"{"startTime":"2026-12-08T10:00:00Z"}"#
    };
    format!(
        r#"{{"metadata":{{"name":"{name}"}},"spec":{{"template":{{"spec":{{"containers":[{{"args":["converge","--settings","/secrets/settings/settings.yaml","--name","{staging}","--seq","1","--launch","k"]}}]}}}}}},"status":{status}}}"#
    )
}

/// The destroy of `gone` once its bundle's destroy began and its lock is
/// held: the execution holding it cancelled, another staging's lock and the
/// executions left alone; the token never in the arguments.
#[test]
fn it_cancels_the_execution_holding_the_lock_once_the_event_and_the_lock_are_there() {
    let shims = shims();
    now(
        &shims,
        "objects/state/other/sandcastle.lock",
        &lock("x-other"),
    );
    now(
        &shims,
        "answers/logs",
        &events(&[r#""event":"started","step":"destroy""#]),
    );
    let destroying = events(&[
        r#""event":"started","step":"destroy""#,
        r#""event":"destroy_bundle","bundle":"b""#,
    ]);
    at(&shims, 2, "answers/logs", &destroying);
    at(
        &shims,
        3,
        "objects/state/gone/sandcastle.lock",
        &lock("x-gone"),
    );
    let (code, out, err) = cancel(
        &shims,
        r#"cancel gone 2 lock 'event:.event == "destroy_bundle"'"#,
    );
    assert_eq!((code, out.as_str()), (0, "cancelled x-gone"), "{err}");
    assert_eq!(slept(&shims), 3);
    assert_eq!(
        acted(&shims),
        ["run jobs executions cancel x-gone --project=fixmate-r0 --region=europe-west1 --quiet"]
    );
    let curl = read(shims.dir.path().join("curl.log"));
    assert!(
        curl.contains("https://serve/v1/stagings/gone/logs?seq=2 "),
        "{curl}"
    );
    assert!(!read(shims.dir.path().join("curl.argv")).contains(TOKEN));
    assert!(
        curl.contains(&format!("Authorization: Bearer {TOKEN}")),
        "{curl}"
    );
}

/// A create's execution deleted once it started: of the converge job's
/// executions, the one running for that staging, not one ended nor one of
/// another staging whose name starts alike.
#[test]
fn it_deletes_the_one_execution_running_for_the_staging() {
    let shims = shims();
    now(
        &shims,
        "answers/logs",
        &events(&[r#""event":"execution_started","start":1,"by":"p""#]),
    );
    let before = [
        execution("x-old", "eight", true),
        execution("x-eighty", "eighty", false),
    ];
    now(
        &shims,
        "answers/executions",
        &format!("[{}]", before.join(",")),
    );
    let after = [
        execution("x-new", "eight", false),
        before[0].clone(),
        before[1].clone(),
    ];
    at(
        &shims,
        2,
        "answers/executions",
        &format!("[{}]", after.join(",")),
    );
    let (code, out, err) = cancel(
        &shims,
        r#"delete eight 1 'event:.event == "execution_started" and .start == 1'"#,
    );
    assert_eq!((code, out.as_str()), (0, "deleted x-new"), "{err}");
    assert_eq!(slept(&shims), 2);
    assert_eq!(
        acted(&shims),
        ["run jobs executions delete x-new --project=fixmate-r0 --region=europe-west1 --quiet"]
    );
}

/// A converge cancelled while its build is in progress: the build WORKING
/// since the script started, named in its output.
#[test]
fn it_names_the_build_in_progress_it_cancelled_during() {
    let shims = shims();
    now(
        &shims,
        "answers/logs",
        &events(&[r#""event":"started","step":"build""#]),
    );
    now(
        &shims,
        "answers/executions",
        &format!("[{}]", execution("x-ten", "ten", false)),
    );
    at(&shims, 1, "answers/builds-regional", "b-7\n");
    let (code, out, err) = cancel(
        &shims,
        r#"cancel ten 1 build 'event:.event == "started" and .step == "build"'"#,
    );
    assert_eq!(
        (code, out.as_str()),
        (0, "build b-7\ncancelled x-ten"),
        "{err}"
    );
    assert_eq!(slept(&shims), 1);
    let log = shims.log("gcloud");
    let list = log.lines().find(|l| l.starts_with("builds list")).unwrap();
    assert!(
        list.contains(r#"--region=europe-west1 --filter=status="WORKING" AND createTime>="20"#),
        "{list}"
    );
    assert_eq!(acted(&shims).len(), 1);
}

/// Another writer's lock record is no execution's: the script gives up at
/// its timeout, in polls of 5 seconds, having touched nothing; a bad use is
/// refused before any poll.
#[test]
fn it_gives_up_at_its_timeout_touching_nothing() {
    let shims = shims();
    let foreign = r#"{"ID":"0123456789abcdef","Who":"me@laptop","Operation":"OperationTypeApply"}"#;
    now(&shims, "objects/state/locked/sandcastle.lock", foreign);
    let (code, out, err) = cancel(&shims, "cancel locked 2 lock");
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(
        err.contains("locked seq 2: no lock in 1200s; nothing done"),
        "{err}"
    );
    assert_eq!(slept(&shims), 240);
    assert_eq!(acted(&shims), Vec::<String>::new());

    for bad in [
        "stop locked 2 lock",
        "cancel locked 0 lock",
        "cancel locked 2",
        "cancel locked 2 locks",
        "cancel locked 2 'event:.event =='",
    ] {
        let (code, _, err) = cancel(&shims, bad);
        assert_eq!(code, 2, "{bad}: {err}");
    }
    assert_eq!(slept(&shims), 240);
    assert_eq!(acted(&shims), Vec::<String>::new());
}

/// Each cancellation the walk runs is a valid use of the script: given no
/// time, it gives up (1) rather than being refused (2).
#[test]
fn the_walks_cancellations_are_each_a_valid_use() {
    let shims = shims();
    let walk = read(format!("{ROOT}/demo/gcp-walk-49.md"));
    let uses: Vec<&str> = walk
        .lines()
        .filter_map(|l| l.strip_prefix("scripts/gcp-cancel.sh "))
        .map(|rest| rest.split(" >").next().unwrap())
        .collect();
    assert!(uses.len() >= 8, "{uses:?}");
    for args in uses {
        let script = format!(
            "SANDCASTLE_GCP_CANCEL_TIMEOUT=0 {} scripts/gcp-cancel.sh {args}",
            env()
        );
        let (code, _, err) = shims.run(A, None, &script);
        assert_eq!(code, 1, "{args}: {err}");
    }
    assert_eq!(acted(&shims), Vec::<String>::new());
}
