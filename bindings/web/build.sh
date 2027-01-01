#!/bin/sh
# Builds the browser SDK into bindings/web/js/dist and packs it as
# bindings/web/turnnet-web-<version>.tgz, which games install. Needs `npm ci` first.
set -eu
cd "$(dirname "$0")/../.."
want=$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/version = "\(.*\)"/\1/p')
have=$(wasm-bindgen --version | cut -d' ' -f2)
if [ "$want" != "$have" ]; then
  echo "wasm-bindgen $have is installed, Cargo.lock needs $want:" >&2
  echo "  cargo install wasm-bindgen-cli --version $want --locked" >&2
  exit 1
fi
# The file goes to every player: keep this machine's folder names out of it.
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=~" CARGO_TARGET_DIR=target/web cargo build --profile web -p turnnet-web --target wasm32-unknown-unknown
js=bindings/web/js
wasm-bindgen --target web --remove-name-section --remove-producers-section --out-dir $js/src/wasm target/web/wasm32-unknown-unknown/web/turnnet_web.wasm
# WebSockets open through js/src/socket.ts, which says why.
glue=$js/src/wasm/turnnet_web.js
if ! grep -q 'new WebSocket(' $glue; then
  echo "found no 'new WebSocket(' in $glue" >&2
  exit 1
fi
{ echo 'import { openSocket } from "../socket.js";'; sed 's/new WebSocket(/openSocket(/' $glue; } > $glue.new
mv $glue.new $glue
tsc=bindings/web/node_modules/.bin/tsc
$tsc -p $js
# What the types say against one sample of everything Rust sends.
$tsc -p $js/check
mkdir -p $js/dist/wasm
cp $js/src/wasm/turnnet_web.js $js/src/wasm/turnnet_web_bg.wasm $js/dist/wasm/
# A game's code against the finished package.
$tsc -p $js/check/consumer
f=$js/dist/wasm/turnnet_web_bg.wasm
echo "wasm: $(wc -c <$f) bytes, gzip $(gzip -9c $f | wc -c) bytes"
cp LICENSE-MIT LICENSE-APACHE $js/
npm pack --silent --pack-destination bindings/web ./$js
