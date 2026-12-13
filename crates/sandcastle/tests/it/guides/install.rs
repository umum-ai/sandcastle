//! Check the installation instructions against the release assets and the offline CLI.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::Arc,
    time::Duration,
};

use clap::{FromArgMatches, Subcommand};
use sandcastle::cli::{Command, Context, execute};
use sandcastle_core::{
    clock::ManualClock,
    config::{Config, Settings},
    control::{Reached, reach},
    providers::NoSharedStates,
};
use sandcastle_gcp::{credentials::Credentials, double::Google, secrets::SecretManager};

use xtask::release::{BINARIES, SUMS};

use super::{
    archive, blocks, read,
    text::{parts, shell},
};

const GCP: &str = "docs/how-to/install-gcp.md";
const LOCAL: &str = "docs/how-to/install-local.md";
const EXAMPLE: &str = "docs/reference/sandcastle.yaml";

/// The files the guide has its reader download from the release are all that it publishes, each by its
/// name there.
#[test]
fn the_install_guide_downloads_the_assets_of_the_release() {
    let guide = read("docs/introduction/install.md");
    assert!(guide.contains("](https://github.com/umum-ai/sandcastle/releases)"));
    let mut named = BTreeSet::new();
    for (fence, body) in parts(&guide) {
        if fence.is_some() {
            continue;
        }
        for word in body.split('`').skip(1).step_by(2) {
            if (word.starts_with("sandcastle-") || word.contains("SUMS"))
                && word != "sandcastle-<version>"
            {
                named.insert(word.to_owned());
            }
        }
    }
    let assets = BINARIES.into_iter().chain([xtask::archive::NAME, SUMS]);
    assert_eq!(named, assets.map(str::to_owned).collect::<BTreeSet<_>>());
    // and nothing is downloaded from a release by an address of its own
    for rest in guide.split("sandcastle/releases").skip(1) {
        assert!(rest.starts_with(')'), "{rest:.40}");
    }
}

/// The variables file the guide gives for `bootstrap/gcp`.
fn variables(guide: &str) -> BTreeMap<String, hcl::Value> {
    let files = blocks(guide, "hcl");
    assert_eq!(files.len(), 1, "{files:?}");
    hcl::from_str(&files[0]).unwrap()
}

/// On a project that holds only the secrets the guide's commands create, an instance granted only
/// what its variables file lists finds no problem in the reach of the example config: the judgement
/// of `approve-config`.
#[tokio::test]
async fn the_install_guides_secrets_let_its_config_be_approved() {
    let guide = read(GCP);
    let vars = variables(&guide);
    let project = vars["project"].as_str().unwrap().to_owned();
    let google = Arc::new(Google::default());
    google.accept("ya29.t");
    for script in blocks(&guide, "sh") {
        for made in script.split("gcloud secrets create ").skip(1) {
            let secret = made.split_whitespace().next().unwrap();
            google.secrets.add(&project, secret, "any");
        }
    }
    let granted = vars["env_secrets"].as_array().unwrap().iter();
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let secrets = SecretManager {
        base: google.clone().serve().await,
        project,
        granted: granted.map(|s| s.as_str().unwrap().to_owned()).collect(),
        build_granted: vec![],
        credentials: Arc::new(Credentials::fixed("ya29.t", clock)),
    };
    let reached = Reached {
        secrets: &secrets,
        states: &NoSharedStates,
    };
    let config = Config::from_yaml(&read(EXAMPLE)).unwrap();
    assert!(!config.env_secrets.is_empty());
    assert_eq!(reach(reached, &config).await, Vec::<String>::new());
}

/// The skill and the installation guide must each preserve the order of the
/// operator's responsibilities, even if someone reorders both together.
#[test]
fn a_humans_steps_have_one_order() {
    let guide = read(GCP);
    let skill = read("skills/adopt-sandcastle/SKILL.md");
    let headings = guide.lines().filter_map(|line| line.strip_prefix("## "));
    let items = skill.lines().filter(|line| {
        line.split_once(". ")
            .is_some_and(|(_, title)| title.starts_with("**"))
    });
    for (source, lines) in [
        (GCP, headings.collect::<Vec<_>>()),
        ("adoption skill", items.collect()),
    ] {
        let steps: Vec<_> = lines
            .into_iter()
            .filter_map(|line| {
                let (number, title) = line.split_once(". ")?;
                let title = title.trim_start_matches("**").split("**").next()?;
                Some((number.parse::<usize>().ok()?, title.to_lowercase()))
            })
            .collect();
        let duties: &[&[&str]] = &[
            &["billing"],
            &["create", "install", "github app"],
            &["approvers"],
            &["apply", "bootstrap"],
            &["approve", "config"],
            &["approve", "infrastructure"],
        ];
        assert_eq!(steps.len(), duties.len(), "{source}: {steps:?}");
        for (i, (number, title)) in steps.iter().enumerate() {
            assert_eq!(*number, i + 1, "{source}: {title}");
            for word in duties[i] {
                assert!(title.contains(word), "{source}: {title} is missing {word}");
            }
        }
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

/// Build the example checkouts next to the unpacked archive. Each row of
/// the installation guide links the repository contents, then any extra
/// directories to copy into it (the local example adds a service module).
fn checkouts(guide: &str, archive: &Path, config: &Config) {
    let workspace = archive.parent().unwrap();
    let examples = archive.join("demo/repos").canonicalize().unwrap();
    for repo in &config.repos {
        let prefix = format!("| `{repo}` | ");
        let row = guide
            .lines()
            .find_map(|line| line.strip_prefix(&prefix))
            .unwrap_or_else(|| panic!("missing example repository {repo}"));
        let contents = row.split('|').next().unwrap();
        let paths = contents.split("](../../demo/repos/").skip(1).map(|rest| {
            let path = rest.split_once(')').unwrap().0;
            let source = examples.join(path).canonicalize().unwrap();
            assert!(source.starts_with(&examples));
            source
        });
        let checkout = workspace.join(Path::new(repo).file_name().unwrap());
        for (i, source) in paths.enumerate() {
            if i == 0 {
                copy_tree(&source, &checkout);
            } else {
                copy_tree(&source, &checkout.join(source.file_name().unwrap()));
            }
        }
        assert!(checkout.is_dir(), "{repo}: {contents}");
        if *repo == config.stack.repo {
            assert!(checkout.join(&config.stack.path).join("main.tf").is_file());
        }
        for service in config.services.values().filter(|s| s.repo == *repo) {
            let dockerfile = checkout.join(&service.build.dockerfile);
            assert!(dockerfile.is_file(), "{repo}: {}", dockerfile.display());
        }
    }
}

/// Run only the documented offline command. Resolve paths relative to the
/// archive without changing the test process's working directory.
async fn validate(guide: &str, archive: &Path, repo: &str, path: &str, yaml: &str) {
    let config = Config::from_yaml(yaml).unwrap();
    checkouts(guide, archive, &config);
    let expected = Path::new("..")
        .join(Path::new(repo).file_name().unwrap())
        .join(path);
    assert_eq!(Path::new(path).file_name().unwrap(), path);
    fs::write(archive.join(&expected), yaml).unwrap();

    let scripts = blocks(guide, "sh");
    let mut commands = scripts
        .iter()
        .flat_map(|script| shell(script))
        .filter(|words| words.get(1).is_some_and(|word| word == "validate"))
        .peekable();
    assert!(commands.peek().is_some(), "missing sandcastle validate");
    for words in commands {
        let cli = Command::augment_subcommands(clap::Command::new("sandcastle"));
        let matches = cli.try_get_matches_from(&words).unwrap();
        let mut command = Command::from_arg_matches(&matches).unwrap();
        let Command::Validate { config, checkout } = &mut command else {
            panic!("expected validate: {words:?}");
        };
        assert_eq!(*config, expected, "validate the edited control file");
        *config = archive.join(&expected);
        for mapping in checkout {
            let (name, dir) = mapping.split_once('=').unwrap();
            let relative = Path::new("..").join(Path::new(name).file_name().unwrap());
            assert_eq!(Path::new(dir), relative);
            *mapping = format!("{name}={}", archive.join(relative).display());
        }
        assert_eq!(execute(command, Context::process()).await, 0, "{words:?}");
    }
}

#[tokio::test]
async fn the_google_cloud_example_validates() {
    let (_dir, at) = archive();
    let guide = read(GCP);
    let vars = variables(&guide);
    let yaml = fs::read_to_string(at.join(EXAMPLE)).unwrap();
    validate(
        &guide,
        &at,
        vars["control_repo"].as_str().unwrap(),
        vars["control_path"].as_str().unwrap(),
        &yaml,
    )
    .await;
}

#[tokio::test]
async fn the_local_example_validates() {
    let (_dir, at) = archive();
    let guide = read(LOCAL);
    let files = blocks(&guide, "yaml");
    let settings = files
        .iter()
        .find_map(|s| Settings::from_yaml(s).ok())
        .unwrap();
    assert_eq!(settings.cloud.adapter, "local");
    let local = settings.local().unwrap();
    let yaml = files.iter().find(|s| Config::from_yaml(s).is_ok()).unwrap();
    let config = Config::from_yaml(yaml).unwrap();
    assert_eq!(config.env["TF_VAR_instance"], local.instance);
    validate(
        &guide,
        &at,
        &settings.control.repo,
        &settings.control.path,
        yaml,
    )
    .await;
}
