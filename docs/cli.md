# The `spindle` command line

`spindle` is the command-line front end of the Spindle store. It runs a durable coding
session in a directory, sends prompts to a model, runs the model's tool calls in a
sandbox over a versioned workspace, and records every step as a committed revision, so a
run that is killed resumes with `spindle continue` and earlier points can be restored
with `spindle rewind`. The same binary also serves the web UI host (`spindle serve`),
speaks JSON-RPC over stdio (`spindle api`), signs in to model providers through Dext's
credential store, and replaces itself safely (`spindle upgrade` / `spindle rollback`).
The ground truth for everything below is the parser in
[`cli.rs`](../spindle/store/src/cli.rs); terminal prompts for session packs live in
[`cli_ui.rs`](../spindle/store/src/cli_ui.rs), steering and stopping another process's
turn in [`cli_control.rs`](../spindle/store/src/cli_control.rs), patches in
[`cli_diff.rs`](../spindle/store/src/cli_diff.rs) and binary replacement in
[`upgrade.rs`](../spindle/store/src/upgrade.rs).

- [Synopsis](#synopsis)
- [Global options and environment](#global-options-and-environment)
- [Argument parsing, output and exit status](#argument-parsing-output-and-exit-status)
- [Command overview](#command-overview)
- [Installing](#installing): the release binary, `init`
- [Running a session](#running-a-session): `new`, `say`, `continue`, `retry`, `compact`
- [Reaching a running turn](#reaching-a-running-turn): `steer`, `stop`, Ctrl-C
- [Inspecting a session](#inspecting-a-session): `status`, `usage`, `log`, `targets`, `files`, `cat`, `diff`
- [Rewinding](#rewinding): `rewind`
- [Moving work out](#moving-work-out): `export`, `export-session`, `import-session`
- [Checking and repairing](#checking-and-repairing): `doctor`
- [Providers and sign-in](#providers-and-sign-in): `providers`, `login`, `logout`, `auth`
- [Web UI host and HTTP tokens](#web-ui-host-and-http-tokens): `serve`, `init --service`, `token`
- [JSON-RPC over stdio](#json-rpc-over-stdio): `api`
- [Code-mode inspection](#code-mode-inspection): `code-packs`, `code-receipts`
- [The binary itself](#the-binary-itself): `version`, `upgrade`, `rollback`
- [What a run prints](#what-a-run-prints)

## Synopsis

```text
spindle [--dir DIR] [--json] <command> [options] [arguments]
spindle help [COMMAND] | COMMAND --help | --help | -h
```

On Linux a release carries the binary ([Installing](#installing)); anywhere, it is built
from the `spindle/` workspace with the `cli` feature of the `spindle-store` crate
(`cargo build --release -p spindle-store --features cli --bin spindle`).
See [getting-started.md](getting-started.md) for a first session.

## Global options and environment

`--dir DIR`, `--json` and `--help` (or `-h`) are global: they may come before or after
the command, anywhere before a `--`. Without `--dir`, `DIR` is `$SPINDLE_DIR`, or
`./.spindle` when that is unset. `--json` is described under
[output and exit status](#argument-parsing-output-and-exit-status).

| Command group | What `DIR` is |
| --- | --- |
| Session commands (`new`, `say`, `status`, `rewind`, `doctor`, ...) | One session directory. It holds the session's SQLite store under `DIR/store/` and its settings beside it; see [store.md](store.md). |
| `serve`, `token` | The web UI host's directory, which holds many sessions; see [host.md](host.md#host-directory-layout). |
| `upgrade` | The default session to verify a candidate against, when no `--session` is given. |
| `import-session` | The destination; it must be absent or an empty directory. |

Environment variables the CLI reads:

| Variable | Read by | Effect |
| --- | --- | --- |
| `SPINDLE_DIR` | every command | Default for `--dir`. |
| `HOME`, `RUSTUP_HOME`, `CARGO_HOME` | `--toolchain`, `doctor` | Where the host Rust toolchain is looked for (defaults `~/.rustup` and `~/.cargo`). |
| `SPINDLE_CODE_POLICY` | code mode | Path of the code-mode policy file. When unset, `code-policy.json` in the parent of the binary's directory is used if it exists; when set, the file must exist. |
| `DEXT_SHELVES_DIR` | `code-packs` | Root searched for packs instead of `~/.dext/shelves`. |
| `DEXT_INPUT_USD_PER_MTOK`, `DEXT_OUTPUT_USD_PER_MTOK`, `DEXT_CACHE_READ_USD_PER_MTOK`, `DEXT_CACHE_CREATE_USD_PER_MTOK` | cost accounting | Price overrides (US dollars per million tokens) applied to the catalog price, as Dext applies them. Non-numeric or negative values are ignored. |
| `SPINDLE_SUPERVISED` | `serve` | `1` declares that an OS supervisor restarts the host; needed for restart, promotion and rollback from the browser ([host.md](host.md#operations)). |

Provider credentials are not environment variables of Spindle: they live in Dext's
credential store and are read for each fresh send, never saved in the session or
printed ([Providers and sign-in](#providers-and-sign-in)).

## Argument parsing, output and exit status

- After the command, options may appear in any order and anywhere among the
  arguments. Only words that begin with `--` are options (Spindle has no one-letter
  options, so `-5` or `-v` in a prompt are words). Every other word is positional. For
  `new` and `say` the positional words are joined with single spaces into the
  `PROMPT`, so quoting the prompt is optional. Prompt words that begin with `--` go
  after a `--`; everything after it is a word.
- A `PROMPT` (and `steer`'s `TEXT`) is the words given, `-` alone to read standard
  input, or `--prompt-file FILE`; giving both words and a file is refused.
- Each command takes only its own options ([`options_of`](../spindle/store/src/cli.rs)).
  Any other option is refused with exit status 2 and nothing is done, never ignored or
  sent as part of the prompt; the message says whether the option belongs to another
  command. A command that takes no arguments (`status`, `usage`, `providers`,
  `version`, ...) refuses any extra word the same way, and so do `api` and
  `code-receipts`.
- `help` and `--help` (or `-h`) print the usage text to standard output and exit 0.
  `spindle help COMMAND` and `spindle COMMAND --help` print just that command's
  synopsis and do nothing else.
- Any error is printed to standard error as `spindle: MESSAGE`.
- `doctor` exits 1 when any check fails (`some checks failed`).
- `login`, `logout` and `auth` take their own arguments (Dext's) and exit with the
  status of Dext's auth handler: 0 on success, 2 for an unknown `auth` subcommand.
- `serve` runs until it is stopped. Under a supervisor it exits with status 75 to be
  restarted ([host.md](host.md#operations)).

Exit status for every other command:

| Status | Meaning |
| --- | --- |
| 0 | Done. |
| 1 | Failed (the message says why and, for a turn, what goes on). |
| 2 | Bad arguments: an unknown or misplaced option, a missing or extra word, a missing command (the usage text is printed). |
| 130 | Stopped by the user: Ctrl-C, SIGTERM or `spindle stop` reached the running turn ([Reaching a running turn](#reaching-a-running-turn)). |

`--json` (on `new`, `say`, `continue`, `retry`, `rewind`, `steer`, `stop`, `status`,
`log`, `files`, `diff`, `usage`, `targets`, `providers` and `version`; refused with exit
status 2 elsewhere) prints one JSON object on standard output. For a turn command the
narration goes to standard error and the object says how the turn ended: `session`,
`head`, `phase`, `complete`, `stopped`, `rewound`, `answer` (the model's final reply,
when the turn completed), `cost` (`turn` and `thread`), `unsent` (messages the turn
ended without reading), `stopped_by_user`, `next` (the command that goes on: `say`,
`continue`, `retry`, `rewind`, or `wait` while another process holds the session)
with `why`, and `error` when the turn failed. A command that fails before any
turn runs prints `{"error", "exit"}` instead (and its message on standard error), so a
caller always gets one object.

Without `--json`, model text, tool calls and results go to standard output. Questions
asked by session packs go to standard error ([What a run prints](#what-a-run-prints)).

## Command overview

| Command | Purpose |
| --- | --- |
| `new` | Create a session in `DIR` and run its first prompt. |
| `say` | Send the next prompt, optionally changing settings. |
| `continue` | Resume an interrupted run. |
| `retry` | Re-run an interrupted model call from the point before it. |
| `compact` | Compact the history now, between turns. |
| `steer` | Give the turn another process runs a message. |
| `stop` | Stop the turn another process runs. |
| `status` | Where the session stands. |
| `usage` | Spend per turn and per model. |
| `log` | The conversation so far. |
| `targets` | Revisions that `rewind` accepts. |
| `rewind` | Go back to a target, restoring its workspace. |
| `files` | List the workspace at the head. |
| `cat` | Print one workspace file. |
| `diff` | What changed between revisions, as a patch `git apply` takes. |
| `export` | Write the head workspace and app state to a directory. |
| `export-session` | Move (or copy) the whole session into a bundle file. |
| `import-session` | Continue a bundled session in `DIR`. |
| `doctor` | Check a session and safely repair what can be repaired. |
| `init` | What a new install has and needs; with `--service`, a systemd user unit for `serve`. |
| `providers` | Providers in Dext's catalog and whether each can send. |
| `login`, `logout`, `auth` | Dext's sign-in commands. |
| `serve` | The web UI host on loopback. |
| `token` | Named bearer tokens for the host's `/v1` HTTP API. |
| `api` | JSON-RPC 2.0 over stdin/stdout. |
| `code-packs` | Offline pack discovery for code mode. |
| `code-receipts` | The nested effect journal of code mode. |
| `version` | This build's version, schema, engine and fingerprint. |
| `upgrade` | Build or take a candidate binary, verify it, install it. |
| `rollback` | Restore the binary that the last install replaced. |

How the session commands relate:

```mermaid
flowchart LR
    create["spindle new"] --> run(("run"))
    say["spindle say"] --> run
    run -->|"finished turn"| idle["idle at a settled revision"]
    run -->|"killed or interrupted"| stopped["stopped mid-turn"]
    stopped --> cont["spindle continue"]
    stopped --> retry["spindle retry"]
    cont --> run
    retry --> run
    idle --> say
    idle --> targets["spindle targets"]
    stopped --> targets
    targets --> rewind["spindle rewind REVISION"]
    rewind -->|"settled target"| idle
    rewind -->|"before a model request"| stopped
    run -->|"spindle stop or Ctrl-C"| stopped
    idle --> exp["spindle export-session"]
    exp --> imp["spindle --dir NEW import-session"]
    imp --> idle
```

## Installing

Each release carries the binary for Linux on x86-64 and arm64 (glibc 2.35 or later:
Ubuntu 22.04, Debian 12, Fedora 36 and newer), so no compiler is needed there:

```sh
curl -fsSL https://github.com/SiliconState/Spindle/releases/latest/download/install.sh | sh
spindle init
```

[`install.sh`](../spindle/install.sh) downloads the archive for the machine
(`spindle-linux-x86_64.tar.gz` or `spindle-linux-aarch64.tar.gz`) and its `.sha256`,
refuses one that does not match before unpacking it, runs the binary once (one that
does not start here is not installed), and moves it into `~/.local/bin` in one step. It
changes nothing else, and says so when that directory is not on your `PATH`.

| Variable | Meaning |
| --- | --- |
| `SPINDLE_VERSION` | Install that version (`0.1.15`) instead of the latest release. |
| `SPINDLE_BIN_DIR` | Where `spindle` goes; default `~/.local/bin`. |
| `SPINDLE_KEEP=1` | Keep the downloaded archive and its checksum beside the binary, for `gh attestation verify FILE -R SiliconState/Spindle`. |

To update, run it again: the binary is replaced in one step, so a running `spindle`
keeps the file it started from. On macOS and Windows, and on older Linux, build from
source ([getting-started.md](getting-started.md)); Spindle for Browser needs neither.

### `init`

```text
spindle [--dir DIR] init [--service [SERVE OPTIONS]] [--force]
```

Says what this machine has, with `ok`, `warn` or `FAIL` beside each, and what to run
next. It creates nothing.

- `sandbox`: whether commands run in a bubblewrap sandbox here, proven by a trivial
  run, and what to install where they cannot.
- `memory`: whether a run's memory is bounded (a delegated cgroup; see
  [tools.md](tools.md)).
- `providers`: which providers are ready, and how to add one.

`--service` also writes a systemd user unit, `~/.config/systemd/user/spindle.service`,
that runs `serve` for `DIR` with the `serve` options given after it (checked as `serve`
checks them). The unit names this binary and the host directory by their absolute paths,
starts `serve` again if it fails, and gives it a cgroup of its own (`Delegate=yes`), so
every run's memory and task count are bounded. `init` runs no `systemctl`: it prints the
commands that start the unit and keep it running while you are logged out, and where the
pairing key for the first screen is. A unit that exists is left as it is unless `--force`.

## Running a session

### `new`

```text
spindle [--dir DIR] new --provider ID [options] PROMPT
```

Creates a session in `DIR` and runs `PROMPT` as its first turn. `DIR` must not already
hold a session (`DIR/store` must not exist); use `say` or another `--dir` instead. The
provider and model are resolved, and the credentials checked, before anything is
created, so a provider that cannot send refuses the command with its reason.

| Option | Default | Meaning |
| --- | --- | --- |
| `--provider ID` | required | Provider from Dext's catalog (`spindle providers`). |
| `--model M` | provider default | Model to use. |
| `--import DIR` | none | Start the workspace from a host directory. `target` and `node_modules` directories, links, unsupported names and files over the per-file limit are skipped and counted; the import is refused past the workspace's file-count or total-size limit. |
| `--attach FILE[=PATH]` | none | Add a file to the workspace, at `PATH` or under its own file name. Repeatable. An existing file whose name contains `=` is attached under its own name. The executable bit is kept on Unix. An attachment replaces an imported file at the same path. |
| `--network` | off | Commands get internet access. What a networked command does outside the workspace cannot be rewound. |
| `--toolchain` | off | Commands get the host Rust toolchain read-only, with a build cache kept beside the session. |
| `--source DIR` | none | With `--toolchain`: mount a host directory read-only at `/NAME` beside the toolchain, where `NAME` is its directory name (for example path dependencies). Repeatable; two sources that would mount at the same name are refused, and so is `--source` for a thread without the toolchain. |
| `--isolation auto\|required\|off` | `auto` | `auto` runs commands in a bubblewrap sandbox where the host allows it and otherwise runs them directly on the host and says so; `required` refuses to run them unsandboxed; `off` never sandboxes (for hosts that isolate Spindle themselves). |
| `--effort LEVEL` | `default` | Reasoning effort: `default` (Spindle's per-provider default), `off`, `low`, `medium`, `high`, `xhigh`, `max`. The levels from `low` add 2K, 6K, 16K, 32K and 64K reasoning tokens on top of the answer cap; GLM on Z.ai's endpoint takes no token budget: it sends the effort and, at high and max, asks GLM-5.2 to 5.4 for their whole 131,072-token output. A level the model does not take is refused. |
| `--compaction model\|digest` | `model` | How older history is compacted: `model` asks the session's model for a summary (one extra request; the digest stands in if it fails); `digest` builds a deterministic digest with no extra request. |
| `--max-usd USD\|none` | `none` | Dollar budget for the thread. Accepts `5`, `0.50` or `$5`; `none`, `off` and `unlimited` clear it. A model request whose worst case would pass the budget is not sent; `continue` sends it once the budget is raised. |
| `--max-steps N\|none` | 1,000 | The model requests one turn makes before it pauses, to be continued ([driver.md](driver.md#turn-phases)); `none` for no pause. Nothing has failed at a pause: it is a check on a turn going in circles. |
| `--show-thinking` | off | Keep and show the model's thinking where a reply carries some: `log --full` prints it. Off, none is kept beyond what a provider must be sent back. |
| `--prompt-file FILE` | none | Read the prompt from a file instead of the command line (or give `-` as the prompt to read standard input). |

The session's first prompt ends with a list of the files its workspace starts with (each
with its size, at most 150 listed, a `.git/` folder counted rather than listed), so the
model starts from what is there; the terminal and `log` name that list rather than
print it. Settings are explained in [concepts.md](concepts.md) and
[driver.md](driver.md); the sandbox in [tools.md](tools.md).

### `say`

```text
spindle [--dir DIR] say [options] PROMPT
```

Sends the next prompt to the session in `DIR`. It accepts the same options as `new`
except `--import`, plus `--no-network`, `--no-toolchain` and `--no-show-thinking`. While another process runs
the session, `say` (like `targets` and `rewind`) refuses and says what can be done
meanwhile: read it, or `steer` and `stop` it. Settings change only
between turns: `say` works only when the last turn finished. If it stopped early,
rewind to a target first; if it is still in progress, run `continue`. The new settings
are saved before the prompt runs. One exception: a turn that a Stop cut off part way (the
web UI's, or the API's `stop`) takes a message with no setting changes and no
attachments, and goes on with it; the model reads that the step was stopped, then the
message. A command the Stop ended is recorded as stopped, with its output, and never runs
again.

- Without `--provider`, the saved settings are kept and only the options given change.
  `--model M` alone switches the model on the current provider.
- With `--provider`, the provider and model change (`--model`, or the provider's
  default) and every other setting carries over unless given, except a task model list
  (`tasks.models`), which names the old provider's models and is cleared (and said so).
- After a provider or model switch, an effort the new model does not take returns to
  `default` unless `--effort` is given, and the command says so.
- `--source` replaces the whole list of mounted sources and needs the toolchain on (saved,
  or `--toolchain`). Sources stay saved while the toolchain is off and mount again when
  it is back.
- Attachments are read before anything changes, so a missing file changes nothing.

### `continue`

```text
spindle [--dir DIR] continue [--max-usd USD|none] [--max-steps N|none] [--until unknown]
```

Resumes an interrupted run from its committed head. A step whose response was already
recorded is reused, not sent again. If the last turn finished, it says
`Nothing to continue`. `--max-usd` sets the budget first (this is how a request held
back by the budget is sent). `--until unknown` resumes but stops with an error at the
first pending step whose earlier attempt has an unknown outcome, instead of resolving it.

A turn paused at its step limit goes on with as many model requests again as the session
says by then, so `--max-steps` sets that first: `continue --max-steps none` goes on
without pausing again.

### `retry`

```text
spindle [--dir DIR] retry [--max-usd USD|none]
```

Re-runs an interrupted model request from the point before it; the new request may be
billed again. When the interrupted request was the session's very first one, there is
no earlier point: the old store is kept aside (its path is printed) and the same prompt
restarts in a fresh store over the same files. `status` and a refused `say` name
`retry`, not `continue`, when the model request in flight has an unknown outcome. A turn
whose replies were cut off unfinished four times in a row, or stopped by the provider's
content filter, has nothing for `continue` to go on from: `retry` asks again from before
the first of those replies. A provider whose address no request may go to (anything but
HTTPS, or HTTP to this computer) is refused before the request is reserved; with the
address corrected, `retry` prepares the request again.

### `compact`

```text
spindle [--dir DIR] compact
```

Compacts the history now, between turns, as a turn does by itself when the history
outgrows its room ([driver.md](driver.md)): long results of earlier tool calls are
cleared where that alone makes room, and otherwise the earlier messages are folded into
a summary the session's model writes (one request). The model goes on from what is left;
every message stays in the session, and `log --full` still reads them all. It is refused
while a turn is under way or stopped part way, and a session with too little to fold is
told so and left as it was.

## Reaching a running turn

```text
spindle [--dir DIR] steer [--now] TEXT
spindle [--dir DIR] stop
```

While one process runs a turn (`new`, `say`, `continue` or `retry`), another can reach
it through the session's private `inbox/` folder, which the running process reads every
100 ms ([`cli_control.rs`](../spindle/store/src/cli_control.rs)):

- `steer TEXT` gives the running turn a message, read at its next step as the web
  host's steering is; `--now` also cuts the reply being written. A message is at most
  64 KiB (a longer one is refused: send it with `say` once the turn ends).
- `stop` asks the turn to stop: the running command is ended and recorded as stopped,
  never left as a crash, and `continue` goes on from there.
- Ctrl-C (or SIGTERM) in the running process is the same stop. The process exits with
  status 130 and names the command that goes on (`retry` when the stop cut a model
  request off); a second Ctrl-C quits at once. Each command run leads a session of its
  own, so a terminal's Ctrl-C reaches Spindle, never the command directly.

Where no command-line turn takes messages, `steer` and `stop` say so, leave nothing and
exit 1: nothing runs the session, or `spindle serve` or `spindle api` holds it (they
take messages their own way). A message the running process does not take within 5 s
(its turn ending, or 32 messages already waiting) is withdrawn, and the sender says
nothing was sent. A message it took but its turn ended without reading is named in that
process's output (and its `--json` result's `unsent`). “Taken” acknowledges that the
listener claimed the inbox file; it is not a synchronous acknowledgment that the
model read the steer or the running command has already stopped.

## Inspecting a session

`status`, `usage`, `log`, `files`, `cat` and `diff` read committed revisions without the
session's lock, so they also work while another process runs a turn; `targets` does not.

| Command | Output |
| --- | --- |
| `status` | Session directory, provider and model, revision and owner epoch, prompts in the current history, state, workspace file count, isolation mode, reasoning level, token usage, cost, budget, and counts of uncertain (possibly billed), unresolved, refused and abandoned requests when there are any. A session another process holds is marked running there, with what it waits on. With `--json` it also carries `held` (another process holds the session), `running` (its turn is under way), and `next` and `why` (the command that goes on). |
| `usage` | A per-turn table (revision, cost, calls, input, cached, output tokens, prompt), a per-model table and a total line that splits parent, nested and compaction spend and counts subscription, unpriced and refused calls. `--json` prints the same report as JSON. |
| `log [--last] [--revision N] [--full] [--check FILE]` | The conversation: prompts prefixed `> ` (messages sent while a turn ran are marked `(while running)`), model text, one line per tool call and the first lines of each result. `--last` prints only the model's last reply (a finished turn's answer); `--revision N` the conversation as revision `N` held it. `--full` prints the thread whole, as Markdown: every message, the thinking a reply kept, each step's input and its result in full, and what compactions folded away (read from just before each). Its last line is its record: the revision it is of and the SHA-256 of every line above it. `--check FILE` says whether a saved transcript is this session's, line for line, at the revision it names. |
| `targets` | One line per rewind target: its revision, its kind (`after a finished turn` or `before a model request`) and what came last. |
| `files [--revision N]` | Size and path of every file in the head workspace (or revision `N`'s). |
| `cat [--revision N] PATH` | The raw bytes of one workspace file, at the head or as revision `N` held it, on standard output. |
| `diff [FROM [TO]] [--stat]` | What changed, as a patch for `git apply`: by default what the last turn changed; `FROM` alone, from revision `FROM` to the head; `FROM TO` between two revisions. `--stat` prints files and line counts instead. |

`diff` writes a git patch ([`cli_diff.rs`](../spindle/store/src/cli_diff.rs)): new and
deleted files, mode changes, symbolic links (mode `120000`) and missing final newlines as
git writes them, so `spindle diff 1 > work.patch && git -C PROJECT apply work.patch`
carries a session's work into a checkout. It leaves out `.git/`, binary files and names
a patch cannot hold, naming each on standard error (`spindle cat PATH > FILE` copies a
binary one). Shown on a terminal, a patch has its control characters written out
(`\u{1b}`), as every command shows model-written text: an escape sequence among a
file's bytes could otherwise take lines off the screen that `git apply` would then
apply unread. Piped or redirected, the patch is exact.

## Rewinding

```text
spindle [--dir DIR] rewind REVISION
```

Goes back to one of the revisions listed by `targets` and restores its workspace. The
abandoned future stays recorded; requests it left in flight can never be adopted or
re-sent, and their count is printed. After a target taken after a finished turn, send
the next prompt with `say`; after a target taken before a model request, `continue`
re-runs that request. Rewind semantics are in [store.md](store.md) and
[driver.md](driver.md).

## Moving work out

| Command | Effect |
| --- | --- |
| `export DIR` | Writes the head workspace to `DIR/workspace/` and the session's app state to `DIR/state.json`, and says so. `DIR` must be absent or empty. |
| `export-session FILE [--keep]` | Writes the whole session (its store and every task's store, with their side files) to the bundle `FILE`, which must not exist. Without `--keep` the session **moves**: this copy is sealed and no longer opens, and work continues where the bundle is imported. With `--keep` both copies remain; continue only one of them. A running background task refuses the export. |
| `import-session FILE` | Imports a bundle into `DIR` (absent or empty) and prints its head and file count. |

## Checking and repairing

```text
spindle [--dir DIR] doctor
```

Checks a session and its host, and repairs only what is safe to repair: abandoned
sandbox scratch is reclaimed, a missing build cache is recreated, and stored files
that no revision, receipt or pending step references are collected. No step is changed;
unresolved steps are reported with the command that resolves them. Each finding prints
as `ok`, `warn` or `FAIL` with its check name: `settings`, `store`, `backup`, `steps`,
`garbage`, `capacity`, `isolation`, `scratch`, `credentials`, `toolchain` and `sources`.
`upgrade` runs a candidate's `doctor` against copies of sessions before installing it.

## Providers and sign-in

Sign-in is Dext's own: the same flows, the same credential store and the same messages
as `dext auth`. Spindle reads a credential for each fresh send and never stores it in a
session.

| Command | Effect |
| --- | --- |
| `providers` | Every provider in Dext's catalog, as `ready CONTRACT MODEL` (wire contract and default model) or `unavailable: REASON`. |
| `login [PROVIDER] [KEY\|web\|import]` | Same as `auth login`. Without a provider and on a terminal, it asks which one. Omit the credential to paste it at the prompt; with standard input not a terminal, the credential is read from its first line. `web` and `import` select Dext's web sign-in and credential-import flows. |
| `logout [PROVIDER]` | Same as `auth logout`: removes the stored credential. |
| `auth status` (default), `auth providers`, `auth list` | Active provider, the catalog with sign-in state, and the paths of the catalog and credential store. `--json` prints a machine-readable document. |
| `auth provider [ID\|INDEX]`, `auth use ...` | Show or set the active provider. |
| `auth models [PROVIDER\|INDEX\|all] [--json]` | Known models of a provider. |
| `auth help` | Dext's auth help text. |

## Web UI host and HTTP tokens

### `serve`

```text
spindle --dir HOST serve [--port 8790] [--origin https://HOST]
    [--access-team TEAM.cloudflareaccess.com --access-aud AUD]
    [--dev-source DIR] [--resume known|none]
```

Serves the browser UI and the HTTP API from `127.0.0.1` only. `HOST` is a private
host directory (mode 700), separate from any source checkout and from individual
sessions. Every option takes a value. The host requires a Unix system.

| Option | Default | Meaning |
| --- | --- | --- |
| `--port N` | `8790` | Loopback port to listen on. |
| `--origin https://NAME` | none | The public HTTPS origin of an authenticating reverse proxy in front of the host. Must be `https` with no path, query, fragment or credentials. |
| `--access-team TEAM.cloudflareaccess.com` | none | Verify a Cloudflare Access token on every request that arrives through `--origin`. Requires `--origin` and `--access-aud`. |
| `--access-aud AUD` | none | The Access application's AUD tag (64 hex characters). Requires `--access-team`. |
| `--dev-source DIR` | none | The host's own Spindle source (the `spindle/` directory of a checkout, with `dext-engine/` beside it). Enables self-edit and operator-confirmed promotion. |
| `--resume known\|none` | `none` | `known` continues, after a restart, each thread whose command was interrupted and whose recovery is ready with only known work. |

`spindle --dir HOST serve --check` (the only argument) opens an existing host
directory's `host.sqlite` and binds an ephemeral loopback port, then exits; promotion
uses it to prove that a candidate can start a host. Everything about the host is in
[host.md](host.md).

### `token`

```text
spindle --dir HOST token new NAME [--runner | --browser] | list | revoke NAME
```

Named bearer tokens for the host's `/v1` HTTP API ([API.md](API.md)). `HOST` is the host
directory and the commands work while the host runs.

| Subcommand | Effect |
| --- | --- |
| `new NAME [--runner \| --browser]` | Creates a token and prints it once on standard output (a note goes to standard error). `NAME` is 1–40 letters, digits, `-`, `_` or `.`, not starting with `-` (a browser token's name is 1–64 characters, no control characters, no white space at either end); at most 16 tokens exist at once. The option must follow the name. If `HOST` has no host yet, it is created as `serve` would create it. |
| `list` | Each token's name, creation and last-use time; restricted tokens are marked `(runner)` or `(browser)`. |
| `revoke NAME` | Deletes the token. |

Only the token's SHA-256 is stored. Tokens are listed beside paired browsers in the
host's Settings and can be revoked there too; new pairings never evict them. A name
can hold only one token, of any kind. A credential that is not used lapses as if
revoked: a token of any kind after 90 days, a paired screen after 30. A request is
use, and so is an event stream that stays open; make the token again, or pair again.

`--runner` grants only `GET /v1`, `/v1/runner`, `/v1/run` and a named run's status
and stop routes. Other API routes return `403 forbidden`; putting it in a cookie
does not grant the phone UI's `/api` access. Use it for an embedded app's remote
command runner, not a full host token. Remote runs may carry a `run` id, with
`GET /v1/run/ID` and `POST /v1/run/ID/stop`; see [API.md](API.md#routes) and the
implementation in [`serve/v1.rs`](../spindle/store/src/serve/v1.rs).

`--browser` makes the token an app such as Spindle for Browser gets by one-click
connect ([host.md](host.md#pairing-and-device-tokens)): the runner's routes, the host's
models and providers, and the threads it brings (`POST /v1/threads`) and their
commands, nothing else. Minting a browser token under a name that already has one
replaces it at once (the old one stops working) and keeps that name's threads.

## JSON-RPC over stdio

```text
spindle api
```

Speaks JSON-RPC 2.0 over standard input and output; the protocol is documented in
[API.md](API.md). The command takes no further arguments.

## Code-mode inspection

| Command | Output |
| --- | --- |
| `code-packs` | Offline discovery of packs under `$DEXT_SHELVES_DIR` (or `~/.dext/shelves`), as JSON. Nothing is launched, activated or granted. |
| `code-packs RUNTIME.json` | The bindings of one exact pack runtime manifest, exported for operator review, not activation. |
| `code-receipts` | The session's nested code-mode effect journals and its session-pack ledger, as JSON. Inspection only: it never resumes or retries a child effect. |

Code mode itself is described in [tools.md](tools.md).

## The binary itself

### `version`

Prints one line:

```text
spindle VERSION schema N engine ENGINE build FINGERPRINT
```

`VERSION` is the release's, the same as Spindle for Browser's and the embedded package's
(a test holds the three to one number). `schema` is the store schema this build reads,
`engine` the turn engine identifier, and `build` the first 12 hex digits of the SHA-256
of the running binary (`unknown` if it cannot be read).

### `upgrade`

```text
spindle [--dir DIR] upgrade (--from SRC | --binary BIN) [--session DIR]... [--to PATH]
```

Builds or takes a candidate binary, verifies it against copies of sessions, and installs
it only if every check passes.

| Option | Meaning |
| --- | --- |
| `--from SRC` | Build the candidate from a source checkout: `SRC` is the `spindle/` workspace (it must contain `store/Cargo.toml`). Runs `cargo build --release --locked -p spindle-store --features cli --bin spindle` in `SRC` with `CARGO_TARGET_DIR` unset and takes `SRC/target/release/spindle`. |
| `--binary BIN` | Use an existing binary as the candidate. Exactly one of `--from` and `--binary` is required. |
| `--session DIR` | A session to verify against; repeatable. Without any, `DIR` is used when it holds a session. |
| `--to PATH` | The binary to replace. Default: the running executable. |

Verification and installation, from [`upgrade.rs`](../spindle/store/src/upgrade.rs):

1. The candidate's `version` must run within 10 seconds and start with `spindle `.
2. Each session, and each of its task sessions recursively, is copied into a private
   temporary directory. The SQLite store is copied with SQLite's online backup, so the
   copy is consistent and keeps row ids; settings and usage side files are copied too.
   Linked or symlinked session paths are refused.
3. The candidate runs `--dir COPY doctor` on every copy, with a 60-second deadline and a
   1 MiB output limit; its child processes are cleaned up when it exits. Each session
   prints `ok` or `FAIL`; a failure shows the first lines of its report.
4. If any check failed, nothing is installed. Otherwise the candidate is copied beside
   the target as `.NAME.new`, the current binary is kept as `.NAME.previous`, and the
   new file is renamed over the target, so a crash leaves either the old or the new
   binary in place. On Windows the running binary is first moved aside.

### `rollback`

```text
spindle rollback [--to PATH] [--force]
```

Swaps the target (default: the running executable) with the `.NAME.previous` binary kept
by the last install; running it twice undoes it. Stores migrate forward when a newer
build opens them, so `rollback` refuses a kept binary that reads an older schema than
the current one, or that does not report its schema, unless `--force` is given. After a
forced rollback across a migration, put each migrated session's pre-migration copy,
`store/authority.vNN.sqlite`, back as `store/authority.sqlite`.

## What a run prints

`new`, `say`, `continue` and `retry` drive the session in the foreground and print its
events as they happen:

| Line | Meaning |
| --- | --- |
| `> PROMPT` | The prompt being run. |
| `... PROVIDER / MODEL (step N)` | A model request starts. |
| model text | Streamed as it arrives; `(the provider withdrew the text above)` if the provider retracts it. |
| `    [tokens in N out M]`, `    [cost ...]` | Usage and cost of the call, the turn and the thread. Subscription and unpriced calls are labelled as such. |
| a tool call description | One line per tool call, followed by live output prefixed `  \| `. The live preview is capped at 4 KiB per call; the recorded result keeps a paged output window, and a command's exit line (`[exit status 3]`) is always shown. |
| `  \| (reusing the recorded result; not run again)` | A tool result recorded before a restart is reused. |
| `(reusing the recorded response; nothing was re-sent)` | A recorded model response is reused. |
| `(no isolation: ...)` | Commands run directly on the host under `--isolation auto`. |
| `(the provider refused the request with HTTP N; ...)` | A retry after a provider refusal, with any wait or history compaction. |
| `(the turn ended before reading your message: ...)` | A `steer` message the turn took but never read; send it with `say`. |
| `[REASON] after N model step(s); revision R; workspace: F file(s).` | The run stopped, followed by the next useful command. |

When standard input is a terminal, questions from session packs are asked on the
terminal ([`cli_ui.rs`](../spindle/store/src/cli_ui.rs)): `confirm` (`[y/N]`), `input`
(with a default), `select` and `form` fields (numbered choices, numbers, booleans,
comma-separated multiselects), and `progress` lines. A question that times out or is
interrupted is answered as cancelled, and a line typed late for it is not taken as the
answer to the next question. Without a terminal no pack UI is offered.
