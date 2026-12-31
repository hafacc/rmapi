# testdata

Fixtures shared by every package in this repository. The Rust crate is packaged from
`rust/`, so its tests reach this directory as
`concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata")`.

There are two tiers.

## Committed

Small files, hand-made or synthetic, each built to cover a named case. Every file is
listed below with what it covers; a file without an entry here is a mistake.

The `.rm` fixtures but `anchors-*.rm` are assembled field by field in `rust/src/files/page/tests/`, which
checks each file against its builder. The tests need the `page` feature, which is on by
default, and `RMAPI_WRITE_FIXTURES=1 cargo test` rewrites the files that changed.

| file | covers |
|---|---|
| `README.md` | this manifest |
| `rm/every-block.rm` | a one-layer v6 page with one block of every type the tablet writes (0x00–0x0a, 0x0d), an anchored tree node, a highlight, a stroke, both tombstone forms, and an unknown block type 0x0b |
| `rm/quirk-header-padding.rm` | a v6 header padded with zero bytes, which must be kept rather than regenerated as spaces |
| `rm/quirk-short-tail.rm` | three bytes after the last block, too few for a block header |
| `rm/quirk-string-flag.rm` | the string ascii flag as read: `1` on non-ascii text (what the tablet writes) and `0` on ascii |
| `rm/quirk-glyph-without-length.rm` | a highlight with no length tag, which must not gain one on write |
| `rm/quirk-text-runs.rm` | typed text with an explicitly empty run, a format code with string bytes before it, and two styles for one character with different marker bytes |
| `rm/quirk-author-ids.rm` | an author table with one slot twice and a uuid that is not sixteen bytes |
| `rm/quirk-v1-points.rm` | a version 1 stroke (24-byte float points) with an unknown color code and a highlight color |
| `rm/quirk-overrun-block.rm` | a block whose declared length runs past the end of the file |
| `rm/quirk-unparsed-blocks.rm` | blocks kept as bytes: an unknown type, a wrong tag, a boolean of 2, a varuint with a redundant byte, a subblock with an unread byte |
| `rm/quirk-block-tail.rm` | a page info block with a field after the last one any reader knows |
| `rm/crdt-example.rm` | the worked example in `docs/crdt.md` §2.1: strokes 1:14–1:21 with 1:15 and 1:17 as 0x08 tombstones and only 1:20 and 1:21 drawn; the full order is 14 20 15 18 21 16 19 17 |
| `rm/tombstone-anchor.rm` | strokes 1:1, 1:4 and 2:3 around an erased 1:2; the order is 1:1 1:4 2:3, and sorting without the tombstone (as the pure TypeScript codec of rmapi-js 14.x did) puts 2:3 first |
| `rm/compacted-tombstone.rm` | one tombstone of length 4 standing for 1:19–1:22, as the tablet compacts consecutive erasures, with later strokes naming 1:20, 1:21 and 1:22 as neighbors |
| `rm/merge-live-values-{ours,theirs}.rm` | a pair a page merge refuses: stroke 1:14 with different points on each side |
| `rm/merge-neighbors-{ours,theirs}.rm` | a pair a page merge refuses: stroke 1:15 inserted after 1:14 on one side and at the start on the other |
| `rm/merge-unknown-block-{ours,theirs}.rm` | a pair a page merge refuses: an unknown block type 0x0b with different bytes on each side |
| `rm/merge-scene-info-tail-{ours,theirs}.rm` | a pair a page merge refuses: scene info with an unread tag 11 subblock on one side only |
| `rm/merge-moved-author-{ours,theirs}.rm` | a pair a page merge refuses: the tablet's uuid at slot 1 on one side and slot 2 on the other |
| `rm/merge-text-box-{ours,theirs}.rm` | a pair that merges to one box whichever side comes first: the same typed text in boxes with different left edges, neither with a stamped width |
| `rm/merge-tombstone-forms-{ours,theirs}.rm` | a pair that merges: stroke 1:15 erased as a stroke block without a value on one side and as a 0x08 block on the other; the merge keeps the 0x08 |
| `rm/merge-compacted-run-{ours,theirs}.rm` | a pair that merges: strokes 1:15–1:17 erased and compacted into one run on one side and drawn on the other; the merge is the compacted side, byte for byte |
| `rm/merge-text-{ours,theirs}.rm` | a pair that merges: typed text `helo!` on one side, and on the other `hlo` with the `e` erased (its run split in three) and an `a` by author 2 in its place; the merge reads `halo!` |
| `rm/nested-group.rm` | two layers, the first holding stroke 1:63 and an anchored group, as the tablet makes for strokes anchored to text; the group holds 1:60 shown and 1:61 erased |
| `rm/anchors-{headings,lists,widths-plain,widths-headings,erased,no-text,kinds}.rm` | pages of filler text in every paragraph style, each with short upright lines in groups anchored to its characters, made for the tablet's desktop app to export: wrapped lines, every printable ASCII character, erased characters and lines, both special ids with and without text, two thresholds and origins, a kind 1 anchor and a group in a group. `rust/src/files/page/tests/measured.rs` holds where the app drew each line of text and each group |
| `rm/typed-styles.rm` | typed text shaped like a page typed on a tablet: an erased first item, three runs each after the last character of the one before, and three paragraph styles listed highest character first; it merges with itself to its own bytes |
| `rm/typed-width.rm` | a page shaped like one typed on today's Paper Pro and then set to the medium width: scene info with the page size three times (whole numbers, fractions, and fractions with a stamp), the unidentified rectangle and the width setting stamped 1:27, and typed text 936 wide with that width stamped 1:28 |
| `rm/tablet-formats.rm` | typed text ` bold and italic.` with the runs a tablet wrote for it, in the file's order: for each word the code that starts the format between the first letter and the character before it, the first letter, the other letters between it and the code that ends the format, then that code; an erased character sits before `and` |
| `views/<page>.txt` | what the page buffer of `rmapi::views` holds for each version 6 page under `rm/`, read just after it is opened: a line for each step, stroke, point and highlight as the Rust decoder reads them, fractions as the hex of their bits and text as the hex of its UTF-8 bytes. Each platform's view classes are checked against it; `RMAPI_WRITE_FIXTURES=1 cargo test -p rmapi-rs --features bindings views` rewrites them |
| `views/library-*.hex`, `views/library-*.txt` | a library buffer of `rmapi::views` (kind 3) of every shape an item and a file take, whole and as changes, as hex 32 bytes a line, and what it holds as the Rust decoder reads it, names and tags as JSON strings. Each platform's library decoder is checked against it; `RMAPI_WRITE_FIXTURES=1 cargo test -p rmapi-rs --features bindings views` rewrites them |
| `rm/version-5.rm` | a version 5 page: one layer, one stroke of two points, 99 in the word version 5 added |
| `rm/version-3.rm` | a version 3 page: one layer, one stroke of one point |

## What the bindings read, and `next/`

Each binding pins a published rmapi-rs, and its tests read `rm/` and `views/`, which hold what
that version gives. The crate here is ahead of it, so a fixture it adds or changes goes under
`next/`, at the same path (`next/views/every-block.txt`), and the Rust tests read a file there
before the one of the same name outside it. `RMAPI_WRITE_FIXTURES=1` writes only there, and
removes a file there that no longer differs. A change to the crate alone never touches `rm/` or
`views/`, so it cannot fail a binding's tests.

Whoever releases rmapi-rs moves `next/` over by hand, once the version is on crates.io and before
another change to the crate adds to `next/`, in the commit that moves every binding to that
version:

```sh
cp -R testdata/next/ testdata/ && rm -r testdata/next
```

Dependabot's own bump of rmapi-rs moves one binding and not the fixtures, so that binding's tests
fail on whatever `next/` holds. That is expected: close its pull request, and make the commit above
instead.

`next/` is absent when nothing differs, and the names above leave it out.

## Fuzz seeds

`fuzz/seeds/` holds each fuzz target's starting corpus, built only from the committed pages
here, from what the fake cloud makes, and from pages and archives the tests build that are
kept out of `rm/` because no reader shows them or the codecs read them differently (a node
placed twice, a chain of nodes nested too deep, a stroke erased with its value kept, typed
text with format codes), never from `private/`:

```sh
RMAPI_WRITE_FUZZ_SEEDS=1 cargo test --all-features --lib fuzz_seeds
```

An input carrying several files, such as the two sides of a page merge, joins them with the
bytes `ff 52 4d 46 55 5a 5a ff` (`\xffRMFUZZ\xff`).

## `private/` (gitignored)

Real pages. They are the owner's own handwriting and are never committed. Every test that
reads them passes with a note when the directory is absent, so a fresh clone and CI run
without them.

```text
private/
  pages/<document uuid>/<page uuid>.rm      real .rm pages, one directory per document
  golden/<document uuid>/<page uuid>.json   rmapi-js's stroke order for each page
```

The golden files were recorded from the pure TypeScript codec of rmapi-js 14.x, and the
Rust tests compare against them.

The two disagree by design only where that codec dropped erased items before sorting;
`rm/tombstone-anchor.rm` and `rm/compacted-tombstone.rm` are pages where it does. None of the
105 private pages differs.

`fuzz/run.sh` copies the private pages into the working corpus of the `.rm` targets, and
pairs each with itself and with the next page of its document for the merge target. That
corpus is `fuzz/corpus/`, which is gitignored like this directory: everything the fuzzer
derives from a real page stays uncommitted, and so do its crash files in `fuzz/artifacts/`.
The timing tests read the three largest private pages.

The first set is 105 version 6 pages, one directory a document, copied without their epub,
pdf and json siblings:

```sh
for dir in /path/to/documents/*/; do
  mkdir -p "private/pages/$(basename "$dir")"
  cp "$dir"*.rm "private/pages/$(basename "$dir")/"
done
```
