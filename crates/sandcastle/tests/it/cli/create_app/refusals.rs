//! Every way the command fails, each with its own message: before GitHub is
//! asked for anything, or with the App perhaps created, which the message
//! says to delete. No file of the run stays.

use super::*;

/// The fields the command's page posts, and where GitHub's page sends the
/// browser back to: the state, and the command's callback.
fn back_of(local: &browser::Page) -> (String, String) {
    let state = query_of(local.action().as_str())["state"].clone();
    let manifest: Value = serde_json::from_str(&local.field("manifest")).unwrap();
    let back = manifest["redirect_url"].as_str().unwrap().to_owned();
    (state, back)
}

/// Asserts that `out` is the failure `why`, its App to be deleted on `fake`
/// and the command to be run again, its values in no message and no file of
/// `dir`.
fn lost(out: &Out, why: &str, fake: &Fake, dir: &Path) {
    let on = format!(
        "{why}. GitHub gives an App's values once: if the App was created, delete it at {}/settings/apps, then run the command again\n",
        fake.base
    );
    assert_eq!((out.code, out.stderr.as_str()), (1, on.as_str()));
    let app = an_app();
    let secret = |name: &str| app[name].as_str().unwrap().to_owned();
    let secrets = ["client_secret", "webhook_secret", "pem"].map(secret);
    let [client, hook, pem] = &secrets;
    hides(out, &["the-code", client, hook, pem]);
    assert_eq!(stored(dir), [] as [PathBuf; 0]);
}

/// Runs `args` to a failure before anything is asked of GitHub, saying `why`.
async fn refused(fake: &Fake, args: &[String], why: &str) {
    let out = Running::start(args, &fake.clock).end().await;
    assert_eq!((out.code, out.stdout.as_str()), (1, ""), "{out:?}");
    assert!(out.stderr.contains(why), "{why} in {}", out.stderr);
    assert_eq!(fake.asked(), [] as [String; 0]);
}

/// A file already there, a destination that takes none, and arguments that
/// name no instance, GitHub or organisation stop the command first.
#[tokio::test]
async fn what_can_be_refused_is_refused_before_github_is_asked() {
    let fake = answering(201, an_app()).await;
    for (option, files) in [
        ("--bootstrap", &["github-app.auto.tfvars.json"][..]),
        (
            "--data",
            &[
                "github-app-id",
                "github-app-key",
                "github-app-client-secret",
                "github-webhook-secret",
            ],
        ),
    ] {
        for name in files {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join(name);
            std::fs::write(&file, "kept").unwrap();
            let args = target(&fake, option, dir.path());
            let why = format!(
                "{} is there already: nothing was asked of GitHub; give another directory, or move that aside",
                file.display()
            );
            refused(&fake, &args, &why).await;
            assert_eq!(stored(dir.path()), std::slice::from_ref(&file));
            assert_eq!(std::fs::read(&file).unwrap(), b"kept");
        }
        // a directory that cannot be made, under a file
        let file = tempfile::NamedTempFile::new().unwrap();
        let args = target(&fake, option, &file.path().join("dir"));
        refused(&fake, &args, "no file can be made in ").await;
    }
    let dir = tempfile::tempdir().unwrap();
    let args = target(&fake, "--data", dir.path());
    for (name, value, why) in [
        ("--url", "http://example.com", "refusing the instance URL"),
        (
            "--github-api",
            "http://example.com",
            "refusing the GitHub API URL",
        ),
        ("--github-web", "ftp://example.com", "is not http(s)"),
    ] {
        let mut args = args.clone();
        let at = args.iter().position(|a| a == name).unwrap();
        args[at + 1] = value.into();
        refused(&fake, &args, why).await;
    }
    let org = [args.clone(), vec!["--org".into(), "a/b".into()]].concat();
    refused(&fake, &org, "is no organisation's login").await;
    // one destination, no more
    for args in [
        args[..5].to_vec(),
        [args, vec!["--bootstrap".into(), "/x".into()]].concat(),
    ] {
        let out = Running::start(&args, &fake.clock).end().await;
        assert_eq!(out.code, 2, "{out:?}");
    }
    assert_eq!(fake.asked(), [] as [String; 0]);
    assert_eq!(stored(dir.path()), [] as [PathBuf; 0]);
}

/// A code GitHub does not take names the refusal, its causes and the way on.
#[tokio::test]
async fn a_code_github_refuses_names_the_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let why = |status: &str| {
        format!(
            "GitHub refused the exchange of the App's code ({status}): it was used already, has expired (a code lives an hour) or is unknown there, GitHub does not say which"
        )
    };
    // the fake's own refusal of a code it did not give
    let fake = Fake::new(false).await;
    let mut command = Running::start(&target(&fake, "--data", dir.path()), &fake.clock);
    let mut web = Web::new(&fake.base);
    let local = web.open(&command.address().await).await;
    let (state, back) = back_of(&local);
    web.open(&format!("{back}?code=the-code&state={state}"))
        .await;
    let out = command.end().await;
    lost(&out, &why("404 Not Found"), &fake, dir.path());

    let fake = answering(422, json!({"message": "Validation Failed"})).await;
    let out = answered(&fake, &target(&fake, "--bootstrap", dir.path())).await;
    lost(&out, &why("422 Unprocessable Entity"), &fake, dir.path());
}

/// Runs `args`, the browser sent through GitHub, to the end.
async fn answered(fake: &Fake, args: &[String]) -> Out {
    let mut command = Running::start(args, &fake.clock);
    let mut web = Web::new(&fake.base);
    let local = web.open(&command.address().await).await;
    web.submit(&local, &[]).await;
    command.end().await
}

/// An answer without one of the values, with a key that signs nothing, with
/// another status or no JSON: none of it is written.
#[tokio::test]
async fn an_answer_without_the_apps_values_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let with = |name: &str, value: Value| {
        let mut app = an_app();
        app[name] = value;
        app
    };
    let mut keyless = an_app();
    keyless.as_object_mut().unwrap().remove("pem");
    for (status, app, why) in [
        (
            201,
            with("webhook_secret", Value::Null),
            "GitHub's answer holds no webhook_secret",
        ),
        (
            201,
            with("client_secret", json!("")),
            "GitHub's answer holds no client_secret",
        ),
        (201, keyless, "GitHub's answer holds no pem"),
        (
            201,
            with("pem", json!("no key")),
            "the key in GitHub's answer (pem) is no RSA key in PEM",
        ),
        (
            500,
            Value::Null,
            "GitHub answered the exchange of the App's code 500 Internal Server Error",
        ),
    ] {
        let fake = answering(status, app).await;
        for option in ["--bootstrap", "--data"] {
            let out = answered(&fake, &target(&fake, option, dir.path())).await;
            lost(&out, why, &fake, dir.path());
        }
    }
}

/// A browser that comes back with another state, or without a code, ends the
/// command, and its code is not exchanged.
#[tokio::test]
async fn a_return_that_is_not_this_runs_ends_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let foreign =
        "the browser came back with a state that is not this run's: its code was not exchanged";
    for (query, why) in [
        ("code=the-code&state=another", foreign),
        ("code=the-code", foreign),
        ("state=STATE", "GitHub sent the browser back without a code"),
    ] {
        let fake = answering(201, an_app()).await;
        let mut command = Running::start(&target(&fake, "--data", dir.path()), &fake.clock);
        let mut web = Web::new(&fake.base);
        let local = web.open(&command.address().await).await;
        let (state, back) = back_of(&local);
        let query = query.replace("STATE", &state);
        let told = web.open(&format!("{back}?{query}")).await;
        // the browser is told what the command says
        assert_eq!(
            (told.status, told.body),
            (400, format!("Sandcastle: {why}\n"))
        );
        lost(&command.end().await, why, &fake, dir.path());
        assert_eq!(fake.asked(), [] as [String; 0]);
    }
}

/// The browser has an hour, GitHub its answer's time, on the clock.
#[tokio::test]
async fn a_browser_or_github_that_never_answers_ends_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let fake = answering(201, an_app()).await;
    let args = target(&fake, "--data", dir.path());
    let mut command = Running::start(&args, &fake.clock);
    command.address().await;
    let hour = Duration::from_hours(1);
    fake.clock.until_sleeping_for(hour).await;
    fake.clock.advance(hour);
    let why = "no browser came back from GitHub within 60 minutes";
    lost(&command.end().await, why, &fake, dir.path());

    let silent = Router::new()
        .route("/settings/apps/new", post(sent_back))
        .fallback(std::future::pending::<StatusCode>);
    let fake = Fake::of(|_| silent).await;
    let mut command = Running::start(&target(&fake, "--data", dir.path()), &fake.clock);
    let mut web = Web::new(&fake.base);
    let local = web.open(&command.address().await).await;
    web.submit(&local, &[]).await;
    fake.clock.until_sleeping_for(GITHUB_ANSWER).await;
    fake.clock.advance(GITHUB_ANSWER);
    let why =
        format!("GitHub did not answer the exchange of the App's code within {GITHUB_ANSWER:?}");
    lost(&command.end().await, &why, &fake, dir.path());
}

/// A file made while the person was on GitHub is kept as it is, and none of
/// this run's stays beside it.
#[tokio::test]
async fn a_file_made_meanwhile_is_kept() {
    for (option, name) in [
        ("--bootstrap", "github-app.auto.tfvars.json"),
        ("--data", "github-app-id"),
        ("--data", "github-webhook-secret"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = answering(201, an_app()).await;
        let mut command = Running::start(&target(&fake, option, dir.path()), &fake.clock);
        let mut web = Web::new(&fake.base);
        let local = web.open(&command.address().await).await;
        let file = dir.path().join(name);
        std::fs::write(&file, "someone's").unwrap();
        web.submit(&local, &[]).await;
        let out = command.end().await;
        assert_eq!(stored(dir.path()), std::slice::from_ref(&file));
        assert_eq!(std::fs::read(&file).unwrap(), b"someone's");
        let why = format!(
            "the App an-app was created and its values could not be kept: making {}: File exists (os error 17)",
            file.display()
        );
        std::fs::remove_file(&file).unwrap();
        lost(&out, &why, &fake, dir.path());
    }
}
