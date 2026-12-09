# Security

Spindle is experimental software, made to run for the person who sets it up. It is not a
multi-tenant service, an exactly-once remote execution system or a certified backup system. Run it only with
accounts, code and tools you are authorized to use. This page describes what the code
protects, how, and where its protection ends.

## Reporting a vulnerability

Use GitHub's private vulnerability reporting for this repository if it is enabled.
Otherwise open an issue that names the affected component without exploit details,
credentials, user data or session archives, and ask for a private channel before sharing
anything sensitive. Do not attach session databases or logs.

What a release fixed that matters to an older install is under **Security** in its
section of [CHANGELOG.md](CHANGELOG.md): update when a release lists one.

## Trust model

```mermaid
flowchart LR
    subgraph Trusted["Trusted: the operator's machine and account"]
        Operator["Operator"]
        Host["spindle process"]
        Creds[("Dext login store<br/>~/.dext")]
        Store[("Session stores")]
    end
    subgraph Confined["Confined where the platform allows"]
        Cmd["Commands and scripts<br/>the model runs"]
    end
    subgraph External["External"]
        Provider["Model providers"]
        Net["Internet, when granted"]
    end
    Operator --> Host
    Host --> Creds
    Host --> Store
    Host -->|"workspace copy,<br/>no credentials"| Cmd
    Host -->|"HTTPS"| Provider
    Cmd -.->|"only with network"| Net
```

The operator, the `spindle` process, its configuration and the user account it runs as
are trusted. Model output, and every command or script a model writes, is untrusted and
runs confined where the platform supports it. Providers receive what the session sends
them.

## Data at rest

- Session stores keep prompts, model requests and replies, files, app state, tool results
  and usage **unencrypted** in the session directory. The web UI host also keeps
  `host.sqlite`, uploads and a trash directory; native migrations keep a backup of the
  previous store. Schema 19-to-20 embedded migration is in place without a backup;
  store compaction removes free pages, not history. Deleting a session is not secure erasure.
- Do not put secrets or personal data into a session unless you accept that they are
  retained there and sent to the provider.
- Session directories, the host directory, `pairing.key`, API tokens and the Dext state
  directory should be private to the operator's account. On Unix, the store directory is
  created with mode `0700`, and a store directory that is a symbolic link or grants any
  permission to group or others is refused.
- A session bundle is checked whole before any of it becomes a session: its checksum,
  manifest, paths, every file's digest and every store. A native import
  (`spindle import-session`, stdio `import_session`, `POST /v1/threads`) unpacks it from
  its file into a staging directory made new beside the destination (never one already
  there, or a link; mode `0700` on Unix), checks each store where it lies in a
  transaction it rolls back, and only then renames the directory into place. A refused
  bundle leaves nothing behind. The embedded package checks a bundle in memory
  ([`bundle.rs`](spindle/store/src/bundle.rs), [`agent.rs`](spindle/store/src/agent.rs)).

## Credentials

- Native hosts read provider credentials from the Dext login store (`~/.dext`, or
  `$DEXT_HOME`) or the provider's environment variable **for each fresh send**. They are
  never written into a session store, `session.json`, a bundle or a receipt.
- `spindle login` reads a key from a prompt or from stdin when no key is given on the
  command line; prefer that over arguments, which shell history may keep.
- The login store's files are read only when owned by the user and not links. One that
  the group or others could write is refused (since 0.1.13 the credentials file too,
  which was repaired and trusted before); one they could only read is made owner-only.
  A web sign-in hands only an `http:` or `https:` address to the system's opener.
- The provider catalog contains public endpoints and public OAuth client identifiers.
  Those identifiers are not secrets.
- A model request, which carries the credential, goes over HTTPS, or over HTTP to this
  computer alone (a loopback address or `localhost`, which the client resolves to this
  computer itself). A provider at any other address is refused before its request is
  reserved, in both hosts, and so is the request that lists a provider's models. Before
  0.1.15 the native transport refused such an address only after the request was recorded
  as sent.
- A sign-in about to lapse is refreshed once: turns and processes that find it at the same
  time take turns (a lock beside the credentials file), and the one that waited uses what
  the file then holds.
- The embedded package asks the app for credentials when it needs them and never stores
  them. Spindle for Browser keeps provider keys and sign-ins sealed in the extension's own
  storage (see below) and sends each only to its provider.

## Command execution

Commands (`bash`, background jobs, `run_code` scripts) run over a private copy of the
workspace. Their changes return as a new workspace tree only through a receipt; a
background job's changes never return.

| Isolation | Linux | macOS, Windows |
| --- | --- | --- |
| `required` | bubblewrap sandbox; refuses the command if it is unavailable | refuses: namespace isolation needs Linux |
| `auto` (default) | sandbox where available, otherwise runs on the host and says so | runs on the host and says so |
| `off` | runs on the host | runs on the host |

- **The sandbox helper is pinned.** The Linux runner uses `/usr/bin/bwrap`, pinned to the
  SHA-256 of its bytes when the runner is first opened, and is used only after a trivial
  probe run succeeds on the host.
- **Grants are explicit.** Commands get no network unless the session's `network`
  setting is on, and the host Rust toolchain only with `toolchain` (read-only, with host
  directories named by `--source` mounted read-only beside it).
- **Host execution is not confinement.** A command run on the host can read and modify
  the user's files and reach the network. Rewind cannot undo effects outside the
  workspace, nor anything done with network access.
- **Cleanup.** With a delegated cgroup v2 subtree the Linux runner can prove a command's
  processes are gone and apply resource limits; without one, cleanup relies on process
  groups and is weaker against descendants that escape them. Windows runs commands in a
  job object that ends with the run.
- Code-mode scripts receive call descriptors and results, never the host's code policy,
  provider credentials or authority to choose an executable. HTTP grants are checked by
  the host: no user-info in URLs, exact scheme, host and port, a path prefix on a segment
  boundary, and redirects followed only inside the same grant.

See [docs/tools.md](docs/tools.md) for the full execution model.

## Recovery semantics

- Every effect is reserved before it is performed and recorded before it is used. An
  attempt without a record after a crash, a stop during streaming, or a dropped
  connection is an **unknown outcome**: the provider may have processed and billed it.
- `continue` never resends an unknown outcome unless the session's `resend_unknown`
  setting consents to it; `retry` sends it once more, explicitly. With consent, a dropped
  or unknown send is retried automatically up to three times, waiting 1, 2 and 4 seconds,
  and only when a rewind target exists. Each resend may be billed. Spindle for Browser
  enables this setting by default after 0.1.8, with an opt-out in Settings; it must read
  and apply that choice before a message, Retry or Continue. An unreadable or malformed
  choice or failed update stops before sending, rather than reverting to default consent.
  The choice is saved with strict durability; Settings stays available to repair it.
- A provider refusal (an HTTP error) is a known outcome; its retries are bounded and
  honor `Retry-After`.
- Effect ids are stable for a call across crashes and fresh after a rewind, but they are
  not globally unique across sessions. An app that runs side effects for app tool calls
  must deduplicate by **session identity plus call id**. Spindle does not make a third-party
  API idempotent.
- Dollar budgets on both hosts use the same [ledger](spindle/store/src/spend.rs)
  and refuse a request before it is sent when its worst case would not fit. They
  depend on catalog prices and conservative estimates, not exact provider billing.
  Anthropic one-hour cache writes are counted separately within cache creation and
  reserved at their higher rate when a request asks for that TTL.
  Before a budgeted send, the embedded host also recounts retained child stores after
  reopen; unreadable task spend fails closed
  ([embedded.md](docs/embedded.md#settings-and-limits)).
- The store relies on SQLite and the filesystem honoring flushes, and on one cooperating
  owner per session. Owner epochs fence store writes, not processes or remote receivers.
  There is no anti-rollback protection: restoring an old but consistent copy of a store
  silently drops later work.
- In a browser, the embedded package keeps a session's files in a pool of OPFS slots
  whose headers name them ([`opfs.mjs`](spindle/clients/js/opfs.mjs)). Each header
  carries a CRC-32 and a copy of its generation beside its path, in its first 512-byte
  sector for paths under about 470 bytes, and a rename first writes a record naming the
  slots it moves, which the next open finishes. A header cut short by a crash, or by a
  disk keeping only some of a write's sectors, is never read as another name: each file
  stays whole under one of its two names, and a directory is never split. (A file whose
  two names are too long for a record, thousands of bytes, renames without one; a
  header of it cut short is kept apart instead.) A rename that fails after its record
  stops the pool until it is opened again. A header damaged in another way keeps its
  bytes out of use until the app frees them (in Spindle for Browser 0.1.7 and later,
  Settings > Storage > Unreadable). This relies on OPFS honoring flushes; it is tested by
  replaying crash points in Node, not proven against power loss.

## Web UI host (`spindle serve`)

```mermaid
flowchart LR
    Browser["Browser"] -->|"HTTPS"| Proxy["Authenticating<br/>reverse proxy"]
    Proxy -->|"loopback"| Listener["127.0.0.1 listener"]
    Listener --> Checks{"Host and Origin<br/>checks"}
    Checks --> Access{"Access JWT<br/>when configured"}
    Access --> Auth{"Device cookie<br/>or bearer token"}
    Auth --> API["UI routes and /v1"]
```

- The listener binds loopback only. A request's `Host` must be `localhost`,
  `127.0.0.1` or the configured public origin's host, and state-changing browser
  requests must be same-origin.
- **Pairing.** The pairing key in the host directory only pairs screens. Pairing exchanges
  it for a random per-device token in an `HttpOnly; SameSite=Strict` cookie (`Secure` when
  the request came through the configured HTTPS origin). `host.sqlite` stores only each
  token's SHA-256, so one screen can be revoked without re-pairing the others.
- **API tokens.** `spindle token new NAME` mints a named bearer token for `/v1`;
  tokens can be listed and revoked. Prefer `token new NAME --runner` for a remote
  command runner: only `GET /v1`, `/v1/runner`, `/v1/run` and that token's run status
  and stop routes are reachable. Session, transcript and phone `/api` access are
  refused, including when it is supplied as a cookie
  ([`serve/v1.rs`](spindle/store/src/serve/v1.rs)).
- **Deadlines.** A request head must arrive within 10 seconds overall. Once
  authorized, its body has 10 seconds, or 2 minutes for uploads and `/v1/run`;
  trickled bytes do not extend those deadlines
  ([`serve/http.rs`](spindle/store/src/serve/http.rs)).
- **Remote access** must go through an authenticated HTTPS reverse proxy with
  `--origin https://HOST`. With `--access-team` and `--access-aud`, the host itself
  verifies the Cloudflare Access token on every request that arrived through the public
  origin: an RS256 JWT signed by one of the team's current keys, issued by the team, for
  that application's audience, and unexpired. A stolen device cookie alone does not pass.
- **Previews** use random, read-only grants expiring after 30 minutes, held only
  in memory. Scripts default off (`scripts: false`); true grants every page, a
  path only that page. A GitHub grant also permits scripts, even if `scripts` is
  false or omitted, and adds only API connections and avatar images. Every response
  has `Connection-Allowlist` for its token prefix (plus those GitHub origins),
  empty without a live token, and
  `X-DNS-Prefetch-Control: off`. Meta refreshes and resource hints are removed, however
  they are written: since 0.1.15 the page is read as a browser reads it (before, hints
  written in unusual ways were missed, and a page without scripts could still contact
  another site through one), and the cleaner is checked against Chrome's own parser on
  generated pages. An SVG or XML file, which is a document nothing cleans, is never sent
  as one: a navigation to it gets a page that shows the SVG as an image, or the XML's
  text. The check is made in Chrome; other browsers' parsers follow the same standard
  but are not tested.
  Where the browser enforces the allowlist, all other connections, including WebRTC,
  are blocked. `GET /api/preview/check` detects this; a `contained` grant checks
  again before running its page. Elsewhere **Run scripts** allows one page version
  on that device, and can disclose what the page shows: CSP alone is not an offline
  guarantee. Sandboxes never grant `allow-same-origin`, host cookies, storage or
  API access; forms submit nowhere. Features `preview_scripts` and
  `preview_contained` advertise the controls. See
  [`preview.rs`](spindle/store/src/serve/preview.rs) and [host.md](docs/host.md#previews).
- A credential that is not used lapses: a named token after 90 days, a paired screen after
  30. A command retried with a request ID the host no longer holds, which says it was
  first made longer ago than IDs are kept (a week), is refused rather than run again.
- The host's API is for the person who runs it and the screens and clients they pair; it
  does not separate tenants. Exposing the
  loopback port, a proxy misconfiguration, or a compromised process of the same user
  defeats these checks.

See [docs/host.md](docs/host.md).

## Self-edit and upgrades

- A model can edit Spindle's own source in a self-edit thread, but installing a build is
  the operator's decision. `spindle upgrade` requires a candidate to report its version
  and pass its own `doctor` on copies of the given sessions (child tasks included) before
  it is installed, and keeps the replaced binary for `rollback`. None of this proves the
  code benign: review it.
- A new binary migrates older stores when it opens them. Rolling back the binary does not
  roll back a migrated store; keep the migration backup until you are sure.

## Spindle for Browser

- Threads, credentials and files stay in the extension's storage. Requests go to the
  chosen provider, to sites a thread's network or scripts are granted, and to a relay or
  Spindle host only if the user configures one. Since 0.1.14 the engine also asks each
  provider that has a saved key or sign-in for its own model list (a `GET` beside its
  requests, with that credential), and, once the user allows it, looks at the model
  servers on this computer (Ollama, LM Studio, llama.cpp).
- Since 0.1.14, Spindle's own requests to `127.0.0.1` and `localhost` go without an
  `Origin` header (a `declarativeNetRequest` session rule, there only while Chrome lets
  Spindle reach those addresses), because Ollama refuses an extension's origin. The rule
  matches only requests the extension itself makes (its id as the initiator): a web
  page's requests to the same server keep their `Origin`, so no site gains a way past a
  local server's origin check. Any program listening on those addresses that Spindle is
  pointed at (a provider of an imported list) sees Spindle's requests without one.
- A model server on this computer that asks for a key has that key sealed like any other
  and sent only to that server, at the address it was saved for.
- Nothing more is kept of a model's thinking than a provider must be sent back, unless a
  thread's **Show thinking** is on; then what a server on this computer reasons is kept
  with the thread, to be shown, and never sent back.
- A backup (Settings, Storage) is a folder the user chooses, written by the browser's
  file picker: one file per thread and one for settings. Keys and sign-ins go into it
  only when the user types a passphrase for them, sealed under it; the passphrase is not
  in the folder. A thread's file holds everything the thread does (messages, files, what
  pages it read), unencrypted, as an exported `.spindle` file does: keep the folder as
  you would the threads. A restore takes a backup's settings in place of the browser's,
  and leaves one that is not as Spindle writes it as it is here.
- **Go on after a restart** is off until turned on. A thread it continues does only what
  **Continue** does: a request whose outcome is unknown is sent again only where **Send a
  cut-off request again** is on (the default; it may be billed twice), and otherwise
  waits for Retry. It asks for the optional `alarms` permission, used for nothing else, and
  waits for the user while keys are locked or after three tries within the hour.
- An imported thread arrives with its commands' network off, whatever it had where it
  came from, until the user turns it on.
- An organisation that manages its browsers can fix three settings by Chrome's managed
  policy (page reading off, page actions off, the least Before acting may be). The
  service worker reads the policy itself and holds to it where pages are acted on,
  whatever a thread or the panel says.
- API keys, browser sign-ins and the connected host's runner token are sealed at
  rest with AES-GCM, bound to their separate record ids (the host uses `:host`,
  not a provider id). The host URL is readable, never its token. Since 0.1.13 a new
  connection to a host (Connect, or a pasted token) is made only over `https://` or to
  this computer's own addresses, so the token does not cross a network unencrypted. By default the
  sealing key is a non-extractable key in the same profile: this
  keeps credentials out of the profile's files as text, but a copy of the whole profile
  carries that key too. A passphrase (Settings, Providers) wraps the sealing key with a key
  derived by PBKDF2-SHA-256 (600,000 rounds), so a copy of the profile made afterwards is
  useless without it; the keys are then unlocked once per engine start and held only in
  the engine's memory. Setting or changing it re-seals everything under a fresh key, but
  Chrome may keep earlier copies of the records (and of the device key) in its storage
  files until it compacts them, so replace keys at their provider if a copy made before
  could matter. A forgotten passphrase cannot be recovered; the only way on is deleting
  every saved credential. Code running in the extension while it is unlocked, or with the
  user's account on an unlocked machine, is outside this protection.
- Browser sign-in uses the authorization-code flow with PKCE and a random `state`. The
  `chatgpt-plan` route additionally checks an RS256 ID token against OpenAI's discovered
  keys, issuer, issued client, expiry and nonce, and requires the plan-use scope. The
  installation ID and registration (client ID, account subject and e-mail) persist across
  sign-out; they are not credentials, and remain readable outside the sealed vault.
  Sign-out attempts refresh-token revocation and reports when it cannot be confirmed;
  resetting locked keys cannot revoke tokens it cannot read. Source/GitHub builds also
  offer the legacy Codex sign-in; the store edition omits its built-in client and options.
  A pending refresh rechecks the current vault record before returning a credential:
  sign-out, reset, lock or replacement cannot hand the waiting request its old token.
  Saves are tracked independently of their values: saving the same credential again
  still supersedes the earlier refresh, including when that refresh fails.
  The panel catches the code and hands it to the engine; only the engine exchanges it and holds
  the tokens, and the panel never sees a token. Keys a former build kept as text are sealed
  when the engine starts, but Chrome may keep the old text in its storage files until it
  compacts them.
- Commands run in a Linux inside the extension, as an unprivileged user in per-command
  namespaces, without access to the computer's files or to Spindle's keys. The wasm
  Linux's files are shared by every thread's commands and read-only to them; from 0.1.10
  to 0.1.14 its top directory was not (a command could leave a file there that later
  commands of any thread would find and could run). Since 0.1.15 it is root's alone,
  set before every boot, and the tests check that a command can neither write there nor
  place a program there. A search pattern that takes more than 2 seconds on a text is
  stopped, in a worker of its own, so one cannot freeze the engine.
- A thread's network is off by default. When on and no relay is set, requests go through
  a gateway in the extension that refuses loopback, private and link-local addresses and
  local names, and refuses redirects whose target Chrome hides. Public names are checked
  first over Cloudflare DNS-over-HTTPS; a local answer is refused, and since 0.1.13 so
  is a name with no public address at all (one only a local network or VPN resolves),
  but failed or slow
  lookups pass and Chrome resolves names again, so rebinding remains possible. With a
  relay set, commands reach whatever addresses the relay allows.
- Page tools act in the user's real browser tabs with the user's sign-ins. What a thread
  reads of a page goes to its provider, and since 0.1.13 so does a picture it takes of
  one, and a picture the user attaches to a message, when its model takes images (a JPEG
  scaled to at most 1568 pixels; before, pictures stayed workspace files). A browser action
  already dispatched cannot be undone by Stop. Chrome's debugging bar shows while Spindle
  clicks, types, presses keys or answers a dialog on a tab; closing it stops every further
  action on that tab, including choosing, scrolling, moving and closing it, until page actions
  are turned off and on (reading it is not an action); a click or typing whose target is
  covered by something else is refused rather than landing on it; actions on one tab run one
  at a time. Under Before acting, an action the user allows (since 0.1.7) carries what
  the question showed: the tab, its site and Chrome's id for the page it shows (its
  address where Chrome gives none), the part of the page, or the dialog, which the
  question quotes. Full words, destination and the focused target must still match;
  numbers and punctuation are not ignored. Auto is the default on new installs, while
  older installs retain Full. Auto is a heuristic, not a guarantee that every sending
  action asks: it reads a control's words in English. Since 0.1.15, on a page that says
  it is in another language, or written in letters that are not English's, it asks
  before any button or menu item of the page's own, whatever it says (one that only
  opens, closes or switches something on the page, and a link, go unasked). Since 0.1.13 it also asks before Space pressed on a control that sends,
  and `type` presses Enter and `dialog` accepts only for a real `true`, as the question
  reads them (a quoted or loose value no longer acts unasked). The service worker checks these just before acting and refuses,
  doing nothing, once the page has reloaded or moved on, the part has changed, or
  another dialog is open ([`background.js`](spindle/chrome/background.js)).
- A saved key or sign-in is bound to the provider address it was saved for: importing a
  provider list that points that provider (or its token endpoint) elsewhere does not send the
  credential there.
- Previews of workspace pages cannot navigate their frame away. Since 0.1.13 a link
  the user clicks in one is opened by the panel or the file's tab (a web address in a
  new tab, a workspace file in a file tab), on the frame's word. The frame tells it only
  for the browser's own click events, with a key made for that frame and sent before
  the page is written in, which the page's scripts cannot read (the frame's script is
  strict, keeps its names in a block and takes its references before any page): a
  script's made-up click, key press or message opens and prints nothing. Since 0.1.15
  the frame also reads clicks, keys, elements and addresses with the browser's own
  methods, kept from before the page is written in: before, a page that redefined them
  could have a click on its text followed as a link of its choosing. And a page kept
  offline has that one way out, and an address can carry what the page shows, so a web
  address is shown whole and asked first (once for each site while the page is shown,
  every time for an address on this computer or the local network). The service worker
  sets an empty `Connection-Allowlist` for offline previews; scripts run without a
  choice only when that protection is detected. Otherwise static previews remove
  scripts and frames until the user allows that version. Choices bind the page,
  scripts and named data files, checked against workspace digests; changes ask again.
  Meta refreshes and resource hints, including those inside templates, are removed,
  DNS prefetch is off, and markup that cannot be safely reparsed is shown as text.
  **Load from the web** allows scripts and HTTPS connections under a separate
  allowlist. Allowed uncontained scripts can disclose page data despite CSP.
  Word, Excel and PowerPoint files (since 0.1.7; macro-enabled kinds too, whose macros
  never run) are read from their parts in the extension's page, within size bounds;
  they, and an SVG whose markup is not XML, are drawn as static pages in the same frame
  under the policy of a page without scripts: no script, frame, form submission or load
  from the web, and no link the browser would follow or look up by itself (since 0.1.13 a
  link to the web keeps its address for the user's click, which opens it in a tab).
  Sources: [`page.mjs`](spindle/chrome/page.mjs),
  [`documents.mjs`](spindle/chrome/documents.mjs),
  [`preview.js`](spindle/chrome/preview.js), [`background.js`](spindle/chrome/background.js).
- PDFs (since 0.1.7; Chrome 123 and later) are not contained like previews. A thread's
  PDF opens in a tab of its own as Chrome's own PDF viewer, served by the service worker
  at an address of the extension's that only its own pages reach: PDFs only, as
  `application/pdf` with `nosniff`, from workspace paths only, read from the engine over
  a channel open only while the worker asks. No Connection-Allowlist applies (the
  viewer's own interface does not load under one), so it behaves as a PDF downloaded and
  opened does. Probed in Chrome: a form the user submits from it posts with no cookies
  and an opaque origin, as from a downloaded PDF; a link clicked in it navigates the tab,
  which is why a PDF never shows inside the panel; and Chrome blocks the viewer in a
  sandboxed frame, so the preview frame cannot hold it. Treat a thread's PDF as any PDF
  from an untrusted source.
- A move durably commits its bundle before sealing and removes redundant OPFS
  stores only after reading the saved bytes back. Storage > Free checks older
  moved bundles whole before deleting sealed stores. A reset keeps the earlier thread as a recoverable version. Ordinary removal
  waits at least a week and three later completed turns and asks for confirmation;
  deleting the thread removes its earlier versions too. Strict IndexedDB commits and synced,
  checked store replacements reduce crash windows; they are not secure erasure or
  protection against an old profile copy ([chrome.md](docs/chrome.md#storage-controls)).

See [docs/chrome.md](docs/chrome.md) and [docs/browser-linux.md](docs/browser-linux.md).
