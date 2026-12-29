#!/usr/bin/env bash
# runs one fuzz target for a while, from its committed seeds and, when present, the real
# pages in testdata/private
#
#   fuzz/run.sh rm-read 600      # ten minutes
#   fuzz/run.sh all 120          # every target, two minutes each
#
# The working corpus grows in fuzz/corpus/<target>, which is never committed: it holds
# inputs derived from the private pages.
#
# FUZZ_TARGET names the target triple to build for. Without it cargo-fuzz takes the one it was
# built for itself, which is musl for a prebuilt Linux binary, where the sanitizer cannot link.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
private="$here/../testdata/private/pages"
targets=(rm-read rm-edit rm-merge rm-resolve rm-model rm-order rm-text rm-ops views index content restore notification archive archive-names cache template files)

# which committed seeds a target starts from
seeds_of() {
  case "$1" in
    rm-read | rm-edit | rm-model | views) echo rm-read ;;
    files) echo content ;;
    *) echo "$1" ;;
  esac
}

# copies the private pages into a target's corpus, as it reads them
private_seeds() {
  local target="$1" corpus="$2"
  [ -d "$private" ] || return 0
  case "$target" in
    rm-read | rm-edit | rm-model | rm-ops | views)
      find "$private" -name '*.rm' -exec cp {} "$corpus/" \;
      ;;
    rm-merge)
      # each page beside the next one of its document, which share an author table
      for document in "$private"/*/; do
        local previous=""
        for page in "$document"*.rm; do
          if [ -n "$previous" ]; then
            {
              cat "$previous"
              printf '\xffRMFUZZ\xff'
              cat "$page"
            } >"$corpus/pair-$(basename "$document")-$(basename "$page")"
          fi
          {
            cat "$page"
            printf '\xffRMFUZZ\xff'
            cat "$page"
          } >"$corpus/self-$(basename "$page")"
          previous="$page"
        done
      done
      ;;
  esac
}

run() {
  local target="$1" seconds="$2"
  local corpus="$here/corpus/$target"
  local seeds
  seeds="$here/seeds/$(seeds_of "$target")"
  mkdir -p "$corpus"
  private_seeds "$target" "$corpus"
  local dirs=("$corpus")
  [ -d "$seeds" ] && dirs+=("$seeds")
  (cd "$here" && cargo +nightly fuzz run ${FUZZ_TARGET:+--target "$FUZZ_TARGET"} \
    "$target" "${dirs[@]}" -- \
    -max_total_time="$seconds" -timeout=10 -rss_limit_mb=4096 -print_final_stats=1)
}

if [ "$1" = all ]; then
  for target in "${targets[@]}"; do
    run "$target" "${2:-60}"
  done
else
  run "$1" "${2:-60}"
fi
