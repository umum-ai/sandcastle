# The sandcastle image, one recipe for a release and a stand, by its stages:
# `binary`, the static binary a release publishes; `image`, the released
# image (serve and the jobs of bootstrap/gcp); `stand`, that image with the
# stand's parts. GitHub Actions builds it from the repository root, each
# platform on its own machine (.github/workflows/release.yml and image.yml).

# cargo-chef on the Rust of mise.toml's [tools] rust: the dependencies are
# a layer of their own, built again only when a manifest or the lock changes.
# Alpine's Rust builds for musl, its binary static.
FROM lukemathwalker/cargo-chef:0.1.78-rust-1.100.0-alpine3.24 AS chef
WORKDIR /src

FROM chef AS plan
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY xtask xtask
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS build
COPY --from=plan /src/recipe.json recipe.json
RUN cargo chef cook --release --locked -p sandcastle-cli --recipe-path recipe.json
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY xtask xtask
RUN cargo build --release --locked -p sandcastle-cli

FROM scratch AS binary
COPY --from=build /src/target/release/sandcastle /sandcastle

# The default OpenTofu, mise.toml's, of the platform that is built.
FROM ghcr.io/opentofu/opentofu:1.13.11-minimal AS tofu

FROM debian:trixie-slim AS image
COPY --from=chef /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=tofu /usr/local/bin/tofu /usr/local/bin/tofu
COPY --from=binary /sandcastle /usr/local/bin/sandcastle
# The data directory's secret files, each a link to the volume Cloud Run
# mounts it in, so the local adapter's secret() reads them as they are. The
# link password is optional: without its volume the link leads nowhere, which
# secret() reads as none.
RUN mkdir -p /var/lib/sandcastle/secrets \
 && for f in signing-key github-app-id github-app-key github-app-client-secret github-webhook-secret link-password; do \
      ln -s "/secrets/$f/$f" "/var/lib/sandcastle/secrets/$f"; \
    done
# The skills serve serves over MCP.
COPY skills /usr/share/sandcastle/skills
ENV SANDCASTLE_SKILLS_DIR=/usr/share/sandcastle/skills
ENTRYPOINT ["sandcastle"]

FROM image AS stand
# The fake GitHub's repositories on the stand: demo/repos, and the control
# repository (stack-lib/settings.sh's CONTROL_REPO and CONTROL_PATH), whose
# file on each branch links to the stand's secret that Cloud Run mounts
# (gcp-up.sh): control on main, control-two-installations on
# two-installations, each stand's own config. Beside it the roots example's
# repository (stack-lib/roots.sh's PLATFORM_REPO), its branches those of
# platform_repo, each root's code one of the stand's secrets too
# (stack-lib/gcp-roots.sh's GCP_ROOTS_FILES): it declares the stand's bucket.
COPY demo/repos /stand/repos
RUN mkdir -p /stand/control/demo/control/main /stand/control/demo/control/two-installations \
 && ln -s /secrets/control/control /stand/control/demo/control/main/sandcastle.yaml \
 && ln -s /secrets/control-two-installations/control-two-installations \
      /stand/control/demo/control/two-installations/sandcastle.yaml \
 && p=/stand/control/demo/platform && mkdir -p "$p"/main/roots/network "$p"/main/roots/app \
      "$p"/network-change/roots/network "$p"/network-app-change/roots/network "$p"/network-app-change/roots/app \
 && echo main >"$p"/network-change/.base && echo main >"$p"/network-app-change/.base \
 && ln -s /secrets/roots-network/roots-network "$p"/main/roots/network/main.tf \
 && ln -s /secrets/roots-app/roots-app "$p"/main/roots/app/main.tf \
 && ln -s /secrets/roots-network-change/roots-network-change "$p"/network-change/roots/network/main.tf \
 && ln -s /secrets/roots-network-change/roots-network-change "$p"/network-app-change/roots/network/main.tf \
 && ln -s /secrets/roots-app-change/roots-app-change "$p"/network-app-change/roots/app/main.tf

# What a build that names no stage makes.
FROM image
