FROM alpine:3.23 AS font
ARG NERD_FONT_VERSION

RUN apk add --no-cache woff2 \
  && wget -O /tmp/nerdfont.zip "https://github.com/ryanoasis/nerd-fonts/releases/download/v${NERD_FONT_VERSION:?}/JetBrainsMono.zip" \
  && unzip -o -j /tmp/nerdfont.zip JetBrainsMonoNerdFontMono-Regular.ttf -d /fonts \
  && woff2_compress /fonts/JetBrainsMonoNerdFontMono-Regular.ttf \
  && rm /tmp/nerdfont.zip /fonts/JetBrainsMonoNerdFontMono-Regular.ttf

FROM rust:1.101.0-alpine3.23 AS server
WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY crates/protocol/Cargo.toml ./crates/protocol/
COPY crates/server/Cargo.toml ./crates/server/
COPY crates/client/Cargo.toml ./crates/client/
COPY crates/ui-tests/Cargo.toml ./crates/ui-tests/
RUN mkdir crates/protocol/src crates/server/src crates/client/src crates/ui-tests/src \
  && touch crates/protocol/src/lib.rs crates/server/src/lib.rs crates/client/src/lib.rs crates/ui-tests/src/lib.rs \
  && cargo build --release --locked --target x86_64-unknown-linux-musl --package crc-server --lib \
  && rm -r crates

COPY crates/ ./crates/
RUN touch crates/protocol/src/lib.rs crates/server/src/lib.rs \
  && cargo build --release --locked --target x86_64-unknown-linux-musl --package crc-server --bin crc-server

FROM rust:1.101.0-slim-trixie AS client
WORKDIR /build

RUN apt-get update \
  && apt-get install -y --no-install-recommends curl \
  && rm -rf /var/lib/apt/lists/* \
  && rustup target add wasm32-unknown-unknown

COPY docker/client-build.sh ./docker/
RUN docker/client-build.sh install-tools /usr/local/bin

COPY .cargo/ ./.cargo/
COPY Cargo.toml Cargo.lock ./
COPY crates/protocol/Cargo.toml ./crates/protocol/
COPY crates/server/Cargo.toml ./crates/server/
COPY crates/client/Cargo.toml ./crates/client/
COPY crates/ui-tests/Cargo.toml ./crates/ui-tests/
RUN mkdir crates/protocol/src crates/server/src crates/client/src crates/ui-tests/src \
  && touch crates/protocol/src/lib.rs crates/server/src/lib.rs crates/client/src/lib.rs crates/ui-tests/src/lib.rs \
  && cargo build --profile client --locked --target wasm32-unknown-unknown --package crc-client --lib \
  && rm -r crates

RUN docker/client-build.sh install-assets

COPY crates/ ./crates/
RUN touch crates/protocol/src/lib.rs \
  && find crates/client/src -name '*.rs' -exec touch {} + \
  && docker/client-build.sh build /dist

FROM alpine:3.23

RUN apk add --no-cache ca-certificates

WORKDIR /app

COPY --from=server /build/target/x86_64-unknown-linux-musl/release/crc-server ./crc-server
COPY --from=client /dist/ ./client/
COPY --from=font /fonts/ ./client/fonts/

ARG BUILD_ID=unknown
ENV CRC_BUILD_ID=${BUILD_ID} \
  CRC_CLIENT_DIST=/app/client

EXPOSE 3000

CMD ["/app/crc-server"]
