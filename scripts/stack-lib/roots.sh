# A part of scripts/stack-lib.sh, which sources it: the stand's example of
# long-lived roots (docs/roots.md): the repository PLATFORM_REPO with the root
# network and the root app following it, the config's entries of both, and
# the start's step that opens the example's pull requests and reads the
# approval id each one's roots reply shows, and the stand's scripts that
# act on the roots behind Sandcastle (base_move, roots_slow,
# roots_interrupt, roots_drift).

# The example's repository, written per stand (platform_repo) under
# PLATFORM_DIR, which the fake GitHub serves beside demo/repos; each root's
# own state file is in ROOTS_STATE_DIR, a directory of the stand outside its
# data directory and any run's checkout (stack-down removes it with the
# stand).
PLATFORM_REPO=demo/platform
PLATFORM_DIR="$STACK_DIR/platform"
ROOTS_STATE_DIR="$STACK_DIR/roots-state"
# While this file is there (roots_slow makes it), the next apply that makes
# a root's resource takes it away and waits (root_wait).
ROOTS_SLOW="$STACK_DIR/roots-slow-armed"
# The example's pull requests, in the order the start opens them, each
# `<head branch>:<stem>`: the first changes network alone, the second
# network and app. Their numbers are read from the fake (roots_pull): an
# issue or another PR may have taken some before them. stack-up prints
# SANDCASTLE_ROOTS_<stem>_PAGE, _STATUS, _APPROVE, _APPLY, _APPLY_COMMENT,
# _PUSH, _HAND_MERGE, _MOVE_BASE and _MOVE_BASE_TO_HEAD of each.
ROOTS_PULLS=(network-change:NETWORK network-app-change:BOTH)

# The config's roots (stack_control prints them).
roots_config() {
  cat <<YAML
roots:
  - {name: network, repo: $PLATFORM_REPO, path: roots/network}
  - {name: app, repo: $PLATFORM_REPO, path: roots/app, depends_on: [network]}
YAML
}

# <path> as a string of HCL, no template in it.
hcl_path() { # path
  local path
  path="$(q "$1")"
  path="${path//\$\{/\$\$\{}"
  echo "${path//%\{/%%\{}"
}

# The provisioner of a root's resource: it ends at once, unless ROOTS_SLOW
# is there, which it takes away before it waits 5 minutes: one slow apply,
# long enough to interrupt, and none after it.
root_wait() {
  cat <<HCL

  provisioner "local-exec" {
    command     = "if rm \"\$SLOW\" 2>/dev/null; then sleep 300; fi"
    environment = { SLOW = $(hcl_path "$ROOTS_SLOW") }
  }
HCL
}

# The code of the root <name> (its main.tf): its own backend, the local one,
# whose state file is <name>.tfstate in ROOTS_STATE_DIR, an absolute path,
# so every checkout of it plans against the same state; one built-in
# resource, terraform_data, whose input is <text>, made anew when that
# changes (a provisioner runs only then): no provider, no cloud. Its
# <provisioner> is root_wait's unless given.
root_code() { # name text [provisioner]
  local path wait
  path="$(hcl_path "$ROOTS_STATE_DIR/$1.tfstate")" wait="${3-$(root_wait)}"
  cat <<HCL
terraform {
  backend "local" {
    path = $path
  }
}

resource "terraform_data" "$1" {
  input            = "$2"
  triggers_replace = "$2"
$wait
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

# The number of PLATFORM_REPO's newest pull request from <branch>, whatever
# its state, on the fake GitHub at SANDCASTLE_GITHUB_URL; nothing when it has
# none; fails when the fake does not answer.
roots_pull() { # branch
  local out json n numbers=""
  out="$(github_api GET "/repos/$PLATFORM_REPO/pulls?state=all&per_page=100")" && [[ "${out%%$'\n'*}" == 200 ]] || return 1
  json="${out#*$'\n'}" # newest first
  while [[ "$json" =~ \"number\":([0-9]+) ]]; do
    numbers+=" ${BASH_REMATCH[1]}"
    json="${json#*"${BASH_REMATCH[0]}"}"
  done
  for n in $numbers; do
    out="$(github_api GET "/repos/$PLATFORM_REPO/pulls/$n")" || return 1
    [[ "$out" != *"\"ref\":\"$1\""* ]] || { echo "$n"; return 0; }
  done
}

# The start's step of the example, once the config is approved: opens each
# pull request of ROOTS_PULLS on the fake GitHub at <github-url> as demo-agent
# (POST /repos/{owner}/{repo}/pulls, whose pull_request opened the fake
# delivers to serve), unless the repository has one from that head already
# (roots_pull; a later start of a stand that is up: nothing is opened twice). A PR open already whose roots reply shows no approval id got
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
# pushes to it, the approver's command that reads its roots' status, and
# the base-move commands that arm a move of the base by someone else (to a
# new commit, or to the PR's current head) at Sandcastle's next advance of
# it, and the request that merges it by hand, as someone on GitHub would
# (a squash, which puts a commit of its own on the base; none once it is
# merged); then, for the repository, what roots_commands
# prints. A PR whose reply says Sandcastle merged it gets its page and its
# status command alone: nothing is pushed to it, nothing asks to approve or
# apply it. A PR whose base moved before Sandcastle's merge (its roots read
# applied_unmerged) shows its new approval id, which the approve command
# carries. With SANDCASTLE_UNAPPROVED=1 no config is approved: it opens
# nothing, prints nothing and waits for nothing (a later start, once the
# approver approved the config, opens them).
roots_example() { # github-url
  local SANDCASTLE_GITHUB_URL="$1" k pull branch number out id plan_set numbers=() opened=()
  if [[ "$UNAPPROVED" == 1 ]]; then
    echo "roots-example: SANDCASTLE_UNAPPROVED=1: the PRs of $PLATFORM_REPO are opened by a start once a config is approved" >&2
    return 0
  fi
  for ((k = 0; k < ${#ROOTS_PULLS[@]}; k++)); do
    branch="${ROOTS_PULLS[k]%%:*}"
    number="$(roots_pull "$branch")" || {
      echo "roots-example: $1 does not list the pull requests of $PLATFORM_REPO" >&2
      return 1
    }
    opened+=(0)
    if [[ -z "$number" ]]; then
      out="$(github_api POST "/repos/$PLATFORM_REPO/pulls" "$GITHUB_TOKEN_ALLOWED" \
        "{\"title\":\"$branch\",\"head\":\"$branch\",\"base\":\"main\"}")" || {
        echo "roots-example: $1 does not answer" >&2
        return 1
      }
      [[ "${out%%$'\n'*}" == 201 && "$out" =~ \"number\":([0-9]+) ]] || {
        echo "roots-example: the example's PR from $branch was not opened: ${out:-no answer}" >&2
        return 1
      }
      number="${BASH_REMATCH[1]}" opened[k]=1
    fi
    numbers+=("$number")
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
    printf 'SANDCASTLE_ROOTS_%s_PAGE=%q\n' "$pull" "$1/$PLATFORM_REPO/pull/${numbers[k]}"
    printf "SANDCASTLE_ROOTS_%s_STATUS='%s roots %s#%s'\n" "$pull" "$(script_path approver-cli)" "$PLATFORM_REPO" "${numbers[k]}"
    if roots_id "${numbers[k]}" 'the pull request is merged: the base branch `[^`]*` is at the merge commit `([0-9a-f]{40})`' >/dev/null; then
      continue
    fi
    plan_set="$(roots_id "${numbers[k]}" 'applies them with `sandcastle apply ([0-9a-f]{16})`')" || {
      plan_set="<plan-set-id>"
      echo "# SANDCASTLE_ROOTS_${pull}_APPLY: no plan set yet, <plan-set-id> is taken from the PR's reply once its plan is shown"
    }
    printf "SANDCASTLE_ROOTS_%s_APPROVE='%s approve %s'\n" "$pull" "$(script_path approver-cli)" "$id"
    printf "SANDCASTLE_ROOTS_%s_APPLY='%s apply %s'\n" "$pull" "$(script_path approver-cli)" "$plan_set"
    printf "SANDCASTLE_ROOTS_%s_APPLY_COMMENT='sandcastle apply %s'\n" "$pull" "$plan_set"
    printf "SANDCASTLE_ROOTS_%s_PUSH='curl -sS -X POST %s/_stand/repos/%s/pulls/%s/push'\n" \
      "$pull" "$1" "$PLATFORM_REPO" "${numbers[k]}"
    out="$(github_api GET "/repos/$PLATFORM_REPO/pulls/${numbers[k]}")" || true
    [[ "$out" == *'"merged":true'* ]] ||
      printf "SANDCASTLE_ROOTS_%s_HAND_MERGE='curl -sS -X POST %s/_stand/repos/%s/pulls/%s/merge -d merge_method=squash'\n" \
        "$pull" "$1" "$PLATFORM_REPO" "${numbers[k]}"
    printf "SANDCASTLE_ROOTS_%s_MOVE_BASE='%s commit'\n" "$pull" "$(script_path base-move)"
    printf "SANDCASTLE_ROOTS_%s_MOVE_BASE_TO_HEAD='%s head %s'\n" "$pull" "$(script_path base-move)" "${numbers[k]}"
  done
  roots_commands "${numbers[-1]}"
}

# The commands of the example that belong to no one pull request: per root,
# an approver's unlock of it with the CLI and by comment (on any PR of the
# repository), the commands that post that comment on PR <number> as the
# approver and as demo-outsider (may write to the repository, outside allow,
# no approver), and the script that makes it drift; the scripts that make the
# next apply slow and that interrupt a running one; the drift plan, run now,
# and the reading of a root's output in it, <run> as the drift plan's answer
# and the drift issue name it. Notes, comment lines: the order of the slow
# apply and the interrupt, and the plan sets a drift makes stale.
roots_commands() { # number
  local root cli unlock
  cli="$(script_path approver-cli)"
  for root in network app; do
    printf "SANDCASTLE_ROOTS_UNLOCK_%s='%s unlock-root %s %s'\n" "${root^^}" "$cli" "$PLATFORM_REPO" "$root"
    printf "SANDCASTLE_ROOTS_UNLOCK_%s_COMMENT='sandcastle unlock-root %s %s'\n" "${root^^}" "$PLATFORM_REPO" "$root"
    unlock="\"$PLATFORM_REPO#$1\" \"sandcastle unlock-root $PLATFORM_REPO $root\""
    echo "SANDCASTLE_ROOTS_UNLOCK_${root^^}_POST_COMMENT='$(script_path comment) $APPROVER $unlock'"
    echo "SANDCASTLE_ROOTS_UNLOCK_${root^^}_POST_COMMENT_OUTSIDER='$(script_path comment) demo-outsider $unlock'"
    echo "# SANDCASTLE_ROOTS_DRIFT_${root^^}: a plan set of $root made before the drift is stale"
    printf "SANDCASTLE_ROOTS_DRIFT_%s='%s %s'\n" "${root^^}" "$(script_path roots-drift)" "$root"
  done
  echo "# SANDCASTLE_ROOTS_SLOW_APPLY: arm the slow apply first, then apply the plan set, then interrupt it; a set without changes is not slowed"
  printf "SANDCASTLE_ROOTS_%s='%s'\n" \
    SLOW_APPLY "$(script_path roots-slow)" \
    INTERRUPT "$(script_path roots-interrupt)" \
    DRIFT_PLAN "$cli drift-plan" \
    DRIFT_OUTPUT "$cli drift-plan <run> <root>"
}

# roots-slow: the next apply that makes or replaces a root's resource waits
# 5 minutes, so that it can be interrupted; the applies after it do not.
roots_slow() {
  : >"$ROOTS_SLOW"
  echo "roots-slow: armed: the next apply that changes a root of $PLATFORM_REPO takes 5 minutes; $(script_path roots-interrupt) interrupts it" >&2
}

# The processes <pid> started, and theirs.
descendants() { # pid
  local child
  for child in $(pgrep -P "$1"); do
    echo "$child"
    descendants "$child"
  done
}

# roots-interrupt: kills this stand's apply run (`BIN root-apply …`) as a
# lost node would, with what it runs (tofu and its provisioner), each by its
# pid: the run is in serve's process group, which lives on. The run goes
# first, so that it records no outcome of a tofu killed under it. The lock of
# the root's state goes with tofu (the local backend's is the kernel's); the
# file that names its holder beside the state is removed. A pass then finds
# the run dead.
roots_interrupt() {
  local pids tree pid until=$((SECONDS + 10))
  pids="$(pgrep -f "${BIN_RE%'( |$)'} root-apply ")" || {
    echo "roots-interrupt: no apply run of $EPIC_ID runs: first arm the slow apply ($(script_path roots-slow)), then apply a plan set that has changes ($(script_path approver-cli) apply <plan-set-id>, the id from the PR's reply), then interrupt it" >&2
    return 1
  }
  tree="$(for pid in $pids; do descendants "$pid"; done)"
  kill -KILL $pids 2>/dev/null || true
  [[ -z "$tree" ]] || kill -KILL $tree 2>/dev/null || true
  for pid in $pids $tree; do
    while [[ -n "$(started "$pid")" ]]; do
      ((SECONDS < until)) || {
        echo "roots-interrupt: the process $pid did not end" >&2
        return 1
      }
      pause
    done
  done
  rm -f "$ROOTS_SLOW" "$ROOTS_STATE_DIR"/.*.tfstate.lock.info
  echo "roots-interrupt: the apply run of $EPIC_ID is killed; the next pass ($(script_path reconcile)) reads it interrupted" >&2
}

# roots-drift: changes what the root <name> manages outside Sandcastle, as
# someone applying other code from a laptop would: tofu, in serve's tool
# environment, applies the root with another text on the same state. The
# root's code on the default branch is as it was, so its next plan there
# shows the change.
roots_drift() { # network | app
  local dir code=0
  [[ "${1-}:$#" =~ ^(network|app):1$ ]] || {
    echo "roots-drift: give a root of $PLATFORM_REPO, network or app: '$*'" >&2
    return 2
  }
  dir="$(mktemp -d)" || return 1
  root_code "$1" "the $1 of $EPIC_ID, changed by hand outside Sandcastle" "" >"$dir/main.tf" &&
    "$STACK_DIR/bin/tools" tofu -chdir="$dir" init -input=false -no-color >&2 &&
    "$STACK_DIR/bin/tools" tofu -chdir="$dir" apply -input=false -no-color -auto-approve >&2 || code=1
  rm -rf "$dir"
  ((code == 0)) || {
    echo "roots-drift: $1 was not changed" >&2
    return 1
  }
  echo "roots-drift: $1 is changed outside Sandcastle; the next drift plan finds it drifted" >&2
}

# The body of base-move's request to the fake GitHub for <to> (commit, or
# head <number>); fails on any other.
base_move_body() { # commit | head <number>
  case "${1-}:$#" in
    commit:1) printf '{"files":{"BASE_MOVED.md":"main moved by someone else\\n"},"armed":true}' ;;
    head:2) [[ "$2" =~ ^[1-9][0-9]*$ ]] && printf '{"head_of":%s,"armed":true}' "$2" ;;
    *) return 1 ;;
  esac
}

# base-move: arms a move of PLATFORM_REPO's base branch main by someone
# else, which the fake GitHub makes when the next ref update of main
# arrives (Sandcastle's advance of the base to its merge commit), before
# it judges it: `commit` moves main to a new commit of its own, `head
# <number>` to that PR's current head. Sandcastle's advance is then refused,
# the base stays where the move put it, and the PR's roots read
# applied_unmerged (docs/root-applies.md). Nothing moves until that update
# arrives; a later base-move replaces one armed before; a restart of the
# fake GitHub forgets it.
base_move() { # commit | head <number>
  local body out
  body="$(base_move_body "$@")" || {
    echo "base-move: give commit, or head <number> of a pull request of $PLATFORM_REPO: '$*'" >&2
    return 2
  }
  out="$(github_api POST "/_stand/repos/$PLATFORM_REPO/branches/main/push" "" "$body")" || {
    echo "base-move: the fake GitHub at $SANDCASTLE_GITHUB_URL does not answer" >&2
    return 1
  }
  [[ "${out%%$'\n'*}" == 200 ]] || {
    echo "base-move: the fake GitHub refused it: $out" >&2
    return 1
  }
  echo "base-move: armed: main of $PLATFORM_REPO moves ($*) when Sandcastle's next advance of it arrives" >&2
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
