# The instance's own Cloud Run resources (serve, the converge, reconcile and
# roots jobs) carry the tag <project>/<prefix>-instance = own, which the
# deployer's Cloud Run grant excludes (identities.tf). IAM conditions tell
# Cloud Run services and jobs apart by their tags (resource.matchTag holds
# for every resource that takes tags, Cloud Run's services and jobs among
# them), never by their names (resource.name lists no Cloud Run type). The
# key is the project's own; tag keys take no labels, its description is the
# owner (as a schedule's).
resource "google_tags_tag_key" "instance" {
  parent      = "projects/${var.project}"
  short_name  = "${var.prefix}-instance"
  description = local.owner
  depends_on  = [google_project_service.api]
}

resource "google_tags_tag_value" "own" {
  parent      = google_tags_tag_key.instance.id
  short_name  = "own"
  description = "The instance's own Cloud Run service and jobs."
}

# Bound to each in its region once it exists. The deployer cannot take a
# binding off: that needs its permissions on the tagged resource, which the
# condition withholds, and tagUser on the value, which it lacks.
resource "google_tags_location_tag_binding" "own" {
  for_each   = local.deployed ? local.own_run : {}
  parent     = "//run.googleapis.com/projects/${var.project}/locations/${var.region}/${each.value}"
  tag_value  = google_tags_tag_value.own.id
  location   = var.region
  depends_on = [google_cloud_run_v2_service.serve, google_cloud_run_v2_job.converge, google_cloud_run_v2_job.reconcile, google_cloud_run_v2_job.roots]
}
