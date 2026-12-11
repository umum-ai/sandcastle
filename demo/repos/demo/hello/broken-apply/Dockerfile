# The demo service, broken on purpose: it builds, but its command exits at
# once, so the Docker provider (must_run = true by default) fails the apply.
FROM busybox:1.37
COPY greeting.txt /greeting.txt
COPY migrate.sh /migrate.sh
EXPOSE 8080
CMD ["sh", "-c", "echo 'hello: GREETING_STORE is not set, exiting' >&2; exit 1"]
