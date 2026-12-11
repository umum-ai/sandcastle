# The demo's asset service: no image. Its `assets` stage is exported with
# `--output type=local` and pushed to the stand's registry as an asset bundle;
# the stack copies the files into a static web server's container. STAGING
# carries the staging's name (the build arg `{name}`), templated into the page,
# so each staging has a build of its own.
FROM busybox:1.37 AS build
ARG STAGING=unknown
COPY public/ /src/
RUN mkdir /out && cp -R /src/. /out/ && sed "s/@STAGING@/${STAGING}/g" /src/index.html > /out/index.html

FROM scratch AS assets
COPY --from=build /out/ /
