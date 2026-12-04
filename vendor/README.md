# Vendored crates

## serenity 0.12.5

The published crate, with one change: `tokio-tungstenite` 0.21 is raised to 0.26, and the gateway code is ported to its API. The old version pulled in `rustls` 0.22 and `rustls-webpki` 0.102 (RUSTSEC-2026-0346, -0349, -0382).

One doc example in `utils/token.rs` also uses an obvious placeholder, because the upstream sample token trips secret scanning. The first commit that added this directory is otherwise the unmodified source, so the patch is the diff since then:

```powershell
git log -p -- vendor/serenity
```

Remove this directory and the `[patch.crates-io]` entry once a serenity release that songbird accepts uses `rustls` 0.23. After changing it, also run the live handshake check:

```powershell
cargo test -p serenya --test gateway_tls -- --ignored
```

serenity is licensed under ISC; see `serenity/LICENSE.md`.
