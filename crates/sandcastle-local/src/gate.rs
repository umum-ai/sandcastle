//! The instance's registry gate, as the local adapter's reclamation takes
//! it: the contract with `stack-up` is `cloud.local.registry_container`'s doc
//! in sandcastle-core's config.rs (and `registry_gate_take` in
//! scripts/stack-lib.sh). A created, never started container named
//! `<registry container>-gate`, labelled with the instance, the gate's kind
//! and its holder; taken by `docker create --name` (atomic), released by
//! `docker rm -v` of the id the create printed, never by name (-v: created
//! from the registry's image, the gate has an anonymous volume of its own).

use std::sync::Arc;

use anyhow::Context;
use sandcastle_core::process::{Cmd, Launcher};

use crate::process::alive;

pub struct RegistryGate {
    pub launcher: Arc<dyn Launcher>,
    pub binary: String,
    pub instance: String,
    /// `cloud.local.registry_container`.
    pub container: String,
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
    pub fn gate(&self) -> String {
        format!("{}-gate", self.container)
    }

    /// The collector's name; it carries `sandcastle-instance=<instance>`.
    pub fn collector(&self) -> String {
        format!("{}-collector", self.container)
    }

    fn docker<I: IntoIterator<Item = S>, S: Into<String>>(&self, args: I) -> Cmd {
        Cmd::new(&self.binary).args(args)
    }

    /// The registry container's image (an id): the gate is created from it,
    /// and the collector too, so the adapter never names an image.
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
    pub async fn release(&self, id: &str) -> anyhow::Result<()> {
        let out = self.launcher.run(&self.docker(["rm", "-v", id])).await?;
        if out.success() || out.stderr.contains("No such container") {
            return Ok(());
        }
        out.check("docker rm (the registry gate)").map(drop)
    }

    /// Whether a collector runs: a taker waits for it to end before going on.
    /// Only a collector docker shows stopped or confirms missing is not
    /// running; any other answer is an error, never taken as ended.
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
        if !out.success()
            && (out.stderr.contains("No such object") || out.stderr.contains("No such container"))
        {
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
            Default::default(),
            Mutex::new(answers.iter().map(|(c, t)| (*c, t.to_string())).collect()),
        ));
        let gate = RegistryGate {
            launcher: script.clone(),
            binary: "docker".into(),
            instance: "epic-a".into(),
            container: "sandcastle-registry-epic-a".into(),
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
