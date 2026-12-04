# Migration job $1 of the `hello` service (`sh /migrate.sh <job>`): applies,
# in order, each migration of /migrations/<job> the history (/data/history,
# on the staging's volume shared with the service) does not list yet, and
# records it there with its time. Replay-safe: a second run applies nothing.
exec 2>&1
job="$1"
echo "migrate job $job: start"
mkdir -p /data
touch /data/history
for file in /migrations/"$job"/*.sh; do
  id="$(basename "$file" .sh)"
  if grep -q "^$id " /data/history; then
    echo "migration $id: already applied"
    continue
  fi
  echo "migration $id: applying"
  sh "$file" || { echo "migration $id: failed"; exit 3; }
  echo "$id $(date -u +%Y-%m-%dT%H:%M:%SZ)" >>/data/history
  echo "migration $id: applied"
done
echo "migrate job $job: done"
