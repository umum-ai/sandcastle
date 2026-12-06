# The web service's own OpenTofu module, called by the demo stack from outside
# its directory (`../svc/web`): a page served at the staging's urls.web_module
# that shows the text this module defines. It is part of the service's
# component, so a change to it (the ref module-change of demo/web) waits for
# approval. It uses only the provider the stack's lock file
# (stack/.terraform.lock.hcl of demo/infra) pins.
terraform {
  required_providers {
    docker = {
      source = "kreuzwerker/docker"
    }
  }
}

locals {
  text = "The web module says: changed by module-change."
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

# The image to serve the page with (the stack's busybox).
variable "image" {
  type = string
}

resource "docker_container" "web_module" {
  name    = "sandcastle_${var.instance}_${var.name}_web_module"
  image   = var.image
  command = ["httpd", "-f", "-p", "8080", "-h", "/www"]

  upload {
    file    = "/www/index.html"
    content = "<p>${local.text}</p>\n"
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

output "url" {
  value = "http://${var.host}:${docker_container.web_module.ports[0].external}"
}

output "text" {
  value = local.text
}
