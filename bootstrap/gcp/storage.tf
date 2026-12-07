# The buckets and the Artifact Registry repositories. Every bucket has soft
# delete off, so no object outlives its removal, and uniform access, which
# the deployer's IAM condition on the Store's bucket needs.

locals {
  buckets = {
    # the Store: records, bundles and the app-only trust/ and config/
    store = "${var.prefix}-store-${local.number}"
    # the stagings' IaC states
    state = "${var.prefix}-state-${local.number}"
    # where `gcloud builds submit --gcs-source-staging-dir=gs://<it>/source` stages sources
    source = "${var.prefix}-source-${local.number}"
  }
}

resource "google_storage_bucket" "bucket" {
  for_each                    = local.buckets
  name                        = each.value
  location                    = var.region
  uniform_bucket_level_access = true
  public_access_prevention    = "enforced"
  force_destroy               = true
  soft_delete_policy {
    retention_duration_seconds = 0
  }
  depends_on = [google_project_service.api]
}

# The stagings' images.
resource "google_artifact_registry_repository" "images" {
  repository_id = "${var.prefix}-images"
  location      = var.region
  format        = "DOCKER"
  depends_on    = [google_project_service.api]
}

# The instance's own image, the sandcastle binary.
resource "google_artifact_registry_repository" "instance" {
  repository_id = "${var.prefix}-instance"
  location      = var.region
  format        = "DOCKER"
  depends_on    = [google_project_service.api]
}
