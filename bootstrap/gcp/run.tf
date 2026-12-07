# The second step (var.image set): serve's Cloud Run service and the converge
# Cloud Run job, both of the sandcastle image by digest. Each secret is a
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
    # one instance, CPU always allocated: its in-process reconciler passes run between requests
    scaling {
      min_instance_count = 1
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
        cpu_idle = false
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
      # provider (its plugin alone is a few hundred MB in memory)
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
  depends_on = [google_secret_manager_secret_iam_member.deployer_settings]
}
