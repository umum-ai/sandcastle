# The banner module, a remote module: the demo stack (demo/infra's refs
# remote-pinned and remote-pin-change) calls it from modules/notice pinned to
# a commit of this repository, and the notice page at the staging's
# urls.notice shows its text. It declares no provider.
output "text" {
  value = "The banner module of demo/modules says: hello from banner-change."
}
