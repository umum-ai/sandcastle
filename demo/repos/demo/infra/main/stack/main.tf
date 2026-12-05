# The demo stack (PRD §9.1): runs the hello and web services on the local
# Docker. web is wired to hello inside the stack: it gets hello's published URL
# (the one reported in urls.hello) in SANDCASTLE_HELLO_URL and shows it. hello's
# migration is a job: a container created stopped, which sandcastle starts and
# awaits after the apply and before the probes.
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

# `_` is in neither an instance key nor a staging name, so no two pairs meet.
resource "docker_container" "hello" {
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

# The migration job: never started by the apply (start = false) nor required
# to run (must_run = false); named and labelled like the services, so that
# destroy removes it and its verification finds it if left behind.
resource "docker_container" "hello_migrate" {
  name     = "sandcastle_${var.instance}_${var.name}_hello_migrate"
  image    = var.images.hello
  command  = ["sh", "/migrate.sh"]
  env      = ["SANDCASTLE_SHA=${var.refs.hello}"]
  start    = false
  must_run = false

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
  hello_url = "http://${var.host}:${docker_container.hello.ports[0].external}"
}

resource "docker_container" "web" {
  name  = "sandcastle_${var.instance}_${var.name}_web"
  image = var.images.web
  env = [
    "SANDCASTLE_SHA=${var.refs.web}",
    "SANDCASTLE_HELLO_URL=${local.hello_url}",
  ]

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
  web_url = "http://${var.host}:${docker_container.web.ports[0].external}"
}

# One probe per service, each requiring that service's own pinned SHA.
# hello gets 60s: its slow-probe ref listens only after about 30s.
output "sandcastle" {
  value = {
    urls    = { hello = local.hello_url, web = local.web_url }
    migrate = [docker_container.hello_migrate.name]
    probes = [
      {
        url      = "${local.hello_url}/"
        status   = [200]
        contains = var.refs.hello
        timeout  = "60s"
      },
      {
        url      = "${local.web_url}/"
        status   = [200]
        contains = var.refs.web
        timeout  = "30s"
      },
    ]
  }
}
