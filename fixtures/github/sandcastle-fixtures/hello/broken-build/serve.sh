# Answers GET /health with the commit SHA the stack passes at runtime.
mkdir -p /www
printf '%s' "${SANDCASTLE_SHA:?SANDCASTLE_SHA is not set}" > /www/health
exec httpd -f -p 8080 -h /www
