# The Google Cloud stand of EPIC_ID in the project SANDCASTLE_GCP_TEST_PROJECT,
# shared by gcp-up.sh and gcp-down.sh; sourced after stack-lib.sh (which
# checks EPIC_ID). Two keys run side by side in one project: everything the
# stand creates there is named from GCP_PREFIX (a name starts with it; a
# bucket's may carry a suffix of its own after it) and, where the kind takes
# labels, labelled GCP_LABEL. gcp-down.sh finds what it removes by that prefix,
# never by another key's.
GCP_PROJECT="${SANDCASTLE_GCP_TEST_PROJECT:-}"
GCP_REGION=europe-west1
# 8 hex of SHA-256 of the key: short enough for every kind's name limit (a
# service account id takes 30 characters), whatever EPIC_ID's length.
GCP_PREFIX="sc-$(printf %s "$EPIC_ID" | sha256sum | cut -c1-8)"
GCP_LABEL="sandcastle-stand=$EPIC_ID"
# The stand's local state (its record of the project, the bootstrap's
# variables, the fake GitHub's credential and demo tokens): apart from the
# local stand's STACK_DIR, which a local teardown removes whole.
GCP_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/sandcastle/gcp/$EPIC_ID"

# Checks the project and the tools, and exports GOOGLE_OAUTH_ACCESS_TOKEN
# from the host's gcloud (what tofu's google provider and sandcastle-gcp read).
gcp_check() {
  local tool
  [[ "$GCP_PROJECT" =~ ^[a-z][a-z0-9-]{4,28}[a-z0-9]$ ]] || {
    echo "SANDCASTLE_GCP_TEST_PROJECT must name a Google Cloud project: '$GCP_PROJECT'" >&2
    return 2
  }
  for tool in gcloud tofu; do
    command -v "$tool" >/dev/null || { echo "$tool is not on PATH" >&2; return 1; }
  done
  GOOGLE_OAUTH_ACCESS_TOKEN="$(gcloud auth print-access-token)" && [[ -n "$GOOGLE_OAUTH_ACCESS_TOKEN" ]] || {
    echo "gcloud gave no access token: run gcloud auth login" >&2
    return 1
  }
  export GOOGLE_OAUTH_ACCESS_TOKEN
}

# The command of one attempt as the converge identity (gcloud impersonating
# it, by the Token Creator grant gcp-up.sh gives the stand's account): a
# write of an object at a path of the Store's bucket, or a read of the App
# key's secret.
gcp_write_as() { # converge-identity bucket path
  printf 'printf attempt | gcloud storage cp - gs://%s/%s --impersonate-service-account=%s' "$2" "$3" "$1"
}
gcp_read_as() { # converge-identity secret
  printf 'gcloud secrets versions access latest --secret=%s --project=%s --impersonate-service-account=%s' "$2" "$GCP_PROJECT" "$1"
}

# What gcp-up.sh prints (stdout, one shell-quoted KEY=value per line,
# `eval`-able), after stack-up's lines of the local stand. The ATTEMPT_*
# values are commands, run as `eval "$SANDCASTLE_GCP_ATTEMPT_TRUST"`: TRUST,
# CONFIG (a write under trust/ and config/ of the Store's bucket) and APP_KEY
# (a read of the App key's secret) are refused (nonzero), STORE (a write
# under attempts/ of the same bucket) succeeds.
gcp_env() { # url github-url github-credential agent-github-token agent-token approver-github-token approver-token converge-identity store-bucket app-key-secret
  printf '%s=%q\n' \
    SANDCASTLE_GCP_EPIC_ID "$EPIC_ID" \
    SANDCASTLE_GCP_PROJECT "$GCP_PROJECT" \
    SANDCASTLE_GCP_REGION "$GCP_REGION" \
    SANDCASTLE_GCP_PREFIX "$GCP_PREFIX" \
    SANDCASTLE_GCP_URL "$1" \
    SANDCASTLE_GCP_MCP_URL "$1/mcp" \
    SANDCASTLE_GCP_REST_URL "$1/v1" \
    SANDCASTLE_GCP_HEALTH_URL "$1/v1/health" \
    SANDCASTLE_GCP_GITHUB_URL "$2" \
    SANDCASTLE_GCP_GITHUB_CREDENTIAL "$3" \
    SANDCASTLE_GCP_GITHUB_TOKEN "$4" \
    SANDCASTLE_GCP_TOKEN "$5" \
    SANDCASTLE_GCP_APPROVER "$APPROVER" \
    SANDCASTLE_GCP_APPROVER_GITHUB_TOKEN "$6" \
    SANDCASTLE_GCP_APPROVER_TOKEN "$7" \
    SANDCASTLE_GCP_CONVERGE_IDENTITY "$8" \
    SANDCASTLE_GCP_STORE_BUCKET "$9" \
    SANDCASTLE_GCP_APP_KEY_SECRET "${10}" \
    SANDCASTLE_GCP_ATTEMPT_TRUST "$(gcp_write_as "$8" "$9" trust/attempt)" \
    SANDCASTLE_GCP_ATTEMPT_CONFIG "$(gcp_write_as "$8" "$9" config/attempt)" \
    SANDCASTLE_GCP_ATTEMPT_APP_KEY "$(gcp_read_as "$8" "${10}")" \
    SANDCASTLE_GCP_ATTEMPT_STORE "$(gcp_write_as "$8" "$9" attempts/converge)"
}
