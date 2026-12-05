# The demo service as on main, but it starts listening only after about 30s, so
# the stack's probe sees a refused connection until then.
FROM busybox:1.37
COPY greeting.txt /greeting.txt
COPY migrate.sh /migrate.sh
EXPOSE 8080
CMD ["sh", "-c", "mkdir -p /www && { cat /greeting.txt; echo \"sha: ${SANDCASTLE_SHA:-unknown}\"; } > /www/index.html && sleep 30 && exec httpd -f -p 8080 -h /www"]
