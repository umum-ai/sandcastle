# A module from GitHub pinned to a tag, not a commit (remote-module): the
# stack cannot be approved, and the seq fails at the step trust.
module "remote" {
  source = "git::https://github.com/demo/modules.git//notice?ref=v1"
}
