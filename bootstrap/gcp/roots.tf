# The long-lived roots (PRD §14): the roots identity, its grants, the Cloud
# Run job of their runs and the service's grants on it. The deployer gets
# nothing here: it cannot run as this identity, run its job, write its
# records (identities.tf) or reach a root's state.

locals {
  # the roots job's size: the converge job's unless it has its own
  roots_cpu    = coalesce(var.roots_cpu, var.converge_cpu)
  roots_memory = coalesce(var.roots_memory, var.converge_memory)
  # each listed state: its bucket and what its objects' names begin with; the
  # / at the end keeps `net` from opening `net-2`
  root_states = {
    for s in distinct(var.root_states) : s => {
      bucket = regex("^gs://([^/]+)/", s)[0]
      prefix = "${regex("^gs://[^/]+/(.+)$", s)[0]}/"
    }
  }
}

resource "google_service_account" "roots" {
  account_id   = "${var.prefix}-roots"
  display_name = "Sandcastle roots"
  description  = local.owner
  depends_on   = [google_project_service.api]
}

# --- roots (the roots job) ---

# Reads and writes what is under each listed state's prefix, the gcs
# backend's lock `<prefix>/default.tflock` among it. The bucket needs uniform
# access (IAM conditions).
resource "google_storage_bucket_iam_member" "roots_state" {
  for_each = local.root_states
  bucket   = each.value.bucket
  role     = "roles/storage.objectUser"
  member   = google_service_account.roots.member
  condition {
    title       = "root-state"
    description = "The objects under the listed root state's prefix alone."
    expression  = "resource.name.startsWith(\"projects/_/buckets/${each.value.bucket}/objects/${each.value.prefix}\")"
  }
  lifecycle {
    # the buckets' names derive from the prefix and the project's number,
    # which a variable's validation cannot see
    precondition {
      condition     = !contains(values(local.buckets), each.value.bucket)
      error_message = "root_states: ${each.key} is in a bucket of the instance's own (the stagings' state, the Store or the build source), never a root's state's."
    }
    precondition {
      condition     = alltrue([for s in values(local.read_state) : !(s.bucket == each.value.bucket && startswith(s.object, each.value.prefix))])
      error_message = "read_state: a source lies inside ${each.key} of root_states: serve and the deployer would read a root's state."
    }
  }
}

# Lists each such bucket's objects, as the gcs backend does at init. Listing
# is checked on the bucket; no object has the bucket's name, so this reads
# none.
resource "google_storage_bucket_iam_member" "roots_state_list" {
  for_each = toset([for s in values(local.root_states) : s.bucket])
  bucket   = each.value
  role     = "roles/storage.objectViewer"
  member   = google_service_account.roots.member
  condition {
    title       = "list-root-states"
    description = "The bucket itself (listing), no object of it."
    expression  = "resource.name == \"projects/_/buckets/${each.value}\""
  }
}

# Reads the whole Store.
resource "google_storage_bucket_iam_member" "roots_store_read" {
  bucket = google_storage_bucket.bucket["store"].name
  role   = "roles/storage.objectViewer"
  member = google_service_account.roots.member
}

# Writes in the Store the runs' records alone (sandcastle-core's
# roots/keys.rs, RUNS): never an approval, an admission or a hold.
resource "google_storage_bucket_iam_member" "roots_store_write" {
  bucket = google_storage_bucket.bucket["store"].name
  role   = "roles/storage.objectUser"
  member = google_service_account.roots.member
  condition {
    title       = "root-runs-records"
    description = "Objects under roots/run/ alone."
    expression  = "resource.name.startsWith(\"projects/_/buckets/${local.buckets.store}/objects/roots/run/\")"
  }
}

# Reads the instance settings: no other secret, never the App key.
resource "google_secret_manager_secret_iam_member" "roots_settings" {
  secret_id = google_secret_manager_secret.secret["settings"].id
  role      = "roles/secretmanager.secretAccessor"
  member    = google_service_account.roots.member
}

# Reads the roots job's executions, its own among them.
resource "google_cloud_run_v2_job_iam_member" "roots_reads_roots" {
  count    = local.deployed ? 1 : 0
  name     = google_cloud_run_v2_job.roots[0].name
  location = var.region
  role     = "roles/run.viewer"
  member   = google_service_account.roots.member
}

# Runs the reconcile job as it is: no overrides, which would run anything
# with the App key.
resource "google_cloud_run_v2_job_iam_member" "roots_invokes_reconcile" {
  count    = local.deployed ? 1 : 0
  name     = google_cloud_run_v2_job.reconcile[0].name
  location = var.region
  role     = "roles/run.invoker"
  member   = google_service_account.roots.member
}

# --- service (serve and the reconcile job) ---

# Starts the roots job's executions with their args as overrides.
resource "google_cloud_run_v2_job_iam_member" "service_runs_roots" {
  count    = local.deployed ? 1 : 0
  name     = google_cloud_run_v2_job.roots[0].name
  location = var.region
  role     = "roles/run.jobsExecutorWithOverrides"
  member   = google_service_account.service.member
}

# Reads and lists them, as the converge job's (identities.tf).
resource "google_cloud_run_v2_job_iam_member" "service_reads_roots" {
  count    = local.deployed ? 1 : 0
  name     = google_cloud_run_v2_job.roots[0].name
  location = var.region
  role     = "roles/run.viewer"
  member   = google_service_account.service.member
}

# --- the job ---

# The roots' executions: one task, never retried (a retry is a new execution
# serve decides on); its real args come as overrides of each execution.
resource "google_cloud_run_v2_job" "roots" {
  count               = local.deployed ? 1 : 0
  name                = local.roots_job
  location            = var.region
  deletion_protection = false
  template {
    task_count = 1
    template {
      service_account = google_service_account.roots.email
      max_retries     = 0
      # room for a long apply: one cut short leaves its state locked
      timeout = "21600s"
      containers {
        image = var.image
        args  = ["root-run", "--settings", "/secrets/settings/settings.yaml"]
        resources {
          limits = {
            cpu    = local.roots_cpu
            memory = local.roots_memory
          }
        }
        volume_mounts {
          name       = "settings"
          mount_path = "/secrets/settings"
        }
      }
      volumes {
        name = "settings"
        secret {
          secret       = google_secret_manager_secret.secret["settings"].secret_id
          default_mode = 256
          items {
            version = google_secret_manager_secret_version.secret["settings"].version
            path    = "settings.yaml"
          }
        }
      }
    }
  }
  depends_on = [google_secret_manager_secret_iam_member.roots_settings]
}
