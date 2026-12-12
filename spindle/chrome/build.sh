#!/usr/bin/env bash
# Builds Spindle for Browser into one folder to load at chrome://extensions or
# edge://extensions ("Load unpacked"): the extension's files, the package's release wasm
# with its web glue, the JS clients it runs on, the native UI's text helpers and theme
# (store/ui, copied so there is one source), and the Linux threads run bash in
# (chrome/linux/build.sh's output; SPINDLE_LINUX names another). With SPINDLE_WASM_LINUX
# naming a wasm Linux (chrome/wasm-linux/build-image.sh's output) it carries that too, and
# plain sh commands run there (linux-route.mjs); without it every command runs on v86. The
# two Linuxes' files are kept in one store, linux/flat/ (each named by its digest), so
# what they have in common (Python's standard library, byte for byte) is carried once. Run
# from the spindle directory. The icons are the native UI's icon.svg drawn at the
# browser's sizes; THIRD-PARTY.md names the other software a build carries and where its
# source is. SPINDLE_STORE=1 makes the Chrome Web Store's build: ChatGPT signs in only with
# OpenAI's Sign in with ChatGPT (`chatgpt-plan`); the sign-in through the Codex CLI client
# (`chatgpt`, feature `codex-signin`) is left out, and the build checks none of it is there.
# The engine wasm is built with the `browser` profile (the whole program optimized as one)
# and then optimized by Binaryen's wasm-opt (SPINDLE_WASM_OPT, else wasm-opt on PATH; a
# build without one says so, and releases use one): smaller, as fast or faster.
#
# usage: [SPINDLE_STORE=1] [SPINDLE_WASM_OPT=...] chrome/build.sh [WASM_BINDGEN_CLI] [OUT_DIR]   (OUT_DIR defaults to chrome/dist)
set -euo pipefail

bindgen=${1:-wasm-bindgen}
out=${2:-chrome/dist}
linux=${SPINDLE_LINUX:-chrome/linux/dist}
wasm_linux=${SPINDLE_WASM_LINUX:-}
store=${SPINDLE_STORE:-}
features=()
[ -z "$store" ] || features=(--no-default-features)
if [ ! -f "$linux/identity" ]; then
    echo "no browser Linux in $linux: build it first (chrome/linux/build.sh)" >&2
    exit 1
fi
# Images from before the Linux's own kernel and compressed files would not boot here.
if [ ! -f "$linux/bzImage" ]; then
    echo "the browser Linux in $linux is an older build (no bzImage): build it again (chrome/linux/build.sh)" >&2
    exit 1
fi
if [ -n "$wasm_linux" ] && [ ! -f "$wasm_linux/fs.json" ]; then
    echo "no wasm Linux in $wasm_linux: build it first (chrome/wasm-linux/build-image.sh, or fetch-image.sh)" >&2
    exit 1
fi
if [ -n "$wasm_linux" ] && [ ! -f "$wasm_linux/vmlinux.wasm.zst" ]; then
    echo "the wasm Linux in $wasm_linux is an older build (no vmlinux.wasm.zst): build it again (chrome/wasm-linux/build-image.sh) or fetch it (fetch-image.sh)" >&2
    exit 1
fi
# What the Chrome Web Store takes of the manifest's names for the extension: it refuses a
# release whose name is over 75 characters, its short name over 12 or its description over
# 132 (checked first, so a release build stops before it is made).
for limit in name:75 short_name:12 description:132; do
    field=${limit%%:*}
    most=${limit#*:}
    value=$(sed -n "s/^  \"$field\": \"\(.*\)\",*$/\1/p" chrome/manifest.json | head -1)
    if [ -z "$value" ]; then
        echo "chrome/manifest.json: no $field found (one line, two-space indent: \"$field\": \"...\")" >&2
        exit 1
    fi
    if [ "${#value}" -gt "$most" ]; then
        echo "chrome/manifest.json: its $field is ${#value} characters; the Chrome Web Store takes at most $most" >&2
        exit 1
    fi
done
want=$(sed -n 's/^wasm-bindgen = "=\(.*\)"$/\1/p' embed/Cargo.toml)
have=$("$bindgen" --version | awk '{print $2}')
if [ "$have" != "$want" ]; then
    echo "wasm-bindgen CLI $have does not match the crate's $want" >&2
    exit 1
fi

# The wasm names source files in its panic messages: under /src (this checkout's parent,
# holding spindle/ and dext-engine/) and /cargo, not this machine's directories.
RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--remap-path-prefix=$(cd .. && pwd)=/src --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo" \
    cargo build --locked --profile browser -p spindle-embed --target wasm32-unknown-unknown ${features[@]+"${features[@]}"}
rm -rf "$out"
mkdir -p "$out/clients" "$out/icons"
# The package's one glue, which lets go of its instance when the engine renews it
# (embed/glue.sh; engine-worker.mjs `renewEngine`).
embed/glue.sh "$bindgen" target/wasm32-unknown-unknown/browser/spindle_embed.wasm "$out/web"
wasm_opt=${SPINDLE_WASM_OPT:-$(command -v wasm-opt || true)}
if [ -n "$wasm_opt" ]; then
    # Features as the wasm's own target_features section names them.
    "$wasm_opt" -O3 "$out/web/spindle_embed_bg.wasm" -o "$out/web/spindle_embed_bg.wasm"
    built_wasm_opt="\"$("$wasm_opt" --version | awk '{print $NF}' | tr -d '()')\""
else
    echo "no wasm-opt (SPINDLE_WASM_OPT, or on PATH): the engine wasm is left as Rust made it" >&2
    built_wasm_opt=null
fi
cp chrome/manifest.json chrome/policy.json chrome/background.js chrome/boot.js chrome/engine.html chrome/engine.mjs chrome/engine-worker.mjs \
    chrome/linux-frames.mjs chrome/linux-net.mjs chrome/linux-route.mjs chrome/linux-runner.mjs chrome/linux-worker.mjs chrome/linux-workspace.mjs \
    chrome/wasm-linux-worker.mjs chrome/page-tools.mjs chrome/shared.mjs chrome/signin.mjs chrome/vault.mjs chrome/host-moves.mjs chrome/models.mjs chrome/panel.html \
    chrome/panel.css chrome/panel.mjs chrome/steps.mjs chrome/page.mjs chrome/documents.mjs chrome/markdown.mjs chrome/zip.mjs chrome/view.html chrome/view.mjs chrome/preview.html \
    chrome/preview.js "$out/"
cp -r "$linux" "$out/linux"
if [ -n "$wasm_linux" ]; then
    # Its runtime (what boots the kernel and serves its devices; v86's 9p server, vendored;
    # zstd from v86.wasm) and its image, its files in the store v86's are in.
    mkdir -p "$out/wasm-linux"
    cp chrome/wasm-linux/{console,devicetree,entropy,imports,machine,ninep,runner,task,user,virtio,zstd}.mjs "$out/wasm-linux/"
    cp -r chrome/wasm-linux/v86 "$out/wasm-linux/v86"
    cp "$wasm_linux/fs.json" "$wasm_linux/vmlinux.wasm.zst" "$out/wasm-linux/"
    # Its identity from the image and this runtime (identity.sh), whatever the image's
    # own file says.
    chrome/wasm-linux/identity.sh "$wasm_linux" > "$out/wasm-linux/identity"
    shared=0
    for file in "$wasm_linux"/flat/*; do
        if [ -e "$out/linux/flat/${file##*/}" ]; then shared=$((shared + 1)); else cp "$file" "$out/linux/flat/"; fi
    done
    echo "wasm Linux: $(find "$wasm_linux/flat" -type f | wc -l) files, $shared of them carried for v86 already"
    # One Python in both (build-image.sh takes Alpine's library for the wasm Linux's): a
    # browser Linux built since with another python3 still works, but shares fewer files.
    v86_python=$(sed -n 's/^python3-\([0-9][0-9.]*\)-r[0-9]*$/\1/p' "$linux/manifest.txt")
    wasm_python=$(cat "$wasm_linux/python-version" 2>/dev/null || echo unknown)
    if [ "$v86_python" != "$wasm_python" ]; then
        drift="the browser Linux has Python $v86_python and the wasm Linux $wasm_python: rebuild the wasm Linux with $v86_python (chrome/wasm-linux/build-python.sh)"
        echo "warning: $drift" >&2
        [ -z "${GITHUB_ACTIONS:-}" ] || echo "::warning::$drift"
    fi
fi
cp chrome/icons/*.png "$out/icons/"
cp clients/js/common.mjs clients/js/embedded.mjs clients/js/opfs.mjs clients/js/remote.mjs clients/js/runtime.mjs "$out/clients/"
cp store/ui/text.js store/ui/theme.js "$out/"
cp chrome/THIRD-PARTY.md chrome/INSTALL.txt "$out/"
# The GNU licenses of the parts THIRD-PARTY.md names (GPL and LGPL ones travel with them).
mkdir -p "$out/licenses"
cp chrome/licenses/*.txt "$out/licenses/"
# A store build carries nothing of the Codex CLI's sign-in: not its client, nor its
# sign-in page's options.
if [ -n "$store" ] && grep -r -a -l -F -e app_EMoamEEZ73f0CkXaXp7hrann -e codex_cli_simplified_flow "$out"; then
    echo "the store build still carries the Codex CLI sign-in in the files above" >&2
    exit 1
fi
# What this build is made of (Settings, About shows it; a report of a fault can name
# it): the sources' commits, marked when they had changes, the tools, the engine wasm's
# digest and each Linux image's identity. It names no directory of the machine.
revision() {
    local rev
    rev=$(git -C "$1" rev-parse --short=12 HEAD 2>/dev/null) || { echo unknown; return; }
    [ -z "$(git -C "$1" status --porcelain -- . 2>/dev/null)" ] || rev="$rev-dirty"
    echo "$rev"
}
# Each one worked out first: a step that fails stops the build, not a blank field.
built_version=$(sed -n 's/^ *"version": "\([^"]*\)",*$/\1/p' chrome/manifest.json | head -1)
built_spindle=$(revision .)
built_engine=$(revision ../dext-engine)
built_rustc=$(rustc -V | cut -d' ' -f2)
built_wasm=$(sha256sum "$out/web/spindle_embed_bg.wasm" | cut -c1-64)
built_linux=$(tr -d '\n' < "$linux/identity")
built_wasm_linux=null
if [ -n "$wasm_linux" ]; then built_wasm_linux="\"$(tr -d '\n' < "$out/wasm-linux/identity")\""; fi
for value in "$built_version" "$built_rustc" "$built_wasm" "$built_linux"; do
    [ -n "$value" ] || { echo "build.json: a value could not be worked out" >&2; exit 1; }
done
cat > "$out/build.json" <<BUILD
{
  "version": "$built_version",
  "spindle": "$built_spindle",
  "engine": "$built_engine",
  "wasm_bindgen": "$have",
  "wasm_opt": $built_wasm_opt,
  "rustc": "$built_rustc",
  "wasm": "$built_wasm",
  "linux": "$built_linux",
  "wasm_linux": $built_wasm_linux,
  "edition": "$([ -n "$store" ] && echo store || echo source)"
}
BUILD
echo "Spindle for Browser$([ -n "$store" ] && echo " (store build)") in $out ($(du -h "$out/web/spindle_embed_bg.wasm" | cut -f1) wasm, $(du -sh "$out/linux" | cut -f1) Linux$([ -n "$wasm_linux" ] && echo ", $(du -sh "$out/wasm-linux" | cut -f1) wasm Linux"))"
# What the package weighs, held to a budget: every file's bytes, by part. A build past
# SPINDLE_MAX_BYTES (70.5 MiB unless set) fails here, so that growing it is a decision
# made in this file, not something that arrives with a feature or an image's packages.
max_bytes=${SPINDLE_MAX_BYTES:-73924608}
parts=$(find "$out" -type f -printf '%s %P\n' | awk '
    { n = split($2, part, "/"); by[n > 1 ? part[1] "/" : "its own code"] += $1 }
    END { for (top in by) print by[top], top }' | sort -rn)
total_bytes=$(echo "$parts" | awk '{ total += $1 } END { print total }')
mb() { awk -v bytes="$1" 'BEGIN { printf "%.2f", bytes / 1048576 }'; }
echo "It weighs $(mb "$total_bytes") MB ($(echo "$parts" | awk '$1 >= 52429 { name = $2; for (i = 3; i <= NF; i++) name = name " " $i; printf "%s%.1f MB %s", sep, $1 / 1048576, name; sep = ", " }')); the budget is $(mb "$max_bytes") MB."
if [ "$total_bytes" -gt "$max_bytes" ]; then
    echo "the package is $((total_bytes - max_bytes)) bytes over its budget: take something out, or raise SPINDLE_MAX_BYTES here on purpose" >&2
    exit 1
fi
