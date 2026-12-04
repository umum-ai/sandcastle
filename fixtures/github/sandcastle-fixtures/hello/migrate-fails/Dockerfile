FROM busybox:1.37
COPY serve.sh migrate.sh /
COPY migrations /migrations
COPY --chmod=0755 index.cgi /www/cgi-bin/index.cgi
EXPOSE 8080
CMD ["sh", "/serve.sh"]
