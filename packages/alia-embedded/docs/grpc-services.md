# gRPC Services

`alia-embedded` hosts gRPC services for server control, playback, settings,
binding, plugin management, expression motion, and sensors. Shared protobuf definitions live in
`crates/proto/proto/` and generated Rust code lives in `crates/proto`.

## Embedded-Hosted Services

| Service | Purpose |
| --- | --- |
| `alia.audio.AudioStream` | Server-to-device playback, playback stop, direct-response action cues, audio upload helpers, and audio control hooks. |
| `alia.settings.EmbeddedSettings` | Settings snapshot, volume, and direct response management. |
| `alia.binding.DeviceBinding` | Device binding and auth handshake support. |
| `alia.plugin.PluginManager` | Embedded plugin/package lifecycle control. |
| `alia.sensor.EmbeddedSensor` | Sensor discovery, reads, and optional sensor commands. |
| `alia.expression.EmbeddedExpression` | Generic expression capabilities, execution, and cancellation routed to native motion. |

## Server-Hosted Services Used by Embedded

Embedded sends captured speech and interrupts to server-hosted audio ingress:

| Service | Purpose |
| --- | --- |
| `alia.audio.ServerAudioIngress` | Captured utterance upload, sensor-data reports, and active-turn interruption. |

## Playback Sessions

The server first calls `PlayAudio` with a nonempty, unique `request_id`, PCM
S16LE encoding, and a positive sample rate. After receiving the prime
acknowledgement, it streams PCM through `UploadAudio` with the ASCII metadata
`x-alia-playback-request-id` set to exactly that ID. The shared Rust header
constant is `alia_proto::audio::PLAYBACK_REQUEST_ID_HEADER`; this adds no
protobuf fields, per-frame identity copies, or extra round trips.

Each prime accepts one upload. Missing or empty identity returns
`InvalidArgument`; an identity mismatch or absent prime returns
`FailedPrecondition`; a duplicate upload returns `AlreadyExists`. These
rejections happen before any PCM reaches playback. While a session is active,
a non-interrupting prime returns `FailedPrecondition` immediately rather than
queueing a potentially stale utterance. `StopPlayback` releases the current
session; an interrupting prime cancels it before establishing the next session.

An upload interrupted by stop or replacement returns `Cancelled`, including
while waiting for the next network chunk or estimated playback drain. Only
the upload still owning the session can return `accepted=true`. Playback
enqueues and session switches share a short critical section; network reads
and drain waits do not hold it. The existing synchronous audio-backend queue
can still determine the latency of one enqueue/stop operation.

Upload success confirms the existing send boundary, not independently measured
speaker output. Web and Voice receipts remain independent, and uncertain
voice side effects are not automatically replayed.

Upgrade **alia-server first, then alia-embedded**. An old device ignores the
new metadata and retains its previous behavior. A new device rejects uploads
from an old server that omits identity. Both endpoints must be upgraded for
session isolation and cancellation guarantees; metadata is not a capability
negotiation mechanism.

## Auth

Production requests are authenticated through binding state and signed bearer
tokens. The unauthenticated surface is intentionally limited:

| RPC | Anonymous behavior |
| --- | --- |
| `DeviceBinding.Bind` | Allowed only while `Unbound`, with a valid signed payload and the configured local physical confirmation. |
| `DeviceBinding.GetBindingStatus` | Returns public state/device identity; bound-server details are returned only to the authenticated current server. |
| `DeviceBinding.CompleteHandoff` | Uses the persisted one-time handoff token hash, expected new-server identity, expiry, and new-server signature. |
| All Settings, Sensor, Audio, Plugin, and Expression RPCs | Require a valid `embedded:control` bearer, including while unbound. |

Long-lived Audio input and Plugin event streams revalidate the captured bearer
for each incoming frame or outgoing event. Unbind, completed handoff, or token
expiry therefore terminates further stream activity instead of preserving the
authority from connection establishment indefinitely.

Pending handoff state survives restart. An incomplete legacy or expired pending
handoff rolls back to the previous bound server, and a normal Bind cannot
overwrite `HandoffPending`.

Local development bypass is available only when explicitly configured with a
loopback server endpoint. It forces the embedded gRPC listener to loopback,
remains process-local, and cannot overwrite a persisted production binding.

## Proto Changes

When adding or changing a service:

1. Edit the relevant `.proto` file under `crates/proto/proto/`.
2. Register it in `crates/proto/build.rs`.
3. Expose the generated module in `crates/proto/src/lib.rs`.
4. Implement the service in `packages/alia-embedded/src/grpc/` or the
   appropriate server gRPC module.
5. Wire the tonic service into the server builder.
6. Run workspace checks because proto changes affect both Rust codebases.
