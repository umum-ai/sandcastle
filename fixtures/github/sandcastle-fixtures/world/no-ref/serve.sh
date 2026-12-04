# This branch's `world` answers GET /health with 200 and a fixed text that
# lacks the commit it was built for: a probe checking `contains` never passes.
mkdir -p /www
: "${SANDCASTLE_SHA:?SANDCASTLE_SHA is not set}"
printf 'world is up, but this answer names no commit\n' > /www/health
exec httpd -f -p 8080 -h /www
