//! The launch of the remover ([`Remover`]), where a pass may only judge:
//! one at a time, as far as the Store can tell.

use serde::{Deserialize, Serialize};

use crate::{
    providers::{Launch, Remover},
    receipts::new_request_id,
    store::StoreError,
};

use super::Ops;

/// The Store key of the remover launched last.
pub const REMOVER: &str = "remover";

/// Who launched the remover, and its launch key: the executor keeps the
/// execution's id by the key.
#[derive(Serialize, Deserialize)]
pub struct Launched {
    launcher: String,
    key: String,
}

impl Ops {
    /// Launches the remover unless one runs or is being launched: its
    /// line. Two at once stay safe (marks, conditional deletes): the record
    /// only saves executions.
    pub(super) async fn launch_remover(
        &self,
        remover: &dyn Remover,
    ) -> anyhow::Result<Option<String>> {
        let generation = match self.store.get(REMOVER)? {
            None => 0,
            Some(found) => {
                let last: Launched = serde_json::from_slice(&found.value)?;
                let running = match self.executor.launched(&last.key).await? {
                    Launch::Execution(id) => self.executor.alive(&id).await?,
                    // a launch that failed leaves its claim: its launcher, a
                    // one-pass process, is dead by the next pass
                    Launch::NotBegun | Launch::Lost => {
                        last.launcher != self.me && self.executor.alive(&last.launcher).await?
                    }
                };
                if running {
                    return Ok(None);
                }
                found.generation
            }
        };
        let key = format!("remove.{}", new_request_id()?);
        let launched = Launched {
            launcher: self.me.clone(),
            key: key.clone(),
        };
        match self
            .store
            .put(REMOVER, &serde_json::to_vec(&launched)?, generation)
        {
            Ok(_) => {}
            // another pass won
            Err(StoreError::Conflict(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        let id = remover.launch(&key).await?;
        Ok(Some(format!(
            "removal is owed: launched the remover as execution {id}"
        )))
    }
}
