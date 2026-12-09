#!/usr/bin/env bash
# Builds, validates and packages ONE optimized target. Never claims an optimization it did not verify: every stage records
# requested / applied / reason in the manifest, and failures fall back to the next safe build instead of aborting silently.
# Runs from the Serenya checkout; Resonare is expected at ../resonare. Bash 3.2 compatible (macOS).
# env: NAME TARGET OS_KIND(linux|windows|macos) ARCH(x86_64|aarch64) TAG PROFILE_DIR OUT
#      optional: CPU, BOLT_REQUEST=1, LLVM_BIN (dir with llvm-bolt), PGO_MAX_MISMATCH_PCT, PGO_MIN_COVERAGE_PCT, BOLT_MIN_MATCH_PCT
set -euo pipefail
: "${NAME:?}" "${TARGET:?}" "${OS_KIND:?}" "${ARCH:?}" "${TAG:?}" "${PROFILE_DIR:?}" "${OUT:?}"
CPU=${CPU:-}; BOLT_REQUEST=${BOLT_REQUEST:-0}; LLVM_BIN=${LLVM_BIN:-}
PGO_MAX_MISMATCH_PCT=${PGO_MAX_MISMATCH_PCT:-20}; PGO_MIN_COVERAGE_PCT=${PGO_MIN_COVERAGE_PCT:-70}; BOLT_MIN_MATCH_PCT=${BOLT_MIN_MATCH_PCT:-60}
PY=python3; command -v python3 >/dev/null 2>&1 || PY=python
T=.github/release/tools.py; LOCK=.github/release/profiles.lock; EXE=""; [ "$OS_KIND" = windows ] && EXE=".exe"
mkdir -p "$OUT"; OUT=$(cd "$OUT" && pwd); M="$OUT/$NAME.manifest.json"; rm -f "$M"
fact() { $PY -I "$T" fact "$M" "$1" "$2"; }
lockv() { sed -n "s/^$1=//p" "$LOCK" | head -n 1; }
HOST=$(rustc -vV | sed -n 's/^host: //p'); RB="$(rustc --print sysroot)/lib/rustlib/$HOST/bin"
fact name "\"$NAME\""; fact target "\"$TARGET\""; fact requested.cpu "\"${CPU:-generic}\""; fact tag "\"$TAG\""
fact toolchain.rustc "\"$(rustc -V)\""; fact toolchain.llvm "\"$(rustc -vV | sed -n 's/^LLVM version: //p')\""; fact config "$($PY -I "$T" profile-config Cargo.toml)"

# 1. profile assets: pinned digests, then source fingerprint (content, not commit ids)
for a in pgo bolt_yaml; do
  asset=$(lockv "${a}_asset"); want=$(lockv "${a}_asset_sha256"); [ "$a" = bolt_yaml ] && want=$(lockv bolt_yaml_sha256)
  got=$($PY -I "$T" sha256 "$PROFILE_DIR/$asset"); [ "$got" = "$want" ] || { echo "profile asset $asset digest mismatch" >&2; exit 1; }
done
$PY -I "$T" xz-decompress "$PROFILE_DIR/$(lockv pgo_asset)" "$OUT/merged.profdata"
[ "$($PY -I "$T" sha256 "$OUT/merged.profdata")" = "$(lockv pgo_profdata_sha256)" ] || { echo "profdata digest mismatch" >&2; exit 1; }
FP=$($PY -I "$T" check-lock "$LOCK" . ../resonare); fact profiles.fingerprint "$FP"
EXACT=$($PY -I -c "import json,sys;print(json.loads(sys.argv[1])['exact'])" "$FP")

# 2. flags
WPWD=$PWD; WOUT=$OUT; if [ "$OS_KIND" = windows ]; then WPWD=$(cygpath -m "$PWD"); WOUT=$(cygpath -m "$OUT"); fi
BASE="--remap-path-prefix=$WPWD=/src"; [ -n "$CPU" ] && BASE="$BASE -C target-cpu=$CPU"
LINK=""
case "$OS_KIND-$ARCH" in
  linux-aarch64) LINK="-C link-arg=-fuse-ld=lld" ;;            # needs the lld package; the detected linker is recorded below
  windows-*)     LINK="-C linker=rust-lld -C linker-flavor=lld-link" ;;
esac
BOLT_CANDIDATE=0; [ "$BOLT_REQUEST" = 1 ] && [ "$OS_KIND" = linux ] && [ -n "$LLVM_BIN" ] && BOLT_CANDIDATE=1
RELOC=""; STRIP_ENV=""
if [ $BOLT_CANDIDATE = 1 ]; then RELOC="-C link-arg=-Wl,--emit-relocs"; fi
TGT="--target $TARGET"; TD="$TARGET/"; if [ "$TARGET" = "$HOST" ]; then TGT=""; TD=""; fi   # a host build without --target keeps the crate hashes the profile was recorded with
bin_of() { echo "${CARGO_TARGET_DIR:-target}/$TD$1/serenya$EXE"; }

# 3. PGO
fact pgo.requested true; PROFILE=release; PGO_OK=0
if [ -s "$OUT/merged.profdata" ]; then
  [ $BOLT_CANDIDATE = 1 ] && export CARGO_PROFILE_PGO_USE_STRIP=none
  set +e
  RUSTFLAGS="$BASE $LINK $RELOC -C profile-use=$WOUT/merged.profdata -C llvm-args=-pgo-warn-missing-function" \
    cargo build --profile pgo-use --locked $TGT > "$OUT/$NAME.pgo-build.log" 2>&1; rc=$?
  set -e
  if [ $rc -ne 0 ]; then fact pgo.applied false; fact pgo.reason "\"profile-use build failed (rc=$rc); fell back to a build without PGO\""
  else
    NFUNC=$("$RB/llvm-nm" --defined-only "$(bin_of pgo-use)" 2>/dev/null | wc -l | tr -d ' ')
    DIAG=$($PY -I "$T" parse-pgo "$OUT/$NAME.pgo-build.log" "$NFUNC"); fact pgo.diagnostics "$DIAG"
    # applied=true only with verified coverage >= PGO_MIN_COVERAGE_PCT; a partial profile is still used (LLVM ignores unmatched functions)
    # but is reported as "partial"; no measurable coverage is reported as "unverified", never as applied.
    STATE=$($PY -I -c "
import json,sys
d=json.loads(sys.argv[1]); c=d['coverage_pct']; mm=d['mismatch_pct']
if c is None: print('unverified')
elif (mm is not None and mm>float(sys.argv[3])) or c<1: print('false')
elif c>=float(sys.argv[2]): print('true')
else: print('partial')" "$DIAG" "$PGO_MIN_COVERAGE_PCT" "$PGO_MAX_MISMATCH_PCT")
    PROFILE=pgo-use
    case "$STATE" in
      true)  PGO_OK=1; fact pgo.applied true;  fact pgo.reason "\"profile coverage verified at or above $PGO_MIN_COVERAGE_PCT%\"" ;;
      false) PROFILE=release; fact pgo.applied false; fact pgo.reason "\"profile unusable (coverage below 1% or mismatch above $PGO_MAX_MISMATCH_PCT%); built without PGO\"" ;;
      *)     PGO_OK=1; fact pgo.applied "\"$STATE\""; fact pgo.reason "\"coverage below $PGO_MIN_COVERAGE_PCT% or not measurable; only matched functions are profile-guided\"" ;;
    esac
    [ "$STATE" = false ] && PGO_OK=0
  fi
else fact pgo.applied false; fact pgo.reason "\"profile missing\""; fi
if [ $PGO_OK = 0 ]; then
  [ $BOLT_CANDIDATE = 1 ] && export CARGO_PROFILE_RELEASE_STRIP=none
  RUSTFLAGS="$BASE $LINK $RELOC" cargo build --release --locked $TGT > "$OUT/$NAME.plain-build.log" 2>&1
fi
BIN=$(bin_of $PROFILE)
SOURCE_BIN="$OUT/$NAME.pre-bolt$EXE"; cp "$BIN" "$SOURCE_BIN"

# 4. BOLT
FINAL="$SOURCE_BIN"; fact bolt.requested "$([ "$BOLT_REQUEST" = 1 ] && echo true || echo false)"
case "$OS_KIND" in
  windows) fact bolt.applied false; fact bolt.format_supported false; fact bolt.reason "\"unsupported format: BOLT rewrites ELF only; this is a PE/COFF binary\"" ;;
  macos)   fact bolt.applied false; fact bolt.format_supported false; fact bolt.reason "\"unsupported format: BOLT rewrites ELF only; this is a Mach-O binary\"" ;;
  linux)
    fact bolt.format_supported true
    if [ $BOLT_CANDIDATE = 0 ]; then fact bolt.applied false; fact bolt.reason "\"not requested for this target\""
    else
      $PY -I "$T" xz-decompress "$PROFILE_DIR/$(lockv bolt_yaml_asset)" "$OUT/profile.yaml"
      fact bolt.profile "{\"format\":\"yaml\",\"collected_on\":\"x86_64 (broadwell, native, fat LTO)\",\"source_binary_sha256\":\"$(lockv bolt_yaml_source_binary_sha256)\"}"
      set +e
      "$LLVM_BIN/llvm-bolt" "$SOURCE_BIN" -data="$OUT/profile.yaml" -infer-stale-profile -match-profile-with-function-hash -report-stale \
        -reorder-blocks=ext-tsp -reorder-functions=cdsort -split-functions -split-all-cold -split-eh -dyno-stats \
        -o "$OUT/$NAME.bolt" > "$OUT/$NAME.bolt.log" 2>&1; rc=$?
      set -e
      Q=$($PY -I "$T" parse-bolt "$OUT/$NAME.bolt.log" "$OUT/profile.yaml"); fact bolt.matching "$Q"
      if [ $rc -ne 0 ]; then fact bolt.applied false; fact bolt.reason "\"llvm-bolt failed (rc=$rc), no compatible profile could be applied (see log)\""
      else
        MATCH=$($PY -I -c "import json,sys;d=json.loads(sys.argv[1]);m=d['matched_pct_of_yaml'];print(1 if m is not None and m>=float(sys.argv[2]) else 0)" "$Q" "$BOLT_MIN_MATCH_PCT")
        if [ "$MATCH" = 1 ]; then FINAL="$OUT/$NAME.bolt"; fact bolt.applied true; fact bolt.reason "\"profile matched at or above $BOLT_MIN_MATCH_PCT% of profiled functions\""
        else fact bolt.applied false; fact bolt.reason "\"no compatible profile: matched below $BOLT_MIN_MATCH_PCT% of profiled functions; optimized binary rejected\""; fi
      fi
    fi ;;
esac

# 5. strip (BOLT needs symbols and relocations until here)
STRIPPED="$OUT/$NAME.final$EXE"
if [ "$OS_KIND" = linux ] && [ $BOLT_CANDIDATE = 1 ]; then "$RB/llvm-objcopy" --strip-all "$FINAL" "$STRIPPED"; else cp "$FINAL" "$STRIPPED"; fi
chmod +x "$STRIPPED" 2>/dev/null || true

# 6. validation by inspecting the binary, not by trusting the flags
if [ "$OS_KIND" = linux ]; then
  fact verified.symtab_absent "$([ "$(readelf -S "$STRIPPED" | grep -c '\.symtab')" = 0 ] && echo true || echo false)"
  fact verified.eh_frame_present "$([ "$(readelf -S "$STRIPPED" | grep -c '\.eh_frame')" -gt 0 ] && echo true || echo false)"
  fact verified.linker "\"$( (readelf -p .comment "$SOURCE_BIN" 2>/dev/null | grep -io 'linker: [^]]*' | head -n 1) || true)\""
fi
set +e; "$STRIPPED" --version > "$OUT/$NAME.smoke.log" 2>&1; rc=$?; set -e
if [ $rc -eq 0 ]; then
  set +e; "$STRIPPED" status --config config.example.yml >> "$OUT/$NAME.smoke.log" 2>&1; rc2=$?; set -e
  fact verified.smoke "$([ $rc2 -eq 0 ] && echo '"passed"' || echo "\"failed: status rc=$rc2\"")"
elif [ $rc -eq 132 ] || [ $rc -eq 3221225501 ] || [ $rc -eq 4 ]; then fact verified.smoke "\"not run: the runner CPU rejects this CPU target (rc=$rc)\""
else fact verified.smoke "\"failed: --version rc=$rc\""; fi

# 7. package, checksums
PKG="serenya-$TAG-$NAME"; D="$OUT/pkg/$PKG"; mkdir -p "$D"
cp LICENSE README.md MIGRATION.md config.example.yml "$D/"; cp "$STRIPPED" "$D/serenya$EXE"; cp "$M" "$D/optimization-manifest.json"
if [ "$OS_KIND" = windows ]; then (cd "$OUT/pkg" && 7z a -tzip "$OUT/$PKG.zip" "$PKG" > /dev/null); ART="$OUT/$PKG.zip"
else tar -C "$OUT/pkg" -czf "$OUT/$PKG.tar.gz" "$PKG"; ART="$OUT/$PKG.tar.gz"; fi
fact artifact.file "\"$(basename "$ART")\""; fact artifact.sha256 "\"$($PY -I "$T" sha256 "$ART")\""; fact artifact.binary_sha256 "\"$($PY -I "$T" sha256 "$STRIPPED")\""
cp "$M" "$OUT/$PKG.manifest.json"; echo "$($PY -I "$T" sha256 "$ART")  $(basename "$ART")" > "$ART.sha256"
$PY -I -c "import json,sys;d=json.load(open(sys.argv[1]));print(json.dumps({k:d.get(k) for k in ('name','pgo','bolt','verified')},indent=1))" "$M"
