#!/bin/sh
# The demo migration job: the stack's hello_migrate container runs it after
# every apply and before the probes. hello keeps no database, so it says what
# it applies.
echo "hello migrate: schema for ${SANDCASTLE_SHA:-unknown}"
echo "hello migrate: applied 001_create_greetings"
echo "hello migrate: done, 1 migration applied"
