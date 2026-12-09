# The demo's second service: answers on :8080 with its greeting, the commit SHA
# it was deployed from (SANDCASTLE_SHA) and the URL of the hello service it is
# wired to (SANDCASTLE_HELLO_URL), both given by the stack at runtime, and the
# content of the stand's private package. The build fetches that package from
# PKG_URL (a build arg the stand's config gives) with HTTP basic auth, its
# password the build secret pkg_token: the image keeps the package alone,
# never the token.
FROM busybox:1.37
ARG PKG_URL
SHELL ["/bin/ash", "-o", "pipefail", "-c"]
RUN --mount=type=secret,id=pkg_token,required=true \
    wget -q -O /package.txt --header "Authorization: Basic $(printf 'pkg:%s' "$(cat /run/secrets/pkg_token)" | base64 | tr -d '\n')" "$PKG_URL"
COPY greeting.txt /greeting.txt
EXPOSE 8080
CMD ["sh", "-c", "mkdir -p /www && { cat /greeting.txt; echo \"sha: ${SANDCASTLE_SHA:-unknown}\"; echo \"hello: <a href='${SANDCASTLE_HELLO_URL:-}'>${SANDCASTLE_HELLO_URL:-unknown}</a>\"; echo \"package: $(cat /package.txt)\"; } > /www/index.html && exec httpd -f -p 8080 -h /www"]
