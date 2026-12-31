#!/bin/sh
# Builds the browser package into bindings/web/pkg.
set -eu
cd "$(dirname "$0")/../.."
want=$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/version = "\(.*\)"/\1/p')
have=$(wasm-bindgen --version | cut -d' ' -f2)
if [ "$want" != "$have" ]; then
  echo "wasm-bindgen $have is installed, Cargo.lock needs $want:" >&2
  echo "  cargo install wasm-bindgen-cli --version $want --locked" >&2
  exit 1
fi
CARGO_TARGET_DIR=target/web cargo build --profile web -p turnnet-web --target wasm32-unknown-unknown
wasm-bindgen --target web --remove-name-section --remove-producers-section --out-dir bindings/web/pkg target/web/wasm32-unknown-unknown/web/turnnet_web.wasm
f=bindings/web/pkg/turnnet_web_bg.wasm
echo "wasm: $(wc -c <$f) bytes, gzip $(gzip -9c $f | wc -c) bytes"
