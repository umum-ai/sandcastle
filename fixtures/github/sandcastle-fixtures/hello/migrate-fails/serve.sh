# Answers GET / with the commit SHA the stack passes at runtime on its first
# line, then the migrations applied to this staging's history (the volume at
# /data, shared with the migration jobs), each with its time of application
# (index.cgi); GET /health with the SHA alone.
mkdir -p /www
printf '%s' "${SANDCASTLE_SHA:?SANDCASTLE_SHA is not set}" > /www/health
# A slow start, so a staging of `main` is still converging a second after create.
sleep 3
exec httpd -f -p 8080 -h /www
