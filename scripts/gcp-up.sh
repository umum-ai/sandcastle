#!/usr/bin/env bash
# Starts the Google Cloud stand of EPIC_ID in SANDCASTLE_GCP_TEST_PROJECT
# (stack-up.sh runs it after the local stand when that variable is set), its
# credentials the host gcloud's (GOOGLE_OAUTH_ACCESS_TOKEN from `gcloud auth
# print-access-token`), and returns once /v1/health answers on serve's Cloud
# Run URL and the seeded config is approved. It prints gcp_env's lines
# (stack-lib/gcp.sh): the key, project, region and prefix; serve's URL over
# HTTPS with its MCP, REST and health URLs; the fake GitHub's URL and the
# stand's credential for it (the password of HTTP Basic, any user name, on
# its /_stand/ routes and its sign-in and comment forms); the fake GitHub
# tokens and Sandcastle tokens of demo-agent (allowed) and of the approver;
# the converge identity, the Store's bucket and the App key's secret; and
# the attempt commands as the converge identity; the same lines go to
# GCP_DIR/gcp.env. Everything it creates is named from GCP_PREFIX, carries
# GCP_LABEL from its creation (stack-lib/gcp.sh: ownership, buckets, how
# Cloud Run starts the containers) and is removed by gcp-down.sh, also after
# a partial start. It refuses to start while gcp_foreign names a resource
# of its prefix owned by another key. Exits 2 on a bad EPIC_ID or project,
# 1 when a step fails.
set -euo pipefail
umask 077 # the credential and the tokens are under GCP_DIR
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
source "$ROOT/scripts/stack-lib/gcp.sh"
gcp_check
mkdir -p "$GCP_DIR"

# The steps (roadmap 46): no resource of the prefix owned by another key
# (gcp_foreign); bootstrap/gcp's APIs, image repository and Cloud Build
# source bucket; the image built on Cloud Build for linux/amd64; the
# service and the converge job by digest; the fake GitHub on Cloud Run; the config seeded and
# approved; the stand's Token Creator grant on the converge identity; then
# gcp_env, into GCP_DIR/gcp.env and on stdout.
echo "gcp-up: the Google Cloud stand of $EPIC_ID ($GCP_PREFIX in $GCP_PROJECT) is not built yet: bootstrap/gcp, its image and the fake GitHub on Cloud Run come first" >&2
exit 1
