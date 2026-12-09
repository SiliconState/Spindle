#!/bin/sh
# Installs Spindle's native binary on Linux (x86-64 or arm64) from a release: downloads the
# archive for this machine and its checksum, checks one against the other, and puts
# `spindle` in ~/.local/bin (SPINDLE_BIN_DIR to choose another). It changes nothing else:
# `spindle init` then says what this machine has and what to do next.
#
#   curl -fsSL https://github.com/SiliconState/Spindle/releases/latest/download/install.sh | sh
#
# SPINDLE_VERSION=0.1.15 installs that version instead of the latest. To see where the
# binary was built before running it, `gh attestation verify FILE -R SiliconState/Spindle`
# checks the archive (kept beside the binary as it was downloaded when SPINDLE_KEEP=1).
set -eu

say() { printf '%s\n' "$*"; }
fail() { printf 'install: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" > /dev/null 2>&1; }

# All of it in one function, called on the last line: a script cut short on its way here
# (piped from curl) runs nothing.
main() {
  repo=${SPINDLE_REPO:-SiliconState/Spindle}
  releases=${SPINDLE_RELEASES:-https://github.com/$repo/releases}
  bin=${SPINDLE_BIN_DIR:-$HOME/.local/bin}

  [ "$(uname -s)" = Linux ] || fail "the native binary is for Linux; on $(uname -s), use Spindle for Browser, or build from source (README)"
  case $(uname -m) in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) fail "no binary is built for $(uname -m): build from source (README)" ;;
  esac
  have curl || fail "curl is needed"
  have tar || fail "tar is needed"
  if have sha256sum; then sum() { sha256sum "$1" | cut -d' ' -f1; }
  elif have shasum; then sum() { shasum -a 256 "$1" | cut -d' ' -f1; }
  else fail "sha256sum is needed"; fi

  # From an https address, nothing is fetched any other way, wherever it redirects.
  case $releases in
    https://*) only="--proto =https --tlsv1.2" ;;
    *) only= ;;
  esac
  # A download that stops arriving is ended (60 s without a byte) and tried three times.
  # shellcheck disable=SC2086
  fetch() { curl -fsSL $only --retry 3 --speed-time 60 --speed-limit 1 -o "$2" "$1"; }

  version=${SPINDLE_VERSION:-}
  if [ -z "$version" ]; then
    # The latest release's tag, from where its page redirects (no API, no token).
    # shellcheck disable=SC2086
    tag=$(curl -fsSI $only --retry 3 --speed-time 60 --speed-limit 1 -o /dev/null -w '%{redirect_url}' "$releases/latest" | sed 's#.*/tag/##')
    case $tag in
      browser-v[0-9]*) version=${tag#browser-v} ;;
      *) fail "could not tell the latest release from $releases/latest" ;;
    esac
  fi
  case $version in
    *[!0-9.]* | '' | .* | *.) fail "not a version: $version" ;;
  esac
  tag=browser-v$version
  asset=spindle-native-$version-$arch-linux.tar.gz

  work=$(mktemp -d)
  new=$bin/.spindle.new.$$
  trap 'rm -rf "$work"; rm -f "$new"' EXIT
  say "Spindle $version for $arch Linux, from $releases/download/$tag/"
  fetch "$releases/download/$tag/$asset" "$work/$asset" || fail "no $asset in release $tag (native binaries are attached from 0.1.15 on)"
  fetch "$releases/download/$tag/$asset.sha256" "$work/$asset.sha256" || fail "no checksum for $asset in release $tag"
  want=$(cut -d' ' -f1 "$work/$asset.sha256")
  got=$(sum "$work/$asset")
  [ -n "$want" ] && [ "$want" = "$got" ] || fail "the archive's SHA-256 is $got, not the $want its release says: nothing was installed"

  # The archive holds spindle, LICENSE and THIRD-PARTY.md, nothing else and no paths.
  mkdir "$work/out"
  tar -xzf "$work/$asset" -C "$work/out" --no-same-owner
  [ -f "$work/out/spindle" ] && [ ! -L "$work/out/spindle" ] || fail "the archive holds no spindle binary"
  chmod 0755 "$work/out/spindle"

  mkdir -p "$bin"
  # Run once before it takes its place: one that does not start here is not installed.
  # Beside where it goes, not in the temporary directory: some machines let no program
  # run from there, and one that cannot run from where it goes is no use there either.
  cp "$work/out/spindle" "$new"
  said=$("$new" version 2> /dev/null) || fail "the binary does not run from $bin (it needs glibc 2.35 or later: Ubuntu 22.04, Debian 12, Fedora 36; and a directory programs may run from): build from source (README), or set SPINDLE_BIN_DIR. Nothing was installed"
  said=$(printf '%s\n' "$said" | head -n 1)
  # Replaced in one step, so a running spindle keeps the file it started from.
  mv -f "$new" "$bin/spindle"
  if [ "${SPINDLE_KEEP:-}" = 1 ]; then cp "$work/$asset" "$work/$asset.sha256" "$bin/"; fi
  say "Installed $bin/spindle ($said)"
  case ":$PATH:" in
    *":$bin:"*) ;;
    *) say "$bin is not on your PATH: add it (in ~/.profile: export PATH=\"$bin:\$PATH\"), or run $bin/spindle" ;;
  esac
  say "Next: spindle init"
}

main "$@"
