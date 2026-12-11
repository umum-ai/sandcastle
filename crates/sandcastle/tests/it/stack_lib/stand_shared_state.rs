//! Each stand's shared state, the fixture its example's `read_state`
//! lists: the local start writes it at an exact path of the stand outside
//! its data directory, read-only by mode, and `stack-down` removes it and no
//! other shared state; `gcp-up.sh` writes it in a bucket of its own,
//! labelled with the stand's key, and `gcp-down.sh` removes that bucket,
//! names it in its inventory and never touches the owner's
//! `fixmate-r0-tfstate`.

use std::os::unix::fs::PermissionsExt;

use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, P, SHARED, SHARED_BUCKET, gcp_up, read};
use super::*;

/// The owner's bucket, which no stand may touch.
const OWNERS: &str = "fixmate-r0-tfstate";

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The fixture: a state of format version 4 with the one output
/// `greeting`, the stand's, and no resource.
fn fixture(text: &str, key: &str) {
    let state: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(state["version"], 4);
    assert_eq!(state["resources"], serde_json::json!([]));
    let outputs = state["outputs"].as_object().unwrap();
    assert_eq!(outputs.len(), 1, "{text}");
    assert_eq!(
        outputs["greeting"]["value"],
        format!("hello from the shared state of {key}").as_str()
    );
}

/// The local stand: the fresh start writes the fixture (stack-up.sh calls
/// `shared_state_up` after the env secret), the file and its directory
/// without a write bit, outside the data directory, listed by the settings
/// and the config; stack-down removes it and the stand, and leaves another
/// shared state, read-only too, as it is.
#[test]
fn stand_shared_state_local() {
    let up = read(format!("{ROOT}/scripts/stack-up.sh"));
    let at = |s: &str| up.find(s).unwrap_or_else(|| panic!("{s}"));
    assert!(at("demo_secret || fail") < at("shared_state_up || fail"));
    assert!(at("shared_state_up || fail") < at("control_repo \"$PUBLISH_HOST\""));

    let s = Stand::new();
    let (code, _, err) = s.lib("shared_state_up");
    assert_eq!(code, 0, "{err}");
    let dir = s.dir().join("shared-state");
    let file = dir.join("terraform.tfstate");
    fixture(&read(&file), "t");
    assert_eq!((mode(&file), mode(&dir)), (0o444, 0o555));
    assert!(!file.starts_with(s.dir().join("data")));
    let (_, settings, _) = s.lib("stack_settings 4242 http://gh reg:5000");
    let settings = sandcastle_core::config::Settings::from_yaml(&settings).unwrap();
    let path = file.display().to_string();
    assert_eq!(
        settings.cloud.local.unwrap().read_state,
        std::slice::from_ref(&path)
    );
    let (_, config, _) = s.lib("stack_control host http://host:4250/package.txt");
    let config = sandcastle_core::config::Config::from_yaml(&config).unwrap();
    assert_eq!(config.read_state, [path]);

    // another shared state, read-only, beside the stand
    let other = s.state.path().join("owner");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("terraform.tfstate"), "{}").unwrap();
    for (p, m) in [
        (other.join("terraform.tfstate"), 0o444),
        (other.clone(), 0o555),
    ] {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    }

    // stack-down on a docker double that holds nothing of the stand
    let bin = s.state.path().join("fake");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("docker"), "#!/usr/bin/env bash\n").unwrap();
    std::fs::set_permissions(bin.join("docker"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let (code, _, err) = s.lib(&format!(
        r#"export PATH={}:"$PATH"; stack_scripts"#,
        bin.display()
    ));
    assert_eq!(code, 0, "{err}");
    let out = Command::new("bash")
        .arg("scripts/stack-down.sh")
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", s.state.path())
        .env("EPIC_ID", "t")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(!dir.exists() && !s.dir().exists(), "{err}");
    assert_eq!(read(other.join("terraform.tfstate")), "{}");
    assert_eq!(mode(&other), 0o555);
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The Google Cloud stand: gcp-up creates the fixture's bucket labelled
/// with the key from its creation (as the fake GitHub's state's), writes
/// the object `shared/default.tfstate`, both before the bootstrap's
/// variables name it, and lists it as the bootstrap's `read_state` and the
/// config's, on a project whose Cloud Storage API is off until gcp-up
/// enables it (the shim refuses a call of it before); gcp-down removes that
/// bucket and counts it in its inventory (`shared-state=<count>`, 1 while it
/// is left). Neither touches the owner's bucket, listed among the project's.
#[test]
fn stand_shared_state_gcp() {
    foreign_bucket_refused();
    let shims = Shims::new("ya29.t");
    shims.answer("apis", &APIS.replace("storage.googleapis.com\n", ""));
    shims.answer("buckets", &format!("{OWNERS}\t\n"));
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let gcloud = shims.log("gcloud");
    let created = format!(
        "storage buckets create gs://{SHARED_BUCKET} {P} --location=europe-west1 \
         --uniform-bucket-level-access --public-access-prevention --soft-delete-duration=0 \
         --labels=sandcastle-stand={A}"
    );
    assert_eq!(
        gcloud.lines().filter(|l| *l == created).count(),
        1,
        "{gcloud}"
    );
    let object = shims
        .dir
        .path()
        .join("objects")
        .join(SHARED_BUCKET)
        .join("shared/default.tfstate");
    fixture(&read(&object), A);
    let up = read(format!("{ROOT}/scripts/gcp-up.sh"));
    let at = |s: &str| up.find(s).unwrap_or_else(|| panic!("{s}"));
    assert!(at("gcloud storage cp \"$S/shared-state\"") < at("stand.tfvars.json\" <<JSON"));
    let enabled = gcloud
        .lines()
        .position(|l| l.starts_with("services enable ") && l.contains("storage.googleapis.com"));
    let first = gcloud.lines().position(|l| l.starts_with("storage "));
    assert!(enabled.unwrap() < first.unwrap(), "{gcloud}");
    let dir = shims.stand("fixmate-r0", A);
    let vars: serde_json::Value =
        serde_json::from_str(&read(dir.join("stand.tfvars.json"))).unwrap();
    assert_eq!(vars["read_state"], serde_json::json!([SHARED]));
    let config = sandcastle_core::config::Config::from_yaml(&shims.submitted(A)).unwrap();
    assert_eq!(config.read_state, [SHARED]);

    // the teardown: a removal that fails leaves it, counted and named
    let listed = format!("{OWNERS}\t\n{SHARED_BUCKET}\t{A}\n");
    shims.answer("buckets", &listed);
    shims.fail("storage rm *");
    let down = |shims: &Shims| shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    let (code, out, err) = down(&shims);
    assert_eq!(code, 1, "{err}");
    assert!(out.contains("shared-state=1"), "{out}");
    assert!(
        err.contains(&format!("still there: buckets {SHARED_BUCKET}")),
        "{err}"
    );
    untouched(&shims);

    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    shims.answer("buckets", &listed);
    shims.live();
    let (code, out, err) = down(&shims);
    assert_eq!(code, 0, "{err}");
    // printed shell-quoted: its spaces escaped
    assert!(out.contains("accounts=0\\ shared-state=0\n"), "{out}");
    let gcloud = shims.log("gcloud");
    let removed = format!("storage rm --recursive --all-versions gs://{SHARED_BUCKET} {P}");
    assert!(gcloud.contains(&removed), "{gcloud}");
    let calls = gcloud.lines().filter(|l| l.contains("storage rm ")).count();
    assert_eq!(calls, 1, "{gcloud}");
    untouched(&shims);
}

/// With Cloud Storage off at the first inventory, a bucket of the shared
/// state's name labelled with another key, seen once the start enabled it:
/// refused, nothing copied to it, its object as it was.
fn foreign_bucket_refused() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", &APIS.replace("storage.googleapis.com\n", ""));
    shims.answer("buckets", &format!("{OWNERS}\t\n{SHARED_BUCKET}\tother\n"));
    let object = shims
        .dir
        .path()
        .join("objects")
        .join(SHARED_BUCKET)
        .join("shared");
    std::fs::create_dir_all(&object).unwrap();
    let object = object.join("default.tfstate");
    std::fs::write(&object, "theirs").unwrap();
    let (code, _, err) = gcp_up(&shims, A);
    assert_ne!(code, 0, "{err}");
    assert!(
        err.contains(&format!(
            "the bucket {SHARED_BUCKET} of fixmate-r0 is not {A}'s"
        )),
        "{err}"
    );
    let gcloud = shims.log("gcloud");
    assert!(
        !gcloud
            .lines()
            .any(|l| l.starts_with("storage cp ") || l.starts_with("storage buckets create ")),
        "{gcloud}"
    );
    assert_eq!(read(&object), "theirs");
    untouched(&shims);
}

/// No call of the stand's tools named the owner's bucket.
fn untouched(shims: &Shims) {
    for log in ["gcloud", "tofu", "curl", "crane"] {
        assert!(
            !shims.log(log).contains(OWNERS),
            "{log}: {}",
            shims.log(log)
        );
    }
}
