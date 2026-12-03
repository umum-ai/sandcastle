# Roadmap

## Goal

Build sandcastle as described in [PRD.md](PRD.md): a self-hosted Rust service and
GitHub App that creates, updates and destroys throwaway stagings composed of
chosen refs of several repositories (build, OpenTofu apply, migrate, probe),
reachable as MCP, REST, CLI and GitHub comments, surviving crashes mid-deploy,
with a cloud-agnostic core (Google Cloud and a local adapter), trust and
approvals for infrastructure code, and Digger-style long-lived roots.

The whole product lives in one repository (`root`).

## Done

(none yet)

## Ahead

1. **Skeleton** (in progress): workspace, local adapter, fake GitHub,
   `stack-up`; one MCP call creates a one-service staging (resolve, build,
   apply, probe), `get`/`wait` report it, `destroy` removes it.
2. Durable commands: receipts, idempotency keys, journal seq, latest wins,
   parallel stagings, `list`.
3. Recovery: leases, reconciler, three starts per seq, fault injection at every
   boundary, automatic release of a dead apply's lock.
4. Builds and bundles: build index with claims, asset bundles as OCI artifacts,
   destroy from the recorded bundle, TTL expiry, release N destroys N-1's staging.
5. Failure reporting: migrations, probes with `contains`, `needs_attention`,
   events and the `logs` operation, failures over MCP with excerpts and links.
6. Trust and approvals: component digests, `awaiting_approval`, approve by
   comment/CLI only, `approve-config`, `validate`.
7. Authentication: OAuth 2.1 server (PKCE browser flow, token exchange), PRM and
   `WWW-Authenticate` on `/mcp`, `allow` re-checked on every call.
8. All surfaces: full REST, CLI with `login`, GitHub App comments edited in
   place, basis resolution and mirroring, bot/fork/edit refusal, webhook
   redelivery.
9. Skills over MCP (`use-sandcastle`, `adopt-sandcastle`) and `skills/`.
10. GCP adapter, `bootstrap/gcp`, example stack, GCP acceptance and contract
    tests. Open: the owner provides a GCP test project and credentials
    (`SANDCASTLE_GCP_TEST_PROJECT`) — ask when planning this milestone.
11. Long-lived infrastructure roots (§14).
12. Release: CI on GitHub (checks, release matrix, multi-arch image on ghcr),
    documentation complete, first `v*` release. Open: publishing rights to
    `umum-ai/sandcastle` and `ghcr.io/umum-ai` — ask when planning it.

## Owner's decisions

All product decisions are in [PRD.md](PRD.md) (decision-complete, §17).
