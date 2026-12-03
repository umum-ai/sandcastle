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
