//! `xtask release …`, the release on the real tools: GitHub through `gh`, the registry through `crane`,
//! each with the login its environment gives it. Only the workflow runs it.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, ExitCode};

use super::{Registry, Release, Releases, Run, publish};
use crate::archive;

/// The code's version: the xtask takes the workspace's, as the product does.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The command `xtask release`.
///
/// `xtask release check` prints `version=<version>` where the ref may be built, and
/// `xtask release publish <dist>` packs the archive into `dist` and publishes ([`publish`]).
/// The ref is `GITHUB_REF`, the repository `GITHUB_REPOSITORY`, the commit the checkout's `HEAD`.
pub fn main(args: &[String]) -> ExitCode {
    let done = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["check"] => var("GITHUB_REF")
            .and_then(|git_ref| Run::of(&git_ref, VERSION))
            .map(|_| format!("version={VERSION}")),
        ["publish", dist] => release(Path::new(dist)),
        _ => Err("usage: xtask release check | xtask release publish <dist>".into()),
    };
    match done {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("release: {e}");
            ExitCode::FAILURE
        }
    }
}

fn release(dist: &Path) -> Result<String, String> {
    archive::pack(Path::new("."), VERSION, &dist.join(archive::NAME))?;
    let commit = run("git", ["rev-parse", "HEAD"])?;
    let image = format!("ghcr.io/{}", var("GITHUB_REPOSITORY")?);
    publish(
        &var("GITHUB_REF")?,
        VERSION,
        commit.trim(),
        dist,
        &Gh,
        &Crane { image },
    )
}

fn var(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|e| format!("{name}: {e}"))
}

/// What `program` prints; fails with what it said on stderr.
fn run(program: &str, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<String, String> {
    let mut command = Command::new(program);
    command.args(args);
    let out = command.output().map_err(|e| format!("{command:?}: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(format!("{command:?}: {}", said.trim()))
}

/// GitHub's releases of the checkout's repository.
struct Gh;

impl Releases for Gh {
    fn find(&self, tag: &str) -> Result<Option<Release>, String> {
        // the list, as a draft has no address by its tag
        let list = "repos/{owner}/{repo}/releases?per_page=100";
        let found = format!(".[] | select(.tag_name == \"{tag}\")");
        let found = run("gh", ["api", "--paginate", list, "--jq", &found])?;
        let Some(found) = found.lines().next() else {
            return Ok(None);
        };
        let found: serde_json::Value =
            serde_json::from_str(found).map_err(|e| format!("the release {tag}: {e}"))?;
        let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_owned();
        let assets = found["assets"].as_array().into_iter().flatten();
        Ok(Some(Release {
            draft: found["draft"] == true,
            assets: assets
                .map(|asset| (text(&asset["name"]), text(&asset["digest"])))
                .collect(),
        }))
    }

    fn draft(&self, tag: &str) -> Result<(), String> {
        let what = ["release", "create", tag, "--title", tag];
        let how = ["--draft", "--verify-tag", "--generate-notes"];
        // a prerelease never becomes the repository's latest release
        let pre = tag.contains('-').then_some("--prerelease");
        run("gh", what.iter().chain(&how).chain(&pre)).map(drop)
    }

    fn upload(&self, tag: &str, file: &Path) -> Result<(), String> {
        let args = ["release", "upload", tag, "--clobber"].map(OsStr::new);
        run("gh", args.into_iter().chain([file.as_os_str()])).map(drop)
    }

    fn publish(&self, tag: &str) -> Result<(), String> {
        run("gh", ["release", "edit", tag, "--draft=false"]).map(drop)
    }
}

/// The image's repository, `ghcr.io/<owner>/<repo>`.
struct Crane {
    image: String,
}

impl Registry for Crane {
    fn push(&self, file: &Path) -> Result<String, String> {
        let file = file.as_os_str();
        let digest = run("crane", ["digest".as_ref(), "--tarball".as_ref(), file])?;
        let digest = digest.trim().to_owned();
        let name = format!("{}@{digest}", self.image);
        run("crane", ["push".as_ref(), file, name.as_ref()])?;
        Ok(digest)
    }

    fn index(&self, name: &str, digests: &[String]) -> Result<(), String> {
        let mut args: Vec<String> = ["index", "append", "--docker-empty-base", "--tag"]
            .map(str::to_owned)
            .into();
        args.push(format!("{}:{name}", self.image));
        for digest in digests {
            args.extend(["--manifest".into(), format!("{}@{digest}", self.image)]);
        }
        run("crane", args).map(drop)
    }

    fn digest(&self, name: &str) -> Result<Option<String>, String> {
        match run("crane", ["digest", &format!("{}:{name}", self.image)]) {
            Ok(digest) => Ok(Some(digest.trim().to_owned())),
            Err(e) if e.contains("MANIFEST_UNKNOWN") => Ok(None),
            Err(e) => Err(e),
        }
    }
}
