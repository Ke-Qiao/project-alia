# Product Direction

Last reviewed: 2026-06-20.

Alia is an emotionally present companion entity with agent capabilities. It is
not an IDE agent with a body attached to it.

The product should feel like a desktop companion that can notice, remember,
respond, move, and help. Agent tools, sandbox execution, file access, and smart
home control are supporting capabilities. They should make Alia more useful
without taking over the main experience.

## North Star

Alia should be experienced as a present companion:

- It responds quickly enough to feel conversational.
- It expresses attention through voice, gaze, head motion, and facial motion.
- It remembers personal context under user control.
- It can gently initiate interaction when there is a good reason.
- It can use tools and local agent abilities when useful, but does so with
  clear boundaries and approval for risky actions.

The target is an embodied emotional companion with practical agency, not a
general-purpose coding or automation workspace.

## Product Shape

### 1. Presence Loop

The presence loop is the primary real-time experience. It should optimize for
latency, continuity, and believable attention.

Responsibilities:

- Wake/listen, speech recognition, and turn-taking.
- Short natural replies.
- TTS delivery.
- Head pose, gaze, nodding, expression, and idle motion.
- Interruption and recovery.
- Minimal context retrieval needed for the current turn.

Design rule:

Presence should never wait on long-running agent work. If a tool or task may be
slow, Alia should acknowledge it quickly and continue the work in the
background.

### 2. Affective And Relationship Loop

This loop maintains the emotional and relational state that shapes how Alia
responds and moves.

Responsibilities:

- Track short-term affect such as calm, curiosity, concern, excitement, or
  frustration.
- Track relationship-level familiarity and preferences.
- Convert dialogue cues into expression intent.
- Adjust voice style, motion intensity, and proactive behavior.
- Keep sensitive emotional or personal data under explicit privacy controls.

Design rule:

Emotion should affect delivery and initiative, not become an opaque hidden
reason for unsafe action.

### 3. Proactive Loop

The proactive loop decides whether Alia should speak first.

Initial trigger classes:

- Time-based: morning, evening, sleep window, scheduled check-in.
- Presence-based: user returns, prolonged silence, device wake.
- Memory-based: follow up on previous topics or user goals.
- Environment-based: sensor state, smart home state, calendar-like context.
- Relationship-based: preference, familiarity, recent mood, interruption
  tolerance.

Required controls:

- User-visible proactive mode.
- Quiet hours.
- Frequency budget.
- Cooldown after rejection or ignored attempts.
- Topic sensitivity filters.
- A way to say "not now" and have that preference matter.

Design rule:

Proactivity should feel like tact, not automation noise.

### 4. Background Agent Loop

The background agent loop performs useful tasks that do not need to block the
presence loop.

Responsibilities:

- Tool calls.
- Smart home actions.
- Sandbox file operations and command execution.
- Memory consolidation.
- Summaries, plans, and structured notes.
- Long-running jobs in later phases.

Required controls:

- Confirmation for risky or irreversible actions.
- Clear pending/approved/rejected state.
- Result summaries that can be spoken or shown.
- No direct bypass from frontend to `confirmed: true`.

Design rule:

Agent work should support companionship. If a feature primarily makes Alia feel
like a developer tool, it belongs in an advanced panel or should be deferred.

### 5. Workspace And Debug Loop

The workspace is an advanced surface for inspection and controlled task work.
It should not become the default product home.

Appropriate uses:

- Inspect conversation trace.
- Review tool calls and approvals.
- Preview sandbox files.
- Queue approved file writes or commands.
- Debug server/channel state during development.

Non-goals for the near term:

- Full IDE replacement.
- Full terminal/PTY as a default surface.
- Remote container orchestration.
- Autonomous multi-step file editing without approval.

## Workflow Implications

### Fast Path Versus Deliberate Path

Alia needs two separate runtime speeds:

- Fast path: voice turn, short reply, expression, motion.
- Deliberate path: tool use, sandbox work, memory consolidation, proactive
  planning.

The fast path should be allowed to produce a useful immediate response while the
deliberate path continues asynchronously.

### Agent Capability Priority

Agent features should be prioritized only when they improve one of these:

- Better companionship.
- Better memory and continuity.
- Better safe help around the home.
- Better transparency for actions Alia performs.

Agent features should be deprioritized when they primarily improve:

- Generic coding workflows.
- Unrestricted terminal use.
- Complex autonomous task execution unrelated to companion behavior.
- Debug surfaces that ordinary users would not need.

### Proactive Behavior Priority

The next product work should move toward proactive emotional interaction:

- Define proactive policy and settings.
- Add scheduler/rule hooks for proactive turns.
- Add a user-facing control for proactive mode and quiet hours.
- Route proactive turns through the same conversation, memory, expression, and
  TTS pipeline.
- Add trace events that explain why Alia initiated a turn.

### Body And Expression Priority

The software should expose expression intent in a way the physical bust can
consume.

Near-term expression outputs:

- Dialogue act.
- Gaze target or attention state.
- Head motion intent.
- Eyelid/brow intent.
- Intensity and interruptibility.
- Safety limits for motion frequency and amplitude.

The physical mechanism can evolve independently, but the software contract
should be designed around expressive intent rather than raw servo choreography.

## Roadmap Reorientation

### Phase A: Direction Lock

- Treat this document as the product north star.
- Keep chat/workspace/sandbox as supporting infrastructure.
- Stop expanding IDE-like agent surfaces by default.

### Phase B: Proactive MVP

- Use [Proactive Companion MVP](proactive-mvp.md) as the implementation
  boundary.
- Add proactive settings: enabled, quiet hours, frequency budget.
- Add initial proactive triggers.
- Generate proactive turns through the normal conversation pipeline.
- Surface "why Alia spoke" in trace events.

### Phase C: Emotional Presence

- Strengthen affect and relationship state.
- Map affect state to expression intent.
- Add visible controls for assistant style and initiative.
- Support lightweight idle and acknowledgment motions.

### Phase D: Safe Background Agency

- Keep approval queue and sandbox tools.
- Add better result summaries.
- Add long-running jobs only after proactive and expression loops are stable.
- Keep advanced workspace available, but secondary.

## Decision Checklist

Before adding a significant feature, ask:

- Does this make Alia feel more present, emotionally coherent, or practically
  helpful?
- Can it run without making normal conversation feel slow?
- Does it respect user control, privacy, and interruption boundaries?
- If it is agent-like, is it clearly supporting the companion experience?
- Can the user understand why Alia acted?

If the answer is no, the feature should be deferred or moved into an advanced
debug/workspace surface.
