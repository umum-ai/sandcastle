# The project's spend, which the Google Cloud stand watches (decision 18's
# $10 for the program's whole spend on SANDCASTLE_GCP_TEST_PROJECT); sourced
# by stack-lib/gcp.sh. stack-up.sh checks it once before it starts either
# stand (gcp_stack_up of stack-lib/gcp.sh), gcp-up.sh run alone before it
# creates anything (so before any image build),
# and gcp-down.sh prints it after its teardown.
#
# The limit is SANDCASTLE_GCP_SPEND_LIMIT, dollars (e.g. 4 or 2.50), 10 when
# unset: a value may lower decision 18's $10, never raise it (above 10, or
# no positive amount, is refused with exit 2). At or past the limit, nothing
# starts (exit 3); a spend that cannot be measured is refused the same way,
# never taken for $0.
GCP_SPEND_CAP=10
GCP_SPEND_LIMIT="${SANDCASTLE_GCP_SPEND_LIMIT-$GCP_SPEND_CAP}"

# Checks SANDCASTLE_GCP_SPEND_LIMIT (exit code 2 on a bad one).
gcp_spend_limit_check() {
  [[ "$GCP_SPEND_LIMIT" =~ ^[0-9]+(\.[0-9]{1,2})?$ ]] &&
    awk -v l="$GCP_SPEND_LIMIT" -v c="$GCP_SPEND_CAP" 'BEGIN {exit !(l > 0 && l <= c)}' || {
    echo "SANDCASTLE_GCP_SPEND_LIMIT must be dollars above 0 and at most $GCP_SPEND_CAP (it lowers decision 18's \$$GCP_SPEND_CAP, never raises it), e.g. 4 or 2.50: '$GCP_SPEND_LIMIT'" >&2
    return 2
  }
}

# The project's spend so far (stdout, one line): `<total> <estimated>
# <source>`, dollars with two decimals, <estimated> the part of <total> that
# is an estimate at Google's published prices, <source> `billing` (all of it
# Google's billing data), `billing+estimate` (billing data, and an estimate
# of what it does not cover yet, each charge counted once) or `estimate` (the
# billing data unreadable by the gcloud account: all of it the estimate of
# what the project ran since milestone 46). Nonzero, saying why on stderr,
# when the spend cannot be measured at all.
gcp_spend() {
  # stub: the measurement (the billing data, else the estimate) is built next
  # in this epic; until then it answers in its shape, all of it an estimate.
  echo "0.00 0.00 estimate"
}

# Measures the spend and says it on stderr as <who>, setting GCP_SPEND,
# GCP_SPEND_ESTIMATED and GCP_SPEND_SOURCE (what gcp_spend_env prints);
# returns 3 when it cannot be measured: gcp_spend failed, or its output is
# not exactly one record of two amounts and one of the three sources. Under
# stack-up's combined start (gcp_stack_up), gcp-up.sh takes stack-up's
# record, _SANDCASTLE_GCP_SPEND_MEASURED, instead of measuring again: one
# measure decides for both stands. stack-up alone sets it.
gcp_spend_measure() { # who
  local line taken=""
  if [[ -v _SANDCASTLE_GCP_SPEND_MEASURED ]]; then
    line="$_SANDCASTLE_GCP_SPEND_MEASURED" taken=" (stack-up's measure)"
  else
    line="$(gcp_spend)" || line=""
  fi
  [[ "$line" =~ ^[0-9]+\.[0-9]{2}\ [0-9]+\.[0-9]{2}\ (billing|billing\+estimate|estimate)$ ]] || {
    echo "$1: the spend of $GCP_PROJECT could not be measured" >&2
    return 3
  }
  read -r GCP_SPEND GCP_SPEND_ESTIMATED GCP_SPEND_SOURCE <<<"$line"
  echo "$1: the spend of $GCP_PROJECT so far is \$$GCP_SPEND of the limit \$$(printf '%.2f' "$GCP_SPEND_LIMIT") (\$$GCP_SPEND_ESTIMATED of it estimated at Google's published prices; source: $GCP_SPEND_SOURCE)$taken" >&2
}

# gcp_spend_measure, then returns 3, saying that nothing started, when the
# spend is unmeasured or has reached GCP_SPEND_LIMIT.
gcp_spend_check() { # who
  gcp_spend_measure "$1" && awk -v s="$GCP_SPEND" -v l="$GCP_SPEND_LIMIT" 'BEGIN {exit !(s < l)}' || {
    echo "$1: the spend is unknown or has reached the limit: nothing started" >&2
    return 3
  }
}

# The spend's lines of gcp.env and of gcp-down.sh's output (stdout, one
# shell-quoted KEY=value per line), after gcp_spend_check.
gcp_spend_env() {
  printf '%s=%q\n' \
    SANDCASTLE_GCP_SPEND "$GCP_SPEND" \
    SANDCASTLE_GCP_SPEND_ESTIMATED "$GCP_SPEND_ESTIMATED" \
    SANDCASTLE_GCP_SPEND_SOURCE "$GCP_SPEND_SOURCE" \
    SANDCASTLE_GCP_SPEND_LIMIT "$(printf '%.2f' "$GCP_SPEND_LIMIT")"
}
