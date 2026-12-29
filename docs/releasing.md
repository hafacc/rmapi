# Releasing

What the repository owner sets up once, and how each package is released after that. The
workflows are in `.github/workflows/`.

## Once

### The repository

1. Create `hafacc/rmapi` and push `main`.
2. The cut workflows push a commit and a tag to `main` as `github-actions[bot]`. A branch
   rule on `main`, if there is one, has to let them.

### crates.io, for `rmapi-rs`

crates.io adds a trusted publisher only to a crate that exists, so a placeholder 0.0.0, with
no code, is published by hand first, and `rust-cut` publishes every real version.

1. Publish the placeholder, a crate named `rmapi-rs` at 0.0.0 with an empty `src/lib.rs`, by
   running `cargo publish` in it. It uses the token `cargo login` saved, which needs the
   `publish-new` scope.
2. Yank 0.0.0 at <https://crates.io/crates/rmapi-rs/versions>, so nothing depends on it.
3. On crates.io, in the crate's Settings, under Trusted Publishing, add a GitHub publisher:
   owner `hafacc`, repository `rmapi`, workflow `rust-release.yml`, environment `release`.
4. Run `rust-cut` with `minor`. The manifest is at 0.0.0, so this releases 0.1.0.

## Each release

| Package | Run | What it does |
|---|---|---|
| `rmapi-rs` | `rust-cut`, with the bump | bumps `rust/Cargo.toml`, dates the changelog's Unreleased section, tags `rmapi-rs-v<version>`, then `rust-release` publishes to crates.io |

A breaking release of `rmapi-rs` also renames the two symbols `define_platform!` defines,
`__rmapi_v0_2_now_millis` and `__rmapi_v0_2_fill_random` in `rust/src/link.rs`, to the new
version as Cargo compares them (`v0_3` for 0.3, `v1` for 1.0), so two releases Cargo takes
as incompatible each find their own when linked into one program.

`build.yml` runs on a push to `main` and on a pull request, and builds only the packages
the change reads, which `.github/changed.sh` picks. Each cut workflow runs its package's
build first and stops if it fails. Cuts run one at a time, each onto the `main` the last
one pushed, and a cut stops if `main` has changed its package since its build. Each release
workflow takes a tag and refuses one that does not name the version in the manifest at
that tag.
