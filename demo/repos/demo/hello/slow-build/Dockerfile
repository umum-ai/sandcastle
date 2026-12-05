# The demo service as on main, but its image build takes about 30s. The
# greeting is copied before the slow step, so a ref with a greeting of its own
# (`slow-build-<x>`, see demo/README.md) misses BuildKit's cache of that step.
FROM busybox:1.37
COPY greeting.txt /greeting.txt
RUN echo "building slowly" && sleep 30
COPY migrate.sh /migrate.sh
EXPOSE 8080
CMD ["sh", "-c", "mkdir -p /www && { cat /greeting.txt; echo \"sha: ${SANDCASTLE_SHA:-unknown}\"; } > /www/index.html && exec httpd -f -p 8080 -h /www"]
