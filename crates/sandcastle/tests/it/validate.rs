//! `sandcastle validate` (docs/cli.md) in the test's process, through the
//! CLI's own parse (`cli::run`), offline: no GitHub double is given to it,
//! no process of the product is started. Its inputs are the stand's config
//! (as `stack_control` writes it) or a copy of it changed, and checkouts of
//! the fake GitHub's trees or of copies of them changed. Where a refusal is
//! a create's, its text is compared with the message a create of the same
//! content gets at `trust` on the real handler (the stand's harness).

use crate::common;
use crate::handler;
use crate::stand::{self, Fake};

use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use handler::{FAKE, create, refused, stack_change, stand_harness};
use sandcastle::cli::{Context, run};
use sandcastle_core::{clock::SystemClock, config::Config, staging::Status};
use serde_json::json;

const INFRA: &str = "demo/infra";
const WEB: &str = "demo/web";

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Buffer {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

#[derive(Debug)]
struct Validated {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Validated {
    /// The problems reported, each as its text (`- ` before it, its further
    /// lines indented by two spaces); asserts a non-zero exit.
    fn problems(&self) -> Vec<String> {
        assert_ne!(self.code, 0, "{self:?}");
        assert_eq!(self.stdout, "", "{self:?}");
        let mut problems: Vec<String> = Vec::new();
        for line in self.stderr.lines() {
            if let Some(first) = line.strip_prefix("- ") {
                problems.push(first.to_owned());
            } else if let Some(more) = line.strip_prefix("  ") {
                let last = problems.last_mut().expect("a problem");
                last.push('\n');
                last.push_str(more);
            }
        }
        let n = problems.len();
        let s = if n == 1 { "" } else { "s" };
        let last = self.stderr.lines().last().unwrap();
        assert!(last.starts_with(&format!("{n} problem{s} in ")), "{self:?}");
        problems
    }

    /// The one problem reported.
    fn problem(&self) -> String {
        let problems = self.problems();
        assert_eq!(problems.len(), 1, "{problems:#?}");
        problems[0].clone()
    }

    /// Asserts a clean input: exit 0 and what was checked.
    fn clean(&self) -> String {
        assert_eq!((self.code, self.stderr.as_str()), (0, ""), "{self:?}");
        self.stdout.clone()
    }
}

/// `sandcastle validate --config <config> --checkout <repo>=<dir>…`.
async fn validate(config: &Path, checkouts: &[(&str, &Path)]) -> Validated {
    let mut args = vec!["validate".into(), "--config".into(), config.into()];
    for (repo, dir) in checkouts {
        args.push("--checkout".into());
        args.push(format!("{repo}={}", dir.display()).into());
    }
    let (stdout, stderr) = (Buffer::default(), Buffer::default());
    let cx = Context {
        vars: BTreeMap::new(),
        stdin: Box::new(std::io::empty()),
        stdout: Box::new(stdout.clone()),
        stderr: Box::new(stderr.clone()),
        clock: Arc::new(SystemClock),
    };
    let code = run::<_, std::ffi::OsString>(args, cx).await;
    let (stdout, stderr) = (stdout.text(), stderr.text());
    Validated {
        code,
        stdout,
        stderr,
    }
}

/// The stand's config, changed by `edit`, written to `dir/config.yaml`.
fn config_file(dir: &Path, edit: impl FnOnce(String) -> String) -> PathBuf {
    let path = dir.join("config.yaml");
    std::fs::write(&path, edit(stand::yaml())).unwrap();
    path
}

/// `text` with `from` replaced by `to`, which must be there once.
fn replaced(text: &str, from: &str, to: &str) -> String {
    assert_eq!(text.matches(from).count(), 1, "{from} in {text}");
    text.replace(from, to)
}

/// The files of the ref `r` of `repo` as the fake serves them, each of
/// `edits` written over them (`None` removes the file).
fn files(repo: &str, r: &str, edits: &[(&str, Option<&str>)]) -> BTreeMap<String, String> {
    let fake = FAKE.files(repo, r).into_iter();
    let mut files: BTreeMap<_, _> = fake
        .map(|(p, b)| (p, String::from_utf8(b).unwrap()))
        .collect();
    for (path, text) in edits {
        match text {
            Some(text) => files.insert(path.to_string(), text.to_string()),
            None => files.remove(*path),
        };
    }
    files
}

/// `files` checked out in a new directory.
fn checkout(files: &BTreeMap<String, String>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    dir
}

/// `files` as the harness's GitHub double serves a commit.
fn tree(files: &BTreeMap<String, String>) -> common::Tree {
    let files = files.iter();
    files
        .map(|(p, t)| (p.clone(), (t.clone(), false)))
        .collect()
}

/// `files` made the commit `seed` of the default branch of `repo` in the
/// harness's GitHub double.
fn push(h: &common::Harness, repo: &str, seed: &str, files: &BTreeMap<String, String>) {
    h.github
        .set_commit(repo, "main", &common::sha(seed), tree(files));
}

/// The stand's checkouts of `demo/infra` at `infra` and `demo/web` at `web`.
fn stand_checkouts(fake: &Fake, infra: &str, web: &str) -> [(&'static str, PathBuf); 2] {
    [(INFRA, fake.tree(INFRA, infra)), (WEB, fake.tree(WEB, web))]
}

async fn validate_stand(config: &Path, infra: &str, web: &str) -> Validated {
    let fake = Fake::load();
    let [(a, x), (b, y)] = stand_checkouts(&fake, infra, web);
    validate(config, &[(a, &x), (b, &y)]).await
}

#[tokio::test]
async fn the_stands_approvable_refs_pass_and_say_what_was_checked() {
    let dir = tempfile::tempdir().unwrap();
    let config = config_file(dir.path(), |y| y);
    for r in ["main", "remote-pinned", "remote-pin-change"] {
        let out = validate_stand(&config, r, "main").await.clean();
        let expected = format!(
            "checked the config {}\n\
             checked the stack demo/infra, directory stack: its closure and the stack contract\n\
             checked the service web's module demo/web, directory deploy: its closure\n\
             no problems\n",
            config.display()
        );
        assert_eq!(out, expected, "{r}");
    }
}

/// Each refusing ref of the stand gives one problem, the message a create
/// of it gets at `trust` on the real handler.
#[tokio::test]
async fn each_refusal_fixture_is_the_one_problem_a_create_gets_at_trust() {
    let h = stand_harness(&stand::yaml());
    let dir = tempfile::tempdir().unwrap();
    let config = config_file(dir.path(), |y| y);
    for r in [
        "remote-unlisted",
        "remote-module",
        "remote-registry",
        "remote-other-host",
        "escaping-module",
    ] {
        stack_change(&h, r);
        let message = refused(&h, json!({})).await;
        assert_eq!(
            validate_stand(&config, r, "main").await.problem(),
            message,
            "{r}"
        );
    }
    stack_change(&h, "main");
    for r in ["escaping-module", "remote-module"] {
        let message = refused(&h, json!({"web": r})).await;
        assert!(
            message.starts_with("the service web (demo/web): "),
            "{message}"
        );
        assert_eq!(
            validate_stand(&config, "main", r).await.problem(),
            message,
            "web={r}"
        );
    }
}

/// A refusal of the sources alone: a service's name, shown after the config
/// file's name; a pinned source whose directory leaves its repository,
/// never fetched by `validate`.
#[tokio::test]
async fn a_service_name_and_a_pinned_directory_leaving_its_repository_refuse_as_create_does() {
    let dir = tempfile::tempdir().unwrap();
    let named = |y: String| {
        replaced(
            &y,
            "services:\n",
            "services:\n  \"a/b\": {repo: demo/web, module: deploy, build: {dockerfile: Dockerfile}}\n",
        )
    };
    let config = config_file(dir.path(), named);
    let h = stand_harness(&named(stand::yaml()));
    let message = refused(&h, json!({})).await;
    assert!(
        message.starts_with("the service a/b (demo/web) has a module"),
        "{message}"
    );
    let problem = validate_stand(&config, "main", "main").await.problem();
    assert_eq!(problem, format!("{}: {message}", config.display()));

    let config = config_file(dir.path(), |y| y);
    let h = stand_harness(&stand::yaml());
    let pin = FAKE.sha("demo/modules", "main");
    let source = format!("git::https://github.com/demo/modules.git//../x?ref={pin}");
    let up = format!("module \"up\" {{\n  source = \"{source}\"\n}}\n");
    let infra = files(INFRA, "main", &[("stack/up.tf", Some(&up))]);
    push(&h, INFRA, "infra-up", &infra);
    let message = refused(&h, json!({})).await;
    assert!(
        message.contains("its directory \"../x\" leaves the repository demo/modules"),
        "{message}"
    );
    let infra = checkout(&infra);
    let fake = Fake::load();
    let web = fake.tree(WEB, "main");
    let checked = validate(&config, &[(INFRA, infra.path()), (WEB, &web)]).await;
    assert_eq!(checked.problem(), message);
}

/// A stack's directory outside the checkout, and test files linked to
/// outside it, are refused; nothing outside is read (what is there would
/// be a problem of its own when read).
#[tokio::test]
async fn reads_stay_inside_the_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("main.tf"), "module {").unwrap();
    std::fs::write(outside.join("a.tftest.hcl"), "run {").unwrap();
    let repo = dir.path().join("repo");
    for (path, text) in files(INFRA, "main", &[]) {
        let file = repo.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let fake = Fake::load();
    let web = fake.tree(WEB, "main");

    let config = config_file(dir.path(), |y| {
        replaced(&y, "path: stack}", "path: ../outside}")
    });
    let checked = validate(&config, &[(INFRA, &repo), (WEB, &web)]).await;
    let expected = format!(
        "{}: the stack's directory ../outside leaves the repository",
        config.display()
    );
    assert_eq!(checked.problem(), expected);

    // absolute, though `stack` is a directory of the checkout
    let config = config_file(dir.path(), |y| {
        replaced(&y, "path: stack}", "path: /stack}")
    });
    let checked = validate(&config, &[(INFRA, &repo), (WEB, &web)]).await;
    let expected = format!(
        "{}: the stack's directory /stack is absolute; it is a directory of the repository",
        config.display()
    );
    assert_eq!(checked.problem(), expected);

    // `link/..` is the parent of the link's target, outside: the stack's
    // directory and a service's module path through it are refused
    std::os::unix::fs::symlink(&outside, repo.join("link")).unwrap();
    let web_copy = checkout(&files(WEB, "main", &[]));
    std::os::unix::fs::symlink(&outside, web_copy.path().join("link")).unwrap();
    let config = config_file(dir.path(), |y| {
        let y = replaced(&y, "path: stack}", "path: link/../stack}");
        replaced(&y, "module: deploy}", "module: link/../deploy}")
    });
    let checked = validate(&config, &[(INFRA, &repo), (WEB, web_copy.path())]).await;
    let file = config.display();
    assert_eq!(
        checked.problems(),
        [
            format!(
                "{file}: the stack's directory link/../stack is not a directory of the repository"
            ),
            format!(
                "{file}: the service web (demo/web): the module path \"link/../deploy\" names no directory of the repository"
            ),
        ]
    );
    std::fs::remove_file(repo.join("link")).unwrap();

    let config = config_file(dir.path(), |y| y);
    std::os::unix::fs::symlink(&outside, repo.join("stack/tests")).unwrap();
    let checked = validate(&config, &[(INFRA, &repo), (WEB, &web)]).await;
    let expected = "the stack holds stack/tests, which is not a regular file";
    assert_eq!(checked.problem(), expected);
}

/// The config: one that does not parse is the one problem; the stack's or
/// a service's repository outside `repos` is refused with the text
/// `Config::from_yaml` refuses with, the stand's broken config among them.
#[tokio::test]
async fn config_problems_name_the_file_and_the_repository() {
    let dir = tempfile::tempdir().unwrap();
    let listed = "repos: [demo/infra, demo/hello, ";
    for (repo, whose, left) in [
        (INFRA, "the stack's", "repos: [demo/hello, "),
        ("demo/hello", "the service hello's", "repos: [demo/infra, "),
    ] {
        let config = config_file(dir.path(), |y| replaced(&y, listed, left));
        let text = std::fs::read_to_string(&config).unwrap();
        let refusal = Config::from_yaml(&text).unwrap_err().to_string();
        assert!(
            refusal.starts_with(&format!("repos does not list {repo} ({whose}): ")),
            "{refusal}"
        );
        let problem = validate_stand(&config, "main", "main").await.problem();
        assert_eq!(problem, format!("{}: {refusal}", config.display()));
    }

    // the stand's broken config, the control repository's missing-repo
    let config = config_file(dir.path(), |_| stand::variant("missing-repo"));
    let problem = validate_stand(&config, "main", "main").await.problem();
    let expected = "repos does not list demo/site (the service site's): ";
    assert!(
        problem.starts_with(&format!("{}: {expected}", config.display())),
        "{problem}"
    );

    let config = config_file(dir.path(), |y| format!("{y}stack: [\n"));
    let problem = validate_stand(&config, "main", "main").await.problem();
    assert!(
        problem.starts_with(&format!("{}: ", config.display())),
        "{problem}"
    );
}

/// A checkout missing of the stack's or of a module service's repository
/// is a problem naming it; the other components are still checked.
#[tokio::test]
async fn a_missing_checkout_names_its_repository() {
    let dir = tempfile::tempdir().unwrap();
    let config = config_file(dir.path(), |y| y);
    let fake = Fake::load();
    let [(_, infra), (_, web)] = stand_checkouts(&fake, "escaping-module", "main");
    let problems = validate(&config, &[(INFRA, &infra)]).await.problems();
    let missing = "no checkout of demo/web, the service web's repository: give --checkout demo/web=<directory>";
    assert_eq!(problems.len(), 2, "{problems:#?}");
    assert!(
        problems[0].starts_with("stack/escaping.tf: "),
        "{problems:#?}"
    );
    assert_eq!(problems[1], missing);
    let problem = validate(&config, &[(WEB, &web)]).await.problem();
    let missing =
        "no checkout of demo/infra, the stack's repository: give --checkout demo/infra=<directory>";
    assert_eq!(problem, missing);
}

fn contract(dir: &str, kind: &str, name: &str) -> String {
    format!(
        "{dir}: the stack's directory declares no {kind} \"{name}\", which the stack contract needs (PRD §9.1)"
    )
}

/// The stack contract (PRD §9.1) in HCL and in JSON form, an override file
/// declaring nothing, a `.tofu` file shadowing its `.tf`; the stack's
/// calls of a service's module.
#[tokio::test]
async fn the_stack_contract_and_the_calls_of_service_modules() {
    let dir = tempfile::tempdir().unwrap();
    let config = config_file(dir.path(), |y| y);
    let fake = Fake::load();
    let web = fake.tree(WEB, "main");
    let main = FAKE.files(INFRA, "main");
    let main_tf = String::from_utf8(main["stack/main.tf"].clone()).unwrap();
    let check = async |edits: &[(&str, Option<&str>)]| {
        let infra = checkout(&files(INFRA, "main", edits));
        validate(&config, &[(INFRA, infra.path()), (WEB, &web)]).await
    };
    let declaration = |kind: &str, name: &str| format!("{kind} \"{name}\" {{");
    for (kind, name) in [
        ("variable", "name"),
        ("variable", "images"),
        ("variable", "assets"),
        ("variable", "refs"),
        ("output", "sandcastle"),
    ] {
        let without = replaced(
            &main_tf,
            &declaration(kind, name),
            &declaration(kind, "other"),
        );
        let checked = check(&[("stack/main.tf", Some(&without))]).await;
        assert_eq!(
            checked.problem(),
            contract("stack", kind, name),
            "{kind} {name}"
        );
        // declared only in an override file
        let over = format!("{kind} \"{name}\" {{}}\n");
        let edits = [
            ("stack/main.tf", Some(without.as_str())),
            ("stack/contract_override.tf", Some(&over)),
        ];
        let checked = check(&edits).await;
        assert_eq!(
            checked.problem(),
            contract("stack", kind, name),
            "override {kind} {name}"
        );
    }
    // a .tofu file shadows its .tf
    let without = replaced(
        &main_tf,
        &declaration("output", "sandcastle"),
        &declaration("output", "other"),
    );
    let checked = check(&[("stack/main.tofu", Some(&without))]).await;
    assert_eq!(checked.problem(), contract("stack", "output", "sandcastle"));

    // the JSON form, in both shapes of a body
    let json = json!({
        "variable": {"name": {}, "images": {}, "assets": [{}], "refs": {}},
        "output": [{"sandcastle": {"value": 1}}],
    });
    let only_json = |json: &serde_json::Value| {
        [
            ("stack/main.tf", None),
            ("stack/main.tf.json", Some(json.to_string())),
        ]
    };
    let edits = only_json(&json);
    let edits: Vec<_> = edits.iter().map(|(p, t)| (*p, t.as_deref())).collect();
    check(&edits).await.clean();
    let wanted = ["name", "images", "assets", "refs"].map(|v| ("variable", v));
    for (kind, name) in wanted.into_iter().chain([("output", "sandcastle")]) {
        // removed, or given as an empty array of bodies: no block
        let removed = |json: &mut serde_json::Value| match kind {
            "variable" => json[kind].as_object_mut().unwrap().remove(name),
            _ => json[kind][0].as_object_mut().unwrap().remove(name),
        };
        let mut gone = json.clone();
        removed(&mut gone);
        let mut empty = json.clone();
        match kind {
            "variable" => empty[kind][name] = json!([]),
            _ => empty[kind][0][name] = json!([]),
        }
        for json in [gone, empty] {
            let edits = only_json(&json);
            let edits: Vec<_> = edits.iter().map(|(p, t)| (*p, t.as_deref())).collect();
            assert_eq!(
                check(&edits).await.problem(),
                contract("stack", kind, name),
                "json {name}: {json}"
            );
        }
    }

    // ../svc/<name> of no service, and of a service without a module
    let calls = "module \"a\" {\n  source = \"../svc/nope\"\n}\nmodule \"b\" {\n  source = \"../svc/hello\"\n}\n";
    let problems = check(&[("stack/svc.tf", Some(calls))]).await.problems();
    assert_eq!(
        problems,
        [
            "stack/svc.tf: module \"a\" has the source \"../svc/nope\", and no service nope exists",
            "stack/svc.tf: module \"b\" has the source \"../svc/hello\", and the service hello has no module",
        ]
    );
}

/// One run reports every problem of a mixed input; a create of the same
/// checkouts, the repository put back into `repos`, fails at `trust` with
/// the first trust problem.
#[tokio::test]
async fn every_problem_of_a_mixed_input_in_one_run() {
    let dir = tempfile::tempdir().unwrap();
    let config = config_file(dir.path(), |y| {
        replaced(
            &y,
            "repos: [demo/infra, demo/hello, ",
            "repos: [demo/infra, ",
        )
    });
    let main_tf = String::from_utf8(FAKE.files(INFRA, "main")["stack/main.tf"].clone()).unwrap();
    let without_refs = replaced(&main_tf, "variable \"refs\" {", "variable \"other\" {");
    let unlisted = format!(
        "github.com/demo/unlisted//x?ref={}",
        FAKE.sha("demo/modules", "main")
    );
    let two = format!(
        "module \"up\" {{\n  source = \"../../outside\"\n}}\nmodule \"far\" {{\n  source = \"{unlisted}\"\n}}\n"
    );
    let infra = files(
        INFRA,
        "main",
        &[
            ("stack/main.tf", Some(&without_refs)),
            ("stack/two.tf", Some(&two)),
            ("stack/bad.tf", Some("module {\n")),
            (
                "modules/notice/extra.tf",
                Some("module \"esc\" {\n  source = \"../../../away\"\n}\n"),
            ),
        ],
    );
    let web = files(
        WEB,
        "main",
        &[(
            "deploy/x.tf",
            Some("module \"x\" {\n  source = \"../../outside\"\n}\n"),
        )],
    );
    let (a, b) = (checkout(&infra), checkout(&web));
    let problems = validate(&config, &[(INFRA, a.path()), (WEB, b.path())])
        .await
        .problems();
    let starts = [
        format!("{}: repos does not list demo/hello (the service hello's): ", config.display()),
        "stack/bad.tf cannot be read as OpenTofu: ".into(),
        "stack/two.tf: module \"up\" has the source \"../../outside\", which leaves the repository".into(),
        format!("stack/two.tf: module \"far\" has the source \"{unlisted}\": the repository demo/unlisted is not in repos"),
        "modules/notice/extra.tf (reached by module \"notice\" in stack/main.tf, source \"../modules/notice\"): module \"esc\" has the source \"../../../away\", which leaves the repository".into(),
        "the service web (demo/web): deploy/x.tf: module \"x\" has the source \"../../outside\", which leaves the repository".into(),
        contract("stack", "variable", "refs"),
    ];
    assert_eq!(problems.len(), starts.len(), "{problems:#?}");
    for (problem, start) in problems.iter().zip(&starts) {
        assert!(problem.starts_with(start.as_str()), "{problem}\n{start}");
    }

    let h = stand_harness(&stand::yaml());
    push(&h, INFRA, "mixed-infra", &infra);
    push(&h, WEB, "mixed-web", &web);
    let result = create(&h, json!({})).await;
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.unwrap();
    assert_eq!(
        (error.step.as_str(), &error.message),
        ("trust", &problems[1])
    );
}

/// The config's `iac`, checked offline: another binary, or a version not of
/// a release's form, is a problem of the config file; a release's version of
/// `tofu` or `terraform` is none.
#[tokio::test]
async fn an_iac_of_another_binary_or_no_releases_version_is_a_problem() {
    let dir = tempfile::tempdir().unwrap();
    let stands = "iac: {binary: tofu, version: 1.13.11}";
    for (iac, problem) in [
        (
            "{binary: kubectl, version: 1.12.0}",
            "iac.binary: \"kubectl\"",
        ),
        ("{binary: tofu, version: latest}", "iac.version: \"latest\""),
        (
            "{binary: tofu, version: v1.12.0}",
            "iac.version: \"v1.12.0\"",
        ),
        ("{binary: tofu, version: 1.12}", "iac.version: \"1.12\""),
    ] {
        let config = config_file(dir.path(), |y| replaced(&y, stands, &format!("iac: {iac}")));
        let found = validate_stand(&config, "main", "main").await.problem();
        let expected = format!("{}: {problem}", config.display());
        assert!(found.starts_with(&expected), "{found}");
    }
    for iac in [
        "{binary: tofu, version: 1.12.0}",
        "{binary: tofu, version: 1.10.0-rc1}",
        "{binary: terraform, version: 1.14.3}",
    ] {
        let config = config_file(dir.path(), |y| replaced(&y, stands, &format!("iac: {iac}")));
        validate_stand(&config, "main", "main").await.clean();
    }
}

/// The files a binary reads decide what `validate` follows: the fixture
/// `tf-module`'s `stack/calls.tf` calls `../modules/tf-only`, which only
/// Terraform reads (`OpenTofu` reads `calls.tofu` in its place). Without that
/// directory, a config of Terraform reports the call; the stand's, of
/// `OpenTofu`, is clean; the whole checkout passes under both.
#[tokio::test]
async fn a_module_call_only_terraform_reads_is_a_problem_only_under_terraform() {
    let dir = tempfile::tempdir().unwrap();
    let stands = "iac: {binary: tofu, version: 1.13.11}";
    let terraform = config_file(dir.path(), |y| {
        replaced(&y, stands, "iac: {binary: terraform, version: 1.17.3}")
    });
    let opentofu = dir.path().join("opentofu.yaml");
    std::fs::write(&opentofu, stand::yaml()).unwrap();
    let fake = Fake::load();
    let web = fake.tree(WEB, "main");

    let whole = checkout(&files(INFRA, "tf-module", &[]));
    let without = checkout(&files(
        INFRA,
        "tf-module",
        &[("modules/tf-only/main.tf", None)],
    ));
    for config in [&terraform, &opentofu] {
        validate(config, &[(INFRA, whole.path()), (WEB, &web)])
            .await
            .clean();
    }
    validate(&opentofu, &[(INFRA, without.path()), (WEB, &web)])
        .await
        .clean();
    let found = validate(&terraform, &[(INFRA, without.path()), (WEB, &web)])
        .await
        .problem();
    for part in [
        "stack/calls.tf",
        "module \"tf_only\"",
        "\"../modules/tf-only\", which names no directory of the repository",
    ] {
        assert!(found.contains(part), "{part}: {found}");
    }
}
