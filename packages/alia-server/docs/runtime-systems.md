# Runtime Systems

This page collects server subsystems that are used across the pipeline and
plugin model.

## Skills and Tools

Tools are atomic execution units. Skills are cognitive context. A skill can
contribute prompt text and bind a scoped set of tools, but it should not behave
like a giant function call.

Every built-in, component-owned, or plugin-owned tool/skill should be registered
in the database catalog. The runtime dependency tree tracks ownership so removal
can be safe.

Tool candidate selection uses the persisted tool catalog as a routing index.
The `tools.routing_keywords` and `tools.routing_text` fields are the primary
lexical source of truth; Rust only keeps generic structural boosts such as URL
inputs for `fetch` and arithmetic expressions for `calculate`. When an embedding
provider is available, the pipeline lazily stores routing embeddings for that
metadata and adds semantic similarity to lexical ranking.

## Tool Calling

The default `RigAgentRunner` delegates to [`InteractionTurnHost::run_steps`](../src/modules/interaction/tools/host.rs).
The host advances native history and admits buffered, streamed and tool requests through one model port.
It verifies the complete batch against the declarations and authorizations for the current round before issuing single-use references.
Search changes the declarations on the next round. A source can be read only through a live handle from this run.
Independent, authorized, free reads can share a batch. Dependent calls and billed operations execute serially.
In a summary round the host retains declarations needed to replay signed calls and rich receipts,
sets `tool_choice = None` and rejects new calls. A resumed turn rechecks the original context and allowance.

Custom Rust runners implement `agent_runner::AgentRunner` and are installed with
`ServerBuilder::with_runner`. In `run`, send a `ModelTurnRequest` through
`host.call_model(request)`, pass the returned references to
`host.execute_tool_call(reference)`, then return the final answer as a `String`.
Keep the response's opaque continuity with its assistant message when sending
tool results. That carries signatures and native call IDs to the provider.
The host tracks tool access for cache admission. See the [custom runner implementation](../src/agent_runner/tests.rs)
and its [database-backed integration case](../src/modules/interaction/integration_tests/memory_search.rs).

Execution records the first accepted call under the user's request and logical
operation key. The host can return a clear refusal, an observed ledger state,
or an unconfirmed submission. After an uncertain acknowledgement it looks up
the same operation. A proposal requiring confirmation can wait up to ten seconds for
approval and completion under the original turn deadline. [The execution service](../src/modules/execution/service.rs)
subscribes before inspecting the ledger. Each notification only triggers a fresh lookup.
Dispatch checks approval expiry in the database write. A verified terminal result
can continue the original signed exchange. If the result is still pending or unknown,
the host reports the recorded state and ends the model loop. A late device receipt
still belongs to the original effect.

[The supervisor](../src/modules/interaction/supervision.rs) permits four active
requests and owns up to twelve tasks including parked requests. Waiting for
confirmation releases the active permit. Continuing requires reacquiring one.
[Voice recovery](../src/grpc/voice_session/journal.rs) keeps the original deadline,
attempt count, usage and execution key. A claimed receipt reuses the authorized
user message and does not invoke the model or memory capture. An unavailable
native exchange ends explicitly. Cancellation or lost authority prevents further
presentation, including a replacement error notice.

The [worker](../src/modules/execution/receipt.rs) limits the complete serialized
completion to 64 KiB. It stores validated PNG, JPEG and WebP bytes separately
in `execution_media` with an execution ID, claim ID, position and 15-minute expiry.
Each image is limited to 512 KiB decoded. The worker accepts up to four images
per effect and 16 MiB per account, subject to the MCP message limit.
A failed image insert rolls back the media writes and records a presentation
error while preserving the successful execution. An ambiguous outcome stops
the batch for reconciliation.

At each model send the [receipt reader](../src/modules/execution/repository/media.rs)
matches the authorized account, original context, implementation, intent, model
call ID and successful completion before loading an image. The model must support
`tool_images`. The runner retains only the compact receipt. Gemini's separate
image array is paired with the original text and JSON positions via `part_order`.
Foreign JSON stays data even when it resembles a presentation.
The [loopback test](../src/modules/interaction/integration_tests/tool_receipts.rs)
checks the HTTP request against the execution ledger and counts actual tool calls.

Rust tools, MCP services, and WASM packages share `ToolEntry`, typed parameter
validation, host approval policy, and durable receipts. See the
[tool and fetch contract](../../../docs/concepts/skills-and-tools.md),
[MCP setup](../../../docs/operations/mcp-tools.md), and
[WASM setup](../../../docs/operations/wasm-plugins.md).

## Automation

Rules and scheduler tasks share condition and action registries.

- Rules are event-driven.
- Scheduler tasks can be cron, one-shot, interval, condition-polling, or
  event-subscription based.
- Cron accepts both 5-field Unix expressions and 6-field expressions with an
  explicit seconds column.
- Conditions include sensor, time range, event field, event pattern, and future
  plugin-defined evaluators.
- Actions include log, emit event, tool call, insights hooks, and future
  plugin-defined executors.

Sensor conditions use the shared sensor freshness policy. By default they ask
the source reader for a fresh value when the cache is missing or old, and fail
closed if only stale data is available. Individual conditions can opt into
`cache_only`, `best_effort`, custom `max_age_sec`, and custom `timeout_ms`.

## Memory and Insights

Memory is a built-in Alia runtime, parallel to Affect and Expression. It owns
what the assistant remembers, why it believes it, and which evidence supports
it. The runtime uses PostgreSQL canonical records, pgvector embedding side
tables, and PostgreSQL graph edge tables:

```text
Observation
  -> Memory Extractor
  -> Memory Policy / Dedup / Privacy
  -> Memory Store
  -> Graph Projection
  -> Hybrid Retrieval
  -> MemoryContextPack
```

Prompt assembly consumes `MemoryContextPack` sections, not raw memory rows:
preferences, projects, boundaries, affective guidance, relevant episodes, graph
context, and do-not-mention rules. Suppressed or private-runtime memories are
reported as hidden reasons for UI/debug views but are not injected into LLM
prompts.

The context pack also carries retrieval trace data for server-side replay:
retrieval path, component scores, graph relevance, affect relevance, and the
reason a memory was selected. This trace is for API/debug use only and is not
rendered into natural-language prompts.

Memory does not directly modify affect state. It emits `MemoryRecallEvent`
records, and Expression Runtime converts those into bounded appraisal events
before Affect Runtime reducers run. Expression planning reads only style
preferences, boundaries, project context, and constructive affective guidance.

Insights are background analysis hooks. Scheduled insights can ingest recent
conversation into the memory system, ask an LLM to extract durable memories,
consolidate existing memories, reflect on stable user context, detect repeated
habits, and review pending cache entries before enabling or deleting them. If
LLM or memory is unavailable, each phase degrades to a logged skip instead of
crashing the server.

The Memory Runtime also exposes explicit consolidation and user-control APIs for
dedupe, promotion, demotion, superseding, contradiction handling, topic/kind
deletion, hidden/private-runtime deletion, export, hidden reason inspection,
pause/resume controls, and privacy-mode updates.

## Cache

The cache is intended for safe, memory-independent, tool-independent responses.
Dynamic turns that depend on tools, current sensor values, personal memory, or
fresh external state should not be cached as direct final answers.

Pipeline writes create disabled pending entries. Only insights can promote an
entry to active direct return after LLM review and optional wording refinement.
Keyword exclusion lists live in `server.d/resources/cache_policy.toml`.

## Users and Auth

The server owns user identities, auth, and frontend-facing account APIs. The
voice pipeline must keep user ids explicit so memory, conversation history,
settings, tools, and future voiceprint identification can remain multi-user
safe.

Authenticated device turns follow the [voice pipeline](../../../docs/architecture/voice-pipeline.md).

```text
VoiceSession v2: ordered capture + local VAD evidence
  -> server Easy-Turn provider
  -> owner-bound PCM lease and capture intervals
  -> ordered WAV part and optional authorized text
  -> model steps, tool receipts and one final response
  -> registered Playback v3 / MotionControl output
```

The original account, channel, device boot, session, generation, and source
epochs constrain admission and downstream context. Easy-Turn supplies boundary
and control evidence. The model receives the original authorized samples, with
text only when explicitly enabled. Independent transcription stays on
`/voice/transcribe`. Raw device audio never enters the recovery journal. A
cancelled turn can still reconcile effects that were already dispatched.

The old `end_continuous_dialogue` tool has been deleted. A future explicit
input-session close action needs an authenticated owner and acknowledged capture
closure; Playback Fence alone is only output admission control.

## Agent History

Agent history is separate from chat transcript messages. It records route
decisions, cache checks, LLM calls, tool calls/results, memory/cache events, and
delivery events so the frontend can show how a turn was handled.
