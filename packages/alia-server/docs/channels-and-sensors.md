# Channels and Sensors

Channels are multi-instance I/O adapters. They do not own assistant reasoning;
they convert external events into pipeline events and deliver responses back to
the external system.

## Channel Capabilities

Each channel declares capabilities such as:

- text input/output
- voice input/output
- streaming response support
- streaming audio playback support
- sensors
- hardware control
- presence

This keeps behavior channel-local. The embedded channel can support voice
interruption and hardware actions without forcing the same semantics onto CLI or
future chat integrations.

`channel_id` is the stable instance identity and `channel_type` is only the
adapter category. Runtime routing, conversation history, tools, and delivery
use the exact instance id. A channel type is never an alias for an instance,
even when only one instance is registered.

## Embedded Channel

The embedded channel uses VoiceSession v2 for continuous input, Playback v3 for
scoped PCM and output control, and Motion v1 for signed device commands and facts.
Every media delivery requires an identity; unsupported adapters fail before
output admission. Local wake cues enter Embedded's scoped mixer directly.

The channel also handles settings, cue asset management, volume, plugins and
sensor discovery/read/commands. These management operations do not grant voice
or motion output authority.

For `embedded_volume_control`, specify an owned `channel_id` or make the
request on that device's own channel. The tool checks the active owner for
both reads and writes. It never guesses from the list of connected devices.
Volume and posture targets are checked before the host accepts a batch,
when execution is submitted, before a worker claims it and at device access.
If one target is unavailable at batch admission, the host rejects all calls
in that batch. A cancellation during the worker check prevents dispatch.

## Sensor Registry

The server's Embodiment module owns the shared `SensorRegistry` in
`modules::embodiment::sensors`. Channels provide device transport, while the
registry owns sensor definitions, read freshness, persistence and cleanup. It is
visible to:

- REST API under `/api/v1/sensors`
- built-in `sensor_read` and `sensor_list` tools
- scheduler/rules condition evaluators
- insights and future plugins
- frontend inspection

The registry stores sensor definitions and latest/time-series readings. It also
tracks source ownership for dependency checks.

Incoming channel readings update this registry and publish sensor events. They
do not directly extend a generation Context or authorize device actions. A
model-requested `sensor_read` uses the normal Execution tool path; its canonical
receipt becomes Context evidence through `ContextService::extend_execution`.
The registry itself does not own dialogue, memory policy, or actuator authority.

Sensor reads have one shared policy path:

- `cache_only` reads the latest stored value and never calls the device/source.
- `best_effort` returns fresh cache when possible, otherwise tries an
  on-demand source read and may fall back to stale cache.
- `fresh` requires the registry to ask the source reader when cache is missing
  or older than `max_age_sec`.

The built-in `sensor_read` tool defaults to `best_effort` with stale fallback,
which is safer for assistant answers during transient device/network issues.
Scheduler `sensor` conditions default to `fresh` and fail closed on stale data,
which is safer for automation.

Components and plugins that can read hardware directly should register a
`SensorReadProvider` for their registry source. The registry handles timeout,
freshness checks, stale metadata, and single-flight locking per sensor, so tools
and schedulers do not need channel-specific code.

## Embedded Sensor Mirroring

Embedded owns concrete sensor code. Server owns the unified registry view.

```mermaid
sequenceDiagram
    participant SensorModule as Embedded sensor module
    participant EmbeddedRegistry as Embedded SensorRegistry
    participant EmbeddedGrpc as EmbeddedSensor gRPC
    participant Channel as Server embedded channel
    participant ServerRegistry as Server SensorRegistry

    SensorModule->>EmbeddedRegistry: register SensorProvider
    Channel->>EmbeddedGrpc: ListSensors
    EmbeddedGrpc->>EmbeddedRegistry: list definitions
    EmbeddedGrpc-->>Channel: Sensor definitions
    Channel->>ServerRegistry: mirror definitions
    Channel->>EmbeddedGrpc: ReadSensor
    EmbeddedGrpc->>EmbeddedRegistry: provider.read()
    EmbeddedGrpc-->>Channel: SensorReading
    Channel->>ServerRegistry: ingest latest reading
```

Public server-side sensor ids use the channel namespace:

```text
{channel_id}:{embedded_sensor_id}
```

For example, embedded sensor `temperature` on channel `pi5` becomes
`pi5:temperature` in the server registry. The registry source is
`component:{channel_id}`.

The embedded channel reconciles sensors:

- on successful gRPC connection
- when `list_embedded_sensors` is called
- periodically while connected

Sensors that disappear from embedded discovery are marked offline by clearing
`last_seen_at`. They are not deleted automatically, so existing rules,
scheduler tasks, and frontend references do not break.

## Channel Sensor Actions

Embedded channel actions include:

| Action | Purpose |
| --- | --- |
| `list_embedded_sensors` | List embedded sensors and mirror definitions into the server registry. |
| `read_embedded_sensor` | Read a concrete embedded sensor and ingest the reading into the server registry. |
| `invoke_embedded_sensor` | Run a sensor-specific command exposed by the embedded provider. |

`read_embedded_sensor` accepts either the public id (`pi5:temperature`) or the
embedded-local id (`temperature`). The channel strips its own prefix before
calling embedded.

The embedded channel also registers a source reader for `component:{channel_id}`
during initialization. Generic `sensor_read` calls and scheduler sensor
conditions therefore use embedded gRPC `ReadSensor` automatically when the
cached value is stale or missing.
