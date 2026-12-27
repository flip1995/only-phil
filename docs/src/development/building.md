# Building, testing, releasing

## Build and run

You need [Rust](https://rustup.rs) and [Node.js](https://nodejs.org) (LTS).

```sh
cd web && npm ci && npm run build && cd ..   # build the web pages
ONLY_PHIL_UDP_PORT=50443 cargo run           # control panel: http://127.0.0.1:8090
                                             # viewer page:   http://127.0.0.1:8080
```

On Linux and macOS, only-phil streams test patterns instead of windows, so you
can try everything except capture without Windows. For live reload of the viewer and
Wrapped pages, run `npm run dev` in `web/` (it forwards `/api` to the viewer
port only, so the control panel needs the real one on port 8090).

## Tests

The hosted-mode Worker has its own tests in the Workers runtime (Miniflare):

```sh
cd cloudflare/hosted && npm ci && npm test
```

The calendar's day and time zone rules have some too: `npm test` in `web/`.

Rules that exist in both Rust and the Worker (names, passwords, gifts, the
calendar, the messages) are checked against the same cases in
`cloudflare/hosted/test-vectors.json`.

CI (GitHub Actions, Windows) checks formatting, runs clippy and the tests
(Rust and Worker), and uploads `only-phil.exe` and its debug symbols
(`only_phil.pdb`) as a build artifact.

`cargo check --target x86_64-pc-windows-msvc --no-default-features` checks the
Windows code from Linux without a C compiler for Windows: it leaves out the
features that compile C (`acme` and `sqlite`; without `sqlite` the database is
a stand-in that can't store anything).

## This book

The book is in `docs/` and built with [mdBook](https://rust-lang.github.io/mdBook/):

```sh
mdbook serve docs          # live preview at http://localhost:3000
mdbook build docs && node docs/check-links.mjs
```

The page for friends is the part of `README.md` between the `ANCHOR` comments.
On every push to `main`, GitHub Actions checks the links and publishes the book
to `/docs` on the site, as its own Worker `only-phil-docs`
(`docs/wrangler.jsonc`). That needs two secrets in the GitHub environment
`docs`: `CLOUDFLARE_ACCOUNT_ID`, and `CLOUDFLARE_API_TOKEN` with the permissions
Account · Workers Scripts · Edit, Zone · Workers Routes · Edit and
Zone · Zone · Read.

## Releasing

Set `version` in `Cargo.toml`, commit, then push a matching tag:

```sh
git tag vX.Y.Z && git push origin vX.Y.Z
```

GitHub Actions builds `only-phil.exe` and publishes it as a GitHub Release.
The build fails if the tag doesn't match the version in `Cargo.toml`.
