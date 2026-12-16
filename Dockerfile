# NEXOROUTE — multi-stage build. Runs anywhere Docker runs:
# VPS, shared hosting with Docker, home server, NAS, laptop.
FROM rust:1.75-slim AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates wget \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -r nexoroute && useradd -r -g nexoroute -d /data nexoroute \
    && mkdir -p /data && chown nexoroute:nexoroute /data
WORKDIR /app
COPY --from=build /src/target/release/nexoroute /app/nexoroute
COPY nexoroute.example.json /app/nexoroute.json
COPY LICENSE NOTICE /app/
EXPOSE 20128
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 CMD wget -qO- http://127.0.0.1:20128/health || exit 1
USER nexoroute
ENTRYPOINT ["/app/nexoroute", "--config", "/app/nexoroute.json"]
