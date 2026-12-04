# syntax=docker/dockerfile:1
FROM rust:1.94-bookworm@sha256:6ae102bdbf528294bc79ad6e1fae682f6f7c2a6e6621506ba959f9685b308a55 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock LICENSE ./
COPY crates crates
COPY frontend frontend
COPY benchmarks/storage/driver.rs benchmarks/storage/driver.rs
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target cargo build --locked --release -p skg && cp target/release/skg /usr/local/bin/skg

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git curl && rm -rf /var/lib/apt/lists/*
COPY --from=build /usr/local/bin/skg /usr/local/bin/skg
USER 65532:65532
ENTRYPOINT ["skg"]
