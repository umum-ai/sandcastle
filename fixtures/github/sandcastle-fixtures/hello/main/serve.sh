# Answers GET /health with the commit SHA the stack passes at runtime.
mkdir -p /www
printf '%s' "${SANDCASTLE_SHA:?SANDCASTLE_SHA is not set}" > /www/health
# A slow start, so a staging of `main` is still converging a second after create.
sleep 3
exec httpd -f -p 8080 -h /www
