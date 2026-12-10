//! The tag of the stand's image (`scripts/image-tag.sh`), on a git
//! repository of the test's own ([`Repo`]): named after what can change the
//! image, never after the crates' tests and examples; and the image asked
//! for ahead of a start (`scripts/stack-build.sh`) and taken by one
//! (`scripts/gcp-up.sh`), with the shims of `gcp_shims`.

use super::ROOT;
use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, gcp_up};

/// Where GitHub Actions pushes the image (`GHCR` of `stack-lib/gcp.sh`).
const GHCR: &str = "ghcr.io/umum-ai/sandcastle";

/// A file of each kind of input of the image, as the workspace lays them out.
const INPUTS: [&str; 12] = [
    "Cargo.toml",
    "Cargo.lock",
    "crates/a/Cargo.toml",
    "crates/a/src/lib.rs",
    "crates/a/src/tests/double.rs",
    "crates/a/src/examples/double.rs",
    "xtask/Cargo.toml",
    "xtask/src/main.rs",
    "skills/use/SKILL.md",
    "demo/repos/demo/hello/main/Dockerfile",
    "bootstrap/gcp/Dockerfile",
    ".github/workflows/image.yml",
];

/// The directories that hold no input.
const TESTS: [&str; 4] = [
    "crates/a/tests",
    "crates/a/examples",
    "xtask/tests",
    "xtask/examples",
];

/// A git repository with every input, a file in each directory of
/// [`TESTS`] (two levels down) and the script.
struct Repo(tempfile::TempDir);

impl Repo {
    fn new() -> Self {
        let repo = Self(tempfile::tempdir().unwrap());
        let tests = TESTS.map(|dir| format!("{dir}/it/held.rs"));
        for file in INPUTS.into_iter().chain(tests.iter().map(String::as_str)) {
            repo.write(file, "as it was\n");
        }
        std::fs::create_dir(repo.0.path().join("scripts")).unwrap();
        std::fs::copy(
            format!("{ROOT}/scripts/image-tag.sh"),
            repo.0.path().join("scripts/image-tag.sh"),
        )
        .unwrap();
        repo.sh("git init -q");
        repo
    }

    fn write(&self, file: &str, text: &str) {
        let file = self.0.path().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    /// Runs `script` there: its code, stdout and stderr.
    fn run(&self, script: &str) -> (i32, String, String) {
        let out = std::process::Command::new("bash")
            .args(["-ec", script])
            .current_dir(self.0.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap().trim().to_owned();
        let code = out.status.code().unwrap();
        (code, text(out.stdout), text(out.stderr))
    }

    /// [`Repo::run`] of a `script` that succeeds: its stdout.
    fn sh(&self, script: &str) -> String {
        let (code, out, err) = self.run(script);
        assert_eq!(code, 0, "{script}: {err}");
        out
    }

    /// The tag of the commit of everything there now.
    fn commit(&self) -> String {
        self.sh(
            "git add -A && git -c user.name=t -c user.email=t@t commit -qm x && scripts/image-tag.sh",
        )
    }

    /// The tag refused for the files `named`, and for no other.
    fn refused(&self, named: &str) {
        let (code, out, err) = self.run("scripts/image-tag.sh");
        assert_eq!((code, out.as_str()), (1, ""), "{named}: {err}");
        assert_eq!(
            err,
            format!(
                "image-tag: the image's inputs have uncommitted changes, commit them first: {named}"
            )
        );
    }
}

/// The tag of HEAD's inputs: the same on a commit that changes no input,
/// another when an input's bytes, its mode alone or a link's target alone
/// change; refused while an input has uncommitted changes, naming it.
#[test]
fn the_image_tag_is_the_inputs_and_refuses_uncommitted_ones() {
    let repo = Repo::new();
    let first = repo.commit();
    assert!(first.starts_with("src-") && first.len() == 20, "{first}");
    repo.write("README.md", "other\n");
    assert_eq!(repo.commit(), first);
    let mut seen = vec![first];
    let mut another = |repo: &Repo, step: &str| {
        let now = repo.commit();
        assert!(!seen.contains(&now), "{step}: {now}");
        seen.push(now);
    };
    for step in [
        "chmod +x crates/a/src/lib.rs",
        "ln -s lib.rs crates/a/src/link",
        "ln -sfn other crates/a/src/link",
    ] {
        repo.sh(step);
        another(&repo, step);
    }
    for input in INPUTS {
        repo.write(input, "changed\n");
        repo.refused(input);
        another(&repo, input);
    }
    // a new file, also where the host's git shows no untracked one, and an
    // input that moved to the tests
    repo.sh("git config status.showUntrackedFiles no");
    repo.write("crates/b/src/lib.rs", "new\n");
    repo.refused("crates/b/src/lib.rs");
    another(&repo, "a new crate");
    repo.sh("git mv crates/b/src/lib.rs crates/a/tests/lib.rs");
    repo.refused("crates/b/src/lib.rs");
}

/// A file added, changed or removed in the tests or the examples of a crate
/// or of `xtask` alone keeps the tag, committed or not; beside an input's
/// change the input alone is named.
#[test]
fn the_image_tag_leaves_out_tests_and_examples() {
    let repo = Repo::new();
    let tag = repo.commit();
    for dir in TESTS {
        let (new, held) = (format!("{dir}/new.rs"), format!("{dir}/it/held.rs"));
        repo.write(&new, "added\n");
        assert_eq!(repo.sh("scripts/image-tag.sh"), tag, "{new} untracked");
        assert_eq!(repo.commit(), tag, "{new} added");
        repo.write(&new, "changed\n");
        assert_eq!(repo.sh("scripts/image-tag.sh"), tag, "{new} modified");
        repo.sh("git add -A");
        assert_eq!(repo.sh("scripts/image-tag.sh"), tag, "{new} staged");
        assert_eq!(repo.commit(), tag, "{new} changed");
        std::fs::remove_file(repo.0.path().join(&held)).unwrap();
        assert_eq!(repo.sh("scripts/image-tag.sh"), tag, "{held} deleted");
        assert_eq!(repo.commit(), tag, "{held} removed");

        repo.write(&new, "with an input\n");
        repo.write("crates/a/src/lib.rs", "with a test\n");
        repo.refused("crates/a/src/lib.rs");
        repo.sh("git checkout -q .");
    }
}

/// The shims, the image of `repo`'s commit on ghcr, and that commit followed
/// by one that changes only a test and an example of a crate: what a script
/// asks of GitHub then is for that commit. Its tag, and the image's digest.
fn a_test_committed_since(shims: &Shims) -> (Repo, String, String) {
    let repo = Repo::new();
    let tag = repo.commit();
    let (ghcr, digest) = (
        shims.dir.path().join("ghcr"),
        format!("sha256:{}", "e".repeat(64)),
    );
    std::fs::create_dir(&ghcr).unwrap();
    std::fs::write(ghcr.join(&tag), format!("{digest}\n")).unwrap();
    let before = repo.sh("git rev-parse HEAD^{tree}");
    repo.write("crates/a/tests/it/held.rs", "repaired\n");
    repo.write("crates/a/examples/new.rs", "added\n");
    repo.commit();
    assert_ne!(repo.sh("git rev-parse HEAD^{tree}"), before);
    shims.tree(repo.0.path());
    (repo, tag, digest)
}

/// The image of the commit before a test's: built, and asked of nobody.
#[test]
fn stack_build_asks_for_no_image_after_a_commit_of_tests_alone() {
    let shims = Shims::new("ya29.t");
    let (repo, tag, _) = a_test_committed_since(&shims);
    let build = || shims.run(A, Some("fixmate-r0"), "scripts/stack-build.sh");
    let (code, out, err) = build();
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, format!("stack-build: {GHCR}:{tag} is built"));
    assert_eq!((shims.log("git"), shims.log("gh")), Default::default());

    // a commit of the code beside it names another, which ghcr lacks
    repo.write("crates/a/src/lib.rs", "changed\n");
    let other = repo.commit();
    let (code, out, err) = build();
    assert_eq!(code, 0, "{err}");
    assert!(out.contains(&format!("builds {GHCR}:{other} ")), "{out}");
}

/// A start takes the image of the commit before a test's, at once.
#[test]
fn gcp_up_takes_the_image_there_is_after_a_commit_of_tests_alone() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let (_repo, tag, digest) = a_test_committed_since(&shims);
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    assert_eq!((shims.log("git"), shims.log("gh")), Default::default());
    assert!(err.contains("was reused; its build: unknown"), "{err}");
    assert_eq!(
        shims.images("sc-e4edd498-instance")[&format!("sandcastle:{tag}")],
        digest
    );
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
