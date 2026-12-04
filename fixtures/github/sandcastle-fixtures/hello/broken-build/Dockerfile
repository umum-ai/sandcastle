FROM busybox:1.37
COPY serve.sh /serve.sh
# This branch must fail to build, after more lines of output than a
# failure's excerpt holds.
RUN for n in $(seq 1 40); do echo "broken-build: output line $n of 40"; done; \
    echo "broken-build: this step fails on purpose" && exit 3
CMD ["sh", "/serve.sh"]
