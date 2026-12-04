# The demo stack (PRD §9.1): runs the hello service on the local Docker.
terraform {
  required_providers {
    docker = {
      source  = "kreuzwerker/docker"
      version = "~> 3.6"
    }
  }
}

variable "name" {
  type = string
}

variable "images" {
  type = map(string)
}

variable "assets" {
  type    = map(string)
  default = {}
}

variable "refs" {
  type = map(string)
}

# The instance's key, from the config's env (TF_VAR_instance), so that two
# instances never share a container name.
variable "instance" {
  type = string
}

# The host name under which the Docker daemon's published ports are reached,
# from the config's env (TF_VAR_host).
variable "host" {
  type    = string
  default = "localhost"
}

resource "docker_container" "hello" {
  # `_` is in neither an instance key nor a staging name, so no two pairs meet.
  name  = "sandcastle_${var.instance}_${var.name}_hello"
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
  url = "http://${var.host}:${docker_container.hello.ports[0].external}"
}

output "sandcastle" {
  value = {
    urls    = { hello = local.url }
    migrate = []
    probes = [{
      url      = "${local.url}/"
      status   = [200]
      contains = var.refs.hello
      timeout  = "30s"
    }]
  }
}
