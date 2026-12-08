//! What `gcp-up.sh` seeds and where its image comes from, with the shims of
//! `gcp_shims`: the config of one built service and one asset service with
//! Google Cloud's example stack, each key's own when two start at once, and
//! the instance's image copied from ghcr by its digest, so that a start
//! after a teardown builds nothing; the image's tag (`scripts/image-tag.sh`); and the image asked
//! for ahead of a start (`scripts/stack-build.sh`).

use super::ROOT;
use super::gcp::A;
use super::gcp_shims::Shims;

/// Where GitHub Actions pushes the image (`GHCR` of `stack-lib/gcp.sh`).
const GHCR: &str = "ghcr.io/umum-ai/sandcastle";
use super::gcp_stand::{APIS, gcp_up, output, read};

/// A key whose prefix is not A's.
const C: &str = "epic-b";

fn prefix(shims: &Shims, id: &str) -> String {
    shims.lib(id, r#"echo "$GCP_PREFIX""#)
}

#[tokio::test]
async fn gcp_up_seeds_hello_with_the_example_stack_and_copies_its_image_from_ghcr() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");

    // the control repository's main: hello built, site's assets, the
    // example stack, the stand's instance, runtime identity and key label
    let text = shims.submitted(A);
    // as serve parses it
    let parsed = sandcastle_core::config::Config::from_yaml(&text).unwrap();
    assert_eq!(parsed.stack.path, "stack");
    validated(&shims, &text).await;
    let config: serde_yaml::Value = serde_yaml::from_str(&text).unwrap();
    assert_eq!(config["stack"]["repo"], "demo/infra-gcp");
    assert_eq!(config["stack"]["path"], "stack");
    let services = config["services"].as_mapping().unwrap();
    assert_eq!(services.len(), 2);
    assert_eq!(config["services"]["hello"]["repo"], "demo/hello");
    assert_eq!(
        config["services"]["hello"]["build"]["dockerfile"],
        "Dockerfile"
    );
    let site = &config["services"]["site"];
    assert_eq!(site["repo"], "demo/site");
    assert_eq!(site["build"]["target"], "assets");
    assert_eq!(site["build"]["output"], "assets");
    let env = &config["env"];
    assert_eq!(env["TF_VAR_instance"], "sc-e4edd498");
    assert_eq!(env["TF_VAR_project"], "fixmate-r0");
    assert_eq!(env["TF_VAR_region"], "europe-west1");
    assert_eq!(env["TF_VAR_service_account"], output("runtime_account"));
    assert_eq!(
        env["TF_VAR_labels"],
        format!(r#"{{"sandcastle-stand" = "{A}"}}"#).as_str()
    );

    // the image copied from ghcr by its digest, Artifact Registry written
    // with the host's token, ghcr read anonymously
    let instance = "sc-e4edd498-instance";
    let held = shims.images(instance);
    assert_eq!(held.len(), 1, "{held:?}");
    let (tag, digest) = held.into_iter().next().unwrap();
    let tag = tag.strip_prefix("sandcastle:").unwrap().to_owned();
    let image = format!("{}/sandcastle@{digest}", output("instance_repository"));
    let copy = format!(
        "copy {GHCR}@{digest} {}/sandcastle:{tag} ",
        output("instance_repository")
    );
    let crane = shims.log("crane");
    let copies: Vec<_> = crane.lines().filter(|l| l.starts_with("copy ")).collect();
    assert_eq!(copies.len(), 1, "{crane}");
    assert!(copies[0].starts_with(&copy), "{crane}");
    let auth = shims.lib(A, "printf oauth2accesstoken:ya29.t | base64 -w0");
    let config = format!(r#"{{"auths":{{"europe-west1-docker.pkg.dev":{{"auth":"{auth}"}}}}}}"#);
    assert!(crane.contains(&config), "{crane}");
    assert!(!crane.contains("ghcr.io\":"), "{crane}");

    // down: the repository goes, with the staging's service, and not another
    // key's; the image stays on ghcr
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

    // up again: copied from ghcr with the same digest, not built again
    shims.answer("repositories", "");
    shims.answer("services", "");
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    assert_eq!(shims.log("git").matches("push ").count(), 1);
    let crane = shims.log("crane");
    let copies: Vec<_> = crane.lines().filter(|l| l.starts_with("copy ")).collect();
    assert_eq!(copies.len(), 2, "{crane}");
    assert!(copies[1].starts_with(&copy), "{crane}");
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

/// The host's token gcloud handed back at the start may expire while
/// GitHub Actions builds the image: each call of crane after the build
/// mints a token anew, never the one exported at the start, and so does each
/// measure of the spend.
#[test]
fn the_copy_and_the_spend_after_the_build_mint_a_new_token() {
    let shims = Shims::new("ya29.start");
    shims.answer("apis", APIS);
    std::fs::write(shims.dir.path().join("token-after-build"), "ya29.later").unwrap();
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let crane = shims.log("crane");
    let copy = crane.lines().find(|l| l.starts_with("copy ")).unwrap();
    let auth =
        |token: &str| shims.lib(A, &format!("printf oauth2accesstoken:{token} | base64 -w0"));
    assert!(copy.contains(&auth("ya29.later")), "{crane}");
    // every call after the first look at ghcr, which comes before the build
    let after: Vec<_> = crane.lines().skip(1).collect();
    assert!(
        after.len() == 2 && after.iter().all(|l| l.contains(&auth("ya29.later"))),
        "{crane}"
    );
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

/// The tag of HEAD's inputs: the same on a commit that changes no input,
/// another when a file's bytes, its mode alone or a link's target alone
/// change; refused while an input has uncommitted changes.
#[test]
fn the_image_tag_is_the_inputs_and_refuses_uncommitted_ones() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::create_dir_all(d.join("scripts")).unwrap();
    std::fs::create_dir_all(d.join("crates/a")).unwrap();
    std::fs::copy(
        format!("{ROOT}/scripts/image-tag.sh"),
        d.join("scripts/image-tag.sh"),
    )
    .unwrap();
    std::fs::write(d.join("crates/a/migrate.sh"), "true\n").unwrap();
    let sh = |script: &str| {
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(script)
            .current_dir(d)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap().trim().to_owned();
        (out.status.success(), text(out.stdout), text(out.stderr))
    };
    let commit = |step: &str| {
        let script = format!(
            "{step} && git add -A && git -c user.name=t -c user.email=t@t commit -qm x && scripts/image-tag.sh"
        );
        let (ok, tag, err) = sh(&script);
        assert!(ok, "{step}: {err}");
        tag
    };
    let first = commit("git init -q");
    assert!(first.starts_with("src-") && first.len() == 20, "{first}");
    assert_eq!(commit("echo other >README.md"), first);
    let mut seen = vec![first];
    for step in [
        "chmod +x crates/a/migrate.sh",
        "ln -s migrate.sh crates/a/link",
        "ln -sfn other crates/a/link",
        "echo false >crates/a/migrate.sh",
    ] {
        let now = commit(step);
        assert!(!seen.contains(&now), "{step}: {now}");
        seen.push(now);
    }
    let (ok, _, err) = sh("echo true >crates/a/migrate.sh && scripts/image-tag.sh");
    assert!(!ok);
    assert_eq!(
        err,
        "image-tag: the image's inputs have uncommitted changes, commit them first: crates/a/migrate.sh"
    );
}

#[test]
fn two_keys_starting_at_once_each_seed_and_approve_their_own_config() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    // C's whole start runs while A's config waits for its upload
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
    // one image for both: the same inputs, built once
    assert_eq!(shims.log("git").matches("push ").count(), 1);
    let gcloud = shims.log("gcloud");
    for p in [&a, &c] {
        assert!(
            gcloud.contains(&format!("secrets versions add {p}-control ")),
            "{gcloud}"
        );
    }
}

/// `stack-build.sh` asks GitHub Actions for the image ghcr lacks and returns
/// without waiting for it; an image ghcr holds, or a stand with no project,
/// asks for nothing.
#[test]
fn stack_build_asks_for_the_image_ghcr_lacks_and_does_not_wait() {
    let shims = Shims::new("ya29.t");
    let (code, out, err) = shims.run(A, None, "scripts/stack-build.sh");
    assert_eq!((code, out.as_str()), (0, ""), "{err}");
    assert_eq!(shims.log("git"), "");

    let build = || shims.run(A, Some("fixmate-r0"), "scripts/stack-build.sh");
    let (code, out, err) = build();
    assert_eq!(code, 0, "{err}");
    let asked = format!("stack-build: GitHub Actions builds {GHCR}:src-");
    assert!(out.starts_with(&asked), "{out}");
    let (code, out, err) = build();
    assert_eq!(code, 0, "{err}");
    assert!(out.ends_with(" is built"), "{out}");
    let git = shims.log("git");
    let pushes = git.matches("push origin HEAD:refs/heads/stand/src-");
    assert_eq!(pushes.count(), 1, "{git}");
    assert_eq!(shims.log("gh"), "");

    shims.ghcr_denied();
    let (code, _, err) = build();
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("the package must be public"), "{err}");
}
