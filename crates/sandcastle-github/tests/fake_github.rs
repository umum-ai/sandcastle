//! The real GitHub client against the fake GitHub's handler, served inside
//! the test process.

use std::path::{Path, PathBuf};

use sandcastle_core::providers::GitHub;
use sandcastle_github::HttpGitHub;
use sandcastle_local::fake_github::{Repos, router};

async fn fake() -> HttpGitHub {
    let repos = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let app = router(Repos::load(&repos).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    HttpGitHub::new(&base)
}

fn read(dir: &Path, file: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap()
}

#[tokio::test]
async fn resolves_refs_and_fetches_trees_at_a_sha() {
    let github = fake().await;
    assert_eq!(github.default_branch("demo/hello").await.unwrap(), "main");
    let main = github.resolve("demo/hello", "main").await.unwrap().unwrap();
    let feature = github
        .resolve("demo/hello", "feature")
        .await
        .unwrap()
        .unwrap();
    assert_ne!(main, feature);
    assert_eq!(main.len(), 40);
    assert_eq!(
        github.resolve("demo/hello", &feature).await.unwrap(),
        Some(feature.clone())
    );
    assert_eq!(github.resolve("demo/hello", "nope").await.unwrap(), None);
    // a ref is one path segment: no suffix can turn it into a query, a
    // fragment or another path that resolves
    for bad in [
        "main?typo",
        "main#x",
        "main/x",
        "../hello/commits/main",
        "%6Dain",
        "..",
        ".",
    ] {
        assert_eq!(
            github.resolve("demo/hello", bad).await.unwrap(),
            None,
            "{bad}"
        );
    }
    assert_eq!(github.resolve("demo/nope", "main").await.unwrap(), None);

    for (sha, greeting) in [(&main, "hello from main"), (&feature, "hello from feature")] {
        let dir = tempfile::tempdir().unwrap();
        github.fetch("demo/hello", sha, dir.path()).await.unwrap();
        assert_eq!(read(dir.path(), "greeting.txt").trim(), greeting);
        assert!(read(dir.path(), "Dockerfile").contains("SANDCASTLE_SHA"));
    }

    // hello's main and feature carry the migration its job runs
    for sha in [&main, &feature] {
        let dir = tempfile::tempdir().unwrap();
        github.fetch("demo/hello", sha, dir.path()).await.unwrap();
        assert!(read(dir.path(), "Dockerfile").contains("COPY migrate.sh"));
        assert!(read(dir.path(), "migrate.sh").contains("applied"));
        // its exec bit kept from the tree to the fetched file
        use std::os::unix::fs::PermissionsExt;
        let mode = |f: &str| {
            std::fs::metadata(dir.path().join(f))
                .unwrap()
                .permissions()
                .mode()
        };
        assert_eq!(mode("migrate.sh") & 0o111, 0o111);
        assert_eq!(mode("greeting.txt") & 0o111, 0);
    }

    // a fresh slow ref, resolved and fetched by its SHA from the running fake
    let slow = github
        .resolve("demo/hello", "slow-build-q7")
        .await
        .unwrap()
        .unwrap();
    assert_ne!(
        slow,
        github
            .resolve("demo/hello", "slow-build")
            .await
            .unwrap()
            .unwrap()
    );
    let dir = tempfile::tempdir().unwrap();
    github.fetch("demo/hello", &slow, dir.path()).await.unwrap();
    assert_eq!(
        read(dir.path(), "greeting.txt"),
        "hello from slow-build-q7\n"
    );

    // a ref that fails at each step, each distinct from main and the others
    let mut shas = vec![main.clone(), feature.clone()];
    for (repo, branch) in [
        ("demo/hello", "broken-build"),
        ("demo/hello", "broken-apply"),
        ("demo/hello", "broken-migrate"),
        ("demo/web", "broken"),
    ] {
        let sha = github.resolve(repo, branch).await.unwrap();
        let sha = sha.unwrap_or_else(|| panic!("{repo} has no {branch}"));
        assert!(!shas.contains(&sha), "{repo}@{branch}");
        shas.push(sha);
    }
    let web_main = github.resolve("demo/web", "main").await.unwrap().unwrap();
    assert!(!shas.contains(&web_main));

    assert_eq!(github.default_branch("demo/infra").await.unwrap(), "main");
    let infra = github.resolve("demo/infra", "main").await.unwrap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    github
        .fetch("demo/infra", &infra, dir.path())
        .await
        .unwrap();
    let stack = read(dir.path(), "stack/main.tf");
    assert!(stack.contains(r#"output "sandcastle""#));
    assert!(stack.contains("migrate = [docker_container.hello_migrate.name]"));

    let dir = tempfile::tempdir().unwrap();
    assert!(
        github
            .fetch("demo/hello", &"0".repeat(40), dir.path())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn user_names_the_account_of_each_demo_token_and_reports_a_refusal() {
    use sandcastle_local::fake_github::USERS;
    let github = fake().await;
    for (login, token) in USERS {
        assert_eq!(github.user(token).await.unwrap().as_deref(), Some(login));
    }
    assert_eq!(github.user("gho_not_a_demo_token").await.unwrap(), None);
    // a GitHub that does not answer is an error, which never names the token
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gone = HttpGitHub::new(&format!("http://{}", listener.local_addr().unwrap()));
    drop(listener);
    let error = format!("{:#}", gone.user(USERS[0].1).await.unwrap_err());
    assert!(error.contains("/user"), "{error}");
    assert!(!error.contains(USERS[0].1), "{error}");
}
