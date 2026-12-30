#!/usr/bin/env bash
# Gh #683 spike build. Run from web/spike.
set -euo pipefail
cd "$(dirname "$0")"
npm ci --ignore-scripts && npx playwright install --with-deps chromium firefox webkit
cargo build --release --target wasm32-wasip2 --manifest-path component/Cargo.toml
npx jco transpile component/target/wasm32-wasip2/release/spike.wasm -o page/gen --name spike \
    --instantiation async --no-nodejs-compat --base64-cutoff 0
