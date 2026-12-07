//! What `scripts/stack-lib.sh` derives from `EPIC_ID` for `stack-up` and
//! `stack-down`: the data directory, the Docker label and the pattern that
//! selects the instance's processes. Ports are not derived: each daemon binds
//! port 0 and the system gives it a free one.
//!
//! The tests are grouped by subject in the submodules declared below; this
//! file keeps the helpers several groups share, and [`Stand`].

use std::{path::Path, process::Command};

mod approval;
mod comments;
mod config;
mod control;
mod docker_context;
mod gate;
mod id;
mod login;
mod registry;
mod restart;
mod stack;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// Sources stack-lib.sh with `EPIC_ID` (unset for `None`) and runs `script`.
fn lib(epic_id: Option<&str>, script: &str) -> (i32, String) {
    let mut bash = Command::new("bash");
    bash.arg("-c")
        .arg(format!("source scripts/stack-lib.sh; {script}"))
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", "/state")
        .env_remove("EPIC_ID")
        .env_remove("SANDCASTLE_TTL")
        .env_remove("SANDCASTLE_EXPIRY_INTERVAL")
        .env_remove("SANDCASTLE_STAGINGS");
    if let Some(id) = epic_id {
        bash.env("EPIC_ID", id);
    }
    let out = bash.output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    (out.status.code().unwrap(), text.trim().into())
}

/// The instance settings `stack_settings` writes, parsed as `serve` parses
/// them.
fn settings() -> sandcastle_core::config::Settings {
    let text = lib_out("stack_settings 4242 http://gh reg:5000", &[]);
    sandcastle_core::config::Settings::from_yaml(&text).unwrap()
}

/// The output of `script` after `stack-lib.sh` for the instance `epic-a`,
/// with the default limits but those `env` sets; it holds no token.
fn lib_out(script: &str, env: &[(&str, &str)]) -> String {
    let mut bash = Command::new("bash");
    bash.arg("-c")
        .arg(format!(
            "source scripts/stack-lib.sh; check_limits && {script}"
        ))
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", "/state")
        .env("EPIC_ID", "epic-a")
        .env_remove("SANDCASTLE_TTL")
        .env_remove("SANDCASTLE_EXPIRY_INTERVAL")
        .env_remove("SANDCASTLE_STAGINGS")
        .envs(env.iter().copied());
    let out = bash.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.contains("tokens"), "{text}");
    text
}

/// A stand of `EPIC_ID` `t` under a state directory of the test's own, saved
/// as stack-up saves it (serve on port 4242), with processes of the test in
/// the roles of serve and the fake GitHub; dropping it kills their groups.
struct Stand {
    state: tempfile::TempDir,
    /// `XDG_STATE_HOME` of `lib`: the state directory, or a directory in it.
    home: std::path::PathBuf,
    children: Vec<std::process::Child>,
}

impl Stand {
    fn new() -> Self {
        Self::with(4242, "http://127.0.0.1:1")
    }

    /// A stand whose serve has the port `serve` and whose fake GitHub the URL
    /// `github`.
    fn with(serve: u16, github: &str) -> Self {
        Self::under(None, serve, github)
    }

    /// The same, with `lib`'s `XDG_STATE_HOME` the directory `sub` of the
    /// state directory, if given.
    fn under(sub: Option<&str>, serve: u16, github: &str) -> Self {
        let state = tempfile::tempdir().unwrap();
        let home = sub.map_or_else(|| state.path().to_owned(), |sub| state.path().join(sub));
        let stand = Self {
            state,
            home,
            children: Vec::new(),
        };
        let dir = stand.dir();
        for sub in ["bin", "logs", "data"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(dir.join("settings.yaml"), "version: 1\n").unwrap();
        let (code, _, err) = stand.lib(&format!(
            r#"stack_scripts && stack_env {serve} {github} tok 127.0.0.1:4243 >"$STACK_DIR/stack.env""#
        ));
        assert_eq!(code, 0, "{err}");
        stand
    }

    fn dir(&self) -> std::path::PathBuf {
        self.home.join("sandcastle/stacks/t")
    }

    /// Runs `script` after stack-lib.sh: its code, stdout and stderr.
    fn lib(&self, script: &str) -> (i32, String, String) {
        let out = Command::new("bash")
            .arg("-c")
            .arg(format!("source scripts/stack-lib.sh; {script}"))
            .current_dir(ROOT)
            .env("XDG_STATE_HOME", &self.home)
            // where stand scripts are linked when the stand's directory needs quoting
            .env("TMPDIR", self.state.path())
            .env("EPIC_ID", "t")
            // only a fresh start of stack-up tears down: an inherited value does not count
            .env("TEARDOWN", "1")
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap().trim().to_owned();
        (
            out.status.code().unwrap(),
            text(out.stdout),
            text(out.stderr),
        )
    }

    /// Runs `script` as stack-up does on a saved stand: after stack-lib.sh
    /// and the stand's stack.env, its polling loops spinning instead of
    /// sleeping.
    fn up(&self, script: &str) -> (i32, String, String) {
        self.lib(&format!(
            r#"source "$STACK_DIR/stack.env"; deadline=$((SECONDS + 10)); pause() {{ :; }}; {script}"#
        ))
    }

    /// Starts `bash -c script` leading a process group of its own, as
    /// stack-up starts each process, and records it as `role`.
    fn spawn(&mut self, role: &str, script: &str) -> u32 {
        use std::os::unix::process::CommandExt;
        let child = Command::new("bash")
            .args(["-c", script])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        self.children.push(child);
        let record = format!(r#"echo "{pid} $(started {pid})" >"$STACK_DIR/{role}.id""#);
        assert_eq!(self.lib(&record).0, 0);
        pid
    }

    /// Kills the leader `pid` alone (as `kill -9 <pid>`) and leaves it a
    /// zombie: dead, not reaped yet, its pid and start still in `ps`.
    fn kill_leader(&mut self, pid: u32) {
        self.child(pid).kill().unwrap();
        // SIGKILL is delivered asynchronously: wait for the exit, leaving it unreaped (WNOWAIT)
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let waited = unsafe {
            libc::waitid(
                libc::P_PID,
                pid,
                &raw mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        assert_eq!(waited, 0, "{}", std::io::Error::last_os_error());
        let state = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        assert!(String::from_utf8(state.stdout).unwrap().starts_with('Z'));
    }

    fn reap(&mut self, pid: u32) {
        self.child(pid).wait().unwrap();
    }

    fn child(&mut self, pid: u32) -> &mut std::process::Child {
        self.children.iter_mut().find(|c| c.id() == pid).unwrap()
    }

    fn alive(&self, role: &str) -> bool {
        self.lib(&format!("alive {role}")).0 == 0
    }

    /// The stand's copy of the binary: a script of the test.
    fn bin(&self, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let bin = self.dir().join("bin/sandcastle");
        std::fs::write(&bin, format!("#!/usr/bin/env bash\n{script}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        let recorded = std::fs::read_to_string(self.dir().join("pids")).unwrap_or_default();
        let groups = recorded.lines().filter_map(|l| l.split(' ').next());
        let children: Vec<String> = self.children.iter().map(|c| c.id().to_string()).collect();
        for group in groups.chain(children.iter().map(String::as_str)) {
            let _ = Command::new("kill")
                .args(["-s", "KILL", "--", &format!("-{group}")])
                .output();
        }
        for child in &mut self.children {
            let _ = child.wait();
        }
    }
}

/// The `access_token` the [`stand_double`] issues for demo-agent's GitHub token
/// and for the code [`CODE`].
const ISSUED: &str = "sandcastle-token-from-the-double";
/// The token the double issues for the approver's GitHub token.
const ISSUED_APPROVER: &str = "approver-token-from-the-double";
const CODE: &str = "the-code-of-the-double";
/// The refresh token the double issues, and the one it refreshes.
const REFRESHED: &str = "refresh-token-from-the-double";
const REFRESH: &str = "the-refresh-token-of-the-double";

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

/// The same, refusing demo-agent's exchange (`invalid_request`, as `serve`
/// refuses an account no approved config allows) until the file `approved`
/// exists, when given: what the [`approving_bin`]'s `approve-config` writes.
fn stand_double_approving(
    approved: Option<std::path::PathBuf>,
) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = seen.clone();
    let allowed = sandcastle_local::fake_github::USERS[0].1;
    let approver_github = sandcastle_local::fake_github::USERS[2].1;
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let (mut line, mut length) = (String::new(), 0);
            while reader.read_line(&mut line).unwrap() > 2 {
                let lower = line.to_ascii_lowercase();
                if let Some(n) = lower.strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                line.clear();
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8(body).unwrap();
            let first = first.trim_end().to_owned();
            let ok = r#"{"status":"ok"}"#.to_owned();
            let unapproved = approved.as_ref().is_some_and(|a| !a.exists());
            let refused_agent = unapproved && body.contains(&format!("subject_token={allowed}"));
            let (status, extra, answer) = match first.as_str() {
                "GET /v1/health HTTP/1.1" | "GET /repos/demo/hello HTTP/1.1" => ("200 OK", "", ok),
                "POST /mcp HTTP/1.1" => (
                    "401 Unauthorized",
                    "WWW-Authenticate: Bearer resource_metadata=\"x\"\r\n",
                    String::new(),
                ),
                "POST /oauth/token HTTP/1.1"
                    if !refused_agent
                        && body.split('&').any(|f| {
                            [allowed, approver_github]
                                .map(|t| format!("subject_token={t}"))
                                .contains(&f.to_owned())
                        }) =>
                {
                    let issued = if body.contains(approver_github) {
                        ISSUED_APPROVER
                    } else {
                        ISSUED
                    };
                    let token = format!(
                        r#"{{"access_token":"{issued}","issued_token_type":"urn:ietf:params:oauth:token-type:access_token","token_type":"Bearer","expires_in":3600}}"#
                    );
                    ("200 OK", "", token)
                }
                "POST /oauth/token HTTP/1.1"
                    if body.split('&').any(|f| {
                        f == format!("code={CODE}") || f == format!("refresh_token={REFRESH}")
                    }) =>
                {
                    let token = format!(
                        r#"{{"access_token":"{ISSUED}","expires_in":3600,"refresh_token":"{REFRESHED}","token_type":"Bearer"}}"#
                    );
                    ("200 OK", "", token)
                }
                "POST /oauth/token HTTP/1.1" if body.contains("grant_type=refresh_token") => (
                    "400 Bad Request",
                    "",
                    r#"{"error":"invalid_grant","error_description":"no such refresh token"}"#
                        .into(),
                ),
                "POST /oauth/token HTTP/1.1" if body.contains("grant_type=authorization_code") => (
                    "400 Bad Request",
                    "",
                    r#"{"error":"invalid_grant","error_description":"no such code"}"#.into(),
                ),
                "POST /oauth/token HTTP/1.1" => (
                    "400 Bad Request",
                    "",
                    r#"{"error":"invalid_request","error_description":"no allowed account"}"#
                        .into(),
                ),
                _ => ("404 Not Found", "", String::new()),
            };
            let _ = write!(
                conn,
                "HTTP/1.1 {status}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
            record.lock().unwrap().push(format!("{first} {body}"));
        }
    });
    (port, seen)
}

/// The value of `key` in the stand's stack.env, as printed.
/// The registry of cloud.local in the settings `serve_fresh` wrote.
fn registry_of(s: &Stand) -> String {
    let settings = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
    let settings = sandcastle_core::config::Settings::from_yaml(&settings).unwrap();
    settings.local().unwrap().registry.clone().unwrap()
}

fn printed(s: &Stand, key: &str) -> String {
    let env = std::fs::read_to_string(s.dir().join("stack.env")).unwrap();
    env.lines()
        .find_map(|l| l.strip_prefix(&format!("{key}=")))
        .unwrap_or_else(|| panic!("{key} in {env}"))
        .to_owned()
}

/// The value of `key` in the stand's stack.env, as `eval` gives it.
fn evaluated(s: &Stand, key: &str) -> String {
    let (code, value, err) = s.lib(&format!(
        r#"source "$STACK_DIR/stack.env"; printf %s "${key}""#
    ));
    assert_eq!(code, 0, "{err}");
    value
}
