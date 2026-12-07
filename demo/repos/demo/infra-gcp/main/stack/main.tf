# Google Cloud's example stack (PRD §9.1): the hello service on Cloud Run,
# its image by digest (images.hello is the complete Artifact Registry
# reference, <images_repository>/…@sha256:…), named and labelled by the
# instance and the staging, public with the invoker check off (no allUsers
# binding), running as the instance's runtime identity. The config's env
# gives the instance (TF_VAR_instance: the stand's prefix, so the name starts
# with it), the project and region, the runtime identity and labels of its
# own (the stand's key label, by which gcp-down.sh finds what a staging left).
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

# The stack contract's (PRD §9.1): no service of this stack exports assets,
# the runner gives it {}.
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

provider "google" {
  project = var.project
  region  = var.region
}

# The prefix has a fixed length (sc- and 8 hex), so no two pairs of an
# instance and a staging give one name.
resource "google_cloud_run_v2_service" "hello" {
  name                 = "${var.instance}-${var.name}-hello"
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
      image = var.images.hello

      ports {
        container_port = 8080
      }

      env {
        name  = "SANDCASTLE_SHA"
        value = var.refs.hello
      }
    }
  }
}

output "sandcastle" {
  value = {
    urls = { hello = google_cloud_run_v2_service.hello.uri }
    probes = [
      {
        url      = "${google_cloud_run_v2_service.hello.uri}/"
        status   = [200]
        contains = var.refs.hello
        timeout  = "60s"
      },
    ]
  }
}
