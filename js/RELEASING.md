# Releasing rmapi-js

What the repository owner sets up once, and how rmapi-js is released after that. The
workflows are in `../.github/workflows/`.

## Once

1. In the repository's Settings, Pages: set the source to **GitHub Actions**. `js-docs.yml`
   deploys the docs there, to <https://hafacc.github.io/rmapi/>.
2. `js-cut` pushes a commit and a tag to `main` as `github-actions[bot]`. A branch rule on
   `main`, if there is one, has to let it.
3. Push the tag `rmapi-js-v14.4.0`, on a commit where `package.json` is at 14.4.0. The
   `[unreleased]` link at the foot of `CHANGELOG.md` compares against it, and
   `js-release.yml` starts its release notes from it.
4. On npmjs.com, in the package's Settings, under Trusted Publisher, choose GitHub Actions:
   organization `hafacc`, repository `rmapi`, workflow `js-release.yml`, no environment. It
   replaces a publisher that names the package's old repository.

## Each release

Run `js-cut` with the bump. It runs `js-build` first and stops if it fails, then bumps
`package.json`, dates the changelog, tags `rmapi-js-v<version>`, and starts `js-release`,
which publishes to npm, and `js-docs`, which deploys the docs. `js-release` refuses a tag
that does not name the version in `package.json` at that tag.
