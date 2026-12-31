# Renoa model-provider adapter

`@renoa/model-provider` is the Node process that translates Renoa's
provider-neutral model contract into Anthropic, xAI, OpenCode Go, DeepSeek,
OpenRouter, Google Vertex AI, Qwen Token Plan Individual, Meta, and Command Code API calls. The provider protocols and bundled catalogs come from Pi's published
`@earendil-works/pi-ai` package, pinned to an exact version; Renoa owns the
contract mapping, credentials, retry, and request identity around it.

It is not the kernel, the durable loop, compaction, tools, ACP, Waku, or RCP.
Those remain provider-neutral. A future adapter can replace this process if it
speaks the same stdin/stdout protocol and environment contract.

## What it owns

- Anthropic over its API key
- xAI/Grok over OAuth
- OpenCode Go over its API key
- DeepSeek over its API key
- OpenRouter over its API key
- Google Vertex AI over an API key bound to a service account, with its project
- Qwen Token Plan Individual over its API key
- Meta over its API key
- Command Code over its Provider API key
- OpenAI Chat Completions, OpenAI Responses, Anthropic Messages, and Google
  Vertex transports
- one retry policy: Pi's own client retries are off (`maxRetries: 0`)
- the request identity: `User-Agent: renoa/0.1.0` and no attribution headers
- classified, redacted provider failures
- SQLite credential storage compatible with the existing `pi-auth.sqlite` file

## What stays outside it

Provider, surface, and product policy. Session durability, tool execution,
compaction, ACP, Waku, and RCP. The Rust host launches this adapter for
`catalog`, `describe`, and `stream` only. When the compiled `main.js` has a
sibling `worker.js` entrypoint, the Host multiplexes concurrent `catalog`,
`describe`, and `stream` requests over one lazily started, auto-restarting
persistent worker process (`worker.js`), keeping V8 and provider HTTP/TLS
pools warm; custom adapters without a sibling `worker.js` keep using one-shot
invocations of the configured bridge script. A `catalog` call for a provider
with no stored credential returns no models, so an enabled but unconnected
provider never fails discovery for the others.

The Host discovers enabled provider catalogs in parallel. When backed by the
managed `worker.js` adapter, it also caches per-provider catalogs (60 s TTL)
and validated model descriptions (bounded LRU) in memory, invalidated
immediately whenever the bridge file, credential database (including its SQLite
header change counter), or OpenRouter routing file changes on disk; explicit
session catalog refreshes (`refresh_configuration`) and model switches
(`set_model`) bypass and refresh the catalog cache. Opaque custom bridges
without a sibling `worker.js` are not cached across calls.

## Providers and transports

| Provider | Auth | Transports |
| --- | --- | --- |
| Anthropic | API key | Messages at `https://api.anthropic.com`, from the bundled catalog only |
| xAI | OAuth device flow | Responses, as advertised by the bundled catalog |
| OpenCode Go | API key | Official Go transports only: Responses, Chat Completions, Anthropic Messages |
| DeepSeek | API key | Chat Completions at `https://api.deepseek.com`, from the bundled catalog only |
| OpenRouter | API key | Chat Completions at `https://openrouter.ai/api/v1`; Anthropic Messages at `https://openrouter.ai/api` for the bundled Claude entries |
| Google Vertex AI | API key and project | Vertex through Google's SDK, under the key's project and location, from the bundled catalog only |
| Qwen Token Plan Individual | API key | Chat Completions at `https://token-plan.maas.qwencloudapi.com/compatible-mode/v1`, from the bundled catalog |
| Meta | API key | Responses at `https://api.meta.ai/v1`, from the bundled catalog plus `muse-ember-1.1` until Pi lists it there |
| Command Code | API key | Chat Completions at `https://api.commandcode.ai/provider/v1`, from Renoa's pinned catalog (`deepseek/deepseek-v4.1-flash`) |

OpenCode availability comes from its official `/inference/go/v1/models` endpoint.
Limits, modalities, tool support, costs, and reasoning levels come from the
OpenCode-owned `models.dev` catalog. Renoa accepts only known SDK transports,
constructs the destination from fixed trusted URLs, caps both response bodies,
and times out each refresh. Explicit transport corrections keep documented
Anthropic and Responses models off the default Chat Completions route; transport
is never inferred from a model name.

The adapter conditionally revalidates `models.dev` with its ETag and atomically
caches the last complete result beside the credential database. A cached model
whose binding no longer validates, such as one learned on the retired
`/zen/go` route, invalidates that cache file; the next successful refresh
replaces it. The bundled catalog of the pinned Pi package remains available even when the
public inventory omits a previously supported model. Bundled entries are
advertised only when they are chat models on one of the three transports above
and, for OpenCode Go, listed in the documented transport table; image and
classifier entries and models on other APIs, such as OpenCode Go's Google
Generative AI models, are not advertised. Bundled bindings always
win, and the first validated binding learned for a new model is kept stable
across automatic metadata refreshes. Code review, not an unannounced remote
edit, changes an existing runtime binding.

OpenRouter works the same way from its public `/api/v1/models` list: Pi's
bundled OpenRouter catalog is always advertised, and a model Pi does not pin
is added when it is served on Chat Completions, reads and writes text, accepts
tools, and states a context window and output cap; an entry that does not read
as one is skipped without discarding the rest. Its reasoning levels are the efforts OpenRouter lists,
without `off` when reasoning is mandatory. The first binding learned for such a
model is kept and cached; while the list cannot be fetched the cache stands in,
and a model OpenRouter no longer lists is no longer advertised.

An owner may prefer OpenRouter providers per model in `openrouter-routing.json`
beside the credential store, mapping a model id to OpenRouter's provider
preference object, for example
`{"thinkingmachines/inkling-2-small": {"order": ["primeintellect"]}}`. The
adapter reads it on every model call and sends the entry as the request's
`provider` object; it is applied after the binding is fixed, so it never
changes a session's binding. An unreadable file, or an entry for a model
served on Anthropic Messages, which carries no preference here, refuses the
call instead of being ignored.

Alpha resolves the catalog when a session is created or loaded (reusing the
managed-worker cache when fresh and on-disk files are unchanged) and
force-refreshes it on explicit refresh and immediately before selecting a
different model in an open session. Configuration changes
remain excluded while a prompt is active. Existing sessions store
`{provider, model, reasoning}`; each admitted operation freezes the selected
binding in its kernel recovery identity

```text
renoa-model-provider-node/v1/{provider}/{model}/{binding}/reasoning-{level}/max-output-{tokens}
```

An unfinished `pi/...` operation cannot execute through this adapter. There is
no compatibility mapping; the kernel fail-closes with a runtime mismatch.

xAI models use the Responses API with `store: false`, send the kernel level as
`reasoning.effort`, and request encrypted reasoning for replay. Grok 4.5, 4.6,
and 4.7 advertise `low`, `medium`, `high`, and `xhigh`; Grok 4.3 also
advertises `off`, sent as `none`. No xAI model advertises `minimal`.

## Prompt caching

The Host passes its durable Session UUID to the process adapter as
`RENOA_MODEL_SESSION_ID`, outside model messages and runtime compatibility
identity. Provider adapters use it for supported session cache routing;
OpenCode Go receives `x-opencode-session` (every provider gets Renoa's user agent), and the
Responses transport uses the session as `prompt_cache_key`. A restarted process
keeps the same key. Missing session context is cleared at the Host boundary,
not inherited from the launcher. Time observations remain append-only user-turn
context, never a changing system-prompt prefix. Cache hits still depend on the
provider, matching prompt prefixes, and retention; these routing hints do not
guarantee a hit or request extended paid retention. OpenCode Go streaming refuses
a missing or invalid session UUID locally before any HTTP request is dispatched;
direct runtime and bridge callers must provide the durable conversation identity
through `with_session`. Other providers retain optional session context.

## Retry

Retry connection establishment, 408, 429, and 5xx except 501. Never retry
ordinary 4xx. Allow one OAuth refresh-and-retry after a genuine expired-token
401, inside the same 3-attempt budget. Rate limits allow up to 5 attempts,
with 5/10/20/40-second fallback waits plus up to 25% jitter. Other transient
failures retain the 3-attempt budget and short backoff. Honor valid `Retry-After`
seconds or dates without shortening them; stop if the next wait would exceed
the invocation's cumulative 2-minute retry-wait budget. Exhausted rate limits
explain that automatic retries stopped and suggest retrying later or changing
models. These are retries of one model invocation, not a replay of the turn
or previously completed tools. Never retry after assistant text,
reasoning, or tool-call output has been exposed. Never retry a broken
successful stream merely because no visible text arrived. Cancellation aborts
the active request and any backoff immediately. Official SDKs run with
`maxRetries: 0`.

Retry attempts emit structured `retry_attempt` records on the adapter protocol
and into the durable runtime trace. They never enter model context.

## Errors

Every terminal failure preserves, when available: provider, model, category,
safe message, HTTP status, provider code, request ID, Retry-After, attempt
count, nested cause, a bounded redacted `provider_message`, and whether
inference is `known_not_started` or `unknown`.

Missing `inference_outcome` on the wire is malformed and treated as `unknown`.
It is never invented as `known_not_started`.

Failures before any request may have been transmitted can be
`known_not_started`. Once a request may have been sent, reset, timeout, and
cancellation are `unknown` unless the provider proves rejection with HTTP 4xx.
Retryability is separate from that durable certainty.

Google Vertex AI requests currently bypass Renoa's HTTP capture wrapper, so
the adapter does not observe whether a Vertex request left the process. Every
Vertex failure is therefore treated conservatively as possibly dispatched:
`unknown`, never `known_not_started`, and it carries no HTTP status.

Categories: `authentication`, `rate_limited`, `invalid_request`,
`context_window_exceeded`, `network`, `timeout`, `provider_unavailable`,
`protocol`, `stream_interrupted`, `cancelled`, `unknown`.

The concise message reaches ACP. The full redacted diagnostic is written to
Renoa's runtime trace, not into model context. Redaction matches exact
normalized field and header names: credentials, tokens, cookies, secrets, and
signed URL query parameters are removed. Token-budget and rate-limit telemetry
such as `max_tokens`, `max_output_tokens`, `input_tokens`, and
`x-ratelimit-*` is preserved.

## Credentials

Node's built-in SQLite. Default path remains
`$HOME/.config/renoa/pi-auth.sqlite` so existing xAI OAuth and OpenCode keys
keep working. Files are created `0600`. Single-flight refresh holds a
`BEGIN IMMEDIATE` transaction in a dedicated sidecar SQLite database for the
duration of the token request. The sidecar is separate so credential reads and
writes remain available. Waiters never steal from a live holder: a paused
process keeps its transaction, while process death releases the OS lock without
a timeout. Waiters poll until the stored credential rotates or the lock is
free, then compare-and-store. A failed refresh leaves the last valid credential
untouched.

## Configure Renoa Alpha

```sh
pnpm --dir adapters/model-provider-node install --frozen-lockfile --ignore-scripts
pnpm --dir adapters/model-provider-node build
export RENOA_MODEL_BRIDGE="$PWD/adapters/model-provider-node/dist/src/main.js"
export RENOA_MODEL_AUTH_STORE="$HOME/.config/renoa/pi-auth.sqlite"
export RENOA_MODEL_PROVIDERS=xai,opencode-go # any of anthropic, xai, opencode-go, deepseek, openrouter, google-vertex, qwen-token-plan-individual, meta, command-code
export RENOA_MODEL_PROVIDER=opencode-go # default for new ACP sessions
export RENOA_MODEL=deepseek-v4-pro
export RENOA_MODEL_REASONING=high # optional
```

Authenticate with `pnpm --dir adapters/model-provider-node auth:xai`,
`auth:opencode-go`, `auth:deepseek`, `auth:anthropic`, `auth:openrouter`,
`auth:google-vertex` (with `GOOGLE_CLOUD_PROJECT` and an optional
`GOOGLE_CLOUD_LOCATION`, default `global`), `auth:qwen-token-plan-individual`, `auth:meta`, or `auth:command-code`; API keys are read from standard input. The RCP Pi node still uses `RENOA_PI_*` harness settings
and is not this adapter.

`renoa-agent` exposes enabled models as `provider/model` ACP identities. The
qualification is presentation identity only: the Host persists provider and
raw model separately and resolves that exact pair on every later turn and
session reload. The headless `renoa-local` command continues to use the single
provider selected by `RENOA_MODEL_PROVIDER`.
It accepts `RENOA_MCP_ADAPTER`, `RENOA_CODE_MODE_WORKER`, and
`RENOA_MCP_REGISTRY_ADAPTER` for plugin invocation and discovery.

A replacement adapter must implement `catalog`, `describe`, and `stream` over
newline JSON on stdout, consume the same `RENOA_MODEL_*` environment, and
preserve binding IDs as SHA-256 of the advertised model spec JSON. Its
`catalog` returns no models for a provider without a stored credential and
at least one for a provider with one.
Each `catalog` entry also carries the model's validated positive
`context_window_tokens`; the Host pins that value with the active model choice
and ACP uses it only for standard context-usage telemetry. Each successful
`stream` terminal reports normalized input, output, cache-read, and cache-write
tokens when the provider supplied them.
