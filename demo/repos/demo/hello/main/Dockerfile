# The demo service: answers on :8080 with its greeting and the commit SHA it
# was deployed from, which arrives at runtime in SANDCASTLE_SHA (never at build),
# and the content of the stand's private package. Its image also carries the
# migration the stack's job runs (migrate.sh).
# The package: with PKG_URL given (a build arg the Google Cloud stand's config
# gives: a Cloud Storage object's media URL), fetched with the build secret
# pkg_token as a bearer token (the builder's access token); without it, none.
# Only the package reaches the image, never the token.
FROM alpine:3.22 AS package
ARG PKG_URL=""
RUN --mount=type=secret,id=pkg_token \
    if [ -z "$PKG_URL" ]; then echo none; \
    else wget -q -O - --header "Authorization: Bearer $(cat /run/secrets/pkg_token)" "$PKG_URL"; fi >/package.txt

FROM busybox:1.37
COPY --from=package /package.txt /package.txt
COPY greeting.txt /greeting.txt
COPY migrate.sh /migrate.sh
EXPOSE 8080
CMD ["sh", "-c", "mkdir -p /www && { cat /greeting.txt; echo \"sha: ${SANDCASTLE_SHA:-unknown}\"; echo \"package: $(cat /package.txt)\"; } > /www/index.html && exec httpd -f -p 8080 -h /www"]
