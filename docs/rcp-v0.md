# Renoa Continuity Protocol architecture v0

## Status and authority

This document is the canonical architecture contract for the Renoa Continuity
Protocol (RCP). It records the decisions that future implementation work must
preserve.

RCP v0 is not yet a stable public wire specification. Its proven operation
semantics and candidate JSON/WebSocket binding are documented separately. The
Rust coordinator remains a plaintext loopback server, while the first public
deployment terminates TLS at `wss://renoa.live/connect`. Independent Rust and
TypeScript peers cover both roles, recovery, errors, exact-number boundaries,
real Pi and Alpha turns, and two-surface continuation through the public
origin. The binding remains a candidate rather than a stable public standard.

The related documents have narrower authority:

- `continuity-v0.md` describes the current coordinator and continuity proof.
- `identity-v0.md` describes device and browser trust mechanisms.
- `kernel-v0.md` describes one optional executor implementation.
- `rcp-operations-v0.md` defines the proven transport-independent operations.
- `rcp-json-ws-v0.md` defines the candidate version 19 JSON/WebSocket binding.

If one of those implementation documents conflicts with this architecture, this
document owns the intended RCP direction and the conflict must be resolved
explicitly.

## Definition

RCP is a protocol for authenticated surfaces and execution nodes to discover,
control, execute, observe, disconnect from, and resume durable agent tasks.

Its central rule is:

> Connections are temporary. The task is not.

The task is not a session inside an agent process. It exists independently of
the process, model provider, agent harness, surface, and network connection that
happen to be active at a given moment.

An agent harness is a replaceable executor of task commands. Renoa's Rust
kernel, Pi SDK, or another harness can fill that role without becoming part of
RCP.

## Product outcome

A person enrolls each native device once or pairs/authenticates a browser using
the identity mechanisms in `identity-v0.md`. When they open any authorized
surface, they can discover their tasks, reconstruct each task from its last
saved cursor, submit the next command, and observe work performed on the bound
execution environment.

Changing surfaces does not transfer a process, credential, or private local
state. The new surface authenticates with its own device credential or a fresh
server-bound browser ticket and attaches to the same durable task. A surface
with no cursor requests the full journal; a returning surface resumes from the
cursor it applied locally. The bound node keeps the model, tools, workspace,
and their credentials throughout that surface handoff.

For example:

```text
Mac app ──────────┐
Android app ──────┤
Telegram adapter ─┼── task link ── coordinator ── executor link ── node
GitHub adapter ───┘                       │                         │
                                         │                         └─ Pi SDK,
                                  durable task journal                Renoa kernel,
                                                                      or another harness
```

Interaction continuity and environment continuity are separate outcomes. RCP
keeps a task addressable and its communication recoverable. Moving a filesystem
or live process to another machine requires a separate workspace and checkpoint
system.

## Locked decisions

These decisions define RCP and are not ordinary implementation details:

1. The durable task is the center of the system.
2. A connection never owns task identity or authoritative task state.
3. The coordinator owns task admission, authorization, ordering, and replay. It
   does not run an agent loop, call a model, or execute tools.
4. Surfaces capture input and project task state. They do not decide execution
   authority.
5. Nodes own execution environments, local side effects, model credentials, and
   harness state.
6. Agent harnesses are replaceable adapters behind an execution node.
7. Every durable task record has one coordinator-assigned total order within its
   task. Timestamps never determine that order.
8. Important delivery is at least once. Stable producer identities and durable
   deduplication make retries safe.
9. An acknowledgement of admission means the acknowledged data is durable. It
   does not mean execution has started or completed.
10. Any user-visible fact required after reconnection must be represented by
    durable task state. Presence and transport health may remain ephemeral.
11. Authentication establishes a server-bound peer identity; authorization is
    still checked for every task operation.
12. RCP semantics are independent of transport encoding, storage engine, cloud
    vendor, model provider, surface, and agent harness.
13. RCP does not invent channel cryptography or claim end-to-end exactly-once
    side effects.
14. RCP authorizes access to tasks and which node may execute them. It does not
    define or enforce what a harness may do inside its environment.
15. An execution delivery contains continuity data only. System instructions,
    models, context policy, tools, capability policy, and provider credentials
    remain behind the node's harness adapter.
16. Every durable execution task record names the stable command that caused
    it. Surfaces must not infer execution causation from arrival order,
    adjacency, or timestamps.
17. Every native installation has its own revocable device credential. Browser
    surfaces use one-use tickets. Neither credential is copied or transferred
    to continue a task on another surface.
18. Surface continuity transfers authority to observe and submit to the same
    task; it does not transfer the executor process, harness context, workspace,
    provider credentials, or tool credentials.
    A Host may use the same deployed HTTPS control plane as a short-lived
    ciphertext relay for browser credential intake, but that is auxiliary Host
    configuration: it is not RCP task data, and it does not transfer or share
    the resulting credential between nodes.
19. Surface cursors and command outboxes are device-local recovery state. A new
    surface can reconstruct the task from the coordinator journal without
    receiving another surface's local database.
20. Renoa's first self-hosted deployment is a control plane with one
    logical coordinator authority per task, reached at a stable HTTPS origin.
    Nodes and surfaces initiate connections to it. The origin and route are
    deployment configuration, not RCP task semantics.
21. The same HTTPS origin may expose narrowly scoped Host-management services
    that reuse enrolled device identity. Their records, authorization rules,
    and acknowledgements remain outside the RCP task journal and cannot acquire
    task authority by sharing a process or origin. The owner's browser reaches
    its Host through the coordinator, which authenticates the owner and relays
    each call over the node's existing link to the node that serves the Host;
    the coordinator interprets no Host operation and writes no call's body or
    answer to its files, and the Host keeps the records and receipts. One
    exception, amended on 2026-11-07: to serve `/s/{share}`, a file an agent
    shared, the coordinator reads the Host's share description and its parts
    and passes the bytes on as they arrive, keeping none of them.
22. A new command or task opening whose node is offline is rejected before
    admission and leaves no record. An offline node is usually a sleeping or
    unplugged device, so the sender learns immediately and resends later; the
    coordinator does not hold work for an absent executor. An exact retry of an
    already admitted command or opening still returns its original result.
23. Every node may have one owning principal, recorded by the trusted
    control plane at enrollment. Only the owner may open new tasks on the node,
    and only against a target the node currently advertises. Advertisements are
    connection presence, not durable state; each target stays opaque beside a
    display name and carries no harness configuration. A node without an owner
    serves only tasks the operator created for it.
24. A stop is a durable control scoped to one command. The coordinator records
    it before answering, delivers it to the command's node until the node
    acknowledges that it durably recorded the stop, and converges when it is
    repeated. It is accepted while the node is offline: decision 22 refuses new
    work for an absent executor, a stop adds none, and a turn can outlive its
    node's link. A stop has no outcome record of its own. The command's
    terminal record is the outcome, `cancelled` when the stop reached the
    execution first, so a stop never reaches another command of the task.
25. Live activity is ephemeral and advisory. A node may relay the visible text
    of a running turn and short, one-line plain-text `activity` status phrases
    (at most 120 UTF-8 bytes, normalized and free of control or Unicode format
    characters), and the coordinator forwards them only from the task's own
    node and only to surfaces attached to that task that asked for it. It is
    never stored, replayed, or counted in the journal, and a surface that
    misses it loses nothing: visible text is also recorded in a complete
    durable assistant message. Raw chain-of-thought reasoning and live
    tool-call argument fragments never leave the node; only a normalized
    one-line `activity` status distilled from provider-summarized reasoning
    (never raw thought text) or an explicit tool-call status may be emitted,
    amending the earlier ban on all reasoning-derived live text. A frame never
    waits for room: it travels on a buffer apart from
    the journal's, and a connection whose queue is full drops it, so a surface
    that stops reading holds at most one queue of frames. Frames and journal
    records do share that queue, and a surface too slow to take the journal's
    own records is still told to replay. The order is fixed for the frames that
    matter: a frame the node published before a record reaches the surface
    before that record.
26. A signed-in app proves possession of a private key that never leaves the
    device, in addition to presenting its bearer credential. The app generates a
    P-256 key in the platform keystore, sends only the public key at passkey
    sign-in, and signs a coordinator-issued nonce on every connection. A bearer
    credential alone never authenticates a device that has a key. The public key
    is the device's stable identity, so a repeated sign-in adopts the existing
    device and replaces its credential instead of creating a second device. This
    constrains apps only: nodes and service links stay bearer-only. Auxiliary
    HTTP routes accept only node identities, which are never key-bound, so an
    app's credential opens none of them. A share ticket a key-proven app asks
    for over RCP is not its credential: it opens one shared file once, within
    two minutes (decision 21). The mechanism is generic. It names no
    operating system, and an Android origin is only an additional allowed
    passkey origin in deployment configuration.
27. An agent may message another agent of the same owner through RCP. The
    sending node names the command its agent is executing; the coordinator
    derives who is speaking (including its name and whether it is its Host's
    primary agent from its advertised `TargetCard`) from that command, never
    from the request, and only for a command bound to the requesting node.
    `TargetCard` and `TargetSummary` may also carry a short single-line
    `purpose` summary alongside `name` and `primary`. The message becomes an
    ordinary command, carrying its origin, in the owner's conversation with the
    receiving agent: the task every app of the owner opens for that agent,
    which the coordinator opens in the same transaction when no app has yet.
    The receiving agent answers with that conversation and the owner's shared
    context in scope (preserving prompt-cache stability while keeping the
    sender's `AgentOrigin` distinct from direct human input), so its answer can
    draw on what the owner said there; only agents of the same owner can
    message it. The owner sees the message there under the sender's name. The
    answer is
    admitted in the asker's task by the transaction that records the end of the
    message's execution, so a retried batch cannot answer twice and a lost
    connection cannot lose it. Only a message continues an exchange; an answer
    starts nothing. The coordinator refuses a request more than 100 messages
    deep in one chain. That backstop is never shown to an agent.
28. A principal may steer the turn running on a task: text input marked
    `steer` asks to join that turn instead of waiting for it to end. A steer
    is an ordinary command in every other way. The coordinator admits,
    records and delivers it like any command, and the task's journal shows it
    where it was submitted. The executor decides whether the running turn can
    take it in. The Renoa node offers it to the running turn only when both are
    the same principal's own messages and neither is a control such as
    `/compact`, and only while no earlier message of the task waits, so a
    steer never overtakes one; the turn takes it in before its next model
    call, never during one. A steer that joined a turn ends `completed` with
    no record of its own beyond its terminal, and the turn's answer is its
    answer; if that turn then fails or is stopped, the steer still ends
    `completed` and has no answer. One that did not join (the turn ended
    first, it was stopped before the node offered it, or the node never
    offered it) runs as its own command in queue order, and a stopped one
    begins cancelled. A steer is answered by the turn it joined or by its own
    turn, never by both.

## Vocabulary

### Principal

The person or organization that owns tasks and authorizes devices.

### Device

One enrolled installation with a stable, revocable identity. A device's role is
selected by the coordinator during enrollment and is never self-declared on a
later connection.

### Surface

A user-facing or integration-facing participant that submits commands and
projects task records. Native Renoa applications may speak RCP directly.
Telegram, GitHub, Jira, and similar systems use adapters because those systems
do not speak RCP themselves.

### Task

A durable address, an authorization boundary, an ordered journal, and an
execution binding. A task can contain many commands and executions. It remains
addressable after an individual execution reaches a terminal state.

### Command

A durable intent submitted by a surface, or sent by an agent as a message. Its
producer assigns a stable identity before transmission so an uncertain delivery
can be retried without creating a second intent.

### Execution

One attempt by an authorized node and harness to process a command. Command
admission and execution are distinct facts.

### Task record

One immutable entry in a task journal. The coordinator assigns its task
sequence only after durable admission. A task record carries a stable identity,
its task identity, its task sequence, causation information where required, and
a versioned payload. The current binding is documented; the permanent
cross-harness record envelope remains deliberately unsettled.

### Cursor

The last contiguous task sequence durably applied by a consumer. A cursor is a
position in authoritative task history, not a connection identifier.

### Node

An enrolled execution environment such as a Mac, VPS, or future sandbox. Nodes
open outbound connections, accept authorized work, durably admit it locally,
and publish execution events.

### Execution authority

The coordinator's permission for one node to execute work for a task. The
current proof uses a static node binding. Rebinding or failover will require an
increasing generation that rejects output from older executors after authority
moves.

### Coordinator

The logical authority that authenticates peers, authorizes task access, admits
commands and execution events, assigns task order, stores the journal, tracks
execution authority, and serves replay. It may be implemented by one Rust
process, a per-account or per-task actor, or another storage-backed service.

## Protocol layers

RCP is split into three layers so agent evolution does not force continuity
redesigns.

### Semantic core

The core defines:

- device authentication and role binding;
- task discovery and authorization;
- command admission and deduplication;
- task record ordering and replay;
- execution availability, dispatch, and acknowledgement;
- execution event admission and deduplication;
- cancellation and failure semantics when implemented;
- version and error behavior.

The semantic core does not define model requests, context construction, tools,
system prompts, token accounting, provider authentication, or harness
permissions.

### Activity profiles

An activity profile defines how a particular class of executor output is
represented to surfaces. Profiles can cover text streaming, tool activity,
approvals, diffs, artifacts, or harness-specific events.

RCP does not standardize one universal agent-event model. Rust and Pi now share
one deliberately small durable baseline: execution start, turn start, complete
assistant text, tool start, tool result, and terminal outcome. Provider events,
token deltas, reasoning blocks, usage, and harness message schemas remain local
unless a later consumer proves they belong in continuity.

AG-UI may provide a general frontend profile, ACP may provide a coding-surface
adapter, A2A may provide an agent-to-agent gateway, and MCP may expose tools.
Those protocols do not own RCP task authority, durable replay, or executor
binding.

### Transport bindings

A transport binding maps RCP operations and records onto a concrete channel.
The first binding is inspectable JSON over WebSocket. HTTP commands, SSE,
webhooks, or another ordered transport may be added without changing task
semantics.

RCP v0 does not require custom QUIC, WebTransport, Protobuf, CBOR, a generic
message broker, or application-layer encryption.

## Authoritative task journal

Each task has one append-only authoritative journal.

The coordinator serializes admission for a task and assigns monotonically
increasing sequences without gaps among committed records. Concurrent surfaces
may submit commands, but commit order is the authoritative order.

A projection, snapshot, cache, conversation transcript, or LLM context can be
derived from the journal. None of those derived views replaces the journal as
authority. Context construction remains a harness concern and may intentionally
omit, compact, or transform task history.

The journal stores semantic facts, not connection mechanics. Heartbeats,
temporary socket identifiers, typing indicators, and transient presence do not
belong in it unless product behavior later requires them after reconnection.

Large files and workspace contents will eventually live outside the journal and
be referenced as artifacts. Blob storage, retention, compaction, and snapshot
formats remain open because the current runtime does not consume them.

## Surface link

### Discovery

An authenticated surface must be able to discover tasks authorized for its
principal. Pairing a device with the coordinator is sufficient; users must not
pair the same phone separately with every task or node.

The current proof implements an initial `ListTasks` snapshot. It returns task
identity, target, and status, filters by the authenticated principal, and
orders by task identity. Pagination, user-facing metadata, presence, and live
directory updates remain open until a real surface requires them.

The status is `working`, `idle`, or `failed`. It is the status of the task's
latest command, where latest is admission order: `working` until that command's
execution terminates, then `failed` if it failed and `idle` if it completed or
was cancelled. A task with no command is `idle`, and an older command that
never terminated does not decide the status once a later command exists. The
rule reads only the task journal, so a surface holding the journal can compute
the same value, and the directory is how a surface that holds none of it learns
the value. A surface may show finer states of its own, such as a command that
is admitted but not started; those are display states and not RCP statuses. A
waiting-on-owner status and a next scheduled wake have no producer in RCP and
stay open.

### Attachment and replay

A surface attaches with a task identity and its last contiguous cursor. The
coordinator returns every committed record after that cursor and then continues
with live records without a gap between replay and live delivery.

The surface applies records only in task-sequence order. Duplicate record
delivery is harmless. A missing sequence forces replay instead of guessing.

A slow surface cannot block task execution. The coordinator may disconnect it;
the surface recovers from its durable cursor and the journal.

### Command submission

Before sending, a surface durably retains its command identity and payload. The
coordinator atomically checks authorization, deduplicates the command identity,
commits the command, and only then acknowledges admission.

If the connection fails before acknowledgement, the surface retries the same
identity. Reuse of an existing identity with different content is a conflict.

An admitted command is not automatically a running command. The observable
execution facts must remain distinct:

```text
not admitted -> admitted -> dispatched -> running -> terminal
```

The current proof stores only the fact required for reliable delivery: whether
an admitted command is still pending node admission. A richer dispatched,
running, and terminal state model remains deferred until a surface or executor
feature consumes it.

### Stopping a command

A surface stops one command by task and command identity. The coordinator
checks that the principal owns the task and that the command belongs to it,
records the stop, and only then answers `requested`. The command is the stable
identity: a repeated request returns the original answer and keeps one record.
If the command's execution had already terminated and no stop was recorded
before, the answer is `already_ended` and nothing is recorded.

The coordinator delivers the recorded stop to the task's node and keeps
delivering it after every reconnect and coordinator restart until the node
acknowledges it. The node acknowledges only after recording the stop in its own
ledger, and then cancels the command: a running turn is cancelled through the
harness's own cancellation, and a command that has not started begins
cancelled. The stop is accepted while the node is offline and follows the
command's execution when the node returns.

The outcome is ordinary journal state. The stop that reaches an execution first
ends it `cancelled`; a turn that finishes first ends `completed` or `failed`
and the stop changes nothing.

### Live activity

A surface may ask, when it attaches, to receive live activity. While a turn
runs, its node relays the visible assistant text as `text_delta` frames,
numbered from zero for each message and coalesced to at most one frame per
50 milliseconds, a `text_reset` when a message the surface was shown is
abandoned, and `activity` frames carrying one normalized plain-text status line
(at most 120 UTF-8 bytes, with Unicode format chars stripped and control chars or
oversized values dropped) distilled from provider-summarized reasoning titles
(never raw thought text) or tool status. The 50 milliseconds are a rate, not a
delay bound: text that arrives inside the interval is sent with the message's
next fragment of any kind once the interval has passed, and a model that stalls
leaves that text unsent until its next fragment or the durable message. Frames
are not journal records. They carry no task sequence, are not replayed, and are
dropped when no surface wants them, when a surface is too slow to take them, or
when the node's link is down. The durable `assistant_message` that completes the
same text supersedes `text_delta` frames. A progress note (`note: true`) also
publishes a bounded `activity` frame carrying a normalized plain-text line of
at most 120 UTF-8 bytes, truncated on a UTF-8 character boundary, so the working
line updates without waiting for the next tool call. Raw chain-of-thought reasoning and
live tool-call argument fragments never leave the node (synthetic tool
`activity` fields are recorded in durable `tool_started.activity` and stripped
from `tool_started.arguments` before dispatch).

The coordinator accepts a frame only from the task's own node and forwards it
only to surfaces that attached with live activity requested. Frames use a
buffer separate from the journal's. A surface that falls behind that buffer
skips frames and is not told to replay, and a connection whose queue is full
drops a frame instead of waiting, so no frame is queued behind a surface that
stopped reading. Frames share the connection's queue with journal records, so
a long stall can fill it with frames; a surface that falls behind the journal's
own buffer is told to replay as always.

A node sends the live frames it has queued before it sends any execution
records it has read, and the coordinator forwards the frames waiting for an
attachment before it forwards a journal record. A frame the node published
before a record therefore reaches the surface before that record unless it was
dropped, and no frame arrives after a record that the node committed after
publishing it. A frame published just after a record may reach the surface
before the record too.

### Push wakes

An app that is not in the foreground holds no socket. A push wake tells it that
something changed and nothing else: it is a hint outside the journal, and the
app reads what changed over RCP from its own cursors (`ListTasks` reports each
task's last committed sequence, so it attaches only where that passed its
cursor). Locked decision 10 holds, because every fact the app shows comes from
the journal and none from the wake; a wake that is lost, coalesced or never
sent loses nothing a reconnection does not recover.

A device registers its push token with `SetPushToken`, device state that is not
a task operation. The token is opaque to RCP and its provider is a closed set,
today only `fcm`. The coordinator decides from the record kind and its
command whether a record wakes: a final assistant reply (`note` absent or
false) with text other than whitespace and a failed execution do, a progress
note (`note` true) and every other record does not, and no record of a command
whose text input is `quiet` does. A message an agent sends
while executing a quiet command is quiet, and so is the answer to it. It marks the wake owed to the
record's principal in the transaction that appends the record, so the mark is
durable before the node's events are acknowledged and a retried batch that
appends nothing marks nothing. A dispatcher started only while serving drains
the marks, holding no database lock across a network call, and settles a mark
only at the generation its sends covered, each send counted for the token it
went to, so a wake is sent at least once while owed: a restart mid-send sends it
again, and a token registered mid-send gets its own. A settled mark keeps its
row, so a principal's generation never restarts and a send for an older wake
cannot cover a newer one. A send counts once FCM delivers it, calls its token
dead, or gives a permanent answer that is not about the token (another
project's token, a second refused access token, an `INVALID_ARGUMENT` without a
violation on the token, or any other answer it does not expect), and when its
send task panics. FCM calls a token dead only with `UNREGISTERED` or a
`BadRequest` violation on `message.token`, and only then is the token deleted.
A send does not count when it gives up on a transient failure after its
retries or obtains no access token, whatever the token endpoint answered: the
device stays owed and is sent again after a backoff that doubles from two
seconds up to ten minutes, resets once a send is delivered, and starts afresh
when the device registers another token. A device waits out its backoff even
when a newer wake arrives. Delivery is at least once: coverage lives in the
dispatcher's memory, so a dispatcher or coordinator restart before a marker
settles may send its wake again to devices already woken. FCM is a
coordinator-side adapter: its request carries no task, principal, agent or
text, so RCP semantics stay independent of the cloud vendor (locked decision
12), and another platform adds a provider rather than changing the operations.
Revoking a device deletes its token in the same transaction.

A node asks for a wake with `RequestWake` for something its Host holds for the
owner that no task record carries, such as an agent's question. The request
carries a stable wake identity and an urgency, `soon` or `now`, and nothing
else: the wake is the node owner's, and a node without one is refused. The
coordinator records the identity and the wake in one transaction and
acknowledges after the commit; the same identity within a day records nothing.
`now` rings: the marker keeps the generation the ring was asked at, a device's
send is the constant `ring` until that device had a send that counts from that
generation on, counted per token as every send is, and the ring stays owed
until every device had one, so a wake that follows never replaces it. `ring` and `changed` have their own collapse
keys, so an offline phone holds one of each.

### Setup notices

A plugin setup link must reach the person privately and never enter the task
journal: a credential-setup link carries the key that keeps the relayed
credential unreadable to the coordinator. The executing node checks each link
once, with the shared `SetupLink` check in `renoa-local`, and routes it by the
command's surface. A command from Discord gets it by Discord DM through the
Host's Discord connection. A command from any other surface gets it as a notice
for each of the owner's signed-in apps: the node lists the owner's devices
that proved their key and registered a notice key, seals the link to each device's P-256 key (ECDH with a fresh key,
HKDF-SHA256, AES-256-GCM, with the notice and device IDs bound as associated
data) and puts the ciphertext. The coordinator stores ciphertext only, keyed by
device, and wakes the owner with the constant `changed`. It deletes a notice
when its device acknowledges it, when the device is revoked, and, once it has
expired, at the device's next list. A device the coordinator refuses or that
cannot be sealed to is skipped; the link fails only when no device holds it.
There is no fallback from one route to the other: a link with no route, or one
that fails the check, stops the turn with the reason. When a turn stops, for
each `plugin_manage` call whose link did not reach the person the node
withdraws its notices, once, and the Host forgets the setup the call saved; a
notice it could not withdraw expires with its link, and a replay already
waiting on a forgotten setup ends at its deadline. A notice ID is derived from
the command, the tool call, the setup stage, the link and the device, so a
retried put converges on the stored notice.

## Executor link

### Availability and dispatch

A node authenticates and the coordinator derives its node identity from the
enrolled device. A task may dispatch only to its authorized node or future
execution authority.

Reliable dispatch cannot depend on an in-memory socket send. Once a command is
admitted for execution, the coordinator retains a durable pending delivery
until an authorized node durably admits and acknowledges it. Reconnection must
redeliver unacknowledged work with the same identity.

The Rust proof inserts the pending delivery in the same SQLite transaction as
the command and its task event. A current, task-bound node sends
`acknowledge_execution` only after local durable admission. The coordinator
deletes the pending record, commits that deletion, and then sends
`execution_acknowledged`. Both messages are idempotent by command identity.
A Rust node that is draining, as a deploy stops it, admits no new delivery and
so acknowledges none; the next node to connect receives them.

Node activation takes a pending-work snapshot before the new connection becomes
eligible for live dispatch. Command admission is serialized with that short
activation boundary, preventing an in-flight command from landing between the
snapshot and connection replacement. Model execution and socket delivery stay
outside the lock.

The node's local harness ledger is responsible for deduplicating that execution
identity before model inference or side effects begin.

The reference `renoa-node` bridge advertises every agent in its Host as the
opaque target `agent:<agent-uuid>` and binds each RCP task to that agent, its
Host workspace, and one Host session recorded at the task's first command. A
Host session cannot be silently shared by two tasks. The node stores the exact command and
its `ExecutionStarted` record in an owner-only SQLite ledger before
acknowledging execution. The RCP command UUID is reused as the kernel command
UUID, so recovery crosses the protocol, Host, and kernel boundaries under one
stable identity.

RCP carries a command as opaque text, so what text means is the harness's
decision. The reference node treats a command from the principal that is exactly
`/compact` as the Host's compaction control: it summarizes the session's model
context, records no agent reply, and ends the command with `completed` and one
notice that says whether a new summary was written or there was nothing new to
summarize. The task journal is unchanged by compaction and keeps every record.
A guest's or another agent's `/compact` is an ordinary message, `/compact`
followed by more words ends as `failed` without opening a session (or
`cancelled`, like any command, when a stop was recorded before it started), and
an interrupted compaction is driven again under the same command identity and
activates one summary.

Socket ownership stays outside the Host. Durable node-ledger commits wake the
publisher, but the wakeup is not data: publication always rereads persisted
events after its last coordinator-acknowledged source cursor. Coordinator-link
loss therefore does not cancel an active Host turn. Event batches are bounded
to the WebSocket limit, uncertain batches are resent, and commands belonging to
one task remain in Host-session order while different tasks may execute in
parallel.

After node-process restart, every non-terminal node admission is driven again
with its exact command and Host session. The kernel checkpoint decides what is
safe: an interrupted model effect can replay inside the same operation, while
an effect whose outcome is unknown is not repeated.

While the turn runs, the node records each tool start and tool result as it
happens, and the text of each model response that calls a tool as a normalized
plain-text `assistant_message` with `note: true` before its tool calls, so
attached surfaces see progress before the terminal event. A response with no
tool call is the final reply, recorded later with `note: false` and its text
unchanged. Once the kernel settles, the node derives assistant and tool records
from durable Host history by the same rule and commits the records not already
recorded, with the terminal RCP event, in one transaction. A tool record is
identified by its call id and an assistant record by its text and note flag,
and occurrences are counted per identity: a message the turn repeats is
recorded again in its place, while a re-driven turn does not repeat what the
node recorded live.

### Harness adapter boundary

An `Execute` delivery contains the task identity and normalized command. It
does not contain an agent identifier, system instructions, model selection,
tool declarations, or capability grants. The durable task identity and target
let the receiving node select and validate its local harness binding without
making that binding part of RCP.

A harness adapter has four continuity responsibilities: durably admit a stable
command before acknowledging it, invoke its locally configured harness,
project supported durable activity, and resume publication from its last
acknowledged source cursor. It does not reimplement the harness's agent loop,
context policy, provider integration, or permission system.

The Rust node asks `LocalHost` to assemble the configured profile, model,
reasoning, tools, skills, MCP connections, credentials, and workspace. The Pi
node resolves its own provider credentials, instructions, model, target, and
optional workspace tools. Both consume the same RCP delivery and publish the
same baseline activity without a harness-specific branch in the coordinator.
Adding another harness therefore requires an adapter at the node boundary, not
an RCP architecture change.

### Execution event publication

An executor persists important events locally before publication. It sends
stable event identities and source ordering in replayable batches. The
coordinator validates authority, deduplicates the events, assigns task
sequences, commits them, and then acknowledges the accepted source position.

An acknowledgement lost in transit causes the node to resend the same events.
The task journal still contains one copy.

The source execution order and coordinator task order are separate. The former
proves a contiguous execution transcript; the latter gives every surface one
authoritative cross-command view.

The Rust proof now persists one source cursor per command-bound execution. A
batch may start at or before the next expected execution sequence, allowing
exact overlap after an acknowledgement is lost. Previously accepted events
must retain the same identity and content. New events must begin exactly at the
cursor; gaps, a different execution identity, and events after
`execution_terminated` are rejected. The acknowledgement reports the highest
execution sequence committed with the task journal.

### Stop delivery and live publication

A `Stop` delivery names a task and a command. A node records it in its ledger,
cancels the command, and answers `AcknowledgeStop`. Until then the coordinator
sends it again on every node activation, after that activation's pending
`Execute` deliveries. A stop that arrives before its command is still honored
when the command arrives, because the node's ledger, not the arrival order,
decides whether a command starts cancelled. A node that does not own the task
is refused, and an acknowledgement for a task the coordinator no longer holds
has nothing left to confirm.

A node publishes live frames with `PublishLiveActivity` and receives no answer.
The Rust node streams the visible text of every reply. A context-compaction
summary is internal and never reaches a surface: the loop runs it through its
own `renoa.agent.compaction` binding, which reports no assistant message.

### Authority changes

Only one execution authority may publish for a task at a time. Before Renoa
supports rebinding, the authority must gain an increasing generation or
equivalent fencing value. After generation 8 is active, a node holding
generation 7 cannot publish, even if an old connection wakes up.

The exact lease and generation messages are deferred until task rebinding has a
real execution path and test.

## Agent messages

Agents are peers of the owner's other agents. A message from one agent to
another travels as an RCP command, so the receiver gets the same durable
admission, ordering, replay, and owner visibility as any task. The operations
are defined in [RCP operations](rcp-operations-v0.md) and the frames in
[the JSON/WebSocket binding](rcp-json-ws-v0.md); this section records the
decisions.

- **Roster.** A node advertises one card per agent: the opaque target and the
  name the owner and other agents call it. A node may call `ListTargets` and
  receives the cards of the online nodes its owner owns, which is how an agent
  learns whom it may message. A node without an owner has no roster and no
  messages.
- **Sender identity.** The request names `from_command`, the command the
  sending agent is executing. The coordinator accepts it only when that command
  belongs to a task bound to the requesting node and the node's owner, then
  takes the sending agent from that task's target and its name from the node's
  current advertisement. A node can therefore speak only for agents it executes,
  and an agent cannot name another sender.
- **Destination.** The destination task is the owner's conversation with the
  receiving agent, whose identity every app derives from the agent's node and
  target (`app_chat_task_id` in `renoa-rcp-wire`: the name-based UUID, MD5
  version 3, of `"renoa app chat v1\n{node_id}\n{target}"`). Every message to
  an agent, from any agent, lands in that one conversation, beside the owner's
  own. The coordinator opens it in the transaction that admits the command
  when no app opened it first, and an app's later `OpenTask` converges on it.
  The derivation is the apps' convention, held once in the wire crate; an app
  that derived its chat differently would not show the messages its agent
  received, though they would still be delivered and answered. A message stored
  in an earlier task under the same agent still converges on an exact retry.
  Every refusal runs before the first write and leaves no task, command, or
  record.
- **Origin.** The command's surface is `agent`. Its `origin` names the sending
  command, the sending agent and its name, the chain depth, and whether the
  command is a request, a reply, or a failure. Only the coordinator sets it: a
  surface's `Submit` cannot carry one. The receiving node tells its agent the
  sender's name and, for a request, that its answer returns automatically. The
  chain depth stays out of the agent's view.
- **Answer.** When the execution of a request ends, the coordinator admits one
  command in the task that holds the asking command, in the same transaction
  that records the ending. Its identity derives from the request, so a retried
  batch answers once and a crash cannot lose the answer. A completed execution
  answers with its last assistant message; a failed or cancelled one answers
  with the reason, marked as a failure. The answer is delivered like any
  command, including to an asker whose node is offline when the answer is
  admitted. If the asking command no longer exists because its task was
  deleted, the answer is dropped and logged, and the ending is still recorded.
- **Chain.** A message sent while executing a command that has an origin is one
  deeper than that command, and a message from any other command is depth 1.
  A request deeper than 100 is refused with `invalid_message` and leaves no
  residue. The refusal says the exchange has gone on too long and does not
  state a number. An answer is exempt from the limit and starts no answer of its
  own: only an explicit message continues a chain. There is no per-turn,
  per-pair, or rate limit, because agents are peers and a conversation between
  them is not misuse.
- **Retries.** A message identity is stable for one tool call. An exact retry
  returns the original admission even when the destination has since gone
  offline, or the sender has since been renamed or has not advertised again.
  Reusing the identity with different content is a conflict.

Automation runs still use their own surface link, not this path.

## Offline behavior

RCP defines delivery facts; product policy decides whether a new command should
be admitted while no executor is available.

A deployment may reject it before admission, admit it as visibly pending,
expire it, or require confirmation before delayed execution. Whichever policy
is selected must be explicit. An acknowledged command cannot silently vanish,
and an unacknowledged command must be safe to retry.

Renoa rejects new work while the bound node is offline (locked decision 22).

Connection loss never implies that a task, command, or execution completed.

## Delivery guarantees

RCP uses four persistence rules:

1. A producer persists important outbound data before sending it.
2. The coordinator persists admitted data before acknowledging it.
3. A consumer persists its last contiguous cursor only after applying the
   corresponding records.
4. A producer removes outbound data only after receiving an acknowledgement
   that identifies the durable admission point.

Network delivery is at least once. Durable insertion is idempotent by stable
identity. Renoa does not claim end-to-end exactly-once execution because a
process can fail after an external side effect succeeds but before its outcome
is durably known.

Capabilities that perform side effects need their own idempotency or
reconciliation contracts before automatic crash recovery can safely repeat
them.

## Security boundary

RCP v0 uses the enrollment and per-device credential design in
`identity-v0.md`:

- the coordinator selects principal and role before enrollment;
- plaintext credentials are not stored by the coordinator;
- revocation blocks future connections and terminates active ones;
- task ownership is checked for attachment and command admission;
- only the authorized node may publish execution events.
- only the authorized node may acknowledge execution admission.

Production transport requires TLS. Credentials are never placed in URLs.
Bearer device credentials are sufficient for the personal-runtime proof but
must be stored in operating-system credential storage. A device enrolled through
app sign-in is also sender-constrained (locked decision 26): its connection
completes only after a signature over a fresh server nonce verifies against the
public key recorded at sign-in. Nodes, service links, and keyless surfaces
remain bearer-only.

Account recovery, credential rotation, end-to-end encrypted task payloads, and
multi-user collaboration require their own threat models. RCP will reuse
established security standards rather than invent cryptography.

The coordinator may see plaintext task content in the initial architecture.
End-to-end encryption remains possible because routing fundamentally needs task,
record, sequence, device, and node metadata rather than model credentials or
workspace files.

### Credential domains and handoff

Renoa has separate credential domains which must not collapse into one shared
secret store:

- An RCP device credential authenticates one installed surface or node. The
  coordinator stores only its digest; the device stores the plaintext in its
  platform credential facility. Desktop and mobile clients use a keychain or
  keystore; a headless service uses its service manager's credential facility,
  with an owner-only file as an explicit fallback. Losing a device is handled
  by revoking it and enrolling a replacement, not by copying its credential.
  A signed-in app additionally holds a private device key that never leaves its
  keystore; the credential alone cannot connect it.
- A browser surface must not put a long-lived device credential in JavaScript
  storage. The production browser binding will authenticate the person at the
  coordinator's HTTPS origin and exchange that authenticated session for a
  short-lived, single-use connection ticket. The current JSON/WebSocket bearer
  frame remains a proof binding, not that browser storage design.
- A surface's cursor and command outbox are continuity records, not
  credentials. They contain enough stable identity to replay or retry but grant
  no authority by themselves.
- Provider, MCP, and service credentials belong to the execution node. A phone
  continuing a Linux-bound task never receives them. Portable agent profiles
  may name credential references, but each authorized node resolves those
  references against its own secret facility.

The first such auxiliary service is the MCP OAuth callback relay. An enrolled
Node credential may reserve, poll, and acknowledge only its own short-lived
callback records over authenticated HTTP. A provider-facing callback contains
unguessable OAuth state; the coordinator retains its digest and a bounded code
or rejection only until the execution Host confirms local persistence. PKCE,
client credentials, access tokens, and refresh tokens never enter the relay or
an RCP task record. This solves remote browser return for a headless Host; it
does not share credentials with another Host.

A future shared-secret facility belongs to Host management, not RCP. It may be
co-located with the self-hosted control plane, but it has a separate store and
authorization contract. It can provision an explicitly authorized execution
node or broker use of a secret; attaching another surface must never trigger
secret release. The concrete encryption, recovery, OAuth-refresh ownership,
and node-grant design remains open until a second Host consumes it.

Moving execution to another node is therefore a different operation from
moving between surfaces. It requires a fenced execution-authority change,
workspace and harness recovery, and explicit proof that the destination can
resolve every required credential. RCP must never smuggle secrets through task
records to make migration appear successful.

## Self-hosted deployment and transport independence

The first internet-reachable topology is a self-hosted, always-on control plane
reachable at one stable HTTPS origin. The deployment terminates public TLS;
whether a reverse proxy or the coordinator owns termination is not an RCP
semantic. One logical coordinator authority owns identity, authorization, task
ordering, routing, and replay for each task; it does not become a model or tool
execution host. Linux, macOS, VPS, mobile, and browser participants all initiate
outbound HTTPS or WebSocket connections, so an execution node does not expose
an inbound agent port.

After enrollment, a device remembers that origin. Tailscale may carry the
connection during private development, and a normal public route or optional
relay may carry it later. No RCP frame names Tailscale, a DNS provider, a
reverse proxy, or a relay.

A future relay-first connection that later upgrades to a direct peer path is a
transport optimization beneath RCP. It must preserve device identity and
cannot bypass coordinator admission, authorization, task ordering, or replay.

The logical requirement remains one serialization authority per task, not one
specific cloud product.

The reference implementation remains a Rust coordinator with SQLite because it
is small, self-hostable, inspectable, and already proves transactional ordering.
A hosted implementation may later use a durable actor such as Cloudflare
Durable Objects. Larger deployments may shard tasks or replace storage behind
the same semantics.

Nodes initiate outbound connections. Renoa does not require users to expose
their laptop with an inbound port, SSH tunnel, or remote-desktop session.

## Relationship to other protocols

- [AG-UI](https://docs.ag-ui.com/) standardizes agent-to-frontend events. It can
  inform an RCP activity profile.
- [ACP](https://agentclientprotocol.com/) standardizes coding client-to-agent
  interaction. It can expose an RCP task to compatible editors.
- [A2A](https://a2a-protocol.org/latest/) standardizes independent agent
  collaboration and task exchange. It can act as a gateway to an RCP task.
- [MCP](https://modelcontextprotocol.io/) standardizes access to tools,
  resources, and prompts. It belongs behind an executor, not in RCP continuity.

RCP does not fork or replace those protocols. Its distinct responsibility is a
complete authorized task journal plus execution binding that remains stable
when surfaces, sockets, nodes, and agent harnesses change.

## Current implementation

The current implementation demonstrates:

- server-selected device identity and revocation;
- task ownership checks;
- owner-filtered task discovery with deterministic task ordering;
- stable command and event identities;
- stable command causation on every durable execution task record;
- atomic command admission;
- one coordinator-assigned task sequence;
- gap-free replay followed by live delivery;
- two surfaces observing the same kernel-backed execution;
- static routing to one authenticated node;
- node ownership recorded atomically with node enrollment;
- per-connection target advertisement, owner-filtered target discovery, and
  idempotent runtime task opening that rejects offline nodes, unadvertised
  targets, and other principals' nodes without writing a task;
- a separate Host session for every task a Rust node executes, recorded in the
  node ledger at the task's first command;
- a durable pending-execution outbox committed with command admission;
- explicit, idempotent node admission acknowledgement;
- redelivery after node reconnect and coordinator restart;
- bound-node authorization for execution acknowledgement;
- race-safe command admission during concurrent node replacement;
- incremental execution-event batches with a durable per-execution source cursor;
- idempotent overlap after a lost event acknowledgement;
- source-gap, mutation, execution-identity, and post-terminal validation;
- a live `renoa-node` bridge backed by the real local Host and Alpha profile,
  including a durable `read_file` tool turn;
- one exact RCP task-to-Host-session binding with stable command identity across
  the node ledger and kernel;
- node transport reconnection without interrupting the running Host turn;
- clean node restart that redrives the same interrupted safe model effect under
  one kernel operation and one RCP execution;
- per-task command serialization and ordered publication without globally
  blocking independent Host sessions;
- transport-independent authenticated operation dispatch beneath the first
  JSON/WebSocket binding;
- a documented version 19 JSON/WebSocket shape with binding-level conformance
  assertions;
- a command-scoped stop that is durable before it is answered, delivered to the
  node until acknowledged across reconnects and coordinator restart, accepted
  while the node is offline, and ends a running or redriven Host turn
  `cancelled` while the task's next command runs unaffected;
- ephemeral live text and one-line plain-text `activity` phrases from a
  running Host turn to surfaces that asked for them, from the task's own node
  only, never stored, with raw reasoning kept on the node (emitting only
  bounded titles from provider-summarized reasoning), frames that never wait
  behind a surface that stopped reading, and a frame reaching the surface before
  a record published after it;
- a per-task status in the directory derived from the latest command, and the
  task's last committed sequence beside it;
- content-free push wakes: a device registers an opaque token, the transaction
  that commits a waking record marks the wake owed, and a dispatcher sends a
  constant FCM message at least once while owed, across a coordinator restart
  and an FCM outage longer than a send's retries, coalesces per principal and
  per device, sends a wake recorded during a send again, deletes a token only
  when FCM names it dead, keeps one device's outage from delaying another's up
  to the 8-send bound (a hung send holds its slot until its attempts end, at
  most four requests and their token fetches of ten seconds each and two
  retry delays of a minute, under three and a half minutes), and starts no
  send to a device revoked before it (one already handed to FCM cannot be
  recalled);
- passkey registration and authentication with server-side durable ceremony
  state, explicit local first-device bootstrap, and 60-second one-use browser
  tickets that bind a principal and surface without creating a device;
- real cryptographic passkey registration and authentication across coordinator
  restarts, plus concurrent ticket-claim, expiry, replay, and browser-storage
  proofs;
- exact admitted-command retries succeeding after the bound node goes offline;
- rejection of replay cursors ahead of durable task history;
- enrolled-device authentication across coordinator restart;
- SQLite-backed task and identity state using WAL with full commit durability;
- a headless TypeScript surface that authenticates, discovers tasks, replays and
  follows their journals, exposes disconnect reasons, and reconnects existing
  attachments;
- a surface-side SQLite cursor committed only after event projection succeeds;
- a surface-side SQLite command outbox that survives process restart and safely
  recovers from a deliberately lost admission acknowledgement or retains work
  rejected while its node is offline;
- typed authentication, authorization, and replay-required failures across the
  Rust-to-TypeScript boundary;
- deterministic slow-surface recovery through the coordinator's real live
  buffer;
- rejection of inbound JSON integers outside the JavaScript-safe range and
  suppression of any non-interoperable outbound frame, with the same exactness
  check in the TypeScript decoder;
- a harness-neutral `renoa-protocol` crate used by the coordinator without a
  dependency on Renoa's Rust kernel;
- coordinator migrations that preserve old Rust run events and remove
  harness configuration from durable RCP commands without changing command
  identity;
- a TypeScript Pi node that durably admits work before acknowledgement, keeps
  queued work and Pi conversation context in SQLite, publishes through stable
  source cursors, reconnects independently of model execution, and fails an
  interrupted execution rather than repeating it;
- one harness-neutral `Execute` shape consumed by both the Rust and Pi nodes,
  with each node resolving its agent configuration locally;
- a real Pi SDK read-and-edit turn through Pi's OpenAI Completions adapter, a
  local compatible endpoint, the Rust coordinator, and an attached surface,
  including a real file mutation and recovery from a lost execution-event
  acknowledgement;
- local Pi provider selection for OpenCode Go and xAI, plus a headless
  SuperGrok device login whose renewable credential is durably rotated without
  adding provider data to RCP. A manual live proof exercised Grok's real model,
  Pi's edit tool, and token refresh; deterministic tests retain the external
  model boundary;
- a private VPS coordinator reached through Tailscale Serve, with trusted local
  node and task provisioning. A Mac Pi node completed a real SuperGrok edit
  while its TypeScript surface was disconnected; reconnect replayed the missed
  ordered suffix, including exactly one completed terminal event.
- two independently enrolled surfaces continuing one kernel-backed task without
  sharing credentials or cursor state: the second surface reconstructs the
  first turn, submits the next turn, and the first surface later replays that
  exact suffix with its original credential.
- a public Cloudflare Tunnel route at `wss://renoa.live/connect` while the
  coordinator remains bound to loopback. A real Alpha session using OpenCode
  Go and GLM-5.3-Flash read a unique local file through `read_file`. A second
  independently enrolled surface replayed that exact completed turn, continued
  the same Host session, and the first surface later replayed the exact
  continuation from its prior cursor. Neither surface shared credentials or
  cursor state.
- a production `renoa-node` executable that reads a versioned owner-controlled
  Host configuration and a separate device credential, supports Alpha and
  Arcee target bindings, reconnects with bounded backoff, and stops cleanly
  under service supervision. Its one-time enrollment command exchanges a
  coordinator token without printing or overwriting the issued credential. A
  deployed instance completed a real Alpha tool turn, restarted cleanly, then
  reopened the same Host session: a fresh surface replayed the first turn and
  continued it, while the original surface later received only the missing
  suffix.
- agent-to-agent messages: a node advertises named agents and lists its owner's,
  the Host offers `agent_roster` and `message_agent` to an agent through that
  node's coordinator link, the coordinator derives the sender from the command
  the agent is executing, delivers into the owner's conversation with the
  receiving agent, and
  admits the answer in the asker's task in the transaction that records the
  receiver's ending, with a chain-depth backstop of 100 the agent never sees;
- a Rust node that runs its Host's automation schedule through a second,
  surface-enrolled link named `automations`. Each due run is a command under
  the run's identity, carrying that surface's principal, on the task of the
  conversation its automation was created in, or else on a task of the
  automation's own. Attached surfaces see the run and its result through the
  journal with no automation-specific code, and a node restart during a run
  resubmits the same command, which the coordinator keeps once.
- app sign-in that registers a device key with a passkey ceremony, creates the
  device in the same transaction as the credential, and connects only after an
  ECDSA P-256 signature over a fresh nonce verifies; a repeated sign-in with the
  same key adopts the device, rotates its credential and ends its old
  connections, including one still proving its key, a registration the store
  already knows it would refuse is refused before the bootstrap is spent while
  an authentication is refused only after its passkey assertion, and a
  malformed key or bad proof leaves no device;
- owner-only listing and revocation of signed-in apps, where a revoked app
  receives its acknowledgement before its socket closes and an administering
  session must itself be a ticket or a key-bound device;
- an optional deployment file of Android apps that adds exact
  `android:apk-key-hash:` passkey origins and serves
  `/.well-known/assetlinks.json`, with neither present when the file is absent.

The proof deliberately does not yet satisfy the full RCP architecture:

1. Execution binding is static and has no generation for safe reassignment.
2. The coordinator listener is plaintext and loopback-only. Public WSS is
   currently supplied by an outbound Cloudflare Tunnel, so the protocol does
   not depend on the tunnel provider and no public origin port is exposed.
3. A Rust node's targets are its Host's agents, found by polling the Host every
   five seconds. The owner can open any number of tasks on them at runtime,
   each with its own Host session. Configuration revisions and per-target
   workspaces other than the agent's own remain unimplemented.
   The owner's Host control is relayed by the coordinator to the node that serves
   the Host (`serve_host_control`, `host_call`, `complete_host_call`): observation,
   agent creation, the owner's profile, Discord setup, and automation pause and
   resume. A browser calls it under `/v1/host`; a signed-in app calls it over
   its key-proven RCP connection with `call_host`, and a service link such as
   Discord cannot. It is not RCP node provisioning, and the task journal
   records none of it.
   The Pi adapter still has one process-local harness configuration and an
   optional workspace binding. Its model credential database is owner-only
   plaintext rather than operating-system credential storage.
4. The shared activity profile carries complete durable events. Visible text
   and one-line normalized `activity` status phrases are relayed only as
   ephemeral live activity (with optional `activity` also carried on durable
   `tool_started`): there is no live raw-reasoning or tool-argument stream and
   no general streaming UI protocol, and the Pi node publishes no live activity.
5. A signed-in app approves a computer's sign-in by the code it shows.
   Approval for headless node enrollment, recovery, passkey administration,
   and credential rotation are designed boundaries but are not implemented.
   First-device passkey bootstrap is local and explicit. Listing and
   revocation by the owner cover signed-in apps only; the operator still
   revokes every other device. The Rust client asks for and collects a
   computer's sign-in and answers the device challenge with a key it is
   handed; the TypeScript client does not yet sign the challenge.
6. Public resource limits cover total connections, authentication time, and
   message size. Per-source throttling, health monitoring, backup restoration,
   and operational alerting remain deployment work.

These are known proof boundaries, not hidden guarantees.

None of these boundaries prevents a new harness from implementing the existing
neutral execution delivery and event profile. Renoa's Rust agent can therefore
proceed independently while later RCP work is driven by a real approval,
multi-task, or public-network consumer.

## Implementation sequence

Work proceeds in this order unless evidence changes the dependency:

1. Add passkey administration, approval for headless node enrollment,
   per-source throttling, health monitoring, and a tested backup-and-restore
   procedure. Owner listing and revocation of signed-in apps and app-approved
   computer sign-in are done.
2. Add a durable harness-initiated interaction flow when a real approval
   consumer exists; RCP transports the interaction while the harness retains
   permission policy. An agent's question to its owner needs none: `ask_owner`
   ends the execution with the question as its last assistant message and a
   Host feed item, and the answer is an ordinary command on the task.

Workspace replication, executor migration, mobile UI, and additional surface
adapters follow only after the continuity path is reliable. Content-free push
wakes, `changed` and `ring`, are implemented on the coordinator and in the
Android app (see Push wakes).

## Required conformance scenarios

RCP v0 is not proven until deterministic tests cover at least:

1. Two surfaces reconstruct the same task view.
2. A surface disconnects after sending but before receiving admission; retrying
   the same command creates one journal record and returns the existing
   admission even if the node has since gone offline.
3. The coordinator commits a command and loses the node connection before
   durable admission is acknowledged; reconnecting the node receives the
   pending command.
4. A node disconnects after publishing but before receiving acknowledgement;
   retrying produces one copy of every task record.
5. A surface falls behind the live buffer and recovers from its last cursor;
   a cursor ahead of durable history is rejected.
6. Coordinator restart preserves task ownership, command deduplication, pending
   dispatch, journal order, and replay.
7. Unauthorized surfaces cannot discover, attach to, or submit to another
   principal's task.
8. An unauthorized or stale node cannot acknowledge admission or publish task
   output.
9. Replacing the reference executor with Pi does not require changes to task
   admission, ordering, replay, identity, or surface behavior.
10. Coordinator-link loss does not interrupt an active local Host turn; the
    node reconnects and resumes publication from durable state.
11. A node restart redrives the exact admitted command and session. Safe effects
    resume through the same kernel operation, while unknown side effects are
    closed honestly without reexecution.
12. An execution delivery contains no harness configuration, while both the
    Rust and Pi adapters still apply their different local configurations.
13. A real Pi tool turn reads and edits inside its locally configured workspace,
    rejects parent traversal and escaping symlinks, and survives an uncertain
    execution-event acknowledgement without duplicating task history.
14. One enrolled surface can disappear after completing a turn, a separately
    enrolled surface with no shared local state can replay and continue the
    task, and the first surface can later replay the second surface's suffix.
15. Passkey ceremony state survives coordinator restart; its bootstrap,
    registration, authentication, and browser tickets are one-use; concurrent
    ticket claims produce one winner; and ticket authentication creates no
    durable device.
16. A stop is durable when answered, delivered until the node acknowledges it
    across node reconnects and a coordinator restart, accepted while the node
    is offline, convergent when repeated, refused for a command the principal
    does not own, and records nothing for an ended command. Only the task's
    node may acknowledge it.
17. A stop reaches a running Host turn and ends its command `cancelled`, the
    task's next command still completes, and a stop recorded while the node is
    down cancels the turn the restarted node redrives.
18. Live activity reaches only surfaces that attached asking for it, only from
    the task's own node, and is never stored. Overrunning the live buffer
    skips frames without asking the surface to replay, a surface that stops
    reading holds at most one queue of frames so no record waits behind more
    than that, and a frame published before a record reaches the surface before
    it. Raw reasoning of a streamed turn appears in neither a live frame nor the
    journal, while provider-summarized reasoning emits at most a bounded
    one-line `activity` frame.
19. The directory reports each task's status from its latest command exactly
    as the journal defines it, and reading the directory writes nothing.
20. An app signs in with a passkey and a device key, and connects only with both
    its credential and a valid signature over a fresh nonce; a credential alone,
    a wrong key, and a replayed or stale signature do not connect. Signing in
    again with the same key converges on one device and ends its old
    connections, including one still proving its key. A registration the
    options request can refuse spends no bootstrap; an authentication options
    request answers the same for every key, and a conflicting key is refused
    after the passkey assertion without changing the passkey. A malformed key or
    bad proof leaves no device (a bad proof does spend its one-use ceremony). An
    owner lists and revokes only their own apps, and a revoked app is
    disconnected.
21. An agent message reaches the owner's conversation with the receiving
    agent, joining it when an app opened it first, under the sender the
    coordinator derived; every refusal leaves no task, command, or record;
    an exact retry converges even after the destination or the sender's
    advertisement changed. The answer returns to the asker's task once,
    including a failure or cancellation and an asker whose node is offline, and
    starts no answer of its own. A request beyond the chain backstop is refused.
    A surface cannot give a command an origin.

The test harness should deliberately cut connections at persistence and
acknowledgement boundaries. Happy-path socket tests are insufficient evidence
for a continuity protocol.

## Explicit non-goals

- Designing another agent loop
- Normalizing model-provider APIs
- Defining LLM context or memory policy
- Defining tool execution or MCP semantics
- Defining or enforcing harness permissions
- Remote desktop or process tunneling
- Filesystem synchronization or workspace backup
- Automatic executor migration before checkpointing exists
- Peer-to-peer or federated task consensus
- Custom cryptography or a new network transport
- Expanding the shared activity baseline without a proven consumer
- Exactly-once external side effects

## Open decisions

For the personal control panel, the target is the Host served by the signed-in
owner's node, not every node or surface sharing an origin. Local Host inventory
is implemented outside RCP through `HostObserver`; it is read by the node that
executes for that Host and relayed by the coordinator under `/v1/host`. The
coordinator checks the browser's remembered session cookie and, for a change,
exactly one `Origin` equal to its configured origin, then sends the call to the
owner's one connected node that serves Host control. An app's call takes the
same relay over its key-proven RCP connection (`call_host`), so locked decision
26 stands: no auxiliary HTTP route accepts an app's credential. The one HTTP
route an app reaches, `/s/{share}`, takes a one-time share ticket it asked for
with `share_link`, never its credential. Two such nodes of one owner
are refused as ambiguous; none online is unavailable. Remembered browser
sessions can mint fresh one-use transport tickets without another passkey
ceremony; the remembered cookie is not an RCP wire credential. This follows
locked decision 21 and does not add Host recipes, credentials or kernel
inspection types to the continuity journal. A Discord bot token typed into the
panel passes through the coordinator's memory on its way to the node; the
coordinator writes neither a call nor its answer to its database.

These questions are intentionally unresolved and must not be filled in from
assumption after context compaction:

- The stable task-record wire envelope and versioning rules
- Remote provisioning of node targets, configuration revisions, and a durable
  registry for one node hosting multiple harness configurations
- Execution generations and safe rebinding messages
- Task-list pagination and live directory updates
- Approval semantics. Stopping one command is defined by locked decision 24
  and steering a running turn by locked decision 28
- A waiting-on-owner task status and the next scheduled wake of a task, which
  no part of RCP produces yet
- Snapshot, automatic retention, compaction, artifact, and blob behavior. An
  owner deleting one of its tasks is defined: `DeleteTask` in
  [RCP operations](rcp-operations-v0.md).
- HTTP/SSE and webhook transport bindings
- Sender-constrained authentication for nodes and service links, and key
  purposes beyond signing
- Approval for headless node enrollment, identity recovery, passkey revocation,
  and active browser-session termination
- End-to-end encryption and key distribution
- Stable-origin discovery and automated TLS for a self-hosted installation
- Cross-node secret provisioning and credential-reference grants; secret
  material remains outside RCP task continuity
- Workspace checkpoint and executor migration design
- Whether FCM HTTP v1 `message.token` takes a legacy registration token or a
  Firebase installation ID; the push token stays opaque until a real project
  answers it
- Push urgency (how loud a wake is) and skipping wakes for records an agent's
  own command caused; every wake is one high-priority constant today

An open decision becomes locked only when a real execution path consumes it, a
test proves its invariant, and this document is updated with the reasoning.
