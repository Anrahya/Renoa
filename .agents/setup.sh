#!/usr/bin/env bash
# Bootstraps a fresh Antigravity Remote Agent cloud container for Renoa
# development: pinned Rust toolchain, Node/pnpm adapter dependencies, ripgrep,
# and the SHA-256-verified Monty 1.7.0 Code Mode test worker.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "==> Checking Rust toolchain (rust-toolchain.toml)"
if ! command -v rustup >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain none
fi
export PATH="$HOME/.cargo/bin:$PATH"
rustup show active-toolchain >/dev/null 2>&1 || rustup toolchain install

echo "==> Checking ripgrep"
if ! command -v rg >/dev/null 2>&1 && command -v apt-get >/dev/null 2>&1; then
  if [ "$(id -u)" -eq 0 ]; then
    apt-get update -qq && apt-get install -y -qq --no-install-recommends ripgrep
  elif command -v sudo >/dev/null 2>&1; then
    sudo -n apt-get update -qq && sudo -n apt-get install -y -qq --no-install-recommends ripgrep || true
  fi
fi

echo "==> Checking Node adapter dependencies"
if command -v node >/dev/null 2>&1; then
  if ! command -v pnpm >/dev/null 2>&1 && command -v corepack >/dev/null 2>&1; then
    corepack enable pnpm || true
  fi
  if command -v pnpm >/dev/null 2>&1; then
    for adapter in mcp-client-node mcp-registry-node model-provider-node; do
      pnpm --dir "$ROOT/adapters/$adapter" install --frozen-lockfile
    done
  fi
fi

echo "==> Staging verified Monty 1.7.0 worker binary for Code Mode tests"
MONTY_VERSION="1.7.0"
MONTY_WHEEL_SHA="e7636925b62abb56d411ca49c9be243858e2725c70658d8bd8bd87414901024a"
MONTY_BIN_SHA="8b82cdca3d0caf1be04df071f4fa349e7d033cff83393cc7fc850ac2b59fd4ba"
MONTY_DIR="$HOME/.cache/renoa/monty/$MONTY_VERSION"
MONTY_BIN="$MONTY_DIR/monty"

if [ ! -x "$MONTY_BIN" ] || [ "$(sha256sum "$MONTY_BIN" | awk '{print $1}')" != "$MONTY_BIN_SHA" ]; then
  if command -v python3 >/dev/null 2>&1 && python3 -m pip --version >/dev/null 2>&1; then
    stage="$(mktemp -d)"
    trap 'rm -rf "$stage"' EXIT
    python3 -m pip download --no-deps --only-binary=:all: \
      --platform manylinux_2_28_x86_64 --python-version 312 --implementation cp --abi cp312 \
      --dest "$stage" "pydantic-monty-runtime==$MONTY_VERSION" \
      || python3 -m pip download --no-deps --only-binary=:all: \
           --dest "$stage" "pydantic-monty-runtime==$MONTY_VERSION"
    wheel="$stage/pydantic_monty_runtime-${MONTY_VERSION}-py3-none-manylinux_2_28_x86_64.whl"
    actual_wheel_sha="$(sha256sum "$wheel" | awk '{print $1}')"
    if [ "$actual_wheel_sha" != "$MONTY_WHEEL_SHA" ]; then
      echo "Monty wheel SHA-256 mismatch: expected $MONTY_WHEEL_SHA, got $actual_wheel_sha" >&2
      exit 1
    fi
    python3 -c '
import sys, zipfile
with zipfile.ZipFile(sys.argv[1]) as zf:
    data = zf.read(sys.argv[2])
with open(sys.argv[3], "wb") as out:
    out.write(data)
' "$wheel" "pydantic_monty_runtime-${MONTY_VERSION}.data/scripts/monty" "$stage/monty"
    actual_bin_sha="$(sha256sum "$stage/monty" | awk '{print $1}')"
    if [ "$actual_bin_sha" != "$MONTY_BIN_SHA" ]; then
      echo "Monty binary SHA-256 mismatch: expected $MONTY_BIN_SHA, got $actual_bin_sha" >&2
      exit 1
    fi
    mkdir -p "$MONTY_DIR"
    install -m 0755 "$stage/monty" "$MONTY_BIN"
    rm -rf "$stage"
    trap - EXIT
  fi
fi

echo "==> Environment ready (RENOA_TEST_MONTY_WORKER=$MONTY_BIN)"
