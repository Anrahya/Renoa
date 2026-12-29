# Renoa local Host v0

## Purpose

The Renoa Host is the trusted composition layer between surfaces and the
durable kernel. It resolves one durable Agent Instance into the exact runtime
that can execute its next operation.

The Host is not another agent loop and it does not replace the kernel:

```text
surface
   |
   | command and observation
   v
Renoa Host
   |-- resolve model, loop, context, skills, and tools
   |-- supervise the local runtime
   `-- offer one exact Runtime to the kernel
             |
             v
        Renoa Kernel
   durable admission, effects, events, and recovery
```

`renoa-local` is the first Host implementation. The graphical surface remains
the separate Renoa integration fork of Waku and connects through ACP. The
repository-owned Telegram surface calls the same Host API directly; it does not
create another loop or history store. Renoa-specific management uses separate
logical Host operations. The planned browser consumer uses the HTTPS boundary
described below; browser, CLI, and model-facing adapters share domain semantics.

The first concrete coding preset is Renoa Alpha v1, specified in
[`renoa-alpha-v1.md`](renoa-alpha-v1.md). Its stable creation preset identity is
`renoa.coding.alpha.v3`. Alpha is one code-owned creation preset, not a special
Host execution type. Arcee is the first personal-operator preset, with stable
identity `renoa.personal.arcee.v7`; Telegram is only its first surface. A
caller-defined agent uses the explicit creation schema; `renoa.general.v1` is an optional general template.
`renoa.app.v9` seeds the everyday helpers people make in the Android app: plain-spoken
instructions, its own `SOUL.md` from a neutral default, the person's `USER.md`, no
workspace instructions, no native file or shell tools, and automatic compaction of its
one chat at 400,000 input tokens down to 128,000 (allowing checkpoints up to 32,000 tokens); Host plugins such as Git,
skills and agent management stay available, as for every agent. Every agent is
one durable, provider-neutral `AgentDefinition`: identity and creation provenance,
an optional preset id (the creation preset, or the preset a later
`move-to-preset` applied), the complete core operational document, the exact
tool selection, and the exact selected Host connection ids. Creation snapshots
the preset into that definition; runtime resolution never consults a preset again.
[`schemas/agent-definition.schema.json`](schemas/agent-definition.schema.json)
publishes the definition's JSON shape for every surface that reads it. It is
generated from the Rust type, and a test fails when the two differ.

The operational document may carry a `purpose` (what the agent is for, in the
words of whoever made it, the owner or a parent agent: 1 to 1,024 bytes, not
blank, with no control character but newline; an app shows it where a browser
shows the instructions) and an optional `job` (job rules layered after
`<purpose>` without replacing the preset base `instructions`: 1 to `MAX_JOB_BYTES`
bytes derived from `renoa.app.v9`'s post-compaction tail budget (capped at 16 KiB), same plain-text
rules, and rejecting `</job` case-insensitively). An agent without either key omits it, so its stored
creation request replays unchanged.

Each turn composes the system prompt from the stored definition in this order:
the instructions; an `<identity>` block, `Your name is <name>.`, so a rename
reaches the next turn; a `<keeping_posted>` block every agent gets, asking it to
say what it is doing during longer work and to wait for slow things in short
checks rather than one long call, so the person sees how it goes and can steer
it between steps; the `<purpose>` block; the `<job>` block; the agent's
`SOUL.md`; the person's `USER.md`, which renders empty, with the revision of
empty content, until that person has a profile; the `<session_context>` block
the person's plugins add, such as their `MIND.md`; and, when enabled, the
workspace `AGENTS.md`. Because the name is quoted into that block, a name is 1
to 512 bytes on one line with no surrounding whitespace, control character, `<`,
or `>`; creation, rename, and every read of a stored row apply that one rule.

An Arcee agent's stable system rules are part of its stored definition. When
that definition enables the Soul, the Host publishes an owner-editable `SOUL.md`
under `agents/<agent-id>/` in its data directory. The Soul controls the agent's
identity and voice.

`USER.md` belongs to a person, not to an agent. Each RCP principal has one file
at `users/<principal-id>/USER.md`, and every agent that enables the User
document reads the file of the principal whose command started the turn. So two
agents talking to the same person share one profile, and one person never sees
another's. An automation run is a command of the node's `automations` surface,
so it reads the file of the principal that surface is enrolled for, the Host's
owner. A turn with no principal (a Telegram or Slack message, the CLI) has no
`USER.md`, and keeps every tool. A guest's turn has no `USER.md` either. It is
an RCP command whose `author` is `guest`: text a shared surface received from
someone other than its principal. It is admitted with no plugin context, and
every tool call it makes, including a Code Mode step's nested calls, is refused.
The tool definitions stay offered, so a history holding earlier tool calls
stays valid for the provider.

A guest's turn shares its conversation with the owner's. The model still sees
the earlier messages in that task, including the owner's and their tool
results, and the agent's `SOUL.md`, workspace instructions and active skills.
A guest's text stays in the history, so the owner's later turns, which can use
tools, read it too. A person with no file reads as an empty profile. The
first edit creates the file and its private directory, and an edit rejected for
a stale revision creates nothing.

Both files are read for every newly admitted turn. The `agent_documents` tool
replaces one complete document atomically against the revision shown in the
prompt. A stale edit fails without changing the newer file, which keeps
concurrent edits from two agents safe. Existing files are never overwritten
during startup. Neither file changes kernel state or the surface binding.

The agent learns durable facts during ordinary work and may update either
document through `agent_documents` when the evidence is strong enough. `USER.md`
is the person's long-term profile, the facts unlikely to change soon; anything
else worth knowing next time, such as habits and preferences that can shift,
plans, and dated events, goes to their notebook through `memory_note` instead.
Both tools are resident: they sit in the agent's tool list, so the model needs
no search to reach them, and a call is refused while its plugin is off. Startup
does not interrogate the user or invent durable user facts from environment
data.

An Arcee agent's stored definition starts automatic compaction when the exact
projected model input reaches 400,000 tokens. The provider's advertised context
window remains unchanged. Compaction targets a 128,000-token rebuilt request
containing the fixed instructions and tools, a bounded checkpoint (up to 32,000
tokens), and the
latest safe conversation tail. When no safe transcript cut can meet that
target, the planner keeps the smallest safe tail and still respects the real
provider limit. This stored policy follows the agent across surfaces and does
not change Alpha's context policy. A stored trigger past the model's dispatch
limit compacts at that limit instead, with the target kept to three fifths of
it at most, so a trigger written for a large model does not stop the agent on a
smaller one; a policy that fits the model is used as stored.

A conversation has no length limit. Every Host runtime installs the compacting
strategy, so an agent with no stored policy compacts when its projected input
reaches the model's dispatch limit (the window less the output and safety
reserve), and a typed provider rejection of the context starts the same path.
The summary replaces older turns in the model's view only: every message stays
in the session journal and in the RCP task journal. Automatic compaction keeps
the newest turns verbatim within its target, and never splits a tool call from
its result. An on-demand `/compact` summarizes the whole idle conversation and
keeps no tail. A summary is a model request that surfaces never see as an
assistant message. `/compact` is honoured on ACP, Slack (`!compact`), Telegram
and, through the RCP node, on every surface that sends the owner's text: Discord,
the Control Room and apps. The node treats a command from the principal that is
exactly `/compact` as that control, ends it with one notice as its only
assistant message (one wording when it wrote a new summary, another when there
was nothing new to summarize), and ends `/compact` followed by more words as failed before
it opens a session. A guest's `/compact` is an ordinary message. What a long
conversation costs to read is tracked in #125.

The Arcee preset also stores the OpenCode Go provider restriction in the
agent's own definition. This is agent policy, not Telegram policy: every
surface that opens a session for that agent sees the same provider boundary.
The selected OpenCode Go model and reasoning level remain session configuration
and may change between operations. Host launch configuration may set the
initial reasoning level for new sessions; saved sessions keep their own
acknowledged model and reasoning selection.

The product direction for portable packages, external integrations,
connections, agent selection, and agent-driven capability changes is recorded
in [`renoa-extensions-north-star.md`](renoa-extensions-north-star.md). That
document does not override this Host boundary or prematurely settle the open
v0 storage, permission, and management contracts below.

The first direct external-tool boundary is specified in
[`renoa-mcp-v0.md`](renoa-mcp-v0.md). It resolves MCP tools through the existing
Host and `AgentToolBinding` path rather than adding a parallel runtime.

## What lives where

The same component has three distinct states:

```text
Capability library      installed pieces available to the Host
Agent definition        the durable identity, operational document, exact
                        tool selection, and selected connections of one agent
Resolved runtime        exact bound pieces for one kernel operation
```

The Host owns the capability library, agent definitions, runtime resolution,
provider configuration, credentials, workspace bindings, and future policy. The
kernel owns Agent and Session identity, command admission, operation state,
semantic events, effect safety, checkpoints, and the frozen `RuntimeManifest`.

The kernel stores compatibility identities and revisions for selected pieces.
It does not store or interpret provider, tool, skill, workspace, or product
configuration.

### Reuse within one Host

A Host is identified by its durable data root and Host UUID, not by a surface
process. Several local surface processes may open that same root under the same
OS identity and compatible Renoa build. They share installed plugin revisions,
MCP connection identities and credential resolution, agent connection
selections, and immutable skill files. Each kernel session still has one
exclusive execution owner. An unrelated data root is a separate Host even on
the same machine.

`plugin_manage list` inventories the Host's packages and connections and
reports whether each connection is enabled for the calling agent. `enable`
attaches an existing connection without reinstallation, rediscovery, or another
credential ceremony. Every session of that agent sees the same attachment.
A different agent selects the connection explicitly; availability in the Host
library does not automatically expose every tool to every definition.

To activate an installed package, call `add` with
`source: {"kind": "installed", "package_digest": "<digest from list>"}`.
The Host verifies that exact installed revision and attaches its supported
skills to the agent and restores retained account selections without needing
the original source directory or a network registry. A new MCP connection
remains an explicit separate operation. Whole-plugin `deactivate` and
`enable_plugin` gate future skills and all selected accounts; `replace_plugin`
changes the selected revision with a current-digest check. Missing or corrupt revisions fail rather than
being downloaded or substituted.

Global skills are discoverable by each agent through the configured global
source; workspace skills keep their workspace scope. Loading a skill pins its
exact revision to that session. Sharing the library does not share conversation
history or silently activate another session's instructions. Cross-machine Host
access and credential sharing between distinct Hosts remain separate work.

### Composition and management boundaries

The personal-system direction below guides the control-panel implementation.
Authenticated browser observation and owner automation enablement exist; general
agent editing and delegation remain future work. Host ownership is a logical boundary, not a requirement that one
object, executable, or crate implement every subsystem. A laptop and a VPS are
deployment choices. Preserving a Host across machine replacement requires its
durable identity, records, and credential material; a hostname is not its identity.

Keep responsibility with the component that implements the behavior:

- Identity authenticates a caller. Host authorization binds that caller to an
  exact Host and allowed operations. Neither component runs agents.
- Host composition selects existing provider, loop, context, tool, credential,
  workspace, and execution components. Their implementations remain outside the
  Host-control relay, and provider and surface policy remain outside the kernel.
- Domain operations own their validation, transactions, and durable receipts.
  Automations retain scheduling semantics. The node's Host-control table delegates to those operations rather than reimplementing them.
- Observation projects committed metadata independently of runtime construction.
  Inspection and configuration changes that do not execute work must not require
  model discovery, valid provider credentials, or acquisition of session ownership.
- Browser, CLI, and model-facing tools adapt the same application operations.
  They do not access each other's UI or own alternate scheduling or agent stores.
  RCP continues to own task continuity; its coordinator does not depend on the
  local Host implementation to assemble agents or interpret Host inventory.

Use concrete modules in the current implementation. Extract a component when a
real consumer or enforceable dependency boundary requires it; do not introduce a
generic service bus, universal component trait, or a second competing Host. One
deployment may compose multiple modules in one process. Process separation is
needed where execution or credential isolation requires it, not merely to make a
module appear independent.

Host management is a built-in capability selectable for an agent, not a special
kind of agent or a dependency on shell access. Its tools bind caller identity in
the trusted runtime; a model-supplied agent ID is never proof of authority. The
CLI is another optional adapter and may be run on the Host machine or, after
device enrollment is implemented, remotely. The owner identity exists before
any agent. A personal operator receives explicit management authority and can
be replaced; being the first agent, the Host's main agent, or creating a child
grants no implicit root authority. Human management must not impersonate Arcee to reuse an agent API.

Future agent editing selects supported installed components and persists that
selection before runtime assembly. Installing a capability, selecting it for an
agent, and resolving it for an operation remain separate. A surface binding is
optional and independent of the definition: schedules or delegated work may
target an agent without a chat channel. This direction does not promise
arbitrary hot loading of Rust implementations or make existing built-in presets
editable. Future delegation needs durable assignments and result references
outside the orchestrator's transcript. Add those contracts only with their
execution consumer.

### Personal control-panel boundary

The first browser consumer targets the existing shared Host through same-origin
HTTPS calls under `/v1/host`. The coordinator authenticates them with direct
browser pairing and passkey verification, keeping the remembered session separate
from RCP's one-use WebSocket tickets, and relays each call over the node's
existing link to the node that serves the Host. The verified principal is the
node's recorded owner; no other principal's call is relayed. Remembered sessions
must be revocable; cookies must be secure and HTTP-only, and state changes must
check request origin and protect against cross-site request forgery. The
coordinator must not acquire a dependency on Host runtime construction: it
interprets no Host operation. A browser-provided Host ID, path, or actor ID cannot
choose another data root or substitute an authenticated identity.

The initial overview uses `HostObserver`. It shows recorded work, attention, schedules,
agents, and installed capabilities with progressive disclosure. It must preserve
the observation qualifications below, including unknown worker liveness. Display refresh time and stale/error
states. Start with refreshable HTTP snapshots; do not add another event journal
or infer an event sequence from differences between snapshots. Surface health,
effective runtime tools, and other details need their own evidence before display.

The coordinator serves the built panel from its own origin, beside the API, so
the panel, its session cookie and its calls share one origin. The node answers
each relayed call from the Host's own records; with model configuration it starts
catalog/describe requests to validate creation. `GET /v1/host/access` reveals
only the public login identifier of the owner when exactly one principal owns
enrolled nodes. `GET /v1/host` requires that authenticated owner. The node pins
the Host UUID it opened and refuses a replaced Host even at the same storage path.
When no node serves the Host the panel is told so, and the owner's browser retries.

The browser retries unavailable services and network failures, keeping the last
snapshot explicitly stale. Only rejected credentials clear the view. Its remembered
session lives in identity storage, with a secure HTTP-only same-site cookie and a
180-day lifetime renewed during use; neither source IP nor a process-local secret
binds the login. The lifetime is not a promise of permanent access: explicit
revocation, cookie deletion, expiry or loss of identity storage requires signing in.
Different browsers enroll/sign in once each. Slack and other native surfaces keep
their existing credentials; they do not run browser passkey ceremonies.
Direct Host-code pairing is the default for browsers without a passkey provider;
passkeys remain optional. Both authenticate the same configured human owner. Their
admission and retry rules live in [identity-v0.md](identity-v0.md), independently
of Host assembly and surface adapters.

`HostAutomationControl` exposes owner pause/resume without constructing an execution
Host. `POST /v1/host/automations/{automation_id}/enabled` adapts that domain operation;
the browser exposes it beside the schedule on both Work and agent detail. The trusted adapter supplies the
authenticated principal separately from JSON input. Each write requires the
owner's cookie and exactly one matching `Origin` header. The coordinator's
configured passkey origin is that origin; forwarded headers cannot select it.

The JSON request contains `operation_id` (a fresh UUID for each logical change),
`expected_revision`, and the desired `enabled` boolean. The server rejects unknown
fields and bodies over 4 KiB. It persists the automation change and owner receipt in
one transaction before acknowledging. An identical retry, including after restart,
returns the original receipt even if another edit has since occurred. Reusing an
operation ID with different input or applying a stale revision returns 409. The
response contains the operation ID, automation ID, committed revision, enabled state,
and next due time; it excludes the standing prompt. Read a new Host snapshot for
current state rather than treating a historical receipt as the latest revision.

The automation domain retains scheduling semantics and agent restrictions. Pausing
prevents future admissions, not completion of already-admitted work. Resuming a
cron schedule chooses its next occurrence after the resume time in its named
timezone. Resuming an expired one-time schedule
returns 422 and needs a new future date through the existing agent editing path.
Deleted automations return 404; replaying an older receipt cannot restore them.
Host identity is checked inside the mutation transaction, including on replay.
Owner receipts remain distinct from agent receipts and cannot grant agent tools
owner authority. Definition editing and delegation remain separate from this operation.

### Network Secrets and the loopback egress proxy

Owners can store write-only Network Secrets through three authenticated Host
control routes: `GET /v1/host/secrets` returns `{ "secrets": [metadata...] }`;
`POST /v1/host/secrets` accepts `operation_id`, `name`, `secret_value`,
`allowed_hosts`, `auth_format`, and `placeholder_env_var` and returns the
created metadata; `DELETE /v1/host/secrets/{id}` returns `{ "id": "...",
"deleted": true|false }`. Metadata contains `id`, `name`, `allowed_hosts`,
`auth_format`, `placeholder_env_var`, `created_at_ms`, and `updated_at_ms`;
neither `secret_value` nor the generated placeholder value is ever returned by
any route. Repeating a `POST` with the same `operation_id` and identical
logical fields returns the existing metadata; reusing that `operation_id` with
different fields returns 409 `operation_reused`, and another active secret
with the same `placeholder_env_var` returns 409
`placeholder_env_var_conflict`. Malformed bodies, unknown fields, malformed
UUIDs, empty `allowed_hosts`, and invalid or reserved fields return 400 or
422; wrong methods return 405. The vault is the owner-only
`credentials/network-secrets.json` file (mode `0600` in the private
`credentials/` directory), written atomically only after every field and
uniqueness check passes. A rejected operation writes no vault file or
temporary file.

`allowed_hosts` is fail-closed: at least one rule and at most 32 are required.
Each rule is normalized by trimming and ASCII lowercasing and must be an exact
valid DNS hostname, an exact IPv4 or IPv6 literal, or a single wildcard
`*.example.com`. A wildcard requires at least two domain labels after `*.` and
matches only hosts with one or more non-empty labels before that suffix; it
never matches the bare domain, a look-alike such as `evilexample.com`, another
wildcard, or an IP literal. A wildcard is a suffix match, not a public-suffix
check: `*.co.uk` covers every `*.co.uk` host, so scope wildcards to the
registrable domain you trust, such as `*.example.co.uk`. Schemes, ports, paths,
whitespace, control characters, empty labels, leading/trailing dots, and
leading/trailing hyphens are refused. `placeholder_env_var` must match
`^[A-Z_][A-Z0-9_]{0,127}$` and cannot shadow OS, proxy, CA, build, or `RENOA_*`
variables. `auth_format` is `bearer`, `basic`, a custom HTTP header (excluding
framing, proxy, and cookie headers), or a query parameter; the secret value
cannot contain CR, LF, or NUL.

When at least one secret exists the Host owns one loopback-only proxy bound to
`127.0.0.1:0` with bounded active connections. Each `bash` and background
`bash` child receives each secret's generated
`renoa_secret_<32 lowercase hex>` placeholder in its configured environment
variable, `HTTP_PROXY`/`HTTPS_PROXY` (and lowercase forms), `NO_PROXY`, and the
combined CA bundle path in `SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`,
`REQUESTS_CA_BUNDLE`, and `CURL_CA_BUNDLE`. The real secret value is never
placed in child environments. A fresh ephemeral P-256 root CA is generated per
proxy lifetime with a 365-day validity: its private key stays only in process
memory, while the public combined system-plus-ephemeral CA bundle is written
atomically to `state/network-secrets-ca-<uuid>.pem` (mode `0644`) and only that
proxy's own file is removed on shutdown or drop. Leaf certificates are
short-lived and cached per host; a cached leaf within one hour of expiry is
regenerated, and a leaf never outlives the root CA. If the system CA file is
absent or unreadable, the bundle falls back to the compiled-in trusted roots
plus the ephemeral root.

The proxy is selective and only substitutes secrets on verified TLS. Plain
HTTP proxy requests must have a valid absolute `http://` target whose host and
port agree with the single `Host` header, but they are forwarded untouched
with any placeholder kept as-is; real secret material is never injected over
cleartext. HTTPS `CONNECT` is decided by the target host: if no configured
secret lists a matching `allowed_hosts` rule, the proxy opens a raw TCP tunnel
and copies bytes without terminating TLS, so the client keeps its own
certificate validation and the placeholder remains useless to that host. Only
when a secret's `allowed_hosts` matches the `CONNECT` host does the proxy
terminate TLS with a freshly signed short-lived leaf certificate for that host.
TLS SNI must match the `CONNECT` host (a DNS `CONNECT` host requires SNI; an IP
host accepts its standard absent SNI); an SNI mismatch aborts the TLS handshake
before any HTTP request. Inside the tunnel, every HTTP/1.1 request (including
keep-alive requests) must carry a `Host` header matching the `CONNECT` host and
port, and an absolute-form request URI must also name that same host and
effective port; a mismatch returns HTTP 403 before any swap or upstream
request. Matching placeholders are then swapped according to `auth_format` on
the way upstream; placeholders in other headers, query keys, or bodies are not
swapped.

When at least one placeholder was substituted, the upstream request is sent
with `Accept-Encoding: identity`, and a response carrying any non-identity
`Content-Encoding` is refused with HTTP 502 ("refused compressed response for
secret-injected request") without passing the compressed body on. Upstream
connections are verified TLS and never follow redirects, so a redirect from an
allowed host to another host is returned to the client rather than replayed
with the real secret. Real secret values are scrubbed, in raw, percent-encoded,
and JSON-escaped forms, from proxy error messages and from upstream response
headers and bodies before reaching the client; a replacement string is chosen
only if it does not itself contain an active secret. Foreground `bash` scrubs
captured stdout and stderr tails before rendering them. Background `bash`
children also receive only placeholders in their environment, but their
`.renoa-jobs/*.log` file is written directly by the child process and is not
live-stream scrubbed; treat a background job log as child-written output.

This is a single-user VPS privilege boundary, not multi-tenant isolation.
Keeping real values out of child environments and model transcripts prevents
ordinary commands, curl traces, and prompt-injected output from revealing them,
and the proxy prevents a placeholder from being swapped for a disallowed host.
A child process runs as the same Unix user as the Host and could still read an
owner-only file if it deliberately targeted the vault; full OS-level isolation
of the vault requires running the proxy/Host under a separate UID or a
systemd `LoadCredential` boundary. The proxy also only intercepts traffic from
programs that honor the injected proxy and CA environment; a program that
bypasses them still has no real secret unless it obtains the vault file.

`HostAutomationControl::run_now` is the owner's `run_now`, and
`POST /v1/host/automations/{automation_id}/run` adapts it with
`{operation_id}`: the operation ID becomes the run's identity, so an identical
retry returns the original receipt and admits nothing more. It runs a paused
automation too. A second run while one is admitted and unfinished returns 409
`run_in_progress`; a deleted automation returns 404. The receipt has the same
shape as a pause's.

### While you were away

The Host keeps a feed of what happened for its owner, so an app's Home can show
it in one call: `host_feed_items`, newest first by an `AUTOINCREMENT` sequence
that is never reused. An item has a `kind` (`ask`, `update`, `result`,
`problem` or `ability`), the agent it is about, a `title` of at most 120
characters and a `body` of at most 240, an `action` (`reply`, `open`, `retry`
or `turn_off`) on a `subject_id`, an `urgency` (`whenever`, `soon` or `now`),
an ask's `choices`, its creation time, and the time it was done. A `problem`
is `soon`; an `ask` or an `update` has the urgency its agent chose; every
other item is `whenever`.
Every item commits in the transaction that records the fact it reports, so a
crash leaves both or neither and a rejected change leaves no item. Its identity
derives from its kind and source, and producers insert once, so a replay
converges on one item and takes no sequence. RCP carries none of it.

The Host writes three kinds from fixed templates holding only an automation's
name or a plugin's display name. A run's error text, a tool name and a digest
never reach an item, but the names are written by agents and plugin authors,
so a name can hold anything a name may; the agent's name is read when
listing, so a rename shows. A failed, skipped or coordinator-refused run of an
agent's automation opens a `problem` (`retry`, on the automation) unless the
automation already has an open one, so a failure streak is reported once and
a failure after the owner dismissed its problem is reported again; a succeeded
run marks the automation's open problem done. A succeeded run that
landed in the automation's own task writes a `result` (`open`, on the run) and
removes the automation's previous one, so each automation has one result, unread
again on each run; a result in a conversation is already there and writes
none. The node, which chose the task, reports where the run landed. A plugin's
trigger runs write nothing, a `renoa.memory` reminder's included: a failed
reminder is retried once and then left for the Dream, not handed to the
owner. An agent turning a plugin on for itself writes an
`ability` (`turn_off`, on the plugin): `plugin_manage` activating or enabling
a package plugin, enabling a compiled one it had turned off, or selecting an
account whose selection creates the plugin's activation. A replacement writes
one only when the plugin it replaces was turned off. A selection the owner or
the agent's creator made, at creation or later, writes none, and neither do a
replacement of a plugin that was on, deactivation and disconnection. Every write of an agent's package
activations goes through one function, and a test fails on a write anywhere
else. `ask_owner` and `notify_owner` write `ask` (`reply`) and `update`
(`open`) items on the Host session they were called in; see "Reaching the
owner". Nothing is backfilled: runs and activations recorded before schema 46
make no items, and items stored before schema 48 are `whenever`. Schema 49
records when each item's wake was acknowledged; see "Reaching the owner".

Three relayed owner operations read it. `GET /v1/host/feed`, and
`GET /v1/host/feed/before/{sequence}` for older pages, return
`{today, unread, seen_through, items, next_before}`: at most 50 items, each
`{id, sequence, kind, agent {id, name}, title, body, at_ms, done, action,
subject_id, urgency, choices}`, and `next_before` null on the oldest page. The
node names the RCP task of an `ask` or `update` in its `subject_id`, so a
client answers an ask by submitting to that task; a session no task of the
node runs keeps its Host session id. The page size is fixed
because the relay carries no query. `POST /v1/host/feed/seen` with `{through}`
raises the owner's one `seen_through` to the larger of the two and returns
`{seen_through, unread}`; a value above the newest sequence the feed has handed
out, pruned or not, returns 422 `ahead_of_feed` naming both. `seen_through`
only rises, so devices and retries converge; `unread` counts the open items
above it, and seeing an item does not resolve it.
`POST /v1/host/feed/items/{id}/dismissal` marks an item done once and returns
it; repeating it changes nothing, and an unknown id returns 404 naming it. An
app runs an item's action through the operation that owns it and then dismisses
it; a crash between leaves an open item.

`today` is the sentence in `host_today`, which the catalog holds only as one
line of 1 to 140 characters with the sequence it was written through, while no
open `ask` or `problem` is newer than that sequence; otherwise it is the Host's
line from the count of open items that need the owner ("2 things need you.",
or "All quiet."). `set_today` writes a sentence on direct owner turns of the
Host's main agent (when `host_memory_conversations` names that single owner)
or during any agent's own heartbeat run (see "Reaching the owner"); it stands
through the newest sequence the feed held when it was written.

An item is kept 30 days from its creation, and the feed keeps its newest 200;
an open item that needs the owner, an `ask` or a `problem`, is exempt from
both. Both rules run on the scheduler heartbeat, after it records the beat,
in one transaction with run retention; each removal logs `feed_items_pruned`
with a count and a reason, and a failure removes nothing, logs
`retention_failed` and leaves the beat recorded. A run's
removal removes the result about it, and purging a deleted automation removes
its items, counted in `automation_runs_pruned` and `automation_purged`.

### Reaching the owner

The compiled plugin `renoa.owner` ("Reach you") keeps `ask_owner`,
`notify_owner`, `set_today`, `share_file` and `stop_sharing` resident in every
agent's tool list, and also contributes non-resident `site_manage` and
`app_manage` (discoverable through `plugin_search` and executed through
`tool_execute` or Code Mode), also while
the owner has turned it off for the agent, when each call is refused with
"nothing was sent". A guest's turn refuses them as it refuses every tool. Both take a flat
object and a required `urgency`: `ask_owner` a `question` of at most 240
characters and 2 to 6 optional `choices` of at most 40, `notify_owner` a
`message` of at most 240. A refused call names the field, what was sent and
what is expected, and shows a correct call.

A call writes its one feed item in one transaction, under an identity derived
from its session, command and call, so a replay rewrites nothing and both
tools are safe to replay; an item that cannot be saved is an error the model
reads, and the turn goes on. `ask_owner` also ends the turn: its result
carries the question, with its choices as a `- ` list, as the turn's closing
message (see the agent loop's closing results), so every surface shows the
question as the reply and an automation's run records it as its output. A
later call in the same response is not run. The next new message on that
session from a person the Host knows, through any surface that identifies
them, marks the asks made there before it done once the turn it starts
settles; a guest's message, another agent's, an unidentified sender's and an
automation run answer nothing. A mark that fails is logged as
`owner_asks_unanswered`, and the person's next message closes it. Deleting a
conversation removes the asks and updates made in it.
`notify_owner` does not end the turn.

`share_file` takes a `path` in the agent's workspace and shares that file with
the person the turn talks to, or with whoever is signed in to the Host when the
turn has no person. It refuses a path that leaves the workspace, a folder, a
missing file and a file over 25 MiB, the most a person may upload, and stores
nothing then. The share is one row of `host_shares` (schema 53, an agent-owned
table): the agent, the person, the canonical workspace and the file's path in
it, never its bytes. Sharing the same file again returns the same share, so the
tool is safe to replay. Its result gives the link the model puts in its reply,
`[name](/s/{share})`, relative so each surface opens it against the Renoa it
signed in to: the coordinator serves `/s/{share}` to a browser signed in to the
Host, and an app opens it with a one-time link from `share_link`
(`rcp-json-ws-v0.md`, "Shared files"). A shared page is served under
`Content-Security-Policy: sandbox allow-scripts; frame-ancestors 'self'` and a
shared PDF under `frame-ancestors 'self'`, so a share scripts only in an opaque
origin and only the coordinator's own origin may frame it. `stop_sharing` takes the same `path`, also for a file already
gone, and removes the row; a later share of that file gets a new link.

`site_manage` accepts `action` (`publish`, `list`, or `unpublish`), plus
`name` (1 to 63 lowercase ASCII letters, digits, or hyphens, starting and
ending with a letter or digit; required for `publish` and `unpublish`) and
`folder` (a workspace-relative directory without symlinks or escaping the
workspace; required for `publish`). Every action is refused, and nothing is
copied, while the node runs no site gateway (`siteGateway` in the node's
config, `deploy/README.md`). `publish` validates and copies the tree into an
immutable snapshot under `state/sites/<snapshot_id>/`, opening every entry
through its parent without following a link, and refusing empty folders,
symbolic links, anything but files and folders, more than 512 files and
folders, or more than 1 GiB in all. It syncs the snapshot to disk, then
atomically records or replaces the row in `host_sites` (schema 55, an
agent-owned table) for the caller's principal (or unowned if none), removes
the superseded snapshot directory, and returns
`[name](<gateway origin>/sites/{name}/)`. A refused publish leaves no snapshot
or row. Workspace edits after `publish` do not affect the live snapshot;
republishing replaces it atomically. A site a person published is theirs: no
one else can replace or unpublish it, and a publish over it is refused before
anything is copied. A site published by a turn with no person is anyone's to
replace or unpublish, and stays unowned. As the node starts, before anything
publishes, it removes whatever under `state/sites/` no row names: staging a
crash left, a superseded snapshot whose removal failed, and the snapshots of a
deleted agent's sites.

The node's site gateway serves every published site from its snapshot on disk,
on a loopback address the owner reaches through Tailscale Serve, with no
sign-in: `/sites/{name}` redirects (`308`) to `/sites/{name}/`, a path ending
in `/` serves that folder's `index.html`, the root of a site without one serves
an escaped list of its files, and any other path serves that file with byte
ranges. A path with an empty, `.` or `..` segment, a symbolic link, or no such
file is `404`. It also reverse-proxies HTTP and WebSocket live apps at `/apps/{name}/`: `/apps/{name}`
redirects (`308`) to `/apps/{name}/`, stopped apps wake on demand and wait up to
15 seconds for an HTTP answer on `127.0.0.1:$PORT`, and responses stream back
with `X-Forwarded-Prefix`, `X-Forwarded-Host`, `X-Forwarded-Proto`, and root-relative or loopback `Location`
headers rewritten under `/apps/{name}` (rejecting `.`, `..`, `//`, `\`, control
bytes, and encoded delimiters as `404`; capping request bodies at 64 MiB;
stripping hop-by-hop headers, client `X-Forwarded-*` headers, and `__Host-renoa_*`
cookies while refusing upstream `Set-Cookie` headers with that prefix as `502`;
and returning sanitized `502` responses without internal paths or logs). The gateway is not the
coordinator's origin and sets no credential, so a site's or app's scripts reach
nothing of Renoa's while nothing on the same tailnet hostname signs the owner in
to Renoa (cookies are not kept apart by port); sites and live apps share the
gateway's one origin with each other. `/sites/` and `/apps/` responses carry a
dedicated `Content-Security-Policy: frame-ancestors <origin>` header on every
gateway response (including redirects, errors and router-generated `405`
refusals), where `<origin>` is derived strictly from the node's configured
coordinator endpoint (`wss://` becomes `https://`, `ws://` becomes `http://`,
bare lowercased authority with valid host labels or IP literals only); an
absent or invalid endpoint falls back to `frame-ancestors 'none'`. The header
is appended beside any `Content-Security-Policy` an upstream app already set,
so browsers enforce the intersection and the app's own policy is never modified
or weakened.

`app_manage` accepts `action` (`start`, `stop`, `restart`, `status`, or `logs`),
`name` (same rules as `site_manage`), `folder` (workspace-relative real subdirectory inside
the workspace without traversing symlinks, refusing `.`; required for `start`), and `command`
(shell command written to `command.sh` and executed inside `/app`; required for `start`). Every `app_manage`
action refuses without creating state when the node runs no site gateway. Each app
is recorded in `host_apps` (schema 56, an agent-owned table) with a reserved
loopback port (`20000..=29999`), owns its folder plus private `state/apps/<app_id>/`
(`scratch/`, which a start refuses once it holds over 256 MiB, and a bounded 1 MiB `app.log`), and runs outside `renoa-node` under `systemd-run --user`
in `renoa-apps.slice` (`MemoryMax=2G`, `TasksMax=1024`; per-unit `MemoryMax=512M`, `MemorySwapMax=0`, `CPUQuota=100%`, `TasksMax=128`, restarting on failure up to 3 starts in 15
seconds before marking `failed`, with at most `MAX_RUNNING_APPS = 4` concurrent apps).
The unit runs `runner.py` under `/usr/bin/python3`, which starts the command in `/usr/bin/bwrap` (`--unshare-all --remount-ro /`
to isolate filesystem, mounts, network, PID, IPC, UTS, and environment, with minimal synthetic `/etc` omitting host `/etc/passwd` and `/etc/shadow`, read-only host OS binaries/libraries, only the app folder at `/app`
and `scratch/` at `/tmp` writable and mounted by descriptor so the app inherits none, `HOST=BIND=HOSTNAME=127.0.0.1`, `PORT`, and
`BASE_PATH=/apps/{name}`). `/usr/bin/slirp4netns` (`--disable-host-loopback --enable-seccomp`) gives the sandbox outbound networking, and before the command runs
the runner's bridge joins the sandbox's namespaces and adds unreachable routes for `10.0.0.0/8` (slirp's own `10.0.2.0/24` stays reachable),
`100.64.0.0/10`, `169.254.0.0/16`, `172.16.0.0/12`, `192.168.0.0/16`, and every IPv4 address the host holds, so an app reaches the public internet
but not the host, its LAN, or tailnet devices. The runner binds host `127.0.0.1:$PORT` once the app accepts connections on its own loopback port
(on `127.0.0.1` or any address) and passes each accepted connection to the bridge over `SCM_RIGHTS`; the bridge relays at most 256 at once,
closing the rest, stops reading a side while 64 KiB wait for its peer, and closes a connection idle for `IDLE_TIMEOUT`. Startup verifies through host socket ownership in `/proc/net/tcp{,6}`
that the unit's cgroup holds `127.0.0.1:$PORT` and that it answers HTTP, staging changes and cleaning up any new row,
runtime directory, or transient unit if validation fails (preserving a running app if a `start` update fails). Active apps stop
automatically after 30 minutes without gateway traffic (`IDLE_TIMEOUT`); a WebSocket with no data message either way for that long is closed (pings do not count), and the gateway
holds at most 64 open WebSockets and, across all apps, 64 requests, each from its arrival through its body and any wake until its response headers arrive, answering 503 beyond them. Apps
reconcile across `renoa-node` restarts without interrupting live processes: before serving, the node removes runtime directories no app names,
then re-checks each app under its lock and stops units no app owns.

An agent's heartbeat is `renoa.owner`'s trigger: a steady check-in at
minute 0 every `heartbeat_hours` across the agent's waking hours (in its
`renoa.time` zone, or the notebook zone when `renoa.memory` is active), falling
back to UTC for a zone without an IANA name, plus an optional one-shot idle
check-in `idle_check_minutes` after the owner's last message in a single-principal
conversation. The setting is `renoa.owner`'s,
`{"heartbeat_hours": n, "idle_check_minutes": m, "quiet_hours": "auto" | "off" | {"start_hour": h1, "end_hour": h2}}`
with `n` from 0 to 24, `m` from 0 to 240 (0 turns idle check off), and
`quiet_hours` defaulting to `"auto"` (`start_hour` and `end_hour` distinct
integers in `0..=23`). Under `"auto"`, the Host records 1-minute-coalesced UTC
owner activity buckets in `host_owner_activity` (schema 62, 21-day retention)
from direct messages to the main agent and feed `see`/`dismiss` state changes,
and infers the quietest 8-hour local window once at least 4 distinct active days
and 16 buckets fall in the trailing 14 days (falling back to 22:00–08:00 for
heartbeat scheduling before then). Turning `renoa.owner` off disables quiet-hours
wake holding as well as heartbeats. A 90-minute live-awake override treats the
owner as awake while actively interacting even inside quiet hours. For the main
agent, when unset it defaults to every 3 hours with a 30-minute idle check-in;
for other agents it defaults to off until the owner sets it with
`PUT /v1/host/agents/{id}/heartbeat` (`{operation_id, heartbeat_hours}`, which
returns `{heartbeat_hours}`, as `GET` does, preserving `idle_check_minutes` and
`quiet_hours`), or the agent sets it with `plugin_manage`. No heartbeat runs
while the plugin is off for the agent; the scheduler converges a change before
it next admits a run, and keeps a heartbeat it no longer wants disabled. Like
`renoa.memory`'s triggers, a heartbeat runs inside the Host (`HOST_RUN`) as a
background turn rather than through the coordinator, targeting the agent's
latest single-principal `renoa.memory` conversation when one exists (and an
isolated session otherwise). Steady heartbeats skip during quiet hours unless
the live-awake override applies, and receive a bounded read-only
`<active_watches>` digest of armed Code Mode watches, recurring automations,
follow-ups, and 24-hour run outcomes (no duplicate watchlist store). Pending
`next_session` (`notify`) nudges are budgeted and decayed via
`host_memory_nudge_state` (schema 62): at most 1 per fresh human return and 2
per local day, expiring untimed nudges after 14 days from first sight or 4
separate surfaced days without action. On heartbeats, only nudges explicitly
handled or dismissed via `memory_nudge` count against the daily budget (silent
or unrelated `notify_owner` heartbeats do not), and `first_seen_ms`
initialization and expiry run when a clean heartbeat finishes. Its raw prompt
and tool steps stay out of the chat surface and collapse in later LLM context
to a compact receipt (or nothing on a no-op), and incoming owner activity
preempts an in-flight heartbeat cleanly. An agent whose settings cannot be
read, such as a zone the Host no longer knows, has no heartbeat and is logged
as `heartbeat_unschedulable`. It makes no feed item of its own, as no plugin's
run does: only what its `notify_owner` and `ask_owner` calls write reaches the
owner. `set_today` takes one `sentence`, one line of at most 140 characters,
and works on direct turns of the single known owner on the Host's main agent
(failing closed when zero or multiple principals exist in
`host_memory_conversations`, on peer/unidentified/guest turns, and on
non-heartbeat automations) or during the calling agent's own heartbeat
(recognized by the run's id being the command's); other turns are refused.
The scheduler's liveness heartbeat is a different thing.

An open item whose urgency is `soon` or `now` is owed a wake of the owner's
phone; `whenever` never wakes it, and an item answered or dismissed first is
owed nothing. During quiet hours (when not overridden by recent owner activity),
`HostFeed::owed_wakes` holds `soon` items until the owner wakes up while letting
`now` ring through immediately; under `"auto"` before enough activity history
accumulates, `soon` items are not held. Once awake, any `soon` item already
covered by `seen_through` is skipped. The node that serves the Host reads the
owed items every second,
oldest first, and asks the coordinator for each with `request_wake` under the
item's id, `now` as a ring and `soon` as the wake a reply sends. The Android
app shows a ring at once; Home lists the feed, read when the app connects and
on each roster check, so a `soon` item shows once the owner opens the app; the
wake itself does not read the feed. Once the
coordinator acknowledges the wake as recorded, the node stores the time on the
item (`wake_sent_at_ms`), so the item is owed no more; a lost acknowledgement
leaves it owed, and the coordinator records the repeated id once. A refused
request is logged as `owner_wake_refused` and holds the node back for a
minute. A problem is written `soon`, so a failed or skipped run wakes the
phone too.

### The main agent

Each Host has one main agent, not one per person: the agent its owner talks to
first and that hands work to the others. The first agent made on the Host
becomes it, whoever made it, inside the creation transaction; a later creation
or a replayed creation receipt leaves it alone. Only the owner names another.
`host_main_agent` holds the one marker and its revision. Its foreign key restricts
deleting the agent it names, so the marker can never point at a missing agent;
the bounded reset clears it with the other agent-owned rows. The Host
observation carries it as `main_agent` (`{main_agent_id, revision}`, null only
while the Host has no agent), and an app reads it there.

`HostMainAgentControl` adapts the owner's change without constructing an
execution Host. `POST /v1/host/main-agent` takes `operation_id`,
`expected_revision`, and `agent_id`, rejects unknown fields and bodies over
4 KiB, and returns the new `{main_agent_id, revision}`. The change and its owner
receipt commit in one transaction. An identical retry returns the original
answer even after a later change; the same operation ID with another body, or a
stale revision, returns 409; an agent not on the Host returns 404. Naming the
agent that is already main changes nothing and returns the current revision; its
receipt still replays. Host identity is checked when the control opens and again
inside the transaction. The Android app reads the marker and shows
the agent it names as main; the Control Room control is separate work.

### Owner creation and Discord channels

`GET /v1/host/agents/options` returns enabled provider models, reasoning choices,
Host defaults, and selectable native tools. `POST /v1/host/agents` accepts the
canonical `AgentCreateRequest` (snake_case JSON, 64 KiB transport ceiling). The
adapter supplies `Principal` provenance and `Management` origin from the verified
owner; the body cannot supply them. Creation validates before writing and replays
its stable operation receipt after restart without another provider lookup.
`GET /v1/host/agents/{id}` returns the owner's saved definition. The browser keeps
uncertain requests in tab storage and retries their exact operation ID and fields.
The Android app makes the same calls over its RCP connection
([`call_host`](rcp-json-ws-v0.md#call-the-host)). It creates from
`renoa.app.v9` with a name and, when the owner wrote one, a purpose. It then
waits up to thirty seconds for a node to advertise the `agent:<id>` target, and
succeeds once that agent's chat is open. Otherwise the owner reads that Renoa could
not be reached, although the agent may exist; saving the same fields again repeats
the operation ID and returns that agent, while changed fields under it conflict.
Native grants start empty; plugin discovery, management, and invocation are universal.

`documents.user` decides whether the new agent reads the `USER.md` of whoever talks
to it. So that the owner can make that choice knowingly, `GET /v1/host/profile`
returns the signed-in owner's own profile as `{content, revision}`. An absent
profile is empty content with the revision of empty content. `PUT
/v1/host/profile` takes `{expected_revision, content}`, checks the origin, and
makes the same revision-checked edit as `agent_documents`; success returns the new
profile. A stale revision returns 409 and writes nothing, even on a first save. A
malformed revision, or a stored profile that is linked, not a regular file, or not
UTF-8, returns 422 `invalid_profile`; a storage failure returns 503.

`GET /v1/host/memory` returns the notes agents keep about the signed-in owner, read
only, as `{notes, total}`: the newest 100 notes newest first, each
`{id, written, author, text, happened, due}`, leaving out those a newer note
corrects. The text is stripped of the tags Mnem reads (`[at …]`, `[on …]`,
`[updates #…]`); `happened` carries an `[on …]` day and `due` an `[at …]` time,
`YYYY-MM-DDTHH:MM` in the owner's zone. `total` counts every note in the notebook.
An owner with no notebook reads `{"notes": [], "total": 0}`, and none is created.

`POST /v1/host/dictation/token` mints a short-lived Vertex AI OAuth2 access token
from the owner-only `credentials/vertex-service-account.json` key on the Host,
caching it in memory until five minutes before expiry, and returns
`{access_token, project_id, location, model, ws_url, expires_at_ms}` so surfaces can
stream live microphone audio directly to `gemini-transcribe-live-1` (over the Vertex
`eu` multi-region endpoint) without holding the service-account key. It returns
`404 dictation_unconfigured` when no service-account key is installed.

`GET /v1/host/agents/{id}/apps` lists every Host connection with a complete catalog
as `{apps}`, each `{connection, name, endpoint, on}`: the plugin that serves
it, if one is installed, and whether that agent can use it now. `POST
/v1/host/agents/{id}/apps/{connection}/enabled` with `{enabled}` gives the agent
the connection or takes it away, and returns the list. Either is idempotent.
Taking one away removes its tools from the agent, as `plugin_manage` disconnect
does, and keeps the connection, its sign-in and its catalog, so giving it back
needs no new sign-in; the plugin's skills stay. A malformed connection id returns
422 `invalid_app`. An unknown connection, or turning on one whose catalog is not
complete, returns 404 `app_not_found`; turning on one whose plugin is switched
off, replaced or not admitted for the agent returns 409 `app_unavailable`.
`POST /v1/host/agents/{id}/apps/{connection}/authorize` starts the connection's
existing plugin authorization flow for an owner-initiated reconnect and returns
`{connection, status, setup_url?, expires_at_ms?}`: `status` is
`setup_required` with the validated setup link when the owner must open one, or
`authorized` when an existing credential resolves without a new sign-in or the
flow completed without a link. The agent, the connection, its OAuth
authorization kind, the plugin's eligibility and the Host's configured OAuth
relay are checked before any flow state is saved, so a refusal leaves no row,
file, setup or relay reservation behind. An unknown agent returns 404
`not_found`, an unknown connection 404 `app_not_found`, a malformed connection
id or a connection that does not sign in with OAuth 422 `invalid_app`, and a
Host with no OAuth relay, a plugin that is switched off, replaced or not
admitted, or a pre-registered OAuth client whose stored client credential is
missing 409 `app_unavailable`. The initial stored-credential resolution check
uses its own operation identity, separate from the interactive authorization,
so a failed refresh cannot replay as the new sign-in. The node never opens a
local browser from this route. While the owner answers the relay, one owned watch per connection waits
on the same saved flow, exchanges the credential, refreshes the connection's
catalog and removes the flow; a retry cancels and joins the previous watch and
acknowledges its relay reservation before starting a new flow, and node drain
or shutdown stops the watch and removes a still-waiting flow and reservation.
Setup links are returned only to the signed-in owner and are never logged.

Every agent has a look: one choice of each part, `hair_front`, `hair_back`,
`hair_colour`, `skin`, `eyes`, `cheeks`, `wear` and `tile`, and a `tuft` on or
off. The Host picks it in the transaction that makes the agent and never gives
two agents of one Host the same one; a unique index on `host_agent_looks`
enforces it. The walk through the looks starts at the agent id's SHA-256 and
steps by a stride coprime with their count, so it meets every look once. The
Host stores choices by name; each app draws them in its own colours. `GET
/v1/host/agents/{id}/appearance` returns `{look, picture_revision}`, the
revision `null` while no picture is set. `GET /v1/host/agents/{id}/picture`
returns `{revision, content_type, data}`, the bytes in base64, or 404
`picture_not_found` when the agent has no picture or is unknown. `PUT /v1/host/agents/{id}/picture` with `{operation_id,
expected_revision, picture}` sets the picture, `{content_type, data}`, or takes
it away, `null`, and returns `{picture_revision}`. A picture is a PNG, JPEG or
WebP of 1 byte to 256 KiB whose first bytes match its type; the revision is
the bytes' SHA-256. A change applies only while the picture is still
`expected_revision`, else 409 `revision_conflict`; the same change sent again
returns its first answer, and its operation id sent with another change returns
409 `operation_reused`. Every field is required, `null` meaning none, so a
change that leaves one out returns 422 and changes nothing. A nil operation id,
or a picture of another type, size or signature, returns 422 `invalid_picture`
and stores nothing. The receipt records the revision, never the bytes. Reading
the appearance of, or changing the picture of, an unknown agent returns 404
`not_found`.

`PUT /v1/host/uploads/{id}` with `{size, sha256}` starts an upload of a file the
signed-in owner will attach to a message; the app chooses `id`, a UUID. The size is
1 byte to 25 MiB and the hash 64 lowercase hex digits. `PUT
/v1/host/uploads/{id}/parts/{index}` with `{data}`, the part's bytes in base64,
stores part `index`, counted from 0. Every part but the last is 512 KiB, the largest
power of two whose base64 body fits one 1 MiB RCP message, and parts arrive in
order. Both return `{size, received, complete}`; a caller sends the part that starts
at `received` next. Starting the same upload again changes nothing and a part sent
again is written again, so a caller unsure of an answer sends the same request
again, and one resuming starts the same upload again. A part is on disk before its
answer. The last part checks the hash: a match completes the upload, and a mismatch
removes it and returns 422 `invalid_upload`, as does a bad size, hash, part number
or part length. An upload the caller did not start returns 404 `upload_not_found`;
an id already started with another size or hash, a part past the one expected next,
or a part of a completed upload sent with other bytes returns 409 `upload_conflict`.
Uploads are kept under `state/uploads` and are not yet removed.

`GET /v1/host/shares/{id}` describes a file an agent shared with the signed-in
person, or with no person: `{name, media_type, size, sha256, part_bytes,
parts}`, with the media type from the file's extension and
`application/octet-stream` for any other. `GET
/v1/host/shares/{id}/parts/{index}` returns `{data}`, part `index` of the file
in base64, in the uploads' 512 KiB parts. Each call resolves the stored path
again and reads the file as it is then, so a surface checks the parts it put
together against the description's hash and starts again when the file
changed. A share kept for another person, an unknown one, and one whose file is
gone, is a folder, now resolves outside its workspace or cannot be reached
through its folders return 404 `share_not_found`; a part past the end returns 404 `share_part_not_found`, a
file grown past 25 MiB 413 `share_too_large`, and a malformed id or part number
400 `invalid_request`.

`GET /v1/host/sites` lists published static sites reachable by the signed-in
person (`{sites: [{name, agent_id, source_folder, file_count, total_bytes,
published_at_ms, path, url?}]}`, `path` under the site gateway's origin).
`url` is the full gateway link `<origin><path>` with no doubled slash (for
example `https://sites.example.com/sites/demo/`) and is omitted while the node
runs no site gateway. `POST /v1/host/sites/{name}/unpublish` removes a reachable
published site and its snapshot directory (`{name, unpublished}`); an invalid
name returns 400 `invalid_request`.
`GET /v1/host/apps` lists supervised live apps reachable by the signed-in person
(`{apps: [{name, agent_id, source_folder, command, port, state, failure_reason?,
updated_at_ms, last_active_ms, path, url?}]}`, `path` `/apps/{name}/`). `url` is
the full gateway link `<origin><path>` when the site gateway's origin is
configured and is omitted otherwise. `POST /v1/host/apps/{name}/stop` stops a
reachable live app and returns its updated record with the same `path` and
`url?` fields; an invalid name returns 400 `invalid_request`.

A command whose text input carries `attachments` (`rcp-json-ws-v0.md`) names
completed uploads. The node copies each into the agent's workspace under
`attachments/`, keeping the name unless another file holds it, then adding the
start of the file's hash, and gives the turn the command's text, a line naming each
copy, and each image (JPEG, PNG, GIF or WebP, known by its bytes, up to 32 MiB source
size and normalized to at most 1536px on the long edge as JPEG when larger or over 200 KiB,
within 5 MiB base64) as an image block while keeping the raw uploaded bytes untouched in
`attachments/`; an image's line says the image is included, so the
model looks at it rather than at the path, and says when it was scaled down. An
image that cannot be shown gets a line saying why instead. A model without image input receives
the adapter's placeholder. An upload the command's principal did not complete becomes a line
saying it did not arrive. Attaching the same upload again reuses the copy, so a
retried turn copies nothing twice.

`GET /v1/host/discord` reports `setup_required` until the owner connects a bot,
then `connected` with the bot and server names, the default agent, and saved
bindings. Connection is not worker liveness. `POST /v1/host/discord/inspection`
checks a pasted token without saving it: the token must be a bot whose application
has Message Content Intent; it returns the bot name, an Administrator invite link
and the bot's servers, each marked with whether its roles grant Administrator.
`POST /v1/host/discord/connection` accepts `operation_id`, `bot_token`, `guild_id`
and `agent_id`. The adapter verifies the Host agent, then re-reads Discord and
requires Administrator in the chosen server before committing one owner-only
`credentials/discord.json` by hard link. The record holds the token, server,
application owner (the operator) and default agent; HTTP responses never return
the token. An exact retry returns the committed connection before contacting
Discord; any other request is rejected, so the connection is set once. The
browser keeps the token in memory only. `GET /v1/host/discord/channels` lists the
connected server's text and announcement channels in sidebar order.
`POST /v1/host/discord/bindings` accepts `operation_id`, `channel_id`,
`agent_id`, and `expected_revision`. The adapter verifies the existing Host agent
and Discord text/announcement channel in the connected guild before storage.
It does not probe send permission. Revision checks, binding and receipt commit
in one SQLite transaction; stale edits and reused operation IDs return 409.
An exact retry returns its original receipt before contacting Discord again.
Every write requires the owner cookie and exact Origin.

Discord owns `state/surfaces/discord/discord.sqlite3` (schema 7). The worker
runs no agents: each channel's conversation is an RCP task on its routed agent's
target, `agent:<uuid>`, opened on the node that advertises it. A thread is its
own conversation on its parent channel's agent, and a thread of a bound channel
answers without a mention. The worker keeps a directory of the server's
channels and threads from gateway events. It asks Discord about a channel it
has not seen when a thread message arrives, or when a message from any other
channel is a turn; if Discord cannot say, the message is routed by its own
channel, the failure is logged, and that channel is not asked about again for a
minute. Channel routing, the task, a stable command
identity, the message's context (the server, channel, and thread ids and
names, and the sender's server name marked owner or guest), and its author are
persisted when a message is admitted, and the message is submitted
under that identity with that context and author, so a reconnect retries it exactly.
A message from the operator that is exactly `/new` (ignoring case and the
mention) starts a new task on the channel's agent and is answered without
running a turn; the earlier task is kept. Anything else, including `/new` with
more text or a guest's `/new`, is an ordinary message. Reassignment starts a new task for subsequent messages;
already admitted work keeps its original task. Unbound channels still require a
mention, reply, or active thread, and only the operator (the application owner)
can use DMs. Task records apply once under a per-task cursor; each finished
command becomes one reply, including commands submitted to the task from another
surface. A message whose agent has no online node is answered as not sent. The
launch file holds only the home and the RCP endpoint and credential; the guild,
operator, default agent and token come from the committed connection, which the
surface database then pins.

The executing node consumes structured `plugin_manage` progress. OAuth and
credential setup links for a command from Discord are delivered only to the
operator's DM through the Host's Discord connection, with mentions and embeds
disabled, and never enter the RCP task journal; a command from any other
surface gets them as notices sealed to the owner's signed-in apps (see
`rcp-v0.md`, Setup notices). SQLite stores a digest and delivery state, keyed by the
RCP command, never the link. Confirmed rate limits may retry; an unknown send
outcome stops that command as failed and requires checking the DM before
restarting. Recovery never blindly repeats an uncertain link.

### Consistent management

One configured human owner controls one durable Host. The panel has three entries:
Work for current attention, unfinished work and upcoming schedules; Agents for
the records that own that work and their applicable controls; and Shared library
for installed connections, plugins and recorded skills. Shared connections link
back to the agents whose definitions select them. Similar names do not justify merging
agent identities, and a surface process is not a separate human owner.

Management is composition of domain operations, not a second execution system.
The HTTP adapter authenticates the owner, validates the request origin and adapts
typed requests; domain modules retain their transactions and rules.
Human operations do not impersonate an agent. Agent tools bind their own actor in
the trusted runtime. They share domain rules with owner operations without gaining
owner authority. Adding a future definition editor, binding editor or management tool
must follow this boundary rather than introduce another store or an HTTP-only rule.

The browser persists a pending operation's identity and configuration-only body
before sending it. Lost responses survive navigation and reload; retry sends that
same body. Confirmed receipts cause a fresh observation read, never replacement of
current state with an old receipt. Definite revision conflicts require reviewing
the latest record. Configuration controls are unavailable on stale snapshots; a
network outage does not create a new login requirement. These pending records do
not contain cookies, credentials, standing prompts or conversation content.

Recorded operation state does not establish worker liveness. Changing a schedule
is not cancelling its agent.

These controls establish a consistent management path, not general agent assembly.
Owner creation and editing of definitions, surface-binding controls, runtime capability
resolution and durable delegation remain future consumers. The existing Host remains
their composition point; RCP's continuity contracts do not absorb product policy.

## Agent identity and assembly

### Personal Host observation

The control panel targets one person's existing Host identity. Its agents,
installed capabilities and automation records belong to that Host;
surface processes are clients of those records. One logical Host does not require
one process, and a second data root is not implicitly part of the same Host.

`HostObserver::open` opens an existing compatible data root and pins its Host UUID.
`snapshot` reads agent identities, the main agent and its revision, ordinary session operation summaries, automations
with their run statuses, the automation scheduler's heartbeat,
shared connection selections, recorded plugin/skill revisions, and the shared
plugin registry binding with its failing synchronization, if any. Each observed
connection is `{id, catalog_available, tool_count, selected_by_agents, name?,
auth}`, where `name` is the installed plugin that serves it when one does and
`auth` groups the stored MCP authorization as `none`, `oauth`, `credentials`
(CLI or stored secret-service credential) or `unknown` for a stored value this
Host does not recognize; it is read from durable configuration and is never a
connection health probe.
`renoa-host inspect <data-directory>` is the first consumer. It requires
OS read access, not a launch configuration, model provider, adapter or credentials.
It neither initializes/migrates a Host nor repairs or imports legacy records.

Catalog facts come from one read transaction. Each session has its own subsequent
read transaction; the response is not a globally atomic view across databases.
Missing/corrupt sessions are reported individually. Catalog failure fails the
snapshot, and replacing the Host UUID requires explicit reconnection. Legacy
session identities are projected without writing them into the catalog.

The kernel's non-owning observation API supplies committed operation state without
loading command bodies, checkpoints, effect payloads or transcripts. An unfinished
operation is not proof of a live worker. A stored MCP catalog is not a connection
health probe. Agent connection selections are not a claim about the frozen tools
of an already-admitted operation. Recorded skills are not necessarily loaded in
any session. Large
artifacts, instructions, provider diagnostics and credential material stay outside
the overview response and need separate, deliberate detail reads.

This is local observation, not a browser authentication or Host-control transport.
The browser path must authenticate its principal against this exact Host before
exposing inventory or accepting operations. It must not reuse an RCP one-use
connection ticket as an HTTP bearer token. RCP remains responsible for continuity
and durable delivery; Host management remains a separate application boundary.

An Agent Instance is durable identity and isolated history. It is not the
temporary collection of Rust objects used to execute one operation.

For each operation, the Host conceptually resolves:

```text
Agent Instance + stored definition + installed capabilities + current scope
                              |
                              v
                    exact resolved Runtime
```

The kernel freezes that runtime before execution. A later definition or component
change cannot replace its implementations. The fixed extension registry is an
explicit exception for data visibility: it may read later committed Host state,
but every executable reference is catalog-bound and fails stale rather than
changing behavior.

Agent definitions are durable Host records. They do not execute effects and do not
own session history. Installed availability does not imply future authorization;
that distinction remains required even though v0 intentionally has no
permission system.

Creation presets are code-owned, versioned, immutable seeds: a stable validated
identity, base instructions, an optional exact model-provider restriction, the
workspace-instruction policy, an optional document set, an optional
automatic-compaction policy, and the compiled Host plugins a new agent starts
with off. Creation copies the applicable values into
the agent's own operational document, so a preset change requires a new preset id
and never rewrites an existing agent. A test pins a digest of each preset's
whole seed to its id, as a tripwire against editing a released preset in place;
nothing enforces it at runtime. Only the owner's `move-to-preset` command moves an
existing agent onto a newer preset. A new id replaces the old one in the
catalog: an agent whose row still names a retired id keeps running from its own
snapshot, and creation and moves accept only current ids. A session manifest persists the exact agent
id; Host catalog storage holds the definition. Loading fails closed when the agent
definition is absent or corrupt. Caller-defined agents store their own
instructions, and every agent definition is stored in `host.sqlite3` and resolved
by already-running Host processes.

The Host catalog stores one stable Host UUID and the canonical agent tables: one
`host_agents` row owning identity, creation provenance, the optional preset id,
and the complete operational document, plus normalized rows for the exact tool
selection (`host_agent_tool_selections`) and selected connections
(`host_agent_mcp_connections`). Typed receipts make creation, rename, and
tool-selection edits idempotent. `LocalHost::create_agent(creator, origin,
request, cancellation)` is the one creation operation: the agent id derives from
the operation id (`derived_agent_id`), so a retried call returns the same agent
while a changed request under the same operation id conflicts. Trusted
actor/origin pairs are enforced: an agent-tool caller is `AgentCreator::Agent`
with `AgentCreationOrigin::AgentTool`; owner management is `Principal` with
`Management`; trusted provisioning is `System` with `Provisioning`.
`ensure_agent_session` binds an exact caller-supplied Session ID to an existing
Agent. Several sessions may share that Agent while retaining independent
workspaces, model selections, histories, and exclusive execution ownership.
Within one Host process every opener of a session shares its one open
instance; each turn, compaction or configuration change claims the session for
itself, so a `renoa.memory` note pass never starts during one, and a
surface's claim cancels a running pass (see `agent_session::claim`). Deleting a session does not delete its
Agent definition.

A session manifest is `{version: 4, agent_id, session_id, workspace}`. Published
manifests remain authoritative for their Agent, Session, and workspace binding;
the agent must already exist when the session is created, and a manifest naming a
missing or mismatched agent fails closed. Creation commits the agent definition
before any session can bind to it, so a crash between the two never invents
another Agent. The catalog records identity and composition selection, not a
second execution journal. Kernel operation facts remain the execution authority.
The [Slack adapter](../crates/renoa-slack/README.md) consumes the durable agent
management path: its configured Arcee Agent survives restarts, while DMs and
channel threads bind independent conversations through `ensure_agent_session`.
Its transport admission and reply receipts remain surface-owned. Slack verifies
that its configured agent id is already provisioned and no surface can create a
`host_agents` row; automations use the same Host identities, and their runs
execute through RCP like any other command.

Telegram, Slack, WhatsApp, ACP, a GitHub webhook, and a GUI are surfaces or ingress
adapters; they do not become agents merely because they deliver messages. A
daily-assistant agent definition may be used from any compatible surface.

## Capability composition

Every agent receives `plugin_search`, `plugin_manage`, and one invocation tool:
`code_mode` when the Host configures the pinned Monty worker, otherwise
`tool_execute`. These are platform capabilities and cannot be removed through
machine-tool selections. Beside them, each compiled plugin binds its resident
tools directly: `memory_note`, `memory_recall` and `memory_zoom` from
`renoa.memory` for a turn that talks to a person or comes from a guest,
`agent_documents` from `renoa.documents` for an agent that keeps documents,
`ask_owner`, `notify_owner`, `set_today`, `share_file` and `stop_sharing` from
`renoa.owner` for every agent (with `site_manage` and `app_manage` exposed
non-residently through `plugin_search` and `tool_execute`), and `follow_up` from `renoa.automations` for every agent.
The list does not follow the plugin switches, so a recovered command rebuilds
the manifest it was admitted with; a call to a plugin that is off is refused.
They stay findable through `plugin_search`, and Code Mode leaves them direct.
Targeted discovery comes before `*` browsing. Plugin
cards and nested tools retain the 200-item limit; an exact lookup of one or
more references returns each full model-facing input schema and, where the
server declares one, its output schema.

The exact machine-tool selection contains only:

```text
read_file
edit_file
write_file
bash
grep
find
```

`read_file` returns a JPEG, PNG, GIF or WebP file up to 32 MiB, known by its bytes,
as a line and the image itself, normalizing larger or heavier images to at most 1536px
on the long edge as JPEG without changing the workspace file on disk, and says
when it scaled one down. A larger or undecodable image file is refused with the
reason. Decoding reads the image's size from its header first and refuses one
whose raster would exceed 192 MiB (about 64 megapixels) or 16384 pixels on a side,
whatever the codec, and decodes one image at a time.

An explicit creation selection replaces the optional template's tools, including
`tools: []`. Without a template or a selection, a new agent has no machine tools.
Alpha and Arcee templates default to all six. Every agent still has discovery,
plugin management, and invocation. The agent creation plugin may select any
machine tools for a child; it exposes no operation to grant tools to its caller.
`set_agent_tools` and `renoa-host <config.json> agent-tools <edit.json>` are trusted
owner operations. Their revision-checked receipts remain independent of the
original creation receipt. Active operations retain their frozen grants.

Nine compiled Host plugins use the same discovery and management boundary as
external plugins. Eight contribute tools, invoked through the same exact-schema
lookup as external MCP tools; `renoa.time` contributes context to each message,
and `renoa.memory` also contributes the person's `MIND.md` to the system prompt:

| Plugin | Capabilities |
| --- | --- |
| `renoa.agents` | Create, list, rename agents; list and message the owner's other agents |
| `renoa.automations` | Manage schedules, follow up later in a conversation, and read retained results |
| `renoa.documents` | Edit this agent's SOUL and the speaking person's USER file |
| `renoa.skills` | Discover skills and activate exact instruction revisions |
| `renoa.git` | Inspect local changes, diffs, and commits |
| `renoa.time` | Show the current time and the time since the previous message |
| `renoa.memory` | Note, recall and zoom into the speaking person's shared notebook; show their `MIND.md` |
| `renoa.owner` | Ask or notify the owner through the feed, share workspace files, and publish static site snapshots |
| `renoa.upstox` | Read-only Indian market quotes, candles, live WebSocket micro-candle tape, instrument search, IPOs, news, option chains, and exchange status via Upstox |

These plugins start enabled, except that an agent created from the Alpha preset
starts with `renoa.time` off; document tools exist only for definitions that enable
documents, and `USER.md` is editable only in a turn that names a principal, as is
the notebook. `plugin_manage` can enable or deactivate a compiled plugin for its
caller, and `configure_plugin` replaces the caller's settings for one that takes
them. Stored state is checked again on discovery and dispatch. Imported
manifests cannot register native implementations or change machine grants.
References bind the real schema and implementation revision; stale references
fail and require a fresh search. External packages continue to use immutable
content identities and Host-reviewed provider families.

Existing tool invariants remain in force. File tools stay within the configured
workspace. Bash starts in that workspace but is unrestricted and is not a
sandbox for untrusted work. "Full access" means no new Host approval system; it
does not mean weakening existing adapter correctness or cancellation behavior.

Model-visible output is bounded. Reads use one-based pagination; Bash preserves
the final output and stops its process group after 120 seconds by default. A
call may choose 1 through 1,800 seconds; timeout results include retained output
and warn that partial changes may already exist. A call that sets `background`
returns as soon as the command starts: the command runs in its own process
group, writes stdout and stderr to `.renoa-jobs/<id>.log` in the workspace, and
the call names that log and the group. A watcher owns the process. When the
command ends, the watcher stops what it left in its group and appends one line
saying how it ended; at the job's timeout (one hour by default, at most six) it
stops the group; and when the Host shuts down its runtime, dropping the watcher
kills the group, with no closing line. A Host killed outright cannot stop its
jobs; on the VPS, the service's cgroup ends them with it. Logs stay in the
workspace until something deletes them. Every other built-in tool has
a 120-second Host deadline. A deadline or cancellation is not reported until
the adapter has stopped its owned work. Grep and find return
deterministic workspace-relative results and explicit truncation notices.
Search delegates regex traversal and ignore semantics to the resolved `rg`
executable, then applies positive path globs without overriding ignored files.
Grep and find skip hidden paths, including `.git`; unrestricted Bash is the
explicit path for hidden-file access. Its reported revision is part of each
search binding identity.

Revision-checked file edits and agent-document updates coordinate cooperating
Renoa writers, including separate processes, with a persistent
`.renoa-lock-<digest>` sidecar in the target's canonical parent directory. The
OS lock covers revision
validation, replacement, and parent-directory sync; its empty sidecar must not
be deleted while writers may be active. Process exit releases ownership.
Distinct replacements based on one revision cannot both succeed. Identical
document retries still succeed. Unconditional `write_file` also takes the lock
but intentionally overwrites the latest contents without a revision check.
This coordination does not prevent arbitrary external programs from changing
files or removing the lock sidecars.

This repository ignores `.renoa-lock-*`. Other Git workspaces can put the same
pattern in their `.gitignore` or local Git exclude file; Renoa does not modify
their Git policy automatically. Ignoring sidecars keeps them out of ordinary
staging without relocating or unlinking the inode that coordinates writers.

`write_file` and `edit_file` commit through a same-directory temporary file,
sync it, atomically rename it, and sync the parent directory. Existing file
permissions are preserved. `edit_file` also rechecks the content it read before
rename, so a concurrent change becomes a typed conflict instead of a lost
update. A failure after rename is outcome-unknown rather than a false claim
that nothing changed.

When a real permission consumer is designed, effective capabilities will be
resolved before runtime construction. Forbidden tools must then be absent from
the model request and independently rejected by their execution boundary. No
permission-shaped fields are reserved in this slice.

## Current concrete composition

`LocalHost` owns the provider configuration, durable data root, Agent Plugin
library, MCP catalog, skill library, and credential resolution boundary.

`LocalHost::inspect_session` opens existing durable history without provider
catalog discovery, saved-model validation, or runtime construction. Its
`AgentSessionHistory` handle retains exclusive kernel ownership, and the
session's claim, cancelling a note pass reviewing it first, and exposes a
separate diagnostic-store error without hiding intact history. Inspection checks
the stored agent definition, exact session/Agent identity, canonical workspace binding,
and authoritative data integrity. It cannot execute or recover a turn; callers
drop the handle and use normal executable loading after repairing dependencies.
ACP uses this path when normal session loading is unavailable.

`state/host.sqlite3` schema v32 keeps Host identity, the canonical agent definition
tables (`host_agents`, `host_agent_tool_selections`, `host_agent_mcp_connections`,
`host_agent_creations`, `host_agent_tool_selection_operations`,
`host_agent_renames`), installed package metadata, supported package MCP entries,
direct integration and connection identities, non-secret credential references,
durable non-secret OAuth phases and terminal receipts, complete MCP catalog
snapshots, per-agent selected connection identities, immutable skill revisions,
agent skill bindings and rejections, session skill activations, automations
and their results and receipts, and authenticated-owner automation receipts.
Registration, discovery, and agent connection selection remain separate states.
Catalog replacement and selection are transactional, and multi-query reads use
one SQLite snapshot so a registry call cannot observe half of a refresh.
One shared authorization resolver is composed into management, discovery, and
runtime tool execution. Desktop composition selects loopback callbacks and
Secret Service; headless composition selects the self-hosted callback relay and
the Host's private file-backed secret facility. The same headless composition
also enables end-to-end encrypted browser intake for a missing API token or
pre-registered OAuth client. The coordinator retains ciphertext only; the
requesting Host keeps the decryption key and stores the resulting credential.

An optional private shared plugin registry replicates only the immutable Agent
Plugin library between Hosts. Each Host remains a complete local runtime and
keeps its own credentials, MCP connections and discovered catalogs, agent
connection selections, session skill activations, workspaces, and session history. The
registry is a separate Host service, not the RCP coordinator and not a remote
kernel. Its stable UUID is the authority identity; its URL is only a replaceable
route. A Host binds to one identity and fails closed if an endpoint later names
a different registry.

Package upload is an idempotent content-addressed `PUT`. The service fully
writes, hashes, and syncs an archive before committing its next SQLite revision
and acknowledging it. The ordered change feed is read from one SQLite snapshot.
A receiving Host downloads the exact length and archive digest, rejects unsafe
tar entries, re-runs the normal Agent Plugins inspection, publishes the normal
immutable local tree, and only then advances its local cursor. A crash between
local installation and cursor advancement causes a safe repeated verification,
not a duplicate install. Schema v11 stores only the bound registry UUID and
last applied revision. Schema 36 adds a record that exists only while the latest
synchronization failed: when the failures began and the latest reason. The Host
logs `shared_registry_sync_failed` when a failure begins or changes reason and
`shared_registry_sync_recovered` when a synchronization succeeds again, and Host
observation reports the record. Plugin search keeps answering from the local
library while synchronization fails.

Synchronization is pull-on-management rather than a hidden background loop.
Install and list use it when the optional registry is configured; connect uses
it only when the requested package is absent locally. The explicit
`renoa-agent plugins sync` command is the administration and deployment check.
No HTTP request is retried inside the client. A visible retry reuses package
digest identity and therefore converges at the service boundary. Existing
connected tools continue to run from local Host state if the package service is
offline.
`AgentSession` owns one Agent/Session binding, canonical workspace, model
catalog, durable model selection, and active-turn coordination. ACP sees these
Host types; it does not construct a kernel `Runtime` or persist Host state.

The Host always offers the plugin protocol described above. Targeted search
returns compact plugin cards and up to three matching Host or MCP tools. A small
preview schema is complete; otherwise an exact lookup returns it. Previews
carry input schemas only. An exact lookup lists several references, so a model
loads every tool of a chained Code Mode script in one call, and returns each
tool's complete input schema plus its declared output schema, in the order
asked, within 64 KiB. When the output schemas push a lookup past that boundary
they are left out and `output_schemas_omitted` says so; when the input schemas
alone exceed it, the lookup fails and asks for fewer references. Plugin cards and nested tool pages return at most
200 items within 50 KiB. A missing MCP adapter fails remote execution visibly;
it does not prevent Host plugins from running.

`plugin_search` with `plugin` and `query` searches that plugin's enabled tools.
For an external MCP plugin, this includes its enabled accounts and endpoints;
each returned reference identifies its connection. `connection` and `query`
select one account or endpoint. An external plugin id without `query` returns
component and connection facts.

A configured exact-pinned Monty worker automatically replaces the visible
`tool_execute` with `code_mode`, retaining the same executor as a hidden durable
binding. Python uses `await plugin(reference, arguments)` for either Host or
MCP tools. No MCP adapter is required to invoke a Host plugin. Every nested
invocation remains independently durable; the model sees the final Python value.
The tool guides the model to check error flags, use supported pagination and
field filters, and return only the task's needed fields from large results.
The evaluator pool starts empty and is capped at two subprocesses. Worker hash
validation happens before mutable Host state is opened. This release's worker
is Linux x86-64 only; an invalid configured worker refuses startup.

The discovery and MCP tools open current `host.sqlite3` state for each call. A committed
connection attachment or catalog refresh is therefore visible on the next
search even when the surface process, Agent session, and current turn are
already running. The kernel freezes their bindings, while exact references prevent a newer catalog from
silently changing a selected invocation.

The Host offers one fixed `plugin_manage` tool. Its model-facing schema is
flat and uses only the broadly supported JSON Schema subset needed by
OpenAI-compatible providers. The Host still decodes one exact, closed variant
for each typed action and rejects missing or cross-action fields:
add one MCP definition independently
verified against the provider's official documentation or one content-bound
local Agent Plugins 1.0 directory; inspect a local package; install the exact
inspected digest; list package integrity and durable connection state; connect
one supported package MCP server for the calling agent, optionally carrying
an exact scope from a prior `oauth_insufficient_scope` result; authorize,
scope-upgrade, or explicitly restart one registered OAuth connection;
disconnect one connection from that agent without deleting its durable
package, registration, catalog, or credential reference; or re-enable that
retained complete catalog without a network request.
The model-facing descriptions state the remote-MCP setup sequence at the
fields where a model makes each choice. In particular, `add` may connect in the
same call and browser authentication is exactly `credential.kind=oauth`. The
Host, not the model, discovers the issuer, chooses a metadata-supported client
mode, derives the credential reference, and emits any secure credential page
before the provider sign-in page. This guidance changes only the frozen Agent
binding. It does not add a Host, kernel, MCP, or RCP field.
Inspection and installation execute no package code. Installation publishes a
full immutable tree at `plugins/<sha256>` before committing its durable record.
Official Registry discovery is a replaceable read-only input to this management
boundary, never executable truth. It verifies publisher namespace control only,
returns explicit coverage, and cannot flow directly into `add`. A local package
add requires the digest returned by inspection so a
crash replay cannot read changed bytes from the same path. Add normalizes every
accepted source into the same package path, installs it, loads supported
package skills, and only then attempts the requested MCP connection. Package
installation and connection activation remain separate reported facts. MCP
discovery validates the real endpoint before any tools are published. A
connection or authentication failure returns the retained package digest,
package notices, skill result, and safe exact service error instead of rolling
back unrelated components.
Connect accepts no credential, one named Host bearer or exact header
reference, or Host-owned OAuth, never a raw key. On a configured headless Host,
a missing named API token or pre-registered OAuth client emits a permanent
surface link to the encrypted Renoa credential-intake page, and the Host's
saved setups wait for the person (see Host-owned automations). The
browser encrypts locally; the coordinator cannot read the submitted value. The
Host stores and validates it before authenticated discovery. OAuth opens an exact loopback
browser flow on desktop. A configured headless Host instead emits the provider
link to its surface and receives the callback through the short-lived relay at
the Renoa HTTPS origin. Client state and tokens stay in the desktop Secret
Service or the headless Host's owner-only secret directory. SQLite stores only
a deterministic reference, non-secret callback identity and phase, and
semantic terminal receipt. It automatically refreshes an expired token under a
cross-process connection lock. A possibly dispatched code exchange or refresh is not retried
after process loss; replay of an already settled management operation reads its
receipt without opening another browser. Explicit `restart: true` on `authorize`
(registered connections) or `connect` (including unpublished attempts) abandons
an expired or unknown flow only for a new operation. The latter reuses the saved
package and client credentials. Replay of the same restart retains its callback
and state rather than opening another authorization flow. The Host
selects initial OAuth scopes from the first challenge, then protected-resource
metadata, as required by MCP. A later HTTP 403
`insufficient_scope` result is a definite, model-visible failure carrying the
server's exact validated scope. `plugin_manage` unions that scope with the
stored grant and opens fresh consent when it widens permission. It never
silently retries the denied MCP call; the Agent must authorize and then issue
one explicit retry. Registration modes are not model input or fallbacks to
guess: strict endpoint metadata must name one issuer; the Host then chooses an
existing issuer-bound client, DCR when advertised, hosted CIMD when advertised,
or a developer-console client form already bound to that issuer. The
headless setup form's frozen wire spelling is `oauth_client`; coordinators also
accept the short-lived buggy `o_auth_client` spelling only for rolling upgrade
compatibility.
The Host discovers and attaches through the same MCP catalog path used by
`LocalHost`; the next `plugin_search` sees the connection
without restarting the session or surface. Disconnect is idempotent and the
next search stops exposing its tools while the verified catalog remains
available for recovery or later reattachment. Package skills enter the same
skill registry under a lower-priority plugin scope; workspace overrides global, and
global overrides plugin. Plugin skill sources use stable per-agent activation
identities; equal package names never replace each other. An equal skill name
from another enabled plugin produces a component rejection. Explicit replacement
keeps the activation identity and uses the current digest to reject races.
The next `skill_search` sees a committed package skill without restarting the
session or surface. Model-facing management results use the same 50 KiB
tool-output boundary as local tools and fail instead of silently truncating
package facts. List keeps aggregate state below that boundary by returning at
most 200 compact package, server, notice, connection, and skill facts per page.
Its opaque cursor is bound to the complete inventory revision, so concurrent
changes produce a visible conflict and a fresh first-page requirement rather
than offset drift. Package integrity, durable connection state, agent
selection, and accepted/rejected plugin skill bindings remain separate facts.
Revision 12 freezes encrypted credential intake and transactional connection
publication. An unfinished revision-11 management call fails closed after
upgrade instead of resuming across the changed effect boundary.

The Host also offers exactly two Agent Skills tools: `skill_search` and
`skill_load`. Search rescans global `~/.agents/skills` and the canonical
workspace's `.agents/skills` on every call, imports each accepted directory into
`skills/<sha256>`, atomically publishes one complete source snapshot, and
returns at most 200 matches containing only `name` and a short `description`. A
source-scan failure keeps the prior snapshot. Invalid individual entries are
stored as rejections without hiding valid siblings. A workspace skill
deterministically overrides a same-named global skill for discovery; no digest,
scope, file list, or other package detail enters the search result.

Load accepts one selected name, resolves the project-over-global binding, and
verifies the Host-owned package before persisting its exact digest. It returns
the complete instructions and a bounded file sample. A concurrent source
change fails instead of switching content during the call. Once activated,
later loads by that name are idempotent for the session-pinned revision even if
the source changes. Skills never grant tools; the experimental `allowed-tools`
field is rejected. Search and load are `SafeToReplay` because their writes
converge on content identity and session uniqueness.

The activation records its originating command. That command receives the full
instructions from the tool result, while a crash retry excludes its own new
activation and therefore reconstructs the same frozen runtime manifest. The
next operation reattaches every active exact revision above the durable
conversation. Prior full `skill_load` results are projected to receipts for the
model, but remain unchanged in kernel history. This survives explicit or
automatic compaction and Host restart. The Host does not impose a policy limit
on the number or total instruction size of skills the user chooses to activate.
Their real cost is visible in the selected model's context usage, and an actual
provider context limit is reported as a provider failure rather than disguised
as a Renoa skill rule.

`LocalRuntimeConfig` is the lower composition input used inside the Host. The
Host resolves the agent's stored definition before resolving these inputs:

- provider and model;
- reasoning configuration;
- the agent's stored instructions, optional bounded workspace `AGENTS.md`, and
  exact active skill instructions; and
- exactly the six possible machine grants plus the fixed plugin protocol;
  management, documents, skills, and Git inspection are discovered plugin tools.

`build_local_runtime` resolves that definition with a `LocalWorkspace`:

```text
LocalRuntimeConfig + stored AgentDefinition
  + BridgeModel
  + CompactingContextStrategy
  + LocalWorkspace tools
  + Host MCP, plugin manager, and skill registry tools
            |
            v
renoa-agent-loop::build_runtime
            |
            v
renoa-kernel::Runtime + frozen RuntimeManifest
```

The process adapter is both the model implementation and the deterministic
context sizer. The Host derives the same researched compaction limits used by
the existing local product path. Model identity, reasoning, context behavior,
instructions, limits, tool specifications, recovery declarations, and
workspace-bound tool revisions are represented by the resulting manifest.

Model and reasoning selection are not agent identity. They may change
between operations while the Agent Instance, Session, instructions, tools, and
history remain continuous. A change never mutates an active operation; the
kernel freezes each operation's exact model and reasoning revision.
An agent definition may restrict which configured providers are eligible
without fixing a particular model. Discovery, loading, and later model changes
all enforce the same restriction.

The Host resolves a fresh runtime for every newly admitted operation. This
re-reads the canonical workspace `AGENTS.md`, so a project-rule edit applies to
the next turn without restarting the surface. It cannot change an operation
that is already admitted because the kernel has frozen that operation's
manifest.

The selected agent identity is durable session state, and the definition itself
is durable Host state in `host.sqlite3`. Capability edits are revision-checked
and receipt-backed; editing instructions or connection selections remains future
work until a consumer proves that mutation contract.

## Command path

Local management commands use the same typed Host operations as future
surface and model-facing callers, and emit JSON:

```sh
renoa-host inspect <data-directory>
renoa-host <config.json> provision <provision.json>
renoa-host <config.json> agent-tools <edit.json>
renoa-host <config.json> reset <backup-directory>
renoa-host <config.json> rename-agent <agent-id> <expected-name> <name> <operation-id>
renoa-host <config.json> move-to-preset <agent-id> <preset-id>
```

`inspect` opens the existing data root read-only and prints the Host snapshot.
Its `memory_passes` list each person's completed note passes in today's pass
day and when one of their conversations is next asked, never what was noted.
The remaining commands assemble the ordinary Host from the same launch
configuration a running service uses. `provision` is the trusted creation path
for a `System`/`Provisioning` caller: the first agent on an empty Host is created
by it. Its document is the canonical creation request in camelCase JSON, for
example `{"operationId":"<uuid>","presetId":"renoa.coding.alpha.v3","name":"Alpha"}`,
with optional `instructions`, `tools`, `connections`, and `automation`. `agent-tools`
applies one revision-checked capability edit. `rename-agent` applies one
expected-current-name-checked display-name edit with an explicit operation id.
`move-to-preset` gives an existing agent a preset's current instructions,
behavior, documents, and built-in plugin defaults, and records that preset id
on the live definition; the creation receipt keeps the definition the agent was
created with. When the agent's current `instructions` differ from every shipped
preset seed and `job` is not yet set, those `instructions` move into `job`
before applying the target seed; if `job` is already set alongside custom
`instructions`, the move refuses without changing anything. It keeps the
agent's identity, name, purpose, existing job, tools, connections, model, sessions, and
history, publishes the preset's default `SOUL.md` only when the agent has none,
and never replaces an existing one. It refuses to run as anyone but the owner
of the data directory, so every file it writes stays readable to the Host. It
validates before writing and withdraws the file it published when the commit
fails. For an agent already on the preset it leaves the row alone and only
restores a missing `SOUL.md`. A running node may keep serving the agent: the
next turn uses the new definition. `reset` is the
bounded clean-break reset described below. None of these commands needs an
executable model bridge.

The ACP adapter's `renoa-agent agents list`, `renoa-agent agents show AGENT_UUID`,
and `renoa-agent agents session AGENT_UUID SESSION_UUID /absolute/workspace`
commands remain optional adapters over the same reads and session binding. They
use `RENOA_HOME`, `RENOA_AGENT_ID`, and the provider launch settings. Listing
and lookup need no executable model bridge; session creation resolves the stored
definition and model normally, and the returned Session ID can be reopened
through the existing ACP load path. Host and Agent identity, creation retries,
creator links, and isolated
multi-session execution are tested across restart. The Host UUID identifies a
durable data root; this slice does not replicate catalogs across machines.

An agent adds GitHub or another external MCP through `plugin_manage`, using
the same researched `source.kind=mcp` contract. Endpoint and public headers come
from provider documentation; credentials use an owner-provisioned secret
reference or the supported OAuth setup. A successful add installs the immutable
package, activates it for the caller, and publishes its catalog. The next
`plugin_search` sees the connection without restarting the agent. MCP schemas
are returned by targeted search or exact-reference lookup.

The first real Host flow accepts either an ordinary prompt or a typed compact
control:

```text
surface adapter or local caller
  -> LocalHost loads or creates an AgentSession for an existing agent
  -> AgentSession accepts one caller-identified command
       -> read current workspace rules
       -> resolve the stored definition, model, context, loop, and tools
       -> LocalSession atomically admits the command
       -> drive that exact operation through the kernel
       -> project a durable assistant or compaction result
```

`Kernel::submit_exclusive` combines the unfinished-operation check and command
insert in one immediate SQLite transaction. `AgentSession` uses this optional
admission primitive because one conversation turn must finish before another begins.
The general kernel `submit` path still permits ordered queues for other
compositions. Exact redelivery remains idempotent; a different command is rejected
without leaving ghost queued work.

`LocalSession` remains the lower shared command boundary used by Host agents
and the headless diagnostic runner. Its prompt and explicit-compaction methods share
the same exclusive admission, stable command identity, drive, cancellation,
and durable replay path. `LocalTurnOutcome::Compacted` carries the persisted
post-compaction input estimate without pretending that a control operation
produced an assistant message. `AgentSession` is the complete surface-facing
Host boundary: it also owns runtime selection, persistence, fresh per-turn
composition, and cancellation coordination.

Every prompt an agent session admits records when the Host admitted it. A
direct caller observes the Host clock once; a queue-backed surface supplies the receive time it already
persisted. A surface may also say where the message was written, such as an
RCP command's `context`, which the node passes on; it becomes the first entry,
attributed to `surface`. Before admission, the Host also asks each enabled compiled plugin
that contributes message context for one entry, and freezes the observation
and the entries into the exact command. A retry with the same command identity
reuses the admitted command without recomputing either, even if the process
restarts, the caller now observes a different time, or the plugin was since
turned off or reconfigured. A contributor that fails, or whose entry would
exceed the context bound, is left out while the others stay, recorded as a
`message_context_skipped` trace event once the message is admitted, and never
blocks the message.

`renoa.time` contributes the current time and the time since the previous
admitted prompt. It uses the agent's `timezone` setting, or else the operating
system's zone, which `TZ` may override for one service, with UTC as a fallback.
If the clock moves backward, elapsed time is omitted instead of fabricating a
duration. The loop appends the entries to the matching user message as one
`<turn_context>` block, each attributed to its plugin with its text escaped. It
is not inserted into the changing system prompt and it is not copied into
surface history. Every later request rebuilds each prior turn with the same
durable suffix, which preserves the exact prompt prefix used by provider
caches. A command admitted before schema 41 keeps its stored `turn_timing` and
is projected as it was.

`renoa.memory` keeps one Mnem notebook per principal at
`users/<principal-id>/mnem/`, beside their `USER.md`, shared by every agent that
talks to them. Its tools are `memory_note`, `memory_recall` and `memory_zoom`,
bound to the person the turn talks to the way `agent_documents` chooses whose
`USER.md` it edits; a guest's or an unidentified speaker's call is refused,
creates nothing, and tells the agent to say it cannot keep notes there. The
Telegram and Slack workers admit every message as an unidentified speaker, so
their agents have no notebook. A note is signed `[by <agent name>]`, with
brackets and control characters removed and the name cut to Mnem's 32 bytes, or
`agent-<id prefix>` when nothing is left. The notebook's wall time is the
person's: the Host's main agent's `renoa.time` zone, or the Host zone while
there is no main agent, whichever agent writes and whether or not `renoa.time`
is enabled. A note is dated in it, and `[at …]` and `[on …]` are read in it, so
an agent whose own `renoa.time` shows another zone, or is off, gets a
`plugin:renoa.memory` entry with each message from a person naming the
notebook's zone and the time there; like every message-context entry it is
frozen into the command. The first note creates the notebook, which Mnem does
only once it accepts the note; the person's private directory must exist first,
so one that call created is removed again when the note is refused, and a
refused note leaves nothing. Every kept note syncs the person's directory,
`users/` and the data directory, which hold the notebook's entry and the two
above it, since an earlier note's syncs may not have finished; then it makes the person's directory and `users/` private again, all
before it is acknowledged. A failure in that work tells the agent the note was
written and to recall before noting it again. Recall, zoom and
`MIND.md` open the notebook read-only: with no notebook they return nothing and
create nothing. A recall pattern holds at most 256 bytes; Mnem bounds the
compiled regex too. Mnem's compaction and Dream run in `renoa.memory`'s nightly
run, its note pass reviews the main agent's quiet conversations, and the
timed items of each person's agenda run as the main agent's reminders, all
described in [`renoa-extensions-north-star.md`](renoa-extensions-north-star.md).

The session-context point adds attributed blocks to the system prompt of a turn
that talks to a person, asking each compiled plugin enabled for the agent for at
most one. Today only `renoa.memory` adds one, the person's `MIND.md`, present
only when Mnem's Dream has written it. The Host's main agent sees the whole
file, with a line telling it not to act on a nudge before it is handed over;
every other agent sees it without its Nudges section, which says what to do for
the person and when. Each view carries its own Mnem revision, so the prompt's
bytes, and the provider's cached prefix, change only when that view does, and a
change to the nudges alone leaves every other agent's prompt as it was; recent
notes stay out of it for the same reason. Each plugin declares its largest
block, as escaped into the prompt. Mnem bounds the raw file: it refuses a
`MIND.md` over `mnem::mind::FILE_MAX` without reading it whole. `renoa.memory`
bounds its block at the headings plus one and a half times `FILE_MAX`, room for
the view without Nudges and ordinary escaping; the block goes out with every
turn, so a file that escapes past the bound, such as one full of `&`, is left
out. A block over its plugin's bound, or one that cannot be read, is left out,
recorded as a `session_context_skipped` trace event, and never blocks the
turn. The blocks are read when a command first
resolves its runtime and, when there is one, pinned to that command in
`sessions/<session-uuid>/session-context.json` before it is admitted, so a
retried or recovered command rebuilds the system prompt its kernel manifest
froze, even after `MIND.md` changed, the plugin was turned off, or the owner
named another main agent. A command already admitted without a pin keeps no
block. A pin that could not be written leaves no staged file, and the command
carries no block; one that replaced the old pin but could not be synced still
carries its block, with the failure traced. That pin is not durable: if the
machine crashes before the directory reaches disk, the old pin can come back,
and recovering the command then fails with a runtime mismatch instead of
rebuilding its prompt.

`LocalHost::ensure_agent_session` accepts a caller-chosen UUID for durable surface
admission. Repeating it resolves the already-published session with its stored
model selection, Agent identity, and workspace instead of validating a
new-session default or creating an orphan replacement. Publication remains an
atomic hidden-directory rename under a process-shared creation lock.

The Host derives context usage from the newest semantic fact in journal order.
A provider-reported assistant usage includes uncached input, cache reads, cache
writes, and generated output because that output becomes part of the next
request. A later compaction result replaces it with the exact projected idle
estimate. A later assistant response without provider usage clears the prior
estimate rather than showing stale surface telemetry.

Surfaces do not call the kernel driver, loop, model, or tools directly. ACP and
the Telegram adapter both use this Host composition and command path. The UI
surface consumes the stable ACP contract rather than creating a second
execution path.

For live presentation, the Host may compose an `AgentEventSink` into the model
and tool adapters. That observer is not part of the runtime manifest and does
not replace semantic history. ACP and Telegram project these transient events
for presentation, then derive final output from the Host only after durable
settlement.

The local Host currently has no reconciliation UI for an effect whose outcome
cannot be proven. For a live MCP call that returns no terminal response, the
Host records an honest model-visible tool result saying that the call may or
may not have succeeded, does not replay it, and lets the same agent turn keep
reasoning. Its effect binding is never-replay, so the kernel cannot repeat it
either. If the process dies before that result is persisted, the kernel's
conservative `OutcomeUnknown` recovery boundary still applies; the kernel
never invents an uncertain result, and a safe-to-replay effect's live unknown
report from its first durable dispatch is replayed once before that outcome
becomes durable, unless a cancellation is already recorded for the operation.

Local Host state uses one installation home. Resolution is an explicit launch
`home`, then `RENOA_HOME`, then `~/.renoa`; empty overrides are skipped. All
launchers use the same layout; service installations may supply an absolute
home. Managed roots and agent workspace ancestors reject symbolic links.
Newly created directories are private
on Unix. Explicit credential files, authenticated CLI stores, binaries, package
sources, and surface workspaces may be owner-supplied external references.
If directory creation fails, initialization attempts every newly created
directory in reverse order. A cleanup failure preserves the creation error as
the cause and reports the directories it could not remove; it never deletes
another writer's files to empty a directory.

```text
~/.renoa/
  config/                         launch configuration
  credentials/
    models.sqlite3                default model credential-store location
    discord.json                  owner-only Discord bot connection, set once
    network-secrets.json          owner-only Network Secrets vault
    oauth-secrets/<sha256>.json    private remote OAuth/API-key secrets
  plugins/<sha256>/                immutable external plugin packages
  agents/<agent-id>/
    SOUL.md                        enabled identity document
    workspace/                     scheduled/headless agent workspace
  users/<principal-id>/
    USER.md                        one person's profile, shared by their agents
    mnem/                          their Mnem notebook and MIND.md, shared too
  state/
    host.sqlite3                   definitions, plugins, connections, receipts
    skills/<sha256>/               imported immutable skill revisions
    sites/<snapshot-id>/           immutable published static site snapshots
    oauth-locks/                   process-safe per-connection locks
    credential-relay-state/        private pending encrypted-intake identities
    shared-registry/               transient package transfers
    surfaces/<surface>/            surface-owned queues and delivery state
    network-secrets-ca-<uuid>.pem  ephemeral combined CA bundle while active
    node.sqlite3                   node continuity state
    coordinator.sqlite3            coordinator state
    registry/                      private package-registry state
  sessions/<session-uuid>/
    session.json                   agent/workspace binding
    runtime.jsonl                  provider/model/reasoning selections
    kernel.sqlite3                 execution and recovery truth
    trace.sqlite3                  diagnostics
    session-context.json           the latest command's pinned session context
  runtime/                         owner-installed runtime assets
```

A component creates only its own stores. Directory initialization does not
configure accounts, install binaries, or create an authenticated model store.

Usage, cache counts, execution timings, request sizes, tool names and failed
tool errors (their first 500 characters) belong in `trace.sqlite3`, never
`runtime.jsonl` or model context. The trace keeps no content: no requests,
responses, streamed text, tool arguments or tool output. The kernel holds the
conversation in semantic events, and each effect's request and settled outcome
until its operation finishes, unless its batch ended with an unknown or
undispatched call. Trace schema 4 strips a schema 3 trace of that content when it
is opened and reclaims the space, logging `trace_content_removed` with its
counts. The admitted user-turn observation described above is the narrow
exception: it is semantic model context, not diagnostic trace timing.
Trace rows explain execution but never decide replay or semantic history. A
trace database is owned by one exact Agent and Session; a mismatched identity or
a trace schema before 3 fails closed instead of being reinterpreted. The clean
break below does not migrate old session or trace stores.

The Host assembles these files in a hidden directory. After all four are synced
and the kernel lease is closed, it atomically renames that directory to the
session UUID and syncs the parent directory. Initialization failure removes the
staging directory, so a loadable session is never partially published. On Unix,
the published session directory is owner-only because trace and history contain
prompts, source text, and tool data.
The global `state/host.sqlite3`, `plugins/`, and `state/skills/` stores are owner-only on Unix.
`runtime.jsonl` recovery truncates an incomplete crash tail before any later
append; future valid records can never be joined onto torn JSON.

## Clean-break deployment and reset

Renoa opens only the canonical home layout. Root-level legacy catalogs and
previous directory layouts are not imported or opened; launch files use `home`.
An incompatible catalog found at `state/host.sqlite3` fails closed with an
explicit reset instruction. The canonical agent definition replaces the earlier
profile and bot records rather than reading both shapes. Ordinary startup never
deletes broad filesystem state.

Catalogs at the canonical database path with schema 28–31 upgrade to schema 61
by retaining exact machine grants, removing former Host and plugin protocol
tool selections (including the `routine_manage` and `routine_results` names),
dropping the retired GitHub review tables, renaming routines to automations,
and moving automation runs onto RCP tasks. A schema 32 or 33 catalog already
holds current selections and exact plugin activations, so its upgrade skips the
selection step, a schema 34 catalog only moves its runs, a schema 35 catalog
also gains the shared-registry failure record, and a schema 36 catalog only
gives its runs a status. Every catalog below schema 42 gains the main-agent
marker on its earliest-created agent, ties broken by agent id; a Host with no
agent stays unmarked until its first creation. Every catalog below schema 43
admits `renoa.memory` in its compiled-plugin table, keeping every stored
activation, so every existing agent has the plugin at its default, on. Every
catalog below schema 44 gains the plugin-trigger owner table,
`renoa.memory`'s job receipts and its memory session generations, all
empty; the scheduler creates
`renoa.memory`'s nightly trigger at its first pass. Every catalog below
schema 45 gains the note pass's conversations and passes, both empty: a
conversation is followed from the person's next message in it. Every catalog
below schema 46 gains the feed's items, the owner's `seen_through` and the
Today sentence, all empty, before its other steps, since the schema 40 purge
removes a deleted automation's items. Every catalog below schema 47 gains
`renoa.memory`'s reminders, empty: the scheduler creates them when it next
converges the triggers. Every catalog below schema 48 admits `renoa.owner` in
its compiled-plugin table, keeping every stored activation, and gives every
feed item an urgency, `whenever` for those it holds, and an ask its choices.
Every catalog below schema 49 gives every feed item an empty record of its
acknowledged wake, so an open `soon` or `now` item written by schema 48 is
owed its wake. Every catalog below schema 50 lets every compiled plugin keep
settings and triggers, keeping every stored setting, trigger and reminder; no
agent has a heartbeat until it is set. Every catalog below schema 51 gains the
mark of follow-ups, empty, every catalog below schema 52 gains the saved
setups waiting on the person, empty, every catalog below schema 53 gains
the shares agents keep, empty, every catalog below schema 54 gives every
agent a look, oldest first, ties broken by agent id, and gains the pictures,
empty, every catalog below schema 55 gains the published static site
snapshots table (`host_sites`), empty, and every catalog below schema 56 gains
the supervised live apps table (`host_apps`), empty, and every catalog below
schema 57 lets MCP integrations and package MCP servers keep a stdio launch
(`direct_stdio`, `transport = 'stdio'`), every catalog below schema 58 gains
the library tables, every catalog below schema 59 gains automation check gates,
every catalog below schema 60 admits `renoa.upstox` in its compiled-plugin
tables while keeping stored activations, settings, triggers, and reminders, and
every catalog below schema 61 adds `cooldown_seconds` (default `0`) to
`host_automation_checks`. Live selections
and creation, rename, and selection receipt results advance one revision when
their grants change. Agent identities and
operational definitions stay intact; Host plugins use their activation state.
Unknown tool names or revision overflow during conversion reject the transaction with reset
guidance. Reopening the upgraded catalog does not repeat the conversion.

1. Stop every writer: every surface and every node daemon that owns the data
   root.
   A copied data root must not have a live writer.
2. Create exactly one consolidated backup of the previous release's data root.
   `renoa-host <config.json> reset <backup-directory>` does this FIRST: it copies
   the whole data root to a fresh backup directory, refuses a non-empty backup
   directory, and refuses a backup inside the data root. The copy completes
   before the cutover touches the root.
3. Apply the bounded reset, which performs the schema cutover. An earlier data
   catalog at the canonical path (any version below 28) is refused until this runs, so
   the reset is the only path that changes those tables. It drops the retired
   agent-owned tables (`host_agents` in its old shape, `host_bots*`,
   `profile_mcp_connections`, `profile_mcp_tools`, `profile_skill_bindings`,
   `skill_source_rejections`, the agent skill bindings, the automation records tied
   to those agents, and the retired GitHub review tables) and recreates the
   canonical `host_agents` root and its normalized children in their current
   shape, running the earlier migration ladder first for the shared domains it
   still owns.
   `renoa-local/src/host/reset.rs` owns the bounded reset: it removes
   agent-owned rows, the session directories, published `state/sites/` snapshots, enabled SOUL files, and
   predecessor document roots. It preserves canonical
   `agents/<agent-id>/workspace` directories and people's `users/` profiles and
   notebooks, and never deletes workspace files or the Host's shared state. One transaction
   deletes the whole row set with foreign keys deferred, so the order it is
   written in cannot break a reset, and a test that classifies every catalog
   table is what keeps the delete list complete.
   Host identity, MCP catalogs, connections, authorizations and credentials,
   installed plugins, skill revisions, shared registry state, and provider
   credentials are preserved. Schema cutover and canonical agent-row clearing
   share one transaction, so a catalog failure leaves the database unchanged.
   Applying the reset twice is safe. A reset that is
   refused before it deletes anything — a managed root that is a symbolic link
   or another file in place of a directory, or a catalog failure — leaves the
   database untouched; a failure while removing directory contents can leave
   the agent-owned rows deleted and the managed roots partly cleared, and
   re-running the reset converges because both removals are idempotent.
4. Provision the configured bootstrap agent. `renoa-host <config.json> provision
   <provision.json>` performs the one canonical creation operation with a
   trusted `System`/`Provisioning` actor, so an empty Host gets its first agent,
   which becomes its main agent, without a model call. Surfaces never create agents; they receive explicit
   agent ids.
5. Start and health-check the current runtime. The Host fails closed when the
   schema or Host identity is incompatible, and each surface fails closed rather
   than creating an agent when its configured agent id is absent. Confirm the
   roster and shared inventory with `renoa-host inspect <data-directory>`, or
   the authenticated `GET /v1/host` snapshot.
6. Only after health succeeds, replace the older release backup. Retain the
   single consolidated backup described in step 2 and delete older release
   archives, snapshots, and unused versioned binaries.

The stores are separate databases with no cross-store transaction. The Host
reset is one idempotent step over `state/host.sqlite3` and the Host session
directories. The node ledger is a separate idempotent step over
`host_node_metadata`, `host_node_tasks`, `host_node_executions`, and
`host_node_events`; this release renames the task's agent column and refuses an
earlier ledger by name. Stop the node service, take the consolidated backup,
delete only `<renoa-home>/state/node.sqlite3`, and apply the canonical Host reset
to `<renoa-home>`, using a fresh subdirectory inside that consolidated
backup. The node runs in the shared Host, whose plugins, MCP state, skills and
shared registry are mutable shared state, not derivable node configuration.
Keep `<renoa-home>/credentials/models.sqlite3`, then start the daemon again.
Each surface store is its own step: the Slack store owns
`identity`, `sessions`, `conversations`, `requests`, `messages`, `receipts`,
`deliveries`, `bot_channels`, `bot_channel_labels`, `setup_actions`,
`automation_deliveries`, `automation_delivery_cursor`, and `automation_context_receipts`;
the Telegram store owns `surface_identity`, `surface_sessions`, `conversations`,
`updates`, `delivery_messages`, and `surface_actions`, and binds the configured
agent in `surface_identity`; it refuses an earlier schema by name, so delete
the Telegram surface store after the Host cutover and re-pair. Because no transaction
spans them, a crash between steps leaves each store internally consistent and
every step repeatable; a surface whose stored agent id no longer exists fails
closed until it is provisioned against the current Host.

## Agent-driven changes

The full intended extension lifecycle and its staged proof plan are recorded in
[`renoa-extensions-north-star.md`](renoa-extensions-north-star.md).

The GUI is a surface, not the sole controller. `LocalHost` methods and each
agent's `plugin_manage` tool reach the same `PluginManager`; a future Waku
view will call that Host path rather than own extension state:

```text
human surface --\
                 -> effective session/agent policy -> Host operation
running agent --/                                      -> durable change
```

The current deliberate full-access policy permits search, lookup, inspect,
install, list, connect, and authorize without a second plugin approval prompt.
Service OAuth consent is authentication, not another Renoa permission decision.
A later restricted agent definition will gate the same management binding through its
one effective permission scope. An agent may exercise that authority but cannot
broaden it.
MCP registry attachments are visible at the next lookup; static runtime changes
wait for a new operation and never mutate an active manifest.

The kernel and the trusted Host enforcement path are outside agent-managed
modification.

### Persistent agents

The `renoa.agents` plugin exposes the canonical agent creation operation. The
primary schema accepts a name, job rules (`instructions`, stored as `job` so the
preset base stays intact), a purpose, exact machine tools,
provider/model/reasoning defaults, behavior, documents, and existing connections.
When `preset_id` is omitted, creation uses `renoa.app.v9`. Explicit behavior,
documents, model, and tools override template defaults; an explicit empty tool
selection removes every template machine grant. Fresh sessions consume
the stored model preference, while saved conversation selections remain separate.
Creation validates the requested model against the enabled provider catalog before
writing agent state. Receipt replay returns the original definition without
requiring another provider catalog lookup.

Identity, typed provenance, operational settings, exact machine selection, and
connections are persisted in one root row and normalized children. Each named
connection must have a complete catalog. Stable operation identities make identical
retries return the same child. Model tool-call identity determines the operation
id. Every child receives plugin management, discovery, and invocation by default.
An agent can select any machine grants for a child, but cannot change its own
grants through this plugin. Definition and document resolution happens again at
the next admitted turn; an active kernel operation retains its frozen manifest.

`agent_manage list` returns compact pages of 20 definitions with identity,
name, preset id, tools, and connections plus a continuation cursor. Exact
definition lookup is separate. Agent inventory includes persisted agents.
`agent_manage rename` edits the Host display name with an expected-current-name
check and a durable operation receipt; an agent may rename itself, and renaming
another agent requires the actor's enabled `renoa.agents` plugin.
Replay returns the original rename result; replaying a creation operation
returns the definition that operation committed, and later edits (rename,
capability changes) are not reflected. Agent identity, sessions, workspace,
tools, and connections remain intact.
Names should be short job labels, such as X Desk, News, or Research. Slack
projects display-name changes onto the existing channel by its retained ID.
Slack projects the Host agent inventory into dedicated private channels and
invites the operator. Its own catalog records provisioning state and conversation
bindings; creation recovery and external channel IDs remain surface concerns.
Plain messages in a dedicated channel route to that agent. The adapter
also persists a concise interface-capability snapshot with each admitted prompt,
so the model can distinguish automatic surface behavior from connected MCP
capabilities. This remains surface-owned input, not Slack policy in the Host or
kernel. Shared agent memory must not determine the active message surface. Slack also
supports optional `!agent <id>` routing in DMs and ordinary threads: admission persists the
target Agent alongside a fresh Session before acknowledging the command. Earlier
queued requests retain their targets. `!new` keeps the selected Agent; `!agent arcee` returns to the operator in a fresh conversation. A separate channel
thread can keep another conversation open. Agent working directories live
under the Host's `agents/<agent-id>/workspace` directory.

The following behavior describes the remaining product direction. Definition edits and structured generated-artifact management remain open. Host-owned
automations and Slack result delivery are implemented below.

For example, the user asks Arcee to create a news-digest agent with selected
sources, research tools, and a document-generation capability. Arcee uses Host
management operations to create the agent's definition and durable Agent
Instance, select available capabilities and account connections, and request a
Slack conversation binding. If a needed capability is missing, existing
plugin management supplies the installation/authentication path; mentioning
a tool in instructions never makes that tool available.

The agent is independently addressable and retains its own conversations,
working preferences, and output references. It can answer a direct message or
run a standing digest task on a schedule. It remains present when Arcee's
creating turn finishes, when either agent is idle, and across Host restarts.
A temporary delegated run may reuse agent execution primitives, but completing
that run and deleting a persistent agent are different lifecycle actions.

The Host must retain distinct relationships:

- the definition describes the agent's instructions and selected components;
- the Agent Instance identifies the persistent agent;
- the creating-agent relationship supports the operator/agent hierarchy
  without making the creator's current session own the agent's lifetime;
- a surface binding maps an external conversation to the intended agent and
  session; the Slack channel is not the Agent identity;
- an automation supplies a standing request, schedule, timezone, and delivery
  destination; each occurrence submits ordinary identifiable work; and
- an output reference identifies a durable artifact independently of its
  Slack attachment or notification.

The personal Renoa installation owns these records. A Slack application may
route several agents through separate channels or threads; creating a
agent does not require creating another Slack application or bot token.
The control panel may group agents by surface and nest agents beneath
their creator, while the underlying identities remain independent of that
presentation and can acquire another surface binding later.

Human controls and model-facing management tools must invoke the same typed
Host operations. Arcee can create and configure the agent; the agent
can update its own automation in response to the user's instruction. Changing
`0 16 * * *` to `0 14 * * *` updates the existing automation with an
explicit timezone and reports the next occurrence. It must not silently add a
second automation or mutate an already executing occurrence. A scheduled request
and an interactive request use the same session-admission and ordering rules.

Creation spans local durable records and external surface actions. Retrying an
interrupted creation must resolve the same agent and automation, reconcile
surface provisioning, and expose partial failure without claiming a usable
channel exists before its binding is confirmed. An automation update needs a
durable identity and revision check so concurrent edits cannot overwrite one
another unnoticed. These guarantees must be tested through actual Host
management callers rather than implemented only in an operator's prompt.

The first complete Slack milestone must prove: Arcee creates one news
agent; the user talks to it directly; a manual and a scheduled digest use
its configured capabilities; a generated document remains retrievable; the
user changes the schedule through conversation; and restart preserves the
agent, its relationships, and the updated automation without duplicate creation
or admission. The parent/child roster must be inspectable through management
operations before the control panel visualization is built.

This slice retains the deliberate full-access starting policy through the
configured tools and OS/workspace environment. Approval dialogs, automatic
review, general workflow graphs, and execution migration are not prerequisites.
Exact storage schemas and wire fields remain implementation decisions and are
introduced only with a consuming execution path or invariant test.

### Messaging other agents

`agent_roster` and `message_agent` belong to `renoa.agents`, so the owner's
switch for that plugin governs them. The Host offers them as resident tools
once a node has attached an `AgentPeers` port (`LocalHost::attach_agent_peers`);
a Host with no port, such as one run without a coordinator, shows an agent
neither tool. Once a node has attached, the tools stay offered, check
`renoa.agents`'s enable switch on each call, and while that node's coordinator
link is down they fail with an error that says to try again. The port has two
methods: the agents this agent can message now, without itself, and delivery of
one message. The Host knows nothing of how a message travels, and an agent sees
names (plus each agent's optional `purpose` and `primary` marker), never routes.

`agent_roster` takes no fields and returns
`{"agents": [{"name": ..., "primary": true, "purpose": ...}]}` (omitting
`primary` when false and `purpose` when unset, with the primary agent listed
first). `message_agent` takes `to`, an agent's name as the roster lists it
(matched without regard to case), and `text`. It sends and returns; the answer
arrives later as a new message in the same conversation, so the text should say
what to send back. Delivery needs the executing command, so the tool refuses
outside a turn that is answering a message. The message identity derives from
the command and the tool call, so replaying the call re-sends the same message.

A failed call says what was wrong and whether repeating it could help. A
refusal says that repeating the same call straight away would be refused again;
an unavailable port says that trying again in a little while may work. For
`message_agent` both also say that nothing was sent, and so does a failed
lookup of the roster: it is read before any send and changes nothing, so it
never reports an unknown delivery. Only a send whose answer was lost reports
that it is not known whether the message was delivered, and what sending it
again would do; a cancelled send says the message may have been delivered.

Both tools answer a malformed call in the shape the agent-facing tools share:
the field, what it received, what it expected, and a correct call.
Neither tool states or knows a limit on the length of an exchange.

### Host-owned automations

`automation_manage` and `LocalHost::manage_automation` share typed creation, revision-checked
replacement, and manual-run operations. An agent manages its own automations; managing
or reading another agent's automations requires its enabled `renoa.agents` plugin.
Every agent discovers automation tools through `renoa.automations`. This is Host
management policy; selecting machine tools
and account connections remains independent. List returns bounded pages with exact
automation IDs, standing tasks, timing, enabled state, revision, and next due time. Model-facing lists omit full standing tasks; `get` reads one
complete automation for inspection or editing.
An automation a compiled plugin owns, such as `renoa.memory`'s nightly run or
its note pass timer, is
outside these operations: no agent lists, reads, changes or runs it, and its
results are not listed (see the triggers point in
[`renoa-extensions-north-star.md`](renoa-extensions-north-star.md)).
Pausing sets enabled=false; it leaves an already admitted occurrence intact.
`delete` requires the current revision and records a durable deletion marker in
Host schema 19 while disabling the automation and incrementing its revision. Deleted
automations disappear from listing/get and reject update/manual-run operations; they
cannot be re-armed. Already admitted runs finish. Once none is in flight, the
deletion removes the automation's runs and blanks its name and standing task in
its row and receipts; a receipt keeps its request only as a SHA-256 digest. The
row, the deletion marker and the receipts stay for exact replay: a retried
operation still gets its original answer, without the removed text, and replaying
creation does not resurrect a deleted automation. The purge also marks the
automation's own conversation, the RCP task named by its id and the Host session
that task ran in, for deletion. The node that owns the schedule deletes the task
through RCP `DeleteTask`, then the session's files, then its ledger's copy of
the task, and only then clears the mark, so an interrupted deletion is retried; it
checks while nothing is due, at most every 30 seconds, and logs
`automation_conversation_deleted`. A coordinator that still has an unterminated
execution for the task refuses, and the node retries later. An automation that
answered in the conversation it was created in has no task of its own; its runs
there stay part of that conversation. Only the node that ran a task holds its
session, so with several nodes another node's copy is not deleted. Each purge
logs one `automation_purged` event with its counts; nothing is archived. Deletion and its
receipt commit atomically, and cancelled/stale/unauthorized requests change nothing.

Host schema 16 introduced automations (then named routines), management receipts, and
occurrence records. A tool operation derives its stable identity from the session,
command, and tool call.
Replaying a management operation returns its original result even after a later edit;
conflicting input and stale revisions fail. Creation targets an existing Host
agent, not a Slack channel. No surface identifiers or credentials appear in
automation records. Each run's result is kept with the run and read through
`automation_results`.

The execution node (`renoa-node`) owns one scheduler lease per Host directory.
It admits one occurrence at a time and hands it on until its result is recorded.
Admission persists the occurrence ID, the exact message it will submit, target
Agent, scheduled time, and actual admission time before the run is submitted.
Advancing the schedule commits in the same transaction.

Repeating schedules use either
`{"kind":"cron","expression":"30 9 * * 1-5","timezone":"Asia/Kolkata"}` or, for
checked watches only, `{"kind":"interval","every_seconds":5,"until":"2026-10-30T11:00:00+05:30"}`.
Cron expressions have five
fields, minute, hour, day of month, month and weekday, each accepting `*`,
values, ranges, `/` steps and comma lists, with `JAN`–`DEC` and `SUN`–`SAT`
names and 7 as Sunday. When both day of month and weekday are restricted, a day
matching either runs; a field starting with `*` is unrestricted. The timezone is
required and must be an IANA name. Runs must be at least five minutes apart for
unconditional automations (or one minute apart when gated by an optional Code
Mode `check`), which the minute field alone decides, and an expression that
never runs is refused. Repeated fall-back times run once and nonexistent spring
times shift forward across the gap. Interval schedules accept `every_seconds` in
`5..=3600`, require a `check` gate, and accept an optional RFC-3339 `until`
cutoff after which the watch automatically disarms. Downtime coalesces missed
times into one occurrence. An unconditional recurring occurrence admitted more
than half the gap to its next occurrence after its due time (3 hours for
`0 */6 * * *`, 36 hours for a Friday run of `0 9 * * 1-5`) is recorded as
skipped, with the reason, in the admitting transaction and never executes;
checked watches evaluate on wake rather than skipping for lateness (while an
`interval` watch past its `until` cutoff disarms without evaluating).

An automation may optionally carry a Host-evaluated Code Mode `check` (`script`,
1–8192 bytes, `disarm_on_trigger`, and optional `cooldown_seconds` in `0..=86400`),
stored in `host_automation_checks` (Schema 59; `cooldown_seconds` added in
Schema 61) alongside bounded persisted JSON object `state` (8 KiB max). Creation
or update with `check` is refused before commit if Code Mode is not configured on
the Host. When a checked automation comes due, the Host runs the script in its
pinned Monty worker (4 waves / 8 plugin calls / 15 s wall limit) with `state`,
`now_ms`, `last_checked_ms`, and `last_triggered_ms` globals, permitting only
enabled compiled Host tools marked read-only (`host:*`) and MCP tools whose
discovered catalog declares `readOnlyHint: true` (`mcp_tools.read_only`).
Returning `False`/`None`/`{"wake": false, ...}` updates `state` and advances the
schedule without creating a run or calling a model; returning `True`/`{"wake": true, ...}`
atomically commits `state`, enforces `cooldown_seconds` (persisting `state`
without admitting a duplicate run when `evaluated_at_ms - last_triggered_ms <
cooldown_seconds * 1000`), disarms the automation when `disarm_on_trigger` is
set, the schedule is `once`, or an `interval` watch reaches `until`, and
otherwise admits one durable run with any bounded `context` (16 KiB max) wrapped
in `<untrusted_check_output>` ahead of the standing task. The node signals the
scheduler loop immediately on a committed wake so checked triggers do not wait
on the idle poll interval. On success, `last_checked_ms` records the
evaluation's `now_ms` cutoff (never advancing on failure) so time-window scripts
do not miss events between evaluation and commit. Pending checked wakes still
allow due ordinary schedules with an earlier or equal `next_due_ms` to admit
first so alternating watches cannot starve ordinary schedules. Stale check
evaluations whose automation changed in flight are discarded; invalid or stale
tool references, permission denials, unavailable plugins, and auth/OAuth errors
are fatal (cannot be swallowed by script `try/except`); three consecutive check
failures (or one failure on a `once` watch) pause the automation and record one
`Failed` run and an owner problem item with `action: open` (instructing the
owner to fix and re-enable rather than offering `run_now`, which bypasses the
check gate). Deleting a checked automation removes its `host_automation_checks`
row and scrubs `check` from its retained mutation receipts.

The submitted message is one context line, a blank line, and the standing task:
`(Scheduled run "Morning digest", due 09:30 IST.)`. The due time is the local
time and zone abbreviation of a cron schedule, or UTC seconds (`HH:MM:SS UTC`)
for an interval schedule; a one-time run's time is in its
own task and is left out. A run admitted more than five minutes late adds
`Started 2 h late.`, and a `run_now` run reads `(Requested run of "Morning
digest".)`. The line is built at admission, so a resubmission after a restart is
the same command. A manual run retains the normal recurring schedule and cannot
overlap another admitted occurrence of that automation.

One-time schedules use `{"kind":"once","at":"2026-09-08T14:00:00+05:30"}`.
The timestamp must include an explicit UTC offset or Z, and must be in the future
when creating or re-arming an enabled task. Relative requests are resolved by the
agent against the current date/time and the user's timezone. Disarming and
incrementing the revision commit together with the only timed occurrence's
admission; the retained due time is historical while enabled=false. An overdue
armed one-time task runs once, however late. A crash resumes its admitted run even though it is
already disarmed. Its result and record remain afterward, within the retention
limits below.
`run_now` also disarms a one-time task, avoiding a second run at its original time;
a fresh explicit `run_now` may run a disabled task again. Pausing and editing an
unchanged overdue task are allowed. Re-arming requires a future timestamp and the
current revision; admitted work is unaffected by subsequent edits.

`follow_up` is the short way for an agent to check back on something:
`{"note": "Ask whether the table was booked", "after_minutes": 1440}`. It
creates a one-time automation of the calling agent, due `after_minutes` (5 to
43200) from now, from the conversation it was called in, so the note comes
back there as the run's standing task; it is named `Follow-up: ` and the note's
first line, and marked in `host_automation_follow_ups`. Its operation ID comes
from the session, command and tool call, and its receipt keeps the call's own
fields, so a replay returns the follow-up it created. An agent may have 20
follow-ups waiting, enabled and not yet run; the 21st is refused with how to
make room. A run that succeeded in its conversation deletes its follow-up in
the transaction that records it, through the deletion and purge above. A run
that failed, or that went to a conversation of its own because its
conversation was gone, keeps its follow-up, disarmed, with its result and its
feed item, as any one-time automation; so does a follow-up the agent re-armed
with `automation_manage`. A follow-up set during a heartbeat comes back to the
heartbeat's conversation as an ordinary run, not a quiet one, so what it writes
wakes the owner as a reply does. Each refusal says what was wrong and how to
fix the call; a call ID reused with other fields is refused and sets nothing.

A `plugin_manage` call that shows the person a setup link ends its turn there
and comes back the same way, when a setup runner is attached in its process:
the node that owns the Host's schedule runs it, so one process replays saved
calls. With no runner, the turn waits for the person as before. Before the
agent hears it is waiting, the Host saves the call under its operation in
`host_plugin_setups` (schema 52, an agent-owned table); an operation that
already holds a different call is refused. The runner replays each saved call
with no one to show a link to, so it adopts the credential intake or sign-in
that same operation saved, and waits for the person until 30 seconds past the
link's expiry, or 16 minutes when the link has none; a sign-in no earlier turn
showed is refused as needing the person. One transaction then removes the row
and sends what came of it into the call's conversation as a follow-up due a
second later, which the 20-waiting limit never refuses. The service's text in
it is quoted as data. A link that expired comes back saying so. A Host that
stops keeps its saved calls and replays them on its next run.

`automation_results` exposes finished-run summaries, each with its status
(succeeded, failed, or skipped) and its failed tool call count, and exact run
lookup through Host APIs. An agent reads only its own results; reading another agent's results
requires the actor's stored selection to contain `agent_manage`.
Listing is bounded to 20 results, newest first, with sequence pagination; exact
lookup returns the retained task and output. This path does not execute the
automation and remains available from any surface.

A run is a command on an RCP task, submitted under the occurrence ID by the
node's `automations` surface. An automation that its own agent created from a
conversation records that Host session as its origin, and its runs go to the
task executing in that session, so the result appears wherever that task is
attached, such as its Discord channel, and the conversation remembers it. An
automation created for another agent, by the owner, or outside an RCP task runs
in a task of its own whose identity is the automation's. The command executes
like any other on the node, with the agent's stored definition, workspace, and
selected Host connections; its execution time enters the durable user-turn time
context. A run keeps its occurrence ID until its result is recorded, so after a
restart the scheduler submits the same command again, to the task the node
ledger already records it in rather than one resolved afresh, unless the ledger
already holds its end, which is then the result without a second submission;
the coordinator keeps one copy, and the node re-drives an interrupted execution through the kernel. Once
the node ledger holds the command's terminal event, the node records the result
on the run: the final answer, or the failure or cancellation reason, with a
status and the number of tool calls that returned an error. A completed
execution succeeded even when some of its tool calls failed; the count shows
them. A failed or cancelled execution failed. A run of a compiled plugin's
trigger runs on the node beside the schedule, one at a time, so an agent's run
due meanwhile is submitted on time, and its result reaches surfaces while the
plugin run is unfinished. A `renoa.memory` reminder, though its plugin owns
it, runs as an agent's run: its submission is Mnem's message for the item,
chosen when the run is admitted, and it goes to the conversation the plugin
chose then; a node with no task for that conversation fails the run instead
of opening the automation's own task. A `renoa.owner` heartbeat runs in the Host (`HOST_RUN`) as a background turn
inside the agent's latest single-principal conversation (or an isolated fallback
session when none exists), preempting cleanly on incoming owner activity and
collapsing in later model context to a compact receipt. A draining node stops
the Host's memory runs and
waits for the plugin run in flight, leaving one stopped part way unrecorded;
shutdown drops it. Either way the next scheduler resumes it. A run the coordinator refuses, for
example because its agent no longer exists, failed with the refusal as its
result. An execution that fails in a conversation's task appears in that
conversation; a failed, refused or skipped run of an automation with no open
`problem` also opens one in the owner's feed (see "While you were away"), and
every run is visible through `automation_results`, the Control Room, and the
node's `automation_finished` and `automation_skipped` log events. A Host failure the
schedule meets is logged as `automation_schedule_unavailable` and asked again
a second later; a run whose result could not be recorded stays admitted and
is submitted again under its own identity. A catalog another writer holds
past its busy timeout is asked again for as long as it stays busy. No
scheduler failure ends the node, its connections, or its turns. From the
fifth other Host failure in a row, or at once after a failure that stops the
schedule, which then starts it again, the schedule is failing: each failure
is logged at error level as `automation_schedule_failing` with the count,
the wait before asking again doubles from two seconds to at most a minute,
and the node writes no heartbeat. A tick that schedules or finds nothing due
starts the count again, logs `automation_schedule_recovered`, and writes the
heartbeat at once. A due automation, or an admitted run, whose row does not
decode or whose schedule cannot be computed is left as it is and the others
run; it is logged as `automation_unschedulable` once per automation and
error in a process, then at most every ten minutes with the count of ticks
it was met on. A compiled plugin's run that fails or panics stays admitted
and is held back two seconds after its first failure in a row, doubling to
at most five minutes, logged as `automation_plugin_run_failed` with the
count. While it owns the schedule and the schedule is not failing, the node
writes a heartbeat every 30 seconds, which Host observation reports as
`automation_scheduler.heartbeat_ms`. A failing scheduler shows only as those
error logs and a heartbeat that stops advancing in Host inspection: nothing,
not `renoa-deploy health` nor the Control Room, reads the heartbeat's age or
raises it. Credential and OAuth links reach the owner privately, as for any
other command.

At Slack chat admission, schema 8 appends up to eight newly relevant delivered chunks (4,000
characters each) and their run IDs to the durable user-turn context. Selection
requires the same channel and Agent, and only confirmed sent chunks qualify.
The snapshot and its result references commit with the request before acknowledgment;
replay cannot add later outputs or change the admitted input. Completed uncancelled
turns suppress subsequent duplicate insertion in that session; fresh sessions can
recover recent results. Cancelled or still-queued turns do not consume this context.
Earlier system/history prefixes stay unchanged. Full/older outputs remain accessible
through `automation_results`, including after compaction or when delivery is uncertain.

Slack projects completed Host results into its own durable outbox. Projection and
cursor advancement commit together, even if a channel is not ready. Delivery resolves
each agent's ready channel binding; one unbound agent does not block other agents.
The adapter marks posting intent before calling Slack; rate limits retry and uncertain
posts remain unknown rather than being blindly duplicated. Slack downtime delays
notification while the Host continues execution. RCP surfaces see a run and its
result through the task journal instead. This slice delivers text and durable
workspace file references; binary artifact upload and general workflow graphs remain
separate work. An agent's files remain retrievable through that agent's configured file tools.

The `renoa-host` launch JSON contains optional `home`, `model_bridge`, `providers`,
`provider`, `model`, `model_auth_store`, and optional `reasoning`, `mcp_adapter`,
`code_mode_worker`, `mcp_registry_adapter`, `shared_plugin_registry`,
`plugin_provider_families` (Host-reviewed family and exact-origin arrays), and `oauth_relay` (origin and private
device credential path). These are Host settings; there are no Slack tokens or
channel IDs. `renoa-host` provisions, edits, renames, inspects, and resets; it
runs no service.
Host schema 17 adds durable display-name edit receipts.
Schema 18 admits the one-time schedule variant; older readers cannot decode it.
Schema 19 adds automation deletion markers consumed by listing, lookup, and admission.
At that migration, all processes sharing the Host had to support schema 19 before
restarting. The current schema and later migrations are summarized in the
catalog schema history below. The Host tests exercise model-driven creation, the
recorded origin, and agent rescheduling; the node tests exercise a run answering
in its conversation, a run in a task of its own, and a node restart during a run
that neither drops nor repeats it.

## Catalog schema history

Host schemas 20 through 23 added the GitHub review tables
(`host_review_repositories`, `host_review_operations`, `host_review_requests`,
`host_review_deliveries`, `host_review_runs`, `host_review_jobs`, and
`host_review_publications`) and their execution timing.
Schema 24 adds `host_automation_owner_mutations` for authenticated owner receipts,
preserving existing agent receipts and their foreign-key restrictions.
Schema 27 is the clean break: it drops the retired agent-owned tables
(`host_agents` in its old shape, `host_bots`, `host_bot_tool_selections`,
`host_bot_tool_operations`, `host_bot_renames`, `profile_mcp_connections`,
`profile_mcp_tools`, `profile_skill_bindings`, `skill_source_rejections`, and
the agent skill bindings) and recreates the canonical `host_agents` root and its
normalized children in their current shape. Host identity, MCP catalogs,
connections, authorizations and credentials, installed plugins, skill revisions,
shared registry state, and provider credentials are preserved. The bounded reset
that clears agent rows and session directories, and the deployment procedure that
surrounds it, are described in the clean-break section above.
Schema 28 adds the immutable `result_json` snapshot to
`host_agent_creations`, so retrying a creation operation returns its exact
original result even after later edits to the live definition.
Schema 33 retires the GitHub review service. A schema 28–32 catalog drops the
seven `host_review_*` tables in place, each child before the parent it
references; the reset drops them from an earlier data root with the other
retired owners.
Schema 34 renames routines to automations. A schema 28–33 catalog renames the
`host_routine_*` tables, their `routine_id` columns, and the pending-run index
in place, keeping every row, and moves stored `renoa.routines` plugin
activations and their receipts to `renoa.automations`. The reset drops the
routine tables and recreates the automation tables empty.
Schema 35 moves automation runs onto RCP tasks. A run drops its private
`session_id`, and an automation gains `origin_session_id`, the Host session its
own agent created it from. A schema 28–34 catalog changes both in place, keeping
every row; an automation created earlier has no origin and runs in a task of its
own.
Schema 36 records a failing shared plugin registry synchronization. A schema
28–35 catalog gains the empty `shared_plugin_registry_sync` table.
Schema 37 gives every finished automation run a status, a failed tool call
count, and a finishing time, and records the scheduler's heartbeat. A schema
28–36 catalog derives each finished run's status from the failure texts earlier
schedulers wrote, `failed` for those and `succeeded` otherwise, and leaves its
tool call count and finishing time unknown.
Schema 38 replaces daily and interval schedules with cron and renames a run's
`prompt` to `submission`, the message it is sent. A schema 28–37 catalog keeps
each earlier run's task, which is exactly what it was sent, and refuses to
upgrade while an automation or a replayable receipt still holds a daily or
interval schedule, since neither has an exact cron form.
Schema 39 bounds run history. Each automation keeps its newest 50 finished runs,
none finished more than 30 days ago (a run recorded before schema 37 ages from
its admission); unfinished runs are never removed. The count limit applies when
a run of that automation finishes and the age limit on the scheduler's
heartbeat, and each removal logs `automation_runs_pruned`, counting the feed
results removed with their runs (schema 46). Run history gains
indexes on `(automation_id, sequence)` and `(agent_id, sequence)`. The upgrade
purges automations deleted before deletion removed their data.
Schema 40 records the deleted automations whose own conversation is still to be
deleted. A schema 39 catalog marks the automations it already purged.
Schema 41 moves turn timing from agent behavior to `renoa.time`: behavior loses
`turn_timing` in every agent, in every stored definition receipt, and in every
stored creation request, so a retried creation still replays; an agent
that had it off gets `renoa.time` turned off, and per-agent plugin settings gain
their table.
Schema 42 marks the Host's main agent. Schema 43 rebuilds the compiled-plugin
table so its `CHECK` admits `renoa.memory`, copying every stored activation and
adding none.

## Local CLI

The local CLI exposes these operations without a browser:

```text
renoa-host /absolute/host.json provision /absolute/provision.json
renoa-host /absolute/host.json agent-tools /absolute/edit.json
```

A provision file is the canonical creation request in camelCase JSON:
`operationId`, `name`, `instructions`, and optional `presetId`, `tools`, `model`, `behavior`, `documents`,
`connections`, and `automation`. `provision` calls the same durable creation
operation as `agent_manage` with a `System`/`Provisioning` actor and starts no
model or surface. Repeating the same request is idempotent;
reusing an operation id with a changed request conflicts. An `agent-tools` edit
contains `operation_id`, `id`, `expected_revision`, and `tools`.

## Locked decisions

1. The Host, not a surface or loop, resolves runtime composition.
2. `renoa-local` is the first concrete Host; no competing Host crate is added.
3. Agent identity and runtime assembly remain separate.
4. (Superseded by the canonical agent definition.) Agent definitions, installed
   capabilities, and resolved runtimes remain distinct.
5. The exact runtime is frozen by the kernel per operation.
6. GUI and agent changes will use the same Host management semantics.
7. (Superseded by exact capability selection.) V0 adds no permission model, but
   an agent runs with full access through exactly the capabilities its stored
   selection names.
8. Provider, workspace, surface, and future permission policy stay outside the
   kernel.
9. (Superseded by canonical agent storage.) The Host stores durable agent
   definitions in `host.sqlite3`, persists the exact agent id per session, and
   fails closed when that definition is unavailable.
10. (Superseded by agent-scoped selection.) Installed packages, MCP catalogs,
    and immutable skill revisions are one Host inventory; access and activation
    are explicitly agent-scoped.
11. (Superseded by agent-keyed traces.) Every trace database identifies its
    Agent and Session.
12. The Host owns OAuth coordination, client-registration policy, and secret
    references; the MCP adapter speaks the protocol, while packages, surfaces,
    the loop, and kernel never own credentials. Callback transport is selected
    once during Host composition and reused by every OAuth path.
13. A headless surface may carry a short-lived encrypted credential-intake
    action, but only the execution Host stores and uses the plaintext. A failed
    setup, authentication, or discovery never publishes a new connection and
    never replaces a working one.
14. Shared package availability is a Host concern. The package registry carries
    immutable package bytes and ordered revisions only; it never becomes RCP,
    remote execution, credential distribution, agent authorization, or
    surface state.

## Open decisions

- future Host schema migrations beyond the implemented catalog version;
- historical resolved-binding retention across explicit catalog/definition
  changes for unfinished-operation recovery;
- explicit skill deactivation, active-revision upgrade, source configuration,
  and immutable-package garbage collection;
- editing agent instructions and connection selections beyond the existing
  capability edit;
- permission vocabulary, scopes, and enforcement;
- public package discovery, updates, rollback, removal, and garbage collection;
- Host management beyond the personal HTTPS panel, including remote CLI
  enrollment and broader configuration operations;
- whether capability changes pause and continue a task through one or more
  internal operations; and
- process placement and supervision for multiple concurrent local Agent Instances
  beyond the existing durable agent definitions and multiple Sessions per Agent;
- credential, connection, and agent-definition distribution
  across Hosts or nodes; and
- surface routing and cross-node continuity, which remain future RCP/product work.

These remain open deliberately. No placeholder contract should make them
appear settled.

## Proven slices

The Host foundation proved that:

1. `renoa-local` resolves the existing model adapter, durable compaction strategy,
   and complete local tool set into a kernel `Runtime`;
2. the local headless runner executes its real coding turn through
   `renoa-kernel`, not the legacy harness;
3. the frozen manifest names the model and the exact workspace tool bindings;
4. the existing real workspace edit and Bash cancellation paths remain green;
   and
5. ACP, RCP, package installation, permissions, and UI code remained outside
   that coherent foundation slice.

The next consumer slice is also complete: ACP talks only to `LocalHost` and
`AgentSession`, loads and binds provisioned Alpha agent identities, admits stable turn IDs,
streams transient model and tool events, durably cancels active effects, and
projects final answers from semantic history. Exact redelivery is proven both
within one process and after restart. Concurrent admission cannot leave ghost
work, pre-cancelled turns are not admitted, unknown effects do not wedge the
session, project instructions refresh per turn, session publication is atomic,
and torn runtime logs remain appendable. Per-turn trace rows preserve ordered
model/tool flow without entering kernel truth. The legacy harness crate is
retired.

The Host is now agent-generic while ACP deliberately selects one configured
Alpha agent. A deterministic non-Alpha agent definition reaches the model with
its own instructions,
persists its exact Agent/Session trace identity, survives Host restart,
and fails closed when reopened without its stored definition. One MCP
catalog can be selected by two agents without copying it, while selecting it
for one agent alone does not leak access to the other. This prepares the Host
for additional agent definitions without inventing surface or permission policy.

The first hosted surface registers Arcee and maps each allowlisted private
Telegram topic to one caller-identified Host session. It persists an update
before advancing the polling offset, preserves request identity across process
loss, re-drives kernel-owned execution, and never blindly repeats an uncertain
Telegram final send. `/new`, `/compact`, `/status`, `/model`, `/reasoning`,
`/cancel`, native draft
stopping, bounded live drafts, and exact-agent execution cross the real Host
path. Telegram keeps only ingress, topic mapping, and delivery state; it does
not copy Agent history or runtime composition.

The worker registers its request cancellation token before loading an executable
session. A durably cancelled request that has never reached the kernel returns
`Stopped.` without model, MCP, or trace dependencies. Existing sessions are still
checked under kernel ownership: settled outcomes replay, changed content
conflicts, and unfinished work receives a stable durable cancellation request.
Unfinished work still needs its bound runtime to settle through normal recovery;
the Host does not fabricate a terminal result when execution dependencies fail.
Cached sessions apply the same check before preparing execution.

The same Host path now admits explicit compaction as a typed control operation.
Its summary, checkpoint activation, result projection, exact redelivery,
cancellation, and post-restart usage restoration are kernel-backed; no surface
owns or reconstructs that state.

The first extension path is also complete. `LocalHost` registers direct no-auth
or exact `gh`-referenced MCP connections, runs the replaceable Node adapter for
bounded discovery and invocation, atomically publishes catalogs and tool
attachments, and restores them after process restart. Every assembled agent
runtime is offered two fixed registry tools regardless of catalog size, and
the stored selection decides whether they bind. Search is a bounded
`SafeToReplay` read; execute carries an exact catalog reference through the
normal loop and kernel as a `NeverReplay` effect. Exact registration retries
converge, identity changes conflict, failed refresh publication preserves the
previous snapshot, stale references fail closed, structured details stay
outside model context, unknown calls are not replayed, and schemas v1 and v2
migrate to v3 without losing catalog state. A live registry object observes a
newly committed attachment, and broad browsing of 1,000 tools exposes no schema. No
kernel type or table changed.

The first OAuth connection path is also complete. One `plugin_manage`
invocation can register an OAuth package connection, open PKCE browser
authorization, persist the callback before acknowledgement, perform one code
exchange, discover and attach the authenticated catalog, and make it visible
without a restart. Credential state is bound to the exact MCP endpoint and
stored only in Secret Service. Browser cancellation resumes without repeating
registration; concurrent sessions perform one rotating refresh; and a lost
credential exchange becomes durable unknown instead of being replayed. A
completed or definitely failed management operation is receipt-backed, so the
same session/command/tool-call identity causes no second authorization flow.
Host schema v8 adds the connection kind, non-secret recovery phases, and bounded
semantic receipts. Schema v9 adds durable CIMD, pre-registered-client, and DCR
policy while preserving existing OAuth connections as DCR. New model-initiated
connections select that internal policy from verified metadata. Client credentials
remain named Secret Service references; no kernel or RCP type changed.
Schema v10 adds validated generic credential header names and public prefixes;
existing connection kinds migrate without changing identity or catalog state.
Schema v12 preserves existing loopback flows and adds the alternate callback
relay identity. A real headless Host proof survives interruption, consumes a
durable callback from the coordinator, stores it locally before clearing the
relay, completes exchange, and handles provider rejection by the same rule.
The relay contains no PKCE verifier or token, and no kernel type changed.
Schema v13 lets OAuth attempts exist before an active connection. Encrypted
credential intake, authorization, and discovery therefore complete while the
old connection remains authoritative; one transaction publishes a successful
candidate, while failure publishes nothing.

The standalone Agent Skills path is now complete. Alpha sees two additional
constant schemas regardless of skill count. Search imports standard global and
workspace `.agents/skills` directories on demand, returns only up to 200
name/description pairs, applies explicit workspace-over-global precedence,
isolates invalid entries, and observes additions without a Host or surface
restart. Load durably pins one immutable revision per name and reattaches its
exact instructions on later operations. A real Alpha session
loads a project skill, hot-loads a newly added skill, compacts, restarts the
Host, and continues with both exact instruction sets. Historical tool results
remain durable while model-facing duplicates become receipts. Schema v4 owns
the shared records; the kernel, ACP, Waku, and RCP receive no skill-specific
storage or protocol path.

The first portable package path is complete. The Host validates Agent Plugins
1.0 manifests locally, isolates invalid or unsupported MCP entries, denies
symlinked fixed components, and publishes exact full trees under a verified
content digest. The public `LocalHost::manage_plugin` API and fixed
`plugin_manage` tool consume
one canonical typed request dispatcher. Complete and model-facing schemas are
derived from that contract. Local packages, standalone skills, pinned public
GitHub sources, researched MCP endpoints, and installed revisions converge on
one immutable library. Host bootstrap MCP registration also creates a package.
Schema v6 stores package metadata, public MCP
headers, and only named Secret Service references. Schema v7 preserves plugin
homepage metadata and imports package skills without changing existing source
bindings. An Exa-shaped package is
inspected, installed, connected through the real Node adapter with its public
header and just-in-time bearer, and observed by the existing live registry;
the key never enters Host SQLite. A skill-bearing package is installed and
becomes searchable live; invalid and colliding skills remain visible component
failures. No kernel, loop, ACP, Waku, or RCP type was added.

The first public discovery path is also complete. The Host supervises a
replaceable Node adapter over one bounded versioned process contract.
`plugin_search` with source `official_mcp_registry` queries the official MCP Registry's stable `v0.1`
API with deterministic multi-word normalization, cursor bounds, no cache, and
no retry; `lookup` accepts only one exact name/version. The Rust boundary
revalidates every normalized result and fixed trust statement. Search exposes
no endpoint, lookup never installs, unsupported transports and packages stay
explicitly blocked, concrete URL credentials are rejected, and safe HTTP
status facts reach Alpha without an untrusted response body. Search uses identity tokens rather than broad
substrings, so an unrelated publisher such as `trycloudflare` is not treated as
Cloudflare. Every management action has an exact schema that rejects fields
from another action. Generic Secret Service headers, idempotent re-enable, and
separate package/connection/skill-source status remain Host behavior, and no
kernel, ACP, Waku, or RCP type changed. List uses typed, bounded revision-bound
cursor pages of at most 200 facts and rejects a stale cursor if that Host
inventory changes.

The current MCP adapter is revision v0.8 on process wire 8. Discovery compiles
each external tool's input schema with the pinned SDK validator and isolates an
invalid definition. Invocation validates the exact arguments against the
frozen schema before dispatch. Header credentials remain standard-input-only,
endpoint-scoped, collision-checked, and redacted; older complete catalogs stay
readable but new discovery publishes only v0.8. An unfinished v0.7 adapter
operation fails closed after upgrade instead of being resumed across a changed
wire contract.

The first shared Host package path is complete. A loopback-only registry owns a
stable identity, content-addressed tar blobs, and one contiguous SQLite revision
log. Two already-running `LocalHost` instances converge through the public Host
management method: one publishes a locally verified package and the other
downloads and independently validates it without restarting. Exact publication
does not create a second revision, executable bits survive transfer, a service
and Host restart resume from the durable cursor without duplicates, a network
failure does not advance that cursor, and a different registry identity is
rejected. No credential, connection, agent selection, session record,
kernel type, RCP type, or surface contract is copied.
This synchronization path changes the frozen `plugin_manage` implementation
from revision 9 to revision 10. An unfinished revision-9 operation fails closed
after upgrade instead of acquiring network synchronization under its old
manifest.

Schema 31 owns agent plugin activation, historical revision identities, and
durable activation receipts. Multi-server packages use Host-reviewed provider
families before admission; portable metadata cannot authorize itself. Legacy
plugin selections require the explicit Host reset; unselected library revisions
migrate with verified MCP ownership and require explicit current admission
through install or activate before their retained accounts can be selected.

The canonical plugin API binding is `renoa-plugin-api-v4`; source-contract
changes cannot replay under an older frozen management manifest. The full
source and lifecycle contract is in `renoa-extensions-north-star.md`.
