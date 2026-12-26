ARG PREPARED_IMAGES_IMAGE=dog-ceo-images-prep:latest
FROM ${PREPARED_IMAGES_IMAGE} AS prepared-images

# Stage 2: Generate the image manifest from the prepared image set.
FROM rust:trixie AS manifest-builder

WORKDIR /images
COPY --from=prepared-images /app/ /images/

# Sorted bytewise (LC_ALL=C), so image lists come out in the same order on every
# build: by breed folder, then file name. build.rs rejects an unsorted manifest.
RUN mkdir -p /manifest && \
  find /images -type f -printf 'dog-api-images/%P\0' > /tmp/manifest.unsorted && \
  LC_ALL=C sort -z /tmp/manifest.unsorted > /manifest/manifest.nul

# Buildx exports this stage's manifest to the project root on the host.
FROM scratch AS manifest-export
COPY --from=manifest-builder /manifest/manifest.nul /manifest.nul

# Stage 3: Build the Rust binary
FROM rust:trixie AS rust-builder

# Avoid prompts from apt
ENV DEBIAN_FRONTEND=noninteractive

# musl-tools provides musl-gcc, which mimalloc's C code needs for the musl target.
# (CA certificates, which cargo needs to download crates, come with rust:trixie.)
RUN apt-get update && \
    apt-get install -y --no-install-recommends musl-tools && \
    apt-get clean && \
    rm -rf /var/lib/apt/lists/*

# TEMPORARY: Cargo.toml's trim-paths needs Rust 1.101, but rust:trixie is
# still Rust 1.100.1 until https://github.com/rust-lang/docker-rust/pull/309
# is merged and published. This installs 1.101.0 (with the musl target the
# build below uses) over it. Before the source files are copied, so Docker
# caches it and only the first build pays for the download. Remove this step
# once `docker run --rm rust:trixie cargo -V` shows 1.101 or later.
RUN rustup toolchain install 1.101.0 --profile minimal --target x86_64-unknown-linux-musl && \
    rustup default 1.101.0

WORKDIR /app

# Copy the Rust application source
COPY Cargo.toml Cargo.lock ./
COPY build.rs ./
COPY src/ ./src/

# Copy the manifest into the Rust builder so build.rs and include_bytes! can read it.
COPY --from=manifest-builder /manifest/manifest.nul ./manifest.nul

ARG RUST_TARGET_CPU=x86-64-v3

# The commit being built, shown under `build` in /stats. .git is not copied
# into the image, so `make build-runtime-image` passes it in; build.rs reads it
# from DOG_CEO_GIT_COMMIT.
ARG GIT_COMMIT=unknown

# Build a static Linux x86_64 binary with the processed image inventory embedded.
RUN rustup target add x86_64-unknown-linux-musl && \
  CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
  RUSTFLAGS="-C target-cpu=${RUST_TARGET_CPU}" \
  DOG_CEO_GIT_COMMIT="${GIT_COMMIT}" \
  cargo build --release --target x86_64-unknown-linux-musl && \
  install -Dm755 /app/target/x86_64-unknown-linux-musl/release/dog-ceo-api-rust /usr/local/bin/dog-ceo-api-rust

# Stage 4: Minimal runtime image with only the static binary
FROM scratch AS runtime

COPY --from=rust-builder /usr/local/bin/dog-ceo-api-rust /usr/local/bin/dog-ceo-api-rust

EXPOSE 3000
USER 65532:65532
CMD ["/usr/local/bin/dog-ceo-api-rust"]

# Stage 5: Hardened static image host for JPG files only
FROM nginxinc/nginx-unprivileged:stable-alpine AS images

COPY nginx/nginx.conf /etc/nginx/nginx.conf
COPY nginx/images.conf /etc/nginx/conf.d/images.conf
COPY --from=prepared-images /app/ /usr/share/nginx/html/

EXPOSE 8080

# Stage 6: Upload the validated JPG files to an S3-compatible object store.
FROM amazon/aws-cli:latest AS r2-uploader

COPY --from=prepared-images /app/ /images/

ENTRYPOINT ["aws"]