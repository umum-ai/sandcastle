# The shared states var.read_state lists (PRD §12): read on each state's
# object alone, `<prefix>/default.tfstate` of the gcs backend, to the
# identities that judge and run, serve (the reconcile job runs as it too)
# and the deployer. No write, nothing on the bucket's other objects: the
# objects.list a bucket-level call checks is on the bucket, which the
# condition never matches. The bucket needs uniform access (IAM conditions).

locals {
  # each listed state: its bucket and its object
  read_state = {
    for s in var.read_state : s => {
      bucket = regex("^gs://([^/]+)/", s)[0]
      object = "${regex("^gs://[^/]+/(.+)$", s)[0]}/default.tfstate"
    }
  }
}

resource "google_storage_bucket_iam_member" "service_read_state" {
  for_each = local.read_state
  bucket   = each.value.bucket
  role     = "roles/storage.objectViewer"
  member   = google_service_account.service.member
  condition {
    title       = "read-state"
    description = "The listed state's object alone."
    expression  = "resource.name == \"projects/_/buckets/${each.value.bucket}/objects/${each.value.object}\""
  }
}

resource "google_storage_bucket_iam_member" "deployer_read_state" {
  for_each = local.read_state
  bucket   = each.value.bucket
  role     = "roles/storage.objectViewer"
  member   = google_service_account.deployer.member
  condition {
    title       = "read-state"
    description = "The listed state's object alone."
    expression  = "resource.name == \"projects/_/buckets/${each.value.bucket}/objects/${each.value.object}\""
  }
  lifecycle {
    # the buckets' names derive from the prefix and the project's number,
    # which a variable's validation cannot see
    precondition {
      condition     = !contains(values(local.buckets), each.value.bucket)
      error_message = "read_state: ${each.key} is in a bucket the instance writes (the stagings' state, the Store or the build source), never a shared state's."
    }
  }
}
