# Renoa model/tool loop v0

## Status and authority

This document defines the first real runtime plugin above `renoa-kernel`.
[`renoa-kernel-v0.md`](renoa-kernel-v0.md) remains authoritative for durable
execution laws. [`agent-v0.md`](agent-v0.md) remains authoritative for the
provider-neutral model, message, and tool vocabulary. This runtime consumes
both without making either depend on it.

The implementation lives in `crates/renoa-agent-loop`. It is a replaceable
agent behavior, not part of the non-replaceable kernel. A different loop can
implement `LoopPlugin`, define its own checkpoint and events, and use different
effect adapters without changing kernel control flow or schema.

The current capability status and deliberately deferred gaps are tracked in
[`agent-loop-readiness.md`](agent-loop-readiness.md).

Future model, tool, and loop capabilities should reuse established external
standards at adapter boundaries where their semantics fit. A Renoa-specific
contract is justified only by a concrete durability or execution invariant the
external contract does not express. The exact standard, version, and mapping
must be chosen and tested with the consumer that needs each capability; this v0
does not reserve speculative fields for them.

## Dependency direction

```text
renoa-agent             renoa-kernel
messages/model/tools    durable execution laws
          \             /
           renoa-agent-loop
           model/tool behavior
                   |
              renoa-local
          provider/workspace host
```

`renoa-kernel` does not depend on `renoa-agent`, a provider, a workspace, or
this loop. `renoa-agent-loop` does not access SQLite, files, processes,
credentials, or a network except through kernel-dispatched effect adapters.

## Runtime composition

`build_runtime` consumes four concrete host choices:

- `AgentLoopConfig`: system instructions and non-zero model/tool-call limits;
- `ContextBinding`: a pure context strategy and its stable revision;
- `ModelBinding`: any `renoa-agent::Model`, its stable revision, and recovery
  declaration; and
- zero or more `AgentToolBinding` values: any `renoa-agent::Tool`, a stable
  revision, and recovery declaration.

`build_runtime_with_code_mode` adds one optional, closed `CodeModeBinding`:
the model sees `code_mode`, while its evaluator and `tool_execute` MCP executor
are separate hidden effect bindings. The builder rejects a visible duplicate
of either name and requires the hidden executor to be `NeverReplay`. The
evaluator is `SafeToReplay` because it runs Python without dispatching MCP
calls itself. Its stable revision includes the worker binary and resource
policy. Existing runtimes without this binding keep their direct-tool shape.

The builder validates context, model, and tool revisions, computes a content
digest over the context revision, instructions, limits, advertised tool order
and specifications, and recovery declarations, and then creates the exact
kernel `RuntimeManifest`. Provider, context-strategy, and tool replacement
therefore change bindings, not kernel code. Replacing the loop means supplying
another `LoopPlugin` to the kernel.

`ContextStrategy` is synchronous, pure loop policy. It receives the complete
decoded durable transcript, each message's operation and journal sequence, the
active operation identity, the frozen request shape, and the latest activated
context checkpoint. It chooses either the next model-facing view, a compaction
plan, or an explicit capacity failure. The built-in `FullHistoryStrategy`
preserves projection-only behavior. `CompactingContextStrategy` adds Renoa's
bounded portable-summary policy using a host-supplied deterministic
`ContextSizer`. A strategy revision must change whenever its behavior changes;
an active operation accepts only the frozen revision. Context preparation never
mutates the semantic journal or performs external work.

The compacting strategy distinguishes the provider dispatch limit from an
optional earlier automatic trigger. Crossing the trigger starts the same
durable summary path as capacity recovery, while the provider's real limit
remains available to one indivisible active request that has no safe cut. Its
post-compaction target bounds the checkpoint plus retained request shape; it is
not a replacement model context window. That target splits into a retained-tail
budget, which bounds the system prompt, every tool schema, and the retained
messages together, and a checkpoint budget, which bounds the activated summary
alone. The automatic planner and the summary validator enforce one slice each,
so fixed request overhead is charged exactly once and a checkpoint budget stays
reachable even when the activated prompt and tool schemas alone exceed it.

`CompactionLimits` can also bind an optional serialized model-visible JSON byte
budget (`RequestByteBudget` via `with_request_byte_budget`), triggering automatic
compaction and trimming retained tails on serialized byte size alongside tokens,
and failing with `PayloadLimitExceeded` if an indivisible request exceeds its
dispatch byte ceiling. The byte ceiling is Renoa's own bound on the model-visible
JSON, not a provider's documented payload limit. Compaction the request does not
need to be dispatched is skipped when it would summarize tool results the model
has not answered yet, or when the messages it keeps would still be over a
trigger, so a large new image is seen before it can be summarized and an
oversized message does not start a summary at every step.

The same strategy boundary owns user-requested compaction. It borrows one
already-decoded idle `ContextInput` and returns either an exact summary plan, an
up-to-date estimate that requires no model call, or an explicit capacity
failure. The loop, not the strategy, persists and executes a returned plan.

Custom strategies construct their own typed `CompactionPlan` and the loop
validates its request shape and durable cut before persistence. The built-in
compactor also accepts a replaceable `ContextProjector`. It applies that
projector before every normal-request and retained-tail size estimate, so the
concrete normal request is sized after projection. Summary requests remain
isolated from this projection and advertise no tools. Projector behavior is
frozen through the surrounding context revision.

`CompactionPlanner` is the pure planning helper used by the replaceable
compacting strategy. Given
validated limits, an optional activated checkpoint, the exact normal request
shape, and model-aware sizing, it selects a safe durable prefix and constructs
the exact summary request. It keeps tool calls with their results, preserves the
active user request in the retained tail, bounds large tool output in summary
input, and uses monotonic binary searches instead of rebuilding every possible
prefix. It chooses the first safe cut meeting the retained-tail target, or the
largest dispatchable summary prefix when no cut can meet that target. It does
not call a model, write storage, or activate a summary. The loop executes its
plan as an ordinary persisted model effect and activates only a validated result
as a semantic event.

## Durable formats

The loop accepts two strict versioned JSON command shapes. A prompt may carry
the time the Host admitted it and the context it computed then:

```text
AgentCommand {
  content: Vec<ContentBlock>,
  observed_at_unix_ms?: i64,
  context?: [{ source: "surface" | "plugin:<id>", text: String }]
}
```

The content-only shape remains valid, and `context` requires
`observed_at_unix_ms`. Each source contributes at most once, each text is 1–256
bytes with no control character but a line break, and all texts together hold
at most 1 KiB. An empty context is stored by omission. The observation is part
of the admitted command, so retry and restart cannot read a newer clock value
or recompute context for the same command.

A prompt admitted before per-message context may instead carry
`turn_timing: { observed_at, observed_at_unix_ms,
elapsed_since_previous_user_message_ms? }`. It still decodes and re-encodes
byte-identically; it cannot be combined with the newer fields, and no new
command uses it.

The control shape currently has one value:

```json
{ "control": "compact" }
```

Mixed fields, unknown controls, and unknown fields fail closed. A compact
control contributes no user message to model-visible or replayed conversation
history.

Each model-visible message is a semantic event with kind:

```text
renoa.agent.message.v1
```

The payload is exactly one provider-neutral `renoa-agent::Message`. Other
semantic event kinds are ignored because they may belong to observers or other
runtime features. An unknown version under the `renoa.agent.message.` namespace
fails closed instead of silently changing model history.

A prompt with context records a separate semantic event:

```text
renoa.agent.turn-context.v1   { entries: [{ source, text }] }
```

A prompt admitted with `turn_timing` records `renoa.agent.turn-timing.v1`
instead. Either event belongs to the latest earlier user message of its
operation: the one its command started with, or a steer (see Steering). A user
message has at most one of them. Duplicate, orphaned,
malformed, or unknown-version events fail closed. Context preparation appends
the same `<turn_context>` block to that user message for every normal request,
size estimate, and compaction summary: each entry sits in a
`<context source="...">` element with `&`, `<`, and `>` escaped, so entry text
cannot open or close a tag. The durable
message payload itself stays unchanged, so surface replay does not show Host
bookkeeping. Reconstructing old turns with their original observations also
keeps prior model-message prefixes byte-stable when a new turn is appended.

A receipted prompt, one the Host admits on its own behalf with no time or
context, records a marker on its operation:

```text
renoa.agent.receipted.v1   {}
```

An operation is marked at most once, and a receipted operation carries no
turn timing or context; anything else, or an unknown version, fails closed.
Every request after a marked operation finishes shows its whole exchange as
one user message, the receipt the context strategy renders from the
operation's own messages, at the sequence of its last message; a checkpoint
that ended inside the operation moves to that end. The operation being
prepared always sees its own exchange, the journal keeps every message, and
surface history leaves the marked exchange out. A strategy that renders no
receipt fails the request.

An activated portable summary is a separate semantic event with kind:

```text
renoa.agent.context-checkpoint.v1
```

Its payload contains the exact summary and the durable message sequence it
covers. Context checkpoints must be non-empty, refer to an earlier message, and
strictly advance the previous boundary. Unknown versions under this namespace
fail closed. They project history for the model; they never delete or rewrite
the full message journal.

Each successfully settled explicit-compaction operation also records:

```text
renoa.agent.compaction-result.v1
```

Its payload contains the deterministic estimated input tokens for the exact
idle request after checkpoint activation. It is durable surface telemetry, not
conversation content. Unknown versions under this namespace fail closed.

Checkpoint schema 7 contains the loop program counter, in-flight model /
compaction / Code Mode request digests, active top-level tool batches, and
Code Mode's bounded log of prior nested plugin calls:

```text
NeedModel(model_turns)
AwaitingModel(model_turns, request_digest)
AwaitingCompaction(model_turns, covered_through_sequence, request_digest, max_attempts, attempt, prior_usage)
AwaitingExplicitCompaction(covered_through_sequence, request_digest, max_attempts, attempt, prior_usage)
NeedTool(model_turns, pending_current, pending_remaining)
AwaitingTool(model_turns, active_batch, pending_remaining)
AwaitingCodeStep(model_turns, pending, run, request_digest)
AwaitingCodeCalls(model_turns, pending, run, snapshot, identity_indexed_call_wave)
Terminal
```

Conversation history is reconstructed from durable semantic events. It is not
hidden in process memory or owned only by the checkpoint. `NeedTool` keeps the
next top-level tool call and a queue of remaining calls, so restart never
interprets an unchecked positional cursor. When dispatching from `NeedTool`,
consecutive tools declared `ToolConcurrency::ParallelSafe` (for example local
read-only workspace tools) are grouped into one concurrent kernel effect batch
in `AwaitingTool`, while `ToolConcurrency::Exclusive` tools (the default) run
alone; settled children are matched by call identity and appended in source
call order. While waiting on a normal model turn, the checkpoint stores the
SHA-256 digest of the persisted model request instead of recomputing and
comparing the full request on settlement, cancellation, or unknown-effect
abandonment. A Code Mode run keeps its stable operation/call identity, wave and
total-call budgets, a compact `calls_log` of prior nested plugin calls
(wave, call identity, tool reference, status, bounded summary, and
`may_have_changed_state`), and an opaque Monty snapshot while waiting on nested
calls; while waiting on a Python step evaluation, it stores the SHA-256 digest
of the persisted step request instead of duplicating it in the checkpoint. A
call wave retains exact call identities and declaration order; settled children
are matched by identity, not completion order. While compacting, the checkpoint
keeps the durable cut, the SHA-256 digest of the persisted summary request,
bounded attempt counters, and accumulated retry token usage so restart cannot
silently re-plan work already in flight without duplicating the summary
request.

Loop binding revision 20 (checkpoint schema 7) tracks a compact log of prior
nested plugin calls on `CodeRun`, includes those `completed_calls` alongside
Code Mode failures, cancellations, and abandonments so the model sees what
already ran, and implements `LoopPlugin::resolve_unknown_effect` for
`AwaitingCodeCalls` so an unknown nested plugin outcome resumes Python with a
`RuntimeError` on that future while keeping settled sibling results and never
replaying `NeverReplay` calls. Loop binding revision 19 adds opt-in
`ToolConcurrency::ParallelSafe` top-level tool batching and SHA-256 request
digests for `AwaitingModel` (checkpoint schema 6). Loop binding revision 18 moves in-flight compaction and Code Mode step
checkpoints to SHA-256 request digests (checkpoint schema 5) and persists
compaction token usage on activated context checkpoints. Revision 17 tells the
compactor its exact checkpoint token budget in the summary prompt. Revision 16 ends a turn on a tool result that carries a closing
message. Revision 15 adds the receipted prompt command and the
`renoa.agent.receipted.v1` marker, and shows a finished marked operation as
its receipt. Revision 14 gives a context summary its own model effect binding,
`renoa.agent.compaction`, beside `renoa.agent.model`; both run the same model at
the same revision. Its adapter never reports an assistant message, so no
observer can present a summary as a reply. A summary effect saved under
revision 13 belongs to the old binding, so an operation unfinished at that
revision needs its original runtime. Revision 13 adds prompt commands observed with attributed
per-message context and the `renoa.agent.turn-context.v1` event; stored
`turn_timing` commands still decode. Revision 12 adds Code Mode phases and a validated pending-call
queue, and balances an already-recorded assistant call when a tool adapter
fails definitively. Revision 11 validates a candidate checkpoint against its own
budget, so fixed request overhead is charged exactly once instead of once as
retained shape and again as checkpoint. Revision 10 adds durable per-turn
timing and deterministic model-facing projection without changing content-only
commands. Revision 9 keeps durable structured tool details available to the
Host while removing them from every normal and compaction model request.
Revision 8 added typed manual compaction, its durable result, and model-free
completion after summary activation. Revision 7 added durable
summary execution, checkpoint activation, and typed provider-overflow recovery.
Revision 6 added durable message origins
to context input and the pure bounded compaction planner. Revision 5 added
replaceable, revision-frozen context projection. Revision 4 added loop-owned
durable cancellation closure. Revision 3 added explicit, honest closure of
unknown model and tool effects. Revision 2 added fail-closed tool-call identity
validation and typed live tool uncertainty.

Runtime revisions are forward-only for unfinished operations. The Host
currently supplies only the current loop revision, while the kernel freezes the
exact manifest per admitted operation. An operation left unfinished under
revision 11 therefore returns `RuntimeMismatch` under a revision-12-only Host and
must be finished with its original runtime; Renoa does not guess a migration.
Deployments drain active work before replacing the runtime and do not retain
historical runtime installations to satisfy these mismatches.
Terminal operations and their semantic history remain loadable. Likewise, a
pre-revision-8 loop cannot decode the compact control command.

## Execution rules

One admitted operation advances as follows:

```text
command
  -> commit user-message event
  -> when supplied, commit its turn-context or turn-timing event
  -> prepare the durable transcript
       -> if oversized: persist exact summary request
          -> model effect
          -> validate and commit context-checkpoint event
          -> prepare again
       -> otherwise: project the model-facing view
  -> persist exact model request
  -> model effect
  -> commit complete assistant message
  -> zero or more persisted top-level tool effects and tool-result events
  -> next model effect
  -> commit final assistant message and complete
```

An explicit compaction control follows a separate terminal path:

```text
compact control
  -> reconstruct the idle durable transcript without appending a user message
  -> if already covered: commit only the current compaction result
  -> otherwise persist the exact safe summary request
       -> model effect with no tools
       -> validate the complete summary
       -> atomically commit context-checkpoint and compaction-result events
  -> complete without a normal assistant model call
```

The loop expresses each sequential model, compaction, or direct tool call as a
one-member kernel effect batch. Before accepting the settled batch, it requires
exactly one child and checks that child's binding and request against the durable
checkpoint and reconstructed transcript. A tool result must retain the call
identity and name from its request.

When `code_mode` is selected, the loop records its one outer assistant tool
call, persists a pure Python evaluator step, and either records one final
`code_mode` result or persists a batch of independently dispatched MCP child
effects. Child requests use a stable run/wave/call identity, the unchanged MCP
reference and exact arguments. Each child uses the existing `tool_execute`
adapter and `NeverReplay` recovery. After every child settles, the loop
validates the whole batch, appends each call's compact audit entry to
`CodeRun::calls_log`, and resumes the saved Monty snapshot with keyed
`CodeCallOutcome` entries (`Value` for settled results, `Error` for unknown
outcomes). When one or more nested `NeverReplay` children end in
`OutcomeUnknown` (live or after process loss), `resolve_unknown_effect`
preserves every settled sibling result, leaves every unknown child permanently
at `OutcomeUnknown` without replay, and resumes Python with a `RuntimeError` on
each unknown future explaining that the call may or may not have run and should
be checked before repeating. A later wave is another persisted batch. Nested
requests, outputs and snapshots stay in the kernel effect journal; only the
final outer result enters semantic conversation history and model context.
When a script fails (Python error, final result over 1 MiB, wave results over
2 MiB, budget limit, evaluator or nested-adapter failure, cancellation, or
explicit abandonment) after one or more nested calls ran, the outer `code_mode`
error includes `completed_calls` (`wave`, `call_id`, `tool`, `status`, short
`summary`, `may_have_changed_state`) bounded to the 1 MiB result limit.
Definite evaluator or nested-adapter failure, unknown abandonment, and
cancellation close the outer call and any later top-level calls with error
results. An unknown MCP child is never replayed by the loop.

A tool result may carry a closing message and a `not_run` text, as
`ask_owner` does. The loop records the result without them, gives every later
call of the same response the `not_run` text as an error result, appends the
closing message as the turn's last assistant message, with the provider, API
and model of the assistant message that made the call, and ends the operation
waiting for input; the next command is a new operation that answers it. An
empty closing message fails the operation, and a cancellation that settles
such a result records it without the closing message. A Code Mode child that
carries one stops the run: Python is not resumed, the outer `code_mode` result
holds the content and error flag of every result of that wave, or only that
the run stopped when that passes the 1 MiB final-result limit, and the reply
is every closing message of the wave in call order.

Code Mode accepts at most 64 KiB of source, 32 MCP calls in one wave, 128
calls and 32 waves in one run, a 2 MiB encoded snapshot, 2 MiB of MCP results
returned to Python per wave, and a 1 MiB final Python value. A result over
the wave limit becomes one model-visible `code_mode` error without resuming
Python. Values crossing the MCP boundary must be JSON-compatible; integers
outside signed 64-bit range are rejected rather than rounded. These are loop
and worker limits, not a claim that a remote MCP server deduplicates a request.

The implemented behavior matches the shared Renoa loop rules needed by this
slice:

- only complete model responses become semantic history;
- tool calls run sequentially in source order;
- another model request occurs only after every assistant tool call has one
  ordered, authoritative result;
- an unknown tool becomes a model-visible error without starting an external
  effect;
- calls from a length-stopped response are not executed and receive
  model-visible errors;
- a tool result with a closing message ends the turn without another model
  request;
- empty or duplicate model tool-call identifiers fail the operation before the
  assistant message or any tool effect is committed;
- model-turn and per-response tool-call limits fail the operation explicitly;
- a context strategy can replace the model-facing message view without
  deleting or rewriting durable history;
- Host timing is admitted once, remains outside the stable system prompt and
  surface history, and is deterministically reattached to its exact user turn;
- a context strategy can derive a deterministic, bounded compaction plan from
  real durable operation and sequence metadata without changing that history;
- an externally implemented strategy can execute its own typed compaction plan,
  and an external projector is included before every relevant size decision;
- every summary request is an exact persisted model effect with no advertised
  tools, and only a non-empty response accepted by the strategy that created
  the plan may activate;
- the built-in `CompactingContextStrategy` additionally requires a complete,
  normally stopped, bounded response with all seven non-empty checkpoint
  sections;
- malformed summaries retry the same frozen plan only up to the strategy's
  explicit bound; cancellation, unknown outcomes, and a compactor provider
  rejection never invent or activate a checkpoint;
- process loss replays an unsettled safe summary effect with the same identity,
  while a settled summary activates after restart without another model call;
- explicit compaction never enters conversation history, never follows its
  summary with a normal model call, and redelivery returns the same durable
  result without resampling;
- an explicit compaction whose summary input cannot fit the dispatch limit
  fails before invoking the model and activates no partial checkpoint;
- a typed provider context-window rejection triggers the same compaction path
  without repeating the known-oversized normal request;
- a summary request reaches observers as a model request but never as an
  assistant message, while the reply around it still does, and its usage stays
  in the session total;
- durable cancellation balances every outstanding tool call in source order,
  while preserving a settled current result and distinguishing work that never
  dispatched from work that may have run; and
- a new operation reconstructs prior session messages from the event log.

Approvals and authoritative settlement of an unknown effect are not implemented
by this runtime slice. Transient streaming is exposed via
`build_runtime_with_events` / `build_runtime_with_code_mode_and_events`, and
consecutive `ToolConcurrency::ParallelSafe` tools run concurrently in one
kernel effect batch.

## Steering

A steer is a message the kernel recorded for the running operation
(`renoa-kernel-v0.md`, Steering). The loop takes pending steers in only where
the operation is about to ask the model again, after the turn limit is checked:
the persisted request of a model call in flight must still match the history,
so nothing joins while that call runs. Each steer whose command is a person's
prompt becomes a user message of the operation, followed by its own
turn-context or turn-timing event, in one `AcceptSteers` decision; the next
request then includes it. An operation started by a receipted prompt or a
control takes none, since its exchange is replaced or never shown. A steer the
loop leaves, or one pending when the operation ends, is released, and the Host
runs it as its own command.

## Keeping the person posted

A person sees only the text an agent writes, so the loop reminds an agent that
works quietly. When building a request, after three model steps in a row that
called tools without any text, the last tool result of the third step carries a
`<reminder>` asking the agent to say in a sentence or two what it has done and
what comes next. A user message, which starts each operation and each steer,
and any step with text count again from zero. The reminder is added to the
request's final messages, after the context strategy compacts and projects
them, and is never part of the journal. Its place depends only on the messages
before it in the request, so later requests show it in the same place until
compaction or a receipt rewrites the history before it.

## Effect adapters and recovery

The model adapter decodes the exact persisted `ModelRequest`, invokes the
selected `Model` through `sample_model`, and returns one complete serialized
`ModelResponse`, a typed pre-inference rejection, a definite adapter failure,
or explicit uncertainty. A typed context-window rejection is settled durably so
the loop can request compaction; it is not copied into model-visible history. A
typed authentication rejection proven to precede inference settles as a clear
operation failure and is likewise absent from model-visible history. Other
pre-inference provider failures (`known_not_started`) also settle as definite
failures with the adapter's concise message. An incomplete stream, cancellation
after dispatch, or provider error whose inference outcome is `unknown` never
becomes a false terminal failure: the kernel replays the live unknown report
once through the same persisted request when the effect is safe to replay and
the report came from that effect's first durable dispatch, unless a cancellation
is already recorded for the operation, which closes it as cancelled instead. Any
other unknown report makes the uncertainty durable and blocks the
operation. If assistant
output has started, the inference outcome is `unknown` even when the failure
category remains classified. Provider wire formats,
authentication, and provider-internal transport behavior remain inside the
selected model.

Each tool adapter decodes one exact persisted `ToolCall` and invokes its
selected `Tool` through `invoke_tool`. Success and definite failure return one
complete serialized `ToolResult`. If the tool cannot prove whether its external
action completed, the adapter returns `EffectCompletion::OutcomeUnknown`; it
never serializes uncertainty as a failed result. The kernel's attempt-scoped
cancellation signal is passed through unchanged, and the tool must stop work it
owns before resolving. Workspace policy and side-effect authorization remain in
the host tool.

The host selects `SafeToReplay` or `NeverReplay` per binding. The kernel, not
the adapter or loop, applies that declaration after process loss and to a live
unknown outcome reported by an adapter. Tests prove that an interrupted safe
model invocation reuses the same batch identity, effect identity, and request,
that a live
unknown report from a safe effect's first durable dispatch replays once with
the same persisted
request before uncertainty becomes durable, while an interrupted never-replay
tool becomes `OutcomeUnknown` and is not called again. A dropped drive also
holds session ownership until its in-flight adapter has completed cancellation
cleanup.

The host may explicitly abandon an `OutcomeUnknown` operation. For an unknown
model effect, the loop records no invented assistant response. For an unknown
tool effect, it emits one error result saying the current call may have
finished, followed in source order by error results saying later sequential
calls were not run. This closes the provider-neutral transcript without
claiming that the uncertain external action failed or never happened. The
kernel commits those events with the failed operation, releases queued work,
and leaves the effect itself permanently unknown. A repeated abandonment adds
nothing and returns the same terminal outcome.

The host may instead durably cancel any active operation. Cancellation of model
work records no invented assistant response. Cancellation before tool dispatch
records a model-visible error saying the call was not run. Cancellation after a
definite tool result preserves that exact result; cancellation after uncertain
dispatch says the call may have finished. Every later sequential call receives
a call-matched not-run error. The operation ends without making another model
request, but the balanced history is visible to the next operation's model
request. Internal adapter errors are never copied into these tool messages.

Compaction uses the same model and recovery declaration as ordinary sampling,
registered as its own effect binding (`renoa.agent.compaction`, at the model's
revision), and its exact persisted request advertises no tools. The model
events of a summary request (start, provider traffic, chunks, retries, end and
failure) reach observers like any model request, but `MessageStart`,
`MessageUpdate` and `MessageAbort` never do: they describe an assistant
message, and a summary is not one. The adapter classifies every event kind in
one exhaustive match, so a new kind must be placed before it compiles.
`recorded_token_usage` totals durable semantic events—assistant messages and
activated context checkpoints (including prior retry attempts)—so an activated
summary's attempts stay in the session's usage even after finished effect
outcomes are released. Before dispatch
and again before settlement, the loop validates that its saved boundary is
still a safe cut in the durable transcript. A valid response and its activated
checkpoint event commit in one kernel transition. An unknown summary outcome
blocks honestly; explicit abandonment or cancellation terminates without
creating a summary.

## Local proof

`renoa-local` exposes its guarded read, edit, write, Bash, grep, and find tools
as `AgentToolBinding` values. The kernel coding-turn test uses a deterministic
scripted model and the real local edit tool to change a workspace file through
this path:

```text
Kernel -> agent loop -> model adapter -> tool adapter -> LocalWorkspace
```

The model boundary is deterministic; the file mutation, path confinement,
effect persistence, transcript construction, and terminal operation path are
real.

## Relationship to the retired execution path

The loop rules and leaf calls are adapted from Renoa's own `renoa-agent` and
`renoa-harness` behavior. No external source is copied. The pure planner and
bounded checkpoint formatter were adapted from repository commits
`6e8fccdb193f801b21812c14364752aaa30621c5` and
`47eddbc5de74113fcb688f3f739b943e6e96826e`, under this repository's
`Apache-2.0 OR MIT` license. The old harness crate has been retired; its source
remains recoverable through Git history and its design record remains archived
in [`harness-v0.md`](harness-v0.md). Its unknown-tool abandonment behavior was
replaced on the kernel path by the generic kernel transition and loop-owned
transcript closure.

The original kernel handoff's generic foundation, model/tool-loop adaptation,
real local coding turn, and durable compaction migration are now complete.
`renoa-local::build_local_runtime` now composes the loop, Renoa-owned model
provider adapter, compaction strategy, and complete local tool set into the
first product Host.
The headless local runner executes Renoa Alpha's versioned instructions and
workspace rules through that kernel path. The Host contract is recorded in
[`renoa-host-v0.md`](renoa-host-v0.md), and Alpha's contract and research
record are in [`renoa-alpha-v1.md`](renoa-alpha-v1.md). ACP now exposes this
Host while transient presentation stays outside the kernel. The UI can build
on that ACP contract without creating another execution engine. RCP remains
separate continuity work.
