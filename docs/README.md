# Spindle documentation

Everything here is written from the source in this repository; where a document and the
code disagree, the code and its tests are right. Source links point at the files that
implement what each page describes.

## Start here

| Document | What it covers |
| --- | --- |
| [Add to Chrome](https://chromewebstore.google.com/detail/spindle-for-browser-open/magnkfhplfnlffohddokjkcmbkgacpch) | [Install and update](chrome.md#install-a-release) in Chrome, Edge or Brave. [Move from a ZIP without losing threads](chrome.md#switch-from-the-zip). |
| [Getting started](getting-started.md) | Build, sign in to a provider, run and resume a session, start the web UI host |
| [Concepts](concepts.md) | Sessions, revisions, effects, unknown outcomes, rewind, tools, tasks, bundles |
| [Architecture](architecture.md) | System context, layers, crates, a turn end to end, hosts, deployment shapes |
| [Atlas](https://siliconstate.github.io/Spindle/atlas/) | The architecture on illustrated plates: surfaces and host, the turn route, store and engine, Spindle for Browser |
| [Security](../SECURITY.md) | Trust model, credentials, command isolation, recovery semantics, the web UI host |

## Reference

| Document | What it covers |
| --- | --- |
| [CLI](cli.md) | Every `spindle` command and flag, `--json` results and exit statuses, steering and stopping a running turn from another shell, patches with `diff` |
| [API](API.md) | The versioned public API: JSON-RPC methods, HTTP `/v1` routes, events, data types, errors |
| [Clients](clients.md) | The Node.js and Python clients, and the fetch-only `RemoteClient` |
| [Testing](testing.md) | Test suites, how to run them, CI and dependency policy |
| [Changelog](../CHANGELOG.md) | What each release changed, newest first; a release's notes are its section |
| [For agents](agents.md) | For an AI agent asked to install Spindle, set it up or drive it: what to run, what the answers mean, what only the person can do |
| [Adding a model](MODELS.md) | For a person or an agent asked to add a model, whichever the provider: what to read in its release notes, then a catalog row, a built-in row, or rules of its own |

## Components

| Document | Component | Source |
| --- | --- | --- |
| [Store](store.md) | Schema 20/21, packed objects, revisions and workspace trees, rewind, ownership, checked compaction, bundles and migrations | [`spindle/store/src`](../spindle/store/src), [`spindle/src`](../spindle/src) |
| [Driver and session](driver.md) | The decision driver, the native `Session`, model requests, recovery, steering, budgets, compaction | [`driver.rs`](../spindle/store/src/driver.rs), [`agent.rs`](../spindle/store/src/agent.rs) |
| [Tools and execution](tools.md) | Built-in tools, sandboxed commands, background jobs, images, app tools, tasks, code mode | [`agent/`](../spindle/store/src/agent), [`code_mode.rs`](../spindle/store/src/code_mode.rs) |
| [Web UI host](host.md) | `spindle serve`: listener, pairing and one-click connect, remote access, threads a browser brings, previews, self-edit, web UI | [`serve/`](../spindle/store/src/serve), [`ui/`](../spindle/store/ui) |
| [Embedded package](embedded.md) | WebAssembly sessions in a JS app; the installable tarball and its runtime, Node/OPFS storage, budgets, background tasks, capabilities and moving sessions | [`embed/`](../spindle/embed), [`embedded/`](../spindle/store/src/embedded) |
| [Browser extension](chrome.md) | Spindle for Browser 0.1.15 (additions since 0.1.7 marked with their release): thinking on request, the transcript, the context gauge, a backup of everything, going on after a restart, panel, storage controls, file previews and preview choices, sealed credentials, models from each provider's own list and model servers on this computer, page tools and Before acting, threads on your host, build and tests | [`chrome/`](../spindle/chrome) |
| [Browser Linux](browser-linux.md) | The v86 and WebAssembly Linuxes that run commands in the browser | [`chrome/linux`](../spindle/chrome/linux), [`chrome/wasm-linux`](../spindle/chrome/wasm-linux) |
| [Engine crates](engine.md) | `dext-core`, `dext-transcript`, `dext-native`, `dext-provider`; provider catalog and wire formats | [`dext-engine/`](../dext-engine) |

## Reading paths

- **Using Spindle from a terminal or phone:** getting started, concepts, CLI, web UI host.
- **Building an app on Spindle:** concepts, API, clients or embedded package, tools (app tools).
- **Understanding the durability model:** concepts, architecture, store, driver.
- **Working on Spindle itself:** architecture, store, driver, tools, engine, testing.
