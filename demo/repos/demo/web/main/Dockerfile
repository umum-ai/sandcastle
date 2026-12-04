# The demo's second service: answers on :8080 with its greeting, the commit SHA
# it was deployed from (SANDCASTLE_SHA) and the URL of the hello service it is
# wired to (SANDCASTLE_HELLO_URL), both given by the stack at runtime.
FROM busybox:1.37
COPY greeting.txt /greeting.txt
EXPOSE 8080
CMD ["sh", "-c", "mkdir -p /www && { cat /greeting.txt; echo \"sha: ${SANDCASTLE_SHA:-unknown}\"; echo \"hello: <a href='${SANDCASTLE_HELLO_URL:-}'>${SANDCASTLE_HELLO_URL:-unknown}</a>\"; } > /www/index.html && exec httpd -f -p 8080 -h /www"]
