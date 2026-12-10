#!/usr/bin/env bash
# The `ci` of t3.json and of the GitHub workflow. The run budget (CI_BUDGET_SECONDS: the
# default, 300, is the local machine's; GitHub's, 900, is set by its workflow) counts from here. Nothing compiled can watch its own build, so this script builds the xtask under
# a watchdog that kills the build's process group at the deadline; the xtask then runs the checks
# under both budgets, counting from the same start (SANDCASTLE_CI_START). The last line of a run
# names the commit it ran on and its exit status: the xtask's, or this script's when it stops first.
# A budget refused below ends before the run starts, without that line.
# The test tasks of mise.toml run through here too, under the same budgets: `ci.sh test unit
# <filter>` and `ci.sh test acceptance <filter>` pass their arguments to the xtask in place of `ci`.
set -euo pipefail
cd "$(dirname "$0")/.."

budget=${CI_BUDGET_SECONDS:-300}
case $budget in
'' | *[!0-9]* | 0)
	echo "ci: CI_BUDGET_SECONDS must be a positive number of seconds, got '$budget'" >&2
	exit 2
	;;
esac
SANDCASTLE_CI_START=$(date +%s)
export SANDCASTLE_CI_START

commit=$(git rev-parse HEAD 2>/dev/null) || commit=unknown
if [ "$commit" != unknown ] && [ -n "$(git status --porcelain 2>/dev/null)" ]; then
	commit="$commit with uncommitted changes"
fi

set -m # every background job leads its own process group: a kill reaches cargo's rustcs too
cargo build -q --locked -p xtask &
build=$!
# the watchdog marks the deadline before its kill, so a stopped build is told from a failed one
mark=$(mktemp)
# `sleep` is the watchdog's clock: the test of this script replaces it
(
	sleep "$budget"
	echo deadline >"$mark"
	kill -KILL -- "-$build" 2>/dev/null || true
) &
watch=$!
trap 'kill -KILL -- "-$build" "-$watch" 2>/dev/null; rm -f "$mark"; exit 130' INT TERM HUP

built=0
wait "$build" 2>/dev/null || built=$?
# TERM, not KILL: bash reports a job killed by KILL on stderr whenever it reaps it, outside any
# redirection of this `wait`, and keeps quiet about TERM
kill -TERM -- "-$watch" 2>/dev/null || true
wait "$watch" 2>/dev/null || true
# bash defers a TERM to a safe point and may have started the `sleep` by then: that one, missed by
# the TERM, would hold the run's stdout open for the whole budget
kill -KILL -- "-$watch" 2>/dev/null || true
trap - INT TERM HUP
deadline=$(cat "$mark")
rm -f "$mark"
if [ "$built" -ne 0 ]; then
	if [ -n "$deadline" ]; then
		echo "ci: stopped at CI_BUDGET_SECONDS=$budget (building the xtask)"
	else
		echo "ci: building the xtask failed (exit $built)"
	fi
	echo "ci: commit $commit, exit 1"
	exit 1
fi
# shortcut: assumes the default target layout or CARGO_TARGET_DIR; read cargo's artifact message
# if a cargo config ever moves the target directory
[ $# -gt 0 ] || set -- ci
exec "${CARGO_TARGET_DIR:-target}/debug/xtask" "$@"
