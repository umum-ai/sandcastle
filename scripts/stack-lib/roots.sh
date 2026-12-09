# A part of scripts/stack-lib.sh, which sources it: the stand's example of
# long-lived roots (docs/roots.md): the repository PLATFORM_REPO with the root
# network and the root app following it, the config's entries of both, and
# the start's step that opens the example's pull requests and reads the
# approval id each one's roots reply shows.

# The example's repository, written per stand (platform_repo) under
# PLATFORM_DIR, which the fake GitHub serves beside demo/repos; each root's
# own state file is in ROOTS_STATE_DIR, a directory of the stand outside its
# data directory and any run's checkout (stack-down removes it with the
# stand).
PLATFORM_REPO=demo/platform
PLATFORM_DIR="$STACK_DIR/platform"
ROOTS_STATE_DIR="$STACK_DIR/roots-state"
# The example's pull requests, in the order the start opens them (so the
# k-th is the repository's PR #k on the fake), each `<head branch>:<stem>`:
# the first changes network alone, the second network and app. stack-up
# prints SANDCASTLE_ROOTS_<stem>_PAGE, _APPROVE, _APPLY, _APPLY_COMMENT and
# _PUSH of each.
ROOTS_PULLS=(network-change:NETWORK network-app-change:BOTH)

# The config's roots (stack_control prints them).
roots_config() {
  cat <<YAML
roots:
  - {name: network, repo: $PLATFORM_REPO, path: roots/network}
  - {name: app, repo: $PLATFORM_REPO, path: roots/app, depends_on: [network]}
YAML
}

# The code of the root <name> (its main.tf): its own backend, the local one,
# whose state file is <name>.tfstate in ROOTS_STATE_DIR, an absolute path,
# so every checkout of it plans against the same state; one built-in
# resource, terraform_data, whose input is <text>: no provider, no cloud.
root_code() { # name text
  local path
  path="$(q "$ROOTS_STATE_DIR/$1.tfstate")"
  path="${path//\$\{/\$\$\{}" path="${path//%\{/%%\{}" # no HCL template in a path
  cat <<HCL
terraform {
  backend "local" {
    path = $path
  }
}

resource "terraform_data" "$1" {
  input = "$2"
}

output "$1" {
  value = terraform_data.$1.output
}
HCL
}

# Writes the example's repository under PLATFORM_DIR anew (main with both
# roots, and the head branches of ROOTS_PULLS, each holding only the files it
# changes) and prepares ROOTS_STATE_DIR, keeping any state already in it.
platform_repo() {
  local repo="$PLATFORM_DIR/$PLATFORM_REPO"
  rm -rf "$PLATFORM_DIR" && mkdir -p "$ROOTS_STATE_DIR" "$repo"/{main/roots/{network,app},network-change/roots/network,network-app-change/roots/{network,app}} &&
    root_code network "the network of $EPIC_ID" >"$repo/main/roots/network/main.tf" &&
    root_code app "the app of $EPIC_ID" >"$repo/main/roots/app/main.tf" &&
    echo main >"$repo/network-change/.base" &&
    root_code network "the network of $EPIC_ID, changed" >"$repo/network-change/roots/network/main.tf" &&
    echo main >"$repo/network-app-change/.base" &&
    root_code network "the network of $EPIC_ID, changed" >"$repo/network-app-change/roots/network/main.tf" &&
    root_code app "the app of $EPIC_ID, changed" >"$repo/network-app-change/roots/app/main.tf"
}

# The start's step of the example, once the config is approved: opens each
# pull request of ROOTS_PULLS on the fake GitHub at <github-url> as demo-agent
# (POST /repos/{owner}/{repo}/pulls, whose pull_request opened the fake
# delivers to serve), unless the repository's PR of its number is open there
# already from that head (a later start of a stand that is up: nothing is
# opened twice). A PR open already whose roots reply shows no approval id got
# its opened delivery while no config was approved, so serve selected
# nothing: the step pushes to it (POST /_stand/.../push, a synchronize
# delivery) for serve to select its roots on the config approved now. Then it
# waits (until the deadline) for each one's roots reply, the bot's comment
# ending with the marker of roots-<owner>.<number>.<repo>, to show its
# current approval id. Prints, per PR (stdout, eval-able): its page on the
# fake, the approver's command that approves that id, the approver's command
# and the comment that apply the plan set its reply offers (the placeholder
# <plan-set-id> and a note, a comment line, while it offers none: no plan
# set exists before the PR is approved and planned), and the request that
# pushes to it. With SANDCASTLE_UNAPPROVED=1 no config is approved: it opens
# nothing, prints nothing and waits for nothing (a later start, once the
# approver approved the config, opens them).
roots_example() { # github-url
  local SANDCASTLE_GITHUB_URL="$1" k pull branch out code json id plan_set numbers=() opened=()
  if [[ "$UNAPPROVED" == 1 ]]; then
    echo "roots-example: SANDCASTLE_UNAPPROVED=1: the PRs of $PLATFORM_REPO are opened by a start once a config is approved" >&2
    return 0
  fi
  for ((k = 1; k <= ${#ROOTS_PULLS[@]}; k++)); do
    branch="${ROOTS_PULLS[k - 1]%%:*}"
    out="$(github_api GET "/repos/$PLATFORM_REPO/pulls/$k")" || {
      echo "roots-example: $1 does not answer" >&2
      return 1
    }
    opened+=(0)
    if [[ "${out%%$'\n'*}" == 404 ]]; then
      out="$(github_api POST "/repos/$PLATFORM_REPO/pulls" "$GITHUB_TOKEN_ALLOWED" \
        "{\"title\":\"$branch\",\"head\":\"$branch\",\"base\":\"main\"}")" || {
        echo "roots-example: $1 does not answer" >&2
        return 1
      }
      opened[k - 1]=1
    fi
    code="${out%%$'\n'*}" json="${out#*$'\n'}"
    if [[ ! "$code" =~ ^20[01]$ || "$json" != *"\"ref\":\"$branch\""* || ! "$json" =~ \"number\":([0-9]+) ]]; then
      echo "roots-example: $PLATFORM_REPO#$k is not the example's PR from $branch: ${code:-no answer} $json" >&2
      return 1
    fi
    numbers+=("${BASH_REMATCH[1]}")
  done
  for ((k = 0; k < ${#ROOTS_PULLS[@]}; k++)); do
    pull="${ROOTS_PULLS[k]#*:}"
    if ((!opened[k])) && ! roots_id "${numbers[k]}" >/dev/null; then
      out="$(github_api POST "/_stand/repos/$PLATFORM_REPO/pulls/${numbers[k]}/push" "" '{}')"
      [[ "${out%%$'\n'*}" == 200 ]] || {
        echo "roots-example: the push to $PLATFORM_REPO#${numbers[k]} failed: ${out:-no answer}" >&2
        return 1
      }
    fi
    until id="$(roots_id "${numbers[k]}")"; do
      ((SECONDS < deadline)) || {
        echo "roots-example: no roots reply with an approval id on $PLATFORM_REPO#${numbers[k]} (is a config approved?)" >&2
        return 1
      }
      pause
    done
    plan_set="$(roots_id "${numbers[k]}" 'applies them with `sandcastle apply ([0-9a-f]{16})`')" || {
      plan_set="<plan-set-id>"
      echo "# SANDCASTLE_ROOTS_${pull}_APPLY: no plan set yet, <plan-set-id> is taken from the PR's reply once its plan is shown"
    }
    printf 'SANDCASTLE_ROOTS_%s_PAGE=%q\n' "$pull" "$1/$PLATFORM_REPO/pull/${numbers[k]}"
    printf "SANDCASTLE_ROOTS_%s_APPROVE='%s approve %s'\n" "$pull" "$(script_path approver-cli)" "$id"
    printf "SANDCASTLE_ROOTS_%s_APPLY='%s apply %s'\n" "$pull" "$(script_path approver-cli)" "$plan_set"
    printf "SANDCASTLE_ROOTS_%s_APPLY_COMMENT='sandcastle apply %s'\n" "$pull" "$plan_set"
    printf "SANDCASTLE_ROOTS_%s_PUSH='curl -sS -X POST %s/_stand/repos/%s/pulls/%s/push'\n" \
      "$pull" "$1" "$PLATFORM_REPO" "${numbers[k]}"
  done
}

# The id the roots reply on PR <number> of PLATFORM_REPO shows now: by default
# the approval id (the first `under the id` of its body: a void id is struck
# through, never that), else the first match of the regex <re>'s group (the
# plan set it offers), read from the fake GitHub at SANDCASTLE_GITHUB_URL;
# fails while there is none.
roots_id() { # number [re]
  local out json re="${2-}"
  [[ -n "$re" ]] || re='under the id `([0-9a-f]{16})`'
  local marker="<!-- sandcastle-reply: roots-${PLATFORM_REPO%%/*}.$1.${PLATFORM_REPO#*/} -->\""
  out="$(github_api GET "/repos/$PLATFORM_REPO/issues/$1/comments?per_page=100")" || return 1
  json="${out#*$'\n'}"
  [[ "${out%%$'\n'*}" == 200 && "$json" == *"$marker"* ]] || return 1
  json="${json%%"$marker"*}"
  json="${json##*\"body\":\"}" # the reply's body: no other `"body":"` is inside a JSON string
  [[ "$json" =~ $re ]] && echo "${BASH_REMATCH[1]}"
}

# stack-up's step at every start, once stack.env is written: replaces its
# lines of the example (SANDCASTLE_ROOTS_*) with those roots_example prints
# for the fake GitHub at <github-url>; fails, changing nothing, when it
# fails.
roots_env() { # github-url
  local lines tmp env="$STACK_DIR/stack.env"
  lines="$(roots_example "$1")" || return 1
  tmp="$(mktemp "$env.XXXXXX")" || return 1
  { grep -Ev '^(# )?SANDCASTLE_ROOTS_' "$env"; [[ -z "$lines" ]] || echo "$lines"; } >"$tmp" && mv -f "$tmp" "$env"
}
