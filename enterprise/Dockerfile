# syntax=docker/dockerfile:1
FROM rust:1.97.1-bookworm AS saml-build
RUN apt-get update && apt-get install -y --no-install-recommends openjdk-17-jdk-headless \
    && rm -rf /var/lib/apt/lists/*
COPY enterprise/saml/SamlVerifier.java /src/SamlVerifier.java
RUN javac --release 17 -Xlint:all -Werror -d /classes /src/SamlVerifier.java

FROM rust:1.97.1-bookworm AS build
WORKDIR /src
ARG OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY
ARG OPENEMPLOYEE_ENTITLEMENT_KEY_ID=sourcehat-1
# Use the pinned builder's compiler without requesting contributor components.
COPY Cargo.toml Cargo.lock LICENSE LICENSE-MIT ./
COPY crates crates
COPY fixtures fixtures
COPY enterprise enterprise
RUN test -n "$OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY" && \
    cargo build --release --locked --manifest-path enterprise/Cargo.toml

FROM postgres:16-bookworm
ARG OPENEMPLOYEE_BUILD_REVISION
RUN apt-get update && apt-get install -y --no-install-recommends bubblewrap poppler-utils util-linux tesseract-ocr tesseract-ocr-eng ffmpeg openjdk-17-jre-headless \
    && rm -rf /var/lib/apt/lists/*
RUN install -d -m 0700 -o postgres -g postgres /var/lib/openemployee /run/openemployee-pdf
USER postgres
LABEL org.opencontainers.image.licenses="FSL-1.1-MIT AND MIT AND LicenseRef-OpenEmployee-Enterprise" \
      org.opencontainers.image.revision="$OPENEMPLOYEE_BUILD_REVISION"
COPY LICENSE LICENSE-MIT /usr/share/doc/openemployee/
COPY crates/app/assets/passkey-notices.txt /usr/share/doc/openemployee/passkey-notices.txt
COPY crates/app/assets/fonts/OFL.txt /usr/share/doc/openemployee/dm-sans-license.txt
COPY enterprise/LICENSE /usr/share/doc/openemployee/ENTERPRISE-LICENSE
COPY --from=saml-build /classes/ /usr/lib/openemployee/saml/
COPY --from=build /src/enterprise/target/release/openemployee /usr/local/bin/openemployee
ENTRYPOINT ["openemployee"]
CMD ["serve", "--listen", "0.0.0.0:8080"]
EXPOSE 8080
