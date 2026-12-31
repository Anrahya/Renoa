# Renoa local host

`renoa-local` is the first real Host for `renoa-kernel`. It resolves Agent
runtimes from:

- one stored agent definition: its instructions, behavior, exact capability
  selection, and connection bindings, plus workspace `AGENTS.md` rules where
  the agent's stored behavior reads them;
- the `@renoa/model-provider` process adapter for Anthropic, xAI, OpenCode Go, DeepSeek, OpenRouter, Google Vertex AI, and Qwen Token Plan Individual; and
- Renoa's durable model/tool loop and compaction strategy;
- local `read_file`, `edit_file`, `write_file`, `bash`, `grep`, and `find`
  tools; and
- `plugin_search` for compact local plugin discovery, callable MCP previews,
  and exact schema lookup, followed by `tool_execute` for exact references; and
- `plugin_manage` for installation, connection, authorization, and selection.
  External MCP Registry research is an explicit `plugin_search` source backed
  by a replaceable process adapter.

Provider credentials and tool implementations stay outside the kernel.
The host is intentionally all-allowed. Attaching a connection makes its tools
searchable, but no external schema is advertised automatically. The configured
agent uses `plugin_search` and `tool_execute`; those bindings read
committed Host state on each call, so neither a connected surface nor the agent
restarts after a catalog change. Paths are confined to the configured
workspace, but `bash` is unrestricted and this is not a sandbox for untrusted
work.

Model-visible output is bounded: file reads are paginated, `grep` returns at
most 100 matches, `find` returns at most 1,000 paths, and process output keeps
the final 50 KiB or 2,000 lines. Search uses the resolved `rg` executable with
configuration disabled, deterministic ordering, ignore-file handling, and
workspace-relative results. Hidden paths, including `.git`, are intentionally
skipped by `grep` and `find`; unrestricted `bash` remains the explicit escape
hatch. `rg` is therefore a required local executable.

Every built-in tool has a total deadline. Read, edit, write, grep, and find use
120 seconds. Bash defaults to 120 seconds and accepts 1 through 1,800 seconds
per call. Cancellation and deadlines wait until owned work is stopped. Bash,
ripgrep, and model bridge processes run in isolated process groups so their
descendants cannot outlive the call. File writes and edits use synced atomic
replacement; edits reject a concurrent content change.

The architecture and deliberately open permission decisions are recorded in
[`docs/renoa-host-v0.md`](../../docs/renoa-host-v0.md). `LocalHost` and
`AgentSession` are the complete boundary used by ACP; `LocalSession` is the
lower kernel command boundary also used by the headless diagnostic runner.
Live ACP updates come from a presentation-only event observer in the model and
tool adapters; the kernel remains the sole durable execution owner.

The installation home is `~/.renoa` by default; `RENOA_HOME` or an explicit
launch `home` overrides it. `state/host.sqlite3` owns definitions, plugins, MCP
catalogs, and receipts. Immutable packages live in `plugins/<digest>/`, imported
skills in `state/skills/<digest>/`, private remote credentials in `credentials/`,
and agent documents and workspaces in `agents/<id>/`. Each session lives under
`sessions/<id>/`, containing `session.json`, `runtime.jsonl`, `kernel.sqlite3`,
and `trace.sqlite3`. Diagnostics never become model context. See the canonical
Host document for the complete layout and externally supplied credential inputs.

Build the model-provider adapter first:

```sh
pnpm --dir adapters/model-provider-node install --frozen-lockfile --ignore-scripts
pnpm --dir adapters/model-provider-node build
pnpm --dir adapters/mcp-client-node install --frozen-lockfile --ignore-scripts
pnpm --dir adapters/mcp-client-node build
pnpm --dir adapters/mcp-registry-node install --frozen-lockfile --ignore-scripts
pnpm --dir adapters/mcp-registry-node build
```

Enroll provider credentials into an owner-only SQLite file before starting the
host. SuperGrok uses `pnpm --dir adapters/model-provider-node auth:xai`.
OpenCode Go, DeepSeek, Anthropic, OpenRouter, Google Vertex AI, Qwen Token Plan Individual, Meta, and Command Code use the non-echoing piped-key flow (a Vertex key also needs the project it belongs to):

```sh
printf '%s' "$OPENCODE_API_KEY" | pnpm --dir adapters/model-provider-node auth:opencode-go
printf '%s' "$DEEPSEEK_API_KEY" | pnpm --dir adapters/model-provider-node auth:deepseek
printf '%s' "$ANTHROPIC_API_KEY" | pnpm --dir adapters/model-provider-node auth:anthropic
printf '%s' "$OPENROUTER_API_KEY" | pnpm --dir adapters/model-provider-node auth:openrouter
printf '%s' "$GOOGLE_CLOUD_API_KEY" | GOOGLE_CLOUD_PROJECT=my-project pnpm --dir adapters/model-provider-node auth:google-vertex
printf '%s' "$QWEN_TOKEN_PLAN_API_KEY" | pnpm --dir adapters/model-provider-node auth:qwen-token-plan-individual
printf '%s' "$META_API_KEY" | pnpm --dir adapters/model-provider-node auth:meta
printf '%s' "$CMD_API_KEY" | pnpm --dir adapters/model-provider-node auth:command-code
```

Existing `~/.config/renoa/pi-auth.sqlite` files remain the credential store.
The architecture is recorded in
[`docs/model-provider-v0.md`](../../docs/model-provider-v0.md).

Then configure one model and run a turn:

```sh
export RENOA_MODEL_BRIDGE='/absolute/path/to/adapters/model-provider-node/dist/src/main.js'
export RENOA_MODEL_AUTH_STORE='/absolute/path/to/pi-auth.sqlite'
export RENOA_MODEL_PROVIDER='xai' # or anthropic, opencode-go, deepseek, openrouter, google-vertex, qwen-token-plan-individual, meta, command-code
export RENOA_MODEL='grok-4.7'
export RENOA_MODEL_REASONING='high' # optional: off|minimal|low|medium|high|xhigh|max
export RENOA_MCP_ADAPTER='/absolute/path/to/adapters/mcp-client-node/dist/src/main.js'
export RENOA_MCP_REGISTRY_ADAPTER='/absolute/path/to/adapters/mcp-registry-node/dist/src/main.js'

export RENOA_AGENT_ID='<provisioned agent uuid>'

cargo run -p renoa-local -- \
  /absolute/path/to/host-data-directory \
  /absolute/path/to/workspace \
  new \
  'Read the project, make the requested change, and run its build.'
```

The Host data directory is the same root the Host serves, and the agent must
already exist there: provision it with `renoa-host <config.json> provision
<provision.json>`. Surfaces never create agents; they receive explicit agent
ids. The command fails closed when the configured agent is
absent, and model and reasoning remain session settings.

The command prints the stable session ID. Pass that ID instead of `new` to add
the next turn to the same durable conversation. `Ctrl-C` requests ordered
kernel cancellation and waits for active model or process work to stop.

The runner always uses the agent named by `RENOA_AGENT_ID`. Change
`RENOA_MODEL` or `RENOA_MODEL_REASONING` before the next command to change that
operation's model behavior without replacing the session or its history. An
active operation keeps the exact runtime already frozen by the kernel.

When the agent's stored behavior loads project instructions, the Host reads
`AGENTS.md` from the canonical workspace root before every new turn. The file
must be UTF-8, remain inside the workspace after symlink resolution, and fit
within 32 KiB. Oversized rules fail clearly instead of entering the context
partially. The Alpha preset's contract and research record are in
[`docs/renoa-alpha-v1.md`](../../docs/renoa-alpha-v1.md).

Before each newly admitted turn the Host resolves the selected model's context,
output limits, and current project instructions. Session creation and model
selection changes also validate the runtime before acknowledging success.
Authentication is resolved when the first model stream starts. A credential
rejection proven to happen before inference fails the operation clearly and
leaves the session usable; a failure after output starts remains uncertain. The
adapter advertises Pi's pinned catalogs, plus the models OpenCode Go and
OpenRouter list live that Pi does not pin yet. Renoa
validates the provider, API, and endpoint, then pins the exact model record
and includes its SHA-256 identity in the runtime revision. The kernel freezes
that revision with the loop, context configuration, instructions, and
workspace-bound tools before an operation runs. An interrupted operation
therefore fails closed instead of silently changing behavior after restart.

The Host caps model output at 65,536 tokens and enables durable context
checkpoints with explicit headroom. The local token estimate is deliberately
conservative but not treated as exact. An explicit pre-inference provider
context rejection is persisted and forces compaction without replaying the
rejected request.
