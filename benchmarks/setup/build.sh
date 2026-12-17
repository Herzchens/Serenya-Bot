#!/bin/bash
# build.sh [listener|serenya|resonare...: what runs without an image of its own.
set -euo pipefail
mkdir -p /b/out/bin
for what in "${@:-listener}"; do
  export CARGO_TARGET_DIR=/target/$what
  case $what in
    listener) cd /b/listener; cargo build --release --locked; cp "$CARGO_TARGET_DIR/release/listener" /b/out/bin/ ;;
    serenya) cd /b/out/src/Serenya-Bot; cargo build --release --locked --features measurements --bin serenya; cp "$CARGO_TARGET_DIR/release/serenya" /b/out/bin/ ;;
    resonare) cd /b/resolvers/adapters/resonare
      # The versions Serenya ships with.
      cp /b/out/src/Serenya-Bot/Cargo.lock .; cargo build --release; cp "$CARGO_TARGET_DIR/release/adapter" /b/out/bin/resonare ;;
    *) echo "unknown: $what" >&2; exit 2 ;;
  esac
done
ls -l /b/out/bin
