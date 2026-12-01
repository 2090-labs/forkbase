# Chronobase with the Chronos engine beside it (chronos mode runs it; postgres mode will use it for agent worlds).
#
#   docker build -f deploy/Dockerfile --build-arg ENGINE_VERSION=0.9.1 -t chronobase .
#
# The engine comes from its signed GitHub release; its checksum is checked against the release's SHA256SUMS.

FROM node:22-bookworm-slim AS dashboard
WORKDIR /src/dashboard
COPY dashboard/package.json dashboard/package-lock.json ./
RUN npm ci
COPY dashboard/ ./
RUN npm run build

FROM rust:1.90-bookworm AS build
WORKDIR /src
COPY . .
COPY --from=dashboard /src/dashboard/out dashboard/out
RUN cargo build --profile dist --locked -p chronobase && cp target/dist/chronobase /chronobase

FROM debian:bookworm-slim AS engine
ARG ENGINE_VERSION=0.9.1
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
RUN set -eu; \
    case "$TARGETARCH" in amd64) t=x86_64-unknown-linux-musl ;; arm64) t=aarch64-unknown-linux-musl ;; *) echo "unsupported $TARGETARCH"; exit 1 ;; esac; \
    base="https://github.com/2090-labs/Chronos-DB/releases/download/v${ENGINE_VERSION}"; \
    curl -fsSLO "$base/chronos-$t.tar.gz"; curl -fsSLO "$base/SHA256SUMS"; \
    grep " chronos-$t.tar.gz\$" SHA256SUMS | sha256sum -c -; \
    tar -xzf "chronos-$t.tar.gz"; install -m 755 chronos /chronos; mkdir -p /data

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /chronobase /usr/local/bin/chronobase
COPY --from=engine /chronos /usr/local/bin/chronos
# The data folder belongs to the image's nonroot user (65532), so a fresh named volume starts writable.
COPY --from=engine --chown=65532:65532 /data /data
ENV CHRONOBASE_DATA=/data CHRONOBASE_LISTEN=0.0.0.0:8000 CHRONOBASE_CHRONOS_BIN=/usr/local/bin/chronos
VOLUME /data
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/chronobase"]
CMD ["start"]
