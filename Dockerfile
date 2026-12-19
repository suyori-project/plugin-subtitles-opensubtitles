FROM docker.io/library/rust:1-slim-bookworm AS builder
WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends cmake build-essential pkg-config ca-certificates && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY src ./src
ARG CARGO_BUILD_JOBS
RUN cargo build --release --locked --bin suyori-plugin-subtitles-opensubtitles

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=builder /src/target/release/suyori-plugin-subtitles-opensubtitles /usr/local/bin/suyori-plugin-subtitles-opensubtitles
USER 65532:65532
EXPOSE 8081
ENTRYPOINT ["/usr/local/bin/suyori-plugin-subtitles-opensubtitles"]
