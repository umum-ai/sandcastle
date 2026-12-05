# Roadmap

## Goal

Sandcastle ([PRD](PRD.md)): a self-hosted Rust service and GitHub App that
creates, updates and destroys throwaway stagings composed of chosen refs of
several repositories — builds the images, applies the adopter's OpenTofu stack,
migrates, probes, and reports over MCP, REST, CLI and GitHub comments. It
survives crashes mid-deploy, runs stagings in parallel, trusts only approved
infrastructure code, has a cloud-agnostic core (Google Cloud first, a local
adapter for development and tests) and also replaces Digger for long-lived
infrastructure roots.

## Owner's decisions

- 2026-12-04: the agent choices reported with milestones 2 and 3 stand.
- 2026-12-04: masking secrets in logs and tool output is a nice-to-have, not
  required; plan it when it is cheap, not before the features of the goal.
- 2026-12-04: once a staging is destroyed, its logs and run history may be
  wiped. Keeping them (as now) is allowed too; nothing has to change for it.
- 2026-12-04: authentication of the links to full output is a matter of the
  deployed instance, not a mandatory function: if easy, an optional simple
  password check, disabled by default. Until then links stay capability URLs.
- 2026-12-04: the Google Cloud project `fixmate-r0` may be used for
  experiments and the paid contract tests through `gcloud`.

## Done

1. **Skeleton** (passed QA, 15/15). Cargo workspace (`core`, `github`, `iac`,
   `local`, `server`, the binary, an `xtask` CI runner), `scripts/ci.sh` with the
   time budget (warm run: 44 tests in 7 s), the GitHub workflow, a fake GitHub
   serving `demo/repos`, `stack-up`/`stack-down` keyed by `EPIC_ID`. MCP
   `create_staging` / `get_staging` / `wait_staging` with local bearer tokens;
   one service (`hello`) built with `buildx`, applied with `tofu` and the Docker
   provider, probed for its SHA. Learned:
   - in the skeleton, creating an existing name was refused and seq was always 1;
     milestone 2 continues a destroyed staging's journal at the next seq, and
     supersession of a live staging comes with milestone 4;
   - staging images run by tag, not digest (digests come with build keys,
     milestone 6);
   - published ports are reached as `host.docker.internal` by default;
     `SANDCASTLE_PUBLISH_HOST` overrides it where that does not resolve;
   - the HTTP client has no TLS yet: real GitHub and HTTPS probes need it
     (milestones 10 and 12);
   - QA's browser is headless Chromium (T3's built-in browser was blocked on
     the host); cold CI on a fresh GitHub runner is still unverified.

2. **Destroy, two services and TTL expiry** (passed QA, 18/18). Scenario 1
   whole on the stand: two services (`hello`, `web` wired to hello's URL) with
   distinct pinned SHAs; MCP `destroy_staging` and `list_stagings`; destroy
   runs `tofu destroy` from the stack SHA and inputs recorded before the apply,
   then checks that the state is empty and no labelled container remains, and
   names the remnants when not; a destroyed name is created again at the next
   seq; `serve` queues one automatic down per create at its TTL on the injected
   clock. Learned:
   - a failed staging shows empty `urls` even when its containers run, which
     makes it hard to inspect: milestone 3 keeps the URLs the apply gave;
   - a destroy repeated on a destroyed staging answers its handle; after
     destroy the URLs are cleared, composition and expiry stay visible;
   - the reviewers' note that the GitHub workflow bypasses `scripts/ci.sh` is
     stale: the workflow has run `./scripts/ci.sh` since `86467da`.

3. **Failures over MCP** (QA 16 of 17: did not pass; merged). Migration jobs
   the stack declares, run in order after the apply; the events log
   `events/<name>/<seq>` and MCP `get_staging_logs`; full output of every tool
   run kept and served read-only at `/logs/<name>/<seq>/<id>` as capability
   URLs; a failing build, apply, migration and probe (and a failed executor
   launch) each come back with step, message, an excerpt within 40 lines and
   4 KiB, and links; a failed staging keeps the URLs its apply gave. Left
   open: criterion 17, a staging expiring on its own on the stand, was never
   observed — the stand ran with the default 72 h TTL and 5 min interval; the
   acceptance tests of expiry pass. Learned:
   - a check that waits on a TTL needs the stand started with a short one
     (`SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s` for `stack-up`, which
     prints the values in effect; a running stand keeps its values): the
     task says so whenever QA must see expiry;
   - output links are `/logs/<name>/<seq>/<id>`, each migration job is its own
     timed step, a failed launch is a timed `start` step, a shortened probe
     excerpt keeps the start of the body.

## Ahead

4. Admission and concurrency, and live expiry on the stand (closes 3), in two
   parts. First: live expiry seen on a stand started with a short TTL by the
   `stack-up` entry of `t3.json`, update of a live staging with supersession
   (latest wins), parallel stagings and the staging limit. Then: receipts and
   request ids (idempotent retries) on create and destroy.
5. Crash recovery: leases with dead holders, the reconciler, three starts per
   seq, fault-injection points, automatic release of a dead execution's state
   lock.
6. Builds: build keys and index, claims, build only what changed, asset bundles
   through the local OCI registry.
7. Authentication: the OAuth 2.1 server (PKCE browser flow, token exchange),
   protected resource metadata, re-check against `allow`; the optional
   password on output links. Open: does the owner's "auth is optional" reach
   past the output links to the MCP/REST authentication of §11.2?
8. REST and the CLI (`login` included) over the same core operations.
9. Trust and approvals: component digests, `awaiting_approval`, `approve`,
   config from the control repository with `approve-config`, `validate`.
10. GitHub App: comments, mirroring, basis resolution, refusals (bot, edit,
    fork), the watermark against redelivered old commands, webhook redelivery.
11. MCP skills extension and the `use-sandcastle` / `adopt-sandcastle` skills.
12. Google Cloud adapter, `bootstrap/gcp` and the example stack; contract tests
    against the project `fixmate-r0`.
13. Long-lived infrastructure roots (§14).
14. Release pipeline (binaries, multi-arch image), documentation complete, the
    first `v*` release and scenario 6. Open: the owner's go-ahead for the tag.
