# Project Alia Documentation

This directory is the current documentation set for Project Alia. The files in
`docs/legacy/`, when present, are historical notes only; prefer the documents
below when trying to understand the active architecture.

## Start Here

- [Product direction](product-direction.md) defines the current product north
  star: an emotionally present companion entity with agent capabilities.
- [Proactive companion MVP](proactive-mvp.md) specifies the first proactive
  emotional interaction slice and its safety boundaries.
- [Proactive trigger logic review](proactive-trigger-logic-review.md) is the
  historical compatibility and reliability audit for the existing proactive
  implementation; its permission-first product assumptions are superseded.
- [Affective personality loop plan](affective-personality-loop-plan.md) is the
  approved product and phased implementation baseline for inference-driven
  care, persistent affect, drives, thoughts, autonomous initiative, delivery,
  and correction feedback.
- [Phase 0 + Phase 1 affective initiative review](affective-personality-loop-phase1-review.md)
  records the implemented trigger order, thresholds, scoring formula, hard
  stops, deterministic replay, and the exact boundary before production
  delivery is enabled.
- [Phase 2 affective shadow review](affective-personality-loop-phase2-shadow-review.md)
  records the durable live-user cognition stream, restart-safe reducer,
  explainable shadow decisions, read-only inspector, and enforced no-delivery
  boundary submitted for product-owner review.
- [Phase 3A affective initiative MVP technical book](affective-personality-loop-phase3a-mvp-technical-book.md)
  freezes the operator-simulated observation ingress, event-driven Web Inbox
  delivery and receipt contract, and the product-owner manual acceptance steps.
- [Phase 3B natural initiative design](affective-personality-loop-phase3b-natural-initiative-design.md)
  separates contextual evidence, Held Thoughts, independent social
  opportunities, deterministic permission to speak, and provider-neutral
  opening generation.
- [Phase 3B MVP technical book](affective-personality-loop-phase3b-mvp-technical-book.md)
  records the implemented Web timeline, persistence and delivery identity,
  automated evidence, known compatibility boundary, and product-owner manual
  acceptance steps.
- [Semantic affect inference review](affective-semantic-inference-review.md)
  is the current text-understanding and trigger contract: provider-backed
  semantics, strict claim authority, fail-closed persistence/replay, exact Lab
  preview reuse, and the 14-case product acceptance suite. It supersedes the
  lexical classifier for all new user events.
- [Architecture overview](architecture/overview.md) explains the system shape,
  packages, shared crates, and the main runtime boundaries.
- [Voice pipeline](architecture/voice-pipeline.md) follows a wake word turn from
  embedded capture through server STT, LLM, TTS, and playback.
- [Configuration](architecture/configuration.md) explains how static config,
  runtime settings, and package-local configuration docs fit together.
- [Protocols](architecture/protocols.md) summarizes REST, WebSocket, and gRPC
  responsibilities.

## Package Docs

- [alia-server docs](../packages/alia-server/docs/README.md) cover server
  architecture, configuration, channels, sensors, runtime systems, automation,
  tools, skills, users, auth, and persistence.
- [alia-embedded docs](../packages/alia-embedded/docs/README.md) cover the edge
  runtime, audio and voice flow, direct responses, settings, gRPC services, and
  modular sensor providers.

## Concepts

- [Modules and providers](concepts/modules-and-providers.md) defines modules,
  providers, channels, lifecycle, feature flags, and plugin-facing extension
  points.
- [Skills and tools](concepts/skills-and-tools.md) defines the separation
  between cognitive context and executable actions.
- [Automation](concepts/automation.md) explains rules, scheduler triggers,
  shared conditions, actions, and plugin extension points.

## Operations

- [Local development](operations/local-development.md) gives a short path for
  running the server, embedded node, and frontend on a development machine.
- [Model services](operations/model-services.md) lists the external model
  services currently expected by the runtime.

## Tracking

- [Product delivery plan](milestones/roadmap-2026-09-07.md) records the approved
  M1 scope and proposed later milestones, separates owner participation from agent work, and
  records speaker recognition as an external project awaiting integration.
- [M1 Mac acceptance pack](milestones/m1-mac-acceptance.md) provides the six
  approved voice scenarios, measurement rules, and unexecuted sample templates.
- [M1 preparation record](milestones/m1-preparation-2026-09-07.md) records the
  actual Mac preflight, software changes, validation, and remaining conditions.
- [M0 reliability milestone](milestones/m0-reliability.md) defines the approved
  reliability scope, responsiveness and expression constraints, and shared
  verification commands.
- [Chat and sandbox TODO](chat-sandbox-todo.md) tracks the supporting text chat,
  workspace, sandbox, and approval infrastructure.
- [Server TODO](todo.md) tracks known server-side implementation gaps and
  follow-up work.

## Documentation Scope

Root documents intentionally stay at project and cross-package level. Package
documents own package-specific architecture and operations. Future developer
docs can cover exact APIs, tests, migrations, and provider internals without
turning the overview into a maze with a name tag.
