FROM rust:1.75-slim AS build
WORKDIR /src
COPY . .
RUN cargo build --release
FROM debian:bookworm-slim
COPY --from=build /src/target/release/nexoroute /nexoroute
COPY nexoroute.json /nexoroute.json
EXPOSE 20128
ENTRYPOINT ["/nexoroute"]
