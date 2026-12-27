# Building, testing, releasing

## Build and run

You need [Rust](https://rustup.rs) and [Node.js](https://nodejs.org) (LTS).

```sh
rustup target add wasm32-unknown-unknown     # for the hosted-mode Worker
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
cargo test write_worker -- --ignored   # puts the Worker into cloudflare/hosted/build
cd cloudflare/hosted && npm ci && npm test
```

The calendar's day and time zone rules have some too: `npm test` in `web/`.

The app's tests and the Worker's check the rules for names, passwords, gifts,
the calendar and the messages against the same cases in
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
### How it is published

`.github/workflows/docs.yml` builds the book and checks its links on every pull
request and every push to `main`. After a push to `main`, it also publishes the
book to `/docs` on the site.

The book is its own Worker, `only-phil-docs`, without code: Cloudflare only
serves the built files. `docs/wrangler.jsonc` sets its name, the address and the
path. Its routes `/docs` and `/docs/*` are more specific than the
[site's Worker](design.md#hosted-mode) on `/*`, so they win, and the book works
with the PC on or off.

### Set up publishing

Needed once, for example for your own copy of the repository:

1. In `docs/wrangler.jsonc`, set `pattern` and `zone_name` of both routes to your
   address and domain. The domain must be at Cloudflare. The `?` button and the
   links in the control panel use the address in `web/src/docs.ts`; the pages for
   when the PC is off have it in `cloudflare/hosted/src/offline.html` and
   `cloudflare/offline-page.js`.
2. In Cloudflare, create an API token (**My Profile → API Tokens → Create
   Token → Create Custom Token**), limited to your account and domain:
   - Account · **Workers Scripts** · Edit
   - Zone · **Workers Routes** · Edit
   - Zone · **Zone** · Read

   Don't reuse the token for [hosting](../setup/hosting.md): that one can also
   change the database.
3. On GitHub, under **Settings → Environments**, create the environment `docs`.
   Under **Deployment branches and tags**, allow only `main`, so no other branch
   can use the token.
4. Add the two secrets to it. Each command asks for the value:

   ```sh
   gh secret set CLOUDFLARE_API_TOKEN --env docs
   gh secret set CLOUDFLARE_ACCOUNT_ID --env docs
   ```

The next push to `main` publishes the book. To publish again without a change,
run the last **Docs** workflow again on GitHub.

## Releasing

Set `version` in `Cargo.toml`, commit, then push a matching tag:

```sh
git tag vX.Y.Z && git push origin vX.Y.Z
```

GitHub Actions builds `only-phil.exe` and publishes it as a GitHub Release.
The build fails if the tag doesn't match the version in `Cargo.toml`.
