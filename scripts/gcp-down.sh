#!/usr/bin/env bash
# Removes the Google Cloud stand of EPIC_ID from SANDCASTLE_GCP_TEST_PROJECT
# (stack-down.sh runs it when that variable is set): everything this key
# owns (gcp_owned of stack-lib/gcp.sh: named from GCP_PREFIX and carrying
# GCP_LABEL, never by the prefix alone), also after a partial start and
# what lies outside the bootstrap's state, with the stand's own Token
# Creator grant on the converge identity; then its GCP_DIR (of this project
# and key only). The project-wide APIs stay
# enabled; nothing of another key is touched. Exits nonzero, keeping GCP_DIR,
# when something could not be removed, so that it can run again.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
source "$ROOT/scripts/stack-lib/gcp.sh"
gcp_check

# By kind, each listed with its owner and selected by gcp_owned (roadmap
# 46): Cloud Run services and jobs, buckets with their soft-deleted
# objects, Artifact Registry repositories, secrets, the project bindings of
# owned service accounts (and their deleted: forms), service accounts. The
# stand's grant goes with the converge identity. gcp-up.sh creates none of
# them yet.
rm -rf "$GCP_DIR"
echo "gcp-down: $EPIC_ID ($GCP_PREFIX) removed from $GCP_PROJECT" >&2
