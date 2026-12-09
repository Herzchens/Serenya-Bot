# Optimized release pipeline

`.github/workflows/release-optimized.yml` builds eight targets from source and uploads them to a **draft** release. It is manual
(`workflow_dispatch`), needs the profile assets below, and never publishes.

## Profile assets (owner uploads once, to a release such as `profiles-v1`)

| Asset | Pinned in `profiles.lock` |
| --- | --- |
| `serenya-pgo-profile-1.0.profdata.xz` | `pgo_asset_sha256`, and `pgo_profdata_sha256` after decompression |
| `serenya-bolt-profile-1.0.yaml.xz` | `bolt_yaml_sha256` |
| `serenya-optpack-1.0.tar.xz` (full pack, optional for builds) | `pack_sha256` |

The profile is bound to a source fingerprint (`serenya_inputs`, `resonare_inputs`, both `Cargo.lock` digests) instead of commit ids,
so a history rewrite does not invalidate it. A different fingerprint is recorded as `exact: false` in the manifest. Regenerate the
profiles when first-party code changes materially.

## What each artifact records (`optimization-manifest.json`)

`pgo.applied` is `true`, `partial`, `false` or `unverified`; `bolt.applied` is `true` or `false` with a reason that separates
`unsupported format` (PE/COFF, Mach-O) from `no compatible profile` (match below `BOLT_MIN_MATCH_PCT`). Nothing is claimed that was
not measured. The binary is inspected after the build (`.symtab` absent, `.eh_frame` present, smoke run).

## Thresholds

`PGO_MIN_COVERAGE_PCT=70`, `PGO_MAX_MISMATCH_PCT=20`, `BOLT_MIN_MATCH_PCT=60`. They come from one local data point
(linux x86-64, same toolchain): PGO 0 mismatches and about 55% coverage, BOLT 94.8% match at the canonical build path.
