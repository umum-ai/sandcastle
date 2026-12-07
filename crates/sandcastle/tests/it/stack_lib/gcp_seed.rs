//! What `gcp-up.sh` seeds and keeps, with the shims of `gcp_shims`: the
//! config of one built service with Google Cloud's example stack, each
//! key's own when two start at once, and the instance's image kept on the
//! host across a teardown, so that the next start builds nothing.

use super::ROOT;
use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, gcp_up, output, read};

/// A key whose prefix is not A's.
const C: &str = "epic-b";

fn prefix(shims: &Shims, id: &str) -> String {
    shims.lib(id, r#"echo "$GCP_PREFIX""#)
}

#[tokio::test]
async fn gcp_up_seeds_hello_with_the_example_stack_and_keeps_its_image_across_a_teardown() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");

    // the control repository's main: hello built, the example stack, the
    // stand's instance, runtime identity and key label
    let text = shims.submitted(A);
    // as serve parses it
    let parsed = sandcastle_core::config::Config::from_yaml(&text).unwrap();
    assert_eq!(parsed.stack.path, "stack");
    validated(&shims, &text).await;
    let config: serde_yaml::Value = serde_yaml::from_str(&text).unwrap();
    assert_eq!(config["stack"]["repo"], "demo/infra-gcp");
    assert_eq!(config["stack"]["path"], "stack");
    let services = config["services"].as_mapping().unwrap();
    assert_eq!(services.len(), 1);
    assert_eq!(config["services"]["hello"]["repo"], "demo/hello");
    assert_eq!(
        config["services"]["hello"]["build"]["dockerfile"],
        "Dockerfile"
    );
    let env = &config["env"];
    assert_eq!(env["TF_VAR_instance"], "sc-e4edd498");
    assert_eq!(env["TF_VAR_project"], "fixmate-r0");
    assert_eq!(env["TF_VAR_region"], "europe-west1");
    assert_eq!(env["TF_VAR_service_account"], output("runtime_account"));
    assert_eq!(
        env["TF_VAR_labels"],
        format!(r#"{{"sandcastle-stand" = "{A}"}}"#).as_str()
    );

    // the image kept on the host by its tag, read with the host's token
    let images = shims.dir.path().join("sandcastle/gcp-images");
    let instance = "sc-e4edd498-instance";
    let held = shims.images(instance);
    assert_eq!(held.len(), 1, "{held:?}");
    let (tag, digest) = held.into_iter().next().unwrap();
    let tag = tag.strip_prefix("sandcastle:").unwrap().to_owned();
    let image = format!("{}/sandcastle@{digest}", output("instance_repository"));
    assert_eq!(archives(&images), std::slice::from_ref(&tag));
    let crane = shims.log("crane");
    assert!(
        crane.starts_with(&format!("pull --format=oci {image} ")),
        "{crane}"
    );
    let auth = shims.lib(A, "printf oauth2accesstoken:ya29.t | base64 -w0");
    let config = format!(r#"{{"auths":{{"europe-west1-docker.pkg.dev":{{"auth":"{auth}"}}}}}}"#);
    assert!(crane.contains(&config), "{crane}");

    // down: the repository goes, with the staging's service, and not another
    // key's; the image stays on the host
    let other = shims.dir.path().join("ar/sc-0000000-images");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("sandcastle:x"), "sha256:0").unwrap();
    let ar = "projects/fixmate-r0/locations/europe-west1/repositories";
    shims.answer("repositories", &format!("{ar}/{instance}\t{A}\n"));
    shims.answer("services", &format!("sc-e4edd498-walk-hello\t{A}\n"));
    shims.live();
    let (code, _, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 0, "{err}");
    assert!(
        shims
            .log("gcloud")
            .contains("run services delete sc-e4edd498-walk-hello")
    );
    assert!(shims.images(instance).is_empty());
    assert_eq!(shims.images("sc-0000000-images").len(), 1);
    assert!(images.join(&tag).join("index.json").exists());

    // weeks later, another key's start keeps A's last image, not an image
    // nobody's last
    shims.answer("repositories", "");
    shims.answer("services", "");
    std::fs::create_dir(images.join("src-0000000000000000")).unwrap();
    let old = format!(
        "touch -d '20 days ago' {0}/{tag} {0}/src-0000000000000000",
        images.display()
    );
    shims.lib(A, &old);
    let (code, _, err) = gcp_up(&shims, C);
    assert_eq!(code, 0, "{err}");
    let theirs = archives(&images);
    assert!(theirs.contains(&tag), "{theirs:?}");
    assert!(!theirs.contains(&"src-0000000000000000".to_owned()));

    // up again: pushed from the host with its digest, not built
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    // A's once, C's once
    assert_eq!(shims.log("gcloud").matches("builds submit").count(), 2);
    let crane = shims.log("crane");
    let pushes: Vec<_> = crane.lines().filter(|l| l.starts_with("push ")).collect();
    assert_eq!(pushes.len(), 1, "{crane}");
    assert!(
        pushes[0].starts_with(&format!(
            "push {} {}/sandcastle:{tag} ",
            images.join(&tag).display(),
            output("instance_repository")
        )),
        "{crane}"
    );
    assert_eq!(shims.images(instance)[&format!("sandcastle:{tag}")], digest);
    let tofu = shims.log("tofu");
    assert!(
        tofu.lines()
            .last()
            .unwrap()
            .contains(&format!("-var=image={image}")),
        "{tofu}"
    );
}

/// The seeded config as `sandcastle validate` checks it, with the example
/// stack's checkout: the trust check and the stack contract pass.
async fn validated(shims: &Shims, text: &str) {
    let file = shims.dir.path().join("seeded.yaml");
    std::fs::write(&file, text).unwrap();
    let stack = format!("demo/infra-gcp={ROOT}/demo/repos/demo/infra-gcp/main");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = sandcastle::validate::validate(&file, &[stack], &mut out, &mut err)
        .await
        .unwrap();
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
}

/// The host's token gcloud handed back at the start may expire while the
/// image builds: the pull after the build mints a token anew, never the one
/// exported at the start, and so does each measure of the spend.
#[test]
fn the_pull_and_the_spend_after_the_build_mint_a_new_token() {
    let shims = Shims::new("ya29.start");
    shims.answer("apis", APIS);
    std::fs::write(shims.dir.path().join("token-after-build"), "ya29.later").unwrap();
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let crane = shims.log("crane");
    let pull = crane.lines().find(|l| l.starts_with("pull ")).unwrap();
    let auth =
        |token: &str| shims.lib(A, &format!("printf oauth2accesstoken:{token} | base64 -w0"));
    assert!(pull.contains(&auth("ya29.later")), "{crane}");
    assert!(!crane.contains(&auth("ya29.start")), "{crane}");
    // the spend (gcp-down's, after its teardown) mints its own too
    shims.lib(
        A,
        "GOOGLE_OAUTH_ACCESS_TOKEN=ya29.start gcp_spend_run 0 >/dev/null",
    );
    let curl = shims.log("curl");
    let last = curl
        .lines()
        .rfind(|l| l.starts_with("https://monitoring."))
        .unwrap();
    assert!(last.contains("Bearer ya29.later"), "{curl}");
}

/// The second step's apply may outlast the token minted for it: the plan
/// after it runs with a token minted anew.
#[test]
fn the_plan_after_the_second_apply_mints_a_new_token() {
    let shims = Shims::new("ya29.start");
    shims.answer("apis", APIS);
    std::fs::write(shims.dir.path().join("token-after-apply"), "ya29.later").unwrap();
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let log = std::fs::read_to_string(shims.dir.path().join("tofu-token.log")).unwrap();
    let plan = log.lines().find(|l| l.starts_with("plan ")).unwrap();
    assert_eq!(plan, "plan ya29.later", "{log}");
}

/// The archives kept under `images`, by tag.
fn archives(images: &std::path::Path) -> Vec<String> {
    let names = std::fs::read_dir(images)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap());
    let mut tags: Vec<_> = names.filter(|n| n.starts_with("src-")).collect();
    tags.sort();
    tags
}

/// The tag of the staged inputs changes with a file's bytes, its mode
/// alone and a link's target alone.
#[test]
fn the_image_tag_hashes_modes_and_links() {
    let shims = Shims::new("ya29.t");
    let dir = shims.dir.path().join("staged");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("a/migrate.sh"), "true\n").unwrap();
    let tag = || shims.lib(A, &format!("gcp_tag {}", dir.display()));
    let mut seen = vec![tag()];
    assert!(
        seen[0].starts_with("src-") && seen[0].len() == 20,
        "{seen:?}"
    );
    for step in [
        "chmod +x a/migrate.sh",
        "ln -s migrate.sh a/link",
        "ln -sfn other a/link",
        "echo false >a/migrate.sh",
    ] {
        shims.lib(A, &format!("cd {} && {step}", dir.display()));
        let now = tag();
        assert!(!seen.contains(&now), "{step}: {now}");
        seen.push(now);
    }
    assert_eq!(tag(), seen[seen.len() - 1]);
}

#[test]
fn two_keys_starting_at_once_each_build_and_approve_their_own_config() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    // C's whole start runs while A's source waits for its upload
    shims.meanwhile(C);
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let c = read(shims.dir.path().join("meanwhile.code"));
    assert_eq!(
        c.trim(),
        "0",
        "{}",
        read(shims.dir.path().join("meanwhile.err"))
    );
    let (a, c) = (prefix(&shims, A), prefix(&shims, C));
    assert_ne!(a, c);
    for (id, own, other, theirs) in [(A, &a, C, &c), (C, &c, A, &a)] {
        let config = shims.submitted(id);
        assert!(
            config.contains(&format!("TF_VAR_instance: \"{own}\"")),
            "{config}"
        );
        assert!(config.contains(&format!("{own}-runtime@")), "{config}");
        assert!(
            !config.contains(other) && !config.contains(theirs.as_str()),
            "{config}"
        );
    }
    let gcloud = shims.log("gcloud");
    assert_eq!(gcloud.matches("builds submit").count(), 2);
    for p in [&a, &c] {
        assert!(
            gcloud.contains(&format!("--gcs-source-staging-dir=gs://{p}-source-")),
            "{gcloud}"
        );
    }
}
