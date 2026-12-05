# The demo service as on main, but its image build takes about 30s. BuildKit
# caches the slow step after one success; `docker builder prune --force` makes
# it slow again (see demo/README.md).
FROM busybox:1.37
RUN echo "building slowly" && sleep 30
COPY greeting.txt /greeting.txt
COPY migrate.sh /migrate.sh
EXPOSE 8080
CMD ["sh", "-c", "mkdir -p /www && { cat /greeting.txt; echo \"sha: ${SANDCASTLE_SHA:-unknown}\"; } > /www/index.html && exec httpd -f -p 8080 -h /www"]
