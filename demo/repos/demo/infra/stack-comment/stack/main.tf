# The stack of main with this comment only: its content differs, what tofu does does not (stack-change).
# The demo stack (PRD §9.1): runs the hello and web services on the local
# Docker. web is wired to hello inside the stack: it gets hello's published URL
# (the one reported in urls.hello) in SANDCASTLE_HELLO_URL and shows it. hello's
# migration is a job: a container created stopped, which sandcastle starts and
# awaits after the apply and before the probes. site is an asset bundle, no
# image: sandcastle pulls its files into a local directory, assets.site, which
# the apply copies into a static web server's container (the stand's Docker
# daemon may not see the host's directories, so nothing is bind-mounted).
# notice is a page of the module ../modules/notice, outside this directory: the
# stack's component is this directory with that module (its local closure).
# web_module is a page of the web service's own module, ../svc/web: the
# directory `deploy` of the service's repository, which sandcastle puts there.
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

# An env secret of the config (env_secrets: {TF_VAR_demo_secret: demo-secret}),
# read by Sandcastle for each run. Only a digest of it reaches a page (the
# site's proof.html), never the secret itself.
variable "demo_secret" {
  type      = string
  sensitive = true
}

locals {
  # the first 12 hex of its SHA-256: derived, so no longer sensitive
  demo_proof = nonsensitive(substr(sha256(var.demo_secret), 0, 12))
}

# The config's shared states (read_state: [<the stand's shared state>]):
# Sandcastle reads each before the run and gives the stack, in the config's
# order, the paths of run-local files of their outputs only. The first one's
# output greeting reaches a page (the site's shared.html).
variable "read_state" {
  type    = list(string)
  default = []
}

data "terraform_remote_state" "shared" {
  count   = length(var.read_state) > 0 ? 1 : 0
  backend = "local"
  config = {
    path = var.read_state[0]
  }
}

locals {
  shared_greeting = length(var.read_state) > 0 ? data.terraform_remote_state.shared[0].outputs.greeting : "no shared state"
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

resource "docker_image" "busybox" {
  name         = "busybox:1.37"
  keep_locally = true
}

# The asset bundle's files, uploaded into the container at its creation; a
# change of them (another bundle) replaces it.
resource "docker_container" "site" {
  name    = "sandcastle_${var.instance}_${var.name}_site"
  image   = docker_image.busybox.image_id
  command = ["httpd", "-f", "-p", "8080", "-h", "/www"]

  dynamic "upload" {
    for_each = fileset(var.assets.site, "**")
    content {
      file        = "/www/${upload.value}"
      source      = "${var.assets.site}/${upload.value}"
      source_hash = filesha256("${var.assets.site}/${upload.value}")
    }
  }

  upload {
    file    = "/www/proof.html"
    content = "<p>proof: ${local.demo_proof}</p>\n"
  }

  upload {
    file    = "/www/shared.html"
    content = "<p>shared: ${local.shared_greeting}</p>\n"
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
  site_url = "http://${var.host}:${docker_container.site.ports[0].external}"
}

module "notice" {
  source   = "../modules/notice"
  name     = var.name
  instance = var.instance
  host     = var.host
  image    = docker_image.busybox.image_id
}

module "web_module" {
  source   = "../svc/web"
  name     = var.name
  instance = var.instance
  host     = var.host
  image    = docker_image.busybox.image_id
}

# One probe per service, each requiring that service's own pinned SHA; the
# site's page, built for this staging, its name; the notice page, its module's
# text; the web module's page, its module's text; the site's shared.html,
# the shared state's greeting. hello gets 60s: its
# slow-probe ref listens only after about 30s.
output "sandcastle" {
  value = {
    urls    = { hello = local.hello_url, web = local.web_url, site = local.site_url, notice = module.notice.url, web_module = module.web_module.url }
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
      {
        url      = "${local.site_url}/"
        status   = [200]
        contains = "Assets of ${var.name}"
        timeout  = "30s"
      },
      {
        url      = "${local.site_url}/proof.html"
        status   = [200]
        contains = local.demo_proof
        timeout  = "30s"
      },
      {
        url      = "${local.site_url}/shared.html"
        status   = [200]
        contains = local.shared_greeting
        timeout  = "30s"
      },
      {
        url      = "${module.notice.url}/"
        status   = [200]
        contains = module.notice.text
        timeout  = "30s"
      },
      {
        url      = "${module.web_module.url}/"
        status   = [200]
        contains = module.web_module.text
        timeout  = "30s"
      },
    ]
  }
}
