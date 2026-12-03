//! End-to-end tests on the local adapter: each starts its own instance with
//! `scripts/stack-up.sh` under a key of its own (so they run in parallel with
//! each other and with a stack up), talks MCP to it, and removes it with
//! `scripts/stack-down.sh`, also when it fails.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use reqwest::blocking::Client;
use serde_json::{Value, json};

const REPO: &str = "sandcastle-fixtures/hello";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(900))
        .build()
        .unwrap()
}

/// GET `url` with a short timeout; the body when it answers 200.
fn answer(url: &str) -> Option<String> {
    let client = Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let response = client.get(url).send().ok()?;
    response
        .status()
        .is_success()
        .then(|| response.text().unwrap())
}

/// Containers carrying an instance's key (and, if given, a staging's name).
fn containers(key: &str, name: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "ps".to_string(),
        "-a".into(),
        "--format".into(),
        "{{.Names}}".into(),
        "--filter".into(),
        format!("label=sandcastle-instance={key}"),
    ];
    if let Some(name) = name {
        args.extend(["--filter".into(), format!("label=sandcastle={name}")]);
    }
    let out = Command::new("docker").args(&args).output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

/// A local instance started by `stack-up.sh`, removed by `stack-down.sh` on drop.
struct Stack {
    key: String,
    out: BTreeMap<String, String>,
}

impl Stack {
    /// A stack whose EPIC_ID is `t<pid>-<test>`.
    fn up(test: &str) -> Stack {
        let key = format!("t{}-{test}", std::process::id());
        let mut stack = Stack {
            key,
            out: BTreeMap::new(),
        };
        stack.out = stack.script("stack-up.sh");
        stack
    }

    /// Runs a script with only PATH, HOME, SHELL, TMPDIR, DOCKER_HOST, EPIC_ID
    /// and EPIC_ROOT set; parses its `KEY=value` lines.
    fn run(&self, script: &str) -> std::process::Output {
        let root = root();
        let mut command = Command::new(root.join("scripts").join(script));
        command
            .current_dir(&root)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", std::env::var("HOME").unwrap())
            .env("SHELL", std::env::var("SHELL").unwrap_or("/bin/sh".into()))
            .env("TMPDIR", std::env::temp_dir())
            .env("EPIC_ID", &self.key)
            .env("EPIC_ROOT", &root);
        if let Ok(host) = std::env::var("DOCKER_HOST") {
            command.env("DOCKER_HOST", host);
        }
        command.output().unwrap()
    }

    fn script(&self, script: &str) -> BTreeMap<String, String> {
        let output = self.run(script);
        assert!(
            output.status.success(),
            "{script} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn get(&self, key: &str) -> &str {
        &self.out[key]
    }

    /// The instance key the stack derived from its EPIC_ID.
    fn instance(&self) -> &str {
        self.get("SANDCASTLE_INSTANCE")
    }

    fn data_dir(&self) -> PathBuf {
        PathBuf::from(self.get("SANDCASTLE_DATA_DIR"))
    }

    fn post_mcp(&self, token: Option<&str>, body: &Value) -> reqwest::blocking::Response {
        let mut request = client()
            .post(self.get("SANDCASTLE_MCP_URL"))
            .header("Accept", "application/json, text/event-stream")
            .json(body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request.send().unwrap()
    }

    /// Calls an MCP tool; its structured result.
    fn call(&self, tool: &str, arguments: Value) -> Value {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        });
        let response = self.post_mcp(Some(self.get("SANDCASTLE_TOKEN")), &body);
        assert_eq!(response.status(), 200);
        let reply: Value = response.json().unwrap();
        let result = &reply["result"];
        assert!(
            result.is_object() && result["isError"] != json!(true),
            "{tool} failed: {reply}"
        );
        result["structuredContent"].clone()
    }

    fn create(&self, name: &str, overrides: &[&str]) -> u64 {
        let handle = self.call(
            "create_staging",
            json!({ "name": name, "overrides": overrides }),
        );
        assert_eq!(handle["name"], name);
        handle["seq"].as_u64().unwrap()
    }

    fn wait(&self, name: &str, seq: u64, timeout: u64) -> Value {
        self.call(
            "wait_staging",
            json!({ "name": name, "seq": seq, "timeout": timeout }),
        )
    }

    fn sha(&self, git_ref: &str) -> String {
        let url = format!(
            "{}/repos/{REPO}/commits/{git_ref}",
            self.get("SANDCASTLE_GITHUB_URL")
        );
        let body: Value = client().get(url).send().unwrap().json().unwrap();
        body["sha"].as_str().unwrap().to_string()
    }

    /// Waits for `ready` and checks the URL answers the composition's SHA.
    fn ready(&self, name: &str, seq: u64) -> Value {
        let block = self.wait(name, seq, 600);
        assert_eq!(block["status"], "ready", "{block:#}");
        assert_eq!(block["seq"], seq);
        let sha = block["composition"]["hello"]["sha"].as_str().unwrap();
        let url = block["urls"]["hello"].as_str().unwrap();
        assert_eq!(answer(url).as_deref(), Some(sha), "{url}");
        block
    }

    /// Destroys a staging and checks that nothing of it is left.
    fn destroy(&self, name: &str, url: &str) {
        let handle = self.call("destroy_staging", json!({ "name": name }));
        let seq = handle["seq"].as_u64().unwrap();
        let block = self.wait(name, seq, 600);
        assert_eq!(block["status"], "destroyed", "{block:#}");
        assert_eq!(
            self.call("get_staging", json!({ "name": name }))["status"],
            "destroyed"
        );
        assert_eq!(answer(url), None);
        assert!(containers(self.instance(), Some(name)).is_empty());
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        // No assertion here: a panic while unwinding would abort the run.
        let down = self.run("stack-down.sh");
        if !down.status.success() {
            eprintln!(
                "stack-down.sh failed: {}",
                String::from_utf8_lossy(&down.stderr)
            );
        }
    }
}

#[test]
fn create_survives_a_serve_restart_and_destroy_removes_it() {
    let mut stack = Stack::up("one");
    let main = stack.sha("main");
    let seq = stack.create("demo", &[]);
    let early = stack.wait("demo", seq, 1);
    assert_eq!(early["status"], "converging");
    assert_eq!(early["seq"], seq);

    let pid = std::fs::read_to_string(stack.data_dir().join("serve.pid")).unwrap();
    let killed = Command::new("kill")
        .args(["-KILL", pid.trim()])
        .status()
        .unwrap();
    assert!(killed.success());
    stack.out = stack.script("stack-up.sh");

    let block = stack.ready("demo", seq);
    assert_eq!(stack.call("get_staging", json!({ "name": "demo" })), block);
    assert_eq!(block["schema"], "sandcastle-result/v1");
    assert_eq!(block["name"], "demo");
    assert_eq!(
        block["composition"]["hello"],
        json!({ "requested": "main", "sha": main })
    );
    assert_eq!(block["error"], Value::Null);
    for later in ["basis", "digest", "builds", "approval", "expires_at"] {
        assert_eq!(block.get(later), Some(&Value::Null), "{later}");
    }
    for phase in ["resolve", "build", "apply", "probe"] {
        assert!(block["phases"][phase].is_number(), "{phase}: {block:#}");
    }
    assert_eq!(block["phases"].get("migrate"), Some(&Value::Null));
    stack.destroy("demo", block["urls"]["hello"].as_str().unwrap());
}

#[test]
fn stagings_side_by_side_by_branch_and_by_sha() {
    let stack = Stack::up("two");
    let feature = stack.sha("feature");
    assert_ne!(feature, stack.sha("main"));
    let alt = stack.create("alt", &["hello=feature"]);
    let pinned = stack.create("pinned", &[&format!("hello={feature}")]);
    let alt = stack.ready("alt", alt);
    let pinned = stack.ready("pinned", pinned);
    assert_eq!(
        alt["composition"]["hello"],
        json!({ "requested": "feature", "sha": feature })
    );
    assert_eq!(
        pinned["composition"]["hello"],
        json!({ "requested": feature, "sha": feature })
    );
    assert_ne!(alt["urls"]["hello"], pinned["urls"]["hello"]);
    assert_eq!(
        answer(alt["urls"]["hello"].as_str().unwrap()),
        Some(feature)
    );
}

#[test]
fn a_broken_build_fails_with_an_excerpt() {
    let stack = Stack::up("three");
    let seq = stack.create("broken", &["hello=broken-build"]);
    let block = stack.wait("broken", seq, 600);
    assert_eq!(block["status"], "failed", "{block:#}");
    let error = &block["error"];
    assert_eq!(error["step"], "build");
    assert!(!error["message"].as_str().unwrap().is_empty());
    assert_eq!(error.get("links"), Some(&Value::Null));
    assert!(
        error["excerpt"]
            .as_str()
            .unwrap()
            .contains("fails on purpose"),
        "{error:#}"
    );
}

#[test]
fn mcp_refuses_calls_without_a_valid_token() {
    let stack = Stack::up("four");
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    assert_eq!(stack.post_mcp(None, &list).status(), 401);
    assert_eq!(stack.post_mcp(Some("wrong"), &list).status(), 401);
    assert_eq!(
        stack
            .post_mcp(Some(stack.get("SANDCASTLE_TOKEN")), &list)
            .status(),
        200
    );
}

#[test]
fn stack_scripts_are_idempotent_and_isolated() {
    let first = Stack::up("five");
    let health = format!("{}/v1/health", first.get("SANDCASTLE_REST_URL"));
    assert!(answer(&health).is_some());
    assert!(first.get("SANDCASTLE_MCP_URL").ends_with("/mcp"));
    let again = first.script("stack-up.sh");
    assert_eq!(again, first.out);
    assert!(answer(&health).is_some());

    let other = Stack::up("five-other");
    let mine = first.create("demo", &[]);
    let theirs = other.create("demo", &[]);
    let mine = first.ready("demo", mine);
    let theirs = other.ready("demo", theirs);
    let my_url = mine["urls"]["hello"].as_str().unwrap().to_string();
    let their_url = theirs["urls"]["hello"].as_str().unwrap().to_string();
    assert_ne!(my_url, their_url);

    let data_dir = first.data_dir();
    let down = first.script("stack-down.sh");
    drop(down);
    assert_eq!(answer(&health), None);
    assert_eq!(answer(&my_url), None);
    assert!(containers(first.instance(), None).is_empty());
    assert!(!data_dir.exists());
    let ps = Command::new("ps").args(["-eo", "args"]).output().unwrap();
    let marker = format!("--data-dir {} ", data_dir.display());
    assert!(!String::from_utf8_lossy(&ps.stdout).contains(&marker));
    let sha = theirs["composition"]["hello"]["sha"].as_str().unwrap();
    assert_eq!(answer(&their_url).as_deref(), Some(sha));
}

#[test]
fn distinct_epic_ids_share_no_data_dir_and_no_container_name() {
    // `k_x` and `k-x` both reduce to `k-x` by character alone.
    let odd = Stack::up("k_x");
    let plain = Stack::up("k-x");
    let short = Stack::up("k");
    assert_ne!(odd.instance(), plain.instance());
    assert_ne!(odd.data_dir(), plain.data_dir());
    assert_ne!(
        odd.get("SANDCASTLE_MCP_URL"),
        plain.get("SANDCASTLE_MCP_URL")
    );

    // Instance `…-k-x` with `demo` and instance `…-k` with `x-demo` once gave
    // the same container name.
    let one = plain.create("demo", &[]);
    let two = short.create("x-demo", &[]);
    let one = plain.ready("demo", one);
    let two = short.ready("x-demo", two);

    let health = format!("{}/v1/health", plain.get("SANDCASTLE_REST_URL"));
    let odd_health = format!("{}/v1/health", odd.get("SANDCASTLE_REST_URL"));
    drop(odd);
    assert_eq!(answer(&odd_health), None);
    assert!(answer(&health).is_some());
    for block in [&one, &two] {
        let sha = block["composition"]["hello"]["sha"].as_str().unwrap();
        let url = block["urls"]["hello"].as_str().unwrap();
        assert_eq!(answer(url).as_deref(), Some(sha), "{url}");
    }
}
