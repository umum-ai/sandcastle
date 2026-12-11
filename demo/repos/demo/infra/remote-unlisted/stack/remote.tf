# A GitHub module of a repository the stand config's repos does not list
# (remote-unlisted): nothing is fetched from it, and the seq fails at the
# step trust.
module "banner" {
  source = "github.com/demo/unlisted//banner?ref=e8efb9872c480e38a336180aa1ca138f06f706f9"
}
