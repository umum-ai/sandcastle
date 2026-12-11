# slow: this file alone differs from main (the stand's /_stand/…/default-branch
# moves demo/infra-gcp here). It holds a staging's apply and its destroy open
# about 90 seconds each, long enough for scripts/gcp-cancel.sh to cancel the
# execution midway: created by the first apply that has it, destroyed with the
# staging.
resource "terraform_data" "slow" {
  provisioner "local-exec" {
    command = "sleep 90"
  }

  provisioner "local-exec" {
    when    = destroy
    command = "sleep 90"
  }
}
