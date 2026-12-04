# A trivial stack following the sandcastle stack contract (PRD §9.1): each
# service is deployed by its own module, which sandcastle takes from the
# service's repository and lays out at ../svc/<service>.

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

# The local directory of each asset service's files (milestone 8).
variable "assets" {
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

# This branch's stack needs a variable sandcastle never passes: no staging
# can be applied or destroyed from it.
variable "undestroyable" {
  type = string
}

module "hello" {
  source   = "../svc/hello"
  name     = var.name
  instance = var.instance
  host     = var.host
  image    = var.images.hello
  sha      = var.refs.hello
}

module "world" {
  source   = "../svc/world"
  name     = var.name
  instance = var.instance
  host     = var.host
  image    = var.images.world
  sha      = var.refs.world
}

module "page" {
  source   = "../svc/page"
  name     = var.name
  instance = var.instance
  host     = var.host
  assets   = var.assets.page
  sha      = var.refs.page
}

output "sandcastle" {
  value = {
    urls    = { hello = module.hello.url, world = module.world.url, page = module.page.url }
    # The migration jobs, in order: sandcastle runs them after every apply.
    migrate = module.hello.migrate
    # A service is healthy only when it answers with the commit it was built for.
    probes = [
      merge(module.hello.probe, { contains = var.refs.hello }),
      merge(module.world.probe, { contains = var.refs.world }),
      merge(module.page.probe, { contains = var.refs.page }),
    ]
  }
}
