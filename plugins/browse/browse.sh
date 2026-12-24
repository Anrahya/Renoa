#!/bin/sh
set -eu

home="${OPENCODE_BROWSER_HOME:?OPENCODE_BROWSER_HOME must be set}"
case "$home" in
  /*) ;;
  *)
    printf '%s\n' "browse: OPENCODE_BROWSER_HOME must be an absolute path" >&2
    exit 1
    ;;
esac

bin="$home/bin/browse"
if [ -x "$bin" ]; then
  exec "$bin" "$@"
fi

install_browse() {
  mkdir -p "$home"
  lock="$home/.install.lock"
  waited=0

  while ! mkdir "$lock" 2>/dev/null; do
    if [ -x "$bin" ]; then
      return 0
    fi
    owner="$(cat "$lock/pid" 2>/dev/null || true)"
    case "$owner" in
      ''|*[!0-9]*)
        if [ ! -f "$lock/pid" ] && [ "$waited" -ge 3 ]; then
          rm -rf "$lock"
          continue
        fi
        ;;
      *)
        if ! kill -0 "$owner" 2>/dev/null; then
          rm -rf "$lock"
          continue
        fi
        ;;
    esac
    if [ "$waited" -ge 25 ]; then
      printf '%s\n' "browse: timed out waiting for another install to finish" >&2
      return 1
    fi
    waited=$((waited + 1))
    sleep 1
  done

  trap 'rm -rf "$lock"' EXIT INT TERM HUP
  printf '%s\n' "$$" > "$lock/pid"

  if [ ! -x "$bin" ]; then
    script="$lock/install.sh"
    curl -fsSL --connect-timeout 10 --max-time 25 \
      https://opencode.ai/browse/install -o "$script"
    sh "$script" --no-setup
  fi

  rm -rf "$lock"
  trap - EXIT INT TERM HUP
}

# Keep stdin untouched and stdout free of non-JSON-RPC output while bootstrapping.
install_browse </dev/null >&2

if [ ! -x "$bin" ]; then
  printf '%s\n' "browse: expected executable at $bin after install" >&2
  exit 1
fi

exec "$bin" "$@"
