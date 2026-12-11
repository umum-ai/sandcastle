//! What `gcp-down.sh` removes in a project, with the shims of `gcp_shims`:
//! each kind of its key alone, its state kept while something stays, and a
//! partial start removed beside another key (`gcp_stand`: the bring-up).

use super::gcp::{A, B};
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, GITHUB_STATE, P, gcp_up};

/// The removals gcp-down issued, in order.
fn removals(shims: &Shims) -> Vec<String> {
    let removal = |l: &&str| {
        l.contains(" delete ")
            || l.starts_with("storage rm")
            || l.contains("remove-iam-policy-binding")
    };
    shims
        .log("gcloud")
        .lines()
        .filter(removal)
        .map(str::to_owned)
        .collect()
}

#[test]
fn gcp_down_removes_each_kind_of_its_key_alone() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let sa = |name: &str| format!("sc-e4edd498-{name}@fixmate-r0.iam.gserviceaccount.com");
    let ar = "projects/fixmate-r0/locations/europe-west1/repositories";
    shims.answer(
        "services",
        &format!(
            "sc-e4edd498-serve\t{A}\nsc-e4edd498-github\t{A}\nsc-e4edd498-walk-hello\t{A}\n\
             sc-e4edd498-web\t{B}\n"
        ),
    );
    shims.answer(
        "jobs",
        &format!("sc-e4edd498-converge\t{A}\nsc-e4edd498-converge-b\t{B}\n"),
    );
    let cs = "projects/fixmate-r0/locations/europe-west1/jobs";
    shims.answer(
        "schedules",
        &format!(
            "{cs}/sc-e4edd498-tick\tsandcastle-stand={A}\n{cs}/sc-e4edd498-tick-b\tsandcastle-stand={B}\n\
             {cs}/sc-e4edd498-other\n"
        ),
    );
    shims.answer(
        "buckets",
        &format!("sc-e4edd498-store-1\t{A}\nsc-e4edd498-store-2\t{B}\nsc-e4edd498-x\n"),
    );
    shims.answer(
        "repositories",
        &format!("{ar}/sc-e4edd498-instance\t{A}\n{ar}/sc-e4edd498-images\t{B}\n"),
    );
    shims.answer(
        "secrets",
        &format!(
            "projects/1/secrets/sc-e4edd498-settings\t{A}\nprojects/1/secrets/sc-e4edd498-x\t{B}\n"
        ),
    );
    // the instance's log view (its description the owner), and another key's
    shims.answer(
        "views",
        &format!(
            "sc-e4edd498-jobs\tsandcastle-stand={A}\nsc-e4edd498-jobs-b\tsandcastle-stand={B}\n"
        ),
    );
    shims.answer(
        "accounts",
        &format!(
            "{}\tsandcastle-stand={A}\n{}\tsandcastle-stand={B}\n{}\tSandcastle stagings\n",
            sa("deployer"),
            sa("runtime"),
            sa("other")
        ),
    );
    // its account's binding, and the deleted form of one an earlier run removed
    shims.answer(
        "policy",
        &format!(
            "roles/run.admin\tserviceAccount:{}\nroles/logging.logWriter\tserviceAccount:{}\n\
             roles/run.admin\tdeleted:serviceAccount:{}?uid=id-old\n\
             roles/run.admin\tdeleted:serviceAccount:{}?uid=id-unknown\nroles/owner\tuser:someone@example.com\n",
            sa("deployer"),
            sa("runtime"),
            sa("builder"),
            sa("other")
        ),
    );
    let dir = shims.stand("fixmate-r0", A);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("account-ids"), "id-old\n").unwrap();
    shims.live();

    let (code, _, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 0, "{err}");
    assert!(!dir.exists());
    let region = "--region=europe-west1 --quiet";
    assert_eq!(
        removals(&shims),
        [
            format!("scheduler jobs delete sc-e4edd498-tick {P} --location=europe-west1 --quiet"),
            format!("run jobs delete sc-e4edd498-converge {P} {region}"),
            format!("run services delete sc-e4edd498-serve {P} {region}"),
            format!("run services delete sc-e4edd498-github {P} {region}"),
            format!("run services delete sc-e4edd498-walk-hello {P} {region}"),
            format!("storage rm --recursive --all-versions gs://sc-e4edd498-store-1 {P}"),
            format!(
                "artifacts repositories delete sc-e4edd498-instance {P} --location=europe-west1 --quiet"
            ),
            format!("secrets delete sc-e4edd498-settings {P} --quiet"),
            format!(
                "logging views delete sc-e4edd498-jobs {P} --bucket=_Default --location=global --quiet"
            ),
            format!(
                "projects remove-iam-policy-binding fixmate-r0 --member=deleted:serviceAccount:{}?uid=id-old --role=roles/run.admin --all",
                sa("builder")
            ),
            format!(
                "projects remove-iam-policy-binding fixmate-r0 --member=serviceAccount:{} --role=roles/run.admin --all",
                sa("deployer")
            ),
            format!("iam service-accounts delete {} {P} --quiet", sa("deployer")),
        ]
    );
}

/// gcp-up's collision check lists the log views: one of the prefix whose
/// description names another key stops it before it changes anything.
#[test]
fn gcp_up_refuses_a_log_view_of_its_prefix_owned_by_another_key() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.answer(
        "views",
        &format!("sc-e4edd498-jobs\tsandcastle-stand={B}\n"),
    );
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("holds what") && err.contains("views: sc-e4edd498-jobs"),
        "{err}"
    );
    assert!(shims.log("gcloud").contains("logging views list"));
}

#[test]
fn gcp_down_keeps_its_state_while_something_stays() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.answer("buckets", &format!("sc-e4edd498-store-1\t{A}\n"));
    shims.answer("secrets", &format!("sc-e4edd498-settings\t{A}\n"));
    shims.answer(
        "accounts",
        &format!("sc-e4edd498-deployer@p.iam.gserviceaccount.com\tsandcastle-stand={A}\n"),
    );
    shims.answer(
        "policy",
        "roles/run.admin\tserviceAccount:sc-e4edd498-deployer@p.iam.gserviceaccount.com\n",
    );
    shims.fail("storage rm *");
    shims.fail("projects remove-iam-policy-binding *");
    let (code, _, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("run gcp-down again"), "{err}");
    let dir = shims.stand("fixmate-r0", A);
    assert!(dir.exists());
    // the rest went; the account stays while its binding does
    let log = removals(&shims);
    assert!(
        log.iter()
            .any(|l| l.starts_with("secrets delete sc-e4edd498-settings")),
        "{log:?}"
    );
    assert!(
        !log.iter()
            .any(|l| l.starts_with("iam service-accounts delete")),
        "{log:?}"
    );
}

#[test]
fn a_partial_start_of_one_key_goes_and_another_keys_stays() {
    let shims = Shims::new("ya29.t");
    // the run API not on yet: nothing of it is listed
    shims.answer("apis", "storage.googleapis.com\niam.googleapis.com\n");
    shims.ghcr_denied();
    for id in [A, B] {
        let (code, _, err) = gcp_up(&shims, id);
        assert_eq!(code, 1, "{err}");
        assert!(
            err.contains("could not read ghcr.io/umum-ai/sandcastle:src-"),
            "{err}"
        );
        assert!(
            shims
                .stand("fixmate-r0", id)
                .join("secrets/stand-credential")
                .exists()
        );
    }
    assert!(!shims.log("gcloud").contains("run services list"));
    shims.answer(
        "buckets",
        &format!("sc-e4edd498-store-1\t{A}\nsc-e4edd498-store-2\t{B}\n"),
    );
    shims.answer(
        "accounts",
        &format!("sc-e4edd498-deployer@p.iam.gserviceaccount.com\tsandcastle-stand={B}\n"),
    );

    // B refuses to start beside A's bucket, naming it
    let applies = shims.log("tofu").matches(" apply ").count();
    let (code, _, err) = gcp_up(&shims, B);
    assert_eq!(code, 1);
    assert!(err.contains("buckets: sc-e4edd498-store-1"), "{err}");
    assert!(!err.contains("store-2"), "{err}");
    assert_eq!(shims.log("tofu").matches(" apply ").count(), applies);

    // A's removal in another project, which holds nothing of A, leaves
    // fixmate-r0's state alone
    let buckets = format!("sc-e4edd498-store-1\t{A}\nsc-e4edd498-store-2\t{B}\n");
    shims.answer("buckets", &format!("sc-e4edd498-store-2\t{B}\n"));
    let (code, _, err) = shims.run(A, Some("fixmate-r1"), "scripts/gcp-down.sh");
    assert_eq!(code, 0, "{err}");
    assert!(shims.stand("fixmate-r0", A).exists());
    shims.answer("buckets", &buckets);
    shims.live();
    let (code, _, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 0, "{err}");
    assert!(!shims.stand("fixmate-r0", A).exists());
    assert!(
        shims
            .stand("fixmate-r0", B)
            .join("secrets/stand-credential")
            .exists()
    );
    // (the shim lists the same in every project)
    let log: Vec<_> = removals(&shims)
        .into_iter()
        .filter(|l| l.ends_with(P))
        .collect();
    assert_eq!(
        log,
        [format!(
            "storage rm --recursive --all-versions gs://sc-e4edd498-store-1 {P}"
        )]
    );
    assert!(!shims.log("gcloud").contains("delete sc-e4edd498-deployer"));
}

/// The bucket of the fake GitHub's state: made by gcp-up.sh with the key's
/// label (`gcp_stand` checks its grant and its mount), removed by
/// gcp-down.sh as one of the key's buckets and counted in its inventory,
/// while it stays too.
#[test]
fn the_fake_githubs_state_bucket_goes_with_the_stand() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let gcloud = shims.log("gcloud");
    let created = format!("storage buckets create gs://{GITHUB_STATE} {P} ");
    let line = gcloud.lines().find(|l| l.starts_with(&created));
    let line = line.expect(&gcloud);
    assert!(
        line.ends_with(&format!(" --labels=sandcastle-stand={A}")),
        "{line}"
    );
    shims.answer("buckets", &format!("{GITHUB_STATE}\t{A}\n"));
    let removed = format!("storage rm --recursive --all-versions gs://{GITHUB_STATE} {P}");
    for (live, code, counted) in [(false, 1, "buckets=1"), (true, 0, "buckets=0")] {
        if live {
            shims.live();
        }
        let (status, out, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
        assert_eq!(status, code, "{err}");
        assert!(
            removals(&shims).contains(&removed),
            "{:?}",
            removals(&shims)
        );
        let inventory = out
            .lines()
            .find(|l| l.starts_with("SANDCASTLE_GCP_INVENTORY="));
        assert!(inventory.expect(&out).contains(counted), "{out}");
        let named = err.contains(&format!("still there: buckets {GITHUB_STATE}"));
        assert_eq!(named, !live, "{err}");
    }
}

/// The stand's env secret, made by gcp-up.sh with the key's label (the
/// stand's `gcp_seed` checks it): removed by gcp-down.sh as one of the key's
/// secrets and counted in its inventory while it stays.
#[test]
fn the_env_secret_goes_with_the_stand_and_is_counted_while_it_stays() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let name = "sc-e4edd498-env-demo-secret";
    shims.answer("secrets", &format!("projects/1/secrets/{name}\t{A}\n"));
    let removed = format!("secrets delete {name} {P} --quiet");
    for (live, code, counted) in [(false, 1, "secrets=1"), (true, 0, "secrets=0")] {
        if live {
            shims.live();
        }
        let (status, out, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
        assert_eq!(status, code, "{err}");
        assert!(
            removals(&shims).contains(&removed),
            "{:?}",
            removals(&shims)
        );
        let inventory = out
            .lines()
            .find(|l| l.starts_with("SANDCASTLE_GCP_INVENTORY="));
        assert!(inventory.expect(&out).contains(counted), "{out}");
        let named = err.contains(&format!("still there: secrets projects/1/secrets/{name}"));
        assert_eq!(named, !live, "{err}");
    }
    assert!(!shims.stand("fixmate-r0", A).exists());
}
