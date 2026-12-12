# The instance's secrets, each the Secret Manager secret <prefix>-<file> of a
# file name of sandcastle-local's secrets.rs (settings: the instance
# settings), mounted by Cloud Run at /secrets/<file>/<file>.

resource "random_bytes" "signing_key" {
  length = 32
}

locals {
  settings = {
    version    = 1
    builder    = local.builder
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
    "link-password"            = var.link_password == null ? null : base64encode(var.link_password)
  }
  # the names of the instance's own secrets, the token secret among them and
  # the link password's also while it is unset, which neither env_secrets nor
  # build_secrets may name
  own_secrets = concat(
    [for k in keys(local.own_files) : "${var.prefix}-${k}"],
    ["${var.prefix}-build-token", "${var.prefix}-actions-dispatch", "${var.prefix}-actions-packages"],
  )
  # whether the instance has a link password, which shows nothing of it: a
  # sensitive value cannot drive a for_each
  has_link_password = nonsensitive(var.link_password != null)
  # the secrets the instance has, each with its file
  secret_files = { for k, file in local.own_files : k => file if k != "link-password" || local.has_link_password }
  # the file of each secret's one item in its mount
  own_files = {
    "signing-key"              = "signing-key"
    "github-app-id"            = "github-app-id"
    "github-app-key"           = "github-app-key"
    "github-app-client-secret" = "github-app-client-secret"
    "github-webhook-secret"    = "github-webhook-secret"
    settings                   = "settings.yaml"
    "link-password"            = "link-password"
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
  lifecycle {
    precondition {
      condition     = var.image_builder != "github_actions" || var.github_actions != null
      error_message = "Set github_actions with the trusted workflow and package, or explicitly select image_builder = \"gcp_cloud_build\"."
    }
  }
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
