#!/usr/bin/env bash
set -euo pipefail

# Docker Desktop bind mounts are especially slow for compiler intermediates.
# Keep this job's build and optional toolchain in disposable Linux storage.
if [[ ${1:-} == cleanup ]]; then
  python3 -B - <<'PY'
from pathlib import Path
import os, re, shutil, tempfile
work = Path(os.environ["OE_RUST_WORK"])
if work.parent != Path(tempfile.gettempdir()) or not re.fullmatch(r"oe-rust\.[A-Za-z0-9]{10}",work.name):
    raise SystemExit("Unexpected build directory")
shutil.rmtree(work)
PY
  exit 0
fi

work=${RUNNER_TEMP:-}
if [[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == self-hosted ]]; then
  work=$(mktemp -d "${TMPDIR:-/tmp}/oe-rust.XXXXXXXXXX")
  printf 'OE_RUST_WORK=%s\nCARGO_TARGET_DIR=%s/target\n' "$work" "$work" >> "$GITHUB_ENV"
  # Several runner containers can install the pinned toolchain at once.
  # Limit rustup's unpack queue independently of Cargo's build settings.
  export RUSTUP_IO_THREADS=1 RUSTUP_UNPACK_RAM=268435456
fi

# A runner may be an unprivileged container with no preinstalled rustup.
# Only use the job's scratch space for a bootstrap, never edit shell startup.
if ! command -v rustup >/dev/null; then
  : "${RUNNER_TEMP:?}" "${GITHUB_PATH:?}" "${GITHUB_ENV:?}"
  export RUSTUP_HOME="$work/rustup" CARGO_HOME="$work/cargo"
  curl --fail --silent --show-error --location --retry 3 \
    https://static.rust-lang.org/rustup/archive/1.29.0/x86_64-unknown-linux-gnu/rustup-init \
    --output "$work/rustup-init"
  printf '%s  %s\n' 4acc9acc76d5079515b46346a485974457b5a79893cfb01112423c89aeb5aa10 \
    "$work/rustup-init" | sha256sum --check
  chmod 700 "$work/rustup-init"
  "$work/rustup-init" -y --no-modify-path --default-toolchain none
  printf 'RUSTUP_HOME=%s\nCARGO_HOME=%s\n' "$RUSTUP_HOME" "$CARGO_HOME" >> "$GITHUB_ENV"
  printf '%s\n' "$CARGO_HOME/bin" >> "$GITHUB_PATH"
  export PATH="$CARGO_HOME/bin:$PATH"
fi
rustup show active-toolchain
cargo fmt --version
cargo clippy --version
cc --version
