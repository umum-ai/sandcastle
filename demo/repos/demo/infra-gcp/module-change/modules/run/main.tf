# module-change: this line alone differs from main (the stand's /_stand/…/default-branch moves demo/infra-gcp here).
# One staging's service on Cloud Run (the example stack's local module): the
# image by its complete reference, named and labelled by the instance and the
# staging, public with the invoker check off (no allUsers binding), running
# as the instance's runtime identity, removable by a destroy.
terraform {
  required_providers {
    google = {
      source = "hashicorp/google"
    }
  }
}

variable "name" {
  type = string
}

variable "instance" {
  type = string
}

variable "region" {
  type = string
}

# <images_repository>/…@sha256:…
variable "image" {
  type = string
}

variable "sha" {
  type = string
}

variable "service_account" {
  type = string
}

variable "labels" {
  type = map(string)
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
      image = var.image

      ports {
        container_port = 8080
      }

      env {
        name  = "SANDCASTLE_SHA"
        value = var.sha
      }
    }
  }
}

output "uri" {
  value = google_cloud_run_v2_service.hello.uri
}
