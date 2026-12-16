# Vendored crates

These directories are copies of `crates/` in [Arsenal](https://github.com/Herzchens/Arsenal) at `45b0e7abccb3ff6a54e22fbfd31b7e0ec1d1dcec`. Arsenal records why each one is patched, keeps the patch against the published package and runs the audits, lints and tests. Change a crate there first, then copy it here and update this commit.

| Crate | Based on | License |
|---|---|---|
| serenity 0.13.0 | 0.12.5 | ISC, `serenity/LICENSE.md` |
| songbird 0.7.0 | 0.6.1 | ISC, `songbird/LICENSE.md` |
| davey 0.2.0 | 0.1.5 | MIT, `davey/LICENSE` |
| serde-aux 5.0.0 | 4.7.0 | MIT, `serde-aux/LICENSE` |
| hax-lib-macros 0.3.7+1 | 0.3.7 | Apache-2.0, `hax-lib-macros/LICENSE` |
| reqwest 0.13.5+1 | 0.13.5 | MIT or Apache-2.0, `reqwest/LICENSE-MIT`, `reqwest/LICENSE-APACHE` |
| symphonia-codec-aac 0.5.5+1 | 0.5.5 | MPL-2.0, notice in each source file |
| symphonia-core 0.5.5+1 | 0.5.5 | MPL-2.0, notice in each source file |
| symphonia-format-isomp4 0.5.5+1 | 0.5.5 | MPL-2.0, notice in each source file |
| tungstenite 0.26.2+1 | 0.26.2 | MIT or Apache-2.0, `tungstenite/LICENSE-MIT`, `tungstenite/LICENSE-APACHE` |

After changing `serenity`, also run the live handshake check:

```powershell
cargo test -p serenya --features live-tests --test gateway_tls
```

`tests/dave_group.rs` covers the DAVE group life cycle. It is not a substitute for a session against Discord.
