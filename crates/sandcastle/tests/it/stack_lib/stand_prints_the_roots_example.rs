//! Criterion 12: `stack-up` prints, in each output mode (stack.env, and
//! the block of both stands, `gcp_block`), each roots example PR's page on
//! the fake GitHub, the approver's command approving the id its roots reply
//! shows, and the request that pushes to it; a later start of a stand that
//! is up prints the id read again from the current reply; with
//! `SANDCASTLE_UNAPPROVED=1` it prints no id and waits for none: it opens
//! no PR, the config not approved. On the
//! canned stand double (`serve`) and a double of the fake GitHub's routes
//! the step uses.

use std::{
    io::{BufRead, BufReader, Read, Write},
    sync::{Arc, Mutex},
};

use super::approval::approving_bin;
use super::*;

/// The fake GitHub's double: `demo/hello` (the stand's readiness), the
/// example's PRs, opened by `POST /repos/demo/platform/pulls` numbered after
/// the `taken` first numbers (issues, and a PR of someone's, the last of
/// them), listed newest first, and each one's comments: the roots reply
/// showing the id of its place in `ids`, or none while `ids` is empty,
/// offering the plan set of its place in `sets` to apply when there is one.
/// Every request is a line of `seen`; a comment posted on a PR is in
/// `posted` (its PR, the bearer token and the body sent).
#[derive(Default)]
pub(super) struct Github {
    pub(super) ids: Mutex<Vec<String>>,
    pub(super) sets: Mutex<Vec<String>>,
    pub(super) opened: Mutex<Vec<String>>,
    pub(super) posted: Mutex<Vec<(String, String, String)>>,
    taken: usize,
    seen: Mutex<Vec<String>>,
}

impl Github {
    /// One whose first `taken` numbers are taken.
    pub(super) fn after(taken: usize) -> Self {
        Self {
            taken,
            ..Self::default()
        }
    }

    pub(super) fn serve(self: &Arc<Self>) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let me = self.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let mut conn = conn.unwrap();
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let (mut first, mut line, mut length) = (String::new(), String::new(), 0);
                let mut token = String::new();
                reader.read_line(&mut first).unwrap();
                while reader.read_line(&mut line).unwrap() > 2 {
                    let lower = line.to_ascii_lowercase();
                    if let Some(n) = lower.strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    if let Some(sent) = line.strip_prefix("Authorization: Bearer ") {
                        sent.trim().clone_into(&mut token);
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                let first = first.trim_end().trim_end_matches(" HTTP/1.1").to_owned();
                let on = (first.strip_prefix("POST /repos/demo/platform/issues/"))
                    .and_then(|r| r.strip_suffix("/comments"));
                let (status, answer) = if let Some(n) = on {
                    let comment = (n.to_owned(), token, body);
                    me.posted.lock().unwrap().push(comment);
                    ("201 Created", "{}".into())
                } else {
                    me.answer(&first, &body)
                };
                me.seen.lock().unwrap().push(first);
                let _ = write!(
                    conn,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        port
    }

    fn answer(&self, request: &str, body: &str) -> (&'static str, String) {
        let pull = |n: usize, head: &str| {
            format!(
                r#"{{"number":{n},"state":"open","head":{{"label":"demo:{head}","ref":"{head}"}},"base":{{"ref":"main"}}}}"#
            )
        };
        if request == "GET /repos/demo/hello" {
            return ("200 OK", "{}".into());
        }
        if request == "POST /repos/demo/platform/pulls" {
            let head = body
                .split(r#""head":""#)
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap();
            let mut opened = self.opened.lock().unwrap();
            opened.push(head.to_owned());
            return ("201 Created", pull(self.taken + opened.len(), head));
        }
        if request == "GET /repos/demo/platform/pulls?state=all&per_page=100" {
            let opened = self.opened.lock().unwrap().clone();
            let example = (1..).map(|k| self.taken + k).zip(opened.iter());
            let mut listed: Vec<String> = example.map(|(n, head)| pull(n, head)).collect();
            listed.reverse();
            listed.extend((self.taken > 0).then(|| pull(self.taken, "someones")));
            return ("200 OK", format!("[{}]", listed.join(",")));
        }
        if let Some(n) = request.strip_prefix("GET /repos/demo/platform/pulls/") {
            let n: usize = n.parse().unwrap();
            let example = n.checked_sub(self.taken + 1);
            let head = example.and_then(|k| self.opened.lock().unwrap().get(k).cloned());
            let someones = (n == self.taken).then(|| "someones".to_owned());
            let head = head.or(someones);
            return head.map_or_else(
                || ("404 Not Found", r#"{"message":"Not Found"}"#.into()),
                |head| ("200 OK", pull(n, &head)),
            );
        }
        let comments = request
            .strip_prefix("GET /repos/demo/platform/issues/")
            .and_then(|r| r.strip_suffix("/comments?per_page=100"));
        if let Some(n) = comments {
            let n: usize = n.parse().unwrap();
            let k = n - self.taken - 1;
            let Some(id) = self.ids.lock().unwrap().get(k).cloned() else {
                return ("200 OK", "[]".into());
            };
            let set = self.sets.lock().unwrap().get(k).cloned();
            let offer = set.map_or_else(String::new, |set| {
                format!("The plans are saved under the plan set `{set}`: an approver applies them with `sandcastle apply {set}`.\\n")
            });
            let reply = format!(
                "Selected roots:\\n\\nVoid: ~~`{VOID}`~~.\\n\\nWaiting for an approver's approval under the id `{id}`.\\n{offer}<!-- sandcastle-reply: roots-demo.{n}.platform -->"
            );
            let answer = format!(
                r#"[{{"id":1,"body":"sandcastle approve {VOID}","user":{{"login":"demo-agent"}}}},{{"id":2,"body":"{reply}","user":{{"login":"sandcastle-stand[bot]"}}}}]"#
            );
            return ("200 OK", answer);
        }
        ("404 Not Found", r#"{"message":"Not Found"}"#.into())
    }

    pub(super) fn seen(&self, prefix: &str) -> usize {
        let seen = self.seen.lock().unwrap();
        seen.iter().filter(|r| r.starts_with(prefix)).count()
    }
}

/// An id a push made void, shown struck through before the current one.
const VOID: &str = "0000000000000000";
pub(super) const IDS: [&str; 2] = ["1111111111111111", "2222222222222222"];

/// The value of `key` as `eval` gives it from the file `file` of the stand.
pub(super) fn value_in(s: &Stand, file: &str, key: &str) -> String {
    let (code, value, err) = s.lib(&format!(r#"source "{file}"; printf %s "${key}""#));
    assert_eq!(code, 0, "{err}");
    value
}

#[test]
fn stand_prints_the_roots_example() {
    // stack-up runs the step at a fresh start and at a later one alike
    let up = std::fs::read_to_string(format!("{ROOT}/scripts/stack-up.sh")).unwrap();
    let at = |s: &str| up.find(s).unwrap_or_else(|| panic!("{s}"));
    assert!(at("cli_lines\n    deadline") < at("roots_env \"$SANDCASTLE_GITHUB_URL\""));
    assert!(at("fresh_env \"$SERVE_PORT\"") < at("roots_env \"$GITHUB_URL\""));
    assert!(at("roots_env \"$GITHUB_URL\"") < up.rfind("cat \"$STACK_DIR/stack.env\"").unwrap());

    let marks = tempfile::tempdir().unwrap();
    let approved = marks.path().join("approved");
    let (port, _) = stand_double_approving(Some(approved.clone()));
    let github = Arc::new(Github::default());
    *github.ids.lock().unwrap() = IDS.map(str::to_owned).to_vec();
    let gh = format!("http://127.0.0.1:{}", github.serve());
    let s = Stand::new();
    approving_bin(&s, &approved, 0);
    let (code, _, err) = s.up(&format!(
        r#"fresh_env {port} {gh} reg:5000 >"$STACK_DIR/stack.env" && roots_env {gh}"#
    ));
    assert_eq!(code, 0, "{err}");
    let cli = evaluated(&s, "SANDCASTLE_APPROVER_CLI");
    let env = s.dir().join("stack.env").display().to_string();
    let block = s.dir().join("block").display().to_string();
    let gcp = s.dir().join("gcp.env").display().to_string();
    std::fs::write(&gcp, "SANDCASTLE_GCP_URL=https://gcp\n").unwrap();
    let (code, _, err) = s.lib(&format!(
        r#"source scripts/stack-lib/gcp.sh && gcp_block "{env}" "{gcp}" >"{block}""#
    ));
    assert_eq!(code, 0, "{err}");
    let shows = |ids: [&str; 2]| {
        for file in [&env, &block] {
            for (n, (stem, id)) in ["NETWORK", "BOTH"].into_iter().zip(ids).enumerate() {
                let n = n + 1;
                let value =
                    |what: &str| value_in(&s, file, &format!("SANDCASTLE_ROOTS_{stem}_{what}"));
                assert_eq!(value("PAGE"), format!("{gh}/demo/platform/pull/{n}"));
                assert_eq!(value("APPROVE"), format!("{cli} approve {id}"));
                assert_eq!(
                    value("PUSH"),
                    format!("curl -sS -X POST {gh}/_stand/repos/demo/platform/pulls/{n}/push")
                );
            }
        }
    };
    shows(IDS);
    assert_eq!(github.seen("POST /repos/demo/platform/pulls"), 2);
    assert_eq!(
        *github.opened.lock().unwrap(),
        ["network-change", "network-app-change"]
    );

    // a push made the second PR's id void: a later start of the stand that
    // is up reads the new one, opening nothing twice
    github.ids.lock().unwrap()[1] = "3333333333333333".into();
    let (code, _, err) = s.up("cli_lines; roots_env \"$SANDCASTLE_GITHUB_URL\"");
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = s.lib(&format!(
        r#"source scripts/stack-lib/gcp.sh && gcp_block "{env}" "{gcp}" >"{block}""#
    ));
    assert_eq!(code, 0, "{err}");
    shows([IDS[0], "3333333333333333"]);
    assert_eq!(github.seen("POST /repos/demo/platform/pulls"), 2);
    let env_text = std::fs::read_to_string(&env).unwrap();
    assert_eq!(
        env_text.matches("SANDCASTLE_ROOTS_BOTH_APPROVE=").count(),
        1
    );

    // nothing approved: no id printed, no reply waited for
    let (port, _) = stand_double_approving(Some(marks.path().join("never")));
    let github = Arc::new(Github::default());
    let gh = format!("http://127.0.0.1:{}", github.serve());
    let s = Stand::new();
    approving_bin(&s, &marks.path().join("never"), 0);
    let (code, _, err) = s.up(&format!(
        r#"SANDCASTLE_UNAPPROVED=1 source scripts/stack-lib.sh; pause() {{ :; }}; check_limits && fresh_env {port} {gh} reg:5000 >"$STACK_DIR/stack.env" && roots_env {gh}"#
    ));
    assert_eq!(code, 0, "{err}");
    let env_text = std::fs::read_to_string(s.dir().join("stack.env")).unwrap();
    assert!(!env_text.contains("SANDCASTLE_ROOTS_"), "{env_text}");
    let example =
        github.seen("GET /repos/demo/platform/") + github.seen("POST /repos/demo/platform/");
    assert_eq!(example, 0);
}
