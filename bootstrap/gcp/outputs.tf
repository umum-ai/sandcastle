# cloud.gcp of the settings, key by key, and public_url.

output "project" {
  value = local.gcp.project
}

output "region" {
  value = local.gcp.region
}

output "secrets" {
  value = local.gcp.secrets
}

output "store_bucket" {
  value = local.gcp.store_bucket
}

output "state_bucket" {
  value = local.gcp.state_bucket
}

output "images_repository" {
  value = local.gcp.images_repository
}

output "env_secrets" {
  value = local.gcp.env_secrets
}

output "build_secrets" {
  value = local.gcp.build_secrets
}

output "build_token_secret" {
  value = local.gcp.build_token_secret
}

output "read_state" {
  value = local.gcp.read_state
}

# The value of the label sandcastle-instance on what the instance makes.
output "instance" {
  value = local.gcp.instance
}

output "converge_job" {
  value = local.gcp.converge_job
}

# The Cloud Run job of the long-lived roots' runs.
output "roots_job" {
  value = local.gcp.roots_job
}

output "service_account" {
  value = local.gcp.service_account
}

# The converge identity.
output "deployer_account" {
  value = local.gcp.deployer_account
}

output "builder_account" {
  value = local.gcp.builder_account
}

output "runtime_account" {
  value = local.gcp.runtime_account
}

output "roots_account" {
  value = local.gcp.roots_account
}

output "public_url" {
  value = local.public_url
}

# What the stand needs besides.

output "serve_url" {
  description = "serve's Cloud Run URL as Cloud Run gives it (null in the first step)."
  value       = one(google_cloud_run_v2_service.serve[*].uri)
}

output "instance_repository" {
  description = "Where the stand copies the sandcastle image from ghcr, by its digest."
  value       = "${local.registry}/${google_artifact_registry_repository.instance.repository_id}"
}

output "source_bucket" {
  description = "The bucket the stagings' build contexts are staged in for Cloud Build."
  value       = local.gcp.source_bucket
}

output "app_key_secret" {
  description = "The App key's secret id, which the converge identity cannot read."
  value       = google_secret_manager_secret.secret["github-app-key"].secret_id
}

output "project_number" {
  value = local.number
}

output "reconcile_job" {
  description = "The Cloud Run job of `sandcastle reconcile`."
  value       = local.gcp.reconcile_job
}

output "scheduler_job" {
  description = "The Cloud Scheduler job that runs the reconcile job every 5 minutes."
  value       = local.scheduler_job
}

# The sizes the module deploys (the stand prints them).

output "serve_cpu" {
  value = var.serve_cpu
}

output "serve_memory" {
  value = var.serve_memory
}

output "reconcile_cpu" {
  value = var.reconcile_cpu
}

output "reconcile_memory" {
  value = var.reconcile_memory
}

output "converge_cpu" {
  value = var.converge_cpu
}

output "converge_memory" {
  value = var.converge_memory
}

output "roots_cpu" {
  value = local.roots_cpu
}

output "roots_memory" {
  value = local.roots_memory
}
