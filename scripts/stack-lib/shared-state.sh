# A part of scripts/stack-lib.sh, which sources it: the stand's shared state
# (the config's read_state, PRD §12), a long-lived state the example stack
# reads the output greeting of and Sandcastle never writes.

# Its file, as an adopter's shared state would be: format version 4, one
# output, greeting, its value SHARED_GREETING, no resource.
SHARED_GREETING="hello from the shared state of $EPIC_ID"
shared_state_json() {
  printf '{"version": 4, "terraform_version": "1.13.11", "serial": 1, "lineage": "sandcastle-stand-%s", "outputs": {"greeting": {"value": "%s", "type": "string"}}, "resources": [], "check_results": null}\n' \
    "$EPIC_ID" "$SHARED_GREETING"
}

# The local stand's: the file SHARED_STATE_FILE in a directory of the stand
# outside its data directory, which settings.yaml lists as
# cloud.local.read_state and the config as read_state. shared_state_up
# writes it anew and makes it and its directory read-only by mode (0444,
# 0555: no write bit for the instance's account, so that no run could write
# it); shared_state_down gives the directory its write bit back and removes
# it, and nothing else.
SHARED_STATE_DIR="$STACK_DIR/shared-state"
SHARED_STATE_FILE="$SHARED_STATE_DIR/terraform.tfstate"
shared_state_up() {
  shared_state_down && mkdir -p "$SHARED_STATE_DIR" && shared_state_json >"$SHARED_STATE_FILE" &&
    chmod 0444 "$SHARED_STATE_FILE" && chmod 0555 "$SHARED_STATE_DIR"
}
shared_state_down() {
  [[ ! -d "$SHARED_STATE_DIR" ]] || { chmod u+w "$SHARED_STATE_DIR" && rm -rf "$SHARED_STATE_DIR"; }
}
