# The sandcastle image: serve, the converge job and the stand's fake GitHub
# on Cloud Run (bootstrap/gcp). Its build context is the key's copy of the
# repository's sources that gcp-up.sh stages under its directory, with the
# stand's control repository at .stand/control.

# The Rust of mise.toml's [tools] rust.
FROM rust:1.100.0-trixie AS build
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY xtask xtask
RUN cargo build --release --locked -p sandcastle
# The pinned OpenTofu (mise.toml's), checked against its release's sums.
ARG TOFU_VERSION=1.13.11
WORKDIR /tofu
RUN base="https://github.com/opentofu/opentofu/releases/download/v${TOFU_VERSION}" \
 && curl -fsSLO "$base/tofu_${TOFU_VERSION}_linux_amd64.tar.gz" \
 && curl -fsSLO "$base/tofu_${TOFU_VERSION}_SHA256SUMS" \
 && grep " tofu_${TOFU_VERSION}_linux_amd64.tar.gz\$" "tofu_${TOFU_VERSION}_SHA256SUMS" | sha256sum -c - \
 && tar -xzf "tofu_${TOFU_VERSION}_linux_amd64.tar.gz" tofu

FROM debian:trixie-slim
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /tofu/tofu /usr/local/bin/tofu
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
# The fake GitHub's repositories on the stand.
COPY demo/repos /stand/repos
COPY .stand/control /stand/control
ENTRYPOINT ["sandcastle"]
