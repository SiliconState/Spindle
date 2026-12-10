# Working on Spindle

For AI agents (and people) changing this repository. If you were asked to install or use
Spindle rather than change it, read [docs/agents.md](docs/agents.md) instead.

## Layout

| Path | What it is |
| --- | --- |
| `dext-engine/` | The engine crates Spindle builds on: `core`, `transcript`, `provider`, `native` |
| `spindle/store/` | `spindle-store`: the SQLite store, the decision driver, the native session, the `spindle` binary |
| `spindle/embed/` | `spindle-embed`: the same core as WebAssembly |
| `spindle/clients/` | Node.js and Python clients, and the JavaScript side of the embedded package |
| `spindle/chrome/` | Spindle for Browser, with the Linuxes its commands run in (`linux/`, `wasm-linux/`) |
| `docs/`, `site/` | Documentation and the website |

## Check your work

```sh
cd spindle
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
```

The same three in `dext-engine/`. Tests use scripted providers on loopback: none needs an
account or sends a billed request. The extension's suites are in `spindle/chrome/tests/`
(Node, some with Chrome); [docs/testing.md](docs/testing.md) lists every suite, what each
needs, and what CI runs. The Chrome suites look for model servers at their usual local
ports as any install does: on a machine that runs one, run them in a network namespace of
their own, as that page says.

## Rules of the house

- **Run the whole suite, not the tests you think matter.** A version bump once broke a
  recorded-protocol test and a path check that held only on Unix; both passed every
  targeted run.
- **Docs are written from the code.** A change to behaviour changes the page that
  describes it, in the same commit: `docs/` for references, `CHANGELOG.md` for what a
  user will notice.
- **One version names a release:** `spindle/chrome/manifest.json`,
  `spindle/store/Cargo.toml` and `spindle/embed/Cargo.toml` say the same number, and a
  test holds them to it.
- **The extension has a size budget** (`SPINDLE_MAX_BYTES` in `spindle/chrome/build.sh`,
  70.5 MiB). A build over it fails. Take something out; do not raise the number without
  being asked to.
- **Dependencies are audited.** `cargo audit` and `cargo deny` run in CI for both
  workspaces ([docs/testing.md](docs/testing.md#dependency-policy)); add one only when
  the change needs it.
- **Never weaken a safety check to make a test pass:** the sandbox, the address rules for
  requests, the preview's containment, the size budget.
- **Nothing private in the tree:** no keys, no home paths, no real browsing data in
  fixtures.

## Releases

A release is a tag `browser-vVERSION` on a commit CI has passed, with a section
`## VERSION` in `CHANGELOG.md` (the release's notes are that section). The workflow is
[`.github/workflows/browser-release.yml`](.github/workflows/browser-release.yml). Do not
tag, push or publish unless you were asked to.
