//! The instance's registry gate, as the local adapter's reclamation takes it.
//!
//! The contract with `stack-up` is `cloud.local.registry_container`'s doc
//! in sandcastle-core's config.rs (and `registry_gate_take` in
//! scripts/stack-lib.sh). A created, never started container named
//! `<registry container>-gate`, labelled with the instance, the gate's kind
//! and its holder; taken by `docker create --name` (atomic), released by
//! `docker rm -v` of the id the create printed, never by name (-v: created
//! from the registry's image, the gate has an anonymous volume of its own).

use std::sync::Arc;

use anyhow::Context;
use sandcastle_core::{
    process::{Cmd, Launcher},
    providers::Scan,
};

use crate::process::alive;

/// The collector's script, passed as an argument to `sh -c` in a container
/// of the registry's own image (no file is mounted).
pub const COLLECTOR: &str = include_str!("collector.sh");

/// The registry's storage in its container (registry:3.0.0's default root).
pub const STORAGE: &str = "/var/lib/registry/docker/registry/v2";

pub struct RegistryGate {
    pub launcher: Arc<dyn Launcher>,
    pub binary: String,
    pub instance: String,
    /// `cloud.local.registry_container`.
    pub container: String,
    /// Paces and bounds the probe of the registry once started.
    pub clock: Arc<dyn sandcastle_core::clock::Clock>,
}

/// What [`RegistryGate::take`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    /// Taken: the id to release it by.
    Taken(String),
    /// Held by another: a `reclaim` gate (taken over by its reclamation's
    /// taker, by this id, once the collector has ended) or a live
    /// `stack-up`'s (held only for a docker start: try again later).
    Held {
        id: String,
        kind: String,
        holder: String,
    },
}

impl RegistryGate {
    #[must_use]
    pub fn gate(&self) -> String {
        format!("{}-gate", self.container)
    }

    /// The collector's name; it carries `sandcastle-instance=<instance>`.
    #[must_use]
    pub fn collector(&self) -> String {
        format!("{}-collector", self.container)
    }

    fn docker<I: IntoIterator<Item = S>, S: Into<String>>(&self, args: I) -> Cmd {
        Cmd::new(&self.binary).args(args)
    }

    /// The registry container's image (an id): the gate is created from it,
    /// and the collector too, so the adapter never names an image.
    ///
    /// # Errors
    ///
    /// When `docker inspect` of the registry container fails.
    pub async fn image(&self) -> anyhow::Result<String> {
        let out = self
            .launcher
            .run(&self.docker(["inspect", "-f", "{{.Image}}", &self.container]))
            .await?
            .check("docker inspect (the registry container)")?;
        Ok(out.stdout.trim().to_owned())
    }

    /// Takes the gate for a reclamation held by `holder` (`pid@start`, as
    /// [`crate::process::identity`] names it). A `stack-up` gate whose
    /// holder is dead is removed by its id and the take tried again.
    ///
    /// # Errors
    ///
    /// When docker cannot be run, when removing a dead `stack-up` holder fails, or when the gate is neither created nor held after three tries.
    pub async fn take(&self, holder: &str) -> anyhow::Result<Gate> {
        let image = self.image().await?;
        for _ in 0..3 {
            let out = self
                .launcher
                .run(&self.docker([
                    "create".into(),
                    "--name".into(),
                    self.gate(),
                    "--label".into(),
                    format!("sandcastle-instance={}", self.instance),
                    "--label".into(),
                    "sandcastle-gate=reclaim".into(),
                    "--label".into(),
                    format!("sandcastle-gate-holder={holder}"),
                    image.clone(),
                ]))
                .await?;
            if out.success() {
                return Ok(Gate::Taken(out.stdout.trim().to_owned()));
            }
            let Some((id, kind, holder)) = self.held().await? else {
                continue; // released meanwhile
            };
            // A holder that cannot be told dead counts as alive.
            if kind == "stack-up" && !alive(&holder).unwrap_or(true) {
                self.release(&id).await?;
                continue;
            }
            return Ok(Gate::Held { id, kind, holder });
        }
        anyhow::bail!("the registry gate {} could not be taken", self.gate())
    }

    /// The gate's id, kind and holder, if it exists.
    async fn held(&self) -> anyhow::Result<Option<(String, String, String)>> {
        let out = self
            .launcher
            .run(&self.docker([
                "inspect",
                "-f",
                r#"{{.Id}} {{index .Config.Labels "sandcastle-gate"}} {{index .Config.Labels "sandcastle-gate-holder"}}"#,
                &self.gate(),
            ]))
            .await?;
        if !out.success() {
            return Ok(None);
        }
        let mut f = out.stdout.split_whitespace().map(str::to_owned);
        let id = f.next().context("docker inspect printed no id")?;
        Ok(Some((
            id,
            f.next().unwrap_or_default(),
            f.next().unwrap_or_default(),
        )))
    }

    /// Releases the gate by the id its take gave (or [`Gate::Held`]'s, for
    /// a taker); one already gone counts as released.
    ///
    /// # Errors
    ///
    /// When `docker rm` fails for a reason other than the gate being gone.
    pub async fn release(&self, id: &str) -> anyhow::Result<()> {
        let out = self.launcher.run(&self.docker(["rm", "-v", id])).await?;
        if out.success() || gone(&out.stderr) {
            return Ok(());
        }
        out.check("docker rm (the registry gate)").map(drop)
    }

    fn label(&self) -> String {
        format!("sandcastle-instance={}", self.instance)
    }

    /// The collector's script on the registry's storage in `mode` (`check`
    /// or `delete`) for `digests`: a container of the registry container's
    /// image with its volumes (read-only to check), its entrypoint `sh`.
    fn collector_run(&self, image: &str, mode: &str, digests: &[String]) -> Cmd {
        let mut args = vec!["run".to_owned()];
        if mode == "check" {
            args.extend(["--rm".into(), "--volumes-from".into()]);
            args.push(format!("{}:ro", self.container));
        } else {
            args.extend(["--name".into(), self.collector(), "--volumes-from".into()]);
            args.push(self.container.clone());
        }
        args.extend(["--label".into(), self.label()]);
        args.extend([
            "--entrypoint".into(),
            "sh".into(),
            image.into(),
            "-c".into(),
        ]);
        args.extend([
            COLLECTOR.into(),
            "collector".into(),
            STORAGE.into(),
            mode.into(),
        ]);
        args.extend(digests.iter().cloned());
        self.docker(args)
    }

    /// Which of `digests` are eligible, read while the registry runs, by
    /// the collector's script in its mode that deletes nothing.
    ///
    /// # Errors
    ///
    /// When the image cannot be read, the collector's check fails, or its output is malformed.
    pub async fn check(&self, digests: &[String]) -> anyhow::Result<Scan> {
        let image = self.image().await?;
        let run = self.collector_run(&image, "check", digests);
        let out = self
            .launcher
            .run(&run)
            .await?
            .check("the collector's check")?;
        scan(&out.stdout)
    }

    /// Runs the collector's deletion of `digests`, the registry stopped and
    /// the gate held; a collector an earlier run left is waited for and
    /// removed first, never stopped.
    ///
    /// # Errors
    ///
    /// When the image cannot be read, an earlier collector cannot be waited for, the collector fails, or its output is malformed.
    pub async fn collect(&self, digests: &[String]) -> anyhow::Result<Scan> {
        let image = self.image().await?;
        self.wait_collector().await?;
        let run = self.collector_run(&image, "delete", digests);
        let out = self.launcher.run(&run).await?.check("the collector")?;
        let scan = scan(&out.stdout)?;
        self.wait_collector().await?;
        Ok(scan)
    }

    /// Waits until no collector runs (`docker wait` returns when it ends),
    /// then removes the ended one.
    ///
    /// # Errors
    ///
    /// When `docker wait` or `docker rm` of the collector fails for a reason other than it being gone.
    pub async fn wait_collector(&self) -> anyhow::Result<()> {
        let collector = self.collector();
        let out = self
            .launcher
            .run(&self.docker(["wait", &collector]))
            .await?;
        if !out.success() && !gone(&out.stderr) {
            out.check("docker wait (the collector)")?;
        }
        let out = self
            .launcher
            .run(&self.docker(["rm", "-v", &collector]))
            .await?;
        if out.success() || gone(&out.stderr) {
            return Ok(());
        }
        out.check("docker rm (the collector)").map(drop)
    }

    /// `docker stop` or `docker start` of the registry container.
    ///
    /// # Errors
    ///
    /// When `docker stop` or `docker start` of the registry container fails.
    pub async fn registry(&self, verb: &str) -> anyhow::Result<()> {
        let cmd = self.docker([verb, &self.container]);
        let out = self.launcher.run(&cmd).await?;
        out.check(&format!("docker {verb} (the registry)"))
            .map(drop)
    }

    /// Whether a collector runs: a taker waits for it to end before going on.
    /// Only a collector docker shows stopped or confirms missing is not
    /// running; any other answer is an error, never taken as ended.
    ///
    /// # Errors
    ///
    /// When docker's answer is neither a collector that is gone nor a running state it reports.
    pub async fn collector_running(&self) -> anyhow::Result<bool> {
        let out = self
            .launcher
            .run(&self.docker([
                "inspect".into(),
                "-f".into(),
                "{{.State.Running}}".into(),
                self.collector(),
            ]))
            .await?;
        if !out.success() && gone(&out.stderr) {
            return Ok(false);
        }
        let out = out.check("docker inspect (the collector)")?;
        match out.stdout.trim() {
            "true" => Ok(true),
            "false" => Ok(false),
            other => anyhow::bail!("docker inspect (the collector) answered {other:?}"),
        }
    }
}

/// Docker's answer that the object does not exist.
fn gone(stderr: &str) -> bool {
    stderr.contains("No such object") || stderr.contains("No such container")
}

/// The collector's lines, one per digest.
///
/// # Errors
///
/// When a line is not one the collector prints: no digest, an unknown kind, or an unreadable byte count.
pub fn scan(out: &str) -> anyhow::Result<Scan> {
    let mut scan = Scan::default();
    for line in out.lines() {
        let mut f = line.splitn(3, ' ');
        let (what, digest, rest) = (f.next(), f.next(), f.next());
        let digest = digest.with_context(|| format!("the collector printed {line:?}"))?;
        match (what, rest) {
            (Some("unlinked"), Some(bytes)) => {
                let bytes = bytes.trim().parse().context("the collector's byte count")?;
                scan.unlinked.insert(digest.into(), bytes);
            }
            (Some("linked"), None) => {
                scan.linked.insert(digest.into());
            }
            (Some("absent"), None) => {}
            (Some("unresolved"), why) => {
                scan.unresolved
                    .insert(digest.into(), why.unwrap_or_default().into());
            }
            _ => anyhow::bail!("the collector printed {line:?}"),
        }
    }
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use sandcastle_core::process::Output;

    use super::*;

    /// Answers each command with the next scripted output, recording it.
    struct Script(Mutex<Vec<Cmd>>, Mutex<Vec<(i32, String)>>);

    #[async_trait]
    impl Launcher for Script {
        async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            self.0.lock().unwrap().push(cmd.clone());
            let (code, text) = self.1.lock().unwrap().remove(0);
            let (stdout, stderr) = if code == 0 {
                (text, String::new())
            } else {
                (String::new(), text)
            };
            Ok(Output {
                code: Some(code),
                stdout,
                stderr,
            })
        }
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
            unreachable!()
        }
    }

    fn gate(answers: &[(i32, &str)]) -> (Arc<Script>, RegistryGate) {
        let script = Arc::new(Script(
            Mutex::default(),
            Mutex::new(answers.iter().map(|(c, t)| (*c, t.to_string())).collect()),
        ));
        let gate = RegistryGate {
            launcher: script.clone(),
            binary: "docker".into(),
            instance: "epic-a".into(),
            container: "sandcastle-registry-epic-a".into(),
            clock: Arc::new(sandcastle_core::clock::SystemClock),
        };
        (script, gate)
    }

    fn args(script: &Script) -> Vec<String> {
        script
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.args.join(" "))
            .collect()
    }

    #[tokio::test]
    async fn take_creates_the_labelled_gate_and_release_removes_it_by_id() {
        let (script, gate) = gate(&[(0, "sha256:img\n"), (0, "abc\n"), (0, "abc\n")]);
        assert_eq!(gate.take("7@9").await.unwrap(), Gate::Taken("abc".into()));
        gate.release("abc").await.unwrap();
        assert_eq!(
            args(&script),
            [
                "inspect -f {{.Image}} sandcastle-registry-epic-a",
                "create --name sandcastle-registry-epic-a-gate --label sandcastle-instance=epic-a \
                 --label sandcastle-gate=reclaim --label sandcastle-gate-holder=7@9 sha256:img",
                "rm -v abc",
            ]
        );
    }

    #[tokio::test]
    async fn a_reclaim_gate_is_held_whatever_its_holder() {
        let (_, gate) = gate(&[(0, "i"), (1, "Conflict"), (0, "old reclaim 1@1\n")]);
        let held = Gate::Held {
            id: "old".into(),
            kind: "reclaim".into(),
            holder: "1@1".into(),
        };
        assert_eq!(gate.take("7@9").await.unwrap(), held);
    }

    #[tokio::test]
    async fn a_dead_stack_ups_gate_is_removed_by_id_and_taken() {
        // pid 0's start is never this.
        let (script, gate) = gate(&[
            (0, "i"),
            (1, "Conflict"),
            (0, "old stack-up 0@1\n"),
            (0, "old\n"),
            (0, "new\n"),
        ]);
        assert_eq!(gate.take("7@9").await.unwrap(), Gate::Taken("new".into()));
        assert_eq!(args(&script)[3], "rm -v old");
    }

    #[tokio::test]
    async fn a_live_stack_ups_gate_is_held() {
        let me = crate::process::identity(std::process::id()).unwrap();
        let (_, gate) = gate(&[
            (0, "i"),
            (1, "Conflict"),
            (0, &format!("old stack-up {me}\n")),
        ]);
        assert!(
            matches!(gate.take("7@9").await.unwrap(), Gate::Held { kind, .. } if kind == "stack-up")
        );
    }

    #[tokio::test]
    async fn only_a_stopped_or_missing_collector_has_ended() {
        let (_, gate) = gate(&[
            (0, "false\n"),
            (
                1,
                "Error: No such object: sandcastle-registry-epic-a-collector",
            ),
            (
                1,
                "Cannot connect to the Docker daemon at unix:///var/run/docker.sock",
            ),
            (
                1,
                "permission denied while trying to connect to the Docker daemon",
            ),
        ]);
        assert!(!gate.collector_running().await.unwrap());
        assert!(!gate.collector_running().await.unwrap());
        assert!(gate.collector_running().await.is_err());
        assert!(gate.collector_running().await.is_err());
    }

    #[tokio::test]
    async fn a_gate_gone_is_released_and_the_collector_is_named() {
        let (script, gate) = gate(&[(1, "Error: No such container: x"), (0, "true\n")]);
        gate.release("x").await.unwrap();
        assert!(gate.collector_running().await.unwrap());
        assert_eq!(
            args(&script)[1],
            "inspect -f {{.State.Running}} sandcastle-registry-epic-a-collector"
        );
    }
}
