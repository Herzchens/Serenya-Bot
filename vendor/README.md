# Vendored crates

## serenity 0.12.5

The published crate. Compiler warnings are fixed in place (unused imports, deprecated calls and the removed `PresencesReplace` event, which Discord never sends). The functional change: `tokio-tungstenite` 0.21 is raised to 0.26, and the gateway code is ported to its API. The old version pulled in `rustls` 0.22 and `rustls-webpki` 0.102 (RUSTSEC-2026-0346, -0349, -0382).

One doc example in `utils/token.rs` also uses an obvious placeholder, because the upstream sample token trips secret scanning. The first commit that added this directory is otherwise the unmodified source, so the patch is the diff since then:

```powershell
git log -p -- vendor/serenity
```

Remove this directory and the `[patch.crates-io]` entry once a serenity release that songbird accepts uses `rustls` 0.23. After changing it, also run the live handshake check:

```powershell
cargo test -p serenya --features live-tests --test gateway_tls
```

serenity is licensed under ISC; see `serenity/LICENSE.md`.

## davey 0.1.5

Discord's end-to-end voice encryption, used by songbird. Moved from `openmls` 0.8 to 0.10.0-rc.1 and its companion crates, which replace `crypto-bigint` 0.5 (RUSTSEC-2026-0387), `curve25519-dalek` 4 (-0620), old `libcrux` crates (-0330, -0331, -0212 and others) and `pin-utils` (-0441).

Changes to the source:

- an own commit now arrives as `ProcessedMessageContent::OwnPendingCommit`; one that does not match the pending commit is refused instead of merged;
- key generation uses the new `p256` API;
- a `trace` log no longer prints the exported media key secret.

`openmls` 0.10 is a release candidate, pinned exactly. `tests/dave_group.rs` covers the group life cycle. The old and new stacks were also run against each other in every combination of three members and server (16 of 16 passed); that is not a substitute for a session against Discord.

Move to the upstream crate once a davey release uses fixed dependencies. davey is MIT licensed (declared in its manifest; the published crate ships no license file).

## serde-aux 4.7.0

Used by songbird. The optional `chrono` support, on by default, is removed because `chrono` is unmaintained (RUSTSEC-2026-0543). Nothing here used it. MIT; see `serde-aux/LICENSE`.

## songbird 0.6.1

The published crate with two dependency changes: `ringbuf` 0.4 is raised to 0.5.2 (RUSTSEC-2026-0293), and the unmaintained `derivative` (RUSTSEC-2024-0388) is replaced by `Debug` implementations written out in `config.rs` and `shards.rs`. songbird is ISC licensed.

## hax-lib-macros 0.3.7

Used through `libcrux`. Its manifest listed the unmaintained `proc-macro-error2` (RUSTSEC-2026-0173) for `cfg(hax)` builds, which only the hax proof tooling uses. That entry is removed; the sources are unchanged, so this copy cannot be used to run hax. Apache-2.0.
