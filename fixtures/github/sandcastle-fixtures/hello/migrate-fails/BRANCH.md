The `hello` service with a first migration that fails: its first migration
job prints many lines, then exits non-zero, so the second job never runs.
