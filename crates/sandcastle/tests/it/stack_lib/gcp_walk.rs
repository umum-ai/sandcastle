//! The walk of `demo/gcp.md`, its own commands run on the shims of
//! `gcp_shims`: the approval's POST and the inventory after a teardown,
//! across up, down, up, down.

use super::ROOT;
use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, gcp_up, read};

/// A key whose prefix is not A's.
const C: &str = "epic-b";
const A_PREFIX: &str = "sc-e4edd498";

fn walk() -> String {
    read(format!("{ROOT}/demo/gcp.md"))
}

/// The inventory's block of `demo/gcp.md`, for the prefix `prefix`.
fn inventory(prefix: &str) -> String {
    let text = walk();
    let start = text
        .find("bash -s fixmate-r0 ")
        .expect("the inventory's block");
    let end = start + text[start..].find("\nSH\n").expect("its end") + 4;
    text[start..end].replace("sc-…", prefix)
}

/// Runs the inventory as A in `fixmate-r0`: its code and stdout.
fn count(shims: &Shims) -> (i32, String) {
    let (code, out, err) = shims.run(A, Some("fixmate-r0"), &inventory(A_PREFIX));
    assert!(code == 0 || out.is_empty(), "{code}: {out} {err}");
    (code, out)
}

/// What a start of A and a staging `walk` made, and what C, another key
/// with another prefix, holds, as the listings show them.
fn made(shims: &Shims) {
    let p = A_PREFIX;
    let other = "sc-0000000";
    let lines = |own: &[&str], theirs: &str, owner: &dyn Fn(&str) -> String| {
        let rows = own.iter().map(|n| (*n, A)).chain([(theirs, C)]);
        rows.map(|(n, k)| [n, "\t", &owner(k), "\n"].concat())
            .collect::<String>()
    };
    let label = |k: &str| k.to_owned();
    let described = |k: &str| format!("sandcastle-stand={k}");
    let services = [
        &*format!("{p}-serve"),
        &format!("{p}-github"),
        &format!("{p}-walk-hello"),
    ];
    shims.answer(
        "services",
        &lines(&services, &format!("{other}-serve"), &label),
    );
    shims.answer(
        "jobs",
        &lines(
            &[&format!("{p}-converge")],
            &format!("{other}-converge"),
            &label,
        ),
    );
    let jobs = "projects/fixmate-r0/locations/europe-west1/jobs";
    shims.answer(
        "schedules",
        &lines(
            &[&format!("{jobs}/{p}-reconcile")],
            &format!("{jobs}/{other}-reconcile"),
            &described,
        ),
    );
    let buckets = ["store", "state", "source"].map(|b| format!("{p}-{b}-123456789012"));
    let buckets: Vec<&str> = buckets.iter().map(String::as_str).collect();
    shims.answer(
        "buckets",
        &lines(&buckets, &format!("{other}-store-1"), &label),
    );
    let ar = "projects/fixmate-r0/locations/europe-west1/repositories";
    let repositories = [&*format!("{ar}/{p}-instance"), &format!("{ar}/{p}-images")];
    shims.answer(
        "repositories",
        &lines(&repositories, &format!("{ar}/{other}-images"), &label),
    );
    let secrets = "projects/123456789012/secrets";
    shims.answer(
        "secrets",
        &lines(
            &[&format!("{secrets}/{p}-github-app-key")],
            &format!("{secrets}/{other}-settings"),
            &label,
        ),
    );
    shims.answer(
        "views",
        &lines(
            &[&format!("{p}-jobs")],
            &format!("{other}-jobs"),
            &described,
        ),
    );
    let account = |x: &str| format!("{x}-deployer@fixmate-r0.iam.gserviceaccount.com");
    shims.answer(
        "accounts",
        &lines(&[&account(p)], &account(other), &described),
    );
    shims.answer(
        "policy",
        &format!(
            "roles/run.admin\tserviceAccount:{}\nroles/run.admin\tserviceAccount:{}\n",
            account(p),
            account(other)
        ),
    );
}

/// Up, down, up, down: one build, and after each teardown nothing of the
/// key in the inventory, the other key's left.
#[test]
fn up_down_up_builds_once_and_each_teardown_leaves_an_empty_inventory() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.live();
    for round in 0..2 {
        let (code, _, err) = gcp_up(&shims, A);
        assert_eq!(code, 0, "{round}: {err}");
        made(&shims);
        let (code, before) = count(&shims);
        assert_eq!((code, before.as_str()), (0, "14"), "{round}");
        let (code, _, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
        assert_eq!(code, 0, "{round}: {err}");
        assert_eq!(count(&shims), (0, "0".into()), "{round}");
        // C's are still listed
        let (_, theirs, _) = shims.run(A, Some("fixmate-r0"), &inventory("sc-0000000"));
        assert_eq!(theirs, "9", "{round}");
    }
    assert_eq!(shims.log("git").matches("push ").count(), 1);
}

/// A kind whose API is off counts as empty, whatever it would list; any
/// other failed listing fails the inventory with no count.
#[test]
fn the_inventory_counts_a_disabled_api_as_empty_and_fails_on_another_error() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", "storage.googleapis.com\niam.googleapis.com\n");
    made(&shims);
    shims.answer("buckets", "");
    shims.answer("accounts", "");
    shims.answer("policy", "");
    assert_eq!(count(&shims), (0, "0".into()));
    assert!(!shims.log("gcloud").contains("run services list"));

    shims.answer("apis", APIS);
    assert_eq!(count(&shims).1, "9");
    shims.fail("run jobs list *");
    let (code, out) = count(&shims);
    assert_ne!(code, 0);
    assert_eq!(out, "");
}

/// The walk's approval says its empty body's length, which Cloud Run's
/// front end asks of a POST.
#[test]
fn the_walks_approval_posts_an_empty_body() {
    let shims = Shims::new("ya29.t");
    let text = walk();
    let line = text
        .lines()
        .find(|l| l.contains("/approvals/$id"))
        .expect("the walk's approval");
    let script = format!(
        "SANDCASTLE_GCP_REST_URL=https://serve/v1 SANDCASTLE_GCP_APPROVER_TOKEN=t id=0123456789abcdef; {line}"
    );
    let (code, _, err) = shims.run(A, None, &script);
    assert_eq!(code, 0, "{err}");
    let argv = read(shims.dir.path().join("curl.argv"));
    assert_eq!(argv.lines().count(), 1, "{argv}");
    assert!(
        argv.contains("-X POST --data-binary '' https://serve/v1/approvals/0123456789abcdef "),
        "{argv}"
    );
}
