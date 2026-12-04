# The `page` service's own module (config `services.page.module`), laid out
# by sandcastle at `svc/page` beside the stack: a static web server whose
# files are the service's assets (sandcastle's `assets{page}`, a local
# directory), copied into its container (the Docker daemon may not see this
# machine's paths, so nothing is bind-mounted), its URL and its probe.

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

variable "assets" {
  type        = string
  description = "The local directory holding the page's files."
}

resource "docker_image" "httpd" {
  name         = "busybox:1.37"
  keep_locally = true
}

resource "docker_container" "page" {
  # `.` occurs in neither the instance key nor a staging name, so no two
  # (instance, name) pairs give the same container name.
  name    = "sandcastle-${var.instance}.${var.name}-page"
  image   = docker_image.httpd.image_id
  command = ["httpd", "-f", "-p", "8080", "-h", "/www"]

  # Each file by its content: other files replace the container.
  dynamic "upload" {
    for_each = fileset(var.assets, "**")
    content {
      file           = "/www/${upload.value}"
      content_base64 = filebase64("${var.assets}/${upload.value}")
    }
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

locals {
  url = "http://${var.host}:${docker_container.page.ports[0].external}/"
}

output "url" {
  value = local.url
}

output "probe" {
  value = { url = local.url, status = [200], timeout = "5s" }
}
