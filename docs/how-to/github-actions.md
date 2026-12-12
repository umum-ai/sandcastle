# Build service images with GitHub Actions

GitHub Actions is the default image builder for a
[Google Cloud instance](install-gcp.md). The operator chooses one
image builder for all stagings. Both builders publish Linux
amd64 images to the instance's Artifact Registry. Cloud Build handles
`output: assets` in either case. Local instances use Docker Buildx.

## Prepare a trusted workflow

**Use a dedicated repository.** Anyone who can change the workflow on the
chosen branch can act as the builder. This includes reading staged source
archives and build secrets and pushing images. Protect that branch and
restrict who can change repository variables. Use a private repository
for private sources. Logs and cached layers can reveal source files or
secrets. GitHub Actions usage and data transfer may incur charges.

1. Create a repository such as `acme/images` on GitHub.com. Copy
   [sandcastle.yml](../../bootstrap/gcp/sandcastle.yml) to
   `.github/workflows/sandcastle.yml` on its default branch. Enable
   Actions. The service repositories need no workflow.
2. Find the numeric repository ID with
   `gh api repos/acme/images --jq .id`. Keep the exact spelling of the
   owner, repository and branch.
3. Create a fine-grained personal access token for that repository alone.
   Grant **Actions** read and write access for
   [workflow dispatch](https://docs.github.com/en/rest/actions/workflows#create-a-workflow-dispatch-event).
   Store the token in a dedicated Secret Manager secret in the instance's
   project. For example, set `PROJECT` and run these commands in Bash.
   Paste the token at the prompt and press Enter.

   ```sh
   read -rs -p 'Dispatch token: ' DISPATCH_TOKEN
   printf '%s' "$DISPATCH_TOKEN" |
     gcloud secrets create sandcastle-dispatch --project="$PROJECT" --data-file=-
   unset DISPATCH_TOKEN
   ```

The deployer reads this secret, so approved infrastructure code can also
read it. Keep it out of `env_secrets` and `build_secrets`. Rotate it by
adding a new secret version before the token expires. The GitHub App
keeps its existing permissions.

## Configure the default builder

Add this block to `bootstrap/gcp/instance.auto.tfvars` with your values.
Omit `kind` or set it to `"github_actions"`. The four fields below are
required in either case. Use the secret's name and keep its value out of
the file.

```hcl
image_builder = {
  repo          = "acme/images"
  repository_id = "123456789"
  branch        = "main"
  token_secret  = "sandcastle-dispatch"
}
```

For a new installation, return to the [bootstrap step](install-gcp.md#4-apply-the-bootstrap)
and run its first apply. For an existing instance, run
`tofu -chdir=bootstrap/gcp apply` and review the plan before confirming.
The bootstrap sets up Workload Identity Federation for this repository
ID, workflow path, branch and dispatch event. It grants the workflow the
builder identity. The runner needs no service account key.

In the workflow repository, open **Settings → Secrets and variables →
Actions → Variables**. Set these repository variables from the outputs.

| Variable | Command to get its value |
|---|---|
| `SANDCASTLE_PROVIDER` | `tofu -chdir=bootstrap/gcp output -raw actions_provider` |
| `SANDCASTLE_BUILDER` | `tofu -chdir=bootstrap/gcp output -raw builder_account` |
| `SANDCASTLE_SOURCE` | `tofu -chdir=bootstrap/gcp output -raw source_bucket` |

## Check a build

[Create a staging](../tutorials/first-staging.md) with an image service.
Open the service's build link in the result. It should point to a run
named `sandcastle-gha-…` in the workflow repository. The workflow reads
the pinned archive from Cloud Storage. Sandcastle resolves the published
tag and gives the stack the image by digest.

If dispatch fails, check the workflow path, branch and token permissions.
For an authentication failure on the runner, check the three variables
and repository ID. A failed workflow stops the build.

## Select Cloud Build

Before changing repositories or builders, let outstanding workflows
and staging runs finish. To use Cloud Build, replace the block with
`image_builder = { kind = "cloud_build" }` and apply again. This removes
the workflow's access to the builder. Revoke the dedicated token when you
no longer need it.
