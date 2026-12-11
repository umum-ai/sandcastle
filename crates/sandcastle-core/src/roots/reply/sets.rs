//! The plan sets of a PR's reply: each root's state, the excerpts of its
//! plan and its apply, the sets to apply with their ids, and the roots that
//! wait for their upstream roots.

use std::fmt::Write as _;

use super::{fence, shorten};
use crate::roots::{
    ApplyState, PlanSet, RootApproval, RootPr, Unmerged, lock::RootLocks, run::waiting,
};

/// How many excerpts the sets of `pr` show: the budget is shared by them.
pub(super) fn excerpts(pr: &RootPr) -> usize {
    let sets = pr.approved.iter().flat_map(|a| &a.sets);
    sets.map(|s| {
        let applied = s.apply.iter().flat_map(|v| &v.roots);
        s.roots.len() + applied.filter(|r| !r.excerpt.is_empty()).count()
    })
    .sum()
}

/// The sets of the approval `approved`, each excerpt cut to at most `cap`
/// bytes; the roots waiting; and, once every selected root is applied,
/// that the base branch is not moved yet.
pub(super) fn text(
    text: &mut String,
    pr: &RootPr,
    approved: &RootApproval,
    cap: usize,
    waits: &super::Waits,
    locks: &RootLocks,
) {
    let last = approved.sets.len().saturating_sub(1);
    for (i, set) in approved.sets.iter().enumerate() {
        set_text(text, set, cap, i < last, &|root| {
            way_on(pr, locks, &set.id, root)
        });
    }
    // a root waiting for another PR's hold is told so apart
    for (root, upstream) in waiting(pr)
        .into_iter()
        .filter(|(r, _)| !waits.contains_key(r))
    {
        let upstream: Vec<String> = upstream.iter().map(|u| format!("`{u}`")).collect();
        let _ = writeln!(
            text,
            "\n`{root}`: waits for the apply of {}; it is planned once they are applied.",
            upstream.join(", ")
        );
    }
    let applied = |name: &String| {
        (approved.sets.iter().filter_map(|s| s.apply.as_ref()))
            .flat_map(|v| &v.roots)
            .any(|r| &r.root == name && r.state == ApplyState::Applied)
    };
    let merge = approved.merge.as_deref().unwrap_or_default();
    if approved.merged {
        let _ = writeln!(
            text,
            "\nEvery selected root is applied, and the pull request is merged: the base branch `{}` is \
             at the merge commit `{merge}`.",
            pr.base
        );
    } else if pr.roots.iter().all(applied) {
        let _ = writeln!(
            text,
            "\nEvery selected root is applied. The base branch `{}` is not moved yet.",
            pr.base
        );
    }
}

/// The link of a root's apply to its output; none when the Store did not
/// keep that.
fn apply_output(link: &str) -> String {
    if link.is_empty() {
        return String::new();
    }
    format!("; [apply output]({link})")
}

/// The roots applied on a merge commit the base branch never reached, and
/// not applied again under the current approval: each reads
/// `applied_unmerged`, with what was applied and on which merge commit.
pub(super) fn unmerged(text: &mut String, pr: &RootPr) {
    let again = |root: &str| {
        let sets = pr.approved.iter().flat_map(|a| &a.sets);
        (sets.filter_map(|s| s.apply.as_ref()))
            .flat_map(|v| &v.roots)
            .any(|r| r.root == root && r.state == ApplyState::Applied)
    };
    let shown: Vec<&Unmerged> = pr.unmerged.iter().filter(|u| !again(&u.root)).collect();
    if shown.is_empty() {
        return;
    }
    let _ = writeln!(
        text,
        "\nThe base branch `{}` moved before Sandcastle's merge: what was applied stays, and each of \
         these roots reads `applied_unmerged` until it is planned and applied again on the new base:\n",
        pr.base
    );
    for u in shown {
        let output = apply_output(&u.link);
        let _ = writeln!(
            text,
            "- `{}`: `applied_unmerged`, applied by `{}` from the plan set ~~`{}`~~ on the merge commit \
             `{}`{output}",
            u.root, u.by, u.set, u.merge
        );
    }
}

/// How an approver goes on with `root`, whose apply from the set `set`
/// stopped, while the PR holds it since: the command as it is typed.
fn way_on(pr: &RootPr, locks: &RootLocks, set: &str, root: &str) -> String {
    if !(locks.hold(root)).is_some_and(|h| h.pr == pr.basis && h.set == set) {
        return String::new();
    }
    let repo = pr.basis.split('#').next().unwrap_or_default();
    let does = if pr.closed.is_some() {
        "releases it"
    } else {
        "plans it again"
    };
    format!(
        ": held, it keeps this pull request from merging until an approver's `sandcastle unlock-root \
         {repo} {root}` {does}"
    )
}

/// One set: each root, its state and links, the excerpts of its plan and
/// apply in fenced blocks at the top level, and what the set waits for.
fn set_text(
    text: &mut String,
    set: &PlanSet,
    cap: usize,
    void: bool,
    way_on: &dyn Fn(&str) -> String,
) {
    let _ = if void {
        writeln!(
            text,
            "\nPlan set ~~`{}`~~ on the merge commit `{}`, void: a newer plan set was published.\n",
            set.id, set.merge
        )
    } else {
        writeln!(
            text,
            "\nPlan set `{}` on the merge commit `{}`:\n",
            set.id, set.merge
        )
    };
    for root in &set.roots {
        let applied = set
            .apply
            .iter()
            .flat_map(|v| &v.roots)
            .find(|r| r.root == root.root);
        let status = match (root.ok, applied.map(|r| r.state)) {
            (false, _) => "**plan failed**".to_owned(),
            (true, None) => "planned".to_owned(),
            (true, Some(ApplyState::Pending | ApplyState::Applying)) => "applying".to_owned(),
            (true, Some(ApplyState::Applied)) => "applied".to_owned(),
            (true, Some(how)) => format!("**apply {}**{}", super::stopped(how), way_on(&root.root)),
        };
        let apply_link = applied.map(|r| apply_output(&r.link)).unwrap_or_default();
        // a paragraph, then a fenced block at the top level: in a list item
        // an unindented line of the excerpt would end the item and leave the
        // fence open over the next roots
        let _ = writeln!(
            text,
            "`{}` (`{}`): {status}; [full output]({}){apply_link}\n",
            root.root, root.path, root.link
        );
        block(text, &root.excerpt, cap);
        if let Some(applied) = applied.filter(|r| !r.excerpt.is_empty()) {
            block(text, &applied.excerpt, cap);
        }
    }
    let failed: Vec<String> = (set.roots.iter())
        .filter(|r| !r.ok)
        .map(|r| format!("`{}`", r.root))
        .collect();
    let interrupted =
        (set.apply.iter().flat_map(|v| &v.roots)).any(|r| r.state == ApplyState::Interrupted);
    let _ = if !failed.is_empty() {
        writeln!(
            text,
            "Nothing to apply: the plan of {} failed, so the plan set `{}` applies nothing.",
            failed.join(", "),
            set.id
        )
    } else if let Some(by) = set.apply.as_ref().map(|v| &v.by) {
        if interrupted {
            writeln!(
                text,
                "Applied by `{by}`: its apply run was interrupted, and its roots without an outcome wait \
                 for an approver; nothing is applied again by itself, and this pull request is not merged \
                 until an approver's `unlock-root` of each."
            )
        } else {
            writeln!(text, "Applied by `{by}`.")
        }
    } else if void {
        writeln!(text, "Not applied; void.")
    } else {
        writeln!(
            text,
            "The plans are saved under the plan set `{}`: an approver applies them with `sandcastle apply {}`.",
            set.id, set.id
        )
    };
}

/// `excerpt`, cut to `cap`, in a fenced block no line of it closes.
fn block(text: &mut String, excerpt: &str, cap: usize) {
    let excerpt = shorten(excerpt, cap);
    let fence = fence(&excerpt);
    let _ = writeln!(
        text,
        "{fence}text\n{}\n{fence}\n",
        excerpt.trim_end_matches('\n')
    );
}
