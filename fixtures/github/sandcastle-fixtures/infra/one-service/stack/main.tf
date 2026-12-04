# The stack of milestone 4 (PRD §9.1): one service, `hello`, its container
# in the stack itself; what a config without `module` applies.

terraform {
  required_providers {
    docker = { source = "kreuzwerker/docker", version = "~> 3.6" }
  }
}

# The common inputs sandcastle writes.
variable "name" {
  type = string
}

variable "images" {
  type = map(string)
}

variable "refs" {
  type = map(string)
}

# This stack's own inputs, from the config's `env` (TF_VAR_instance, TF_VAR_host).
variable "instance" {
  type        = string
  description = "Key of the sandcastle instance owning the staging; labels and names every resource."
}

variable "host" {
  type        = string
  description = "Host at which ports published by the Docker daemon answer."
}

resource "docker_container" "hello" {
  # `.` occurs in neither the instance key nor a staging name, so no two
  # (instance, name) pairs give the same container name.
  name  = "sandcastle-${var.instance}.${var.name}-hello"
  image = var.images.hello
  env   = ["SANDCASTLE_SHA=${var.refs.hello}"]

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

output "sandcastle" {
  value = {
    urls    = { hello = local.health }
    migrate = []
    probes  = [{ url = local.health, status = [200], timeout = "5s" }]
  }
}
