# The banner module of demo/modules, a remote module pinned to a commit of
# that repository (remote-pinned: the commit of its main): part of the stack's
# component, fetched by Sandcastle and approved with the stack; the notice
# page shows its text (banner_override.tf).
module "banner" {
  source = "git::https://github.com/demo/modules.git//banner?ref=e8efb9872c480e38a336180aa1ca138f06f706f9"
}
