# syntax=docker/dockerfile:1
FROM rust:1.100.1-slim-trixie@sha256:bdf548b9314415469f081d13981d641e7720fb716ca288af2006993cdf8fd819 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --bin sublign \
    && install -D target/release/sublign /out/sublign \
    && install -d /out/data

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
COPY --from=build /out/sublign /usr/local/bin/sublign
# A new volume takes over the owner of this directory.
COPY --from=build --chown=65532:65532 /out/data /data
ENV PORT=7000 DATA_DIR=/data
USER 65532:65532
EXPOSE 7000
VOLUME /data
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["/usr/local/bin/sublign", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/sublign"]
