# The config and the IaC binary on the stand

The config and the IaC binary, walked on the stand ([the stand](README.md)).

## The config on the stand

The config is the control repository's file, in effect only once approved
([REST](../docs/rest.md): `GET /v1/config`, `POST /v1/config/{id}`; the CLI's
`config` and `approve-config`; never over MCP). `"$SANDCASTLE_CONFIG_CHANGE"
<config>` switches the head; the next reconciler pass (`serve`'s, every 30s on
the stand, or `"$SANDCASTLE_RECONCILE"` at once) shows it as pending, with
its id, commit, link and problems; the approver approves it, and it applies
from the next call, `serve` not restarted. Run on a fresh stand (`stack-up`
approved `main`; the first create waits for the approver, as in [the walk of
each case](stacks.md#each-case-on-mcp-rest-and-the-cli)), within the 2-minute TTL of
each wait:

```sh
EPIC_ID=… ./scripts/stack-down.sh   # a fresh stand, with the short TTL
eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
unset SANDCASTLE_TOKEN
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI"
printf %s "$SANDCASTLE_GITHUB_TOKEN" | "$cli" login --github-token
"$SANDCASTLE_APPROVER_LOGIN"
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }                        # a staging's approval id
pending() { "$acli" config | sed -n "/^pending:/,\$ s/^  id: '\{0,1\}\([0-9a-f]*\).*/\1/p"; }   # the pending config's id
pid() { cut -d' ' -f1 "$SANDCASTLE_DATA_DIR/serve.id"; }                      # serve's
"$acli" config                 # current: {commit: <sha>, id: <16 hex>} (stack-up's approval), pending: null
curl -sS "$SANDCASTLE_REST_URL/config" -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"   # the same as JSON
# demo-agent out of allow: pending within one pass, the current config still in effect
"$SANDCASTLE_CONFIG_CHANGE" no-agent
"$SANDCASTLE_RECONCILE"        # the config <id> of demo/control at <commit> is pending, with 0 problems
"$acli" config                 # pending: {commit, id, link: <github>/demo/control/blob/<commit>/sandcastle.yaml, problems: []}
curl -sS "$SANDCASTLE_REST_URL/config" -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"   # {"current":{…},"pending":{…}}
curl -sS "$("$acli" config | sed -n 's/^  link: //p')"   # the file at that commit: allow: [demo-approver]
"$cli" create cfg && "$cli" wait cfg      # still allowed: awaiting_approval (exit 1)
"$acli" approve "$(id cfg)" && "$cli" wait cfg   # ready
"$cli" approve-config "$(pending)"        # not_approver: … (exit 1): demo-agent is no approver
p="$(pid)"; nope="$(pending)"
"$acli" approve-config "$nope"            # commit: <commit>, id: <id>
"$cli" list                               # unauthorized: … (exit 1): out of allow from this call on
"$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN"   # invalid_request: … (exit 1)
[ "$(pid)" = "$p" ] && echo "serve not restarted"
"$acli" approve-config "$nope"            # stale_config: … (exit 1): it was pending, no longer
"$acli" approve-config 0123456789abcdef   # unknown_config: … (exit 1): never pending
# back to the stand's: pending, approved, demo-agent creates again
"$SANDCASTLE_CONFIG_CHANGE" && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"
"$cli" create cfg && "$cli" wait cfg      # ready
# MCP has no config tool: the six staging tools alone
curl -sS "$SANDCASTLE_MCP_URL" -H "Authorization: Bearer $("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")" \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -H 'Mcp-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/list' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"walk","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
# the broken config: pending with its problem, refused naming it, the current one in effect
"$SANDCASTLE_CONFIG_CHANGE" missing-repo
"$SANDCASTLE_RECONCILE"        # … is pending, with 1 problem
"$acli" config                 # pending: problems: ["repos does not list demo/site (the service site's): …"]
"$acli" approve-config "$(pending)"   # config_problems: the config <id> has problems, and is not approved: repos does not list demo/site … (exit 1)
"$acli" config                 # current: unchanged
"$cli" create cfg && "$cli" wait cfg  # ready
# low-stagings (limits.stagings 1): with cfg live, another name is refused
"$SANDCASTLE_CONFIG_CHANGE" low-stagings && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"
"$cli" create cfg2             # staging_limit: 1 stagings are live, the staging limit (limits.stagings) is 1: … (exit 1)
# no-approver: the approver approves what a staging waits on, and runs no staging operation
"$SANDCASTLE_CONFIG_CHANGE" no-approver && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"
"$SANDCASTLE_STACK_CHANGE"     # stack-comment, which nothing approved yet
"$cli" create cfg && "$cli" wait cfg      # awaiting_approval (exit 1)
"$acli" approve "$(id cfg)" && "$cli" wait cfg   # the same seq: ready
"$acli" create mine            # unauthorized: … (exit 1)
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings" -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN" \
  -d '{"name": "mine"}'        # {"code":"unauthorized",…} (401)
"$SANDCASTLE_STACK_CHANGE" main
"$SANDCASTLE_CONFIG_CHANGE" && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"
```

A restart of `serve` with a head no one approved: `serve` keeps the approved
config (in the Store) and shows the head's as pending after the pass at its
start; nothing is approved by the restart.

```sh
"$SANDCASTLE_CONFIG_CHANGE" no-agent
kill "$(pid)"                                     # serve alone
EPIC_ID=$SANDCASTLE_EPIC_ID ./scripts/stack-up.sh >/dev/null   # starts serve again
"$acli" config                 # current: main's id, as before the restart; pending: no-agent's
"$cli" list                    # main's allow applies: demo-agent's call answers
"$SANDCASTLE_CONFIG_CHANGE" && "$SANDCASTLE_RECONCILE"   # the pending config <id> is withdrawn: the head of demo/control at <commit> is the current config
```

A fresh instance with nothing approved (another `EPIC_ID`, or after
`stack-down`): `SANDCASTLE_UNAPPROVED=1` makes `stack-up` skip the approval;
`SANDCASTLE_TOKEN` is empty, every staging operation is refused `no_config`
(409) until the approver approves, while health, the metadata and OAuth
answer.

```sh
export SANDCASTLE_UNAPPROVED=1
eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
unset SANDCASTLE_UNAPPROVED
echo "${SANDCASTLE_TOKEN:-empty}"                 # empty
"$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN" # invalid_request: … (exit 1): no approved config allows demo-agent
curl -sS "$SANDCASTLE_REST_URL/stagings" -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"
#   {"code":"no_config","message":"no config is approved yet: …"} (409)
curl -sS "$SANDCASTLE_HEALTH_URL"                 # answers
"$SANDCASTLE_APPROVER_LOGIN"
"$SANDCASTLE_APPROVER_CLI" config                 # current: null, pending: the head's (the pass at serve's start), problems: []
"$SANDCASTLE_APPROVER_CLI" approve-config "$("$SANDCASTLE_APPROVER_CLI" config | sed -n "/^pending:/,\$ s/^  id: '\{0,1\}\([0-9a-f]*\).*/\1/p")"
SANDCASTLE_TOKEN="$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"   # now a token
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings" -H "Authorization: Bearer $SANDCASTLE_TOKEN" \
  -d '{"name": "demo"}'                           # {"name":"demo","seq":1,…}
```

`validate` checks a file of the control repository as a config with the
stack's and the module services' checkouts (only `web` has a module); the
problems a pending config shows are among what it reports. [`validate` on
the stand](validate.md#validate-on-the-stand) walks it on the stand's file (`main`,
which passes) and on the broken one (`missing-repo`, without `demo/site` in
`repos`).

## The IaC binary on the stand

The stand's `tofu` (mise.toml's 1.13.11, the first on `serve`'s `PATH`) is the
shipped binary: the stand's config names it, and nothing is downloaded. A
config naming another version makes the next execution download it from the
release source, `iac_releases` in `settings.yaml` (OpenTofu's GitHub releases
by default), verify the archive against the release's `SHA256SUMS` and keep
the executable as `$SANDCASTLE_DATA_DIR/data/iac/tofu/<version>/<sha256>`
([bundles](../docs/bundles.md#the-iac-binary)). `"$SANDCASTLE_IAC_SOURCE"
tampered|silent|official|<url>` points `iac_releases` elsewhere; the next
execution reads it, `serve` not restarted. It points `terraform_releases`,
Terraform's source (HashiCorp's releases,
`https://releases.hashicorp.com/terraform`, by default; `official` gives it
back), the same way. The tampered source is the fake GitHub's
(`<github>/tampered-releases`, serving OpenTofu's layout
`v<version>/tofu_<file>` and Terraform's `<version>/terraform_<file>`): its
archives do not match the checksums it serves. The silent one
(`<github>/silent-releases`) never answers: a fetch fails after its bound,
120 s.

The walks that hold OpenTofu as it was before Terraform (milestone 27's
criteria 14–19), each named by its heading and steps:

| criterion | the walk |
|---|---|
| 14, the shipped `tofu` | [OpenTofu on the stand](#opentofu-on-the-stand), step 1 |
| 15, a downloaded OpenTofu version | [OpenTofu on the stand](#opentofu-on-the-stand), steps 2–6 |
| 16, the tampered, missing and silent sources | [OpenTofu on the stand](#opentofu-on-the-stand), steps 7–9 |
| 17, trust and approval | [Each case on MCP, REST and the CLI](stacks.md#each-case-on-mcp-rest-and-the-cli), [the service's module](stacks.md#the-services-module-on-the-cli), [remote modules](stacks.md#remote-modules-demomodules), [REST on the stand](rest-cli.md#rest-on-the-stand) |
| 18, the config | [The config on the stand](#the-config-on-the-stand) |
| 19, expiry | [The bundle in the Store](stacks.md#the-bundle-in-the-store-and-the-digest-a-destroy-runs-from), its last block |

Terraform's walk, criteria 1–13, is [Terraform on the
stand](#terraform-on-the-stand).

### OpenTofu on the stand

This walk and [Terraform's](#terraform-on-the-stand) are the only places
where Sandcastle makes an HTTPS call to a real service (`github.com`, then
its release storage; `releases.hashicorp.com` for Terraform): `ci` replaces
the fetch with a double. Run it on a fresh stand, after [the config's
walk](#the-config-on-the-stand) or on its own (log in as there):

```sh
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI"
pending() { "$acli" config | sed -n "/^pending:/,\$ s/^  id: '\{0,1\}\([0-9a-f]*\).*/\1/p"; }
approve() { "$SANDCASTLE_CONFIG_CHANGE" "$@" && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"; }
iac() { "$cli" logs "$1" ${2:+--seq "$2"} | grep -A4 'iac_'; }                 # a seq's download or reuse
bundle_iac() { grep -o '"iac":{[^}]*}' "$SANDCASTLE_DATA_DIR/data/store/bundles/$1/$2"; }
digest() { "$cli" logs "$1" --seq "$2" | sed -n 's/^ *bundle: //p'; }
kept() { find "$SANDCASTLE_DATA_DIR/data/iac" -type f | while read -r f; do echo "$f $(sha256sum <"$f" | cut -d' ' -f1)"; done; }
# after the config's walk only: its staging cfg, so that the stand's three
# live stagings (limits.stagings) leave room for this walk's
"$cli" destroy cfg && "$cli" wait cfg      # destroyed
# 1. the stand's config: shipped tofu, no download, deployed and destroyed
"$cli" create base && "$cli" wait base     # ready (after the first approval, as in the walk of each case)
iac base                                   # nothing: no iac_ event
"$cli" destroy base && "$cli" wait base    # destroyed
iac base 2                                 # nothing: the destroy downloaded nothing either
# 2. an earlier release, approved with no restart of serve
"$cli" create before && "$cli" wait before   # ready under 1.13.11, before the switch
approve tofu-older
# 6. the staging created under 1.13.11 is destroyed with it, within the TTL
# (2m on the stand, so right after the switch), the config naming 1.12.13
"$cli" destroy before && "$cli" wait before && iac before 2   # destroyed; nothing: the shipped tofu
bundle_iac before-1 "$(digest before 1)"   # "version":"1.13.11"
digest before 2                            # destroy_bundle: seq 1's digest
"$cli" create one && "$cli" wait one       # ready
iac one                                    # iac_downloaded: binary tofu, version 1.12.13,
                                           #   url https://github.com/opentofu/opentofu/releases/download/v1.12.13/tofu_1.12.13_linux_amd64.zip,
                                           #   checksum: the archive's SHA-256 as tofu_1.12.13_SHA256SUMS publishes it
bundle_iac one-1 "$(digest one 1)"         # "iac":{"binary":"tofu","version":"1.12.13","checksum":"<c>"}
kept                                       # …/iac/tofu/1.12.13/<c> <c>: the name is the bytes' SHA-256
# 3. reuse: an update (or a second staging) downloads nothing
"$cli" create one && "$cli" wait one && iac one 2   # iac_reused: tofu, 1.12.13, checksum <c>
# 4. the kept copy removed: the destroy downloads it again, from the same bundle
rm "$SANDCASTLE_DATA_DIR"/data/iac/tofu/1.12.13/*
"$cli" destroy one && "$cli" wait one      # destroyed
iac one 3; digest one 3                    # iac_downloaded; destroy_bundle: seq 2's digest
kept                                       # …/1.12.13/<c> <c> again
# 5. the kept copy's bytes altered: a new download, no reuse
"$cli" create two && "$cli" wait two       # reuses
f="$(ls "$SANDCASTLE_DATA_DIR"/data/iac/tofu/1.12.13/*)"; chmod u+w "$f"; echo altered >>"$f"
"$cli" destroy two && "$cli" wait two && iac two 2   # destroyed; iac_downloaded, no iac_reused
kept                                       # name and SHA-256 agree again
# 7. the tampered source, a version not kept: fails at iac, nothing kept, nothing planned
"$SANDCASTLE_IAC_SOURCE" tampered
approve tofu-tampered
"$cli" create bad && "$cli" wait bad       # failed (exit 1): step iac: tofu 1.11.14: the archive <github>/tampered-releases/v1.11.14/tofu_1.11.14_linux_amd64.zip
                                           #   has the SHA-256 <received>, and its release publishes <published>; nothing of it is kept or run
ls "$SANDCASTLE_DATA_DIR/data/iac/tofu"    # 1.12.13 alone
"$cli" logs bad | grep -c 'step: apply'   # 0
"$cli" destroy bad && "$cli" wait bad      # destroyed: nothing resolved, no IaC command
"$SANDCASTLE_IAC_SOURCE" official
# 8. a version OpenTofu never released, approved: fails at iac naming the URL
approve tofu-missing
"$cli" create none && "$cli" wait none     # failed: step iac: tofu 0.0.1: downloading https://github.com/opentofu/opentofu/releases/download/v0.0.1/tofu_0.0.1_SHA256SUMS failed: … 404 Not Found
"$cli" destroy none && "$cli" wait none    # destroyed
# 9. a source that does not answer: fails at iac after 120 s
"$SANDCASTLE_IAC_SOURCE" silent
approve tofu-tampered                      # a version not kept, as in 7
"$cli" create mute && "$cli" wait mute     # failed after about 120 s: step iac: tofu 1.11.14: <github>/silent-releases/v1.11.14/tofu_1.11.14_SHA256SUMS did not answer within 120s
"$cli" destroy mute && "$cli" wait mute
"$SANDCASTLE_IAC_SOURCE" official
# 10, 11. kubectl and latest: problems of the pending config, never approved
for c in kubectl latest; do
  "$SANDCASTLE_CONFIG_CHANGE" "$c" && "$SANDCASTLE_RECONCILE"
  "$acli" config                           # pending: problems: ["iac.binary: \"kubectl\" …"] / ["iac.version: \"latest\" …"]
  "$acli" approve-config "$(pending)"      # config_problems: … (exit 1)
  "$SANDCASTLE_BIN" validate --config "$SANDCASTLE_DATA_DIR/control/demo/control/$c/sandcastle.yaml"
  # the same problem first, after the file's name, then the checkouts not given (exit 1;
  # with --checkout as in "`validate` on the stand", that problem alone)
done
approve                                    # back to the stand's
```

### Terraform on the stand

A config naming `binary: terraform` makes each execution download that
release from `terraform_releases` (`<version>/terraform_<version>_<os>_<arch>.zip`,
verified against `<version>/terraform_<version>_SHA256SUMS`) and keep it as
`$SANDCASTLE_DATA_DIR/data/iac/terraform/<version>/<sha256>`; the shipped
`tofu` never stands in for it. Each Terraform execution gets its own
provider cache under its work directory; OpenTofu's share `<data>/plugins`
([bundles](../docs/bundles.md#the-iac-binary)). What a component is made of
follows the binary: under Terraform the `.tf…` files give the module calls
and `.tofu…` files are left out of the digest and the bundle
([trust](../docs/trust.md#the-files-each-binary-reads)). `main`'s stack and
web's module have no `.tofu` file, so their approval under OpenTofu holds
under Terraform; `tf-module`'s does not.

The stand's configs `terraform` (1.17.3, current), `terraform-missing`
(0.0.1, never released) and `terraform-tampered` (1.17.2, named by no other
config, so never kept before the tampered source serves it) are approved
like the OpenTofu ones. Run the walk on a fresh stand, or after the
OpenTofu walk above, with its helpers, and with no other live staging
(limits.stagings is 3). Steps 1 to 5 run within the 2-minute TTL: `tfa`'s
update (step 3) is younger than the TTL when step 4 destroys it, and `tfb`
is created right before the switch to OpenTofu, so that its expiry comes
after step 4.

```sh
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI"
pending() { "$acli" config | sed -n "/^pending:/,\$ s/^  id: '\{0,1\}\([0-9a-f]*\).*/\1/p"; }
approve() { "$SANDCASTLE_CONFIG_CHANGE" "$@" && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"; }
iac() { "$cli" logs "$1" ${2:+--seq "$2"} | grep -A4 'iac_'; }
bundle_iac() { grep -o '"iac":{[^}]*}' "$SANDCASTLE_DATA_DIR/data/store/bundles/$1/$2"; }
digest() { "$cli" logs "$1" --seq "$2" | sed -n 's/^ *bundle: //p'; }
kept() { find "$SANDCASTLE_DATA_DIR/data/iac" -type f | while read -r f; do echo "$f $(sha256sum <"$f" | cut -d' ' -f1)"; done; }
files() { grep -o '"path":"[^"]*","exec"' "$SANDCASTLE_DATA_DIR/data/store/bundles/$1/$2" | cut -d'"' -f4; }
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }
url() { "$cli" status "$1" | sed -n "s/^  $2: //p"; }
left() { docker ps -a --format '{{.Names}}' | grep -c "_$1_"; }          # a staging's containers
# 0. the demo stack trusted under OpenTofu only, under the stand's config
#    (skip on a stand where the walk of each case or the OpenTofu walk ran)
"$cli" create tf0 && "$cli" wait tf0       # awaiting_approval (exit 1)
"$acli" approve "$(id tf0)" && "$cli" wait tf0   # ready
"$cli" destroy tf0 && "$cli" wait tf0      # destroyed
# 1. Terraform 1.17.3 approved: tfa waits for no approval, downloads it at iac, deploys
approve terraform
"$cli" create tfa && "$cli" wait tfa       # ready, approval: null
iac tfa                                    # iac_downloaded: binary terraform, version 1.17.3,
                                           #   url https://releases.hashicorp.com/terraform/1.17.3/terraform_1.17.3_linux_amd64.zip,
                                           #   checksum: the archive's SHA-256 as terraform_1.17.3_SHA256SUMS publishes it
for u in hello web notice web_module; do curl -sS "$(url tfa "$u")"; done   # each answers
bundle_iac tfa-1 "$(digest tfa 1)"         # "iac":{"binary":"terraform","version":"1.17.3","checksum":"<t>"}
kept                                       # …/iac/terraform/1.17.3/<t> <t>
# 3. tfa updated with web=feature: ready, reusing the kept executable
"$cli" create tfa web=feature && "$cli" wait tfa   # seq 2: ready
iac tfa 2                                  # iac_reused: terraform, 1.17.3, checksum <t>
curl -sS "$(url tfa web)"                  # web from feature
# 2. tfb, created right before the switch: reuses, downloads nothing
"$cli" create tfb && "$cli" wait tfb       # ready
iac tfb                                    # iac_reused: terraform, 1.17.3, checksum <t>; no iac_downloaded
b="$(bundle_iac tfb-1 "$(digest tfb 1)")"; echo "$b"   # tfb's checksum, taken while it lives
# 4. the config switched to OpenTofu, the kept copy removed: tfa's destroy downloads Terraform again
approve                                    # the stand's config (the shipped tofu)
rm -r "$SANDCASTLE_DATA_DIR/data/iac/terraform/1.17.3"
"$cli" destroy tfa && "$cli" wait tfa      # destroyed
iac tfa 3                                  # iac_downloaded: terraform, 1.17.3, the archive's URL as in 1
digest tfa 3                               # destroy_bundle: seq 2's digest
kept                                       # …/iac/terraform/1.17.3/<the checksum of tfa's bundle> again
left tfa                                   # 0
# 5. removed again: tfb's expiry downloads it too
rm -r "$SANDCASTLE_DATA_DIR/data/iac/terraform/1.17.3"
sleep 150; "$cli" wait tfb --seq 2         # destroyed, by the expiry
iac tfb 2                                  # iac_downloaded: terraform, 1.17.3
kept; echo "$b"                            # the kept copy's name is the checksum in $b
left tfb                                   # 0
# 6. Terraform 1.17.2 from the tampered source, not kept: fails at iac, nothing kept, nothing run
"$SANDCASTLE_IAC_SOURCE" tampered
approve terraform-tampered
"$cli" create tfbad && "$cli" wait tfbad   # failed (exit 1): step iac: terraform 1.17.2: the archive <github>/tampered-releases/1.17.2/terraform_1.17.2_linux_amd64.zip
                                           #   has the SHA-256 <received>, and its release publishes <published>; nothing of it is kept or run
ls "$SANDCASTLE_DATA_DIR/data/iac/terraform"   # 1.17.3 alone
"$cli" logs tfbad | grep -c 'step: apply'  # 0
"$cli" destroy tfbad && "$cli" wait tfbad  # destroyed: nothing resolved, no IaC command
"$SANDCASTLE_IAC_SOURCE" official
# 7. a release HashiCorp never made: fails at iac naming its SHA256SUMS and the 404
approve terraform-missing
"$cli" create tfnone && "$cli" wait tfnone # failed: step iac: terraform 0.0.1: downloading https://releases.hashicorp.com/terraform/0.0.1/terraform_0.0.1_SHA256SUMS failed: … 404 Not Found
"$cli" logs tfnone | grep -c 'step: apply' # 0
"$cli" destroy tfnone && "$cli" wait tfnone
# 8. a source that does not answer: fails at iac after 120 s
"$SANDCASTLE_IAC_SOURCE" silent
approve terraform-tampered                 # 1.17.2, not kept, as in 6
"$cli" create tfmute && "$cli" wait tfmute # failed after about 120 s: step iac: terraform 1.17.2: <github>/silent-releases/1.17.2/terraform_1.17.2_SHA256SUMS did not answer within 120s
"$cli" logs tfmute | grep -c 'step: apply' # 0
"$cli" destroy tfmute && "$cli" wait tfmute
"$SANDCASTLE_IAC_SOURCE" official
# 13. two Terraform stagings created at once: both ready, each with its own provider cache
approve terraform
"$cli" create tfp & "$cli" create tfq & wait
"$cli" wait tfp; "$cli" wait tfq           # ready, both
"$cli" destroy tfp & "$cli" destroy tfq & wait
"$cli" wait tfp; "$cli" wait tfq           # destroyed, both
# 9. under OpenTofu, the fixture tf-module: its approval does not name modules/tf-only
approve                                    # the stand's config
"$SANDCASTLE_STACK_CHANGE" tf-module
"$cli" create tfx && "$cli" wait tfx       # awaiting_approval (exit 1): the stack alone
"$cli" status tfx                          # directories: modules/notice, stack
t="$(id tfx)"; "$acli" approve "$t" && "$cli" wait tfx   # ready
files tfx-1 "$(digest tfx 1)"              # modules/notice/main.tf / sandcastle-modules/web/deploy/main.tf /
                                           #   stack/.terraform.lock.hcl / stack/calls.tf / stack/calls.tofu / stack/main.tf
"$cli" destroy tfx && "$cli" wait tfx      # destroyed
# 10. Terraform approved: a new staging on the same ref waits on another id
approve terraform
"$cli" create tfy && "$cli" wait tfy       # awaiting_approval (exit 1): the stack alone
"$cli" status tfy                          # an id other than $t; directories: modules/notice, modules/tf-only, stack
# 11. approved: it deploys under Terraform; its bundle holds what Terraform reads
"$acli" approve "$(id tfy)" && "$cli" wait tfy   # ready
files tfy-1 "$(digest tfy 1)"              # modules/notice/main.tf / modules/tf-only/main.tf /
                                           #   sandcastle-modules/web/deploy/main.tf / stack/.terraform.lock.hcl /
                                           #   stack/calls.tf / stack/main.tf: no .tofu file
"$cli" destroy tfy && "$cli" wait tfy      # destroyed
"$SANDCASTLE_STACK_CHANGE" main
approve                                    # back to the stand's
# 12. offline: validate follows the binary of the config it checks
co="$(mktemp -d)"; mkdir -p "$co/infra" "$co/web"
curl -sSfL "$SANDCASTLE_GITHUB_URL/repos/demo/infra/tarball/tf-module" | tar xz --strip-components=1 -C "$co/infra"
curl -sSfL "$SANDCASTLE_GITHUB_URL/repos/demo/web/tarball/main" | tar xz --strip-components=1 -C "$co/web"
rm -r "$co/infra/modules/tf-only"          # the module only calls.tf calls
for c in terraform main; do
  "$SANDCASTLE_BIN" validate --config "$SANDCASTLE_DATA_DIR/control/demo/control/$c/sandcastle.yaml" \
    --checkout "demo/infra=$co/infra" --checkout "demo/web=$co/web"; echo "exit $?"
done
# terraform: on standard error
#   - stack/calls.tf: module "tf_only" has the source "../modules/tf-only", which names no directory of the repository
#   1 problem in <data dir>/control/demo/control/terraform/sandcastle.yaml and its checkouts
#   exit 1
# main (OpenTofu): no problems, exit 0
```
