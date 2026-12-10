# The instance's secrets, each the Secret Manager secret <prefix>-<file> of a
# file name of sandcastle-local's secrets.rs (settings: the instance
# settings), mounted by Cloud Run at /secrets/<file>/<file>.

resource "random_bytes" "signing_key" {
  length = 32
}

locals {
  settings = {
    version    = 1
    cloud      = { adapter = "gcp", gcp = local.gcp }
    public_url = local.public_url
    github = {
      url       = var.github_url
      web       = var.github_web
      client_id = var.github_client_id
      bot       = var.github_bot
    }
    clients               = var.clients
    allow_http_client_ids = var.allow_http_client_ids
    control               = { repo = var.control_repo, path = var.control_path }
  }
  # cloud.gcp: the fields of sandcastle-core's GcpCloud, each an output too
  gcp = {
    project            = var.project
    region             = var.region
    secrets            = "/var/lib/sandcastle/secrets"
    store_bucket       = google_storage_bucket.bucket["store"].name
    state_bucket       = google_storage_bucket.bucket["state"].name
    images_repository  = "${local.registry}/${google_artifact_registry_repository.images.repository_id}"
    source_bucket      = google_storage_bucket.bucket["source"].name
    instance           = var.prefix
    converge_job       = local.converge_job
    roots_job          = local.roots_job
    reconcile_job      = local.reconcile_job
    service_account    = google_service_account.service.email
    deployer_account   = google_service_account.deployer.email
    builder_account    = google_service_account.builder.email
    runtime_account    = google_service_account.runtime.email
    roots_account      = google_service_account.roots.email
    env_secrets        = var.env_secrets
    build_secrets      = var.build_secrets
    build_token_secret = google_secret_manager_secret.build_token.secret_id
    read_state         = var.read_state
  }
  # each secret's data, base64: the signing key is 32 raw bytes
  secret_data = {
    "signing-key"              = random_bytes.signing_key.base64
    "github-app-id"            = base64encode(var.github_app_id)
    "github-app-key"           = base64encode(var.github_app_key)
    "github-app-client-secret" = base64encode(var.github_app_client_secret)
    "github-webhook-secret"    = base64encode(var.github_webhook_secret)
    settings                   = base64encode(yamlencode(local.settings))
  }
  # the names of the instance's own secrets, the token secret among them,
  # which neither env_secrets nor build_secrets may name
  own_secrets = concat(
    [for k in keys(local.secret_files) : "${var.prefix}-${k}"],
    ["${var.prefix}-build-token"],
  )
  # the file of each secret's one item in its mount
  secret_files = {
    "signing-key"              = "signing-key"
    "github-app-id"            = "github-app-id"
    "github-app-key"           = "github-app-key"
    "github-app-client-secret" = "github-app-client-secret"
    "github-webhook-secret"    = "github-webhook-secret"
    settings                   = "settings.yaml"
  }
}

resource "google_secret_manager_secret" "secret" {
  for_each  = local.secret_files
  secret_id = "${var.prefix}-${each.key}"
  replication {
    auto {}
  }
  depends_on = [google_project_service.api]
}

resource "google_secret_manager_secret_version" "secret" {
  for_each              = local.secret_files
  secret                = google_secret_manager_secret.secret[each.key].id
  secret_data           = local.secret_data[each.key]
  is_secret_data_base64 = true
}

# The token secret of the builds that name builder-access-token: made with no
# version, each build's token is a version the deployer adds and destroys.
resource "google_secret_manager_secret" "build_token" {
  secret_id = "${var.prefix}-build-token"
  replication {
    auto {}
  }
  depends_on = [google_project_service.api]
}
