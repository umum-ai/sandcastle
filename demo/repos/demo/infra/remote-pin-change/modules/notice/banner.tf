# The banner module of demo/modules pinned to another commit of that
# repository (remote-pin-change: the commit of its banner-change, whose text
# changed): another approval of the stack; the notice page shows that text.
module "banner" {
  source = "git::https://github.com/demo/modules.git//banner?ref=509aef8862e5512c1e758c6924acbb33c3d20104"
}
