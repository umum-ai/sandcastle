//! End-to-end tests on the local adapter: each starts its own instance with
//! `scripts/stack-up.sh` under a key of its own (so they run in parallel with
//! each other and with a stack up), talks MCP to it, and removes it with
//! `scripts/stack-down.sh`, also when it fails.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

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
    /// The reconciler tick `serve` starts with (seconds); the stand's default if none.
    tick: Option<u64>,
}

impl Stack {
    /// A stack whose EPIC_ID is `t<pid>-<test>`.
    fn up(test: &str) -> Stack {
        Stack::up_with(test, None)
    }

    /// A stack whose `serve` runs a reconciler pass every `tick` seconds.
    fn up_with(test: &str, tick: Option<u64>) -> Stack {
        let key = format!("t{}-{test}", std::process::id());
        let mut stack = Stack {
            key,
            out: BTreeMap::new(),
            tick,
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
        if let Some(tick) = self.tick {
            command.env("SANDCASTLE_RECONCILE_EVERY", tick.to_string());
        }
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

    /// Calls an MCP tool that must refuse; the error's message.
    fn call_err(&self, tool: &str, arguments: Value) -> String {
        let reply = self.rpc(tool, arguments);
        let message = match &reply["error"]["message"] {
            Value::String(message) => message.clone(),
            _ => {
                assert_eq!(
                    reply["result"]["isError"], true,
                    "{tool} did not fail: {reply}"
                );
                reply["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string()
            }
        };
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
        let git_dir = self.data_dir().join("github").join(REPO).join(".git");
        let status = Command::new("git")
            .arg(format!("--git-dir={}", git_dir.display()))
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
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
        assert_eq!(self.staging(name)["status"], "destroyed");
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
    assert_eq!(stack.staging("demo"), block);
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
    assert_eq!(stack.wait_reply("demo", b_seq, 1)["superseded_by"], d_seq);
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
    assert_eq!(containers(stack.instance(), Some("demo")).len(), 1);
    let waited = stack.wait_reply("demo", a, 1);
    assert_eq!(waited["superseded_by"], b);
    assert_eq!(waited["result"], block);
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
        })
    };
    assert_eq!(
        stack.list(),
        json!([entry(&failed), entry(&one), entry(&two)])
    );

    stack.destroy("one", one["urls"]["hello"].as_str().unwrap());
    let two_url = two["urls"]["hello"].as_str().unwrap();
    let two_sha = two["composition"]["hello"]["sha"].as_str().unwrap();
    assert_eq!(answer(two_url).as_deref(), Some(two_sha));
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
    let waited = stack.wait_reply("demo", first, 1);
    assert_eq!(waited["superseded_by"], Value::Null);
    assert_eq!(waited["result"]["status"], "destroyed");

    let second = stack.create("demo", &[]);
    assert_eq!(second, first + 2);
    stack.ready("demo", second);
    let waited = stack.wait_reply("demo", first, 1);
    assert_eq!(waited["superseded_by"], Value::Null);
    assert_eq!(waited["result"]["seq"], second);
    assert_eq!(containers(stack.instance(), Some("demo")).len(), 1);
}

#[test]
fn a_milestone_1_journal_stays_usable() {
    let stack = Stack::up("legacy");
    let seq = stack.create("demo", &[]);
    let block = stack.ready("demo", seq);
    // The journal as milestone 1 wrote it: `{desired: {seq, op, overrides}, result}`.
    let old = json!({
        "desired": { "seq": seq, "op": "up", "overrides": {} },
        "result": block,
    });
    let journal = stack.data_dir().join("store/journal/demo");
    std::fs::write(&journal, serde_json::to_vec_pretty(&old).unwrap()).unwrap();

    assert_eq!(stack.staging("demo"), block);
    let waited = stack.wait_reply("demo", seq, 1);
    assert_eq!(
        (&waited["result"], &waited["superseded_by"]),
        (&block, &Value::Null)
    );
    let listed = stack.list();
    assert_eq!(listed[0]["seq"], seq, "{listed:#}");
    assert_eq!(listed[0]["status"], "ready");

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
            let name = format!("\"/sandcastle-{}.demo-hello\"", stack.instance());
            assert!(
                text.contains(&name) && text.contains("already in use"),
                "{block:#}"
            );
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
    stack.ready("demo", seq);
    assert_eq!(stack.starts("demo"), 2);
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
    let stack = Stack::up("crash3");
    stack.arm("build", "kill 3");
    let seq = stack.create("demo", &[]);
    let block = stack.wait("demo", seq, 600);
    assert_eq!(block["status"], "failed", "{block:#}");
    let message = block["error"]["message"].as_str().unwrap();
    assert!(message.contains("crashed repeatedly"), "{block:#}");
    assert_eq!(stack.starts("demo"), 3);
    for (converge, _) in stack.hits("build") {
        gone(converge);
    }
    assert_eq!(stack.hits("build").len(), 3);

    let again = stack.create("demo", &[]);
    stack.ready("demo", again);
    assert_eq!(stack.starts("demo"), 1);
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

    // Two passes at once: exactly one starts it.
    stack.arm("build", "kill 1");
    let fourth = stack.create("demo", &[]);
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
