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

None yet.

## Ahead

1. **Skeleton** (in progress): Cargo workspace, CI with its time budget, local
   adapter, fake GitHub, `stack-up`/`stack-down`; one service and a trivial stack
   go from MCP `create_staging` to `ready` with a URL that answers.
2. Destroy, two services and TTL expiry: scenario 1 whole, store and state empty
   after destroy.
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
