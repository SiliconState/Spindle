# Spindle for Browser

[Add to Chrome](https://chromewebstore.google.com/detail/spindle-for-browser-open/magnkfhplfnlffohddokjkcmbkgacpch) · [Updates](#install-a-release) · [Switch from the ZIP](#switch-from-the-zip) · [Manual install](#manual-zip-install)

Spindle for Browser is a Manifest V3 side-panel extension that runs Spindle threads inside the
browser. Each thread is a session of Spindle's embedded package ([`spindle-embed`](../spindle/embed/),
see [embedded.md](embedded.md)) stored in the extension's origin private file system (OPFS).
The threads run in a worker of an offscreen document, so they keep going while the panel is
closed. Model requests go from that worker straight to the provider with a key or sign-in kept
sealed in the extension's IndexedDB. Threads can read and act on browser tabs through page tools,
run `bash` in a Linux that runs inside the extension (see [browser-linux.md](browser-linux.md)),
and move to and from a native Spindle host, as `.spindle` files or straight to a connected host.
The extension works on its own; connecting a native Spindle host is optional and adds a second
place where a thread's commands, or the whole thread, can run.
It is tested on Chrome, Edge and Brave (Chromium 116 or later, on desktop); this page uses Chrome's
names, which Edge shares. In Edge, Brave or Opera, the panel and the messages it shows say that
browser's name where they would say Chrome (`BROWSER` in
[`page-tools.mjs`](../spindle/chrome/page-tools.mjs)). The manifest's current version is **0.1.15**
([`manifest.json`](../spindle/chrome/manifest.json)); its release files are
`spindle-browser.zip`, `spindle-browser-store.zip` and the embedded package,
`spindle-embed-0.1.15.tgz`, published by the matching `browser-v0.1.15` tag's workflow after
checking the unpacked zips (from 0.1.15 the zips carry no version in their names, so
`releases/latest/download/spindle-browser.zip` is always the newest). The standard zip
retains ChatGPT (Codex); the store edition omits its client. What a release added since
0.1.7 is marked with that release ("since 0.1.10"); [CHANGELOG.md](../CHANGELOG.md) lists
each release whole.

## Contents

- [Components and Chrome contexts](#components-and-chrome-contexts)
- [Message paths](#message-paths)
- [Threads and storage](#threads-and-storage)
- [Providers, keys and requests](#providers-keys-and-requests)
- [Page tools](#page-tools)
- [Files in and out](#files-in-and-out)
- [What a thread shows of itself](#what-a-thread-shows-of-itself): thinking, the transcript, the context gauge, the step limit, a first run
- [Stopping a turn](#stopping-a-turn)
- [Settings](#settings)
- [Moving threads to and from a native host](#moving-threads-to-and-from-a-native-host)
- [Running a thread on your Spindle host](#running-a-thread-on-your-spindle-host)
- [Permissions](#permissions)
- [Install a release](#install-a-release): [move from the ZIP](#switch-from-the-zip), [manual install](#manual-zip-install), [release files](#release-files)
- [Build and load](#build-and-load)
- [Tests](#tests)

## Components and Chrome contexts

All sources are in [`spindle/chrome/`](../spindle/chrome/). [`chrome/build.sh`](../spindle/chrome/build.sh)
also copies in the JS clients ([`embedded.mjs`](../spindle/clients/js/embedded.mjs),
[`opfs.mjs`](../spindle/clients/js/opfs.mjs), [`common.mjs`](../spindle/clients/js/common.mjs),
[`remote.mjs`](../spindle/clients/js/remote.mjs) for a connected host's `/v1`, and since 0.1.13
[`runtime.mjs`](../spindle/clients/js/runtime.mjs), which starts the package: see
[embedded.md](embedded.md#the-runtime)) and the
native UI's `store/ui/text.js` and `store/ui/theme.js`, so the panel uses the same Markdown parser
and theme switch as the native UI.

| File | Runs in | Role |
| --- | --- | --- |
| [`manifest.json`](../spindle/chrome/manifest.json) | — | MV3 manifest: side panel, module service worker, permissions, the sandboxed `preview.html`, content security policies. Requires Chrome 116 or later. |
| [`background.js`](../spindle/chrome/background.js) | Service worker | Opens the side panel from the toolbar button. Serves `preview.html` with its `Connection-Allowlist`, and a thread's PDFs for Chrome's PDF viewer (`/file/THREAD/PATH`, since 0.1.7). Does the page tools' work (only it can reach tabs). Keeps the page switches consistent with Chrome's site access. Since 0.1.14, keeps the session rule that takes the `Origin` header off Spindle's own requests to servers on this computer (see [Local model servers](#local-model-servers)). |
| [`engine.html`](../spindle/chrome/engine.html), [`engine.mjs`](../spindle/chrome/engine.mjs) | Offscreen document (one per profile, reason `WORKERS`) | Starts the engine worker and relays its page-tool calls to the service worker (a worker has no `chrome.runtime`). Since 0.1.14, also fetches and compiles the package's wasm while the worker's modules load, and hands the worker the compiled module. |
| [`engine-worker.mjs`](../spindle/chrome/engine-worker.mjs) | Dedicated worker of the offscreen document | The engine. Holds an `EmbeddedClient` over the OPFS pool, the thread index, every thread's turns and the command runners; opens the provider's sealed credential for each request. Drives threads that live on a connected host through a `RemoteClient`. Since 0.1.14, also asks providers for their own model lists and looks at the model servers on this computer, and gives what it found to the package (see [Models found live](#models-found-live)). |
| [`linux-runner.mjs`](../spindle/chrome/linux-runner.mjs), [`linux-route.mjs`](../spindle/chrome/linux-route.mjs) | Engine worker | The `app` command runner: picks a Linux for each command and talks to the Linux workers. |
| [`linux-worker.mjs`](../spindle/chrome/linux-worker.mjs), [`wasm-linux-worker.mjs`](../spindle/chrome/wasm-linux-worker.mjs) | Nested workers started by the engine | The two browser Linuxes (the wasm Linux in builds that carry it: every release since 0.1.10). See [browser-linux.md](browser-linux.md). |
| [`panel.html`](../spindle/chrome/panel.html), [`panel.mjs`](../spindle/chrome/panel.mjs), [`panel.css`](../spindle/chrome/panel.css) | Side panel (also opens in a tab) | The UI. It holds no session: it sends requests to the engine and renders the events the engine broadcasts. |
| [`boot.js`](../spindle/chrome/boot.js) | Side panel, first script | Since 0.1.14: opens the engine's document at once when none is open (as after the browser starts); with one open, has the panel's modules fetched together (`modulepreload`) rather than one round of imports after another. |
| [`steps.mjs`](../spindle/chrome/steps.mjs) | Panel, file tab | Pure functions that label tool steps in plain words with the right tense, name the page and element a browser step acted on, find failed steps that a later step redid, and pick out scratch files. |
| [`markdown.mjs`](../spindle/chrome/markdown.mjs) | Panel, file tab | Renders `text.js` Markdown blocks as DOM nodes. |
| [`view.html`](../spindle/chrome/view.html), [`view.mjs`](../spindle/chrome/view.mjs) | Extension page in a tab | Shows one workspace file in a tab of its own. |
| [`preview.html`](../spindle/chrome/preview.html), [`preview.js`](../spindle/chrome/preview.js) | Sandboxed extension page (iframe) | Renders a web page a thread made. It has its own origin and no extension APIs. Since 0.1.13 it hands a link the user clicks to its parent to open (see [Links in a preview](#links-in-a-preview)). |
| [`page.mjs`](../spindle/chrome/page.mjs) | Panel, file tab | Workspace file helpers: file type and display kind, inlining a page's workspace resources for the preview, an SVG made fit to show as a picture (since 0.1.7), safe download names, `saveFile`. |
| [`documents.mjs`](../spindle/chrome/documents.mjs) | Panel, file tab | Reads a Word, Excel or PowerPoint file from its zip parts and draws it as a static page for the preview (since 0.1.7). |
| [`page-tools.mjs`](../spindle/chrome/page-tools.mjs) | Panel, engine, service worker | Page tool definitions, the host permission patterns they need, the `pageSwitches` rule, what Before acting asks about (`confirmMode`, `sends`, `actionText`), and the browser's name (`BROWSER`). |
| [`shared.mjs`](../spindle/chrome/shared.mjs) | Panel, engine, file tab, service worker | The `BroadcastChannel` name, the extension's IndexedDB helpers, the preview choices (`previewChoice`, `keepPreviewChoice`), `accessFor`, and `startEngine`; since 0.1.13 also `keepsSecrets` (where a token or secret header may go) and `shownPicture` (a picture scaled as a model is shown it); since 0.1.14 also this computer's addresses (`THIS_COMPUTER`, `onThisComputer`) and `keepOriginRule`. |
| [`models.mjs`](../spindle/chrome/models.mjs) | Engine | Since 0.1.14: reads a provider's own model list into what the package takes (`readListing`), and looks at Ollama, LM Studio and llama.cpp on this computer (`lookAt`). |
| [`vault.mjs`](../spindle/chrome/vault.mjs) | Engine | Credentials, the host's token and sites' secret headers at rest: sealing, opening, the passphrase lock (see [Keys at rest](#keys-at-rest)). |
| [`signin.mjs`](../spindle/chrome/signin.mjs) | Panel (the tab), engine (the tokens) | Browser sign-in: which providers have one, the PKCE tab flow, the code exchange and refreshes. Also the tab of a host's one-click Connect (`connectInTab`). |
| [`host-moves.mjs`](../spindle/chrome/host-moves.mjs) | Engine | Moving a thread to the connected host and back as a recorded move that finishes or rolls back by itself after any stop (see [Running a thread on your Spindle host](#running-a-thread-on-your-spindle-host)). |
| [`zip.mjs`](../spindle/chrome/zip.mjs) | Panel | Writes an uncompressed (stored) `.zip` of a workspace. |
| [`build.sh`](../spindle/chrome/build.sh) | — | Assembles the loadable extension folder. |

```mermaid
flowchart LR
  user(["User"])
  subgraph SW["Service worker: background.js"]
    tools["Page tools"]
  end
  subgraph OFF["Offscreen document: engine.html"]
    relay["engine.mjs"]
    subgraph EW["Dedicated worker: engine-worker.mjs"]
      client["EmbeddedClient and spindle-embed wasm"]
      runner["linux-runner.mjs"]
      rc["RemoteClient: remote.mjs"]
    end
  end
  subgraph LX["Linux workers"]
    v86["linux-worker.mjs: v86 Alpine"]
    wasm["wasm-linux-worker.mjs: wasm Linux"]
  end
  panel["Side panel: panel.html"]
  view["File tab: view.html"]
  preview["Sandboxed preview.html"]
  tabs["Browser tabs"]
  opfs[("OPFS: threads, saved Linux state")]
  idb[("IndexedDB: sealed keys, index, settings")]
  provider["Provider API"]
  servers["Model servers on this computer"]
  host["Native Spindle host"]

  user --> panel
  panel <-->|"BroadcastChannel spindle-engine"| client
  view <-->|"BroadcastChannel spindle-engine"| client
  panel -->|"postMessage html"| preview
  view -->|"postMessage html"| preview
  client -->|"postMessage page_tool"| relay
  relay -->|"runtime.sendMessage"| tools
  tools -->|"scripting and debugger"| tabs
  client --> opfs
  client --> idb
  panel --> idb
  client -->|"fetch with key"| provider
  client -->|"fetch, no Origin header"| servers
  client -->|"remote runner, optional"| host
  rc -->|"/v1: threads on the host and moves, optional"| host
  client --> runner
  runner <-->|"postMessage run, files, code"| v86
  runner <-->|"postMessage run, files, code"| wasm
```

## Message paths

### Panel and engine

The panel, the file tab and the engine talk over one `BroadcastChannel` named `spindle-engine`
(`CHANNEL` in [`shared.mjs`](../spindle/chrome/shared.mjs)). Only pages of the extension's own
origin can join it.

| Direction | Message | Meaning |
| --- | --- | --- |
| page to engine | `{to: 'engine', from, id, op, args}` | A request. `from` is the sender's random id, `id` its request number. |
| engine to page | `{to, id, ok, result}` or `{to, id, ok: false, error: {kind, message}}` | The reply to one request. |
| engine to all | `{type: 'event', thread, event}` | A session event of a thread, as the embedded package emits it. |
| engine to all | `{type: 'thread', thread}`, `{type: 'removed', id}`, `{type: 'turn_end', thread, unsent}` | Thread index changes and turn ends (`unsent` is always empty: messages a turn did not read wait, held, as a `queued` message). |
| engine to all | `{type: 'queued', thread, queued}` | A message waiting for a turn's end, or held (`held` says why); its saved copy is `kv/queued:ID:NONCE`. |
| engine to all | `{type: 'approvals', approvals}` | The page actions waiting for the user's Allow or Deny (see [Before acting](#before-acting)). |
| engine to all | `{type: 'resync', thread}` | A thread on the host whose event stream opened again after a gap: panels draw it again. |
| engine to all | `{type: 'linux', state, detail, wasm}` | Browser Linux states (see [browser-linux.md](browser-linux.md#boot-resume-and-idle)). |
| engine to all | `{type: 'host' \| 'sites' \| 'relay', ...}` | Settings changes, so every open panel updates. |
| engine to all | `{type: 'vault', vault}` | The vault changed (a key saved or removed, a sign-in ended, locked or unlocked), so every open panel updates. |
| engine to all | `{type: 'found', found, catalog}` | Since 0.1.14: what was found changed (a provider's list, a local server), with the catalog now in use. |
| engine to all | `{type: 'info', info}` | Since 0.1.14: the package's info, once the engine has asked for it after its start. |
| engine to all | `{type: 'ready', broken, snapshot}` | The engine finished starting (or could not). Since 0.1.14 it carries its first snapshot (as `hello` answers), so a panel waiting for it asks nothing more. |

The panel opens the engine itself: it calls `startEngine` at once, which creates the
offscreen document unless one exists, and asks `hello` until the engine answers. Since
0.1.14 the panel's first script, `boot.js`, creates the document before any of the panel's
modules has loaded. **Restart engine** (Settings, About) closes the offscreen document, and
the panel then starts it again.

The engine's operations (`ops` in [`engine-worker.mjs`](../spindle/chrome/engine-worker.mjs)) are:

| Operation | Does |
| --- | --- |
| `hello` | Returns a snapshot: package info, catalog, thread index, running threads, Linux and host state, sites, standing instructions, relay, the page actions waiting for an answer, and the vault's state (its mode, whether it is locked, each provider's credential kind and signed-in account). Since 0.1.14 also what was found (`found`); the package info (`info`) is null until the engine has asked the package for it, shortly after its start. |
| `create` | Creates a thread (optionally with another thread's workspace, `from`) and starts its first turn. Its index and first message/files are saved together in one strict transaction before the turn starts; an unsent first message can be taken back after preparation fails, Stop or an engine restart. A refused transaction closes and removes the empty session without sending. |
| `send` | Starts a turn or steers a running one with text. A message with files sent while a turn runs waits for that turn's end ("Goes when this turn ends"): the engine saves it (`kv/queued:ID:NONCE`) before the panel is told it waits, and one message at a time may wait. It is held, saying why ("Not sent (...)"), when the thread needs the user first or the turn before did not finish. A message sent to a thread whose last turn takes neither a new message nor a reply is refused at once ("The last turn did not finish (...): retry, continue or take it back first."), and the draft stays in the box. |
| `unqueue` | Takes back the message waiting for a turn's end (Take back) and removes its saved copy. |
| `stop`, `retry`, `resume` | Stop a turn; resend a request that was cut off; continue where Spindle knows it stopped. |
| `tasks`, `taskStop` | List child tasks and stop one, including while the parent only waits for reports. |
| `storage`, `compact`, `dropAside`, `freeSealed`, `reclaimLost` | Per-thread disk use (and, since 0.1.7, the bytes no file name leads to), return free database pages, remove set-aside first attempts, remove a moved thread's sealed copy after checking its bundle, or (since 0.1.7) free those unreadable bytes. |
| `open` | A thread's status and history (optionally from a message index), from one read of its head (`status` with `history`). For a thread whose commands run in the browser it also warms the wasm Linux (when the build carries it), and v86 only if the thread ran a command there in the last 24 hours. |
| `rewindTo` | Takes the thread back to just before one of the user's messages, searching the last 8192 rewind targets, and returns that message and its attachments. Since 0.1.10 it first narrows the targets to the histories that begin as the thread's does through that message (a history only grows until a compaction starts it again), and reads every target only when that misses; the panel waits up to ten minutes for it. |
| `earlier` | The history before a compaction summary. |
| `restart` | Starts an unfinished turn over, optionally with other settings, or hands its message back. |
| `settings`, `efforts`, `rename` | Change a thread's settings; list a model's efforts; rename. |
| `export`, `bundle`, `import` | Move or copy a thread to a `.spindle` file; fetch a moved thread's file again; import one (since 0.1.7, refused over 1 GiB). |
| `files`, `turnFiles`, `read` | List the workspace; list it together with the files as the last turn found them; read one file's bytes. |
| `remove` | Deletes a thread, its OPFS files, its kept bundles, its preview choices, its waiting messages, a message that came back for it (since 0.1.7) and what the Linuxes kept of its workspace, and ends its tasks' page actions and the questions they wait on. |
| `host`, `sites`, `relay`, `standing`, `catalog` | Global settings (see [Settings](#settings)). |
| `approve` | The user's Allow or Deny for a page action waiting for it (see [Before acting](#before-acting)). |
| `hostName`, `hostConnect` | This browser's name on the host (kept for the profile); trade the code a Connect tab caught for a browser token and connect with it. |
| `hostPreflight`, `toHost`, `backPreview`, `backHere` | Run on my host and Bring back to this browser (see [Running a thread on your Spindle host](#running-a-thread-on-your-spindle-host)). |
| `saveKey`, `forget`, `signIn` | Seal a provider's API key; remove its key or sign-in; exchange a sign-in the panel caught for tokens and seal them (see [Providers, keys and requests](#providers-keys-and-requests)). |
| `unlock`, `lock`, `protect`, `unprotect`, `resetVault` | The passphrase lock: unlock, lock now, set or change the passphrase, remove it; `resetVault` is **Forgot it**, which deletes every saved secret (the host's token too, so the host disconnects) and starts a new device vault (see [Keys at rest](#keys-at-rest)). |
| `warm` | Starts or resumes the browser Linux ahead of a command. |
| `lookForModels` | Since 0.1.14: looks at the model servers on this computer (`local`: all, or some ids; at most every 30 seconds unless `force`) and asks providers for their own lists (`providers`: `'stale'` for each one with a credential not asked in a day, or ids), and answers what was found and the catalog; with `wait: false` it answers at once with what is known. See [Models found live](#models-found-live). |
| `spend` | A thread's spending limit and what it has spent; since 0.1.15 also its `context`, how full the history is (see [The context gauge](#the-context-gauge)). |
| `compactHistory` | Since 0.1.15: compacts a thread's history now, between its turns, as a turn's own compaction does. It runs as a turn does (the thread shows as working, Stop stops it); a thread with too little to fold, or one stopped part way, is told so and left as it was. (`compact` is another thing: a thread's storage made smaller.) |
| `transcript` | Since 0.1.15: the thread whole, as Markdown (`{text, name}`): what was asked, thought, said, run and read, what its compactions folded away included. |
| `backupPlan`, `backupThread`, `backupSettings`, `restoreThread`, `restoreSettings` | Since 0.1.15: a backup of everything and its restore (see [A backup of everything](#a-backup-of-everything)). |
| `carryOn` | Since 0.1.15: the user's choice that a thread cut off when the browser or the engine stopped goes on by itself (see [Going on after a restart](#going-on-after-a-restart)). |
| `resend` | The user's choice whether a cut-off request goes again by itself, kept before it is answered. |
| `earlierOpen`, `earlierFree` | An earlier version of a thread brought back as a thread of its own, and one let go once the thread has gone on past it. |
| `signInStart`, `signInDeclined` | What a sign-in starts with (for Sign in with ChatGPT, this browser's installation ID and the registration it signs in again with: no secret), and a sign-in the user declined on OpenAI's page. |
| `prepareLinux` | Makes v86's saved state now if there is none (after an install or update, when the background asks), so the first command that needs it does not wait for its boot. |
| `ping` | Answers that the engine runs (the file tab waits for it). |

For a thread that lives on the connected host, the thread operations go to the host's `/v1`
instead, and those only a thread here can do (`export`, `bundle`, `compact`, `dropAside`,
`freeSealed`, and `create` with its files) are refused until it is brought back.

Thread ids are 16 hex digits; the engine rejects any other. Short operations on one thread run
one after another (`operate` keeps a queue per thread); `stop` and `taskStop` skip that queue.
Operations without a thread share one queue, except `signIn`, `approve`, `hostConnect` and
`hello` (with `ping`), which each have their own, so a slow token endpoint, a waiting approval
or a slow host holds up nothing else, and a panel's `hello` never waits behind a host connect
or an unlock. Since 0.1.14, `lookForModels` has two of its own: one for a look at some
servers (before a message is sent to one), which waits behind no provider's list, and one
for the rest. Changing the catalog is refused while any operation is pending
or any thread is running.

### Page tool calls

A page tool call goes from the engine worker to the offscreen document with `postMessage`
(`page_tool`), then to the service worker with `chrome.runtime.sendMessage`. The service worker
accepts tool calls only from `engine.html` of its own extension and from no tab. Answers come
back the same way (`page_tool_answer`). A turn that ends or is stopped sends `page_tool_cancel`
for its outstanding calls; since 0.1.7, only for its own: a task's call is cancelled when the
package settles it without an answer (`call.signal`), and every call of a thread when the
thread is deleted, brought back from the host or its host changes (see
[Stopping a turn](#stopping-a-turn)). Since 0.1.7, an action the user allowed under
[Before acting](#before-acting) also carries what the question showed (`allowed`), which the
service worker checks before acting. The panel sends `{type: 'pages'}` to the service worker
when the page switches change, and the service worker then detaches the debugger from every
tab if page actions are off.

### Linux workers

The engine's command runner talks to the two Linux workers with `postMessage` messages (`run`,
`files`, `stop`, `code_reply`, `relay`, `forget`, `start`; and back `ran`, `status`, `need`,
`code`). [browser-linux.md](browser-linux.md) describes them.

## Threads and storage

### Sessions in OPFS

The engine creates its client with `storage: 'opfs'` and a pool opened by `openOpfsPool`
([`opfs.mjs`](../spindle/clients/js/opfs.mjs)): a set of OPFS files opened up front with
synchronous access handles, because SQLite needs synchronous file calls. A pool belongs to one
worker at a time, and each session takes the Web Lock `spindle:<dir>` before it touches its
files. Thread `ID` lives in the session directory `/threads/ID`. Since 0.1.7, each file slot's
header carries a check beside its name, and every rename writes a record first, so a header
cut short by a crash is never read as a wrong name; a slot whose header is found damaged
otherwise is kept apart (`lost`), never read or reused, until Settings, Storage frees it (see
[Storage controls](#storage-controls)).

A session is open only while something uses it, or was a moment ago. `within` counts
users of a thread; `rest` marks its store resting (`restSession`) a quarter of a second
after the last use, so a browser that quits with the session open leaves it as a clean
close does (its next open checks no page again; see [store.md](store.md#the-open-record-and-crash-counting)),
and closes the session, releasing its in-memory state, once it has been idle 30 seconds:
going back to a thread meanwhile finds it open, its store not opened and checked again. At
most four idle sessions stay open (`IDLE_OPEN`): another coming to rest closes the one idle
longest at once. A background task that ends by itself rests its thread the same way. (Before stores rested,
sessions closed after two idle seconds: one open when the browser quit cost its next open
a check of every page.) The pool starts with 96 slots and schedules 64 more
when fewer than 32 remain; before operations, `headroom` adds 96 when fewer than
48 are free. Opening and growth serialize, and closing during growth releases its
new handles. A synchronous allocation can still fail before growth finishes. After idle sessions close, a
30-second rest allows an engine instance grown past 64 MiB to renew: the client closes,
a fresh copy of the wasm glue instantiates the already compiled module, and the old
glue drops its references so that memory can return to the browser. No turn, task,
open session or request may be using it. OPFS sessions, vault, Linux workers, sites,
catalog and connected runner carry over. Since 0.1.13 the engine starts and renews
through the package's own runtime (`createRuntime` and its `drop()`, the same code a
Node app uses; see [embedded.md](embedded.md#the-runtime)). Sources:
[`engine-worker.mjs`](../spindle/chrome/engine-worker.mjs),
[`runtime.mjs`](../spindle/clients/js/runtime.mjs) and
[`glue-drop.js`](../spindle/embed/glue-drop.js).

### IndexedDB

[`shared.mjs`](../spindle/chrome/shared.mjs) opens the IndexedDB database `spindle` with four
object stores:

| Store | Key | Holds |
| --- | --- | --- |
| `keys` | provider id, `:host`, or `:site:NAME` | A provider credential, the host's token, or a site's secret headers, sealed by the vault (see [Keys at rest](#keys-at-rest)); the host and site records are separate from provider entries. |
| `threads` | thread id | The thread index: title, provider, model, effort, runner, network, tasks, creation/update times, state, note, summaries and last v86 use; for a thread on the host, `home` (its address and session), a move under way (`moving`) and why the host cannot be reached now (`away`). |
| `bundles` | thread id, `prior:ID:TIME:UUID`, or `host-move:ID` | The `.spindle` file a moved thread went into; a temporary whole-checked backup while a first turn is reset, removed once reset or restoration finishes; the bytes a move to or from the host holds until it ends. |
| `kv` | name | `catalog`, `host`, `host-name`, `sites`, `site-secrets` (each site's secret header names), `relay`, `standing`, `pages`, `vault` (the vault key, or its wrapped form), `reset:ID` markers, `preview:ID:PATH` (what the user let one version of a page do in its preview: run its scripts, reach the web), `queued:ID:NONCE` (a message waiting for a turn's end, or held: its text and files, kept until a turn has taken it or the user takes it back), `came-back:ID` (since 0.1.7: a message that came back for a thread that was not open, its text and files, until that thread is opened; `came-back:start` for the start page), moves to or from the host (`host-move:ID`), and for threads on the host their turn commands and Stops saved until the host confirms them (`host-command:ID`, `host-stop:ID`) and page tool answers (`host-tool:...`); since 0.1.14, `found` (each provider's own list with when it was asked and why it was not had, and each local server as last seen, so a stopped server's models stay listed). |

A thread's `state` is one of `idle`, `running`, `stopped`, `failed`, `interrupted` or `moved`.
A moved thread stays moved even if a turn ends after the move.

### Engine start and recovery

When the engine worker starts, it loads the wasm module (since 0.1.14 the one the engine's
document compiled while the worker's modules loaded; the worker compiles it itself when none
comes), creates the client from the saved catalog (or the built-ins if that catalog is
refused), gives it what was found (since 0.1.14), reconnects a saved host in the background,
loads the site grants and relay, seals any key an earlier build kept as text, and then repairs
what an earlier stop left behind:

- a `reset:ID` marker restores an interrupted first-turn reset from its checked bundle.
  A completed reset keeps the previous thread as an earlier version, not disposable
  scratch; a backup without an index record is recovered as one. Stale move bundles
  whose source never sealed may be removed;
- a thread the index still calls `running` becomes `interrupted` ("Chrome stopped while it ran"),
  unless it lives on the host, where it may still run (the host says how it stands once it
  answers);
- a thread whose store lock file starts with `spindle-moved: ` is marked `moved` (a move sealed
  before the index was updated);
- a live store under `/threads` that no index entry names is listed again as a
  recovered thread, never deleted; incomplete directories remain for diagnosis;
- a message that waited for a turn's end, or was held, comes back held ("Not sent (...)")
  with Take back, unless the turn that took it had already committed it (then it is not
  offered again); one whose thread is gone is removed;
- a message that came back for a thread that is gone (`came-back:ID`) is removed (since
  0.1.7);
- moves to or from the host go on from the step they recorded; those that need the host wait
  for it.

### Before each turn

`freshen` brings a thread up to date before `send` and `restart` turns. If it cannot, the turn
goes on unchanged:

- the browser Linux guide in the thread's instructions is replaced with the current wording;
- a style line comes before the standing instructions (which win over it): pages the thread
  makes follow the system's light or dark theme and offer a System/Light/Dark switch, and
  nothing it writes uses em dashes. New and imported threads get it at once;
- the user's standing instructions are placed between `[The user's standing instructions]`
  and `[End of the user's standing instructions]`;
- if the thread offers page tools, it gets the current page tool definitions;
- threads made by older builds switch from `digest` to `model` compaction, so a summary the
  thread's own model writes replaces the shorter digest.

### Going on after a restart

Since 0.1.15. A thread that was running when the browser or the engine stopped shows as
interrupted, with every committed step kept, and waits for **Continue**. **Go on after a
restart** (Settings, Your instructions; off until turned on, `kv/carry-on`) has it go on by
itself when the engine next starts:

- What it did stays. The request that was cut off, whose outcome is unknown (it may have
  been billed), goes again only where **Send a cut-off request again** is on; otherwise the
  thread waits for Retry, as it does without this setting.
- Threads cut off together go on side by side.
- A thread that went on by itself three times within the hour and is cut off again waits
  for the user, and so does every thread while the keys are locked.
- Turning it on asks Chrome for the optional `alarms` permission. With it, the service
  worker looks every minute, while a thread runs, whether the engine's document is gone,
  and opens it again; the alarm is made only while a thread runs and cleared when none
  does. Without that leave a cut-off thread still goes on when the browser starts or the
  panel opens.

## Providers, keys and requests

**Catalog.** Providers come from the embedded package's built-in catalog, or from a
`providers.json` the user imports (Settings, Providers, Provider list). The engine checks an
imported catalog by constructing a package instance with it before anything changes, and stores
it under `kv/catalog`. If a saved catalog is later refused, the engine falls back to the
built-ins and reports why.

**Keys.** The panel hands a key to the engine (`saveKey`), which seals it into the `keys` store
under the provider id; only the engine reads or writes credentials
([`vault.mjs`](../spindle/chrome/vault.mjs)). The panel learns only which providers have one, of
which kind, and for a sign-in its account and whether it ended; never a key or token. For
every fresh model request the package asks the engine's `credentials` callback, which opens
the provider's record (refreshing a sign-in first when it is about to
expire). The embedded client fills the key into the header templates (`auth`) the package derives
from the catalog; the package never sees it. A provider marked `requires_api_key: false` needs
none, and a missing or locked credential refuses the request before anything is reserved or sent.
Each credential records the origin it was saved for (a sign-in also its token endpoint's): if a
provider list imported later points that provider elsewhere, the request is refused with a
message to save the key or sign in again, and nothing goes to the new address (a credential
saved before origins were recorded is bound to the origin in use the first time it is used).
Credentials are not part of any session, so an exported `.spindle` file carries none;
`extension_real.mjs` checks that no bundle contains the key.

**Browser sign-in.** Supported flows use authorization code + PKCE and a plain
loopback redirect (`generic`, or `chatgpt-plan` with a secure issuer). The current
built-in **ChatGPT** entry uses OpenAI's Sign in with ChatGPT; **ChatGPT (Codex)**
is the legacy Codex-client route, included in source/GitHub builds but omitted in
the store edition ([`signin.mjs`](../spindle/chrome/signin.mjs)).

```mermaid
sequenceDiagram
    participant P as Panel
    participant T as Sign-in tab
    participant A as Provider sign-in
    participant E as Engine worker
    P->>P: ask Chrome for the API, token and redirect origins
    P->>T: open authorize URL with PKCE challenge and state
    T->>A: user signs in
    A-->>T: redirect to the loopback callback with code and state
    T-->>P: tabs.onUpdated reports the callback URL
    P->>T: close the tab
    P->>E: signIn with code, verifier, redirect
    E->>A: exchange code at the token endpoint
    A-->>E: access, refresh and id tokens
    E->>E: seal the sign-in in the vault
```

1. In the click, the panel asks Chrome for the provider's API origin, its token endpoint's
   origin and the redirect's loopback origin. The last lets Chrome report the redirect's address
   to the extension; nothing needs to listen there. While the keys are locked, sign-in is
   refused before anything starts (a code is good for one exchange, and its tokens could not
   be kept).
2. It opens a blank tab, starts watching it, and only then sends it to the provider's
   authorize URL with a fresh PKCE challenge (S256) and `state`, so a provider that redirects
   at once cannot get there before the watch. Provider `authorize_params` supply extra
   options without overriding the request's state, client or PKCE fields. Only the legacy
   Codex route supplies `codex_cli_simplified_flow`, `id_token_add_organizations` and
   `originator=spindle`.
3. When that tab navigates to the registered redirect, the panel checks `state`, takes the
   `code` and closes the tab. A closed tab, an `error` answer or ten minutes without one ends
   the attempt.
4. The engine exchanges the code with the verifier at the token endpoint and seals the result
   (`kind: "signin"`: access token, refresh token, expiry, and the account's e-mail from the ID
   token for the panel to show). The panel never holds a token.
5. Before each request, a sign-in with five minutes or less left is refreshed first (the
   refresh token may rotate; both are sealed again). Refreshes run one at a time per provider,
   outside the vault's queue. Before returning, a refresh reopens the current record:
   sign-out or reset returns no credential; replacement returns the replacement;
   a locked vault refuses. The superseded token is neither saved nor handed to the
   waiting request, even when the refresh returned no update or failed. A save after
   sign-out is a replacement even when its values are identical. While the token is
   still good, a token endpoint that is down or
   rate-limited fails nothing: the request uses the token it has. When the endpoint refuses
   the refresh token (HTTP 400, 401 or 403), or the token expires with none, the sign-in is
   marked ended: the request fails with a message to sign in again, the row says **sign-in
   ended**, and nothing more is sent until the user signs in again.

The legacy ChatGPT Codex backend also needs the account the token belongs to (`chatgpt-account-id`). The
package marks that header's place with a second slot, `{account}`, and names the token claim it
comes from (`claims` in the `authorize` work); the client reads the claim from the token itself.
Signing in again replaces the record; **Sign out of NAME** removes it. Anthropic's built-in entry takes an
API key here; its subscription sign-in is not offered.

### Sign in with ChatGPT

`chatgpt-plan` uses OpenAI's `/v1/responses` with a bearer token, not Codex headers.
The first sign-in registers an issued client through `dynamic_agent_client`, with
`agent_name_hint`, `resource`, a nonce and this profile's random installation UUID
(`ext_agent_host_id`). The callback must name the issued client. The engine checks
an RS256 ID token against discovery/JWKS on the issuer's origin, issuer, audience,
expiry, nonce and account subject, and requires `chatgpt.tokens.use.direct`.

The registration (client ID, subject, account e-mail) stays in `kv/signin-registrations`
after sign-out, and `kv/agent-host` keeps the installation UUID. These are readable
metadata, not tokens. Signing in again uses that client and account; **Use another
ChatGPT account**, offered while signed out, registers anew. A declined plan scope
asks for consent next time; an `invalid_grant` keeps the issued client for retry.

Refresh uses the issued client and resource without a scope override. Sign-out tries
to revoke the refresh token through discovery's same-origin revocation endpoint;
when confirmation fails, the panel says so and still forgets the local token. A
session whose verified exchange is rejected is also offered for revocation. Resetting
locked keys cannot revoke tokens it cannot read. Only a scripted issuer has been
exercised here: live OpenAI sign-in and the account's model list need an interactive
account check. The built-in model list is not evidence of plan eligibility.

The first successful plan sign-in explains that requests use the ChatGPT plan.
**Manage usage** links to `https://chatgpt.com/settings/usage`. A plan usage limit
stops rather than retrying. Plan tools are sent under the `spindle` namespace;
requests carry no `max_output_tokens` or separate system items. A checkpoint using
this route has contract tag 4 and cannot be read by builds predating the route.

### Keys at rest

Every secret in the `keys` store, including the host token under `:host` and sites'
secret headers under `:site:NAME`, is sealed
with AES-GCM (256-bit, a fresh 96-bit IV per write), with its record id as additional
authenticated data, so a record cannot be moved to another provider or into the host
slot. The host's URL remains readable in `kv/host`, and a site's address and header names
in `kv/sites` and `kv/site-secrets`, but their secrets do not. The
vault key that seals them is one of two kinds:

| Mode | Vault key | Protects against | Unlock |
| --- | --- | --- | --- |
| Device (default) | A non-extractable WebCrypto key stored in the extension's IndexedDB | Credentials appearing as text in profile files, backups or scans for key patterns | None |
| Passphrase | The vault key wrapped with AES-KW under a key derived from the passphrase (PBKDF2-SHA-256, 600,000 rounds, random salt) | A copy of the whole Chrome profile: without the passphrase it holds nothing usable | Once per engine start (Settings, Providers, Passphrase); the key then lives only in the engine's memory |

In device mode the vault key sits in the same profile as the records, so whoever copies the whole
profile copies both; the passphrase closes that gap for what is written from then on. A
passphrase needs at least 8 characters (normalized to Unicode NFC) and is typed twice when set
or changed. Setting, changing or removing it re-seals every record under a fresh vault key in
the same IndexedDB transaction that replaces the vault key, so an interruption leaves the old
vault or the new one, never a mix, and neither the device key nor an earlier passphrase opens
what is kept from then on. Locked, a send asks for the passphrase and nothing reaches the
provider; a wrong passphrase is refused by the key unwrap itself. A forgotten passphrase cannot
be recovered: **Forgot it** (after a confirmation that says so) deletes every saved key and
sign-in, the host's token (so the host disconnects) and sites' secret headers, and starts a
new device vault, leaving threads as they are. Opening a record costs one AES-GCM decryption,
so requests are no slower; the vault's state for the panel is read without waiting behind a
token refresh, and every vault change is announced to every open panel.

Chrome may keep earlier copies of records in its storage files until it compacts them: keys
saved by builds that kept them as text, and records sealed under the device key before a
passphrase was set. Replace such a key at its provider if that matters.

**Where requests go.** The engine worker sends model requests with `fetch`, directly to the
provider's endpoint from the catalog. No server or relay is involved. Chrome allows that only
for origins the extension holds a host permission for. Saving a key asks Chrome for the
provider's origin (`accessFor`: the origin of the catalog's `base_url`), and sending a message
asks again if access is missing. When Chrome refuses a request, the engine's `reach` wrapper
names the origin and explains how to allow it.

A native Spindle host connected under Settings, Your Spindle host is the remote command
runner for threads here (`remoteRunner` in
[`embedded.mjs`](../spindle/clients/js/embedded.mjs)) and, when connected with a browser
token, can also take whole threads (see
[Running a thread on your Spindle host](#running-a-thread-on-your-spindle-host)). **Connect**
gets that browser token through the host's own page. A token pasted instead comes from
`spindle --dir HOST token new NAME --browser`, or, for commands only,
`spindle --dir HOST token new NAME --runner`: a runner token reaches `/v1`, `/v1/runner`,
`/v1/run` and the starting token's run status and stop, but no session or transcript, and
cannot move threads or run their model turns.
The token is sealed, locked, re-sealed and reset with the provider credentials;
older plaintext host tokens are migrated into the vault at engine start. Model
requests of threads in the browser never go through this host. See [host.md](host.md).

### Secret headers for sites

A site listed under Settings, Sites scripts may call can carry one secret header, such as
an API token as `Authorization: Bearer ...` or a key header such as `X-Api-Key`. Settings
takes a header name (`Authorization` when left empty) and its value. The engine
(`changeSites` in [`engine-worker.mjs`](../spindle/chrome/engine-worker.mjs)) checks it
before keeping anything:

- the name must be one a request can carry; names the browser or Spindle set themselves
  (`Host`, `Cookie`, `Origin`, `Referer`, `Proxy-*`, `Sec-*` and the like) are refused;
- the value is printable ASCII (spaces and tabs allowed), at most 8 KiB, and its secret part
  (after an auth scheme such as `Bearer`) has at least 8 characters, so it can be found in what comes back;
- the address must be `https://`, or one of this computer's own (`localhost`,
  `*.localhost`, `127.0.0.1` and, since 0.1.13, the rest of `127.0.0.0/8`, `[::1]`;
  `keepsSecrets` in [`shared.mjs`](../spindle/chrome/shared.mjs));
- the keys must be unlocked: the header is sealed in the vault with the provider keys
  (`keys/:site:NAME`), and only its name is kept in `kv/site-secrets`.

Adding a listed address again updates it (with a new header, or keeping the one it has);
removing the site removes its header. The package only learns the header's name: the
site's grant names it as one the app adds (`{"app": true}`), and the embedded client asks
the engine for the value (`grantHeaders`) as each request a script makes under that grant
goes out, only for the address it was saved for. A script may not set that header itself,
its value is never journaled, and an echo of it in what comes back (headers, body or
errors; as is, JSON-escaped, percent-encoded or in base64) is replaced with `[redacted]`
before the script or the thread sees it. While the keys are locked such requests are
refused; after **Forgot it** the site shows its header as gone and refuses requests until it
is added again with one.

The header keeps the token from scripts, not its use: any script of a thread can make the
requests that site's address and access allow with it, and pass on what comes back. List
the narrowest address, choose **Read it** where reading is enough, and use a token with the
least scope. Redaction finds the forms a server commonly echoes a token in, not every
transformation of it.

**With the thread's network on** (since 0.1.15), `spindle http` reaches the other public
sites too, as the Linux's `curl` does, as a plain request: no cookies, no secret header, up
to 640 KiB back, never this computer or its local network unless listed. A listed site
keeps the access it was given. Chrome sends the request straight from the engine, with
none of the emulated network between, so a Python script that fetches with `spindle.http`
instead of `urllib` or `requests` runs in the wasm Linux, at the machine's own speed. With
the network off, anything outside a listed prefix (or a method it does not allow) is
refused, naming what is allowed.

### Models found live

Since 0.1.14. A catalog names the models of its day, while providers add models by the
week. The engine asks each provider that has a saved key or sign-in for its own model list
(the package's `listModels`: a `GET` of `/v1/models` beside its requests, Anthropic's with
`?limit=1000`, the Codex backend's `/models`), with that credential and nothing else: when
a key is saved or a sign-in completes, when a panel opens and that list is a day old (an
hour after one that failed), and on **Ask now** (Settings, Providers). None is asked while
the keys are locked, nor with a sign-in that has ended.
[`models.mjs`](../spindle/chrome/models.mjs) reads the answer (`readListing`): a `data`
list newest first (by `created`), the `models` list of ChatGPT's form (by `slug`, in the
account's order), or a bare list; a dated copy counts as the model the catalog names
without the date; on OpenAI's own API, models a thread cannot use over Chat Completions
(those that do not chat, those only its Responses API serves, other dated snapshots) are
left out; at most 200, always with the models the catalog names. The engine keeps each list
in `kv/found` and gives them to the package (`setFound`), which adds them over the catalog
as given (see [embedded.md](embedded.md#models-found-live)):

- a model the catalog does not list is added where the list puts it, and **follows** the
  catalog's model before it in its family (`gpt-#-sol`, `claude-opus-#`, `glm-#`: the name
  with its version numbers apart). It is asked for exactly as that model is, whichever the
  provider (which API, how reasoning is asked for), with its efforts, limits and
  capabilities and what the list says on top, but no price: its cost is not counted, and a
  thread with a spend limit refuses it, until a catalog states one. A model name typed in
  the model page follows the same way. [MODELS.md](MODELS.md) is how a model is added for
  good;
- a model the catalog lists keeps its settings;
- a default model the list lacks (a plan without it) gives way to the first it lists;
- a provider that gives no list keeps its built-in models, and a list goes with the key or
  sign-in it was asked with.

Settings, Providers says when the lists were asked, and which provider gave none and why.

### Local model servers

Since 0.1.14. **Look for local models** (Settings, Providers, Local) asks Chrome once for
this computer's own addresses (`http://127.0.0.1/*` and `http://localhost/*`, any port),
then looks at Ollama (127.0.0.1:11434), LM Studio (127.0.0.1:1234) and llama.cpp's
llama-server (127.0.0.1:8080, the catalog's `local` provider), and at any provider of an
imported provider list on this computer that takes no key (at most 16 servers). A look
asks each server a few questions, each given up after 3 seconds (`lookAt` in
[`models.mjs`](../spindle/chrome/models.mjs)):

| Server | Asks | Learns |
| --- | --- | --- |
| Ollama | `/api/tags`, `/api/show` for each model (once per model digest), `/api/ps` | Its models; for each, whether it calls tools, takes pictures and thinks, and the context it was trained for; the context of those loaded now. |
| LM Studio | `/api/v0/models` (an older one: `/v1/models`) | Its models, their kind, the context each is loaded with, and whether each calls tools. |
| llama.cpp and other OpenAI-compatible servers | `/v1/models`, and llama.cpp's `/props` | Its models and the context the server runs with. |

A server found with models becomes a provider that takes no key and costs nothing (the
package's `setFound` `local`), listed apart under Local. With no key or sign-in set up, new
threads use the first such server, unless the provider list names a provider of its own
that takes no key. An embedding model is not offered, nor an Ollama model that cannot call
tools (Ollama refuses a request carrying tools for it, and every Spindle request carries
them); the server's row says so. A model given less than 16K tokens of context is warned of
on its row and when a message is sent to it (Ollama may give a model 4K unless Context
length is raised in its settings, or `OLLAMA_CONTEXT_LENGTH` set). A model Ollama runs in
its cloud is said to.

Spindle looks again by itself when a panel opens (at most every 30 seconds), when the model
page opens, and before a message goes to a server: that look begins as the message is
written, and Send takes its answer (one look per message). A server that is not running is
said so, with how to start it, and nothing is sent; so is one that refuses Spindle, with
what to set. Its models stay listed for when it is back.

**The Origin rule.** Ollama refuses a request from a browser extension's origin (HTTP 403)
unless `OLLAMA_ORIGINS` names it. While Chrome lets Spindle reach this computer, a
`declarativeNetRequest` session rule (`ORIGIN_RULE`, id 7101, in
[`shared.mjs`](../spindle/chrome/shared.mjs)) removes the `Origin` header from the requests
to `127.0.0.1` and `localhost` that Spindle itself makes (`initiatorDomains`: the
extension's id; resource types `xmlhttprequest` and `other`), so nothing needs setting in
Ollama, while a web page's requests to the same server keep theirs. The rule lasts the
browser's session: the service worker sets it at browser start, at install or reload, and
when Chrome's site access changes, and a panel checks it once before it first asks a
server; nothing is written while it is as it should be. Where the rule is not at work, the
row says Ollama refused Spindle and to set `OLLAMA_ORIGINS=chrome-extension://*`.

Since 0.1.15:

- **A server that asks for a key** (llama-server started with `--api-key` or
  `--api-key-file`, LM Studio with Require Authentication on, a proxy in front of Ollama)
  says so on its row, which opens a field for it. Spindle looks at the server with the key
  at once and says whether it takes it. The key is sealed like any other, goes only to that
  server at the address it was saved for, and is changed or removed on the row; without the
  right one nothing is sent, and Send opens that field.
- **A model taken off the server, or swapped for another,** is not sent to under its old
  name (llama-server would answer as whatever it runs now): Send, Retry and Continue open
  the model page on what the server has, and new threads start on that.
- **One address is one entry.** An imported `providers.json` that names a provider of its
  own at llama.cpp's address, or one with a key at any of the three, takes that server's
  place in the lists, and a thread on the one before is shown the way over.
- **Efforts.** llama.cpp says which efforts its model takes (from the model's chat
  template), and those are the ones asked for; for one it refuses, the nearest it takes,
  which the model page names. Where a server says nothing of them, at most high is asked
  for, unless the `providers.json` states the model's `effort_levels`.
- **A small window.** A model's window is the context it runs with while loaded, else what
  it last ran with, else what it was trained for, at most 32K. A reply takes at most half of
  it, and the history is compacted to fit the rest; Spindle warns of a model given too
  little context to work in.

## Page tools

Page tools let a thread see and use the user's tabs. The engine registers every tool in
`PAGE_TOOLS` ([`page-tools.mjs`](../spindle/chrome/page-tools.mjs)) as an app tool with a 30 s
timeout (an action [Before acting](#before-acting) may ask about gets 700 s, 100 s plus the ten
minutes it may wait for the user's answer, so the engine always answers before the package
gives up), and the service worker does the work. Two switches, kept with the
Before acting mode as `kv/pages` = `{reading, acting, confirm}`, gate them, together with
Chrome's host access to `https://*/*` and `http://*/*` (`PAGE_ACCESS`):

- **Read pages** (page reading) is on only when the user turned it on and Chrome grants site
  access.
- **Act on pages** (page actions) is on only when the user turned it on and page reading is on
  as well. Turning it on turns reading on too; turning reading off turns actions off.

Turning either switch on asks Chrome for site access. Site access granted for something else
(for example a thread's network) turns no switch on. If the user takes site access back, in
Spindle or in Chrome's settings, both switches go off and the service worker detaches from
every tab; the Before acting mode is kept. Settings, Pages draws the switches again when
Chrome's site access changes elsewhere, and writes a change over the saved record as it is
then. A new install starts with both switches off.

| Tool | Needs | Does |
| --- | --- | --- |
| `list_tabs` | reading | Lists tabs (id, title, address) and marks the one the user is looking at. |
| `read_page` | reading (`scroll` also needs actions) | Visible page text (default 20,000, max 100,000 characters); `find` returns matching lines with neighbours. Reads over 32,000 characters keep full text under `.pages/` in the workspace. `scroll` 1–30 collects new lines as it scrolls. Spindle's own file tabs read as their workspace text; since 0.1.10, with actions on, as the page shows, its scripts run, with what its console said since it loaded (errors, warnings, uncaught errors; the last 20). |
| `page_elements` | reading | An indented outline with refs such as `kqm12`; `find` filters matching parts with neighbours. Since 0.1.13 it also lists, as `clickable`, a part that only the page's script makes clickable (see Clickable parts below). |
| `page_html` | reading | The page's or one part's HTML, without `<script>` unless asked and without password values (default 50,000 characters, at most 200,000). |
| `screenshot` | reading, plus the `<all_urls>` grant (visible tab) or actions (any tab) | A JPEG of a tab saved to `screenshots/` in the workspace. Since 0.1.10, with actions on: `full_page` (the whole page), `width` (laid out 200-4000 pixels wide) and Spindle's own file tabs (the page alone). Since 0.1.13 a model that takes images sees the picture with the result (see Screenshots below). |
| `navigate` | actions (reading for `/workspace/NAME`) | Go to an http(s) address, back, forward or reload, in a tab or a new tab; or open a workspace file in a tab for the user. |
| `click`, `type`, `press` | actions | Input through Chrome's debugger, so pages receive it as real input. Since 0.1.13, `click` with `hover` only moves the pointer onto the part (a menu, or controls a page shows under the pointer): nothing is clicked and no page load is waited for. |
| `select`, `scroll` | actions | Choose `<select>` options, or scroll a part into view or the page, from Spindle's script in the page. |
| `wait_for` | actions | Wait for text or a CSS selector to appear or disappear (default 10 s, at most 25 s). |
| `dialog` | actions | Accept or dismiss an alert, confirm or prompt dialog. |
| `close_tab` | actions | Close a tab showing a web page. |
| `network` | actions | Record a tab's requests (`start`), list them (`read`, at most 500 kept), read a response body by id (since 0.1.10 also `body: "last"`: the last finished request `filter` matches), and `stop`. The page's own requests carry the user's sign-in; the browser Linux's never do. |

How the tools run ([`background.js`](../spindle/chrome/background.js)):

- **Reading** runs a function in the tab's top frame with `chrome.scripting.executeScript`, in
  Spindle's isolated world (`inPage`). Refs live in that world and carry a random mark for each
  page, so a ref from one page never names an element of another. Only `http:` and `https:` tabs
  are reachable.
- **Acting** attaches `chrome.debugger` (protocol 1.3) to the tab on demand and detaches after
  20 s without use (or when network recording stops). While a JavaScript dialog Spindle saw
  there is open, it stays attached (up to 11 minutes), so an answer the user is asked about
  can still be given. Chrome shows its debugging bar while
  attached. If the user closes that bar, Spindle does not act on that tab again (no input,
  choosing, scrolling, moving or closing it) until the user turns page actions off and on;
  opening a new tab is not an action on that tab. The veto is kept in Chrome's session
  storage, one key per tab, so a service worker that rests does not forget it, and closing
  the bar, which ends every attachment at once, vetoes each of those tabs. Closing a tab
  drops its veto.
- **Tabs a thread opens** (`navigate` with a new tab, and tabs a page opens on its click, key
  or choice) close when it is done with them. Since 0.1.15 that is every cycle: open, read,
  close. The next step's start closes the tabs a step opened once one of the thread's steps
  works on other pages without using them (a step spent in bash or files, only thinking, or
  on page calls that failed closes none; a task's tabs go by that task's steps; a call that
  names a closed tab later is told it was closed so, and where it was), and any left close
  once the turn is done and the thread rests. They stay after a stopped or failed turn
  (Continue or Retry may still need them) and while a message sent meanwhile goes on from it
  or waits unread. A tab opened with `keep_open` (a page the user asked to have open), one
  the user pinned and a browser window's last tab stay too; a file of the workspace opened
  in a tab for the user stays; a tab whose address Chrome does not show Spindle is never
  taken for one of its own. Deleting the thread closes all of its tabs.
- **One action at a time per tab.** `click`, `type`, `select`, `press`, `scroll` and in-place
  `navigate` on one tab run one after another, so two threads never interleave focus and input
  on the same page. `dialog` is not queued: answering a dialog is what lets a waiting action on.
- **Clickable parts** (since 0.1.13). Besides links, buttons, fields and parts with a role,
  an `onclick` or a tab stop, `page_elements` lists as `clickable` an element where a
  pointer cursor starts (its parent shows none). That finds the controls of pages whose
  script listens at the document's root, as React and Vue apps do, including a row or card
  that holds buttons of its own. A field's `<label>` is not listed (the field is), nor an
  element as large as the window (`pointerStarts` in `inPage`).
- **Quoted values.** A number a model wrote in quotes (`"tab": "2054624637"`) is read as
  the number where the tool's schema says number, and since 0.1.13 a quoted `"true"` or
  `"false"` as the boolean (`typedInput` in
  [`page-tools.mjs`](../spindle/chrome/page-tools.mjs)). Since 0.1.13 `type` presses Enter
  only for `submit: true` and `dialog` accepts only for `accept: true`, exactly what
  Before acting asks about; any other value types without Enter, or dismisses.
- **Covered targets.** `click` and `type` aim at the target's center; if another element lies
  over that point (other than a `<label>` of the target), nothing is clicked or typed and the
  tool says what covers it.
- **Dialogs.** A tab where Spindle's debugger saw a JavaScript dialog open refuses reading and
  acting tools until `dialog` answers it, and actions report a dialog when one opens.
- **Deadlines.** Each call into a page or the debugger has 20 s, a whole tool 28 s in the
  service worker, and the engine waits 35 s before it cancels the call. Stopping the turn (or,
  since 0.1.7, the task) that made a call, a deadline passing, or page actions being turned
  off cancel the remaining steps of a call. A
  request already handed to Chrome cannot be undone.
- **Cut-off actions.** A tool that fails once it has begun acting (its input reached the page,
  or Chrome was told to open, move or close a tab), or whose answer from Chrome is lost,
  answers `unknown` rather than failed: the model checks the page before repeating it, and a
  script makes no further calls. A tool declared `rerun: 'safe'` just fails.
- **Reruns.** Reading tools, `screenshot` and `wait_for` are declared `rerun: 'safe'`; the other
  acting tools are `rerun: 'no'`, so Spindle never repeats a click by itself (see [tools.md](tools.md)).
- **Workspace files.** `navigate` to `/workspace/NAME` (or `file:///workspace/NAME`) is rewritten
  by the engine into `view.html?thread=ID&path=NAME` in a new tab. Since 0.1.10, with page actions
  on, the page tools work on that tab as on a web page (a page, or a Word, Excel or PowerPoint
  file drawn as one): the page runs in a sandboxed frame in a
  process of its own, which Chrome lets no extension script into, so Spindle reaches it through
  the debugger (the frame's own session, Spindle's isolated world there) and offsets clicks by
  where the frame sits; `navigate` may reload the tab, to show the file as it is now.
- **Screenshots.** The visible tab is captured with `chrome.tabs.captureVisibleTab` once the user
  has granted `<all_urls>` (**Capture this tab** under **+** asks for it); any other tab uses
  `Page.captureScreenshot` through the debugger when page actions are on (since 0.1.10 also the
  whole page, a set width, and a workspace page in Spindle's tab, clipped to its frame). The tool returns the
  image as a workspace write in `screenshots/`, named by its capture time and tab (the
  panel shows it as "Screenshot" and the time it was taken). Through 0.1.12 the model
  did not see it. Since 0.1.13 the tool's answer also carries the picture for the model
  (`shownPicture` in [`shared.mjs`](../spindle/chrome/shared.mjs): the JPEG itself when it
  is at most 1568 pixels on its longer side and 1 MiB, else a copy scaled down to that), and
  a model whose catalog entry takes images sees it with the result. Its newest three
  pictures stay in view; older results are their text alone (see
  [API.md](API.md#app-tool-answer)). When the copy is under half the page's size, the
  result says so, so that the model pictures the part it needs. To a model that takes no
  images, a script in the browser Linux can still show the file with
  `spindle model --image FILE`. The picture goes to the thread's provider, as page text does.

### Before acting

Settings, Pages, **Before acting** decides whether a thread asks the user before a page action
(`beforeActing` in [`engine-worker.mjs`](../spindle/chrome/engine-worker.mjs), `sends` in
[`page-tools.mjs`](../spindle/chrome/page-tools.mjs)):

| Mode | Asks before |
| --- | --- |
| Full | Nothing: it acts without asking. Older installs retain this mode on update. |
| Auto (new-install default) | An action that sends or submits, including selecting workspace files for upload:  `press` of Enter or Return (with or without modifiers), `type` with `submit` (Enter after typing), `dialog` accepting a page's dialog, since 0.1.13 `press` of Space while the focus is on such a control (Space clicks it; with the focus in a field it types a space and is not asked about, and inside a frame, where Spindle cannot see what has the focus, it is asked about), and a `click` on a submit control or on one whose label or accessible name holds a word such as Send, Submit, Post, Reply, Share, Buy, Pay, Order, Confirm, Delete, Remove or Transfer (`SENDING_WORDS`; a click whose target cannot be told counts as one that sends). |
| **Ask** | Every `click`, `type`, `press`, `select`, `navigate` (going back, forward or reloading too), `dialog` (accepting or dismissing) and `close_tab`. |

Reading tools, `scroll`, `wait_for`, `screenshot` and `network` never ask. Under Auto a
`click` with `hover` does not ask either (Ask asks "Point at ..."). Neither does
`navigate` opening a workspace file for the user, nor (since 0.1.10) any action on a workspace page
in Spindle's own tab (done only while that tab still shows one). If the saved mode cannot be read, Spindle
asks (it never acts unasked on a choice it could not see).

The question names what the action lands on. `click`, `type` and `select` name their part and
its site; a `type` question shows up to 300 characters of the text. For `press`, `dialog`,
`close_tab` and an in-place `navigate` (back, forward, reload or go, not a new tab), the engine
first looks up the tab (`tab_of` in [`background.js`](../spindle/chrome/background.js): the
tab named, or the one the user is looking at then) and names it, as in "Press Enter in tab 4
(“Inbox”, mail.example)". The action is then pinned to that tab, whatever the user looks at
by the time they answer. Since 0.1.7:

- when no tab was named and Chrome cannot say which tab such an action would land on, the
  question is not asked and nothing is done;
- a dialog's question names the tab first, then quotes what the dialog says (up to 500
  characters, its own quotation marks made plain), as in "Accept the page's confirm dialog
  in tab 4 (“Inbox”, mail.example), which says “Delete 3 messages?”" (`actionText` in
  [`page-tools.mjs`](../spindle/chrome/page-tools.mjs));
- a task's question begins "A task asks:".

**What Allow covers** (since 0.1.7). An allowed action carries what its question showed,
and the service worker checks that just before acting, after any wait for the tab
(`asAllowed` in [`background.js`](../spindle/chrome/background.js)):

- a key, an in-place `navigate` or `close_tab` goes ahead only on the same tab, still
  showing the same page: the same document by Chrome's document id or, where Chrome cannot
  name the document (when asked or now), the same address but its `#` part. A key is
  checked again once the debugger is attached, just before it goes;
- a `click`, `type` or `select` goes ahead only while its part is still what the question
  named: full words, including numbers and punctuation, and its destination (a link's
  href or a submit control's form target). A pressed key also binds the focused part
  when the page reported it, including an explicitly empty focus;
- a dialog's answer goes only to the dialog the question showed.

Otherwise nothing is done, and the thread is told why and that it can ask again.
Auto's sending-word heuristic is English and can miss actions labelled otherwise;
it is not a proof that an action is harmless. Use Ask for broader confirmation.

While an action waits, the panel shows it above that thread's message box as "Spindle asks
before it acts: ..." with **Deny** and **Allow**, and the thread's row in the list says "Asks
you: ...". The question area is a polite live region, and both buttons are described by the
question. The action waits up to ten minutes. **Allow** lets it go on (since 0.1.7, only on
what the question showed; see above). **Deny**, no answer within ten minutes, or the turn
being stopped or ending (since 0.1.7, for a task's question, the task being stopped) means the
action is not done, and the thread is told so: a known outcome (nothing happened), not an
unknown one. A script's action that waits for an answer is withdrawn when the command that asked ends: nothing is done (that
command was already told the outcome is unknown). The mode applies to threads on the
connected host too, whose page tools this browser answers.

**Auto in other languages.** Auto reads a control's words in English (the commonest in
other languages are known too, as a hint), and can miss one that sends under other words.
Since 0.1.15, where a button's words cannot be read, on a page that says it is in another
language or written in letters that are not English's, Auto asks before any button or menu
item of the page's own, whatever it says: it may send. One that only opens, closes or
switches something on the page, and a link, go unasked there as in English.

**An organisation's policy.** Since 0.1.15, where Chrome's managed storage for the
extension sets them ([`policy.json`](../spindle/chrome/policy.json) is the schema,
`storage.managed_schema` in the manifest), three settings are fixed: `PageReading: false`
and `PageActions: false` turn those switches off for good, and `BeforeActing: "ask"` or
`"auto"` is the least Spindle asks before acting (people may choose to be asked more, never
less). What a policy sets shows as set in Settings, Pages and cannot be changed there. The
service worker reads the policy from Chrome each time and holds to it where pages are acted
on, whatever a thread was told (`policyOf`, `policed` in
[`page-tools.mjs`](../spindle/chrome/page-tools.mjs)).

## Files in and out

**In.** The **+** button, dropping files on the panel, and **Capture this tab** under
**+** (a PNG of the visible tab) attach files to the next message. Each file may be at most 25 MiB and all of them
together at most 60 MiB. Names are flattened (no folders from outside), so each lands at the top
of the workspace. The message gets a trailing line `[Attached, in the workspace: NAME (N bytes),
...]`. Sent while a turn runs, a message with files waits for that turn's end ("Goes when this
turn ends"). The engine saves it first, so if Chrome or the engine stops before a turn takes it,
it comes back held, with Take back. Going back to a message (`rewindTo`) or starting its turn
over (`restart`) reads those files back from the workspace so they can be sent again.

**Pictures a model sees** (since 0.1.13). Through 0.1.12 an attached picture was a workspace
file the model was told of, not shown. Now the first four pictures attached to a message
that the browser can draw (a screenshot, a PNG, JPEG, WebP, GIF and the like; not an SVG)
also go with the message as a model is shown them: each a JPEG of at most 1568 pixels on
its longer side and 1 MiB, scaled down and drawn on white when the file is larger or not a
JPEG (`withPictures` in [`engine-worker.mjs`](../spindle/chrome/engine-worker.mjs)). A
model whose catalog entry takes images sees them after the message, from the turn's first
request on, until a later message brings pictures of its own; any other model reads the
attachment line alone. Only what the user attached counts, not the files a thread started
with. For a thread on the user's host the scaled copies are uploaded with the message when
the host lists the `pictures` feature (a host built before 0.1.13 shows none). They go to
the thread's provider, as the message does. See
[API.md](API.md#pictures-with-a-prompt).

**A message that comes back** (since 0.1.7): one taken back (Take back, of an unfinished
turn or of a message waiting for a turn), returned by going back to before it, or whose
send failed goes into the box only
while its own thread is open (the box is every thread's), before what the box already holds.
Otherwise it waits, files and all, in the extension's storage (`kv/came-back:ID`; a new
thread's first message waits for the start page) and goes into the box when that thread is
next opened, in this panel or another window, once: panels add to the record and take it in
single IndexedDB transactions (`merge` and `take` in
[`shared.mjs`](../spindle/chrome/shared.mjs)), so two windows neither lose nor duplicate it.
It goes with the thread when the thread is deleted. See `backToBox` in
[`panel.mjs`](../spindle/chrome/panel.mjs).

**Out.** The panel shows what a turn's file tools wrote as cards under the step that wrote it, and
lists the whole workspace once as a tree in a card folded until the user opens it, just above
the last turn's final answer (at the end when the turn ended without one), marking files as new
or edited (`turnFiles` compares digests
with the workspace before the turn), whether a file tool or a command made them. Finding
the point before the turn (`pointBefore`) read the history at every recent rewind target
until one matched, which on a long thread whose last turn compacted held the engine for
over a minute ("Spindle's engine is not answering"); since 0.1.10 it narrows the targets
the same way as `rewindTo` (a few reads), and long searches let the engine answer other
asks between reads. Scratch files (`isScratch`:
`.txt`, `.py`, `.pyc`, `.log`, `.tmp`, and anything under `test/`, `tests/`, `__pycache__/` or
`.cache/`) are hidden until shown. Cards of pages, pictures, Markdown files and (since
0.1.7) documents sit below their run of steps; a page's or document's card has a button that
shows more of its preview. A PDF's card has a button that opens it in a tab in place of a
preview (since 0.1.7). The workspace also has a page of its own in the panel, which offers to
open a page or picture and (since 0.1.7) a PDF, document, audio or video in a tab of its own,
and `view.html` shows one file in a tab. Folders start shut and draw their children only
when opened; a folder containing only a folder shares its row. Counts and change
marks reach enclosing folders; search lists matching files with their paths. Open
folders stay open through filtering, scratch toggles and turn redraws. See
`drawTree` in [`panel.mjs`](../spindle/chrome/panel.mjs) and `fileTree` in
[`store/ui/text.js`](../spindle/store/ui/text.js).

How a file is shown depends on `kindOf` in [`page.mjs`](../spindle/chrome/page.mjs):

| Kind | Shown as |
| --- | --- |
| page (`.html`, `.htm`) | A sandboxed `preview.html` iframe. `pageOf` inlines relative styles, scripts when permitted, pictures and media (each at most 16 MiB). Scripts receive only named small data files (each at most 1 MiB, 8 MiB in all), checked against workspace digests, for in-memory `fetch`. |
| picture (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.svg`; since 0.1.7 also `.avif`, `.bmp`, `.ico`, `.apng`) | An `<img>`. Since 0.1.7, an SVG written without the SVG namespace on its root (which a picture needs to draw anything) gets it, and xlink's where it uses xlink (`pictureBlob`); one whose markup is not XML (an HTML entity, a stray `&`) is drawn as a static page instead (`svgPage`). |
| PDF (`.pdf`, since 0.1.7) | Never in the panel: it opens in a tab of its own as Chrome's own PDF viewer (see [PDFs](#pdfs)). |
| document (`.docx`, `.xlsx`, `.pptx` and the macro-enabled `.docm`, `.xlsm`, `.pptm`, since 0.1.7) | A static page in the sandboxed preview frame (see [Documents](#documents)). |
| audio and video (`.mp4`, `.m4v`, `.webm`, `.ogv`, `.mov`, `.mp3`, `.m4a`, `.aac`, `.wav`, `.ogg`, `.oga`, `.opus`, `.flac`, since 0.1.7) | An `<audio>` or `<video>` player with controls; a file the browser cannot play says so and leaves the download. The panel pauses a player when its card is folded or the conversation goes out of sight, and lets go of its file once its card or preview is gone. |
| Markdown | Rendered with the native UI's parser. |
| text and code | Plain text. The panel shows the first 60,000 characters and the file tab the first 2 MiB (Markdown too); download for the rest. |
| anything else | Offered for download (the workspace page shows it as text if it holds no NUL byte). Older Office files (`.doc`, `.xls`, `.ppt`) and OpenDocument files are among them. |

A preview's first elements turn DNS prefetch off and set its CSP. The service worker
serves offline `preview.html` with `Connection-Allowlist: ()`; `preview.js` tells
its parent whether the browser enforces it. A contained preview runs scripts but
connects nowhere. Otherwise the page is static: scripts and frames are removed,
`script-src 'none'` applies and `<noscript>` fallbacks show. **Run them** explicitly
allows that version to run without containment; the UI
warns that it could send what it shows out. The choice covers the page, its own
scripts and named small data files, and any change asks again. **Load from the
web** lets that version run and load over HTTPS. The service worker sets
`Connection-Allowlist: ("https://*:*")` instead of the empty offline list; where
enforced, this permits HTTPS while WebRTC stays blocked. Forms are never submitted.
**Load from the web** is offered only for a page that seems to load from other sites. The
choice is kept per thread and file (`kv/preview:ID:PATH`) and removed with the thread;
**Stop them** and **Go offline** undo it.

`Connection-Allowlist` containment needs Chrome 152 or later and the service
worker's preview response; the runtime probe decides, not the version number.
Older browsers still display static previews. The service worker's static routing
requires Chrome 123 or later; without it, previews are treated as uncontained.

`page.mjs` removes meta refreshes, resource hints (`preconnect`, `dns-prefetch`,
`prefetch`, `prerender`, `preload`, `modulepreload`) and DNS-prefetch overrides,
including inside templates. Unsafe markup that changes on reparsing is shown as
text. Where a non-contained page could cause name lookups, pings are removed and an
external link holds no address the browser would follow or look up by itself (through
0.1.12 the address was removed; since 0.1.13 it is kept for the user's click, see
[Links in a preview](#links-in-a-preview)). CSP alone is not an offline guarantee for explicitly allowed
scripts. The manifest's sandbox policy is the upper bound. `preview.html` accepts
only its parent's first page, and refuses a contained-only page without protection;
extension pages' `frame-src 'self'` prevents frame navigation away. Sources:
[`page.mjs`](../spindle/chrome/page.mjs), [`preview.js`](../spindle/chrome/preview.js)
and [`background.js`](../spindle/chrome/background.js).

### Links in a preview

The preview frame can go nowhere itself: extension pages' `frame-src 'self'` and the
`Connection-Allowlist` refuse the navigation, and through 0.1.12 a clicked link left
Chrome's "This content is blocked" page where the preview had been. Since 0.1.13 a link
the user clicks opens from Spindle, the preview staying as it is:

- a web address (`http:` or `https:`) opens in a new tab;
- another file of the workspace opens in a file tab: from the panel in a tab of its own,
  from a file tab in that same tab, as a link goes;
- a middle click, or a click with Ctrl (⌘ on a Mac), opens the tab behind the one in view;
- a window the page's script opens (`window.open`) while the user's click is being handled
  is treated as a followed link, one for a click; at any other time it opens nothing, as
  before;
- a link within the page (`#part`), and `mailto:` and other non-web addresses, are left to
  the page.

`preview.js` hears only the browser's own click events (`isTrusted`), respects a page
script that cancels the click (`preventDefault`), still handles one the page stops on its
way (`stopPropagation`), and tells its parent with a key made for that frame. The parent
(`previewFrame` in [`page.mjs`](../spindle/chrome/page.mjs)) sends the key in a message of
its own before the page is written in, and opens a link only when the key comes back, so a
page's script cannot open tabs by claiming a click. To keep the key and its own listeners
from the page (which is written into the same window), `preview.js` is a strict-mode script
wholly inside a block, and it takes its references to `parent`, `addEventListener` and
`setTimeout` before any page is in. A tab that a thread's own `click` opens this way from a
workspace page in Spindle's tab belongs to its turn, like any tab a page opens.

Since 0.1.15, `preview.js` also reads clicks, keys, messages, elements and addresses with
the browser's own methods, kept from before any page is written in: a page that gave them
another meaning could, before, have a click on its text followed as a link of its
choosing. And a page kept offline has this one way out, where an address can carry what
the page shows, so `page.mjs` shows a web address whole and asks first (**Open in a tab**,
which takes a click only after a moment): once for each site while the page is shown, every
time for an address on this computer or the local network. A page the user let load from
the web is not asked. A thread's own click on a link in its page, in Spindle's tab, is the
thread's action, under Before acting, and is not asked of the user.

Where no link may be the browser's to follow (an uncontained static page, and every drawn
document), `page.mjs` rewrites an outside link's `href` to `#spindle-link:ADDRESS`: a part
of its own page, for which the browser looks nothing up when the link is pointed at or
pressed, and from which `preview.js` reads the address back on a click. What Chrome still
refuses, and logs, is a page whose own script sends the frame to a web address without a
click (`location.href = ...`): a sandboxed frame cannot catch that first.

Downloads go through `chrome.downloads.download` (with a link click as fallback). `downloadName`
replaces separators and reserved characters, a leading dot (`.env` becomes `_env`) and Windows
device names (`con.txt` becomes `_con.txt`). **Download all** builds a `.zip` with `zip.mjs`.

**New thread with these files** (thread menu) returns to the thread list with "Starts with the
files of “TITLE” (not its conversation)" above the box. The next message sent starts a thread
with that thread's current workspace (at most 256 MiB) and its model, effort, command, network
and tasks settings, but none of its conversation.

### PDFs

Since 0.1.7, a PDF opens in a tab of its own: `view.html` replaces itself with the
extension's address `/file/THREAD/PATH` (`pdfAddress` in [`page.mjs`](../spindle/chrome/page.mjs)),
which the service worker answers through a static route with the file, read from the engine
(`pdf` in [`background.js`](../spindle/chrome/background.js); the worker joins the engine's
channel only while it asks). The tab becomes Chrome's own PDF viewer. The worker answers only
`GET` requests to the extension's own origin (a site's `/file/...` never reaches it), and
gives a file only for a thread id and a workspace path (no empty, `.` or `..` part) ending in
`.pdf`, only as `application/pdf` with `X-Content-Type-Options: nosniff` and
`Cache-Control: no-store`; any other such address gets a plain-text refusal.

A PDF never shows in the panel: a link clicked in a PDF takes the page around the viewer with
it, which would take the side panel away. Its response carries no `Connection-Allowlist` (the
viewer's own interface does not load under one), so a PDF behaves as one downloaded and opened
does: its links and buttons work as they would there, and where Chrome is set to download PDFs
rather than open them, it is saved to the downloads instead. PDFs need Chrome 123 or later,
where static routes reach the worker (`pdfShows`); an older browser says so and leaves the
download.

### Documents

Since 0.1.7, `documentPage` in [`documents.mjs`](../spindle/chrome/documents.mjs) reads a
Word, Excel or PowerPoint file from its zip parts in the extension's page (nothing is sent
anywhere, and a macro-enabled file's macros never run) and writes static HTML, which shows in
the sandboxed preview frame as a static page: no script, frame or web load, and no link
the frame itself could leave by (`documentFrame` in [`page.mjs`](../spindle/chrome/page.mjs);
since 0.1.13 a link to the web opens in a tab when clicked, see
[Links in a preview](#links-in-a-preview)). Its text, headings, lists,
tables, pictures, sheets and slides come through; fonts and spacing only roughly, and shapes
as their text on a plain fill.

- **Word:** title and heading styles; bold, italic, underline, strike, color, highlight,
  super- and subscript; lists numbered as Word numbers them; tables with merged cells;
  pictures, cropped as in the document; text boxes; footnotes and endnotes; furigana. Links
  show their address on hover; since 0.1.13 one to an `http(s)` address opens in a tab when
  clicked (through 0.1.12 none was followed), and one within the document or to any other
  address stays unfollowed. Hidden and deleted text is left out.
- **Excel:** every sheet but very hidden ones (hidden ones are marked), with a list of the
  sheets first when there are several; shared and inline strings; number formats (sections
  and conditions, padding, literals, scaling, currency, dates, elapsed time); formulas saved
  without their results (as scripts often save them) shown as formulas; since 0.1.13, a
  cell's link to the web (a range's, on its first cell).
- **PowerPoint:** each slide with its shapes placed by the slide, its layout or its master;
  theme colors; bullets and numbering; pictures; tables; backgrounds; since 0.1.13, text
  that links to the web.

Charts and SmartArt diagrams are marked where they were; headers, footers, comments and
speaker notes are left out. A note with the preview says what is missing (charts, diagrams,
pictures left out, a sheet cut short); the download is the file as it is.

**Limits.** A document over 128 MiB is not drawn (`MAX_DOCUMENT`; where its size is known, on
the workspace page and in a file tab, this is said before the file is read). A part unpacks to
at most 64 MiB and an XML part to 16 MiB: a sheet larger than that says so in its place, and
the other sheets show. All parts together unpack to at most 256 MiB, and pictures to 48 MiB
(each use counted; the rest are left out, as the note says). A sheet shows its first 2,000
rows and 100 columns, 100,000 cells at most, and a presentation its first 500 slides. Older
Office files (`.doc`, `.xls`, `.ppt`) and OpenDocument files are not drawn: download them.

## What a thread shows of itself

Since 0.1.15. All of it is off, or out of the way, until asked for.

### The model's thinking

A thread's menu has **Show thinking**, off unless turned on (the thread's `show_thinking`
setting; it can change wherever the thread rests). Off, nothing of the model's thinking
shows, and none is kept beyond what a provider must be sent back. On, a reply has a quiet
**Thought** line above it that opens, and a step that is opened shows the thought that led
to it, as a turn runs too. What most providers return of their thinking is in the thread
already. A model on the user's own server (llama.cpp, Ollama, LM Studio) has its reasoning
kept with the thread only while this is on, which makes the thread that much larger, and it
is never sent back, so it takes none of the model's window.

### The transcript

**Save the transcript** in a thread's menu downloads the thread whole as Markdown: every
message, the thinking a reply kept, each step with its whole input and its result in full,
and what a compaction folded away (read from before it). Its last line is its record: the
revision it is of and the SHA-256 of every line above it. Someone it is sent to, with the
thread's exported copy, can check that it is that thread's, unaltered:
`spindle log --check FILE`, in native Spindle ([cli.md](cli.md#inspecting-a-session)).

### The context gauge

From a thread's first turn a small ring and a percentage show beside the model in the box,
in the danger colour from 85%: the larger of what the provider counted at the last reply
against the model's window, and the history's size against where it compacts. Right after a
compaction only the second is shown: the provider's count was of the history before it, and
comes back with the next reply. Once full, the history compacts by itself. Compacting
sooner is a choice (each request carries the whole history, so a long one costs more).
Clicked, the gauge says what it counted and offers to compact the history now, as it
compacts by itself: old tool results cleared where that is enough, else one request to the
model for a summary; a thread with too little to fold is told so and left as it was. The
model page says the same in a line under **Compact history past** ("Now 84K of 200K tokens
at its last reply, 33% of the way to compacting."), with **Compact now** beside it at any
time between turns. While a summary is written (it can take as long as a reply), the
conversation, the bar and the thread's row say the history is being compacted; then the
conversation says so where it happened and shows the summary, with the earlier messages a
click away. A thread on the connected host shows no gauge.

### A turn's step limit

A turn that makes 1,000 model requests pauses there: "Paused at its step limit", under
Needs you. Nothing failed; it is a check on a turn going in circles or running on past what
was asked. **Continue** gives it as many more, and **Continue, and don't pause again** goes
on with no such pause for that thread (there is nothing for Retry to send again). The
number is each thread's own (`max_steps`): on the model page, under the spend limit, "A
turn pauses after 1,000 model requests" opens a field for another number, or 0 for never,
for this thread or for new threads. Through 0.1.14 the number was 500 and fixed, and the
pause read as a failure.

### A first run

While no provider is set up, the welcome text ends with the ways to give Spindle a model: a
sign-in where a provider has one, **Use a model on this computer**, and **Add a provider's
key** (each is Settings' own). Once one is set up it offers three things to try, which go
in the box to change or send.

## Stopping a turn

Stop (the button that replaces Send while a turn runs and the box is empty, with nothing
attached) ends the turn where it is, and cancels its page actions still under way or waiting
for an answer (`stop` in [`engine-worker.mjs`](../spindle/chrome/engine-worker.mjs)).
Stopping is a way to steer: the thread then says **Stopped part way**, and while it takes a
reply its box says "Reply to go on…" (otherwise "Reply…", and "Steer the running turn…" while
a turn runs).

- **A command stopped while it runs** is recorded as stopped by the user, with what it
  printed (in the browser Linux, what it changed in the workspace is dropped). It never runs
  again, not even on Continue.
- **A reply** goes on with the same turn: the model reads that the user stopped that step, then
  the reply ("skip that, use the cached copy"). If the stop cut off the model's own reply, the
  reply asks the model again with the message read first (the cut request may have been
  billed).
- **Text only.** A turn stopped part way takes a message without files: one sent with files is
  refused and stays in the box. A message with files that waited for the turn to end is not
  sent: it shows as "Not sent (...)", saying why, and Take back puts it in the box again.
- **Stopped before it began.** A turn stopped before its message was handed over (while it
  waits for the host to connect, say) leaves the thread as it was, and the message comes back
  held: "Not sent (you stopped its turn before it began): ...", with Take back. One whose turn
  failed before taking it says "its turn failed before taking it". This includes a new
  thread's first message and attachments (and any copied workspace): preparation failure
  never silently loses them, and Stop during preparation sends nothing. A followup queued
  meanwhile stays held with the unsent first message, rather than retrying preparation
  automatically. Merging its saved record with a waiting followup commits the combined
  record and removes the old one in one strict transaction. Startup recovery keeps
  messages and files in send order and does not merge the same saved key twice.
- **Unread messages.** Messages a turn ended before reading wait, held ("Not sent (the turn
  ended before reading it): ...", with Take back); with a message waiting for that turn's end,
  they go with it, before it. The same holds for threads on the host, and for a message the
  host refused for good. Held messages are kept on disk like other waiting messages.
- **Continue** lets the model decide what to do next. **Retry** asks it again from before the
  stopped step; when that step came from the thread's first request, which has nothing before
  it, Retry starts the turn over with its message sent again. **Take back** returns the message
  to the box (since 0.1.7, only while its thread is open: see
  [Files in and out](#files-in-and-out)).
- **Tasks' page actions** (since 0.1.7). Stop ends the turn's own page actions and those of
  the tasks it waits for, which the package stops with the turn (ending their calls'
  `call.signal`). A task running in the background goes on, its page actions and their
  questions too, until its own Stop, or until the thread is deleted, brought back from the
  host, or its host changes (`cancelPageTools` and `ownedByTask` in
  [`engine-worker.mjs`](../spindle/chrome/engine-worker.mjs)).

A thread on the connected host stops the same way, except that its Stop ends every page action
of the thread, its tasks' included (the host does not say when one call ends); see
[Running a thread on your Spindle host](#running-a-thread-on-your-spindle-host) for what its
Stop needs.

## Settings

Global settings are a full page, opened by the **Settings** button (sliders icon) at the top,
with a sticky heading and a way back. The model picker is a full page too. The composer is one
box: its status row holds what the thread is doing and for how long, the tasks still at work,
the action needed now and the model button; when a turn runs with the box empty and nothing
attached, Stop replaces Send. Step groups show kind icons and counts and open on demand. A
steering message is a bubble at the right, checked when read; a long one folds to three lines
until opened. Threads group into Running, Needs you, Today and Earlier, with search and
Undo delete. Settings and rendering live in
[`panel.mjs`](../spindle/chrome/panel.mjs),
[`panel.html`](../spindle/chrome/panel.html) and
[`panel.css`](../spindle/chrome/panel.css).

Tasks show as cards with their prompt, state and Stop while working; reports show
as the task's text, not as a user message. A count in the composer shows tasks still
at work. Stop while the parent only waits ends that wait, not the tasks; their
reports are read on Continue or the next turn. The model page can enable tasks.

Global settings are stored in IndexedDB and applied by the engine:

| Section | Setting | Stored as | Effect |
| --- | --- | --- | --- |
| Providers | key or sign-in per provider | `keys/ID` (sealed) | Used for that provider's requests. Each row shows the provider's name, host and state and, for a sign-in, its account. Saving a key asks Chrome for the provider's origin; signing in asks for its API, token and redirect origins. |
| Providers | Passphrase: set, unlock, lock now; change and remove under **Change or remove the passphrase** | `kv/vault` | See [Keys at rest](#keys-at-rest). |
| Providers | Provider list | `kv/catalog` | Import a `providers.json`, or use the built-ins. Refused while threads run. |
| Providers | Models: **Ask now** (since 0.1.14) | `kv/found` | Asks each provider with a key or sign-in for its own model list now; the line says when the lists were asked. See [Models found live](#models-found-live). |
| Providers | Local: **Look for local models** (since 0.1.14) | `kv/found` | Asks Chrome for this computer's addresses, then looks at Ollama, LM Studio and llama.cpp; each server's row says whether it runs, its models and what is wrong. See [Local model servers](#local-model-servers). |
| Pages | Read pages, Act on pages | `kv/pages` | Page reading and page actions; see [Page tools](#page-tools). |
| Pages | Before acting: Full, Auto or Ask | `kv/pages` (`confirm`) | See [Before acting](#before-acting). |
| Pages | Remove Chrome's site access | — | Removes `https://*/*`, `http://*/*` and `<all_urls>` and turns both switches off; Before acting is kept. |
| Commands | none (state only) | — | Shows the browser Linux's state, the wasm Linux's (when the build carries one) and how commands reach the network. |
| Relay | Address | `kv/relay` | A WISP server address (`wisp://HOST` or `wisps://HOST`, nothing else accepted). Threads with network then reach any address through it. See [browser-linux.md](browser-linux.md#through-a-relay). |
| Sites scripts may call | Address prefixes, each with an optional secret header | `kv/sites`, `kv/site-secrets` (header names), `keys/:site:NAME` (sealed values) | Address prefixes that scripts' `spindle http` may reach: **Read it** allows `GET` and `HEAD`, **Read and change it** also `POST`, `PUT`, `PATCH`, `DELETE`. Adding one asks Chrome for that origin. The package checks each grant (`setHttpGrants`). See [Secret headers for sites](#secret-headers-for-sites). |
| Your Spindle host | Address; **Connect**, or **Or paste a token** | `kv/host` (URL, and this browser's name there after Connect), `keys/:host` (sealed token) | Connect opens the host's own page to approve this browser (see [Running a thread on your Spindle host](#running-a-thread-on-your-spindle-host)). A pasted token comes from `spindle --dir HOST token new NAME --browser` (threads and commands) or `--runner` (commands only). Kept after the host answers. |
| Your instructions | standing instructions | `kv/standing` | Up to 8000 characters, added to new threads at once and to other threads before their next turn. |
| Your instructions | Go on after a restart (since 0.1.15; off until turned on) | `kv/carry-on` | A thread cut off when the browser or the engine stopped goes on by itself when it starts again. See [Going on after a restart](#going-on-after-a-restart). |
| Your instructions | Send a cut-off request again (on unless turned off) | `kv/resend` | A thread's `resend_unknown` setting: read and applied before a message, Retry or Continue. An unreadable or non-boolean saved preference or failed setting update stops the operation before sending; only an absent preference uses the default. Settings stays available and shows the error so the user can replace a bad choice. Consent writes are strict-durable before success is reported. A model request whose reply was cut off (a dropped connection, or an error the provider streamed that says it passes) goes again by itself, up to three times, rather than stopping the turn until Retry; such a request may be billed twice. |
| Appearance | Paper, neutral Light, Dim, Dark (since 0.1.13) or System (Light or Dim as the system is); Textured or Plain | `localStorage` (`spindle-theme`, `spindle-texture`; `theme.js`) | The panel's look; Paper and Textured are the defaults. Dim is the soft dark theme, a warm charcoal; Dark the deep one, a neutral near-black with Dim's accent. A panel that had chosen the Dark of 0.1.4 and earlier, which showed as Dim from 0.1.5 through 0.1.12, shows this Dark. |
| Storage | Thread sizes, Free, Free all, Remove first attempts, Linux snapshot, Unreadable (since 0.1.7) | OPFS and `bundles` | See [Storage controls](#storage-controls). |
| Storage | **Back up…**, **Restore…** (since 0.1.15) | a folder the user picks | See [A backup of everything](#a-backup-of-everything). |
| About | The extension's version, the engine, build and Linux images, storage used; Open in a tab, Restart engine | — | **Open in a tab** opens `panel.html` in a tab (useful when Chrome cannot show a permission prompt in the side panel). **Restart engine** closes and restarts the offscreen engine, asking first while browser threads run. |

Settings for one thread, and the defaults for new threads, are in the model page (the model
button in the composer), which switches between **This thread** and **New threads**. The
defaults for new threads are kept in the panel's `localStorage` (`spindle-new`).

| Setting | Values | Notes |
| --- | --- | --- |
| Provider, Model, Effort | from the catalog | The efforts listed are those the model accepts (`efforts`). Since 0.1.14 the catalog has the models found live, servers on this computer are listed under Local, and each model's row says its context, whether it takes pictures, its price and, for a model that follows another, which. |
| Commands run in | Browser (`runner: 'app'`), Host (`'remote'`), None (`'none'`) | `app` threads get the browser Linux guide in their instructions. A thread that lives on the host runs its commands in the host's sandbox until it is brought back. Host can be chosen only while a Spindle host is connected. |
| Network for commands | on or off | Off by default, and unavailable when commands run nowhere. For commands in this browser with no relay set, saving it on asks Chrome for site access; if Chrome declines, a thread's network stays off (for new threads, Chrome asks again at send). |
| Compact history past | Thousand tokens, default 256 for new threads; empty for the model's whole window | `compact_tokens` can lower the model-window history threshold; a summary also retains workspace context and the start of NOTES.md. Since 0.1.15 a line under it says how full the history is, with **Compact now** (see [The context gauge](#the-context-gauge)). |
| Tasks | on or off | Child sessions, including background work and queued reports. |
| Spend limit | US dollars, or empty for none | Per thread, tasks included. `max_usd` is enforced in the package; spend and the limit are also reachable from the header. |
| A turn pauses after | Model requests, default 1,000; 0 for never (since 0.1.15) | `max_steps`; folded under the spend limit. See [A turn's step limit](#a-turns-step-limit). |

For a stopped, failed or interrupted thread, saving this page restarts from its
newest safe before-model or settled target, keeping earlier history; only a true
first turn starts afresh, with its old copy retained. Since 0.1.10, the turn then goes on
with the new model even when it is another provider's that speaks another wire contract
(the OpenAI API to ChatGPT, say, after running out of credits): 0.1.8 refused that step
("turn state rejected the step (Binding)"), and Retry after such a restart could say "the
turn's last request was not found". Otherwise it
uses `settings`, which the package refuses while a turn runs; a spend limit alone may also
change between the steps of an unfinished turn. Background
tasks must end or be stopped before a restart.

### Storage controls

Settings, Storage lists threads largest first, including stores, logs, tasks,
set-aside first attempts and moved bundles (`storage` in
[`engine-worker.mjs`](../spindle/chrome/engine-worker.mjs)). **Free** calls
`compact`, which calls the embedded `compactSession`: a compacted copy of the store
is written, synced and checked whole against it, then renamed over it, so free
SQLite pages go back without changing history. No thread or background task
anywhere in the engine may be at work.
For an older moved thread with a sealed OPFS copy, Free calls `freeSealed`:
`checkBundle` checks the saved file before the redundant store is removed.

**Free all** performs those two operations where useful, one thread at a time
(since 0.1.7, after first freeing any Unreadable bytes);
it does not delete history, set-aside first attempts or the Linux snapshot.
**Remove first attempts** calls `dropAside`, deleting `store.abandoned-*` trees
left when a first request was retried fresh; their retained spend stays counted.
The Linux snapshot row counts OPFS `linux/`: **Remove** deletes those saved files,
so a future v86 start boots afresh instead of resuming them; it does not stop an
already running Linux. These are separate actions, not part of Free all. Source:
[`panel.mjs`](../spindle/chrome/panel.mjs).

**Earlier versions and cold storage.** Restarting a stopped turn after a model change
first finds its newest before-model target, or the newest settled turn (`until:
'settled'`, not just 48 recent steps). Only a true first turn replaces the whole
thread; that prior thread is kept as an earlier version. Unreadable history refuses,
never counts as first-turn evidence. Earlier versions can open as threads; ordinary
removal needs a week and three later completed turns plus confirmation.

Storage can **Move to file** or **Save and free** a moved thread, and **Free finished
tasks** exports each task into a zip before freeing its store. Removal waits for
Chrome to report the complete download, with its size checked. Task deletion passes
the saved bundle's source fingerprint and retains spend. Unreadable bytes have their
own explicit removal. A restored or imported copy is not synchronization and can
create another session with the same identity.

**Unreadable** (since 0.1.7) is a row shown only when the OPFS pool found file slots whose
header is damaged (`lost` in [`opfs.mjs`](../spindle/clients/js/opfs.mjs)). A crash leaves
one only rarely (an older version's file with a very long name, deleted as the crash came),
since every rename is recorded first and finished or undone whole. For one file
it says "a file whose name in storage could not be read (its record damaged); nothing reads
it". Those bytes are kept apart, never read or reused, until the row's **Free** button
(`reclaimLost`) or **Free all** removes them.

### A backup of everything

Since 0.1.15. **Back up…** (Settings, Storage) writes a folder the user chooses, with one
file for each thread that rests in this browser (an exact copy of its store and its
tasks', checked) and one for the settings: pages, standing instructions, the relay, sites,
an imported provider list, the resend choice, how the panel looks. Keys and sign-ins go
into it only when the user types a passphrase for them first, and then sealed under it:
the passphrase is not in the folder, and without it they cannot be read. A thread that is
running, moving or moved out is skipped and named, and so is one on the user's host, which
stays there; the host's connection is not in a backup.

**Restore…** brings a backup's threads back (those not here already, under their own ids,
names and dates), puts its settings in place of this browser's, and takes its keys in when
the passphrase is typed (a wrong one changes nothing at all); the engine restarts at the
end. A setting in it that is not as Spindle writes it (a file changed by hand, a provider
list this version does not read) is left as it is here, and named. A thread file that does
not read back as written is refused. This is also how threads get from a build loaded from
a folder to another install, the store's included, which keeps its own storage: back up in
the one, restore in the other, and connect the host again from there.

## Moving threads to and from a native host

A thread moves as a `.spindle` session bundle (`exportSession` and `importSession` of the
embedded client). Native Spindle takes such a file with `spindle --dir DIR import-session FILE`
and produces one with `export-session FILE` (see [cli.md](cli.md)). To have a connected host
run a thread while this panel still drives it, without a file in between, see
[Running a thread on your Spindle host](#running-a-thread-on-your-spindle-host).

**To a file** (thread menu):

- **Move to a file** stores a copy in `bundles/ID` with a strict IndexedDB commit
  before sealing, then durably replaces it with the move's fully checked bundle.
  It reads the saved bytes back and compares them with that bundle before dropping
  sealed OPFS stores; only the moved fence stays. This leaves one session copy,
  the file, which **Save the file again** in the moved thread saves again. If cleanup
  is interrupted, Storage's **Free** checks the saved bundle whole before removing the
  sealed copy.
- **Export a copy** leaves the thread as it is.

In both cases the copy's settings are rewritten for a native host, while the thread in Chrome
keeps its own:

- page tools are removed (a native host cannot answer them);
- the browser Linux guide is removed from the instructions;
- a thread that had the file tools (`builtin_tools: 'files'`) gets `builtin_tools: 'all'` and
  `runner: 'none'`, that is, native Spindle's full tool set, including code mode's `run_code`,
  in the host's own sandbox.

**From a file** (**Import a .spindle thread** on the thread list): the session is imported into a
new thread, which gets the current page tools and the guide if its commands run in the browser.
The package's `fit` report supplies the changes Chrome needs; the engine applies
them and records them in the thread's note. When anything changed, the panel lists it
before anything runs and asks **Keep this thread here?**; declining removes that local
import, not the original file. Since 0.1.7, a file over 1 GiB (`BUNDLE_MOST` in
[`host-moves.mjs`](../spindle/chrome/host-moves.mjs)) is refused before it is read, by the
panel and again by the engine: bringing one in holds it about three times over in the engine's
memory, so a larger one would end the engine rather than fail (a native Spindle takes it).
The changes an import makes:

| Native setting | In Chrome |
| --- | --- |
| `builtin_tools: 'all'` | `'files'` |
| `runner: 'none'` with file tools | `runner: 'app'`: commands run in the browser Linux |
| `network` | kept: websites through Chrome, or the relay |
| `toolchain` | off |
| `sources` (host folders) | removed |
| `max_usd` | kept; the embedded package enforces it with the shared spend ledger |
| `self_edit` | refused: such a session runs only on its native host |

The embedded package checks the same settings and refuses anything it still cannot run. A thread
can also stay in Chrome and run its commands on a connected host (`runner: 'remote'`). Its turn
then waits for the host connection to settle before it starts.

## Running a thread on your Spindle host

A thread can live on the user's Spindle host (`spindle serve`, see [host.md](host.md)) while
this panel still shows and drives it: the host's model credentials, programs and sandbox run
it. The engine talks to the host's `/v1` with a `RemoteClient`
([`remote.mjs`](../spindle/clients/js/remote.mjs), see [clients.md](clients.md#remoteclient)
and [API.md](API.md#http-api)), and moves threads there and back with
[`host-moves.mjs`](../spindle/chrome/host-moves.mjs). This is not synchronization: a thread
is live in one place at a time.

**Connect.** In Settings, Your Spindle host, type the host's address and press **Connect**.
Since 0.1.13 the address must be `https://` (a tunnel's, for example) or one of this
computer's own (`localhost`, `*.localhost`, `127.0.0.0/8`, `[::1]`): over plain `http://`
to another computer the host's token would cross the network unencrypted, so the panel
says so before Chrome is asked anything, and the engine refuses it too, for Connect and for
a pasted token alike. A host already connected is not cut off.
Chrome asks for access to the host's origin, and the host's `/connect` page opens in a tab,
naming this browser (for example "Chrome on Windows" with a short id kept for this profile, so
connecting again keeps its threads). If that tab is not paired with the host yet, the page asks
for the host's pairing key first. **Allow** there sends the tab to the host's `/connect/done`
with a one-time code; the panel catches that address, checks it answers this request (`state`),
and closes the tab. The engine then trades the code, with its PKCE verifier, for a browser
token (`POST /v1/connect/token`) and seals it like a key before connecting with it: connecting
again replaces this browser's earlier token on that host, so the new one is the only one that
works there. Only a 403 from the host decides what the token may reach (commands only, or
this browser's threads too); any other failure ends the connect, to be tried again. No token
passes through a URL. Deny, a closed tab, or ten minutes without an answer end the attempt.
While the keys are locked, Connect asks nothing of Chrome or the host: it says "Unlock
Spindle's keys first (Settings, Providers, Passphrase), then connect." and opens the
Passphrase section. A browser token runs commands in the host's sandbox, brings this
browser's threads there and back, and reads the host's providers and models; it sees none of
the host's other threads. The host's own Settings, Screens can revoke it. With a runner token
pasted instead (`token new NAME --runner`), the host only runs the commands of threads here
that choose Host, and Run on my host is not offered.

**Run on my host** (the thread's menu, when the host is connected with a browser token and
the thread is not running). The host must list `threads` among its features (`GET /v1`);
an older one is asked to be updated. If the thread's model is signed in on the host, the
thread runs on it; otherwise the user chooses one of the host's signed-in models. A task
still working in the background, or a message waiting for the thread, must end or be taken
back first. The move then goes as recorded steps, each committed before the next, which the
thread shows as it goes ("Moving to your host: sending it", then sealing and tidying the copy
here):

1. The thread's copy (its history and workspace as a bundle, its page tools kept, the browser
   Linux guide left out) is held here and sent with an `Idempotency-Key`. Sent again after a
   lost answer, the same key and bytes bring the same session, never a second one. A refusal
   that no repeat can change rolls the move back, and the thread stays here: a bundle the host
   cannot read or a model it cannot send to (`bad_bundle`, `no_credentials`, which the host
   finds only after looking the key up) on any attempt, and the other refusals (too large, a
   bad request, a conflict) on the first attempt only, since an earlier send may have been
   imported. A move resumed before the host connects has not been attempted yet. A host that
   does not answer is waited for.
2. Once the host holds it, the copy here is sealed and the thread's record says where it lives
   (`home`); then the sealed store and the held bytes go.

A move cut short by a crash, Chrome closing or an engine restart goes on from its last
recorded step when the engine starts again, or when the host answers. Until the host holds
the thread, this browser keeps its copy.

**On the host.** The panel drives the thread with the same controls: messages, steering,
Stop, Continue, Retry and going back to an earlier message (among the host's newest 48 rewind
targets, and not to before the first message). Its events come over the host's event stream
while it runs; the stream stays open up to five minutes after a panel last opened the thread,
and its state is checked every 15 seconds. Closing the panel, the engine or Chrome does not
stop a turn there: a restarted engine finds it running and follows it to its end. The page
tools it calls are answered by this browser while Chrome is open, by the same code as for a
thread here (Before acting included). Each answer is saved before it is sent, so a lost
answer is sent again rather than the action repeated, and an action cut off before its answer
was saved answers that its outcome is unknown. A turn's command (a message, Continue or
Retry) or a Stop is saved before it is sent and goes again under the same request ID until
the host confirms it. When the host cannot be reached, the thread says so ("Your host is out
of reach: ...") and loses nothing. Move to a file, Export a copy, New thread with these files, and
Storage's **Free** and **Remove first attempts** are for threads here only.

**Stop** on a hosted turn names the exact command it stops (`target_request`), so it can never
stop a later turn, even when it is delivered after the browser was offline or restarted. It
needs a host that lists `targeted_stop` among its features: an older host is asked to be
updated, and the Stop stays pending, with no less exact fallback. Until a pending Stop is
delivered, a new turn or a move back is refused. A saved Stop holds back only its own turn's
page tools (a later turn, started on the host's own screen say, still gets them), and a Stop
for a newer turn replaces an older saved one.

**Bring back to this browser** (the thread's menu, when it is not running) first says what
changes for the thread to run here, as an import does (see the table in
[Moving threads to and from a native host](#moving-threads-to-and-from-a-native-host)), and
asks to go on. Since 0.1.7, the engine first reads the thread's size from the host
(`bundle_bytes` in `GET /v1/sessions/ID`, an estimate that errs high), before the host
seals anything: a thread over 1 GiB (`BUNDLE_MOST`, as for a file) stays on the host as it
was, and its note says why ("It stays on your host: it would come back as about N GB, more
than this browser takes (1.0 GB)."). An older host, which does not give the size, is asked
for the thread as before. The host is asked for the thread (`POST /v1/sessions/ID/export`),
which seals
its copy and answers every later export with the same bytes. The engine allows up to 10
minutes for the answer (the host writes, checks and seals the bundle first), then 150 s plus
1 s per MiB for the download. `busy` on the first export means a turn or task runs there, and
the thread stays on the host; `busy` after an export that may have reached the host is waited
out (that export may still be sealing). The bytes are held here and imported in place of the
fenced copy; then the host's sealed copy is deleted. The thread works
here as soon as it is imported, even while that deletion waits for the host; moving it to the
host again is refused until the deletion is done.

## Permissions

| Permission | Used for |
| --- | --- |
| `sidePanel` | The panel (`side_panel.default_path`), opened by the toolbar button. |
| `offscreen` | The engine document (`chrome.offscreen.createDocument`, reason `WORKERS`). |
| `scripting` | Page reading, and the in-page parts of page actions (finding a ref's element, placing the caret, `select`, `scroll`, `wait_for`'s checks): functions injected into tabs. |
| `debugger` | Page actions: input, screenshots of any tab, dialogs, network recording. Chrome does not offer it as an optional permission, so the extension declares it and the **Act on pages** switch decides whether it is used. |
| `downloads` | Saving workspace files and `.zip`/`.spindle` files. |
| `unlimitedStorage` | OPFS sessions and the saved Linux state. |
| `storage` | Chrome's session storage, for tabs whose debugging bar the user closed; since 0.1.15 also reading an organisation's policy from managed storage ([Before acting](#before-acting)). |
| `favicon` | Site icons on browser steps (`_favicon/`). |
| `declarativeNetRequestWithHostAccess` | Since 0.1.14: the session rule that takes the `Origin` header off Spindle's own requests to servers on this computer, only while Chrome lets Spindle reach them (see [Local model servers](#local-model-servers)). It acts only where the extension has site access, and Chrome shows no warning for it. |
| optional `https://*/*`, `http://*/*` | Provider origins and your Spindle host's (asked one origin at a time; the host's also lets the panel see its Connect tab come back), a browser sign-in's token endpoint and loopback redirect, page reading, a thread's network through Chrome, sites scripts may call; since 0.1.14, this computer's own addresses (`http://127.0.0.1/*`, `http://localhost/*`), asked by **Look for local models**. |
| optional `<all_urls>` | Picturing the visible tab (`captureVisibleTab`), asked by the camera button. |
| optional `alarms` | Since 0.1.15, asked only when **Go on after a restart** is turned on: a one-minute alarm, kept only while a thread runs, by which the service worker sees that the engine's document is gone and opens it again. Nothing else uses it. |

The manifest also names one command, Chrome's own `_execute_action` (since 0.1.15): Alt+Shift+S
(Control+Shift+S on a Mac) opens the panel as a click on the toolbar button does, and
`chrome://extensions/shortcuts` changes it. It takes no permission and runs no code of
Spindle's.

Extension pages run under `script-src 'self' 'wasm-unsafe-eval'`, which is what loading the
package's wasm needs. The sandboxed `preview.html` has a separate policy (see
[Files in and out](#files-in-and-out)).

## Install a release

On desktop Chrome, Edge or Brave, open the [Chrome Web Store](https://chromewebstore.google.com/detail/spindle-for-browser-open/magnkfhplfnlffohddokjkcmbkgacpch),
choose **Add to Chrome** and confirm. Edge may ask to allow extensions from other stores.
Pin Spindle from the Extensions menu. Open its panel, then sign in with ChatGPT, add a
provider's key or choose a model on this computer. No separate Linux or Spindle installation
is needed.

**Already installed from the Store?** Chrome [updates the extension in place](https://developer.chrome.com/docs/extensions/develop/concepts/extensions-update-lifecycle).
Threads, files, settings and saved keys stay in the same profile under the same extension
ID (`magnkfhplfnlffohddokjkcmbkgacpch`). No export, reinstall or second click on **Add to
Chrome** is needed. If an update is waiting, let work finish, close the panel and any
Spindle tabs, then restart Chrome. New permission warnings may require your approval.
Check **Settings → About → Build** for the installed version and source revision.

**Don't uninstall to update.** Removing the extension deletes its local data. A backup
is still useful against device loss. Installing in another profile or on another computer
doesn't sync local threads, even if Chrome installs the extension there too.

### Switch from the ZIP

Installing the Store version alongside a folder install opens a separate, initially empty
copy. Your original threads are still in the old copy. Move them once:

1. **Keep the old install.** If it's older than 0.1.15, [update in the same folder](#manual-zip-install)
   first to get backup support. If your ZIP is newer than the Store, check the
   [compatibility notes](../CHANGELOG.md) before moving. Wait if the Store version can't
   read the newer data. The Store build doesn't include the legacy ChatGPT (Codex) client;
   use **Sign in with ChatGPT** or another supported provider instead.
2. Let local work and moves finish. In the old copy choose **Settings → Storage → Back up…**
   and select a private folder. To include keys and sign-ins, enter a passphrase **before**
   clicking the button. Only those credentials are encrypted. Keep the folder private even
   with a passphrase. Read the result: check skipped threads and any larger than the browser
   restore limit (1 GiB per thread). Don't discard originals you can't restore.
3. Disable the unpacked copy without removing it. Install from the Store if needed.
   In **Settings → Storage**, enter the same passphrase if used, then **Restore…** and
   select the backup folder. Restore replaces settings and adds missing threads; it doesn't
   merge two copies of the same thread. Reconnect your host separately. Hosted threads stay
   on that host. Grant site and provider permissions in the new install as needed.
4. Check the restore report and open your threads and files before removing the old copy.
   Keep the [backup](#a-backup-of-everything). Future Store updates need no transfer.

### Manual ZIP install

Use this only if you prefer to manage updates yourself. **Neither ZIP gets Store updates**
when loaded from disk, including the ZIP prepared for Store submission.

1. Download [`spindle-browser.zip`](https://github.com/SiliconState/Spindle/releases/latest/download/spindle-browser.zip)
   and its [checksum](https://github.com/SiliconState/Spindle/releases/latest/download/spindle-browser.zip.sha256).
   Check with `sha256sum -c spindle-browser.zip.sha256` or
   `gh attestation verify spindle-browser.zip -R SiliconState/Spindle`.
2. Extract into a permanent folder. Open `chrome://extensions`, `edge://extensions` or
   `brave://extensions`, enable **Developer mode**, choose **Load unpacked** and select
   the folder containing `manifest.json`.
3. For manual updates, let work finish, back up if available, replace the files at the
   **same path** and click **Reload** on the extension card. Don't remove the extension
   or rename the folder. The path determines the unpacked extension's ID; the threads
   live in the browser profile, not among the files you replace.

### Release files

GitHub releases and Chrome Web Store updates ship separately. The Store may offer a
previous version while a new submission is under review. For a Store update, raise the
version, upload the checked `spindle-browser-store.zip` to the **existing** listing and
[submit it for review](https://developer.chrome.com/docs/webstore/update). Creating a new
listing would give users a different ID and separate storage. A GitHub tag alone never
updates Store installs.

[`browser-release.yml`](../.github/workflows/browser-release.yml) publishes a release when a
tag `browser-vVERSION` is pushed (`VERSION` is `manifest.json`'s, which the native binary
and the embedded package share, and which [CHANGELOG.md](../CHANGELOG.md) must have a
section for: the release's notes are that section). It builds the extension from that
commit with the v86 Linux and the wasm Linux image that `chrome/wasm-linux/image.json`
pins, checks that the build names no directory of the machine that made it, runs
`extension_real.mjs --scripted`, `review_browser.mjs` and `signin_vault.mjs` against the zip
unpacked, runs `engine_renew.mjs` against that build's web glue, verifies its `build.json`
names the version and clean sources, and attests the zip's provenance. The release is a
draft until every file is attached, and public only then. Its files:

| File | What it is |
| --- | --- |
| `spindle-browser.zip` | The extension, to load unpacked. |
| `spindle-browser-store.zip` | Store submission package for the same commit. ChatGPT uses only OpenAI's Sign in with ChatGPT. |
| `spindle-embed-VERSION.tgz` | The embedded package, which npm installs by its address ([embedded.md](embedded.md#install-the-package)). |
| `spindle-linux-x86_64.tar.gz`, `spindle-linux-aarch64.tar.gz` | The native `spindle` binary for Linux ([cli.md](cli.md#installing)). |
| `install.sh` | Installs the native binary for the machine it runs on. |
| `NAME.sha256` | Beside each archive: its SHA-256. |

A tag that does not name the manifest's version is refused; running the workflow by hand on
an existing tag builds it again and replaces the files. Each zip holds the `LICENSE` and
[`THIRD-PARTY.md`](../spindle/chrome/THIRD-PARTY.md), which lists the other software it
carries, with licenses and sources; the texts of the GNU licenses it names (GPL-2.0,
GPL-3.0, LGPL-2.1, LGPL-3.0) are in the zip's `licenses/` folder. Through 0.1.14 the zips
carried the version in their names (`spindle-browser-0.1.14.zip`).

## Build and load

Build from the `spindle/` directory. The browser Linux must be built first
([browser-linux.md](browser-linux.md#building-the-images)). [`chrome/build.sh`](../spindle/chrome/build.sh)
refuses to run without it, and refuses a wasm-bindgen CLI whose version differs from the one
pinned in `embed/Cargo.toml`. Before building anything it also checks the manifest against the
Chrome Web Store's limits, and stops when `name` is over 75 characters, `short_name` over 12
or `description` over 132. It also needs the `wasm32-unknown-unknown` Rust target and clang,
which compiles SQLite for it (`sqlite-wasm-rs`). Build paths are remapped (`/src`, `/cargo`), so
the wasm names no directory of the building machine. Without a path, `build.sh` uses
`wasm-bindgen` from `PATH`; install the pinned one with
`cargo install wasm-bindgen-cli --version VERSION --locked` (`VERSION` from
`embed/Cargo.toml`'s `wasm-bindgen = "=VERSION"`).

```sh
chrome/linux/build.sh                         # the v86 Linux, into chrome/linux/dist
chrome/build.sh /path/to/wasm-bindgen         # the extension, into chrome/dist
chrome/build.sh /path/to/wasm-bindgen OUT     # or into another folder
```

`chrome/build.sh [WASM_BINDGEN_CLI] [OUT_DIR]` builds `spindle-embed` for `wasm32-unknown-unknown`
(since 0.1.10 with the workspace's `browser` profile, `cargo build --locked --profile browser`:
the release profile with fat link-time optimization and one codegen unit; 0.1.8 used
`--release`), generates its web glue into `OUT/web` (since 0.1.13 with
[`embed/glue.sh`](../spindle/embed/glue.sh), the one glue the kit and the tests are made of
too), optimizes the wasm with Binaryen's
`wasm-opt -O3` when one is found (since 0.1.10), and copies the extension files, the JS
clients (into `OUT/clients`), the native UI's `text.js` and `theme.js`, the icons,
`THIRD-PARTY.md` and (since 0.1.13) the GNU license texts it names (`OUT/licenses`), the
browser Linux (`OUT/linux`) and, with `SPINDLE_WASM_LINUX`, the wasm
Linux (`OUT/wasm-linux`; since 0.1.10 its files go into `OUT/linux/flat/` beside the v86
Linux's, where the files the two share are carried once, and its identity is worked out
again by `chrome/wasm-linux/identity.sh`). It writes `build.json`: the version, the sources'
commits (marked when they had changes), the tool versions (since 0.1.10 also `wasm_opt`,
null when none ran), the wasm's digest and each Linux image's identity, which Settings, About
shows. Environment variables:

| Variable | Default | Meaning |
| --- | --- | --- |
| `SPINDLE_LINUX` | `chrome/linux/dist` | The v86 Linux to carry (must contain `identity`). |
| `SPINDLE_WASM_LINUX` | unset | The wasm Linux to carry (`build-image.sh` output, or `chrome/wasm-linux/fetch-image.sh`'s: the image `image.json` pins, which releases since 0.1.10 carry). Without it, every command runs on v86. A wasm Linux whose Python differs from the v86 Linux's python3 is carried with a warning (they then share fewer files). |
| `SPINDLE_WASM_OPT` | `wasm-opt` on `PATH` | Binaryen's `wasm-opt` for the engine wasm (since 0.1.10; releases pin version 133). Without one the build says so and leaves the wasm unoptimized. |
| `SPINDLE_MAX_BYTES` | 73924608 (70.5 MiB) | Since 0.1.15: the build ends by weighing the package, every file's bytes by part, and fails past this budget. The Linux image is nine tenths of the package, so what an image's packages add shows here before it ships, and making the package larger is a change to this number, on purpose. |
| `SPINDLE_STORE` | unset | A nonempty value builds without `codex-signin`, checks the output contains no legacy Codex client/options, and sets `build.json.edition` to `store`; otherwise `source`. |

To load it:

1. Open `chrome://extensions` (in Edge, `edge://extensions`; in Brave, `brave://extensions`)
   and turn on **Developer mode**.
2. Click **Load unpacked** and choose the built folder.
3. Click the extension's toolbar button to open the side panel.
4. Give it a model: the panel's first screen offers a sign-in (ChatGPT), a model on this
   computer and a provider's key; each is Settings' own. Chrome asks for access to that
   provider's site.

Threads live in the storage of the extension's origin (OPFS and IndexedDB), not in the build
folder, so rebuilding does not touch them.

## Tests

The tests are in [`spindle/chrome/tests/`](../spindle/chrome/tests/). The ones that drive Chrome
use [`cdp.mjs`](../spindle/chrome/tests/cdp.mjs): Chrome over the DevTools protocol on a pipe, with
the extension loaded through `Extensions.loadUnpacked` and clicks and typing sent as real input
events. Its throwaway profiles use `--password-store=basic`, so Chrome never asks the desktop
keyring. Tests of the Linuxes themselves are listed in
[browser-linux.md](browser-linux.md#tests). See [testing.md](testing.md) for the project as a
whole.

| Test | Needs | Checks |
| --- | --- | --- |
| [`extension_real.mjs`](../spindle/chrome/tests/extension_real.mjs) | a build, `SPINDLE_BROWSER`; a key and `--provider`, or `--scripted`; optional `SPINDLE_BIN` | End to end through the panel in a fresh profile: page reading off and on, steering, a turn finishing with no panel open, Stop, Continue and Retry, Chrome killed mid-turn, moving to native Spindle and back (with `SPINDLE_BIN`), copies and deletes, no key in any bundle, bash in the browser Linux with Spindle calls, a granted site, a site's secret header (added to a script's request, redacted from what comes back, refused when the script sets it, never kept as text or in the thread, removed with the site), TypeScript, attachments and downloads, browsing tools, a host sandbox (with `SPINDLE_BIN`), and (scripted) Before acting (Ask asks and Deny does nothing; Auto asks only before Enter; since 0.1.7, Allow does nothing on a page reloaded since the question), a command stopped while it runs (kept as stopped with what it printed) and a reply going on after it, long threads, rewinds, compaction and, in a build with the wasm Linux, a plain `sh` command there. Since 0.1.13 (scripted): a screenshot reaching the model as a JPEG within 1568 pixels, a camera PNG attached to a message reaching it as one while the panel's bubble shows the message as written, and a command step's hover naming its Linux. Scripted with `SPINDLE_BIN` (and a host whose sandbox works), it also runs a thread on a Spindle host: Connect through the host's page, Run on my host, turns there (steering, Stop, Retry, a page tool this browser answers), the engine restarted mid-turn, the host out of reach and back, a Stop made offline that survives restarts and cannot stop a later turn, Bring back, a picture attached to a hosted message reaching the model (since 0.1.13), and a crash or reload at every step of both moves, leaving one live copy each time. `SPINDLE_ONLY=hosted` runs only that part; `SPINDLE_ONLY=browser` skips it. |
| [`signin_vault.mjs`](../spindle/chrome/tests/signin_vault.mjs) | a build, `SPINDLE_BROWSER` | Against scripted OAuth and ChatGPT-style services (no account): Sign in through a tab whose loopback redirect is caught and closed, the PKCE exchange, the row naming the signed-in account, Settings fitting a side panel's width, a refresh before the first turn, the token and its account header on the request; keys, sign-ins and a site's secret header sealed in IndexedDB and absent as text from the profile's files; a legacy text key sealed at engine start; a passphrase that locks, refuses a wrong passphrase and a secret header while locked, unlocks, relocks on engine restart, changes and comes off; a token endpoint that is down while the token is good, a refused refresh ending the sign-in, and **Forgot it** deleting the saved keys and secret headers while threads stay. |
| [`review_browser.mjs`](../spindle/chrome/tests/review_browser.mjs) | a build, `SPINDLE_BROWSER`; Node `node:sqlite` for the storage case | Permission/send ordering, camera permission, covered targets and unknown actions, reset rollback and backup cleanup, one copy per move, move and index updates sharing one strict IndexedDB transaction, Storage's Free, static and contained previews (templates, reparsing, WebRTC, resource hints and DNS netlog), version-scoped script/web choices, background task cards and stopped reports, and messages with files queued for the next turn; since 0.1.7, Word, Excel and PowerPoint files drawn as pages with nothing hidden shown (a damaged or renamed file refused, saying why), and in a tab and on the workspace page a PDF's tab becoming Chrome's viewer of it from the service worker, documents, an SVG without its namespace, an SVG that is not XML drawn as a page, and audio; since 0.1.13, links in a preview (a web link opening one tab while the frame stays, a workspace link opening its file, a page without scripts, a click the page stops, one it cancels, middle clicks, `window.open` on a click and at load; made-up clicks, keys and messages, a replaced `addEventListener` and a caller reached through a replaced event method all opening and printing nothing), links in Word, Excel and PowerPoint previews, a page that tries to print as it loads, a tab a thread's click opened from a workspace page closing with its turn, a part clickable only by the page's script listed and clicked, and a menu opened by `hover`. Since 0.1.15: a backup of everything written to a folder and restored into a fresh profile, keys only under the passphrase; Go on after a restart, with the alarm made only while a thread runs; the keyboard shortcut and the policy schema as Chrome takes them; a web link from a page kept offline asked first; Auto on a page in another language; a search pattern stopped after 2 seconds. |
| [`review_regressions.mjs`](../spindle/chrome/tests/review_regressions.mjs) | Node only | Engine operation ordering, resend preference reads and aborted transactions failing closed before Retry/Continue, malformed consent staying repairable in Settings, first-message/file recovery after preparation failures or Stop, reset rollback, early Stop, a turn stopped part way taking a reply (text alone) and Retry after a stopped step, page-step cancellation, Before acting (Full, Auto, Ask; allowed, denied, ended), site secret headers (names, values, HTTPS only, named to the package without their values), the themes (Dim and Dark, System as Light or Dim), the host `/v1` client (event stream parsing and resuming, commands sent again under their request ID, bundles in and out), Connect's PKCE and state, hosted turns and Stops surviving a lost answer or an engine restart, moves to the host and back cut at every step (one live copy each time), gateway redirect and buffer bounds, IPv6 address checks, dotted CDP request ids, the debugging-bar veto (for tabs vetoed at once, and for actions without the debugger), Before acting kept when site access is taken back, Return asked about as Enter, one action at a time per tab, cut-off actions answering unknown, a message with files waiting for the turn's end (kept on disk until its turn has taken it, restored at start, held, unless taken), a message stopped before its turn began coming back held, a message to a thread that takes none refused at once, the tab a question is about named and pinned, an unreadable Before acting asking, a script's question withdrawn when its command ends, icon buttons named Send asked about, moves rolled back after a lost first request and a refusal only a new key gets (never after a lost answer), a move back waiting on its own export, and a snapshot holding threads as they are when it answers; since 0.1.7, an allowed action held to the page, part or dialog its question showed, a task's page action going on after its parent's Stop, a message coming back only into its own thread's box, and the service worker's PDF address (only a thread's PDFs, its channel closed after each read); since 0.1.13, Space asked about as the click it is (not in a field, asked in a frame), `hover` never asked about under Auto, quoted true and false read as booleans and a loose `accept` dismissing, a host address refused over plain `http://` (no host change), this computer's own addresses in all their forms, names with no public address and IPv6 forms refused by the gateway, a screenshot's answer sent again without its picture to a host from before pictures, and a queued message going with its picture; since 0.1.14, `boot.js` in step with what it copies (`startEngine`'s offscreen document, the modules `panel.mjs` imports and theirs), and `engine-worker.mjs` naming every module it needs (so all are fetched in one round). Since 0.1.15: an organisation's policy held to on both sides (with a stand-in for managed storage, which a test browser cannot set); Auto's reading of a control in other languages; the transcript's record. |
| [`panel_long_run.mjs`](../spindle/chrome/tests/panel_long_run.mjs) | a build, `SPINDLE_BROWSER` | One long scripted turn in each theme (Paper, Light, Dim, since 0.1.13 Dark, and System in a light and a dark system): step groups, labels, Stop, Latest, the workspace page, label contrast. Since 0.1.15: a turn that reaches its step limit shows as paused, with both ways on, and continues; Show thinking and the Thought line; Save the transcript; the context gauge from the first turn, the model page's line and Compact now, and a gauge that drops after a compaction; a first run's ways in. |
| [`panel_steps.mjs`](../spindle/chrome/tests/panel_steps.mjs) | Node only | `steps.mjs` labels, tenses, retried failures, durations, a group's time on the clock (steps run at once counted once), scratch files; since 0.1.13, tabs marked in `list_tabs` named in later steps, and a `hover` step labelled Pointed at. |
| [`panel_tree.mjs`](../spindle/chrome/tests/panel_tree.mjs) | a build, `SPINDLE_BROWSER` | Large workspace trees: closed folders draw no descendants, single-child folder chains, counts and change marks, open state across redraws, filtering and next/previous navigation; draw timing and Light, Dim and (since 0.1.13) Dark screenshots. |
| [`engine_renew.mjs`](../spindle/chrome/tests/engine_renew.mjs) | build's `web/`, Node `--expose-gc` | Fresh wasm instance from one compiled module; old glue drops references, resident memory falls, fresh sessions work. Since 0.1.13 through the package's runtime (`createRuntime`, `drop()`), renewal after renewal, with one session kept through them all. |
| [`bundle_in.mjs`](../spindle/chrome/tests/bundle_in.mjs) | a build, `SPINDLE_BROWSER`, a `.spindle` bundle | Since 0.1.13: imports a session another host moved out (the one [`embed/tests/pack.sh`](../spindle/embed/tests/pack.sh) makes) through the panel and continues it. |
| [`linux_warm.mjs`](../spindle/chrome/tests/linux_warm.mjs) | Node only | Stand-in workers: wasm-only warming leaves v86 unstarted, commands start the Linux they need, and `onRun` identifies it; since 0.1.12, a plain command of a thread with network runs on the wasm Linux, and a compiled module reruns on v86 only in a workspace holding compiled code. |
| [`models_found.mjs`](../spindle/chrome/tests/models_found.mjs) | Node only | Since 0.1.14: providers' own lists read in each form (Codex, OpenAI, Anthropic, Kimi, DeepSeek), and servers on this computer looked at (Ollama, LM Studio, llama.cpp; stopped, refusing, something else answering), the Origin rule written only when it is not as it should be. |
| [`local_models.mjs`](../spindle/chrome/tests/local_models.mjs) | a build, `SPINDLE_BROWSER`; 127.0.0.1:11434 free (skipped otherwise) | Since 0.1.14, against a scripted Ollama that refuses an extension's origin: Look for local models finds it (its chat models, not its embedding model nor one without tools) and new threads use it; a thread talks to it without an `Origin`; once it stops, sending says so and sends nothing (also when a look begun while the message was written saw it running); an imported provider's own list adds the model its catalog lacked and goes with its key; with nothing chosen, a provider list's own provider that takes no key is used, not a server found beside it. Since 0.1.15: a llama-server that asks for a key (the field on its row, a wrong key, a rotated one), and a model swapped on the server. |
| [`vault_host.mjs`](../spindle/chrome/tests/vault_host.mjs) | Node only | Host token sealed apart, lock/unlock and reset, strict refresh writes, and a pending refresh racing sign-out, replacement (even with the same refresh token), lock or reset. |

**Scripted or real provider.** `extension_real.mjs --scripted` serves a scripted provider from
the test itself, needs no account and costs nothing. With `--provider ID` (and `SPINDLE_KEY`,
optionally `--model` and `--catalog FILE`) it sends real, billed requests to the endpoint the
catalog names. Headless Chrome cannot click through permission prompts, so the test's copy of the
build grants the provider's origin and the test page in its manifest. With `SPINDLE_BIN`, the
native leg uses that Spindle's own credentials for the provider (with `--scripted`, a home of
its own). Its work folder, whose
Chrome profile holds the key, is always removed; `SPINDLE_SHOTS=DIR` keeps screenshots.

```sh
node chrome/tests/review_regressions.mjs
SPINDLE_BROWSER=$(command -v google-chrome) node chrome/tests/review_browser.mjs chrome/dist
SPINDLE_BROWSER=$(command -v google-chrome) node chrome/tests/signin_vault.mjs chrome/dist
SPINDLE_BROWSER=$(command -v google-chrome) SPINDLE_BIN=target/release/spindle \
  node chrome/tests/extension_real.mjs chrome/dist --scripted
SPINDLE_BROWSER=$(command -v google-chrome) SPINDLE_KEY=... \
  node chrome/tests/extension_real.mjs chrome/dist --provider ID
```
