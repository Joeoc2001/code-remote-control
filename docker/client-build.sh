#!/bin/bash
set -euo pipefail

USAGE="usage: client-build.sh install-tools <bin-dir> | client-build.sh build <dist-dir>"
COMMAND="${1:?$USAGE}"
DESTINATION="${2:?$USAGE}"

TRUNK_VERSION=0.22.3
TRUNK_SHA256=8c2ace46d7aac385096fee7e6905047a6b449b7917031f2b91e9a1caf437b827
WASM_BINDGEN_VERSION=0.2.131
WASM_BINDGEN_SHA256=98086fb6ceb07d67906c476c7d1ea86fa1a0c6b8ccf5d1023acdaf7088fec862
BINARYEN_VERSION=133
BINARYEN_SHA256=2dc9c7813f5375db93d96ead4b78222fcc3e2677bbb832297af4797782a37489
TAILWIND_VERSION=3.4.19
TAILWIND_SHA256=4af3198c015616ea7d6617974ec3d70d987ecc00c1ca8463b0a30fd65cc7c06e

download() {
  curl -fsSL -o "$2" "$1"
  echo "$3  $2" | sha256sum -c -
}

install_tools() {
  mkdir -p "$1"
  local bin work
  bin="$(cd "$1" && pwd)"
  work="$(mktemp -d)"
  download "https://github.com/trunk-rs/trunk/releases/download/v$TRUNK_VERSION/trunk-x86_64-unknown-linux-musl.tar.gz" "$work/trunk.tar.gz" "$TRUNK_SHA256"
  download "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$WASM_BINDGEN_VERSION/wasm-bindgen-$WASM_BINDGEN_VERSION-x86_64-unknown-linux-musl.tar.gz" "$work/wasm-bindgen.tar.gz" "$WASM_BINDGEN_SHA256"
  download "https://github.com/WebAssembly/binaryen/releases/download/version_$BINARYEN_VERSION/binaryen-version_$BINARYEN_VERSION-x86_64-linux.tar.gz" "$work/binaryen.tar.gz" "$BINARYEN_SHA256"
  download "https://github.com/tailwindlabs/tailwindcss/releases/download/v$TAILWIND_VERSION/tailwindcss-linux-x64" "$work/tailwindcss" "$TAILWIND_SHA256"
  tar -xzf "$work/trunk.tar.gz" -C "$bin" trunk
  tar -xzf "$work/wasm-bindgen.tar.gz" -C "$bin" --strip-components=1 "wasm-bindgen-$WASM_BINDGEN_VERSION-x86_64-unknown-linux-musl/wasm-bindgen"
  tar -xzf "$work/binaryen.tar.gz" -C "$bin" --strip-components=2 "binaryen-version_$BINARYEN_VERSION/bin/wasm-opt"
  install -m 0755 "$work/tailwindcss" "$bin/tailwindcss"
  rm -r "$work"
}

build() {
  mkdir -p "$1"
  local dist
  dist="$(cd "$1" && pwd)"
  cd "$(dirname "${BASH_SOURCE[0]}")/../crates/client"
  export TRUNK_TOOLS_WASM_BINDGEN="$WASM_BINDGEN_VERSION"
  export TRUNK_TOOLS_WASM_OPT="version_$BINARYEN_VERSION"
  export TRUNK_TOOLS_TAILWINDCSS="$TAILWIND_VERSION"
  trunk --skip-version-check --offline=true build --release --locked --dist "$dist"
  find "$dist" -type f \( -name '*.wasm' -o -name '*.js' -o -name '*.css' \) -exec gzip -9 --keep --force --no-name {} +
}

case "$COMMAND" in
  install-tools) install_tools "$DESTINATION" ;;
  build) build "$DESTINATION" ;;
  *)
    echo "$USAGE" >&2
    exit 1
    ;;
esac
