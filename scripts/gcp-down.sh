#!/usr/bin/env bash
# Removes the Google Cloud stand of EPIC_ID from SANDCASTLE_GCP_TEST_PROJECT
# (stack-down.sh runs it when that variable is set): everything named from
# GCP_PREFIX (stack-lib/gcp.sh), also after a partial start and what lies
# outside the bootstrap's state, with the stand's own Token Creator grant on
# the converge identity; then its GCP_DIR. The project-wide APIs stay
# enabled; nothing of another key is touched. Exits nonzero, keeping GCP_DIR,
# when something could not be removed, so that it can run again.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
source "$ROOT/scripts/stack-lib/gcp.sh"
gcp_check

# By kind, each listed by GCP_PREFIX (roadmap 46): Cloud Run services and
# jobs, buckets with their soft-deleted objects, Artifact Registry
# repositories, secrets, the stand's grant, service accounts and their
# bindings. gcp-up.sh creates none of them yet.
rm -rf "$GCP_DIR"
echo "gcp-down: $EPIC_ID ($GCP_PREFIX) removed from $GCP_PROJECT" >&2
