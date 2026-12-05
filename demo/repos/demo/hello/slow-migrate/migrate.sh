#!/bin/sh
# The demo migration job, slow on purpose: it takes about 30s and prints a line
# when it begins and one when it ends, each flushed, so `docker logs` shows the
# first while it runs.
echo "migration begins"
sleep 30
echo "migration ends"
