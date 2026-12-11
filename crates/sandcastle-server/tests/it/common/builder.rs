//! The Builder double, and the file helpers it and the `IaC` double share.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use sandcastle_core::{
    builds::Unpublished,
    clock::ManualClock,
    config::Output,
    process::ToolFailed,
    providers::{Attempt, BuildLog, BuildRequest, Builder, Registry},
};
use serde_json::Value;

use super::{FakeDocker, FakeRegistry, Gates, tool_failed};

/// What a build saw: the request, and the image it makes of its context.
#[derive(Debug, Clone)]
pub struct Built {
    pub request: BuildRequest,
    pub digest: String,
    pub greeting: String,
}

/// The builder: `buildx build` prints its steps; with `fail` it fails
/// printing that output instead; with `launch` it cannot be started at all
/// and prints nothing. The image's digest derives from the context it reads
/// when the build starts (its files, the Dockerfile, target and args) and
/// the instance label, as `BuildKit`'s does: a key built again gives the same
/// ID; a greeting in `ids` gives the ID named there instead, so two keys can
/// give one ID. The image answers with the context's `greeting.txt`, and is
/// loaded into the Docker double when the build finishes, tagged with its
/// attempt and labelled with the instance (a load held at the gate `load`
/// lands when released, also once its caller is gone, as the daemon
/// finishes a `docker load` buildx handed it). Each attempt is recorded under its
/// tag: running from its submission, finished with its digest and output,
/// absent once it failed. A local build (the default) dies with its
/// execution: an attempt whose caller is gone mid-build is absent. With
/// `remote` it runs on in the builder until the test [`FakeBuilder::finish`]es
/// it, as Cloud Build does. An `assets` build makes no image: it exports
/// the context's `public/` (read as it starts) into [`BuildRequest::exported`], each `@<ARG>@`
/// replaced by that build arg's value (as the demo's asset stage templates
/// its page), and gives that directory; without `public/` it fails, as the
/// stage's `COPY public/ /` does. With `publishes` it publishes those files
/// itself ([`FakeBuilder::publish`]).
pub struct FakeBuilder {
    pub(super) instance: String,
    pub(super) clock: Arc<ManualClock>,
    pub(super) gates: Arc<Gates>,
    pub(super) docker: Arc<FakeDocker>,
    pub(super) work: PathBuf,
    pub builds: Mutex<Vec<Built>>,
    pub attempts: Mutex<BTreeMap<String, Attempt>>,
    pub fail: Mutex<Option<String>>,
    pub launch: Mutex<Option<String>>,
    pub remote: Mutex<bool>,
    pub version: Mutex<String>,
    /// Every `find`, by attempt.
    pub finds: Mutex<Vec<String>>,
    /// The builder's own link, answered as every build's log in place of
    /// its output (as Cloud Build's `logUrl`).
    pub link: Mutex<Option<String>>,
    /// The repository the stack gets each image in, as `<images>@<digest>`
    /// (as on Cloud Build); none: the digest.
    pub images: Mutex<Option<String>>,
    /// Greeting → the image ID its builds give.
    pub ids: Mutex<BTreeMap<String, String>>,
    /// The registry an `assets` build publishes its asset bundle into
    /// itself, as Cloud Build's does ([`Builder::publishes`]); none: it
    /// gives its files for the core to push.
    pub publishes: Mutex<Option<Arc<FakeRegistry>>>,
    /// Each attempt that published, by attempt: its incarnation.
    pub published: Mutex<BTreeMap<String, String>>,
    /// Symbolic links (path, target) an `assets` build exports beside its
    /// files, as a stage can.
    pub links: Mutex<Vec<(String, String)>>,
}

impl FakeBuilder {
    /// The greetings built, in order of submission.
    pub fn greetings(&self) -> Vec<String> {
        let builds = self.builds.lock().unwrap();
        builds.iter().map(|b| b.greeting.clone()).collect()
    }

    /// A build's log: its output, or the builder's [`FakeBuilder::link`].
    fn log(&self, output: String) -> BuildLog {
        let link = self.link.lock().unwrap().clone();
        link.map_or(BuildLog::Output(output), BuildLog::Link)
    }

    fn output(built: &Built) -> String {
        format!("#1 building {}#2 DONE {}\n", built.greeting, built.digest)
    }

    pub fn finished(&self, built: &Built) -> String {
        self.loader(built)();
        self.ended(built)
    }

    /// The load of `built`'s image into the Docker double, tagged with its
    /// attempt and labelled with the instance.
    fn loader(&self, built: &Built) -> impl FnOnce() + Send + 'static {
        let (docker, instance) = (self.docker.clone(), self.instance.clone());
        let tag = self.tag(&built.request.attempt);
        let reference = self.reference(&built.digest);
        let (digest, greeting) = (built.digest.clone(), built.greeting.clone());
        move || {
            docker.build(&digest, &greeting, &tag, &instance);
            // the image runs by its reference too, as a registry serves it
            docker.load(&reference, &greeting);
        }
    }

    /// Records `built`'s attempt finished: its output.
    fn ended(&self, built: &Built) -> String {
        let output = Self::output(built);
        self.attempts.lock().unwrap().insert(
            built.request.attempt.clone(),
            Attempt::Finished {
                digest: built.digest.clone(),
                log: Some(self.log(output.clone())),
            },
        );
        output
    }
}

/// Ends a local attempt whose build was dropped mid-way with its execution.
struct Dies<'a>(&'a FakeBuilder, Option<String>);

impl Drop for Dies<'_> {
    fn drop(&mut self) {
        if let Some(attempt) = self.1.take()
            && !*self.0.remote.lock().unwrap()
        {
            self.0.attempts.lock().unwrap().remove(&attempt);
        }
    }
}

#[async_trait]
impl Builder for FakeBuilder {
    async fn build(&self, request: &BuildRequest) -> anyhow::Result<(String, BuildLog)> {
        let launch = self.launch.lock().unwrap().clone();
        if let Some(message) = launch {
            anyhow::bail!(message);
        }
        // the staging whose run directory holds the context: the build's gate is its
        let staging = request.context.strip_prefix(&self.work)?;
        let staging = staging
            .iter()
            .next()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let label = format!("sandcastle-instance={}", self.instance);
        let hash = sandcastle_core::builds::key(request, &label)?;
        let greeting =
            std::fs::read_to_string(request.context.join("greeting.txt")).unwrap_or_default();
        // the context is read as the build starts: a build held later goes
        // on with it, its directory removed meanwhile
        let public = request.context.join("public");
        let public = public.is_dir().then(|| files(&public)).transpose()?;
        let ids = self.ids.lock().unwrap().get(&greeting).cloned();
        let built = Built {
            request: request.clone(),
            digest: ids.unwrap_or_else(|| format!("sha256:{hash}")),
            greeting,
        };
        self.builds.lock().unwrap().push(built.clone());
        let attempt = request.attempt.clone();
        self.attempts
            .lock()
            .unwrap()
            .insert(attempt.clone(), Attempt::Running);
        let mut dies = Dies(self, Some(attempt.clone()));
        self.gates.pass("build", &staging).await;
        // The build runs: an execution killed now is killed mid-build.
        tokio::task::yield_now().await;
        self.clock.advance(Duration::from_secs(5));
        dies.1 = None;
        let fail = self.fail.lock().unwrap().clone();
        if let Some(output) = fail {
            self.attempts
                .lock()
                .unwrap()
                .insert(attempt, Attempt::Absent);
            return Err(ToolFailed {
                message: "buildx build failed".into(),
                output,
            }
            .into());
        }
        if request.output == Output::Assets {
            self.attempts.lock().unwrap().remove(&attempt);
            let Some(public) = public else {
                return Err(ToolFailed {
                    message: "buildx build failed".into(),
                    output: format!(
                        "{}#3 [assets 1/1] COPY public/ /\n#3 ERROR: failed to calculate checksum of ref: \"/public\": not found\n",
                        Self::output(&built)
                    ),
                }
                .into());
            };
            let dest = request.exported();
            export(public, &dest, &request.args)?;
            for (path, target) in self.links.lock().unwrap().iter() {
                std::os::unix::fs::symlink(target, dest.join(path))?;
            }
            let log = self.log(Self::output(&built));
            let publishes = self.publishes.lock().unwrap().clone();
            if let Some(registry) = publishes {
                return self.publish(&registry, request, &dest, &staging, log).await;
            }
            return Ok((dest.display().to_string(), log));
        }
        // `--load` hands the image to the daemon, which loads and tags it
        // also once buildx is gone: a load held at the gate `load` lands
        // when released, its execution alive or not
        let key = ("load".to_owned(), staging.clone());
        let output = if self.gates.holds.lock().unwrap().contains_key(&key) {
            let (gates, load) = (self.gates.clone(), self.loader(&built));
            tokio::spawn(async move {
                gates.pass("load", &staging).await;
                load();
            })
            .await?;
            self.ended(&built)
        } else {
            self.finished(&built)
        };
        Ok((built.digest, self.log(output)))
    }

    async fn find(&self, attempt: &str) -> anyhow::Result<Attempt> {
        self.finds.lock().unwrap().push(attempt.into());
        let found = self.attempts.lock().unwrap().get(attempt).cloned();
        let published = self.published.lock().unwrap().get(attempt).cloned();
        let registry = self.publishes.lock().unwrap().clone();
        // a published one ended: its digest is its destination's tag's
        if let (Some(inc), Some(registry)) = (published, registry) {
            let digest = registry.find(&inc, attempt).await?;
            return Ok(digest.map_or(Attempt::Absent, |digest| Attempt::Finished {
                digest,
                log: None,
            }));
        }
        Ok(found.unwrap_or(Attempt::Absent))
    }

    fn publishes(&self) -> bool {
        self.publishes.lock().unwrap().is_some()
    }

    async fn version(&self) -> anyhow::Result<String> {
        Ok(self.version.lock().unwrap().clone())
    }

    fn tag(&self, attempt: &str) -> String {
        format!("sandcastle/{}-i/build:{attempt}", self.instance)
    }

    fn reference(&self, digest: &str) -> String {
        let images = self.images.lock().unwrap().clone();
        images.map_or_else(|| digest.to_owned(), |i| format!("{i}@{digest}"))
    }
}

impl FakeBuilder {
    /// An `assets` build that publishes: its files `dir` pushed into
    /// `registry` at its destination (the attempt's tag of its
    /// incarnation's repository), then held at the gate `published` of the
    /// staging, then its digest read from that tag, as Cloud Build's
    /// asset publishing step and its lookup do; nothing there is
    /// [`Unpublished`].
    async fn publish(
        &self,
        registry: &FakeRegistry,
        request: &BuildRequest,
        dir: &Path,
        staging: &str,
        log: BuildLog,
    ) -> anyhow::Result<(String, BuildLog)> {
        let (inc, attempt) = (&request.inc, &request.attempt);
        let destination = request.destination.as_deref();
        assert_eq!(destination, Some(&*registry.destination(inc, attempt)));
        registry.push(inc, dir, attempt, &|_, _| Ok(())).await?;
        let published = self
            .published
            .lock()
            .unwrap()
            .insert(attempt.clone(), inc.clone());
        assert_eq!(published, None);
        self.gates.pass("published", staging).await;
        let digest = registry.find(inc, attempt).await?;
        let digest = digest.ok_or_else(|| Unpublished(format!("nothing at the tag {attempt}")))?;
        Ok((digest, log))
    }
}

/// Writes the files `from` (by path) under `to`, each `@<ARG>@` replaced by
/// `args`.
fn export(
    from: BTreeMap<String, Vec<u8>>,
    to: &Path,
    args: &BTreeMap<String, String>,
) -> anyhow::Result<()> {
    for (path, bytes) in from {
        let mut text = String::from_utf8(bytes)?;
        for (arg, value) in args {
            text = text.replace(&format!("@{arg}@"), value);
        }
        let file = to.join(path);
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(file, text)?;
    }
    Ok(())
}

/// The path of `to` from the directory `from`, both canonical.
pub fn relative(from: &Path, to: &Path) -> String {
    let (from, to): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = std::iter::repeat_n("..".to_owned(), from.len() - common);
    let down = to[common..]
        .iter()
        .map(|c| c.as_os_str().to_string_lossy().into_owned());
    up.chain(down).collect::<Vec<_>>().join("/")
}

/// The effective `source` of each `module` block of a directory's
/// configuration files `found` (by path in it), as the executable `binary`
/// (`tofu`, `terraform`) merges them: `OpenTofu` skips a `.tf` (`.tf.json`)
/// beside a `.tofu` (`.tofu.json`) of the same name, Terraform reads no
/// `.tofu` file; hidden files skipped, the primary files' blocks first, then
/// the override files (`override.*`, `*_override.*`) in the order of their
/// names, a `source` of a block there replacing the block's, the last
/// winning.
pub(super) fn effective_sources(
    found: &BTreeMap<String, Vec<u8>>,
    binary: &str,
) -> anyhow::Result<BTreeMap<String, String>> {
    let extensions: &[&str] = match binary {
        "terraform" => &[".tf.json", ".tf"],
        _ => &[".tofu.json", ".tf.json", ".tofu", ".tf"],
    };
    let configuration = |name: &String| -> Option<(String, String)> {
        let ext = extensions.iter().find(|e| name.ends_with(*e))?;
        let tofu = format!(
            "{}{}",
            &name[..name.len() - ext.len()],
            ext.replace(".tf", ".tofu")
        );
        let shadowed = tofu != *name && found.contains_key(&tofu);
        let read = !name.contains('/') && !name.starts_with('.') && !shadowed;
        read.then(|| (name.clone(), name[..name.len() - ext.len()].to_owned()))
    };
    let files: Vec<_> = found.keys().filter_map(configuration).collect();
    let is_override = |base: &str| base == "override" || base.ends_with("_override");
    let primary = files.iter().filter(|(_, base)| !is_override(base));
    let overrides = files.iter().filter(|(_, base)| is_override(base));
    let mut sources = BTreeMap::new();
    for (name, _) in primary.chain(overrides) {
        let text = String::from_utf8_lossy(&found[name]);
        let invalid = |e: &dyn std::fmt::Display| {
            tool_failed(
                &format!("{binary} init failed"),
                format!("Error: Invalid configuration in {name}: {e}\n"),
            )
        };
        let blocks: Vec<(String, Option<String>)> = if Path::new(name)
            .extension()
            .is_some_and(|e| e == "json")
        // as tofu reads `*.tf.json`: case-sensitively
        {
            // HCL's JSON syntax: the file, `module` and each label's block
            // are an object or an array of objects
            let objects = |v: &Value| match v {
                Value::Array(items) => items.iter().filter_map(Value::as_object).cloned().collect(),
                Value::Object(o) => vec![o.clone()],
                _ => Vec::new(),
            };
            let value: Value = serde_json::from_str(&text).map_err(|e| invalid(&e))?;
            let mut blocks = Vec::new();
            for body in objects(&value) {
                for labels in body.get("module").map(objects).unwrap_or_default() {
                    for (label, value) in labels {
                        for b in objects(&value) {
                            blocks.push((label.clone(), b["source"].as_str().map(str::to_owned)));
                        }
                    }
                }
            }
            blocks
        } else {
            let body = hcl::parse(&text).map_err(|e| invalid(&e))?;
            body.blocks()
                .filter(|b| b.identifier.as_str() == "module")
                .map(|b| {
                    let label = b.labels.first().map(|l| l.as_str().to_owned());
                    let source = b.body.attributes().find(|a| a.key.as_str() == "source");
                    let source = source.and_then(|a| match &a.expr {
                        hcl::Expression::String(s) => Some(s.clone()),
                        _ => None,
                    });
                    (label.unwrap_or_default(), source)
                })
                .collect()
        };
        for (label, source) in blocks {
            if let Some(source) = source {
                sources.insert(label, source.replace('\\', "/"));
            }
        }
    }
    Ok(sources)
}

/// `path` with its `.` segments dropped and each `..` taking the segment
/// before it, where there is one.
pub fn lexical(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." if out.last().is_some_and(|l| *l != "..") => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

/// Every file under `dir` (which must be a directory), by its path
/// relative to it.
pub fn files(dir: &Path) -> anyhow::Result<BTreeMap<String, Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(&d)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_symlink() {
                // a link is no file of its own: not followed
                continue;
            }
            if path.is_dir() {
                todo.push(path);
            } else {
                let name = path.strip_prefix(dir)?.display().to_string();
                out.insert(name, std::fs::read(path)?);
            }
        }
    }
    Ok(out)
}
