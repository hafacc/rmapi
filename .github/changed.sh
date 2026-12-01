#!/usr/bin/env bash
# Print each package whose build a change reads, one name a line. The change is from the commit
# $1 to HEAD, or every file when $1 is not a commit, as on a new branch's first push. build.yml
# builds these, and each cut stops when main has changed its package since its build.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

if git cat-file -e "${1:-}^{commit}" 2>/dev/null; then
  changed=$(git diff --name-only "$1" HEAD)
else
  changed=$(git ls-files)
fi

# every package's build reads these
shared='^(\.github/workflows/build\.yml$|\.github/changed\.sh$|testdata/)'

touched() {
  grep -qE "$shared|$1" <<< "$changed"
}

if touched '^(rust/|bench/|fuzz/|README\.md$|Cargo\.(toml|lock)$|deny\.toml$|clippy\.toml$|\.github/workflows/rust-build\.yml$)'; then
  echo rmapi-rs
fi
if touched '^(js/|rust/Cargo\.toml$|\.github/lints-agree\.py$|\.github/workflows/js-build\.yml$)'; then
  echo rmapi-js
fi
if touched '^(kotlin/|jitpack\.yml$|rust/Cargo\.toml$|\.github/lints-agree\.py$|\.github/workflows/kt-build\.yml$)'; then
  echo rmapi-kt
fi
