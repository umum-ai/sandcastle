//! End-to-end tests on the local adapter: each starts its own instance with
//! `scripts/stack-up.sh` under a key of its own (so they run in parallel with
//! each other and with a stack up), talks MCP to it, and removes it with
//! `scripts/stack-down.sh`, also when it fails.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use reqwest::blocking::Client;
use serde_json::{Value, json};

const REPO: &str = "sandcastle-fixtures/hello";
const WORLD: &str = "sandcastle-fixtures/world";
const INFRA: &str = "sandcastle-fixtures/infra";
const PAGE: &str = "sandcastle-fixtures/page";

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

/// The commit an image service's URL answers with: the first line of its
/// answer (`hello` lists its migrations after it from milestone 9).
fn commit_at(url: &str) -> Option<String> {
    answer(url).map(|body| body.lines().next().unwrap_or_default().to_string())
}

/// The line of a `page` fixture naming the ref it was built from.
fn ref_line(git_ref: &str) -> String {
    format!("<h1>Built from the ref {git_ref}</h1>")
}

/// The page the assets service serves at `url`, whole: its HTML and the
/// stylesheet it links.
fn page(url: &str) -> String {
    let html = answer(url).unwrap_or_else(|| panic!("{url} serves no page"));
    let css = answer(&format!("{url}page.css"));
    assert!(
        css.is_some_and(|css| css.contains("body {")),
        "{url}page.css"
    );
    html
}

/// Containers carrying an instance's key (and, if given, a staging's name),
/// but for the stand's own registry (`registry_container`).
fn containers(key: &str, name: Option<&str>) -> Vec<String> {
    let registry = registry_container(key);
    stand_containers(key, name)
        .into_iter()
        .filter(|container| *container != registry)
        .collect()
}

/// The name of the stand's registry container.
fn registry_container(key: &str) -> String {
    format!("sandcastle-registry-{key}")
}

/// Volumes carrying an instance's key and a staging's name.
fn volumes(key: &str, name: &str) -> Vec<String> {
    let out = Command::new("docker")
        .args(["volume", "ls", "--format", "{{.Name}}", "--filter"])
        .arg(format!("label=sandcastle-instance={key}"))
        .arg("--filter")
        .arg(format!("label=sandcastle={name}"))
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

/// Containers carrying an instance's key (and, if given, a staging's name).
fn stand_containers(key: &str, name: Option<&str>) -> Vec<String> {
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
    /// Variables every script of the stack gets (`SANDCASTLE_RECONCILE_EVERY`,
    /// `SANDCASTLE_EXPIRY_RETRY`, `SANDCASTLE_TTL`, `SANDCASTLE_BIN`).
    vars: BTreeMap<String, String>,
}

impl Stack {
    /// A stack whose EPIC_ID is `t<pid>-<test>`.
    fn up(test: &str) -> Stack {
        Stack::up_vars(test, &[])
    }

    /// A stack whose `serve` runs a reconciler pass every `tick` seconds.
    fn up_with(test: &str, tick: Option<u64>) -> Stack {
        let tick = tick.map(|tick| tick.to_string());
        let vars: Vec<_> = tick
            .iter()
            .map(|tick| ("SANDCASTLE_RECONCILE_EVERY", tick.as_str()))
            .collect();
        Stack::up_vars(test, &vars)
    }

    /// A stack whose scripts get `vars`.
    fn up_vars(test: &str, vars: &[(&str, &str)]) -> Stack {
        let key = format!("t{}-{test}", std::process::id());
        let mut stack = Stack {
            key,
            out: BTreeMap::new(),
            vars: vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        stack.out = stack.script("stack-up.sh");
        stack
    }

    /// Runs a script with only PATH, HOME, SHELL, TMPDIR, DOCKER_HOST, EPIC_ID,
    /// EPIC_ROOT and the stack's variables set; parses its `KEY=value` lines.
    fn run(&self, script: &str) -> std::process::Output {
        self.run_args(script, &[])
    }

    /// `run` with arguments.
    fn run_args(&self, script: &str, args: &[&str]) -> std::process::Output {
        let root = root();
        let mut command = Command::new(root.join("scripts").join(script));
        command
            .args(args)
            .current_dir(&root)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", std::env::var("HOME").unwrap())
            .env("SHELL", std::env::var("SHELL").unwrap_or("/bin/sh".into()))
            .env("TMPDIR", std::env::temp_dir())
            .env("EPIC_ID", &self.key)
            .env("EPIC_ROOT", &root);
        command.envs(&self.vars);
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

    /// Calls an MCP tool; the whole JSON-RPC reply.
    fn rpc(&self, tool: &str, arguments: Value) -> Value {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        });
        let response = self.post_mcp(Some(self.get("SANDCASTLE_TOKEN")), &body);
        assert_eq!(response.status(), 200);
        response.json().unwrap()
    }

    /// Calls an MCP tool that must refuse: a tool result with `isError:
    /// true` (never a JSON-RPC error); its message.
    fn call_err(&self, tool: &str, arguments: Value) -> String {
        let reply = self.rpc(tool, arguments);
        assert_eq!(reply["error"], Value::Null, "{tool}: {reply}");
        assert_eq!(
            reply["result"]["isError"], true,
            "{tool} did not fail: {reply}"
        );
        let message = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(!message.is_empty(), "{reply}");
        message
    }

    /// Calls an MCP tool; its structured result.
    fn call(&self, tool: &str, arguments: Value) -> Value {
        let reply = self.rpc(tool, arguments);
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

    /// The whole reply of wait_staging: `{result, step, superseded_by}`.
    fn wait_reply(&self, name: &str, seq: u64, timeout: u64) -> Value {
        self.call(
            "wait_staging",
            json!({ "name": name, "seq": seq, "timeout": timeout }),
        )
    }

    /// The result block wait_staging returns.
    fn wait(&self, name: &str, seq: u64, timeout: u64) -> Value {
        self.wait_reply(name, seq, timeout)["result"].clone()
    }

    /// The whole reply of get_staging.
    fn reply(&self, name: &str) -> Value {
        self.call("get_staging", json!({ "name": name }))
    }

    /// The result block get_staging returns.
    fn staging(&self, name: &str) -> Value {
        self.reply(name)["result"].clone()
    }

    fn list(&self) -> Value {
        self.call("list_stagings", json!({}))["stagings"].clone()
    }

    /// Polls get_staging until the staging's run is inside a step.
    fn in_step(&self, name: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let reply = self.reply(name);
            if reply["step"].is_string() {
                return reply;
            }
            assert!(
                Instant::now() < deadline,
                "{name} never ran a step: {reply:#}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The request ids of the instance's receipts.
    fn receipts(&self) -> Vec<String> {
        let dir = self.data_dir().join("store/receipts");
        let mut ids: Vec<String> = match std::fs::read_dir(dir) {
            Ok(entries) => entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| !name.contains('.'))
                .collect(),
            Err(_) => Vec::new(),
        };
        ids.sort();
        ids
    }

    /// Polls a receipt until it reaches `state`; the receipt.
    fn receipt(&self, id: &str, state: &str) -> Value {
        let path = self.data_dir().join("store/receipts").join(id);
        let deadline = Instant::now() + Duration::from_secs(600);
        loop {
            let receipt: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            if receipt["state"] == state {
                return receipt;
            }
            assert!(
                Instant::now() < deadline,
                "{id} never became {state}: {receipt:#}"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Runs git on the fake GitHub's repository of the fixture `hello`.
    fn git(&self, args: &[&str]) {
        self.git_in(REPO, args);
    }

    /// Runs git on the fake GitHub's repository `repo`.
    fn git_in(&self, repo: &str, args: &[&str]) {
        let git_dir = self.data_dir().join("github").join(repo).join(".git");
        let status = Command::new("git")
            .arg(format!("--git-dir={}", git_dir.display()))
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn sha(&self, git_ref: &str) -> String {
        self.sha_in(REPO, git_ref)
    }

    fn sha_in(&self, repo: &str, git_ref: &str) -> String {
        let url = format!(
            "{}/repos/{repo}/commits/{git_ref}",
            self.get("SANDCASTLE_GITHUB_URL")
        );
        let body: Value = client().get(url).send().unwrap().json().unwrap();
        body["sha"].as_str().unwrap().to_string()
    }

    /// Waits for `ready` and checks that each image service's URL answers
    /// its SHA in the composition, and the assets service `page` its page
    /// whole (naming the requested ref, when that is a branch).
    fn ready(&self, name: &str, seq: u64) -> Value {
        let block = self.wait(name, seq, 600);
        assert_eq!(block["status"], "ready", "{block:#}");
        assert_eq!(block["seq"], seq);
        let composition = block["composition"].as_object().unwrap();
        assert_eq!(block["urls"].as_object().unwrap().len(), composition.len());
        for (service, pin) in composition {
            let url = block["urls"][service].as_str().unwrap();
            if service == "page" {
                let requested = pin["requested"].as_str().unwrap();
                let page = page(url);
                assert!(page.contains("Built from the ref "), "{url}: {page}");
                let branch = requested.len() != 40;
                assert!(!branch || page.contains(&ref_line(requested)), "{page}");
                continue;
            }
            let sha = pin["sha"].as_str().unwrap();
            assert_eq!(commit_at(url).as_deref(), Some(sha), "{service}: {url}");
        }
        block
    }

    /// Destroys a staging and checks that nothing of it is left.
    fn destroy(&self, name: &str, url: &str) {
        self.destroyed(name);
        assert_eq!(answer(url), None);
    }

    /// Destroys a staging, waits for `destroyed` and checks that nothing of
    /// it is left; the result block.
    fn destroyed(&self, name: &str) -> Value {
        let handle = self.call("destroy_staging", json!({ "name": name }));
        let seq = handle["seq"].as_u64().unwrap();
        let block = self.wait(name, seq, 600);
        assert_eq!(block["status"], "destroyed", "{block:#}");
        assert_eq!(self.staging(name)["status"], "destroyed");
        self.nothing_left(name);
        block
    }

    /// Nothing of a destroyed staging remains: no labelled container or
    /// volume, no state, no working directory, no bundle, no event or log;
    /// its journal says `destroyed`.
    fn nothing_left(&self, name: &str) {
        assert!(containers(self.instance(), Some(name)).is_empty());
        assert!(volumes(self.instance(), name).is_empty());
        for kind in ["events", "logs"] {
            let dir = self.data_dir().join("store").join(kind).join(name);
            let left: Vec<_> = std::fs::read_dir(&dir)
                .map(|entries| entries.map(|e| e.unwrap().file_name()).collect())
                .unwrap_or_default();
            assert!(left.is_empty(), "{kind} of {name} left: {left:?}");
        }
        let data = self.data_dir();
        assert!(!data.join("state").join(name).exists(), "state of {name}");
        assert!(!data.join("work").join(name).exists(), "work dir of {name}");
        let bundles = data.join("store/bundles").join(name);
        assert!(!bundles.exists(), "bundle files of {name} in {bundles:?}");
        let renamed = data.join("store/bundles").join(format!("{name}.deleting"));
        assert!(!renamed.exists(), "bundle files of {name} in {renamed:?}");
        let journal: Value =
            serde_json::from_slice(&std::fs::read(data.join("store/journal").join(name)).unwrap())
                .unwrap();
        assert_eq!(journal["observed"]["status"], "destroyed");
        assert_eq!(journal["bundles"], Value::Null, "{journal:#}");
    }

    /// The bundle keys of staging `name` in the store.
    fn bundles(&self, name: &str) -> Vec<String> {
        let dir = self.data_dir().join("store/bundles").join(name);
        let mut keys: Vec<String> = match std::fs::read_dir(dir) {
            Ok(entries) => entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| !name.contains('.'))
                .collect(),
            Err(_) => Vec::new(),
        };
        keys.sort();
        keys
    }

    /// The build logs (of any key) whose text holds `needle`.
    fn build_logs_with(&self, needle: &str) -> Vec<String> {
        let mut logs: Vec<String> = std::fs::read_dir(self.data_dir().join("logs"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("build-")
            })
            .filter(|path| {
                std::fs::read_to_string(path)
                    .unwrap_or_default()
                    .contains(needle)
            })
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        logs.sort();
        logs
    }

    /// The build logs of build key `key`.
    fn build_logs(&self, key: &str) -> Vec<String> {
        let prefix = format!("build-{key}-");
        let mut logs: Vec<String> = std::fs::read_dir(self.data_dir().join("logs"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&prefix)
            })
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        logs.sort();
        logs
    }

    /// The text of every converge log of staging `name`.
    fn converge_logs(&self, name: &str) -> String {
        let prefix = format!("converge-{name}-");
        let mut text = String::new();
        for entry in std::fs::read_dir(self.data_dir().join("logs")).unwrap() {
            let path = entry.unwrap().path();
            if path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&prefix)
            {
                text.push_str(&std::fs::read_to_string(path).unwrap_or_default());
            }
        }
        text
    }

    /// The journal of staging `name` as stored.
    fn journal(&self, name: &str) -> Value {
        let path = self.data_dir().join("store/journal").join(name);
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }
}

/// The build key a build log's name carries (`build-<key>-<attempt>.log`).
fn key_of(log: &str) -> String {
    let file = Path::new(log).file_name().unwrap().to_string_lossy();
    file["build-".len().."build-".len() + 64].to_string()
}

/// Checks a service's entry in `builds`: `built` with its own build log
/// holding the buildx output (the only build log of its key), or `reused`
/// without a log. Its build key, when built.
fn check_build(stack: &Stack, block: &Value, service: &str, status: &str) -> Option<String> {
    let entry = &block["builds"][service];
    assert_eq!(entry["status"], status, "{service}: {block:#}");
    assert!(
        entry["digest"].as_str().unwrap().starts_with("sha256:"),
        "{block:#}"
    );
    if status == "reused" {
        assert_eq!(entry["log"], Value::Null, "{block:#}");
        return None;
    }
    let log = entry["log"].as_str().unwrap();
    let key = key_of(log);
    assert_eq!(stack.build_logs(&key), [log], "{service}");
    let text = std::fs::read_to_string(log).unwrap();
    assert!(
        text.contains("naming to") || text.contains("DONE"),
        "{text}"
    );
    Some(key)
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
    assert_eq!(stack.staging("demo"), block);
    assert_eq!(block["schema"], "sandcastle-result/v1");
    assert_eq!(block["name"], "demo");
    assert_eq!(
        block["composition"]["hello"],
        json!({ "requested": "main", "sha": main })
    );
    assert_eq!(block["error"], Value::Null);
    for service in ["hello", "world"] {
        check_build(&stack, &block, service, "built");
    }
    for later in ["basis", "digest", "approval"] {
        assert_eq!(block.get(later), Some(&Value::Null), "{later}");
    }
    assert!(
        expires(&block) > Utc::now() + TimeDelta::hours(71),
        "{block:#}"
    );
    for phase in ["resolve", "build", "apply", "migrate", "probe"] {
        assert!(block["phases"][phase].is_number(), "{phase}: {block:#}");
    }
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
        commit_at(alt["urls"]["hello"].as_str().unwrap()),
        Some(feature)
    );
}

#[test]
fn a_broken_build_fails_with_an_excerpt() {
    let stack = Stack::up("three");
    let seq = stack.create("broken", &["hello=broken-build"]);
    let block = stack.wait("broken", seq, 600);
    assert_eq!(block["status"], "failed", "{block:#}");
    let error = &check_failure(&stack, "broken", seq, "build");
    assert!(!error["message"].as_str().unwrap().is_empty());
    assert!(
        error["excerpt"]
            .as_str()
            .unwrap()
            .contains("fails on purpose"),
        "{error:#}"
    );

    // No hit, only a failed attempt: the next create builds the key again,
    // under a log of its own. The message names no local path.
    let message = error["message"].as_str().unwrap();
    let data = stack.data_dir().to_string_lossy().into_owned();
    assert!(!message.contains(&data), "{message}");
    let logs = stack.build_logs_with("fails on purpose");
    assert_eq!(logs.len(), 1, "{logs:?}");
    let key = key_of(&logs[0]);
    assert_eq!(stack.build_logs(&key), logs);
    let index = stack.data_dir().join("store/builds").join(&key);
    let failed = |index: &std::path::Path| {
        let entry: Value = serde_json::from_slice(&std::fs::read(index).unwrap()).unwrap();
        assert!(entry.get("failed").is_some(), "{entry:#}");
    };
    failed(&index);
    let again = stack.create("broken", &["hello=broken-build"]);
    let block = stack.wait("broken", again, 600);
    assert_eq!(block["status"], "failed", "{block:#}");
    assert_eq!(block["error"]["step"], "build");
    assert_eq!(stack.build_logs(&key).len(), 2);
    failed(&index);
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
    assert_eq!(commit_at(&their_url).as_deref(), Some(sha));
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
        assert_eq!(commit_at(url).as_deref(), Some(sha), "{url}");
    }
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

/// Pushes a one-layer OCI artifact holding `content` to `repo` of the
/// registry at `url`, by digest (untagged); its manifest's digest.
fn push_artifact(url: &str, repo: &str, content: &[u8]) -> String {
    let client = client();
    let base = reqwest::Url::parse(url).unwrap();
    for blob in [content, b"{}".as_slice()] {
        let started = client
            .post(base.join(&format!("/v2/{repo}/blobs/uploads/")).unwrap())
            .send()
            .unwrap();
        assert_eq!(started.status(), 202);
        let location = started.headers()["location"].to_str().unwrap();
        let mut upload = base.join(location).unwrap();
        upload
            .query_pairs_mut()
            .append_pair("digest", &sha256(blob));
        let put = client
            .put(upload)
            .header("content-type", "application/octet-stream")
            .body(blob.to_vec())
            .send()
            .unwrap();
        assert_eq!(put.status(), 201);
    }
    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "artifactType": "application/vnd.sandcastle.test",
        "config": { "mediaType": "application/vnd.oci.empty.v1+json",
                    "digest": sha256(b"{}"), "size": 2 },
        "layers": [{ "mediaType": "application/vnd.oci.image.layer.v1.tar",
                     "digest": sha256(content), "size": content.len() }],
    })
    .to_string();
    let digest = sha256(manifest.as_bytes());
    let put = client
        .put(
            base.join(&format!("/v2/{repo}/manifests/{digest}"))
                .unwrap(),
        )
        .header("content-type", "application/vnd.oci.image.manifest.v1+json")
        .body(manifest)
        .send()
        .unwrap();
    assert_eq!(put.status(), 201);
    digest
}

/// The HTTP status of a GET of manifest `digest` of `repo` at `url`.
fn manifest_status(url: &str, repo: &str, digest: &str) -> u16 {
    client()
        .get(format!("{url}/v2/{repo}/manifests/{digest}"))
        .header("accept", "application/vnd.oci.image.manifest.v1+json")
        .send()
        .unwrap()
        .status()
        .as_u16()
}

fn docker_ok(args: &[&str]) -> bool {
    Command::new("docker")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn each_stand_runs_a_registry_of_its_own() {
    let first = Stack::up("reg");
    let other = Stack::up("reg-other");
    let url = first.get("SANDCASTLE_REGISTRY_URL").to_string();
    let other_url = other.get("SANDCASTLE_REGISTRY_URL").to_string();
    assert_ne!(url, other_url);
    assert_eq!(answer(&format!("{url}/v2/")).as_deref(), Some("{}"));
    let addr = std::fs::read_to_string(first.data_dir().join("registry.addr")).unwrap();
    assert_eq!(format!("http://{}", addr.trim()), url);

    // The instance's key, never a staging's name.
    let name = registry_container(first.instance());
    let labels = Command::new("docker")
        .args(["inspect", "-f", "{{json .Config.Labels}}", &name])
        .output()
        .unwrap();
    let labels: Value = serde_json::from_slice(&labels.stdout).unwrap();
    assert_eq!(labels["sandcastle-instance"], first.instance());
    assert_eq!(labels.get("sandcastle"), None);
    assert!(stand_containers(first.instance(), None).contains(&name));

    // Listed though untagged; in no other stand.
    let list = |stack: &Stack| {
        let out = stack.run_args("registry.sh", &["list"]);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let digest = push_artifact(&url, "assets/page", b"a page");
    assert_eq!(list(&first), format!("assets/page@{digest}\n"));
    assert_eq!(list(&other), "");
    assert_eq!(manifest_status(&other_url, "assets/page", &digest), 404);

    // Another start keeps the registry, its address and what it holds.
    assert_eq!(first.script("stack-up.sh"), first.out);
    assert_eq!(list(&first), format!("assets/page@{digest}\n"));
    assert_eq!(manifest_status(&url, "assets/page", &digest), 200);

    // Deleted by digest: no longer listed nor pulled.
    let delete = |digest: &str| first.run_args("registry.sh", &["delete", digest]);
    let deleted = delete(&digest);
    assert!(deleted.status.success(), "{deleted:?}");
    assert_eq!(
        String::from_utf8_lossy(&deleted.stdout),
        format!("assets/page@{digest}\n")
    );
    assert_eq!(list(&first), "");
    assert_eq!(manifest_status(&url, "assets/page", &digest), 404);
    assert!(!delete(&digest).status.success());

    // stack-down removes the registry and its storage, not the other's.
    let digest = push_artifact(&url, "assets/page", b"another page");
    let theirs = push_artifact(&other_url, "assets/page", b"their page");
    first.script("stack-down.sh");
    assert!(!docker_ok(&["inspect", &name]));
    assert!(!docker_ok(&["volume", "inspect", &name]));
    assert_eq!(answer(&format!("{url}/v2/")), None);
    assert_eq!(manifest_status(&other_url, "assets/page", &theirs), 200);
    assert_ne!(digest, theirs);
}

#[test]
fn a_registry_volume_of_another_owner_is_never_adopted() {
    let stack = Stack {
        key: format!("t{}-reg-foreign", std::process::id()),
        out: BTreeMap::new(),
        vars: BTreeMap::new(),
    };
    let name = registry_container(&stack.key);
    let label = "sandcastle-instance=someone-else";
    assert!(docker_ok(&["volume", "create", "--label", label, &name]));
    let up = stack.run("stack-up.sh");
    let adopted = docker_ok(&["container", "inspect", &name]);
    drop(stack);
    // stack-down leaves what is not its own; the test removes it.
    let survived = docker_ok(&["volume", "inspect", &name]);
    docker_ok(&["volume", "rm", &name]);
    assert!(!up.status.success(), "{up:?}");
    assert!(String::from_utf8_lossy(&up.stderr).contains("not labelled"));
    assert!(!adopted);
    assert!(survived);
}

/// Criteria 18–21: on an image-only stand, the unmodified milestone-7 build
/// creates stagings; this build updates one (applying the milestone-7 stack,
/// which declares no `assets`) and destroys another left untouched.
#[test]
fn stagings_of_the_milestone_7_build_are_updated_and_destroyed_by_this_build() {
    let bin = earlier_binary("build-milestone-7.sh");
    let mut stack = Stack::up_vars(
        "image-only",
        &[("SANDCASTLE_ASSETS", "none"), ("SANDCASTLE_BIN", &bin)],
    );
    let config = std::fs::read_to_string(stack.data_dir().join("config.yaml")).unwrap();
    let services: Vec<&str> = config
        .lines()
        .skip_while(|line| *line != "services:")
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .map(|line| line.trim_start().split(':').next().unwrap())
        .collect();
    assert_eq!(services, ["hello", "world"], "{config}");

    // `main` of infra is the milestone-7 stack.
    let tree = |git_ref: &str| {
        let url = format!(
            "{}/repos/{INFRA}/commits/{git_ref}",
            stack.get("SANDCASTLE_GITHUB_URL")
        );
        let body: Value = client().get(url).send().unwrap().json().unwrap();
        body["commit"]["tree"]["sha"].as_str().unwrap().to_string()
    };
    assert_eq!(tree("main"), tree("milestone-7"));

    let seq = stack.create("demo", &[]);
    let first = stack.ready("demo", seq);
    let seq = stack.create("kept", &[]);
    stack.ready("kept", seq);

    // This build's serve on the same data and instance key.
    stack.vars.remove("SANDCASTLE_BIN");
    stack.restart_serve();
    let seq = stack.create("demo", &["hello=feature"]);
    let block = stack.ready("demo", seq);
    check_build(&stack, &block, "hello", "built");
    check_build(&stack, &block, "world", "reused");
    assert_eq!(
        block["builds"]["world"]["digest"],
        first["builds"]["world"]["digest"]
    );
    assert_eq!(block["builds"].get("page"), None, "{block:#}");
    // The stack it applied declares no `assets`, and none was passed.
    let journal = stack.journal("demo");
    let bundle = journal["bundles"]["last_good"].as_str().unwrap();
    let path = stack.data_dir().join("store/bundles/demo").join(bundle);
    let (entries, meta) = bundle_contents(&path);
    assert!(
        !entries.iter().any(|entry| entry.starts_with("svc/page")),
        "{entries:?}"
    );
    assert_eq!(meta.get("assets"), None, "{meta:#}");
    assert_eq!(meta["tfvars"].get("assets"), None, "{meta:#}");
    let stack_file = Command::new("tar")
        .arg("-xzOf")
        .arg(&path)
        .arg("stack/main.tf")
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&stack_file.stdout).contains("variable \"assets\""));

    stack.destroyed("kept");
    assert_eq!(stack.staging("kept")["status"], "destroyed");
    stack.destroyed("demo");
    assert!(containers(stack.instance(), None).is_empty());
}

/// Every receipt field of milestone 2, and those of later milestones null.
fn check_receipt(receipt: &Value, op: &str, name: &str, seq: u64) {
    assert_eq!(receipt["actor"], "sandcastle-dev", "{receipt:#}");
    assert_eq!(receipt["surface"], "mcp");
    assert_eq!(receipt["op"], op);
    assert_eq!(receipt["handle"], json!({ "name": name, "seq": seq }));
    assert!(receipt["requested"].is_object(), "{receipt:#}");
    assert!(receipt["issued_at"].as_str().unwrap().ends_with('Z'));
    for later in ["basis", "reply"] {
        assert_eq!(receipt.get(later), Some(&Value::Null), "{later}");
    }
}

#[test]
fn request_ids_make_commands_idempotent() {
    let stack = Stack::up("ids");
    let long = "a".repeat(65);
    for bad in ["", long.as_str(), "Upper", "a.b", "a/b"] {
        for tool in ["create_staging", "destroy_staging"] {
            let error = stack.call_err(tool, json!({ "name": "demo", "request_id": bad }));
            assert!(error.contains("request id"), "{bad:?}: {error}");
        }
    }
    assert!(stack.receipts().is_empty());
    stack.call_err("get_staging", json!({ "name": "demo" }));

    let args = json!({ "name": "demo", "request_id": "create-1" });
    let first = stack.call("create_staging", args.clone());
    // A repeat returns the first handle, also with other arguments.
    let again = stack.call(
        "create_staging",
        json!({ "name": "demo", "request_id": "create-1", "overrides": ["hello=feature"] }),
    );
    assert_eq!(first, again);
    // Also with arguments that fail the checks: the id is settled first.
    let invalid =
        json!({ "name": "Demo", "request_id": "create-1", "overrides": ["old-service=main"] });
    assert_eq!(stack.call("create_staging", invalid), first);
    assert_eq!(first["request_id"], "create-1");
    let seq = first["seq"].as_u64().unwrap();
    assert_eq!(stack.staging("demo")["seq"], seq);
    assert_eq!(stack.receipts(), ["create-1"]);
    let block = stack.ready("demo", seq);
    assert_eq!(stack.call("create_staging", args), first);
    let receipt = stack.receipt("create-1", "done");
    check_receipt(&receipt, "up", "demo", seq);
    assert_eq!(receipt["requested"], json!({}));
    assert_eq!(receipt["superseded_by"], Value::Null);
    assert_eq!(receipt["refusal"], Value::Null);

    // A new command failing the checks with a valid id: one rejected receipt,
    // the journal unchanged, the same refusal for a valid replay.
    let journal = stack.data_dir().join("store/journal/demo");
    let before = std::fs::read(&journal).unwrap();
    let bad = json!({ "name": "demo", "request_id": "bad-1", "overrides": ["old-service=main"] });
    let refused = stack.call_err("create_staging", bad);
    assert!(refused.contains("unknown service"), "{refused}");
    let again = stack.call_err(
        "create_staging",
        json!({ "name": "demo", "request_id": "bad-1" }),
    );
    assert_eq!(again, refused);
    let receipt = stack.receipt("bad-1", "rejected");
    assert_eq!(receipt["actor"], "sandcastle-dev");
    assert_eq!(receipt["requested"], json!({ "old-service": "main" }));
    assert_eq!(std::fs::read(&journal).unwrap(), before);

    // Two overlapping calls with one request id admit once.
    let twin = json!({ "name": "twin", "overrides": ["hello=feature"], "request_id": "twin-1" });
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| stack.call("create_staging", twin.clone()));
        let two = scope.spawn(|| stack.call("create_staging", twin.clone()));
        (one.join().unwrap(), two.join().unwrap())
    });
    assert_eq!(one, two);
    assert_eq!(one["seq"], 1);
    assert_eq!(stack.staging("twin")["seq"], 1);
    let receipt = stack.receipt("twin-1", "done");
    check_receipt(&receipt, "up", "twin", 1);
    assert_eq!(receipt["requested"], json!({ "hello": "feature" }));

    // The same destroy twice: one handle, the seq does not move.
    let destroy = json!({ "name": "demo", "request_id": "destroy-1" });
    let first = stack.call("destroy_staging", destroy.clone());
    let again = stack.call("destroy_staging", destroy.clone());
    assert_eq!(first, again);
    assert_eq!(first["seq"], seq + 1);
    assert_eq!(stack.staging("demo")["seq"], seq + 1);
    assert_eq!(stack.wait("demo", seq + 1, 600)["status"], "destroyed");
    assert_eq!(stack.call("destroy_staging", destroy), first);
    assert_eq!(stack.staging("demo")["seq"], seq + 1);
    check_receipt(&stack.receipt("destroy-1", "done"), "down", "demo", seq + 1);
    assert_eq!(answer(block["urls"]["hello"].as_str().unwrap()), None);

    // Without a request id the server makes one.
    let generated = stack.call("destroy_staging", json!({ "name": "twin" }));
    let id = generated["request_id"].as_str().unwrap();
    assert!(
        !id.is_empty()
            && id.len() <= 64
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'),
        "{id}"
    );
    stack.wait("twin", 2, 600);
    check_receipt(&stack.receipt(id, "done"), "down", "twin", 2);
    let mut expected = vec!["bad-1", "create-1", "destroy-1", "twin-1", id];
    expected.sort();
    assert_eq!(stack.receipts(), expected);
}

#[test]
fn refs_are_pinned_at_admission() {
    let stack = Stack::up("pins");
    let main = stack.sha("main");
    let feature = stack.sha("feature");
    let journal = stack.data_dir().join("store/journal/late");

    let late = json!({ "name": "late", "overrides": ["hello=late"], "request_id": "late-1" });
    let refused = stack.call_err("create_staging", late.clone());
    assert!(refused.contains("late"), "{refused}");
    let unknown = "0123456789abcdef0123456789abcdef01234567";
    let error = stack.call_err(
        "create_staging",
        json!({ "name": "late", "overrides": [format!("hello={unknown}")], "request_id": "sha-1" }),
    );
    assert!(error.contains(unknown), "{error}");
    stack.call_err("get_staging", json!({ "name": "late" }));
    assert!(!journal.exists());
    let receipt = stack.receipt("sha-1", "rejected");
    assert_eq!(receipt["refusal"], error);
    assert_eq!(receipt["actor"], "sandcastle-dev");

    // The branch exists now; the refused request id still gives its refusal.
    stack.git(&["branch", "late", "main"]);
    assert_eq!(stack.sha("late"), main);
    assert_eq!(stack.call_err("create_staging", late), refused);
    // Also with arguments that would fail the checks.
    let invalid =
        json!({ "name": "late", "overrides": ["old-service=main"], "request_id": "late-1" });
    assert_eq!(stack.call_err("create_staging", invalid), refused);
    assert!(!journal.exists());
    assert_eq!(stack.receipt("late-1", "rejected")["refusal"], refused);

    // Pinned at admission: moving the branch right after changes nothing.
    stack.git(&["branch", "moving", "main"]);
    let seq = stack.create("moving", &["hello=moving"]);
    let early = stack.staging("moving");
    assert_eq!(early["seq"], seq);
    assert_eq!(
        early["composition"]["hello"],
        json!({ "requested": "moving", "sha": main })
    );
    assert!(early["phases"]["resolve"].is_number(), "{early:#}");
    stack.git(&["branch", "-f", "moving", &feature]);
    assert_eq!(stack.sha("moving"), feature);
    // An unknown ref leaves an existing staging as it is.
    stack.call_err(
        "create_staging",
        json!({ "name": "moving", "overrides": ["hello=nowhere"] }),
    );
    assert_eq!(stack.staging("moving")["seq"], seq);
    let block = stack.ready("moving", seq);
    assert_eq!(block["composition"]["hello"]["sha"], main.as_str());
}

#[test]
fn create_create_destroy_ends_destroyed() {
    let stack = Stack::up("ccd");
    let a = stack.call(
        "create_staging",
        json!({ "name": "demo", "request_id": "a" }),
    );
    let in_step = stack.in_step("demo");
    assert_eq!(in_step["result"]["seq"], a["seq"]);
    let b = stack.call(
        "create_staging",
        json!({ "name": "demo", "overrides": ["hello=feature"], "request_id": "b" }),
    );
    let d = stack.call(
        "destroy_staging",
        json!({ "name": "demo", "request_id": "d" }),
    );
    let (a_seq, b_seq, d_seq) = (
        a["seq"].as_u64().unwrap(),
        b["seq"].as_u64().unwrap(),
        d["seq"].as_u64().unwrap(),
    );
    assert_eq!((b_seq, d_seq), (a_seq + 1, a_seq + 2));

    let started = Instant::now();
    let waited = stack.wait_reply("demo", a_seq, 600);
    assert!(started.elapsed() < Duration::from_secs(5), "{waited:#}");
    assert_eq!(waited["superseded_by"], b_seq);

    let block = stack.wait("demo", d_seq, 600);
    assert_eq!(block["status"], "destroyed", "{block:#}");
    assert!(containers(stack.instance(), Some("demo")).is_empty());
    let receipt = stack.receipt("a", "superseded");
    assert_eq!(receipt["superseded_by"], b_seq);
    check_receipt(&receipt, "up", "demo", a_seq);
    let receipt = stack.receipt("b", "superseded");
    assert_eq!(receipt["superseded_by"], d_seq);
    check_receipt(&receipt, "up", "demo", b_seq);
    check_receipt(&stack.receipt("d", "done"), "down", "demo", d_seq);
    assert_eq!(
        stack.call(
            "create_staging",
            json!({ "name": "demo", "overrides": ["hello=feature"], "request_id": "b" }),
        ),
        b
    );
    // The destroy ended that life: nothing to wait for on its seqs.
    let refused = stack.call_err("wait_staging", json!({ "name": "demo", "seq": b_seq }));
    assert!(refused.contains("a destroy ended"), "{refused}");
}

#[test]
fn create_create_ends_ready_at_the_second() {
    let stack = Stack::up("cc");
    let feature = stack.sha("feature");
    let a = stack.create("demo", &[]);
    stack.in_step("demo");
    let b = stack.create("demo", &["hello=feature"]);
    let block = stack.ready("demo", b);
    assert_eq!(block["composition"]["hello"]["sha"], feature.as_str());
    assert_eq!(
        containers(stack.instance(), Some("demo")).len(),
        STAGING_CONTAINERS
    );
    // The replaced seq answers its own outcome, never the newer one's state.
    let waited = stack.wait_reply("demo", a, 1);
    assert_eq!(waited["superseded_by"], b);
    assert_eq!(waited["result"]["seq"], a);
    assert_eq!(waited["result"]["status"], "converging");
}

#[test]
fn parallel_stagings_are_listed_and_destroyed_independently() {
    let stack = Stack::up("list");
    assert_eq!(stack.list(), json!([]));
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| stack.create("one", &[]));
        let two = scope.spawn(|| stack.create("two", &["hello=feature"]));
        (one.join().unwrap(), two.join().unwrap())
    });
    let broken = stack.call(
        "create_staging",
        json!({ "name": "broken", "overrides": ["hello=broken-build"], "request_id": "broken-1" }),
    );
    let one = stack.ready("one", one);
    let two = stack.ready("two", two);
    let failed = stack.wait("broken", broken["seq"].as_u64().unwrap(), 600);
    assert_eq!(failed["status"], "failed", "{failed:#}");
    check_receipt(&stack.receipt("broken-1", "done"), "up", "broken", 1);

    let entry = |block: &Value| {
        json!({
            "name": block["name"], "seq": block["seq"],
            "status": block["status"], "composition": block["composition"],
            "expires_at": block["expires_at"],
        })
    };
    assert_eq!(
        stack.list(),
        json!([entry(&failed), entry(&one), entry(&two)])
    );

    stack.destroy("one", one["urls"]["hello"].as_str().unwrap());
    let two_url = two["urls"]["hello"].as_str().unwrap();
    let two_sha = two["composition"]["hello"]["sha"].as_str().unwrap();
    assert_eq!(commit_at(two_url).as_deref(), Some(two_sha));
    assert_eq!(stack.staging("two")["status"], "ready");
    assert_eq!(stack.list(), json!([entry(&failed), entry(&two)]));
    stack.destroy("two", two_url);
    assert_eq!(stack.list(), json!([entry(&failed)]));
}

#[test]
fn a_destroyed_name_is_created_again() {
    let stack = Stack::up("again");
    let first = stack.create("demo", &[]);
    let block = stack.ready("demo", first);
    stack.destroy("demo", block["urls"]["hello"].as_str().unwrap());
    let ended = |seq: u64| {
        let refused = stack.call_err("wait_staging", json!({ "name": "demo", "seq": seq }));
        assert!(refused.contains("a destroy ended"), "{refused}");
    };
    ended(first);
    assert_eq!(stack.wait("demo", first + 1, 1)["status"], "destroyed");

    let second = stack.create("demo", &[]);
    assert_eq!(second, first + 2);
    stack.ready("demo", second);
    ended(first);
    ended(first + 1);
    assert_eq!(
        containers(stack.instance(), Some("demo")).len(),
        STAGING_CONTAINERS
    );
}

#[test]
fn a_milestone_1_journal_stays_usable() {
    let stack = Stack::up("legacy");
    let seq = stack.create("demo", &[]);
    let mut block = stack.ready("demo", seq);
    // The journal as milestone 1 wrote it: `{desired: {seq, op, overrides}, result}`,
    // the result's `expires_at` null.
    block["expires_at"] = Value::Null;
    let old = json!({
        "desired": { "seq": seq, "op": "up", "overrides": {} },
        "result": block,
    });
    let journal = stack.data_dir().join("store/journal/demo");
    let before = Utc::now();
    std::fs::write(&journal, serde_json::to_vec_pretty(&old).unwrap()).unwrap();

    // No receipt names its create: it expires one TTL (72h) after its first
    // read, and keeps that expiry.
    let first = stack.staging("demo");
    let deadline = expires(&first);
    let ttl = TimeDelta::hours(72);
    assert!(
        deadline >= before + ttl - TimeDelta::milliseconds(1),
        "{first:#}"
    );
    assert!(deadline <= Utc::now() + ttl, "{first:#}");
    block["expires_at"] = first["expires_at"].clone();
    assert_eq!(first, block);
    assert_eq!(stack.staging("demo"), block);
    let waited = stack.wait_reply("demo", seq, 1);
    assert_eq!(
        (&waited["result"], &waited["superseded_by"]),
        (&block, &Value::Null)
    );
    let listed = stack.list();
    assert_eq!(listed[0]["seq"], seq, "{listed:#}");
    assert_eq!(listed[0]["status"], "ready");
    assert_eq!(listed[0]["expires_at"], block["expires_at"]);

    stack.destroy("demo", block["urls"]["hello"].as_str().unwrap());
    assert_eq!(stack.staging("demo")["seq"], seq + 1);
    assert_eq!(stack.list(), json!([]));
    assert!(containers(stack.instance(), Some("demo")).is_empty());
}

/// Polls `probe` every 100 ms until it gives a value; fails after `secs`.
fn until<T>(what: &str, secs: u64, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The process group and state of a live process.
fn stat(pid: u32) -> Option<(u32, char)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = text[text.rfind(')')? + 1..].split_whitespace();
    let state = fields.next()?.chars().next()?;
    let group = fields.nth(1)?.parse().ok()?;
    Some((group, state))
}

/// The live (not zombie) processes of process group `group`.
fn group(group: u32) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|pid| stat(*pid).is_some_and(|(g, state)| g == group && state != 'Z'))
        .collect()
}

/// Waits until no process of group `pgid` lives.
fn gone(pgid: u32) {
    until(&format!("process group {pgid} to die"), 60, || {
        group(pgid).is_empty().then_some(())
    });
}

/// Kills the whole process group `pgid` (a converge and its children) and
/// waits until none of it lives.
fn kill_group(pgid: u32) {
    let group = format!("-{pgid}");
    let killed = Command::new("kill")
        .args(["-KILL", "--", &group])
        .status()
        .unwrap();
    assert!(killed.success());
    gone(pgid);
}

/// Kill points, process groups, reconciler passes.
impl Stack {
    fn faults(&self) -> PathBuf {
        self.data_dir().join("faults")
    }

    /// Arms kill point `point` with `spec` (`kill N` or `hold N`).
    fn arm(&self, point: &str, spec: &str) {
        std::fs::create_dir_all(self.faults()).unwrap();
        std::fs::write(self.faults().join(point), spec).unwrap();
    }

    /// The hits of `point` so far: the pid that hit it and the child running there.
    fn hits(&self, point: &str) -> Vec<(u32, Option<u32>)> {
        let text = std::fs::read_to_string(self.faults().join("hits")).unwrap_or_default();
        text.lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                (words.next()? == point).then(|| {
                    let pid = words.next().unwrap().parse().unwrap();
                    (pid, words.next().map(|child| child.parse().unwrap()))
                })
            })
            .collect()
    }

    /// Waits for hit number `n` (from 1) of `point`.
    fn hit(&self, point: &str, n: usize) -> (u32, Option<u32>) {
        until(&format!("hit {n} of {point}"), 600, || {
            self.hits(point).get(n - 1).copied()
        })
    }

    /// Releases the processes held at `point`.
    fn release(&self, point: &str) {
        std::fs::remove_file(self.faults().join(format!("{point}.held"))).unwrap();
    }

    /// One `sandcastle reconcile` pass through `scripts/reconcile.sh`:
    /// whether it succeeded, and what it printed.
    fn reconcile(&self) -> (bool, String) {
        let output = self.run("reconcile.sh");
        let out = String::from_utf8(output.stdout).unwrap();
        (output.status.success(), out)
    }

    /// A pass that must succeed; what it printed.
    fn pass(&self) -> String {
        let (ok, out) = self.reconcile();
        assert!(ok, "reconcile failed: {out}");
        out
    }

    fn starts(&self, name: &str) -> u64 {
        let reply = self.reply(name);
        reply["starts"]
            .as_u64()
            .unwrap_or_else(|| panic!("{reply:#}"))
    }

    /// Kills `serve` alone (unless a kill point did already) and waits
    /// until it is gone.
    fn kill_serve(&self) {
        let pid: u32 = std::fs::read_to_string(self.data_dir().join("serve.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let _ = Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .unwrap();
        until("serve to die", 60, || {
            stat(pid)
                .is_none_or(|(_, state)| state == 'Z')
                .then_some(())
        });
    }

    /// Starts `serve` again on the same data.
    fn restart(&mut self) {
        self.out = self.script("stack-up.sh");
    }

    /// The converge processes of staging `name` of this instance.
    fn converges(&self, name: &str) -> Vec<u32> {
        let data = self.data_dir().to_string_lossy().into_owned();
        let wanted = [
            vec!["converge".to_string(), "--data-dir".into(), data],
            vec!["--name".into(), name.into()],
        ];
        std::fs::read_dir("/proc")
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter(|pid| {
                let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
                    return false;
                };
                let args: Vec<String> = cmdline
                    .split(|b| *b == 0)
                    .map(|a| String::from_utf8_lossy(a).into_owned())
                    .collect();
                wanted
                    .iter()
                    .all(|seq| args.windows(seq.len()).any(|w| w == seq.as_slice()))
            })
            .collect()
    }

    /// Executions spawned for `seq` of `name`: one log each.
    fn executions(&self, name: &str, seq: u64) -> usize {
        let prefix = format!("converge-{name}-{seq}-");
        std::fs::read_dir(self.data_dir().join("logs"))
            .unwrap()
            .filter(|entry| {
                let entry = entry.as_ref().unwrap();
                entry.file_name().to_string_lossy().starts_with(&prefix)
            })
            .count()
    }

    /// Calls an MCP tool where `serve` may be down or die: its structured
    /// result, or what went wrong.
    fn try_call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        });
        let response = client()
            .post(self.get("SANDCASTLE_MCP_URL"))
            .header("Accept", "application/json, text/event-stream")
            .bearer_auth(self.get("SANDCASTLE_TOKEN"))
            .json(&body)
            .send()
            .map_err(|e| e.to_string())?;
        let reply: Value = response.json().map_err(|e| e.to_string())?;
        match &reply["result"]["structuredContent"] {
            Value::Null => Err(reply.to_string()),
            result => Ok(result.clone()),
        }
    }

    /// Polls `get_staging` until `name` shows `status`; the result block.
    fn reaches(&self, name: &str, status: &str) -> Value {
        until(&format!("{name} to be {status}"), 600, || {
            let reply = self.try_call("get_staging", json!({ "name": name })).ok()?;
            (reply["result"]["status"] == status).then(|| reply["result"].clone())
        })
    }
}

#[test]
fn a_build_killed_with_its_group_recovers_on_the_pins_of_admission() {
    let stack = Stack::up("kbuild");
    let main = stack.sha("main");
    stack.git(&["branch", "moving", "main"]);
    stack.arm("build", "hold 1");
    let seq = stack.create("demo", &["hello=moving"]);
    let (converge, child) = stack.hit("build", 1);
    let child = child.expect("the build point names the buildx child");
    assert_eq!(stat(child).map(|(group, _)| group), Some(converge));
    let pins = stack.staging("demo")["composition"].clone();
    assert_eq!(pins["hello"], json!({ "requested": "moving", "sha": main }));

    // The admitted branch moves to a commit that does not build.
    let broken = stack.sha("broken-build");
    stack.git(&["branch", "-f", "moving", &broken]);
    assert_eq!(stack.sha("moving"), broken);
    kill_group(converge);

    let block = stack.ready("demo", seq);
    assert_eq!(block["composition"], pins);
    assert_eq!(stack.starts("demo"), 2);
    assert_eq!(stack.executions("demo", seq), 2);
}

#[test]
fn an_apply_killed_with_its_group_ends_ready_or_with_the_name_in_use() {
    let stack = Stack::up("kapply");
    stack.arm("apply", "hold 1");
    let seq = stack.create("demo", &[]);
    let (converge, child) = stack.hit("apply", 1);
    let child = child.expect("the apply point names the tofu child");
    assert_eq!(stat(child).map(|(group, _)| group), Some(converge));
    kill_group(converge);

    let block = stack.wait("demo", seq, 600);
    assert_eq!(stack.starts("demo"), 2);
    match block["status"].as_str() {
        Some("ready") => {
            stack.ready("demo", seq);
        }
        Some("failed") => {
            // The container was created but not yet in state: OpenTofu's error.
            let error = &block["error"];
            assert_eq!(error["step"], "apply", "{block:#}");
            let text = format!("{} {}", error["message"], error["excerpt"]);
            let named = ["hello", "world"].iter().any(|service| {
                text.contains(&format!(
                    "\"/sandcastle-{}.demo-{service}\"",
                    stack.instance()
                ))
            });
            assert!(named && text.contains("already in use"), "{block:#}");
        }
        _ => panic!("neither ready nor the name in use: {block:#}"),
    }
}

#[test]
fn a_probe_killed_with_its_group_recovers() {
    let stack = Stack::up("kprobe");
    stack.arm("probe", "kill 1");
    let seq = stack.create("demo", &[]);
    let (converge, _) = stack.hit("probe", 1);
    gone(converge);
    let block = stack.ready("demo", seq);
    assert_eq!(stack.starts("demo"), 2);
    // The restarted seq still shows what it built, with the original logs.
    for service in ["hello", "world"] {
        check_build(&stack, &block, service, "built");
    }
}

#[test]
fn a_command_stuck_between_receipt_and_journal_ends_at_the_restart_of_serve() {
    // A tick of an hour: only the pass at serve start runs in this test.
    let mut stack = Stack::up_with("kreceipt", Some(3600));
    let main = stack.sha("main");
    stack.arm("receipt-journal", "kill 1");
    let create = json!({ "name": "demo", "request_id": "create-1" });
    assert!(stack.try_call("create_staging", create.clone()).is_err());
    stack.kill_serve();
    assert_eq!(stack.receipt("create-1", "received")["handle"], Value::Null);
    assert!(!stack.data_dir().join("store/journal/demo").exists());

    stack.restart();
    let block = stack.reaches("demo", "ready");
    assert_eq!(block["composition"]["hello"]["sha"], main.as_str());
    let handle = json!({ "name": "demo", "seq": block["seq"], "request_id": "create-1" });
    for _ in 0..3 {
        assert_eq!(stack.call("create_staging", create.clone()), handle);
    }
    assert_eq!(stack.staging("demo")["seq"], block["seq"]);

    stack.arm("receipt-journal", "kill 1");
    let destroy = json!({ "name": "demo", "request_id": "destroy-1" });
    assert!(stack.try_call("destroy_staging", destroy.clone()).is_err());
    stack.kill_serve();
    stack.restart();
    let block = stack.reaches("demo", "destroyed");
    assert_eq!(stack.list(), json!([]));
    let handle = json!({ "name": "demo", "seq": block["seq"], "request_id": "destroy-1" });
    for _ in 0..3 {
        assert_eq!(stack.call("destroy_staging", destroy.clone()), handle);
    }
    assert!(containers(stack.instance(), Some("demo")).is_empty());
}

#[test]
fn a_receipt_follows_one_decision_whoever_resumes_it() {
    let mut stack = Stack::up("decide");
    // Admitted by a pass while the original call waits after its receipt;
    // the ref is gone before the original goes on.
    stack.git(&["branch", "avail", "main"]);
    stack.arm("after-receipt", "hold 1");
    let race = json!({ "name": "race", "overrides": ["hello=avail"], "request_id": "race-1" });
    let late = json!({ "name": "late", "overrides": ["hello=later"], "request_id": "late-1" });
    let (original, refused) = std::thread::scope(|scope| {
        let original = scope.spawn(|| stack.call("create_staging", race.clone()));
        stack.hit("after-receipt", 1);
        stack.receipt("race-1", "admitted");
        stack.git(&["branch", "-D", "avail"]);
        stack.release("after-receipt");
        let original = original.join().unwrap();

        // Refused by a pass; the ref exists before the original goes on.
        stack.arm("after-receipt", "hold 1");
        let refused = scope.spawn(|| stack.call_err("create_staging", late.clone()));
        stack.hit("after-receipt", 2);
        let receipt = stack.receipt("late-1", "rejected");
        stack.git(&["branch", "later", "main"]);
        stack.release("after-receipt");
        let refused = refused.join().unwrap();
        assert_eq!(receipt["refusal"], refused.as_str());
        (original, refused)
    });
    assert_eq!(
        original,
        json!({ "name": "race", "seq": 1, "request_id": "race-1" })
    );
    for _ in 0..2 {
        assert_eq!(stack.call("create_staging", race.clone()), original);
    }
    assert_eq!(stack.staging("race")["seq"], 1);
    let late = json!({ "name": "late", "request_id": "late-1" });
    assert_eq!(stack.call_err("create_staging", late.clone()), refused);
    stack.call_err("get_staging", json!({ "name": "late" }));

    // Entered the journal, not yet settled, when a later command wins.
    stack.arm("journal-receipt", "hold 1");
    let first = json!({ "name": "swap", "request_id": "first" });
    let feature = stack.sha("feature");
    let (first_handle, second) = std::thread::scope(|scope| {
        let call = scope.spawn(|| stack.call("create_staging", first.clone()));
        stack.hit("journal-receipt", 1);
        let second = stack.call(
            "create_staging",
            json!({ "name": "swap", "overrides": ["hello=feature"], "request_id": "second" }),
        );
        stack.release("journal-receipt");
        (call.join().unwrap(), second)
    });
    assert_eq!(
        first_handle,
        json!({ "name": "swap", "seq": 1, "request_id": "first" })
    );
    assert_eq!(second["seq"], 2);
    assert_eq!(stack.call("create_staging", first.clone()), first_handle);
    let block = stack.ready("swap", 2);
    assert_eq!(block["composition"]["hello"]["sha"], feature.as_str());

    // Refusals for a duplicated and a malformed override, and the admissions,
    // replay unchanged after a restart; nothing is created for the refused.
    let dup = json!({ "name": "dup", "overrides": ["hello=main", "hello=feature"], "request_id": "dup-1" });
    let duplicated = stack.call_err("create_staging", dup);
    assert!(duplicated.contains("twice"), "{duplicated}");
    let bad = json!({ "name": "bad", "overrides": ["hello"], "request_id": "bad-1" });
    let malformed = stack.call_err("create_staging", bad);
    assert!(malformed.contains("svc=ref"), "{malformed}");
    stack.kill_serve();
    stack.restart();
    for (id, refusal) in [("dup-1", &duplicated), ("bad-1", &malformed)] {
        let replay = json!({ "name": "demo", "request_id": id });
        assert_eq!(&stack.call_err("create_staging", replay), refusal);
    }
    assert_eq!(stack.call("create_staging", race), original);
    assert_eq!(stack.call("create_staging", first), first_handle);
    assert_eq!(stack.call_err("create_staging", late), refused);
    for name in ["dup", "bad", "demo"] {
        stack.call_err("get_staging", json!({ "name": name }));
    }
    assert_eq!(stack.staging("swap")["seq"], 2);
}

#[test]
fn a_seq_killed_at_every_start_fails_after_three_and_a_new_create_counts_again() {
    // Passes run on demand only: the one recording the failure dies right
    // after its journal write, before the seq's log has it.
    let stack = Stack::up_with("crash3", Some(3600));
    stack.arm("build", "kill 3");
    stack.arm("crashed", "kill 1");
    let seq = stack.create("demo", &[]);
    until("a pass to record the crash", 600, || {
        stack.reconcile();
        (!stack.hits("crashed").is_empty()).then_some(())
    });
    let block = stack.wait("demo", seq, 60);
    assert_eq!(block["status"], "failed", "{block:#}");
    let message = block["error"]["message"].as_str().unwrap();
    assert!(message.contains("crashed repeatedly"), "{block:#}");
    assert_eq!(stack.starts("demo"), 3);
    for (converge, _) in stack.hits("build") {
        gone(converge);
    }
    assert_eq!(stack.hits("build").len(), 3);
    // Its log keeps the failure the reconciler recorded (criterion 14).
    let crashed = |stack: &Stack| {
        let logs = stack.logs("demo", Some(seq));
        assert_eq!(logs["error"], block["error"], "{logs:#}");
        assert_eq!(of_kind(&logs, "start").len(), 3, "{logs:#}");
        let failed = of_kind(&logs, "failed");
        assert_eq!(failed.len(), 1, "{logs:#}");
        assert!(
            failed[0]["message"]
                .as_str()
                .unwrap()
                .contains("crashed repeatedly")
        );
        assert_eq!(kinds(&logs).last().unwrap(), "finished");
    };
    // The first read appends what the dead pass did not, once.
    crashed(&stack);
    stack.pass();
    crashed(&stack);

    // A converge dying between its `ready` and its `finished` event: the
    // next pass appends that event, once.
    stack.arm("finished", "kill 1");
    let again = stack.create("demo", &[]);
    stack.ready("demo", again);
    assert_eq!(stack.starts("demo"), 1);
    gone(stack.hit("finished", 1).0);
    stack.pass();
    stack.pass();
    let logs = stack.logs("demo", Some(again));
    assert_eq!(of_kind(&logs, "finished").len(), 1, "{logs:#}");
    assert_eq!(kinds(&logs).last().unwrap(), "finished");
    assert_eq!(logs["error"], Value::Null);
    crashed(&stack);
}

#[test]
fn the_seq_an_execution_carries_on_counts_its_start() {
    let stack = Stack::up("carry");
    stack.arm("build", "hold 1");
    stack.create("demo", &[]);
    let (converge, _) = stack.hit("build", 1);
    let seq = stack.create("demo", &["hello=feature"]);
    stack.arm("probe", "hold 1");
    stack.release("build");
    let (held, _) = stack.hit("probe", 1);
    assert_eq!(held, converge, "the same execution carried on");
    let reply = stack.reply("demo");
    assert_eq!(
        (&reply["result"]["seq"], &reply["starts"]),
        (&json!(seq), &json!(1))
    );
    assert_eq!(stack.executions("demo", seq), 0);
    kill_group(converge);
    stack.ready("demo", seq);
    assert_eq!(stack.starts("demo"), 2);
}

#[test]
fn on_a_long_tick_a_command_or_a_reconcile_recovers_a_killed_converge() {
    let stack = Stack::up_with("kcli", Some(3600));
    // A new command carries a killed staging to its end, with no pass.
    stack.arm("build", "kill 1");
    let first = stack.create("demo", &[]);
    gone(stack.hit("build", 1).0);
    let reply = stack.reply("demo");
    assert_eq!(
        (&reply["result"]["status"], &reply["starts"]),
        (&json!("converging"), &json!(1))
    );
    let second = stack.create("demo", &[]);
    assert_eq!(second, first + 1);
    stack.ready("demo", second);
    assert_eq!(stack.starts("demo"), 1);

    // `sandcastle reconcile` starts it and says so.
    stack.arm("build", "kill 1");
    let third = stack.create("demo", &["hello=feature"]);
    gone(stack.hit("build", 2).0);
    let out = stack.pass();
    assert!(
        out.contains(&format!("started demo seq {third} start 2")),
        "{out}"
    );
    stack.ready("demo", third);
    assert_eq!(stack.starts("demo"), 2);

    // Two passes at once: exactly one starts it. A branch not built yet,
    // so the create reaches the build again.
    stack.arm("build", "kill 1");
    let fourth = stack.create("demo", &["hello=blue"]);
    gone(stack.hit("build", 3).0);
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| stack.pass());
        let two = scope.spawn(|| stack.pass());
        (one.join().unwrap(), two.join().unwrap())
    });
    let line = format!("started demo seq {fourth} start 2");
    let printed = [&one, &two]
        .iter()
        .filter(|out| out.contains(&line))
        .count();
    assert_eq!(printed, 1, "{one}\n{two}");
    assert!(one.contains("started nothing") || two.contains("started nothing"));
    stack.ready("demo", fourth);
    assert_eq!(stack.starts("demo"), 2);
    assert_eq!(stack.executions("demo", fourth), 2);
}

#[test]
fn concurrent_passes_start_one_execution_for_a_dead_holder_and_none_for_a_live_one() {
    let stack = Stack::up("passes");
    stack.arm("probe", "kill 1");
    let seq = stack.create("demo", &[]);
    gone(stack.hit("probe", 1).0);
    // Three passes and the tick of `serve` at once.
    let outs: Vec<String> = std::thread::scope(|scope| {
        let passes: Vec<_> = (0..3).map(|_| scope.spawn(|| stack.pass())).collect();
        passes.into_iter().map(|p| p.join().unwrap()).collect()
    });
    assert!(
        outs.iter()
            .filter(|out| out.contains("started demo"))
            .count()
            <= 1,
        "{outs:?}"
    );
    stack.ready("demo", seq);
    assert_eq!(stack.starts("demo"), 2);
    assert_eq!(stack.executions("demo", seq), 2);

    // A live holder: no pass starts anything for it.
    stack.arm("probe", "hold 1");
    let next = stack.create("demo", &["hello=feature"]);
    let (converge, _) = stack.hit("probe", 2);
    let outs: Vec<String> = std::thread::scope(|scope| {
        let passes: Vec<_> = (0..2).map(|_| scope.spawn(|| stack.pass())).collect();
        passes.into_iter().map(|p| p.join().unwrap()).collect()
    });
    for out in &outs {
        assert!(!out.contains("started demo"), "{out}");
    }
    assert_eq!(stack.converges("demo"), [converge]);
    stack.release("probe");
    stack.ready("demo", next);
    assert_eq!(stack.starts("demo"), 1);
    assert_eq!(stack.executions("demo", next), 1);
}

#[test]
fn a_start_whose_launcher_died_before_the_spawn_is_made_later() {
    let mut stack = Stack::up_with("kspawn", Some(3600));
    // `serve` dies between the reservation and the spawn.
    stack.arm("reserve-spawn", "kill 1");
    let create = json!({ "name": "demo", "request_id": "create-1" });
    assert!(stack.try_call("create_staging", create.clone()).is_err());
    stack.kill_serve();
    stack.restart();
    let handle = json!({ "name": "demo", "seq": 1, "request_id": "create-1" });
    assert_eq!(stack.call("create_staging", create), handle);

    // Then a `sandcastle reconcile` dies there too; a later pass starts it.
    stack.arm("reserve-spawn", "kill 1");
    until("a pass to start demo", 300, || {
        let (_, out) = stack.reconcile();
        out.contains("started demo seq 1 start 1").then_some(())
    });
    assert_eq!(stack.hits("reserve-spawn").len(), 2);
    stack.ready("demo", 1);
    assert_eq!(stack.starts("demo"), 1);
    assert_eq!(stack.executions("demo", 1), 1);
}

#[test]
fn a_pass_delayed_past_its_window_starts_nothing_once_replaced() {
    let stack = Stack::up_with("klate", Some(3600));
    stack.arm("probe", "kill 1");
    let seq = stack.create("demo", &[]);
    gone(stack.hit("probe", 1).0);
    // One pass holds between its reservation and the spawn ...
    stack.arm("reserve-spawn", "hold 1");
    /// Releases the hold when the test fails, so the scope can join.
    struct Unhold(PathBuf);
    impl Drop for Unhold {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    std::thread::scope(|scope| {
        let _unhold = Unhold(stack.faults().join("reserve-spawn.held"));
        let late = scope.spawn(|| stack.pass());
        stack.hit("reserve-spawn", 1);
        // ... past its window: another pass replaces it, its converge holds.
        stack.arm("probe", "hold 1");
        let line = format!("started demo seq {seq} start 2");
        until("a second pass to start demo", 120, || {
            stack.pass().contains(&line).then_some(())
        });
        let (converge, _) = stack.hit("probe", 2);
        stack.release("reserve-spawn");
        let out = late.join().unwrap();
        assert!(!out.contains("started demo"), "{out}");
        assert_eq!(stack.converges("demo"), [converge]);
    });
    assert_eq!(stack.executions("demo", seq), 2);
    stack.release("probe");
    stack.ready("demo", seq);
    assert_eq!(stack.starts("demo"), 2);
}

#[test]
fn a_converge_outlives_a_serve_only_kill() {
    let mut stack = Stack::up("kserveonly");
    stack.arm("probe", "hold 1");
    let seq = stack.create("demo", &[]);
    let (converge, _) = stack.hit("probe", 1);
    stack.kill_serve();
    stack.restart();
    let out = stack.pass();
    assert!(!out.contains("started demo"), "{out}");
    assert_eq!(stack.converges("demo"), [converge]);
    stack.release("probe");
    stack.ready("demo", seq);
    assert_eq!(stack.starts("demo"), 1);
    assert_eq!(stack.executions("demo", seq), 1);
}

/// Writes `value` at `path` the way milestone 2's store did: a plain file and
/// its generation in `<path>.gen`.
fn write_milestone_2(path: &Path, value: &Value, generation: u64) {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    std::fs::rename(&tmp, path).unwrap();
    std::fs::write(path.with_extension("gen"), generation.to_string()).unwrap();
}

#[test]
fn a_milestone_2_journal_with_a_dead_lease_and_its_receipts_recover() {
    let stack = Stack::up_with("legacy2", Some(3600));
    let seq = stack.create("demo", &[]);
    stack.ready("demo", seq);
    let feature = stack.sha("feature");
    let store = stack.data_dir().join("store");

    // As milestone 2 left a converge that died: seq + 1 admitted by `m2-up`,
    // its lease naming no process, and `m2-next` still `received`.
    let receipt = |op: &str, requested: Value, at: &str, state: &str, handle: Value| {
        json!({
            "actor": "sandcastle-dev", "surface": "mcp", "basis": null, "op": op,
            "name": "demo", "requested": requested, "issued_at": at, "state": state,
            "handle": handle, "refusal": null, "superseded_by": null, "reply": null,
        })
    };
    let stuck = seq + 1;
    let up = receipt(
        "up",
        json!({}),
        "2026-01-01T00:00:00.000Z",
        "received",
        Value::Null,
    );
    write_milestone_2(&store.join("receipts/m2-up"), &up, 1);
    let next = receipt(
        "up",
        json!({ "hello": "feature" }),
        "2026-01-01T00:00:01.000Z",
        "received",
        Value::Null,
    );
    write_milestone_2(&store.join("receipts/m2-next"), &next, 1);
    let mut journal: Value =
        serde_json::from_slice(&std::fs::read(store.join("journal/demo")).unwrap()).unwrap();
    journal.as_object_mut().unwrap().remove("receipts");
    journal["desired"]["seq"] = json!(stuck);
    journal["desired"]["receipt"] = json!("m2-up");
    let observed = &mut journal["observed"];
    observed["seq"] = json!(stuck);
    observed["status"] = json!("converging");
    observed["urls"] = json!({});
    observed["step"] = json!("build");
    observed["starts"] = Value::Null;
    journal["lease"] = json!({ "execution": "m2-dead" });
    write_milestone_2(&store.join("journal/demo"), &journal, 7);

    let reply = stack.reply("demo");
    assert_eq!(
        (&reply["result"]["seq"], &reply["starts"]),
        (&json!(stuck), &json!(0))
    );
    let out = stack.pass();
    for line in [
        format!("resumed receipt m2-up: demo seq {stuck}"),
        format!("started demo seq {stuck} start 1"),
        format!("resumed receipt m2-next: demo seq {}", stuck + 1),
    ] {
        assert!(out.contains(&line), "{line}: {out}");
    }
    let block = stack.ready("demo", stuck + 1);
    assert_eq!(block["composition"]["hello"]["sha"], feature.as_str());
    assert_eq!(stack.starts("demo"), 1);
    let up = stack.receipt("m2-up", "superseded");
    assert_eq!(up["handle"], json!({ "name": "demo", "seq": stuck }));
    stack.receipt("m2-next", "done");
}

/// The entries of a bundle (a gzipped tar) and its `bundle.json`.
fn bundle_contents(path: &Path) -> (Vec<String>, Value) {
    let list = Command::new("tar").arg("-tzf").arg(path).output().unwrap();
    assert!(list.status.success());
    let mut entries: Vec<String> = String::from_utf8(list.stdout)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    entries.sort();
    let meta = Command::new("tar")
        .arg("-xzOf")
        .arg(path)
        .arg("bundle.json")
        .output()
        .unwrap();
    assert!(meta.status.success());
    (entries, serde_json::from_slice(&meta.stdout).unwrap())
}

#[test]
fn images_are_built_once_by_content_and_reused() {
    let stack = Stack::up("index");
    let seq = stack.create("first", &[]);
    let first = stack.ready("first", seq);
    check_build(&stack, &first, "hello", "built");
    check_build(&stack, &first, "world", "built");
    assert_eq!(
        first["composition"]["world"],
        json!({ "requested": "main", "sha": stack.sha_in(WORLD, "main") })
    );

    // Overriding one service to another tree builds only that one.
    let seq = stack.create("first", &["world=feature"]);
    let second = stack.ready("first", seq);
    check_build(&stack, &second, "hello", "reused");
    check_build(&stack, &second, "world", "built");
    assert_eq!(second["builds"]["hello"], {
        let mut reused = first["builds"]["hello"].clone();
        reused["status"] = json!("reused");
        reused["log"] = Value::Null;
        reused
    });
    assert_ne!(
        second["builds"]["world"]["digest"],
        first["builds"]["world"]["digest"]
    );
    assert_eq!(
        second["composition"]["world"]["sha"],
        stack.sha_in(WORLD, "feature").as_str()
    );

    // Another staging with the same refs builds nothing.
    let seq = stack.create("other", &["world=feature"]);
    let other = stack.ready("other", seq);
    check_build(&stack, &other, "hello", "reused");
    check_build(&stack, &other, "world", "reused");

    // A commit with the same tree under a new SHA builds nothing; its
    // container reports the new SHA.
    let empty = stack.sha("empty");
    assert_ne!(empty, stack.sha("main"));
    let seq = stack.create("empty", &["hello=empty"]);
    let block = stack.ready("empty", seq);
    assert_eq!(block["composition"]["hello"]["sha"], empty.as_str());
    check_build(&stack, &block, "hello", "reused");
    check_build(&stack, &block, "world", "reused");
    assert_eq!(
        block["builds"]["hello"]["digest"],
        first["builds"]["hello"]["digest"]
    );
}

#[test]
fn concurrent_creates_needing_one_new_image_build_it_once() {
    let stack = Stack::up("cold");
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| stack.create("one", &["world=red"]));
        let two = scope.spawn(|| stack.create("two", &["world=red"]));
        (one.join().unwrap(), two.join().unwrap())
    });
    let one = stack.ready("one", one);
    let two = stack.ready("two", two);
    for service in ["hello", "world"] {
        let (a, b) = (&one["builds"][service], &two["builds"][service]);
        assert_eq!(a["digest"], b["digest"], "{service}");
        let (built, reused) = if a["status"] == "built" {
            (&one, &two)
        } else {
            (&two, &one)
        };
        check_build(&stack, built, service, "built");
        check_build(&stack, reused, service, "reused");
    }
}

#[test]
fn a_kill_at_claim_build_is_taken_over_and_a_waiter_is_not_stuck() {
    let stack = Stack::up("kclaim");
    // Alone: the reconciler's start takes the dead claim over and builds.
    stack.arm("claim-build", "kill 1");
    let seq = stack.create("demo", &[]);
    let (converge, child) = stack.hit("claim-build", 1);
    assert_eq!(child, None);
    gone(converge);
    let block = stack.ready("demo", seq);
    assert_eq!(stack.starts("demo"), 2);
    check_build(&stack, &block, "hello", "built");
    check_build(&stack, &block, "world", "built");

    // Held there while a second staging waits on the claim, then killed.
    stack.arm("claim-build", "hold 1");
    let held = stack.create("held", &["world=green"]);
    let (holder, _) = stack.hit("claim-build", 2);
    let waiter = stack.create("waiter", &["world=green"]);
    let line = until("the waiter to wait on the claim", 300, || {
        let logs = stack.converge_logs("waiter");
        let line = logs.lines().find(|l| l.contains("waiting for build"))?;
        Some(line.to_string())
    });
    kill_group(holder);
    let held = stack.ready("held", held);
    let waiter = stack.ready("waiter", waiter);
    assert_eq!(
        held["builds"]["world"]["digest"],
        waiter["builds"]["world"]["digest"]
    );
    let (built, reused) = if held["builds"]["world"]["status"] == "built" {
        (&held, &waiter)
    } else {
        (&waiter, &held)
    };
    let key = check_build(&stack, built, "world", "built").unwrap();
    check_build(&stack, reused, "world", "reused");
    assert!(line.contains(&format!("waiting for build {key}")), "{line}");
    for block in [&held, &waiter] {
        check_build(&stack, block, "hello", "reused");
    }
}

#[test]
fn destroy_runs_the_bundle_whatever_became_of_branches_and_work_dirs() {
    let mut stack = Stack::up("bundle");
    let data = stack.data_dir();
    stack.git(&["branch", "doomed", "feature"]);
    let gone = stack.create("gone", &["hello=doomed"]);
    let seq = stack.create("demo", &[]);
    let gone = stack.ready("gone", gone);
    let demo = stack.ready("demo", seq);

    // The bundle: the stack and module files, the tfvars, the IaC identity.
    let journal = stack.journal("demo");
    assert_eq!(journal["bundles"]["pending"], Value::Null, "{journal:#}");
    let digest = journal["bundles"]["last_good"].as_str().unwrap();
    assert_eq!(stack.bundles("demo"), [digest]);
    let (entries, meta) = bundle_contents(&data.join("store/bundles/demo").join(digest));
    assert_eq!(
        entries,
        [
            "bundle.json",
            "stack/.terraform.lock.hcl",
            "stack/main.tf",
            "stack/sandcastle.auto.tfvars.json",
            "svc/hello/main.tf",
            "svc/page/main.tf",
            "svc/world/main.tf",
        ]
    );
    assert_eq!(meta["iac"]["binary"], "tofu");
    let version = meta["iac"]["version"].as_str().unwrap();
    assert!(
        version.split('.').count() == 3 && version.starts_with(|c: char| c.is_ascii_digit()),
        "{meta:#}"
    );
    let sha = |service: &str| demo["composition"][service]["sha"].clone();
    let image = |service: &str| demo["builds"][service]["digest"].clone();
    assert_eq!(
        meta["tfvars"],
        json!({
            "name": "demo",
            "images": { "hello": image("hello"), "world": image("world") },
            "refs": { "hello": sha("hello"), "page": sha("page"), "world": sha("world") },
        })
    );
    assert_eq!(meta["assets"], json!({ "page": image("page") }));

    // The branch it was created from is deleted.
    stack.git(&["branch", "-D", "doomed"]);
    stack.destroy("gone", gone["urls"]["hello"].as_str().unwrap());

    // The stack's branch moves to a stack that cannot destroy it, its work
    // directory goes, the fake GitHub stops.
    let main = stack.sha_in(INFRA, "main");
    let undestroyable = stack.sha_in(INFRA, "undestroyable");
    stack.git_in(INFRA, &["update-ref", "refs/heads/main", &undestroyable]);
    assert_eq!(stack.sha_in(INFRA, "main"), undestroyable);
    std::fs::remove_dir_all(data.join("work/demo")).unwrap();
    let github: u32 = std::fs::read_to_string(data.join("github.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    kill_group(github);
    stack.destroy("demo", demo["urls"]["hello"].as_str().unwrap());
    assert_eq!(answer(demo["urls"]["world"].as_str().unwrap()), None);

    // GitHub back, the branch moved back: the same name is created again.
    stack.kill_serve();
    stack.restart();
    stack.git_in(INFRA, &["update-ref", "refs/heads/main", &main]);
    assert_eq!(stack.sha_in(INFRA, "main"), main);
    let again = stack.create("demo", &[]);
    stack.ready("demo", again);
}

#[test]
fn a_module_failing_on_apply_is_destroyed_from_its_pending_bundle() {
    let stack = Stack::up("applyfail");
    let seq = stack.create("demo", &["world=apply-fails"]);
    let block = stack.wait("demo", seq, 600);
    assert_eq!(block["status"], "failed", "{block:#}");
    assert_eq!(block["error"]["step"], "apply");
    let excerpt = block["error"]["excerpt"].as_str().unwrap();
    assert!(excerpt.contains("fails on purpose"), "{block:#}");
    let world = format!("sandcastle-{}.demo-world", stack.instance());
    assert!(containers(stack.instance(), Some("demo")).contains(&world));
    let journal = stack.journal("demo");
    assert_eq!(journal["bundles"]["last_good"], Value::Null, "{journal:#}");
    let pending = journal["bundles"]["pending"].as_str().unwrap();
    assert_eq!(stack.bundles("demo"), [pending]);

    stack.destroyed("demo");
    assert!(!stack.converge_logs("demo").contains("verifying only"));
}

#[test]
fn a_staging_of_milestone_4_is_destroyed_from_its_work_dir() {
    // An image-only stand, as every test of an earlier build.
    let mut stack = Stack::up_vars("m4", &[("SANDCASTLE_ASSETS", "none")]);
    let data = stack.data_dir();
    // The milestone-4 config, unchanged: one service, no `module`; the
    // stack it applies is the one of that time.
    let config = data.join("config.yaml");
    let text = std::fs::read_to_string(&config).unwrap();
    let old: String = text
        .replace(", sandcastle-fixtures/world]", "]")
        .replace("module: deploy, ", "")
        .lines()
        .filter(|line| !line.trim_start().starts_with("world:"))
        .map(|line| format!("{line}\n"))
        .collect();
    assert!(!old.contains("world") && !old.contains("module"), "{old}");
    std::fs::write(&config, old).unwrap();
    let one = stack.sha_in(INFRA, "one-service");
    stack.git_in(INFRA, &["update-ref", "refs/heads/main", &one]);
    stack.kill_serve();
    stack.restart();

    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    assert_eq!(block["urls"].as_object().unwrap().len(), 1, "{block:#}");
    // As milestone 4 left it: no bundle, the prepared stack directory.
    let mut journal = stack.journal("demo");
    journal["bundles"] = Value::Null;
    std::fs::write(
        data.join("store/journal/demo"),
        serde_json::to_vec_pretty(&journal).unwrap(),
    )
    .unwrap();
    std::fs::remove_dir_all(data.join("store/bundles/demo")).unwrap();
    let prepared = data.join("work/demo/infra/stack");
    assert!(prepared.join("sandcastle_backend.tf.json").exists());
    assert!(data.join("state/demo/terraform.tfstate").exists());

    stack.destroy("demo", block["urls"]["hello"].as_str().unwrap());
    assert!(!stack.converge_logs("demo").contains("verifying only"));
}

#[test]
fn a_destroy_cut_short_after_its_cleanup_finishes_and_the_name_lives_again() {
    let stack = Stack::up("cleanup");
    let data = stack.data_dir();
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    let bundles = stack.journal("demo")["bundles"].clone();
    let digest = bundles["last_good"].as_str().unwrap().to_string();
    let archive = std::fs::read(data.join("store/bundles/demo").join(&digest)).unwrap();
    stack.destroy("demo", block["urls"]["hello"].as_str().unwrap());
    let receipts = stack.receipts();
    assert_eq!(receipts.len(), 2);
    let index = |dir: &str| {
        let mut keys: Vec<String> = std::fs::read_dir(data.join("store").join(dir))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| !name.contains('.'))
            .collect();
        keys.sort();
        keys
    };
    let builds = index("builds");
    assert_eq!(builds.len(), 3);

    // As a destroy killed after deleting its bundles, before writing
    // `destroyed`, leaves it: the bundle named, its key gone but its value
    // file left (a delete cut short), its execution dead.
    let leftover = data.join("store/bundles/demo");
    std::fs::create_dir_all(&leftover).unwrap();
    std::fs::write(leftover.join(format!("{digest}.1")), &archive).unwrap();
    // And a delete cut short after its rename: the namespace out of lookup,
    // an archive and a key pointing to a removed one still in it.
    let renamed = data.join("store/bundles/demo.deleting");
    std::fs::create_dir_all(&renamed).unwrap();
    std::fs::write(renamed.join(format!("{digest}.1")), &archive).unwrap();
    std::os::unix::fs::symlink(format!("{digest}.2"), renamed.join(&digest)).unwrap();
    let mut journal = stack.journal("demo");
    let down = journal["desired"]["seq"].clone();
    journal["observed"]["status"] = json!("converging");
    journal["observed"]["step"] = json!("destroy");
    journal["observed"]["starts"] = json!(1);
    journal["bundles"] = bundles;
    journal["lease"] = json!({ "execution": "dead-destroy", "reserved_ms": 1, "counted": down });
    std::fs::write(
        data.join("store/journal/demo"),
        serde_json::to_vec_pretty(&journal).unwrap(),
    )
    .unwrap();
    assert_eq!(stack.staging("demo")["status"], "converging");
    stack.reaches("demo", "destroyed");
    assert_eq!(stack.starts("demo"), 2);
    stack.nothing_left("demo");
    assert!(
        stack
            .converge_logs("demo")
            .contains("is gone: verifying only")
    );
    assert_eq!(stack.receipts(), receipts);
    assert_eq!(index("builds"), builds);

    // The same name is created again.
    let again = stack.create("demo", &[]);
    let block = stack.ready("demo", again);
    check_build(&stack, &block, "hello", "reused");
    check_build(&stack, &block, "world", "reused");

    // A staging that never applied is destroyed by verification alone.
    let never = stack.create("never", &["hello=broken-build"]);
    assert_eq!(stack.wait("never", never, 600)["status"], "failed");
    assert!(stack.bundles("never").is_empty());
    stack.destroyed("never");
    assert!(stack.converge_logs("never").contains("nothing was applied"));

    // A create followed at once by a destroy ends destroyed.
    stack.create("quick", &["world=yellow"]);
    stack.destroyed("quick");
}

/// A time as a record holds it (ISO 8601 UTC).
fn time(value: &Value) -> DateTime<Utc> {
    let text = value
        .as_str()
        .unwrap_or_else(|| panic!("not a time: {value}"));
    assert!(text.ends_with('Z'), "{text}");
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}

/// A result block's (or list entry's) `expires_at`.
fn expires(block: &Value) -> DateTime<Utc> {
    time(&block["expires_at"])
}

/// A time as sandcastle writes it: milliseconds, `Z`.
fn timestamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The request id of the destroy queued for `name`'s expiry `block` shows.
fn expiry_id(name: &str, block: &Value) -> String {
    format!("expire+{name}+{}", expires(block).timestamp_millis())
}

/// The line a pass prints when it queues that destroy.
fn expired_line(name: &str, block: &Value) -> String {
    format!(
        "expired {name} at {}: queued destroy, receipt {}",
        block["expires_at"].as_str().unwrap(),
        expiry_id(name, block)
    )
}

/// The receipt of an expiry destroy: sandcastle's own, carrying its expiry.
fn check_expiry_receipt(receipt: &Value, name: &str, seq: u64, expiry: &Value) {
    assert_eq!(receipt["actor"], "sandcastle", "{receipt:#}");
    assert_eq!(receipt["surface"], "reconciler", "{receipt:#}");
    assert_eq!(receipt["op"], "down", "{receipt:#}");
    assert_eq!(receipt["expiry"], *expiry, "{receipt:#}");
    assert_eq!(receipt["handle"], json!({ "name": name, "seq": seq }));
    assert_eq!(receipt["requested"], json!({}));
}

/// Expiry: the TTL of the stand, restarts of `serve` alone.
impl Stack {
    /// Restarts `serve` alone (`scripts/restart-serve.sh`) with the stack's
    /// variables: same data, same instance key.
    fn restart_serve(&mut self) {
        self.out = self.script("restart-serve.sh");
    }

    /// Waits until the time `block` expires at has passed.
    fn past(&self, block: &Value) {
        let at = expires(block);
        let secs = (at - Utc::now()).num_seconds().max(0) as u64 + 60;
        until("the expiry to pass", secs, || {
            (Utc::now() > at).then_some(())
        });
    }

    /// Waits, with a deadline counted from `block`'s expiry, until the
    /// reconciler admitted the destroy of that expiry; its seq.
    fn expiry_seq(&self, name: &str, block: &Value) -> u64 {
        let seq = block["seq"].as_u64().unwrap();
        let secs = (expires(block) - Utc::now()).num_seconds().max(0) as u64 + 180;
        until(&format!("the expiry destroy of {name}"), secs, || {
            let now = self.try_call("get_staging", json!({ "name": name })).ok()?;
            now["result"]["seq"].as_u64().filter(|now| *now > seq)
        })
    }

    /// Adds (`Some`) or removes (`None`) the `TF_VAR_undestroyable` the
    /// `undestroyable` stack needs in the config's `env`; each converge reads
    /// the config when it starts.
    fn undestroyable_var(&self, present: bool) {
        let path = self.data_dir().join("config.yaml");
        let text = std::fs::read_to_string(&path).unwrap();
        let line = "  TF_VAR_undestroyable: \"yes\"\n";
        let text = match present {
            true => text.replacen("env:\n", &format!("env:\n{line}"), 1),
            false => text.replacen(line, "", 1),
        };
        assert_eq!(text.contains(line), present, "{text}");
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, text).unwrap();
        std::fs::rename(tmp, path).unwrap();
    }
}

/// The stand's `limits.stagings`: `SANDCASTLE_STAGINGS` of stack-up (`none`:
/// no key) and of restart-serve.sh, which rewrites it and keeps the TTL.
#[test]
fn the_stand_writes_and_switches_its_staging_limit() {
    let mut stack = Stack::up_vars(
        "limit-stand",
        &[("SANDCASTLE_STAGINGS", "none"), ("SANDCASTLE_TTL", "2h")],
    );
    let config = std::fs::read_to_string(stack.data_dir().join("config.yaml")).unwrap();
    assert!(config.contains("\nlimits: {ttl: 2h}\n"), "{config}");
    assert_eq!(stack.list(), json!([]));
    for (value, line) in [
        ("2", "limits: {stagings: 2, ttl: 2h}"),
        ("0", "limits: {stagings: 0, ttl: 2h}"),
        (
            "18446744073709551615",
            "limits: {stagings: 18446744073709551615, ttl: 2h}",
        ),
        ("007", "limits: {stagings: 7, ttl: 2h}"),
        ("none", "limits: {ttl: 2h}"),
    ] {
        stack
            .vars
            .insert("SANDCASTLE_STAGINGS".into(), value.into());
        stack.restart_serve();
        let config = std::fs::read_to_string(stack.data_dir().join("config.yaml")).unwrap();
        assert!(config.contains(&format!("\n{line}\n")), "{config}");
        assert_eq!(stack.list(), json!([]));
    }
    // A bad value (the whole value is checked; set but empty is no default)
    // is refused by both scripts before anything is written or stopped, also
    // a TTL given with it.
    let path = stack.data_dir().join("config.yaml");
    let config = std::fs::read(&path).unwrap();
    let pid = std::fs::read_to_string(stack.data_dir().join("serve.pid")).unwrap();
    stack.vars.insert("SANDCASTLE_TTL".into(), "30m".into());
    for value in ["two", "", "2\ninvalid", "18446744073709551616", "-1"] {
        stack
            .vars
            .insert("SANDCASTLE_STAGINGS".into(), value.into());
        for script in ["restart-serve.sh", "stack-up.sh"] {
            let refused = stack.run(script);
            assert_eq!(
                refused.status.code(),
                Some(1),
                "{script} {value:?}: {refused:?}"
            );
            assert!(
                String::from_utf8_lossy(&refused.stderr).contains(&format!(
                    "SANDCASTLE_STAGINGS={value} is not a whole number or none"
                )),
                "{script} {value:?}: {refused:?}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), config, "{script} {value:?}");
            let now = std::fs::read_to_string(stack.data_dir().join("serve.pid")).unwrap();
            assert_eq!(now, pid, "{script} {value:?}");
        }
    }
    stack.vars.remove("SANDCASTLE_STAGINGS");
    stack.vars.remove("SANDCASTLE_TTL");
    assert_eq!(stack.list(), json!([]));
}

#[test]
fn expires_at_is_shown_moved_by_a_create_kept_over_a_ttl_change_and_null_once_destroyed() {
    let mut stack = Stack::up_vars("expiry", &[("SANDCASTLE_TTL", "2h")]);
    let ttl = TimeDelta::hours(2);
    let before = Utc::now();
    let first = stack.create("demo", &[]);
    let after = Utc::now();
    let block = stack.staging("demo");
    let at = expires(&block);
    assert!(at >= before + ttl - TimeDelta::milliseconds(1), "{block:#}");
    assert!(at <= after + ttl, "{block:#}");
    let waited = stack.wait_reply("demo", first, 1)["result"].clone();
    assert_eq!(waited["expires_at"], block["expires_at"]);
    assert_eq!(stack.list()[0]["expires_at"], block["expires_at"]);

    // A second create moves it later.
    let second = stack.create("demo", &["hello=feature"]);
    let moved = stack.ready("demo", second);
    assert!(expires(&moved) > at, "{moved:#}");
    assert_eq!(stack.staging("demo")["expires_at"], moved["expires_at"]);
    assert_eq!(stack.list()[0]["expires_at"], moved["expires_at"]);

    // A new TTL, serve alone restarted: the live staging keeps its expiry,
    // the next create gets the new TTL.
    stack.vars.insert("SANDCASTLE_TTL".into(), "30m".into());
    stack.restart_serve();
    let config = std::fs::read_to_string(stack.data_dir().join("config.yaml")).unwrap();
    assert!(
        config.contains("limits: {stagings: 6, ttl: 30m}"),
        "{config}"
    );
    assert_eq!(stack.staging("demo"), moved);
    let before = Utc::now();
    stack.create("next", &[]);
    let after = Utc::now();
    let next = stack.staging("next");
    let ttl = TimeDelta::minutes(30);
    assert!(expires(&next) >= before + ttl - TimeDelta::milliseconds(1));
    assert!(expires(&next) <= after + ttl, "{next:#}");
    let listed = stack.list();
    assert_eq!(listed[0]["expires_at"], moved["expires_at"], "{listed:#}");
    assert_eq!(listed[1]["expires_at"], next["expires_at"], "{listed:#}");

    // Destroyed: no expiry.
    let gone = stack.destroyed("demo");
    assert_eq!(gone["expires_at"], Value::Null);
    assert_eq!(stack.staging("demo")["expires_at"], Value::Null);
    let listed = stack.list();
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed:#}");
    assert_eq!(listed[0]["name"], "next");
}

#[test]
fn an_expired_staging_is_destroyed_by_the_ticking_reconciler() {
    let stack = Stack::up_vars(
        "expire",
        &[
            ("SANDCASTLE_TTL", "90s"),
            ("SANDCASTLE_RECONCILE_EVERY", "2"),
        ],
    );
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    assert_eq!(stack.receipts().len(), 1);

    // No call: the reconciler queues the destroy, which `wait` sees.
    let destroy = stack.expiry_seq("demo", &block);
    assert_eq!(destroy, seq + 1);
    let destroyed = stack.wait("demo", destroy, 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    assert_eq!(destroyed["expires_at"], Value::Null);
    assert_eq!(stack.staging("demo"), destroyed);
    stack.nothing_left("demo");
    assert_eq!(answer(block["urls"]["hello"].as_str().unwrap()), None);
    assert_eq!(stack.list(), json!([]));

    let id = expiry_id("demo", &block);
    let receipts = stack.receipts();
    assert_eq!(receipts.len(), 2, "{receipts:?}");
    assert!(receipts.contains(&id), "{receipts:?}");
    let receipt = stack.receipt(&id, "done");
    check_expiry_receipt(&receipt, "demo", destroy, &block["expires_at"]);
    assert_eq!(stack.journal("demo")["desired"]["seq"], destroy);
}

#[test]
fn on_a_long_tick_one_pass_queues_the_expired_staging_once() {
    let stack = Stack::up_vars(
        "expone",
        &[
            ("SANDCASTLE_TTL", "60s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
        ],
    );
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    // A caller's request id shaped like the expiry's takes nothing from it.
    let user = format!("expire-demo-{}", expires(&block).timestamp_millis());
    let refused = stack.call_err(
        "destroy_staging",
        json!({ "name": "ghost", "request_id": user }),
    );
    assert!(refused.contains("no staging named ghost"), "{refused}");
    stack.past(&block);
    assert_eq!(stack.staging("demo")["seq"], seq);

    let out = stack.pass();
    assert!(
        out.lines().any(|line| line == expired_line("demo", &block)),
        "{out}"
    );
    let again = stack.pass();
    assert!(!again.contains("expired"), "{again}");
    assert_eq!(stack.receipts().len(), 3);
    assert_eq!(stack.receipt(&user, "rejected")["actor"], "sandcastle-dev");
    let destroyed = stack.wait("demo", seq + 1, 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    stack.nothing_left("demo");
    let receipt = stack.receipt(&expiry_id("demo", &block), "done");
    check_expiry_receipt(&receipt, "demo", seq + 1, &block["expires_at"]);
    assert!(!stack.pass().contains("expired"));
    assert_eq!(stack.staging("demo")["seq"], seq + 1);
}

#[test]
fn concurrent_passes_queue_one_destroy_for_an_expiry() {
    let stack = Stack::up_vars(
        "exptwo",
        &[
            ("SANDCASTLE_TTL", "60s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
        ],
    );
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    stack.past(&block);

    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| stack.pass());
        let two = scope.spawn(|| stack.pass());
        (one.join().unwrap(), two.join().unwrap())
    });
    let line = expired_line("demo", &block);
    let queued = format!("{one}{two}").lines().filter(|l| *l == line).count();
    assert_eq!(queued, 1, "{one}\n{two}");
    assert_eq!(stack.receipts().len(), 2);
    assert_eq!(stack.journal("demo")["desired"]["seq"], seq + 1);
    let destroyed = stack.wait("demo", seq + 1, 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    stack.nothing_left("demo");
    assert_eq!(stack.receipts().len(), 2);
}

/// Retries of a failed expiry destroy (milestone 10, part 2).
impl Stack {
    /// Moves the stack repository's `main` to the `undestroyable` stack and
    /// puts its variable into `env` (a create needs it); the original `main`.
    fn undestroyable(&self) -> String {
        let infra = self.sha_in(INFRA, "main");
        self.undestroyable_var(true);
        let undestroyable = self.sha_in(INFRA, "undestroyable");
        self.git_in(INFRA, &["update-ref", "refs/heads/main", &undestroyable]);
        infra
    }

    /// When the last run of `name`'s `seq` ended: its `finished` event.
    fn finished_at(&self, name: &str, seq: u64) -> DateTime<Utc> {
        let logs = self.logs(name, Some(seq));
        let finished = of_kind(&logs, "finished");
        time(&finished.last().unwrap_or_else(|| panic!("{logs:#}"))["at"])
    }

    /// Receipt `id` as stored now.
    fn receipt_now(&self, id: &str) -> Value {
        let path = self.data_dir().join("store/receipts").join(id);
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    /// Runs passes (`scripts/reconcile.sh`) until one queues the expiry
    /// destroy `id` of `name`'s expiry (`block`), due at `due`: a pass that
    /// queues nothing started before `due` and wrote no receipt; the one
    /// that queues it issues it at or after `due`. The receipt.
    fn pass_until_queued(&self, name: &str, block: &Value, id: &str, due: DateTime<Utc>) -> Value {
        let receipts = self.receipts();
        let line = format!(
            "expired {name} at {}: queued destroy, receipt {id}",
            block["expires_at"].as_str().unwrap()
        );
        let deadline = due + TimeDelta::seconds(300);
        loop {
            let started = Utc::now();
            let out = self.pass();
            if out.lines().any(|l| l == line) {
                let receipt = self.receipt_now(id);
                assert!(time(&receipt["issued_at"]) >= due, "due {due}: {receipt:#}");
                return receipt;
            }
            assert!(!out.contains("expired"), "{out}");
            assert!(
                started < due,
                "a pass started at {started}, due {due}, queued nothing: {out}"
            );
            assert_eq!(self.receipts(), receipts);
            assert!(Utc::now() < deadline, "{id} was never queued");
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

/// The request id of retry `attempt` (from 1) of `name`'s expiry `block`.
fn retry_id(name: &str, block: &Value, attempt: u32) -> String {
    format!("{}+{attempt}", expiry_id(name, block))
}

/// Criteria 1–3: an expiry destroy failing twice, each retry queued by the
/// first pass at or after base·2^k from the failed attempt's `finished`,
/// each its own receipt, seq and events; the third ends `destroyed` once
/// the cause is gone, and nothing of the staging is left.
#[test]
fn a_failed_expiry_destroy_is_retried_at_a_growing_interval_until_destroyed() {
    let base = TimeDelta::seconds(12);
    let stack = Stack::up_vars(
        "expretry",
        &[
            ("SANDCASTLE_TTL", "60s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
            ("SANDCASTLE_EXPIRY_RETRY", "12"),
        ],
    );
    assert_eq!(stack.get("SANDCASTLE_EXPIRY_RETRY"), "12");
    stack.undestroyable();
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    stack.undestroyable_var(false);
    stack.past(&block);
    let out = stack.pass();
    assert!(
        out.lines().any(|l| l == expired_line("demo", &block)),
        "{out}"
    );

    let mut ids = vec![expiry_id("demo", &block)];
    for attempt in 0..2u32 {
        let attempt_seq = seq + 1 + u64::from(attempt);
        let failed = stack.wait("demo", attempt_seq, 600);
        assert_eq!(failed["status"], "failed", "{failed:#}");
        assert_eq!(failed["error"]["step"], "destroy", "{failed:#}");
        let id = ids.last().unwrap().clone();
        let receipt = stack.receipt(&id, "done");
        check_expiry_receipt(&receipt, "demo", attempt_seq, &block["expires_at"]);
        // Every attempt's events are readable while the staging lives (read
        // before the next attempt is queued: a destroyed one purges them).
        for earlier in seq + 1..=attempt_seq {
            let logs = stack.logs("demo", Some(earlier));
            let all = kinds(&logs);
            assert!(in_order(&all, &["start", "failed", "finished"]), "{logs:#}");
            assert_eq!(logs["error"]["step"], "destroy", "{logs:#}");
        }
        if attempt == 1 {
            // The cause removed: the next attempt succeeds.
            stack.undestroyable_var(true);
        }
        let due = stack.finished_at("demo", attempt_seq) + base * 2i32.pow(attempt);
        let next = retry_id("demo", &block, attempt + 1);
        let receipt = stack.pass_until_queued("demo", &block, &next, due);
        check_expiry_receipt(&receipt, "demo", attempt_seq + 1, &block["expires_at"]);
        ids.push(next);
    }
    let last = seq + 3;
    let destroyed = stack.wait("demo", last, 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    assert_eq!(destroyed["expires_at"], Value::Null);
    check_expiry_receipt(
        &stack.receipt(&ids[2], "done"),
        "demo",
        last,
        &block["expires_at"],
    );
    stack.nothing_left("demo");
    for attempt_seq in seq + 1..=last {
        let refused = stack.logs_refused("demo", Some(attempt_seq));
        assert!(refused.contains("destroyed"), "{refused}");
    }
    let mut want = ids.clone();
    want.push(
        stack
            .receipts()
            .into_iter()
            .find(|id| !id.starts_with("expire+"))
            .unwrap(),
    );
    want.sort();
    assert_eq!(stack.receipts(), want);
    for _ in 0..2 {
        let out = stack.pass();
        assert!(!out.contains("expired"), "{out}");
    }
    assert_eq!(stack.receipts(), want);
    assert_eq!(stack.journal("demo")["desired"]["seq"], last);
}

/// Criterion 4: a user's create during the retries (the cause still there,
/// the stack's `main` back at its original commit) takes the next seq and
/// ends them; it lives with a new expiry, whose own destroy ends `destroyed`.
#[test]
fn a_create_during_the_retries_ends_them_and_expires_again() {
    let mut stack = Stack::up_vars(
        "expretryup",
        &[
            ("SANDCASTLE_TTL", "60s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
            ("SANDCASTLE_EXPIRY_RETRY", "8"),
        ],
    );
    let infra = stack.undestroyable();
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    stack.undestroyable_var(false);
    stack.past(&block);
    assert!(stack.pass().contains(&expired_line("demo", &block)));
    let failed = stack.wait("demo", seq + 1, 600);
    assert_eq!(failed["status"], "failed", "{failed:#}");
    let due = stack.finished_at("demo", seq + 1) + TimeDelta::seconds(8);
    stack.pass_until_queued("demo", &block, &retry_id("demo", &block, 1), due);
    let failed = stack.wait("demo", seq + 2, 600);
    assert_eq!(failed["status"], "failed", "{failed:#}");

    // A longer TTL for the create, so its expiry is far from the retries'.
    stack.vars.insert("SANDCASTLE_TTL".into(), "180s".into());
    stack.restart_serve();
    stack.git_in(INFRA, &["update-ref", "refs/heads/main", &infra]);
    let create = stack.create("demo", &[]);
    assert_eq!(create, seq + 3);
    let ready = stack.ready("demo", create);
    assert!(expires(&ready) > expires(&block), "{ready:#}");
    let due = stack.finished_at("demo", seq + 2) + TimeDelta::seconds(16);
    until("the next retry's time", 120, || {
        (Utc::now() > due).then_some(())
    });
    let receipts = stack.receipts();
    let out = stack.pass();
    assert!(!out.contains("expired"), "{out}");
    assert_eq!(stack.receipts(), receipts);
    assert!(
        Utc::now() < expires(&ready),
        "checked after its expiry: {ready:#}"
    );
    assert_eq!(stack.staging("demo")["seq"], create);

    stack.past(&ready);
    let out = stack.pass();
    assert!(out.contains(&expired_line("demo", &ready)), "{out}");
    let destroyed = stack.wait("demo", create + 1, 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    let receipt = stack.receipt(&expiry_id("demo", &ready), "done");
    check_expiry_receipt(&receipt, "demo", create + 1, &ready["expires_at"]);
    stack.nothing_left("demo");
    assert_eq!(stack.receipts().len(), 5);
}

/// Criterion 5 and the rule on `needs_attention`: a pass holding retries
/// between their receipts and the journal while users' destroys are
/// admitted, one failing, one ending `needs_attention`: released, both
/// retries are rejected and the users' seqs stay current.
#[test]
fn a_held_retry_is_rejected_after_a_users_destroy() {
    let stack = Stack::up_vars(
        "expretryheld",
        &[
            ("SANDCASTLE_TTL", "60s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
            ("SANDCASTLE_EXPIRY_RETRY", "5"),
        ],
    );
    stack.undestroyable();
    let a = stack.create("fail", &[]);
    let b = stack.create("attn", &["page=feature"]);
    let fail = stack.ready("fail", a);
    let attn = stack.ready("attn", b);
    stack.undestroyable_var(false);
    stack.past(&fail);
    stack.past(&attn);
    let out = stack.pass();
    for (name, block) in [("fail", &fail), ("attn", &attn)] {
        assert!(out.contains(&expired_line(name, block)), "{out}");
    }
    for (name, seq) in [("fail", a + 1), ("attn", b + 1)] {
        assert_eq!(stack.wait(name, seq, 600)["status"], "failed");
    }
    let due = stack
        .finished_at("fail", a + 1)
        .max(stack.finished_at("attn", b + 1))
        + TimeDelta::seconds(5);
    until("both retries to be due", 120, || {
        (Utc::now() > due).then_some(())
    });

    let (fail_retry, attn_retry) = (retry_id("fail", &fail, 1), retry_id("attn", &attn, 1));
    stack.arm("receipt-journal", "hold 1");
    let out = std::thread::scope(|scope| {
        let pass = scope.spawn(|| stack.pass());
        stack.hit("receipt-journal", 1);
        for id in [&fail_retry, &attn_retry] {
            assert_eq!(stack.receipt(id, "received")["handle"], Value::Null);
        }
        // fail: the user's destroy fails (the variable is still removed).
        let handle = stack.call("destroy_staging", json!({ "name": "fail" }));
        assert_eq!(handle["seq"], a + 2);
        let failed = stack.wait("fail", a + 2, 600);
        assert_eq!(failed["status"], "failed", "{failed:#}");
        // attn: its artifact is gone, the user's destroy needs attention.
        stack.delete_artifact(&digest(&attn, "page"));
        let handle = stack.call("destroy_staging", json!({ "name": "attn" }));
        assert_eq!(handle["seq"], b + 2);
        let attention = stack.wait("attn", b + 2, 600);
        assert_eq!(attention["status"], "needs_attention", "{attention:#}");
        stack.release("receipt-journal");
        pass.join().unwrap()
    });
    let refusal = format!(
        "the failed expiry destroy {} of fail is no longer its desired command: seq {}",
        expiry_id("fail", &fail),
        a + 2
    );
    let receipt = stack.receipt(&fail_retry, "rejected");
    assert!(
        receipt["refusal"].as_str().unwrap().starts_with(&refusal),
        "{receipt:#}"
    );
    let refusal = format!("attn needs attention (seq {})", b + 2);
    let receipt = stack.receipt(&attn_retry, "rejected");
    assert!(
        receipt["refusal"].as_str().unwrap().starts_with(&refusal),
        "{receipt:#}"
    );
    for id in [&fail_retry, &attn_retry] {
        assert!(
            out.contains(&format!("resumed receipt {id}: refused: ")),
            "{out}"
        );
        assert_eq!(stack.receipt_now(id)["handle"], Value::Null);
    }
    let receipts = stack.receipts();
    let out = stack.pass();
    assert!(!out.contains("expired"), "{out}");
    assert_eq!(stack.receipts(), receipts);
    assert_eq!(stack.journal("fail")["desired"]["seq"], a + 2);
    assert_eq!(stack.journal("attn")["desired"]["seq"], b + 2);
    assert_eq!(stack.staging("fail")["status"], "failed");
    assert_eq!(stack.staging("attn")["status"], "needs_attention");
}

/// Criteria 6 and 7: a retry killed between its receipt and the journal is
/// admitted by a later pass at exactly one new seq; two concurrent passes
/// queue the next attempt once.
#[test]
fn a_killed_retry_and_concurrent_passes_each_make_one_attempt() {
    let stack = Stack::up_vars(
        "expretrykill",
        &[
            ("SANDCASTLE_TTL", "60s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
            ("SANDCASTLE_EXPIRY_RETRY", "5"),
        ],
    );
    stack.undestroyable();
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    stack.undestroyable_var(false);
    stack.past(&block);
    assert!(stack.pass().contains(&expired_line("demo", &block)));
    assert_eq!(stack.wait("demo", seq + 1, 600)["status"], "failed");
    let due = stack.finished_at("demo", seq + 1) + TimeDelta::seconds(5);
    until("the retry to be due", 120, || {
        (Utc::now() > due).then_some(())
    });

    stack.arm("receipt-journal", "kill 1");
    let (ok, out) = stack.reconcile();
    assert!(!ok, "{out}");
    let retry = retry_id("demo", &block, 1);
    assert_eq!(stack.receipt(&retry, "received")["handle"], Value::Null);
    assert_eq!(stack.journal("demo")["desired"]["seq"], seq + 1);
    let out = stack.pass();
    assert!(!out.contains("expired"), "{out}");
    assert!(
        out.contains(&format!("resumed receipt {retry}: demo seq {}", seq + 2)),
        "{out}"
    );
    assert_eq!(stack.wait("demo", seq + 2, 600)["status"], "failed");
    check_expiry_receipt(
        &stack.receipt(&retry, "done"),
        "demo",
        seq + 2,
        &block["expires_at"],
    );
    assert_eq!(stack.receipts().len(), 3);

    stack.undestroyable_var(true);
    let due = stack.finished_at("demo", seq + 2) + TimeDelta::seconds(10);
    until("the next retry to be due", 120, || {
        (Utc::now() > due).then_some(())
    });
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| stack.pass());
        let two = scope.spawn(|| stack.pass());
        (one.join().unwrap(), two.join().unwrap())
    });
    let next = retry_id("demo", &block, 2);
    let line = format!(
        "expired demo at {}: queued destroy, receipt {next}",
        block["expires_at"].as_str().unwrap()
    );
    let queued = format!("{one}{two}").lines().filter(|l| *l == line).count();
    assert_eq!(queued, 1, "{one}\n{two}");
    assert_eq!(stack.receipts().len(), 4);
    assert_eq!(stack.journal("demo")["desired"]["seq"], seq + 3);
    let destroyed = stack.wait("demo", seq + 3, 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    stack.nothing_left("demo");
    assert_eq!(stack.receipts().len(), 4);
}

#[test]
fn a_create_during_a_held_expiry_destroy_wins_and_expires_again() {
    let stack = Stack::up_vars(
        "exphold",
        &[
            ("SANDCASTLE_TTL", "90s"),
            ("SANDCASTLE_RECONCILE_EVERY", "2"),
        ],
    );
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    stack.arm("destroy", "hold 1");
    stack.hit("destroy", 1);
    let destroy = stack.staging("demo")["seq"].as_u64().unwrap();
    assert_eq!(destroy, seq + 1);

    let create = stack.create("demo", &["hello=feature"]);
    assert_eq!(create, destroy + 1);
    stack.release("destroy");
    let ready = stack.ready("demo", create);
    assert!(expires(&ready) > expires(&block), "{ready:#}");
    let receipt = stack.receipt(&expiry_id("demo", &block), "superseded");
    check_expiry_receipt(&receipt, "demo", destroy, &block["expires_at"]);
    assert_eq!(receipt["superseded_by"], create);

    let again = stack.expiry_seq("demo", &ready);
    assert_eq!(again, create + 1);
    let destroyed = stack.wait("demo", again, 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    stack.nothing_left("demo");
}

#[test]
fn an_expiry_receipt_stuck_before_the_journal_is_rejected_after_a_create() {
    let stack = Stack::up_vars(
        "expstale",
        &[
            ("SANDCASTLE_TTL", "60s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
        ],
    );
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    stack.past(&block);
    let id = expiry_id("demo", &block);

    // A pass stops between the expiry's receipt and the journal; a create wins.
    stack.arm("receipt-journal", "hold 1");
    let (create, ready) = std::thread::scope(|scope| {
        let pass = scope.spawn(|| stack.reconcile());
        let (pid, _) = stack.hit("receipt-journal", 1);
        assert_eq!(stack.receipt(&id, "received")["handle"], Value::Null);
        let create = stack.create("demo", &[]);
        let ready = stack.ready("demo", create);
        let killed = Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .unwrap();
        assert!(killed.success());
        let (ok, _) = pass.join().unwrap();
        assert!(!ok);
        (create, ready)
    });
    assert_eq!(create, seq + 1);
    assert!(expires(&ready) > expires(&block), "{ready:#}");

    // A later pass resumes the receipt: refused, naming the expiry that changed.
    let refusal = format!(
        "the expiry {} of demo changed: expires_at is now {}",
        block["expires_at"].as_str().unwrap(),
        ready["expires_at"].as_str().unwrap()
    );
    let out = stack.pass();
    assert!(
        out.contains(&format!("resumed receipt {id}: refused: {refusal}")),
        "{out}"
    );
    let receipt = stack.receipt(&id, "rejected");
    assert_eq!(receipt["refusal"], refusal.as_str());
    assert_eq!(receipt["actor"], "sandcastle");
    assert_eq!(receipt["handle"], Value::Null);
    assert_eq!(stack.ready("demo", create), ready);
    assert_eq!(stack.journal("demo")["desired"]["seq"], create);
    assert!(!stack.pass().contains("expired"));
}

#[test]
fn an_expiry_destroy_in_the_journal_before_a_create_is_settled_superseded() {
    let stack = Stack::up_vars(
        "expswap",
        &[
            ("SANDCASTLE_TTL", "60s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
        ],
    );
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    stack.past(&block);
    let id = expiry_id("demo", &block);

    // The expiry destroy entered the journal, its receipt not yet settled,
    // when a create wins.
    stack.arm("journal-receipt", "hold 1");
    let (create, out) = std::thread::scope(|scope| {
        let pass = scope.spawn(|| stack.pass());
        stack.hit("journal-receipt", 1);
        assert_eq!(stack.journal("demo")["desired"]["seq"], seq + 1);
        let create = stack.create("demo", &["hello=feature"]);
        stack.release("journal-receipt");
        (create, pass.join().unwrap())
    });
    assert_eq!(create, seq + 2);
    assert!(
        out.contains(&format!("resumed receipt {id}: demo seq {}", seq + 1)),
        "{out}"
    );
    let receipt = stack.receipt(&id, "superseded");
    check_expiry_receipt(&receipt, "demo", seq + 1, &block["expires_at"]);
    assert_eq!(receipt["superseded_by"], create);
    let ready = stack.ready("demo", create);
    assert!(expires(&ready) > expires(&block), "{ready:#}");
    assert_eq!(stack.journal("demo")["desired"]["seq"], create);
    assert_eq!(stack.receipts().len(), 3);
    assert!(!stack.pass().contains("expired"));
}

/// The sandcastle of milestone 5 (commit 81196e0), built by
/// `scripts/build-milestone-5.sh` into a directory it reuses.
fn milestone_5_binary() -> String {
    earlier_binary("build-milestone-5.sh")
}

/// The binary an earlier milestone's build script (`build-milestone-<N>.sh`)
/// built into a directory it reuses.
fn earlier_binary(script: &str) -> String {
    let root = root();
    let mut command = Command::new(root.join("scripts").join(script));
    command
        .current_dir(&root)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", std::env::var("HOME").unwrap());
    for var in [
        "XDG_CACHE_HOME",
        "SANDCASTLE_M5_DIR",
        "SANDCASTLE_M6_DIR",
        "SANDCASTLE_M7_DIR",
        "SANDCASTLE_M8_DIR",
        "SANDCASTLE_M9_DIR",
        "SANDCASTLE_M10_DIR",
        "CARGO_HOME",
        "RUSTUP_HOME",
    ] {
        if let Ok(value) = std::env::var(var) {
            command.env(var, value);
        }
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{script} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

#[test]
fn a_staging_of_milestone_5_expires_from_its_last_create_and_is_destroyed_by_this_build() {
    let bin = milestone_5_binary();
    let mut stack = Stack::up_vars(
        "release",
        &[
            ("SANDCASTLE_ASSETS", "none"),
            ("SANDCASTLE_BIN", &bin),
            ("SANDCASTLE_TTL", "150s"),
            ("SANDCASTLE_RECONCILE_EVERY", "2"),
        ],
    );
    // Two creates admitted by milestone 5's serve: no expiry written.
    for id in ["m5-first", "m5-second"] {
        let handle = stack.call(
            "create_staging",
            json!({ "name": "demo", "request_id": id }),
        );
        stack.ready("demo", handle["seq"].as_u64().unwrap());
    }
    assert_eq!(stack.staging("demo")["expires_at"], Value::Null);
    assert_eq!(stack.journal("demo")["expires_at"], Value::Null);
    let issued = time(&stack.receipt("m5-second", "done")["issued_at"]);

    // This build's serve on the same data and instance key.
    stack.vars.remove("SANDCASTLE_BIN");
    stack.restart_serve();
    let block = stack.staging("demo");
    assert_eq!(block["seq"], 2);
    assert_eq!(
        block["expires_at"],
        timestamp(issued + TimeDelta::seconds(150)).as_str(),
        "{block:#}"
    );

    let destroy = stack.expiry_seq("demo", &block);
    assert_eq!(destroy, 3);
    let destroyed = stack.wait("demo", destroy, 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    stack.nothing_left("demo");
    assert_eq!(stack.list(), json!([]));
    let receipt = stack.receipt(&expiry_id("demo", &block), "done");
    check_expiry_receipt(&receipt, "demo", destroy, &block["expires_at"]);
    assert_eq!(stack.receipts().len(), 3);
}

#[test]
fn an_expiry_destroy_carried_out_by_a_milestone_5_execution_keeps_its_expiry() {
    let bin = milestone_5_binary();
    let mut stack = Stack::up_vars(
        "midrelease",
        &[
            ("SANDCASTLE_ASSETS", "none"),
            ("SANDCASTLE_BIN", &bin),
            ("SANDCASTLE_TTL", "60s"),
            ("SANDCASTLE_RECONCILE_EVERY", "2"),
        ],
    );
    let first = stack.call(
        "create_staging",
        json!({ "name": "demo", "request_id": "m5-first" }),
    );
    stack.ready("demo", first["seq"].as_u64().unwrap());
    // Milestone 5's execution of the second create holds at `probe`.
    stack.arm("probe", "hold 1");
    stack.call(
        "create_staging",
        json!({ "name": "demo", "request_id": "m5-second" }),
    );
    stack.hit("probe", 1);
    let issued = time(&stack.receipt("m5-second", "admitted")["issued_at"]);

    // This build's serve queues the expiry destroy; the old execution, still
    // holding the lease, carries it out and settles its receipt.
    stack.vars.remove("SANDCASTLE_BIN");
    stack.restart_serve();
    let block = stack.staging("demo");
    assert_eq!(block["seq"], 2);
    assert_eq!(
        block["expires_at"],
        timestamp(issued + TimeDelta::seconds(60)).as_str(),
        "{block:#}"
    );
    let destroy = stack.expiry_seq("demo", &block);
    assert_eq!(destroy, 3);
    stack.release("probe");
    let destroyed = stack.wait("demo", destroy, 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    stack.nothing_left("demo");
    assert_eq!(stack.receipt("m5-second", "superseded")["superseded_by"], 3);

    // The ticking reconciler gives back the expiry the old schema dropped.
    let id = expiry_id("demo", &block);
    let receipt = until("the expiry receipt to carry its expiry", 120, || {
        let receipt = stack.receipt(&id, "done");
        (receipt["expiry"] == block["expires_at"]).then_some(receipt)
    });
    check_expiry_receipt(&receipt, "demo", destroy, &block["expires_at"]);
    assert_eq!(stack.receipts().len(), 3);
}

/// The stand's IaC release source (milestone 7).
impl Stack {
    /// The fake release server's requests per version (`/counts`).
    fn release_counts(&self) -> Value {
        let url = format!("{}/counts", self.get("SANDCASTLE_RELEASES_URL"));
        client().get(url).send().unwrap().json().unwrap()
    }

    /// The `SANDCASTLE_IAC_RELEASES` the running `serve` was started with.
    fn serve_releases(&self) -> String {
        self.serve_env("SANDCASTLE_IAC_RELEASES")
    }

    /// A variable of the running `serve`'s environment.
    fn serve_env(&self, var: &str) -> String {
        let pid = std::fs::read_to_string(self.data_dir().join("serve.pid")).unwrap();
        let environ = std::fs::read(format!("/proc/{}/environ", pid.trim())).unwrap();
        let prefix = format!("{var}=");
        String::from_utf8_lossy(&environ)
            .split('\0')
            .find_map(|value| value.strip_prefix(&prefix))
            .unwrap_or_else(|| panic!("serve has no {var}"))
            .to_string()
    }
}

#[test]
fn the_release_source_is_chosen_at_start_and_switched_by_a_restart_of_serve() {
    use sha2::{Digest, Sha256};
    // A shared release directory that does not exist: nothing real is served.
    let none = std::env::temp_dir().join(format!("sandcastle-no-releases-{}", std::process::id()));
    let mut stack = Stack::up_vars(
        "releases",
        &[
            ("SANDCASTLE_RELEASE_SOURCE", "fake"),
            ("SANDCASTLE_TOFU_RELEASES_DIR", none.to_str().unwrap()),
        ],
    );
    let fake = stack.get("SANDCASTLE_RELEASES_URL").to_string();
    assert_eq!(stack.get("SANDCASTLE_RELEASE_SOURCE"), fake);
    assert_eq!(stack.serve_releases(), fake);
    assert_eq!(stack.release_counts(), json!({}));
    let config = std::fs::read_to_string(stack.data_dir().join("config.yaml")).unwrap();
    assert!(
        config.contains(r#"iac: {binary: "tofu", version: "1.13.11"}"#),
        "{config}"
    );

    let get = |path: String| client().get(format!("{fake}{path}")).send().unwrap();
    for (version, matching) in [("9.9.8-synthetic", true), ("9.9.9-mismatch", false)] {
        let sums = get(format!(
            "/v{version}/{}",
            sandcastle_iac::sums_name(version)
        ));
        assert_eq!(sums.status(), 200);
        let sums = sums.text().unwrap();
        let name = sandcastle_iac::archive_name(version);
        let archive = get(format!("/v{version}/{name}")).bytes().unwrap();
        let digest: String = Sha256::digest(&archive)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            sums.contains(&format!("{digest}  {name}\n")),
            matching,
            "{sums}"
        );
        assert!(sums.contains(&format!("  {name}\n")), "{sums}");
    }
    assert_eq!(
        get("/v1.12.13/tofu_1.12.13_SHA256SUMS".into()).status(),
        404
    );
    // A file name the server rejects is counted too.
    assert_eq!(get("/v1.12.13/missing+asset.tar.gz".into()).status(), 404);
    let counts = json!({ "1.12.13": 2, "9.9.8-synthetic": 2, "9.9.9-mismatch": 2 });
    assert_eq!(stack.release_counts(), counts);

    // Switched by restart-serve.sh; the release server and its counts stay.
    stack
        .vars
        .insert("SANDCASTLE_RELEASE_SOURCE".into(), "unreachable".into());
    stack.restart_serve();
    assert_eq!(stack.get("SANDCASTLE_RELEASE_SOURCE"), "http://127.0.0.1:1");
    assert_eq!(stack.serve_releases(), "http://127.0.0.1:1");
    assert_eq!(stack.get("SANDCASTLE_RELEASES_URL"), fake);
    assert_eq!(stack.release_counts(), counts);
    // Without the variable the source is kept.
    stack.vars.remove("SANDCASTLE_RELEASE_SOURCE");
    stack.restart_serve();
    assert_eq!(stack.serve_releases(), "http://127.0.0.1:1");
    // A URL of its own, in a UTF-8 locale; no empty host, no second line.
    stack.vars.insert("LC_ALL".into(), "en_US.UTF-8".into());
    let custom = "http://127.0.0.1:1/mirror/releases";
    stack
        .vars
        .insert("SANDCASTLE_RELEASE_SOURCE".into(), custom.into());
    stack.restart_serve();
    assert_eq!(stack.serve_releases(), custom);
    for bad in ["https://", "http://127.0.0.1:1\nhttp://127.0.0.1:2"] {
        stack
            .vars
            .insert("SANDCASTLE_RELEASE_SOURCE".into(), bad.into());
        for script in ["restart-serve.sh", "stack-up.sh"] {
            assert!(!stack.run(script).status.success(), "{script} took {bad:?}");
        }
    }
    assert_eq!(stack.serve_releases(), custom);
    stack.vars.remove("LC_ALL");
    stack
        .vars
        .insert("SANDCASTLE_RELEASE_SOURCE".into(), "fake".into());
    stack.restart_serve();
    assert_eq!(stack.serve_releases(), fake);
    stack.vars.remove("SANDCASTLE_RELEASE_SOURCE");
    stack.script("reconcile.sh");

    // stack-up restarts a dead fake release server and moves serve onto it.
    let data = stack.data_dir();
    let pid = |name: &str| -> u32 {
        let file = data.join(format!("{name}.pid"));
        std::fs::read_to_string(file)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    };
    let serve = pid("serve");
    kill_group(pid("releases"));
    stack.out = stack.script("stack-up.sh");
    let moved = stack.get("SANDCASTLE_RELEASES_URL").to_string();
    assert_ne!(pid("serve"), serve, "serve was restarted");
    assert_eq!(stack.get("SANDCASTLE_RELEASE_SOURCE"), moved);
    assert_eq!(stack.serve_releases(), moved);
    let kept = std::fs::read_to_string(stack.data_dir().join("iac-releases")).unwrap();
    assert_eq!(kept, moved);
    assert_eq!(
        client()
            .get(format!("{moved}/counts"))
            .send()
            .unwrap()
            .status(),
        200
    );

    // A value that would break the YAML line, or an unreadable config, is
    // refused and the config is kept.
    let config = stack.data_dir().join("config.yaml");
    let before = std::fs::read_to_string(&config).unwrap();
    stack
        .vars
        .insert("SANDCASTLE_IAC_VERSION".into(), "1.12.13\n\"".into());
    for script in ["set-iac.sh", "stack-up.sh"] {
        assert!(!stack.run(script).status.success(), "{script}");
    }
    stack
        .vars
        .insert("SANDCASTLE_IAC_VERSION".into(), "1.12.13".into());
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |m| std::fs::set_permissions(&config, std::fs::Permissions::from_mode(m));
        mode(0o000).unwrap();
        let refused = !stack.run("set-iac.sh").status.success();
        mode(0o644).unwrap();
        assert!(refused, "set-iac.sh replaced an unreadable config");
    }
    assert_eq!(std::fs::read_to_string(&config).unwrap(), before);

    // `iac` is rewritten on the running stand, bad values included.
    stack
        .vars
        .insert("SANDCASTLE_IAC_VERSION".into(), "1.12.13".into());
    stack
        .vars
        .insert("SANDCASTLE_IAC_BINARY".into(), "terraform".into());
    stack.script("set-iac.sh");
    let config = std::fs::read_to_string(stack.data_dir().join("config.yaml")).unwrap();
    assert!(
        config.contains(r#"iac: {binary: "terraform", version: "1.12.13"}"#),
        "{config}"
    );
    stack
        .vars
        .insert("SANDCASTLE_IAC_VERSION".into(), "none".into());
    stack.script("set-iac.sh");
    let config = std::fs::read_to_string(stack.data_dir().join("config.yaml")).unwrap();
    assert!(!config.contains("iac:"), "{config}");
}

#[test]
fn a_converge_carrying_on_past_a_switch_of_the_release_source_uses_the_new_one() {
    let mut stack = Stack::up_vars("relhold", &[("SANDCASTLE_RELEASE_SOURCE", "fake")]);
    stack.arm("probe", "hold 1");
    stack.create("demo", &[]);
    stack.hit("probe", 1);
    // A version not cached, the source made unreachable: what the held
    // execution reads when it carries on to the next create.
    stack.vars.extend([
        ("SANDCASTLE_RELEASE_SOURCE".into(), "unreachable".into()),
        ("SANDCASTLE_IAC_VERSION".into(), "1.12.13".into()),
    ]);
    stack.restart_serve();
    stack.vars.remove("SANDCASTLE_IAC_VERSION");
    let seq = stack.create("demo", &["hello=feature"]);
    stack.release("probe");
    let block = stack.reaches("demo", "failed");
    assert_eq!(block["seq"], seq, "{block:#}");
    let message = block["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("tofu 1.12.13") && message.contains("http://127.0.0.1:1"),
        "{block:#}"
    );
    assert!(message.contains("could not be reached"), "{block:#}");
    assert_eq!(
        stack.executions("demo", seq),
        0,
        "the held execution carried on"
    );
    assert_eq!(stack.release_counts(), json!({}));
    assert!(containers(stack.instance(), Some("demo")).len() == STAGING_CONTAINERS);
}

#[test]
fn fetch_tofu_release_takes_only_a_complete_release() {
    let dir = std::env::temp_dir().join(format!("sandcastle-fetch-{}", std::process::id()));
    let release = dir.join("v1.12.13");
    std::fs::create_dir_all(&release).unwrap();
    let archive = sandcastle_iac::archive_name("1.12.13");
    std::fs::write(release.join(&archive), "archive").unwrap();
    let fetch = || {
        Command::new(root().join("scripts/fetch-tofu-release.sh"))
            .env("SANDCASTLE_TOFU_RELEASES_DIR", &dir)
            // No request leaves the machine: any download is refused.
            .env("https_proxy", "http://127.0.0.1:1")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .output()
            .unwrap()
    };
    // The archive alone is no release: it is fetched (and fails here).
    let partial = fetch();
    assert!(!partial.status.success());
    assert!(String::from_utf8_lossy(&partial.stderr).contains("fetching"));
    // Both files: taken as they are, nothing fetched.
    std::fs::write(release.join(sandcastle_iac::sums_name("1.12.13")), "sums").unwrap();
    let complete = fetch();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(complete.status.success());
    assert_eq!(
        String::from_utf8_lossy(&complete.stdout).trim(),
        release.to_str().unwrap()
    );
    assert!(!String::from_utf8_lossy(&complete.stderr).contains("fetching"));
}

/// Two fetches of one release into an empty shared directory at once (each
/// request slowed, so they overlap): both succeed, and the source served one
/// request per file.
#[test]
fn concurrent_fetches_of_a_release_fetch_it_once() {
    use sandcastle_iac::fake::SYNTHETIC;
    let dir = std::env::temp_dir().join(format!("sandcastle-fetch-once-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let curl = Command::new("sh")
        .args(["-c", "command -v curl"])
        .output()
        .unwrap();
    let curl = String::from_utf8(curl.stdout).unwrap();
    std::fs::write(
        bin.join("curl"),
        format!("#!/bin/sh\nsleep 1\nexec {} \"$@\"\n", curl.trim()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(bin.join("curl"), std::fs::Permissions::from_mode(0o755)).unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let own = dir.join("own");
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                sandcastle_iac::fake::serve(&own, &[], listener, || Ok(ready_tx.send(())?))
                    .await
                    .unwrap();
            })
    });
    ready_rx.recv().unwrap();

    let shared = dir.join("shared");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let fetches: Vec<_> = (0..2)
        .map(|_| {
            Command::new(root().join("scripts/fetch-tofu-release.sh"))
                .arg(SYNTHETIC)
                .env("SANDCASTLE_TOFU_RELEASES_DIR", &shared)
                .env("SANDCASTLE_FETCH_FROM", &base)
                .env("PATH", &path)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for fetch in fetches {
        let output = fetch.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            shared.join(format!("v{SYNTHETIC}")).to_str().unwrap()
        );
    }
    let counts: Value = reqwest::blocking::get(format!("{base}/counts"))
        .unwrap()
        .json()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(counts[SYNTHETIC], 2, "one request per file: {counts}");
}

/// The real assets of OpenTofu release `version`, fetched once into the
/// shared directory every stand's fake release server serves
/// (`scripts/fetch-tofu-release.sh`); the entry of its archive in its
/// `SHA256SUMS`.
fn real_release(version: &str) -> String {
    let output = Command::new(root().join("scripts/fetch-tofu-release.sh"))
        .arg(version)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "fetch-tofu-release.sh failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let dir = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    let sums = std::fs::read_to_string(dir.join(sandcastle_iac::sums_name(version))).unwrap();
    let archive = sandcastle_iac::archive_name(version);
    sums.lines()
        .find_map(|line| line.strip_suffix(&format!("  {archive}")))
        .unwrap_or_else(|| panic!("no entry for {archive}: {sums}"))
        .to_string()
}

/// `{binary: tofu, version}` as a result block names it.
fn tofu(version: &str) -> Value {
    json!({ "binary": "tofu", "version": version })
}

/// IaC versions on the stand (milestone 7).
impl Stack {
    /// The default binary (`SANDCASTLE_TOFU`) `serve` and its converges run.
    fn default_tofu(&self) -> String {
        self.serve_env("SANDCASTLE_TOFU")
    }

    /// Rewrites the config's `iac` version on the running stand
    /// (`scripts/set-iac.sh`; `none` removes the key).
    fn set_iac(&mut self, version: &str) {
        self.vars
            .insert("SANDCASTLE_IAC_VERSION".into(), version.into());
        self.script("set-iac.sh");
        self.vars.remove("SANDCASTLE_IAC_VERSION");
    }

    /// Switches the release source with `scripts/restart-serve.sh`.
    fn switch_source(&mut self, source: &str) {
        self.vars
            .insert("SANDCASTLE_RELEASE_SOURCE".into(), source.into());
        self.restart_serve();
        self.vars.remove("SANDCASTLE_RELEASE_SOURCE");
    }

    fn iac_cache(&self) -> PathBuf {
        self.data_dir().join("iac-cache")
    }

    /// What the IaC cache holds: published versions, and any private
    /// directory a download left.
    fn cached(&self) -> Vec<String> {
        let mut names: Vec<String> = match std::fs::read_dir(self.iac_cache()) {
            Ok(entries) => entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        names
    }

    /// The cached binary of `version`.
    fn cached_tofu(&self, version: &str) -> String {
        let path = self.iac_cache().join(version).join("tofu");
        path.to_string_lossy().into_owned()
    }

    /// The converge logs of seq `seq` of staging `name`.
    fn seq_logs(&self, name: &str, seq: u64) -> String {
        let prefix = format!("converge-{name}-{seq}-");
        let mut text = String::new();
        for entry in std::fs::read_dir(self.data_dir().join("logs")).unwrap() {
            let path = entry.unwrap().path();
            if path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&prefix)
            {
                text.push_str(&std::fs::read_to_string(path).unwrap_or_default());
            }
        }
        text
    }

    /// The `terraform_version` of staging `name`'s state file.
    fn state_version(&self, name: &str) -> Value {
        let path = self
            .data_dir()
            .join("state")
            .join(name)
            .join("terraform.tfstate");
        let state: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        state["terraform_version"].clone()
    }

    /// The `iac` of the bundle the journal names last good.
    fn bundle_iac(&self, name: &str) -> Value {
        let journal = self.journal(name);
        let digest = journal["bundles"]["last_good"].as_str().unwrap();
        let path = self
            .data_dir()
            .join("store/bundles")
            .join(name)
            .join(digest);
        bundle_contents(&path).1["iac"].clone()
    }

    /// The requests the fake release server received for `version`.
    fn requests(&self, version: &str) -> u64 {
        self.release_counts()[version].as_u64().unwrap_or(0)
    }

    /// Waits for seq `seq` of `name` to end `failed`; its error message.
    fn failed_with(&self, name: &str, seq: u64) -> String {
        let block = self.wait(name, seq, 600);
        assert_eq!(block["status"], "failed", "{block:#}");
        block["error"]["message"].as_str().unwrap().to_string()
    }
}

/// Checks that seq `seq` of `name` ran `step` with `binary` at `version`,
/// and how it got it (`origin`: the start of what follows the version).
fn ran_with(stack: &Stack, name: &str, seq: u64, step: &str, version: &str, origin: &str) {
    let log = stack.seq_logs(name, seq);
    let line = format!("converge {name}: {step} with tofu {version}: {origin}");
    assert!(log.contains(&line), "no {line:?} in {log}");
}

/// Checks that seq `seq` of `name` spawned `executable` for `subcommand`.
fn spawned(stack: &Stack, name: &str, seq: u64, executable: &str, subcommand: &str) {
    let log = stack.seq_logs(name, seq);
    let line = format!("iac: running {executable} {subcommand}\n");
    assert!(log.contains(&line), "no {line:?} in {log}");
}

#[test]
fn the_default_binary_runs_with_no_request_and_destroys_after_a_version_change() {
    let mut stack = Stack::up_vars(
        "iacdefault",
        &[
            ("SANDCASTLE_RELEASE_SOURCE", "fake"),
            ("SANDCASTLE_TTL", "240s"),
        ],
    );
    let default = stack.default_tofu();
    let the_default = format!("the default binary {default}\n");
    // Each staging is checked right after its run, well before its expiry
    // destroy (a slow, loaded run once let it start first).
    let check = |stack: &Stack, name: &str, seq: u64| {
        let block = stack.ready(name, seq);
        assert_eq!(block["iac"], tofu("1.13.11"), "{block:#}");
        assert_eq!(stack.staging(name)["iac"], tofu("1.13.11"));
        ran_with(stack, name, seq, "apply", "1.13.11", &the_default);
        spawned(stack, name, seq, &default, "apply");
        assert_eq!(stack.state_version(name), "1.13.11");
        assert_eq!(stack.bundle_iac(name), tofu("1.13.11"));
        block
    };
    // `iac` at the default binary's own version, then no `iac` at all.
    let a = stack.create("aa", &[]);
    let a_block = check(&stack, "aa", a);
    stack.set_iac("none");
    let b = stack.create("bb", &[]);
    let b_block = check(&stack, "bb", b);
    assert_eq!(stack.release_counts(), json!({}));

    // The config moved to another version: both expire and are destroyed
    // with the version their bundles recorded.
    stack.set_iac("1.12.13");
    for (name, block) in [("aa", &a_block), ("bb", &b_block)] {
        let seq = stack.expiry_seq(name, block);
        let destroyed = stack.wait(name, seq, 600);
        assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
        assert_eq!(destroyed["iac"], tofu("1.13.11"), "{destroyed:#}");
        ran_with(&stack, name, seq, "destroy", "1.13.11", &the_default);
        spawned(&stack, name, seq, &default, "destroy");
        stack.nothing_left(name);
    }
    assert_eq!(stack.release_counts(), json!({}));

    // A destroy failing after its version was obtained but before any IaC
    // ran names no `iac`; one failing in a spawned tofu names it.
    stack.set_iac("1.13.11");
    let c = stack.create("cc", &[]);
    stack.ready("cc", c);
    let state = stack.data_dir().join("state/cc");
    let saved = stack.data_dir().join("state/cc.saved");
    std::fs::rename(&state, &saved).unwrap();
    std::fs::write(&state, "not a directory").unwrap();
    let destroy = |stack: &Stack| {
        let handle = stack.call("destroy_staging", json!({ "name": "cc" }));
        let seq = handle["seq"].as_u64().unwrap();
        stack.failed_with("cc", seq);
        (seq, stack.staging("cc"))
    };
    let (seq, block) = destroy(&stack);
    assert!(block["iac"].is_null(), "{block:#}");
    assert!(!stack.seq_logs("cc", seq).contains("iac: running"));
    std::fs::remove_file(&state).unwrap();
    std::fs::rename(&saved, &state).unwrap();
    let tfstate = state.join("terraform.tfstate");
    let kept = std::fs::read(&tfstate).unwrap();
    std::fs::write(&tfstate, "not a state").unwrap();
    let (seq, block) = destroy(&stack);
    assert_eq!(block["iac"], tofu("1.13.11"), "{block:#}");
    spawned(&stack, "cc", seq, &default, "init");
    std::fs::write(&tfstate, kept).unwrap();
    let block = stack.destroyed("cc");
    assert_eq!(block["iac"], tofu("1.13.11"), "{block:#}");
    assert_eq!(stack.release_counts(), json!({}));
}

#[test]
fn a_configured_version_is_downloaded_once_and_each_destroy_runs_the_recorded_one() {
    let sum = real_release("1.12.13");
    let mut stack = Stack::up_vars("iacversions", &[("SANDCASTLE_RELEASE_SOURCE", "fake")]);
    let fake = stack.get("SANDCASTLE_RELEASES_URL").to_string();
    let default = stack.default_tofu();
    let the_default = format!("the default binary {default}\n");
    let cached = stack.cached_tofu("1.12.13");
    let archive = sandcastle_iac::archive_name("1.12.13");
    let downloaded = format!(
        "downloaded {fake}/v1.12.13/{archive}, archive SHA-256 {sum} verified against its \
         SHA256SUMS entry; cached {cached}\n"
    );
    let from_cache = format!("cached {cached}, verified\n");
    let old = stack.create("old", &[]);
    stack.ready("old", old);

    // Applied with the configured version: downloaded once, verified.
    stack.set_iac("1.12.13");
    let a = stack.create("aa", &[]);
    let block = stack.ready("aa", a);
    assert_eq!(block["iac"], tofu("1.12.13"), "{block:#}");
    assert_eq!(stack.state_version("aa"), "1.12.13");
    assert_eq!(stack.bundle_iac("aa"), tofu("1.12.13"));
    ran_with(&stack, "aa", a, "apply", "1.12.13", &downloaded);
    spawned(&stack, "aa", a, &cached, "apply");
    assert_eq!(stack.requests("1.12.13"), 2, "its sums and its archive");
    assert_eq!(stack.cached(), ["1.12.13"]);

    // The next staging takes it from the cache.
    let b = stack.create("bb", &[]);
    let block = stack.ready("bb", b);
    assert_eq!(block["iac"], tofu("1.12.13"), "{block:#}");
    ran_with(&stack, "bb", b, "apply", "1.12.13", &from_cache);
    assert!(!stack.seq_logs("bb", b).contains("downloaded"));
    assert_eq!(stack.state_version("bb"), "1.12.13");
    assert_eq!(stack.requests("1.12.13"), 2);

    // The staging of the default version is destroyed with it.
    let block = stack.destroyed("old");
    assert_eq!(block["iac"], tofu("1.13.11"), "{block:#}");
    let seq = block["seq"].as_u64().unwrap();
    ran_with(&stack, "old", seq, "destroy", "1.13.11", &the_default);
    spawned(&stack, "old", seq, &default, "destroy");

    // An update across a version change applies with the newer one.
    stack.set_iac("1.13.11");
    let again = stack.create("aa", &[]);
    let block = stack.ready("aa", again);
    assert_eq!(block["iac"], tofu("1.13.11"), "{block:#}");
    ran_with(&stack, "aa", again, "apply", "1.13.11", &the_default);
    assert_eq!(stack.state_version("aa"), "1.13.11");
    assert_eq!(stack.bundle_iac("aa"), tofu("1.13.11"));

    // Config back at the default: a staging of 1.12.13 is destroyed with
    // the cached 1.12.13, with no request.
    let block = stack.destroyed("bb");
    assert_eq!(block["iac"], tofu("1.12.13"), "{block:#}");
    let seq = block["seq"].as_u64().unwrap();
    ran_with(&stack, "bb", seq, "destroy", "1.12.13", &from_cache);
    spawned(&stack, "bb", seq, &cached, "destroy");
    assert_eq!(stack.requests("1.12.13"), 2);

    // The same with the cache emptied: downloaded and verified again.
    stack.set_iac("1.12.13");
    let c = stack.create("cc", &[]);
    stack.ready("cc", c);
    stack.set_iac("1.13.11");
    std::fs::remove_dir_all(stack.iac_cache()).unwrap();
    let block = stack.destroyed("cc");
    assert_eq!(block["iac"], tofu("1.12.13"), "{block:#}");
    let seq = block["seq"].as_u64().unwrap();
    ran_with(&stack, "cc", seq, "destroy", "1.12.13", &downloaded);
    spawned(&stack, "cc", seq, &cached, "destroy");
    assert_eq!(stack.requests("1.12.13"), 4);
    stack.destroyed("aa");
}

#[test]
fn with_its_version_unobtainable_a_destroy_fails_keeping_the_staging_until_it_is_back() {
    real_release("1.12.13");
    let mut stack = Stack::up_vars(
        "iacgone",
        &[
            ("SANDCASTLE_RELEASE_SOURCE", "fake"),
            ("SANDCASTLE_IAC_VERSION", "1.12.13"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
            // `y`'s failed expiry destroy is not queued again within the test.
            ("SANDCASTLE_EXPIRY_RETRY", "3600"),
        ],
    );
    stack.vars.remove("SANDCASTLE_IAC_VERSION");
    let x = stack.create("xx", &[]);
    let x_block = stack.ready("xx", x);
    // `y` expires soon.
    stack.vars.insert("SANDCASTLE_TTL".into(), "120s".into());
    stack.restart_serve();
    stack.vars.remove("SANDCASTLE_TTL");
    let y = stack.create("yy", &[]);
    let y_block = stack.ready("yy", y);
    assert_eq!(stack.requests("1.12.13"), 2);

    // The cache emptied, the source unreachable: an explicit destroy fails
    // naming the version and the cause, and keeps the staging.
    std::fs::remove_dir_all(stack.iac_cache()).unwrap();
    stack.switch_source("unreachable");
    let unreachable = |message: &str| {
        assert!(message.contains("tofu 1.12.13"), "{message}");
        assert!(message.contains("could not be reached"), "{message}");
    };
    let handle = stack.call("destroy_staging", json!({ "name": "xx" }));
    let seq = handle["seq"].as_u64().unwrap();
    unreachable(&stack.failed_with("xx", seq));
    assert!(stack.staging("xx")["iac"].is_null(), "no IaC ran");
    assert_eq!(stack.staging("xx")["expires_at"], x_block["expires_at"]);
    assert_eq!(
        containers(stack.instance(), Some("xx")).len(),
        STAGING_CONTAINERS
    );

    // Kept across a restart without the variable; a pass of
    // `scripts/reconcile.sh` uses it for the expiry destroy of `y`.
    stack.restart_serve();
    assert_eq!(stack.serve_releases(), "http://127.0.0.1:1");
    stack.past(&y_block);
    stack.pass();
    let seq = stack.expiry_seq("yy", &y_block);
    unreachable(&stack.failed_with("yy", seq));
    let block = stack.staging("yy");
    assert_eq!(block["expires_at"], y_block["expires_at"], "{block:#}");
    assert!(block["iac"].is_null(), "{block:#}");
    assert_eq!(
        containers(stack.instance(), Some("yy")).len(),
        STAGING_CONTAINERS
    );
    assert!(stack.cached().is_empty(), "{:?}", stack.cached());
    assert_eq!(stack.requests("1.12.13"), 2);

    // The source back: both destroyed with 1.12.13.
    stack.switch_source("fake");
    for name in ["xx", "yy"] {
        let block = stack.destroyed(name);
        assert_eq!(block["iac"], tofu("1.12.13"), "{block:#}");
    }
    assert_eq!(stack.requests("1.12.13"), 4);
}

#[test]
fn a_mismatched_unreachable_or_altered_release_fails_the_create_and_runs_nothing() {
    use sandcastle_iac::fake::{MISMATCH, SYNTHETIC};
    // No real asset is served, and no request leaves the machine.
    let none = std::env::temp_dir().join(format!("sandcastle-no-releases-{}", std::process::id()));
    let mut stack = Stack::up_vars(
        "iacfail",
        &[
            ("SANDCASTLE_RELEASE_SOURCE", "fake"),
            ("SANDCASTLE_TOFU_RELEASES_DIR", none.to_str().unwrap()),
        ],
    );
    let ran_nothing = |stack: &Stack, name: &str, seq: u64| {
        assert!(containers(stack.instance(), Some(name)).is_empty());
        let log = stack.seq_logs(name, seq);
        assert!(!log.contains("iac: running"), "{log}");
    };

    // A checksum mismatch.
    stack.set_iac(MISMATCH);
    let m = stack.create("mm", &[]);
    let message = stack.failed_with("mm", m);
    assert!(message.contains(&format!("tofu {MISMATCH}")), "{message}");
    assert!(message.contains("checksum mismatch"), "{message}");
    ran_nothing(&stack, "mm", m);
    assert!(stack.cached().is_empty(), "{:?}", stack.cached());

    // An unreachable source.
    stack.switch_source("unreachable");
    stack.set_iac(SYNTHETIC);
    let u = stack.create("uu", &[]);
    let message = stack.failed_with("uu", u);
    assert!(message.contains(&format!("tofu {SYNTHETIC}")), "{message}");
    assert!(message.contains("could not be reached"), "{message}");
    ran_nothing(&stack, "uu", u);
    assert!(stack.cached().is_empty(), "{:?}", stack.cached());

    // Cached once verified (its tofu then fails init: it runs nothing),
    // then altered on disk: refused before anything runs.
    stack.switch_source("fake");
    let s = stack.create("ss", &[]);
    let message = stack.failed_with("ss", s);
    assert!(message.contains("tofu init failed"), "{message}");
    // Its `init` was spawned: the result names the version that ran.
    assert_eq!(stack.staging("ss")["iac"], tofu(SYNTHETIC));
    assert_eq!(stack.cached(), [SYNTHETIC]);
    assert_eq!(stack.requests(SYNTHETIC), 2);
    let binary = stack.cached_tofu(SYNTHETIC);
    let mut altered = std::fs::read(&binary).unwrap();
    altered.extend(b"# altered\n");
    std::fs::write(&binary, altered).unwrap();
    let t = stack.create("tt", &[]);
    let message = stack.failed_with("tt", t);
    assert!(message.contains(&format!("tofu {SYNTHETIC}")), "{message}");
    assert!(message.contains("corrupted"), "{message}");
    ran_nothing(&stack, "tt", t);
    assert!(stack.staging("tt")["iac"].is_null());
    assert_eq!(stack.requests(SYNTHETIC), 2, "no download instead");
    assert_eq!(stack.release_counts().as_object().unwrap().len(), 2);
}

#[test]
fn a_download_killed_midway_recovers_and_concurrent_creates_share_a_new_version() {
    let sum = real_release("1.12.13");
    let mut stack = Stack::up_vars(
        "iacdownload",
        &[
            ("SANDCASTLE_RELEASE_SOURCE", "fake"),
            ("SANDCASTLE_IAC_VERSION", "1.12.13"),
        ],
    );
    stack.vars.remove("SANDCASTLE_IAC_VERSION");
    // Killed while the archive downloads; the reconciler starts it again.
    stack.arm("download", "kill 1");
    let k = stack.create("kk", &[]);
    stack.hit("download", 1);
    let block = stack.ready("kk", k);
    assert_eq!(block["iac"], tofu("1.12.13"), "{block:#}");
    assert!(stack.starts("kk") >= 2, "{:#}", stack.reply("kk"));
    ran_with(&stack, "kk", k, "apply", "1.12.13", "downloaded");
    assert!(
        stack
            .seq_logs("kk", k)
            .contains(&format!("archive SHA-256 {sum} verified"))
    );
    spawned(&stack, "kk", k, &stack.cached_tofu("1.12.13"), "apply");
    assert_eq!(stack.state_version("kk"), "1.12.13");
    // The killed download's private directory was swept.
    assert_eq!(stack.cached(), ["1.12.13"]);

    // Two creates at once needing a version not in the cache.
    std::fs::remove_dir_all(stack.iac_cache()).unwrap();
    let p = stack.create("pp", &[]);
    let q = stack.create("qq", &[]);
    for (name, seq) in [("pp", p), ("qq", q)] {
        let block = stack.ready(name, seq);
        assert_eq!(block["iac"], tofu("1.12.13"), "{block:#}");
        assert_eq!(stack.state_version(name), "1.12.13");
        spawned(&stack, name, seq, &stack.cached_tofu("1.12.13"), "apply");
    }
    assert_eq!(stack.cached(), ["1.12.13"]);

    // The cached binary altered while a converge runs its `init`: nothing
    // after it is spawned from the changed bytes.
    stack.arm("init", "hold 1");
    let h = stack.create("hh", &[]);
    stack.hit("init", 1);
    let binary = stack.cached_tofu("1.12.13");
    let mut altered = std::fs::read(&binary).unwrap();
    altered.extend(b"altered");
    // Replaced, not written in place: the running `init` holds the old one.
    let new = format!("{binary}.new");
    std::fs::write(&new, altered).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&new, &binary).unwrap();
    stack.release("init");
    let message = stack.failed_with("hh", h);
    assert!(message.contains("tofu 1.12.13"), "{message}");
    assert!(message.contains("corrupted"), "{message}");
    let log = stack.seq_logs("hh", h);
    assert!(!log.contains(&format!("{binary} apply")), "{log}");
    assert!(containers(stack.instance(), Some("hh")).is_empty());
}

#[test]
fn a_bad_iac_fails_the_next_create_and_a_start_but_no_destroy() {
    let mut stack = Stack::up_vars(
        "iacbadconfig",
        &[
            ("SANDCASTLE_RELEASE_SOURCE", "fake"),
            ("SANDCASTLE_TTL", "120s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
        ],
    );
    let a = stack.create("aa", &[]);
    stack.ready("aa", a);
    let b = stack.create("bb", &[]);
    let b_block = stack.ready("bb", b);

    // A bad binary written into the running stand's config, while a create
    // is held: the create superseding it fails naming the key, and so
    // does the next one.
    stack.arm("probe", "hold 1");
    stack.create("dd", &[]);
    stack.hit("probe", 1);
    stack
        .vars
        .insert("SANDCASTLE_IAC_BINARY".into(), "terraform".into());
    stack.set_iac("1.12.13");
    stack.vars.remove("SANDCASTLE_IAC_BINARY");
    let d = stack.create("dd", &["hello=feature"]);
    stack.release("probe");
    assert!(stack.failed_with("dd", d).contains("iac.binary"));
    assert_eq!(
        stack.executions("dd", d),
        0,
        "the held execution carried on"
    );
    let c = stack.create("cc", &[]);
    assert!(stack.failed_with("cc", c).contains("iac.binary"));
    // A malformed version.
    stack.set_iac("1.12");
    let c = stack.create("cc", &[]);
    let message = stack.failed_with("cc", c);
    assert!(message.contains("iac.version"), "{message}");

    // Destroys go on with their recorded version: explicit, and by expiry
    // in an on-demand pass (`scripts/reconcile.sh`).
    let block = stack.destroyed("aa");
    assert_eq!(block["iac"], tofu("1.13.11"), "{block:#}");
    stack.past(&b_block);
    let out = stack.pass();
    assert!(out.contains("expired bb at"), "{out}");
    let seq = stack.expiry_seq("bb", &b_block);
    let block = stack.wait("bb", seq, 600);
    assert_eq!(block["status"], "destroyed", "{block:#}");
    assert_eq!(block["iac"], tofu("1.13.11"), "{block:#}");
    stack.nothing_left("bb");
    assert_eq!(stack.release_counts(), json!({}));

    // A (re)start of the stand with it fails naming the key.
    let restart = stack.run("restart-serve.sh");
    assert!(!restart.status.success());
    let stderr = String::from_utf8_lossy(&restart.stderr);
    assert!(stderr.contains("iac.version"), "{stderr}");
}

#[test]
fn a_release_downloads_from_the_public_source() {
    let sum = real_release("1.12.13");
    let stack = Stack::up_vars("iacpublic", &[("SANDCASTLE_IAC_VERSION", "1.12.13")]);
    assert_eq!(
        stack.get("SANDCASTLE_RELEASE_SOURCE"),
        sandcastle_iac::PUBLIC_RELEASES
    );
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    assert_eq!(block["iac"], tofu("1.12.13"), "{block:#}");
    let archive = sandcastle_iac::archive_name("1.12.13");
    let origin = format!(
        "downloaded {}/v1.12.13/{archive}, archive SHA-256 {sum} verified",
        sandcastle_iac::PUBLIC_RELEASES
    );
    ran_with(&stack, "demo", seq, "apply", "1.12.13", &origin);
    assert_eq!(stack.state_version("demo"), "1.12.13");
}

#[test]
fn a_staging_of_milestone_6_is_destroyed_by_this_build_with_its_recorded_version() {
    let bin = earlier_binary("build-milestone-6.sh");
    // The default binary by a file name of its own: milestone 6 recorded the
    // file name as the binary, this build records `tofu` whatever it is.
    let dir = std::env::temp_dir().join(format!("sandcastle-m6-tofu-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let real = Command::new("mise")
        .args(["which", "tofu"])
        .current_dir(root())
        .output()
        .unwrap();
    let real = String::from_utf8(real.stdout).unwrap();
    let link = dir.join("tofu-1.13.11");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(real.trim(), &link).unwrap();
    let link = link.to_str().unwrap();
    let mut stack = Stack::up_vars(
        "m6",
        &[
            ("SANDCASTLE_ASSETS", "none"),
            ("SANDCASTLE_BIN", &bin),
            ("SANDCASTLE_TOFU", link),
        ],
    );
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    assert_eq!(block.get("iac"), None, "milestone 6 knows no iac");
    let recorded = json!({ "binary": "tofu-1.13.11", "version": "1.13.11" });
    assert_eq!(stack.bundle_iac("demo"), recorded);

    // This build: a staging of its own records `tofu` and is destroyed.
    stack.vars.remove("SANDCASTLE_BIN");
    stack.restart_serve();
    let seq = stack.create("fresh", &[]);
    let block = stack.ready("fresh", seq);
    assert_eq!(block["iac"], tofu("1.13.11"), "{block:#}");
    assert_eq!(stack.bundle_iac("fresh"), tofu("1.13.11"));
    spawned(&stack, "fresh", seq, link, "apply");
    let block = stack.destroyed("fresh");
    assert_eq!(block["iac"], tofu("1.13.11"), "{block:#}");

    // The config moved to another version.
    stack
        .vars
        .insert("SANDCASTLE_IAC_VERSION".into(), "1.12.13".into());
    stack.restart_serve();
    stack.vars.remove("SANDCASTLE_IAC_VERSION");
    let default = stack.default_tofu();
    let block = stack.destroyed("demo");
    assert_eq!(block["iac"], tofu("1.13.11"), "{block:#}");
    let seq = block["seq"].as_u64().unwrap();
    let the_default = format!("the default binary {default}\n");
    ran_with(&stack, "demo", seq, "destroy", "1.13.11", &the_default);
    spawned(&stack, "demo", seq, &default, "destroy");
    assert_eq!(default, link);
    assert!(containers(stack.instance(), None).is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

// Milestone 8: assets (`build.output: assets`), the stand's registry.

impl Stack {
    /// What `scripts/registry.sh list` prints: every artifact of the stand's
    /// registry, `<repository>@<digest>`, tagged or not.
    fn artifacts(&self) -> Vec<String> {
        let out = self.run_args("registry.sh", &["list"]);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(String::from)
            .collect()
    }

    /// Deletes an artifact the way the README gives.
    fn delete_artifact(&self, digest: &str) {
        let out = self.run_args("registry.sh", &["delete", digest]);
        assert!(out.status.success(), "{out:?}");
    }

    fn registry_url(&self) -> &str {
        self.get("SANDCASTLE_REGISTRY_URL")
    }

    /// The bundles of staging `name`: each one's `bundle.json` and every
    /// byte it archives.
    fn bundle_files(&self, name: &str) -> Vec<(Value, Vec<u8>)> {
        let dir = self.data_dir().join("store/bundles").join(name);
        self.bundles(name)
            .iter()
            .map(|key| {
                let path = dir.join(key);
                let all = Command::new("tar")
                    .arg("-xzOf")
                    .arg(&path)
                    .output()
                    .unwrap();
                assert!(all.status.success());
                (bundle_contents(&path).1, all.stdout)
            })
            .collect()
    }
}

/// The repository every asset artifact goes to.
const ASSETS: &str = "sandcastle/assets";

/// The digest of `service` in a result block's `builds`.
fn digest(block: &Value, service: &str) -> String {
    block["builds"][service]["digest"]
        .as_str()
        .unwrap_or_else(|| panic!("{block:#}"))
        .to_string()
}

/// Tags the manifest `digest` of `repo` with `tag`.
fn tag_artifact(url: &str, repo: &str, digest: &str, tag: &str) {
    let manifest = client()
        .get(format!("{url}/v2/{repo}/manifests/{digest}"))
        .header("accept", "application/vnd.oci.image.manifest.v1+json")
        .send()
        .unwrap();
    assert_eq!(manifest.status(), 200);
    let put = client()
        .put(format!("{url}/v2/{repo}/manifests/{tag}"))
        .header("content-type", "application/vnd.oci.image.manifest.v1+json")
        .body(manifest.bytes().unwrap())
        .send()
        .unwrap();
    assert_eq!(put.status(), 201, "{tag}");
}

#[test]
fn an_assets_service_is_built_pushed_pulled_by_digest_and_destroyed() {
    let stack = Stack::up("assets");
    let data = stack.data_dir().to_string_lossy().into_owned();

    // Criteria 5, 6: ready, the page of the pinned ref, its digest in builds.
    let seq = stack.create("demo", &[]);
    let first = stack.ready("demo", seq);
    let url = first["urls"]["page"].as_str().unwrap().to_string();
    let main_page = page(&url);
    assert!(main_page.contains(&ref_line("main")), "{main_page}");
    let key = check_build(&stack, &first, "page", "built").unwrap();
    let main = digest(&first, "page");
    let got = stack.staging("demo");
    assert_eq!(got["builds"]["page"], first["builds"]["page"], "{got:#}");
    assert_eq!(stack.artifacts(), [format!("{ASSETS}@{main}")]);
    let index: Value = serde_json::from_slice(
        &std::fs::read(stack.data_dir().join("store/builds").join(&key)).unwrap(),
    )
    .unwrap();
    assert_eq!(index["hit"]["image"], main.as_str(), "{index:#}");
    // Images are kept apart: the image services still are images.
    assert!(
        stack
            .seq_logs("demo", seq)
            .contains("pulled the assets of page")
    );

    // Criterion 8: another ref of an image service only.
    let seq = stack.create("demo", &["hello=feature"]);
    let block = stack.ready("demo", seq);
    check_build(&stack, &block, "page", "reused");
    assert_eq!(digest(&block, "page"), main);
    // Every container is replaced at an apply (the daemon's log options),
    // so the page is read at the URL the result gives now.
    assert_eq!(page(block["urls"]["page"].as_str().unwrap()), main_page);

    // Criterion 7: another ref of the assets service changes the page.
    let seq = stack.create("demo", &["page=feature"]);
    let block = stack.ready("demo", seq);
    let feature_key = check_build(&stack, &block, "page", "built").unwrap();
    let feature = digest(&block, "page");
    assert_ne!(feature, main);
    let url = block["urls"]["page"].as_str().unwrap().to_string();
    let feature_page = page(&url);
    assert!(
        feature_page.contains(&ref_line("feature")),
        "{feature_page}"
    );
    assert_ne!(feature_page, main_page);

    // Criterion 9: a second staging of that ref builds nothing for it.
    let seq = stack.create("other", &["page=feature"]);
    let other = stack.ready("other", seq);
    check_build(&stack, &other, "page", "reused");
    assert_eq!(digest(&other, "page"), feature);
    assert_eq!(stack.build_logs(&feature_key).len(), 1);
    assert!(!stack.converge_logs("other").contains("claimed build"));

    // Criterion 10: the bundle records the digest, never the local path.
    let journal = stack.journal("demo");
    let last_good = journal["bundles"]["last_good"].as_str().unwrap();
    let bundles = stack.bundle_files("demo");
    assert!(!bundles.is_empty());
    for (meta, bytes) in &bundles {
        let recorded = meta["assets"]["page"].as_str().unwrap();
        assert!(
            [&main, &feature].contains(&&recorded.to_string()),
            "{meta:#}"
        );
        assert_eq!(meta["tfvars"].get("assets"), None, "{meta:#}");
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(&data), "a bundle holds a local path: {text}");
        assert!(!text.contains("/assets/page"), "{text}");
    }
    let path = stack.data_dir().join("store/bundles/demo").join(last_good);
    assert_eq!(bundle_contents(&path).1["assets"]["page"], feature.as_str());

    // Criterion 11: destroyed with its work directory and asset copy gone,
    // the artifact pulled again by digest; it stays in the registry.
    let work = stack.data_dir().join("work/demo");
    assert!(work.join("assets/page/index.html").exists());
    std::fs::remove_dir_all(&work).unwrap();
    let block = stack.destroyed("demo");
    assert_eq!(answer(&url), None);
    let seq = block["seq"].as_u64().unwrap();
    let pulled = format!("destroy: pulled the assets of page, {feature}");
    assert!(stack.seq_logs("demo", seq).contains(&pulled));
    let mut want = vec![format!("{ASSETS}@{main}"), format!("{ASSETS}@{feature}")];
    want.sort();
    assert_eq!(stack.artifacts(), want);
    stack.destroyed("other");
}

#[test]
fn a_failed_asset_build_fails_at_build_and_is_attempted_again() {
    let stack = Stack::up("assets-broken");
    let mut logs = vec![];
    for attempt in 1..=2 {
        let seq = stack.create("broken", &["page=broken-build"]);
        let block = stack.wait("broken", seq, 600);
        assert_eq!(block["status"], "failed", "{block:#}");
        let error = &block["error"];
        assert_eq!(error["step"], "build", "{block:#}");
        let message = error["message"].as_str().unwrap();
        assert!(message.starts_with("page: "), "{message}");
        let excerpt = error["excerpt"].as_str().unwrap();
        assert!(excerpt.contains("missing.css"), "{excerpt}");
        let data = stack.data_dir().to_string_lossy().into_owned();
        assert!(!message.contains(&data), "{message}");
        // This attempt's log: the one build log holding the failure that is new.
        let new: Vec<String> = stack
            .build_logs_with("missing.css")
            .into_iter()
            .filter(|log| !logs.contains(log))
            .collect();
        assert_eq!(new.len(), 1, "attempt {attempt}: {new:?}");
        let log = new[0].clone();
        let key = key_of(&log);
        logs.push(log);
        let mut want = logs.clone();
        want.sort();
        assert_eq!(stack.build_logs(&key), want, "attempt {attempt}");
        let entry: Value = serde_json::from_slice(
            &std::fs::read(stack.data_dir().join("store/builds").join(&key)).unwrap(),
        )
        .unwrap();
        assert!(entry.get("failed").is_some(), "{entry:#}");
    }
    assert_ne!(logs[0], logs[1]);
    assert_eq!(stack.artifacts(), Vec::<String>::new());
}

/// The build index entry of key `key`.
fn index_entry(stack: &Stack, key: &str) -> Value {
    let path = stack.data_dir().join("store/builds").join(key);
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// Criterion 10: a hit whose artifact is gone from the registry (another
/// artifact under every tag an implementation could look up instead) is
/// built and pushed again, same key and digest, by an update and by a
/// create of another name reusing it; both end `ready`.
#[test]
fn a_hit_whose_artifact_is_gone_is_built_again_by_an_update_and_a_create() {
    let stack = Stack::up("assets-deleted");
    let seq = stack.create("doomed", &["page=deleted"]);
    let doomed = stack.ready("doomed", seq);
    let key = check_build(&stack, &doomed, "page", "built").unwrap();
    let gone = digest(&doomed, "page");

    let seq = stack.create("decoy", &["page=feature"]);
    let block = stack.ready("decoy", seq);
    let decoy = digest(&block, "page");
    // Its stylesheet is feature's own, not deleted's of the same size and
    // commit time built just before from a context path ending alike.
    let css = answer(&format!(
        "{}page.css",
        block["urls"]["page"].as_str().unwrap()
    ));
    assert!(css.unwrap().contains("#225"), "page.css of feature");
    let registry = stack.registry_url();
    let hex = gone.trim_start_matches("sha256:");
    let tags = [
        "latest".to_string(),
        "page".into(),
        "deleted".into(),
        "doomed".into(),
        "again".into(),
        key.clone(),
        format!("sha256-{hex}"),
        hex.to_string(),
    ];
    for tag in &tags {
        tag_artifact(registry, ASSETS, &decoy, tag);
    }
    let mut both = vec![format!("{ASSETS}@{gone}"), format!("{ASSETS}@{decoy}")];
    both.sort();

    // Deleted before an update of the staging that had it, then before a
    // create of another name reusing the hit.
    for (round, (name, overrides)) in [
        ("doomed", vec!["hello=feature", "page=deleted"]),
        ("again", vec!["page=deleted"]),
    ]
    .into_iter()
    .enumerate()
    {
        stack.delete_artifact(&gone);
        assert_eq!(manifest_status(registry, ASSETS, &gone), 404);
        assert_eq!(stack.artifacts(), [format!("{ASSETS}@{decoy}")]);
        let seq = stack.create(name, &overrides);
        let block = stack.ready(name, seq);
        let page_url = block["urls"]["page"].as_str().unwrap();
        assert!(page(page_url).contains(&ref_line("deleted")));
        assert_eq!(digest(&block, "page"), gone, "{block:#}");
        assert_eq!(block["builds"]["page"]["status"], "built", "{block:#}");
        let log = block["builds"]["page"]["log"].as_str().unwrap();
        assert_eq!(key_of(log), key);
        assert_eq!(stack.build_logs(&key).len(), round + 2);
        let logs = stack.seq_logs(name, seq);
        assert!(logs.contains(&format!("claimed build {key}")), "{logs}");
        assert_eq!(manifest_status(registry, ASSETS, &gone), 200);
        assert_eq!(stack.artifacts(), both);
        let entry = index_entry(&stack, &key);
        assert_eq!(entry["hit"]["image"], gone.as_str(), "{entry:#}");
        assert_eq!(entry["hit"]["name"], name, "{entry:#}");
    }
    // The decoy was never taken for it.
    for tag in &tags {
        assert_eq!(manifest_status(registry, ASSETS, tag), 200, "{tag}");
    }
    stack.destroyed("again");
    stack.destroyed("doomed");
}

/// Criteria 11–15: a destroy needing an artifact gone from the registry
/// ends `needs_attention`, its error naming the service, the digest and the
/// create to run (`page=<sha>` of its bundle), no path; it is listed,
/// counted by the limit, has its events, and its expiry queues nothing.
/// That create, after the branch moved to other content, pushes the same
/// artifact; the old seq still answers its error; the destroy then ends
/// `destroyed` with nothing left.
#[test]
fn a_destroy_missing_an_artifact_needs_attention_until_the_create_it_names() {
    let stack = Stack::up_vars(
        "assets-attention",
        &[
            ("SANDCASTLE_STAGINGS", "1"),
            ("SANDCASTLE_TTL", "90s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
            ("SANDCASTLE_EXPIRY_RETRY", "3"),
        ],
    );
    let data = stack.data_dir().to_string_lossy().into_owned();
    let seq = stack.create("doomed", &[]);
    let block = stack.ready("doomed", seq);
    let gone = digest(&block, "page");
    let sha = block["composition"]["page"]["sha"]
        .as_str()
        .unwrap()
        .to_string();
    stack.delete_artifact(&gone);

    let handle = stack.call("destroy_staging", json!({ "name": "doomed" }));
    let destroy = handle["seq"].as_u64().unwrap();
    let attention = stack.wait("doomed", destroy, 600);
    assert_eq!(attention["status"], "needs_attention", "{attention:#}");
    assert_eq!(attention["seq"], destroy);
    let error = attention["error"].clone();
    assert_eq!(error["step"], "destroy", "{error:#}");
    let message = error["message"].as_str().unwrap();
    for part in [
        "page: the asset artifact",
        gone.as_str(),
        "missing from the registry",
        &format!("create it again with page={sha}"),
        "then destroy it",
    ] {
        assert!(message.contains(part), "{part:?} not in {message}");
    }
    assert!(!message.contains(&data), "{message}");
    assert!(!message.contains("/work/"), "{message}");
    assert_eq!(stack.staging("doomed"), attention);
    let listed = stack.list();
    assert_eq!(listed[0]["name"], "doomed", "{listed:#}");
    assert_eq!(listed[0]["status"], "needs_attention", "{listed:#}");
    let logs = stack.logs("doomed", Some(destroy));
    assert_eq!(of_kind(&logs, "failed").len(), 1, "{logs:#}");
    let finished = of_kind(&logs, "finished");
    assert_eq!(finished.len(), 1, "{logs:#}");
    assert_eq!(finished[0]["status"], "needs_attention");
    assert_eq!(logs["error"], error, "{logs:#}");
    let reply = at_once("a needs_attention seq", || {
        stack.wait_reply("doomed", destroy, 600)
    });
    assert_eq!(reply["result"], attention);

    // It counts toward the limit.
    let refused = stack.call_err("create_staging", json!({ "name": "fresh" }));
    for part in ["limits.stagings is 1", "doomed"] {
        assert!(refused.contains(part), "{part:?} not in {refused}");
    }

    // Its expiry passes: passes queue nothing for it.
    stack.past(&block);
    let receipts = stack.receipts();
    for _ in 0..3 {
        let out = stack.pass();
        assert!(!out.contains("expired"), "{out}");
    }
    assert_eq!(stack.receipts(), receipts);
    assert_eq!(stack.staging("doomed"), attention);

    // The branch moved to other content: the pinned create still pushes the
    // same artifact.
    let feature = stack.sha_in(PAGE, "feature");
    stack.git_in(PAGE, &["update-ref", "refs/heads/main", &feature]);
    let repair = stack.create("doomed", &[&format!("page={sha}")]);
    assert_eq!(repair, destroy + 1);
    let ready = stack.ready("doomed", repair);
    assert_eq!(digest(&ready, "page"), gone, "{ready:#}");
    assert_eq!(manifest_status(stack.registry_url(), ASSETS, &gone), 200);
    let reply = at_once("the needs_attention seq", || {
        stack.wait_reply("doomed", destroy, 600)
    });
    assert_eq!(reply["result"]["status"], "needs_attention", "{reply:#}");
    assert_eq!(reply["result"]["error"], error, "{reply:#}");
    stack.destroyed("doomed");
}

/// Criteria 8, 13, 16: an expiry destroy ending `needs_attention`, its
/// writer killed before its events, gets one `failed` and one `finished`
/// event from the next reader, and is retried by no pass over several
/// retry intervals.
#[test]
fn an_expiry_destroy_needing_attention_is_settled_and_never_retried() {
    let stack = Stack::up_vars(
        "assets-expattn",
        &[
            ("SANDCASTLE_TTL", "60s"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
            ("SANDCASTLE_EXPIRY_RETRY", "2"),
        ],
    );
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    stack.delete_artifact(&digest(&block, "page"));
    stack.past(&block);
    stack.arm("finished", "kill 1");
    let out = stack.pass();
    assert!(out.contains(&expired_line("demo", &block)), "{out}");
    let attention = stack.reaches("demo", "needs_attention");
    assert_eq!(attention["seq"], seq + 1);
    stack.hit("finished", 1);
    until("the killed converge to be gone", 60, || {
        stack.converges("demo").is_empty().then_some(())
    });
    // The first read, before any pass, settles them; later reads add none.
    let settled = || {
        let logs = stack.logs("demo", Some(seq + 1));
        assert_eq!(of_kind(&logs, "failed").len(), 1, "{logs:#}");
        let finished = of_kind(&logs, "finished");
        assert_eq!(finished.len(), 1, "{logs:#}");
        assert_eq!(finished[0]["status"], "needs_attention");
        assert_eq!(logs["error"], attention["error"], "{logs:#}");
    };
    settled();
    settled();

    let receipts = stack.receipts();
    let over = Utc::now() + TimeDelta::seconds(12);
    let mut passes = 0;
    while Utc::now() < over || passes < 3 {
        let out = stack.pass();
        assert!(!out.contains("expired"), "{out}");
        passes += 1;
        std::thread::sleep(Duration::from_millis(500));
    }
    settled();
    assert_eq!(stack.receipts(), receipts);
    assert_eq!(stack.journal("demo")["desired"]["seq"], seq + 1);
    assert_eq!(stack.staging("demo"), attention);
    // Its writer died before settling the receipt: admitted, on its seq.
    let receipt = stack.receipt_now(&expiry_id("demo", &block));
    check_expiry_receipt(&receipt, "demo", seq + 1, &block["expires_at"]);
}

#[test]
fn a_kill_between_export_and_push_recovers_with_one_artifact() {
    let stack = Stack::up("kill-export");
    stack.arm("exported", "kill 1");
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    assert_eq!(stack.hits("exported").len(), 1);
    let pushes = stack.converge_logs("demo");
    assert_eq!(pushes.matches("pushed the assets of page").count(), 1);
    assert_eq!(block["builds"]["page"]["status"], "built", "{block:#}");
    assert_eq!(
        stack.artifacts(),
        [format!("{ASSETS}@{}", digest(&block, "page"))]
    );
}

#[test]
fn kills_after_the_push_and_during_the_pull_recover_with_one_artifact() {
    let stack = Stack::up("kill-push");
    // Criterion 16: the registry accepted the artifact, no hit yet.
    stack.arm("pushed", "kill 1");
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    assert_eq!(stack.hits("pushed").len(), 1);
    // Pushed twice, by the killed execution and the one that recovered.
    let pushes = stack.converge_logs("demo");
    assert_eq!(pushes.matches("pushed the assets of page").count(), 2);
    let artifact = format!("{ASSETS}@{}", digest(&block, "page"));
    assert_eq!(block["builds"]["page"]["status"], "built", "{block:#}");
    assert_eq!(stack.artifacts(), std::slice::from_ref(&artifact));

    // Criterion 17: killed during the pull before apply.
    stack.arm("pull", "kill 1");
    let seq = stack.create("second", &[]);
    let second = stack.ready("second", seq);
    assert_eq!(stack.hits("pull").len(), 1);
    assert!(page(second["urls"]["page"].as_str().unwrap()).contains(&ref_line("main")));
    let pulled = stack.data_dir().join("work/second/assets/page");
    assert!(pulled.join("index.html").exists() && pulled.join("page.css").exists());
    assert_eq!(stack.artifacts(), [artifact]);
}

/// Run events, full logs and migrations (milestone 9).
impl Stack {
    /// get_staging_logs of `name`, of `seq` (the current one when `None`).
    fn logs(&self, name: &str, seq: Option<u64>) -> Value {
        let mut arguments = json!({ "name": name });
        if let Some(seq) = seq {
            arguments["seq"] = seq.into();
        }
        self.call("get_staging_logs", arguments)
    }

    /// A refused get_staging_logs: its message.
    fn logs_refused(&self, name: &str, seq: Option<u64>) -> String {
        let mut arguments = json!({ "name": name });
        if let Some(seq) = seq {
            arguments["seq"] = seq.into();
        }
        self.call_err("get_staging_logs", arguments)
    }

    /// GETs `link` with the stand's bearer token in the header (or none):
    /// the status and the text.
    fn open(&self, link: &str, token: bool) -> (u16, String) {
        let mut request = client().get(link);
        if token {
            request = request.bearer_auth(self.get("SANDCASTLE_TOKEN"));
        }
        let response = request.send().unwrap();
        (response.status().as_u16(), response.text().unwrap())
    }
}

/// The kinds of a log's events, in order.
fn kinds(logs: &Value) -> Vec<String> {
    logs["events"]
        .as_array()
        .unwrap_or_else(|| panic!("{logs:#}"))
        .iter()
        .map(|event| event["event"].as_str().unwrap().to_string())
        .collect()
}

/// A log's events of kind `kind`, in order.
fn of_kind(logs: &Value, kind: &str) -> Vec<Value> {
    logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["event"] == kind)
        .cloned()
        .collect()
}

/// The events of a log from the last `start` on (the last start's run).
fn last_start(logs: &Value) -> Value {
    let events = logs["events"].as_array().unwrap();
    let at = events.iter().rposition(|e| e["event"] == "start").unwrap();
    json!({ "events": events[at..] })
}

/// Whether `want` occurs in `all` in this order (not necessarily adjacent).
fn in_order(all: &[String], want: &[&str]) -> bool {
    let mut rest = all.iter();
    want.iter().all(|w| rest.any(|kind| kind == w))
}

/// The migrations `hello` lists at its URL: `(id, time applied)`, in order.
fn migrations(url: &str) -> Vec<(String, String)> {
    let body = answer(url).unwrap_or_else(|| panic!("{url} does not answer"));
    body.lines()
        .skip_while(|line| *line != "migrations:")
        .skip(1)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (id, at) = line.split_once(' ').unwrap();
            (id.to_string(), at.to_string())
        })
        .collect()
}

/// The containers of a staging of the default stand: `hello`, `world`,
/// `page` and `hello`'s two migration jobs.
const STAGING_CONTAINERS: usize = 5;

const MIGRATIONS: [&str; 2] = ["001-create-greetings", "002-seed-greetings"];

/// The jobs the fixture stack declares for staging `name` of `stack`.
fn jobs_of(stack: &Stack, name: &str) -> [String; 2] {
    [1, 2].map(|n| format!("sandcastle-{}.{name}-hello-migrate-{n}", stack.instance()))
}

/// A run of `name` that ended `failed` at `step`: `get`, `wait` and
/// `get_staging_logs` answer the same error, with an excerpt and one link
/// that opens, with the bearer header only, the failing tool's whole output
/// (its first line, not in the excerpt, and the excerpt itself). The error.
fn check_failure(stack: &Stack, name: &str, seq: u64, step: &str) -> Value {
    let block = stack.wait(name, seq, 900);
    assert_eq!(block["status"], "failed", "{block:#}");
    let error = block["error"].clone();
    assert_eq!(error["step"], step, "{error:#}");
    assert_eq!(stack.staging(name)["error"], error);
    let logs = stack.logs(name, None);
    assert_eq!(logs["seq"], seq);
    assert_eq!(logs["error"], error, "{logs:#}");
    check_link(stack, &error);
    error
}

/// The one link of `error` opens the whole output with the bearer header,
/// and is refused without it (and with the token in the URL).
fn check_link(stack: &Stack, error: &Value) {
    let links = error["links"]
        .as_array()
        .unwrap_or_else(|| panic!("{error:#}"));
    assert_eq!(links.len(), 1, "{error:#}");
    let link = links[0].as_str().unwrap();
    assert!(link.starts_with("http://"), "{link}");
    let (status, text) = stack.open(link, true);
    assert_eq!(status, 200, "{link}: {text}");
    let excerpt = error["excerpt"].as_str().unwrap();
    assert!(!excerpt.is_empty());
    assert!(
        text.contains(excerpt.trim_end()),
        "{link}:\n{text}\n--- excerpt:\n{excerpt}"
    );
    let first = text.lines().find(|line| !line.trim().is_empty()).unwrap();
    assert!(!excerpt.contains(first), "{first:?} is in the excerpt");
    assert_eq!(stack.open(link, false).0, 401);
    let token = stack.get("SANDCASTLE_TOKEN");
    assert_eq!(
        stack.open(&format!("{link}?access_token={token}"), false).0,
        401
    );
}

/// Criteria 1–5, 16 and 17: a create runs the jobs in order after the
/// apply and before the probes; an update runs them again, applying
/// nothing twice; each seq keeps its own events; a destroy removes the
/// jobs, their history and every log; the name lives again from scratch.
#[test]
fn migrations_run_after_each_apply_and_each_seq_keeps_its_events() {
    let stack = Stack::up("migrate");
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    assert!(block["phases"]["migrate"].is_number(), "{block:#}");
    let url = block["urls"]["hello"].as_str().unwrap();
    let applied = migrations(url);
    let ids: Vec<&str> = applied.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, MIGRATIONS, "{applied:?}");

    let logs = stack.logs("demo", None);
    assert_eq!(logs["seq"], seq);
    assert_eq!(logs["error"], Value::Null);
    let all = kinds(&logs);
    assert!(
        in_order(
            &all,
            &[
                "start",
                "step-started",
                "build",
                "build",
                "build",
                "step-finished",
                "step-started",
                "iac",
                "step-finished",
                "step-started",
                "job-started",
                "job-finished",
                "job-started",
                "job-finished",
                "step-finished",
                "step-started",
                "probe",
                "probe",
                "probe",
                "step-finished",
                "finished",
            ]
        ),
        "{logs:#}"
    );
    let steps: Vec<Value> = of_kind(&logs, "step-started")
        .iter()
        .map(|e| e["step"].clone())
        .collect();
    assert_eq!(steps, ["build", "apply", "migrate", "probe"]);
    for event in logs["events"].as_array().unwrap() {
        assert!(event["at"].as_str().unwrap().ends_with('Z'), "{event}");
    }
    let finished = of_kind(&logs, "step-finished");
    assert!(
        finished
            .iter()
            .all(|e| e["outcome"] == "ok" && e["seconds"].is_number())
    );
    let jobs = jobs_of(&stack, "demo");
    let started: Vec<Value> = of_kind(&logs, "job-started")
        .iter()
        .map(|e| e["job"].clone())
        .collect();
    assert_eq!(started, jobs);
    assert!(
        of_kind(&logs, "job-finished")
            .iter()
            .all(|e| e["outcome"] == "ok" && e["exit"] == 0)
    );
    let built: Vec<Value> = of_kind(&logs, "build")
        .iter()
        .map(|e| e["status"].clone())
        .collect();
    assert_eq!(built, ["built", "built", "built"]);
    let iac = &of_kind(&logs, "iac")[0];
    assert_eq!(iac["binary"], "tofu");
    assert_eq!(iac["version"], block["iac"]["version"]);
    assert!(of_kind(&logs, "probe").iter().all(|e| e["outcome"] == "ok"));
    assert_eq!(kinds(&logs).last().unwrap(), "finished");

    // An update of another service: the jobs run again, applying nothing twice.
    let update = stack.create("demo", &["world=feature"]);
    let updated = stack.ready("demo", update);
    assert!(updated["phases"]["migrate"].is_number());
    let url = updated["urls"]["hello"].as_str().unwrap();
    assert_eq!(migrations(url), applied);
    let second = stack.logs("demo", None);
    assert_eq!(second["seq"], update);
    let started: Vec<Value> = of_kind(&second, "job-started")
        .iter()
        .map(|e| e["job"].clone())
        .collect();
    assert_eq!(started, jobs);
    assert_eq!(stack.logs("demo", Some(seq)), logs);

    // Refusals: no such name, a seq never issued.
    assert!(
        stack
            .logs_refused("nobody", None)
            .contains("no staging named nobody")
    );
    for never in [0, update + 1] {
        let refusal = stack.logs_refused("demo", Some(never));
        assert!(refusal.contains("never issued"), "{refusal}");
    }

    // Destroyed: every seq refused, nothing left (jobs, their volume, logs).
    let gone = stack.destroyed("demo");
    let ended = gone["seq"].as_u64().unwrap();
    assert!(stack.logs_refused("demo", None).contains("destroyed"));
    for old in 1..=ended {
        assert!(stack.logs_refused("demo", Some(old)).contains("destroyed"));
    }

    // The name lives again: a fresh history, a complete log of its own, the
    // earlier life's seqs refused.
    let again = stack.create("demo", &[]);
    assert_eq!(again, ended + 1);
    let block = stack.ready("demo", again);
    let fresh = migrations(block["urls"]["hello"].as_str().unwrap());
    let ids: Vec<&str> = fresh.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, MIGRATIONS);
    assert!(fresh[0].1 > applied[1].1, "{fresh:?} after {applied:?}");
    let new = stack.logs("demo", None);
    assert_eq!(new["seq"], again);
    assert_eq!(kinds(&new)[0], "start");
    assert_eq!(kinds(&new).last().unwrap(), "finished");
    assert_eq!(of_kind(&new, "job-finished").len(), 2);
    for old in 1..=ended {
        let refusal = stack.logs_refused("demo", Some(old));
        assert!(refusal.contains("a life a destroy ended"), "{refusal}");
    }
}

/// Criteria 6, 7, 9–12: a failed build, apply and probe each carry their
/// step, an excerpt and a link to the tool's whole output, the same through
/// get, wait and get_staging_logs, also after an update and across a
/// restart of `serve`.
#[test]
fn failed_builds_applies_and_probes_link_their_whole_output() {
    let mut stack = Stack::up("failures");
    let broken = stack.create("broken", &["hello=broken-build"]);
    let applied = stack.create("applied", &["world=apply-fails"]);
    let unref = stack.create("unref", &["world=no-ref"]);
    let build = check_failure(&stack, "broken", broken, "build");
    let apply = check_failure(&stack, "applied", applied, "apply");
    assert!(
        apply["excerpt"]
            .as_str()
            .unwrap()
            .contains("fails on purpose")
    );
    let probe = check_failure(&stack, "unref", unref, "probe");
    // Criterion 20: no message names a path of the data (or work) directory.
    let data = stack.data_dir().to_string_lossy().into_owned();
    for (name, error) in [("broken", &build), ("applied", &apply), ("unref", &probe)] {
        let message = error["message"].as_str().unwrap();
        assert!(!message.contains(&data), "{message}");
        for failure in of_kind(&stack.logs(name, None), "failed") {
            assert!(!failure["message"].as_str().unwrap().contains(&data));
        }
    }
    let message = build["message"].as_str().unwrap();
    assert!(
        message.ends_with("buildx build failed (exit status: 1)"),
        "{message}"
    );
    let world = stack.sha_in(WORLD, "no-ref");
    let message = probe["message"].as_str().unwrap();
    let block = stack.staging("unref");
    let url = block["urls"]["world"].as_str().unwrap();
    for part in [url, "last status 200", &world] {
        assert!(message.contains(part), "{part:?} not in {message}");
    }
    assert!(
        probe["excerpt"]
            .as_str()
            .unwrap()
            .contains("names no commit")
    );
    let unref_logs = stack.logs("unref", None);
    assert!(!of_kind(&unref_logs, "probe").is_empty());
    assert_eq!(
        of_kind(&unref_logs, "probe").last().unwrap()["outcome"],
        "failed"
    );

    // The events and links survive a restart of serve, at its new address.
    let before: Vec<Value> = ["broken", "applied", "unref"]
        .iter()
        .map(|name| stack.logs(name, None))
        .collect();
    let base = |stack: &Stack| {
        stack
            .get("SANDCASTLE_MCP_URL")
            .trim_end_matches("/mcp")
            .to_string()
    };
    let old = base(&stack);
    stack.kill_serve();
    stack.restart();
    let new = base(&stack);
    for (name, logs) in ["broken", "applied", "unref"].iter().zip(&before) {
        let after = stack.logs(name, None);
        // The same events; their links rendered for serve's new address.
        let moved = logs["events"].to_string().replace(&old, &new);
        assert_eq!(after["events"].to_string(), moved);
        check_link(&stack, &after["error"]);
    }

    // A later update: the failed seq's log keeps its failure and its link.
    for (name, seq, error) in [
        ("broken", broken, &build),
        ("applied", applied, &apply),
        ("unref", unref, &probe),
    ] {
        let update = stack.create(name, &[]);
        stack.ready(name, update);
        let old = stack.logs(name, Some(seq));
        assert_eq!(old["error"]["step"], error["step"]);
        assert_eq!(old["error"]["message"], error["message"]);
        assert_eq!(old["error"]["excerpt"], error["excerpt"]);
        check_link(&stack, &old["error"]);
    }
}

/// Criterion 8: a failing first job ends the run at `migrate`, the second
/// job and the probes never run; run again, each seq's link holds its own
/// run of the job only.
#[test]
fn a_failing_migration_stops_the_run_and_each_seq_links_its_own_run() {
    let stack = Stack::up("migfail");
    let (mut links, mut errors) = (Vec::new(), Vec::new());
    for _ in 0..2 {
        let seq = stack.create("demo", &["hello=migrate-fails"]);
        let error = check_failure(&stack, "demo", seq, "migrate");
        errors.push((seq, error.clone()));
        let excerpt = error["excerpt"].as_str().unwrap();
        assert!(
            excerpt.contains("this migration fails on purpose"),
            "{excerpt}"
        );
        let logs = stack.logs("demo", None);
        let jobs = jobs_of(&stack, "demo");
        let started: Vec<Value> = of_kind(&logs, "job-started")
            .iter()
            .map(|e| e["job"].clone())
            .collect();
        assert_eq!(started, [jobs[0].clone()], "{logs:#}");
        assert_eq!(of_kind(&logs, "job-finished")[0]["outcome"], "failed");
        assert!(!kinds(&logs).contains(&"probe".to_string()), "{logs:#}");
        let steps: Vec<Value> = of_kind(&logs, "step-started")
            .iter()
            .map(|e| e["step"].clone())
            .collect();
        assert_eq!(steps, ["build", "apply", "migrate"]);
        links.push(error["links"][0].as_str().unwrap().to_string());
    }
    assert_ne!(links[0], links[1]);
    for link in &links {
        let (status, text) = stack.open(link, true);
        assert_eq!(status, 200);
        assert_eq!(text.matches("migrate job 1: start").count(), 1, "{text}");
        assert!(text.contains("migrate-fails: output line 1 of 40"));
        assert!(text.contains("this migration fails on purpose"));
        assert!(!text.contains("migrate job 2"));
    }
    // After a later update, each failed seq's log keeps its own failure.
    let update = stack.create("demo", &[]);
    stack.ready("demo", update);
    for (seq, error) in &errors {
        let old = stack.logs("demo", Some(*seq));
        assert_eq!(&old["error"], error, "{old:#}");
        check_link(&stack, &old["error"]);
    }
}

/// Criterion 13: a converge killed with its group while the second job runs
/// is recovered by the reconciler: the new execution waits for the job it
/// finds running before anything else runs, every migration is applied
/// once, and the seq's log holds both starts.
#[test]
fn a_kill_while_the_second_job_runs_recovers_with_each_migration_applied_once() {
    let stack = Stack::up("migkill");
    stack.arm("migrate", "hold 2");
    let seq = stack.create("demo", &[]);
    stack.hit("migrate", 1);
    stack.release("migrate");
    let (converge, _) = stack.hit("migrate", 2);
    let (pgid, _) = stat(converge).unwrap();
    kill_group(pgid);
    let _ = std::fs::remove_file(stack.faults().join("migrate.held"));
    let block = stack.ready("demo", seq);
    assert_eq!(stack.starts("demo"), 2);
    let applied = migrations(block["urls"]["hello"].as_str().unwrap());
    let ids: Vec<&str> = applied.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, MIGRATIONS, "{applied:?}");

    let logs = stack.logs("demo", None);
    assert_eq!(of_kind(&logs, "start").len(), 2, "{logs:#}");
    let second = last_start(&logs);
    let jobs = jobs_of(&stack, "demo");
    let started = of_kind(&second, "job-started");
    let names: Vec<Value> = started.iter().map(|e| e["job"].clone()).collect();
    assert_eq!(names, jobs, "{logs:#}");
    // No job of the second start began before the killed run of job 2
    // ended (its migration recorded when it ended, to the second).
    let ended = &applied[1].1;
    let first = started[0]["at"].as_str().unwrap();
    assert!(first[..19] >= ended[..19], "{first} before {ended}");
    for waited in of_kind(&second, "job-waited") {
        assert_eq!(waited["job"], jobs[1].as_str());
    }
}

/// Criteria 15 and 17: a destroy superseded by a create removes no log; a
/// destroy that ends `destroyed` cuts every seq of that life off at once,
/// also when its removal is cut short, and the next execution finishes it.
#[test]
fn logs_live_through_a_superseded_destroy_and_die_with_a_finished_one() {
    let stack = Stack::up("loglife");
    let failed = stack.create("demo", &["world=apply-fails"]);
    let error = check_failure(&stack, "demo", failed, "apply");
    let link = error["links"][0].as_str().unwrap().to_string();
    let ready = stack.create("demo", &[]);
    stack.ready("demo", ready);

    stack.arm("destroy", "hold 1");
    let handle = stack.call("destroy_staging", json!({ "name": "demo" }));
    let destroy = handle["seq"].as_u64().unwrap();
    stack.hit("destroy", 1);
    let create = stack.create("demo", &[]);
    stack.release("destroy");
    stack.ready("demo", create);
    for seq in [failed, ready, destroy] {
        stack.logs("demo", Some(seq));
    }
    assert_eq!(stack.logs("demo", Some(failed))["error"]["step"], "apply");
    assert_eq!(stack.open(&link, true).0, 200);
    let own = stack.logs("demo", Some(destroy));
    let steps: Vec<Value> = of_kind(&own, "step-started")
        .iter()
        .map(|e| e["step"].clone())
        .collect();
    assert_eq!(steps, ["destroy"], "{own:#}");
    assert!(of_kind(&own, "job-started").is_empty());
    assert_eq!(kinds(&own).last().unwrap(), "superseded");

    // A destroy killed right after its write of `destroyed`, before the
    // removal: its life is cut off at once, whatever is still stored.
    stack.arm("purge", "kill 1");
    let handle = stack.call("destroy_staging", json!({ "name": "demo" }));
    let ended = handle["seq"].as_u64().unwrap();
    let (converge, _) = stack.hit("purge", 1);
    gone(converge);
    let events = stack.data_dir().join("store/events/demo");
    assert!(std::fs::read_dir(&events).unwrap().count() > 0);
    assert_eq!(stack.staging("demo")["status"], "destroyed");
    assert_eq!(stack.open(&link, true).0, 404);
    assert!(
        stack
            .logs_refused("demo", Some(failed))
            .contains("destroyed")
    );

    let again = stack.create("demo", &[]);
    assert_eq!(again, ended + 1);
    stack.ready("demo", again);
    let new = stack.logs("demo", None);
    assert_eq!(kinds(&new)[0], "start");
    assert_eq!(kinds(&new).last().unwrap(), "finished");
    for old in 1..=ended {
        assert!(
            stack
                .logs_refused("demo", Some(old))
                .contains("a life a destroy ended")
        );
    }
    assert_eq!(stack.open(&link, true).0, 404);
    let left: Vec<String> = std::fs::read_dir(&events)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.contains('.'))
        .collect();
    assert_eq!(left, [again.to_string()], "{left:?}");
}

/// Criteria 18 and 19: on a stand serving the milestone-8 fixtures, the
/// unmodified milestone-8 build creates stagings; this build reads their
/// seq (an empty log), updates one to `ready` with the milestone-8 stack
/// (no job: `phases.migrate` null) and destroys the other from its
/// untouched bundle.
#[test]
fn stagings_of_the_milestone_8_build_are_read_updated_and_destroyed_by_this_build() {
    let bin = earlier_binary("build-milestone-8.sh");
    let mut stack = Stack::up_vars(
        "m8",
        &[
            ("SANDCASTLE_FIXTURES", "milestone-8"),
            ("SANDCASTLE_BIN", &bin),
        ],
    );
    let tree = |repo: &str, git_ref: &str| {
        let url = format!(
            "{}/repos/sandcastle-fixtures/{repo}/commits/{git_ref}",
            stack.get("SANDCASTLE_GITHUB_URL")
        );
        let body: Value = client().get(url).send().unwrap().json().unwrap();
        body["commit"]["tree"]["sha"].as_str().unwrap().to_string()
    };
    for repo in ["infra", "hello", "page"] {
        assert_eq!(tree(repo, "main"), tree(repo, "milestone-8"), "{repo}");
    }

    let demo = stack.create("demo", &[]);
    stack.ready("demo", demo);
    let kept = stack.create("kept", &[]);
    stack.ready("kept", kept);
    let bundle = stack.journal("kept")["bundles"]["last_good"].clone();

    stack.vars.remove("SANDCASTLE_BIN");
    stack.restart_serve();
    for (name, seq) in [("demo", demo), ("kept", kept)] {
        let logs = stack.logs(name, Some(seq));
        assert_eq!(logs["events"], json!([]), "{logs:#}");
        assert_eq!(logs["error"], Value::Null);
    }
    let update = stack.create("demo", &["world=feature"]);
    let block = stack.ready("demo", update);
    assert_eq!(block["phases"]["migrate"], Value::Null, "{block:#}");
    // Its milestone-8 seq recorded no outcome: a wait on it is refused at once.
    let refused = at_once("an unrecorded seq", || {
        stack.call_err("wait_staging", json!({ "name": "demo", "seq": demo }))
    });
    assert!(refused.contains("is not recorded"), "{refused}");
    let logs = stack.logs("demo", None);
    assert!(of_kind(&logs, "job-started").is_empty());
    assert_eq!(kinds(&logs).last().unwrap(), "finished");

    assert_eq!(stack.journal("kept")["bundles"]["last_good"], bundle);
    stack.destroyed("kept");
    stack.destroyed("demo");
    assert!(containers(stack.instance(), None).is_empty());
}

/// Criterion 14 across the upgrade: three starts of the milestone-8 build
/// die (writing no events); the pass of this build recording the failure
/// dies before its events. Its result is still settled into the empty log,
/// by the next reader, and kept after a successful update.
#[test]
fn a_crash_failure_recorded_over_a_milestone_8_seq_keeps_its_events() {
    use sandcastle_core::events;
    let bin = earlier_binary("build-milestone-8.sh");
    let mut stack = Stack::up_vars(
        "m8crash",
        &[
            ("SANDCASTLE_FIXTURES", "milestone-8"),
            ("SANDCASTLE_BIN", &bin),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
        ],
    );
    stack.arm("build", "kill 3");
    let seq = stack.create("demo", &[]);
    for n in 1..=3 {
        gone(stack.hit("build", n).0);
        if n < 3 {
            // One milestone-8 pass starts the next; none records the failure.
            until("a milestone-8 pass to start demo", 120, || {
                stack.pass().contains("started demo").then_some(())
            });
        }
    }
    stack.vars.remove("SANDCASTLE_BIN");
    stack.arm("crashed", "kill 1");
    until("a pass to record the crash", 120, || {
        stack.reconcile();
        (!stack.hits("crashed").is_empty()).then_some(())
    });
    let block = stack.wait("demo", seq, 60);
    assert_eq!(block["status"], "failed", "{block:#}");
    let store = sandcastle_local::FsStore::new(stack.data_dir().join("store"));
    assert_eq!(
        events::read(&store, "demo", seq).unwrap(),
        Default::default()
    );

    stack.restart_serve();
    stack.pass();
    let crashed = |stack: &Stack| {
        let logs = stack.logs("demo", Some(seq));
        assert_eq!(logs["error"], block["error"], "{logs:#}");
        assert_eq!(kinds(&logs), ["failed", "finished"], "{logs:#}");
        let failed = &of_kind(&logs, "failed")[0];
        assert_eq!(failed["message"], block["error"]["message"]);
        assert_eq!(of_kind(&logs, "finished")[0]["status"], "failed");
    };
    crashed(&stack);
    let update = stack.create("demo", &[]);
    stack.ready("demo", update);
    crashed(&stack);
    stack.destroyed("demo");
}

/// The event bound, overflowed in a real run: a seq whose log already holds
/// more events than the bound (written into the Store while its build is
/// held) ends with the bound kept, the oldest events dropped and counted,
/// and its terminal event kept.
#[test]
fn the_event_bound_keeps_a_runs_terminal_event() {
    use sandcastle_core::events::{self, MAX_EVENTS};
    let stack = Stack::up("bound");
    stack.arm("build", "hold 1");
    let seq = stack.create("demo", &[]);
    stack.hit("build", 1);
    let store = sandcastle_local::FsStore::new(stack.data_dir().join("store"));
    for n in 0..MAX_EVENTS + 20 {
        events::append(&store, "demo", seq, "filler", json!({ "n": n })).unwrap();
    }
    stack.release("build");
    stack.ready("demo", seq);
    let logs = stack.logs("demo", Some(seq));
    let all = kinds(&logs);
    assert_eq!(all.len(), MAX_EVENTS, "{logs:#}");
    assert!(logs["dropped"].as_u64().unwrap() > 20, "{logs:#}");
    assert!(
        !all.contains(&"start".to_string()),
        "the oldest went first: {all:?}"
    );
    assert_eq!(all.last().unwrap(), "finished");
    assert_eq!(of_kind(&logs, "finished")[0]["status"], "ready");
    assert_eq!(of_kind(&logs, "job-finished").len(), 2);
}

/// Failures as answers (milestone 10, part 1).
impl Stack {
    /// The names list_stagings shows, sorted.
    fn listed(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .list()
            .as_array()
            .unwrap()
            .iter()
            .map(|staging| staging["name"].as_str().unwrap().to_string())
            .collect();
        names.sort();
        names
    }

    /// Restarts `serve` with `SANDCASTLE_STAGINGS=limit` written into the
    /// config (`none`: no limit).
    fn limit(&mut self, limit: &str) {
        self.vars.insert("SANDCASTLE_STAGINGS".into(), limit.into());
        self.restart_serve();
    }
}

/// `call` answered within a few seconds (no wait on nothing).
fn at_once<T>(what: &str, call: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let answer = call();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{what} took {:?}",
        started.elapsed()
    );
    answer
}

/// Criteria 1–7: every refusal of the five tools is a tool result with
/// `isError: true` and its message; a refused create or destroy writes only
/// its rejected receipt and replays its refusal; a refused read and a
/// malformed request id write nothing; protocol problems stay protocol
/// errors (401 without a token, a JSON-RPC parse error for a body that is
/// not JSON); a seq that does not decode is a tool error.
#[test]
fn refusals_are_tool_results_and_protocol_errors_stay_protocol_errors() {
    let stack = Stack::up("refusals");
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "list_stagings", "arguments": {} } });
    assert_eq!(stack.post_mcp(None, &call).status(), 401);
    let response = client()
        .post(stack.get("SANDCASTLE_MCP_URL"))
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .bearer_auth(stack.get("SANDCASTLE_TOKEN"))
        .body("{\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": ")
        .send()
        .unwrap();
    let status = response.status();
    let body: Value = response.json().unwrap();
    assert_eq!(body["error"]["code"], -32700, "{status}: {body}");
    let typed = stack.call_err(
        "wait_staging",
        json!({ "name": "demo", "seq": "1", "timeout": 1 }),
    );
    assert!(typed.contains("expected u64"), "{typed}");

    // A malformed request id: refused, nothing written.
    for tool in ["create_staging", "destroy_staging"] {
        let error = stack.call_err(tool, json!({ "name": "demo", "request_id": "Bad/Id" }));
        assert!(error.contains("request id"), "{error}");
    }
    assert!(stack.receipts().is_empty());

    // Refused commands: one rejected receipt each, replayed by a retry.
    let refusals = [
        ("create_staging", json!({ "name": "Demo" }), "invalid name"),
        (
            "create_staging",
            json!({ "name": "demo", "overrides": ["hello=main", "hello=feature"] }),
            "twice",
        ),
        (
            "create_staging",
            json!({ "name": "demo", "overrides": ["hello"] }),
            "not svc=ref",
        ),
        (
            "create_staging",
            json!({ "name": "demo", "overrides": ["hello=nowhere"] }),
            "nowhere",
        ),
        (
            "destroy_staging",
            json!({ "name": "ghost" }),
            "no staging named ghost",
        ),
    ];
    for (n, (tool, mut arguments, says)) in refusals.into_iter().enumerate() {
        let id = format!("refused-{n}");
        arguments["request_id"] = id.clone().into();
        let refused = stack.call_err(tool, arguments.clone());
        assert!(refused.contains(says), "{says:?} not in {refused}");
        assert_eq!(stack.call_err(tool, arguments), refused);
        assert_eq!(stack.receipt(&id, "rejected")["refusal"], refused);
    }
    let receipts = stack.receipts();
    assert_eq!(receipts.len(), 5, "{receipts:?}");
    assert!(!stack.data_dir().join("store/journal").exists());
    assert_eq!(stack.listed(), Vec::<String>::new());

    // Refused reads: their messages, nothing written.
    for (tool, arguments) in [
        ("get_staging", json!({ "name": "ghost" })),
        ("wait_staging", json!({ "name": "ghost", "seq": 1 })),
        ("get_staging_logs", json!({ "name": "ghost" })),
        ("get_staging_logs", json!({ "name": "Ghost", "seq": 2 })),
    ] {
        let refused = at_once(tool, || stack.call_err(tool, arguments));
        assert!(refused.contains("no staging named"), "{tool}: {refused}");
    }
    assert_eq!(stack.receipts(), receipts);
    assert!(!stack.data_dir().join("store/journal").exists());
}

/// Criteria 8–11: at `limits.stagings: 2` two stagings, one failed, refuse
/// a third name (naming the limit and both) and admit updates of either; an
/// admitted destroy frees the place; a destroy that ended failed takes it
/// again and is named.
#[test]
fn the_staging_limit_refuses_a_new_name_and_never_an_update_or_a_destroy() {
    let stack = Stack::up_vars("limit", &[("SANDCASTLE_STAGINGS", "2")]);
    let alpha = stack.create("alpha", &[]);
    let beta = stack.create("beta", &["hello=broken-build"]);
    stack.ready("alpha", alpha);
    assert_eq!(stack.wait("beta", beta, 600)["status"], "failed");

    let gamma = json!({ "name": "gamma", "request_id": "gamma-1" });
    let refused = stack.call_err("create_staging", gamma.clone());
    for part in ["limits.stagings is 2", "alpha, beta"] {
        assert!(refused.contains(part), "{part:?} not in {refused}");
    }
    assert_eq!(stack.receipt("gamma-1", "rejected")["refusal"], refused);
    assert_eq!(stack.call_err("create_staging", gamma), refused);
    assert!(!stack.data_dir().join("store/journal/gamma").exists());
    assert_eq!(stack.listed(), ["alpha", "beta"]);

    // Updates of either are admitted and run.
    let fixed = stack.create("beta", &[]);
    let alpha = stack.create("alpha", &["world=feature"]);
    stack.ready("beta", fixed);
    stack.ready("alpha", alpha);

    // An admitted destroy frees beta's place: gamma is admitted. gamma is
    // made of the `undestroyable` stack (its variable for the create only).
    let infra = stack.sha_in(INFRA, "main");
    let destroy = stack.call("destroy_staging", json!({ "name": "beta" }));
    stack.undestroyable_var(true);
    let undestroyable = stack.sha_in(INFRA, "undestroyable");
    stack.git_in(INFRA, &["update-ref", "refs/heads/main", &undestroyable]);
    let gamma = stack.create("gamma", &[]);
    let destroyed = stack.wait("beta", destroy["seq"].as_u64().unwrap(), 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    stack.ready("gamma", gamma);
    stack.git_in(INFRA, &["update-ref", "refs/heads/main", &infra]);
    stack.undestroyable_var(false);

    // gamma's destroy frees its place while it runs, and takes it again
    // once it ended failed.
    let destroy = stack.call("destroy_staging", json!({ "name": "gamma" }));
    let failed = stack.wait("gamma", destroy["seq"].as_u64().unwrap(), 600);
    assert_eq!(failed["status"], "failed", "{failed:#}");
    assert_eq!(failed["error"]["step"], "destroy", "{failed:#}");
    let refused = stack.call_err("create_staging", json!({ "name": "delta" }));
    assert!(refused.contains("alpha, gamma"), "{refused}");
    assert!(!stack.data_dir().join("store/journal/delta").exists());
}

/// Criteria 12 and 13: at limit 1, staging A's destroy in progress frees
/// its place for B, and a create of A is still admitted (an update) and
/// supersedes the destroy; of two creates of new names sent at once for
/// the last place exactly one is admitted, the other refused naming the
/// winner, and its retry after a place is freed answers that refusal.
#[test]
fn at_the_limit_an_update_supersedes_a_destroy_and_one_of_two_creates_wins() {
    let mut stack = Stack::up_vars("limit-one", &[("SANDCASTLE_STAGINGS", "1")]);
    let alpha = stack.create("alpha", &[]);
    stack.ready("alpha", alpha);
    stack.arm("destroy", "hold 1");
    let destroy = stack.call("destroy_staging", json!({ "name": "alpha" }))["seq"]
        .as_u64()
        .unwrap();
    stack.hit("destroy", 1);
    let bravo = stack.create("bravo", &["hello=broken-build"]);
    let again = stack.create("alpha", &[]);
    assert_eq!(again, destroy + 1);
    let replaced = at_once("a wait on the replaced destroy", || {
        stack.wait_reply("alpha", destroy, 600)
    });
    assert_eq!(replaced["superseded_by"], again, "{replaced:#}");
    stack.release("destroy");
    stack.ready("alpha", again);
    assert_eq!(stack.wait("bravo", bravo, 600)["status"], "failed");

    // One place left at limit 3: two new names compete for it.
    stack.limit("3");
    let ask = |name: &str| json!({ "name": name, "overrides": ["hello=broken-build"], "request_id": format!("{name}-1") });
    let (charlie, delta) = std::thread::scope(|scope| {
        let charlie = scope.spawn(|| stack.rpc("create_staging", ask("charlie")));
        let delta = scope.spawn(|| stack.rpc("create_staging", ask("delta")));
        (charlie.join().unwrap(), delta.join().unwrap())
    });
    let won = |reply: &Value| reply["result"]["isError"] == false;
    assert!(won(&charlie) != won(&delta), "{charlie:#}\n{delta:#}");
    let (winner, loser) = if won(&charlie) {
        ("charlie", "delta")
    } else {
        ("delta", "charlie")
    };
    let refused = stack.call_err("create_staging", ask(loser));
    assert!(
        refused.contains(&format!("alpha, bravo, {winner}"))
            || refused.contains(&format!("alpha, {winner}, bravo")),
        "{refused}"
    );
    assert_eq!(
        stack.receipt(&format!("{loser}-1"), "rejected")["refusal"],
        refused
    );
    assert!(!stack.data_dir().join("store/journal").join(loser).exists());
    // A place freed: the refused request id still answers its refusal.
    let destroy = stack.call("destroy_staging", json!({ "name": "bravo" }))["seq"]
        .as_u64()
        .unwrap();
    assert_eq!(stack.call_err("create_staging", ask(loser)), refused);
    // bravo applied nothing: its destroy may already have ended, unlisting it.
    assert_eq!(stack.wait("bravo", destroy, 600)["status"], "destroyed");
    let mut names = vec!["alpha", winner];
    names.sort();
    assert_eq!(stack.listed(), names);
}

/// Criterion 14: `none` admits what a limit refused; `0` refuses every new
/// name while updates and destroys of existing stagings work.
#[test]
fn no_limit_admits_what_a_limit_refuses_and_zero_admits_no_new_name() {
    let mut stack = Stack::up_vars("limit-zero", &[("SANDCASTLE_STAGINGS", "1")]);
    let alpha = stack.create("alpha", &["hello=broken-build"]);
    assert_eq!(stack.wait("alpha", alpha, 600)["status"], "failed");
    let bravo = json!({ "name": "bravo", "overrides": ["hello=broken-build"] });
    let refused = stack.call_err("create_staging", bravo.clone());
    assert!(refused.contains("limits.stagings is 1"), "{refused}");

    stack.limit("none");
    let config = std::fs::read_to_string(stack.data_dir().join("config.yaml")).unwrap();
    assert!(!config.contains("stagings"), "{config}");
    let bravo = stack.call("create_staging", bravo)["seq"].as_u64().unwrap();
    assert_eq!(stack.wait("bravo", bravo, 600)["status"], "failed");
    assert_eq!(stack.listed(), ["alpha", "bravo"]);

    stack.limit("0");
    let refused = stack.call_err("create_staging", json!({ "name": "charlie" }));
    assert!(refused.contains("limits.stagings is 0"), "{refused}");
    let fixed = stack.create("alpha", &[]);
    stack.ready("alpha", fixed);
    stack.destroyed("bravo");
    assert_eq!(stack.listed(), ["alpha"]);
}

/// Criteria 15–19: a seq never issued is refused at once; a superseded seq
/// answers at once with the seq the journal records; an older terminal seq
/// its own status and error; the current seq is waited on until ready; a
/// destroy's handle answers destroyed, and is refused once the name lives
/// again.
#[test]
fn wait_answers_at_once_when_there_is_nothing_to_wait_for() {
    let stack = Stack::up("wait");
    let first = stack.create("demo", &[]);
    let second = stack.create("demo", &["world=feature"]);
    let third = stack.create("demo", &[]);
    assert_eq!((first, second, third), (1, 2, 3));
    let refused = at_once("seq 99", || {
        stack.call_err("wait_staging", json!({ "name": "demo", "seq": 99 }))
    });
    assert!(refused.contains("never issued seq 99"), "{refused}");
    for (seq, by) in [(first, second), (second, third)] {
        let reply = at_once("a superseded seq", || stack.wait_reply("demo", seq, 600));
        assert_eq!(reply["superseded_by"], by, "{reply:#}");
        assert_eq!(reply["result"]["seq"], seq, "{reply:#}");
    }
    stack.ready("demo", third);

    // The current seq, held in its apply, is waited on until it is ready.
    stack.arm("apply", "hold 1");
    let fourth = stack.create("demo", &["world=feature"]);
    stack.hit("apply", 1);
    let (sent, waited) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| sent.send(stack.wait_reply("demo", fourth, 600)).unwrap());
        assert!(waited.recv_timeout(Duration::from_secs(3)).is_err());
        stack.release("apply");
        let reply = waited.recv_timeout(Duration::from_secs(590)).unwrap();
        assert_eq!(reply["result"]["status"], "ready", "{reply:#}");
        assert_eq!(reply["result"]["seq"], fourth);
    });

    // Older seqs that ended answer their own outcome, not the newer one's.
    let broken = stack.create("demo", &["hello=broken-build"]);
    let failed = stack.wait("demo", broken, 600);
    assert_eq!(failed["status"], "failed", "{failed:#}");
    let fifth = stack.create("demo", &[]);
    for (seq, status) in [(fourth, "ready"), (broken, "failed")] {
        let reply = at_once("an older seq", || stack.wait_reply("demo", seq, 600));
        assert_eq!(reply["superseded_by"], Value::Null, "{reply:#}");
        assert_eq!(reply["result"]["seq"], seq, "{reply:#}");
        assert_eq!(reply["result"]["status"], status, "{reply:#}");
    }
    let old = stack.wait("demo", broken, 1);
    assert_eq!(old["error"], failed["error"]);
    stack.ready("demo", fifth);

    // A destroy's handle answers destroyed; refused once the name lives again.
    let destroy = stack.call("destroy_staging", json!({ "name": "demo" }))["seq"]
        .as_u64()
        .unwrap();
    assert_eq!(stack.wait("demo", destroy, 600)["status"], "destroyed");
    stack.create("demo", &[]);
    for seq in [destroy, third] {
        let refused = at_once("a seq of an ended life", || {
            stack.call_err("wait_staging", json!({ "name": "demo", "seq": seq }))
        });
        assert!(refused.contains("a destroy ended"), "{refused}");
    }
}

/// Criteria 21 and 22: stagings of the milestone-9 build (ready with
/// superseded seqs, and a broken build) are read, waited on, updated and
/// destroyed by this build; the old build failure is answered without a
/// path and its link serves the whole log.
#[test]
fn stagings_of_the_milestone_9_build_are_read_waited_on_updated_and_destroyed() {
    let bin = earlier_binary("build-milestone-9.sh");
    let mut stack = Stack::up_vars("m9", &[("SANDCASTLE_BIN", &bin)]);
    let data = stack.data_dir().to_string_lossy().into_owned();
    let first = stack.create("demo", &[]);
    let second = stack.create("demo", &["world=feature"]);
    let third = stack.create("demo", &[]);
    let broken = stack.create("broken", &["hello=broken-build"]);
    stack.ready("demo", third);
    let old = stack.wait("broken", broken, 600);
    assert_eq!(old["status"], "failed", "{old:#}");
    let message = old["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(&data),
        "milestone 9 named its log: {message}"
    );

    stack.vars.remove("SANDCASTLE_BIN");
    stack.restart_serve();
    for (seq, by) in [(first, second), (second, third)] {
        let reply = at_once("a superseded seq", || stack.wait_reply("demo", seq, 600));
        assert_eq!(reply["superseded_by"], by, "{reply:#}");
    }
    assert_eq!(stack.wait("demo", third, 600)["status"], "ready");
    let error = check_failure(&stack, "broken", broken, "build");
    let message = error["message"].as_str().unwrap();
    assert!(
        !message.contains(&data) && !message.contains("; log"),
        "{message}"
    );
    assert!(message.contains("buildx build failed"), "{message}");
    let logs = stack.logs("broken", Some(broken));
    for failure in of_kind(&logs, "failed") {
        assert_eq!(failure["message"], error["message"], "{logs:#}");
    }

    let update = stack.create("demo", &["world=feature"]);
    stack.ready("demo", update);
    let fixed = stack.create("broken", &[]);
    stack.ready("broken", fixed);
    let reply = at_once("the old failed seq", || {
        stack.wait_reply("broken", broken, 600)
    });
    assert_eq!(reply["result"]["status"], "failed", "{reply:#}");
    assert_eq!(reply["result"]["error"]["message"], error["message"]);
    stack.destroyed("demo");
    stack.destroyed("broken");
}

/// Criteria 9 and 21: a staging left `failed` by the expiry destroy of the
/// milestone 10 build is retried by this build once `serve` restarts on it,
/// and ends `destroyed`; another staging of that build is read, updated and
/// destroyed by this one.
#[test]
fn a_failed_expiry_destroy_of_the_milestone_10_build_is_retried_by_this_build() {
    let bin = earlier_binary("build-milestone-10.sh");
    let mut stack = Stack::up_vars(
        "m10",
        &[
            ("SANDCASTLE_BIN", &bin),
            ("SANDCASTLE_TTL", "2h"),
            ("SANDCASTLE_RECONCILE_EVERY", "3600"),
            ("SANDCASTLE_EXPIRY_RETRY", "6"),
        ],
    );
    let other = stack.create("other", &[]);
    let other_block = stack.ready("other", other);
    stack.vars.insert("SANDCASTLE_TTL".into(), "60s".into());
    stack.restart_serve();
    let infra = stack.undestroyable();
    let seq = stack.create("old", &[]);
    let block = stack.ready("old", seq);
    stack.undestroyable_var(false);
    stack.past(&block);
    // Milestone 10's pass queues the destroy, which fails.
    let out = stack.pass();
    assert!(out.contains(&expired_line("old", &block)), "{out}");
    let failed = stack.wait("old", seq + 1, 600);
    assert_eq!(failed["status"], "failed", "{failed:#}");

    // The cause removed and the retry due before the restart: this build's
    // startup pass or a later manual one queues it, once.
    let due = stack.finished_at("old", seq + 1) + TimeDelta::seconds(6);
    let mut receipts = stack.receipts();
    stack.undestroyable_var(true);
    until("the retry to be due", 60, || {
        (Utc::now() > due).then_some(())
    });
    stack.vars.remove("SANDCASTLE_BIN");
    stack.restart_serve();
    let retry = retry_id("old", &block, 1);
    let receipt = until("this build to queue the retry", 600, || {
        stack.pass();
        let path = stack.data_dir().join("store/receipts").join(&retry);
        let receipt = path.exists().then(|| stack.receipt_now(&retry))?;
        (receipt["handle"] != Value::Null).then_some(receipt)
    });
    assert!(time(&receipt["issued_at"]) >= due, "due {due}: {receipt:#}");
    receipts.push(retry.clone());
    receipts.sort();
    assert_eq!(stack.receipts(), receipts);
    check_expiry_receipt(&receipt, "old", seq + 2, &block["expires_at"]);
    let destroyed = stack.wait("old", seq + 2, 600);
    assert_eq!(destroyed["status"], "destroyed", "{destroyed:#}");
    stack.nothing_left("old");

    stack.git_in(INFRA, &["update-ref", "refs/heads/main", &infra]);
    let now = stack.staging("other");
    assert_eq!(now["status"], "ready", "{now:#}");
    assert_eq!(now["expires_at"], other_block["expires_at"]);
    let update = stack.create("other", &["hello=feature"]);
    stack.ready("other", update);
    stack.destroyed("other");
}
