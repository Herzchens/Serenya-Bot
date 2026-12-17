# Builds the systems under test and runs the meter.
FROM rust:1.100.1-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends \
    clang cmake ffmpeg libopus0 ninja-build openssl pkg-config procps \
    python3-numpy python3-websockets && rm -rf /var/lib/apt/lists/*
