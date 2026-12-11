#!/usr/bin/env bash
# The gcp adapter's contract tests against a real project (engineering/contracts.md#the-contract-tests):
# `mise run contract -- [point…]`, every point when none is named. The project is
# SANDCASTLE_GCP_TEST_PROJECT; the credentials GOOGLE_APPLICATION_CREDENTIALS, an authorized_user
# ADC file, by default the one gcloud keeps for its active account. The suite is the gate's own
# build of the example (`cargo test --no-run` builds it), never another copy. The run's log is
# kept at engineering/contract/<UTC time>-<commit>.log (CONTRACT_LOGS names another directory), its first
# line naming the commit it ran on: commit it with the verdicts it gave.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${SANDCASTLE_GCP_TEST_PROJECT:?names the project the contract tests run in}"
if [ -z "${GOOGLE_APPLICATION_CREDENTIALS:-}" ] && [ -z "${GOOGLE_OAUTH_ACCESS_TOKEN:-}" ]; then
	account=$(gcloud config get account 2>/dev/null)
	GOOGLE_APPLICATION_CREDENTIALS="${CLOUDSDK_CONFIG:-$HOME/.config/gcloud}/legacy_credentials/$account/adc.json"
	export GOOGLE_APPLICATION_CREDENTIALS
fi
commit=$(git rev-parse HEAD)
if [ -n "$(git status --porcelain)" ]; then
	commit="$commit with uncommitted changes"
fi
cargo test --workspace --locked --quiet --no-run
logs="${CONTRACT_LOGS:-engineering/contract}"
mkdir -p "$logs"
log="$logs/$(date -u +%Y%m%dT%H%M%SZ)-$(git rev-parse --short=12 HEAD).log"
set +e
{
	echo "contract: commit $commit"
	"${CARGO_TARGET_DIR:-target}/debug/examples/contract" "$@"
} 2>&1 | tee "$log"
status=${PIPESTATUS[0]}
echo "contract: log kept at $log"
exit "$status"
