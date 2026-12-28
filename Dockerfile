# syntax=docker/dockerfile:1
FROM rust:1.97.1-bookworm AS core
WORKDIR /src
# Use the pinned builder's compiler without requesting contributor components.
COPY Cargo.toml Cargo.lock LICENSE LICENSE-MIT ./
COPY crates crates
COPY fixtures fixtures
RUN cargo build --release --locked -p openemployee

FROM postgres:16-bookworm AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends bubblewrap poppler-utils util-linux tesseract-ocr tesseract-ocr-eng ffmpeg \
    && rm -rf /var/lib/apt/lists/*
RUN install -d -m 0700 -o postgres -g postgres /var/lib/openemployee /run/openemployee-pdf
USER postgres
EXPOSE 8080

FROM runtime AS community
ARG OPENEMPLOYEE_BUILD_REVISION
LABEL org.opencontainers.image.licenses="FSL-1.1-MIT AND MIT" \
      org.opencontainers.image.revision="$OPENEMPLOYEE_BUILD_REVISION"
COPY LICENSE LICENSE-MIT /usr/share/doc/openemployee/
COPY crates/app/assets/passkey-notices.txt /usr/share/doc/openemployee/passkey-notices.txt
COPY crates/app/assets/fonts/OFL.txt /usr/share/doc/openemployee/dm-sans-license.txt
COPY --from=core /src/target/release/openemployee /usr/local/bin/openemployee
ENTRYPOINT ["openemployee"]
CMD ["serve", "--listen", "0.0.0.0:8080"]
