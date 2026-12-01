# Releasing rmapi-kt

What the repository owner sets up once, and how rmapi-kt is released after that. The
workflows are in `../.github/workflows/`.

## Once

`kt-cut` pushes a commit and a tag to `main` as `github-actions[bot]`. A branch rule on
`main`, if there is one, has to let it.

JitPack needs nothing set up beyond a public repository. It builds a tag the first time
someone asks for it, with `../jitpack.yml`, which runs `jitpack/build.sh`: it installs Rust
with the Android targets, cargo-ndk and the NDK, builds the Android library with the Rust
core, and serves it as `com.github.hafacc.rmapi:rmapi-kt:rmapi-kt-v<version>`, beside
`com.github.hafacc.rmapi:rmapi-kt-testing`.

## Each release

Run `kt-cut` with the bump. It runs `kt-build` first and stops if it fails, then bumps
`rmapi.version` in `gradle.properties`, dates the changelog, tags `rmapi-kt-v<version>`,
and starts `kt-release`, which creates the GitHub release; JitPack builds from the tag.
`kt-release` refuses a tag that does not name the version in `gradle.properties` at that
tag.

After each release, look the tag up on <https://jitpack.io/#hafacc/rmapi> and read its
build log; asking for the tag there starts the build, so a consumer does not wait on it.
