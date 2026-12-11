//! `scripts/stack-e2e.sh` on a host that lacks what it needs, and the last
//! lines of its runs; the project's inventory of `gcp_release_installs`
//! (`examples/e2e/inventory.sh`). On the shims of `gcp_shims`, the suites
//! doubles that print what a test gives them.

use std::{
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::Command,
};

use super::ROOT;
use super::gcp::A;
use super::gcp_shims::Shims;

/// Without cargo, which builds the tests, it names the tool and exits 75
/// (`BLOCKED`), as for any other tool of the host, whatever it is asked.
#[test]
fn stack_e2e_names_a_missing_cargo_and_is_blocked() {
    // a PATH of the shell's own tools alone
    let path = tempfile::tempdir().unwrap();
    for tool in ["bash", "dirname", "sed"] {
        let found = Command::new("bash")
            .args(["-c", "type -P \"$0\"", tool])
            .output()
            .unwrap();
        let found = String::from_utf8(found.stdout).unwrap();
        symlink(found.trim(), path.path().join(tool)).unwrap();
    }
    for args in [
        &["--list", "local_mcp_two_services"][..],
        &["local_mcp_two_services"],
    ] {
        let ran = Command::new(path.path().join("bash"))
            .arg("scripts/stack-e2e.sh")
            .args(args)
            .current_dir(ROOT)
            .env("PATH", path.path())
            .output()
            .unwrap();
        let said = String::from_utf8(ran.stderr).unwrap();
        assert_eq!(ran.status.code(), Some(75), "{args:?}: {said}");
        assert!(said.contains("cargo is not on PATH"), "{args:?}: {said}");
    }
}

/// Writes the program `path`, a bash script of `text`.
fn program(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/usr/bin/env bash\n{text}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Runs `stack-e2e.sh` with `args`, where the suites print `e2e` and
/// `contract` and exit with their codes: its code and stdout. With `up` the
/// local stand is up.
fn ran(args: &str, up: bool, e2e: (&str, u8), contract: (&str, u8)) -> (i32, String) {
    ran_with("", args, up, e2e, contract)
}

/// [`ran`] with the variables `set`, as `export` takes them.
fn ran_with(
    set: &str,
    args: &str,
    up: bool,
    e2e: (&str, u8),
    contract: (&str, u8),
) -> (i32, String) {
    let shims = Shims::new("ya29.t");
    let d = shims.dir.path();
    for tool in ["cargo", "mise", "docker"] {
        program(&d.join("bin").join(tool), "");
    }
    for (suite, (text, code)) in [("e2e", e2e), ("contract", contract)] {
        let printed = d.join(format!("{suite}.txt"));
        std::fs::write(&printed, text).unwrap();
        let list = r#"if [[ "$1" == --list ]]; then shift; printf '%s\n' "$@"; exit; fi"#;
        let text = format!("{list}\ncat '{}'\nexit {code}", printed.display());
        program(&d.join("target/debug/examples").join(suite), &text);
    }
    if up {
        let stand = d.join("sandcastle/stacks").join(A);
        std::fs::create_dir_all(&stand).unwrap();
        std::fs::write(stand.join("stack.env"), "").unwrap();
    }
    let env = format!(
        "export {set} CARGO_TARGET_DIR='{0}/target' EPIC_EVIDENCE='{0}/logs' \
         _SANDCASTLE_GCP_SPEND_MEASURED='1.00 1.00 estimate'",
        d.display()
    );
    let script = format!("{env}; scripts/stack-e2e.sh {args}");
    let (code, out, err) = shims.run(A, Some("fixmate-r0"), &script);
    assert!(!out.is_empty(), "{err}");
    (code, out)
}

/// The end of `out` from the script's own last word on.
fn end(out: &str) -> &str {
    &out[out.rfind("\nstack-e2e: ").expect("no last word") + 1..]
}

const E2E: &str = "\
e2e: local_failures_told
  - created e2e-build
ok   local_failures_told (9s)
e2e: local_comment_cli_rest
  - commented
FAIL local_comment_cli_rest (126s): expected a reply saying \"ready\"; got: Some(
    Object {
        \"body\": String(\"…\"),
    },
)
";
const HOLDS: &str = "\
contract: commit c0
verdict contract_stale_etag: true
  jobs.run: 200
";

#[test]
fn stack_e2e_ends_by_naming_every_test_that_did_not_pass() {
    let names = "local_failures_told local_comment_cli_rest contract_stale_etag";
    let contract = "\
contract: commit c0
verdict contract_execution_cancelled: true
  the recovery reads it alive: false
verdict contract_stale_etag: false
  does not hold: a job made anew has another uid.
  jobs.run: 200 and the operation succeeded; executions made: 1
  the service's delete: 409 {\"error\":{\"code\":409,\"message\":\"Conflict for resource \
'sc-contract-service': version '1796931692497113' was specified but current version is \
'1796931705474830'.\",\"status\":\"ABORTED\"}}; its get then: 200 OK
  the job before its run: Identity { uid: \"5f0c\", generation: \"2\" }, after it: Identity { uid: \
\"5f0c\", generation: \"2\" }
  its template updated: Identity { uid: \"5f0c\", generation: \"5\" }; deleted and made anew: \
Identity { uid: \"5f0c\", generation: \"1\" }
broke contract_job_tag: no verdict: GET https://run: 503
contract: removed job projects/p/jobs/j
";
    let points = "contract_execution_cancelled contract_job_tag";
    let (code, out) = ran(&format!("{names} {points}"), true, (E2E, 1), (contract, 1));
    assert_eq!(code, 1, "{out}");
    // what the suites printed stays, in full
    assert!(out.contains(E2E) && out.contains(contract), "{out}");
    let told = "\
stack-e2e: not all passed, of 5:
  local_comment_cli_rest: (126s): expected a reply saying \"ready\"; got: Some( Object { \"body\": String(\"…\"), }, )
  contract_stale_etag: false does not hold: a job made anew has another uid. jobs.run: 200 and the \
operation succeeded; executions made: 1 the service's delete: 409 \
{\"error\":{\"code\":409,\"message\":\"Conflict for resource 'sc-contract-service': version \
'1796931692497113' was specified but current version is \
'1796931705474830'.\",\"status\":\"ABORTED\"}}; its get then: 200 OK the job before its run: \
Identity { uid: \"5f0c\", …
  contract_job_tag: no verdict: GET https://run: 503";
    assert_eq!(end(&out), told);
}

/// A long cause keeps the whole words of its first 400 characters, whatever
/// the locale and whether the machine's `awk` counts bytes or characters.
#[test]
fn stack_e2e_cuts_a_long_cause_at_400_characters_in_every_locale() {
    let long = format!("FAIL local_failures_told (1s): {}\n", "слово ".repeat(200));
    // "(1s): " and 65 words of 6 characters are 396; the 66th does not fit
    let kept = format!("  local_failures_told: (1s): {}…", "слово ".repeat(65));
    for locale in ["C", "C.UTF-8"] {
        let set = format!("LC_ALL={locale}");
        let (_, out) = ran_with(&set, "local_failures_told", true, (&long, 1), ("", 0));
        assert_eq!(end(&out).lines().nth(1), Some(&*kept), "{locale}");
    }
}

#[test]
fn stack_e2e_ends_by_saying_what_kept_a_test_from_its_end() {
    // a suite that died in a test, and what the contract tests left behind
    let died = "e2e: local_failures_told\nthread 'main' panicked\n";
    let left = format!("{HOLDS}contract: left behind: jobs/sc-contract-etag\n");
    let args = "local_failures_told contract_stale_etag";
    let (code, out) = ran(args, true, (died, 101), (&left, 1));
    let told = "\
stack-e2e: not all passed, of 2:
  local_failures_told: it gave no result; the last line is: thread 'main' panicked
  contract: left behind: jobs/sc-contract-etag";
    assert_eq!((code, end(&out)), (1, told));

    // no stand: its tests did not run, the points did
    let (code, out) = ran(args, false, (E2E, 0), (HOLDS, 0));
    assert_eq!(code, 1, "{out}");
    let end = end(&out);
    assert!(
        end.contains(
            "local_failures_told: it gave no result; the last line is: stack-e2e: the stand of"
        ) && end.lines().count() == 2,
        "{end}"
    );
}

#[test]
fn stack_e2e_ends_by_saying_that_all_passed() {
    let args = "local_failures_told contract_stale_etag";
    let (code, out) = ran(
        args,
        true,
        ("ok   local_failures_told (9s)\n", 0),
        (HOLDS, 0),
    );
    assert_eq!((code, end(&out)), (0, "stack-e2e: all passed, 2 of 2"));
}

/// The inventory's script on `shims`, `gcloud` answering the first `refused`
/// reads of the project's policy with the error `said`: its code, its stdout
/// and how often the policy was read.
fn inventory(limit: u32, refused: u32, said: &str) -> (i32, String, usize) {
    let shims = Shims::new("ya29.t");
    let d = shims.dir.path();
    shims.answer("apis", "run.googleapis.com\nstorage.googleapis.com\n");
    shims.answer("services", "someone\tno\n");
    shims.answer("policy", "roles/owner\tuser:o\n");
    let gcloud = d.join("bin/gcloud");
    std::fs::rename(&gcloud, d.join("answers-gcloud")).unwrap();
    std::fs::write(d.join("said"), said).unwrap();
    program(
        &gcloud,
        &format!(
            "D='{}'\n{}",
            d.display(),
            format_args!(
                r#"if [[ "$*" == *get-iam-policy* ]]; then
  echo read >>"$D/reads"
  (($(wc -l <"$D/reads") > {refused})) || {{ echo '{{"bindings": []}}'; cat "$D/said" >&2; exit 1; }}
fi
exec "$D/answers-gcloud" "$@""#
            )
        ),
    );
    let script =
        format!("INVENTORY_LIMIT={limit} crates/sandcastle/examples/e2e/inventory.sh owners");
    let (code, out, _) = shims.run(A, Some("fixmate-r0"), &script);
    let reads = std::fs::read_to_string(d.join("reads")).unwrap();
    (code, out, reads.lines().count())
}

/// What Google puts off is asked again, for a time; a listing that failed
/// ends the inventory, which is then none.
#[test]
fn the_e2e_inventory_asks_again_what_google_puts_off() {
    let whole = "services someone\nmember roles/owner user:o";
    for passing in [
        "ERROR: (gcloud.projects.get-iam-policy) HttpError accessing <https://g>: response: \
         <{'vary': 'Origin', 'status': 429}>, content <{}>",
        "ERROR: (gcloud.projects.get-iam-policy) RESOURCE_EXHAUSTED: Quota exceeded",
        "ERROR: (gcloud.storage.ls) HTTPError 503: try later",
        "ERROR: (gcloud.run.services.list) Internal Server Error",
    ] {
        assert_eq!(
            inventory(600, 2, passing),
            (0, whole.into(), 3),
            "{passing}"
        );
        let (code, _, reads) = inventory(0, 9, passing);
        assert_eq!((code, reads), (1, 1), "{passing}");
    }
    let refused = "ERROR: (gcloud.projects.get-iam-policy) PERMISSION_DENIED: the caller has no \
                   permission on projects/983353922399, HTTPError 403";
    let (code, _, reads) = inventory(600, 9, refused);
    assert_eq!((code, reads), (1, 1));
}
