# The module called only from stack/calls.tf, which Terraform reads: it holds
# no resource and needs no provider.
output "says" {
  value = "called only from stack/calls.tf, which Terraform reads"
}
