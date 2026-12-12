//! What `gcp-up.sh` does in a project, with the shims of `gcp_shims` in
//! place of `gcloud`, `tofu`, `curl` and the binary: the bring-up and what
//! it prints (`gcp_seed`: the config it seeds and the image it keeps;
//! `gcp_down`: the teardown, after a partial start too).

use std::collections::BTreeMap;

use super::gcp::A;
use super::gcp_shims::{OUTPUTS, Shims};

pub(super) const APIS: &str = "run.googleapis.com\nstorage.googleapis.com\nartifactregistry.googleapis.com\n\
                    secretmanager.googleapis.com\niam.googleapis.com\ncloudscheduler.googleapis.com\ncloudresourcemanager.googleapis.com\n\
                    logging.googleapis.com\n";
pub(super) const P: &str = "--project=fixmate-r0";
const GITHUB_URL: &str = "https://sc-e4edd498-github-123456789012.europe-west1.run.app";
/// The bucket of the fake GitHub's state.
pub(super) const GITHUB_STATE: &str = "sc-e4edd498-github-state-123456789012";
/// The bucket of the stand's shared state, and the source naming it.
pub(super) const SHARED_BUCKET: &str = "sc-e4edd498-shared-state-123456789012";
pub(super) const SHARED: &str = "gs://sc-e4edd498-shared-state-123456789012/shared";

/// The secrets `gcp-up.sh` makes for its fake GitHub.
const SECRETS: [&str; 9] = [
    "stand-credential",
    "github-tokens",
    "github-app-public-key",
    "control",
    "control-two-installations",
    "roots-network",
    "roots-app",
    "roots-network-change",
    "roots-app-change",
];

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
    // last, the roots example's PRs and their replies
    let roots = format!("{GITHUB_URL}/repos/demo/platform/");
    let first = (curl.iter().position(|url| url.starts_with(&roots))).unwrap();
    let (curl, example) = curl.split_at(first);
    assert!(
        example.iter().all(|url| url.starts_with(&roots)),
        "{example:?}"
    );
    assert_eq!(
        curl,
        [
            // the spend's vCPU-seconds and GiB-seconds
            "https://monitoring.googleapis.com/v3/projects/fixmate-r0/timeSeries".to_owned(),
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
    // beside the values, 5 notes of the roots example
    assert_eq!(again.lines().count(), 88);
    assert_eq!(shims.log("git").matches("push ").count(), 1);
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
        (
            "SANDCASTLE_GCP_GITHUB_PAGE",
            &format!("'{GITHUB_URL}/demo/hello/issues?stand={credential}'"),
        ),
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
    // 28 of them the roots example's
    assert_eq!(env.len(), 83);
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
    assert_eq!(vars["image_builder"]["kind"], "cloud_build");
    assert_eq!(vars["approvers"], "demo-approver");
    assert!(
        vars["github_app_key"]
            .as_str()
            .unwrap()
            .contains("the-shims-app-key")
    );
    image
}

/// The image built once on GitHub Actions (HEAD pushed to its stand
/// branch), the fake GitHub's account and secrets, the stand's grant.
fn built_and_granted(shims: &Shims, dir: &std::path::Path) {
    let git = shims.log("git");
    let pushes: Vec<_> = git.lines().filter(|l| l.starts_with("push ")).collect();
    assert_eq!(pushes.len(), 1, "{git}");
    assert!(
        pushes[0].starts_with("push origin HEAD:refs/heads/stand/src-"),
        "{git}"
    );
    let gcloud = shims.log("gcloud");
    assert!(!gcloud.contains("builds submit"), "{gcloud}");
    let account = "sc-e4edd498-github@fixmate-r0.iam.gserviceaccount.com";
    let mut calls = vec![
        format!("iam service-accounts create sc-e4edd498-github {P}"),
        format!("--description=sandcastle-stand={A}"),
        format!(
            "run services replace {}/github.yaml {P} --region=europe-west1",
            dir.display()
        ),
        // its state's bucket, labelled from its creation, its account's alone
        format!(
            "storage buckets create gs://{GITHUB_STATE} {P} --location=europe-west1 \
             --uniform-bucket-level-access --public-access-prevention --soft-delete-duration=0 \
             --labels=sandcastle-stand={A}"
        ),
        format!(
            "storage buckets add-iam-policy-binding gs://{GITHUB_STATE} {P} \
             --member=serviceAccount:{account} --role=roles/storage.objectUser"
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
    for f in SECRETS {
        calls.push(format!(
            "secrets create sc-e4edd498-{f} {P} --replication-policy=automatic --labels=sandcastle-stand={A}"
        ));
        calls.push(format!(
            "secrets versions add sc-e4edd498-{f} {P} --data-file={}/secrets/{f}",
            dir.display()
        ));
    }
    for f in SECRETS
        .into_iter()
        .chain(["github-app-client-secret", "github-webhook-secret"])
    {
        calls.push(format!(
            "secrets add-iam-policy-binding sc-e4edd498-{f} {P} --member=serviceAccount:{account} \
             --role=roles/secretmanager.secretAccessor --condition=None"
        ));
    }
    for call in calls {
        assert!(gcloud.contains(&call), "{call} in {gcloud}");
    }
    // the control repository's configs, uploaded as those secrets
    for (secret, config) in [
        ("control", "gcp_control"),
        ("control-two-installations", "gcp_control_two_installations"),
    ] {
        let (runtime, source) = (output("runtime_account"), output("source_bucket"));
        let expected = shims.lib(A, &format!("{config} {runtime} {source} {SHARED}"));
        let uploaded = read(dir.join("secrets").join(secret));
        assert_eq!(uploaded.trim(), expected, "{secret}");
    }
}

fn the_fake_github(shims: &Shims, dir: &std::path::Path, image: &str) {
    let account = "sc-e4edd498-github@fixmate-r0.iam.gserviceaccount.com";
    // the fake GitHub: public without allUsers, one instance always on, its
    // secrets (its control repository's config among them, which the
    // image's /stand/control links to) each a volume, mode 0400, its args
    // gcp_github_args's, its state in its bucket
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
    let call = format!("gcp_github_args {} {GITHUB_STATE}", output("public_url"));
    let expected = shims.lib(A, &call);
    assert_eq!(args, expected.lines().collect::<Vec<_>>());
    // each branch of the image's control repository is a mounted secret,
    // at the repository and path the stand's settings name
    let dockerfile = read(format!("{}/bootstrap/gcp/Dockerfile", super::ROOT)).replace("\\\n", " ");
    let dockerfile = dockerfile.split_whitespace().collect::<Vec<_>>().join(" ");
    for (secret, branch) in [
        ("control", "main"),
        ("control-two-installations", "two-installations"),
    ] {
        let link = shims.lib(
            A,
            &format!(
                "echo \"/secrets/{secret}/{secret} /stand/control/$CONTROL_REPO/{branch}/$CONTROL_PATH\""
            ),
        );
        assert!(
            dockerfile.contains(&format!("ln -s {link} ")),
            "{dockerfile}"
        );
    }
    let volumes = spec["volumes"].as_sequence().unwrap();
    let mounts = container["volumeMounts"].as_sequence().unwrap();
    assert_eq!((volumes.len(), mounts.len()), (11, 11));
    let flag = args
        .iter()
        .position(|a| *a == "--state-bucket")
        .expect("--state-bucket");
    assert_eq!(args[flag + 1], GITHUB_STATE);
    for (volume, mount) in volumes.iter().zip(mounts) {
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

/// Whether `gcloud` or `tofu` changed anything in the project: a call that
/// creates, binds, deploys, runs, applies or deletes.
fn changed_the_project(shims: &Shims) -> bool {
    let verbs = [
        "create", "add", "replace", "execute", "delete", "deploy", "update",
    ];
    let gcloud = shims.log("gcloud");
    !shims.log("tofu").is_empty()
        || gcloud
            .lines()
            .any(|l| l.split(' ').take(4).any(|w| verbs.contains(&w)))
}

/// `gcp-up.sh` resolves its image before its first change to the project:
/// an image ghcr holds is copied, never asked for; a push GitHub refuses,
/// or a branch `stand/<tag>` whose build ended with no image, stops it with
/// nothing changed, each naming what to do; a branch whose build `gh` does
/// not see is waited for, a bounded wait that names what to do when it ends.
#[test]
fn image_resolved_before_bootstrap() {
    // a refused push names the credential it needs
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.push_refused();
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 75, "{err}");
    assert!(
        err.contains("give git a credential whose push of stand/** to umum-ai/sandcastle triggers GitHub Actions"),
        "{err}"
    );
    assert!(err.ends_with("nothing was changed in fixmate-r0"), "{err}");
    assert!(!changed_the_project(&shims), "{}", shims.log("gcloud"));

    // a stale branch: its build ended, no image, nothing pushed again
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.stand_branch();
    let run = "https://github.com/umum-ai/sandcastle/actions/runs/7";
    shims.answer("gh-run", &format!("completed {run}\n"));
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 1, "{err}");
    let tag = shims.lib(A, "scripts/image-tag.sh");
    for said in [
        format!(
            "the branch stand/{tag} of origin exists, but ghcr.io/umum-ai/sandcastle:{tag} is not published"
        ),
        format!("completed {run}"),
        format!("gh workflow run image.yml -R umum-ai/sandcastle --ref stand/{tag}"),
        "gh run rerun".to_owned(),
        format!("or publish ghcr.io/umum-ai/sandcastle:{tag}"),
    ] {
        assert!(err.contains(&said), "{said} in {err}");
    }
    assert!(!shims.log("git").contains("push "), "{}", shims.log("git"));
    assert!(!changed_the_project(&shims), "{}", shims.log("gcloud"));

    // a branch stack-build.sh pushed, whose build gh cannot see: waited for
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.stand_branch();
    shims.gh_blind();
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    assert!(
        err.contains(&format!(
            "stand/{tag} of origin is there, its build not found"
        )),
        "{err}"
    );
    assert!(!shims.log("git").contains("push "), "{}", shims.log("git"));

    // a branch whose build gh cannot see, and no image ever: the bounded
    // wait (its sleeps the shim's) ends naming what makes the image appear
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.stand_branch();
    shims.answer("gh-run", "");
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 1, "{err}");
    for said in [
        format!("ghcr.io/umum-ai/sandcastle:{tag} did not appear within 20 minutes"),
        format!("gh workflow run image.yml -R umum-ai/sandcastle --ref stand/{tag}"),
        "gh run rerun".to_owned(),
        format!("or publish ghcr.io/umum-ai/sandcastle:{tag}"),
    ] {
        assert!(err.contains(&said), "{said} in {err}");
    }
    assert!(err.ends_with("nothing was changed in fixmate-r0"), "{err}");
    assert_eq!(shims.log("sleep").lines().count(), 39);
    assert!(!shims.log("git").contains("push "), "{}", shims.log("git"));
    assert!(!changed_the_project(&shims), "{}", shims.log("gcloud"));

    // an image ghcr holds: copied by its digest, asked of nobody
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let ghcr = shims.dir.path().join("ghcr");
    std::fs::create_dir(&ghcr).unwrap();
    std::fs::write(ghcr.join(&tag), format!("sha256:{}\n", "e".repeat(64))).unwrap();
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    assert_eq!(shims.log("git"), "");
    assert_eq!(
        shims.images("sc-e4edd498-instance")[&format!("sandcastle:{tag}")],
        format!("sha256:{}", "e".repeat(64))
    );
    assert!(err.contains("was reused; its build: unknown"), "{err}");
}
