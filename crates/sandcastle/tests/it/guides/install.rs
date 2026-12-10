//! The install guide's example, from a fresh project to its config's approval: what the guide has
//! the reader make and grant is what the example config needs.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use sandcastle_core::{
    clock::ManualClock,
    config::Config,
    control::{Reached, reach},
    providers::NoSharedStates,
};
use sandcastle_gcp::{credentials::Credentials, double::Google, secrets::SecretManager};

use super::{archive, blocks, read};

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
    let guide = read("docs/guide/install.md");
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
    let config = Config::from_yaml(&read("docs/guide/sandcastle.yaml")).unwrap();
    assert!(!config.env_secrets.is_empty());
    assert_eq!(reach(reached, &config).await, Vec::<String>::new());
}

/// Each repository of the example config has its contents in the release's archive, where the guide's
/// table says, each service's with the Dockerfile the config builds.
#[test]
fn the_archive_holds_the_examples_repositories() {
    let guide = read("docs/guide/install.md");
    let contents: BTreeMap<&str, &str> = (guide.lines())
        .filter_map(|line| {
            let (repo, rest) = line.strip_prefix("| `")?.split_once("` | [")?;
            Some((repo, rest.split_once(']')?.0))
        })
        .collect();
    let (_dir, at) = archive();
    let config = Config::from_yaml(&read("docs/guide/sandcastle.yaml")).unwrap();
    for repo in &config.repos {
        assert!(at.join(contents[repo.as_str()]).is_dir(), "{repo}");
    }
    let stack = at.join(contents[config.stack.repo.as_str()]);
    assert!(stack.join(&config.stack.path).join("main.tf").is_file());
    for (name, service) in &config.services {
        let repo = at.join(contents[service.repo.as_str()]);
        let dockerfile = repo.join(&service.build.dockerfile);
        assert!(dockerfile.is_file(), "{name}: {}", dockerfile.display());
    }
}
