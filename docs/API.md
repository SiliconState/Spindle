# Spindle API reference (version 1)

Spindle's public API lets a program drive durable agent sessions without linking
against Spindle: create a session, send prompts, watch the turn as a stream of
events, answer calls of tools the program supplies, read the committed conversation,
workspace and app state at any revision, and find out what a crashed owner left
unfinished. The same contract is served over three transports: JSON-RPC 2.0 over
stdio (`spindle api`), HTTP under `/v1` of `spindle serve`, and the Rust `agent`
module. This page is the reference for all of them; it is derived from
[`api.rs`](../spindle/store/src/api.rs), [`protocol.rs`](../spindle/store/src/protocol.rs),
[`api/stdio.rs`](../spindle/store/src/api/stdio.rs) and
[`serve/v1.rs`](../spindle/store/src/serve/v1.rs), and checked by
[`tests/api.rs`](../spindle/store/tests/api.rs) and the recorded protocol frames in
[`tests/fixtures/protocol/`](../spindle/store/tests/fixtures/protocol/).

For what sessions, revisions, turns and receipts are, see [concepts.md](concepts.md).
For the ready-made Python and JavaScript clients, see [clients.md](clients.md).

## Contents

- [Overview](#overview)
- [The stdio protocol](#the-stdio-protocol)
- [Methods](#methods)
- [Events](#events)
- [Data types](#data-types)
- [HTTP API](#http-api)
- [Errors](#errors)
- [Rust surface](#rust-surface)

## Overview

### Transports

| Transport | Started by | Sessions named by | Framing | Source |
| --- | --- | --- | --- | --- |
| stdio | `spindle api` (a child process of the client) | directory path (`dir`) | JSON-RPC 2.0, one JSON object per line on stdin and stdout | [`api/stdio.rs`](../spindle/store/src/api/stdio.rs) |
| HTTP | `spindle serve` (a long-running host) | session id | `/v1/...` routes, JSON bodies, Server-Sent Events | [`serve/v1.rs`](../spindle/store/src/serve/v1.rs) |
| Rust | linking `spindle-store` with feature `agent` | directory path | function calls and an `Observer` callback | [`agent.rs`](../spindle/store/src/agent.rs) |

The embedded package (`spindle-embed`, wasm) answers the same JSON-RPC protocol
in-process, through the same [`protocol.rs`](../spindle/store/src/protocol.rs), with
`transport: "embedded"` and its own feature list; its differences are in
[embedded.md](embedded.md).

```mermaid
flowchart LR
    A["Client program"] -->|"JSON-RPC over stdin/stdout"| S["spindle api"]
    B["Remote client"] -->|"HTTP /v1 + SSE"| H["spindle serve"]
    R["Rust program"] -->|"agent::Session"| L["spindle-store"]
    S --> L
    H --> L
    L --> D[("Session directory<br/>SQLite store")]
```

All transports share the stable JSON forms defined in
[`api.rs`](../spindle/store/src/api.rs) and [`protocol.rs`](../spindle/store/src/protocol.rs):
events, messages, settings, status, rewind targets, recovery reports and usage. Read
methods (`history`, `files`, `read`, `state`, `usage`, `recover`, `tasks`) read the
session's committed state through a read-only view and take no owner lock, so they
answer while a turn runs in this or another process.

### Versioning and feature detection

`API_VERSION` is `1` ([`api.rs`](../spindle/store/src/api.rs); `api_version` in the
stdio `info` result and in `GET /v1`). Within a version, changes are additive only:
new fields, event types, methods, routes and feature names. A security fix is an
exception: since `preview_scripts`, a preview grant without `scripts` shows pages
without their scripts. A page policy alone cannot close script-driven WebRTC leaks;
`preview_contained` adds browser-enforced connection limits. Other changes a client
could notice require a new version.

A client compares `api_version` for equality and then tests `features` for anything
added within the version. Clients should ignore fields and event types they do not
know.

Parameters are checked strictly: an unknown stdio parameter is refused with
`bad_request` ("unknown parameter" and its name), and so is an HTTP command field
that does not apply to its kind. A client that sends a newer option to an older host gets an
error rather than having the option silently dropped.

| stdio `info.features` | HTTP `GET /v1` `features` |
| --- | --- |
| `events`, `expected_head`, `steering`, `attachments`, `import`, `revisions`, `export`, `doctor`, `usage`, `display`, `steer_now`, `app_tools`, `state`, `recover`, `tasks`, `session_transfer`, `capabilities`, `pictures` | `commands`, `receipts`, `expected_head`, `events`, `steering`, `attachments`, `pictures`, `revisions`, `archive`, `targets`, `providers`, `bearer_tokens`, `usage`, `preview`, `preview_github`, `models`, `self_edit`, `display`, `steer_now`, `app_tools`, `state`, `recover`, `tasks`, `runner`, `run_stop`, `targeted_stop`, `runner_tokens`, `threads`, `connect`, `preview_scripts`, `preview_contained`, `new_attachments`, `max_steps`, `show_thinking`, `transcript`, `compact_history`, `request_retirement` |

Some HTTP features name a group of additions: `runner` is `/v1/runner` and `/v1/run`;
`run_stop` is a named run's status and stop routes; `runner_tokens` is
`token new NAME --runner`; `targeted_stop` is `target_request` on the `stop` command and
`running_request` on the session object; `threads` is `POST /v1/threads`, the export
route, the `moved` state and browser tokens
([Bringing threads to the host](#bringing-threads-to-the-host)); `connect` is
[one-click connect](#one-click-connect); `new_attachments` is `POST /v1/uploads` and
`attachments` on the `new` command (a thread that starts with files); `max_steps` and
`show_thinking` are those two [settings](#settings-input), the second with the
`model_thought` event and a reasoning block's `text`; `transcript` is
`GET /v1/sessions/:id/transcript`; `compact_history` is the `compact` command;
`request_retirement` is `issued_at` on a command, with `now` and
`limits.request_ids_kept_ms` in the discovery answer
([Commands and receipts](#commands-and-receipts)). The embedded package names the first
four too. `pictures`
(since 0.1.13, on both transports and in the embedded package) is what a model that
takes images is shown: `pictures` on stdio [`prompt`](#prompt) and on the HTTP `say`
command, and `picture` on an [app tool answer](#app-tool-answer). `found_models` (since 0.1.14, the
embedded package only) is `setFound` and `listModels`: models a provider's own list names,
and model servers on the user's computer, over the app's catalog (see
[embedded.md](embedded.md#models-found-live)).

### Session addressing

- **stdio** names a session by its directory, `dir`. A relative path is resolved
  against the `spindle api` process's current directory; the existing part of the
  path is canonicalized, so one directory has one name however it is spelled. Paths
  with `.` or `..` in the part that does not exist yet are refused. The resolved
  absolute path is the `session` field of results and events. A task is a session of
  its own; every method reads it by its directory (the `task` field of `task_start`
  and `task_wait`, or `dir` in `tasks`).
- **HTTP** names a session by its id (1 to 80 letters, digits, `-` or `_`), assigned
  by the host when a `new` command is admitted and returned as the receipt's
  `session`, or when a thread is brought in with `POST /v1/threads`. Session
  directories stay private to the host.

### Revisions and `expected_head`

Every committed step is a revision; `head` is the newest. Revision `0` is the empty
state before the first turn (no conversation, no workspace). Read methods take an
optional `revision` (the head when omitted); a revision that was asked for and is
not committed is `not_found`.

Methods that move the head accept `expected_head`. The operation runs only if the
head is still that revision; otherwise it is refused with `head_moved` and the
current head, before anything runs. Over stdio the check is made once the session's
worker holds the owner lock, so nothing can move the head between the check and the
operation.

### HTTP authentication

Every `/v1` route, including `GET /v1`, needs a credential, except
`POST /v1/connect/token`, where a one-time code stands in for one (see
[One-click connect](#one-click-connect)):

- `Authorization: Bearer TOKEN`, where `TOKEN` is a paired device's token or a named
  token minted with `spindle --dir HOST token new NAME [--runner | --browser]` (also
  `token list` and `token revoke NAME`). The host's pairing key is never accepted as a
  token.
- Or a paired browser's cookie. A cookie-authenticated `POST` must also carry an
  `Origin` header equal to the host's origin and `X-Spindle: 1`; otherwise it is
  refused with `403 forbidden`. Bearer requests need neither.

| Kind | Made by | `token list` shows | Reaches |
| --- | --- | --- | --- |
| API token | `token new NAME` | `NAME` | All of `/v1`. |
| Runner token | `token new NAME --runner` (feature `runner_tokens`) | `NAME (runner)` | `GET /v1`, `GET /v1/runner`, `POST /v1/run`, and a named run's status and stop routes. |
| Browser token | [one-click connect](#one-click-connect), or `token new NAME --browser` (feature `threads`) | `NAME (browser)` | What a runner token reaches, `GET /v1/models`, `GET /v1/providers`, `GET /v1/sessions`, `POST /v1/threads`, and the sessions it brought: their routes, commands and receipts. |
| Device token | pairing a browser with the host (see [host.md](host.md)) | not listed | All of `/v1`, and the phone UI's `/api`. |

A runner or browser token is refused with `403 forbidden` on any other route, and as a
cookie it opens no screen: `/api` refuses it with `403` too. For a browser token, a
session it did not bring answers `404 not_found`, as if it were absent;
`GET /v1/sessions` lists only its own; `GET /v1/receipts/:request_id` tells only its own
sessions' receipts; and a `new` command is `403 forbidden` (a browser token brings
threads, it starts none). A paired screen sees every session, those a browser token
brought included.

Token names: an API or runner token's is 1 to 40 letters, digits, `-`, `_` or `.`, not
starting with `-`. A browser token's is the client's own name: 1 to 64 characters, none
of them a control character, with no white space at either end (on the command line it
also may not start with `-`). A name is one token of any kind: minting an API or runner
token under a name that is taken is refused, and `token revoke NAME` revokes the token
of that name, whatever its kind. At most 16 named tokens exist, of all three kinds
together.

A credential that is not used lapses, as if revoked: a named token of any kind after 90
days, a paired screen after 30 (as long as its cookie lasts over HTTPS). A request is
use, and so is an event stream that stays open. A lapsed credential answers `401`: make
the token again, or connect or pair again (a browser connection's threads stay under its
name and come back with it).

Minting a browser token under its name again (by a connect, or by the command)
replaces it in one transaction: the old token stops working at once, and the sessions
it brought stay with the name. Minting a browser token is refused while a token of
another kind has its name.

A revoked device or token, or a browser token replaced under its name, also loses its
open event streams (checked at each heartbeat, every 10 seconds). Pairing, token
storage and public-origin checks are described in [host.md](host.md).

## The stdio protocol

`spindle api` speaks JSON-RPC 2.0 over NDJSON: each request is one JSON object on one
line of stdin, and every frame the process writes is one JSON object on one line of
stdout. Nothing else is written to stdout: on Unix, the process keeps private copies
of its original stdin and stdout and points file descriptor 1 at stderr and 0 at
`/dev/null`, so no child process can write into or read from the protocol stream.

### Framing

| Rule | Behavior |
| --- | --- |
| Request | `{"jsonrpc": "2.0", "id": ID, "method": NAME, "params": {...}}`. `params` is an object or omitted. |
| `id` | A string, a number or null. A request without `id` is a notification and is never answered. |
| Batches | Not supported: an array is refused with `invalid_request`. |
| Line length | At most 64 MiB per request line; a longer line is answered with `invalid_request` (id null) and reading resumes after it. |
| Blank lines | Skipped. |
| Response | `{"jsonrpc": "2.0", "id": ID, "result": ...}` or `{"jsonrpc": "2.0", "id": ID, "error": {"code", "message", "data": {"code", ...}}}`. |
| Event | `{"jsonrpc": "2.0", "method": "event", "params": {"session": DIR, "request": ID or null, "event": {...}}}` |
| Prompt text | At most 4 MiB. |

### Concurrency and lifecycle

One `spindle api` process manages any number of sessions. Each open session has a
worker thread that owns its `Session` (and so the store's owner lock) and runs that
session's jobs in order. The thread reading stdin never waits for a worker, so
`stop`, `steer`, `app_tool_result` and reads are answered while a turn runs.
Responses can therefore arrive out of order; match them by `id`.

- A session is opened lazily by the first method that needs it (`open`, `status`,
  turn methods, `targets`, `settings` changes, `state_set`, `export`,
  `export_session`, `doctor`) and stays open until `close`, an `export_session` that
  moves it, or end of input.
- A turn-like method (`prompt`, `continue`, `retry`, `rewind`, `task_start`) is
  answered when its operation ends. Only one runs per session at a time; another is
  refused with `busy`.
- Methods that need an idle session (`targets`, `export`, `export_session`, `doctor`,
  a `settings` change, `close`, and `state_set` with `expected_head`) are refused with
  `busy` while a turn runs.
- After every turn-like operation the worker reopens the session, as each CLI command
  does, so a stopped or failed step is reconciled under a new owner epoch.
- At end of input, running turns are asked to stop, every worker lets go of its
  session, and the process waits up to 10 seconds for them before it exits. A turn cut
  off this way resumes with `continue` like any interrupted run.

### Example exchange

```mermaid
sequenceDiagram
    participant C as Client
    participant S as spindle api
    participant P as Model provider
    C->>S: create (id 1) dir, provider, tools
    S-->>C: result 1: status object, head 0
    C->>S: prompt (id 2) dir, text
    S-->>C: event prompt, request 2
    S-->>C: event model_step
    S->>P: model request
    P-->>S: streamed reply with a tool call
    S-->>C: event model_delta, tool_call
    S-->>C: event app_tool, call and input
    C->>S: app_tool_result (id 3) dir, call, content
    S-->>C: result 3: accepted
    S-->>C: event app_tool_done, outcome answered
    S-->>C: event tool_result
    S-->>C: event model_step
    S->>P: next model request
    S-->>C: event model_text, stopped
    S-->>C: result 2: session, head, stopped, unsent
    C->>S: status (id 4) dir
    S-->>C: result 4: status object
```

The same exchange as frames, one per line (abbreviated; `...` marks elided values):

```text
{"jsonrpc":"2.0","id":1,"method":"create","params":{"dir":"work","provider":"local","tools":[{"name":"lookup","description":"Looks notes up.","input_schema":{"type":"object","properties":{"q":{"type":"string"}}}}]}}
{"jsonrpc":"2.0","id":1,"result":{"session":"/data/work","head":0,"phase":"empty","busy":false,"settings":{"provider":"local", "...": "..."},"imported":null}}
{"jsonrpc":"2.0","id":2,"method":"prompt","params":{"dir":"work","text":"find my notes"}}
{"jsonrpc":"2.0","method":"event","params":{"session":"/data/work","request":2,"event":{"type":"prompt","text":"find my notes"}}}
{"jsonrpc":"2.0","method":"event","params":{"session":"/data/work","request":2,"event":{"type":"app_tool","call":"...","tool_use_id":"call_1","name":"lookup","input":{"q":"notes"},"again":false,"rerun":"no","timeout_s":600}}}
{"jsonrpc":"2.0","id":3,"method":"app_tool_result","params":{"dir":"work","call":"...","content":"Found 1 note."}}
{"jsonrpc":"2.0","id":3,"result":{"session":"/data/work","call":"...","accepted":true}}
{"jsonrpc":"2.0","method":"event","params":{"session":"/data/work","request":2,"event":{"type":"app_tool_done","call":"...","outcome":"answered"}}}
{"jsonrpc":"2.0","id":2,"result":{"session":"/data/work","head":4,"stopped":{"type":"stopped","reason":"done","complete":true,"...":"..."},"rewound":null,"unsent":[]}}
```

## Methods

These are the stdio methods, as dispatched by `Server::call` in
[`api/stdio.rs`](../spindle/store/src/api/stdio.rs). The HTTP column names the
equivalent route or command kind (see [HTTP API](#http-api)).

| Method | Kind | Session must be | HTTP equivalent |
| --- | --- | --- | --- |
| [`info`](#info) | process | none | `GET /v1` |
| [`capabilities`](#capabilities) | process | none | none |
| [`providers`](#providers) | process | none | `GET /v1/providers` |
| [`list`](#list) | process | none | `GET /v1/sessions` |
| [`create`](#create) | lifecycle | absent | command `new` |
| [`open`](#open) | lifecycle | existing | none |
| [`close`](#close) | lifecycle | idle | none |
| [`status`](#status) | read | existing (opens it) | `GET /v1/sessions/:id` |
| [`prompt`](#prompt) | turn | idle | command `say` |
| [`continue`](#continue) | turn | idle | command `continue` |
| [`retry`](#retry) | turn | idle | command `retry` |
| [`rewind`](#rewind) | turn | idle | command `rewind` |
| [`compact_history`](#compact_history) | turn | idle | command `compact` |
| [`task_start`](#task_start) | turn | idle | command `task_start` |
| [`stop`](#stop) | control | running here | command `stop` |
| [`steer`](#steer) | control | running a prompt, continue or retry here | `POST /v1/sessions/:id/steer` |
| [`app_tool_result`](#app_tool_result) | control | open here, call waiting | `POST /v1/sessions/:id/app_tool_result` |
| [`state`](#state) | read | existing | `GET /v1/sessions/:id/state` |
| [`state_set`](#state_set) | write | existing | command `state`, or `POST /v1/sessions/:id/state` while running |
| [`history`](#history) | read | existing | `GET /v1/sessions/:id/messages` |
| [`transcript`](#transcript) | read | existing | `GET /v1/sessions/:id/transcript` |
| [`files`](#files) | read | existing | `GET /v1/sessions/:id/files` |
| [`read`](#read) | read | existing | `GET /v1/sessions/:id/file` |
| [`targets`](#targets) | read | idle | `GET /v1/sessions/:id/targets` |
| [`usage`](#usage) | read | existing | `GET /v1/sessions/:id/usage` |
| [`recover`](#recover) | read | existing | `GET /v1/sessions/:id/recovery` |
| [`settings`](#settings) | read or write | existing (idle to change) | command `settings`; read in `GET /v1/sessions/:id` |
| [`doctor`](#doctor) | maintenance | idle | none |
| [`export`](#export) | maintenance | idle | `GET /v1/sessions/:id/archive` (as a tar) |
| [`export_session`](#export_session) | maintenance | idle | `POST /v1/sessions/:id/export` (the bundle is the response body) |
| [`import_session`](#import_session) | lifecycle | absent | `POST /v1/threads` (the bundle is the request body) |
| [`task_wait`](#task_wait) | tasks | existing | `POST /v1/sessions/:id/tasks/:task/wait` |
| [`task_stop`](#task_stop) | tasks | existing | `POST /v1/sessions/:id/tasks/:task/stop` |
| [`tasks`](#tasks) | tasks | existing | `GET /v1/sessions/:id/tasks` |

Any other method name is refused with `method_not_found` (`-32601`).

"Existing" means `session.json` is in the directory; otherwise the call fails with
`not_found`. "Running here" and "open here" mean the session is open in this
`spindle api` process; otherwise the call fails with `not_running` (`this session is
not open in this process`).

### Turn result

Turn-like methods (`prompt`, `continue`, `retry`, `rewind`, `task_start`) are answered
when their operation ends, with:

| Field | Type | Meaning |
| --- | --- | --- |
| `session` | string | The session directory. |
| `head` | integer | The head after the operation. |
| `stopped` | object or null | The last [`stopped`](#events) event of the operation. |
| `rewound` | object or null | The last [`rewound`](#events) event of the operation. |
| `unsent` | array of strings | Steering messages that were queued and never given to the model. |

If the operation fails, the error's `data` carries `head` and `unsent` as well. A
failure after `stop` was requested has code `-32006` (`stopped`). When the session's
`max_usd` budget refuses the next model request, nothing is sent. Native stdio
reports `-32007` (`budget`); the embedded backend currently reports the turn failure
as `failed`. The request stays prepared, and `continue` sends it once the budget
allows it. Two budget refusals stay `failed`, because their message says what else to do:
a budget on a model the catalog has no price for (raising the budget would not help), and
a refusal inside a task that `task_start` runs, reported as the task being unable to go
on. A panic is reported as `internal` with a note that committed state is intact.

### `info`

API version, transport features and this build. Answered immediately.

| Param | Type | Notes |
| --- | --- | --- |
| none | | Any parameter is refused. |

Result: `{api_version, transport: "stdio", features, version, schema, engine, build}`.
`schema` and `engine` identify the store schema and turn engine; `build` is a
fingerprint of the running binary.

### `capabilities`

Params: none. Returns what this host can run, not the settings of a session:
`{host, builtin_tools, runners, sandbox, network, toolchain, sources, self_edit,
budget, tasks, compaction}`. Native answers `host: "native"`, `builtin_tools:
["all", "files", "none"]`, `runners: ["sandbox"]`, the current sandbox availability,
true for the five boolean capabilities after it, `tasks: ["wait", "queue"]` and
`compaction: ["model", "digest"]`. Source:
[`api/stdio.rs`](../spindle/store/src/api/stdio.rs).

The embedded package also exposes `capabilities` and `fit(dir, runner?)` under
feature `capabilities`. Its result has `host: "embedded"`, no `sandbox` field,
`builtin_tools: ["files", "none"]`, `runners: ["app"]` (also `"remote"` when
connected), budgets and both task modes, but no toolchain, host sources or self-edit.
`fit` returns `{changes, notes, refused}` without changing anything: `changes` is
one settings patch, `notes` are `{setting, from, to, why}`, and `refused` names
settings no patch can support. Its proposed runner defaults to `app`. An embedded
import includes the same `fit`; see [embedded.md](embedded.md#moving-sessions).

### `providers`

Providers in the provider catalog and whether each can be used. Checking readiness may
run credential commands, so a helper thread answers it.

Params: none.

Result: an array of [provider entries](#provider-entry).

### `list`

Sessions open in this process.

Params: none.

Result: `{sessions: [{session, busy, running}]}`. `running` names the turn-like
operation in progress (`prompt`, `continue`, `retry`, `rewind` or `task`) or is null.
Embedded entries also carry boolean `background`: a task is still running beside
the session. Embedded status instead reports `background` as a count.

### `create`

Creates a session in a new directory and opens it. The worker checks the provider's
credentials and reads any import before the session is created.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | Must not already hold a session (`conflict`). |
| `provider` | string | yes | A provider id from the catalog. |
| `model` | string | no | Defaults to the provider's default model. |
| `files` | array | no | Initial workspace files ([file params](#file-params)). |
| `import` | string | no | A host directory whose files become the initial workspace. Files in `files` replace imported files of the same path. |
| other [settings](#settings-input) | | no | `network`, `toolchain`, `sources`, `isolation`, `effort`, `compaction`, `compact_tokens`, `max_usd`, `max_steps`, `show_thinking`, `tools`, `builtin_tools`, `instructions`, `resend_unknown`, `tasks`. |

Result: the [status object](#status-object) plus `imported`: null, or `{files,
skipped}` when `import` was given.

Errors: `bad_request` (missing `provider`, invalid settings or files, a provider
that cannot be used, an app tool definition that is refused), `conflict` (a session
is already there), `failed` (the session could not be created).

### `open`

Opens an existing session in this process.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |

Result: the [status object](#status-object). Errors: `not_found` (`no session in
DIR; create one first`), `busy` (the session is closing).

### `close`

Lets go of a session this process holds. Calls queued before it are still answered.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |

Result: `{session, closed: true}`, or `{session, closed: false}` if the session was
not open here. Errors: `busy` while a turn runs (`stop it first`) or while the
session is already closing.

### `status`

Where the session stands. Opens the session in this process if needed. While idle the
worker answers with its store reconciliation; while a turn runs the answer is built
from committed state alone.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |

Result: the [status object](#status-object).

### `prompt`

Starts a turn with a new prompt and answers when the turn ends. When the head's turn
was stopped part way (`accepts_message` true while `accepts_prompt` is false), `prompt`
goes on with that turn instead: `text` is its next user message (see
[After a stop](#after-a-stop)).

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `text` | string | yes | 1 byte to 4 MiB, not blank; at most 65536 bytes for a turn stopped part way. |
| `files` | array | no | [File params](#file-params) added to the workspace first; a path already there is replaced. Refused (`failed`) for a turn stopped part way. |
| `state` | object | no | A JSON merge patch (at most 1 MiB) applied to the app state in the same commit as the prompt's first step. For a turn stopped part way, a step of its own just before the message. |
| `pictures` | array | no | Feature `pictures`: base64 JPEGs shown to the model with the message (see [Pictures with a prompt](#pictures-with-a-prompt)). Refused (`failed`), when not empty, for a turn stopped part way. |
| `expected_head` | integer | no | See [`expected_head`](#revisions-and-expected_head). |

Result: the [turn result](#turn-result). Events: `prompt`, then the turn's events,
ending with `stopped`. A message that goes on with a stopped turn is reported by a
`steered` event instead of `prompt`.

#### Pictures with a prompt

Since 0.1.13 (feature `pictures`) a prompt may come with what its sender attached, as a
model is shown it. `pictures` is a list of JPEGs as base64, each at most 1568 pixels on
its longer side and 1 MiB (the same limits as an [app tool answer](#app-tool-answer)'s
`picture`). The first four such JPEGs are kept; a picture that is not one is left out
without an error, and an entry that is not base64 is refused (`bad_request`). An empty list means none. With `pictures` left out, the prompt's own
`files` that are such JPEGs as they are come with it instead. Over HTTP, `say` names
them as upload digests (see [Commands and receipts](#commands-and-receipts)).

A model whose catalog entry takes images (`image_input`) sees them after the message,
from the turn's first request on, in every request until a later prompt brings pictures
of its own; a prompt without any leaves the earlier ones in view. Any other model is
sent none. The pictures are kept in the session's store, so they are still shown after
a reopen or a move by bundle.

The session records them by ending the prompt's stored text with a line of its own,
`[Shown with this message to a model that takes images: DIGEST ...]`, which the model
reads. Clients are given the text as it was sent, without that line: in `history`, in
the `prompt` event, in the prompt `targets` gives for a turn, and in `usage`
([`shape.rs`](../spindle/store/src/shape.rs) `pictured`,
[`driver.rs`](../spindle/store/src/driver.rs) `unpictured`,
[`driver_api.rs`](../spindle/store/src/driver_api.rs) `attach_pictures`).

### `continue`

Resumes an interrupted or stopped turn: adopts recorded replies and results without
sending them again, asks the app again for unanswered app tool calls, records a tool
call an earlier owner left running as not completed, and gives a turn paused at its
step limit its steps again (`extended`): as many as the session's `max_steps` says by
then. A model request whose outcome is unknown
is sent again only when the session has `resend_unknown`; otherwise `continue` fails and
says to run `retry`. When the turn has already stopped for another reason, it emits
`nothing_to_continue`. After a stop in a tool call, `continue` sends the next model
request with the stopped result in it; nothing runs again by itself (see
[After a stop](#after-a-stop)).

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `until` | string | no | Only `"unknown"`: run known work only, and fail with `stopped at unknown outcome ...` at an unknown outcome even when the session has `resend_unknown`. |
| `expected_head` | integer | no | |

Result: the [turn result](#turn-result).

### `retry`

Sends again an interrupted model request whose outcome is unknown, from the point
before it (it may be billed twice). When the session's first request is the one in
question there is nothing to rewind to: the old store is kept aside as
`store.abandoned-N` and a fresh store restarts the same prompt over the same files
(event `retrying_first`). `stop` and `steer` reach the restarted turn.

On a turn resting after a stop in a tool call, `retry` goes back to the point before
the request whose reply made the stopped call and asks the model again (that request
may be billed again). When that reply answered the session's first request there is no
such point (and, as the session has done work since, no fresh store stands in for it):
`retry` is refused, and `continue` goes on instead (see [After a stop](#after-a-stop)).

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |
| `expected_head` | integer | no |

Result: the [turn result](#turn-result). Events include `retrying` or
`retrying_first`.

### `rewind`

Goes back to a rewind target, restoring its conversation, workspace and app state as
a new revision. The rewind re-checks its target in full.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `revision` | integer | yes | A target from [`targets`](#targets) (`revision is required (see targets)`). |
| `expected_head` | integer | no | |

Result: the [turn result](#turn-result) with `rewound` set. Events: `rewound`, and
`app_calls_rewound` when app tool calls were taken back (what they did inside the
session is undone; anything they did elsewhere is the app's to undo).

### `compact_history`

Compacts the session's history now, between turns, as a turn's own compaction does
when the history outgrows its room ([driver.md](driver.md#compaction)): a summary asked
of the session's model, or the long results of earlier tool calls cleared where that
alone makes room. The model goes on from what is left; every message stays in the
session ([`transcript`](#transcript) still reads them all).

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |
| `expected_head` | integer | no |

Result: the [turn result](#turn-result), after the `compacting`, `compacted` and
`stopped` events. It fails (`failed`) when a turn is under way or stopped part way, and
when too little can be folded: the session is left as it was.

### `task_start`

Starts or finds a task: a session of its own under the session's `tasks/`
directory, working on a copy of the session's files. The same `task` id finds the
same task again; a later start under the same id with different input fails, and so
does one whose model does not take its effort.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | The parent session. |
| `task` | string | yes | 1 to 80 letters, digits, `-`, `_` or `.`. |
| `prompt` | string | yes | 1 to 65536 bytes, not blank. |
| `model` | string | no | A model name (at most 256 bytes); must be allowed by the session's `tasks.models`. |
| `effort` | string | no | An [effort level](#settings-input). |
| `files` | string | no | `"keep"` or `"discard"`. |
| `settings` | object | no | May narrow `model`, `effort` and `max_usd` only. |
| `report` | string | no | `"wait"` (default) runs the task to the end of its turn; `"queue"` starts it in the background and returns at once. |
| `expected_head` | integer | no | |

Result: the [turn result](#turn-result) plus, for `report: "wait"`,
`{task, answer, failed, state: "finished"}` (`task` is the task's directory), or for
`report: "queue"`, `{task, queued: true}`. A `wait` task that stops before answering
fails with `task stopped before answering`. Native `stop` on the parent stops its
tasks too. The embedded package supports both modes; stopping a finished parent
turn that only waits for tasks ends that wait as complete and leaves them running.

A queued task retains a report: its answer, or `[task KEY: stopped]` when it ends
without one, with a reason when its provider failed, a send is unknown or its worker
crashed. That reason is retained as `{content, failed: true}` in `answer`. The
parent reads it at its next request boundary or `continue`, rather than remaining
blocked. Starting the same stopped task id again resumes it and reports its next
end; a finished child is not rerun. Rewind abandons children created after the
target and makes reports delivered after it readable again. Source:
[`turn.rs`](../spindle/store/src/turn.rs),
[`agent/tasks.rs`](../spindle/store/src/agent/tasks.rs) and
[`embedded/host.rs`](../spindle/store/src/embedded/host.rs).

### `stop`

Asks the running turn-like operation to stop, and stops the session's tasks.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |

Result: `{session, stopping: true}`. The running operation's own request is then
answered (often with error `stopped`, `-32006`). Errors: `not_running` when nothing
runs or the session is not open here.

#### After a stop

Where the turn rests depends on what the stop cut off. The HTTP `stop` command leaves
the same states.

- **A tool call** (`bash`, `run_code`, a file or job tool) ends and is recorded at once
  as a failed result (`failed: true`): what it printed until then, bounded as any
  output is, and a line saying the user stopped it. The workspace keeps only the
  changes the call's runner reports: a native host's sandbox discards a run it did not
  finish, so none. What a script's calls did outside the workspace is not undone. The
  stopped call is a known outcome, so nothing runs it again, neither `continue` nor a
  reopen. Calls of the same reply that had not started are recorded as not run
  (`tool_refused` with `Not run: the user stopped the turn before this call
  started.`). The turn then rests between its steps (`phase` `after_tools`), and a
  `rewind` works at once, since no call is left without a result.
- **A model request** keeps an unknown outcome (it may have been billed, and usage
  counts it as `unknown`), as after any interrupted request. The turn rests at
  `phase` `model_wait`.
- **An app tool call**: nothing is recorded, and the next `continue` asks the app again
  with `again: true` (see [App tool call](#app-tool-call)).

From a turn stopped in a tool call, three ways go on:

- **A message**: [`prompt`](#prompt) (HTTP `say`) with text alone. It is committed as
  the turn's next user message, read after the stopped result, and the turn goes on
  (event `steered`). The model reads that the step was stopped, then the message, so a
  stop followed by a message is a way to steer. A message with files is refused with
  the reason; send the files with the next message.
- **[`continue`](#continue)**: the model reads the stopped result and decides what to
  do. Nothing runs again by itself.
- **[`retry`](#retry)**: back to the point before the request whose reply made the
  stopped call, and the model is asked again (that request may be billed again). A call
  made by the reply to the session's first request has no such point, and `retry` is
  refused with a message that says so.

After a stop in a model request, a message (text alone) goes back to the point before
that request, as `retry` does, and the request is made again with the message read;
the cut request stays counted. The message is refused when that request's reply is
already saved (`continue` reads it in; then send the message) and when it is the
session's first request (there is no point before it). `continue` and `retry` work as
after any interrupted request.

`accepts_message` in the [head state](#head-state) says whether a message (text alone)
is taken now. A host that stops between a user's stop and the record of the stopped
call leaves the call reserved; `continue` then records it as not completed
(`tool_interrupted`) and never runs it.

### `steer`

Queues a message for the running turn; the model reads it at the next step boundary
(event `steered`). With `now`, the reply being written is cut so waiting messages are
read first (`reply_cut`, or `reply_not_cut` when there is no earlier point to prepare
the request from); `now` alone asks this of messages already waiting.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `text` | string | unless `now` | 1 to 65536 bytes, not blank. |
| `now` | boolean | no | |

Result: `{session, queued}` (messages now waiting). Errors: `not_running` (no
`prompt`, `continue` or `retry` running here, or `now` alone with nothing waiting),
`busy` (32 messages already waiting), `bad_request`. Messages the turn never read
come back in the turn result's `unsent`.

### `app_tool_result`

Answers an app tool call announced by an [`app_tool`](#app-tool-calls) event. See
[App tool answer](#app-tool-answer) for the answer fields.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `call` | string | yes | The event's `call`. |
| `content` | string | one of `content`, `error`, `unknown` | Text for the model (at most 4 MiB). |
| `error` | string | | Text for the model; marks the call failed. |
| `failed` | boolean | no | With `content`. |
| `unknown` | boolean | | `true`: the app cannot tell whether the call ran (it was asked `again`, or the app began acting and lost track of it); `content` says what it knows, and the model reads it as the reason. |
| `files` | object | no | Workspace changes kept with the result. |
| `state` | object | no | A JSON merge patch to the app state, committed in the same step as the result. |
| `details` | any | no | Private data (at most 1 MiB) for the app's own UI; never sent to the model. |
| `picture` | string | no | Feature `pictures`: a base64 JPEG the model sees with the result. |

Result: `{session, call, accepted: true}`. Errors: `bad_request` (missing `call` or
a malformed answer), `conflict` (`that app tool call is not waiting for an answer`:
already answered, stopped, timed out or unknown), `not_running` (session not open
here).

### `state`

The app state committed as of a revision.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |
| `revision` | integer | no |

Result: `{head, revision, state}`. Errors: `not_found` (no session, or the revision
is not committed).

### `state_set`

Applies a JSON merge patch to the app state.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `patch` | object | yes | A JSON merge patch of at most 1 MiB. |
| `expected_head` | integer | no | Only when no turn runs (`busy` otherwise). |

Result: between turns, the change is a step of its own: `{session, revision}` (its
event `state` names this request). While a `prompt`, `continue` or `retry` runs, the
change waits for the turn's next step boundary: `{session, queued}`. Changes sent too
late for the turn's last step are committed after it, each as a step of its own, or
refused with a `state_refused` event.

Errors: `bad_request`, `busy` (32 changes already waiting, `expected_head` while
a turn runs, or a `rewind` or `task_start` running), `head_moved`, `conflict` (the
state cannot be kept now; before the first turn there is no step to keep it with, so
it goes with the first prompt's `state`).

A state step goes only between steps. After a stop that cut a model request off, the
turn is in the middle of a step, and `state_set` is refused (`conflict`) until
`continue`, `retry` or a rewind settles it; a change queued for such a turn is refused
with `state_refused`, and a message sent there with a `state` fails. A stop in a tool
call leaves the turn between its steps, where `state_set` works (see
[After a stop](#after-a-stop)).

### `history`

The conversation committed at a revision.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `revision` | integer | no | |
| `from` | integer | no | Return messages from this index on. |

Result: `{head, revision, messages, total, app_details}`: `messages` in
[message form](#messages), `total` counting all messages, and `app_details` the
private `details` of app tool answers as `[{call, effect, details}]`. `show` results
carry `display`, steering messages carry `steer`, and task reports carry
`report: {task, state}` (see [Messages](#messages)).

### `transcript`

The whole conversation as one Markdown text: what was asked, the thinking a reply kept,
what was said, and each step with its input and its result in full. What compactions
folded away is read from just before each, so nothing is missing from it.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `title` | string | no | Heads the text. |
| `revision` | integer | no | The head when absent. |

Result: `{text}`. Its last line is its record: the revision it is of and the SHA-256 of
every line above it. `spindle log --check FILE` says whether a saved copy is still that
session's, line for line ([cli.md](cli.md#inspecting-a-session)).

### `files`

The workspace committed at a revision.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `revision` | integer | no | |
| `from` | integer | no | Accepted and ignored. |

Result: a [workspace listing](#workspace-listing).

### `read`

One workspace file's bytes at a revision.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |
| `path` | string | yes |
| `revision` | integer | no |

Result: `{path, size, encoding, content}`: `encoding` is `"utf8"` with the text, or
`"base64"` with standard padded base64 for bytes that are not UTF-8. Errors:
`not_found` (`no file PATH in the workspace at that revision`).

### `targets`

Points the session can rewind to.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |

Result: `{targets: [{revision, kind, last}]}` ([rewind target](#rewind-target)).
Refused with `busy` while a turn runs, and fails (`failed`) while a step is
unresolved (`continue` first). The embedded `targets` also accepts `limit`
(default 48, 1–8192) and `until: "settled"`, which searches back to a completed turn
instead of assuming one is within a fixed recent window.

### `usage`

The session's model spend.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |

Result: the [usage form](#usage-form). Both hosts use
[`spend.rs`](../spindle/store/src/spend.rs) for retained pricing and worst-case
budget checks. The embedded package counts during a turn only with `max_usd`
(and emits `cost`); without a cap, this method counts when asked. Embedded calls
are undated and the report excludes child tasks; budget checks share open-tree
spend and recursively count retained child stores after reopen. Freed tasks retain
counted spend in the parent ledger. See [embedded.md](embedded.md#settings-and-limits).

The embedded package's result adds `context`, how full the history is:
`{tokens, window, history, room}`. `tokens` is what the provider counted for the
session's last reply with its request (null before one, where the provider counts none,
and once the history was compacted after that reply, until the next reply counts it as
it is; after a rewind it is the count of the newest reply the history still holds);
`window` the model's context window (null where the catalog does not say); `history` and
`room` the history's bytes as its next request would carry them, beside the bytes it may
reach before its older turns are compacted (null before the first turn).

### `recover`

What the session's owner left unfinished and what is safe to do about it, read
without the owner lock. A host that has just started uses `wake.work` to decide
whether to resume a session by itself.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |

Result: the [recovery report](#recovery-report).

### `settings`

Reads or changes the session's settings. With only `dir`, returns the stored settings
(answered at once, also while a turn runs). With any setting, the change is applied
by the worker: a new provider's credentials are checked, and the session must be
idle.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |
| any [setting](#settings-input) | | no |

`provider` re-resolves the route (with `model`, or the provider's default); `model`
alone picks another model of the current provider.

Result: the [settings form](#settings-form) after the change. Errors: `bad_request`
(invalid value, unknown parameter), `busy` (a turn runs), `conflict` (the change
cannot be saved).

### `doctor`

Checks the session and its host, repairing only what is safe to repair. The worker
lets go of the store while the check runs.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |

Result: `{ok, findings: [{check, ok, warning, detail}]}`; `ok` is true when every
finding is.

### `export`

Writes the head's workspace and app state to a host directory, in separate places:
`TARGET/workspace/...` and `TARGET/state.json`.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `target` | string | yes | Absent or empty. |

Result: `{target, files}` (`files` is the count written).

### `export_session`

Writes the whole session (its store and every task's) to a bundle file. Unless
`keep`, the session moves: this copy is sealed and refuses all work, and this process
closes it; it continues only where the bundle is imported.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | |
| `target` | string | yes | A file path that must not exist. |
| `keep` | boolean | no | Default false. |

Result: `{target, size, head, identity, files, moved, warnings}`. A running
background task refuses the export. Moves are checked record by record before
sealing; copies (`keep`) are checked as far as bundle facts require, and import
always checks every record. Schema 20 and 21 are accepted; more than eight intents
in a step widens a store atomically to 21 (at most 256). A schema-19 store image
migrates when it is opened, and since 0.1.13 a bundle whose manifest names schema 19
is accepted again (0.1.12 and some builds before it refused such a manifest); the
bundle itself is not changed. A native host never writes metadata into the
sealed source or into a store owned by the package. See [store.md](store.md).

Embedded storage additionally offers `compact {dir}` (`compactSession(dir)`):
`{session, before, after, stores}` gives byte sizes and store count after returning
free pages of the session and its tasks. A synced, fully checked compacted copy
replaces each closed store; running turns or background tasks refuse it. Memory
storage returns zeros. `checkBundle(bytes)` checks a bundle whole without writing,
returning `{head, identity, files, sourceState}`; `exportSession(..., {keep: true, whole: true})`
requests full checking for a backup copy too. Embedded exports copy by default;
native and HTTP exports still move by default. A two-step embedded move first keeps
the bytes durably, then calls `sealSession(dir, {expectedHead, expectedState})`,
using `bundleFacts(bytes).head` and `.sourceState`. The fingerprint covers settings,
usage and task records/stores as well as the head; changes refuse the seal.
`exportTask` and `task_drop` (`dropTask` in JS) additionally export then free a
finished task's store, retaining its spend. These require feature `task_storage`. These are embedded methods, not
native stdio or HTTP routes; see [embedded.md](embedded.md#giving-space-back).

### `import_session`

Writes a session bundle as a new session directory and opens it. The session keeps
its identity: it is the same session, moved. The bundle is unpacked from its file into
a new staging directory beside `dir` (owner-only on Unix) and checked there, every
store where it lies (as `POST /v1/threads` checks it, holding no store in memory), and
only then renamed into place; a refused bundle leaves nothing behind. A staging
directory that a stopped import left for the same `dir` is removed by the next import
there, never a live import's (another process's only on Unix, once that process is
gone).

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | Absent or empty (`conflict` if a session is there). |
| `source` | string | yes | The bundle file. |

Result: the [status object](#status-object) plus `imported: {session, head,
identity, files}`.

### `task_wait`

Waits for a task to finish, up to a timeout. Answered by a helper thread.

| Param | Type | Required | Notes |
| --- | --- | --- | --- |
| `dir` | string | yes | The parent session. |
| `task` | string | yes | The app's task id, or the task's directory name. |
| `timeout_s` | integer | no | 0 to 86400; default 600. |

Result: `{task, state, answer, pending}`: `task` is the task's directory, `state` its
run state (`running`, `finished`, `stopped`, `abandoned`), `answer` `{content,
failed}` or null, and `pending` whether it is still running. Errors: `not_found` (no
such task). Embedded `task_wait` returns immediately with the same entry shape
as its `tasks` list; `timeout_s` is accepted but ignored. Follow work and events
to wait.

### `task_stop`

Native hosts request cancellation of a running task; `stopping` is not an
acknowledgement that its worker has terminated. The embedded host stops its local
background child where it is.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |
| `task` | string | yes |

Result: `{task, stopping}`: `task` is the task's registry key (`app:` and the id for
a task the app started), `stopping` whether a running task was stopped.

### `tasks`

The tasks a session started.

| Param | Type | Required |
| --- | --- | --- |
| `dir` | string | yes |

Result: `{tasks: [{task, dir, status}]}`: `task` is the task directory's name, `dir`
its path, and `status` its [head state](#head-state) (or null).

The embedded result is `{tasks: [{task, state, queued, answer, pending, delivered,
prompt}]}`: `task` is a `dir#key` label, `answer` is `{content, failed}` or null,
`pending` means its host still runs here, `delivered` is boolean, and `prompt` is
the first nonblank prompt line, trimmed to 80 characters. Sources:
[`embedded/backend.rs`](../spindle/store/src/embedded/backend.rs) and
[`embedded/host.rs`](../spindle/store/src/embedded/host.rs).

## Events

Every observable step of a session is an event: a JSON object whose `type` is the
event's name in snake_case and whose other fields keep the event's field names
(`Event::to_json` in [`protocol.rs`](../spindle/store/src/protocol.rs), with the
variants documented in [`driver_types.rs`](../spindle/store/src/driver_types.rs)).
The TypeScript union `SpindleEvent` in
[`embedded.d.mts`](../spindle/clients/js/embedded.d.mts) types the same forms, except
`pack_view` and the HTTP-only events.

- **stdio** sends each as an `event` notification:
  `{"session": DIR, "request": ID, "event": {...}}`. `request` is the id of the
  request whose operation caused the event (a turn-like method, or a `state_set`
  between turns), and null otherwise.
- **HTTP** sends each as an SSE frame `event: event` on
  `GET /v1/sessions/:id/events` (see [Event stream](#event-stream)).

Events arrive in order. Live output and text deltas are previews; the committed
history is what `history` returns.

### Turn events

| `type` | Fields | Meaning |
| --- | --- | --- |
| `prompt` | `text` | A prompt was committed and starts the next turn. |
| `compacting` | `before` (bytes) | Older history is being compacted: the session's model is asked for its summary (a request of its own, which can take as long as a reply). `compacted` follows, with a digest in the summary's place when none comes. |
| `compacted` | `before`, `after`, `cleared` | Older history was compacted; sizes are checkpoint bytes. `cleared`: only the long tool results of its older part were cleared, the conversation kept (no summary). |
| `model_step` | `provider`, `model`, `step` | A model request is about to be sent. |
| `model_delta` | `text` | A streamed text preview delta. |
| `model_text_withdrawn` | none | The provider withdrew the text preview it streamed. |
| `model_thought` | `text` | The thinking a recorded step kept to read, before its `model_text`; none for a step that kept none (see `show_thinking`). |
| `model_text` | `text` | The recorded model text of a step; empty text ends streamed text. |
| `usage` | `input`, `output` | Token usage of a recorded model response. |
| `cost` | `usd`, `turn`, `total`, `billing` | What a recorded call (or a script's nested calls, or a compaction summary) cost at its record-time price, the turn so far and the session in total; `billing` is `priced`, `subscription`, `unpriced` or `mixed`. |
| `response_reused` | none | A recorded model response was adopted without sending. |
| `provider_retry` | `status`, `seconds`, `attempt`, `compacting` | The provider refused a request before generating anything (HTTP `status`); it is sent again after `seconds`, after compacting the history when `compacting`. |
| `tool_call` | `id`, `name`, `input` | A tool call is shown before it runs. |
| `tool_skipped` | none | The repeat guard skipped a tool call. |
| `tool_refused` | `reason` | A tool call was refused before it ran, or recorded as not run because the user stopped the turn before it started. |
| `tool_reused` | none | A recorded tool result was adopted without running. |
| `tool_interrupted` | none | A tool call an earlier owner left running (it stopped before the result was recorded) was recorded as not completed. A call the user's stop ends is recorded with its output instead (a failed `tool_result`; see [After a stop](#after-a-stop)). |
| `unisolated` | `reason` | Commands in this session run directly on the host, without isolation; sent once, before the first such command. |
| `output` | `stream`, `data` | A chunk of live process output: `stream` is `stdout` or `stderr`, `data` is standard base64. |
| `output_end` | none | Live output for the current call has ended. |
| `display` | `display` | The cards a `show` call put in the chat (`[{path, kind, title, size, revision}]`), sent just before its `tool_result`. Not sent over HTTP, which puts them on the `tool_result` (see below). |
| `tool_result` | `content`, `failed` | The recorded result of a tool call. Over HTTP, a `show` result also carries `display`. |
| `nested` | `label` | A nested call made by a running script, or a task's progress note. |
| `steered` | `text` | A message was given to the model: one sent while the turn ran, or a message that goes on with a turn stopped part way. |
| `reply_cut` | none | The reply being written was cut so a message sent with `now` is read first; the request is prepared again with it (the cut reply may still be billed). |
| `reply_not_cut` | none | A `now` message could not cut the reply (no earlier point to prepare the request from); it is read once the reply ends. |
| `pack_view` | `pack`, `title`, `markdown` | A session pack showed a view. |
| `settings_applied` | `text` | Settings the model queued with its `settings` tool were applied, or refused, as the turn ended; `text` says which. |
| `stopped` | `reason`, `steps`, `revision`, `files`, `complete` | The turn stopped: `reason` is a sentence (`done`, `cancelled`, ...), `steps` the steps taken, `revision` the head, `files` the workspace file count, `complete` whether it finished. |

### Recovery and history events

| `type` | Fields | Meaning |
| --- | --- | --- |
| `rewound` | `target`, `revision`, `kind`, `abandoned` | A rewind completed: `target` is the revision restored, `revision` the new head, `kind` `settled` or `before_model`, `abandoned` the requests abandoned by rewinds (as in `status.abandoned`). |
| `app_calls_rewound` | `calls` | App tool calls (their `call` ids) whose answers a rewind took back. |
| `retrying` | `target`, `head` | A retry starts from an earlier point. |
| `retrying_first` | `path` | The first request is retried in a fresh store; the old store is kept at `path`. |
| `nothing_to_continue` | none | The turn had already stopped (other than at its step limit), so `continue` had nothing to do. |
| `extended` | `steps` | `continue` gave a turn paused at its step limit its steps again: as many as its session says now (null: it pauses there no more). |

### App state events

| `type` | Fields | Meaning |
| --- | --- | --- |
| `state` | `revision`, `changed` | The app state changed at `revision`; `changed` lists the top-level keys that differ. |
| `state_refused` | `reason` | A state change sent while the turn ran could not be kept. |

### Task events

| `type` | Fields | Meaning |
| --- | --- | --- |
| `task` | `task`, `event` | An event of a task's own session, wrapped: `event` is that event's JSON form. |
| `task_reported` | `task`, `name`, `text` | A background task's retained answer or stopped report was committed; `name` is the short task name used by task events. |
| `task_started` | `task`, `result` | HTTP only: a `task_start` command's result. |

### App tool calls

`app_tool` and `app_tool_done` come from the transport that waits for the answer,
not from the session's event list; both transports send them with the same fields.
`app_tool_details` is a session event.

| `type` | Fields | Meaning |
| --- | --- | --- |
| `app_tool` | `call`, `tool_use_id`, `name`, `input`, `again`, `rerun`, `timeout_s` | The session waits for the app to answer this call (see [App tool call](#app-tool-call)). |
| `app_tool_done` | `call`, `outcome` | The wait ended: `outcome` is `answered`, `failed`, `unknown`, `no_answer` or `stopped`. |
| `app_tool_details` | `call`, `details` | The private `details` an answer carried, recorded with its result. |

### Command events (HTTP only)

| `type` | Fields | Meaning |
| --- | --- | --- |
| `command_done` | `request_id`, `state`, `error`, `receipt_saved`, `unsent`, `code` | A command's worker ended: `state` is `completed` or `failed`; `unsent` holds steering messages it could not send. `code` is `budget` when the session's budget refused the next model request (nothing was sent). |

## Data types

### Status object

The result of stdio `status`, `open`, `create` and `import_session`: the
session's own report merged with its [head state](#head-state).

| Field | Type | Meaning |
| --- | --- | --- |
| `session` | string | The session directory. |
| `provider`, `model` | string | The route in use. |
| `head` | integer | The current revision. |
| `epoch` | integer or null | Owner epoch; null before the first turn and while a turn runs. |
| `prompts` | integer | Prompts in the current history. |
| `state` | string | A human-readable phase (`no turns yet`, `running a prompt`, ...). |
| `files` | integer | Workspace file count. |
| `unresolved` | integer or null | Steps with an unknown outcome; null while a turn runs. |
| `abandoned` | integer or null | Requests abandoned by rewinds; null while a turn runs. |
| `rejected` | integer or null | Requests the provider refused before generating anything; null while a turn runs. |
| `isolation`, `effort` | string | From the settings. |
| `phase`, `stop`, `stop_text`, `complete`, `accepts_prompt`, `accepts_message`, `recorded`, `rejection`, `wake` | | See [head state](#head-state). While a turn runs, `wake` is `{work: "running", why: null}`. |
| `activity` | string | `stopping`, `waiting_app`, `model`, `tools` or `running` during a turn; `blocked`, `resumable` or `idle` between turns. `wake.why` explains a block. Stdio and the embedded package report these codes; the HTTP [session object](#session-object) has no `activity` (read `busy`, `stopping` and `phase` there). |
| `background` | integer | Embedded only: how many background tasks run. Its activity is `waiting_tasks` while a finished turn waits for their reports, or `background` between turns while tasks still run. |
| `busy` | boolean | A turn-like operation runs in this process. |
| `running` | string or null | Its name. |
| `settings` | object | The [settings form](#settings-form). |

### Head state

Where a session's committed head stands, read without its owner lock (`head_state`
in [`api.rs`](../spindle/store/src/api.rs), `head_on` in
[`reads.rs`](../spindle/store/src/reads.rs)). Used in the status object, the HTTP
session object and each `tasks` entry.

| Field | Type | Meaning |
| --- | --- | --- |
| `head` | integer | Current revision. |
| `phase` | string | `empty` before the first turn, or a [phase](#phases-and-stop-codes). |
| `stop` | string or null | A [stop code](#phases-and-stop-codes) once stopped. |
| `stop_text` | string or null | The stop as a sentence. |
| `complete` | boolean | The turn finished. |
| `accepts_prompt` | boolean | A new prompt can start a turn (before the first turn, or after a finished one). |
| `accepts_message` | boolean | A message (text alone) is taken now: true when `accepts_prompt` is, and for a turn stopped part way that goes on with a message: one resting between its steps (`ready`, `after_tools`, `final_review`), or waiting on a model request whose reply is not saved and that is not the session's first. A running turn passes through these phases too: a message is taken only once nothing runs. See [After a stop](#after-a-stop). |
| `prompts` | integer | Prompts in the history. |
| `files` | integer | Workspace file count. |
| `recorded` | boolean | For a waiting model step: its reply is already recorded (`continue` adopts it without sending). |
| `rejection` | object or null | For a waiting model step: the provider's refusal, `{status, detail}`. |
| `wake` | object | `{work, why}` from the [recovery report](#recovery-report). |

### Phases and stop codes

| Phase | Meaning |
| --- | --- |
| `empty` | No turn yet (revision 0). |
| `model_wait` | A model request is pending. |
| `tools_wait` | Tool calls are pending. |
| `ready`, `preparing`, `after_tools`, `final_review` | Between steps. A stop in a tool call leaves the turn at `after_tools`. |
| `stopped` | The turn stopped; `stop` says why. |

| Stop code | `stop_text` |
| --- | --- |
| `complete` | done |
| `step_limit` | stopped: step limit reached. The turn made as many model requests as its session's `max_steps` says (1,000 unless set) and paused: nothing failed, and `continue` gives it as many again, or what the session says by then. Where the turn's number is at hand the sentence goes on "(the turn pauses every N model requests; nothing failed, and continuing it goes on)"; clients know the pause by its first words. |
| `budget` | stopped: budget reached (defined by the engine; Spindle refuses over-budget requests with the `budget` error instead, so it does not occur) |
| `tool_policy` | stopped by tool policy |
| `content_filter` | stopped by the provider's content filter |
| `recovery_budget` | stopped: too many incomplete responses |
| `cancelled` | cancelled |

### Settings input

Settings accepted by stdio `create` and `settings`, and (where marked) by the HTTP
`new` and `settings` commands. Validation is in `apply_settings`
([`api/stdio.rs`](../spindle/store/src/api/stdio.rs)) and `apply_json`
([`agent/app_tools.rs`](../spindle/store/src/agent/app_tools.rs)).

| Setting | Type | Default | HTTP | Meaning |
| --- | --- | --- | --- | --- |
| `provider` | string | required at create | yes | Provider profile id from the catalog. Its credentials are checked. |
| `model` | string | the provider's default | yes | Model id sent in requests. |
| `network` | boolean | `false` | yes | Commands get internet access. |
| `toolchain` | boolean | `false` | yes | Commands get the host Rust toolchain (HTTP refuses it on a host without one). |
| `sources` | array of strings | `[]` | no | Host directories mounted read-only beside the workspace in toolchain runs; two that would mount at the same name are refused. |
| `isolation` | string | `auto` | no | `auto` (sandbox when the host supports it, otherwise run directly and say so), `required` (refuse to run commands without the sandbox), `off` (never sandbox). Sessions created over HTTP always use `required`. |
| `effort` | string | `default` | yes | `default`, `off`, `low`, `medium`, `high`, `xhigh` or `max`; must be valid for the provider and model. |
| `compaction` | string | `model` | yes | `model` (the session's model summarizes older history; a deterministic digest stands in if that request fails) or `digest` (deterministic digest, no extra request). |
| `compact_tokens` | integer or null | 256,000 | yes | Compact once the history passes about this many tokens, even where the model's window is larger (each request sends the whole history again): 16,000 to 100 million, reckoned at 2.4 bytes of history a token. `null` or `0` for the window alone; a session made before the setting reads `null`. |
| `max_usd` | number or null | null | yes | Dollar budget; a model request whose worst case would take the spend past it is not sent. `null` removes it. |
| `max_steps` | integer or null | 1,000 | yes | The model requests one turn makes before it pauses at `step_limit`, to be continued. `null` or `0` for no pause. A turn takes it as it begins and each time it is continued past its pause, so it may change while a turn is paused. |
| `show_thinking` | boolean | `false` | yes | The reader asked to see the model's thinking: clients show what replies kept of it (`model_thought`, a `thinking` or `reasoning` block's `text`), and the reasoning an OpenAI Chat server streams, which no request need send back, is kept with the session to be shown. `false`: no client draws any and none is kept beyond what a provider must be sent back, so the session is no larger for it. It shapes no request and may change wherever the session rests. |
| `tools` | array | `[]` | yes | [App tool declarations](#app-tool-declaration). |
| `builtin_tools` | string | `all` | yes | Which of Spindle's own tools are offered: `all`, `files` (`read_file`, `write_file`, `edit_file`) or `none`. |
| `instructions` | string or null | null | yes | Added to the system prompt; at most 32 KiB. `null` or `""` clears it. |
| `resend_unknown` | boolean | `false` | yes | Send again, by itself, a model request whose outcome a crash left unknown (it may be billed twice). |
| `tasks` | boolean or object | `false` | yes | Let the model start tasks: `true` (default policy) or a [task policy](#task-policy). |

Over HTTP, `tools`, `builtin_tools`, `instructions`, `resend_unknown` and `tasks`
change only between turns; other `settings` fields sent during a run are queued until
the turn ends (`pending_settings` in the session object).

### Settings form

`settings_json` in [`protocol.rs`](../spindle/store/src/protocol.rs): `{provider,
model, network, toolchain, sources, isolation, effort, compaction, compact_tokens,
max_usd, max_steps, show_thinking, self_edit, tools, builtin_tools, instructions,
resend_unknown, tasks}`. `tools` holds
the full declarations (with defaults filled in), `tasks` is `false` or the task
policy object, and `self_edit` is true for a host thread whose workspace is
Spindle's own source. An embedded session also has `runner`.

### Task policy

| Field | Type | Default | Range |
| --- | --- | --- | --- |
| `max_depth` | integer | 2 | 1 to 16 |
| `max_running` | integer | 4 | 1 to 16 |
| `models` | array of strings | `[]` (any model) | at most 64 names |

Unknown fields are refused.

### App tool declaration

A tool the app supplies (`AppTool` in
[`agent/app_tools.rs`](../spindle/store/src/agent/app_tools.rs)). The model sees app
tools after Spindle's own, in the order given. At most 64 per session, with unique
names.

| Field | Type | Default | Rules |
| --- | --- | --- | --- |
| `name` | string | required | 1 to 64 ASCII letters, digits, `_` or `-`; not a Spindle tool name (`bash`, `run_code`, `read_output`, `read_file`, `write_file`, `edit_file`, `start_job`, `read_job`, `stop_job`, `show`, `settings`, `spindle_source`, `spindle_install`), not reserved (`task`, `tasks`, `http`, `state`, `dext-model-v1`), and not starting with `spindle_` or `dext`. |
| `description` | string | required | 1 to 4096 bytes. |
| `input_schema` | object | `{"type": "object", "properties": {}}` | A JSON Schema with `"type": "object"`, at most 64 KiB. |
| `rerun` | `"safe"`, `"no"` or boolean | `"no"` | Whether running a call twice is harmless. Spindle only passes it on, in the `app_tool` event; clients use it to answer `again` calls. |
| `timeout_s` | integer | 600 | 1 to 86400: how long a call waits for the answer. |
| `max_output` | integer | 65536 | 1 to 1048576: answer text bytes shown to the model; the full output stays in its artifact. |

Unknown fields are refused.

### App tool call

The `app_tool` event. A call is reserved in the store before the app is asked, and
recorded with the app's answer, so files the answer writes are rewound with its step.

| Field | Type | Meaning |
| --- | --- | --- |
| `call` | string | The call's id: the same for as long as the call exists, across crashes and restarts, and new for a call a rewound conversation makes again. Answers name it. Treat it as opaque; an app that keeps its own record of calls by this id never runs one twice. |
| `tool_use_id` | string | The model's id for the call. |
| `name` | string | The tool. |
| `input` | any | The model's input. |
| `again` | boolean | An earlier owner reserved this call and stopped before an answer was recorded: the app may already have run it. |
| `rerun` | string | The declaration's `rerun`, `"safe"` or `"no"`. |
| `timeout_s` | integer | How long the answer is waited for. |

Calls run one at a time. The wait ends when:

- the app answers (`app_tool_done` `answered` or `failed`; `unknown` for an
  `unknown` answer, which the model reads as "could not confirm whether this call
  ran");
- `timeout_s` passes (`no_answer`): the model reads `No answer from the app within N
  s; the call may still have run.`;
- the run is stopped (`stopped`): nothing is recorded, and the next `continue` asks
  again with `again: true`.

A recovery report lists an unanswered call as kind `app_tool` with `next: "answer"`.
Over HTTP, a waiting call is also in the session object (`app_tool`, `app_tools`), so
a client that connects late can answer it.

### App tool answer

`AppAnswer::from_json` in [`agent/app_tools.rs`](../spindle/store/src/agent/app_tools.rs);
the same object is the stdio `app_tool_result` params (without `dir` and `call`) and
the HTTP `app_tool_result` body (with `call`).

| Field | Type | Meaning |
| --- | --- | --- |
| `content` | string | The result text (at most 4 MiB; longer is refused, not cut). |
| `error` | string | The result text of a failed call. Exactly one of `content` and `error`, unless `unknown`. |
| `failed` | boolean | With `content`: the call failed. |
| `unknown` | boolean | `true`: the app cannot tell whether a call asked `again` ran; `content` may add what it does know. |
| `files` | object | `{write: {PATH: text}, write_base64: {PATH: base64}, executable: [PATH], delete: [PATH]}`. `executable` may only name files the answer writes; a path written twice is refused. |
| `state` | object | A JSON merge patch committed with the result. A patch that cannot be kept (over the 1 MiB the state may hold) is dropped and the result recorded without it. |
| `details` | any | Private data for the app's own UI, at most 1 MiB: retained with the result, sent as `app_tool_details`, returned in `history.app_details`, and never passed to the model. |
| `picture` | string | Since 0.1.13 (feature `pictures`), with `content`: a picture of what the result is about (a screenshot, say), as a base64 JPEG of at most 1568 pixels on its longer side and 1 MiB. |

Unknown fields are refused, so a host from before `pictures` refuses an answer that
carries `picture` (`bad_request`, naming the field); a client sends it again without.

**A result's picture.** The picture is kept in the store with the result, and a model
whose catalog entry takes images (`image_input`) is sent it right after the result, in
each request, while that result is among the newest three that have a picture. To any
other model, and once newer pictures have come, the result is its text alone. A picture
that is not a JPEG or is over a limit is left out and a line added to the result's text
says why (`[spindle: the picture is not shown to the model: ...]`); the same happens
when the answer's text is longer than the tool's `max_output`, because the one object
kept beside a result is then its whole text. A failed answer keeps no picture, and a
script's call gets the text only. Only the JPEG's frame header is read: its pixels are
never decoded by Spindle. No transcript or schema change carries it (the result's
metadata has status `picture` and the picture's digest), so an older build reads such a
store as text.

If a provider refuses a request that showed pictures with an error that names images
(status 400, 404, 415, 422 or 500 and the words image, vision or multimodal: a model
the catalog wrongly says takes them), the request is sent again at once without them,
and that run of the host shows that provider and model no more
([`driver.rs`](../spindle/store/src/driver.rs) `refuses_images`). A recorded request
holds the pictures it showed, so a store grows by more than the pictures' own size:
about 5.9 MiB for twelve steps that each brought a 200 KiB picture.

### Recovery report

`recovery` in [`api.rs`](../spindle/store/src/api.rs): `{head, phase, crashes, items,
wake}`. A session without a store yet reports `{head: 0, phase: "empty", crashes: 0,
items: [], wake: {work: "none", why: null}}`.

| Field | Meaning |
| --- | --- |
| `head` | Committed head. |
| `phase` | Head phase, or `empty`. |
| `crashes` | Owners that stopped without closing at this step since the head last moved. |
| `items` | One item per open effect, admitted input or stop. |
| `wake` | `{work, why}` and, when a provider asked for a delay, `retry_after` (seconds). |

`wake.work`:

| Value | Meaning |
| --- | --- |
| `none` | Nothing to do. |
| `ready` | `continue` does known work only: nothing that was sent before is sent again, except a request the provider refused, and an unknown model request in a session that chose `resend_unknown`. `why` says which applies. |
| `blocked` | A person must decide; `why` says what: a request that may have been billed, the step limit, a stop that needs a rewind, a task waiting on its own session, or a crash loop. |
| `running` | Only in `status` and the HTTP session object: the session's owner is running it now. |

After 5 owners stop without closing at the same step (`CRASH_LOOP`), a waiting
session is `blocked`; hosts stop resuming it by themselves, and a person's `continue`
still runs it.

Each item is `{kind, id?, effect?, name?, outcome, next, why}`; `why` is a sentence.

| `kind` | `outcome` values | `next` | Extra fields |
| --- | --- | --- | --- |
| `model` | `not_sent`, `recorded`, `refused`, `unknown` | `continue`, or `retry` for an unknown request without `resend_unknown` (or with nothing to rewind to) | `retry_after` |
| `tool` | `not_run`, `recorded`, `interrupted` | `continue` | `effect`, `name` |
| `app_tool` | `unanswered` | `answer` | `id` is the call id; `effect`, `name` |
| `task` | `unanswered`, `running`, `recorded`, `blocked` | `continue` or `settle` | `task` (its directory), `unknown`, `queued` |
| `job` | `known`, `unknown`, `lost` | `none` | A background job is never restarted automatically. |
| `prompt` | `known` | `prompt` | A prompt was admitted but not committed; resubmit it. |
| `steer`, `transition` | `known` | `continue` | An admitted steering message or local transition. |
| `queued` | `admitted` | `continue` | `count`: prompts or messages admitted and never started. |
| `stop` | a stop code | `continue` (step limit), `retry` (a turn its replies halted: cut off unfinished four times in a row, or stopped by the provider's content filter) or `rewind` | |
| `truncated` | `blocked` | `inspect` | More than 256 admitted inputs. |

An item whose `next` is not `none` and whose `outcome` is `unknown` (or that has
`unknown: true`) means `continue` may resend an unknown request; clients that resume
by themselves wait for a person in that case.

### Usage form

`usage_json` in [`api.rs`](../spindle/store/src/api.rs). A tally is `{calls, input,
output, cache_read, cache_create, usd, priced, subscription, unpriced, refused,
unknown}`: billed `calls` with their token buckets and the cost of those priced;
`priced`, `subscription` and `unpriced` split the calls by billing; `refused`
(not billed) and `unknown` (sent with an unknown outcome, may have been billed) count
requests beside them.

| Field | Meaning |
| --- | --- |
| tally fields | Session totals (tasks included). |
| `parent`, `nested`, `compaction`, `tasks` | Tallies by what made the call: the turn's own requests, scripts' nested calls, compaction summaries, and the session's tasks. |
| `turns` | Per turn, in start order (including turns a rewind left behind): a tally plus `turn`, `revision`, `prompt`, `abandoned`, `parent`, `nested`, `compaction`. |
| `models` | Per model: a tally plus `provider`, `model`. |

The HTTP session object's `usage` is the totals tally alone. Embedded `usage`
returns its own totals plus `turns` and `models`, without the native report's child
task aggregation.

### Messages

`message_json` in [`protocol.rs`](../spindle/store/src/protocol.rs): `{role,
content}` with content blocks:

| Block `type` | Fields |
| --- | --- |
| `text` | `text`; steering also has `steer` (the user's words without model guidance); a task report has `report: {task, state}` (`task` its short name, `state` `finished`, `failed` or `stopped`). |
| `thinking` | `text` (signatures are left out). |
| `redacted_thinking` | none. |
| `reasoning` | `text` when the provider's reasoning item carries a summary to read; the rest of the item is opaque and left out. |
| `tool_use` | `id`, `name`, `input`. |
| `tool_result` | `tool_use_id`, `content`, `is_error`, `exit_code`, `duration_ms`; on a successful `show` result also `display` (its cards). `exit_code` is set for a native command run (`bash` or `run_code`) recorded by a build since 0.1.10, and `duration_ms` for one that ran 10 s or more; both are null for other tools, older results, a run a signal ended (no exit code) and a shorter run's time. A failed run's `content` ends with `[exit status N]` too ([tools.md](tools.md#results-the-turns-output-budget-and-read_output)). |
| `image` | `path`, `media_type`, `width`, `height`, `sha256`. |
| `image_artifact` | `digest`, `size`, `width`, `height`. |
| `partial` | `text`. |

Opaque blocks keep their place, so block positions match the stored transcript.
A user message's `text` is as it was sent: the line a prompt's stored text ends with
when pictures came with it ([Pictures with a prompt](#pictures-with-a-prompt)) is left
out. Pictures themselves are not in `history`.

### Workspace listing

`files_on` in [`reads.rs`](../spindle/store/src/reads.rs): `{head, revision, files:
[{path, size, digest, executable}], links: [{path, target}], directories: [PATH]}`.
Revision 0 has none.

### Rewind target

`{revision, kind}` plus, over stdio, `last` (the last message text or tool call,
flattened for display). `kind` is `settled` (a completed turn with no pending
effects) or `before_model` (an idle mid-turn point whose next action is a model
request; the re-run request is a fresh effect). Over HTTP, targets are listed newest
first among the newest steps. A rewind re-checks its target in full.

### Provider entry

`providers_json` in [`api.rs`](../spindle/store/src/api.rs): `{id, ready, contract,
model, error}`: a ready provider has its request `contract` and default `model`; one
that cannot be used has `ready: false` and `error`.

### File params

`files_param` in [`protocol.rs`](../spindle/store/src/protocol.rs), for `create` and
`prompt`: `[{path, text | base64, executable?}]`. `path` is a relative workspace path
without empty, `.` or `..` parts; exactly one of `text` and `base64` (standard,
padded) is given; `executable` defaults to false.

## HTTP API

The `/v1` routes of `spindle serve` are a thin layer over the host's own handlers
([`serve/v1.rs`](../spindle/store/src/serve/v1.rs)). They differ from stdio in three
ways: state-changing work is submitted as [commands](#commands-and-receipts) with
client-chosen request ids and durable receipts; events come from a per-session
[event stream](#event-stream); and sessions are named by id. The host's `/api/...`
routes (cookie-only, with their own error envelope) are not part of this contract.

The host accepts `GET` and `POST`. Request bodies are JSON (an upload's body and a
thread's bundle are raw bytes). Successful responses are JSON except `file` (raw
bytes), `archive` (tar), `export` (a session bundle) and `events` (SSE). Errors use the
[v1 envelope](#http-errors).

`RemoteClient` in [`clients/js/remote.mjs`](../spindle/clients/js/remote.mjs) is a
fetch-only JavaScript client of these routes; see [clients.md](clients.md).

### Discovery

`GET /v1` returns `{api: "spindle", api_version, features, version, build, schema,
engine, auth, now, limits}`. `auth` is `bearer` or `cookie`, as this request
authenticated; `version` is the release's; `now` is the host's clock, in milliseconds
since 1970 (what a command's `issued_at` is told by).

| `limits` field | Value |
| --- | --- |
| `body_bytes` | 65536: most request bodies. |
| `app_body_bytes` | 8 MiB: `POST /v1/commands`, `app_tool_result` and `state` bodies. |
| `prompt_bytes` | 16384: `text` of `new` and `say`. |
| `steer_bytes` | 16384. |
| `queued_steers` | 32. |
| `request_ids_kept_ms` | A week: how long a request ID is held, so that a retry answers with its receipt. |
| `upload_bytes` | 8 MiB per upload. |
| `uploads_per_day` | 64 MiB of uploads a session keeps waiting to be attached (and the same for the host's own uploads for `new`). |
| `attachments` | 32 per message. |
| `sessions` | 64 sessions per host. |
| `running` | 4 sessions running at once. |
| `receipts` | 8192 receipts kept. |
| `receipt_days` | 7. |
| `events_retained` | 1024 events in a session's stream window. |
| `event_bytes` | 524288 bytes in that window. |
| `thread_bytes` | 2 GiB (2147483648): a thread's bundle sent to `POST /v1/threads`. |

`POST /v1/run` takes bodies up to 64 MiB plus 64 KiB. Limits not reported in
`limits`: 48 connections at once; the request head (at most 16 KiB) must arrive
within 10 seconds overall. After authorization, the body has its own 10-second
deadline, or 2 minutes for an upload or `/v1/run`. Each individual read and write
has at most 10 seconds. A thread's bundle has 2 minutes plus one second per MiB of its
`Content-Length`, and each read of it may wait up to 30 seconds. See
[`serve/http.rs`](../spindle/store/src/serve/http.rs).

### Routes

Auth: **T** means a bearer token or a paired cookie; for `POST` with a cookie, the
`Origin` and `X-Spindle: 1` headers are also required. Runner and browser tokens reach
only some routes (see [HTTP authentication](#http-authentication)). Most known routes
called with the other method answer `405 method_not_allowed`; the `usage`, `runner`, `run`,
`recovery` and `tasks` routes answer `404 not_found` instead, as does an unknown
route.

| Method | Path | Auth | Answers | Corresponds to |
| --- | --- | --- | --- | --- |
| `GET` | `/v1` | T | Discovery. | `info` |
| `GET` | `/v1/sessions` | T | `{sessions: [{id, name, status}]}`, newest first; `status` is `{state, at}`: `state` is a code (`running`, `stopping`, `empty`, `done`, `stopped`, `reply_saved`, `needs_attention`, `missing`, `unreadable` or `moved`), `at` ms since the Unix epoch (absent for `missing`). A browser token sees only the sessions it brought. | `list` |
| `GET` | `/v1/providers` | T | `{providers: [provider entry]}`. | `providers` |
| `GET` | `/v1/models` | T | `{providers: [{id, name, signed_in, subscription, models, default_model}]}`: each model `{id, label, efforts, default_effort, image, context, price}`. | none |
| `GET` | `/v1/usage?tz=MINUTES` | T | Spend across the host's sessions; `tz` (minutes east of UTC, up to 1080 either way) sets what "today" counts. | none |
| `POST` | `/v1/commands` | T | Admits a command: `202` and its receipt, or `200` and the existing receipt. | turn and admin methods |
| `GET` | `/v1/receipts/:request_id` | T | The receipt, or `404` if not admitted or expired. | none |
| `GET` | `/v1/sessions/:id` | T | The [session object](#session-object). | `status` |
| `GET` | `/v1/sessions/:id/events` | T | [SSE stream](#event-stream). | stdio `event` notifications |
| `GET` | `/v1/sessions/:id/messages?revision=` | T | `{head, revision, messages, total, app_details}`. | `history` (no `from`) |
| `GET` | `/v1/sessions/:id/transcript` | T | `{text}`: the whole conversation as Markdown, what its compactions folded away included (feature `transcript`). | `transcript` |
| `GET` | `/v1/sessions/:id/files?revision=` | T | [Workspace listing](#workspace-listing). | `files` |
| `GET` | `/v1/sessions/:id/file?path=&revision=` | T | The file's bytes, `application/octet-stream`. | `read` |
| `GET` | `/v1/sessions/:id/archive?revision=` | T | A tar of `workspace/...` and `state.json` at the revision (the head by default). | `export` |
| `GET` | `/v1/sessions/:id/targets` | T | `{targets: [{revision, kind}]}`; empty while a command runs. | `targets` |
| `GET` | `/v1/sessions/:id/state?revision=` | T | `{head, revision, state}`. | `state` |
| `POST` | `/v1/sessions/:id/state` | T | Body `{patch}`: queues a change for the running turn, `202 {queued}`. `409 not_running` when no turn runs (send a `state` command), `429 rate_limited` with 32 waiting. | `state_set` while running |
| `GET` | `/v1/sessions/:id/usage` | T | [Usage form](#usage-form). | `usage` |
| `GET` | `/v1/sessions/:id/recovery` | T | [Recovery report](#recovery-report). | `recover` |
| `GET` | `/v1/sessions/:id/tasks` | T | `{tasks: [{task, status}]}` (no host paths). | `tasks` |
| `GET` | `/v1/sessions/:id/tasks/:task/messages?revision=` | T | A task's messages; `:task` is the 20-hex-digit task directory name. | `history` on the task |
| `POST` | `/v1/sessions/:id/tasks/:task/wait` | T | JSON body `{timeout_s}` (0 to 86400, default 600; send `{}` for the default): `{task, state, answer, pending}` with `task` as given. | `task_wait` |
| `POST` | `/v1/sessions/:id/tasks/:task/stop` | T | `{task, stopping}`. | `task_stop` |
| `POST` | `/v1/sessions/:id/steer` | T | Body `{text, now}`: `202 {queued}`. `409 not_running`, `409 nothing_waiting` (`now` alone), `429 rate_limited`. | `steer` |
| `POST` | `/v1/sessions/:id/app_tool_result` | T | Body: `call` plus an [answer](#app-tool-answer): `200 {accepted: true}`; `409 conflict` when the call is not waiting. | `app_tool_result` |
| `POST` | `/v1/sessions/:id/upload` | T | Raw body (1 byte to 8 MiB): `{digest, size}`, for a later `say`'s `attachments` or `pictures`. Uploads older than a day are cleared. | none |
| `POST` | `/v1/uploads` | T | Raw body (1 byte to 8 MiB): `{digest, size}`, for a `new` command's `attachments`. These are the host's own uploads (`HOST/uploads`), not a thread's: kept a day, 64 MiB a day (feature `new_attachments`). | none |
| `POST` | `/v1/sessions/:id/export` | T | Body `{keep?}` (or empty): the thread's session bundle, `application/octet-stream`. Without `keep` the thread moves back to its client. See [Bringing threads to the host](#bringing-threads-to-the-host). | `export_session` |
| `POST` | `/v1/threads` | T | Raw session bundle with an `Idempotency-Key` header: `201 {session, fit, replayed: false}`, a new session of this host's. See [Bringing threads to the host](#bringing-threads-to-the-host). | `import_session` |
| `POST` | `/v1/connect/token` | none | Body `{code, verifier}`: `{token, client}`, a browser token. See [One-click connect](#one-click-connect). | none |
| `POST` | `/v1/sessions/:id/preview` | T | Body `{revision, network?, scripts?, contained?}`: `network` is `none` or `github`; `scripts` is false, true or one page's workspace path; `contained` is boolean. Result `{token, url, revision, expires_in, network, scripts, contained}`. Scripts default off unless `network: "github"`; `preview_scripts` and `preview_contained` advertise the new fields. See [Static-site previews](#static-site-previews). | none |
| `GET` | `/v1/runner` | T | `{helper, isolated, implementation}`: this host's sandbox for remote runs; `503 unavailable` without one. | none |
| `POST` | `/v1/run` | T | Runs one command for an embedded session over a workspace sent with it: body `{command, timeout_s, network, files: [{path, base64, executable}], links, directories, run?}`, result `{output, success, writes, deletes, links, directories, failure, helper}`. See [embedded.md](embedded.md). | none |
| `GET` | `/v1/run/ID` | T | `{run, state}` for the starting token only; feature `run_stop`. | none |
| `POST` | `/v1/run/ID/stop` | T | Stops that token's named run; `{run, state}`. | none |

Feature `run_stop` lets a client name a run with `run`: 1 to 128 letters, digits,
`-`, `_` or `.`. Reusing a retained name under the same token is `409 conflict`.
`GET /v1/run/ID` returns `{run, state}`: `running`, `stopping`, `stopped` or
`finished`; `POST /v1/run/ID/stop` requests its stop and returns the same form.
Only the starting token can see or stop it (another token gets `404`). Up to 256
named runs may be active (`503 busy` beyond); the newest 1024 ended runs are kept
for 10 minutes. At most 1024 early stops are retained. A stop that overtakes the
run's upload returns `404`, but is kept for a minute when that table has room:
a run with that id and token starts stopped within that interval.
Stopping does not undo effects already performed; the original run request still
answers, with `success: false` if stopped. See
[`serve/v1.rs`](../spindle/store/src/serve/v1.rs).

### Static-site previews

`GET /api/preview/TOKEN/PATH` serves one revision as a static site. Grants last
30 minutes, are read-only, live only in host memory, and are revoked on restart or
thread deletion; at most 32 are outstanding. For ordinary grants (`network: "none"`),
`scripts: false` (also omission) serves pages without scripts or the storage shim,
with `sandbox` and `script-src 'none'`. A path permits scripts on that page only;
true permits every page. A GitHub grant also permits scripts (on its named page,
or all pages when no page is named, even with `scripts: false`), plus GitHub API
connections and avatar images.

Every preview response carries `Connection-Allowlist` naming only its token's
prefix, plus those two GitHub origins for a GitHub grant; without a live token the
list is empty. Browsers that enforce it prevent other connections from the page,
its frames and workers, including WebRTC and navigation-related connections that
CSP cannot prevent. `GET /api/preview/check`, without a token, posts
`{spindleContained: true}` to its parent when that protection is available and
false otherwise. `contained: true` adds a guard to each HTML page: it runs only
where that check succeeds, and other file types do not run scripts under that
grant. This is feature `preview_contained`.

`Connection-Allowlist` is enforced in Chrome 152 and later; the runtime check,
not the version number, decides whether scripts may run automatically. Older or
other browsers can still show static pages.

All HTML previews lose meta refreshes, resource hints (`preconnect`,
`dns-prefetch`, `prefetch`, `prerender`, `preload`, `modulepreload`, `next`) and their own
DNS-prefetch switches, however they are written: a page's tags and attributes are read
as a browser reads them, and text a browser does not read as markup is written so that
nothing does (a `<` in it comes escaped, and an `<xmp>` as a `<pre>` that shows the
same). A page without scripts also loses a document written in a frame's `srcdoc` (the
frame's `src`, a file of the workspace, stays). Responses carry
`X-DNS-Prefetch-Control: off`.

A file of type `image/svg+xml` or `application/xml` is never sent as a document: a
browser reads a hint written in one in HTML's namespace, and nothing cleans it. Where
the request is a navigation (`Sec-Fetch-Dest` of `document`, `iframe`, `frame`, `embed`
or `object`; without that header, an `Accept` that names `text/html`), an SVG answers as
`text/html`, a page that shows it as an image, and any other XML as `text/plain`. Any
other request (a page's `<img>`, a stylesheet's `url()`, a script's fetch) gets the file
under its own type. A scripted
page has `sandbox allow-scripts allow-forms allow-modals`, never
`allow-same-origin`; forms submit nowhere. CSP allows only the token prefix by
default, but is not a guarantee against all outgoing connections in a browser
without containment. The phone viewer's **Run scripts** choice is per device and
page version; see [host.md](host.md#previews) and
[`serve/preview.rs`](../spindle/store/src/serve/preview.rs).

### Session object

`GET /v1/sessions/:id` and the event stream's `snapshot`: the [head
state](#head-state) plus:

| Field | Meaning |
| --- | --- |
| `id`, `name` | The session. |
| `busy` | A command's worker runs (then `wake` is `{work: "running"}`). |
| `running_request` | The `request_id` of the command whose worker runs now, or null. A `stop` can name it as `target_request` (feature `targeted_stop`). |
| `stopping` | A stop was requested for the running command. |
| `since` | When the running command was admitted (ms since the Unix epoch), or null. |
| `settings` | The [settings form](#settings-form). |
| `usage` | The totals tally. |
| `pending_settings` | Settings changes waiting for the turn to end, or null. |
| `app_tool` | The first app tool call waiting for an answer (its `app_tool` event), or null. |
| `app_tools` | Every waiting call. |
| `self_edit` | Self-edit state of a thread holding Spindle's source (see [host.md](host.md)), or null. |
| `moved` | True once the thread moved back to its client (feature `threads`; see [Bringing threads to the host](#bringing-threads-to-the-host)). |
| `bundle_bytes` | About how many bytes the thread's bundle would hold if it were exported now: its stores, their write-ahead logs and sidecars as they are on disk, its tasks' included, plus room for the bundle's framing. Read from file sizes alone, opening no store; over rather than under, usually by no more than each log's kept size (16 MiB). A client reads it before a move that would seal the thread here for a bundle it could not take (see [Take a thread back](#take-a-thread-back)). |

Before a new session's store exists, `phase` is `starting` (while its command runs)
or `missing`.

### Commands and receipts

`POST /v1/commands` takes `{request_id, kind, ...fields}`. `request_id` is chosen by
the client: 1 to 80 letters, digits, `-` or `_`. The command's identity is a digest
of the body with keys sorted, so key order does not matter.

- A new `request_id` is checked and admitted: `202` with its receipt.
- The same `request_id` with the same body returns its receipt (`200`), whatever the
  session did since. This makes a retry after a lost response safe.
- The same `request_id` with a different body is refused: `409 request_id_reused`.
- An ID the host does not hold, of a command that says it was first made (`issued_at`,
  milliseconds since 1970, optional on every command) longer ago than IDs are held
  (`limits.request_ids_kept_ms`, a week), is refused: `409 request_id_retired`. It may
  be one that ran and was forgotten since, and an ID alone cannot tell an old retry from
  a new request: nothing runs. Look at the thread, and send anew what is still wanted. A
  client that keeps a command to send later says when it first made it, by the host's
  clock (`now` of `GET /v1`, read as the command is made): a client's own clock may be
  days off (feature `request_retirement`; a host without it refuses the field).
- A refusal below `500` means nothing was admitted. A `500` from this route means
  the outcome is unknown (usually code `outcome_unknown`, which is also the answer when
  the command was admitted but its receipt could not be read back): send the same
  `request_id` again to learn it.

A receipt is `{request_id, session, kind, state, error, admitted_at}`. `state` is
`running`, `completed`, `failed` or `interrupted` (the host restarted while it ran;
it is never re-dispatched). `admitted_at` is ms since the Unix epoch. Receipts are
kept 7 days, up to 8192.

A `202` or `200` says that the command was admitted, not that it succeeded: clients
check the receipt's `state`. `rename`, `delete` and a `settings` change are carried out
at admission, so their receipt is already `completed` or `failed` (with `error`) in a
`202` answer; `stop` is `completed` once the stop is requested; the other kinds end
later, with a `command_done` event.

For kinds that act on the head (`say`, `continue`, `retry`, `rewind`, `settings`,
`state`, `task_start`), `expected_head` is checked before admission; a stale one is
refused with `409 head_moved` and the current `head`. Without it, the head read at
admission is used.

| `kind` | Fields besides `request_id` and `kind` | Effect |
| --- | --- | --- |
| `new` | `text` (required), `provider` (required), `attachments`, `name`, `model`, `network`, `toolchain`, `effort`, `compaction`, `compact_tokens`, `max_usd`, `max_steps`, `show_thinking`, `tools`, `builtin_tools`, `instructions`, `resend_unknown`, `tasks`, `state` | Creates a session (isolation `required`) and runs `text` as its first prompt. `attachments` (feature `new_attachments`) is `[{path, digest}]` of `POST /v1/uploads` uploads, at most 32: the workspace the thread starts with, listed for the model at the end of its first prompt; a self-edit thread takes none. `name` defaults to the first non-blank line of `text` (60 characters). The receipt's `session` is the new id. |
| `say` | `session`, `text`, `attachments`, `pictures`, `state`, `expected_head` | A prompt. `attachments` is `[{path, digest}]` of earlier uploads. `pictures` (since 0.1.13, feature `pictures`) is a list of at most 32 upload digests: what was attached, as a model is shown it ([Pictures with a prompt](#pictures-with-a-prompt)); an upload that is gone or changed refuses the command before it is admitted. On a turn stopped part way, a message that goes on with it, as stdio `prompt` does: with `attachments` it fails (see [After a stop](#after-a-stop)). |
| `continue` | `session`, `until`, `expected_head` | As stdio `continue`; `until` may only be `"unknown"`. |
| `retry` | `session`, `expected_head` | As stdio `retry`. |
| `rewind` | `session`, `revision`, `expected_head` | As stdio `rewind`. |
| `compact` | `session`, `expected_head` | As stdio `compact_history`: the thread's history compacted now, between turns (feature `compact_history`). |
| `stop` | `session`, `target_request` | Stops the running command and the session's tasks. `409 not_running` when none runs. With `target_request` (feature `targeted_stop`), only that command. |
| `state` | `session`, `patch`, `expected_head` | A state change as a step of its own, between turns. |
| `settings` | `session`, `provider`, `model`, `network`, `toolchain`, `effort`, `compaction`, `compact_tokens`, `max_usd`, `max_steps`, `show_thinking`, `tools`, `builtin_tools`, `instructions`, `resend_unknown`, `tasks`, `expected_head` | Changes settings; queued while a turn runs (app settings are refused then). |
| `task_start` | `session`, `task`, `prompt`, `settings`, `model`, `effort`, `files`, `report`, `expected_head` | As stdio `task_start`; the result arrives as a `task_started` event. |
| `rename` | `session`, `name` | Renames the session (control characters removed, cut to 80 characters, not blank). |
| `delete` | `session` | Deletes the session; its event streams end with `deleted`. |

`state` (a merge patch of at most 1 MiB) goes only with `new` and `say`;
`attachments` only with `say` and `new`. Turn-like kinds run in a worker after admission and
report through the event stream (`command_done`) and their receipt. At most 4
sessions run at once (`409 busy` beyond that); a session already running refuses
another command with `409 busy`, except `stop` and a `settings` change, which is
queued.

**Targeted stop** (feature `targeted_stop`). `target_request` names the command to
stop, by its `request_id` (the session object's `running_request`). The host checks it
under the same locks that admit the stop: when that command is not running, is
already stopping, or another command runs in its place, the stop is refused with
`409 not_running` and stops nothing, so a stop that arrives late never stops a newer
turn. A `target_request` that is not a valid `request_id` is `400 bad_request`. Like
any command, a stop sent again with the same `request_id` and body returns its first
receipt and does nothing more. A host without the feature refuses `target_request` as
a field that does not apply (`400 bad_request`).

On a thread that [moved back to its client](#bringing-threads-to-the-host), `say`,
`continue`, `retry`, `rewind`, `settings`, `state` and `task_start` are refused with
`409 moved`; `rename` and `delete` still work. A browser token's command for a session
it did not bring is `404 not_found`, and its `new` is `403 forbidden`.

### Event stream

`GET /v1/sessions/:id/events` is a Server-Sent Events stream of the session's events.

| Frame | Meaning |
| --- | --- |
| `id: BOOT:SEQ` `event: snapshot` `data: {...}` | The [session object](#session-object), labelled with the stream position read before it was built. Sent when a stream starts without a usable cursor. |
| `id: BOOT:SEQ` `event: event` `data: {...}` | One [event](#events). |
| `event: deleted` `data: {}` | The session was deleted (or its create failed); the stream ends after the events still due. |
| `event: failure` `data: {error, code}` | The snapshot could not be built; the stream ends. |
| `: heartbeat` | A comment every 10 seconds. |

Events are numbered from 1 in each host process (`BOOT` names the process). A client
that reconnects with `Last-Event-ID: BOOT:SEQ` (or `?after=BOOT:SEQ`) resumes right
after that event while the window (1024 events, 512 KiB) still holds the next one.
A cursor from another host process, or one that fell out of the window, starts over
with a snapshot. The host ends each stream after 5 minutes; clients reconnect with
their last id.

### Bringing threads to the host

Feature `threads`. A client that keeps sessions of its own can hand one to the host as
a session bundle (the format of `export_session` and `import_session`; see
[store.md](store.md#session-bundles)). The host runs it as one of its own sessions, in
its sandbox and with its own provider credentials; the client drives it through the
routes above, and one export hands it back. The thread keeps its identity both ways.
Spindle for Browser does this with a browser token (see
[chrome.md](chrome.md#running-a-thread-on-your-spindle-host)). Source:
[`serve/threads.rs`](../spindle/store/src/serve/threads.rs).

#### Bring a thread in

`POST /v1/threads`, with the bundle's bytes as the body.

- The body is the bundle's bytes (`application/octet-stream`), sent with its
  `Content-Length` (the host takes no chunked body and no `Expect: 100-continue`). An
  empty body is `400 bad_request`; one over `limits.thread_bytes` (2 GiB) is
  `413 too_large`, refused before any of it is read. The host streams the body to a
  private file; it is never held in memory.
- The `Idempotency-Key` header is required: 16 to 128 of `A-Z`, `a-z`, `0-9`, `-` and
  `_`, chosen by the client for each thread and move (for example from the thread's
  identity and head). Keys are kept per credential; a browser token's per its name.
- Query, optional, nothing else: `name` (control characters removed, cut to 80
  characters, not blank; default `Imported thread`), and `provider` with `model` (both
  or neither) to run the thread on that model of this host's instead of its own. A
  provider or model this host does not know is `400 bad_request`.
- The host checks the whole bundle before any of it becomes a session. It unpacks the
  upload from its file into a private staging directory (made new, owner-only), copying
  each file through a 1 MiB buffer and checking it against its digest, then checks every
  store where it lies, through a bounded page cache: it holds no store, and at most one
  sidecar (4 MiB), in memory. A bundle it cannot read (damaged, cut short, of a schema
  this build does not read, with a path a session does not hold, a store whose settings
  are over 4 MiB, or without settings) is `400 bad_bundle`, with the reason, and leaves
  nothing staged. A store the host cannot check for reasons of its own (it cannot open or
  read the file, the disk or memory runs out) is `500 internal`, not `bad_bundle`.
- One import at a time unpacks and checks; others wait their turn, their uploads on the
  host's disk meanwhile (uploads themselves run side by side). The credential check that
  follows (see `409 no_credentials`; it may refresh a sign-in over the network or run a
  key command) holds no other import back, the staged copy waiting on the disk. Then,
  again one at a time, the host puts the staged session in place and opens it: a new
  session with a new `id`, owned by the credential that brought it.
- `201 {session, fit, replayed: false}`. `session` is the
  [session object](#session-object); its `head` is the bundle's. `fit` is
  `{changes, notes}`: `changes` maps each setting the host changed to its new value,
  and `notes` lists `{setting, from, to, why}` for each of them, and for a `max_usd`,
  which carries over. The fit applies to the thread and to each of its tasks:
  `isolation` becomes `required` (every command runs in the host's sandbox),
  `builtin_tools` `files` becomes `all`, `runner` becomes `none`, `sources` becomes
  `[]` (the host mounts its directories only for threads it made) and `self_edit`
  becomes false. On the thread only, `provider` and `model` change as the query asks,
  and an `effort` the model does not take becomes `default`.
- A committed key is checked against the upload's SHA-256 before unpacking; replay
  does not reopen or revalidate all the uploaded stores. The same key with the same bytes: `200 {session, fit,
  replayed: true}`, the same session as it is now and the same `fit`; nothing is
  imported again. The same key with other bytes: `409 conflict`. A key whose import is
  still running: `409 busy`; send it again when that ends.
- `409 no_credentials`: this host cannot send to the thread's provider and model (after
  the query's choice), and nothing was imported. `GET /v1/models` lists the host's
  models and whether each provider is `signed_in`; send `provider` and `model` to pick
  one.
- `409 conflict` (`session limit reached`) when the host already holds
  `limits.sessions` sessions, checked before the upload and again before the session
  is registered; also `409 conflict` while an upgrade or restart is in progress.
- A refusal that comes before the body is read (`401`, `403`, `400` for the key or the
  query, `413`, `409`) is sent at once; the host then reads and discards what the client
  still sends for up to 2 seconds before it closes the connection. A client still
  sending a large body may see the connection reset instead of the answer: check
  `limits.thread_bytes` and the session count first, and after a reset send the same
  request again (it is idempotent).
- A client that disconnects during the upload leaves nothing behind: no session, no
  record, no file.

Import/restart tests exercise the staged filesystem and registry protocol, retaining
one registered thread or a retryable pending import. This is not physical power-loss
certification across every filesystem and registry boundary. The upload is synced before anything else, and the key
is recorded as pending. The session is staged in a private directory, synced, and
renamed into place, and only then registered: its registry row, its owner and the key's
record commit in one transaction, and the session is live from that moment. A host that
stopped before that commit finds the pending record when it opens again and removes the
half-made session. So after any stop, the same request gets one consistent answer: the
session, if the commit happened, or a fresh import, if it did not.

#### Take a thread back

`POST /v1/sessions/:id/export`, with body `{keep?}` (an empty body is `{}`).

- Without `keep` (or with `keep: false`) the thread moves back to its client. With
  `keep: true` the host sends a copy and keeps the thread; continue only one of the
  copies.
- Before asking, a client that takes bundles only up to some size can read the thread's
  `bundle_bytes` ([session object](#session-object)) and leave a thread too large for it
  here: nothing is sealed until an export without `keep` is asked for. Spindle for
  Browser does so (since 0.1.7): it takes a bundle of up to 1 GB, as it takes a thread
  file it imports, and a larger thread stays on the host, its note saying why. A host
  that does not report `bundle_bytes` (an older one) is asked for the bundle as before.
- `200`, `application/octet-stream`: the bundle, with `Content-Length` its size,
  `X-Spindle-Head` its head and `X-Spindle-Identity` the thread's identity. Import it as
  any session bundle; the head and identity are the thread's.
- `409 busy` while a command or another export runs in the thread, or one of its
  background tasks runs. `409 moved` for `keep: true` on a thread that already moved.
  `409 conflict` during an upgrade or restart. A thread that already moved answers an
  export without `keep` with its sealed bundle even then, so `409 busy` and
  `409 conflict` come only before the thread is sealed.
- A move writes the bundle into the thread's directory, syncs it, reads it back and
  checks it, and only then seals the thread. From then on the thread is moved:
  `GET /v1/sessions` lists it with state `moved`, its session object has `moved: true`,
  and commands that would work on it are `409 moved` (see
  [Commands and receipts](#commands-and-receipts)). Every later export without `keep`,
  after a host restart too and while the thread is busy, sends the very same bytes until
  the thread is deleted, so a client whose answer was lost asks again. A host that stopped after writing the file
  but before sealing leaves the thread live, and the next export writes a new bundle.
- Once the client holds the thread durably, it deletes the host's copy with the
  `delete` command. That also removes the kept bundle, the owner and the key's record,
  so bringing the thread back later is a new import.

### One-click connect

Feature `connect`. An app gets a browser token for itself through a page of the host,
without any token passing through a URL (PKCE, RFC 7636, `S256` only). Source:
[`serve/connect.rs`](../spindle/store/src/serve/connect.rs).

1. The app makes a random `verifier` (43 to 128 of `A-Z`, `a-z`, `0-9`, `-`, `.`, `_`
   and `~`), its `challenge` (the unpadded base64url of the verifier's SHA-256, 43
   characters) and a `state` (1 to 128 of the same characters as the verifier). It
   opens `GET /connect?client=NAME&challenge=C&state=S`, values percent-encoded, as a
   page of its own (a tab, not a frame). NAME is the browser token's name, by the rules
   in [HTTP authentication](#http-authentication). A link that breaks these rules gets a
   `400` page.
2. The page needs a paired screen: a browser that is not paired is asked for the
   host's pairing key first, as the phone UI asks. The page then shows NAME and what
   the app may do (run commands in the host's sandbox, bring its threads to the host
   and run them there, read the host's providers and models), with Allow and Deny. The
   page sends the answer to the host (`POST /api/connect`, the page's own request), and
   the host answers with the address the tab goes to next:
   `/connect/done?code=CODE&state=S` when allowed, or
   `/connect/done?error=denied&state=S` when denied.
3. The app watches the tab for that address, checks that `state` is its own, and reads
   the code. The `GET /connect/done` page only says "Connected." or "Not connected."
   and shows nothing secret.
4. The app trades the code with `POST /v1/connect/token`, body `{code, verifier}`, no
   credential. `200 {token, client}`: a browser token named `client` (NAME), minted now,
   replacing NAME's earlier browser token. `400 bad_code`: an unknown, used or expired
   code, or the wrong verifier, which also uses the code up. `409 conflict`: NAME is
   the name of a token of another kind, or 16 named tokens already exist.
   `400 bad_request`: the body is not `{code, verifier}`.

A code is 256 random bits, kept by the host only as its hash and only in memory (a
host restart forgets it: connect again), good for one trade within 120 seconds, and
bound to the NAME and challenge it was issued for. At most 16 codes are outstanding;
another one retires the oldest. Ten failed trades or pairing guesses from one
source within a minute make that source's further attempts `429 rate_limited`
for the remaining window, without locking out other sources. The source is
Cloudflare's connecting address where present, otherwise local.

## Errors

### JSON-RPC errors

An error is `{"code": NUMBER, "message": TEXT, "data": {"code": NAME, ...}}`.
`data.code` is a stable name shared with the HTTP API; `message` is human-readable.

| `code` | `data.code` | When |
| --- | --- | --- |
| -32700 | `parse_error` | The line is not JSON (answered with id null). |
| -32600 | `invalid_request` | Not an object, a batch, a bad `id`, `jsonrpc` not `"2.0"`, `method` not a string, or a line over 64 MiB. |
| -32601 | `method_not_found` | No such method. |
| -32602 | `bad_request` | `params` not an object, an unknown or ill-typed parameter, an invalid value. |
| -32603 | `internal` | The call panicked; committed state is intact. |
| -32000 | `failed` | The operation failed (provider error, store error, refused by the session). |
| -32001 | `busy` | A turn runs, the session is closing, or a queue is full. |
| -32002 | `not_running` | Nothing runs to stop or steer, or the session is not open in this process. |
| -32003 | `head_moved` | `expected_head` is stale; `data.head` is the current head (turn methods). |
| -32004 | `not_found` | No session in `dir`, no such file, revision or task. |
| -32005 | `conflict` | A session is already there, an app tool call is not waiting, settings or state cannot be saved now. |
| -32006 | `stopped` | A turn-like operation failed because `stop` took effect. |
| -32007 | `budget` | The session's budget refused the next model request; nothing was sent, and `continue` sends it once the budget allows. |

Errors of turn-like methods also carry `data.head` and `data.unsent`.

### HTTP errors

Every `/v1` error is `{"error": MESSAGE, "code": NAME}` plus extra fields (`head`
with `head_moved`).

| Status | `code` | When |
| --- | --- | --- |
| 400 | `bad_request` | Malformed body, invalid field, field not applicable to the command kind, bad `revision` query. |
| 400 | `bad_bundle` | `POST /v1/threads`: the body is not a session bundle this host reads; the message says why. |
| 400 | `bad_code` | `POST /v1/connect/token`: an unknown, used or expired code, or the wrong verifier. |
| 401 | `unauthorized` | Missing, malformed, unknown or revoked credential; the pairing key. |
| 403 | `forbidden` | A cookie-authenticated `POST` without the same-origin headers; a runner or browser token outside its routes; a browser token's `new` command. |
| 404 | `not_found` | No such session, route, revision, file, task or receipt; for a browser token, a session it did not bring. |
| 405 | `method_not_allowed` | Wrong method for a known route (most of them; see [Routes](#routes)). |
| 409 | `busy` | The session runs a command, or 4 sessions already run; an export of the thread runs; an import under the same `Idempotency-Key` still runs. |
| 409 | `head_moved` | `expected_head` is stale; `head` is the current head. |
| 409 | `request_id_reused` | The request id was admitted with a different body. |
| 409 | `request_id_retired` | The command says it was first made longer ago than request IDs are held, and its ID is not held: it may have run already. |
| 409 | `not_running` | `stop`, `steer` or a state change with nothing running; a `stop` whose `target_request` is not the running command. |
| 409 | `nothing_waiting` | `steer` with `now` alone and no message waiting. |
| 409 | `moved` | The thread moved back to its client: it is only exported again, renamed or deleted. |
| 409 | `no_credentials` | `POST /v1/threads`: this host cannot send to the thread's provider and model. |
| 409 | `conflict` | Any other refusal (an app tool call not waiting, limits reached, an `Idempotency-Key` used for another bundle, ...). |
| 413 | `too_large` | `POST /v1/threads`: the bundle is over `limits.thread_bytes`. |
| 429 | `rate_limited` | 32 messages or state changes already waiting; 48 connections already open; 10 failed connect trades within the last minute. |
| 500 | `outcome_unknown` | From `POST /v1/commands`: the command may or may not have been admitted, or it was admitted but its receipt could not be read back; resend the same `request_id`. |
| 500 | `internal` | Any other server failure. |
| 503 | `unavailable` | The remote runner has no sandbox on this host. |
| 503 | `busy` | `POST /v1/run`: 256 named runs are already active. |

## Rust surface

The third transport is the `agent` module of `spindle-store` (feature `agent`), with
`spindle_store::API_VERSION` and the JSON-form helpers in `spindle_store::api`. The
stdio methods are thin wrappers over it:

| stdio method | Rust |
| --- | --- |
| `create`, `open` | `Session::create(dir, settings, files, observer)`, `Session::open(dir, observer)` |
| `prompt` | `Session::state_with_next_prompt` and `Session::pictures_with_next_prompt`, then `Session::prompt_with_files` |
| `continue` | `Session::resume`, `Session::resume_until_unknown` |
| `retry`, `rewind` | `Session::retry` (consumes the session), `Session::rewind` |
| `compact_history`, `transcript` | `Session::compact_history`, `api::transcript_of(dir, title, revision)` |
| `stop`, `steer` | `Session::interrupt_handle`, `Session::steering_handle`, `Session::hurry_handle` |
| `state_set` | `Session::set_state` between turns, `Session::state_handle` while one runs |
| `settings` | `Settings::resolve`, `Session::set_settings` |
| `status`, `targets` | `Session::status`, `Session::targets` |
| `task_start` | `Session::start_task` |
| `export`, `export_session`, `import_session` | `Session::export`, `Session::export_session`, `agent::import_session` |
| `history`, `files`, `read`, `state`, `usage`, `recover` | `api::messages_at`, `api::files_at`, `api::read_at`, `api::state_at`, `api::usage_json`, `api::recovery` |

`Session::accepts_prompt` says whether `prompt` would start a turn now, and
`Session::accepts_message` whether a prompt of text alone is taken now, which also goes
on with a turn stopped part way (see [After a stop](#after-a-stop)).

Events reach an `Observer` (`event(Event)`, called once per event, in order); the JSON
form of each is `Event::to_json`. App tool calls reach the `AppTools` returned by
`Observer::app_tools`, whose `call(&AppCall, interrupt)` returns an `AppAnswer`.
`api::stdio::serve` runs the stdio protocol over any reader and writer. See
[driver.md](driver.md) and [store.md](store.md) for the layers beneath.
