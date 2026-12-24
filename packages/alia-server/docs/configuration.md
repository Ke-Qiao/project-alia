# Server Configuration

Server configuration is split into a base file plus semantic fragments. The
base file answers "which provider adapters and channels should run"; fragments
answer "how should each part run".

## Loading Order

The server resolves the base config from:

1. `ALIA_CONFIG_PATH`
2. `./config/server.toml`
3. user config directory
4. `/etc/alia/server.toml`

When the base file is `server.toml`, fragments under `server.d/**/*.toml` are
loaded recursively in sorted order and deep-merged.

## Setup Publication and Recovery

Setup validates the effective base plus fragments before publishing. It syncs
the candidate file, fragment files and directories, and the complete canonical parent
directory chain before reporting success. A private adjacent recovery record
identifies the original publication using paths and content hashes; it does not
contain configuration values or credentials. HTTP response fields and status
codes are unchanged: always check `success`, including for HTTP 200 responses.

Once publication has started, a sync failure means durability is unconfirmed.
The setup process retains the candidate, published files and recovery record.
Retry the same path, content and installation method to verify and finish that
publication. A different request cannot replace it. Cancellation exits setup
without deleting these files. On restart, select the same configuration path
(set `ALIA_CONFIG_PATH` for a custom path); the loader reconciles a pending
publication before reading it, even if the base was not yet published.

Recovery rejects changed or missing candidate/base/fragment content instead of
blindly overwriting it. Preserve the files and error details for operator review;
do not remove the recovery record merely to force a new setup. Normal loading
without a recovery record remains read-only and performs no durability sync.
Saving and recovering require access to sync the complete canonical ancestor
chain; unsupported filesystems or insufficient access fail explicitly without
changing permissions.
Configuration directories must remain under a trusted service account: this
protocol does not lock other local processes out of the file tree. A crash before
the recovery record exists can leave unowned temporary files or a CLI fragment
tree requiring manual review. Filesystem sync and injected-failure tests do not
establish physical power-loss guarantees for arbitrary storage hardware.

Runtime `settings.toml` writes are a separate path and are not covered by this
setup publication protocol.

## Recommended Layout

```text
config/
  server.toml
  server.d/
    policies/
      conversation.toml
      cache.toml
      memory.toml
      affect.toml
      regulation.toml
      expression.toml
      tools.toml
      automation.toml
    profiles/
      voice.default.toml
      expression_styles.toml
    resources/
      skills.toml
      cache_policy.toml
    plugins/
      ...
```

## Base Config Responsibilities

Keep these in `server.toml`:

- server bind address, port, and basic logging
- database connection and auth key material paths
- channel topology in `[[channels]]`
- agent runner selection in `[modules]`
- one complete `[deployment]` with explicit provider and profile maps

## Model deployment

Start from [the base example](../../../config/server.example.toml) in a fresh directory with a fresh PostgreSQL database. Set the database, authentication and available local endpoint before starting. For a Web-only instance, omit the embedded channel and disable discovery. A credential-free endpoint must be on loopback. Other endpoints require HTTPS and a named `ALIA_MODEL_*` environment variable. The file and API carry only that reference. Each client checks its own credential before sending.

An active administrator reads `GET /api/v1/deployment`. The response gives `committed_version`, `active_version`, the running conversation generation, the validated deployment and the most recent publication failure. To change model assignments, use **Settings → 模型部署** or send `PUT /api/v1/deployment` with the current `expected_version` and the complete `deployment` object with its version increased by one. The Web editor changes existing profiles and task assignments. Use the API to declare new providers. A stale edit returns 409. Refresh before editing again.

Each admitted conversation keeps one strong reference through skill selection, generation, streaming and every tool continuation. A new version changes subsequent admissions. A failed write is reconciled against the base file before admission reopens. If readback cannot establish the committed version, stop and recover from that file before restarting. Keep device workers and vector projections drained when replacing those services. An online edit that would replace those ports is rejected. On restart the policy store binds both vector uses to the declared descriptor in one transaction.

A retry with the same deployment also checks the committed file. If a different publisher has already advanced it, the server reconciles the newer version and returns 409. A validation error after graph publication is visible in `last_failure` without publishing the rejected candidate.

The Web message handler and its worker share a 120-second deadline, including queue time. On a 503, check conversation history before retrying. The first response checks media grants against the target selected at admission. A retry checks the current deployment. If an earlier reference becomes invalid after a switch, review the new destination before uploading again. Revocation still blocks the original request.

| Task | Trigger | When omitted |
| --- | --- | --- |
| `conversation` | Web, CLI or admitted device input | Required |
| `memory_capture` | Eligible completed turns with automatic capture allowed | Skip inference |
| `maintenance` | Extraction and consolidation phases | Skip inference |
| `insights` | Reflection and habit detection | Skip inference |
| `cache_review` | Pending entries during consolidation or reflection | Remain pending |
| `embedding` | Authorized memory, cache, tool index and rebuild operations | Skip vectors |
| `easy_turn.enabled`, `stt`, `tts` | Turn detection, explicit transcription, playback | Unavailable |
| `live` | Explicit manual device activity and native audio | Live admission disabled |

A task may name the same profile as another task. Permissions and the user's current context are checked independently. The adapter accepts only declared combinations. Use `["text"]` for a text-only endpoint. Add `text_stream` or `text_tools` only for verified modes. See [model services](../../../docs/operations/model-services.md#server-llm) for native parts.

For a verified Gemini generateContent endpoint and model, `multimodal`
permits a device WAV. Whole DOCX and ODT inputs also require the separately verified
`office_documents` combination. Authorize streaming and tools separately with
`multimodal_stream` and `multimodal_tools`. Add `device_audio_transcript` only
when the detector transcript is also authorized and required. A missing
transcript then rejects that request before upload. The per-turn adapter
requests text output. To speak the reply on a voice channel, explicitly select
`tts = "gpt_sovits"` under `[deployment]`, configure the service and use a graph with a TTS node.
See the [graph editor and recovery guide](../../../docs/operations/graph-workbench.md). Native
audio replies and simultaneous captions are unavailable on this adapter.

Core server services are not configurable slots. The server always owns one
tool registry, skill registry, rule engine, scheduler, settings registry, sensor
registry, cache store, persona renderer, affect/expression runtimes, and
pipeline. Plugins extend these services through their registries.

## Fragment Responsibilities

Use fragments for implementation details:

- `policies/*.toml` for conversation, cache, memory, affect, regulation, expression, insights, rules, scheduler and tools
- `profiles/*.toml` for voice, expression styles and TTS references
- `resources/*.toml`: directories, runtime roots, model/service resource paths,
  and resource policy lists such as cache exclusion keywords
- `plugins/*.toml`: plugin configuration, including MCP services and the WASM package directory

Relative paths are resolved from the base config file directory.

## Voice Input

VoiceSession v2 is the sole embedded voice ingress. Configure
`[deployment.easy_turn]` on the server for continuous turn inference; the
provider remains disabled until explicitly enabled. Embedded supplies ordered
mono 16 kHz capture and VAD evidence. The old utterance upload, local STT
correction role/policy, and channel interrupt flags have been removed.

For manual Live, enable the commented `[deployment.live]` and
`[deployment.providers.live]` sections in [the example](../../../config/server.example.toml).
Set `combination = "manual_av_image_text_audio"` only for a verified model
with manual commit, live audio, camera frames, independent images and text,
and native audio response. Speech translation is unsupported.
Use a dedicated Gemini origin without a path, query, user info or health probe.
Use HTTPS and the name of an environment variable for the API key. The client
uses the sensitive `x-goog-api-key` header. Only an isolated loopback origin
may use HTTP with an empty reference. Leave `tools = false` unless authorized
blocking tools are required. A separate ordinary conversation binding is still
required. A Live turn selects no Easy-Turn, independent STT or TTS port.
See the [event and resource contract](../../../docs/architecture/voice-pipeline.md#manual-gemini-live).

Live voice cancellation is owned by the session token, and output Hold/Resume
uses the registered Playback v3 control contract. Existing duplex/companion
policies and shadow defaults are unchanged.

## Runtime Settings

`GET /api/v1/settings` requires an active administrator and returns the original
setting values and schema, including secret values; `schema.secret` is UI metadata.
Its optional `prefix` filter and quoted policy-version ETag are unchanged. After
the update gate, policy projection, and settings snapshot waits, the server checks
the caller's current administrator status before building the response. A demoted,
inactive, or deleted account gets 403; a failed or timed-out authorization query
gets a redacted 503, with a two-second query deadline. These errors contain no
settings or policy ETag. The existing policy read may independently expire a timed
pause and refresh the in-memory policy projection. This is one final admission
check, not continuous revocation while the network sends the response.

`PATCH /api/v1/settings` updates frontend-visible settings. The response reports
which keys changed, which were applied live, which require restart, and which
were ignored by current runtime components.

The administrator-only update first commits any SQL-owned Context policy with
its version check, then updates desired settings, applies supported live changes,
and saves non-policy values to `settings.toml`. These are separate commit points:
`success: false` does not undo a policy commit or a module that already applied
its update. Inspect `context_policy_version`, `applied`, `module_reports`, and
`errors`; reload the current version before retrying a request with `If-Match`.
Explicitly requested keys are applied and saved again even when `changed` is
empty. A module apply failure does not prevent saving the desired settings.

For a non-policy update, the server rechecks that the caller is still an active
administrator after the update gate and policy read, before
changing desired settings or applying modules. Demotion, deactivation, or deletion
observed at this admission point returns 403; a failed or timed-out authorization
query returns a redacted 503 after at most two seconds of query waiting. These
rejections do not apply or save the requested settings. The existing SQL policy
read may independently expire a timed pause. Policy changes retain
their transaction-local actor check and version comparison. Admission is not
continuous revocation: later demotion does not roll back an already admitted
update. Every explicit retry is a new request and must pass authorization again.

Settings saves serialize within the registry and publish a complete TOML
snapshot through a temporary file and same-directory atomic replacement.
Successful saves confirm file and parent-directory synchronization. A failure
before replacement leaves the previous file intact; a failure after replacement
reports that the new file is published but durability is unconfirmed. Live
changes remain in effect, and an explicit retry saves the current desired
snapshot. This runtime path has no setup-style recovery journal: restarting
after a failed save loads whichever complete old or new snapshot remains on
disk, while SQL continues to own Context policy. Ordinary loading stays read-only.

`PATCH /api/v1/memories/privacy` is a narrow administrator-only update of the
same global SQL policy. It supports the same quoted policy-version `If-Match`,
retains its existing response fields, and never writes a second file projection.
Authenticated privacy reads remain available and report the committed policy,
including changes made by another server instance.

Conversation model publication uses the dedicated deployment API. Ordinary settings may change supported conversation, affect, regulation, expression, cache, memory and tool policies. Configuration fragments and settings cannot replace a model binding.

Restart is expected for:

- server host/port boot behavior
- database connection settings
- auth secrets and server key material
- runner selection in `[modules]`, speech services, turn detection and vector space
- channel topology changes requiring adapter construction

## LAN Discovery

`alia-server` can advertise its control-plane endpoint on the local network with
mDNS so mobile clients can discover it before login.

Relevant `[server]` fields:

| Field | Purpose |
| --- | --- |
| `discovery_enabled` | Enables or disables server mDNS advertisement. |
| `discovery_service_name` | Defaults to `_alia-server._tcp`; keep it distinct from embedded nodes. |
| `discovery_instance_name` | Optional human-readable instance name shown by clients. |
| `public_endpoint` | Optional LAN-reachable URL to advertise when `host` is `0.0.0.0` or behind a proxy. |

Server discovery advertises TXT metadata with `kind=alia-server`,
`schema=alia.server.discovery.v1`, `mode=runtime` or `mode=oobe`, and an
`endpoint` URL. Embedded nodes continue to advertise separately as
`_alia-embedded._tcp`.

## Feature Flags

Default features enable the common runtime. Optional feature groups include:

| Feature | Purpose |
| --- | --- |
| `channel-embedded` | gRPC channel adapter for `alia-embedded`. |
| `llm-openai`, `llm-anthropic`, `llm-gemini` | LLM providers. |
| `stt-whisper`, `tts-sovits` | Speech provider adapters. |
| `embed-openai` | Embedding provider. |
| `tools-http` | Built-in HTTP/fetch tools. |
| `insights` | Background insights support. |


### Ordinary voice interruption

`policies.duplex.barge_in_enabled` defaults to `false`. During an ordinary reply,
from generation through sentence gaps and the last owned playback frames, microphone
input remains clock-checked but is not sent for turn detection and cannot pause or
replace the reply. Speech that spans the end of playback is ignored until silence;
start a fresh sentence afterwards. This also means a spoken “stop” during a reply
is ignored. Explicit system Stop/cancel and authentication/session revocation remain
active. Set the option to `true` and restart Server to restore voice interruption,
spoken pause/resume and spoken cancellation. Companion initiative capture protection
is independent and unchanged; this setting does not enable Companion live output.

The settings API exposes the same restart-required value as
`core.policies.duplex.barge_in_enabled`. It is not a live switch for an active session.
`hold_budget_ms` remains a positive bounded hold duration, not an enable/disable switch.
