# @renoa/model-provider

Renoa-owned TypeScript process that maps the provider-neutral model contract to
Anthropic, xAI, OpenCode Go, DeepSeek, OpenRouter, Google Vertex AI, Qwen Token Plan Individual, Meta, and Command Code through Pi's model package
([`@earendil-works/pi-ai`](https://github.com/earendil-works/pi)). Architecture: [`docs/model-provider-v0.md`](../../docs/model-provider-v0.md).
Upstream use and license: [`UPSTREAM.md`](UPSTREAM.md).

## Authenticate

Existing credentials stay in `$HOME/.config/renoa/pi-auth.sqlite`.

```sh
mkdir -p ~/.config/renoa
chmod 700 ~/.config/renoa
export RENOA_MODEL_AUTH_STORE="$HOME/.config/renoa/pi-auth.sqlite"
pnpm install --frozen-lockfile --ignore-scripts
pnpm auth:xai            # SuperGrok device-code OAuth
# printf '%s' "$OPENCODE_API_KEY" | pnpm auth:opencode-go
# printf '%s' "$DEEPSEEK_API_KEY" | pnpm auth:deepseek
# printf '%s' "$ANTHROPIC_API_KEY" | pnpm auth:anthropic
# printf '%s' "$OPENROUTER_API_KEY" | pnpm auth:openrouter
# printf '%s' "$GOOGLE_CLOUD_API_KEY" | GOOGLE_CLOUD_PROJECT=my-project pnpm auth:google-vertex
# printf '%s' "$QWEN_TOKEN_PLAN_API_KEY" | pnpm auth:qwen-token-plan-individual
# printf '%s' "$META_API_KEY" | pnpm auth:meta
# printf '%s' "$CMD_API_KEY" | pnpm auth:command-code
```

Auth CLIs print actionable errors and never print secrets.

## Build and test

```sh
pnpm install --frozen-lockfile --ignore-scripts
pnpm build
pnpm test
```

Tests use loopback fake HTTP servers. They do not need internet or live keys.

## Configure Alpha / ACP

Point Renoa at the compiled entrypoint:

```sh
export RENOA_MODEL_BRIDGE="/absolute/path/to/adapters/model-provider-node/dist/src/main.js"
export RENOA_MODEL_AUTH_STORE="$HOME/.config/renoa/pi-auth.sqlite"
export RENOA_MODEL_PROVIDERS=xai,opencode-go # any of anthropic, xai, opencode-go, deepseek, openrouter, google-vertex, qwen-token-plan-individual, meta, command-code
export RENOA_MODEL_PROVIDER=opencode-go
export RENOA_MODEL=deepseek-v4-pro
```

ACP shows the combined catalog and stores the chosen provider and model with
each session. `RENOA_MODEL_PROVIDER` and `RENOA_MODEL` only choose the default
for a new session. Omit `RENOA_MODEL_PROVIDERS` to enable only that default
provider. OpenCode Go and OpenRouter availability refreshes at catalog
discovery; Renoa keeps a validated last-known-good cache and the bundled catalog
as offline fallbacks.

The process reads `RENOA_MODEL_ACTION` (`catalog` | `describe` | `stream`) from
the Rust host. Do not set it by hand for normal Alpha use.
