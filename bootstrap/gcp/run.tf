# The second step (var.image set): serve's Cloud Run service, the converge
# and reconcile Cloud Run jobs and the Cloud Scheduler job that runs the
# reconcile job, all of the sandcastle image by digest. Each secret is a
# volume of its own at /secrets/<secret>, its one item the file, mode 0400:
# serve's /var/lib/sandcastle/secrets/<file> in the image links to it.

resource "google_cloud_run_v2_service" "serve" {
  count                = local.deployed ? 1 : 0
  name                 = local.serve
  location             = var.region
  deletion_protection  = false
  invoker_iam_disabled = true # public without an allUsers binding, which an org policy may forbid
  template {
    service_account = google_service_account.service.email
    # from zero to one instance, CPU only during requests: on gcp serve runs no
    # reconciler of its own (the scheduled reconcile job is the reconciler)
    scaling {
      min_instance_count = 0
      max_instance_count = 1
    }
    containers {
      image = var.image
      args  = ["serve", "--settings", "/secrets/settings/settings.yaml", "--listen", "0.0.0.0:8080"]
      ports {
        container_port = 8080
      }
      env {
        name  = "SANDCASTLE_APPROVERS"
        value = var.approvers
      }
      resources {
        cpu_idle = true
        limits = {
          cpu    = var.serve_cpu
          memory = var.serve_memory
        }
      }
      startup_probe {
        http_get {
          path = "/v1/health"
        }
      }
      dynamic "volume_mounts" {
        for_each = local.secret_files
        content {
          name       = volume_mounts.key
          mount_path = "/secrets/${volume_mounts.key}"
        }
      }
    }
    dynamic "volumes" {
      for_each = local.secret_files
      content {
        name = volumes.key
        secret {
          secret       = google_secret_manager_secret.secret[volumes.key].secret_id
          default_mode = 256
          items {
            version = google_secret_manager_secret_version.secret[volumes.key].version
            path    = volumes.value
          }
        }
      }
    }
  }
  depends_on = [google_secret_manager_secret_iam_member.service_reads, google_storage_bucket_iam_member.service_store]
}

# converge's executions: one task, never retried (a retry is a new execution
# serve decides on); its real args come as overrides of each execution.
resource "google_cloud_run_v2_job" "converge" {
  count               = local.deployed ? 1 : 0
  name                = local.converge_job
  location            = var.region
  deletion_protection = false
  template {
    task_count = 1
    template {
      service_account = google_service_account.deployer.email
      max_retries     = 0
      # an execution waits on Cloud Build and runs tofu with the google
      # provider (its plugin alone is a few hundred MB in memory).
      # Staging launches override this fallback with limits.hard_timeout.
      # The remover shares this job and keeps the template timeout.
      timeout = "3600s"
      containers {
        image = var.image
        args  = ["converge", "--settings", "/secrets/settings/settings.yaml"]
        resources {
          limits = {
            cpu    = var.converge_cpu
            memory = var.converge_memory
          }
        }
        dynamic "volume_mounts" {
          for_each = local.action_credentials
          content {
            name       = "images-${volume_mounts.key}"
            mount_path = "${local.actions_mount}/${volume_mounts.key}"
          }
        }
        volume_mounts {
          name       = "settings"
          mount_path = "/secrets/settings"
        }
      }
      dynamic "volumes" {
        for_each = local.action_credentials
        content {
          name = "images-${volumes.key}"
          secret {
            secret       = volumes.value
            default_mode = 256
            items {
              version = "latest"
              path    = volumes.key
            }
          }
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
  depends_on = [google_secret_manager_secret_iam_member.deployer_settings, google_secret_manager_secret_iam_member.image_builder]
}

# `sandcastle reconcile`, one pass per execution, as the service identity
# with serve's secrets (it acts as the App: replies, redelivery, tokens of
# the executions it starts): one task, retried once when it fails (the pass
# exits non-zero only when the Store or Google's credentials failed it). Its
# timeout leaves room within the tick's 5 minutes for Cloud Run's delay
# before the retry, which Google sets and the module cannot; a retried pass
# need not end before the next tick.
resource "google_cloud_run_v2_job" "reconcile" {
  count               = local.deployed ? 1 : 0
  name                = local.reconcile_job
  location            = var.region
  deletion_protection = false
  template {
    task_count = 1
    template {
      service_account = google_service_account.service.email
      max_retries     = 1
      timeout         = "180s"
      containers {
        image = var.image
        args  = ["reconcile", "--settings", "/secrets/settings/settings.yaml"]
        env {
          name  = "SANDCASTLE_APPROVERS"
          value = var.approvers
        }
        resources {
          limits = {
            cpu    = var.reconcile_cpu
            memory = var.reconcile_memory
          }
        }
        dynamic "volume_mounts" {
          for_each = local.secret_files
          content {
            name       = volume_mounts.key
            mount_path = "/secrets/${volume_mounts.key}"
          }
        }
      }
      dynamic "volumes" {
        for_each = local.secret_files
        content {
          name = volumes.key
          secret {
            secret       = google_secret_manager_secret.secret[volumes.key].secret_id
            default_mode = 256
            items {
              version = google_secret_manager_secret_version.secret[volumes.key].version
              path    = volumes.value
            }
          }
        }
      }
    }
  }
  depends_on = [google_secret_manager_secret_iam_member.service_reads, google_storage_bucket_iam_member.service_store]
}

# The tick: every 5 minutes, the Run API's run of the reconcile job, called
# with an OAuth token of the service identity (which may only invoke that
# job). A run Google refuses (including a 401) or that gets no answer
# within the attempt's deadline is tried again, the first retry 10 s after a
# 60 s deadline at the latest, the last within 4 minutes of the tick: before
# the next. Scheduler jobs take no labels: the description holds the owner.
resource "google_cloud_scheduler_job" "tick" {
  count            = local.deployed ? 1 : 0
  name             = local.scheduler_job
  region           = var.region
  description      = local.owner
  schedule         = "*/5 * * * *"
  time_zone        = "Etc/UTC"
  attempt_deadline = "60s"
  retry_config {
    retry_count          = 3
    max_retry_duration   = "240s"
    min_backoff_duration = "10s"
    max_backoff_duration = "40s"
    max_doublings        = 2
  }
  http_target {
    http_method = "POST"
    uri         = "https://run.googleapis.com/v2/projects/${var.project}/locations/${var.region}/jobs/${local.reconcile_job}:run"
    oauth_token {
      service_account_email = google_service_account.service.email
      scope                 = "https://www.googleapis.com/auth/cloud-platform"
    }
  }
  depends_on = [google_cloud_run_v2_job_iam_member.service_invokes_reconcile]
}
