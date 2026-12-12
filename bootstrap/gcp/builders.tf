# Service images. The existing Cloud Build path also exports assets.
variable "image_builder" {
  type    = string
  default = "github_actions"
  validation {
    condition     = contains(["github_actions", "gcp_cloud_build"], var.image_builder)
    error_message = "image_builder must be github_actions or gcp_cloud_build. Buildx needs a Docker host."
  }
}

variable "github_actions" {
  description = "Trusted workflow pin and GHCR organization package. Supply the two credentials separately in Secret Manager."
  type = object({
    repository    = string
    tag           = string
    commit        = string
    package       = string
    build_secrets = optional(list(string), [])
  })
  default = null
}

variable "previous_actions" {
  description = "Retain previous workflow pins or packages until every old staging and claim is gone."
  type = list(object({
    repository    = string
    tag           = string
    commit        = string
    package       = string
    build_secrets = optional(list(string), [])
  }))
  default = []
}

locals {
  actions_mount = "/secrets/image-builder"
  actions = var.github_actions == null ? null : merge(var.github_actions, {
    credentials = local.actions_mount
  })
  google_build = {
    project            = var.project
    region             = var.region
    source_bucket      = local.gcp.source_bucket
    images_repository  = local.gcp.images_repository
    builder_account    = local.gcp.builder_account
    build_secrets      = var.build_secrets
    build_token_secret = local.gcp.build_token_secret
  }
  builder = {
    provider        = var.image_builder
    github_actions  = local.actions
    gcp_cloud_build = local.google_build
    previous = concat(
      [for pin in var.previous_actions : { github_actions = merge(pin, { credentials = local.actions_mount }) }],
      var.image_builder == "gcp_cloud_build" && local.actions != null ? [{ github_actions = local.actions }] : [],
      var.image_builder == "github_actions" ? [{ provider = "gcp_cloud_build", gcp_cloud_build = local.google_build }] : [],
    )
  }
  action_credentials = {
    for name in ["dispatch", "packages"] : name => "${var.prefix}-actions-${name}"
    if var.github_actions != null || length(var.previous_actions) != 0
  }
}

# Operator-created secrets. No values in tfvars, state, workflow inputs or
# Cloud Run overrides. Only the converge job dispatches and cleans images.
resource "google_secret_manager_secret_iam_member" "image_builder" {
  for_each  = local.action_credentials
  project   = var.project
  secret_id = each.value
  role      = "roles/secretmanager.secretAccessor"
  member    = google_service_account.deployer.member
}
