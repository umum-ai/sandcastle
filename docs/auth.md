# Authentication

How a caller of MCP and REST gets and uses Sandcastle's own access tokens (PRD
§11.2): the token exchange, the browser flow and its clients, codes, refresh
tokens, the signing key, and the link password of the links to full output.

## Access tokens

Callers of `/mcp` and of REST under `/v1` authenticate with Sandcastle's own
access tokens only (PRD §11.2): signed JWTs of one hour on the injected clock,
whose issuer and audience are the instance's public URL (`public_url` of the
instance settings). A caller gets one in one of two ways, each issuing only
to an account in the current config's `allow` or an approver
([below](#approvers-and-allow)).

## Token exchange

Headless: by exchanging a GitHub token at `POST /oauth/token` (RFC 8693 token
exchange): the instance asks the configured GitHub which account the token
names; the GitHub token serves only that question and is never stored, logged
or echoed.

## The browser flow

In a browser: by the OAuth 2.1 authorization code flow with PKCE (S256 only)
of a public client, identified by a Client ID Metadata Document or
pre-registered.

## Clients

A client id that starts with `https://` or `http://` is the URL of the
client's document (even where `clients` lists the same string); `http://` only
where the instance settings' `allow_http_client_ids` is true. Sandcastle fetches it at
`/authorize` through the `Documents` port (its adapter follows no redirect and
stops reading past 64 KiB) within 5 s on the injected clock, body included,
and uses it only when it is JSON, its `client_id` is the URL exactly, its
`redirect_uris` hold the requested redirect URI exactly, and it is a public
client (no `client_secret`, and `token_endpoint_auth_method` `none`). The
CLI's client id, `sandcastle-cli`, is built into every instance
([below](#the-built-in-client-sandcastle-cli): its loopback callback on any
port). Any other client id, one with a colon such as `urn:…` included, is
looked up in the instance settings' `clients` (id, name, exact redirect URIs); one not
there is unknown. A document is fetched at every `/authorize`, uncached.

### The built-in client `sandcastle-cli`

Every instance knows `sandcastle-cli` with nothing in its settings (it wins over
a `clients` entry of the same id). At `/authorize` it takes only
`http://127.0.0.1:<port>/callback` or `http://[::1]:<port>/callback`, any port
(decimal, no leading zero; RFC 8252 §7.3, §8.4), and refuses with the error
page any other path, host, scheme, an added query or fragment. Its consent
page names it "Sandcastle CLI". The redeem keeps its rule (the exact redirect
URI of the authorization, port included), and its refresh tokens rotate as any
client's.

## Authorization and consent

`GET /authorize` shows Sandcastle's own error page, never a redirect, for an
unknown client, an unregistered redirect URI, a scheme not allowed, a document
that cannot be fetched in time or fails a check; other errors of the request
go to the redirect URI as OAuth errors with the client's `state`; a valid
request gets Sandcastle's consent page (the client's name, the host of a
document client's URL beside it, a document's `client_name` or else its URL,
and the redirect URI's host; framing refused), bound to the browser by an
`HttpOnly`, `SameSite=Lax` cookie (`Secure` with an `https` URL). Approval
sends the browser to the GitHub App's user authorization (`github.web`,
`github.client_id`) with a PKCE and a state of Sandcastle's own; the callback
`/oauth/callback` exchanges GitHub's code with the App's client secret (a
secret of the adapter's secret area, never in the instance settings, the
config or `serve`'s environment), asks GitHub's `/user` for the account and drops every GitHub
code and token. An account in `allow` or an approver goes back to the client
with a single-use code of five minutes on the injected clock, bound to the
client, redirect URI, challenge and account; a decline (at Sandcastle or at
GitHub) or any other account gets `access_denied`, a GitHub failure
`temporarily_unavailable`, never a code.

## Codes

Pending authorizations (ten minutes, used once by the consent and once by the
callback) and codes live in `serve`'s memory: a restart loses them. `POST
/oauth/token` with `grant_type=authorization_code` redeems a code on its first
presentation, whatever its outcome (so concurrent ones give one token), and
answers `invalid_grant` for any mismatch, a verifier that is wrong or not of
RFC 7636's form, an expired or used code. Pending authorizations, codes and
refresh tokens of a document client are bound to its URL as their client id. A
redeemed code gives an access token and a refresh token (a token exchange
gives none).

## Refresh tokens

`grant_type=refresh_token` with the same `client_id` uses the presented
refresh token up and returns a new access token of one hour and a new refresh
token; a refresh token lives 30 days from its own issue on the injected clock.
Refresh tokens are kept in the Store (`refresh/<SHA-256 of the token>`,
base64url; the record holds the client, the account and the expiry, never the
token), so they outlive a restart of `serve`; using one up is the delete of
its record conditional on the generation read, so of two presentations at once
one wins. `invalid_grant` answers a refresh token that is unknown, expired or
used, presented by another client, or whose account is neither in `allow` nor
an approver at the refresh; a refused presentation does not use the token up
(once its account is back in `allow`, or its own client presents it, it works), and an expired
record is dropped when presented. There is no revocation of a refresh token
family, and no absolute session lifetime.

## Audience, `allow` and the challenge

`scope` and `resource` are ignored: a token's audience is always the instance.
`allow` is read from the current config at issue and on every call, so once a
config without an account is approved, the account's unexpired tokens are
refused on their next call and its token exchange too, with no restart. A
missing or refused token gets 401 with a
`WWW-Authenticate: Bearer` challenge pointing at the Protected Resource
Metadata (RFC 9728); the Authorization Server Metadata (RFC 8414) names the
authorization and token endpoints, response type `code`, PKCE `S256`, the
grants `authorization_code`, `refresh_token` and the token exchange, client
auth `none`, `client_id_metadata_document_supported: true`, and no
registration endpoint.

## Approvers and `allow`

An approver ([trust](trust.md#approvers)) gets tokens outside `allow` too:
by the token exchange, the browser flow and refresh. Such a token passes only
the routes approvers use: the config and its approval, approvals, a pull
request's roots, `apply`, a drift plan's start and both unlocks ([rest](rest.md)
says each route's callers). Staging operations over REST and MCP still need `allow`:
an approver outside it gets the 401 challenge there, as any account outside
`allow` does everywhere.

## Nothing approved

While no config is approved, `/v1/health`, the metadata and the OAuth
endpoints answer, and only approvers get tokens (`allow` is the current
config's, so it lists no one). Any live token of the instance then passes
the bearer check of the staging routes and of `/mcp`, and every staging
operation is refused `no_config` (`no config is approved yet: …`); the
config routes and the approvals answer as above.

## The signing key

The signing key is made at the first start of `serve` and kept in the
adapter's secret area (local: a file of the data directory readable only by
its owner, as the App's client secret is), so tokens outlive a restart.

## What needs no token

`/v1/health`, the metadata and the links to full output need no token (a link
needs [the link password](#the-link-password) when the instance has one). The
config holds no static tokens.

## The link password

Links to full output (`/logs/<name>/<seq>/<id>`) are capability URLs. An
instance may also have a link password (one, optional, unset by default):
`serve` reads it at its start from the adapter's secret area (local: the file
`link-password` of the data directory, as the App's client secret; a file
others than its owner may read, or an empty one, stops `serve` from starting,
its content never shown; Google Cloud: the same file, which the image links to
the secret that `bootstrap/gcp` makes of its variable `link_password` and mounts
for the service ([the secrets](gcp.md#the-secrets)), absent when the variable is
unset). A change of it reaches `serve` at its next start: locally a restart, on
Google Cloud the new revision that an apply of the module makes.

When set, a link answers 401 with `WWW-Authenticate:
Basic realm="Sandcastle output"`, which makes a browser prompt, and opens only
with HTTP Basic carrying that password under any user name (compared in
constant time; `serve` keeps only its SHA-256). When unset, links open without
one. Links in answers look the same either way. The password and the
`Authorization` header that carries it reach no config, environment, log, tool
output or answer.

The output of a root's drift plan has no such link: the drift issue, which
every reader of the repository reads, links `GET
/v1/drift-plans/{run}/{root}`, which takes an access token and checks `allow`
on the call, whatever the link password is ([root
drift](root-drift.md#the-output-of-a-drift-plan)).

On the stand:
[demo/locks.md](../demo/locks.md#the-link-password-on-the-stand).
