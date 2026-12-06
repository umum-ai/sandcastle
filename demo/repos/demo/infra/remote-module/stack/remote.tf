# A module from GitHub, a source that is not local (remote-module): the stack
# cannot be approved, and the seq fails at the step trust.
module "remote" {
  source = "git::https://github.com/demo/modules.git//notice?ref=v1"
}
