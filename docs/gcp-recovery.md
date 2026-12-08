# Google Cloud: recovery

How a pass on the `gcp` adapter ([gcp](gcp.md)) recovers a dead execution,
and the labelled Cloud Run services a staging's state does not hold.

## Recovery

A pass recovers a dead execution on `gcp` as on the local adapter (PRD
§10), with no manual action. An execution is dead once Cloud Run reports
it ended (its one task succeeded, failed or cancelled) or does not know it
(a get answers 404: deleted); the pass logs it and launches the seq's next
start, which converges from the top. Three dead starts of one seq end it
`failed` at `start`, naming them, and no fourth is launched. The successor
releases the dead execution's record `<name>/sandcastle.lock`, at the
generation read, when the journal names that execution as the locker, and
reads no other staging's record; a record someone else holds ends the seq
`needs_attention`, naming its `ID` and `Who`. A destroy stopped after it
began runs again from its bundles and ends `destroyed`; its image is then
removed by the remover a later pass launches. A build the dead execution
left on Cloud Build is found by its attempt tag (`builds.list`,
`tags="<attempt>"`): still `WORKING`, it is waited for; ended `SUCCESS`, its
image and its `logUrl` are taken, and nothing is submitted again. The
pending bundle of an apply it left is replayed alone, launched with no token
(above). The acceptance tests `gcp_recovery` and `gcp_recovery_locks` hold
each, stopping the execution at a fault-injection point or by cancelling or
deleting it on the Cloud Run double.

## Remnants

The remnants are the Cloud Run services labelled `sandcastle=<name>` and
`sandcastle-instance=<instance>` (all of the region's, read page by page:
the API filters nothing); a state holds a service by its `uid`, and one it
does not hold is outside it, ending the seq `needs_attention`
(`outside_state`, nothing applied). Each such resource gives two commands
that stand alone, needing no execution's directory (`GcsTofu::outside`):

```
sandcastle import --settings /secrets/settings/settings.yaml --name first --bundle 3f0c…e1 '<address>' projects/p/locations/europe-west1/services/sc-first-stray
gcloud run services delete sc-first-stray --region europe-west1 --project p
```

`import` names the instance settings' path (the converge job's), the
staging and the digest of the bundle the seq was applying; the human
replaces `<address>` with the stack's resource address of the service and
runs it in a directory of their own, with the instance settings at that
path (or their own copy's path) and Google credentials that may read the
Store and the state bucket (`GOOGLE_OAUTH_ACCESS_TOKEN`, which `tofu`'s
`google` provider and `gcs` backend read too). `sandcastle import`
(`gcp/import.rs`) reads the staging's journal and its recorded bundle from
the Store, materialises the bundle (the stack and its modules as applied)
under `./sandcastle-import/stack`, takes the bundle's binary at its
version built for the host (the `tofu` on `PATH` reporting that version,
else kept or downloaded under `./sandcastle-import/iac`, also when that
`tofu` cannot answer `version`, as a `mise` shim outside its project; the bundle's
checksum is of the converge job's `amd64`, which an `aarch64` host cannot
run), writes the `gcs` backend (the state bucket,
prefix `<name>`) into the root module and runs `init`, then `import
-input=false -no-color -lock=false` with the bundle's inputs (`-var name`,
`images` by reference, `assets`, `refs`) and its environment (the config's
`env`, `TF_VAR_*` included), then the address and the service's full name;
it prints their output. `delete` deletes the service instead. Either way an
approver's update or destroy then checks again.
