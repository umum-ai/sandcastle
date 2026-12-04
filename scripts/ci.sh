#!/bin/sh
# The `ci` of t3.json and of the GitHub workflow. The run budget (CI_BUDGET_SECONDS) counts from
# here, so building the xtask is inside it; the xtask enforces both budgets.
set -eu
cd "$(dirname "$0")/.."
SANDCASTLE_CI_START=$(date +%s)
export SANDCASTLE_CI_START
exec cargo run -q --locked -p xtask -- ci
