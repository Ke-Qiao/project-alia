# Proactive Companion MVP

Last reviewed: 2026-07-21.

> Product-direction note (2026-07-20): this document remains a description of
> the existing proactive MVP and compatibility surface. The active target for
> autonomous affective initiative, including inference-driven comfort without
> per-interaction permission, is
> [Affective Personality Loop Plan](affective-personality-loop-plan.md).
> Its Phase 0 + Phase 1 behavior kernel and origin isolation are implemented
> and submitted in the
> [Affective Initiative Review](affective-personality-loop-phase1-review.md);
> production persistence and real delivery remain disabled.

This document defines the first proactive behavior slice for Alia. The goal is
to make Alia feel present and considerate, not to turn it into an unrestricted
autonomous agent.

The MVP should reuse existing server systems wherever possible:

- rules and scheduler for candidate triggers
- settings registry for user-visible controls
- memory and relationship state for context
- conversation pipeline for response generation
- expression runtime for delivery intent
- trace events for observability

## Product Boundary

Alia may initiate a conversation when there is a clear, user-respecting reason.
Examples include a scheduled check-in, the user returning after a long silence,
or a lightweight follow-up to something the user explicitly cared about.

Alia must not use proactive behavior as a hidden automation channel. Any tool
call, file write, command execution, smart-home action, or irreversible action
still follows the normal tool confirmation rules.

## Non-Goals

- Full autonomous multi-step task execution.
- PTY, remote container, or IDE-like agent workflow.
- Unbounded background conversation.
- Proactive messages that bypass quiet hours, frequency budgets, or rejection
  cooldowns.
- Hidden emotional manipulation or opaque personalization.

## User Controls

The first settings namespace should live under `core.policies.proactive.*`.

Required settings:

- `core.policies.proactive.enabled`: global proactive mode.
- `core.policies.proactive.quiet_hours`: local quiet-hour windows.
- `core.policies.proactive.daily_budget`: maximum proactive attempts per day.
- `core.policies.proactive.min_gap_minutes`: minimum spacing between attempts.
- `core.policies.proactive.cooldown_after_reject_minutes`: cooldown after the
  user says no, ignores the attempt, or dismisses the prompt.
- `core.policies.proactive.require_user_presence`: whether a presence signal is
  required before speaking.
- `core.policies.proactive.allowed_trigger_types`: allowlist of trigger classes.
- `core.policies.proactive.sensitive_topics`: topics that require explicit
  user initiation before Alia brings them up.

The frontend should expose these settings in the assistant behavior or
assistant style area, not in the advanced workspace.

## Trigger Classes

Initial trigger classes:

- `time_check_in`: morning, evening, sleep window, or scheduled check-in.
- `presence_return`: user returns after a quiet period.
- `long_silence`: user is present and there has been no interaction for a
  configured period.
- `memory_follow_up`: follow up on a previous explicit user goal, plan, or
  topic.
- `environment_notice`: sensor or smart-home context suggests a useful, low-risk
  prompt.
- `relationship_initiative`: low-frequency companion-style initiative shaped by
  familiarity, recent mood, and interruption tolerance.

The MVP should start with `time_check_in`, `presence_return`, and
`memory_follow_up`. Environment and relationship-only triggers can remain
behind feature flags until the policy gate is stable.

## Decision Pipeline

Every proactive attempt should pass through the same decision sequence:

```text
candidate trigger
  -> context collection
  -> policy gates
  -> affect and relationship weighting
  -> prompt construction
  -> conversation pipeline turn
  -> expression planning
  -> trace and feedback capture
```

Policy gates run before any LLM call:

- proactive mode is enabled
- current local time is outside quiet hours
- daily budget remains
- minimum gap has passed
- rejection cooldown has passed
- trigger type is allowed
- required presence signal is satisfied
- sensitive topic filters pass
- source channel can deliver without blocking the fast voice path

If a gate fails, the system records a suppression trace and does not call the
LLM.

## Conversation Contract

Proactive turns should use the normal conversation pipeline with explicit source
metadata:

- `source = proactive`
- `trigger_type`
- `trigger_id`
- `policy_decision`
- `reason`
- optional `memory_refs`
- optional `affect_snapshot`

The pipeline should not reimplement routing, memory retrieval, tool selection,
expression planning, or TTS. It should add enough metadata for the existing
pipeline to understand that this is a proactive turn and to keep the output
brief.

If the proactive turn needs a slow background task, Alia should first produce a
short acknowledgement and then continue through the background agent loop.

## User Feedback

The user must be able to correct proactive behavior with lightweight feedback:

- "not now"
- "less often"
- "do not bring this up"
- "this was helpful"

Feedback should update policy state before it updates long-term relationship
state. For example, "not now" should primarily set cooldown; it should not be
treated as relationship rejection unless repeated patterns justify it.

## Trace Events

The MVP should add trace events for explainability:

- `proactive_candidate`: a trigger produced a candidate attempt.
- `proactive_suppressed`: a policy gate blocked the attempt.
- `proactive_turn_started`: the system started a conversation turn.
- `proactive_feedback`: user feedback changed proactive policy state.

Trace fields:

- `trigger_type`
- `trigger_id`
- `reason`
- `policy_decision`
- `suppression_reason`
- `budget_remaining`
- `quiet_hours_match`
- `min_gap_remaining_sec`
- `cooldown_remaining_sec`
- `memory_refs`
- `affect_snapshot`

These traces should answer one user-facing question: "Why did Alia speak, or
why did it stay quiet?"

## Acceptance Criteria

The MVP is acceptable when:

- Alia can run at least one scheduled check-in through the normal conversation
  pipeline.
- Alia can suppress proactive speech during quiet hours.
- Alia respects daily budget, minimum gap, and rejection cooldown.
- Alia records trace events for both spoken and suppressed attempts.
- The frontend exposes proactive mode and quiet-hour controls.
- Tool use from proactive turns still requires the normal confirmation queue.
- The fast voice path remains independent from slow background agent work.

## Test Plan

Backend checks:

- policy gate unit tests for enabled, quiet hours, budget, min gap, cooldown,
  trigger allowlist, presence requirement, and sensitive topics
- scheduler/rule integration test that produces a proactive candidate
- suppression trace event test
- proactive turn metadata test
- confirmation test proving proactive tool calls cannot bypass approval

Frontend checks:

- TypeScript typecheck passes
- proactive settings render in Chinese, Japanese, and English
- toggling proactive mode and quiet hours sends the expected settings payload
- settings UI remains separate from the chat workspace

Runtime checks:

- no proactive turn starts when disabled
- no proactive turn starts inside quiet hours
- approving a proactive tool request uses the existing confirmation queue
- a proactive response can produce expression intent without requiring an
  embedded node to be connected
