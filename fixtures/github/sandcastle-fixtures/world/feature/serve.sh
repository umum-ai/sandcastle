# The `world` service: answers GET /health with the commit SHA the stack
# passes at runtime, like `hello`, from a tree of its own.
mkdir -p /www
printf '%s' "${SANDCASTLE_SHA:?SANDCASTLE_SHA is not set}" > /www/health
exec httpd -f -p 8080 -h /www
