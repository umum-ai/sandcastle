//! The teardown of what the long-lived roots add to the Google Cloud stand:
//! their job, their identity, the bucket of their states and the secrets of
//! the example's code, each removed and counted among its kind, after a
//! whole start and after one that stopped on its way.

use std::collections::BTreeMap;

use super::gcp::A;
use super::gcp_roots_stand::{CODE, STATES, printed};
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, P, gcp_up, output};

/// What the start made, by kind, as `gcloud` lists it from now on: each
/// resource its calls created with the key's label and, with `bootstrapped`,
/// the roots' job and identity, which `bootstrap/gcp` makes.
fn list_made(shims: &Shims, bootstrapped: bool) -> BTreeMap<&'static str, Vec<String>> {
    let gcloud = shims.log("gcloud");
    let made = |create: &str, owner: &str| -> Vec<String> {
        let calls = gcloud.lines().filter_map(|l| l.strip_prefix(create));
        let own = calls.filter(|l| l.ends_with(&format!("={A}")));
        let names = own.map(|l| l.split(' ').next().unwrap().to_owned());
        names.map(|name| format!("{name}\t{owner}")).collect()
    };
    let described = format!("sandcastle-stand={A}");
    let mut kinds = BTreeMap::from([
        ("buckets", made("storage buckets create gs://", A)),
        ("secrets", made("secrets create ", A)),
        ("jobs", vec![]),
        ("accounts", vec![]),
    ]);
    if bootstrapped {
        kinds.insert("jobs", vec![format!("{}\t{A}", output("roots_job"))]);
        let account = format!("{}\t{described}", output("roots_account"));
        kinds.insert("accounts", vec![account]);
        let binding = format!("roles/any\tserviceAccount:{}\n", output("roots_account"));
        shims.answer("policy", &binding);
    }
    for (kind, lines) in &kinds {
        shims.answer(kind, &(lines.join("\n") + "\n"));
    }
    kinds
}

/// `gcp-down.sh` after the shell's `before`: its code, inventory and stderr.
fn down(shims: &Shims, before: &str) -> (i32, String, String) {
    let script = format!("{before} scripts/gcp-down.sh");
    let (code, out, err) = shims.run(A, Some("fixmate-r0"), &script);
    let inventory = printed(shims, &out)["SANDCASTLE_GCP_INVENTORY"].clone();
    (code, inventory, err)
}

/// The inventory of `counts`, every other kind 0.
fn counted(counts: &[(&str, usize)]) -> String {
    let kinds = [
        "schedules",
        "jobs",
        "services",
        "tags",
        "buckets",
        "repositories",
        "secrets",
        "views",
        "accounts",
        "shared-state",
    ];
    let count = |kind: &str| {
        counts
            .iter()
            .find(|(k, _)| *k == kind)
            .map_or(0, |(_, n)| *n)
    };
    let parts = kinds.map(|kind| format!("{kind}={}", count(kind)));
    parts.join(" ")
}

/// The calls that remove what the roots added.
fn removals(bootstrapped: bool) -> Vec<String> {
    let mut calls = vec![format!(
        "storage rm --recursive --all-versions gs://{STATES} {P}"
    )];
    if bootstrapped {
        let code = CODE.map(|f| format!("secrets delete sc-e4edd498-{f} {P} --quiet"));
        calls.extend(code);
        let (job, account) = (output("roots_job"), output("roots_account"));
        calls.push(format!(
            "run jobs delete {job} {P} --region=europe-west1 --quiet"
        ));
        calls.push(format!("iam service-accounts delete {account} {P} --quiet"));
    }
    calls
}

/// Criterion 14: each kind the roots added is counted while it stays, and
/// removed; the inventory then reads none left.
#[test]
fn gcp_roots_down() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let made = list_made(&shims, true);
    let names = |kind: &str| -> Vec<&str> {
        let lines = made[kind].iter().map(|l| l.split('\t').next().unwrap());
        lines.collect()
    };
    assert!(names("buckets").contains(&STATES), "{made:?}");
    for file in CODE {
        assert!(
            names("secrets").contains(&&*format!("sc-e4edd498-{file}")),
            "{made:?}"
        );
    }

    // a teardown that removes nothing counts and names each
    let (code, inventory, err) = down(&shims, "");
    assert_eq!(code, 1, "{err}");
    let counts: Vec<(&str, usize)> = (made.iter().map(|(kind, all)| (*kind, all.len())))
        .chain([("shared-state", 1)])
        .collect();
    assert_eq!(inventory, counted(&counts));
    for (kind, name) in [
        ("jobs", output("roots_job")),
        ("accounts", output("roots_account")),
        ("buckets", STATES),
        ("secrets", "sc-e4edd498-roots-app-change"),
    ] {
        assert!(
            err.contains(&format!("still there: {kind} {name}\n")),
            "{err}"
        );
    }

    shims.live();
    let (code, inventory, err) = down(&shims, "");
    assert_eq!(code, 0, "{err}");
    assert_eq!(inventory, counted(&[]));
    let gcloud = shims.log("gcloud");
    for call in removals(true) {
        assert!(gcloud.lines().any(|l| l == call), "{call} in {gcloud}");
    }
}

/// A start stopped before the bootstrap applied leaves the bucket alone; one
/// stopped at the example's PRs, all of it and the scripts' links: each goes
/// whole.
#[test]
fn gcp_roots_down_after_a_partial_start() {
    for bootstrapped in [false, true] {
        let shims = Shims::new("ya29.t");
        shims.answer("apis", APIS);
        // a directory whose scripts are printed as links of another
        let dir = shims.dir.path().display().to_string();
        let home = format!("export XDG_STATE_HOME='{dir}/a home' TMPDIR='{dir}/tmp';");
        if bootstrapped {
            shims.fail("*/demo/platform/pulls*");
        } else {
            std::fs::write(shims.dir.path().join("tofu-fails"), "").unwrap();
        }
        let up = format!("{home} scripts/gcp-up.sh");
        let (code, out, err) = shims.run(A, Some("fixmate-r0"), &up);
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        let stopped = if bootstrapped {
            "gcp-up: the roots' example did not start; gcp-down.sh removes what was made"
        } else {
            "gcp-up: the bootstrap's first step failed; gcp-down.sh removes what was made"
        };
        assert!(err.ends_with(stopped), "{err}");
        let links = || {
            let links = std::fs::read_dir(shims.dir.path().join("tmp"));
            links.map_or(0, |all| {
                let dirs = all.map(|dir| std::fs::read_dir(dir.unwrap().path()).unwrap().count());
                dirs.sum()
            })
        };
        assert_eq!(links(), if bootstrapped { 8 } else { 0 });

        let made = list_made(&shims, bootstrapped);
        assert!(
            made["buckets"].contains(&format!("{STATES}\t{A}")),
            "{made:?}"
        );
        assert_eq!(made["secrets"].len() > 1, bootstrapped, "{made:?}");
        shims.live();
        let (code, inventory, err) = down(&shims, &home);
        assert_eq!(code, 0, "{err}");
        assert_eq!(inventory, counted(&[]));
        let gcloud = shims.log("gcloud");
        for call in removals(bootstrapped) {
            assert!(gcloud.lines().any(|l| l == call), "{call} in {gcloud}");
        }
        assert_eq!(links(), 0);
        let stand = format!("a home/sandcastle/gcp/fixmate-r0/{A}");
        assert!(!shims.dir.path().join(stand).exists());
    }
}
