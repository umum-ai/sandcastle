//! What `gcp-up.sh` seeds and keeps, with the shims of `gcp_shims`: the
//! config of one built service with Google Cloud's example stack, each
//! key's own when two start at once, and the instance's image kept on the
//! host across a teardown, so that the next start builds nothing.

use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, gcp_up, output, read};

/// A key whose prefix is not A's.
const C: &str = "epic-b";

fn prefix(shims: &Shims, id: &str) -> String {
    shims.lib(id, r#"echo "$GCP_PREFIX""#)
}

#[test]
fn gcp_up_seeds_hello_with_the_example_stack_and_keeps_its_image_across_a_teardown() {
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

    // the image kept on the host, read with the host's token
    let images = shims.dir.path().join("sandcastle/gcp-images");
    let kept: Vec<_> = std::fs::read_dir(&images).unwrap().collect();
    assert_eq!(kept.len(), 1);
    let crane = shims.log("crane");
    let image = format!(
        "{}/sandcastle@sha256:{:064}",
        output("instance_repository"),
        7
    );
    assert!(
        crane.starts_with(&format!("pull --format=oci {image} ")),
        "{crane}"
    );
    let auth = shims.lib(A, "printf oauth2accesstoken:ya29.t | base64 -w0");
    let config = format!(r#"{{"auths":{{"europe-west1-docker.pkg.dev":{{"auth":"{auth}"}}}}}}"#);
    assert!(crane.contains(&config), "{crane}");

    // down: the repository goes, with the staging's service; the image stays on the host
    let ar = "projects/fixmate-r0/locations/europe-west1/repositories";
    shims.answer("repositories", &format!("{ar}/sc-e4edd498-instance\t{A}\n"));
    shims.answer("services", &format!("sc-e4edd498-walk-hello\t{A}\n"));
    let (code, _, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 0, "{err}");
    assert!(
        shims
            .log("gcloud")
            .contains("run services delete sc-e4edd498-walk-hello")
    );
    assert!(
        images
            .join(kept[0].as_ref().unwrap().file_name())
            .join("index.json")
            .exists()
    );

    // up again: pushed from the host by its digest, not built
    shims.answer("services", "");
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    assert_eq!(shims.log("gcloud").matches("builds submit").count(), 1);
    let crane = shims.log("crane");
    let pushes: Vec<_> = crane.lines().filter(|l| l.starts_with("push ")).collect();
    assert_eq!(pushes.len(), 1, "{crane}");
    let tag = kept[0].as_ref().unwrap().file_name().into_string().unwrap();
    assert!(
        pushes[0].starts_with(&format!(
            "push {} {}/sandcastle:{tag} ",
            images.join(&tag).display(),
            output("instance_repository")
        )),
        "{crane}"
    );
    assert_eq!(crane.lines().filter(|l| l.starts_with("pull ")).count(), 1);
    let tofu = shims.log("tofu");
    assert!(
        tofu.lines()
            .last()
            .unwrap()
            .contains(&format!("-var=image={image}")),
        "{tofu}"
    );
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
