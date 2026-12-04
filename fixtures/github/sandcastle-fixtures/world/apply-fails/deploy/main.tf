# The `world` service's own module (config `services.world.module`), laid out
# by sandcastle at `svc/world` beside the stack: its container, labelled with
# the staging and the owning instance, its URL and its probe.

terraform {
  required_providers {
    docker = { source = "kreuzwerker/docker", version = "~> 3.6" }
  }
}

variable "name" {
  type = string
}

variable "instance" {
  type = string
}

variable "host" {
  type = string
}

variable "image" {
  type = string
}

variable "sha" {
  type        = string
  description = "The commit SHA the staging pinned; the container reports it on /health."
}

resource "docker_container" "world" {
  # `.` occurs in neither the instance key nor a staging name, so no two
  # (instance, name) pairs give the same container name.
  name  = "sandcastle-${var.instance}.${var.name}-world"
  image = var.image
  env   = ["SANDCASTLE_SHA=${var.sha}"]

  ports {
    internal = 8080
  }

  labels {
    label = "sandcastle"
    value = var.name
  }

  labels {
    label = "sandcastle-instance"
    value = var.instance
  }
}

locals {
  health = "http://${var.host}:${docker_container.world.ports[0].external}/health"
}

# This branch's module fails on apply once its labelled container exists.
resource "terraform_data" "fails" {
  depends_on = [docker_container.world]

  provisioner "local-exec" {
    command = "echo 'apply-fails: this step fails on purpose' >&2; exit 4"
  }
}

output "url" {
  value = local.health
}

output "probe" {
  value = { url = local.health, status = [200], timeout = "5s" }
}
