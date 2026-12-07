//! The Google Cloud stand of `scripts/stack-lib/gcp.sh`, `gcp-up.sh` and
//! `gcp-down.sh`, run with `gcloud` and `tofu` shims on `PATH`: its keying by
//! `EPIC_ID`, its credentials, what it prints and what `gcp-down` removes.

use super::*;

/// A state directory and a directory of shims: `gcloud` appends its
/// arguments to `gcloud.log` there and answers `auth print-access-token`
/// with `token` (nothing when empty); `tofu` does nothing.
struct Shims {
    dir: tempfile::TempDir,
}

impl Shims {
    fn new(token: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let log = dir.path().join("gcloud.log");
        let gcloud = format!(
            "#!/bin/sh\necho \"$*\" >>'{}'\n[ \"$*\" = 'auth print-access-token' ] && printf '%s' '{token}'\nexit 0\n",
            log.display()
        );
        for (name, text) in [("gcloud", gcloud.as_str()), ("tofu", "#!/bin/sh\nexit 0\n")] {
            let path = bin.join(name);
            std::fs::write(&path, text).unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(&path, mode).unwrap();
        }
        Self { dir }
    }

    /// Runs `script` in the repository as `EPIC_ID` `id` in the project
    /// `project` (unset for `None`): its code, stdout and stderr.
    fn run(&self, id: &str, project: Option<&str>, script: &str) -> (i32, String, String) {
        let path = format!(
            "{}:{}",
            self.dir.path().join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let mut bash = Command::new("bash");
        bash.arg("-c")
            .arg(script)
            .current_dir(ROOT)
            .env("PATH", path)
            .env("XDG_STATE_HOME", self.dir.path())
            .env("EPIC_ID", id)
            .env_remove("GOOGLE_OAUTH_ACCESS_TOKEN")
            .env_remove("SANDCASTLE_GCP_TEST_PROJECT");
        if let Some(project) = project {
            bash.env("SANDCASTLE_GCP_TEST_PROJECT", project);
        }
        let out = bash.output().unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap().trim().to_owned();
        (
            out.status.code().unwrap(),
            text(out.stdout),
            text(out.stderr),
        )
    }

    /// Runs `script` after stack-lib.sh and gcp.sh in `fixmate-r0`.
    fn lib(&self, id: &str, script: &str) -> String {
        let (code, out, err) = self.run(
            id,
            Some("fixmate-r0"),
            &format!("source scripts/stack-lib.sh; source scripts/stack-lib/gcp.sh; {script}"),
        );
        assert_eq!(code, 0, "{err}");
        out
    }

    fn gcloud_log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("gcloud.log")).unwrap_or_default()
    }
}

#[test]
fn two_keys_name_apart_in_one_project() {
    let shims = Shims::new("ya29.t");
    let keyed = |id: &str| shims.lib(id, r#"printf '%s\n' "$GCP_PREFIX" "$GCP_LABEL" "$GCP_DIR""#);
    let (a, b) = (keyed("epic-a"), keyed("epic-a-dev"));
    assert_eq!(a, keyed("epic-a"));
    let a: Vec<_> = a.lines().collect();
    let b: Vec<_> = b.lines().collect();
    for prefix in [a[0], b[0]] {
        assert!(prefix.len() == 11 && prefix.starts_with("sc-"), "{prefix}");
        assert!(
            prefix[3..]
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
    }
    assert_ne!(a[0], b[0]);
    assert_eq!(a[1], "sandcastle-stand=epic-a");
    let state = shims.dir.path().display().to_string();
    assert_eq!(a[2], format!("{state}/sandcastle/gcp/epic-a"));
    assert_eq!(b[2], format!("{state}/sandcastle/gcp/epic-a-dev"));
    // apart from the local stand's directory, which a local teardown removes
    assert!(!a[2].contains("/stacks/"));
}

#[test]
fn credentials_come_from_the_host_gcloud() {
    let shims = Shims::new("ya29.from-gcloud");
    assert_eq!(
        shims.lib("t", r#"gcp_check && echo "$GOOGLE_OAUTH_ACCESS_TOKEN""#),
        "ya29.from-gcloud"
    );
    let (code, _, err) = Shims::new("").run("t", Some("fixmate-r0"), "scripts/gcp-up.sh");
    assert_eq!(code, 1);
    assert!(err.contains("gcloud auth login"), "{err}");
    for project in [None, Some(""), Some("Bad_Project")] {
        let (code, _, err) = shims.run("t", project, "scripts/gcp-up.sh");
        assert_eq!(code, 2, "{project:?}");
        assert!(err.contains("SANDCASTLE_GCP_TEST_PROJECT"), "{err}");
    }
}

#[test]
fn it_prints_the_stand_and_the_attempts_as_the_converge_identity() {
    let shims = Shims::new("ya29.t");
    let printed = shims.lib(
        "epic-a",
        "gcp_env https://serve.run.app https://gh.run.app cred 'gh agent' tok-a gh-approver tok-p \
         conv@p.iam.gserviceaccount.com store-b app-key",
    );
    let keys: Vec<_> = printed
        .lines()
        .map(|l| l.split('=').next().unwrap())
        .collect();
    assert_eq!(
        keys,
        [
            "SANDCASTLE_GCP_EPIC_ID",
            "SANDCASTLE_GCP_PROJECT",
            "SANDCASTLE_GCP_REGION",
            "SANDCASTLE_GCP_PREFIX",
            "SANDCASTLE_GCP_URL",
            "SANDCASTLE_GCP_MCP_URL",
            "SANDCASTLE_GCP_REST_URL",
            "SANDCASTLE_GCP_HEALTH_URL",
            "SANDCASTLE_GCP_GITHUB_URL",
            "SANDCASTLE_GCP_GITHUB_CREDENTIAL",
            "SANDCASTLE_GCP_GITHUB_TOKEN",
            "SANDCASTLE_GCP_TOKEN",
            "SANDCASTLE_GCP_APPROVER",
            "SANDCASTLE_GCP_APPROVER_GITHUB_TOKEN",
            "SANDCASTLE_GCP_APPROVER_TOKEN",
            "SANDCASTLE_GCP_CONVERGE_IDENTITY",
            "SANDCASTLE_GCP_STORE_BUCKET",
            "SANDCASTLE_GCP_APP_KEY_SECRET",
            "SANDCASTLE_GCP_ATTEMPT_TRUST",
            "SANDCASTLE_GCP_ATTEMPT_CONFIG",
            "SANDCASTLE_GCP_ATTEMPT_APP_KEY",
            "SANDCASTLE_GCP_ATTEMPT_STORE",
        ]
    );
    // eval-able, and each attempt runs gcloud as the converge identity
    let file = shims.dir.path().join("gcp.env");
    std::fs::write(&file, &printed).unwrap();
    let values = shims.lib(
        "epic-a",
        &format!(
            r#"source {file:?}; printf '%s\n' "$SANDCASTLE_GCP_MCP_URL" "$SANDCASTLE_GCP_GITHUB_TOKEN" "$SANDCASTLE_GCP_APPROVER"
            for a in TRUST CONFIG APP_KEY STORE; do v="SANDCASTLE_GCP_ATTEMPT_$a"; eval "${{!v}}"; done"#
        ),
    );
    assert_eq!(values, "https://serve.run.app/mcp\ngh agent\ndemo-approver");
    let as_converge = "--impersonate-service-account=conv@p.iam.gserviceaccount.com";
    assert_eq!(
        shims.gcloud_log().lines().collect::<Vec<_>>(),
        [
            format!("storage cp - gs://store-b/trust/attempt {as_converge}"),
            format!("storage cp - gs://store-b/config/attempt {as_converge}"),
            format!(
                "secrets versions access latest --secret=app-key --project=fixmate-r0 {as_converge}"
            ),
            format!("storage cp - gs://store-b/attempts/converge {as_converge}"),
        ]
    );
}

#[test]
fn gcp_down_removes_its_key_and_leaves_another() {
    let shims = Shims::new("ya29.t");
    let dir = |id: &str| shims.dir.path().join("sandcastle/gcp").join(id);
    for id in ["epic-a", "epic-b"] {
        std::fs::create_dir_all(dir(id)).unwrap();
        std::fs::write(dir(id).join("project"), "fixmate-r0\n").unwrap();
    }
    let (code, _, err) = shims.run("epic-a", Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 0, "{err}");
    assert!(!dir("epic-a").exists());
    assert!(dir("epic-b").join("project").exists());
    // a second run, nothing left of the key, succeeds too
    assert_eq!(
        shims
            .run("epic-a", Some("fixmate-r0"), "scripts/gcp-down.sh")
            .0,
        0
    );
}
