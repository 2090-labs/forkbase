# Build with dist/linux-arm64 as the context. Use the same executable as the host.
FROM ghcr.io/2090-labs/forkbase:1.0.1@sha256:75fbc666f5a975b0c752cd8c141fad23f9bf1984421837a6f65a7bc7e842269b AS engine
FROM node:22-bookworm-slim@sha256:bb1bfa8eeb0ecbb463fc52f1b689d147b73f53cc57ab6cf0d22eb27504e27070 AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends python3 ca-certificates \
    && rm -rf /var/lib/apt/lists/* && install -d -o 65532 -g 65532 /data
COPY --from=engine /usr/local/bin/chronos /usr/local/bin/chronos
ENV FORKBASE_DATA=/data FORKBASE_POLICIES=/data/policies FORKBASE_LISTEN=0.0.0.0:8000 FORKBASE_CHRONOS_BIN=/usr/local/bin/chronos \
    FORKBASE_NODE_BIN=/usr/local/bin/node FORKBASE_PYTHON_BIN=/usr/bin/python3
USER 65532:65532
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/forkbase"]
CMD ["start"]

FROM runtime AS tenant
COPY --chmod=755 forkbase /usr/local/bin/forkbase
