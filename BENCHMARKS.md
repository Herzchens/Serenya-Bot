# Benchmarks

## Audio path: native pipeline vs. the FFmpeg path of 1.x

Measured in December 2026 on one 12-core Windows 11 machine, release build, FFmpeg 9.1, with generated 128 kbit/s Opus (WebM) and AAC (MP4) files served from a local HTTP server. One run; treat the figures as orders of magnitude, not guarantees.

CPU seconds needed per minute of audio, decoding whole files as fast as possible:

| Source | Native decode | Native passthrough | FFmpeg (1.x) |
| --- | --- | --- | --- |
| Opus | 0.114 | 0.006 | 0.207 |
| AAC | 0.102 | not applicable | 0.144 |

Resident memory in MB above the idle process, while consuming at real time. No path delivered a late frame at any stream count.

| Source | Path | 1 stream | 5 | 10 | 25 | 50 |
| --- | --- | --- | --- | --- | --- | --- |
| Opus | Native decode | 0.4 | 5.6 | 11.2 | 26.9 | 52.7 |
| Opus | Native passthrough | 0.6 | 4.0 | 6.3 | 17.4 | 30.8 |
| Opus | FFmpeg (1.x) | 44.0 | 216.1 | 431.1 | 1077.9 | 2156.4 |
| AAC | Native decode | 2.0 | 6.0 | 11.4 | 31.3 | 61.2 |
| AAC | FFmpeg (1.x) | 45.3 | 222.6 | 442.3 | 1104.0 | 2206.2 |

### What this does not cover

- Opus encoding in songbird, which every decode path needs and passthrough avoids.
- Network transport, Discord voice encryption and the DSP chain.
- Latency percentiles, allocation counts, and idle, held or 24/7 sessions.
- The native CPU figures include the in-process test HTTP server; the FFmpeg figures come from its own `-benchmark` report.

### Reproducing

Put `opus.webm` and `aac.m4a`, each at least 40 seconds long, in one directory, make `ffmpeg` available on `PATH`, then run:

```sh
SERENYA_LOAD_DIR=<directory> cargo test --release -p serenya-audio --test load -- --ignored --nocapture
```

It takes about nine minutes. Do not run other builds at the same time.

## DSP

```sh
cargo run --release -p serenya-dsp --example bench
```
