# The first migration of this branch fails on purpose, after more lines of
# output than a failure's excerpt holds.
for n in $(seq 1 40); do
  echo "migrate-fails: output line $n of 40"
done
echo "migrate-fails: this migration fails on purpose" >&2
exit 4
