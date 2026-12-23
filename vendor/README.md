# Vendored crates

These directories are copies of `crates/` in [Arsenal](https://github.com/Herzchens/Arsenal) at `25d599ebc571e3c769159833e24751bc1092a613`. Arsenal records why each one is patched, keeps the patch against the published package and runs the audits, lints and tests. Change a crate there first, then copy it here and update this commit.

| Crate | Based on | License |
|---|---|---|
| serenity 0.13.0 | 0.12.5 | ISC, `serenity/LICENSE.md` |
| songbird 0.7.0 | 0.6.1 | ISC, `songbird/LICENSE.md` |
| davey 0.2.0 | 0.1.5 | MIT, `davey/LICENSE` |
| hax-lib-macros 0.3.7+1 | 0.3.7 | Apache-2.0, `hax-lib-macros/LICENSE` |
| reqwest 0.13.5+1 | 0.13.5 | MIT or Apache-2.0, `reqwest/LICENSE-MIT`, `reqwest/LICENSE-APACHE` |
| symphonia-codec-aac 0.5.5+1 | 0.5.5 | MPL-2.0, notice in each source file |
| symphonia-core 0.5.5+1 | 0.5.5 | MPL-2.0, notice in each source file |
| symphonia-format-isomp4 0.5.5+1 | 0.5.5 | MPL-2.0, notice in each source file |
| tungstenite 0.26.2+1 | 0.26.2 | MIT or Apache-2.0, `tungstenite/LICENSE-MIT`, `tungstenite/LICENSE-APACHE` |

`rayon` is the exception: it is written here and stands in for the published crate. `openmls` is its only user and calls it for work that grows with the members of a voice channel. With 2 to 100 of them, threads did not make that measurably faster, so it runs in order on the thread that asked and the bot has no pool of `rayon` threads. A dependency that needs more of `rayon` stops the build.

After changing `serenity`, also run the live handshake check:

```powershell
cargo test -p serenya --features live-tests --test gateway_tls
```

`tests/dave_group.rs` covers the DAVE group life cycle. It is not a substitute for a session against Discord.
