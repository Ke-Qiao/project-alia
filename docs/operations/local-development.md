# Local Development

This guide covers Server and Embedded development. Web, iOS and Android work is deferred; Node/pnpm and a frontend are not required for this workflow. Provider-specific setup is documented in [model services](model-services.md).

For verified release artifacts, platform coverage and pending model/deployment
inputs, use the [software release record](software-release.md). The setup
examples below do not establish an already deployed or approved model service.

## Prerequisites

- `mise` for toolchain versions
- Docker for PostgreSQL
- Rust and Cargo through the workspace toolchain
- `protoc` for protobuf builds if your environment does not already provide it
- `jq` for the optional HTTP setup examples

## First Run

Run these commands from the repository root for a fresh checkout without
`config/server.toml`, `config/server.d` or `config/embedded.toml`. Reuse existing
configuration instead of copying defaults over it.

```bash
mise install rust
docker compose up -d postgres
cp config/server.example.toml config/server.toml
cp -R config/server.example.d config/server.d
cp config/embedded.example.toml config/embedded.toml
```

The workspace `mise.toml` also lists Node and pnpm for deferred frontend work;
plain `mise install` installs those too, so the command above selects Rust only.
Use an activated mise shell or its Rust shims for the Cargo commands below.
The supplied Compose service publishes PostgreSQL on host port 5432, matching
the Server example. If using an existing database at another address, set
`[database].url` or the overriding `DATABASE_URL` accordingly.

Edit `config/server.toml` to choose modules and channels. Then tune providers in
`config/server.d/providers/` and policies in `config/server.d/policies/`.

As an alternative to copying Server files, run Server with an absent
`ALIA_CONFIG_PATH` target and use its CLI or local HTTP setup; follow the exact
[generate/edit/save flow](server-embedded.md#配置与启动). CLI generation creates
the base plus `.d` layout and refuses existing targets. HTTP generation returns
a complete single-file template, so edit that file directly unless you choose
to add overrides in its same-name `.d` directory. Existing fragments retain
normal precedence. Neither setup path tests database connectivity, model
availability or hardware readiness.

Detailed package setup lives in:

- [alia-server configuration](../../packages/alia-server/docs/configuration.md)
- [alia-embedded configuration](../../packages/alia-embedded/docs/configuration.md)

For preparation before devices are enabled, use the separate
[`config/embedded.staging.example.toml`](../../config/embedded.staging.example.toml)
as the starting point for an isolated instance. It explicitly disables audio and
other device modules. The general Embedded example selects native audio with
`auto` / `default`; it is not a no-device preparation profile. Keep actual Pi
device identities, permissions and AEC reference details in the
[central field record](hardware-deployment-readiness.md).

Check an existing candidate file before starting its runtime:

```bash
cargo run -p alia-embedded -- --check-config /absolute/path/embedded.toml
```

The application check reads configuration and the applicable motion files. It
does not open devices, load inference models, create identity/state files or
start a listener. A missing file is an error, not permission to check defaults;
unknown or incomplete arguments are errors. Cargo may still build the binary in
its normal target directory. A successful check is configuration evidence, not
proof of device permissions, negotiated audio formats, AEC or physical readiness.

## Run Components

These commands start services. With the general Embedded example, startup opens
native playback and microphone capture before a wake word, and may initialize
the configured camera and discovery services. It can also create identity and
state files and listen for gRPC. Even the staging runtime is a service with
state and a listener; use `--check-config` for a read-only application check.

```bash
cargo run -p alia-server
cargo run -p alia-embedded
```

The repo also includes convenience tasks through `mise` and `package.json`; use
those if they match your local workflow.

`ALIA_CONFIG_PATH` selects the Server file; this repository's `mise.toml` sets it
to `config/server.toml`. `ALIA_EMBEDDED_CONFIG_PATH` independently selects the
Embedded file. Existing invalid Server configuration causes startup to fail;
OOBE only starts when configuration is absent. Its listener is always
`127.0.0.1:3000` until setup completes, after which the configured Server port
applies.

## Same-Machine Voice Test

For local server + embedded testing:

1. Start PostgreSQL.
2. Start external model services you selected in server config. For device
   VoiceSession, start Easy-Turn on the Server host, including when Embedded runs
   on a Pi 5; see [model services](./model-services.md).
3. Choose the normal device binding flow or, only on a trusted development
   machine, the Embedded `[dev]` binding fields in `config/embedded.toml`.
4. Run `alia-server`.
5. Run `alia-embedded`.
6. Speak the wake word and watch the authenticated Ready, continuous capture,
   and server turn decisions. Capture remains active during native playback.

For a new database, create the first administrator locally using `alia-server claim-admin < private-registration.json` with the intended server configuration. Supply `email`, `name` and `password` through a private input file, not command-line arguments. Public registration cannot claim the installation. Databases that already contain accounts are marked as claimed; the session migration requires existing clients to log in again.

Before the first Embedded binding, use `alia-server pairing-public-key` on the trusted server. Through a trusted local channel, place that public key (never the private key) beside the device state database, replacing its extension with `.pairing-permit`. Protect the directory from other writers. The permit expires after five minutes and is consumed by the matching bind. Existing bindings need no permit to reconnect.

Before enabling voice input, use the administrator or register an active Server account through the
[REST account flow](server-embedded.md#账号与现有管理入口), set the Embedded
channel's `owner_user_id` to that account's UUID in Server configuration, and
restart Server after this file change. Embedded development binding does not
assign an account owner or bypass Server voice authorization.

For continuous voice, enable `[providers.easy_turn]` in the Server provider
fragment, configure the Embedded audio/wake/VAD modules and set
`speech.channel_id` to the exact Server channel ID. There is no `speech.enabled`
setting; unknown speech fields are rejected. The device has one continuous
VoiceSession path; the configured capture format sent to speech must be 16 kHz
mono, while the backend's negotiated native format may differ. Build and deploy
Server and Embedded together: voice v2 requires software hold capability and
playback v3; old versions are rejected.
After reconnecting or rebinding, require a fresh wake and a new voice session.
An optional wake cue starts only after Ready and uses the same scoped native
mixer as conversation audio.

Add a Server policy fragment such as `config/server.d/policies/duplex.toml` when
an explicit hold budget is needed:

```toml
[policies.duplex]
hold_budget_ms = 60000
```

The default is 60 seconds, with an integer range of 1–120000 milliseconds and
further limits from the peer and original output lifetime. A suspected
interruption first creates a temporary hold with a 3-second semantic deadline;
a fresh Backchannel may resume it. Explicit WAIT retains the original answer
and requires an explicit Continue. Repeated WAIT and Resume do not renew the
original deadlines. Stop, a new question, expiry or source revocation retires
the old output. These times are engineering defaults, not measured acoustic
latency targets; see the [voice protocol](../refactor/voice-protocol.md).

Use the CLI and Embedded channels for this voice workflow. Software hold/control receipts and model labels do not establish
physical silence, AEC quality or Pi speaker timing. Validate the real audio
path separately before treating a local software run as a hardware result.

## R1 field tests

The four [R1 tests](../../packages/alia-server/tests/duplex_playback/r1_live.rs)
exercise real microphone capture with a fixed turn detector. Two also play
test tones. Use an operator-approved, unbound test instance with private
state, a disposable PostgreSQL database in `ALIA_TEST_DATABASE_URL`, and a
matching Embedded build. Leave any existing installation and its binding
alone. The test records counters without saving microphone PCM.

1. Choose the [natural wake](../../config/embedded.r1.example.toml) or
   [system trigger](../../config/embedded.r1-system.example.toml) preset for
   the case below. Set `speech.channel_id = "r1-live"` and verify the actual
   UART, ALSA devices, VAD model and private state paths. Microphone capture
   can remain open between uploads. Confirm the listening area is ready
   before starting. Natural wake tests expect gain 1.0 and use 200 ms
   tones with a PCM peak of 24,576.
2. Pin `ALIA_R1_DEVICE_ID` and `ALIA_R1_DEVICE_PUBLIC_KEY` from the trusted
   test instance using a private environment. Use a verified SSH tunnel for
   `ALIA_R1_EMBEDDED_ENDPOINT` (local HTTP loopback to the device RPC port)
   and `ALIA_R1_SERVER_ENDPOINT` (HTTP loopback base with the **next** port
   forwarded from the device back to the test listener). For each system
   test set `ALIA_R1_SYSTEM_GATE_DIR` to a fresh private absolute directory.
3. Select one exact test name from the table and run the command below from
   the workspace root. At `pairing_required`, transfer only `server.pub` from
   the reported temporary directory through the verified channel. Exclusively
   create the [one-use permit](../../packages/alia-embedded/src/binding/state.rs)
   beside the **test** state file, with its extension replaced by
   `.pairing-permit`. Do not overwrite an existing permit. Within 120 seconds,
   create an empty regular file named `pairing-ready` with mode 0600 in that
   same local temporary directory. The fixture checks the identity again.
   The device must consume the matching permit for binding to succeed.
4. Follow the prompts and verify one passing test, a clean
   `server_cleanup_complete` event and release of the test binding. A
   submitted ALSA frame count alone leaves actual presentation unknown.

```bash
cargo +1.96.0 test --offline --locked -p alia-server --test duplex_playback -- \
  --ignored --exact --nocapture --test-threads=1 "r1_live::${case_name:?select one R1 case}"
```

| `case_name` | Required actions |
| --- | --- |
| `remote_r1_system_control_transport` | Use system trigger. No speech or UART initialization is needed. At the restart prompt, restart only the test Embedded process normally and signal `restart-complete` within 60 seconds. |
| `remote_r1_system_start_stop_and_silent_recovery` | Verify [system initialization](../../packages/alia-embedded/docs/audio-and-voice.md#r1-system-controlled-capture) for this physical boot first. Give one short utterance in each of three prompted windows, with 300 seconds of quiet after the first. Signal `start-before`, `start-after`, then `restart-complete` only at the matching prompts. |
| `remote_r1_short_speech_real_server_duplex_and_rewake` | Wake naturally, speak a short phrase, provide two prompted interruptions, then wake again and speak. |
| `remote_r1_natural_long_speech_real_server_duplex_and_rewake` | Use the same natural wake sequence with a 22–25 second first phrase including at least 20 seconds of detected speech. |

System signals are fresh regular files under `ALIA_R1_SYSTEM_GATE_DIR`.
For each restart keep the same test state and configuration. Verify the new
process is ready before signaling. Never initialize during an ordinary
restart or retry initialization for the same physical boot.

## Useful Diagnostics

- Enable `server.debug_output` for high-level router, LLM, tool, STT, TTS, and
  channel traces.
- Embedded native audio evidence uses an explicit bounded session and synthetic
  offline replay. The obsolete `[audio_debug]` table is rejected; remove it from
  local configuration. Its example creates and reads a synthetic fixture, not a
  live recording. There is no automatic evidence directory. See [audio evidence](../../packages/alia-embedded/docs/audio-and-voice.md#debugging-and-limits).
- Use Server `/health` for aggregated module health. A responding HTTP endpoint is not proof that every provider is ready; inspect `status` and each module.
- Health aggregation has a 6-second overall budget, at most 8 concurrent checks,
  shared-profile deduplication and one active round per Registry. The router
  checks its local dependencies. Keep the default `probe=false` for routine
  polling; see [health behavior](server-embedded.md) for busy, timeout and shutdown
  results. Readiness still does not prove model or hardware performance.
- Use authenticated `/api/v1/settings` to inspect runtime settings; durable policy changes require the documented revision and administrator permissions.
- Check embedded gRPC settings for volume and direct response state.
- Embedded native audio availability checks can open ALSA PCM handles. They are
  not the read-only configuration check or a substitute for device enumeration.

## Common Local Paths

- Server config: `config/server.toml`
- Server fragments: `config/server.d/`
- Embedded config: `config/embedded.toml`
- Direct response example bundles: `config/direct_response.example/`
- Embedded direct response runtime directory: `run/direct-responses/`


## Administration without a frontend

See [Server/Embedded operations](server-embedded.md) for the supported setup,
binding, policy, memory, execution and diagnostic entry points. Companion defaults
to shadow; [its REST guide](companion.md) explains explicit opt-in, revision
conflicts and uncertain completion. After deployment, test the actual device;
local software pairing does not establish microphone, AEC or speaker quality.
