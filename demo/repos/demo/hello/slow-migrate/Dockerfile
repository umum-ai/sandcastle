# The demo service as on main; only its migration (migrate.sh) is slow.
FROM busybox:1.37
COPY greeting.txt /greeting.txt
COPY migrate.sh /migrate.sh
EXPOSE 8080
CMD ["sh", "-c", "mkdir -p /www && { cat /greeting.txt; echo \"sha: ${SANDCASTLE_SHA:-unknown}\"; } > /www/index.html && exec httpd -f -p 8080 -h /www"]
