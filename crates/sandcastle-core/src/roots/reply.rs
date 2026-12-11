//! The body of a PR's roots reply, computed from its record: the selection,
//! where its approval stands, and its plan set, the excerpts budgeted over
//! the whole comment so it fits GitHub's limit.

use std::fmt::Write as _;

use crate::{ops::OpError, providers::PULL_FILES_LIMIT, replies::yaml};

use super::{
    ApplyState, RootApproval, RootPr,
    lock::{RootLocks, waits},
};

mod holds;
mod sets;

/// The reply's body for the PR's record: the roots in `depends_on` order
/// waiting for approval under the id, the void ids; a fork's refusal; or,
/// once no root is selected any more, that, with no id.
///
/// The excerpts of its plans are shortened, all alike, so that the whole
/// fits [`COMMENT_LIMIT`]: each root keeps its status and its link.
#[must_use]
pub fn body(pr: &RootPr, repo: &str, locks: &RootLocks) -> String {
    let full = render(pr, repo, locks, usize::MAX);
    let plans = sets::excerpts(pr);
    if full.len() <= COMMENT_LIMIT || plans == 0 {
        return full;
    }
    let fixed = render(pr, repo, locks, 0).len();
    let mut cap = COMMENT_LIMIT.saturating_sub(fixed) / plans;
    // a cut may lengthen a fence: the rendered body is measured, and the
    // excerpts cut again by what it is over
    loop {
        let body = render(pr, repo, locks, cap);
        if body.len() <= COMMENT_LIMIT || cap == 0 {
            return body;
        }
        cap = cap.saturating_sub((body.len() - COMMENT_LIMIT).div_ceil(plans));
    }
}

/// The most of a reply's body: GitHub takes a comment of at most 65,536
/// characters; the reply's marker and some room are kept apart.
pub const COMMENT_LIMIT: usize = 60_000;

/// [`body`], each plan's excerpt cut to at most `cap` bytes.
fn render(pr: &RootPr, repo: &str, locks: &RootLocks, cap: usize) -> String {
    let short = |sha: &str| sha.chars().take(12).collect::<String>();
    let mut text = String::from("**Sandcastle: long-lived roots**\n\n");
    if pr.fork && !pr.roots.is_empty() {
        text += &yaml::<()>(Err(OpError {
            code: "fork_pr".into(),
            message: format!(
                "{} is a pull request from a fork: its roots are not planned",
                pr.basis
            ),
        }));
        return text;
    }
    let (head, base) = (short(&pr.head), short(&pr.base_sha));
    let _ = writeln!(text, "Head `{head}` onto `{}` at `{base}`.\n", pr.base);
    if pr.roots.is_empty() {
        text += "No root is selected any more: this pull request changes no root's paths at its head.\n";
    } else {
        if pr.cut {
            let _ = writeln!(
                text,
                "GitHub lists at most {PULL_FILES_LIMIT} of a pull request's files, fewer than this one changes: every root of `{repo}` is selected.\n"
            );
        }
        text += "Selected roots, in `depends_on` order:\n\n";
        for (i, root) in pr.roots.iter().enumerate() {
            let _ = writeln!(text, "{}. `{root}`", i + 1);
        }
        sets::unmerged(&mut text, pr);
        let waits = waits(pr, locks);
        approval_text(&mut text, pr, cap, &waits, locks);
        holds::text(&mut text, pr, locks, &waits);
    }
    if !pr.void.is_empty() {
        let void: Vec<String> = pr.void.iter().map(|id| format!("~~`{id}`~~")).collect();
        let _ = writeln!(
            text,
            "\nVoid, made so by a push or a moved base: {}.",
            void.join(", ")
        );
    }
    if !pr.void_sets.is_empty() {
        let void: Vec<String> = pr
            .void_sets
            .iter()
            .map(|id| format!("~~`{id}`~~"))
            .collect();
        let _ = writeln!(
            text,
            "\nVoid plan sets, made so by a push or a moved base: {}.",
            void.join(", ")
        );
    }
    text
}

/// The part of the reply that says where the PR's approval id stands:
/// waiting for an approver; approved, its merge commit to be made; made,
/// the roots waiting for their plan; or the PR unmergeable.
fn approval_text(text: &mut String, pr: &RootPr, cap: usize, waits: &Waits, locks: &RootLocks) {
    let Some(id) = &pr.approval else { return };
    let base = format!("`{}` at `{}`", pr.base, pr.base_sha);
    let _ = match &pr.approved {
        None if pr.carry.as_ref().is_some_and(|c| c.holder.is_some()) => {
            holds::carried(text, pr, id);
            Ok(())
        }
        None => writeln!(
            text,
            "\nWaiting for an approver's approval under the id `{id}`."
        ),
        Some(a) if a.unmergeable => writeln!(
            text,
            "\nApproved by `{}` under the id `{id}`, but this pull request cannot be merged onto {base}: \
             GitHub reports a conflict. Nothing is planned: a push that resolves it asks for a new approval.",
            a.by
        ),
        Some(a) => match &a.merge {
            None => writeln!(
                text,
                "\nApproved by `{}` under the id `{id}`: Sandcastle makes the merge commit of the head \
                 `{}` onto {base}.",
                a.by, pr.head
            ),
            Some(merge) if *merge == pr.base_sha => {
                let _ = writeln!(
                    text,
                    "\nApproved by `{}` under the id `{id}`. The base branch {base} holds the head `{}` \
                     already (merged on GitHub): the roots are planned on `{merge}` itself, and no merge \
                     commit is made.",
                    a.by, pr.head
                );
                planned(text, pr, a, cap, waits, locks)
            }
            Some(merge) => {
                // once the advance is recorded, the merged sentence of the sets says where the base is
                let moved = if a.merged {
                    ""
                } else {
                    "; the base branch is not moved"
                };
                let _ = writeln!(
                    text,
                    "\nApproved by `{}` under the id `{id}`. Merge commit `{merge}` of the head `{}` onto \
                     {base}{moved}.",
                    a.by, pr.head
                );
                planned(text, pr, a, cap, waits, locks)
            }
        },
    };
}

/// The plan sets of the approval `a`, or that its roots wait for their
/// plan.
fn planned(
    text: &mut String,
    pr: &RootPr,
    a: &RootApproval,
    cap: usize,
    waits: &Waits,
    locks: &RootLocks,
) -> std::fmt::Result {
    if a.sets.is_empty() && pr.roots.iter().all(|r| waits.contains_key(r)) {
        // what they wait for follows
        Ok(())
    } else if a.sets.is_empty() {
        writeln!(
            text,
            "\nThe roots wait for their plan: a root run plans them on the merge commit."
        )
    } else {
        sets::text(text, pr, a, cap, waits, locks);
        Ok(())
    }
}

/// How an apply that ended without applying its root reads.
pub(super) const fn stopped(state: ApplyState) -> &'static str {
    match state {
        ApplyState::Failed => "failed",
        _ => "interrupted",
    }
}

/// The roots waiting for another PR's hold, each with that PR.
type Waits = std::collections::BTreeMap<String, String>;

/// A fence of backticks longer than any run of them in `text`, so that no
/// line of it closes the block (the fenced code blocks of the Markdown spec).
pub(super) fn fence(text: &str) -> String {
    let longest = (text.split(|c| c != '`')).map(str::len).max().unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

/// The last `cap` bytes of `excerpt` (at a character's boundary), marked
/// when cut.
pub(super) fn shorten(excerpt: &str, cap: usize) -> String {
    const CUT: &str = "[…]\n";
    if excerpt.len() <= cap {
        return excerpt.to_owned();
    }
    let keep = cap.saturating_sub(CUT.len());
    let start = excerpt.ceil_char_boundary(excerpt.len() - keep);
    format!("{CUT}{}", &excerpt[start..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roots::{PlanSet, RootPlan};

    fn plan(root: &str, excerpt: &str) -> RootPlan {
        RootPlan {
            root: root.into(),
            path: format!("roots/{root}"),
            ok: true,
            excerpt: excerpt.into(),
            link: format!("https://sc.example/logs/roots-a/1/{root}"),
        }
    }

    /// Each fenced block of `body`, as Markdown reads one at the top
    /// level (an opening run of backticks, closed by a line of as many or
    /// more): the lines outside and those inside.
    fn blocks(body: &str) -> (Vec<&str>, Vec<&str>) {
        let (mut outside, mut inside, mut open) = (Vec::new(), Vec::new(), None);
        for line in body.lines() {
            let run = line.len() - line.trim_start_matches('`').len();
            match open {
                None if run >= 3 => open = Some(run),
                None => outside.push(line),
                Some(n) if run >= n && line.trim_start_matches('`').trim().is_empty() => {
                    open = None;
                }
                Some(_) => inside.push(line),
            }
        }
        assert_eq!(open, None, "a fence left open: {body}");
        (outside, inside)
    }

    /// A PR of two roots, `set` planned on the merge commit `m`, its
    /// advance recorded when `merged`.
    fn fixture(set: &PlanSet, merged: bool) -> RootPr {
        RootPr {
            basis: "o/r#1".into(),
            head: "h".repeat(40),
            base: "main".into(),
            base_sha: "b".repeat(40),
            selection: 1,
            roots: vec!["dns".into(), "net".into()],
            defined: Vec::new(),
            cut: false,
            fork: false,
            approval: Some("a".into()),
            void: Vec::new(),
            replied: true,
            carry: None,
            closed: None,
            approved: Some(RootApproval {
                waited: None,
                carried: None,
                unlocked: None,
                id: "a".into(),
                by: "x".into(),
                at: String::new(),
                merge: Some("m".into()),
                unmergeable: false,
                advancer: None,
                sets: vec![set.clone()],
                merged,
            }),
            void_sets: Vec::new(),
            unmerged: Vec::new(),
        }
    }

    /// The approval paragraph of `outside`: its line naming the approver.
    fn approval<'a>(outside: &[&'a str]) -> &'a str {
        let line = outside.iter().find(|l| l.starts_with("Approved by "));
        line.expect("an approval paragraph")
    }

    const NOT_MOVED: &str = "the base branch is not moved";

    #[test]
    fn plan_output_stays_in_its_block_and_every_link_outside() {
        let set = PlanSet {
            id: "s".into(),
            approval: "a".into(),
            merge: "m".into(),
            roots: vec![
                plan("dns", "# dns\nPlan: 1 to add, 0 to change, 0 to destroy.\n"),
                plan(
                    "net",
                    "```\nnot a fence's end ````\n``` \nPlan: 2 to add.\n",
                ),
            ],
            binary: None,
            apply: None,
            attempt: 1,
        };
        let pr = fixture(&set, false);
        let body = body(&pr, "o/r", &RootLocks::default());
        let (outside, inside) = blocks(&body);
        for root in &set.roots {
            let line = format!(
                "`{}` (`{}`): planned; [full output]({})",
                root.root, root.path, root.link
            );
            assert!(outside.contains(&line.as_str()), "{body}");
            for excerpt in root.excerpt.lines() {
                assert!(inside.contains(&excerpt), "{excerpt}: {body}");
            }
        }
        assert!(
            outside
                .iter()
                .any(|l| l.contains("saved under the plan set"))
        );
        assert!(approval(&outside).contains(NOT_MOVED), "{body}");
    }

    #[test]
    fn a_recorded_merge_drops_the_not_moved_clause() {
        let set = PlanSet {
            id: "s".into(),
            approval: "a".into(),
            merge: "m".into(),
            roots: vec![plan("dns", "# the base branch is not moved\n")],
            binary: None,
            apply: None,
            attempt: 1,
        };
        let body = body(&fixture(&set, true), "o/r", &RootLocks::default());
        let (outside, _) = blocks(&body);
        let approval = approval(&outside);
        assert!(approval.contains("Merge commit `m`"), "{body}");
        assert!(!approval.contains(NOT_MOVED), "{body}");
        assert!(
            outside.contains(
                &"Every selected root is applied, and the pull request is merged: the base branch \
                  `main` is at the merge commit `m`."
            ),
            "{body}"
        );
    }
}
