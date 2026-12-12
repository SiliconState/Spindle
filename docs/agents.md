# For agents

You are an AI agent, and a person has asked you to install Spindle, set it up, or get work
done with it. This page is written for you. It says what to run, what the answers mean, and
what only the person can do. Everything here is checked against the code; where a detail
matters, the linked reference has it in full.

Spindle is a durable agent engine: every step of a session is a committed revision of the
conversation, the workspace's files and the app state, so a run that is killed resumes
where it stopped and a model request is never sent twice by accident. It comes as a
browser extension (Spindle for Browser), a native `spindle` binary, and a package to embed.

- [Ground rules](#ground-rules)
- [Install Spindle for Browser](#install-spindle-for-browser)
- [Install the `spindle` binary](#install-the-spindle-binary)
- [Give it a model](#give-it-a-model)
- [Run a session from a shell](#run-a-session-from-a-shell)
- [When a run is interrupted](#when-a-run-is-interrupted)
- [Drive it from a program](#drive-it-from-a-program)
- [Where to read more](#where-to-read-more)

## Ground rules

1. **Never handle the person's keys.** Do not ask for an API key in the conversation, and do
   not put one on a command line (shell history keeps it). The person types it into
   `spindle login PROVIDER` at its prompt, or into Spindle for Browser's Settings.
2. **Say before you spend.** A model request costs the person money on their own provider
   account. Give a session a budget (`--max-usd`), and ask before `retry`, which sends a
   request again and may be billed twice.
3. **Keep commands sandboxed.** Use `--isolation required`, so a session refuses to run a
   command it cannot sandbox. Turn a session's network on (`--network`) only when the task
   needs it: what a networked command does outside the workspace cannot be rewound.
4. **Check what you download.** Every release file has a `.sha256` beside it; the installer
   checks its own download. Do not run a binary whose checksum does not match.
5. **Report honestly.** When a command says a request's outcome is unknown, tell the person
   that, in those words. Do not guess whether it was billed.

## Install Spindle for Browser

On desktop Chrome, Edge or Brave (Chromium 116 or later), offer the
[Chrome Web Store listing](https://chromewebstore.google.com/detail/spindle-for-browser-open/magnkfhplfnlffohddokjkcmbkgacpch).
Let the person confirm the installation and permissions. Do not enable Developer mode
or download a ZIP by default. If they already installed it from the Store, Chrome updates
it in place. No manual export, reinstall or second copy is needed.

If they loaded a folder, ask whether they want to switch. Installing from the Store
will not pick up their local threads. Follow [the one-time move](chrome.md#switch-from-the-zip):
back up in the old install, restore in the new one and verify before removing anything.
The person chooses the private backup folder and types any passphrase themselves.

**Only for an explicitly requested manual install:**

1. Download and check the latest release:

   ```sh
   curl -fsSLO https://github.com/SiliconState/Spindle/releases/latest/download/spindle-browser.zip
   curl -fsSLO https://github.com/SiliconState/Spindle/releases/latest/download/spindle-browser.zip.sha256
   sha256sum -c spindle-browser.zip.sha256      # macOS: shasum -a 256 -c
   ```

2. Unzip it into a folder the person will keep (not a temporary one: the browser ties the
   extension ID to that path). For a new install use a new folder:

   ```sh
   mkdir ~/spindle-browser && unzip spindle-browser.zip -d ~/spindle-browser
   ```

3. Tell the person to load it: open `chrome://extensions` (`edge://extensions`,
   `brave://extensions`), turn on **Developer mode**, click **Load unpacked**, choose that
   folder, and pin Spindle to the toolbar. Its first screen then offers three ways to give
   it a model: a sign-in, a model on this computer, or a provider's key.

For a [manual update](chrome.md#manual-zip-install), wait for work to finish, back up,
replace the files in the same folder and have the person click **Reload**. Do not remove
the extension or change the path.

## Install the `spindle` binary

On Linux, x86-64 or arm64, with glibc 2.35 or later (Ubuntu 22.04, Debian 12, Fedora 36 and
newer):

```sh
curl -fsSL https://github.com/SiliconState/Spindle/releases/latest/download/install.sh | sh
~/.local/bin/spindle init
```

The installer downloads the archive for the machine, checks it against its SHA-256 before
unpacking it, runs the binary once, and puts it in `~/.local/bin` (`SPINDLE_BIN_DIR` for
another place, `SPINDLE_VERSION=0.1.15` for a version other than the latest). It changes
nothing else. `spindle init` prints what the machine has, each line `ok`, `warn` or `FAIL`:
whether commands can be sandboxed (it needs `bubblewrap`; say so to the person if it is
missing, with the install command `init` prints), whether a run's memory is bounded, and
which providers are ready. Read its output to the person; it creates nothing.

Anywhere else (macOS, Windows, older Linux), build it: Rust 1.89 or newer and a C compiler.

```sh
git clone https://github.com/SiliconState/Spindle.git
cd Spindle/spindle
cargo build --release --locked -p spindle-store --features cli --bin spindle
./target/release/spindle init
```

Off Linux, commands run without the sandbox, and Spindle says so; `--isolation required`
then refuses to run them.

## Give it a model

```sh
spindle providers            # every provider, and whether each can send
spindle login PROVIDER       # the person runs this and types the key at its prompt
```

`spindle providers --json` gives the same as one JSON object. A provider that cannot send
names what it lacks. Do not run `login` with a key as an argument. A model server on the
person's own computer (Ollama, LM Studio, llama.cpp) needs no key.

## Run a session from a shell

A session lives in a directory. `--json` makes a turn print one JSON object on standard
output when it ends (its narration goes to standard error), so parse that, not the text.

```sh
spindle --dir work --json new --provider PROVIDER --isolation required --max-usd 2 \
  "Create a small command-line calculator with tests"
```

| Field | Meaning |
| --- | --- |
| `complete` | The turn finished. `answer` is the model's final reply. |
| `stopped`, `phase` | It stopped part way, and where. |
| `next`, `why` | The command that goes on: `say`, `continue`, `retry`, `rewind`, or `wait` while another process holds the session. |
| `cost` | `turn` and `thread`, in US dollars. |
| `error` | Present when the turn failed. A command that fails before any turn prints `{"error", "exit"}`. |

Exit status: `0` done, `1` failed (the message says why and what goes on), `2` bad
arguments (nothing was done), `130` stopped by the user.

Then, in the same directory:

```sh
spindle --dir work --json say "Add a --version flag"     # the next prompt
spindle --dir work --json status                          # where it stands, and `next`
spindle --dir work log --last                             # the model's last reply
spindle --dir work files                                  # the workspace
spindle --dir work cat PATH                               # one file's bytes
spindle --dir work diff 1 > work.patch                    # everything since revision 1, for `git apply`
spindle --dir work --json usage                           # spend per turn and per model
spindle --dir work export OUT                             # the workspace into OUT/workspace
```

Useful options on `new` and `say`: `--model M`, `--import DIR` (start from a directory's
files; `new` only), `--attach FILE`, `--network`, `--effort low|medium|high`,
`--max-steps N` (a turn pauses after N model requests; 1,000 unless set). A prompt may be
read from standard input (`-`) or `--prompt-file FILE`. Unknown options are refused with
status 2 and nothing is done. Every command and option: [cli.md](cli.md).

## When a run is interrupted

Nothing committed is lost. Ask the session what goes on, and do that:

```sh
spindle --dir work --json status        # read `next` and `why`
spindle --dir work --json continue      # resumes; never resends a request of unknown outcome
```

- `next: "continue"`: run `continue`. A turn paused at its step limit also continues this
  way: nothing failed, it is a check on a turn going in circles.
- `next: "retry"`: a model request was cut off and Spindle cannot know whether the provider
  received it. `retry` sends it again and **may be billed twice**. Ask the person first.
- `next: "rewind"`: the turn stopped where it cannot go on. `spindle --dir work targets`
  lists the revisions to go back to; `rewind N` restores the conversation and the files
  together.
- `next: "wait"`: another process holds the session. `spindle --dir work steer "TEXT"`
  gives its running turn a message, and `stop` stops it.

More: [concepts.md](concepts.md#unknown-outcomes).

## Drive it from a program

| You have | Use | Reference |
| --- | --- | --- |
| A process you can spawn | `spindle api`: JSON-RPC 2.0 over standard input and output | [API.md](API.md#the-stdio-protocol) |
| A host that stays up | `spindle --dir HOST serve`, then its HTTP `/v1` with a bearer token from `spindle --dir HOST token new NAME` | [API.md](API.md#http-api), [host.md](host.md) |
| Node.js or Python | The dependency-free clients in `spindle/clients` | [clients.md](clients.md) |
| A JavaScript app of your own | The embedded package, attached to each release as `spindle-embed-VERSION.tgz` (npm installs it by its address) | [embedded.md](embedded.md) |

A command sent to `/v1` carries a `request_id` you choose; sending the same one again
returns the same receipt, so a retry after a lost reply is safe.

## Where to read more

Fetch these as plain text from
`https://raw.githubusercontent.com/SiliconState/Spindle/main/`:

| Path | What it holds |
| --- | --- |
| `docs/getting-started.md` | A first session, start to finish |
| `docs/cli.md` | Every command, option, JSON result and exit status |
| `docs/concepts.md` | Revisions, unknown outcomes, rewind |
| `docs/API.md` | JSON-RPC methods, HTTP routes, events, errors |
| `docs/chrome.md` | Spindle for Browser |
| `docs/MODELS.md` | Adding a model or a provider, for a person or an agent |
| `SECURITY.md` | What the code protects, and where that ends |
| `CHANGELOG.md` | What each release changed |

If you are working on Spindle's own source, read `AGENTS.md` at the repository's root.
