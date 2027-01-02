#!/usr/bin/env bash
# Print each package whose build a change reads, one name a line, and `lints` when it changes a
# lint table that .github/lints-agree.py compares. The change is from the commit $1 to HEAD, or
# every file when $1 is not a commit, as on a new branch's first push. build.yml builds these,
# and each cut stops when main has changed its package since its build.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

if git cat-file -e "${1:-}^{commit}" 2>/dev/null; then
  changed=$(git diff --name-only "$1" HEAD)
else
  changed=$(git ls-files)
fi

touched() {
  grep -qE "$1" <<< "$changed"
}

# the bindings build against a published rmapi-rs, so a change to the crate is not one to them;
# testdata/README.md says which fixtures are theirs
fixtures='testdata/(rm|views)/'

if touched '^(rust/|bench/|fuzz/|testdata/|README\.md$|Cargo\.(toml|lock)$|deny\.toml$|clippy\.toml$|\.github/changed\.sh$|\.github/workflows/(build|rust-build)\.yml$)'; then
  echo rmapi-rs
fi
if touched "^(js/|$fixtures|\.github/workflows/js-build\.yml$)"; then
  echo rmapi-js
fi
if touched "^(kotlin$|$fixtures|\.github/workflows/kt-build\.yml$)"; then
  echo rmapi-kt
fi
if touched '^(rust/Cargo\.toml$|js/rust/Cargo\.toml$|kotlin$|\.github/lints-agree\.py$)'; then
  echo lints
fi
