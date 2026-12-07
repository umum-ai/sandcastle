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
  local billed=0 run_from build_from billing source=estimate run build estimated
  run_from="$(date -u -d "$GCP_SPEND_SINCE" +%s)" build_from="$run_from"
  if billing="$(gcp_spend_billing)"; then
    read -r billed run build <<<"$billing"
    ((run == 0)) || run_from="$run"
    ((build == 0)) || build_from="$build"
    source=billing
  fi
  run="$(gcp_spend_run "$run_from")" || return 1
  build="$(gcp_spend_builds "$build_from")" || return 1
  # the estimate rounded up to the cent: it errs high, never low
  estimated="$(awk -v r="$run" -v b="$build" 'BEGIN {c = (r + b) * 100; printf "%.2f", (c == int(c) ? c : int(c) + 1) / 100}')"
  [[ "$source" == estimate || "$estimated" == 0.00 ]] || source="billing+estimate"
  awk -v b="$billed" -v e="$estimated" -v s="$source" 'BEGIN {printf "%.2f %.2f %s\n", b + e, e, s}'
}

# Since when, without billing data, the estimate counts what the project
# ran: milestone 46's first stand (decision 18's $10 is the program's whole
# spend on the project).
GCP_SPEND_SINCE=2026-12-07T00:00:00Z
# Google's published prices in USD (europe-west1, tier 1), the free tiers
# not deducted, so that the estimate errs high: a Cloud Run instance-second
# at the largest size the stand ran (1 vCPU at $0.000024 and 2 GiB at
# $0.0000025 per GiB-second, request-based: instance-based is cheaper), and
# Cloud Build's build-minute by machine type, each build's minutes rounded up.
GCP_PRICE_RUN_SECOND=0.000029
gcp_price_build_minute() { # machine type
  case "$1" in
    *HIGHCPU_32) echo 0.064 ;;
    *HIGHCPU_8) echo 0.016 ;;
    E2_MEDIUM) echo 0.003 ;;
    *) echo 0.006 ;; # the default machine, e2-standard-2
  esac
}

# The billing export's table (stdout, `<project>.<dataset>.<table>`):
# SANDCASTLE_GCP_BILLING_TABLE when set, else the first standard usage
# cost export (gcp_billing_export_v1_*) in a dataset of the project that
# `bq` lists (its errors unsaid: an unreadable export is the estimate's
# case, which the source names). Nonzero when there is none or `bq` cannot
# list.
gcp_billing_table() {
  [[ -z "${SANDCASTLE_GCP_BILLING_TABLE:-}" ]] || { echo "$SANDCASTLE_GCP_BILLING_TABLE"; return; }
  command -v bq >/dev/null || return 1
  local datasets ds
  datasets="$(bq ls --project_id="$GCP_PROJECT" --format=json 2>/dev/null | jq -r '.[]?.datasetReference.datasetId')" || return 1
  for ds in $datasets; do
    bq ls --project_id="$GCP_PROJECT" --format=json "$GCP_PROJECT:$ds" 2>/dev/null |
      jq -r --arg d "$GCP_PROJECT.$ds." '.[]?.tableReference.tableId | select(startswith("gcp_billing_export_v1_")) | $d + .'
  done | head -n 1 | grep .
}

# What the billing data holds of the project (stdout, one line): `<billed>
# <run> <build>`, the cost with its credits in dollars, and the end of the
# last hour it covers of Cloud Run and of Cloud Build (seconds since the
# epoch, 0 for a service it holds nothing of: the estimate covers the rest).
# Nonzero when it is unreadable (no export, no right to read it, `bq`
# failing) or not in dollars.
gcp_spend_billing() {
  local table csv currency billed run build
  table="$(gcp_billing_table)" && [[ "$table" =~ ^[a-z][a-z0-9-]*\.[A-Za-z0-9_]+\.[A-Za-z0-9_]+$ ]] || return 1
  csv="$(bq query --project_id="$GCP_PROJECT" --nouse_legacy_sql --format=csv --quiet "SELECT
      IFNULL(ANY_VALUE(currency), 'USD') AS currency,
      ROUND(IFNULL(SUM(cost), 0) + IFNULL(SUM((SELECT SUM(c.amount) FROM UNNEST(credits) c)), 0), 2) AS billed,
      IFNULL(UNIX_SECONDS(MAX(IF(service.description = 'Cloud Run', usage_end_time, NULL))), 0) AS run,
      IFNULL(UNIX_SECONDS(MAX(IF(service.description = 'Cloud Build', usage_end_time, NULL))), 0) AS build
    FROM \`$table\` WHERE project.id = '$GCP_PROJECT'")" || return 1
  IFS=, read -r currency billed run build <<<"$(tail -n 1 <<<"$csv")"
  [[ "$currency" == USD && "$billed" =~ ^-?[0-9]+(\.[0-9]+)?$ && "$run" =~ ^[0-9]+$ && "$build" =~ ^[0-9]+$ ]] || return 1
  echo "$billed $run $build"
}

# The estimate of Cloud Run since <from> (stdout, dollars): the billable
# instance time of every service and job of the project that Cloud
# Monitoring holds (its last minutes not yet visible), at
# GCP_PRICE_RUN_SECOND. Nonzero when Monitoring cannot be read.
gcp_spend_run() { # from-epoch
  local now period seconds
  now="$(date -u +%s)" && period=$((now - $1 < 60 ? 60 : now - $1))
  seconds="$(printf 'header = "Authorization: Bearer %s"\n' "$GOOGLE_OAUTH_ACCESS_TOKEN" |
    curl -fsS --max-time 30 -K - -G \
      --data-urlencode 'filter=metric.type="run.googleapis.com/container/billable_instance_time"' \
      --data-urlencode "interval.startTime=$(date -u -d "@$(($1))" +%FT%TZ)" \
      --data-urlencode "interval.endTime=$(date -u -d "@$now" +%FT%TZ)" \
      --data-urlencode "aggregation.alignmentPeriod=${period}s" \
      --data-urlencode aggregation.perSeriesAligner=ALIGN_SUM --data-urlencode aggregation.crossSeriesReducer=REDUCE_SUM \
      "https://monitoring.googleapis.com/v3/projects/$GCP_PROJECT/timeSeries" |
    jq -e '[.timeSeries[]?.points[]?.value | .doubleValue // (.int64Value | tonumber?) // 0] | add // 0')" || return 1
  awk -v s="$seconds" -v p="$GCP_PRICE_RUN_SECOND" 'BEGIN {printf "%.6f", s * p}'
}

# The builds of the project's history created since <time> (Cloud Build's
# global ones, or those of a --region), `<start>\t<finish>\t<machine>` lines.
gcp_builds_since() { # time [--region=<region>]
  gcloud builds list --project="$GCP_PROJECT" "${@:2}" --limit=10000 --filter="createTime>=\"$1\"" \
    --format='value(startTime,finishTime,options.machineType)'
}

# The estimate of Cloud Build since <from> (stdout, dollars): of each build
# of the project's history, global and in GCP_REGION, the minutes it ran
# after <from> (until now while it runs), rounded up, at its machine's price.
# Nonzero when the history cannot be read.
gcp_spend_builds() { # from-epoch
  local now since builds regional start finish machine total=0 a b
  now="$(date -u +%s)"
  # a build lasts at most its timeout, an hour: one created before <from> may run past it
  since="$(date -u -d "@$(($1 - 3600))" +%FT%TZ)"
  builds="$(gcp_builds_since "$since")" && regional="$(gcp_builds_since "$since" --region="$GCP_REGION")" || return 1
  while IFS=$'\t' read -r start finish machine; do
    [[ -n "$start" ]] || continue # queued, never started
    a="$(date -u -d "$start" +%s)" && b="$now" || return 1
    [[ -z "$finish" ]] || b="$(date -u -d "$finish" +%s)" || return 1
    ((a > $1)) || a=$1
    ((b > a)) || continue
    total="$(awk -v t="$total" -v m=$(((b - a + 59) / 60)) -v p="$(gcp_price_build_minute "$machine")" 'BEGIN {printf "%.6f", t + m * p}')"
  done < <(printf '%s\n%s\n' "$builds" "$regional")
  echo "$total"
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
