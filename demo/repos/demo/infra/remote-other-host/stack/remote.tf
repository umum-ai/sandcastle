# A git module on a host other than GitHub (remote-other-host): not a GitHub
# git source, so the seq fails at the step trust.
module "banner" {
  source = "git::https://gitlab.com/demo/modules.git//banner?ref=e8efb9872c480e38a336180aa1ca138f06f706f9"
}
