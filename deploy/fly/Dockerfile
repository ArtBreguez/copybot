# Dry-mode engine image for Fly.io.
#
# Build context is the REPOSITORY ROOT. Build on Fly's remote builder only:
#   fly deploy --remote-only --ha=false --config deploy/fly/fly.toml --dockerfile deploy/fly/Dockerfile
# Never build this image on a small local machine: the release profile uses fat LTO.

FROM rust:1.93.1-slim-bookworm AS build
WORKDIR /src
COPY rust-toolchain.toml ./
COPY hot ./hot
RUN cargo build --release --locked --manifest-path hot/Cargo.toml --bin copybot-hot

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 copybot \
 && useradd --system --uid 10001 --gid 10001 --home-dir /app --shell /usr/sbin/nologin copybot \
 && mkdir -p /app/config /app/dashboard /data

# Only the engine binary and the one dashboard asset it reads at request time.
COPY --from=build /src/hot/target/release/copybot-hot /app/copybot-hot
COPY deploy/dashboard/pool.html /app/dashboard/pool.html
COPY deploy/fly/entrypoint.sh /app/entrypoint.sh
RUN chmod 0555 /app/copybot-hot /app/entrypoint.sh \
 && chmod 0444 /app/dashboard/pool.html

# The dashboard stays on loopback (the engine binds 127.0.0.1 only) and is not routed.
# Only the health listener is bound on all interfaces; it answers GET /health and nothing else.
ENV DASHBOARD_PORT=8807 \
    POOL_PAGE=/app/dashboard/pool.html \
    HEALTH_PORT=8080
WORKDIR /data
EXPOSE 8080

# Starts as root only so the freshly mounted volume can be handed to the service user;
# entrypoint.sh then drops to uid 10001 before executing the engine.
ENTRYPOINT ["/app/entrypoint.sh"]
CMD ["/app/config/copybot2.toml"]
