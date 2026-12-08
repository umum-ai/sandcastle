//! The `Secrets` trait of PRD §8 (read a named secret), the reach of the
//! instance's secrets, and the env secrets an `IaC` run is given.

use std::fmt;

use async_trait::async_trait;

use super::Result;

/// The secrets the instance reaches: on the local adapter its env file, on
/// `gcp` the adopter's Secret Manager secrets `bootstrap/gcp` granted.
#[async_trait]
pub trait Secrets: Send + Sync {
    /// Whether the instance reaches the secret `name`, judged without its
    /// value (a pass and an approval read none): `Err` says why not, naming
    /// it and never a value.
    async fn reach(&self, name: &str) -> Result<()>;

    /// The value of the secret `name`, read now: an error names it and
    /// never a value.
    async fn read(&self, name: &str) -> Result<String>;

    /// A POSIX shell command that prints the value of `name` on the
    /// instance's host and fails, naming it, when it cannot read it, which
    /// an import command runs in its place; `None`
    /// where the import command reads it itself (`sandcastle import`).
    fn shell(&self, name: &str) -> Option<String> {
        let _ = name;
        None
    }
}

/// The secrets of an instance that reaches none.
pub struct NoSecrets;

#[async_trait]
impl Secrets for NoSecrets {
    async fn reach(&self, name: &str) -> Result<()> {
        anyhow::bail!("the secret {name} is out of reach: this instance reaches no secrets")
    }

    async fn read(&self, name: &str) -> Result<String> {
        anyhow::bail!("the secret {name} cannot be read: this instance reaches no secrets")
    }
}

/// An env secret of an `IaC` run: the secret its variable maps to and the
/// value read for this run, which goes to the `IaC` process's environment
/// alone (its `Debug` hides it).
#[derive(Clone, PartialEq, Eq)]
pub struct EnvSecret {
    /// The secret's name.
    pub secret: String,
    pub value: String,
    /// [`Secrets::shell`] of the secret.
    pub shell: Option<String>,
}

impl fmt::Debug for EnvSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnvSecret")
            .field("secret", &self.secret)
            .field("value", &"<hidden>")
            .field("shell", &self.shell)
            .finish()
    }
}
