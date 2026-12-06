# A module of the OpenTofu registry (remote-registry): not a GitHub git
# source, so the seq fails at the step trust.
module "banner" {
  source  = "terraform-aws-modules/vpc/aws"
  version = "5.0.0"
}
