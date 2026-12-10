#!/usr/bin/env bash
# Starts a local sandcastle instance for EPIC_ID in the background: `serve` on
# the local adapter and a fake GitHub serving demo/repos, each on a free port,
# recorded in the instance's directory (serve's is its URL, settings.yaml's
# public_url: the issuer and audience of its tokens). Returns once the fake
# GitHub serves demo/hello, /v1/health answers and /mcp answers a call without
# a token with its 401 challenge, and the first config is approved (below),
# within 60s, and prints (stdout, one
# shell-quoted KEY=value per line, `eval`-able; logs go to stderr):
#   SANDCASTLE_EPIC_ID, SANDCASTLE_URL (the instance URL, the tokens'
#   audience), SANDCASTLE_MCP_URL, SANDCASTLE_REST_URL (REST's base,
#   $SANDCASTLE_URL/v1: demo/README.md shows a call of each route),
#   SANDCASTLE_HEALTH_URL,
#   SANDCASTLE_TOKEN (a Sandcastle token of demo-agent, got by exchange at
#   the start, once the first config is approved; it lasts an hour:
#   SANDCASTLE_EXCHANGE gives a fresh one; empty with SANDCASTLE_UNAPPROVED=1),
#   SANDCASTLE_GITHUB_TOKEN, SANDCASTLE_GITHUB_TOKEN_DENIED (the fake
#   GitHub's tokens of demo-agent, allowed, and demo-outsider, not allowed),
#   SANDCASTLE_EXCHANGE (the path of a script, run as copied with a GitHub
#   token: exchanges it at /oauth/token and prints the access_token alone;
#   on an OAuth error it prints no token and exits non-zero),
#   SANDCASTLE_AUTHORIZE_URL (in single quotes: the URL is what is between
#   them; the browser flow's ready authorization URL of
#   the pre-registered client demo-client: state demo-state, the S256
#   challenge of SANDCASTLE_CODE_VERIFIER; it ends on the fake GitHub's demo
#   page, $SANDCASTLE_GITHUB_URL/demo/callback, showing the code and the
#   state, or the error), SANDCASTLE_CODE_VERIFIER (that URL's PKCE
#   verifier, made once per stand),
#   SANDCASTLE_DOCUMENT_CLIENT (the client id of the document client: the
#   URL of its Client ID Metadata Document, served by the fake GitHub,
#   $SANDCASTLE_GITHUB_URL/clients/demo.json, named "Sandcastle demo
#   document client", its redirect URI the same demo page),
#   SANDCASTLE_DOCUMENT_AUTHORIZE_URL (in single quotes, as
#   SANDCASTLE_AUTHORIZE_URL: the same request for the document client),
#   SANDCASTLE_REDEEM (the path of a script, run as copied with a code and
#   the id of the client it was issued to, demo-client when left out, e.g.
#   "$SANDCASTLE_REDEEM" <code> "$SANDCASTLE_DOCUMENT_CLIENT": redeems it at
#   /oauth/token with that id, the demo page's redirect URI and the verifier
#   and prints two lines, access_token=<token> and refresh_token=<token>; on
#   an OAuth error it prints no token, says the error's code, e.g.
#   invalid_grant, on stderr and exits non-zero),
#   SANDCASTLE_REFRESH (the path of a script, run as copied with a refresh
#   token and its client's id, demo-client when left out: refreshes at
#   /oauth/token and prints the new pair as SANDCASTLE_REDEEM does, and
#   fails as it does),
#   SANDCASTLE_GITHUB_URL, SANDCASTLE_DATA_DIR,
#   SANDCASTLE_TTL, SANDCASTLE_EXPIRY_INTERVAL, SANDCASTLE_STAGINGS,
#   SANDCASTLE_RECONCILE (the path of a script: one reconciler pass of this
#   instance's binary against its settings.yaml, with the PATH serve has and the
#   variables that choose docker's daemon and buildx's builder; it runs as
#   copied, from any directory and shell, and as `"$SANDCASTLE_RECONCILE"` or
#   `eval "$SANDCASTLE_RECONCILE"`: a path that needs no quoting, a link
#   under TMPDIR where the stand's directory would need it),
#   SANDCASTLE_GITHUB_STOP, SANDCASTLE_GITHUB_START (paths of scripts, run as
#   copied: stop the fake GitHub alone, and start it again on the same address
#   serving the same refs; serve, the data and the running stagings stay),
#   SANDCASTLE_REGISTRY (host:port of the stand's OCI registry, plain HTTP,
#   no authentication; settings.yaml's cloud.local.registry),
#   SANDCASTLE_REGISTRY_CONTAINER (its container: `docker stop` it to make the
#   registry fail; stack-up starts it again on its address, holding the
#   registry gate <container>-gate, and leaves it to a reclamation of the
#   registry's stored bytes that holds the gate, which starts it itself),
#   SANDCASTLE_REGISTRY_GET (the path of a script, run as copied with the full
#   reference an event names, <registry>/<repository>@sha256:<digest>: prints
#   the artifact's manifest and succeeds when the registry has it),
#   SANDCASTLE_REGISTRY_BLOB (the path of a script, run as copied with a blob
#   or manifest digest, sha256:<hex>: reads the registry's volume read-only
#   and prints `<digest> stored <bytes>` and succeeds when its storage holds
#   that digest's data, `<digest> not stored` and exits 1 when its data file
#   is confirmed missing, and exits 3 when the storage could not be read),
#   SANDCASTLE_BIN (the stand's binary, which serve runs: the CLI too),
#   SANDCASTLE_CLI (the path of a script, run as copied with a command of
#   the CLI, e.g. "$SANDCASTLE_CLI" list: runs SANDCASTLE_BIN with
#   SANDCASTLE_URL the stand's and SANDCASTLE_TOKEN_DIR the stand's
#   throwaway token directory, each unless the caller exports another;
#   SANDCASTLE_TOKEN, when exported, overrides the stored token, so unset
#   it to use what login stored: demo/README.md walks each command),
#   SANDCASTLE_CLI_TOKENS (that token directory, under SANDCASTLE_DATA_DIR,
#   empty until a login; it goes with the stand),
#   SANDCASTLE_LOGIN (the path of a script, run as copied: logs
#   SANDCASTLE_CLI in as demo-agent by exchange of demo-agent's GitHub
#   token, SANDCASTLE_GITHUB_TOKEN, into SANDCASTLE_CLI_TOKENS). Acting as
#   demo-agent over the CLI:
#     "$SANDCASTLE_LOGIN"
#     "$SANDCASTLE_CLI" list
#   SANDCASTLE_APPROVER (demo-approver: the stand's human approver, in allow
#   and the one login of SANDCASTLE_APPROVERS in serve's environment, which
#   stack-up sets at every start of serve; demo-agent is no approver),
#   SANDCASTLE_APPROVER_TOKEN (a Sandcastle token of demo-approver, got as
#   SANDCASTLE_TOKEN is, beside it: for MCP and REST calls as the approver),
#   SANDCASTLE_APPROVER_GITHUB_TOKEN (the fake GitHub's token of
#   demo-approver),
#   SANDCASTLE_APPROVER_CLI (the path of a script, run as copied with a
#   command of the CLI: SANDCASTLE_BIN as demo-approver, whatever the caller
#   exports: the stand's URL, the approver's own token directory and
#   SANDCASTLE_TOKEN unset, so SANDCASTLE_CLI and demo-agent's token stay
#   as they are), SANDCASTLE_APPROVER_CLI_TOKENS (that directory),
#   SANDCASTLE_APPROVER_LOGIN (the path of a script, run as copied: logs
#   SANDCASTLE_APPROVER_CLI in by exchange of the approver's GitHub token).
#   Approving what a staging waits on, its id as the result block's
#   approval.id shows it:
#     "$SANDCASTLE_APPROVER_LOGIN"
#     "$SANDCASTLE_APPROVER_CLI" approve <id>
#   SANDCASTLE_STACK_CHANGE (the path of a script, run as copied, with
#   [<owner>/<repo>] [<ref>] in either order: a repository, the argument with
#   a /, demo/infra by default, and a ref, stack-comment by default for
#   demo/infra and required for any other repository: makes it that
#   repository's default branch in the fake GitHub, keeping the other
#   repositories' lines, so the next create or update resolves it to it. For
#   demo/infra, stack-comment's stack is main's with one comment more, a
#   change of content that does not change what tofu does; module-change
#   changes only the module the stack calls (modules/notice), outside-change
#   only a file outside the stack's closure, remote-module and
#   escaping-module call a module the stack's trust refuses, read-outside
#   reads a file outside the closure; remote-pinned and remote-pin-change
#   call the remote module banner of demo/modules pinned to a commit (its
#   text on the page at urls.notice), remote-unlisted, remote-registry and
#   remote-other-host a remote source the trust refuses. demo/modules (in the
#   config's repos) has main and banner-change (its text changed: "a commit
#   pushed to the branch", once it is the default branch). A ref with a file
#   .base is that ref's tree plus its own files. For demo/web, whose deploy/ is the
#   module of the service web (a component of its own, called by the stack as
#   ../svc/web, its page at urls.web_module): main, feature (only code
#   changed: no approval), broken (its probe fails), module-change (only the
#   module's text: an approval of that component alone), escaping-module and
#   remote-module (failed at trust). `main` switches back, e.g.
#   "$SANDCASTLE_STACK_CHANGE" demo/web main; it holds through restarts of
#   the fake GitHub; demo/README.md walks them)
#   SANDCASTLE_CONFIG_CHANGE (the path of a script, run as copied, with one
#   of main, no-agent, no-approver, low-stagings, missing-repo, tofu-older,
#   tofu-missing, tofu-tampered, terraform, terraform-missing,
#   terraform-tampered, kubectl, latest, main by
#   default: makes that branch of the control repository demo/control, its
#   file sandcastle.yaml, the default one, so the next reconciler pass reads
#   that config; see below)
#   SANDCASTLE_IAC_SOURCE (the path of a script, run as copied, with one of
#   official, tampered, silent or an http(s) URL: points settings.yaml's
#   iac_releases and terraform_releases, where executions download an IaC
#   binary other than the shipped tofu, at OpenTofu's GitHub releases and
#   HashiCorp's, the fake GitHub's tampered source (archives that do not
#   match the checksums it publishes), its silent one (never answers) or
#   that URL, for both; the next execution reads it, with no restart; see
#   below)
#   SANDCASTLE_READER (demo-reader: in allow, without write access to the
#   demo repository of the issues, so its commands by comment are refused),
#   SANDCASTLE_READER_GITHUB_TOKEN (its fake GitHub token),
#   SANDCASTLE_BOT (sandcastle-stand[bot]: Sandcastle's bot account, type
#   Bot, the author of what serve and sandcastle reconcile write to the fake
#   GitHub as the App: with installation tokens each mints with the App's
#   JWT, signed by the key of
#   $SANDCASTLE_DATA_DIR/data/github-app-key (its id in github-app-id); the
#   fake GitHub's tokens live 8 minutes, and $SANDCASTLE_GITHUB_URL/_stand/tokens
#   shows each token's id, issue and expiry times, the requests made with
#   it and those refused, and the API requests that came with no token),
#   SANDCASTLE_WEBHOOK_URL (serve's GitHub webhook endpoint,
#   $SANDCASTLE_URL/github/webhook: the fake GitHub delivers there each
#   comment created or edited as an issue_comment event, created or edited,
#   signed with X-Hub-Signature-256 by the secret of
#   $SANDCASTLE_DATA_DIR/data/github-webhook-secret, which serve and the
#   fake GitHub read at their start; serve refuses a delivery without that
#   signature with 401; one delivered while serve is down fails, and the
#   next reconciler pass, serve's at its start included, redelivers it),
#   SANDCASTLE_ISSUE_PAGE, SANDCASTLE_OTHER_ISSUE_PAGE (the pages of the two
#   demo issues, demo/hello#1 and demo/hello#2,
#   $SANDCASTLE_GITHUB_URL/demo/hello/issues/<number>: their comments, and a
#   form posting one as the demo account chosen), SANDCASTLE_PR_PAGE (the
#   same for the pull request demo/hello#3, head pr-greeting,
#   $SANDCASTLE_GITHUB_URL/demo/hello/pull/3; #4 to #6 and #9 to #11 have theirs at
#   their numbers),
#   SANDCASTLE_COMMENT (the path of a script, run as copied with an account
#   (demo-agent, demo-outsider, demo-approver, demo-reader or
#   demo-bot[bot], another App's bot), an issue or pull request number (1 to 11)
#   of demo/hello, or <owner>/<repo>#<number>, and a body: posts that comment
#   on the issue or PR through the fake GitHub's API and prints its JSON,
#   its id among it; with edit and a comment id in place of the number,
#   replaces the body of that comment, its author's only), e.g.
#     "$SANDCASTLE_COMMENT" demo-agent 1 'sandcastle list'
#     "$SANDCASTLE_COMMENT" demo-agent edit <comment-id> 'sandcastle status'
#   SANDCASTLE_POST_COMMENT (that script's first example, its path written
#   out, to copy as it is: posts 'sandcastle list' as demo-agent on
#   demo/hello#1),
#   SANDCASTLE_APPROVE (the approver's step, the exact command to copy, its
#   <id> the result block's approval.id: SANDCASTLE_APPROVER_CLI's path,
#   then approve <id>; every start says it on stderr too, after the CLIs).
#   On a fresh stand the first create waits on one approval id listing two
#   components: the stack (demo/infra, stack) then web's module (demo/web,
#   deploy); a pending approval waits within the stand's TTL.
#   SANDCASTLE_CREATE_APP (the command, to copy or eval, that creates a GitHub
#   App of this instance on the fake GitHub, beside the stand's own: the CLI's
#   create-app, its files going to created-app of the stand's directory),
#   SANDCASTLE_ROOTS_NETWORK_PAGE, SANDCASTLE_ROOTS_BOTH_PAGE (the pages on
#   the fake GitHub of the roots example's pull requests, which every start
#   opens once the config is approved, as demo-agent, and finds by their head
#   branches, whatever their numbers: the first changes the root network
#   alone, the second network and app, which follows it;
#   stack-lib/roots.sh, demo/roots.md), SANDCASTLE_ROOTS_NETWORK_APPROVE,
#   SANDCASTLE_ROOTS_BOTH_APPROVE (the approver's command approving each
#   one's roots: SANDCASTLE_APPROVER_CLI's path, then approve <id>, the id
#   its roots reply shows, read again at every start),
#   SANDCASTLE_ROOTS_NETWORK_APPLY, SANDCASTLE_ROOTS_BOTH_APPLY (the same
#   CLI's apply <plan-set-id>) and SANDCASTLE_ROOTS_NETWORK_APPLY_COMMENT,
#   SANDCASTLE_ROOTS_BOTH_APPLY_COMMENT (the comment sandcastle apply
#   <plan-set-id>): the plan set is the one the PR's reply offers, read again
#   at every start; before the PR is approved and planned none exists, and
#   both print the literal <plan-set-id> beside a note, a comment line, that
#   the id is taken from the reply once its plan is shown; none of these
#   lines with SANDCASTLE_UNAPPROVED=1, which opens no PR and waits for no reply:
#   the first start after the config's approval opens them, and pushes to
#   one an earlier start opened before it, whose delivery selected nothing),
#   SANDCASTLE_ROOTS_NETWORK_PUSH, SANDCASTLE_ROOTS_BOTH_PUSH (a curl that
#   pushes a commit to that PR: a new head voids its id; the next start
#   prints the new one), SANDCASTLE_ROOTS_NETWORK_HAND_MERGE,
#   SANDCASTLE_ROOTS_BOTH_HAND_MERGE (a curl that squashes that PR onto main
#   as someone on GitHub would, its roots applied or not; none once merged),
#   SANDCASTLE_ROOTS_NETWORK_STATUS,
#   SANDCASTLE_ROOTS_BOTH_STATUS (the approver's command reading that PR's
#   roots: SANDCASTLE_APPROVER_CLI's path, then roots demo/platform#N),
#   SANDCASTLE_ROOTS_NETWORK_MOVE_BASE, SANDCASTLE_ROOTS_BOTH_MOVE_BASE and
#   SANDCASTLE_ROOTS_NETWORK_MOVE_BASE_TO_HEAD,
#   SANDCASTLE_ROOTS_BOTH_MOVE_BASE_TO_HEAD (the stand's script base-move,
#   then commit, or head N: it arms a move of demo/platform's main by
#   someone else, to a new commit or to that PR's head, which the fake
#   GitHub makes when Sandcastle's next advance of main arrives, so its
#   roots read applied_unmerged); a PR Sandcastle merged gets its PAGE and
#   STATUS alone. For the repository: SANDCASTLE_ROOTS_UNLOCK_NETWORK,
#   SANDCASTLE_ROOTS_UNLOCK_APP (the approver's CLI unlocking that root) and
#   each one's _COMMENT (the same as a comment on a PR of the repository),
#   _POST_COMMENT and _POST_COMMENT_OUTSIDER (SANDCASTLE_COMMENT's path
#   posting that comment on the second PR as demo-approver, and as
#   demo-outsider: outside allow, may write to the repository, no approver),
#   SANDCASTLE_ROOTS_SLOW_APPLY (the script roots-slow: the next apply that
#   changes a root takes 5 minutes, long enough to interrupt; a note says it
#   is armed before the apply),
#   SANDCASTLE_ROOTS_INTERRUPT (the script roots-interrupt: kills the
#   stand's apply run and its tofu), SANDCASTLE_ROOTS_DRIFT_NETWORK,
#   SANDCASTLE_ROOTS_DRIFT_APP (the script roots-drift: changes that root
#   outside Sandcastle; a note says it makes an earlier plan set stale),
#   SANDCASTLE_ROOTS_DRIFT_PLAN (the approver's CLI
#   running the drift plan now) and SANDCASTLE_ROOTS_DRIFT_OUTPUT (the same
#   CLI's drift-plan <run> <root>, reading that root's output in a run).
#   Each root's state file is in
#   $SANDCASTLE_DATA_DIR/roots-state, outside the data directory; stack-down
#   removes it.
# The stand's shared state (the config's read_state): every fresh start
# writes $SANDCASTLE_DATA_DIR/shared-state/terraform.tfstate, outside the
# data directory serve's settings name (data/), a state of format version 4
# whose one output, greeting, is "hello from the shared state of
# <EPIC_ID>"; the file (0444) and its directory (0555) are read-only by
# mode. settings.yaml lists it as cloud.local.read_state, the stand's config
# as read_state, and the demo stack shows its greeting on the site's page
# shared.html. stack-down removes it, and no other shared state.
# A component's diff_url, <SANDCASTLE_GITHUB_URL>/<owner>/<repo>/compare/<default>...<sha>,
# answers with GitHub's compare page: each file the commit changes against
# the repository's default branch with its diff, or "There isn't anything
# to compare" for the default branch's head.
# The byte count of the registry's blob data (all repositories' blobs and
# manifests, stored once each), read from its volume:
#   "$SANDCASTLE_DATA_DIR/bin/tools" docker run --rm \
#     --volumes-from "$SANDCASTLE_REGISTRY_CONTAINER:ro" --entrypoint du \
#     registry:3.0.0 -sb /var/lib/registry/docker/registry/v2/blobs
# settings.yaml allows plain http client ids (allow_http_client_ids), for the
# fake GitHub's documents. Beside the document client's, the fake GitHub
# serves one wrong document per refusal, each refused at /authorize with
# Sandcastle's error page and no redirect when given as client_id (with the
# same redirect URI, state and challenge as SANDCASTLE_DOCUMENT_AUTHORIZE_URL):
#   $SANDCASTLE_GITHUB_URL/clients/wrong-client-id.json   (another client_id)
#   $SANDCASTLE_GITHUB_URL/clients/unlisted-redirect.json (the demo page not listed)
#   $SANDCASTLE_GITHUB_URL/clients/not-json.json          (not JSON)
#   $SANDCASTLE_GITHUB_URL/clients/too-large.json         (valid, over 64 KiB)
#   $SANDCASTLE_GITHUB_URL/clients/with-secret.json       (a client_secret)
#   $SANDCASTLE_GITHUB_URL/clients/secret-auth.json       (auth method client_secret_basic)
# and http://127.0.0.1:1/clients/demo.json is a document URL that cannot be
# reached (nothing listens there).
# settings.yaml pre-registers a second client, demo-other-client, with the
# same redirect URI: only to check that a code is bound to its client (a code
# of demo-client presented with client_id=demo-other-client is refused).
# The fake GitHub's user authorization page offers demo-agent (allowed),
# demo-outsider (not), demo-approver (allowed, the approver) and
# demo-reader (allowed, no write access to demo/hello), and a cancel.
# The config is the control repository's (demo/control, its file
# sandcastle.yaml), which the fake GitHub serves from the stand's directory
# (control/); SANDCASTLE_CONFIG_CHANGE switches it among the stand's (main)
# and its variants: no-agent (demo-agent out of allow), no-approver (the
# approver out of allow), low-stagings (limits.stagings 1), missing-repo
# (demo/site out of repos), tofu-older (tofu 1.12.13, downloaded),
# tofu-missing (tofu 0.0.1, never released), tofu-tampered (tofu 1.11.14,
# for the tampered source), terraform (Terraform 1.17.3, downloaded),
# terraform-missing (Terraform 0.0.1, never released), terraform-tampered
# (Terraform 1.17.2, for the tampered source), kubectl and latest (problems:
# never approved), e.g.
#   "$SANDCASTLE_CONFIG_CHANGE" no-agent
#   "$SANDCASTLE_CONFIG_CHANGE"            # back to the stand's
#   "$SANDCASTLE_IAC_SOURCE" tampered       # then official, the default
# Only an approved config is in effect, and serve starts with none: on a
# fresh stand, once serve answers, stack-up approves the first config as an
# approver does on any instance, through the CLI: SANDCASTLE_APPROVER_CLI's
# login by exchange of the approver's GitHub token, `config` until the
# control repository's config shows as pending (serve's reconciler pass at
# its start reads it; within the 60s), then `approve-config <id>`; only then
# does it exchange demo-agent's token. A switched config shows as pending
# after the next pass (every SANDCASTLE_EXPIRY_INTERVAL, or
# SANDCASTLE_RECONCILE at once) and applies once approved:
#   "$SANDCASTLE_APPROVER_CLI" config                # current and pending, with its id
#   "$SANDCASTLE_APPROVER_CLI" approve-config <id>
# A later stack-up of a live stand, and a restart of serve, approve nothing:
# serve keeps the approved config (in the Store) whatever the head holds.
# SANDCASTLE_UNAPPROVED=1 starts a fresh stand with nothing approved: it
# skips that approval and prints SANDCASTLE_TOKEN empty (demo-agent's
# exchange is refused until an approved config allows it; then
# "$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN" gives one); every staging
# operation is refused no_config until the approver approves, e.g.
#   EPIC_ID=… SANDCASTLE_UNAPPROVED=1 ./scripts/stack-up.sh
# Restarting serve alone (the data, the approved config and the running
# stagings stay): kill serve, then run stack-up again, which starts it on the
# same address:
#   kill "$(cut -d' ' -f1 "$SANDCASTLE_DATA_DIR/serve.id")"
#   EPIC_ID="$SANDCASTLE_EPIC_ID" ./scripts/stack-up.sh
# The GitHub App's client secret is a file of serve's secret area, beside the
# signing key and outside the Store:
# $SANDCASTLE_DATA_DIR/data/github-app-client-secret (to search for, not a
# leak itself; settings.yaml names only the App's client id). Where to search
# for a leaked GitHub user token (prefix ghu_), upstream code (prefix
# fakecode_), a Sandcastle code or refresh token seen in the walk (grep -F
# for its value; the Store keeps a refresh token only as the SHA-256 in the
# name of its record under refresh/) or that secret: serve's log ($SANDCASTLE_DATA_DIR/logs/serve.log),
# the Store ($SANDCASTLE_DATA_DIR/data/store) and stack-up's output, e.g.
#   grep -rE 'ghu_|fakecode_' "$SANDCASTLE_DATA_DIR/logs/serve.log" "$SANDCASTLE_DATA_DIR/data/store"
#   grep -rF -f "$SANDCASTLE_DATA_DIR/data/github-app-client-secret" "$SANDCASTLE_DATA_DIR/logs/serve.log" "$SANDCASTLE_DATA_DIR/data/store"
# The optional password on links to full output (/logs/...) is another file
# of that secret area, $SANDCASTLE_DATA_DIR/data/link-password, absent on a
# fresh stand (links open without one). serve reads it at its start, and
# does not start when others than its owner may read it or it is empty.
# Setting it, then unsetting it, each followed by the restart of serve
# above (links in results do not change):
#   (umask 077 && printf %s 'a-test-password' >"$SANDCASTLE_DATA_DIR/data/link-password")
#   rm "$SANDCASTLE_DATA_DIR/data/link-password"
# Where to search for a leak of it, or of the Basic credential sent with it
# (its base64 form, e.g. printf 'any:%s' "$(cat …/link-password)" | base64):
# serve's log, settings.yaml, the Store and serve's environment, e.g.
#   grep -rF -f "$SANDCASTLE_DATA_DIR/data/link-password" "$SANDCASTLE_DATA_DIR/logs/serve.log" "$SANDCASTLE_DATA_DIR/settings.yaml" "$SANDCASTLE_DATA_DIR/data/store"
#   tr '\0' '\n' </proc/"$(cut -d' ' -f1 "$SANDCASTLE_DATA_DIR/serve.id")"/environ | grep -F -f "$SANDCASTLE_DATA_DIR/data/link-password"
# SANDCASTLE_PUBLISH_HOST overrides the host name in staging URLs (not the
# registry's: that is where its loopback-published port answers here), and
# where web's build fetches the stand's package (stack-lib/package.sh;
# docker's bridge gateway when it names this machine's loopback);
# SANDCASTLE_TTL and SANDCASTLE_EXPIRY_INTERVAL set limits.ttl and
# limits.expiry_interval (durations such as 2m, 30s; unset: 72h and 5m);
# SANDCASTLE_STAGINGS sets limits.stagings (a positive number; unset: 6).
# The `stack-up` entry of t3.json runs it with 3 stagings and the product's
# TTL and expiry interval (decision 21), and the Google Cloud stand with
# SANDCASTLE_GCP_STAGINGS=10 (stack-lib/gcp.sh).
# The registry's content is on a volume: it lives as long as the stand, through
# restarts of serve and of the registry's container. serve's log
# (logs/serve.log under SANDCASTLE_DATA_DIR) is appended to, never overwritten.
# Running it again for a live instance prints the same values, the token too,
# which may have expired (whether the stand lives is judged without it, see
# `ready` in stack-lib/http.sh; starting the
# registry's container again when it was stopped and no reclamation holds
# the registry gate; while one does, it returns without failing and leaves
# the registry to it); a stand it would remove and start anew (neither serve
# nor the fake GitHub answers) is removed only holding the registry gate, and
# left as it is, failing, while another holds it; when only its
# serve died, it starts serve again on the same address with the same config,
# signing key and tool environment (the saved bin/run's), keeping the data, the fake
# GitHub and the running executions; when only the fake GitHub is gone (as
# SANDCASTLE_GITHUB_STOP leaves it), it starts that one again the same way.
set -euo pipefail
umask 077 # the tokens are in stack.env, the signing key in data/
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
# With SANDCASTLE_GCP_TEST_PROJECT set (t3.json's entry sets fixmate-r0), the
# Google Cloud stand of the same EPIC_ID starts after the local one, which
# starts as without it. Both stands' logs go to GCP_DIR/stack-up.log (its
# last 40 lines to stderr on a failure, which fails stack-up), their full
# lines to the local stack.env and GCP_DIR/gcp.env, and stdout is one
# bounded block (gcp_block): what QA needs of both, and those two paths,
# the spend, the sizes and the image's build among gcp.env's lines. Before
# either starts, it says the project's spend against the limit on stderr
# and, when the spend is unknown or has reached SANDCASTLE_GCP_SPEND_LIMIT,
# exits 75 and starts nothing (stack-lib/gcp-spend.sh); it exits 75 too when
# the push that asks for that stand's image is refused (BLOCKED of
# stack-lib.sh).
if [[ -n "${SANDCASTLE_GCP_TEST_PROJECT:-}" ]]; then
  source "$ROOT/scripts/stack-lib/gcp.sh"
  gcp_check
  gcp_stack_up "$ROOT/scripts/gcp-up.sh" env -u SANDCASTLE_GCP_TEST_PROJECT "$ROOT/scripts/stack-up.sh" || exit
  gcp_block "$STACK_DIR/stack.env" "$GCP_DIR/gcp.env"
  exit 0
fi
check_limits
anchor_tools # the caller's relative paths, before the cd
cd "$ROOT"
# Children (converge, tofu, buildx) run outside the repository, where mise's
# shims find no version: hand them the real tool paths and tool settings, each absolute, so that
# serve finds them as the printed reconcile command does (stack_env).
if command -v mise >/dev/null; then eval "$(mise env -s bash)"; fi
anchor_tools

if [[ -f "$STACK_DIR/stack.env" ]]; then
  source "$STACK_DIR/stack.env"
  deadline=$((SECONDS + 10))
  plan="$(stand_plan)"
  if [[ "$plan" != rebuild ]]; then
    gated=0
    registry_up "${SANDCASTLE_REGISTRY##*:}" >/dev/null || {
      (($? == 3)) || fail "the registry of $EPIC_ID did not start"
      gated=1 # a reclamation holds the registry and starts it itself
    }
    [[ "$plan" == print ]] || restore
    deadline=$((SECONDS + 60))
    until ((gated)) || http_ok "$SANDCASTLE_REGISTRY" "" get /v2/; do
      if registry_gate_held; then
        echo "stack-up: a reclamation holds the registry of $EPIC_ID; it starts it again itself" >&2
        break
      fi
      ((SECONDS < deadline)) || fail "the registry $SANDCASTLE_REGISTRY did not answer in 60s"
      pause
    done
    cli_lines
    deadline=$((SECONDS + 60))
    roots_env "$SANDCASTLE_GITHUB_URL" ||
      echo "stack-up: the roots example's lines of $EPIC_ID are those of an earlier start" >&2
    cat "$STACK_DIR/stack.env"
    exit 0
  fi
  echo "stack-up: $EPIC_ID left over and not answering; removing it first" >&2
fi
if [[ -d "$STACK_DIR" ]]; then teardown || exit 1; fi

for tool in cargo docker tofu buildx; do
  command -v "$tool" >/dev/null || { echo "stack-up: $tool is not on PATH" >&2; exit 1; }
done
docker info >/dev/null 2>&1 || { echo "stack-up: Docker is not reachable" >&2; exit 1; }

cargo build --locked -p sandcastle >&2
mkdir -p "$STACK_DIR"/{bin,logs,data}
cp target/debug/sandcastle "$BIN"
stack_scripts # bin/tools first: the registry is handled through it
# Where the daemon's published ports answer: on this machine, unless it runs
# beside the daemon (in a container, or Docker Desktop/OrbStack's VM).
PUBLISH_HOST="${SANDCASTLE_PUBLISH_HOST:-}"
if [[ -z "$PUBLISH_HOST" ]]; then
  if getent hosts host.docker.internal >/dev/null 2>&1; then PUBLISH_HOST=host.docker.internal; else PUBLISH_HOST=localhost; fi
fi

deadline=$((SECONDS + 60))
TEARDOWN=1 # a failed start removes what it started
app_secret || fail "could not make the GitHub App's client secret"
app_key || fail "could not make the GitHub App's key"
demo_secret || fail "could not make the stand's env secret"
shared_state_up || fail "could not make the stand's shared state"
PACKAGE_URL="$(package_up "$PUBLISH_HOST")" || fail "the package server of $EPIC_ID did not start"
control_repo "$PUBLISH_HOST" "$PACKAGE_URL" || fail "could not write the control repository of $EPIC_ID"
platform_repo || fail "could not write the roots example's repository of $EPIC_ID"
# serve's port first: the fake GitHub delivers webhooks to it
SERVE_PORT="$(free_port)" || fail "found no free port for serve"
GITHUB_PORT="$(github_launch 127.0.0.1:0 "$SERVE_PORT")"
GITHUB_URL="http://127.0.0.1:$GITHUB_PORT"
REGISTRY_PORT="$(registry_up)" || fail "the registry of $EPIC_ID did not start"
until REGISTRY="$(registry_address "$REGISTRY_PORT")"; do
  ((SECONDS < deadline)) || fail "the registry of $EPIC_ID did not answer on port $REGISTRY_PORT in 60s"
  pause
done

SERVE_PORT="$(serve_fresh "$GITHUB_URL" "$REGISTRY" "$SERVE_PORT")"
fresh_env "$SERVE_PORT" "$GITHUB_URL" "$REGISTRY" >"$STACK_DIR/stack.env"
deadline=$((SECONDS + 60))
roots_env "$GITHUB_URL" || fail "the roots example's pull requests of $EPIC_ID got no roots reply"
cat "$STACK_DIR/stack.env"
