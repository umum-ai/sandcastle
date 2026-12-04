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

None yet.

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

## Ahead

3. Failures over MCP: migrations, the events log and `get_staging_logs`; a failing
   build, apply, migration and probe come back with step, excerpt and links.
4. Admission and concurrency: receipts, idempotency keys, seq and watermark,
   supersession, parallel stagings and limits.
5. Crash recovery: leases, the reconciler, three starts per seq, fault-injection
   points, automatic release of a dead execution's state lock.
6. Builds: build keys and index, claims, build only what changed, asset bundles
   through the local OCI registry.
7. Authentication: the OAuth 2.1 server (PKCE browser flow, token exchange),
   protected resource metadata, re-check against `allow`.
8. REST and the CLI (`login` included) over the same core operations.
9. Trust and approvals: component digests, `awaiting_approval`, `approve`,
   config from the control repository with `approve-config`, `validate`.
10. GitHub App: comments, mirroring, basis resolution, refusals (bot, edit,
    fork), webhook redelivery.
11. MCP skills extension and the `use-sandcastle` / `adopt-sandcastle` skills.
12. Google Cloud adapter, `bootstrap/gcp` and the example stack. Open: a GCP
    project for the paid contract tests (`SANDCASTLE_GCP_TEST_PROJECT`).
13. Long-lived infrastructure roots (§14).
14. Release pipeline (binaries, multi-arch image), documentation complete, the
    first `v*` release and scenario 6. Open: the owner's go-ahead for the tag.
