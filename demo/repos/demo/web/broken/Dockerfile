# The demo's second service, broken on purpose: its page never shows its SHA,
# so the stack's probe for web never passes.
FROM busybox:1.37
COPY greeting.txt /greeting.txt
EXPOSE 8080
CMD ["sh", "-c", "mkdir -p /www && cat /greeting.txt > /www/index.html && exec httpd -f -p 8080 -h /www"]
