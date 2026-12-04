#!/bin/sh
# GET /: the commit SHA, then `migrations:` and one line per migration
# applied, `<id> <time of application>`, in the order applied.
printf 'Content-Type: text/plain\r\n\r\n'
cat /www/health
printf '\nmigrations:\n'
cat /data/history 2>/dev/null
