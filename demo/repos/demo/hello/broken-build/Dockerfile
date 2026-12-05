# The demo service, broken on purpose: a build step fails, so a staging on this
# ref fails at build.
FROM busybox:1.37
COPY greeting.txt /greeting.txt
COPY migrate.sh /migrate.sh
RUN echo "compiling the greeting" && echo "error: greeting.txt: unexpected end of file" >&2 && exit 1
EXPOSE 8080
CMD ["sh", "-c", "exec httpd -f -p 8080 -h /www"]
