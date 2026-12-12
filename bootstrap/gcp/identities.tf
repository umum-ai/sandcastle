# Grant the service, deployer, builder and runtime access at the narrowest
# resource that supports each role. The roots identity has its own grants in roots.tf.

resource "google_service_account" "service" {
  account_id   = "${var.prefix}-service"
  display_name = "Sandcastle serve"
  description  = local.owner
  depends_on   = [google_project_service.api]
}

resource "google_service_account" "deployer" {
  account_id   = "${var.prefix}-deployer"
  display_name = "Sandcastle converge"
  description  = local.owner
  depends_on   = [google_project_service.api]
}

resource "google_service_account" "builder" {
  account_id   = "${var.prefix}-builder"
  display_name = "Sandcastle Cloud Build"
  description  = local.owner
  depends_on   = [google_project_service.api]
}

# runtime: the stagings' services run as it; it holds no right of its own.
resource "google_service_account" "runtime" {
  account_id   = "${var.prefix}-runtime"
  display_name = "Sandcastle stagings"
  description  = local.owner
  depends_on   = [google_project_service.api]
}

# --- service (serve) ---

# Starts the converge job's executions with their args as overrides.
resource "google_cloud_run_v2_job_iam_member" "service_runs_converge" {
  count    = local.deployed ? 1 : 0
  name     = google_cloud_run_v2_job.converge[0].name
  location = var.region
  role     = "roles/run.jobsExecutorWithOverrides"
  member   = google_service_account.service.member
}

# Reads and lists the converge job's executions (run.executions.get and
# .list, which the executor role lacks): a launch's liveness and the
# execution of a launch its record does not name.
resource "google_cloud_run_v2_job_iam_member" "service_reads_converge" {
  count    = local.deployed ? 1 : 0
  name     = google_cloud_run_v2_job.converge[0].name
  location = var.region
  role     = "roles/run.viewer"
  member   = google_service_account.service.member
}

# The Cloud Scheduler's tick calls the reconcile job's run with the service
# identity's token: invocation on that job alone (the job runs as it too).
resource "google_cloud_run_v2_job_iam_member" "service_invokes_reconcile" {
  count    = local.deployed ? 1 : 0
  name     = google_cloud_run_v2_job.reconcile[0].name
  location = var.region
  role     = "roles/run.invoker"
  member   = google_service_account.service.member
}

# Reads every instance secret, the App key among them.
resource "google_secret_manager_secret_iam_member" "service_reads" {
  for_each  = google_secret_manager_secret.secret
  secret_id = each.value.id
  role      = "roles/secretmanager.secretAccessor"
  member    = google_service_account.service.member
}

# The adopter's secrets var.env_secrets and var.build_secrets name: their
# metadata (the state of the latest version) and never a value, each secret
# alone, one grant for a name in both lists.
resource "google_secret_manager_secret_iam_member" "service_env_secrets" {
  for_each  = toset(concat(var.env_secrets, var.build_secrets))
  project   = var.project
  secret_id = each.value
  role      = "roles/secretmanager.viewer"
  member    = google_service_account.service.member
}

# Writes the whole Store, trust/ and config/ (the app-only area) among it.
resource "google_storage_bucket_iam_member" "service_store" {
  bucket = google_storage_bucket.bucket["store"].name
  role   = "roles/storage.objectAdmin"
  member = google_service_account.service.member
}

# Reads the stagings' state locks, which unlock reads.
resource "google_storage_bucket_iam_member" "service_state_read" {
  bucket = google_storage_bucket.bucket["state"].name
  role   = "roles/storage.objectViewer"
  member = google_service_account.service.member
}

# --- deployer (the converge job) ---

# Reads the whole Store.
resource "google_storage_bucket_iam_member" "deployer_store_read" {
  bucket = google_storage_bucket.bucket["store"].name
  role   = "roles/storage.objectViewer"
  member = google_service_account.deployer.member
}

# Writes the Store but what no converge execution writes: the trust area
# (trust/ and config/) and the replies, serve's alone, and the records of the
# long-lived roots (sandcastle-core's roots/keys.rs, RECORDS).
resource "google_storage_bucket_iam_member" "deployer_store_write" {
  bucket = google_storage_bucket.bucket["store"].name
  role   = "roles/storage.objectAdmin"
  member = google_service_account.deployer.member
  condition {
    title       = "not-trust-roots-replies"
    description = "Objects outside trust/, config/, roots/ and replies/."
    expression  = "!resource.name.startsWith(\"projects/_/buckets/${local.buckets.store}/objects/trust/\") && !resource.name.startsWith(\"projects/_/buckets/${local.buckets.store}/objects/config/\") && !resource.name.startsWith(\"projects/_/buckets/${local.buckets.store}/objects/roots/\") && !resource.name.startsWith(\"projects/_/buckets/${local.buckets.store}/objects/replies/\")"
  }
}

# Reads and writes the stagings' IaC states and their locks.
resource "google_storage_bucket_iam_member" "deployer_state" {
  bucket = google_storage_bucket.bucket["state"].name
  role   = "roles/storage.objectAdmin"
  member = google_service_account.deployer.member
}

# Stages and removes the contexts of the stagings' builds.
resource "google_storage_bucket_iam_member" "deployer_source" {
  bucket = google_storage_bucket.bucket["source"].name
  role   = "roles/storage.objectUser"
  member = google_service_account.deployer.member
}

# Reads the instance settings. The optional dispatch grant is in github_actions.tf.
resource "google_secret_manager_secret_iam_member" "deployer_settings" {
  secret_id = google_secret_manager_secret.secret["settings"].id
  role      = "roles/secretmanager.secretAccessor"
  member    = google_service_account.deployer.member
}

# Reads the values of the adopter's secrets var.env_secrets name, each secret
# alone. Never an instance secret: the plan fails if one is named.
resource "google_secret_manager_secret_iam_member" "deployer_env_secrets" {
  for_each  = toset(var.env_secrets)
  project   = var.project
  secret_id = each.value
  role      = "roles/secretmanager.secretAccessor"
  member    = google_service_account.deployer.member
  lifecycle {
    precondition {
      condition     = !contains(local.own_secrets, each.value)
      error_message = "env_secrets: ${each.value} is one of the instance's own secrets (<prefix>-<file> or <prefix>-build-token), which no staging may name."
    }
  }
}

# Looks up the metadata of the adopter's secrets var.build_secrets name, each
# secret alone (the check of a build secret before a build). Never an
# instance secret: the plan fails if one is named.
resource "google_secret_manager_secret_iam_member" "deployer_build_secrets" {
  for_each  = toset(var.build_secrets)
  project   = var.project
  secret_id = each.value
  role      = "roles/secretmanager.viewer"
  member    = google_service_account.deployer.member
  lifecycle {
    precondition {
      condition     = !contains(local.own_secrets, each.value)
      error_message = "build_secrets: ${each.value} is one of the instance's own secrets (<prefix>-<file> or <prefix>-build-token), which no staging may name."
    }
  }
}

# Adds and destroys the versions of the token secret, which carry a build's
# minted builder token, on that secret alone.
resource "google_secret_manager_secret_iam_member" "deployer_build_token" {
  secret_id = google_secret_manager_secret.build_token.id
  role      = "roles/secretmanager.secretVersionManager"
  member    = google_service_account.deployer.member
}

# Mints access tokens of the builder (iamcredentials generateAccessToken),
# on that account alone.
resource "google_service_account_iam_member" "deployer_mints_builder_token" {
  service_account_id = google_service_account.builder.name
  role               = "roles/iam.serviceAccountTokenCreator"
  member             = google_service_account.deployer.member
}

# Submits the stagings' builds (Cloud Build), finds them again by tag (the
# sweeper's find of a builds/ claim).
resource "google_project_iam_member" "deployer" {
  for_each = toset(["roles/cloudbuild.builds.editor"])
  project  = var.project
  role     = each.value
  member   = google_service_account.deployer.member
}

# Deploys the stagings' Cloud Run services, but never touches the instance's
# own service and jobs: it cannot update them, run them with overrides (the
# reconcile job runs with the App key, the roots job as the roots
# identity), delete them or change their IAM. The condition excludes resources
# carrying the instance's tag (tags.tf). Staging services have no such tag.
resource "google_project_iam_member" "deployer_run" {
  project = var.project
  role    = "roles/run.admin"
  member  = google_service_account.deployer.member
  condition {
    title       = "not-the-instance"
    description = "Not what carries the instance's tag: serve, the converge, reconcile and roots jobs."
    expression  = "!resource.matchTagId('${google_tags_tag_key.instance.id}', '${google_tags_tag_value.own.id}')"
  }
}

# Reads every Cloud Run resource, the instance's own among them: reads only.
# Their executions too, which inherit their job's tag and so are outside the
# grant above (verified by the contract_job_tag check).
resource "google_project_iam_member" "deployer_run_reads" {
  project = var.project
  role    = "roles/run.viewer"
  member  = google_service_account.deployer.member
}

# Runs builds as builder and deploys services that run as runtime.
resource "google_service_account_iam_member" "deployer_acts_as" {
  for_each           = { builder = google_service_account.builder.name, runtime = google_service_account.runtime.name }
  service_account_id = each.value
  role               = "roles/iam.serviceAccountUser"
  member             = google_service_account.deployer.member
}

# Pushes the stagings' images and removes them (tags and versions: the
# sweeper's removals run in a converge execution), on that repository alone.
resource "google_artifact_registry_repository_iam_member" "deployer_images" {
  repository = google_artifact_registry_repository.images.name
  location   = var.region
  role       = "roles/artifactregistry.repoAdmin"
  member     = google_service_account.deployer.member
}

# --- builder (Cloud Build and optional GitHub Actions) ---

# Pushes the stagings' images.
resource "google_artifact_registry_repository_iam_member" "builder" {
  for_each   = { images = google_artifact_registry_repository.images.name }
  repository = each.value
  location   = var.region
  role       = "roles/artifactregistry.writer"
  member     = google_service_account.builder.member
}

# Reads the sources staged for its builds.
resource "google_storage_bucket_iam_member" "builder_source" {
  bucket = google_storage_bucket.bucket["source"].name
  role   = "roles/storage.objectViewer"
  member = google_service_account.builder.member
}

# Writes its builds' logs (CLOUD_LOGGING_ONLY).
resource "google_project_iam_member" "builder_logs" {
  project = var.project
  role    = "roles/logging.logWriter"
  member  = google_service_account.builder.member
}

# Reads the values of the adopter's secrets var.build_secrets name, each
# secret alone (the build's fetch step runs as builder).
resource "google_secret_manager_secret_iam_member" "builder_build_secrets" {
  for_each  = toset(var.build_secrets)
  project   = var.project
  secret_id = each.value
  role      = "roles/secretmanager.secretAccessor"
  member    = google_service_account.builder.member
}

# Reads the version of the token secret the deployer adds for a build.
resource "google_secret_manager_secret_iam_member" "builder_build_token" {
  secret_id = google_secret_manager_secret.build_token.id
  role      = "roles/secretmanager.secretAccessor"
  member    = google_service_account.builder.member
}
