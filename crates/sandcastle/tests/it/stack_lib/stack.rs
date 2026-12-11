//! The printed stack change, the stand's settings, the App's secret and the
//! header of `stack.env`.

use super::*;

/// `SANDCASTLE_STACK_CHANGE`, copied as printed, names a ref of demo/infra
/// (stack-comment by default) as its default branch in the fake GitHub's
/// file of default branches; a ref demo/repos lacks is refused, changing
/// nothing. Another repository takes its own ref, replacing only its own line.
#[test]
fn the_printed_stack_change_switches_demo_infras_default_branch() {
    let s = Stand::new();
    let command = printed(&s, "SANDCASTLE_STACK_CHANGE");
    let file = s.dir().join("default-branches");
    let run = |args: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {args}")])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .status()
            .unwrap()
            .code()
    };
    assert_eq!(run(""), Some(0));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "demo/infra stack-comment\n"
    );
    for wrong in ["nosuch", "../hello", "'a b'"] {
        assert_eq!(run(wrong), Some(2), "{wrong}");
    }
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "demo/infra stack-comment\n"
    );
    assert_eq!(run("main"), Some(0));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "demo/infra main\n");
    // another repository's branch keeps the other's line, in either order
    // and either order of arguments
    let read = || std::fs::read_to_string(&file).unwrap();
    assert_eq!(run("demo/infra module-change"), Some(0));
    assert_eq!(run("feature demo/web"), Some(0));
    assert_eq!(read(), "demo/infra module-change\ndemo/web feature\n");
    assert_eq!(run("demo/web broken"), Some(0));
    assert_eq!(read(), "demo/infra module-change\ndemo/web broken\n");
    // the changed repository's line goes last
    assert_eq!(run("demo/infra"), Some(0));
    assert_eq!(read(), "demo/web broken\ndemo/infra stack-comment\n");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(run("demo/web module-change"), Some(0));
    assert_eq!(run("remote-module"), Some(0));
    assert_eq!(read(), "demo/web module-change\ndemo/infra remote-module\n");
    // refused, changing nothing: a ref the repository lacks (another's),
    // none for a repository but demo/infra, a second repository or ref
    for wrong in [
        "demo/web stack-comment",
        "demo/hello module-change",
        "demo/web",
        "demo/nosuch main",
        "demo/web main extra",
        "demo/web demo/infra",
        "main feature",
    ] {
        assert_eq!(run(wrong), Some(2), "{wrong}");
    }
    assert_eq!(read(), "demo/web module-change\ndemo/infra remote-module\n");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(run("main"), Some(0));
    // a leftover of a fixed temporary name does not stop it
    std::fs::create_dir(s.dir().join("default-branches.partial")).unwrap();
    assert_eq!(run(""), Some(0));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "demo/infra stack-comment\n"
    );
    // a file it cannot replace fails it, leaving no temporary file
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("x")).unwrap();
    assert_eq!(run("main"), Some(1));
    assert!(file.join("x").is_dir());
    let left: Vec<_> = std::fs::read_dir(s.dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("default-branches."))
        .collect();
    assert_eq!(left, ["default-branches.partial"]);
}

/// The ref `SANDCASTLE_STACK_CHANGE` switches to by default has `main`'s
/// stack directory with one file changed, by a comment only: the same
/// files, the provider lock file among them and byte for byte the same, and
/// the changed file is `main`'s with comment lines added.
#[test]
fn the_changed_stack_differs_from_mains_in_one_file_by_a_comment() {
    let infra = Path::new(ROOT).join("demo/repos/demo/infra");
    let files = |r: &str| {
        let dir = infra.join(r).join("stack");
        let mut files: Vec<(String, String)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                assert!(e.file_type().unwrap().is_file(), "{e:?}");
                let name = e.file_name().into_string().unwrap();
                (name, std::fs::read_to_string(e.path()).unwrap())
            })
            .collect();
        files.sort();
        files
    };
    let (main, changed) = (files("main"), files("stack-comment"));
    let names = |f: &[(String, String)]| f.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
    assert_eq!(names(&main), names(&changed));
    let lock = |f: &[(String, String)]| {
        let lock = f.iter().find(|(n, _)| n == ".terraform.lock.hcl");
        lock.expect("the provider lock file").1.clone()
    };
    assert_eq!(lock(&main), lock(&changed));
    let differ: Vec<_> = main
        .iter()
        .zip(&changed)
        .filter(|(a, b)| a.1 != b.1)
        .collect();
    assert_eq!(differ.len(), 1, "{:?}", names(&main));
    let ((name, before), (_, after)) = differ[0];
    assert_ne!(name, ".terraform.lock.hcl");
    let code = |text: &str| -> Vec<String> {
        let lines = text.lines().filter(|l| !l.trim_start().starts_with('#'));
        lines.map(str::to_owned).collect()
    };
    assert_eq!(code(before), code(after));
}

/// The settings name the App's client id, its bot's login and GitHub's web
/// base, all the fake GitHub's, and the two pre-registered clients with the demo page as
/// their redirect URI.
#[test]
fn the_settings_name_the_app_and_the_two_demo_clients() {
    let c = settings();
    assert_eq!(c.github.client_id.as_deref(), Some("Iv23.sandcastle-stand"));
    assert_eq!(c.github.web.as_deref(), Some("http://gh"));
    let bot = sandcastle_local::fake_github::BOT_LOGIN;
    assert_eq!(c.github.bot.as_deref(), Some(bot));
    let clients: Vec<(&str, &[String])> = c
        .clients
        .iter()
        .map(|c| (c.id.as_str(), c.redirect_uris.as_slice()))
        .collect();
    let page = ["http://gh/demo/callback".to_owned()];
    assert_eq!(
        clients,
        [("demo-client", &page[..]), ("demo-other-client", &page[..])]
    );
    // the document client's id is a plain http URL of the fake GitHub
    assert!(c.allow_http_client_ids);
}

/// The App's client secret and its webhook secret are made once each,
/// readable only by their owner, in the secret area of serve's data
/// directory, beside the App's id; its key pair is made once by the stand's
/// binary (`app-key`, the private key in the area, the public one beside
/// the stand). The fake GitHub is given their files (the public key, never
/// the private one) at a fresh start (before serve), at github-start and at
/// a restore, and no secret is in an output, in settings.yaml or stack.env,
/// or in serve's environment (serve reads them from the area).
#[test]
fn the_apps_secret_is_made_once_and_given_to_the_fake_github_alone() {
    use std::os::unix::fs::PermissionsExt;
    let mut s = Stand::new();
    let mut outputs = Vec::new();
    let mut run = |s: &Stand, script: &str| {
        let (code, out, err) = s.up(script);
        assert_eq!(code, 0, "{script}: {err}");
        outputs.push(format!("{out}\n{err}"));
    };
    run(&s, "app_secret");
    let names = ["github-app-client-secret", "github-webhook-secret"];
    let mode = |name: &str| {
        let file = s.dir().join("data").join(name);
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777
    };
    let secrets = names.map(|name| {
        let file = s.dir().join("data").join(name);
        let secret = std::fs::read_to_string(&file).unwrap();
        assert!(secret.len() >= 32, "{name}: {secret:?}");
        assert_eq!(mode(name), 0o600, "{name}");
        secret
    });
    assert_ne!(secrets[0], secrets[1]);
    let id = std::fs::read_to_string(s.dir().join("data/github-app-id")).unwrap();
    assert_eq!((id.as_str(), mode("github-app-id")), ("4242\n", 0o600));
    run(&s, "app_secret");
    for (name, secret) in names.iter().zip(&secrets) {
        let file = s.dir().join("data").join(name);
        assert_eq!(&std::fs::read_to_string(&file).unwrap(), secret);
    }
    let secret = secrets.concat();

    s.bin(concat!(
        r#"cmd=$1; env >"$0.env.$cmd"; "#,
        r#"[[ $cmd != app-key ]] || { echo "$*" >>"$0.app-key"; echo "the public key"; exit; }; "#,
        r#"for ((i = 1; i < $#; i++)); do j=$((i + 1)); [[ ${!i} != --*-file ]] || cat "${!j}" >>"$0.given"; done; "#,
        r#"echo "listening on ${*: -1}"; exec sleep 60"#
    ));
    // the key pair: made once, by the stand's binary
    run(&s, "app_key; app_key");
    let keygen = std::fs::read_to_string(s.dir().join("bin/sandcastle.app-key")).unwrap();
    let data = s.dir().join("data");
    assert_eq!(keygen, format!("app-key --data {}\n", data.display()));
    let public = s.dir().join("github-app-public-key.pem");
    assert_eq!(std::fs::read_to_string(public).unwrap(), "the public key\n");
    let given_file = s.dir().join("bin/sandcastle.given");
    let given = || std::fs::read_to_string(&given_file).unwrap();
    let secret = format!("{secret}the public key\n");
    // the fresh start: the secret first, then the fake GitHub, then serve
    run(&s, "github_launch 127.0.0.1:0 4242");
    assert_eq!(given(), secret);
    let up = std::fs::read_to_string(format!("{ROOT}/scripts/stack-up.sh")).unwrap();
    let at = |line: &str| up.find(line).unwrap_or_else(|| panic!("{line}"));
    assert!(at("app_secret ||") < at("app_key ||"));
    assert!(at("app_key ||") < at("github_launch 127.0.0.1:0"));
    assert!(at("cp target/debug/sandcastle") < at("app_key ||"));
    assert!(at("github_launch 127.0.0.1:0") < at("serve_fresh "));
    // github-start, and the restore of a stand whose fake GitHub is gone
    run(&s, "github_stop; github_start");
    assert_eq!(given(), secret.repeat(2));
    s.spawn("serve", "exec sleep 60");
    run(&s, "github_stop; restore");
    assert_eq!(given(), secret.repeat(3));
    // serve, fresh: neither its settings nor its environment has the secret
    run(&s, "serve_fresh http://127.0.0.1:1 reg:5000");
    let serve_env = std::fs::read_to_string(s.dir().join("bin/sandcastle.env.serve")).unwrap();
    let config = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
    let env = std::fs::read_to_string(s.dir().join("stack.env")).unwrap();
    for (what, text) in [
        ("serve's environment", &serve_env),
        ("settings.yaml", &config),
        ("stack.env", &env),
    ]
    .into_iter()
    .chain(outputs.iter().map(|o| ("an output", o)))
    {
        for secret in &secrets {
            assert!(!text.contains(secret), "{what}");
        }
    }
    assert!(
        config.contains("client_id: \"Iv23.sandcastle-stand\""),
        "{config}"
    );
}

/// The stand's env secret: a line of the instance's env file in its data
/// directory (mode 600, random, kept by a later call), which serve's
/// settings name as `cloud.local.env_file` and the instance reads as its
/// secret; stack-up makes it before serve starts, and nothing prints it.
#[tokio::test]
async fn the_stands_env_secret_is_made_once_in_the_env_file_the_settings_name() {
    use sandcastle_core::providers::Secrets;
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let file = s.dir().join("data/env-secrets");
    for _ in 0..2 {
        let (code, out, err) = s.up("demo_secret");
        assert_eq!((code, out.as_str()), (0, ""), "{err}");
    }
    let text = std::fs::read_to_string(&file).unwrap();
    let value = text.strip_prefix("demo-secret=").unwrap().trim_end();
    assert!(
        value.len() >= 32 && value.chars().all(|c| c.is_ascii_hexdigit()),
        "{text}"
    );
    assert_eq!(text.lines().count(), 1, "{text}");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // a second call keeps it; another stand makes its own
    let (code, ..) = s.up("rm -f \"$ENV_SECRETS_FILE.partial\"; demo_secret");
    assert_eq!(code, 0);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    let other = Stand::new();
    other.up("demo_secret");
    assert_ne!(
        std::fs::read_to_string(other.dir().join("data/env-secrets")).unwrap(),
        text
    );

    // serve's settings name that file, and the instance reads the secret from it
    let (code, settings, err) = s.up("stack_settings 4242 http://127.0.0.1:1 reg:5000");
    assert_eq!(code, 0, "{err}");
    let parsed = sandcastle_core::config::Settings::from_yaml(&settings).unwrap();
    let env_file = parsed.cloud.local.unwrap().env_file.unwrap();
    assert_eq!(std::path::Path::new(&env_file), file);
    assert!(!settings.contains(value), "{settings}");
    let secrets = sandcastle_local::env_file::EnvFile {
        path: env_file.into(),
    };
    assert_eq!(secrets.read("demo-secret").await.unwrap(), value);
    // stack-up makes it before serve starts
    let up = std::fs::read_to_string(format!("{ROOT}/scripts/stack-up.sh")).unwrap();
    let at = |line: &str| up.find(line).unwrap_or_else(|| panic!("{line}"));
    assert!(at("app_key ||") < at("demo_secret ||"));
    assert!(at("demo_secret ||") < at("serve_fresh "));
}

/// The header of stack-up.sh names the browser flow's printed values, the
/// second client, the leak search's places and prefixes and the secret's
/// file, and how to switch the control repository's config among the
/// stand's and each of its variants.
#[test]
fn the_header_says_how_to_take_an_account_out_of_allow_and_where_to_search_for_leaks() {
    use sandcastle_local::fake_github::{CODE_PREFIX, TOKEN_PREFIX};
    let up = std::fs::read_to_string(format!("{ROOT}/scripts/stack-up.sh")).unwrap();
    let header: Vec<&str> = up
        .lines()
        .skip(1)
        .take_while(|l| l.starts_with('#'))
        .collect();
    let text = header.join("\n");
    for needed in [
        "SANDCASTLE_AUTHORIZE_URL",
        "SANDCASTLE_CODE_VERIFIER",
        "SANDCASTLE_REDEEM",
        "SANDCASTLE_REFRESH",
        "SANDCASTLE_CLI",
        "SANDCASTLE_CLI_TOKENS",
        "SANDCASTLE_LOGIN",
        "\"$SANDCASTLE_LOGIN\"",
        "SANDCASTLE_BIN",
        "SANDCASTLE_DOCUMENT_CLIENT",
        "SANDCASTLE_DOCUMENT_AUTHORIZE_URL",
        "SANDCASTLE_APPROVER_TOKEN",
        "SANDCASTLE_APPROVER_CLI",
        "SANDCASTLE_APPROVER_LOGIN",
        "\"$SANDCASTLE_APPROVER_CLI\" approve <id>",
        "\"$SANDCASTLE_APPROVER_CLI\" approve-config <id>",
        "\"$SANDCASTLE_APPROVER_CLI\" config",
        "SANDCASTLE_UNAPPROVED=1",
        "$SANDCASTLE_DATA_DIR/serve.id",
        "SANDCASTLE_STACK_CHANGE",
        "\"$SANDCASTLE_CONFIG_CHANGE\" no-agent",
        "no-approver",
        "low-stagings",
        "missing-repo",
        "tofu-older",
        "tofu-missing",
        "tofu-tampered",
        "terraform-tampered",
        "kubectl",
        "latest",
        "\"$SANDCASTLE_IAC_SOURCE\" tampered",
        "/compare/<default>...<sha>",
        "http://127.0.0.1:1/clients/demo.json",
        "refresh/",
        "demo-client",
        "demo-other-client",
        "/demo/callback",
        "logs/serve.log",
        "data/store",
        "$SANDCASTLE_DATA_DIR/data/github-app-client-secret",
        CODE_PREFIX,
        TOKEN_PREFIX,
    ] {
        assert!(text.contains(needed), "{needed} in the header");
    }
    for (path, _) in sandcastle_local::fake_github::WRONG_DOCUMENTS {
        let url = format!("$SANDCASTLE_GITHUB_URL{path}");
        assert!(text.contains(&url), "{url} in the header");
    }
    assert!(!text.contains("sed -i"), "{text}");
}
