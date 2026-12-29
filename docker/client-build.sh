#!/bin/bash
set -euo pipefail

USAGE="usage: client-build.sh install-tools <bin-dir> | client-build.sh install-assets | client-build.sh build <dist-dir>"
COMMAND="${1:?$USAGE}"
CLIENT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/crates/client"

TRUNK_VERSION=0.22.3
TRUNK_SHA256=8c2ace46d7aac385096fee7e6905047a6b449b7917031f2b91e9a1caf437b827
WASM_BINDGEN_VERSION=0.2.131
WASM_BINDGEN_SHA256=98086fb6ceb07d67906c476c7d1ea86fa1a0c6b8ccf5d1023acdaf7088fec862
BINARYEN_VERSION=133
BINARYEN_SHA256=2dc9c7813f5375db93d96ead4b78222fcc3e2677bbb832297af4797782a37489
TAILWIND_VERSION=4.3.5
TAILWIND_SHA256=e47695cee3f0d90623a91f3939b08bdee610eb5ad99340adff9d4145b284d6cc

DAISYUI_VERSION=5.8.3
DAISYUI_SHA256=b1e758e7a719ca213ec51b2ebcc58678dd5b79a845b2853cb8a7426b53680762
XTERM_VERSION=5.5.0
XTERM_SHA256=bd954fa721872170188cc5d7e83e88db3c83c9a18a4e8d24c2783d26491f59d2
ADDON_FIT_VERSION=0.10.0
ADDON_FIT_SHA256=917ac44972453d5eed52edc1e50260c76398ce48cf2290c2e60671102bba0b33
ADDON_UNICODE11_VERSION=0.8.0
ADDON_UNICODE11_SHA256=0202c50aaa686eceb13301875788f6465d35bd0d3304bf26a913a0278e434d0f
ADDON_WEB_LINKS_VERSION=0.11.0
ADDON_WEB_LINKS_SHA256=cad54687a1447f87cd8dd9ce454d4d657d18cc7179e9179908f391b4512f74a0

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

install_package() {
  local package="$1" version="$2" sha256="$3" name work
  shift 3
  name="${package##*/}-$version"
  work="$(mktemp -d)"
  download "https://registry.npmjs.org/$package/-/$name.tgz" "$work/package.tgz" "$sha256"
  mkdir "$CLIENT/vendor/$name"
  tar -xzf "$work/package.tgz" -C "$CLIENT/vendor/$name" --strip-components=2 "${@/#/package/}"
  rm -r "$work"
}

install_assets() {
  rm -rf "$CLIENT/vendor"
  mkdir -p "$CLIENT/vendor/daisyui-$DAISYUI_VERSION"
  download "https://github.com/saadeghi/daisyui/releases/download/v$DAISYUI_VERSION/daisyui.mjs" "$CLIENT/vendor/daisyui-$DAISYUI_VERSION/daisyui.mjs" "$DAISYUI_SHA256"
  install_package @xterm/xterm "$XTERM_VERSION" "$XTERM_SHA256" lib/xterm.js css/xterm.css
  install_package @xterm/addon-fit "$ADDON_FIT_VERSION" "$ADDON_FIT_SHA256" lib/addon-fit.js
  install_package @xterm/addon-unicode11 "$ADDON_UNICODE11_VERSION" "$ADDON_UNICODE11_SHA256" lib/addon-unicode11.js
  install_package @xterm/addon-web-links "$ADDON_WEB_LINKS_VERSION" "$ADDON_WEB_LINKS_SHA256" lib/addon-web-links.js
}

build() {
  mkdir -p "$1"
  local dist
  dist="$(cd "$1" && pwd)"
  cd "$CLIENT"
  export TRUNK_TOOLS_WASM_BINDGEN="$WASM_BINDGEN_VERSION"
  export TRUNK_TOOLS_WASM_OPT="version_$BINARYEN_VERSION"
  export TRUNK_TOOLS_TAILWINDCSS="$TAILWIND_VERSION"
  trunk --skip-version-check --offline=true build --release --locked --dist "$dist"
  find "$dist" -type f \( -name '*.wasm' -o -name '*.js' -o -name '*.css' \) -exec gzip -9 --keep --force --no-name {} +
}

case "$COMMAND" in
  install-tools) install_tools "${2:?$USAGE}" ;;
  install-assets) install_assets ;;
  build) build "${2:?$USAGE}" ;;
  *)
    echo "$USAGE" >&2
    exit 1
    ;;
esac
