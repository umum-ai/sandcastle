//! An approver's `unlock` of a root (`unlock-root <owner/repo> <root>` by
//! comment on a PR of the root's repository, `POST
//! /v1/root-locks/{owner}/{repo}/{root}/unlock`, `sandcastle unlock-root`;
//! never over MCP): the release of the root's hold ([`super::lock`]), in one
//! write of the repository's holds that also records its answer under its
//! command, a refusal's too, so the command replayed answers it again and
//! changes nothing.
//!
//! When the PR that held it is open and its apply of the root failed or was
//! interrupted, or it reads `applied_unmerged`, the release marks the root
//! to be planned again for that PR ([`super::lock::reopened`]): a pass plans
//! it on the PR's current merge commit, its approval carried by the unlock
//! when only the base moved ([`super::waiting`]).

use crate::{
    basis::Basis,
    ops::{OpError, Ops},
    staging::rfc3339,
};

use super::{
    ApplyState,
    admission::admission_of,
    apply::refused,
    lock::{RootUnlocked, UnlockAnswer, locks_put, locks_read, unlock_key},
    read,
};

impl Ops {
    /// Releases the hold of the root `root` of `repo` as the approver
    /// `actor` by the command `request` (`<surface>-<request id>`); `on` is
    /// the PR a comment gave it on, none over REST and the CLI. The same
    /// command again answers its first answer, whatever happened since.
    /// Refused, changing nothing: `not_approver`; `wrong_basis` for a
    /// comment on a PR of another repository; `root_not_held` when no PR
    /// holds it; `root_applying` while the apply that took it has a root
    /// with no outcome yet (admitted, queued or running).
    ///
    /// # Errors
    ///
    /// As above, or the Store's failure.
    pub async fn unlock_root(
        &self,
        actor: &str,
        repo: &str,
        root: &str,
        on: Option<&Basis>,
        request: &str,
    ) -> Result<RootUnlocked, OpError> {
        if !self.approver(actor) {
            return Err(refused(
                "not_approver",
                format!("{actor} is not an approver of this instance"),
            ));
        }
        loop {
            let (generation, mut locks) = locks_read(&*self.store, repo)?;
            if let Some(first) = locks.answer(actor, request) {
                return first.given();
            }
            if let Some(on) = on.filter(|on| on.repo != repo) {
                return Err(refused(
                    "wrong_basis",
                    format!(
                        "`{root}` is a root of {repo}: unlock it on a pull request of {repo}, not on {}#{}",
                        on.repo, on.number
                    ),
                ));
            }
            let refusal = |code: &str, message: String| UnlockAnswer::Refused {
                code: code.into(),
                message,
            };
            let hold = locks.hold(root).cloned();
            let apply = match &hold {
                Some(hold) => admission_of(&*self.store, &hold.set)?.map(|(_, a)| a),
                None => None,
            };
            let unsettled = (apply.as_ref())
                .is_some_and(|a| !a.ended && a.roots.iter().any(|r| r.state.unsettled()));
            let free = match hold {
                None => Err(refusal(
                    "root_not_held",
                    format!(
                        "no pull request holds the root `{root}` of {repo}: nothing is released"
                    ),
                )),
                Some(hold) if unsettled => Err(refusal(
                    "root_applying",
                    format!(
                        "the apply of the plan set {} by {}, holding `{root}`, has no outcome yet: unlock it \
                         once its apply ends",
                        hold.set, hold.pr
                    ),
                )),
                Some(hold) => Ok(hold),
            };
            let hold = match free {
                Ok(hold) => hold,
                Err(refused) => {
                    // recorded too: the command replayed is refused again,
                    // whatever the holds are then
                    let answer = refused.given();
                    locks.unlocks.insert(unlock_key(actor, request), refused);
                    if locks_put(&*self.store, repo, &locks, generation)? {
                        return answer;
                    }
                    continue;
                }
            };
            let state =
                |a: &super::ApplyRecord| (a.roots.iter().find(|r| r.root == root)).map(|r| r.state);
            // The release and its replayable answer commit together. Without
            // the holding PR we cannot decide whether to request a new plan.
            let basis = Basis::parse(&hold.pr)?;
            let (_, pr) = read(&*self.store, &basis)?.ok_or_else(|| {
                refused("internal", format!("no record of {basis} holding `{root}`"))
            })?;
            let stopped = (apply.as_ref().and_then(state)).is_some_and(ApplyState::stopped);
            let replanned =
                pr.closed.is_none() && (stopped || pr.unmerged.iter().any(|u| u.root == root));
            let unlocked = RootUnlocked {
                repo: repo.into(),
                root: root.into(),
                pr: hold.pr,
                set: hold.set,
                by: actor.into(),
                at: rfc3339(self.clock.now()),
                replanned,
                approval: pr.approval,
            };
            let lock = locks.roots.entry(root.to_owned()).or_default();
            lock.hold = None;
            lock.taken += 1;
            lock.released = Some(unlocked.clone());
            let answer = UnlockAnswer::Released(unlocked.clone());
            locks.unlocks.insert(unlock_key(actor, request), answer);
            if locks_put(&*self.store, repo, &locks, generation)? {
                if let Some((_, pr)) = read(&*self.store, &basis)? {
                    self.roots_reply(&basis, &pr).await?;
                }
                self.merge_due.notify_one();
                return Ok(unlocked);
            }
        }
    }
}
