# The `hello` service's own module (config `services.hello.module`), laid out
# by sandcastle at `svc/hello` beside the stack: its container, its history
# (a volume shared with the migration jobs), its two migration jobs (created,
# never started by apply: sandcastle runs them in order after each apply),
# all labelled with the staging and the owning instance, its URL and probe.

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
  description = "The commit SHA the staging pinned; the container reports it on / and /health."
}

# `.` occurs in neither the instance key nor a staging name, so no two
# (instance, name) pairs give the same container or volume name.
locals {
  prefix = "sandcastle-${var.instance}.${var.name}-hello"
}

resource "docker_volume" "history" {
  name = "${local.prefix}-history"

  labels {
    label = "sandcastle"
    value = var.name
  }

  labels {
    label = "sandcastle-instance"
    value = var.instance
  }
}

resource "docker_container" "hello" {
  name  = local.prefix
  image = var.image
  env   = ["SANDCASTLE_SHA=${var.sha}"]

  volumes {
    volume_name    = docker_volume.history.name
    container_path = "/data"
  }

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

# The migration jobs, in order: job N applies the migrations of
# /migrations/N in the image.
resource "docker_container" "migrate" {
  count    = 2
  name     = "${local.prefix}-migrate-${count.index + 1}"
  image    = var.image
  command  = ["sh", "/migrate.sh", tostring(count.index + 1)]
  start    = false
  must_run = false

  volumes {
    volume_name    = docker_volume.history.name
    container_path = "/data"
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
  url = "http://${var.host}:${docker_container.hello.ports[0].external}/"
}

output "url" {
  value = local.url
}

output "probe" {
  value = { url = local.url, status = [200], timeout = "5s" }
}

output "migrate" {
  value = docker_container.migrate[*].name
}
