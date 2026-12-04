# The demo service: answers on :8080 with its greeting and the commit SHA it
# was deployed from, which arrives at runtime in SANDCASTLE_SHA (never at build).
FROM busybox:1.37
COPY greeting.txt /greeting.txt
EXPOSE 8080
CMD ["sh", "-c", "mkdir -p /www && { cat /greeting.txt; echo \"sha: ${SANDCASTLE_SHA:-unknown}\"; } > /www/index.html && exec httpd -f -p 8080 -h /www"]
