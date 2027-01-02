#!/usr/bin/env bash
# A build takes nothing from crates.io but what `crates-io.txt` names: aws-lc,
# whose C and assembly stay as their authors publish them, and Resonare, which is
# ours. Everything else is Limare, a copy in Arsenal or under vendor/. Crates that only tests use are not looked at.
set -euo pipefail
shopt -s inherit_errexit
cd "$(dirname "$0")/.."

targets=(x86_64-unknown-linux-gnu x86_64-pc-windows-msvc x86_64-apple-darwin aarch64-apple-darwin)
taken=$(
    for target in "${targets[@]}"; do
        cargo tree --locked -p serenya -e normal,build --target "$target" --prefix none --format '{p}'
    done | sed 's/ (\*)$//; s/ (proc-macro)$//' | grep -v ' (' | cut -d' ' -f1 | LC_ALL=C sort -u
)
diff <(grep -v '^#' .github/crates-io.txt) <(echo "$taken") && exit
echo "crates.io gives a build other crates (>) or fewer (<) than .github/crates-io.txt names"
exit 1
