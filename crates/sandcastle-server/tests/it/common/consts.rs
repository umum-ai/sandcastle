//! The harness's constants: its instance's URL, keys and secrets, the token
//! of its agent, its config and settings, and the SHAs of its commits.

use std::fmt::Write as _;

use serde_json::json;

/// The URL the router is reached at (the config's `public_url`): links
/// start with it, and it is the issuer and audience of its tokens.
pub const BASE: &str = "http://sandcastle.test:8080";

/// The harness's signing key.
pub const KEY: &[u8] = b"the harness's own signing key 32";

/// The webhook secret the harness's `serve` and its GitHub share.
pub const WEBHOOK_SECRET: &str = "the harness's webhook secret";

/// A token of the instance for `sub` with the audience `aud`, expiring at
/// `exp` (seconds since the epoch), signed with `key`.
pub fn token_for(key: &[u8], sub: &str, aud: &str, exp: u64) -> String {
    let claims = json!({"iss": BASE, "aud": aud, "sub": sub, "iat": 0, "exp": exp, "jti": "test"});
    let key = jsonwebtoken::EncodingKey::from_secret(key).unwrap();
    jsonwebtoken::encode(&jsonwebtoken::Header::default(), &claims, &key).unwrap()
}

/// The bearer of `demo-agent` the tool calls send: signed with [`KEY`] and
/// valid as long as any test's clock runs.
pub static TOKEN: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| token_for(KEY, "demo-agent", BASE, 4_000_000_000));

/// The harness's one approver (as `SANDCASTLE_APPROVERS` names them for
/// `serve`): an allowed account other than demo-agent, which is no approver.
pub const APPROVER: &str = "second-agent";

/// The GitHub tokens the GitHub double knows, and the account each names:
/// two allowed accounts and one outside `allow`.
pub const GITHUB_USERS: [(&str, &str); 3] = [
    ("gho_demo_agent_secret", "demo-agent"),
    ("gho_second_agent_secret", "second-agent"),
    ("gho_outsider_secret", "outsider"),
];

/// What stands for the instance in a config or in settings, until replaced.
pub const INSTANCE_MARK: &str = "{instance}";

/// The config of instance `{instance}`: two services, a TTL of 2m, an
/// expiry check every 30s and a limit of 3 live stagings, as on the stand.
pub const CONFIG: &str = r"
version: 1
allow: [demo-agent, second-agent]
env: {TF_VAR_instance: {instance}, TF_VAR_host: localhost}
repos: [demo/infra, demo/hello, demo/web, demo/site]
stack: {repo: demo/infra, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
  web: {repo: demo/web, build: {dockerfile: Dockerfile}}
limits: {ttl: 2m, expiry_interval: 30s, stagings: 3}
";

/// The instance settings of instance `{instance}`: reached at [`BASE`], two
/// pre-registered clients, the control repository [`CONTROL_REPO`] whose
/// file [`CONTROL_PATH`] the GitHub double serves the config as.
pub const SETTINGS: &str = r#"
version: 1
cloud: {adapter: local, local: {instance: {instance}, data: /nonexistent}}
public_url: "http://sandcastle.test:8080/"
github: {url: "http://127.0.0.1:1"}
clients:
  - {id: demo-client, name: "Demo <client> & co", redirect_uris: ["http://client.test/callback?app=1", "http://client.test/other"]}
  - {id: other-client, name: Other client, redirect_uris: ["http://client.test/callback?app=1"]}
control: {repo: demo/control, path: sandcastle.yaml}
"#;

/// The control repository of [`SETTINGS`] and the path of its config file.
pub const CONTROL_REPO: &str = "demo/control";
/// The registry the [`FakeRegistry`] answers as.
pub const REGISTRY: &str = "registry.test:5000";

pub fn sha(seed: &str) -> String {
    let hex = hex(seed.as_bytes());
    format!("{hex:0<40}")[..40].into()
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, b| {
        write!(hex, "{b:02x}").unwrap();
        hex
    })
}
