# Changelog

What each release changed, newest first. One version number names a whole release: Spindle
for Browser, the native `spindle` binary, and the embedded package. A release's notes on
GitHub are its section here (the release workflow reads it), with how to get and check the
files under it.

Spindle is experimental software: its formats and APIs can still change between releases.
Each section says what an older build can no longer read.

[Get Spindle on the Chrome Web Store](https://chromewebstore.google.com/detail/spindle-for-browser-open/magnkfhplfnlffohddokjkcmbkgacpch).
Store updates keep your threads automatically. GitHub releases and Store updates can
arrive at different times. [Moving from a ZIP?](docs/chrome.md#switch-from-the-zip)

## Unreleased

- First run now offers **Restore a backup** before provider setup. Storage explains
  when to move threads and which parts of a backup are encrypted.
- Both browser ZIPs include `INSTALL.txt`. The embedded package guide distinguishes
  the developer library from the browser extension.

## 0.1.15

2026-12-10

### Spindle for Browser

- **See the model's thinking, when you ask.** A thread's menu has **Show thinking**, off
  until you turn it on. On, a reply has a quiet **Thought** line that opens, and a step
  you open shows the thought that led to it. Off, nothing changes on screen and nothing
  more is stored. A model on your own computer (Ollama, LM Studio, llama.cpp) has its
  reasoning kept only while this is on, and it is never sent back to the model.
- **Save the transcript.** Also in the thread's menu: the whole thread as one Markdown
  file, with every message, the thinking a reply kept, each step's input and result in
  full, and what a compaction folded away. Its last line is a record (the revision and
  a SHA-256 of everything above it) that native Spindle checks against the thread's
  exported copy: `spindle log --check FILE`.
- **How full the context is, and compacting when you choose.** From a thread's first
  turn a small ring and a percentage sit beside the model, red from 85%. Click it, or
  **Compact now** on the model page, to compact the history between turns; it still
  compacts by itself when full. Every message stays in the thread.
- **Back up and restore everything.** Settings, Storage, **Back up…** writes a folder
  you choose: one file per thread and one for your settings. Keys and sign-ins go in
  only under a passphrase you type. **Restore…** brings them back in any install, which
  is also the way from a build loaded from a folder to another one.
- **Go on after a restart.** Off until you turn it on (Settings, Your instructions): a
  thread that was running when the browser or Spindle's engine stopped goes on by itself.
  A request that was cut off, which may have been billed, goes again only where **Send
  a cut-off request again** is on (it is, unless you turned it off); otherwise it waits
  for your Retry. Turning this on asks for the browser's `alarms` permission; nothing
  else uses it.
- **A first run that shows the way in.** With no provider set up, the panel offers
  three: sign in, use a model on this computer, or add a provider's key. Then three
  things to try.
- **A turn's step limit is yours.** A turn now pauses after 1,000 model requests (it
  was 500, fixed), says that nothing failed, and offers **Continue** and **Continue,
  and don't pause again**. The number is each thread's own, on its model page under the
  spend limit; 0 is never.
- **Models on your computer, further.** A server that asks for a key (llama-server
  with `--api-key`, LM Studio with authentication, a proxy in front of Ollama) has a
  field for it on its row. A model you swapped or removed on the server is never sent
  to under its old name. llama.cpp's own list of the efforts a model takes is used. A
  model with a small window gets replies within half of it and a history compacted to
  fit the rest.
- **Auto asks in any language.** Before acting's **Auto** asked before buttons that
  send, pay or delete by their English words. On a page in another language it now
  asks before any button or menu item of the page's own.
- **Pages.** Tabs a thread opened close once it has moved on (open, read, close, every
  cycle). With a thread's network on, `spindle http` reaches public sites as a plain
  request, and a Python script that fetches with `spindle.http` runs at full speed.
- **A keyboard shortcut** opens the panel: Alt+Shift+S (Control+Shift+S on a Mac),
  yours to change at `chrome://extensions/shortcuts`.
- **For organisations.** Three settings can be fixed by Chrome's managed policy: page
  reading off, page actions off, and the least Before acting may be.
- **Faster where it was slow.** A long stream of reasoning, and a long streaming
  reply, no longer slow down as they grow.

### Security

Found by an audit of 0.1.14 and fixed here. Update from any earlier version.

- **The wasm Linux's top directory** (0.1.10 to 0.1.14). A command could save a file
  in the top directory of the Linux every thread's commands share, where it stayed and
  could run like the image's own programs. It is root's alone now, checked at every
  boot.
- **Links out of a preview.** A page a thread made could redefine the browser's own
  methods so that a click on its text was followed as a link of its choosing. Clicks
  are now read with methods kept from before the page is written in, and a page kept
  offline asks, showing the whole address, before it opens one on the web.
- **Where a model request may go.** HTTPS, or HTTP to this computer alone, decided
  before the request is recorded as sent. A provider list can no longer point a
  provider at a plain-HTTP address elsewhere.
- **The host's preview cleaner** (native `spindle serve`). A page shown without
  scripts could still contact other sites through resource hints written in unusual
  ways, and SVG and XML files went around it. Pages are now read as a browser reads
  them (checked against Chrome's own parser on half a million generated pages), and SVG
  and XML are never sent as documents.
- **Smaller ones.** A search pattern that could freeze the background worker is cut off
  after 2 seconds. An imported thread arrives with its network off. `spindle diff` on a
  terminal writes control characters out. The Python client and the remote runner
  follow no redirects, so a token is never handed to another address.

### Fixes

- A first turn whose command was very long (or empty) could leave a thread that would
  neither continue, retry nor go back. It saves now.
- A reply that filled the model's window compacts the history and goes on, where it
  used to stop the turn. A turn whose replies were cut off four times in a row offers
  **Retry**, from before the first of them.
- A compaction you ask for is no longer followed by a second one on the next message,
  and the gauge shows the history as it is right after one.
- On Anthropic's API a reply cut off unfinished is asked to go on after a note that
  says so: a request there may not end with the model's own message.

### Native Spindle

- **No compiler needed on Linux.** Each release now carries the `spindle` binary for
  x86-64 and arm64 (glibc 2.35 or later). One line installs it, checked against its
  SHA-256, into `~/.local/bin`:
  `curl -fsSL https://github.com/SiliconState/Spindle/releases/latest/download/install.sh | sh`
- **`spindle init`** says what the machine has (whether commands can be sandboxed,
  whether a run's memory is bounded, which providers are ready) and what to run next.
  `spindle --dir HOST init --service` writes a systemd user unit for `spindle serve`.
- **`spindle compact`**, **`spindle log --full`** (the transcript) and
  **`spindle log --check FILE`**; `--max-steps N|none` on `new`, `say` and `continue`.
- `spindle version` now says the release's version (it said 0.1.0).
- Runs no longer need Linux 5.11: on an older kernel each open descriptor is closed
  to the run one by one.
- A host token that is not used for 90 days stops working, and a paired screen after
  30. A command retried after its request ID was forgotten is refused, not run twice.
- The phone UI shows the step-limit pause with its Continue.

### Embedded package and host API

- **Embedded package:** features `max_steps` and `show_thinking` (two session
  settings), `transcript` (`transcript(dir)`) and `compact_history`
  (`compactHistory(dir)`). `usage` adds `context`: how full the history is. A session
  whose commands have network may send a plain request to an address no grant covers,
  through the app's own `openRequest` option; without one none is sent.
- **Host API (`/v1`):** the same four features, with `GET /v1/sessions/:id/transcript`
  and the `compact` command, and `request_retirement`: a command may say when it was
  first made (`issued_at`), and one older than request IDs are held is refused
  (`request_id_retired`) instead of run again.

### Downloads

Release files no longer carry the version in their names, so one link is always the
latest: `spindle-browser.zip`, `spindle-linux-x86_64.tar.gz`,
`spindle-linux-aarch64.tar.gz`, each with a `.sha256` beside it, and `install.sh`. The
embedded package stays `spindle-embed-VERSION.tgz`, as npm names it.

### Compatibility

Stores stay schema 20 (21 once a step needs more than eight intents), as since 0.1.8. A
thread continued past its step limit after the limit was changed records a step that
0.1.14 and older cannot read; a thread whose limit was never changed opens in 0.1.14 as
before. The browser Linux boots once more after updating (its image changed with
Alpine's packages), in the background.

## 0.1.14

2026-12-01

- **Models from each provider's own list.** Once a provider has your key or sign-in,
  Spindle asks it for its model list and adds the models its built-in list lacks: a
  model released later is there the day your provider offers it. A new model is asked
  for as the model before it in its family is, but never at its price: its cost is not
  counted, and a thread with a spending limit refuses it, until a catalog states one.
- **Models on your computer.** Settings, Providers, Local, **Look for local models**
  finds Ollama, LM Studio and llama.cpp's llama-server at their usual addresses. Each
  becomes a provider that takes no key and costs nothing. Spindle's own requests to
  this computer go without an `Origin` header, through a session rule of the new
  `declarativeNetRequestWithHostAccess` permission.
- **A faster panel.** Reopening it takes about 34 ms, and opening it after the browser
  starts about 98 ms.
- **Newer defaults** for new threads; threads you have keep their model.
- **Embedded package:** `setFound` and `listModels` (feature `found_models`); a catalog
  entry may name the model it `follows`.

## 0.1.13

2026-12-01

- **A model sees pictures.** A screenshot a thread takes, and a picture you attach, go
  to a model that takes images, scaled to at most 1568 pixels on the longer side.
- **Links open.** A link you click in a page a thread made opens in a tab.
- **Pages.** `click` can only point (`hover`); `page_elements` finds controls that only
  a page's script makes clickable.
- **Dark** joins Paper, Light, Dim and System.
- **Safer defaults.** A new connection to your Spindle host is made only over
  `https://` or to this computer's own addresses. A command's network refuses a name
  that has no public address.
- **Embedded package:** attached to the release as `spindle-embed-VERSION.tgz`, which
  npm installs by its address.

## 0.1.12

2026-11-28

- Threads with network on use the wasm Linux too: a command goes there whenever it can
  run there, unless it may use the network or names a package directory the v86 Linux
  keeps.

## 0.1.11

2026-11-24

- GLM works again under Z.ai's own model names, with GLM-5.4 added and costs counted
  at Z.ai's published prices. Kimi Code keys work in the browser.

## 0.1.10

2026-11-23

- **The wasm Linux is in every release:** plain `sh`, Python 3.14 and ripgrep run at
  the machine's own speed, and the v86 Linux runs the rest.
- With page actions on, a thread reads, clicks, types into and pictures the pages it
  makes, in Spindle's own tab.
- A task whose files the thread changed too merges them where it can. Python has
  Pillow.

## 0.1.8

2026-11-07

- OpenAI's Sign in with ChatGPT, with ChatGPT (Codex) kept in the standard zip.
- Stores widen from schema 20 to 21 when a step needs more than eight intents (up to
  256); 0.1.7 and older refuse a widened store.

## 0.1.7

2026-11-03

- **More files open in place:** PDFs, Word, Excel and PowerPoint files, audio and
  video.
- **An action you allow is done only on what you were shown.**
- **Storage that holds through a crash:** the browser's file slots carry a check and
  record every rename first.
- Background tasks keep going when you stop a turn. A thread file over 1 GB is refused
  before it is read.

## 0.1.6

2026-11-02

- A review of 0.1.5: a message that waits for a turn to end is kept through a browser
  restart; Before acting asks about the right tab; closing the debugging bar stops all
  action on that tab; moves to and from your host are surer.

## 0.1.5

2026-11-02

- **Run on my host:** connect your Spindle host and move a thread there and back.
- **Before acting:** Full, Auto or Ask.
- **A site's secret header,** sealed with your keys and never shown to scripts.
- **Stop, then say what to do.** **Dim**, a dark theme.

## 0.1.0 to 0.1.4

2026-10-28 to 2026-10-31

The first releases of Spindle for Browser: threads that keep going with the panel
closed, a Linux inside the browser, page reading and page actions, sealed keys, and
(from 0.1.4) an optional spending limit per thread. Their pages are on
[the releases page](https://github.com/SiliconState/Spindle/releases).
