//! The unit tests of the instance settings and the config.

use super::*;

const MINIMAL: &str =
    "version: 1\nallow: []\nrepos: [a/b, a/w, a/s]\nstack: {repo: a/b, path: s}\nservices: {}\n";
const SETTINGS: &str = "version: 1\ncloud: {adapter: local}\npublic_url: http://x/\ngithub: {url: x}\ncontrol: {repo: a/c, path: sandcastle.yaml}\n";

#[test]
fn the_public_url_is_an_http_url_kept_without_its_trailing_slash() {
    let settings = Settings::from_yaml(SETTINGS).unwrap();
    assert_eq!(settings.public_url, "http://x");
    assert_eq!(settings.control.repo, "a/c");
    for bad in ["public_url: x\n", "public_url: ftp://x\n", ""] {
        let text = SETTINGS.replace("public_url: http://x/\n", bad);
        assert!(Settings::from_yaml(&text).is_err(), "{bad}");
    }
    let refusal = settings.local().unwrap_err().to_string();
    assert_eq!(refusal, "the instance settings have no cloud.local");
}

#[test]
fn a_config_id_is_16_hex_of_the_sha256_of_the_files_bytes() {
    // printf 'version: 1\n' | sha256sum
    assert_eq!(config_id(b"version: 1\n"), "09bfcc6a14b83e21");
    let head = Head {
        commit: "c".into(),
        bytes: b"version: 1\n".to_vec(),
    };
    assert_eq!(head.id(), config_id(&head.bytes));
    let github = GitHub {
        url: "http://api".into(),
        web: Some("https://gh.test/".into()),
        client_id: None,
        bot: None,
    };
    let link = file_link(&github, "o/c", "abc", "dir/sand castle.yaml");
    assert_eq!(link, "https://gh.test/o/c/blob/abc/dir/sand%20castle.yaml");
}

#[test]
fn limits_default_to_72h_5m_and_6_stagings() {
    let config = Config::from_yaml(MINIMAL).unwrap();
    assert_eq!(config.limits.ttl, Duration::from_hours(72));
    assert_eq!(config.limits.expiry_interval, Duration::from_secs(300));
    assert_eq!(config.limits.stagings, 6);
}

#[test]
fn limits_read_durations() {
    let config = Config::from_yaml(&format!(
        "{MINIMAL}limits: {{ttl: 2m, expiry_interval: 30s, stagings: 3}}\n"
    ))
    .unwrap();
    assert_eq!(config.limits.ttl, Duration::from_secs(120));
    assert_eq!(config.limits.expiry_interval, Duration::from_secs(30));
    assert_eq!(config.limits.stagings, 3);
    for bad in [
        "stagings: 0",
        "stagings: -1",
        "stagings: 2m",
        "ttl: 3d",
        "ttl: 0s",
        "expiry_interval: 0s",
        "expiry_interval: 0m0ms",
        "expiry_interval: 18446744073709551615s1s",
    ] {
        assert!(
            Config::from_yaml(&format!("{MINIMAL}limits: {{{bad}}}\n")).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn a_build_reads_target_and_templated_args_and_its_output() {
    let config = Config::from_yaml(&MINIMAL.replace(
        "services: {}",
        "services: {web: {repo: a/w, build: {dockerfile: d/Dockerfile, target: app, args: {URL: 'https://{name}.x/{name}', N: '1'}}}}",
    ))
    .unwrap();
    let build = &config.services["web"].build;
    assert_eq!(
        (build.dockerfile.as_str(), build.target.as_deref()),
        ("d/Dockerfile", Some("app"))
    );
    assert_eq!(build.output, Output::Image);
    let args = build.args_for("api-7");
    assert_eq!(args["URL"], "https://api-7.x/api-7");
    assert_eq!(args["N"], "1");
    let assets = |build: &str| {
        Config::from_yaml(&MINIMAL.replace(
            "services: {}",
            &format!("services: {{site: {{repo: a/s, build: {build}}}}}"),
        ))
    };
    let config = assets("{target: files, output: assets}").unwrap();
    assert_eq!(config.services["site"].build.output, Output::Assets);
    let refused = assets("{output: assets}").unwrap_err().to_string();
    assert!(
        refused.contains("services.site.build: output: assets needs a target"),
        "{refused}"
    );
    assert!(assets("{target: files, output: tarball}").is_err());
}

#[test]
fn repos_lists_the_stacks_and_every_services_repository() {
    let services = "services: {web: {repo: a/w, build: {}}, site: {repo: a/s, build: {}}}";
    let text = MINIMAL.replace("services: {}", services);
    assert!(Config::from_yaml(&text).is_ok());
    let text = text.replace("repos: [a/b, a/w, a/s]", "repos: [a/w]");
    let refused = Config::from_yaml(&text).unwrap_err().to_string();
    let (config, problems) = Config::parse(&text).unwrap();
    assert_eq!(config.stack.repo, "a/b");
    assert_eq!(problems, std::slice::from_ref(&refused));
    assert!(
        refused.starts_with("repos does not list a/b (the stack's), a/s (the service site's): "),
        "{refused}"
    );
    assert!(Config::parse("version: [").is_err());
}

#[test]
fn durations() {
    assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
    assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
    assert_eq!(parse_duration("1h2m3s").unwrap(), Duration::from_secs(3723));
    for bad in [
        "",
        "30",
        "s",
        "3d",
        "-1s",
        "18446744073709551615m",
        "18446744073709551615h",
        "18446744073709551615s1s",
    ] {
        assert!(parse_duration(bad).is_err(), "{bad}");
    }
}

#[test]
fn iac_names_tofu_or_terraform_at_a_release_version() {
    let with = |iac: &str| Config::parse(&format!("{MINIMAL}iac: {iac}\n")).unwrap().1;
    for good in [
        "{binary: tofu, version: 1.12.0}",
        "{binary: tofu, version: 1.10.0-rc1}",
        "{binary: terraform, version: 1.14.3}",
    ] {
        assert_eq!(with(good), Vec::<String>::new(), "{good}");
    }
    let problems = with("{binary: kubectl, version: 1.12.0}");
    assert_eq!(problems.len(), 1);
    assert!(
        problems[0].starts_with("iac.binary: \"kubectl\""),
        "{problems:?}"
    );
    for bad in [
        "latest",
        "v1.12.0",
        "1.12",
        "1.12.0-",
        "1.12.0-rc_1",
        "1..0",
        "1.2.3.4",
    ] {
        let problems = with(&format!("{{binary: tofu, version: {bad}}}"));
        assert_eq!(problems.len(), 1, "{bad}");
        assert!(
            problems[0].starts_with(&format!("iac.version: \"{bad}\"")),
            "{problems:?}"
        );
    }
}

#[test]
fn staging_timeouts_default_from_the_hard_timeout() {
    for text in ["", "limits: {}\n", "limits: {ttl: 12h}\n"] {
        let limits = Config::from_yaml(&format!("{MINIMAL}{text}"))
            .unwrap()
            .limits;
        assert_eq!(limits.hard_timeout, Duration::from_hours(1));
        assert_eq!(limits.soft_timeout, Duration::from_mins(50));
    }
    let custom = |fields: &str| {
        Config::from_yaml(&format!("{MINIMAL}limits: {{{fields}}}"))
            .unwrap()
            .limits
    };
    assert_eq!(
        custom("hard_timeout: 2h").soft_timeout,
        Duration::from_mins(110)
    );
    assert_eq!(
        custom("soft_timeout: 30m").soft_timeout,
        Duration::from_mins(30)
    );
    let short = custom("hard_timeout: 2s500ms, soft_timeout: 1ms");
    assert_eq!(short.soft_timeout, Duration::from_millis(1));
    assert_eq!(short.hard_timeout, Duration::from_millis(2500));
}
