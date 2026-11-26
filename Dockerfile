FROM rust:1.88-slim-bookworm AS builder

WORKDIR /app
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
RUN cargo build --release --locked --no-default-features --features server --bin csv-server

FROM debian:bookworm-slim

RUN useradd --create-home --uid 10001 csvreader \
    && mkdir -p /data \
    && chown csvreader:csvreader /data

COPY --from=builder /app/target/release/csv-server /usr/local/bin/csv-server

USER csvreader
ENV CSV_DATA_DIR=/data
ENV CSV_SERVER_BIND=0.0.0.0:8080
ENV CSV_MAX_UPLOAD_BYTES=10737418240
VOLUME ["/data"]
EXPOSE 8080

ENTRYPOINT ["/usr/local/bin/csv-server"]
