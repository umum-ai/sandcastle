//! The body of a PR's roots reply, computed from its record: the selection,
//! where its approval stands, and its plan set, the excerpts budgeted over
//! the whole comment so it fits GitHub's limit.

use std::fmt::Write as _;

use crate::{ops::OpError, providers::PULL_FILES_LIMIT, replies::yaml};

use super::{PlanSet, RootPr};

/// The reply's body for the PR's record: the roots in `depends_on` order
/// waiting for approval under the id, the void ids; a fork's refusal; or,
/// once no root is selected any more, that, with no id.
///
/// The excerpts of its plans are shortened, all alike, so that the whole
/// fits [`COMMENT_LIMIT`]: each root keeps its status and its link.
#[must_use]
pub fn body(pr: &RootPr, repo: &str) -> String {
    let full = render(pr, repo, usize::MAX);
    let plans = pr
        .approved
        .as_ref()
        .and_then(|a| a.plan.as_ref())
        .map_or(0, |set| set.roots.len());
    if full.len() <= COMMENT_LIMIT || plans == 0 {
        return full;
    }
    let fixed = render(pr, repo, 0).len();
    render(pr, repo, COMMENT_LIMIT.saturating_sub(fixed) / plans)
}

/// The most of a reply's body: GitHub takes a comment of at most 65,536
/// characters; the reply's marker and some room are kept apart.
pub const COMMENT_LIMIT: usize = 60_000;

/// [`body`], each plan's excerpt cut to at most `cap` bytes.
fn render(pr: &RootPr, repo: &str, cap: usize) -> String {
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
        approval_text(&mut text, pr, cap);
    }
    if !pr.void.is_empty() {
        let void: Vec<String> = pr.void.iter().map(|id| format!("~~`{id}`~~")).collect();
        let _ = writeln!(
            text,
            "\nVoid, made so by a push or a moved base: {}.",
            void.join(", ")
        );
    }
    text
}

/// The part of the reply that says where the PR's approval id stands:
/// waiting for an approver; approved, its merge commit to be made; made,
/// the roots waiting for their plan; or the PR unmergeable.
fn approval_text(text: &mut String, pr: &RootPr, cap: usize) {
    let Some(id) = &pr.approval else { return };
    let base = format!("`{}` at `{}`", pr.base, pr.base_sha);
    let _ = match &pr.approved {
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
            Some(merge) => {
                let _ = writeln!(
                    text,
                    "\nApproved by `{}` under the id `{id}`. Merge commit `{merge}` of the head `{}` onto \
                     {base}; the base branch is not moved.",
                    a.by, pr.head
                );
                match &a.plan {
                    None => writeln!(
                        text,
                        "\nThe roots wait for their plan: a root run plans them on the merge commit."
                    ),
                    Some(set) => {
                        plan_text(text, set, cap);
                        Ok(())
                    }
                }
            }
        },
    };
}

/// The plan set: each root planned, its status, the end of its output
/// (at most `cap` bytes of it) and the link to the whole; each root waiting
/// for the apply of its upstream roots; and whether the set has anything to
/// apply.
fn plan_text(text: &mut String, set: &PlanSet, cap: usize) {
    let _ = writeln!(
        text,
        "\nPlan set `{}` on the merge commit `{}`:\n",
        set.id, set.merge
    );
    for root in &set.roots {
        let status = if root.ok {
            "planned"
        } else {
            "**plan failed**"
        };
        let _ = writeln!(
            text,
            "- `{}` (`{}`): {status}; [full output]({})\n\n  ```text\n{}\n  ```\n",
            root.root,
            root.path,
            root.link,
            shorten(&root.excerpt, cap)
        );
    }
    for waiting in &set.waiting {
        let upstream: Vec<String> = waiting.upstream.iter().map(|u| format!("`{u}`")).collect();
        let _ = writeln!(
            text,
            "- `{}`: waits for the apply of {}; it is planned once they are applied.",
            waiting.root,
            upstream.join(", ")
        );
    }
    let failed: Vec<String> = (set.roots.iter())
        .filter(|r| !r.ok)
        .map(|r| format!("`{}`", r.root))
        .collect();
    let _ = if failed.is_empty() {
        writeln!(
            text,
            "\nThe plans are saved under the plan set `{}`.",
            set.id
        )
    } else {
        writeln!(
            text,
            "\nNothing to apply: the plan of {} failed, so the plan set `{}` applies nothing.",
            failed.join(", "),
            set.id
        )
    };
}

/// The last `cap` bytes of `excerpt` (at a character's boundary), marked
/// when cut.
fn shorten(excerpt: &str, cap: usize) -> String {
    const CUT: &str = "[…]\n";
    if excerpt.len() <= cap {
        return excerpt.to_owned();
    }
    let keep = cap.saturating_sub(CUT.len());
    let start = excerpt.ceil_char_boundary(excerpt.len() - keep);
    format!("{CUT}{}", &excerpt[start..])
}
