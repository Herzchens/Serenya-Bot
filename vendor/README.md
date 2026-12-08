# Vendored crates

These directories are copies of `crates/` in [Arsenal](https://github.com/Herzchens/Arsenal) at `32a18cf3d12ce7866c591d166416e7077b07c7de`. Arsenal records why each one is patched, keeps the patch against the published package and runs the audits, lints and tests. Change a crate there first, then copy it here and update this commit.

| Crate | Based on | License |
|---|---|---|
| serenity 0.13.0 | 0.12.5 | ISC, `serenity/LICENSE.md` |
| songbird 0.7.0 | 0.6.1 | ISC, `songbird/LICENSE.md` |
| davey 0.2.0 | 0.1.5 | MIT, `davey/LICENSE` |
| serde-aux 5.0.0 | 4.7.0 | MIT, `serde-aux/LICENSE` |
| hax-lib-macros 0.3.7+1 | 0.3.7 | Apache-2.0, `hax-lib-macros/LICENSE` |

After changing `serenity`, also run the live handshake check:

```powershell
cargo test -p serenya --features live-tests --test gateway_tls
```

`tests/dave_group.rs` covers the DAVE group life cycle. It is not a substitute for a session against Discord.
