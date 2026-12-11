//! The printed tokens of the stand: the instance URL, the exchange, the
//! authorization URLs and redeem command, the refresh, and the printed CLIs.

use super::*;

/// A fresh start's serve listens on the port its settings.yaml names as
/// `public_url`, the URL `stack_env` prints.
#[test]
fn the_listen_address_the_public_url_and_the_printed_instance_url_agree() {
    let s = Stand::new();
    s.bin(r#"printf '%s\n' "$@" >"$0.$1"; echo "listening on ${*: -1}"; exec sleep 60"#);
    let (code, port, err) = s.up("serve_fresh http://127.0.0.1:1 reg:5000");
    assert_eq!(code, 0, "{err}");
    let url = format!("http://127.0.0.1:{port}");
    let settings = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
    let settings = sandcastle_core::config::Settings::from_yaml(&settings).unwrap();
    assert_eq!(settings.public_url, url);
    let ran = std::fs::read_to_string(s.dir().join("bin/sandcastle.serve")).unwrap();
    assert!(
        ran.ends_with(&format!("--listen\n127.0.0.1:{port}\n")),
        "{ran}"
    );
    let (_, env, _) = s.lib(&format!("stack_env {port} http://gh tok reg:5000"));
    assert!(
        env.lines().any(|l| l == format!("SANDCASTLE_URL={url}")),
        "{env}"
    );
    assert!(
        env.lines()
            .any(|l| l == format!("SANDCASTLE_MCP_URL={url}/mcp")),
        "{env}"
    );
    assert!(
        env.lines()
            .any(|l| l == format!("SANDCASTLE_REST_URL={url}/v1")),
        "{env}"
    );
}

/// `SANDCASTLE_EXCHANGE`, copied as printed and run from another directory in an
/// empty environment, sends an RFC 8693 exchange of the GitHub token it is
/// given and prints the `access_token` alone; an OAuth error makes it fail
/// printing no token. The printed GitHub tokens are the fake GitHub's.
#[test]
fn the_printed_exchange_command_prints_a_fresh_token_or_fails_printing_none() {
    let (port, seen) = stand_double();
    let s = Stand::with(port, "http://127.0.0.1:1");
    let [
        (_, allowed),
        (_, denied),
        (approver, approver_token),
        (reader, reader_token),
    ] = sandcastle_local::fake_github::USERS;
    assert_eq!(printed(&s, "SANDCASTLE_READER"), reader);
    assert_eq!(printed(&s, "SANDCASTLE_READER_GITHUB_TOKEN"), reader_token);
    assert_eq!(printed(&s, "SANDCASTLE_GITHUB_TOKEN"), allowed);
    assert_eq!(printed(&s, "SANDCASTLE_GITHUB_TOKEN_DENIED"), denied);
    assert_eq!(printed(&s, "SANDCASTLE_APPROVER"), approver);
    assert_eq!(
        printed(&s, "SANDCASTLE_APPROVER_GITHUB_TOKEN"),
        approver_token
    );
    let command = printed(&s, "SANDCASTLE_EXCHANGE");
    let run = |token: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {token}")])
            .current_dir("/")
            .env_clear()
            .output()
            .unwrap()
    };
    let out = run(allowed);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!("{ISSUED}\n")
    );
    let sent = seen.lock().unwrap().last().unwrap().clone();
    let (line, form) = sent.split_once(" HTTP/1.1 ").unwrap();
    assert_eq!(line, "POST /oauth/token");
    let mut fields: Vec<&str> = form.split('&').collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange".to_owned(),
            format!("subject_token={allowed}"),
            "subject_token_type=urn%3Aietf%3Aparams%3Aoauth%3Atoken-type%3Aaccess_token".into(),
        ]
    );
    let out = run(denied);
    assert!(!out.status.success());
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("400") && stderr.contains("invalid_request"),
        "{stderr}"
    );
}

/// Whether the stand lives is judged without the printed token: serve's
/// health and /mcp's 401 challenge make it print or restore, never rebuild,
/// and a restart of a dead serve succeeds on them; with the fake GitHub gone
/// it does not print.
#[test]
fn the_stand_lives_on_health_and_the_challenge_whatever_the_printed_token() {
    let (port, _) = stand_double();
    let mut s = Stand::with(port, &format!("http://127.0.0.1:{port}"));
    s.spawn("github", "exec sleep 60");
    let serve = s.spawn("serve", "exec sleep 60");
    assert_eq!(s.up("stand_plan").1, "print");
    s.kill_leader(serve);
    s.reap(serve);
    assert_ne!(s.up("stand_plan").1, "rebuild");
    s.bin(r#"echo "listening on ${*: -1}"; exec sleep 60"#);
    let (code, _, err) = s.up("restart_serve");
    assert_eq!(code, 0, "{err}");
    assert!(s.alive("serve"));

    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let github = format!("http://{}", gone.local_addr().unwrap());
    drop(gone);
    let mut s = Stand::with(port, &github);
    s.spawn("serve", "exec sleep 60");
    assert_ne!(s.up("stand_plan").1, "print");
}

/// `SANDCASTLE_AUTHORIZE_URL` is the demo client's request with a fixed
/// state and the challenge of the printed verifier, its redirect URI the
/// fake GitHub's demo page, and `SANDCASTLE_DOCUMENT_AUTHORIZE_URL` the same
/// for the document client, whose id is the URL of its document at the fake
/// GitHub; `SANDCASTLE_REDEEM`, copied as printed and run in an empty
/// environment, redeems the code it is given with the client's id (by
/// default demo-client), the redirect URI and the verifier and prints the
/// access and refresh token, or fails printing none.
#[test]
fn the_printed_authorization_urls_and_redeem_command_are_the_demo_clients() {
    use std::collections::BTreeMap;
    let (port, seen) = stand_double();
    let s = Stand::with(port, "http://127.0.0.1:1");
    let verifier = evaluated(&s, "SANDCASTLE_CODE_VERIFIER");
    assert!(
        sandcastle_core::pkce::valid_verifier(&verifier),
        "{verifier}"
    );
    assert_ne!(
        evaluated(&Stand::new(), "SANDCASTLE_CODE_VERIFIER"),
        verifier
    );
    let document = evaluated(&s, "SANDCASTLE_DOCUMENT_CLIENT");
    assert_eq!(
        document,
        format!(
            "http://127.0.0.1:1{}",
            sandcastle_local::fake_github::DEMO_DOCUMENT
        )
    );
    let challenge = sandcastle_core::pkce::s256(&verifier);
    for (key, client) in [
        ("SANDCASTLE_AUTHORIZE_URL", "demo-client"),
        ("SANDCASTLE_DOCUMENT_AUTHORIZE_URL", document.as_str()),
    ] {
        let printed_url = printed(&s, key);
        let url = url::Url::parse(printed_url.trim_matches('\'')).unwrap();
        assert_eq!(evaluated(&s, key), url.as_str());
        assert_eq!(
            url.as_str().split('?').next().unwrap(),
            format!("http://127.0.0.1:{port}/authorize")
        );
        let params: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
        let expected = [
            ("client_id", client),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("redirect_uri", "http://127.0.0.1:1/demo/callback"),
            ("response_type", "code"),
            ("state", "demo-state"),
        ];
        let expected: BTreeMap<String, String> = expected
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(params, expected, "{key}");
    }

    let command = printed(&s, "SANDCASTLE_REDEEM");
    let run = |args: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {args}")])
            .current_dir("/")
            .env_clear()
            .output()
            .unwrap()
    };
    for (args, client) in [
        (CODE.to_owned(), "demo-client"),
        (
            format!("{CODE} {document}"),
            "http%3A%2F%2F127.0.0.1%3A1%2Fclients%2Fdemo.json",
        ),
    ] {
        let out = run(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("access_token={ISSUED}\nrefresh_token={REFRESHED}\n")
        );
        let sent = seen.lock().unwrap().last().unwrap().clone();
        let (line, form) = sent.split_once(" HTTP/1.1 ").unwrap();
        assert_eq!(line, "POST /oauth/token");
        let mut fields: Vec<&str> = form.split('&').collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                format!("client_id={client}"),
                format!("code={CODE}"),
                format!("code_verifier={verifier}"),
                "grant_type=authorization_code".into(),
                "redirect_uri=http%3A%2F%2F127.0.0.1%3A1%2Fdemo%2Fcallback".into(),
            ]
        );
    }
    let out = run("not-a-code-of-the-double");
    assert!(!out.status.success());
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("redeem: invalid_grant (400"), "{stderr}");
}

/// `SANDCASTLE_REFRESH`, copied as printed and run in an empty environment,
/// refreshes with the token and the client's id it is given (by default
/// demo-client) and prints the new pair; on an OAuth error it prints the
/// error's code and no token, and fails.
#[test]
fn the_printed_refresh_command_prints_the_new_pair_or_the_error() {
    let (port, seen) = stand_double();
    let s = Stand::with(port, "http://127.0.0.1:1");
    let command = printed(&s, "SANDCASTLE_REFRESH");
    let run = |args: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {args}")])
            .current_dir("/")
            .env_clear()
            .output()
            .unwrap()
    };
    for (args, client) in [
        (REFRESH.to_owned(), "demo-client"),
        (
            format!("{REFRESH} http://127.0.0.1:1/clients/demo.json"),
            "http%3A%2F%2F127.0.0.1%3A1%2Fclients%2Fdemo.json",
        ),
    ] {
        let out = run(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("access_token={ISSUED}\nrefresh_token={REFRESHED}\n")
        );
        let sent = seen.lock().unwrap().last().unwrap().clone();
        let (_, form) = sent.split_once(" HTTP/1.1 ").unwrap();
        let mut fields: Vec<&str> = form.split('&').collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                format!("client_id={client}"),
                "grant_type=refresh_token".into(),
                format!("refresh_token={REFRESH}"),
            ]
        );
    }
    let out = run("a-used-refresh-token");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("refresh: invalid_grant (400"), "{stderr}");
    assert_eq!(run("").status.code(), Some(2));
}

/// `SANDCASTLE_CLI`, copied as printed and run from another directory, runs
/// the stand's binary (`SANDCASTLE_BIN`) with its arguments, the stand's URL
/// and its throwaway token directory (`SANDCASTLE_CLI_TOKENS`, in the stand's
/// directory), each unless the caller exports another; it sets no
/// `SANDCASTLE_TOKEN`, so one the caller exports reaches the CLI. It hands
/// the binary `SANDCASTLE_LOGIN`, the login its no-token hint names, though
/// the caller exports none.
#[test]
fn the_printed_cli_runs_the_stands_binary_against_the_stand_with_its_token_directory() {
    // the second stand's directory needs quoting
    for s in [
        Stand::new(),
        Stand::under(Some("with space"), 4242, "http://127.0.0.1:1"),
    ] {
        let bin = s.dir().join("bin/sandcastle");
        assert_eq!(evaluated(&s, "SANDCASTLE_BIN"), bin.display().to_string());
        let tokens = s.dir().join("cli-tokens");
        assert_eq!(
            evaluated(&s, "SANDCASTLE_CLI_TOKENS"),
            tokens.display().to_string()
        );
        s.bin(r#"printf '%s\n' "$0" "$@" "${SANDCASTLE_URL-}" "${SANDCASTLE_TOKEN_DIR-}" "${SANDCASTLE_TOKEN-unset}" "${SANDCASTLE_LOGIN-unset}""#);
        let command = printed(&s, "SANDCASTLE_CLI");
        let login = printed(&s, "SANDCASTLE_LOGIN");
        let run = |env: &[(&str, &str)]| {
            let out = Command::new("sh")
                .args(["-c", &format!("{command} wait demo --seq '2 3'")])
                .current_dir("/")
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap())
                .envs(env.iter().copied())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        let (bin, tokens) = (bin.display(), tokens.display());
        assert_eq!(
            run(&[]),
            format!(
                "{bin}\nwait\ndemo\n--seq\n2 3\nhttp://127.0.0.1:4242\n{tokens}\nunset\n{login}\n"
            )
        );
        let theirs = [
            ("SANDCASTLE_URL", "https://elsewhere.test"),
            ("SANDCASTLE_TOKEN_DIR", "/tmp/fresh"),
            ("SANDCASTLE_TOKEN", "exported"),
        ];
        assert_eq!(
            run(&theirs),
            format!(
                "{bin}\nwait\ndemo\n--seq\n2 3\nhttps://elsewhere.test\n/tmp/fresh\nexported\n{login}\n"
            )
        );
    }
}

/// `SANDCASTLE_APPROVER_CLI`, copied as printed and run from another
/// directory, runs the stand's binary as the approver whatever the caller
/// exports: the stand's URL, the approver's own token directory, no
/// `SANDCASTLE_TOKEN`, and `SANDCASTLE_APPROVER_LOGIN` as the login its
/// no-token hint names. `SANDCASTLE_APPROVER_LOGIN` logs it in with the
/// approver's GitHub token on standard input, and says it logged in
/// demo-approver.
#[test]
fn the_printed_approver_cli_acts_as_the_approver_whatever_the_caller_exports() {
    for s in [
        Stand::new(),
        Stand::under(Some("with space"), 4242, "http://127.0.0.1:1"),
    ] {
        let tokens = s.dir().join("approver-cli-tokens");
        assert_eq!(
            evaluated(&s, "SANDCASTLE_APPROVER_CLI_TOKENS"),
            tokens.display().to_string()
        );
        assert_eq!(evaluated(&s, "SANDCASTLE_APPROVER"), "demo-approver");
        s.bin(r#"printf '%s\n' "$@" "${SANDCASTLE_URL-}" "${SANDCASTLE_TOKEN_DIR-}" "${SANDCASTLE_TOKEN-unset}" "${SANDCASTLE_LOGIN-unset}"; [[ $1 != login ]] || { cat; echo; }"#);
        let login = printed(&s, "SANDCASTLE_APPROVER_LOGIN");
        let run = |command: String, env: &[(&str, &str)]| {
            let out = Command::new("sh")
                .args(["-c", &command])
                .current_dir("/")
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap())
                .envs(env.iter().copied())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        let tokens = tokens.display();
        let theirs = [
            ("SANDCASTLE_URL", "https://elsewhere.test"),
            ("SANDCASTLE_TOKEN_DIR", "/tmp/fresh"),
            ("SANDCASTLE_TOKEN", "exported"),
            ("SANDCASTLE_LOGIN", "theirs"),
        ];
        for env in [&[][..], &theirs[..]] {
            let approve = format!(
                "{} approve 0123456789abcdef",
                printed(&s, "SANDCASTLE_APPROVER_CLI")
            );
            assert_eq!(
                run(approve, env),
                format!(
                    "approve\n0123456789abcdef\nhttp://127.0.0.1:4242\n{tokens}\nunset\n{login}\n"
                )
            );
            assert_eq!(
                run(login.clone(), env),
                format!(
                    "login\n--github-token\nhttp://127.0.0.1:4242\n{tokens}\nunset\n{login}\n{}\napprover-login: logged in as demo-approver\n",
                    evaluated(&s, "SANDCASTLE_APPROVER_GITHUB_TOKEN")
                )
            );
        }
    }
}

/// One HTTP double in the roles of serve and the fake GitHub: 200 on `GET
/// /v1/health` and `GET /repos/demo/hello`, 401 with the challenge on `POST
/// /mcp`, and at `POST /oauth/token` the RFC 8693 answer for the fake
/// GitHub's demo-agent token (or, issuing [`ISSUED_APPROVER`], its
/// demo-approver token) as `subject_token`, a pair for the code [`CODE`]
/// or the refresh token [`REFRESH`], and an OAuth 400 for any other.
/// Serves until the test ends, recording each request line and body.
fn stand_double() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    stand_double_approving(None)
}

/// `SANDCASTLE_LOGIN`, copied as printed and run from another directory,
/// logs `SANDCASTLE_CLI` in as demo-agent: the stand's binary's `login
/// --github-token` with demo-agent's GitHub token on standard input, into the
/// stand's token directory unless the caller exports another; it says it
/// logged in demo-agent.
#[test]
fn the_printed_login_logs_the_cli_in_as_demo_agent() {
    for s in [
        Stand::new(),
        Stand::under(Some("with space"), 4242, "http://127.0.0.1:1"),
    ] {
        s.bin(r#"printf '%s\n' "$@" "${SANDCASTLE_URL-}" "${SANDCASTLE_TOKEN_DIR-}"; cat; echo"#);
        let out = Command::new("sh")
            .args(["-c", &printed(&s, "SANDCASTLE_LOGIN")])
            .current_dir("/")
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!(
                "login\n--github-token\nhttp://127.0.0.1:4242\n{}\n{}\nagent-login: logged in as demo-agent\n",
                s.dir().join("cli-tokens").display(),
                evaluated(&s, "SANDCASTLE_GITHUB_TOKEN")
            )
        );
    }
}
