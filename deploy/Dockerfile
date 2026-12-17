# syntax=docker/dockerfile:1.7
# FullDesk Server 多阶段极简镜像（内置 Iroh 中继 + 双端口 STUN + QoS 探测 + Web/PWA 主控静态托管）

FROM rust:1.98-slim-bookworm AS builder
WORKDIR /src

RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config ca-certificates \
 && rm -rf /var/lib/apt/lists/*

COPY server/ ./server/
WORKDIR /src/server
RUN cargo build --release --locked --bin FullDesk-server \
 && strip target/release/FullDesk-server

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /opt/fulldesk
COPY --from=builder /src/server/target/release/FullDesk-server /usr/local/bin/FullDesk-server
COPY web/ /opt/fulldesk/web/
COPY LICENSE /opt/fulldesk/LICENSE

VOLUME ["/opt/fulldesk/data"]
EXPOSE 21116/tcp 3340/tcp 7842/udp 3478/udp 3479/udp 21121/udp 21122/udp

HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
  CMD curl -fsS http://127.0.0.1:21116/api/v1/health || exit 1

ENTRYPOINT ["/usr/local/bin/FullDesk-server"]
CMD ["--config", "/opt/fulldesk/config.toml"]
