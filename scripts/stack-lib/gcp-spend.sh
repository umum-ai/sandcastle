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
# of what it does not cover yet) or `estimate` (the billing data unreadable
# by the gcloud account: all of it the estimate of what the project ran
# since milestone 46). Nonzero, saying why on stderr, when the spend cannot
# be measured at all.
#
# Each charge counted once: Cloud Run and Cloud Build since GCP_SPEND_SINCE,
# which the estimate covers, are compared hour by hour (the hour a charge's
# usage starts in, `<service> <hour>`), and each hour counts the larger of
# what the billing data holds of it and what the estimate makes of it, never
# both. Google exports usage late and in no order, so an hour the billing
# data holds nothing of, or less than the estimate, is the estimate's,
# whatever later hour it already holds. The estimate errs high (the free
# tiers not deducted, request-based prices, a build's minutes rounded up),
# so the total is never below the estimate of all that usage. Everything
# else of the billing data (other services, and what came before
# GCP_SPEND_SINCE) counts as billed.
gcp_spend() {
  local billing source=billing usage
  billing="$(gcp_spend_billing)" || billing="" source=estimate
  usage="$(gcp_spend_run "$GCP_SPEND_FROM")" && usage+=$'\n'"$(gcp_spend_builds "$GCP_SPEND_FROM")" || return 1
  printf '%s\n%s\n' "$billing" "$usage" | awk -v s="$source" '
    NF != 4 {next}
    {k = $2 " " $3}
    $1 == "billed" {b[k] += $4; next}
    {e[k] += $4}
    END {
      for (k in e) if (e[k] > b[k] + 0) {est += e[k]; delete b[k]}
      for (k in b) billed += b[k]
      # the estimate rounded up to the cent: it errs high, never low
      c = est * 100 - 1e-6; est = (c <= 0 ? 0 : (c == int(c) ? c : int(c) + 1)) / 100
      if (s == "billing" && est > 0) s = "billing+estimate"
      printf "%.2f %.2f %s\n", billed + est, est, s
    }'
}

# Since when the estimate counts what the project ran: milestone 46's first
# stand (decision 18's $10 is the program's whole spend on the project).
GCP_SPEND_SINCE=2026-12-07T00:00:00Z
GCP_SPEND_FROM="$(date -u -d "$GCP_SPEND_SINCE" +%s)"
# Google's published prices in USD (europe-west1, tier 1), the free tiers
# not deducted, so that the estimate errs high: Cloud Run's vCPU-second and
# GiB-second, request-based (instance-based, and a job's, are cheaper; a
# request's own $0.40 per million is left out), and Cloud Build's
# build-minute by machine type (gcp_spend_builds), each build's minutes
# rounded up.
GCP_PRICE_VCPU_SECOND=0.000024
GCP_PRICE_GIB_SECOND=0.0000025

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

# What the billing data holds of the project (stdout): `billed <service>
# <hour> <dollars>` lines, the cost with its credits, <service> `run` or
# `build` with the hour (seconds since the epoch) its usage starts in, for
# Cloud Run's and Cloud Build's since GCP_SPEND_SINCE, else `other 0`.
# Nonzero when it is unreadable (no export, no right to read it, `bq`
# failing) or not in dollars.
gcp_spend_billing() {
  local table csv
  table="$(gcp_billing_table)" && [[ "$table" =~ ^[a-z][a-z0-9-]*\.[A-Za-z0-9_]+\.[A-Za-z0-9_]+$ ]] || return 1
  csv="$(bq query --project_id="$GCP_PROJECT" --nouse_legacy_sql --format=csv --quiet "SELECT currency, service, hour,
      ROUND(SUM(cost), 6) AS billed
    FROM (SELECT currency,
        IF(covered, IF(service.description = 'Cloud Run', 'run', 'build'), 'other') AS service,
        IF(covered, UNIX_SECONDS(TIMESTAMP_TRUNC(usage_start_time, HOUR)), 0) AS hour,
        cost + IFNULL((SELECT SUM(c.amount) FROM UNNEST(credits) c), 0) AS cost
      FROM (SELECT *, service.description IN ('Cloud Run', 'Cloud Build')
          AND usage_start_time >= TIMESTAMP('$GCP_SPEND_SINCE') AS covered
        FROM \`$table\` WHERE project.id = '$GCP_PROJECT'))
    GROUP BY currency, service, hour")" || return 1
  tail -n +2 <<<"$csv" | awk -F, '
    NF == 0 {next}
    NF != 4 || $1 != "USD" || $2 !~ /^(run|build|other)$/ || $3 !~ /^[0-9]+$/ ||
      $4 !~ /^-?[0-9]+(\.[0-9]+)?([eE][-+]?[0-9]+)?$/ {bad = 1; exit}
    {print "billed", $2, $3, $4}
    END {exit bad}'
}

# The estimate of Cloud Run since <from> (stdout, `estimated run <hour>
# <dollars>` lines): the vCPU-seconds and GiB-seconds Cloud Monitoring
# holds of every service and job of the project (whatever their sizes;
# its last minutes not yet visible), by the hour each of its hourly sums
# starts in, at GCP_PRICE_VCPU_SECOND and GCP_PRICE_GIB_SECOND. Nonzero
# when Monitoring cannot be read, or answers in part (executionErrors,
# unreachable, a next page).
gcp_spend_run() { # from-epoch
  local now metric price body points
  now="$(date -u +%s)"
  for metric in "cpu $GCP_PRICE_VCPU_SECOND" "memory $GCP_PRICE_GIB_SECOND"; do
    read -r metric price <<<"$metric"
    body="$(printf 'header = "Authorization: Bearer %s"\n' "$GOOGLE_OAUTH_ACCESS_TOKEN" |
      curl -fsS --max-time 30 -K - -G \
        --data-urlencode "filter=metric.type=\"run.googleapis.com/container/$metric/allocation_time\" AND resource.type=one_of(\"cloud_run_revision\",\"cloud_run_job\")" \
        --data-urlencode "interval.startTime=$(date -u -d "@$1" +%FT%TZ)" \
        --data-urlencode "interval.endTime=$(date -u -d "@$now" +%FT%TZ)" \
        --data-urlencode aggregation.alignmentPeriod=3600s \
        --data-urlencode aggregation.perSeriesAligner=ALIGN_SUM --data-urlencode aggregation.crossSeriesReducer=REDUCE_SUM \
        "https://monitoring.googleapis.com/v3/projects/$GCP_PROJECT/timeSeries")" || return 1
    points="$(jq -r 'if (.executionErrors // [] | length) > 0 or (.unreachable // [] | length) > 0 or (.nextPageToken // "") != ""
      then error("a partial answer of Cloud Monitoring") else .timeSeries[]?.points[]? end
      | ((.interval.startTime // .interval.endTime) | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601) as $t
      | "\($t - $t % 3600) \(.value.doubleValue // (.value.int64Value | tonumber))"' <<<"$body")" || return 1
    awk -v p="$price" 'NF == 2 {printf "estimated run %d %.9f\n", $1, $2 * p}' <<<"$points"
  done
}

# The builds of the project's history in <region> (`global` or the stand's)
# created since <time>, as Cloud Build's JSON.
gcp_builds_since() { # time region
  gcloud builds list --project="$GCP_PROJECT" --region="$2" --limit=10000 --filter="createTime>=\"$1\"" --format=json
}

# The estimate of Cloud Build since <from> (stdout, `estimated build <hour>
# <dollars>` lines): of each build of the project's history, global and in
# GCP_REGION, the minutes it ran after <from> (until now while it runs),
# rounded up, at its machine type's build-minute (the default machine,
# e2-standard-2, $0.006), by the hour it started in. Nonzero when either
# history cannot be read.
gcp_spend_builds() { # from-epoch
  local since global regional
  # a build lasts at most its timeout, an hour: one created before <from> may run past it
  since="$(date -u -d "@$(($1 - 3600))" +%FT%TZ)"
  global="$(gcp_builds_since "$since" global)" && regional="$(gcp_builds_since "$since" "$GCP_REGION")" || return 1
  printf '%s\n%s\n' "$global" "$regional" | jq -nr --argjson from "$1" --argjson now "$(date -u +%s)" '
    def t: sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601;
    def price: if test("HIGHCPU_32$") then 0.064 elif test("HIGHCPU_8$") then 0.016 elif . == "E2_MEDIUM" then 0.003 else 0.006 end;
    inputs[] | select(.startTime) # queued, never started
    | ([(.startTime | t), $from] | max) as $a | (if .finishTime then .finishTime | t else $now end) as $b
    | select($b > $a)
    | "estimated build \($a - $a % 3600) \((($b - $a + 59) / 60 | floor) * (.options.machineType // "" | price))"'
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
