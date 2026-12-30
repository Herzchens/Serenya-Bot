# Vendored crates

These directories are copies of `crates/` in [Arsenal](https://github.com/Herzchens/Arsenal) at `8ffc42773e5181bfc6bdadd4a8fdcf90be4a9421`. Arsenal records why each one is patched, keeps the patch against the published package and runs the audits, lints and tests. Change a crate there first, then copy it here and update this commit.

| Crate | Based on | License |
|---|---|---|
| serenity 0.13.0 | 0.12.5 | ISC, `serenity/LICENSE.md` |
| songbird 0.7.0 | 0.6.1 | ISC, `songbird/LICENSE.md` |
| davey 0.2.0 | 0.1.5 | MIT, `davey/LICENSE` |
| reqwest 0.13.5+1 | 0.13.5 | MIT or Apache-2.0, `reqwest/LICENSE-MIT`, `reqwest/LICENSE-APACHE` |

Every other crate of a build comes from the same repository, at the commit named in `Cargo.toml`: from `crates/` if it was changed there, else from `mirror/`. `python3 scripts/mirror.py patches <commit>` prints that table. Only aws-lc comes from crates.io: `.github/crates-io.txt` lists it and CI holds the build to that list. To take a new version, update `Cargo.lock` without the table, copy the package with `scripts/mirror.py add` and print the table again.

`rayon` is the exception: it is written here and stands in for the published crate. `openmls` is its only user and calls it for work that grows with the members of a voice channel. With 2 to 100 of them, threads did not make that measurably faster, so it runs in order on the thread that asked and the bot has no pool of `rayon` threads. A dependency that needs more of `rayon` stops the build.

After changing `serenity`, also run the live handshake check:

```powershell
cargo test -p serenya --features live-tests --test gateway_tls
```

`tests/dave_group.rs` covers the DAVE group life cycle. It is not a substitute for a session against Discord.
