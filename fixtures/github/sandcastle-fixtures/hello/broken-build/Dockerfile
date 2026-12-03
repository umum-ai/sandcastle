FROM busybox:1.37
COPY serve.sh /serve.sh
# This branch must fail to build.
RUN echo "broken-build: this step fails on purpose" && exit 3
CMD ["sh", "/serve.sh"]
