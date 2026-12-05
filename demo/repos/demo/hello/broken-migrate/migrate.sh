#!/bin/sh
# The demo migration job, broken on purpose: it fails, so a staging on this ref
# fails at migrate.
echo "hello migrate: schema for ${SANDCASTLE_SHA:-unknown}"
echo "hello migrate: applied 001_create_greetings"
echo "hello migrate: applying 002_add_language"
echo "ERROR: 002_add_language: column \"language\" of relation \"greetings\" already exists" >&2
exit 1
