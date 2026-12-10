//! `gcp_release_installs`: the published release installed as the install
//! guide says, in the stands' project under a prefix of its own, and removed
//! as the operations guide says.
//!
//! Its directory ([`Install::dir`]) keeps tofu's state until the removal is
//! through: a run begins by removing what a killed one left there.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, bail, ensure};
use sandcastle_core::pkce::random;
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, process::Command};

use super::{
    both,
    shell::{command, output, root},
    stand::{Stand, env},
    step,
};

const VERSION: &str = "0.1.0";
const DOWNLOADS: &str = "https://github.com/umum-ai/sandcastle/releases/download";
const IMAGE: &str = "ghcr.io/umum-ai/sandcastle";
/// What every prefix of this test begins with: no stand's does (`sc-` and
/// hex digits).
const OURS: &str = "sc-e2e-";
/// The owner's bucket in the project, which nothing here touches.
const OWNERS: &str = "fixmate-r0-tfstate";

const QUICK: Duration = Duration::from_mins(2);
const APPLY: Duration = Duration::from_mins(15);

struct Install {
    /// Where the release is downloaded and unpacked, outside the repository.
    dir: PathBuf,
    project: String,
    region: String,
}

pub async fn gcp() -> anyhow::Result<()> {
    let stand = Stand::gcp().await?;
    let home = std::env::var("XDG_STATE_HOME")
        .or_else(|_| anyhow::Ok(format!("{}/.local/state", env("HOME")?)))?;
    let project = stand.var("PROJECT")?;
    let install = Install {
        dir: Path::new(&home).join("sandcastle/e2e").join(&project),
        region: stand.var("REGION")?,
        project,
    };
    install
        .removed()
        .await
        .context("what an earlier run left")?;
    let before = install.others().await?;

    let ran = install.installed(&stand).await;
    both(ran, install.removed().await)?;
    let after = install.others().await?;
    let gone: Vec<_> = before.iter().filter(|n| !after.contains(n)).collect();
    ensure!(
        gone.is_empty(),
        "expected the stand and {OWNERS} untouched; gone or changed: {gone:?}"
    );
    stand.page(&stand.var("HEALTH_URL")?).await?;
    step(&format!("the stand and {OWNERS} are as they were"));
    Ok(())
}

impl Install {
    /// The unpacked archive.
    fn unpacked(&self) -> PathBuf {
        self.dir.join(format!("sandcastle-{VERSION}"))
    }

    fn tofu(&self, args: &[&str]) -> Command {
        let module = self.unpacked().join("bootstrap/gcp");
        let mut tofu = command("tofu", &[&format!("-chdir={}", module.display())]);
        tofu.args(args);
        tofu
    }

    /// `tofu <verb>` with a token minted for it: an apply may outlast the
    /// one before it.
    async fn change(&self, verb: &str) -> anyhow::Result<()> {
        let mut gcloud = command("gcloud", &["auth", "print-access-token"]);
        let token = output(QUICK, &mut gcloud).await?;
        let mut tofu = self.tofu(&[verb, "-auto-approve", "-input=false", "-no-color"]);
        tofu.env("GOOGLE_OAUTH_ACCESS_TOKEN", token.trim());
        output(APPLY, &mut tofu).await?;
        Ok(())
    }

    /// An output of the applied module.
    async fn out(&self, name: &str) -> anyhow::Result<String> {
        let out = output(QUICK, &mut self.tofu(&["output", "-raw", name])).await?;
        Ok(out.trim().to_owned())
    }

    async fn installed(&self, stand: &Stand) -> anyhow::Result<()> {
        let binary = self.downloaded().await?;
        let bootstrap = self.unpacked().join("bootstrap/gcp");
        let run = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let prefix = format!("{OURS}{:06x}", run & 0xff_ffff);

        // in place of `sandcastle create-app`, which makes a real App: the
        // file it writes, of made-up values and a key nobody registered
        let keys = self.dir.join("app");
        std::fs::create_dir_all(&keys)?;
        let keys = keys.to_str().context("a path that is no text")?.to_owned();
        output(QUICK, &mut command(&binary, &["app-key", "--data", &keys])).await?;
        let app = json!({
            "github_url": "https://github.invalid/api/v3",
            "github_web": "https://github.invalid",
            "github_app_id": "1",
            "github_app_key": std::fs::read_to_string(Path::new(&keys).join("github-app-key"))?,
            "github_app_client_secret": format!("made-up-{run}"),
            "github_webhook_secret": format!("made-up-too-{run}"),
            "github_client_id": "Iv23.made-up",
            "github_bot": "made-up[bot]",
        });
        std::fs::write(
            bootstrap.join("github-app.auto.tfvars.json"),
            app.to_string(),
        )?;
        let password = random();
        std::fs::write(
            bootstrap.join("instance.auto.tfvars"),
            format!(
                "project = \"{}\"\nregion = \"{}\"\nprefix = \"{prefix}\"\ncontrol_repo = \"made-up/infra\"\ncontrol_path = \"sandcastle.yaml\"\napprovers = \"made-up\"\nlink_password = \"{password}\"\n",
                self.project, self.region
            ),
        )?;

        output(
            APPLY,
            &mut self.tofu(&["init", "-input=false", "-no-color"]),
        )
        .await?;
        self.change("apply").await?;
        step(&format!(
            "the first apply made {prefix} without the service"
        ));
        let image = self.copied().await?;
        std::fs::write(
            bootstrap.join("image.auto.tfvars"),
            format!("image = \"{image}\"\n"),
        )?;
        self.change("apply").await?;
        step("the second apply started the service");

        let url = self.out("public_url").await?;
        let health: Value = serde_json::from_str(&stand.page(&format!("{url}/v1/health")).await?)?;
        ensure!(
            health == json!({"status": "ok", "version": VERSION}),
            "expected the health of {VERSION}, got {health}"
        );
        step(&format!("{url}/v1/health answers {health}"));
        guarded(stand, &url, &password).await
    }

    /// Downloads the release with no login, checks and unpacks it: the path
    /// of its binary for this machine.
    async fn downloaded(&self) -> anyhow::Result<String> {
        std::fs::create_dir_all(&self.dir)?;
        let binary = format!("sandcastle-{}-unknown-linux-musl", std::env::consts::ARCH);
        let files = [binary.as_str(), "sandcastle-docs.tar.gz", "SHA256SUMS"];
        for file in files {
            let url = format!("{DOWNLOADS}/v{VERSION}/{file}");
            // -q: no configuration of the host's, which could hold a login
            let mut curl = command("curl", &["-q", "-fsSL", "-o", file, &url]);
            output(Duration::from_mins(5), curl.current_dir(&self.dir)).await?;
        }
        let mut check = command("sha256sum", &["--ignore-missing", "-c", "SHA256SUMS"]);
        let checked = output(QUICK, check.current_dir(&self.dir)).await?;
        ensure!(
            files[..2]
                .iter()
                .all(|f| checked.contains(&format!("{f}: OK"))),
            "expected both files checked, got {checked}"
        );
        output(
            QUICK,
            command("chmod", &["+x", &binary]).current_dir(&self.dir),
        )
        .await?;
        let mut unpack = command("tar", &["-xzf", "sandcastle-docs.tar.gz"]);
        output(QUICK, unpack.current_dir(&self.dir)).await?;
        let binary = self.dir.join(binary);
        let binary = binary.to_str().context("a path that is no text")?;
        let said = output(QUICK, &mut command(binary, &["--version"])).await?;
        ensure!(
            said.trim() == format!("sandcastle {VERSION}"),
            "expected sandcastle {VERSION}, got {said}"
        );
        step(&format!(
            "downloaded and checked; the binary says {}",
            said.trim()
        ));
        Ok(binary.to_owned())
    }

    /// Copies the released image to the instance's repository by its digest:
    /// the copy's reference.
    async fn copied(&self) -> anyhow::Result<String> {
        let repository = self.out("instance_repository").await?;
        // crane's login goes to a directory of the test's, not the host's
        let docker = self.dir.join("docker");
        let host = repository.split('/').next().unwrap_or_default();
        let mut gcloud = command("gcloud", &["auth", "print-access-token"]);
        let token = output(QUICK, &mut gcloud).await?;
        let mut login = command("crane", &["auth", "login", host, "-u", "oauth2accesstoken"]);
        login
            .arg("--password-stdin")
            .env("DOCKER_CONFIG", &docker)
            .stdin(std::process::Stdio::piped());
        let mut login = login.spawn().context("crane")?;
        let mut stdin = login.stdin.take().context("crane's input")?;
        stdin.write_all(token.trim().as_bytes()).await?;
        drop(stdin);
        let said = login.wait_with_output().await?;
        if !said.status.success() {
            bail!(
                "crane auth login: {}",
                String::from_utf8_lossy(&said.stderr)
            );
        }

        let released = format!("{IMAGE}:{VERSION}");
        let mut digest = command("crane", &["digest", "--platform", "linux/amd64", &released]);
        let digest = output(QUICK, digest.env("DOCKER_CONFIG", &docker)).await?;
        let digest = digest.trim();
        let (from, to) = (
            format!("{IMAGE}@{digest}"),
            format!("{repository}/sandcastle:{VERSION}"),
        );
        let mut copy = command("crane", &["copy", &from, &to]);
        output(APPLY, copy.env("DOCKER_CONFIG", &docker)).await?;
        step(&format!("copied {from} to {to}"));
        Ok(format!("{repository}/sandcastle@{digest}"))
    }

    /// Removes the instance the directory's state holds, then checks that
    /// nothing of any prefix of this test is left, and the directory goes.
    async fn removed(&self) -> anyhow::Result<()> {
        if self
            .unpacked()
            .join("bootstrap/gcp/terraform.tfstate")
            .exists()
        {
            self.change("destroy").await?;
            step("tofu destroy removed the instance");
        }
        let listed = self.inventory().await?;
        let left: Vec<&str> = listed.lines().filter(|l| l.contains(OURS)).collect();
        ensure!(
            left.is_empty(),
            "expected nothing named {OURS}…, got {left:?}"
        );
        match std::fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// What is in the project and no instance of this test's, but what comes
    /// and goes with the stand's stagings: the owner's bucket with each
    /// object's generation, and the kinds no staging makes.
    async fn others(&self) -> anyhow::Result<Vec<String>> {
        let listed = self.inventory().await?;
        let lasting =
            |l: &&str| !l.contains(OURS) && !l.starts_with("services ") && !l.starts_with("jobs ");
        Ok(listed.lines().filter(lasting).map(String::from).collect())
    }

    /// A line `<kind> <name>` of every resource a stand or an instance makes
    /// in the project (the listing the stand's teardown reads, the kinds of
    /// `stack-lib/gcp.sh`), of every member of its IAM policy, and of every
    /// object version of the owner's bucket.
    async fn inventory(&self) -> anyhow::Result<String> {
        let script = r#"
            set -euo pipefail
            source scripts/stack-lib.sh
            source scripts/stack-lib/gcp.sh
            gcp_apis
            for kind in "${GCP_KINDS[@]}"; do
              gcp_list "$kind" | cut -f1 | sed "s|^|$kind |"
            done
            gcloud projects get-iam-policy "$GCP_PROJECT" --format=json |
              jq -r '.bindings[] | .role as $r | .members[] | "member \($r) \(.)"'
            gcloud storage ls --all-versions --recursive "gs://$1/" | sed 's|^|owner |'
        "#;
        let mut bash = command("bash", &["-c", script, "inventory", OWNERS]);
        bash.current_dir(root())
            .env("SANDCASTLE_GCP_TEST_PROJECT", &self.project)
            .env("EPIC_ID", env("SANDCASTLE_GCP_EPIC_ID")?);
        output(Duration::from_mins(4), &mut bash)
            .await
            .context("the inventory of the project")
    }
}

/// A link to full output of the instance at `url` asks for `password` and
/// takes it under any user name. The link names nothing: the password is asked
/// for first.
async fn guarded(stand: &Stand, url: &str, password: &str) -> anyhow::Result<()> {
    let link = format!("{url}/logs/e2e-none/1/{}", "0".repeat(32));
    for (given, login) in [
        ("no password", None),
        ("a wrong password", Some(("e2e", "not-it"))),
    ] {
        let (status, challenge) = stand.link(&link, login).await?;
        ensure!(
            status == 401 && challenge.starts_with("Basic "),
            "{link} with {given}: expected 401 and a Basic challenge, got {status} {challenge:?}"
        );
    }
    for user in ["e2e", "anyone"] {
        let (status, challenge) = stand.link(&link, Some((user, password))).await?;
        ensure!(
            status == 404,
            "{link} with the password, as {user}: expected 404, got {status} {challenge:?}"
        );
    }
    step("a link to full output asks for the link password and takes it");
    Ok(())
}
