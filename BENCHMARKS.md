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

Time from opening a source to holding its first audio, over 100 starts, in milliseconds. FFmpeg was started directly, without a shell or shim:

| Source | Path | p50 | p95 | p99 |
| --- | --- | --- | --- | --- |
| Opus | Native decode | 1.9 | 2.4 | 3.7 |
| Opus | Native passthrough | 2.1 | 2.6 | 2.8 |
| AAC | Native decode | 1.4 | 1.8 | 1.9 |
| Opus | FFmpeg (1.x) | 68.4 | 74.8 | 87.1 |
| AAC | FFmpeg (1.x) | 68.3 | 76.4 | 85.3 |

Time the consuming thread spends taking one 20 ms frame with 50 streams, in milliseconds. This is the queue read, not the decoding, which runs on other threads:

| Source | Path | p50 | p95 | p99 |
| --- | --- | --- | --- | --- |
| Opus | Native decode | 0.006 | 0.026 | 0.056 |
| Opus | Native passthrough | 0.005 | 0.007 | 0.013 |
| AAC | Native decode | 0.006 | 0.051 | 0.084 |

Heap allocations per second of audio after the first two seconds, counted for the whole process including the test server: Opus decode 136, Opus passthrough 177, AAC decode 80. The DSP chain itself allocates nothing in steady state, which `crates/serenya-dsp/tests/no_alloc.rs` enforces.

### What this does not cover

- Opus encoding in songbird, which every decode path needs and passthrough avoids.
- Network transport, Discord voice encryption and the DSP chain.
- Idle, held or 24/7 sessions, which need a live voice connection.
- The native CPU figures include the in-process test HTTP server; the FFmpeg figures come from its own `-benchmark` report.

### Reproducing

Put `opus.webm` and `aac.m4a`, each at least 40 seconds long, in one directory, make `ffmpeg` available on `PATH`, then run:

```sh
SERENYA_LOAD_DIR=<directory> cargo test --release -p serenya-audio --test load -- --ignored --nocapture --test-threads 1
SERENYA_LOAD_DIR=<directory> cargo test --release -p serenya-audio --test alloc -- --ignored --nocapture
```

The first takes about eleven minutes. Run nothing else on the machine meanwhile.

## DSP

```sh
cargo run --release -p serenya-dsp --example bench
```

On the same machine, one effect at a time in 20 ms blocks: transitions and stereo effects use at most 0.3 % of one core, most reverbs 0.5 to 2 %, and the heaviest are shimmer (5.3 %, p99 1.6 ms per block), the speed effects (up to 5.1 %, p99 1.6 ms) and lo-fi (4.2 %, p99 1.1 ms). Every p99 is well within the 20 ms block.

Build options, compared on the DSP benchmark (geometric mean of speed over all effects, relative to the release profile's fat LTO): thin LTO 1.01, and profile-guided optimisation trained on the benchmark itself 0.97. Neither is a measurable gain, so the release profile stays as it is. A different allocator was not tried: the DSP chain allocates nothing, and the audio path allocates under 200 times per second of audio.

The admission table (`Effect::cost_units`, one unit being about 0.1 % of a core) is never below these measurements. Run the benchmark on an idle machine before changing it; other load inflates the figures several times over.

## Many guilds at once

Whole players, one per guild, each with its own session and a 48 kHz WAV source, read at the pace of a voice connection (one 20 ms frame every 20 ms). Release build on a 12-thread AMD Ryzen 5 7535HS, Windows 11; 5 s warm-up, 30 s measured, one run each, with other programs open. CPU is relative to one core. The process also contains the test HTTP server. A frame counts as late when it is more than one frame period overdue.

| Guilds | Filter | Resident (MiB) | Per guild above idle (MiB) | CPU | Late frames |
| --- | --- | --- | --- | --- | --- |
| 1 | none | 23.1 | 4.66 | 1.6 % | 28 of 1534 |
| 5 | none | 33.1 | 2.92 | 3.0 % | 59 of 7665 |
| 10 | none | 44.9 | 2.64 | 4.7 % | 330 of 15300 |
| 25 | none | 77.6 | 2.36 | 7.0 % | 232 of 38550 |
| 50 | none | 136.0 | 2.35 | 10.8 % | 554 of 76768 |
| 1 | cathedral | 25.1 | 6.61 | 3.2 % | 23 of 1535 |
| 5 | cathedral | 43.6 | 5.01 | 10.2 % | 12 of 7615 |
| 10 | cathedral | 65.0 | 4.64 | 20.2 % | 0 of 15230 |
| 25 | cathedral | 128.6 | 4.40 | 51.6 % | 41 of 38367 |
| 50 | cathedral | 235.7 | 4.34 | 81.5 % | 0 of 76570 |

Idle was 18.5 MiB. Late frames do not grow with load (the heavier filtered runs often have none), which points to scheduling noise on a desktop machine rather than the player, but this was not isolated. It leaves out songbird's Opus encoding, voice encryption, the network and the decoding of compressed sources.

```sh
SERENYA_GUILDS=10 SERENYA_EFFECT=cathedral cargo test --release --lib many_guilds -- --ignored --nocapture
```

