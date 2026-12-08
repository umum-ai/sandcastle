# The project's spend, which the Google Cloud stand watches (decision 18's
# $10 for the program's whole spend on SANDCASTLE_GCP_TEST_PROJECT); sourced
# by stack-lib/gcp.sh. stack-up.sh checks it once before it starts either
# stand (gcp_stack_up of stack-lib/gcp.sh), gcp-up.sh run alone before it
# creates anything, and gcp-down.sh prints it after its teardown.
#
# The limit is SANDCASTLE_GCP_SPEND_LIMIT, dollars (e.g. 4 or 2.50), 10 when
# unset: a value may lower decision 18's $10, never raise it (above 10, or
# no positive amount, is refused with exit 2). At or past the limit, nothing
# starts (exit BLOCKED of stack-lib.sh: more budget is the owner's to give);
# a spend that cannot be measured is refused the same way, never taken for $0.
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
# Each charge counted once: Cloud Run's and Cloud Build's usage since
# GCP_SPEND_SINCE, which the estimate covers, is matched to the billing
# data by its billing window (the clock hour Google's export reports it in,
# long usage spread over the hours it ran in) and its usage unit
# (`<service>:<unit>`: Cloud Run's vCPU `seconds` and memory
# `byte-seconds`; Cloud Build's `seconds` of each machine class,
# `build-<class>`, the export's SKU naming the machine as the history's
# machineType does: GCP_BUILD_CLASS_SQL). The billed dollars all count; of
# what was measured in a window, only the part its billed usage does not
# reach (in that key) is added, at its estimate's dollars per unit, the
# billed usage taken for the key's cheapest parts (its builds' rates
# differ only by their minutes rounded up).
# Google exports usage late and in no order, so a window it holds nothing
# of, or part of, has that part estimated, whatever later window it holds
# already. Usage it bills in another unit matches nothing and is estimated
# besides: the estimate errs high (the free tiers not deducted,
# request-based prices, a build's minutes rounded up, the whole rounded up
# to the cent). Everything else of the billing data (other services, other
# units, and what came before GCP_SPEND_SINCE) counts as billed.
gcp_spend() {
  local billing source=billing usage
  billing="$(gcp_spend_billing)" || { [[ $? == 1 ]] || return 1; billing="" source=estimate; }
  usage="$(gcp_spend_run "$GCP_SPEND_FROM")" && usage+=$'\n'"$(gcp_spend_builds "$GCP_SPEND_FROM")" || return 1
  printf '%s\n%s\n' "$billing" "$usage" | awk -v s="$source" '
    NF != 5 {next}
    {k = $2 " " $3}
    $1 == "billed" {billed += $5; bu[k] += $4; next}
    $4 > 0 {
      # the measured parts of each key, kept cheapest first (by rate)
      r = $5 / $4; i = ++n[k]
      for (; i > 1 && rate[k, i - 1] > r; i--) {rate[k, i] = rate[k, i - 1]; eu[k, i] = eu[k, i - 1]}
      rate[k, i] = r; eu[k, i] = $4
    }
    END {
      # the billed usage covers the cheapest parts of its key: what it leaves errs high
      for (k in n) for (i = 1; i <= n[k]; i++) {
        c = (bu[k] + 0 < eu[k, i] ? bu[k] + 0 : eu[k, i]); bu[k] -= c
        est += (eu[k, i] - c) * rate[k, i]
      }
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

# What the billing data holds of the project (stdout): `billed <key>
# <hour> <units> <dollars>` lines, the cost with its credits and the usage
# in its unit, <key> `run:<unit>` or `build-<class>:<unit>` (the
# export's usage.unit; the class of its SKU, GCP_BUILD_CLASS_SQL) with
# the hour (seconds since the epoch) of its billing window
# for Cloud Run's and Cloud Build's since GCP_SPEND_SINCE, else `other 0`.
# Exit 1 when it is unreadable (no export, no right to read it, `bq`
# failing) or not in dollars; exit 2 when it answers in part: `bq query`
# returns 100 rows unless told otherwise, so each row carries the count of
# all, and fewer rows than that cannot establish what was billed.
gcp_spend_billing() {
  local table csv
  table="$(gcp_billing_table)" && [[ "$table" =~ ^[a-z][a-z0-9-]*\.[A-Za-z0-9_]+\.[A-Za-z0-9_]+$ ]] || return 1
  csv="$(bq query --project_id="$GCP_PROJECT" --nouse_legacy_sql --format=csv --quiet --max_rows=1000000 "SELECT currency, k, usage_hour,
      ROUND(SUM(units), 6) AS units, ROUND(SUM(cost), 6) AS billed, COUNT(*) OVER () AS row_count
    FROM (SELECT currency,
        IF(covered, CONCAT(IF(service.description = 'Cloud Run', 'run', CONCAT('build-', $GCP_BUILD_CLASS_SQL)), ':',
          IFNULL(REPLACE(usage.unit, ' ', '-'), 'none')), 'other') AS k,
        IF(covered, UNIX_SECONDS(TIMESTAMP_TRUNC(usage_start_time, HOUR)), 0) AS usage_hour,
        IF(covered, IFNULL(usage.amount, 0), 0) AS units,
        cost + IFNULL((SELECT SUM(c.amount) FROM UNNEST(credits) c), 0) AS cost
      FROM (SELECT *, service.description IN ('Cloud Run', 'Cloud Build')
          AND usage_start_time >= TIMESTAMP('$GCP_SPEND_SINCE') AS covered
        FROM \`$table\` WHERE project.id = '$GCP_PROJECT'))
    GROUP BY currency, k, usage_hour")" || return 1
  tail -n +2 <<<"$csv" | awk -F, '
    function num(v) {return v ~ /^-?[0-9]+(\.[0-9]+)?([eE][-+]?[0-9]+)?$/}
    NF == 0 {next}
    NF != 6 || $1 != "USD" || $2 !~ /^(other|(run|build-(standard|medium|highcpu-8|highcpu-32)):[A-Za-z0-9._-]+)$/ || $3 !~ /^[0-9]+$/ ||
      !num($4) || !num($5) || $6 !~ /^[0-9]+$/ {bad = 1; exit}
    {print "billed", $2, $3, $4, $5; n++; all = $6}
    END {exit bad ? bad : (n != all + 0 ? 2 : 0)}'
}

# The estimate of Cloud Run since <from> (stdout, `estimated run:seconds
# <hour> <vCPU-seconds> <dollars>` and `estimated run:byte-seconds <hour>
# <byte-seconds> <dollars>` lines): the vCPU-seconds and GiB-seconds Cloud
# Monitoring holds of every service and job of the project (whatever their
# sizes; its last minutes not yet visible), summed by the minute up to the
# last whole one (the windows end at the interval's end, so each lies in
# one clock hour), by the hour each minute lies in, at
# GCP_PRICE_VCPU_SECOND and GCP_PRICE_GIB_SECOND. Nonzero when Monitoring
# cannot be read, or answers in part (executionErrors, unreachable, a next
# page).
gcp_spend_run() { # from-epoch
  local end metric price unit per body points
  gcp_token || return 1 # it comes after every long step of gcp-up and gcp-down
  end="$(date -u +%s)" && end=$((end - end % 60))
  for metric in "cpu $GCP_PRICE_VCPU_SECOND seconds 1" "memory $GCP_PRICE_GIB_SECOND byte-seconds 1073741824"; do
    read -r metric price unit per <<<"$metric"
    body="$(printf 'header = "Authorization: Bearer %s"\n' "$GOOGLE_OAUTH_ACCESS_TOKEN" |
      curl -fsS --max-time 30 -K - -G \
        --data-urlencode "filter=metric.type=\"run.googleapis.com/container/$metric/allocation_time\" AND resource.type=one_of(\"cloud_run_revision\",\"cloud_run_job\")" \
        --data-urlencode "interval.startTime=$(date -u -d "@$1" +%FT%TZ)" \
        --data-urlencode "interval.endTime=$(date -u -d "@$end" +%FT%TZ)" \
        --data-urlencode aggregation.alignmentPeriod=60s \
        --data-urlencode aggregation.perSeriesAligner=ALIGN_SUM --data-urlencode aggregation.crossSeriesReducer=REDUCE_SUM \
        "https://monitoring.googleapis.com/v3/projects/$GCP_PROJECT/timeSeries")" || return 1
    points="$(jq -r 'if (.executionErrors // [] | length) > 0 or (.unreachable // [] | length) > 0 or (.nextPageToken // "") != ""
      then error("a partial answer of Cloud Monitoring") else .timeSeries[]?.points[]? end
      | ((.interval.endTime | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601) - 1) as $t
      | "\($t - $t % 3600) \(.value.doubleValue // (.value.int64Value | tonumber))"' <<<"$body")" || return 1
    awk -v p="$price" -v u="$unit" -v per="$per" 'NF == 2 {printf "estimated run:%s %d %.6f %.9f\n", u, $1, $2 * per, $2 * p}' <<<"$points"
  done
}

# The builds of the project's history in <region> (`global` or the stand's)
# created since <time>, as Cloud Build's JSON.
gcp_builds_since() { # time region
  gcloud builds list --project="$GCP_PROJECT" --region="$2" --limit=10000 --filter="createTime>=\"$1\"" --format=json
}

# The machine class of a Cloud Build SKU (`sku.description`, e.g. "E2
# High CPU 32 Build Time", SQL): `highcpu-32`, `highcpu-8`, `medium`, else
# the default machine's `standard`; the history's machineType has the same
# classes (gcp_spend_builds). shortcut: the SKUs' exact names are
# unverified, matched by their size; QA's walk reads them in the export.
GCP_BUILD_CLASS_SQL="CASE WHEN REGEXP_CONTAINS(LOWER(sku.description), r'(^|[^0-9])32([^0-9]|\$)') THEN 'highcpu-32'
  WHEN REGEXP_CONTAINS(LOWER(sku.description), r'(^|[^0-9])8([^0-9]|\$)') THEN 'highcpu-8'
  WHEN REGEXP_CONTAINS(LOWER(sku.description), r'medium') THEN 'medium' ELSE 'standard' END"

# The estimate of Cloud Build since <from> (stdout, `estimated
# build-<class>:seconds <hour> <seconds> <dollars>` lines, the classes of
# GCP_BUILD_CLASS_SQL): of each build of the
# project's history, global and in GCP_REGION, the minutes it ran after
# <from> (until now while it runs), rounded up, at its machine type's
# build-minute (the default machine, e2-standard-2, $0.006), spread over
# the clock hours it ran in by its seconds in each, as Google's export
# reports long usage. Nonzero when either history cannot be read.
gcp_spend_builds() { # from-epoch
  local since global regional
  # a build lasts at most its timeout, an hour: one created before <from> may run past it
  since="$(date -u -d "@$(($1 - 3600))" +%FT%TZ)"
  global="$(gcp_builds_since "$since" global)" && regional="$(gcp_builds_since "$since" "$GCP_REGION")" || return 1
  printf '%s\n%s\n' "$global" "$regional" | jq -nr --argjson from "$1" --argjson now "$(date -u +%s)" '
    def t: sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601;
    def class: if test("HIGHCPU_32$") then "highcpu-32" elif test("HIGHCPU_8$") then "highcpu-8" elif . == "E2_MEDIUM" then "medium" else "standard" end;
    def price: {"highcpu-32": 0.064, "highcpu-8": 0.016, "medium": 0.003, "standard": 0.006}[class];
    inputs[] | select(.startTime) # queued, never started
    | ([(.startTime | t), $from] | max) as $a | (if .finishTime then .finishTime | t else $now end) as $b
    | select($b > $a)
    | ((($b - $a + 59) / 60 | floor) * (.options.machineType // "" | price)) as $d
    | range($a - $a % 3600; $b; 3600) as $h
    | (([$h + 3600, $b] | min) - ([$h, $a] | max)) as $s
    | "estimated build-\(.options.machineType // "" | class):seconds \($h) \($s) \($d * $s / ($b - $a))"'
}

# Measures the spend and says it on stderr as <who>, setting GCP_SPEND,
# GCP_SPEND_ESTIMATED and GCP_SPEND_SOURCE (what gcp_spend_env prints);
# returns BLOCKED when it cannot be measured: gcp_spend failed, or its output is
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
    return "$BLOCKED"
  }
  read -r GCP_SPEND GCP_SPEND_ESTIMATED GCP_SPEND_SOURCE <<<"$line"
  echo "$1: the spend of $GCP_PROJECT so far is \$$GCP_SPEND of the limit \$$(printf '%.2f' "$GCP_SPEND_LIMIT") (\$$GCP_SPEND_ESTIMATED of it estimated at Google's published prices; source: $GCP_SPEND_SOURCE)$taken" >&2
}

# gcp_spend_measure, then returns BLOCKED, saying that nothing started, when the
# spend is unmeasured or has reached GCP_SPEND_LIMIT.
gcp_spend_check() { # who
  gcp_spend_measure "$1" && awk -v s="$GCP_SPEND" -v l="$GCP_SPEND_LIMIT" 'BEGIN {exit !(s < l)}' || {
    echo "$1: the spend is unknown or has reached the limit: nothing started" >&2
    return "$BLOCKED"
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
