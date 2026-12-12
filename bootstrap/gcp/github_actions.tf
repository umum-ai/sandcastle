# Only the trusted workflow can assume the builder identity. No service
# account key is exported to GitHub. The dispatch credential is separate
# from the App and unavailable to builds and user-configured environments.
variable "image_builder" {
  type        = map(string)
  description = "Image builds default to github_actions. Supply repo, repository_id, branch and token_secret or select cloud_build."
  default     = { kind = "github_actions" }
  nullable    = false

  validation {
    condition = try(
      lookup(var.image_builder, "kind", "github_actions") == "cloud_build" ? length(var.image_builder) == 1 : (
        lookup(var.image_builder, "kind", "github_actions") == "github_actions" &&
        length(merge({ kind = "github_actions" }, var.image_builder)) == 5 &&
        can(regex("^[A-Za-z0-9-]+/[A-Za-z0-9_.-]+$", var.image_builder.repo)) &&
        can(regex("^[1-9][0-9]*$", var.image_builder.repository_id)) &&
        can(regex("^[A-Za-z0-9_-][A-Za-z0-9_./-]*$", var.image_builder.branch)) &&
        can(regex("^[A-Za-z0-9_-]{1,255}$", var.image_builder.token_secret))
      ), false
    )
    error_message = "The default github_actions image builder requires repo (owner/name), numeric repository_id, branch and token_secret (secret ID). For Cloud Build set only kind = cloud_build."
  }
}

locals {
  image_builder = merge({ kind = "github_actions" }, var.image_builder)
  actions       = local.image_builder.kind == "github_actions" ? { images = local.image_builder } : {}
}

resource "google_secret_manager_secret_iam_member" "dispatch" {
  for_each  = local.actions
  project   = var.project
  secret_id = each.value.token_secret
  role      = "roles/secretmanager.secretAccessor"
  member    = google_service_account.deployer.member
  lifecycle {
    precondition {
      condition     = !contains(concat(local.own_secrets, var.env_secrets, var.build_secrets), each.value.token_secret)
      error_message = "Use a dedicated dispatch secret outside the instance, environment and build secrets."
    }
  }
}

# A deleted pool's name stays reserved. Allow an instance to switch back.
resource "random_id" "pool" {
  for_each    = local.actions
  byte_length = 4
}

resource "google_iam_workload_identity_pool" "images" {
  for_each                  = local.actions
  workload_identity_pool_id = "sc${var.prefix}-${random_id.pool[each.key].hex}"
  depends_on                = [google_project_service.api]
}

resource "google_iam_workload_identity_pool_provider" "github" {
  for_each                           = local.actions
  workload_identity_pool_id          = google_iam_workload_identity_pool.images[each.key].workload_identity_pool_id
  workload_identity_pool_provider_id = "github"
  attribute_mapping = {
    "google.subject" = "assertion.repository_id"
  }
  attribute_condition = "assertion.repository_id == '${each.value.repository_id}' && assertion.event_name == 'workflow_dispatch' && assertion.workflow_ref == '${each.value.repo}/.github/workflows/sandcastle.yml@refs/heads/${each.value.branch}'"
  oidc {
    issuer_uri = "https://token.actions.githubusercontent.com"
  }
}

resource "google_service_account_iam_member" "workflow" {
  for_each           = local.actions
  service_account_id = google_service_account.builder.name
  role               = "roles/iam.workloadIdentityUser"
  member             = "principal://iam.googleapis.com/${google_iam_workload_identity_pool.images[each.key].name}/subject/${each.value.repository_id}"
}

output "actions_provider" {
  value = try(google_iam_workload_identity_pool_provider.github["images"].name, null)
}

output "image_builder" {
  value = local.gcp.image_builder
}
