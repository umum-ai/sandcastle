# The fixture tf-module: a module call that only Terraform reads. OpenTofu
# reads calls.tofu in place of this file, so the module below is in the
# closure of a stack run by Terraform alone.
module "tf_only" {
  source = "../modules/tf-only"
}
