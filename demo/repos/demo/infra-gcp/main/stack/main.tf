# Google Cloud's example stack (PRD §9.1): the hello service on Cloud Run by
# its local module ../modules/run, its image by digest (images.hello is the
# complete Artifact Registry reference, <images_repository>/…@sha256:…),
# named and labelled by the instance and the staging, public with the invoker
# check off (no allUsers binding), running as the instance's runtime
# identity; its URL is the module's, given by the sandcastle output. The
# config's env gives the instance (TF_VAR_instance: the stand's prefix, so
# the name starts with it), the project and region, the runtime identity and
# labels of its own (the stand's key label, by which gcp-down.sh finds what a
# staging left). hello's migration is a Cloud Run job of its image, run by
# Sandcastle after the apply (the output's migrate). site is an asset
# bundle, no image: sandcastle pulls its files into a local directory,
# assets.site, which the stack reads and passes into a static web server's
# service on Cloud Run, public, labelled and run as hello is (nothing is
# stored outside the services and the job: no bucket, no other kind).
terraform {
  required_providers {
    google = {
      source  = "hashicorp/google"
      version = "~> 7.0"
    }
  }
}

variable "name" {
  type = string
}

variable "images" {
  type = map(string)
}

# The stack contract's (PRD §9.1): each asset service's directory, site's.
variable "assets" {
  type    = map(string)
  default = {}
}

variable "refs" {
  type = map(string)
}

variable "instance" {
  type = string
}

variable "project" {
  type = string
}

variable "region" {
  type = string
}

variable "service_account" {
  type = string
}

variable "labels" {
  type    = map(string)
  default = {}
}

# An env secret of the config (env_secrets: {TF_VAR_demo_secret: <the
# instance's Secret Manager secret>}), read by Sandcastle for each run. Only
# a digest of it reaches a page (site's proof.html), never the secret itself.
variable "demo_secret" {
  type      = string
  sensitive = true
}

# The config's shared states (read_state: [<the stand's shared state>]):
# Sandcastle reads each before the run and gives the stack, in the config's
# order, the paths of run-local files of their outputs only. The first one's
# output greeting reaches a page (the site's shared.html).
variable "read_state" {
  type    = list(string)
  default = []
}

data "terraform_remote_state" "shared" {
  count   = length(var.read_state) > 0 ? 1 : 0
  backend = "local"
  config = {
    path = var.read_state[0]
  }
}

provider "google" {
  project = var.project
  region  = var.region
}

# The service is the local module ../modules/run, outside this directory:
# the stack's component is this directory with that module (its local
# closure), so a change to the module alone waits for approval again.
module "hello" {
  source          = "../modules/run"
  name            = var.name
  instance        = var.instance
  region          = var.region
  image           = var.images.hello
  sha             = var.refs.hello
  service_account = var.service_account
  labels          = var.labels
}

# site's files, each in an env var of its own, SANDCASTLE_ASSET_<n> =
# "<path in base64> <contents in base64>", which the container writes into
# its static server's document root (/www) before it serves it on its port.
# Cloud Run takes at most 1000 env vars per container, each at most 32 KB
# (its quotas): the bundle holds at most 1000 files of about 24 KB each. A
# change of the files (another bundle) is a new revision.
locals {
  site_files = tolist(fileset(var.assets.site, "**"))
  # the first 12 hex of the secret's SHA-256: derived, so no longer sensitive
  demo_proof = nonsensitive(substr(sha256(var.demo_secret), 0, 12))
  # the first shared state's greeting (read_state, above)
  shared_greeting = length(var.read_state) > 0 ? data.terraform_remote_state.shared[0].outputs.greeting : "no shared state"
}

resource "google_cloud_run_v2_service" "site" {
  name                 = "${var.instance}-${var.name}-site"
  location             = var.region
  deletion_protection  = false
  invoker_iam_disabled = true
  ingress              = "INGRESS_TRAFFIC_ALL"
  labels               = merge(var.labels, { sandcastle = var.name, "sandcastle-instance" = var.instance })

  template {
    service_account = var.service_account

    scaling {
      max_instance_count = 1
    }

    containers {
      image   = "mirror.gcr.io/library/busybox:1.37"
      command = ["sh", "-c"]
      args = [<<-EOT
        mkdir -p /www
        env | sed -n 's/^SANDCASTLE_ASSET_[0-9]*=//p' | while read -r path data; do
          file="/www/$(echo "$path" | base64 -d)"
          mkdir -p "$(dirname "$file")"
          echo "$data" | base64 -d > "$file"
        done
        exec httpd -f -p 8080 -h /www
      EOT
      ]

      ports {
        container_port = 8080
      }

      dynamic "env" {
        for_each = local.site_files
        content {
          name  = "SANDCASTLE_ASSET_${env.key}"
          value = "${base64encode(env.value)} ${filebase64("${var.assets.site}/${env.value}")}"
        }
      }

      # one more file of the same form, after the bundle's: proof.html
      env {
        name  = "SANDCASTLE_ASSET_${length(local.site_files)}"
        value = "${base64encode("proof.html")} ${base64encode("<p>proof: ${local.demo_proof}</p>\n")}"
      }

      # and shared.html, the shared state's greeting
      env {
        name  = "SANDCASTLE_ASSET_${length(local.site_files) + 1}"
        value = "${base64encode("shared.html")} ${base64encode("<p>shared: ${local.shared_greeting}</p>\n")}"
      }
    }
  }
}

# hello's migration: a Cloud Run job of hello's image running its
# /migrate.sh, which Sandcastle runs after every apply and before the probes
# (the output's migrate gives it by its short name, resolved in the
# instance's project and region). Named and labelled by the instance and the
# staging as the services are: Sandcastle runs a job only with both labels,
# destroy removes it and its verification finds it if left. No deletion
# protection, so that destroy can; max_retries = 0, so that a failing
# migration runs once. It runs as the runtime identity.
resource "google_cloud_run_v2_job" "hello_migrate" {
  name                = "${var.instance}-${var.name}-hello-migrate"
  location            = var.region
  deletion_protection = false
  labels              = merge(var.labels, { sandcastle = var.name, "sandcastle-instance" = var.instance })

  template {
    template {
      service_account = var.service_account
      max_retries     = 0

      containers {
        image   = var.images.hello
        command = ["sh", "/migrate.sh"]

        env {
          name  = "SANDCASTLE_SHA"
          value = var.refs.hello
        }
      }
    }
  }
}

# hello's probe requires its pinned SHA; site's, its page built for this
# staging (its name), its proof.html and its shared.html.
output "sandcastle" {
  value = {
    urls    = { hello = module.hello.uri, site = google_cloud_run_v2_service.site.uri }
    migrate = [google_cloud_run_v2_job.hello_migrate.name]
    probes = [
      {
        url      = "${module.hello.uri}/"
        status   = [200]
        contains = var.refs.hello
        timeout  = "60s"
      },
      {
        url      = "${google_cloud_run_v2_service.site.uri}/"
        status   = [200]
        contains = "Assets of ${var.name}"
        timeout  = "60s"
      },
      {
        url      = "${google_cloud_run_v2_service.site.uri}/proof.html"
        status   = [200]
        contains = local.demo_proof
        timeout  = "60s"
      },
      {
        url      = "${google_cloud_run_v2_service.site.uri}/shared.html"
        status   = [200]
        contains = local.shared_greeting
        timeout  = "60s"
      },
    ]
  }
}
