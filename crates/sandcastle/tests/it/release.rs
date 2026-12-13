//! What a release is made of, read from its files: the image's one recipe, which the stand's image is
//! built upon (`bootstrap/gcp/Dockerfile`), the workflows that build it, and the archive of the
//! adopter's documents. What is published, and when, is `xtask`'s own tests' to hold.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use serde_yaml::Value;
use xtask::release::{BINARIES, IMAGES};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn read(path: &str) -> String {
    std::fs::read_to_string(format!("{ROOT}/{path}")).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn workflow(name: &str) -> Value {
    serde_yaml::from_str(&read(&format!(".github/workflows/{name}.yml"))).unwrap()
}

/// The steps of a workflow's job.
fn steps<'a>(workflow: &'a Value, job: &str) -> &'a [Value] {
    workflow["jobs"][job]["steps"].as_sequence().unwrap()
}

/// The stages of the Dockerfile in their order: the name (empty for the last), what it is from, and
/// its instructions, comments left out and continued lines joined.
fn stages() -> Vec<(String, String, String)> {
    let text = read("bootstrap/gcp/Dockerfile").replace("\\\n", " ");
    let mut stages: Vec<(String, String, String)> = Vec::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        if let Some(from) = line.strip_prefix("FROM ") {
            let (from, name) = from.split_once(" AS ").unwrap_or((from, ""));
            stages.push((name.into(), from.into(), String::new()));
        } else if let Some((_, _, body)) = stages.last_mut() {
            body.push_str(&line.split_whitespace().collect::<Vec<_>>().join(" "));
            body.push('\n');
        }
    }
    stages
}

/// The secret area of the released image: its directory, and the file each of its links leads to, by
/// the link's name.
pub fn secret_links() -> (String, BTreeMap<String, String>) {
    let stages = stages();
    let (_, _, image) = stages.iter().find(|(name, ..)| name == "image").unwrap();
    let names = image.split_once("for f in ").unwrap().1;
    let (names, rest) = names.split_once("; do ln -s \"").unwrap();
    let (target, rest) = rest.split_once("\" \"").unwrap();
    let dir = rest.split_once("/$f\"; done").unwrap().0;
    let links = names
        .split(' ')
        .map(|name| (name.to_owned(), target.replace("$f", name)));
    (dir.to_owned(), links.collect())
}

#[test]
fn the_image_holds_the_binary_tofu_the_skills_and_the_secret_links() {
    let stages = stages();
    let stage = |name: &str| stages.iter().find(|(n, ..)| n == name).unwrap();
    let (_, _, image) = stage("image");
    for line in [
        "COPY --from=binary /sandcastle /usr/local/bin/sandcastle",
        "COPY --from=tofu /usr/local/bin/tofu /usr/local/bin/tofu",
        "COPY skills /usr/share/sandcastle/skills",
        "ENV SANDCASTLE_SKILLS_DIR=/usr/share/sandcastle/skills",
        "ENTRYPOINT [\"sandcastle\"]",
    ] {
        assert!(image.lines().any(|l| l == line), "{line} in {image}");
    }
    // engineering/gcp.md#access-boundaries
    let (dir, links) = secret_links();
    assert_eq!(dir, "/var/lib/sandcastle/secrets");
    let names = [
        "signing-key",
        "github-app-id",
        "github-app-key",
        "github-app-client-secret",
        "github-webhook-secret",
        "link-password",
    ];
    let expected = names.map(|f| (f.to_owned(), format!("/secrets/{f}/{f}")));
    assert_eq!(links, BTreeMap::from(expected));
    // the binary is the one a release publishes, and both tools are mise.toml's: tofu's image and
    // the Rust's hold every platform, so the recipe names none
    assert!(
        stage("binary")
            .2
            .contains("/release/sandcastle /sandcastle")
    );
    let mise: String = read("mise.toml");
    let pinned = |tool: &str| {
        let line = mise.lines().find(|l| l.starts_with(&format!("{tool} = ")));
        let versions = line.unwrap().split('"');
        versions.into_iter().nth(1).unwrap().to_owned()
    };
    let tofu = format!("ghcr.io/opentofu/opentofu:{}-minimal", pinned("opentofu"));
    assert_eq!(stage("tofu").1, tofu);
    let rust = &stage("chef").1;
    assert!(
        rust.contains(&format!("-rust-{}-alpine", pinned("rust"))),
        "{rust}"
    );
    let text = read("bootstrap/gcp/Dockerfile");
    for platform in ["--platform", "amd64", "x86_64", "arm64", "aarch64"] {
        assert!(!text.contains(platform), "{platform}");
    }
}

#[test]
fn the_stands_image_is_the_released_one_and_its_own_parts() {
    let stages = stages();
    let (stand, from, body) = &stages[stages.len() - 2];
    assert_eq!((stand.as_str(), from.as_str()), ("stand", "image"));
    assert!(body.contains("COPY demo/repos /stand/repos"), "{body}");
    for (name, _, body) in stages.iter().filter(|(name, ..)| name != "stand") {
        assert!(
            !body.contains("demo") && !body.contains("/stand"),
            "{name}: {body}"
        );
    }
    // a build that names no stage makes the released image
    let last = (String::new(), "image".to_owned(), String::new());
    assert_eq!(stages.last(), Some(&last));
    let image = workflow("image");
    let build = steps(&image, "build").last().unwrap();
    assert_eq!(build["with"]["file"], "bootstrap/gcp/Dockerfile");
    assert_eq!(build["with"]["target"], "stand");
    // its inputs' tag alone: the commit's is the released image's
    assert_eq!(
        build["with"]["tags"],
        "ghcr.io/${{ github.repository }}:${{ steps.tag.outputs.tag }}"
    );
}

#[test]
fn the_release_builds_every_target_natively_and_only_its_last_job_publishes() {
    let release = workflow("release");
    let on = &release["on"];
    assert_eq!(on["push"]["tags"][0], "v*");
    assert_eq!(on["push"]["branches"][0], "rehearsal/**");
    let jobs = &release["jobs"];
    assert_eq!(jobs["macos"]["runs-on"], "macos-latest");
    let mut binaries = vec![jobs["macos"]["env"]["ASSET"].as_str().unwrap().to_owned()];
    let mut runners = BTreeMap::new();
    let matrix = jobs["linux"]["strategy"]["matrix"]["include"].as_sequence();
    for (row, image) in matrix.unwrap().iter().zip(IMAGES) {
        let text = |key: &str| row[key].as_str().unwrap().to_owned();
        assert_eq!(format!("image-{}.tar", text("platform")), image);
        binaries.push(format!("dist/sandcastle-{}", text("target")));
        runners.insert(text("target"), text("runner"));
    }
    assert_eq!(binaries, BINARIES.map(|name| format!("dist/{name}")));
    let expected = [
        ("x86_64-unknown-linux-musl", "ubuntu-24.04"),
        ("aarch64-unknown-linux-musl", "ubuntu-24.04-arm"),
    ];
    let expected = expected.map(|(target, runner)| (target.into(), runner.into()));
    assert_eq!(runners, BTreeMap::from(expected));

    // no builder can write to GitHub or the registry, and none pushes
    for (name, job) in jobs.as_mapping().unwrap() {
        let writes = job["permissions"].as_mapping().unwrap().values();
        let writes = writes.filter(|access| *access == "write").count();
        // the release, the image and the OIDC token crates.io and npm trust
        assert_eq!(writes, if name == "publish" { 3 } else { 0 }, "{name:?}");
        for step in job["steps"].as_sequence().unwrap() {
            assert_eq!(step["with"]["push"], Value::Null, "{name:?}");
        }
    }
    // the tag's version is compared before any build, and the publication comes after them all
    let check = steps(&release, "check").last().unwrap();
    assert!(check["run"].as_str().unwrap().contains("-- release check"));
    assert_eq!(jobs["macos"]["needs"], "check");
    assert_eq!(jobs["linux"]["needs"], "check");
    let needs: Value = serde_yaml::from_str("[check, macos, linux]").unwrap();
    assert_eq!(jobs["publish"]["needs"], needs);
    let publishes = |step: &&Value| {
        let run = step["run"].as_str().unwrap_or_default();
        run.ends_with("-- release publish dist")
    };
    assert_eq!(
        steps(&release, "publish").iter().filter(publishes).count(),
        1
    );
    // each package manager follows it, and a rehearsal uploads to none
    let rehearsed = "${{ github.ref_type != 'tag' && '--dry-run' || '' }}";
    let channels: Vec<_> = steps(&release, "publish")
        .iter()
        .skip_while(|step| !publishes(step))
        .filter_map(|step| step["run"].as_str()?.strip_prefix("scripts/publish-"))
        .collect();
    let expected = ["crates.sh", "npm.sh dist", "brew.sh dist"].map(|c| format!("{c} {rehearsed}"));
    assert_eq!(channels, expected);
}

/// The formula gives Homebrew each binary of the release by its checksum.
#[test]
fn the_formula_names_every_binary_of_the_release_with_its_checksum() {
    let dist = tempfile::tempdir().unwrap();
    let mut sums = String::new();
    for (name, c) in BINARIES.iter().zip('a'..) {
        writeln!(sums, "{}  {name}", c.to_string().repeat(64)).unwrap();
    }
    std::fs::write(dist.path().join("SHA256SUMS"), sums).unwrap();
    let out = std::process::Command::new("scripts/publish-brew.sh")
        .current_dir(ROOT)
        .args([dist.path().to_str().unwrap(), "--dry-run"])
        .env("SANDCASTLE_VERSION", "1.2.3")
        .output()
        .unwrap();
    let formula = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for (name, c) in BINARIES.iter().zip('a'..) {
        let url = format!(
            "url \"https://github.com/umum-ai/sandcastle/releases/download/v1.2.3/{name}\"\n"
        );
        let sum = format!("      sha256 \"{}\"\n", c.to_string().repeat(64));
        assert!(formula.contains(&(url + &sum)), "{formula}");
    }
}

#[test]
fn the_rehearsal_builds_the_stands_image_on_the_released_one() {
    let release = workflow("release");
    let builds: Vec<_> = steps(&release, "linux")
        .iter()
        .filter(|step| step["with"]["file"] == "bootstrap/gcp/Dockerfile")
        .map(|step| (step["with"]["target"].as_str().unwrap(), &step["if"]))
        .collect();
    let rehearsed: Value = "matrix.platform == 'amd64' && github.ref_type != 'tag'".into();
    assert_eq!(
        builds,
        [
            ("binary", &Value::Null),
            ("image", &Value::Null),
            ("stand", &rehearsed)
        ]
    );
}

#[test]
fn githubs_ci_runs_on_pull_requests_and_only_pushes_to_main() {
    let ci = workflow("ci");
    let on = ci["on"].as_mapping().unwrap();
    assert_eq!(on.get("pull_request"), Some(&Value::Null));
    let push: Value = serde_yaml::from_str("{branches: [main]}").unwrap();
    assert_eq!(on["push"], push);
}

/// GitHub's budget of a whole run of the gate is its workflow's own (decision 28); the limit of one
/// test is the local machine's, so the workflow sets none.
#[test]
fn githubs_ci_has_its_own_budget_and_a_longer_guard() {
    let ci = workflow("ci");
    let gates: Vec<_> = steps(&ci, "ci")
        .iter()
        .filter(|step| step["run"] == "./scripts/ci.sh")
        .collect();
    let [gate] = gates[..] else {
        panic!("{gates:?}")
    };
    assert_eq!(gate["env"]["CI_BUDGET_SECONDS"], 900);
    assert!(gate["timeout-minutes"].as_u64().unwrap() * 60 > 900);
    assert!(!read(".github/workflows/ci.yml").contains("TEST_BUDGET_SECONDS"));
    // the defaults, the local machine's
    assert!(read("scripts/ci.sh").contains("${CI_BUDGET_SECONDS:-300}"));
    let xtask = read("xtask/src/main.rs");
    for default in [
        r#"var("CI_BUDGET_SECONDS").as_deref(), 300"#,
        r#"var("TEST_BUDGET_SECONDS").as_deref(), 20"#,
    ] {
        assert!(xtask.contains(default), "{default}");
    }
}

/// Only the rendered handbook goes to Pages. Keep deployment rights
/// out of the build, including when someone runs it on a work branch.
#[test]
fn github_pages_publishes_the_rendered_handbook_from_main() {
    let pages = workflow("pages");
    let branches = pages["on"]["push"]["branches"].as_sequence().unwrap();
    assert_eq!(branches, &[Value::from("main")]);
    let build = &pages["jobs"]["build"];
    assert!(
        build["permissions"]
            .as_mapping()
            .unwrap()
            .values()
            .all(|v| v == "read")
    );
    let steps = steps(&pages, "build");
    let upload = steps
        .iter()
        .position(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|s| s.starts_with("actions/upload-pages-artifact@"))
        })
        .unwrap();
    assert!(
        steps[..upload]
            .iter()
            .any(|step| step["run"] == "mise run --skip-tools docs:build")
    );
    assert_eq!(steps[upload]["with"]["path"], "target/book/docs");

    let deploy = &pages["jobs"]["deploy"];
    assert_eq!(deploy["needs"], "build");
    assert_eq!(deploy["if"], "github.ref == 'refs/heads/main'");
    assert_eq!(deploy["environment"]["name"], "github-pages");
    assert_eq!(deploy["permissions"]["pages"], "write");
    assert_eq!(deploy["permissions"]["id-token"], "write");
}

/// Adding a public chapter, a bootstrap resource or a file used by an
/// example should require an explicit change to the release manifest.
/// An internal document or a private stand fixture must stay out.
#[test]
fn the_archive_holds_only_the_handbook_and_its_dependencies() {
    let files = xtask::archive::files(Path::new(ROOT)).unwrap();
    let listed = std::process::Command::new("git")
        .current_dir(ROOT)
        .args([
            "ls-files",
            "-z",
            "--error-unmatch",
            "--",
            "README.md",
            "LICENSE",
            "book.toml",
            "book.css",
            "book-files.txt",
            "scripts/book.sh",
            "docs/SUMMARY.md",
            "docs/index.md",
            "docs/roadmap.md",
            "docs/changelog.md",
            "docs/introduction/*.md",
            "docs/tutorials/*.md",
            "docs/how-to/*.md",
            "docs/concepts/*.md",
            "docs/reference/*.md",
            "docs/reference/sandcastle.yaml",
            "skills/use-sandcastle/SKILL.md",
            "skills/adopt-sandcastle/SKILL.md",
            "bootstrap/gcp/*.tf",
            "bootstrap/github/sandcastle-image.yml",
            "bootstrap/gcp/.terraform.lock.hcl",
            "demo/repos/demo/infra/main/",
            "demo/repos/demo/infra-gcp/main/",
            "demo/repos/demo/hello/main/",
            "demo/repos/demo/site/main/",
            // The local example uses the web module with the hello image.
            "demo/repos/demo/web/main/deploy/",
        ])
        .output()
        .unwrap();
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let expected: BTreeSet<_> = String::from_utf8(listed.stdout)
        .unwrap()
        .split_terminator('\0')
        .map(str::to_owned)
        .collect();
    assert_eq!(files, expected);

    // Keep the whole docs tree public, including non-Markdown assets.
    // The release manifest remains an explicit allowlist.
    let tracked = std::process::Command::new("git")
        .current_dir(ROOT)
        .args(["ls-files", "-z", "--", "docs/"])
        .output()
        .unwrap();
    assert!(tracked.status.success());
    for path in String::from_utf8(tracked.stdout)
        .unwrap()
        .split_terminator('\0')
    {
        assert!(
            files.contains(path),
            "{path} does not belong in the handbook"
        );
    }
}
