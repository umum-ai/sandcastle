# A local source that leaves the repository (escaping-module): the service's
# module cannot be approved, and the seq fails at the step trust.
module "outside" {
  source = "../../outside"
}
