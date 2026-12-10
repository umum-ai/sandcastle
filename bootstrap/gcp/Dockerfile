# The sandcastle image: serve, the converge job and the stand's fake GitHub
# on Cloud Run (bootstrap/gcp), the same for every stand. GitHub Actions
# builds it from the repository root (.github/workflows/image.yml).

# cargo-chef on the Rust of mise.toml's [tools] rust: the dependencies are
# a layer of their own, built again only when a manifest or the lock changes.
FROM lukemathwalker/cargo-chef:0.1.78-rust-1.100.0-trixie AS chef
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
WORKDIR /src

FROM chef AS plan
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY xtask xtask
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS build
COPY --from=plan /src/recipe.json recipe.json
RUN cargo chef cook --release --locked -p sandcastle --recipe-path recipe.json
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY xtask xtask
RUN cargo build --release --locked -p sandcastle

# The pinned OpenTofu (mise.toml's), checked against its release's sums.
FROM chef AS tofu
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
ARG TOFU_VERSION=1.13.11
WORKDIR /tofu
RUN base="https://github.com/opentofu/opentofu/releases/download/v${TOFU_VERSION}" \
 && curl -fsSLO "$base/tofu_${TOFU_VERSION}_linux_amd64.tar.gz" \
 && curl -fsSLO "$base/tofu_${TOFU_VERSION}_SHA256SUMS" \
 && grep " tofu_${TOFU_VERSION}_linux_amd64.tar.gz\$" "tofu_${TOFU_VERSION}_SHA256SUMS" | sha256sum -c - \
 && tar -xzf "tofu_${TOFU_VERSION}_linux_amd64.tar.gz" tofu

FROM debian:trixie-slim
COPY --from=chef /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=tofu /tofu/tofu /usr/local/bin/tofu
COPY --from=build /src/target/release/sandcastle /usr/local/bin/sandcastle
# The data directory's secret files, each a link to the volume Cloud Run
# mounts it in, so the local adapter's secret() reads them as they are.
RUN mkdir -p /var/lib/sandcastle/secrets \
 && for f in signing-key github-app-id github-app-key github-app-client-secret github-webhook-secret; do \
      ln -s "/secrets/$f/$f" "/var/lib/sandcastle/secrets/$f"; \
    done
# The skills serve serves over MCP.
COPY skills /usr/share/sandcastle/skills
ENV SANDCASTLE_SKILLS_DIR=/usr/share/sandcastle/skills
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
ENTRYPOINT ["sandcastle"]
