FROM rust:1-slim-bookworm AS builder
WORKDIR /src
COPY . .
RUN cargo build --release --locked --bin suyori-plugin-subtitles-opensubtitles

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=builder /src/target/release/suyori-plugin-subtitles-opensubtitles /usr/local/bin/suyori-plugin-subtitles-opensubtitles
USER 65532:65532
EXPOSE 8081
ENTRYPOINT ["/usr/local/bin/suyori-plugin-subtitles-opensubtitles"]
