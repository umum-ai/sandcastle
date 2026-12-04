# The `hello` service's own module (config `services.hello.module`), laid out
# by sandcastle at `svc/hello` beside the stack: its container, labelled with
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

resource "docker_container" "hello" {
  # `.` occurs in neither the instance key nor a staging name, so no two
  # (instance, name) pairs give the same container name.
  name  = "sandcastle-${var.instance}.${var.name}-hello"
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
  health = "http://${var.host}:${docker_container.hello.ports[0].external}/health"
}

output "url" {
  value = local.health
}

output "probe" {
  value = { url = local.health, status = [200], timeout = "5s" }
}
