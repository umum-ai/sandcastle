# The demo's asset service, broken on purpose: a step of its asset stage
# fails, so a staging on this ref fails at build.
FROM busybox:1.37 AS build
ARG STAGING=unknown
COPY public/ /src/
RUN echo "bundling the site of ${STAGING}" && echo "error: public/index.html: unclosed <body>" >&2 && exit 1

FROM scratch AS assets
COPY --from=build /src/ /
