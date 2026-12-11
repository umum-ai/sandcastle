# A local source that leaves the repository (escaping-module): the stack cannot
# be approved, and the seq fails at the step trust.
module "escaping" {
  source = "../../outside"
}
