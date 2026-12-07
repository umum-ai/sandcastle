//! What `gcp-up.sh` and `gcp-down.sh` do in a project, with the shims of
//! `gcp_shims` in place of `gcloud`, `tofu`, `curl` and the binary: the
//! bring-up and what it prints, the refusal of another key's resources, the
//! removal of each kind, and a partial start removed beside another key
//! (`gcp_seed`: the config it seeds and the image it keeps).

use std::collections::BTreeMap;

use super::gcp::{A, B};
use super::gcp_shims::{OUTPUTS, Shims};

pub(super) const APIS: &str = "run.googleapis.com\nstorage.googleapis.com\nartifactregistry.googleapis.com\n\
                    secretmanager.googleapis.com\niam.googleapis.com\ncloudscheduler.googleapis.com\n";
const P: &str = "--project=fixmate-r0";
const GITHUB_URL: &str = "https://sc-e4edd498-github-123456789012.europe-west1.run.app";

pub(super) fn output(name: &str) -> &'static str {
    OUTPUTS.iter().find(|(n, _)| *n == name).unwrap().1
}

pub(super) fn read(path: impl AsRef<std::path::Path>) -> String {
    std::fs::read_to_string(path).unwrap()
}

pub(super) fn gcp_up(shims: &Shims, id: &str) -> (i32, String, String) {
    shims.run(id, Some("fixmate-r0"), "scripts/gcp-up.sh")
}

#[test]
fn gcp_up_brings_the_stand_up_and_prints_it() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    // its own leftovers stop nothing
    shims.answer("services", &format!("sc-e4edd498-github\t{A}\n"));
    let (code, out, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let dir = shims.stand("fixmate-r0", A);
    let (agent, approver) = printed(&dir, &out);
    let image = bootstrapped(&shims, &dir);
    built_and_granted(&shims, &dir);
    the_fake_github(&shims, &dir, &image);

    // health of both, the approver's exchange and approval, then demo-agent's
    let serve = output("public_url");
    let curl: Vec<_> = shims
        .log("curl")
        .lines()
        .map(|l| l.split(' ').next().unwrap().to_owned())
        .collect();
    assert_eq!(
        curl,
        [
            "https://monitoring.googleapis.com/v3/projects/fixmate-r0/timeSeries".to_owned(),
            format!("{GITHUB_URL}/repos/demo/hello"),
            format!("{serve}/v1/health"),
            format!("{serve}/oauth/token"),
            format!("{serve}/v1/config"),
            format!("{serve}/v1/config/0123456789abcdef"),
            format!("{serve}/oauth/token"),
        ]
    );
    let args = shims.log("curl");
    let args: Vec<_> = args
        .lines()
        .map(|l| l.split(" stdin: ").next().unwrap())
        .collect();
    assert!(
        !args
            .iter()
            .any(|a| a.contains(agent.as_str()) || a.contains(approver.as_str())),
        "{args:?}"
    );

    // again: the same image, not built twice
    let (code, again, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    assert_eq!(again.lines().count(), 44);
    assert_eq!(shims.log("gcloud").matches("builds submit").count(), 1);
    // its first step keeps the image serve runs
    let tofu = shims.log("tofu");
    let applies: Vec<_> = tofu.lines().filter(|l| l.contains(" apply ")).collect();
    assert_eq!(applies.len(), 4, "{tofu}");
    assert_eq!(applies[2], applies[3]);
}

/// What gcp-up printed and wrote to gcp.env: the stand's values and the
/// demo tokens, random and owner-only like every secret; demo-agent's and
/// the approver's GitHub tokens.
fn printed(dir: &std::path::Path, out: &str) -> (String, String) {
    assert_eq!(out, read(dir.join("gcp.env")).trim());
    let env: BTreeMap<_, _> = out.lines().filter_map(|l| l.split_once('=')).collect();
    // a random token of each demo account and bot, owner-only like every secret
    let tokens: BTreeMap<_, _> = read(dir.join("secrets/github-tokens"))
        .lines()
        .map(|l| {
            l.split_once(' ')
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
                .unwrap()
        })
        .collect();
    let logins: Vec<_> = tokens.keys().map(String::as_str).collect();
    assert_eq!(
        logins,
        [
            "demo-agent",
            "demo-approver",
            "demo-bot[bot]",
            "demo-outsider",
            "demo-reader"
        ]
    );
    assert!(tokens.values().all(|t| t.len() == 52), "{tokens:?}");
    for file in std::fs::read_dir(dir.join("secrets")).unwrap() {
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &file.unwrap().metadata().unwrap().permissions(),
        );
        assert_eq!(mode & 0o077, 0);
    }
    let agent = &tokens["demo-agent"];
    let approver = &tokens["demo-approver"];
    let credential = read(dir.join("secrets/stand-credential"));
    let expected = [
        ("SANDCASTLE_GCP_PREFIX", "sc-e4edd498"),
        ("SANDCASTLE_GCP_URL", output("public_url")),
        ("SANDCASTLE_GCP_GITHUB_URL", GITHUB_URL),
        ("SANDCASTLE_GCP_GITHUB_CREDENTIAL", &credential),
        ("SANDCASTLE_GCP_GITHUB_TOKEN", agent),
        ("SANDCASTLE_GCP_TOKEN", &format!("sc-{agent}")),
        ("SANDCASTLE_GCP_APPROVER_GITHUB_TOKEN", approver),
        ("SANDCASTLE_GCP_APPROVER_TOKEN", &format!("sc-{approver}")),
        (
            "SANDCASTLE_GCP_CONVERGE_IDENTITY",
            output("deployer_account"),
        ),
        ("SANDCASTLE_GCP_STORE_BUCKET", output("store_bucket")),
        ("SANDCASTLE_GCP_APP_KEY_SECRET", output("app_key_secret")),
        ("SANDCASTLE_GCP_STATE_BUCKET", output("state_bucket")),
        (
            "SANDCASTLE_GCP_IMAGES_REPOSITORY",
            output("images_repository"),
        ),
        ("SANDCASTLE_GCP_CONVERGE_JOB", output("converge_job")),
    ];
    for (key, value) in expected {
        assert_eq!(env[key], value, "{key}");
    }
    assert!(env["SANDCASTLE_GCP_ATTEMPT_TRUST"].contains(output("deployer_account")));
    assert_eq!(env.len(), 44);
    (agent.clone(), approver.clone())
}

/// The bootstrap in two steps, its state under `GCP_DIR`; the image by digest.
fn bootstrapped(shims: &Shims, dir: &std::path::Path) -> String {
    // the bootstrap in two steps, its state under GCP_DIR, the image by digest
    let module = format!("-chdir={}/module", dir.display());
    let tofu = shims.log("tofu");
    let applies: Vec<_> = tofu.lines().filter(|l| l.contains(" apply ")).collect();
    assert!(tofu.lines().all(|l| l.starts_with(&module)), "{tofu}");
    assert_eq!(applies.len(), 2, "{tofu}");
    assert!(!applies[0].contains("image="));
    let held = shims.images("sc-e4edd498-instance");
    assert_eq!(held.len(), 1, "{held:?}");
    let digest = held.values().next().unwrap();
    let image = format!("{}/sandcastle@{digest}", output("instance_repository"));
    assert!(
        applies[1].ends_with(&format!(" -var=image={image}")),
        "{}",
        applies[1]
    );
    let vars: serde_json::Value =
        serde_json::from_str(&read(dir.join("stand.tfvars.json"))).unwrap();
    assert_eq!(vars["prefix"], "sc-e4edd498");
    assert_eq!(vars["labels"], serde_json::json!({"sandcastle-stand": A}));
    assert_eq!(vars["github_url"], GITHUB_URL);
    assert_eq!(vars["approvers"], "demo-approver");
    assert!(
        vars["github_app_key"]
            .as_str()
            .unwrap()
            .contains("the-shims-app-key")
    );
    image
}

/// The image built once, the fake GitHub's account and secrets, the stand's grant.
fn built_and_granted(shims: &Shims, dir: &std::path::Path) {
    let gcloud = shims.log("gcloud");
    let account = "sc-e4edd498-github@fixmate-r0.iam.gserviceaccount.com";
    let mut calls = vec![
        format!(
            "builds submit {src} {P} --config={src}/bootstrap/gcp/cloudbuild.yaml --gcs-source-staging-dir=gs://{}/source",
            output("source_bucket"),
            src = dir.join("src").display()
        ),
        format!("iam service-accounts create sc-e4edd498-github {P}"),
        format!("--description=sandcastle-stand={A}"),
        format!(
            "run services replace {}/github.yaml {P} --region=europe-west1",
            dir.display()
        ),
        format!(
            "iam service-accounts add-iam-policy-binding {} {P} --member=user:stand@example.com \
             --role=roles/iam.serviceAccountTokenCreator --condition=None",
            output("deployer_account")
        ),
        format!(
            "auth print-access-token --impersonate-service-account={}",
            output("deployer_account")
        ),
    ];
    for f in ["stand-credential", "github-tokens", "github-app-public-key"] {
        calls.push(format!(
            "secrets create sc-e4edd498-{f} {P} --replication-policy=automatic --labels=sandcastle-stand={A}"
        ));
        calls.push(format!(
            "secrets versions add sc-e4edd498-{f} {P} --data-file={}/secrets/{f}",
            dir.display()
        ));
    }
    for f in [
        "stand-credential",
        "github-tokens",
        "github-app-public-key",
        "github-app-client-secret",
        "github-webhook-secret",
    ] {
        calls.push(format!(
            "secrets add-iam-policy-binding sc-e4edd498-{f} {P} --member=serviceAccount:{account} \
             --role=roles/secretmanager.secretAccessor --condition=None"
        ));
    }
    for call in calls {
        assert!(gcloud.contains(&call), "{call} in {gcloud}");
    }
}

fn the_fake_github(shims: &Shims, dir: &std::path::Path, image: &str) {
    let account = "sc-e4edd498-github@fixmate-r0.iam.gserviceaccount.com";
    // the fake GitHub: public without allUsers, one instance always on, its
    // secrets each a volume, mode 0400, its args gcp_github_args's
    let service: serde_yaml::Value = serde_yaml::from_str(&read(dir.join("github.yaml"))).unwrap();
    let meta = &service["metadata"];
    assert_eq!(meta["name"], "sc-e4edd498-github");
    assert_eq!(meta["labels"]["sandcastle-stand"], A);
    assert_eq!(
        meta["annotations"]["run.googleapis.com/invoker-iam-disabled"],
        "true"
    );
    let template = &service["spec"]["template"];
    for (key, value) in [
        ("autoscaling.knative.dev/minScale", "1"),
        ("autoscaling.knative.dev/maxScale", "1"),
        ("run.googleapis.com/cpu-throttling", "false"),
    ] {
        assert_eq!(template["metadata"]["annotations"][key], value);
    }
    let spec = &template["spec"];
    assert_eq!(spec["serviceAccountName"], account);
    let container = &spec["containers"][0];
    assert_eq!(container["image"], image);
    let args: Vec<_> = container["args"]
        .as_sequence()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    let expected = shims.lib(A, &format!("gcp_github_args {}", output("public_url")));
    assert_eq!(args, expected.lines().collect::<Vec<_>>());
    let volumes = spec["volumes"].as_sequence().unwrap();
    assert_eq!(volumes.len(), 5);
    for (volume, mount) in volumes
        .iter()
        .zip(container["volumeMounts"].as_sequence().unwrap())
    {
        let name = volume["name"].as_str().unwrap();
        assert_eq!(mount["mountPath"], format!("/secrets/{name}").as_str());
        assert_eq!(
            volume["secret"]["secretName"],
            format!("sc-e4edd498-{name}").as_str()
        );
        assert_eq!(volume["secret"]["defaultMode"], 256);
        assert_eq!(volume["secret"]["items"][0]["path"], name);
    }
}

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
    shims.fail("builds submit *");
    for id in [A, B] {
        let (code, _, err) = gcp_up(&shims, id);
        assert_eq!(code, 1, "{err}");
        assert!(err.contains("the image's build failed"), "{err}");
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
