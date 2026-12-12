# Spindle for Browser

[Add to Chrome](https://chromewebstore.google.com/detail/spindle-for-browser-open/magnkfhplfnlffohddokjkcmbkgacpch) · [Install and update](https://siliconstate.github.io/Spindle/browser/#install) · [Moving from the ZIP?](https://siliconstate.github.io/Spindle/browser/#migrate)

Chrome updates a Store install in place. Threads stay in this profile without
an export. **Don't uninstall to update.** If you're switching from a ZIP, use
**Settings → Storage → Back up…** in the old copy and **Restore…** in the new
one. Check the result before removing anything. The two installs don't sync.

Spindle runs in a side panel in Chrome, Edge or Brave. Each thread is a session of
Spindle's embedded package (`embed/`), kept in the browser's private storage (OPFS).
You can connect directly to a model provider without a Spindle host or relay.
The instructions below use Chrome's names for the controls.

- **Threads keep going while the panel is closed.** They run in an engine Chrome keeps
  open in the background (an offscreen document's worker), not in the panel.
- **Your key stays in this browser,** sealed (AES-GCM) in the extension's own storage, and
  goes only to its provider. Add a passphrase (Settings, Providers, Passphrase, at least 8
  characters), and a copy of your Chrome profile made from then on cannot read your keys;
  you unlock them once each time Spindle's engine starts. The extension may reach a
  provider's site once you save its key (Chrome asks). No provider's site is written into
  the extension's permissions: providers come from a catalog, Spindle's built-in one or
  your own `~/.dext/providers.json` (Settings, Providers, Provider list, **Import
  providers.json**; **Use the built-ins** goes back).
- **Sign in instead of a key** where the provider has a browser sign-in: the provider's
  page opens in a tab, Spindle catches where it sends you back, and the engine keeps (and
  refreshes) the tokens, sealed like keys. **ChatGPT** is OpenAI's Sign in with ChatGPT
  (**Continue with ChatGPT**): your ChatGPT plan pays for the requests, which go to the
  OpenAI API. The first sign-in registers Spindle as your own app at OpenAI (you can rename
  it there) under an ID for this browser profile; Spindle keeps that registration, so
  signing in again (or after signing out) is the same app for the same account; signed
  out, **Use another ChatGPT account** registers anew. Spindle checks OpenAI's signature
  on the sign-in, that it is for this app and this attempt, and that you allowed it to use
  your plan; signing out also ends the session at OpenAI. Review and limit what Spindle
  uses of your plan at chatgpt.com/settings/usage (**Manage usage** on the provider's row
  and in the model page); a usage limit stops the turn, with no retries. Builds from
  source and the GitHub release zips also offer **ChatGPT (Codex)**, the sign-in through
  the Codex CLI's client and the Codex backend; the Chrome Web Store build
  (`SPINDLE_STORE=1 chrome/build.sh`) leaves it out.
- **Models from each provider's own list.** Once a provider has your key or sign-in,
  Spindle asks it for its model list (when you save the key or sign in, then once a day;
  Settings, Providers, **Ask now** asks again), with that same key and nothing else, and
  adds the models its built-in list lacks: a model released after this version is there
  the day your provider offers it. A new model follows the model before it in its
  family (the Sol that comes after `gpt-6.2-sol`, whenever OpenAI releases one, follows
  it): Spindle asks for it exactly as it asks for that model, whichever the provider, and
  it takes that model's efforts, limits and what it accepts, with what the list says on
  top (its context, pictures). Never its price: its cost is not counted until a catalog
  states it. A model name you type in the model box follows the same way. ChatGPT,
  signed in, lists what your plan offers: when that lacks the model new threads would
  use, they use the first your plan lists instead. A provider that gives no list keeps
  the built-in one, and a list goes with its key or sign-in when you remove it. A model
  that must be asked for in a new way (its release notes say) needs a Spindle that knows
  how; docs/MODELS.md is how any model is added, in a providers.json or in Spindle.
- **Local models: Ollama, LM Studio, llama.cpp** (servers on this computer), on Windows,
  macOS and Linux alike. Settings, Providers, Local, **Look for local models** asks
  Chrome once to reach this computer's own addresses (127.0.0.1 and localhost, any
  port), then looks at Ollama (127.0.0.1:11434), LM Studio (127.0.0.1:1234) and
  llama.cpp's llama-server (127.0.0.1:8080), and at any provider of an imported
  providers.json on this computer that takes no key. Each one running becomes a provider
  of its own, with the models it has (not embedding models), what each can do (pictures,
  thinking) and the context it runs with: no cost, no key unless the server asks for one,
  and Spindle sends nothing anywhere else (a model Ollama runs in its cloud is said to on
  its row, and, where Ollama is not signed in there, what signs it in). A server that asks
  for a key (llama-server started with `--api-key` or `--api-key-file`, LM Studio with
  Require Authentication on, a proxy in front of Ollama) says so on its row, which opens
  the field for it: Spindle looks at the server with the key at once and says whether it
  takes it. The key is sealed like any other, goes only to that server at the address it
  was saved for, and is changed or removed on the row; without the right one nothing is
  sent, and Send opens that field. With no key or sign-in set up, new threads use the
  server found (a provider list whose own provider takes no key keeps that one). An Ollama
  model that cannot call tools is not offered, and its row says so: Ollama refuses a
  request carrying tools for it, and every Spindle request carries them. From then on
  Spindle looks again by itself when the panel or the model page opens, and before sending
  to one (the look begins as you write the message, so Send does not wait for it): a server
  that is not running is said so, with how to start it, and nothing is sent; its models stay listed for when it
  is back. A model you took off the server, or swapped for another, is not sent to either
  (llama-server would answer as whatever it runs now, under the old model's name): Send,
  Retry and Continue open the model page on what the server has, and new threads start on
  that. An imported providers.json that names a provider of its own at llama.cpp's address,
  or one with a key at any of the three, takes that server's place in the lists: one
  address is one entry, and a thread on the one before is shown the way over. A provider of
  that file on this computer that takes a key has its row among the providers, and is looked
  at before a message goes just the same: not running, or without the thread's model any
  more, it is sent nothing. llama.cpp says which efforts its model takes (from the model's
  chat template), and those are the ones asked for: X-high where it has it, and for one it
  refuses the nearest it takes, which the model page names. Where a server says nothing of
  them, at most high is asked for, unless the providers.json states the model's
  `effort_levels`. Spindle warns of a model given too little context for Spindle
  (under 16K tokens: Ollama gives 4K on a machine with little memory unless Context
  length is raised in its settings, or OLLAMA_CONTEXT_LENGTH set), on its row and when
  sending to it. A model's window is the context it runs with while loaded (Ollama's
  own count), else what it last ran with (Ollama lets an idle model go), else what it
  was trained for, at most 32K; a reply takes at most half of it, and the history is
  compacted to fit the rest. Ollama refuses requests from a browser extension's origin unless told
  otherwise (OLLAMA_ORIGINS); Spindle's own requests to this computer go without an
  Origin header instead (a `declarativeNetRequest` session rule, there only while
  Spindle may reach this computer, matching only requests Spindle makes, so a web page's
  requests keep theirs), and nothing needs setting in Ollama (where that rule is not at
  work, the row says Ollama refused Spindle and what to set). A server on another
  machine of your network: import a providers.json naming it, at an https:// address
  (messages go over plain HTTP to this computer alone).
- **Current source versus releases.** This page describes the working tree. A zip from
  an older tag can differ; the product page keeps its download on the last published
  tag until a new release exists. The source/GitHub edition retains ChatGPT (Codex)
  alongside OpenAI's Sign in with ChatGPT; the store edition leaves the Codex client out.
- **bash, in a Linux inside Chrome:** threads run commands in Alpine Linux (bash,
  coreutils, Python 3 with pip and Pillow, Node with npm, git, curl, jq, ripgrep, the time
  zones) emulated by v86 in the extension, sealed off from your computer and from Spindle's keys. Commands run as
  an unprivileged user, each in namespaces of its own: a fresh /tmp and home each time
  (only the workspace is kept), its own processes (whatever a command leaves running
  ends with it) and, for a thread without network, a network of its own with nothing
  in it. Up to four commands run side by side (one per thread at a time, and one with
  network at a time), so a script waiting on its Spindle calls holds up no other
  thread. A thread's workspace stays in the Linux between its commands (for the eight
  threads that ran there last, up to 256 MiB): only files changed since its last command
  go in, and only files a command changed come back. Packages and caches a command
  installs (a `.venv`, `node_modules`, `__pycache__`, `.cache` and the like) stay in
  the Linux between commands too, but are no part of the workspace: never versioned,
  exported or shown as files, and gone for good when a command removes them or the
  Linux lets the thread's copy go. The Linux keeps the browser's
  clock. It boots once for each Linux image (about 17 seconds in headless Chrome in our
  measurements, its state saved included: its own kernel, booted straight onto its files
  with no boot image) and saves its state;
  Spindle does that in the background right after an install, or an update that brings
  a new image, then lets it go, so the first command that needs it resumes it. After
  that it resumes in under a second, and rests (giving its memory back) after ten idle
  minutes.
  Opening a thread that ran commands there in the last day starts it, so its next
  command rarely waits; a thread that only talks or reads pages leaves it, and its 512
  MiB, unstarted until a command needs it. Saving Browser under Commands run in, in a
  thread's model page, starts it too.
- **Memory given back:** wasm memory only grows, so a long thread or a large export
  leaves the engine at its peak. Once no thread has been at work or in use for half a
  minute, an engine that grew past 64 MiB starts a fresh copy of itself (sessions stay
  on disk; keys, the Linuxes and a connected host carry over) and the old copy's memory
  goes back to the browser.
- **A second, faster Linux for plain commands** (in every release, and in builds made
  with `SPINDLE_WASM_LINUX`, see Build and install; a browser that will not let its
  workers share memory, or three failed starts in a row, sends every command to the
  emulated Linux): Spindle's wasm Linux is Linux itself compiled to WebAssembly, with
  busybox `sh`, Python 3.14 (the emulated Linux's version, with the same standard
  library files, carried once for both) and ripgrep (the emulated Linux's version, without
  PCRE2: `rg -P` runs in the emulated Linux) and the same time zones, run at the
  machine's own speed with no emulator: in our measurements it boots in about half a second and runs
  plain shell commands 2 to 9 times faster than the emulated Linux, Python 3 to 25
  times. No switch: a command that is plain POSIX sh with programs it has runs there
  (each in namespaces of its own, on CPUs of its own, as the same unprivileged user),
  anything else runs in the emulated Linux, which also runs again a command the wasm
  Linux turns out to lack something for (unless it made a Spindle call). A command that
  names a package or cache directory (`.venv`, `node_modules`, `.cache`...: each Linux
  keeps its own, and pip, npm and curl fill the emulated Linux's) runs in the emulated
  Linux. The wasm Linux has no network: in a thread with network on, so does a command
  that may use it (a program that connects, such as wget, curl or git, or Python that
  does, in the command or in the workspace's scripts and modules it runs), and one the
  wasm Linux's missing network fails (a name it cannot look up, an address it cannot
  reach) runs again there. So does one that needs a compiled module pip put in the
  workspace, which the wasm Linux's Python cannot load.
- **Code mode through bash:** scripts in that Linux can ask Spindle for calls, each
  journaled as native `run_code` journals them (a call cut off is never sent again by
  itself; its error says `[may_have_run]`): from bash `spindle model PROMPT` (a model's
  answer), `spindle tool NAME JSON` (the page tools, an app's tools), `spindle search`,
  `spindle http URL`; in Python `import spindle` (`spindle.model(prompt)['text']`,
  `spindle.models([...])`, `spindle.tool(...)`, `spindle.http(url)`,
  `spindle.batch(...)`); in Node `require('spindle')`, or `import ... from 'spindle'` in
  `.mjs` and TypeScript (`node file.ts` runs it, types stripped). The model is told so,
  and does in one script what would take many tool calls. The `spindle` command is a
  small Rust program (`linux/command`), so a call from bash or Node costs the round
  trip, not a Python start in the emulator (about half a second). Models run on your
  key, as turns do; each command may make up to 128 calls (32 of them models). Calls
  from several processes wait their turn; `batch` and `models` run up to four together.
- **A thread's network** (off until you turn it on in the thread's model page, Network
  for commands): its commands reach websites through Chrome, with no server between.
  The Linux's network card ends inside the extension: a small proxy in the Linux
  (`http_proxy` and `https_proxy` are set for the command) opens HTTPS with a
  certificate from the Linux's own authority, made at its first start (its key never
  leaves it; commands trust it), and Chrome makes each real request with its own TLS
  and without your cookies. curl, git, pip, npm, Python and Node's own `fetch` work.
  Your computer and its local network are refused by address and name (localhost,
  names without a dot, names under `.local`, `.lan`, `.internal`, `.localdomain` or
  `.home.arpa`, and loopback, private, link-local, shared (100.64.0.0/10) and multicast
  addresses; a public name is looked up over DNS-over-HTTPS first, at cloudflare-dns.com,
  so Cloudflare sees each name a command reaches, and refused if any of its addresses is
  one of those, or if it has none there (a name only your local network or VPN knows).
  Chrome then looks it up again itself, so a name that answers otherwise
  the second time, or whose lookup fails or is too slow, is not caught). Redirects are refused: Chrome does not tell an extension where a
  redirect leads, so the gateway answers every redirect with an error (HTTP 502) rather
  than reach an unchecked address. Ask for the final public address directly, or use
  your own relay. A command without network reaches nothing. Chrome asks once for
  access to sites, the same access page reading uses. The model button in the box shows
  a globe for such a thread.
- **Or a relay you run** (opt-in, Settings, Relay): a WISP server address
  (`wisps://...`, such as wisp-js or epoxy-server) gives threads with network the whole
  internet through it, any protocol (ssh, git over SSH, databases), with the Linux's own
  TLS; names are then looked up over DNS-over-HTTPS (cloudflare-dns.com), only while a
  command with network runs. Spindle runs no relay of its own.
- **Sites scripts may call:** whatever a thread's network, a script can call a site you
  list in Settings, Sites scripts may call (an address prefix such as
  `https://api.example.com/v1/`; **Read it** allows GET and HEAD, **Read and change it**
  also POST, PUT, PATCH and DELETE). Chrome asks once for each. Requests are journaled
  like every Spindle call, carry no cookies and follow no redirect. With the thread's
  network off, anything outside a listed prefix (or a method it does not allow) is
  refused, naming what is allowed. With it on, `spindle http` reaches the other public
  sites too, as the Linux's curl does (never this computer or its local network, unless
  listed), as a plain request: no cookies, no secret header, up to 640 KiB back; a
  listed site keeps the access you gave it. Chrome
  sends it straight from the engine, with none of the emulated network between, and a
  Python script that fetches with `spindle.http` instead of `urllib` or `requests` runs
  in the wasm Linux, at the machine's own speed.
- **A site's secret header:** a site you list can carry one (its API token, as
  `Authorization: Bearer ...`, or a key header such as `X-Api-Key`), for an `https://`
  address (or one of this computer's own). It is sealed in the vault with your provider
  keys (a passphrase locks it too), and Spindle adds it to each request a script makes to
  that address and nowhere else. Scripts never see it: they may not set that header
  themselves, it is never journaled, and an echo of it in what comes back (headers, body,
  errors; as is, JSON-escaped, percent-encoded or in base64) reads `[redacted]` before the
  script or the thread sees it. A secret must be at least 8 characters (after a scheme
  such as `Bearer`), so it can be found in what comes back. Adding a listed address
  again updates it (leave the value empty to keep its header); removing the site
  removes it.
- **Run on my host:** in Settings, Your Spindle host, type its address (https://, a
  tunnel's say, or this computer's own: over plain http to another computer the host's
  token would cross the network unencrypted, so Spindle refuses it) and press
  **Connect**: Chrome asks to reach it, and your host's own page opens in a tab to
  approve this browser (it asks for the host's pairing key first if that tab is not
  paired). The browser connects under a name of its own ("Chrome on Windows" and a
  short code, kept in this profile). Connecting again under that name, after a reset
  say, the host's page names the threads the connection holds and asks again with
  **Replace**: that hands them to this browser and ends the old token's access. If a
  passphrase locks Spindle's keys, unlock them first: Connect is refused while they are
  locked. Once allowed (or with a `--browser` token pasted under Or paste a token),
  **Run on my host** in a thread's menu (not while a turn runs) moves its
  history and workspace there; the host supplies its model credentials, programs and
  required sandbox. If this thread's model is not signed in there, the move asks which
  of your host's models runs it. The panel still drives the thread and answers its page
  tools while the browser engine is open. Closing or restarting that engine does not
  stop the hosted turn. **Bring back to this browser** moves it back, first listing what
  must change for it to run here; a thread over 1 GB (your host says its size first)
  stays on your host, as it was, and says why.
  A move under way shows its step and picks up again after a crash, a restart or a lost
  connection; this browser keeps its copy until your host holds the thread, so nothing
  is lost if either side stops meanwhile, and the thread never runs in two places. A
  message whose sending was cut off is sent again as the same request, never twice; a
  page action whose outcome is unknown is not repeated by itself. The Connect token
  reaches only the threads this browser brought, your host's models and its sandbox,
  not your phone's threads. Bring back can finish here while your host is still
  removing its copy; another move of that thread waits until it has. If your host
  refuses to delete a thread or change its settings, the panel says so. A Stop for a
  turn on your host is saved and sent again after a restart or reconnection, and stops
  only that turn, never a later one; a host too old to stop one exact turn asks you to
  update it, and the Stop waits meanwhile. A new turn or move waits for that Stop. Stop,
  or disconnecting your host, also cancels page actions still waiting to be recorded or
  approved. Spindle checks threads on your host every 15 seconds. A move your host cannot
  import (a bundle it cannot read, a model it cannot use) rolls back, even after a
  retry; a move back waits, rather than ending, while its own earlier export still keeps
  your host busy; and a large thread comes back (its download is given time by its
  size).
- **Or only your host's sandbox for commands:** with your host connected, choose Host
  under Commands run in, in a thread's model page. To give this browser nothing more
  than that, paste a runner token from `spindle --dir HOST token new chrome --runner` in
  Settings, Your Spindle host (Or paste a token); a runner token cannot move threads or
  run their model turns.
- **Page reading** (the **Read pages** switch in Settings, Pages; off until you turn it
  on, when Chrome asks for access to sites): threads can list your tabs and read the
  page you are looking at with `list_tabs` and `read_page`, see its parts
  (`page_elements`: headings, links, buttons, fields, tables, each part to act on with a
  ref such as `kqm12`, which names a part of that page only; a part only the page's
  script knows is one, shown with a pointer cursor, as `clickable`) and its HTML (`page_html`,
  scripts and passwords left out). With page actions on, `read_page` with `scroll` reads
  a feed that loads as it scrolls in one call (down that many screens, each new line
  once). `read_page` and `page_elements` with `find` (words, or `/a pattern/`) give only
  the lines or parts that match, with a line's neighbours, however long the page. A file
  of the workspace open in Spindle's own tab (a report it made and opened for you) reads
  with `read_page` as it shows, its scripts run (a page, or a Word, Excel or PowerPoint
  file drawn as one), and the other page tools work there as on a web page (through
  Chrome's debugger, so with page actions on; without them `read_page` gives the file's
  text), so a thread checks what it makes there, not on another site; `read_page` there
  also says what the page's console said since it loaded (errors, warnings, uncaught
  errors), or that it said none. `screenshot`
  pictures the tab showing once you have let Spindle picture pages, and with page actions
  on any tab, a workspace page in Spindle's tab (that page alone), the whole page
  (`full_page`) or the page laid out at a set `width` (saved in the workspace, shown in the
  panel). A model that takes images sees the picture with the tool's result, scaled to at
  most 1568 pixels on its longer side; its newest three pictures stay in view, older ones
  are their result's text alone (to any other model a script can show one with
  `spindle model --image FILE`). While
  the switch is off, threads read nothing, not even a provider's site Spindle may reach
  for its key.
- **Screenshots of your own:** Capture this tab (the camera under the + in the message
  box) pictures the tab you are on and attaches it to your message (it shows with the
  message; the thread finds it in its workspace). A model that takes images sees the
  pictures you attach to a message (a screenshot, an image file; the first four, each
  scaled to at most 1568 pixels on its longer side), and goes on seeing them until you
  attach others; like a page's text, they go to your provider. The first time, Chrome asks to let
  Spindle picture pages (`<all_urls>`, which Chrome requires for a picture of a tab; it
  covers every site, so Chrome then counts site access as given too, while the Pages
  switches stay as they are). Settings, Pages, **Remove Chrome's site access** takes it
  back with site access (both switches go off; Before acting keeps its choice). A
  message sent while the thread's turn runs steers that turn, but a running turn takes
  text only: a message with a screenshot or other files waits in the message box (a line
  above what you type) and goes as the next turn the moment this one ends (Take back
  puts it in the box again). It is kept there, saying why, when the thread cannot take
  it then: an unknown outcome needs you first, or the turn did not finish and waits for
  Retry, Continue or Take back (a turn you stopped part way takes the text alone: send
  it without the files). It is saved in the browser's storage (IndexedDB), files and
  all, until the turn that takes it has ended: if Chrome or the engine stops first, it
  comes back when the engine starts, held ("Not sent (...)", with Take back), unless
  that turn had already taken it. Messages a turn ended before reading wait the same
  way, held ("Not sent (the turn ended before reading it)"), kept on disk, to send or
  take back. A message to a thread whose last turn did not finish, and takes no reply
  now, is refused at once, your draft kept: Retry, Continue or Take back first. A message
  that comes back (Take back, of a turn or of a message waiting for one, going back to
  before a message, a send that failed) goes into the box only while its own thread is
  open (the box is every thread's); if you are on another, it waits, saved in the
  browser's storage, files and all, and goes in when you open that thread (in this window
  or another, once), or goes with the thread if you delete it.
- **Page actions** (the **Act on pages** switch, off until you turn it on; turning it on
  turns page reading on too; Chrome's debugger, which Chrome does not offer as an
  optional permission, so the extension holds it and the switch decides): threads browse
  as you would, in your browser, signed in as you: `navigate` (an address, a new tab,
  back, forward, reload), `click` (or, with `hover`, only point at a part: a menu or the
  controls a page shows under the pointer), `type`, `select` (options of a list, or with
  `files`, files of the thread's workspace put in a site's file field as if picked in
  its dialog: by the field, its label or the button beside it; up to 10 files, 25 MB
  each and 40 MB together; never from a script or a task, whose files reach the thread
  only once they end), `press` (Enter, Escape, Control+a...), `scroll` (the page, or the pane under the middle of the window),
  `wait_for` (text or a selector), `dialog` (answer an alert, confirm or prompt),
  `close_tab`, `screenshot` of any tab (through the debugger) and `network` (record a
  tab's requests, list them, read a response, or the last one a filter matches; the
  page's own requests carry your sign-in, so a thread reads there the data a site loads
  for you, which the Linux's requests, sent without it, never get). The tabs a thread opens (`navigate`
  with a new tab, and tabs a page opens on its click, key or choice, such as a link to
  a new tab) close as soon as one of its steps works on other pages without using them
  (open, read, close, every cycle: the next step's start closes them; a step spent in
  bash or files, only thinking, or on page calls that failed, closes none; a task's go
  by that task's steps; a
  call that names one later is told it was closed so, and where it was), and any left
  once its turn is done and the thread rests. They stay after a
  stopped or failed turn (Continue or Retry may still need them) and while a message
  you sent meanwhile goes on from it or waits unread; a tab opened with `keep_open` (a
  page you asked to have open), one you pinned and a browser window's last tab stay too
  (a popup window a page opened closes whole). A background task's tabs close at a
  later turn's end once no task of the thread is at work, and deleting the thread
  closes them all. A file of the workspace opened in a tab for you stays, and so does a
  tab whose address Chrome does not show Spindle (your own new tab, opened just then, is
  never taken for one of its). While you write in Spindle's message box (it has the
  focus and holds text, or you typed in the last few seconds), a tab Spindle opens
  (`navigate` with a new tab, or a workspace file it opens for you) opens behind the one
  showing, so the box keeps your typing (Chrome gives the keys to a tab it shows); that
  thread's tools without a tab go on in it until you show it. A tab a page opens on
  Spindle's click (a link to a new tab) still opens in front. Clicks, keys and typing go through
  Chrome's debugger, so pages see them as real input; Chrome shows that Spindle is
  debugging a tab while it acts on it. A file dialog is your computer's, which Spindle
  cannot fill: a click on a file field or its label is refused, and one a click opens at
  once (a site's Upload button) is caught and not shown where Chrome lets Spindle catch
  it; one a page opens later reaches you.
- **A keyboard shortcut** opens the panel: Alt+Shift+S (Control+Shift+S on a Mac),
  which you can change at `chrome://extensions/shortcuts`.
- **For an organisation** that manages its browsers: three settings can be fixed by
  policy (Chrome's managed storage for this extension; `policy.json` is the schema).
  `PageReading: false` and `PageActions: false` turn those switches off for good, and
  `BeforeActing: "ask"` or `"auto"` is the least Spindle asks before acting (people may
  choose to be asked more, never less). What a policy sets shows as set in Settings,
  Pages and cannot be changed there; the part of Spindle that acts on pages holds to it
  itself, whatever a thread was told.
- **Before acting** (Settings, Pages): **Auto**, the default, asks you first before
  what sends or submits; **Full** acts without asking, the whole task start to end (an
  install from before Auto was the default keeps Full as it updates). **Auto** asks
  before: Enter
  (pressed, as Enter or Return, or after typing), a click on a submit button or one
  whose words say it sends, posts, buys, pays, deletes and the like (Space pressed on
  such a button counts as its click; inside a frame, where Spindle cannot see what has
  the focus, Space asks), accepting a page's
  dialog, and putting files in a file field (many sites upload them at once). A button
  counts by its words or by its accessible name, so an icon button named Send does, and
  Auto can miss one that sends under other words. Words are read in English (the
  commonest in other languages are known too, as a hint). Where a button's words cannot
  be read, on a page that says it is in another language or in letters that are not
  English's, Auto asks before any button or menu item of the page's own, whatever it
  says: it may send. One that only opens, closes or switches something on the page, and
  a link, go unasked there as in English. **Ask** asks before every click,
  keystroke, choice, file it puts in a field, page it opens, dialog it answers and tab
  it closes (looking, waiting, scrolling, pictures and the network log never ask). If Spindle cannot read your saved choice, it asks. The
  question shows above the thread's message box (Allow, Deny) and on its row in the
  list; a question about pressing a key, answering a dialog, closing a tab or moving a
  tab in place (to an address, back, forward, reload) names that tab (the one named, or
  the one you look at when it asks), and the action stays on that tab whatever you look
  at when you answer. An action you allow is done only on what the question showed you,
  checked just before it goes: a key, a move in place or closing a tab only while that
  tab still shows the same page (reloaded, moved to another site or on to another page
  since, it is not done), a click, typing or choice only while its part of the page is
  still what the question named (its role and name, its words with their numbers, so
  "Pay $10" becoming "Pay $10000" is not done, and where it leads: a link's address, the
  address a submit button sends its form to; a click's or an upload's question shows the
  words its name, cut short, leaves out, and a click's where it leads), a key only while the part that had the focus, when the page
  said which, still has it (Enter in another form is not done), and a dialog's answer
  only to the dialog the question showed, whose words the question quotes (the page itself where Chrome says which it
  is, else the same address). A question that cannot name the tab a key or a dialog's
  answer would go to is not asked: nothing is done. Otherwise nothing is done and the
  thread is told why, so it can ask again. A task's question says it is a task's. A
  thread waits up to ten minutes for your answer. Deny, no answer,
  or Stop: the action is not done, which the thread is told (a known outcome, not an
  unknown one); a script's action waiting for your answer is withdrawn when the command
  that asked ends. Stop ends the turn's own page actions and those of the tasks it waits
  for; a task running in the background goes on, page actions too, until its own Stop
  (or the thread is deleted, moved back, or its host changes). A thread on your host
  ends every page action at its Stop. While a page dialog Spindle saw is open, it keeps
  the debugger on that tab (up to 11 minutes), so your answer still reaches it. Opening a file of the
  workspace for you never asks.
- **Your browser's name:** in Edge, Brave or Opera, the panel and the messages it shows
  say that browser's name where they would say Chrome (its prompts, its debugging bar and
  its access to sites are that browser's). The page tools' descriptions threads are
  given keep saying Chrome; their answers and errors use your browser's name.
- **Files in and out:** attach files to a message (the + beside the box, or drop them on
  the panel; each file at most 25 MiB, 60 MiB a message) and they land in the thread's
  workspace. What a thread makes shows in the conversation as a card under the step that
  wrote it: a web page shows in a preview (its styles and pictures come from the
  workspace; it is a sandboxed page that cannot reach Spindle or your keys, and reaches
  nothing outside the workspace: no fetch, picture or script from the web, no form
  sent). On Chrome 152 and later its scripts run as it shows, still reaching nothing
  outside the workspace; on an older Chrome they stay off until you press **Run them**,
  a choice kept for that version of it (the page, its own scripts and the small data
  files they name, the only workspace files it may fetch; any of them changing asks
  again). **Load from the web** lets that version load over HTTPS (and run its scripts);
  **Go offline** takes that back. Markdown is drawn, pictures show, text and code show
  as they are. A PDF opens in a tab of its own, as Chrome's own PDF viewer (Chrome 123
  and later; its card and the workspace page offer it). A Word, Excel or PowerPoint file
  (`.docx`, `.xlsx`, `.pptx`, and their macro-enabled kinds, whose macros never run) is
  read in the browser and drawn as a static page, in the preview frame with nothing
  running: its text, headings, lists, tables, pictures, sheets (formulas saved without
  their results shown as formulas) and slides, with fonts and spacing only roughly and
  shapes as their text on a plain fill; charts and diagrams are marked where they were
  (said under it, as are pictures left out and sheets cut short); headers, footers,
  comments and speaker notes are left out; the download is the file. Audio and video
  play in a player. An SVG shows as a picture, given the namespace a picture needs when
  it was written without one; one whose markup is not XML is drawn as a page instead.
  Each card's name opens it in the workspace page, and its icon buttons
  show it here (the eye) or download it (their words in their tooltips). A Markdown
  file, document or picture a step writes shows itself below that run of steps while
  the turn works on it, one at a time (the next file written folds the one before; a
  picture stays beside the file after it), and folds three steps later, when the run
  moves on or when the turn is done, whichever comes first (one you are reading, scrolled
  up to it, waits until you have left it); a page does not show itself here (the thread
  opens it in a tab when it means to show it; the eye opens it below its steps). The
  thread's own notes (a `NOTES.md` or `notes.md` at the top of the workspace) never show
  themselves: their card sits folded inside the run, under the step that wrote them. A
  preview you opened or shut stays as you left it. An edit a step made shows, opened, as
  a diff: the lines it replaced
  tinted red, the lines it put there tinted green. The workspace
  is listed once, in a card folded until you open it, just above the last turn's final
  answer: as a tree whose folders stay shut until you open one (a folder holding only a
  folder shares its row, `lib/python3.14/site-packages`; each says how many files it
  holds and how many changed), the files that turn made or changed (by file tools or
  commands) marked new or edited, scratch files (such as `.txt`, `.py`, `.log`,
  `tests/`, `__pycache__/`) out of sight until you show them (the **Scratch** switch),
  with Download all (.zip); it has a page of its own in the panel (Workspace in the
  thread's menu, or a card's workspace button): its files to filter and open, one at a
  time with its preview, the files before and after it a click (or an arrow key) away,
  its path to copy, Download, and for a page, picture, PDF, document, audio or video
  Open in a tab of its own (a page or document there has **Print**, and Ctrl+P (⌘P)
  prints it too, not the tab around it; Chrome's print dialog also saves it as a PDF).
  With
  page tools on, a thread can open a file for you itself: `navigate` to
  `/workspace/NAME`. Downloads go through Chrome's downloads API (the `downloads`
  permission), which saves them even when the browser would hold back a download a page
  starts after waiting on something; a name Chrome refuses (`.env`, `con.txt`) is saved
  as `_env`, `_con.txt`.
- **A long run, readable:** a turn's steps (its tool calls) gather into a group whose
  one-line head says how many there were (Ran 31 steps), how many were done again and
  how many failed (as icons with numbers), and how long they took on the clock (steps
  that ran at once, such as a batch of tasks, count once); the running turn's group
  stays open (Step 3 of 3, its running step spinning with its time), and every group
  shuts when the turn ends. Each step is a row with an icon for its kind (a command,
  Python, a file, a folder, a task, tabs) saying what it does in plain words, in its
  tense (Running build_report.py, Ran build_report.py); a page step shows the site's
  icon and says what it did without the address (Read HTML, Typed into “Search”; the
  address shows on hover), and a command's step says on hover which Linux runs it, from
  when it starts (the wasm Linux, v86, or the one then the other; a panel opened later
  does not know). The same step done again and again in a row shares one row
  (Read HTML ×3, the times added; opened, each shows). A long group shows its last rows,
  the newest, under "N earlier steps" (running or done: the newest stay in sight).
  Opened, a
  step shows the picture it took, its input and its output a line each, and copy, view
  (all of both) and download. A failed step shows a red ✕, and an amber ↻ once a later
  step did it again. A message sent while a turn runs is a bubble of its own at the
  right (three lines of a long one, with an arrow for the rest), checked once the
  running turn has read it. The conversation follows a running turn down as it grows
  (a preview coming in, however tall, or the panel growing shorter does not stop that)
  until you scroll up away from its end; then Latest takes you back down, and so does a
  message you send; while
  a turn runs (and the box is empty) Send is Stop, a red square. An answer has a copy
  button; a table's short cells stay on one line (a wide table scrolls). Chrome's site
  icons come through its `favicon` permission.
- **The panel:** the thread list groups threads into Running, Needs you (a turn that
  stopped, failed or was cut off part way, waiting for Continue, Retry or Take back),
  Today and Earlier, each row showing its state as a shape as well as a colour (a
  spinner, a warning, a dot for a reply you have not read here) and what it is doing; a
  search filters them. A thread's header has its name (its menu) and model, what it
  spent (opening its limit) and Settings, with a thin bar beneath for what it spent
  against its limit. The message box's top row says how the thread stands (Working and
  for how long, its tasks at work, a report waiting) and holds the model button (model ·
  effort); its + opens Upload and Capture this tab. Settings and the model are pages of
  the panel, each with a back button.
- **Your instructions:** what every thread should keep to (Settings, Your instructions):
  new threads start with them, others take them before their next message.
- **What a thread knows of its setup:** before each message it takes (Retry and
  Continue keep what its turn started with), a thread here is told its model and effort,
  where its commands run and their network, its spending limit, page reading and
  actions with Before acting, and the sites its scripts may call, and that it cannot
  change them and should ask you. This sits in its instructions and changes (missing a
  provider's prompt cache once) only when one of these does; a thread moved to your host
  or a file leaves it behind.
- **Settings, About:** the version and what this build is made of (to name in a report
  of a fault), **Open in a tab**, and **Restart engine** (running browser threads are cut
  off and can be retried; threads on your host keep running). **Settings, Commands**
  shows how each Linux and the network stand. A thread's menu (its name in the header)
  renames it.
- **The model page** (the model · effort button in the box): whether a change is for
  this thread or for new threads; providers and models in lists you can filter (a model
  the list does not have can be typed), each model with its context, pictures and price
  from the catalog; the effort, from the levels that model takes, each said as what it
  sends (none chosen leaves the model's own default, which the page names: DeepSeek's
  thinking off, a Claude model's adaptive thinking); where commands run (a choice that
  cannot be made says why, with a link to set it up); and their network; whether it may
  start tasks; and a spending limit in US dollars (for new threads too), with what the
  thread spent so far (the same ledger a Spindle host keeps: a request that could pass
  the limit is not sent; raise it and Continue). Back leaves without saving.
- **Tasks** (off unless switched on in the model page): a thread can start tasks,
  threads of its own that work beside it in their own workspace and report back. Each
  shows as a one-line card below the step that started it: working (its steps and time,
  Stop, what it does now on hover), done, stopped or failed; opened, what it was asked
  and its answer. The box's top row counts the tasks at work (to the first's card), and
  says when a report waits for the thread's next turn (Continue reads it in). A turn
  that makes 1,000 model requests pauses there ("Paused at its step limit", under Needs
  you): nothing failed, it is a check on a turn going in circles or running on past what
  was asked. **Continue** gives it as many more, and **Continue, and don’t pause again**
  goes on with no such pause for that thread (there is nothing for Retry to send again).
  The number is each thread's own: on the model page, under the spend limit, "A turn
  pauses after 1,000 model requests" opens a field for another number, or 0 for never
  (for this thread, or for new threads). A turn
  waits for its tasks before it ends ("Waiting for its task"); Stop then stops the
  waiting, not the tasks. A task's report shows as the task's, folded; one that stops
  (or could not go on, saying why) tells the thread so, and the thread goes on. Their
  spend counts against the thread's limit. A finished task's files come with its report:
  what it wrote, removed or linked in its own workspace (against the files it began
  from) goes into the thread's workspace as the report is read, and the report counts
  them. Not where the thread changed the same path since the task began (the report
  names the paths; those files stay in the task's own workspace, to be read from it),
  nor past 64 MiB or 8,192 paths at once, nor from a task started with `files:
  "discard"`, nor from one that stopped.
- **Stop, then say what to do:** Stop while a command runs ends it, and the thread keeps
  it as stopped by you, with what it printed: it never runs again, not even on Continue.
  Then type a reply, as you would after any answer ("skip that, do X"): the turn goes
  on, and the model reads that you stopped the step, then your reply. Stopping is a way
  to steer. Continue lets the model decide what to do next; Retry asks it again from
  before that step (a step of the thread's first request starts the turn over); Take
  back returns your message to the box. A reply goes alone: files wait for the next one.
  Stopped while the model writes, a reply makes its request again with your message read
  first (the cut request may have been billed, and counts so). Stopped before its
  message went out (while it waits to start), a turn leaves the thread as it was, and
  the message comes back held ("Not sent (you stopped its turn before it began)"), with
  Take back.
- **Durable:** a turn cut off by closing Chrome, a crash or Stop says so; Retry sends the
  cut request again (Continue goes on when Spindle knows where it stopped). A turn whose
  replies were cut off unfinished four times in a row (or stopped by the provider's
  content filter) offers Retry, which asks again from before the first of them, and Take
  back; it has nothing for Continue to go on from. A turn that
  stopped before it finished (a provider refusing the key, say) can also go on with
  another model or effort (the model page, **Go on with this**: see Changing the model of
  a stopped turn, below), or be taken back (its message returns to the box). A thread
  found in storage without its entry in the list (an index entry lost to a power cut,
  say) is listed again as "Found again", never deleted; rename it from its menu.
- **Going back:** the back arrow beside any of your messages takes the thread back to
  just before it, conversation and workspace together, and returns the message (and its
  attachments) to the box to change or send again (stop a running thread first; what its
  commands did outside the workspace, on the web say, is not undone). What came after
  stays in the thread's record. (A thread started with another thread's files keeps
  them: its first turn can be started over, but not taken back alone.)
- **Long threads:** when a thread's history outgrows what its model takes, passes its
  **Compact history past** limit (below) or grows to thousands of messages, its earlier
  part is folded into a summary the thread's own model writes (one request, on your key;
  if it fails, a shorter digest Spindle makes stands in), and the thread goes on from
  it. While the summary is written (it can take as long as a reply), the conversation,
  the bar and the thread's row say the history is being compacted; then the
  conversation says so where it happened, shows the summary, and shows the
  earlier messages themselves when asked (and hides them again on the same button).
  Before a summary is asked for, the long tool results of the part it would fold (pages
  read, files, outputs) are cleared, each to a line saying what it was; when that alone
  makes room, no summary is written. A long thread opens on its last turns, at most 30
  holding at most 120 steps between them (the last turn whole; the rest on a click),
  and a turn's end draws only that turn again. To start clean, the
  thread menu's **New thread with these files** starts a thread with this one's
  workspace and none of its conversation (its model too, to change in the model page).
- **A first run:** while no provider is set up, the welcome text ends with the ways to
  give Spindle a model: a sign-in where a provider has one, **Use a model on this
  computer**, and **Add a provider's key** (each is Settings' own). Once one is set up
  it offers three things to try, which go in the box to change or send.
- **The model's thinking, when you ask for it:** a thread's menu has **Show thinking**,
  off unless you turn it on. Off, nothing of the model's thinking shows and none is
  kept beyond what a provider must be sent back. On, a reply has a quiet **Thought**
  line above it that opens, and a step you open shows the thought that led to it (all
  of it with the eye, beside its full input and output), as a turn runs too. What most
  providers return of their thinking is in the thread already; a model on your own
  server (llama.cpp, Ollama, LM Studio) has its reasoning kept with the thread only
  while this is on, which makes the thread that much larger, and never sent back, so it
  takes none of the model's window.
- **The thread whole, as a file:** **Save the transcript** in a thread's menu downloads
  it as Markdown: every message, the thinking a reply kept, each step with its whole
  input and its result in full, and what a compaction folded away (read from before it).
  Its last line is its record: the revision it is of and the SHA-256 of every line above
  it. Someone you send it to, with the thread's exported copy, can check that it is that
  thread's, unaltered (`spindle log --check FILE`, in native Spindle).
- **How full the context is:** from a thread's first turn, a small ring and a
  percentage show beside the model in the box (in the danger colour from 85%): the
  larger of what the provider counted at the last reply against the model's window, and
  the history's size against where it compacts. (Right after a compaction only the
  second is shown: the provider's count was of the history before it, and comes back
  with the next reply.) Once full, the history compacts by itself;
  compacting sooner is a choice (each request carries the whole history, so a long one
  costs more). Clicked, the gauge says what it counted and offers to compact the history
  now, as it compacts by itself (old tool results cleared where that is enough, else one
  request to the model for a summary; a thread with too little to fold is told so and
  left as it was). The model page says the same in a line under **Compact
  history past** ("Now 84K of 200K tokens at its last reply, 33% of the way to
  compacting."), with **Compact now** beside it at any time between turns.
- **Go on after a restart** (Settings, Your instructions; off until you turn it on): a
  thread that was running when the browser or Spindle's engine stopped goes on by itself
  when it starts again. What it did stays; the request that was cut off (its outcome is
  unknown: it may have been billed) goes again only where you chose **Send a cut-off
  request again**, and otherwise waits for your Retry. Threads cut off together go on
  side by side. One that went on by itself three times within the hour and is cut off
  again waits for you, and so does every one while your keys are locked. Turning it on
  asks the browser's leave for alarms, with which Spindle looks every minute whether
  its engine is gone while a thread runs; without that leave a cut-off thread still
  goes on when the browser starts or the panel opens.
- **A backup of everything** (Settings, Storage): **Back up…** writes a folder you choose
  with one file for each thread that rests in this browser and one for your settings
  (pages, your instructions, sites, an imported provider list, how the panel looks).
  Your keys and sign-ins go into it only when you type a passphrase for them first, and
  then sealed under it: the passphrase is not in the folder, and without it they cannot
  be read. **Restore…** brings a backup's threads back (those not here already, under
  their own names and dates), puts its settings in place of this browser's, and takes
  its keys in when you type the passphrase; the engine restarts at the end. A setting
  in it that is not as Spindle writes it (a file changed by hand, a provider list this
  version does not read) is left as it is here, and named. A thread on
  your host stays there, and your host's connection is not in a backup: connect again
  from the browser you restore into. This is also how threads get from a build loaded
  from a folder to the one from the store, which keeps its own storage.
- **Moving:** a thread moves into a `.spindle` file (Thread menu, Move to a file) and
  continues in native Spindle (`spindle --dir DIR import-session FILE`), or in Spindle
  in another browser (Import a .spindle thread; up to 1 GB, as bringing one in holds it
  about three times over in the engine's memory). Native Spindle's `export-session FILE`
  moves one back. The moved copy keeps the file (Save the file again) until you delete
  the thread, or until Settings, Storage, **Save and free** has saved it whole
  to your Downloads, so a save you cancelled loses nothing; once Spindle has kept the
  file in this browser's storage (a strict IndexedDB commit) and it reads back as
  written, it is the thread's one copy here (the store it left goes, all but the note of
  where it went). Export a copy leaves the thread here. A thread leaves without the page
  tools (a native host could not answer them) and, where it had the file tools, with
  native's full tool set (code mode's `run_code` too) run in the native host's own
  sandbox; the thread in Chrome keeps its own settings. Imported, a thread gets the page
  tools back, and one from a native host changes what Chrome cannot do (its commands
  move to the browser Linux, keeping the network they had; the Rust toolchain and host
  folders go, a dollar budget stays): the panel lists those changes and keeps the thread
  only if you say so, before anything runs.
- **Deleting:** Delete in a thread's ⋯ menu in the list (or Delete this thread in its
  menu) removes it and its workspace from this browser after a moment to Undo it
  (closing the panel deletes it then); stop a running thread first. A thread on your
  host is deleted there too (not while it moves). Bring a thread back from your host
  before moving it to a file or starting a new thread with its files.
- **Storage:** Settings, Storage lists what Spindle keeps in this browser, largest
  first: each thread, the Linux snapshot v86 resumes from, and everything else
  (settings, keys, the browser's own bookkeeping). Each row gives its size, a line of
  what it holds (a thread's history, its tasks, first attempts, free space inside, or
  its file), a bar of its share, and at most one action beside that line; what is done
  less often is in its ⋯ menu.
  - **Free N** beside a thread compacts its store and its tasks' (a copy written beside
    it with VACUUM INTO, synced, checked whole, then renamed over it: a crash leaves the
    store or the copy whole), while no thread or background task is at work (it holds
    the engine for its seconds). Beside a moved thread that still has its sealed store
    (one moved by an earlier version), it frees that store once the thread's file checks
    whole. The **Free N** button at the bottom does both for every thread, and nothing
    else.
  - **Free tasks…** (⋯) saves the working copies of a thread's finished tasks
    (each task's own steps and workspace) into `.zip` files of about 1 GiB each in your
    Downloads, each task a `.spindle` file that imports as a thread of its own, and
    removes each batch here once Chrome has its file whole. Each task's answer and the
    files it gave stay in the thread, and what it spent stays counted against its limit.
    A task still running is not freed; one freed this way, a stopped one included, never
    runs again. The remains of a task that never began (storage ran out as it started:
    a store with no steps and no record) are listed as such and freed without a file,
    and never stop the task above them from being saved and freed.
  - **Move to file…** (⋯) is cold storage for a thread you are done with for
    now: it moves into a `.spindle` file saved to your Downloads, and its copy here goes
    only once Chrome says the file is complete and whole on disk. (The thread menu's
    **Move to a file** keeps the file in this browser.) A save that fails or is cancelled
    leaves the thread moved with its file still here, and **Save and free…** (⋯)
    tries again; it does the same for any moved thread whose file is kept here.
    Import the file to go on with it, here or in native Spindle.
  - **Remove first attempts…** (⋯): a thread whose first request was tried again keeps
    the first attempt aside (its unknown request on record); this removes it, after
    asking (what it may have cost stays counted).
  - An **earlier version** is a thread as it was before it started afresh (its first
    turn started over or taken back), shown beneath the thread ("As it was on …") with
    its whole copy kept. **Open** brings it back as a thread of its own (the copy stays
    kept). **Remove** shows once a week has passed and the thread has finished three
    more turns (counted in the history it holds now, so a compacted history can keep it
    longer; a thread on your host or moved into a file, whose history is not here, waits
    out the week alone), and asks first; deleting the thread deletes it too. Moving a
    thread into a file leaves its earlier versions here.
  - **Remove** beside the Linux snapshot takes it away: the next command for v86 boots
    it afresh (under a minute).
  - **Unreadable** shows only if a file's name in storage was found damaged (not
    something a crash leaves: every rename and delete is finished or undone whole). Its
    bytes are kept apart and never reused; they may be a thread's, so only its own
    **Remove** takes them, after asking, never the button at the bottom.
- **Changing the model of a stopped turn:** a turn that stopped before it finished (a
  provider out of credit, a failed connection, a reply that could not be read) goes on
  with the model, effort or settings the model menu now says (**Go on with this**):
  from just before its newest model request when it has one, so what the turn did stays
  and only the request that stopped goes again; else that turn starts over from the end
  of the turn before (your message, and its files, sent again; earlier turns stay, and
  the attempt stays in the thread's history). Only a thread's first turn starts afresh,
  and the thread as it was is kept as an earlier version. While a background task of
  the thread is still at work its earlier turns cannot be gone back to: the menu says so
  and changes nothing. A thread on your host goes on the same way there, except a first
  turn, which cannot start afresh on your host: bring the thread back first.
- **Compact history past:** the model menu's limit, in thousands of tokens (16 to
  100,000), past which a thread's older turns fold into a summary even when the model's
  window is larger (new threads 256K; empty: the window alone). It is reckoned from the
  history's size, so folding usually comes somewhat before the provider would count
  that many. A long thread otherwise sends its whole history with every request. The
  folded messages stay in the thread's history. The summary ends with the workspace as
  it stands (how many files, the top level, and the start of a `NOTES.md` when the
  thread keeps one), so the model goes on knowing what it has.
- **Long page reads:** a page read (`read_page`, `page_elements`, `page_html`) over
  32,000 characters keeps its start in the conversation and the whole result in the
  workspace under `.pages/` (for a thread with file tools): every later request would
  send it again, so the model reads or searches the file instead.
- **Appearance:** the native UI's Paper, Light, Dim, Dark or System (Light or Dim as
  the system is) theme, with a Textured or Plain background. Dim is the soft dark theme,
  a warm charcoal; Dark the deep one, a neutral near-black with Dim's accent (to Dim what
  Light is to Paper; a panel that chose the old, greener Dark gets this one).

## Build and install

From the `spindle` directory, with the pinned wasm-bindgen CLI (see `embed/`) and Rust's
`wasm32-unknown-unknown` target. The Linux is built first (curl, npm, xz, Rust
with its `i686-unknown-linux-musl` target (`rustup target add i686-unknown-linux-musl`)
and user namespaces; no root, no Docker; where AppArmor restricts unprivileged user
namespaces, as on recent Ubuntu, allow them first; downloads are pinned by version and
checksum, and Alpine packages are the branch's current ones, checked against its
signing keys). A download that stops arriving does not hold the build for good: curl
ends a transfer that gives no byte for a minute and tries again, and a package install
that stands still for three minutes is begun again from the minirootfs, three times
before the build fails (`chrome/linux/alpine-root.sh`). The build ends by
weighing the package, every file's bytes by part, and fails past its budget (70.5 MiB;
`SPINDLE_MAX_BYTES`): the Linux image is nine tenths of it, so what an image's packages
add shows here before it ships, and making the package larger is a change to that number. It builds its own kernel
(Alpine's virt configuration with
`chrome/linux/kernel.config`, about a minute and a half on 24 cores) and compresses the
image's files with zstd, both in an Alpine root of their own, so the same compilers are
used wherever it is built:

```sh
chrome/linux/build.sh                                 # into chrome/linux/dist
chrome/build.sh /path/to/wasm-bindgen                 # into chrome/dist
chrome/build.sh /path/to/wasm-bindgen /mnt/c/Users/YOU/spindle-chrome   # a Windows folder, from WSL
```

`chrome/build.sh [WASM_BINDGEN] [OUT_DIR]`: the first defaults to `wasm-bindgen` on your
PATH; OUT_DIR (default `chrome/dist`) is emptied first, so give it a folder of its own.
`SPINDLE_LINUX=DIR` builds with a browser Linux other than `chrome/linux/dist`
(`chrome/linux/build.sh` takes that DIR as its own argument). The engine wasm is built
with the `browser` profile (link-time optimization of the whole program) and then
optimized by Binaryen's `wasm-opt` (`SPINDLE_WASM_OPT=/path/to/wasm-opt`, else one on
PATH; releases pin version 133): about a quarter smaller and as fast or faster. Without
one the build says so and leaves the wasm as Rust made it.

The build stops when the manifest's name is over 75 characters, its short name over 12
or its description over 132: the Chrome Web Store refuses those.

The wasm Linux is built separately (its kernel, then a toolchain from source: about half
an hour, once; it needs clang, cmake, git, make, wabt's `wasm2wat` and rustup; see each
script's header in `chrome/wasm-linux/`) and carried with `SPINDLE_WASM_LINUX`. Its
Python must be the version of Alpine's python3 in the browser Linux (`build-image.sh`
checks, and takes the standard library from Alpine's package). Releases use the image
the wasm Linux workflow built and `chrome/wasm-linux/image.json` pins:
`chrome/wasm-linux/fetch-image.sh DIR` fetches it, checks its sha256 and unpacks it for
`SPINDLE_WASM_LINUX=DIR`. To build it yourself:

```sh
W=/path/to/wasm-linux-build     # any directory outside the repository
chrome/wasm-linux/build-kernel.sh $W/kernel
chrome/wasm-linux/build-toolchain.sh $W/toolchain
chrome/wasm-linux/build-userland.sh $W/toolchain $W/userland
chrome/wasm-linux/build-rust.sh $W/toolchain $W/rust
chrome/wasm-linux/build-python.sh $W/toolchain $W/python
chrome/wasm-linux/build-image.sh $W/kernel/vmlinux.wasm $W/userland $W/rust $W/python   # into chrome/wasm-linux/dist
SPINDLE_WASM_LINUX=chrome/wasm-linux/dist chrome/build.sh /path/to/wasm-bindgen
```

Then in Chrome:

1. Open `chrome://extensions`, turn on **Developer mode** (top right).
2. **Load unpacked**, and pick the folder you built.
3. Pin Spindle (the puzzle-piece menu) and click its icon: the panel opens on the side.
   (Settings, About, **Open in a tab** opens the same Spindle in a tab; if Chrome cannot
   show a permission prompt in the side panel, Spindle offers to open it in a tab.)
4. **Settings** (the sliders button at the top) → Providers → the **+** on your
   provider's row (Add … key) → paste → **Save** (or the sign-in button: Continue with
   ChatGPT). Chrome asks to let Spindle reach that provider's site; allow it. To use your
   Dext providers, first **Import providers.json** (Settings, Providers, Provider list).
   For local models, start Ollama, LM Studio's server or llama-server, then **Look for
   local models** (under Local) and allow Chrome to reach this computer; its models are in
   the model page. (One that asks for a key has the field for it open on its row.)
5. Write in the box at the bottom and press Enter.

Rebuilding into the same folder and pressing the extension's reload button on
`chrome://extensions` keeps your threads (they belong to the extension's ID, which comes
from the folder's path).

## How it is put together

| Part | Runs in | Does |
| --- | --- | --- |
| `panel.html`, `panel.mjs`, `panel.css` | the side panel (one per window) | the UI; asks the engine, draws its events; the workspace page |
| `steps.mjs` | the panel | steps in plain words (their tense, the page and part a browser step acted on), retried failures, durations, a group's time on the clock, scratch files |
| `engine.html`, `engine.mjs` | an offscreen document (one per profile) | keeps the engine worker alive; carries page tool calls |
| `engine-worker.mjs` | that document's Dedicated Worker | every thread: `EmbeddedClient` over the OPFS pool (a session stays open only while something uses it), credentials from the vault (`vault.mjs`), the thread index |
| `vault.mjs` | the engine worker | credentials at rest: sealed with AES-GCM, optionally behind a passphrase |
| `boot.js` | the panel, first | opens the engine's document at once when none is; with one, has the panel's modules fetched together |
| `models.mjs` | the engine worker | models found live: each provider's own list read, the local servers looked at (Ollama, LM Studio, llama.cpp) |
| `signin.mjs` | the panel (the sign-in tab), the engine worker (the tokens) | browser sign-in: PKCE, the redirect caught in its tab, code exchange and refreshes; Connect to your Spindle host the same way |
| `host-moves.mjs` | the engine worker | moving a thread to your Spindle host and back, step by step, so it is live in exactly one place whenever the engine stops |
| `linux-runner.mjs` | the engine worker | the runner for `bash`: starts and rests the Linux, hands it each command and its files |
| `linux-worker.mjs` | a worker of its own | v86 and the Linux: boot once and save, resume, run a few commands at once (one per thread, one with network) and report their changes |
| `linux-net.mjs` | that worker | the Linux's network: the gateway that makes its requests through Chrome (or a relay), refusing local addresses and redirects |
| `linux-frames.mjs` | that worker | the serial line to the Linux's agent (large payloads go as files on its share) |
| `linux-workspace.mjs` | that worker | threads' workspaces on the Linux's share: each command's copy made of what is still there from the thread's last one (files left as they were keep their inode), the rest asked of the engine; what a command changed, told by what it wrote to |
| `linux/` | (data) | the built Linux: v86, BIOS, the 9p index and files (chrome/linux/build.sh); `guest/agent.py` is its runner agent, `command/` its `spindle` command and `spindle-sandbox` (namespaces for each command) |
| `linux-route.mjs` | the engine worker | which Linux runs a command, and when the wasm Linux's result means running it again on v86 |
| `wasm-linux-worker.mjs` | a worker of its own | the wasm Linux, with linux-worker.mjs's messages: its image, a few commands at once |
| `wasm-linux/` | that worker, and workers it starts | the wasm Linux's runtime (`machine.mjs` boots the kernel and starts a worker per task, `runner.mjs` runs commands and restarts a machine only to end a runaway, the virtio devices, v86's 9p server vendored) and, built in, its kernel and image; `guest/` is its agent and sandbox (Rust) |
| `background.js` | the service worker | opens the panel from the toolbar; does every page tool's work (reading and, through Chrome's debugger, acting); serves the preview frame under its Connection-Allowlist, and a thread's PDFs (`/file/THREAD/PATH`, read from the engine) for Chrome's own viewer |
| `shared.mjs` | panel, engine, background | the channel (a `BroadcastChannel`), the extension's IndexedDB, and this computer's addresses with the Origin rule for Spindle's requests to them |
| `page-tools.mjs` | panel, engine, background | the page tools' definitions and the access they need |
| `page.mjs`, `preview.html`, `preview.js` | the panel and `view.html`; the sandboxed preview frame | a workspace file made ready to show (its kind; a page with what it refers to put in; an SVG as a picture takes it), the frame a page runs in, downloads |
| `documents.mjs` | the panel, `view.html` | a Word, Excel or PowerPoint file read from its parts and drawn as a static page |
| `view.html`, `view.mjs` | a tab | one workspace file opened in a tab of its own |
| `markdown.mjs`, `zip.mjs` | the panel, `view.html` | Markdown drawn (with `text.js`); all of a thread's files as one .zip |
| `clients/runtime.mjs` | engine | the package started (and started afresh): a copy of its glue over an instance of the wasm; `embed/glue.sh` makes the glue, with the drop that lets a renewed engine give the old instance's memory back |
| `build.json` | (written by build.sh) | what the build is made of: its version, commits, tools and the Linux images' identities (Settings, About) |

Short engine operations are ordered per thread (Stop bypasses that queue); global
settings changes are ordered too, and changing catalogs refuses while work is pending.
Closing an OPFS session waits for Chrome to finish releasing its Web Lock before the
same client reopens it. Taking back or starting over a thread's first turn (or going
back to before its first message) starts the thread afresh: Spindle validates the
settings and saves the original session as a private bundle before replacing it, and a
failed replacement or an interrupted reset restores it (the record is written durably, a
strict IndexedDB commit, before the store is replaced). Once the reset is done its
record goes and the bundle stays, named on disk first, as the thread's earlier version
(Settings, Storage); the engine's start keeps any reset bundle no record names as an
earlier version too, never deleting it. A move sealed before
its index update is recognized on engine restart, and a file a move wrote before the
engine stopped short of sealing the thread goes then (the thread stayed here, whole).
Stop, a page-tool deadline, and disabling page actions fence further browser steps; a
request already dispatched to Chrome cannot be undone. An action cut off once its input
reached the page (or Chrome was told to move or close a tab) answers unknown rather than
failed, so the model checks the page before repeating it and a script makes no further
calls.

The panel follows the native UI's look; its Markdown and text helpers
(`store/ui/text.js`) and theme switch (`store/ui/theme.js`) are the native UI's own
files, copied in at build time.

## Tests

`chrome/tests/extension_real.mjs` loads the built extension into a fresh Chrome profile
(over the DevTools protocol; branded Chrome no longer loads extensions from the command
line) and drives the panel with real clicks and typing. With any provider it checks:
`read_page` refused while page reading is off and reading the page once it is on; bash
in the browser Linux (what the model wrote before the call staying on screen); a script
there making Spindle calls (a nested model and a page tool); a thread's network (off
reaches nothing; on, websites through Chrome; local addresses closed); steering; a turn
finishing while no panel is open; Stop, Continue and Retry; Chrome killed mid-turn and
restarted; a copy; a site added in Settings reached by a script (a change it does not
allow refused) and TypeScript; a site's secret header added to a script's request,
redacted from its reply, refused when the script sets it, never kept as text and removed
with the site; attaching files and downloading them (one, and all as a .zip); a page of
the workspace opened in a tab running its script and data; browsing (page_elements,
type, click, dialog, screenshot, page_html, network, navigate) under standing
instructions; Restart engine; and deleting (from the thread menu, and from the list's ⋯
menu, where Undo brings it back) freeing its storage, with no key in any bundle. With
`--scripted` it also checks a plain sh command in the wasm Linux (when the build carries
one), a command stopped while it runs (kept as stopped with what it printed) and a reply
going on after it, the model page's efforts (a refused first turn going on with another
effort, its message sent once; a refused later turn taken back), a long thread (a turn's
end drawing only that turn, going back to before a message with its workspace,
compaction with a summary its model writes (said while it is written) and the earlier
messages shown, a new thread
with its files), Capture this tab, and Before acting (Ask asks and Deny does nothing;
Auto asks only before Enter). With `SPINDLE_BIN` it moves a thread to native Spindle
(without the page tools, with native's full tool set, a native turn and budget) and back
(page tools again, the budget kept and said), saving the moved thread's file again, and,
if that host has its sandbox, runs bash there. With `--scripted` and a host with its
sandbox it also runs threads on the host: Connect, Run on my host, a hosted turn steered
and answering page tools, Stop and Retry there, the engine restarted mid-turn, the host
out of reach, an offline Stop, Bring back, and a crash or reload at every step of both
moves (a wait for a move that times out says what the panel shows and what the engine
holds). `SPINDLE_ONLY=hosted` runs only that part, `SPINDLE_ONLY=browser` skips it, and
`SPINDLE_STEP_WAIT` (ms, default 300000) bounds each long step.

`node chrome/tests/linux_node.mjs chrome/linux/dist` runs the browser Linux itself in
Node: commands side by side in their own namespaces, a thread's workspace kept between
its commands (and nothing stale when a result is not taken), the network (the internet
needed; a WISP relay too), the code-mode bridge, a timeout, and a saved state resuming
with the browser's clock. The wasm Linux has its own in Node: `wasm_linux_runner.mjs`
(the runner: commands, workspaces, side by side, Spindle calls, timeouts, Stop,
runaways), `wasm_linux_fault.mjs` (a fault in the kernel ends its machine, saying
where, and a program's trap only its process; given an image too, a real machine whose
task faulted ends, its command runs again, and cut off twice says why),
`wasm_linux_python.mjs` (Python from the built image), `wasm_linux_rust.mjs`, `wasm_linux_shares.mjs`, `wasm_linux_busybox.mjs`,
`wasm_linux_userland.mjs`, `wasm_linux_node.mjs` (each says its arguments), and
`linux_route.mjs`; `linux_warm.mjs` checks which Linux starts ahead of a command.
`linux_bench.mjs DIST [RUNS]` times the same commands on both Linuxes in Chrome; it
writes its page into DIST, which must be a test build made with `SPINDLE_WASM_LINUX`,
not the folder you load. `bundle_in.mjs DIST BUNDLE.spindle` imports a session another host moved
out (`embed/tests/pack.sh` makes one) through the panel and continues it.
`engine_renew.mjs WEB_DIR` (run with `node --expose-gc`)
checks that a renewed engine gives a grown instance's memory back, renewal after renewal,
with one session kept through them all; `vault_host.mjs` the
host's token in the vault (sealed, locked with the keys, gone with a reset).
`linux_worker.mjs` runs the v86 Linux's worker with a stand-in machine (no image): a
boot that cannot be saved, a saved state that never loads, a command that never ends
let go of alone, a silent machine restarted, a state made ahead (after an install or
update) and resumed, files shared with the guest, and the local
addresses its gateway refuses. `zip.mjs` checks the .zip of a thread's files (read back
whole by Python's zipfile; refused past 65,534 files or 4 GiB).
`panel_long_run.mjs DIST [SHOTS]` drives one long turn (34 steps, failures, a retry, a
message sent mid-run, a page written) through the panel in each theme (Paper, Light
with the Plain background, Dim, Dark, and System in a light and in a dark system) and checks
how it shows: groups, labels, Stop, Latest, the workspace page, labels' contrast;
`panel_steps.mjs` checks the step labels; `panel_tree.mjs DIST [SHOTS]` the workspace
tree (folders shut, counts, a shared row for a folder holding only a folder, filters,
draw time). `signin_vault.mjs DIST` checks browser sign-in and the key vault against
scripted OAuth and model services (no account): the tab and its redirect, the code
exchange, a refresh, the account header, sealed records (a key a former build kept as
text sealed; a site's secret header among them, refused while locked, deleted by Forgot
it), a passphrase locking, unlocking, changing and coming off (a restarted engine locked
again), a failed refresh keeping a good token and a refused one ending the sign-in, no
profile file holding a key as text, and that Settings fits a side panel. Every test
that drives Chrome takes it from `SPINDLE_BROWSER`.

`review_regressions.mjs` checks, without a browser: engine ordering, a panel's snapshot
holding threads as they are when it answers, reset rollback, early Stop, a message with
files waiting for the turn (kept on disk until its turn has taken it, restored held at
start unless taken), a message stopped before its turn began coming back held, a message
to a thread that takes none refused at once, a turn stopped part way taking a reply
(text alone; files wait) and Retry after a stopped step, page-step cancellation, gateway
redirect/buffer bounds, IPv6 checks, dotted CDP request IDs, a site's secret header
(what Settings may save, HTTPS only, names bound to the address), Before acting (what
each mode asks about, Return asked about as Enter, icon Send buttons, the tab named in a
question and pinned to the action, an unreadable choice asking, a script's question
withdrawn when its command ends; an answer through the engine's own operations; the mode
kept when Chrome's site access is taken back), the debugging-bar veto (kept, for tabs
vetoed at once too, and for actions that need no debugger), one action per tab and
cut-off actions answering unknown, threads on your host (the /v1 client: event streams
resumed, commands sent again with their request ID, bundles in and out; connect's PKCE
and state; moves there and back cut at every step, one live copy each time, a move
rolled back after its first request was lost and a later one refused, a move back
waiting on its own export) and the theme (Dim and Dark, System as Light or Dim).
`review_browser.mjs DIST` uses a disposable real Chrome profile and a scripted provider
to check permission/send races, camera gating, interrupted-reset and sealed-move
recovery (a finished reset kept as an earlier version that opens as a thread), a moved
thread keeping one copy, Storage freeing a thread's free space (a store fragmented under
Node by the build's own wasm, then imported) and a set-aside first attempt, page Stop, a
covered click refused, file previews (contained: no WebRTC, hint or navigation leaves a
running one), documents (Word, Excel and PowerPoint drawn as pages, nothing hidden
shown; a PDF's tab becoming Chrome's viewer of it, served by the worker; SVGs; audio; in
a tab and on the workspace page), tasks (their cards, the chip, Stop on the waiting) and
a message with a screenshot waiting for the turn. The package's
`embed/tests/browser_opfs.mjs` checks two workers contending for one session, 80
close/reopen cycles in one worker with reads at once, and compacting a store with free
pages in OPFS; `embed/tests/node_compact.mjs` compacts one with its task's under Node.

```sh
node chrome/tests/review_regressions.mjs
SPINDLE_BROWSER=$(command -v google-chrome) node chrome/tests/review_browser.mjs chrome/dist
# A real provider (real, billed requests); the endpoint comes from the catalog.
SPINDLE_BROWSER=$(command -v google-chrome) SPINDLE_KEY=... SPINDLE_BIN=target/release/spindle \
  node chrome/tests/extension_real.mjs chrome/dist --provider deepseek [--catalog ~/.dext/providers.json]
# A scripted provider served by the test (no account, no cost).
SPINDLE_BROWSER=$(command -v google-chrome) SPINDLE_BIN=target/release/spindle \
  node chrome/tests/extension_real.mjs chrome/dist --scripted
```

`SPINDLE_BIN` is a native `spindle`, built with
`cargo build --release -p spindle-store --features cli --bin spindle`; extension_real
also takes `--model M`. Headless Chrome cannot click
through a permission prompt, so extension_real.mjs's copy of the extension grants in its
manifest what the extension asks for at run time: the provider's site, the test's page
and (with `SPINDLE_BIN`) the host, then (after a restart) every site, as Page reading
and picturing pages ask. The test's work folder, whose Chrome profile holds the key, is
always removed; `SPINDLE_SHOTS=DIR` keeps only screenshots, in DIR.

## Limits

- Chromium browsers on the desktop only (Chrome, Edge, Brave; the side panel API,
  version 116 or later). Only installs from the Store get automatic Store updates.
  Loading either GitHub ZIP as a folder is a manual install.
- The browser Linux is emulated: commands are slower than native (Python starts in about
  half a second; `pip install` of one small package takes over a minute), and it is
  32-bit x86, so packages with native code need a 32-bit musl build. Its network through
  Chrome is HTTP and HTTPS for clients that use a proxy from the environment (most do);
  others, and other protocols, need a relay. Through Chrome there are no cookies (Chrome
  neither sends nor shows them), downloads run at about 2 MB/s, a request body is at
  most 64 MiB. Every redirect is refused (Chrome hides where it leads); use the final
  public address or your relay. Your host's sandbox has none of these gateway limits.
- The wasm Linux has no bash, Node, git or network, Python without ssl, ctypes, lzma,
  pip or C extensions, ripgrep without PCRE2, at most 256 MiB of memory for each program,
  and no `fork` (programs start others with posix_spawn); routing keeps what needs those
  on the emulated Linux, and runs a command again there when the wasm Linux's result says
  it lacked one (`python3 -m pip`, a venv, `rg -P` and running out of memory included). It runs only the programs it was built with:
  what a command writes (its workspace, `/tmp`, its home) is data there, never a
  program, so a command that runs a saved program runs again on the emulated Linux. A
  program that computes without ever calling the kernel cannot be interrupted there:
  stopping it (or its timeout) starts a fresh machine (in under a second); a command it
  cuts off runs once more there, unless it made a Spindle call. A fault in its kernel
  ends the machine the same way.
- Code mode here is bash plus the `spindle` calls (Python 3, Node, TypeScript and bash
  scripts); native `run_code` itself and code packs are not offered (the page tools and
  an app's tools are what scripts call instead). When a thread's commands run in your
  host's sandbox (Host in its model page), scripts have no `spindle` calls (the bridge
  is the browser Linux's). A site you list receives whatever a script sends it; removing
  it from the list does not take back Chrome's access to it (Chrome's extension settings
  do).
- A site's secret header keeps the token from scripts, not its use: any script can make
  the requests the site's address and access allow with it, and send on what comes back.
  List the narrowest address, choose Read it where reading is enough, and a token with
  the least scope. Redaction finds the forms a server commonly echoes a token in, not
  every transformation of it. While the keys are locked such requests are refused;
  **Forgot it** deletes these headers with the keys (Spindle then refuses requests to
  that site, sending nothing, until you add it again with its header).
- Browser sign-in is offered for providers whose catalog entry has an OAuth flow with a
  loopback redirect: a standard one (`generic`, with any `authorize_params` the provider's
  page takes), or `chatgpt-plan` (Sign in with ChatGPT, with its `issuer`). Anthropic takes
  an API key here.
- Without a passphrase, keys are sealed with a key kept in the same Chrome profile: they
  never sit there as text, but a copy of the whole profile can still open them. Chrome
  may keep earlier copies of records in its storage files until it compacts them (keys
  saved by an older build as text, or sealed before a passphrase was set): replace a key
  at its provider if that matters. A forgotten passphrase cannot be recovered: **Forgot
  it** deletes the saved keys, sign-ins, sites' secret headers and your host's token
  (threads stay) so you can add them again; your host disconnects, so connect it again.
  While the keys are locked your host stays disconnected.
- A page a thread reads can carry instructions; with page reading on, a thread can read
  any open tab and its text goes to your provider, and so does a picture it takes of one
  (to a model that takes images). With page actions on, such a page can
  steer a thread to click and type in your browser as you, on sites you are signed in
  to, and to go to any address (the sites list limits scripts' `http()`, not browsing):
  turn actions on for the work that needs them. Closing Chrome's debugging bar on a tab
  stops Spindle there: Spindle does nothing more on that tab (no input, choosing,
  scrolling, moving or closing it) until you turn page actions off and on again, and
  the thread is told to ask you.
- A thread with network can send what is in its workspace to any website (through
  Chrome) or any address (through your relay), as a native thread with `--network` can:
  turn it on for the work that needs it. Turning page reading off leaves Chrome's access
  to sites in place for threads' network; Settings, Pages, **Remove Chrome's site
  access** takes it back.
- The page tools see the top page, not inside frames; refs last until the page changes
  (read `page_elements` again after). A page opened
  from the workspace gets its files put in (scripts, styles, pictures, and the small
  data files it or its scripts name, which its scripts fetch by relative address);
  larger data and files whose names a script puts together are not. A link you click in
  a page opens from Spindle, the preview staying as it is: a web address in a new tab,
  another file of the workspace in a tab of its own (in the file's tab, in its place). A
  link to the web in a Word, Excel or PowerPoint document opens the same way. A page kept
  offline has that one way out, and an address can carry what the page shows, so a web
  address is shown whole and asked first (**Open in a tab**, which takes a click after a
  moment): once for each site while the page is shown, every time for an address on this
  computer or your network; a page you let load from the web is not asked. What you
  clicked is read with the browser's own methods, kept from before the page was written
  in: a page that gives them another meaning cannot make a click on its text count as one
  on a link. (A thread's own click on a link in its page, in Spindle's tab, is the
  thread's action, under Before acting, and is not asked of you.)
- A preview reaches nothing outside the workspace until you let it load from the web,
  and its scripts run as it shows. A page's policy cannot keep a script from sending
  what the page shows out of the browser (through WebRTC, a resource hint, or a host
  name it navigates to, which Chrome looks up before refusing), so the extension serves
  the preview's frame itself under a Connection-Allowlist: Chrome (152 and later) then
  makes no connection for the page, or for any frame or worker it makes, that the list
  does not name (nothing, or HTTPS once you let it load from the web; WebRTC never). The
  frame checks that the list holds before a page runs in it. Where it does not (an
  older Chrome), a page shows without its scripts or frames until you run that version
  of it, which then runs uncontained, and its outside links hold no address the browser
  would follow or look up by itself (each keeps its address for your click, which opens
  it in a tab; a drawn document's links are kept the same way everywhere). Meta refreshes, resource hints
  and a page's own DNS-prefetch switch are taken out either way. A page that tries
  WebRTC from a `srcdoc` or `data:` frame it makes loses its preview (Chrome ends the
  frame's process; nothing leaves). The frame itself never follows a link: your click on
  one is told to the panel (or the file's tab), which opens it, and only your click is
  (the frame holds a key the page's scripts cannot reach, so a script cannot say you
  clicked). Its sandbox allows modals only so that it can print,
  and only when you ask: the tab's Print, Ctrl+P, or the page's own print button while
  your click is fresh (never as it loads). The page's `alert`, `confirm` and `prompt`
  still show nothing, and it never asks "Leave site?". A frame the page makes inside
  itself has its own window, which can show those and print as it loads (it still
  reaches nothing).
- A PDF opens in a tab of its own, in Chrome's own viewer, as a PDF you download and
  open does (its links and buttons work as there; where Chrome is set to download PDFs,
  it is saved instead), not in the panel: the viewer takes the page around it to a link
  you click, which would take the panel away. Documents drawn as pages are read from
  their contents and only roughly laid out; older Office files (`.doc`, `.xls`, `.ppt`)
  and OpenDocument files are not drawn (download them). A sheet shows its first 2,000
  rows and 100 columns at most, and one whose part is over 16 MiB (a very large sheet)
  says so in its place; a document over 128 MB is not drawn.
