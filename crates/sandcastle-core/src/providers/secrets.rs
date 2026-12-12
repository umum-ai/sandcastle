//! How the instance checks which secrets it can reach and reads their
//! values for an `IaC` run.

use std::{collections::BTreeMap, fmt};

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

    /// Whether the instance reaches `source` as a build secret's, judged
    /// as [`Secrets::reach`]: on the local adapter the same names; on
    /// Google Cloud the secrets granted the builder, and
    /// `builder-access-token`, which is always reached.
    async fn reach_build(&self, source: &str) -> Result<()> {
        self.reach(source).await
    }

    /// Reach for asset exports can differ from service images.
    async fn reach_assets(&self, source: &str) -> Result<()> {
        self.reach_build(source).await
    }

    /// The value of the secret `name`, read now: an error names it and
    /// never a value.
    async fn read(&self, name: &str) -> Result<String>;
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
}

impl fmt::Debug for EnvSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnvSecret")
            .field("secret", &self.secret)
            .field("value", &"<hidden>")
            .finish()
    }
}

/// Each secret of the mapping `env_secrets` (variable to secret) read now
/// from `secrets`, by its variable: one that cannot be read fails, naming
/// the secret and its variable, never a value.
///
/// # Errors
///
/// When a secret cannot be read.
pub async fn read_env_secrets(
    secrets: &dyn Secrets,
    env_secrets: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, EnvSecret>> {
    let mut read = BTreeMap::new();
    for (var, secret) in env_secrets {
        let value = (secrets.read(secret).await).map_err(|e| {
            anyhow::anyhow!("the env secret {secret} of {var} cannot be read: {e:#}")
        })?;
        let secret = secret.clone();
        read.insert(var.clone(), EnvSecret { secret, value });
    }
    Ok(read)
}
